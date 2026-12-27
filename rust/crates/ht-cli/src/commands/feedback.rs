use clap::Args;
use ht_core::http::decode;
use ht_core::http::serde::Serialize;
use ht_core::{Api, CliError, Method};
use serde_json::Value;

use super::task::invalid;
use super::{integer, render, usage};

const CATEGORIES: [&str; 7] =
    ["call_failed", "empty_result", "unexpected_result", "auth_failed", "slow", "user_reported_broken", "other"];
const KINDS: [&str; 4] = ["bug", "friction", "missing", "idea"];
const SURFACES: [&str; 2] = ["cli", "agent"];
const LISTING_WORDS: [&str; 5] = ["list", "ls", "show", "get", "status"];
const LIST_HINT: &str = "List filed feedback with: hypertask task list --project 15 --label ai-feedback";

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde", rename_all = "camelCase")]
struct FeedbackRequest<'a> {
    surface: &'a str,
    client: &'a str,
    category: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<&'a str>,
}

#[derive(Args, Debug)]
pub struct FeedbackArgs {
    #[arg(value_name = "note")]
    note: Option<String>,
    #[arg(
        long,
        value_name = "bug|friction|missing|idea",
        help = "What you saw: a bug, friction, something missing or an idea. Kept on the ticket for our own team's agents"
    )]
    kind: Option<String>,
    #[arg(
        long,
        value_name = "value",
        help = "Feedback category: call_failed, empty_result, unexpected_result, auth_failed, slow, user_reported_broken, other (default: other)"
    )]
    category: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "command name", help = "Hypertask command that failed")]
    tool: Option<String>,
    #[arg(long, value_name = "http status", help = "HTTP status from 100 to 599")]
    status: Option<String>,
    #[arg(long, value_name = "slug", help = "Error code slug")]
    error_code: Option<String>,
    #[arg(
        long,
        allow_hyphen_values = true,
        value_name = "message",
        help = "Accepted for compatibility; free text is not stored"
    )]
    error: Option<String>,
    #[arg(long, value_name = "cli|agent", help = "Feedback surface (default: cli)")]
    surface: Option<String>,
}

pub fn run(api: &dyn Api, args: &FeedbackArgs, json: bool) -> Result<String, CliError> {
    let body = feedback_body(args)?;
    let (status, text) = api.request(Method::Post, "/mcp/feedback", Some(&body))?;
    if status == 404 {
        return Err(CliError::NotFound("Feedback is not enabled for this account".into()));
    }
    if status == 429 {
        return Err(CliError::RateLimited("Feedback rate limit reached, try again later".into()));
    }
    if status == 400
        && let Some(message) = refusal(&text)
    {
        eprintln!("hypertask feedback: {message}");
    }
    let reply = decode(status, &text)?;
    if json { Ok(render(&reply)) } else { filed(&reply) }
}

fn refusal(text: &str) -> Option<String> {
    let reply: Value = serde_json::from_str(text).ok()?;
    let message = reply.get("error").or_else(|| reply.get("message"))?;
    message.as_str().map(str::to_owned)
}

fn feedback_body(args: &FeedbackArgs) -> Result<Value, CliError> {
    let category = args.category.as_deref().unwrap_or("other");
    if !CATEGORIES.contains(&category) {
        return Err(usage(format!("valid categories: {}", CATEGORIES.join(", "))));
    }
    if args.kind.as_deref().is_some_and(|kind| !KINDS.contains(&kind)) {
        return Err(usage(format!("valid kinds: {}", KINDS.join(", "))));
    }
    let surface = args.surface.as_deref().unwrap_or("cli");
    if !SURFACES.contains(&surface) {
        return Err(usage(format!("valid surfaces: {}", SURFACES.join(", "))));
    }
    let listing = args.note.as_deref().filter(|note| LISTING_WORDS.iter().any(|word| note.eq_ignore_ascii_case(word)));
    if let Some(word) = listing {
        return Err(usage(format!("hypertask feedback has no {word} command; each call files one note.\n{LIST_HINT}")));
    }
    let status = args.status.as_deref().map(|status| integer(status, "status")).transpose()?;
    if status.is_some_and(|status| !(100..=599).contains(&status)) {
        return Err(usage("status must be an HTTP status from 100 to 599"));
    }
    ht_api::body(&FeedbackRequest {
        surface,
        client: "hypertask-cli",
        category,
        kind: args.kind.as_deref(),
        tool: args.tool.as_deref().map(tool_slug),
        status,
        error_code: args.error_code.as_deref(),
        error: args.error.as_deref(),
        note: args.note.as_deref(),
    })
}

fn tool_slug(value: &str) -> String {
    let mut slug = String::new();
    for character in value.trim_matches([' ', '\t', '\r', '\n']).chars() {
        let out = if matches!(character, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c') {
            '-'
        } else {
            character.to_ascii_lowercase()
        };
        if out == '-' && slug.ends_with('-') {
            continue;
        }
        slug.push(out);
    }
    slug.trim_matches('-').to_owned()
}

fn filed(reply: &Value) -> Result<String, CliError> {
    let unusable = || invalid("the feedback reply has no ticket");
    let ticket = reply["ticketNumber"].as_str().ok_or_else(unusable)?;
    let url = reply["url"].as_str().ok_or_else(unusable)?;
    let deduped = reply["deduped"].as_bool().ok_or_else(unusable)?;
    let count = reply["count"].as_u64().ok_or_else(unusable)?;
    reply["success"].as_bool().ok_or_else(unusable)?;
    if deduped {
        Ok(format!("Added to {ticket} (seen {count} times): {url}"))
    } else {
        Ok(format!("Filed {ticket}: {url}"))
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use ht_core::{CliError, Method};
    use serde_json::json;

    use super::tool_slug;
    use crate::commands::fake::{self, Call, FakeApi};
    use crate::{Cli, Command};

    const FILED: &str = r#"{"success":true,"ticketNumber":"HTPR-9","url":"https://x.t/9","deduped":false,"count":1}"#;

    fn run(args: &[&str], replies: &[(u16, &str)]) -> (Result<String, CliError>, Vec<Call>) {
        let api = FakeApi::new(replies);
        let cli = Cli::try_parse_from([&["hypertask", "feedback"][..], args].concat()).unwrap();
        let Command::Feedback(feedback) = &cli.command else { panic!("{args:?}") };
        (super::run(&api, feedback, cli.json), api.calls())
    }

    #[test]
    fn feedback_posts_one_note_and_prints_the_ticket() {
        let args = ["Unexpected failure", "--kind", "bug", "--tool", "  Task  GET ", "--status=503"];
        let full = [&args[..], &["--error-code", "up", "--error", "Unavailable", "--surface", "agent"][..]].concat();
        let (result, calls) = run(&full, &[(200, FILED)]);
        assert_eq!(result.unwrap(), "Filed HTPR-9: https://x.t/9");
        let mut body = json!({"surface": "agent", "client": "hypertask-cli", "category": "other"});
        body["kind"] = json!("bug");
        body["tool"] = json!("task-get");
        body["status"] = json!(503);
        body["errorCode"] = json!("up");
        body["error"] = json!("Unavailable");
        body["note"] = json!("Unexpected failure");
        assert_eq!(calls, [(Method::Post, "/mcp/feedback".to_owned(), Some(body))]);
        let wire = r#"{"surface":"agent","client":"hypertask-cli","category":"other","kind":"bug","tool":"task-get","status":503,"errorCode":"up","error":"Unavailable","note":"Unexpected failure"}"#;
        assert_eq!(calls[0].2.as_ref().unwrap().to_string(), wire);
        let (_, calls) = run(&[], &[(200, FILED)]);
        let least = r#"{"surface":"cli","client":"hypertask-cli","category":"other"}"#;
        assert_eq!(calls[0].2.as_ref().unwrap().to_string(), least);
    }

    #[test]
    fn repeats_and_json_print_what_the_server_said() {
        let seen = r#"{"success":true,"ticketNumber":"HTPR-9","url":"https://x.t/9","deduped":true,"count":4}"#;
        let (result, _) = run(&["again", "--category", "slow"], &[(200, seen)]);
        assert_eq!(result.unwrap(), "Added to HTPR-9 (seen 4 times): https://x.t/9");
        let (result, _) = run(&["again", "--json"], &[(200, FILED)]);
        assert_eq!(result.unwrap(), FILED);
        let (result, _) = run(&["again"], &[(200, r#"{"success":true}"#)]);
        assert_eq!(result.unwrap_err().exit_code(), 7);
    }

    #[test]
    fn server_refusals_keep_their_meaning() {
        let cases = [(404, 4), (429, 6), (400, 2), (500, 7)];
        for (status, code) in cases {
            let (result, _) = run(&["note"], &[(status, r#"{"error":"no"}"#)]);
            assert_eq!(result.unwrap_err().exit_code(), code, "{status}");
        }
        let (result, _) = run(&["note"], &[(200, r#"{"success":false,"error":"no"}"#)]);
        assert_eq!(result.unwrap_err().exit_code(), 7);
    }

    #[test]
    fn bad_input_is_refused_before_http() {
        let cases: [&[&str]; 7] = [
            &["note", "--category", "weird"],
            &["note", "--kind", "rant"],
            &["note", "--surface", "web"],
            &["note", "--status", "99"],
            &["note", "--status", "x"],
            &["List"],
            &["status"],
        ];
        for args in cases {
            let (result, calls) = run(args, &[]);
            assert_eq!((result.unwrap_err().exit_code(), calls.len()), (2, 0), "{args:?}");
        }
        assert!(fake::rejected(&["feedback", "a", "b"]));
    }

    #[test]
    fn tool_names_become_slugs() {
        assert_eq!(tool_slug("  Task\tGET \u{b} comments "), "task-get-comments");
        assert_eq!(tool_slug("--task--get--"), "task-get");
        assert_eq!(tool_slug("   "), "");
    }
}
