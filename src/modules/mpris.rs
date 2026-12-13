use super::ui;
use futures_util::{StreamExt, stream::FuturesUnordered};
use gtk4::{gio, prelude::*};
use std::collections::BTreeMap;
use tokio::sync::watch;

const BUS: &str = "org.freedesktop.DBus";
const NAMESPACE: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PATH: &str = "/org/mpris/MediaPlayer2";

#[derive(PartialEq)]
pub struct Track {
    owner: glib::GString,
    label: String,
}

pub type Media = watch::Receiver<Option<Track>>;

pub fn start() -> Media {
    let (tx, rx) = watch::channel(None);
    glib::MainContext::default().spawn_local(async move {
        let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
            return;
        };
        let (rescan, mut names) = watch::channel(());
        // Subscribe first so a player arriving during discovery is never missed.
        let _subscription = bus.subscribe_to_signal(
            Some(BUS),
            Some(BUS),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            Some(NAMESPACE),
            gio::DBusSignalFlags::MATCH_ARG0_NAMESPACE,
            move |_| {
                rescan.send_replace(());
            },
        );
        let (changed, mut properties) = watch::channel(());
        let mut players = BTreeMap::new();
        loop {
            let result = bus
                .call_future(
                    Some(BUS),
                    "/org/freedesktop/DBus",
                    BUS,
                    "ListNames",
                    None,
                    None,
                    gio::DBusCallFlags::NONE,
                    3000,
                )
                .await;
            // A sleeping or unresponsive player must not delay the other players
            // or prevent signals from updating the currently visible track.
            let mut pending = FuturesUnordered::new();
            if let Ok(reply) = result {
                let current = reply.child_get::<Vec<String>>(0);
                players.retain(|name, proxy: &mut gio::DBusProxy| {
                    current.contains(name) && proxy.name_owner().is_some()
                });
                for name in current
                    .into_iter()
                    .filter(|s| s.starts_with("org.mpris.MediaPlayer2."))
                {
                    if !players.contains_key(&name) {
                        let bus = &bus;
                        let changed = &changed;
                        pending.push(async move {
                            let proxy = player_proxy(bus, &name, changed).await;
                            (name, proxy)
                        });
                    }
                }
            }

            loop {
                ui::publish(&tx, active_track(&players));
                tokio::select! {
                    _ = tx.closed() => return,
                    _ = names.changed() => break,
                    Some((name, proxy)) = pending.next() => {
                        if let Some(proxy) = proxy {
                            players.insert(name, proxy);
                        }
                    }
                    _ = properties.changed() => {}
                }
            }
        }
    });
    rx
}

async fn player_proxy(
    bus: &gio::DBusConnection,
    name: &str,
    changed: &watch::Sender<()>,
) -> Option<gio::DBusProxy> {
    let proxy = gio::DBusProxy::new_future(
        bus,
        gio::DBusProxyFlags::DO_NOT_AUTO_START | gio::DBusProxyFlags::GET_INVALIDATED_PROPERTIES,
        None,
        Some(name),
        PATH,
        PLAYER,
    )
    .await
    .ok()?;
    let owner = proxy.name_owner()?;
    // Some players implement Get but omit properties in GetAll.
    for property in ["PlaybackStatus", "Metadata"] {
        if proxy.cached_property(property).is_none()
            && let Ok(result) = bus
                .call_future(
                    Some(&owner),
                    PATH,
                    "org.freedesktop.DBus.Properties",
                    "Get",
                    Some(&(PLAYER, property).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    1500,
                )
                .await
            && proxy.name_owner().as_ref() == Some(&owner)
            && proxy.cached_property(property).is_none()
            && let Some((value,)) = result.get::<(glib::Variant,)>()
        {
            proxy.set_cached_property(property, Some(&value));
        }
    }
    let notify = changed.clone();
    proxy.connect_g_properties_changed(move |_, values, invalidated| {
        let dict = glib::VariantDict::new(Some(values));
        if !invalidated.is_empty() || dict.contains("Metadata") || dict.contains("PlaybackStatus") {
            notify.send_replace(());
        }
    });
    let notify = changed.clone();
    proxy.connect_g_name_owner_notify(move |_| {
        notify.send_replace(());
    });
    Some(proxy)
}

fn priority(status: &str, has_track: bool) -> u8 {
    match status {
        "Playing" => 0,
        "Paused" => 1,
        _ if has_track => 2,
        _ => 3,
    }
}

fn active_track(players: &BTreeMap<String, gio::DBusProxy>) -> Option<Track> {
    let (_, owner, status, metadata) = players
        .iter()
        .filter_map(|(name, proxy)| {
            let owner = proxy.name_owner()?;
            let status = proxy.cached_property("PlaybackStatus")?.get::<String>()?;
            let metadata = proxy.cached_property("Metadata")?;
            metadata
                .is::<std::collections::HashMap<String, glib::Variant>>()
                .then_some((name, owner, status, metadata))
        })
        .min_by_key(|(name, _, status, metadata)| {
            (
                priority(status, metadata.n_children() > 0),
                name.to_lowercase(),
            )
        })?;
    let icon = match status.as_str() {
        "Playing" => "",
        "Paused" => "",
        _ => "⏹",
    };
    let dict = glib::VariantDict::new(Some(&metadata));
    let artist = dict
        .lookup::<Vec<String>>("xesam:artist")
        .ok()
        .flatten()
        .unwrap_or_default()
        .join(", ");
    let title = dict
        .lookup::<String>("xesam:title")
        .ok()
        .flatten()
        .unwrap_or_default();
    Some(Track {
        owner,
        label: track_label(icon, &artist, &title),
    })
}

fn track_label(icon: &str, artist: &str, title: &str) -> String {
    let mut chars = [icon, " ", artist, " - ", title]
        .into_iter()
        .flat_map(str::chars);
    let mut label: String = chars.by_ref().take(60).collect();
    if chars.next().is_some() {
        for _ in 0..3 {
            label.pop();
        }
        label.push_str("...");
    }
    label
}

pub fn init(container: &gtk4::Box, media: &Media) {
    let button = ui::button("");
    container.append(&button);
    ui::bind(&button, media, |button, track| {
        button.set_label(track.as_ref().map_or("", |track| track.label.as_str()));
    });
    let media = media.clone();
    button.connect_clicked(move |_| {
        let Some(owner) = media.borrow().as_ref().map(|t| t.owner.clone()) else {
            return;
        };
        glib::MainContext::default().spawn_local(async move {
            if let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await {
                let _ = bus
                    .call_future(
                        Some(&owner),
                        PATH,
                        PLAYER,
                        "PlayPause",
                        None,
                        None,
                        gio::DBusCallFlags::NO_AUTO_START,
                        3000,
                    )
                    .await;
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn truncates_at_character_boundaries() {
        let exact = track_label("", "ë", &"音".repeat(54));
        assert_eq!(exact.chars().count(), 60);
        assert!(!exact.ends_with("..."));
        let long = track_label("", "ë", &"音".repeat(55));
        assert_eq!(long.chars().count(), 60);
        assert!(long.ends_with("音..."));
    }

    #[test]
    fn prefers_playing_then_paused_then_metadata() {
        assert!(priority("Playing", false) < priority("Paused", true));
        assert!(priority("Paused", false) < priority("Stopped", true));
        assert!(priority("Stopped", true) < priority("Stopped", false));
    }
}
