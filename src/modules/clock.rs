//! Clock: time in bold, date dimmed. Hover opens a calendar card that rises
//! in: a month grid, Sunday first (en_US), ISO weeks on the right, today in a
//! gradient circle. Scroll moves by month and the grid slides sideways.
use crate::modules::ui;
use chrono::{Datelike, Duration as ChronoDuration, Local, NaiveDate};
use gtk4::prelude::*;
use gtk4::{
    Button, EventControllerMotion, EventControllerScroll, EventControllerScrollFlags, Label,
    Popover, PositionType, Stack, StackTransitionType,
};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

fn label_markup() -> String {
    let now = Local::now();
    format!(
        "<span foreground='#3dd6ff'>\u{f017}</span> <b>{}</b>  <span foreground='#8b8ba3'>{}</span>",
        now.format("%H:%M"),
        now.format("%a %d %b")
    )
}

/// First day of the month `offset` months away from `today`'s month.
pub fn month_start(today: NaiveDate, offset: i32) -> NaiveDate {
    let months = today.year() * 12 + today.month0() as i32 + offset;
    NaiveDate::from_ymd_opt(months.div_euclid(12), months.rem_euclid(12) as u32 + 1, 1)
        .expect("valid first of month")
}

/// Rows of the month of `first`: ISO week (of the row's Monday) and the seven
/// days from Sunday, `None` outside the month.
pub fn month_weeks(first: NaiveDate) -> Vec<(u32, [Option<NaiveDate>; 7])> {
    let mut day = first - ChronoDuration::days(first.weekday().num_days_from_sunday() as i64);
    let mut rows = Vec::new();
    loop {
        let mut days = [None; 7];
        for (i, slot) in days.iter_mut().enumerate() {
            let d = day + ChronoDuration::days(i as i64);
            if d.month() == first.month() {
                *slot = Some(d);
            }
        }
        let week = (day + ChronoDuration::days(1)).iso_week().week();
        rows.push((week, days));
        day += ChronoDuration::days(7);
        if day.month() != first.month() || day.year() != first.year() {
            break;
        }
    }
    rows
}

fn month_page(first: NaiveDate, today: NaiveDate) -> gtk4::Box {
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let title = Label::new(Some(&first.format("%B %Y").to_string()));
    title.add_css_class("cal-title");
    title.set_halign(gtk4::Align::Start);
    page.append(&title);
    let grid = gtk4::Grid::builder().row_spacing(2).build();
    for (i, h) in ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"]
        .iter()
        .enumerate()
    {
        let l = Label::new(Some(h));
        l.add_css_class("cal-head");
        grid.attach(&l, i as i32, 0, 1, 1);
    }
    for (r, (week, days)) in month_weeks(first).iter().enumerate() {
        for (c, d) in days.iter().enumerate() {
            let l = Label::new(d.map(|d| d.day().to_string()).as_deref());
            l.add_css_class("cal-day");
            if *d == Some(today) {
                l.add_css_class("today");
            }
            grid.attach(&l, c as i32, r as i32 + 1, 1, 1);
        }
        let w = Label::new(Some(&format!("W{week:02}")));
        w.add_css_class("cal-week");
        grid.attach(&w, 7, r as i32 + 1, 1, 1);
    }
    page.append(&grid);
    page
}

pub fn init(container: &gtk4::Box) {
    let label = Label::new(None);
    label.set_markup(&label_markup());
    let button = Button::builder().child(&label).has_frame(false).build();
    button.add_css_class("btn");
    button.set_widget_name("clock");
    container.append(&button);

    let popover = Popover::builder()
        .css_classes(vec![
            "standard-popover".to_string(),
            "calendar-popover".to_string(),
        ])
        .position(PositionType::Top)
        .autohide(false)
        .has_arrow(false)
        .build();
    popover.set_parent(&button);
    crate::modules::press::mark_open(&popover);
    let stack = Stack::builder()
        .transition_duration(260)
        .hhomogeneous(false)
        .vhomogeneous(false)
        .interpolate_size(true)
        .build();
    crate::modules::motion::card(&popover, &stack);

    let offset = Rc::new(Cell::new(0i32));
    // Show the month at `offset`, sliding from the side we move towards.
    let show = {
        let stack = stack.clone();
        let offset = offset.clone();
        move |step: i32| {
            let today = Local::now().date_naive();
            let page = month_page(month_start(today, offset.get()), today);
            let old = stack.visible_child();
            stack.add_child(&page);
            stack.set_transition_type(match step {
                s if s > 0 => StackTransitionType::SlideLeft,
                s if s < 0 => StackTransitionType::SlideRight,
                _ => StackTransitionType::None,
            });
            stack.set_visible_child(&page);
            if let Some(old) = old {
                // Drop the old page once it has slid out.
                let stack = stack.clone();
                glib::timeout_add_local_once(Duration::from_millis(300), move || {
                    if old.parent().is_some() && stack.visible_child().as_ref() != Some(&old) {
                        stack.remove(&old);
                    }
                });
            }
        }
    };
    let show = Rc::new(show);

    let motion = EventControllerMotion::new();
    let hover = crate::modules::motion::HoverCard::new(&popover);
    {
        let (hover, show, offset) = (hover.clone(), show.clone(), offset.clone());
        motion.connect_enter(move |_, _, _| {
            offset.set(0);
            show(0);
            hover.open();
        });
    }
    motion.connect_leave(move |_| hover.close());
    button.add_controller(motion);

    let scroll = EventControllerScroll::new(
        EventControllerScrollFlags::VERTICAL | EventControllerScrollFlags::DISCRETE,
    );
    {
        let (show, offset) = (show.clone(), offset.clone());
        scroll.connect_scroll(move |_, _, dy| {
            let step = if dy > 0.0 { 1 } else { -1 };
            offset.set(offset.get() + step);
            show(step);
            glib::Propagation::Stop
        });
    }
    button.add_controller(scroll);

    // Wake on the minute instead of polling. Timers run on the monotonic clock,
    // which stops during suspend, so no wait is longer than MAX_WAIT_MS: after
    // a resume the label catches up within that time.
    let weak = label.downgrade();
    glib::MainContext::default().spawn_local(async move {
        let mut last = String::new();
        loop {
            let wait = clock_wait(Local::now().timestamp_millis());
            glib::timeout_future(Duration::from_millis(wait)).await;
            let Some(label) = weak.upgrade() else { break };
            ui::set_markup(&label, &mut last, label_markup());
        }
    });
}

const MAX_WAIT_MS: u64 = 5_000;

/// Milliseconds to sleep from `now_ms` (Unix time): until the next minute,
/// capped at MAX_WAIT_MS, and at least 1.
fn clock_wait(now_ms: i64) -> u64 {
    ((60_000 - now_ms.rem_euclid(60_000)) as u64).min(MAX_WAIT_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn clock_wait_lands_on_the_minute_and_stays_short() {
        let cases = [
            ("start of a minute is capped", 120_000, MAX_WAIT_MS),
            ("far from the minute is capped", 120_001, MAX_WAIT_MS),
            ("close to the minute lands on it", 177_500, 2_500),
            ("last ms of a minute waits one", 179_999, 1),
            ("before 1970 still positive", -1, 1),
        ];
        for (name, now, want) in cases {
            assert_eq!(clock_wait(now), want, "{name}");
        }
    }

    #[test]
    fn month_start_wraps_years() {
        let today = d(2026, 12, 6);
        assert_eq!(month_start(today, 0), d(2026, 12, 1));
        assert_eq!(month_start(today, 1), d(2027, 1, 1));
        assert_eq!(month_start(today, -12), d(2025, 12, 1));
        assert_eq!(month_start(today, -13), d(2025, 11, 1));
    }

    #[test]
    fn december_2026_rows() {
        let rows = month_weeks(d(2026, 12, 1));
        // Starts on Tuesday: 5 rows, first two cells empty.
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].0, 49, "week of Mon Nov 30 is ISO 49");
        assert_eq!(rows[0].1[0], None);
        assert_eq!(rows[0].1[2], Some(d(2026, 12, 1)));
        assert_eq!(rows[4].1[4], Some(d(2026, 12, 31)));
        assert_eq!(rows[4].1[5], None);
    }

    #[test]
    fn every_month_has_every_day_once() {
        let today = d(2026, 1, 1);
        for off in 0..36 {
            let first = month_start(today, off);
            let days: Vec<NaiveDate> = month_weeks(first)
                .iter()
                .flat_map(|(_, d)| d.iter().flatten().copied())
                .collect();
            let next = month_start(first, 1);
            let len = (next - first).num_days() as usize;
            assert_eq!(days.len(), len, "{first}");
            assert_eq!(days.first(), Some(&first));
            assert!(
                days.windows(2)
                    .all(|w| w[1] - w[0] == ChronoDuration::days(1))
            );
        }
    }
}
