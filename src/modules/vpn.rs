//! VPN egress status, ported from the old vpn-status.py: NetBird mesh, its
//! exit node and Cloudflare WARP. Click toggles the exit node.
//!
//! It still asks the `netbird` and `warp-cli` CLIs (there is no cheaper API),
//! but no longer starts a Python interpreter every 10 s.
use crate::modules::ui;
use crate::runtime;
use gtk4::prelude::*;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

const EXIT_NODE: &str = "Fosc Cloud Exit Node";
const TIMEOUT: Duration = Duration::from_secs(6);
const EVERY: Duration = Duration::from_secs(10);

const ICON_WARP: &str = "\u{f0c2}";
const ICON_SHIELD: &str = "\u{f3ed}";
const ICON_GLOBE: &str = "\u{f57d}";
const ON: &str = "<span color='#a6e3a1'>\u{f00c}</span>";
const OFF: &str = "<span color='#f38ba8'>\u{f00d}</span>";
const UNKNOWN: &str = "<span color='#f9e2af'>\u{f128}</span>";

#[derive(Debug, Default, Clone, PartialEq)]
pub struct NetBird {
    /// None = could not ask (timeout, daemon down), not "disconnected".
    pub up: Option<bool>,
    pub exit_node: Option<String>,
    pub fqdn: String,
    pub peers: Option<(u64, u64)>,
    pub ip: String,
}

async fn run(program: &str, args: &[&str]) -> String {
    let fut = Command::new(program).args(args).kill_on_drop(true).output();
    match tokio::time::timeout(TIMEOUT, fut).await {
        Ok(Ok(out)) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
        _ => String::new(),
    }
}

/// "connected" is a substring of "disconnected": match the whole word.
pub fn parse_warp(out: &str) -> Option<bool> {
    if out.is_empty() {
        return None;
    }
    let lower = out.to_lowercase();
    Some(
        lower
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| w == "connected"),
    )
}

pub fn parse_netbird_status(raw: &str) -> NetBird {
    let mut nb = NetBird::default();
    let Ok(d) = serde_json::from_str::<serde_json::Value>(raw) else {
        return nb;
    };
    nb.up = Some(
        d.get("daemonStatus").and_then(|v| v.as_str()) == Some("Connected")
            && d.get("management")
                .and_then(|m| m.get("connected"))
                .and_then(|c| c.as_bool())
                .unwrap_or(false),
    );
    nb.fqdn = d
        .get("fqdn")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    nb.ip = d
        .get("netbirdIp")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .split('/')
        .next()
        .unwrap_or("")
        .to_string();
    if let Some(p) = d.get("peers")
        && let (Some(c), Some(t)) = (
            p.get("connected").and_then(|v| v.as_u64()),
            p.get("total").and_then(|v| v.as_u64()),
        )
    {
        nb.peers = Some((c, t));
    }
    nb
}

/// The JSON says `networks: null` even with an exit node, so read the routes list.
pub fn parse_selected_route(listing: &str) -> Option<String> {
    let mut current: Option<String> = None;
    let mut selected = None;
    for line in listing.lines().map(str::trim) {
        if let Some(id) = line.strip_prefix("- ID:") {
            current = Some(id.trim().to_string());
        } else if line.to_lowercase().starts_with("status:") {
            let l = line.to_lowercase();
            if !l.contains("not selected") && l.contains("selected") {
                selected = current.clone();
            }
        }
    }
    selected
}

async fn netbird_state() -> NetBird {
    let mut nb = parse_netbird_status(&run("netbird", &["status", "--json"]).await);
    nb.exit_node = parse_selected_route(&run("netbird", &["routes", "list"]).await);
    nb
}

fn marker(state: Option<bool>) -> &'static str {
    match state {
        Some(true) => ON,
        Some(false) => OFF,
        None => UNKNOWN,
    }
}

fn row(label: &str, on: Option<bool>, value: &str, note: &str) -> String {
    format!(
        "{} <b>{}</b>  <span size='smaller'>{}</span>\n   <span size='smaller' alpha='60%'>{}</span>",
        marker(on),
        ui::escape(label),
        ui::escape(value),
        ui::escape(note)
    )
}

/// (text, tooltip, class), same as the script's JSON.
pub fn view(nb: &NetBird, warp: Option<bool>) -> (String, String, String) {
    let elsewhere = nb.exit_node.is_some() || warp == Some(true);
    let (mut icons, mut classes) = (Vec::new(), Vec::new());
    if nb.exit_node.is_some() {
        icons.push(ICON_GLOBE);
        classes.push("exit");
    } else if nb.up == Some(true) {
        icons.push(ICON_SHIELD);
        classes.push("netbird");
    }
    if warp == Some(true) {
        icons.push(ICON_WARP);
        classes.push("warp");
    }
    let peers = nb
        .peers
        .map(|(c, t)| format!("{c}/{t} peers"))
        .unwrap_or_else(|| "no peer data".into());
    let status = |s: Option<bool>, none: &str| match s {
        Some(true) => "Connected".to_string(),
        Some(false) => "Disconnected".to_string(),
        None => none.to_string(),
    };
    let mut lines = vec![
        "<b>Network egress</b>".to_string(),
        format!(
            "<span size='smaller' alpha='70%'>Leaving through {}</span>",
            if elsewhere {
                "a tunnel"
            } else {
                "your own ISP"
            }
        ),
        String::new(),
        row(
            "NetBird mesh",
            nb.up,
            &status(nb.up, "Status unavailable"),
            &format!("Private WireGuard mesh · {peers}"),
        ),
        row(
            "Exit node",
            nb.up.map(|_| nb.exit_node.is_some()),
            nb.exit_node.as_deref().unwrap_or("Not selected"),
            "Routes all traffic out through the remote peer",
        ),
        row(
            "Cloudflare WARP",
            warp,
            &status(warp, "Not installed"),
            "Bypasses ISP blocks, but many services reject its IPs",
        ),
        String::new(),
    ];
    if !nb.fqdn.is_empty() {
        let ip = if nb.ip.is_empty() {
            String::new()
        } else {
            format!(" · {}", ui::escape(&nb.ip))
        };
        lines.push(format!(
            "<span size='smaller' alpha='60%'>{}{}</span>",
            ui::escape(&nb.fqdn),
            ip
        ));
    }
    lines.push("<span size='smaller' alpha='60%'>Click to toggle the exit node</span>".into());
    let class = if classes.is_empty() {
        "off".to_string()
    } else {
        classes.join("-")
    };
    (icons.join(" "), lines.join("\n"), class)
}

pub fn init(container: &gtk4::Box) {
    let (btn, label) = ui::markup_button("");
    btn.set_widget_name("custom-vpn");
    container.append(&btn);

    let refresh = Arc::new(tokio::sync::Notify::new());
    crate::signals::on_rtmin(9, refresh.clone());
    {
        let refresh = refresh.clone();
        btn.connect_clicked(move |b| {
            if b.has_css_class("busy") {
                return; // a switch is already running
            }
            // The icon pulses while the switch runs (GodGMN's loading pulse).
            b.add_css_class("busy");
            let refresh = refresh.clone();
            let job = runtime::handle().spawn(async move {
                // Never select blindly when the routes cannot be read.
                if run("netbird", &["routes", "list"]).await.contains("- ID:") {
                    let on = netbird_state().await.exit_node.is_some();
                    let verb = if on { "deselect" } else { "select" };
                    run("netbird", &["routes", verb, EXIT_NODE]).await;
                }
                refresh.notify_one();
            });
            let b = b.downgrade();
            glib::MainContext::default().spawn_local(async move {
                let _ = job.await;
                if let Some(b) = b.upgrade() {
                    b.remove_css_class("busy");
                }
            });
        });
    }

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(String, String, String)>();
    glib::MainContext::default().spawn_local(async move {
        let (mut cache, mut class) = (String::new(), String::new());
        while let Some((text, tip, c)) = rx.recv().await {
            ui::set_markup(&label, &mut cache, text);
            btn.set_tooltip_markup(Some(&tip));
            ui::swap_class(&btn, &mut class, &c);
        }
    });

    runtime::handle().spawn(async move {
        let mut last = None;
        loop {
            let (warp_out, nb) = tokio::join!(
                run("warp-cli", &["--accept-tos", "status"]),
                netbird_state()
            );
            let v = view(&nb, parse_warp(&warp_out));
            if last.as_ref() != Some(&v) {
                if tx.send(v.clone()).is_err() {
                    break;
                }
                last = Some(v);
            }
            tokio::select! {
                _ = tokio::time::sleep(EVERY) => {},
                _ = refresh.notified() => {},
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_warp_whole_word() {
        assert_eq!(
            parse_warp("Status update: Connected\nNetwork: healthy"),
            Some(true)
        );
        assert_eq!(parse_warp("Status update: Disconnected"), Some(false));
        assert_eq!(parse_warp(""), None);
    }

    #[test]
    fn parse_netbird_status_cases() {
        let raw = r#"{"daemonStatus":"Connected","management":{"connected":true},"fqdn":"box.netbird.cloud","netbirdIp":"100.92.1.2/16","peers":{"connected":3,"total":5}}"#;
        let nb = parse_netbird_status(raw);
        assert_eq!(nb.up, Some(true));
        assert_eq!(nb.ip, "100.92.1.2");
        assert_eq!(nb.peers, Some((3, 5)));
        let down = parse_netbird_status(
            r#"{"daemonStatus":"Connected","management":{"connected":false}}"#,
        );
        assert_eq!(down.up, Some(false), "management down means not up");
        assert_eq!(
            parse_netbird_status("").up,
            None,
            "no answer is unknown, not down"
        );
    }

    #[test]
    fn parse_selected_route_cases() {
        let listing = "Available Networks:\n\n  - ID: Home LAN\n    Status: Not Selected\n\n  - ID: Fosc Cloud Exit Node\n    Status: Selected\n";
        assert_eq!(
            parse_selected_route(listing),
            Some("Fosc Cloud Exit Node".into())
        );
        assert_eq!(
            parse_selected_route("  - ID: A\n    Status: Not Selected\n"),
            None
        );
        assert_eq!(parse_selected_route(""), None);
    }

    #[test]
    fn view_classes() {
        let up = NetBird {
            up: Some(true),
            ..Default::default()
        };
        assert_eq!(view(&up, Some(false)).2, "netbird");
        let exit = NetBird {
            exit_node: Some("X".into()),
            ..up.clone()
        };
        assert_eq!(view(&exit, Some(true)).2, "exit-warp");
        assert_eq!(view(&exit, None).0, ICON_GLOBE);
        assert_eq!(view(&NetBird::default(), None).2, "off");
        assert!(view(&up, None).1.contains("your own ISP"));
    }
}
