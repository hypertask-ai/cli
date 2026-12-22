//! Shared core of the native Hypertask CLI: ids, errors, config, query paths and the API client.
pub mod config;
pub mod error;
pub mod http;
pub mod ids;
pub mod query;

pub use config::{Config, SecretToken};
pub use error::CliError;
pub use http::{Api, ApiClient, Method};
pub use query::Query;
