//! The width and render audit for the ratatui TUI — the Rust shape of the TS
//! `audit:width` pty harness (README, "Layout guarantees"): every view the app
//! has, laid out at 60/80/100/120/160 columns, failing if any line exceeds its
//! width, plus `TestBackend` renders asserting the chrome actually draws.
//!
//! The audit runs against [`App::screen`] — the pure line data the frame
//! painter draws verbatim — so what is tested is what is rendered, and the
//! width arithmetic is in display columns (CJK and emoji included).

use ratatui::backend::TestBackend;
use ratatui::{Terminal, TerminalOptions, Viewport};

use tokenwhor_cli::cli::CliArgs;
use tokenwhor_cli::load::{HostedInfo, LoadedHistory};
use tokenwhor_cli::tui::app::{App, MIN_WIDTH, paint};
use tokenwhor_cli::tui::shell::{SIDEBAR_INNER, has_sidebar, main_width};
use tokenwhor_cli::tui::tabs::TABS;
use tokenwhor_core::testing::{r, r_with, s};
use tokenwhor_core::types::HarnessResult;

/// one audit terminal at every width the plan gates on
const WIDTHS: [usize; 5] = [60, 80, 100, 120, 160];
const ROWS: u16 = 40;

/// a fixture with the awkward cases baked in: a very long CJK project name, an
/// emoji-bearing session title, a model shared by two upstreams, three active
/// harnesses, one not installed, one FAILED — the caveat line must ride on
/// every view.
fn fixture(failed: bool) -> Vec<HarnessResult> {
    let cjk = "\u{4eca}\u{5929}\u{306e}\u{30d7}\u{30ed}\u{30b8}\u{30a7}\u{30af}\u{30c8}-\u{1f407}";
    let day = 1_760_000_000_000i64; // 2025-10-09-ish; days roll up around it
    let mk = |input: i64, id: &str, model: &str, project: &str| {
        let mut session = s(input);
        session.id = id.to_string();
        session.model = model.to_string();
        session.project = project.to_string();
        session.started_at = day;
        session.last_active_at = day + 3_600_000;
        session
    };
    let codex = mk(9_000_000, "s1", "zai-org/GLM-5.3-Flash", cjk);
    let codex2 = mk(
        2_500_000,
        "s2",
        "openai/gpt-5.2",
        "/home/ada/Projects/moonbase",
    );
    let opencode = {
        let mut one = mk(4_000_000, "s3", "anthropic/claude-opus-4-6", cjk);
        one.harness = tokenwhor_core::types::HarnessId::new("opencode");
        one
    };
    let zcode = {
        let mut one = mk(
            1_200_000,
            "s4",
            "zai-org/GLM-5.3-Flash",
            "/home/ada/dragon-ledger",
        );
        one.harness = tokenwhor_core::types::HarnessId::new("zcode");
        one
    };
    let mut out = vec![
        r(vec![codex, codex2], "codex"),
        r(vec![opencode], "opencode"),
        r(vec![zcode], "zcode"),
        r_with(vec![], "goose", |raw| {
            raw.installed = false; // not installed: detection row
        }),
    ];
    if failed {
        out.push(r_with(vec![], "hermes", |raw| {
            raw.installed = true;
            raw.error = Some("permission denied reading ~/.hermes".to_string());
        }));
    }
    out
}

fn app_at(level: u8, failed: bool) -> App {
    let mut app = App::new(&CliArgs::default(), level);
    app.range_idx = 2; // The fixture deliberately contains retained history.
    app.apply_scan(Ok(LoadedHistory::from_local(
        fixture(failed),
        HostedInfo::off(),
    )));
    app
}

/// a fixture with explicit per-model breakdowns, for the view-content tests:
/// two models on two upstreams (one shared, one unpriced), two harnesses, one
/// not installed, one FAILED
fn rich_fixture(failed: bool) -> Vec<HarnessResult> {
    use tokenwhor_core::types::{CostSource, ModelUsage};
    let day = 1_760_000_000_000i64;
    let mk = |input: i64, id: &str, model: &str, provider: &str, cost: Option<f64>| {
        let mut session = s(input);
        session.id = id.to_string();
        session.model = model.to_string();
        session.models = vec![ModelUsage {
            model: model.to_string(),
            provider: Some(provider.to_string()),
            account: None,
            tokens: tokenwhor_core::testing::t(input),
            cost_usd: cost,
            cost_source: if cost.is_some() {
                CostSource::Estimated
            } else {
                CostSource::Unknown
            },
            api_calls: None,
        }];
        session.cost_usd = cost;
        session.cost_source = session.models[0].cost_source;
        session.started_at = day;
        session.last_active_at = day + 3_600_000;
        session
    };
    let mut out = vec![
        r(
            vec![
                mk(5_000_000, "s1", "zai-org/GLM-5.3-Flash", "z.ai", Some(2.5)),
                mk(2_000_000, "s2", "openai/gpt-5.2", "openai", None),
            ],
            "codex",
        ),
        r(
            vec![mk(
                1_000_000,
                "s3",
                "zai-org/GLM-5.3-Flash",
                "fireworks-ai",
                None,
            )],
            "claude",
        ),
        r_with(vec![], "goose", |raw| raw.installed = false),
    ];
    if failed {
        out.push(r_with(vec![], "hermes", |raw| {
            raw.error = Some("permission denied reading ~/.hermes".to_string());
        }));
    }
    out
}

fn rich_app(failed: bool) -> App {
    let mut app = App::new(&CliArgs::default(), 3);
    app.range_idx = 2; // The fixture deliberately contains retained history.
    app.apply_scan(Ok(LoadedHistory::from_local(
        rich_fixture(failed),
        HostedInfo::off(),
    )));
    app
}

fn with_rows<F: FnOnce(&[String])>(width: usize, app: &mut App, check: F) {
    with_rows_at(width, ROWS, app, check)
}

fn with_rows_at<F: FnOnce(&[String])>(width: usize, height: u16, app: &mut App, check: F) {
    let backend = TestBackend::new(width as u16, height);
    let mut terminal = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Fullscreen,
        },
    )
    .unwrap();
    let frame = terminal.draw(|f| paint(f, app)).expect("draw succeeds");
    let buffer = frame.buffer;
    let mut rows: Vec<String> = Vec::with_capacity(height as usize);
    let w = buffer.area.width as usize;
    for row in buffer.content.chunks(w) {
        let mut text = String::new();
        for cell in row {
            // a wide glyph's continuation cell holds an empty symbol
            if !cell.symbol().is_empty() {
                text.push_str(cell.symbol());
            }
        }
        rows.push(text);
    }
    check(&rows);
}

fn slice_of<'a>(
    line: &'a Option<ratatui::text::Line<'static>>,
) -> &'a [ratatui::text::Line<'static>] {
    match line {
        Some(l) => std::slice::from_ref(l),
        None => &[],
    }
}

/// every line of a Screen must fit the area it will be painted into
fn assert_lines_fit(lines: &[ratatui::text::Line<'static>], width: usize, what: &str) {
    for (i, line) in lines.iter().enumerate() {
        let w: usize = line
            .spans
            .iter()
            .map(|s| tokenwhor_core::format::display_width(s.content.as_ref()))
            .sum();
        assert!(
            w <= width,
            "{what} line {i} is {w} columns in a {width}-column area: {line:?}"
        );
    }
}

#[test]
fn no_line_overflows_at_any_audit_width_in_any_state() {
    for &failed in &[false, true] {
        for &wide_terminal in &[false, true] {
            let mut app = app_at(3, failed);
            app.active_only = wide_terminal;
            app.typing = wide_terminal;
            app.filter = if wide_terminal {
                "z.ai".into()
            } else {
                String::new()
            };
            app.help = false;
            for tab in TABS {
                app.tab = tab;
                for &width in &WIDTHS {
                    let screen = app.screen(width, ROWS);
                    if screen.wide {
                        assert!(has_sidebar(width), "{tab} @{width}");
                        assert_lines_fit(
                            &screen.sidebar,
                            SIDEBAR_INNER,
                            &format!("{tab} sidebar @{width}"),
                        );
                        assert_lines_fit(
                            &screen.view,
                            main_width(width),
                            &format!("{tab} view @{width}"),
                        );
                        if let Some(status) = &screen.status {
                            assert_lines_fit(
                                std::slice::from_ref(status),
                                width,
                                &format!("{tab} status @{width}"),
                            );
                        }
                        if let Some(rule) = &screen.rule {
                            assert_lines_fit(
                                std::slice::from_ref(rule),
                                width,
                                &format!("{tab} rule @{width}"),
                            );
                        }
                        if let Some(filter) = &screen.filter {
                            assert_lines_fit(
                                std::slice::from_ref(filter),
                                main_width(width),
                                &format!("{tab} filter @{width}"),
                            );
                        }
                    } else {
                        assert!(!has_sidebar(width), "{tab} @{width}");
                        let singles: Vec<(&str, &[ratatui::text::Line<'_>])> = vec![
                            ("header", slice_of(&screen.header)),
                            ("tabbar", slice_of(&screen.tabbar)),
                            ("footer", slice_of(&screen.footer)),
                            ("filter", slice_of(&screen.filter)),
                        ];
                        for (name, lines) in singles {
                            assert_lines_fit(lines, width, &format!("{tab} {name} @{width}"));
                        }
                        assert_lines_fit(&screen.view, width, &format!("{tab} view @{width}"));
                    }
                }
            }
        }
    }
}

#[test]
fn the_help_overlay_fits_at_every_audit_width() {
    for &width in &WIDTHS {
        let mut app = app_at(3, false);
        app.help = true;
        for tab in TABS {
            app.tab = tab;
            let screen = app.screen(width, ROWS);
            assert_lines_fit(
                &screen.view,
                if has_sidebar(width) {
                    main_width(width)
                } else {
                    width
                },
                &format!("help over {tab} @{width}"),
            );
        }
    }
}

#[test]
fn the_special_screens_fit_too() {
    // too narrow: the widen-me message, never a broken layout
    for &width in &[20usize, 40, 59] {
        let app = App::new(&CliArgs::default(), 3);
        let screen = app.screen(width, ROWS);
        let full = screen.full.as_ref().expect("widen-me below 60");
        assert_lines_fit(full, width, &format!("widen-me @{width}"));
    }
    // scanning and scan-failure screens
    let app = App::new(&CliArgs::default(), 3);
    let screen = app.screen(80, ROWS);
    assert_lines_fit(screen.full.as_ref().expect("scanning"), 80, "scanning @80");
    let mut app = App::new(&CliArgs::default(), 3);
    app.range_idx = 2; // The fixture deliberately contains retained history.
    app.apply_scan(Err("boom".to_string()));
    let screen = app.screen(80, ROWS);
    assert_lines_fit(
        screen.full.as_ref().expect("scan error"),
        80,
        "scan error @80",
    );
}

#[test]
fn below_60_columns_prints_the_widen_me_message_instead_of_a_layout() {
    let mut app = app_at(3, false);
    with_rows(50, &mut app, |rows| {
        let text = rows.join("\n");
        assert!(text.contains("terminal is 50 columns wide"), "{text}");
        assert!(text.contains("needs at least 60"), "{text}");
        // and NOT a fragment of a real view
        assert!(!text.contains("Overview"), "{text}");
    });
}

#[test]
fn compact_renders_header_tab_bar_and_footer_with_the_way_out() {
    for &width in &[60usize, 80] {
        let mut app = app_at(3, true);
        with_rows(width, &mut app, |rows| {
            assert!(rows[0].contains("tokenwhor"), "{width}: {}", rows[0]);
            // the tab bar row shows the active tab's piece
            assert!(rows[1].contains("1 Overview"), "{width}: {}", rows[1]);
            // the footer always tells you how to leave
            assert!(
                rows[ROWS as usize - 1].contains("[q] quit"),
                "{width}: {}",
                rows[ROWS as usize - 1]
            );
        });
    }
}

#[test]
fn wide_renders_sidebar_rule_and_status_bar() {
    for &width in &[100usize, 120, 160] {
        let mut app = app_at(3, false);
        with_rows(width, &mut app, |rows| {
            // sidebar: identity + the nav registry
            assert!(rows[0].contains("tokenwhor"), "{width}: {}", rows[0]);
            assert!(rows.join("\n").contains("4 Providers"), "{width}");
            // the rule under the content, then the status bar with the mode badge
            assert!(
                rows[ROWS as usize - 1].contains("OVERVIEW"),
                "{width}: {}",
                rows[ROWS as usize - 1]
            );
            assert!(
                rows[ROWS as usize - 1].contains("q quit"),
                "{width}: {}",
                rows[ROWS as usize - 1]
            );
        });
    }
}

#[test]
fn every_view_carries_the_failed_caveat_when_a_reader_failed() {
    // the ask's law: every view carries the ⚠ N harnesses failed · totals are
    // LOW line when any harness failed, at every width, compact and wide
    let mut app = app_at(3, true);
    assert!(failed_in_fixture(&app) >= 1);
    for tab in TABS {
        app.tab = tab;
        for &width in &WIDTHS {
            with_rows(width, &mut app, |rows| {
                let text = rows.join("\n");
                assert!(
                    text.contains("totals are LOW"),
                    "{tab} @{width}: the caveat line is missing\n{text}"
                );
            });
        }
    }
}

#[test]
fn no_caveat_when_every_reader_worked() {
    let mut app = app_at(3, false);
    for tab in TABS {
        app.tab = tab;
        for &width in &WIDTHS {
            with_rows(width, &mut app, |rows| {
                let text = rows.join("\n");
                assert!(
                    !text.contains("totals are LOW"),
                    "{tab} @{width}: a clean scan must not warn\n{text}"
                );
            });
        }
    }
}

#[test]
fn the_theme_switches_change_the_rendered_palette() {
    // The Overview title uses the current theme accent.
    let mut champagne = app_at(3, false);
    champagne.theme_id = "champagne-dark";
    let mut braun = app_at(3, false);
    braun.theme_id = "braun-dark";
    let c = champagne.screen(80, ROWS);
    let b = braun.screen(80, ROWS);
    assert!(!c.view.is_empty() && !b.view.is_empty());
    let accent = |screen: &tokenwhor_cli::tui::app::Screen| {
        screen.view[0].spans[0]
            .style
            .fg
            .expect("the overview title carries a colour")
    };
    assert_ne!(
        accent(&c),
        accent(&b),
        "a different palette must render a different accent"
    );
}

#[test]
fn themes_render_at_depth_1_and_0_without_panics() {
    // below 256 colours only the dark themes are offered (theme store tests);
    // the renderer must survive every depth with the same layout
    for &level in &[0u8, 1, 2] {
        let mut app = app_at(level, false);
        app.tab = "providers";
        with_rows(80, &mut app, |rows| {
            assert!(
                rows.iter().any(|r| r.contains("upstream providers")),
                "level {level}"
            );
        });
    }
}

#[test]
fn light_themes_paint_their_page_above_256_colours_only() {
    // level 3 light theme paints the page; the page colour must appear on the
    // buffer's background. Render and check one background cell.
    for &level in &[1u8, 3] {
        let mut app = app_at(level, false);
        app.theme_id = "champagne-light";
        let backend = TestBackend::new(80, ROWS);
        let mut terminal = Terminal::with_options(
            backend,
            TerminalOptions {
                viewport: Viewport::Fullscreen,
            },
        )
        .unwrap();
        let frame = terminal.draw(|f| paint(f, &mut app)).unwrap();
        let bg = frame.buffer[(0, 0)].bg;
        if level >= 2 {
            assert!(
                matches!(bg, ratatui::style::Color::Rgb(..)),
                "level {level} paints the page"
            );
        } else {
            assert_eq!(
                bg,
                ratatui::style::Color::Reset,
                "level {level} leaves the terminal's own"
            );
        }
    }
}

#[test]
fn min_width_is_60_like_the_ts_app() {
    assert_eq!(MIN_WIDTH, 60);
}

// ---- the P6b view set -------------------------------------------------------

#[test]
fn the_models_view_renders_the_token_columns_and_the_cost_basis() {
    let mut app = rich_app(false);
    app.tab = "models";
    with_rows(132, &mut app, |rows| {
        let text = rows.join("\n");
        // The wider table includes the token breakdown.
        assert!(text.contains("models ("), "{text}");
        assert!(text.contains("input") && text.contains("output"), "{text}");
        assert!(text.contains("cacheR") && text.contains("reason"), "{text}");
        assert!(text.contains("basis"), "{text}");
        // the GLM model is split per upstream: two rows
        assert_eq!(
            rows.iter().filter(|r| r.contains("GLM")).count(),
            2,
            "{text}"
        );
        assert!(text.contains("Estimated"), "{text}");
        assert!(text.contains("unpriced"), "{text}");
        assert!(text.contains("+ known floor"), "{text}");
        assert!(
            text.contains("List match glm-5.3-flash  $0.3 in / $1.5 out per 1M"),
            "{text}"
        );
    });
    // and the wide sidebar layout gets the same content
    with_rows(160, &mut app, |rows| {
        assert!(rows.join("\n").contains("models ("),);
    });
}

#[test]
fn the_sessions_view_renders_newest_first_with_the_page_counter() {
    let mut app = App::new(&CliArgs::default(), 3);
    // 20 sessions: the 16-row page shows its counter
    let mut sessions: Vec<_> = (0..20)
        .map(|i| {
            let mut one = s(1_000 + i);
            one.id = format!("s{i}");
            one.name = format!("thread {i}");
            one.started_at = 1_760_000_000_000 + i * 60_000;
            one.last_active_at = one.started_at + 30_000;
            one
        })
        .collect();
    sessions.reverse(); // newest is now the FIRST in the raw list; sort must not trust it
    let mut oldest_last = s(5_000_000);
    oldest_last.id = "old".into();
    oldest_last.name = "the oldest thread".to_string();
    oldest_last.started_at = 1_000_000_000_000;
    oldest_last.last_active_at = 1_000_000_000_000 + 60_000;
    sessions.push(oldest_last);
    app.range_idx = 2; // The fixture deliberately contains retained history.
    app.apply_scan(Ok(LoadedHistory::from_local(
        vec![r(sessions, "codex")],
        HostedInfo::off(),
    )));
    app.tab = "sessions";
    with_rows(120, &mut app, |rows| {
        let text = rows.join("\n");
        // NEWEST FIRST: the newest session (thread 19) renders on the first
        // data row, the 4-billion-ms-older one nowhere in the page
        let body: Vec<&String> = rows.iter().filter(|r| r.contains("thread")).collect();
        assert!(!body.is_empty());
        assert!(body[0].contains("thread 19"), "{body:?}");
        assert!(
            !text.contains("the oldest thread"),
            "sort must be newest-first: {text}"
        );
        assert!(text.contains("showing 1\u{2013}16 of 21"), "{text}");
        assert!(text.contains("filtered"), "{text}");
    });
}

#[test]
fn the_projects_view_renders_meters_and_the_top_line() {
    let mut app = rich_app(false);
    app.tab = "projects";
    with_rows(132, &mut app, |rows| {
        let text = rows.join("\n");
        assert!(text.contains("projects ("), "{text}");
        assert!(text.contains("top:"), "{text}");
        // the fixture's project paths render as meter labels
        assert!(
            text.contains("moonbase")
                || text.contains("dragon-ledger")
                || text.contains('\u{2501}')
                || text.contains('\u{2588}'),
            "{text}"
        );
    });
}

#[test]
fn the_health_view_renders_detection_and_the_day_attribution_gap() {
    let mut app = rich_app(true);
    app.tab = "health";
    with_rows(132, &mut app, |rows| {
        let text = rows.join("\n");
        // the detection table with every status the fixture holds
        assert!(text.contains("detection"), "{text}");
        assert!(text.contains("\u{2713} active"), "{text}");
        assert!(text.contains("\u{25cb} absent"), "{text}");
        assert!(text.contains("\u{2717} error"), "{text}");
        // the failed reader is named with its error
        assert!(text.contains("permission denied"), "{text}");
        // the sessions have no per-request slices: the whole day rollup is
        // inexact, so the dayAccuracy section must show and name the culprits
        assert!(text.contains("daily attribution"), "{text}");
        assert!(text.contains("per-request"), "{text}");
        assert!(text.contains("collapse onto the last active day"), "{text}");
        // the closing legend and cost caveat
        assert!(text.contains("legend:"), "{text}");
        assert!(text.contains("API-equivalent"), "{text}");
    });
}

#[test]
fn small_health_view_shows_retry_path_and_offline_sync_status() {
    let mut app = App::new(&CliArgs::default(), 1);
    let hosted = HostedInfo {
        cloud_state: "offline",
        selected_device: "desktop-2".into(),
        last_sync_at: Some(1_760_000_000_000),
        pending_changes: Some(1_023),
        ..HostedInfo::off()
    };
    let path = "/var/fixtures/long-source-component/long-source-component/session-logs";
    let failed = r_with(vec![], "codex", |h| {
        h.data_path = path.into();
        h.error = Some("permission denied".into());
    });
    let mut loaded = LoadedHistory::from_local(vec![failed], hosted);
    loaded.source_health[0].last_successful_scan_at = Some(1_750_000_000_000);
    app.range_idx = 2; // The fixture deliberately contains retained history.
    app.apply_scan(Ok(loaded));
    app.tab = "health";
    with_rows_at(60, 20, &mut app, |rows| {
        let text = rows.join("\n");
        for expected in [
            "[r] Retry",
            "Selected device: desktop-2",
            "Cloud offline · 1023 pending locally",
            "Last sync (this device): 2025-10-09 08:53:20 UTC",
            "codex · permission denied",
            "Path: /var/fixtures/",
            "session-logs",
            "Last good scan: 2025-06-15 15:06:40 UTC",
        ] {
            assert!(text.contains(expected), "missing {expected:?}\n{text}");
        }
    });
}

#[test]
fn the_health_view_hides_the_day_attribution_section_when_days_are_exact() {
    use tokenwhor_core::types::DaySlice;
    let mut session = s(400_000);
    session.daily = Some(vec![DaySlice {
        day: tokenwhor_core::format::day_key(tokenwhor_core::normalize::now_ms()),
        tokens: tokenwhor_core::testing::t(400_000),
        cost_usd: None,
        exact: None,
    }]);
    let mut app = App::new(&CliArgs::default(), 3);
    app.range_idx = 2; // The fixture deliberately contains retained history.
    app.apply_scan(Ok(LoadedHistory::from_local(
        vec![r(vec![session], "codex")],
        HostedInfo::off(),
    )));
    app.tab = "health";
    with_rows(132, &mut app, |rows| {
        assert!(!rows.join("\n").contains("daily attribution"));
    });
}

#[test]
fn the_flex_view_renders_the_stat_tiles_heatmap_and_donut() {
    let mut app = rich_app(true);
    app.tab = "flex";
    // the card is ~50 rows tall; paint it into a terminal that holds it all
    with_rows_at(160, 64, &mut app, |rows| {
        let text = rows.join("\n");
        // the four headline tiles
        assert!(text.contains("total tokens"), "{text}");
        assert!(text.contains("peak day"), "{text}");
        assert!(text.contains("longest thread"), "{text}");
        assert!(text.contains("streak"), "{text}");
        // the partial warning is the flex shape of the caveat law
        assert!(text.contains("totals are LOW"), "{text}");
        // the two sections and the calendar legend
        assert!(text.contains("token activity"), "{text}");
        assert!(text.contains("where it went"), "{text}");
        assert!(text.contains("less "), "{text}");
        // the caption + the closing cost caveat
        assert!(text.contains("API-equivalent"), "{text}");
    });
}

#[test]
fn the_footer_only_advertises_keys_that_do_something_on_the_current_view() {
    let mut app = rich_app(false);
    // compact footer at 80: home gets the watch toggle (unscoped), models the
    // scroll keys; the active-only toggle belongs to home, not models
    app.tab = "home";
    with_rows(80, &mut app, |rows| {
        let footer = rows[ROWS as usize - 1].clone();
        assert!(footer.contains("[w] watch"), "{footer}");
        assert!(!footer.contains("[j/k] scroll"), "{footer}");
    });
    app.tab = "models";
    with_rows(80, &mut app, |rows| {
        let footer = rows[ROWS as usize - 1].clone();
        assert!(footer.contains("[j/k] scroll"), "{footer}");
        assert!(!footer.contains("[a] active"), "{footer}");
    });
    // the wide status bar carries the per-view hints with room to spare
    app.tab = "home";
    with_rows(160, &mut app, |rows| {
        let status = rows[ROWS as usize - 1].clone();
        assert!(status.contains("a active"), "{status}");
        assert!(!status.contains("s sort"), "{status}");
    });
    app.tab = "models";
    with_rows(160, &mut app, |rows| {
        let status = rows[ROWS as usize - 1].clone();
        assert!(status.contains("s sort"), "{status}");
        assert!(status.contains("/ filter"), "{status}");
        assert!(!status.contains("a active"), "{status}");
    });
    app.tab = "projects";
    with_rows(160, &mut app, |rows| {
        let status = rows[ROWS as usize - 1].clone();
        assert!(!status.contains("s sort"), "{status}");
        assert!(status.contains("/ filter"), "{status}");
    });
    app.tab = "graphs";
    with_rows(160, &mut app, |rows| {
        let text = rows.join("\n");
        assert!(text.contains("Daily tokens"), "{text}");
        assert!(text.contains("Day inspector"), "{text}");
    });
}

#[test]
fn pricing_and_attribution_fit_at_both_audit_sizes() {
    use tokenwhor_core::types::{AccountRef, AccountSource, CostSource};
    let mut fixture = rich_fixture(false);
    let sessions = &mut fixture[0].sessions;
    let priced_zero = &mut sessions[0];
    priced_zero.name = "Thread s1".into();
    priced_zero.cost_usd = Some(0.0);
    priced_zero.models[0].cost_usd = Some(0.0);
    priced_zero.models[0].account = Some(AccountRef {
        id: "local-a1".into(),
        source: AccountSource::Mapped,
    });
    let reported = &mut sessions[1];
    reported.cost_usd = Some(2.5);
    reported.cost_source = CostSource::Reported;
    reported.models[0].cost_usd = Some(2.5);
    reported.models[0].cost_source = CostSource::Reported;
    let mut missing = s(500_000);
    missing.id = "s4".into();
    missing.model = "unpriced-model".into();
    missing.models.clear();
    missing.started_at = sessions[0].started_at;
    missing.last_active_at = sessions[0].last_active_at;
    sessions.push(missing);

    let mut app = App::new(&CliArgs::default(), 3);
    app.range_idx = 2; // The fixture deliberately contains retained history.
    app.apply_scan(Ok(LoadedHistory::from_local(fixture, HostedInfo::off())));
    for (width, height) in [(60, 20), (100, 30)] {
        for (tab, expected) in [
            (
                "home",
                vec![
                    "$2.50+ (known floor)",
                    "1.50M tokens unpriced (17.6%)",
                    "▸ ◈ codex",
                ],
            ),
            (
                "models",
                vec![
                    "Estimated",
                    "Reported",
                    "List match glm-5.3-flash",
                    "$0.3 in / $1.5 out per 1M",
                    "Fireworks",
                    "unpriced",
                ],
            ),
            (
                "sessions",
                vec![
                    "Provider Z.ai · Account local-a1 (mapped)",
                    "Provider Missing · Account Missing",
                ],
            ),
            (
                "providers",
                vec!["accounts", "Fireworks", "Missing", "500K"],
            ),
        ] {
            app.tab = tab;
            with_rows_at(width, height, &mut app, |rows| {
                let text = rows.join("\n");
                for needle in expected {
                    assert!(
                        text.contains(needle),
                        "{tab} {width}x{height}: {needle}\n{text}"
                    );
                }
                if tab != "home" {
                    assert!(text.contains("$0.00"), "{text}");
                }
                if tab == "models" {
                    assert!(!text.contains("List match gpt-5"), "{text}");
                }
            });
        }
    }
}

#[test]
fn both_audit_sizes_can_scroll_to_the_last_session_and_model() {
    let sessions = (0..22)
        .map(|i| {
            let mut row = s((22 - i) * 1000);
            row.name = format!("Thread {i:02}");
            row.id = format!("session-{i}");
            row.model = format!("model-{i:02}");
            row.models[0].model.clone_from(&row.model);
            row.started_at = 1_760_000_000_000 - i * 60_000;
            row.last_active_at = row.started_at;
            row
        })
        .collect();
    let mut app = App::new(&CliArgs::default(), 3);
    app.range_idx = 2; // The fixture deliberately contains retained history.
    app.apply_scan(Ok(LoadedHistory::from_local(
        vec![r(sessions, "codex")],
        HostedInfo::off(),
    )));
    for (width, height) in [(60, 20), (100, 30)] {
        for (tab, last) in [("sessions", "Thread 21"), ("models", "model-21")] {
            app.tab = tab;
            app.scroll = usize::MAX / 2;
            with_rows_at(width, height, &mut app, |rows| {
                let text = rows.join("\n");
                assert!(text.contains(last), "{tab} {width}x{height}\n{text}");
                assert!(text.contains("–22 of 22"), "{text}");
            });
        }
    }
}

fn failed_in_fixture(app: &App) -> usize {
    app.harnesses
        .as_ref()
        .map(|hs| hs.iter().filter(|h| h.error.is_some()).count())
        .unwrap_or(0)
}
