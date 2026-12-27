pub mod setup;

use std::collections::HashSet;

use clap::{Args, Subcommand};
use ht_core::http::serde::Serialize;
use ht_core::ids::AgentId;
use ht_core::{Api, CliError, Config, Method, Query, SecretToken};
use serde_json::Value;

use super::task::positive_id;
use super::webhook::{self, WebhookCommand};
use super::{LazyClient, ListArgs, missing, option_list, render, usage};
use setup::SetupArgs;

const SETUP_ABOUT: &str =
    "Create an agent, save its token to CLI config, verify sign-in, and print the ready name, ID, and boards";

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
pub struct CreateAgentRequest<'a> {
    pub display_name: &'a str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub project_ids: Vec<i64>,
    pub role: &'a str,
}

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
pub struct RevokeAgentRequest<'a> {
    pub agent_id: &'a str,
}

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde", untagged)]
enum UpdateAgentRequest<'a> {
    Name { display_name: &'a str },
    Visibility { visibility: &'a str },
}

#[derive(Subcommand, Debug)]
pub enum AgentsCommand {
    #[command(flatten)]
    Manage(ManageCommand),
    #[command(about = SETUP_ABOUT)]
    Setup(Box<SetupArgs>),
    #[command(alias = "webhooks", about = "Manage signed mention and assignment webhooks for an agent")]
    Webhook {
        #[command(subcommand)]
        command: WebhookCommand,
    },
}

#[derive(Subcommand, Debug)]
pub enum ManageCommand {
    #[command(about = "List managed agents")]
    List(ListAgentsArgs),
    #[command(about = "Show one managed agent's mission text, boards, created_at, and revoked state")]
    Get(GetArgs),
    #[command(about = "Create an agent and print its bearer token once")]
    Create(CreateArgs),
    #[command(about = "Rename an agent, change visibility, or add/remove it from projects")]
    Update(Box<UpdateArgs>),
    #[command(about = "Revoke an agent and invalidate its bearer token")]
    Revoke(IdArgs),
    #[command(about = "Archive an agent from normal agent lists")]
    Archive(IdArgs),
    #[command(about = "Permanently delete a managed agent")]
    Delete(DeleteArgs),
    #[command(about = "Rename an agent")]
    Rename(RenameArgs),
    #[command(name = "rotate-token", about = "Rotate an agent bearer token and print the replacement once")]
    RotateToken(IdArgs),
}

#[derive(Args, Debug)]
pub struct KeyArg {
    #[arg(long = "management-key", value_name = "htmk", help = "Management key for this request")]
    management_key: Option<SecretToken>,
}

#[derive(Args, Debug)]
pub struct ListAgentsArgs {
    #[command(flatten)]
    list: ListArgs,
    #[command(flatten)]
    key: KeyArg,
}

#[derive(Args, Debug)]
pub struct GetArgs {
    #[arg(value_name = "id", help = "Agent ID")]
    positional: Option<String>,
    #[arg(long, value_name = "agent_id", help = "Agent ID")]
    id: Option<String>,
    #[command(flatten)]
    key: KeyArg,
}

#[derive(Args, Debug)]
pub struct CreateArgs {
    #[arg(long, value_name = "display_name", help = "Agent display name")]
    name: String,
    #[arg(long, value_name = "id", help = "Project ID (repeatable)")]
    project: Vec<String>,
    #[arg(long, value_name = "role", default_value = "write", help = "Agent role")]
    role: String,
    #[command(flatten)]
    key: KeyArg,
}

#[derive(Args, Debug)]
pub struct UpdateArgs {
    #[arg(long, value_name = "agent_id", help = "Agent ID")]
    id: String,
    #[arg(long, value_name = "display_name", help = "New agent display name; the only change allowed when set")]
    name: Option<String>,
    #[arg(
        long = "add-project",
        value_name = "id",
        help = "Project ID to add (repeatable). An agent on a board can invite another agent by uuid."
    )]
    add_project: Vec<String>,
    #[arg(long = "remove-project", value_name = "id", help = "Project ID to remove (repeatable)")]
    remove_project: Vec<String>,
    #[arg(long, value_name = "TEAM|PRIVATE", help = "Agent visibility; the only change allowed per request")]
    visibility: Option<String>,
    #[command(flatten)]
    key: KeyArg,
}

#[derive(Args, Debug)]
pub struct IdArgs {
    #[arg(long, value_name = "agent_id", help = "Agent ID")]
    id: String,
    #[command(flatten)]
    key: KeyArg,
}

#[derive(Args, Debug)]
pub struct DeleteArgs {
    #[command(flatten)]
    target: IdArgs,
    #[arg(long, help = "Confirm permanent deletion")]
    confirm: bool,
}

#[derive(Args, Debug)]
pub struct RenameArgs {
    #[arg(long, value_name = "agent_id", help = "Agent ID")]
    id: String,
    #[arg(long, value_name = "display_name", help = "New agent display name")]
    name: String,
    #[command(flatten)]
    key: KeyArg,
}

impl ManageCommand {
    fn key(&self) -> Option<&SecretToken> {
        let key = match self {
            Self::List(args) => &args.key,
            Self::Get(args) => &args.key,
            Self::Create(args) => &args.key,
            Self::Update(args) => &args.key,
            Self::Revoke(args) | Self::Archive(args) | Self::RotateToken(args) => &args.key,
            Self::Delete(args) => &args.target.key,
            Self::Rename(args) => &args.key,
        };
        key.management_key.as_ref()
    }
}

/// Both lists are always sent, even when empty.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct ProjectChanges {
    #[serde(rename = "add_project_ids")]
    add: Vec<i64>,
    #[serde(rename = "remove_project_ids")]
    remove: Vec<i64>,
}

pub fn run(config: &Config, command: &AgentsCommand, api_url_flag: Option<&str>) -> Result<String, CliError> {
    match command {
        AgentsCommand::Manage(command) => {
            manage(&LazyClient::management(config, command.key()), command).map(|reply| render(&reply))
        }
        AgentsCommand::Setup(args) => setup::run(config, args, api_url_flag),
        AgentsCommand::Webhook { command } => {
            webhook::run(&LazyClient::new(config), command).map(|reply| render(&reply))
        }
    }
}

pub fn manage(api: &dyn Api, command: &ManageCommand) -> Result<Value, CliError> {
    match command {
        ManageCommand::List(args) => {
            let mut path = Query::new("/mcp/admin/agents");
            args.list.apply(&mut path)?;
            api.get(path.as_str())
        }
        ManageCommand::Get(args) => {
            let id = args.id.as_deref().or(args.positional.as_deref());
            api.get(&agent_path(id.ok_or_else(|| missing("id (or --id <agent_id>)"))?)?)
        }
        ManageCommand::Create(args) => {
            let project_ids = integers(&option_list(&args.project))?;
            let request = CreateAgentRequest { display_name: &args.name, project_ids, role: &args.role };
            api.post("/mcp/admin/agents", Some(&ht_api::body(&request)?))
        }
        ManageCommand::Update(args) => update(api, args),
        ManageCommand::Revoke(args) => {
            let request = RevokeAgentRequest { agent_id: &args.id };
            api.call(Method::Delete, "/mcp/admin/agents", Some(&ht_api::body(&request)?))
        }
        ManageCommand::Archive(args) => api.post(&format!("{}/archive", agent_path(&args.id)?), None),
        ManageCommand::Delete(args) => {
            if !args.confirm {
                return Err(usage("deleting an agent is permanent and needs --confirm"));
            }
            api.delete(&agent_path(&args.target.id)?)
        }
        ManageCommand::Rename(args) => {
            let request = UpdateAgentRequest::Name { display_name: &args.name };
            api.patch(&agent_path(&args.id)?, &ht_api::body(&request)?)
        }
        ManageCommand::RotateToken(args) => {
            let id = AgentId::parse(&args.id)?;
            api.post(&format!("/mcp/admin/agents/{}/token", id.get()), None)
        }
    }
}

fn update(api: &dyn Api, args: &UpdateArgs) -> Result<Value, CliError> {
    let path = agent_path(&args.id)?;
    let adds = option_list(&args.add_project);
    let removes = option_list(&args.remove_project);
    let membership = !adds.is_empty() || !removes.is_empty();
    if let Some(visibility) = &args.visibility {
        if args.name.is_some() {
            return Err(usage("--visibility cannot be combined with --name; run two commands"));
        }
        if membership {
            return Err(usage("--visibility cannot be combined with --add-project/--remove-project; run two commands"));
        }
        if visibility != "TEAM" && visibility != "PRIVATE" {
            return Err(usage("--visibility must be TEAM or PRIVATE"));
        }
        return api.patch(&path, &ht_api::body(&UpdateAgentRequest::Visibility { visibility })?);
    }
    if let Some(name) = &args.name {
        if membership {
            return Err(usage("--name cannot be combined with --add-project/--remove-project; run two commands"));
        }
        return api.patch(&path, &ht_api::body(&UpdateAgentRequest::Name { display_name: name })?);
    }
    let changes = project_changes(&adds, &removes)?;
    api.patch(&path, &ht_api::body(&changes)?)
}

fn project_changes(adds: &[String], removes: &[String]) -> Result<ProjectChanges, CliError> {
    if adds.is_empty() && removes.is_empty() {
        return Err(missing("--add-project, --remove-project, --name or --visibility"));
    }
    let add = unique_ids(adds, "--add-project")?;
    let remove = unique_ids(removes, "--remove-project")?;
    if add.iter().any(|id| remove.contains(id)) {
        return Err(usage("a project cannot be added and removed in the same command"));
    }
    Ok(ProjectChanges { add, remove })
}

fn unique_ids(inputs: &[String], label: &str) -> Result<Vec<i64>, CliError> {
    let mut ids = inputs.iter().map(|input| positive_id(input, label)).collect::<Result<Vec<_>, _>>()?;
    let mut seen = HashSet::new();
    ids.retain(|id| seen.insert(*id));
    Ok(ids)
}

fn integers(values: &[String]) -> Result<Vec<i64>, CliError> {
    values
        .iter()
        .map(|value| value.parse().map_err(|_| usage(format!("invalid integer for --project: {value}"))))
        .collect()
}

fn agent_path(id: &str) -> Result<String, CliError> {
    Ok(format!("/mcp/agents/{}", AgentId::parse(id)?.get()))
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use ht_core::{Config, SecretToken};
    use serde_json::{Value, json};

    use super::{AgentsCommand, ProjectChanges, manage, project_changes};
    use crate::commands::fake::FakeApi;
    use crate::commands::management_key;
    use crate::{Cli, Command};

    type Sent = (String, String, Option<Value>);

    fn run(args: &[&str]) -> (Result<Value, u8>, Vec<Sent>) {
        let full = [&["hypertask", "agents"][..], args].concat();
        let Command::Agents { command } = Cli::try_parse_from(full).unwrap().command else { panic!("{args:?}") };
        let AgentsCommand::Manage(command) = command else { panic!("{args:?}") };
        let api = FakeApi::new(&[]);
        let result = manage(&api, &command).map_err(|error| error.exit_code());
        let sent = api.calls().into_iter().map(|(method, path, body)| (method.as_str().to_owned(), path, body));
        (result, sent.collect())
    }

    fn last(args: &[&str]) -> Sent {
        let (result, mut calls) = run(args);
        result.unwrap();
        calls.pop().unwrap()
    }

    fn refused(args: &[&str]) -> (u8, usize) {
        let (result, calls) = run(args);
        (result.unwrap_err(), calls.len())
    }

    fn sent(method: &str, path: &str, body: Option<Value>) -> Sent {
        (method.into(), path.into(), body)
    }

    #[test]
    fn list_get_and_rotate_use_the_admin_and_owned_agent_routes() {
        let list = last(&["list", "--management-key", "test-key", "--limit", "3"]);
        assert_eq!(list, sent("GET", "/mcp/admin/agents?limit=3", None));
        let id = "a0e75f8c-9080-47bd-b09a-71c55bd34a87";
        let path = format!("/mcp/agents/{id}");
        assert_eq!(last(&["get", "--id", id]), sent("GET", &path, None));
        assert_eq!(last(&["get", id]), sent("GET", &path, None));
        assert_eq!(refused(&["get"]), (2, 0));
        let rotate = last(&["rotate-token", "--id", "existing-agent", "--management-key", "owner-key"]);
        assert_eq!(rotate, sent("POST", "/mcp/admin/agents/existing-agent/token", None));
        assert_eq!(refused(&["get", "../admin"]), (2, 0));
    }

    #[test]
    fn create_revoke_archive_delete_and_rename_send_their_bodies() {
        let create = last(&["create", "--name", "Ops", "--project", "15,42"]);
        let body = json!({"display_name": "Ops", "project_ids": [15, 42], "role": "write"});
        let wire = r#"{"display_name":"Ops","project_ids":[15,42],"role":"write"}"#;
        assert_eq!(create.2.as_ref().unwrap().to_string(), wire);
        assert_eq!(create, sent("POST", "/mcp/admin/agents", Some(body)));
        let reader = last(&["create", "--name", "Ops", "--role", "read"]);
        assert_eq!(reader.2, Some(json!({"display_name": "Ops", "role": "read"})));
        assert_eq!(refused(&["create", "--name", "Ops", "--project", "x"]), (2, 0));
        let revoke = last(&["revoke", "--id", "agent-1"]);
        assert_eq!(revoke, sent("DELETE", "/mcp/admin/agents", Some(json!({"agent_id": "agent-1"}))));
        assert_eq!(last(&["archive", "--id", "agent-1"]), sent("POST", "/mcp/agents/agent-1/archive", None));
        assert_eq!(refused(&["delete", "--id", "agent-1"]), (2, 0));
        assert_eq!(last(&["delete", "--id", "agent-1", "--confirm"]), sent("DELETE", "/mcp/agents/agent-1", None));
        let rename = last(&["rename", "--id", "agent-1", "--name", "New"]);
        assert_eq!(rename, sent("PATCH", "/mcp/agents/agent-1", Some(json!({"display_name": "New"}))));
    }

    #[test]
    fn update_sends_one_kind_of_change_per_request() {
        let path = "/mcp/agents/agent-1";
        for visibility in ["TEAM", "PRIVATE"] {
            let update = last(&["update", "--id", "agent-1", "--visibility", visibility]);
            assert_eq!(update, sent("PATCH", path, Some(json!({"visibility": visibility}))));
        }
        let rename = last(&["update", "--id", "agent-1", "--name", "Ops Script"]);
        assert_eq!(rename, sent("PATCH", path, Some(json!({"display_name": "Ops Script"}))));
        let boards = last(&["update", "--id", "agent-1", "--add-project", "339,0339", "--add-project", "42"]);
        assert_eq!(boards.2, Some(json!({"add_project_ids": [339, 42], "remove_project_ids": []})));
        assert_eq!(boards.2.unwrap().to_string(), r#"{"add_project_ids":[339,42],"remove_project_ids":[]}"#);
        let mixed = [
            &["--visibility", "TEAM", "--add-project", "15"][..],
            &["--visibility", "PUBLIC"],
            &["--visibility", "TEAM", "--name", "Ops Script"],
            &["--name", "Ops Script", "--add-project", "15"],
            &["--add-project", "339", "--remove-project", "0339"],
            &["--add-project", "0"],
            &[],
        ];
        for flags in mixed {
            assert_eq!(refused(&[&["update", "--id", "agent-1"][..], flags].concat()), (2, 0), "{flags:?}");
        }
    }

    #[test]
    fn project_changes_normalize_ids() {
        let adds = ["339".to_owned(), "0339".to_owned(), "42".to_owned()];
        let changes = project_changes(&adds, &["2312".to_owned()]).unwrap();
        assert_eq!(changes, ProjectChanges { add: vec![339, 42], remove: vec![2312] });
        assert_eq!(project_changes(&[], &[]).unwrap_err().exit_code(), 2);
    }

    #[test]
    fn the_management_key_flag_beats_the_saved_key() {
        let saved = r#"{"token":"user-token","managementKey":"htmk_saved"}"#;
        let config = Config::resolve(&serde_json::from_str(saved).unwrap(), &|_| None, None, None);
        let flag = SecretToken::from("htmk_flag".to_owned());
        let chosen = |flag: Option<&SecretToken>| management_key(&config, flag).map(|key| key.expose().to_owned());
        assert_eq!(chosen(Some(&flag)).as_deref(), Some("htmk_flag"));
        assert_eq!(chosen(None).as_deref(), Some("htmk_saved"));
        assert_eq!(chosen(Some(&SecretToken::from(String::new()))).as_deref(), Some("htmk_saved"));
        let bare = Config::resolve(&Value::Null, &|_| None, Some("user-token".into()), None);
        assert!(management_key(&bare, None).is_none());
        let parsed = Cli::try_parse_from(["hypertask", "agents", "list", "--management-key", "htmk_secret"]).unwrap();
        let Command::Agents { command } = parsed.command else { panic!() };
        assert!(!format!("{command:?}").contains("htmk_secret"));
    }
}
