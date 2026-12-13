pub mod aqi;
pub mod audio;
pub mod battery;
pub mod brightness;
pub mod clock;
pub mod cpu;
pub mod disk;
pub mod gpu;
pub mod mic;
pub mod mpris;
pub mod network;
pub mod power_profile;
pub mod ram;
pub mod scripts;
pub mod stats;
pub mod tray;
pub mod ui;
pub mod volume;
pub mod workspaces;
mod wpctl;

/// One set of producers for the lifetime of the application, shared by every output.
pub struct Sources {
    pub tray: Option<tray::TrayBackend>,
    pub media: mpris::Media,
    pub network: network::Network,
    pub workspaces: workspaces::Workspaces,
    pub audio: audio::Audio,
    pub stats: stats::Stats,
    pub brightness: tokio::sync::watch::Receiver<Option<u32>>,
    pub aqi: tokio::sync::watch::Receiver<String>,
    pub updates: scripts::Script,
    pub power: tokio::sync::watch::Receiver<Option<power_profile::Profile>>,
    pub clock: clock::Clock,
}

impl Sources {
    pub fn new() -> Self {
        Self {
            tray: crate::runtime::init().block_on(tray::TrayBackend::new()),
            media: mpris::start(),
            network: network::start(),
            workspaces: workspaces::start(),
            audio: audio::start(),
            stats: stats::start(),
            brightness: brightness::start(),
            aqi: aqi::start(),
            updates: scripts::start(
                "checkupdates | wc -l",
                3600,
                "",
                Some("footclient -e paru"),
            ),
            power: power_profile::start(),
            clock: clock::start(),
        }
    }
}
