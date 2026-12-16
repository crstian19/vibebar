//! Network: the default-route interface and its address, from netlink events
//! instead of polling. Up/down rates are sampled only while the pointer is on
//! the module (they unfold next to the address and fill the tooltip).
mod link;
pub mod manager;
mod rates;
mod wifi;

use crate::modules::ui;
use gtk4::prelude::*;
use gtk4::{Box, Button, Label, Orientation};
use std::cell::Cell;
use std::rc::Rc;
use tokio::sync::watch;

#[derive(PartialEq)]
struct Connection {
    link: link::Link,
    wifi: wifi::Wifi,
}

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

impl NetworkInfo {
    fn new(connection: Option<&Connection>, rates: Option<rates::Rates>) -> Self {
        let rates = rates.unwrap_or(rates::Rates { down: 0, up: 0 });
        let Some(c) = connection else {
            return Self {
                interface: "none".into(),
                ssid: None,
                conn_type: "Disconnected".into(),
                ip_cidr: "0.0.0.0/0".into(),
                strength: None,
                frequency: None,
                up_speed: 0,
                down_speed: 0,
            };
        };
        Self {
            interface: c.link.interface.clone(),
            ssid: c.wifi.ssid.clone(),
            conn_type: if c.link.wireless { "WiFi" } else { "Ethernet" }.into(),
            ip_cidr: c.link.ip_cidr.clone(),
            strength: c.wifi.strength.map(u32::from),
            frequency: c.wifi.frequency,
            up_speed: rates.up,
            down_speed: rates.down,
        }
    }
}

/// One set of observers for the whole bar, shared by every monitor.
pub struct Network {
    connection: watch::Receiver<Option<Connection>>,
    rates: watch::Receiver<Option<rates::Rates>>,
    /// How many modules have the pointer on them; rates are sampled while > 0.
    viewers: Rc<Cell<usize>>,
    visible: watch::Sender<bool>,
}

pub fn start() -> Network {
    let (link_tx, link) = watch::channel(None);
    let (connection_tx, connection) = watch::channel(None);
    let (visible, open) = watch::channel(false);
    let (rate_tx, rates) = watch::channel(None);
    let runtime = crate::runtime::handle();
    runtime.spawn(link::observe(link_tx));
    runtime.spawn(rates::observe(link.clone(), open.clone(), rate_tx));
    glib::MainContext::default().spawn_local(wifi::observe(link, open, connection_tx));
    Network {
        connection,
        rates,
        viewers: Rc::new(Cell::new(0)),
        visible,
    }
}

/// `compact` leaves the address to the tooltip.
pub fn init(container: &gtk4::Box, network: &Network, compact: bool) -> Button {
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
    let (r, viewers, visible) = (
        reveal.clone(),
        network.viewers.clone(),
        network.visible.clone(),
    );
    motion.connect_enter(move |_, _, _| {
        r.set_reveal_child(true);
        viewers.set(viewers.get() + 1);
        if viewers.get() == 1 {
            visible.send_replace(true);
        }
    });
    let (r, viewers, visible) = (
        reveal.clone(),
        network.viewers.clone(),
        network.visible.clone(),
    );
    motion.connect_leave(move |_| {
        r.set_reveal_child(false);
        viewers.set(viewers.get().saturating_sub(1));
        if viewers.get() == 0 {
            visible.send_replace(false);
        }
    });
    btn.add_controller(motion);

    // `bind` holds its channel's read lock while rendering, so each side passes
    // its own value in and only borrows the other channel.
    let set_tooltip = {
        let btn = btn.clone();
        let last = Rc::new(std::cell::RefCell::new(String::new()));
        move |connection: Option<&Connection>, sample: Option<rates::Rates>| {
            // It would cover the module's own panel.
            let tip = if btn.has_css_class("panel-open") {
                String::new()
            } else {
                tooltip_text(&NetworkInfo::new(connection, sample))
            };
            if *last.borrow() != tip {
                btn.set_tooltip_text(Some(&tip).filter(|t| !t.is_empty()).map(String::as_str));
                last.replace(tip);
            }
        }
    };

    let mut last_text = String::new();
    let (tip, rates_rx) = (set_tooltip.clone(), network.rates.clone());
    ui::bind(&label, &network.connection, move |label, connection| {
        let info = NetworkInfo::new(connection.as_ref(), None);
        let text = display_text(&info);
        let text = if compact { icon_only(&text) } else { text };
        ui::set_markup(label, &mut last_text, text);
        let sample = *rates_rx.borrow();
        tip(connection.as_ref(), sample);
    });
    let connection_rx = network.connection.clone();
    ui::bind(&rates, &network.rates, move |rates, sample| {
        let (up, down) = sample.map_or((0, 0), |r| (r.up, r.down));
        rates.set_text(&format!(
            "↑{} ↓{}",
            format_rate(up as f64 / 8.0, "B"),
            format_rate(down as f64 / 8.0, "B")
        ));
        set_tooltip(connection_rx.borrow().as_ref(), *sample);
    });
    btn
}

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

/// The coloured icon of a label, without the text after it.
fn icon_only(markup: &str) -> String {
    const END: &str = "</span>";
    let end = markup.find(END).map_or(markup.len(), |i| i + END.len());
    markup[..end].to_string()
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
            let icon = icon_only(want);
            assert!(
                want.starts_with(&icon) && icon.ends_with("</span>"),
                "{name}"
            );
            assert!(!icon.contains("192.168"), "{name}");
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
