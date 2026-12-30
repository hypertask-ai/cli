use std::io::{self, Write};
use std::time::Duration;

use ht_core::http::{deliver_within, last_status};
use ht_core::{CliError, Config, guard};
use serde_json::json;

use crate::discovery;

const DEADLINE: Duration = Duration::from_millis(1500);

pub fn catch_crashes(words: &[String], json: bool) {
    let error = crash(discovery::command_path(words).as_deref());
    std::panic::set_hook(Box::new(move |_| {
        if let Some(text) = error.render(json) {
            writeln!(io::stdout(), "{text}").ok();
        }
        writeln!(io::stderr(), "{}", error.report()).ok();
        std::process::exit(error.exit_code().into());
    }));
}

fn crash(command: Option<&str>) -> CliError {
    let command = command.unwrap_or("unknown");
    CliError::Unexpected(format!("the CLI crashed (command: {command}, version: {})", env!("CARGO_PKG_VERSION")))
}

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

#[must_use]
pub fn is_opt_out(value: &str) -> bool {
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
    use super::{crash, is_opt_out};
    use crate::discovery::command_path;

    #[test]
    fn a_crash_names_only_the_command_and_the_version() {
        let words = ["--token", "SECRET", "task", "create", "--title", "PRIVATE"].map(str::to_owned);
        let error = crash(command_path(&words).as_deref());
        let version = env!("CARGO_PKG_VERSION");
        let want = format!("the CLI crashed (command: task create, version: {version})");
        assert_eq!((error.message(), error.exit_code()), (want.as_str(), 1));
        assert!(crash(None).message().contains("command: unknown,"));
    }

    #[test]
    fn any_value_but_zero_opts_out() {
        assert_eq!(["", "0", "1", "false"].map(is_opt_out), [false, false, true, true]);
    }
}
