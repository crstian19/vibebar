//! One MPRIS player, like the old custom/media + mediaplayer.py.
//! Left click previous, middle play/pause, right next.
use crate::modules::ui;
use gtk4::{gio, prelude::*};
use mpris::{PlaybackStatus, PlayerFinder};
use std::time::Duration;
use tokio::sync::watch;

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

/// What is playing, read once a second and shared by every output.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Track {
    /// Text for the bar; empty unless it is the bar's own player.
    text: String,
    pub title: String,
    pub artist: String,
    /// Address of the cover, if any.
    pub art: String,
    /// Player's name on the session bus.
    pub bus: String,
    pub playing: bool,
    /// Position / length, 0..1 (0 when the player does not report it).
    pub progress: f64,
}

/// spotifast in its own pill: equalizer while playing, fade on track change,
/// progress line along the bottom. The pill hides when nothing plays.
pub fn init(
    container: &gtk4::Box,
    state: &watch::Receiver<Track>,
    player: &'static str,
    max_chars: usize,
) {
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

    let mut cache = String::new();
    ui::bind(container, state, move |pill, t| {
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
    });
}

/// `player` first; without it, whichever is playing, then any other.
pub fn start(player: &'static str) -> watch::Receiver<Track> {
    let (tx, rx) = watch::channel(Track::default());
    std::thread::spawn(move || {
        let Ok(finder) = PlayerFinder::new() else {
            return;
        };
        while !tx.is_closed() {
            ui::publish(&tx, read(&finder, player).unwrap_or_default());
            std::thread::sleep(Duration::from_secs(1));
        }
    });
    rx
}

fn read(finder: &PlayerFinder, wanted: &str) -> Option<Track> {
    let (p, status) = finder
        .find_all()
        .ok()?
        .into_iter()
        .map(|p| {
            let status = p.get_playback_status().unwrap_or(PlaybackStatus::Stopped);
            (p, status)
        })
        .min_by_key(|(p, status)| rank(p.bus_name_trimmed(), status, wanted))?;
    let md = p.get_metadata().ok()?;
    let artist = md.artists().map(|a| a.join(", ")).unwrap_or_default();
    let title = md.title().unwrap_or_default().to_string();
    let length = md.length().map(|l| l.as_secs_f64()).unwrap_or(0.0);
    let position = p.get_position().map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let own = matches_player(p.bus_name_trimmed(), wanted);
    Some(Track {
        text: if own {
            track_text(&artist, &title, status)
        } else {
            String::new()
        },
        art: md.art_url().unwrap_or_default().to_string(),
        bus: p.bus_name().to_string(),
        playing: status == PlaybackStatus::Playing,
        progress: progress_fraction(position, length),
        title,
        artist,
    })
}

/// Lower goes first.
fn rank(bus_name: &str, status: &PlaybackStatus, wanted: &str) -> u8 {
    match (matches_player(bus_name, wanted), status) {
        (true, _) => 0,
        (_, PlaybackStatus::Playing) => 1,
        (_, PlaybackStatus::Paused) => 2,
        _ => 3,
    }
}

/// Sends `Previous`, `PlayPause` or `Next` to a player.
pub fn command(bus: &str, method: &'static str) {
    if bus.is_empty() {
        return;
    }
    let bus = bus.to_string();
    glib::MainContext::default().spawn_local(async move {
        let call = async {
            gio::bus_get_future(gio::BusType::Session)
                .await?
                .call_future(
                    Some(&bus),
                    "/org/mpris/MediaPlayer2",
                    "org.mpris.MediaPlayer2.Player",
                    method,
                    None,
                    None,
                    gio::DBusCallFlags::NO_AUTO_START,
                    3000,
                )
                .await
        };
        if let Err(error) = call.await {
            eprintln!("[media] {method}: {error}");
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
    fn the_bars_player_wins_then_the_one_playing() {
        use PlaybackStatus::{Paused, Playing, Stopped};
        let r = |name: &str, status| rank(name, &status, "spotifast");
        assert!(r("spotifast", Stopped) < r("firefox", Playing));
        assert!(r("firefox", Playing) < r("mpv", Paused));
        assert!(r("mpv", Paused) < r("vlc", Stopped));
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
