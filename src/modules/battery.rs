//! Battery of wireless gadgets (mouse, headphones, gamepad...), not of the PC.
//!
//! Two sources feed one list:
//! - UPower, which already tracks Bluetooth devices through BlueZ.
//! - Logitech Bolt receivers, which the kernel does not drive, read directly
//!   with HID++ over hidraw.
//!
//! Neither source polls. UPower signals changes; the Logitech side only asks a
//! device when the receiver says it (re)connected, then listens for the
//! battery events the device sends on its own, so a sleeping mouse is never
//! woken up. A gadget shows only while it is connected.
mod hidpp;
mod upower;

use crate::modules::ui;
use gtk4::prelude::*;
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Mouse,
    Keyboard,
    Headphones,
    Gamepad,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gadget {
    pub kind: Kind,
    pub name: String,
    pub percent: u8,
    pub charging: bool,
}

pub struct Battery {
    gadgets: watch::Receiver<Vec<Gadget>>,
}

pub fn start() -> Battery {
    let (upower_tx, upower) = watch::channel(Vec::new());
    let (logitech_tx, logitech) = watch::channel(Vec::new());
    let (tx, gadgets) = watch::channel(Vec::new());
    glib::MainContext::default().spawn_local(upower::observe(upower_tx));
    crate::runtime::handle().spawn(hidpp::observe(logitech_tx));
    glib::MainContext::default().spawn_local(combine(upower, logitech, tx));
    Battery { gadgets }
}

/// Merges both sources. A source that stops (no system bus, say) keeps its
/// last list and the other one goes on updating the bar.
async fn combine(
    mut upower: watch::Receiver<Vec<Gadget>>,
    mut logitech: watch::Receiver<Vec<Gadget>>,
    tx: watch::Sender<Vec<Gadget>>,
) {
    let (mut upower_open, mut logitech_open) = (true, true);
    while upower_open || logitech_open {
        let next = merge(&upower.borrow_and_update(), &logitech.borrow_and_update());
        ui::publish(&tx, next);
        tokio::select! {
            changed = upower.changed(), if upower_open => upower_open = changed.is_ok(),
            changed = logitech.changed(), if logitech_open => logitech_open = changed.is_ok(),
        }
    }
}

/// One list for the bar. If the kernel ever learns the receiver and UPower
/// reports the same device, keep UPower's entry and drop ours.
pub fn merge(upower: &[Gadget], logitech: &[Gadget]) -> Vec<Gadget> {
    let mut all = upower.to_vec();
    all.extend(
        logitech
            .iter()
            .filter(|ours| {
                !upower
                    .iter()
                    .any(|theirs| theirs.name.eq_ignore_ascii_case(&ours.name))
            })
            .cloned(),
    );
    all
}

fn icon(kind: Kind) -> char {
    match kind {
        Kind::Mouse => '\u{f8cc}',
        Kind::Keyboard => '\u{f11c}',
        Kind::Headphones => '\u{f025}',
        Kind::Gamepad => '\u{f11b}',
        Kind::Other => '\u{f240}',
    }
}

fn color(gadget: &Gadget) -> Option<&'static str> {
    if gadget.charging {
        return Some("#a6e3a1");
    }
    match gadget.percent {
        0..=20 => Some("#ff4fa3"),
        21..=40 => Some("#f9e2af"),
        _ => None,
    }
}

/// (label markup, tooltip). `None` when nothing is connected, so the button hides.
pub fn view(gadgets: &[Gadget]) -> Option<(String, String)> {
    if gadgets.is_empty() {
        return None;
    }
    let label = gadgets
        .iter()
        .map(|g| {
            let bolt = if g.charging { "\u{f0e7}" } else { "" };
            let text = format!("{}{bolt} {}%", icon(g.kind), g.percent);
            match color(g) {
                Some(c) => format!("<span foreground='{c}'>{text}</span>"),
                None => text,
            }
        })
        .collect::<Vec<_>>()
        .join("  ");
    let tip = gadgets
        .iter()
        .map(|g| {
            let state = if g.charging { " (charging)" } else { "" };
            format!("{}: {}%{state}", g.name, g.percent)
        })
        .collect::<Vec<_>>()
        .join("\n");
    Some((label, tip))
}

pub fn init(container: &gtk4::Box, source: &Battery) {
    let (btn, label) = ui::markup_button("");
    btn.set_widget_name("battery");
    btn.set_visible(false);
    container.append(&btn);
    let mut cache = String::new();
    ui::bind(&btn, &source.gadgets, move |btn, gadgets| {
        match view(gadgets) {
            Some((text, tip)) => {
                ui::set_markup(&label, &mut cache, text);
                btn.set_tooltip_text(Some(&tip));
                btn.set_visible(true);
            }
            None => btn.set_visible(false),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gadget(kind: Kind, name: &str, percent: u8, charging: bool) -> Gadget {
        Gadget {
            kind,
            name: name.into(),
            percent,
            charging,
        }
    }

    #[tokio::test]
    async fn one_source_stopping_does_not_freeze_the_other() {
        let (upower_tx, upower) = watch::channel(Vec::new());
        let (logitech_tx, logitech) = watch::channel(Vec::new());
        let (tx, mut merged) = watch::channel(Vec::new());
        let task = tokio::spawn(combine(upower, logitech, tx));
        // Let combine reach its wait, then stop UPower and let it notice.
        tokio::task::yield_now().await;
        drop(upower_tx);
        tokio::task::yield_now().await;
        let mouse = gadget(Kind::Mouse, "LIFT", 50, false);
        logitech_tx.send_replace(vec![mouse.clone()]);
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while merged.borrow_and_update().is_empty() {
                merged.changed().await.unwrap();
            }
        })
        .await
        .expect("the mouse reaches the bar");
        assert_eq!(*merged.borrow(), vec![mouse]);
        drop(logitech_tx);
        task.await.unwrap();
    }

    #[test]
    fn nothing_connected_hides_the_button() {
        assert_eq!(view(&[]), None);
    }

    #[test]
    fn view_lists_every_gadget_with_its_level() {
        let (label, tip) = view(&[
            gadget(Kind::Mouse, "LIFT", 50, false),
            gadget(Kind::Headphones, "WH-1000XM4", 15, false),
            gadget(Kind::Gamepad, "Pad", 30, true),
        ])
        .unwrap();
        assert_eq!(
            label,
            "\u{f8cc} 50%  \
             <span foreground='#ff4fa3'>\u{f025} 15%</span>  \
             <span foreground='#a6e3a1'>\u{f11b}\u{f0e7} 30%</span>"
        );
        assert_eq!(tip, "LIFT: 50%\nWH-1000XM4: 15%\nPad: 30% (charging)");
    }

    #[test]
    fn low_levels_change_colour() {
        let at = |p| color(&gadget(Kind::Mouse, "m", p, false));
        assert_eq!(at(20), Some("#ff4fa3"));
        assert_eq!(at(21), Some("#f9e2af"));
        assert_eq!(at(40), Some("#f9e2af"));
        assert_eq!(at(41), None);
    }

    #[test]
    fn merge_drops_our_copy_of_a_device_upower_already_has() {
        let upower = [gadget(
            Kind::Mouse,
            "Lift Vertical Ergonomic Mouse",
            51,
            false,
        )];
        let logitech = [
            gadget(Kind::Mouse, "LIFT VERTICAL ERGONOMIC MOUSE", 50, false),
            gadget(Kind::Keyboard, "MX Keys", 80, false),
        ];
        let merged = merge(&upower, &logitech);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].percent, 51);
        assert_eq!(merged[1].name, "MX Keys");
    }
}
