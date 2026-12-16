//! Bluetooth devices through BlueZ: turn it on, connect, disconnect and pair.
use crate::modules::dbus::{self, Objects, Service};
use gtk4::{gio, prelude::*};

const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const AGENT: &str = "/me/crstian/vibebar/agent";
const AGENT_XML: &str = r#"<node><interface name="org.bluez.Agent1">
<method name="Release"/><method name="Cancel"/>
<method name="RequestAuthorization"><arg type="o" direction="in"/></method>
<method name="AuthorizeService"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
</interface></node>"#;

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    path: String,
    pub name: String,
    pub icon: &'static str,
    pub paired: bool,
    pub connected: bool,
    pub battery: Option<u8>,
}

impl Device {
    /// The same one, whatever it is doing now.
    pub fn same(&self, other: &Self) -> bool {
        self.path == other.path
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bluetooth {
    adapter: String,
    pub on: bool,
    pub searching: bool,
    /// Connected first, then paired, then what a search found.
    pub devices: Vec<Device>,
}

pub struct Bluez(Service);

impl Bluez {
    pub async fn new() -> Option<Self> {
        Service::new(BLUEZ).await.map(Self)
    }

    /// None without BlueZ or without an adapter.
    pub async fn read(&self) -> Option<Bluetooth> {
        bluetooth(&self.0.objects("/").await?)
    }

    pub async fn set_on(&self, b: &Bluetooth, on: bool) -> Result<(), String> {
        self.0
            .set(&b.adapter, ADAPTER, "Powered", on.to_variant())
            .await
    }

    /// BlueZ ends the search by itself if the bar goes away.
    pub async fn search(&self, b: &Bluetooth, on: bool) -> Result<(), String> {
        let method = if on {
            "StartDiscovery"
        } else {
            "StopDiscovery"
        };
        self.0
            .call(&b.adapter, ADAPTER, method, None, 10_000)
            .await
            .map(|_| ())
    }

    /// Connects, disconnects, or pairs and connects: what a click means now.
    pub async fn toggle(&self, device: &Device) -> Result<(), String> {
        if device.connected {
            return self.device(device, "Disconnect").await;
        }
        if !device.paired {
            let agent = self.add_agent(&device.path).await;
            let result = match &agent {
                Ok(_) => self.device(device, "Pair").await,
                Err(error) => Err(error.clone()),
            };
            if let Ok(id) = agent {
                self.remove_agent(id).await;
            }
            result?;
            // Lets it connect by itself from now on.
            self.0
                .set(&device.path, DEVICE, "Trusted", true.to_variant())
                .await?;
        }
        self.device(device, "Connect").await
    }

    async fn device(&self, device: &Device, method: &str) -> Result<(), String> {
        self.0
            .call(&device.path, DEVICE, method, None, 60_000)
            .await
            .map(|_| ())
            .map_err(|error| explain(&error, &device.name))
    }

    /// Answers BlueZ while pairing, and only about the device that was chosen.
    /// It is never the default agent, so nobody else can pair through it.
    async fn add_agent(&self, device: &str) -> Result<gio::RegistrationId, String> {
        let node = gio::DBusNodeInfo::for_xml(AGENT_XML).map_err(|e| e.to_string())?;
        let interface = node
            .lookup_interface("org.bluez.Agent1")
            .ok_or("no agent interface")?;
        let chosen = device.to_string();
        let id = self
            .0
            .bus()
            .register_object(AGENT, &interface)
            .method_call(move |_, _, _, _, method, args, call| {
                let asks = matches!(method, "RequestAuthorization" | "AuthorizeService");
                if asks && args.child_value(0).str() != Some(chosen.as_str()) {
                    call.return_dbus_error("org.bluez.Error.Rejected", "not the chosen device");
                } else {
                    call.return_value(None);
                }
            })
            .build()
            .map_err(|e| e.to_string())?;
        let path = dbus::path(AGENT).ok_or("bad agent path")?;
        let args = (path, "NoInputNoOutput").to_variant();
        let manager = "org.bluez.AgentManager1";
        let added = self
            .0
            .call("/org/bluez", manager, "RegisterAgent", Some(args), 5000)
            .await;
        if let Err(error) = added {
            let _ = self.0.bus().unregister_object(id);
            return Err(error);
        }
        Ok(id)
    }

    async fn remove_agent(&self, id: gio::RegistrationId) {
        let args = dbus::path(AGENT).map(|p| (p,).to_variant());
        let manager = "org.bluez.AgentManager1";
        let _ = self
            .0
            .call("/org/bluez", manager, "UnregisterAgent", args, 5000)
            .await;
        let _ = self.0.bus().unregister_object(id);
    }
}

/// BlueZ's error codes in words.
fn explain(error: &str, name: &str) -> String {
    let any = |codes: &[&str]| codes.iter().any(|c| error.contains(c));
    if any(&["page-timeout", "Host is down", "imeout", "abort-by-local"]) {
        format!("{name} does not answer. Is it on and near?")
    } else if any(&["uthentication", "key-missing", "refused"]) {
        format!("{name} refused. Put it in pairing mode and try again")
    } else {
        format!("{name}: {error}")
    }
}

fn icon(kind: &str) -> &'static str {
    match kind {
        k if k.starts_with("audio-head") => "\u{f025}",
        k if k.starts_with("audio") => "\u{f028}",
        "input-keyboard" => "\u{f11c}",
        "input-mouse" | "input-tablet" => "\u{f8cc}",
        "input-gaming" => "\u{f11b}",
        "phone" => "\u{f10b}",
        "computer" => "\u{f109}",
        _ => "\u{f293}",
    }
}

fn bluetooth(objects: &Objects) -> Option<Bluetooth> {
    let (adapter, radio) = objects
        .iter()
        .filter_map(|(p, o)| Some((p, o.get(ADAPTER)?)))
        .min_by_key(|(p, _)| p.as_str())?;
    let on = dbus::get(radio, "Powered").unwrap_or(false);
    let searching = dbus::get(radio, "Discovering").unwrap_or(false);
    let mut devices = objects
        .iter()
        .filter_map(|(path, o)| {
            let d = o.get(DEVICE)?;
            let is = |name| dbus::get::<bool>(d, name).unwrap_or(false);
            // Found ones only while in reach and if they say their name.
            let found = searching && d.contains_key("Name") && d.contains_key("RSSI");
            if dbus::get_path(d, "Adapter").as_ref() != Some(adapter) || !(is("Paired") || found) {
                return None;
            }
            Some(Device {
                path: path.clone(),
                name: dbus::get(d, "Alias").unwrap_or_default(),
                icon: icon(&dbus::get::<String>(d, "Icon").unwrap_or_default()),
                paired: is("Paired"),
                connected: is("Connected"),
                battery: o
                    .get("org.bluez.Battery1")
                    .and_then(|b| dbus::get(b, "Percentage")),
            })
        })
        .collect::<Vec<_>>();
    devices.sort_by(|a, b| {
        let key = |d: &Device| (!d.connected, !d.paired);
        key(a)
            .cmp(&key(b))
            .then_with(|| (&a.name, &a.path).cmp(&(&b.name, &b.path)))
    });
    Some(Bluetooth {
        adapter: adapter.clone(),
        on,
        searching,
        devices: if on { devices } else { Vec::new() },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn device(name: &str, flags: &[&str], rssi: bool) -> HashMap<String, dbus::Properties> {
        let mut d = dbus::Properties::from([
            ("Alias".into(), name.to_variant()),
            ("Name".into(), name.to_variant()),
            ("Adapter".into(), dbus::path("/hci0").unwrap().to_variant()),
        ]);
        for flag in flags {
            d.insert(flag.to_string(), true.to_variant());
        }
        if rssi {
            d.insert("RSSI".into(), (-50i16).to_variant());
        }
        HashMap::from([(DEVICE.into(), d)])
    }

    #[test]
    fn errors_are_readable() {
        let cases = [
            ("br-connection-page-timeout", "P does not answer"),
            ("Authentication Failed", "P refused"),
            ("br-connection-unknown", "P: br-connection-unknown"),
        ];
        for (error, want) in cases {
            assert!(explain(error, "P").starts_with(want), "{error}");
        }
    }

    #[test]
    fn devices_are_sorted_and_strangers_need_a_search() {
        let radio = |searching: bool| {
            let r = dbus::Properties::from([
                ("Powered".into(), true.to_variant()),
                ("Discovering".into(), searching.to_variant()),
            ]);
            HashMap::from([(ADAPTER.into(), r)])
        };
        let mut objects = Objects::from([
            ("/hci0".into(), radio(true)),
            ("/1".into(), device("Keyboard", &["Paired"], false)),
            (
                "/2".into(),
                device("Phones", &["Paired", "Connected"], false),
            ),
            ("/3".into(), device("Stranger", &[], true)),
            ("/4".into(), device("Out of reach", &[], false)),
        ]);
        let names = |o: &Objects| {
            let b = bluetooth(o).unwrap();
            b.devices.into_iter().map(|d| d.name).collect::<Vec<_>>()
        };
        assert_eq!(names(&objects), ["Phones", "Keyboard", "Stranger"]);
        objects.insert("/hci0".into(), radio(false));
        assert_eq!(names(&objects), ["Phones", "Keyboard"]);
        objects.remove("/hci0");
        assert_eq!(bluetooth(&objects), None, "no adapter");
    }
}
