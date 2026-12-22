use clap::Args;
use ht_core::{Api, CliError};
use serde_json::{Map, Value};

use super::{Ticket, invalid, positive_id, with_task_link};
use crate::commands::usage;

const REASON_LIMIT: usize = 500;

#[derive(Args, Debug)]
pub struct WaitingOnArgs {
    #[arg(value_name = "ticket")]
    ticket: String,
    #[arg(long, allow_hyphen_values = true, value_name = "id|agent|me|none", help = "Waiting person or agent")]
    user: String,
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "Why the blocker is cleared (clear only)")]
    reason: Option<String>,
    #[arg(long, value_name = "id", help = "Project ID; treats a numeric task reference as its board index")]
    project: Option<String>,
}

#[derive(Args, Debug)]
pub struct BlockerCommentArgs {
    #[arg(value_name = "ticket")]
    ticket: String,
    #[arg(long = "comment-id", allow_hyphen_values = true, value_name = "id|none", help = "Blocking comment ID")]
    comment_id: String,
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "Why the blocker is cleared (clear only)")]
    reason: Option<String>,
    #[arg(long, value_name = "id", help = "Project ID; treats a numeric task reference as its board index")]
    project: Option<String>,
}

enum Waiting<'a> {
    Nobody,
    Agent(&'a str),
    User(i64),
}

pub fn waiting_on(api: &dyn Api, args: &WaitingOnArgs) -> Result<Value, CliError> {
    let user = args.user.as_str();
    let waiting = match user {
        "none" => Waiting::Nobody,
        "me" => Waiting::User(current_user(api)?),
        _ if user.bytes().all(|byte| byte.is_ascii_digit()) && !user.is_empty() => {
            Waiting::User(positive_id(user, "user")?)
        }
        _ => Waiting::Agent(user),
    };
    let reason = clear_reason(args.reason.as_deref(), matches!(waiting, Waiting::Nobody))?;
    let mut body = task_body(api, &args.ticket, args.project.as_deref())?;
    match waiting {
        Waiting::Agent(agent) => {
            body.insert("agentId".into(), agent.into());
        }
        Waiting::User(id) => {
            body.insert("userId".into(), id.into());
        }
        Waiting::Nobody => {
            body.insert("userId".into(), Value::Null);
            body.insert("blockerCommentId".into(), Value::Null);
        }
    }
    let reply = post(api, body, reason)?;
    if let Waiting::Agent(agent) = waiting {
        let Some(stored) = reply.get("task").and_then(|task| task.get("waitingOnAgentId")) else {
            return Err(invalid("the task has no waitingOnAgentId"));
        };
        if stored.as_str() != Some(agent) {
            return Err(CliError::Server(format!("response did not confirm agent {agent} as the waiting person")));
        }
    }
    with_task_link(reply)
}

pub fn blocker_comment(api: &dyn Api, args: &BlockerCommentArgs) -> Result<Value, CliError> {
    let comment = match args.comment_id.as_str() {
        "none" => None,
        text if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) => {
            Some(positive_id(text, "comment-id")?)
        }
        _ => return Err(usage("--comment-id must be a positive comment ID or none")),
    };
    let reason = clear_reason(args.reason.as_deref(), comment.is_none())?;
    let mut body = task_body(api, &args.ticket, args.project.as_deref())?;
    body.insert("blockerCommentId".into(), comment.map_or(Value::Null, Value::from));
    with_task_link(post(api, body, reason)?)
}

fn task_body(api: &dyn Api, ticket: &str, project: Option<&str>) -> Result<Map<String, Value>, CliError> {
    let id = Ticket::new(api, ticket, project)?.task()?.id;
    let mut body = Map::new();
    body.insert("taskId".into(), id.into());
    Ok(body)
}

fn post(api: &dyn Api, mut body: Map<String, Value>, reason: Option<String>) -> Result<Value, CliError> {
    if let Some(reason) = reason {
        body.insert("reason".into(), reason.into());
    }
    api.post("/mcp/tasks/waiting-on", Some(&body.into()))
}

fn current_user(api: &dyn Api) -> Result<i64, CliError> {
    let hello = api.get("/mcp/hello")?;
    hello
        .get("user")
        .and_then(|user| user.get("id"))
        .and_then(Value::as_i64)
        .filter(|id| *id > 0)
        .ok_or_else(|| invalid("/mcp/hello did not name the signed-in user"))
}

fn clear_reason(given: Option<&str>, clearing: bool) -> Result<Option<String>, CliError> {
    let Some(given) = given else { return Ok(None) };
    let reason = given.trim_matches([' ', '\t', '\r', '\n']);
    if !clearing {
        return Err(usage("--reason only applies when clearing a blocker"));
    }
    if reason.is_empty() {
        return Err(usage("--reason must say why the blocker is cleared"));
    }
    if reason.chars().count() > REASON_LIMIT {
        return Err(usage(format!("--reason must be {REASON_LIMIT} characters or fewer")));
    }
    Ok(Some(reason.to_owned()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::{get, last, post, refused, sent};

    const FOUND: &str = r#"{"tasks":[{"id":49511,"projectId":15}]}"#;

    #[test]
    fn waiting_on_posts_the_resolved_task_and_user() {
        let body = json!({"taskId": 49511, "userId": 6});
        assert_eq!(
            last(&["waiting-on", "htpr-7723", "--user", "6"], &[(200, FOUND)]),
            post("/mcp/tasks/waiting-on", body)
        );
        let cleared = last(&["waiting-on", "49511", "--user", "none", "--reason", " Answered "], &[(200, FOUND)]);
        let body = json!({"taskId": 49511, "userId": null, "blockerCommentId": null, "reason": "Answered"});
        assert_eq!(cleared, post("/mcp/tasks/waiting-on", body));
        let board =
            sent(&["waiting-on", "7723", "--project", "15", "--user", "6"], &[(200, FOUND), (200, r#"{"tasks":[]}"#)]);
        assert_eq!(board.len(), 3);
    }

    #[test]
    fn waiting_on_me_reads_the_signed_in_user_first() {
        let hello = r#"{"user":{"id":6},"agent":{"id":"agent-1"}}"#;
        let calls = sent(&["waiting-on", "HTPR-7723", "--user", "me"], &[(200, hello), (200, FOUND)]);
        assert_eq!(calls[0], get("/mcp/hello"));
        assert_eq!(calls[2], post("/mcp/tasks/waiting-on", json!({"taskId": 49511, "userId": 6})));
        for reply in ["{}", "null", r#"{"user":null}"#, r#"{"user":{"id":0}}"#, r#"{"user":{"id":"agent-1"}}"#] {
            assert_eq!(refused(&["waiting-on", "HTPR-7723", "--user", "me"], &[(200, reply)]), (7, 1));
        }
    }

    #[test]
    fn waiting_on_an_agent_must_be_confirmed() {
        let confirmed = r#"{"success":true,"task":{"waitingOnAgentId":"agent-1"}}"#;
        let calls = sent(&["waiting-on", "HTPR-7723", "--user", "agent-1"], &[(200, FOUND), (200, confirmed)]);
        assert_eq!(calls[1], post("/mcp/tasks/waiting-on", json!({"taskId": 49511, "agentId": "agent-1"})));
        let other = r#"{"success":true,"task":{"waitingOnAgentId":"agent-2"}}"#;
        assert_eq!(refused(&["waiting-on", "HTPR-7723", "--user", "agent-1"], &[(200, FOUND), (200, other)]), (7, 2));
    }

    #[test]
    fn bad_waiting_input_is_refused_before_http() {
        assert_eq!(refused(&["waiting-on", "HTPR-7723", "--user", "0"], &[]), (2, 0));
        assert_eq!(refused(&["waiting-on", "HTPR-7723", "--user", "9223372036854775808"], &[]), (2, 0));
        assert_eq!(refused(&["waiting-on", "HTPR-7723", "--user", "6", "--reason", "Answered"], &[]), (2, 0));
    }

    #[test]
    fn blocker_comment_marks_or_clears_the_comment() {
        let marked = last(&["blocker-comment", "htpr-7724", "--comment-id", "101"], &[(200, FOUND)]);
        assert_eq!(marked, post("/mcp/tasks/waiting-on", json!({"taskId": 49511, "blockerCommentId": 101})));
        let long = "a".repeat(500);
        let cleared =
            last(&["blocker-comment", "id:49511", "--comment-id", "none", "--reason", &long], &[(200, FOUND)]);
        let body = json!({"taskId": 49511, "blockerCommentId": null, "reason": long});
        assert_eq!(cleared, post("/mcp/tasks/waiting-on", body));
    }

    #[test]
    fn bad_blocker_comment_input_is_refused_before_http() {
        for value in ["", "invalid", "-1", "1.5", "+101", "me", "0", "9223372036854775808"] {
            assert_eq!(refused(&["blocker-comment", "HTPR-7724", "--comment-id", value], &[]), (2, 0));
        }
        for reason in ["", "invalid"] {
            assert_eq!(
                refused(&["blocker-comment", "HTPR-7724", "--comment-id", "101", "--reason", reason], &[]),
                (2, 0)
            );
        }
        let long = "a".repeat(501);
        for reason in ["   ", long.as_str()] {
            assert_eq!(
                refused(&["blocker-comment", "HTPR-7724", "--comment-id", "none", "--reason", reason], &[]),
                (2, 0)
            );
        }
    }
}
