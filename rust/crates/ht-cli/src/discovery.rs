use std::collections::BTreeSet;
use std::fmt::Write;

use clap::error::{ContextKind, ContextValue, ErrorKind};
use ht_core::CliError;
use serde_json::Value;

use crate::commands::usage;
use crate::{CAPABILITIES, VERSION};

const CHOOSE: &str = "choose one of the valid commands listed above.";
const SEE_HELP: &str = "run the same command with --help.";
const NO_COMMAND: &str = "that command does not exist";
const MISSING: &str = "required command input is missing";
const INVALID: &str = "command input is invalid";
const GLOBAL_FLAGS: [&str; 6] = ["api-url", "help", "human", "json", "token", "version"];
const NO_PAGE: &str = concat!(
    "run `hypertask help` for the command list, ",
    "or `hypertask capabilities --json` for every command and option.",
);
const RAW_PAGE: &str = concat!(
    "Send one API request\n\n",
    "Usage: hypertask raw <METHOD> <path> [body]\n\n",
    "Example:\n  hypertask raw GET /mcp/hello\n\n",
    "  -h, --help\n      Show help"
);
const DELETE_PAGE: &str = concat!(
    "Delete a ticket by setting its status to Deleted\n\n",
    "Usage: hypertask task update <id> --status Deleted\n\n",
    "Hypertask soft-deletes tickets, so there is no separate task delete command.\n\n",
    "Example:\n  hypertask task update HTPR-123 --status Deleted\n\n",
    "  -h, --help\n      Show help"
);
const ROOT_USAGE: &str = concat!(
    ", native Hypertask CLI\n",
    "\n",
    "Usage: hypertask [--json] [--token <jwt>] [--api-url <url>] <command> ...\n",
);
const GROUPS: [(&str, &[&str]); 6] = [
    ("Core", &["task", "search", "context", "time"]),
    ("Boards & Structure", &["project", "section", "labels", "fields", "view", "report", "teams"]),
    ("Docs & Comments", &["comment", "draft", "pages"]),
    ("Inbox & Activity", &["inbox", "blockers", "decision", "messages", "presence"]),
    ("AI & Agents", &["ai", "chat", "agent", "agents", "skills", "webhook", "feedback"]),
    (
        "Auth & Setup",
        &[
            "login",
            "logout",
            "status",
            "token",
            "user",
            "admin",
            "update",
            "completion",
            "capabilities",
            "version",
            "help",
        ],
    ),
];
const ROOT_GUIDE: &str = concat!(
    "  -h, --help        Show help\n",
    "\n",
    "Learn more:\n",
    "  hypertask <command> --help      Options and an example for one command\n",
    "  hypertask help features         Live product features and their destinations\n",
    "  hypertask capabilities --json   Complete command and option catalog\n",
    "\n",
    "AI agents:\n",
    "  Chat: run `hypertask chat listen` in the background;\n",
    "    answer with `hypertask chat reply <chat-id> --text <text>`.\n",
    "  Question: a comment that @mentions a person using a real mention shows up in their Inbox,\n",
    "    split Decisions when enabled: https://app.hypertask.ai/inbox?split=Decisions\n",
    "  Agent log: `hypertask activity add <ticket> --text <note>` writes it (no --kind, nobody is notified);\n",
    "    `hypertask task agent-log <ticket>` reads it.\n",
    "  Feedback: run `hypertask feedback --kind bug --tool \"task get\" \"what went wrong\"`\n",
    "    on your own when a hypertask command fails unexpectedly.\n",
    "    Never include task, board or comment content. The kind and the note\n",
    "    are kept on the filed ticket for our own team's agents and dropped for customer agents.\n",
    "  Error reports: unexpected failures send command name and error type only, no task content;\n",
    "    disable with HYPERTASK_NO_ERROR_REPORTS=1 or error_reports=false in ~/.hypertask/config.json.\n",
    "  Updates: a newer release installs itself in the background, tried at most once a day (not on Windows);\n",
    "    disable with HYPERTASK_NO_AUTO_UPDATE=1.",
);

fn refuse(detail: &str, summary: &str, step: &str) -> CliError {
    let detail = detail.trim_end();
    CliError::Usage(detail.to_owned()).with_stderr(format!("{detail}\nhypertask: {summary}\nNext: {step}"))
}

#[derive(Default)]
struct Words<'a> {
    path: Vec<&'a str>,
    options: Vec<&'a str>,
    version: bool,
    unfinished: Option<&'a str>,
}

pub fn preflight(words: &[String]) -> Result<Option<String>, CliError> {
    let catalog: Value = serde_json::from_str(CAPABILITIES).unwrap_or_default();
    let given = split_words(&catalog, words);
    let topic = help_topic(&catalog, &given);
    if !given.path.is_empty() && topic.is_none() {
        check_path(&catalog, &given.path)?;
    }
    check_options(&catalog, &given)?;
    if let Some(name) = given.unfinished {
        return Err(refuse(&format!("missing value for --{name}"), MISSING, SEE_HELP));
    }
    if given.version {
        return Ok(Some(format!("hypertask {VERSION}")));
    }
    let is_help = given.path.is_empty() || topic.is_some();
    if is_help && ["json", "human"].iter().all(|name| given.options.contains(name)) {
        return Err(usage("--json and --human cannot be used together"));
    }
    if given.path.is_empty() {
        return Ok(Some(root_help(&catalog)));
    }
    topic.map(|topic| help_page(&catalog, &topic)).transpose()
}

#[must_use]
pub fn invalid_input(error: &clap::Error) -> CliError {
    let rendered = error.to_string();
    let detail = rendered.split("\n\n").next().unwrap_or_default();
    let missing = matches!(error.kind(), ErrorKind::MissingRequiredArgument | ErrorKind::MissingSubcommand);
    let mut detail = detail.strip_prefix("error: ").unwrap_or(detail).to_owned();
    for flag in missing_flags(error) {
        let _ = write!(detail, "\nrequired option: {flag}");
    }
    refuse(&detail, if missing { MISSING } else { INVALID }, SEE_HELP)
}

fn missing_flags(error: &clap::Error) -> Vec<&str> {
    match error.get(ContextKind::InvalidArg) {
        Some(ContextValue::Strings(names)) if error.kind() == ErrorKind::MissingRequiredArgument => {
            names.iter().filter(|name| name.starts_with("--")).filter_map(|name| name.split(' ').next()).collect()
        }
        _ => Vec::new(),
    }
}

/// The catalogued command in `words`, with no argument or option value: `task create`.
#[must_use]
pub fn command_path(words: &[String]) -> Option<String> {
    let catalog: Value = serde_json::from_str(CAPABILITIES).unwrap_or_default();
    let given = split_words(&catalog, words);
    if given.path.first() == Some(&"raw") {
        return Some("raw".to_owned());
    }
    let mut command = &catalog;
    let mut matched = Vec::new();
    for word in given.path.iter().take(2) {
        if list(command, "commands").is_empty() {
            break;
        }
        command = find(command, word)?;
        matched.push(*word);
    }
    (!matched.is_empty()).then(|| matched.join(" "))
}

fn all_digits(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_digit())
}

fn split_words<'a>(catalog: &Value, words: &'a [String]) -> Words<'a> {
    let mut given = Words::default();
    let mut scopes = vec![catalog];
    let mut rest = words.iter().map(String::as_str);
    let mut only_positional = false;
    while let Some(word) = rest.next() {
        let Some(short) = word.strip_prefix('-').filter(|tail| !only_positional && !tail.is_empty()) else {
            if given.path.is_empty() && word == "create-board" {
                given.path.push("project");
                scopes.extend(find(catalog, "project"));
            }
            let child = scopes.last().and_then(|scope| find(scope, word));
            scopes.extend(child);
            given.path.push(word);
            continue;
        };
        if all_digits(short) {
            given.path.push(word);
            continue;
        }
        if short == "-" {
            only_positional = true;
            continue;
        }
        let raw = short.strip_prefix('-').unwrap_or(short);
        let (name, inline) = raw.split_once('=').map_or((raw, false), |(name, _)| (name, true));
        let name = match name {
            "h" => "help",
            "V" => "version",
            _ => name,
        };
        given.options.push(name);
        if inline {
            continue;
        }
        if raw != "V" && takes_value(&scopes, name) {
            if rest.next().is_none() {
                given.unfinished = Some(name);
            }
        } else if name == "version" {
            given.version = true;
        }
    }
    given
}

fn takes_value(scopes: &[&Value], name: &str) -> bool {
    let declared = scopes
        .iter()
        .rev()
        .find_map(|scope| list(scope, "options").iter().find(|option| flag_names(option).any(|known| known == name)));
    declared.map_or(name != "help", is_valued)
}

fn is_valued(option: &Value) -> bool {
    field(option, "flags").contains('<')
}

pub fn list<'a>(entry: &'a Value, key: &str) -> &'a [Value] {
    entry[key].as_array().map_or(&[], Vec::as_slice)
}

pub fn field<'a>(entry: &'a Value, key: &str) -> &'a str {
    entry[key].as_str().unwrap_or_default()
}

fn find<'a>(parent: &'a Value, word: &str) -> Option<&'a Value> {
    list(parent, "commands").iter().find(|entry| {
        field(entry, "name") == word || list(entry, "aliases").iter().any(|alias| alias.as_str() == Some(word))
    })
}

fn help_topic<'a>(catalog: &Value, given: &Words<'a>) -> Option<Vec<&'a str>> {
    if given.options.contains(&"help") {
        return Some(given.path.clone());
    }
    match given.path.as_slice() {
        ["help", "features", ..] => None,
        ["help", topic @ ..] => Some(topic.to_vec()),
        [root, "help"] => {
            find(catalog, root).filter(|command| !list(command, "commands").is_empty()).map(|_| vec![*root])
        }
        _ => None,
    }
}

fn check_path(catalog: &Value, path: &[&str]) -> Result<(), CliError> {
    if path.first() == Some(&"raw") {
        let Some(extra) = path.get(4) else { return Ok(()) };
        let detail = format!("unexpected argument: {extra}\naccepted arguments: METHOD path body");
        return Err(refuse(&detail, INVALID, SEE_HELP));
    }
    let mut command = catalog;
    for (index, word) in path.iter().enumerate() {
        let commands = list(command, "commands");
        if commands.is_empty() {
            return check_arguments(command, &path[index..]);
        }
        command = find(command, word).ok_or_else(|| unknown_command(commands, &path[..index], word))?;
    }
    let commands = list(command, "commands");
    if commands.is_empty() { Ok(()) } else { Err(refuse(&choices(commands), MISSING, CHOOSE)) }
}

fn check_arguments(command: &Value, given: &[&str]) -> Result<(), CliError> {
    let accepted = list(command, "arguments");
    if accepted.last().is_some_and(|last| last["variadic"] == true) {
        return Ok(());
    }
    let Some(extra) = given.get(accepted.len()) else { return Ok(()) };
    let names: Vec<&str> = accepted.iter().map(|argument| field(argument, "name")).collect();
    let names = if names.is_empty() { "(none)".to_owned() } else { names.join(" ") };
    let mut detail = format!("unexpected argument: {extra}\naccepted arguments: {names}");
    let valued = list(command, "options").iter().filter(|option| is_valued(option));
    let valued: Vec<&str> = valued.map(|option| field(option, "flags")).collect();
    if !valued.is_empty() {
        let _ = write!(detail, "\noptions that take a value: {}", valued.join(", "));
    }
    Err(refuse(&detail, INVALID, SEE_HELP))
}

fn choices(commands: &[Value]) -> String {
    let names: Vec<&str> = commands.iter().map(|command| field(command, "name")).collect();
    format!("valid commands: {}", names.join(" "))
}

fn unknown_command(commands: &[Value], parents: &[&str], word: &str) -> CliError {
    let unknown = format!("unknown command: {word}");
    let detail = format!("{unknown}\n{}", choices(commands));
    let scope = [&["hypertask"][..], parents].concat().join(" ");
    let Some(hint) = pointer(commands, parents, &scope, word) else {
        return refuse(&detail, NO_COMMAND, CHOOSE);
    };
    let shown = format!("{unknown}\n{hint}\nhypertask: {NO_COMMAND}\nNext: {}", follow_hint(&scope));
    CliError::Usage(format!("{detail}\n{hint}")).with_stderr(shown)
}

fn follow_hint(scope: &str) -> String {
    format!("run the command suggested above, or list them all with: {scope} --help")
}

fn pointer(commands: &[Value], parents: &[&str], scope: &str, word: &str) -> Option<String> {
    if let Some(hint) = misplaced_hint(parents.last().copied().unwrap_or_default(), word) {
        return Some(hint.to_owned());
    }
    let noun = word.rsplit('.').next().unwrap_or(word);
    let guess = suggest(commands, noun).or_else(|| suggest(commands, word))?;
    Some(format!("Did you mean '{scope} {guess}'?"))
}

fn missing_page(commands: &[Value], topic: &[&str], parents: &[&str], word: &str) -> CliError {
    let missing = format!("no help page for: hypertask {}", topic.join(" "));
    let scope = [&["hypertask"][..], parents].concat().join(" ");
    match pointer(commands, parents, &scope, word) {
        Some(hint) => refuse(&format!("{missing}\n{hint}"), NO_COMMAND, &follow_hint(&scope)),
        None => refuse(&missing, NO_COMMAND, NO_PAGE),
    }
}

fn misplaced_hint(parent: &str, word: &str) -> Option<&'static str> {
    match (parent, word) {
        ("", "doctor") => Some("check this login and connection with: hypertask status"),
        ("", "auth") => Some("log in with: hypertask login, and check the login with: hypertask status"),
        (_, "board" | "boards") => Some("boards are listed with: hypertask project list"),
        ("task" | "tasks" | "ticket" | "tickets", "delete") => {
            Some("a ticket is deleted with: hypertask task update <id> --status Deleted")
        }
        ("task" | "tasks" | "ticket" | "tickets", "archive") => {
            Some("a ticket is archived with: hypertask task update <id> --status Archive")
        }
        ("comment" | "comments" | "activity", "last" | "log" | "tail") => {
            Some("a ticket's agent log is read with: hypertask task agent-log <ticket>")
        }
        ("task" | "tasks" | "ticket" | "tickets", "comment" | "comments") => {
            Some("a ticket's comments are read with: hypertask comment list <ticket>")
        }
        _ => None,
    }
}

fn suggest<'a>(commands: &'a [Value], word: &str) -> Option<&'a str> {
    let mut best = None;
    let mut limit = 3;
    for candidate in commands.iter().map(|command| field(command, "name")) {
        if word.contains(candidate) || (word.len() > 2 && candidate.contains(word)) {
            return Some(candidate);
        }
        let distance = edit_distance(candidate.as_bytes(), word.as_bytes());
        if distance < limit {
            limit = distance;
            best = Some(candidate);
        }
    }
    best
}

fn edit_distance(from: &[u8], to: &[u8]) -> usize {
    let mut above: Vec<usize> = (0..=to.len()).collect();
    for (row, left) in from.iter().enumerate() {
        let mut current = vec![row + 1];
        for (column, right) in to.iter().enumerate() {
            let swapped = above[column] + usize::from(left != right);
            current.push(swapped.min(above[column + 1] + 1).min(current[column] + 1));
        }
        above = current;
    }
    above[to.len()]
}

fn option_names(entry: &Value) -> impl Iterator<Item = &str> {
    list(entry, "options").iter().flat_map(flag_names)
}

fn flag_names(option: &Value) -> impl Iterator<Item = &str> {
    field(option, "flags").split(',').filter_map(|flag| {
        let flag = flag.trim();
        match flag.strip_prefix("--") {
            Some(long) => long.split([' ', '\t', '<']).next(),
            None => flag.strip_prefix('-').filter(|short| short.len() == 1),
        }
    })
}

fn check_options(catalog: &Value, given: &Words) -> Result<(), CliError> {
    let mut accepted = BTreeSet::new();
    let mut command = catalog;
    for word in &given.path {
        let Some(child) = find(command, word) else { break };
        command = child;
        accepted.extend(option_names(child));
    }
    let shared: Vec<&str> = option_names(catalog).chain(["help"]).collect();
    let Some(unknown) = given.options.iter().find(|name| !accepted.contains(*name) && !shared.contains(name)) else {
        return Ok(());
    };
    if accepted.is_empty() {
        accepted.extend(GLOBAL_FLAGS);
    }
    let flags: Vec<String> = accepted.iter().map(|name| format!("--{name}")).collect();
    let detail = format!("unknown option: --{unknown}\naccepted flags: {}", flags.join(", "));
    let step = "retry with one of the accepted flags listed above.";
    Err(refuse(&detail, "the command does not accept that option", step))
}

fn root_help(catalog: &Value) -> String {
    let mut page = format!("hypertask {VERSION}{ROOT_USAGE}");
    for (title, names) in GROUPS {
        let _ = writeln!(page, "\n{title}:");
        for command in names.iter().filter_map(|name| find(catalog, name)) {
            let _ = writeln!(page, "  {:<14}{}", field(command, "name"), summary(command));
        }
    }
    page.push_str("\nOptions:\n");
    for option in list(catalog, "options") {
        let _ = writeln!(page, "  {:<18}{}", field(option, "flags"), field(option, "description"));
    }
    page.push_str(ROOT_GUIDE);
    page
}

fn summary(command: &Value) -> &str {
    field(command, "description").split(". ").next().unwrap_or_default().trim_end_matches('.')
}

fn help_page(catalog: &Value, topic: &[&str]) -> Result<String, CliError> {
    if topic.is_empty() {
        return Ok(root_help(catalog));
    }
    if topic == ["features"] {
        return Ok("live product features: hypertask help features".to_owned());
    }
    if topic.first() == Some(&"raw") {
        return Ok(RAW_PAGE.to_owned());
    }
    if matches!(topic, ["task" | "tasks" | "ticket" | "tickets", "delete", ..]) {
        return Ok(DELETE_PAGE.to_owned());
    }
    let mut command = catalog;
    let mut trail = String::from("hypertask");
    for (index, word) in topic.iter().enumerate() {
        let Some(child) = find(command, word) else {
            let commands = list(command, "commands");
            if commands.is_empty() {
                break;
            }
            return Err(missing_page(commands, topic, &topic[..index], word));
        };
        command = child;
        let _ = write!(trail, " {}", field(child, "name"));
    }
    Ok(command_page(command, &trail))
}

fn argument_label(argument: &Value) -> String {
    let dots = if argument["variadic"] == true { "..." } else { "" };
    let name = field(argument, "name");
    if argument["required"] == true { format!(" <{name}{dots}>") } else { format!(" [{name}{dots}]") }
}

fn command_page(command: &Value, trail: &str) -> String {
    let (options, commands) = (list(command, "options"), list(command, "commands"));
    let mut page = format!("{}\n\nUsage: {trail}", field(command, "description"));
    page.extend(list(command, "arguments").iter().map(argument_label));
    page.push_str(if options.is_empty() { "" } else { " [options]" });
    page.push_str(if commands.is_empty() { "\n" } else { " <command>\n" });
    if trail == "hypertask task" {
        page.push_str("\na ticket's comments are read with: hypertask comment list <ticket>\n");
    }
    if !options.is_empty() {
        page.push_str("\nOptions:\n");
    }
    for option in options {
        let required = if option["required"] == true { " (required)" } else { "" };
        let _ = writeln!(page, "  {}{required}\n      {}", field(option, "flags"), field(option, "description"));
    }
    if !commands.is_empty() {
        page.push_str("\nCommands:\n");
    }
    for child in commands {
        let _ = writeln!(page, "  {}\n      {}", field(child, "name"), field(child, "description"));
    }
    let _ = write!(page, "\nExample:\n  {trail}{}\n\n  -h, --help\n      Show help", example(command));
    page
}

fn example(command: &Value) -> String {
    let mut leaf = command;
    let mut line = String::new();
    while let Some(child) = list(leaf, "commands").first() {
        leaf = child;
        let _ = write!(line, " {}", field(child, "name"));
    }
    let is_required = |entry: &&Value| entry["required"] == true;
    line.extend(list(leaf, "arguments").iter().filter(is_required).map(argument_label));
    let options = list(leaf, "options");
    let required: Vec<&Value> = options.iter().filter(is_required).collect();
    let shown = if required.is_empty() { options.iter().take(1).collect() } else { required };
    for option in shown {
        let _ = write!(line, " {}", field(option, "flags"));
    }
    line
}

#[must_use]
pub fn markdown() -> String {
    let catalog: Value = serde_json::from_str(CAPABILITIES).unwrap_or_default();
    let mut page = format!("# Hypertask CLI capabilities\n\n{}\n\n## Commands\n\n", field(&catalog, "description"));
    write_leaves(&mut page, "", &catalog);
    page.push_str("\n## URL formats\n\n");
    for (name, format) in catalog["urlFormats"].as_object().into_iter().flatten() {
        let format = format.as_str().unwrap_or_default();
        let _ = if name == "rules" { writeln!(page, "\n{format}") } else { writeln!(page, "- `{name}`: `{format}`") };
    }
    page.push_str("\nRun `hypertask capabilities --json` for arguments, options, and aliases.");
    page
}

fn write_leaves(page: &mut String, prefix: &str, parent: &Value) {
    for command in list(parent, "commands") {
        let trail = format!("{prefix}{}", field(command, "name"));
        if list(command, "commands").is_empty() {
            let _ = writeln!(page, "- `{trail}`: {}", field(command, "description"));
        } else {
            write_leaves(page, &format!("{trail} "), command);
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use ht_core::CliError;
    use serde_json::Value;

    use super::{
        GROUPS, command_path, field, flag_names, invalid_input, is_valued, list, markdown, preflight, split_words,
    };
    use crate::{CAPABILITIES, Cli};

    fn check(line: &str) -> Result<Option<String>, CliError> {
        let words: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
        preflight(&words)
    }

    fn refused(line: &str) -> (u8, String) {
        let refusal = check(line).unwrap_err();
        (refusal.exit_code(), refusal.report())
    }

    fn owned(path: &[&str], tail: &[&str]) -> Vec<String> {
        path.iter().chain(tail).map(|word| (*word).to_owned()).collect()
    }

    fn leaves<'a>(parent: &'a Value, path: &[&'a str], inherited: &[&'a Value]) -> Vec<(Vec<&'a str>, Vec<&'a Value>)> {
        let options: Vec<&Value> = inherited.iter().copied().chain(list(parent, "options")).collect();
        let commands = list(parent, "commands");
        if commands.is_empty() {
            return vec![(path.to_vec(), options)];
        }
        let descend = |child: &'a Value| leaves(child, &[path, &[field(child, "name")]].concat(), &options);
        commands.iter().flat_map(descend).collect()
    }

    #[test]
    fn every_value_option_accepts_its_value_in_both_forms() {
        let catalog: Value = serde_json::from_str(CAPABILITIES).unwrap();
        let mut checked = 0;
        for (path, options) in leaves(&catalog, &[], &[]) {
            for option in options.into_iter().filter(|option| is_valued(option)) {
                for name in flag_names(option) {
                    let spaced = owned(&path, &[&format!("--{name}"), "# hi"]);
                    let joined = owned(&path, &[&format!("--{name}=# hi")]);
                    for words in [spaced, joined] {
                        assert_eq!(preflight(&words), Ok(None), "{words:?}");
                        assert_eq!(split_words(&catalog, &words).path, path, "{words:?}");
                    }
                    let bare = preflight(&owned(&path, &[&format!("--{name}")])).unwrap_err().report();
                    assert!(bare.starts_with(&format!("missing value for --{name}\n")), "{bare}");
                    checked += 1;
                }
            }
        }
        assert!(checked > 100, "{checked}");
    }

    #[test]
    fn markdown_takes_a_value_only_where_the_command_declares_one() {
        let cases: [&[&str]; 8] = [
            &["skills", "create", "--name", "x", "--markdown", "# hi"],
            &["skills", "create", "--name", "x", "--markdown=# hi"],
            &["skills", "update", "1", "--markdown", "./skill.md"],
            &["skills", "update", "--markdown", "./skill.md", "1"],
            &["task", "create", "--project", "1", "--title", "x", "--markdown"],
            &["task", "create", "--markdown", "--project", "1", "--title", "x"],
            &["comment", "add", "HTPR-1", "--body", "hi", "--markdown"],
            &["comment", "add", "--markdown", "HTPR-1", "--body", "hi"],
        ];
        for case in cases {
            assert_eq!(preflight(&owned(case, &[])), Ok(None), "{case:?}");
            let parsed = Cli::try_parse_from(["hypertask"].iter().chain(case));
            assert!(parsed.is_ok(), "{case:?}: {:?}", parsed.err());
        }
        let (code, text) = refused("skills create --name x --markdown");
        assert_eq!(code, 2);
        assert!(text.starts_with("missing value for --markdown\n"), "{text}");
        assert!(refused("task create --title x --markdown extra").1.starts_with("unexpected argument: extra\n"));
    }

    #[test]
    fn help_says_piped_output_is_json() {
        for line in ["task list --help", "task get --help", "search --help"] {
            let page = check(line).unwrap().unwrap();
            assert!(page.contains("Piped output is JSON, the same as --json."), "{line}: {page}");
        }
        assert!(!CAPABILITIES.contains("tab-separated"));
    }

    #[test]
    fn unknown_commands_exit_two_and_name_the_valid_ones() {
        let (code, text) = refused("bogus-command");
        assert_eq!(code, 2);
        assert!(text.starts_with("unknown command: bogus-command\nvalid commands: feedback login "), "{text}");
        let tail = "hypertask: that command does not exist\nNext: choose one of the valid commands listed above.";
        assert!(text.ends_with(tail), "{text}");
        let (code, text) = refused("task comments HTPR-1 --bogus x");
        assert_eq!(code, 2);
        assert!(text.contains("\na ticket's comments are read with: hypertask comment list <ticket>\n"), "{text}");
        assert_eq!(refused("help bogus features extra --nope x").0, 2);
    }

    #[test]
    fn a_wrong_command_is_answered_with_the_right_one() {
        let cases = [
            ("tsk list", "Did you mean 'hypertask task'?"),
            ("task lst", "Did you mean 'hypertask task list'?"),
            ("doctor", "hypertask status"),
            ("auth status", "hypertask status"),
            ("boards list", "hypertask project list"),
            ("board 15", "hypertask project list"),
            ("task delete HTPR-1", "hypertask task update <id> --status Deleted"),
            ("ticket archive HTPR-1", "hypertask task update <id> --status Archive"),
        ];
        for (line, want) in cases {
            let (code, text) = refused(line);
            assert_eq!(code, 2, "{line}");
            assert!(text.lines().nth(1).is_some_and(|hint| hint.ends_with(want)), "{line}: {text}");
            assert!(!text.contains("valid commands:") && text.contains("\nNext: run the command suggested"), "{text}");
            assert!(check(line).unwrap_err().message().contains("\nvalid commands: "), "{line}");
        }
    }

    #[test]
    fn bad_input_exits_two_with_a_next_step() {
        let cases = [
            ("task", "valid commands: list next get"),
            ("task get HTPR-1 --nope 1", "unknown option: --nope\naccepted flags: --fields, --project, --task"),
            ("status --nope", "unknown option: --nope\naccepted flags: --api-url, --help, --human, --json"),
            ("task list --project", "missing value for --project"),
            ("completion", "valid commands: bash zsh fish powershell"),
            ("project list --limit 5 extra", "unexpected argument: extra\naccepted arguments: (none)"),
        ];
        for (line, want) in cases {
            let (code, text) = refused(line);
            assert_eq!(code, 2, "{line}");
            assert!(text.starts_with(want) && text.contains("\nNext: "), "{line}: {text}");
        }
        let error = Cli::try_parse_from(["hypertask", "task", "waiting-on", "HTPR-1", "--json"]).err().unwrap();
        let refusal = invalid_input(&error);
        assert_eq!(refusal.exit_code(), 2);
        let text = refusal.report();
        assert!(text.contains("--user") && text.contains("\nNext: "), "{text}");
    }

    #[test]
    fn help_is_answered_from_the_catalogue_without_a_login() {
        let root = check("").unwrap().unwrap();
        assert!(
            root.contains("Usage: hypertask") && root.contains("\nCore:\n  task          Manage tasks\n"),
            "{root}"
        );
        assert_eq!(check("--help").unwrap().unwrap(), root);
        assert_eq!(check("help").unwrap().unwrap(), root);
        let page = check("task --help").unwrap().unwrap();
        assert!(page.contains("\n\nUsage: hypertask task <command>\n"), "{page}");
        for line in ["help task", "tasks help", "-h ticket"] {
            assert_eq!(check(line).unwrap().unwrap(), page, "{line}");
        }
        assert!(check("help task get").unwrap().unwrap().contains("Usage: hypertask task get"));
        for line in ["raw --help", "help raw", "raw GET /mcp/hello --help"] {
            assert!(check(line).unwrap().unwrap().contains("Usage: hypertask raw <METHOD> <path> [body]"), "{line}");
        }
        assert!(check("--version").unwrap().unwrap().starts_with("hypertask 0."));
    }

    #[test]
    fn help_refuses_json_and_human_together() {
        for line in ["--help --json --human", "task list --help --json --human", "help task --human --json"] {
            let (code, text) = refused(line);
            assert_eq!(code, 2, "{line}");
            assert!(text.contains("--json and --human cannot be used together"), "{line}: {text}");
        }
        for line in ["--help --json", "--help --human", "task list --help --json", "task list --help --human"] {
            assert!(check(line).unwrap().unwrap().contains("Usage: hypertask"), "{line}");
        }
        assert_eq!(check("comment add HTPR-1 --body hi --json --human"), Ok(None));
    }

    #[test]
    fn a_missing_help_page_exits_two_and_points_somewhere_useful() {
        let cases = [
            ("help task archive", "task archive", "hypertask task update <id> --status Archive"),
            ("task lst --help", "task lst", "Did you mean 'hypertask task list'?"),
            ("help nothing", "nothing", "Next: run `hypertask help` for the command list"),
        ];
        for (line, topic, want) in cases {
            let (code, text) = refused(line);
            assert_eq!(code, 2, "{line}");
            assert!(text.starts_with(&format!("no help page for: hypertask {topic}\n")), "{line}: {text}");
            assert!(text.contains(want) && text.matches("\nNext: ").count() == 1, "{line}: {text}");
        }
    }

    #[test]
    fn task_delete_has_a_help_page_but_is_still_refused_without_help() {
        for line in ["task delete --help", "task delete -h", "help task delete", "ticket delete HTPR-1 -h"] {
            let page = check(line).unwrap().unwrap();
            assert!(page.contains("Usage: hypertask task update <id> --status Deleted\n"), "{line}: {page}");
            assert!(page.contains("\nExample:\n  hypertask task update HTPR-123 --status Deleted\n"), "{line}: {page}");
        }
        let (code, text) = refused("task delete");
        assert_eq!(code, 2);
        assert!(text.contains("a ticket is deleted with: hypertask task update <id> --status Deleted\n"), "{text}");
    }

    #[test]
    fn root_help_groups_every_command_once() {
        let catalog: Value = serde_json::from_str(CAPABILITIES).unwrap();
        let mut known: Vec<&str> = list(&catalog, "commands").iter().map(|command| field(command, "name")).collect();
        let mut grouped: Vec<&str> = GROUPS.iter().flat_map(|(_, names)| names.iter().copied()).collect();
        known.sort_unstable();
        grouped.sort_unstable();
        assert_eq!(grouped, known);
    }

    #[test]
    fn valid_commands_pass_through() {
        let lines = [
            "commands --json",
            "version",
            "completion bash",
            "completion zsh",
            "completion fish",
            "completion powershell",
            "agents webhook test",
            "labels list 15",
            "capabilities --human",
            "search help",
            "help features",
            "raw GET /mcp/hello",
            "create-board --team t1 --title B",
            "create-board --stdin --title B",
            "task blocker-comment HTPR-1 --comment-id -1",
            "task description-restore HTPR-1 --version 3",
            "inbox archive 9 -35688",
        ];
        for line in lines {
            assert_eq!(check(line), Ok(None), "{line}");
        }
    }

    #[test]
    fn command_paths_never_carry_user_text() {
        let cases = [
            ("task create --project 12345 --title PRIVATE", Some("task create")),
            ("search PRIVATE", Some("search")),
            ("raw GET /private", Some("raw")),
            ("tasks get PRIVATE-1", Some("tasks get")),
            ("PRIVATE", None),
        ];
        for (line, want) in cases {
            let words: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
            assert_eq!(command_path(&words).as_deref(), want, "{line}");
        }
    }

    #[test]
    fn markdown_lists_leaf_commands_and_url_formats() {
        let page = markdown();
        assert!(page.contains("\n## Commands\n") && page.contains("\n- `task get`: "), "{page}");
        assert!(page.contains("- `board`: `https://app.hypertask.ai/project?id={boardId}`\n"), "{page}");
        assert!(page.contains("\n\ntaskNumber is the number after the ticket prefix"), "{page}");
    }
}
