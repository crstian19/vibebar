//! One panel per output that grows out of the bar's top edge and changes shape
//! as the pointer moves from one module to the next.
//!
//! The panel lives on its own layer surface just above the bar. The surface is
//! mapped only while a panel is open, and its frame callback runs only while a
//! spring moves: a closed or settled panel costs nothing. The surface keeps one
//! size, so an animation never reconfigures it or lays its content out again.
use crate::modules::glow::{self, BRAND, BRAND2, BRAND3};
use crate::modules::workspaces;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{gdk, graphene, gsk};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Corner radius of the panel and of the curves that join it to the bar.
const RADIUS: f64 = 18.0;
const FLARE: f64 = 16.0;
/// Outline width. The bar's rail is 2 px, the outline continues it.
const LINE: f64 = 1.5;
const RAIL: f64 = 2.0;
/// Tallest panel; taller content is cut.
const MAX_HEIGHT: i32 = 620;
/// Closest the panel's body gets to the sides of the output.
const SIDE: f64 = FLARE + 4.0;
/// Pointer rest on a module before its panel opens, so crossing the bar does
/// not open anything.
const DWELL: Duration = Duration::from_millis(110);
const SLOW_DWELL: Duration = Duration::from_millis(350);
/// Time to travel from the module to the panel before it closes.
const GRACE: Duration = Duration::from_millis(260);
const FADE_S: f64 = 0.20;

/// Damped spring. Keeps its velocity when the target changes, so an
/// interrupted movement bends instead of restarting.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Spring {
    pub value: f64,
    velocity: f64,
    pub target: f64,
}

impl Spring {
    fn at(value: f64) -> Self {
        Self {
            value,
            velocity: 0.0,
            target: value,
        }
    }

    /// Advances `dt` seconds. `omega` is the speed (rad/s); `zeta` the damping:
    /// 1 arrives without overshoot, less bounces.
    fn step(&mut self, dt: f64, omega: f64, zeta: f64) {
        const SUB: f64 = 1.0 / 480.0;
        let mut left = dt.clamp(0.0, 0.05);
        while left > 0.0 {
            let h = left.min(SUB);
            let force =
                omega * omega * (self.target - self.value) - 2.0 * zeta * omega * self.velocity;
            self.velocity += force * h;
            self.value += self.velocity * h;
            left -= h;
        }
    }

    fn settled(&self) -> bool {
        (self.target - self.value).abs() < 0.2 && self.velocity.abs() < 4.0
    }

    fn finish(&mut self) {
        *self = Self::at(self.target);
    }
}

/// Left edge of a panel `width` wide centred on `anchor`, kept on the output.
fn place(anchor: f64, width: f64, output: f64) -> f64 {
    let max = (output - SIDE - width).max(SIDE);
    (anchor - width / 2.0).clamp(SIDE, max)
}

/// Opacity of the old and the new content at `t` (0..1) of a change. One after
/// the other, never both: a frame draws a single content.
fn crossfade(t: f64, replaces: bool) -> (f64, f64) {
    const OUT: f64 = 0.35;
    let t = t.clamp(0.0, 1.0);
    if !replaces {
        (0.0, t)
    } else if t < OUT {
        (1.0 - t / OUT, 0.0)
    } else {
        (0.0, (t - OUT) / (1.0 - OUT))
    }
}

fn rgba((r, g, b): (f64, f64, f64)) -> gdk::RGBA {
    gdk::RGBA::new(r as f32, g as f32, b as f32, 1.0)
}

/// Colour of the bar's rail at `x` (fraction of the output, any value).
fn rail_color(x: f64) -> (f64, f64, f64) {
    let stops = [BRAND2, BRAND, BRAND3, BRAND2];
    let p = x.rem_euclid(1.0) * 3.0;
    let i = (p as usize).min(2);
    glow::mix(stops[i], stops[i + 1], p - i as f64)
}

mod imp {
    use super::*;

    pub struct Page {
        pub content: gtk4::Widget,
        pub anchor: gtk4::Widget,
        /// Where it was last laid out.
        pub rect: Cell<(f64, f64, f64, f64)>,
    }

    #[derive(Default)]
    pub struct PanelView {
        pub page: RefCell<Option<Page>>,
        pub old: RefCell<Option<Page>>,
        pub x: Cell<Spring>,
        pub w: Cell<Spring>,
        pub h: Cell<Spring>,
        /// Progress of the content change, 0..1.
        pub fade: Cell<f64>,
        pub ticking: Cell<bool>,
        pub last_us: Cell<i64>,
        pub closing: Cell<bool>,
        pub fresh: Cell<bool>,
        pub on_closed: RefCell<Option<Box<dyn Fn()>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PanelView {
        const NAME: &'static str = "VibebarPanelView";
        type Type = super::PanelView;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for PanelView {
        fn dispose(&self) {
            self.page.take();
            self.old.take();
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for PanelView {
        fn measure(&self, orientation: gtk4::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            // The surface has a fixed size; content is measured when allocated.
            let size = match orientation {
                gtk4::Orientation::Vertical => MAX_HEIGHT,
                _ => 1,
            };
            (size, size, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            if let Some(old) = self.old.borrow().as_ref() {
                let (x, y, w, h) = old.rect.get();
                allocate(&old.content, x, y, w, h);
            }
            let page = self.page.borrow();
            let Some(page) = page.as_ref() else { return };
            let widest = (width - 2 * SIDE as i32).max(1);
            let w = page
                .content
                .measure(gtk4::Orientation::Horizontal, -1)
                .1
                .min(widest);
            let h = page.content.measure(gtk4::Orientation::Vertical, w).1;
            let (wf, hf) = (f64::from(w), f64::from(h));
            let anchor = anchor_center(&page.anchor).unwrap_or(f64::from(width) / 2.0);
            let x = place(anchor, wf, f64::from(width));
            let y = f64::from(height) - hf;
            page.rect.set((x, y, wf, hf));
            allocate(&page.content, x, y, wf, hf);
            self.obj().aim(x, wf, hf, anchor);
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let obj = self.obj();
            let (width, height) = (f64::from(obj.width()), f64::from(obj.height()));
            let h = self.h.get().value;
            if h < 0.5 {
                return;
            }
            // Edges between two device pixels leave a pale seam on the outline
            // when the output has a fractional scale.
            let scale = obj
                .native()
                .and_then(|n| n.surface())
                .map_or(1.0, |s| s.scale());
            let h = height - snap(height - h, scale);
            let x = snap(self.x.get().value, scale);
            let w = snap(self.w.get().value.max(1.0), scale);
            draw_panel(snapshot, x, w, h, width, height);

            let inner = rect(x + LINE, height - h + LINE, w - 2.0 * LINE, h - LINE);
            snapshot.push_rounded_clip(&top_rounded(&inner, RADIUS - LINE, h));
            let (out, mut inn) = crossfade(self.fade.get(), self.old.borrow().is_some());
            if self.closing.get() {
                let full = self.page.borrow().as_ref().map_or(1.0, |p| p.rect.get().3);
                inn *= (h / full.max(1.0)).clamp(0.0, 1.0);
            }
            for (page, alpha) in [(&self.old, out), (&self.page, inn)] {
                let page = page.borrow();
                let Some(page) = page.as_ref() else { continue };
                if alpha <= 0.0 {
                    continue;
                }
                // Laid out at its final place; here it rides on the top edge
                // and stays centred in the panel.
                let (px, py, pw, _) = page.rect.get();
                let dx = (x + w / 2.0) - (px + pw / 2.0);
                let dy = (height - h) - py;
                snapshot.save();
                snapshot.translate(&graphene::Point::new(dx as f32, dy as f32));
                obj.snapshot_child(&page.content, snapshot);
                snapshot.restore();
                // The body is solid black, so a veil of it fades the content.
                // `push_opacity` would draw the content to a texture first.
                if alpha < 1.0 {
                    let veil = gdk::RGBA::new(0.0, 0.0, 0.0, (1.0 - alpha) as f32);
                    snapshot.append_color(&veil, &inner);
                }
            }
            snapshot.pop();
        }
    }

    fn allocate(child: &gtk4::Widget, x: f64, y: f64, w: f64, h: f64) {
        let move_to = gsk::Transform::new().translate(&graphene::Point::new(x as f32, y as f32));
        child.allocate(w as i32, h as i32, -1, Some(move_to));
    }
}

glib::wrapper! {
    pub struct PanelView(ObjectSubclass<imp::PanelView>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> graphene::Rect {
    graphene::Rect::new(x as f32, y as f32, w.max(0.0) as f32, h.max(0.0) as f32)
}

/// Nearest position that falls on a device pixel.
fn snap(value: f64, scale: f64) -> f64 {
    (value * scale).round() / scale
}

/// `bounds` with its two top corners rounded, less while the panel is short.
fn top_rounded(bounds: &graphene::Rect, radius: f64, height: f64) -> gsk::RoundedRect {
    let r = radius
        .min(height / 2.0)
        .min(f64::from(bounds.width()) / 2.0)
        .max(0.0) as f32;
    let corner = graphene::Size::new(r, r);
    let flat = graphene::Size::zero();
    gsk::RoundedRect::new(*bounds, corner, corner, flat, flat)
}

/// Body, outline and the two curves into the bar. Only rectangles, gradients,
/// borders and rounded clips: the GPU draws all of them directly.
fn draw_panel(snapshot: &gtk4::Snapshot, x: f64, w: f64, h: f64, width: f64, height: f64) {
    let black = gdk::RGBA::new(0.0, 0.0, 0.0, 1.0);
    let top = height - h;
    let outer = rect(x, top, w, h);
    let phase = glow::rail_offset();

    // The outline is the bar's own rail climbing around the panel: the same
    // gradient, at the same place along the output.
    snapshot.push_rounded_clip(&top_rounded(&outer, RADIUS, h));
    let start = -phase * width;
    let stops = [BRAND2, BRAND, BRAND3, BRAND2]
        .iter()
        .enumerate()
        .map(|(i, c)| gsk::ColorStop::new(i as f32 / 3.0, rgba(*c)))
        .collect::<Vec<_>>();
    snapshot.append_repeating_linear_gradient(
        &outer,
        &graphene::Point::new(start as f32, 0.0),
        &graphene::Point::new((start + width) as f32, 0.0),
        &stops,
    );
    snapshot.pop();
    let inner = rect(x + LINE, top + LINE, w - 2.0 * LINE, h - LINE);
    snapshot.push_rounded_clip(&top_rounded(&inner, RADIUS - LINE, h));
    snapshot.append_color(&black, &inner);
    snapshot.pop();

    // Each curve is the bottom corner of a circle beside the panel. Drawn as
    // borders of a rounded rectangle cut to that corner: as paths, these two
    // alone took the frame from under 1 ms to 9 ms.
    let f = FLARE.min(h / 2.0);
    let rail_y = height - RAIL / 2.0;
    for (side, edge) in [(-1.0, x + LINE / 2.0), (1.0, x + w - LINE / 2.0)] {
        let center = (edge + side * f, rail_y - f);
        let ring = |inner: f64, width: f64, color: gdk::RGBA| {
            let r = inner + width;
            let bounds = rect(center.0 - r, center.1 - r, 2.0 * r, 2.0 * r);
            snapshot.append_border(
                &gsk::RoundedRect::from_rect(bounds, r as f32),
                &[width as f32; 4],
                &[color; 4],
            );
        };
        // From the far end of the curve to just inside the body's line, whose
        // smoothed edge would show through otherwise.
        let inside = edge - side * (LINE / 2.0 + 1.0);
        let left = center.0.min(inside);
        snapshot.push_clip(&rect(
            left,
            center.1,
            (center.0 - inside).abs(),
            height - center.1,
        ));
        ring(f, f, black);
        // The body's own line and the bar's rail, past where the curve starts.
        snapshot.append_color(
            &black,
            &rect(inside.min(edge), center.1, (inside - edge).abs(), f + RAIL),
        );
        snapshot.append_color(&black, &rect(left, rail_y, f + 2.0 * LINE, RAIL));
        ring(
            f - LINE / 2.0,
            LINE,
            rgba(rail_color(edge / width.max(1.0) + phase)),
        );
        snapshot.pop();
    }
}

/// Horizontal centre of a module in the bar. The bar and the panel's surface
/// are both as wide as the output, so it is the same x on both.
fn anchor_center(anchor: &gtk4::Widget) -> Option<f64> {
    let root = anchor.root()?;
    let middle = graphene::Point::new(anchor.width() as f32 / 2.0, 0.0);
    anchor
        .compute_point(&root, &middle)
        .map(|p| f64::from(p.x()))
}

impl PanelView {
    fn new() -> Self {
        glib::Object::new()
    }

    /// Makes `content` the panel's content, over `anchor`.
    fn show_page(&self, content: &gtk4::Widget, anchor: &gtk4::Widget) {
        let imp = self.imp();
        imp.closing.set(false);
        let same = imp
            .page
            .borrow()
            .as_ref()
            .is_some_and(|p| &p.content == content);
        if !same {
            if let Some(gone) = imp.old.take() {
                gone.content.set_visible(false);
            }
            let previous = imp.page.replace(Some(imp::Page {
                content: content.clone(),
                anchor: anchor.clone(),
                rect: Cell::default(),
            }));
            // The content coming back may be the one that was just leaving.
            content.set_visible(true);
            content.set_can_target(true);
            if let Some(previous) = &previous {
                previous.content.set_can_target(false);
            }
            imp.old.replace(previous);
            imp.fade.set(0.0);
        }
        self.queue_allocate();
        self.run();
    }

    /// Retracts into the bar; `on_closed` runs once it is gone.
    fn retract(&self) {
        let imp = self.imp();
        imp.closing.set(true);
        let mut h = imp.h.get();
        h.target = 0.0;
        imp.h.set(h);
        self.run();
    }

    /// New resting shape, from layout.
    fn aim(&self, x: f64, w: f64, h: f64, anchor: f64) {
        let imp = self.imp();
        let (mut sx, mut sw, mut sh) = (imp.x.get(), imp.w.get(), imp.h.get());
        if imp.fresh.replace(false) {
            // First frame: a narrow bump over the module.
            let narrow = w * 0.6;
            sw = Spring::at(narrow);
            sx = Spring::at(place(anchor, narrow, f64::from(self.width())));
            sh = Spring::at(0.0);
        }
        sx.target = x;
        sw.target = w;
        if !imp.closing.get() {
            sh.target = h;
        }
        imp.x.set(sx);
        imp.w.set(sw);
        imp.h.set(sh);
        if let Some(surface) = self.native().and_then(|n| n.surface()) {
            let area = cairo::RectangleInt::new(
                x as i32,
                self.height() - h as i32,
                w as i32,
                h as i32 - RAIL as i32,
            );
            surface.set_input_region(Some(&cairo::Region::create_rectangle(&area)));
        }
        self.run();
    }

    /// Starts the frame callback unless it is already running.
    fn run(&self) {
        let imp = self.imp();
        if imp.ticking.replace(true) {
            return;
        }
        imp.last_us.set(0);
        self.add_tick_callback(|view, clock| view.tick(clock.frame_time()));
    }

    fn tick(&self, now_us: i64) -> glib::ControlFlow {
        let imp = self.imp();
        let last = imp.last_us.replace(now_us);
        let dt = if last == 0 {
            0.0
        } else {
            (now_us - last) as f64 / 1e6
        };
        let closing = imp.closing.get();
        let (mut x, mut w, mut h) = (imp.x.get(), imp.w.get(), imp.h.get());
        x.step(dt, 21.0, 0.86);
        w.step(dt, 21.0, 0.86);
        if closing {
            h.step(dt, 27.0, 1.0);
        } else {
            h.step(dt, 21.0, 0.74);
        }
        let fade = (imp.fade.get() + dt / FADE_S).min(1.0);
        imp.fade.set(fade);
        if fade >= 1.0
            && let Some(old) = imp.old.take()
        {
            old.content.set_visible(false);
        }
        let gone = closing && h.value < 1.0;
        let rest = !self.imp().fresh.get() && fade >= 1.0 && [x, w, h].iter().all(Spring::settled);
        if rest || gone {
            x.finish();
            w.finish();
            h.finish();
        }
        imp.x.set(x);
        imp.w.set(w);
        imp.h.set(h);
        self.queue_draw();
        if gone {
            imp.ticking.set(false);
            if let Some(closed) = imp.on_closed.borrow().as_ref() {
                closed();
            }
            return glib::ControlFlow::Break;
        }
        if rest {
            imp.ticking.set(false);
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    }

    /// Back to nothing shown, for the next opening.
    fn reset(&self) {
        let imp = self.imp();
        for page in [imp.page.take(), imp.old.take()].into_iter().flatten() {
            page.content.set_visible(false);
        }
        imp.closing.set(false);
        imp.fresh.set(true);
    }
}

/// How a module opens its panel.
#[derive(Clone, Copy, PartialEq)]
pub enum Open {
    Hover,
    /// A longer rest, for a module that is also clicked on the way.
    HoverSlow,
    /// By click; by hover only when another panel is already open.
    Click,
}

/// Content registered with a panel.
#[derive(Clone)]
pub struct Page(gtk4::Widget);

impl Page {
    pub fn is_shown(&self) -> bool {
        self.0.is_mapped()
    }

    pub fn on_hidden(&self, run: impl Fn() + 'static) {
        self.0.connect_unmap(move |_| run());
    }
}

/// The panel of one output. Modules register their content with `attach`.
pub struct Surface {
    window: gtk4::Window,
    view: PanelView,
    /// Module whose panel is open, and that panel.
    active: RefCell<Option<(gtk4::Widget, gtk4::Widget)>>,
    /// Opened from a key: the pointer going by does not close or change it.
    pinned: Cell<bool>,
    /// When what is only flashed has to go.
    flash_end: Cell<Option<Instant>>,
    /// The pointer is on the panel.
    hovered: Cell<bool>,
    /// Sent away on purpose: the pointer does not bring it back.
    dismissed: Cell<bool>,
    /// Runs each time nothing is left on screen.
    free: RefCell<Option<Box<dyn Fn()>>>,
    /// Open and close timers hold a ticket; a newer one voids them.
    ticket: Cell<u64>,
}

impl Surface {
    pub fn new(app: &gtk4::Application, monitor: &gdk::Monitor) -> Rc<Self> {
        let window = gtk4::Window::builder()
            .application(app)
            .title("vibebar panel")
            .build();
        window.init_layer_shell();
        window.set_layer(Layer::Top);
        window.set_namespace(Some("vibebar-panel"));
        window.set_monitor(Some(monitor));
        for edge in [Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        // Reserves nothing itself but stands on what the bar reserves, over
        // its rail so the outline can continue it.
        window.set_exclusive_zone(0);
        window.set_margin(Edge::Bottom, -(RAIL as i32));
        let view = PanelView::new();
        view.imp().fresh.set(true);
        window.set_child(Some(&view));

        let surface = Rc::new(Self {
            window,
            view,
            active: RefCell::default(),
            pinned: Cell::new(false),
            flash_end: Cell::new(None),
            hovered: Cell::new(false),
            dismissed: Cell::new(false),
            free: RefCell::default(),
            ticket: Cell::new(0),
        });
        let weak = Rc::downgrade(&surface);
        *surface.view.imp().on_closed.borrow_mut() = Some(Box::new(move || {
            // Not from inside the frame callback: hiding unmaps the view.
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(s) = weak.upgrade()
                    && s.view.imp().closing.get()
                {
                    s.window.set_visible(false);
                    s.view.reset();
                    s.hovered.set(false);
                    if let Some(free) = s.free.borrow().as_ref() {
                        free();
                    }
                }
            });
        }));

        let motion = gtk4::EventControllerMotion::new();
        let weak = Rc::downgrade(&surface);
        motion.connect_enter(move |_, _, _| {
            if let Some(s) = weak.upgrade() {
                s.hovered.set(true);
                s.reopen();
            }
        });
        let weak = Rc::downgrade(&surface);
        motion.connect_leave(move |_| {
            if let Some(s) = weak.upgrade() {
                s.hovered.set(false);
                s.pointer_left();
            }
        });
        surface.window.add_controller(motion);

        let keys = gtk4::EventControllerKey::new();
        let weak = Rc::downgrade(&surface);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            if let Some(s) = weak.upgrade() {
                s.dismiss();
            }
            glib::Propagation::Stop
        });
        surface.window.add_controller(keys);
        surface
    }

    /// Wraps `content` so this panel can show it.
    pub fn page(&self, content: &impl IsA<gtk4::Widget>) -> Page {
        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        page.add_css_class("panel-page");
        page.append(content);
        page.set_visible(false);
        page.set_parent(&self.view);
        Page(page.upcast())
    }

    /// Shows `page` for `time`, unless the user has a panel open.
    pub fn flash(self: &Rc<Self>, page: &Page, anchor: &gtk4::Widget, time: Duration) {
        if self.active.borrow().is_some() {
            return;
        }
        let held = self.is_hovered(page);
        self.stand();
        self.dismissed.set(false);
        self.flash_end.set(Some(Instant::now() + time));
        self.view.show_page(&page.0, anchor);
        self.window.set_visible(true);
        if held {
            self.issue();
        } else {
            self.close_after(time);
        }
    }

    /// Takes `page` away if it is what is on screen.
    pub fn hide(&self, page: &Page) {
        let current = self.view.imp().page.borrow();
        let shown = current.as_ref().is_some_and(|p| p.content == page.0);
        drop(current);
        let other = self.active.borrow().as_ref().is_some_and(|a| a.1 != page.0);
        if shown && !other && !self.view.imp().closing.get() {
            self.dismiss();
        }
    }

    /// The pointer is on `page`.
    pub fn is_hovered(&self, page: &Page) -> bool {
        self.hovered.get() && page.is_shown() && page.0.can_target()
    }

    /// `free` runs each time the panel has closed and nothing is on screen.
    pub fn on_free(&self, free: impl Fn() + 'static) {
        self.free.replace(Some(Box::new(free)));
    }

    /// Where the panel stands: on the bar, or on the output's edge and above
    /// everything when a full screen window covers the bar.
    fn stand(&self) {
        if self.window.is_visible() {
            return;
        }
        let covered = workspaces::is_fullscreen();
        let (layer, zone, margin) = if covered {
            (Layer::Overlay, -1, 0)
        } else {
            (Layer::Top, 0, -(RAIL as i32))
        };
        self.window.set_layer(layer);
        self.window.set_exclusive_zone(zone);
        self.window.set_margin(Edge::Bottom, margin);
    }

    /// The pointer left the panel or a module.
    fn pointer_left(self: &Rc<Self>) {
        if self.pinned.get() {
            return;
        }
        let left = self
            .flash_end
            .get()
            .filter(|_| self.active.borrow().is_none())
            .map(|end| end.saturating_duration_since(Instant::now()));
        self.close_after(left.unwrap_or(GRACE).max(GRACE));
    }

    /// Opens `page` with the keyboard on `first`, or closes it.
    pub fn toggle_with_keyboard(
        &self,
        page: &Page,
        anchor: &gtk4::Widget,
        first: &impl IsA<gtk4::Widget>,
    ) {
        self.issue();
        if self.is_open(&page.0) {
            self.dismiss();
            return;
        }
        self.open(anchor, &page.0);
        self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        self.pinned.set(true);
        first.grab_focus();
        // Opened from a key: show which button Enter would press.
        self.window.set_focus_visible(true);
    }

    /// For a panel that needs typing: it keeps the keyboard, and stays open when
    /// the pointer leaves, until released.
    pub fn take_keyboard(&self) {
        self.issue();
        self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        self.pinned.set(true);
    }

    pub fn release_keyboard(&self) {
        self.window.set_keyboard_mode(KeyboardMode::None);
        self.pinned.set(false);
    }

    /// Closes whatever is open.
    pub fn dismiss(&self) {
        self.issue();
        self.dismissed.set(true);
        self.close();
    }

    /// Gives `anchor` a panel with `content`. `before` runs each time it opens.
    pub fn attach(
        self: &Rc<Self>,
        anchor: &impl IsA<gtk4::Widget>,
        content: &impl IsA<gtk4::Widget>,
        how: Open,
        before: impl Fn() + 'static,
    ) -> Page {
        let anchor = anchor.clone().upcast::<gtk4::Widget>();
        let handle = self.page(content);
        let page = handle.0.clone();
        let before = Rc::new(before);

        let open = {
            let (surface, page) = (Rc::downgrade(self), page.downgrade());
            move |anchor: &gtk4::Widget| {
                if let (Some(s), Some(page)) = (surface.upgrade(), page.upgrade()) {
                    if !s.is_open(&page) {
                        before();
                    }
                    s.open(anchor, &page);
                }
            }
        };
        let open = Rc::new(open);

        let motion = gtk4::EventControllerMotion::new();
        let (weak, target, show) = (Rc::downgrade(self), anchor.downgrade(), open.clone());
        motion.connect_enter(move |_, _, _| {
            let (Some(s), Some(anchor)) = (weak.upgrade(), target.upgrade()) else {
                return;
            };
            if s.pinned.get() {
                return;
            }
            if s.active.borrow().is_some() {
                s.issue();
                show(&anchor);
            } else if how != Open::Click {
                let dwell = if how == Open::Hover {
                    DWELL
                } else {
                    SLOW_DWELL
                };
                let (ticket, show, weak) = (s.issue(), show.clone(), weak.clone());
                glib::timeout_add_local_once(dwell, move || {
                    if weak.upgrade().is_some_and(|s| s.ticket.get() == ticket) {
                        show(&anchor);
                    }
                });
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_leave(move |_| {
            if let Some(s) = weak.upgrade() {
                s.pointer_left();
            }
        });
        anchor.add_controller(motion);

        if how == Open::Click
            && let Some(button) = anchor.downcast_ref::<gtk4::Button>()
        {
            let (weak, target) = (Rc::downgrade(self), page.downgrade());
            button.connect_clicked(move |button| {
                let Some(s) = weak.upgrade() else { return };
                s.issue();
                if target.upgrade().is_some_and(|p| s.is_open(&p)) {
                    s.close();
                } else {
                    open(button.upcast_ref());
                }
            });
        }
        handle
    }

    /// The bar is going away (its output was removed).
    pub fn close_window(&self) {
        self.window.destroy();
    }

    fn issue(&self) -> u64 {
        self.ticket.set(self.ticket.get() + 1);
        self.ticket.get()
    }

    fn is_open(&self, page: &gtk4::Widget) -> bool {
        self.active.borrow().as_ref().is_some_and(|a| a.1 == *page)
    }

    fn set_active(&self, open: Option<(&gtk4::Widget, &gtk4::Widget)>) {
        self.pinned.set(false);
        self.flash_end.set(None);
        self.window.set_keyboard_mode(KeyboardMode::None);
        let next = open.map(|(anchor, page)| (anchor.clone(), page.clone()));
        if let Some((previous, _)) = self.active.replace(next) {
            previous.remove_css_class("panel-open");
        }
        if let Some((anchor, _)) = open {
            anchor.add_css_class("panel-open");
        }
    }

    fn open(&self, anchor: &gtk4::Widget, page: &gtk4::Widget) {
        self.stand();
        self.dismissed.set(false);
        self.set_active(Some((anchor, page)));
        self.view.show_page(page, anchor);
        self.window.set_visible(true);
    }

    /// The pointer reached the panel: void a pending close, or bring the panel
    /// back if it was already leaving.
    fn reopen(&self) {
        if self.dismissed.get() {
            return;
        }
        self.issue();
        if !self.view.imp().closing.get() {
            return;
        }
        let page = self
            .view
            .imp()
            .page
            .borrow()
            .as_ref()
            .map(|p| (p.content.clone(), p.anchor.clone()));
        if let Some((content, anchor)) = page {
            self.open(&anchor, &content);
        }
    }

    fn close(&self) {
        self.set_active(None);
        if self.window.is_visible() {
            self.view.retract();
        }
    }

    fn close_after(self: &Rc<Self>, time: Duration) {
        let (ticket, weak) = (self.issue(), Rc::downgrade(self));
        glib::timeout_add_local_once(time, move || {
            if let Some(s) = weak.upgrade()
                && s.ticket.get() == ticket
            {
                s.close();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(mut s: Spring, omega: f64, zeta: f64, seconds: f64) -> (Spring, f64) {
        let mut peak = s.value;
        for _ in 0..(seconds * 120.0) as usize {
            s.step(1.0 / 120.0, omega, zeta);
            peak = peak.max(s.value);
        }
        (s, peak)
    }

    #[test]
    fn opening_spring_overshoots_a_little_and_settles() {
        let s = Spring {
            target: 300.0,
            ..Spring::at(0.0)
        };
        let (end, peak) = run(s, 21.0, 0.74, 0.8);
        assert!(end.settled(), "{end:?}");
        assert!(peak > 303.0 && peak < 325.0, "peak {peak}");
    }

    #[test]
    fn snap_lands_on_device_pixels() {
        for (value, scale, want) in [(10.3, 1.0, 10.0), (10.3, 1.6, 10.0), (10.4, 1.6, 10.625)] {
            assert!(
                (snap(value, scale) - want).abs() < 1e-9,
                "{value} at {scale}"
            );
        }
    }

    #[test]
    fn closing_spring_never_goes_below_the_bar() {
        let mut s = Spring {
            target: 0.0,
            ..Spring::at(300.0)
        };
        for _ in 0..120 {
            s.step(1.0 / 120.0, 27.0, 1.0);
            assert!(s.value > -0.5, "{s:?}");
        }
        assert!(s.settled());
    }

    #[test]
    fn spring_does_not_depend_on_the_refresh_rate() {
        let start = Spring {
            target: 100.0,
            ..Spring::at(0.0)
        };
        let (mut slow, mut fast) = (start, start);
        for _ in 0..6 {
            slow.step(1.0 / 60.0, 21.0, 0.8);
        }
        for _ in 0..12 {
            fast.step(1.0 / 120.0, 21.0, 0.8);
        }
        assert!((slow.value - fast.value).abs() < 1.0, "{slow:?} {fast:?}");
    }

    #[test]
    fn a_long_stall_does_not_explode() {
        let mut s = Spring {
            target: 100.0,
            ..Spring::at(0.0)
        };
        s.step(30.0, 27.0, 1.0);
        assert!(s.value.is_finite() && s.value <= 100.0, "{s:?}");
    }

    #[test]
    fn panels_stay_on_the_output() {
        let cases = [
            ("centred on the module", 900.0, 300.0, 1800.0, 750.0),
            ("module at the right end", 1790.0, 300.0, 1800.0, 1480.0),
            ("module at the left end", 5.0, 300.0, 1800.0, SIDE),
            ("wider than the output", 100.0, 900.0, 600.0, SIDE),
        ];
        for (name, anchor, width, output, want) in cases {
            assert_eq!(place(anchor, width, output), want, "{name}");
        }
    }

    #[test]
    fn a_frame_draws_one_content() {
        for i in 0..=100 {
            let (old, new) = crossfade(f64::from(i) / 100.0, true);
            assert!(old == 0.0 || new == 0.0, "at {i}: {old} {new}");
        }
        assert_eq!(crossfade(0.0, true), (1.0, 0.0));
        assert_eq!(crossfade(1.0, true), (0.0, 1.0));
        assert_eq!(crossfade(0.5, false), (0.0, 0.5));
    }

    #[test]
    fn rail_color_hits_the_stops() {
        assert_eq!(glow::hex(rail_color(0.0)), glow::hex(BRAND2));
        assert_eq!(glow::hex(rail_color(1.0 / 3.0)), glow::hex(BRAND));
        assert_eq!(glow::hex(rail_color(2.0 / 3.0)), glow::hex(BRAND3));
        assert_eq!(glow::hex(rail_color(1.0)), glow::hex(BRAND2));
    }
}
