use std::time::{SystemTime, UNIX_EPOCH};

use clap::Args;
use ht_core::{Api, CliError, Query};
use serde_json::Value;

use super::task::{invalid, positive_id};
use super::{render, usage};

const HEADER: &str = "ticket\tstate\tboardTitle\tsection\tpriority\twaitingSince\tage\tquestion\trecommendation\turl\n";
const STATES: [&str; 3] = ["waiting", "answered", "no-question"];

#[derive(Args, Debug)]
pub struct BlockersArgs {
    #[arg(long, value_name = "user", help = "Blockers waiting on me or a positive user ID")]
    user: Vec<String>,
    #[arg(long, value_name = "user", help = "Blockers waiting on me or a positive user ID")]
    waiting_on: Vec<String>,
    #[arg(long, value_name = "id", help = "Filter by project ID; repeat for multiple projects")]
    project: Vec<String>,
    #[arg(long, value_name = "state", help = "Filter blockers: waiting, answered, or no-question")]
    state: Vec<String>,
}

impl BlockersArgs {
    #[must_use]
    pub fn names_person(&self) -> bool {
        !self.user.is_empty() || !self.waiting_on.is_empty()
    }

    #[must_use]
    pub fn filters_blockers(&self) -> bool {
        !self.project.is_empty() || !self.state.is_empty()
    }
}

pub fn run(api: &dyn Api, args: &BlockersArgs, json: bool) -> Result<String, CliError> {
    let reply = api.get(path(args)?.as_str())?;
    if json { Ok(render(&reply)) } else { table(&reply, now()) }
}

fn path(args: &BlockersArgs) -> Result<Query, CliError> {
    if args.user.len() + args.waiting_on.len() > 1 {
        return Err(usage("name the waiting person once, with --user or --waiting-on"));
    }
    for (label, user) in
        args.user.iter().map(|user| ("--user", user)).chain(args.waiting_on.iter().map(|user| ("--waiting-on", user)))
    {
        if user != "me" {
            check_id(user, label)?;
        }
    }
    for project in &args.project {
        check_id(project, "--project")?;
    }
    if args.state.len() > 1 {
        return Err(usage("--state may be given once"));
    }
    if args.state.iter().any(|state| !STATES.contains(&state.as_str())) {
        return Err(usage("--state must be waiting, answered, or no-question"));
    }
    let mut path = Query::new("/mcp/inbox/list");
    path.add("waiting_on", args.user.first().or(args.waiting_on.first()).map_or("me", String::as_str));
    for project in &args.project {
        path.add("projectId", project);
    }
    path.add_opt("state", args.state.first().map(String::as_str));
    Ok(path)
}

fn check_id(value: &str, label: &str) -> Result<(), CliError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(usage(format!("{label} must be a positive integer")));
    }
    positive_id(value, label).map(|_| ())
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
}

fn table(reply: &Value, clock: i64) -> Result<String, CliError> {
    let Some(rows) = reply.get("blockers").and_then(Value::as_array) else {
        return Err(invalid("the reply has no blockers list"));
    };
    let mut out = String::from(HEADER);
    for row in rows {
        if !row.is_object() {
            return Err(invalid("a blocker is not an object"));
        }
        let mut cells: Vec<String> = ["ticketNumber", "state", "boardTitle", "section", "priority", "waitingSince"]
            .map(|key| cell(&row[key]))
            .into();
        cells.push(age(text_of(&row["waitingSince"]), clock).unwrap_or_default());
        cells.push(brief(text_of(&row["question"]), 60));
        cells.push(brief(text_of(&row["recommendation"]), 40));
        cells.push(cell(&row["url"]));
        out.push_str(&cells.join("\t"));
        out.push('\n');
    }
    Ok(out)
}

pub fn text_of(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

pub fn cell(value: &Value) -> String {
    match value {
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => clean(text),
        Value::Null | Value::Array(_) | Value::Object(_) => String::new(),
    }
}

pub fn clean(text: &str) -> String {
    text.chars().map(|c| if c < ' ' || ('\u{7f}'..='\u{9f}').contains(&c) { ' ' } else { c }).collect()
}

fn brief(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let mut out = clean(&chars.by_ref().take(limit).collect::<String>());
    if chars.next().is_some() {
        out.push_str("...");
    }
    out
}

fn age(value: &str, now: i64) -> Option<String> {
    let bytes = value.as_bytes();
    let shaped = bytes.len() >= 20
        && value.ends_with('Z')
        && [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')].iter().all(|&(at, want)| bytes[at] == want);
    if !shaped {
        return None;
    }
    let field = |from: usize, to: usize| value.get(from..to)?.parse::<u32>().ok();
    let (year, month, day) = (field(0, 4)?, field(5, 7)?, field(8, 10)?);
    let (hour, minute, second) = (field(11, 13)?, field(14, 16)?, field(17, 19)?);
    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || day < 1
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let leap = |year: u32| (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let lengths = [31, if leap(year) { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let before = usize::try_from(month - 1).ok()?;
    if day > lengths[before] {
        return None;
    }
    let years: i64 = (1970..year).map(|year| if leap(year) { 366 } else { 365 }).sum();
    let months: i64 = lengths[..before].iter().map(|&length| i64::from(length)).sum();
    let days = years + months + i64::from(day) - 1;
    let then = days * 86400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
    let hours = (now - then).max(0) / 3600;
    Some(format!("{}d {}h", hours / 24, hours % 24))
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use ht_core::CliError;
    use serde_json::json;

    use super::{age, table};
    use crate::commands::fake::FakeApi;
    use crate::{Cli, Command};

    fn run(args: &[&str], replies: &[(u16, &str)]) -> (Result<String, CliError>, Vec<String>) {
        let api = FakeApi::new(replies);
        let cli = Cli::try_parse_from([&["hypertask", "blockers"][..], args].concat()).unwrap();
        let Command::Blockers(blockers) = &cli.command else { panic!("{args:?}") };
        let result = super::run(&api, blockers, cli.json);
        (result, api.lines())
    }

    #[test]
    fn blockers_filter_by_person_board_and_state() {
        let cases: [(&[&str], &str); 4] = [
            (&[], "waiting_on=me"),
            (&["--user", "me"], "waiting_on=me"),
            (&["--user", "42", "--project", "15", "--project", "16"], "waiting_on=42&projectId=15&projectId=16"),
            (
                &["--waiting-on", "42", "--project", "15", "--state", "no-question"],
                "waiting_on=42&projectId=15&state=no-question",
            ),
        ];
        for (args, query) in cases {
            let (_, lines) = run(&[args, &["--json"]].concat(), &[(200, r#"{"blockers":[]}"#)]);
            assert_eq!(lines, vec![format!("GET /mcp/inbox/list?{query}")]);
        }
    }

    #[test]
    fn bad_filters_are_refused_before_http() {
        let cases: [&[&str]; 10] = [
            &["--user", "bad"],
            &["--user", "0"],
            &["--user", "me", "--user", "42"],
            &["--user", "me", "--waiting-on", "42"],
            &["--waiting-on", "me", "--waiting-on", "42"],
            &["--state", "waiting", "--state", "answered"],
            &["--waiting-on", "0"],
            &["--waiting-on", "+1"],
            &["--project", "15", "--project", "bad"],
            &["--state", "invalid"],
        ];
        for args in cases {
            let (result, lines) = run(args, &[]);
            assert_eq!((result.unwrap_err().exit_code(), lines.len()), (2, 0), "{args:?}");
        }
    }

    #[test]
    fn the_table_keeps_full_links_and_cleans_text() {
        let reply = json!({"success": true, "blockers": [{"ticketNumber": "HTPR-1", "state": "waiting", "boardTitle": "Board", "section": "Doing", "priority": "High", "question": "Why?\nNow?", "recommendation": "Yes", "url": "https://app.hypertask.ai/detail/project-15/1"}]});
        let want = "ticket\tstate\tboardTitle\tsection\tpriority\twaitingSince\tage\tquestion\trecommendation\turl\nHTPR-1\twaiting\tBoard\tDoing\tHigh\t\t\tWhy? Now?\tYes\thttps://app.hypertask.ai/detail/project-15/1\n";
        assert_eq!(table(&reply, 0).unwrap(), want);
        let long = "abcdefghijklmnopqrstuvwxyz".repeat(3);
        let rows: Vec<_> = (0..26).map(|_| json!({"question": long, "url": "https://example.com/full-link"})).collect();
        let printed = table(&json!({"blockers": rows}), 0).unwrap();
        assert_eq!(printed.lines().count(), 27);
        assert_eq!(printed.matches("https://example.com/full-link").count(), 26);
        assert!(printed.contains(&format!("{}...", &long[..60])));
        assert_eq!(table(&json!({"blockers": [1]}), 0).unwrap_err().exit_code(), 7);
        let (result, _) = run(&[], &[(200, r#"{"success":true}"#)]);
        assert_eq!(result.unwrap_err().exit_code(), 7);
    }

    #[test]
    fn age_counts_days_and_hours_since_the_wait_began() {
        let then = 1_767_225_600;
        assert_eq!(age("2026-01-01T00:00:00.000Z", then + 2 * 86400 + 5 * 3600 + 59), Some("2d 5h".into()));
        assert_eq!(age("2024-02-29T12:00:00Z.000", 0), None);
        assert_eq!(age("2024-02-29T12:00:00.000Z", 0), Some("0d 0h".into()));
        assert_eq!(age("2023-02-29T12:00:00.000Z", 0), None);
        assert_eq!(age("2026-01-01", 0), None);
    }
}
