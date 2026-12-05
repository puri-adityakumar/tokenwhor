//! Opt-in cloud enrollment and device administration.
use std::path::Path;

use crate::commands::device_name;
use tokenwhor_app::sync::CLI_REQUEST_TIMEOUT as REQUEST_TIMEOUT;
pub use tokenwhor_app::sync::sync_cloud_cli;
use tokenwhor_store::{HistoryDb, data_dir, history_db_path};
use tokenwhor_sync::client::{self, HttpClient};

pub fn run_cloud(rest: &[String]) -> i32 {
    if token_argument_passed(rest) {
        return 2;
    }
    match rest.first().map(String::as_str) {
        Some("enroll") => enroll(rest),
        Some("status") => status(rest),
        Some("disable") => disable(),
        Some("pair-code") => pair_code(rest),
        _ => {
            help_cloud();
            2
        }
    }
}

pub fn run_device(rest: &[String]) -> i32 {
    if token_argument_passed(rest) {
        return 2;
    }
    match rest.first().map(String::as_str) {
        Some("list") => list_devices(rest),
        Some("show") => show_device(rest),
        Some("rename") => mutate_device(rest, false),
        Some("revoke") => mutate_device(rest, true),
        _ => {
            eprintln!("Usage: tokenwhor-rs device <list|show|rename|revoke>");
            2
        }
    }
}

fn token_argument_passed(rest: &[String]) -> bool {
    if rest.iter().any(|a| {
        a == "--token"
            || a.starts_with("--token=")
            || a == "--owner-token"
            || a.starts_with("--owner-token=")
    }) {
        eprintln!(
            "tokenwhor: pass owner secrets through TOKENWHOR_OWNER_TOKEN or --owner-token-file"
        );
        return true;
    }
    if rest
        .iter()
        .any(|a| a == "--pairing-code" || a.starts_with("--pairing-code="))
    {
        eprintln!(
            "tokenwhor: pass pairing codes through TOKENWHOR_PAIRING_CODE or --pairing-code-file"
        );
        return true;
    }
    false
}

fn enroll(rest: &[String]) -> i32 {
    let url = option(rest, "--url");
    let name = option(rest, "--name").unwrap_or_else(device_name);
    let token_file = option(rest, "--owner-token-file");
    let pairing_file = option(rest, "--pairing-code-file");
    let secret = match enrollment_secret(token_file.as_deref(), pairing_file.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            return 2;
        }
    };
    let Some(url) = url else {
        eprintln!(
            "Usage: tokenwhor-rs cloud enroll --url URL [--name NAME] [--owner-token-file PATH | --pairing-code-file PATH]"
        );
        return 2;
    };
    enroll_device(url, &name, &secret)
}

/// Shared by the headless command and interactive setup. The owner token or
/// one-time pairing code stays in memory while the issued device token is
/// saved for later sync.
pub fn enroll_device(url: String, name: &str, owner_token: &str) -> i32 {
    match tokenwhor_app::sync::enroll(url, name, owner_token, None, None) {
        Ok(tokenwhor_app::sync::Enrollment::Pending(message)) => {
            eprintln!("tokenwhor: {message}");
            1
        }
        Ok(tokenwhor_app::sync::Enrollment::Synced(message)) => {
            println!("{message}");
            0
        }
        Err((code, message)) => {
            eprintln!("tokenwhor: {message}");
            code
        }
    }
}

fn status(rest: &[String]) -> i32 {
    if rest.iter().any(|a| a == "--remote") {
        return remote_status(rest);
    }
    let data = data_dir();
    match client::load_config(&data) {
        Ok(Some(_)) => {
            let db = match HistoryDb::open(&history_db_path()) {
                Ok(db) => db,
                Err(e) => {
                    eprintln!("tokenwhor: {e}");
                    return 1;
                }
            };
            let cloud = match db.configured_cloud(&data) {
                Ok(Some(cloud)) => cloud,
                Ok(None) => {
                    println!("Cloud: disabled");
                    return 0;
                }
                Err(e) => {
                    eprintln!("tokenwhor: could not read sync status: {e}");
                    return 1;
                }
            };
            let cache = match cloud.cache() {
                Ok(cache) => cache,
                Err(e) => {
                    eprintln!("tokenwhor: could not read sync status: {e}");
                    return 1;
                }
            };
            let config = cloud.config();
            let pending = cache.pending_changes;
            println!(
                "Cloud: enabled\nServer: {}\nDevice: {}\nLast sync (epoch ms): {}\nCached devices: {}\nPending changes: {pending}",
                config.url,
                config.device_id,
                cache
                    .last_sync_at
                    .map(|t| t.to_string())
                    .unwrap_or_else(|| "never".into()),
                cache.devices.len()
            );
            for device in cache.devices {
                let count = cache
                    .remote_sessions
                    .iter()
                    .filter(|(origin, _)| origin == &device.id)
                    .count();
                println!(
                    "  {} ({})\t{} cached sessions{}",
                    device.name,
                    device.id,
                    count,
                    if device.revoked { "\trevoked" } else { "" }
                );
            }
            0
        }
        Ok(None) => {
            println!("Cloud: disabled");
            0
        }
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            1
        }
    }
}

fn remote_status(rest: &[String]) -> i32 {
    let (url, result) = match resolve_reader_target(rest) {
        Ok(ReaderTarget::Device(config)) => {
            let url = config.url.clone();
            let res = HttpClient::new(&config, REQUEST_TIMEOUT).and_then(|c| c.status());
            (url, res)
        }
        Ok(ReaderTarget::Owner { url, token }) => {
            let res = client::account_status(&url, &token, REQUEST_TIMEOUT);
            (url, res)
        }
        Err((code, e)) => {
            eprintln!("tokenwhor: {e}");
            return code;
        }
    };
    match result {
        Ok(st) => {
            println!(
                "Server: {url}\nActive devices: {}\nRevoked devices: {}\nSynced sessions: {}\nLast sync (epoch ms): {}\nCursor: {}",
                st.active_devices,
                st.revoked_devices,
                st.total_sessions,
                st.last_sync_at
                    .map(|t| t.to_string())
                    .unwrap_or_else(|| "never".into()),
                st.cursor
            );
            0
        }
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            1
        }
    }
}

fn pair_code(rest: &[String]) -> i32 {
    match rest.get(1).map(String::as_str) {
        Some("create") => create_pair_code(rest),
        Some("list") => list_pair_codes(rest),
        Some("revoke") => revoke_pair_code(rest),
        _ => {
            eprintln!(
                "Usage: tokenwhor-rs cloud pair-code <create|list|revoke> [--url URL] [--owner-token-file PATH]"
            );
            2
        }
    }
}

fn create_pair_code(rest: &[String]) -> i32 {
    let ttl = match option(rest, "--ttl") {
        Some(raw) => match raw.parse::<i64>() {
            Ok(v) if v > 0 => Some(v),
            _ => {
                eprintln!("tokenwhor: --ttl must be a positive integer number of seconds");
                return 2;
            }
        },
        None => None,
    };
    let (url, token) = match resolve_owner_target(rest) {
        Ok(v) => v,
        Err((code, e)) => {
            eprintln!("tokenwhor: {e}");
            return code;
        }
    };
    match client::create_pairing_code(&url, &token, ttl, REQUEST_TIMEOUT) {
        Ok(created) => {
            println!(
                "Pairing code: {}\nID: {}\nExpires (epoch ms): {}",
                created.code, created.id, created.expires_at
            );
            0
        }
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            1
        }
    }
}

fn list_pair_codes(rest: &[String]) -> i32 {
    let (url, token) = match resolve_owner_target(rest) {
        Ok(v) => v,
        Err((code, e)) => {
            eprintln!("tokenwhor: {e}");
            return code;
        }
    };
    match client::list_pairing_codes(&url, &token, REQUEST_TIMEOUT) {
        Ok(response) => {
            for code in response.codes {
                println!("{}\t{}\t{}", code.id, code.created_at, code.expires_at);
            }
            0
        }
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            1
        }
    }
}

fn revoke_pair_code(rest: &[String]) -> i32 {
    let Some(id) = rest
        .get(2)
        .filter(|id| !id.trim().is_empty() && !id.starts_with('-'))
    else {
        eprintln!("pairing code ID required");
        return 2;
    };
    let (url, token) = match resolve_owner_target(rest) {
        Ok(v) => v,
        Err((code, e)) => {
            eprintln!("tokenwhor: {e}");
            return code;
        }
    };
    match client::revoke_pairing_code(&url, &token, id, REQUEST_TIMEOUT) {
        Ok(revoked) => {
            println!("Revoked pairing code {}.", revoked.id);
            0
        }
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            1
        }
    }
}

fn disable() -> i32 {
    let result = tokenwhor_app::sync::disconnect();
    match result {
        Ok(()) => {
            println!("Cloud sync disabled; local history is retained.");
            0
        }
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            1
        }
    }
}

fn list_devices(rest: &[String]) -> i32 {
    let status = option(rest, "--status");
    if let Some(s) = status.as_deref()
        && !matches!(s, "active" | "revoked" | "all")
    {
        eprintln!("tokenwhor: --status must be one of active, revoked, or all");
        return 2;
    }
    let response = match resolve_reader_target(rest) {
        Ok(ReaderTarget::Device(config)) => HttpClient::new(&config, REQUEST_TIMEOUT)
            .and_then(|c| c.devices_with_status(status.as_deref())),
        Ok(ReaderTarget::Owner { url, token }) => {
            client::list_devices(&url, &token, status.as_deref(), REQUEST_TIMEOUT)
        }
        Err((code, e)) => {
            eprintln!("tokenwhor: {e}");
            return code;
        }
    };
    match response {
        Ok(response) => {
            for d in response.devices {
                let state = if d.revoked { "revoked" } else { "active" };
                if let Some(sessions) = d.session_count {
                    println!("{}\t{}\t{}\t{}", d.id, d.name, state, sessions);
                } else {
                    println!("{}\t{}\t{}", d.id, d.name, state);
                }
            }
            0
        }
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            1
        }
    }
}

fn show_device(rest: &[String]) -> i32 {
    let Some(id) = rest
        .get(1)
        .filter(|id| !id.trim().is_empty() && !id.starts_with('-'))
    else {
        eprintln!("device ID required");
        return 2;
    };
    let response = match resolve_reader_target(rest) {
        Ok(ReaderTarget::Device(config)) => {
            HttpClient::new(&config, REQUEST_TIMEOUT).and_then(|c| c.device(id))
        }
        Ok(ReaderTarget::Owner { url, token }) => {
            client::get_device(&url, &token, id, REQUEST_TIMEOUT)
        }
        Err((code, e)) => {
            eprintln!("tokenwhor: {e}");
            return code;
        }
    };
    match response {
        Ok(detail) => {
            let d = detail.device;
            println!(
                "ID: {}\nName: {}\nStatus: {}\nLast sync (epoch ms): {}\nSessions: {}",
                d.id,
                d.name,
                if d.revoked { "revoked" } else { "active" },
                d.last_sync_at
                    .map(|t| t.to_string())
                    .unwrap_or_else(|| "never".into()),
                d.session_count
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "unknown".into())
            );
            0
        }
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            1
        }
    }
}

fn mutate_device(rest: &[String], revoke: bool) -> i32 {
    let Some(id) = rest.get(1).filter(|id| !id.trim().is_empty()) else {
        eprintln!("device ID required");
        return 2;
    };
    let name = option(rest, "--name");
    let (url, token) = match resolve_owner_target(rest) {
        Ok(v) => v,
        Err((code, e)) => {
            eprintln!("tokenwhor: {e}");
            return code;
        }
    };
    let result = if revoke {
        client::revoke_device(&url, &token, id, REQUEST_TIMEOUT)
    } else if let Some(name) = name.as_deref() {
        if name.trim().is_empty() {
            eprintln!("--name must not be empty");
            return 2;
        }
        client::rename_device(&url, &token, id, name, REQUEST_TIMEOUT)
    } else {
        eprintln!("--name required for device rename");
        return 2;
    };
    match result {
        Ok(info) => {
            println!(
                "{}\t{}\t{}",
                info.id,
                info.name,
                if info.revoked { "revoked" } else { "active" }
            );
            0
        }
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            1
        }
    }
}

enum ReaderTarget {
    Device(client::CloudConfig),
    Owner { url: String, token: String },
}

fn resolve_reader_target(rest: &[String]) -> Result<ReaderTarget, (i32, String)> {
    let url_flag = option(rest, "--url");
    let token_file = option(rest, "--owner-token-file");
    if let Some(url) = url_flag {
        let token = owner_token(token_file.as_deref()).map_err(|e| (2, e))?;
        return Ok(ReaderTarget::Owner { url, token });
    }
    if token_file.is_some() {
        let config = client::load_config(&data_dir())
            .map_err(|e| (1, e))?
            .ok_or_else(|| {
                (
                    2,
                    "pass --url URL when using --owner-token-file without local cloud config"
                        .into(),
                )
            })?;
        let token = owner_token(token_file.as_deref()).map_err(|e| (2, e))?;
        return Ok(ReaderTarget::Owner {
            url: config.url,
            token,
        });
    }
    match client::load_config(&data_dir()) {
        Ok(Some(c)) => Ok(ReaderTarget::Device(c)),
        Ok(None) => Err((1, "cloud sync is not enabled".into())),
        Err(e) => Err((1, e)),
    }
}

fn resolve_owner_target(rest: &[String]) -> Result<(String, String), (i32, String)> {
    let url = if let Some(url) = option(rest, "--url") {
        url
    } else {
        match client::load_config(&data_dir()) {
            Ok(Some(c)) => c.url,
            Ok(None) => return Err((1, "cloud sync is not enabled (pass --url URL)".into())),
            Err(e) => return Err((1, e)),
        }
    };
    let token_file = option(rest, "--owner-token-file");
    let token = owner_token(token_file.as_deref()).map_err(|e| (2, e))?;
    Ok((url, token))
}

fn option(rest: &[String], name: &str) -> Option<String> {
    rest.iter()
        .find_map(|a| a.strip_prefix(&format!("{name}=")).map(str::to_owned))
        .or_else(|| {
            rest.iter()
                .position(|a| a == name)
                .and_then(|i| rest.get(i + 1))
                .filter(|v| !v.starts_with('-'))
                .cloned()
        })
}

fn enrollment_secret(
    owner_file: Option<&str>,
    pairing_file: Option<&str>,
) -> Result<String, String> {
    if let Some(path) = pairing_file {
        return read_private_secret_file(path, "pairing code");
    }
    if let Ok(value) = std::env::var("TOKENWHOR_PAIRING_CODE") {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    owner_token(owner_file)
}

fn owner_token(path: Option<&str>) -> Result<String, String> {
    if let Ok(value) = std::env::var("TOKENWHOR_OWNER_TOKEN")
        && !value.is_empty()
    {
        return Ok(value);
    }
    let path = path
        .ok_or_else(|| "set TOKENWHOR_OWNER_TOKEN or pass --owner-token-file PATH".to_string())?;
    read_private_secret_file(path, "owner token")
}

fn read_private_secret_file(path: &str, label: &str) -> Result<String, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(path).map_err(|_| format!("cannot read {label} file"))?;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(format!("{label} file must be private (mode 0600)"));
        }
    }
    let value = std::fs::read_to_string(Path::new(path))
        .map_err(|_| format!("cannot read {label} file"))?;
    let value = value.trim().to_string();
    if value.is_empty() {
        return Err(format!("{label} file is empty"));
    }
    Ok(value)
}

fn help_cloud() {
    eprintln!(
        "Usage: tokenwhor-rs cloud <enroll|status|disable|pair-code>\n       tokenwhor-rs device <list|show|rename|revoke>\n\nOwner commands accept TOKENWHOR_OWNER_TOKEN or --owner-token-file PATH.\nEnrollment also accepts TOKENWHOR_PAIRING_CODE or --pairing-code-file PATH."
    );
}
