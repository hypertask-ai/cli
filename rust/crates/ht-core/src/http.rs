use std::io::ErrorKind;
use std::time::Duration;

use serde_json::Value;
use ureq::http::Response;
use ureq::typestate::WithBody;
use ureq::{Agent, Body, RequestBuilder};

use crate::error::UNUSABLE;
use crate::{CliError, SecretToken};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const IDENTITY: (&str, &str) = ("Accept-Encoding", "identity");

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
        return Err(CliError::from_status(status, &detail).with_stdout(body));
    }
    if body.trim().is_empty() {
        return Ok(Value::Null);
    }
    if value["success"] == false {
        let failed = format!("the server could not complete the command (HTTP {status}: {detail})");
        return Err(CliError::Server(failed).with_stdout(body));
    }
    if !value.is_object() {
        return Err(CliError::Server(UNUSABLE.into()));
    }
    Ok(value)
}

fn unreachable_host(url: &str, err: &ureq::Error) -> CliError {
    let reset = matches!(err, ureq::Error::Io(source) if source.kind() == ErrorKind::ConnectionReset);
    let cause = if reset { " (HttpTransferFailed)" } else { "" };
    CliError::Network(format!("could not reach {url}{cause}: {err}"))
}

fn read_text(response: &mut Response<Body>) -> Result<String, CliError> {
    response.body_mut().read_to_string().map_err(|err| {
        let cause = match &err {
            ureq::Error::Io(source) if source.kind() == ErrorKind::UnexpectedEof => "HttpRequestTruncated",
            _ => "HttpTransferFailed",
        };
        CliError::Network(format!("command failed ({cause}): {err}"))
    })
}

pub fn send_once(
    url: &str,
    headers: &[(&str, &str)],
    post: Option<&str>,
    timeout: Duration,
) -> Result<(u16, String), CliError> {
    let network = |err: ureq::Error| unreachable_host(url, &err);
    if timeout.is_zero() {
        return Err(CliError::Network(format!("could not reach {url}: timed out")));
    }
    let config = Agent::config_builder().timeout_global(Some(timeout)).http_status_as_error(false);
    let agent = config.build().new_agent();
    let headers = [headers, &[IDENTITY]].concat();
    let headers = headers.as_slice();
    let sent = match post {
        Some(body) => with_headers(agent.post(url), headers).send(body),
        None => with_headers(agent.get(url), headers).call(),
    };
    let mut response = sent.map_err(network)?;
    let text = read_text(&mut response)?;
    Ok((response.status().as_u16(), text))
}

fn with_headers<B>(builder: RequestBuilder<B>, headers: &[(&str, &str)]) -> RequestBuilder<B> {
    headers.iter().fold(builder, |builder, &(name, value)| builder.header(name, value))
}

pub fn deliver(url: &str, headers: &[(&str, &str)], body: &str) -> Result<u16, String> {
    let config = Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .max_redirects(0);
    let request = with_headers(config.build().new_agent().post(url), headers);
    let response = request.send(body).map_err(|err| err.to_string())?;
    Ok(response.status().as_u16())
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
            .header(IDENTITY.0, IDENTITY.1)
            .header("X-CLI-Version", VERSION)
            .header("User-Agent", format!("hypertask/{VERSION}"))
    }

    fn send_body(
        &self,
        builder: RequestBuilder<WithBody>,
        body: Option<&Value>,
    ) -> Result<Response<Body>, ureq::Error> {
        let builder = self.headers(builder);
        match body {
            Some(body) => builder.header("Content-Type", "application/json").send(body.to_string()),
            None => builder.send_empty(),
        }
    }
}

impl Api for ApiClient {
    fn request(&self, method: Method, path: &str, body: Option<&Value>) -> Result<(u16, String), CliError> {
        let network = |err: ureq::Error| unreachable_host(&self.api_url, &err);
        let url = format!("{}{path}", self.api_url);
        let url = url.as_str();
        let sent = match method {
            Method::Get => self.headers(self.agent.get(url)).call(),
            Method::Delete if body.is_some() => self.send_body(self.agent.delete(url).force_send_body(), body),
            Method::Delete => self.headers(self.agent.delete(url)).call(),
            Method::Post => self.send_body(self.agent.post(url), body),
            Method::Put => self.send_body(self.agent.put(url), body),
            Method::Patch => self.send_body(self.agent.patch(url), body),
        };
        let mut response = sent.map_err(network)?;
        let text = read_text(&mut response)?;
        Ok((response.status().as_u16(), text))
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use serde_json::{Value, json};

    use super::{Api, ApiClient, Method, decode, deliver};
    use crate::Config;

    #[test]
    fn decode_maps_status_success_and_empty_bodies() {
        assert_eq!(decode(200, r#"{"success":true,"id":1}"#).unwrap()["id"], 1);
        assert!(decode(204, "").unwrap().is_null());
        assert_eq!(decode(404, r#"{"error":"gone"}"#).unwrap_err().exit_code(), 4);
        assert_eq!(decode(200, r#"{"success":false,"error":"no"}"#).unwrap_err().exit_code(), 7);
        assert_eq!(decode(200, "[1]").unwrap_err().exit_code(), 7);
        let refused = decode(200, r#"{"success":false,"error":"no"}"#).unwrap_err();
        assert_eq!((refused.stdout(), refused.process_code()), (Some(r#"{"success":false,"error":"no"}"#), 4));
        let cut = decode(200, r#"{"tasks":["#).unwrap_err();
        assert_eq!((cut.stdout(), cut.message()), (None, crate::error::UNUSABLE));
        assert!(decode(500, "plain failure").unwrap_err().render(false).contains("plain failure"));
    }

    fn serve_once(listener: &TcpListener) -> String {
        let (mut stream, _) = listener.accept().unwrap();
        let mut seen = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            let read = stream.read(&mut chunk).unwrap();
            seen.extend_from_slice(&chunk[..read]);
            let text = String::from_utf8_lossy(&seen).into_owned();
            let complete = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                let length = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().to_owned())
                    })
                    .map_or(0, |value| value.parse::<usize>().unwrap());
                body.len() >= length
            });
            if complete || read == 0 {
                break;
            }
        }
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
        String::from_utf8(seen).unwrap()
    }

    #[test]
    fn a_short_body_is_a_clean_network_failure() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = [0_u8; 4096];
            let read = stream.read(&mut head).unwrap();
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\n{\"tasks\"").unwrap();
            String::from_utf8_lossy(&head[..read]).to_ascii_lowercase()
        });
        let config = Config::resolve(&Value::Null, &|_| None, Some("e30.e30.sig".into()), Some(url));
        let client = ApiClient::new(&config.api_url, config.token.unwrap());
        let error = client.get("/mcp/tasks").unwrap_err();
        assert!(server.join().unwrap().contains("accept-encoding: identity"));
        assert!(error.report().contains("HttpRequestTruncated"), "{error:?}");
        assert_eq!((error.process_code(), error.stdout()), (1, None));
    }

    #[test]
    fn deliver_posts_without_the_bearer_token() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/hook", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || serve_once(&listener));
        let headers = [("Content-Type", "application/json"), ("X-Hypertask-Event", "run.created")];
        assert_eq!(deliver(&url, &headers, r#"{"a":1}"#), Ok(200));
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /hook HTTP/1.1"), "{request}");
        assert!(request.to_ascii_lowercase().contains("x-hypertask-event: run.created"), "{request}");
        assert!(!request.to_ascii_lowercase().contains("authorization"), "{request}");
        assert!(request.ends_with(r#"{"a":1}"#), "{request}");
        assert!(deliver("http://127.0.0.1:1/", &headers, "{}").is_err());
    }

    #[test]
    fn delete_sends_its_json_body() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || serve_once(&listener));
        let config = Config::resolve(&Value::Null, &|_| None, Some("e30.e30.sig".into()), Some(url));
        let client = ApiClient::new(&config.api_url, config.token.unwrap());
        let body = json!({"source_task_id": 1, "target_task_id": 2});
        assert_eq!(client.call(Method::Delete, "/mcp/tasks/relations", Some(&body)).unwrap(), json!({}));
        let request = server.join().unwrap();
        assert!(request.starts_with("DELETE /mcp/tasks/relations HTTP/1.1"), "{request}");
        assert!(request.ends_with(r#"{"source_task_id":1,"target_task_id":2}"#), "{request}");
    }
}
