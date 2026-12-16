//! Notification server: `org.freedesktop.Notifications`, the notices that come
//! out of the bar and the list behind the bell. Opt-in with
//! `VIBEBAR_NOTIFICATIONS=1`, so it never takes the name from another server.
use crate::modules::surface::{Open, Page, Surface};
use crate::modules::{ui, workspaces};
use chrono::{DateTime, Local};
use gtk4::gio;
use gtk4::prelude::*;
use gtk4::{Align, Label, Orientation, gdk, pango};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const KEPT: usize = 50;
/// Notices on screen at once; older ones stay behind the bell.
const ON_SCREEN: usize = 3;
const WIDTH: i32 = 340;
const ICON: i32 = 36;
/// Pictures are kept at this size, whatever the application sent.
const PICTURE: i32 = 96;
/// "Until dismissed" for the timers.
const STAYS: Duration = Duration::from_secs(24 * 3600);

const INTERFACE: &str = r#"<node><interface name="org.freedesktop.Notifications">
<method name="GetCapabilities"><arg type="as" direction="out"/></method>
<method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/>
<arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
<arg type="as" direction="in"/><arg type="a{sv}" direction="in"/><arg type="i" direction="in"/>
<arg type="u" direction="out"/></method>
<method name="CloseNotification"><arg type="u" direction="in"/></method>
<method name="GetServerInformation"><arg type="s" direction="out"/><arg type="s" direction="out"/>
<arg type="s" direction="out"/><arg type="s" direction="out"/></method>
<signal name="NotificationClosed"><arg type="u"/><arg type="u"/></signal>
<signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
<signal name="ActivationToken"><arg type="u"/><arg type="s"/></signal>
</interface></node>"#;

/// Why a notification went away, as the specification numbers it.
#[derive(Clone, Copy)]
enum Reason {
    Expired = 1,
    Dismissed = 2,
    Closed = 3,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Urgency {
    Low,
    Normal,
    Critical,
}

#[derive(Clone)]
enum Picture {
    Bell,
    Icon(String),
    Image(gdk::Texture),
}

struct Note {
    id: u32,
    app: String,
    summary: String,
    /// Already safe markup.
    body: String,
    picture: Picture,
    urgency: Urgency,
    /// Key and label, without the default one.
    actions: Vec<(String, String)>,
    has_default: bool,
    /// Not kept once its notice goes away.
    transient: bool,
    /// Survives its own actions.
    resident: bool,
    progress: Option<i32>,
    shown: Duration,
    at: DateTime<Local>,
}

type Hints = HashMap<String, glib::Variant>;
type Request = (String, u32, String, String, String, Vec<String>, Hints, i32);

impl Note {
    fn new(id: u32, (app, _, icon, summary, body, actions, hints, timeout): Request) -> Self {
        let urgency = match hints.get("urgency").and_then(|v| v.get::<u8>()) {
            Some(0) => Urgency::Low,
            Some(2) => Urgency::Critical,
            _ => Urgency::Normal,
        };
        let flag = |name: &str| hints.get(name).and_then(|v| v.get::<bool>()) == Some(true);
        let (has_default, actions) = split_actions(&actions);
        Self {
            id,
            app,
            summary,
            body: clean_markup(&body),
            picture: picture(&hints, &icon),
            urgency,
            actions,
            has_default,
            transient: flag("transient"),
            resident: flag("resident"),
            progress: hints
                .get("value")
                .and_then(|v| v.get::<i32>())
                .map(|v| v.clamp(0, 100)),
            shown: time_on_screen(timeout, urgency),
            at: Local::now(),
        }
    }
}

/// `timeout` in ms: -1 leaves it to us and 0 means it never expires.
fn time_on_screen(timeout: i32, urgency: Urgency) -> Duration {
    match (timeout, urgency) {
        (0, _) | (..=-1, Urgency::Critical) => STAYS,
        (..=-1, Urgency::Low) => Duration::from_secs(4),
        (..=-1, Urgency::Normal) => Duration::from_secs(7),
        (ms, _) => Duration::from_millis(ms.unsigned_abs().into())
            .clamp(Duration::from_secs(1), Duration::from_secs(60)),
    }
}

/// The flat key, label, key, label... list. `default` is a click on the card.
fn split_actions(flat: &[String]) -> (bool, Vec<(String, String)>) {
    let mut has_default = false;
    let mut rest = Vec::new();
    for pair in flat.as_chunks::<2>().0 {
        if pair[0] == "default" {
            has_default = true;
        } else if !pair[1].is_empty() {
            rest.push((pair[0].clone(), pair[1].clone()));
        }
    }
    (has_default, rest)
}

/// Keeps bold, italics and underline; links and images lose their tags and
/// anything else is shown as it was written.
fn clean_markup(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body.trim();
    while let Some(at) = rest.find('<') {
        let (text, tag) = rest.split_at(at);
        out.push_str(&escape_text(text));
        let end = tag.find('>').unwrap_or(0);
        let inside = tag.get(1..end).unwrap_or("");
        let name = inside
            .trim_start_matches('/')
            .split([' ', '/'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match name.as_str() {
            "b" | "i" | "u" => {
                let slash = if inside.starts_with('/') { "/" } else { "" };
                out.push_str(&format!("<{slash}{name}>"));
            }
            "br" => out.push('\n'),
            "a" | "img" | "p" | "span" => {}
            _ => {
                out.push_str("&lt;");
                rest = &tag[1..];
                continue;
            }
        }
        rest = &tag[end + 1..];
    }
    out.push_str(&escape_text(rest));
    if pango::parse_markup(&out, '\0').is_ok() {
        out
    } else {
        ui::escape(body)
    }
}

/// Escapes text that may already carry entities.
fn escape_text(text: &str) -> String {
    let mut out = String::new();
    let mut parts = text.split('&');
    out.push_str(&parts.next().unwrap_or("").replace('>', "&gt;"));
    for part in parts {
        let entity = part.split_once(';').is_some_and(|(name, _)| {
            matches!(name, "amp" | "lt" | "gt" | "quot" | "apos")
                || name.strip_prefix('#').is_some_and(|n| {
                    !n.is_empty() && n.chars().all(|c| c.is_ascii_hexdigit() || c == 'x')
                })
        });
        out.push_str(if entity { "&" } else { "&amp;" });
        out.push_str(&part.replace('>', "&gt;"));
    }
    out
}

/// The picture sent with it, else the application's icon.
fn picture(hints: &Hints, icon: &str) -> Picture {
    let raw = ["image-data", "image_data", "icon_data"]
        .iter()
        .find_map(|k| hints.get(*k))
        .and_then(raw_image);
    if let Some(image) = raw {
        return Picture::Image(image);
    }
    let text = |k: &str| hints.get(k).and_then(|v| v.get::<String>());
    let named = [
        text("image-path"),
        text("image_path"),
        Some(icon.to_string()),
        text("desktop-entry").and_then(|id| desktop_icon(&id)),
    ];
    named
        .into_iter()
        .flatten()
        .filter(|name| !name.is_empty())
        .find_map(|name| named_picture(&name))
        .unwrap_or(Picture::Bell)
}

fn desktop_icon(id: &str) -> Option<String> {
    let info = gio_unix::DesktopAppInfo::new(&format!("{id}.desktop"))?;
    info.icon()
        .and_then(|icon| icon.to_string())
        .map(Into::into)
}

fn named_picture(name: &str) -> Option<Picture> {
    let path = if name.starts_with("file://") {
        Some(glib::filename_from_uri(name).ok()?.0)
    } else {
        name.starts_with('/').then(|| name.into())
    };
    let Some(path) = path else {
        let theme = gtk4::IconTheme::for_display(&gdk::Display::default()?);
        return theme
            .has_icon(name)
            .then(|| Picture::Icon(name.to_string()));
    };
    // Reading a pipe would hang the bar.
    if !std::fs::metadata(&path).ok()?.is_file() {
        return None;
    }
    let image = gdk_pixbuf::Pixbuf::from_file_at_size(&path, PICTURE, PICTURE).ok()?;
    Some(Picture::Image(gdk::Texture::for_pixbuf(&image)))
}

/// `(width, height, rowstride, has alpha, bits, channels, data)`.
fn raw_image(v: &glib::Variant) -> Option<gdk::Texture> {
    if v.type_().as_str() != "(iiibiiay)" {
        return None;
    }
    let int = |i: usize| v.child_value(i).get::<i32>();
    let (w, h, stride) = (int(0)?, int(1)?, int(2)?);
    let alpha = v.child_value(3).get::<bool>()?;
    let (bits, channels) = (int(4)?, int(5)?);
    let data = v.child_value(6);
    let data = data.fixed_array::<u8>().ok()?;
    if !image_fits(w, h, stride, alpha, bits, channels, data.len()) {
        return None;
    }
    let image = gdk_pixbuf::Pixbuf::from_bytes(
        &glib::Bytes::from(data),
        gdk_pixbuf::Colorspace::Rgb,
        alpha,
        bits,
        w,
        h,
        stride,
    );
    let scale = (f64::from(PICTURE) / f64::from(w.max(h))).min(1.0);
    let side = |n: i32| ((f64::from(n) * scale).round() as i32).max(1);
    let image = image.scale_simple(side(w), side(h), gdk_pixbuf::InterpType::Bilinear)?;
    Some(gdk::Texture::for_pixbuf(&image))
}

/// Whether the numbers an application sent describe the bytes it sent.
fn image_fits(
    w: i32,
    h: i32,
    stride: i32,
    alpha: bool,
    bits: i32,
    channels: i32,
    len: usize,
) -> bool {
    const MAX: i32 = 4096;
    if !(1..=MAX).contains(&w) || !(1..=MAX).contains(&h) || bits != 8 {
        return false;
    }
    if channels != if alpha { 4 } else { 3 } || !(w * channels..=MAX * 8).contains(&stride) {
        return false;
    }
    let need = i64::from(stride) * i64::from(h - 1) + i64::from(w * channels);
    len as i64 >= need
}

/// How long ago, short.
fn ago(at: DateTime<Local>, now: DateTime<Local>) -> String {
    match (now - at).num_minutes() {
        ..=0 => "now".into(),
        m @ 1..=59 => format!("{m} min"),
        _ if at.date_naive() == now.date_naive() => at.format("%H:%M").to_string(),
        _ => at.format("%d %b %H:%M").to_string(),
    }
}

/// The notifications, shared by every output.
#[derive(Default)]
pub struct Hub {
    /// Newest first.
    notes: RefCell<Vec<Rc<Note>>>,
    last_id: Cell<u32>,
    quiet: Cell<bool>,
    bus: RefCell<Option<gio::DBusConnection>>,
    views: RefCell<Vec<(Option<String>, Rc<View>)>>,
}

impl Hub {
    /// None unless asked for in the environment.
    pub fn start() -> Option<Rc<Self>> {
        if std::env::var("VIBEBAR_NOTIFICATIONS").as_deref() != Ok("1") {
            return None;
        }
        let hub = Rc::new(Self::default());
        let weak = Rc::downgrade(&hub);
        let asked = Cell::new(false);
        gio::bus_own_name(
            gio::BusType::Session,
            NAME,
            gio::BusNameOwnerFlags::REPLACE,
            move |bus, _| {
                if let Err(error) = export(&bus, &weak) {
                    eprintln!("[notifications] {error}");
                }
                if let Some(hub) = weak.upgrade() {
                    hub.bus.replace(Some(bus));
                }
            },
            |_, _| eprintln!("[notifications] serving"),
            move |_, _| {
                // D-Bus starts another server by itself while the bar is not
                // running. We are queued for the name: stopping it hands it over.
                if !asked.replace(true) {
                    eprintln!("[notifications] name taken, stopping the stand-in server");
                    // One by one: a unit that does not exist cancels the whole call.
                    ui::spawn_sh(
                        "for s in swaync dunst mako; do systemctl --user stop $s.service; done 2>/dev/null",
                    );
                }
            },
        );
        Some(hub)
    }

    fn notify(self: &Rc<Self>, request: Request) -> u32 {
        let replaces = request.1;
        let id = if replaces == 0 {
            self.next_id()
        } else {
            replaces
        };
        let note = Rc::new(Note::new(id, request));
        let dropped = {
            let mut notes = self.notes.borrow_mut();
            notes.retain(|n| n.id != id);
            notes.insert(0, note.clone());
            let keep = notes.len().min(KEPT);
            notes.split_off(keep)
        };
        for old in dropped {
            self.emit_closed(old.id, Reason::Expired);
        }
        if !self.quiet.get() || note.urgency == Urgency::Critical {
            if let Some(view) = self.focused_view() {
                view.pop(&note);
            }
        } else if note.transient {
            self.close(id, Reason::Expired);
        }
        self.changed();
        id
    }

    fn next_id(&self) -> u32 {
        let mut id = self.last_id.get();
        loop {
            id = id.checked_add(1).unwrap_or(1);
            if !self.notes.borrow().iter().any(|n| n.id == id) {
                self.last_id.set(id);
                return id;
            }
        }
    }

    fn get(&self, id: u32) -> Option<Rc<Note>> {
        self.notes.borrow().iter().find(|n| n.id == id).cloned()
    }

    fn close(&self, id: u32, reason: Reason) {
        let before = self.notes.borrow().len();
        self.notes.borrow_mut().retain(|n| n.id != id);
        if self.notes.borrow().len() != before {
            self.emit_closed(id, reason);
            self.changed();
        }
    }

    fn clear(&self) {
        let notes = self.notes.take();
        for note in &notes {
            self.emit_closed(note.id, Reason::Dismissed);
        }
        self.changed();
    }

    fn invoke(&self, id: u32, key: &str) {
        let Some(note) = self.get(id) else { return };
        // Lets the application raise its window on Wayland.
        let token = gdk::Display::default().and_then(|d| {
            d.app_launch_context()
                .startup_notify_id(None::<&gio::AppInfo>, &[])
        });
        if let Some(token) = token {
            self.emit("ActivationToken", &(id, token.as_str()).to_variant());
        }
        self.emit("ActionInvoked", &(id, key).to_variant());
        if !note.resident {
            self.close(id, Reason::Dismissed);
        }
    }

    fn emit_closed(&self, id: u32, reason: Reason) {
        self.emit("NotificationClosed", &(id, reason as u32).to_variant());
    }

    fn emit(&self, signal: &str, values: &glib::Variant) {
        if let Some(bus) = self.bus.borrow().as_ref()
            && let Err(error) = bus.emit_signal(None, PATH, NAME, signal, Some(values))
        {
            eprintln!("[notifications] {signal}: {error}");
        }
    }

    fn all_views(&self) -> Vec<Rc<View>> {
        self.views.borrow().iter().map(|(_, v)| v.clone()).collect()
    }

    fn changed(&self) {
        for view in self.all_views() {
            view.refresh();
        }
    }

    fn focused_view(&self) -> Option<Rc<View>> {
        let views = self.views.borrow();
        let focused = (views.len() > 1).then(workspaces::focused_output).flatten();
        views
            .iter()
            .find(|(name, _)| focused.is_some() && *name == focused)
            .or_else(|| views.first())
            .map(|(_, v)| v.clone())
    }

    pub fn remove(&self, output: Option<&str>) {
        self.views
            .borrow_mut()
            .retain(|(name, _)| name.as_deref() != output);
    }
}

fn export(bus: &gio::DBusConnection, hub: &Weak<Hub>) -> Result<(), glib::Error> {
    let node = gio::DBusNodeInfo::for_xml(INTERFACE)?;
    let Some(interface) = node.lookup_interface(NAME) else {
        return Ok(());
    };
    let hub = hub.clone();
    bus.register_object(PATH, &interface)
        .method_call(move |_, _, _, _, method, values, call| {
            let Some(hub) = hub.upgrade() else {
                call.return_gerror(glib::Error::new(gio::DBusError::Failed, "closing"));
                return;
            };
            match method {
                "GetCapabilities" => {
                    let list = [
                        "actions",
                        "body",
                        "body-markup",
                        "icon-static",
                        "persistence",
                    ];
                    call.return_value(Some(&(list.map(String::from).to_vec(),).to_variant()));
                }
                "GetServerInformation" => {
                    let info = ("vibebar", "crstian19", env!("CARGO_PKG_VERSION"), "1.2");
                    call.return_value(Some(&info.to_variant()));
                }
                "Notify" => match values.get::<Request>() {
                    Some(request) => {
                        let id = hub.notify(request);
                        call.return_value(Some(&(id,).to_variant()));
                    }
                    None => call.return_gerror(glib::Error::new(
                        gio::DBusError::InvalidArgs,
                        "bad arguments",
                    )),
                },
                "CloseNotification" => {
                    if let Some((id,)) = values.get::<(u32,)>() {
                        hub.close(id, Reason::Closed);
                    }
                    call.return_value(None);
                }
                _ => call.return_gerror(glib::Error::new(
                    gio::DBusError::UnknownMethod,
                    "unknown method",
                )),
            }
        })
        .build()?;
    Ok(())
}

/// Bell, notices and list of one output.
pub struct View {
    hub: Weak<Hub>,
    surface: Rc<Surface>,
    bell: gtk4::Button,
    bell_label: Label,
    notices: gtk4::Box,
    notices_page: Page,
    /// What is on screen and until when. Newest first.
    live: RefCell<Vec<(u32, Instant)>>,
    timer: Cell<u64>,
    list: gtk4::Box,
    list_page: RefCell<Option<Page>>,
    empty: Label,
    clear: gtk4::Button,
    quiet: gtk4::Button,
}

impl View {
    pub fn add(
        hub: &Rc<Hub>,
        output: Option<String>,
        container: &gtk4::Box,
        surface: &Rc<Surface>,
    ) -> Rc<Self> {
        let (bell, bell_label) = ui::markup_button("");
        bell.set_widget_name("bell");
        container.append(&bell);

        let notices = gtk4::Box::new(Orientation::Vertical, 8);
        let notices_page = surface.page(&notices);

        let body = gtk4::Box::new(Orientation::Vertical, 10);
        let head = gtk4::Box::new(Orientation::Horizontal, 6);
        let title = Label::new(Some("Notifications"));
        title.add_css_class("dash-title");
        title.set_hexpand(true);
        title.set_halign(Align::Start);
        let quiet = gtk4::Button::with_label("\u{f1f6}");
        quiet.set_tooltip_text(Some("Do not disturb"));
        let clear = gtk4::Button::with_label("Clear");
        for b in [&quiet, &clear] {
            b.add_css_class("segment");
            b.add_css_class("note-button");
        }
        head.append(&title);
        head.append(&quiet);
        head.append(&clear);
        body.append(&head);
        let empty = Label::new(Some("Nothing new"));
        empty.add_css_class("dash-muted");
        empty.set_size_request(WIDTH, 60);
        body.append(&empty);
        let list = gtk4::Box::new(Orientation::Vertical, 8);
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(460)
            .child(&list)
            .build();
        body.append(&scroll);

        let view = Rc::new(Self {
            hub: Rc::downgrade(hub),
            surface: surface.clone(),
            bell,
            bell_label,
            notices,
            notices_page,
            live: RefCell::default(),
            timer: Cell::new(0),
            list,
            list_page: RefCell::default(),
            empty,
            clear,
            quiet,
        });

        let weak = Rc::downgrade(&view);
        let page = surface.attach(&view.bell, &body, Open::Click, move || {
            if let Some(view) = weak.upgrade() {
                view.fill_list();
                // Opening the list is having seen them.
                view.live.borrow_mut().clear();
            }
        });
        view.list_page.replace(Some(page));
        let weak = Rc::downgrade(&view);
        surface.on_free(move || {
            if let Some(view) = weak.upgrade() {
                view.show_notices();
            }
        });
        let weak = Rc::downgrade(hub);
        view.clear.connect_clicked(move |_| {
            if let Some(hub) = weak.upgrade() {
                hub.clear();
            }
        });
        let toggle_quiet = {
            let weak = Rc::downgrade(hub);
            move || {
                if let Some(hub) = weak.upgrade() {
                    hub.quiet.set(!hub.quiet.get());
                    hub.changed();
                }
            }
        };
        let toggle = toggle_quiet.clone();
        view.quiet.connect_clicked(move |_| toggle());
        ui::on_extra_clicks(&view.bell, None, Some(Box::new(toggle_quiet)));
        hub.views.borrow_mut().push((output, view.clone()));
        view.refresh();
        view
    }

    /// From a key: opens the list, or closes it.
    pub fn toggle(&self) {
        if let Some(page) = self.list_page.borrow().as_ref() {
            self.fill_list();
            self.live.borrow_mut().clear();
            self.surface
                .toggle_with_keyboard(page, self.bell.upcast_ref(), &self.clear);
        }
    }

    fn pop(self: &Rc<Self>, note: &Note) {
        {
            let mut live = self.live.borrow_mut();
            live.retain(|(id, _)| *id != note.id);
            live.insert(0, (note.id, Instant::now() + note.shown));
            live.truncate(ON_SCREEN);
        }
        // `changed` follows and draws it.
    }

    fn refresh(self: &Rc<Self>) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        let count = hub.notes.borrow().len();
        self.bell_label
            .set_markup(&bell_markup(count, hub.quiet.get()));
        if hub.quiet.get() {
            self.quiet.add_css_class("on");
        } else {
            self.quiet.remove_css_class("on");
        }
        self.clear.set_sensitive(count > 0);
        if self.list_page.borrow().as_ref().is_some_and(Page::is_shown) {
            self.fill_list();
        }
        self.show_notices();
    }

    fn fill_list(&self) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        empty_box(&self.list);
        let notes = hub.notes.borrow().clone();
        self.empty.set_visible(notes.is_empty());
        self.list.set_visible(!notes.is_empty());
        for note in &notes {
            self.list.append(&card(note, &self.hub, 6));
        }
    }

    /// Drops what has been up long enough and shows the rest.
    fn show_notices(self: &Rc<Self>) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        let now = Instant::now();
        let mut gone = Vec::new();
        // While the pointer is on them they stay.
        let held = self.surface.is_hovered(&self.notices_page);
        self.live.borrow_mut().retain(|(id, until)| {
            let keep = hub.get(*id).is_some() && (held || *until > now);
            if !keep {
                gone.push(*id);
            }
            keep
        });
        self.timer.set(self.timer.get() + 1);
        let live = self.live.borrow().clone();
        if live.is_empty() {
            self.surface.hide(&self.notices_page);
        } else {
            empty_box(&self.notices);
            for (id, _) in &live {
                if let Some(note) = hub.get(*id) {
                    self.notices.append(&card(&note, &self.hub, 4));
                }
            }
            let left = |t: Option<&Instant>| {
                t.map_or(Duration::ZERO, |t| t.saturating_duration_since(now))
            };
            let last = left(live.iter().map(|(_, t)| t).max());
            let first = left(live.iter().map(|(_, t)| t).min());
            self.surface
                .flash(&self.notices_page, self.bell.upcast_ref(), last);
            if !held {
                let (mine, weak) = (self.timer.get(), Rc::downgrade(self));
                glib::timeout_add_local_once(first + Duration::from_millis(20), move || {
                    if let Some(view) = weak.upgrade()
                        && view.timer.get() == mine
                    {
                        view.show_notices();
                    }
                });
            }
        }
        for id in gone {
            if hub.get(id).is_some_and(|n| n.transient) {
                hub.close(id, Reason::Expired);
            }
        }
    }
}

fn bell_markup(count: usize, quiet: bool) -> String {
    let icon = if quiet { '\u{f1f6}' } else { '\u{f0f3}' };
    match (count, quiet) {
        (0, _) => format!("<span foreground='#8b8ba3'>{icon}</span>"),
        (n, true) => format!("<span foreground='#8b8ba3'>{icon}</span> {n}"),
        (n, false) => format!("<span foreground='#3dd6ff'>{icon}</span> {n}"),
    }
}

fn empty_box(b: &gtk4::Box) {
    while let Some(child) = b.first_child() {
        b.remove(&child);
    }
}

fn card(note: &Rc<Note>, hub: &Weak<Hub>, lines: i32) -> gtk4::Box {
    let root = gtk4::Box::new(Orientation::Vertical, 8);
    root.add_css_class("dash-card");
    root.add_css_class("note");
    if note.urgency == Urgency::Critical {
        root.add_css_class("critical");
    }
    let row = gtk4::Box::new(Orientation::Horizontal, 12);
    row.append(&picture_widget(&note.picture));

    let text = gtk4::Box::new(Orientation::Vertical, 2);
    text.set_hexpand(true);
    let label = |class: &str, lines: i32| {
        let l = Label::new(None);
        l.add_css_class(class);
        l.set_xalign(0.0);
        l.set_ellipsize(pango::EllipsizeMode::End);
        l.set_wrap(lines > 1);
        l.set_wrap_mode(pango::WrapMode::WordChar);
        l.set_lines(lines);
        l.set_width_chars(34);
        l.set_max_width_chars(34);
        l
    };
    let from = label("note-app", 1);
    let when = ago(note.at, Local::now());
    from.set_text(&if note.app.is_empty() {
        when
    } else {
        format!("{} · {when}", note.app)
    });
    text.append(&from);
    let title = label("dash-title", 2);
    title.set_text(&note.summary);
    text.append(&title);
    if !note.body.is_empty() {
        let body = label("note-body", lines);
        body.set_markup(&note.body);
        text.append(&body);
    }
    if let Some(value) = note.progress {
        let meter = crate::modules::glow::Meter::new(120);
        meter.set_color(crate::modules::glow::BRAND2);
        meter.area.set_hexpand(true);
        meter.area.set_margin_top(6);
        meter.jump(value.into());
        text.append(&meter.area);
    }
    row.append(&text);

    let id = note.id;
    let dismiss = gtk4::Button::with_label("\u{f00d}");
    dismiss.add_css_class("note-dismiss");
    dismiss.set_valign(Align::Start);
    let weak = hub.clone();
    dismiss.connect_clicked(move |_| {
        if let Some(hub) = weak.upgrade() {
            hub.close(id, Reason::Dismissed);
        }
    });
    row.append(&dismiss);
    root.append(&row);

    if !note.actions.is_empty() {
        let actions = gtk4::Box::new(Orientation::Horizontal, 6);
        actions.set_homogeneous(true);
        for (key, name) in note.actions.iter().take(3) {
            let b = gtk4::Button::new();
            let name = Label::new(Some(name));
            name.set_ellipsize(pango::EllipsizeMode::End);
            b.set_child(Some(&name));
            b.add_css_class("segment");
            b.add_css_class("note-button");
            let (weak, key) = (hub.clone(), key.clone());
            b.connect_clicked(move |_| {
                if let Some(hub) = weak.upgrade() {
                    hub.invoke(id, &key);
                }
            });
            actions.append(&b);
        }
        root.append(&actions);
    }
    if note.has_default {
        root.set_cursor_from_name(Some("pointer"));
        let click = gtk4::GestureClick::new();
        let weak = hub.clone();
        click.connect_released(move |_, _, _, _| {
            if let Some(hub) = weak.upgrade() {
                hub.invoke(id, "default");
            }
        });
        row.add_controller(click);
    }
    root
}

fn picture_widget(picture: &Picture) -> gtk4::Widget {
    let image = match picture {
        Picture::Bell => {
            let l = Label::new(Some("\u{f0f3}"));
            l.add_css_class("note-bell");
            l.set_size_request(ICON, ICON);
            l.set_valign(Align::Start);
            return l.upcast();
        }
        Picture::Icon(name) => gtk4::Image::from_icon_name(name),
        Picture::Image(texture) => gtk4::Image::from_paintable(Some(texture)),
    };
    image.set_pixel_size(ICON);
    image.set_valign(Align::Start);
    image.add_css_class("note-picture");
    image.set_overflow(gtk4::Overflow::Hidden);
    image.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_keeps_the_basics_and_never_breaks() {
        let cases = [
            ("plain", "hi", "hi"),
            ("basic tags", "<b>a</b> <I>b</I>", "<b>a</b> <i>b</i>"),
            ("links lose the tag", "<a href=\"x\">go</a>", "go"),
            ("images go", "a<img src='x' alt='y'/>b", "ab"),
            ("loose signs", "1 < 2 & 3 > 2", "1 &lt; 2 &amp; 3 &gt; 2"),
            ("entities stay", "a &amp; b &#39;", "a &amp; b &#39;"),
            ("unknown tag is text", "<script>x", "&lt;script&gt;x"),
            ("never closed", "<b>a", "&lt;b&gt;a"),
            ("open at the end", "a <", "a &lt;"),
            ("line break", "a<br/>b", "a\nb"),
        ];
        for (name, body, want) in cases {
            assert_eq!(clean_markup(body), want, "{name}");
        }
    }

    #[test]
    fn time_on_screen_cases() {
        use Urgency::{Critical, Low, Normal};
        let s = Duration::from_secs;
        let cases = [
            ("ours", -1, Normal, s(7)),
            ("low", -1, Low, s(4)),
            ("critical stays", -1, Critical, STAYS),
            ("never expires", 0, Normal, STAYS),
            ("its own", 5000, Critical, s(5)),
            ("too short to read", 10, Normal, s(1)),
            ("too long", i32::MAX, Normal, s(60)),
            ("nonsense", i32::MIN, Normal, s(7)),
        ];
        for (name, ms, urgency, want) in cases {
            assert_eq!(time_on_screen(ms, urgency), want, "{name}");
        }
    }

    #[test]
    fn actions_are_pairs_and_default_is_the_card() {
        let list = |l: &[&str]| split_actions(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(list(&[]), (false, vec![]));
        assert_eq!(
            list(&["default", "Open", "reply", "Reply", "odd"]),
            (true, vec![("reply".into(), "Reply".into())])
        );
    }

    #[test]
    fn image_numbers_must_match_the_bytes() {
        let cases = [
            ("rgba", image_fits(2, 2, 8, true, 8, 4, 16), true),
            ("rgb, padded", image_fits(2, 2, 8, false, 8, 3, 14), true),
            ("short", image_fits(2, 2, 8, true, 8, 4, 15), false),
            (
                "stride too small",
                image_fits(2, 2, 4, true, 8, 4, 99),
                false,
            ),
            ("channels", image_fits(2, 2, 8, true, 8, 3, 99), false),
            ("empty", image_fits(0, 2, 8, true, 8, 4, 99), false),
            ("negative", image_fits(2, -2, 8, true, 8, 4, 99), false),
            (
                "huge",
                image_fits(i32::MAX, 1, i32::MAX, true, 8, 4, 99),
                false,
            ),
        ];
        for (name, got, want) in cases {
            assert_eq!(got, want, "{name}");
        }
    }

    #[test]
    fn ago_cases() {
        let at = |s: &str| {
            DateTime::parse_from_rfc3339(s)
                .unwrap()
                .with_timezone(&Local)
        };
        let now = at("2026-12-16T12:00:00+00:00");
        assert_eq!(ago(now, now), "now");
        assert_eq!(ago(at("2026-12-16T11:55:00+00:00"), now), "5 min");
        assert_eq!(
            ago(at("2026-12-16T13:00:00+00:00"), now),
            "now",
            "clock moved back"
        );
        assert!(ago(at("2026-12-10T12:00:00+00:00"), now).contains("Dec"));
    }
}
