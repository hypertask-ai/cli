//! `view`: list, read, create, update, delete and switch saved board views.
use clap::{Args, Subcommand};
use ht_core::query::encode;
use ht_core::{Api, CliError, Query};
use serde_json::{Map, Value};

use super::{idempotency, option_list, positive};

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
#[derive(Args, Debug)]
pub struct ViewSettings {
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "View title")]
    title: Option<String>,
    #[arg(long, value_name = "value", help = "Visibility: Public or Private")]
    visibility: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "name", help = "Filter by label name (repeatable)")]
    label: Vec<String>,
    #[arg(long, value_name = "userId", help = "Filter by assignee: numeric user ID or agent UUID (repeatable)")]
    assignee: Vec<String>,
    #[arg(long = "match", value_name = "mode", help = "Filter matching: ALL or ANY")]
    match_mode: Option<String>,
    #[arg(long, value_name = "mode", help = "Sort mode: Manual, Priority, DueDate, Size, CreatedAt, or UpdatedAt")]
    sort_mode: Option<String>,
    #[arg(long, value_name = "order", help = "Sort order: Ascending or Descending")]
    sort_order: Option<String>,
    #[arg(
        long,
        value_name = "mode",
        help = "Subtasks: None=hidden; Parent=parents + count; Flattened=rows; Card=on parent cards; Flattened_Card=rows + cards"
    )]
    subtasks: Option<String>,
    #[arg(
        long,
        value_name = "Show|Hidden",
        value_parser = ["Show", "Hidden"],
        help = "Show keeps empty columns visible. Hidden hides columns that have no tickets."
    )]
    empty_columns: Option<String>,
    #[arg(long, help = "Set this view as the board default")]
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
        ViewCommand::Update(args) => api.patch(&view_path(&args.id), &update_body(args)),
    }
}

fn view_path(id: &str) -> String {
    format!("/mcp/view/{}", encode(id))
}

/// On create, label, assignee and match filters nest under `filters`.
fn create_body(args: &ViewCreateArgs) -> Result<Value, CliError> {
    let settings = &args.settings;
    let mut body = Map::new();
    if let Some(project) = &args.project {
        body.insert("project_id".into(), positive(project, "project")?.into());
    }
    settings.add_identity(&mut body);
    let mut filters = Map::new();
    settings.add_filters(&mut filters, false, false);
    if !filters.is_empty() {
        body.insert("filters".into(), filters.into());
    }
    settings.add_display(&mut body);
    Ok(body.into())
}

/// On update, the filters sit at the top level, and `--clear-labels` or `--clear-assignees` send an empty list.
fn update_body(args: &ViewUpdateArgs) -> Value {
    let settings = &args.settings;
    let mut body = Map::new();
    settings.add_identity(&mut body);
    settings.add_filters(&mut body, args.clear_labels, args.clear_assignees);
    settings.add_display(&mut body);
    body.into()
}

impl ViewSettings {
    fn add_identity(&self, body: &mut Map<String, Value>) {
        insert(body, "title", self.title.as_deref());
        insert(body, "visibility", self.visibility.as_deref());
    }

    /// A list goes out whenever its flag was given, even if every value was blank.
    fn add_filters(&self, body: &mut Map<String, Value>, clear_labels: bool, clear_assignees: bool) {
        for (key, values, clear) in
            [("label_names", &self.label, clear_labels), ("assignee_ids", &self.assignee, clear_assignees)]
        {
            if clear {
                body.insert(key.into(), Value::Array(Vec::new()));
            } else if !values.is_empty() {
                body.insert(key.into(), option_list(values).into());
            }
        }
        insert(body, "match", self.match_mode.as_deref());
    }

    fn add_display(&self, body: &mut Map<String, Value>) {
        insert(body, "sorting_mode", self.sort_mode.as_deref());
        insert(body, "sorting_order", self.sort_order.as_deref());
        insert(body, "subtask_setting", self.subtasks.as_deref());
        insert(body, "board_empty_sections", self.empty_columns.as_deref());
        if self.default {
            body.insert("set_as_default".into(), true.into());
        }
    }
}

fn insert(body: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        body.insert(key.into(), value.into());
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
}
