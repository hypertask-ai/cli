use clap::Args;
use ht_core::{Api, CliError, Query};
use serde_json::Value;

use super::task::positive_id;
use super::usage;

const STATES: [&str; 3] = ["waiting", "answered", "no-question"];

#[derive(Args, Debug)]
pub struct BlockersArgs {
    #[arg(long, value_name = "user", help = "Blockers waiting on me or a positive user ID")]
    user: Vec<String>,
    #[arg(long, value_name = "user", help = "Blockers waiting on me or a positive user ID")]
    waiting_on: Vec<String>,
    #[arg(long, value_name = "id", help = "Filter by project ID; repeat for multiple projects")]
    project: Vec<String>,
    #[arg(long, value_name = "state", help = "Filter blockers: waiting, answered, or no-question")]
    state: Vec<String>,
}

pub fn run(api: &dyn Api, args: &BlockersArgs) -> Result<Value, CliError> {
    api.get(path(args)?.as_str())
}

fn path(args: &BlockersArgs) -> Result<Query, CliError> {
    if args.user.len() + args.waiting_on.len() > 1 {
        return Err(usage("name the waiting person once, with --user or --waiting-on"));
    }
    for (label, user) in
        args.user.iter().map(|user| ("--user", user)).chain(args.waiting_on.iter().map(|user| ("--waiting-on", user)))
    {
        if user != "me" {
            check_id(user, label)?;
        }
    }
    for project in &args.project {
        check_id(project, "--project")?;
    }
    if args.state.len() > 1 {
        return Err(usage("--state may be given once"));
    }
    if args.state.iter().any(|state| !STATES.contains(&state.as_str())) {
        return Err(usage("--state must be waiting, answered, or no-question"));
    }
    let mut path = Query::new("/mcp/inbox/list");
    path.add("waiting_on", args.user.first().or(args.waiting_on.first()).map_or("me", String::as_str));
    for project in &args.project {
        path.add("projectId", project);
    }
    path.add_opt("state", args.state.first().map(String::as_str));
    Ok(path)
}

fn check_id(value: &str, label: &str) -> Result<(), CliError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(usage(format!("{label} must be a positive integer")));
    }
    positive_id(value, label).map(|_| ())
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use ht_core::CliError;
    use serde_json::Value;

    use crate::commands::fake::FakeApi;
    use crate::{Cli, Command};

    fn run(args: &[&str], replies: &[(u16, &str)]) -> (Result<Value, CliError>, Vec<String>) {
        let api = FakeApi::new(replies);
        let cli = Cli::try_parse_from([&["hypertask", "blockers"][..], args].concat()).unwrap();
        let Command::Blockers(blockers) = &cli.command else { panic!("{args:?}") };
        (super::run(&api, blockers), api.lines())
    }

    #[test]
    fn blockers_filter_by_person_board_and_state() {
        let cases: [(&[&str], &str); 4] = [
            (&[], "waiting_on=me"),
            (&["--user", "me"], "waiting_on=me"),
            (&["--user", "42", "--project", "15", "--project", "16"], "waiting_on=42&projectId=15&projectId=16"),
            (
                &["--waiting-on", "42", "--project", "15", "--state", "no-question"],
                "waiting_on=42&projectId=15&state=no-question",
            ),
        ];
        for (args, query) in cases {
            let (result, lines) = run(args, &[(200, r#"{"success":true,"blockers":[]}"#)]);
            assert_eq!(result.unwrap()["blockers"], Value::Array(Vec::new()));
            assert_eq!(lines, vec![format!("GET /mcp/inbox/list?{query}")]);
        }
    }

    #[test]
    fn bad_filters_are_refused_before_http() {
        let cases: [&[&str]; 10] = [
            &["--user", "bad"],
            &["--user", "0"],
            &["--user", "me", "--user", "42"],
            &["--user", "me", "--waiting-on", "42"],
            &["--waiting-on", "me", "--waiting-on", "42"],
            &["--state", "waiting", "--state", "answered"],
            &["--waiting-on", "0"],
            &["--waiting-on", "+1"],
            &["--project", "15", "--project", "bad"],
            &["--state", "invalid"],
        ];
        for args in cases {
            let (result, lines) = run(args, &[]);
            assert_eq!((result.unwrap_err().exit_code(), lines.len()), (2, 0), "{args:?}");
        }
    }
}
