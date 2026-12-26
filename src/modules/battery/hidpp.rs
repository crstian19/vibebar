//! Logitech Bolt receivers, spoken to with HID++ over hidraw (the kernel's
//! logitech-dj driver does not handle Bolt yet).
//!
//! Nothing here polls. At start, and whenever the receiver reports that a
//! device (re)connected, the device is asked for its battery once; it is awake
//! at that moment anyway. After that the device sends a battery event by
//! itself when the level changes. A device that stops answering (asleep) is
//! left alone until the receiver reports it again.
use super::{Gadget, Kind};
use crate::modules::ui;
use async_io::Async;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

/// Logitech Bolt receiver.
const RECEIVER: &str = "0000046D:0000C548";
const SHORT: u8 = 0x10;
const LONG: u8 = 0x11;
const RECEIVER_INDEX: u8 = 0xFF;
/// Marks our requests; the device echoes it, and its own events carry 0.
const SWID: u8 = 0x0A;
const UNIFIED_BATTERY: u16 = 0x1004;
const DEVICE_NAME: u16 = 0x0005;
const ANSWER_WITHIN: Duration = Duration::from_secs(3);
/// When no receiver is plugged in, look again this often (a sysfs listing).
const LOOK_AGAIN: Duration = Duration::from_secs(30);

/// Receiver register writes sent once when the receiver is opened: turn on
/// connection notifications (what Solaar and the kernel driver do), then ask
/// for a connection notification for every paired device.
pub(super) fn hello() -> [Vec<u8>; 2] {
    [
        vec![SHORT, RECEIVER_INDEX, 0x80, 0x00, 0x00, 0x09, 0x00],
        vec![SHORT, RECEIVER_INDEX, 0x80, 0x02, 0x02, 0x00, 0x00],
    ]
}

fn request(slot: u8, feature: u8, function: u8, params: &[u8]) -> Vec<u8> {
    let mut packet = vec![0; 20];
    packet[..4].copy_from_slice(&[LONG, slot, feature, (function << 4) | SWID]);
    packet[4..4 + params.len()].copy_from_slice(params);
    packet
}

fn get_feature(slot: u8, feature: u16) -> Vec<u8> {
    request(slot, 0x00, 0x00, &feature.to_be_bytes())
}

/// Device type in the receiver's connection notification.
fn kind(info: u8) -> Kind {
    match info & 0x0F {
        2 | 8 | 9 => Kind::Mouse,
        1 | 3 => Kind::Keyboard,
        _ => Kind::Other,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Idle,
    BatteryFeature,
    Status,
    NameFeature,
    NameLength,
    Name,
}

#[derive(Debug)]
struct Slot {
    kind: Kind,
    connected: bool,
    battery: Option<u8>,
    name_feature: Option<u8>,
    name_length: usize,
    name: Vec<u8>,
    level: Option<(u8, bool)>,
    step: Step,
    deadline: Option<Instant>,
    /// Wireless product id from the connection notification.
    wpid: [u8; 2],
}

impl Slot {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            connected: false,
            battery: None,
            name_feature: None,
            name_length: 0,
            name: Vec::new(),
            level: None,
            step: Step::Idle,
            deadline: None,
            wpid: [0, 0],
        }
    }

    fn name(&self) -> String {
        let name = String::from_utf8_lossy(&self.name);
        let name = name.trim_matches(char::from(0)).trim();
        if name.is_empty() {
            match self.kind {
                Kind::Keyboard => "Logitech keyboard".into(),
                _ => "Logitech mouse".into(),
            }
        } else {
            name.to_string()
        }
    }
}

/// HID++ conversation with one receiver, without any I/O: feed it the
/// packets read from the receiver and send the packets it returns.
#[derive(Debug, Default)]
pub(super) struct Tracker {
    slots: BTreeMap<u8, Slot>,
}

impl Tracker {
    pub fn gadgets(&self) -> Vec<Gadget> {
        self.slots
            .values()
            .filter(|slot| slot.connected)
            .filter_map(|slot| {
                let (percent, charging) = slot.level?;
                Some(Gadget {
                    kind: slot.kind,
                    name: slot.name(),
                    percent,
                    charging,
                })
            })
            .collect()
    }

    /// Earliest moment an unanswered request gives up.
    pub fn deadline(&self) -> Option<Instant> {
        self.slots.values().filter_map(|slot| slot.deadline).min()
    }

    /// Devices that did not answer in time are asleep: stop asking them.
    pub fn expire(&mut self, now: Instant) {
        for slot in self.slots.values_mut() {
            if slot.deadline.is_some_and(|deadline| deadline <= now) {
                slot.step = Step::Idle;
                slot.deadline = None;
            }
        }
    }

    pub fn on_packet(&mut self, packet: &[u8], now: Instant) -> Vec<Vec<u8>> {
        if packet.len() < 7 {
            return Vec::new();
        }
        let (report, index, sub) = (packet[0], packet[1], packet[2]);
        // Unpaired from the receiver.
        if report == SHORT && sub == 0x40 && index != RECEIVER_INDEX {
            self.slots.remove(&index);
            return Vec::new();
        }
        // Connection notification from the receiver.
        if report == SHORT && sub == 0x41 && index != RECEIVER_INDEX {
            let connected = packet[4] & 0x40 == 0;
            let wpid = [packet[5], packet[6]];
            let slot = self
                .slots
                .entry(index)
                .or_insert_with(|| Slot::new(kind(packet[4])));
            if slot.wpid != wpid {
                // Another device in this slot: forget what we learnt about the old one.
                *slot = Slot::new(kind(packet[4]));
                slot.wpid = wpid;
            }
            slot.kind = kind(packet[4]);
            slot.connected = connected;
            if !connected {
                slot.level = None;
                slot.step = Step::Idle;
                slot.deadline = None;
                return Vec::new();
            }
            return match slot.battery {
                Some(feature) => {
                    self.ask(index, Step::Status, request(index, feature, 1, &[]), now)
                }
                None => self.ask(
                    index,
                    Step::BatteryFeature,
                    get_feature(index, UNIFIED_BATTERY),
                    now,
                ),
            };
        }
        let Some(slot) = self.slots.get_mut(&index) else {
            return Vec::new();
        };
        // Errors: HID++ 1.0 (short, 0x8F) or 2.0 (long, 0xFF). Both echo the
        // failed request's function byte; give up only when it was ours.
        if (sub == 0x8F || (report == LONG && sub == 0xFF)) && packet[4] & 0x0F == SWID {
            slot.step = Step::Idle;
            slot.deadline = None;
            return Vec::new();
        }
        if report != LONG || packet.len() < 20 {
            return Vec::new();
        }
        let swid = packet[3] & 0x0F;
        // Battery event sent by the device on its own.
        if swid == 0 && Some(sub) == slot.battery && packet[3] >> 4 == 0 {
            slot.level = Some(level(packet));
            return Vec::new();
        }
        if swid != SWID {
            return Vec::new();
        }
        match slot.step {
            Step::BatteryFeature if sub == 0x00 => {
                if packet[4] == 0 {
                    // No battery feature: nothing to show for this device.
                    slot.step = Step::Idle;
                    slot.deadline = None;
                    return Vec::new();
                }
                slot.battery = Some(packet[4]);
                self.ask(index, Step::Status, request(index, packet[4], 1, &[]), now)
            }
            Step::Status if Some(sub) == slot.battery => {
                slot.level = Some(level(packet));
                if slot.name_feature.is_some() {
                    slot.step = Step::Idle;
                    slot.deadline = None;
                    return Vec::new();
                }
                self.ask(
                    index,
                    Step::NameFeature,
                    get_feature(index, DEVICE_NAME),
                    now,
                )
            }
            Step::NameFeature if sub == 0x00 => {
                if packet[4] == 0 {
                    slot.step = Step::Idle;
                    slot.deadline = None;
                    return Vec::new();
                }
                slot.name_feature = Some(packet[4]);
                self.ask(
                    index,
                    Step::NameLength,
                    request(index, packet[4], 0, &[]),
                    now,
                )
            }
            Step::NameLength if Some(sub) == slot.name_feature => {
                slot.name_length = usize::from(packet[4]);
                slot.name.clear();
                self.next_name_chunk(index, now)
            }
            Step::Name if Some(sub) == slot.name_feature => {
                let missing = slot.name_length - slot.name.len();
                slot.name.extend_from_slice(&packet[4..4 + missing.min(16)]);
                self.next_name_chunk(index, now)
            }
            _ => Vec::new(),
        }
    }

    fn next_name_chunk(&mut self, index: u8, now: Instant) -> Vec<Vec<u8>> {
        let slot = &self.slots[&index];
        match slot.name_feature {
            Some(feature) if slot.name.len() < slot.name_length => {
                let offset = slot.name.len() as u8;
                self.ask(
                    index,
                    Step::Name,
                    request(index, feature, 1, &[offset]),
                    now,
                )
            }
            _ => {
                let slot = self.slots.get_mut(&index).expect("slot exists");
                slot.step = Step::Idle;
                slot.deadline = None;
                Vec::new()
            }
        }
    }

    fn ask(&mut self, index: u8, step: Step, packet: Vec<u8>, now: Instant) -> Vec<Vec<u8>> {
        let slot = self.slots.get_mut(&index).expect("slot exists");
        slot.step = step;
        slot.deadline = Some(now + ANSWER_WITHIN);
        vec![packet]
    }
}

/// Unified Battery status and event: percentage, level flags, charging state
/// (1 charging, 2 slow charging, 3 full on the cable). Devices without a
/// percentage send 0 and only the level flags; map those like Solaar does.
fn level(packet: &[u8]) -> (u8, bool) {
    let percent = match (packet[4], packet[5]) {
        (0, flags) if flags & 0x08 != 0 => 90,
        (0, flags) if flags & 0x04 != 0 => 50,
        (0, flags) if flags & 0x02 != 0 => 20,
        (0, flags) if flags & 0x01 != 0 => 5,
        (percent, _) => percent.min(100),
    };
    (percent, matches!(packet[6], 1..=3))
}

/// The receiver's HID++ interface: vendor usage page 0xFF00 with the long
/// report (id 0x11).
pub(super) fn is_hidpp(descriptor: &[u8]) -> bool {
    descriptor.starts_with(&[0x06, 0x00, 0xFF])
        && descriptor.windows(2).any(|pair| pair == [0x85, LONG])
}

fn find_receiver() -> Option<PathBuf> {
    let entries = std::fs::read_dir("/sys/class/hidraw").ok()?;
    entries.filter_map(Result::ok).find_map(|entry| {
        let device = entry.path().join("device");
        let uevent = std::fs::read_to_string(device.join("uevent")).ok()?;
        if !uevent
            .lines()
            .any(|line| line == format!("HID_ID=0003:{RECEIVER}"))
        {
            return None;
        }
        let descriptor = std::fs::read(device.join("report_descriptor")).ok()?;
        is_hidpp(&descriptor).then(|| Path::new("/dev").join(entry.file_name()))
    })
}

pub(super) async fn observe(tx: watch::Sender<Vec<Gadget>>) {
    loop {
        if let Some(path) = find_receiver() {
            if let Err(error) = talk(&path, &tx).await {
                eprintln!("[battery] {}: {error}", path.display());
            }
            ui::publish(&tx, Vec::new());
        }
        tokio::time::sleep(LOOK_AGAIN).await;
    }
}

async fn talk(path: &Path, tx: &watch::Sender<Vec<Gadget>>) -> std::io::Result<()> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let fd = Async::new_nonblocking(file)?;
    let mut tracker = Tracker::default();
    for packet in hello() {
        send(&fd, &packet).await?;
    }
    let mut buf = [0u8; 64];
    loop {
        let read = fd.read_with(|mut file| file.read(&mut buf));
        let read = match tracker.deadline() {
            Some(deadline) => tokio::time::timeout_at(deadline, read).await.ok(),
            None => Some(read.await),
        };
        let now = Instant::now();
        match read {
            None => tracker.expire(now),
            Some(Ok(0)) => return Ok(()),
            Some(Ok(n)) => {
                for packet in tracker.on_packet(&buf[..n], now) {
                    send(&fd, &packet).await?;
                }
            }
            Some(Err(error)) => return Err(error),
        }
        ui::publish(tx, tracker.gadgets());
    }
}

/// hidraw takes one whole report per write.
async fn send(fd: &Async<std::fs::File>, packet: &[u8]) -> std::io::Result<()> {
    fd.write_with(|mut file| file.write(packet)).await.map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOT: u8 = 2;

    fn connected(info: u8) -> Vec<u8> {
        vec![SHORT, SLOT, 0x41, 0x10, info, 0x31, 0xB0]
    }

    fn reply(feature: u8, function: u8, swid: u8, params: &[u8]) -> Vec<u8> {
        let mut packet = vec![0; 20];
        packet[..4].copy_from_slice(&[LONG, SLOT, feature, (function << 4) | swid]);
        packet[4..4 + params.len()].copy_from_slice(params);
        packet
    }

    /// Plays the conversation of the real LIFT mouse: battery feature at
    /// index 8, name feature at index 3.
    fn connect_lift(tracker: &mut Tracker, now: Instant) {
        let name = b"LIFT VERTICAL ERGONOMIC MOUSE";
        let out = tracker.on_packet(&connected(0x02), now);
        assert_eq!(out, vec![get_feature(SLOT, UNIFIED_BATTERY)]);
        let out = tracker.on_packet(&reply(0, 0, SWID, &[8]), now);
        assert_eq!(out, vec![request(SLOT, 8, 1, &[])]);
        let out = tracker.on_packet(&reply(8, 1, SWID, &[50, 4, 0]), now);
        assert_eq!(out, vec![get_feature(SLOT, DEVICE_NAME)]);
        let out = tracker.on_packet(&reply(0, 0, SWID, &[3]), now);
        assert_eq!(out, vec![request(SLOT, 3, 0, &[])]);
        let out = tracker.on_packet(&reply(3, 0, SWID, &[name.len() as u8]), now);
        assert_eq!(out, vec![request(SLOT, 3, 1, &[0])]);
        let out = tracker.on_packet(&reply(3, 1, SWID, &name[..16]), now);
        assert_eq!(out, vec![request(SLOT, 3, 1, &[16])]);
        let out = tracker.on_packet(&reply(3, 1, SWID, &name[16..]), now);
        assert!(out.is_empty());
    }

    #[test]
    fn a_connected_mouse_reports_name_and_level() {
        let now = Instant::now();
        let mut tracker = Tracker::default();
        connect_lift(&mut tracker, now);
        assert_eq!(
            tracker.gadgets(),
            vec![Gadget {
                kind: Kind::Mouse,
                name: "LIFT VERTICAL ERGONOMIC MOUSE".into(),
                percent: 50,
                charging: false,
            }]
        );
        assert_eq!(tracker.deadline(), None, "nothing left to ask");
    }

    #[test]
    fn battery_events_update_without_asking() {
        let now = Instant::now();
        let mut tracker = Tracker::default();
        connect_lift(&mut tracker, now);
        let out = tracker.on_packet(&reply(8, 0, 0, &[49, 4, 1]), now);
        assert!(out.is_empty());
        let gadget = &tracker.gadgets()[0];
        assert_eq!((gadget.percent, gadget.charging), (49, true));
    }

    #[test]
    fn disconnect_hides_and_reconnect_asks_only_the_level() {
        let now = Instant::now();
        let mut tracker = Tracker::default();
        connect_lift(&mut tracker, now);
        assert!(tracker.on_packet(&connected(0x42), now).is_empty());
        assert!(tracker.gadgets().is_empty(), "link lost: hidden");
        // Feature indexes and name are cached: one request on reconnect.
        let out = tracker.on_packet(&connected(0x02), now);
        assert_eq!(out, vec![request(SLOT, 8, 1, &[])]);
        assert!(
            tracker
                .on_packet(&reply(8, 1, SWID, &[45, 4, 0]), now)
                .is_empty()
        );
        assert_eq!(tracker.gadgets()[0].percent, 45);
        assert_eq!(tracker.gadgets()[0].name, "LIFT VERTICAL ERGONOMIC MOUSE");
    }

    #[test]
    fn a_reconnect_that_gets_no_answer_shows_no_stale_level() {
        let now = Instant::now();
        let mut tracker = Tracker::default();
        connect_lift(&mut tracker, now);
        tracker.on_packet(&connected(0x42), now);
        tracker.on_packet(&connected(0x02), now);
        tracker.expire(now + ANSWER_WITHIN);
        assert!(tracker.gadgets().is_empty());
    }

    #[test]
    fn a_sleeping_device_is_not_asked_again() {
        let now = Instant::now();
        let mut tracker = Tracker::default();
        assert_eq!(tracker.on_packet(&connected(0x02), now).len(), 1);
        assert_eq!(tracker.deadline(), Some(now + ANSWER_WITHIN));
        tracker.expire(now + ANSWER_WITHIN);
        assert_eq!(tracker.deadline(), None);
        assert!(tracker.gadgets().is_empty(), "no level yet: hidden");
        // A late answer to the abandoned request is ignored.
        assert!(tracker.on_packet(&reply(0, 0, SWID, &[8]), now).is_empty());
    }

    #[test]
    fn errors_and_foreign_packets_stop_the_conversation() {
        let now = Instant::now();
        let mut tracker = Tracker::default();
        tracker.on_packet(&connected(0x02), now);
        let error = [SHORT, SLOT, 0x8F, 0x00, 0x0A, 0x09, 0x00];
        assert!(tracker.on_packet(&error, now).is_empty());
        assert_eq!(tracker.deadline(), None);
        // Packets for unknown slots, short garbage and the receiver are ignored.
        assert!(
            tracker
                .on_packet(&[LONG, 5, 0, SWID, 1, 0, 0], now)
                .is_empty()
        );
        assert!(tracker.on_packet(&[SHORT, 2], now).is_empty());
        assert!(tracker.gadgets().is_empty());
    }

    #[test]
    fn device_without_a_battery_feature_shows_nothing() {
        let now = Instant::now();
        let mut tracker = Tracker::default();
        tracker.on_packet(&connected(0x01), now);
        assert!(tracker.on_packet(&reply(0, 0, SWID, &[0]), now).is_empty());
        assert_eq!(tracker.deadline(), None);
        assert!(tracker.gadgets().is_empty());
    }

    #[test]
    fn devices_without_a_percentage_report_their_level_flags() {
        let at = |pct, flags| level(&reply(8, 1, SWID, &[pct, flags, 0])).0;
        assert_eq!(at(0, 0x08), 90);
        assert_eq!(at(0, 0x04), 50);
        assert_eq!(at(0, 0x02), 20);
        assert_eq!(at(0, 0x01), 5);
        assert_eq!(at(0, 0x00), 0);
        assert_eq!(at(73, 0x04), 73, "a real percentage wins");
        assert_eq!(at(150, 0x08), 100);
    }

    #[test]
    fn unpairing_removes_the_device() {
        let now = Instant::now();
        let mut tracker = Tracker::default();
        connect_lift(&mut tracker, now);
        let unpaired = [SHORT, SLOT, 0x40, 0x02, 0x00, 0x00, 0x00];
        assert!(tracker.on_packet(&unpaired, now).is_empty());
        assert!(tracker.gadgets().is_empty());
    }

    #[test]
    fn another_device_in_the_slot_starts_from_scratch() {
        let now = Instant::now();
        let mut tracker = Tracker::default();
        connect_lift(&mut tracker, now);
        let keyboard = [SHORT, SLOT, 0x41, 0x10, 0x01, 0x59, 0xB3];
        let out = tracker.on_packet(&keyboard, now);
        assert_eq!(out, vec![get_feature(SLOT, UNIFIED_BATTERY)]);
        assert!(tracker.gadgets().is_empty(), "the mouse's level is gone");
    }

    #[test]
    fn errors_for_other_programs_do_not_stop_us() {
        let now = Instant::now();
        let mut tracker = Tracker::default();
        tracker.on_packet(&connected(0x02), now);
        // An error answering a request with software id 1 (Solaar, say).
        let mut theirs = reply(0, 0, 0, &[]);
        theirs[2..6].copy_from_slice(&[0xFF, 0x00, 0x01, 0x05]);
        assert!(tracker.on_packet(&theirs, now).is_empty());
        assert!(tracker.deadline().is_some(), "still waiting for our answer");
        let out = tracker.on_packet(&reply(0, 0, SWID, &[8]), now);
        assert_eq!(out, vec![request(SLOT, 8, 1, &[])]);
    }

    #[test]
    fn device_kinds_and_receiver_interface() {
        assert_eq!(kind(0x02), Kind::Mouse);
        assert_eq!(kind(0x41), Kind::Keyboard);
        assert_eq!(kind(0x04), Kind::Other);
        // Real descriptor heads of the Bolt receiver's interfaces.
        let hidpp = [
            0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x85, 0x10, 0x95, 0x06, 0x09, 0x02, 0xA1,
            0x01, 0x85, 0x11, 0x95, 0x13,
        ];
        let mouse = [0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x85, 0x02];
        assert!(is_hidpp(&hidpp));
        assert!(!is_hidpp(&mouse));
        assert!(!is_hidpp(&hidpp[..9]), "no long report");
    }

    #[test]
    fn hello_enables_notifications_then_lists_devices() {
        let [flags, arrival] = hello();
        assert_eq!(flags, [0x10, 0xFF, 0x80, 0x00, 0x00, 0x09, 0x00]);
        assert_eq!(arrival, [0x10, 0xFF, 0x80, 0x02, 0x02, 0x00, 0x00]);
    }
}
