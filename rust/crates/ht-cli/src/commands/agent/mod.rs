pub mod dev;
pub mod guard;
pub mod inbox;
pub mod replay;
pub mod state;
pub mod text;
pub mod ticket;

use std::time::{SystemTime, UNIX_EPOCH};

use clap::{Args, Subcommand};
use ht_core::{Api, CliError};

use state::Identity;

pub type Env<'a> = &'a dyn Fn(&str) -> Option<String>;
pub type Print<'a> = &'a dyn Fn(&str);
pub type Deliver<'a> = &'a dyn Fn(&str, &[(&str, &str)], &str) -> Result<u16, String>;

pub struct Session<'a> {
    pub api: &'a dyn Api,
    pub api_url: &'a str,
    pub env: Env<'a>,
    pub out: Print<'a>,
    pub deliver: Deliver<'a>,
    pub now: i64,
}

#[derive(Subcommand, Debug)]
pub enum AgentCommand {
    #[command(about = "Post a comment as the active agent and record it as seen")]
    Say(SayArgs),
    #[command(about = "Assign the active agent to a ticket under a mutation lease")]
    Take(TicketArgs),
    #[command(name = "drop", about = "Unassign the active agent from a ticket under a mutation lease")]
    Release(TicketArgs),
    #[command(about = "Move a ticket as the active agent")]
    Move(MoveArgs),
    #[command(about = "Show the human owner of the signed-in managed agent (same person as login signedInAs.owner)")]
    Owner(HumanArg),
    #[command(about = "Print unseen comments that mention the active agent")]
    Poll(PollArgs),
    #[command(name = "new-tickets", about = "Print in-scope tickets not recorded by an earlier pass")]
    NewTickets(NewTicketsArgs),
    #[command(about = "Replace the active agent with another managed agent under a mutation lease")]
    Hand(HandArgs),
    #[command(about = "Add the active agent to a board its owner owns or administers")]
    Join(JoinArgs),
    #[command(
        about = "Point an agent's webhook at a tunnel to this machine for one session, then put the old URL back"
    )]
    Dev(DevArgs),
    #[command(about = "Re-send a recorded run's webhook deliveries to a handler running on this machine")]
    Replay(ReplayArgs),
}

#[derive(Args, Debug)]
pub struct ScopeArgs {
    #[arg(long, value_name = "id", help = "Project ID (or HT_AGENT_PROJECT_ID)")]
    pub project: Option<String>,
    #[arg(long, value_name = "slug", help = "Agent slug used by capability scope checks (or HT_AGENT_SLUG)")]
    pub slug: Option<String>,
    #[arg(
        long = "state-dir",
        value_name = "path",
        help = "Directory for durable seen and poll state (or HT_AGENT_STATE_DIR)"
    )]
    pub state_dir: Option<String>,
}

impl ScopeArgs {
    #[must_use]
    pub fn identity<'a>(&'a self, agent_id: Option<&'a str>) -> Identity<'a> {
        Identity {
            project: self.project.as_deref(),
            slug: self.slug.as_deref(),
            state_dir: self.state_dir.as_deref(),
            agent_id,
        }
    }
}

#[derive(Args, Debug)]
pub struct TicketArgs {
    #[arg(value_name = "ticket")]
    pub ticket: String,
    #[command(flatten)]
    pub scope: ScopeArgs,
}

#[derive(Args, Debug)]
pub struct SayArgs {
    #[command(flatten)]
    pub target: TicketArgs,
    #[arg(value_name = "html", allow_hyphen_values = true)]
    pub html: Option<String>,
    #[arg(
        long,
        value_name = "html",
        allow_hyphen_values = true,
        help = "Comment text instead of the positional HTML argument"
    )]
    pub text: Option<String>,
    #[arg(long, value_name = "html", allow_hyphen_values = true, help = "Alias for --text")]
    pub body: Option<String>,
}

#[derive(Args, Debug)]
pub struct MoveArgs {
    #[command(flatten)]
    pub target: TicketArgs,
    #[arg(value_name = "section")]
    pub column: Option<String>,
    #[arg(long, value_name = "name", help = "Destination section instead of the positional section argument")]
    pub section: Option<String>,
    #[arg(long, value_name = "name", help = "Alias for --section")]
    pub to: Option<String>,
}

#[derive(Args, Debug)]
pub struct HandArgs {
    #[command(flatten)]
    pub target: TicketArgs,
    #[arg(value_name = "target-agent-id")]
    pub agent: String,
    #[arg(long, help = "Keep existing agent assignees instead of replacing them")]
    pub add: bool,
}

#[derive(Args, Debug)]
pub struct HumanArg {
    #[arg(long, hide = true, help = "Print readable text instead of JSON")]
    pub human: bool,
}

#[derive(Args, Debug)]
pub struct PollArgs {
    #[command(flatten)]
    pub scope: ScopeArgs,
    #[arg(long = "agent-id", value_name = "id", help = "Managed agent ID used for mention matching (or HT_AGENT_ID)")]
    pub agent_id: Option<String>,
    #[arg(
        long = "agent-name",
        value_name = "name",
        help = "Managed agent display name used for mention matching (or HT_AGENT_NAME)"
    )]
    pub agent_name: Option<String>,
    #[arg(long, help = "Print all unseen comments instead of addressed comments only")]
    pub all: bool,
}

#[derive(Args, Debug)]
pub struct NewTicketsArgs {
    #[command(flatten)]
    pub scope: ScopeArgs,
    #[arg(long, value_name = "name", help = "Only include tickets carrying this label")]
    pub label: Option<String>,
    #[arg(value_name = "label", hide = true)]
    pub positional_label: Option<String>,
    #[arg(long = "agent-id", value_name = "id", help = "Managed agent ID used for mention matching (or HT_AGENT_ID)")]
    pub agent_id: Option<String>,
}

#[derive(Args, Debug)]
pub struct JoinArgs {
    #[arg(value_name = "board-id")]
    pub positional: Option<String>,
    #[arg(long, value_name = "id", help = "Board id, the same as the positional board-id")]
    pub project: Option<String>,
    #[arg(long, value_name = "id", help = "Alias for --project")]
    pub board: Option<String>,
    #[command(flatten)]
    pub output: HumanArg,
}

#[derive(Args, Debug)]
pub struct DevArgs {
    #[arg(long, value_name = "id", help = "Agent whose webhook is borrowed; never defaults to self")]
    pub agent: String,
    #[arg(long, value_name = "port", help = "Local port the agent handler listens on")]
    pub port: String,
    #[arg(long, value_name = "path", help = "Path appended to the tunnel URL (default /)")]
    pub path: Option<String>,
    #[arg(
        long = "tunnel-url",
        value_name = "url",
        help = "Use an existing public https tunnel instead of starting cloudflared"
    )]
    pub tunnel_url: Option<String>,
}

#[derive(Args, Debug)]
pub struct ReplayArgs {
    #[arg(value_name = "run-id")]
    pub run_id: String,
    #[arg(long, value_name = "url", help = "Local handler URL, for example http://localhost:3000/")]
    pub url: String,
    #[arg(long, value_name = "id", help = "Agent whose recorded deliveries are read (default self)")]
    pub agent: Option<String>,
}

pub fn run(session: &Session, command: &AgentCommand) -> Result<String, CliError> {
    match command {
        AgentCommand::Say(args) => ticket::say(session, args),
        AgentCommand::Take(args) => ticket::assign_self(session, args, "assign"),
        AgentCommand::Release(args) => ticket::assign_self(session, args, "unassign"),
        AgentCommand::Move(args) => ticket::move_ticket(session, args),
        AgentCommand::Owner(args) => ticket::owner(session, args.human),
        AgentCommand::Poll(args) => inbox::poll(session, args),
        AgentCommand::NewTickets(args) => inbox::new_tickets(session, args),
        AgentCommand::Hand(args) => ticket::hand(session, args),
        AgentCommand::Join(args) => ticket::join(session, args),
        AgentCommand::Dev(args) => dev::dev(session, args),
        AgentCommand::Replay(args) => replay::replay(session, args),
    }
}

#[must_use]
pub fn now() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
}

#[must_use]
pub fn environment(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn pick(option: Option<&str>, env: Env, name: &str) -> Option<String> {
    option.map(str::to_owned).or_else(|| env(name))
}

#[cfg(test)]
pub mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::path::PathBuf;

    use clap::Parser;
    use ht_core::CliError;
    use serde_json::Value;

    use super::{AgentCommand, Session};
    use crate::commands::fake::FakeApi;
    use crate::{Cli, Command};

    pub type Sent = (String, String, Option<Value>);
    pub type Delivered = (String, Vec<(String, String)>, String);

    pub struct Outcome {
        pub result: Result<String, CliError>,
        pub calls: Vec<Sent>,
        pub printed: Vec<String>,
        pub delivered: Vec<Delivered>,
    }

    impl Outcome {
        pub fn code(&self) -> Option<u8> {
            self.result.as_ref().err().map(CliError::exit_code)
        }
    }

    pub fn command(args: &[&str]) -> AgentCommand {
        let full = [&["hypertask", "agent"][..], args].concat();
        let Command::Agent { command } = Cli::try_parse_from(full).unwrap().command else { panic!("{args:?}") };
        command
    }

    pub struct Fixture<'a> {
        pub env: &'a [(&'a str, &'a str)],
        pub replies: &'a [(u16, &'a str)],
        pub statuses: &'a [Result<u16, &'a str>],
        pub now: i64,
    }

    impl Default for Fixture<'_> {
        fn default() -> Self {
            Self { env: &[], replies: &[], statuses: &[], now: 1_757_000_000 }
        }
    }

    pub fn drive(args: &[&str], fixture: &Fixture) -> Outcome {
        let api = FakeApi::new(fixture.replies);
        let printed = RefCell::new(Vec::new());
        let delivered = RefCell::new(Vec::new());
        let env = |name: &str| fixture.env.iter().find(|(key, _)| *key == name).map(|&(_, value)| value.to_owned());
        let out = |text: &str| printed.borrow_mut().push(text.to_owned());
        let deliver = |url: &str, headers: &[(&str, &str)], body: &str| {
            let index = delivered.borrow().len();
            let named = headers.iter().map(|&(name, value)| (name.to_owned(), value.to_owned())).collect();
            delivered.borrow_mut().push((url.to_owned(), named, body.to_owned()));
            fixture.statuses.get(index).copied().unwrap_or(Ok(200)).map_err(str::to_owned)
        };
        let api_url = "https://api.hypertask.ai/api";
        let session = Session { api: &api, api_url, env: &env, out: &out, deliver: &deliver, now: fixture.now };
        let result = super::run(&session, &command(args));
        let calls = api.calls().into_iter().map(|(method, path, body)| (method.as_str().to_owned(), path, body));
        Outcome { result, calls: calls.collect(), printed: printed.into_inner(), delivered: delivered.into_inner() }
    }

    pub fn scratch(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!("ht-agent-{name}-{}", std::process::id()));
        fs::remove_dir_all(&directory).ok();
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    pub fn get(path: &str) -> Sent {
        ("GET".into(), path.into(), None)
    }

    pub fn post(path: &str, body: Value) -> Sent {
        ("POST".into(), path.into(), Some(body))
    }
}
