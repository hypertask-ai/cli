use std::fmt::Write as _;

use clap::Args;
use ht_api::Reply;
use ht_api::generated::ListTasksQuery;
use ht_api::tasks::{TaskListResponse, TaskRecord, TaskRow, TaskSummary};
use ht_core::ids::TaskId;
use ht_core::query::encode;
use ht_core::{Api, CliError, Query};
use serde_json::Value;

use super::write::{label_ids, priority};
use super::{add_link, invalid};
use crate::commands::resolve::board_number;
use crate::commands::{ListArgs, missing, option_list};

#[derive(Args, Debug)]
pub struct TaskListArgs {
    #[arg(long, value_name = "id", help = "Project ID")]
    project: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "query", help = "Search tasks by keyword instead of listing")]
    search: Option<String>,
    #[arg(long, value_name = "id|name", help = "Section column ID or name (name requires --project)")]
    section: Option<String>,
    #[arg(long, value_name = "value", help = "Assignee (me, unassigned, or user ID)")]
    assigned_to: Vec<String>,
    #[arg(long, value_name = "value", help = "Assignee (me, unassigned, or user ID). Same as --assigned-to")]
    assignee: Vec<String>,
    #[arg(long, value_name = "id", help = "Creator user ID (numeric; server-side filter)")]
    created_by: Option<String>,
    #[arg(long, value_name = "list", help = "Comma-separated priorities: urgent,high,medium,low")]
    priority: Vec<String>,
    #[arg(long, value_name = "list", help = "Comma-separated label names or IDs (names need --project)")]
    labels: Vec<String>,
    #[arg(long, value_name = "list", help = "Comma-separated label names or IDs (names need --project)")]
    label: Vec<String>,
    #[arg(long, value_name = "field", help = "Sort tasks by: createdAt, updatedAt, dueDate, priority, title")]
    sort_by: Option<String>,
    #[arg(long, value_name = "asc|desc", help = "Set the sort order of results by asc or desc")]
    sort_order: Option<String>,
    #[arg(long, value_name = "n", help = "Pagination offset")]
    offset: Option<String>,
    #[arg(long, value_name = "field", help = "Filter tasks by status (Normal, Archive, Deleted)")]
    status: Option<String>,
    #[arg(long, help = "Only tasks that have a due date set")]
    has_due_date: bool,
    #[command(flatten)]
    list: ListArgs,
}

#[derive(Args, Debug)]
pub struct SearchArgs {
    #[arg(value_name = "query", allow_hyphen_values = true)]
    text: Option<String>,
    #[arg(long, value_name = "id", help = "Project ID")]
    project: Option<String>,
    #[command(flatten)]
    list: ListArgs,
}

pub fn list(api: &dyn Api, args: &TaskListArgs) -> Result<Value, CliError> {
    if let Some(text) = &args.search {
        return search_text(api, text, args.project.as_deref(), &args.list);
    }
    if args.section.is_some() && args.project.is_none() {
        return Err(missing("--project <id> with --section"));
    }
    let mut priorities = option_list(&args.priority);
    for value in &mut priorities {
        if !matches!(value.as_str(), "0" | "1" | "2" | "3" | "4") {
            *value = priority(value)?.to_string();
        }
    }
    let labels = option_list(&args.labels);
    let labels = if labels.is_empty() { option_list(&args.label) } else { labels };
    let project = args.project.as_deref().map(board_number).transpose()?;
    let labels = label_ids(api, &labels, project.as_ref(), false)?;
    let list = &args.list;
    let all_updated =
        list.limit.is_none() && list.cursor.is_none() && args.offset.is_none() && list.has_filter("updated_since");
    let query = ListTasksQuery {
        project_id: project,
        created_by: args.created_by.clone(),
        sort_by: args.sort_by.clone(),
        sort_order: args.sort_order.clone(),
        status: args.status.clone(),
        assigned_to: [option_list(&args.assigned_to), option_list(&args.assignee)].concat(),
        section: args.section.clone(),
        priority: priorities,
        labels,
        has_due_date: args.has_due_date.then_some(true),
        limit: list.limit.is_none().then_some(if all_updated { 100 } else { 10 }),
        offset: Some(args.offset.clone().unwrap_or_else(|| "0".to_owned())),
        ..ListTasksQuery::default()
    };
    let mut path = query.path();
    list.apply(&mut path)?;
    if !all_updated {
        let page = api.get(path.as_str())?;
        if list.is_projected() {
            return Ok(Reply::tasks::<TaskRow>(page, true)?.raw);
        }
        return Ok(Reply::<TaskListResponse<TaskRow<u64>>>::parse(page)?.raw);
    }
    let statuses: &[&str] = if args.status.is_none() && !list.has_filter("status") { &["", "Archive"] } else { &[""] };
    let is_sorted = list.sort.is_some() || args.sort_by.is_some();
    all_pages(api, path.as_str(), statuses, list.is_projected(), is_sorted)
}

fn all_pages(
    api: &dyn Api,
    base: &str,
    statuses: &[&str],
    projected: bool,
    is_sorted: bool,
) -> Result<Value, CliError> {
    let mut first: Option<Value> = None;
    let (mut tasks, mut total) = (Vec::new(), 0);
    for status in statuses {
        let mut cursor: Option<String> = None;
        loop {
            let mut path = base.to_owned();
            if !status.is_empty() {
                let _ = write!(path, "&status={status}");
            }
            if let Some(cursor) = &cursor {
                let _ = write!(path, "&cursor={}", encode(cursor));
            }
            let mut page = Reply::tasks::<TaskRow>(api.get(&path)?, projected)?;
            let rows: Vec<Value> = page.rows_mut().iter_mut().map(Value::take).collect();
            tasks.extend(page.data.tasks.into_iter().zip(rows));
            if cursor.is_none() {
                total += page.data.total.ok_or_else(|| invalid("the task page has no integer total"))?;
            }
            let next = page.data.next_cursor;
            if next.as_ref().is_some_and(|next| next.is_empty() || cursor.as_ref() == Some(next)) {
                return Err(invalid("the task page has a bad nextCursor"));
            }
            if first.is_none() {
                first = Some(page.raw);
            }
            if next.is_none() {
                break;
            }
            cursor = next;
        }
    }
    if !is_sorted {
        tasks.sort_by(|(left, _), (right, _)| {
            let id = |task: &TaskSummary| task.id.as_ref().map(|id| id.get().get());
            right.updated_at.cmp(&left.updated_at).then(id(left).cmp(&id(right)))
        });
    }
    let mut combined = first.ok_or_else(|| invalid("no task page"))?;
    let count = tasks.len();
    combined["tasks"] = tasks.into_iter().map(|(_, row)| row).collect();
    combined["total"] = total.into();
    combined["limit"] = count.into();
    combined["offset"] = 0.into();
    combined["nextCursor"] = Value::Null;
    Ok(combined)
}

pub fn search(api: &dyn Api, args: &SearchArgs) -> Result<Value, CliError> {
    let text = args.text.as_deref().or(args.list.query.as_deref()).ok_or_else(|| missing("<query>"))?;
    search_text(api, text, args.project.as_deref(), &args.list)
}

fn search_text(api: &dyn Api, text: &str, project: Option<&str>, list: &ListArgs) -> Result<Value, CliError> {
    let mut path = Query::new("/mcp/tasks/search");
    path.add("q", text);
    if list.limit.is_none() {
        path.add("limit", "10");
    }
    path.add_opt("project_id", project);
    list.apply_without_query(&mut path)?;
    let projected = list.is_projected();
    let mut reply = Reply::tasks::<TaskRecord>(api.get(path.as_str())?, projected)?;
    if projected {
        return Ok(reply.raw);
    }
    for index in 0..reply.data.tasks.len() {
        let found = &reply.data.tasks[index];
        let missing = found.description.as_deref().is_none_or(str::is_empty).then(|| found.id.clone()).flatten();
        let restored = missing.map(|id| description(api, &id)).transpose()?;
        let row = &mut reply.rows_mut()[index];
        if let Some(text) = restored {
            row["description"] = text.into();
        }
        add_link(row)?;
    }
    Ok(reply.raw)
}

fn description(api: &dyn Api, id: &TaskId) -> Result<String, CliError> {
    let detail = Reply::<TaskListResponse<TaskSummary>>::get(api, &format!("/mcp/tasks?task_id={id}"))?;
    let text = detail.data.tasks.into_iter().next().and_then(|task| task.description);
    text.ok_or_else(|| invalid("the task read has no description"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::{get, last, refused, run, sent};

    const PAGE: &str = r#"{"success":true,"tasks":[],"total":0,"limit":100,"offset":0,"nextCursor":null}"#;

    #[test]
    fn list_builds_the_zig_query() {
        let cases: [(&[&str], &str); 5] = [
            (&["list", "--project", "15"], "/mcp/tasks?project_id=15&limit=10&offset=0"),
            (
                &[
                    "list",
                    "--project",
                    "15",
                    "--filter",
                    "section=AI Review",
                    "--filter",
                    "has_pr=red",
                    "--fields",
                    "title,url",
                    "--limit",
                    "20",
                ],
                concat!(
                    "/mcp/tasks?project_id=15&offset=0&fields=title%2Curl&limit=20",
                    "&filter.section=AI%20Review&filter.has_pr=red"
                ),
            ),
            (
                &["list", "--project", "15", "--priority", "high", "--limit", "1"],
                "/mcp/tasks?project_id=15&priority=2&offset=0&limit=1",
            ),
            (
                &["list", "--project", "15", "--assignee", "6"],
                "/mcp/tasks?project_id=15&assigned_to=6&limit=10&offset=0",
            ),
            (
                &["list", "--project", "15", "--assignee", "me,unassigned", "--has-due-date"],
                "/mcp/tasks?project_id=15&assigned_to=me&assigned_to=unassigned&has_due_date=true&limit=10&offset=0",
            ),
        ];
        for (args, path) in cases {
            assert_eq!(sent(args, &[(200, PAGE)]), [get(path)], "{args:?}");
        }
        let labels = r#"{"labels":[{"id":"bug-id","name":"Bug"}]}"#;
        let calls =
            sent(&["list", "--project", "15", "--labels", "bug", "--section", "Doing"], &[(200, labels), (200, PAGE)]);
        assert_eq!(
            calls,
            [
                get("/mcp/projects/15/labels"),
                get("/mcp/tasks?project_id=15&section=Doing&labels=bug-id&limit=10&offset=0")
            ]
        );
        assert_eq!(refused(&["list", "--section", "Doing"], &[]), (2, 0));
        for unusable in ["", " \r\n\t", r#"{"success":true,"tasks":["#] {
            let (result, _) = run(&["list", "--project", "15"], &[(200, unusable)]);
            let error = result.unwrap_err();
            assert_eq!((error.exit_code(), error.stdout()), (7, None), "{unusable:?}");
            assert!(error.report().contains("response the CLI could not use"), "{error:?}");
        }
        for renamed in ["{}", r#"{"items":[]}"#, r#"{"tasks":[{"taskId":1}]}"#] {
            assert_eq!(refused(&["list", "--project", "15"], &[(200, renamed)]), (7, 1), "{renamed}");
        }
        assert_eq!(refused(&["list", "--project", "15", "--priority", "impossible"], &[]), (2, 0));
    }

    #[test]
    fn updated_since_reads_every_page_of_normal_then_archive() {
        let replies = [
            (200, r#"{"tasks":[{"id":4,"updatedAt":"2026-01-01"}],"total":2,"nextCursor":"normal-cursor"}"#),
            (200, r#"{"success":true,"tasks":[{"id":3,"updatedAt":"2026-03-01"}],"total":2,"nextCursor":null}"#),
            (200, r#"{"tasks":[{"id":2,"updatedAt":"2026-02-01"}],"total":2,"nextCursor":"archive-cursor"}"#),
            (200, r#"{"success":true,"tasks":[{"id":1,"updatedAt":"2026-02-01"}],"total":2,"nextCursor":null}"#),
        ];
        let (result, calls) =
            run(&["list", "--project", "15", "--filter", "updated_since=2026-09-18T20:17:00Z"], &replies);
        let base = "/mcp/tasks?project_id=15&limit=100&offset=0&filter.updated_since=2026-09-18T20%3A17%3A00Z";
        let paths: Vec<String> = calls.into_iter().map(|(_, path, _)| path).collect();
        let suffixes = ["", "&cursor=normal-cursor", "&status=Archive", "&status=Archive&cursor=archive-cursor"];
        assert_eq!(paths, suffixes.map(|suffix| format!("{base}{suffix}")));
        let combined = result.unwrap();
        let ids: Vec<i64> =
            combined["tasks"].as_array().unwrap().iter().map(|task| task["id"].as_i64().unwrap()).collect();
        assert_eq!(ids, [3, 1, 2, 4]);
        assert_eq!(
            (combined["total"].clone(), combined["limit"].clone(), combined["nextCursor"].clone()),
            (json!(4), json!(4), json!(null))
        );
        let archived =
            ["list", "--project", "15", "--filter", "updated_since=2026-09-18T20:17:00Z", "--filter", "status=Archive"];
        assert_eq!(sent(&archived, &[(200, PAGE)]).len(), 1);
        let looping = r#"{"tasks":[],"total":0,"nextCursor":"same"}"#;
        assert_eq!(refused(&archived, &[(200, looping), (200, looping)]), (7, 2));
    }

    #[test]
    fn search_reaches_the_search_route_from_every_entry_point() {
        let projected = r#"{"success":true,"tasks":[{"title":"Search"}],"total":1,"nextCursor":null}"#;
        let path = "/mcp/tasks/search?q=search&limit=10&fields=title";
        assert_eq!(last(&["search", "search", "--fields", "title"], &[(200, projected)]), get(path));
        assert_eq!(last(&["list", "--search", "search", "--fields", "title"], &[(200, projected)]), get(path));
        let paged =
            last(&["search", "query", "--fields", "title", "--cursor", "next", "--project", "15"], &[(200, projected)]);
        assert_eq!(paged, get("/mcp/tasks/search?q=query&limit=10&project_id=15&fields=title&cursor=next"));
        for bad in [
            "[]",
            "{}",
            r#"{"tasks":null}"#,
            r#"{"tasks":[null]}"#,
            r#"{"tasks":[{"id":"1"}]}"#,
            r#"{"tasks":[{"id":1,"projectId":15}]}"#,
        ] {
            assert_eq!(refused(&["search", "search"], &[(200, bad)]), (7, 1), "{bad}");
        }
    }

    #[test]
    fn search_restores_empty_descriptions_and_links() {
        let found = r#"{"tasks":[{"id":32507,"ticketNumber":"HTPR-5658","title":"T","projectId":15,"description":""}],"total":1}"#;
        let detail = r#"{"success":true,"tasks":[{"id":32507,"description":"Full description"}]}"#;
        for fields in ["", " , "] {
            let (result, calls) = run(&["search", "search", "--fields", fields], &[(200, found), (200, detail)]);
            assert_eq!(calls[1], get("/mcp/tasks?task_id=32507"));
            let task = &result.unwrap()["tasks"][0];
            assert_eq!(task["description"], "Full description");
            assert_eq!(task["link"]["url"], "https://app.hypertask.ai/detail/project-15/5658");
        }
    }
}
