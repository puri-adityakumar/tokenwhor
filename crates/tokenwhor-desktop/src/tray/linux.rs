use super::{Anchor, Event, Request, icon, panel_origin};
use gpui::Window;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::StandardItem;
use ksni::{Icon, ToolTip, Tray};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::error::Error;
use std::sync::mpsc::Sender;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ConfigureWindowAux, ConnectionExt};

pub struct StatusItem(Handle<Item>);

impl StatusItem {
    pub fn new(tx: Sender<Event>) -> Result<Self, Box<dyn Error>> {
        let (mut pixels, width, height) = icon()?;
        for pixel in pixels.chunks_exact_mut(4) {
            // StatusNotifierItem expects ARGB32 in network byte order.
            pixel.rotate_right(1);
        }
        Ok(Self(
            Item {
                tx,
                mark: Icon {
                    width: width as i32,
                    height: height as i32,
                    data: pixels,
                },
            }
            .spawn()?,
        ))
    }
}

impl Drop for StatusItem {
    fn drop(&mut self) {
        self.0.shutdown().wait();
    }
}

struct Item {
    tx: Sender<Event>,
    mark: Icon,
}

impl Tray for Item {
    fn id(&self) -> String {
        "tokenwhor".into()
    }

    fn title(&self) -> String {
        "TokenWhor".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![self.mark.clone()]
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "TokenWhor usage".into(),
            ..ToolTip::default()
        }
    }

    fn activate(&mut self, x: i32, y: i32) {
        let _ = self.tx.send(Event::Show(Request::Toggle(Anchor { x, y })));
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        vec![
            StandardItem {
                label: "Open Dashboard".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.tx.send(Event::Show(Request::Dashboard));
                }),
                ..StandardItem::default()
            }
            .into(),
            StandardItem {
                label: "Quit TokenWhor".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.tx.send(Event::Quit);
                }),
                ..StandardItem::default()
            }
            .into(),
        ]
    }
}

pub fn position_panel(window: &Window, anchor: Anchor) {
    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::Xcb(handle) = handle.as_raw() else {
        // On Wayland the compositor positions a toplevel.
        return;
    };
    if let Err(error) = move_x11_panel(handle.window.get(), anchor) {
        eprintln!("tokenwhor-desktop: could not position tray window: {error}");
    }
}

fn move_x11_panel(window: u32, mut anchor: Anchor) -> Result<(), Box<dyn Error>> {
    let (connection, screen) = x11rb::connect(None)?;
    let screen = &connection.setup().roots[screen];
    let root = screen.root;
    if anchor.x == 0 && anchor.y == 0 {
        let pointer = connection.query_pointer(root)?.reply()?;
        anchor = Anchor {
            x: i32::from(pointer.root_x),
            y: i32::from(pointer.root_y),
        };
    }
    let workarea = connection
        .intern_atom(true, b"_NET_WORKAREA")?
        .reply()?
        .atom;
    let current = connection
        .intern_atom(true, b"_NET_CURRENT_DESKTOP")?
        .reply()?
        .atom;
    let mut area = [
        0,
        0,
        i32::from(screen.width_in_pixels),
        i32::from(screen.height_in_pixels),
    ];
    if workarea != 0 && current != 0 {
        let desktop = connection
            .get_property(false, root, current, AtomEnum::CARDINAL, 0, 1)?
            .reply()?;
        let desktop = desktop
            .value32()
            .and_then(|mut values| values.next())
            .unwrap_or(0);
        let workarea = connection
            .get_property(
                false,
                root,
                workarea,
                AtomEnum::CARDINAL,
                desktop.saturating_mul(4),
                4,
            )?
            .reply()?;
        if let Some(mut values) = workarea.value32()
            && let (Some(x), Some(y), Some(width), Some(height)) =
                (values.next(), values.next(), values.next(), values.next())
        {
            area = [x as i32, y as i32, (x + width) as i32, (y + height) as i32];
        }
    }
    let geometry = connection.get_geometry(window)?.reply()?;
    let (x, y) = panel_origin(
        anchor,
        area,
        [i32::from(geometry.width), i32::from(geometry.height)],
    );
    connection
        .configure_window(window, &ConfigureWindowAux::new().x(x).y(y))?
        .check()?;
    Ok(())
}
