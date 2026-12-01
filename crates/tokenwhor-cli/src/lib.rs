//! Command-line parsing, commands, terminal UI, and shareable reports.

pub mod cli;
pub mod color;
pub mod commands;
pub mod stats;
pub mod stats_service;
pub mod tui;
pub mod web;

pub use tokenwhor_app::load;

/// Write a complete headless report. A reader may close a pipeline early.
pub fn write_stdout(text: &str) -> Result<(), String> {
    use std::io::{ErrorKind, Write};

    let mut stdout = std::io::stdout().lock();
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::BrokenPipe => Ok(()),
        Err(err) => Err(err.to_string()),
    }
}
