//! Power button and its panel: lock, suspend, log out, restart, shut down.
//! The ones that close everything ask for a second press.
use crate::modules::surface::{Open, Page, Surface};
use crate::modules::ui;
use gtk4::prelude::*;
use gtk4::{Label, Orientation};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

/// How long a first press stays armed.
const ARMED: Duration = Duration::from_secs(3);
/// The panel goes away before the action runs.
const LEAVE: Duration = Duration::from_millis(350);

struct Action {
    icon: &'static str,
    name: &'static str,
    command: &'static str,
    confirm: bool,
}

const ACTIONS: [Action; 5] = [
    Action {
        icon: "\u{f023}",
        name: "Lock",
        command: "if command -v hyprlock >/dev/null; then pidof hyprlock || exec hyprlock; \
                  else exec swaylock --screenshots --clock --indicator --effect-blur 7x5; fi",
        confirm: false,
    },
    Action {
        icon: "\u{f186}",
        name: "Suspend",
        command: "systemctl suspend",
        confirm: false,
    },
    Action {
        icon: "\u{f2f5}",
        name: "Log out",
        command: "hyprctl dispatch 'hl.dsp.exit()'",
        confirm: true,
    },
    Action {
        icon: "\u{f2f9}",
        name: "Restart",
        command: "systemctl reboot",
        confirm: true,
    },
    Action {
        icon: "\u{f011}",
        name: "Shut down",
        command: "systemctl poweroff",
        confirm: true,
    },
];

/// Whether this press runs the action, and whether it stays armed.
fn press(confirm: bool, armed: bool) -> (bool, bool) {
    let run = !confirm || armed;
    (run, !run)
}

pub struct PowerMenu {
    surface: Rc<Surface>,
    button: gtk4::Button,
    page: Page,
    first: gtk4::Button,
    generation: Rc<Cell<u64>>,
}

impl PowerMenu {
    pub fn new(container: &gtk4::Box, surface: &Rc<Surface>) -> Self {
        let (button, _) = ui::markup_button("<span foreground='#ff4fa3'>\u{f011}</span>");
        button.set_widget_name("power");
        container.append(&button);

        let row = gtk4::Box::new(Orientation::Horizontal, 8);
        row.set_homogeneous(true);
        let mut first = None;
        // One armed button at a time; a new generation disarms the rest.
        let generation = Rc::new(Cell::new(0u64));
        for action in &ACTIONS {
            let b = action_button(action, surface, &generation);
            row.append(&b);
            first.get_or_insert(b);
        }
        let disarm = generation.clone();
        let page = surface.attach(&button, &row, Open::Click, move || {
            disarm.set(disarm.get() + 1);
        });
        Self {
            surface: surface.clone(),
            button,
            page,
            first: first.expect("there is at least one action"),
            generation,
        }
    }

    /// From a key: opens with the keyboard on it, or closes.
    pub fn toggle(&self) {
        self.generation.set(self.generation.get() + 1);
        self.surface
            .toggle_with_keyboard(&self.page, self.button.upcast_ref(), &self.first);
    }
}

fn action_button(
    action: &'static Action,
    surface: &Rc<Surface>,
    generation: &Rc<Cell<u64>>,
) -> gtk4::Button {
    let content = gtk4::Box::new(Orientation::Vertical, 8);
    let icon = Label::new(Some(action.icon));
    icon.add_css_class("power-icon");
    let name = Label::new(Some(action.name));
    name.set_width_chars(9);
    name.add_css_class("segment-name");
    content.append(&icon);
    content.append(&name);
    let button = gtk4::Button::builder().child(&content).build();
    button.add_css_class("segment");
    button.add_css_class("power-action");

    // Generation this button was armed in.
    let armed_in = Rc::new(Cell::new(None::<u64>));
    let (surface, generation) = (Rc::downgrade(surface), generation.clone());
    button.connect_clicked(move |button| {
        let armed = armed_in.get() == Some(generation.get());
        let (run, arm) = press(action.confirm, armed);
        generation.set(generation.get() + 1);
        armed_in.set(arm.then(|| generation.get()));
        if run {
            if let Some(surface) = surface.upgrade() {
                surface.dismiss();
            }
            glib::timeout_add_local_once(LEAVE, || ui::spawn_sh(action.command));
            return;
        }
        name.set_text("Sure?");
        button.add_css_class("armed");
        let mine = generation.get();
        let (armed_in, generation) = (armed_in.clone(), generation.clone());
        let (name, button) = (name.clone(), button.downgrade());
        let since = std::time::Instant::now();
        glib::timeout_add_local(Duration::from_millis(100), move || {
            if generation.get() == mine && since.elapsed() < ARMED {
                return glib::ControlFlow::Continue;
            }
            if armed_in.get() == Some(mine) {
                armed_in.set(None);
            }
            // Pressed again and armed anew: the newer timer owns the text.
            if armed_in.get().is_none() {
                name.set_text(action.name);
                if let Some(button) = button.upgrade() {
                    button.remove_css_class("armed");
                }
            }
            glib::ControlFlow::Break
        });
    });
    button
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_closes_everything_needs_two_presses() {
        assert_eq!(press(false, false), (true, false), "lock runs at once");
        assert_eq!(press(true, false), (false, true), "first press arms");
        assert_eq!(press(true, true), (true, false), "second press runs");
        for a in &ACTIONS {
            let ends_session = ["reboot", "poweroff", "exit"]
                .iter()
                .any(|w| a.command.contains(w));
            assert_eq!(a.confirm, ends_session, "{}", a.name);
        }
    }
}
