use crate::data::Usage;
#[cfg(target_os = "macos")]
use crate::status::{self, Anchor, StatusItem};
#[cfg(not(target_os = "macos"))]
use crate::tray::{self, Anchor, Request};
use crate::view::Dashboard;
use clap::Parser;
use futures::StreamExt;
#[cfg(target_os = "macos")]
use futures::channel::mpsc;
use gpui::{
    App, AppContext, Application, Bounds, Entity, Global, KeyBinding, TitlebarOptions,
    WindowBounds, WindowHandle, WindowKind, WindowOptions, actions, px, size,
};
#[cfg(target_os = "macos")]
use gpui::{Menu, MenuItem};
#[cfg(not(target_os = "macos"))]
use std::{cell::Cell, rc::Rc};
use tokenwhor_app::StatsOptions;
use tokenwhor_app::onboarding::Preferences;
use tokenwhor_core::types::{HARNESS_IDS, HarnessId};

#[derive(Parser)]
#[command(version, about = "Native Tokenwhor usage dashboard")]
struct Args {
    /// Run in the menu bar or system tray.
    #[arg(long)]
    menu_bar: bool,
    /// Keep local and cached usage without making cloud requests.
    #[arg(long)]
    offline: bool,
    /// Read live logs without using retained history.
    #[arg(long)]
    no_history: bool,
    /// Select this device, all devices, or an enrolled device ID.
    #[arg(long)]
    device: Option<String>,
    /// Comma-separated harness IDs.
    #[arg(long, value_delimiter = ',')]
    sources: Option<Vec<String>>,
    #[arg(long, hide = true)]
    collect: Option<String>,
    #[cfg(not(target_os = "macos"))]
    #[arg(long, hide = true, requires = "menu_bar")]
    tray_window: bool,
}

actions!(tokenwhor, [Quit]);

struct Windows {
    usage: Entity<Usage>,
    dashboard: Option<WindowHandle<Dashboard>>,
    popup: Option<WindowHandle<Dashboard>>,
    menu_bar: bool,
    #[cfg(not(target_os = "macos"))]
    quit_tray: Rc<Cell<bool>>,
}
impl Global for Windows {}

const POPUP_WIDTH: f32 = 365.0;
const POPUP_HEIGHT: f32 = 495.0;

pub fn run() {
    let args = Args::parse();
    if let Some(id) = args.collect {
        std::process::exit(tokenwhor_app::run_collector(&id));
    }
    let only = args.sources.map(|sources| {
        sources
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .map(|s| {
                let id = s.trim().to_ascii_lowercase();
                if !HARNESS_IDS.contains(&id.as_str()) {
                    eprintln!("tokenwhor-desktop: unknown harness {id}");
                    std::process::exit(2);
                }
                HarnessId::new(&id)
            })
            .collect()
    });
    #[cfg(not(target_os = "macos"))]
    if args.menu_bar && !args.tray_window {
        if let Err(error) = tray::run() {
            eprintln!("tokenwhor-desktop: could not run the system tray: {error}");
            std::process::exit(1);
        }
        return;
    }
    let options = StatsOptions {
        offline: args.offline,
        no_history: args.no_history,
        only,
        local_sources: Preferences::load().ok().flatten().map(|p| p.sources),
        device: args.device.unwrap_or_else(|| {
            if args.menu_bar {
                "this".into()
            } else {
                "all".into()
            }
        }),
        ..StatsOptions::default()
    };
    run_gui(options, args.menu_bar);
}

fn run_gui(options: StatsOptions, menu_bar: bool) {
    #[cfg(not(target_os = "macos"))]
    let requests = menu_bar.then(|| {
        tray::gui_requests().unwrap_or_else(|error| {
            eprintln!("tokenwhor-desktop: could not read tray request: {error}");
            std::process::exit(1);
        })
    });
    #[cfg(not(target_os = "macos"))]
    let (quit_tray, quit_requested) = {
        let flag = Rc::new(Cell::new(false));
        (flag.clone(), flag)
    };
    Application::new().run(move |cx| {
        cx.on_action(|_: &Quit, cx| quit(cx));
        cx.bind_keys([KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-q"
            } else {
                "ctrl-q"
            },
            Quit,
            None,
        )]);
        #[cfg(target_os = "macos")]
        cx.set_menus(vec![Menu {
            name: "Tokenwhor".into(),
            items: vec![MenuItem::action("Quit Tokenwhor", Quit)],
        }]);
        let usage = cx.new(|_| Usage::new(options));
        cx.set_global(Windows {
            usage,
            dashboard: None,
            popup: None,
            menu_bar,
            #[cfg(not(target_os = "macos"))]
            quit_tray,
        });
        cx.on_window_closed(|cx| {
            let windows = cx.global::<Windows>();
            let dashboard_closed = windows
                .dashboard
                .is_some_and(|window| window.read(cx).is_err());
            let popup_closed = windows.popup.is_some_and(|window| window.read(cx).is_err());
            let windows = cx.global_mut::<Windows>();
            if popup_closed {
                windows.popup = None;
            }
            if dashboard_closed {
                windows.dashboard = None;
                #[cfg(target_os = "macos")]
                if windows.menu_bar {
                    status::set_accessory(true);
                } else {
                    cx.quit();
                }
            }
        })
        .detach();
        if menu_bar {
            #[cfg(target_os = "macos")]
            {
                status::set_accessory(true);
                let (tx, mut rx) = mpsc::unbounded();
                let Some(status) = StatusItem::new(tx) else {
                    eprintln!("tokenwhor-desktop: could not create the status item");
                    std::process::exit(1);
                };
                cx.spawn(async move |cx| {
                    let _status = status;
                    while let Some(anchor) = rx.next().await {
                        let _ = cx.update(|cx| toggle_widget(anchor, cx));
                    }
                })
                .detach();
            }
            #[cfg(not(target_os = "macos"))]
            {
                let (first, mut rx) = requests.unwrap();
                handle_request(first, cx);
                cx.spawn(async move |cx| {
                    while let Some(request) = rx.next().await {
                        let _ = cx.update(|cx| handle_request(request, cx));
                    }
                    let _ = cx.update(|cx| cx.quit());
                })
                .detach();
            }
        } else if !open_dashboard(None, cx) {
            std::process::exit(1);
        }
    });
    #[cfg(not(target_os = "macos"))]
    if quit_requested.get() {
        std::process::exit(tray::QUIT_TRAY);
    }
}

#[cfg(not(target_os = "macos"))]
fn handle_request(request: Request, cx: &mut App) {
    match request {
        Request::Toggle(anchor) => toggle_widget(anchor, cx),
        Request::Dashboard => handoff(None, cx),
    }
    tray::acknowledge();
    let windows = cx.global::<Windows>();
    if windows.dashboard.is_none() && windows.popup.is_none() {
        cx.quit();
    }
}

pub fn quit(cx: &mut App) {
    #[cfg(not(target_os = "macos"))]
    {
        let windows = cx.global::<Windows>();
        windows.quit_tray.set(windows.menu_bar);
    }
    cx.quit();
}

fn open_dashboard(harness: Option<HarnessId>, cx: &mut App) -> bool {
    let windows = cx.global::<Windows>();
    let guided = !windows.menu_bar
        && std::env::args_os()
            .skip(1)
            .all(|s| s.to_string_lossy().starts_with("-psn_"));
    let existing = windows.dashboard;
    let usage = windows.usage.clone();
    #[cfg(target_os = "macos")]
    status::set_accessory(false);
    cx.activate(true);
    if let Some(window) = existing
        && window
            .update(cx, |dashboard, win, cx| {
                dashboard.open(harness.clone(), cx);
                win.activate_window();
            })
            .is_ok()
    {
        if window.read(cx).is_ok_and(|d| !d.in_setup()) {
            usage.update(cx, Usage::refresh_if_stale);
        }
        #[cfg(target_os = "linux")]
        tray::set_x11_title("Tokenwhor", cx);
        return true;
    }
    let bounds = Bounds::centered(None, size(px(990.0), px(640.0)), cx);
    match cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Tokenwhor".into()),
                ..Default::default()
            }),
            window_min_size: Some(size(px(700.0), px(460.0))),
            ..Default::default()
        },
        |window, cx| {
            #[cfg(target_os = "linux")]
            {
                window.set_app_id("TokenWhor");
                if gpui::guess_compositor() != "X11" {
                    window.set_window_title("Tokenwhor");
                }
            }
            cx.new(|cx| {
                let mut dashboard = Dashboard::new(usage.clone(), false, window, cx);
                dashboard.open(harness, cx);
                if guided && dashboard.profile.is_none() {
                    dashboard.start_setup(cx);
                }
                dashboard
            })
        },
    ) {
        Ok(window) => {
            cx.global_mut::<Windows>().dashboard = Some(window);
            if window.read(cx).is_ok_and(|d| !d.in_setup()) {
                if let Some(p) = window
                    .read(cx)
                    .ok()
                    .and_then(|d| d.profile.clone())
                    .filter(|_| guided)
                {
                    usage.update(cx, |u, cx| u.apply_profile(&p, cx));
                } else {
                    usage.update(cx, Usage::refresh_if_stale);
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = window.update(cx, |_, window, _| window.activate_window());
            #[cfg(target_os = "linux")]
            tray::set_x11_title("Tokenwhor", cx);
            true
        }
        Err(error) => {
            eprintln!("tokenwhor-desktop: {error}");
            #[cfg(target_os = "macos")]
            if cx.global::<Windows>().menu_bar {
                status::set_accessory(true);
            }
            false
        }
    }
}

fn close_widget(cx: &mut App) -> bool {
    cx.global_mut::<Windows>()
        .popup
        .take()
        .is_some_and(|popup| {
            popup
                .update(cx, |_, window, _| window.remove_window())
                .is_ok()
        })
}

fn toggle_widget(anchor: Anchor, cx: &mut App) {
    if close_widget(cx) {
        return;
    }
    let usage = cx.global::<Windows>().usage.clone();
    #[cfg(target_os = "macos")]
    let height = POPUP_HEIGHT
        .min((anchor.button.origin.y - anchor.visible.origin.y - 10.0) as f32)
        .max(220.0);
    #[cfg(not(target_os = "macos"))]
    let height = POPUP_HEIGHT;
    let dimensions = size(px(POPUP_WIDTH), px(height));
    #[cfg(target_os = "linux")]
    let bounds = tray::panel_bounds(anchor, dimensions, cx);
    #[cfg(not(target_os = "linux"))]
    let bounds = Bounds::centered(None, dimensions, cx);
    match cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: if cfg!(target_os = "macos") {
                None
            } else {
                Some(TitlebarOptions {
                    title: Some("Tokenwhor Widget".into()),
                    appears_transparent: true,
                    ..Default::default()
                })
            },
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            show: !cfg!(target_os = "macos"),
            focus: !cfg!(target_os = "macos"),
            ..Default::default()
        },
        |window, cx| {
            #[cfg(target_os = "macos")]
            status::position_panel(window, &anchor, f64::from(POPUP_WIDTH));
            #[cfg(target_os = "linux")]
            {
                window.set_app_id("TokenWhor");
                if gpui::guess_compositor() != "X11" {
                    window.set_window_title("Tokenwhor Widget");
                }
            }
            #[cfg(target_os = "windows")]
            tray::position_panel(window, anchor);
            cx.new(|cx| Dashboard::new(usage.clone(), true, window, cx))
        },
    ) {
        Ok(window) => {
            cx.global_mut::<Windows>().popup = Some(window);
            let _ = window.update(cx, |_, window, _| window.activate_window());
            #[cfg(target_os = "linux")]
            tray::set_x11_title("Tokenwhor Widget", cx);
            usage.update(cx, Usage::refresh_if_stale);
        }
        Err(error) => eprintln!("tokenwhor-desktop: {error}"),
    }
}

pub fn handoff(harness: Option<HarnessId>, cx: &mut App) {
    // Open the dashboard before removing the widget: some backends end
    // their event loop when the last window closes.
    if open_dashboard(harness, cx) {
        close_widget(cx);
    }
}
