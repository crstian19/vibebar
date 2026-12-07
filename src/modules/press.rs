//! Press and pointer feedback for the whole bar, from GodGMN's StateLayer:
//! a ripple that grows from the point you pressed, clipped to the button's
//! rounded shape, and the hand cursor over anything clickable.
//!
//! One transparent layer over the bar draws every ripple, and one pair of
//! controllers on the window finds the button under the pointer. That covers
//! buttons created later (tray items, workspaces) without touching each
//! module, and costs nothing at rest: the layer only ticks while a ripple runs.
use gtk4::prelude::*;
use gtk4::{DrawingArea, Overlay};
use std::cell::RefCell;
use std::rc::Rc;

/// Ripple growth, then fade, in ms (Theme.durationEffectsSlow * 1.6, durationEffects).
pub const GROW_MS: f64 = 480.0;
pub const FADE_MS: f64 = 200.0;
/// Peak opacity of the ripple, as in the reference.
pub const PEAK: f64 = 0.10;
/// Corner radius of the bar's buttons (`.btn` in style.css).
const RADIUS: f64 = 7.0;

/// Cubic bezier easing through (x1, y1) and (x2, y2), solved for x by bisection.
pub fn bezier(x1: f64, y1: f64, x2: f64, y2: f64, t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let at = |a: f64, b: f64, s: f64| {
        let u = 1.0 - s;
        3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
    };
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..30 {
        let mid = (lo + hi) / 2.0;
        if at(x1, x2, mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    at(y1, y2, (lo + hi) / 2.0)
}

/// Diameter and opacity of a ripple `ms` after the press, for a button whose
/// longer side is `size`. `None` once it has faded out.
pub fn ripple_at(ms: f64, size: f64) -> Option<(f64, f64)> {
    let full = size * 2.4;
    if ms < GROW_MS {
        // Theme.curveStandard
        Some((full * bezier(0.2, 0.0, 0.0, 1.0, ms / GROW_MS), PEAK))
    } else if ms < GROW_MS + FADE_MS {
        // Theme.curveEffects
        let k = bezier(0.34, 0.8, 0.34, 1.0, (ms - GROW_MS) / FADE_MS);
        Some((full, PEAK * (1.0 - k)))
    } else {
        None
    }
}

struct Ripple {
    /// Button bounds in the layer's coordinates.
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    /// Press point in the same coordinates.
    cx: f64,
    cy: f64,
    start_us: i64,
}

fn rounded(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    let pi = std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -pi / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, pi / 2.0);
    cr.arc(x + r, y + h - r, r, pi / 2.0, pi);
    cr.arc(x + r, y + r, r, pi, 1.5 * pi);
    cr.close_path();
}

/// The clickable button under a point of the window, if any.
fn button_at(window: &gtk4::Window, x: f64, y: f64) -> Option<gtk4::Button> {
    let w = window.pick(x, y, gtk4::PickFlags::DEFAULT)?;
    w.ancestor(gtk4::Button::static_type())
        .and_then(|b| b.downcast::<gtk4::Button>().ok())
        .filter(|b| b.is_sensitive())
}

/// True when the controller's current event happened on the bar's own
/// surface. Popover events bubble up through their parent button into the
/// window, with coordinates that only make sense inside the popover.
fn on_bar(ctrl: &impl IsA<gtk4::EventController>, window: &gtk4::Window) -> bool {
    let event_surface = ctrl.current_event().and_then(|e| e.surface());
    event_surface.is_some() && event_surface == window.surface()
}

/// Wraps the bar's content in an overlay with the ripple layer and wires
/// the window's controllers. Returns the widget to set as the window child.
pub fn install(window: &gtk4::Window, content: &impl IsA<gtk4::Widget>) -> Overlay {
    let overlay = Overlay::new();
    overlay.set_child(Some(content));
    let layer = DrawingArea::new();
    layer.set_can_target(false);
    layer.set_hexpand(true);
    layer.set_vexpand(true);
    // Hidden at rest: even empty, a bar-sized layer would be composited on
    // every rail frame (measured: ~1 point of CPU). Shown only while a ripple runs.
    layer.set_visible(false);
    overlay.add_overlay(&layer);

    let ripples: Rc<RefCell<Vec<Ripple>>> = Rc::new(RefCell::new(Vec::new()));
    {
        let ripples = ripples.clone();
        layer.set_draw_func(move |area, cr, _, _| {
            let Some(clock) = area.frame_clock() else {
                return;
            };
            let now = clock.frame_time();
            for r in ripples.borrow().iter() {
                let ms = (now - r.start_us) as f64 / 1000.0;
                let Some((d, alpha)) = ripple_at(ms, r.w.max(r.h)) else {
                    continue;
                };
                cr.save().ok();
                rounded(cr, r.x, r.y, r.w, r.h, RADIUS);
                cr.clip();
                cr.set_source_rgba(1.0, 1.0, 1.0, alpha);
                cr.arc(r.cx, r.cy, d / 2.0, 0.0, 2.0 * std::f64::consts::PI);
                let _ = cr.fill();
                cr.restore().ok();
            }
        });
    }

    let ticking = Rc::new(std::cell::Cell::new(false));
    let press = gtk4::GestureClick::new();
    press.set_button(gtk4::gdk::BUTTON_PRIMARY);
    // Capture phase and never claimed: it only watches, the button still gets the click.
    press.set_propagation_phase(gtk4::PropagationPhase::Capture);
    {
        let (window, layer, ripples, ticking, base) = (
            window.clone(),
            layer.clone(),
            ripples.clone(),
            ticking.clone(),
            overlay.clone(),
        );
        press.connect_pressed(move |g, _, x, y| {
            if !on_bar(g, &window) {
                return;
            }
            // The click may rebuild what is under the pointer (workspaces):
            // refresh the cursor once the bar has settled.
            {
                let window = window.clone();
                glib::timeout_add_local_once(std::time::Duration::from_millis(350), move || {
                    refresh_cursor(&window, x, y);
                });
            }
            let Some(btn) = button_at(&window, x, y) else {
                return;
            };
            let Some(b) = btn.compute_bounds(&base) else {
                return;
            };
            let Some(p) =
                window.compute_point(&base, &gtk4::graphene::Point::new(x as f32, y as f32))
            else {
                return;
            };
            // The layer fills the overlay at (0, 0), so overlay coordinates are its own;
            // it may be hidden (no clock of its own), the window's clock is the same.
            let Some(clock) = window.frame_clock() else {
                return;
            };
            ripples.borrow_mut().push(Ripple {
                x: b.x() as f64,
                y: b.y() as f64,
                w: b.width() as f64,
                h: b.height() as f64,
                cx: p.x() as f64,
                cy: p.y() as f64,
                start_us: clock.frame_time(),
            });
            if ticking.replace(true) {
                return;
            }
            layer.set_visible(true);
            let (ripples, ticking) = (ripples.clone(), ticking.clone());
            layer.add_tick_callback(move |area, clock| {
                let now = clock.frame_time();
                let limit = ((GROW_MS + FADE_MS) * 1000.0) as i64;
                ripples.borrow_mut().retain(|r| now - r.start_us < limit);
                area.queue_draw();
                if ripples.borrow().is_empty() {
                    // Done: hide the layer and stop ticking until the next press.
                    area.set_visible(false);
                    ticking.set(false);
                    glib::ControlFlow::Break
                } else {
                    glib::ControlFlow::Continue
                }
            });
        });
    }
    window.add_controller(press);

    // Hand cursor over buttons; only touches the cursor when the answer changes.
    let motion = gtk4::EventControllerMotion::new();
    {
        let window = window.clone();
        motion.connect_motion(move |m, x, y| {
            if on_bar(m, &window) {
                refresh_cursor(&window, x, y);
            }
        });
    }
    {
        let window = window.clone();
        motion.connect_leave(move |_| set_hand(&window, false));
    }
    window.add_controller(motion);
    overlay
}

fn set_hand(window: &gtk4::Window, on: bool) {
    // Read back from the window, so there is no state to go stale.
    let is_on = window.cursor().and_then(|c| c.name()).as_deref() == Some("pointer");
    if is_on != on {
        window.set_cursor_from_name(on.then_some("pointer"));
    }
}

fn refresh_cursor(window: &gtk4::Window, x: f64, y: f64) {
    set_hand(window, button_at(window, x, y).is_some());
}

/// Keeps `panel-open` on a popover's parent while it is shown: the block
/// whose panel is open earns the accent surface (GodGMN's Cluster `active`).
/// Weak refs only: the parent owns the popover, a strong one would be a cycle.
pub fn mark_open(popover: &gtk4::Popover) {
    let Some(parent) = popover.parent() else {
        return;
    };
    let weak = parent.downgrade();
    popover.connect_show(move |_| {
        if let Some(p) = weak.upgrade() {
            p.add_css_class("panel-open");
        }
    });
    let weak = parent.downgrade();
    popover.connect_hide(move |_| {
        if let Some(p) = weak.upgrade() {
            p.remove_css_class("panel-open");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bezier_ends_and_monotonic() {
        for (x1, y1, x2, y2) in [(0.2, 0.0, 0.0, 1.0), (0.34, 0.8, 0.34, 1.0)] {
            assert!(bezier(x1, y1, x2, y2, 0.0).abs() < 1e-6);
            assert!((bezier(x1, y1, x2, y2, 1.0) - 1.0).abs() < 1e-6);
            let mut last = 0.0;
            for i in 1..=100 {
                let v = bezier(x1, y1, x2, y2, i as f64 / 100.0);
                assert!(v + 1e-9 >= last, "monotonic at {i}");
                last = v;
            }
        }
    }

    #[test]
    fn ripple_grows_then_fades_then_ends() {
        let size = 40.0;
        let (d0, a0) = ripple_at(0.0, size).unwrap();
        assert!(d0.abs() < 1e-9 && a0 == PEAK, "{d0} {a0}");
        let (d_mid, _) = ripple_at(GROW_MS / 2.0, size).unwrap();
        assert!(d_mid > size, "standard curve is fast early: {d_mid}");
        let (d_end, a_end) = ripple_at(GROW_MS, size).unwrap();
        assert!((d_end - size * 2.4).abs() < 1e-6);
        assert!((a_end - PEAK).abs() < 1e-6, "{a_end}");
        let (_, a_fade) = ripple_at(GROW_MS + FADE_MS * 0.5, size).unwrap();
        assert!(a_fade < PEAK && a_fade > 0.0);
        assert!(ripple_at(GROW_MS + FADE_MS, size).is_none());
    }
}
