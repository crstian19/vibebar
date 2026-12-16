//! Active power profile over D-Bus (power-profiles-daemon or a compatible
//! service). Click switches to the next one the service offers.
use crate::modules::{glow, ui};
use gtk4::{gio, prelude::*};
use tokio::sync::watch;

const SERVICES: [(&str, &str); 2] = [
    (
        "org.freedesktop.UPower.PowerProfiles",
        "/org/freedesktop/UPower/PowerProfiles",
    ),
    ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles"),
];

#[derive(PartialEq)]
pub struct Profile {
    proxy: gio::DBusProxy,
    active: String,
    next: String,
    names: Vec<String>,
}

impl Profile {
    pub fn active(&self) -> &str {
        &self.active
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn switch_to(&self, name: &str) {
        let args = (
            self.proxy.interface_name().as_str(),
            "ActiveProfile",
            name.to_variant(),
        )
            .to_variant();
        let call = self.proxy.call_future(
            "org.freedesktop.DBus.Properties.Set",
            Some(&args),
            gio::DBusCallFlags::NO_AUTO_START,
            5000,
        );
        glib::MainContext::default().spawn_local(async move {
            if let Err(error) = call.await {
                eprintln!("[power] profile change failed: {error}");
            }
        });
    }
}

pub type Profiles = watch::Receiver<Option<Profile>>;

pub fn start() -> Profiles {
    let (tx, rx) = watch::channel(None);
    glib::MainContext::default().spawn_local(async move {
        let mut proxies = Vec::new();
        let (wake, mut changes) = watch::channel(());
        for (service, path) in SERVICES {
            let Ok(proxy) = gio::DBusProxy::for_bus_future(
                gio::BusType::System,
                gio::DBusProxyFlags::DO_NOT_AUTO_START
                    | gio::DBusProxyFlags::GET_INVALIDATED_PROPERTIES,
                None,
                service,
                path,
                service,
            )
            .await
            else {
                continue;
            };
            let signal = wake.clone();
            proxy.connect_g_properties_changed(move |_, _, _| {
                signal.send_replace(());
            });
            let signal = wake.clone();
            proxy.connect_g_name_owner_notify(move |_| {
                signal.send_replace(());
            });
            proxies.push(proxy);
        }
        loop {
            ui::publish(&tx, proxies.iter().find_map(profile));
            tokio::select! {
                _ = tx.closed() => break,
                _ = changes.changed() => {}
            }
        }
    });
    rx
}

fn profile(proxy: &gio::DBusProxy) -> Option<Profile> {
    proxy.name_owner()?;
    let active = proxy.cached_property("ActiveProfile")?.get::<String>()?;
    let profiles = proxy.cached_property("Profiles")?;
    let names = profiles
        .iter()
        .filter_map(|item| {
            glib::VariantDict::new(Some(&item))
                .lookup::<String>("Profile")
                .ok()
                .flatten()
        })
        .collect::<Vec<_>>();
    let next = next_profile(&active, &names)?.to_owned();
    Some(Profile {
        proxy: proxy.clone(),
        next,
        active,
        names,
    })
}

fn next_profile<'a>(active: &str, names: &'a [String]) -> Option<&'a str> {
    let index = names
        .iter()
        .position(|name| name == active)
        .map_or(0, |index| (index + 1) % names.len());
    names.get(index).map(String::as_str)
}

/// Icon, colour and name for the tooltip.
pub fn view(active: &str) -> (&'static str, (f64, f64, f64), &str) {
    match active {
        "power-saver" => ("\u{f06c}", glow::BRAND2, "Power saver"),
        "balanced" => ("\u{f24e}", glow::PRIMARY, "Balanced"),
        "performance" => ("\u{f625}", glow::BRAND3, "Performance"),
        other => ("\u{f24e}", glow::PRIMARY, other),
    }
}

pub fn init(container: &gtk4::Box, state: &Profiles) {
    let (button, label) = ui::markup_button("");
    button.set_widget_name("power-profile");
    container.append(&button);
    let mut cache = String::new();
    ui::bind(&button, state, move |button, profile| {
        button.set_visible(profile.is_some());
        let Some(profile) = profile else { return };
        let (icon, rgb, name) = view(&profile.active);
        let markup = format!("<span foreground='{}'>{icon}</span>", glow::hex(rgb));
        ui::set_markup(&label, &mut cache, markup);
        button.set_tooltip_text(Some(&format!("{name} profile\nClick for the next one")));
    });
    let state = state.clone();
    button.connect_clicked(move |_| {
        if let Some(profile) = state.borrow().as_ref() {
            profile.switch_to(&profile.next);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cycles_only_advertised_profiles() {
        let names = ["power-saver".to_string(), "balanced".to_string()];
        assert_eq!(next_profile("balanced", &names), Some("power-saver"));
        assert_eq!(next_profile("power-saver", &names), Some("balanced"));
        assert_eq!(next_profile("balanced", &[]), None);
        assert_eq!(
            next_profile("gone", &names),
            Some("power-saver"),
            "an active profile that is not listed goes to the first"
        );
    }
}
