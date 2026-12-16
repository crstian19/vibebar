pub mod aqi;
pub mod battery;
pub mod bluetooth;
pub mod brightness;
pub mod claude;
pub mod clock;
pub mod connections;
pub mod controls;
pub mod dashboard;
pub mod dbus;
pub mod glow;
pub mod launcher;
pub mod media;
pub mod mixer;
pub mod motion;
pub mod nan;
pub mod network;
pub mod notifications;
pub mod osd;
pub mod ping;
pub mod power_menu;
pub mod power_panel;
pub mod power_profile;
pub mod press;
pub mod pulseaudio;
pub mod scripts;
pub mod surface;
pub mod system;
pub mod tray;
pub mod ui;
pub mod usage_card;
pub mod vpn;
pub mod weather;
pub mod workspaces;
mod wpctl;

/// Producers that live as long as the application and are shared by every
/// output, so a second monitor does not double the work.
pub struct Sources {
    pub tray: Option<tray::TrayBackend>,
    pub network: network::Network,
    pub laptop: Option<Laptop>,
    pub weather: weather::State,
    pub media: tokio::sync::watch::Receiver<media::Track>,
}

/// Only on a machine with a battery; a desktop starts none of this.
pub struct Laptop {
    battery: tokio::sync::watch::Receiver<Option<battery::Battery>>,
    pub brightness: Option<brightness::Brightness>,
    profile: power_profile::Profiles,
}

impl Laptop {
    fn start(sys: &std::path::Path) -> Option<Self> {
        let packs = battery::find(sys);
        (!packs.is_empty()).then(|| Self {
            battery: battery::start(packs),
            brightness: brightness::find(sys).map(brightness::start),
            profile: power_profile::start(),
        })
    }

    pub fn init(
        &self,
        container: &gtk4::Box,
        surface: &std::rc::Rc<surface::Surface>,
        compact: bool,
    ) {
        let button = battery::init(container, &self.battery, compact);
        let panel =
            power_panel::PowerPanel::new(&self.battery, self.brightness.as_ref(), &self.profile);
        surface.attach(&button, &panel.body, surface::Open::Hover, panel.replay());
        if let Some(brightness) = &self.brightness {
            brightness::init(container, brightness);
        }
        power_profile::init(container, &self.profile);
    }
}

impl Sources {
    pub fn new() -> Self {
        Self {
            tray: crate::runtime::init().block_on(tray::TrayBackend::new()),
            network: network::start(),
            laptop: Laptop::start(&sys_root()),
            weather: weather::start(),
            media: media::start("spotifast"),
        }
    }
}

/// `/sys`, or a fake tree to try the laptop modules on a desktop.
fn sys_root() -> std::path::PathBuf {
    std::env::var_os("VIBEBAR_SYS").map_or_else(|| "/sys".into(), Into::into)
}
