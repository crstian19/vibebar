//! One MPRIS player, like the old custom/media + mediaplayer.py.
//! Left click previous, middle play/pause, right next.
use crate::modules::ui;
use gtk4::prelude::*;
use mpris::{PlaybackStatus, PlayerFinder};
use std::time::Duration;

const MAX_CHARS: usize = 50;

pub fn track_text(artist: &str, title: &str, status: PlaybackStatus) -> String {
    let info = if !artist.is_empty() && !title.is_empty() {
        format!("{artist} - {title}")
    } else {
        title.to_string()
    };
    if info.is_empty() {
        return info;
    }
    let info = if status == PlaybackStatus::Playing {
        info
    } else {
        format!("\u{f28b} {info}")
    };
    ui::truncate(&info, MAX_CHARS)
}

/// `spotifast` matches `spotifast` and instances like `spotifast.instance42`,
/// the same names `playerctl -p spotifast` accepts.
pub fn matches_player(bus_name: &str, player: &str) -> bool {
    bus_name == player
        || bus_name
            .strip_prefix(player)
            .is_some_and(|rest| rest.starts_with('.'))
}

pub fn init(container: &gtk4::Box, player: &'static str) {
    let (btn, label) = ui::markup_button("");
    btn.set_widget_name("custom-media");
    btn.set_visible(false);
    container.append(&btn);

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

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    glib::MainContext::default().spawn_local(async move {
        let mut cache = String::new();
        while let Some(text) = rx.recv().await {
            btn.set_visible(!text.is_empty());
            ui::set_markup(
                &label,
                &mut cache,
                format!(
                    "<span color=\"#1DB954\">\u{f1bc}</span> {}",
                    ui::escape(&text)
                ),
            );
        }
    });

    std::thread::spawn(move || {
        let Ok(finder) = PlayerFinder::new() else {
            return;
        };
        let mut last = String::new();
        loop {
            let text = finder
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
                    Some(track_text(&artist, &title, status))
                })
                .unwrap_or_default();
            if text != last {
                if tx.send(text.clone()).is_err() {
                    break;
                }
                last = text;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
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
