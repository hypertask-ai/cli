use clap::{Args, Subcommand};
use ht_api::tasks::Patch;
use ht_core::http::serde::Serialize;
use ht_core::{Api, CliError, Query};
use serde_json::Value;

use super::task::positive_id;
use super::{confirm, idempotency, option_list};

#[derive(Default, Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct WebhookRequest<'a> {
    action: &'a str,
    agent_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<&'a str>,
    #[serde(skip_serializing_if = "Patch::is_keep")]
    project_id: Patch<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    events: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    active: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    delivery_id: Option<&'a str>,
}

#[derive(Subcommand, Debug)]
pub enum WebhookCommand {
    #[command(about = "Show configuration, contract, and recent deliveries")]
    Get(AgentArg),
    #[command(about = "Create or update an agent webhook")]
    Configure(ConfigureArgs),
    #[command(about = "Queue a real signed webhook.test delivery")]
    Test(AgentArg),
    #[command(about = "Replay one delivery with a new delivery ID")]
    Replay(ReplayArgs),
    #[command(about = "Rotate and print the signing secret once")]
    RotateSecret(AgentArg),
    #[command(about = "Delete the webhook and delivery history")]
    Delete(DeleteArgs),
}

#[derive(Args, Debug)]
pub struct AgentArg {
    #[arg(long, value_name = "agent_id", help = "Owned agent UUID; defaults to self for an agent token")]
    agent: Option<String>,
}

impl AgentArg {
    fn id(&self) -> &str {
        self.agent.as_deref().unwrap_or("self")
    }
}

#[derive(Args, Debug)]
pub struct ConfigureArgs {
    #[command(flatten)]
    agent: AgentArg,
    #[arg(long, value_name = "https_url", help = "Public HTTPS receiver URL")]
    url: Option<String>,
    #[arg(long, value_name = "id", help = "Limit delivery to one board")]
    project: Option<String>,
    #[arg(long, help = "Remove the board filter")]
    all_boards: bool,
    #[arg(long, value_name = "name", help = "Event name (repeatable)")]
    event: Vec<String>,
    #[arg(long, help = "Enable delivery")]
    enabled: bool,
    #[arg(long, help = "Disable delivery")]
    disabled: bool,
}

#[derive(Args, Debug)]
pub struct ReplayArgs {
    #[arg(value_name = "delivery-id")]
    delivery: String,
    #[command(flatten)]
    agent: AgentArg,
}

#[derive(Args, Debug)]
pub struct DeleteArgs {
    #[command(flatten)]
    agent: AgentArg,
    #[arg(long, help = "Confirm permanent deletion")]
    confirm: bool,
}

pub fn run(api: &dyn Api, command: &WebhookCommand) -> Result<Value, CliError> {
    match command {
        WebhookCommand::Get(args) => api.get(&agent_path(args)),
        WebhookCommand::Delete(args) => {
            confirm(args.confirm)?;
            api.delete(&agent_path(&args.agent))
        }
        WebhookCommand::Configure(args) => idempotency::create(api, "/mcp/webhooks", &configure_body(args)?),
        WebhookCommand::Test(args) => post(api, &action("test", args)),
        WebhookCommand::RotateSecret(args) => post(api, &action("rotate", args)),
        WebhookCommand::Replay(args) => {
            post(api, &WebhookRequest { delivery_id: Some(&args.delivery), ..action("replay", &args.agent) })
        }
    }
}

fn agent_path(agent: &AgentArg) -> String {
    let mut path = Query::new("/mcp/webhooks");
    path.add("agent_id", agent.id());
    path.as_str().to_owned()
}

fn action<'a>(name: &'a str, agent: &'a AgentArg) -> WebhookRequest<'a> {
    WebhookRequest { action: name, agent_id: agent.id(), ..WebhookRequest::default() }
}

fn configure_body(args: &ConfigureArgs) -> Result<Value, CliError> {
    let project = args.project.as_deref().filter(|_| !args.all_boards).map(|id| positive_id(id, "project"));
    ht_api::body(&WebhookRequest {
        url: args.url.as_deref(),
        project_id: if args.all_boards { Patch::Clear } else { Patch::set_if(project.transpose()?) },
        events: option_list(&args.event),
        active: if args.disabled { Some(false) } else { args.enabled.then_some(true) },
        ..action("configure", &args.agent)
    })
}

fn post(api: &dyn Api, request: &WebhookRequest) -> Result<Value, CliError> {
    api.post("/mcp/webhooks", Some(&ht_api::body(request)?))
}

#[cfg(test)]
mod tests {
    use ht_core::{CliError, Method};
    use serde_json::{Value, json};

    use crate::Command;
    use crate::commands::fake::{self, Call, FakeApi};

    fn run(args: &[&str]) -> (Result<Value, CliError>, Vec<Call>) {
        let api = FakeApi::new(&[]);
        let Command::Webhook { command } = fake::command(&[&["webhooks"][..], args].concat()) else {
            panic!("{args:?}")
        };
        (super::run(&api, &command), api.calls())
    }

    fn sent(args: &[&str]) -> Call {
        let (result, mut calls) = run(args);
        result.unwrap();
        calls.remove(0)
    }

    fn posted(body: Value) -> Call {
        (Method::Post, "/mcp/webhooks".into(), Some(body))
    }

    #[test]
    fn get_and_delete_name_the_agent_in_the_query() {
        assert_eq!(sent(&["get"]), (Method::Get, "/mcp/webhooks?agent_id=self".into(), None));
        let delete = sent(&["delete", "--agent", "agent-1", "--confirm"]);
        assert_eq!(delete, (Method::Delete, "/mcp/webhooks?agent_id=agent-1".into(), None));
    }

    #[test]
    fn configure_sends_the_board_events_and_state() {
        let args = ["configure", "--url", "https://x.test/hook", "--project", "15", "--event", "a,b", "--event", "c"];
        let body = json!({"action": "configure", "agent_id": "self", "url": "https://x.test/hook", "project_id": 15});
        let mut want = posted(body);
        want.2.as_mut().unwrap()["events"] = json!(["a", "b", "c"]);
        assert_eq!(sent(&args), want);
        let both = sent(&["configure", "--agent", "a1", "--all-boards", "--project", "15", "--enabled", "--disabled"]);
        assert_eq!(both, posted(json!({"action": "configure", "agent_id": "a1", "project_id": null, "active": false})));
    }

    #[test]
    fn actions_post_their_names() {
        assert_eq!(sent(&["test"]), posted(json!({"action": "test", "agent_id": "self"})));
        assert_eq!(sent(&["rotate-secret", "--agent", "a1"]), posted(json!({"action": "rotate", "agent_id": "a1"})));
        let replay = sent(&["replay", "d-9", "--agent", "a1"]);
        assert_eq!(replay, posted(json!({"action": "replay", "agent_id": "a1", "delivery_id": "d-9"})));
        let wire = |args: &str| sent(&args.split(' ').collect::<Vec<_>>()).2.unwrap().to_string();
        assert_eq!(wire("configure"), r#"{"action":"configure","agent_id":"self"}"#);
        let full = r#"{"action":"configure","agent_id":"self","url":"u","project_id":15,"events":["a"],"active":true}"#;
        assert_eq!(wire("configure --url u --project 15 --event a --enabled"), full);
    }

    #[test]
    fn unsafe_input_is_refused_before_http() {
        for args in [&["delete"][..], &["configure", "--project", "x"][..]] {
            let (result, calls) = run(args);
            assert_eq!((result.unwrap_err().exit_code(), calls.len()), (2, 0), "{args:?}");
        }
        assert!(fake::rejected(&["webhook", "replay"]) && fake::rejected(&["webhook", "list"]));
    }
}
