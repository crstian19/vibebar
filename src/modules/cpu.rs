use super::stats::Sensor;
use std::fmt::Write;
use sysinfo::{CpuRefreshKind, System};

#[derive(Default)]
pub(super) struct Cpu {
    frequencies: Option<Vec<Sensor>>,
    temperature: Option<Sensor>,
}

impl Cpu {
    pub fn sample(&mut self, sys: &mut System, rediscover: bool) -> String {
        let frequency = self.frequencies.as_ref().and_then(|files| {
            files
                .iter()
                .try_fold(0, |max, file| Some(max.max(file.read::<u64>()? / 1000)))
        });
        let refresh = CpuRefreshKind::nothing().with_usage();
        let max_freq = match frequency {
            Some(mhz) => {
                sys.refresh_cpu_specifics(refresh);
                mhz
            }
            None => {
                // sysinfo handles machines with missing or partial cpufreq support.
                sys.refresh_cpu_specifics(refresh.with_frequency());
                self.frequencies = None;
                if rediscover && !sys.cpus().is_empty() {
                    self.frequencies = (0..sys.cpus().len())
                        .map(|i| {
                            Sensor::open(format!(
                                "/sys/devices/system/cpu/cpu{i}/cpufreq/scaling_cur_freq"
                            ))
                        })
                        .collect();
                }
                sys.cpus().iter().map(|c| c.frequency()).max().unwrap_or(0)
            }
        };
        if rediscover && self.temperature.is_none() {
            self.temperature = find_temperature();
        }
        let temp = self.temperature.as_ref().and_then(Sensor::read::<f64>);
        if temp.is_none() {
            self.temperature = None;
        }
        label(sys, max_freq, temp.unwrap_or_default())
    }
}

fn find_temperature() -> Option<Sensor> {
    let names = ["k10temp", "coretemp", "zenpower", "k8temp", "fam15h_power"];
    for entry in std::fs::read_dir("/sys/class/hwmon").ok()?.flatten() {
        let path = entry.path();
        let Ok(name) = std::fs::read_to_string(path.join("name")) else {
            continue;
        };
        let input = path.join("temp1_input");
        if names.contains(&name.trim())
            && let Some(file) = Sensor::open(input)
        {
            return Some(file);
        }
    }
    None
}

fn label(sys: &System, max_freq: u64, millidegrees: f64) -> String {
    let ghz = max_freq as f64 / 1000.0;
    let temp = millidegrees / 1000.0;
    let mut label = String::with_capacity(32 + sys.cpus().len() * 3);
    write!(label, "  {ghz:.1}GHz {temp:.0}°C ").unwrap();
    const BARS: [char; 8] = [' ', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    for cpu in sys.cpus() {
        label.push(BARS[((cpu.usage() / 12.5) as usize).min(7)]);
    }
    label
}
