use gtk4::gio::ApplicationFlags;
use gtk4::prelude::*;
use gtk4::{Application, ApplicationWindow, Box, Orientation};
use gtk4_layer_shell::{Edge, Layer, LayerShell};
use std::cell::OnceCell;

mod modules;
mod runtime;
mod signals;

const BAR_HEIGHT: i32 = 34;
const INPUT_REGION_WIDTH: i32 = 10_000;
/// Outputs narrower than this (logical px) get the short bar: every module at
/// full size needs about 1900.
const COMPACT_BELOW: i32 = 1900;

fn is_compact(width: i32) -> bool {
    // 0: the compositor has not sent the geometry.
    (1..COMPACT_BELOW).contains(&width)
}

fn create_window(
    app: &Application,
    monitor: &gdk4::Monitor,
    sources: &modules::Sources,
    controls: &std::rc::Rc<modules::controls::Controls>,
    hub: Option<&std::rc::Rc<modules::notifications::Hub>>,
) {
    let window = ApplicationWindow::builder()
        .application(app)
        .title("vibebar")
        .build();

    // Layer Shell configuration
    window.init_layer_shell();
    window.set_layer(Layer::Top);
    window.set_namespace(Some("vibebar"));
    window.set_monitor(Some(monitor));

    // Anchor to bottom, left, and right
    window.set_anchor(Edge::Bottom, true);
    window.set_anchor(Edge::Left, true);
    window.set_anchor(Edge::Right, true);

    window.set_default_size(-1, BAR_HEIGHT);

    window.set_exclusive_zone(BAR_HEIGHT);

    let content = gtk4::CenterBox::new();
    content.set_widget_name("main-container");
    content.set_height_request(BAR_HEIGHT - 2);

    // GDK gets per-output geometry directly from the Wayland compositor.
    // Allow for rounding in logical dimensions when fractional scaling is used.
    let update_padding = |monitor: &gdk4::Monitor, content: &gtk4::CenterBox| {
        let geometry = monitor.geometry();
        let width = f64::from(geometry.width());
        let height = f64::from(geometry.height());
        let ultrawide = height > 0.0 && (width / height / (32.0 / 9.0) - 1.0).abs() < 0.01;
        if ultrawide {
            content.add_css_class("ultrawide");
        } else {
            content.remove_css_class("ultrawide");
        }
    };
    update_padding(monitor, &content);
    let weak_content = content.downgrade();
    monitor.connect_geometry_notify(move |monitor| {
        if let Some(content) = weak_content.upgrade() {
            update_padding(monitor, &content);
        }
    });

    let left = Box::new(Orientation::Horizontal, 6);
    let center = Box::new(Orientation::Horizontal, 0);
    let right = Box::new(Orientation::Horizontal, 6);

    // No SizeGroup: forcing equal sides made the bar wider than a 16:9 monitor
    // once the right side (long track titles) outgrew the left. CenterBox keeps
    // the workspaces centred while there is room.

    left.set_halign(gtk4::Align::Start);
    center.set_halign(gtk4::Align::Center);
    right.set_halign(gtk4::Align::Fill);

    content.set_start_widget(Some(&left));
    content.set_center_widget(Some(&center));
    content.set_end_widget(Some(&right));

    // Push right modules to the right edge
    let right_spacer = Box::new(Orientation::Horizontal, 0);
    right_spacer.set_hexpand(true);
    right.append(&right_spacer);

    // Brand rail on top, bar content below. The gradient drifts in steps, which
    // is most of what the bar costs (2.8 % of a core against 0.3 % on a
    // Framework 13), so a laptop keeps it still. VIBEBAR_RAIL=live|static decides.
    let animate_rail = match std::env::var("VIBEBAR_RAIL").as_deref() {
        Ok("static") => false,
        Ok("live") => true,
        _ => sources.laptop.is_none(),
    };
    let rail = modules::glow::rail(animate_rail);
    let column = Box::new(Orientation::Vertical, 0);
    column.set_widget_name("bar");
    content.set_vexpand(true);
    column.append(&rail);
    column.append(&content);
    // Ripple on press and hand cursor over buttons, for every button in the bar.
    let layered = modules::press::install(window.upcast_ref(), &column);
    window.set_child(Some(&layered));

    // Limit input to the bar itself, even if the compositor allocates extra surface height.
    window.connect_realize(|w| {
        if let Some(surface) = w.surface() {
            let input_y = (w.height() - BAR_HEIGHT).max(0);
            let rect = cairo::RectangleInt::new(0, input_y, INPUT_REGION_WIDTH, BAR_HEIGHT);
            let region = cairo::Region::create_rectangle(&rect);
            surface.set_input_region(Some(&region));
        }
    });

    let panels = modules::surface::Surface::new(app, monitor);

    // Same layout as the old Waybar config.
    use modules::scripts::{self, Script};
    use modules::system::{self, Sensor};

    // Modules sit in rounded pills, grouped like the glow design.
    let pill = |parent: &Box| {
        let b = Box::new(Orientation::Horizontal, 0);
        b.add_css_class("pill");
        b.set_valign(gtk4::Align::Center);
        parent.append(&b);
        b
    };
    // Optional tag to tell bars apart while comparing builds (BAR_TAG=GTK).
    if let Ok(tag) = std::env::var("BAR_TAG") {
        let l = gtk4::Label::new(Some(&tag));
        l.add_css_class("bar-tag");
        l.set_valign(gtk4::Align::Center);
        left.append(&l);
    }
    let compact = is_compact(monitor.geometry().width());
    let sys_pill = pill(&left);
    let left = &sys_pill;
    if !compact {
        system::disk(left, "/");
    }
    system::memory(left, compact);
    system::cpu(left, compact);
    system::temperature(
        left,
        "CPU",
        &[Sensor::HwmonName("k10temp"), Sensor::HwmonName("coretemp")],
        compact,
    );
    if !compact {
        system::temperature(left, "GPU", &[Sensor::HwmonName("amdgpu")], false);
        system::temperature(
            left,
            "NVME",
            &[
                Sensor::DeviceDir("/sys/devices/pci0000:00/0000:00:01.1/0000:01:00.0/nvme/nvme0"),
                Sensor::HwmonName("nvme"),
            ],
            false,
        );
        system::temperature(
            left,
            "RCKT",
            &[Sensor::DeviceDir(
                "/sys/devices/pci0000:00/0000:00:01.2/0000:02:00.2/0000:03:04.0/0000:04:00.0/nvme/nvme1",
            )],
            false,
        );
    }
    scripts::init(
        left,
        Script {
            format: "<span foreground='#ff9f43'>\u{f6e2}</span> {}",
            markup: true,
            on_click: Some("~/.config/waybar/scripts/on-click-pacman.sh"),
            signal: Some(8),
            ..Script::new("custom-paru", "paru -Qu | wc -l", 3600)
        },
    );

    modules::workspaces::init(&center, monitor.connector().map(|c| c.to_string()), &[]);
    modules::dashboard::init(&center, &panels, &sources.weather, &sources.media);

    let media_pill = pill(&right);
    use modules::media::{MAX_CHARS, MAX_CHARS_COMPACT};
    let max_chars = if compact {
        MAX_CHARS_COMPACT
    } else {
        MAX_CHARS
    };
    modules::media::init(&media_pill, &sources.media, "spotifast", max_chars);
    let info_pill = pill(&right);
    if !compact {
        modules::aqi::init(&info_pill);
    }
    modules::weather::init(&info_pill, &sources.weather);
    if !compact {
        modules::ping::init(&info_pill);
    }
    // Claude on the bar; its hover card also carries NaN's credits.
    let usage = Box::new(Orientation::Horizontal, 0);
    info_pill.append(&usage);
    let usage_card = modules::usage_card::UsageCard::new(&usage, &panels);
    modules::claude::init(&usage, usage_card.clone(), compact);
    modules::nan::init(usage_card);
    let net_pill = pill(&right);
    let brightness = sources.laptop.as_ref().and_then(|l| l.brightness.as_ref());
    let osd = modules::osd::Osd::new(&panels, &center, brightness);
    modules::pulseaudio::init(&net_pill, &panels, &osd);
    modules::vpn::init(&net_pill);
    let network = modules::network::init(&net_pill, &sources.network, compact);
    let connections = modules::connections::Connections::attach(&panels, &network);
    if let Some(laptop) = &sources.laptop {
        laptop.init(&pill(&right), &panels, compact);
    }
    let clock_pill = pill(&right);
    modules::clock::init(&clock_pill, &panels);

    if let Some(backend) = &sources.tray {
        let tray_pill = pill(&right);
        modules::tray::init(&tray_pill, backend);
    }

    let name = monitor.connector().map(|c| c.to_string());
    let last_pill = pill(&right);
    let notifications =
        hub.map(|hub| modules::notifications::View::add(hub, name.clone(), &last_pill, &panels));
    let power = modules::power_menu::PowerMenu::new(&last_pill, &panels);
    let launcher = modules::launcher::Launcher::new(&panels, &center);
    controls.add(modules::controls::Output {
        name: name.clone(),
        osd,
        power,
        launcher,
        connections,
        notifications,
    });

    // Modules hold the panel weakly; the bar's window owns it.
    let (controls, hub) = (controls.clone(), hub.cloned());
    window.connect_destroy(move |_| {
        if let Some(hub) = &hub {
            hub.remove(name.as_deref());
        }
        controls.remove(name.as_deref());
        panels.close_window();
    });

    window.present();
}

fn main() {
    // Set the mask before GTK or Tokio can spawn threads: all threads must
    // inherit it so SIGUSR2 is consumed by sigwait instead of terminating us.
    let mut restart_signal = nix::sys::signal::SigSet::empty();
    restart_signal.add(nix::sys::signal::Signal::SIGUSR2);
    restart_signal
        .thread_block()
        .expect("failed to block SIGUSR2");
    std::thread::spawn(move || {
        loop {
            match restart_signal.wait() {
                Ok(_) => {
                    glib::idle_add_once(|| {
                        if let Err(error) = restart() {
                            eprintln!("[restart] failed to restart: {error}");
                        }
                    });
                }
                Err(error) => {
                    eprintln!("[restart] signal wait failed: {error}");
                    break;
                }
            }
        }
    });

    let app = Application::builder()
        .application_id("me.crstian.vibebar")
        .flags(ApplicationFlags::ALLOW_REPLACEMENT | ApplicationFlags::REPLACE)
        .build();

    let sources = OnceCell::new();
    app.connect_activate(move |app| {
        if !app.windows().is_empty() {
            return;
        }
        // Load CSS once
        let provider = gtk4::CssProvider::new();
        // Load the user's restored style.css
        provider.load_from_string(include_str!("style.css"));

        let sources = sources.get_or_init(modules::Sources::new);

        if let Some(display) = gdk4::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );

            let controls = std::rc::Rc::<modules::controls::Controls>::default();
            let brightness = sources.laptop.as_ref().and_then(|l| l.brightness.as_ref());
            controls.install(app, brightness);

            let hub = modules::notifications::Hub::start();

            // Create window for each monitor
            let monitors = display.monitors();
            for i in 0..monitors.n_items() {
                if let Some(monitor) = monitors
                    .item(i)
                    .and_then(|m| m.downcast::<gdk4::Monitor>().ok())
                {
                    create_window(app, &monitor, sources, &controls, hub.as_ref());
                }
            }
        }
    });

    app.run();
}

fn restart() -> Result<(), std::boxed::Box<dyn std::error::Error>> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let exe = std::env::current_exe()?;
    let path = CString::new(exe.as_os_str().as_bytes())?;
    let args = std::env::args_os()
        .map(|arg| CString::new(arg.as_bytes()))
        .collect::<Result<Vec<_>, _>>()?;
    nix::unistd::execv(&path, &args)
        .map(|never| match never {})
        .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::is_compact;

    #[test]
    fn only_narrow_outputs_are_compact() {
        let cases = [
            (1440, true, "Framework 13 panel at scale 2"),
            (1899, true, "just under"),
            (1920, false, "full HD"),
            (2560, false, "desktop"),
            (0, false, "geometry not known yet"),
        ];
        for (width, want, name) in cases {
            assert_eq!(is_compact(width), want, "{name}");
        }
    }
}
