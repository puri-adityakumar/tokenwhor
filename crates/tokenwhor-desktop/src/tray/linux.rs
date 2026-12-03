use super::{Anchor, Event, Request, icon, panel_origin};
use gpui::{App, Bounds, Pixels, Size, point, px};
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::StandardItem;
use ksni::{Icon, ToolTip, Tray};
use std::error::Error;
use std::sync::mpsc::Sender;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
use x11rb::wrapper::ConnectionExt as _;

pub struct StatusItem(Handle<Item>);

impl StatusItem {
    pub fn new(tx: Sender<Event>) -> Result<Self, Box<dyn Error>> {
        let (mut pixels, width, height) = icon()?;
        for pixel in pixels.as_chunks_mut::<4>().0 {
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
        "Tokenwhor".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![self.mark.clone()]
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "Tokenwhor usage".into(),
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
                label: "Quit Tokenwhor".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.tx.send(Event::Quit);
                }),
                ..StandardItem::default()
            }
            .into(),
        ]
    }
}

pub fn panel_bounds(anchor: Anchor, size: Size<Pixels>, cx: &App) -> Bounds<Pixels> {
    // On Wayland the compositor positions a toplevel.
    if gpui::guess_compositor() == "X11"
        && let Some(display) = cx.primary_display()
        && let Ok(bounds) = x11_panel_bounds(anchor, size, display.bounds())
    {
        return bounds;
    }
    Bounds::centered(None, size, cx)
}

fn x11_panel_bounds(
    mut anchor: Anchor,
    size: Size<Pixels>,
    display: Bounds<Pixels>,
) -> Result<Bounds<Pixels>, Box<dyn Error>> {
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
    // GPUI's X11 display reports the root screen in logical pixels.
    // Position relative to the panel in physical pixels, then convert back.
    let scale = f32::from(screen.width_in_pixels) / f32::from(display.size.width);
    let (x, y) = panel_origin(
        anchor,
        area,
        [
            (f32::from(size.width) * scale).round() as i32,
            (f32::from(size.height) * scale).round() as i32,
        ],
    );
    Ok(Bounds::new(
        point(px(x as f32 / scale), px(y as f32 / scale)),
        size,
    ))
}

pub fn set_x11_title(title: &'static str, cx: &App) {
    if gpui::guess_compositor() != "X11" {
        return;
    }
    // GPUI 0.2.2 can leave MapNotify queued in XCB after its synchronous
    // window setup. Publish the UTF-8 title from a separate connection
    // after the update so PropertyNotify wakes the X11 event source.
    cx.spawn(async move |cx| {
        cx.background_executor()
            .spawn(async move {
                let _ = publish_x11_title(title);
            })
            .detach();
    })
    .detach();
}

fn publish_x11_title(title: &str) -> Result<(), Box<dyn Error>> {
    let (connection, screen) = x11rb::connect(None)?;
    let root = connection.setup().roots[screen].root;
    let pid_atom = connection.intern_atom(true, b"_NET_WM_PID")?.reply()?.atom;
    let utf8 = connection.intern_atom(false, b"UTF8_STRING")?.reply()?.atom;
    let net_name = connection
        .intern_atom(false, b"_NET_WM_NAME")?
        .reply()?
        .atom;
    // GPUI has already created the X11 window. Walking the server's window
    // tree also finds unmapped popups and windows in a WM decoration frame.
    // Retry if the WM reparents a window while we are walking the tree.
    for attempt in 0..3 {
        let mut pending = std::collections::VecDeque::from([root]);
        while let Some(parent) = pending.pop_front() {
            let Ok(tree) = connection.query_tree(parent)?.reply() else {
                continue;
            };
            for window in tree.children.into_iter().rev() {
                let Ok(pid) = connection
                    .get_property(false, window, pid_atom, AtomEnum::CARDINAL, 0, 1)?
                    .reply()
                else {
                    continue;
                };
                if pid.value32().and_then(|mut values| values.next()) != Some(std::process::id()) {
                    pending.push_back(window);
                    continue;
                }
                let Ok(name) = connection
                    .get_property(false, window, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 64)?
                    .reply()
                else {
                    continue;
                };
                if name.value == title.as_bytes() {
                    connection
                        .change_property8(
                            PropMode::REPLACE,
                            window,
                            net_name,
                            utf8,
                            title.as_bytes(),
                        )?
                        .check()?;
                    return Ok(());
                }
                pending.push_back(window);
            }
        }
        if attempt < 2 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    Err("window closed before the X11 title was published".into())
}
