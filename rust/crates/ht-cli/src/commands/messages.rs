use clap::{Args, Subcommand};
use ht_core::{Api, CliError};
use serde_json::{Value, json};

use super::task::invalid;
use super::{integer, usage};

#[derive(Subcommand, Debug)]
pub enum MessagesCommand {
    #[command(about = "Return addressed notifications and the next cursor")]
    Poll(PollArgs),
}

#[derive(Args, Debug)]
pub struct PollArgs {
    #[arg(
        long,
        allow_negative_numbers = true,
        value_name = "notification-id",
        help = "Return notification IDs greater than this cursor"
    )]
    since: Option<String>,
}

pub fn run(api: &dyn Api, command: &MessagesCommand) -> Result<String, CliError> {
    let MessagesCommand::Poll(args) = command;
    let since = integer(args.since.as_deref().unwrap_or("0"), "since")?;
    if since < 0 {
        return Err(usage("since must be a non-negative integer"));
    }
    poll(&api.get("/mcp/inbox/list")?, since)
}

fn poll(reply: &Value, since: i64) -> Result<String, CliError> {
    let stream = reply.get("agent_notifications").or_else(|| reply.get("user_notifications"));
    let rows = stream.and_then(Value::as_array).ok_or_else(|| invalid("the inbox has no notification list"))?;
    let mut cursor = since;
    let mut picked = Vec::new();
    for row in rows {
        let id = notification_id(row)?;
        cursor = cursor.max(id);
        if id > since {
            picked.push((id, row));
        }
    }
    picked.sort_by_key(|&(id, _)| id);
    let messages: Vec<Value> = picked.into_iter().map(|(_, row)| row.clone()).collect();
    Ok(json!({"success": true, "messages": messages, "next_cursor": cursor}).to_string())
}

fn notification_id(row: &Value) -> Result<i64, CliError> {
    let unusable = || invalid("a notification has no usable id");
    match row.get("id") {
        Some(Value::Number(number)) => number.as_i64().ok_or_else(unusable),
        Some(Value::String(text)) => text.parse().map_err(|_| unusable()),
        _ => Err(unusable()),
    }
}

#[cfg(test)]
mod tests {
    use ht_core::{CliError, Method};

    use super::poll;
    use crate::Command;
    use crate::commands::fake::{self, FakeApi};

    fn run(args: &[&str], reply: &str) -> (Result<String, CliError>, usize) {
        let api = FakeApi::new(&[(200, reply)]);
        let Command::Messages { command } = fake::command(&[&["messages"][..], args].concat()) else {
            panic!("{args:?}")
        };
        let result = super::run(&api, &command);
        let calls = api.calls();
        assert!(calls.iter().all(|(method, path, _)| *method == Method::Get && path == "/mcp/inbox/list"));
        (result, calls.len())
    }

    #[test]
    fn poll_selects_the_agent_stream_in_cursor_order() {
        let reply = r#"{"success":true,"user_notifications":[{"id":101,"type":"Mentioned"}],"agent_notifications":[{"id":"13","type":"Assigned"},{"id":10,"type":"Mentioned"},{"id":"-35688","type":"Synthetic"},{"id":12,"type":"Comment"}]}"#;
        let want = r#"{"success":true,"messages":[{"id":12,"type":"Comment"},{"id":"13","type":"Assigned"}],"next_cursor":13}"#;
        assert_eq!(run(&["poll", "--since", "10"], reply).0.unwrap(), want);
    }

    #[test]
    fn poll_falls_back_to_the_user_stream() {
        let reply = r#"{"success":true,"user_notifications":[{"id":21,"type":"Mentioned"}]}"#;
        let want = r#"{"success":true,"messages":[{"id":21,"type":"Mentioned"}],"next_cursor":21}"#;
        assert_eq!(run(&["poll"], reply).0.unwrap(), want);
        let empty = r#"{"success":true,"messages":[],"next_cursor":40}"#;
        assert_eq!(run(&["poll", "--since", "40"], reply).0.unwrap(), empty);
    }

    #[test]
    fn bad_cursors_and_replies_are_refused() {
        for since in ["-1", "x"] {
            let (result, calls) = run(&["poll", "--since", since], "{}");
            assert_eq!((result.unwrap_err().exit_code(), calls), (2, 0), "{since}");
        }
        for reply in [r#"{"agent_notifications":null}"#, r#"{"user_notifications":[{"id":1.5}]}"#, r#"{"x":[]}"#] {
            assert_eq!(poll(&serde_json::from_str(reply).unwrap(), 0).unwrap_err().exit_code(), 7, "{reply}");
        }
        assert!(fake::rejected(&["messages", "list"]));
    }
}
