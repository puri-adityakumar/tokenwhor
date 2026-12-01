//! Interactive entry point for local use, enrollment, and source selection.
use super::app::TerminalGuard;
use crate::{cli::CliArgs, commands::device_name};
use crossterm::{
    ExecutableCommand as _,
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers,
    },
};
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Layout},
    widgets::{List, ListItem, ListState, Paragraph, Wrap},
};
use std::{io, sync::mpsc, time::Duration};
use tokenwhor_core::{
    format::fmt_tokens,
    types::{HarnessId, HarnessResult, total_tokens},
};

type SetupTerminal = Terminal<CrosstermBackend<io::Stdout>>;

pub enum Choice {
    Local,
    Connect {
        url: String,
        name: String,
        owner_token: String,
    },
    Sources(Vec<HarnessId>),
    Cancelled,
}

pub fn run(args: &CliArgs) -> Result<Choice, String> {
    let _guard = TerminalGuard::enable().map_err(|e| e.to_string())?;
    let mut terminal =
        Terminal::new(CrosstermBackend::new(io::stdout())).map_err(|e| e.to_string())?;
    terminal.clear().map_err(|e| e.to_string())?;
    let connect_unavailable = if tokenwhor_app::load::offline_requested(args.offline) {
        Some("Device connection requires networking.")
    } else if args.no_history {
        Some("Device connection requires retained history.")
    } else {
        None
    };
    let mut menu = ListState::default().with_selected(Some(0));
    let mut sources = None;
    loop {
        let selected = menu.selected().unwrap_or(0);
        let help = match selected {
            0 => "Open the viewer for this device.",
            1 => connect_unavailable
                .unwrap_or("Enroll this device with your sync server and sync local usage."),
            _ => "Inspect detected sources and get a filtered viewer command.",
        };
        terminal
            .draw(|frame| {
                let [heading, options, detail, footer] = Layout::vertical([
                    Constraint::Length(2),
                    Constraint::Length(4),
                    Constraint::Min(1),
                    Constraint::Length(1),
                ])
                .areas(frame.area());
                frame.render_widget(Paragraph::new("Set up tokenwhor"), heading);
                let connect = if connect_unavailable.is_some() {
                    "Connect a device (unavailable)"
                } else {
                    "Connect a device"
                };
                frame.render_stateful_widget(
                    List::new(["Use locally", connect, "Choose sources"]).highlight_symbol("› "),
                    options,
                    &mut menu,
                );
                frame.render_widget(Paragraph::new(help).wrap(Wrap { trim: true }), detail);
                frame.render_widget(Paragraph::new("↑↓ move  Enter select  Esc exit"), footer);
            })
            .map_err(|e| e.to_string())?;

        let Event::Key(key) = event::read().map_err(|e| e.to_string())? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        if quit(key) || key.code == KeyCode::Esc {
            return Ok(Choice::Cancelled);
        }
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => menu.select(Some((selected + 1).min(2))),
            KeyCode::Up | KeyCode::Char('k') => menu.select(Some(selected.saturating_sub(1))),
            KeyCode::Enter => {
                let choice = match selected {
                    0 => Some(Choice::Local),
                    1 if connect_unavailable.is_none() => enrollment_form(&mut terminal)?,
                    1 => None,
                    _ => sources
                        .get_or_insert_with(|| SourcePicker::start(args.scan_timeout_ms))
                        .run(&mut terminal)?,
                };
                if let Some(choice) = choice {
                    return Ok(choice);
                }
            }
            _ => {}
        }
    }
}

fn quit(key: KeyEvent) -> bool {
    matches!(key.code, KeyCode::Char('c' | 'd')) && key.modifiers.contains(KeyModifiers::CONTROL)
}

fn enrollment_form(terminal: &mut SetupTerminal) -> Result<Option<Choice>, String> {
    // Terminals with bracketed paste deliver clipboard text as a single event,
    // so a copied trailing newline cannot submit the enrollment.
    let bracketed_paste = terminal.backend_mut().execute(EnableBracketedPaste).is_ok();
    let result = read_enrollment_fields(terminal);
    if bracketed_paste {
        terminal
            .backend_mut()
            .execute(DisableBracketedPaste)
            .map_err(|e| e.to_string())?;
    }
    result
}

fn read_enrollment_fields(terminal: &mut SetupTerminal) -> Result<Option<Choice>, String> {
    let default_name = device_name();
    let mut url = String::new();
    let mut name = String::new();
    let mut owner_token = String::new();
    for (label, help, default, hidden, input) in [
        (
            "Server URL",
            "Enter the HTTPS address of your sync server.",
            "",
            false,
            &mut url,
        ),
        (
            "Device name",
            "Press Enter to use the suggested name.",
            &default_name,
            false,
            &mut name,
        ),
        (
            "Owner token",
            "Enter enrolls this device and starts syncing local usage.",
            "",
            true,
            &mut owner_token,
        ),
    ] {
        loop {
            let shown = if hidden {
                "(input is hidden)"
            } else if input.is_empty() {
                default
            } else {
                input.as_str()
            };
            terminal
                .draw(|frame| {
                    let [heading, body, footer] = Layout::vertical([
                        Constraint::Length(2),
                        Constraint::Min(1),
                        Constraint::Length(1),
                    ])
                    .areas(frame.area());
                    frame.render_widget(
                        Paragraph::new("Set up tokenwhor · Connect a device"),
                        heading,
                    );
                    frame.render_widget(
                        Paragraph::new(format!("{label}\n{shown}\n\n{help}"))
                            .wrap(Wrap { trim: false }),
                        body,
                    );
                    let keys = if hidden {
                        "Enter connect  Esc back"
                    } else {
                        "Enter continue  Esc back"
                    };
                    frame.render_widget(Paragraph::new(keys), footer);
                })
                .map_err(|e| e.to_string())?;

            match event::read().map_err(|e| e.to_string())? {
                Event::Paste(value) if !value.trim().chars().any(char::is_control) => {
                    input.push_str(value.trim());
                }
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    if quit(key) {
                        return Ok(Some(Choice::Cancelled));
                    }
                    match key.code {
                        KeyCode::Esc => return Ok(None),
                        KeyCode::Backspace => {
                            input.pop();
                        }
                        KeyCode::Char(ch)
                            if !ch.is_control()
                                && !key
                                    .modifiers
                                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                        {
                            input.push(ch);
                        }
                        KeyCode::Enter if !input.trim().is_empty() || !default.is_empty() => {
                            *input = if input.trim().is_empty() {
                                default.to_owned()
                            } else {
                                input.trim().to_owned()
                            };
                            break;
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
    Ok(Some(Choice::Connect {
        url,
        name,
        owner_token,
    }))
}

struct SourcePicker {
    scan: mpsc::Receiver<Result<Vec<HarnessResult>, String>>,
    results: Option<Vec<HarnessResult>>,
    checked: Vec<bool>,
    list: ListState,
}

impl SourcePicker {
    fn start(timeout_ms: Option<u64>) -> Self {
        let (tx, scan) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(tokenwhor_app::load::load_all(None, timeout_ms));
        });
        Self {
            scan,
            results: None,
            checked: Vec::new(),
            list: ListState::default().with_selected(Some(0)),
        }
    }

    fn run(&mut self, terminal: &mut SetupTerminal) -> Result<Option<Choice>, String> {
        let Self {
            scan,
            results,
            checked,
            list,
        } = self;
        loop {
            if results.is_none() {
                match scan.try_recv() {
                    Ok(scan) => {
                        let rows = scan?;
                        *checked = rows
                            .iter()
                            .map(|h| h.installed && !h.sessions.is_empty())
                            .collect();
                        *results = Some(rows);
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        return Err("source scan stopped".into());
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
            terminal
                .draw(|frame| {
                    let [heading, body, footer] = Layout::vertical([
                        Constraint::Length(1),
                        Constraint::Min(0),
                        Constraint::Length(1),
                    ])
                    .areas(frame.area());
                    frame.render_widget(Paragraph::new("Setup · Choose sources to track"), heading);
                    if let Some(rows) = &results {
                        let items = rows.iter().zip(checked.iter()).map(|(h, selected)| {
                            let status = if h.error.is_some() {
                                "scan failed".to_string()
                            } else if h.installed {
                                format!(
                                    "{} tokens · {} sessions",
                                    fmt_tokens(
                                        h.sessions
                                            .iter()
                                            .map(|s| total_tokens(&s.tokens))
                                            .sum::<i64>()
                                            as f64
                                    ),
                                    h.sessions.len()
                                )
                            } else {
                                "absent".to_string()
                            };
                            ListItem::new(format!(
                                "[{}] {:14} {status}  {}",
                                if *selected { "x" } else { " " },
                                h.name,
                                super::views::charts::short_path(&h.data_path)
                            ))
                        });
                        frame.render_stateful_widget(
                            List::new(items).highlight_symbol("› "),
                            body,
                            list,
                        );
                        frame.render_widget(
                            Paragraph::new(
                                "↑↓ move  Space toggle  a/n all/none  Enter done  Esc back",
                            ),
                            footer,
                        );
                    } else {
                        frame.render_widget(Paragraph::new("Scanning local sources…"), body);
                        frame.render_widget(Paragraph::new("Esc back"), footer);
                    }
                })
                .map_err(|e| e.to_string())?;
            if results.is_none()
                && !event::poll(Duration::from_millis(120)).map_err(|e| e.to_string())?
            {
                continue;
            }
            let Event::Key(key) = event::read().map_err(|e| e.to_string())? else {
                continue;
            };
            if key.kind != KeyEventKind::Press {
                continue;
            }
            if quit(key) {
                return Ok(Some(Choice::Cancelled));
            }
            if key.code == KeyCode::Esc {
                return Ok(None);
            }
            let Some(rows) = results.as_ref() else {
                continue;
            };
            let i = list.selected().unwrap_or(0);
            match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    list.select(Some((i + 1).min(rows.len().saturating_sub(1))))
                }
                KeyCode::Up | KeyCode::Char('k') => list.select(Some(i.saturating_sub(1))),
                KeyCode::Char(' ') => {
                    if let Some(value) = checked.get_mut(i) {
                        *value = !*value
                    }
                }
                KeyCode::Char('a') => checked.fill(true),
                KeyCode::Char('n') => checked.fill(false),
                KeyCode::Enter => {
                    return Ok(Some(Choice::Sources(
                        rows.iter()
                            .zip(checked.iter())
                            .filter(|(_, on)| **on)
                            .map(|(h, _)| h.id.clone())
                            .collect(),
                    )));
                }
                _ => {}
            }
        }
    }
}
