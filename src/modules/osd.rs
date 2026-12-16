//! Level shown for a moment when a volume or brightness key is pressed. It
//! comes out of the bar like every panel and turns into one if the pointer
//! goes to a module meanwhile.
use crate::modules::brightness::Brightness;
use crate::modules::glow::{self, Meter};
use crate::modules::pulseaudio::{self, Audio};
use crate::modules::surface::{Page, Surface};
use crate::modules::ui;
use gtk4::prelude::*;
use gtk4::{Align, Label, Orientation};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const SHOWN: Duration = Duration::from_millis(1400);
const WIDTH: i32 = 220;
const HEIGHT: i32 = 32;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Volume,
    Microphone,
    Brightness,
}

pub struct Osd {
    surface: Rc<Surface>,
    anchor: gtk4::Widget,
    page: Page,
    icon: Label,
    meter: Meter,
    value: Label,
    kind: Cell<Kind>,
    audio: RefCell<Audio>,
    brightness: Cell<u32>,
}

/// Icon, colour, level (0-100) and text of an indicator.
fn view(kind: Kind, audio: &Audio, brightness: u32) -> (String, (f64, f64, f64), f64, String) {
    match kind {
        Kind::Volume if audio.muted => ("\u{f6a9}".into(), glow::BRAND3, 0.0, "Muted".into()),
        Kind::Volume => (
            pulseaudio::icon(audio).to_string(),
            glow::BRAND2,
            f64::from(audio.volume),
            format!("{}%", audio.volume),
        ),
        Kind::Microphone if audio.mic_muted => {
            ("\u{f131}".into(), glow::BRAND3, 0.0, "Mic off".into())
        }
        Kind::Microphone => ("\u{f130}".into(), glow::BRAND2, 100.0, "Mic on".into()),
        Kind::Brightness => (
            "\u{f185}".into(),
            glow::WARM,
            f64::from(brightness),
            format!("{brightness}%"),
        ),
    }
}

impl Osd {
    pub fn new(
        surface: &Rc<Surface>,
        anchor: &impl IsA<gtk4::Widget>,
        brightness: Option<&Brightness>,
    ) -> Rc<Self> {
        let row = gtk4::Box::new(Orientation::Horizontal, 12);
        // The icons come from fonts of different heights.
        row.set_size_request(-1, HEIGHT);
        let icon = Label::new(None);
        icon.add_css_class("osd-icon");
        let meter = Meter::new(WIDTH);
        let value = Label::new(None);
        value.add_css_class("osd-value");
        value.set_width_chars(7);
        value.set_xalign(1.0);
        value.set_halign(Align::End);
        row.append(&icon);
        row.append(&meter.area);
        row.append(&value);
        let osd = Rc::new(Self {
            surface: surface.clone(),
            anchor: anchor.clone().upcast(),
            page: surface.page(&row),
            icon,
            meter,
            value,
            kind: Cell::new(Kind::Volume),
            audio: RefCell::default(),
            brightness: Cell::new(0),
        });
        if let Some(brightness) = brightness {
            let weak = Rc::downgrade(&osd);
            ui::bind(&row, &brightness.level, move |_, level| {
                if let (Some(osd), Some(level)) = (weak.upgrade(), level) {
                    osd.brightness.set(*level);
                    osd.refresh();
                }
            });
        }
        osd
    }

    pub fn set_audio(&self, audio: &Audio) {
        self.audio.replace(audio.clone());
        self.refresh();
    }

    fn refresh(&self) {
        let (icon, color, level, text) =
            view(self.kind.get(), &self.audio.borrow(), self.brightness.get());
        self.icon.set_markup(&format!(
            "<span foreground='{}'>{icon}</span>",
            glow::hex(color)
        ));
        self.value.set_text(&text);
        self.meter.set_color(color);
        if self.page.is_shown() {
            self.meter.set(0.0, level);
        } else {
            self.meter.jump(level);
        }
    }

    /// Shows the present level at once; the new one glides in when it arrives.
    pub fn show(&self, kind: Kind) {
        if self.kind.replace(kind) != kind || !self.page.is_shown() {
            self.refresh();
        }
        self.surface.flash(&self.page, &self.anchor, SHOWN);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_cases() {
        let on = Audio {
            volume: 40,
            ..Audio::default()
        };
        let muted = Audio {
            muted: true,
            mic_muted: true,
            ..on.clone()
        };
        let cases = [
            ("volume", Kind::Volume, &on, 40.0, "40%"),
            ("muted reads as empty", Kind::Volume, &muted, 0.0, "Muted"),
            ("microphone", Kind::Microphone, &on, 100.0, "Mic on"),
            ("microphone off", Kind::Microphone, &muted, 0.0, "Mic off"),
            ("brightness", Kind::Brightness, &muted, 23.0, "23%"),
        ];
        for (name, kind, audio, level, text) in cases {
            let got = view(kind, audio, 23);
            assert_eq!((got.2, got.3.as_str()), (level, text), "{name}");
        }
    }
}
