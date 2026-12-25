use std::cmp::Ordering;
use std::time::Duration;

use clap::{Args, Subcommand};
use ht_core::http::{decode, send_once};
use ht_core::{Api, CliError, Method, Query};
use serde_json::{Value, json};

use super::task::read::ticket_context;
use super::{render, usage};
use crate::CAPABILITIES;

const PROJECTS: &str = "/mcp/projects?status=Normal&limit=100";
const RELEASES: &str = "https://api.github.com/repos/hypertask-ai/cli/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/hypertask-ai/cli/releases/latest";
const INSTALL: &str = "curl -fsSL https://raw.githubusercontent.com/hypertask-ai/cli/main/scripts/install.sh | bash";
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
        let about = row["description"].as_str().ok_or_else(invalid)?;
        let link = row["url"].as_str().map_or_else(String::new, |url| format!(" ({url})"));
        let name = row["name"].as_str().unwrap_or(key);
        lines[usize::from(!key.starts_with("core-"))].push(format!("{name}: {about}{link}"));
    }
    Ok(lines.concat().join("\n"))
}

pub fn context(api: &dyn Api, args: &ContextArgs) -> Result<Value, CliError> {
    if let Some(ticket) = &args.ticket {
        return ticket_context(api, ticket, args.project.as_deref(), args.summary);
    }
    if args.project.is_some() || args.summary {
        return Err(usage("a ticket is required with --project or --summary: hypertask context <ticket>"));
    }
    let mut context = api.get("/mcp/user/context")?;
    let mut boards = api.get(PROJECTS)?;
    let Some(fields) = context.as_object_mut() else { return Err(CliError::Server(UNUSABLE.into())) };
    let boards = boards.get_mut("projects").map(Value::take).ok_or_else(|| CliError::Server(UNUSABLE.into()))?;
    fields.insert("projects".into(), boards);
    let catalog = serde_json::from_str::<Value>(CAPABILITIES).unwrap_or_default();
    fields.insert("urlFormats".into(), catalog["urlFormats"].clone());
    Ok(context)
}

pub fn teams(api: &dyn Api) -> Result<Value, CliError> {
    let mut context = api.get("/mcp/user/context")?;
    api.get(PROJECTS)?;
    context.get_mut("teams").map(Value::take).ok_or_else(|| CliError::Server(UNUSABLE.into()))
}

pub fn presence(api: &dyn Api, args: &PresenceArgs) -> Result<Value, CliError> {
    let mut path = Query::new("/mcp/agents/presence");
    path.add("team_id", &args.team);
    api.get(path.as_str())
}

pub fn update() -> Result<Value, CliError> {
    let agent = format!("hypertask/{}", env!("CARGO_PKG_VERSION"));
    let headers = [("User-Agent", agent.as_str()), ("Accept", "application/vnd.github+json")];
    let (status, body) = send_once(RELEASES, &headers, None, Duration::from_secs(60))?;
    if !(200..300).contains(&status) {
        let failed = format!("the server could not complete the command (HTTP {status} from GitHub)");
        return Err(CliError::Server(failed));
    }
    update_result(&body, env!("CARGO_PKG_VERSION"))
}

fn update_result(body: &str, current: &str) -> Result<Value, CliError> {
    let invalid = || CliError::Server(UNUSABLE.into());
    let release: Value = serde_json::from_str(body).map_err(|_| invalid())?;
    let latest = release["tag_name"].as_str().and_then(|tag| tag.strip_prefix('v')).ok_or_else(invalid)?;
    let (next, next_pre) = version(latest).ok_or_else(invalid)?;
    let (now, now_pre) = version(current).ok_or_else(invalid)?;
    let available = now.cmp(&next).then_with(|| prerelease(now_pre, next_pre)) == Ordering::Less;
    let mut result = json!({"current": current, "latest": latest, "available": available});
    result["message"] = (if available { "Update available" } else { "Up to date" }).into();
    result["url"] = RELEASE_PAGE.into();
    result["command"] = INSTALL.into();
    Ok(result)
}

fn digits(text: &str) -> Option<u64> {
    text.parse().ok().filter(|_| text.bytes().all(|byte| byte.is_ascii_digit()))
}

fn version(text: &str) -> Option<([u64; 3], Option<&str>)> {
    let text = text.split_once('+').map_or(text, |(version, _)| version);
    let (core, pre) = text.split_once('-').map_or((text, None), |(core, pre)| (core, Some(pre)));
    let numbers: Vec<u64> = core.split('.').map(digits).collect::<Option<_>>()?;
    let &[major, minor, patch] = numbers.as_slice() else { return None };
    if pre.is_some_and(|pre| pre.split('.').any(str::is_empty)) {
        return None;
    }
    Some(([major, minor, patch], pre))
}

fn prerelease(left: Option<&str>, right: Option<&str>) -> Ordering {
    let rank = |part: &str| digits(part).map_or((true, 0, part.to_owned()), |number| (false, number, String::new()));
    match (left, right) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(left), Some(right)) => left.split('.').map(rank).cmp(right.split('.').map(rank)),
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use serde_json::{Value, json};

    use super::{TeamsCommand, update_result, version};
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
        assert_eq!(boardless.unwrap_err().process_code(), 4);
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
        let gone = super::features(&FakeApi::new(&[(404, "{}")]), false).unwrap_err();
        assert_eq!((gone.process_code(), gone.stdout()), (4, None));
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

    #[test]
    fn update_compares_published_releases_to_this_version() {
        let current = env!("CARGO_PKG_VERSION");
        let same = format!("v{current}");
        for (tag, available) in [("v99.0.0", true), (same.as_str(), false), ("v0.2.15", false)] {
            let result = update_result(&format!(r#"{{"tag_name":"{tag}"}}"#), current).unwrap();
            assert_eq!(result["available"], available, "{tag}");
            assert_eq!(result["current"], current);
            assert_eq!(result["url"], "https://github.com/hypertask-ai/cli/releases/latest");
        }
        let result = update_result(r#"{"tag_name":"v1.0.0"}"#, "0.9.9").unwrap();
        let keys: Vec<&str> = result.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["current", "latest", "available", "message", "url", "command"]);
        assert_eq!(update_result(r#"{"tag_name":"not-a-release"}"#, current).unwrap_err().exit_code(), 7);
        assert_eq!(update_result(r#"{"tag_name":"v1.2"}"#, current).unwrap_err().exit_code(), 7);
        let newer = |now: &str, next: &str| {
            let release = format!(r#"{{"tag_name":"v{next}"}}"#);
            update_result(&release, now).unwrap()["available"].as_bool().unwrap()
        };
        assert!(newer("1.0.0-beta.2", "1.0.0-beta.11") && newer("1.0.0-alpha", "1.0.0"));
        assert!(newer("1.0.0-alpha.1", "1.0.0-alpha.beta"));
        assert!(!newer("1.0.0", "1.0.0-rc.1") && !newer("1.0.0+build.1", "1.0.0+build.2"));
        assert!(version("1.2.3-").is_none() && version("01.2.x").is_none());
    }
}
