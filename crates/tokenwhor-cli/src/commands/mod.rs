//! Subcommands (TS `apps/cli/src/commands/`) plus local-first cloud device
//! enrollment and administration.

pub mod cloud;
pub mod import;
pub mod service;
pub mod sync;

/// This machine's display name in `sync`/`import` output, where the TS tool
/// printed the enrolled device's name. Short hostname, or "this device" when
/// even that cannot be asked (never fails the command over a label).
pub fn device_name() -> String {
    std::process::Command::new("hostname")
        .arg("-s")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "this device".to_string())
}
