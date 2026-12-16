//! Wi-Fi networks in reach and how to join them, through NetworkManager.
use crate::modules::dbus::{self, Objects, Service};
use gtk4::prelude::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const NM: &str = "org.freedesktop.NetworkManager";
const PATH: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const SAVED: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const JOIN_LIMIT: Duration = Duration::from_secs(40);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Security {
    Open,
    /// Encrypted without a password.
    Owe,
    Psk,
    Sae,
    /// Needs more than a password: user, certificate, WEP...
    Other,
}

impl Security {
    fn new(flags: u32, wpa: u32, rsn: u32) -> Self {
        let keys = wpa | rsn;
        match () {
            () if keys & 0x100 != 0 => Self::Psk,
            () if keys & 0x400 != 0 => Self::Sae,
            () if keys & 0x2200 != 0 => Self::Other,
            () if keys & 0x800 != 0 => Self::Owe,
            () if flags & 1 != 0 => Self::Other,
            () => Self::Open,
        }
    }

    pub fn needs_password(self) -> bool {
        matches!(self, Self::Psk | Self::Sae)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Link {
    No,
    Joining,
    Joined,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Network {
    ssid: Vec<u8>,
    pub name: String,
    /// 0 to 3.
    pub bars: u8,
    pub security: Security,
    pub link: Link,
    access_point: String,
    saved: Option<String>,
}

impl Network {
    pub fn is_saved(&self) -> bool {
        self.saved.is_some()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Wifi {
    pub on: bool,
    device: String,
    active: Option<String>,
    /// The one in use first, then by signal.
    pub networks: Vec<Network>,
}

pub struct Manager {
    service: Service,
    /// Network name of each saved connection, read once.
    names: RefCell<HashMap<String, Vec<u8>>>,
}

impl Manager {
    pub async fn new() -> Option<Self> {
        Some(Self {
            service: Service::new(NM).await?,
            names: RefCell::default(),
        })
    }

    /// None without NetworkManager or without a wireless card.
    pub async fn read(&self) -> Option<Wifi> {
        let objects = self.service.objects("/org/freedesktop").await?;
        let saved = objects
            .iter()
            .filter(|(_, o)| o.contains_key(SAVED))
            .map(|(p, _)| p.clone())
            .collect::<Vec<_>>();
        self.names.borrow_mut().retain(|p, _| saved.contains(p));
        for path in saved {
            if self.names.borrow().contains_key(&path) {
                continue;
            }
            let ssid = self.saved_ssid(&path).await.unwrap_or_default();
            self.names.borrow_mut().insert(path, ssid);
        }
        wifi(&objects, &self.names.borrow())
    }

    async fn saved_ssid(&self, path: &str) -> Option<Vec<u8>> {
        let reply = self
            .service
            .call(path, SAVED, "GetSettings", None, 5000)
            .await
            .ok()?;
        let settings = reply
            .child_value(0)
            .get::<HashMap<String, dbus::Properties>>()?;
        dbus::get(settings.get("802-11-wireless")?, "ssid")
    }

    pub async fn scan(&self, wifi: &Wifi) {
        let none = (HashMap::<String, glib::Variant>::new(),).to_variant();
        // Refused when the last one was a moment ago, which is fine.
        let _ = self
            .service
            .call(&wifi.device, WIRELESS, "RequestScan", Some(none), 5000)
            .await;
    }

    pub async fn set_on(&self, on: bool) -> Result<(), String> {
        self.service
            .set(PATH, NM, "WirelessEnabled", on.to_variant())
            .await
    }

    pub async fn leave(&self, wifi: &Wifi) -> Result<(), String> {
        let Some(active) = wifi.active.as_deref().and_then(dbus::path) else {
            return Ok(());
        };
        let args = (active,).to_variant();
        self.service
            .call(PATH, NM, "DeactivateConnection", Some(args), 10_000)
            .await
            .map(|_| ())
    }

    /// Joins and waits for the outcome. With a password it makes a new saved
    /// connection: that one is removed if it fails, the old one if it works.
    pub async fn join(
        &self,
        wifi: &Wifi,
        network: &Network,
        password: Option<&str>,
    ) -> Result<(), String> {
        const BAD: &str = "bad object path";
        let device = dbus::path(&wifi.device).ok_or(BAD)?;
        let point = dbus::path(&network.access_point).ok_or(BAD)?;
        if let (Some(saved), None) = (&network.saved, password) {
            let args = (dbus::path(saved).ok_or(BAD)?, device, point).to_variant();
            let reply = self
                .service
                .call(PATH, NM, "ActivateConnection", Some(args), 30_000)
                .await?;
            return self.wait(reply.child_value(0).str().unwrap_or("")).await;
        }
        let args = (settings(network.security, password), device, point).to_variant();
        let reply = self
            .service
            .call(PATH, NM, "AddAndActivateConnection", Some(args), 30_000)
            .await?;
        let (made, active) = (reply.child_value(0), reply.child_value(1));
        let result = self.wait(active.str().unwrap_or("")).await;
        let useless = match &result {
            Ok(()) => network.saved.as_deref(),
            Err(_) => made.str(),
        };
        if let Some(path) = useless {
            let _ = self.service.call(path, SAVED, "Delete", None, 5000).await;
        }
        result
    }

    async fn wait(&self, active: &str) -> Result<(), String> {
        let since = Instant::now();
        while since.elapsed() < JOIN_LIMIT {
            let objects = self.service.objects("/org/freedesktop").await;
            let objects = objects.ok_or("NetworkManager went away")?;
            let state = objects
                .get(active)
                .and_then(|o| dbus::get::<u32>(o.get(ACTIVE)?, "State"));
            match state {
                Some(2) => return Ok(()),
                Some(0 | 1) => {}
                _ => return Err("Could not connect".into()),
            }
            glib::timeout_future(Duration::from_millis(400)).await;
        }
        Err("It did not answer".into())
    }
}

/// What NetworkManager cannot work out from the access point by itself.
fn settings(
    security: Security,
    password: Option<&str>,
) -> HashMap<String, HashMap<String, glib::Variant>> {
    let method = match security {
        Security::Psk => "wpa-psk",
        Security::Sae => "sae",
        Security::Owe => "owe",
        Security::Open | Security::Other => return HashMap::new(),
    };
    let mut keys = HashMap::from([("key-mgmt".to_string(), method.to_variant())]);
    if let Some(password) = password {
        keys.insert("psk".into(), password.to_variant());
    }
    HashMap::from([("802-11-wireless-security".to_string(), keys)])
}

fn bars(strength: u8) -> u8 {
    match strength {
        0..=29 => 0,
        30..=54 => 1,
        55..=74 => 2,
        _ => 3,
    }
}

fn wifi(objects: &Objects, names: &HashMap<String, Vec<u8>>) -> Option<Wifi> {
    let on = dbus::get(objects.get(PATH)?.get(NM)?, "WirelessEnabled")?;
    let (device, card) = objects
        .iter()
        .filter(|(_, o)| o.contains_key(WIRELESS))
        .min_by_key(|(p, _)| p.as_str())?;
    let active = card
        .get(DEVICE)
        .and_then(|d| dbus::get_path(d, "ActiveConnection"));
    let in_use = active.as_ref().and_then(|a| {
        let a = objects.get(a)?.get(ACTIVE)?;
        let link = match dbus::get::<u32>(a, "State")? {
            1 => Link::Joining,
            2 => Link::Joined,
            _ => return None,
        };
        Some((names.get(&dbus::get_path(a, "Connection")?)?, link))
    });
    let points = card[WIRELESS]
        .get("AccessPoints")
        .map(|v| {
            v.iter()
                .filter_map(|p| p.str().map(String::from))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    // One entry per name, at its strongest access point.
    let mut best: HashMap<Vec<u8>, (u8, Network)> = HashMap::new();
    for path in points {
        let Some(point) = objects.get(&path).and_then(|o| o.get(ACCESS_POINT)) else {
            continue;
        };
        let ssid: Vec<u8> = dbus::get(point, "Ssid").unwrap_or_default();
        let strength: u8 = dbus::get(point, "Strength").unwrap_or(0);
        if ssid.iter().all(|b| *b == 0) || best.get(&ssid).is_some_and(|(s, _)| *s >= strength) {
            continue;
        }
        let flag = |name| dbus::get::<u32>(point, name).unwrap_or(0);
        let network = Network {
            name: String::from_utf8_lossy(&ssid).into_owned(),
            bars: bars(strength),
            security: Security::new(flag("Flags"), flag("WpaFlags"), flag("RsnFlags")),
            link: in_use
                .filter(|(name, _)| **name == ssid)
                .map_or(Link::No, |(_, link)| link),
            access_point: path,
            saved: names
                .iter()
                .filter(|(_, n)| **n == ssid)
                .map(|(p, _)| p.clone())
                .min(),
            ssid: ssid.clone(),
        };
        best.insert(ssid, (strength, network));
    }
    let mut networks = best.into_values().map(|(_, n)| n).collect::<Vec<_>>();
    // By bars, not by raw signal: the list would shuffle all the time.
    networks.sort_by(|a, b| {
        let key = |n: &Network| (n.link == Link::No, 3 - n.bars, !n.is_saved());
        key(a).cmp(&key(b)).then_with(|| a.name.cmp(&b.name))
    });
    Some(Wifi {
        on,
        device: device.clone(),
        active,
        networks: if on { networks } else { Vec::new() },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn security_cases() {
        let cases = [
            ("open", (0, 0, 0), Security::Open),
            ("wep", (1, 0, 0), Security::Other),
            ("wpa2", (1, 0, 0x188), Security::Psk),
            ("wpa2 and wpa3", (1, 0, 0x588), Security::Psk),
            ("wpa3", (1, 0, 0x488), Security::Sae),
            ("company", (1, 0, 0x288), Security::Other),
            ("enhanced open", (0, 0, 0x888), Security::Owe),
        ];
        for (name, (flags, wpa, rsn), want) in cases {
            assert_eq!(Security::new(flags, wpa, rsn), want, "{name}");
        }
    }

    #[test]
    fn password_goes_with_its_method() {
        let s = settings(Security::Sae, Some("secret"));
        let keys = &s["802-11-wireless-security"];
        assert_eq!(keys["key-mgmt"].str(), Some("sae"));
        assert_eq!(keys["psk"].str(), Some("secret"));
        assert!(settings(Security::Open, None).is_empty());
    }

    fn point(ssid: &[u8], strength: u8) -> HashMap<String, dbus::Properties> {
        let p = dbus::Properties::from([
            ("Ssid".into(), ssid.to_vec().to_variant()),
            ("Strength".into(), strength.to_variant()),
            ("RsnFlags".into(), 0x100u32.to_variant()),
        ]);
        HashMap::from([(ACCESS_POINT.into(), p)])
    }

    #[test]
    fn wifi_groups_by_name_and_puts_the_one_in_use_first() {
        let path = |p: &str| dbus::path(p).unwrap();
        let mut objects = Objects::from([
            ("/a1".into(), point(b"home", 20)),
            ("/a2".into(), point(b"home", 60)),
            ("/a3".into(), point(b"loud", 90)),
            ("/a4".into(), point(b"", 99)),
            ("/a5".into(), point(&[0, 0], 99)),
        ]);
        let nm = dbus::Properties::from([("WirelessEnabled".into(), true.to_variant())]);
        objects.insert(PATH.into(), HashMap::from([(NM.into(), nm)]));
        let all = ["/a1", "/a2", "/a3", "/a4", "/a5", "/gone"]
            .map(path)
            .to_vec();
        objects.insert(
            "/dev".into(),
            HashMap::from([
                (
                    WIRELESS.into(),
                    dbus::Properties::from([("AccessPoints".into(), all.to_variant())]),
                ),
                (
                    DEVICE.into(),
                    dbus::Properties::from([(
                        "ActiveConnection".into(),
                        path("/act").to_variant(),
                    )]),
                ),
            ]),
        );
        let active = dbus::Properties::from([
            ("State".into(), 2u32.to_variant()),
            ("Connection".into(), path("/s1").to_variant()),
        ]);
        objects.insert("/act".into(), HashMap::from([(ACTIVE.into(), active)]));
        let names = HashMap::from([("/s1".to_string(), b"home".to_vec())]);

        let w = wifi(&objects, &names).unwrap();
        let got = w
            .networks
            .iter()
            .map(|n| (n.name.as_str(), n.bars, n.link, n.is_saved()))
            .collect::<Vec<_>>();
        assert_eq!(
            got,
            [
                ("home", 2, Link::Joined, true),
                ("loud", 3, Link::No, false)
            ]
        );
        assert_eq!(w.networks[0].access_point, "/a2", "its strongest one");

        objects.remove("/dev");
        assert_eq!(wifi(&objects, &names), None, "no wireless card");
    }
}
