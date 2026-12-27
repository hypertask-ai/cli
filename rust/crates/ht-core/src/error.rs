use std::ffi::OsString;

use serde_json::{Map, Value, json};

use crate::config::RECOVERY_HINT;

pub const UNUSABLE: &str = "the server returned a response the CLI could not use";
const REJECTED: &str = "this login was rejected because the token is invalid or expired";
const NO_ACCESS: &str = "this token does not have access to that board or resource";
const MAX_REASON: usize = 300;
const LOGIN_HINT: &str = concat!(
    "run: hypertask status. If the login is refused, copy the current token from https://app.hypertask.ai/agents, ",
    "then run: hypertask login --token <token>. ",
    "For environment or --token logins, replace that token at its source."
);
const MEMBERSHIP_HINT: &str = concat!(
    "check the board or resource ID with: hypertask project list. ",
    "If the ID is correct, ask an owner to confirm this login is a member of that workspace and board. ",
    "Keep the current token; replacing it does not grant access."
);

/// Why a request got no usable reply. Error reports group failures by `name`, so a name never changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkCause {
    ConnectionReset,
    BrokenPipe,
    ConnectionRefused,
    TimedOut,
    Truncated,
    Closed,
    UnknownHost,
    Tls,
    TooManyRedirects,
    RedirectWithoutLocation,
    InvalidRedirect,
    RedirectDowngrade,
    Other,
}

impl NetworkCause {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::ConnectionReset => "ConnectionResetByPeer",
            Self::BrokenPipe => "BrokenPipe",
            Self::ConnectionRefused => "ConnectionRefused",
            Self::TimedOut => "ConnectionTimedOut",
            Self::Truncated => "HttpRequestTruncated",
            Self::Closed => "HttpConnectionClosing",
            Self::UnknownHost => "UnknownHostName",
            Self::Tls => "TlsInitializationFailed",
            Self::TooManyRedirects => "TooManyHttpRedirects",
            Self::RedirectWithoutLocation => "HttpRedirectLocationMissing",
            Self::InvalidRedirect => "HttpRedirectLocationInvalid",
            Self::RedirectDowngrade => "HttpRedirectDowngrade",
            Self::Other => "HttpTransferFailed",
        }
    }

    /// The connection was open and then dropped, so a request that is safe to repeat may be sent again.
    #[must_use]
    pub fn is_drop(self) -> bool {
        matches!(self, Self::ConnectionReset | Self::BrokenPipe | Self::Truncated | Self::Closed)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum CliError {
    Unexpected(String),
    Refused(String),
    Usage(String),
    Auth(String),
    /// The server answered 401 to the token.
    RejectedLogin(String),
    NotFound(String),
    Permission(String),
    RateLimited(String),
    Server(String),
    Network(String),
    Transport(NetworkCause, String),
    Config(String),
    Detailed(Box<Detail>),
}

/// A failure with its own output: the server's body for stdout, or the exact stderr text.
#[derive(Debug, PartialEq, Eq)]
pub struct Detail {
    cause: CliError,
    stdout: Option<String>,
    stderr: Option<String>,
}

impl CliError {
    #[must_use]
    pub fn exit_code(&self) -> u8 {
        self.parts().0
    }

    #[must_use]
    pub fn with_stdout(self, body: &str) -> Self {
        let stdout = Some(body.to_owned()).filter(|body| !body.trim().is_empty());
        let stderr = if let Self::Detailed(detail) = &self { detail.stderr.clone() } else { None };
        Self::Detailed(Box::new(Detail { cause: self, stdout, stderr }))
    }

    #[must_use]
    pub fn with_stderr(self, text: String) -> Self {
        Self::Detailed(Box::new(Detail { cause: self, stdout: None, stderr: Some(text) }))
    }

    /// Replaces the next step of a failure worth repeating and keeps the server's reply. A refusal is unchanged.
    #[must_use]
    pub fn with_retry_step(self, step: &str) -> Self {
        let wait = match self.kind() {
            "rate_limited" => "wait a minute, then ",
            "network" | "server" => "",
            _ => return self,
        };
        let report = self.report();
        let summary = report.rsplit_once("\nNext: ").map_or(report.as_str(), |(summary, _)| summary);
        let stderr = Some(format!("{summary}\nNext: {wait}{step}"));
        let stdout = self.stdout().map(str::to_owned);
        Self::Detailed(Box::new(Detail { cause: self, stdout, stderr }))
    }

    #[must_use]
    pub fn is_rejected_login(&self) -> bool {
        matches!(self.root(), Self::RejectedLogin(_))
    }

    #[must_use]
    pub fn with_login_step(self, step: &str) -> Self {
        if !self.is_rejected_login() {
            return self;
        }
        let report = self.readable_report();
        let summary = report.split_once("\nNext: ").map_or(report.as_str(), |(summary, _)| summary);
        let text = format!("{summary}\nNext: {step}");
        self.with_stderr(text)
    }

    /// The server's own reply, which goes to stdout even when the command fails.
    #[must_use]
    pub fn stdout(&self) -> Option<&str> {
        if let Self::Detailed(detail) = self { detail.stdout.as_deref() } else { None }
    }

    /// The stderr text: what failed, then the next step. It is plain text with and without `--json`.
    #[must_use]
    pub fn report(&self) -> String {
        if let Self::Detailed(detail) = self
            && let Some(text) = &detail.stderr
        {
            return text.clone();
        }
        let (_, kind, message) = self.parts();
        let body = self.stdout();
        let mut summary = match body {
            Some(_) if kind != "server" => message.split(" (HTTP ").next().unwrap_or(message).to_owned(),
            _ => message.to_owned(),
        };
        if let Some(reason) = body.filter(|_| kind == "usage").and_then(server_reason) {
            summary = format!("{summary}: {reason}");
        }
        format!("hypertask: {summary}\nNext: {}", next_step(kind, body.unwrap_or(message)))
    }

    /// The stderr text for a person, who gets no stdout: the server's own words replace its JSON.
    #[must_use]
    pub fn readable_report(&self) -> String {
        match self {
            Self::Detailed(detail) if detail.stderr.is_none() => {
                let (_, kind, message) = self.parts();
                let Some(body) = self.stdout() else { return self.report() };
                format!("hypertask: {}\nNext: {}", in_words(kind, message, body), next_step(kind, body))
            }
            _ => self.report(),
        }
    }

    #[must_use]
    pub fn kind(&self) -> &'static str {
        self.parts().1
    }

    #[must_use]
    pub fn message(&self) -> &str {
        self.parts().2
    }

    /// The name an error report gives this failure, or `None` for one the user or the server's rules explain.
    #[must_use]
    pub fn report_name(&self, status: Option<u16>) -> Option<&str> {
        if status.is_some_and(|status| (400..500).contains(&status)) {
            return None;
        }
        match (self.root(), status) {
            (Self::Transport(cause, _), _) => Some(cause.name()),
            (Self::Network(_), _) => Some(NetworkCause::Other.name()),
            (Self::Server(_), Some(500..)) => Some("ApiFailure"),
            (Self::Server(message), Some(_)) if message == UNUSABLE => Some("SyntaxError"),
            (Self::Server(message), Some(_)) if !message.starts_with("the server could not complete") => {
                Some("InvalidResponse")
            }
            _ => None,
        }
    }

    #[must_use]
    pub fn render(&self, json: bool) -> Option<String> {
        if !json {
            return self.stdout().map(str::to_owned);
        }
        let (code, kind, message) = self.parts();
        let mut object = json!({"success": false, "error": message, "kind": kind, "exitCode": code});
        let reply = self.stdout().and_then(|body| serde_json::from_str::<Map<String, Value>>(body).ok());
        for (key, value) in reply.into_iter().flatten() {
            if object.get(&key).is_none() {
                object[key] = value;
            }
        }
        Some(object.to_string())
    }

    /// Maps a failed HTTP status, with the server's own text, to its error.
    #[must_use]
    pub fn from_status(status: u16, detail: &str) -> Self {
        let (make, summary): (fn(String) -> Self, &str) = match status {
            400 | 422 => (Self::Usage, "the server rejected the command input"),
            401 => (Self::RejectedLogin, REJECTED),
            403 => (Self::Permission, NO_ACCESS),
            404 => (Self::NotFound, "the requested item was not found"),
            429 => (Self::RateLimited, "the server is rate limiting this request"),
            _ => (Self::Server, "the server could not complete the command"),
        };
        make(format!("{summary} (HTTP {status}{}{detail})", if detail.is_empty() { "" } else { ": " }))
    }

    /// The failure itself, without the output wrapped around it.
    fn root(&self) -> &Self {
        if let Self::Detailed(detail) = self { detail.cause.root() } else { self }
    }

    fn parts(&self) -> (u8, &'static str, &str) {
        match self {
            Self::Unexpected(m) => (1, "unexpected", m),
            Self::Usage(m) => (2, "usage", m),
            Self::Refused(m) => (3, "refused", m),
            Self::NotFound(m) => (4, "not_found", m),
            Self::Permission(m) => (5, "permission", m),
            Self::RateLimited(m) => (6, "rate_limited", m),
            Self::Server(m) => (7, "server", m),
            Self::Network(m) | Self::Transport(_, m) => (8, "network", m),
            Self::Config(m) => (9, "config", m),
            Self::Auth(m) | Self::RejectedLogin(m) => (10, "auth", m),
            Self::Detailed(detail) => detail.cause.parts(),
        }
    }
}

#[must_use]
pub fn json_requested() -> bool {
    has_json_flag(std::env::args_os().skip(1))
}

fn has_json_flag(words: impl Iterator<Item = OsString>) -> bool {
    words.take_while(|word| word.as_os_str() != "--").any(|word| word == "--json")
}

fn next_step(kind: &str, body: &str) -> String {
    let step = match kind {
        "usage" => "run the same command with --help.",
        "auth" if token_ended(body) => RECOVERY_HINT,
        "auth" => LOGIN_HINT,
        "permission" | "not_found" if body.starts_with("this token is not a member of ") => {
            "ask the project owner to add it."
        }
        "permission" => return invite_hint(body).unwrap_or_else(|| MEMBERSHIP_HINT.to_owned()),
        "not_found" => "check the requested identifier and retry.",
        "rate_limited" => "wait a minute, then retry the same command once.",
        _ => "retry the same command once.",
    };
    step.to_owned()
}

fn in_words(kind: &str, message: &str, body: &str) -> String {
    let summary = message.split(" (HTTP ").next().unwrap_or(message);
    match server_reason(body) {
        Some(words) if kind == "auth" => format!("{summary}: {}", first_sentence(&words)),
        Some(words) => format!("{summary}: {words}"),
        None if kind == "auth" || body.trim_start().starts_with(['{', '[', '<']) => summary.to_owned(),
        None => message.to_owned(),
    }
}

fn server_reason(body: &str) -> Option<String> {
    let reply: Value = serde_json::from_str(body).ok()?;
    ["detail", "message", "error"].iter().find_map(|key| reply[*key].as_str().and_then(one_line))
}

fn one_line(text: &str) -> Option<String> {
    let line = text.split(['\n', '\r']).map(str::trim).find(|line| !line.is_empty())?;
    let words: Vec<&str> = line.split_whitespace().map(redacted).collect();
    let shown: String = words.join(" ").chars().filter(|letter| !letter.is_control()).take(MAX_REASON).collect();
    Some(shown).filter(|shown| !shown.is_empty())
}

fn redacted(word: &str) -> &str {
    let is_secret = word.len() > 16 && (word.contains("eyJ") || word.contains("htmk_"));
    if is_secret { "[REDACTED]" } else { word }
}

fn first_sentence(words: &str) -> &str {
    words.split(". ").next().unwrap_or(words).trim_end_matches('.')
}

fn token_ended(body: &str) -> bool {
    let reply: Value = serde_json::from_str(body).unwrap_or_default();
    matches!(reply["reason"].as_str(), Some("token_expired" | "token_revoked"))
}

fn invite_hint(body: &str) -> Option<String> {
    let reply: Value = serde_json::from_str(body).ok()?;
    let error = reply["error"].as_str()?;
    error.find("Ask a member of ").map(|at| error[at..].to_owned()).filter(|hint| hint.contains("project invite"))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use serde_json::Value;

    use super::CliError::{
        self, Auth, Config, Network, NotFound, Permission, RateLimited, Refused, Server, Unexpected, Usage,
    };
    use super::NetworkCause;

    #[test]
    fn every_kind_has_its_own_exit_code() {
        let all: [fn(String) -> CliError; 10] =
            [Unexpected, Usage, Refused, NotFound, Permission, RateLimited, Server, Network, Config, Auth];
        assert_eq!(all.map(|make| make(String::new()).exit_code()), [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        let statuses = [400, 401, 403, 404, 422, 429, 500, 503];
        assert_eq!(statuses.map(|status| CliError::from_status(status, "").exit_code()), [2, 10, 5, 4, 2, 6, 7, 7]);
    }

    #[test]
    fn json_failures_are_one_object_that_keeps_the_servers_other_fields() {
        let parse = |error: &CliError| serde_json::from_str::<Value>(&error.render(true).unwrap()).unwrap();
        let plain = Usage("unknown option: --bogus\naccepted flags: --json".into());
        let want = r#"{"success":false,"error":"unknown option: --bogus\naccepted flags: --json","kind":"usage","exitCode":2}"#;
        assert_eq!((plain.render(true).as_deref(), plain.render(false)), (Some(want), None));
        let body = r#"{"success":true,"error":"Unauthorized","reason":"token_expired","kind":"x","exitCode":0}"#;
        let refused = CliError::from_status(401, "Unauthorized").with_stdout(body);
        assert_eq!(refused.render(false).as_deref(), Some(body));
        let object = parse(&refused);
        assert_eq!((&object["success"], &object["exitCode"]), (&Value::Bool(false), &Value::from(10)));
        assert_eq!((object["kind"].as_str(), object["reason"].as_str()), (Some("auth"), Some("token_expired")));
        assert_eq!(
            object["error"],
            "this login was rejected because the token is invalid or expired (HTTP 401: Unauthorized)"
        );
        for body in ["<html>down</html>", "[1]", ""] {
            assert_eq!(parse(&CliError::from_status(503, "").with_stdout(body)).as_object().unwrap().len(), 4);
        }
    }

    #[test]
    fn the_json_flag_is_found_anywhere_before_a_double_dash() {
        let asked = |line: &str| super::has_json_flag(line.split_whitespace().map(OsString::from));
        assert!(asked("--json task list --bogus") && asked("task list --bogus --json"));
        assert!(!asked("task list --bogus") && !asked("search -- --json"));
    }

    #[test]
    fn only_unexpected_failures_have_a_report_name() {
        let failed = CliError::from_status(503, "down").with_stdout("down");
        assert_eq!(failed.report_name(Some(503)), Some("ApiFailure"));
        assert_eq!(Server(super::UNUSABLE.into()).report_name(Some(200)), Some("SyntaxError"));
        assert_eq!(Server("no ticket".into()).report_name(Some(200)), Some("InvalidResponse"));
        for status in [400, 401, 403, 404, 409, 422, 429] {
            assert_eq!(CliError::from_status(status, "").report_name(Some(status)), None, "{status}");
        }
        let refused = Server("the server could not complete the command (HTTP 200: no)".into());
        assert_eq!((refused.report_name(Some(200)), Usage("bad".into()).report_name(None)), (None, None));
    }

    #[test]
    fn a_network_cause_keeps_its_name_and_only_a_dropped_connection_repeats() {
        let cases = [
            (NetworkCause::ConnectionReset, "ConnectionResetByPeer", true),
            (NetworkCause::BrokenPipe, "BrokenPipe", true),
            (NetworkCause::Truncated, "HttpRequestTruncated", true),
            (NetworkCause::Closed, "HttpConnectionClosing", true),
            (NetworkCause::ConnectionRefused, "ConnectionRefused", false),
            (NetworkCause::TimedOut, "ConnectionTimedOut", false),
            (NetworkCause::UnknownHost, "UnknownHostName", false),
            (NetworkCause::Tls, "TlsInitializationFailed", false),
            (NetworkCause::TooManyRedirects, "TooManyHttpRedirects", false),
            (NetworkCause::RedirectWithoutLocation, "HttpRedirectLocationMissing", false),
            (NetworkCause::InvalidRedirect, "HttpRedirectLocationInvalid", false),
            (NetworkCause::RedirectDowngrade, "HttpRedirectDowngrade", false),
            (NetworkCause::Other, "HttpTransferFailed", false),
        ];
        for (cause, name, is_drop) in cases {
            assert_eq!((cause.name(), cause.is_drop()), (name, is_drop));
            let failed = CliError::Transport(cause, "lost (x)".into());
            assert_eq!((failed.exit_code(), failed.kind()), (8, "network"));
            assert_eq!(failed.report(), "hypertask: lost (x)\nNext: retry the same command once.");
            let wrapped = failed.with_retry_step("retry with k.").with_stdout("{}");
            assert_eq!((wrapped.report_name(None), wrapped.report_name(Some(404))), (Some(name), None));
        }
        assert_eq!(Network("timed out".into()).report_name(None), Some("HttpTransferFailed"));
    }

    #[test]
    fn reports_name_the_failure_and_the_next_step() {
        let body = r#"{"success":false,"error":"Task not found"}"#;
        let missing = CliError::from_status(404, "Task not found").with_stdout(body);
        assert_eq!((missing.exit_code(), missing.stdout()), (4, Some(body)));
        let want = "hypertask: the requested item was not found\nNext: check the requested identifier and retry.";
        assert_eq!(missing.report(), want);
        let failed = CliError::from_status(500, "boom").with_stdout("boom").report();
        assert!(failed.starts_with("hypertask: the server could not complete the command (HTTP 500: boom)\n"));
        let exact = Usage("a".into()).with_stderr("b\nNext: c".into());
        assert_eq!((exact.report().as_str(), exact.message(), exact.exit_code()), ("b\nNext: c", "a", 2));
        let kept = Auth("a".into()).with_stderr("b\nNext: c".into()).with_stdout("{}");
        assert_eq!((kept.report().as_str(), kept.stdout()), ("b\nNext: c", Some("{}")));
        let invite = r#"{"error":"No access. Ask a member of Board to run hypertask project invite 15"}"#;
        let refused = CliError::from_status(403, "No access").with_stdout(invite).report();
        assert!(refused.ends_with("Next: Ask a member of Board to run hypertask project invite 15"), "{refused}");
    }

    #[test]
    fn a_rejected_input_names_the_servers_reason_on_stderr() {
        let limit = r#"{"title":"Bad Request","detail":"limit must be a positive integer","error":"bad_request"}"#;
        let long = serde_json::json!({"detail": "x".repeat(900)}).to_string();
        let cut = format!(": {}", "x".repeat(super::MAX_REASON));
        let cases = [
            (limit, ": limit must be a positive integer"),
            (r#"{"success":false,"error":" title is required "}"#, ": title is required"),
            (r#"{"detail":"\n bad cursor\r\n    at parse (/srv/app.js:1)"}"#, ": bad cursor"),
            (r#"{"detail":"bad h.eyJhZ2VudElkIjo3fQ.s htmk_0123456789abcdef"}"#, ": bad [REDACTED] [REDACTED]"),
            (r#"{"detail":{"field":"limit"},"error":"   "}"#, ""),
            (long.as_str(), cut.as_str()),
            ("<html>bad</html>", ""),
        ];
        for status in [400, 422] {
            for (body, reason) in cases {
                let error = CliError::from_status(status, "").with_stdout(body);
                let summary = format!("hypertask: the server rejected the command input{reason}");
                let want = format!("{summary}\nNext: run the same command with --help.");
                assert_eq!((error.report(), error.readable_report()), (want.clone(), want), "{status} {body}");
                assert_eq!((error.exit_code(), error.render(false).as_deref()), (2, Some(body)));
            }
        }
    }

    #[test]
    fn a_person_reads_the_servers_words_and_never_its_json() {
        let denied = r#"{"success":false,"error":"Project not found or access denied"}"#;
        let problem = r#"{"type":"about:blank","title":"Not Found","status":404,"detail":"No board 7","error":"x"}"#;
        let cases = [
            (
                401,
                r#"{"error":"Unauthorized"}"#,
                "this login was rejected because the token is invalid or expired: Unauthorized",
            ),
            (
                403,
                denied,
                "this token does not have access to that board or resource: Project not found or access denied",
            ),
            (404, problem, "the requested item was not found: No board 7"),
            (404, r#"{"error":"code","message":"No ticket"}"#, "the requested item was not found: No ticket"),
            (500, r#"{"success":false}"#, "the server could not complete the command"),
            (502, "<html>down</html>", "the server could not complete the command"),
            (503, "down", "the server could not complete the command (HTTP 503: down)"),
        ];
        for (status, body, want) in cases {
            let detail = if body.starts_with('{') { "" } else { body };
            let report = CliError::from_status(status, detail).with_stdout(body).readable_report();
            assert!(report.starts_with(&format!("hypertask: {want}\nNext: ")), "{status} {body}: {report}");
            assert_eq!(report.contains("Keep the current token"), status == 403, "{report}");
        }
        let plain = Usage("bad".into());
        assert_eq!(plain.readable_report(), plain.report());
        let exact = Auth("a".into()).with_stderr("b\nNext: c".into()).with_stdout("{}");
        assert_eq!(exact.readable_report(), "b\nNext: c");
    }

    #[test]
    fn a_rejected_login_reads_as_one_line_and_one_step() {
        let paragraph = concat!(
            "Authentication required. Open https://app.hypertask.ai/agents. ",
            "An owner can renew the same agent: hypertask agents rotate-token --id <agent-id>. Older CLI? Update."
        );
        let long = serde_json::json!({"error": "Unauthorized.", "detail": paragraph}).to_string();
        let rejected = "hypertask: this login was rejected because the token is invalid or expired";
        let cases = [
            (long.as_str(), ": Authentication required"),
            (r#"{"error":"Unauthorized. Invalid or missing authentication token."}"#, ": Unauthorized"),
            (r#"{"success":false}"#, ""),
            ("a plain text reply", ""),
        ];
        for (body, words) in cases {
            let error = CliError::from_status(401, body).with_stdout(body).with_login_step("log in.");
            assert_eq!(error.readable_report(), format!("{rejected}{words}\nNext: log in."), "{body}");
            assert_eq!(error.exit_code(), 10);
        }
        let explained = CliError::from_status(401, "invalid_token").with_stderr("a\nNext: b".into());
        assert_eq!(explained.with_login_step("log in.").report(), "a\nNext: log in.");
        for other in [CliError::from_status(403, "no"), Auth("authentication token is missing".into())] {
            let before = other.report();
            assert_eq!(other.with_login_step("log in.").report(), before);
        }
    }

    #[test]
    fn a_retry_step_replaces_the_next_line_and_keeps_the_reply() {
        let failed = CliError::from_status(503, "down").with_stdout("down").with_retry_step("retry with k.");
        assert_eq!((failed.stdout(), failed.exit_code(), failed.kind()), (Some("down"), 7, "server"));
        let want = "hypertask: the server could not complete the command (HTTP 503: down)\nNext: retry with k.";
        assert_eq!((failed.report().as_str(), failed.report_name(Some(503))), (want, Some("ApiFailure")));
        let limited = CliError::from_status(429, "").with_retry_step("retry with k.").report();
        assert!(limited.ends_with("\nNext: wait a minute, then retry with k."), "{limited}");
        assert!(Network("lost".into()).with_retry_step("retry with k.").report().ends_with("Next: retry with k."));
        for status in [400, 401, 403, 404, 422] {
            let refused = CliError::from_status(status, "no").with_stdout("no");
            let before = refused.report();
            assert_eq!(refused.with_retry_step("retry with k.").report(), before, "{status}");
        }
    }

    #[test]
    fn only_an_ended_token_suggests_rotation() {
        let login = "hypertask login --token";
        let boards = "hypertask project list";
        let invite = r#"{"error":"No access. Ask a member of Board to run hypertask project invite 15"}"#;
        let cases = [
            (401, r#"{"error":"Unauthorized","reason":"token_expired"}"#, "rotate-token"),
            (401, r#"{"error":"Unauthorized","reason":"token_revoked"}"#, "rotate-token"),
            (401, r#"{"error":"Unauthorized","reason":"missing_token"}"#, login),
            (401, r#"{"error":"Unauthorized","reason":"invalid_token"}"#, login),
            (401, r#"{"error":"Unauthorized","reason":"agent_token_superseded"}"#, login),
            (401, "", login),
            (403, r#"{"success":false,"error":"Project not found or access denied"}"#, boards),
            (403, r#"{"error":"Forbidden","reason":"token_revoked"}"#, boards),
            (403, "", boards),
            (403, invite, "hypertask project invite 15"),
            (404, r#"{"error":"Project not found or access denied"}"#, "check the requested identifier"),
            (429, r#"{"error":"Too many requests"}"#, "wait a minute"),
            (503, r#"{"error":"Unavailable"}"#, "retry the same command once"),
        ];
        for (status, body, want) in cases {
            let report = CliError::from_status(status, "").with_stdout(body).report();
            let (_, next) = report.split_once("\nNext: ").unwrap();
            assert!(next.contains(want), "{status} {body}: {next}");
            assert_eq!(next.contains("rotate-token"), want == "rotate-token", "{status} {body}: {next}");
            assert!(!next.contains("--management-key"), "{status} {body}: {next}");
        }
    }
}
