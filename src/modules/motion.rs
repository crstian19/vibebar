//! Panels that grow out of the module that opened them (GodGMN's Surface):
//! the card scales up from 0.86 on an overshooting spatial curve while it
//! fades in. Used by the tray menus; panels are in surface.rs. Only CSS
//! animations on the card widget: nothing runs once it has arrived.

use gtk4::prelude::*;
use gtk4::{Popover, PositionType};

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
        p.add_css_class("grow");
    });
    popover.connect_hide(|p| {
        p.remove_css_class("grow");
    });
}
