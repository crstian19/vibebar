use gtk4::prelude::*;
use gtk4::{Button, Label};
use tokio::sync::watch;

/// Keep one current value. Slow or newly attached monitors never replay a backlog.
pub fn publish<T: PartialEq>(tx: &watch::Sender<T>, next: T) {
    tx.send_if_modified(|current| {
        if *current == next {
            return false;
        }
        *current = next;
        true
    });
}

/// The widget owns the subscription. The listener must not keep the widget alive.
pub fn bind<W: IsA<gtk4::Widget>, T: 'static>(
    widget: &W,
    state: &watch::Receiver<T>,
    mut render: impl FnMut(&W, &T) + 'static,
) {
    let weak = widget.downgrade();
    let mut rx = state.clone();
    render(widget, &rx.borrow_and_update());
    let task = glib::MainContext::default().spawn_local(async move {
        while rx.changed().await.is_ok() {
            let Some(widget) = weak.upgrade() else { break };
            render(&widget, &rx.borrow_and_update());
        }
    });
    widget.add_weak_ref_notify_local(move || task.abort());
}

pub fn empty_button() -> Button {
    let button = Button::new();
    button.add_css_class("btn");
    button
}

pub fn label_button(label_text: &str) -> (Button, Label) {
    let label = Label::builder().label(label_text).build();
    label.set_overflow(gtk4::Overflow::Visible);
    label.set_margin_start(1);

    let button = empty_button();
    button.set_overflow(gtk4::Overflow::Visible);
    button.set_child(Some(&label));

    (button, label)
}

/// Button whose label is Pango markup, for modules that colour parts of their text.
pub fn markup_button(markup: &str) -> (Button, Label) {
    let (button, label) = label_button("");
    label.set_use_markup(true);
    label.set_markup(markup);
    (button, label)
}

pub fn set_markup(label: &Label, cache: &mut String, markup: String) {
    if markup != *cache {
        label.set_markup(&markup);
        *cache = markup;
    }
}

/// Runs a shell command without blocking the UI and reaps it so no zombie is left.
pub fn spawn_sh(command: &str) {
    match std::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(error) => eprintln!("[ui] could not launch {command}: {error}"),
    }
}

/// Wires middle and right clicks; the left click stays on `connect_clicked`.
pub fn on_extra_clicks(
    widget: &impl IsA<gtk4::Widget>,
    middle: Option<std::boxed::Box<dyn Fn()>>,
    right: Option<std::boxed::Box<dyn Fn()>>,
) {
    if middle.is_none() && right.is_none() {
        return;
    }
    let gesture = gtk4::GestureClick::new();
    gesture.set_button(0);
    gesture.connect_released(move |g, _, _, _| match g.current_button() {
        2 => {
            if let Some(f) = &middle {
                f();
            }
        }
        3 => {
            if let Some(f) = &right {
                f();
            }
        }
        _ => {}
    });
    widget.add_controller(gesture);
}

/// Replaces the previous state class (warning, critical...) with a new one.
pub fn swap_class(widget: &impl IsA<gtk4::Widget>, cache: &mut String, class: &str) {
    if class == cache.as_str() {
        return;
    }
    if !cache.is_empty() {
        widget.remove_css_class(cache);
    }
    if !class.is_empty() {
        widget.add_css_class(class);
    }
    *cache = class.to_string();
}

/// Escapes text for a markup label.
pub fn escape(text: &str) -> String {
    glib::markup_escape_text(text).to_string()
}

/// Cuts to `max` characters (not bytes), ending in an ellipsis like Waybar's max-length.
pub fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}
