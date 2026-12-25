use std::path::PathBuf;

use clap::Args;
use ht_core::http::decode;
use ht_core::{Api, CliError, Method};
use serde_json::{Map, Value, json};

use super::assign::{self, Assignee};
use super::{Ticket, board_of, insert_text, invalid, positive_id, with_task_link};
use crate::commands::idempotency::{IdempotencyKey, KeyArg};
use crate::commands::resolve::{self, TaskRef, access_denied, integer_field, section_id};
use crate::commands::rich_text::html_or_markdown;
use crate::commands::{missing, option_list, read_file, usage};

const MAX_DESCRIPTION: usize = 2 * 1024 * 1024;
const NO_LEASE: &str = "Caller holds no agent mutation lease";

#[derive(Args, Debug)]
pub struct TaskFields {
    #[arg(
        long,
        allow_hyphen_values = true,
        value_name = "text",
        help = "Comments and descriptions are HTML. Wrap content in block tags. Never embed images; attach them"
    )]
    description: Option<String>,
    #[arg(
        long,
        value_name = "path",
        help = "Read the description from a local file instead of --description (takes precedence if both)"
    )]
    description_file: Option<PathBuf>,
    #[arg(long, help = "Send the description unchanged for server-side Markdown conversion")]
    markdown: bool,
    #[arg(long, value_name = "p", help = "Priority: urgent, high, medium, low, none")]
    priority: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "n", help = "Size index: 0 = none, 2-6 = XS,S,M,L,XL")]
    estimate: Option<String>,
    #[arg(long, value_name = "date", help = "Due date (ISO 8601)")]
    due: Option<String>,
    #[arg(
        long,
        allow_hyphen_values = true,
        value_name = "id|name",
        help = "Section ID or name (e.g. 4005 or \"Doing\")"
    )]
    section: Option<String>,
    #[arg(long, value_name = "ref", help = "Parent task: internal id or ticket ref (e.g. HTPR-4578)")]
    parent_task: Option<String>,
}

#[derive(Args, Debug)]
pub struct CreateArgs {
    #[arg(long, value_name = "id", help = "Project ID")]
    project: String,
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "Task title (optional with --compose)")]
    title: Option<String>,
    #[arg(long, help = "Write the ticket with the AI Task Writer from --prompt, in the same call")]
    compose: bool,
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "Rough note for --compose")]
    prompt: Option<String>,
    #[arg(
        long,
        allow_hyphen_values = true,
        value_name = "text",
        help = "Extra Task Writer instruction, sent with --compose"
    )]
    instructions: Option<String>,
    #[command(flatten)]
    fields: TaskFields,
    #[arg(long, value_name = "list", help = "Comma-separated label names or IDs (repeatable; e.g. \"CLI,BUG\")")]
    labels: Vec<String>,
    #[arg(long, value_name = "list", help = "Comma-separated user IDs (e.g. \"123\" or \"123,456,789\")")]
    assignee: Vec<String>,
    #[arg(
        long,
        value_name = "path-or-url",
        help = "Attach local file or http(s) URL after task is created (repeatable)"
    )]
    attach: Vec<String>,
    #[command(flatten)]
    key: KeyArg,
}

#[derive(Args, Debug)]
pub struct UpdateArgs {
    #[arg(value_name = "ticket-or-task-id")]
    ticket: String,
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "New title")]
    title: Option<String>,
    #[command(flatten)]
    fields: TaskFields,
    #[arg(long, value_name = "url", help = "Link a GitHub pull request to the task")]
    pull_request: Option<String>,
    #[arg(long, help = "Remove the task's due date")]
    clear_due: bool,
    #[arg(long, value_name = "s", help = "New status: Normal, Archive, Deleted")]
    status: Option<String>,
    #[arg(long, value_name = "id", help = "Project ID; treats a numeric task reference as its board index")]
    project: Option<String>,
    #[arg(
        long,
        value_name = "list",
        help = "Comma-separated user IDs, agent ids or names; an empty value clears every assignee"
    )]
    assignee: Vec<String>,
    #[arg(long, help = "Remove every assignee from the task")]
    clear_assignees: bool,
    #[command(flatten)]
    labels: LabelEdits,
    #[arg(long, help = "Detach this task from its parent")]
    clear_parent: bool,
    #[arg(long, value_name = "path", help = "Attach local file to task after update (repeatable)")]
    attach: Vec<String>,
}

#[derive(Args, Debug)]
pub struct LabelEdits {
    #[arg(long = "labels", value_name = "list", help = "Replace the ticket's entire label set")]
    replace: Vec<String>,
    #[arg(long = "clear-labels", help = "Remove every label from the task")]
    clear: bool,
    #[arg(long = "add-labels", value_name = "list", help = "Label names or IDs to add, keeping existing labels")]
    add: Vec<String>,
    #[arg(long = "add-label", value_name = "list", help = "Alias of --add-labels")]
    add_one: Vec<String>,
    #[arg(long = "remove-labels", value_name = "list", help = "Label names or IDs to remove, keeping other labels")]
    remove: Vec<String>,
    #[arg(long = "remove-label", value_name = "list", help = "Alias of --remove-labels")]
    remove_one: Vec<String>,
}

pub fn create(api: &dyn Api, args: &CreateArgs) -> Result<Value, CliError> {
    let project = positive_id(&args.project, "project")?;
    let key = args.key.resolve()?;
    if !args.compose && (args.prompt.is_some() || args.instructions.is_some()) {
        return Err(usage("--prompt and --instructions need --compose"));
    }
    let mut body = Map::new();
    body.insert("project_id".into(), project.into());
    if let Some(title) = &args.title {
        body.insert("title".into(), title.clone().into());
    } else if !args.compose {
        return Err(missing("--title <text>"));
    } else if args.prompt.is_none() && args.fields.description.is_none() && args.fields.description_file.is_none() {
        return Err(missing("--compose needs --title, --prompt or --description"));
    }
    if args.compose {
        body.insert("compose".into(), true.into());
        insert_text(&mut body, "prompt", args.prompt.as_deref());
        insert_text(&mut body, "custom_instructions", args.instructions.as_deref());
    }
    let fields = &args.fields;
    description(&mut body, fields)?;
    priority_and_estimate(&mut body, fields)?;
    insert_text(&mut body, "due_date", fields.due.as_deref());
    if let Some(section) = &fields.section {
        body.insert("section_id".into(), section_id(api, &board_of(project)?, section)?.into());
    }
    parent(api, &mut body, fields, Some(&args.project))?;
    let labels = label_ids(api, &option_list(&args.labels), Some(project), true)?;
    if !labels.is_empty() {
        body.insert("labels".into(), identifiers(&labels));
    }
    let assignees: Vec<i64> =
        option_list(&args.assignee).iter().map(|id| positive_id(id, "assignee")).collect::<Result<_, _>>()?;
    if !assignees.is_empty() {
        body.insert("assignee".into(), assignees.into());
    }
    submit(api, args, project, &key, &body.into()).map_err(|error| error.with_retry_step(&key.retry_step()))
}

fn submit(
    api: &dyn Api,
    args: &CreateArgs,
    project: i64,
    key: &IdempotencyKey,
    body: &Value,
) -> Result<Value, CliError> {
    let (status, text) = key.send(api, "/mcp/tasks/create", body)?;
    if access_denied(status, &text) {
        return Err(CliError::NotFound(format!("this token is not a member of project {project}")));
    }
    let mut reply = with_task_link(decode(status, &text)?)?;
    let attach = option_list(&args.attach);
    if !attach.is_empty() {
        let number =
            reply["task"]["ticketNumber"].as_str().ok_or_else(|| invalid("the new task has no ticketNumber"))?;
        let uploaded = Ticket::new(api, number, Some(&args.project))?.attach(None, &attach)?;
        reply["attachments_uploaded"] = uploaded;
    }
    Ok(reply)
}

pub fn update(api: &dyn Api, args: &UpdateArgs) -> Result<Value, CliError> {
    let mut ticket = Ticket::new(api, &args.ticket, args.project.as_deref())?;
    let mut body = ticket.body()?;
    insert_text(&mut body, "title", args.title.as_deref());
    let section = update_fields(&mut ticket, &mut body, args)?;
    args.labels.apply(&mut ticket, &mut body)?;
    let assignees = option_list(&args.assignee);
    let (mut users, mut agents) = (Vec::new(), Vec::new());
    for value in &assignees {
        match assign::board_assignee(&mut ticket, value)? {
            Assignee::User(id) => users.push(id),
            Assignee::Agent(id) => agents.push(id),
        }
    }
    let clear = args.clear_assignees || (!args.assignee.is_empty() && assignees.is_empty());
    if clear {
        assign::clear_assignees(&mut ticket)?;
    } else if !users.is_empty() {
        body.insert("assignee".into(), users.clone().into());
    }
    let attach = option_list(&args.attach);
    let changes = args.changes_fields();
    if !agents.is_empty() && users.is_empty() && !changes && attach.is_empty() && !clear {
        for agent in &agents {
            assign::assign_agent(&mut ticket, agent)?;
        }
        return api.get(ticket.query("/mcp/tasks")?.as_str());
    }
    let reply = if changes || !assignees.is_empty() {
        update_with_lease(&mut ticket, &body.into())?
    } else {
        api.get(ticket.query("/mcp/tasks")?.as_str())?
    };
    if let Some(expected) = section {
        confirm_section(api, ticket.task()?.id, expected)?;
    }
    for agent in &agents {
        assign::assign_agent(&mut ticket, agent)?;
    }
    let mut reply = with_task_link(reply)?;
    if !attach.is_empty() {
        reply["attachments_uploaded"] = ticket.attach(None, &attach)?;
    }
    Ok(reply)
}

impl UpdateArgs {
    fn changes_fields(&self) -> bool {
        let (fields, labels) = (&self.fields, &self.labels);
        [
            self.title.is_some(),
            fields.description.is_some(),
            fields.description_file.is_some(),
            self.pull_request.is_some(),
            fields.priority.is_some(),
            fields.estimate.is_some(),
            fields.due.is_some(),
            self.clear_due,
            self.status.is_some(),
            fields.section.is_some(),
            labels.given(),
            fields.parent_task.is_some(),
            self.clear_parent,
        ]
        .contains(&true)
    }
}

impl LabelEdits {
    fn given(&self) -> bool {
        self.clear
            || [&self.replace, &self.add, &self.add_one, &self.remove, &self.remove_one].iter().any(|v| !v.is_empty())
    }

    fn apply(&self, ticket: &mut Ticket, body: &mut Map<String, Value>) -> Result<(), CliError> {
        let replace = option_list(&self.replace);
        let add = option_list(&[&self.add[..], &self.add_one[..]].concat());
        let remove = option_list(&[&self.remove[..], &self.remove_one[..]].concat());
        let clear = self.clear || (!self.replace.is_empty() && replace.is_empty());
        if clear && !replace.is_empty() {
            return Err(usage("--clear-labels cannot be combined with --labels values"));
        }
        let edits = [&self.add, &self.add_one, &self.remove, &self.remove_one].iter().any(|v| !v.is_empty());
        if (clear || !self.replace.is_empty()) && edits {
            return Err(usage(
                "--labels and --clear-labels replace every label; they cannot be combined with --add-label(s) or --remove-label(s)",
            ));
        }
        if clear {
            body.insert("labels".into(), json!([]));
            return Ok(());
        }
        if replace.is_empty() && add.is_empty() && remove.is_empty() {
            return Ok(());
        }
        let project = Some(ticket.task()?.project_id);
        for (key, inputs) in [("labels", replace), ("add_labels", add), ("remove_labels", remove)] {
            if !inputs.is_empty() {
                body.insert(key.into(), identifiers(&label_ids(ticket.api, &inputs, project, true)?));
            }
        }
        Ok(())
    }
}

fn update_fields(
    ticket: &mut Ticket,
    body: &mut Map<String, Value>,
    args: &UpdateArgs,
) -> Result<Option<u64>, CliError> {
    let fields = &args.fields;
    description(body, fields)?;
    insert_text(body, "pull_request_url", args.pull_request.as_deref());
    if args.clear_due {
        body.insert("due_date".into(), Value::Null);
    } else {
        insert_text(body, "due_date", fields.due.as_deref());
    }
    insert_text(body, "status", args.status.as_deref());
    priority_and_estimate(body, fields)?;
    let mut moved = None;
    if let Some(section) = &fields.section {
        let found = ticket.task()?;
        let project = args.project.as_deref().map(|project| positive_id(project, "project")).transpose()?;
        let id = section_id(ticket.api, &board_of(project.unwrap_or(found.project_id))?, section)?;
        body.insert("sectionId".into(), id.into());
        moved = Some(id);
    }
    if args.clear_parent {
        body.insert("parent_task_id".into(), Value::Null);
    } else {
        parent(ticket.api, body, fields, args.project.as_deref())?;
    }
    Ok(moved)
}

fn description(body: &mut Map<String, Value>, fields: &TaskFields) -> Result<(), CliError> {
    let text = match &fields.description_file {
        Some(path) => Some(read_file(path, MAX_DESCRIPTION)?),
        None => fields.description.clone(),
    };
    if let Some(text) = text {
        body.insert("description".into(), html_or_markdown(&text, fields.markdown).into());
        if fields.markdown {
            body.insert("content_type".into(), "markdown".into());
        }
    }
    Ok(())
}

fn priority_and_estimate(body: &mut Map<String, Value>, fields: &TaskFields) -> Result<(), CliError> {
    if let Some(level) = &fields.priority {
        body.insert("priority".into(), priority(level)?.into());
    }
    if let Some(estimate) = &fields.estimate {
        let size: i64 = estimate.parse().map_err(|_| usage(format!("invalid integer for estimate: {estimate}")))?;
        body.insert("estimate".into(), size.into());
    }
    Ok(())
}

fn parent(
    api: &dyn Api,
    body: &mut Map<String, Value>,
    fields: &TaskFields,
    project: Option<&str>,
) -> Result<(), CliError> {
    if let Some(reference) = &fields.parent_task {
        let found = resolve::task(api, &TaskRef::parse(reference)?, project)?;
        body.insert("parent_task_id".into(), found.id.into());
    }
    Ok(())
}

pub fn priority(value: &str) -> Result<i64, CliError> {
    let levels = [("none", 0), ("urgent", 1), ("high", 2), ("medium", 3), ("low", 4)];
    levels
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(value))
        .map(|&(_, level)| level)
        .ok_or_else(|| usage(format!("invalid priority: {value}; valid priorities: urgent, high, medium, low, none")))
}

fn is_label_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    let numeric = !bytes.is_empty() && bytes.iter().all(u8::is_ascii_digit);
    numeric || (bytes.len() == 36 && [8, 13, 18, 23].iter().all(|&index| bytes[index] == b'-'))
}

fn identifiers(values: &[String]) -> Value {
    let ids = values.iter().map(|value| match value.parse::<u64>() {
        Ok(number) if value.bytes().all(|byte| byte.is_ascii_digit()) => Value::from(number),
        _ => Value::from(value.as_str()),
    });
    ids.collect()
}

pub fn label_ids(
    api: &dyn Api,
    inputs: &[String],
    project: Option<i64>,
    always_fetch: bool,
) -> Result<Vec<String>, CliError> {
    if inputs.is_empty() || (!always_fetch && inputs.iter().all(|input| is_label_id(input))) {
        return Ok(inputs.to_vec());
    }
    let project = project.ok_or_else(|| missing("--project <id> to resolve label names"))?;
    let (status, text) = api.request(Method::Get, &format!("/mcp/projects/{project}/labels"), None)?;
    if access_denied(status, &text) {
        return Err(CliError::NotFound(format!("this token is not a member of project {project}")));
    }
    let reply = decode(status, &text)?;
    let labels = reply["labels"].as_array().ok_or_else(|| invalid("the label list has no labels array"))?;
    let find = |input: &String| {
        if is_label_id(input) {
            return Ok(input.clone());
        }
        let matched =
            labels.iter().find(|label| label["name"].as_str().is_some_and(|name| name.eq_ignore_ascii_case(input)));
        let id = matched.and_then(|label| match &label["id"] {
            Value::String(id) => Some(id.clone()),
            Value::Number(id) => id.as_i64().map(|id| id.to_string()),
            _ => None,
        });
        id.ok_or_else(|| {
            let names: Vec<&str> = labels.iter().filter_map(|label| label["name"].as_str()).collect();
            CliError::NotFound(format!("label not found: {input}; labels may only contain: {}", names.join(", ")))
        })
    };
    inputs.iter().map(find).collect()
}

fn update_with_lease(ticket: &mut Ticket, body: &Value) -> Result<Value, CliError> {
    let api = ticket.api;
    let (status, text) = api.request(Method::Post, "/mcp/tasks/update", Some(body))?;
    let leaseless = serde_json::from_str::<Value>(&text)
        .is_ok_and(|reply| reply["error"].as_str().is_some_and(|error| error.contains(NO_LEASE)));
    if !leaseless {
        return decode(status, &text);
    }
    let id = ticket.task()?.id;
    api.post("/mcp/tasks/lease/claim", Some(&json!({"task_id": id, "ttl_seconds": 120})))?;
    let retried = api.post("/mcp/tasks/update", Some(body));
    api.post("/mcp/tasks/lease/release", Some(&json!({"task_id": id}))).ok();
    retried
}

pub fn confirm_section(api: &dyn Api, task_id: i64, section: u64) -> Result<(), CliError> {
    let (status, text) = api.request(Method::Get, &format!("/mcp/tasks?task_id={task_id}"), None)?;
    let section = i64::try_from(section).ok();
    let reply: Value = serde_json::from_str(&text).unwrap_or_default();
    if (200..300).contains(&status) && section.is_some_and(|section| readback_shows(&reply, task_id, section)) {
        return Ok(());
    }
    Err(CliError::Server(
        "the section change was not confirmed by a readback. Next: read the task back, then retry the section change if it is still in the old section".into(),
    ))
}

fn readback_shows(reply: &Value, task_id: i64, section: i64) -> bool {
    if !reply.is_object() || reply["success"] == false {
        return false;
    }
    let shows = |task: &Value| {
        let nested = &task["section"];
        task.is_object()
            && integer_field(task, "id").is_none_or(|id| id == task_id)
            && integer_field(task, "sectionId")
                .or_else(|| integer_field(task, "section_id"))
                .or_else(|| integer_field(nested, "id"))
                .or_else(|| integer_field(nested, "sectionId"))
                == Some(section)
    };
    match (reply["tasks"].as_array(), reply.get("task")) {
        (Some(tasks), _) => tasks.iter().any(shows),
        (None, Some(task)) => shows(task),
        (None, None) => shows(reply),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::{Case, get, last, post, refused, run, sent};

    const TASK: &str = r#"{"tasks":[{"id":35007,"projectId":15}]}"#;

    #[test]
    fn create_sends_the_zig_body() {
        let cases: [(&[&str], serde_json::Value); 6] = [
            (
                &["create", "--project", "15", "--title", "Fix it", "--priority", "high", "--estimate", "3"],
                json!({"project_id": 15, "title": "Fix it", "priority": 2, "estimate": 3}),
            ),
            (
                &["create", "--project", "15", "--compose", "--prompt", "broken pdf link"],
                json!({"project_id": 15, "compose": true, "prompt": "broken pdf link"}),
            ),
            (
                &[
                    "create",
                    "--project",
                    "15",
                    "--compose",
                    "--prompt",
                    "broken pdf link",
                    "--title",
                    "Report link",
                    "--instructions",
                    "keep it short",
                    "--priority",
                    "high",
                ],
                json!({"project_id": 15, "title": "Report link", "compose": true, "prompt": "broken pdf link", "custom_instructions": "keep it short", "priority": 2}),
            ),
            (
                &["create", "--project", "15", "--compose", "--description", "<p>broken pdf link</p>"],
                json!({"project_id": 15, "compose": true, "description": "<p>broken pdf link</p>"}),
            ),
            (
                &[
                    "create",
                    "--project",
                    "15",
                    "--title",
                    "Wrapped",
                    "--description",
                    "First paragraph\n\nSecond paragraph",
                ],
                json!({"project_id": 15, "title": "Wrapped", "description": "<p>First paragraph</p><p>Second paragraph</p>"}),
            ),
            (
                &["create", "--project", "15", "--title", "T", "--due", "2026-12-24", "--assignee", "6,7"],
                json!({"project_id": 15, "title": "T", "due_date": "2026-12-24", "assignee": [6, 7]}),
            ),
        ];
        for (args, body) in cases {
            assert_eq!(sent(args, &[]), [post("/mcp/tasks/create", body)], "{args:?}");
        }
        let refusals: [&[&str]; 6] = [
            &["create", "--project", "15"],
            &["create", "--project", "15", "--compose"],
            &["create", "--project", "15", "--compose", "--instructions", "keep it short"],
            &["create", "--project", "15", "--title", "Foo", "--prompt", "note"],
            &["create", "--project", "15", "--title", "x", "--priority", "eventually"],
            &["create", "--project", "15", "--title", "T", "--assignee", "Some Agent"],
        ];
        for args in refusals {
            assert_eq!(refused(args, &[]), (2, 0), "{args:?}");
        }
    }

    #[test]
    fn create_resolves_labels_and_sections_then_links_the_task() {
        let replies = [
            (200, r#"{"sections":[{"id":4005,"section_title":"Doing"}]}"#),
            (200, r#"{"labels":[{"id":"cli-id","name":"CLI"},{"id":9,"name":"Bug"}]}"#),
            (200, r#"{"success":true,"task":{"ticketNumber":"HTPR-77","projectId":15}}"#),
        ];
        let args = ["create", "--project", "15", "--title", "T", "--section", "doing", "--labels", "cli,bug"];
        let (result, calls) = run(&args, &replies);
        assert_eq!(calls[..2], [get("/mcp/projects/15/sections"), get("/mcp/projects/15/labels")]);
        let body = json!({"project_id": 15, "title": "T", "section_id": 4005, "labels": ["cli-id", 9]});
        assert_eq!(calls[2], post("/mcp/tasks/create", body));
        assert_eq!(result.unwrap()["task"]["link"]["url"], "https://app.hypertask.ai/detail/project-15/77");
        assert_eq!(
            refused(&["create", "--project", "15", "--title", "T"], &[(403, r#"{"error":"Forbidden"}"#)]),
            (4, 1)
        );
    }

    #[test]
    fn update_sends_fields_and_label_edits() {
        let cases: [Case<serde_json::Value>; 6] = [
            (
                &["update", "HTPR-5899", "--pull-request", "https://github.com/hypertask-ai/hypertask/pull/149"],
                &[],
                json!({"ticket_number": "HTPR-5899", "pull_request_url": "https://github.com/hypertask-ai/hypertask/pull/149"}),
            ),
            (
                &["update", "HTPR-6234", "--project", "15", "--add-labels", "QA ✅"],
                &[(200, TASK), (200, r#"{"labels":[{"id":"qa-label-id","name":"QA ✅"}]}"#)],
                json!({"ticket_number": "HTPR-6234", "project_id": 15, "add_labels": ["qa-label-id"]}),
            ),
            (
                &["update", "HTPR-6479", "--labels", "youtube"],
                &[(200, TASK), (200, r#"{"labels":[{"id":"youtube-id","name":"youtube"}]}"#)],
                json!({"ticket_number": "HTPR-6479", "labels": ["youtube-id"]}),
            ),
            (
                &[
                    "update",
                    "HTPR-6234",
                    "--remove-labels",
                    "11111111-2222-4333-8444-555555555555",
                    "--add-label",
                    "CLI",
                ],
                &[(200, TASK), (200, r#"{"labels":[{"id":"cli-label-id","name":"CLI"}]}"#), (200, r#"{"labels":[]}"#)],
                json!({"ticket_number": "HTPR-6234", "add_labels": ["cli-label-id"], "remove_labels": ["11111111-2222-4333-8444-555555555555"]}),
            ),
            (
                &[
                    "update",
                    "HTPR-6501",
                    "--description",
                    "First paragraph\n\nSecond paragraph",
                    "--clear-due",
                    "--status",
                    "Archive",
                ],
                &[],
                json!({"ticket_number": "HTPR-6501", "description": "<p>First paragraph</p><p>Second paragraph</p>", "due_date": null, "status": "Archive"}),
            ),
            (
                &["update", "HTPR-6519", "--assignee", "6,7", "--clear-parent"],
                &[],
                json!({"ticket_number": "HTPR-6519", "parent_task_id": null, "assignee": [6, 7]}),
            ),
        ];
        for (args, replies, body) in cases {
            assert_eq!(last(args, replies), post("/mcp/tasks/update", body), "{args:?}");
        }
        for args in [
            &["update", "HTPR-7621", "--labels", ""][..],
            &["update", "HTPR-7621", "--clear-labels"],
            &["update", "HTPR-7621", "--clear-labels", "--labels", ""],
        ] {
            assert_eq!(
                sent(args, &[]),
                [post("/mcp/tasks/update", json!({"ticket_number": "HTPR-7621", "labels": []}))]
            );
        }
        assert_eq!(refused(&["update", "HTPR-7621", "--clear-labels", "--labels", "A"], &[]), (2, 0));
        for option in ["--add-labels", "--add-label", "--remove-labels", "--remove-label"] {
            assert_eq!(refused(&["update", "HTPR-7621", "--clear-labels", option, "X"], &[]), (2, 0));
            assert_eq!(refused(&["update", "HTPR-7621", "--labels", "", option, "X"], &[]), (2, 0));
        }
        assert_eq!(refused(&["update", "HTPR-1", "--priority", "eventually"], &[]), (2, 0));
    }

    #[test]
    fn update_claims_a_lease_when_the_server_asks_for_one() {
        let replies = [
            (
                200,
                r#"{"success":false,"tasks":[],"error":"Failed to update 1 task(s). Caller holds no agent mutation lease for this task."}"#,
            ),
            (200, r#"{"success":true,"tasks":[{"id":41043,"projectId":15}]}"#),
            (200, r#"{"success":true,"lease":{"taskId":41043}}"#),
            (200, r#"{"success":true,"task":{"id":41043,"ticketNumber":"HTPR-5805","projectId":15}}"#),
            (200, r#"{"success":true}"#),
        ];
        let calls = sent(&["update", "HTPR-5805", "--title", "Keep title"], &replies);
        let update = post("/mcp/tasks/update", json!({"ticket_number": "HTPR-5805", "title": "Keep title"}));
        assert_eq!(
            calls,
            [
                update.clone(),
                get("/mcp/tasks?ticket_number=HTPR-5805"),
                post("/mcp/tasks/lease/claim", json!({"task_id": 41043, "ttl_seconds": 120})),
                update,
                post("/mcp/tasks/lease/release", json!({"task_id": 41043})),
            ]
        );
    }

    #[test]
    fn a_section_update_is_confirmed_by_a_readback() {
        let replies = [
            (200, r#"{"tasks":[{"id":35007,"projectId":101,"ticketNumber":"HTPR-6805"}]}"#),
            (200, r#"{"sections":[{"id":2,"section_title":"Done"}]}"#),
            (200, r#"{"success":true,"task":{"id":35007,"ticketNumber":"HTPR-6805","projectId":101,"sectionId":2}}"#),
            (200, r#"{"success":true,"tasks":[{"id":35007,"section":{"id":2},"marker":"readback-only"}]}"#),
        ];
        let (result, calls) = run(&["update", "HTPR-6805", "--section", "Done"], &replies);
        assert_eq!(calls[2], post("/mcp/tasks/update", json!({"ticket_number": "HTPR-6805", "sectionId": 2})));
        assert_eq!(calls[3], get("/mcp/tasks?task_id=35007"));
        assert_eq!(result.unwrap()["task"]["link"]["url"], "https://app.hypertask.ai/detail/project-101/6805");
        let failed = [replies[0], replies[1], (200, r#"{"success":false,"error":"Move task failed: 503"}"#)];
        assert_eq!(refused(&["update", "HTPR-6805", "--section", "Done"], &failed), (7, 3));
    }
}
