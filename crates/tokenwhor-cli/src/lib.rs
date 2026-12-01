//! Command-line parsing, commands, terminal UI, and shareable reports.

pub mod cli;
pub mod color;
pub mod commands;
pub mod stats;
pub mod stats_service;
pub mod tui;
pub mod web;

pub use tokenwhor_app::load;
