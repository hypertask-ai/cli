use std::cmp::Ordering;

use clap::{Args, Subcommand};
use ht_api::generated::{DeleteTimeRequest, LogTimeRequest, TimerRequest, UpdateTimeRequest};
use ht_api::tasks::Patch;
use ht_core::{Api, CliError, Query};
use serde_json::Value;

use super::task::positive_id;
use super::{idempotency, integer, positive, usage};

const NEGATIVE_FLAGS: &str = "negative time corrections do not accept --date, --note or --timezone-offset-minutes; use time update with an entry id";
const TOO_LARGE: &str =
    "correction exceeds the latest completed time entry; use time update or time delete with its entry id";
const NOT_WHOLE_MINUTES: &str =
    "the latest completed entry is not a whole number of minutes; use time update or time delete with its entry id";

#[derive(Subcommand, Debug)]
pub enum TimeCommand {
    #[command(about = "Start tracking time for a task")]
    Start(TaskArg),
    #[command(about = "Stop tracking time for a task")]
    Stop(TaskArg),
    #[command(about = "Pause the running timer for a task")]
    Pause(TaskArg),
    #[command(about = "Resume the paused timer for a task")]
    Resume(TaskArg),
    #[command(about = "Show time-tracking status for a task")]
    Status(TaskArg),
    #[command(
        about = "Log time with optional note/date, or subtract from your latest completed entry with negative minutes"
    )]
    Log(LogArgs),
    #[command(
        alias = "edit",
        about = "Update a completed time entry; provide at least one of --minutes, --date or --note"
    )]
    Update(EntryUpdate),
    #[command(about = "Delete a time entry")]
    Delete(EntryArg),
    #[command(about = "List running timers")]
    Running,
    #[command(about = "Show a time report")]
    Report(ReportArgs),
}

#[derive(Args, Debug)]
pub struct TaskArg {
    #[arg(value_name = "task")]
    task: String,
}

#[derive(Args, Debug)]
pub struct LogArgs {
    #[arg(value_name = "task")]
    task: String,
    #[arg(value_name = "minutes", allow_negative_numbers = true)]
    minutes: String,
    #[command(flatten)]
    fields: EntryFields,
}

#[derive(Args, Debug)]
pub struct EntryFields {
    #[arg(long, value_name = "YYYY-MM-DD", help = "Move the entry to a local calendar date")]
    date: Option<String>,
    #[arg(long, allow_negative_numbers = true, value_name = "n", help = "Timezone offset used with --date")]
    timezone_offset_minutes: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "Note for the entry")]
    note: Option<String>,
}

impl EntryFields {
    fn offset(&self) -> Result<Option<i64>, CliError> {
        self.timezone_offset_minutes.as_deref().map(|value| integer(value, "timezone-offset-minutes")).transpose()
    }
}

#[derive(Args, Debug)]
pub struct EntryArg {
    #[arg(value_name = "entry-id")]
    entry: String,
}

#[derive(Args, Debug)]
pub struct EntryUpdate {
    #[command(flatten)]
    target: EntryArg,
    #[arg(long, value_name = "n", help = "Replacement duration in minutes")]
    minutes: Option<String>,
    #[command(flatten)]
    fields: EntryFields,
}

#[derive(Args, Debug)]
pub struct ReportArgs {
    #[arg(long, value_name = "id", help = "Filter by board")]
    board: Option<String>,
    #[arg(long, value_name = "id", help = "Filter by task")]
    task: Option<String>,
    #[arg(long, value_name = "id|me", help = "Filter by numeric user id or \"me\"")]
    user: Option<String>,
    #[arg(long, value_name = "date", help = "Filter from date (YYYY-MM-DD or an ISO 8601 timestamp)")]
    from: Option<String>,
    #[arg(long, value_name = "date", help = "Filter to date (YYYY-MM-DD or an ISO 8601 timestamp)")]
    to: Option<String>,
    #[arg(long, help = "Only include running timers")]
    running: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Correction {
    Update { entry: i64, minutes: i64 },
    Delete(i64),
}

pub fn run(api: &dyn Api, command: &TimeCommand) -> Result<Value, CliError> {
    match command {
        TimeCommand::Start(args) => idempotency::create(api, "/mcp/time/start", &timer_body(args)?),
        TimeCommand::Stop(args) => timer(api, "stop", args),
        TimeCommand::Pause(args) => timer(api, "pause", args),
        TimeCommand::Resume(args) => timer(api, "resume", args),
        TimeCommand::Status(args) => timer(api, "status", args),
        TimeCommand::Log(args) => log(api, args),
        TimeCommand::Update(args) => update(api, args),
        TimeCommand::Delete(args) => delete_entry(api, positive_id(&args.entry, "entry-id")?),
        TimeCommand::Running => api.get("/mcp/time/running"),
        TimeCommand::Report(args) => api.get(report_path(args)?.as_str()),
    }
}

/// The server ignores a filter it cannot read and then reports every entry, so a bad one is refused here.
fn report_path(args: &ReportArgs) -> Result<Query, CliError> {
    let board = args.board.as_deref().map(|text| row_id(text, "board")).transpose()?;
    let user = args.user.as_deref().map(user_filter).transpose()?;
    let from = args.from.as_deref().map(|text| date_filter(text, "from")).transpose()?;
    let to = args.to.as_deref().map(|text| date_filter(text, "to")).transpose()?;
    let mut path = Query::new("/mcp/time/report");
    path.add_opt("board", board.as_deref())
        .add_opt("task", args.task.as_deref())
        .add_opt("user", user.as_deref())
        .add_opt("from", from)
        .add_opt("to", to);
    if args.running {
        path.add("running", "1");
    }
    Ok(path)
}

/// A positive id that fits the server's 32-bit columns.
fn row_id(text: &str, flag: &str) -> Result<String, CliError> {
    let id = positive(text, &format!("--{flag}"))?;
    i32::try_from(id).map(|id| id.to_string()).map_err(|_| usage(format!("--{flag} must be at most {}", i32::MAX)))
}

fn user_filter(text: &str) -> Result<String, CliError> {
    if text.trim() == "me" {
        return Ok("me".to_owned());
    }
    row_id(text, "user").map_err(|_| usage(format!("--user must be \"me\" or a user id from 1 to {}", i32::MAX)))
}

fn date_filter<'a>(text: &'a str, flag: &str) -> Result<&'a str, CliError> {
    let text = text.trim();
    if is_iso_date(text) {
        return Ok(text);
    }
    Err(usage(format!(
        "--{flag} must be a date like 2026-12-31 or a timestamp like 2026-12-31T09:00:00Z, not {text:?}"
    )))
}

/// `YYYY-MM-DD`, or that day with `THH:MM`, optional seconds and fraction, and an optional `Z` or `+HH:MM` offset.
fn is_iso_date(text: &str) -> bool {
    let (day, time) = text.split_once('T').map_or((text, None), |(day, time)| (day, Some(time)));
    is_calendar_day(day) && time.is_none_or(is_iso_time)
}

fn is_calendar_day(text: &str) -> bool {
    let fields: Vec<&str> = text.split('-').collect();
    let &[year, month, day] = fields.as_slice() else { return false };
    let (Some(year), Some(month), Some(day)) = (digits(year, 4), digits(month, 2), digits(day, 2)) else {
        return false;
    };
    let is_leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let last = match month {
        2 if is_leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return false,
    };
    (1..=last).contains(&day)
}

fn is_iso_time(text: &str) -> bool {
    let (clock, offset) = match text.strip_suffix('Z') {
        Some(clock) => (clock, None),
        None => text.split_once(['+', '-']).map_or((text, None), |(clock, offset)| (clock, Some(offset))),
    };
    let (clock, fraction) = clock.split_once('.').map_or((clock, None), |(clock, part)| (clock, Some(part)));
    let fields: Vec<&str> = clock.split(':').collect();
    let is_clock = match fields.as_slice() {
        &[hour, minute] => fraction.is_none() && is_hour_minute(hour, minute),
        &[hour, minute, second] => is_hour_minute(hour, minute) && digits(second, 2).is_some_and(|value| value < 60),
        _ => false,
    };
    is_clock
        && fraction.is_none_or(|part| (1..=9).contains(&part.len()) && digits(part, part.len()).is_some())
        && offset.is_none_or(|offset| offset.split_once(':').is_some_and(|(hour, minute)| is_hour_minute(hour, minute)))
}

fn is_hour_minute(hour: &str, minute: &str) -> bool {
    digits(hour, 2).is_some_and(|value| value < 24) && digits(minute, 2).is_some_and(|value| value < 60)
}

/// The number in a field of exactly `width` ASCII digits.
fn digits(text: &str, width: usize) -> Option<u32> {
    let is_exact = text.len() == width && text.bytes().all(|byte| byte.is_ascii_digit());
    if is_exact { text.parse().ok() } else { None }
}

fn timer(api: &dyn Api, action: &str, args: &TaskArg) -> Result<Value, CliError> {
    api.post(&format!("/mcp/time/{action}"), Some(&timer_body(args)?))
}

fn timer_body(args: &TaskArg) -> Result<Value, CliError> {
    ht_api::body(&TimerRequest { task: args.task.clone() })
}

fn log(api: &dyn Api, args: &LogArgs) -> Result<Value, CliError> {
    let minutes = integer(&args.minutes, "minutes")?;
    if minutes == 0 {
        return Err(usage("minutes must not be zero"));
    }
    let offset = args.fields.offset()?;
    if minutes < 0 {
        if args.fields.date.is_some() || args.fields.note.is_some() || offset.is_some() {
            return Err(usage(NEGATIVE_FLAGS));
        }
        return correct_latest(api, &args.task, minutes);
    }
    let request = LogTimeRequest {
        task: args.task.clone(),
        minutes,
        date: args.fields.date.clone(),
        note: Patch::set_if(args.fields.note.clone()),
        timezone_offset_minutes: offset,
    };
    idempotency::create(api, "/mcp/time/log", &ht_api::body(&request)?)
}

fn update(api: &dyn Api, args: &EntryUpdate) -> Result<Value, CliError> {
    let entry = positive_id(&args.target.entry, "entry-id")?;
    let minutes = args.minutes.as_deref().map(|value| positive_id(value, "minutes")).transpose()?;
    let (date, note) = (args.fields.date.clone(), args.fields.note.clone());
    if minutes.is_none() && date.is_none() && note.is_none() {
        return Err(usage("provide at least one field to change: --minutes, --date or --note"));
    }
    let offset = args.fields.offset()?;
    update_entry(api, &UpdateTimeRequest { entry_id: entry, minutes, date, note, timezone_offset_minutes: offset })
}

fn correct_latest(api: &dyn Api, task: &str, minutes: i64) -> Result<Value, CliError> {
    let decrement = minutes.checked_neg().ok_or_else(|| usage("minutes correction is too large"))?;
    let mut path = Query::new("/mcp/time/report");
    path.add("task", task).add("user", "me");
    match plan(&api.get(path.as_str())?, decrement)? {
        Correction::Update { entry: entry_id, minutes } => {
            let request = UpdateTimeRequest {
                entry_id,
                minutes: Some(minutes),
                date: None,
                note: None,
                timezone_offset_minutes: None,
            };
            update_entry(api, &request)
        }
        Correction::Delete(entry) => delete_entry(api, entry),
    }
}

fn plan(report: &Value, decrement: i64) -> Result<Correction, CliError> {
    let entries = report.get("entries").and_then(Value::as_array);
    let entries = entries.ok_or_else(|| usage("time report did not contain a usable completed entry"))?;
    for entry in entries {
        if entry.get("endedAt").is_none_or(Value::is_null) {
            continue;
        }
        let id = entry.get("id").and_then(Value::as_i64);
        let seconds = entry.get("seconds").and_then(Value::as_i64);
        let (Some(id), Some(seconds)) = (id, seconds) else { continue };
        if id <= 0 || seconds < 0 {
            continue;
        }
        if seconds == 0 || seconds % 60 != 0 {
            return Err(usage(NOT_WHOLE_MINUTES));
        }
        let current = seconds / 60;
        return match decrement.cmp(&current) {
            Ordering::Greater => Err(usage(TOO_LARGE)),
            Ordering::Equal => Ok(Correction::Delete(id)),
            Ordering::Less => Ok(Correction::Update { entry: id, minutes: current - decrement }),
        };
    }
    Err(usage("no completed time entry found for this task"))
}

fn update_entry(api: &dyn Api, request: &UpdateTimeRequest) -> Result<Value, CliError> {
    api.post("/mcp/time/update", Some(&ht_api::body(request)?))
}

fn delete_entry(api: &dyn Api, entry: i64) -> Result<Value, CliError> {
    api.post("/mcp/time/delete", Some(&ht_api::body(&DeleteTimeRequest { entry_id: entry })?))
}

#[cfg(test)]
mod tests {
    use ht_core::{CliError, Method};
    use serde_json::{Value, json};

    use super::{Correction, plan};
    use crate::Command;
    use crate::commands::fake::{self, Call, FakeApi};

    const REPORT: &str = r#"{"success":true,"entries":[{"id":120,"seconds":60,"endedAt":null},{"id":119,"seconds":1800,"endedAt":"2026-08-29T11:21:16.117Z"}]}"#;

    fn run(args: &[&str], replies: &[(u16, &str)]) -> (Result<Value, CliError>, Vec<Call>) {
        let api = FakeApi::new(replies);
        let Command::Time { command } = fake::command(&[&["time"][..], args].concat()) else { panic!("{args:?}") };
        (super::run(&api, &command), api.calls())
    }

    fn sent(args: &[&str], replies: &[(u16, &str)]) -> Vec<Call> {
        let (result, calls) = run(args, replies);
        result.unwrap();
        calls
    }

    fn posted(path: &str, body: Value) -> Call {
        (Method::Post, path.into(), Some(body))
    }

    #[test]
    fn timers_post_the_task_to_their_action() {
        for action in ["start", "stop", "pause", "resume", "status"] {
            let path = format!("/mcp/time/{action}");
            assert_eq!(sent(&[action, "HTPR-1"], &[]), [posted(&path, json!({"task": "HTPR-1"}))]);
        }
        assert_eq!(sent(&["running"], &[]), [(Method::Get, "/mcp/time/running".to_owned(), None)]);
    }

    #[test]
    fn report_passes_its_filters() {
        let dates = ["--from", "2026-12-01", "--to", "2026-12-31"];
        let args = ["report", "--board", "15", "--task", "HTPR-1", "--user", "me", "--running"];
        let calls = sent(&[&args[..], &dates[..]].concat(), &[]);
        let want = "/mcp/time/report?board=15&task=HTPR-1&user=me&from=2026-12-01&to=2026-12-31&running=1";
        assert_eq!(calls, [(Method::Get, want.to_owned(), None)]);
        assert_eq!(sent(&["report", "--user", "2147483647"], &[])[0].1, "/mcp/time/report?user=2147483647");
        assert_eq!(sent(&["report"], &[])[0].1, "/mcp/time/report");
    }

    #[test]
    fn report_refuses_a_bad_filter_before_http() {
        let cases: [(&str, &[&str]); 4] = [
            ("--board", &["15x", "abc", "0", "-1", "1.5", "2147483648", ""]),
            ("--user", &["15x", "Me", "0", "2147483648", ""]),
            ("--from", &["last week", "31/12/2026", "2026-02-30", "2026-13-01", "2026-1-1", "+026-01-01", ""]),
            ("--to", &["tomorrow", "2025-02-29", "2026-12-31T", "2026-12-31T25:00Z", "2026-12-31T09:00:00+1", "é"]),
        ];
        for (flag, values) in cases {
            for value in values {
                let (result, calls) = run(&["report", &format!("{flag}={value}")], &[]);
                let error = result.unwrap_err();
                assert_eq!((error.exit_code(), calls.len()), (2, 0), "{flag}={value}");
                assert!(error.message().starts_with(&format!("{flag} must be ")), "{}", error.message());
            }
        }
    }

    #[test]
    fn report_dates_are_days_or_timestamps() {
        for date in [
            "2026-12-31",
            "2024-02-29",
            "2000-02-29",
            "2026-12-31T09:00",
            "2026-12-31T09:00Z",
            "2026-12-31T09:00:00",
            "2026-12-31T09:00:00.123Z",
            "2026-12-31T09:00:00+01:00",
            "2026-12-31T09:00:00-05:30",
        ] {
            assert!(super::is_iso_date(date), "{date}");
        }
        for date in ["1900-02-29", "2026-04-31", "2026-12-31T09:00.5Z", "2026-12-31T09:00:00.Z", "2026-12-31 09:00"] {
            assert!(!super::is_iso_date(date), "{date}");
        }
    }

    #[test]
    fn log_posts_positive_minutes_with_fields() {
        let args = ["log", "RINT-86", "30", "--date", "2026-09-30", "--note", "x", "--timezone-offset-minutes", "-60"];
        let mut body = json!({"task": "RINT-86", "minutes": 30, "date": "2026-09-30"});
        body["timezone_offset_minutes"] = json!(-60);
        body["note"] = json!("x");
        assert_eq!(sent(&args, &[]), [posted("/mcp/time/log", body)]);
    }

    #[test]
    fn negative_log_corrects_the_latest_completed_entry() {
        let calls = sent(&["log", "RINT-32", "-10"], &[(200, REPORT)]);
        assert_eq!(calls[0], (Method::Get, "/mcp/time/report?task=RINT-32&user=me".to_owned(), None));
        assert_eq!(calls[1], posted("/mcp/time/update", json!({"entry_id": 119, "minutes": 20})));
        let calls = sent(&["log", "RINT-32", "-30"], &[(200, REPORT)]);
        assert_eq!(calls[1], posted("/mcp/time/delete", json!({"entry_id": 119})));
    }

    #[test]
    fn correction_plans_refuse_what_they_cannot_change() {
        let report: Value = serde_json::from_str(REPORT).unwrap();
        assert_eq!(plan(&report, 10).unwrap(), Correction::Update { entry: 119, minutes: 20 });
        assert_eq!(plan(&report, 30).unwrap(), Correction::Delete(119));
        assert_eq!(plan(&report, 31).unwrap_err().exit_code(), 2);
        let running = json!({"entries": [{"id": 120, "seconds": 60, "endedAt": null}, {"id": 1, "seconds": 60}]});
        assert!(plan(&running, 1).unwrap_err().message().contains("no completed time entry"));
        let ragged = json!({"entries": [{"id": 119, "seconds": 90, "endedAt": "t"}]});
        assert!(plan(&ragged, 1).unwrap_err().message().contains("whole number of minutes"));
        assert!(plan(&json!({"entries": {}}), 1).unwrap_err().message().contains("usable completed entry"));
    }

    #[test]
    fn entries_are_updated_and_deleted_by_id() {
        let args = ["edit", "119", "--minutes", "25", "--date", "2026-08-29", "--timezone-offset-minutes", "-60"];
        let calls = sent(&[&args[..], &["--note", "corrected"][..]].concat(), &[]);
        let body = json!({"entry_id": 119, "minutes": 25, "date": "2026-08-29", "timezone_offset_minutes": -60, "note": "corrected"});
        assert_eq!(calls, [posted("/mcp/time/update", body)]);
        assert_eq!(sent(&["delete", "119"], &[]), [posted("/mcp/time/delete", json!({"entry_id": 119}))]);
    }

    #[test]
    fn bad_input_is_refused_before_http() {
        let cases: [&[&str]; 8] = [
            &["log", "RINT-1", "0"],
            &["log", "RINT-1", "x"],
            &["log", "RINT-1", "-5", "--note", "x"],
            &["log", "RINT-1", "5", "--timezone-offset-minutes", "x"],
            &["log", "RINT-1", "-9223372036854775808"],
            &["update", "119"],
            &["update", "0", "--note", "x"],
            &["delete", "x"],
        ];
        for args in cases {
            let (result, calls) = run(args, &[]);
            assert_eq!((result.unwrap_err().exit_code(), calls.len()), (2, 0), "{args:?}");
        }
        assert!(fake::rejected(&["time", "log", "RINT-1"]) && fake::rejected(&["time", "start"]));
    }
}
