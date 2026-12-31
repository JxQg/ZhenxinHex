pub mod auth;
pub mod capture;
pub mod config;
pub mod db;
pub mod diagnostics;
pub mod error;
mod insights;
#[cfg(test)]
mod legacy_balance;
pub mod legacy_eligibility;
pub mod legacy_v1;
pub mod lobby;
pub mod publication;
pub mod rating_jobs;
pub mod recalculation;
mod rooms;
pub mod routes;
pub mod scoring;
pub mod seasons;
pub mod service;
mod stats;

pub use config::Config;
pub use routes::router;

/// Axum 的提取器拒绝事件包含原始参数。独立于 RUST_LOG，避免 TRACE 重新开启这些事件。
pub fn safe_log_metadata(metadata: &tracing::Metadata<'_>) -> bool {
    metadata.target() != "axum::rejection"
}
