use crate::data::Usage;
use crate::status::{self, Anchor, StatusItem};
use crate::view::Dashboard;
use clap::Parser;
use futures::{StreamExt, channel::mpsc};
use gpui::{
    App, AppContext, Application, Bounds, Entity, Global, KeyBinding, Menu, MenuItem,
    TitlebarOptions, WindowBounds, WindowHandle, WindowKind, WindowOptions, actions, px, size,
};
use tokenwhor_app::StatsOptions;
use tokenwhor_core::types::{HARNESS_IDS, HarnessId};

#[derive(Parser)]
#[command(version, about = "Native TokenWhor usage dashboard")]
struct Args {
    /// Run as a macOS menu-bar item.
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
}

actions!(tokenwhor, [Quit]);

struct Windows {
    usage: Entity<Usage>,
    dashboard: Option<WindowHandle<Dashboard>>,
    popup: Option<WindowHandle<Dashboard>>,
    menu_bar: bool,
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
    let options = StatsOptions {
        offline: args.offline,
        no_history: args.no_history,
        only,
        device: args.device.unwrap_or_else(|| {
            if args.menu_bar {
                "this".into()
            } else {
                "all".into()
            }
        }),
        ..StatsOptions::default()
    };
    Application::new().run(move |cx| {
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
        cx.set_menus(vec![Menu {
            name: "TokenWhor".into(),
            items: vec![MenuItem::action("Quit TokenWhor", Quit)],
        }]);
        let usage = cx.new(|_| Usage::new(options));
        cx.set_global(Windows {
            usage,
            dashboard: None,
            popup: None,
            menu_bar: args.menu_bar,
        });
        cx.on_window_closed(|cx| {
            let dashboard = cx.global::<Windows>().dashboard;
            let menu_bar = cx.global::<Windows>().menu_bar;
            if dashboard.is_some_and(|window| window.read(cx).is_err()) {
                cx.global_mut::<Windows>().dashboard = None;
                if menu_bar {
                    status::set_accessory(true);
                } else {
                    cx.quit();
                }
            }
        })
        .detach();
        if args.menu_bar {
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
        } else {
            open_dashboard(None, cx);
        }
    });
}

pub fn open_dashboard(harness: Option<HarnessId>, cx: &mut App) {
    let existing = cx.global::<Windows>().dashboard;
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
        return;
    }
    let usage = cx.global::<Windows>().usage.clone();
    let bounds = Bounds::centered(None, size(px(990.0), px(640.0)), cx);
    match cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("TokenWhor".into()),
                ..Default::default()
            }),
            window_min_size: Some(size(px(700.0), px(460.0))),
            ..Default::default()
        },
        |window, cx| {
            cx.new(|cx| {
                let mut dashboard = Dashboard::new(usage.clone(), false, window, cx);
                dashboard.open(harness, cx);
                dashboard
            })
        },
    ) {
        Ok(window) => {
            cx.global_mut::<Windows>().dashboard = Some(window);
            usage.update(cx, Usage::refresh_if_stale);
        }
        Err(error) => {
            eprintln!("tokenwhor-desktop: {error}");
            if cx.global::<Windows>().menu_bar {
                status::set_accessory(true);
            } else {
                std::process::exit(1);
            }
        }
    }
}

fn toggle_widget(anchor: Anchor, cx: &mut App) {
    let previous = cx.global_mut::<Windows>().popup.take();
    if let Some(popup) = previous
        && popup
            .update(cx, |_, window, _| window.remove_window())
            .is_ok()
    {
        return;
    }
    let usage = cx.global::<Windows>().usage.clone();
    let height = POPUP_HEIGHT
        .min((anchor.button.origin.y - anchor.visible.origin.y - 10.0) as f32)
        .max(220.0);
    let bounds = Bounds::centered(None, size(px(POPUP_WIDTH), px(height)), cx);
    match cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            show: false,
            focus: false,
            ..Default::default()
        },
        |window, cx| {
            status::position_panel(window, &anchor, f64::from(POPUP_WIDTH));
            cx.new(|cx| Dashboard::new(usage.clone(), true, window, cx))
        },
    ) {
        Ok(window) => {
            cx.global_mut::<Windows>().popup = Some(window);
            let _ = window.update(cx, |_, window, _| window.activate_window());
            usage.update(cx, Usage::refresh_if_stale);
        }
        Err(error) => eprintln!("tokenwhor-desktop: {error}"),
    }
}

pub fn handoff(harness: Option<HarnessId>, cx: &mut App) {
    cx.global_mut::<Windows>().popup = None;
    open_dashboard(harness, cx);
}
