use super::ui;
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
    label: &'static str,
    next: String,
}

type Profiles = watch::Receiver<Option<Profile>>;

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
    let next = next_profile(&active, &names)?;
    let label = match active.as_str() {
        "power-saver" => "󰌪  save",
        "performance" => "󰓅  perf",
        _ => "󰾅  bal",
    };
    Some(Profile {
        proxy: proxy.clone(),
        label,
        next: next.to_owned(),
    })
}

fn next_profile<'a>(active: &str, names: &'a [String]) -> Option<&'a str> {
    let index = names
        .iter()
        .position(|name| name == active)
        .map_or(0, |index| (index + 1) % names.len());
    names.get(index).map(String::as_str)
}

pub fn init(container: &gtk4::Box, state: &Profiles) {
    let button = ui::empty_button();
    container.append(&button);
    ui::bind(&button, state, |button, profile| {
        button.set_visible(profile.is_some());
        if let Some(profile) = profile {
            button.set_label(profile.label);
        }
    });
    let state = state.clone();
    button.connect_clicked(move |_| {
        let current = state.borrow();
        let Some(profile) = current.as_ref() else {
            return;
        };
        let args = (
            profile.proxy.interface_name().as_str(),
            "ActiveProfile",
            profile.next.to_variant(),
        )
            .to_variant();
        let call = profile.proxy.call_future(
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
    }
}
