//! Panels that grow out of the module that opened them (GodGMN's Surface):
//! the card scales up from 0.86 on an overshooting spatial curve while it
//! fades in, and shrinks and fades when we close it ourselves. Only CSS
//! animations on the card widget: nothing runs once it has arrived.

use gtk4::prelude::*;
use gtk4::{Popover, PositionType};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

/// Length of the closing animation in `.shrink` (style.css).
const SHRINK_MS: u64 = 150;
/// Extra room under the card for its shadow (`contents` bottom padding);
/// the popover is moved down by the same amount so the gap to the bar stays.
const SHADOW_ROOM: i32 = 14;

/// Puts `child` in `popover` as an animated card. The growth starts from the
/// edge that faces the module: the bottom for panels above the bar, the left
/// edge for submenus that open to the right.
pub fn card(popover: &Popover, child: &impl IsA<gtk4::Widget>) {
    child.add_css_class("pop-card");
    popover.set_child(Some(child));
    if popover.position() == PositionType::Right {
        popover.add_css_class("from-side");
    } else {
        popover.set_offset(0, SHADOW_ROOM);
    }
    // The class comes off on hide, so adding it again on show restarts the
    // growth. Added here and not on idle: on idle the first frame would show
    // the finished card for a moment before it jumps back to small.
    popover.connect_show(|p| {
        p.remove_css_class("shrink");
        p.add_css_class("grow");
    });
    popover.connect_hide(|p| {
        p.remove_css_class("grow");
        p.remove_css_class("shrink");
    });
}

/// Close timers in flight. Opening or closing again voids the older ones, so
/// a timer from an earlier close cannot cut a later shrink short.
#[derive(Default)]
struct Tickets(Cell<u64>);

impl Tickets {
    /// A new ticket; every ticket handed out before it stops being valid.
    fn issue(&self) -> u64 {
        self.0.set(self.0.get() + 1);
        self.0.get()
    }

    fn valid(&self, ticket: u64) -> bool {
        self.0.get() == ticket
    }
}

/// A card that opens and closes on hover (calendar, usage card).
pub struct HoverCard {
    popover: Popover,
    tickets: Tickets,
}

impl HoverCard {
    pub fn new(popover: &Popover) -> Rc<Self> {
        Rc::new(HoverCard {
            popover: popover.clone(),
            tickets: Tickets::default(),
        })
    }

    /// Opens the card, or grows it back if it is still shrinking.
    pub fn open(&self) {
        self.tickets.issue(); // void a pending close
        let p = &self.popover;
        if !p.is_visible() {
            p.popup();
        } else if p.has_css_class("shrink") {
            p.remove_css_class("shrink");
            p.add_css_class("grow");
        }
    }

    /// Shrinks the card, then hides it unless it was opened again meanwhile.
    pub fn close(self: &Rc<Self>) {
        let p = &self.popover;
        if !p.is_visible() || p.has_css_class("shrink") {
            return;
        }
        // Swap the classes so the card has one animation at a time.
        p.remove_css_class("grow");
        p.add_css_class("shrink");
        let ticket = self.tickets.issue();
        let card = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(SHRINK_MS), move || {
            if let Some(card) = card.upgrade()
                && card.tickets.valid(ticket)
            {
                card.popover.popdown();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_later_open_or_close_voids_older_close_timers() {
        let t = Tickets::default();
        let first_close = t.issue();
        assert!(t.valid(first_close));
        t.issue(); // reopened
        let second_close = t.issue();
        assert!(
            !t.valid(first_close),
            "old timer must not pop the card down"
        );
        assert!(t.valid(second_close));
    }
}
