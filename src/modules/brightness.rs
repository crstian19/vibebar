use crate::modules::ui;
use gtk4::prelude::*;
use gtk4::{EventControllerScroll, EventControllerScrollFlags};
use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
use tokio::sync::watch;

pub fn init(container: &gtk4::Box, state: &watch::Receiver<Option<u32>>) {
    let (btn, label) = ui::label_button("󰃠 ...%");
    container.append(&btn);
    ui::bind(&btn, state, move |button, percent| {
        button.set_visible(percent.is_some());
        if let Some(percent) = percent {
            label.set_label(&format!("󰃠  {percent}%"));
        }
    });
    let scroll = EventControllerScroll::new(EventControllerScrollFlags::VERTICAL);
    let scroll_accum = Rc::new(RefCell::new(0.0));
    let scroll_accum_clone = scroll_accum.clone();

    scroll.connect_scroll(move |_, _, dy| {
        let mut acc = scroll_accum_clone.borrow_mut();
        *acc += dy;

        while *acc <= -1.0 {
            adjust_brightness("5%+");
            *acc += 1.0;
        }

        while *acc >= 1.0 {
            adjust_brightness("5%-");
            *acc -= 1.0;
        }

        glib::Propagation::Stop
    });
    btn.add_controller(scroll);
}

pub fn start() -> watch::Receiver<Option<u32>> {
    let (tx, rx) = watch::channel(None);
    let Some(device) = find_backlight_device() else {
        return rx;
    };
    crate::runtime::handle().spawn(async move {
        let path = device.join("brightness");
        let Some(max) = read_u64(&device.join("max_brightness")).filter(|m| *m > 0) else { return };
        let update = || {
            let percent = read_u64(&path).map(|v| (v as f64 * 100.0 / max as f64).round() as u32);
            ui::publish(&tx, percent);
        };
        let watcher = inotify(&path);
        update();
        if let Ok(watcher) = watcher {
            loop {
                tokio::select! {
                    _ = tx.closed() => return,
                    result = watcher.read_with(|w| w.read_events().map_err(std::io::Error::from)) => {
                        let Ok(events) = result else { break };
                        if events.iter().any(|e| e.mask.contains(AddWatchFlags::IN_IGNORED)) { break }
                        update();
                    }
                }
            }
        }
        // Some backlight drivers do not expose a watchable brightness attribute.
        while !tx.is_closed() {
            tokio::time::sleep(Duration::from_secs(5)).await;
            update();
        }
    });
    rx
}

fn inotify(path: &Path) -> std::io::Result<async_io::Async<Inotify>> {
    let watcher = Inotify::init(InitFlags::IN_NONBLOCK | InitFlags::IN_CLOEXEC)?;
    watcher.add_watch(path, AddWatchFlags::IN_MODIFY)?;
    async_io::Async::new_nonblocking(watcher)
}

fn adjust_brightness(value: &str) {
    ui::launch("brightnessctl", &["set", value]);
}

fn find_backlight_device() -> Option<PathBuf> {
    let entries = std::fs::read_dir("/sys/class/backlight").ok()?;
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .next()
}

fn read_u64(path: &Path) -> Option<u64> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
}
