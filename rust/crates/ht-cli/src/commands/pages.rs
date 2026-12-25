use std::path::PathBuf;

use clap::{Args, Subcommand};
use ht_core::{Api, CliError, Query};
use serde_json::{Map, Value};

use super::resolve::is_numeric;
use super::task::{insert_text, positive_id};
use super::{idempotency, missing, read_file, usage};

const CONTENT_LIMIT: usize = 10 * 1024 * 1024;

#[derive(Subcommand, Debug)]
pub enum PagesCommand {
    #[command(about = "Create a page")]
    Create(PageCreate),
    #[command(about = "Get a page")]
    Get(PageGet),
    #[command(
        about = "Append content to a page; keep the existing content type unless --canvas, --html or --markdown is passed"
    )]
    Append(PageAppend),
    #[command(about = "Update a page; keep the existing content type unless --canvas, --html or --markdown is passed")]
    Update(PageUpdate),
    #[command(about = "List pages by task or project")]
    List(PageList),
    #[command(alias = "delete", about = "Archive a page (soft delete)")]
    Archive(PageId),
    #[command(about = "List a page's saved versions")]
    History(PageId),
    #[command(about = "Restore a page from a saved version")]
    Restore(PageRestore),
    #[command(about = "Search pages")]
    Search(PageSearch),
}

#[derive(Args, Debug)]
pub struct PageContent {
    #[arg(long, allow_hyphen_values = true, value_name = "content", help = "Page content")]
    content: Option<String>,
    #[arg(long, value_name = "path", help = "Read page content from a file")]
    markdown_file: Option<PathBuf>,
    #[arg(long, value_name = "path", help = "Read page content from a file, any type")]
    content_file: Option<PathBuf>,
    #[arg(long, value_name = "path", help = "Read page content from an HTML file")]
    html_file: Option<PathBuf>,
    #[arg(long, help = "Treat content as HTML")]
    html: bool,
    #[arg(long, help = "Treat content as an HTML canvas page (html_canvas)")]
    canvas: bool,
    #[arg(long, help = "Treat content as Markdown (explicitly change the page type)")]
    markdown: bool,
}

impl PageContent {
    fn file(&self) -> Option<&PathBuf> {
        self.html_file.as_ref().or(self.content_file.as_ref()).or(self.markdown_file.as_ref())
    }

    fn given(&self) -> bool {
        self.content.is_some() || self.file().is_some()
    }

    fn text(&self) -> Result<String, CliError> {
        match self.file() {
            Some(path) => read_file(path, CONTENT_LIMIT),
            None => self.content.clone().ok_or_else(|| missing("--content <content>")),
        }
    }

    fn kind(&self) -> &'static str {
        if self.canvas {
            "html_canvas"
        } else if self.html || self.html_file.is_some() {
            "html"
        } else {
            "markdown"
        }
    }

    fn names_kind(&self) -> bool {
        self.canvas || self.html || self.markdown || self.html_file.is_some()
    }
}

#[derive(Args, Debug)]
pub struct PageCreate {
    #[arg(long, value_name = "id-or-ticket", help = "Task ID or ticket reference")]
    task: String,
    #[arg(long, value_name = "id", help = "Project ID, to pick the project a ticket number belongs to")]
    project: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "title", help = "Page title")]
    title: Option<String>,
    #[command(flatten)]
    content: PageContent,
    #[arg(long, value_name = "id", help = "Parent page ID")]
    parent: Option<String>,
}

#[derive(Args, Debug)]
pub struct PageId {
    #[arg(value_name = "id")]
    id: String,
}

#[derive(Args, Debug)]
pub struct PageGet {
    #[command(flatten)]
    page: PageId,
    #[arg(long, value_name = "markdown|html", help = "Content format")]
    format: Option<String>,
}

#[derive(Args, Debug)]
pub struct PageEdit {
    #[arg(long, allow_hyphen_values = true, value_name = "title", help = "New page title")]
    title: Option<String>,
    #[command(flatten)]
    content: PageContent,
    #[arg(long, value_name = "n", help = "Only update this page version")]
    if_version: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "Update note")]
    note: Option<String>,
}

#[derive(Args, Debug)]
pub struct PageAppend {
    #[command(flatten)]
    page: PageId,
    #[command(flatten)]
    edit: PageEdit,
}

#[derive(Args, Debug)]
pub struct PageUpdate {
    #[command(flatten)]
    page: PageId,
    #[command(flatten)]
    edit: PageEdit,
    #[arg(long, value_name = "replace|append|prepend", help = "Update mode")]
    mode: Option<String>,
}

#[derive(Args, Debug)]
pub struct PageList {
    #[arg(long, value_name = "id-or-ticket", help = "Task ID or ticket reference")]
    task: Option<String>,
    #[arg(long, value_name = "id", help = "Project ID")]
    project: Option<String>,
}

#[derive(Args, Debug)]
pub struct PageRestore {
    #[command(flatten)]
    page: PageId,
    #[arg(long, value_name = "id", help = "Page version ID")]
    version: String,
}

#[derive(Args, Debug)]
pub struct PageSearch {
    #[arg(value_name = "query")]
    query: String,
}

pub fn run(api: &dyn Api, command: &PagesCommand) -> Result<Value, CliError> {
    match command {
        PagesCommand::Create(args) => idempotency::create(api, "/mcp/pages/create", &create_body(args)?),
        PagesCommand::Get(args) => {
            let mut path = Query::new("/mcp/pages/get");
            path.add("id", &args.page.id).add("format", args.format.as_deref().unwrap_or("markdown"));
            api.get(path.as_str())
        }
        PagesCommand::Append(args) => update(api, &args.page, &args.edit, "append"),
        PagesCommand::Update(args) => update(api, &args.page, &args.edit, args.mode.as_deref().unwrap_or("replace")),
        PagesCommand::List(args) => list(api, args),
        PagesCommand::Archive(args) => api.post("/mcp/pages/archive", Some(&page_body(&args.id)?.into())),
        PagesCommand::History(args) => {
            let mut path = Query::new("/mcp/pages/versions");
            path.add("id", &args.id);
            api.get(path.as_str())
        }
        PagesCommand::Restore(args) => {
            let mut body = page_body(&args.page.id)?;
            body.insert("version_id".into(), positive_id(&args.version, "version")?.into());
            api.post("/mcp/pages/restore", Some(&body.into()))
        }
        PagesCommand::Search(args) => {
            let mut path = Query::new("/mcp/pages/search");
            path.add("q", &args.query);
            api.get(path.as_str())
        }
    }
}

fn page_body(id: &str) -> Result<Map<String, Value>, CliError> {
    let mut body = Map::new();
    let id = if is_numeric(id) { Value::from(positive_id(id, "id")?) } else { Value::from(id) };
    body.insert("id".into(), id);
    Ok(body)
}

fn create_body(args: &PageCreate) -> Result<Value, CliError> {
    let mut body = Map::new();
    if is_numeric(&args.task) {
        body.insert("task_id".into(), positive_id(&args.task, "task")?.into());
    } else {
        body.insert("ticket_number".into(), args.task.clone().into());
    }
    if let Some(project) = &args.project {
        body.insert("project_id".into(), positive_id(project, "project")?.into());
    }
    insert_text(&mut body, "title", args.title.as_deref());
    body.insert("content".into(), args.content.text()?.into());
    body.insert("content_type".into(), args.content.kind().into());
    if let Some(parent) = &args.parent {
        body.insert("parent_page_id".into(), positive_id(parent, "parent")?.into());
    }
    Ok(body.into())
}

fn update(api: &dyn Api, page: &PageId, edit: &PageEdit, mode: &str) -> Result<Value, CliError> {
    let mut body = page_body(&page.id)?;
    insert_text(&mut body, "title", edit.title.as_deref());
    if edit.content.given() {
        body.insert("content".into(), edit.content.text()?.into());
        if edit.content.names_kind() {
            body.insert("content_type".into(), edit.content.kind().into());
        }
        body.insert("mode".into(), mode.into());
    }
    if let Some(version) = &edit.if_version {
        body.insert("if_version".into(), positive_id(version, "if-version")?.into());
    }
    insert_text(&mut body, "note", edit.note.as_deref());
    api.post("/mcp/pages/update", Some(&body.into()))
}

fn list(api: &dyn Api, args: &PageList) -> Result<Value, CliError> {
    if args.task.is_some() == args.project.is_some() {
        return Err(usage("pages list needs exactly one of --task or --project"));
    }
    let mut path = Query::new("/mcp/pages/list");
    if let Some(task) = &args.task {
        path.add(if is_numeric(task) { "task_id" } else { "ticket_number" }, task);
    }
    path.add_opt("project_id", args.project.as_deref());
    api.get(path.as_str())
}

#[cfg(test)]
mod tests {
    use ht_core::{CliError, Method};
    use serde_json::{Value, json};

    use crate::Command;
    use crate::commands::fake::{self, Call, FakeApi};

    fn run(args: &[&str]) -> (Result<Value, CliError>, Vec<Call>) {
        let api = FakeApi::new(&[]);
        let Command::Pages { command } = fake::command(&[&["page"][..], args].concat()) else { panic!("{args:?}") };
        (super::run(&api, &command), api.calls())
    }

    fn sent(args: &[&str]) -> Call {
        let (result, mut calls) = run(args);
        result.unwrap();
        calls.remove(0)
    }

    fn posted(path: &str, body: Value) -> Call {
        (Method::Post, path.into(), Some(body))
    }

    #[test]
    fn create_sends_the_task_content_and_type() {
        let create = sent(&["create", "--task", "htpr-1", "--project", "15", "--title", "Plan", "--content", "# Hi"]);
        let body = json!({"ticket_number": "htpr-1", "project_id": 15, "title": "Plan", "content": "# Hi", "content_type": "markdown"});
        assert_eq!(create, posted("/mcp/pages/create", body));
        let canvas = sent(&["create", "--task", "42", "--content", "<p>x</p>", "--canvas", "--parent", "7"]);
        let body = json!({"task_id": 42, "content": "<p>x</p>", "content_type": "html_canvas", "parent_page_id": 7});
        assert_eq!(canvas, posted("/mcp/pages/create", body));
    }

    #[test]
    fn files_win_over_inline_content_and_set_the_type() {
        let path = std::env::temp_dir().join(format!("ht-page-{}.html", std::process::id()));
        std::fs::write(&path, "<h1>File</h1>").unwrap();
        let file = path.to_str().unwrap();
        let create = sent(&["create", "--task", "42", "--content", "inline", "--html-file", file]);
        assert_eq!(create.2, Some(json!({"task_id": 42, "content": "<h1>File</h1>", "content_type": "html"})));
        let update = sent(&["update", "265", "--markdown-file", file, "--mode", "prepend"]);
        assert_eq!(update.2, Some(json!({"id": 265, "content": "<h1>File</h1>", "mode": "prepend"})));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn append_and_update_keep_the_type_unless_named() {
        let args = ["append", "265", "--content", "Text", "--title", "R", "--if-version", "1", "--note", "N"];
        let body = json!({"id": 265, "title": "R", "content": "Text", "mode": "append", "if_version": 1, "note": "N"});
        assert_eq!(sent(&args), posted("/mcp/pages/update", body));
        let typed = sent(&["update", "my-page", "--content", "Report", "--markdown"]);
        let body = json!({"id": "my-page", "content": "Report", "content_type": "markdown", "mode": "replace"});
        assert_eq!(typed, posted("/mcp/pages/update", body));
        assert_eq!(sent(&["update", "265", "--title", "T"]).2, Some(json!({"id": 265, "title": "T"})));
    }

    #[test]
    fn reads_archive_and_restore() {
        assert_eq!(sent(&["get", "265"]), (Method::Get, "/mcp/pages/get?id=265&format=markdown".into(), None));
        assert_eq!(sent(&["get", "265", "--format", "html"]).1, "/mcp/pages/get?id=265&format=html");
        assert_eq!(sent(&["list", "--task", "42"]).1, "/mcp/pages/list?task_id=42");
        assert_eq!(sent(&["list", "--task", "HTPR-1"]).1, "/mcp/pages/list?ticket_number=HTPR-1");
        assert_eq!(sent(&["list", "--project", "15"]).1, "/mcp/pages/list?project_id=15");
        assert_eq!(sent(&["history", "265"]).1, "/mcp/pages/versions?id=265");
        assert_eq!(sent(&["search", "road map"]).1, "/mcp/pages/search?q=road%20map");
        assert_eq!(sent(&["delete", "265"]), posted("/mcp/pages/archive", json!({"id": 265})));
        assert_eq!(sent(&["archive", "slug"]), posted("/mcp/pages/archive", json!({"id": "slug"})));
        let restore = sent(&["restore", "265", "--version", "3"]);
        assert_eq!(restore, posted("/mcp/pages/restore", json!({"id": 265, "version_id": 3})));
    }

    #[test]
    fn bad_input_is_refused_before_http() {
        let cases: [&[&str]; 7] = [
            &["create", "--task", "42"],
            &["create", "--task", "0", "--content", "x"],
            &["list"],
            &["list", "--task", "42", "--project", "15"],
            &["archive", "0"],
            &["restore", "265", "--version", "x"],
            &["update", "265", "--content", "x", "--if-version", "0"],
        ];
        for args in cases {
            let (result, calls) = run(args);
            assert_eq!((result.unwrap_err().exit_code(), calls.len()), (2, 0), "{args:?}");
        }
        assert!(fake::rejected(&["pages", "restore", "265"]) && fake::rejected(&["pages", "create"]));
    }
}
