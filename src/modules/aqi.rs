use crate::modules::ui;
use crate::runtime;
use gtk4::glib;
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

/// Same thresholds and glyphs as the old info-airqualityindex.sh.
fn get_icon(aqi: i32) -> char {
    match aqi {
        ..50 => '\u{f06c}',
        50..100 => '\u{e063}',
        100..150 => '\u{f714}',
        _ => '\u{f7ba}',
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
        let color = match data.aqi {
            ..50 => "#a6e3a1",
            50..100 => "#f9e2af",
            _ => "#ff4fa3",
        };
        return format!(
            "<span foreground='{color}'>{}</span> {}",
            get_icon(data.aqi),
            data.aqi
        );
    }

    " Error".to_string()
}

pub fn init(container: &gtk4::Box) {
    let (button, label) = ui::markup_button("");
    container.append(&button);

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    // UI Listener: Receives updates from the background thread
    let label = label.clone();
    glib::MainContext::default().spawn_local(async move {
        let mut last_label = String::new();
        while let Some(text) = rx.recv().await {
            ui::set_markup(&label, &mut last_label, text);
        }
    });

    // Background Worker: Handles networking and timing on the shared runtime.
    // A single reqwest::Client is reused across fetches for connection pooling.
    let client = reqwest::Client::new();
    runtime::handle().spawn(async move {
        loop {
            let display_text = fetch_aqi(&client).await;
            let _ = tx.send(display_text);

            // Sleep for the interval
            tokio::time::sleep(Duration::from_secs(UPDATE_INTERVAL_MINS * 60)).await;
        }
    });
}
