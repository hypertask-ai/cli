use serde_json::{Map, Value};

use super::html::plain_text;
use super::table::{Column, Ink, Screen, fits, table};

const APP: &str = "https://app.hypertask.ai";
const NAMES: [&str; 6] = ["displayName", "name", "title", "Priority_Value", "email", "url"];
const HTML_FIELDS: [&str; 7] = ["description", "text", "commentText", "content", "body", "bodyHtml", "html"];
const PROSE_COLUMNS: [&str; 5] = ["title", "boardTitle", "section", "question", "recommendation"];
const ENVELOPE: [&str; 11] = [
    "success",
    "total",
    "limit",
    "offset",
    "nextCursor",
    "has_more",
    "hasMore",
    "metadata",
    "projectId",
    "boardId",
    "skill_context",
];

type Cell = fn(&Value) -> String;

struct List {
    key: &'static str,
    one: &'static str,
    required: &'static [&'static str],
    columns: &'static [(&'static str, Ink, bool, Cell)],
}

static LISTS: [List; 5] = [
    List {
        key: "tasks",
        one: "task",
        required: &["id", "ticketNumber", "title"],
        columns: &[
            ("TICKET", Ink::Dim, false, |row| line_of(&row["ticketNumber"])),
            ("TITLE", Ink::Bold, true, |row| line_of(&row["title"])),
            ("COLUMN", Ink::Accent, true, |row| line_of(&row["section"])),
            ("PRIORITY", Ink::Plain, false, |row| line_of(&row["priority"])),
            ("ASSIGNEE", Ink::Plain, true, |row| line_of(&row["assignees"])),
            ("UPDATED", Ink::Dim, false, |row| moment(&row["updatedAt"], 10)),
        ],
    },
    List {
        key: "projects",
        one: "board",
        required: &["id", "title"],
        columns: &[
            ("ID", Ink::Dim, false, |row| line_of(&row["id"])),
            ("BOARD", Ink::Bold, true, |row| line_of(&row["title"])),
            ("KEY", Ink::Plain, false, |row| line_of(&row["uniqueIdentifier"])),
            ("TASKS", Ink::Plain, false, |row| line_of(&row["taskCount"])),
            ("MEMBERS", Ink::Plain, false, |row| line_of(&row["memberCount"])),
        ],
    },
    List {
        key: "sections",
        one: "column",
        required: &["id"],
        columns: &[
            ("ID", Ink::Dim, false, |row| line_of(&row["id"])),
            ("COLUMN", Ink::Bold, true, section_title),
            ("TASKS", Ink::Plain, false, |row| line_of(&row["taskCount"])),
            ("NOTES", Ink::Dim, false, section_notes),
        ],
    },
    List {
        key: "labels",
        one: "label",
        required: &["id", "name"],
        columns: &[
            ("LABEL", Ink::Bold, true, |row| line_of(&row["name"])),
            ("COLOR", Ink::Plain, false, |row| line_of(&row["color"])),
            ("ID", Ink::Dim, false, |row| line_of(&row["id"])),
        ],
    },
    List {
        key: "comments",
        one: "comment",
        required: &["id", "text"],
        columns: &[
            ("COMMENT", Ink::Dim, false, |row| line_of(&row["id"])),
            ("AUTHOR", Ink::Bold, true, author),
            ("WHEN (UTC)", Ink::Dim, false, |row| moment(&row["createdAt"], 16)),
            ("KIND", Ink::Accent, false, |row| line_of(&row["kind"])),
        ],
    },
];

/// Readable text for one JSON reply. Text that is not JSON is kept, and lined up on a terminal when it has tabs.
#[must_use]
pub fn format(text: &str, screen: &Screen) -> String {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return if screen.is_terminal && text.contains('\t') { tabbed(text, screen) } else { text.to_owned() };
    };
    let view = value.as_object().and_then(|fields| release(fields).or_else(|| list(fields, screen)));
    view.unwrap_or_else(|| {
        let mut lines = Vec::new();
        write_value(&mut lines, &value, 0, screen);
        lines.join("\n")
    })
}

fn list(fields: &Map<String, Value>, screen: &Screen) -> Option<String> {
    let list = LISTS.iter().find(|list| fields.contains_key(list.key))?;
    let rows = fields[list.key].as_array()?;
    let is_known = |name: &String| name == list.key || ENVELOPE.contains(&name.as_str());
    let is_whole = |row: &Value| list.required.iter().all(|key| !row[*key].is_null());
    if !fields.keys().all(is_known) || !rows.iter().all(is_whole) || fields.get("success") == Some(&Value::Bool(false))
    {
        return None;
    }
    if rows.is_empty() {
        return Some(format!("No {}s.", list.one));
    }
    let printed = table(&columns(list, rows), screen);
    let mut lines = match (list.key, rows.as_slice()) {
        ("tasks", [task]) if !fields.contains_key("total") => return Some(ticket(task, screen)),
        ("comments", _) => comments(rows, printed),
        _ => printed,
    };
    lines.push(String::new());
    lines.push(screen.paint(Ink::Dim, &footer(fields, rows.len(), list.one)));
    Some(lines.join("\n"))
}

fn columns(list: &List, rows: &[Value]) -> Vec<Column> {
    let column = |(name, ink, shrinks, cell): &(&str, Ink, bool, Cell)| Column {
        name: (*name).to_owned(),
        ink: *ink,
        shrinks: *shrinks,
        cells: rows.iter().map(cell).collect(),
    };
    let has_text = |column: &Column| column.cells.iter().any(|cell| !cell.is_empty());
    list.columns.iter().map(column).filter(has_text).collect()
}

fn footer(fields: &Map<String, Value>, shown: usize, one: &str) -> String {
    let total = fields.get("total").and_then(Value::as_u64).filter(|total| u64::try_from(shown) != Ok(*total));
    let plural = if shown == 1 && total.is_none() { "" } else { "s" };
    let count = total.map_or_else(|| shown.to_string(), |total| format!("{shown} of {total}"));
    let cursor = fields.get("nextCursor").map(line_of).filter(|cursor| !cursor.is_empty());
    let more = cursor.map_or_else(String::new, |cursor| format!(", next cursor {cursor}"));
    format!("{count} {one}{plural}{more}")
}

fn comments(rows: &[Value], printed: Vec<String>) -> Vec<String> {
    let mut printed = printed.into_iter();
    let mut lines: Vec<String> = printed.next().into_iter().collect();
    for (row, heading) in rows.iter().zip(printed) {
        lines.push(heading);
        lines.extend(indented(&plain_text(row["text"].as_str().unwrap_or_default()), 2));
        let files = row["attachments"].as_array().map_or(0, Vec::len);
        if files > 0 {
            lines.push(format!("  (attachments: {files})"));
        }
    }
    lines
}

fn ticket(task: &Value, screen: &Screen) -> String {
    let first = |keys: [&str; 2]| keys.iter().map(|key| line_of(&task[*key])).find(|text| !text.is_empty());
    let link = line_of(&task["url"]);
    let pairs = [
        ("Board", line_of(&task["boardTitle"])),
        ("Column", line_of(&task["section"])),
        ("Status", Some(line_of(&task["status"])).filter(|status| status != "Normal").unwrap_or_default()),
        ("Priority", line_of(&task["priority"])),
        ("Assignees", line_of(&task["assignees"])),
        ("Labels", line_of(&task["labels"])),
        ("Due", first(["dueDate", "due_date"]).unwrap_or_default()),
        ("Subtasks", line_of(&task["sub_tasks"])),
        ("PRs", line_of(&task["pullRequests"])),
        ("Comments", first(["totalComments", "commentCount"]).unwrap_or_default()),
        ("Created", [moment(&task["createdAt"], 10), line_of(&task["createdBy"])].join(" ").trim().to_owned()),
        ("Updated", moment(&task["updatedAt"], 10)),
        ("Link", if link.starts_with('/') { format!("{APP}{link}") } else { link }),
    ];
    let title = screen.paint(Ink::Bold, &line_of(&task["title"]));
    let mut lines = vec![format!("{}  {title}", screen.paint(Ink::Dim, &line_of(&task["ticketNumber"])))];
    for (name, text) in pairs.iter().filter(|(_, text)| !text.is_empty()) {
        let style = if *name == "Column" { Ink::Accent } else { Ink::Plain };
        lines.push(format!("{}{}", screen.paint(Ink::Dim, &format!("{name:<11}")), screen.paint(style, text)));
    }
    let body = plain_text(task["description"].as_str().unwrap_or_default());
    if !body.is_empty() {
        lines.push(String::new());
        lines.push(body);
    }
    lines.join("\n")
}

fn release(fields: &Map<String, Value>) -> Option<String> {
    let text = |key: &str| fields.get(key).and_then(Value::as_str);
    let (current, latest) = (text("current")?, text("latest")?);
    if let Some(path) = text("path") {
        return Some(format!("Updated hypertask {current} to {latest}\n{path}"));
    }
    if fields.get("available")?.as_bool()? {
        return Some(format!("Update available: {current} to {latest}\nInstall it with: hypertask update"));
    }
    Some(format!("Already up to date: hypertask {current}"))
}

fn tabbed(text: &str, screen: &Screen) -> String {
    let mut lines = text.lines();
    let names: Vec<&str> = lines.next().unwrap_or_default().split('\t').collect();
    let rows: Vec<Vec<&str>> = lines.map(|line| line.split('\t').collect()).collect();
    if rows.iter().any(|row| row.len() != names.len()) {
        return text.to_owned();
    }
    let column = |(at, name): (usize, &&str)| Column {
        name: name.to_uppercase(),
        ink: if at == 0 { Ink::Dim } else { Ink::Plain },
        shrinks: PROSE_COLUMNS.contains(name),
        cells: rows.iter().map(|row| row[at].to_owned()).collect(),
    };
    table(&names.iter().enumerate().map(column).collect::<Vec<_>>(), screen).join("\n")
}

fn write_value(lines: &mut Vec<String>, value: &Value, indent: usize, screen: &Screen) {
    let pad = " ".repeat(indent);
    match value {
        Value::Object(fields) => {
            for (key, field) in fields {
                let label = format!("{pad}{}", screen.paint(Ink::Dim, &format!("{}:", one_line(key))));
                let body = body_of(key, field).filter(|body| body.contains('\n'));
                if let Some(body) = body {
                    lines.push(label);
                    lines.extend(indented(&body, indent + 2));
                } else if is_scalar(field) {
                    lines.push(format!("{label} {}", cell(key, field)).trim_end().to_owned());
                } else {
                    lines.push(label);
                    write_value(lines, field, indent + 2, screen);
                }
            }
        }
        Value::Array(rows) => write_rows(lines, rows, indent, screen),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            lines.push(format!("{pad}{}", cell("", value)));
        }
    }
}

fn write_rows(lines: &mut Vec<String>, rows: &[Value], indent: usize, screen: &Screen) {
    let pad = " ".repeat(indent);
    if rows.is_empty() {
        lines.push(format!("{pad}(none)"));
        return;
    }
    if let Some(columns) = uniform(rows).filter(|columns| fits(columns, screen.width.saturating_sub(indent))) {
        lines.extend(table(&columns, screen).into_iter().map(|line| format!("{pad}{line}")));
        return;
    }
    for row in rows {
        if is_scalar(row) {
            lines.push(format!("{pad}- {}", cell("", row)));
        } else {
            lines.push(format!("{pad}-"));
            write_value(lines, row, indent + 2, screen);
        }
    }
}

fn uniform(rows: &[Value]) -> Option<Vec<Column>> {
    let first = rows.first()?.as_object()?;
    let matches_first = |row: &Value| {
        row.as_object().is_some_and(|fields| {
            fields.len() == first.len() && first.keys().all(|key| fields.get(key).is_some_and(is_scalar))
        })
    };
    let column = |key: &String| Column {
        name: one_line(key),
        ink: Ink::Plain,
        shrinks: false,
        cells: rows.iter().map(|row| cell(key, &row[key.as_str()])).collect(),
    };
    rows.iter().all(matches_first).then(|| first.keys().map(column).collect())
}

fn body_of(key: &str, value: &Value) -> Option<String> {
    value.as_str().filter(|_| HTML_FIELDS.contains(&key)).map(plain_text)
}

fn is_scalar(value: &Value) -> bool {
    !value.is_object() && !value.is_array()
}

fn cell(key: &str, value: &Value) -> String {
    if value.is_null() {
        "-".to_owned()
    } else {
        body_of(key, value).map_or_else(|| line_of(value), |body| one_line(&body))
    }
}

/// One value on one line: a person, label or priority shows its name, and a list shows its names.
fn line_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => one_line(text),
        Value::Bool(_) | Value::Number(_) => value.to_string(),
        Value::Array(items) => items.iter().map(line_of).filter(|item| !item.is_empty()).collect::<Vec<_>>().join(", "),
        Value::Object(fields) => NAMES
            .iter()
            .filter_map(|name| fields.get(*name))
            .map(line_of)
            .find(|name| !name.is_empty())
            .unwrap_or_default(),
    }
}

fn one_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

fn indented(text: &str, indent: usize) -> Vec<String> {
    let pad = " ".repeat(indent);
    text.lines().map(|line| format!("{pad}{line}").trim_end().to_owned()).collect()
}

fn moment(value: &Value, length: usize) -> String {
    let text = line_of(value);
    text.get(..length).unwrap_or(&text).replace('T', " ")
}

fn first_of(row: &Value, keys: [&str; 3]) -> String {
    let found = keys.iter().find(|key| !line_of(&row[**key]).is_empty());
    found.map_or_else(String::new, |key| line_of(&row[*key]))
}

fn author(row: &Value) -> String {
    first_of(row, ["agent_display_name", "agent", "creator"])
}

fn section_title(row: &Value) -> String {
    first_of(row, ["section_title", "name", "title"])
}

fn section_notes(row: &Value) -> String {
    let notes = [("done", row["isDone"] == true), ("hidden", row["visibility"] == false)];
    notes.iter().filter(|(_, applies)| *applies).map(|(note, _)| *note).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::format;
    use crate::output::table::{Screen, width};

    const PLAIN: Screen = Screen { is_terminal: false, has_color: false, width: 80 };
    const COLOR: Screen = Screen { is_terminal: true, has_color: true, width: 80 };

    fn golden(name: &str) -> String {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../tests/golden/");
        std::fs::read_to_string(format!("{folder}{name}.json")).unwrap()
    }

    fn three_tasks() -> Value {
        let task = |id: u64, title: &str, section: &str, people: &Value| {
            let labels = json!([{"id": "label-cli", "name": "CLI"}]);
            json!({
                "id": id, "ticketNumber": format!("HTPR-{id}"), "title": title, "section": section,
                "description": "<p>Fixture &amp; more</p>", "boardId": 15, "boardTitle": "Roadmap", "labels": labels,
                "priority": {"id": "p", "priority_index": 3, "Priority_Value": "Medium"}, "assignees": people,
                "updatedAt": "2026-12-25T22:16:11.349Z",
            })
        };
        let ada = json!([{"id": 6, "email": "ada@example.com", "displayName": "Ada"}]);
        let long = "Show readable tables when a person runs the command in a terminal window";
        json!({"success": true, "total": 40, "nextCursor": "777", "metadata": {"projectCount": 1}, "tasks": [
            task(7, "Fix <Button> focus", "QA ✅", &ada),
            task(10669, long, "In Progress", &json!([])),
            task(12, "Résumé", "Done", &ada),
        ]})
    }

    #[test]
    fn a_task_list_is_an_aligned_table_smaller_than_its_json() {
        let source = three_tasks().to_string();
        let shown = format(&source, &PLAIN);
        let lines: Vec<&str> = shown.lines().collect();
        let words = |line: &str| line.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(words(lines[0]), "TICKET TITLE COLUMN PRIORITY ASSIGNEE UPDATED");
        assert_eq!(words(lines[1]), "HTPR-7 Fix <Button> focus QA ✅ Medium Ada 2026-12-25");
        assert_eq!(words(lines[3]), "HTPR-12 Résumé Done Medium Ada 2026-12-25");
        assert!(lines[2].contains('…') && !shown.contains("<p>"), "{shown}");
        let starts = |line: &str, word: &str| width(line.split(word).next().unwrap());
        let updated = starts(lines[0], "UPDATED");
        assert!(lines[1..4].iter().all(|line| starts(line, "2026-") == updated), "{shown}");
        assert!(lines.iter().all(|line| width(line) <= 80), "{shown}");
        assert_eq!(lines[4..], ["", "3 of 40 tasks, next cursor 777"]);
        assert!(shown.len() * 2 < source.len(), "{} against {}", shown.len(), source.len());
    }

    #[test]
    fn color_marks_the_table_only_when_the_screen_takes_it() {
        let source = three_tasks().to_string();
        let colored = format(&source, &COLOR);
        assert!(colored.contains("\u{1b}[2mHTPR-7\u{1b}[0m") && colored.contains("\u{1b}[36mDone\u{1b}[0m"));
        let env = |name: &str| (name == "NO_COLOR").then(|| "1".to_owned());
        let refused = format(&source, &Screen::new(true, &env, Some(80)));
        assert!(!refused.contains('\u{1b}'));
        assert_eq!(refused, format(&source, &PLAIN));
        let hostile = json!({"tasks": [{"title": "\u{1b}[31mred"}]}).to_string();
        assert!(!format(&hostile, &PLAIN).contains('\u{1b}'));
    }

    #[test]
    fn a_ticket_shows_its_fields_and_its_text_without_html() {
        let want = concat!(
            "HTPR-5787  Golden fixture task\n",
            "Board      Public Roadmap\n",
            "Column     In Progress\n",
            "Assignees  Dev 2\n",
            "Labels     CLI\n",
            "Comments   1\n",
            "Created    2026-08-31 Owner\n",
            "Updated    2026-08-31\n",
            "Link       https://app.hypertask.ai/detail/project-15/5787\n",
            "\n",
            "Fixture",
        );
        assert_eq!(format(&golden("task-get"), &PLAIN), want);
    }

    #[test]
    fn boards_columns_labels_and_comments_have_their_own_views() {
        let boards = json!({"success": true, "total": 2, "projects": [
            {"id": 15, "title": "Roadmap", "uniqueIdentifier": "HTPR", "taskCount": 40, "sections": [{"id": 1}]},
            {"id": 4060, "title": "Ops", "uniqueIdentifier": "OPS", "taskCount": 2, "sections": []},
        ]});
        let want = "ID    BOARD    KEY   TASKS\n15    Roadmap  HTPR  40\n4060  Ops      OPS   2\n\n2 boards";
        assert_eq!(format(&boards.to_string(), &PLAIN), want);
        let sections = json!({"sections": [
            {"id": 1, "section_title": "Doing", "taskCount": 3, "isDone": null},
            {"id": 22, "section_title": "Shipped", "taskCount": 0, "isDone": true},
        ]});
        let want = "ID  COLUMN   TASKS  NOTES\n1   Doing    3\n22  Shipped  0      done\n\n2 columns";
        assert_eq!(format(&sections.to_string(), &PLAIN), want);
        let labels = "LABEL        ID\nCLI          label-cli\nIMPROVEMENT  label-improvement\n\n2 labels";
        assert_eq!(format(&golden("labels-list"), &PLAIN), labels);
        let comments = json!({"success": true, "total": 2, "has_more": false, "comments": [
            {"id": 9, "text": "<p>Ship it?</p><ul><li>yes</li></ul>", "kind": "question",
             "createdAt": "2026-12-25T22:16:11.349Z", "creator": {"displayName": "Ada"}},
            {"id": 101, "text": "<p>Done &amp; live</p>", "kind": "done", "createdAt": "2026-12-25T22:20:00.000Z",
             "creator": {"displayName": "Ada"}, "agent_display_name": "Release Bot"},
        ]});
        let want = concat!(
            "COMMENT  AUTHOR       WHEN (UTC)        KIND\n",
            "9        Ada          2026-12-25 22:16  question\n",
            "  Ship it?\n\n  - yes\n",
            "101      Release Bot  2026-12-25 22:20  done\n",
            "  Done & live\n\n2 comments",
        );
        assert_eq!(format(&comments.to_string(), &PLAIN), want);
        assert_eq!(format(r#"{"success":true,"tasks":[],"total":0}"#, &PLAIN), "No tasks.");
    }

    #[test]
    fn other_replies_keep_every_field() {
        let projected = r#"{"success":true,"tasks":[{"title":"Search"}],"total":1,"boardId":15,"nextCursor":"32507"}"#;
        let want = "success: true\ntasks:\n  title\n  Search\ntotal: 1\nboardId: 15\nnextCursor: 32507";
        assert_eq!(format(projected, &PLAIN), want);
        let nested = r#"{"a":[],"b":[1,"x\ty"],"c":[{"d":null,"e":[2]}]}"#;
        let want = "a:\n  (none)\nb:\n  - 1\n  - x y\nc:\n  -\n    d: -\n    e:\n      - 2";
        assert_eq!(format(nested, &PLAIN), want);
        let context = r#"{"user":{"id":6},"projects":[{"id":15,"title":"Roadmap"}]}"#;
        assert_eq!(format(context, &PLAIN), "user:\n  id: 6\nprojects:\n  id  title\n  15  Roadmap");
        let wide = json!([{"id": 1, "url": "u".repeat(90)}]).to_string();
        assert_eq!(format(&wide, &PLAIN), format!("-\n  id: 1\n  url: {}", "u".repeat(90)));
        let page = r#"{"page":{"title":"Fix <b>","content":"<p>One</p><p>Two</p>"}}"#;
        assert_eq!(format(page, &PLAIN), "page:\n  title: Fix <b>\n  content:\n    One\n\n    Two");
        assert_eq!(format("ticket\tstate", &PLAIN), "ticket\tstate");
    }

    #[test]
    fn tab_separated_rows_line_up_only_on_a_terminal() {
        let rows = "ticket\tstate\turl\nHTPR-1\twaiting\thttps://x.test/1\nHTPR-22\t\thttps://x.test/2\n";
        assert_eq!(format(rows, &PLAIN), rows);
        let terminal = Screen { has_color: false, ..COLOR };
        let want = "TICKET   STATE    URL\nHTPR-1   waiting  https://x.test/1\nHTPR-22           https://x.test/2";
        assert_eq!(format(rows, &terminal), want);
    }

    #[test]
    fn update_reports_say_what_to_do_next() {
        let release = |available: bool| json!({"current": "0.2.73", "latest": "0.2.74", "available": available});
        let shown = format(&release(true).to_string(), &PLAIN);
        assert_eq!(shown, "Update available: 0.2.73 to 0.2.74\nInstall it with: hypertask update");
        assert_eq!(format(&release(false).to_string(), &PLAIN), "Already up to date: hypertask 0.2.73");
    }
}
