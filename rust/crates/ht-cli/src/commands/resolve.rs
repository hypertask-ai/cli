use std::fmt::Write;

use ht_core::http::decode;
use ht_core::ids::BoardId;
use ht_core::{Api, CliError, Method, Query};
use serde_json::{Map, Value};

use super::{positive, usage};

const BARE_NUMBER: &str = concat!(
    "A bare number is an internal id on any board; pass the ticket number, ",
    "or --project with the board, when the board matters"
);
const TICKET_NUMBER: &str = concat!(
    "A bare number is a task id on any board; pass the ticket key, ",
    "or --project with the board, when it is a ticket number"
);

/// An integer field, also accepted as a numeric string.
pub fn integer_field(row: &Value, name: &str) -> Option<i64> {
    match &row[name] {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

pub fn is_numeric(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn invalid_response(what: &str) -> CliError {
    CliError::Server(format!("the server reply has no {what}"))
}

pub fn access_denied(status: u16, body: &str) -> bool {
    let reply: Value = serde_json::from_str(body).unwrap_or_default();
    status == 403
        || ["error", "message"].iter().filter_map(|field| reply[field].as_str()).any(|message| {
            let message = message.trim();
            message.eq_ignore_ascii_case("forbidden")
                || message.eq_ignore_ascii_case("project not found or access denied")
        })
}

/// A section id as given, or the id of the column whose title matches case-insensitively.
pub fn section_id(api: &dyn Api, board: &BoardId, value: &str) -> Result<u64, CliError> {
    if is_numeric(value) {
        return value.parse().map_err(|_| usage(format!("invalid section id: {value}")));
    }
    let (status, body) = api.request(Method::Get, &format!("/mcp/projects/{}/sections", board.get()), None)?;
    if access_denied(status, &body) {
        return Err(CliError::NotFound(format!("this token is not a member of project {}", board.get())));
    }
    let reply = decode(status, &body)?;
    let sections = reply["sections"].as_array().ok_or_else(|| invalid_response("sections"))?;
    let columns = sections.iter().filter_map(|row| Some((row["section_title"].as_str()?, row)));
    if let Some((_, row)) = columns.clone().find(|(title, _)| title.eq_ignore_ascii_case(value)) {
        let id = integer_field(row, "id").and_then(|id| u64::try_from(id).ok());
        return id.ok_or_else(|| invalid_response("section id"));
    }
    let titles: Vec<&str> = columns.clone().map(|(title, _)| title).collect();
    let roles: Vec<(&str, &str)> = columns.map(|(title, row)| (title, column_role(title, &row["isDone"]))).collect();
    let titles = titles.join(", ");
    let error = CliError::NotFound(format!("section not found: {value}; sections on this board: {titles}"));
    Err(error.with_stderr(section_choices(value, &roles)))
}

fn section_choices(value: &str, roles: &[(&str, &str)]) -> String {
    let suffix = |role: &str| if role.is_empty() { String::new() } else { format!(" ({role})") };
    let choices: Vec<String> = roles.iter().map(|&(title, role)| format!("{title}{}", suffix(role))).collect();
    let mut text = format!("section not found: {value}\nsections on this board: {}\n", choices.join(", "));
    let reviews = roles.iter().filter(|(_, role)| role.ends_with("-review"));
    let reviews: Vec<&str> = reviews.map(|&(title, _)| title).collect();
    if value.eq_ignore_ascii_case("QA") && !reviews.is_empty() {
        let _ = writeln!(text, "this board has no QA column; for merged-work review use: {}", reviews.join(", "));
    }
    text.push_str(
        "Next: pick a column from the list above; boards without QA use their review column (for example AI Review).",
    );
    text
}

fn column_role(title: &str, is_done: &Value) -> &'static str {
    const ROLES: [(&str, &[&str]); 7] = [
        ("intake", &["triage", "inbox", "intake"]),
        ("backlog", &["backlog"]),
        ("ready", &["ready"]),
        ("in-progress", &["in progress", "doing", "wip"]),
        ("ai-review", &["ai review"]),
        ("human-review", &["valentin review", "review", "qa"]),
        ("done", &["done", "complete", "shipped"]),
    ];
    if *is_done == true {
        return "done";
    }
    let title = title.to_ascii_lowercase();
    let spoken: Vec<&str> = title.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).collect();
    let spoken = format!(" {} ", spoken.join(" "));
    let named = ROLES.iter().find(|(_, keywords)| keywords.iter().any(|word| spoken.contains(&format!(" {word} "))));
    let role = named.map_or("", |&(role, _)| role);
    if role == "done" && *is_done == false { "" } else { role }
}

pub fn identifier<'a>(positional: Option<&'a str>, flag: Option<&'a str>) -> Result<&'a str, CliError> {
    positional
        .or(flag)
        .ok_or_else(|| usage("required argument: ticket-or-task-id (or --task / --ticket <id-or-ticket>)"))
}

/// How a task was named: a ticket link, `id:<n>`, bare digits or a ticket key.
#[derive(Debug, PartialEq, Eq)]
pub enum TaskRef {
    Link { project: String, number: String },
    Internal(String),
    Bare(String),
    Ticket(String),
}

impl TaskRef {
    pub fn parse(text: &str) -> Result<Self, CliError> {
        if let Some((project, number)) = ticket_link(text) {
            return Ok(Self::Link { project: project.to_owned(), number: number.to_owned() });
        }
        if let Some(digits) = text.strip_prefix("id:").filter(|digits| is_numeric(digits)) {
            return Ok(Self::Internal(digits.to_owned()));
        }
        if is_numeric(text) {
            return Ok(Self::Bare(text.to_owned()));
        }
        normalized_ticket(text).map(Self::Ticket).ok_or_else(|| usage(format!("invalid ticket: {text}")))
    }

    /// The `/mcp/tasks` query that reads this task. A bare number with `--project` is the board index.
    pub fn add_query(&self, path: &mut Query, project: Option<&str>) -> Result<(), CliError> {
        match self {
            Self::Link { project: linked, number } => {
                if project.is_some_and(|project| project != linked) {
                    return Err(usage("--project and the ticket link name different boards"));
                }
                positive(number, "ticket")?;
                positive(linked, "project")?;
                path.add("unique_index", number).add("project_id", linked);
            }
            Self::Internal(id) => {
                positive(id, "task-id")?;
                path.add("task_id", id);
            }
            Self::Bare(number) => {
                positive(number, "task-id")?;
                match project {
                    Some(project) => {
                        positive(project, "project")?;
                        path.add("unique_index", number).add("project_id", project);
                    }
                    None => {
                        path.add("task_id", number);
                    }
                }
            }
            Self::Ticket(ticket) => {
                path.add("ticket_number", ticket);
                if let Some(project) = project {
                    positive(project, "project")?;
                    path.add("project_id", project);
                }
            }
        }
        Ok(())
    }

    pub fn add_body(&self, body: &mut Map<String, Value>, project: Option<&str>) -> Result<(), CliError> {
        match self {
            Self::Link { project: linked, number } => {
                if project.is_some_and(|project| project != linked) {
                    return Err(usage("--project and the ticket link name different boards"));
                }
                body.insert("unique_index".into(), positive(number, "ticket")?.into());
                body.insert("project_id".into(), positive(linked, "project")?.into());
            }
            Self::Internal(id) => {
                body.insert("task_id".into(), positive(id, "task-id")?.into());
            }
            Self::Bare(number) => match project {
                Some(project) => {
                    body.insert("unique_index".into(), positive(number, "ticket")?.into());
                    body.insert("project_id".into(), positive(project, "project")?.into());
                }
                None => {
                    body.insert("task_id".into(), positive(number, "task-id")?.into());
                }
            },
            Self::Ticket(ticket) => {
                body.insert("ticket_number".into(), ticket.clone().into());
                if let Some(project) = project {
                    body.insert("project_id".into(), positive(project, "project")?.into());
                }
            }
        }
        Ok(())
    }
}

/// `https://app.hypertask.ai/detail/project-15/8341` gives the board `15` and the ticket number `8341`.
fn ticket_link(text: &str) -> Option<(&str, &str)> {
    let (_, rest) = text.split_once("/detail/")?;
    let rest = rest.split(['?', '#']).next()?;
    let (board, tail) = rest.split_once('/')?;
    let number = tail.split('/').next()?;
    let (prefix, project) = board.split_once('-')?;
    let valid = is_numeric(number)
        && is_numeric(project)
        && !prefix.is_empty()
        && prefix.bytes().all(|byte| byte.is_ascii_alphabetic());
    valid.then_some((project, number))
}

/// `htpr-12` becomes `HTPR-12`: a letter, letters, digits or `_`, one dash, then digits.
pub fn normalized_ticket(text: &str) -> Option<String> {
    let text = text.trim();
    let (prefix, number) = text.split_once('-')?;
    let prefix_ok = prefix.starts_with(|c: char| c.is_ascii_alphabetic())
        && prefix.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    (prefix_ok && is_numeric(number)).then(|| text.to_ascii_uppercase())
}

/// The task a reference resolved to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub id: i64,
    pub project_id: i64,
    ticket_number: Option<String>,
    board: Option<String>,
}

/// Resolves a reference to one task. A bare number without `--project` is an internal id on any board,
/// and stderr names the ticket it landed on. With a board, the board index and the id must agree.
pub fn task(api: &dyn Api, reference: &TaskRef, project: Option<&str>) -> Result<Task, CliError> {
    let not_found = || CliError::NotFound("the requested task was not found".into());
    match reference {
        TaskRef::Link { project: linked, number } => {
            if project.is_some_and(|project| project != linked) {
                return Err(usage("--project and the ticket link name different boards"));
            }
            on_board(api, number, linked)
        }
        TaskRef::Internal(id) => fetch(api, "task_id", id, None)?.ok_or_else(not_found),
        TaskRef::Bare(number) => {
            positive(number, "task-id")?;
            if let Some(project) = project {
                return on_board(api, number, project);
            }
            let found = fetch(api, "task_id", number, None)?.ok_or_else(|| CliError::NotFound(miss_note(number)))?;
            eprintln!("{}", note(number, found.id, found.ticket_number.as_deref(), found.board.as_deref()));
            Ok(found)
        }
        TaskRef::Ticket(ticket) => fetch(api, "ticket_number", ticket, project)?.ok_or_else(not_found),
    }
}

fn note(number: &str, id: i64, ticket: Option<&str>, board: Option<&str>) -> String {
    format!(
        "{number} is task id {id}: {} on {}. {BARE_NUMBER}",
        ticket.unwrap_or("an untitled task"),
        board.unwrap_or("a board the token can see"),
    )
}

pub fn miss_note(number: &str) -> String {
    format!("no task has id {number}. {TICKET_NUMBER}")
}

pub fn read_note(number: &str, reply: &Value) -> Option<String> {
    match reply["tasks"].as_array() {
        Some(tasks) if tasks.is_empty() => Some(miss_note(number)),
        Some(tasks) => {
            let row = &tasks[0];
            Some(note(number, integer_field(row, "id")?, row["ticketNumber"].as_str(), row["boardTitle"].as_str()))
        }
        None => reply["error"].as_str().filter(|error| error.contains("not found")).map(|_| miss_note(number)),
    }
}

pub fn refuse_bare_write(api: &dyn Api, reference: &TaskRef, project: Option<&str>) -> Result<(), CliError> {
    let TaskRef::Bare(number) = reference else { return Ok(()) };
    if project.is_some() {
        return Ok(());
    }
    let Ok(Some(found)) = fetch(api, "task_id", number, None) else { return Ok(()) };
    let id = found.id;
    let ticket = found.ticket_number.as_deref().unwrap_or("an unnamed task");
    let board = found.board.as_deref().unwrap_or("another board");
    let advice = format!("Pass the ticket number to write to the ticket, or id:{id} to write to that task");
    Err(usage(format!("nothing was written: {number} is task id {id}: {ticket} on {board}. {advice}")))
}

/// A bare number on a named board: the board index and the internal id must not name two different tasks.
fn on_board(api: &dyn Api, number: &str, project: &str) -> Result<Task, CliError> {
    let project_id = i64::try_from(positive(project, "project")?).map_err(|_| usage("project id is too large"))?;
    let by_index = fetch(api, "unique_index", number, Some(project))?;
    let by_id = fetch(api, "task_id", number, None)?;
    let by_id_here = by_id.clone().filter(|found| found.project_id == project_id);
    match (by_index, by_id_here) {
        (Some(index), Some(listed)) if index.id != listed.id => {
            let ids = format!("unique_index task id {} and list id {}", index.id, listed.id);
            Err(usage(format!(
                "{number} with --project {project} matches {ids}; use PREFIX-{number} or id:{}",
                listed.id
            )))
        }
        (Some(found), _) | (None, Some(found)) => Ok(found),
        (None, None) => Err(match by_id {
            Some(found) => usage(format!(
                "{number} is task id {} on project {}, not project {project}",
                found.id, found.project_id
            )),
            None => CliError::NotFound("the requested task was not found".into()),
        }),
    }
}

/// Reads one task. A 404, an empty list or a "not found" reply is `None`; any other failure is an error.
fn fetch(api: &dyn Api, key: &str, value: &str, project: Option<&str>) -> Result<Option<Task>, CliError> {
    let mut path = Query::new("/mcp/tasks");
    path.add(key, value).add_opt("project_id", project);
    let (status, body) = api.request(Method::Get, path.as_str(), None)?;
    if status == 404 {
        return Ok(None);
    }
    let envelope: Value = serde_json::from_str(&body).unwrap_or_default();
    if envelope["success"] == false && envelope["error"].as_str().is_some_and(|error| error.contains("not found")) {
        return Ok(None);
    }
    let reply = decode(status, &body)?;
    let Some(row) = reply["tasks"].as_array().and_then(|tasks| tasks.first()) else { return Ok(None) };
    let id = integer_field(row, "id").ok_or_else(|| invalid_response("task id"))?;
    let project_id = integer_field(row, "projectId")
        .or_else(|| integer_field(row, "project_id"))
        .ok_or_else(|| invalid_response("task project id"))?;
    let text = |name: &str| row[name].as_str().map(str::to_owned);
    Ok(Some(Task { id, project_id, ticket_number: text("ticketNumber"), board: text("boardTitle") }))
}

#[cfg(test)]
mod tests {
    use ht_core::Query;
    use ht_core::ids::BoardId;

    use super::{TaskRef, section_id, task};
    use crate::commands::fake::FakeApi;

    #[test]
    fn task_references_parse_like_the_zig_cli() {
        let link = TaskRef::parse("https://app.hypertask.ai/detail/project-15/8341?tab=1").unwrap();
        assert_eq!(link, TaskRef::Link { project: "15".into(), number: "8341".into() });
        assert_eq!(TaskRef::parse("id:37799").unwrap(), TaskRef::Internal("37799".into()));
        assert_eq!(TaskRef::parse("5834").unwrap(), TaskRef::Bare("5834".into()));
        assert_eq!(TaskRef::parse(" htpr_x-12 ").unwrap(), TaskRef::Ticket("HTPR_X-12".into()));
        assert!(["HTPR", "-1", "1X-2", "A-1-2", "A-"].iter().all(|bad| TaskRef::parse(bad).is_err()));
    }

    #[test]
    fn task_queries_follow_the_project_flag() {
        let query = |text: &str, project: Option<&str>| {
            let mut path = Query::new("/mcp/tasks");
            TaskRef::parse(text).unwrap().add_query(&mut path, project).map(|()| path.as_str().to_owned())
        };
        assert_eq!(query("5834", Some("15")).unwrap(), "/mcp/tasks?unique_index=5834&project_id=15");
        assert_eq!(query("5834", None).unwrap(), "/mcp/tasks?task_id=5834");
        assert_eq!(query("VRFY-7", Some("4242")).unwrap(), "/mcp/tasks?ticket_number=VRFY-7&project_id=4242");
        let link = "https://app.hypertask.ai/detail/project-15/8341";
        assert_eq!(query(link, Some("15")).unwrap(), "/mcp/tasks?unique_index=8341&project_id=15");
        assert!(query(link, Some("4060")).is_err());
    }

    #[test]
    fn section_names_resolve_case_insensitively() {
        let board = BoardId::parse("15").unwrap();
        let sections = r#"{"sections":[{"id":3,"section_title":"Doing"},{"id":"9","section_title":"Done"}]}"#;
        let api = FakeApi::new(&[(200, sections), (200, sections), (403, "{}")]);
        assert_eq!(section_id(&api, &board, "done").unwrap(), 9);
        let missing = section_id(&api, &board, "QA").unwrap_err();
        assert!(missing.render(false).contains("sections on this board: Doing, Done"), "{missing:?}");
        let want = concat!(
            "section not found: QA\nsections on this board: Doing (in-progress), Done (done)\n",
            "Next: pick a column from the list above; ",
            "boards without QA use their review column (for example AI Review)."
        );
        assert_eq!((missing.report().as_str(), missing.stdout(), missing.process_code()), (want, None, 4));
        assert_eq!(section_id(&api, &board, "Doing").unwrap_err().exit_code(), 4);
        assert_eq!(section_id(&api, &board, "12").unwrap(), 12);
        assert_eq!(api.lines(), ["GET /mcp/projects/15/sections"; 3]);
    }

    #[test]
    fn a_board_index_and_an_internal_id_must_agree() {
        let row = |id: u32, project: u32| format!(r#"{{"tasks":[{{"id":{id},"projectId":{project}}}]}}"#);
        let (same, other) = (row(70, 15), row(71, 15));
        let api = FakeApi::new(&[(200, same.as_str()), (200, other.as_str()), (200, same.as_str()), (404, "{}")]);
        let bare = TaskRef::Bare("12".into());
        assert_eq!(task(&api, &bare, Some("15")).unwrap_err().exit_code(), 2);
        assert_eq!(task(&api, &bare, Some("15")).unwrap().id, 70);
        assert_eq!(
            api.lines(),
            [
                "GET /mcp/tasks?unique_index=12&project_id=15",
                "GET /mcp/tasks?task_id=12",
                "GET /mcp/tasks?unique_index=12&project_id=15",
                "GET /mcp/tasks?task_id=12"
            ]
        );
    }
}
