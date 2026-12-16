//! One MPRIS player, like the old custom/media + mediaplayer.py.
//! Left click previous, middle play/pause, right next.
use crate::modules::ui;
use gtk4::prelude::*;
use mpris::{PlaybackStatus, PlayerFinder};
use std::time::Duration;

pub const MAX_CHARS: usize = 50;
pub const MAX_CHARS_COMPACT: usize = 14;

pub fn track_text(artist: &str, title: &str, status: PlaybackStatus) -> String {
    let info = if !artist.is_empty() && !title.is_empty() {
        format!("{artist} - {title}")
    } else {
        title.to_string()
    };
    if info.is_empty() {
        return info;
    }
    if status == PlaybackStatus::Playing {
        info
    } else {
        format!("\u{f28b} {info}")
    }
}

/// `spotifast` matches `spotifast` and instances like `spotifast.instance42`,
/// the same names `playerctl -p spotifast` accepts.
pub fn matches_player(bus_name: &str, player: &str) -> bool {
    bus_name == player
        || bus_name
            .strip_prefix(player)
            .is_some_and(|rest| rest.starts_with('.'))
}

/// What the player thread sends to the UI each second.
#[derive(Debug, Default, Clone, PartialEq)]
struct Track {
    text: String,
    playing: bool,
    /// Position / length, 0..1 (0 when the player does not report it).
    progress: f64,
}

/// spotifast in its own pill: equalizer while playing, fade on track change,
/// progress line along the bottom. The pill hides when nothing plays.
pub fn init(container: &gtk4::Box, player: &'static str, max_chars: usize) {
    let label = gtk4::Label::new(None);
    label.set_use_markup(true);
    let eq = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    eq.add_css_class("eq");
    eq.set_valign(gtk4::Align::Center);
    for _ in 0..3 {
        let bar = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        bar.add_css_class("eq-bar");
        bar.set_valign(gtk4::Align::End);
        eq.append(&bar);
    }
    eq.set_size_request(-1, 12);
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    row.append(&label);
    row.append(&eq);
    let progress = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    progress.add_css_class("media-progress");
    progress.set_halign(gtk4::Align::Start);
    progress.set_valign(gtk4::Align::End);
    progress.set_can_target(false);
    let overlay = gtk4::Overlay::new();
    overlay.set_child(Some(&row));
    overlay.add_overlay(&progress);

    let btn = ui::empty_button();
    btn.set_widget_name("custom-media");
    btn.set_child(Some(&overlay));
    container.append(&btn);
    container.set_visible(false);

    btn.connect_clicked(move |_| ui::spawn_sh(&format!("playerctl -p {player} previous")));
    ui::on_extra_clicks(
        &btn,
        Some(Box::new(move || {
            ui::spawn_sh(&format!("playerctl -p {player} play-pause"))
        })),
        Some(Box::new(move || {
            ui::spawn_sh(&format!("playerctl -p {player} next"))
        })),
    );

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Track>();
    let pill = container.clone();
    glib::MainContext::default().spawn_local(async move {
        let mut cache = String::new();
        while let Some(t) = rx.recv().await {
            pill.set_visible(!t.text.is_empty());
            if t.playing {
                btn.add_css_class("playing");
            } else {
                btn.remove_css_class("playing");
            }
            let color = if t.playing { "#ededf6" } else { "#8b8ba3" };
            let markup = format!(
                "<span color=\"#1DB954\">\u{f1bc}</span> <span color=\"{color}\">{}</span>",
                ui::escape(&ui::truncate(&t.text, max_chars))
            );
            if markup != cache && !cache.is_empty() && !t.text.is_empty() {
                // Restart the fade-in on a new track.
                label.remove_css_class("track-new");
                let l = label.clone();
                glib::idle_add_local_once(move || l.add_css_class("track-new"));
            }
            ui::set_markup(&label, &mut cache, markup);
            let width = (row.width() as f64 * t.progress).round() as i32;
            progress.set_size_request(width.max(0), 2);
        }
    });

    std::thread::spawn(move || {
        let Ok(finder) = PlayerFinder::new() else {
            return;
        };
        let mut last = Track::default();
        loop {
            let track = finder
                .find_all()
                .ok()
                .and_then(|ps| {
                    ps.into_iter()
                        .find(|p| matches_player(p.bus_name_trimmed(), player))
                })
                .and_then(|p| {
                    let md = p.get_metadata().ok()?;
                    let artist = md.artists().map(|a| a.join(", ")).unwrap_or_default();
                    let title = md.title().unwrap_or_default().to_string();
                    let status = p.get_playback_status().unwrap_or(PlaybackStatus::Stopped);
                    let length = md.length().map(|l| l.as_secs_f64()).unwrap_or(0.0);
                    let position = p.get_position().map(|d| d.as_secs_f64()).unwrap_or(0.0);
                    Some(Track {
                        text: track_text(&artist, &title, status),
                        playing: status == PlaybackStatus::Playing,
                        progress: progress_fraction(position, length),
                    })
                })
                .unwrap_or_default();
            if track != last {
                if tx.send(track.clone()).is_err() {
                    break;
                }
                last = track;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

/// Played fraction, 0 when the length is unknown.
pub fn progress_fraction(position: f64, length: f64) -> f64 {
    if length > 0.0 {
        (position / length).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_text_cases() {
        let cases = [
            ("Artist", "Song", PlaybackStatus::Playing, "Artist - Song"),
            ("", "Song", PlaybackStatus::Playing, "Song"),
            (
                "Artist",
                "Song",
                PlaybackStatus::Paused,
                "\u{f28b} Artist - Song",
            ),
            ("", "", PlaybackStatus::Paused, ""),
        ];
        for (a, t, s, want) in cases {
            assert_eq!(track_text(a, t, s), want);
        }
    }

    #[test]
    fn progress_fraction_cases() {
        assert_eq!(progress_fraction(30.0, 120.0), 0.25);
        assert_eq!(progress_fraction(500.0, 120.0), 1.0);
        assert_eq!(progress_fraction(10.0, 0.0), 0.0);
    }

    #[test]
    fn matches_player_cases() {
        assert!(matches_player("spotifast", "spotifast"));
        assert!(matches_player("spotifast.instance42", "spotifast"));
        assert!(!matches_player("spotifastx", "spotifast"));
        assert!(!matches_player("spotify", "spotifast"));
    }

    #[test]
    fn truncate_counts_chars_not_bytes() {
        let long = "ñ".repeat(60);
        let out = ui::truncate(&long, 50);
        assert_eq!(out.chars().count(), 50);
        assert!(out.ends_with('…'));
        assert_eq!(ui::truncate("short", 50), "short");
    }
}
