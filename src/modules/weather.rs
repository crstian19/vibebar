//! Weather from wttr.in, ported from the old waybar-wttr.py: feels-like
//! temperature in the bar, three-day forecast in the tooltip. Hourly.
use crate::modules::ui;
use crate::runtime;
use chrono::Timelike;
use gtk4::prelude::*;
use serde_json::Value;
use std::time::Duration;
use tokio::sync::watch;

const URL: &str = "https://wttr.in/Murcia?format=j1";
const EVERY: Duration = Duration::from_secs(3600);
const RETRY: Duration = Duration::from_secs(300);

pub fn weather_icon(code: &str) -> &'static str {
    match code {
        "113" => "☀️",
        "116" => "⛅️",
        "119" | "122" => "☁️",
        "143" | "248" | "260" => "🌫",
        "176" | "263" | "266" | "293" | "296" | "353" => "🌦",
        "179" | "182" | "185" | "281" | "284" | "299" | "302" | "305" | "308" | "311" | "314"
        | "317" | "350" | "356" | "359" | "362" | "365" | "374" | "377" => "🌧",
        "200" | "386" | "392" => "⛈",
        "227" | "320" | "323" | "326" | "368" => "🌨",
        "230" | "329" | "332" | "335" | "338" | "371" | "395" => "❄️",
        "389" => "🌩",
        _ => "",
    }
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn desc(v: &Value) -> &str {
    v.get("weatherDesc")
        .and_then(|d| d.get(0))
        .map(|d| s(d, "value"))
        .unwrap_or("")
}

/// "0" → "00", "300" → "03", "1200" → "12", like format_time() in the script.
pub fn format_time(t: &str) -> String {
    format!("{:0>2}", t.replace("00", ""))
}

fn chances(hour: &Value) -> String {
    const NAMES: [(&str, &str); 8] = [
        ("chanceoffog", "Fog"),
        ("chanceoffrost", "Frost"),
        ("chanceofovercast", "Overcast"),
        ("chanceofrain", "Rain"),
        ("chanceofsnow", "Snow"),
        ("chanceofsunshine", "Sunshine"),
        ("chanceofthunder", "Thunder"),
        ("chanceofwindy", "Wind"),
    ];
    NAMES
        .iter()
        .filter_map(|(k, name)| {
            let v = s(hour, k);
            (v.parse::<i32>().unwrap_or(0) > 0).then(|| format!("{name} {v}%"))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// (text, tooltip markup) from the wttr.in j1 JSON. `now_hour` drops past hours of today.
pub fn view(w: &Value, now_hour: u32) -> Option<(String, String)> {
    let cur = w.get("current_condition")?.get(0)?;
    let text = format!(
        "{} {}°",
        weather_icon(s(cur, "weatherCode")),
        s(cur, "FeelsLikeC")
    );
    let esc = ui::escape;
    let mut tip = format!(
        "<b>{} {}°</b>\nFeels like: {}°\nWind: {}Km/h\nHumidity: {}%\n",
        esc(desc(cur)),
        s(cur, "temp_C"),
        s(cur, "FeelsLikeC"),
        s(cur, "windspeedKmph"),
        s(cur, "humidity"),
    );
    for (i, day) in w.get("weather")?.as_array()?.iter().enumerate() {
        tip.push_str("\n<b>");
        match i {
            0 => tip.push_str("Today, "),
            1 => tip.push_str("Tomorrow, "),
            _ => {}
        }
        tip.push_str(&format!("{}</b>\n", s(day, "date")));
        let astro = day
            .get("astronomy")
            .and_then(|a| a.get(0))
            .unwrap_or(&Value::Null);
        tip.push_str(&format!(
            "⬆️ {}° ⬇️ {}° 🌅 {} 🌇 {}\n",
            s(day, "maxtempC"),
            s(day, "mintempC"),
            s(astro, "sunrise"),
            s(astro, "sunset")
        ));
        for hour in day
            .get("hourly")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let h = format_time(s(hour, "time"));
            if i == 0 && h.parse::<i64>().unwrap_or(0) < now_hour as i64 - 2 {
                continue;
            }
            tip.push_str(&format!(
                "{} {} {:<3} {}, {}\n",
                h,
                weather_icon(s(hour, "weatherCode")),
                format!("{}°", s(hour, "FeelsLikeC")),
                esc(desc(hour)),
                chances(hour)
            ));
        }
    }
    Some((text, tip.trim_end().to_string()))
}

/// The last reply, shared by every output.
pub type State = watch::Receiver<Option<Value>>;

pub struct Day {
    pub name: String,
    pub icon: &'static str,
    pub max: String,
    pub min: String,
}

pub struct Summary {
    pub icon: &'static str,
    pub temp: String,
    pub feels: String,
    pub desc: String,
    pub days: Vec<Day>,
}

/// What the dashboard shows. A day's icon is the one of its midday.
pub fn summary(w: &Value) -> Option<Summary> {
    let cur = w.get("current_condition")?.get(0)?;
    let days = w.get("weather")?.as_array()?;
    let days = days
        .iter()
        .map(|day| {
            let noon = day
                .get("hourly")
                .and_then(Value::as_array)
                .and_then(|h| h.iter().find(|h| s(h, "time") == "1200"))
                .unwrap_or(&Value::Null);
            let date = s(day, "date");
            Day {
                name: chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
                    .map_or_else(|_| date.to_string(), |d| d.format("%a").to_string()),
                icon: weather_icon(s(noon, "weatherCode")),
                max: s(day, "maxtempC").to_string(),
                min: s(day, "mintempC").to_string(),
            }
        })
        .collect();
    Some(Summary {
        icon: weather_icon(s(cur, "weatherCode")),
        temp: s(cur, "temp_C").to_string(),
        feels: s(cur, "FeelsLikeC").to_string(),
        desc: desc(cur).trim().to_string(),
        days,
    })
}

pub fn init(container: &gtk4::Box, state: &State) {
    let (btn, label) = ui::label_button("");
    btn.set_widget_name("custom-weather");
    container.append(&btn);
    ui::bind(&btn, state, move |btn, data| {
        let shown = data
            .as_ref()
            .and_then(|w| view(w, chrono::Local::now().hour()));
        btn.set_visible(shown.is_some());
        if let Some((text, tip)) = shown {
            label.set_label(&text);
            btn.set_tooltip_markup(Some(&tip));
        }
    });
}

pub fn start() -> State {
    let (tx, rx) = watch::channel(None);
    runtime::handle().spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default();
        while !tx.is_closed() {
            let got = match client.get(URL).send().await {
                Ok(resp) => resp.json::<Value>().await.ok(),
                Err(_) => None,
            }
            .filter(|w| summary(w).is_some());
            let wait = if got.is_some() { EVERY } else { RETRY };
            if got.is_some() {
                tx.send_replace(got);
            }
            tokio::time::sleep(wait).await;
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_time_cases() {
        for (input, want) in [("0", "00"), ("300", "03"), ("1200", "12"), ("2100", "21")] {
            assert_eq!(format_time(input), want, "{input}");
        }
    }

    #[test]
    fn view_builds_text_and_skips_past_hours() {
        let w = serde_json::json!({
            "current_condition": [{"weatherCode": "113", "FeelsLikeC": "8", "temp_C": "9",
                "windspeedKmph": "5", "humidity": "70", "weatherDesc": [{"value": "Sunny & clear"}]}],
            "weather": [{"date": "2026-12-06", "maxtempC": "16", "mintempC": "5",
                "astronomy": [{"sunrise": "07:58 AM", "sunset": "05:41 PM"}],
                "hourly": [
                    {"time": "0", "weatherCode": "113", "FeelsLikeC": "4", "weatherDesc": [{"value": "Clear"}], "chanceofrain": "0"},
                    {"time": "2100", "weatherCode": "116", "FeelsLikeC": "7", "weatherDesc": [{"value": "Cloudy"}], "chanceofrain": "20"}
                ]}]
        });
        let (text, tip) = view(&w, 12).unwrap();
        assert_eq!(text, "☀️ 8°");
        assert!(
            tip.starts_with("<b>Sunny &amp; clear 9°</b>"),
            "description is escaped"
        );
        assert!(tip.contains("Today, 2026-12-06"));
        assert!(!tip.contains("00 ☀️"), "past hour of today is dropped");
        assert!(tip.contains("21 ⛅️ 7°  Cloudy, Rain 20%"));
    }

    #[test]
    fn summary_takes_the_midday_icon() {
        let w = serde_json::json!({
            "current_condition": [{"weatherCode": "113", "FeelsLikeC": "7", "temp_C": "9",
                "weatherDesc": [{"value": "Clear "}]}],
            "weather": [{"date": "2026-12-16", "maxtempC": "16", "mintempC": "5",
                "hourly": [{"time": "0", "weatherCode": "113"}, {"time": "1200", "weatherCode": "122"}]},
                {"date": "bad", "maxtempC": "1", "mintempC": "0"}]
        });
        let s = summary(&w).unwrap();
        assert_eq!(
            (s.temp.as_str(), s.feels.as_str(), s.desc.as_str()),
            ("9", "7", "Clear")
        );
        assert_eq!((s.days[0].name.as_str(), s.days[0].icon), ("Wed", "☁️"));
        assert_eq!((s.days[1].name.as_str(), s.days[1].icon), ("bad", ""));
        assert!(summary(&serde_json::json!({"error": "x"})).is_none());
    }

    #[test]
    fn view_rejects_bad_json() {
        assert!(view(&serde_json::json!({"error": "x"}), 0).is_none());
    }
}
