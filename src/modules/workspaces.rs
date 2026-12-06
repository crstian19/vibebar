mod hyprland;
mod niri;
mod sway;

use gtk4::prelude::*;
use gtk4::{Box, Button, Orientation};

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

/// Width of one workspace button; the indicator moves in steps of it.
const CELL: i32 = 30;
/// Left offset of the indicator inside its pill (pill padding + inset).
const INDICATOR_INSET: i32 = 2;

/// Horizontal position of the indicator for the workspace at `index`.
pub fn indicator_x(index: usize) -> f64 {
    (INDICATOR_INSET + index as i32 * CELL) as f64
}

/// `monitor` is the GDK connector of this bar (e.g. `DP-2`); on Hyprland only its
/// workspaces are shown, plus the `persistent` ids even when they are empty.
pub fn init(container: &gtk4::Box, monitor: Option<String>, persistent: &'static [i64]) {
    // Pill = overlay: the buttons, with a gradient indicator sliding under
    // the active one (spring-like easing on the frame clock).
    let pill = gtk4::Overlay::new();
    pill.add_css_class("workspaces-box");
    pill.set_valign(gtk4::Align::Center);
    container.append(&pill);
    let indicator = Box::new(Orientation::Horizontal, 0);
    indicator.add_css_class("ws-indicator");
    indicator.set_halign(gtk4::Align::Start);
    indicator.set_size_request(CELL - 4, -1);
    indicator.set_can_target(false);
    let workspaces_box = Box::new(Orientation::Horizontal, 0);
    // Indicator first (behind), buttons on top.
    pill.set_child(Some(&indicator));
    pill.add_overlay(&workspaces_box);
    pill.set_measure_overlay(&workspaces_box, true);
    let slide = crate::modules::glow::Tween::new(-1.0, 420, crate::modules::glow::ease_out_back);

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
    gtk4::glib::MainContext::default().spawn_local(async move {
        while let Some(ws_data) = rx.recv().await {
            let active = update_workspaces(&wbox, ws_data, tx_ws.clone());
            match active {
                Some(index) => {
                    indicator.set_visible(true);
                    let target = indicator_x(index);
                    if slide.get() < 0.0 {
                        // First paint: place it, do not slide in from the edge.
                        slide.jump(target);
                        indicator.set_margin_start(target as i32);
                        continue;
                    }
                    let ind = indicator.clone();
                    slide.set(&indicator, target, move |v| {
                        ind.set_margin_start(v.round().max(0.0) as i32)
                    });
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

/// Rebuilds the buttons and returns the index of the focused workspace.
fn update_workspaces(
    container: &Box,
    mut ws_data: Vec<WorkspaceButtonData>,
    tx: tokio::sync::mpsc::UnboundedSender<WorkspaceTarget>,
) -> Option<usize> {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }

    ws_data.sort_by_key(|ws| ws.sort_key);
    let active = ws_data.iter().position(|ws| ws.focused);

    for ws in ws_data {
        let btn = Button::builder().label(&ws.name).build();
        btn.set_size_request(CELL, -1);

        btn.add_css_class("workspace-btn");
        if ws.occupied {
            btn.add_css_class("occupied");
        }
        if ws.focused {
            btn.add_css_class("focused");
        }
        if ws.urgent {
            btn.add_css_class("urgent");
        }

        let tx_clone = tx.clone();
        let target = ws.target.clone();
        btn.connect_clicked(move |_| {
            let _ = tx_clone.send(target.clone());
        });

        container.append(&btn);
    }
    active
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indicator_moves_in_cells() {
        assert_eq!(indicator_x(0), 2.0);
        assert_eq!(indicator_x(3), 92.0);
    }
}
