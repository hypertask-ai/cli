use std::collections::{BTreeMap, BTreeSet};

use clap::{Arg, ArgAction, Command, CommandFactory};
use ht_core::CliError;
use serde_json::{Value, json};

use crate::completions::long_flags;
use crate::discovery::{field, list};
use crate::{CAPABILITIES, Cli};

const UNLISTED: [&str; 3] = ["hypertask activity", "hypertask create-board", "hypertask raw"];
const ACTIVITY: &str = "activity";
const ROOT: &str = "hypertask";
type Flags = BTreeMap<String, Option<String>>;
pub fn check() -> Result<String, CliError> {
    let catalog = serde_json::from_str(CAPABILITIES).unwrap_or_default();
    let found = drift(&Cli::command(), &catalog);
    let report = json!({ "ok": found.is_empty(), "drift": found }).to_string();
    if found.is_empty() {
        return Ok(report);
    }
    Err(CliError::Unexpected("the command catalogue does not match the commands".to_owned()).with_stdout(&report))
}

/// Builds the command catalogue from the clap definitions, in the shape of `src/capabilities.json`.
///
/// A global option is listed once, on the command that defines it. The catalogue's `urlFormats` has no source in clap.
#[must_use]
pub fn from_clap(cmd: &Command) -> Value {
    let mut root = cmd.clone();
    root.build();
    describe(&root, None, ROOT)
}

fn describe(command: &Command, parent: Option<&Command>, trail: &str) -> Value {
    let positionals = command.get_positionals().filter(|arg| !arg.is_hide_set());
    let is_own = |arg: &&Arg| !matches!(arg.get_action(), ArgAction::Help) && !is_inherited(arg, parent);
    let options = command.get_arguments().filter(|arg| !arg.is_positional()).filter(is_own);
    let children = command.get_subcommands().filter_map(|child| {
        let trail = format!("{trail} {}", child.get_name());
        (!UNLISTED.contains(&trail.as_str())).then(|| describe(child, Some(command), &trail))
    });
    json!({
        "name": command.get_name(),
        "aliases": command.get_all_aliases().collect::<Vec<_>>(),
        "description": command.get_about().map_or_else(String::new, ToString::to_string),
        "arguments": positionals.map(describe_argument).collect::<Vec<_>>(),
        "options": options.map(describe_option).collect::<Vec<_>>(),
        "commands": children.collect::<Vec<_>>(),
    })
}

fn is_inherited(arg: &Arg, parent: Option<&Command>) -> bool {
    let is_source = |candidate: &Arg| candidate.is_global_set() && candidate.get_id() == arg.get_id();
    arg.is_global_set() && parent.is_some_and(|parent| parent.get_arguments().any(is_source))
}

fn describe_argument(arg: &Arg) -> Value {
    json!({
        "name": placeholder(arg),
        "required": arg.is_required_set(),
        "variadic": matches!(arg.get_action(), ArgAction::Append),
    })
}

fn describe_option(arg: &Arg) -> Value {
    let takes_value = arg.get_action().takes_values();
    let value = if takes_value { format!(" <{}>", placeholder(arg)) } else { String::new() };
    let short = arg.get_short().map(|short| format!("-{short}"));
    let flags: Vec<String> = short.into_iter().chain(long_flags(arg)).map(|flag| flag + &value).collect();
    let mut option = json!({
        "flags": flags.join(", "),
        "description": arg.get_help().map_or_else(String::new, ToString::to_string),
        "required": arg.is_required_set(),
    });
    // clap gives every switch an implied default of "false".
    if let Some(default) = arg.get_default_values().first().filter(|_| takes_value) {
        option["default"] = json!(default.to_string_lossy());
    }
    option
}

fn placeholder(arg: &Arg) -> String {
    arg.get_value_names().and_then(|names| names.first()).map_or_else(|| arg.get_id().to_string(), ToString::to_string)
}

#[must_use]
pub fn drift(root: &Command, catalog: &Value) -> Vec<String> {
    let mut found = Vec::new();
    compare(&from_clap(root), catalog, &Flags::new(), ROOT, &mut found);
    found
}

fn compare(clap: &Value, entry: &Value, inherited: &Flags, trail: &str, found: &mut Vec<String>) {
    let accepted = with_flags(inherited, clap);
    let listed = with_flags(inherited, entry);
    differ(trail, "option", &spelled(&accepted), &spelled(&listed), found);
    differ(trail, "alias", &aliases(clap), &aliases(entry), found);
    let (accepted, arguments) = (arguments(clap), arguments(entry));
    if accepted != arguments {
        found.push(format!("{trail}: arguments are {accepted:?} in clap and {arguments:?} in the catalogue"));
    }
    check_required(clap, entry, trail, found);
    check_help(clap, entry, trail, found);

    differ(trail, "command", &commands(clap), &commands(entry), found);
    for child in list(entry, "commands") {
        let name = field(child, "name");
        if let Some(clap) = list(clap, "commands").iter().find(|command| field(command, "name") == name) {
            compare(clap, child, &listed, &format!("{trail} {name}"), found);
        }
    }
}

fn differ(trail: &str, kind: &str, clap: &BTreeSet<String>, listed: &BTreeSet<String>, found: &mut Vec<String>) {
    found.extend(clap.difference(listed).map(|name| format!("{trail}: {kind} {name} is missing in the catalogue")));
    found.extend(listed.difference(clap).map(|name| format!("{trail}: {kind} {name} is missing in clap")));
}

fn with_flags(inherited: &Flags, entry: &Value) -> Flags {
    let own = list(entry, "options").iter().flat_map(|option| split_flags(field(option, "flags")));
    inherited.clone().into_iter().chain(own).collect()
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

fn arguments(entry: &Value) -> Vec<String> {
    let spell = |argument: &Value| {
        let dots = if argument["variadic"] == true { "..." } else { "" };
        field(argument, "name").to_owned() + dots
    };
    list(entry, "arguments").iter().map(spell).collect()
}

fn aliases(entry: &Value) -> BTreeSet<String> {
    let aliases = list(entry, "aliases").iter().filter_map(Value::as_str);
    aliases.filter(|alias| *alias != ACTIVITY).map(str::to_owned).collect()
}

fn commands(entry: &Value) -> BTreeSet<String> {
    list(entry, "commands").iter().map(|child| field(child, "name").to_owned()).collect()
}

fn required(entry: &Value) -> Vec<&str> {
    let items =
        |key, name| list(entry, key).iter().filter(|item| item["required"] == true).map(move |item| field(item, name));
    items("options", "flags").chain(items("arguments", "name")).collect()
}

fn check_required(clap: &Value, entry: &Value, trail: &str, found: &mut Vec<String>) {
    let listed: Flags = required(entry).into_iter().flat_map(split_flags).collect();
    let is_listed = |spelling: &str| split_flags(spelling).iter().any(|(name, _)| listed.contains_key(name));
    let missing = required(clap).into_iter().filter(|spelling| !is_listed(spelling));
    found.extend(missing.map(|name| format!("{trail}: {name} is required in clap but not in the catalogue")));
}

fn check_help(clap: &Value, entry: &Value, trail: &str, found: &mut Vec<String>) {
    if [clap, entry].iter().any(|side| field(side, "description").is_empty()) {
        found.push(format!("{trail}: a description is missing"));
    }
    for (side, problem) in [(entry, "has no description"), (clap, "has no help in clap")] {
        let bare = list(side, "options").iter().filter(|option| field(option, "description").is_empty());
        found.extend(bare.map(|option| format!("{trail}: {} {problem}", field(option, "flags"))));
    }
}

#[cfg(test)]
mod tests {
    use clap::{Arg, ArgAction, Command, CommandFactory};
    use serde_json::{Value, json};

    use super::{ACTIVITY, check, drift, from_clap};
    use crate::{CAPABILITIES, Cli};

    fn catalog() -> Value {
        serde_json::from_str(CAPABILITIES).unwrap()
    }

    #[test]
    fn clap_and_the_catalogue_describe_the_same_commands() {
        let found = drift(&Cli::command(), &catalog());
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
            assert_eq!(drift(&root, &catalog()), [want]);
        }
    }

    #[test]
    fn a_catalogue_change_without_a_clap_change_is_drift() {
        let mut extra = catalog();
        extra["commands"].as_array_mut().unwrap().push(json!({ "name": "sparkle", "description": "Shine" }));
        assert_eq!(drift(&Cli::command(), &extra), ["hypertask: command sparkle is missing in clap"]);

        let mut switched = catalog();
        let context = switched["commands"].as_array_mut().unwrap().iter_mut().find(|entry| entry["name"] == "context");
        context.unwrap()["options"][1]["flags"] = json!("--summary <n>");
        let want = [
            "hypertask context: option --summary is missing in the catalogue",
            "hypertask context: option --summary <n> is missing in clap",
        ];
        assert_eq!(drift(&Cli::command(), &switched), want);
    }

    #[test]
    fn a_clap_tree_becomes_catalogue_entries() {
        let id = Arg::new("id").value_name("id").required(true);
        let old = Arg::new("old").hide(true);
        let files = Arg::new("files").value_name("file").num_args(1..).action(ArgAction::Append);
        let format = Arg::new("format").long("format").alias("as").value_name("md").default_value("md").help("As");
        let all = Arg::new("all").long("all").action(ArgAction::SetTrue).help("Everything");
        let json = Arg::new("json").long("json").global(true).action(ArgAction::SetTrue).help("Raw");
        let get = Command::new("get").alias("show").about("Read").args([id, old, files, format, all]);
        let root = Command::new("hypertask").version("1").about("Root").disable_help_subcommand(true).arg(json);
        let root = root.subcommand(get).subcommand(Command::new("raw").about("Raw"));

        let want = json!({
            "name": "hypertask", "aliases": [], "description": "Root", "arguments": [],
            "options": [
                { "flags": "--json", "description": "Raw", "required": false },
                { "flags": "-V, --version", "description": "Print version", "required": false },
            ],
            "commands": [{
                "name": "get", "aliases": ["show"], "description": "Read",
                "arguments": [
                    { "name": "id", "required": true, "variadic": false },
                    { "name": "file", "required": false, "variadic": true },
                ],
                "options": [
                    { "flags": "--format <md>, --as <md>", "description": "As", "required": false, "default": "md" },
                    { "flags": "--all", "description": "Everything", "required": false },
                ],
                "commands": [],
            }],
        });
        assert_eq!(from_clap(&root), want);
    }

    #[test]
    fn an_option_on_a_command_group_reaches_its_subcommands() {
        fn check_group(group: &Command) {
            let children = group.get_subcommands().filter(|child| child.get_name() != ACTIVITY);
            for child in children {
                assert!(group.get_arguments().all(Arg::is_global_set), "{} has a local option", group.get_name());
                check_group(child);
            }
        }
        check_group(&Cli::command());
    }
}
