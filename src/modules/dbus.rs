//! Small helpers over GIO for services on the system bus.
use gtk4::{gio, prelude::*};
use std::collections::HashMap;

pub type Properties = HashMap<String, glib::Variant>;
/// Path, then interface, then property.
pub type Objects = HashMap<String, HashMap<String, Properties>>;

/// One service on the system bus. Never starts it.
#[derive(Clone)]
pub struct Service {
    bus: gio::DBusConnection,
    name: &'static str,
}

impl Service {
    pub async fn new(name: &'static str) -> Option<Self> {
        let bus = gio::bus_get_future(gio::BusType::System).await.ok()?;
        Some(Self { bus, name })
    }

    pub fn bus(&self) -> &gio::DBusConnection {
        &self.bus
    }

    /// The error is the service's own text, without D-Bus's prefix.
    pub async fn call(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        args: Option<glib::Variant>,
        timeout_ms: i32,
    ) -> Result<glib::Variant, String> {
        self.bus
            .call_future(
                Some(self.name),
                path,
                interface,
                method,
                args.as_ref(),
                None,
                gio::DBusCallFlags::NO_AUTO_START
                    | gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
                timeout_ms,
            )
            .await
            .map_err(|mut error| {
                gio::DBusError::strip_remote_error(&mut error);
                error.message().to_string()
            })
    }

    pub async fn set(
        &self,
        path: &str,
        interface: &str,
        property: &str,
        value: glib::Variant,
    ) -> Result<(), String> {
        let args = (interface, property, value).to_variant();
        let properties = "org.freedesktop.DBus.Properties";
        self.call(path, properties, "Set", Some(args), 30_000)
            .await
            .map(|_| ())
    }

    /// Everything the service exports, in one call.
    pub async fn objects(&self, root: &str) -> Option<Objects> {
        let manager = "org.freedesktop.DBus.ObjectManager";
        let reply = self
            .call(root, manager, "GetManagedObjects", None, 5000)
            .await
            .ok()?;
        Some(parse_objects(&reply.child_value(0)))
    }
}

fn parse_objects(all: &glib::Variant) -> Objects {
    all.iter()
        .filter_map(|entry| {
            let path = entry.child_value(0).str()?.to_string();
            Some((path, entry.child_value(1).get()?))
        })
        .collect()
}

pub fn path(text: &str) -> Option<glib::variant::ObjectPath> {
    text.to_string().try_into().ok()
}

/// A property by type, for `s`, `b`, `u`...
pub fn get<T: glib::variant::FromVariant>(properties: &Properties, name: &str) -> Option<T> {
    properties.get(name)?.get()
}

/// A property that holds an object path; None for "/", which means nothing.
pub fn get_path(properties: &Properties, name: &str) -> Option<String> {
    let value = properties.get(name)?;
    value.str().filter(|p| *p != "/").map(Into::into)
}
