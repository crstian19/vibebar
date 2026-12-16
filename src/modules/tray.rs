use crate::modules::ui;
use gtk4::prelude::*;
use gtk4::{Box, Button, GestureClick, Image, Orientation, Popover, PositionType};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use system_tray::client::{ActivateRequest, Client, Event, UpdateEvent};
use system_tray::data::BaseMap;
use system_tray::item::{IconPixmap, Status, StatusNotifierItem};
use system_tray::menu::{MenuItem, MenuType};
use tokio::sync::{broadcast, mpsc, watch};

const ICON_SIZE: i32 = 22;

#[derive(PartialEq)]
struct Icon {
    name: Option<String>,
    theme_path: Option<String>,
    pixmaps: Vec<IconPixmap>,
}

impl Icon {
    /// Applies a NewIcon update. system-tray sends `None` for a property it
    /// could not fetch, so that keeps the old value instead of blanking it.
    fn updated(&self, name: Option<String>, pixmaps: Option<Vec<IconPixmap>>) -> Self {
        Self {
            name: name.or_else(|| self.name.clone()),
            theme_path: self.theme_path.clone(),
            pixmaps: pixmaps.unwrap_or_else(|| self.pixmaps.clone()),
        }
    }
}

struct Item {
    icon: Arc<Icon>,
    visible: bool,
}

impl Item {
    fn new(item: StatusNotifierItem) -> Self {
        Self {
            icon: Arc::new(Icon {
                name: item.icon_name,
                theme_path: item.icon_theme_path,
                pixmaps: item.icon_pixmap.unwrap_or_default(),
            }),
            visible: visible(item.status),
        }
    }
}

fn visible(status: Status) -> bool {
    matches!(status, Status::Active | Status::NeedsAttention)
}

type Items = HashMap<String, Item>;
type Actions = mpsc::UnboundedSender<ActivateRequest>;

pub struct TrayBackend {
    state: watch::Receiver<Items>,
    actions: Actions,
    // system-tray already keeps current menus and applies property diffs.
    menus: Arc<Mutex<BaseMap>>,
}

impl TrayBackend {
    pub async fn new() -> Option<Self> {
        let client = Client::new().await.ok()?;
        let mut events = client.subscribe();
        let menus = client.items();
        let source = menus.clone();
        let snapshot = move || {
            source
                .lock()
                .unwrap()
                .iter()
                .map(|(id, (item, _))| (id.clone(), Item::new(item.clone())))
                .collect::<Items>()
        };
        let (tx, state) = watch::channel(snapshot());
        let (actions, mut requests) = mpsc::unbounded_channel();

        tokio::spawn(async move {
            while let Some(action) = requests.recv().await {
                let _ = client.activate(action).await;
            }
        });
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(Event::Add(id, item)) => tx.send_modify(|items| {
                        items.insert(id, Item::new(*item));
                    }),
                    Ok(Event::Remove(id)) => tx.send_modify(|items| {
                        items.remove(&id);
                    }),
                    Ok(Event::Update(id, UpdateEvent::Status(status))) => {
                        tx.send_if_modified(|items| {
                            let Some(item) = items.get_mut(&id) else {
                                return false;
                            };
                            let old = std::mem::replace(&mut item.visible, visible(status));
                            old != item.visible
                        });
                    }
                    Ok(Event::Update(
                        id,
                        UpdateEvent::Icon {
                            icon_name,
                            icon_pixmap,
                        },
                    )) => {
                        tx.send_if_modified(|items| {
                            let Some(item) = items.get_mut(&id) else {
                                return false;
                            };
                            let icon = item.icon.updated(icon_name, icon_pixmap);
                            if icon == *item.icon {
                                return false;
                            }
                            item.icon = Arc::new(icon);
                            true
                        });
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        tx.send_replace(snapshot());
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        Some(Self {
            state,
            actions,
            menus,
        })
    }
}

struct TrayButton {
    button: Button,
    image: Image,
    icon: Rc<RefCell<Option<Arc<Icon>>>>,
}

pub fn init(container: &Box, backend: &TrayBackend) {
    let tray = Box::new(Orientation::Horizontal, 5);
    tray.set_widget_name("tray");
    container.append(&tray);
    let mut buttons = HashMap::<String, TrayButton>::new();
    let actions = backend.actions.clone();
    let menus = backend.menus.clone();

    ui::bind(&tray, &backend.state, move |tray, items| {
        buttons.retain(|id, view| {
            if items.contains_key(id) {
                return true;
            }
            tray.remove(&view.button);
            false
        });
        for (id, item) in items {
            let view = buttons.entry(id.clone()).or_insert_with(|| {
                let button = ui::empty_button();
                let image = Image::builder().pixel_size(ICON_SIZE).build();
                let icon = Rc::new(RefCell::new(None::<Arc<Icon>>));
                let current = icon.clone();
                image.connect_scale_factor_notify(move |image| {
                    if let Some(icon) = current.borrow().as_deref() {
                        update_icon(image, icon);
                    }
                });
                button.set_child(Some(&image));
                setup_button(&button, id, actions.clone(), menus.clone());
                tray.append(&button);
                TrayButton {
                    button,
                    image,
                    icon,
                }
            });
            view.button.set_visible(item.visible);
            if item.visible
                && view
                    .icon
                    .borrow()
                    .as_ref()
                    .is_none_or(|old| !Arc::ptr_eq(old, &item.icon))
            {
                view.icon.replace(Some(item.icon.clone()));
                update_icon(&view.image, &item.icon);
            }
        }
    });
}

fn setup_button(button: &Button, id: &str, actions: Actions, menus: Arc<Mutex<BaseMap>>) {
    // An icon or a submenu row can disappear while its popup is still mapped.
    button.connect_unmap(close_popovers);
    let address = id.to_owned();
    let activate = actions.clone();
    button.connect_clicked(move |button| {
        let (x, y) = root_coords(button).unwrap_or_default();
        let _ = activate.send(ActivateRequest::Default {
            address: address.clone(),
            x,
            y,
        });
    });

    let gesture = GestureClick::new();
    gesture.set_button(3);
    let address = id.to_owned();
    gesture.connect_pressed(move |gesture, _, _, _| {
        let Some(button) = gesture.widget().and_downcast::<Button>() else {
            return;
        };
        let menu = menus
            .lock()
            .unwrap()
            .get(&address)
            .and_then(|(item, menu)| item.menu.clone().zip(menu.clone()));
        if let Some((path, menu)) = menu {
            let target = MenuTarget {
                address: address.clone(),
                path,
                actions: actions.clone(),
            };
            show_menu(&button, PositionType::Top, &menu.submenus, &target);
        }
    });
    button.add_controller(gesture);
}

fn root_coords(button: &Button) -> Option<(i32, i32)> {
    let window = button.root()?.downcast::<gtk4::Window>().ok()?;
    let at = button.compute_point(&window, &gtk4::graphene::Point::zero())?;
    let (x, y) = (f64::from(at.x()), f64::from(at.y()));
    let display = gtk4::prelude::WidgetExt::display(&window);
    let geom = display.monitor_at_surface(&window.surface()?)?.geometry();
    Some((
        geom.x() + x as i32,
        geom.y() + geom.height() - window.height() + y as i32,
    ))
}

fn choose_pixmap(pixmaps: &[IconPixmap], size: i32) -> Option<&IconPixmap> {
    pixmaps
        .iter()
        .filter(|p| {
            p.width > 0
                && p.height > 0
                && p.width as usize * p.height as usize == p.pixels.len() / 4
                && p.pixels.len().is_multiple_of(4)
        })
        .min_by_key(|p| {
            let side = p.width.min(p.height);
            (side < size, side.abs_diff(size))
        })
}

fn update_icon(image: &Image, icon: &Icon) {
    if let Some(path) = &icon.theme_path {
        let theme = gtk4::IconTheme::for_display(&image.display());
        if !theme.search_path().iter().any(|p| p.to_str() == Some(path)) {
            theme.add_search_path(path);
        }
    }
    let theme = gtk4::IconTheme::for_display(&image.display());
    let pixmap = choose_pixmap(&icon.pixmaps, ICON_SIZE * image.scale_factor());
    if let Some(name) = icon_name_to_use(icon.name.as_deref(), pixmap.is_some(), |n| {
        theme.has_icon(n)
    }) {
        image.set_icon_name(Some(name));
    } else if let Some(p) = pixmap {
        // SNI pixmaps are already ARGB in network byte order.
        let texture = gdk4::MemoryTexture::new(
            p.width,
            p.height,
            gdk4::MemoryFormat::A8r8g8b8,
            &glib::Bytes::from(&p.pixels),
            p.width as usize * 4,
        );
        image.set_paintable(Some(&texture));
    } else {
        image.set_icon_name(Some("image-missing"));
    }
}

/// Picks the themed icon name only when it is usable. Some items (Telegram) send
/// an empty name and only a pixmap; others send a name the theme lacks plus a
/// pixmap. Both must fall back to the pixmap instead of a blank image.
fn icon_name_to_use(
    name: Option<&str>,
    has_pixmap: bool,
    in_theme: impl Fn(&str) -> bool,
) -> Option<&str> {
    let name = name.filter(|n| !n.trim().is_empty())?;
    (!has_pixmap || in_theme(name)).then_some(name)
}

#[derive(Clone)]
struct MenuTarget {
    address: String,
    path: String,
    actions: Actions,
}

fn close_popovers(button: &Button) {
    let mut child = button.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Ok(popover) = widget.downcast::<Popover>() {
            popover.popdown();
        }
    }
}

// Closing immediately unparents a menu, so find the root before dismissing it.
// Unmapping its rows also closes any open child menus.
fn dismiss_menu(mut menu: Popover) {
    while let Some(parent) = menu
        .parent()
        .and_then(|anchor| anchor.ancestor(Popover::static_type()))
        .and_downcast::<Popover>()
    {
        menu = parent;
    }
    menu.popdown();
}

fn show_menu(anchor: &Button, position: PositionType, entries: &[MenuItem], target: &MenuTarget) {
    close_popovers(anchor);
    let popover = Popover::builder()
        .css_classes(["standard-popover"])
        .position(position)
        .autohide(true)
        .has_arrow(false)
        .build();
    popover.set_parent(anchor);
    if position == PositionType::Right {
        // The row stays lit and its chevron leans towards the open submenu.
        let row = anchor.downgrade();
        popover.connect_show(move |_| {
            if let Some(r) = row.upgrade() {
                r.add_css_class("sub-open");
            }
        });
        let row = anchor.downgrade();
        popover.connect_hide(move |_| {
            if let Some(r) = row.upgrade() {
                r.remove_css_class("sub-open");
            }
        });
    } else {
        crate::modules::press::mark_open(&popover);
    }
    // A hidden popover is still owned by its anchor, including its rendering
    // surface. Unparent after the hide handlers above have run.
    popover.connect_closed(|menu| {
        let menu = menu.clone();
        glib::idle_add_local_once(move || menu.unparent());
    });
    let vbox = Box::new(Orientation::Vertical, 0);
    for item in entries.iter().filter(|item| item.visible) {
        if item.menu_type == MenuType::Separator {
            vbox.append(&gtk4::Separator::new(Orientation::Horizontal));
            continue;
        }
        let row = Box::new(Orientation::Horizontal, 5);
        let label = gtk4::Label::new(item.label.as_deref());
        label.set_halign(gtk4::Align::Start);
        label.set_hexpand(true);
        row.append(&label);
        let button = Button::builder()
            .css_classes(["menu-btn"])
            .child(&row)
            .sensitive(item.enabled)
            .build();
        let target = target.clone();
        if item.submenu.is_empty() {
            let submenu_id = item.id;
            let menu = popover.downgrade();
            button.connect_clicked(move |_| {
                let _ = target.actions.send(ActivateRequest::MenuItem {
                    address: target.address.clone(),
                    menu_path: target.path.clone(),
                    submenu_id,
                });
                if let Some(menu) = menu.upgrade() {
                    dismiss_menu(menu);
                }
            });
        } else {
            let chevron = Image::from_icon_name("pan-end-symbolic");
            chevron.add_css_class("chev");
            row.append(&chevron);
            button.connect_unmap(close_popovers);
            let children = item.submenu.clone();
            button.connect_clicked(move |button| {
                show_menu(button, PositionType::Right, &children, &target);
            });
        }
        vbox.append(&button);
    }
    crate::modules::motion::card(&popover, &vbox);
    popover.popup();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_nearest_adequate_pixmap_and_rejects_bad_buffers() {
        let mut pixmaps: Vec<_> = [16, 24, 48, 128]
            .map(|size| IconPixmap {
                width: size,
                height: size,
                pixels: vec![0; (size * size * 4) as usize],
            })
            .into();
        assert_eq!(choose_pixmap(&pixmaps, 18).unwrap().width, 24);
        assert_eq!(choose_pixmap(&pixmaps, 36).unwrap().width, 48);
        assert_eq!(choose_pixmap(&pixmaps, 256).unwrap().width, 128);
        pixmaps[1].pixels.pop();
        assert_eq!(choose_pixmap(&pixmaps, 18).unwrap().width, 48);
    }

    #[test]
    fn icon_update_keeps_fields_it_did_not_receive() {
        let pixmap = IconPixmap {
            width: 1,
            height: 1,
            pixels: vec![0; 4],
        };
        let old = Icon {
            name: Some("old".into()),
            theme_path: Some("/t".into()),
            pixmaps: vec![pixmap.clone()],
        };
        let kept = old.updated(None, None);
        assert!(kept == old, "a failed fetch must not blank the icon");
        let new = old.updated(Some("new".into()), Some(vec![]));
        assert_eq!(new.name.as_deref(), Some("new"));
        assert!(new.pixmaps.is_empty());
        assert_eq!(new.theme_path.as_deref(), Some("/t"));
    }

    #[test]
    fn icon_name_to_use_cases() {
        let cases = [
            (
                "empty name with pixmap uses pixmap",
                Some(""),
                true,
                false,
                None,
            ),
            ("empty name without pixmap", Some(""), false, false, None),
            ("no name", None, true, true, None),
            ("themed name wins", Some("steam"), true, true, Some("steam")),
            (
                "unthemed name with pixmap uses pixmap",
                Some("spotifast"),
                true,
                false,
                None,
            ),
            (
                "unthemed name without pixmap is still tried",
                Some("x"),
                false,
                false,
                Some("x"),
            ),
        ];
        for (label, name, has_pixmap, in_theme, want) in cases {
            assert_eq!(
                icon_name_to_use(name, has_pixmap, |_| in_theme),
                want,
                "{label}"
            );
        }
    }
}
