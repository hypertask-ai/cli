use clap::{Args, ValueEnum};
use ht_api::generated::{Action, FollowTaskRequest};
use ht_core::{Api, CliError};
use serde_json::Value;

use super::Ticket;
use crate::commands::usage;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum FollowAction {
    Follow,
    Unfollow,
    Star,
    Unstar,
    Remind,
    Read,
}

impl From<FollowAction> for Action {
    fn from(action: FollowAction) -> Self {
        match action {
            FollowAction::Follow => Self::Follow,
            FollowAction::Unfollow => Self::Unfollow,
            FollowAction::Star => Self::Star,
            FollowAction::Unstar => Self::Unstar,
            FollowAction::Remind => Self::Remind,
            FollowAction::Read => Self::Read,
        }
    }
}

#[derive(Args, Debug)]
pub struct FollowArgs {
    #[arg(value_name = "ticket")]
    ticket: String,
    #[arg(long, value_enum, default_value = "follow", value_name = "action", help = "What to do with the task")]
    action: FollowAction,
    #[arg(long, value_name = "ISO-timestamp", help = "When to send the reminder (remind only)")]
    remind_at: Option<String>,
    #[arg(long, value_name = "id", help = "Project ID; treats a numeric task reference as its board index")]
    project: Option<String>,
}

pub fn follow(api: &dyn Api, args: &FollowArgs) -> Result<Value, CliError> {
    let reminds = args.action == FollowAction::Remind;
    if reminds && args.remind_at.is_none() {
        return Err(usage("--action remind needs --remind-at <ISO-timestamp>"));
    }
    if !reminds && args.remind_at.is_some() {
        return Err(usage("--remind-at only applies to --action remind"));
    }
    let mut ticket = Ticket::new(api, &args.ticket, args.project.as_deref())?;
    if args.action != FollowAction::Read {
        ticket.check_write()?;
    }
    let request = FollowTaskRequest {
        action: args.action.into(),
        task_id: ticket.task()?.id,
        remind_at: args.remind_at.clone(),
    };
    api.post("/mcp/tasks/follow", Some(&ht_api::body(&request)?))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::{get, post, refused, sent};

    const FOUND: &str = r#"{"tasks":[{"id":49511,"projectId":15}]}"#;
    const ROUTE: &str = "/mcp/tasks/follow";

    #[test]
    fn follow_is_the_default_action() {
        let calls = sent(&["follow", "htpr-7723"], &[(200, FOUND)]);
        let body = json!({"action": "follow", "taskId": 49511});
        assert_eq!(calls, [get("/mcp/tasks?ticket_number=HTPR-7723"), post(ROUTE, body)]);
    }

    #[test]
    fn every_action_reaches_the_server_by_name() {
        for action in ["follow", "unfollow", "star", "unstar", "read"] {
            let calls = sent(&["follow", "HTPR-7723", "--action", action], &[(200, FOUND)]);
            assert_eq!(calls[1], post(ROUTE, json!({"action": action, "taskId": 49511})));
        }
        let at = "2027-01-15T09:30:00Z";
        let calls = sent(&["follow", "HTPR-7723", "--action", "remind", "--remind-at", at], &[(200, FOUND)]);
        assert_eq!(calls[1], post(ROUTE, json!({"action": "remind", "taskId": 49511, "remindAt": at})));
    }

    #[test]
    fn a_reminder_without_a_time_or_a_time_without_a_reminder_is_refused_before_http() {
        assert_eq!(refused(&["follow", "HTPR-7723", "--action", "remind"], &[]), (2, 0));
        assert_eq!(refused(&["follow", "HTPR-7723", "--remind-at", "2027-01-15T09:30:00Z"], &[]), (2, 0));
    }

    #[test]
    fn a_bare_number_is_refused_for_a_write_and_accepted_for_a_read() {
        assert_eq!(refused(&["follow", "49511"], &[(200, FOUND)]), (2, 1));
        let calls = sent(&["follow", "49511", "--action", "read"], &[(200, FOUND)]);
        assert_eq!(calls[1], post(ROUTE, json!({"action": "read", "taskId": 49511})));
    }
}
