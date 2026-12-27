//! `section`: list, create, rename, reorder, mark done, auto-assign and delete board columns.
use clap::Subcommand;
use ht_api::generated::{CreateSectionRequest, UpdateSectionRequest};
use ht_api::tasks::Patch;
use ht_core::ids::BoardId;
use ht_core::{Api, CliError, Query};
use serde_json::Value;

use super::resolve::section_id;
use super::{ListArgs, board, idempotency, positive, usage};

const UNCHANGED: UpdateSectionRequest =
    UpdateSectionRequest { title: None, move_after_section_id: None, is_done: Patch::Keep, auto_assign: Patch::Keep };

#[derive(Subcommand, Debug)]
pub enum SectionCommand {
    #[command(about = "List sections in a project")]
    List {
        #[arg(long, value_name = "id", help = "Project ID")]
        project: String,
        #[command(flatten)]
        list: ListArgs,
    },
    #[command(about = "Create a new section in a project")]
    Create {
        #[arg(long, value_name = "id", help = "Project ID")]
        project: String,
        #[arg(
            long,
            allow_hyphen_values = true,
            value_name = "name",
            help = "Section title (e.g. \"Backlog\", \"In Review\")"
        )]
        title: String,
        #[arg(long, value_name = "id", help = "Place new section after this section ID")]
        after: Option<String>,
    },
    #[command(about = "Rename a section in the project")]
    Rename {
        #[arg(long, value_name = "id", help = "Project ID")]
        project: String,
        #[arg(long, value_name = "id", help = "Section ID")]
        section: String,
        #[arg(
            long,
            allow_hyphen_values = true,
            value_name = "name",
            help = "Section title (e.g. \"Backlog\", \"In Review\")"
        )]
        title: String,
    },
    #[command(about = "Move a section after another section in the project")]
    Reorder {
        #[arg(long, value_name = "id", help = "Project ID")]
        project: String,
        #[arg(long, value_name = "id|name", help = "Section ID or name")]
        section: String,
        #[arg(long, value_name = "id|name", help = "Section ID or name to place this section after")]
        after: String,
    },
    #[command(about = "Mark a column as finished")]
    Done {
        #[arg(long, value_name = "id", help = "Project ID")]
        project: String,
        #[arg(long, value_name = "id|name", help = "Section ID or name")]
        section: String,
        #[arg(long, help = "Mark the column as NOT finished")]
        off: bool,
        #[arg(long, help = "Remove the setting and fall back to guessing from the column name")]
        clear: bool,
    },
    #[command(about = "Set or clear a column's auto-assign rule")]
    Update {
        #[arg(long, value_name = "id", help = "Project ID")]
        project: String,
        #[arg(long, value_name = "id|name", help = "Section ID or name")]
        section: String,
        #[arg(long, value_name = "id|none", help = "Numeric user ID, agent UUID, or none to clear")]
        auto_assign: String,
    },
    #[command(about = "Delete a section in the project")]
    Delete {
        #[arg(long, value_name = "id", help = "Project ID")]
        project: String,
        #[arg(long, value_name = "id", help = "Section ID")]
        section: String,
    },
}

pub fn run(api: &dyn Api, command: &SectionCommand) -> Result<Value, CliError> {
    match command {
        SectionCommand::List { project, list } => {
            let mut path = Query::new(&sections_path(&board(project)?));
            list.apply(&mut path)?;
            api.get(path.as_str())
        }
        SectionCommand::Create { project, title, after } => {
            let (path, body) = create_request(project, title, after.as_deref())?;
            idempotency::create(api, &path, &body)
        }
        SectionCommand::Rename { project, section, title } => {
            let request = UpdateSectionRequest { title: Some(title.clone()), ..UNCHANGED };
            api.patch(&section_path(api, project, section)?, &ht_api::body(&request)?)
        }
        SectionCommand::Reorder { project, section, after } => {
            let board = board(project)?;
            let moved = section_id(api, &board, section)?;
            let after = section_id(api, &board, after)?;
            if after == moved {
                return Err(usage("a section cannot be placed after itself"));
            }
            let request = UpdateSectionRequest { move_after_section_id: Some(after), ..UNCHANGED };
            api.patch(&format!("{}/{moved}", sections_path(&board)), &ht_api::body(&request)?)
        }
        SectionCommand::Done { project, section, off, clear } => {
            let body = ht_api::body(&UpdateSectionRequest { is_done: done(*off, *clear)?, ..UNCHANGED })?;
            api.patch(&section_path(api, project, section)?, &body)
        }
        SectionCommand::Update { project, section, auto_assign } => {
            let body = ht_api::body(&UpdateSectionRequest { auto_assign: assignee(auto_assign)?, ..UNCHANGED })?;
            api.patch(&section_path(api, project, section)?, &body)
        }
        SectionCommand::Delete { project, section } => api.delete(&section_path(api, project, section)?),
    }
}

fn sections_path(board: &BoardId) -> String {
    format!("/mcp/projects/{}/sections", board.get())
}

/// `/mcp/projects/<board>/sections/<id>`, with a section name resolved to its id.
fn section_path(api: &dyn Api, project: &str, section: &str) -> Result<String, CliError> {
    let board = board(project)?;
    let id = section_id(api, &board, section)?;
    Ok(format!("{}/{id}", sections_path(&board)))
}

fn create_request(project: &str, title: &str, after: Option<&str>) -> Result<(String, Value), CliError> {
    let after_section_id = after.map(|after| positive(after, "after")).transpose()?;
    let request = CreateSectionRequest { title: title.to_owned(), after_section_id };
    Ok((sections_path(&board(project)?), ht_api::body(&request)?))
}

/// `--clear` sends `null`, `--off` sends `false`, neither sends `true`.
fn done(off: bool, clear: bool) -> Result<Patch<bool>, CliError> {
    match (off, clear) {
        (true, true) => Err(usage("--off and --clear cannot be combined")),
        (_, true) => Ok(Patch::Clear),
        (off, false) => Ok(Patch::Set(!off)),
    }
}

/// `none` clears the rule, digits are a user id, anything else is an agent UUID.
fn assignee(value: &str) -> Result<Patch<Value>, CliError> {
    Ok(match value {
        "none" => Patch::Clear,
        digits if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) => {
            Patch::Set(positive(digits, "auto-assign")?.into())
        }
        uuid => Patch::Set(uuid.into()),
    })
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use serde_json::{Value, json};

    use crate::commands::fake::{Call, FakeApi};
    use crate::{Cli, Command};

    const SECTIONS: &str = r#"{"sections":[{"id":3,"section_title":"Doing"},{"id":9,"section_title":"Done"}]}"#;

    fn run(args: &[&str], replies: &[(u16, &str)]) -> (Result<Value, ht_core::CliError>, Vec<Call>) {
        let api = FakeApi::new(replies);
        let full = [&["hypertask", "columns"][..], args].concat();
        let Command::Section { command } = Cli::try_parse_from(full).unwrap().command else { panic!("{args:?}") };
        (super::run(&api, &command), api.calls())
    }

    fn last(args: &[&str]) -> (String, String, Option<Value>) {
        let (result, calls) = run(args, &[(200, SECTIONS), (200, SECTIONS), (200, SECTIONS)]);
        result.unwrap();
        let (method, path, body) = calls.into_iter().last().unwrap();
        (method.as_str().to_owned(), path, body)
    }

    #[test]
    fn list_and_create_use_the_board_sections_route() {
        let list = last(&["list", "--project", "15", "--limit", "3"]);
        assert_eq!(list, ("GET".into(), "/mcp/projects/15/sections?limit=3".into(), None));
        let create = last(&["create", "--project", "15", "--title", "QA", "--after", "3"]);
        assert_eq!(
            create,
            ("POST".into(), "/mcp/projects/15/sections".into(), Some(json!({"title": "QA", "after_section_id": 3})))
        );
        assert_eq!(
            run(&["create", "--project", "15", "--title", "QA", "--after", "0"], &[]).0.unwrap_err().exit_code(),
            2
        );
    }

    #[test]
    fn edits_resolve_names_and_send_zig_bodies() {
        let path = "/mcp/projects/15/sections/9";
        let cases: [(&[&str], &str, Option<Value>); 7] = [
            (
                &["rename", "--project", "15", "--section", "9", "--title", "Shipped"],
                "PATCH",
                Some(json!({"title": "Shipped"})),
            ),
            (&["done", "--project", "15", "--section", "done"], "PATCH", Some(json!({"is_done": true}))),
            (&["done", "--project", "15", "--section", "Done", "--off"], "PATCH", Some(json!({"is_done": false}))),
            (&["done", "--project", "15", "--section", "9", "--clear"], "PATCH", Some(json!({"is_done": null}))),
            (
                &["update", "--project", "15", "--section", "Done", "--auto-assign", "none"],
                "PATCH",
                Some(json!({"auto_assign": null})),
            ),
            (
                &["update", "--project", "15", "--section", "9", "--auto-assign", "42"],
                "PATCH",
                Some(json!({"auto_assign": 42})),
            ),
            (&["delete", "--project", "15", "--section", "Done"], "DELETE", None),
        ];
        for (args, method, body) in cases {
            assert_eq!(last(args), (method.into(), path.into(), body), "{args:?}");
        }
        let reorder = last(&["reorder", "--project", "15", "--section", "Done", "--after", "doing"]);
        assert_eq!(reorder, ("PATCH".into(), path.into(), Some(json!({"move_after_section_id": 3}))));
    }

    #[test]
    fn bad_section_edits_fail_with_input_errors() {
        let (result, _) = run(&["done", "--project", "15", "--section", "9", "--off", "--clear"], &[]);
        assert_eq!(result.unwrap_err().exit_code(), 2);
        let (result, _) = run(&["reorder", "--project", "15", "--section", "9", "--after", "Done"], &[(200, SECTIONS)]);
        assert_eq!(result.unwrap_err().exit_code(), 2);
        let (result, _) = run(&["delete", "--project", "15", "--section", "QA"], &[(200, SECTIONS)]);
        assert_eq!(result.unwrap_err().exit_code(), 4);
    }
}
