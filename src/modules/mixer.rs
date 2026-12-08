//! Volume mixer card: the output devices, the output and microphone levels,
//! and one slider per app that is playing. Opens from the audio module.
//!
//! Rows are kept and updated in place, never rebuilt while open, so a slider
//! being dragged is not replaced under the pointer. Changes go out through
//! `pactl`, throttled while dragging.
use crate::modules::glow::{self, Tween};
use gtk4::prelude::*;
use gtk4::{Align, Label, Orientation, Popover, PositionType, Scale};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Device {
    pub name: String,
    pub description: String,
    pub volume: u32,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct App {
    pub index: u32,
    pub name: String,
    pub icon: String,
    pub volume: u32,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Mixer {
    pub default_sink: String,
    pub sinks: Vec<Device>,
    pub source: Option<Device>,
    pub apps: Vec<App>,
}

/// Pulse volume (65536 = 100 %) as a whole percentage.
pub fn volume_pct(raw: u32) -> u32 {
    (raw as f64 / 65536.0 * 100.0).round() as u32
}

/// Name and icon for a playing stream from its properties: the app's own
/// name and icon when it sets them, else its binary, else the stream name.
pub fn app_identity(
    app_name: Option<&str>,
    icon_name: Option<&str>,
    binary: Option<&str>,
    stream_name: Option<&str>,
) -> (String, String) {
    fn nonempty(s: Option<&str>) -> Option<&str> {
        s.map(str::trim).filter(|s| !s.is_empty())
    }
    let name = nonempty(app_name)
        .or(nonempty(binary))
        .or(nonempty(stream_name))
        .unwrap_or("Unknown")
        .to_string();
    let icon = nonempty(icon_name)
        .or(nonempty(binary))
        .map(str::to_lowercase)
        .unwrap_or_else(|| "audio-x-generic".into());
    (name, icon)
}

/// Runs `pactl` with plain arguments (no shell, so device names need no quoting).
fn pactl<I: IntoIterator<Item = String>>(args: I) {
    match std::process::Command::new("pactl").args(args).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => eprintln!("[mixer] pactl: {e}"),
    }
}

/// What a level row controls.
#[derive(Clone)]
enum Target {
    Sink,
    Source,
    App(u32),
}

impl Target {
    /// Devices are addressed by name; before the first update there is none
    /// yet, and `pactl` with an empty name only fails.
    fn ready(&self, name: &str) -> bool {
        matches!(self, Target::App(_)) || !name.is_empty()
    }

    fn set_volume(&self, name: &str, pct: u32) {
        if !self.ready(name) {
            return;
        }
        let v = format!("{pct}%");
        match self {
            Target::Sink => pactl(["set-sink-volume".into(), name.into(), v]),
            Target::Source => pactl(["set-source-volume".into(), name.into(), v]),
            Target::App(i) => pactl(["set-sink-input-volume".into(), i.to_string(), v]),
        }
    }

    fn toggle_mute(&self, name: &str) {
        if !self.ready(name) {
            return;
        }
        let t = "toggle".to_string();
        match self {
            Target::Sink => pactl(["set-sink-mute".into(), name.into(), t]),
            Target::Source => pactl(["set-source-mute".into(), name.into(), t]),
            Target::App(i) => pactl(["set-sink-input-mute".into(), i.to_string(), t]),
        }
    }
}

/// How long after a drag the row ignores the server's echo of older values.
const ECHO_GUARD: Duration = Duration::from_millis(400);
const SEND_EVERY: Duration = Duration::from_millis(40);
/// Slider glide for outside changes (GodGMN's meters: 300 ms, out-cubic).
const GLIDE_MS: i64 = 300;

/// Mute button, slider and percentage for one device or app.
struct LevelRow {
    root: gtk4::Box,
    scale: Scale,
    pct: Label,
    /// Device name the row currently targets (the default sink can change).
    name: Rc<RefCell<String>>,
    touched: Rc<Cell<Option<Instant>>>,
    updating: Rc<Cell<bool>>,
    /// Glides the slider to a level changed elsewhere (volume keys, another app).
    glide: Rc<Tween>,
}

impl LevelRow {
    fn new(target: Target, icon: &gtk4::Widget) -> Self {
        let root = gtk4::Box::new(Orientation::Horizontal, 8);
        root.add_css_class("level-row");
        let mute = gtk4::Button::builder().child(icon).has_frame(false).build();
        mute.add_css_class("level-mute");
        let scale = Scale::with_range(Orientation::Horizontal, 0.0, 100.0, 1.0);
        scale.set_draw_value(false);
        scale.set_hexpand(true);
        let pct = Label::new(Some("0%"));
        pct.add_css_class("level-pct");
        pct.set_width_chars(4);
        pct.set_xalign(1.0);
        root.append(&mute);
        root.append(&scale);
        root.append(&pct);

        let name = Rc::new(RefCell::new(String::new()));
        let touched = Rc::new(Cell::new(None::<Instant>));
        let updating = Rc::new(Cell::new(false));
        {
            let (target, name) = (target.clone(), name.clone());
            mute.connect_clicked(move |_| target.toggle_mute(&name.borrow()));
        }
        // Throttle: remember the latest value and send it at most every SEND_EVERY.
        let pending = Rc::new(Cell::new(None::<u32>));
        let scheduled = Rc::new(Cell::new(false));
        {
            let (name, touched, updating, pct) =
                (name.clone(), touched.clone(), updating.clone(), pct.clone());
            scale.connect_value_changed(move |s| {
                if updating.get() {
                    return;
                }
                let v = s.value().round() as u32;
                pct.set_text(&format!("{v}%"));
                touched.set(Some(Instant::now()));
                pending.set(Some(v));
                if scheduled.replace(true) {
                    return;
                }
                let (pending, scheduled, target, name) = (
                    pending.clone(),
                    scheduled.clone(),
                    target.clone(),
                    name.clone(),
                );
                glib::timeout_add_local_once(SEND_EVERY, move || {
                    scheduled.set(false);
                    if let Some(v) = pending.take() {
                        target.set_volume(&name.borrow(), v);
                    }
                });
            });
        }
        LevelRow {
            root,
            scale,
            pct,
            name,
            touched,
            updating,
            glide: Tween::new(0.0, GLIDE_MS, glow::ease_out_cubic),
        }
    }

    fn set(&self, name: &str, volume: u32, muted: bool) {
        *self.name.borrow_mut() = name.to_string();
        if muted {
            self.root.add_css_class("muted");
        } else {
            self.root.remove_css_class("muted");
        }
        if self.touched.get().is_some_and(|t| t.elapsed() < ECHO_GUARD) {
            return;
        }
        let target = volume.min(100) as f64;
        self.pct.set_text(&format!("{volume}%"));
        if !self.scale.is_mapped() {
            // Hidden: no frames to animate on, just take the value.
            self.glide.jump(target);
            set_quietly(&self.scale, &self.updating, target);
            return;
        }
        if (self.scale.value() - target).abs() < 0.5 {
            return; // nothing to glide; do not start a frame loop for it
        }
        let (scale, updating, touched) = (
            self.scale.clone(),
            self.updating.clone(),
            self.touched.clone(),
        );
        self.glide.jump(self.scale.value());
        self.glide.set(&self.scale, target, move |v| {
            // A drag in progress wins over the glide.
            if touched.get().is_none_or(|t| t.elapsed() >= ECHO_GUARD) {
                set_quietly(&scale, &updating, v);
            }
        });
    }
}

/// Moves the slider without sending the value back to the server.
fn set_quietly(scale: &Scale, updating: &Cell<bool>, v: f64) {
    updating.set(true);
    scale.set_value(v);
    updating.set(false);
}

fn heading(text: &str) -> Label {
    let l = Label::new(Some(text));
    l.add_css_class("mixer-head");
    l.set_halign(Align::Start);
    l
}

pub struct MixerCard {
    pub popover: Popover,
    sinks: gtk4::Box,
    sink_key: RefCell<Vec<(String, String, bool)>>,
    output: LevelRow,
    output_icon: Label,
    mic: LevelRow,
    mic_icon: Label,
    mic_section: gtk4::Box,
    apps_head: Label,
    apps: gtk4::Box,
    app_rows: RefCell<HashMap<u32, AppRow>>,
}

struct AppRow {
    root: gtk4::Box,
    level: LevelRow,
    title: Label,
    icon: gtk4::Image,
}

impl MixerCard {
    pub fn new(parent: &impl IsA<gtk4::Widget>) -> Rc<Self> {
        let popover = Popover::builder()
            .css_classes(vec![
                "standard-popover".to_string(),
                "mixer-popover".to_string(),
            ])
            .position(PositionType::Top)
            .has_arrow(false)
            .autohide(true)
            .build();
        popover.set_parent(parent);
        crate::modules::press::mark_open(&popover);
        let body = gtk4::Box::new(Orientation::Vertical, 6);
        body.set_size_request(320, -1);
        crate::modules::motion::card(&popover, &body);

        body.append(&heading("OUTPUT"));
        let sinks = gtk4::Box::new(Orientation::Vertical, 0);
        body.append(&sinks);
        let output_icon = Label::new(Some("\u{f028}"));
        let output = LevelRow::new(Target::Sink, output_icon.upcast_ref());
        body.append(&output.root);

        let mic_section = gtk4::Box::new(Orientation::Vertical, 6);
        mic_section.append(&heading("MICROPHONE"));
        let mic_icon = Label::new(Some("\u{f130}"));
        let mic = LevelRow::new(Target::Source, mic_icon.upcast_ref());
        mic_section.append(&mic.root);
        body.append(&mic_section);

        let apps_head = heading("APPS");
        body.append(&apps_head);
        let apps = gtk4::Box::new(Orientation::Vertical, 8);
        body.append(&apps);

        Rc::new(MixerCard {
            popover,
            sinks,
            sink_key: RefCell::new(Vec::new()),
            output,
            output_icon,
            mic,
            mic_icon,
            mic_section,
            apps_head,
            apps,
            app_rows: RefCell::new(HashMap::new()),
        })
    }

    pub fn update(&self, m: &Mixer) {
        self.update_sinks(m);
        match m.sinks.iter().find(|s| s.name == m.default_sink) {
            Some(s) => {
                self.output.root.set_visible(true);
                self.output.set(&s.name, s.volume, s.muted);
                self.output_icon
                    .set_text(if s.muted { "\u{f6a9}" } else { "\u{f028}" });
            }
            // No default output (or not listed yet): no row to aim at a stale device.
            None => {
                self.output.root.set_visible(false);
                self.output.set("", 0, false);
            }
        }
        match &m.source {
            Some(src) => {
                self.mic_section.set_visible(true);
                self.mic.set(&src.name, src.volume, src.muted);
                self.mic_icon
                    .set_text(if src.muted { "\u{f131}" } else { "\u{f130}" });
            }
            None => {
                self.mic_section.set_visible(false);
                self.mic.set("", 0, false);
            }
        }
        self.update_apps(&m.apps);
    }

    /// Device list: rebuilt only when the devices or the default change.
    fn update_sinks(&self, m: &Mixer) {
        let key: Vec<(String, String, bool)> = m
            .sinks
            .iter()
            .map(|s| {
                (
                    s.name.clone(),
                    s.description.clone(),
                    s.name == m.default_sink,
                )
            })
            .collect();
        if *self.sink_key.borrow() == key {
            return;
        }
        while let Some(c) = self.sinks.first_child() {
            self.sinks.remove(&c);
        }
        for (name, description, is_default) in &key {
            let row = gtk4::Box::new(Orientation::Horizontal, 8);
            let mark = Label::new(Some(if *is_default { "\u{f058}" } else { "\u{f111}" }));
            mark.add_css_class("sink-mark");
            let text = Label::new(Some(description));
            text.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            text.set_xalign(0.0);
            text.set_hexpand(true);
            row.append(&mark);
            row.append(&text);
            let btn = gtk4::Button::builder().child(&row).build();
            btn.add_css_class("menu-btn");
            btn.add_css_class("sink-btn");
            if *is_default {
                btn.add_css_class("default");
            }
            let name = name.clone();
            btn.connect_clicked(move |_| pactl(["set-default-sink".into(), name.clone()]));
            self.sinks.append(&btn);
        }
        *self.sink_key.borrow_mut() = key;
    }

    /// App rows keyed by stream index: added, updated in place or removed.
    fn update_apps(&self, apps: &[App]) {
        let mut rows = self.app_rows.borrow_mut();
        rows.retain(|index, row| {
            let keep = apps.iter().any(|a| a.index == *index);
            if !keep {
                self.apps.remove(&row.root);
            }
            keep
        });
        let mut previous: Option<gtk4::Box> = None;
        for app in apps {
            let entry = rows.entry(app.index).or_insert_with(|| {
                let root = gtk4::Box::new(Orientation::Vertical, 2);
                root.add_css_class("app-row");
                let title = Label::new(None);
                title.add_css_class("app-name");
                title.set_halign(Align::Start);
                title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                let icon = gtk4::Image::from_icon_name(&app.icon);
                icon.set_pixel_size(16);
                let level = LevelRow::new(Target::App(app.index), icon.upcast_ref());
                root.append(&title);
                root.append(&level.root);
                self.apps.append(&root);
                AppRow {
                    root,
                    level,
                    title,
                    icon,
                }
            });
            entry.title.set_text(&app.name);
            entry.icon.set_icon_name(Some(&app.icon));
            entry.level.set("", app.volume, app.muted);
            // Keep the box in the order of `apps` (sorted by name).
            self.apps
                .reorder_child_after(&entry.root, previous.as_ref());
            previous = Some(entry.root.clone());
        }
        let any = !apps.is_empty();
        self.apps_head.set_visible(any);
        self.apps.set_visible(any);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_pct_rounds() {
        assert_eq!(volume_pct(65536), 100);
        assert_eq!(volume_pct(0), 0);
        assert_eq!(volume_pct(32768), 50);
        assert_eq!(volume_pct(26214), 40);
        assert_eq!(volume_pct(98304), 150);
    }

    #[test]
    fn app_identity_fallbacks() {
        let cases = [
            (
                (
                    Some("Spotify"),
                    Some("spotify-client"),
                    Some("spotify"),
                    None,
                ),
                ("Spotify", "spotify-client"),
            ),
            (
                (None, None, Some("Firefox"), Some("AudioStream")),
                ("Firefox", "firefox"),
            ),
            (
                (Some("  "), None, None, Some("Playback")),
                ("Playback", "audio-x-generic"),
            ),
            ((None, None, None, None), ("Unknown", "audio-x-generic")),
        ];
        for ((a, i, b, s), (name, icon)) in cases {
            assert_eq!(
                app_identity(a, i, b, s),
                (name.to_string(), icon.to_string())
            );
        }
    }
}
