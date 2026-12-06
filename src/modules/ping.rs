//! Round-trip time to 1.0.0.1 plus the public IP (old info-pingrtt.sh).
//!
//! The script asked ifconfig.me for the public IP on every 5 s run; here the IP
//! is fetched every 5 minutes and only the ping runs every 5 s.
use crate::modules::ui;
use crate::runtime;
use gtk4::prelude::*;
use std::time::{Duration, Instant};
use tokio::process::Command;

const HOST: &str = "1.0.0.1";
const PING_EVERY: Duration = Duration::from_secs(5);
const IP_EVERY: Duration = Duration::from_secs(300);
/// After a failed lookup (network not up yet, rate limit) try again sooner.
const IP_RETRY: Duration = Duration::from_secs(30);

/// The body of ifconfig.me/ip, only if it really is an address.
pub fn parse_ip(body: &str) -> Option<String> {
    let ip = body.trim();
    ip.parse::<std::net::IpAddr>().ok().map(|_| ip.to_string())
}

/// Pulls the integer part of `time=12.3 ms` out of ping's output.
pub fn parse_rtt(out: &str) -> Option<u32> {
    let rest = &out[out.find("time=")? + 5..];
    let num: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    num.parse().ok()
}

pub fn view(rtt: Option<u32>, ip: &str) -> String {
    match rtt {
        None => "No Internet \u{f057}".to_string(),
        Some(ms) => {
            let icon = match ms {
                0..50 => '\u{f058}',
                50..150 => '\u{f06a}',
                _ => '\u{f056}',
            };
            ui::truncate(&format!("{icon} {ms} ms - {ip}"), 40)
        }
    }
}

pub fn init(container: &gtk4::Box) {
    let (btn, label) = ui::label_button("");
    btn.set_widget_name("custom-ping");
    container.append(&btn);

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    glib::MainContext::default().spawn_local(async move {
        let mut cache = String::new();
        while let Some(text) = rx.recv().await {
            ui::set_label(&label, &mut cache, text);
        }
    });

    runtime::handle().spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_default();
        let mut ip = String::new();
        let mut next_ip_at = Instant::now();
        loop {
            if Instant::now() >= next_ip_at {
                let fetched = match client.get("https://ifconfig.me/ip").send().await {
                    Ok(resp) => match resp.error_for_status() {
                        Ok(resp) => resp.text().await.ok().as_deref().and_then(parse_ip),
                        Err(_) => None,
                    },
                    Err(_) => None,
                };
                next_ip_at = Instant::now()
                    + match fetched {
                        Some(new_ip) => {
                            ip = new_ip;
                            IP_EVERY
                        }
                        None => IP_RETRY,
                    };
            }
            let rtt = Command::new("ping")
                .args(["-n", "-c", "1", "-W", "1", HOST])
                .output()
                .await
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| parse_rtt(&String::from_utf8_lossy(&o.stdout)));
            if tx.send(view(rtt, &ip)).is_err() {
                break;
            }
            tokio::time::sleep(PING_EVERY).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rtt_cases() {
        let cases = [
            (
                "64 bytes from 1.0.0.1: icmp_seq=1 ttl=58 time=12.3 ms",
                Some(12),
            ),
            (
                "64 bytes from 1.0.0.1: icmp_seq=1 ttl=58 time=7 ms",
                Some(7),
            ),
            ("1 packets transmitted, 0 received", None),
            ("time= ms", None),
            ("", None),
        ];
        for (input, want) in cases {
            assert_eq!(parse_rtt(input), want, "{input:?}");
        }
    }

    #[test]
    fn parse_ip_rejects_html() {
        assert_eq!(parse_ip("192.0.2.89\n"), Some("192.0.2.89".into()));
        assert_eq!(
            parse_ip("2001:db8:3:20::1"),
            Some("2001:db8:3:20::1".into())
        );
        assert_eq!(parse_ip("<html><head>429</head></html>"), None);
        assert_eq!(parse_ip(""), None);
    }

    #[test]
    fn view_thresholds() {
        assert_eq!(view(None, "1.2.3.4"), "No Internet \u{f057}");
        assert!(view(Some(49), "ip").starts_with('\u{f058}'));
        assert!(view(Some(50), "ip").starts_with('\u{f06a}'));
        assert!(view(Some(150), "ip").starts_with('\u{f056}'));
        assert_eq!(view(Some(12), "1.2.3.4"), "\u{f058} 12 ms - 1.2.3.4");
        let v6 = view(Some(15), "2001:db8:3:20:2207:6c4f:b0aa:e029");
        assert_eq!(v6.chars().count(), 40, "max-length 40 like Waybar");
    }
}
