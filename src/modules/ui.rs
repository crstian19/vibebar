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

pub fn launch(program: &'static str, args: &[&str]) {
    let mut command = tokio::process::Command::new(program);
    command.args(args);
    crate::runtime::handle().spawn(async move {
        if let Err(error) = command.status().await {
            eprintln!("Could not launch {program}: {error}");
        }
    });
}

pub fn button(label: &str) -> Button {
    let button = Button::builder().label(label).build();
    button.add_css_class("btn");
    button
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

pub fn set_label(label: &Label, cache: &mut String, text: String) {
    if text != *cache {
        label.set_label(&text);
        *cache = text;
    }
}
