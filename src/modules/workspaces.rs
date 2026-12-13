mod hyprland;
mod niri;
mod sway;

use super::ui;
use gtk4::prelude::*;
use gtk4::{Box, Button, Orientation};
use std::collections::HashMap;
use tokio::sync::{mpsc, watch};

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum WorkspaceTarget {
    HyprlandId(i64),
    NiriId(u64),
    SwayName(String),
}

#[derive(Debug, PartialEq)]
struct Workspace {
    target: WorkspaceTarget,
    icon: &'static str,
    focused: bool,
}

type State = watch::Sender<Vec<Workspace>>;
type Commands = mpsc::UnboundedReceiver<WorkspaceTarget>;

pub struct Workspaces {
    state: watch::Receiver<Vec<Workspace>>,
    commands: mpsc::UnboundedSender<WorkspaceTarget>,
}

pub fn start() -> Workspaces {
    let (tx, state) = watch::channel(Vec::new());
    let (commands, rx) = mpsc::unbounded_channel();
    crate::runtime::handle().spawn(async move {
        if let Some(socket) = niri::connect_socket().await {
            if let Err(e) = niri::run(socket, rx, tx).await {
                eprintln!("[workspaces] niri IPC: {e}");
            }
        } else if hyprland::is_available() {
            hyprland::run(rx, tx).await;
        } else if let Err(e) = sway::run(rx, tx).await {
            eprintln!("[workspaces] sway IPC: {e}");
        }
    });
    Workspaces { state, commands }
}

pub fn init(container: &Box, workspaces: &Workspaces) {
    let row = Box::new(Orientation::Horizontal, 0);
    row.add_css_class("workspaces-box");
    container.append(&row);

    let commands = workspaces.commands.clone();
    let mut buttons = HashMap::<WorkspaceTarget, Button>::new();
    ui::bind(&row, &workspaces.state, move |row, items| {
        buttons.retain(|target, button| {
            if items.iter().any(|ws| ws.target == *target) {
                return true;
            }
            row.remove(button);
            false
        });
        let mut previous: Option<gtk4::Widget> = None;
        for ws in items {
            let button = buttons.entry(ws.target.clone()).or_insert_with(|| {
                let button = ui::button(ws.icon);
                button.add_css_class("workspace-btn");
                let target = ws.target.clone();
                let commands = commands.clone();
                button.connect_clicked(move |_| {
                    let _ = commands.send(target.clone());
                });
                row.insert_child_after(&button, previous.as_ref());
                button
            });
            if button.prev_sibling() != previous {
                row.reorder_child_after(button, previous.as_ref());
            }
            if button.label().as_deref() != Some(ws.icon) {
                button.set_label(ws.icon);
            }
            if button.has_css_class("focused") != ws.focused {
                if ws.focused {
                    button.add_css_class("focused");
                } else {
                    button.remove_css_class("focused");
                }
            }
            previous = Some(button.clone().upcast());
        }
    });
}

// A known focus target only changes the old and new highlights.
fn focus(state: &State, target: &WorkspaceTarget, focused: bool) -> bool {
    let mut known = false;
    state.send_if_modified(|items| {
        known = items.iter().any(|ws| ws.target == *target);
        if !known {
            return false;
        }
        let mut changed = false;
        for ws in items {
            if focused || ws.target == *target {
                let next = focused && ws.target == *target;
                changed |= ws.focused != next;
                ws.focused = next;
            }
        }
        changed
    });
    known
}

fn icon(name: &str) -> &'static str {
    match name {
        "1" => "",
        "2" => "",
        "3" => "",
        "4" => "",
        "5" => "",
        "6" => "",
        "7" => "",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn focus_retains_membership_and_skips_identical_events() {
        let (tx, mut rx) = watch::channel(vec![
            Workspace {
                target: WorkspaceTarget::NiriId(9),
                icon: icon("1"),
                focused: true,
            },
            Workspace {
                target: WorkspaceTarget::NiriId(5),
                icon: icon("2"),
                focused: false,
            },
        ]);
        assert!(!focus(&tx, &WorkspaceTarget::NiriId(4), true));
        assert!(focus(&tx, &WorkspaceTarget::NiriId(5), false));
        assert!(!rx.has_changed().unwrap());
        assert!(focus(&tx, &WorkspaceTarget::NiriId(5), true));
        assert_eq!(
            rx.borrow_and_update()
                .iter()
                .map(|w| w.focused)
                .collect::<Vec<_>>(),
            [false, true]
        );
        assert!(focus(&tx, &WorkspaceTarget::NiriId(5), true));
        assert!(!rx.has_changed().unwrap());
    }
}
