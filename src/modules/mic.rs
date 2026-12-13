use super::{audio::Audio, ui, wpctl};
use gtk4::prelude::*;

pub fn init(container: &gtk4::Box, audio: &Audio) {
    let button = ui::button("");
    container.append(&button);
    button.connect_clicked(|_| wpctl::run(["set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"]));
    ui::bind(&button, &audio.muted, |button, muted| {
        button.set_visible(*muted)
    });
}
