use crate::modules::ui;
use crate::runtime;
use gtk4::prelude::*;
use serde::Deserialize;
use std::time::Duration;

const TOKEN: &str = "eede2aac49a4b420091a181c837a32f7609022dc";
const CITY: &str = "Murcia";
const UPDATE_INTERVAL_MINS: u64 = 30; // AQI does not change fast.

#[derive(Deserialize)]
struct WaqiResponse {
    status: String,
    data: Option<WaqiData>,
}

#[derive(Deserialize)]
struct WaqiData {
    aqi: i32,
}

#[derive(Deserialize)]
struct MozillaLoc {
    location: LatLng,
}

#[derive(Deserialize)]
struct LatLng {
    lat: f64,
    lng: f64,
}

fn get_icon(aqi: i32) -> &'static str {
    match aqi {
        0..=99 => "",
        100..=149 => "",
        150..=199 => "",
        200..=299 => "",
        _ => "",
    }
}

async fn fetch_aqi(client: &reqwest::Client) -> String {
    // 1. Determine URL (City vs Geolocation)
    let url = if !CITY.is_empty() {
        format!("https://api.waqi.info/feed/{}/?token={}", CITY, TOKEN)
    } else {
        let loc_req = client
            .get("https://location.services.mozilla.com/v1/geolocate?key=geoclue")
            .send()
            .await;

        if let Ok(resp) = loc_req {
            if let Ok(loc) = resp.json::<MozillaLoc>().await {
                format!(
                    "https://api.waqi.info/feed/geo:{};{}/?token={}",
                    loc.location.lat, loc.location.lng, TOKEN
                )
            } else {
                return " LocErr".to_string();
            }
        } else {
            return " NetErr".to_string();
        }
    };

    // 2. Fetch AQI
    if let Ok(resp) = client.get(url).send().await
        && let Ok(json) = resp.json::<WaqiResponse>().await
        && json.status == "ok"
        && let Some(data) = json.data
    {
        return format!("{}  {}", get_icon(data.aqi), data.aqi);
    }

    " Error".to_string()
}

pub fn start() -> tokio::sync::watch::Receiver<String> {
    let (tx, rx) = tokio::sync::watch::channel(" ...".to_string());
    runtime::handle().spawn(async move {
        let client = reqwest::Client::new();
        loop {
            ui::publish(&tx, fetch_aqi(&client).await);
            tokio::select! {
                _ = tx.closed() => break,
                _ = tokio::time::sleep(Duration::from_secs(UPDATE_INTERVAL_MINS * 60)) => {}
            }
        }
    });
    rx
}

pub fn init(container: &gtk4::Box, state: &tokio::sync::watch::Receiver<String>) {
    let (button, label) = ui::label_button("");
    container.append(&button);
    ui::bind(&label, state, |label, text| label.set_label(text));
}
