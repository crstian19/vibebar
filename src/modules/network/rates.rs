use super::{link::Link, ui};
use std::fs;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::watch;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Rates {
    pub down: u64,
    pub up: u64,
}

#[derive(Clone, Copy)]
struct Sample {
    rx: u64,
    tx: u64,
    at: Instant,
    wall: SystemTime,
}

impl Sample {
    fn read(iface: &str) -> Option<Self> {
        let data = fs::read_to_string("/proc/net/dev").ok()?;
        let (rx, tx) = counters(&data, iface)?;
        Some(Self {
            rx,
            tx,
            at: Instant::now(),
            wall: SystemTime::now(),
        })
    }

    fn since(self, before: Self) -> Option<Rates> {
        let elapsed = self.at.checked_duration_since(before.at)?;
        // Instant can exclude suspend time on Linux. Discard a stale baseline on resume.
        if elapsed.is_zero() || self.wall.duration_since(before.wall).ok()? > Duration::from_secs(3)
        {
            return None;
        }
        let bps = |bytes: u64| (bytes as f64 * 8.0 / elapsed.as_secs_f64()).round() as u64;
        Some(Rates {
            down: bps(self.rx.checked_sub(before.rx)?),
            up: bps(self.tx.checked_sub(before.tx)?),
        })
    }
}

fn counters(data: &str, iface: &str) -> Option<(u64, u64)> {
    let (_, stats) = data
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim() == iface)?;
    let mut fields = stats.split_whitespace();
    Some((fields.next()?.parse().ok()?, fields.nth(7)?.parse().ok()?))
}

pub(super) async fn observe(
    link: watch::Receiver<Option<Link>>,
    visible: watch::Receiver<bool>,
    tx: watch::Sender<Option<Rates>>,
) {
    observe_with(link, visible, tx, Sample::read).await;
}

async fn observe_with(
    mut link: watch::Receiver<Option<Link>>,
    mut visible: watch::Receiver<bool>,
    tx: watch::Sender<Option<Rates>>,
    mut sample: impl FnMut(&str) -> Option<Sample>,
) {
    loop {
        ui::publish(&tx, None);
        let current = link.borrow_and_update().clone();
        let open = *visible.borrow_and_update();
        let measure = async {
            let Some(link) = current.filter(|_| open) else {
                return std::future::pending::<()>().await;
            };
            let mut last = sample(&link.interface);
            tokio::time::sleep(Duration::from_millis(350)).await;
            loop {
                let next = sample(&link.interface);
                ui::publish(&tx, next.zip(last).and_then(|(new, old)| new.since(old)));
                last = next;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        };
        tokio::select! {
            biased;
            _ = tx.closed() => return,
            result = link.changed() => if result.is_err() { return },
            result = visible.changed() => if result.is_err() { return },
            _ = measure => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn samples_only_visible_links_and_restarts_the_baseline_on_change() {
        let link = |name: &str| {
            Some(Link {
                interface: name.to_owned(),
                ip_cidr: String::new(),
                wireless: false,
            })
        };
        let (links, current) = watch::channel(link("eth0"));
        let (show, visible) = watch::channel(false);
        let (tx, mut rates) = watch::channel(None);
        let (calls, mut reads) = tokio::sync::mpsc::unbounded_channel();
        let mut bytes = 0;
        let sampler = tokio::spawn(observe_with(current, visible, tx, move |iface| {
            calls.send(iface.to_owned()).unwrap();
            bytes += 350;
            Some(Sample {
                rx: bytes,
                tx: 0,
                at: tokio::time::Instant::now().into_std(),
                wall: SystemTime::now(),
            })
        }));

        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(reads.is_empty());
        show.send_replace(true);
        assert_eq!(reads.recv().await.as_deref(), Some("eth0"));
        assert_eq!(*rates.borrow(), None);
        rates.changed().await.unwrap();
        assert_eq!(rates.borrow_and_update().unwrap().down, 8000);
        assert_eq!(reads.recv().await.as_deref(), Some("eth0"));
        links.send_replace(link("wlan0"));
        assert_eq!(reads.recv().await.as_deref(), Some("wlan0"));
        assert_eq!(*rates.borrow_and_update(), None);
        show.send_replace(false);
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(reads.is_empty());
        links.send_replace(None);
        show.send_replace(true);
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(reads.is_empty());
        drop(rates);
        sampler.await.unwrap();
    }

    #[test]
    fn reads_both_counters_for_the_correct_interface() {
        let data = " eth01: 999 0 0 0 0 0 0 0 123\n eth0: 0 1 2 3 4 5 6 7 246 9";
        assert_eq!(counters(data, "eth0"), Some((0, 246)));
        assert_eq!(counters(data, "nope"), None);
    }

    #[test]
    fn measures_real_time_and_discards_reset_or_stale_samples() {
        let a = Sample {
            rx: 0,
            tx: 100,
            at: Instant::now(),
            wall: SystemTime::now(),
        };
        let b = Sample {
            rx: 100,
            tx: 300,
            at: a.at + Duration::from_millis(250),
            wall: a.wall + Duration::from_millis(250),
        };
        assert_eq!(
            b.since(a),
            Some(Rates {
                down: 3200,
                up: 6400
            })
        );
        assert_eq!(Sample { tx: 0, ..b }.since(a), None);
        assert_eq!(
            Sample {
                wall: a.wall + Duration::from_secs(300),
                ..b
            }
            .since(a),
            None
        );
        assert_eq!(a.since(a), None);
    }
}
