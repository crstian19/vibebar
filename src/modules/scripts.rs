//! Waybar-style custom module: runs a command on an interval and shows its output.
//!
//! Stdout is either plain text or one JSON object per run with `text`, `tooltip`
//! and `class` (string or array), the same contract as Waybar's `return-type: json`.
use crate::modules::ui;
use crate::runtime;
use gtk4::prelude::*;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

pub struct Script {
    /// CSS name of the widget, e.g. `custom-vpn`.
    pub name: &'static str,
    pub command: &'static str,
    pub interval_secs: u64,
    /// `{}` is replaced with the text.
    pub format: &'static str,
    /// Whether `text` is Pango markup (Waybar `escape: false`). Otherwise it is escaped.
    pub markup: bool,
    pub on_click: Option<&'static str>,
    pub on_middle: Option<&'static str>,
    pub on_right: Option<&'static str>,
    /// Refresh on SIGRTMIN+N, like Waybar's `signal`.
    pub signal: Option<i32>,
}

impl Script {
    pub const fn new(name: &'static str, command: &'static str, interval_secs: u64) -> Self {
        Self {
            name,
            command,
            interval_secs,
            format: "{}",
            markup: false,
            on_click: None,
            on_middle: None,
            on_right: None,
            signal: None,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq, Clone)]
pub struct Output {
    pub text: String,
    pub tooltip: Option<String>,
    pub class: String,
}

pub fn init(container: &gtk4::Box, script: Script) {
    let (button, label) = ui::markup_button("");
    button.set_widget_name(script.name);
    button.set_visible(false);
    container.append(&button);

    let refresh = Arc::new(tokio::sync::Notify::new());
    if let Some(n) = script.signal {
        crate::signals::on_rtmin(n, refresh.clone());
    }
    let click = |command: &'static str, refresh: Arc<tokio::sync::Notify>| {
        move || {
            let refresh = refresh.clone();
            runtime::handle().spawn(async move {
                match Command::new("sh").arg("-c").arg(command).spawn() {
                    Ok(mut child) => {
                        let _ = child.wait().await;
                        refresh.notify_one();
                    }
                    Err(error) => eprintln!("[scripts] could not launch {command}: {error}"),
                }
            });
        }
    };
    if let Some(command) = script.on_click {
        let f = click(command, refresh.clone());
        button.connect_clicked(move |_| f());
    }
    ui::on_extra_clicks(
        &button,
        script
            .on_middle
            .map(|c| Box::new(click(c, refresh.clone())) as Box<dyn Fn()>),
        script
            .on_right
            .map(|c| Box::new(click(c, refresh.clone())) as Box<dyn Fn()>),
    );

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Output>();
    let format = script.format;
    let markup = script.markup;
    gtk4::glib::MainContext::default().spawn_local(async move {
        let mut last_markup = String::new();
        let mut last_class = String::new();
        while let Some(out) = rx.recv().await {
            button.set_visible(!out.text.is_empty());
            let text = if markup {
                out.text.clone()
            } else {
                ui::escape(&out.text)
            };
            ui::set_markup(&label, &mut last_markup, format.replace("{}", &text));
            button.set_tooltip_markup(out.tooltip.as_deref());
            ui::swap_class(&button, &mut last_class, &out.class);
        }
    });

    let command = script.command;
    let interval = script.interval_secs;
    runtime::handle().spawn(async move {
        let mut last = None;
        loop {
            if let Some(out) = run_command(command).await
                && last.as_ref() != Some(&out)
            {
                let _ = tx.send(out.clone());
                last = Some(out);
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(interval)) => {},
                _ = refresh.notified() => {},
            }
        }
    });
}

/// A hung script (network stall, pacman lock) must not freeze its module.
const RUN_TIMEOUT: Duration = Duration::from_secs(60);

async fn run_command(command: &str) -> Option<Output> {
    let child = Command::new("sh")
        .arg("-c")
        .arg(command)
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(RUN_TIMEOUT, child).await.ok()?.ok()?;
    Some(parse_output(&String::from_utf8_lossy(&output.stdout)))
}

/// Parses one run of a script with Waybar's contract: a JSON object (the whole
/// output or its last line, for scripts that stream), or plain text where line
/// 1 is the text, line 2 the tooltip and line 3 the class.
pub fn parse_output(stdout: &str) -> Output {
    let trimmed = stdout.trim();
    let last = trimmed.lines().last().unwrap_or("").trim();
    if let Some(out) = parse_json(trimmed).or_else(|| parse_json(last)) {
        return out;
    }
    let mut lines = trimmed.lines().map(str::trim);
    let text = lines.next().unwrap_or("").to_string();
    let tooltip = lines.next().filter(|t| !t.is_empty()).map(str::to_string);
    let class = lines
        .next()
        .unwrap_or("")
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string();
    Output {
        text,
        tooltip,
        class,
    }
}

fn parse_json(s: &str) -> Option<Output> {
    let serde_json::Value::Object(json) = serde_json::from_str::<serde_json::Value>(s).ok()? else {
        return None;
    };
    let text = match json.get("text") {
        Some(serde_json::Value::String(s)) => s.trim().to_string(),
        Some(serde_json::Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    let tooltip = json
        .get("tooltip")
        .and_then(|t| t.as_str())
        .filter(|t| !t.is_empty())
        .map(str::to_string);
    let class = match json.get("class") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(a)) => a
            .iter()
            .filter_map(|c| c.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    };
    // GTK takes one class per call; keep the first so swap_class stays simple.
    let class = class.split_whitespace().next().unwrap_or("").to_string();
    Some(Output {
        text,
        tooltip,
        class,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_output_cases() {
        let cases = [
            (
                "plain text",
                "12\n",
                Output {
                    text: "12".into(),
                    ..Default::default()
                },
            ),
            ("empty", "", Output::default()),
            (
                "json with tooltip and class",
                r#"{"text":"<b>on</b>","tooltip":"hi\nthere","class":"exit"}"#,
                Output {
                    text: "<b>on</b>".into(),
                    tooltip: Some("hi\nthere".into()),
                    class: "exit".into(),
                },
            ),
            (
                "json class array keeps first",
                r#"{"text":"x","class":["warning","other"]}"#,
                Output {
                    text: "x".into(),
                    class: "warning".into(),
                    ..Default::default()
                },
            ),
            (
                "streamed json uses the last line",
                "{\"text\":\"old\"}\n{\"text\":\"ok\"}\n",
                Output {
                    text: "ok".into(),
                    ..Default::default()
                },
            ),
            (
                "pretty-printed json",
                "{\n  \"text\": \"ok\",\n  \"class\": \"warning\"\n}\n",
                Output {
                    text: "ok".into(),
                    class: "warning".into(),
                    ..Default::default()
                },
            ),
            (
                "plain text: text, tooltip, class",
                "3\n3 updates pending\nwarning\n",
                Output {
                    text: "3".into(),
                    tooltip: Some("3 updates pending".into()),
                    class: "warning".into(),
                },
            ),
            (
                "json without text is empty",
                r#"{"tooltip":"t"}"#,
                Output {
                    tooltip: Some("t".into()),
                    ..Default::default()
                },
            ),
            (
                "not an object stays text",
                "[1,2]",
                Output {
                    text: "[1,2]".into(),
                    ..Default::default()
                },
            ),
        ];
        for (name, input, want) in cases {
            assert_eq!(parse_output(input), want, "{name}");
        }
    }
}
