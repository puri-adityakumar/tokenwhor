//! Ported 1:1 from the TS repo's `packages/harnesses/src/providers/registry.ts`.
//! The probe paths come from each provider module listed there.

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

/// `$HOME` (shared by the registry probe paths and the zcode provider-config
/// path, which the TS computes from `homedir()` inside its own module).
pub(crate) fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

/// `process.env.X ?? join(homedir(), …)` — evaluated at provider-list build
/// time, exactly like the TS module-level constants. Also the resolver for
/// the droid config path (droid-codebuff.ts:177).
pub(crate) fn env_or(env: &str, rest: &[&str]) -> PathBuf {
    match std::env::var_os(env) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => {
            let mut p = home();
            p.extend(rest);
            p
        }
    }
}

/// The env override replaces the HOME-based BASE directory and the probe path
/// is joined beneath it either way (e.g. codex's `sessionsDir =
/// join(dataDir, 'sessions')` where `dataDir = env.CODEX_DATA_DIR ?? ~/.codex`).
pub(crate) fn env_then(env: &str, base: &[&str], extra: &[&str]) -> PathBuf {
    let mut p = env_or(env, base);
    p.extend(extra);
    p
}

fn fixed(rest: &[&str]) -> PathBuf {
    let mut p = home();
    p.extend(rest);
    p
}

/// All 18 harness identities in registry order (TS `PROVIDERS`,
/// registry.ts:19), with each provider's probe path:
///
/// | id | dataPath |
/// |---|---|
/// | codex | `$CODEX_DATA_DIR` or `~/.codex/sessions` (codex.ts:126,159) |
/// | opencode | `~/.local/share/opencode/opencode.db` (opencode.ts:19) |
/// | hermes | `~/.hermes/state.db` (hermes.ts:17-18) |
/// | claude | `$CLAUDE_DATA_DIR` or `~/.claude/projects` (claude.ts:9-10) |
/// | gemini | `~/.gemini` (gemini.ts:14) |
/// | cline | `~/.cline/data/sessions` (cline.ts:16-17) |
/// | commandcode | `~/Library/Application Support/Command Code/app-state.json` (commandcode.ts:16) |
/// | zcode | `~/.zcode/cli/db/db.sqlite` (zcode.ts:34) |
/// | zed | `~/Library/Application Support/Zed/threads/threads.db` (zed.ts:20) |
/// | pi | `$PI_AGENT_DIR` or `~/.pi/agent/sessions` (pi.ts:4-7) |
/// | amp | `$AMP_DATA_DIR` or `~/.config/amp/threads` (amp.ts:14-15) |
/// | crush | `~/.local/share/crush/crush.db` (crush.ts:16) |
/// | goose | `~/.config/goose/sessions/sessions.db` (goose.ts:16) |
/// | qwen | `$QWEN_DATA_DIR` or `~/.qwen` (jsonl-agents.ts:83) |
/// | kimi | `$KIMI_DATA_DIR` or `~/.kimi` (jsonl-agents.ts:88) |
/// | droid | `$DROID_SESSIONS_DIR` or `~/.factory/sessions` (droid-codebuff.ts:176) |
/// | codebuff | `$CODEBUFF_DATA_DIR` or `~/.config/manifold` (droid-codebuff.ts:180) |
/// | grok | `$GROK_HOME` or `~/.grok/sessions` (grok.ts:115-155) |
/// Render a probe path the way the TS template literals do (platform
/// separators, lossy for non-UTF-8 — the paths only feed `existsSync`).
fn path_str(p: PathBuf) -> String {
    p.to_string_lossy().into_owned()
}

pub fn providers() -> Vec<Provider> {
    vec![
        // codex: the collector is ported and registered (the rollout parser
        // with cache-decremented inputs and quota events, codex.ts).
        Provider {
            info: ProviderInfo::new(
                "codex",
                "Codex CLI",
                &path_str(env_then("CODEX_DATA_DIR", &[".codex"], &["sessions"])),
            ),
            collect: Some(codex::collect),
        },
        // opencode: the collector is ported and registered (the reported-cost
        // session reader with step-finish daily slices, opencode.ts).
        Provider {
            info: ProviderInfo::new(
                "opencode",
                "OpenCode",
                &path_str(fixed(&[".local", "share", "opencode", "opencode.db"])),
            ),
            collect: Some(opencode::collect),
        },
        // hermes: the collector is ported and registered (the billing-
        // provider session reader, hermes.ts).
        Provider {
            info: ProviderInfo::new(
                "hermes",
                "Hermes",
                &path_str(fixed(&[".hermes", "state.db"])),
            ),
            collect: Some(hermes::collect),
        },
        // claude: the collector is ported and registered (TS registry.ts wires
        // every provider's load(); claude.ts:51 builds the provider itself).
        Provider {
            info: ProviderInfo::new(
                "claude",
                "Claude Code",
                &path_str(env_then("CLAUDE_DATA_DIR", &[".claude"], &["projects"])),
            ),
            collect: Some(claude::collect),
        },
        // gemini: the collector is ported and registered (TS registry.ts wires
        // every provider's load(); gemini.ts:96 builds the provider itself).
        Provider {
            info: ProviderInfo::new("gemini", "Gemini CLI", &path_str(fixed(&[".gemini"]))),
            collect: Some(gemini::collect),
        },
        // cline: the collector is ported and registered (TS registry.ts wires
        // every provider's load(); cline.ts:115 builds the provider itself).
        Provider {
            info: ProviderInfo::new(
                "cline",
                "Cline",
                &path_str(fixed(&[".cline", "data", "sessions"])),
            ),
            collect: Some(cline::collect),
        },
        // commandcode: the collector is ported and registered (the pruned
        // thread tail plus the account-level reported total, commandcode.ts).
        Provider {
            info: ProviderInfo::new(
                "commandcode",
                "Command Code",
                &path_str(fixed(&[
                    "Library",
                    "Application Support",
                    "Command Code",
                    "app-state.json",
                ])),
            ),
            collect: Some(commandcode::collect),
        },
        // zcode: the collector is ported and registered (TS registry.ts wires
        // every provider's load(); the remaining 17 land in later ports).
        Provider {
            info: ProviderInfo::new(
                "zcode",
                "ZCode",
                &path_str(fixed(&[".zcode", "cli", "db", "db.sqlite"])),
            ),
            collect: Some(zcode::collect),
        },
        // zed: the collector is ported and registered (the threads.db reader
        // with per-row zstd payloads, zed.ts).
        Provider {
            info: ProviderInfo::new(
                "zed",
                "Zed",
                &path_str(fixed(&[
                    "Library",
                    "Application Support",
                    "Zed",
                    "threads",
                    "threads.db",
                ])),
            ),
            collect: Some(zed::collect),
        },
        // pi: the collector is ported and registered (TS registry.ts imports
        // piProvider from pi.ts, the makeJsonlProvider call with the split
        // installedPath/sessions probe paths).
        Provider {
            info: ProviderInfo::new(
                "pi",
                "Pi",
                &path_str(env_then("PI_AGENT_DIR", &[".pi", "agent"], &["sessions"])),
            ),
            collect: Some(pi::pi_collect),
        },
        // amp: the collector is ported and registered (TS registry.ts wires
        // every provider's load(); amp.ts:71 builds the provider itself).
        Provider {
            info: ProviderInfo::new(
                "amp",
                "Amp",
                &path_str(env_then("AMP_DATA_DIR", &[".config", "amp"], &["threads"])),
            ),
            collect: Some(amp::collect),
        },
        // crush: the collector is ported and registered (TS registry.ts wires
        // every provider's load(); crush.ts:31 builds the provider itself).
        Provider {
            info: ProviderInfo::new(
                "crush",
                "Crush",
                &path_str(fixed(&[".local", "share", "crush", "crush.db"])),
            ),
            collect: Some(crush::collect),
        },
        // goose: the collector is ported and registered (TS registry.ts wires
        // every provider's load(); goose.ts:36 builds the provider itself).
        Provider {
            info: ProviderInfo::new(
                "goose",
                "Goose",
                &path_str(fixed(&[".config", "goose", "sessions", "sessions.db"])),
            ),
            collect: Some(goose::collect),
        },
        // qwen/kimi: the jsonl-agents collector is ported and registered (TS
        // registry.ts:15 imports qwenProvider/kimiProvider from jsonl-agents.ts,
        // the one module that owns both harness ids and their extractors).
        Provider {
            info: ProviderInfo::new(
                "qwen",
                "Qwen Code",
                &path_str(env_or("QWEN_DATA_DIR", &[".qwen"])),
            ),
            collect: Some(jsonl_agents::qwen_collect),
        },
        Provider {
            info: ProviderInfo::new(
                "kimi",
                "Kimi CLI",
                &path_str(env_or("KIMI_DATA_DIR", &[".kimi"])),
            ),
            collect: Some(jsonl_agents::kimi_collect),
        },
        // droid + codebuff: the droid-codebuff collector is ported and
        // registered (one TS module owning both harness ids, the way
        // registry.ts:16 imports droidProvider/codebuffProvider).
        Provider {
            info: ProviderInfo::new(
                "droid",
                "Droid",
                &path_str(env_or("DROID_SESSIONS_DIR", &[".factory", "sessions"])),
            ),
            collect: Some(droid_codebuff::droid_collect),
        },
        Provider {
            info: ProviderInfo::new(
                "codebuff",
                "Codebuff",
                &path_str(env_or("CODEBUFF_DATA_DIR", &[".config", "manifold"])),
            ),
            collect: Some(droid_codebuff::codebuff_collect),
        },
        // grok: the collector is ported and registered (the subagent-skipping
        // turn parser, grok.ts).
        Provider {
            info: ProviderInfo::new(
                "grok",
                "Grok CLI",
                &path_str(env_then("GROK_HOME", &[".grok"], &["sessions"])),
            ),
            collect: Some(grok::collect),
        },
    ]
}

/// Registry lookup by id (the TS `PROVIDERS.find(p => p.id === …)` the
/// collector child performs, collector.ts:3).
pub fn find_provider(id: &str) -> Option<Provider> {
    providers().into_iter().find(|p| p.info.id.as_str() == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokenwhor_core::types::HARNESS_IDS;

    #[test]
    fn the_registry_is_the_same_complete_set_used_by_cli_detection() {
        // Ported from the TS backend test (backend.test.ts:50).
        let all = providers();
        assert_eq!(all.len(), 18);
        let ids: Vec<&str> = all.iter().map(|p| p.info.id.as_str()).collect();
        let unique: std::collections::HashSet<&str> = ids.iter().copied().collect();
        assert_eq!(unique.len(), 18);
        assert!(ids.contains(&"droid"));
        // and it matches core's HARNESS_IDS order exactly
        assert_eq!(ids, HARNESS_IDS.to_vec());
        assert!(find_provider("zcode").is_some());
        assert!(find_provider("nope").is_none());
    }

    #[test]
    fn probe_paths_follow_home_and_default_to_the_ts_layout() {
        let real_home = std::env::var_os("HOME");
        // SAFETY: the only env mutation in this crate's tests; the registry
        // test above does not read the environment, so there is no race.
        unsafe {
            std::env::set_var("HOME", "/opt/fake-home");
            std::env::set_var("CODEX_DATA_DIR", "/data/codex");
        }
        let all = providers();
        unsafe {
            std::env::set_var("HOME", real_home.unwrap_or_default());
            std::env::remove_var("CODEX_DATA_DIR");
        }
        // the per-harness env override wins over $HOME layout (codex.ts:159)
        assert_eq!(
            all.iter()
                .find(|p| p.info.id.as_str() == "codex")
                .unwrap()
                .info
                .data_path,
            "/data/codex/sessions"
        );
        let get = |id: &str| {
            all.iter()
                .find(|p| p.info.id.as_str() == id)
                .unwrap()
                .info
                .data_path
                .clone()
        };
        assert_eq!(get("claude"), "/opt/fake-home/.claude/projects");
        assert_eq!(
            get("opencode"),
            "/opt/fake-home/.local/share/opencode/opencode.db"
        );
        assert_eq!(get("hermes"), "/opt/fake-home/.hermes/state.db");
        assert_eq!(get("gemini"), "/opt/fake-home/.gemini");
        assert_eq!(get("cline"), "/opt/fake-home/.cline/data/sessions");
        assert_eq!(
            get("commandcode"),
            "/opt/fake-home/Library/Application Support/Command Code/app-state.json"
        );
        assert_eq!(get("zcode"), "/opt/fake-home/.zcode/cli/db/db.sqlite");
        assert_eq!(
            get("zed"),
            "/opt/fake-home/Library/Application Support/Zed/threads/threads.db"
        );
        assert_eq!(get("pi"), "/opt/fake-home/.pi/agent/sessions");
        assert_eq!(get("amp"), "/opt/fake-home/.config/amp/threads");
        assert_eq!(get("crush"), "/opt/fake-home/.local/share/crush/crush.db");
        assert_eq!(
            get("goose"),
            "/opt/fake-home/.config/goose/sessions/sessions.db"
        );
        assert_eq!(get("qwen"), "/opt/fake-home/.qwen");
        assert_eq!(get("kimi"), "/opt/fake-home/.kimi");
        assert_eq!(get("droid"), "/opt/fake-home/.factory/sessions");
        assert_eq!(get("codebuff"), "/opt/fake-home/.config/manifold");
        assert_eq!(get("grok"), "/opt/fake-home/.grok/sessions");
    }
}
