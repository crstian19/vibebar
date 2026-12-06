//! Waybar's `signal` option: `pkill -RTMIN+N vibebar` refreshes the modules
//! registered for N.
use crate::runtime;
use std::sync::Arc;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::Notify;

/// Notifies `refresh` every time SIGRTMIN+`n` arrives.
pub fn on_rtmin(n: i32, refresh: Arc<Notify>) {
    let raw = libc::SIGRTMIN() + n;
    if raw > libc::SIGRTMAX() {
        eprintln!("[signals] RTMIN+{n} is past SIGRTMAX");
        return;
    }
    runtime::handle().spawn(async move {
        let Ok(mut sig) = signal(SignalKind::from_raw(raw)) else {
            eprintln!("[signals] could not listen for RTMIN+{n}");
            return;
        };
        while sig.recv().await.is_some() {
            refresh.notify_one();
        }
    });
}
