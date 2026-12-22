//! The native `hypertask` binary: global flags, login checks, board-structure, task and comment commands.
mod commands;

use std::io::{self, Write};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use ht_core::config::{RECOVERY_HINT, config_path};
use ht_core::{Api, ApiClient, CliError, Config};
use serde_json::{Value, json};

use commands::blockers::BlockersArgs;
use commands::comment::CommentCommand;
use commands::fields::FieldsCommand;
use commands::labels::LabelsCommand;
use commands::project::{CreateBoardArgs, ProjectCommand};
use commands::section::SectionCommand;
use commands::task::TaskCommand;
use commands::task::list::SearchArgs;
use commands::view::ViewCommand;
use commands::{LazyClient, render};

const CAPABILITIES: &str = include_str!("../../../../src/capabilities.json");
const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (rust)");

#[derive(Parser)]
#[command(name = "hypertask", version = VERSION, about = "CLI tool for HyperTask task management")]
#[command(arg_required_else_help = true, args_override_self = true)]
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
    #[command(alias = "projects", about = "Manage projects/boards")]
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    #[command(aliases = ["sections", "column", "columns"], about = "Manage sections/columns")]
    Section {
        #[command(subcommand)]
        command: SectionCommand,
    },
    #[command(alias = "label", about = "Manage project labels")]
    Labels {
        #[command(subcommand)]
        command: LabelsCommand,
    },
    #[command(alias = "custom-fields", about = "Manage custom fields (Number/Text/Select/Date) on a project's tasks")]
    Fields {
        #[command(subcommand)]
        command: FieldsCommand,
    },
    #[command(name = "create-board", hide = true, about = "Shorthand for project create-board")]
    CreateBoard(CreateBoardArgs),
    #[command(alias = "views", about = "Manage views for projects")]
    View {
        #[command(subcommand)]
        command: ViewCommand,
    },
    #[command(aliases = ["tasks", "ticket", "tickets"], about = "Manage tasks")]
    Task {
        #[command(subcommand)]
        command: TaskCommand,
    },
    #[command(
        about = "Search tasks. Piped output is plain, tab-separated, complete, and machine-readable (no truncation, no color codes) - safe to parse directly without --json."
    )]
    Search(Box<SearchArgs>),
    #[command(alias = "comments", about = "Manage comments and the agent log")]
    Comment {
        #[command(subcommand)]
        command: CommentCommand,
    },
    #[command(hide = true, about = "Save agent log notes; other subcommands act like comment")]
    Activity {
        #[command(subcommand)]
        command: CommentCommand,
    },
    #[command(about = "List blockers waiting on me (alias for inbox list --waiting-on me)")]
    Blockers(BlockersArgs),
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let config = Config::load(cli.token.clone(), cli.api_url.clone());
    let api = LazyClient::new(&config);
    let result = match cli.command {
        Command::Version => Ok(format!("hypertask {VERSION}")),
        Command::Capabilities => Ok(CAPABILITIES.to_owned()),
        Command::Status => status(&config),
        Command::Context => context(&config),
        Command::Project { command } => commands::project::run(&api, command).map(|reply| render(&reply)),
        Command::Section { command } => commands::section::run(&api, &command).map(|reply| render(&reply)),
        Command::Labels { command } => commands::labels::run(&api, &command).map(|reply| render(&reply)),
        Command::Fields { command } => commands::fields::run(&api, &command).map(|reply| render(&reply)),
        Command::CreateBoard(args) => {
            commands::project::run(&api, ProjectCommand::CreateBoard(args)).map(|reply| render(&reply))
        }
        Command::View { command } => commands::view::run(&api, &command).map(|reply| render(&reply)),
        Command::Task { command } => commands::task::run(&api, &command).map(|reply| render(&reply)),
        Command::Search(args) => commands::task::list::search(&api, &args).map(|reply| render(&reply)),
        Command::Comment { command } => commands::comment::run(&api, &command, cli.json),
        Command::Activity { command } => commands::comment::run_activity(&api, &command, cli.json),
        Command::Blockers(args) => commands::blockers::run(&api, &args).map(|reply| render(&reply)),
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
        let shorthand = Cli::try_parse_from(["hypertask", "create-board", "--team", "t1", "--title", "B"]).unwrap();
        assert!(matches!(shorthand.command, Command::CreateBoard(_)));
    }

    #[test]
    fn board_commands_match_the_capabilities_catalogue() {
        let catalog: Value = serde_json::from_str(CAPABILITIES).unwrap();
        let root = Cli::command();
        for group in ["project", "section", "labels", "fields", "view", "task", "search", "comment", "blockers"] {
            let entry = catalog["commands"].as_array().unwrap().iter().find(|entry| entry["name"] == group).unwrap();
            assert_catalogued(&root, entry, "hypertask");
        }
    }

    /// Every catalogued subcommand, alias, long flag and positional of `entry` exists in clap.
    fn assert_catalogued(parent: &clap::Command, entry: &Value, trail: &str) {
        let name = entry["name"].as_str().unwrap();
        let trail = format!("{trail} {name}");
        let command = parent.get_subcommands().find(|command| command.get_name() == name);
        let command = command.unwrap_or_else(|| panic!("{trail} is missing"));
        let aliases: Vec<&str> = command.get_all_aliases().collect();
        for alias in entry["aliases"].as_array().into_iter().flatten().map(|alias| alias.as_str().unwrap()) {
            let sibling = parent.get_subcommands().any(|other| other.get_name() == alias);
            assert!(aliases.contains(&alias) || sibling, "{trail} lacks alias {alias}");
        }
        for option in entry["options"].as_array().into_iter().flatten() {
            for flag in option["flags"].as_str().unwrap().split(", ") {
                let long = flag.trim_start_matches("--").split(' ').next().unwrap();
                let declares = |arg: &clap::Arg| {
                    arg.get_long() == Some(long) || arg.get_all_aliases().is_some_and(|known| known.contains(&long))
                };
                assert!(command.get_arguments().any(declares), "{trail} lacks --{long}");
            }
        }
        for argument in entry["arguments"].as_array().into_iter().flatten() {
            let want = argument["name"].as_str().unwrap();
            let has_value_name =
                |arg: &clap::Arg| arg.get_value_names().is_some_and(|names| names.iter().any(|n| n.as_str() == want));
            assert!(
                command.get_arguments().any(|arg| arg.is_positional() && has_value_name(arg)),
                "{trail} lacks <{want}>"
            );
        }
        for sub in entry["commands"].as_array().into_iter().flatten() {
            assert_catalogued(command, sub, &trail);
        }
    }
}
