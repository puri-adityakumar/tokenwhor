use std::path::Path;
use std::process::Command;

pub fn isolated_cli(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tokenwhor-rs"));
    command.env_clear().env("TZ", "UTC");
    if cfg!(windows) {
        command.env("USERPROFILE", home);
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
    } else {
        command.env("HOME", home);
    }
    command
}
