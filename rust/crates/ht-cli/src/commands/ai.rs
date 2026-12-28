use clap::{Args, Subcommand};
use ht_api::generated::ImproveTextRequest;
use ht_core::http::serde::Serialize;
use ht_core::{Api, CliError, Query};
use serde_json::Value;

use super::resolve::{self, TaskRef, board_number};
use super::rich_text::improve_command;
use super::task::{invalid, positive_id};
use super::{idempotency, missing, read_stdin, usage};

const TEXT_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct ComposeTaskRequest<'a> {
    project_id: i64,
    compose: bool,
    prompt: &'a str,
    custom_instructions: &'a str,
}

/// Every field is always sent, even when empty.
#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct TaskWriterRequest<'a> {
    project_id: i64,
    prompt: &'a str,
    mode: &'a str,
    task_ids: Vec<i64>,
    task_title: &'a str,
    task_description: &'a str,
    custom_instructions: &'a str,
}

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct ApplyCommentRequest<'a> {
    task_id: i64,
    text: &'a str,
}

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct ApplyDraftRequest<'a> {
    task_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    priority: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    estimate: Option<u64>,
}

#[derive(Subcommand, Debug)]
pub enum AiCommand {
    #[command(
        about = "Draft or rewrite task content with the AI Task Writer, or file a new ticket from a rough note with --create"
    )]
    Write(WriteArgs),
    #[command(about = "Rewrite text with one of the editor's slash-menu AI commands")]
    Improve(ImproveArgs),
}

#[derive(Args, Debug)]
pub struct WriteArgs {
    #[arg(value_name = "prompt")]
    prompt: String,
    #[arg(long, value_name = "id", help = "Project ID (defaults to the task's board)")]
    project: Option<String>,
    #[arg(long, value_name = "ticket", help = "Ticket to use as context, e.g. HTPR-4650")]
    task: Option<String>,
    #[arg(
        long,
        help = "Write a new ticket from the prompt in one call, using the board as context. Needs --project; combine with neither --task nor --apply."
    )]
    create: bool,
    #[arg(
        long,
        value_name = "task-writer|write-with-ai",
        help = "task-writer drafts a description, write-with-ai drafts a comment"
    )]
    mode: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "Extra custom instructions for this run")]
    instructions: Option<String>,
    #[arg(long, help = "Write the result back to the task (requires --task)")]
    apply: bool,
}

#[derive(Args, Debug)]
pub struct ImproveArgs {
    #[arg(value_name = "text")]
    text: Option<String>,
    #[arg(
        long,
        value_name = "name",
        help = "improve-readability (default), fix-spelling, summarize, make-shorter, or translate:<language> (e.g. translate:German)"
    )]
    command: Option<String>,
    #[arg(long, value_name = "id", help = "Project ID (carries the team's AI settings)")]
    project: Option<String>,
    #[arg(long, value_name = "ticket", help = "Ticket to resolve the project from, e.g. HTPR-4650")]
    task: Option<String>,
}

struct TaskContext {
    id: Option<i64>,
    project: i64,
    title: String,
    description: String,
}

pub fn run(api: &dyn Api, command: &AiCommand) -> Result<Value, CliError> {
    match command {
        AiCommand::Write(args) if args.create => create_from_prompt(api, args),
        AiCommand::Write(args) => write(api, args),
        AiCommand::Improve(args) => improve(api, args),
    }
}

fn improve(api: &dyn Api, args: &ImproveArgs) -> Result<Value, CliError> {
    let command = improve_command(args.command.as_deref().unwrap_or("improve-readability"))?;
    let text = match &args.text {
        Some(text) => text.clone(),
        None => stdin_text()?,
    };
    let project = match &args.task {
        Some(ticket) => resolve::task(api, &TaskRef::parse(ticket)?, args.project.as_deref())?.project_id,
        None => board_number(args.project.as_deref().ok_or_else(|| missing("--project <id>"))?)?,
    };
    let request = ImproveTextRequest { project_id: project, task_id: None, text, command: Some(command) };
    api.post("/mcp/ai/improve", Some(&ht_api::body(&request)?))
}

fn stdin_text() -> Result<String, CliError> {
    let text = read_stdin()?;
    if text.len() > TEXT_LIMIT {
        return Err(usage(format!("cannot read stdin: the text is larger than {TEXT_LIMIT} bytes")));
    }
    Ok(text)
}

fn create_from_prompt(api: &dyn Api, args: &WriteArgs) -> Result<Value, CliError> {
    if args.task.is_some() || args.apply {
        return Err(usage("ai write --create files a new ticket; drop --task and --apply"));
    }
    let project = board_id(args.project.as_deref())?;
    let custom_instructions = args.instructions.as_deref().unwrap_or("");
    let request = ComposeTaskRequest { project_id: project, compose: true, prompt: &args.prompt, custom_instructions };
    idempotency::create(api, "/mcp/tasks/create", &ht_api::body(&request)?)
}

fn write(api: &dyn Api, args: &WriteArgs) -> Result<Value, CliError> {
    let mode = writer_mode(args.mode.as_deref().unwrap_or("task-writer"))?;
    let context = if let Some(ticket) = &args.task {
        task_context(api, ticket, args.project.as_deref())?
    } else {
        let project = board_id(args.project.as_deref())?;
        TaskContext { id: None, project, title: String::new(), description: String::new() }
    };
    let apply_to = match (args.apply, context.id) {
        (true, None) => return Err(missing("--task <ticket> for --apply")),
        (true, id) => id,
        (false, _) => None,
    };
    let request = TaskWriterRequest {
        project_id: context.project,
        prompt: &args.prompt,
        mode,
        task_ids: context.id.into_iter().collect(),
        task_title: &context.title,
        task_description: &context.description,
        custom_instructions: args.instructions.as_deref().unwrap_or(""),
    };
    let generated = api.post("/mcp/ai/task-writer", Some(&ht_api::body(&request)?))?;
    match apply_to {
        Some(task) => apply(api, generated, task, mode),
        None => Ok(generated),
    }
}

fn task_context(api: &dyn Api, ticket: &str, project: Option<&str>) -> Result<TaskContext, CliError> {
    let mut path = Query::new("/mcp/tasks");
    TaskRef::parse(ticket)?.add_query(&mut path, project)?;
    let reply = api.get(path.as_str())?;
    let rows = reply.get("tasks").and_then(Value::as_array).ok_or_else(|| invalid("the reply has no tasks list"))?;
    let [row] = rows.as_slice() else { return Err(CliError::NotFound("the requested task was not found".into())) };
    let number = |name: &str| row.get(name).and_then(Value::as_i64).ok_or_else(|| invalid("the task has no id"));
    let text = |name: &str| row.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
    Ok(TaskContext {
        id: Some(number("id")?),
        project: number("projectId")?,
        title: text("title"),
        description: text("description"),
    })
}

fn apply(api: &dyn Api, mut generated: Value, task: i64, mode: &str) -> Result<Value, CliError> {
    let produced =
        generated.get("mode").and_then(Value::as_str).ok_or_else(|| invalid("the AI writer sent no mode"))?;
    if produced != mode {
        return Err(invalid("the AI writer answered in a different mode"));
    }
    let html = generated.get("html").and_then(Value::as_str).unwrap_or_default();
    if mode == "write_with_ai" {
        idempotency::create(api, "/mcp/comments", &ht_api::body(&ApplyCommentRequest { task_id: task, text: html })?)?;
    } else {
        let request = ApplyDraftRequest {
            task_id: task,
            description: (!html.is_empty()).then_some(html),
            title: generated.get("title").and_then(Value::as_str),
            priority: generated.get("priority").and_then(Value::as_i64),
            estimate: generated.get("estimate").and_then(Value::as_u64),
        };
        api.post("/mcp/tasks/update", Some(&ht_api::body(&request)?))?;
    }
    generated["applied"] = true.into();
    Ok(generated)
}

fn writer_mode(value: &str) -> Result<&'static str, CliError> {
    match value {
        "task-writer" => Ok("task_writer"),
        "write-with-ai" => Ok("write_with_ai"),
        _ => Err(usage(format!("invalid mode: {value}; valid modes: task-writer, write-with-ai"))),
    }
}

fn board_id(project: Option<&str>) -> Result<i64, CliError> {
    positive_id(project.ok_or_else(|| missing("--project <id>"))?, "project")
}

#[cfg(test)]
mod tests {
    use ht_core::{CliError, Method};
    use serde_json::{Value, json};

    use crate::Command;
    use crate::commands::fake::{self, Call, FakeApi};

    const TASK: &str = r#"{"tasks":[{"id":49511,"projectId":15,"title":"Old","description":"<p>Old</p>"}]}"#;

    fn run(args: &[&str], replies: &[(u16, &str)]) -> (Result<Value, CliError>, Vec<Call>) {
        let api = FakeApi::new(replies);
        let Command::Ai { command } = fake::command(&[&["ai"][..], args].concat()) else { panic!("{args:?}") };
        (super::run(&api, &command), api.calls())
    }

    fn posted(path: &str, body: Value) -> Call {
        (Method::Post, path.into(), Some(body))
    }

    #[test]
    fn improve_rewrites_text_for_a_board_or_ticket() {
        let (result, calls) = run(&["improve", "teh text", "--project", "15", "--command", "fix-spelling"], &[]);
        result.unwrap();
        let body = json!({"project_id": 15, "text": "teh text", "command": "FixSpellingAndGrammar"});
        assert_eq!(calls, [posted("/mcp/ai/improve", body)]);
        let args = ["improve", "x", "--task", "HTPR-7", "--command", "translate:german"];
        let (result, calls) = run(&args, &[(200, TASK)]);
        result.unwrap();
        assert_eq!(calls[0], (Method::Get, "/mcp/tasks?ticket_number=HTPR-7".into(), None));
        let body = json!({"project_id": 15, "text": "x", "command": "Translate:German"});
        assert_eq!(calls[1], posted("/mcp/ai/improve", body));
    }

    #[test]
    fn write_sends_the_task_context() {
        let args = ["write", "Tighten it", "--task", "HTPR-7", "--instructions", "Short"];
        let (result, calls) = run(&args, &[(200, TASK)]);
        result.unwrap();
        assert_eq!(calls[0].1, "/mcp/tasks?ticket_number=HTPR-7");
        let mut body = json!({"project_id": 15, "prompt": "Tighten it", "mode": "task_writer", "task_ids": [49511]});
        body["task_title"] = json!("Old");
        body["task_description"] = json!("<p>Old</p>");
        body["custom_instructions"] = json!("Short");
        assert_eq!(calls[1], posted("/mcp/ai/task-writer", body));
        let wire = r#"{"project_id":15,"prompt":"Tighten it","mode":"task_writer","task_ids":[49511],"task_title":"Old","task_description":"<p>Old</p>","custom_instructions":"Short"}"#;
        assert_eq!(calls[1].2.as_ref().unwrap().to_string(), wire);
        let (result, calls) = run(&["write", "Idea", "--project", "15", "--mode", "write-with-ai"], &[]);
        result.unwrap();
        let mut body = json!({"project_id": 15, "prompt": "Idea", "mode": "write_with_ai", "task_ids": []});
        body["task_title"] = json!("");
        body["task_description"] = json!("");
        body["custom_instructions"] = json!("");
        assert_eq!(calls, [posted("/mcp/ai/task-writer", body)]);
    }

    #[test]
    fn apply_writes_the_draft_back_and_marks_it_applied() {
        let draft = r#"{"mode":"task_writer","html":"<p>New</p>","title":"New","priority":2,"estimate":"3"}"#;
        let (result, calls) = run(&["write", "Fix", "--task", "HTPR-7", "--apply"], &[(200, TASK), (200, draft)]);
        assert_eq!(result.unwrap()["applied"], true);
        let body = json!({"task_id": 49511, "description": "<p>New</p>", "title": "New", "priority": 2});
        assert_eq!(calls[2], posted("/mcp/tasks/update", body));
        let draft = r#"{"mode":"task_writer","estimate":3,"priority":2,"title":"","html":"H"}"#;
        let (_, calls) = run(&["write", "Fix", "--task", "HTPR-7", "--apply"], &[(200, TASK), (200, draft)]);
        let wire = r#"{"task_id":49511,"description":"H","title":"","priority":2,"estimate":3}"#;
        assert_eq!(calls[2].2.as_ref().unwrap().to_string(), wire);
        let comment = r#"{"mode":"write_with_ai","html":"<p>Hi</p>"}"#;
        let args = ["write", "Fix", "--task", "HTPR-7", "--apply", "--mode", "write-with-ai"];
        let (result, calls) = run(&args, &[(200, TASK), (200, comment)]);
        result.unwrap();
        assert_eq!(calls[2], posted("/mcp/comments", json!({"task_id": 49511, "text": "<p>Hi</p>"})));
        let (result, calls) = run(&args, &[(200, TASK), (200, r#"{"mode":"task_writer"}"#)]);
        assert_eq!((result.unwrap_err().exit_code(), calls.len()), (7, 2));
    }

    #[test]
    fn create_files_a_ticket_in_one_call() {
        let (result, calls) = run(&["write", "Rough note", "--create", "--project", "15"], &[]);
        result.unwrap();
        let body = json!({"project_id": 15, "compose": true, "prompt": "Rough note", "custom_instructions": ""});
        assert_eq!(calls, [posted("/mcp/tasks/create", body)]);
        let wire = r#"{"project_id":15,"compose":true,"prompt":"Rough note","custom_instructions":""}"#;
        assert_eq!(calls[0].2.as_ref().unwrap().to_string(), wire);
    }

    #[test]
    fn bad_input_is_refused_before_http() {
        let cases: [&[&str]; 6] = [
            &["write", "x", "--create", "--project", "15", "--task", "HTPR-7"],
            &["write", "x", "--create"],
            &["write", "x", "--project", "15", "--mode", "essay"],
            &["write", "x", "--project", "15", "--apply"],
            &["write", "x"],
            &["improve", "x", "--project", "15", "--command", "summarise"],
        ];
        for args in cases {
            let (result, calls) = run(args, &[]);
            assert_eq!((result.unwrap_err().exit_code(), calls.len()), (2, 0), "{args:?}");
        }
        let (result, _) = run(&["write", "x", "--task", "HTPR-7"], &[(200, r#"{"tasks":[]}"#)]);
        assert_eq!(result.unwrap_err().exit_code(), 4);
        assert!(fake::rejected(&["ai", "write"]) && fake::rejected(&["ai", "draft", "x"]));
    }
}
