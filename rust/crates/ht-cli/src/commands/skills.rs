use std::path::PathBuf;

use clap::{Args, Subcommand};
use ht_core::http::serde::Serialize;
use ht_core::{Api, CliError, Query};
use serde_json::Value;

use super::task::positive_id;
use super::{idempotency, option_list, read_file};

const MARKDOWN_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct SkillRequest<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    slug: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    argument_hint: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    project_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    markdown: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
}

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct ImportSkillsRequest<'a> {
    url: &'a str,
    scope: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    project_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dry_run: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    slugs: Vec<String>,
}

#[derive(Subcommand, Debug)]
pub enum SkillsCommand {
    #[command(about = "List personal or project skills. Piped output is JSON, the same as --json.")]
    List(SkillList),
    #[command(about = "Get a skill. Piped output is JSON, the same as --json.")]
    Get(SkillId),
    #[command(about = "Create a personal or project skill")]
    Create(SkillCreate),
    #[command(about = "Update a skill")]
    Update(SkillUpdate),
    #[command(about = "Delete a skill")]
    Delete(SkillId),
    #[command(about = "Import skills from GitHub")]
    Import(SkillImport),
}

#[derive(Args, Debug)]
pub struct SkillList {
    #[arg(long, value_name = "id", help = "Project ID (omit for personal skills)")]
    project: Option<String>,
}

#[derive(Args, Debug)]
pub struct SkillId {
    #[arg(value_name = "id")]
    id: String,
}

#[derive(Args, Debug)]
pub struct SkillFields {
    #[arg(long, allow_hyphen_values = true, value_name = "name", help = "Skill name")]
    name: Option<String>,
    #[arg(long, value_name = "slug", help = "Skill invocation slug")]
    slug: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "body", help = "Skill instruction body")]
    body: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "description", help = "Skill description")]
    description: Option<String>,
    #[arg(long, allow_hyphen_values = true, value_name = "hint", help = "Skill argument hint")]
    argument_hint: Option<String>,
    #[arg(long, value_name = "path", help = "Read complete skill content from a SKILL.md file")]
    markdown: Option<PathBuf>,
    #[arg(long, help = "Enable the skill")]
    enabled: bool,
    #[arg(long, help = "Disable the skill")]
    disabled: bool,
}

#[derive(Args, Debug)]
pub struct SkillCreate {
    #[command(flatten)]
    fields: SkillFields,
    #[arg(long, value_name = "user|project", help = "Skill scope")]
    scope: Option<String>,
    #[arg(long, value_name = "id", help = "Project ID (required for project scope)")]
    project: Option<String>,
}

#[derive(Args, Debug)]
pub struct SkillUpdate {
    #[command(flatten)]
    target: SkillId,
    #[command(flatten)]
    fields: SkillFields,
}

#[derive(Args, Debug)]
pub struct SkillImport {
    #[arg(value_name = "github-url")]
    url: String,
    #[arg(long, value_name = "user|project", help = "Skill scope")]
    scope: Option<String>,
    #[arg(long, value_name = "id", help = "Project ID (required for project scope)")]
    project: Option<String>,
    #[arg(long, help = "Preview skills without importing them")]
    dry_run: bool,
    #[arg(long, value_name = "comma-separated", help = "Only import these comma-separated skill slugs")]
    slugs: Vec<String>,
}

pub fn run(api: &dyn Api, command: &SkillsCommand) -> Result<Value, CliError> {
    match command {
        SkillsCommand::List(args) => {
            let mut path = Query::new("/mcp/skills");
            path.add_opt("project_id", args.project.as_deref());
            api.get(path.as_str())
        }
        SkillsCommand::Get(args) => api.get(&skill_path(&args.id)?),
        SkillsCommand::Delete(args) => api.delete(&skill_path(&args.id)?),
        SkillsCommand::Create(args) => {
            let body = skill_body(&args.fields, args.scope.as_deref(), args.project.as_deref())?;
            idempotency::create(api, "/mcp/skills", &body)
        }
        SkillsCommand::Update(args) => {
            let body = skill_body(&args.fields, None, None)?;
            api.patch(&skill_path(&args.target.id)?, &body)
        }
        SkillsCommand::Import(args) => api.post("/mcp/skills/import", Some(&import_body(args)?)),
    }
}

fn skill_path(id: &str) -> Result<String, CliError> {
    Ok(format!("/mcp/skills/{}", positive_id(id, "id")?))
}

fn skill_body(fields: &SkillFields, scope: Option<&str>, project: Option<&str>) -> Result<Value, CliError> {
    ht_api::body(&SkillRequest {
        name: fields.name.as_deref(),
        slug: fields.slug.as_deref(),
        body: fields.body.as_deref(),
        description: fields.description.as_deref(),
        argument_hint: fields.argument_hint.as_deref(),
        scope,
        project_id: project.map(|id| positive_id(id, "project")).transpose()?,
        markdown: fields.markdown.as_ref().map(|path| read_file(path, MARKDOWN_LIMIT)).transpose()?,
        enabled: if fields.enabled { Some(true) } else { fields.disabled.then_some(false) },
    })
}

fn import_body(args: &SkillImport) -> Result<Value, CliError> {
    ht_api::body(&ImportSkillsRequest {
        url: &args.url,
        scope: args.scope.as_deref().unwrap_or("user"),
        project_id: args.project.as_deref().map(|id| positive_id(id, "project")).transpose()?,
        dry_run: args.dry_run.then_some(true),
        slugs: option_list(&args.slugs),
    })
}

#[cfg(test)]
mod tests {
    use ht_core::{CliError, Method};
    use serde_json::{Value, json};

    use crate::Command;
    use crate::commands::fake::{self, Call, FakeApi};

    fn run(args: &[&str]) -> (Result<Value, CliError>, Vec<Call>) {
        let api = FakeApi::new(&[]);
        let Command::Skills { command } = fake::command(&[&["skill"][..], args].concat()) else { panic!("{args:?}") };
        (super::run(&api, &command), api.calls())
    }

    fn sent(args: &[&str]) -> Call {
        let (result, mut calls) = run(args);
        result.unwrap();
        calls.remove(0)
    }

    #[test]
    fn list_get_and_delete_use_the_skill_routes() {
        assert_eq!(sent(&["list"]), (Method::Get, "/mcp/skills".into(), None));
        assert_eq!(sent(&["list", "--project", "15"]).1, "/mcp/skills?project_id=15");
        assert_eq!(sent(&["get", "9"]), (Method::Get, "/mcp/skills/9".into(), None));
        assert_eq!(sent(&["delete", "9"]), (Method::Delete, "/mcp/skills/9".into(), None));
    }

    #[test]
    fn create_and_update_send_the_skill_fields() {
        let args = ["create", "--name", "Ship", "--slug", "ship", "--argument-hint", "<pr>", "--scope", "project"];
        let create = sent(&[&args[..], &["--project", "15", "--disabled"][..]].concat());
        let body = json!({"name": "Ship", "slug": "ship", "argument_hint": "<pr>", "scope": "project", "project_id": 15, "enabled": false});
        assert_eq!(create, (Method::Post, "/mcp/skills".into(), Some(body)));
        let path = std::env::temp_dir().join(format!("ht-skill-{}.md", std::process::id()));
        std::fs::write(&path, "# Ship").unwrap();
        let update = sent(&["update", "9", "--markdown", path.to_str().unwrap(), "--disabled", "--enabled"]);
        std::fs::remove_file(&path).unwrap();
        let body = json!({"markdown": "# Ship", "enabled": true});
        assert_eq!(update, (Method::Patch, "/mcp/skills/9".into(), Some(body)));
    }

    #[test]
    fn import_posts_the_url_and_options() {
        let import = sent(&["import", "https://github.com/o/r", "--dry-run", "--slugs", "a,b", "--slugs", "c"]);
        let body = json!({"url": "https://github.com/o/r", "scope": "user", "dry_run": true, "slugs": ["a", "b", "c"]});
        assert_eq!(import, (Method::Post, "/mcp/skills/import".into(), Some(body)));
        let scoped = sent(&["import", "https://github.com/o/r", "--scope", "project", "--project", "15"]);
        assert_eq!(scoped.2, Some(json!({"url": "https://github.com/o/r", "scope": "project", "project_id": 15})));
        let wire = |args: &str| sent(&args.split(' ').collect::<Vec<_>>()).2.unwrap().to_string();
        let full = r#"{"url":"u","scope":"user","project_id":15,"dry_run":true,"slugs":["a"]}"#;
        assert_eq!(wire("import u --project 15 --dry-run --slugs a"), full);
        assert_eq!(wire("import u"), r#"{"url":"u","scope":"user"}"#);
        assert_eq!(wire("update 9"), "{}");
        let full = r#"{"name":"N","slug":"s","body":"B","description":"D","argument_hint":"H","scope":"user","project_id":15,"enabled":false}"#;
        let args = "--name N --slug s --body B --description D --argument-hint H --scope user --project 15 --disabled";
        assert_eq!(wire(&format!("create {args}")), full);
    }

    #[test]
    fn bad_ids_are_refused_before_http() {
        let cases: [&[&str]; 4] = [
            &["get", "0"],
            &["delete", "x"],
            &["create", "--project", "x"],
            &["update", "9", "--markdown", "/nonexistent/x.md"],
        ];
        for args in cases {
            let (result, calls) = run(args);
            assert_eq!((result.unwrap_err().exit_code(), calls.len()), (2, 0), "{args:?}");
        }
        assert!(fake::rejected(&["skills", "get"]) && fake::rejected(&["skills", "import"]));
    }
}
