use super::ui;
use pulse::callbacks::ListResult;
use pulse::context::subscribe::{Facility, InterestMaskSet, Operation};
use pulse::context::{Context, FlagSet, State};
use pulse::mainloop::standard::Mainloop;
use pulse::volume::Volume;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use tokio::sync::watch;

pub struct Audio {
    pub volume: watch::Receiver<Option<(u32, bool)>>,
    pub muted: watch::Receiver<bool>,
}

pub fn start() -> Audio {
    let (volume_tx, volume) = watch::channel(None);
    let (mic_tx, muted) = watch::channel(false);
    std::thread::Builder::new()
        .name("vibebar-audio".into())
        .spawn(move || {
            let mut delay = 1;
            while !volume_tx.is_closed() || !mic_tx.is_closed() {
                if listen(&volume_tx, &mic_tx).is_some() {
                    delay = 1;
                }
                ui::publish(&mic_tx, false);
                ui::publish(&volume_tx, None);
                std::thread::sleep(Duration::from_secs(delay));
                delay = (delay * 2).min(30);
            }
        })
        .expect("failed to start audio observer");
    Audio { volume, muted }
}

#[derive(Default)]
struct Device {
    name: Option<String>,
    index: Option<u32>,
    dirty: bool,
    pending: bool,
}

impl Device {
    fn set_default(&mut self, name: Option<&str>) {
        if self.name.as_deref() != name {
            self.name = name.map(str::to_owned);
            self.index = None;
            self.dirty = name.is_some();
        }
    }

    fn changed(&mut self, index: u32) {
        if self.index.is_none_or(|current| current == index) {
            self.dirty = true;
        }
    }

    fn request(&mut self) -> Option<String> {
        if !self.dirty || self.pending {
            return None;
        }
        let name = self.name.clone()?;
        self.dirty = false;
        self.pending = true;
        Some(name)
    }
}

#[derive(Default)]
struct Devices {
    server_dirty: bool,
    server_pending: bool,
    sink: Device,
    source: Device,
}

fn listen(volume: &watch::Sender<Option<(u32, bool)>>, mic: &watch::Sender<bool>) -> Option<()> {
    let mut mainloop = Mainloop::new()?;
    let mut context = Context::new(&mainloop, "vibebar-p4")?;
    context.connect(None, FlagSet::NOFLAGS, None).ok()?;
    while context.get_state() != State::Ready {
        if !context.get_state().is_good() || !mainloop.iterate(true).is_success() {
            return None;
        }
    }

    let devices = Rc::new(RefCell::new(Devices {
        server_dirty: true,
        ..Default::default()
    }));
    let events = devices.clone();
    context.set_subscribe_callback(Some(Box::new(move |facility, op, index| {
        let mut d = events.borrow_mut();
        match (facility, op) {
            (Some(Facility::Sink), Some(Operation::Changed)) => d.sink.changed(index),
            (Some(Facility::Source), Some(Operation::Changed)) => d.source.changed(index),
            _ => d.server_dirty = true,
        }
    })));
    context.subscribe(
        InterestMaskSet::SINK | InterestMaskSet::SOURCE | InterestMaskSet::SERVER,
        |_| {},
    );

    // Callbacks just record dirty devices. Issue at most one query for each device
    // between blocking dispatches, including during bursts of volume changes.
    let api = context.introspect();
    while context.get_state() == State::Ready {
        let mut d = devices.borrow_mut();
        if d.server_dirty && !d.server_pending {
            d.server_pending = true;
            d.server_dirty = false;
            let devices = devices.clone();
            let mic = mic.clone();
            let volume = volume.clone();
            api.get_server_info(move |server| {
                let mut d = devices.borrow_mut();
                d.server_pending = false;
                d.sink.set_default(server.default_sink_name.as_deref());
                d.source.set_default(server.default_source_name.as_deref());
                if d.sink.name.is_none() {
                    ui::publish(&volume, None);
                }
                if d.source.name.is_none() {
                    ui::publish(&mic, false);
                }
            });
        }
        if let Some(name) = d.sink.request() {
            let devices = devices.clone();
            let volume = volume.clone();
            api.get_sink_info_by_name(&name, move |result| {
                let device = &mut devices.borrow_mut().sink;
                if let ListResult::Item(sink) = result {
                    if sink.name.as_deref() == device.name.as_deref() {
                        device.index = Some(sink.index);
                        let percent = (sink.volume.avg().0 as f64 * 100.0 / Volume::NORMAL.0 as f64)
                            .round() as u32;
                        ui::publish(&volume, Some((percent, sink.mute)));
                    }
                } else {
                    device.pending = false;
                }
            });
        }
        if let Some(name) = d.source.request() {
            let devices = devices.clone();
            let mic = mic.clone();
            api.get_source_info_by_name(&name, move |result| {
                let device = &mut devices.borrow_mut().source;
                if let ListResult::Item(source) = result {
                    if source.name.as_deref() == device.name.as_deref() {
                        device.index = Some(source.index);
                        ui::publish(&mic, source.mute);
                    }
                } else {
                    device.pending = false;
                }
            });
        }
        drop(d);
        if !mainloop.iterate(true).is_success() {
            break;
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_queries_default_and_collapses_bursts() {
        let mut d = Device::default();
        d.set_default(Some("speaker"));
        assert_eq!(d.request().as_deref(), Some("speaker"));
        d.index = Some(42);
        d.changed(11);
        assert!(!d.dirty);
        d.changed(42);
        d.changed(42);
        assert_eq!(d.request(), None);
        d.pending = false;
        assert!(d.request().is_some());
        assert!(!d.dirty);
        d.set_default(Some("headphones"));
        assert_eq!(d.index, None);
        assert!(d.dirty);
    }
}
