use crate::modules::ui;
use crate::runtime;
use gtk4::prelude::*;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

pub struct Script {
    label: tokio::sync::watch::Receiver<String>,
    click: Option<String>,
    refresh: Arc<tokio::sync::Notify>,
}

pub fn start(
    command: &'static str,
    interval_secs: u64,
    prefix: &'static str,
    click_command: Option<&str>,
) -> Script {
    let (tx, label) = tokio::sync::watch::channel(format!("{prefix} ..."));
    let refresh = Arc::new(tokio::sync::Notify::new());
    let trigger = refresh.clone();
    runtime::handle().spawn(async move {
        loop {
            if let Some(text) = run_command(command).await {
                let text = if prefix.is_empty() {
                    text
                } else {
                    format!("{prefix} {text}")
                };
                ui::publish(&tx, text);
            }
            tokio::select! {
                _ = tx.closed() => break,
                _ = tokio::time::sleep(Duration::from_secs(interval_secs)) => {},
                _ = trigger.notified() => {},
            }
        }
    });
    Script {
        label,
        click: click_command.map(str::to_owned),
        refresh,
    }
}

pub fn init(container: &gtk4::Box, script: &Script) {
    let button = ui::empty_button();
    container.append(&button);
    ui::bind(&button, &script.label, |button, text| {
        button.set_label(text)
    });
    if let Some(command) = script.click.clone() {
        let trigger = script.refresh.clone();
        button.connect_clicked(move |_| {
            let command = command.clone();
            let trigger = trigger.clone();
            runtime::handle().spawn(async move {
                match spawn_command(&command) {
                    Ok(mut child) => {
                        if let Err(error) = child.wait().await {
                            eprintln!("[scripts] click command failed: {error}");
                        }
                        trigger.notify_one();
                    }
                    Err(error) => eprintln!("[scripts] could not launch {command}: {error}"),
                }
            });
        });
    }
}

async fn run_command(command: &str) -> Option<String> {
    if command.trim() == "checkupdates | wc -l" {
        let output = Command::new("checkupdates").output().await.ok()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Some(stdout.lines().count().to_string());
    }

    let output = if shell_required(command) {
        Command::new("sh")
            .arg("-c")
            .arg(command)
            .output()
            .await
            .ok()?
    } else {
        let mut parts = command.split_whitespace();
        let program = parts.next()?;
        Command::new(program).args(parts).output().await.ok()?
    };

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    Some(parse_display_text(&stdout))
}

fn spawn_command(command: &str) -> std::io::Result<tokio::process::Child> {
    if shell_required(command) {
        Command::new("sh").arg("-c").arg(command).spawn()
    } else {
        let mut parts = command.split_whitespace();
        let Some(program) = parts.next() else {
            return Command::new("true").spawn();
        };
        Command::new(program).args(parts).spawn()
    }
}

fn parse_display_text(stdout: &str) -> String {
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(stdout) {
        json["text"].as_str().unwrap_or(stdout).trim().to_string()
    } else {
        stdout.trim().to_string()
    }
}

fn shell_required(command: &str) -> bool {
    command.chars().any(|c| {
        matches!(
            c,
            '|' | '&' | ';' | '<' | '>' | '$' | '`' | '"' | '\'' | '(' | ')'
        )
    })
}
