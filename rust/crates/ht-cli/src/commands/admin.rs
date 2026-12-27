use clap::{Args, Subcommand};
use ht_api::generated::{CreateKeyRequest, MintTokenRequest, RevokeKeyRequest, RevokeTokenRequest};
use ht_core::query::encode;
use ht_core::{Api, CliError, Method, Query};
use serde_json::{Map, Value, json};

use super::task::positive_id;
use super::{ListArgs, confirm, idempotency, integer, option_list, usage};

#[derive(Subcommand, Debug)]
pub enum AdminCommand {
    #[command(about = "List, create, and revoke management keys")]
    Keys {
        #[command(subcommand)]
        command: KeysCommand,
    },
    #[command(about = "List, create, revoke, delete, and rotate managed agents")]
    Agents {
        #[command(subcommand)]
        command: AgentsCommand,
    },
    #[command(about = "Mint and revoke account MCP tokens")]
    Tokens {
        #[command(subcommand)]
        command: TokensCommand,
    },
    #[command(about = "Inspect OAuth connections")]
    Connections {
        #[command(subcommand)]
        command: ConnectionsCommand,
    },
}

#[derive(Subcommand, Debug)]
pub enum KeysCommand {
    #[command(about = "List management keys")]
    List,
    #[command(about = "Create a management key and print it once")]
    Create(KeyCreate),
    #[command(about = "Revoke a management key")]
    Revoke(KeyRevoke),
}

#[derive(Args, Debug)]
pub struct KeyCreate {
    #[arg(long, allow_hyphen_values = true, value_name = "name", help = "Management key name")]
    name: String,
    #[arg(long, value_name = "scope", help = "Key scope")]
    scope: Option<String>,
    #[arg(long, value_name = "n", help = "Expiry in days (1-365)")]
    expires_in_days: Option<String>,
}

#[derive(Args, Debug)]
pub struct KeyRevoke {
    #[arg(value_name = "keyId")]
    key: String,
}

#[derive(Subcommand, Debug)]
pub enum AgentsCommand {
    #[command(about = "List managed agents")]
    List(ListArgs),
    #[command(about = "Create an agent and print its bearer token once")]
    Create(AgentCreate),
    #[command(about = "Revoke an agent and invalidate its bearer token")]
    Revoke(AgentId),
    #[command(about = "Permanently delete a managed agent")]
    Delete(AgentDelete),
    #[command(about = "Rotate an agent bearer token and print the replacement once")]
    RotateToken(AgentId),
}

#[derive(Args, Debug)]
pub struct AgentCreate {
    #[arg(long, allow_hyphen_values = true, value_name = "display_name", help = "Agent display name")]
    name: String,
    #[arg(long, value_name = "id", help = "Project ID (repeatable)")]
    project: Vec<String>,
    #[arg(long, value_name = "role", help = "Agent role")]
    role: Option<String>,
}

#[derive(Args, Debug)]
pub struct AgentId {
    #[arg(long, value_name = "agent_id", help = "Agent ID")]
    id: String,
}

#[derive(Args, Debug)]
pub struct AgentDelete {
    #[command(flatten)]
    agent: AgentId,
    #[arg(long, help = "Confirm permanent deletion")]
    confirm: bool,
}

#[derive(Subcommand, Debug)]
pub enum TokensCommand {
    #[command(about = "Mint an account MCP token and print it once")]
    Mint(TokenMint),
    #[command(about = "Revoke one or all account MCP tokens")]
    Revoke(TokenRevoke),
}

#[derive(Args, Debug)]
pub struct TokenMint {
    #[arg(long, value_name = "n", help = "Expiry in days (1-365)")]
    expires_in_days: Option<String>,
}

#[derive(Args, Debug)]
pub struct TokenRevoke {
    #[arg(long, value_name = "jwt", help = "Signed account MCP token to revoke")]
    account_token: Option<String>,
    #[arg(long, help = "Revoke all account MCP tokens")]
    all: bool,
}

#[derive(Subcommand, Debug)]
pub enum ConnectionsCommand {
    #[command(about = "List OAuth connections")]
    List,
}

pub fn run(api: &dyn Api, command: &AdminCommand) -> Result<Value, CliError> {
    match command {
        AdminCommand::Keys { command } => keys(api, command),
        AdminCommand::Agents { command } => agents(api, command),
        AdminCommand::Tokens { command } => tokens(api, command),
        AdminCommand::Connections { command: ConnectionsCommand::List } => api.get("/mcp/admin/connections"),
    }
}

fn keys(api: &dyn Api, command: &KeysCommand) -> Result<Value, CliError> {
    match command {
        KeysCommand::List => api.get("/mcp/admin/keys"),
        KeysCommand::Create(args) => {
            let days = args.expires_in_days.as_deref();
            let request = CreateKeyRequest {
                name: args.name.clone(),
                scope: Some(args.scope.clone().unwrap_or_else(|| "management".to_owned())),
                expires_in_days: days.map(|days| positive_id(days, "expires-in-days")).transpose()?,
                team_id: None,
            };
            idempotency::create(api, "/mcp/admin/keys", &ht_api::body(&request)?)
        }
        KeysCommand::Revoke(args) => {
            let request = RevokeKeyRequest { key_id: args.key.clone() };
            api.call(Method::Delete, "/mcp/admin/keys", Some(&ht_api::body(&request)?))
        }
    }
}

fn agents(api: &dyn Api, command: &AgentsCommand) -> Result<Value, CliError> {
    match command {
        AgentsCommand::List(list) => {
            let mut path = Query::new("/mcp/admin/agents");
            list.apply(&mut path)?;
            api.get(path.as_str())
        }
        AgentsCommand::Create(args) => {
            let mut body = Map::new();
            body.insert("display_name".into(), args.name.clone().into());
            let projects = option_list(&args.project);
            let projects = projects.iter().map(|project| integer(project, "project")).collect::<Result<Vec<_>, _>>()?;
            if !projects.is_empty() {
                body.insert("project_ids".into(), projects.into());
            }
            body.insert("role".into(), args.role.as_deref().unwrap_or("write").into());
            api.post("/mcp/admin/agents", Some(&body.into()))
        }
        AgentsCommand::Revoke(args) => {
            api.call(Method::Delete, "/mcp/admin/agents", Some(&json!({"agent_id": args.id})))
        }
        AgentsCommand::Delete(args) => {
            confirm(args.confirm)?;
            api.delete(&agent_path(&args.agent.id))
        }
        AgentsCommand::RotateToken(args) => api.post(&format!("{}/token", agent_path(&args.id)), None),
    }
}

fn tokens(api: &dyn Api, command: &TokensCommand) -> Result<Value, CliError> {
    match command {
        TokensCommand::Mint(args) => {
            let days = positive_id(args.expires_in_days.as_deref().unwrap_or("30"), "expires-in-days")?;
            let request = MintTokenRequest { expires_in_days: Some(days) };
            api.post("/mcp/admin/tokens", Some(&ht_api::body(&request)?))
        }
        TokensCommand::Revoke(args) => {
            let request = match (&args.account_token, args.all) {
                (None, true) => RevokeTokenRequest { token: None, revoke_all: Some(true) },
                (Some(token), false) => RevokeTokenRequest { token: Some(token.clone()), revoke_all: None },
                _ => return Err(usage("name one account token with --account-token <jwt>, or pass --all")),
            };
            api.call(Method::Delete, "/mcp/admin/tokens", Some(&ht_api::body(&request)?))
        }
    }
}

fn agent_path(id: &str) -> String {
    format!("/mcp/agents/{}", encode(id))
}

#[cfg(test)]
mod tests {
    use ht_core::{CliError, Method};
    use serde_json::{Value, json};

    use crate::Command;
    use crate::commands::fake::{self, Call, FakeApi};

    fn run(args: &[&str]) -> (Result<Value, CliError>, Vec<Call>) {
        let api = FakeApi::new(&[]);
        let Command::Admin { command, .. } = fake::command(&[&["admin"][..], args].concat()) else {
            panic!("{args:?}")
        };
        (super::run(&api, &command), api.calls())
    }

    fn sent(args: &[&str]) -> Call {
        let (result, mut calls) = run(args);
        result.unwrap();
        calls.remove(0)
    }

    #[test]
    fn the_management_key_flag_reaches_every_leaf() {
        let flagged = fake::command(&["admin", "keys", "list", "--management-key", "htmk_1"]);
        let Command::Admin { management_key, .. } = flagged else { panic!("not admin") };
        assert_eq!(management_key.as_deref(), Some("htmk_1"));
        let Command::Admin { management_key, .. } = fake::command(&["admin", "connections", "list"]) else {
            panic!("not admin")
        };
        assert!(management_key.is_none());
    }

    #[test]
    fn keys_list_create_and_revoke() {
        assert_eq!(sent(&["keys", "list"]), (Method::Get, "/mcp/admin/keys".into(), None));
        let create = sent(&["keys", "create", "--name", "ci", "--expires-in-days", "30"]);
        let body = json!({"name": "ci", "scope": "management", "expiresInDays": 30});
        assert_eq!(create, (Method::Post, "/mcp/admin/keys".into(), Some(body)));
        let revoke = sent(&["keys", "revoke", "key-1"]);
        assert_eq!(revoke, (Method::Delete, "/mcp/admin/keys".into(), Some(json!({"keyId": "key-1"}))));
    }

    #[test]
    fn agents_use_the_owned_agent_routes() {
        let list = sent(&["agents", "list", "--query", "bot", "--limit", "5"]);
        assert_eq!(list, (Method::Get, "/mcp/admin/agents?query=bot&limit=5".into(), None));
        let create = sent(&["agents", "create", "--name", "Bot", "--project", "15,16", "--role", "read"]);
        let body = json!({"display_name": "Bot", "project_ids": [15, 16], "role": "read"});
        assert_eq!(create, (Method::Post, "/mcp/admin/agents".into(), Some(body)));
        let bare = sent(&["agents", "create", "--name", "Bot"]);
        assert_eq!(bare.2, Some(json!({"display_name": "Bot", "role": "write"})));
        let revoke = sent(&["agents", "revoke", "--id", "a1"]);
        assert_eq!(revoke, (Method::Delete, "/mcp/admin/agents".into(), Some(json!({"agent_id": "a1"}))));
        let delete = sent(&["agents", "delete", "--id", "a1", "--confirm"]);
        assert_eq!(delete, (Method::Delete, "/mcp/agents/a1".into(), None));
        let rotate = sent(&["agents", "rotate-token", "--id", "a1"]);
        assert_eq!(rotate, (Method::Post, "/mcp/agents/a1/token".into(), None));
    }

    #[test]
    fn tokens_and_connections() {
        let mint = sent(&["tokens", "mint"]);
        assert_eq!(mint, (Method::Post, "/mcp/admin/tokens".into(), Some(json!({"expires_in_days": 30}))));
        let all = sent(&["tokens", "revoke", "--all"]);
        assert_eq!(all, (Method::Delete, "/mcp/admin/tokens".into(), Some(json!({"revoke_all": true}))));
        assert_eq!(sent(&["tokens", "revoke", "--account-token", "e.y.j"]).2, Some(json!({"token": "e.y.j"})));
        assert_eq!(sent(&["connections", "list"]), (Method::Get, "/mcp/admin/connections".into(), None));
    }

    #[test]
    fn bad_input_is_refused_before_http() {
        let cases: [&[&str]; 6] = [
            &["keys", "create", "--name", "ci", "--expires-in-days", "0"],
            &["agents", "create", "--name", "Bot", "--project", "x"],
            &["agents", "delete", "--id", "a1"],
            &["tokens", "mint", "--expires-in-days", "0"],
            &["tokens", "revoke"],
            &["tokens", "revoke", "--all", "--account-token", "e.y.j"],
        ];
        for args in cases {
            let (result, calls) = run(args);
            assert_eq!((result.unwrap_err().exit_code(), calls.len()), (2, 0), "{args:?}");
        }
        assert!(fake::rejected(&["admin", "keys", "revoke"]) && fake::rejected(&["admin", "agents", "list", "--x"]));
    }
}
