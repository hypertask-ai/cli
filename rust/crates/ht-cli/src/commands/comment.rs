use std::path::PathBuf;

use clap::{Args, Subcommand};
use ht_api::Reply;
use ht_api::comments::{
    AddCommentRequest, AddCommentResponse, CommentListResponse, ListCommentsRequest, UpdateCommentRequest,
};
use ht_api::generated::ImproveTextRequest;
use ht_api::tasks::ContentType;
use ht_core::http::decode;
use ht_core::http::serde::Serialize;
use ht_core::ids::{CommentId, TaskId};
use ht_core::query::encode;
use ht_core::{Api, CliError};
use serde_json::{Map, Value};

use super::attachments;
use super::idempotency::KeyArg;
use super::resolve::identifier;
use super::rich_text::{html_or_markdown, improve_command};
use super::task::{Ticket, invalid};
use super::{ListArgs, missing, option_list, positive, read_file, render, usage};

const MAX_TEXT: usize = 1024 * 1024;
const KINDS: [&str; 3] = ["question", "qa", "done"];
const LOGGED: &str =
    "Saved to the agent log (no comment, nobody notified). Use --kind question|qa|done to post a comment for people.";
const CHECK_IMPROVED: &str = concat!(
    "read the ticket with: hypertask comment list <ticket>. Retry only if the comment is missing; ",
    "--improve writes new text on each run, so an idempotency key cannot stop a duplicate."
);
const NOT_UPLOADED: &str = "Attachments were not uploaded because no comment was created. Use --kind question|qa|done to post with attachments.";

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct ReactionRequest<'a> {
    emoji: &'a str,
    active: bool,
}

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde", rename_all = "camelCase")]
struct OpenRunRequest<'a> {
    task_id: TaskId,
    source: &'a str,
}

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct RunActivityRequest<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    text: &'a str,
}

#[derive(Subcommand, Debug)]
pub enum CommentCommand {
    #[command(about = "List comments on a task")]
    List(Box<ListCommentsArgs>),
    #[command(
        about = "Add comment to task",
        long_about = "Add comment to task\nA Question: comment that @mentions a person using a real mention shows up in their Inbox, split Decisions when enabled: https://app.hypertask.ai/inbox?split=Decisions."
    )]
    Add(Box<AddArgs>),
    #[command(about = "Add an emoji reaction to a comment")]
    React(ReactArgs),
    #[command(about = "Remove your emoji reaction from a comment")]
    Unreact(ReactArgs),
    #[command(about = "Update comment")]
    Update(EditArgs),
    #[command(about = "Delete comment")]
    Delete {
        #[arg(value_name = "id")]
        id: String,
    },
}

#[derive(Args, Debug)]
pub struct ListCommentsArgs {
    #[arg(value_name = "ticket-or-task-id")]
    ticket: Option<String>,
    #[arg(long, value_name = "id", help = "Project ID; treats a numeric task reference as its board index")]
    project: Option<String>,
    #[arg(
        long = "task",
        alias = "ticket",
        value_name = "id-or-ticket",
        help = "Ticket or task id, as an alternative to the positional argument"
    )]
    task: Option<String>,
    #[command(flatten)]
    list: ListArgs,
    #[arg(long, help = "Include task activity alongside comments")]
    include_activity: bool,
}

#[derive(Args, Debug)]
pub struct AddArgs {
    #[arg(value_name = "ticket-or-task-id")]
    ticket: Option<String>,
    #[arg(value_name = "text")]
    words: Option<String>,
    #[arg(long, value_name = "id", help = "Project ID; treats a numeric task reference as its board index")]
    project: Option<String>,
    #[arg(
        long = "task",
        alias = "ticket",
        value_name = "id-or-ticket",
        help = "Ticket or task id, as an alternative to the positional argument"
    )]
    task: Option<String>,
    #[arg(
        long,
        allow_hyphen_values = true,
        value_name = "text",
        help = "Comments and descriptions are HTML. Wrap content in block tags. Never embed images; attach files with --attach. Bare text is wrapped in paragraphs."
    )]
    text: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "body", help = "Alias for --text")]
    body: Option<String>,
    #[arg(
        long,
        value_name = "path",
        help = "Read comment text from a file; the file holds HTML, same as --text (add --markdown for Markdown)"
    )]
    file: Option<PathBuf>,
    #[arg(
        long,
        value_name = "question|qa|done",
        help = "Post a question, QA result, or completion comment for people"
    )]
    kind: Option<String>,
    #[arg(long, help = "Send the comment unchanged for server-side Markdown conversion")]
    markdown: bool,
    #[arg(
        long = "reply-to-comment-id",
        value_name = "id",
        help = "Invoking comment ID when an agent answers a direct comment mention"
    )]
    _reply_to_comment_id: Option<String>,
    #[arg(
        long = "reply-to-invocation-id",
        value_name = "id",
        help = "Invocation notification ID when an agent answers a description mention"
    )]
    _reply_to_invocation_id: Option<String>,
    #[arg(long, value_name = "path-or-url", help = "Attach local file or http(s) URL to comment (repeatable)")]
    attach: Vec<String>,
    #[arg(long, help = "Run the text through the AI writer before posting (default: improve-readability)")]
    improve: bool,
    #[arg(
        long,
        value_name = "name",
        help = "Which AI rewrite to run with --improve: improve-readability (default), fix-spelling, summarize, make-shorter, or translate:<language>"
    )]
    improve_command: Option<String>,
    #[command(flatten)]
    key: KeyArg,
}

#[derive(Args, Debug)]
pub struct ReactArgs {
    #[arg(value_name = "id")]
    id: String,
    #[arg(long, allow_hyphen_values = true, value_name = "emoji", help = "Emoji to add or remove")]
    emoji: String,
}

#[derive(Args, Debug)]
pub struct EditArgs {
    #[arg(value_name = "id")]
    id: String,
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "New comment text")]
    text: Option<String>,
    #[arg(long, value_name = "path", help = "Read the new comment text from a file, same as --text")]
    file: Option<PathBuf>,
}

pub fn run(api: &dyn Api, command: &CommentCommand, json: bool) -> Result<String, CliError> {
    match command {
        CommentCommand::List(args) => list(api, args).map(|reply| render(&reply)),
        CommentCommand::Add(args) => add(api, args, json),
        CommentCommand::React(args) => react(api, args, true).map(|reply| render(&reply)),
        CommentCommand::Unreact(args) => react(api, args, false).map(|reply| render(&reply)),
        CommentCommand::Update(args) => {
            let text = match (&args.file, &args.text) {
                (Some(path), _) => read_file(path, MAX_TEXT)?,
                (None, Some(text)) => text.clone(),
                (None, None) => return Err(missing("--text <text> or --file <path>")),
            };
            let body = ht_api::body(&UpdateCommentRequest { text })?;
            api.patch(&comment_path(&args.id)?, &body).map(|reply| render(&reply))
        }
        CommentCommand::Delete { id } => api.delete(&comment_path(id)?).map(|reply| render(&reply)),
    }
}

pub fn run_activity(api: &dyn Api, command: &CommentCommand, json: bool) -> Result<String, CliError> {
    match command {
        CommentCommand::Add(args) => log(api, args, json),
        CommentCommand::List(_)
        | CommentCommand::React(_)
        | CommentCommand::Unreact(_)
        | CommentCommand::Update(_)
        | CommentCommand::Delete { .. } => run(api, command, json),
    }
}

fn comment_path(id: &str) -> Result<String, CliError> {
    let id = CommentId::parse(&positive(id, "comment id")?.to_string())?;
    Ok(format!("/mcp/comments/{id}"))
}

fn list(api: &dyn Api, args: &ListCommentsArgs) -> Result<Value, CliError> {
    let reference = identifier(args.ticket.as_deref(), args.task.as_deref())?;
    let request = ListCommentsRequest {
        target: Ticket::new(api, reference, args.project.as_deref())?.lookup_target()?,
        include_activity: args.include_activity,
    };
    let path = request.path(|path| args.list.apply(path))?;
    let reply = api.get(path.as_str())?;
    if args.list.is_projected() {
        return Reply::<CommentListResponse<Map<String, Value>>>::parse(reply).map(with_has_more);
    }
    Reply::<CommentListResponse>::parse(reply).map(with_has_more)
}

fn with_has_more<R>(mut reply: Reply<CommentListResponse<R>>) -> Value {
    if reply.data.has_more.is_none() {
        reply.raw["has_more"] = reply.data.more_follow().into();
    }
    reply.raw
}

fn react(api: &dyn Api, args: &ReactArgs, active: bool) -> Result<Value, CliError> {
    let path = format!("{}/reactions", comment_path(&args.id)?);
    api.post(&path, Some(&ht_api::body(&ReactionRequest { emoji: &args.emoji, active })?))
}

fn text_of(args: &AddArgs) -> Result<String, CliError> {
    if let Some(path) = &args.file {
        return read_file(path, MAX_TEXT);
    }
    let given = args.words.as_ref().or(args.text.as_ref()).or(args.body.as_ref());
    given.cloned().ok_or_else(|| missing("--text <text>"))
}

fn add(api: &dyn Api, args: &AddArgs, json: bool) -> Result<String, CliError> {
    if let Some(kind) = &args.kind
        && !KINDS.contains(&kind.as_str())
    {
        return Err(usage("--kind must be one of: question, qa, done"));
    }
    if args.improve_command.is_some() && !args.improve {
        return Err(usage("--improve-command requires --improve"));
    }
    let key = args.key.resolve()?;
    let mut text = text_of(args)?;
    let reference = identifier(args.ticket.as_deref(), args.task.as_deref())?;
    let mut ticket = Ticket::new(api, reference, args.project.as_deref())?;
    ticket.check_write()?;
    let attach = option_list(&args.attach);
    attachments::validate_inputs(&attach)?;
    if args.improve {
        text = improve(api, &mut ticket, &text, args.improve_command.as_deref())?;
    } else {
        text = html_or_markdown(&text, args.markdown);
    }
    let request = AddCommentRequest {
        target: ticket.lookup_target()?,
        text,
        kind: args.kind.clone(),
        content_type: args.markdown.then_some(ContentType::Markdown),
        has_attachments: !attach.is_empty(),
        idempotency_key: key.as_str().to_owned(),
    };
    let step = if args.improve { CHECK_IMPROVED.to_owned() } else { key.retry_step() };
    publish(api, &ticket, &request, &attach, json).map_err(|error| error.with_retry_step(&step))
}

fn publish(
    api: &dyn Api,
    ticket: &Ticket,
    request: &AddCommentRequest,
    attach: &[String],
    json: bool,
) -> Result<String, CliError> {
    let (status, text) = api.create("/mcp/comments", &ht_api::body(request)?, &request.idempotency_key)?;
    let reply = decode(status, &text)?;
    if reply.is_null() {
        return Ok(render(&reply));
    }
    let mut reply = Reply::<AddCommentResponse>::parse(reply)?;
    if reply.data.routed_to.as_deref() == Some("log") {
        if !attach.is_empty() {
            eprintln!("{NOT_UPLOADED}");
        }
        return Ok(if json { render(&reply.raw) } else { LOGGED.to_owned() });
    }
    if !attach.is_empty() {
        let comment = reply.data.comment.ok_or_else(|| invalid("the new comment has no id"))?;
        reply.raw["attachments_uploaded"] = ticket.attach(Some(&comment.id), attach)?;
    }
    Ok(render(&reply.raw))
}

fn improve(api: &dyn Api, ticket: &mut Ticket, text: &str, command: Option<&str>) -> Result<String, CliError> {
    let project = ticket.task()?.project_id;
    let command = improve_command(command.unwrap_or("improve-readability"))?;
    let request =
        ImproveTextRequest { project_id: project, task_id: None, text: text.to_owned(), command: Some(command) };
    let reply = api.post("/mcp/ai/improve", Some(&ht_api::body(&request)?))?;
    reply.get("html").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| invalid("the rewrite has no html"))
}

fn log(api: &dyn Api, args: &AddArgs, json: bool) -> Result<String, CliError> {
    if args.kind.is_some() || !args.attach.is_empty() || args.improve || args.improve_command.is_some() {
        return Err(usage("Agent log notes do not support --kind, --attach or --improve. Use comment add for people."));
    }
    let text = text_of(args)?;
    if text.trim_matches([' ', '\t', '\r', '\n']).is_empty() {
        return Err(missing("--text <text>"));
    }
    let key = args.key.resolve()?;
    let reference = identifier(args.ticket.as_deref(), args.task.as_deref())?;
    let mut ticket = Ticket::new(api, reference, args.project.as_deref())?;
    ticket.check_write()?;
    let open = OpenRunRequest { task_id: ticket.task()?.id, source: "runtime" };
    let opened = api.post("/mcp/agents/runs", Some(&ht_api::body(&open)?))?;
    let Some(run) = opened.pointer("/run/id").and_then(Value::as_str).filter(|id| !id.is_empty()) else {
        return Err(invalid("the agent run has no id"));
    };
    let path = format!("/mcp/agents/runs/{}/activities", encode(run));
    let body = ht_api::body(&RunActivityRequest { kind: "thought", text: &text })?;
    let reply = key.post(api, &path, &body).map_err(|error| error.with_retry_step(&key.retry_step()))?;
    Ok(if json { render(&reply) } else { LOGGED.to_owned() })
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use ht_core::CliError;
    use serde_json::json;

    use crate::commands::fake::FakeApi;
    use crate::commands::task::tests::{Sent, get, post};
    use crate::{Cli, Command};

    const FOUND: &str = r#"{"tasks":[{"id":94391,"projectId":15}]}"#;

    fn run(args: &[&str], replies: &[(u16, &str)]) -> (Result<String, CliError>, Vec<Sent>) {
        let api = FakeApi::new(replies);
        let cli = Cli::try_parse_from([&["hypertask"][..], args].concat()).unwrap();
        let result = match &cli.command {
            Command::Comment { command } => super::run(&api, command, cli.json),
            Command::Activity { command } => super::run_activity(&api, command, cli.json),
            _ => panic!("{args:?}"),
        };
        let sent = api.calls().into_iter().map(|(method, path, body)| (method.as_str().to_owned(), path, body));
        (result, sent.collect())
    }

    fn sent(args: &[&str], replies: &[(u16, &str)]) -> Vec<Sent> {
        let (result, calls) = run(args, replies);
        result.unwrap();
        calls
    }

    fn refused(args: &[&str], replies: &[(u16, &str)]) -> (u8, usize) {
        let (result, calls) = run(args, replies);
        (result.unwrap_err().exit_code(), calls.len())
    }

    fn temp_file(name: &str, text: &str) -> String {
        let path = std::env::temp_dir().join(format!("ht-comment-{}-{name}", std::process::id()));
        std::fs::write(&path, text).unwrap();
        path.display().to_string()
    }

    #[test]
    fn list_reads_the_ticket_and_reports_has_more() {
        let reply = r#"{"success":true,"comments":[{"id":1}],"total":3,"offset":0}"#;
        let args = ["--json", "comment", "list", "HTPR-7546", "--include-activity", "--limit", "5"];
        let (result, calls) = run(&args, &[(200, reply)]);
        assert_eq!(calls, vec![get("/mcp/comments?ticket_number=HTPR-7546&limit=5&include_activity=true")]);
        let printed: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
        assert_eq!(printed["has_more"], true);
        let kept = r#"{"comments":[],"has_more":false,"total":9}"#;
        let (result, _) = run(&["comments", "list", "--ticket", "HTPR-1"], &[(200, kept)]);
        assert_eq!(result.unwrap(), kept);
    }

    #[test]
    fn list_resolves_a_bare_number_to_its_task_id() {
        let task = r#"{"success":true,"tasks":[{"id":6162,"projectId":15,"ticketNumber":"HTPR-8082"}]}"#;
        let calls =
            sent(&["comment", "list", "--task", "6162", "--limit", "1"], &[(200, task), (200, r#"{"comments":[]}"#)]);
        assert_eq!(calls[1], get("/mcp/comments?task_id=6162&limit=1"));
        for bad in ["[]", "{}", r#"{"items":[]}"#, r#"{"comments":[{"commentId":1}]}"#, r#"{"comments":[{"id":true}]}"#]
        {
            assert_eq!(refused(&["comment", "list", "HTPR-1"], &[(200, bad)]), (7, 1), "{bad}");
        }
        let projected = r#"{"comments":[{"text":"x"}],"has_more":false}"#;
        let (result, _) = run(&["comment", "list", "HTPR-1", "--fields", "text"], &[(200, projected)]);
        assert_eq!(result.unwrap(), projected);
    }

    #[test]
    fn add_wraps_bare_text_and_sends_kind_and_markdown() {
        let positional = sent(&["comment", "add", "HTPR-6501", "First paragraph\n\nSecond paragraph"], &[]);
        let body = json!({"ticket_number": "HTPR-6501", "text": "<p>First paragraph</p><p>Second paragraph</p>"});
        assert_eq!(positional, vec![post("/mcp/comments", body)]);
        for kind in ["question", "qa", "done"] {
            let calls = sent(&["comment", "add", "HTPR-7341", "--text", "<p>Test</p>", "--kind", kind], &[]);
            let body = json!({"ticket_number": "HTPR-7341", "text": "<p>Test</p>", "kind": kind});
            assert_eq!(calls, vec![post("/mcp/comments", body)]);
        }
        let markdown = sent(&["comment", "add", "--task", "id:6162", "--body", "**hi**", "--markdown"], &[]);
        let body = json!({"task_id": 6162, "text": "**hi**", "content_type": "markdown"});
        assert_eq!(markdown, vec![post("/mcp/comments", body)]);
    }

    #[test]
    fn add_reads_html_from_a_file() {
        let path = temp_file("add.html", "<p>from file</p>\n<ul><li>one</li></ul>\n");
        let calls = sent(&["comment", "add", "HTPR-7341", "--file", &path], &[]);
        let body = json!({"ticket_number": "HTPR-7341", "text": "<p>from file</p>\n<ul><li>one</li></ul>"});
        assert_eq!(calls, vec![post("/mcp/comments", body)]);
    }

    #[test]
    fn add_improves_the_text_first() {
        let args =
            ["comment", "add", "HTPR-6574", "--improve", "--improve-command", "summarize", "--text", "<p>Draft</p>"];
        let calls =
            sent(&args, &[(200, r#"{"tasks":[{"id":42349,"projectId":15}]}"#), (200, r#"{"html":"<p>Summary</p>"}"#)]);
        assert_eq!(
            calls[1],
            post("/mcp/ai/improve", json!({"project_id": 15, "text": "<p>Draft</p>", "command": "Summarize"}))
        );
        assert_eq!(calls[2], post("/mcp/comments", json!({"ticket_number": "HTPR-6574", "text": "<p>Summary</p>"})));
    }

    #[test]
    fn add_refuses_bad_input_before_http() {
        for kind in ["chatter", "Question", ""] {
            assert_eq!(refused(&["comment", "add", "HTPR-1", "--text", "x", "--kind", kind], &[]), (2, 0));
        }
        assert_eq!(
            refused(&["comment", "add", "HTPR-1", "--text", "x", "--improve-command", "summarize"], &[]),
            (2, 0)
        );
        assert_eq!(refused(&["comment", "add", "HTPR-1"], &[]), (2, 0));
        assert_eq!(refused(&["comment", "add", "--text", "x"], &[]), (2, 0));
        assert_eq!(refused(&["comment", "add", "HTPR-1", "--text", "x", "--attach", "/no/such/file.png"], &[]), (2, 0));
    }

    #[test]
    fn add_says_when_the_note_went_to_the_agent_log() {
        let logged = r#"{"success":true,"routedTo":"log"}"#;
        let (result, _) = run(&["comment", "add", "HTPR-1", "--text", "x"], &[(200, logged)]);
        assert_eq!(result.unwrap(), super::LOGGED);
        let (result, _) = run(&["--json", "comment", "add", "HTPR-1", "--text", "x"], &[(200, logged)]);
        assert_eq!(result.unwrap(), logged);
    }

    #[test]
    fn add_uploads_attachments_to_the_new_comment() {
        let created = r#"{"success":true,"comment":{"id":77}}"#;
        let linked = r#"{"success":true,"attachments":[{"id":5}]}"#;
        let url = "https://example.com/shot.png";
        let calls = sent(
            &["comment", "add", "HTPR-1", "--text", "<p>x</p>", "--attach", url],
            &[(200, created), (200, linked)],
        );
        let body = json!({"ticket_number": "HTPR-1", "text": "<p>x</p>", "has_attachments": true});
        assert_eq!(calls[0], post("/mcp/comments", body));
        assert_eq!(calls[1].2.as_ref().unwrap()["comment_id"], 77);
        let (result, _) = run(&["comment", "add", "HTPR-1", "--text", "x", "--attach", url], &[(200, "{}")]);
        assert_eq!(result.unwrap_err().exit_code(), 7);
    }

    #[test]
    fn reactions_updates_and_deletes_use_the_comment_route() {
        let react = sent(&["comment", "react", "216402", "--emoji", "👍"], &[]);
        assert_eq!(react, vec![post("/mcp/comments/216402/reactions", json!({"emoji": "👍", "active": true}))]);
        let unreact = sent(&["comment", "unreact", "216402", "--emoji", "👍"], &[]);
        assert_eq!(unreact[0].2, Some(json!({"emoji": "👍", "active": false})));
        let path = temp_file("edit.html", "<p>edited</p>\n<ul><li>one</li></ul>");
        let edited = sent(&["comment", "update", "119", "--file", &path], &[]);
        let want = (
            "PATCH".to_owned(),
            "/mcp/comments/119".to_owned(),
            Some(json!({"text": "<p>edited</p>\n<ul><li>one</li></ul>"})),
        );
        assert_eq!(edited, vec![want]);
        assert_eq!(refused(&["comment", "update", "119"], &[]), (2, 0));
        for bad in ["0", "abc", "HTPR-1"] {
            assert_eq!(refused(&["comment", "delete", bad], &[]), (2, 0), "{bad}");
        }
        assert_eq!(
            sent(&["comment", "delete", "119"], &[]),
            vec![("DELETE".to_owned(), "/mcp/comments/119".to_owned(), None)]
        );
        assert!(Cli::try_parse_from(["hypertask", "comment", "react", "216402"]).is_err());
    }

    #[test]
    fn requests_serialize_to_the_exact_wire_json() {
        let reaction = super::ReactionRequest { emoji: "👍", active: false };
        assert_eq!(ht_api::body(&reaction).unwrap().to_string(), r#"{"emoji":"👍","active":false}"#);
        let run = super::OpenRunRequest { task_id: super::TaskId::parse("7").unwrap(), source: "runtime" };
        assert_eq!(ht_api::body(&run).unwrap().to_string(), r#"{"taskId":7,"source":"runtime"}"#);
        let note = super::RunActivityRequest { kind: "thought", text: "Hi" };
        assert_eq!(ht_api::body(&note).unwrap().to_string(), r#"{"type":"thought","text":"Hi"}"#);
    }

    #[test]
    fn activity_add_writes_the_agent_log() {
        let replies =
            [(200, FOUND), (200, r#"{"success":true,"run":{"id":"run/one"}}"#), (200, r#"{"activity":{"id":"n"}}"#)];
        for input in [&["--text", "Agent note"][..], &["--body", "Agent note"], &["Agent note"]] {
            let args = [&["activity", "add", "HTPR-6501"][..], input].concat();
            let (result, calls) = run(&args, &replies);
            assert_eq!(result.unwrap(), super::LOGGED);
            assert_eq!(calls[0], get("/mcp/tasks?ticket_number=HTPR-6501"));
            assert_eq!(calls[1], post("/mcp/agents/runs", json!({"taskId": 94391, "source": "runtime"})));
            let note = json!({"type": "thought", "text": "Agent note"});
            assert_eq!(calls[2], post("/mcp/agents/runs/run%2Fone/activities", note));
        }
        let (result, _) = run(&["--json", "activity", "add", "HTPR-6501", "--text", "Agent note"], &replies);
        assert_eq!(result.unwrap(), r#"{"activity":{"id":"n"}}"#);
    }

    #[test]
    fn activity_add_refuses_comment_only_flags_and_bad_runs() {
        assert_eq!(refused(&["activity", "add", "HTPR-6501", "--text", "  "], &[]), (2, 0));
        assert_eq!(refused(&["activity", "add", "HTPR-6501", "--text", "x", "--kind", "qa"], &[]), (2, 0));
        assert_eq!(
            refused(&["activity", "add", "HTPR-6501", "--text", "x"], &[(200, FOUND), (200, r#"{"run":{}}"#)]),
            (7, 2)
        );
        let listed = sent(&["activity", "list", "HTPR-1"], &[(200, r#"{"comments":[]}"#)]);
        assert_eq!(listed, vec![get("/mcp/comments?ticket_number=HTPR-1")]);
    }
}
