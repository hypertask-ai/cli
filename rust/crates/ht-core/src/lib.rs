//! Shared core of the native Hypertask CLI: ids, errors, config, query paths and the API client.
pub mod config;
mod encoding;
pub mod error;
pub mod guard;
pub mod http;
pub mod ids;
pub mod query;
mod retry;
mod wire;

pub use config::{Config, SecretToken};
pub use error::CliError;
pub use http::{Api, ApiClient, Method};
pub use query::Query;
