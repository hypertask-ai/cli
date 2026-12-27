//! `view`: list, read, create, update, delete and switch saved board views.
use clap::{Args, Subcommand};
use ht_core::http::serde::Serialize;
use ht_core::query::encode;
use ht_core::{Api, CliError, Query};
use serde_json::Value;

use super::{idempotency, option_list, positive};

/// An empty list clears that filter, so only an absent one is left out.
#[derive(Default, PartialEq, Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct ViewFilters<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    label_names: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    assignee_ids: Option<Vec<String>>,
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    match_mode: Option<&'a str>,
}

/// The server reads `filters` on create and top-level filters on update.
#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct ViewRequest<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    project_id: Option<u64>,
    #[serde(flatten)]
    settings: &'a ViewSettings,
    #[serde(skip_serializing_if = "Option::is_none")]
    filters: Option<ViewFilters<'a>>,
    #[serde(flatten)]
    flat_filters: Option<ViewFilters<'a>>,
}

#[derive(Subcommand, Debug)]
pub enum ViewCommand {
    #[command(about = "List all active views in your projects")]
    List {
        #[arg(long, value_name = "id", help = "Project ID")]
        project: Option<String>,
        #[arg(long, value_name = "value", help = "Filter views by 'Public' or 'Private'")]
        visibility: Option<String>,
        #[arg(long, value_name = "n", help = "Results per page")]
        limit: Option<String>,
        #[arg(long, value_name = "n", help = "Pagination offset")]
        offset: Option<String>,
    },
    #[command(alias = "show", about = "Fetch view details for provided id")]
    Get {
        #[arg(value_name = "id")]
        id: String,
    },
    #[command(about = "Create a saved filtered view")]
    Create(ViewCreateArgs),
    #[command(about = "Update a saved view")]
    Update(ViewUpdateArgs),
    #[command(about = "Delete a saved view")]
    Delete {
        #[arg(value_name = "viewId")]
        id: String,
    },
    #[command(about = "Switch the highlighted board tab to a saved view")]
    Switch {
        #[arg(value_name = "viewId")]
        id: String,
    },
}

/// Settings shared by `view create` and `view update`.
#[derive(Args, Debug, Serialize)]
#[serde(crate = "ht_core::http::serde")]
pub struct ViewSettings {
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "View title")]
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[arg(long, value_name = "value", help = "Visibility: Public or Private")]
    #[serde(skip_serializing_if = "Option::is_none")]
    visibility: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "name", help = "Filter by label name (repeatable)")]
    #[serde(skip)]
    label: Vec<String>,
    #[arg(long, value_name = "userId", help = "Filter by assignee: numeric user ID or agent UUID (repeatable)")]
    #[serde(skip)]
    assignee: Vec<String>,
    #[arg(long = "match", value_name = "mode", help = "Filter matching: ALL or ANY")]
    #[serde(skip)]
    match_mode: Option<String>,
    #[arg(long, value_name = "mode", help = "Sort mode: Manual, Priority, DueDate, Size, CreatedAt, or UpdatedAt")]
    #[serde(rename = "sorting_mode", skip_serializing_if = "Option::is_none")]
    sort_mode: Option<String>,
    #[arg(long, value_name = "order", help = "Sort order: Ascending or Descending")]
    #[serde(rename = "sorting_order", skip_serializing_if = "Option::is_none")]
    sort_order: Option<String>,
    #[arg(
        long,
        value_name = "mode",
        help = "Subtasks: None=hidden; Parent=parents + count; Flattened=rows; Card=on parent cards; Flattened_Card=rows + cards"
    )]
    #[serde(rename = "subtask_setting", skip_serializing_if = "Option::is_none")]
    subtasks: Option<String>,
    #[arg(
        long,
        value_name = "Show|Hidden",
        value_parser = ["Show", "Hidden"],
        help = "Show keeps empty columns visible. Hidden hides columns that have no tickets."
    )]
    #[serde(rename = "board_empty_sections", skip_serializing_if = "Option::is_none")]
    empty_columns: Option<String>,
    #[arg(long, help = "Set this view as the board default")]
    #[serde(rename = "set_as_default", skip_serializing_if = "std::ops::Not::not")]
    default: bool,
}

#[derive(Args, Debug)]
pub struct ViewCreateArgs {
    #[arg(long, value_name = "id", help = "Project ID")]
    project: Option<String>,
    #[command(flatten)]
    settings: ViewSettings,
}

#[derive(Args, Debug)]
pub struct ViewUpdateArgs {
    #[arg(value_name = "viewId")]
    id: String,
    #[arg(long, help = "Clear all label filters")]
    clear_labels: bool,
    #[arg(long, help = "Clear all assignee filters")]
    clear_assignees: bool,
    #[command(flatten)]
    settings: ViewSettings,
}

pub fn run(api: &dyn Api, command: &ViewCommand) -> Result<Value, CliError> {
    match command {
        ViewCommand::List { project, visibility, limit, offset } => {
            let mut path = Query::new("/mcp/view");
            path.add_opt("projectId", project.as_deref())
                .add_opt("visibility", visibility.as_deref())
                .add("limit", limit.as_deref().unwrap_or("10"))
                .add("offset", offset.as_deref().unwrap_or("0"));
            api.get(path.as_str())
        }
        ViewCommand::Get { id } => api.get(&view_path(id)),
        ViewCommand::Delete { id } => api.delete(&view_path(id)),
        ViewCommand::Switch { id } => api.post(&format!("{}/apply", view_path(id)), None),
        ViewCommand::Create(args) => idempotency::create(api, "/mcp/view", &create_body(args)?),
        ViewCommand::Update(args) => api.patch(&view_path(&args.id), &update_body(args)?),
    }
}

fn view_path(id: &str) -> String {
    format!("/mcp/view/{}", encode(id))
}

fn create_body(args: &ViewCreateArgs) -> Result<Value, CliError> {
    let project_id = args.project.as_deref().map(|id| positive(id, "project")).transpose()?;
    let filters = Some(args.settings.filters(false, false)).filter(|filters| *filters != ViewFilters::default());
    ht_api::body(&ViewRequest { project_id, settings: &args.settings, filters, flat_filters: None })
}

fn update_body(args: &ViewUpdateArgs) -> Result<Value, CliError> {
    let flat_filters = Some(args.settings.filters(args.clear_labels, args.clear_assignees));
    ht_api::body(&ViewRequest { project_id: None, settings: &args.settings, filters: None, flat_filters })
}

impl ViewSettings {
    /// A list goes out whenever its flag was given, even if every value was blank.
    fn filters(&self, clear_labels: bool, clear_assignees: bool) -> ViewFilters<'_> {
        let list = |values: &[String], clear: bool| {
            if clear { Some(Vec::new()) } else { (!values.is_empty()).then(|| option_list(values)) }
        };
        ViewFilters {
            label_names: list(&self.label, clear_labels),
            assignee_ids: list(&self.assignee, clear_assignees),
            match_mode: self.match_mode.as_deref(),
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use serde_json::{Value, json};

    use crate::commands::fake::FakeApi;
    use crate::{Cli, Command};

    fn request(args: &[&str]) -> (String, String, Option<Value>) {
        let api = FakeApi::new(&[]);
        let full = [&["hypertask", "views"][..], args].concat();
        let Command::View { command } = Cli::try_parse_from(full).unwrap().command else { panic!("{args:?}") };
        super::run(&api, &command).unwrap();
        let (method, path, body) = api.calls().into_iter().next().unwrap();
        (method.as_str().to_owned(), path, body)
    }

    #[test]
    fn reads_and_actions_use_the_view_routes() {
        let list = request(&["list", "--project", "4242", "--json"]);
        assert_eq!(list, ("GET".into(), "/mcp/view?projectId=4242&limit=10&offset=0".into(), None));
        let paged = request(&["list", "--visibility", "Public", "--limit", "5", "--offset", "5"]).1;
        assert_eq!(paged, "/mcp/view?visibility=Public&limit=5&offset=5");
        assert_eq!(request(&["show", "77"]), ("GET".into(), "/mcp/view/77".into(), None));
        assert_eq!(request(&["delete", "77"]), ("DELETE".into(), "/mcp/view/77".into(), None));
        assert_eq!(request(&["switch", "77"]), ("POST".into(), "/mcp/view/77/apply".into(), None));
    }

    #[test]
    fn create_nests_filters_and_update_keeps_them_flat() {
        let create = request(&[
            "create",
            "--project",
            "15",
            "--title",
            "Mine",
            "--label",
            "bug,ui",
            "--assignee",
            "7",
            "--match",
            "ANY",
            "--sort-mode",
            "Priority",
            "--empty-columns",
            "Hidden",
            "--default",
        ]);
        let filters = json!({"label_names": ["bug", "ui"], "assignee_ids": ["7"], "match": "ANY"});
        let body = json!({"project_id": 15, "title": "Mine", "filters": filters, "sorting_mode": "Priority", "board_empty_sections": "Hidden", "set_as_default": true});
        assert_eq!(create, ("POST".into(), "/mcp/view".into(), Some(body)));
        let plain = request(&["create", "--project", "15", "--title", "All"]).2;
        assert_eq!(plain, Some(json!({"project_id": 15, "title": "All"})));
        let update = request(&["update", "77", "--label", ",", "--clear-assignees", "--sort-order", "Descending"]);
        let body = json!({"label_names": [], "assignee_ids": [], "sorting_order": "Descending"});
        assert_eq!(update, ("PATCH".into(), "/mcp/view/77".into(), Some(body)));
        assert!(Cli::try_parse_from(["hypertask", "view", "update", "77", "--empty-columns", "Maybe"]).is_err());
    }

    #[test]
    fn every_setting_has_its_wire_name() {
        let flags = "update 7 --title T --visibility Public --match ALL --sort-mode Size --sort-order Ascending --subtasks Card --empty-columns Show --default";
        let want = json!({"title": "T", "visibility": "Public", "match": "ALL", "sorting_mode": "Size", "sorting_order": "Ascending", "subtask_setting": "Card", "board_empty_sections": "Show", "set_as_default": true});
        assert_eq!(request(&flags.split(' ').collect::<Vec<_>>()).2, Some(want));
        assert_eq!(request(&["create", "--label", ","]).2, Some(json!({"filters": {"label_names": []}})));
        assert_eq!(request(&["update", "7"]).2, Some(json!({})));
    }
}
