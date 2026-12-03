//! Shared application logic for local usage viewers.
//!
//! A client can keep a [`StatsService`] to query multiple ranges from one scan.
//! Call [`StatsService::refresh`] on a worker to read new observations.
//! Each executable using the scanner must dispatch `--collect <id>` to
//! [`run_collector`] before initializing its user interface.

pub mod dashboard;
pub mod device_usage;
pub mod load;
mod snapshot;
pub mod stats;
pub mod sync;

pub use snapshot::{
    StatsOptions, StatsService, StatsSnapshot, sessions_for_range, snapshot_from_harnesses,
};
pub use tokenwhor_harnesses::pricing::matched_price;
pub use tokenwhor_harnesses::providers::collector::run as run_collector;

pub mod import;
pub mod onboarding;
