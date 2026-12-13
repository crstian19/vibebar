use super::{Commands, State, Workspace, WorkspaceTarget, icon, ui};
use serde::Deserialize;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::time::{Instant, sleep_until, timeout};

#[derive(Deserialize)]
struct HyprWorkspace {
    id: i64,
    name: Option<String>,
}

pub(super) fn is_available() -> bool {
    socket_path(".socket.sock").is_some_and(|path| path.exists())
}

pub(super) async fn run(mut commands: Commands, state: State) {
    loop {
        let Some(path) = socket_path(".socket2.sock") else {
            return;
        };
        let mut events = UnixStream::connect(path)
            .await
            .ok()
            .map(|stream| BufReader::new(stream).lines());
        refresh(&state).await;
        // Keep a fixed deadline for the first event in a burst. Unrelated events
        // must not postpone a refresh or a reconnect indefinitely.
        let mut refresh_at = None;
        let mut retry_at = Instant::now() + Duration::from_secs(2);
        loop {
            tokio::select! {
                command = commands.recv() => {
                    let Some(WorkspaceTarget::HyprlandId(id)) = command else { return };
                    let _ = send_command(&format!("eval hl.dispatch(hl.dsp.focus({{ workspace = \"{id}\" }}))")).await;
                }
                event = async {
                    match &mut events {
                        Some(lines) => lines.next_line().await,
                        None => std::future::pending().await,
                    }
                } => {
                    match event {
                        Ok(Some(line)) if workspace_event(&line) => {}
                        Ok(Some(_)) => continue,
                        _ => {
                            events = None;
                            retry_at = Instant::now() + Duration::from_secs(2);
                            continue;
                        }
                    }
                }
                _ = sleep_until(refresh_at.unwrap_or(retry_at)), if refresh_at.is_some() => {
                    refresh(&state).await;
                    refresh_at = None;
                    continue;
                }
                _ = sleep_until(retry_at), if events.is_none() => break,
            }
            refresh_at.get_or_insert_with(|| Instant::now() + Duration::from_millis(12));
        }
    }
}

fn workspace_event(line: &str) -> bool {
    let Some((kind, _)) = line.split_once(">>") else {
        return false;
    };
    matches!(
        kind.strip_suffix("v2").unwrap_or(kind),
        "workspace"
            | "focusedmon"
            | "createworkspace"
            | "destroyworkspace"
            | "moveworkspace"
            | "renameworkspace"
    )
}

async fn refresh(state: &State) {
    let Some(raw) = send_command("j/workspaces").await else {
        return;
    };
    let Ok(mut workspaces) = serde_json::from_str::<Vec<HyprWorkspace>>(&raw) else {
        return;
    };
    let active = send_command("j/activeworkspace")
        .await
        .and_then(|raw| serde_json::from_str::<HyprWorkspace>(&raw).ok());
    workspaces.sort_by_key(|ws| ws.id);
    ui::publish(
        state,
        workspaces
            .into_iter()
            .map(|ws| Workspace {
                target: WorkspaceTarget::HyprlandId(ws.id),
                icon: icon(&ws.name.unwrap_or_else(|| ws.id.to_string())),
                focused: active.as_ref().is_some_and(|a| a.id == ws.id),
            })
            .collect(),
    );
}

async fn send_command(command: &str) -> Option<String> {
    timeout(Duration::from_secs(2), request(command))
        .await
        .ok()?
}

async fn request(command: &str) -> Option<String> {
    let mut stream = UnixStream::connect(socket_path(".socket.sock")?)
        .await
        .ok()?;
    stream.write_all(command.as_bytes()).await.ok()?;
    stream.shutdown().await.ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).await.ok()?;
    Some(response)
}

fn socket_path(name: &str) -> Option<PathBuf> {
    let root = std::env::var_os("XDG_RUNTIME_DIR")?;
    let instance = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    Some(PathBuf::from(root).join("hypr").join(instance).join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_refreshes_for_workspace_changes() {
        assert!(workspace_event("workspace>>1"));
        assert!(workspace_event("createworkspacev2>>2,term"));
        assert!(workspace_event("focusedmonv2>>DP-1,4"));
        assert!(!workspace_event("activewindow>>foot,term"));
        assert!(!workspace_event("workspace"));
    }
}
