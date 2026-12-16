mod hyprland;
mod niri;
mod sway;

use crate::modules::glow::{self, Tween};
use gtk4::prelude::*;
use gtk4::{Box, Button, Orientation};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
enum WorkspaceTarget {
    HyprlandId(i64),
    NiriId(u64),
    SwayName(String),
    /// Scroll: +1 next, -1 previous workspace on this monitor (Hyprland only).
    Relative(i32),
}

#[derive(Clone)]
struct WorkspaceButtonData {
    target: WorkspaceTarget,
    name: String,
    focused: bool,
    urgent: bool,
    occupied: bool,
    sort_key: i64,
}

/// Width of a workspace button; the focused one widens (GodGMN's 24 -> 30).
const NARROW: i32 = 24;
const WIDE: i32 = 30;
/// Inset of the indicator inside the focused button, on each side.
const INDICATOR_INSET: i32 = 2;
const INDICATOR_W: f64 = (WIDE - 2 * INDICATOR_INSET) as f64;
/// How long a button takes to widen or narrow.
const WIDEN_MS: i64 = 200;
/// The indicator's two edges travel at different speeds, so it stretches
/// towards the new workspace and then catches up with itself.
const LEAD_MS: i64 = 240;
const TRAIL_MS: i64 = 460;

/// Left edge of the indicator once the workspace at `index` is focused:
/// every button before it is narrow.
pub fn indicator_x(index: usize) -> f64 {
    (INDICATOR_INSET + index as i32 * NARROW) as f64
}

/// Left edge and width of the indicator from the positions of its fast
/// (`lead`) and slow (`trail`) edge. Moving right, the lead is the right
/// edge; moving left, it is the left one.
pub fn liquid_span(lead: f64, trail: f64) -> (f64, f64) {
    let left = lead.min(trail);
    let right = lead.max(trail) + INDICATOR_W;
    (left, right - left)
}

/// One button, kept across updates so its width and colour can animate.
struct Slot {
    key: i64,
    btn: Button,
    width: Rc<Tween>,
    target: Rc<RefCell<WorkspaceTarget>>,
}

/// Connector of the output that has the focus. Hyprland only.
pub fn focused_output() -> Option<String> {
    hyprland::focused_output()
}

/// Whether a window covers the whole focused output. Hyprland only.
pub fn is_fullscreen() -> bool {
    hyprland::is_fullscreen()
}

/// `monitor` is the GDK connector of this bar (e.g. `DP-2`); on Hyprland only its
/// workspaces are shown, plus the `persistent` ids even when they are empty.
pub fn init(container: &gtk4::Box, monitor: Option<String>, persistent: &'static [i64]) {
    // Pill = overlay: the buttons, with a gradient indicator under the
    // focused one that stretches across when the focus moves.
    let pill = gtk4::Overlay::new();
    pill.add_css_class("workspaces-box");
    pill.set_valign(gtk4::Align::Center);
    container.append(&pill);
    let indicator = Box::new(Orientation::Horizontal, 0);
    indicator.add_css_class("ws-indicator");
    indicator.set_halign(gtk4::Align::Start);
    indicator.set_size_request(INDICATOR_W as i32, -1);
    indicator.set_can_target(false);
    let workspaces_box = Box::new(Orientation::Horizontal, 0);
    // Indicator first (behind), buttons on top.
    pill.set_child(Some(&indicator));
    pill.add_overlay(&workspaces_box);
    pill.set_measure_overlay(&workspaces_box, true);
    let lead = Tween::new(-1.0, LEAD_MS, glow::ease_out_cubic);
    let trail = Tween::new(-1.0, TRAIL_MS, glow::ease_out_back);
    let place = {
        let (ind, lead, trail) = (indicator.clone(), lead.clone(), trail.clone());
        move || {
            let (left, width) = liquid_span(lead.get(), trail.get());
            ind.set_margin_start(left.round().max(0.0) as i32);
            ind.set_size_request(width.round() as i32, -1);
        }
    };
    let place = Rc::new(place);

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<WorkspaceButtonData>>();
    let (tx_ws, rx_ws) = tokio::sync::mpsc::unbounded_channel::<WorkspaceTarget>();

    // Waybar `disable-scroll: false`: scrolling over the workspaces switches them.
    let scroll = gtk4::EventControllerScroll::new(
        gtk4::EventControllerScrollFlags::VERTICAL | gtk4::EventControllerScrollFlags::DISCRETE,
    );
    let tx_scroll = tx_ws.clone();
    scroll.connect_scroll(move |_, _, dy| {
        let _ = tx_scroll.send(WorkspaceTarget::Relative(if dy > 0.0 { 1 } else { -1 }));
        glib::Propagation::Stop
    });
    workspaces_box.add_controller(scroll);

    let wbox = workspaces_box.clone();
    let slots: RefCell<Vec<Slot>> = RefCell::new(Vec::new());
    gtk4::glib::MainContext::default().spawn_local(async move {
        while let Some(ws_data) = rx.recv().await {
            let active = update_workspaces(&wbox, &slots, ws_data, &tx_ws);
            match active {
                Some(index) => {
                    indicator.set_visible(true);
                    let target = indicator_x(index);
                    if lead.get() < 0.0 {
                        // First paint: place it, do not slide in from the edge.
                        lead.jump(target);
                        trail.jump(target);
                        place();
                        continue;
                    }
                    let p = place.clone();
                    lead.set(&indicator, target, move |_| p());
                    let p = place.clone();
                    trail.set(&indicator, target, move |_| p());
                }
                None => indicator.set_visible(false),
            }
        }
    });

    std::thread::spawn(move || match niri::connect_socket() {
        Ok(socket) => niri::run(socket, rx_ws, tx),
        Err(_) if hyprland::is_available() => hyprland::run(monitor, persistent, rx_ws, tx),
        Err(_) => sway::run(rx_ws, tx),
    });
}

fn set_class(btn: &Button, class: &str, on: bool) {
    if on {
        btn.add_css_class(class);
    } else {
        btn.remove_css_class(class);
    }
}

/// Updates the buttons in place (new ones are added, gone ones removed) and
/// returns the index of the focused workspace.
fn update_workspaces(
    container: &Box,
    slots: &RefCell<Vec<Slot>>,
    mut ws_data: Vec<WorkspaceButtonData>,
    tx: &tokio::sync::mpsc::UnboundedSender<WorkspaceTarget>,
) -> Option<usize> {
    ws_data.sort_by_key(|ws| ws.sort_key);
    let active = ws_data.iter().position(|ws| ws.focused);

    let old_slots = slots.take();
    let old_keys: Vec<i64> = old_slots.iter().map(|s| s.key).collect();
    let new_keys: Vec<i64> = ws_data.iter().map(|ws| ws.sort_key).collect();
    let reuse = match_slots(&old_keys, &new_keys);
    let mut old: Vec<Option<Slot>> = old_slots.into_iter().map(Some).collect();
    let mut next = Vec::with_capacity(ws_data.len());
    for (ws, from) in ws_data.into_iter().zip(reuse) {
        let width = if ws.focused { WIDE } else { NARROW } as f64;
        let slot = match from.and_then(|i| old[i].take()) {
            Some(slot) => {
                let b = slot.btn.clone();
                slot.width.set(&slot.btn, width, move |v| {
                    b.set_size_request(v.round() as i32, -1)
                });
                slot
            }
            None => new_slot(ws.sort_key, width, tx),
        };
        if slot.btn.label().as_deref() != Some(ws.name.as_str()) {
            slot.btn.set_label(&ws.name);
        }
        *slot.target.borrow_mut() = ws.target;
        set_class(&slot.btn, "occupied", ws.occupied);
        set_class(&slot.btn, "focused", ws.focused);
        set_class(&slot.btn, "urgent", ws.urgent);
        next.push(slot);
    }
    for gone in old.into_iter().flatten() {
        container.remove(&gone.btn);
    }
    let mut prev: Option<&Button> = None;
    for slot in &next {
        if slot.btn.parent().is_none() {
            container.append(&slot.btn);
        }
        container.reorder_child_after(&slot.btn, prev);
        prev = Some(&slot.btn);
    }
    slots.replace(next);
    active
}

/// For each new workspace key, the index of the old button to reuse, if any.
/// Each old button is reused at most once (a duplicate key gets a new one).
fn match_slots(old: &[i64], new: &[i64]) -> Vec<Option<usize>> {
    let mut taken = vec![false; old.len()];
    new.iter()
        .map(|key| {
            let i = (0..old.len()).find(|&i| !taken[i] && old[i] == *key)?;
            taken[i] = true;
            Some(i)
        })
        .collect()
}

fn new_slot(
    key: i64,
    width: f64,
    tx: &tokio::sync::mpsc::UnboundedSender<WorkspaceTarget>,
) -> Slot {
    let btn = Button::new();
    btn.add_css_class("workspace-btn");
    btn.set_size_request(width as i32, -1);
    let target = Rc::new(RefCell::new(WorkspaceTarget::Relative(0)));
    {
        let (tx, target) = (tx.clone(), target.clone());
        btn.connect_clicked(move |_| {
            let _ = tx.send(target.borrow().clone());
        });
    }
    Slot {
        key,
        btn,
        width: Tween::new(width, WIDEN_MS, glow::ease_out_cubic),
        target,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indicator_moves_in_narrow_cells() {
        assert_eq!(indicator_x(0), 2.0);
        assert_eq!(indicator_x(3), 74.0);
    }

    #[test]
    fn match_slots_reuses_buttons_by_key() {
        let cases: [(&str, &[i64], &[i64], Vec<Option<usize>>); 5] = [
            (
                "same set",
                &[1, 2, 3],
                &[1, 2, 3],
                vec![Some(0), Some(1), Some(2)],
            ),
            ("one closed", &[1, 2, 3], &[1, 3], vec![Some(0), Some(2)]),
            (
                "one opened",
                &[1, 3],
                &[1, 2, 3],
                vec![Some(0), None, Some(1)],
            ),
            ("first paint", &[], &[1, 2], vec![None, None]),
            ("duplicate key", &[4], &[4, 4], vec![Some(0), None]),
        ];
        for (name, old, new, want) in cases {
            assert_eq!(match_slots(old, new), want, "{name}");
        }
    }

    #[test]
    fn liquid_span_stretches_between_edges_and_rests_at_full_width() {
        // At rest both edges agree: the indicator fills the wide button.
        assert_eq!(liquid_span(50.0, 50.0), (50.0, INDICATOR_W));
        // Moving right: the lead is ahead, the indicator spans both.
        assert_eq!(liquid_span(74.0, 26.0), (26.0, 48.0 + INDICATOR_W));
        // Moving left: the lead is behind, same span from the other side.
        assert_eq!(liquid_span(26.0, 74.0), (26.0, 48.0 + INDICATOR_W));
    }
}
