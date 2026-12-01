use super::{Anchor, Event, Request, icon, panel_origin};
use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::error::Error;
use std::io;
use std::ptr::null_mut;
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, GetWindowRect, HWND_TOPMOST, MSG, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, SWP_NOACTIVATE, SWP_NOSIZE, SetWindowPos, TranslateMessage, WM_QUIT,
};

pub struct StatusItem {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl StatusItem {
    pub fn new(tx: Sender<Event>) -> Result<Self, Box<dyn Error>> {
        let (ready_tx, ready_rx) = mpsc::sync_channel(0);
        let thread = thread::Builder::new()
            .name("tokenwhor-tray".into())
            .spawn(move || {
                // The tray lives on this thread and is addressed in physical screen pixels.
                unsafe {
                    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
                };
                let tray = match register(tx) {
                    Ok(tray) => tray,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error.to_string()));
                        return;
                    }
                };
                let mut message = MSG::default();
                // SAFETY: this initializes the current thread's message queue
                // before its ID becomes available for posting WM_QUIT.
                let thread_id = unsafe {
                    PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
                    GetCurrentThreadId()
                };
                if ready_tx.send(Ok(thread_id)).is_ok() {
                    // SAFETY: this thread owns the tray and its Win32 message queue.
                    unsafe {
                        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                            TranslateMessage(&message);
                            DispatchMessageW(&message);
                        }
                    }
                }
                drop(tray);
            })?;
        let thread_id = ready_rx.recv()?.map_err(io::Error::other)?;
        Ok(Self {
            thread_id,
            thread: Some(thread),
        })
    }
}

impl Drop for StatusItem {
    fn drop(&mut self) {
        // SAFETY: the tray thread created its message queue before returning its ID.
        unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn register(tx: Sender<Event>) -> Result<tray_icon::TrayIcon, Box<dyn Error>> {
    let (rgba, width, height) = icon()?;
    let menu = Menu::new();
    let dashboard = MenuItem::new("Open Dashboard", true, None);
    let quit = MenuItem::new("Quit TokenWhor", true, None);
    menu.append_items(&[&dashboard, &quit])?;
    let dashboard_id = dashboard.id().clone();
    let quit_id = quit.id().clone();
    let menu_tx = tx.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        if event.id == dashboard_id {
            let _ = menu_tx.send(Event::Show(Request::Dashboard));
        } else if event.id == quit_id {
            let _ = menu_tx.send(Event::Quit);
        }
    }));
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click {
            position,
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            let _ = tx.send(Event::Show(Request::Toggle(Anchor {
                x: position.x as i32,
                y: position.y as i32,
            })));
        }
    }));
    Ok(TrayIconBuilder::new()
        .with_icon(Icon::from_rgba(rgba, width, height)?)
        .with_tooltip("TokenWhor usage")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?)
}

pub fn position_panel(window: &Window, anchor: Anchor) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = handle.hwnd.get() as _;
    let mut monitor = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..MONITORINFO::default()
    };
    let mut bounds = RECT::default();
    // SAFETY: hwnd belongs to the live GPUI window on this UI thread. The
    // pointers refer to initialized Win32 structures of the required sizes.
    unsafe {
        let display = MonitorFromPoint(
            POINT {
                x: anchor.x,
                y: anchor.y,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        if GetMonitorInfoW(display, &mut monitor) == 0 || GetWindowRect(hwnd, &mut bounds) == 0 {
            return;
        }
        let RECT {
            left,
            top,
            right,
            bottom,
        } = monitor.rcWork;
        let (x, y) = panel_origin(
            anchor,
            [left, top, right, bottom],
            [bounds.right - bounds.left, bounds.bottom - bounds.top],
        );
        SetWindowPos(hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
    }
}
