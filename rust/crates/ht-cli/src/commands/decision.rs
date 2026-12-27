use clap::{Args, Subcommand};
use ht_api::tasks::TaskTarget;
use ht_core::http::serde::Serialize;
use ht_core::query::encode;
use ht_core::{Api, CliError, Query};
use serde_json::Value;

use super::resolve::TaskRef;
use super::task::positive_id;
use super::{confirm, idempotency, usage};

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct CreateDecisionRequest<'a> {
    #[serde(flatten)]
    task: TaskTarget,
    question: &'a str,
    options: &'a [String],
}

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde", tag = "action", rename_all = "lowercase")]
enum ResolveDecisionRequest<'a> {
    Cancel,
    Answer {
        selected_option: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<&'a str>,
    },
}

#[derive(Subcommand, Debug)]
pub enum DecisionCommand {
    #[command(about = "Create a decision request for a task")]
    Create(DecisionCreate),
    #[command(about = "List decision requests for a task")]
    List(DecisionList),
    #[command(about = "Get a decision request")]
    Get(DecisionId),
    #[command(about = "Answer a decision request (human tokens only)")]
    Answer(DecisionAnswer),
    #[command(about = "Cancel a pending decision request")]
    Cancel(DecisionCancel),
}

#[derive(Args, Debug)]
pub struct DecisionCreate {
    #[arg(value_name = "ticket")]
    ticket: String,
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "Question for the human")]
    question: String,
    #[arg(long, allow_hyphen_values = true, value_name = "value", help = "Decision option (repeat two to ten times)")]
    option: Vec<String>,
    #[arg(long, value_name = "id", help = "Project ID when the ticket prefix is ambiguous")]
    project: Option<String>,
}

#[derive(Args, Debug)]
pub struct DecisionList {
    #[arg(value_name = "ticket-or-id")]
    ticket: String,
    #[arg(long, value_name = "pending|answered|cancelled", help = "Filter by status")]
    status: Option<String>,
    #[arg(long, value_name = "id", help = "Project ID when the ticket prefix is ambiguous")]
    project: Option<String>,
}

#[derive(Args, Debug)]
pub struct DecisionId {
    #[arg(value_name = "id")]
    id: String,
    #[arg(long = "project", value_name = "id", help = "Project ID when the ticket prefix is ambiguous")]
    _project: Option<String>,
}

#[derive(Args, Debug)]
pub struct DecisionAnswer {
    #[command(flatten)]
    target: DecisionId,
    #[arg(long, allow_hyphen_values = true, value_name = "value", help = "Exact option returned by get/list")]
    option: String,
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "Optional note")]
    note: Option<String>,
    #[arg(long, help = "Confirm this final answer")]
    confirm: bool,
}

#[derive(Args, Debug)]
pub struct DecisionCancel {
    #[command(flatten)]
    target: DecisionId,
    #[arg(long, help = "Confirm cancellation")]
    confirm: bool,
}

pub fn run(api: &dyn Api, command: &DecisionCommand) -> Result<Value, CliError> {
    match command {
        DecisionCommand::Create(args) => create(api, args),
        DecisionCommand::List(args) => {
            let mut path = Query::new("/mcp/decisions");
            TaskRef::parse(&args.ticket)?.add_query(&mut path, args.project.as_deref())?;
            path.add_opt("status", args.status.as_deref());
            api.get(path.as_str())
        }
        DecisionCommand::Get(args) => {
            positive_id(&args.id, "id")?;
            api.get(&decision_path(&args.id))
        }
        DecisionCommand::Answer(args) => {
            confirm(args.confirm)?;
            let request = ResolveDecisionRequest::Answer { selected_option: &args.option, note: args.note.as_deref() };
            api.patch(&decision_path(&args.target.id), &ht_api::body(&request)?)
        }
        DecisionCommand::Cancel(args) => {
            confirm(args.confirm)?;
            api.patch(&decision_path(&args.target.id), &ht_api::body(&ResolveDecisionRequest::Cancel)?)
        }
    }
}

fn create(api: &dyn Api, args: &DecisionCreate) -> Result<Value, CliError> {
    if !(2..=10).contains(&args.option.len()) {
        return Err(usage("a decision needs two to ten --option values"));
    }
    let task = TaskRef::parse(&args.ticket)?.target(args.project.as_deref())?;
    let request = CreateDecisionRequest { task, question: &args.question, options: &args.option };
    idempotency::create(api, "/mcp/decisions", &ht_api::body(&request)?)
}

fn decision_path(id: &str) -> String {
    format!("/mcp/decisions/{}", encode(id))
}

#[cfg(test)]
mod tests {
    use ht_core::{CliError, Method};
    use serde_json::{Value, json};

    use crate::Command;
    use crate::commands::fake::{self, Call, FakeApi};

    fn run(args: &[&str]) -> (Result<Value, CliError>, Vec<Call>) {
        let api = FakeApi::new(&[]);
        let Command::Decision { command } = fake::command(&[&["decisions"][..], args].concat()) else {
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
    fn create_posts_the_task_question_and_options() {
        let create = sent(&["create", "HTPR-9", "--question", "Ship?", "--option", "Yes, now", "--option", "No"]);
        let body = json!({"ticket_number": "HTPR-9", "question": "Ship?", "options": ["Yes, now", "No"]});
        assert_eq!(create, (Method::Post, "/mcp/decisions".into(), Some(body)));
    }

    #[test]
    fn list_and_get_read_decisions() {
        let list = sent(&["list", "9", "--project", "15", "--status", "pending"]);
        assert_eq!(list, (Method::Get, "/mcp/decisions?unique_index=9&project_id=15&status=pending".into(), None));
        assert_eq!(sent(&["get", "31", "--project", "15"]), (Method::Get, "/mcp/decisions/31".into(), None));
    }

    #[test]
    fn answer_and_cancel_need_confirmation() {
        let answer = sent(&["answer", "31", "--option", "Yes", "--note", "Go", "--confirm"]);
        let body = json!({"action": "answer", "selected_option": "Yes", "note": "Go"});
        assert_eq!(answer, (Method::Patch, "/mcp/decisions/31".into(), Some(body)));
        let cancel = sent(&["cancel", "31", "--confirm"]);
        assert_eq!(cancel, (Method::Patch, "/mcp/decisions/31".into(), Some(json!({"action": "cancel"}))));
        let wire = |args: &str| sent(&args.split(' ').collect::<Vec<_>>()).2.unwrap().to_string();
        let create = r#"{"unique_index":9,"project_id":15,"question":"Q","options":["A","B"]}"#;
        assert_eq!(wire("create 9 --project 15 --question Q --option A --option B"), create);
        assert_eq!(wire("answer 3 --option A --confirm"), r#"{"action":"answer","selected_option":"A"}"#);
    }

    #[test]
    fn bad_input_is_refused_before_http() {
        let cases: [&[&str]; 5] = [
            &["create", "HTPR-9", "--question", "Q", "--option", "only"],
            &["get", "0"],
            &["get", "abc"],
            &["answer", "31", "--option", "Yes"],
            &["cancel", "31"],
        ];
        for args in cases {
            let (result, calls) = run(args);
            assert_eq!((result.unwrap_err().exit_code(), calls.len()), (2, 0), "{args:?}");
        }
        let eleven: Vec<&str> = (0..11).flat_map(|_| ["--option", "x"]).collect();
        let (result, _) = run(&[&["create", "HTPR-9", "--question", "Q"][..], &eleven[..]].concat());
        assert_eq!(result.unwrap_err().exit_code(), 2);
        assert!(fake::rejected(&["decision", "create", "HTPR-9", "--option", "a", "--option", "b"]));
    }
}
