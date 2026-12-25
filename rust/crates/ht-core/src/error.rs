use serde_json::json;

use crate::config::RECOVERY_HINT;

pub const UNUSABLE: &str = "the server returned a response the CLI could not use";
const NO_ACCESS: &str = "this token does not have the required access";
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

/// A command failure with a fixed exit code from 2 to 9; `Rejected` shares 4 with the Zig CLI.
#[derive(Debug, PartialEq, Eq)]
pub enum CliError {
    Usage(String),
    Auth(String),
    NotFound(String),
    Permission(String),
    RateLimited(String),
    Server(String),
    Network(String),
    Config(String),
    Rejected(String),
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

    /// The process exit code, as in the Zig CLI: 2 for bad input, 4 for a server refusal, 1 for anything else.
    #[must_use]
    pub fn process_code(&self) -> u8 {
        match self.kind() {
            "usage" => 2,
            "network" | "config" => 1,
            _ => 4,
        }
    }

    #[must_use]
    pub fn with_stdout(self, body: &str) -> Self {
        let stdout = Some(body.to_owned()).filter(|body| !body.trim().is_empty());
        Self::Detailed(Box::new(Detail { cause: self, stdout, stderr: None }))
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
        let summary = match body {
            Some(_) if kind != "server" => message.split(" (HTTP ").next().unwrap_or(message),
            _ => message,
        };
        format!("hypertask: {summary}\nNext: {}", next_step(kind, body.unwrap_or(message)))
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
        let (_, kind, message) = self.parts();
        if status.is_some_and(|status| (400..500).contains(&status)) {
            return None;
        }
        match (kind, status) {
            ("network", _) => Some(message.split(['(', ')']).nth(1).unwrap_or("HttpTransferFailed")),
            ("server", Some(500..)) => Some("ApiFailure"),
            ("server", Some(_)) if message == UNUSABLE => Some("SyntaxError"),
            ("server", Some(_)) if !message.starts_with("the server could not complete") => Some("InvalidResponse"),
            _ => None,
        }
    }

    /// The Zig CLI's `hypertask: <message>` line, or one JSON object for `--json`.
    #[must_use]
    pub fn render(&self, json: bool) -> String {
        let (code, kind, message) = self.parts();
        let object = json!({"success": false, "error": message, "kind": kind, "exitCode": code});
        if json { object.to_string() } else { format!("hypertask: {message}") }
    }

    /// Maps a failed HTTP status, with the server's own text, to its error.
    #[must_use]
    pub fn from_status(status: u16, detail: &str) -> Self {
        let (make, summary): (fn(String) -> Self, &str) = match status {
            400 | 422 => (Self::Usage, "the server rejected the command input"),
            401 => (Self::Auth, NO_ACCESS),
            403 => (Self::Permission, NO_ACCESS),
            404 => (Self::NotFound, "the requested item was not found"),
            429 => (Self::RateLimited, "the server is rate limiting this request"),
            _ => (Self::Server, "the server could not complete the command"),
        };
        make(format!("{summary} (HTTP {status}{}{detail})", if detail.is_empty() { "" } else { ": " }))
    }

    fn parts(&self) -> (u8, &'static str, &str) {
        match self {
            Self::Usage(m) => (2, "usage", m),
            Self::Auth(m) => (3, "auth", m),
            Self::NotFound(m) => (4, "not_found", m),
            Self::Permission(m) => (5, "permission", m),
            Self::RateLimited(m) => (6, "rate_limited", m),
            Self::Server(m) => (7, "server", m),
            Self::Network(m) => (8, "network", m),
            Self::Config(m) => (9, "config", m),
            Self::Rejected(m) => (4, "rejected", m),
            Self::Detailed(detail) => detail.cause.parts(),
        }
    }
}

fn next_step(kind: &str, body: &str) -> String {
    let step = match kind {
        "usage" => "run the same command with --help.",
        "auth" if token_ended(body) => RECOVERY_HINT,
        "auth" => LOGIN_HINT,
        "permission" => return invite_hint(body).unwrap_or_else(|| MEMBERSHIP_HINT.to_owned()),
        "not_found" if body.starts_with("this token is not a member of ") => "ask the project owner to add it.",
        "not_found" => "check the requested identifier and retry.",
        "rate_limited" => "wait a minute, then retry the same command once.",
        _ => "retry the same command once.",
    };
    step.to_owned()
}

fn token_ended(body: &str) -> bool {
    let reply: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    matches!(reply["reason"].as_str(), Some("token_expired" | "token_revoked"))
}

fn invite_hint(body: &str) -> Option<String> {
    let reply: serde_json::Value = serde_json::from_str(body).ok()?;
    let error = reply["error"].as_str()?;
    error.find("Ask a member of ").map(|at| error[at..].to_owned()).filter(|hint| hint.contains("project invite"))
}

#[cfg(test)]
mod tests {
    use super::CliError::{self, Auth, Config, Network, NotFound, Permission, RateLimited, Rejected, Server, Usage};

    #[test]
    fn exit_codes_are_fixed_and_render_as_text_or_json() {
        let all: [fn(String) -> CliError; 9] =
            [Usage, Auth, NotFound, Permission, RateLimited, Server, Network, Config, Rejected];
        assert_eq!(all.map(|make| make(String::new()).exit_code()), [2, 3, 4, 5, 6, 7, 8, 9, 4]);
        assert_eq!((Rejected("gone".into()).kind(), Rejected("gone".into()).message()), ("rejected", "gone"));
        let mapped = [400, 401, 403, 404, 422, 429, 503].map(|status| CliError::from_status(status, "").exit_code());
        assert_eq!(mapped, [2, 3, 5, 4, 2, 6, 7]);
        let error = CliError::from_status(401, "revoked");
        assert_eq!(error.render(false), "hypertask: this token does not have the required access (HTTP 401: revoked)");
        let json: serde_json::Value = serde_json::from_str(&error.render(true)).unwrap();
        assert_eq!((json["exitCode"].as_u64(), json["kind"].as_str()), (Some(3), Some("auth")));
    }

    #[test]
    fn only_unexpected_failures_have_a_report_name() {
        let failed = CliError::from_status(503, "down").with_stdout("down");
        assert_eq!(failed.report_name(Some(503)), Some("ApiFailure"));
        assert_eq!(Server(super::UNUSABLE.into()).report_name(Some(200)), Some("SyntaxError"));
        assert_eq!(Server("no ticket".into()).report_name(Some(200)), Some("InvalidResponse"));
        let dropped = Network("could not reach http://h (HttpConnectionClosing): io".into());
        assert_eq!(dropped.report_name(None), Some("HttpConnectionClosing"));
        for status in [400, 401, 403, 404, 409, 422, 429] {
            assert_eq!(CliError::from_status(status, "").report_name(Some(status)), None, "{status}");
        }
        let refused = Server("the server could not complete the command (HTTP 200: no)".into());
        assert_eq!((refused.report_name(Some(200)), Usage("bad".into()).report_name(None)), (None, None));
    }

    #[test]
    fn process_codes_and_reports_match_the_zig_cli() {
        let all: [fn(String) -> CliError; 9] =
            [Usage, Auth, NotFound, Permission, RateLimited, Server, Network, Config, Rejected];
        assert_eq!(all.map(|make| make(String::new()).process_code()), [2, 4, 4, 4, 4, 4, 1, 1, 4]);
        let body = r#"{"success":false,"error":"Task not found"}"#;
        let missing = CliError::from_status(404, "Task not found").with_stdout(body);
        assert_eq!((missing.process_code(), missing.stdout()), (4, Some(body)));
        let want = "hypertask: the requested item was not found\nNext: check the requested identifier and retry.";
        assert_eq!(missing.report(), want);
        let failed = CliError::from_status(500, "boom").with_stdout("boom").report();
        assert!(failed.starts_with("hypertask: the server could not complete the command (HTTP 500: boom)\n"));
        let exact = Usage("a".into()).with_stderr("b\nNext: c".into());
        assert_eq!((exact.report().as_str(), exact.message(), exact.exit_code()), ("b\nNext: c", "a", 2));
        let invite = r#"{"error":"No access. Ask a member of Board to run hypertask project invite 15"}"#;
        let refused = CliError::from_status(403, "No access").with_stdout(invite).report();
        assert!(refused.ends_with("Next: Ask a member of Board to run hypertask project invite 15"), "{refused}");
    }

    #[test]
    fn a_retry_step_replaces_the_next_line_and_keeps_the_reply() {
        let failed = CliError::from_status(503, "down").with_stdout("down").with_retry_step("retry with k.");
        assert_eq!((failed.stdout(), failed.process_code(), failed.kind()), (Some("down"), 4, "server"));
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
