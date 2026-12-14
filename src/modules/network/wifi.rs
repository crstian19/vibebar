use super::{Connection, link::Link, ui};
use gtk4::{gio, prelude::*};
use tokio::sync::watch;

const NM: &str = "org.freedesktop.NetworkManager";
const PATH: &str = "/org/freedesktop/NetworkManager";

#[derive(Default, Clone, PartialEq)]
pub(super) struct Wifi {
    pub ssid: Option<String>,
    pub strength: Option<u8>,
    pub frequency: Option<u32>,
}

pub(super) async fn observe(
    mut links: watch::Receiver<Option<Link>>,
    mut open: watch::Receiver<bool>,
    tx: watch::Sender<Option<Connection>>,
) {
    loop {
        let link = links.borrow_and_update().clone();
        ui::publish(
            &tx,
            link.clone().map(|link| Connection {
                link,
                wifi: Wifi::default(),
            }),
        );
        let update = async {
            let Some(link) = link.filter(|link| link.wireless) else {
                return std::future::pending::<()>().await;
            };
            let bus = gio::bus_get_future(gio::BusType::System).await.ok();
            let (wake, mut owner) = watch::channel(());
            let _subscription = bus.as_ref().map(|bus| {
                let signal = wake.clone();
                bus.subscribe_to_signal(
                    Some("org.freedesktop.DBus"),
                    Some("org.freedesktop.DBus"),
                    Some("NameOwnerChanged"),
                    Some("/org/freedesktop/DBus"),
                    Some(NM),
                    gio::DBusSignalFlags::NONE,
                    move |_| {
                        signal.send_replace(());
                    },
                )
            });
            loop {
                // A restart can assign different object paths to the same interface.
                let track = async {
                    if let Some(bus) = &bus {
                        track_access_point(bus, &link, &tx).await;
                    }
                    // Without NetworkManager only query the helper on a link
                    // change or a new hover. Never run a periodic process.
                    let ssid = fallback_ssid(link.interface.clone()).await;
                    ui::publish(
                        &tx,
                        Some(Connection {
                            link: link.clone(),
                            wifi: Wifi {
                                ssid,
                                ..Default::default()
                            },
                        }),
                    );
                    open.borrow_and_update();
                    loop {
                        open.changed().await.ok()?;
                        if *open.borrow_and_update() {
                            return Some(());
                        }
                    }
                };
                tokio::select! {
                    _ = owner.changed() => {},
                    result = track => if result.is_none() { return },
                }
            }
        };
        tokio::select! {
            _ = tx.closed() => return,
            result = links.changed() => if result.is_err() { return },
            _ = update => return,
        }
    }
}

async fn fallback_ssid(iface: String) -> Option<String> {
    crate::runtime::handle()
        .spawn(async move {
            let output = tokio::process::Command::new("iwgetid")
                .arg(iface)
                .arg("-r")
                .output()
                .await
                .ok()?;
            let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            (!name.is_empty()).then_some(name)
        })
        .await
        .ok()
        .flatten()
}

async fn track_access_point(
    bus: &gio::DBusConnection,
    link: &Link,
    tx: &watch::Sender<Option<Connection>>,
) -> Option<()> {
    let result = bus
        .call_future(
            Some(NM),
            PATH,
            NM,
            "GetDeviceByIpIface",
            Some(&(link.interface.as_str(),).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            3000,
        )
        .await
        .ok()?;
    let path = result.child_get::<glib::variant::ObjectPath>(0);
    let proxy = |path: &str, interface: &str| {
        gio::DBusProxy::new_future(
            bus,
            gio::DBusProxyFlags::DO_NOT_AUTO_START
                | gio::DBusProxyFlags::GET_INVALIDATED_PROPERTIES,
            None,
            Some(NM),
            path,
            interface,
        )
    };
    let device = proxy(&path, "org.freedesktop.NetworkManager.Device.Wireless")
        .await
        .ok()?;
    let (wake, mut changed) = watch::channel(());
    let signal = wake.clone();
    device.connect_g_properties_changed(move |_, properties, _| {
        if glib::VariantDict::new(Some(properties)).contains("ActiveAccessPoint") {
            signal.send_replace(());
        }
    });

    let mut access_point: Option<gio::DBusProxy> = None;
    loop {
        let path = device
            .cached_property("ActiveAccessPoint")?
            .get::<glib::variant::ObjectPath>()?;
        if path.as_str() == "/" {
            access_point = None;
        } else if access_point
            .as_ref()
            .is_none_or(|ap| ap.object_path().as_str() != path.as_str())
        {
            let ap = proxy(&path, "org.freedesktop.NetworkManager.AccessPoint")
                .await
                .ok()?;
            let signal = wake.clone();
            ap.connect_g_properties_changed(move |_, _, _| {
                signal.send_replace(());
            });
            access_point = Some(ap);
        }
        let wifi = access_point
            .as_ref()
            .map(|ap| Wifi {
                ssid: ap
                    .cached_property("Ssid")
                    .and_then(|v| v.get::<Vec<u8>>())
                    .map(|s| String::from_utf8_lossy(&s).into_owned()),
                strength: ap.cached_property("Strength").and_then(|v| v.get()),
                frequency: ap.cached_property("Frequency").and_then(|v| v.get()),
            })
            .unwrap_or_default();
        ui::publish(
            tx,
            Some(Connection {
                link: link.clone(),
                wifi,
            }),
        );
        changed.changed().await.ok()?;
    }
}
