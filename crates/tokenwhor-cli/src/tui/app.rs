//! The app: state, the crossterm event loop, and the frame painter. The
//! redesign of `App.tsx` — read-only, fed by the same scan pipeline and
//! [`StatsSnapshot`] the headless CLI uses.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::mpsc::{self, TryRecvError};
use std::time::{Duration, Instant};

use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::{Frame, Terminal};
use tokenwhor_core::aggregate::{Aggregate, aggregate};
use tokenwhor_core::types::{HarnessId, HarnessResult, SessionUsage};

use crate::cli::CliArgs;
use crate::color as color_flags;
use tokenwhor_app::dashboard::{
    HarnessRow, Metric, Pattern, Plot, WEEK, Week, harness_rows, known_cost,
};
use tokenwhor_app::load::{HostedInfo, LoadedHistory, SourceHealth, load_for_view};
use tokenwhor_app::sessions_for_range;
use tokenwhor_core::format::fmt_tokens;

use super::footer::{HINTS, Hint, footer_at};
use super::shell::{SIDEBAR_WIDTH, has_sidebar, main_width, status_bar_at};
use super::tabbar::{TabBarLayout, tab_bar_at};
use super::tabs::{DEFAULT_TAB, TABS};
use super::theme::{DEFAULT_THEME, Theme, next_theme_id, save_theme_in, startup_theme};
use super::views::Sort;
use super::views::chrome::{
    compact_header, failed_count, filter_row, footer_line, help_lines, live_hints,
    placeholder_lines, scan_error_lines, scanning_lines, sidebar_lines, status_bar_line,
    status_input, tab_bar, widen_lines,
};
use super::views::dashboard::UsageView;
use super::views::flex::flex_lines;
use super::views::health::{health_lines, health_status_lines};
use super::views::models::models_lines;
use super::views::projects::projects_lines;
use super::views::providers::providers_lines;
use super::views::sessions::sessions_lines;

/// the narrowest terminal the layouts are built for (verified by the width
/// audit; App.tsx:40)
pub const MIN_WIDTH: usize = 60;

/// RANGES (App.tsx:45): `f` cycles these
const RANGES: [(&str, Option<u64>); 3] = [("7d", Some(7)), ("30d", Some(30)), ("all", None)];

/// SORTS (App.tsx:50): `s` cycles these
const SORTS: [&str; 3] = ["recent", "tokens", "cost"];

fn cloud_status(hosted: &HostedInfo) -> &'static str {
    match hosted.cloud_state {
        "off" => "local only",
        "synced" if hosted.pending_changes == Some(0) => "cloud synced",
        "offline" => "cloud offline",
        "offline-cache" | "synced" => "cloud pending",
        "error" => "cloud config error",
        _ => "cloud enabled",
    }
}

/// `w` re-scans every 30s while the TUI is open (App.tsx:188)
const WATCH_INTERVAL: Duration = Duration::from_secs(30);

/// messages the worker threads send the loop. There is no Tick variant: the
/// loop's own recv timeout IS the tick (spinner and watch timer).
enum Msg {
    Key(crossterm::event::KeyEvent),
    Resize,
    Scanned(Box<Result<PreparedScan, String>>),
}

struct PreparedScan {
    loaded: LoadedHistory,
    at: i64,
    ranges: BTreeMap<Option<u64>, RangeData>,
}

struct RangeData {
    aggregate: Aggregate,
    sessions: Vec<SessionUsage>,
    rows: Vec<HarnessRow>,
    week: Week,
}

impl PreparedScan {
    fn new(loaded: LoadedHistory, days: Option<u64>) -> Self {
        let at = tokenwhor_core::normalize::now_ms();
        let sessions: Vec<_> = loaded
            .harnesses
            .iter()
            .flat_map(|h| &h.sessions)
            .cloned()
            .collect();
        let mut ranges = BTreeMap::new();
        for days in [Some(7), Some(30), days].into_iter().flatten() {
            ranges.entry(Some(days)).or_insert_with(|| {
                RangeData::new(sessions_for_range(&sessions, days, at), &loaded, at)
            });
        }
        ranges.insert(None, RangeData::new(sessions, &loaded, at));
        Self { loaded, at, ranges }
    }
}

impl RangeData {
    fn new(sessions: Vec<SessionUsage>, loaded: &LoadedHistory, at: i64) -> Self {
        let aggregate = aggregate(&sessions);
        let rows = harness_rows(&aggregate, &loaded.harnesses);
        let week = Week::new(&aggregate, &rows, at);
        Self {
            aggregate,
            sessions,
            rows,
            week,
        }
    }
}

pub(super) struct TerminalGuard;

impl TerminalGuard {
    pub(super) fn enable() -> io::Result<TerminalGuard> {
        use crossterm::ExecutableCommand as _;
        let mut stdout = io::stdout();
        crossterm::terminal::enable_raw_mode()?;
        let guard = TerminalGuard;
        stdout.execute(crossterm::terminal::EnterAlternateScreen)?;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        use crossterm::ExecutableCommand as _;
        let _ = crossterm::terminal::disable_raw_mode();
        let _ = io::stdout().execute(crossterm::terminal::LeaveAlternateScreen);
        let _ = io::stdout().flush();
    }
}

/// The running app state (the fields of `App` in App.tsx that exist this
/// phase). Fields are public so tests can seed state; the event loop owns
/// mutation in a real run.
pub struct App {
    /// the last completed scan's harness results
    pub harnesses: Option<Vec<HarnessResult>>,
    pub hosted: HostedInfo,
    pub source_health: Vec<SourceHealth>,
    pub scanned_at_ms: i64,
    pub scan_error: Option<String>,
    pub scanning: bool,
    // view state
    pub tab: &'static str,
    pub range_idx: usize,
    pub sort_idx: usize,
    pub scroll: usize,
    pub graph_mode: usize,
    pub graph_day_back: usize,
    pub graph_metric: Metric,
    pub graph_plot: Plot,
    pub pattern: Pattern,
    graph_source: Option<HarnessId>,
    legacy_graph: bool,
    harness_index: usize,
    range_cache: BTreeMap<Option<u64>, RangeData>,
    loaded_range: Option<u64>,
    requested_days: Option<u64>,
    rows: Vec<HarnessRow>,
    week: Option<Week>,
    copy_summary: bool,
    copied: bool,
    profile_label: Option<String>,
    pub help: bool,
    pub watch: bool,
    pub active_only: bool,
    pub filter: String,
    pub typing: bool,
    pub last_refresh: Option<String>,
    pub tick: usize,
    // derived, recomputed when the inputs change
    pub agg: Option<Aggregate>,
    pub sessions: Vec<SessionUsage>,
    // config
    pub options: tokenwhor_app::StatsOptions,
    pub theme_id: &'static str,
    pub level: u8,
    /// views that render real content this phase — hints for the rest are dead
    /// keys and are not advertised
    pub live_tabs: Vec<&'static str>,
}

impl App {
    pub fn new(args: &CliArgs, level: u8) -> App {
        App {
            harnesses: None,
            hosted: HostedInfo::off(),
            source_health: Vec::new(),
            scanned_at_ms: 0,
            scan_error: None,
            // `false` so the first `scan()` call passes the in-flight guard and
            // actually spawns the worker; the boot spinner rides on
            // `harnesses.is_none()`, not on this flag
            scanning: false,
            tab: DEFAULT_TAB,
            range_idx: match args.days {
                Some(7) => 0,
                Some(30) => 1,
                Some(_) => 3,
                None => 0,
            },
            sort_idx: 0, // 'recent', like the TS initial state
            scroll: 0,
            graph_mode: 0,
            graph_day_back: 0,
            graph_metric: Metric::Tokens,
            graph_plot: Plot::Stacked,
            pattern: Pattern::default(),
            graph_source: None,
            legacy_graph: false,
            harness_index: 0,
            range_cache: BTreeMap::new(),
            loaded_range: None,
            requested_days: args.days.filter(|days| !matches!(days, 7 | 30)),
            rows: Vec::new(),
            week: None,
            copy_summary: false,
            copied: false,
            profile_label: None,
            help: false,
            watch: args.watch,
            active_only: false,
            filter: String::new(),
            typing: false,
            last_refresh: None,
            tick: 0,
            agg: None,
            sessions: Vec::new(),
            options: args.stats_options(),
            theme_id: DEFAULT_THEME,
            level,
            live_tabs: TABS.to_vec(),
        }
    }

    fn for_terminal(args: &CliArgs, level: u8) -> App {
        let mut app = Self::new(args, level);
        app.theme_id = startup_theme(level);
        app.pattern = Pattern::startup();
        app.profile_label = tokenwhor_app::onboarding::Preferences::load()
            .ok()
            .flatten()
            .map(|p| format!("{} · {}", p.initials(), p.display_name()));
        app
    }

    pub fn theme(&self) -> Theme {
        Theme::new(self.theme_id, self.level)
    }

    /// the live hint set: every hint whose views all exist this phase
    pub fn hints(&self) -> Vec<Hint> {
        live_hints(HINTS, &self.live_tabs)
    }

    fn selected_range(&self) -> Option<u64> {
        RANGES
            .get(self.range_idx)
            .map_or(self.requested_days, |range| range.1)
    }

    fn show_range(&mut self) {
        let days = self.selected_range();
        let Some(next) = self.range_cache.remove(&days) else {
            return;
        };
        if let (Some(aggregate), Some(week)) = (self.agg.take(), self.week.take()) {
            self.range_cache.insert(
                self.loaded_range,
                RangeData {
                    aggregate,
                    sessions: std::mem::take(&mut self.sessions),
                    rows: std::mem::take(&mut self.rows),
                    week,
                },
            );
        }
        self.loaded_range = days;
        self.agg = Some(next.aggregate);
        self.sessions = next.sessions;
        self.rows = next.rows;
        self.week = Some(next.week);
        self.harness_index = self.harness_index.min(self.rows.len().saturating_sub(1));
    }

    fn graph_source(&self) -> Option<usize> {
        self.graph_source
            .as_ref()
            .and_then(|id| self.rows.iter().position(|row| &row.id == id))
    }

    fn week_summary(&self) -> Option<String> {
        let week = self.range_cache.get(&Some(7));
        let (agg, label) = if self.loaded_range == Some(7) {
            (self.agg.as_ref()?, self.week.as_ref()?.label())
        } else {
            let week = week?;
            (&week.aggregate, week.week.label())
        };
        Some(format!(
            "{} tokens · {} sessions · {} known cost · {label}",
            fmt_tokens(agg.grand_total as f64),
            agg.session_count,
            known_cost(agg.total_cost_usd, agg.total_cost_has_unknown)
        ))
    }

    fn shown_harnesses(&self) -> Cow<'_, [HarnessResult]> {
        let harnesses = self.harnesses.as_deref().unwrap_or_default();
        if self.active_only {
            Cow::Owned(
                harnesses
                    .iter()
                    .filter(|h| !h.sessions.is_empty())
                    .cloned()
                    .collect(),
            )
        } else {
            Cow::Borrowed(harnesses)
        }
    }

    pub fn window_label(&self, agg: &Aggregate) -> String {
        match self.selected_range() {
            Some(days) => format!("{days}d"),
            None => format!("all \u{b7} {}d", agg.by_day.len()),
        }
    }

    fn scan(&mut self, tx: &mpsc::Sender<Msg>) {
        if self.scanning {
            return; // the in-flight guard: rapid keypresses queue no extra scans
        }
        self.scanning = true;
        let options = self.options.clone();
        let tx = tx.clone();
        let days = self.requested_days;
        std::thread::spawn(move || {
            let result = load_for_view(&options).map(|loaded| PreparedScan::new(loaded, days));
            let _ = tx.send(Msg::Scanned(Box::new(result)));
        });
    }

    pub fn apply_scan(&mut self, result: Result<LoadedHistory, String>) {
        self.apply_prepared(result.map(|loaded| PreparedScan::new(loaded, self.requested_days)));
    }

    fn apply_prepared(&mut self, result: Result<PreparedScan, String>) {
        self.scanning = false;
        match result {
            Ok(PreparedScan {
                mut loaded,
                at,
                ranges,
            }) => {
                loaded.keep_previous_scan_times(&self.source_health);
                self.harnesses = Some(loaded.harnesses);
                self.hosted = loaded.hosted;
                self.source_health = loaded.source_health;
                self.scanned_at_ms = at;
                self.range_cache = ranges;
                self.agg = None;
                self.week = None;
                self.scan_error = None;
                self.last_refresh = Some(chrono::Local::now().format("%H:%M").to_string());
                self.show_range();
            }
            Err(err) => self.scan_error = Some(err),
        }
    }
}

/// strip control characters from a typed or pasted filter fragment
/// (App.tsx `sanitizeFilterChunk`)
fn sanitize_filter_chunk(s: &str) -> String {
    s.chars()
        .map(|c| {
            if (c as u32) < 0x20 || ((c as u32) >= 0x7f && (c as u32) < 0xa0) {
                ' '
            } else {
                c
            }
        })
        .collect()
}

fn handle_key(app: &mut App, key: crossterm::event::KeyEvent, tx: &mpsc::Sender<Msg>) -> bool {
    use crossterm::event::KeyCode;
    // esc CANCELS the editor, it does not merely close it: the applied-filter
    // line promises "esc clears" (App.tsx:199-211)
    if app.typing {
        match key.code {
            KeyCode::Esc => {
                app.filter.clear();
                app.typing = false;
                app.scroll = 0;
            }
            KeyCode::Enter => app.typing = false,
            KeyCode::Backspace | KeyCode::Delete => {
                app.filter.pop();
                app.scroll = 0;
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .contains(crossterm::event::KeyModifiers::CONTROL)
                    && !key.modifiers.contains(crossterm::event::KeyModifiers::ALT) =>
            {
                let chunk = sanitize_filter_chunk(&c.to_string());
                if app.filter.chars().count() + chunk.chars().count() <= 120 {
                    app.filter.push_str(&chunk);
                    app.scroll = 0;
                }
            }
            _ => {}
        }
        return true;
    }
    match key.code {
        KeyCode::Char('c')
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL) =>
        {
            return false;
        }
        KeyCode::Char('q') => return false,
        KeyCode::Char('?') => app.help = !app.help,
        KeyCode::Char('r') => {
            if app.tab == "health" {
                app.scroll = 0;
            }
            // the in-flight guard in scan() ignores a second press, exactly
            // like the TS `if (scanInFlight.current) return` (App.tsx:160)
            app.scan(tx);
        }
        KeyCode::Char('d') if !app.scanning && app.hosted.local_device_id.is_some() => {
            app.options.device = if app.options.device == "all" {
                "this"
            } else {
                "all"
            }
            .into();
            app.scan(tx);
        }
        KeyCode::Char('w') => app.watch = !app.watch,
        KeyCode::Char('a') => app.active_only = !app.active_only,
        KeyCode::Char('t') => {
            // save the choice for the next launch; a read-only disk forgets it
            let next = next_theme_id(app.theme_id, app.level);
            app.theme_id = next;
            save_theme_in(&tokenwhor_store::data_dir(), next);
        }
        KeyCode::Char('/') => {
            if !matches!(app.tab, "providers" | "models" | "projects" | "sessions") {
                app.tab = "sessions";
                app.scroll = 0;
            }
            app.typing = true;
        }
        KeyCode::Esc => {
            if app.help {
                app.help = false;
            }
            app.filter.clear();
        }
        KeyCode::Char('p') => app.pattern = app.pattern.next(),
        KeyCode::Char('v') if app.tab == "graphs" => {
            app.legacy_graph = !app.legacy_graph;
            app.graph_day_back = 0;
        }
        KeyCode::Char('m') if app.tab == "graphs" && !app.help && !app.legacy_graph => {
            app.graph_metric = app.graph_metric.next();
            app.graph_source = None;
            if app.graph_metric != Metric::Tokens && app.graph_plot == Plot::Stacked {
                app.graph_plot = Plot::Columns;
            }
        }
        KeyCode::Char('x')
            if app.tab == "graphs"
                && !app.help
                && !app.legacy_graph
                && app.graph_metric == Metric::Tokens =>
        {
            let next = app.graph_source().map_or(0, |i| i + 1);
            app.graph_source = app.rows.get(next).map(|row| row.id.clone());
            if app.graph_source.is_some() && app.graph_plot == Plot::Stacked {
                app.graph_plot = Plot::Trace;
            }
        }
        KeyCode::Char('[' | ']') if app.tab == "graphs" && !app.help => {
            let forward = key.code == KeyCode::Char(']');
            if app.legacy_graph {
                let count = super::views::graphs::MODE_COUNT;
                app.graph_mode = (app.graph_mode + if forward { 1 } else { count - 1 }) % count;
            } else {
                app.graph_plot = app.graph_plot.step(
                    if forward { 1 } else { -1 },
                    app.graph_metric == Metric::Tokens && app.graph_source().is_none(),
                );
            }
        }
        KeyCode::Left | KeyCode::Right
            if matches!(app.tab, "home" | "graphs" | "harnesses" | "flex") && !app.help =>
        {
            let max = if app.legacy_graph && app.tab == "graphs" {
                app.agg
                    .as_ref()
                    .map_or(0, |a| a.by_day.len().saturating_sub(1))
            } else {
                WEEK - 1
            };
            app.graph_day_back = if key.code == KeyCode::Left {
                app.graph_day_back.saturating_add(1).min(max)
            } else {
                app.graph_day_back.saturating_sub(1)
            };
        }
        KeyCode::Tab | KeyCode::Char(']') => {
            let i = TABS.iter().position(|t| *t == app.tab).unwrap_or(0);
            app.tab = TABS[(i + 1) % TABS.len()];
            app.scroll = 0;
        }
        KeyCode::BackTab | KeyCode::Char('[') => {
            let i = TABS.iter().position(|t| *t == app.tab).unwrap_or(0);
            app.tab = TABS[(i + TABS.len() - 1) % TABS.len()];
            app.scroll = 0;
        }
        KeyCode::Enter if app.tab == "home" => {
            app.tab = "harnesses";
            app.harness_index = app
                .scroll
                .checked_rem(app.rows.len().min(3))
                .unwrap_or_default();
            app.scroll = 0;
        }
        KeyCode::Enter if app.tab == "harnesses" && !app.help => {
            if let Some(row) = app.rows.get(app.harness_index) {
                app.graph_source = Some(row.id.clone());
                app.graph_metric = Metric::Tokens;
                app.graph_plot = Plot::Trace;
                app.legacy_graph = false;
                app.tab = "graphs";
            }
        }
        KeyCode::Char('c') if app.tab == "flex" => app.copy_summary = true,
        KeyCode::Down | KeyCode::Char('j') if app.tab == "harnesses" => {
            app.harness_index = app
                .harness_index
                .saturating_add(1)
                .min(app.rows.len().saturating_sub(1));
        }
        KeyCode::Up | KeyCode::Char('k') if app.tab == "harnesses" => {
            app.harness_index = app.harness_index.saturating_sub(1);
        }
        KeyCode::Char(c @ '1'..='9') => {
            let n = c as usize - '0' as usize;
            if let Some(tab) = TABS.get(n - 1) {
                app.tab = tab;
                app.scroll = 0;
            }
        }
        KeyCode::Char('f') => {
            app.range_idx =
                (app.range_idx + 1) % (RANGES.len() + usize::from(app.requested_days.is_some()));
            app.show_range();
        }
        KeyCode::Char('s') => {
            // models fold 'recent' onto 'tokens', so cycling into 'recent'
            // there would render the same order twice in a row — skip it
            // (App.tsx:261-269)
            let next = (app.sort_idx + 1) % SORTS.len();
            app.sort_idx = if app.tab == "models" && next == 0 {
                1
            } else {
                next
            };
        }
        KeyCode::Down | KeyCode::Char('j') => app.scroll = app.scroll.saturating_add(1),
        KeyCode::Up | KeyCode::Char('k') => app.scroll = app.scroll.saturating_sub(1),
        KeyCode::Char('g') if app.tab == "harnesses" => app.harness_index = 0,
        KeyCode::Char('G') if app.tab == "harnesses" => {
            app.harness_index = app.rows.len().saturating_sub(1)
        }
        KeyCode::Char('g') => app.scroll = 0,
        KeyCode::Char('G') => app.scroll = usize::MAX / 2,
        _ => {}
    }
    true
}

/// Everything one frame draws, built as pure line data before any terminal is
/// touched — this is the half the width audit tests exercise, so the renderer
/// can never draw something the tests did not check.
#[derive(Debug, Clone)]
pub struct Screen {
    pub wide: bool,
    /// the special full-screen states (widen-me, scanning, scan error): when
    /// set, the frame paints ONLY these lines over the whole terminal
    pub full: Option<Vec<Line<'static>>>,
    pub sidebar: Vec<Line<'static>>,
    pub view: Vec<Line<'static>>,
    pub view_scroll: usize,
    pub header: Option<Line<'static>>,
    pub tabbar: Option<Line<'static>>,
    pub filter: Option<Line<'static>>,
    pub footer: Option<Line<'static>>,
    pub rule: Option<Line<'static>>,
    pub status: Option<Line<'static>>,
}

impl App {
    /// build the frame content for a terminal `width` columns by `height` rows.
    /// Pure: no terminal, no clock, no rng — the same state always lays out the
    /// same way.
    pub fn screen(&self, width: usize, height: u16) -> Screen {
        let theme = self.theme();
        let empty = Screen {
            wide: has_sidebar(width),
            full: None,
            sidebar: Vec::new(),
            view: Vec::new(),
            view_scroll: 0,
            header: None,
            tabbar: None,
            filter: None,
            footer: None,
            rule: None,
            status: None,
        };

        if width < MIN_WIDTH {
            return Screen {
                full: Some(widen_lines(width, &theme)),
                wide: false,
                ..empty
            };
        }
        if self.scan_error.is_some() && self.harnesses.is_none() {
            return Screen {
                full: Some(scan_error_lines(
                    self.scan_error.as_deref().unwrap_or("scan failed"),
                    &theme,
                )),
                wide: false,
                ..empty
            };
        }
        if self.harnesses.is_none() {
            return Screen {
                full: Some(scanning_lines(&theme, self.tick)),
                wide: false,
                ..empty
            };
        }
        let (Some(agg), Some(week)) = (&self.agg, &self.week) else {
            return empty;
        };
        let failed = failed_count(self.harnesses.as_deref().unwrap_or(&[]));
        let wide = has_sidebar(width);
        let view_width = if wide { main_width(width) } else { width };
        let filter = filter_row(self.typing, &self.filter, view_width, &theme);
        let chrome_height = if wide { 2 } else { 3 };
        let view_height =
            usize::from(height).saturating_sub(chrome_height + usize::from(filter.is_some()));

        let window_label = self.window_label(agg);
        let range = if self.selected_range() == Some(7) {
            week.label()
        } else {
            window_label.clone()
        };
        let view_lines: Vec<Line<'static>> = if self.help {
            help_lines(view_width, &theme)
        } else {
            // the sort cycle, as each view reads it (App.tsx:378): models folds
            // 'recent' onto 'tokens'
            let sort = match SORTS[self.sort_idx] {
                "tokens" => Sort::Tokens,
                "cost" => Sort::Cost,
                _ => Sort::Recent,
            };
            let usage = UsageView {
                agg,
                week,
                rows: &self.rows,
                day: WEEK - 1 - self.graph_day_back.min(WEEK - 1),
                theme: &theme,
                pattern: self.pattern,
                width: view_width,
                height: view_height,
                failed,
                range: &range,
            };
            match self.tab {
                "home" => usage.overview(self.scroll),
                "graphs" if self.legacy_graph => super::views::graphs::graph_lines(
                    &agg.by_day,
                    self.graph_mode,
                    self.graph_day_back,
                    view_width,
                    height,
                    failed,
                    &theme,
                ),
                "graphs" => usage.graphs(self.graph_metric, self.graph_source(), self.graph_plot),
                "harnesses" => usage.harnesses(self.harness_index),
                "providers" => providers_lines(&theme, agg, failed, view_width, &self.filter),
                "models" => models_lines(
                    &theme,
                    agg,
                    failed,
                    (view_width, view_height),
                    self.scroll,
                    &self.filter,
                    if sort == Sort::Recent {
                        Sort::Tokens
                    } else {
                        sort
                    },
                ),
                "projects" => {
                    projects_lines(&theme, agg, failed, view_width, self.scroll, &self.filter)
                }
                "sessions" => sessions_lines(
                    &theme,
                    &self.sessions,
                    failed,
                    (view_width, view_height),
                    self.scroll,
                    &self.filter,
                    sort,
                ),
                "health" => {
                    let mut lines = health_status_lines(
                        &theme,
                        &self.hosted,
                        &self.source_health,
                        self.scan_error.as_deref(),
                        self.scanning,
                        view_width,
                    );
                    lines.extend(health_lines(
                        &theme,
                        &self.shown_harnesses(),
                        &self.source_health,
                        agg,
                        failed,
                        view_width,
                    ));
                    lines
                }
                "flex" => {
                    let mut lines = usage.flex_chart();
                    if self.copied {
                        lines.push(Line::styled(
                            "Weekly summary copied",
                            theme.style(super::theme::Role::Accent),
                        ));
                    }
                    lines.extend(flex_lines(
                        &theme,
                        agg,
                        &self.sessions,
                        &self.shown_harnesses(),
                        view_width,
                        self.scanned_at_ms,
                    ));
                    lines
                }
                other => placeholder_lines(other, view_width, failed, &theme),
            }
        };
        // home uses `scroll` as the inspector cursor; the page views
        // (models/projects/sessions) clamp the scroll themselves; the
        // line-list views (harnesses/providers) scroll by offset here
        let view_scroll = match self.tab {
            "health" if !self.help => self
                .scroll
                .min(view_lines.len().saturating_sub(view_height)),
            "providers" if !self.help => self.scroll.min(view_lines.len().saturating_sub(1)),
            _ => 0,
        };

        let mode = if self.typing {
            "filter"
        } else if self.help {
            "help"
        } else {
            self.tab
        };
        let cloud_status = cloud_status(&self.hosted);

        if wide {
            let layout = status_bar_at(
                width,
                &status_input(
                    mode,
                    failed,
                    &window_label,
                    self.watch,
                    self.last_refresh.as_deref(),
                    self.active_only,
                    cloud_status,
                ),
                &super::views::chrome::live_status_hints(
                    super::shell::STATUS_HINTS,
                    &self.live_tabs,
                ),
            );
            Screen {
                wide: true,
                sidebar: sidebar_lines(
                    &theme,
                    self.tab,
                    failed,
                    self.options.no_history,
                    self.profile_label.as_deref(),
                ),
                view: view_lines,
                view_scroll,
                filter,
                rule: Some(Line::from(vec![ratatui::text::Span::styled(
                    "\u{2500}".repeat(width),
                    Style::new().fg(theme.color(super::theme::Role::Border)),
                )])),
                status: Some(status_bar_line(&layout, width, &theme)),
                ..empty
            }
        } else {
            let header = compact_header(&theme, &window_label, self.watch, failed);
            let tab_layout: TabBarLayout =
                tab_bar_at(width, self.tab, if self.help { 2 } else { 0 });
            let footer = footer_at(
                width,
                self.tab,
                self.active_only,
                cloud_status,
                &self.hints(),
            );
            Screen {
                wide: false,
                view: view_lines,
                view_scroll,
                header: Some(header),
                tabbar: Some(tab_bar(&tab_layout, self.tab, self.help, &theme)),
                filter,
                footer: Some(footer_line(&footer, width, &theme)),
                ..empty
            }
        }
    }
}

/// the page colour behind every screen, painted for a light theme — the
/// terminal's own otherwise (TS `Painted`, App.tsx:32)
fn paint_page(frame: &mut Frame, area: Rect, theme: &Theme) {
    if let Some(bg) = theme.page() {
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                if let Some(cell) = frame.buffer_mut().cell_mut((x, y)) {
                    cell.set_bg(bg);
                }
            }
        }
    }
}

/// paint one block of Lines into `area`, from `scroll` down. Everything the app
/// draws goes through here, so the no-wrap contract holds screen-wide.
fn paint_lines(frame: &mut Frame, area: Rect, lines: &[Line<'static>], scroll: usize) {
    let visible = area.height as usize;
    for (i, line) in lines.iter().skip(scroll).take(visible).enumerate() {
        let y = area.top() + i as u16;
        // set_line clips at max_width; the line builders guarantee the text
        // already fits (tests), so this is belt-and-braces
        frame
            .buffer_mut()
            .set_line(area.left(), y, line, area.width);
    }
}

/// paint one single-row Line into `row`
fn paint_row(frame: &mut Frame, row: Rect, line: &Line<'static>) {
    frame.buffer_mut().set_line(row.x, row.y, line, row.width);
}

/// the whole frame: wide (sidebar + status bar) or compact (header + tab bar +
/// footer), or the special screens (too narrow, scanning, error). All content
/// comes from [`App::screen`]; this function only places it.
pub fn paint(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let width = area.width as usize;
    let theme = app.theme();
    paint_page(frame, area, &theme);
    let screen = app.screen(width, area.height);

    if let Some(full) = &screen.full {
        paint_lines(frame, area, full, 0);
        return;
    }

    if screen.wide {
        let [content, rule_row, status_row] = Layout::vertical([
            Constraint::Min(0),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let [sidebar_col, main_col] =
            Layout::horizontal([Constraint::Length(SIDEBAR_WIDTH as u16), Constraint::Min(0)])
                .areas(content);

        // sidebar: one padding column, then SIDEBAR_INNER of text, then the rule
        let sidebar_area = Rect {
            x: sidebar_col.x + 1,
            y: sidebar_col.y,
            width: SIDEBAR_WIDTH as u16 - 2,
            height: sidebar_col.height,
        };
        paint_lines(frame, sidebar_area, &screen.sidebar, 0);
        for y in sidebar_col.top()..sidebar_col.bottom() {
            frame.buffer_mut()[(sidebar_col.x + SIDEBAR_WIDTH as u16 - 1, y)]
                .set_symbol("\u{2502}")
                .set_style(Style::new().fg(theme.color(super::theme::Role::Border)));
        }

        // main: one padding column, then the view
        let main_area = Rect {
            x: main_col.x + 1,
            y: main_col.y,
            width: main_col.width.saturating_sub(1),
            height: main_col.height,
        };
        let (head, body) = match &screen.filter {
            Some(row) => {
                paint_row(
                    frame,
                    Rect {
                        height: 1,
                        ..main_area
                    },
                    row,
                );
                (1usize, main_area.height.saturating_sub(1))
            }
            None => (0usize, main_area.height),
        };
        let body_area = Rect {
            y: main_area.y + head as u16,
            height: body,
            ..main_area
        };
        paint_lines(frame, body_area, &screen.view, screen.view_scroll);

        if let Some(rule) = &screen.rule {
            paint_row(frame, rule_row, rule);
        }
        if let Some(status) = &screen.status {
            paint_row(frame, status_row, status);
        }
    } else {
        match (
            &screen.filter,
            &screen.header,
            &screen.tabbar,
            &screen.footer,
        ) {
            (Some(filter), Some(header), Some(tabbar), Some(footer)) => {
                let [header_row, tab_row, filter_row, view_row, footer_row]: [Rect; 5] =
                    Layout::vertical([
                        Constraint::Length(1), // header
                        Constraint::Length(1), // tab bar
                        Constraint::Length(1), // filter row
                        Constraint::Min(0),    // the view
                        Constraint::Length(1), // footer
                    ])
                    .areas(area);
                paint_row(frame, header_row, header);
                paint_row(frame, tab_row, tabbar);
                paint_row(frame, filter_row, filter);
                paint_lines(frame, view_row, &screen.view, screen.view_scroll);
                paint_row(frame, footer_row, footer);
            }
            _ => {
                let [header_row, tab_row, view_row, footer_row]: [Rect; 4] = Layout::vertical([
                    Constraint::Length(1), // header
                    Constraint::Length(1), // tab bar
                    Constraint::Min(0),    // the view
                    Constraint::Length(1), // footer
                ])
                .areas(area);
                if let Some(header) = &screen.header {
                    paint_row(frame, header_row, header);
                }
                if let Some(tabbar) = &screen.tabbar {
                    paint_row(frame, tab_row, tabbar);
                }
                paint_lines(frame, view_row, &screen.view, screen.view_scroll);
                if let Some(footer) = &screen.footer {
                    paint_row(frame, footer_row, footer);
                }
            }
        }
    }
}

/// run the TUI (the app half of `index.tsx`). Returns when the user quits.
pub fn run(args: &super::super::cli::CliArgs, argv: &[String]) -> Result<(), String> {
    // Colour depth resolves exactly like the TS theme does: the flags/env first
    // (`requestedLevel`), then the terminal sniff (`sniffLevel`) — theme.ts:361.
    let level = color_flags::effective_level(argv, true).unwrap_or_else(|| {
        color_flags::sniff_level(
            None,
            std::env::var("COLORTERM").ok().as_deref(),
            std::env::var("TERM").ok().as_deref(),
            true,
        )
    });

    let guard = TerminalGuard::enable().map_err(|e| format!("terminal: {e}"))?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend).map_err(|e| format!("terminal: {e}"))?;
    terminal.clear().ok();

    let (mut tx, mut rx) = mpsc::channel();
    let mut viewer_args = args.clone();
    let mut app = App::for_terminal(args, level);
    app.scan(&tx);
    let mut last_scan = Instant::now();

    let result = loop {
        // redraw on every wake-up; ticks drive the spinner, the watch timer and
        let next = match rx.try_recv() {
            Err(TryRecvError::Empty)
                if crossterm::event::poll(Duration::from_millis(120))
                    .map_err(|e| e.to_string())? =>
            {
                match crossterm::event::read().map_err(|e| e.to_string())? {
                    crossterm::event::Event::Key(key) => Ok(Msg::Key(key)),
                    crossterm::event::Event::Resize(_, _) => Ok(Msg::Resize),
                    _ => continue,
                }
            }
            message => message,
        };
        match next {
            Ok(Msg::Key(key)) => {
                let key = filter_key_event(key);
                if key.is_some_and(|k| k.code == crossterm::event::KeyCode::F(2)) {
                    viewer_args.device.clone_from(&app.options.device);
                    if super::setup::show(&viewer_args, &mut terminal)?.apply(&mut viewer_args) {
                        (tx, rx) = mpsc::channel();
                        app = App::for_terminal(&viewer_args, level);
                        app.scan(&tx);
                    }
                } else if let Some(key) = key
                    && !handle_key(&mut app, key, &tx)
                {
                    break Ok(());
                }
            }
            Ok(Msg::Resize) => {}
            Ok(Msg::Scanned(result)) => {
                app.apply_prepared(*result);
                last_scan = Instant::now();
            }
            Err(TryRecvError::Empty) => {
                // Advance the spinner and check the watch timer.
                app.tick = app.tick.wrapping_add(1);

                if app.watch && !app.scanning && last_scan.elapsed() >= WATCH_INTERVAL {
                    app.scan(&tx);
                    last_scan = Instant::now();
                } else if !app.scanning {
                    continue;
                }
            }
            Err(TryRecvError::Disconnected) => break Err("event loop closed".to_string()),
        }
        if std::mem::take(&mut app.copy_summary)
            && let Some(summary) = app.week_summary()
        {
            use crossterm::ExecutableCommand as _;
            app.copied = io::stdout()
                .execute(crossterm::clipboard::CopyToClipboard::to_clipboard_from(
                    summary,
                ))
                .is_ok();
        }
        if terminal.draw(|f| paint(f, &mut app)).is_err() {
            break Err("render failed".to_string());
        }
    };

    drop(guard);
    // clear the alternate screen one last time so the shell prompt is clean
    let _ = io::stdout().flush();
    result
}

/// key release events (some terminals report them) are ignored — only presses
/// act
fn filter_key_event(key: crossterm::event::KeyEvent) -> Option<crossterm::event::KeyEvent> {
    use crossterm::event::KeyEventKind;
    match key.kind {
        KeyEventKind::Press => Some(key),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load::{HostedInfo, LoadedHistory};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use tokenwhor_core::testing::{r, r_with, s};

    fn seeded() -> App {
        let mut app = App::new(&crate::cli::CliArgs::default(), 3);
        let mut session = s(5_000_000);
        session.harness = tokenwhor_core::types::HarnessId::new("zcode");
        session.started_at = tokenwhor_core::normalize::now_ms() - 3_600_000;
        session.last_active_at = session.started_at + 60_000;
        app.apply_scan(Ok(LoadedHistory::from_local(
            vec![r(vec![session], "zcode")],
            HostedInfo::off(),
        )));
        app
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn overview_and_view_navigation_keep_their_shortcuts() {
        let mut app = seeded();
        let (tx, _rx) = mpsc::channel();
        for (code, tab, scroll) in [
            (KeyCode::Char('j'), "home", 1),
            (KeyCode::Char('k'), "home", 0),
            (KeyCode::Enter, "harnesses", 0),
            (KeyCode::Char('9'), "flex", 0),
            (KeyCode::Tab, "home", 0),
            (KeyCode::BackTab, "flex", 0),
            (KeyCode::Char('1'), "home", 0),
        ] {
            assert!(handle_key(&mut app, key(code), &tx));
            assert_eq!((app.tab, app.scroll), (tab, scroll), "{code:?}");
        }
    }

    #[test]
    fn health_retry_keeps_the_previous_view_until_the_new_scan_completes() {
        let mut app = seeded();
        app.tab = "health";
        app.scroll = 12;
        app.options.only = Some(Vec::new());
        app.options.no_history = true;
        app.options.offline = true;
        app.options.device = "this".into();
        app.apply_scan(Err("history unavailable".into()));
        assert_eq!(app.agg.as_ref().unwrap().grand_total, 5_000_000);

        let (tx, rx) = mpsc::channel();
        assert!(handle_key(&mut app, key(KeyCode::Char('r')), &tx));
        assert!(app.scanning);
        assert_eq!(app.scroll, 0);
        let Msg::Scanned(result) = rx.recv_timeout(Duration::from_secs(2)).unwrap() else {
            panic!("expected scan result");
        };
        app.apply_prepared(*result);
        assert!(!app.scanning);
        assert!(app.scan_error.is_none());
        assert_eq!(app.hosted.selected_device, "this");
        assert_eq!(app.hosted.pending_changes, None);
        assert_eq!(app.agg.as_ref().unwrap().grand_total, 0);
    }

    #[test]
    fn graph_keys_wrap_modes_and_retain_the_inspected_day() {
        let mut app = seeded();
        let days = &mut app.agg.as_mut().unwrap().by_day;
        let mut older = days[0].clone();
        older.day = "2026-01-01".into();
        days.insert(0, older);
        let (tx, _rx) = mpsc::channel();
        for code in [KeyCode::Char('2'), KeyCode::Left, KeyCode::Char('[')] {
            assert!(handle_key(&mut app, key(code), &tx));
        }
        assert_eq!(
            (app.tab, app.graph_plot, app.graph_day_back),
            ("graphs", Plot::Columns, 1)
        );
        for code in [KeyCode::Char(']'), KeyCode::Right, KeyCode::Right] {
            assert!(handle_key(&mut app, key(code), &tx));
        }
        assert_eq!(
            (app.tab, app.graph_plot, app.graph_day_back),
            ("graphs", Plot::Stacked, 0)
        );
        assert!(handle_key(&mut app, key(KeyCode::Tab), &tx));
        assert_eq!(app.tab, "harnesses");
    }

    #[test]
    fn f_cycles_the_range_and_rederives_the_snapshot() {
        let now = tokenwhor_core::normalize::now_ms();
        let mut app = App::new(&crate::cli::CliArgs::default(), 3);
        // one session from today, one from 100 days ago
        let mut fresh = s(5_000_000);
        fresh.started_at = now - 3_600_000;
        fresh.last_active_at = fresh.started_at + 60_000;
        let mut old = s(2_000_000);
        old.id = "old".into();
        old.started_at = now - 100 * 86_400_000;
        old.last_active_at = old.started_at + 60_000;
        app.apply_scan(Ok(LoadedHistory::from_local(
            vec![r(vec![fresh], "zcode"), r_with(vec![old], "codex", |_| {})],
            HostedInfo::off(),
        )));
        assert_eq!(app.range_idx, 0, "starts at seven days");
        let (tx, _rx) = mpsc::channel();
        for _ in 0..2 {
            assert!(handle_key(&mut app, key(KeyCode::Char('f')), &tx));
        }
        assert_eq!(app.agg.as_ref().unwrap().grand_total, 7_000_000);
        assert!(handle_key(&mut app, key(KeyCode::Char('f')), &tx));
        assert_eq!(app.range_idx, 0, "all -> 7d");
        // the snapshot is RE-DERIVED through the same pipeline the CLI uses:
        // the 100-day session is clipped out of the 7d view
        assert_eq!(app.agg.as_ref().unwrap().grand_total, 5_000_000);
        // the status bar's window label follows
        let screen = app.screen(160, 40);
        let status = screen.status.expect("wide status");
        let text: String = status.spans.iter().map(|s| s.content.clone()).collect();
        assert!(text.contains("7d"), "{text}");
        let _ = tx;
    }

    #[test]
    fn s_cycles_the_sort_and_models_fold_recent_onto_tokens() {
        let mut app = seeded();
        let (tx, _rx) = mpsc::channel();
        // sessions: recent -> tokens -> cost -> recent
        assert_eq!(app.sort_idx, 0);
        assert!(handle_key(&mut app, key(KeyCode::Char('s')), &tx));
        assert_eq!(app.sort_idx, 1, "recent -> tokens");
        assert!(handle_key(&mut app, key(KeyCode::Char('s')), &tx));
        assert_eq!(app.sort_idx, 2, "tokens -> cost");
        assert!(handle_key(&mut app, key(KeyCode::Char('s')), &tx));
        assert_eq!(app.sort_idx, 0, "cost -> recent");
        // on models, cycling into 'recent' skips it: the models view would
        // render the same order twice in a row (App.tsx:261-269)
        app.tab = "models";
        app.sort_idx = 2; // cost
        assert!(handle_key(&mut app, key(KeyCode::Char('s')), &tx));
        assert_eq!(app.sort_idx, 1, "cost -> (recent skipped) -> tokens");
        assert!(handle_key(&mut app, key(KeyCode::Char('s')), &tx));
        assert_eq!(app.sort_idx, 2, "tokens -> cost, never sitting on recent");
        let _ = tx;
    }

    #[test]
    fn the_first_scan_actually_starts() {
        // the boot regression: `scanning` starts false so the initial scan()
        // call passes the in-flight guard; a never-scanning app shows the
        // spinner forever
        let mut app = seeded();
        app.harnesses = None;
        app.agg = None;
        app.options.only = Some(Vec::new());
        app.options.offline = true;
        app.options.no_history = true;
        assert!(!app.scanning);
        let (tx, rx) = mpsc::channel();
        app.scan(&tx);
        assert!(app.scanning, "the worker is in flight");
        // the worker really runs: it answers (with an error envelope at worst)
        let msg = rx.recv_timeout(std::time::Duration::from_secs(120));
        assert!(matches!(msg, Ok(Msg::Scanned(_))), "worker never answered");
    }
}
