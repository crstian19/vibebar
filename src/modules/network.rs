mod link;
mod rates;
mod wifi;

use super::ui;
use gtk4::prelude::*;
use gtk4::{Box, EventControllerMotion, Label, Orientation, Popover};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;
use tokio::sync::watch;

#[derive(PartialEq)]
struct Connection {
    link: link::Link,
    wifi: wifi::Wifi,
}

impl Connection {
    fn label(&self) -> String {
        let icon = if self.link.wireless { "" } else { "" };
        let ip = self.link.ip_cidr.split('/').next().unwrap_or_default();
        match self.wifi.ssid.as_deref() {
            Some(ssid) => format!("{icon} {ssid} {ip}"),
            None => format!("{icon} {ip}"),
        }
    }
}

pub struct Network {
    connection: watch::Receiver<Option<Connection>>,
    rates: watch::Receiver<Option<rates::Rates>>,
    viewers: Rc<Cell<usize>>,
    visible: watch::Sender<bool>,
}

pub fn start() -> Network {
    let (link_tx, link) = watch::channel(None);
    let (connection_tx, connection) = watch::channel(None);
    let (visible, open) = watch::channel(false);
    let (rate_tx, rates) = watch::channel(None);
    let runtime = crate::runtime::handle();
    runtime.spawn(link::observe(link_tx));
    runtime.spawn(rates::observe(link.clone(), open.clone(), rate_tx));
    glib::MainContext::default().spawn_local(wifi::observe(link, open, connection_tx));
    Network {
        connection,
        rates,
        viewers: Rc::new(Cell::new(0)),
        visible,
    }
}

pub fn init(container: &Box, network: &Network) {
    let button = ui::empty_button();
    let label = Label::new(None);
    button.set_child(Some(&label));
    container.append(&button);
    button.connect_clicked(|_| ui::launch("footclient", &["nmtui"]));

    let popover = Popover::builder()
        .css_classes(["standard-popover", "network-popover"])
        .position(gtk4::PositionType::Top)
        .autohide(false)
        .has_arrow(false)
        .build();
    popover.set_parent(&button);
    let details = Box::new(Orientation::Vertical, 4);
    popover.set_child(Some(&details));
    let line = |class: &str| {
        let label = Label::builder().halign(gtk4::Align::Start).build();
        label.add_css_class(class);
        details.append(&label);
        label
    };
    let title = line("popover-title");
    let ip = line("popover-info");
    let wifi = line("popover-info");
    let stats = line("popover-stats");

    let mut last_text = String::new();
    ui::bind(&label, &network.connection, move |label, connection| {
        let text = connection
            .as_ref()
            .map_or_else(|| " Disconnected".to_owned(), Connection::label);
        ui::set_label(label, &mut last_text, text);
        let Some(info) = connection else {
            title.set_text("Disconnected");
            ip.set_visible(false);
            wifi.set_visible(false);
            return;
        };
        let kind = if info.link.wireless {
            "WiFi"
        } else {
            "Ethernet"
        };
        title.set_text(&format!(
            "{} · {kind}",
            info.wifi.ssid.as_deref().unwrap_or("Internet")
        ));
        ip.set_visible(true);
        ip.set_text(&info.link.ip_cidr);
        let detail = match (info.wifi.strength, info.wifi.frequency) {
            (Some(s), Some(f)) => format!("Strength: {s}%  Freq: {f}MHz"),
            (Some(s), None) => format!("Strength: {s}%"),
            (None, Some(f)) => format!("Freq: {f}MHz"),
            (None, None) => String::new(),
        };
        wifi.set_visible(!detail.is_empty());
        wifi.set_text(&detail);
    });
    ui::bind(&stats, &network.rates, |label, rates| {
        label.set_text(&rates.map_or_else(
            || "↓ —   ↑ —".into(),
            |rates| {
                format!(
                    "↓ {:>5}bps   ↑ {:>5}bps",
                    format_speed(rates.down),
                    format_speed(rates.up)
                )
            },
        ));
    });

    // A single sampler runs while at least one monitor actually shows the popover.
    let viewers = network.viewers.clone();
    let visible = network.visible.clone();
    popover.connect_map(move |_| {
        viewers.set(viewers.get() + 1);
        if viewers.get() == 1 {
            visible.send_replace(true);
        }
    });
    let viewers = network.viewers.clone();
    let visible = network.visible.clone();
    popover.connect_unmap(move |_| {
        viewers.set(viewers.get().saturating_sub(1));
        if viewers.get() == 0 {
            visible.send_replace(false);
        }
    });

    // GTK can emit leave on the button as the popover maps under the pointer.
    let over_button = Rc::new(Cell::new(false));
    let over_popover = Rc::new(Cell::new(false));
    for (widget, over) in [
        (button.upcast_ref::<gtk4::Widget>(), over_button.clone()),
        (popover.upcast_ref::<gtk4::Widget>(), over_popover.clone()),
    ] {
        let motion = EventControllerMotion::new();
        let popup = popover.downgrade();
        let entered = over.clone();
        motion.connect_enter(move |_, _, _| {
            entered.set(true);
            if let Some(p) = popup.upgrade() {
                p.popup();
            }
        });
        let popup = popover.downgrade();
        let button_hover = over_button.clone();
        let popup_hover = over_popover.clone();
        motion.connect_leave(move |_| {
            over.set(false);
            let popup = popup.clone();
            let button_hover = button_hover.clone();
            let popup_hover = popup_hover.clone();
            glib::timeout_add_local_once(Duration::from_millis(250), move || {
                if !button_hover.get()
                    && !popup_hover.get()
                    && let Some(p) = popup.upgrade()
                {
                    p.popdown();
                }
            });
        });
        widget.add_controller(motion);
    }
}

fn format_speed(bits: u64) -> String {
    if bits < 1000 {
        bits.to_string()
    } else if bits < 1_000_000 {
        format!("{:.1}K", bits as f64 / 1000.0)
    } else {
        format!("{:.1}M", bits as f64 / 1_000_000.0)
    }
}
