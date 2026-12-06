//! Claude usage: how much of the 5-hour and the weekly limit is spent.
//!
//! Reads the cache the Claude Code status line already writes
//! (`$XDG_CACHE_HOME/claude-status/cache.json`) instead of calling the API:
//! no credentials, no extra traffic, no risk of a rate-limit lockout. The
//! file stops changing when Claude Code is closed, which is also when usage
//! stops growing; a window whose reset time has passed reads as 0 %.
use crate::modules::{glow, ui};
use chrono::{DateTime, Local, Utc};
use gtk4::prelude::*;
use serde::Deserialize;
use std::path::PathBuf;
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    /// Spent share, 0-100 (can pass 100 with overage).
    pub used: f64,
    pub resets_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Usage {
    pub plan: String,
    pub five_hour: Option<Window>,
    pub seven_day: Option<Window>,
}

#[derive(Deserialize)]
struct RawWindow {
    utilization: Option<f64>,
    used_percentage: Option<f64>,
    resets_at: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct RawUsage {
    five_hour: Option<RawWindow>,
    seven_day: Option<RawWindow>,
}

#[derive(Deserialize)]
struct RawCache {
    #[serde(default)]
    plan: String,
    usage: Option<RawUsage>,
}

fn parse_time(v: &serde_json::Value) -> Option<DateTime<Utc>> {
    match v {
        serde_json::Value::String(s) => DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|t| t.with_timezone(&Utc)),
        serde_json::Value::Number(n) => {
            let n = n.as_f64()?;
            // Above ~1e11 a unix time can only be milliseconds (year 5138+ in seconds).
            let secs = if n.abs() > 1e11 { n / 1000.0 } else { n };
            DateTime::from_timestamp(secs as i64, 0)
        }
        _ => None,
    }
}

fn window(raw: Option<RawWindow>, now: DateTime<Utc>) -> Option<Window> {
    let raw = raw?;
    let used = raw.used_percentage.or(raw.utilization)?;
    if !(0.0..=150.0).contains(&used) {
        return None;
    }
    let resets_at = raw.resets_at.as_ref().and_then(parse_time);
    // The cache is not rewritten while Claude Code is closed: once the reset
    // time has gone by, the window is empty again whatever the file says.
    match resets_at {
        // Its reset time is gone too: showing it would read "resets" in the past.
        Some(t) if t <= now => Some(Window {
            used: 0.0,
            resets_at: None,
        }),
        _ => Some(Window { used, resets_at }),
    }
}

/// Usage from the status line cache, or `None` if it holds no limits.
pub fn parse(json: &str, now: DateTime<Utc>) -> Option<Usage> {
    let raw: RawCache = serde_json::from_str(json).ok()?;
    let usage = raw.usage?;
    let out = Usage {
        plan: raw.plan,
        five_hour: window(usage.five_hour, now),
        seven_day: window(usage.seven_day, now),
    };
    (out.five_hour.is_some() || out.seven_day.is_some()).then_some(out)
}

/// The tighter of the two windows, which is the one that would stop you.
pub fn worst(u: &Usage) -> f64 {
    [&u.five_hour, &u.seven_day]
        .iter()
        .filter_map(|w| w.as_ref().map(|w| w.used))
        .fold(0.0, f64::max)
}

fn pct(w: &Option<Window>) -> String {
    w.as_ref()
        .map(|w| format!("{}%", w.used.round()))
        .unwrap_or_else(|| "–".into())
}

/// Bar label: a heat-coloured mark, the weekly share and the 5 h share dimmed.
pub fn view(u: &Usage) -> String {
    let color = glow::hex(glow::heat(worst(u) / 100.0));
    format!(
        "<span foreground='{color}'>\u{f069}</span> <span foreground='#8b8ba3'>7d</span> {}  <span foreground='#8b8ba3'>5h {}</span>",
        pct(&u.seven_day),
        pct(&u.five_hour),
    )
}

fn reset_text(w: &Window, now: DateTime<Utc>) -> String {
    let Some(t) = w.resets_at else {
        return String::new();
    };
    let local = t.with_timezone(&Local);
    let same_day = local.date_naive() == now.with_timezone(&Local).date_naive();
    let when = if same_day {
        local.format("%H:%M")
    } else {
        local.format("%a %H:%M")
    };
    format!(" · resets {when}")
}

pub fn tooltip(u: &Usage, now: DateTime<Utc>) -> String {
    let line = |name: &str, w: &Option<Window>| match w {
        Some(w) => format!("{name}: {}%{}", w.used.round(), reset_text(w, now)),
        None => format!("{name}: –"),
    };
    let title = if u.plan.is_empty() {
        "Claude".to_string()
    } else {
        format!("Claude {}", u.plan)
    };
    format!(
        "{title}\n{}\n{}",
        line("5 hours", &u.five_hour),
        line("Week", &u.seven_day)
    )
}

fn cache_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    Some(base.join("claude-status").join("cache.json"))
}

pub fn init(container: &gtk4::Box) {
    let meter = glow::Meter::new(28);
    let label = gtk4::Label::new(None);
    label.set_use_markup(true);
    let btn = ui::empty_button();
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    row.append(&label);
    meter.area.set_margin_start(7);
    row.append(&meter.area);
    btn.set_child(Some(&row));
    btn.set_widget_name("claude");
    btn.set_visible(false);
    btn.connect_clicked(|_| ui::spawn_sh("xdg-open https://claude.ai/settings/usage"));
    container.append(&btn);

    let Some(path) = cache_path() else {
        return;
    };
    let mut cache = String::new();
    let mut tip = String::new();
    let mut update = move || {
        let now = Utc::now();
        let usage = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| parse(&s, now));
        let Some(u) = usage else {
            btn.set_visible(false);
            return;
        };
        btn.set_visible(true);
        let weekly = u.seven_day.as_ref().map(|w| w.used).unwrap_or(0.0);
        meter.set_color(glow::heat(worst(&u) / 100.0));
        meter.set(0.0, weekly.min(100.0));
        let t = tooltip(&u, now);
        if t != tip {
            btn.set_tooltip_text(Some(&t));
            tip = t;
        }
        ui::set_markup(&label, &mut cache, view(&u));
    };
    update();
    glib::timeout_add_local(EVERY, move || {
        update();
        glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    const CACHE: &str = r#"{"timestamp": 1796596474.8, "line": "x",
        "usage": {"five_hour": {"utilization": 6.0, "resets_at": "2026-12-07T03:10:00+00:00"},
                  "seven_day": {"utilization": 37.0, "resets_at": "2026-12-10T04:00:00+00:00"}},
        "plan": "Max 5x"}"#;

    #[test]
    fn parses_status_line_cache() {
        let u = parse(CACHE, at("2026-12-06T22:00:00Z")).unwrap();
        assert_eq!(u.plan, "Max 5x");
        assert_eq!(u.five_hour.as_ref().unwrap().used, 6.0);
        assert_eq!(u.seven_day.as_ref().unwrap().used, 37.0);
        assert_eq!(worst(&u), 37.0);
    }

    #[test]
    fn window_past_its_reset_reads_empty() {
        let u = parse(CACHE, at("2026-12-07T04:00:00Z")).unwrap();
        let five = u.five_hour.unwrap();
        assert_eq!(five.used, 0.0, "5 h window reset at 03:10");
        assert_eq!(five.resets_at, None, "no reset time in the past");
        assert_eq!(u.seven_day.unwrap().used, 37.0);
    }

    #[test]
    fn accepts_used_percentage_and_unix_reset() {
        let json = r#"{"usage": {"five_hour": {"used_percentage": 1.0, "resets_at": 1796700000}}}"#;
        let u = parse(json, at("2026-12-06T22:00:00Z")).unwrap();
        let w = u.five_hour.unwrap();
        assert_eq!(w.used, 1.0, "1 % is 1 %, not a full fraction");
        assert_eq!(w.resets_at.unwrap().timestamp(), 1796700000);
        assert!(u.seven_day.is_none());
    }

    #[test]
    fn millisecond_reset_is_read_as_such() {
        let json = r#"{"usage": {"five_hour": {"utilization": 9, "resets_at": 1796700000000}}}"#;
        let u = parse(json, at("2026-12-06T22:00:00Z")).unwrap();
        assert_eq!(
            u.five_hour.unwrap().resets_at.unwrap().timestamp(),
            1796700000
        );
        // And once that time has passed the window reads as reset.
        let u = parse(json, at("2026-12-31T00:00:00Z")).unwrap();
        assert_eq!(u.five_hour.unwrap().used, 0.0);
    }

    #[test]
    fn rejects_caches_without_limits() {
        let now = at("2026-12-06T22:00:00Z");
        assert!(parse(r#"{"line": "only text"}"#, now).is_none());
        assert!(parse(r#"{"usage": {}}"#, now).is_none());
        assert!(parse(r#"{"usage": {"five_hour": {"utilization": 900}}}"#, now).is_none());
        assert!(parse("not json", now).is_none());
    }

    #[test]
    fn view_and_tooltip() {
        let u = parse(CACHE, at("2026-12-06T22:00:00Z")).unwrap();
        let v = view(&u);
        assert!(v.contains("7d</span> 37%"), "{v}");
        assert!(v.contains("5h 6%"), "{v}");
        let t = tooltip(&u, at("2026-12-06T22:00:00Z"));
        assert!(t.starts_with("Claude Max 5x\n5 hours: 6% · resets "), "{t}");
        assert!(t.contains("\nWeek: 37% · resets "), "{t}");
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        fn reset() -> impl Strategy<Value = String> {
            prop_oneof![
                Just("null".to_string()),
                (-4_000_000_000i64..4_000_000_000).prop_map(|s| s.to_string()),
                (0i64..4_000_000_000_000).prop_map(|ms| ms.to_string()),
                (1_700_000_000i64..1_900_000_000).prop_map(|s| {
                    format!(
                        "\"{}\"",
                        DateTime::from_timestamp(s, 0).unwrap().to_rfc3339()
                    )
                }),
                "[a-z0-9:+-]{0,12}".prop_map(|s| format!("\"{s}\"")),
            ]
        }

        proptest! {
            #[test]
            fn any_text_never_panics(text in ".{0,200}") {
                let _ = parse(&text, Utc::now());
            }

            #[test]
            fn usage_rules_hold(
                used in -50.0f64..400.0,
                key in prop_oneof![Just("utilization"), Just("used_percentage")],
                reset in reset(),
                now_s in 1_700_000_000i64..1_900_000_000,
            ) {
                let now = DateTime::from_timestamp(now_s, 0).unwrap();
                let json = format!(
                    r#"{{"usage": {{"five_hour": {{"{key}": {used}, "resets_at": {reset}}}}}}}"#
                );
                let parsed = parse(&json, now);
                if !(0.0..=150.0).contains(&used) {
                    prop_assert!(parsed.is_none(), "implausible {used} accepted");
                    return Ok(());
                }
                let w = parsed.unwrap().five_hour.unwrap();
                // serde_json may round the last bit of a long decimal.
                let same = |a: f64| (a - used).abs() < 1e-9;
                prop_assert!((0.0..=150.0).contains(&w.used));
                match w.resets_at {
                    // A reset still shown is always in the future.
                    Some(t) => {
                        prop_assert!(t > now);
                        prop_assert!(same(w.used));
                    }
                    None => prop_assert!(same(w.used) || w.used == 0.0),
                }
            }
        }
    }
}
