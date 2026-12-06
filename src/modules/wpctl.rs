use crate::runtime;
use tokio::process::Command;

pub(super) fn run<const N: usize>(args: [&'static str; N]) {
    runtime::handle().spawn(async move {
        match Command::new("wpctl").args(args).status().await {
            Ok(status) if status.success() => {}
            Ok(status) => eprintln!("wpctl {args:?} exited with {status}"),
            Err(error) => eprintln!("wpctl {args:?} failed: {error}"),
        }
    });
}
