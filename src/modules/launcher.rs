//! Application launcher: type, choose, Enter. Comes out of the middle of the bar.
use crate::modules::surface::{Page, Surface};
use gio_unix::DesktopAppInfo;
use gio_unix::prelude::*;
use gtk4::gio;
use gtk4::prelude::*;
use gtk4::{Align, Label, Orientation, gdk, pango};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const ROWS: usize = 7;
const WIDTH: i32 = 420;

struct App {
    info: DesktopAppInfo,
    id: String,
    name: String,
    /// Shown under the name.
    about: String,
    /// Name, and everything else it can be found by, ready to compare.
    key: String,
    extra: String,
}

/// Lower case and without accents, so "camara" finds "Cámara".
fn fold(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

/// How well an application answers `query` (already folded). None: not at all.
fn score(name: &str, extra: &str, query: &str) -> Option<u32> {
    if query.is_empty() {
        return Some(0);
    }
    let word_start = |text: &str| {
        text.split(|c: char| !c.is_alphanumeric())
            .any(|w| w.starts_with(query))
    };
    let in_order = || {
        let mut letters = name.chars();
        query
            .chars()
            .filter(|c| !c.is_whitespace())
            .all(|q| letters.any(|c| c == q))
    };
    if name == query {
        Some(600)
    } else if name.starts_with(query) {
        Some(500)
    } else if word_start(name) {
        Some(400)
    } else if name.contains(query) {
        Some(300)
    } else if word_start(extra) {
        Some(200)
    } else if query.split_whitespace().count() > 1
        && query
            .split_whitespace()
            .all(|w| name.contains(w) || extra.contains(w))
    {
        Some(150)
    } else if query.chars().count() > 1 && in_order() {
        Some(100)
    } else {
        None
    }
}

/// Positions of what matches, best first; use decides between equals and can
/// lift an application inside its band, never over a better match.
fn rank<'a>(apps: impl Iterator<Item = (&'a str, &'a str, u32)>, query: &str) -> Vec<usize> {
    let query = fold(query.trim());
    let mut found = apps
        .enumerate()
        .filter_map(|(i, (name, extra, used))| {
            let s = score(name, extra, &query)?;
            Some((i, s + used.min(99), name))
        })
        .collect::<Vec<_>>();
    found.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.cmp(b.2)));
    found.into_iter().map(|(i, _, _)| i).collect()
}

/// Gives freed memory back to the system: decoding the icons leaves some 25 MB
/// of holes that glibc would keep for as long as the bar runs.
fn trim_memory() {
    #[cfg(target_env = "gnu")]
    // SAFETY: only releases free pages of the heap; it has no preconditions.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// First row to show so that `selected` is in view.
fn scroll_to(first: usize, selected: usize, rows: usize) -> usize {
    first.clamp((selected + 1).saturating_sub(rows), selected)
}

fn load_apps() -> Vec<App> {
    gio::AppInfo::all()
        .into_iter()
        .filter(|i| i.should_show())
        .filter_map(|i| i.downcast::<DesktopAppInfo>().ok())
        .map(|info| {
            let name = info.display_name().to_string();
            let generic = info.generic_name().unwrap_or_default().to_string();
            let about = info.description().unwrap_or_default().to_string();
            let program = info
                .executable()
                .as_deref()
                .and_then(Path::file_name)
                .map(|f| f.to_string_lossy().to_string())
                .unwrap_or_default();
            let words = info
                .keywords()
                .iter()
                .map(|k| k.to_string())
                .collect::<Vec<_>>()
                .join(" ");
            App {
                id: info.id().unwrap_or_default().to_string(),
                key: fold(&name),
                extra: fold(&format!("{generic} {program} {words}")),
                about: if about.is_empty() { generic } else { about },
                name,
                info,
            }
        })
        .collect()
}

/// How many times each application was launched from here.
fn counts_file() -> Option<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .map(|p| p.join("vibebar/launches.json"))
}

fn read_counts(file: &Path) -> HashMap<String, u32> {
    std::fs::read(file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_counts(file: &Path, counts: &HashMap<String, u32>) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let next = file.with_extension("new");
    std::fs::write(&next, serde_json::to_vec(counts)?)?;
    std::fs::rename(next, file)
}

/// A terminal for console applications: GLib does not know the newer ones.
fn terminal() -> Option<String> {
    std::env::var("TERMINAL")
        .ok()
        .into_iter()
        .chain(["ghostty", "foot", "kitty", "alacritty"].map(String::from))
        .find(|t| !t.is_empty() && glib::find_program_in_path(t).is_some())
}

/// The program of a desktop entry without its `%` codes.
fn console_command(line: &str) -> Option<Vec<std::ffi::OsString>> {
    let args = glib::shell_parse_argv(line).ok()?;
    Some(
        args.into_iter()
            .filter(|a| {
                let a = a.to_string_lossy();
                !(a.len() == 2 && a.starts_with('%'))
            })
            .collect(),
    )
}

fn launch(info: &DesktopAppInfo) -> Result<(), String> {
    if info.boolean("Terminal") {
        let line = info.commandline().ok_or("no command")?;
        let args = console_command(&line.to_string_lossy()).ok_or("bad command")?;
        let terminal = terminal().ok_or("no terminal found")?;
        let mut child = std::process::Command::new(terminal)
            .arg("-e")
            .args(args)
            .spawn()
            .map_err(|e| e.to_string())?;
        std::thread::spawn(move || child.wait());
        return Ok(());
    }
    let context = gdk::Display::default().map(|d| d.app_launch_context());
    // The bar blocks a signal for itself; applications must not inherit that.
    let unblock: Box<dyn FnOnce()> = Box::new(|| {
        let _ = nix::sys::signal::SigSet::empty().thread_set_mask();
    });
    const INHERIT: Option<std::os::fd::BorrowedFd<'static>> = None;
    info.launch_uris_as_manager_with_fds(
        &[],
        context.as_ref(),
        glib::SpawnFlags::SEARCH_PATH,
        Some(unblock),
        None,
        INHERIT,
        INHERIT,
        INHERIT,
    )
    .map_err(|e| e.to_string())
}

struct Row {
    button: gtk4::Button,
    icon: gtk4::Image,
    name: Label,
    about: Label,
}

impl Row {
    fn new() -> Self {
        let line = gtk4::Box::new(Orientation::Horizontal, 12);
        let icon = gtk4::Image::new();
        icon.set_pixel_size(30);
        let text = gtk4::Box::new(Orientation::Vertical, 0);
        text.set_valign(Align::Center);
        let label = |class: &str| {
            let l = Label::new(None);
            l.add_css_class(class);
            l.set_xalign(0.0);
            l.set_ellipsize(pango::EllipsizeMode::End);
            l
        };
        let (name, about) = (label("launch-name"), label("note-app"));
        text.append(&name);
        text.append(&about);
        line.append(&icon);
        line.append(&text);
        let button = gtk4::Button::builder()
            .child(&line)
            .focusable(false)
            .build();
        button.add_css_class("launch-row");
        Self {
            button,
            icon,
            name,
            about,
        }
    }
}

pub struct Launcher {
    surface: Rc<Surface>,
    anchor: gtk4::Widget,
    page: Page,
    entry: gtk4::Entry,
    nothing: Label,
    rows: Vec<Row>,
    apps: RefCell<Vec<App>>,
    stale: Rc<Cell<bool>>,
    counts: RefCell<HashMap<String, u32>>,
    found: RefCell<Vec<usize>>,
    selected: Cell<usize>,
    first: Cell<usize>,
    _monitor: gio::AppInfoMonitor,
}

impl Launcher {
    pub fn new(surface: &Rc<Surface>, anchor: &impl IsA<gtk4::Widget>) -> Rc<Self> {
        let body = gtk4::Box::new(Orientation::Vertical, 4);
        body.set_size_request(WIDTH, -1);
        let entry = gtk4::Entry::new();
        entry.set_placeholder_text(Some("Search applications"));
        entry.set_icon_from_icon_name(
            gtk4::EntryIconPosition::Primary,
            Some("system-search-symbolic"),
        );
        entry.add_css_class("launch-entry");
        body.append(&entry);
        let nothing = Label::new(Some("Nothing found"));
        nothing.add_css_class("dash-muted");
        nothing.set_size_request(-1, 44);
        body.append(&nothing);
        let rows = (0..ROWS).map(|_| Row::new()).collect::<Vec<_>>();
        for row in &rows {
            body.append(&row.button);
        }

        let monitor = gio::AppInfoMonitor::get();
        let stale = Rc::new(Cell::new(true));
        let flag = stale.clone();
        monitor.connect_changed(move |_| flag.set(true));

        let launcher = Rc::new(Self {
            surface: surface.clone(),
            anchor: anchor.clone().upcast(),
            page: surface.page(&body),
            entry,
            nothing,
            rows,
            apps: RefCell::default(),
            stale,
            counts: RefCell::default(),
            found: RefCell::default(),
            selected: Cell::new(0),
            first: Cell::new(0),
            _monitor: monitor,
        });

        let weak = Rc::downgrade(&launcher);
        launcher.entry.connect_changed(move |_| {
            if let Some(l) = weak.upgrade() {
                l.search();
            }
        });
        let weak = Rc::downgrade(&launcher);
        launcher.entry.connect_activate(move |_| {
            if let Some(l) = weak.upgrade() {
                l.launch(l.selected.get());
            }
        });
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let weak = Rc::downgrade(&launcher);
        keys.connect_key_pressed(move |_, key, _, _| {
            let step = match key {
                gdk::Key::Down | gdk::Key::Tab => 1,
                gdk::Key::Up | gdk::Key::ISO_Left_Tab => -1,
                gdk::Key::Page_Down => ROWS as isize,
                gdk::Key::Page_Up => -(ROWS as isize),
                _ => return glib::Propagation::Proceed,
            };
            if let Some(l) = weak.upgrade() {
                l.step(step);
            }
            glib::Propagation::Stop
        });
        launcher.entry.add_controller(keys);
        // Once it is out of sight, let go of the icons too.
        let weak = Rc::downgrade(&launcher);
        launcher.page.on_hidden(move || {
            if let Some(l) = weak.upgrade() {
                for row in &l.rows {
                    row.icon.clear();
                }
            }
            glib::idle_add_local_once(trim_memory);
        });
        for (i, row) in launcher.rows.iter().enumerate() {
            let weak = Rc::downgrade(&launcher);
            row.button.connect_clicked(move |_| {
                if let Some(l) = weak.upgrade() {
                    l.launch(l.first.get() + i);
                }
            });
        }
        launcher
    }

    pub fn toggle(&self) {
        if !self.page.is_shown() {
            if self.stale.replace(false) {
                self.apps.replace(load_apps());
            }
            if let Some(file) = counts_file() {
                self.counts.replace(read_counts(&file));
            }
            self.entry.set_text("");
            self.search();
        }
        self.surface
            .toggle_with_keyboard(&self.page, &self.anchor, &self.entry);
    }

    fn search(&self) {
        let found = {
            let (apps, counts) = (self.apps.borrow(), self.counts.borrow());
            rank(
                apps.iter().map(|a| {
                    let used = counts.get(&a.id).copied().unwrap_or(0);
                    (a.key.as_str(), a.extra.as_str(), used)
                }),
                &self.entry.text(),
            )
        };
        self.found.replace(found);
        self.selected.set(0);
        self.first.set(0);
        self.show();
    }

    fn step(&self, by: isize) {
        let last = self.found.borrow().len().saturating_sub(1);
        self.selected
            .set(self.selected.get().saturating_add_signed(by).min(last));
        self.first
            .set(scroll_to(self.first.get(), self.selected.get(), ROWS));
        self.show();
    }

    fn show(&self) {
        let (apps, found) = (self.apps.borrow(), self.found.borrow());
        self.nothing.set_visible(found.is_empty());
        for (i, row) in self.rows.iter().enumerate() {
            let at = self.first.get() + i;
            let app = found.get(at).and_then(|i| apps.get(*i));
            row.button.set_visible(app.is_some());
            let Some(app) = app else { continue };
            row.name.set_text(&app.name);
            row.about.set_text(&app.about);
            row.about.set_visible(!app.about.is_empty());
            match app.info.icon() {
                Some(icon) => row.icon.set_from_gicon(&icon),
                None => row.icon.set_icon_name(Some("application-x-executable")),
            }
            if at == self.selected.get() {
                row.button.add_css_class("on");
            } else {
                row.button.remove_css_class("on");
            }
        }
    }

    fn launch(&self, position: usize) {
        let target = {
            let (apps, found) = (self.apps.borrow(), self.found.borrow());
            found
                .get(position)
                .and_then(|i| apps.get(*i))
                .map(|a| (a.info.clone(), a.id.clone()))
        };
        let Some((info, id)) = target else { return };
        self.surface.dismiss();
        if let Err(error) = launch(&info) {
            eprintln!("[launcher] {id}: {error}");
            return;
        }
        let mut counts = self.counts.borrow_mut();
        let n = counts.entry(id).or_default();
        *n = n.saturating_add(1);
        if let Some(file) = counts_file()
            && let Err(error) = write_counts(&file, &counts)
        {
            eprintln!("[launcher] {}: {error}", file.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rank_puts_the_best_match_first() {
        let apps = [
            ("files", "file manager nautilus", 0),
            ("firefox", "web browser firefox", 0),
            ("camara", "webcam", 0),
            ("visual studio code", "editor code", 0),
            ("system monitor", "", 50),
        ];
        let first = |q: &str| rank(apps.iter().copied(), q).first().map(|i| apps[*i].0);
        let cases = [
            ("start of the name", "fire", Some("firefox")),
            ("accents and case", "CÁM", Some("camara")),
            ("a later word", "code", Some("visual studio code")),
            ("what it is", "browser", Some("firefox")),
            ("its program", "nautilus", Some("files")),
            ("letters in order", "vsc", Some("visual studio code")),
            ("words in any order", "web fire", Some("firefox")),
            ("spaces around", "  fire ", Some("firefox")),
            ("use decides when empty", "", Some("system monitor")),
            ("nothing", "zzz", None),
        ];
        for (name, query, want) in cases {
            assert_eq!(first(query), want, "{name}");
        }
    }

    #[test]
    fn use_never_beats_a_better_match() {
        let apps = [("my code", "", 1000), ("code", "", 0), ("codec", "", 0)];
        assert_eq!(rank(apps.iter().copied(), "code"), [1, 2, 0]);
    }

    #[test]
    fn scroll_keeps_the_selection_in_view() {
        for (first, selected, want) in [(0, 0, 0), (0, 6, 0), (0, 7, 1), (5, 2, 2), (3, 5, 3)] {
            assert_eq!(scroll_to(first, selected, 7), want, "{first} {selected}");
        }
    }

    #[test]
    fn console_command_drops_the_codes() {
        assert_eq!(console_command("vim %F").unwrap(), ["vim"]);
        assert_eq!(
            console_command("sh -c 'a b' 100%").unwrap(),
            ["sh", "-c", "a b", "100%"]
        );
        assert!(console_command("'open").is_none());
    }

    #[test]
    fn counts_survive_a_round_trip_and_a_bad_file() {
        let dir = std::env::temp_dir().join(format!("vibebar-launch-{}", std::process::id()));
        let file = dir.join("deep/launches.json");
        assert!(read_counts(&file).is_empty());
        let counts = HashMap::from([("a.desktop".to_string(), 3)]);
        write_counts(&file, &counts).unwrap();
        assert_eq!(read_counts(&file), counts);
        std::fs::write(&file, "{broken").unwrap();
        assert!(read_counts(&file).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
