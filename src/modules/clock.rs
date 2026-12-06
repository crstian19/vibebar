//! Clock with the old Waybar calendar: one month, coloured weekdays, ISO week
//! numbers on the right, today highlighted. Scroll over the clock to change month.
use chrono::{Datelike, Duration as ChronoDuration, Local, NaiveDate};
use gtk4::prelude::*;
use gtk4::{
    Button, EventControllerMotion, EventControllerScroll, EventControllerScrollFlags, Label,
    Popover, PositionType,
};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

const DAYS: &str = "#ecc6d9";
const WEEKS: &str = "#99ffdd";
const WEEKDAYS: &str = "#ffcc66";
const TODAY: &str = "#ff6699";

fn label_text() -> String {
    format!("\u{f017} {}", Local::now().format("%a %d %b %H:%M"))
}

/// First day of the month `offset` months away from `today`'s month.
pub fn month_start(today: NaiveDate, offset: i32) -> NaiveDate {
    let months = today.year() * 12 + today.month0() as i32 + offset;
    NaiveDate::from_ymd_opt(months.div_euclid(12), months.rem_euclid(12) as u32 + 1, 1)
        .expect("valid first of month")
}

/// Calendar markup for the month of `first`, weeks starting on Sunday (en_US).
pub fn calendar_markup(first: NaiveDate, today: NaiveDate) -> String {
    let mut out = format!("<big>{}</big>\n<tt><small>", first.format("%Y %B"));
    out.push_str(&format!(
        "<span color='{WEEKDAYS}'><b>Su Mo Tu We Th Fr Sa</b></span>\n"
    ));
    let mut day = first - ChronoDuration::days(first.weekday().num_days_from_sunday() as i64);
    loop {
        let mut line = String::new();
        for i in 0..7 {
            let d = day + ChronoDuration::days(i);
            let cell = if d.month() != first.month() {
                "  ".to_string()
            } else if d == today {
                format!("<span color='{TODAY}'><b><u>{:2}</u></b></span>", d.day())
            } else {
                format!("<span color='{DAYS}'><b>{:2}</b></span>", d.day())
            };
            line.push_str(&cell);
            line.push(' ');
        }
        // ISO week of the Monday in this row.
        let monday = day + ChronoDuration::days(1);
        line.push_str(&format!(
            "<span color='{WEEKS}'><b>W{:02}</b></span>",
            monday.iso_week().week()
        ));
        out.push_str(&line);
        day += ChronoDuration::days(7);
        if day.month() != first.month() || day.year() != first.year() {
            break;
        }
        out.push('\n');
    }
    out.push_str("</small></tt>");
    out
}

pub fn init(container: &gtk4::Box) {
    let button = Button::builder()
        .label(label_text())
        .has_frame(false)
        .build();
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
    let cal = Label::builder().use_markup(true).build();
    popover.set_child(Some(&cal));

    let offset = Rc::new(Cell::new(0i32));
    let render = {
        let cal = cal.clone();
        let offset = offset.clone();
        move || {
            let today = Local::now().date_naive();
            cal.set_markup(&calendar_markup(month_start(today, offset.get()), today));
        }
    };
    let render = Rc::new(render);

    let motion = EventControllerMotion::new();
    {
        let (p, render, offset) = (popover.clone(), render.clone(), offset.clone());
        motion.connect_enter(move |_, _, _| {
            offset.set(0);
            render();
            p.popup();
        });
    }
    {
        let p = popover.clone();
        motion.connect_leave(move |_| p.popdown());
    }
    button.add_controller(motion);

    let scroll = EventControllerScroll::new(
        EventControllerScrollFlags::VERTICAL | EventControllerScrollFlags::DISCRETE,
    );
    {
        let (render, offset) = (render.clone(), offset.clone());
        scroll.connect_scroll(move |_, _, dy| {
            offset.set(offset.get() + if dy > 0.0 { 1 } else { -1 });
            render();
            glib::Propagation::Stop
        });
    }
    button.add_controller(scroll);

    let mut last = String::new();
    glib::timeout_add_local(Duration::from_secs(10), move || {
        let text = label_text();
        if text != last {
            button.set_label(&text);
            last = text;
        }
        glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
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
    fn calendar_highlights_today_and_rows() {
        let m = calendar_markup(d(2026, 12, 1), d(2026, 12, 6));
        assert!(m.starts_with("<big>2026 December</big>"));
        assert!(m.contains(&format!("<span color='{TODAY}'><b><u> 6</u></b></span>")));
        // Dec 2026 starts on Tuesday: 5 rows of weeks.
        assert_eq!(m.matches("<b>W").count(), 5);
        assert!(m.contains("W49"), "week of Mon Nov 30 is ISO 49");
    }

    #[test]
    fn calendar_every_month_has_all_days() {
        let today = d(2026, 1, 1);
        for off in 0..24 {
            let first = month_start(today, off);
            let m = calendar_markup(first, today);
            let last =
                (first + ChronoDuration::days(31)).with_day(1).unwrap() - ChronoDuration::days(1);
            assert!(
                m.contains(&format!("<b>{:2}</b>", last.day())),
                "{first}: missing day {}",
                last.day()
            );
        }
    }
}
