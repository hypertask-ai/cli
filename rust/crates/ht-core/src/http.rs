use std::time::Duration;

use serde_json::Value;
use ureq::Agent;

use crate::{CliError, SecretToken};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A blocking client for the `/api/mcp/*` routes, sending the Zig CLI's headers.
pub struct ApiClient {
    agent: Agent,
    api_url: String,
    token: SecretToken,
}

impl ApiClient {
    #[must_use]
    pub fn new(api_url: &str, token: SecretToken) -> Self {
        let config = Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false);
        Self { agent: config.build().new_agent(), api_url: api_url.to_owned(), token }
    }

    /// Sends a GET for `path` and returns the status and body, whatever the status.
    pub fn send(&self, path: &str) -> Result<(u16, String), CliError> {
        let network = |err: ureq::Error| CliError::Network(format!("could not reach {}: {err}", self.api_url));
        let mut response = self
            .agent
            .get(format!("{}{path}", self.api_url))
            .header("Authorization", format!("Bearer {}", self.token.expose()))
            .header("X-CLI-Version", VERSION)
            .header("User-Agent", format!("hypertask/{VERSION}"))
            .call()
            .map_err(network)?;
        let body = response.body_mut().read_to_string().map_err(network)?;
        Ok((response.status().as_u16(), body))
    }

    /// Sends a GET for `path` and returns its JSON object, or the typed error for a failed status or `"success": false`.
    pub fn get(&self, path: &str) -> Result<Value, CliError> {
        let (status, body) = self.send(path)?;
        let value: Value = serde_json::from_str(&body).unwrap_or_default();
        let detail = ["error", "message"].iter().find_map(|key| value.get(key).and_then(Value::as_str));
        let detail: String =
            detail.unwrap_or(if value.is_null() { body.as_str() } else { "" }).trim().chars().take(400).collect();
        if !(200..300).contains(&status) {
            return Err(CliError::from_status(status, &detail));
        }
        if value["success"] == false || !value.is_object() {
            return Err(CliError::Server(format!("the server could not complete the command ({detail})")));
        }
        Ok(value)
    }
}
