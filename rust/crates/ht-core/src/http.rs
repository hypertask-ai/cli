use std::time::Duration;

use serde_json::Value;
use ureq::typestate::WithBody;
use ureq::{Agent, Body, RequestBuilder};

use crate::{CliError, SecretToken};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The HTTP methods the `/api/mcp/*` routes use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }
}

/// One request to the Hypertask API. `request` is the transport; the other methods decode its reply.
pub trait Api {
    /// Sends one request and returns the status and body, whatever the status.
    fn request(&self, method: Method, path: &str, body: Option<&Value>) -> Result<(u16, String), CliError>;

    /// Sends one request and returns its JSON object, or the typed error for a failed status or `"success": false`.
    fn call(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Value, CliError> {
        let (status, text) = self.request(method, path, body)?;
        decode(status, &text)
    }

    fn get(&self, path: &str) -> Result<Value, CliError> {
        self.call(Method::Get, path, None)
    }

    /// A POST with no body sends an empty payload and no `Content-Type`, like the Zig CLI.
    fn post(&self, path: &str, body: Option<&Value>) -> Result<Value, CliError> {
        self.call(Method::Post, path, body)
    }

    fn put(&self, path: &str, body: &Value) -> Result<Value, CliError> {
        self.call(Method::Put, path, Some(body))
    }

    fn patch(&self, path: &str, body: &Value) -> Result<Value, CliError> {
        self.call(Method::Patch, path, Some(body))
    }

    fn delete(&self, path: &str) -> Result<Value, CliError> {
        self.call(Method::Delete, path, None)
    }
}

/// Turns a reply into its JSON value. An empty 2xx body is a success with nothing to print, as in the Zig CLI.
pub fn decode(status: u16, body: &str) -> Result<Value, CliError> {
    let value: Value = serde_json::from_str(body).unwrap_or_default();
    let detail = ["error", "message"].iter().find_map(|key| value.get(key).and_then(Value::as_str));
    let detail: String = detail.unwrap_or(if value.is_null() { body } else { "" }).trim().chars().take(400).collect();
    if !(200..300).contains(&status) {
        return Err(CliError::from_status(status, &detail));
    }
    if body.trim().is_empty() {
        return Ok(Value::Null);
    }
    if value["success"] == false || !value.is_object() {
        return Err(CliError::Server(format!("the server could not complete the command ({detail})")));
    }
    Ok(value)
}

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
        self.request(Method::Get, path, None)
    }

    fn headers<B>(&self, builder: RequestBuilder<B>) -> RequestBuilder<B> {
        builder
            .header("Authorization", format!("Bearer {}", self.token.expose()))
            .header("X-CLI-Version", VERSION)
            .header("User-Agent", format!("hypertask/{VERSION}"))
    }

    fn send_body(
        &self,
        builder: RequestBuilder<WithBody>,
        body: Option<&Value>,
    ) -> Result<ureq::http::Response<Body>, ureq::Error> {
        let builder = self.headers(builder);
        match body {
            Some(body) => builder.header("Content-Type", "application/json").send(body.to_string()),
            None => builder.send_empty(),
        }
    }
}

impl Api for ApiClient {
    fn request(&self, method: Method, path: &str, body: Option<&Value>) -> Result<(u16, String), CliError> {
        let network = |err: ureq::Error| CliError::Network(format!("could not reach {}: {err}", self.api_url));
        let url = format!("{}{path}", self.api_url);
        let url = url.as_str();
        let sent = match method {
            Method::Get => self.headers(self.agent.get(url)).call(),
            Method::Delete => self.headers(self.agent.delete(url)).call(),
            Method::Post => self.send_body(self.agent.post(url), body),
            Method::Put => self.send_body(self.agent.put(url), body),
            Method::Patch => self.send_body(self.agent.patch(url), body),
        };
        let mut response = sent.map_err(network)?;
        let text = response.body_mut().read_to_string().map_err(network)?;
        Ok((response.status().as_u16(), text))
    }
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn decode_maps_status_success_and_empty_bodies() {
        assert_eq!(decode(200, r#"{"success":true,"id":1}"#).unwrap()["id"], 1);
        assert!(decode(204, "").unwrap().is_null());
        assert_eq!(decode(404, r#"{"error":"gone"}"#).unwrap_err().exit_code(), 4);
        assert_eq!(decode(200, r#"{"success":false,"error":"no"}"#).unwrap_err().exit_code(), 7);
        assert_eq!(decode(200, "[1]").unwrap_err().exit_code(), 7);
        assert!(decode(500, "plain failure").unwrap_err().render(false).contains("plain failure"));
    }
}
