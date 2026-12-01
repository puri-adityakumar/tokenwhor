//! tokenwhor-core — pure domain layer, ported 1:1 from the TS repo's
//! `packages/core/src`: types, normalize, aggregate, format, history-merge,
//! quota, summary, the harness registry, and the test builders.
//!
//! This crate is pure by contract — no fs, no db, no network — and depends on
//! no other tokenwhor crate. The layering rules the TS repo enforced with
//! `tests/boundaries.test.ts` are enforced here by the Cargo dependency graph.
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
