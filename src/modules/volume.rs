use crate::modules::{ui, wpctl};
use gtk4::prelude::*;
use gtk4::{EventControllerScroll, EventControllerScrollFlags};
use std::cell::RefCell;
use std::rc::Rc;

pub fn init(container: &gtk4::Box, audio: &super::audio::Audio) {
    let (btn, label) = ui::label_button(" ...%");
    container.append(&btn);

    // Use default flags to receive raw high-resolution scroll events.
    // We do NOT use DISCRETE here because we want to accumulate the raw deltas manually.
    let scroll = EventControllerScroll::new(EventControllerScrollFlags::VERTICAL);
    btn.add_controller(scroll.clone());

    // Accumulator to track fractional scroll events from high-res mice
    let scroll_accum = Rc::new(RefCell::new(0.0));
    let scroll_accum_clone = scroll_accum.clone();

    scroll.connect_scroll(move |_, _, dy| {
        let mut acc = scroll_accum_clone.borrow_mut();
        *acc += dy;

        // Threshold of 1.0 corresponds to a standard "click" or "notch"
        // Handle Volume UP (dy < 0)
        while *acc <= -1.0 {
            wpctl::run(["set-volume", "@DEFAULT_AUDIO_SINK@", "5%+"]);
            *acc += 1.0;
        }

        // Handle Volume DOWN (dy > 0)
        while *acc >= 1.0 {
            wpctl::run(["set-volume", "@DEFAULT_AUDIO_SINK@", "5%-"]);
            *acc -= 1.0;
        }

        glib::Propagation::Stop
    });

    btn.connect_clicked(|_| {
        wpctl::run(["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"]);
    });

    ui::bind(&label, &audio.volume, |label, state| {
        if let Some((percent, muted)) = state {
            let icon = if *muted { "" } else { "" };
            label.set_label(&format!("{icon}  {percent}%"));
        } else {
            label.set_label(" ...%");
        }
    });
}
