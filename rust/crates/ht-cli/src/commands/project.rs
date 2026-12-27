//! `project`: list, show and edit boards, their members, playbook, instructions and GitHub links.
use std::path::PathBuf;

use clap::{Args, Subcommand};
use ht_api::generated::{ListProjectsQuery, UpdateInstructionsRequest, UpdateProjectRequest};
use ht_core::http::serde::Serialize;
use ht_core::ids::BoardId;
use ht_core::query::encode;
use ht_core::{Api, CliError};
use serde_json::{Map, Value, json};

use super::labels::{self, LabelCreateArgs, LabelListArgs};
use super::{BoardArg, ListArgs, board, idempotency, missing, option_list, read_stdin, usage};

const DEFAULT_SECTIONS: [&str; 3] = ["To Do", "In Progress", "Done"];

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde", rename_all = "camelCase")]
struct InviteRequest {
    project_id: BoardId,
    user_to_add: Value,
}

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
enum BoardStatus {
    Normal,
    Archive,
    Deleted,
}

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct ArchiveRequest {
    project_id: BoardId,
    status: BoardStatus,
}

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde", rename_all = "camelCase")]
struct GithubRequest<'a> {
    repository_ids: Vec<&'a str>,
    version: &'a str,
}

/// The server replaces the complete playbook, so an empty request clears it.
#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct PlaybookRequest {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    definition_of_done: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    working_rules: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum ProjectCommand {
    #[command(about = "List all projects")]
    List {
        #[arg(long, value_name = "n", help = "Pagination offset")]
        offset: Option<String>,
        #[command(flatten)]
        list: ListArgs,
    },
    #[command(about = "Show project metadata, ticket prefix, sections, and labels")]
    Show {
        #[arg(value_name = "project-id")]
        id: String,
    },
    #[command(about = "Rename a project/board")]
    Update {
        #[arg(value_name = "project-id")]
        id: String,
        #[arg(long, allow_hyphen_values = true, value_name = "title", help = "New project/board title")]
        title: String,
    },
    #[command(about = "Show a project's ordered columns and transition policy")]
    Manifest(BoardArg),
    #[command(about = "Show or replace a project's working rules and definition of done")]
    Playbook(PlaybookArgs),
    #[command(about = "Show or set a project's custom AI instructions")]
    Instructions {
        #[command(flatten)]
        board: BoardArg,
        #[arg(
            long,
            allow_hyphen_values = true,
            value_name = "text",
            help = "Replace the custom AI instructions (empty clears them)"
        )]
        text: Option<String>,
        #[arg(long, value_name = "model-option-id", help = "AI model option ID; only valid with --text")]
        model: Option<String>,
    },
    #[command(about = "List project members")]
    Members(BoardArg),
    #[command(about = "List sections in a project (alias: section list --project <id>)")]
    Sections(BoardArg),
    #[command(about = "Invite user/agent to the board")]
    Invite {
        #[arg(value_name = "project-id")]
        id: String,
        #[arg(long, value_name = "id|email|agent-uuid", help = "User id, email, or managed-agent UUID")]
        user: Option<String>,
    },
    #[command(about = "List available labels for a project")]
    Labels(LabelListArgs),
    #[command(about = "Create a label: project label create --project <id> --name <name>")]
    Label {
        #[command(subcommand)]
        action: LabelAction,
    },
    #[command(about = "Archive a project, or restore it with --restore")]
    Archive {
        #[arg(value_name = "id")]
        id: String,
        #[arg(long, help = "Restore an archived project")]
        restore: bool,
    },
    #[command(about = "Delete a project")]
    Delete {
        #[arg(value_name = "id")]
        id: String,
        #[arg(long, help = "Confirm the deletion")]
        yes: bool,
    },
    #[command(name = "create-board", alias = "create", about = "Create a board with sections and labels")]
    CreateBoard(CreateBoardArgs),
    #[command(about = "Show or set the GitHub repositories linked to a project")]
    Github {
        #[command(flatten)]
        board: BoardArg,
        #[arg(value_name = "action")]
        action: Option<String>,
        #[arg(long, alias = "repositories", value_name = "csv", help = "Comma-separated repository ids")]
        repository_ids: Option<String>,
        #[arg(long, help = "Read the JSON body from stdin")]
        stdin: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum LabelAction {
    #[command(about = "Create a new label in a project")]
    Create(LabelCreateArgs),
}

#[derive(Args, Debug)]
pub struct PlaybookArgs {
    #[command(flatten)]
    board: BoardArg,
    #[arg(
        long,
        allow_hyphen_values = true,
        value_name = "rule",
        help = "Definition-of-done rule (repeatable; setting replaces the complete playbook)"
    )]
    done: Vec<String>,
    #[arg(
        long,
        allow_hyphen_values = true,
        value_name = "text",
        help = "Working rules (setting replaces the complete playbook)"
    )]
    working_rules: Option<String>,
    #[arg(
        long,
        allow_hyphen_values = true,
        value_name = "text",
        help = "Notes (setting replaces the complete playbook)"
    )]
    notes: Option<String>,
    #[arg(long, help = "Clear the complete playbook")]
    clear: bool,
}

#[derive(Args, Debug)]
pub struct CreateBoardArgs {
    #[arg(long, allow_hyphen_values = true, value_name = "title", help = "Board title")]
    title: Option<String>,
    #[arg(long, value_name = "id", help = "Team ID")]
    team: Option<String>,
    #[arg(long, value_name = "list", help = "Comma-separated section titles")]
    sections: Vec<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "Board description")]
    description: Option<String>,
    #[arg(long, value_name = "list", help = "Comma-separated label names")]
    labels: Vec<String>,
    #[arg(long, value_name = "path", help = "Board manifest JSON file")]
    manifest: Option<PathBuf>,
    #[arg(long, help = "Read the board manifest JSON from stdin")]
    stdin: bool,
}

pub fn run(api: &dyn Api, command: ProjectCommand) -> Result<Value, CliError> {
    match command {
        ProjectCommand::List { offset, list } => api.get(&list_path(offset.as_deref(), &list)?),
        ProjectCommand::Show { id } => show(api, &id),
        ProjectCommand::Update { id, title } => {
            let path = format!("/mcp/projects/{}", board(&id)?.get());
            api.patch(&path, &ht_api::body(&UpdateProjectRequest { title })?)
        }
        ProjectCommand::Manifest(board) => api.get(&resource(&board, "manifest")?),
        ProjectCommand::Members(board) => api.get(&resource(&board, "members")?),
        ProjectCommand::Sections(board) => api.get(&resource(&board, "sections")?),
        ProjectCommand::Playbook(args) => {
            let path = resource(&args.board, "playbook")?;
            match playbook_body(&args)? {
                Some(body) => api.put(&path, &body),
                None => api.get(&path),
            }
        }
        ProjectCommand::Instructions { board, text, model } => {
            let path = resource(&board, "instructions")?;
            match text {
                Some(text) => {
                    let request = UpdateInstructionsRequest { custom_instruction: text, model_selected: model };
                    api.put(&path, &ht_api::body(&request)?)
                }
                None => api.get(&path),
            }
        }
        ProjectCommand::Invite { id, user } => {
            let (path, body) = invite_request(&id, user.as_deref())?;
            api.post(&path, Some(&body))
        }
        ProjectCommand::Labels(args) => labels::list(api, &args),
        ProjectCommand::Label { action: LabelAction::Create(args) } => labels::create(api, &args),
        ProjectCommand::Archive { id, restore } => {
            let status = if restore { BoardStatus::Normal } else { BoardStatus::Archive };
            api.post("/mcp/projects/archive", Some(&archive_body(&id, status)?))
        }
        ProjectCommand::Delete { id, yes } => {
            if !yes {
                return Err(usage("deleting a board needs --yes to confirm"));
            }
            api.post("/mcp/projects/archive", Some(&archive_body(&id, BoardStatus::Deleted)?))
        }
        ProjectCommand::CreateBoard(args) => {
            let (path, body) = create_board_request(&args)?;
            idempotency::create(api, &path, &body)
        }
        ProjectCommand::Github { board, action, repository_ids, stdin } => {
            let path = resource(&board, "github")?;
            match action.as_deref() {
                None => api.get(&path),
                Some("set") => {
                    let body = match (stdin, repository_ids) {
                        (true, _) => parse_json(&read_stdin()?, "the GitHub settings")?,
                        (false, Some(ids)) => github_body(&ids, api.get(&path)?["version"].as_str())?,
                        (false, None) => return Err(missing("--repository-ids <csv> or --stdin")),
                    };
                    api.put(&path, &body)
                }
                Some(other) => Err(usage(format!("unknown command: project github {other}"))),
            }
        }
    }
}

fn resource(board: &BoardArg, resource: &str) -> Result<String, CliError> {
    Ok(format!("/mcp/projects/{}/{resource}", board.resolve()?.get()))
}

/// `limit=10` leads only when `--limit` is absent; a given limit comes later with the other list flags.
fn list_path(offset: Option<&str>, list: &ListArgs) -> Result<String, CliError> {
    let query = ListProjectsQuery {
        limit: list.limit.is_none().then_some(10),
        offset: Some(offset.unwrap_or("0").to_owned()),
        ..ListProjectsQuery::default()
    };
    let mut path = query.path();
    list.apply(&mut path)?;
    Ok(path.as_str().to_owned())
}

/// Pages through Normal, then Archive, then Deleted boards until one has the id.
fn show(api: &dyn Api, id: &str) -> Result<Value, CliError> {
    let wanted = board(id)?.get().get();
    for status in ["Normal", "Archive", "Deleted"] {
        let mut offset: u64 = 0;
        loop {
            let query = ListProjectsQuery {
                status: Some(status.to_owned()),
                limit: Some(100),
                offset: Some(offset.to_string()),
                ..ListProjectsQuery::default()
            };
            let mut page = api.get(query.path().as_str())?;
            let Some(projects) = page["projects"].as_array_mut() else {
                return Err(CliError::Server("the server reply has no projects".into()));
            };
            if let Some(found) = projects.iter_mut().find(|project| project["id"].as_u64() == Some(wanted)) {
                return Ok(json!({"success": true, "project": found.take()}));
            }
            let count = u64::try_from(projects.len()).unwrap_or(u64::MAX);
            if page["has_more"] != true || count == 0 {
                break;
            }
            let next = page["next_offset"].as_u64().unwrap_or(offset + count);
            if next <= offset {
                break;
            }
            offset = next;
        }
    }
    Err(CliError::NotFound(format!("project {wanted} was not found")))
}

/// `None` reads the playbook. Any of `--done`, `--working-rules`, `--notes` or `--clear` replaces it.
fn playbook_body(args: &PlaybookArgs) -> Result<Option<Value>, CliError> {
    let sets = !args.done.is_empty() || args.working_rules.is_some() || args.notes.is_some();
    if args.clear && sets {
        return Err(usage("--clear cannot be combined with --done, --working-rules or --notes"));
    }
    if !args.clear && !sets {
        return Ok(None);
    }
    let request = PlaybookRequest {
        definition_of_done: args.done.clone(),
        working_rules: args.working_rules.clone(),
        notes: args.notes.clone(),
    };
    ht_api::body(&request).map(Some)
}

/// A numeric `--user` is a user id; anything else (email, agent UUID) is sent as text.
fn invite_request(id: &str, user: Option<&str>) -> Result<(String, Value), CliError> {
    let project_id = board(id)?;
    let user = user.ok_or_else(|| missing("--user <id|email|agent-uuid>"))?;
    let user_to_add = user.parse::<i64>().map_or_else(|_| user.into(), Value::from);
    Ok((format!("/mcp/projects/{project_id}/members"), ht_api::body(&InviteRequest { project_id, user_to_add })?))
}

fn archive_body(id: &str, status: BoardStatus) -> Result<Value, CliError> {
    ht_api::body(&ArchiveRequest { project_id: board(id)?, status })
}

fn parse_json(raw: &str, what: &str) -> Result<Value, CliError> {
    serde_json::from_str(raw).map_err(|err| usage(format!("{what} is not valid JSON: {err}")))
}

fn github_body(ids: &str, version: Option<&str>) -> Result<Value, CliError> {
    let version = version.ok_or_else(|| CliError::Server("the server reply has no GitHub settings version".into()))?;
    let repository_ids = ids.split(',').map(|id| id.trim_matches([' ', '\t'])).filter(|id| !id.is_empty()).collect();
    ht_api::body(&GithubRequest { repository_ids, version })
}

fn create_board_request(args: &CreateBoardArgs) -> Result<(String, Value), CliError> {
    if let Some(file) = &args.manifest {
        let raw =
            std::fs::read_to_string(file).map_err(|err| usage(format!("cannot read {}: {err}", file.display())))?;
        return manifest_request(&raw);
    }
    if args.stdin {
        return manifest_request(&read_stdin()?);
    }
    let team = args.team.as_deref().ok_or_else(|| missing("--team <id>"))?;
    let title = args.title.as_deref().ok_or_else(|| missing("--title <title>"))?;
    let mut sections = option_list(&args.sections);
    if sections.is_empty() {
        sections = DEFAULT_SECTIONS.map(str::to_owned).to_vec();
    }
    let mut body = Map::new();
    body.insert("title".into(), title.into());
    body.insert("sections".into(), sections.iter().map(|title| json!({"title": title})).collect());
    if let Some(description) = &args.description {
        body.insert("description".into(), description.clone().into());
    }
    let labels = option_list(&args.labels);
    if !labels.is_empty() {
        body.insert("labels".into(), labels.iter().map(|name| json!({"name": name})).collect());
    }
    Ok((format!("/mcp/teams/{}/boards", encode(team)), body.into()))
}

/// A manifest names `team_id`, `title` and `sections`; plain strings in `sections` and `labels` become objects.
fn manifest_request(raw: &str) -> Result<(String, Value), CliError> {
    let manifest = parse_json(raw, "the board manifest")?;
    let invalid = |what: &str| usage(format!("the board manifest has an invalid {what}"));
    let team = match &manifest["team_id"] {
        Value::String(team) => team.clone(),
        Value::Number(team) if team.is_i64() => team.to_string(),
        Value::Null => return Err(missing("team_id in the board manifest")),
        _ => return Err(invalid("team_id")),
    };
    let title = manifest["title"].as_str().ok_or_else(|| invalid("title"))?;
    let mut body = Map::new();
    body.insert("title".into(), title.into());
    body.insert("sections".into(), named(&manifest["sections"], "title").ok_or_else(|| invalid("sections"))?);
    if let Some(description) = manifest["description"].as_str() {
        body.insert("description".into(), description.into());
    }
    if !manifest["labels"].is_null() {
        body.insert("labels".into(), named(&manifest["labels"], "name").ok_or_else(|| invalid("labels"))?);
    }
    if !manifest["tasks"].is_null() {
        body.insert("tasks".into(), manifest["tasks"].clone());
    }
    if let Some(summary) = manifest["source_summary"].as_str() {
        body.insert("source_summary".into(), summary.into());
    }
    Ok((format!("/mcp/teams/{}/boards", encode(&team)), body.into()))
}

fn named(list: &Value, field: &str) -> Option<Value> {
    let items = list.as_array()?.iter().map(|item| match item {
        Value::String(text) => json!({ field: text }),
        other => other.clone(),
    });
    Some(items.collect())
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use serde_json::{Value, json};

    use super::manifest_request;
    use crate::commands::fake::{Call, FakeApi};
    use crate::{Cli, Command};

    fn run(argv: &[&str], replies: &[(u16, &str)]) -> (Result<Value, ht_core::CliError>, Vec<Call>) {
        let api = FakeApi::new(replies);
        let Command::Project { command } = Cli::try_parse_from(argv.iter().copied()).unwrap().command else {
            panic!("not a project command: {argv:?}")
        };
        let result = super::run(&api, command);
        (result, api.calls())
    }

    fn request(argv: &[&str]) -> (String, String, Option<Value>) {
        let (result, calls) = run(argv, &[]);
        result.unwrap();
        let (method, path, body) = calls.into_iter().next().unwrap();
        (method.as_str().to_owned(), path, body)
    }

    #[test]
    fn board_reads_take_the_flag_or_the_positional() {
        let cases: [(&[&str], &str); 7] = [
            (&["manifest", "--project", "4242"], "/mcp/projects/4242/manifest"),
            (&["sections", "4242"], "/mcp/projects/4242/sections"),
            (&["members", "15", "--project", "15"], "/mcp/projects/15/members"),
            (&["labels", "--project", "15", "--limit", "5"], "/mcp/projects/15/labels?limit=5"),
            (&["playbook", "15"], "/mcp/projects/15/playbook"),
            (&["instructions", "--project", "15"], "/mcp/projects/15/instructions"),
            (&["github", "15"], "/mcp/projects/15/github"),
        ];
        for (args, path) in cases {
            let full = [&["hypertask", "project"][..], args].concat();
            assert_eq!(request(&full), ("GET".into(), path.into(), None), "{args:?}");
        }
        let (result, calls) = run(&["hypertask", "project", "manifest", "15", "--project", "16"], &[]);
        assert_eq!((result.unwrap_err().exit_code(), calls.len()), (2, 0));
    }

    #[test]
    fn list_puts_the_default_limit_first() {
        assert_eq!(request(&["hypertask", "projects", "list"]).1, "/mcp/projects?limit=10&offset=0");
        let path = request(&["hypertask", "project", "list", "--limit", "5", "--offset", "10", "--query", "a b"]).1;
        assert_eq!(path, "/mcp/projects?offset=10&query=a%20b&limit=5");
        let repeated = request(&["hypertask", "project", "list", "--limit", "5", "--limit", "7", "--query", "-x"]).1;
        assert_eq!(repeated, "/mcp/projects?offset=0&query=-x&limit=7");
    }

    #[test]
    fn writes_send_the_zig_bodies() {
        let cases: [(&[&str], &str, &str, Value); 8] = [
            (&["update", "15", "--title", "New"], "PATCH", "/mcp/projects/15", json!({"title": "New"})),
            (
                &["invite", "15", "--user", "42"],
                "POST",
                "/mcp/projects/15/members",
                json!({"projectId": 15, "userToAdd": 42}),
            ),
            (
                &["invite", "15", "--user", "a@b.c"],
                "POST",
                "/mcp/projects/15/members",
                json!({"projectId": 15, "userToAdd": "a@b.c"}),
            ),
            (&["archive", "15"], "POST", "/mcp/projects/archive", json!({"project_id": 15, "status": "Archive"})),
            (
                &["archive", "15", "--restore"],
                "POST",
                "/mcp/projects/archive",
                json!({"project_id": 15, "status": "Normal"}),
            ),
            (
                &["delete", "15", "--yes"],
                "POST",
                "/mcp/projects/archive",
                json!({"project_id": 15, "status": "Deleted"}),
            ),
            (
                &["playbook", "--project", "15", "--done", "tests pass", "--done", "a, b", "--notes", "n"],
                "PUT",
                "/mcp/projects/15/playbook",
                json!({"definition_of_done": ["tests pass", "a, b"], "notes": "n"}),
            ),
            (
                &["instructions", "15", "--text", "be brief", "--model", "m1"],
                "PUT",
                "/mcp/projects/15/instructions",
                json!({"custom_instruction": "be brief", "model_selected": "m1"}),
            ),
        ];
        for (args, method, path, body) in cases {
            let full = [&["hypertask", "project"][..], args].concat();
            assert_eq!(request(&full), (method.into(), path.into(), Some(body)), "{args:?}");
        }
        let cleared = request(&["hypertask", "project", "playbook", "15", "--clear"]);
        assert_eq!(cleared.2, Some(json!({})));
        let refused: [&[&str]; 3] =
            [&["delete", "15"], &["playbook", "15", "--clear", "--notes", "x"], &["invite", "15"]];
        for refused in refused {
            let (result, calls) = run(&[&["hypertask", "project"][..], refused].concat(), &[]);
            assert_eq!((result.unwrap_err().exit_code(), calls.len()), (2, 0), "{refused:?}");
        }
    }

    #[test]
    fn create_board_builds_sections_and_labels() {
        let (method, path, body) =
            request(&["hypertask", "project", "create", "--team", "t1", "--title", "B", "--labels", "bug,ui"]);
        assert_eq!((method.as_str(), path.as_str()), ("POST", "/mcp/teams/t1/boards"));
        let sections = json!([{"title": "To Do"}, {"title": "In Progress"}, {"title": "Done"}]);
        assert_eq!(
            body,
            Some(json!({"title": "B", "sections": sections, "labels": [{"name": "bug"}, {"name": "ui"}]}))
        );
        let (result, _) = run(&["hypertask", "project", "create-board", "--title", "B"], &[]);
        assert_eq!(result.unwrap_err().exit_code(), 2);
        let manifest = r#"{"team_id":7,"title":"M","sections":["A",{"title":"B","isDone":true}],"labels":["x"],"tasks":[{"title":"t"}]}"#;
        let (path, body) = manifest_request(manifest).unwrap();
        assert_eq!(path, "/mcp/teams/7/boards");
        let sections = json!([{"title": "A"}, {"title": "B", "isDone": true}]);
        assert_eq!(
            body,
            json!({"title": "M", "sections": sections, "labels": [{"name": "x"}], "tasks": [{"title": "t"}]})
        );
        assert!(manifest_request(r#"{"team_id":7,"title":"M","sections":"A"}"#).is_err());
        assert!(manifest_request(r#"{"title":"M","sections":[]}"#).is_err());
    }

    #[test]
    fn show_pages_until_it_finds_the_board() {
        let first = r#"{"projects":[{"id":1}],"has_more":true,"next_offset":100}"#;
        let second = r#"{"projects":[{"id":15,"title":"Board"}],"has_more":false}"#;
        let (result, calls) = run(&["hypertask", "project", "show", "15"], &[(200, first), (200, second)]);
        assert_eq!(result.unwrap(), json!({"success": true, "project": {"id": 15, "title": "Board"}}));
        let paths: Vec<String> = calls.into_iter().map(|(_, path, _)| path).collect();
        assert_eq!(
            paths,
            ["/mcp/projects?status=Normal&limit=100&offset=0", "/mcp/projects?status=Normal&limit=100&offset=100"]
        );
        let empty = r#"{"projects":[]}"#;
        let (result, calls) = run(&["hypertask", "project", "show", "9"], &[(200, empty), (200, empty), (200, empty)]);
        assert_eq!((result.unwrap_err().exit_code(), calls.len()), (4, 3));
    }

    #[test]
    fn github_set_reads_the_current_version() {
        let argv = ["hypertask", "project", "github", "15", "set", "--repository-ids", "1, 2,,3"];
        let (result, calls) = run(&argv, &[(200, r#"{"version":"v9"}"#)]);
        result.unwrap();
        assert_eq!(calls[1].2, Some(json!({"repositoryIds": ["1", "2", "3"], "version": "v9"})));
        assert_eq!(calls[1].1, "/mcp/projects/15/github");
    }
}
