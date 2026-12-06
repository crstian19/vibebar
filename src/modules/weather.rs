//! Weather from wttr.in, ported from the old waybar-wttr.py: feels-like
//! temperature in the bar, three-day forecast in the tooltip. Hourly.
use crate::modules::ui;
use crate::runtime;
use chrono::Timelike;
use gtk4::prelude::*;
use serde_json::Value;
use std::time::Duration;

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

pub fn init(container: &gtk4::Box) {
    let (btn, label) = ui::label_button("");
    btn.set_widget_name("custom-weather");
    btn.set_visible(false);
    container.append(&btn);

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(String, String)>();
    glib::MainContext::default().spawn_local(async move {
        while let Some((text, tip)) = rx.recv().await {
            btn.set_visible(true);
            label.set_label(&text);
            btn.set_tooltip_markup(Some(&tip));
        }
    });

    runtime::handle().spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default();
        loop {
            let got = match client.get(URL).send().await {
                Ok(resp) => resp.json::<Value>().await.ok(),
                Err(_) => None,
            }
            .and_then(|w| view(&w, chrono::Local::now().hour()));
            let wait = match got {
                Some(v) => {
                    if tx.send(v).is_err() {
                        break;
                    }
                    EVERY
                }
                None => RETRY,
            };
            tokio::time::sleep(wait).await;
        }
    });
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
    fn view_rejects_bad_json() {
        assert!(view(&serde_json::json!({"error": "x"}), 0).is_none());
    }
}
