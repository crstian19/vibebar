use super::stats::Sensor;
use std::path::{Path, PathBuf};

pub(super) struct Gpu {
    base: PathBuf,
    busy: Sensor,
    frequency: Option<Sensor>,
    power: Option<Sensor>,
    vram_used: Option<Sensor>,
    vram_total: Option<u64>,
}

impl Gpu {
    pub fn discover() -> Option<Self> {
        std::fs::read_dir("/sys/class/drm")
            .ok()?
            .flatten()
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with("card") && !name.contains('-')
            })
            .find_map(|entry| {
                let base = entry.path().join("device");
                Some(Self {
                    busy: Sensor::open(base.join("gpu_busy_percent"))?,
                    base,
                    frequency: None,
                    power: None,
                    vram_used: None,
                    vram_total: None,
                })
            })
    }

    fn discover_optional_sensors(&mut self) {
        if (self.power.is_none() || self.frequency.is_none())
            && let Some(hwmon) = find_hwmon(&self.base)
        {
            self.frequency = Sensor::open(hwmon.join("freq1_input"));
            self.power = Sensor::open(hwmon.join("power1_average"));
        }
        if self.vram_used.is_none() {
            self.vram_used = Sensor::open(self.base.join("mem_info_vram_used"));
        }
        if self.vram_total.is_none() {
            self.vram_total = Sensor::open(self.base.join("mem_info_vram_total"))
                .and_then(|sensor| sensor.read())
                .filter(|&v| v > 0);
        }
    }

    pub fn sample(&mut self, rediscover: bool) -> Option<String> {
        let busy = self.busy.read::<u64>()?;
        if rediscover {
            self.discover_optional_sensors();
        }
        let vram = match (value(&mut self.vram_used), self.vram_total) {
            (Some(used), Some(total)) => (used as f64 * 100.0 / total as f64).round() as u32,
            _ => 0,
        };
        let ghz = value(&mut self.frequency).unwrap_or_default() as f64 / 1e9;
        let watts = value(&mut self.power).unwrap_or_default() as f64 / 1e6;
        Some(format!("󰢮  {busy}% {ghz:.1}GHz {watts:.1}W {vram}%"))
    }
}

fn value(sensor: &mut Option<Sensor>) -> Option<u64> {
    let result = sensor.as_ref()?.read();
    if result.is_none() {
        *sensor = None;
    }
    result
}

fn find_hwmon(base: &Path) -> Option<PathBuf> {
    std::fs::read_dir(base.join("hwmon"))
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.join("power1_average").exists())
}
