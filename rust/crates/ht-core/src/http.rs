use std::io::ErrorKind;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

/// Lets a command module derive its own request types with `#[serde(crate = "ht_core::http::serde")]`.
pub use serde;
use serde_json::Value;
use ureq::config::Config;
use ureq::http::{Response, Uri};
use ureq::typestate::WithBody;
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{Connector, DefaultConnector};
use ureq::{Agent, Body, RequestBuilder};

use crate::encoding::decompress;
use crate::error::{NetworkCause, UNUSABLE};
use crate::retry::Retries;
use crate::wire::Wire;
use crate::{CliError, SecretToken, guard};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const IDENTITY: (&str, &str) = ("Accept-Encoding", "identity");
const MAX_REDIRECTS: u8 = 3;

static LAST_STATUS: AtomicU16 = AtomicU16::new(0);
static LATEST_VERSION: OnceLock<String> = OnceLock::new();

/// The HTTP status of the last API reply, or `None` when the last request got no reply.
#[must_use]
pub fn last_status() -> Option<u16> {
    Some(LAST_STATUS.load(Ordering::Relaxed)).filter(|status| *status != 0)
}

#[must_use]
pub fn latest_version() -> Option<&'static str> {
    LATEST_VERSION.get().map(String::as_str)
}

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

    /// Posts one create that `key` makes safe to repeat, and returns the status and body, whatever the status.
    fn create(&self, path: &str, body: &Value, key: &str) -> Result<(u16, String), CliError>;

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

fn agent(config: Config, wire: &Wire) -> Agent {
    Agent::with_parts(config, DefaultConnector::default().chain(wire.clone()), DefaultResolver::default())
}

/// Names a transport failure as the Zig CLI did.
fn cause(err: &ureq::Error, wire: &Wire) -> NetworkCause {
    match err {
        _ if wire.was_reset() => NetworkCause::ConnectionReset,
        ureq::Error::Io(source) => match source.kind() {
            ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted => NetworkCause::ConnectionReset,
            ErrorKind::BrokenPipe => NetworkCause::BrokenPipe,
            ErrorKind::ConnectionRefused => NetworkCause::ConnectionRefused,
            ErrorKind::TimedOut => NetworkCause::TimedOut,
            ErrorKind::UnexpectedEof if wire.is_partial() => NetworkCause::Truncated,
            ErrorKind::UnexpectedEof => NetworkCause::Closed,
            _ => NetworkCause::Other,
        },
        ureq::Error::Timeout(_) => NetworkCause::TimedOut,
        ureq::Error::HostNotFound => NetworkCause::UnknownHost,
        ureq::Error::Rustls(_) | ureq::Error::Tls(_) => NetworkCause::Tls,
        _ => NetworkCause::Other,
    }
}

fn unreachable_host(url: &str, err: &ureq::Error, wire: &Wire) -> CliError {
    let cause = cause(err, wire);
    CliError::Transport(cause, format!("could not reach {url} ({}): {err}", cause.name()))
}

/// A body that could not be read, and whether the connection dropped before its end.
struct BadBody {
    error: CliError,
    dropped: bool,
}

fn read_text(response: &mut Response<Body>, wire: &Wire) -> Result<String, BadBody> {
    let failed = |cause: NetworkCause, detail: &str, dropped: bool| BadBody {
        error: CliError::Transport(cause, format!("command failed ({}): {detail}", cause.name())),
        dropped,
    };
    let encoding = header(response, "content-encoding").unwrap_or_default();
    let raw = response.body_mut().read_to_vec().map_err(|err| {
        let ended = matches!(&err, ureq::Error::Io(source) if source.kind() == ErrorKind::UnexpectedEof);
        let cause = if ended && !wire.was_reset() { NetworkCause::Truncated } else { cause(&err, wire) };
        failed(cause, &err.to_string(), ended || wire.was_reset())
    })?;
    let plain = decompress(&encoding, raw)
        .ok_or_else(|| failed(NetworkCause::Other, &format!("unreadable {encoding} body"), false))?;
    String::from_utf8(plain).map_err(|err| failed(NetworkCause::Other, &err.to_string(), false))
}

fn header(response: &Response<Body>, name: &str) -> Option<String> {
    response.headers().get(name)?.to_str().ok().map(str::to_owned)
}

pub fn send_once(
    url: &str,
    headers: &[(&str, &str)],
    post: Option<&str>,
    timeout: Duration,
) -> Result<(u16, String), CliError> {
    if timeout.is_zero() {
        return Err(CliError::Network(format!("could not reach {url}: timed out")));
    }
    let wire = Wire::default();
    let config = Agent::config_builder().timeout_global(Some(timeout)).http_status_as_error(false);
    let agent = agent(config.build(), &wire);
    let headers = [headers, &[IDENTITY]].concat();
    let headers = headers.as_slice();
    let sent = if let Some(body) = post {
        guard::check_url(Method::Post, url);
        with_headers(agent.post(url), headers).send(body)
    } else {
        with_headers(agent.get(url), headers).call()
    };
    let mut response = sent.map_err(|err| unreachable_host(url, &err, &wire))?;
    let text = read_text(&mut response, &wire).map_err(|bad| bad.error)?;
    Ok((response.status().as_u16(), text))
}

/// Downloads one public file of at most `limit` bytes over HTTPS. It sends no login.
pub fn download(url: &str, limit: u64, timeout: Duration) -> Result<Vec<u8>, CliError> {
    let wire = Wire::default();
    let config = Agent::config_builder().timeout_global(Some(timeout)).https_only(true);
    let client = format!("hypertask/{VERSION}");
    let request = with_headers(agent(config.build(), &wire).get(url), &[("User-Agent", client.as_str()), IDENTITY]);
    let mut response = request.call().map_err(|err| unreachable_host(url, &err, &wire))?;
    let body = response.body_mut().with_config().limit(limit).read_to_vec();
    body.map_err(|err| unreachable_host(url, &err, &wire))
}

fn with_headers<B>(builder: RequestBuilder<B>, headers: &[(&str, &str)]) -> RequestBuilder<B> {
    headers.iter().fold(builder, |builder, &(name, value)| builder.header(name, value))
}

pub fn deliver(url: &str, headers: &[(&str, &str)], body: &str) -> Result<u16, String> {
    deliver_within(url, headers, body, Duration::from_secs(60))
}

/// Posts `body` once, without following a redirect.
pub fn deliver_within(url: &str, headers: &[(&str, &str)], body: &str, timeout: Duration) -> Result<u16, String> {
    guard::check_url(Method::Post, url);
    let config = Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .max_redirects(0);
    let request = with_headers(config.build().new_agent().post(url), headers);
    let response = request.send(body).map_err(|err| err.to_string())?;
    Ok(response.status().as_u16())
}

/// A blocking client for the `/api/mcp/*` routes, sending the Zig CLI's headers.
pub struct ApiClient {
    agent: Agent,
    wire: Wire,
    api_url: String,
    token: SecretToken,
}

struct Reply {
    status: u16,
    text: String,
    retry_after: Option<String>,
    location: Option<String>,
}

impl ApiClient {
    #[must_use]
    pub fn new(api_url: &str, token: SecretToken) -> Self {
        let config = Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .max_redirects(0);
        let wire = Wire::default();
        Self { agent: agent(config.build(), &wire), wire, api_url: api_url.to_owned(), token }
    }

    /// Sends a GET for `path` and returns the status and body, whatever the status.
    pub fn send(&self, path: &str) -> Result<(u16, String), CliError> {
        self.request(Method::Get, path, None)
    }

    fn headers<B>(&self, builder: RequestBuilder<B>, trusted: bool) -> RequestBuilder<B> {
        let builder = builder
            .header(IDENTITY.0, IDENTITY.1)
            .header("X-CLI-Version", VERSION)
            .header("User-Agent", format!("hypertask/{VERSION}"));
        if trusted { builder.header("Authorization", format!("Bearer {}", self.token.expose())) } else { builder }
    }

    fn send_body(
        &self,
        builder: RequestBuilder<WithBody>,
        body: Option<&Value>,
        trusted: bool,
    ) -> Result<Response<Body>, ureq::Error> {
        let builder = self.headers(builder, trusted);
        match body {
            Some(body) => builder.header("Content-Type", "application/json").send(body.to_string()),
            None => builder.send_empty(),
        }
    }

    /// Sends one request once. The bearer token goes only to the `trusted` origin the user configured.
    fn attempt(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
        key: Option<&str>,
        trusted: bool,
    ) -> Result<Reply, BadBody> {
        self.wire.clear();
        LAST_STATUS.store(0, Ordering::Relaxed);
        let key = key.map(|key| ("Idempotency-Key", key));
        let sent = match method {
            Method::Get => self.headers(self.agent.get(url), trusted).call(),
            Method::Delete if body.is_some() => self.send_body(self.agent.delete(url).force_send_body(), body, trusted),
            Method::Delete => self.headers(self.agent.delete(url), trusted).call(),
            Method::Post => self.send_body(with_headers(self.agent.post(url), key.as_slice()), body, trusted),
            Method::Put => self.send_body(self.agent.put(url), body, trusted),
            Method::Patch => self.send_body(self.agent.patch(url), body, trusted),
        };
        let mut response = sent.map_err(|err| {
            let dropped = cause(&err, &self.wire).is_drop() && !self.wire.is_answered();
            BadBody { error: unreachable_host(&self.api_url, &err, &self.wire), dropped }
        })?;
        let status = response.status().as_u16();
        LAST_STATUS.store(status, Ordering::Relaxed);
        if let Some(latest) = header(&response, "x-cli-latest-version") {
            LATEST_VERSION.set(latest).ok();
        }
        let (retry_after, location) = (header(&response, "retry-after"), header(&response, "location"));
        let text = read_text(&mut response, &self.wire)?;
        Ok(Reply { status, text, retry_after, location })
    }

    /// Sends one request until it is answered or its repeats run out. Every repeat of a create carries the same `key`.
    fn exchange(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        key: Option<&str>,
    ) -> Result<(u16, String), CliError> {
        let start = format!("{}{path}", self.api_url);
        guard::check(method, path);
        guard::check_url(method, &start);
        let mut retries = if key.is_some() { Retries::keyed() } else { Retries::new(method, body.is_some()) };
        let follows = body.is_none() && matches!(method, Method::Get | Method::Delete);
        let mut redirects = follows.then_some(MAX_REDIRECTS);
        let mut url = start.clone();
        loop {
            let reply = match self.attempt(method, &url, body, key, is_same_origin(&start, &url)) {
                Ok(reply) => reply,
                Err(bad) if bad.dropped && retries.after_drop() => continue,
                Err(bad) => return Err(bad.error),
            };
            if let Some(wait) = retries.after_status(reply.status, reply.retry_after.as_deref()) {
                if reply.status == 429 {
                    let seconds = wait.as_secs();
                    eprintln!(
                        "hypertask: the server is rate limiting this request; waiting {seconds}s before retrying"
                    );
                }
                std::thread::sleep(wait);
                continue;
            }
            let Some(left) = redirects.filter(|_| matches!(reply.status, 301 | 302 | 303 | 307 | 308)) else {
                return Ok((reply.status, reply.text));
            };
            let refused = |why: NetworkCause| CliError::Transport(why, format!("command failed ({})", why.name()));
            redirects = Some(left.checked_sub(1).ok_or_else(|| refused(NetworkCause::TooManyRedirects))?);
            let location = reply.location.ok_or_else(|| refused(NetworkCause::RedirectWithoutLocation))?;
            url = redirect_target(&url, &location)?;
            retries.forbid_drops();
        }
    }
}

fn origin(url: &Uri) -> Option<(String, String, u16)> {
    let scheme = url.scheme_str()?.to_ascii_lowercase();
    let port = url.port_u16().unwrap_or(if scheme == "https" { 443 } else { 80 });
    Some((scheme, url.host()?.to_ascii_lowercase(), port))
}

fn is_same_origin(left: &str, right: &str) -> bool {
    let origin_of = |url: &str| url.parse::<Uri>().ok().as_ref().and_then(origin);
    left == right || origin_of(left).is_some_and(|found| origin_of(right) == Some(found))
}

/// The absolute URL a `Location` header names, seen from `url`. HTTPS never downgrades to HTTP.
fn redirect_target(url: &str, location: &str) -> Result<String, CliError> {
    let refused = |cause: NetworkCause| {
        CliError::Transport(cause, format!("command failed ({}): cannot follow {location}", cause.name()))
    };
    let (scheme, rest) = url.split_once("://").ok_or_else(|| refused(NetworkCause::InvalidRedirect))?;
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let absolute = location.split(['/', '?', '#']).next().is_some_and(|head| head.ends_with(':'));
    let target = if absolute {
        location.to_owned()
    } else if location.starts_with("//") {
        format!("{scheme}:{location}")
    } else if location.starts_with('/') {
        format!("{scheme}://{host}{location}")
    } else {
        let folder = path.rsplit_once('/').map_or_else(String::new, |(folder, _)| format!("{folder}/"));
        format!("{scheme}://{host}/{folder}{location}")
    };
    let parsed: Uri = target.parse().map_err(|_| refused(NetworkCause::InvalidRedirect))?;
    match parsed.scheme_str() {
        Some("http") if scheme.eq_ignore_ascii_case("https") => Err(refused(NetworkCause::RedirectDowngrade)),
        Some("http" | "https") => Ok(target),
        _ => Err(refused(NetworkCause::InvalidRedirect)),
    }
}

impl Api for ApiClient {
    fn request(&self, method: Method, path: &str, body: Option<&Value>) -> Result<(u16, String), CliError> {
        self.exchange(method, path, body, None)
    }

    fn create(&self, path: &str, body: &Value, key: &str) -> Result<(u16, String), CliError> {
        self.exchange(Method::Post, path, Some(body), Some(key))
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};

    use serde_json::{Value, json};

    use super::{Api, ApiClient, Method, decode, deliver, is_same_origin, redirect_target};
    use crate::Config;

    #[test]
    fn decode_maps_status_success_and_empty_bodies() {
        assert_eq!(decode(200, r#"{"success":true,"id":1}"#).unwrap()["id"], 1);
        assert!(decode(204, "").unwrap().is_null());
        assert_eq!(decode(404, r#"{"error":"gone"}"#).unwrap_err().exit_code(), 4);
        assert_eq!(decode(200, r#"{"success":false,"error":"no"}"#).unwrap_err().exit_code(), 7);
        assert_eq!(decode(200, "[1]").unwrap_err().exit_code(), 7);
        let refused = decode(200, r#"{"success":false,"error":"no"}"#).unwrap_err();
        assert_eq!((refused.stdout(), refused.exit_code()), (Some(r#"{"success":false,"error":"no"}"#), 7));
        let cut = decode(200, r#"{"tasks":["#).unwrap_err();
        assert_eq!((cut.stdout(), cut.message()), (None, crate::error::UNUSABLE));
        assert!(decode(500, "plain failure").unwrap_err().message().contains("plain failure"));
    }

    fn read_request(stream: &mut TcpStream) -> String {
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
        String::from_utf8(seen).unwrap()
    }

    fn serve_reply(listener: &TcpListener, head: &str) -> String {
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_request(&mut stream);
        let reply = format!("HTTP/1.1 {head}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}");
        stream.write_all(reply.as_bytes()).unwrap();
        request
    }

    fn serve_once(listener: &TcpListener) -> String {
        serve_reply(listener, "200 OK")
    }

    #[test]
    fn a_rate_limited_write_without_a_key_is_repeated_and_a_failed_one_is_not() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let heads = ["429 Too Many Requests\r\nRetry-After: 0", "200 OK", "500 Internal Server Error"];
            heads.map(|head| serve_reply(&listener, head))
        });
        let config = Config::resolve(&Value::Null, &|_| None, Some("e30.e30.sig".into()), Some(url));
        let client = ApiClient::new(&config.api_url, config.token.unwrap());
        let body = json!({"title": "T"});
        assert_eq!(client.patch("/mcp/tasks/1", &body).unwrap(), json!({}));
        assert_eq!(client.patch("/mcp/tasks/1", &body).unwrap_err().exit_code(), 7);
        for request in server.join().unwrap() {
            assert!(request.starts_with("PATCH /mcp/tasks/1 HTTP/1.1"), "{request}");
            assert!(!request.to_ascii_lowercase().contains("idempotency-key"), "{request}");
            assert!(request.ends_with(r#"{"title":"T"}"#), "{request}");
        }
    }

    #[test]
    fn a_dropped_create_is_repeated_with_the_same_key_and_a_plain_post_is_not() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let dropped = [(), ()].map(|()| read_request(&mut listener.accept().unwrap().0));
            (dropped, serve_once(&listener))
        });
        let config = Config::resolve(&Value::Null, &|_| None, Some("e30.e30.sig".into()), Some(url));
        let client = ApiClient::new(&config.api_url, config.token.unwrap());
        let body = json!({"title": "T"});
        assert_eq!(client.post("/mcp/tasks/create", Some(&body)).unwrap_err().kind(), "network");
        assert_eq!(client.create("/mcp/tasks/create", &body, "k-1").unwrap(), (200, "{}".to_owned()));
        let ([plain, first], second) = server.join().unwrap();
        assert!(!plain.to_ascii_lowercase().contains("idempotency-key"), "{plain}");
        for request in [first, second] {
            assert!(request.to_ascii_lowercase().contains("\r\nidempotency-key: k-1\r\n"), "{request}");
            assert!(request.ends_with(r#"{"title":"T"}"#), "{request}");
        }
    }

    #[test]
    fn a_short_body_is_a_clean_network_failure() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut heads = String::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut head = [0_u8; 4096];
                let read = stream.read(&mut head).unwrap();
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\n{\"tasks\"").unwrap();
                heads.push_str(&String::from_utf8_lossy(&head[..read]).to_ascii_lowercase());
            }
            heads
        });
        let config = Config::resolve(&Value::Null, &|_| None, Some("e30.e30.sig".into()), Some(url));
        let client = ApiClient::new(&config.api_url, config.token.unwrap());
        let error = client.get("/mcp/tasks").unwrap_err();
        assert_eq!(server.join().unwrap().matches("accept-encoding: identity").count(), 2);
        assert!(error.report().contains("HttpRequestTruncated"), "{error:?}");
        assert_eq!(error.report_name(Some(200)), Some("HttpRequestTruncated"));
        assert_eq!((error.exit_code(), error.stdout()), (8, None));
    }

    #[test]
    fn redirects_resolve_and_the_token_stays_on_its_origin() {
        let base = "https://a.test/api/mcp/tasks?x=1";
        let cases = [
            ("/mcp/final", "https://a.test/mcp/final"),
            ("final?y=2", "https://a.test/api/mcp/final?y=2"),
            ("//b.test/x", "https://b.test/x"),
            ("https://b.test:8443/x", "https://b.test:8443/x"),
        ];
        for (location, want) in cases {
            assert_eq!(redirect_target(base, location).unwrap(), want, "{location}");
        }
        assert!(redirect_target(base, "http://a.test/x").unwrap_err().message().contains("HttpRedirectDowngrade"));
        assert!(redirect_target(base, "ftp://a.test/x").is_err());
        assert!(is_same_origin("https://a.test/x", "https://A.test:443/y"));
        for other in ["https://a.test:444/x", "https://b.test/x", "http://a.test/x"] {
            assert!(!is_same_origin("https://a.test/x", other), "{other}");
        }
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
