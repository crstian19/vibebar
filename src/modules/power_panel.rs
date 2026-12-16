//! Panel of the battery module: charge, time left and draw, a brightness
//! slider and the power profiles. Uses the producers the bar already has.
use crate::modules::battery::{self, Battery};
use crate::modules::brightness::Brightness;
use crate::modules::glow::Meter;
use crate::modules::power_profile::{self, Profiles};
use crate::modules::ui;
use gtk4::prelude::*;
use gtk4::{Align, Label, Orientation, Scale};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

const WIDTH: i32 = 300;
/// After a drag, ignore sysfs echoing the levels on the way for this long.
const ECHO_GUARD: Duration = Duration::from_millis(400);

pub struct PowerPanel {
    pub body: gtk4::Box,
    meter: Meter,
}

fn label(class: &str) -> Label {
    let l = Label::new(None);
    l.add_css_class(class);
    l.set_halign(Align::Start);
    l
}

impl PowerPanel {
    pub fn new(
        battery: &watch::Receiver<Option<Battery>>,
        brightness: Option<&Brightness>,
        profiles: &Profiles,
    ) -> Self {
        let body = gtk4::Box::new(Orientation::Vertical, 12);
        body.set_size_request(WIDTH, -1);

        let top = gtk4::Box::new(Orientation::Horizontal, 12);
        let percent = label("power-percent");
        let text = gtk4::Box::new(Orientation::Vertical, 0);
        text.set_valign(Align::Center);
        let status = label("power-status");
        let detail = label("power-detail");
        text.append(&status);
        text.append(&detail);
        top.append(&percent);
        top.append(&text);
        body.append(&top);

        let meter = Meter::new(WIDTH);
        body.append(&meter.area);
        {
            let meter = meter.clone();
            ui::bind(&top, battery, move |_, b| {
                let Some(b) = b else { return };
                percent.set_text(&format!("{}%", b.percent));
                status.set_text(battery::status_text(b));
                let line = battery::detail_text(b);
                detail.set_visible(!line.is_empty());
                detail.set_text(&line);
                meter.set_color(battery::color(b));
                meter.set(0.0, f64::from(b.percent));
                meter.area.queue_draw();
            });
        }

        if let Some(brightness) = brightness {
            body.append(&brightness_row(brightness));
        }
        body.append(&profile_row(profiles));
        Self { body, meter }
    }

    pub fn replay(&self) -> impl Fn() + 'static {
        let meter = self.meter.clone();
        move || meter.replay()
    }
}

fn brightness_row(brightness: &Brightness) -> gtk4::Box {
    let row = gtk4::Box::new(Orientation::Horizontal, 8);
    row.add_css_class("level-row");
    let icon = Label::new(Some("\u{f185}"));
    icon.add_css_class("power-sun");
    // Never 0: that turns some panels off.
    let scale = Scale::with_range(Orientation::Horizontal, 1.0, 100.0, 1.0);
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    let pct = Label::new(None);
    pct.add_css_class("level-pct");
    pct.set_width_chars(4);
    pct.set_xalign(1.0);
    row.append(&icon);
    row.append(&scale);
    row.append(&pct);

    let quiet = Rc::new(Cell::new(false));
    let touched = Rc::new(Cell::new(None::<Instant>));
    {
        let (quiet, touched, pct) = (quiet.clone(), touched.clone(), pct.clone());
        let target = brightness.target.clone();
        scale.connect_value_changed(move |s| {
            if quiet.get() {
                return;
            }
            let level = s.value().round() as u32;
            pct.set_text(&format!("{level}%"));
            touched.set(Some(Instant::now()));
            target.send_replace(Some(level));
        });
    }
    ui::bind(&scale, &brightness.level, move |scale, level| {
        let Some(level) = level else { return };
        if touched.get().is_some_and(|t| t.elapsed() < ECHO_GUARD) {
            return;
        }
        quiet.set(true);
        scale.set_value(f64::from(*level));
        quiet.set(false);
        pct.set_text(&format!("{level}%"));
    });
    row
}

/// One button per profile the service offers; the active one is filled.
fn profile_row(profiles: &Profiles) -> gtk4::Box {
    let row = gtk4::Box::new(Orientation::Horizontal, 6);
    row.set_homogeneous(true);
    row.add_css_class("segments");
    let buttons = RefCell::new(Vec::<(String, gtk4::Button)>::new());
    let state = profiles.clone();
    ui::bind(&row, profiles, move |row, profile| {
        row.set_visible(profile.is_some());
        let Some(profile) = profile else { return };
        let mut buttons = buttons.borrow_mut();
        if !buttons.iter().map(|(n, _)| n).eq(profile.names()) {
            for (_, button) in buttons.drain(..) {
                row.remove(&button);
            }
            for name in profile.names() {
                let (icon, _, title) = power_profile::view(name);
                let content = gtk4::Box::new(Orientation::Vertical, 3);
                let icon = Label::new(Some(icon));
                icon.add_css_class("segment-icon");
                content.append(&icon);
                let caption = Label::new(Some(title));
                caption.add_css_class("segment-name");
                content.append(&caption);
                let button = gtk4::Button::builder().child(&content).build();
                button.add_css_class("segment");
                let (state, wanted) = (state.clone(), name.clone());
                button.connect_clicked(move |_| {
                    if let Some(profile) = state.borrow().as_ref() {
                        profile.switch_to(&wanted);
                    }
                });
                row.append(&button);
                buttons.push((name.clone(), button));
            }
        }
        for (name, button) in buttons.iter() {
            if name == profile.active() {
                button.add_css_class("on");
            } else {
                button.remove_css_class("on");
            }
        }
    });
    row
}
