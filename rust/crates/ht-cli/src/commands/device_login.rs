use std::io::{self, Write};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ht_core::CliError;
use ht_core::config::DEFAULT_API_URL;
use ht_core::http::send_once;
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};

use super::usage;

const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const DEVICE_API: &str = "https://app.hypertask.ai/api";
const DEADLINE: Duration = Duration::from_secs(300);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
const BLANK: [char; 4] = [' ', '\t', '\r', '\n'];

pub type Reply = Result<(u16, String), CliError>;

pub trait Transport {
    fn send(&self, url: &str, post: Option<&Value>, token: Option<&str>, timeout: Duration) -> Reply;
    fn pause(&self, wait: Duration);
    fn show(&self, line: &str);
    fn note(&self, line: &str);
}

pub struct Live;

impl Transport for Live {
    fn send(&self, url: &str, post: Option<&Value>, token: Option<&str>, timeout: Duration) -> Reply {
        let bearer = token.map(|token| format!("Bearer {token}"));
        let mut headers = vec![("Content-Type", "application/json"), ("User-Agent", "hypertask-device-login")];
        if let Some(bearer) = &bearer {
            headers.push(("Authorization", bearer.as_str()));
        }
        let body = post.map(Value::to_string);
        send_once(url, &headers, body.as_deref(), timeout)
    }

    fn pause(&self, wait: Duration) {
        std::thread::sleep(wait);
    }

    fn show(&self, line: &str) {
        let mut out = io::stdout().lock();
        writeln!(out, "{line}").and_then(|()| out.flush()).ok();
    }

    fn note(&self, line: &str) {
        eprintln!("{line}");
    }
}

pub fn saved_not_connected() -> CliError {
    CliError::Server("credential saved; run hypertask project list to finish connecting".into())
}

fn not_signed_in(cause: &str) -> CliError {
    CliError::Auth(cause.to_owned()).with_stderr(format!("hypertask: {cause}\nNext: retry the same command once."))
}

fn expired() -> CliError {
    not_signed_in("sign-in code expired; start again in your browser")
}

fn denied() -> CliError {
    not_signed_in("agent sign-in was declined or is unavailable")
}

fn refused() -> CliError {
    not_signed_in("agent sign-in was rejected; start again")
}

fn unavailable() -> CliError {
    CliError::Server("agent sign-in is unavailable; try again later".into())
}

pub fn secret() -> Result<String, CliError> {
    let mut bytes = [0_u8; 32];
    let failed = |_| CliError::Config("the system random source is unavailable".into());
    SystemRandom::new().fill(&mut bytes).map_err(failed)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

#[must_use]
pub fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(digest(&SHA256, verifier.as_bytes()))
}

#[must_use]
pub fn jwt_payload(token: &str) -> Option<Value> {
    let segments: Vec<&str> = token.split('.').collect();
    let &[_, payload, _] = segments.as_slice() else { return None };
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()
}

fn managed_agent(token: &str) -> bool {
    token.len() <= 16 * 1024
        && jwt_payload(token).is_some_and(|payload| payload["agentId"].as_str().is_some_and(|id| !id.is_empty()))
}

fn valid_code(code: &str) -> bool {
    let symbol = |(index, byte): (usize, u8)| if index == 4 { byte == b'-' } else { ALPHABET.contains(&byte) };
    code.len() == 9 && code.bytes().enumerate().all(symbol)
}

fn printable(text: &str) -> bool {
    text.bytes().all(|byte| (b' '..=b'~').contains(&byte))
}

fn client_name(value: &str) -> Result<&str, CliError> {
    let trimmed = value.trim_matches(BLANK);
    if trimmed.is_empty() || trimmed.len() > 60 || !printable(trimmed) {
        return Err(usage("--name must contain 1 to 60 printable characters."));
    }
    Ok(trimmed)
}

fn default_name() -> String {
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let host = host.trim_matches(BLANK);
    if host.is_empty() || !printable(host) {
        return "hypertask-cli".to_owned();
    }
    host.chars().take(60).collect()
}

fn device_url(api_url: &str, endpoint: &str) -> Result<String, CliError> {
    let (scheme, rest) = api_url.split_once("://").ok_or_else(unavailable)?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let port_at = authority.rfind(':').filter(|_| !authority.ends_with(']')).unwrap_or(authority.len());
    let (host, port) = authority.split_at(port_at);
    if host.is_empty() {
        return Err(unavailable());
    }
    let host = if host.eq_ignore_ascii_case("api.hypertask.ai") { "app.hypertask.ai" } else { host };
    Ok(format!("{scheme}://{host}{port}/api/cli/device/{endpoint}"))
}

fn remaining(started: Instant) -> Option<Duration> {
    DEADLINE.checked_sub(started.elapsed()).filter(|left| !left.is_zero())
}

fn parse(text: &str) -> Result<Value, CliError> {
    serde_json::from_str(text).map_err(|_| unavailable())
}

fn announce(net: &dyn Transport, link: &str, expires: &str, json: bool) -> Result<(), CliError> {
    let (scheme, rest) = link.split_once("://").ok_or_else(unavailable)?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let unsafe_byte = link.bytes().any(|byte| byte <= b' ' || byte == 0x7f);
    if !matches!(scheme, "https" | "http") || host.is_empty() || unsafe_byte {
        return Err(unavailable());
    }
    if json {
        net.show(&json!({"status": "authorization_pending", "approvalUrl": link, "expiresAt": expires}).to_string());
    } else {
        net.show(&format!("Open this link to approve sign-in: {link}"));
    }
    Ok(())
}

fn accept(status: u16, reply: &Value, interval: &mut u64) -> Result<Option<String>, CliError> {
    if status == 200 {
        let token = reply["token"].as_str().filter(|token| !token.is_empty()).ok_or_else(unavailable)?;
        return Ok(Some(token.to_owned()));
    }
    let code = reply["error"].as_str().ok_or_else(unavailable)?;
    match (status, code) {
        (400, "authorization_pending") => Ok(None),
        (429, "slow_down") => {
            *interval = (*interval + 5).min(300);
            Ok(None)
        }
        (403, "access_denied") => Err(denied()),
        (400, "expired_token") => Err(expired()),
        _ => Err(refused()),
    }
}

pub fn browser_login(net: &dyn Transport, api_url: &str, name: Option<&str>, json: bool) -> Result<String, CliError> {
    let claimant = secret()?;
    let verifier = secret()?;
    let fallback = default_name();
    let name = client_name(name.unwrap_or(fallback.as_str()))?;
    let request_url = device_url(api_url, "request")?;
    let poll_url = device_url(api_url, "token")?;
    let started = Instant::now();
    let request = json!({"claimant": claimant, "challenge": challenge(&verifier), "clientName": name});
    let (status, body) = net.send(&request_url, Some(&request), None, REQUEST_TIMEOUT).map_err(|_| unavailable())?;
    if !(200..300).contains(&status) {
        return Err(unavailable());
    }
    let approval = parse(&body)?;
    let id = approval["id"].as_str().filter(|id| !id.is_empty()).ok_or_else(unavailable)?;
    let link = approval["approvalUrl"].as_str().ok_or_else(unavailable)?;
    let expires = approval["expiresAt"].as_str().ok_or_else(unavailable)?;
    let interval = approval.get("interval").filter(|value| !value.is_null()).map_or(Some(5), Value::as_u64);
    let mut interval = interval.ok_or_else(unavailable)?.clamp(1, 300);
    announce(net, link, expires, json)?;
    let poll = json!({"id": id, "claimant": claimant, "verifier": verifier});
    for _ in 0..300 {
        let Some(left) = remaining(started) else { break };
        net.pause(Duration::from_secs(interval).min(left));
        let Some(left) = remaining(started) else { break };
        let Ok((status, body)) = net.send(&poll_url, Some(&poll), None, REQUEST_TIMEOUT.min(left)) else { continue };
        if let Some(token) = accept(status, &parse(&body)?, &mut interval)? {
            return Ok(token);
        }
    }
    Err(expired())
}

fn retry_or_refuse(reply: &Value) -> Result<(), CliError> {
    match reply["error"].as_str() {
        Some("authorization_pending" | "slow_down" | "temporarily_unavailable") => Ok(()),
        Some("expired_token") => Err(expired()),
        Some("access_denied") => Err(denied()),
        Some(_) => Err(refused()),
        None => Err(unavailable()),
    }
}

fn claim(net: &dyn Transport, body: &Value, started: Instant, interval: &mut u64) -> Result<String, CliError> {
    let url = format!("{DEVICE_API}/cli/device/claim");
    for _ in 0..60 {
        let Some(left) = remaining(started) else { break };
        let Ok((status, text)) = net.send(&url, Some(body), None, left.min(REQUEST_TIMEOUT)) else {
            net.pause(Duration::from_secs(*interval));
            continue;
        };
        let reply = parse(&text)?;
        if (200..300).contains(&status) {
            let id = reply["id"].as_str().filter(|id| id.len() == 36).ok_or_else(unavailable)?;
            return Ok(id.to_owned());
        }
        retry_or_refuse(&reply)?;
        *interval = (*interval + 5).min(30);
        net.pause(Duration::from_secs(*interval));
    }
    Err(expired())
}

fn collect(net: &dyn Transport, body: &Value, started: Instant, mut interval: u64) -> Result<String, CliError> {
    let url = format!("{DEVICE_API}/cli/device/token");
    for _ in 0..60 {
        let Some(left) = remaining(started) else { break };
        let Ok((status, text)) = net.send(&url, Some(body), None, left.min(REQUEST_TIMEOUT)) else {
            net.pause(Duration::from_secs(1));
            continue;
        };
        let reply = parse(&text)?;
        if (200..300).contains(&status) {
            let token = reply["token"].as_str().ok_or_else(unavailable)?;
            return if managed_agent(token) { Ok(token.to_owned()) } else { Err(refused()) };
        }
        retry_or_refuse(&reply)?;
        if status == 429 {
            interval = (interval + 5).min(30);
        }
        net.pause(Duration::from_secs(if status == 503 { 1 } else { interval }));
    }
    Err(expired())
}

pub fn code_login(net: &dyn Transport, api_url: &str, code: &str, has_token: bool) -> Result<String, CliError> {
    if !valid_code(code) {
        return Err(usage("Use the five-minute code shown at https://app.hypertask.ai/login/agent"));
    }
    if has_token {
        return Err(usage("Use --code or --token, not both."));
    }
    if api_url != DEFAULT_API_URL && api_url != DEVICE_API {
        return Err(usage("Code login requires the official HTTPS API."));
    }
    let verifier = secret()?;
    let claimant = secret()?;
    let proof = challenge(&verifier);
    let mut request = json!({"code": code, "claimant": claimant, "challenge": proof, "verifier": verifier});
    request["clientName"] = "Hypertask CLI".into();
    let started = Instant::now();
    let mut interval = 5;
    let id = claim(net, &request, started, &mut interval)?;
    net.note("Approve this agent in your browser.");
    let poll = json!({"id": id, "claimant": claimant, "verifier": verifier});
    collect(net, &poll, started, interval)
}

pub fn acknowledge(net: &dyn Transport, api_url: &str, token: &str) -> Result<(), CliError> {
    let url = format!("{api_url}/mcp/hello");
    for _ in 0..3 {
        if let Ok((200..=299, text)) = net.send(&url, None, Some(token), REQUEST_TIMEOUT)
            && let Ok(reply) = serde_json::from_str::<Value>(&text)
            && reply["success"] == true
            && reply["user"]["id"].as_i64().is_some_and(|id| id > 0)
        {
            return Ok(());
        }
        net.pause(Duration::from_secs(1));
    }
    Err(saved_not_connected())
}

#[cfg(test)]
pub mod fake {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::time::Duration;

    use ht_core::CliError;
    use serde_json::Value;

    use super::{Reply, Transport};

    pub type Sent = (String, Option<Value>, Option<String>);

    #[derive(Default)]
    pub struct FakeNet {
        replies: RefCell<VecDeque<(u16, String)>>,
        pub sent: RefCell<Vec<Sent>>,
        pub shown: RefCell<Vec<String>>,
        pub pauses: RefCell<Vec<Duration>>,
    }

    impl FakeNet {
        pub fn new(replies: &[(u16, &str)]) -> Self {
            let replies = replies.iter().map(|&(status, body)| (status, body.to_owned())).collect();
            Self { replies: RefCell::new(replies), ..Self::default() }
        }

        pub fn left(&self) -> usize {
            self.replies.borrow().len()
        }
    }

    impl Transport for FakeNet {
        fn send(&self, url: &str, post: Option<&Value>, token: Option<&str>, _timeout: Duration) -> Reply {
            self.sent.borrow_mut().push((url.to_owned(), post.cloned(), token.map(str::to_owned)));
            let reply = self.replies.borrow_mut().pop_front().filter(|(status, _)| *status != 0);
            reply.ok_or_else(|| CliError::Network("connection reset by peer".into()))
        }

        fn pause(&self, wait: Duration) {
            self.pauses.borrow_mut().push(wait);
        }

        fn show(&self, line: &str) {
            self.shown.borrow_mut().push(line.to_owned());
        }

        fn note(&self, _line: &str) {}
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use serde_json::{Value, json};

    use super::fake::{FakeNet, Sent};
    use super::{
        acknowledge, browser_login, challenge, client_name, code_login, device_url, managed_agent, secret, valid_code,
    };

    const APPROVAL: &str = r#"{"id":"12345678-1234-4234-8234-123456789012","approvalUrl":"https://app.hypertask.ai/login/agent?device=fixture","expiresAt":"2030-01-01T00:05:00.000Z"}"#;
    const CLAIMED: &str = r#"{"id":"12345678-1234-4234-8234-123456789012"}"#;
    const AGENT_TOKEN: &str = "header.eyJhZ2VudElkIjoiYWdlbnQtMSJ9.signature";
    const HUMAN_TOKEN: &str = "header.eyJ1c2VySWQiOjQyfQ.signature";
    const OFFICIAL: &str = "https://api.hypertask.ai/api";

    type Case<'a> = (&'a [(u16, &'a str)], &'a str);

    #[test]
    fn secrets_are_independent_base64url_values_with_s256_proof() {
        let (claimant, verifier) = (secret().unwrap(), secret().unwrap());
        assert_ne!(claimant, verifier);
        for value in [&claimant, &verifier] {
            assert_eq!(value.len(), 43);
            assert_eq!(URL_SAFE_NO_PAD.decode(value).unwrap().len(), 32);
        }
        let proof = challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
        assert_eq!(proof, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn device_urls_follow_the_configured_api() {
        let cases = [
            ("https://api.hypertask.ai/api", "https://app.hypertask.ai"),
            ("https://API.HYPERTASK.AI:443/api/", "https://app.hypertask.ai:443"),
            ("http://api.hypertask.ai/api", "http://app.hypertask.ai"),
            ("https://app.hypertask.ai/api/", "https://app.hypertask.ai"),
            ("http://localhost:3000/api", "http://localhost:3000"),
            ("https://staging.example/", "https://staging.example"),
            ("https://api.hypertask.ai.example/api", "https://api.hypertask.ai.example"),
        ];
        for (api, origin) in cases {
            for endpoint in ["request", "token"] {
                assert_eq!(device_url(api, endpoint).unwrap(), format!("{origin}/api/cli/device/{endpoint}"));
            }
        }
        assert_eq!(device_url("not a url", "token").unwrap_err().exit_code(), 7);
    }

    #[test]
    fn names_codes_and_agent_tokens_are_validated() {
        assert_eq!(client_name(" \tBuild agent\r\n").unwrap(), "Build agent");
        assert_eq!(client_name(&"a".repeat(60)).unwrap().len(), 60);
        for invalid in ["", "  ", "a".repeat(61).as_str(), "agent\nname", "agent\u{1b}name", "agent\u{7f}", "agént"] {
            assert_eq!(client_name(invalid).unwrap_err().exit_code(), 2, "{invalid:?}");
        }
        assert!(valid_code("ABCD-1234"));
        let malformed = ["ABCD1234", "abcd-1234", "ABCI-1234", "ABCD-12U4", "ABCD-12345"];
        assert!(malformed.iter().all(|code| !valid_code(code)));
        assert!(!managed_agent("not-a-token") && !managed_agent(HUMAN_TOKEN));
        assert!(managed_agent(AGENT_TOKEN));
    }

    fn body(sent: &Sent) -> &Value {
        sent.1.as_ref().unwrap()
    }

    #[test]
    fn browser_login_announces_then_polls_pending_and_slowdown_until_approved() {
        let net = FakeNet::new(&[
            (200, APPROVAL),
            (400, r#"{"error":"authorization_pending"}"#),
            (429, r#"{"error":"slow_down"}"#),
            (200, r#"{"token":"issued-token"}"#),
        ]);
        let issued = browser_login(&net, OFFICIAL, Some(" Build agent "), true).unwrap();
        assert_eq!(issued, "issued-token");
        let announced: Value = serde_json::from_str(&net.shown.borrow()[0]).unwrap();
        assert_eq!(announced["status"], "authorization_pending");
        assert_eq!(announced["approvalUrl"], "https://app.hypertask.ai/login/agent?device=fixture");
        let sent = net.sent.borrow();
        assert_eq!(sent[0].0, "https://app.hypertask.ai/api/cli/device/request");
        let requested = body(&sent[0]);
        assert_eq!(requested["clientName"], "Build agent");
        assert_eq!(requested.as_object().unwrap().len(), 3);
        for poll in &sent[1..] {
            assert_eq!(poll.0, "https://app.hypertask.ai/api/cli/device/token");
            assert!(poll.2.is_none());
            let polled = body(poll);
            assert_eq!(polled.as_object().unwrap().len(), 3);
            assert_eq!(polled["id"], "12345678-1234-4234-8234-123456789012");
            assert_eq!(polled["claimant"], requested["claimant"]);
            assert_ne!(polled["verifier"], polled["claimant"]);
            assert_eq!(challenge(polled["verifier"].as_str().unwrap()), requested["challenge"].as_str().unwrap());
        }
        let waits: Vec<u64> = net.pauses.borrow().iter().map(Duration::as_secs).collect();
        assert_eq!(waits, [5, 5, 10]);
    }

    #[test]
    fn browser_login_prints_text_and_stops_on_denial_expiry_or_bad_tokens() {
        let net = FakeNet::new(&[(200, APPROVAL), (403, r#"{"error":"access_denied"}"#)]);
        let denied = browser_login(&net, OFFICIAL, Some("x"), false).unwrap_err();
        assert!(denied.message().contains("declined") && denied.exit_code() == 10);
        let expected = "Open this link to approve sign-in: https://app.hypertask.ai/login/agent?device=fixture";
        assert_eq!(net.shown.borrow().as_slice(), [expected]);
        let cases: [(&str, u16, &str, &str, u8); 4] = [
            (APPROVAL, 400, r#"{"error":"expired_token"}"#, "expired", 10),
            (APPROVAL, 200, r#"{"token":""}"#, "unavailable", 7),
            (APPROVAL, 400, r#"{"error":"mystery"}"#, "rejected", 10),
            (r#"{"id":"x","approvalUrl":"javascript:alert(1)","expiresAt":"t"}"#, 200, "{}", "unavailable", 7),
        ];
        for (approval, status, reply, word, code) in cases {
            let net = FakeNet::new(&[(200, approval), (status, reply)]);
            let error = browser_login(&net, OFFICIAL, Some("x"), true).unwrap_err();
            assert!(error.message().contains(word) && error.exit_code() == code, "{error:?}");
        }
    }

    #[test]
    fn code_login_claims_then_polls_for_a_managed_agent_token() {
        let token = format!(r#"{{"token":"{AGENT_TOKEN}"}}"#);
        let pending = r#"{"error":"authorization_pending"}"#;
        let net = FakeNet::new(&[(200, CLAIMED), (400, pending), (200, token.as_str())]);
        assert_eq!(code_login(&net, OFFICIAL, "ABCD-1234", false).unwrap(), AGENT_TOKEN);
        let sent = net.sent.borrow();
        assert_eq!(sent[0].0, "https://app.hypertask.ai/api/cli/device/claim");
        let claimed = body(&sent[0]);
        let keys: Vec<&str> = claimed.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["code", "claimant", "challenge", "verifier", "clientName"]);
        assert_eq!((&claimed["code"], &claimed["clientName"]), (&json!("ABCD-1234"), &json!("Hypertask CLI")));
        let polled = body(&sent[2]);
        assert_eq!(sent[2].0, "https://app.hypertask.ai/api/cli/device/token");
        let length = |key: &str| polled[key].as_str().unwrap().len();
        assert_eq!((length("verifier"), length("claimant")), (43, 43));
        assert_ne!(polled["verifier"], polled["claimant"]);
    }

    #[test]
    fn code_login_refuses_human_tokens_denial_expiry_and_bad_input() {
        let human = json!({"token": HUMAN_TOKEN}).to_string();
        let cases: [Case; 3] = [
            (&[(200, CLAIMED), (200, human.as_str())], "rejected"),
            (&[(200, CLAIMED), (403, r#"{"error":"access_denied"}"#)], "declined"),
            (&[(400, r#"{"error":"expired_token"}"#)], "expired"),
        ];
        for (replies, word) in cases {
            let net = FakeNet::new(replies);
            let error = code_login(&net, OFFICIAL, "ABCD-1234", false).unwrap_err();
            assert!(error.message().contains(word) && error.exit_code() == 10, "{error:?}");
            assert_eq!(net.left(), 0);
        }
        let refusals =
            [("https://evil.example/api", "ABCD-1234", false), (OFFICIAL, "ABCD-1234", true), (OFFICIAL, "bad", false)];
        for (api, code, has_token) in refusals {
            let net = FakeNet::new(&[]);
            assert_eq!(code_login(&net, api, code, has_token).unwrap_err().exit_code(), 2);
            assert!(net.sent.borrow().is_empty());
        }
        let bad = code_login(&FakeNet::new(&[]), OFFICIAL, "BAD", false).unwrap_err();
        assert_eq!(bad.message(), "Use the five-minute code shown at https://app.hypertask.ai/login/agent");
    }

    #[test]
    fn code_login_recovers_lost_delivery_and_requires_an_authenticated_hello() {
        let slow = r#"{"error":"slow_down"}"#;
        let token = format!(r#"{{"token":"{AGENT_TOKEN}"}}"#);
        let mut replies = vec![(200, CLAIMED)];
        replies.extend([(429, slow); 5]);
        replies.extend([(0, "lost delivery"), (200, token.as_str())]);
        replies.extend([(200, "<html>login</html>"), (200, r#"{"success":false,"user":{"id":42}}"#)]);
        replies.push((200, r#"{"success":true,"user":{"id":42},"boards":[]}"#));
        let net = FakeNet::new(&replies);
        let issued = code_login(&net, "https://app.hypertask.ai/api", "ABCD-1234", false).unwrap();
        acknowledge(&net, OFFICIAL, &issued).unwrap();
        assert_eq!(net.left(), 0);
        let last = net.sent.borrow().last().cloned().unwrap();
        assert_eq!(last.0, "https://api.hypertask.ai/api/mcp/hello");
        assert_eq!(last.2.as_deref(), Some(AGENT_TOKEN));
        let waits: Vec<u64> = net.pauses.borrow().iter().map(Duration::as_secs).collect();
        assert_eq!(waits, [10, 15, 20, 25, 30, 1, 1, 1]);
        assert_eq!(acknowledge(&net, OFFICIAL, &issued).unwrap_err().exit_code(), 7);
    }
}
