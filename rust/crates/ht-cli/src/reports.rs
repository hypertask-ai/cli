use std::time::Duration;

use ht_core::http::{deliver_within, last_status};
use ht_core::{CliError, Config, guard};
use serde_json::json;

use crate::discovery;

const DEADLINE: Duration = Duration::from_millis(1500);

/// Tells the server which command failed and how, best effort: no arguments, no content, one try.
pub fn send(words: &[String], config: &Config, error: &CliError) {
    let status = last_status();
    let Some(name) = error.report_name(status) else { return };
    let opted_out = std::env::var("HYPERTASK_NO_ERROR_REPORTS").is_ok_and(|value| is_opt_out(&value));
    if opted_out || !config.error_reports || guard::is_helper() {
        return;
    }
    let Some(token) = &config.token else { return };
    let Some(command) = discovery::command_path(words).filter(|command| command != "feedback") else { return };
    let version = env!("CARGO_PKG_VERSION");
    let mut body = json!({"command": command, "error": name, "version": version, "os": system()});
    if let Some(status) = status {
        body["status"] = status.into();
    }
    let bearer = format!("Bearer {}", token.expose());
    let agent = format!("hypertask/{version}");
    let headers = [
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
        ("X-CLI-Version", version),
        ("User-Agent", agent.as_str()),
    ];
    deliver_within(&format!("{}/mcp/cli-error", config.api_url), &headers, &body.to_string(), DEADLINE).ok();
}

fn is_opt_out(value: &str) -> bool {
    !value.is_empty() && value != "0"
}

fn system() -> &'static str {
    match std::env::consts::OS {
        known @ ("linux" | "macos" | "windows") => known,
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::is_opt_out;

    #[test]
    fn any_value_but_zero_opts_out() {
        assert_eq!(["", "0", "1", "false"].map(is_opt_out), [false, false, true, true]);
    }
}
