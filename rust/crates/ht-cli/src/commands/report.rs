use std::path::PathBuf;

use clap::{Args, Subcommand};
use ht_api::tasks::Patch;
use ht_core::http::serde::Serialize;
use ht_core::{Api, CliError, Query};
use serde_json::Value;

use super::task::positive_id;
use super::{confirm, idempotency, read_file};

const HTML_LIMIT: usize = 500_000;

#[derive(Default, Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct ReportRequest<'a> {
    project_id: i64,
    slug: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
    #[serde(skip_serializing_if = "Patch::is_keep")]
    description: Patch<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    body_html: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum ReportCommand {
    #[command(about = "List saved reports on a board")]
    List(ReportBoard),
    #[command(about = "Get a saved report including its HTML body")]
    Get(ReportSlug),
    #[command(about = "Create a saved report")]
    Create(ReportCreate),
    #[command(about = "Update selected fields on a saved report")]
    Update(ReportUpdate),
    #[command(about = "Permanently delete a saved report")]
    Delete(ReportDelete),
}

#[derive(Args, Debug)]
pub struct ReportBoard {
    #[arg(long, value_name = "id", help = "Project ID")]
    project: String,
}

#[derive(Args, Debug)]
pub struct ReportSlug {
    #[arg(value_name = "slug")]
    slug: String,
    #[arg(long, value_name = "id", help = "Project ID")]
    project: String,
}

#[derive(Args, Debug)]
pub struct ReportFields {
    #[arg(long, allow_hyphen_values = true, value_name = "title", help = "Report title")]
    title: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "Report description")]
    description: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "html", help = "Report HTML body")]
    body: Option<String>,
    #[arg(long, value_name = "path", help = "Read report HTML body from a file")]
    html_file: Option<PathBuf>,
}

#[derive(Args, Debug)]
pub struct ReportCreate {
    #[command(flatten)]
    target: ReportSlug,
    #[command(flatten)]
    fields: ReportFields,
}

#[derive(Args, Debug)]
pub struct ReportUpdate {
    #[command(flatten)]
    target: ReportSlug,
    #[command(flatten)]
    fields: ReportFields,
    #[arg(long, help = "Clear the report description")]
    clear_description: bool,
}

#[derive(Args, Debug)]
pub struct ReportDelete {
    #[command(flatten)]
    target: ReportSlug,
    #[arg(long, help = "Confirm permanent deletion")]
    confirm: bool,
}

pub fn run(api: &dyn Api, command: &ReportCommand) -> Result<Value, CliError> {
    match command {
        ReportCommand::List(args) => read(api, "/mcp/reports/list", &args.project, None),
        ReportCommand::Get(args) => read(api, "/mcp/reports/get", &args.project, Some(args.slug.as_str())),
        ReportCommand::Create(args) => {
            idempotency::create(api, "/mcp/reports/create", &report_body(&args.target, Some(&args.fields), false)?)
        }
        ReportCommand::Update(args) => {
            let body = report_body(&args.target, Some(&args.fields), args.clear_description)?;
            api.post("/mcp/reports/update", Some(&body))
        }
        ReportCommand::Delete(args) => {
            positive_id(&args.target.project, "project")?;
            confirm(args.confirm)?;
            api.post("/mcp/reports/delete", Some(&report_body(&args.target, None, false)?))
        }
    }
}

fn read(api: &dyn Api, route: &str, project: &str, slug: Option<&str>) -> Result<Value, CliError> {
    let mut path = Query::new(route);
    path.add("project_id", &positive_id(project, "project")?.to_string()).add_opt("slug", slug);
    api.get(path.as_str())
}

fn report_body(target: &ReportSlug, fields: Option<&ReportFields>, clear: bool) -> Result<Value, CliError> {
    let project_id = positive_id(&target.project, "project")?;
    let mut request = ReportRequest { project_id, slug: &target.slug, ..ReportRequest::default() };
    if let Some(fields) = fields {
        request.title = fields.title.as_deref();
        if clear {
            request.description = Patch::Clear;
        } else {
            request.description = Patch::set_if(fields.description.as_deref());
        }
        if let Some(file) = &fields.html_file {
            request.body_html = Some(read_file(file, HTML_LIMIT)?);
        } else {
            request.body_html.clone_from(&fields.body);
        }
    }
    ht_api::body(&request)
}

#[cfg(test)]
mod tests {
    use ht_core::{CliError, Method};
    use serde_json::{Value, json};

    use crate::Command;
    use crate::commands::fake::{self, Call, FakeApi};

    fn run(args: &[&str]) -> (Result<Value, CliError>, Vec<Call>) {
        let api = FakeApi::new(&[]);
        let Command::Report { command } = fake::command(&[&["reports"][..], args].concat()) else { panic!("{args:?}") };
        (super::run(&api, &command), api.calls())
    }

    fn sent(args: &[&str]) -> Call {
        let (result, mut calls) = run(args);
        result.unwrap();
        assert_eq!(calls.len(), 1, "{args:?}");
        calls.remove(0)
    }

    #[test]
    fn list_and_get_read_by_board_and_slug() {
        assert_eq!(sent(&["list", "--project", "015"]), (Method::Get, "/mcp/reports/list?project_id=15".into(), None));
        let get = sent(&["get", "weekly", "--project", "15"]);
        assert_eq!(get, (Method::Get, "/mcp/reports/get?project_id=15&slug=weekly".into(), None));
    }

    #[test]
    fn writes_post_the_report_fields() {
        let path = std::env::temp_dir().join(format!("ht-report-{}.html", std::process::id()));
        std::fs::write(&path, "<h1>Report</h1>").unwrap();
        let file = path.to_str().unwrap();
        let create = sent(&["create", "weekly", "--project", "15", "--title", "Weekly", "--html-file", file]);
        let body = json!({"project_id": 15, "slug": "weekly", "title": "Weekly", "body_html": "<h1>Report</h1>"});
        assert_eq!(create, (Method::Post, "/mcp/reports/create".into(), Some(body)));
        std::fs::remove_file(&path).unwrap();
        let update = sent(&["update", "weekly", "--project", "15", "--clear-description", "--body", "<p>x</p>"]);
        let body = json!({"project_id": 15, "slug": "weekly", "description": null, "body_html": "<p>x</p>"});
        assert_eq!(update, (Method::Post, "/mcp/reports/update".into(), Some(body)));
        let described = sent(&["update", "weekly", "--project", "15", "--description", "Notes"]);
        assert_eq!(described.2, Some(json!({"project_id": 15, "slug": "weekly", "description": "Notes"})));
        let delete = sent(&["delete", "weekly", "--project", "15", "--confirm"]);
        let body = json!({"project_id": 15, "slug": "weekly"});
        assert_eq!(delete, (Method::Post, "/mcp/reports/delete".into(), Some(body)));
    }

    #[test]
    fn a_full_report_is_sent_and_clearing_wins_over_a_description() {
        let full = "create w --project 15 --title T --description D --body x".split(' ').collect::<Vec<_>>();
        let want = r#"{"project_id":15,"slug":"w","title":"T","description":"D","body_html":"x"}"#;
        assert_eq!(sent(&full).2.unwrap().to_string(), want);
        let clear = sent(&["update", "w", "--project", "15", "--description", "D", "--clear-description"]);
        assert_eq!(clear.2, Some(json!({"project_id": 15, "slug": "w", "description": null})));
    }

    #[test]
    fn bad_input_is_refused_before_http() {
        let cases: [&[&str]; 4] = [
            &["list", "--project", "0"],
            &["get", "weekly", "--project", "x"],
            &["delete", "weekly", "--project", "15"],
            &["create", "weekly", "--project", "15", "--html-file", "/nonexistent/ht-report.html"],
        ];
        for args in cases {
            let (result, calls) = run(args);
            assert_eq!((result.unwrap_err().exit_code(), calls.len()), (2, 0), "{args:?}");
        }
        assert!(fake::rejected(&["reports", "list"]) && fake::rejected(&["report", "get", "--project", "15"]));
    }
}
