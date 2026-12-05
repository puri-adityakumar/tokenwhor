//! Ratatui adapter for the shared setup wizard.
use super::app::TerminalGuard;
use crate::cli::CliArgs;
use crossterm::{
    ExecutableCommand,
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind,
        KeyModifiers,
    },
};
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Layout},
    style::{Color, Style},
    widgets::{List, ListState, Paragraph, Wrap},
};
use std::io;
use tokenwhor_app::onboarding::{Action, Page, Preferences, STEP, Wizard};

pub fn run(args: &mut CliArgs) -> Result<bool, String> {
    let _guard = TerminalGuard::enable().map_err(|e| e.to_string())?;
    let mut terminal =
        Terminal::new(CrosstermBackend::new(io::stdout())).map_err(|e| e.to_string())?;
    Ok(show(args, &mut terminal)?.apply(args))
}

pub(super) struct SetupOutcome {
    preferences: Option<Preferences>,
    disconnected: bool,
}

impl SetupOutcome {
    pub(super) fn apply(self, args: &mut CliArgs) -> bool {
        let changed = self.preferences.is_some() || self.disconnected;
        if let Some(prefs) = self.preferences {
            args.local_sources = Some(prefs.sources);
        }
        if self.disconnected && !matches!(args.device.as_str(), "all" | "this") {
            args.device = "all".into();
        }
        changed
    }
}

pub(super) fn show(
    args: &CliArgs,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
) -> Result<SetupOutcome, String> {
    let mut wizard = Wizard::new(
        tokenwhor_app::load::offline_requested(args.offline),
        args.no_history,
    )?;
    let paste = terminal.backend_mut().execute(EnableBracketedPaste).is_ok();
    let result = interact(&mut wizard, terminal);
    if paste {
        terminal
            .backend_mut()
            .execute(DisableBracketedPaste)
            .map_err(|e| e.to_string())?;
    }
    result.map(|done| SetupOutcome {
        disconnected: wizard.take_disconnected(),
        preferences: done.then_some(wizard.prefs),
    })
}
fn interact(
    w: &mut Wizard,
    term: &mut Terminal<CrosstermBackend<io::Stdout>>,
) -> Result<bool, String> {
    let mut index = 0;
    loop {
        let scanning = w.poll_scan();
        let rows = w.rows();
        index = index.min(rows.len().saturating_sub(1));
        let editing = w.editing.is_some();
        term.draw(|f| {
            let area = f.area();
            let logo = if w.page == Page::Welcome && area.height >= 19 {
                11
            } else {
                0
            };
            let [art, title, desc, body, msg, footer] = Layout::vertical([
                Constraint::Length(logo),
                Constraint::Length(2),
                Constraint::Length(3),
                Constraint::Min(1),
                Constraint::Length(2),
                Constraint::Length(1),
            ])
            .areas(area);
            let accent = Style::default().fg(Color::Rgb(229, 169, 60));
            if logo > 0 {
                f.render_widget(Paragraph::new(STEP).style(accent), art);
            }
            f.render_widget(Paragraph::new(w.title()).style(accent), title);
            f.render_widget(Paragraph::new(w.detail()).wrap(Wrap { trim: true }), desc);
            if editing {
                f.render_widget(
                    Paragraph::new(format!("{}▏", w.shown_input())).wrap(Wrap { trim: false }),
                    body,
                );
            } else {
                f.render_stateful_widget(
                    List::new(rows.iter().map(|(s, _)| s.as_str()))
                        .highlight_symbol("› ")
                        .highlight_style(accent),
                    body,
                    &mut ListState::default().with_selected(Some(index)),
                );
            }
            f.render_widget(
                Paragraph::new(w.message.as_str()).wrap(Wrap { trim: true }),
                msg,
            );
            f.render_widget(
                Paragraph::new(if editing {
                    "Enter save field · Ctrl-U clear · Esc cancel"
                } else {
                    "↑↓ move · Enter select · Esc back · Ctrl-C exit"
                }),
                footer,
            );
        })
        .map_err(|e| e.to_string())?;
        if scanning
            && !event::poll(std::time::Duration::from_millis(100)).map_err(|e| e.to_string())?
        {
            continue;
        }
        let key = match event::read().map_err(|e| e.to_string())? {
            Event::Paste(s) if editing => {
                w.paste(&s);
                continue;
            }
            Event::Key(k) if k.kind == KeyEventKind::Press => k,
            _ => continue,
        };
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Ok(false);
        }
        if key.code == KeyCode::Esc {
            if !w.back() {
                return Ok(false);
            }
            index = 0;
            continue;
        }
        let result = if editing {
            match key.code {
                KeyCode::Enter => w.accept(),
                KeyCode::Backspace => {
                    w.input.pop();
                    Ok(())
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    w.input.clear();
                    Ok(())
                }
                KeyCode::Char(c)
                    if !c.is_control()
                        && !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    w.input.push(c);
                    Ok(())
                }
                _ => Ok(()),
            }
        } else {
            match key.code {
                KeyCode::Down | KeyCode::Tab | KeyCode::Char('j') => {
                    index = (index + 1) % rows.len();
                    Ok(())
                }
                KeyCode::Up | KeyCode::BackTab | KeyCode::Char('k') => {
                    index = (index + rows.len() - 1) % rows.len();
                    Ok(())
                }
                KeyCode::Enter | KeyCode::Char(' ') => {
                    let a = rows[index].1.clone();
                    if matches!(a, Action::Check) {
                        term.draw(|f| {
                            f.render_widget(Paragraph::new("Checking server…"), f.area())
                        })
                        .map_err(|e| e.to_string())?;
                    }
                    if matches!(a, Action::Finish) {
                        term.draw(|f| f.render_widget(Paragraph::new("Saving setup…"), f.area()))
                            .map_err(|e| e.to_string())?;
                        match w.finish() {
                            Ok(()) => return Ok(true),
                            Err(e) => Err(e),
                        }
                    } else {
                        let prev = w.page;
                        let result = w.activate(a);
                        if prev != w.page {
                            index = 0;
                        }
                        result
                    }
                }
                _ => Ok(()),
            }
        };
        if let Err(e) = result {
            w.message = e;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_committed_disconnect_resets_the_remote_selector_even_without_saved_preferences() {
        let mut args = CliArgs {
            device: "remote-device".into(),
            ..CliArgs::default()
        };
        let cancelled = SetupOutcome {
            preferences: None,
            disconnected: false,
        };
        assert!(!cancelled.apply(&mut args));
        assert_eq!(args.device, "remote-device");

        let disconnected = SetupOutcome {
            preferences: None,
            disconnected: true,
        };
        assert!(disconnected.apply(&mut args));
        assert_eq!(args.device, "all");
    }
}
