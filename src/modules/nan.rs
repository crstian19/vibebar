//! NaN (nan.builders) credits for the usage card: how much of the month is spent.
//!
//! Asks `api.nan.builders/v1/usage` every 5 minutes with the key oh-my-pi
//! already holds (`~/.omp/agent/models.yml`, the provider whose baseUrl is
//! api.nan.builders). The share is of the personal budget set in herdr's
//! usage-limits mod when there is one, else of the plan's allowance. The key
//! is never logged.
use crate::runtime;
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
    pub period_start: Option<String>,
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

pub fn amount(v: f64) -> String {
    if v >= 1000.0 {
        format!("{:.1}k", v / 1000.0)
    } else {
        format!("{}", v.round())
    }
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn read_key() -> Option<String> {
    let yaml = std::fs::read_to_string(home()?.join(".omp/agent/models.yml")).ok()?;
    resolve_key(&omp_key(&yaml)?, |name| std::env::var(name).ok())
}

/// Like omp, an apiKey that names a set environment variable means that
/// variable's value. A name whose variable is not set is never sent as if it
/// were the key.
pub fn resolve_key(raw: &str, env: impl Fn(&str) -> Option<String>) -> Option<String> {
    if let Some(value) = env(raw).map(|v| v.trim().to_string())
        && !value.is_empty()
    {
        return Some(value).filter(|k| valid_key(k));
    }
    let env_name = raw
        .chars()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && raw.starts_with(|c: char| c.is_ascii_uppercase() || c == '_');
    (!env_name && valid_key(raw)).then(|| raw.to_string())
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

/// No item on the bar: NaN only shows in the usage card (hover over Claude).
pub fn init(card: std::rc::Rc<crate::modules::usage_card::UsageCard>) {
    let Some(key) = read_key() else {
        return;
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Result<Credits, String>>();
    glib::MainContext::default().spawn_local(async move {
        let mut last: Option<Credits> = None;
        while let Some(res) = rx.recv().await {
            let budget = read_budget();
            match res {
                Ok(c) => {
                    card.set_nan(&c, budget, None);
                    last = Some(c);
                }
                // Keep the last reading on screen and say why it is not fresh;
                // with no reading yet, still say what went wrong.
                Err(why) => match &last {
                    Some(c) => card.set_nan(c, budget, Some(&why)),
                    None => card.set_nan_error(&why),
                },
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
    fn resolve_key_cases() {
        let env = |name: &str| match name {
            "NAN_API_KEY" => Some("sk-nan_fromenv".to_string()),
            "EMPTY_KEY" => Some(String::new()),
            _ => None,
        };
        let cases = [
            ("literal key", "sk-nan_123", Some("sk-nan_123")),
            (
                "env var name is resolved",
                "NAN_API_KEY",
                Some("sk-nan_fromenv"),
            ),
            ("unset env var name is not sent", "MISSING_KEY", None),
            ("empty env var is not sent", "EMPTY_KEY", None),
            ("bad characters", "sk nan", None),
        ];
        for (name, raw, want) in cases {
            assert_eq!(resolve_key(raw, env).as_deref(), want, "{name}");
        }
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
