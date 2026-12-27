//! `labels list|create`, also reached as `project labels` and `project label create`.
use clap::{Args, Subcommand};
use ht_core::{Api, CliError, Query};
use serde_json::{Map, Value};

use super::{BoardArg, ListArgs, board, idempotency};

#[derive(Subcommand, Debug)]
pub enum LabelsCommand {
    #[command(about = "List available labels for a project")]
    List(LabelListArgs),
    #[command(about = "Create a new label in a project")]
    Create(LabelCreateArgs),
}

#[derive(Args, Debug)]
pub struct LabelListArgs {
    #[command(flatten)]
    board: BoardArg,
    #[command(flatten)]
    list: ListArgs,
}

#[derive(Args, Debug)]
pub struct LabelCreateArgs {
    #[arg(long, value_name = "id", help = "Project ID")]
    project: String,
    #[arg(long, allow_hyphen_values = true, value_name = "name", help = "Label name")]
    name: String,
    #[arg(long, value_name = "hex", help = "Label color")]
    color: Option<String>,
}

pub fn run(api: &dyn Api, command: &LabelsCommand) -> Result<Value, CliError> {
    match command {
        LabelsCommand::List(args) => list(api, args),
        LabelsCommand::Create(args) => create(api, args),
    }
}

pub fn list(api: &dyn Api, args: &LabelListArgs) -> Result<Value, CliError> {
    api.get(&list_path(args)?)
}

pub fn create(api: &dyn Api, args: &LabelCreateArgs) -> Result<Value, CliError> {
    let (path, body) = create_request(args)?;
    idempotency::create(api, &path, &body)
}

fn list_path(args: &LabelListArgs) -> Result<String, CliError> {
    let mut path = Query::new(&format!("/mcp/projects/{}/labels", args.board.resolve()?.get()));
    args.list.apply(&mut path)?;
    Ok(path.as_str().to_owned())
}

fn create_request(args: &LabelCreateArgs) -> Result<(String, Value), CliError> {
    let project = board(&args.project)?;
    let mut body = Map::new();
    body.insert("name".into(), args.name.clone().into());
    if let Some(color) = &args.color {
        body.insert("color".into(), color.clone().into());
    }
    Ok((format!("/mcp/projects/{}/labels", project.get()), body.into()))
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use serde_json::json;

    use crate::commands::fake::FakeApi;
    use crate::{Cli, Command};

    fn run(argv: &[&str]) -> FakeApi {
        let api = FakeApi::new(&[]);
        let Command::Labels { command } = Cli::try_parse_from(argv.iter().copied()).unwrap().command else {
            panic!("not a labels command: {argv:?}")
        };
        super::run(&api, &command).unwrap();
        api
    }

    #[test]
    fn labels_use_the_project_labels_route() {
        let api = run(&["hypertask", "labels", "list", "--project", "4242", "--query", "bug", "--json"]);
        assert_eq!(api.lines(), ["GET /mcp/projects/4242/labels?query=bug"]);
        assert_eq!(run(&["hypertask", "label", "list", "15"]).lines(), ["GET /mcp/projects/15/labels"]);
        let api = run(&["hypertask", "labels", "create", "--project", "15", "--name", "bug", "--color", "#f00"]);
        let (_, path, body) = &api.calls()[0];
        assert_eq!((path.as_str(), body), ("/mcp/projects/15/labels", &Some(json!({"name": "bug", "color": "#f00"}))));
    }
}
