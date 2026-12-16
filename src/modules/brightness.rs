//! Screen backlight. Scroll changes it by 5 %; the level unfolds on hover like
//! the volume's. Reads sysfs and follows changes (keyboard keys too) with
//! inotify; `brightnessctl` writes, since sysfs needs root.
use crate::modules::glow::{self, Meter};
use crate::modules::ui;
use gtk4::prelude::*;
use gtk4::{EventControllerScroll, EventControllerScrollFlags};
use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
use tokio::sync::watch;

const STEP: i32 = 5;

#[derive(Clone)]
pub struct Brightness {
    pub level: watch::Receiver<Option<u32>>,
    /// Wanted level. A watch keeps only the last one, so a fast scroll does
    /// not queue up a process per notch.
    pub target: watch::Sender<Option<u32>>,
}

impl Brightness {
    /// One key press, from the level the screen has now.
    pub fn nudge(&self, notches: i32) {
        if let Some(now) = *self.level.borrow() {
            self.target.send_replace(Some(step(now, notches)));
        }
    }
}

/// Next level for `notches` of scroll. Never 0: that turns some panels off.
fn step(level: u32, notches: i32) -> u32 {
    (level as i32)
        .saturating_add(notches.saturating_mul(STEP))
        .clamp(1, 100) as u32
}

fn percent(raw: u64, max: u64) -> Option<u32> {
    (max > 0).then(|| (raw.min(max) as f64 * 100.0 / max as f64).round() as u32)
}

fn number(path: &Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn read(device: &Path) -> Option<u32> {
    percent(
        number(&device.join("brightness"))?,
        number(&device.join("max_brightness"))?,
    )
}

pub fn find(sys: &Path) -> Option<PathBuf> {
    std::fs::read_dir(sys.join("class/backlight"))
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|dir| read(dir).is_some())
        .min()
}

pub fn start(device: PathBuf) -> Brightness {
    let (tx, level) = watch::channel(read(&device));
    let (target, mut wanted) = watch::channel(None);
    let name = device
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();

    crate::runtime::handle().spawn(async move {
        let watcher = inotify(&device.join("brightness"));
        ui::publish(&tx, read(&device));
        if let Ok(watcher) = watcher {
            loop {
                tokio::select! {
                    _ = tx.closed() => return,
                    events = watcher.read_with(|w| w.read_events().map_err(Into::into)) => {
                        let Ok(events) = events else { break };
                        if events.iter().any(|e| e.mask.contains(AddWatchFlags::IN_IGNORED)) {
                            break;
                        }
                        ui::publish(&tx, read(&device));
                    }
                }
            }
        }
        // The attribute cannot be watched: poll instead.
        while !tx.is_closed() {
            tokio::time::sleep(Duration::from_secs(5)).await;
            ui::publish(&tx, read(&device));
        }
    });

    crate::runtime::handle().spawn(async move {
        while wanted.changed().await.is_ok() {
            let Some(level) = *wanted.borrow_and_update() else {
                continue;
            };
            let result = tokio::process::Command::new("brightnessctl")
                .args(["-q", "-d", &name, "set", &format!("{level}%")])
                .status()
                .await;
            match result {
                Ok(status) if status.success() => {}
                Ok(status) => eprintln!("[brightness] brightnessctl: {status}"),
                Err(error) => eprintln!("[brightness] could not run brightnessctl: {error}"),
            }
        }
    });
    Brightness { level, target }
}

fn inotify(path: &Path) -> std::io::Result<async_io::Async<Inotify>> {
    let watcher = Inotify::init(InitFlags::IN_NONBLOCK | InitFlags::IN_CLOEXEC)?;
    watcher.add_watch(path, AddWatchFlags::IN_MODIFY)?;
    async_io::Async::new_nonblocking(watcher)
}

pub fn init(container: &gtk4::Box, brightness: &Brightness) {
    let label = gtk4::Label::new(None);
    label.set_use_markup(true);
    let meter = Meter::new(50);
    meter.set_color(glow::WARM);
    let fold = ui::Fold::new(&meter.area);
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    row.append(&label);
    row.append(fold.widget());
    let btn = ui::empty_button();
    btn.set_widget_name("brightness");
    btn.set_child(Some(&row));
    container.append(&btn);
    fold.open_on_hover(&btn);

    // Level the scroll starts from. Runs ahead of sysfs during a fast scroll.
    let level = Rc::new(Cell::new(None::<u32>));
    let scroll = EventControllerScroll::new(EventControllerScrollFlags::VERTICAL);
    {
        let (level, target) = (level.clone(), brightness.target.clone());
        let rest = Cell::new(0.0);
        scroll.connect_scroll(move |_, _, dy| {
            fold.open();
            // Touchpads send fractions of a notch.
            let total: f64 = rest.get() - dy;
            let notches = total.trunc();
            rest.set(total - notches);
            if let (Some(now), true) = (level.get(), notches != 0.0) {
                let next = step(now, notches as i32);
                level.set(Some(next));
                target.send_replace(Some(next));
            }
            glib::Propagation::Stop
        });
    }
    btn.add_controller(scroll);

    let mut cache = String::new();
    ui::bind(&btn, &brightness.level, move |btn, now| {
        btn.set_visible(now.is_some());
        level.set(*now);
        let Some(now) = now else { return };
        meter.set(0.0, f64::from(*now));
        let markup = format!(
            "<span foreground='{}'>\u{f185}</span> {now}%",
            glow::hex(glow::WARM)
        );
        ui::set_markup(&label, &mut cache, markup);
        btn.set_tooltip_text(Some(&format!("Brightness {now}%\nScroll to change")));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_stays_between_one_and_a_hundred() {
        let cases = [
            (50, 1, 55),
            (50, -2, 40),
            (3, -1, 1),
            (1, -1, 1),
            (98, 1, 100),
            (50, i32::MAX, 100),
            (50, i32::MIN, 1),
        ];
        for (level, notches, want) in cases {
            assert_eq!(step(level, notches), want, "{level}% {notches:+}");
        }
    }

    #[test]
    fn percent_rounds_and_rejects_a_zero_maximum() {
        assert_eq!(percent(44_722, 192_000), Some(23));
        assert_eq!(percent(300, 200), Some(100));
        assert_eq!(percent(0, 200), Some(0));
        assert_eq!(percent(5, 0), None);
    }

    #[test]
    fn no_backlight_on_a_desktop() {
        assert_eq!(find(Path::new("/nonexistent")), None);
    }
}
