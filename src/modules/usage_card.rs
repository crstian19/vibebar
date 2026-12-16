//! Hover card shared by the Claude and NaN modules: every limit as a meter
//! with its share and reset time. The meter's faint layer is the part of the
//! window's time already gone, so spending ahead of time shows at a glance
//! (the pace idea from GodGMN's AI usage panel).
use crate::modules::glow;
use chrono::{DateTime, Local, Utc};
use gtk4::prelude::*;
use gtk4::{Align, Label, Orientation, Popover, PositionType};
use std::rc::Rc;

/// Share of a window's time already gone, 0-100, given when it resets and
/// how long it lasts. `None` without a reset time or a length.
pub fn elapsed_pct(
    resets_at: Option<DateTime<Utc>>,
    length_s: i64,
    now: DateTime<Utc>,
) -> Option<f64> {
    let end = resets_at?;
    if length_s <= 0 {
        return None;
    }
    let left = (end - now).num_seconds() as f64;
    Some(((1.0 - left / length_s as f64) * 100.0).clamp(0.0, 100.0))
}

/// When a window resets, in local time: the hour today, else the weekday.
pub fn when(t: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let local = t.with_timezone(&Local);
    if local.date_naive() == now.with_timezone(&Local).date_naive() {
        local.format("%H:%M").to_string()
    } else {
        local.format("%a %d %H:%M").to_string()
    }
}

/// One limit: name, meter, share and a detail line.
struct LimitRow {
    root: gtk4::Box,
    meter: glow::Meter,
    pct: Label,
    detail: Label,
}

impl LimitRow {
    fn new(name: &str) -> Self {
        let root = gtk4::Box::new(Orientation::Vertical, 3);
        let top = gtk4::Box::new(Orientation::Horizontal, 8);
        let title = Label::new(Some(name));
        title.add_css_class("usage-name");
        title.set_hexpand(true);
        title.set_halign(Align::Start);
        let pct = Label::new(None);
        pct.add_css_class("usage-pct");
        top.append(&title);
        top.append(&pct);
        let meter = glow::Meter::new(260);
        let detail = Label::new(None);
        detail.add_css_class("usage-detail");
        detail.set_halign(Align::Start);
        root.append(&top);
        root.append(&meter.area);
        root.append(&detail);
        LimitRow {
            root,
            meter,
            pct,
            detail,
        }
    }

    fn set(&self, used: f64, elapsed: Option<f64>, detail: &str) {
        self.meter.set_color(glow::heat(used / 100.0));
        self.meter.set(elapsed.unwrap_or(0.0), used.min(100.0));
        self.pct.set_text(&format!("{}%", used.round()));
        self.detail.set_text(detail);
        self.detail.set_visible(!detail.is_empty());
    }
}

fn heading(text: &str) -> Label {
    let l = Label::new(Some(text));
    l.add_css_class("mixer-head");
    l.set_halign(Align::Start);
    l
}

pub struct UsageCard {
    claude: gtk4::Box,
    claude_head: Label,
    five_hour: LimitRow,
    week: LimitRow,
    nan: gtk4::Box,
    nan_head: Label,
    credits: LimitRow,
    nan_note: Label,
    /// NaN's own spot on the bar, shown only while Claude's button is hidden:
    /// otherwise nothing on the bar would open the card.
    nan_button: gtk4::Button,
    nan_label: Label,
}

/// The NaN button stands in for Claude's only when Claude has nothing to show.
fn nan_button_visible(claude_shown: bool, nan_shown: bool) -> bool {
    !claude_shown && nan_shown
}

impl UsageCard {
    /// The card opens while the pointer is over `parent` (both modules' box).
    pub fn new(parent: &gtk4::Box) -> Rc<Self> {
        let nan_label = Label::new(None);
        nan_label.set_use_markup(true);
        let nan_button = crate::modules::ui::empty_button();
        nan_button.set_widget_name("nan");
        nan_button.set_child(Some(&nan_label));
        nan_button.set_visible(false);
        parent.append(&nan_button);

        let popover = Popover::builder()
            .css_classes(vec![
                "standard-popover".to_string(),
                "usage-popover".to_string(),
            ])
            .position(PositionType::Top)
            .autohide(false)
            .has_arrow(false)
            .build();
        popover.set_parent(parent);
        let body = gtk4::Box::new(Orientation::Vertical, 10);
        body.set_size_request(260, -1);
        crate::modules::motion::card(&popover, &body);

        let claude = gtk4::Box::new(Orientation::Vertical, 8);
        let claude_head = heading("CLAUDE");
        let five_hour = LimitRow::new("5 hours");
        let week = LimitRow::new("Week");
        claude.append(&claude_head);
        claude.append(&five_hour.root);
        claude.append(&week.root);
        claude.set_visible(false);
        body.append(&claude);

        let nan = gtk4::Box::new(Orientation::Vertical, 8);
        let nan_head = heading("NAN");
        let credits = LimitRow::new("Credits");
        let nan_note = Label::new(None);
        nan_note.add_css_class("usage-detail");
        nan_note.add_css_class("usage-warn");
        nan_note.set_halign(Align::Start);
        nan_note.set_visible(false);
        nan.append(&nan_head);
        nan.append(&credits.root);
        nan.append(&nan_note);
        nan.set_visible(false);
        body.append(&nan);

        let meters = [&five_hour, &week, &credits].map(|r| r.meter.clone());
        popover.connect_show(move |_| meters.iter().for_each(glow::Meter::replay));

        let motion = gtk4::EventControllerMotion::new();
        let hover = crate::modules::motion::HoverCard::new(&popover);
        {
            let hover = hover.clone();
            motion.connect_enter(move |_, _, _| hover.open());
        }
        motion.connect_leave(move |_| hover.close());
        parent.add_controller(motion);

        Rc::new(UsageCard {
            claude,
            claude_head,
            five_hour,
            week,
            nan,
            nan_head,
            credits,
            nan_note,
            nan_button,
            nan_label,
        })
    }

    fn place_nan_button(&self) {
        // get_visible, not is_visible: the sections live in the popover, and
        // is_visible is false for them whenever the card is closed.
        self.nan_button.set_visible(nan_button_visible(
            self.claude.get_visible(),
            self.nan.get_visible(),
        ));
    }

    /// NaN failed before any reading: show the reason alone.
    pub fn set_nan_error(&self, error: &str) {
        self.nan.set_visible(true);
        self.nan_head.set_text("NAN");
        self.credits.root.set_visible(false);
        self.nan_note.set_text(error);
        self.nan_note.set_visible(true);
        self.nan_label
            .set_markup("<span foreground='#ff4fa3'>\u{26a0}</span> NaN");
        self.place_nan_button();
    }

    pub fn set_claude(&self, u: Option<&crate::modules::claude::Usage>) {
        let Some(u) = u else {
            self.claude.set_visible(false);
            self.place_nan_button();
            return;
        };
        let now = Utc::now();
        self.claude.set_visible(true);
        self.place_nan_button();
        self.claude_head.set_text(&if u.plan.is_empty() {
            "CLAUDE".to_string()
        } else {
            format!("CLAUDE · {}", u.plan.to_uppercase())
        });
        for (row, w, length) in [
            (&self.five_hour, &u.five_hour, 5 * 3600),
            (&self.week, &u.seven_day, 7 * 24 * 3600),
        ] {
            match w {
                Some(w) => {
                    let detail = w
                        .resets_at
                        .map(|t| format!("resets {}", when(t, now)))
                        .unwrap_or_default();
                    row.set(w.used, elapsed_pct(w.resets_at, length, now), &detail);
                    row.root.set_visible(true);
                }
                None => row.root.set_visible(false),
            }
        }
    }

    pub fn set_nan(
        &self,
        c: &crate::modules::nan::Credits,
        budget: Option<f64>,
        error: Option<&str>,
    ) {
        use crate::modules::nan;
        let now = Utc::now();
        self.nan.set_visible(true);
        self.nan_head.set_text(&format!(
            "NAN · {} CREDITS",
            nan::amount(c.allowance).to_uppercase()
        ));
        let of = match budget {
            Some(b) => format!("of {} budget", nan::amount(b)),
            None => format!("of {}", nan::amount(c.allowance)),
        };
        let end = c
            .period_end
            .as_deref()
            .and_then(|e| DateTime::parse_from_rfc3339(e).ok())
            .map(|e| e.with_timezone(&Utc));
        let start = c
            .period_start
            .as_deref()
            .and_then(|e| DateTime::parse_from_rfc3339(e).ok())
            .map(|e| e.with_timezone(&Utc));
        let length = match (start, end) {
            (Some(s), Some(e)) => (e - s).num_seconds(),
            _ => 0,
        };
        let mut detail = format!("{} {of}", nan::amount(c.used));
        if let Some(e) = end {
            detail += &format!(" · renews {}", when(e, now));
        }
        let share = nan::share(c, budget);
        self.credits
            .set(share, elapsed_pct(end, length, now), &detail);
        self.credits.root.set_visible(true);
        self.nan_label.set_text(&format!("NaN {share:.0}%"));
        self.place_nan_button();
        let note = match (c.frozen, error) {
            (true, _) => Some("Credits are frozen".to_string()),
            (_, Some(e)) => Some(e.to_string()),
            _ => None,
        };
        self.nan_note.set_text(note.as_deref().unwrap_or(""));
        self.nan_note.set_visible(note.is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn nan_button_only_stands_in_for_a_hidden_claude() {
        assert!(nan_button_visible(false, true));
        assert!(!nan_button_visible(true, true));
        assert!(!nan_button_visible(false, false));
        assert!(!nan_button_visible(true, false));
    }

    #[test]
    fn elapsed_share_of_a_window() {
        let now = at("2026-12-06T22:00:00Z");
        // 5 h window ending in 1 h: 80 % of its time is gone.
        let end = Some(at("2026-12-06T23:00:00Z"));
        assert_eq!(elapsed_pct(end, 5 * 3600, now), Some(80.0));
        assert_eq!(elapsed_pct(end, 0, now), None);
        assert_eq!(elapsed_pct(None, 3600, now), None);
        // Past the end, or further away than the length: clamped.
        assert_eq!(
            elapsed_pct(Some(at("2026-12-06T21:00:00Z")), 3600, now),
            Some(100.0)
        );
        assert_eq!(
            elapsed_pct(Some(at("2026-12-08T00:00:00Z")), 3600, now),
            Some(0.0)
        );
    }
}
