use super::{WorkspaceButtonData, WorkspaceTarget};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone)]
struct Workspace {
    id: i64,
    name: String,
    monitor: String,
    windows: i64,
}

/// Which workspaces one bar shows.
#[derive(Clone)]
struct View {
    monitor: Option<String>,
    persistent: &'static [i64],
    /// Workspaces with an urgent window, cleared when they become active.
    urgent: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<i64>>>,
}

pub(super) fn is_available() -> bool {
    socket_path(".socket.sock").is_some_and(|path| path.exists())
}

pub(super) fn run(
    monitor: Option<String>,
    persistent: &'static [i64],
    mut rx_ws: tokio::sync::mpsc::UnboundedReceiver<WorkspaceTarget>,
    tx: tokio::sync::mpsc::UnboundedSender<Vec<WorkspaceButtonData>>,
) {
    let view = View {
        monitor,
        persistent,
        urgent: Default::default(),
    };
    let tx_actions = tx.clone();
    let view_actions = view.clone();
    std::thread::spawn(move || {
        while let Some(target) = rx_ws.blocking_recv() {
            let workspace = match target {
                WorkspaceTarget::HyprlandId(id) => id,
                // Resolve against this bar's monitor: Hyprland's `m+1` would use
                // the focused monitor, not the one under the pointer.
                WorkspaceTarget::Relative(step) => {
                    let Some(workspaces) = read_workspaces() else {
                        continue;
                    };
                    let active = read_active_by_monitor();
                    let shown = build_view(&view_actions, workspaces, &active);
                    let mut ids: Vec<i64> = shown.iter().map(|w| w.sort_key).collect();
                    ids.sort();
                    let current = shown.iter().find(|w| w.focused).map(|w| w.sort_key);
                    match step_target(&ids, current, step) {
                        Some(id) => id,
                        None => continue,
                    }
                }
                _ => continue,
            };
            let _ = send_command(&format!(
                "eval hl.dispatch(hl.dsp.focus({{ workspace = \"{}\" }}))",
                workspace
            ));
            send_workspaces(&view_actions, &tx_actions);
        }
    });

    send_workspaces(&view, &tx);

    let Some(events_path) = socket_path(".socket2.sock") else {
        poll_workspaces(view, tx);
        return;
    };

    let stream = match UnixStream::connect(events_path) {
        Ok(stream) => stream,
        Err(e) => {
            eprintln!("[workspaces] hyprland event socket failed: {}", e);
            poll_workspaces(view, tx);
            return;
        }
    };

    let mut reader = BufReader::new(stream);
    let mut line = String::new();

    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }

        if let Some(address) = line.trim().strip_prefix("urgent>>") {
            if let Some(id) = workspace_of_window(address) {
                view.urgent.lock().unwrap().insert(id);
            }
            send_workspaces(&view, &tx);
        } else if workspace_event(&line) {
            send_workspaces(&view, &tx);
        }
    }
}

fn poll_workspaces(view: View, tx: tokio::sync::mpsc::UnboundedSender<Vec<WorkspaceButtonData>>) {
    loop {
        send_workspaces(&view, &tx);
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn workspace_event(line: &str) -> bool {
    line.starts_with("workspace>>")
        || line.starts_with("focusedmon>>")
        || line.starts_with("createworkspace>>")
        || line.starts_with("destroyworkspace>>")
        || line.starts_with("moveworkspace>>")
        || line.starts_with("renameworkspace>>")
}

fn send_workspaces(view: &View, tx: &tokio::sync::mpsc::UnboundedSender<Vec<WorkspaceButtonData>>) {
    let Some(workspaces) = read_workspaces() else {
        return;
    };
    let active = read_active_by_monitor();
    {
        let mut urgent = view.urgent.lock().unwrap();
        for (_, id) in &active {
            urgent.remove(id);
        }
    }
    let _ = tx.send(build_view(view, workspaces, &active));
}

fn build_view(
    view: &View,
    workspaces: Vec<Workspace>,
    active: &[(String, i64)],
) -> Vec<WorkspaceButtonData> {
    let on_bar = |m: &str| view.monitor.as_deref().is_none_or(|v| v == m);
    let is_active = |m: &str, id: i64| active.iter().any(|(am, aid)| am == m && *aid == id);
    let urgent = view.urgent.lock().unwrap().clone();
    // Ids are global in Hyprland: a persistent id that lives on another monitor
    // must not get a fake empty button here.
    let existing: std::collections::HashSet<i64> = workspaces.iter().map(|w| w.id).collect();
    let mut out: Vec<WorkspaceButtonData> = workspaces
        .into_iter()
        .filter(|w| on_bar(&w.monitor))
        // Only workspaces with windows, plus the one in use even when empty.
        .filter(|w| w.windows > 0 || is_active(&w.monitor, w.id))
        .map(|w| WorkspaceButtonData {
            target: WorkspaceTarget::HyprlandId(w.id),
            focused: is_active(&w.monitor, w.id),
            urgent: urgent.contains(&w.id),
            occupied: w.windows > 0,
            name: w.name,
            sort_key: w.id,
        })
        .collect();
    for &id in view.persistent {
        if !existing.contains(&id) {
            out.push(WorkspaceButtonData {
                target: WorkspaceTarget::HyprlandId(id),
                name: id.to_string(),
                focused: false,
                urgent: false,
                occupied: false,
                sort_key: id,
            });
        }
    }
    out
}

/// Next (`step` > 0) or previous id after `current` in sorted `ids`, wrapping.
fn step_target(ids: &[i64], current: Option<i64>, step: i32) -> Option<i64> {
    if ids.is_empty() {
        return None;
    }
    let n = ids.len() as i64;
    let pos = current
        .and_then(|c| ids.iter().position(|&i| i == c))
        .unwrap_or(0) as i64;
    let next = (pos + step.signum() as i64).rem_euclid(n);
    Some(ids[next as usize])
}

/// Workspace id of the window at `address` (hex, with or without 0x).
fn workspace_of_window(address: &str) -> Option<i64> {
    let want = format!("0x{}", address.trim_start_matches("0x"));
    let clients: serde_json::Value = serde_json::from_str(&send_command("j/clients").ok()?).ok()?;
    clients.as_array()?.iter().find_map(|c| {
        (c.get("address")?.as_str()? == want).then(|| c.get("workspace")?.get("id")?.as_i64())?
    })
}

/// (monitor name, active workspace id) for every monitor.
fn read_active_by_monitor() -> Vec<(String, i64)> {
    let Some(val) = send_command("j/monitors")
        .ok()
        .and_then(|j| serde_json::from_str::<serde_json::Value>(&j).ok())
    else {
        return Vec::new();
    };
    val.as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            Some((
                m.get("name")?.as_str()?.to_string(),
                m.get("activeWorkspace")?.get("id")?.as_i64()?,
            ))
        })
        .collect()
}

fn read_workspaces() -> Option<Vec<Workspace>> {
    let json = send_command("j/workspaces").ok()?;
    let val: serde_json::Value = serde_json::from_str(&json).ok()?;

    Some(
        val.as_array()?
            .iter()
            .filter_map(|w| {
                let id = w.get("id")?.as_i64()?;
                let name = w
                    .get("name")
                    .and_then(|name| name.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| id.to_string());
                let monitor = w
                    .get("monitor")
                    .and_then(|m| m.as_str())
                    .unwrap_or_default()
                    .to_string();
                let windows = w.get("windows").and_then(|n| n.as_i64()).unwrap_or(0);
                Some(Workspace {
                    id,
                    name,
                    monitor,
                    windows,
                })
            })
            .collect(),
    )
}

/// Output that has the focus.
pub(super) fn focused_output() -> Option<String> {
    Some(active_workspace()?.get("monitor")?.as_str()?.to_string())
}

/// Whether a window covers the whole focused output.
pub(super) fn is_fullscreen() -> bool {
    active_workspace().is_some_and(|w| w.get("hasfullscreen") == Some(&true.into()))
}

fn active_workspace() -> Option<serde_json::Value> {
    serde_json::from_str(&send_command("j/activeworkspace").ok()?).ok()
}

fn send_command(command: &str) -> Result<String, String> {
    let path = socket_path(".socket.sock").ok_or_else(|| "missing hyprland socket".to_string())?;
    let mut stream = UnixStream::connect(path).map_err(|e| e.to_string())?;
    stream
        .write_all(command.as_bytes())
        .map_err(|e| e.to_string())?;
    stream.shutdown(std::net::Shutdown::Write).ok();

    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .map_err(|e| e.to_string())?;
    Ok(response)
}

fn socket_path(socket_name: &str) -> Option<PathBuf> {
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok()?;
    let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    Some(
        PathBuf::from(runtime_dir)
            .join("hypr")
            .join(signature)
            .join(socket_name),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(id: i64, monitor: &str) -> Workspace {
        Workspace {
            id,
            name: id.to_string(),
            monitor: monitor.into(),
            windows: 0,
        }
    }

    #[test]
    fn build_view_filters_by_monitor_and_adds_persistent() {
        let view = View {
            monitor: Some("DP-2".into()),
            persistent: &[1, 2, 3],
            urgent: Default::default(),
        };
        view.urgent.lock().unwrap().insert(1);
        let got = build_view(
            &view,
            vec![
                Workspace {
                    windows: 1,
                    ..ws(1, "DP-2")
                },
                ws(4, "HDMI-A-1"),
                ws(7, "DP-2"),
            ],
            &[("DP-2".into(), 7), ("HDMI-A-1".into(), 4)],
        );
        let mut ids: Vec<(i64, bool, bool)> = got
            .iter()
            .map(|w| (w.sort_key, w.focused, w.urgent))
            .collect();
        ids.sort();
        assert_eq!(
            ids,
            vec![
                (1, false, true),
                (2, false, false),
                (3, false, false),
                (7, true, false)
            ]
        );
    }

    #[test]
    fn persistent_id_on_other_monitor_is_not_duplicated() {
        let view = View {
            monitor: Some("DP-2".into()),
            persistent: &[1, 2],
            urgent: Default::default(),
        };
        let got = build_view(&view, vec![ws(1, "HDMI-A-1")], &[]);
        let ids: Vec<i64> = got.iter().map(|w| w.sort_key).collect();
        assert_eq!(ids, vec![2], "workspace 1 lives on HDMI-A-1");
    }

    #[test]
    fn empty_workspaces_hide_unless_focused() {
        let view = View {
            monitor: Some("DP-2".into()),
            persistent: &[],
            urgent: Default::default(),
        };
        let busy = |id| Workspace {
            windows: 2,
            ..ws(id, "DP-2")
        };
        let got = build_view(
            &view,
            vec![busy(1), ws(2, "DP-2"), ws(3, "DP-2"), busy(5)],
            &[("DP-2".into(), 3)],
        );
        let ids: Vec<i64> = got.iter().map(|w| w.sort_key).collect();
        assert_eq!(ids, vec![1, 3, 5], "2 is empty and not in use");
    }

    #[test]
    fn step_target_wraps() {
        let ids = [1, 2, 3, 5];
        assert_eq!(step_target(&ids, Some(2), 1), Some(3));
        assert_eq!(step_target(&ids, Some(5), 1), Some(1));
        assert_eq!(step_target(&ids, Some(1), -1), Some(5));
        assert_eq!(step_target(&ids, None, 1), Some(2));
        assert_eq!(step_target(&[], Some(1), 1), None);
    }

    #[test]
    fn build_view_without_monitor_shows_all() {
        let view = View {
            monitor: None,
            persistent: &[],
            urgent: Default::default(),
        };
        let got = build_view(
            &view,
            vec![ws(1, "DP-2"), ws(4, "HDMI-A-1")],
            &[("DP-2".into(), 1), ("HDMI-A-1".into(), 4)],
        );
        assert_eq!(got.len(), 2);
    }
}
