use std::fmt::Write;

use ht_core::{CliError, Query};
use serde_json::Value;

use super::guard::guard;
use super::state::{self, Identity, LineSet, Paths};
use super::text::{addresses_agent, bounded_text};
use super::{NewTicketsArgs, PollArgs, ScopeArgs, Session, pick};
use crate::commands::resolve::integer_field;
use crate::commands::{missing, positive};

type Visit<'a> = &'a mut dyn FnMut(&Value) -> Result<(), CliError>;

struct Scope<'a> {
    project: u64,
    identity: Identity<'a>,
    paths: Paths,
}

struct Inbox<'a, 's> {
    session: &'a Session<'s>,
    args: &'a PollArgs,
    seen: LineSet,
    lines: String,
}

fn invalid(what: &str) -> CliError {
    CliError::Server(format!("the server reply has no {what}"))
}

fn open<'a>(session: &Session, scope: &'a ScopeArgs, agent_id: Option<&'a str>) -> Result<Scope<'a>, CliError> {
    let project = pick(scope.project.as_deref(), session.env, "HT_AGENT_PROJECT_ID");
    let project = project.ok_or_else(|| missing("project (or --project <id>, or HT_AGENT_PROJECT_ID)"))?;
    let project = positive(&project, "project")?;
    guard(session, scope.slug.as_deref(), None)?;
    let identity = scope.identity(agent_id);
    let paths = state::paths(session, &identity)?;
    state::ensure_directory(&paths)?;
    Ok(Scope { project, identity, paths })
}

fn pages(session: &Session, project: u64, visit: Visit) -> Result<(), CliError> {
    let mut cursor = String::new();
    loop {
        let mut path = Query::new("/mcp/tasks");
        path.add("project_id", &project.to_string()).add("limit", "100").add("cursor", &cursor);
        let reply = session.api.get(path.as_str())?;
        for task in reply["tasks"].as_array().ok_or_else(|| invalid("task list"))? {
            visit(task)?;
        }
        match reply["nextCursor"].as_str() {
            Some(next) if !next.is_empty() && next != cursor => next.clone_into(&mut cursor),
            _ => return Ok(()),
        }
    }
}

fn show(session: &Session, lines: &str) {
    if !lines.is_empty() {
        (session.out)(lines.trim_end_matches('\n'));
    }
}

fn predates(updated: &str, watermark: &str) -> bool {
    !updated.is_empty() && !watermark.is_empty() && updated < watermark
}

pub fn poll(session: &Session, args: &PollArgs) -> Result<String, CliError> {
    let scope = open(session, &args.scope, args.agent_id.as_deref())?;
    let _operation = state::lock(&scope.paths.poll_lock)?;
    let (seen, watermark) = state::load_poll(session, &scope.paths, &scope.identity)?;
    let mut inbox = Inbox { session, args, seen, lines: String::new() };
    let mut newest = watermark.clone();
    pages(session, scope.project, &mut |task| {
        let updated = task["updatedAt"].as_str().unwrap_or_default();
        if !updated.is_empty() && (newest.is_empty() || updated > newest.as_str()) {
            updated.clone_into(&mut newest);
        }
        match task["ticketNumber"].as_str() {
            Some(ticket) if !predates(updated, &watermark) => inbox.ticket(ticket),
            _ => Ok(()),
        }
    })?;
    show(session, &inbox.lines);
    state::commit_poll(&scope.paths, &inbox.seen, &newest)?;
    Ok(String::new())
}

impl Inbox<'_, '_> {
    fn ticket(&mut self, ticket: &str) -> Result<(), CliError> {
        let env = self.session.env;
        let mut path = Query::new("/mcp/comments");
        path.add("ticket_number", ticket);
        let reply = self.session.api.get(path.as_str())?;
        let comments = reply["comments"].as_array().ok_or_else(|| invalid("comment list"))?;
        let agent_id = pick(self.args.agent_id.as_deref(), env, "HT_AGENT_ID").ok_or_else(state::missing_identity)?;
        let agent_name = pick(self.args.agent_name.as_deref(), env, "HT_AGENT_NAME").unwrap_or_default();
        let previous = state::ticket_cursors(&self.seen, ticket);
        let mut cursors = previous;
        for comment in comments {
            let Some(id) = integer_field(comment, "id") else { continue };
            let ours = comment["agent"]["id"].as_str() == Some(agent_id.as_str());
            for reaction in comment["reactions"].as_array().into_iter().flatten() {
                self.reaction(ticket, ours, comment, reaction);
            }
            let already_seen = id <= previous.comment || state::seen_contains(&self.seen, ticket, "", id);
            cursors.comment = cursors.comment.max(id);
            let html = comment["text"].as_str().unwrap_or_default();
            let addressed = addresses_agent(html, &agent_id, &agent_name);
            if already_seen || !(self.args.all || addressed) {
                continue;
            }
            let author = bounded_text(comment["creator"]["displayName"].as_str().unwrap_or("someone"), 100);
            let kind = if addressed { "ADDRESSED" } else { "fyi" };
            let _ = writeln!(self.lines, "{kind} {ticket} commentId={id} from {author}: {}", bounded_text(html, 500));
        }
        state::compact_ticket(&mut self.seen, ticket, cursors);
        Ok(())
    }

    fn reaction(&mut self, ticket: &str, ours: bool, comment: &Value, reaction: &Value) {
        let id = &reaction["id"];
        let id = id.as_str().map(str::to_owned).or_else(|| id.as_i64().map(|number| number.to_string()));
        let Some(id) = id.filter(|id| !id.is_empty()) else { return };
        if !self.seen.insert(format!("{ticket}:r:{id}")) || !ours || reaction["isAgent"] == true {
            return;
        }
        let emoji = bounded_text(reaction["emoji"].as_str().unwrap_or_default(), 32);
        let text = bounded_text(comment["text"].as_str().unwrap_or_default(), 160);
        let _ = writeln!(self.lines, "REACTION {ticket} {emoji} on your comment: {text}");
    }
}

fn has_label(task: &Value, wanted: &str) -> bool {
    let labels = task["labels"].as_array().into_iter().flatten();
    labels.filter_map(|label| label["name"].as_str()).any(|name| name.eq_ignore_ascii_case(wanted))
}

pub fn new_tickets(session: &Session, args: &NewTicketsArgs) -> Result<String, CliError> {
    let scope = open(session, &args.scope, args.agent_id.as_deref())?;
    let _operation = state::lock(&scope.paths.tickets_lock)?;
    let mut known = state::load_lines(session, &scope.paths, &scope.identity, &scope.paths.tickets)?;
    let label = args.label.as_deref().or(args.positional_label.as_deref());
    let mut lines = String::new();
    pages(session, scope.project, &mut |task| {
        if label.is_some_and(|wanted| !has_label(task, wanted)) {
            return Ok(());
        }
        let Some(ticket) = task["ticketNumber"].as_str() else { return Ok(()) };
        if known.insert(ticket.to_owned()) {
            let section = bounded_text(task["section"].as_str().unwrap_or_default(), 100);
            let title = bounded_text(task["title"].as_str().unwrap_or_default(), 90);
            let _ = writeln!(lines, "NEW {ticket} [{section}] {title}");
        }
        Ok(())
    })?;
    show(session, &lines);
    state::commit_lines(&scope.paths, &scope.paths.tickets, &known)?;
    Ok(String::new())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use crate::commands::agent::tests::{Fixture, drive, get, scratch};

    const MENTION: &str = r#"<span data-type="mention" data-label="agent-agent-3">@Dev 3</span> please  look"#;

    fn tasks(cursor: &str) -> String {
        format!("/mcp/tasks?project_id=15&limit=100&cursor={cursor}")
    }

    #[test]
    fn poll_prints_unseen_mentions_and_reactions_once() {
        let directory = scratch("poll");
        let state = directory.display().to_string();
        let page = concat!(
            r#"{"tasks":[{"ticketNumber":"HTPR-1","updatedAt":"2026-01-02"},"#,
            r#"{"ticketNumber":"HTPR-2","updatedAt":"2026-01-01"}],"nextCursor":"c2"}"#
        );
        let reactions = json!([{"id": "r-1", "emoji": "👍"}, {"id": "r-2", "emoji": "🤖", "isAgent": true}]);
        let comments = json!({"comments": [
            {"id": 5, "text": MENTION, "creator": {"displayName": "Val"}},
            {"id": 6, "text": "shipped", "agent": {"id": "agent-3"}, "reactions": reactions}
        ]});
        let comments = comments.to_string();
        let last = r#"{"tasks":[],"nextCursor":"c2"}"#;
        let replies = [(200, page), (200, comments.as_str()), (200, r#"{"comments":[]}"#), (200, last)];
        let env = [("HT_AGENT_ID", "agent-3")];
        let fixture = Fixture { env: &env, replies: &replies, ..Fixture::default() };
        let outcome = drive(&["poll", "--project", "15", "--state-dir", &state], &fixture);
        assert_eq!(outcome.result.unwrap(), "");
        let first = format!("ADDRESSED HTPR-1 commentId=5 from Val: {}", MENTION.replace("  ", " "));
        assert_eq!(outcome.printed, [format!("{first}\nREACTION HTPR-1 👍 on your comment: shipped")]);
        let expected = [
            get(&tasks("")),
            get("/mcp/comments?ticket_number=HTPR-1"),
            get("/mcp/comments?ticket_number=HTPR-2"),
            get(&tasks("c2")),
        ];
        assert_eq!(outcome.calls, expected);
        let seen = fs::read_to_string(directory.join("seen")).unwrap();
        assert_eq!(seen, "HTPR-1:cursor:c:6\nHTPR-1:r:r-1\nHTPR-1:r:r-2\n");
        assert_eq!(fs::read_to_string(directory.join("watermark")).unwrap(), "2026-01-02\n");
        let replies = [(200, page), (200, comments.as_str()), (200, last)];
        let fixture = Fixture { env: &env, replies: &replies, ..Fixture::default() };
        let outcome = drive(&["poll", "--project", "15", "--state-dir", &state], &fixture);
        assert_eq!(outcome.result.unwrap(), "");
        assert_eq!(outcome.printed, [] as [String; 0]);
        assert_eq!(outcome.calls, [get(&tasks("")), get("/mcp/comments?ticket_number=HTPR-1"), get(&tasks("c2"))]);
    }

    #[test]
    fn poll_all_reports_other_comments_as_fyi() {
        let state = scratch("poll-all").display().to_string();
        let page = r#"{"tasks":[{"ticketNumber":"HTPR-1"}]}"#;
        let comments = r#"{"comments":[{"id":"8","text":"note"}]}"#;
        let replies = [(200, page), (200, comments)];
        let fixture = Fixture { env: &[("HT_AGENT_PROJECT_ID", "15")], replies: &replies, ..Fixture::default() };
        let outcome = drive(&["poll", "--all", "--agent-id", "agent-3", "--state-dir", &state], &fixture);
        assert_eq!(outcome.printed, ["fyi HTPR-1 commentId=8 from someone: note"]);
    }

    #[test]
    fn poll_refuses_without_a_project_or_an_identity() {
        let outcome = drive(&["poll"], &Fixture { env: &[("HOME", "/tmp")], ..Fixture::default() });
        assert_eq!((outcome.code(), outcome.calls.len()), (Some(2), 0));
        let outcome = drive(&["poll", "--project", "15"], &Fixture { env: &[("HOME", "/tmp")], ..Fixture::default() });
        assert_eq!((outcome.code(), outcome.calls.len()), (Some(2), 0));
        let outcome = drive(&["poll", "--project", "15", "--slug", "dev-3"], &Fixture::default());
        assert_eq!((outcome.code(), outcome.calls.len()), (Some(9), 0));
    }

    #[test]
    fn new_tickets_prints_each_labelled_ticket_once() {
        let directory = scratch("new-tickets");
        let state = directory.display().to_string();
        let page = concat!(
            r#"{"tasks":[{"ticketNumber":"HTPR-1","section":"Todo","title":"Fix  it\n now","#,
            r#""labels":[{"name":"BUG"}]},{"ticketNumber":"HTPR-2","labels":[]},"#,
            r#"{"title":"untitled","labels":[{"name":"bug"}]}]}"#
        );
        let fixture = Fixture { replies: &[(200, page)], ..Fixture::default() };
        let outcome = drive(&["new-tickets", "bug", "--project", "15", "--state-dir", &state], &fixture);
        assert_eq!(outcome.result.unwrap(), "");
        assert_eq!(outcome.printed, ["NEW HTPR-1 [Todo] Fix it now"]);
        assert_eq!(outcome.calls, [get(&tasks(""))]);
        assert_eq!(fs::read_to_string(directory.join("tickets")).unwrap(), "HTPR-1\n");
        let outcome = drive(&["new-tickets", "--label", "BUG", "--project", "15", "--state-dir", &state], &fixture);
        assert_eq!(outcome.printed, [] as [String; 0]);
        let outcome = drive(&["new-tickets", "--project", "15", "--state-dir", &state], &fixture);
        assert_eq!(outcome.printed, ["NEW HTPR-2 [] "]);
    }
}
