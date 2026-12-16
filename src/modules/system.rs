//! System modules laid out like the old Waybar config: disk, memory bars,
//! memory, cpu and temperatures. All read procfs/sysfs directly, no subprocess.
use crate::modules::glow::{self, Meter, Spark};
use crate::modules::ui;
use gtk4::prelude::*;
use std::path::{Path, PathBuf};
use std::time::Duration;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

fn every(secs: u64, mut f: impl FnMut() + 'static) {
    f();
    glib::timeout_add_local(Duration::from_secs(secs), move || {
        f();
        glib::ControlFlow::Continue
    });
}

/// Module button holding a markup label followed by extra widgets (meters,
/// graphs), the glow layout.
fn glow_button(name: &str, extras: &[&gtk4::Widget]) -> (gtk4::Button, gtk4::Label) {
    let label = gtk4::Label::new(None);
    label.set_use_markup(true);
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 7);
    row.append(&label);
    for w in extras {
        row.append(*w);
    }
    let btn = ui::empty_button();
    btn.set_widget_name(name);
    btn.set_child(Some(&row));
    (btn, label)
}

/// Pango span with a colour, for the coloured icons.
fn tint(rgb: (f64, f64, f64), text: &str) -> String {
    format!("<span foreground='{}'>{}</span>", glow::hex(rgb), text)
}

// --- disk -----------------------------------------------------------------

pub fn disk(container: &gtk4::Box, path: &'static str) {
    let meter = Meter::new(24);
    let (btn, label) = glow_button("disk", &[meter.area.upcast_ref()]);
    container.append(&btn);
    let mut cache = String::new();
    every(30, move || {
        if let Ok(st) = nix::sys::statvfs::statvfs(path) {
            let frag = st.fragment_size() as f64;
            let total = st.blocks() as f64 * frag;
            let free = st.blocks_available() as f64 * frag;
            // Waybar truncates the percentage (80.6 % shows as 80 %).
            let used_pct = if total > 0.0 {
                100.0 * (st.blocks() - st.blocks_free()) as f64 / st.blocks() as f64
            } else {
                0.0
            };
            let text = format!("{} {:.0}G", tint(glow::PRIMARY, "\u{f1c0}"), free / GIB);
            if text != cache {
                btn.set_tooltip_text(Some(&format!(
                    "{:.1}GiB used out of {:.1}GiB on {} ({:.0}%)",
                    (total - free) / GIB,
                    total / GIB,
                    path,
                    used_pct
                )));
            }
            meter.set(0.0, used_pct);
            ui::set_markup(&label, &mut cache, text);
        }
    });
}

// --- memory -----------------------------------------------------------------

/// The fields of /proc/meminfo we need, in bytes.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct MemInfo {
    pub total: u64,
    pub free: u64,
    pub available: u64,
    pub buffers: u64,
    pub cached: u64,
    pub shared: u64,
}

impl MemInfo {
    pub fn parse(text: &str) -> Self {
        let mut m = MemInfo::default();
        let mut sreclaimable = 0;
        for line in text.lines() {
            let mut it = line.split_whitespace();
            let (Some(key), Some(val)) = (it.next(), it.next()) else {
                continue;
            };
            let Ok(kib) = val.parse::<u64>() else {
                continue;
            };
            let bytes = kib * 1024;
            match key {
                "MemTotal:" => m.total = bytes,
                "MemFree:" => m.free = bytes,
                "MemAvailable:" => m.available = bytes,
                "Buffers:" => m.buffers = bytes,
                "Cached:" => m.cached = bytes,
                "SReclaimable:" => sreclaimable = bytes,
                "Shmem:" => m.shared = bytes,
                _ => {}
            }
        }
        // free(1) reports cache as Cached + SReclaimable.
        m.cached += sreclaimable;
        m
    }

    /// `used` as free(1) shows it.
    pub fn used(&self) -> u64 {
        self.total
            .saturating_sub(self.free)
            .saturating_sub(self.buffers)
            .saturating_sub(self.cached)
    }

    fn read() -> Option<Self> {
        std::fs::read_to_string("/proc/meminfo")
            .ok()
            .map(|t| Self::parse(&t))
    }
}

const BAR_CHARS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Same mapping as the old mem_graphical.py: ceil(p / (100/9)) - 1, clamped.
pub fn bar_char(percent: f64) -> char {
    let step = 100.0 / BAR_CHARS.len() as f64;
    let idx = ((percent / step).ceil() as i64 - 1).clamp(0, BAR_CHARS.len() as i64 - 1);
    BAR_CHARS[idx as usize]
}

struct State {
    class: &'static str,
    background: (u8, u8, u8),
    foreground: (u8, u8, u8),
}

fn state_for(percent: f64) -> State {
    if percent >= 90.0 {
        State {
            class: "critical",
            background: (0x44, 0x11, 0x11),
            foreground: (0xff, 0x00, 0x00),
        }
    } else if percent >= 70.0 {
        State {
            class: "warning",
            background: (0x44, 0x2b, 0x11),
            foreground: (0xff, 0xa5, 0x00),
        }
    } else {
        State {
            class: "",
            background: (0x31, 0x36, 0x3b),
            foreground: (0xff, 0xff, 0xff),
        }
    }
}

fn hex((r, g, b): (u8, u8, u8)) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn mix(a: (u8, u8, u8), b: (u8, u8, u8), t: f64) -> (u8, u8, u8) {
    let m = |x: u8, y: u8| (x as f64 * (1.0 - t) + y as f64 * t) as u8;
    (m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

/// Markup, css class and tooltip of the two-bar memory gauge (custom/RAM).
pub fn ram_bars_view(m: &MemInfo) -> (String, &'static str, String) {
    let used = m.used();
    let real_total = (used + m.available).max(1) as f64;
    let nocache = (used + m.shared) as f64 / real_total * 100.0;
    let cache = (used + m.shared + m.buffers + m.cached) as f64 / real_total * 100.0;
    let st = state_for(nocache);
    let markup = format!(
        "\u{f538} <span foreground='{}'>{}</span><span foreground='{}'>{}</span>",
        hex(mix(st.background, st.foreground, 0.3)),
        bar_char(cache),
        hex(st.foreground),
        bar_char(nocache),
    );
    let mib = |b: u64| b / (1024 * 1024);
    let tooltip = format!(
        "    Total: {} MiB\nAvailable: {} MiB\n     Free: {} MiB\n     Used: {} MiB\n   Shared: {} MiB\n  Buffers: {} MiB\n    Cache: {} MiB",
        mib(m.total),
        mib(m.available),
        mib(m.free),
        mib(used),
        mib(m.shared),
        mib(m.buffers),
        mib(m.cached)
    );
    (markup, st.class, tooltip)
}

/// Memory: used GiB plus a two-layer meter (cache behind, in use in front),
/// replacing the old character gauge and the memory text module.
///
/// `compact` drops the meter; the icon keeps its colour.
pub fn memory(container: &gtk4::Box, compact: bool) {
    let meter = Meter::new(34);
    meter.area.set_visible(!compact);
    let (btn, label) = glow_button("memory", &[meter.area.upcast_ref()]);
    container.append(&btn);
    let (mut cache, mut class) = (String::new(), String::new());
    every(10, move || {
        let Some(m) = MemInfo::read() else { return };
        let (_, state, tooltip) = ram_bars_view(&m);
        let used = m.used();
        let real = (used + m.available).max(1) as f64;
        let nocache = (used + m.shared) as f64 / real * 100.0;
        let with_cache = (used + m.shared + m.buffers + m.cached) as f64 / real * 100.0;
        let used_gib = m.total.saturating_sub(m.available) as f64 / GIB;
        let text = format!(
            "{} {:.1}G",
            tint(glow::heat(nocache / 100.0), "\u{f538}"),
            used_gib
        );
        if text != cache {
            btn.set_tooltip_text(Some(&tooltip));
        }
        meter.set(with_cache, nocache);
        ui::set_markup(&label, &mut cache, text);
        ui::swap_class(&btn, &mut class, state);
    });
}

// --- cpu ------------------------------------------------------------------

/// Busy and total jiffies from the aggregate `cpu` line of /proc/stat.
pub fn cpu_jiffies(stat: &str) -> Option<(u64, u64)> {
    line_jiffies(stat.lines().find(|l| l.starts_with("cpu "))?)
}

/// Busy and total jiffies of every `cpuN` line, in order.
pub fn core_jiffies(stat: &str) -> Vec<(u64, u64)> {
    stat.lines()
        .filter(|l| l.starts_with("cpu") && !l.starts_with("cpu "))
        .filter_map(line_jiffies)
        .collect()
}

fn line_jiffies(line: &str) -> Option<(u64, u64)> {
    let v: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .filter_map(|x| x.parse().ok())
        .collect();
    if v.len() < 4 {
        return None;
    }
    // user nice system idle iowait irq softirq steal (guest is already in user).
    let total: u64 = v.iter().take(8).sum();
    let idle = v[3] + v.get(4).copied().unwrap_or(0);
    Some((total - idle, total))
}

fn avg_freq_ghz(files: &[PathBuf]) -> f64 {
    let khz: Vec<f64> = files
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok()?.trim().parse::<f64>().ok())
        .collect();
    if khz.is_empty() {
        return 0.0;
    }
    khz.iter().sum::<f64>() / khz.len() as f64 / 1_000_000.0
}

/// `compact` drops the clock speed and the graph.
pub fn cpu(container: &gtk4::Box, compact: bool) {
    let spark = Spark::new();
    spark.area.set_visible(!compact);
    let (btn, label) = glow_button("cpu", &[spark.area.upcast_ref()]);
    container.append(&btn);
    btn.connect_clicked(|_| {
        ui::spawn_sh("command -v htop && exec foot htop --sort-key PERCENT_CPU; exec foot btop")
    });

    let freq_files: Vec<PathBuf> = std::fs::read_dir("/sys/devices/system/cpu")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().join("cpufreq/scaling_cur_freq"))
        .filter(|p| p.exists())
        .collect();
    let mut last = (0u64, 0u64);
    let mut last_cores: Vec<(u64, u64)> = Vec::new();
    // Updates every second: no tween here. A 600 ms count-up per second keeps
    // the frame clock running nonstop (~100 frames/s at 165 Hz).
    let mut cache = String::new();
    every(1, move || {
        let Ok(stat) = std::fs::read_to_string("/proc/stat") else {
            return;
        };
        let Some((busy, total)) = cpu_jiffies(&stat) else {
            return;
        };
        let usage = self::usage((busy, total), last);
        last = (busy, total);
        let cores = core_jiffies(&stat);
        let mut tip = format!("Total: {usage:.0}%");
        for (i, c) in cores.iter().enumerate() {
            let prev = last_cores.get(i).copied().unwrap_or((0, 0));
            tip.push_str(&format!("\nCore{i}: {:.0}%", self::usage(*c, prev)));
        }
        last_cores = cores;
        if btn.tooltip_text().as_deref() != Some(tip.as_str()) {
            btn.set_tooltip_text(Some(&tip));
        }
        spark.push(usage);
        ui::set_markup(&label, &mut cache, {
            let icon = tint(glow::heat(usage / 100.0), "\u{f2db}");
            if compact {
                format!("{icon} {usage:>2.0}%")
            } else {
                let ghz = avg_freq_ghz(&freq_files);
                format!("{icon} {usage:>2.0}% <span foreground='#8b8ba3'>{ghz:.1}GHz</span>")
            }
        });
    });
}

// --- single readings, for the dashboard ---

pub fn read_jiffies() -> Option<(u64, u64)> {
    cpu_jiffies(&std::fs::read_to_string("/proc/stat").ok()?)
}

/// Busy share in percent between two readings.
pub fn usage(now: (u64, u64), before: (u64, u64)) -> f64 {
    let total = now.1.saturating_sub(before.1);
    if total == 0 {
        return 0.0;
    }
    now.0.saturating_sub(before.0) as f64 * 100.0 / total as f64
}

/// Memory in use: percent and GiB.
pub fn memory_now() -> Option<(f64, f64)> {
    let m = MemInfo::read()?;
    let used = m.total.saturating_sub(m.available) as f64;
    Some((used * 100.0 / m.total.max(1) as f64, used / GIB))
}

pub fn disk_percent(path: &str) -> Option<f64> {
    let st = nix::sys::statvfs::statvfs(path).ok()?;
    let used = st.blocks().saturating_sub(st.blocks_free()) as f64;
    Some(used * 100.0 / st.blocks().max(1) as f64)
}

pub fn cpu_sensor() -> Option<PathBuf> {
    ["k10temp", "coretemp"]
        .into_iter()
        .find_map(|name| find_hwmon(&Sensor::HwmonName(name)))
}

pub fn celsius(input: &Path) -> Option<f64> {
    read_number(input).map(|milli| milli / 1000.0)
}

// --- temperature ----------------------------------------------------------

pub enum Sensor {
    /// First hwmon whose `name` matches.
    HwmonName(&'static str),
    /// A device directory that holds a `hwmonN` child (Waybar `hwmon-path-abs`).
    DeviceDir(&'static str),
}

fn find_hwmon(sensor: &Sensor) -> Option<PathBuf> {
    match sensor {
        Sensor::HwmonName(name) => std::fs::read_dir("/sys/class/hwmon")
            .ok()?
            .flatten()
            .find_map(|e| {
                let p = e.path();
                (std::fs::read_to_string(p.join("name")).ok()?.trim() == *name)
                    .then(|| p.join("temp1_input"))
            }),
        Sensor::DeviceDir(dir) => std::fs::read_dir(dir).ok()?.flatten().find_map(|e| {
            let n = e.file_name();
            n.to_string_lossy()
                .starts_with("hwmon")
                .then(|| e.path().join("temp1_input"))
        }),
    }
}

pub fn temp_text(name: &str, celsius: f64, critical: f64) -> (String, &'static str) {
    let c = celsius.round();
    if c >= critical {
        (format!("{name} \u{f06d} {c}°C"), "critical")
    } else {
        (format!("{name} \u{f2c9} {c}°C"), "")
    }
}

/// Temperature coloured by heat: purple when cool, orange, pink when hot.
/// Takes the first sensor this machine has; without any, the module is left out.
/// `compact` leaves the name to the tooltip.
pub fn temperature(container: &gtk4::Box, name: &'static str, sensors: &[Sensor], compact: bool) {
    let Some(input) = sensors.iter().find_map(find_hwmon) else {
        eprintln!("[temperature] no sensor for {name}");
        return;
    };
    let (btn, label) = glow_button("temperature", &[]);
    container.append(&btn);
    let (mut cache, mut class) = (String::new(), String::new());
    every(10, move || {
        if let Some(milli) = read_number(&input) {
            let c = (milli / 1000.0).round();
            let (_, state) = temp_text(name, c, 80.0);
            let rgb = glow::heat((c - 35.0) / 50.0);
            let icon = if state == "critical" {
                "\u{f06d}"
            } else {
                "\u{f2c9}"
            };
            let text = if compact {
                format!("{} {}", tint(rgb, icon), tint(rgb, &format!("{c}°")))
            } else {
                format!("{} {}", tint(rgb, icon), tint(rgb, &format!("{name} {c}°")))
            };
            if text != cache {
                btn.set_tooltip_text(Some(&format!("{name} {c}°C")));
            }
            ui::set_markup(&label, &mut cache, text);
            ui::swap_class(&btn, &mut class, state);
        }
    });
}

fn read_number(path: &Path) -> Option<f64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEMINFO: &str = "MemTotal:       65536000 kB\nMemFree:        10000000 kB\nMemAvailable:   40000000 kB\nBuffers:          500000 kB\nCached:         20000000 kB\nShmem:           1000000 kB\nSReclaimable:    1000000 kB\n";

    #[test]
    fn meminfo_matches_free() {
        let m = MemInfo::parse(MEMINFO);
        assert_eq!(m.cached, 21_000_000 * 1024, "cache includes SReclaimable");
        assert_eq!(
            m.used(),
            (65_536_000 - 10_000_000 - 500_000 - 21_000_000) * 1024
        );
    }

    #[test]
    fn bar_char_edges() {
        let cases = [
            (0.0, ' '),
            (-5.0, ' '),
            (11.0, ' '),
            (11.2, '▁'),
            (50.0, '▄'),
            (99.9, '█'),
            (100.0, '█'),
            (250.0, '█'),
        ];
        for (p, want) in cases {
            assert_eq!(bar_char(p), want, "percent {p}");
        }
    }

    #[test]
    fn ram_bars_state_by_threshold() {
        let mut m = MemInfo::parse(MEMINFO);
        assert_eq!(ram_bars_view(&m).1, "");
        m.available = 0;
        m.free = 0;
        m.cached = 0;
        m.buffers = 0;
        assert_eq!(ram_bars_view(&m).1, "critical");
    }

    #[test]
    fn cpu_jiffies_parses_aggregate_line() {
        let stat = "cpu  100 0 50 800 50 0 0 0 0 0\ncpu0 1 1 1 1 1 1 1 1\n";
        assert_eq!(cpu_jiffies(stat), Some((150, 1000)));
        assert_eq!(cpu_jiffies("garbage"), None);
        assert_eq!(core_jiffies(stat), vec![(6, 8)]);
    }

    #[test]
    fn temp_text_threshold() {
        assert_eq!(
            temp_text("CPU", 45.4, 80.0),
            ("CPU \u{f2c9} 45°C".into(), "")
        );
        assert_eq!(
            temp_text("GPU", 79.6, 80.0),
            ("GPU \u{f06d} 80°C".into(), "critical")
        );
    }
}
