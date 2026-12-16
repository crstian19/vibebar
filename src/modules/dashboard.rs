//! Dashboard over the workspaces: clock and weather, the month, machine load
//! and what is playing. Sensors are read only while the panel is on screen.
use crate::modules::glow::{self, Tween};
use crate::modules::media::{self, Track};
use crate::modules::surface::{Open, Surface};
use crate::modules::{clock, system, ui, weather};
use chrono::Local;
use gtk4::prelude::*;
use gtk4::{Align, DrawingArea, Label, Orientation, gdk};
use std::cell::{Cell, RefCell};
use std::f64::consts::{FRAC_PI_2, TAU};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use tokio::sync::watch;

const RING: i32 = 74;
const COVER: i32 = 64;
const REFRESH: Duration = Duration::from_secs(2);
/// Smaller changes of a gauge are drawn at once: gliding through them would
/// keep the panel redrawing most of the time.
const GLIDE_FROM: f64 = 5.0;
const MAX_COVER_BYTES: usize = 5 * 1024 * 1024;

fn label(class: &str) -> Label {
    let l = Label::new(None);
    l.add_css_class(class);
    l.set_halign(Align::Start);
    l
}

fn card(orientation: Orientation, spacing: i32) -> gtk4::Box {
    let b = gtk4::Box::new(orientation, spacing);
    b.add_css_class("dash-card");
    b
}

/// Circular gauge with its value in the middle and its name below.
#[derive(Clone)]
struct Ring {
    root: gtk4::Box,
    area: DrawingArea,
    value: Label,
    level: Rc<Tween>,
}

impl Ring {
    fn new(name: &str) -> Self {
        let area = DrawingArea::builder()
            .content_width(RING)
            .content_height(RING)
            .build();
        let level = Tween::new(0.0, 500, glow::ease_out_cubic);
        let l = level.clone();
        area.set_draw_func(move |_, cr, w, h| {
            let (w, h) = (f64::from(w), f64::from(h));
            let r = w.min(h) / 2.0 - 4.0;
            let part = (l.get() / 100.0).clamp(0.0, 1.0);
            cr.set_line_width(5.0);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
            cr.arc(w / 2.0, h / 2.0, r, 0.0, TAU);
            let _ = cr.stroke();
            if part > 0.005 {
                let c = glow::heat(part);
                cr.set_source_rgb(c.0, c.1, c.2);
                cr.arc(w / 2.0, h / 2.0, r, -FRAC_PI_2, -FRAC_PI_2 + TAU * part);
                let _ = cr.stroke();
            }
        });
        let value = Label::new(None);
        value.add_css_class("ring-value");
        let stack = gtk4::Overlay::new();
        stack.set_child(Some(&area));
        stack.add_overlay(&value);
        let caption = Label::new(Some(name));
        caption.add_css_class("ring-name");
        let root = gtk4::Box::new(Orientation::Vertical, 3);
        root.append(&stack);
        root.append(&caption);
        Self {
            root,
            area,
            value,
            level,
        }
    }

    fn set(&self, percent: f64, text: &str) {
        self.value.set_text(text);
        let percent = percent.round();
        if (percent - self.level.get()).abs() < GLIDE_FROM {
            self.level.jump(percent);
            self.area.queue_draw();
            return;
        }
        let area = self.area.clone();
        self.level
            .set(&self.area, percent, move |_| area.queue_draw());
    }
}

/// CPU, memory, temperature and disk.
struct Load {
    cpu: Ring,
    memory: Ring,
    temperature: Ring,
    disk: Ring,
    sensor: Option<PathBuf>,
    jiffies: Cell<(u64, u64)>,
}

impl Load {
    fn new(grid: &gtk4::Grid) -> Self {
        let [cpu, memory, temperature, disk] = ["CPU", "RAM", "TEMP", "DISK"].map(Ring::new);
        let sensor = system::cpu_sensor();
        grid.attach(&cpu.root, 0, 0, 1, 1);
        grid.attach(&memory.root, 1, 0, 1, 1);
        grid.attach(&temperature.root, 0, 1, 1, 1);
        grid.attach(&disk.root, 1, 1, 1, 1);
        temperature.root.set_visible(sensor.is_some());
        Self {
            cpu,
            memory,
            temperature,
            disk,
            sensor,
            jiffies: Cell::default(),
        }
    }

    /// Starting point of the next CPU reading, so it covers only the time the
    /// panel has been open.
    fn start(&self) {
        self.jiffies.set(system::read_jiffies().unwrap_or_default());
    }

    fn refresh(&self) {
        if let Some(now) = system::read_jiffies() {
            let usage = system::usage(now, self.jiffies.replace(now));
            self.cpu.set(usage, &format!("{usage:.0}%"));
        }
        self.refresh_slow();
    }

    fn refresh_slow(&self) {
        if let Some((percent, gib)) = system::memory_now() {
            self.memory.set(percent, &format!("{gib:.1}G"));
        }
        if let Some(c) = self.sensor.as_deref().and_then(system::celsius) {
            // 30 °C reads as empty and 100 °C as full.
            self.temperature.set((c - 30.0) / 0.7, &format!("{c:.0}°"));
        }
        if let Some(percent) = system::disk_percent("/") {
            self.disk.set(percent, &format!("{percent:.0}%"));
        }
    }
}

fn weather_card(state: &weather::State) -> gtk4::Box {
    let root = card(Orientation::Vertical, 8);
    root.set_vexpand(true);
    let top = gtk4::Box::new(Orientation::Horizontal, 10);
    let icon = label("dash-weather-icon");
    let text = gtk4::Box::new(Orientation::Vertical, 0);
    text.set_valign(Align::Center);
    let temp = label("dash-temp");
    let desc = label("dash-muted");
    desc.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    desc.set_max_width_chars(18);
    text.append(&temp);
    text.append(&desc);
    top.append(&icon);
    top.append(&text);
    root.append(&top);
    let days = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(3)
        .build();
    root.append(&days);
    ui::bind(&root, state, move |root, data| {
        let summary = data.as_ref().and_then(weather::summary);
        root.set_visible(summary.is_some());
        let Some(s) = summary else { return };
        icon.set_text(s.icon);
        temp.set_markup(&format!(
            "{}° <span size='11pt' weight='normal' foreground='#8b8ba3'>feels {}°</span>",
            ui::escape(&s.temp),
            ui::escape(&s.feels)
        ));
        desc.set_text(&s.desc);
        while let Some(child) = days.first_child() {
            days.remove(&child);
        }
        for (row, day) in s.days.iter().enumerate() {
            for (column, text) in [
                day.name.clone(),
                day.icon.to_string(),
                format!("{}° / {}°", day.max, day.min),
            ]
            .iter()
            .enumerate()
            {
                let l = label("dash-day");
                l.set_text(text);
                days.attach(&l, column as i32, row as i32, 1, 1);
            }
        }
    });
    root
}

/// Loads a cover from a `file://` or `http(s)://` address, off the UI thread.
async fn cover(url: String) -> Option<gdk::Texture> {
    let task = crate::runtime::handle().spawn(async move {
        if url.starts_with("http://") || url.starts_with("https://") {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .ok()?;
            let mut reply = client
                .get(&url)
                .send()
                .await
                .ok()?
                .error_for_status()
                .ok()?;
            let mut bytes = Vec::new();
            while let Some(chunk) = reply.chunk().await.ok()? {
                if bytes.len() + chunk.len() > MAX_COVER_BYTES {
                    return None;
                }
                bytes.extend_from_slice(&chunk);
            }
            Some(bytes)
        } else {
            let (path, _) = glib::filename_from_uri(&url).ok()?;
            let size = tokio::fs::metadata(&path).await.ok()?.len();
            if size > MAX_COVER_BYTES as u64 {
                return None;
            }
            tokio::fs::read(path).await.ok()
        }
    });
    let bytes = task.await.ok()??;
    gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok()
}

struct Music {
    root: gtk4::Box,
    cover: gtk4::Image,
    /// Cover on screen, to load each one once.
    shown: RefCell<String>,
    state: watch::Receiver<Track>,
}

impl Music {
    fn new(state: &watch::Receiver<Track>) -> Rc<Self> {
        let root = card(Orientation::Horizontal, 12);
        // An Image, not a Picture: a Picture asks for the file's own size.
        let cover = gtk4::Image::new();
        cover.set_pixel_size(COVER);
        cover.add_css_class("dash-cover");
        cover.set_overflow(gtk4::Overflow::Hidden);
        cover.set_visible(false);
        root.append(&cover);

        let text = gtk4::Box::new(Orientation::Vertical, 3);
        text.set_valign(Align::Center);
        text.set_hexpand(true);
        let title = label("dash-title");
        let artist = label("dash-muted");
        for l in [&title, &artist] {
            l.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            l.set_max_width_chars(44);
        }
        let progress = glow::Meter::new(120);
        progress.set_color(glow::PRIMARY);
        progress.area.set_hexpand(true);
        progress.area.set_margin_top(5);
        text.append(&title);
        text.append(&artist);
        text.append(&progress.area);
        root.append(&text);

        let mut buttons = Vec::new();
        for (icon, method) in [
            ("\u{f048}", "Previous"),
            ("\u{f04b}", "PlayPause"),
            ("\u{f051}", "Next"),
        ] {
            let b = gtk4::Button::with_label(icon);
            b.add_css_class("dash-control");
            b.set_valign(Align::Center);
            let state = state.clone();
            b.connect_clicked(move |_| media::command(&state.borrow().bus, method));
            root.append(&b);
            buttons.push(b);
        }
        let play = buttons.swap_remove(1);
        play.add_css_class("main");

        let music = Rc::new(Self {
            root,
            cover,
            shown: RefCell::default(),
            state: state.clone(),
        });
        let weak = Rc::downgrade(&music);
        ui::bind(&music.root, state, move |root, track| {
            root.set_visible(!track.title.is_empty());
            title.set_text(&track.title);
            artist.set_text(&track.artist);
            artist.set_visible(!track.artist.is_empty());
            progress.area.set_visible(track.progress > 0.0);
            play.set_label(if track.playing {
                "\u{f04c}"
            } else {
                "\u{f04b}"
            });
            // A second of a song is about a pixel: nothing to glide.
            progress.jump(track.progress * 100.0);
            if root.is_mapped()
                && let Some(music) = weak.upgrade()
            {
                music.load_cover();
            }
        });
        music
    }

    fn load_cover(self: &Rc<Self>) {
        let url = self.state.borrow().art.clone();
        if *self.shown.borrow() == url {
            return;
        }
        self.shown.replace(url.clone());
        if url.is_empty() {
            self.cover.set_visible(false);
            return;
        }
        let weak = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let texture = cover(url.clone()).await;
            if let Some(music) = weak.upgrade()
                && *music.shown.borrow() == url
            {
                music.cover.set_visible(texture.is_some());
                music.cover.set_paintable(texture.as_ref());
            }
        });
    }
}

pub fn init(
    anchor: &gtk4::Box,
    surface: &Rc<Surface>,
    weather: &weather::State,
    media: &watch::Receiver<Track>,
) {
    let body = gtk4::Box::new(Orientation::Vertical, 10);
    let top = gtk4::Box::new(Orientation::Horizontal, 10);

    let now = gtk4::Box::new(Orientation::Vertical, 10);
    let time_card = card(Orientation::Vertical, 0);
    let time = label("dash-time");
    let date = label("dash-muted");
    time_card.append(&time);
    time_card.append(&date);
    now.append(&time_card);
    now.append(&weather_card(weather));
    top.append(&now);

    let month = card(Orientation::Vertical, 0);
    top.append(&month);

    let grid = gtk4::Grid::builder()
        .row_spacing(10)
        .column_spacing(14)
        .valign(Align::Center)
        .vexpand(true)
        .build();
    let load_card = card(Orientation::Vertical, 0);
    load_card.append(&grid);
    top.append(&load_card);
    let load = Rc::new(Load::new(&grid));
    body.append(&top);
    let music = Music::new(media);
    body.append(&music.root);

    let set_time = move || {
        let now = Local::now();
        time.set_text(&now.format("%H:%M").to_string());
        date.set_text(&now.format("%A, %d %B").to_string());
    };
    let ticking = Rc::new(Cell::new(false));
    let weak_body = body.downgrade();
    let weak_month = month.downgrade();
    let before = {
        let set_time = Rc::new(set_time);
        move || {
            let Some(month) = weak_month.upgrade() else {
                return;
            };
            set_time();
            while let Some(page) = month.first_child() {
                month.remove(&page);
            }
            let today = Local::now().date_naive();
            month.append(&clock::month_page(clock::month_start(today, 0), today));
            load.start();
            load.refresh_slow();
            music.load_cover();
            if ticking.replace(true) {
                return;
            }
            let (load, set_time) = (load.clone(), set_time.clone());
            let (ticking, body) = (ticking.clone(), weak_body.clone());
            glib::timeout_add_local(REFRESH, move || {
                if body.upgrade().is_some_and(|b| b.is_mapped()) {
                    load.refresh();
                    set_time();
                    glib::ControlFlow::Continue
                } else {
                    ticking.set(false);
                    glib::ControlFlow::Break
                }
            });
        }
    };
    surface.attach(anchor, &body, Open::HoverSlow, before);
}
