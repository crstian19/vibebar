use crate::runtime;
use tokio::process::Command;

pub(super) fn run(args: [&'static str; 3]) {
    runtime::handle().spawn(async move {
        match Command::new("wpctl").args(args).status().await {
            Ok(status) if status.success() => {}
            Ok(status) => eprintln!("wpctl {args:?} exited with {status}"),
            Err(error) => eprintln!("wpctl {args:?} failed: {error}"),
        }
    });
}
