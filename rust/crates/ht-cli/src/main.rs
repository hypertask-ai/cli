mod commands;
mod discovery;
mod output;
mod reports;

use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use ht_core::config::{config_path, has_environment_token};
use ht_core::{Api, CliError, Config};

use commands::admin::AdminCommand;
use commands::agent::{AgentCommand, Session};
use commands::agents::AgentsCommand;
use commands::ai::AiCommand;
use commands::auth::{LoginArgs, TokenCommand};
use commands::blockers::BlockersArgs;
use commands::chat::ChatCommand;
use commands::comment::CommentCommand;
use commands::decision::DecisionCommand;
use commands::device_login::Live;
use commands::draft::DraftCommand;
use commands::feedback::FeedbackArgs;
use commands::fields::FieldsCommand;
use commands::inbox::InboxCommand;
use commands::labels::LabelsCommand;
use commands::messages::MessagesCommand;
use commands::meta::{ContextArgs, HelpCommand, PresenceArgs, RawArgs, TeamsCommand};
use commands::pages::PagesCommand;
use commands::project::{CreateBoardArgs, ProjectCommand};
use commands::report::ReportCommand;
use commands::section::SectionCommand;
use commands::skills::SkillsCommand;
use commands::task::TaskCommand;
use commands::task::list::SearchArgs;
use commands::time::TimeCommand;
use commands::user::UserCommand;
use commands::view::ViewCommand;
use commands::webhook::WebhookCommand;
use commands::{LazyClient, auth, chat, meta, render};
use discovery::Refusal;

const CAPABILITIES: &str = include_str!("../../../../src/capabilities.json");
const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (rust)");
const CHAT_ABOUT: &str = concat!(
    "Attach the logged-in agent session to in-app Agent Chat. Run hypertask chat listen in the background; ",
    "answer with hypertask chat reply <chat-id> --text <text>."
);
const SEARCH_ABOUT: &str = "Search tasks. Piped output is JSON, the same as --json.";
const FEEDBACK_ABOUT: &str = concat!(
    "File AI feedback with a kind and a short note, one note per call. ",
    "There is no list command: filed feedback appears on the board as an ai-feedback ticket."
);

#[derive(Parser)]
#[command(name = "hypertask", version = VERSION, about = "CLI tool for HyperTask task management")]
#[command(arg_required_else_help = true, args_override_self = true, disable_help_subcommand = true)]
struct Cli {
    #[arg(long, global = true, help = "Display raw output as JSON")]
    json: bool,
    #[arg(long, global = true, help = "Print readable text instead of JSON")]
    human: bool,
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
    #[command(alias = "commands", about = "Print the full command catalogue")]
    Capabilities,
    #[command(about = "Show help and live product features")]
    Help {
        #[command(subcommand)]
        command: HelpCommand,
    },
    #[command(hide = true, about = "Send one API request")]
    Raw(RawArgs),
    #[command(about = "Login to HyperTask via browser")]
    Login(LoginArgs),
    #[command(about = "Logout from HyperTask")]
    Logout,
    /// Check the saved login against the server
    Status,
    #[command(about = "Manage authentication tokens")]
    Token {
        #[command(subcommand)]
        command: TokenCommand,
    },
    #[command(about = "Update HyperTask CLI to the latest version")]
    Update,
    #[command(
        about = "Get your user context. Pass a ticket to get that ticket's context, same as hypertask task context."
    )]
    Context(ContextArgs),
    #[command(alias = "team", about = "Discover teams and their IDs")]
    Teams {
        #[command(subcommand)]
        command: TeamsCommand,
    },
    #[command(about = "Show agent presence for a team")]
    Presence(PresenceArgs),
    #[command(about = CHAT_ABOUT)]
    Chat {
        #[command(subcommand)]
        command: ChatCommand,
    },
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
    #[command(about = SEARCH_ABOUT)]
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
    #[command(about = "Manage notifications")]
    Inbox {
        #[command(subcommand)]
        command: InboxCommand,
    },
    #[command(about = "Poll messages addressed to the authenticated identity")]
    Messages {
        #[command(subcommand)]
        command: MessagesCommand,
    },
    #[command(about = "Track time")]
    Time {
        #[command(subcommand)]
        command: TimeCommand,
    },
    #[command(alias = "page", about = "Manage task pages")]
    Pages {
        #[command(subcommand)]
        command: PagesCommand,
    },
    #[command(alias = "drafts", about = "Create and manage comment/description drafts for tasks")]
    Draft {
        #[command(subcommand)]
        command: DraftCommand,
    },
    #[command(alias = "decisions", about = "Create and resolve durable human decision requests")]
    Decision {
        #[command(subcommand)]
        command: DecisionCommand,
    },
    #[command(alias = "reports", about = "Manage saved board reports")]
    Report {
        #[command(subcommand)]
        command: ReportCommand,
    },
    #[command(alias = "skill", about = "Manage personal and project skills")]
    Skills {
        #[command(subcommand)]
        command: SkillsCommand,
    },
    #[command(about = "Run the AI Task Writer, Write with AI, and text rewrites")]
    Ai {
        #[command(subcommand)]
        command: AiCommand,
    },
    #[command(about = FEEDBACK_ABOUT)]
    Feedback(FeedbackArgs),
    #[command(alias = "webhooks", about = "Manage signed mention and assignment webhooks for an agent")]
    Webhook {
        #[command(subcommand)]
        command: WebhookCommand,
    },
    #[command(about = "Manage user profile")]
    User {
        #[command(subcommand)]
        command: UserCommand,
    },
    #[command(about = "Manage administrative resources")]
    Admin {
        #[arg(long, global = true, value_name = "htmk", help = "Management key for this request")]
        management_key: Option<String>,
        #[command(subcommand)]
        command: AdminCommand,
    },
    #[command(about = "Manage agents and their signed webhooks")]
    Agents {
        #[command(subcommand)]
        command: AgentsCommand,
    },
    #[command(about = "Run ticket operations as the managed agent identified by the active bearer token")]
    Agent {
        #[command(subcommand)]
        command: AgentCommand,
    },
}

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args_os().skip(1).map(|word| word.to_string_lossy().into_owned()).collect();
    match discovery::preflight(&words) {
        Ok(None) => {}
        Ok(Some(page)) => {
            emit(&page);
            return ExitCode::SUCCESS;
        }
        Err(refusal) => return refuse(&refusal),
    }
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => return refuse(&discovery::invalid_input(&error)),
    };
    let flags = (cli.token.clone(), cli.api_url.clone());
    let reportable = !matches!(cli.command, Command::Login(_));
    match run(cli) {
        Ok(output) => {
            if let Some(output) = output {
                emit(&output);
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            if let Some(body) = error.stdout() {
                emit(body);
            }
            eprintln!("{}", error.report());
            if reportable {
                reports::send(&words, &Config::load(flags.0, flags.1), &error);
            }
            ExitCode::from(error.process_code())
        }
    }
}

fn refuse(refusal: &Refusal) -> ExitCode {
    eprintln!("{}", refusal.text);
    ExitCode::from(refusal.code)
}

fn run(cli: Cli) -> Result<Option<String>, CliError> {
    let mut config = Config::load(cli.token.clone(), cli.api_url.clone());
    if !manages_token(&cli.command) {
        config = auth::renew(config);
    }
    let api = LazyClient::new(&config);
    let flag_token = cli.token.as_deref();
    let is_json_first =
        matches!(cli.command, Command::Feedback(_) | Command::Comment { command: CommentCommand::Add(_) });
    let human = cli.human && !(cli.json && is_json_first);
    let printed = match cli.command {
        Command::Version => Ok(format!("hypertask {VERSION}")),
        Command::Capabilities => {
            return Ok(Some(if cli.json { CAPABILITIES.to_owned() } else { discovery::markdown() }));
        }
        Command::Help { command: HelpCommand::Features } => meta::features(&api, cli.json),
        Command::Raw(args) => meta::raw(&api, &args).map(|reply| render(&reply)),
        Command::Login(args) => with_path(|path| auth::login(&Live, &config, path, &args, flag_token)),
        Command::Logout => with_path(|path| auth::logout(&api, &config, path, flag_token.is_some())),
        Command::Status => with_path(|path| status(&api, &config, path, human)),
        Command::Token { command: TokenCommand::Refresh } => {
            let persist = flag_token.is_none() && !has_environment_token();
            with_path(|path| auth::refresh(&api, &config, path, persist).map(|reply| render(&reply)))
        }
        Command::Token { command: TokenCommand::SetManagementKey(args) } => {
            with_path(|path| auth::set_management_key(&Config::load(None, None), path, &args))
        }
        Command::Update => meta::update().map(|reply| render(&reply)),
        Command::Context(args) => meta::context(&api, &args).map(|reply| render(&reply)),
        Command::Teams { command: TeamsCommand::List } => meta::teams(&api).map(|reply| render(&reply)),
        Command::Presence(args) => meta::presence(&api, &args).map(|reply| render(&reply)),
        Command::Chat { command: ChatCommand::Listen(args) } => {
            return chat::listen(&api, &args, &config.api_url).map(|()| None);
        }
        Command::Chat { command: ChatCommand::Reply(args) } => chat::reply(&api, &args),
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
        Command::Blockers(args) => commands::blockers::run(&api, &args, !human),
        Command::Inbox { command } => commands::inbox::run(&api, &command, !human),
        Command::Messages { command } => commands::messages::run(&api, &command),
        Command::Time { command } => commands::time::run(&api, &command).map(|reply| render(&reply)),
        Command::Pages { command } => commands::pages::run(&api, &command).map(|reply| render(&reply)),
        Command::Draft { command } => commands::draft::run(&api, &command).map(|reply| render(&reply)),
        Command::Decision { command } => commands::decision::run(&api, &command).map(|reply| render(&reply)),
        Command::Report { command } => commands::report::run(&api, &command).map(|reply| render(&reply)),
        Command::Skills { command } => commands::skills::run(&api, &command).map(|reply| render(&reply)),
        Command::Ai { command } => commands::ai::run(&api, &command).map(|reply| render(&reply)),
        Command::Feedback(args) => commands::feedback::run(&api, &args, cli.json),
        Command::Webhook { command } => commands::webhook::run(&api, &command).map(|reply| render(&reply)),
        Command::User { command } => commands::user::run(&api, &command).map(|reply| render(&reply)),
        Command::Admin { management_key, command } => {
            let admin = config.for_management(management_key.as_deref());
            commands::admin::run(&LazyClient::new(&admin), &command).map(|reply| render(&reply))
        }
        Command::Agents { command } => commands::agents::run(&config, &command, cli.api_url.as_deref()),
        Command::Agent { command } => {
            let session = Session {
                api: &api,
                api_url: &config.api_url,
                env: &commands::agent::environment,
                out: &show,
                deliver: &ht_core::http::deliver,
                now: commands::agent::now(),
            };
            let text = commands::agent::run(&session, &command)?;
            return Ok(Some(text).filter(|text| !text.is_empty()).map(|text| output::present(text, None, human)));
        }
    };
    printed.map(|text| Some(output::present(text, api.take_body().as_deref(), human)))
}

fn with_path(command: impl FnOnce(&Path) -> Result<String, CliError>) -> Result<String, CliError> {
    command(&config_path()?)
}

/// Commands that need no login, or that replace, drop or check the saved token themselves.
fn manages_token(command: &Command) -> bool {
    matches!(
        command,
        Command::Version
            | Command::Capabilities
            | Command::Login(_)
            | Command::Logout
            | Command::Status
            | Command::Token { .. }
            | Command::Update
    )
}

fn print_line(text: &str) -> io::Result<()> {
    writeln!(io::stdout().lock(), "{}", text.trim_end_matches('\n'))
}

/// Writes one stdout line for a command that still has work to do, so a closed pipe does not end it.
fn show(text: &str) {
    print_line(text).ok();
}

/// Writes the final output. A reader that closed the pipe early (`| head`) ends the process quietly, as in Unix tools.
fn emit(text: &str) {
    if print_line(text).is_err_and(|error| error.kind() == io::ErrorKind::BrokenPipe) {
        std::process::exit(141);
    }
}

/// The login report in the Zig CLI's field order. A failed login still prints it, then exits nonzero.
fn status(api: &dyn Api, config: &Config, path: &Path, human: bool) -> Result<String, CliError> {
    let (report, failure) = auth::status(api, config, path);
    let Some(error) = failure else { return Ok(report.to_string()) };
    emit(&output::present(report.to_string(), None, human));
    Err(error)
}

#[cfg(test)]
mod tests {
    use clap::error::ErrorKind;
    use clap::{CommandFactory, Parser};
    use serde_json::Value;

    use super::{CAPABILITIES, Cli, Command, discovery, output};

    const AUTH_GROUPS: [&str; 9] =
        ["login", "logout", "status", "token", "update", "context", "teams", "presence", "chat"];
    const BOARD_GROUPS: [&str; 9] =
        ["project", "section", "labels", "fields", "view", "task", "search", "comment", "blockers"];
    const WORKSPACE_GROUPS: [&str; 11] =
        ["inbox", "messages", "time", "pages", "draft", "report", "skills", "ai", "feedback", "webhook", "user"];
    const AGENT_GROUPS: [&str; 2] = ["agents", "agent"];

    #[test]
    fn capabilities_describe_the_cli() {
        let catalog: Value = serde_json::from_str(CAPABILITIES).unwrap();
        assert_eq!(catalog["name"], "hypertask");
        assert!(catalog["urlFormats"]["ticket"].is_string());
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
    fn commands_is_an_alias_of_capabilities_and_needs_no_login() {
        for name in ["capabilities", "commands"] {
            let words = [name.to_owned(), "--json".to_owned()];
            assert_eq!(discovery::preflight(&words), Ok(None));
            let cli = Cli::try_parse_from(["hypertask", name, "--json"]).unwrap();
            assert!(matches!(cli.command, Command::Capabilities));
            assert_eq!(super::run(cli).unwrap().unwrap(), CAPABILITIES);
            let text = super::run(Cli::try_parse_from(["hypertask", name]).unwrap()).unwrap().unwrap();
            assert!(text.contains("## URL formats") && text.contains("`task get`"), "{text}");
        }
    }

    #[test]
    fn a_missing_login_points_at_the_agents_page() {
        let config = ht_core::Config::resolve(&Value::Null, &|_| None, None, None);
        let error = config.require_token().unwrap_err();
        assert_eq!((error.process_code(), error.stdout()), (2, None));
        let report = error.report();
        assert!(report.starts_with("hypertask: authentication token is missing\nNext: "), "{report}");
        assert!(report.contains("https://app.hypertask.ai/agents"), "{report}");
    }

    #[test]
    fn human_is_global_and_reaches_login() {
        let cli = Cli::try_parse_from(["hypertask", "login", "--token", "t", "--human", "--json"]).unwrap();
        assert!(cli.human && cli.json);
        let cli = Cli::try_parse_from(["hypertask", "task", "list", "--human"]).unwrap();
        assert!(cli.human);
        let saved = r#"{"success":true,"saved":true,"configPath":"~/.hypertask/config.json"}"#;
        let want = "success: true\nsaved: true\nconfigPath: ~/.hypertask/config.json";
        assert_eq!(output::present(saved.to_owned(), None, true), want);
    }

    #[test]
    fn board_commands_match_the_capabilities_catalogue() {
        let catalog: Value = serde_json::from_str(CAPABILITIES).unwrap();
        let mut root = Cli::command();
        root.build();
        for group in AUTH_GROUPS.iter().chain(&BOARD_GROUPS).chain(&WORKSPACE_GROUPS).chain(&AGENT_GROUPS) {
            let entry = catalog["commands"].as_array().unwrap().iter().find(|entry| entry["name"] == *group).unwrap();
            assert_catalogued(&root, entry, "hypertask");
        }
        for group in ["decision", "admin"] {
            let entry = catalog["commands"].as_array().unwrap().iter().find(|entry| entry["name"] == group).unwrap();
            let command = root.find_subcommand(group).unwrap();
            for sub in entry["commands"].as_array().unwrap() {
                assert_catalogued(command, sub, &format!("hypertask {group}"));
            }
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
                let arg = command.get_arguments().find(|arg| declares(arg));
                let arg = arg.unwrap_or_else(|| panic!("{trail} lacks --{long}"));
                let valued = option["flags"].as_str().unwrap().contains('<');
                assert_eq!(arg.get_action().takes_values(), valued, "{trail} --{long}");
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
