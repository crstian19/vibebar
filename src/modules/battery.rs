//! Battery charge, read from sysfs. Present only on machines with a battery:
//! it also decides whether the laptop pill exists at all.
use crate::modules::glow::{self, Meter};
use crate::modules::ui;
use gtk4::prelude::*;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::watch;

const EVERY: Duration = Duration::from_secs(5);
const LOW: u32 = 20;
const CRITICAL: u32 = 10;
/// Catppuccin green, the bar's "on" colour (see the VPN module).
const GREEN: (f64, f64, f64) = (
    0xa6 as f64 / 255.0,
    0xe3 as f64 / 255.0,
    0xa1 as f64 / 255.0,
);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Status {
    Charging,
    Discharging,
    /// On mains without charging: full, or held at a charge limit.
    Plugged,
    Unknown,
}

impl Status {
    fn parse(text: &str) -> Self {
        match text.trim() {
            "Charging" => Self::Charging,
            "Discharging" => Self::Discharging,
            "Full" | "Not charging" => Self::Plugged,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Battery {
    pub percent: u32,
    pub status: Status,
    pub watts: f64,
    /// Minutes to empty (discharging) or to full (charging).
    pub minutes: Option<u32>,
}

/// One pack. Firmware reports either energy (µWh, µW) or charge (µAh, µA);
/// the second kind is converted with the present voltage.
struct Pack {
    percent: f64,
    status: Status,
    now_wh: Option<f64>,
    full_wh: Option<f64>,
    watts: f64,
}

fn number(dir: &Path, file: &str) -> Option<f64> {
    let value: f64 = std::fs::read_to_string(dir.join(file))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    value.is_finite().then_some(value)
}

fn read_pack(dir: &Path) -> Option<Pack> {
    let percent = number(dir, "capacity")?.clamp(0.0, 100.0);
    let status = std::fs::read_to_string(dir.join("status"))
        .map_or(Status::Unknown, |text| Status::parse(&text));
    let volts = number(dir, "voltage_now").map(|v| v / 1e6);
    let wh = |energy: &str, charge: &str| {
        number(dir, energy)
            .map(|v| v / 1e6)
            .or_else(|| Some(number(dir, charge)? / 1e6 * volts?))
            .filter(|v| *v >= 0.0)
    };
    // Some drivers report a negative rate while discharging.
    let watts = wh_rate(dir, volts).unwrap_or(0.0).abs();
    Some(Pack {
        percent,
        status,
        now_wh: wh("energy_now", "charge_now"),
        full_wh: wh("energy_full", "charge_full"),
        watts,
    })
}

fn wh_rate(dir: &Path, volts: Option<f64>) -> Option<f64> {
    number(dir, "power_now")
        .map(|v| v / 1e6)
        .or_else(|| Some(number(dir, "current_now")? / 1e6 * volts?))
}

/// Laptop packs under `<sys>/class/power_supply`. `scope` is "Device" for the
/// batteries of mice, keyboards and headsets, which must not count.
pub fn find(sys: &Path) -> Vec<PathBuf> {
    let mut packs: Vec<PathBuf> = std::fs::read_dir(sys.join("class/power_supply"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|dir| {
            let is = |file: &str, want: &str| {
                std::fs::read_to_string(dir.join(file)).is_ok_and(|text| text.trim() == want)
            };
            is("type", "Battery") && !is("scope", "Device")
        })
        .collect();
    packs.sort();
    packs
}

/// All packs as one battery. A pack that cannot be read is left out.
pub fn read(dirs: &[PathBuf]) -> Option<Battery> {
    let packs: Vec<Pack> = dirs.iter().filter_map(|dir| read_pack(dir)).collect();
    if packs.is_empty() {
        return None;
    }
    let any = |status| packs.iter().any(|p| p.status == status);
    // With two packs one works while the other rests, so activity wins.
    let status = if any(Status::Charging) {
        Status::Charging
    } else if any(Status::Discharging) {
        Status::Discharging
    } else if any(Status::Plugged) {
        Status::Plugged
    } else {
        Status::Unknown
    };
    let total = |f: fn(&Pack) -> Option<f64>| packs.iter().map(f).sum::<Option<f64>>();
    let (now, full) = (total(|p| p.now_wh), total(|p| p.full_wh));
    // One pack: trust the firmware. Several: weigh them by size when known.
    let percent = match (packs.as_slice(), now, full) {
        ([only], _, _) => only.percent,
        (_, Some(now), Some(full)) if full > 0.0 => now / full * 100.0,
        _ => packs.iter().map(|p| p.percent).sum::<f64>() / packs.len() as f64,
    };
    let watts = packs.iter().map(|p| p.watts).sum::<f64>();
    let left = match status {
        Status::Discharging => now,
        Status::Charging => now.zip(full).map(|(now, full)| full - now),
        _ => None,
    };
    // Below 0.5 W the rate is noise and the estimate would be absurd.
    let minutes = left
        .filter(|wh| *wh > 0.0 && watts >= 0.5)
        .map(|wh| (wh / watts * 60.0).round() as u32);
    Some(Battery {
        percent: percent.round().clamp(0.0, 100.0) as u32,
        status,
        watts,
        minutes,
    })
}

pub fn color(b: &Battery) -> (f64, f64, f64) {
    match b.status {
        Status::Charging | Status::Plugged => GREEN,
        // Purple down to half, then through orange to pink when nearly empty.
        _ => glow::heat((50.0 - f64::from(b.percent)) / 40.0),
    }
}

fn icon(b: &Battery) -> &'static str {
    match (b.status, b.percent) {
        (Status::Charging, _) => "\u{f0e7}",
        (Status::Plugged, _) => "\u{f1e6}",
        (_, 0..=10) => "\u{f244}",
        (_, 11..=35) => "\u{f243}",
        (_, 36..=60) => "\u{f242}",
        (_, 61..=85) => "\u{f241}",
        _ => "\u{f240}",
    }
}

/// State class: only a battery that is running down is worth an alert.
fn class(b: &Battery) -> &'static str {
    match (b.status, b.percent) {
        (Status::Charging | Status::Plugged, _) => "",
        (_, p) if p <= CRITICAL => "critical",
        (_, p) if p <= LOW => "warning",
        _ => "",
    }
}

pub fn status_text(b: &Battery) -> &'static str {
    match b.status {
        Status::Charging => "Charging",
        Status::Discharging => "On battery",
        Status::Plugged => "Plugged in, not charging",
        Status::Unknown => "Battery",
    }
}

/// Time to empty or full, and the draw, when known.
pub fn detail_text(b: &Battery) -> String {
    let mut parts = Vec::new();
    if let Some(m) = b.minutes {
        let goal = if b.status == Status::Charging {
            "until full"
        } else {
            "left"
        };
        parts.push(format!("{}h {:02}min {goal}", m / 60, m % 60));
    }
    if b.watts >= 0.5 {
        parts.push(format!("{:.1} W", b.watts));
    }
    parts.join(" · ")
}

pub fn start(dirs: Vec<PathBuf>) -> watch::Receiver<Option<Battery>> {
    let (tx, rx) = watch::channel(read(&dirs));
    crate::runtime::handle().spawn(async move {
        while !tx.is_closed() {
            tokio::time::sleep(EVERY).await;
            // Embedded controllers can take tens of ms to answer.
            let dirs = dirs.clone();
            if let Ok(next) = tokio::task::spawn_blocking(move || read(&dirs)).await {
                ui::publish(&tx, next);
            }
        }
    });
    rx
}

/// `compact` drops the meter; the icon shows the level too.
pub fn init(
    container: &gtk4::Box,
    state: &watch::Receiver<Option<Battery>>,
    compact: bool,
) -> gtk4::Button {
    let label = gtk4::Label::new(None);
    label.set_use_markup(true);
    let meter = Meter::new(24);
    meter.area.set_visible(!compact);
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 7);
    row.append(&label);
    row.append(&meter.area);
    let btn = ui::empty_button();
    btn.set_widget_name("battery");
    btn.set_child(Some(&row));
    container.append(&btn);

    let (mut cache, mut state_class) = (String::new(), String::new());
    ui::bind(&btn, state, move |btn, battery| {
        btn.set_visible(battery.is_some());
        let Some(b) = battery else { return };
        let rgb = color(b);
        meter.set_color(rgb);
        meter.set(0.0, f64::from(b.percent));
        meter.area.queue_draw();
        let markup = format!(
            "<span foreground='{}'>{}</span> {}%",
            glow::hex(rgb),
            icon(b),
            b.percent
        );
        ui::set_markup(&label, &mut cache, markup);
        ui::swap_class(btn, &mut state_class, class(b));
    });
    btn
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// A throwaway sysfs tree, removed on drop.
    struct Sys(PathBuf);

    impl Sys {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("vibebar-battery-{}-{n}", std::process::id()));
            std::fs::create_dir_all(dir.join("class/power_supply")).unwrap();
            Self(dir)
        }

        fn supply(self, name: &str, files: &[(&str, &str)]) -> Self {
            let dir = self.0.join("class/power_supply").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            for (file, text) in files {
                std::fs::write(dir.join(file), format!("{text}\n")).unwrap();
            }
            self
        }

        fn read(&self) -> Option<Battery> {
            read(&find(&self.0))
        }
    }

    impl Drop for Sys {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Values read from a Framework Laptop 13: charge and current, no energy.
    const FRAMEWORK: &[(&str, &str)] = &[
        ("type", "Battery"),
        ("capacity", "84"),
        ("status", "Discharging"),
        ("current_now", "435000"),
        ("voltage_now", "16952000"),
        ("charge_now", "3987000"),
        ("charge_full", "4743000"),
    ];

    #[test]
    fn reads_a_battery_that_reports_charge_instead_of_energy() {
        let sys = Sys::new()
            .supply("ACAD", &[("type", "Mains")])
            .supply("BAT1", FRAMEWORK);
        let b = sys.read().unwrap();
        assert_eq!((b.percent, b.status), (84, Status::Discharging));
        assert!((b.watts - 7.37).abs() < 0.01, "{}", b.watts);
        assert_eq!(b.minutes, Some(550), "3.987 Ah at 0.435 A");
    }

    #[test]
    fn reads_a_battery_that_reports_energy() {
        let sys = Sys::new().supply(
            "BAT0",
            &[
                ("type", "Battery"),
                ("capacity", "50"),
                ("status", "Charging"),
                ("energy_now", "25000000"),
                ("energy_full", "50000000"),
                ("power_now", "50000000"),
            ],
        );
        let b = sys.read().unwrap();
        assert_eq!(b.status, Status::Charging);
        assert_eq!(b.minutes, Some(30), "time to full, not to empty");
    }

    #[test]
    fn ignores_peripherals_and_desktops() {
        let sys = Sys::new()
            .supply("ACAD", &[("type", "Mains")])
            .supply(
                "hidpp_battery_0",
                &[("type", "Battery"), ("scope", "Device"), ("capacity", "60")],
            )
            .supply("usb", &[("type", "USB"), ("scope", "System")]);
        assert!(find(&sys.0).is_empty());
        assert_eq!(sys.read(), None);
        assert!(find(Path::new("/nonexistent")).is_empty());
    }

    #[test]
    fn two_packs_weigh_by_size_and_activity_wins() {
        let pack = |capacity, status, now, full| {
            [
                ("type", "Battery"),
                ("capacity", capacity),
                ("status", status),
                ("energy_now", now),
                ("energy_full", full),
                ("power_now", "0"),
            ]
        };
        let sys = Sys::new()
            .supply("BAT0", &pack("100", "Full", "20000000", "20000000"))
            .supply("BAT1", &pack("25", "Discharging", "20000000", "80000000"));
        let b = sys.read().unwrap();
        assert_eq!(b.percent, 40, "40 of 100 Wh, not the 62 % average");
        assert_eq!(b.status, Status::Discharging);
        assert_eq!(b.minutes, None, "no estimate without a rate");
    }

    #[test]
    fn a_broken_pack_does_not_hide_the_other() {
        let sys = Sys::new()
            .supply("BAT0", &[("type", "Battery"), ("capacity", "garbage")])
            .supply("BAT1", FRAMEWORK);
        assert_eq!(sys.read().unwrap().percent, 84);
    }

    #[test]
    fn alerts_only_while_running_down() {
        let b = |percent, status| Battery {
            percent,
            status,
            watts: 0.0,
            minutes: None,
        };
        let cases = [
            (5, Status::Discharging, "critical"),
            (10, Status::Discharging, "critical"),
            (11, Status::Discharging, "warning"),
            (20, Status::Discharging, "warning"),
            (21, Status::Discharging, ""),
            (5, Status::Charging, ""),
            (5, Status::Plugged, ""),
            (5, Status::Unknown, "critical"),
        ];
        for (percent, status, want) in cases {
            assert_eq!(class(&b(percent, status)), want, "{percent}% {status:?}");
        }
    }

    #[test]
    fn text_says_what_the_time_means() {
        let mut b = Battery {
            percent: 84,
            status: Status::Discharging,
            watts: 7.37,
            minutes: Some(65),
        };
        assert_eq!(status_text(&b), "On battery");
        assert_eq!(detail_text(&b), "1h 05min left · 7.4 W");
        b.status = Status::Charging;
        assert!(detail_text(&b).contains("1h 05min until full"));
        b = Battery {
            status: Status::Plugged,
            watts: 0.0,
            minutes: None,
            ..b
        };
        assert_eq!(status_text(&b), "Plugged in, not charging");
        assert_eq!(detail_text(&b), "");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]
        /// Firmware lies: whatever the files hold, the result stays sane.
        #[test]
        fn any_sysfs_content_stays_in_range(
            capacity in "-?[0-9]{1,12}|NaN|inf|",
            rate in "-?[0-9]{1,12}|NaN|",
            now in "-?[0-9]{1,12}|NaN|",
            full in "-?[0-9]{1,12}|0|",
            status in "Charging|Discharging|Full|Not charging|.{0,8}",
        ) {
            let sys = Sys::new().supply("BAT0", &[
                ("type", "Battery"), ("capacity", &capacity), ("status", &status),
                ("current_now", &rate), ("voltage_now", "16000000"),
                ("charge_now", &now), ("charge_full", &full),
            ]);
            if let Some(b) = sys.read() {
                prop_assert!(b.percent <= 100);
                prop_assert!(b.watts.is_finite() && b.watts >= 0.0);
                prop_assert!(b.minutes != Some(0) || b.watts >= 0.5);
                let _ = (status_text(&b), detail_text(&b), icon(&b), color(&b), class(&b));
            }
        }
    }
}
