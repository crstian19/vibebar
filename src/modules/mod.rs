pub mod aqi;
pub mod battery;
pub mod claude;
pub mod clock;
pub mod glow;
pub mod media;
pub mod mixer;
pub mod motion;
pub mod nan;
pub mod network;
pub mod ping;
pub mod press;
pub mod pulseaudio;
pub mod scripts;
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
    pub battery: battery::Battery,
}

impl Sources {
    pub fn new() -> Self {
        Self {
            tray: crate::runtime::init().block_on(tray::TrayBackend::new()),
            network: network::start(),
            battery: battery::start(),
        }
    }
}
