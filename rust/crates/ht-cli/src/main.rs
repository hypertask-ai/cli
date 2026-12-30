mod auto_update;
mod catalog;
mod commands;
mod completions;
mod discovery;
mod output;
mod reports;

use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use clap::{CommandFactory, Parser, Subcommand};
use ht_core::config::{config_path, has_environment_token};
use ht_core::error::json_requested;
use ht_core::http::latest_version;
use ht_core::{Api, CliError, Config};
use serde_json::json;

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
use commands::update::UpdateArgs;
use commands::user::UserCommand;
use commands::view::ViewCommand;
use commands::webhook::WebhookCommand;
use commands::{LazyClient, auth, chat, meta, render};
use completions::Shell;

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
    #[arg(long, global = true, help = "Print readable text instead of JSON (the default in a terminal)")]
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
    Capabilities {
        #[arg(long, help = "Compare the catalogue with the commands this binary accepts")]
        check: bool,
    },
    #[command(about = "Print a shell completion script")]
    Completion {
        #[command(subcommand)]
        shell: Shell,
    },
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
    Update(UpdateArgs),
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
    let json = json_requested();
    let is_person = !json && (words.iter().any(|word| word == "--human") || output::is_a_person_here());
    reports::catch_crashes(&words, !is_person);
    match discovery::preflight(&words) {
        Ok(None) => {}
        Ok(Some(page)) => return finish(&page),
        Err(error) => return fail(&error, is_person),
    }
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => return fail(&discovery::invalid_input(&error), is_person),
    };
    if let Command::Update(args) = &cli.command
        && auto_update::is_worker()
    {
        commands::update::run(args).ok();
        return ExitCode::SUCCESS;
    }
    let flags = (cli.token.clone(), cli.api_url.clone());
    let is_json_first =
        matches!(cli.command, Command::Feedback(_) | Command::Comment { command: CommentCommand::Add(_) });
    if cli.json && cli.human && !is_json_first {
        return fail(&commands::usage("--json and --human cannot be used together"), false);
    }
    let human = is_human(&cli) && !(cli.json && is_json_first);
    let reportable = !matches!(cli.command, Command::Login(_) | Command::Status);
    let may_update = !skips_auto_update(&cli.command);
    let code = match run(cli) {
        Ok(output) => output.map_or(ExitCode::SUCCESS, |output| finish(&output)),
        Err(error) => {
            let config = Config::load(flags.0, flags.1);
            let error = if human { auth::explain_rejection(error, &config, latest_version()) } else { error };
            let code = fail(&error, human);
            if reportable {
                reports::send(&words, &config, &error);
            }
            code
        }
    };
    if may_update {
        auto_update::start_if_due(latest_version());
    }
    code
}

fn fail(error: &CliError, human: bool) -> ExitCode {
    let (stdout, stderr) = failure_output(error, human);
    if let Some(text) = stdout {
        emit(&text);
    }
    writeln!(io::stderr(), "{stderr}").ok();
    ExitCode::from(error.exit_code())
}

/// The stdout and stderr of a failure. A pipe gets the same JSON object as `--json`; a person gets no JSON.
fn failure_output(error: &CliError, human: bool) -> (Option<String>, String) {
    if human { (None, error.readable_report()) } else { (error.render(true), error.report()) }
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
    let human = is_human(&cli) && !(cli.json && is_json_first);
    let printed = match cli.command {
        Command::Version if cli.json => {
            Ok(json!({ "version": env!("CARGO_PKG_VERSION"), "runtime": "rust" }).to_string())
        }
        Command::Version => Ok(format!("hypertask {VERSION}")),
        Command::Completion { shell } => return Ok(Some(completions::script(shell, Cli::command()))),
        Command::Capabilities { check: true } => catalog::check(),
        Command::Capabilities { check: false } => {
            return Ok(Some(if cli.json { CAPABILITIES.to_owned() } else { discovery::markdown() }));
        }
        Command::Help { command: HelpCommand::Features } => meta::features(&api, cli.json),
        Command::Raw(args) => meta::raw(&api, &args).map(|reply| render(&reply)),
        Command::Login(mut args) => {
            args.human |= human;
            with_path(|path| auth::login(&Live, &config, path, &args, flag_token))
        }
        Command::Logout => with_path(|path| auth::logout(&api, &config, path, flag_token.is_some())),
        Command::Status => with_path(|path| status(&api, &config, path, human && !cli.json)),
        Command::Token { command: TokenCommand::Refresh } => {
            let persist = flag_token.is_none() && !has_environment_token();
            with_path(|path| auth::refresh(&api, path, persist).map(|reply| render(&reply)))
        }
        Command::Token { command: TokenCommand::SetManagementKey(args) } => {
            with_path(|path| auth::set_management_key(&Config::load(None, None), path, &args))
        }
        Command::Update(args) => commands::update::run(&args).map(|reply| render(&reply)),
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
            | Command::Capabilities { .. }
            | Command::Completion { .. }
            | Command::Login(_)
            | Command::Logout
            | Command::Status
            | Command::Token { .. }
            | Command::Update(_)
    )
}

/// Commands that never start a background update: the update itself, and those that only describe this program.
fn skips_auto_update(command: &Command) -> bool {
    matches!(
        command,
        Command::Update(_)
            | Command::Version
            | Command::Capabilities { .. }
            | Command::Completion { .. }
            | Command::Help { .. }
    )
}

fn is_human(cli: &Cli) -> bool {
    cli.human || (!cli.json && !is_for_programs(&cli.command) && output::is_a_person_here())
}

/// Commands whose reply a program reads, so a terminal alone does not turn it into readable text.
fn is_for_programs(command: &Command) -> bool {
    matches!(command, Command::Raw(_) | Command::Agent { .. } | Command::Messages { .. })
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

/// Emits a successful command's output. Any other failed write, such as to a full disk, makes the command fail.
fn finish(text: &str) -> ExitCode {
    let Err(error) = print_line(text) else { return ExitCode::SUCCESS };
    if error.kind() == io::ErrorKind::BrokenPipe {
        std::process::exit(141);
    }
    let next = "the command itself finished, so check its result before you run it again.";
    writeln!(io::stderr(), "hypertask: cannot write the output: {error}\nNext: {next}").ok();
    ExitCode::FAILURE
}

/// The login report in the Zig CLI's field order. A failed login still prints it, then exits nonzero.
fn status(api: &dyn Api, config: &Config, path: &Path, human: bool) -> Result<String, CliError> {
    let (mut report, failure) = auth::status(api, config, path);
    let Some(error) = failure else { return Ok(report.to_string()) };
    if human {
        if let Some(fields) = report.as_object_mut() {
            fields.shift_remove("message");
        }
        emit(&output::present(report.to_string(), None, human));
        return Err(error);
    }
    Err(error.with_stdout(&report.to_string()))
}

#[cfg(test)]
mod tests {
    use clap::error::ErrorKind;
    use clap::{CommandFactory, Parser};
    use ht_core::CliError;
    use serde_json::Value;

    use super::{CAPABILITIES, Cli, Command, discovery, output};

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
            assert!(matches!(cli.command, Command::Capabilities { check: false }));
            assert_eq!(super::run(cli).unwrap().unwrap(), CAPABILITIES);
            let text = super::run(Cli::try_parse_from(["hypertask", name]).unwrap()).unwrap().unwrap();
            assert!(text.contains("## URL formats") && text.contains("`task get`"), "{text}");
        }
    }

    #[test]
    fn only_commands_that_do_board_work_start_an_update() {
        let skips = |line: &str| {
            let words = std::iter::once("hypertask").chain(line.split_whitespace());
            super::skips_auto_update(&Cli::try_parse_from(words).unwrap().command)
        };
        for line in ["update", "update --check", "version", "capabilities", "completion bash", "help features"] {
            assert!(skips(line), "{line}");
        }
        for line in ["status", "task list --project 15", "raw GET /mcp/hello"] {
            assert!(!skips(line), "{line}");
        }
    }

    #[test]
    fn version_is_json_only_when_asked() {
        let printed = |argv: &[&str]| super::run(Cli::try_parse_from(argv).unwrap()).unwrap().unwrap();
        let want = concat!(r#"{"version":""#, env!("CARGO_PKG_VERSION"), r#"","runtime":"rust"}"#);
        assert_eq!(printed(&["hypertask", "version", "--json"]), want);
        assert_eq!(printed(&["hypertask", "--json", "version"]), want);
        assert_eq!(printed(&["hypertask", "version"]), format!("hypertask {}", super::VERSION));
    }

    #[test]
    fn a_missing_login_points_at_the_agents_page() {
        let config = ht_core::Config::resolve(&Value::Null, &|_| None, None, None);
        let error = config.require_token().unwrap_err();
        assert_eq!((error.exit_code(), error.stdout()), (10, None));
        let report = error.report();
        assert!(report.starts_with("hypertask: authentication token is missing\nNext: "), "{report}");
        assert!(report.contains("https://app.hypertask.ai/agents"), "{report}");
    }

    #[test]
    fn a_failure_outside_a_terminal_is_one_envelope_with_its_kind_and_exit_code() {
        let body = r#"{"success":false,"error":"Task not found","code":"not_found"}"#;
        let missing = CliError::from_status(404, "Task not found").with_stdout(body);
        let (stdout, stderr) = super::failure_output(&missing, false);
        let want = concat!(
            r#"{"success":false,"error":"the requested item was not found (HTTP 404: Task not found)","#,
            r#""kind":"not_found","exitCode":4,"code":"not_found"}"#
        );
        assert_eq!((stdout.as_deref(), stderr), (Some(want), missing.report()));
        assert_eq!(super::failure_output(&missing, true), (None, missing.readable_report()));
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
    fn completion_needs_no_login_and_prints_the_script_as_is() {
        for shell in ["bash", "zsh", "fish", "powershell"] {
            let cli = Cli::try_parse_from(["hypertask", "completion", shell, "--json"]).unwrap();
            assert!(super::manages_token(&cli.command));
            let text = super::run(cli).unwrap().unwrap();
            assert!(text.contains("hypertask") && text.contains("--idempotency-key"), "{shell}: {text}");
        }
    }
}
