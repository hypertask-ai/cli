use clap::{Args, Subcommand};
use ht_api::generated::ListProjectsQuery;
use ht_core::http::decode;
use ht_core::{Api, CliError, Method, Query};
use serde_json::Value;

use super::task::read::ticket_context;
use super::{render, usage};
use crate::CAPABILITIES;

const NO_FEATURES: &str =
    "live features are unavailable on this server (GET /api/mcp/features returned 404); update the server";
const UNUSABLE: &str = "the server returned a response the CLI could not use";

#[derive(Args, Debug)]
pub struct ContextArgs {
    #[arg(value_name = "ticket-or-id")]
    ticket: Option<String>,
    #[arg(long, value_name = "id", help = "Expected project ID when a ticket is given")]
    project: Option<String>,
    #[arg(long, help = "Return a shorter recent-comment subset when a ticket is given")]
    summary: bool,
}

#[derive(Subcommand, Debug)]
pub enum TeamsCommand {
    #[command(about = "List teams available to the current user")]
    List,
}

#[derive(Args, Debug)]
pub struct PresenceArgs {
    #[arg(value_name = "team-id", help = "Team ID")]
    team: String,
}

#[derive(Args, Debug)]
pub struct RawArgs {
    #[arg(value_name = "METHOD")]
    method: String,
    #[arg(value_name = "path")]
    route: String,
    #[arg(value_name = "body", allow_hyphen_values = true)]
    body: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum HelpCommand {
    #[command(about = "Show live product features")]
    Features,
}

pub fn raw(api: &dyn Api, args: &RawArgs) -> Result<Value, CliError> {
    let methods = [Method::Get, Method::Post, Method::Put, Method::Patch, Method::Delete];
    let method = methods.into_iter().find(|method| method.as_str().eq_ignore_ascii_case(&args.method));
    let method = method.ok_or_else(|| {
        usage(format!("invalid method: {}; valid methods: GET, POST, PUT, PATCH, DELETE", args.method))
    })?;
    let body = args.body.as_deref().map(serde_json::from_str::<Value>).transpose();
    let body = body.map_err(|err| usage(format!("the body is not JSON: {err}")))?;
    api.call(method, &args.route, body.as_ref())
}

pub fn features(api: &dyn Api, json: bool) -> Result<String, CliError> {
    let (status, body) = api.request(Method::Get, "/mcp/features", None)?;
    if status == 404 {
        return Err(CliError::NotFound(NO_FEATURES.into()).with_stderr(format!("hypertask: {NO_FEATURES}")));
    }
    let reply = decode(status, &body)?;
    if json {
        return Ok(render(&reply));
    }
    let invalid = || CliError::Server(UNUSABLE.into());
    let mut lines = [Vec::new(), Vec::new()];
    for row in reply["features"].as_array().ok_or_else(invalid)? {
        let key = row["key"].as_str().ok_or_else(invalid)?;
        let about = without_flag_notes(row["description"].as_str().ok_or_else(invalid)?);
        if is_ticket_slug(key) || about.is_empty() {
            continue;
        }
        let link = row["url"].as_str().map_or_else(String::new, |url| format!(" ({url})"));
        let name = row["name"].as_str().unwrap_or(key);
        lines[usize::from(!key.starts_with("core-"))].push(format!("{name}: {about}{link}"));
    }
    Ok(lines.concat().join("\n"))
}

fn is_ticket_slug(key: &str) -> bool {
    let number = key.split('-').nth(1).unwrap_or_default();
    !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
}

fn without_flag_notes(about: &str) -> String {
    let is_flag_note = |sentence: &str| sentence.starts_with("On ") || sentence.starts_with("Off ");
    let shown: String = about.split_inclusive(". ").filter(|sentence| !is_flag_note(sentence)).collect();
    shown.trim_end().to_owned()
}

pub fn context(api: &dyn Api, args: &ContextArgs) -> Result<Value, CliError> {
    if let Some(ticket) = &args.ticket {
        return ticket_context(api, ticket, args.project.as_deref(), args.summary);
    }
    if args.project.is_some() || args.summary {
        return Err(usage("a ticket is required with --project or --summary: hypertask context <ticket>"));
    }
    let mut context = api.get("/mcp/user/context")?;
    let mut boards = active_boards(api)?;
    let Some(fields) = context.as_object_mut() else { return Err(CliError::Server(UNUSABLE.into())) };
    let boards = boards.get_mut("projects").map(Value::take).ok_or_else(|| CliError::Server(UNUSABLE.into()))?;
    fields.insert("projects".into(), boards);
    let catalog = serde_json::from_str::<Value>(CAPABILITIES).unwrap_or_default();
    fields.insert("urlFormats".into(), catalog["urlFormats"].clone());
    Ok(context)
}

fn active_boards(api: &dyn Api) -> Result<Value, CliError> {
    let query =
        ListProjectsQuery { status: Some("Normal".to_owned()), limit: Some(100), ..ListProjectsQuery::default() };
    api.get(query.path().as_str())
}

pub fn teams(api: &dyn Api) -> Result<Value, CliError> {
    let mut context = api.get("/mcp/user/context")?;
    active_boards(api)?;
    context.get_mut("teams").map(Value::take).ok_or_else(|| CliError::Server(UNUSABLE.into()))
}

pub fn presence(api: &dyn Api, args: &PresenceArgs) -> Result<Value, CliError> {
    let mut path = Query::new("/mcp/agents/presence");
    path.add("team_id", &args.team);
    api.get(path.as_str())
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use serde_json::{Value, json};

    use super::TeamsCommand;
    use crate::commands::fake::FakeApi;
    use crate::{Cli, Command};

    fn run(input: &[&str], replies: &[(u16, &str)]) -> (FakeApi, Result<Value, ht_core::CliError>) {
        let api = FakeApi::new(replies);
        let result = match Cli::try_parse_from(input.iter().copied()).unwrap().command {
            Command::Context(args) => super::context(&api, &args),
            Command::Teams { command: TeamsCommand::List } => super::teams(&api),
            Command::Presence(args) => super::presence(&api, &args),
            Command::Raw(args) => super::raw(&api, &args),
            _ => panic!("not a meta command: {input:?}"),
        };
        (api, result)
    }

    #[test]
    fn context_merges_boards_and_url_formats_or_reads_a_ticket() {
        let user = r#"{"success":true,"user":{"displayName":"Verify Bot"},"teams":[]}"#;
        let boards = r#"{"projects":[{"id":1}]}"#;
        let (api, result) = run(&["hypertask", "context", "--json"], &[(200, user), (200, boards)]);
        let context = result.unwrap();
        assert_eq!(api.lines(), ["GET /mcp/user/context", "GET /mcp/projects?status=Normal&limit=100"]);
        assert_eq!(context["projects"], json!([{"id": 1}]));
        assert!(context["urlFormats"]["ticket"].is_string());
        let (_, odd) = run(&["hypertask", "context"], &[(200, "[]"), (200, "[]")]);
        assert_eq!(odd.unwrap_err().exit_code(), 7);
        let (_, boardless) = run(&["hypertask", "context"], &[(200, user), (200, "{}")]);
        assert_eq!(boardless.unwrap_err().exit_code(), 7);
        let found = r#"{"success":true,"tasks":[{"id":38870,"projectId":15,"ticketNumber":"HTPR-8409"}]}"#;
        let (api, result) = run(&["hypertask", "context", "HTPR-8409", "--summary"], &[(200, found)]);
        result.unwrap();
        assert_eq!(api.lines().last().unwrap(), "GET /mcp/tasks/context?task_id=38870&project_id=15&summary=true");
        for argv in [["hypertask", "context", "--summary"], ["hypertask", "context", "--project=15"]] {
            let (api, result) = run(&argv, &[]);
            assert_eq!(result.unwrap_err().exit_code(), 2);
            assert_eq!(api.lines(), [] as [String; 0]);
        }
    }

    #[test]
    fn raw_and_features_read_the_api() {
        let (api, result) = run(&["hypertask", "raw", "post", "/mcp/x", r#"{"a":1}"#], &[(200, r#"{"ok":1}"#)]);
        assert_eq!(result.unwrap(), json!({"ok": 1}));
        assert_eq!(api.calls()[0].2, Some(json!({"a": 1})));
        assert_eq!(run(&["hypertask", "raw", "HEAD", "/mcp/x"], &[]).1.unwrap_err().exit_code(), 2);
        let writes = json!({"key": "ai", "description": "Writes"});
        let reads = json!({"key": "core-inbox", "name": "Inbox", "url": "u", "description": "Reads"});
        let listed = json!({"features": [writes, reads]}).to_string();
        let text = super::features(&FakeApi::new(&[(200, listed.as_str())]), false).unwrap();
        assert_eq!(text, "Inbox: Reads (u)\nai: Writes");
        let about = "Adds a switch. Thinking starts off. Off keeps today's routing. Search stays. Off hides it.";
        let listed = json!({"features": [{"key": "ai", "description": about}]}).to_string();
        let features = |json: bool| super::features(&FakeApi::new(&[(200, listed.as_str())]), json).unwrap();
        assert_eq!(features(false), "ai: Adds a switch. Thinking starts off. Search stays.");
        assert!(features(true).contains(about));
        let gone = super::features(&FakeApi::new(&[(404, "{}")]), false).unwrap_err();
        assert_eq!((gone.exit_code(), gone.stdout()), (4, None));
    }

    #[test]
    fn features_never_show_internal_rollout_flags() {
        let row = |key: &str, name: &str, about: &str| json!({"key": key, "name": name, "description": about});
        let lease = "Manager agents must show proof of the current manager lease before they can switch a flag.";
        let listed = json!({"features": [
            row("yper4-801-manager-lease-flag-switch", "yper4 801 manager lease flag switch", lease),
            row("htpr-9625-agents-join-boards", "agents join boards", "On lets an agent add itself. Off keeps it out."),
            row("hyfa-12-probe", "probe", "Daily funnel probe."),
            row("hyci-210-runner", "runner", "Runner rollout."),
            row("switches", "Switches", "On lets an agent join. Off keeps the refusal."),
            row("chat", "Chat", "Answers questions. On lets an agent join. Off hides it."),
            row("core-inbox", "Inbox", "Read and manage your notifications."),
        ]})
        .to_string();
        let features = |json: bool| super::features(&FakeApi::new(&[(200, listed.as_str())]), json).unwrap();
        assert_eq!(features(false), "Inbox: Read and manage your notifications.\nChat: Answers questions.");
        assert!(features(true).contains("yper4-801-manager-lease-flag-switch"));
    }

    #[test]
    fn teams_and_presence_read_their_routes() {
        let user = r#"{"success":true,"teams":[{"id":"t1","name":"Core"}]}"#;
        let (api, result) = run(&["hypertask", "team", "list"], &[(200, user), (200, r#"{"projects":[]}"#)]);
        assert_eq!(result.unwrap(), json!([{"id": "t1", "name": "Core"}]));
        assert_eq!(api.lines(), ["GET /mcp/user/context", "GET /mcp/projects?status=Normal&limit=100"]);
        let (_, result) = run(&["hypertask", "teams", "list"], &[(200, r#"{"success":true}"#)]);
        assert_eq!(result.unwrap_err().exit_code(), 7);
        let (api, result) = run(&["hypertask", "presence", "team/1"], &[(200, r#"{"agents":[]}"#)]);
        assert_eq!(result.unwrap(), json!({"agents": []}));
        assert_eq!(api.lines(), ["GET /mcp/agents/presence?team_id=team%2F1"]);
        assert!(Cli::try_parse_from(["hypertask", "presence"]).is_err());
    }
}
