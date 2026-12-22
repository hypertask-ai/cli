use std::collections::HashSet;

use clap::Args;
use ht_core::{Api, CliError, Query};
use serde_json::{Map, Value};

use super::{Ticket, invalid, positive_id};
use crate::commands::usage;

const STATUSES: [&str; 3] = ["Normal", "Archive", "Deleted"];
const PAGE_SIZE: usize = 100;

#[derive(Args, Debug)]
pub struct AssignArgs {
    #[arg(value_name = "ticket")]
    ticket: Option<String>,
    #[arg(long, value_name = "id", help = "Numeric user ID, or agent UUID from `projects members <id>`")]
    assignee: Option<String>,
    #[arg(long, value_name = "name|id", help = "Agent display name, agent UUID, or `me` for the calling agent")]
    agent: Option<String>,
    #[arg(long = "self", help = "Use the calling agent (agent token only)")]
    myself: bool,
    #[arg(long, value_name = "id", help = "Project ID; treats a numeric task reference as its board index")]
    project: Option<String>,
}

#[derive(Args, Debug)]
pub struct UnassignArgs {
    #[command(flatten)]
    who: AssignArgs,
    #[arg(long, help = "Unassign the chosen person from every Normal, Archive, and Deleted task on --project")]
    all: bool,
}

pub enum Assignee {
    User(i64),
    Agent(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Intent {
    Assign,
    Unassign,
}

enum Target<'a> {
    Myself,
    Agent(&'a str),
    User(i64),
}

pub fn assign(api: &dyn Api, args: &AssignArgs) -> Result<Value, CliError> {
    change(api, args, Intent::Assign)
}

pub fn unassign(api: &dyn Api, args: &UnassignArgs) -> Result<Value, CliError> {
    if !args.all {
        return change(api, &args.who, Intent::Unassign);
    }
    check_people(&args.who)?;
    if args.who.ticket.is_some() {
        return Err(usage("--all cannot be combined with a ticket argument"));
    }
    let Some(project) = args.who.project.as_deref() else { return Err(usage("--all requires --project <id>")) };
    unassign_all(api, &args.who, project)
}

fn check_people(args: &AssignArgs) -> Result<(), CliError> {
    match (args.myself, args.assignee.is_some(), args.agent.is_some()) {
        (true, true, _) => Err(usage("use either --self or --assignee, not both")),
        (_, _, true) if args.myself || args.assignee.is_some() => {
            Err(usage("use one of --agent, --assignee or --self"))
        }
        (false, false, false) => Err(usage("provide --agent <name|id>, --assignee <id> or --self")),
        _ => Ok(()),
    }
}

fn change(api: &dyn Api, args: &AssignArgs, intent: Intent) -> Result<Value, CliError> {
    check_people(args)?;
    let text = args.ticket.as_deref().ok_or_else(|| usage("required argument: ticket-or-task-id"))?;
    let mut ticket = Ticket::new(api, text, args.project.as_deref())?;
    let names_self =
        args.agent.as_deref().is_some_and(|agent| ["me", "self"].iter().any(|word| word.eq_ignore_ascii_case(agent)));
    let myself = args.myself || names_self;
    if let Some(user) =
        args.assignee.as_deref().filter(|user| intent == Intent::Unassign && !myself && is_numeric(user))
    {
        return unassign_user(&mut ticket, user);
    }
    let target = match (myself, args.assignee.as_deref(), args.agent.as_deref()) {
        (true, _, _) => None,
        (false, Some(assignee), _) => Some(assignee.to_owned()),
        (false, None, agent) => Some(agent_target(&mut ticket, agent.unwrap_or_default())?),
    };
    let mut body = ticket.body()?;
    match &target {
        None => body.insert("assign_self".into(), true.into()),
        Some(user) if is_numeric(user) => body.insert("user_id".into(), positive_id(user, "assignee")?.into()),
        Some(agent) => body.insert("agent_id".into(), agent.clone().into()),
    };
    body.insert("intent".into(), (if intent == Intent::Assign { "assign" } else { "unassign" }).into());
    let reply = api.post("/mcp/assignees/assign", Some(&body.into()))?;
    if let Some(agent) = target.as_deref().filter(|target| !is_numeric(target)) {
        let present = agent_in_assignees(&reply, agent);
        if intent == Intent::Assign && present != Some(true) {
            return Err(unconfirmed(agent));
        }
        if intent == Intent::Unassign && present == Some(true) {
            return Err(stuck(&format!("agent {agent}")));
        }
    }
    Ok(reply)
}

fn agent_target(ticket: &mut Ticket, value: &str) -> Result<String, CliError> {
    if is_numeric(value) {
        return Err(usage("--agent names an agent, not a person; use --assignee <id> for a person"));
    }
    if is_agent_id(value) {
        return Ok(value.to_owned());
    }
    let project = ticket.task()?.project_id;
    let (agents, person) = named_members(ticket.api, project, value)?;
    match (agents.as_slice(), person) {
        ([agent], _) => Ok(agent.clone()),
        ([], Some(user)) => Err(usage(format!(
            "\"{value}\" is a person on this board (user {user}); assign a person with --assignee {user}"
        ))),
        ([], None) => Err(usage(format!(
            "no agent named \"{value}\" on this board. `hypertask project members {project}` lists the agents and their ids"
        ))),
        (many, _) => Err(usage(format!(
            "{} agents on this board are named \"{value}\": {}. Pass the agent id: --agent <id>",
            many.len(),
            many.join(", ")
        ))),
    }
}

pub fn board_assignee(ticket: &mut Ticket, value: &str) -> Result<Assignee, CliError> {
    if is_numeric(value) {
        return Ok(Assignee::User(positive_id(value, "assignee")?));
    }
    if is_agent_id(value) {
        return Ok(Assignee::Agent(value.to_owned()));
    }
    let project = ticket.task()?.project_id;
    let (agents, person) = named_members(ticket.api, project, value)?;
    match (agents.as_slice(), person) {
        ([agent], _) => Ok(Assignee::Agent(agent.clone())),
        ([], Some(user)) => Ok(Assignee::User(user)),
        ([], None) => Err(usage(format!(
            "no agent or member named \"{value}\" on this board. `hypertask project members {project}` lists members and agent ids"
        ))),
        (many, _) => Err(usage(format!(
            "{} agents on this board are named \"{value}\": {}. Pass the agent id: --assignee <id>",
            many.len(),
            many.join(", ")
        ))),
    }
}

fn named_members(api: &dyn Api, project: i64, name: &str) -> Result<(Vec<String>, Option<i64>), CliError> {
    let reply = api.get(&format!("/mcp/projects/{project}/members"))?;
    let members = reply["members"].as_array().ok_or_else(|| invalid("the member list has no members array"))?;
    let matching =
        members.iter().filter(|row| row["displayName"].as_str().is_some_and(|shown| shown.eq_ignore_ascii_case(name)));
    let agents = matching.clone().filter_map(|row| row["id"].as_str().map(str::to_owned)).collect();
    let person = matching.filter_map(|row| row["id"].as_i64()).next_back();
    Ok((agents, person))
}

pub fn assign_agent(ticket: &mut Ticket, agent: &str) -> Result<(), CliError> {
    let mut body = ticket.body()?;
    body.insert("agent_id".into(), agent.into());
    body.insert("intent".into(), "assign".into());
    let reply = ticket.api.post("/mcp/assignees/assign", Some(&body.into()))?;
    if agent_in_assignees(&reply, agent) == Some(true) { Ok(()) } else { Err(unconfirmed(agent)) }
}

pub fn clear_assignees(ticket: &mut Ticket) -> Result<(), CliError> {
    let mut users: Vec<i64> = Vec::new();
    for row in &assignee_rows(ticket)? {
        if let Some(user) = row_user(row).filter(|user| !users.contains(user)) {
            users.push(user);
        }
    }
    for user in users {
        unassign_user(ticket, &user.to_string())?;
    }
    Ok(())
}

fn assignee_rows(ticket: &mut Ticket) -> Result<Vec<Value>, CliError> {
    let path = ticket.query("/mcp/tasks")?;
    let mut listed = ticket.api.get(path.as_str())?;
    let rows = listed.pointer_mut("/tasks/0/assignees").and_then(Value::as_array_mut).map(std::mem::take);
    Ok(rows.unwrap_or_default())
}

fn unassign_user(ticket: &mut Ticket, user: &str) -> Result<Value, CliError> {
    let user = positive_id(user, "assignee")?;
    let rows = assignee_rows(ticket)?;
    let agents: Vec<&str> = rows.iter().filter(|row| row_user(row) == Some(user)).filter_map(row_agent).collect();
    let plain = rows.iter().any(|row| row_user(row) == Some(user) && row_agent(row).is_none());
    let mut last = None;
    for &agent in &agents {
        last = Some(unassign_post(ticket, &Target::Agent(agent))?);
    }
    if plain || agents.is_empty() {
        last = Some(unassign_post(ticket, &Target::User(user))?);
    }
    let reply = last.ok_or_else(|| invalid("no unassign reply"))?;
    if let Some(agent) = agents.iter().find(|agent| agent_in_assignees(&reply, agent) == Some(true)) {
        return Err(stuck(&format!("agent {agent}")));
    }
    if plain && user_in_assignees(&reply, user) == Some(true) {
        return Err(stuck(&format!("user {user}")));
    }
    Ok(reply)
}

fn unassign_post(ticket: &mut Ticket, target: &Target) -> Result<Value, CliError> {
    let mut body = ticket.body()?;
    match target {
        Target::Myself => body.insert("assign_self".into(), true.into()),
        Target::Agent(agent) => body.insert("agent_id".into(), (*agent).into()),
        Target::User(user) => body.insert("user_id".into(), (*user).into()),
    };
    body.insert("intent".into(), "unassign".into());
    ticket.api.post("/mcp/assignees/assign", Some(&body.into()))
}

fn unassign_all(api: &dyn Api, args: &AssignArgs, project: &str) -> Result<Value, CliError> {
    positive_id(project, "project")?;
    let who = match (args.myself, args.assignee.as_deref()) {
        (true, _) => "me",
        (false, Some(assignee)) => assignee,
        (false, None) => return Err(usage("--all takes --assignee <id> or --self")),
    };
    let ids = assigned_tasks(api, project, who)?;
    let mut failures = Vec::new();
    for id in &ids {
        let mut ticket = Ticket::new(api, &format!("id:{id}"), Some(project))?;
        let outcome = if args.myself {
            quiet_unassign(&mut ticket, &Target::Myself)
        } else if is_numeric(who) {
            unassign_user(&mut ticket, who).map(|_| ())
        } else {
            quiet_unassign(&mut ticket, &Target::Agent(who))
        };
        if let Err(error) = outcome {
            failures.push(format!("{id}:{}", error.kind()));
        }
    }
    let mut summary = Map::new();
    summary.insert("success".into(), failures.is_empty().into());
    summary.insert("attempted".into(), ids.len().into());
    summary.insert("succeeded".into(), (ids.len() - failures.len()).into());
    summary.insert("failed".into(), failures.len().into());
    if failures.is_empty() {
        return Ok(summary.into());
    }
    let failed = failures.len();
    summary.insert("failures".into(), failures.into());
    crate::emit(&Value::from(summary).to_string());
    Err(CliError::Server(format!("{failed} of {} tasks were not unassigned", ids.len())))
}

fn assigned_tasks(api: &dyn Api, project: &str, who: &str) -> Result<Vec<i64>, CliError> {
    let (mut ids, mut seen) = (Vec::new(), HashSet::new());
    for status in STATUSES {
        let mut offset = 0;
        loop {
            let mut path = Query::new("/mcp/tasks");
            path.add("project_id", project)
                .add("assigned_to", who)
                .add("status", status)
                .add("limit", &PAGE_SIZE.to_string())
                .add("offset", &offset.to_string());
            let page = api.get(path.as_str())?;
            let rows = page["tasks"].as_array().ok_or_else(|| invalid("the task page has no tasks array"))?;
            for row in rows {
                let id =
                    crate::commands::resolve::integer_field(row, "id").ok_or_else(|| invalid("a task has no id"))?;
                if seen.insert(id) {
                    ids.push(id);
                }
            }
            if rows.len() < PAGE_SIZE {
                break;
            }
            offset += rows.len();
        }
    }
    Ok(ids)
}

fn quiet_unassign(ticket: &mut Ticket, target: &Target) -> Result<(), CliError> {
    let reply = unassign_post(ticket, target)?;
    let still = match target {
        Target::Agent(agent) => agent_in_assignees(&reply, agent) != Some(false),
        Target::Myself => reply["agent"]["id"].as_str().is_none_or(|me| agent_in_assignees(&reply, me) != Some(false)),
        Target::User(user) => user_in_assignees(&reply, *user) == Some(true),
    };
    if still { Err(stuck("the assignee")) } else { Ok(()) }
}

fn assignee_list(reply: &Value) -> Option<&Vec<Value>> {
    reply["assignees"].as_array()
}

fn agent_in_assignees(reply: &Value, agent: &str) -> Option<bool> {
    Some(assignee_list(reply)?.iter().any(|row| row_agent(row) == Some(agent)))
}

fn user_in_assignees(reply: &Value, user: i64) -> Option<bool> {
    Some(assignee_list(reply)?.iter().any(|row| row_agent(row).is_none() && row_user(row) == Some(user)))
}

fn row_user(row: &Value) -> Option<i64> {
    row.get("userId").or_else(|| row.get("id")).and_then(Value::as_i64)
}

fn row_agent(row: &Value) -> Option<&str> {
    row["agent"]["id"].as_str().filter(|id| !id.is_empty())
}

fn unconfirmed(agent: &str) -> CliError {
    CliError::Server(format!("the response did not confirm agent {agent} in the task assignees"))
}

fn stuck(who: &str) -> CliError {
    CliError::Server(format!("{who} is still in the task assignees after unassign"))
}

fn is_numeric(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_agent_id(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) { byte == b'-' } else { byte.is_ascii_hexdigit() }
        })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::{Sent, get, last, post, refused, run, sent};

    const FOUND: &str = r#"{"tasks":[{"id":38870,"projectId":15,"ticketNumber":"HTPR-6136"}]}"#;
    const MEMBERS: &str = r#"{"success":true,"members":[{"id":6,"displayName":"Valentin Yeo"},{"id":"agent-1","displayName":"Runner 3"}]}"#;
    const CONFIRMED: &str = r#"{"assignees":[{"userId":6,"agent":{"id":"agent-1"}}]}"#;

    fn assign(body: serde_json::Value) -> Sent {
        post("/mcp/assignees/assign", body)
    }

    #[test]
    fn assign_sends_self_users_and_agents() {
        let cases: [(&[&str], &[(u16, &str)], serde_json::Value); 5] = [
            (
                &["assign", "HTPR-6136", "--self"],
                &[],
                json!({"ticket_number": "HTPR-6136", "assign_self": true, "intent": "assign"}),
            ),
            (
                &["assign", "HTPR-6136", "--agent", "me"],
                &[],
                json!({"ticket_number": "HTPR-6136", "assign_self": true, "intent": "assign"}),
            ),
            (
                &["assign", "HTPR-8409", "--project", "15", "--assignee", "7"],
                &[],
                json!({"ticket_number": "HTPR-8409", "project_id": 15, "user_id": 7, "intent": "assign"}),
            ),
            (
                &["assign", "HTPR-6136", "--assignee", "agent-1"],
                &[(200, CONFIRMED)],
                json!({"ticket_number": "HTPR-6136", "agent_id": "agent-1", "intent": "assign"}),
            ),
            (
                &["unassign", "HTPR-6136", "--assignee", "agent-1"],
                &[(200, r#"{"assignees":[{"userId":6}]}"#)],
                json!({"ticket_number": "HTPR-6136", "agent_id": "agent-1", "intent": "unassign"}),
            ),
        ];
        for (args, replies, body) in cases {
            assert_eq!(sent(args, replies), [assign(body)], "{args:?}");
        }
        let named =
            sent(&["assign", "HTPR-6136", "--agent", "Runner 3"], &[(200, FOUND), (200, MEMBERS), (200, CONFIRMED)]);
        assert_eq!(named[1], get("/mcp/projects/15/members"));
        assert_eq!(named[2], assign(json!({"ticket_number": "HTPR-6136", "agent_id": "agent-1", "intent": "assign"})));
    }

    #[test]
    fn assign_refuses_unclear_people_before_writing() {
        let twins =
            r#"{"members":[{"id":"agent-1","displayName":"Runner 3"},{"id":"agent-2","displayName":"runner 3"}]}"#;
        let cases: [(&[&str], &[(u16, &str)], usize); 8] = [
            (&["assign", "HTPR-6136", "--agent", "No Such Agent"], &[(200, FOUND), (200, MEMBERS)], 2),
            (&["assign", "HTPR-6136", "--agent", "Runner 3"], &[(200, FOUND), (200, twins)], 2),
            (&["assign", "HTPR-6136", "--agent", "Valentin Yeo"], &[(200, FOUND), (200, MEMBERS)], 2),
            (&["assign", "HTPR-6136", "--agent", "6"], &[], 0),
            (&["assign", "HTPR-6136", "--agent", "Runner 3", "--assignee", "6"], &[], 0),
            (&["assign", "HTPR-6136", "--self", "--assignee", "6"], &[], 0),
            (&["assign", "HTPR-6136"], &[], 0),
            (&["unassign", "--all", "--self"], &[], 0),
        ];
        for (args, replies, count) in cases {
            assert_eq!(refused(args, replies), (2, count), "{args:?}");
        }
        let wrong = [(200, r#"{"assignees":[{"userId":6,"agent":{"id":"agent-2"}}]}"#)];
        assert_eq!(refused(&["assign", "HTPR-6136", "--assignee", "agent-1"], &wrong), (7, 1));
        assert_eq!(refused(&["unassign", "HTPR-6136", "--assignee", "agent-1"], &[(200, CONFIRMED)]), (7, 1));
    }

    #[test]
    fn unassign_by_user_id_removes_agent_linked_and_plain_rows() {
        let agent_row = r#"{"tasks":[{"id":38870,"assignees":[{"id":6,"agent":{"id":"agent-1"}}]}]}"#;
        let by_agent = last(&["unassign", "HTPR-6136", "--assignee", "6"], &[(200, agent_row), (200, "{}")]);
        assert_eq!(
            by_agent,
            assign(json!({"ticket_number": "HTPR-6136", "agent_id": "agent-1", "intent": "unassign"}))
        );
        let plain = r#"{"tasks":[{"id":38870,"assignees":[{"id":6}]}]}"#;
        let by_user = last(&["unassign", "HTPR-6136", "--assignee", "6"], &[(200, plain), (200, "{}")]);
        assert_eq!(by_user, assign(json!({"ticket_number": "HTPR-6136", "user_id": 6, "intent": "unassign"})));
        let both = r#"{"tasks":[{"id":38870,"assignees":[{"id":6,"agent":{"id":"agent-1"}},{"id":6}]}]}"#;
        let calls = sent(
            &["unassign", "HTPR-6136", "--assignee", "6"],
            &[(200, both), (200, "{}"), (200, r#"{"assignees":[]}"#)],
        );
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[2], assign(json!({"ticket_number": "HTPR-6136", "user_id": 6, "intent": "unassign"})));
        let other = r#"{"tasks":[{"id":38870,"assignees":[{"id":7}]}]}"#;
        assert_eq!(last(&["unassign", "HTPR-6136", "--assignee", "6"], &[(200, other), (200, "{}")]), by_user);
        let survived = [(200, plain), (200, r#"{"assignees":[{"userId":6}]}"#)];
        assert_eq!(refused(&["unassign", "HTPR-6136", "--assignee", "6"], &survived), (7, 2));
    }

    #[test]
    fn unassign_all_walks_every_status_and_reports_each_task() {
        let page = r#"{"tasks":[{"id":11},{"id":12}]}"#;
        let empty = r#"{"tasks":[]}"#;
        let gone = r#"{"assignees":[],"agent":{"id":"agent-1"}}"#;
        let replies = [(200, page), (200, empty), (200, r#"{"tasks":[{"id":12}]}"#), (200, gone), (200, gone)];
        let (result, calls) = run(&["unassign", "--all", "--self", "--project", "15"], &replies);
        assert_eq!(result.unwrap(), json!({"success": true, "attempted": 2, "succeeded": 2, "failed": 0}));
        assert_eq!(calls[0], get("/mcp/tasks?project_id=15&assigned_to=me&status=Normal&limit=100&offset=0"));
        assert_eq!(calls[2], get("/mcp/tasks?project_id=15&assigned_to=me&status=Deleted&limit=100&offset=0"));
        assert_eq!(calls[3], assign(json!({"task_id": 11, "assign_self": true, "intent": "unassign"})));
        let stays = r#"{"assignees":[{"agent":{"id":"agent-1"}}],"agent":{"id":"agent-1"}}"#;
        let failing = [(200, page), (200, empty), (200, empty), (200, stays), (200, gone)];
        assert_eq!(refused(&["unassign", "--all", "--self", "--project", "15"], &failing), (7, 5));
    }
}
