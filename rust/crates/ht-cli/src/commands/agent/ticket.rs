use ht_api::generated::{AssignRequest, Intent};
use ht_api::tasks::{TaskTarget, UpdateTaskRequest};
use ht_core::CliError;
use ht_core::ids::{TaskId, TicketKey};
use serde_json::{Map, Value, json};

use super::guard::guard;
use super::state::{append_seen, paths};
use super::{HandArgs, JoinArgs, MoveArgs, SayArgs, Session, TicketArgs};
use crate::commands::lease::Lease;
use crate::commands::resolve::{self, TaskRef, integer_field};
use crate::commands::{board, idempotency, missing, positive, render, usage};

const USER_OWNER: &str =
    "agent owner is only available on an agent bearer token. User logins can use: hypertask context";

fn invalid(what: &str) -> CliError {
    CliError::Server(format!("the server reply has no {what}"))
}

fn normalized(ticket: &str) -> Result<String, CliError> {
    resolve::normalized_ticket(ticket).ok_or_else(|| usage(format!("invalid ticket: {ticket}")))
}

fn lookup(session: &Session, ticket: &TicketKey, args: &TicketArgs) -> Result<resolve::Task, CliError> {
    resolve::task(session.api, &TaskRef::Ticket(ticket.clone()), args.scope.project.as_deref())
}

/// Assigns or unassigns `agent`, or the calling agent when it is `None`.
fn change_agent(
    lease: &mut Lease,
    ticket: &TicketKey,
    task: &TaskId,
    agent: Option<&str>,
    intent: Intent,
) -> Result<Value, CliError> {
    let request = AssignRequest {
        task_id: None,
        ticket_number: Some(ticket.clone()),
        unique_index: None,
        project_id: None,
        intent: Some(intent),
        user_id: None,
        agent_id: agent.map(str::to_owned),
        assign_self: agent.is_none().then_some(true),
    };
    lease.post("/mcp/assignees/assign", &ht_api::body(&request)?, || Ok(task.clone()))
}

pub fn say(session: &Session, args: &SayArgs) -> Result<String, CliError> {
    let target = &args.target;
    let ticket = normalized(&target.ticket)?;
    let text = args.html.as_deref().or(args.text.as_deref()).or(args.body.as_deref());
    let text = text.ok_or_else(|| missing("comment text (or --text <html>)"))?;
    guard(session, target.scope.slug.as_deref(), Some(ticket.as_str()))?;
    let mut body = Map::new();
    body.insert("ticket_number".into(), ticket.clone().into());
    body.insert("text".into(), text.into());
    let replies = [
        ("HT_REPLY_TO_COMMENT_ID", "reply comment id", "reply_to_comment_id"),
        ("HT_REPLY_TO_INVOCATION_ID", "reply invocation id", "reply_to_invocation_id"),
    ];
    for (variable, label, field) in replies {
        if let Some(value) = (session.env)(variable) {
            body.insert(field.into(), positive(&value, label)?.into());
        }
    }
    let reply = idempotency::create(session.api, "/mcp/comments", &body.into())?;
    if let Some(id) = integer_field(&reply["comment"], "id") {
        let identity = target.scope.identity(None);
        if let Ok(paths) = paths(session, &identity) {
            append_seen(session, &paths, &identity, &ticket, id).ok();
        }
    }
    Ok(render(&reply))
}

pub fn assign_self(session: &Session, args: &TicketArgs, intent: &str) -> Result<String, CliError> {
    let ticket = resolve::ticket_key(&args.ticket)?;
    guard(session, args.scope.slug.as_deref(), Some(ticket.get()))?;
    let task = lookup(session, &ticket, args)?;
    let intent = if intent == "unassign" { Intent::Unassign } else { Intent::Assign };
    let reply = change_agent(&mut Lease::new(session.api), &ticket, &task.id, None, intent)?;
    Ok(render(&reply))
}

pub fn move_ticket(session: &Session, args: &MoveArgs) -> Result<String, CliError> {
    let target = &args.target;
    let ticket = resolve::ticket_key(&target.ticket)?;
    let section = args.column.as_deref().or(args.section.as_deref()).or(args.to.as_deref());
    let section = section.ok_or_else(|| missing("section (or --section <name>)"))?;
    guard(session, target.scope.slug.as_deref(), Some(ticket.get()))?;
    let task = lookup(session, &ticket, target)?;
    let section = resolve::section_id(session.api, &board(&task.project_id.to_string())?, section)?;
    let mut request = UpdateTaskRequest::new(TaskTarget::Ticket { ticket_number: ticket, project_id: None });
    request.section_id = Some(section);
    Ok(render(&session.api.post("/mcp/tasks/update", Some(&ht_api::body(&request)?))?))
}

pub fn hand(session: &Session, args: &HandArgs) -> Result<String, CliError> {
    let target = &args.target;
    let ticket = resolve::ticket_key(&target.ticket)?;
    guard(session, target.scope.slug.as_deref(), Some(ticket.get()))?;
    let task = lookup(session, &ticket, target)?;
    let mut lease = Lease::new(session.api);
    let reply = change_agent(&mut lease, &ticket, &task.id, Some(&args.agent), Intent::Assign)?;
    if !args.add {
        for agent in other_agents(&reply, &args.agent)? {
            change_agent(&mut lease, &ticket, &task.id, Some(agent), Intent::Unassign)?;
        }
    }
    Ok(render(&reply))
}

fn other_agents<'a>(reply: &'a Value, keep: &str) -> Result<Vec<&'a str>, CliError> {
    if !reply.is_object() {
        return Err(invalid("assignee object"));
    }
    let assignees = match reply.get("assignees") {
        None => return Ok(Vec::new()),
        Some(Value::Array(assignees)) => assignees,
        Some(_) => return Err(invalid("assignee list")),
    };
    let agents = assignees.iter().filter_map(|assignee| {
        let agent = assignee.get("agent").filter(|agent| agent.is_object())?;
        agent["id"].as_str().or_else(|| agent["agentId"].as_str())
    });
    Ok(agents.filter(|&agent| agent != keep).collect())
}

pub fn owner(session: &Session, human: bool) -> Result<String, CliError> {
    let hello = session.api.get("/mcp/hello")?;
    if hello["success"] != true {
        return Err(invalid("success flag"));
    }
    let user = hello.get("user").ok_or_else(|| invalid("user"))?;
    let agent = hello.get("agent").filter(|agent| agent.is_object()).ok_or_else(|| usage(USER_OWNER))?;
    let email = user["email"].as_str();
    let name = user["displayName"].as_str().or(email).ok_or_else(|| invalid("owner name"))?;
    let agent_name = agent["displayName"].as_str();
    if human {
        let mut text = format!("Owner: {name}");
        if let Some(email) = email {
            text = format!("{text} ({email})");
        }
        if let Some(agent_name) = agent_name {
            text = format!("{text}\nAgent: {agent_name}");
        }
        return Ok(text);
    }
    let mut owner = json!({"displayName": name});
    if let Some(email) = email {
        owner["email"] = email.into();
    }
    if let Some(id) = integer_field(user, "id") {
        owner["id"] = id.into();
    }
    let mut summary = json!({"success": true, "owner": owner});
    let mut identity = Map::new();
    if let Some(id) = agent["id"].as_str() {
        identity.insert("id".into(), id.into());
    }
    if let Some(agent_name) = agent_name {
        identity.insert("displayName".into(), agent_name.into());
    }
    if !identity.is_empty() {
        summary["agent"] = identity.into();
    }
    Ok(summary.to_string())
}

fn join_board(args: &JoinArgs) -> Result<u64, CliError> {
    let (project, board, positional) = (args.project.as_deref(), args.board.as_deref(), args.positional.as_deref());
    if let (Some(project), Some(board)) = (project, board)
        && project != board
    {
        return Err(usage("--project and --board disagree"));
    }
    let chosen = project.or(board);
    if let (Some(chosen), Some(positional)) = (chosen, positional)
        && chosen != positional
    {
        return Err(usage("--project and the positional board id disagree"));
    }
    positive(chosen.or(positional).ok_or_else(|| missing("project (or --project <id>)"))?, "project")
}

pub fn join(session: &Session, args: &JoinArgs) -> Result<String, CliError> {
    let board = join_board(args)?;
    let hello = session.api.get("/mcp/hello")?;
    let agent = hello.get("agent").filter(|agent| agent.is_object());
    let Some(id) = agent.and_then(|agent| agent["id"].as_str()) else {
        return Err(usage(format!(
            "agent join needs an agent token. \
             A human login adds the agent with: hypertask project invite {board} --user <agent-id>"
        )));
    };
    let reply = session.api.post(&format!("/mcp/projects/{board}/members"), Some(&json!({"userToAdd": id})))?;
    if !args.output.human {
        return Ok(render(&reply));
    }
    Ok(match agent.and_then(|agent| agent["displayName"].as_str()) {
        Some(name) => format!("Joined board {board} as {name} ({id})"),
        None => format!("Joined board {board} as {id}"),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use crate::commands::agent::tests::{Fixture, Sent, drive, get, post, scratch};

    const TASK: (u16, &str) = (200, r#"{"success":true,"tasks":[{"id":41,"projectId":15}]}"#);
    const OK: (u16, &str) = (200, r#"{"success":true}"#);
    const NO_LEASE: (u16, &str) =
        (409, r#"{"success":false,"error":"Caller holds no agent mutation lease for this task."}"#);

    fn claim() -> Sent {
        post("/mcp/tasks/lease/claim", json!({"task_id": 41, "ttl_seconds": 120}))
    }

    fn release() -> Sent {
        post("/mcp/tasks/lease/release", json!({"task_id": 41}))
    }

    #[test]
    fn say_posts_the_comment_with_reply_ids_and_records_it_as_seen() {
        let directory = scratch("say");
        let state = directory.display().to_string();
        let replies = [(200, r#"{"success":true,"comment":{"id":77}}"#)];
        let env = [("HT_REPLY_TO_COMMENT_ID", "12"), ("HT_REPLY_TO_INVOCATION_ID", "34")];
        let fixture = Fixture { env: &env, replies: &replies, ..Fixture::default() };
        let outcome = drive(&["say", "htpr-5778", "<p>done</p>", "--state-dir", &state], &fixture);
        assert_eq!(outcome.result.unwrap(), r#"{"success":true,"comment":{"id":77}}"#);
        let body = json!({
            "ticket_number": "HTPR-5778",
            "text": "<p>done</p>",
            "reply_to_comment_id": 12,
            "reply_to_invocation_id": 34
        });
        assert_eq!(outcome.calls, [post("/mcp/comments", body)]);
        assert_eq!(fs::read_to_string(directory.join("seen")).unwrap(), "HTPR-5778:77\n");
        let outcome = drive(&["say", "HTPR-1", "--body", "-x", "--state-dir", &state], &Fixture::default());
        assert_eq!(outcome.calls, [post("/mcp/comments", json!({"ticket_number": "HTPR-1", "text": "-x"}))]);
    }

    #[test]
    fn say_refuses_bad_input_before_any_request() {
        let bad_reply = Fixture { env: &[("HT_REPLY_TO_COMMENT_ID", "abc")], ..Fixture::default() };
        for (args, fixture) in [
            (&["say", "HTPR", "hi"][..], &Fixture::default()),
            (&["say", "HTPR-1"][..], &Fixture::default()),
            (&["say", "HTPR-1", "hi"][..], &bad_reply),
        ] {
            let outcome = drive(args, fixture);
            assert_eq!(outcome.code(), Some(2), "{args:?}");
            assert_eq!(outcome.calls, [] as [Sent; 0], "{args:?}");
        }
    }

    #[test]
    fn take_and_drop_claim_a_lease_only_when_the_server_asks() {
        let assigned = (200, r#"{"success":true,"assigned":true}"#);
        let lookup = get("/mcp/tasks?ticket_number=HTPR-5778");
        for (command, intent) in [("take", "assign"), ("drop", "unassign")] {
            let body = json!({"ticket_number": "HTPR-5778", "assign_self": true, "intent": intent});
            let write = post("/mcp/assignees/assign", body);
            let run =
                |replies: &[(u16, &str)]| drive(&[command, "htpr-5778"], &Fixture { replies, ..Fixture::default() });
            let held = run(&[TASK, assigned]);
            assert_eq!(held.result.unwrap(), assigned.1);
            assert_eq!(held.calls, [lookup.clone(), write.clone()]);
            let leased = [lookup.clone(), write.clone(), claim(), write.clone(), release()];
            let asked = run(&[TASK, NO_LEASE, OK, assigned, OK]);
            assert_eq!(asked.result.unwrap(), assigned.1);
            assert_eq!(asked.calls, leased);
            let coded = (409, r#"{"error":"no","code":"agent_mutation_lease_missing"}"#);
            let failed = run(&[TASK, coded, OK, (400, r#"{"error":"nope"}"#), OK]);
            assert_eq!(failed.code(), Some(2));
            assert_eq!(failed.calls, leased);
            let refused = run(&[TASK, (409, r#"{"error":"Task has an active agent mutation lease."}"#)]);
            assert_eq!(refused.calls, [lookup.clone(), write]);
        }
    }

    #[test]
    fn move_resolves_the_section_on_the_tasks_board() {
        let sections = (200, r#"{"sections":[{"id":9,"section_title":"Done"}]}"#);
        let fixture = Fixture { replies: &[TASK, sections, OK], ..Fixture::default() };
        let outcome = drive(&["move", "HTPR-5778", "done", "--project", "15"], &fixture);
        assert_eq!(outcome.result.unwrap(), r#"{"success":true}"#);
        assert_eq!(
            outcome.calls,
            [
                get("/mcp/tasks?ticket_number=HTPR-5778&project_id=15"),
                get("/mcp/projects/15/sections"),
                post("/mcp/tasks/update", json!({"ticket_number": "HTPR-5778", "sectionId": 9})),
            ]
        );
        let outcome = drive(&["move", "HTPR-5778", "--to", "12"], &Fixture { replies: &[TASK], ..Fixture::default() });
        assert_eq!(outcome.calls[1], post("/mcp/tasks/update", json!({"ticket_number": "HTPR-5778", "sectionId": 12})));
        let outcome = drive(&["move", "HTPR-5778"], &Fixture::default());
        assert_eq!((outcome.code(), outcome.calls.len()), (Some(2), 0));
    }

    #[test]
    fn hand_replaces_other_agent_assignees_unless_add_is_given() {
        let assigned = concat!(
            r#"{"success":true,"assignees":[{"agent":{"id":"agent-new"}},"#,
            r#"{"agent":{"agentId":"agent-old"}},{"user":{"id":3}}]}"#
        );
        let fixture = Fixture { replies: &[TASK, NO_LEASE, OK, (200, assigned), OK, OK], ..Fixture::default() };
        let outcome = drive(&["hand", "HTPR-5778", "agent-new"], &fixture);
        assert_eq!(outcome.result.unwrap(), assigned);
        let assign = json!({"ticket_number": "HTPR-5778", "agent_id": "agent-new", "intent": "assign"});
        let unassign = json!({"ticket_number": "HTPR-5778", "agent_id": "agent-old", "intent": "unassign"});
        let lookup = get("/mcp/tasks?ticket_number=HTPR-5778");
        let expected = [
            lookup.clone(),
            post("/mcp/assignees/assign", assign.clone()),
            claim(),
            post("/mcp/assignees/assign", assign.clone()),
            post("/mcp/assignees/assign", unassign),
            release(),
        ];
        assert_eq!(outcome.calls, expected);
        let fixture = Fixture { replies: &[TASK, (200, assigned)], ..Fixture::default() };
        let outcome = drive(&["hand", "HTPR-5778", "agent-new", "--add"], &fixture);
        assert_eq!(outcome.calls, [lookup, post("/mcp/assignees/assign", assign)]);
    }

    #[test]
    fn owner_prints_the_human_behind_the_agent_token() {
        let hello = concat!(
            r#"{"success":true,"user":{"id":"7","displayName":"Val","email":"v@example.com"},"#,
            r#""agent":{"id":"agent-3","displayName":"Dev 3"}}"#
        );
        let outcome = drive(&["owner"], &Fixture { replies: &[(200, hello)], ..Fixture::default() });
        let expected = json!({
            "success": true,
            "owner": {"displayName": "Val", "email": "v@example.com", "id": 7},
            "agent": {"id": "agent-3", "displayName": "Dev 3"}
        });
        assert_eq!(serde_json::from_str::<serde_json::Value>(&outcome.result.unwrap()).unwrap(), expected);
        assert_eq!(outcome.calls, [get("/mcp/hello")]);
        let outcome = drive(&["owner", "--human"], &Fixture { replies: &[(200, hello)], ..Fixture::default() });
        assert_eq!(outcome.result.unwrap(), "Owner: Val (v@example.com)\nAgent: Dev 3");
        let user = r#"{"success":true,"user":{"displayName":"Val"}}"#;
        let outcome = drive(&["owner"], &Fixture { replies: &[(200, user)], ..Fixture::default() });
        assert_eq!(outcome.code(), Some(2));
        let broken = r#"{"user":{"displayName":"Val"},"agent":{}}"#;
        let outcome = drive(&["owner"], &Fixture { replies: &[(200, broken)], ..Fixture::default() });
        assert_eq!(outcome.code(), Some(7));
    }

    #[test]
    fn join_adds_the_agent_to_one_named_board() {
        let hello = (200, r#"{"success":true,"agent":{"id":"agent-3","displayName":"Dev 3"}}"#);
        let added = (200, r#"{"success":true,"added":true}"#);
        let outcome = drive(&["join", "15"], &Fixture { replies: &[hello, added], ..Fixture::default() });
        assert_eq!(outcome.result.unwrap(), r#"{"success":true,"added":true}"#);
        let member = post("/mcp/projects/15/members", json!({"userToAdd": "agent-3"}));
        assert_eq!(outcome.calls, [get("/mcp/hello"), member]);
        let fixture = Fixture { replies: &[hello, added], ..Fixture::default() };
        let outcome = drive(&["join", "--board", "15", "--project", "15", "--human"], &fixture);
        assert_eq!(outcome.result.unwrap(), "Joined board 15 as Dev 3 (agent-3)");
        for args in [&["join"][..], &["join", "--project", "15", "--board", "16"], &["join", "15", "--board", "16"]] {
            let outcome = drive(args, &Fixture::default());
            assert_eq!((outcome.code(), outcome.calls.len()), (Some(2), 0), "{args:?}");
        }
        let user = (200, r#"{"success":true,"user":{"id":7}}"#);
        let outcome = drive(&["join", "15"], &Fixture { replies: &[user], ..Fixture::default() });
        assert_eq!(outcome.code(), Some(2));
        assert_eq!(outcome.calls, [get("/mcp/hello")]);
    }
}
