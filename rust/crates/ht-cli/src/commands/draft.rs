use clap::{Args, Subcommand};
use ht_core::http::serde::Serialize;
use ht_core::query::encode;
use ht_core::{Api, CliError, Query};
use serde_json::{Map, Value};

use super::idempotency;
use super::resolve::TaskRef;

/// A new draft, or new text for a saved one, which names no task.
#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct DraftRequest<'a> {
    #[serde(flatten)]
    task: Map<String, Value>,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    draft_type: Option<&'a str>,
}

#[derive(Subcommand, Debug)]
pub enum DraftCommand {
    #[command(
        about = "Create a draft for a task. Add --comment to create draft for comment, else draft created for description"
    )]
    Create(DraftCreate),
    #[command(about = "List current draft(s) for a ticket")]
    List(DraftTicket),
    #[command(about = "Update an existing draft")]
    Update(DraftUpdate),
    #[command(about = "Publish a draft — creates the actual comment or updates the task description from the draft")]
    Publish(DraftId),
    #[command(about = "Delete a draft")]
    Delete(DraftId),
}

#[derive(Args, Debug)]
pub struct DraftCreate {
    #[command(flatten)]
    target: DraftTicket,
    #[arg(
        long,
        allow_hyphen_values = true,
        value_name = "text",
        help = "Draft text (plain text or markdown; converted to HTML automatically)"
    )]
    text: String,
    #[arg(long, help = "If provided, draft is created for comment; otherwise description draft")]
    comment: bool,
}

#[derive(Args, Debug)]
pub struct DraftTicket {
    #[arg(value_name = "ticket")]
    ticket: String,
    #[arg(long, value_name = "id", help = "Project ID when the ticket prefix is ambiguous")]
    project: Option<String>,
}

#[derive(Args, Debug)]
pub struct DraftId {
    #[arg(value_name = "draft-id")]
    id: String,
    #[arg(long = "project", value_name = "id", help = "Project ID when the ticket prefix is ambiguous")]
    _project: Option<String>,
}

#[derive(Args, Debug)]
pub struct DraftUpdate {
    #[command(flatten)]
    draft: DraftId,
    #[arg(
        long,
        allow_hyphen_values = true,
        value_name = "text",
        help = "New draft text (plain text or markdown; converted to HTML automatically)"
    )]
    text: String,
}

pub fn run(api: &dyn Api, command: &DraftCommand) -> Result<Value, CliError> {
    match command {
        DraftCommand::Create(args) => {
            let mut task = Map::new();
            TaskRef::parse(&args.target.ticket)?.add_body(&mut task, args.target.project.as_deref())?;
            let request = DraftRequest { task, text: &args.text, draft_type: args.comment.then_some("comment") };
            idempotency::create(api, "/mcp/drafts", &ht_api::body(&request)?)
        }
        DraftCommand::List(args) => {
            let mut path = Query::new("/mcp/drafts");
            TaskRef::parse(&args.ticket)?.add_query(&mut path, args.project.as_deref())?;
            api.get(path.as_str())
        }
        DraftCommand::Update(args) => {
            let request = DraftRequest { task: Map::new(), text: &args.text, draft_type: None };
            api.patch(&draft_path(&args.draft.id), &ht_api::body(&request)?)
        }
        DraftCommand::Publish(args) => api.post(&format!("{}/publish", draft_path(&args.id)), None),
        DraftCommand::Delete(args) => api.delete(&draft_path(&args.id)),
    }
}

fn draft_path(id: &str) -> String {
    format!("/mcp/drafts/{}", encode(id))
}

#[cfg(test)]
mod tests {
    use ht_core::{CliError, Method};
    use serde_json::{Value, json};

    use crate::Command;
    use crate::commands::fake::{self, Call, FakeApi};

    fn run(args: &[&str]) -> (Result<Value, CliError>, Vec<Call>) {
        let api = FakeApi::new(&[]);
        let Command::Draft { command } = fake::command(&[&["drafts"][..], args].concat()) else { panic!("{args:?}") };
        (super::run(&api, &command), api.calls())
    }

    fn sent(args: &[&str]) -> Call {
        let (result, mut calls) = run(args);
        result.unwrap();
        calls.remove(0)
    }

    #[test]
    fn create_and_list_name_the_task_without_a_lookup() {
        let create = sent(&["create", "htpr-12", "--text", "- item", "--comment"]);
        let body = json!({"ticket_number": "HTPR-12", "text": "- item", "draft_type": "comment"});
        assert_eq!(create, (Method::Post, "/mcp/drafts".into(), Some(body)));
        let indexed = sent(&["create", "12", "--project", "15", "--text", "Plan"]);
        assert_eq!(indexed.2, Some(json!({"unique_index": 12, "project_id": 15, "text": "Plan"})));
        assert_eq!(sent(&["list", "HTPR-12"]), (Method::Get, "/mcp/drafts?ticket_number=HTPR-12".into(), None));
        assert_eq!(sent(&["list", "id:42"]).1, "/mcp/drafts?task_id=42");
    }

    #[test]
    fn drafts_are_updated_published_and_deleted_by_id() {
        let update = sent(&["update", "7", "--text", "New", "--project", "15"]);
        assert_eq!(update, (Method::Patch, "/mcp/drafts/7".into(), Some(json!({"text": "New"}))));
        assert_eq!(sent(&["publish", "7"]), (Method::Post, "/mcp/drafts/7/publish".into(), None));
        assert_eq!(sent(&["delete", "7"]), (Method::Delete, "/mcp/drafts/7".into(), None));
        let wire = |args: &str| sent(&args.split(' ').collect::<Vec<_>>()).2.unwrap().to_string();
        let full = r#"{"unique_index":1,"project_id":15,"text":"T","draft_type":"comment"}"#;
        assert_eq!(wire("create 1 --project 15 --text T --comment"), full);
    }

    #[test]
    fn bad_tickets_are_refused_before_http() {
        let cases: [&[&str]; 3] =
            [&["create", "not a ticket", "--text", "x"], &["list", "0"], &["list", "12", "--project", "0"]];
        for args in cases {
            let (result, calls) = run(args);
            assert_eq!((result.unwrap_err().exit_code(), calls.len()), (2, 0), "{args:?}");
        }
        assert!(fake::rejected(&["draft", "create", "HTPR-1"]) && fake::rejected(&["draft", "archive", "1"]));
    }
}
