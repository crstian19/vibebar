//! NaN (nan.builders) credits: how much of the month is spent.
//!
//! Asks `api.nan.builders/v1/usage` every 5 minutes with the key oh-my-pi
//! already holds (`~/.omp/agent/models.yml`, the provider whose baseUrl is
//! api.nan.builders). The share is of the personal budget set in herdr's
//! usage-limits mod when there is one, else of the plan's allowance. The key
//! is never logged.
use crate::modules::{glow, ui};
use crate::runtime;
use chrono::{DateTime, Local};
use gtk4::prelude::*;
use serde::Deserialize;
use std::path::PathBuf;
use std::time::Duration;

const URL: &str = "https://api.nan.builders/v1/usage";
const EVERY: Duration = Duration::from_secs(300);
const RETRY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Credits {
    pub used: f64,
    pub allowance: f64,
    #[serde(default)]
    pub period_end: Option<String>,
    #[serde(default)]
    pub frozen: bool,
}

/// The `credits` block of a usage reply, if it is a credit-billed account.
pub fn parse_credits(json: &str) -> Option<Credits> {
    #[derive(Deserialize)]
    struct Reply {
        credits: Option<Credits>,
    }
    let c = serde_json::from_str::<Reply>(json).ok()?.credits?;
    let ok = |v: f64| v.is_finite() && v >= 0.0;
    (ok(c.used) && ok(c.allowance) && c.allowance > 0.0).then_some(c)
}

/// The apiKey of the provider in omp's models.yml whose baseUrl is NaN's.
/// A tiny scan of the known layout, like herdr's helper, not a YAML parser.
pub fn omp_key(yaml: &str) -> Option<String> {
    let (mut nan, mut key) = (false, None::<String>);
    for line in yaml.lines().chain(std::iter::once("end:")) {
        let indent = line.len() - line.trim_start().len();
        if !line.trim().is_empty() && indent <= 2 {
            // A new provider (or section) starts: settle the previous one.
            if nan && key.is_some() {
                return key;
            }
            (nan, key) = (false, None);
        } else if indent == 4 {
            let t = line.trim();
            if let Some(v) = t.strip_prefix("baseUrl:") {
                nan = v.contains("api.nan.builders");
            } else if let Some(v) = t.strip_prefix("apiKey:") {
                key = Some(v.trim().trim_matches(['"', '\'']).to_string());
            }
        }
    }
    None
}

/// Only plain token characters: anything else is not a key we send.
fn valid_key(k: &str) -> bool {
    !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// The NaN budget set in herdr's usage-limits mod, if any.
pub fn herdr_budget(shared_json: &str) -> Option<f64> {
    let v: serde_json::Value = serde_json::from_str(shared_json).ok()?;
    let b = v
        .get("usage-limits.prefs")?
        .get("budgets")?
        .get("nan")?
        .as_f64()?;
    (b.is_finite() && b > 0.0).then_some(b)
}

/// Spent share of the budget (or the allowance without one), 0-100.
pub fn share(c: &Credits, budget: Option<f64>) -> f64 {
    let of = budget.unwrap_or(c.allowance);
    (c.used / of * 100.0).clamp(0.0, 100.0)
}

fn amount(v: f64) -> String {
    if v >= 1000.0 {
        format!("{:.1}k", v / 1000.0)
    } else {
        format!("{}", v.round())
    }
}

pub fn view(c: &Credits, budget: Option<f64>) -> String {
    let pct = share(c, budget);
    let color = if c.frozen {
        "#ff4fa3".to_string()
    } else {
        glow::hex(glow::heat(pct / 100.0))
    };
    format!(
        "<span foreground='{color}'><b>NaN</b></span> {}%  <span foreground='#8b8ba3'>{}</span>",
        pct.round(),
        amount(c.used)
    )
}

pub fn tooltip(c: &Credits, budget: Option<f64>) -> String {
    let mut out = format!("NaN: {} of {} credits", amount(c.used), amount(c.allowance));
    if let Some(b) = budget {
        out += &format!("\nBudget {}: {}%", amount(b), share(c, Some(b)).round());
    }
    if let Some(end) = c
        .period_end
        .as_deref()
        .and_then(|e| DateTime::parse_from_rfc3339(e).ok())
    {
        out += &format!(
            "\nRenews {}",
            end.with_timezone(&Local).format("%a %d %b %H:%M")
        );
    }
    if c.frozen {
        out += "\nCredits are frozen";
    }
    out
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn read_key() -> Option<String> {
    let yaml = std::fs::read_to_string(home()?.join(".omp/agent/models.yml")).ok()?;
    omp_key(&yaml).filter(|k| valid_key(k))
}

fn read_budget() -> Option<f64> {
    if let Some(b) = std::env::var("VIBEBAR_NAN_BUDGET")
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|b| b.is_finite() && *b > 0.0)
    {
        return Some(b);
    }
    let json = std::fs::read_to_string(home()?.join(".config/herdr-app/shared.json")).ok()?;
    herdr_budget(&json)
}

async fn fetch(client: &reqwest::Client, key: &str) -> Result<Credits, String> {
    let resp = client
        .get(URL)
        .bearer_auth(key)
        .send()
        .await
        .map_err(|_| "NaN did not answer".to_string())?;
    let status = resp.status();
    if !status.is_success() {
        return Err(match status.as_u16() {
            401 => "NaN rejected the key".into(),
            403 => "This NaN key cannot read usage".into(),
            429 => "NaN is rate limiting usage reads".into(),
            code => format!("NaN answered HTTP {code}"),
        });
    }
    let body = resp
        .text()
        .await
        .map_err(|_| "NaN reply cut short".to_string())?;
    parse_credits(&body).ok_or_else(|| "No credits in NaN's reply".to_string())
}

pub fn init(container: &gtk4::Box) {
    let Some(key) = read_key() else {
        return;
    };
    let label = gtk4::Label::new(None);
    label.set_use_markup(true);
    let meter = glow::Meter::new(28);
    meter.area.set_margin_start(7);
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    row.append(&label);
    row.append(&meter.area);
    let btn = ui::empty_button();
    btn.set_child(Some(&row));
    btn.set_widget_name("nan");
    btn.set_visible(false);
    btn.connect_clicked(|_| ui::spawn_sh("xdg-open https://nan.builders"));
    container.append(&btn);

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Result<Credits, String>>();
    glib::MainContext::default().spawn_local(async move {
        let mut cache = String::new();
        let mut last: Option<Credits> = None;
        while let Some(res) = rx.recv().await {
            let budget = read_budget();
            match res {
                Ok(c) => {
                    btn.set_visible(true);
                    let pct = share(&c, budget);
                    meter.set_color(glow::heat(pct / 100.0));
                    meter.set(0.0, pct);
                    btn.set_tooltip_text(Some(&tooltip(&c, budget)));
                    ui::set_markup(&label, &mut cache, view(&c, budget));
                    last = Some(c);
                }
                // Keep the last reading on screen and say why it is not fresh.
                Err(why) => {
                    if let Some(c) = &last {
                        btn.set_tooltip_text(Some(&format!("{}\n{why}", tooltip(c, budget))));
                    }
                }
            }
        }
    });

    runtime::handle().spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_default();
        loop {
            let res = fetch(&client, &key).await;
            let wait = if res.is_ok() { EVERY } else { RETRY };
            if tx.send(res).is_err() {
                break;
            }
            tokio::time::sleep(wait).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPLY: &str = r#"{"object": "usage.report", "data": [], "has_more": false,
        "credits": {"period_start": "2026-11-17T08:04:11Z", "period_end": "2026-12-17T08:04:11Z",
                    "allowance": 40000, "used": 3232.3, "remaining": 36767.7, "frozen": false}}"#;

    #[test]
    fn parses_credits() {
        let c = parse_credits(REPLY).unwrap();
        assert_eq!(c.used, 3232.3);
        assert_eq!(c.allowance, 40000.0);
        assert!(!c.frozen);
        assert_eq!(c.period_end.as_deref(), Some("2026-12-17T08:04:11Z"));
    }

    #[test]
    fn rejects_non_credit_replies() {
        assert!(parse_credits(r#"{"data": []}"#).is_none());
        assert!(parse_credits(r#"{"credits": {"used": 1, "allowance": 0}}"#).is_none());
        assert!(parse_credits(r#"{"credits": {"used": -1, "allowance": 10}}"#).is_none());
        assert!(parse_credits("<html>502</html>").is_none());
    }

    #[test]
    fn share_uses_budget_first() {
        let c = parse_credits(REPLY).unwrap();
        assert_eq!(share(&c, None).round(), 8.0);
        assert_eq!(share(&c, Some(14000.0)).round(), 23.0);
        assert_eq!(share(&c, Some(1000.0)), 100.0, "clamped");
    }

    #[test]
    fn finds_the_nan_key_only() {
        let yaml = "providers:\n  other:\n    baseUrl: https://api.example.com/v1/\n    apiKey: wrong\n  nanbuilders:\n    baseUrl: https://api.nan.builders/v1/\n    api: openai-completions\n    compat:\n      supportsDeveloperRole: true\n    apiKey: \"sk-nan_123\"\n    discovery:\n      type: x\n  later:\n    apiKey: nope\n";
        assert_eq!(omp_key(yaml).as_deref(), Some("sk-nan_123"));
        let last = "  nanbuilders:\n    apiKey: k1\n    baseUrl: https://api.nan.builders/v1/\n";
        assert_eq!(
            omp_key(last).as_deref(),
            Some("k1"),
            "key before url, at EOF"
        );
        assert_eq!(omp_key("  other:\n    apiKey: x\n"), None);
    }

    #[test]
    fn key_characters() {
        assert!(valid_key("sk-abc_1.2"));
        assert!(!valid_key(""));
        assert!(!valid_key("a b"));
        assert!(!valid_key("$(rm)"));
    }

    #[test]
    fn budget_from_herdr_prefs() {
        let json = r#"{"usage-limits.prefs": {"budgets": {"nan": 14000}}}"#;
        assert_eq!(herdr_budget(json), Some(14000.0));
        assert_eq!(
            herdr_budget(r#"{"usage-limits.prefs": {"budgets": {}}}"#),
            None
        );
        assert_eq!(
            herdr_budget(r#"{"usage-limits.prefs": {"budgets": {"nan": 0}}}"#),
            None
        );
        assert_eq!(herdr_budget("nope"), None);
    }

    #[test]
    fn view_and_tooltip() {
        let c = parse_credits(REPLY).unwrap();
        let v = view(&c, Some(14000.0));
        assert!(v.contains("</span> 23%"), "{v}");
        assert!(v.contains("3.2k"), "{v}");
        let t = tooltip(&c, Some(14000.0));
        assert!(
            t.starts_with("NaN: 3.2k of 40.0k credits\nBudget 14.0k: 23%\nRenews "),
            "{t}"
        );
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn any_text_never_panics(text in ".{0,300}") {
                let _ = parse_credits(&text);
                let _ = omp_key(&text);
                let _ = herdr_budget(&text);
            }

            #[test]
            fn share_stays_in_range(
                used in -1e6f64..1e7,
                allowance in -10.0f64..1e6,
                budget in proptest::option::of(-10.0f64..1e6),
            ) {
                let json = format!(r#"{{"credits": {{"used": {used}, "allowance": {allowance}}}}}"#);
                match parse_credits(&json) {
                    Some(c) => {
                        prop_assert!(used >= 0.0 && allowance > 0.0);
                        let b = budget.filter(|b| *b > 0.0);
                        let s = share(&c, b);
                        prop_assert!((0.0..=100.0).contains(&s));
                    }
                    None => prop_assert!(used < 0.0 || allowance <= 0.0),
                }
            }
        }
    }
}
