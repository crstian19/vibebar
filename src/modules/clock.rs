use super::ui;
use chrono::{Datelike, Local, NaiveDate};
use gtk4::prelude::*;
use gtk4::{EventControllerMotion, Label, Popover, PositionType};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;
use tokio::sync::watch;

pub type Clock = watch::Receiver<(String, NaiveDate)>;

fn timestamp() -> (String, NaiveDate) {
    let now = Local::now();
    (
        format!("  {}", now.format("%a %d %b %H:%M")),
        now.date_naive(),
    )
}

pub fn start() -> Clock {
    let (tx, rx) = watch::channel(timestamp());
    glib::MainContext::default().spawn_local(async move {
        while !tx.is_closed() {
            let ms = 60_000 - Local::now().timestamp_millis().rem_euclid(60_000);
            glib::timeout_future(Duration::from_millis(ms as u64)).await;
            ui::publish(&tx, timestamp());
        }
    });
    rx
}

pub fn init(container: &gtk4::Box, clock: &Clock) {
    let button = ui::button("");
    button.set_has_frame(false);
    container.append(&button);
    let popover = Popover::builder()
        .css_classes(["standard-popover", "calendar-popover"])
        .position(PositionType::Top)
        .autohide(false)
        .has_arrow(false)
        .build();
    popover.set_parent(&button);
    let calendar = Label::new(None);
    calendar.set_widget_name("popover-label");
    popover.set_child(Some(&calendar));
    let date = Rc::new(Cell::new(None));
    let update_calendar = move |today| {
        if date.replace(Some(today)) != Some(today) {
            calendar.set_markup(&get_calendar_markup(today));
        }
    };

    let motion = EventControllerMotion::new();
    let popup = popover.clone();
    let on_enter = update_calendar.clone();
    motion.connect_enter(move |_, _, _| {
        on_enter(Local::now().date_naive());
        popup.popup();
    });
    let popup = popover.clone();
    motion.connect_leave(move |_| popup.popdown());
    button.add_controller(motion);
    ui::bind(&button, clock, move |button, (text, date)| {
        button.set_label(text);
        if popover.is_visible() {
            update_calendar(*date);
        }
    });
}

fn get_calendar_markup(now: NaiveDate) -> String {
    let year = now.year();

    let mut full_markup = String::from("<tt>");

    for row in 0..4 {
        let mut lines = vec![String::new(); 9];

        for col in 0..3 {
            let month = (row * 3 + col + 1) as u32;
            let month_date = NaiveDate::from_ymd_opt(year, month, 1).unwrap();
            let month_name = month_date.format("%B").to_string();

            lines[0].push_str(&format!("{:^20}  ", month_name));

            lines[1].push_str("<span color='#707070'>Mo Tu We Th Fr Sa Su</span>  ");

            let weekday = month_date.weekday().num_days_from_monday();
            let days_in_month = get_days_in_month(year, month);

            let mut current_day = 1;
            for week in 0..6 {
                let line_idx = week + 2;
                for d in 0..7 {
                    if (week == 0 && d < weekday) || current_day > days_in_month {
                        lines[line_idx].push_str("   ");
                    } else {
                        let day_str = if month == now.month() && current_day == now.day() {
                            format!(
                                "<span background='#dedede' color='#101010'>{:2}</span> ",
                                current_day
                            )
                        } else {
                            format!("{:2} ", current_day)
                        };
                        lines[line_idx].push_str(&day_str);
                        current_day += 1;
                    }
                }
                lines[line_idx].push(' ');
            }
        }

        for line in lines {
            if !line.trim().is_empty() {
                full_markup.push_str(&line);
                full_markup.push('\n');
            }
        }
        full_markup.push('\n');
    }

    full_markup.push_str("</tt>");
    full_markup
}

fn get_days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}
