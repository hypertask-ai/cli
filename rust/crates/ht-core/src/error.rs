use serde_json::json;

const NO_ACCESS: &str = "this token does not have the required access";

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
}

impl CliError {
    #[must_use]
    pub fn exit_code(&self) -> u8 {
        self.parts().0
    }

    #[must_use]
    pub fn kind(&self) -> &'static str {
        self.parts().1
    }

    #[must_use]
    pub fn message(&self) -> &str {
        self.parts().2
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
        }
    }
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
}
