//! Gadgets UPower knows about: Bluetooth headphones, mice, gamepads...
//! BlueZ removes a device's battery when it disconnects, and UPower then drops
//! the device, so the list already holds only connected gadgets.
use super::{Gadget, Kind};
use crate::modules::ui;
use gtk4::gio;
use gtk4::prelude::*;
use std::collections::HashMap;
use tokio::sync::watch;

const NAME: &str = "org.freedesktop.UPower";
const PATH: &str = "/org/freedesktop/UPower";
const DEVICE: &str = "org.freedesktop.UPower.Device";

/// UPower's `Type`. Line power, the PC's own battery, UPSes and monitors are
/// not gadgets.
pub(super) fn kind(device_type: u32) -> Option<Kind> {
    match device_type {
        5 => Some(Kind::Mouse),
        6 => Some(Kind::Keyboard),
        12 => Some(Kind::Gamepad),
        17 | 18 => Some(Kind::Headphones),
        7..=11 | 13..=16 | 19.. => Some(Kind::Other),
        _ => None,
    }
}

/// UPower's `State`: 1 charging, 4 fully charged (still on the cable).
fn charging(state: u32) -> bool {
    matches!(state, 1 | 4)
}

pub(super) struct Props {
    pub device_type: u32,
    pub power_supply: bool,
    pub present: bool,
    pub percentage: f64,
    pub state: u32,
    pub model: String,
}

pub(super) fn gadget(props: &Props) -> Option<Gadget> {
    if props.power_supply || !props.present {
        return None;
    }
    let kind = kind(props.device_type)?;
    let name = if props.model.trim().is_empty() {
        "Device".to_string()
    } else {
        props.model.trim().to_string()
    };
    Some(Gadget {
        kind,
        name,
        percent: props.percentage.round().clamp(0.0, 100.0) as u8,
        charging: charging(props.state),
    })
}

pub(super) async fn observe(tx: watch::Sender<Vec<Gadget>>) {
    let bus = match gio::bus_get_future(gio::BusType::System).await {
        Ok(bus) => bus,
        Err(error) => {
            eprintln!("[battery] no system bus: {error}");
            return;
        }
    };
    let (wake, mut changed) = watch::channel(());
    // Any signal from UPower (device added or removed, a property changed,
    // UPower restarted) means the list may have changed.
    let _subscription = bus.subscribe_to_signal(
        Some(NAME),
        None,
        None,
        None,
        None,
        gio::DBusSignalFlags::NONE,
        move |_| {
            wake.send_replace(());
        },
    );
    loop {
        ui::publish(&tx, list(&bus).await.unwrap_or_default());
        if changed.changed().await.is_err() {
            break;
        }
    }
}

async fn list(bus: &gio::DBusConnection) -> Option<Vec<Gadget>> {
    let reply = bus
        .call_future(
            Some(NAME),
            PATH,
            NAME,
            "EnumerateDevices",
            None,
            None,
            // UPower is usually started on demand: let this call start it.
            gio::DBusCallFlags::NONE,
            3000,
        )
        .await
        .ok()?;
    let paths = reply.child_value(0);
    let mut gadgets = Vec::new();
    for i in 0..paths.n_children() {
        let Some(path) = paths.child_value(i).str().map(str::to_string) else {
            continue;
        };
        if let Some(gadget) = props(bus, &path).await.as_ref().and_then(gadget) {
            gadgets.push(gadget);
        }
    }
    Some(gadgets)
}

async fn props(bus: &gio::DBusConnection, path: &str) -> Option<Props> {
    let reply = bus
        .call_future(
            Some(NAME),
            path,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            Some(&(DEVICE,).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            3000,
        )
        .await
        .ok()?;
    let map: HashMap<String, glib::Variant> = reply.child_value(0).get()?;
    let get = |key: &str| map.get(key);
    Some(Props {
        device_type: get("Type")?.get()?,
        power_supply: get("PowerSupply").and_then(|v| v.get()).unwrap_or(false),
        present: get("IsPresent").and_then(|v| v.get()).unwrap_or(true),
        percentage: get("Percentage").and_then(|v| v.get()).unwrap_or(0.0),
        state: get("State").and_then(|v| v.get()).unwrap_or(0),
        model: get("Model").and_then(|v| v.get()).unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(device_type: u32) -> Props {
        Props {
            device_type,
            power_supply: false,
            present: true,
            percentage: 64.6,
            state: 2,
            model: " WH-1000XM4 ".into(),
        }
    }

    #[test]
    fn only_gadgets_are_kept() {
        // 0 unknown, 1 line power, 2 battery, 3 UPS, 4 monitor.
        for t in 0..=4 {
            assert_eq!(kind(t), None, "type {t}");
        }
        assert_eq!(kind(5), Some(Kind::Mouse));
        assert_eq!(kind(12), Some(Kind::Gamepad));
        assert_eq!(kind(17), Some(Kind::Headphones));
        assert_eq!(kind(18), Some(Kind::Headphones));
        assert_eq!(kind(8), Some(Kind::Other));
    }

    #[test]
    fn gadget_from_properties() {
        assert_eq!(
            gadget(&props(18)),
            Some(Gadget {
                kind: Kind::Headphones,
                name: "WH-1000XM4".into(),
                percent: 65,
                charging: false,
            })
        );
        let pc = Props {
            power_supply: true,
            ..props(5)
        };
        assert_eq!(gadget(&pc), None, "the PC's own supply");
        let gone = Props {
            present: false,
            ..props(5)
        };
        assert_eq!(gadget(&gone), None);
        let plugged = Props {
            state: 1,
            model: String::new(),
            ..props(5)
        };
        let g = gadget(&plugged).unwrap();
        assert!(g.charging);
        assert_eq!(g.name, "Device");
    }
}
