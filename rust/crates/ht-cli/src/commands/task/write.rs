use std::path::PathBuf;

use clap::Args;
use ht_api::Reply;
use ht_api::tasks::{
    ContentType, CreateTaskRequest, CreateTaskResponse, LabelId, LabelListResponse, Patch, TaskDetails,
    UpdateTaskRequest,
};
use ht_core::http::decode;
use ht_core::ids::{BoardId, TaskId};
use ht_core::{Api, CliError, Method};
use serde_json::Value;

use super::assign::{self, Assignee};
use super::{Ticket, invalid, positive_id, with_task_link};
use crate::commands::idempotency::KeyArg;
use crate::commands::lease::Lease;
use crate::commands::resolve::{self, TaskRef, access_denied, board_number, integer_field, not_a_member, section_id};
use crate::commands::rich_text::html_or_markdown;
use crate::commands::{missing, option_list, read_file, usage};

const MAX_DESCRIPTION: usize = 2 * 1024 * 1024;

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
    #[arg(long, help = "Check the input on the server without creating the task or uploading attachments")]
    dry_run: bool,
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
    let project = board_number(&args.project)?;
    let key = args.key.resolve()?;
    if !args.compose && (args.prompt.is_some() || args.instructions.is_some()) {
        return Err(usage("--prompt and --instructions need --compose"));
    }
    let fields = &args.fields;
    if args.title.is_none() {
        if !args.compose {
            return Err(missing("--title <text>"));
        }
        if args.prompt.is_none() && fields.description.is_none() && fields.description_file.is_none() {
            return Err(missing("--compose needs --title, --prompt or --description"));
        }
    }
    let details = details(fields)?;
    let section_id = fields.section.as_deref().map(|section| section_id(api, &project, section)).transpose()?;
    let parent_task_id = parent(api, fields, Some(&args.project))?;
    let labels = label_ids(api, &option_list(&args.labels), Some(&project), true)?;
    let assignee: Vec<i64> =
        option_list(&args.assignee).iter().map(|id| positive_id(id, "assignee")).collect::<Result<_, _>>()?;
    let request = CreateTaskRequest {
        project_id: project,
        title: args.title.clone(),
        compose: args.compose,
        prompt: args.prompt.clone(),
        custom_instructions: args.instructions.clone(),
        details,
        due_date: fields.due.clone(),
        section_id,
        parent_task_id,
        labels: identifiers(&labels),
        assignee,
        dry_run: args.dry_run,
        idempotency_key: key.as_str().to_owned(),
    };
    submit(api, args, &request).map_err(|error| error.with_retry_step(&key.retry_step()))
}

fn submit(api: &dyn Api, args: &CreateArgs, request: &CreateTaskRequest) -> Result<Value, CliError> {
    let (status, text) = api.create("/mcp/tasks/create", &ht_api::body(request)?, &request.idempotency_key)?;
    if access_denied(status, &text) {
        return Err(not_a_member(status, &request.project_id));
    }
    let reply = decode(status, &text)?;
    let attach = option_list(&args.attach);
    if attach.is_empty() || args.dry_run {
        return with_task_link(reply);
    }
    let created = Reply::<CreateTaskResponse>::parse(reply)?;
    let number = created.data.task.and_then(|task| task.ticket_number);
    let number = number.ok_or_else(|| invalid("the new task has no ticketNumber"))?;
    let mut reply = with_task_link(created.raw)?;
    reply["attachments_uploaded"] = Ticket::new(api, &number, Some(&args.project))?.attach(None, &attach)?;
    Ok(reply)
}

pub fn update(api: &dyn Api, args: &UpdateArgs) -> Result<Value, CliError> {
    let mut ticket = Ticket::new(api, &args.ticket, args.project.as_deref())?;
    let mut request = UpdateTaskRequest::new(ticket.write_target()?);
    request.title.clone_from(&args.title);
    update_fields(&mut ticket, &mut request, args)?;
    args.labels.apply(&mut ticket, &mut request)?;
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
    } else {
        request.assignee.clone_from(&users);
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
        Lease::new(api).post("/mcp/tasks/update", &ht_api::body(&request)?, || Ok(ticket.task()?.id))?
    } else {
        api.get(ticket.query("/mcp/tasks")?.as_str())?
    };
    if let Some(expected) = request.section_id {
        confirm_section(api, &ticket.task()?.id, expected)?;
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

    fn apply(&self, ticket: &mut Ticket, request: &mut UpdateTaskRequest) -> Result<(), CliError> {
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
            request.labels = Some(Vec::new());
            return Ok(());
        }
        if replace.is_empty() && add.is_empty() && remove.is_empty() {
            return Ok(());
        }
        let project = ticket.task()?.project_id;
        let find = |inputs: &[String]| label_ids(ticket.api, inputs, Some(&project), true).map(|ids| identifiers(&ids));
        if !replace.is_empty() {
            request.labels = Some(find(&replace)?);
        }
        request.add_labels = find(&add)?;
        request.remove_labels = find(&remove)?;
        Ok(())
    }
}

fn update_fields(ticket: &mut Ticket, request: &mut UpdateTaskRequest, args: &UpdateArgs) -> Result<(), CliError> {
    let fields = &args.fields;
    request.details = details(fields)?;
    request.pull_request_url.clone_from(&args.pull_request);
    request.due_date = if args.clear_due { Patch::Clear } else { Patch::set_if(fields.due.clone()) };
    request.status.clone_from(&args.status);
    if let Some(section) = &fields.section {
        let found = ticket.task()?;
        let project = args.project.as_deref().map(board_number).transpose()?;
        request.section_id = Some(section_id(ticket.api, &project.unwrap_or(found.project_id), section)?);
    }
    request.parent_task_id = if args.clear_parent {
        Patch::Clear
    } else {
        Patch::set_if(parent(ticket.api, fields, args.project.as_deref())?)
    };
    Ok(())
}

fn details(fields: &TaskFields) -> Result<TaskDetails, CliError> {
    let text = match &fields.description_file {
        Some(path) => Some(read_file(path, MAX_DESCRIPTION)?),
        None => fields.description.clone(),
    };
    let content_type = (text.is_some() && fields.markdown).then_some(ContentType::Markdown);
    let size = |text: &str| text.parse::<u64>().map_err(|_| usage(format!("invalid integer for estimate: {text}")));
    Ok(TaskDetails {
        description: text.map(|text| html_or_markdown(&text, fields.markdown)),
        content_type,
        priority: fields.priority.as_deref().map(priority).transpose()?,
        estimate: fields.estimate.as_deref().map(size).transpose()?,
    })
}

fn parent(api: &dyn Api, fields: &TaskFields, project: Option<&str>) -> Result<Option<TaskId>, CliError> {
    let Some(reference) = &fields.parent_task else { return Ok(None) };
    Ok(Some(resolve::task(api, &TaskRef::parse(reference)?, project)?.id))
}

pub fn priority(value: &str) -> Result<u64, CliError> {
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

fn identifiers(values: &[String]) -> Vec<LabelId> {
    values.iter().map(|value| LabelId::parse(value)).collect()
}

pub fn label_ids(
    api: &dyn Api,
    inputs: &[String],
    project: Option<&BoardId>,
    always_fetch: bool,
) -> Result<Vec<String>, CliError> {
    if inputs.is_empty() || (!always_fetch && inputs.iter().all(|input| is_label_id(input))) {
        return Ok(inputs.to_vec());
    }
    let project = project.ok_or_else(|| missing("--project <id> to resolve label names"))?;
    let (status, text) = api.request(Method::Get, &format!("/mcp/projects/{project}/labels"), None)?;
    if access_denied(status, &text) {
        return Err(not_a_member(status, project));
    }
    let labels = Reply::<LabelListResponse>::decode(status, &text)?.data.labels;
    let find = |input: &String| {
        if is_label_id(input) {
            return Ok(input.clone());
        }
        let matched = labels.iter().find(|label| label.name.eq_ignore_ascii_case(input));
        matched.map(|label| label.id.to_string()).ok_or_else(|| {
            let names: Vec<&str> = labels.iter().map(|label| label.name.as_str()).collect();
            CliError::NotFound(format!("label not found: {input}; labels may only contain: {}", names.join(", ")))
        })
    };
    inputs.iter().map(find).collect()
}

pub fn confirm_section(api: &dyn Api, task_id: &TaskId, section: u64) -> Result<(), CliError> {
    let (status, text) = api.request(Method::Get, &format!("/mcp/tasks?task_id={task_id}"), None)?;
    let section = i64::try_from(section).ok();
    let task_id = i64::try_from(task_id.get().get()).ok();
    let reply: Value = serde_json::from_str(&text).unwrap_or_default();
    if (200..300).contains(&status) && section.is_some_and(|section| readback_shows(&reply, task_id, section)) {
        return Ok(());
    }
    Err(CliError::Server(
        "the section change was not confirmed by a readback. Next: read the task back, then retry the section change if it is still in the old section".into(),
    ))
}

fn readback_shows(reply: &Value, task_id: Option<i64>, section: i64) -> bool {
    if !reply.is_object() || reply["success"] == false {
        return false;
    }
    let shows = |task: &Value| {
        let nested = &task["section"];
        task.is_object()
            && integer_field(task, "id").is_none_or(|id| Some(id) == task_id)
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
            (5, 1)
        );
    }

    #[test]
    fn a_dry_run_creates_and_uploads_nothing() {
        let preview = r#"{"success":true,"dry_run":true,"valid":true,"would":{"project_id":15,"title":"T"}}"#;
        let body = json!({"project_id": 15, "title": "T", "dry_run": true});
        let plain = ["create", "--project", "15", "--title", "T", "--dry-run"];
        let attached = [&plain[..], &["--attach", "https://example.test/a.png"][..]].concat();
        for args in [&plain[..], &attached[..]] {
            let (result, calls) = run(args, &[(200, preview)]);
            assert_eq!(calls, [post("/mcp/tasks/create", body.clone())], "{args:?}");
            assert_eq!(result.unwrap(), serde_json::from_str::<serde_json::Value>(preview).unwrap());
        }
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
