//! The native `hypertask` binary: global flags and the first Rust commands.
use std::io::{self, Write};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use ht_core::config::{RECOVERY_HINT, config_path};
use ht_core::{ApiClient, CliError, Config};
use serde_json::{Value, json};

const CAPABILITIES: &str = include_str!("../../../../src/capabilities.json");
const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (rust)");

#[derive(Parser)]
#[command(name = "hypertask", version = VERSION, about = "CLI tool for HyperTask task management")]
#[command(arg_required_else_help = true)]
struct Cli {
    #[arg(long, global = true, help = "Display raw output as JSON")]
    json: bool,
    #[arg(long, global = true, value_name = "jwt", help = "JWT token (overrides saved token)")]
    token: Option<String>,
    #[arg(long, global = true, value_name = "url", help = "API URL (default: https://api.hypertask.ai/api)")]
    api_url: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print the CLI version
    Version,
    /// Print the full command catalogue as JSON
    Capabilities,
    /// Check the saved login against the server
    Status,
    /// Show the signed-in user, teams, boards and URL formats
    Context,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let config = Config::load(cli.token.clone(), cli.api_url.clone());
    let result = match cli.command {
        Command::Version => Ok(format!("hypertask {VERSION}")),
        Command::Capabilities => Ok(CAPABILITIES.to_owned()),
        Command::Status => status(&config),
        Command::Context => context(&config),
    };
    match result {
        Ok(output) => {
            emit(&output);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{}", error.render(cli.json));
            ExitCode::from(error.exit_code())
        }
    }
}

/// Writes one stdout line. A reader that closed the pipe early (`| head`) is not an error.
fn emit(text: &str) {
    writeln!(io::stdout().lock(), "{}", text.trim_end_matches('\n')).ok();
}

/// The login report in the Zig CLI's field order. A failed login still prints it, then exits nonzero.
fn status(config: &Config) -> Result<String, CliError> {
    let path = config_path()?;
    let hello = config.require_token().map(|token| ApiClient::new(&config.api_url, token.clone()).send("/mcp/hello"));
    let (state, verified, failure) = match hello {
        Err(error) => ("missing_token".to_owned(), true, Some(error)),
        Ok(Err(error)) => ("unverified".to_owned(), false, Some(error)),
        Ok(Ok((code, body))) => {
            let reply: Value = serde_json::from_str(&body).unwrap_or_default();
            let reason = reply["reason"].as_str().unwrap_or_default();
            match code {
                200..300 if reply["success"] == true => ("authenticated".to_owned(), true, None),
                401 | 403 => {
                    let state = if reason.is_empty() { "invalid_token" } else { reason };
                    (state.to_owned(), true, Some(CliError::from_status(code, reason)))
                }
                _ => ("unverified".to_owned(), false, Some(CliError::Server(format!("HTTP {code} from /mcp/hello")))),
            }
        }
    };
    let mut report = json!({"authenticated": failure.is_none(), "verified": verified, "status": state});
    report["hasToken"] = config.token.is_some().into();
    if failure.is_some() {
        let retry = "Could not verify this login. Check the connection and retry: hypertask status";
        report["message"] = (if verified { RECOVERY_HINT } else { retry }).into();
    }
    report["apiUrl"] = config.api_url.clone().into();
    report["configPath"] = path.display().to_string().into();
    let Some(error) = failure else { return Ok(report.to_string()) };
    emit(&report.to_string());
    Err(error)
}

/// The user context with the boards and URL formats merged in, like the Zig CLI.
fn context(config: &Config) -> Result<String, CliError> {
    let client = ApiClient::new(&config.api_url, config.require_token()?.clone());
    let mut context = client.get("/mcp/user/context")?;
    context["projects"] = client.get("/mcp/projects?status=Normal&limit=100")?["projects"].take();
    context["urlFormats"] = serde_json::from_str::<Value>(CAPABILITIES).unwrap_or_default()["urlFormats"].take();
    Ok(context.to_string())
}

#[cfg(test)]
mod tests {
    use clap::error::ErrorKind;
    use clap::{CommandFactory, Parser};
    use serde_json::Value;

    use super::{CAPABILITIES, Cli, Command};

    #[test]
    fn capabilities_and_version_match_the_zig_cli() {
        let catalog: Value = serde_json::from_str(CAPABILITIES).unwrap();
        assert_eq!(catalog["name"], "hypertask");
        assert!(catalog["urlFormats"]["ticket"].is_string());
        let zig_version = include_str!("../../../../src/version.zig");
        assert!(zig_version.contains(&format!("\"{}\"", env!("CARGO_PKG_VERSION"))), "{zig_version}");
    }

    #[test]
    fn parses_global_flags_and_subcommands() {
        Cli::command().debug_assert();
        let cli = Cli::try_parse_from(["hypertask", "status", "--json", "--api-url", "https://x.test/api"]).unwrap();
        assert!(cli.json && matches!(cli.command, Command::Status));
        assert_eq!(cli.api_url.as_deref(), Some("https://x.test/api"));
        let kind = |args: &[&str]| Cli::try_parse_from(args.iter().copied()).err().as_ref().map(clap::Error::kind);
        assert_eq!(kind(&["hypertask", "--help"]), Some(ErrorKind::DisplayHelp));
        assert_eq!(kind(&["hypertask", "-V"]), Some(ErrorKind::DisplayVersion));
        assert_eq!(kind(&["hypertask", "nope"]), Some(ErrorKind::InvalidSubcommand));
    }
}
