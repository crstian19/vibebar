use super::{battery, cpu::Cpu, disk, gpu::Gpu, ram, ui};
use gtk4::prelude::*;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::str::FromStr;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use sysinfo::System;
use tokio::sync::watch;

type Label = watch::Receiver<Option<String>>;

/// Numeric sysfs attributes. Reading at offset zero asks the driver for a fresh
/// value without reopening the file or allocating a string on every tick.
pub(super) struct Sensor(File);

impl Sensor {
    pub fn open(path: impl AsRef<Path>) -> Option<Self> {
        File::open(path).ok().map(Self)
    }

    pub fn read<T: FromStr>(&self) -> Option<T> {
        let mut buf = [0; 32];
        let len = self.0.read_at(&mut buf, 0).ok()?;
        str::from_utf8(&buf[..len]).ok()?.trim().parse().ok()
    }
}

pub struct Stats {
    cpu: Label,
    gpu: Label,
    ram: Label,
    disks: [Label; disk::MOUNTS.len()],
    pub battery: Label,
    visibility: mpsc::Sender<bool>,
}

pub fn start() -> Stats {
    let (cpu_tx, cpu) = watch::channel(None);
    let (gpu_tx, gpu) = watch::channel(None);
    let (ram_tx, ram) = watch::channel(None);
    let disk_tx = disk::MOUNTS.map(|_| watch::channel(None).0);
    let disks = disk_tx.each_ref().map(watch::Sender::subscribe);
    let (battery_tx, battery) = watch::channel(None);
    let (visibility, windows) = mpsc::channel();

    // Sensor reads can block in the driver. One sampler, one deadline, no catch-up
    // bursts or per-output work, and no timer while all windows are unmapped.
    std::thread::Builder::new()
        .name("vibebar-stats".into())
        .spawn(move || {
            let mut sys = System::new().ok();
            let mut cpu = Cpu::default();
            let batteries = battery::find_batteries();
            let mut gpu = None;
            let mut mapped = 0usize;
            let mut next = Instant::now();
            let mut slow = next;
            let mut disk = next;
            loop {
                if mapped == 0 {
                    match windows.recv() {
                        Ok(true) => {
                            mapped = 1;
                            next = Instant::now();
                            slow = next;
                            disk = next;
                        }
                        Ok(false) => continue,
                        Err(_) => break,
                    }
                }

                match windows.recv_timeout(next.saturating_duration_since(Instant::now())) {
                    Ok(visible) => {
                        if visible {
                            mapped += 1
                        } else {
                            mapped -= 1
                        }
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                let now = Instant::now();
                let slow_due = now >= slow;
                if slow_due && gpu.is_none() {
                    gpu = Gpu::discover();
                }
                // Finish both driver reads before waking the UI for this tick.
                let gpu_label = gpu.as_mut().and_then(|device| device.sample(slow_due));
                if gpu_label.is_none() {
                    gpu = None;
                }
                let cpu_label = sys.as_mut().map(|sys| cpu.sample(sys, slow_due));
                ui::publish(&gpu_tx, gpu_label);
                ui::publish(&cpu_tx, cpu_label);
                if slow_due {
                    if let Some(sys) = sys.as_mut() {
                        ui::publish(&ram_tx, Some(ram::sample(sys)));
                    }
                    ui::publish(&battery_tx, battery::sample(&batteries));
                    slow = next + Duration::from_secs(30);
                }
                if now >= disk {
                    for (path, tx) in disk::MOUNTS.iter().zip(&disk_tx) {
                        if let Some(value) = disk::sample(path) {
                            ui::publish(tx, Some(value));
                        }
                    }
                    disk = next + Duration::from_secs(300);
                }
                next += Duration::from_secs(2);
                if next <= Instant::now() {
                    next = Instant::now() + Duration::from_secs(2);
                }
            }
        })
        .expect("failed to start sensor sampler");
    Stats {
        cpu,
        gpu,
        ram,
        disks,
        battery,
        visibility,
    }
}

pub fn init(window: &gtk4::ApplicationWindow, left: &gtk4::Box, stats: &Stats) {
    let visibility = stats.visibility.clone();
    window.connect_map(move |_| {
        let _ = visibility.send(true);
    });
    let visibility = stats.visibility.clone();
    window.connect_unmap(move |_| {
        let _ = visibility.send(false);
    });

    let add = |state: &Label, placeholder: &'static str| {
        let button = ui::button(placeholder);
        left.append(&button);
        ui::bind(&button, state, move |button, text| {
            button.set_label(text.as_deref().unwrap_or(placeholder));
        });
        button
    };
    for disk in &stats.disks {
        add(disk, "  ...");
    }
    add(&stats.ram, "  ...");
    add(&stats.gpu, "󰢮  ...").connect_clicked(|_| ui::launch("lact", &[]));
    add(&stats.cpu, "  ...").connect_clicked(|_| ui::launch("footclient", &["-e", "btop"]));
}
