//! Panel of the network module: Wi-Fi and Bluetooth at hand. Asks the two
//! services only while it is open.
use crate::modules::bluetooth::{Bluetooth, Bluez, Device};
use crate::modules::network::manager::{Link, Manager, Network, Security, Wifi};
use crate::modules::surface::{Open, Page, Surface};
use crate::modules::ui;
use gtk4::prelude::*;
use gtk4::{Label, Orientation, pango};
use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;
use std::time::Duration;

const WIDTH: i32 = 330;
const REFRESH: Duration = Duration::from_secs(2);
/// A search slows Wi-Fi down while it lasts.
const SEARCH: Duration = Duration::from_secs(30);
const LIST_HEIGHT: i32 = 176;

fn label(class: &str) -> Label {
    let l = Label::new(None);
    l.add_css_class(class);
    l.set_xalign(0.0);
    l.set_ellipsize(pango::EllipsizeMode::End);
    l
}

/// Big button that turns a radio on and off.
struct Tile {
    button: gtk4::Button,
    state: Label,
}

impl Tile {
    fn new(icon: &str, name: &str) -> Self {
        let row = gtk4::Box::new(Orientation::Horizontal, 10);
        let icon = Label::new(Some(icon));
        icon.add_css_class("tile-icon");
        let text = gtk4::Box::new(Orientation::Vertical, 0);
        let title = label("launch-name");
        title.set_text(name);
        let state = label("tile-state");
        state.set_max_width_chars(12);
        text.append(&title);
        text.append(&state);
        row.append(&icon);
        row.append(&text);
        let button = gtk4::Button::builder().child(&row).hexpand(true).build();
        button.add_css_class("segment");
        button.add_css_class("tile");
        Self { button, state }
    }

    fn show(&self, on: bool, state: &str) {
        self.state.set_text(state);
        if on {
            self.button.add_css_class("on");
        } else {
            self.button.remove_css_class("on");
        }
    }
}

fn scrolled(list: &gtk4::Box) -> gtk4::ScrolledWindow {
    gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(LIST_HEIGHT)
        .child(list)
        .build()
}

fn row(icon: &str, name: &str, state: &str, on: bool) -> gtk4::Button {
    let line = gtk4::Box::new(Orientation::Horizontal, 12);
    let icon = Label::new(Some(icon));
    icon.add_css_class("conn-icon");
    let title = label("launch-name");
    title.set_text(name);
    title.set_hexpand(true);
    let right = label("note-app");
    right.set_text(state);
    line.append(&icon);
    line.append(&title);
    line.append(&right);
    let button = gtk4::Button::builder().child(&line).build();
    button.add_css_class("launch-row");
    if on {
        button.add_css_class("on");
    }
    button
}

fn empty_box(b: &gtk4::Box) {
    while let Some(child) = b.first_child() {
        b.remove(&child);
    }
}

fn network_state(n: &Network) -> &'static str {
    match (n.link, n.is_saved(), n.security) {
        (Link::Joined, ..) => "Connected",
        (Link::Joining, ..) => "Connecting…",
        (_, true, _) => "Saved",
        (_, _, Security::Open | Security::Owe) => "Open",
        _ => "\u{f023}",
    }
}

fn device_state(d: &Device, busy: bool) -> String {
    match (busy, d.connected, d.battery) {
        (true, ..) => "Working…".into(),
        (_, true, Some(charge)) => format!("Connected · {charge}%"),
        (_, true, None) => "Connected".into(),
        _ if d.paired => "Paired".into(),
        _ => "New".into(),
    }
}

pub struct Connections {
    surface: Rc<Surface>,
    anchor: gtk4::Widget,
    page: RefCell<Option<Page>>,
    wifi_tile: Tile,
    bluetooth_tile: Tile,
    networks: gtk4::Box,
    networks_part: gtk4::ScrolledWindow,
    devices: gtk4::Box,
    devices_part: gtk4::Box,
    search: gtk4::Button,
    nothing: Label,
    /// Password form, in place of the networks.
    ask: gtk4::Box,
    ask_title: Label,
    password: gtk4::PasswordEntry,
    asked: RefCell<Option<Network>>,
    message: Label,
    manager: RefCell<Option<Rc<Manager>>>,
    bluez: RefCell<Option<Rc<Bluez>>>,
    wifi: RefCell<Option<Wifi>>,
    bluetooth: RefCell<Option<Bluetooth>>,
    /// Device with something under way.
    busy: RefCell<Option<Device>>,
    running: Cell<bool>,
    searching: Cell<u64>,
}

impl Connections {
    pub fn attach(surface: &Rc<Surface>, anchor: &gtk4::Button) -> Rc<Self> {
        let body = gtk4::Box::new(Orientation::Vertical, 10);
        body.set_size_request(WIDTH, -1);
        let tiles = gtk4::Box::new(Orientation::Horizontal, 8);
        tiles.set_homogeneous(true);
        let wifi_tile = Tile::new("\u{f1eb}", "Wi-Fi");
        let bluetooth_tile = Tile::new("\u{f293}", "Bluetooth");
        tiles.append(&wifi_tile.button);
        tiles.append(&bluetooth_tile.button);
        body.append(&tiles);

        let message = label("conn-message");
        message.set_wrap(true);
        message.set_visible(false);
        body.append(&message);

        let networks = gtk4::Box::new(Orientation::Vertical, 2);
        let networks_part = scrolled(&networks);
        body.append(&networks_part);

        let ask = gtk4::Box::new(Orientation::Vertical, 8);
        ask.add_css_class("dash-card");
        let ask_title = label("launch-name");
        let password = gtk4::PasswordEntry::builder()
            .show_peek_icon(true)
            .placeholder_text("Password")
            .build();
        password.add_css_class("launch-entry");
        let buttons = gtk4::Box::new(Orientation::Horizontal, 8);
        buttons.set_homogeneous(true);
        let cancel = gtk4::Button::with_label("Cancel");
        let join = gtk4::Button::with_label("Connect");
        for b in [&cancel, &join] {
            b.add_css_class("segment");
            b.add_css_class("note-button");
            buttons.append(b);
        }
        join.add_css_class("on");
        ask.append(&ask_title);
        ask.append(&password);
        ask.append(&buttons);
        ask.set_visible(false);
        body.append(&ask);

        let devices_part = gtk4::Box::new(Orientation::Vertical, 4);
        let head = gtk4::Box::new(Orientation::Horizontal, 8);
        let title = label("note-app");
        title.set_text("DEVICES");
        title.set_hexpand(true);
        let search = gtk4::Button::with_label("Search");
        search.add_css_class("segment");
        search.add_css_class("note-button");
        head.append(&title);
        head.append(&search);
        devices_part.append(&head);
        let nothing = label("dash-muted");
        devices_part.append(&nothing);
        let devices = gtk4::Box::new(Orientation::Vertical, 2);
        devices_part.append(&scrolled(&devices));
        body.append(&devices_part);

        let panel = Rc::new(Self {
            surface: surface.clone(),
            anchor: anchor.clone().upcast(),
            page: RefCell::default(),
            wifi_tile,
            bluetooth_tile,
            networks,
            networks_part,
            devices,
            devices_part,
            search,
            nothing,
            ask,
            ask_title,
            password,
            asked: RefCell::default(),
            message,
            manager: RefCell::default(),
            bluez: RefCell::default(),
            wifi: RefCell::default(),
            bluetooth: RefCell::default(),
            busy: RefCell::default(),
            running: Cell::new(false),
            searching: Cell::new(0),
        });
        panel.draw();

        let on = |button: &gtk4::Button, run: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(&panel);
            button.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    run(&p);
                }
            });
        };
        on(&panel.wifi_tile.button, Self::toggle_wifi);
        on(&panel.bluetooth_tile.button, Self::toggle_bluetooth);
        on(&panel.search, Self::toggle_search);
        on(&cancel, |p| p.stop_asking());
        on(&join, Self::send_password);
        let weak = Rc::downgrade(&panel);
        panel.password.connect_activate(move |_| {
            if let Some(p) = weak.upgrade() {
                p.send_password();
            }
        });

        let page = surface.attach(anchor, &body, Open::Click, || {});
        // However it is opened and closed, it works while it is on screen.
        let weak = Rc::downgrade(&panel);
        body.connect_map(move |_| {
            if let Some(p) = weak.upgrade() {
                p.start();
            }
        });
        let weak = Rc::downgrade(&panel);
        page.on_hidden(move || {
            if let Some(p) = weak.upgrade() {
                p.stop();
            }
        });
        panel.page.replace(Some(page));
        panel
    }

    /// From a key: opens it with the keyboard on it, or closes it.
    pub fn toggle(&self) {
        if let Some(page) = self.page.borrow().as_ref() {
            self.surface
                .toggle_with_keyboard(page, &self.anchor, &self.wifi_tile.button);
        }
    }

    fn is_shown(&self) -> bool {
        self.page.borrow().as_ref().is_some_and(Page::is_shown)
    }

    fn start(self: &Rc<Self>) {
        self.say("");
        if self.running.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let mut scanned = false;
            while let Some(p) = weak.upgrade().filter(|p| p.is_shown()) {
                p.read().await;
                let wifi = p.wifi.borrow().clone();
                if !scanned && let (Some(m), Some(w)) = (p.manager(), wifi) {
                    scanned = true;
                    m.scan(&w).await;
                }
                drop(p);
                glib::timeout_future(REFRESH).await;
            }
            if let Some(p) = weak.upgrade() {
                p.running.set(false);
            }
        });
    }

    fn stop(self: &Rc<Self>) {
        self.clear_question();
        self.end_search();
    }

    fn manager(&self) -> Option<Rc<Manager>> {
        self.manager.borrow().clone()
    }

    fn bluez(&self) -> Option<Rc<Bluez>> {
        self.bluez.borrow().clone()
    }

    async fn read(self: &Rc<Self>) {
        if self.manager.borrow().is_none() {
            let manager = Manager::new().await.map(Rc::new);
            self.manager.replace(manager);
        }
        if self.bluez.borrow().is_none() {
            let bluez = Bluez::new().await.map(Rc::new);
            self.bluez.replace(bluez);
        }
        let wifi = match self.manager() {
            Some(m) => m.read().await,
            None => None,
        };
        let bluetooth = match self.bluez() {
            Some(b) => b.read().await,
            None => None,
        };
        // Rows are only made again when something changed.
        let same = *self.wifi.borrow() == wifi && *self.bluetooth.borrow() == bluetooth;
        if !same {
            self.wifi.replace(wifi);
            self.bluetooth.replace(bluetooth);
            self.draw();
        }
    }

    fn draw(self: &Rc<Self>) {
        let asking = self.asked.borrow().is_some();
        let wifi = self.wifi.borrow();
        self.wifi_tile.button.set_visible(wifi.is_some());
        empty_box(&self.networks);
        if let Some(w) = wifi.as_ref() {
            let used = w.networks.iter().find(|n| n.link != Link::No);
            let state = match (w.on, used) {
                (false, _) => "Off",
                (_, Some(n)) => n.name.as_str(),
                _ => "Not connected",
            };
            self.wifi_tile.show(w.on, state);
            for network in &w.networks {
                let bars = ["\u{f092f}", "\u{f091f}", "\u{f0922}", "\u{f0928}"];
                let icon = bars[usize::from(network.bars.min(3))];
                let on = network.link != Link::No;
                let b = row(icon, &network.name, network_state(network), on);
                let (weak, network) = (Rc::downgrade(self), network.clone());
                b.connect_clicked(move |_| {
                    if let Some(p) = weak.upgrade() {
                        p.choose(&network);
                    }
                });
                self.networks.append(&b);
            }
        }
        let any = wifi.as_ref().is_some_and(|w| !w.networks.is_empty());
        self.networks_part.set_visible(any && !asking);
        self.ask.set_visible(asking);

        let bluetooth = self.bluetooth.borrow();
        self.bluetooth_tile.button.set_visible(bluetooth.is_some());
        let on = bluetooth.as_ref().is_some_and(|b| b.on);
        self.devices_part.set_visible(on && !asking);
        empty_box(&self.devices);
        if let Some(b) = bluetooth.as_ref() {
            let used = b.devices.iter().filter(|d| d.connected).count();
            let state = match (b.on, used) {
                (false, _) => "Off".to_string(),
                (_, 0) => "On".into(),
                (_, 1) => b.devices[0].name.clone(),
                (_, n) => format!("{n} devices"),
            };
            self.bluetooth_tile.show(b.on, &state);
            self.search
                .set_label(if b.searching { "Stop" } else { "Search" });
            self.nothing.set_visible(b.devices.is_empty());
            self.nothing.set_text(if b.searching {
                "Searching…"
            } else {
                "None paired"
            });
            let busy = self.busy.borrow();
            for device in &b.devices {
                let working = busy.as_ref().is_some_and(|d| d.same(device));
                let state = device_state(device, working);
                let r = row(device.icon, &device.name, &state, device.connected);
                r.set_sensitive(busy.is_none());
                let (weak, device) = (Rc::downgrade(self), device.clone());
                r.connect_clicked(move |_| {
                    if let Some(p) = weak.upgrade() {
                        p.use_device(&device);
                    }
                });
                self.devices.append(&r);
            }
        }
    }

    fn say(&self, text: &str) {
        self.message.set_text(text);
        self.message.set_visible(!text.is_empty());
    }

    /// Runs an action, shows its error if any, and reads everything again.
    fn act(self: &Rc<Self>, action: impl Future<Output = Result<(), String>> + 'static) {
        self.say("");
        let p = self.clone();
        glib::MainContext::default().spawn_local(async move {
            if let Err(error) = action.await {
                p.say(&error);
            }
            p.busy.replace(None);
            p.read().await;
            p.draw();
        });
    }

    fn toggle_wifi(self: &Rc<Self>) {
        let on = self.wifi.borrow().as_ref().is_some_and(|w| w.on);
        self.stop_asking();
        if let Some(m) = self.manager() {
            self.act(async move { m.set_on(!on).await });
        }
    }

    fn toggle_bluetooth(self: &Rc<Self>) {
        let state = self.bluetooth.borrow().clone();
        if let (Some(b), Some(state)) = (self.bluez(), state) {
            self.act(async move { b.set_on(&state, !state.on).await });
        }
    }

    fn choose(self: &Rc<Self>, network: &Network) {
        let state = self.wifi.borrow().clone();
        let (Some(m), Some(wifi)) = (self.manager(), state) else {
            return;
        };
        if network.link != Link::No {
            self.act(async move { m.leave(&wifi).await });
        } else if network.is_saved() || !network.security.needs_password() {
            if !network.is_saved() && network.security == Security::Other {
                // User names and certificates are for the full editor.
                self.surface.dismiss();
                ui::spawn_sh("exec nm-connection-editor");
                return;
            }
            self.join(network.clone(), None);
        } else {
            self.ask_for(network, "");
        }
    }

    fn join(self: &Rc<Self>, network: Network, password: Option<String>) {
        let state = self.wifi.borrow().clone();
        let (Some(m), Some(wifi)) = (self.manager(), state) else {
            return;
        };
        let p = self.clone();
        self.act(async move {
            let result = m.join(&wifi, &network, password.as_deref()).await;
            // Also for a saved one: its password may have changed.
            if result.is_err() && network.security.needs_password() && p.is_shown() {
                p.ask_for(&network, "Could not connect. Is the password right?");
                return Ok(());
            }
            result
        });
    }

    fn ask_for(self: &Rc<Self>, network: &Network, why: &str) {
        self.ask_title
            .set_text(&format!("Password for {}", network.name));
        self.password.set_text("");
        self.asked.replace(Some(network.clone()));
        self.draw();
        self.say(why);
        self.surface.take_keyboard();
        self.password.grab_focus();
    }

    fn send_password(self: &Rc<Self>) {
        let password = self.password.text().to_string();
        // Shorter ones do not exist: do not even try.
        if password.len() < 8 {
            self.say("It has at least 8 characters");
            return;
        }
        let network = self.asked.borrow().clone();
        self.stop_asking();
        if let Some(network) = network {
            self.join(network, Some(password));
        }
    }

    fn clear_question(&self) {
        self.asked.replace(None);
        self.password.set_text("");
    }

    fn stop_asking(self: &Rc<Self>) {
        if self.asked.borrow().is_none() {
            return;
        }
        self.clear_question();
        self.surface.release_keyboard();
        self.say("");
        self.draw();
    }

    fn use_device(self: &Rc<Self>, device: &Device) {
        let Some(b) = self.bluez() else { return };
        self.busy.replace(Some(device.clone()));
        self.draw();
        let device = device.clone();
        self.act(async move { b.toggle(&device).await });
    }

    fn toggle_search(self: &Rc<Self>) {
        let state = self.bluetooth.borrow().clone();
        let (Some(b), Some(state)) = (self.bluez(), state) else {
            return;
        };
        if self.searching.get() % 2 == 1 {
            self.end_search();
            return;
        }
        // Odd while a search of ours is on.
        self.searching.set(self.searching.get() + 1);
        let mine = self.searching.get();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(SEARCH, move || {
            if let Some(p) = weak.upgrade()
                && p.searching.get() == mine
            {
                p.end_search();
            }
        });
        let p = self.clone();
        self.act(async move {
            let result = b.search(&state, true).await;
            if result.is_err() && p.searching.get() == mine {
                p.searching.set(mine + 1);
            }
            result
        });
    }

    fn end_search(self: &Rc<Self>) {
        if self.searching.get().is_multiple_of(2) {
            return;
        }
        self.searching.set(self.searching.get() + 1);
        let state = self.bluetooth.borrow().clone();
        if let (Some(b), Some(state)) = (self.bluez(), state) {
            self.act(async move {
                // It may have ended by itself.
                let _ = b.search(&state, false).await;
                Ok(())
            });
        }
    }
}
