use std::cmp::Ordering;

use clap::{Args, Subcommand};
use ht_core::{Api, CliError, Query};
use serde_json::{Map, Value, json};

use super::task::{insert_text, positive_id};
use super::{integer, usage};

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
    #[arg(long, value_name = "date", help = "Filter from date")]
    from: Option<String>,
    #[arg(long, value_name = "date", help = "Filter to date")]
    to: Option<String>,
    #[arg(long, help = "Only include running timers")]
    running: bool,
}

#[derive(Default)]
struct EntryChange<'a> {
    entry: i64,
    minutes: Option<i64>,
    date: Option<&'a str>,
    offset: Option<i64>,
    note: Option<&'a str>,
}

#[derive(Debug, PartialEq, Eq)]
enum Correction {
    Update { entry: i64, minutes: i64 },
    Delete(i64),
}

pub fn run(api: &dyn Api, command: &TimeCommand) -> Result<Value, CliError> {
    match command {
        TimeCommand::Start(args) => timer(api, "start", args),
        TimeCommand::Stop(args) => timer(api, "stop", args),
        TimeCommand::Pause(args) => timer(api, "pause", args),
        TimeCommand::Resume(args) => timer(api, "resume", args),
        TimeCommand::Status(args) => timer(api, "status", args),
        TimeCommand::Log(args) => log(api, args),
        TimeCommand::Update(args) => update(api, args),
        TimeCommand::Delete(args) => delete_entry(api, positive_id(&args.entry, "entry-id")?),
        TimeCommand::Running => api.get("/mcp/time/running"),
        TimeCommand::Report(args) => {
            let mut path = Query::new("/mcp/time/report");
            path.add_opt("board", args.board.as_deref())
                .add_opt("task", args.task.as_deref())
                .add_opt("user", args.user.as_deref())
                .add_opt("from", args.from.as_deref())
                .add_opt("to", args.to.as_deref());
            if args.running {
                path.add("running", "1");
            }
            api.get(path.as_str())
        }
    }
}

fn timer(api: &dyn Api, action: &str, args: &TaskArg) -> Result<Value, CliError> {
    api.post(&format!("/mcp/time/{action}"), Some(&json!({"task": args.task})))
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
    let mut body = Map::new();
    body.insert("task".into(), args.task.clone().into());
    body.insert("minutes".into(), minutes.into());
    insert_text(&mut body, "date", args.fields.date.as_deref());
    if let Some(offset) = offset {
        body.insert("timezone_offset_minutes".into(), offset.into());
    }
    insert_text(&mut body, "note", args.fields.note.as_deref());
    api.post("/mcp/time/log", Some(&body.into()))
}

fn update(api: &dyn Api, args: &EntryUpdate) -> Result<Value, CliError> {
    let entry = positive_id(&args.target.entry, "entry-id")?;
    let minutes = args.minutes.as_deref().map(|value| positive_id(value, "minutes")).transpose()?;
    let (date, note) = (args.fields.date.as_deref(), args.fields.note.as_deref());
    if minutes.is_none() && date.is_none() && note.is_none() {
        return Err(usage("provide at least one field to change: --minutes, --date or --note"));
    }
    let offset = args.fields.offset()?;
    update_entry(api, &EntryChange { entry, minutes, date, offset, note })
}

fn correct_latest(api: &dyn Api, task: &str, minutes: i64) -> Result<Value, CliError> {
    let decrement = minutes.checked_neg().ok_or_else(|| usage("minutes correction is too large"))?;
    let mut path = Query::new("/mcp/time/report");
    path.add("task", task).add("user", "me");
    match plan(&api.get(path.as_str())?, decrement)? {
        Correction::Update { entry, minutes } => {
            update_entry(api, &EntryChange { entry, minutes: Some(minutes), ..EntryChange::default() })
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

fn update_entry(api: &dyn Api, change: &EntryChange) -> Result<Value, CliError> {
    let mut body = Map::new();
    body.insert("entry_id".into(), change.entry.into());
    if let Some(minutes) = change.minutes {
        body.insert("minutes".into(), minutes.into());
    }
    insert_text(&mut body, "date", change.date);
    if let Some(offset) = change.offset {
        body.insert("timezone_offset_minutes".into(), offset.into());
    }
    insert_text(&mut body, "note", change.note);
    api.post("/mcp/time/update", Some(&body.into()))
}

fn delete_entry(api: &dyn Api, entry: i64) -> Result<Value, CliError> {
    api.post("/mcp/time/delete", Some(&json!({"entry_id": entry})))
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
        let args = ["report", "--board", "15", "--task", "HTPR-1", "--user", "me", "--from", "a", "--to", "b"];
        let calls = sent(&[&args[..], &["--running"][..]].concat(), &[]);
        assert_eq!(calls[0].1, "/mcp/time/report?board=15&task=HTPR-1&user=me&from=a&to=b&running=1");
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
        assert!(plan(&running, 1).unwrap_err().render(false).unwrap_or_default().contains("no completed time entry"));
        let ragged = json!({"entries": [{"id": 119, "seconds": 90, "endedAt": "t"}]});
        assert!(plan(&ragged, 1).unwrap_err().render(false).unwrap_or_default().contains("whole number of minutes"));
        assert!(plan(&json!({"entries": {}}), 1).unwrap_err().render(false).unwrap_or_default().contains("usable completed entry"));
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
