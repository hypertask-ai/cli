use std::collections::{BTreeMap, BTreeSet};

use clap::{Arg, ArgAction, Command, CommandFactory};
use ht_core::CliError;
use serde_json::{Value, json};

use crate::completions::long_flags;
use crate::discovery::{field, list};
use crate::{CAPABILITIES, Cli};

const UNLISTED: [&str; 3] = ["hypertask activity", "hypertask create-board", "hypertask raw"];
const ACTIVITY: &str = "activity";
const VERSION_FLAGS: &str = "-V, --version";
type Flags = BTreeMap<String, Option<String>>;
pub fn check() -> Result<String, CliError> {
    let catalog = serde_json::from_str(CAPABILITIES).unwrap_or_default();
    let found = drift(Cli::command(), &catalog);
    let report = json!({ "ok": found.is_empty(), "drift": found }).to_string();
    if found.is_empty() {
        return Ok(report);
    }
    Err(CliError::Unexpected("the command catalogue does not match the commands".to_owned()).with_stdout(&report))
}
#[must_use]
pub fn drift(mut root: Command, catalog: &Value) -> Vec<String> {
    root.build();
    let mut found = Vec::new();
    compare(&root, catalog, &Flags::new(), "hypertask", &mut found);
    found
}

fn compare(command: &Command, entry: &Value, inherited: &Flags, trail: &str, found: &mut Vec<String>) {
    let mut listed = inherited.clone();
    listed.extend(listed_flags(entry));
    differ(trail, "option", &spelled(&accepted_flags(command)), &spelled(&listed), found);
    differ(trail, "alias", &accepted_aliases(command), &listed_aliases(entry), found);
    let accepted: Vec<String> =
        command.get_positionals().filter(|arg| !arg.is_hide_set()).map(accepted_argument).collect();
    let arguments: Vec<String> = list(entry, "arguments").iter().map(listed_argument).collect();
    if accepted != arguments {
        found.push(format!("{trail}: arguments are {accepted:?} in clap and {arguments:?} in the catalogue"));
    }
    check_required(command, entry, trail, found);
    check_help(command, entry, trail, found);

    let children = list(entry, "commands");
    let is_listed = |name: &&str| !UNLISTED.contains(&format!("{trail} {name}").as_str());
    let names = command.get_subcommands().map(Command::get_name).filter(is_listed);
    let known = children.iter().map(|child| field(child, "name").to_owned()).collect();
    differ(trail, "command", &names.map(str::to_owned).collect(), &known, found);
    for child in children {
        let name = field(child, "name");
        if let Some(command) = command.find_subcommand(name) {
            compare(command, child, &listed, &format!("{trail} {name}"), found);
        }
    }
}

fn differ(trail: &str, kind: &str, clap: &BTreeSet<String>, listed: &BTreeSet<String>, found: &mut Vec<String>) {
    found.extend(clap.difference(listed).map(|name| format!("{trail}: {kind} {name} is missing in the catalogue")));
    found.extend(listed.difference(clap).map(|name| format!("{trail}: {kind} {name} is missing in clap")));
}

fn accepted_flags(command: &Command) -> Flags {
    let is_builtin = |arg: &Arg| matches!(arg.get_action(), ArgAction::Help | ArgAction::Version);
    let args = command.get_arguments().filter(|arg| !is_builtin(arg));
    args.flat_map(|arg| {
        let value = arg.get_action().takes_values().then(|| placeholder(arg));
        long_flags(arg).into_iter().map(move |flag| (flag, value.clone()))
    })
    .collect()
}

fn listed_flags(entry: &Value) -> Flags {
    let options = list(entry, "options").iter().map(|option| field(option, "flags"));
    options.filter(|flags| *flags != VERSION_FLAGS).flat_map(split_flags).collect()
}

fn split_flags(flags: &str) -> Vec<(String, Option<String>)> {
    let split = |flag: &str| match flag.split_once(" <") {
        Some((name, value)) => (name.to_owned(), Some(value.trim_end_matches('>').to_owned())),
        None => (flag.to_owned(), None),
    };
    flags.split(", ").map(split).collect()
}

fn spelled(flags: &Flags) -> BTreeSet<String> {
    let spell = |(name, value): (&String, &Option<String>)| match value {
        Some(value) => format!("{name} <{value}>"),
        None => name.clone(),
    };
    flags.iter().map(spell).collect()
}

fn placeholder(arg: &Arg) -> String {
    arg.get_value_names().and_then(|names| names.first()).map_or_else(|| arg.get_id().to_string(), ToString::to_string)
}

fn accepted_argument(arg: &Arg) -> String {
    let dots = if matches!(arg.get_action(), ArgAction::Append) { "..." } else { "" };
    placeholder(arg) + dots
}

fn listed_argument(argument: &Value) -> String {
    let dots = if argument["variadic"] == true { "..." } else { "" };
    field(argument, "name").to_owned() + dots
}

fn accepted_aliases(command: &Command) -> BTreeSet<String> {
    command.get_all_aliases().map(str::to_owned).collect()
}

fn listed_aliases(entry: &Value) -> BTreeSet<String> {
    let aliases = list(entry, "aliases").iter().filter_map(Value::as_str);
    aliases.filter(|alias| *alias != ACTIVITY).map(str::to_owned).collect()
}

fn check_required(command: &Command, entry: &Value, trail: &str, found: &mut Vec<String>) {
    for arg in command.get_arguments().filter(|arg| arg.is_required_set()) {
        let is_listed = if arg.is_positional() {
            list(entry, "arguments")
                .iter()
                .any(|item| field(item, "name") == placeholder(arg) && item["required"] == true)
        } else {
            let flags = long_flags(arg);
            let is_named =
                |option: &Value| split_flags(field(option, "flags")).iter().any(|(name, _)| flags.contains(name));
            list(entry, "options").iter().any(|option| is_named(option) && option["required"] == true)
        };
        if !is_listed {
            found.push(format!("{trail}: {arg} is required in clap but not in the catalogue"));
        }
    }
}

fn check_help(command: &Command, entry: &Value, trail: &str, found: &mut Vec<String>) {
    if command.get_about().is_none() || field(entry, "description").is_empty() {
        found.push(format!("{trail}: a description is missing"));
    }
    let undescribed = list(entry, "options").iter().filter(|option| field(option, "description").is_empty());
    found.extend(undescribed.map(|option| format!("{trail}: {} has no description", field(option, "flags"))));
    let unhelped = command.get_arguments().filter(|arg| !arg.is_positional() && arg.get_help().is_none());
    found.extend(unhelped.map(|arg| format!("{trail}: {arg} has no help in clap")));
}

#[cfg(test)]
mod tests {
    use clap::{Arg, ArgAction, Command, CommandFactory};
    use serde_json::{Value, json};

    use super::{check, drift};
    use crate::{CAPABILITIES, Cli};

    fn catalog() -> Value {
        serde_json::from_str(CAPABILITIES).unwrap()
    }

    #[test]
    fn clap_and_the_catalogue_describe_the_same_commands() {
        let found = drift(Cli::command(), &catalog());
        assert_eq!(found, [] as [&str; 0], "src/capabilities.json and clap differ");
        assert_eq!(check().unwrap(), r#"{"ok":true,"drift":[]}"#);
    }

    #[test]
    fn a_clap_change_without_a_catalogue_change_is_drift() {
        let sparkle = || Command::new("sparkle").about("Shine");
        let glow = || Arg::new("glow").long("glow").help("Glow");
        let is_required = |arg: Arg| arg.required(true);
        let cases = [
            (Cli::command().subcommand(sparkle()), "hypertask: command sparkle is missing in the catalogue"),
            (Cli::command().subcommand(sparkle().hide(true)), "hypertask: command sparkle is missing in the catalogue"),
            (
                Cli::command().mut_subcommand("status", |status| status.arg(glow().action(ArgAction::SetTrue))),
                "hypertask status: option --glow is missing in the catalogue",
            ),
            (
                Cli::command().mut_subcommand("status", |status| status.arg(glow().value_name("n"))),
                "hypertask status: option --glow <n> is missing in the catalogue",
            ),
            (
                Cli::command().mut_subcommand("context", |context| context.mut_arg("project", is_required)),
                "hypertask context: --project <id> is required in clap but not in the catalogue",
            ),
        ];
        for (root, want) in cases {
            assert_eq!(drift(root, &catalog()), [want]);
        }
    }

    #[test]
    fn a_catalogue_change_without_a_clap_change_is_drift() {
        let mut extra = catalog();
        extra["commands"].as_array_mut().unwrap().push(json!({ "name": "sparkle", "description": "Shine" }));
        assert_eq!(drift(Cli::command(), &extra), ["hypertask: command sparkle is missing in clap"]);

        let mut switched = catalog();
        let context = switched["commands"].as_array_mut().unwrap().iter_mut().find(|entry| entry["name"] == "context");
        context.unwrap()["options"][1]["flags"] = json!("--summary <n>");
        let want = [
            "hypertask context: option --summary is missing in the catalogue",
            "hypertask context: option --summary <n> is missing in clap",
        ];
        assert_eq!(drift(Cli::command(), &switched), want);
    }
}
