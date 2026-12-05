//! `tokenwhor-harnesses` — read-only scan infrastructure and collectors for 18
//! AI coding harnesses.
//!
//! - [`scan`]: subprocess-isolated scanning (4-way concurrency, bounded deadline)
//! - [`sqlite`] / [`sqlite_identity`]: read-only SQLite access and identity resolution
//! - [`files`], [`usage_buckets`], [`attribution`], [`identity_mappings`], [`pricing`]
//! - [`providers`]: collector registry and harness readers

pub mod attribution;
pub mod files;
pub mod identity_mappings;
pub mod pricing;
pub mod providers;
pub mod scan;
pub mod sqlite;
pub mod sqlite_identity;
pub mod usage_buckets;
