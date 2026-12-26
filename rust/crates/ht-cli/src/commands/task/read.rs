use clap::Args;
use ht_api::Reply;
use ht_api::tasks::{MoveTaskRequest, TaskRecord, TaskTarget, UpdateTaskRequest};
use ht_core::query::encode;
use ht_core::{Api, CliError, Method, Query};
use serde_json::{Map, Value};

use super::write::confirm_section;
use super::{Ticket, with_task_link};
use crate::commands::resolve::{
    board_number, identifier, miss_note, normalized_ticket, read_note, section_id, task_id,
};
use crate::commands::{board, is_projection, missing, positive, usage};

#[derive(Args, Debug)]
pub struct GetArgs {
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
    #[arg(long, value_name = "names", help = "Comma-separated projection, for example title,section")]
    fields: Option<String>,
}

#[derive(Args, Debug)]
pub struct AgentLogArgs {
    #[arg(value_name = "ticket-or-task-id")]
    ticket: String,
    #[arg(long, value_name = "id", help = "Project ID; treats a numeric task reference as its board index")]
    project: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "n", help = "Number of entries (1-100, default 20)")]
    limit: Option<String>,
    #[arg(long, value_name = "uuid", help = "Filter by agent UUID")]
    agent: Option<String>,
}

#[derive(Args, Debug)]
pub struct TicketArgs {
    #[arg(value_name = "ticket-or-id")]
    ticket: String,
    #[arg(long, value_name = "id", help = "Project ID; treats a numeric task reference as its board index")]
    project: Option<String>,
}

#[derive(Args, Debug)]
pub struct RestoreArgs {
    #[command(flatten)]
    target: TicketArgs,
    #[arg(long, value_name = "id", help = "Description version ID")]
    version: String,
}

#[derive(Args, Debug)]
pub struct ContextArgs {
    #[arg(value_name = "ticket-or-id")]
    ticket: String,
    #[arg(long, value_name = "id", help = "Expected project ID (guards against mismatches)")]
    project: Option<String>,
    #[arg(long, help = "Return a shorter recent-comment subset")]
    summary: bool,
}

#[derive(Args, Debug)]
pub struct TreeArgs {
    #[arg(long, value_name = "ticket", help = "Ticket number (e.g. HTPR-15)")]
    ticket: Option<String>,
    #[arg(long, value_name = "id", help = "Numeric task ID")]
    task_id: Option<String>,
    #[arg(long, value_name = "n", help = "Max levels deep to show (default: full tree)")]
    depth: Option<String>,
}

#[derive(Args, Debug)]
pub struct RelationArgs {
    #[arg(value_name = "source")]
    source: String,
    #[arg(value_name = "target")]
    target: String,
    #[arg(
        long,
        value_name = "id",
        help = "Project ID; treats a numeric task reference on either side as its board index"
    )]
    project: Option<String>,
}

#[derive(Args, Debug)]
pub struct LinkArgs {
    #[command(flatten)]
    pair: RelationArgs,
    #[arg(
        long = "type",
        value_name = "type",
        help = "Relation type: RelatedTo (the default), BlockedBy, or BlockedTo"
    )]
    kind: Option<String>,
}

#[derive(Args, Debug)]
pub struct MoveArgs {
    #[arg(value_name = "ticket-or-task-id")]
    ticket: String,
    #[arg(value_name = "section", allow_hyphen_values = true)]
    destination: Option<String>,
    #[arg(long, value_name = "id", help = "Project ID; treats a numeric task reference as its board index")]
    project: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "name", help = "Destination section name within same board")]
    section: Option<String>,
    #[arg(long, value_name = "id", help = "Target project ID for a cross-board move")]
    to: Option<String>,
    #[arg(long, value_name = "id", help = "Target section ID in destination project (use with --to)")]
    to_section: Option<String>,
}

#[derive(Args, Debug)]
pub struct MoveBoardArgs {
    #[arg(value_name = "task-id")]
    task: String,
    #[arg(long, value_name = "id", help = "Target project ID")]
    target_project: String,
    #[arg(long, value_name = "id", help = "Target section ID")]
    target_section: Option<String>,
}

pub fn get(api: &dyn Api, args: &GetArgs) -> Result<Value, CliError> {
    let project = args.project.as_deref();
    let mut ticket = Ticket::new(api, identifier(args.ticket.as_deref(), args.task.as_deref())?, project)?;
    let mut path = ticket.query("/mcp/tasks")?;
    path.add_opt("fields", args.fields.as_deref());
    let projected = is_projection(args.fields.as_deref());
    let Some(number) = ticket.bare_number().filter(|_| project.is_none()) else {
        return Ok(Reply::tasks::<TaskRecord>(api.get(path.as_str())?, projected)?.raw);
    };
    let reply = api.get(path.as_str()).inspect_err(|err| {
        if err.exit_code() == 4 {
            eprintln!("{}", miss_note(number));
        }
    })?;
    let reply = Reply::tasks::<TaskRecord>(reply, projected)?;
    if let Some(note) = read_note(number, &reply.data.tasks) {
        eprintln!("{note}");
    }
    Ok(reply.raw)
}

pub fn agent_log(api: &dyn Api, args: &AgentLogArgs) -> Result<Value, CliError> {
    let limit = args.limit.as_deref().unwrap_or("20");
    let out_of_range = || usage("--limit must be an integer between 1 and 100");
    if !limit.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(out_of_range());
    }
    let limit = positive(limit, "limit")?;
    if limit > 100 {
        return Err(out_of_range());
    }
    let task = if args.project.is_some() {
        Ticket::new(api, &args.ticket, args.project.as_deref())?.task()?.id.to_string()
    } else {
        encode(&args.ticket)
    };
    let mut path = Query::new(&format!("/mcp/tasks/{task}/agent-activity"));
    path.add("limit", &limit.to_string()).add_opt("agent_id", args.agent.as_deref());
    api.get(path.as_str())
}

pub fn ticket_read(api: &dyn Api, args: &TicketArgs, base: &str) -> Result<Value, CliError> {
    let path = Ticket::new(api, &args.ticket, args.project.as_deref())?.query(base)?;
    api.get(path.as_str())
}

pub fn restore(api: &dyn Api, args: &RestoreArgs) -> Result<Value, CliError> {
    let mut body = Ticket::new(api, &args.target.ticket, args.target.project.as_deref())?.body()?;
    body.insert("version_id".into(), positive(&args.version, "version")?.into());
    api.post("/mcp/tasks/description-restore", Some(&body.into()))
}

pub fn context(api: &dyn Api, args: &ContextArgs) -> Result<Value, CliError> {
    ticket_context(api, &args.ticket, args.project.as_deref(), args.summary)
}

pub fn ticket_context(api: &dyn Api, ticket: &str, project: Option<&str>, summary: bool) -> Result<Value, CliError> {
    let found = Ticket::new(api, ticket, project)?.task()?;
    if let Some(project) = project
        && board_number(project)? != found.project_id
    {
        return Err(usage(format!("{ticket} is on project {}, not project {project}", found.project_id)));
    }
    let mut path = Query::new("/mcp/tasks/context");
    path.add("task_id", &found.id.to_string()).add("project_id", &found.project_id.to_string());
    if summary {
        path.add("summary", "true");
    }
    api.get(path.as_str())
}

pub fn tree(api: &dyn Api, args: &TreeArgs) -> Result<Value, CliError> {
    let mut path = Query::new("/mcp/tasks/tree");
    match (&args.ticket, &args.task_id) {
        (None, None) => return Err(missing("--ticket <ticket> or --task-id <id>")),
        (Some(_), Some(_)) => return Err(usage("use --ticket or --task-id, not both")),
        (Some(ticket), None) => {
            let normalized = normalized_ticket(ticket).ok_or_else(|| usage(format!("invalid ticket: {ticket}")))?;
            path.add("ticket_number", &normalized);
        }
        (None, Some(task_id)) => {
            path.add("task_id", task_id);
        }
    }
    path.add_opt("depth", args.depth.as_deref());
    api.get(path.as_str())
}

fn pair_body(api: &dyn Api, pair: &RelationArgs) -> Result<Map<String, Value>, CliError> {
    let project = pair.project.as_deref();
    let source = Ticket::new(api, &pair.source, project)?.task()?;
    let target = Ticket::new(api, &pair.target, project)?.task()?;
    let mut body = Map::new();
    body.insert("source_task_id".into(), source.id.into());
    body.insert("target_task_id".into(), target.id.into());
    Ok(body)
}

pub fn link(api: &dyn Api, args: &LinkArgs) -> Result<Value, CliError> {
    let mut body = pair_body(api, &args.pair)?;
    body.insert("relation_type".into(), args.kind.clone().into());
    api.post("/mcp/tasks/relations", Some(&body.into()))
}

pub fn unlink(api: &dyn Api, args: &RelationArgs) -> Result<Value, CliError> {
    let body = pair_body(api, args)?;
    api.call(Method::Delete, "/mcp/tasks/relations", Some(&body.into()))
}

pub fn related(api: &dyn Api, args: &TicketArgs) -> Result<Value, CliError> {
    let found = Ticket::new(api, &args.ticket, args.project.as_deref())?.task()?;
    api.get(&format!("/mcp/tasks/related?task_id={}", found.id))
}

pub fn move_task(api: &dyn Api, args: &MoveArgs) -> Result<Value, CliError> {
    let project = args.project.as_deref();
    let mut ticket = Ticket::new(api, &args.ticket, project)?;
    if let Some(target) = &args.to {
        let task_id = if ticket.bare_number().is_some() && project.is_none() {
            task_id(&args.ticket)?
        } else {
            ticket.task()?.id
        };
        let target_project_id = board(&positive(target, "to")?.to_string())?;
        let section = args.destination.as_deref().or(args.to_section.as_deref());
        let target_section_id = section.map(|section| section_id(api, &target_project_id, section)).transpose()?;
        return cross_board_move(api, &MoveTaskRequest { task_id, target_project_id, target_section_id });
    }
    let section = args.destination.as_deref().or(args.section.as_deref()).or(args.to_section.as_deref());
    let section = section.ok_or_else(|| missing("--section <name>"))?;
    let found = ticket.task()?;
    let section = section_id(api, &found.project_id, section)?;
    let mut request = UpdateTaskRequest::new(TaskTarget::Id { task_id: found.id.clone() });
    request.section_id = Some(section);
    let reply = api.post("/mcp/tasks/update", Some(&ht_api::body(&request)?))?;
    confirm_section(api, &found.id, section)?;
    with_task_link(reply)
}

pub fn move_board(api: &dyn Api, args: &MoveBoardArgs) -> Result<Value, CliError> {
    let target_section_id =
        args.target_section.as_deref().map(|section| positive(section, "target-section")).transpose()?;
    let request = MoveTaskRequest {
        task_id: task_id(&args.task)?,
        target_project_id: board(&positive(&args.target_project, "target-project")?.to_string())?,
        target_section_id,
    };
    cross_board_move(api, &request)
}

fn cross_board_move(api: &dyn Api, request: &MoveTaskRequest) -> Result<Value, CliError> {
    api.post("/mcp/tasks/move", Some(&ht_api::body(request)?))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::{get, last, post, refused, run, sent};

    const NONE: &str = r#"{"tasks":[]}"#;

    #[test]
    fn get_reads_tickets_ids_and_board_indexes() {
        let cases: [(&[&str], &str); 6] = [
            (&["get", "htpr-5661"], "/mcp/tasks?ticket_number=HTPR-5661"),
            (&["view", "htpr-5661"], "/mcp/tasks?ticket_number=HTPR-5661"),
            (&["get", "id:35672"], "/mcp/tasks?task_id=35672"),
            (&["get", "6162"], "/mcp/tasks?task_id=6162"),
            (
                &["show", "--ticket", "HTPR-8539", "--fields", "title,section"],
                "/mcp/tasks?ticket_number=HTPR-8539&fields=title%2Csection",
            ),
            (&["get", "HTPR-8509", "--task", "HTPR-8510"], "/mcp/tasks?ticket_number=HTPR-8509"),
        ];
        for (args, path) in cases {
            assert_eq!(sent(args, &[(200, NONE)]), [get(path)], "{args:?}");
        }
        for bad in ["{}", r#"{"tasks":[{"id":1,"projectId":15}]}"#, r#"{"tasks":[{"id":1,"name":"T","projectId":15}]}"#]
        {
            assert_eq!(refused(&["get", "HTPR-1"], &[(200, bad)]), (7, 1), "{bad}");
        }
        let by_index = [(200, r#"{"success":true,"tasks":[{"id":9001,"projectId":15}]}"#), (200, NONE), (200, NONE)];
        assert_eq!(last(&["get", "5661", "--project", "15"], &by_index), get("/mcp/tasks?task_id=9001"));
        let clash =
            [(200, r#"{"tasks":[{"id":100,"projectId":15}]}"#), (200, r#"{"tasks":[{"id":200,"projectId":15}]}"#)];
        assert_eq!(refused(&["get", "5834", "--project", "15"], &clash), (2, 2));
        assert_eq!(refused(&["get"], &[]), (2, 0));
    }

    #[test]
    fn agent_log_encodes_the_ticket_and_checks_the_limit() {
        let cases: [(&[&str], &str); 3] = [
            (
                &["agent-log", "HTPR-7620", "--limit", "5", "--agent", "11111111-1111-4111-8111-111111111111"],
                "/mcp/tasks/HTPR-7620/agent-activity?limit=5&agent_id=11111111-1111-4111-8111-111111111111",
            ),
            (&["agent-log", "35007"], "/mcp/tasks/35007/agent-activity?limit=20"),
            (
                &["agent-log", "HTPR-7620/?#", "--limit", "1", "--agent", "agent/one +&"],
                "/mcp/tasks/HTPR-7620%2F%3F%23/agent-activity?limit=1&agent_id=agent%2Fone%20%2B%26",
            ),
        ];
        for (args, path) in cases {
            assert_eq!(sent(args, &[]), [get(path)], "{args:?}");
        }
        for bad in ["0", "", "abc", "101", "-1", "1.5", "+1", "999999999999999999999999999999"] {
            assert_eq!(refused(&["agent-log", "HTPR-7620", "--limit", bad], &[]), (2, 0), "{bad}");
        }
        let replies =
            [(200, r#"{"tasks":[{"id":66778,"project_id":2060}]}"#), (200, r#"{"tasks":[{"id":42,"projectId":15}]}"#)];
        let calls = sent(&["agent-log", "1529", "--project", "2060", "--limit", "5"], &replies);
        assert_eq!(calls[2], get("/mcp/tasks/66778/agent-activity?limit=5"));
    }

    #[test]
    fn ticket_reads_and_relations_use_their_routes() {
        let relations = last(&["relations", "HTPR-8409", "--project", "15"], &[]);
        assert_eq!(relations, get("/mcp/tasks/relations?ticket_number=HTPR-8409&project_id=15"));
        let history = last(&["description-history", "HTPR-8409", "--project", "15"], &[]);
        assert_eq!(history, get("/mcp/tasks/description-versions?ticket_number=HTPR-8409&project_id=15"));
        let found = r#"{"tasks":[{"id":38870,"ticketNumber":"HTPR-8409","projectId":15}]}"#;
        assert_eq!(
            last(&["related", "HTPR-8409", "--project", "15"], &[(200, found)]),
            get("/mcp/tasks/related?task_id=38870")
        );
        let context = last(&["context", "HTPR-8409", "--summary"], &[(200, found)]);
        assert_eq!(context, get("/mcp/tasks/context?task_id=38870&project_id=15&summary=true"));
        assert_eq!(refused(&["context", "HTPR-8409", "--project", "16"], &[(200, found)]), (2, 1));
        let restore = last(&["description-restore", "HTPR-8409", "--version", "3"], &[]);
        assert_eq!(
            restore,
            post("/mcp/tasks/description-restore", json!({"ticket_number": "HTPR-8409", "version_id": 3}))
        );
        let linked = sent(
            &["link", "HTPR-1", "HTPR-2", "--type", "BlockedBy"],
            &[(200, found), (200, r#"{"tasks":[{"id":7,"projectId":15}]}"#)],
        );
        assert_eq!(
            linked[2],
            post(
                "/mcp/tasks/relations",
                json!({"source_task_id": 38870, "target_task_id": 7, "relation_type": "BlockedBy"})
            )
        );
        let unlinked = sent(&["unlink", "HTPR-1", "HTPR-2"], &[(200, found), (200, found)]);
        let body = json!({"source_task_id": 38870, "target_task_id": 38870});
        assert_eq!(unlinked[2], ("DELETE".into(), "/mcp/tasks/relations".into(), Some(body)));
        assert_eq!(
            last(&["link", "HTPR-1", "HTPR-2"], &[(200, found), (200, found)]).2.unwrap()["relation_type"],
            json!(null)
        );
    }

    #[test]
    fn tree_takes_one_ticket_or_task_id() {
        assert_eq!(
            last(&["tree", "--ticket", "htpr-15", "--depth", "2"], &[]),
            get("/mcp/tasks/tree?ticket_number=HTPR-15&depth=2")
        );
        assert_eq!(last(&["tree", "--task-id", "42"], &[]), get("/mcp/tasks/tree?task_id=42"));
        for bad in [&["tree"][..], &["tree", "--ticket", "HTPR-1", "--task-id", "4"], &["tree", "--ticket", "123-4"]] {
            assert_eq!(refused(bad, &[]), (2, 0), "{bad:?}");
        }
    }

    #[test]
    fn move_across_boards_keeps_a_bare_number_as_a_task_id() {
        let plain = last(&["move", "66778", "--to", "15"], &[]);
        assert_eq!(plain, post("/mcp/tasks/move", json!({"task_id": 66778, "target_project_id": 15})));
        let replies =
            [(200, r#"{"tasks":[{"id":66778,"project_id":2060}]}"#), (200, r#"{"tasks":[{"id":42,"projectId":15}]}"#)];
        let calls = sent(&["move", "1529", "--project", "2060", "--to", "15"], &replies);
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[2], post("/mcp/tasks/move", json!({"task_id": 66778, "target_project_id": 15})));
        let board = last(&["move-project", "66778", "--target-project", "15", "--target-section", "4"], &[]);
        assert_eq!(
            board,
            post("/mcp/tasks/move", json!({"task_id": 66778, "target_project_id": 15, "target_section_id": 4}))
        );
    }

    #[test]
    fn a_section_move_is_confirmed_by_a_readback() {
        let replies = [
            (200, r#"{"success":true,"tasks":[{"id":66778,"project_id":2060}]}"#),
            (200, r#"{"success":true,"tasks":[{"id":42,"projectId":15}]}"#),
            (200, r#"{"sections":[{"id":11,"section_title":"Doing"}]}"#),
            (200, r#"{"success":true,"task":{"id":66778,"ticketNumber":"ABC-1529","projectId":2060}}"#),
            (200, r#"{"success":true,"tasks":[{"id":66778,"sectionId":11,"marker":"readback-only"}]}"#),
        ];
        for args in [
            &["move", "1529", "--project", "2060", "--section", "Doing"][..],
            &["move", "1529", "--project", "2060", "Doing"],
        ] {
            let (result, calls) = run(args, &replies);
            assert_eq!(calls[3], post("/mcp/tasks/update", json!({"task_id": 66778, "sectionId": 11})));
            assert_eq!(calls[4], get("/mcp/tasks?task_id=66778"));
            let printed = result.unwrap();
            assert_eq!(printed["task"]["link"]["url"], "https://app.hypertask.ai/detail/project-2060/1529");
            assert_eq!(printed.get("tasks"), None);
        }
        let stale = [
            (200, r#"{"success":true,"tasks":[{"id":35007,"projectId":101}]}"#),
            (200, r#"{"sections":[{"id":2,"section_title":"Done"}]}"#),
            (200, r#"{"success":true,"task":{"id":35007}}"#),
            (200, r#"{"success":true,"tasks":[{"id":35007,"sectionId":1}]}"#),
        ];
        assert_eq!(refused(&["move", "HTPR-6805", "--section", "Done"], &stale), (7, 4));
        let failed = [stale[0], stale[1], (503, r#"{"success":false,"error":"Move task failed: 503"}"#)];
        assert_eq!(refused(&["move", "HTPR-6805", "--section", "Done"], &failed), (7, 3));
        assert_eq!(refused(&["move", "HTPR-6805"], &[]), (2, 0));
    }
}
