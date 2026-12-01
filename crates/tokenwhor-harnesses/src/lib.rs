//! `tokenwhor-harnesses` — the scan infrastructure and (from P2b on) the 18
//! collectors, ported from the TS repo's `packages/harnesses`.
//!
//! Modules mirror the TS files 1:1:
//!
//! | Rust | TS |
//! |---|---|
//! | [`scan`] | `scan.ts` (subprocess isolation, 4-way, 15s deadline) |
//! | [`sqlite`] | `sqlite.ts` (read-only opens, WAL/immutable rules) |
//! | [`sqlite_identity`] | `sqlite-identity.ts` |
//! | [`files`] | `files.ts` |
//! | [`usage_buckets`] | `usage-buckets.ts` |
//! | [`attribution`] | `attribution.ts` |
//! | [`identity_mappings`] | `identity-mappings.ts` |
//! | [`pricing`] | `pricing.ts` |
//! | [`providers`] | `providers/{index,registry,collector,amp,claude,cline,crush,gemini,goose,pi,zcode,jsonl-agents,zed,opencode,commandcode,hermes,codex,grok}.ts` |

pub mod attribution;
pub mod files;
pub mod identity_mappings;
pub mod pricing;
pub mod providers;
pub mod scan;
pub mod sqlite;
pub mod sqlite_identity;
pub mod usage_buckets;
