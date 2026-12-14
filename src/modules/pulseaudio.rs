//! Waybar-style pulseaudio module: mic state + sink volume in one label.
//! Left click opens the mixer card, middle cycles the output, right mutes the
//! mic, scroll changes the volume by 5 %.
use crate::modules::mixer::{self, App, Device, Mixer, MixerCard};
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

/// Everything the pulse thread reports: the label's view and the mixer's.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct State {
    pub audio: Audio,
    pub mixer: Mixer,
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

/// Glow label: cyan volume icon (dim when muted), the level, a bluetooth mark,
/// and a pink slashed mic only while the mic is muted.
pub fn view(a: &Audio) -> String {
    let icon = if a.muted { '\u{f6a9}' } else { icon(a) };
    let color = if a.muted { "#5b5b70" } else { "#3dd6ff" };
    let level = if a.muted {
        "<span foreground='#5b5b70'>muted</span>".to_string()
    } else {
        format!("{}%", a.volume)
    };
    let bt = if a.bluetooth { "\u{f294}" } else { "" };
    let mic = if a.mic_muted {
        " <span foreground='#ff4fa3'>\u{f131}</span>"
    } else {
        ""
    };
    format!("<span foreground='{color}'>{icon}{bt}</span> {level}{mic}")
}

pub fn init(container: &gtk4::Box) {
    let label = gtk4::Label::new(None);
    label.set_use_markup(true);
    // Slider that unfolds on hover or scroll and folds back after a moment.
    let meter = crate::modules::glow::Meter::new(50);
    meter.set_color(crate::modules::glow::BRAND2);
    let reveal = gtk4::Revealer::builder()
        .transition_type(gtk4::RevealerTransitionType::SlideRight)
        .transition_duration(260)
        .child(&meter.area)
        .build();
    meter.area.set_margin_start(7);
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    row.append(&label);
    row.append(&reveal);
    let btn = ui::empty_button();
    btn.set_widget_name("pulseaudio");
    btn.set_child(Some(&row));
    container.append(&btn);

    let fold = Rc::new(RefCell::new(None::<glib::SourceId>));
    let poke = {
        let reveal = reveal.clone();
        let fold = fold.clone();
        move || {
            reveal.set_reveal_child(true);
            if let Some(id) = fold.borrow_mut().take() {
                id.remove();
            }
            let reveal = reveal.clone();
            let slot = fold.clone();
            *fold.borrow_mut() = Some(glib::timeout_add_local_once(
                std::time::Duration::from_millis(1600),
                move || {
                    slot.borrow_mut().take();
                    reveal.set_reveal_child(false);
                },
            ));
        }
    };
    let poke = Rc::new(poke);
    let motion = gtk4::EventControllerMotion::new();
    let p = poke.clone();
    motion.connect_enter(move |_, _, _| p());
    btn.add_controller(motion);

    let scroll = EventControllerScroll::new(EventControllerScrollFlags::VERTICAL);
    btn.add_controller(scroll.clone());
    let acc = Rc::new(RefCell::new(0.0));
    let p = poke.clone();
    scroll.connect_scroll(move |_, _, dy| {
        p();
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
    let card = MixerCard::new(&btn);
    // A click on the button while the card is open first closes it (autohide);
    // without this the same click would open it again at once.
    // So the guard only swallows the click whose press closed the card, the
    // close time is compared with the time of this click's own press.
    let guard = Rc::new(ClickGuard::default());
    {
        let guard = guard.clone();
        card.popover
            .connect_closed(move |_| guard.closed(std::time::Instant::now()));
    }
    {
        let guard = guard.clone();
        let press = gtk4::GestureClick::new();
        press.set_propagation_phase(gtk4::PropagationPhase::Capture);
        press.connect_pressed(move |_, _, _, _| guard.pressed(std::time::Instant::now()));
        btn.add_controller(press);
    }
    {
        let card = card.clone();
        btn.connect_clicked(move |_| {
            if guard.should_open() && !card.popover.is_visible() {
                card.popover.popup();
            }
        });
    }
    ui::on_extra_clicks(
        &btn,
        Some(Box::new(|| {
            ui::spawn_sh("~/.config/waybar/scripts/audioswitch.sh")
        })),
        Some(Box::new(|| {
            ui::spawn_sh("pactl set-source-mute @DEFAULT_SOURCE@ toggle")
        })),
    );

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<State>();
    glib::MainContext::default().spawn_local(async move {
        let mut cache = String::new();
        while let Some(state) = rx.recv().await {
            card.update(&state.mixer);
            let a = state.audio;
            btn.set_tooltip_text(Some(&format!(
                "{} {}%\n{}",
                a.description,
                a.volume,
                if a.mic_muted { "Mic muted" } else { "Mic on" }
            )));
            meter.set(0.0, if a.muted { 0.0 } else { a.volume as f64 });
            ui::set_markup(&label, &mut cache, view(&a));
        }
    });

    std::thread::spawn(move || run(tx));
}

/// Reconnects whenever the server goes away (e.g. `systemctl --user restart pipewire-pulse`).
fn run(tx: tokio::sync::mpsc::UnboundedSender<State>) {
    while !tx.is_closed() {
        connect_once(&tx);
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}

fn connect_once(tx: &tokio::sync::mpsc::UnboundedSender<State>) {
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

    let audio = Rc::new(RefCell::new(State::default()));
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
                {
                    let mut st = audio.borrow_mut();
                    st.mixer.default_sink = sink.clone().unwrap_or_default();
                    if source.is_none() {
                        // No default input any more: drop the stale one.
                        st.mixer.source = None;
                        st.audio.mic_muted = false;
                    }
                }
                if let Some(sink) = sink {
                    let (tx, audio) = (tx.clone(), audio.clone());
                    introspect.get_sink_info_by_name(&sink, move |res| {
                        if let ListResult::Item(s) = res {
                            let mut st = audio.borrow_mut();
                            let a = &mut st.audio;
                            a.volume = mixer::volume_pct(s.volume.avg().0);
                            a.muted = s.mute;
                            a.bluetooth = s.name.as_deref().is_some_and(|n| n.starts_with("bluez"));
                            a.port = s
                                .active_port
                                .as_ref()
                                .and_then(|p| p.name.as_deref())
                                .unwrap_or("")
                                .to_string();
                            a.description = s.description.as_deref().unwrap_or("").to_string();
                            let _ = tx.send(st.clone());
                        }
                    });
                }
                if let Some(source) = source {
                    let (tx, audio) = (tx.clone(), audio.clone());
                    introspect.get_source_info_by_name(&source, move |res| {
                        if let ListResult::Item(s) = res {
                            let mut st = audio.borrow_mut();
                            st.audio.mic_muted = s.mute;
                            st.mixer.source = Some(Device {
                                name: s.name.as_deref().unwrap_or("").to_string(),
                                description: s.description.as_deref().unwrap_or("").to_string(),
                                volume: mixer::volume_pct(s.volume.avg().0),
                                muted: s.mute,
                            });
                            let _ = tx.send(st.clone());
                        }
                    });
                }
                // Every output device, for the card's device list.
                let found = Rc::new(RefCell::new(Vec::new()));
                let (tx2, audio2) = (tx.clone(), audio.clone());
                introspect.get_sink_info_list(move |res| match res {
                    ListResult::Item(s) => found.borrow_mut().push(Device {
                        name: s.name.as_deref().unwrap_or("").to_string(),
                        description: s.description.as_deref().unwrap_or("").to_string(),
                        volume: mixer::volume_pct(s.volume.avg().0),
                        muted: s.mute,
                    }),
                    ListResult::End => {
                        let mut st = audio2.borrow_mut();
                        st.mixer.sinks = found.take();
                        let _ = tx2.send(st.clone());
                    }
                    ListResult::Error => {}
                });
                // Every app that is playing.
                let found = Rc::new(RefCell::new(Vec::new()));
                let (tx, audio) = (tx.clone(), audio.clone());
                introspect.get_sink_input_info_list(move |res| match res {
                    ListResult::Item(i) if i.has_volume => {
                        use pulse::proplist::properties as p;
                        let (name, icon) = mixer::app_identity(
                            i.proplist.get_str(p::APPLICATION_NAME).as_deref(),
                            i.proplist.get_str(p::APPLICATION_ICON_NAME).as_deref(),
                            i.proplist.get_str(p::APPLICATION_PROCESS_BINARY).as_deref(),
                            i.name.as_deref(),
                        );
                        found.borrow_mut().push(App {
                            index: i.index,
                            name,
                            icon,
                            volume: mixer::volume_pct(i.volume.avg().0),
                            muted: i.mute,
                        });
                    }
                    ListResult::End => {
                        let mut st = audio.borrow_mut();
                        let mut apps = found.take();
                        apps.sort_by(|a, b| a.name.cmp(&b.name).then(a.index.cmp(&b.index)));
                        st.mixer.apps = apps;
                        let _ = tx.send(st.clone());
                    }
                    _ => {}
                });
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
                Some(Facility::Sink | Facility::Source | Facility::Server | Facility::SinkInput)
            ) {
                refresh();
            }
        })));
    context.borrow_mut().subscribe(
        InterestMaskSet::SINK
            | InterestMaskSet::SOURCE
            | InterestMaskSet::SERVER
            | InterestMaskSet::SINK_INPUT,
        |_| {},
    );
    loop {
        if mainloop.iterate(true).is_error() || !context.borrow().get_state().is_good() {
            break;
        }
    }
}

/// Whether the card was closed by the press that started this click (autohide
/// closes it on press, then the release would reopen it). `pressed` is None for
/// a keyboard activation.
fn closed_by_press(
    closed: Option<std::time::Instant>,
    pressed: Option<std::time::Instant>,
) -> bool {
    let slack = std::time::Duration::from_millis(50);
    match (closed, pressed) {
        (Some(closed), Some(pressed)) => closed + slack >= pressed,
        _ => false,
    }
}

/// Remembers the last close and the press of the click in progress.
#[derive(Default)]
struct ClickGuard {
    closed: std::cell::Cell<Option<std::time::Instant>>,
    pressed: std::cell::Cell<Option<std::time::Instant>>,
}

impl ClickGuard {
    fn closed(&self, at: std::time::Instant) {
        self.closed.set(Some(at));
    }

    fn pressed(&self, at: std::time::Instant) {
        self.pressed.set(Some(at));
    }

    /// Called on every activation. The press is used up here, so a keyboard
    /// activation (no press of its own) is never judged by an old mouse press.
    fn should_open(&self) -> bool {
        !closed_by_press(self.closed.get(), self.pressed.take())
    }
}

#[cfg(test)]
mod guard_tests {
    use super::ClickGuard;

    #[test]
    fn keyboard_activation_after_a_swallowed_click_opens() {
        let t = std::time::Instant::now();
        let ms = std::time::Duration::from_millis;
        let guard = ClickGuard::default();
        // A mouse press closes the open card: that click is swallowed.
        guard.pressed(t);
        guard.closed(t + ms(5));
        assert!(!guard.should_open());
        // Enter or Space later has no press of its own: it must open.
        assert!(guard.should_open());
    }
}

#[cfg(test)]
mod click_tests {
    use super::closed_by_press;
    use std::time::{Duration, Instant};

    #[test]
    fn closed_by_press_cases() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        let cases = [
            ("press that closed the card", Some(t + ms(5)), Some(t), true),
            ("close just before the press", Some(t), Some(t + ms(20)), true),
            ("card closed long before", Some(t), Some(t + ms(500)), false),
            ("keyboard after a close", Some(t + ms(900)), None, false),
            ("never closed", None, Some(t), false),
        ];
        for (name, closed, pressed, want) in cases {
            assert_eq!(closed_by_press(closed, pressed), want, "{name}");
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
            (
                "low volume",
                base.clone(),
                "<span foreground='#3dd6ff'>\u{f027}</span> 40%",
            ),
            (
                "high volume",
                Audio {
                    volume: 50,
                    ..base.clone()
                },
                "<span foreground='#3dd6ff'>\u{f028}</span> 50%",
            ),
            (
                "mic muted",
                Audio {
                    mic_muted: true,
                    ..base.clone()
                },
                "<span foreground='#3dd6ff'>\u{f027}</span> 40% <span foreground='#ff4fa3'>\u{f131}</span>",
            ),
            (
                "sink muted",
                Audio {
                    muted: true,
                    ..base.clone()
                },
                "<span foreground='#5b5b70'>\u{f6a9}</span> <span foreground='#5b5b70'>muted</span>",
            ),
            (
                "bluetooth",
                Audio {
                    bluetooth: true,
                    ..base.clone()
                },
                "<span foreground='#3dd6ff'>\u{f027}\u{f294}</span> 40%",
            ),
            (
                "headphones port",
                Audio {
                    port: "analog-output-headphones".into(),
                    ..base.clone()
                },
                "<span foreground='#3dd6ff'>\u{f025}</span> 40%",
            ),
        ];
        for (name, a, want) in cases {
            assert_eq!(view(&a), want, "{name}");
        }
    }
}
