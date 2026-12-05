//! `tokenwhor-core` — pure domain layer: types, normalization, aggregation,
//! formatting, history merging, quota helpers, summaries, the harness registry,
//! and test builders.
//!
//! This crate is pure by contract (no filesystem, database, or network access)
//! and depends on no other workspace crate, enforced by the Cargo dependency
//! graph.
//!
//! The invariants that are law, not suggestions: disjoint token buckets
//! summing to the vendor total, grand-total conservation, cost floors and
//! their `costSource`, and day-attribution fallbacks.

pub mod aggregate;
pub mod format;
pub mod harnesses;
pub mod history_merge;
pub mod normalize;
pub mod quota;
pub mod summary;
pub mod testing;
pub mod types;
