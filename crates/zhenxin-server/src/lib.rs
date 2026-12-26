pub mod auth;
pub mod capture;
pub mod config;
pub mod db;
pub mod diagnostics;
pub mod error;
#[cfg(test)]
mod legacy_balance;
pub mod legacy_eligibility;
pub mod legacy_v1;
pub mod lobby;
pub mod publication;
pub mod rating_jobs;
pub mod routes;
pub mod scoring;
pub mod service;
mod stats;

pub use config::Config;
pub use routes::router;
