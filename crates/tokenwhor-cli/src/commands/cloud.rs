//! Opt-in cloud enrollment and device administration.
use std::path::Path;

use crate::{commands::device_name, load::load_all};
use tokenwhor_app::sync::REQUEST_TIMEOUT;
pub use tokenwhor_app::sync::sync_cloud;
use tokenwhor_store::{HistoryDb, data_dir, history_db_path};
use tokenwhor_sync::client::{self, CloudConfig, HttpClient};

pub fn run_cloud(rest: &[String]) -> i32 {
    if token_argument_passed(rest) {
        return 2;
    }
    match rest.first().map(String::as_str) {
        Some("enroll") => enroll(rest),
        Some("status") => status(),
        Some("disable") => disable(),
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
        Some("list") => list_devices(),
        Some("rename") => mutate_device(rest, false),
        Some("revoke") => mutate_device(rest, true),
        _ => {
            eprintln!("Usage: tokenwhor-rs device <list|rename|revoke>");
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
        true
    } else {
        false
    }
}

fn enroll(rest: &[String]) -> i32 {
    let url = option(rest, "--url");
    let name = option(rest, "--name").unwrap_or_else(device_name);
    let token_file = option(rest, "--owner-token-file");
    let owner_token = match owner_token(token_file.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            return 2;
        }
    };
    let Some(url) = url else {
        eprintln!(
            "Usage: tokenwhor-rs cloud enroll --url URL [--name NAME] [--owner-token-file PATH]"
        );
        return 2;
    };
    enroll_device(url, &name, &owner_token)
}

/// Shared by the headless command and interactive setup. The owner token
/// stays in memory while the issued device token is saved for later sync.
pub fn enroll_device(url: String, name: &str, owner_token: &str) -> i32 {
    if name.trim().is_empty() {
        eprintln!("tokenwhor: --name must not be empty");
        return 2;
    }
    let validation_config = CloudConfig {
        url: url.clone(),
        device_id: "validation-only".into(),
        token: "validation-only".into(),
    };
    if let Err(error) = HttpClient::new(&validation_config, REQUEST_TIMEOUT) {
        eprintln!("tokenwhor: {error}");
        return 2;
    }
    let db = match HistoryDb::open(&history_db_path()) {
        Ok(db) => db,
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            return 1;
        }
    };
    let scanned = match load_all(None, None) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            return 1;
        }
    };
    if let Err(e) = db.merge_all(scanned, true) {
        eprintln!("tokenwhor: enrollment stopped; local history was not retained: {e}");
        return 1;
    }
    let installation_id = match db.device_id() {
        Ok(id) => id,
        Err(e) => {
            eprintln!("tokenwhor: could not read installation identity: {e}");
            return 1;
        }
    };
    let dir = data_dir();
    let guard = match client::lock_config(&dir) {
        Ok(guard) => guard,
        Err(error) => {
            eprintln!("tokenwhor: {error}");
            return 1;
        }
    };
    let enrollment = match client::enroll_installation(
        &url,
        owner_token,
        name,
        Some(&installation_id),
        REQUEST_TIMEOUT,
    ) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("tokenwhor: enrollment failed: {e}");
            return 1;
        }
    };
    let config = CloudConfig {
        url,
        device_id: enrollment.device.id.clone(),
        token: enrollment.token,
    };
    let cloud = match db.enroll_cloud(&dir, config) {
        Ok(cloud) => cloud,
        Err(e) => {
            eprintln!("tokenwhor: device enrolled but local enrollment could not be saved: {e}");
            return 1;
        }
    };
    drop(guard);
    match sync_cloud(&cloud) {
        Ok(()) => println!(
            "Enrolled {} and completed initial sync.",
            enrollment.device.name
        ),
        Err(e) => {
            eprintln!("tokenwhor: enrolled; initial sync is pending: {e}");
            return 1;
        }
    }
    0
}

fn status() -> i32 {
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

fn disable() -> i32 {
    let result = (|| -> Result<(), String> {
        let db = HistoryDb::open(&history_db_path()).map_err(|e| e.to_string())?;
        let dir = data_dir();
        let _guard = client::lock_config(&dir)?;
        db.disable_cloud(&dir).map_err(|e| e.to_string())
    })();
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

fn list_devices() -> i32 {
    let config = match client::load_config(&data_dir()) {
        Ok(Some(c)) => c,
        Ok(None) => {
            eprintln!("tokenwhor: cloud sync is not enabled");
            return 1;
        }
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            return 1;
        }
    };
    let client = match HttpClient::new(&config, REQUEST_TIMEOUT) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            return 1;
        }
    };
    match client.devices() {
        Ok(response) => {
            for d in response.devices {
                println!(
                    "{}\t{}\t{}",
                    d.id,
                    d.name,
                    if d.revoked { "revoked" } else { "active" }
                );
            }
            0
        }
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            1
        }
    }
}

fn mutate_device(rest: &[String], revoke: bool) -> i32 {
    let config = match client::load_config(&data_dir()) {
        Ok(Some(c)) => c,
        Ok(None) => {
            eprintln!("tokenwhor: cloud sync is not enabled");
            return 1;
        }
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            return 1;
        }
    };
    let Some(id) = rest.get(1).filter(|id| !id.trim().is_empty()) else {
        eprintln!("device ID required");
        return 2;
    };
    let name = option(rest, "--name");
    let token_file = option(rest, "--owner-token-file");
    let token = match owner_token(token_file.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("tokenwhor: {e}");
            return 2;
        }
    };
    let result = if revoke {
        client::revoke_device(&config.url, &token, id, REQUEST_TIMEOUT)
    } else if let Some(name) = name.as_deref() {
        if name.trim().is_empty() {
            eprintln!("--name must not be empty");
            return 2;
        }
        client::rename_device(&config.url, &token, id, name, REQUEST_TIMEOUT)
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

fn owner_token(path: Option<&str>) -> Result<String, String> {
    if let Ok(value) = std::env::var("TOKENWHOR_OWNER_TOKEN")
        && !value.is_empty()
    {
        return Ok(value);
    }
    let path = path
        .ok_or_else(|| "set TOKENWHOR_OWNER_TOKEN or pass --owner-token-file PATH".to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta =
            std::fs::metadata(path).map_err(|_| "cannot read owner token file".to_string())?;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err("owner token file must be private (mode 0600)".into());
        }
    }
    let value = std::fs::read_to_string(Path::new(path))
        .map_err(|_| "cannot read owner token file".to_string())?;
    let value = value.trim().to_string();
    if value.is_empty() {
        return Err("owner token file is empty".into());
    }
    Ok(value)
}

fn help_cloud() {
    eprintln!(
        "Usage: tokenwhor-rs cloud <enroll|status|disable>\n       tokenwhor-rs device <list|rename|revoke>\n\nOwner commands accept TOKENWHOR_OWNER_TOKEN or --owner-token-file PATH."
    );
}
