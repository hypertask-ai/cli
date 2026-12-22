use clap::{Args, Subcommand};
use ht_core::{Api, CliError, Query};
use serde_json::{Map, Value, json};

use super::blockers::{self, BlockersArgs, cell, clean, text_of};
use super::task::invalid;
use super::{integer, render, usage};

const HEADER: &str = "id\ttype\tticket\tproject\tcreatedAt\tseen\tstatus\n";
const STREAM_KEYS: [&str; 4] = ["success", "user_notifications", "agent_notifications", "notifications"];

#[derive(Subcommand, Debug)]
pub enum InboxCommand {
    #[command(
        about = "List notifications. Piped output is plain, tab-separated, complete, and machine-readable (no truncation, no color codes) - safe to parse directly without --json."
    )]
    List(BlockersArgs),
    #[command(about = "Show counts describing one board's inbox load")]
    Composition(CompositionArgs),
    #[command(about = "Archive notifications")]
    Archive(NotificationIds),
    #[command(about = "Restore archived notifications to the inbox")]
    Unarchive(NotificationIds),
}

#[derive(Args, Debug)]
pub struct CompositionArgs {
    #[arg(long, value_name = "id", help = "Project ID")]
    project: String,
}

#[derive(Args, Debug)]
pub struct NotificationIds {
    #[arg(value_name = "ids", required = true, allow_negative_numbers = true)]
    ids: Vec<String>,
}

pub fn run(api: &dyn Api, command: &InboxCommand, json: bool) -> Result<String, CliError> {
    match command {
        InboxCommand::List(filters) if filters.names_person() => blockers::run(api, filters, json),
        InboxCommand::List(filters) if filters.filters_blockers() => {
            Err(usage("--project and --state filter blockers; add --waiting-on <user> or --user <user>"))
        }
        InboxCommand::List(_) => {
            let reply = api.get("/mcp/inbox/list")?;
            if json { inbox_json(&reply) } else { inbox_table(&reply) }
        }
        InboxCommand::Composition(args) => {
            let mut path = Query::new("/mcp/inbox/composition");
            path.add("project_id", &args.project);
            api.get(path.as_str()).map(|reply| render(&reply))
        }
        InboxCommand::Archive(args) => archive(api, "/mcp/inbox/archive", args),
        InboxCommand::Unarchive(args) => archive(api, "/mcp/inbox/unarchive", args),
    }
}

fn archive(api: &dyn Api, route: &str, args: &NotificationIds) -> Result<String, CliError> {
    let ids = args.ids.iter().map(|id| integer(id, "ids")).collect::<Result<Vec<_>, _>>()?;
    api.post(route, Some(&json!({"notification_ids": ids}))).map(|reply| render(&reply))
}

struct Inbox<'a> {
    root: &'a Map<String, Value>,
    user: Option<&'a Value>,
    agent: Option<&'a Value>,
}

impl<'a> Inbox<'a> {
    fn parse(reply: &'a Value) -> Result<Self, CliError> {
        let root = reply.as_object().ok_or_else(|| invalid("the inbox is not an object"))?;
        let stream = move |key: &str| root.get(key).filter(|rows| rows.is_array());
        let user = stream("user_notifications").or_else(|| stream("notifications"));
        let agent = stream("agent_notifications");
        if user.is_none() && agent.is_none() {
            return Err(invalid("the inbox has no notification list"));
        }
        Ok(Self { root, user, agent })
    }
}

fn inbox_json(reply: &Value) -> Result<String, CliError> {
    let inbox = Inbox::parse(reply)?;
    let mut out = Map::new();
    let success = inbox.root.get("success").and_then(Value::as_bool).unwrap_or(true);
    out.insert("success".into(), success.into());
    out.insert("user_notifications".into(), inbox.user.cloned().unwrap_or_else(|| json!([])));
    if let Some(rows) = inbox.agent {
        out.insert("agent_notifications".into(), rows.clone());
    }
    for (key, value) in inbox.root {
        if !STREAM_KEYS.contains(&key.as_str()) {
            out.insert(key.clone(), value.clone());
        }
    }
    Ok(Value::Object(out).to_string())
}

fn inbox_table(reply: &Value) -> Result<String, CliError> {
    let inbox = Inbox::parse(reply)?;
    let mut out = String::from(HEADER);
    let rows = [inbox.user, inbox.agent].into_iter().flatten().filter_map(Value::as_array).flatten();
    for row in rows.filter(|row| row.is_object()) {
        let cells = [
            cell(&row["id"]),
            cell(&row["type"]),
            clean(ticket_of(row)),
            clean(project_of(row)),
            cell(if row.get("createdAt").is_some() { &row["createdAt"] } else { &row["created_at"] }),
            clean(seen_of(row)),
            cell(&row["status"]),
        ];
        out.push_str(&cells.join("\t"));
        out.push('\n');
    }
    Ok(out)
}

fn ticket_of(row: &Value) -> &str {
    let nested = text_of(&row["task"]["ticketNumber"]);
    if nested.is_empty() { text_of(&row["ticketNumber"]) } else { nested }
}

fn project_of(row: &Value) -> &str {
    let project = &row["project"];
    [text_of(&project["title"]), text_of(&project["name"])].into_iter().find(|name| !name.is_empty()).unwrap_or("")
}

fn seen_of(row: &Value) -> &str {
    match &row["seen"] {
        Value::Bool(true) => "seen",
        Value::Bool(false) => "unseen",
        other => text_of(other),
    }
}

#[cfg(test)]
mod tests {
    use ht_core::{CliError, Method};
    use serde_json::{Value, json};

    use super::{inbox_json, inbox_table};
    use crate::Command;
    use crate::commands::fake::{self, Call, FakeApi};

    fn run(args: &[&str], replies: &[(u16, &str)]) -> (Result<String, CliError>, Vec<Call>) {
        let api = FakeApi::new(replies);
        let cli = fake::command(&[&["inbox"][..], args].concat());
        let Command::Inbox { command } = cli else { panic!("{args:?}") };
        let json = args.contains(&"--json");
        (super::run(&api, &command, json), api.calls())
    }

    const TWO_STREAMS: &str = r#"{"success":true,"user_structured_data":{"tabs":[{"idx":0}],"data":[[0]]},"user_notifications":[{"id":9,"type":"Comment","seen":false,"status":"Normal","createdAt":"2026-09-10T00:00:00.000Z","project":{"title":"Board"},"task":{"ticketNumber":"HTPR-1"}}],"agent_notifications":[{"id":3,"type":"Assigned","seen":true,"status":"Normal","createdAt":"2026-09-09T00:00:00.000Z","project":{"title":"Board"},"task":{"ticketNumber":"HTPR-2"}}]}"#;

    #[test]
    fn list_prints_one_row_per_notification() {
        let want = "id\ttype\tticket\tproject\tcreatedAt\tseen\tstatus\n9\tComment\tHTPR-1\tBoard\t2026-09-10T00:00:00.000Z\tunseen\tNormal\n3\tAssigned\tHTPR-2\tBoard\t2026-09-09T00:00:00.000Z\tseen\tNormal\n";
        let (result, calls) = run(&["list"], &[(200, TWO_STREAMS)]);
        assert_eq!(result.unwrap(), want);
        assert_eq!(calls, [(Method::Get, "/mcp/inbox/list".to_owned(), None)]);
    }

    #[test]
    fn table_cells_drop_control_characters_and_fall_back() {
        let reply = json!({"user_notifications": [
            {"id": 1, "type": "Comment", "project": {"title": "Bo\u{1b}\u{9b}ard"}, "task": {"ticketNumber": "HT\tPR"}},
            {"id": 2, "created_at": "t", "ticketNumber": "X-2", "project": {"title": "", "name": "Nm"}, "seen": "new"},
            7
        ]});
        let want = "id\ttype\tticket\tproject\tcreatedAt\tseen\tstatus\n1\tComment\tHT PR\tBo  ard\t\t\t\n2\t\tX-2\tNm\tt\tnew\t\n";
        assert_eq!(inbox_table(&reply).unwrap(), want);
    }

    #[test]
    fn json_puts_notification_rows_before_tab_indexes() {
        let formatted = inbox_json(&serde_json::from_str(TWO_STREAMS).unwrap()).unwrap();
        let user_at = formatted.find("\"user_notifications\":[").unwrap();
        assert!(user_at < formatted.find("\"user_structured_data\"").unwrap(), "{formatted}");
        let parsed: Value = serde_json::from_str(&formatted).unwrap();
        assert_eq!(parsed["user_notifications"][0]["id"], 9);
        let legacy = json!({"success": false, "structuredData": {}, "notifications": [{"id": 4}], "split": false});
        let formatted = inbox_json(&legacy).unwrap();
        let want = r#"{"success":false,"user_notifications":[{"id":4}],"structuredData":{},"split":false}"#;
        assert_eq!(formatted, want);
        let (result, _) = run(&["list", "--json"], &[(200, r#"{"agent_notifications":[]}"#)]);
        assert_eq!(result.unwrap(), r#"{"success":true,"user_notifications":[],"agent_notifications":[]}"#);
        assert_eq!(inbox_json(&json!({"tabs": []})).unwrap_err().exit_code(), 7);
        assert_eq!(inbox_table(&json!([1])).unwrap_err().exit_code(), 7);
    }

    #[test]
    fn waiting_on_lists_blockers_instead() {
        let (result, calls) = run(&["list", "--waiting-on", "me", "--project", "15"], &[(200, r#"{"blockers":[]}"#)]);
        assert!(result.unwrap().starts_with("ticket\tstate\t"));
        assert_eq!(calls[0].1, "/mcp/inbox/list?waiting_on=me&projectId=15");
        let (result, calls) = run(&["list", "--user", "42", "--state", "waiting", "--json"], &[(200, "{}")]);
        assert_eq!(result.unwrap(), "{}");
        assert_eq!(calls[0].1, "/mcp/inbox/list?waiting_on=42&state=waiting");
        for alone in [&["list", "--project", "15"][..], &["list", "--state", "waiting"][..]] {
            let (result, calls) = run(alone, &[]);
            assert_eq!((result.unwrap_err().exit_code(), calls.len()), (2, 0), "{alone:?}");
        }
    }

    #[test]
    fn composition_and_archive_routes() {
        let (_, calls) = run(&["composition", "--project", "15"], &[]);
        assert_eq!(calls, [(Method::Get, "/mcp/inbox/composition?project_id=15".to_owned(), None)]);
        let (_, calls) = run(&["archive", "9", "-35688"], &[]);
        let body = json!({"notification_ids": [9, -35688]});
        assert_eq!(calls, [(Method::Post, "/mcp/inbox/archive".to_owned(), Some(body))]);
        let (_, calls) = run(&["unarchive", "9"], &[]);
        assert_eq!(calls[0].1, "/mcp/inbox/unarchive");
        let (result, calls) = run(&["archive", "x"], &[]);
        assert_eq!((result.unwrap_err().exit_code(), calls.len()), (2, 0));
        assert!(fake::rejected(&["inbox", "archive"]) && fake::rejected(&["inbox", "composition"]));
    }
}
