//! Waybar-style pulseaudio module: mic state + sink volume in one label.
//! Left click mutes the sink, middle cycles the output, right mutes the mic,
//! scroll changes the volume by 5 %.
use crate::modules::{ui, wpctl};
use gtk4::prelude::*;
use gtk4::{EventControllerScroll, EventControllerScrollFlags};
use pulse::callbacks::ListResult;
use pulse::context::subscribe::{Facility, InterestMaskSet};
use pulse::context::{Context, FlagSet as ContextFlagSet};
use pulse::mainloop::standard::Mainloop;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Audio {
    pub volume: u32,
    pub muted: bool,
    pub bluetooth: bool,
    pub mic_muted: bool,
    /// Active port name, e.g. `analog-output-headphones`.
    pub port: String,
    pub description: String,
}

/// Waybar picks the icon from the port type; the default pair splits at 50 %.
pub fn icon(a: &Audio) -> char {
    let port = a.port.to_lowercase();
    if port.contains("headphone") {
        '\u{f025}'
    } else if port.contains("headset") || port.contains("handsfree") {
        '\u{f590}'
    } else if port.contains("phone") || port.contains("portable") {
        '\u{f095}'
    } else if port.contains("car") {
        '\u{f1b9}'
    } else if a.volume < 50 {
        '\u{f027}'
    } else {
        '\u{f028}'
    }
}

pub fn view(a: &Audio) -> String {
    let source = if a.mic_muted { '\u{f131}' } else { '\u{f130}' };
    if a.muted {
        return format!("{source}  \u{f6a9} Muted");
    }
    let icon = icon(a);
    if a.bluetooth {
        format!("{source}  {icon}\u{f294} {}%", a.volume)
    } else {
        format!("{source} {icon} {}%", a.volume)
    }
}

pub fn init(container: &gtk4::Box) {
    let (btn, label) = ui::label_button("");
    btn.set_widget_name("pulseaudio");
    container.append(&btn);

    let scroll = EventControllerScroll::new(EventControllerScrollFlags::VERTICAL);
    btn.add_controller(scroll.clone());
    let acc = Rc::new(RefCell::new(0.0));
    scroll.connect_scroll(move |_, _, dy| {
        let mut acc = acc.borrow_mut();
        *acc += dy;
        while *acc <= -1.0 {
            // Waybar's max-volume defaults to 100.
            wpctl::run(["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", "5%+"]);
            *acc += 1.0;
        }
        while *acc >= 1.0 {
            wpctl::run(["set-volume", "@DEFAULT_AUDIO_SINK@", "5%-"]);
            *acc -= 1.0;
        }
        glib::Propagation::Stop
    });
    btn.connect_clicked(|_| ui::spawn_sh("pactl set-sink-mute @DEFAULT_SINK@ toggle"));
    ui::on_extra_clicks(
        &btn,
        Some(Box::new(|| {
            ui::spawn_sh("~/.config/waybar/scripts/audioswitch.sh")
        })),
        Some(Box::new(|| {
            ui::spawn_sh("pactl set-source-mute @DEFAULT_SOURCE@ toggle")
        })),
    );

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Audio>();
    glib::MainContext::default().spawn_local(async move {
        let mut cache = String::new();
        while let Some(a) = rx.recv().await {
            btn.set_tooltip_text(Some(&format!("{} {}%", a.description, a.volume)));
            ui::set_label(&label, &mut cache, view(&a));
        }
    });

    std::thread::spawn(move || run(tx));
}

/// Reconnects whenever the server goes away (e.g. `systemctl --user restart pipewire-pulse`).
fn run(tx: tokio::sync::mpsc::UnboundedSender<Audio>) {
    while !tx.is_closed() {
        connect_once(&tx);
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}

fn connect_once(tx: &tokio::sync::mpsc::UnboundedSender<Audio>) {
    let tx = tx.clone();
    let Some(mut mainloop) = Mainloop::new() else {
        return;
    };
    let Some(mut proplist) = pulse::proplist::Proplist::new() else {
        return;
    };
    let _ = proplist.set_str(
        pulse::proplist::properties::APPLICATION_NAME,
        "vibebar-pulseaudio",
    );
    let Some(ctx) = Context::new_with_proplist(&mainloop, "PulseaudioContext", &proplist) else {
        return;
    };
    let context = Rc::new(RefCell::new(ctx));
    if context
        .borrow_mut()
        .connect(None, ContextFlagSet::NOFLAGS, None)
        .is_err()
    {
        return;
    }
    loop {
        // Blocking iterate: a non-blocking one spins a core while connecting.
        let _ = mainloop.iterate(true);
        let state = context.borrow().get_state();
        if state == pulse::context::State::Ready {
            break;
        }
        if !state.is_good() {
            return;
        }
    }

    let audio = Rc::new(RefCell::new(Audio::default()));
    let refresh = {
        let context = context.clone();
        move || {
            let tx = tx.clone();
            let audio = audio.clone();
            let ctx = context.clone();
            context.borrow().introspect().get_server_info(move |info| {
                let sink = info.default_sink_name.as_deref().map(str::to_string);
                let source = info.default_source_name.as_deref().map(str::to_string);
                let introspect = ctx.borrow().introspect();
                if let Some(sink) = sink {
                    let (tx, audio) = (tx.clone(), audio.clone());
                    introspect.get_sink_info_by_name(&sink, move |res| {
                        if let ListResult::Item(s) = res {
                            let mut a = audio.borrow_mut();
                            a.volume = (s.volume.avg().0 as f64 / 65536.0 * 100.0).round() as u32;
                            a.muted = s.mute;
                            a.bluetooth = s.name.as_deref().is_some_and(|n| n.starts_with("bluez"));
                            a.port = s
                                .active_port
                                .as_ref()
                                .and_then(|p| p.name.as_deref())
                                .unwrap_or("")
                                .to_string();
                            a.description = s.description.as_deref().unwrap_or("").to_string();
                            let _ = tx.send(a.clone());
                        }
                    });
                }
                if let Some(source) = source {
                    let (tx, audio) = (tx.clone(), audio.clone());
                    introspect.get_source_info_by_name(&source, move |res| {
                        if let ListResult::Item(s) = res {
                            let mut a = audio.borrow_mut();
                            a.mic_muted = s.mute;
                            let _ = tx.send(a.clone());
                        }
                    });
                }
            });
        }
    };
    refresh();
    let refresh = Rc::new(refresh);
    context
        .borrow_mut()
        .set_subscribe_callback(Some(Box::new(move |fac, _, _| {
            if matches!(
                fac,
                Some(Facility::Sink | Facility::Source | Facility::Server)
            ) {
                refresh();
            }
        })));
    context.borrow_mut().subscribe(
        InterestMaskSet::SINK | InterestMaskSet::SOURCE | InterestMaskSet::SERVER,
        |_| {},
    );
    loop {
        if mainloop.iterate(true).is_error() || !context.borrow().get_state().is_good() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_cases() {
        let base = Audio {
            volume: 40,
            ..Default::default()
        };
        let cases = [
            ("low volume", base.clone(), "\u{f130} \u{f027} 40%"),
            (
                "high volume",
                Audio {
                    volume: 50,
                    ..base.clone()
                },
                "\u{f130} \u{f028} 50%",
            ),
            (
                "mic muted",
                Audio {
                    mic_muted: true,
                    ..base.clone()
                },
                "\u{f131} \u{f027} 40%",
            ),
            (
                "sink muted",
                Audio {
                    muted: true,
                    ..base.clone()
                },
                "\u{f130}  \u{f6a9} Muted",
            ),
            (
                "bluetooth",
                Audio {
                    bluetooth: true,
                    ..base.clone()
                },
                "\u{f130}  \u{f027}\u{f294} 40%",
            ),
            (
                "headphones port",
                Audio {
                    port: "analog-output-headphones".into(),
                    ..base.clone()
                },
                "\u{f130} \u{f025} 40%",
            ),
        ];
        for (name, a, want) in cases {
            assert_eq!(view(&a), want, "{name}");
        }
    }
}
