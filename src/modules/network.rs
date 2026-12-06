use crate::modules::ui;
use gtk4::prelude::*;
use gtk4::{Box, Button, Label, Orientation};
use std::fs;
use std::process::Command;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct NetworkInfo {
    pub interface: String,
    pub ssid: Option<String>,
    pub conn_type: String,
    pub ip_cidr: String,
    pub strength: Option<u32>,
    pub frequency: Option<u32>,
    pub up_speed: u64,
    pub down_speed: u64,
}

pub fn init(container: &gtk4::Box) {
    let module_box = Box::new(Orientation::Horizontal, 0);
    module_box.set_widget_name("network-module");
    container.append(&module_box);

    let label = Label::builder().use_markup(true).build();
    // Live up/down rates unfold next to the address on hover.
    let rates = Label::new(None);
    rates.add_css_class("net-rates");
    rates.set_margin_start(7);
    let reveal = gtk4::Revealer::builder()
        .transition_type(gtk4::RevealerTransitionType::SlideRight)
        .transition_duration(260)
        .child(&rates)
        .build();
    let row = Box::new(Orientation::Horizontal, 0);
    row.append(&label);
    row.append(&reveal);
    let btn = Button::new();
    btn.add_css_class("btn");
    btn.set_child(Some(&row));
    module_box.append(&btn);
    let motion = gtk4::EventControllerMotion::new();
    let r = reveal.clone();
    motion.connect_enter(move |_, _, _| r.set_reveal_child(true));
    let r = reveal.clone();
    motion.connect_leave(move |_| r.set_reveal_child(false));
    btn.add_controller(motion);

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(String, NetworkInfo)>();

    let btn_clone = btn.clone();
    gtk4::glib::MainContext::default().spawn_local(async move {
        let mut last_display_text = String::new();
        let mut last_tooltip = String::new();
        while let Some((display_text, info)) = rx.recv().await {
            if display_text != last_display_text {
                label.set_markup(&display_text);
                last_display_text = display_text;
            }
            if reveal.reveals_child() {
                rates.set_text(&format!(
                    "↑{} ↓{}",
                    format_rate(info.up_speed as f64 / 8.0, "B"),
                    format_rate(info.down_speed as f64 / 8.0, "B")
                ));
            }
            let tip = tooltip_text(&info);
            if tip != last_tooltip {
                btn_clone.set_tooltip_text(Some(&tip));
                last_tooltip = tip;
            }
        }
    });

    std::thread::spawn(move || {
        let mut last_rx = 0u64;
        let mut last_tx = 0u64;
        let mut last_iface = String::new();
        let mut last_external_check = 0u32;
        let mut current_ip = "0.0.0.0/0".to_string();
        let mut current_ssid: Option<String> = None;

        loop {
            let mut info = NetworkInfo {
                interface: "none".to_string(),
                ssid: None,
                conn_type: "Disconnected".to_string(),
                ip_cidr: current_ip.clone(),
                strength: None,
                frequency: None,
                up_speed: 0,
                down_speed: 0,
            };

            if let Ok(route_content) = fs::read_to_string("/proc/net/route") {
                let mut best_iface = None;
                let mut min_metric = u32::MAX;

                for line in route_content.lines().skip(1) {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if is_default_route(&parts) {
                        let iface = parts[0].to_string();
                        if is_virtual_interface(&iface) {
                            continue;
                        }
                        let metric = parts[6].parse::<u32>().unwrap_or(u32::MAX);
                        if metric < min_metric {
                            min_metric = metric;
                            best_iface = Some(iface);
                        }
                    }
                }

                if let Some(iface) = best_iface {
                    // Reset bits counters if interface changed
                    if iface != last_iface {
                        last_rx = 0;
                        last_tx = 0;
                        last_iface = iface.clone();
                        current_ip = "0.0.0.0/0".to_string();
                        current_ssid = None;
                        // Force info update on change
                        last_external_check = 0;
                    }

                    info.interface = iface.clone();
                    let is_wifi = fs::metadata(format!("/sys/class/net/{}/wireless", iface))
                        .is_ok()
                        || fs::metadata(format!("/sys/class/net/{}/phy80211", iface)).is_ok();

                    info.conn_type = if is_wifi {
                        "WiFi".to_string()
                    } else {
                        "Ethernet".to_string()
                    };

                    if last_external_check == 0 {
                        current_ip = "0.0.0.0/0".to_string();
                        current_ssid = None;
                    }

                    if is_wifi && last_external_check == 0 {
                        if let Ok(output) = Command::new("iwgetid").arg(&iface).arg("-r").output() {
                            let s = String::from_utf8_lossy(&output.stdout).trim().to_string();
                            current_ssid = if !s.is_empty() { Some(s) } else { None };
                        }

                        // Signal Strength & Frequency
                        if let Ok(wireless) = fs::read_to_string("/proc/net/wireless") {
                            for line in wireless.lines().skip(2) {
                                if line.contains(&iface) {
                                    let parts: Vec<&str> = line.split_whitespace().collect();
                                    if let Some(lvl) = parts.get(3) {
                                        let level =
                                            lvl.trim_end_matches('.').parse::<f32>().unwrap_or(0.0);
                                        let strength =
                                            ((level + 100.0) * 2.0).clamp(0.0, 100.0) as u32;
                                        info.strength = Some(strength);
                                    }
                                }
                            }
                        }

                        info.frequency = None;
                    }

                    info.ssid = current_ssid.clone();

                    if last_external_check == 0
                        && let Ok(output) = Command::new("ip")
                            .arg("-4")
                            .arg("addr")
                            .arg("show")
                            .arg(&iface)
                            .output()
                    {
                        let stdout = String::from_utf8_lossy(&output.stdout);
                        for line in stdout.lines() {
                            let parts: Vec<&str> = line.split_whitespace().collect();
                            if let Some(pos) = parts.iter().position(|&r| r == "inet")
                                && let Some(addr) = parts.get(pos + 1)
                            {
                                current_ip = addr.to_string();
                                break;
                            }
                        }
                    }
                    info.ip_cidr = current_ip.clone();

                    if let Some((current_rx, current_tx)) = read_interface_bytes(&iface) {
                        if last_rx > 0 {
                            info.down_speed = current_rx.saturating_sub(last_rx) * 8;
                            info.up_speed = current_tx.saturating_sub(last_tx) * 8;
                        }

                        last_rx = current_rx;
                        last_tx = current_tx;
                    }
                } else {
                    last_rx = 0;
                    last_tx = 0;
                    last_iface.clear();
                    current_ip = "0.0.0.0/0".to_string();
                    current_ssid = None;
                    info.ip_cidr = current_ip.clone();
                }
            }

            let display_text = display_text(&info);

            if tx.send((display_text, info)).is_err() {
                break;
            }

            last_external_check = (last_external_check + 1) % 60; // Check SSID/IP every 60 ticks
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

fn read_interface_bytes(iface: &str) -> Option<(u64, u64)> {
    let dev = fs::read_to_string("/proc/net/dev").ok()?;
    for line in dev.lines().skip(2) {
        let (name, stats) = line.split_once(':')?;
        if name.trim() != iface {
            continue;
        }

        let mut parts = stats.split_whitespace();
        let rx = parts.next()?.parse::<u64>().ok()?;
        let tx = parts.nth(7)?.parse::<u64>().ok()?;
        return Some((rx, tx));
    }

    None
}

fn is_virtual_interface(iface: &str) -> bool {
    let virtual_prefixes = [
        "veth", "docker", "br-", "virbr", "cni", "lxc", "tun0", "tap",
    ];
    let virtual_names = ["lo", "docker0", "virbr0"];

    if virtual_names.contains(&iface) {
        return true;
    }

    for prefix in &virtual_prefixes {
        if iface.starts_with(prefix) {
            return true;
        }
    }

    if let Ok(device_type) = fs::read_to_string(format!("/sys/class/net/{}/type", iface))
        && device_type.trim() == "3"
    {
        return true;
    }

    false
}

/// Waybar-style bandwidth with a decimal prefix.
pub fn format_rate(value: f64, unit: &str) -> String {
    let prefixes = ["", "k", "M", "G"];
    let mut v = value;
    let mut i = 0;
    while v >= 1000.0 && i < prefixes.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    format!("{v:.1}{}{unit}", prefixes[i])
}

/// Tooltip in the formats of the old Waybar config.
pub fn tooltip_text(info: &NetworkInfo) -> String {
    if info.interface == "none" {
        return "Disconnected".to_string();
    }
    let ip = info.ip_cidr.split('/').next().unwrap_or("0.0.0.0");
    if info.conn_type == "WiFi" {
        format!(
            "\u{f1eb}  {} @ {}\nIP: {}\nStrength: {}%\nFreq: {}MHz\n\u{f062} {} \u{f063} {}",
            info.interface,
            info.ssid.as_deref().unwrap_or(""),
            ip,
            info.strength.unwrap_or(0),
            info.frequency.unwrap_or(0),
            format_rate(info.up_speed as f64, "b/s"),
            format_rate(info.down_speed as f64, "b/s"),
        )
    } else {
        format!(
            "\u{f066} {}\nIP: {}\n\u{f062} {} \u{f063} {}",
            info.interface,
            ip,
            format_rate(info.up_speed as f64 / 8.0, "B/s"),
            format_rate(info.down_speed as f64 / 8.0, "B/s"),
        )
    }
}

// Only an up route with a zero destination and mask is a default route.
// A zero gateway also occurs on ordinary directly connected subnet routes.
fn is_default_route(parts: &[&str]) -> bool {
    parts.len() > 7
        && parts[1] == "00000000"
        && parts[7] == "00000000"
        && u32::from_str_radix(parts[3], 16).is_ok_and(|flags| flags & 1 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_only_up_default_routes() {
        for (line, expected) in [
            ("eth0 00000000 0101A8C0 0003 0 0 100 00000000", true),
            ("eth0 0001A8C0 00000000 0001 0 0 0 00FFFFFF", false),
            ("eth0 00000000 0101A8C0 0002 0 0 100 00000000", false),
            ("eth0 00000000 00000000 0001 0 0 100 00000000", true),
            ("eth0 00000000", false),
        ] {
            assert_eq!(
                is_default_route(&line.split_whitespace().collect::<Vec<_>>()),
                expected
            );
        }
    }
}

/// Label text with the same formats as the old Waybar network module.
/// Glow label markup: purple network icon and the address without the mask.
pub fn display_text(info: &NetworkInfo) -> String {
    if info.interface == "none" {
        return "<span foreground='#ff4fa3'>\u{26a0}</span> offline".to_string();
    }
    let ip = info.ip_cidr.split('/').next().unwrap_or("0.0.0.0");
    if info.conn_type == "WiFi" {
        format!(
            "<span foreground='#9b8eff'>\u{f1eb}</span> {} {}",
            ui::escape(info.ssid.as_deref().unwrap_or("")),
            ip
        )
    } else {
        format!("<span foreground='#9b8eff'>\u{f796}</span> {ip}")
    }
}

#[cfg(test)]
mod display_tests {
    use super::*;

    fn info(interface: &str, conn_type: &str, ssid: Option<&str>) -> NetworkInfo {
        NetworkInfo {
            interface: interface.into(),
            ssid: ssid.map(Into::into),
            conn_type: conn_type.into(),
            ip_cidr: "192.168.1.10/24".into(),
            strength: None,
            frequency: None,
            up_speed: 0,
            down_speed: 0,
        }
    }

    #[test]
    fn display_text_cases() {
        let cases = [
            (
                "ethernet",
                info("enp5s0", "Ethernet", None),
                "<span foreground='#9b8eff'>\u{f796}</span> 192.168.1.10",
            ),
            (
                "wifi",
                info("wlan0", "WiFi", Some("home")),
                "<span foreground='#9b8eff'>\u{f1eb}</span> home 192.168.1.10",
            ),
            (
                "disconnected",
                info("none", "Disconnected", None),
                "<span foreground='#ff4fa3'>\u{26a0}</span> offline",
            ),
        ];
        for (name, i, want) in cases {
            assert_eq!(display_text(&i), want, "{name}");
        }
    }

    #[test]
    fn format_rate_cases() {
        assert_eq!(format_rate(0.0, "B/s"), "0.0B/s");
        assert_eq!(format_rate(999.0, "B/s"), "999.0B/s");
        assert_eq!(format_rate(1500.0, "B/s"), "1.5kB/s");
        assert_eq!(format_rate(2_500_000.0, "b/s"), "2.5Mb/s");
    }

    #[test]
    fn tooltip_ethernet_uses_bytes() {
        let mut i = info("enp5s0", "Ethernet", None);
        i.down_speed = 8_000; // bits/s
        assert_eq!(
            tooltip_text(&i),
            "\u{f066} enp5s0\nIP: 192.168.1.10\n\u{f062} 0.0B/s \u{f063} 1.0kB/s"
        );
    }
}
