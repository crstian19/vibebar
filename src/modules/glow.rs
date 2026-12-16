//! Animated building blocks of the glow look: frame-synced tweens, a capsule
//! meter and a small history graph. Everything animates on GTK's frame clock
//! (`add_tick_callback`), so it stops costing anything once it settles.
use gtk4::DrawingArea;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub const BRAND: (f64, f64, f64) = (0x7a as f64 / 255.0, 0x5c as f64 / 255.0, 1.0);
pub const BRAND2: (f64, f64, f64) = (0x3d as f64 / 255.0, 0xd6 as f64 / 255.0, 1.0);
pub const BRAND3: (f64, f64, f64) = (1.0, 0x4f as f64 / 255.0, 0xa3 as f64 / 255.0);
pub const PRIMARY: (f64, f64, f64) = (0x9b as f64 / 255.0, 0x8e as f64 / 255.0, 1.0);
pub const WARM: (f64, f64, f64) = (1.0, 0x9f as f64 / 255.0, 0x43 as f64 / 255.0);

pub fn ease_out_cubic(t: f64) -> f64 {
    1.0 - (1.0 - t).powi(3)
}

/// Overshoots a little before settling, like a soft spring.
pub fn ease_out_back(t: f64) -> f64 {
    let c1 = 1.70158;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

pub fn mix(a: (f64, f64, f64), b: (f64, f64, f64), t: f64) -> (f64, f64, f64) {
    (
        a.0 + (b.0 - a.0) * t,
        a.1 + (b.1 - a.1) * t,
        a.2 + (b.2 - a.2) * t,
    )
}

/// Colour for a 0..1 heat value: purple -> orange -> pink.
pub fn heat(t: f64) -> (f64, f64, f64) {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        mix(PRIMARY, WARM, t * 2.0)
    } else {
        mix(WARM, BRAND3, (t - 0.5) * 2.0)
    }
}

pub fn hex((r, g, b): (f64, f64, f64)) -> String {
    let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", c(r), c(g), c(b))
}

/// A value that glides to its target on the widget's frame clock.
/// `on_frame` gets the current value on every frame until it arrives.
pub struct Tween {
    value: Cell<f64>,
    from: Cell<f64>,
    to: Cell<f64>,
    start_us: Cell<i64>,
    running: Cell<bool>,
    duration_us: i64,
    ease: fn(f64) -> f64,
}

impl Tween {
    pub fn new(value: f64, duration_ms: i64, ease: fn(f64) -> f64) -> Rc<Self> {
        Rc::new(Self {
            value: Cell::new(value),
            from: Cell::new(value),
            to: Cell::new(value),
            start_us: Cell::new(0),
            running: Cell::new(false),
            duration_us: duration_ms * 1000,
            ease,
        })
    }

    pub fn get(&self) -> f64 {
        self.value.get()
    }

    /// Moves to `v` at once, without animating (first paint).
    pub fn jump(&self, v: f64) {
        self.value.set(v);
        self.from.set(v);
        self.to.set(v);
    }

    /// Value at `t` in 0..1 between `from` and `to`; pure, for tests.
    pub fn at(from: f64, to: f64, t: f64, ease: fn(f64) -> f64) -> f64 {
        from + (to - from) * ease(t.clamp(0.0, 1.0))
    }

    /// Whether moving to `target` needs frames: not when it is already
    /// heading there, nor when it is at rest on it. Callers set the same
    /// target on every update; without this each one would start a frame
    /// loop (and a relayout per frame) for nothing.
    pub fn needs_frames(running: bool, value: f64, to: f64, target: f64) -> bool {
        let goal = if running { to } else { value };
        (target - goal).abs() >= f64::EPSILON
    }

    pub fn set(
        self: &Rc<Self>,
        widget: &impl IsA<gtk4::Widget>,
        target: f64,
        on_frame: impl Fn(f64) + 'static,
    ) {
        if !Tween::needs_frames(self.running.get(), self.value.get(), self.to.get(), target) {
            return;
        }
        self.from.set(self.value.get());
        self.to.set(target);
        self.start_us.set(0);
        if self.running.replace(true) {
            return; // the running tick callback picks up the new target
        }
        let tween = self.clone();
        widget.add_tick_callback(move |_, clock| {
            let now = clock.frame_time();
            if tween.start_us.get() == 0 {
                tween.start_us.set(now);
            }
            let t = (now - tween.start_us.get()) as f64 / tween.duration_us.max(1) as f64;
            let v = Tween::at(tween.from.get(), tween.to.get(), t, tween.ease);
            tween.value.set(v);
            on_frame(v);
            if t >= 1.0 {
                tween.value.set(tween.to.get());
                tween.running.set(false);
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }
}

fn capsule(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64) {
    let r = h / 2.0;
    let w = w.max(h);
    cr.new_sub_path();
    cr.arc(
        x + w - r,
        y + r,
        r,
        -std::f64::consts::FRAC_PI_2,
        std::f64::consts::FRAC_PI_2,
    );
    cr.arc(
        x + r,
        y + r,
        r,
        std::f64::consts::FRAC_PI_2,
        3.0 * std::f64::consts::FRAC_PI_2,
    );
    cr.close_path();
}

/// Capsule meter with a faint back layer (e.g. RAM with cache) and a front
/// layer coloured by heat. Both glide to new values.
#[derive(Clone)]
pub struct Meter {
    pub area: DrawingArea,
    back: Rc<Tween>,
    front: Rc<Tween>,
    color: Rc<Cell<Option<(f64, f64, f64)>>>,
}

impl Meter {
    pub fn new(width: i32) -> Self {
        let area = DrawingArea::builder()
            .content_width(width)
            .content_height(6)
            .valign(gtk4::Align::Center)
            .build();
        area.add_css_class("meter");
        let back = Tween::new(0.0, 420, ease_out_cubic);
        let front = Tween::new(0.0, 420, ease_out_cubic);
        let color: Rc<Cell<Option<(f64, f64, f64)>>> = Rc::new(Cell::new(None));
        let (b, f, c) = (back.clone(), front.clone(), color.clone());
        area.set_draw_func(move |_, cr, w, h| {
            let (w, h) = (w as f64, h as f64);
            let col = c.get().unwrap_or_else(|| heat(f.get() / 100.0));
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.07);
            capsule(cr, 0.0, 0.0, w, h);
            let _ = cr.fill();
            cr.set_source_rgba(col.0, col.1, col.2, 0.28);
            capsule(cr, 0.0, 0.0, w * b.get().clamp(0.0, 100.0) / 100.0, h);
            let _ = cr.fill();
            cr.set_source_rgb(col.0, col.1, col.2);
            capsule(cr, 0.0, 0.0, w * f.get().clamp(0.0, 100.0) / 100.0, h);
            let _ = cr.fill();
        });
        Self {
            area,
            back,
            front,
            color,
        }
    }

    /// Fixed colour instead of heat.
    pub fn set_color(&self, rgb: (f64, f64, f64)) {
        self.color.set(Some(rgb));
    }

    /// Grows again from empty to its current values, as GodGMN's meters do
    /// when their panel opens.
    pub fn replay(&self) {
        let (back, front) = (self.back.to.get(), self.front.to.get());
        self.back.jump(0.0);
        self.front.jump(0.0);
        self.area.queue_draw();
        self.set(back, front);
    }

    /// Takes the value at once, without gliding.
    pub fn jump(&self, front: f64) {
        self.front.jump(front);
        self.area.queue_draw();
    }

    pub fn set(&self, back: f64, front: f64) {
        let a = self.area.clone();
        self.back.set(&self.area, back, move |_| a.queue_draw());
        let a = self.area.clone();
        self.front.set(&self.area, front, move |_| a.queue_draw());
    }
}

/// History graph of the last 30 samples: gradient line and a faint fill.
/// Scales to the recent peak so low load still shows a shape.
#[derive(Clone)]
pub struct Spark {
    pub area: DrawingArea,
    values: Rc<RefCell<Vec<f64>>>,
}

pub const SPARK_LEN: usize = 30;

/// Top of the graph scale for `values`: the recent peak plus headroom, min 25.
pub fn spark_scale(values: &[f64]) -> f64 {
    values
        .iter()
        .cloned()
        .fold(0.0, f64::max)
        .mul_add(1.25, 0.0)
        .max(25.0)
}

impl Spark {
    pub fn new() -> Self {
        let area = DrawingArea::builder()
            .content_width(46)
            .content_height(18)
            .valign(gtk4::Align::Center)
            .build();
        let values: Rc<RefCell<Vec<f64>>> = Rc::new(RefCell::new(Vec::new()));
        let v = values.clone();
        area.set_draw_func(move |_, cr, w, h| {
            let v = v.borrow();
            if v.len() < 2 {
                return;
            }
            let (w, h) = (w as f64, h as f64);
            let max = spark_scale(&v);
            let step = w / (SPARK_LEN - 1) as f64;
            let x0 = w - (v.len() - 1) as f64 * step;
            let y = |val: f64| h - 1.0 - (val.min(max) / max) * (h - 2.0);
            cr.move_to(x0, y(v[0]));
            for (i, val) in v.iter().enumerate().skip(1) {
                cr.line_to(x0 + i as f64 * step, y(*val));
            }
            let line = cairo::LinearGradient::new(0.0, 0.0, w, 0.0);
            line.add_color_stop_rgb(0.0, BRAND2.0, BRAND2.1, BRAND2.2);
            line.add_color_stop_rgb(0.6, BRAND.0, BRAND.1, BRAND.2);
            line.add_color_stop_rgb(1.0, BRAND3.0, BRAND3.1, BRAND3.2);
            let _ = cr.set_source(&line);
            cr.set_line_width(1.4);
            let _ = cr.stroke_preserve();
            cr.line_to(w, h);
            cr.line_to(x0, h);
            cr.close_path();
            let fill = cairo::LinearGradient::new(0.0, 0.0, 0.0, h);
            fill.add_color_stop_rgba(0.0, BRAND.0, BRAND.1, BRAND.2, 0.35);
            fill.add_color_stop_rgba(1.0, BRAND.0, BRAND.1, BRAND.2, 0.0);
            let _ = cr.set_source(&fill);
            let _ = cr.fill();
        });
        Self { area, values }
    }

    pub fn push(&self, value: f64) {
        let mut v = self.values.borrow_mut();
        v.push(value);
        let len = v.len();
        if len > SPARK_LEN {
            v.drain(..len - SPARK_LEN);
        }
        drop(v);
        self.area.queue_draw();
    }
}

/// Steps per second of the rail drift. The display runs at 165 Hz; a CSS
/// animation would redraw the bar on every refresh, while the slow drift looks
/// the same at 20 steps.
pub const RAIL_FPS: u64 = 20;
const RAIL_PERIOD_S: f64 = 16.0;

/// Offset (0..1) of the rail pattern after `step` steps.
pub fn rail_phase(step: u64) -> f64 {
    (step as f64 / (RAIL_FPS as f64 * RAIL_PERIOD_S)).fract()
}

thread_local! {
    static RAIL_OFFSET: Cell<f64> = const { Cell::new(0.0) };
}

/// Where the rail pattern is now (0..1), so a panel's outline can match it.
pub fn rail_offset() -> f64 {
    RAIL_OFFSET.get()
}

/// 2 px rail with the blog's cyan → purple → pink gradient, repeating, that
/// drifts sideways `RAIL_FPS` times per second when `animate` is set.
pub fn rail(animate: bool) -> DrawingArea {
    let area = DrawingArea::builder()
        .content_height(2)
        .hexpand(true)
        .build();
    area.add_css_class("rail");
    let step = Rc::new(Cell::new(0u64));
    let s = step.clone();
    area.set_draw_func(move |_, cr, w, h| {
        let w = w as f64;
        let offset = -rail_phase(s.get()) * w;
        let stops = [BRAND2, BRAND, BRAND3, BRAND2];
        // Two copies of one period side by side, shifted by the phase.
        for copy in 0..2 {
            let x0 = offset + copy as f64 * w;
            let g = cairo::LinearGradient::new(x0, 0.0, x0 + w, 0.0);
            for (i, c) in stops.iter().enumerate() {
                g.add_color_stop_rgba(i as f64 / 3.0, c.0, c.1, c.2, 0.85);
            }
            let _ = cr.set_source(&g);
            cr.rectangle(x0, 0.0, w, h as f64);
            let _ = cr.fill();
        }
    });
    if animate {
        let weak = area.downgrade();
        glib::timeout_add_local(
            std::time::Duration::from_millis(1000 / RAIL_FPS),
            move || {
                let Some(area) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                step.set(step.get().wrapping_add(1));
                RAIL_OFFSET.set(rail_phase(step.get()));
                area.queue_draw();
                glib::ControlFlow::Continue
            },
        );
    }
    area
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tween_needs_frames_only_for_a_real_move() {
        let cases = [
            ("at rest on the target", false, 30.0, 30.0, 30.0, false),
            ("at rest elsewhere", false, 24.0, 24.0, 30.0, true),
            ("already heading there", true, 27.0, 30.0, 30.0, false),
            ("heading somewhere else", true, 27.0, 30.0, 24.0, true),
        ];
        for (name, running, value, to, target, want) in cases {
            assert_eq!(
                Tween::needs_frames(running, value, to, target),
                want,
                "{name}"
            );
        }
    }

    #[test]
    fn easing_endpoints() {
        for ease in [ease_out_cubic as fn(f64) -> f64, ease_out_back] {
            assert!((ease(0.0)).abs() < 1e-9);
            assert!((ease(1.0) - 1.0).abs() < 1e-9);
        }
        assert!(ease_out_back(0.7) > 1.0, "back easing overshoots");
    }

    #[test]
    fn tween_at_clamps_time() {
        assert_eq!(Tween::at(10.0, 20.0, 0.0, ease_out_cubic), 10.0);
        assert_eq!(Tween::at(10.0, 20.0, 1.0, ease_out_cubic), 20.0);
        assert_eq!(Tween::at(10.0, 20.0, 5.0, ease_out_cubic), 20.0);
        assert_eq!(Tween::at(10.0, 20.0, -1.0, ease_out_cubic), 10.0);
    }

    #[test]
    fn heat_endpoints() {
        assert_eq!(hex(heat(0.0)), hex(PRIMARY));
        assert_eq!(hex(heat(0.5)), hex(WARM));
        assert_eq!(hex(heat(1.0)), hex(BRAND3));
        assert_eq!(hex(heat(7.0)), hex(BRAND3), "clamped");
    }

    #[test]
    fn rail_phase_wraps_once_per_period() {
        assert_eq!(rail_phase(0), 0.0);
        let period = RAIL_FPS * RAIL_PERIOD_S as u64;
        assert!((rail_phase(period / 2) - 0.5).abs() < 1e-9);
        assert_eq!(rail_phase(period), 0.0);
    }

    #[test]
    fn spark_scale_has_floor_and_headroom() {
        assert_eq!(spark_scale(&[]), 25.0);
        assert_eq!(spark_scale(&[3.0, 8.0]), 25.0);
        assert_eq!(spark_scale(&[40.0, 80.0]), 100.0);
    }
}
