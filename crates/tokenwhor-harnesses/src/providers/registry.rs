//! Provider identities, collectors, and their platform-specific discovery paths.

use std::path::PathBuf;

use tokenwhor_core::types::{HarnessResult, ProviderInfo};

use super::amp;
use super::claude;
use super::cline;
use super::codex;
use super::commandcode;
use super::crush;
use super::droid_codebuff;
use super::gemini;
use super::goose;
use super::grok;
use super::hermes;
use super::jsonl_agents;
use super::opencode;
use super::pi;
use super::zcode;
use super::zed;

/// The collector half of the TS `Provider` interface (`load()`). It runs in
/// the child process spawned by [`crate::scan`], never in the scanner.
/// Failure is the `Err` the TS `load()` throws; the child maps it to
/// `{"error":"Harness collector failed"}`.
pub type CollectFn = fn(&ProviderInfo) -> Result<HarnessResult, String>;

/// Static identity + collector of one harness (TS `Provider`,
/// packages/core types.ts). `collect` is `None` until the collector is
/// ported; the child then reports `Harness collector not yet ported`.
/// (No `PartialEq`: it would compare fn pointers, which is not meaningful.)
#[derive(Debug, Clone)]
pub struct Provider {
    pub info: ProviderInfo,
    pub collect: Option<CollectFn>,
}

impl Provider {
    pub fn new(id: &str, name: &str, data_path: String) -> Self {
        Provider {
            info: ProviderInfo::new(id, name, &data_path),
            collect: None,
        }
    }
}

/// Keep an explicit HOME for existing shell setups and use USERPROFILE on Windows.
pub(crate) fn home() -> PathBuf {
    env_path("HOME")
        .or_else(|| {
            if cfg!(windows) {
                env_path("USERPROFILE")
            } else {
                None
            }
        })
        .unwrap_or_default()
}

fn env_path(env: &str) -> Option<PathBuf> {
    std::env::var_os(env)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// An existing per-harness override replaces the home-based default.
pub(crate) fn env_or(env: &str, rest: &[&str]) -> PathBuf {
    env_path(env).unwrap_or_else(|| fixed(rest))
}

fn env_then(env: &str, base: &[&str], extra: &[&str]) -> PathBuf {
    let mut p = env_or(env, base);
    p.extend(extra);
    p
}

fn fixed(rest: &[&str]) -> PathBuf {
    let mut p = home();
    p.extend(rest);
    p
}

fn xdg_data_home() -> PathBuf {
    env_or("XDG_DATA_HOME", &[".local", "share"])
}

fn local_app_data() -> PathBuf {
    env_or("LOCALAPPDATA", &["AppData", "Local"])
}

fn roaming_app_data() -> PathBuf {
    env_or("APPDATA", &["AppData", "Roaming"])
}

// Keep collecting from the historical location when the native source file
// is absent. A present but unreadable source must surface its own error.
fn with_legacy_path(primary: PathBuf, legacy: PathBuf) -> PathBuf {
    if primary != legacy && matches!(primary.try_exists(), Ok(false)) && legacy.is_file() {
        legacy
    } else {
        primary
    }
}

pub(super) fn codex_data_dir() -> PathBuf {
    env_path("CODEX_DATA_DIR")
        .or_else(|| env_path("CODEX_HOME"))
        .unwrap_or_else(|| fixed(&[".codex"]))
}

fn opencode_db() -> PathBuf {
    let dir = xdg_data_home().join("opencode");
    if let Some(db) = env_path("OPENCODE_DB") {
        // An in-memory OpenCode instance has no file a collector can open.
        return if db == std::path::Path::new(":memory:") {
            PathBuf::new()
        } else {
            dir.join(db)
        };
    }
    with_legacy_path(
        dir.join("opencode.db"),
        fixed(&[".local", "share", "opencode", "opencode.db"]),
    )
}

fn hermes_db() -> PathBuf {
    if let Some(dir) = env_path("HERMES_HOME") {
        return dir.join("state.db");
    }
    let legacy = fixed(&[".hermes", "state.db"]);
    if cfg!(windows) {
        with_legacy_path(local_app_data().join("hermes").join("state.db"), legacy)
    } else {
        legacy
    }
}

fn commandcode_state() -> PathBuf {
    let legacy = fixed(&[
        "Library",
        "Application Support",
        "Command Code",
        "app-state.json",
    ]);
    let base = if cfg!(windows) {
        roaming_app_data()
    } else if cfg!(target_os = "macos") {
        return legacy;
    } else {
        env_or("XDG_CONFIG_HOME", &[".config"])
    };
    with_legacy_path(base.join("Command Code").join("app-state.json"), legacy)
}

fn zed_db() -> PathBuf {
    let legacy = fixed(&[
        "Library",
        "Application Support",
        "Zed",
        "threads",
        "threads.db",
    ]);
    let base = if cfg!(windows) {
        local_app_data().join("Zed")
    } else if cfg!(target_os = "macos") {
        return legacy;
    } else {
        env_path("FLATPAK_XDG_DATA_HOME")
            .or_else(|| env_path("XDG_DATA_HOME").filter(|path| path.is_absolute()))
            .unwrap_or_else(|| fixed(&[".local", "share"]))
            .join("zed")
    };
    with_legacy_path(base.join("threads").join("threads.db"), legacy)
}

fn crush_state() -> PathBuf {
    if let Some(dir) = env_path("CRUSH_GLOBAL_DATA") {
        return with_legacy_path(dir.join("projects.json"), dir.join("crush.db"));
    }
    let base = if cfg!(windows) {
        env_path("XDG_DATA_HOME").unwrap_or_else(local_app_data)
    } else {
        xdg_data_home()
    };
    let dir = base.join("crush");
    with_legacy_path(
        with_legacy_path(dir.join("projects.json"), dir.join("crush.db")),
        fixed(&[".local", "share", "crush", "crush.db"]),
    )
}

fn goose_db() -> PathBuf {
    let suffix = ["sessions", "sessions.db"];
    if let Some(mut root) = env_path("GOOSE_PATH_ROOT").filter(|path| path.is_absolute()) {
        root.push("data");
        root.extend(suffix);
        return root;
    }
    let mut current = if cfg!(windows) {
        let mut base = roaming_app_data();
        base.extend(["Block", "goose", "data"]);
        base
    } else if cfg!(target_os = "macos") {
        fixed(&["Library", "Application Support", "Block.block.goose"])
    } else {
        xdg_data_home().join("goose")
    };
    current.extend(suffix);
    let legacy = env_or("XDG_CONFIG_HOME", &[".config"])
        .join("goose")
        .join("sessions")
        .join("sessions.db");
    let legacy = with_legacy_path(
        legacy,
        fixed(&[".config", "goose", "sessions", "sessions.db"]),
    );
    with_legacy_path(current, legacy)
}

struct Definition {
    id: &'static str,
    name: &'static str,
    path: fn() -> PathBuf,
    collect: CollectFn,
}

impl Definition {
    const fn new(
        id: &'static str,
        name: &'static str,
        path: fn() -> PathBuf,
        collect: CollectFn,
    ) -> Self {
        Self {
            id,
            name,
            path,
            collect,
        }
    }

    fn provider(&self) -> Provider {
        let path = (self.path)();
        Provider {
            info: ProviderInfo::new(self.id, self.name, &path.to_string_lossy()),
            collect: Some(self.collect),
        }
    }
}

const DEFINITIONS: &[Definition] = &[
    Definition::new(
        "codex",
        "Codex CLI",
        || codex_data_dir().join("sessions"),
        codex::collect,
    ),
    Definition::new("opencode", "OpenCode", opencode_db, opencode::collect),
    Definition::new("hermes", "Hermes", hermes_db, hermes::collect),
    Definition::new(
        "claude",
        "Claude Code",
        || {
            env_path("CLAUDE_DATA_DIR")
                .or_else(|| env_path("CLAUDE_CONFIG_DIR"))
                .unwrap_or_else(|| fixed(&[".claude"]))
                .join("projects")
        },
        claude::collect,
    ),
    Definition::new(
        "gemini",
        "Gemini CLI",
        || fixed(&[".gemini"]),
        gemini::collect,
    ),
    Definition::new(
        "cline",
        "Cline",
        || fixed(&[".cline", "data", "sessions"]),
        cline::collect,
    ),
    Definition::new(
        "commandcode",
        "Command Code",
        commandcode_state,
        commandcode::collect,
    ),
    Definition::new(
        "zcode",
        "ZCode",
        || fixed(&[".zcode", "cli", "db", "db.sqlite"]),
        zcode::collect,
    ),
    Definition::new("zed", "Zed", zed_db, zed::collect),
    Definition::new(
        "pi",
        "Pi",
        || env_then("PI_AGENT_DIR", &[".pi", "agent"], &["sessions"]),
        pi::pi_collect,
    ),
    Definition::new(
        "amp",
        "Amp",
        || env_then("AMP_DATA_DIR", &[".config", "amp"], &["threads"]),
        amp::collect,
    ),
    Definition::new("crush", "Crush", crush_state, crush::collect),
    Definition::new("goose", "Goose", goose_db, goose::collect),
    Definition::new(
        "qwen",
        "Qwen Code",
        || env_or("QWEN_DATA_DIR", &[".qwen"]),
        jsonl_agents::qwen_collect,
    ),
    Definition::new(
        "kimi",
        "Kimi CLI",
        || env_or("KIMI_DATA_DIR", &[".kimi"]),
        jsonl_agents::kimi_collect,
    ),
    Definition::new(
        "droid",
        "Droid",
        || env_or("DROID_SESSIONS_DIR", &[".factory", "sessions"]),
        droid_codebuff::droid_collect,
    ),
    Definition::new(
        "codebuff",
        "Codebuff",
        || env_or("CODEBUFF_DATA_DIR", &[".config", "manifold"]),
        droid_codebuff::codebuff_collect,
    ),
    Definition::new(
        "grok",
        "Grok CLI",
        || env_then("GROK_HOME", &[".grok"], &["sessions"]),
        grok::collect,
    ),
];

pub fn providers() -> Vec<Provider> {
    DEFINITIONS.iter().map(Definition::provider).collect()
}

// Resolve the selected path only. A collector child has no need to probe
// other providers' directories.
pub fn find_provider(id: &str) -> Option<Provider> {
    DEFINITIONS
        .iter()
        .find(|def| def.id == id)
        .map(Definition::provider)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokenwhor_core::types::HARNESS_IDS;

    #[test]
    fn the_registry_is_the_same_complete_set_used_by_cli_detection() {
        let ids: Vec<&str> = DEFINITIONS.iter().map(|def| def.id).collect();
        assert_eq!(ids, HARNESS_IDS);
        assert!(find_provider("nope").is_none());
    }
}
