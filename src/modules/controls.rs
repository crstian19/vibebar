//! Actions other programs can ask of the bar, for the compositor's key binds:
//! `gapplication action me.crstian.vibebar volume-up`.
use crate::modules::brightness::Brightness;
use crate::modules::connections::Connections;
use crate::modules::launcher::Launcher;
use crate::modules::notifications::View;
use crate::modules::osd::{Kind, Osd};
use crate::modules::power_menu::PowerMenu;
use crate::modules::{workspaces, wpctl};
use gtk4::gio;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// What the actions reach on one output.
pub struct Output {
    pub name: Option<String>,
    pub osd: Rc<Osd>,
    pub power: PowerMenu,
    pub launcher: Rc<Launcher>,
    pub connections: Rc<Connections>,
    pub notifications: Option<Rc<View>>,
}

#[derive(Default)]
pub struct Controls {
    outputs: RefCell<Vec<Output>>,
}

impl Controls {
    pub fn add(&self, output: Output) {
        self.outputs.borrow_mut().push(output);
    }

    pub fn remove(&self, name: Option<&str>) {
        self.outputs
            .borrow_mut()
            .retain(|o| o.name.as_deref() != name);
    }

    /// Runs `f` on the focused output, or on the first one if unknown.
    fn on_focused(&self, f: impl Fn(&Output)) {
        let outputs = self.outputs.borrow();
        let focused = (outputs.len() > 1)
            .then(workspaces::focused_output)
            .flatten();
        let found = outputs
            .iter()
            .find(|o| focused.is_some() && o.name == focused)
            .or_else(|| outputs.first());
        if let Some(output) = found {
            f(output);
        }
    }

    pub fn install(self: &Rc<Self>, app: &gtk4::Application, brightness: Option<&Brightness>) {
        let add = |name: &str, run: Box<dyn Fn(&Controls)>| {
            let action = gio::SimpleAction::new(name, None);
            let controls = self.clone();
            action.connect_activate(move |_, _| run(&controls));
            app.add_action(&action);
        };
        const SINK: &str = "@DEFAULT_AUDIO_SINK@";
        add(
            "volume-up",
            Box::new(|c| {
                wpctl::run(["set-volume", "-l", "1.0", SINK, "5%+"]);
                c.on_focused(|o| o.osd.show(Kind::Volume));
            }),
        );
        add(
            "volume-down",
            Box::new(|c| {
                wpctl::run(["set-volume", SINK, "5%-"]);
                c.on_focused(|o| o.osd.show(Kind::Volume));
            }),
        );
        add(
            "volume-mute",
            Box::new(|c| {
                wpctl::run(["set-mute", SINK, "toggle"]);
                c.on_focused(|o| o.osd.show(Kind::Volume));
            }),
        );
        add(
            "mic-mute",
            Box::new(|c| {
                wpctl::run(["set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"]);
                c.on_focused(|o| o.osd.show(Kind::Microphone));
            }),
        );
        for (name, notches) in [("brightness-up", 1), ("brightness-down", -1)] {
            let Some(brightness) = brightness.cloned() else {
                continue;
            };
            add(
                name,
                Box::new(move |c| {
                    brightness.nudge(notches);
                    c.on_focused(|o| o.osd.show(Kind::Brightness));
                }),
            );
        }
        add(
            "launcher",
            Box::new(|c| c.on_focused(|o| o.launcher.toggle())),
        );
        add(
            "connections",
            Box::new(|c| c.on_focused(|o| o.connections.toggle())),
        );
        add(
            "notifications",
            Box::new(|c| {
                c.on_focused(|o| {
                    if let Some(view) = &o.notifications {
                        view.toggle();
                    }
                });
            }),
        );
        add(
            "power-menu",
            Box::new(|c| c.on_focused(|o| o.power.toggle())),
        );
    }
}
