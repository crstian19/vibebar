use gtk4::gio::ApplicationFlags;
use gtk4::prelude::*;
use gtk4::{Application, ApplicationWindow, Box, Orientation};
use gtk4_layer_shell::{Edge, Layer, LayerShell};
use std::cell::OnceCell;

mod modules;
mod runtime;

const BAR_HEIGHT: i32 = 24;
const INPUT_REGION_WIDTH: i32 = 10_000;

fn create_window(app: &Application, monitor: &gdk4::Monitor, sources: &modules::Sources) {
    let window = ApplicationWindow::builder()
        .application(app)
        .title("vibebar-p4")
        .build();

    // Layer Shell configuration
    window.init_layer_shell();
    window.set_layer(Layer::Top);
    window.set_namespace(Some("vibebar-p4"));
    window.set_monitor(Some(monitor));

    // Anchor to bottom, left, and right
    window.set_anchor(Edge::Bottom, true);
    window.set_anchor(Edge::Left, true);
    window.set_anchor(Edge::Right, true);

    window.set_default_size(-1, BAR_HEIGHT);

    window.set_exclusive_zone(BAR_HEIGHT);

    let content = gtk4::CenterBox::new();
    content.set_widget_name("main-container");
    content.set_height_request(BAR_HEIGHT);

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

    let left = Box::new(Orientation::Horizontal, 0);
    let center = Box::new(Orientation::Horizontal, 0);
    let right = Box::new(Orientation::Horizontal, 0);

    // SizeGroup ensures left and right take equal width (Ultrawide support)
    let size_group = gtk4::SizeGroup::new(gtk4::SizeGroupMode::Horizontal);
    size_group.add_widget(&left);
    size_group.add_widget(&right);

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

    window.set_child(Some(&content));

    // Limit input to the bar itself, even if the compositor allocates extra surface height.
    window.connect_realize(|w| {
        if let Some(surface) = w.surface() {
            let input_y = (w.allocated_height() - BAR_HEIGHT).max(0);
            let rect = cairo::RectangleInt::new(0, input_y, INPUT_REGION_WIDTH, BAR_HEIGHT);
            let region = cairo::Region::create_rectangle(&rect);
            surface.set_input_region(Some(&region));
        }
    });

    // Initialize modules - Left (User Layout)
    modules::stats::init(&window, &left, &sources.stats);

    // Initialize modules - Center
    modules::workspaces::init(&center, &sources.workspaces);

    modules::mpris::init(&right, &sources.media);
    modules::scripts::init(&right, &sources.updates);

    modules::network::init(&right, &sources.network);
    modules::aqi::init(&right, &sources.aqi);
    modules::battery::init(&right, &sources.stats.battery);
    modules::brightness::init(&right, &sources.brightness);
    modules::power_profile::init(&right, &sources.power);

    modules::mic::init(&right, &sources.audio);
    modules::volume::init(&right, &sources.audio);

    modules::clock::init(&right, &sources.clock);

    if let Some(backend) = &sources.tray {
        modules::tray::init(&right, backend);
    }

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
        .application_id("com.github.hal.vibebar-p4")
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
        provider.load_from_data(include_str!("style.css"));

        let sources = sources.get_or_init(modules::Sources::new);

        if let Some(display) = gdk4::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );

            // Create window for each monitor
            let monitors = display.monitors();
            for i in 0..monitors.n_items() {
                if let Some(monitor) = monitors
                    .item(i)
                    .and_then(|m| m.downcast::<gdk4::Monitor>().ok())
                {
                    create_window(app, &monitor, sources);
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
