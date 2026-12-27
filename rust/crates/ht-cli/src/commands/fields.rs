//! `fields`: custom fields (Number, Text, Select, Date) on a project's tasks.
use clap::Subcommand;
use ht_core::http::serde::Serialize;
use ht_core::ids::{BoardId, TaskId};
use ht_core::query::encode;
use ht_core::{Api, CliError, Query};
use serde_json::Value;

use super::resolve::{TaskRef, task};
use super::{board, idempotency, missing, usage};

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct CreateFieldRequest<'a> {
    project_id: BoardId,
    name: &'a str,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    kind: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    options: Option<Value>,
}

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct SelectOption<'a> {
    id: &'a str,
    label: &'a str,
}

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct SetFieldRequest<'a> {
    task_id: TaskId,
    field_name: &'a str,
    value: &'a str,
}

#[derive(Subcommand, Debug)]
pub enum FieldsCommand {
    #[command(about = "List custom fields defined on a project")]
    List {
        #[arg(long, value_name = "id", help = "Project ID")]
        project: String,
    },
    #[command(about = "Create a custom field on a project (idempotent by name)")]
    Create {
        #[arg(long, value_name = "id", help = "Project ID")]
        project: String,
        #[arg(long, allow_hyphen_values = true, value_name = "name", help = "Field name")]
        name: String,
        #[arg(long = "type", value_name = "type", help = "Field type")]
        kind: Option<String>,
        #[arg(long, value_name = "json", help = "JSON array of choices for --type Select, e.g. '[\"Low\",\"High\"]'")]
        options: Option<String>,
    },
    #[command(about = "Set a custom field's value on a task (auto-creates the field if missing)")]
    Set {
        #[arg(value_name = "ticket-or-task-id")]
        task: String,
        #[arg(long, allow_hyphen_values = true, value_name = "name", help = "Field name")]
        name: String,
        #[arg(long, allow_hyphen_values = true, value_name = "value", help = "Field value")]
        value: String,
    },
    #[command(about = "Print a task's custom field values")]
    Get {
        #[arg(value_name = "ticket")]
        ticket: String,
        #[arg(long, value_name = "id", help = "Project ID; treats a numeric task reference as its board index")]
        project: Option<String>,
    },
    #[command(about = "Delete a custom field (and all its values), by --field-id, or --project + --name")]
    Delete {
        #[arg(long, value_name = "uuid", help = "Field ID")]
        field_id: Option<String>,
        #[arg(long, value_name = "id", help = "Project ID (with --name, resolves the field id via list)")]
        project: Option<String>,
        #[arg(long, value_name = "name", help = "Field name (with --project, resolves the field id via list)")]
        name: Option<String>,
    },
}

pub fn run(api: &dyn Api, command: &FieldsCommand) -> Result<Value, CliError> {
    match command {
        FieldsCommand::List { project } => api.get(&list_path(project)?),
        FieldsCommand::Create { project, name, kind, options } => {
            let body = create_body(project, name, kind.as_deref(), options.as_deref())?;
            idempotency::create(api, "/mcp/custom-fields", &body)
        }
        FieldsCommand::Set { task: reference, name, value } => {
            let found = task(api, &TaskRef::parse(reference)?, None)?;
            let request = SetFieldRequest { task_id: found.id, field_name: name, value };
            api.post("/mcp/custom-fields/value", Some(&ht_api::body(&request)?))
        }
        FieldsCommand::Get { ticket, project } => {
            let mut path = Query::new("/mcp/tasks");
            TaskRef::parse(ticket)?.add_query(&mut path, project.as_deref())?;
            api.get(path.as_str())
        }
        FieldsCommand::Delete { field_id, project, name } => {
            let id = match field_id {
                Some(id) => id.clone(),
                None => field_id_by_name(api, project.as_deref(), name.as_deref())?,
            };
            api.delete(&format!("/mcp/custom-fields/{}", encode(&id)))
        }
    }
}

fn list_path(project: &str) -> Result<String, CliError> {
    let mut path = Query::new("/mcp/custom-fields");
    path.add("project_id", &board(project)?.get().to_string());
    Ok(path.as_str().to_owned())
}

fn create_body(project: &str, name: &str, kind: Option<&str>, options: Option<&str>) -> Result<Value, CliError> {
    let project_id = board(project)?;
    let options = options.map(select_options).transpose()?;
    ht_api::body(&CreateFieldRequest { project_id, name, kind, options })
}

/// A JSON array of choices; a plain string `"Low"` becomes `{"id":"Low","label":"Low"}`.
fn select_options(raw: &str) -> Result<Value, CliError> {
    let parsed: Value =
        serde_json::from_str(raw).map_err(|err| usage(format!("--options is not valid JSON: {err}")))?;
    let choices = parsed.as_array().ok_or_else(|| usage("--options must be a JSON array"))?;
    let choices = choices.iter().map(|choice| match choice {
        Value::String(text) => ht_api::body(&SelectOption { id: text, label: text }),
        other => Ok(other.clone()),
    });
    choices.collect()
}

/// The id of the field whose name matches case-insensitively, read from the project's field list.
fn field_id_by_name(api: &dyn Api, project: Option<&str>, name: Option<&str>) -> Result<String, CliError> {
    let project = project.ok_or_else(|| missing("--field-id <uuid>, or --project <id> with --name <name>"))?;
    let name = name.ok_or_else(|| missing("--name <name> with --project"))?;
    let reply = api.get(&list_path(project)?)?;
    let fields = reply["customFields"]
        .as_array()
        .ok_or_else(|| CliError::Server("the server reply has no customFields".into()))?;
    fields
        .iter()
        .filter(|field| field["name"].as_str().is_some_and(|field_name| field_name.eq_ignore_ascii_case(name)))
        .find_map(|field| field["id"].as_str().map(str::to_owned))
        .ok_or_else(|| CliError::NotFound(format!("field not found: {name}")))
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use serde_json::{Value, json};

    use crate::commands::fake::{Call, FakeApi};
    use crate::{Cli, Command};

    fn run(args: &[&str], replies: &[(u16, &str)]) -> (Result<Value, ht_core::CliError>, Vec<Call>) {
        let api = FakeApi::new(replies);
        let full = [&["hypertask", "custom-fields"][..], args].concat();
        let Command::Fields { command } = Cli::try_parse_from(full).unwrap().command else { panic!("{args:?}") };
        (super::run(&api, &command), api.calls())
    }

    fn requests(args: &[&str], replies: &[(u16, &str)]) -> Vec<(String, String, Option<Value>)> {
        let (result, calls) = run(args, replies);
        result.unwrap();
        calls.into_iter().map(|(method, path, body)| (method.as_str().to_owned(), path, body)).collect()
    }

    #[test]
    fn list_and_create_send_project_ids() {
        assert_eq!(requests(&["list", "--project", "15"], &[])[0].1, "/mcp/custom-fields?project_id=15");
        let args = [
            "create",
            "--project",
            "15",
            "--name",
            "Risk",
            "--type",
            "Select",
            "--options",
            r#"["Low",{"id":"h","label":"High"}]"#,
        ];
        let body = json!({"project_id": 15, "name": "Risk", "type": "Select", "options": [{"id": "Low", "label": "Low"}, {"id": "h", "label": "High"}]});
        let sent = requests(&args, &[]);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0], ("POST".into(), "/mcp/custom-fields".into(), Some(body)));
        let wire = |kind, options| super::create_body("15", "R", kind, options).unwrap().to_string();
        assert_eq!(wire(None, None), r#"{"project_id":15,"name":"R"}"#);
        let full = r#"{"project_id":15,"name":"R","type":"Select","options":[{"id":"L","label":"L"},7]}"#;
        assert_eq!(wire(Some("Select"), Some(r#"["L",7]"#)), full);
        for bad in ["{}", "not json"] {
            let (result, calls) = run(&["create", "--project", "15", "--name", "R", "--options", bad], &[]);
            assert_eq!((result.unwrap_err().exit_code(), calls.len()), (2, 0), "{bad}");
        }
    }

    #[test]
    fn set_resolves_the_ticket_then_posts_the_value() {
        let found = r#"{"tasks":[{"id":9001,"projectId":4242,"ticketNumber":"VRFY-7"}]}"#;
        let calls = requests(&["set", "vrfy-7", "--name", "Risk", "--value", "High"], &[(200, found)]);
        assert_eq!(calls[0].1, "/mcp/tasks?ticket_number=VRFY-7");
        let body = json!({"task_id": 9001, "field_name": "Risk", "value": "High"});
        assert_eq!(calls[1], ("POST".into(), "/mcp/custom-fields/value".into(), Some(body)));
        assert_eq!(calls[1].2.as_ref().unwrap().to_string(), r#"{"task_id":9001,"field_name":"Risk","value":"High"}"#);
        let negative = requests(&["set", "id:9001", "--name", "Delta", "--value", "-5"], &[(200, found)]);
        assert_eq!(negative[1].2, Some(json!({"task_id": 9001, "field_name": "Delta", "value": "-5"})));
    }

    #[test]
    fn get_reads_the_task_and_delete_finds_the_field_by_name() {
        assert_eq!(requests(&["get", "12", "--project", "15"], &[])[0].1, "/mcp/tasks?unique_index=12&project_id=15");
        let fields = r#"{"customFields":[{"id":"f-1","name":"Other"},{"id":"f-2","name":"Risk"}]}"#;
        let calls = requests(&["delete", "--project", "15", "--name", "risk"], &[(200, fields)]);
        assert_eq!(calls[1], ("DELETE".into(), "/mcp/custom-fields/f-2".into(), None));
        assert_eq!(requests(&["delete", "--field-id", "f-9"], &[])[0].1, "/mcp/custom-fields/f-9");
        let (result, _) = run(&["delete", "--project", "15", "--name", "Nope"], &[(200, fields)]);
        assert_eq!(result.unwrap_err().exit_code(), 4);
        assert_eq!(run(&["delete", "--name", "Risk"], &[]).0.unwrap_err().exit_code(), 2);
    }
}
