use std::fmt::Write;

use clap::builder::StyledStr;
use clap::{Arg, Command, Subcommand};

const BASH: &str = include_str!("completions/hypertask.bash");
const ZSH: &str = include_str!("completions/hypertask.zsh");
const FISH: &str = include_str!("completions/hypertask.fish");
const POWERSHELL: &str = include_str!("completions/hypertask.ps1");

#[derive(Subcommand, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shell {
    #[command(about = "Print the bash script")]
    Bash,
    #[command(about = "Print the zsh script")]
    Zsh,
    #[command(about = "Print the fish script")]
    Fish,
    #[command(about = "Print the PowerShell script")]
    Powershell,
}

struct Entry {
    name: String,
    about: String,
}

struct Node {
    trail: String,
    spellings: Vec<String>,
    subs: Vec<Entry>,
    opts: Vec<Entry>,
    valued: Vec<String>,
}

#[must_use]
pub fn script(shell: Shell, mut root: Command) -> String {
    root.build();
    let mut nodes = Vec::new();
    collect(&root, root.get_name(), Vec::new(), &mut nodes);
    match shell {
        Shell::Bash => bash(&nodes),
        Shell::Zsh => zsh(&nodes),
        Shell::Fish => fish(&nodes),
        Shell::Powershell => powershell(&nodes),
    }
}

fn collect(command: &Command, trail: &str, spellings: Vec<String>, nodes: &mut Vec<Node>) {
    let shown = command.get_subcommands().filter(|child| !child.is_hide_set());
    nodes.push(Node {
        trail: trail.to_owned(),
        spellings,
        subs: shown.map(|child| entry(child.get_name(), child.get_about())).collect(),
        opts: command.get_arguments().filter(|arg| !arg.is_hide_set()).filter_map(option_entry).collect(),
        valued: command.get_arguments().filter(|arg| arg.get_action().takes_values()).flat_map(long_flags).collect(),
    });
    for child in command.get_subcommands() {
        let names = std::iter::once(child.get_name()).chain(child.get_all_aliases());
        let spellings = names.map(|name| format!("{trail} {name}")).collect();
        collect(child, &format!("{trail} {}", child.get_name()), spellings, nodes);
    }
}

fn option_entry(arg: &Arg) -> Option<Entry> {
    arg.get_long().map(|long| entry(&format!("--{long}"), arg.get_help()))
}

fn entry(name: &str, about: Option<&StyledStr>) -> Entry {
    let about = about.map_or_else(String::new, ToString::to_string);
    Entry { name: name.to_owned(), about: about.lines().next().unwrap_or_default().to_owned() }
}
pub fn long_flags(arg: &Arg) -> Vec<String> {
    let aliases = arg.get_all_aliases().unwrap_or_default();
    arg.get_long().into_iter().chain(aliases).map(|long| format!("--{long}")).collect()
}

fn posix_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn fish_quote(text: &str) -> String {
    format!("'{}'", text.replace('\\', r"\\").replace('\'', r"\'"))
}

fn powershell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn joined(items: impl Iterator<Item = String>, separator: &str) -> String {
    items.collect::<Vec<_>>().join(separator)
}

fn bash(nodes: &[Node]) -> String {
    let names = |entries: &[Entry]| joined(entries.iter().map(|entry| entry.name.clone()), " ");
    let row = |node: &Node| {
        format!("subs='{}' opts='{}' valued='{}'", names(&node.subs), names(&node.opts), node.valued.join(" "))
    };
    format!("{}\n{BASH}", posix_functions(nodes, row))
}

fn zsh(nodes: &[Node]) -> String {
    let described = |entries: &[Entry]| {
        joined(entries.iter().map(|entry| posix_quote(&format!("{}:{}", entry.name, entry.about))), " ")
    };
    let row = |node: &Node| {
        let (subs, opts) = (described(&node.subs), described(&node.opts));
        format!("subs=({subs}) opts=({opts}) valued=({})", node.valued.join(" "))
    };
    format!("#compdef hypertask\n\n{}\n{ZSH}", posix_functions(nodes, row))
}

fn posix_functions(nodes: &[Node], row: impl Fn(&Node) -> String) -> String {
    let mut out = String::from("_hypertask_table() {\n    case \"$1\" in\n");
    for node in nodes {
        let _ = writeln!(out, "        '{}') {} ;;", node.trail, row(node));
    }
    out.push_str("    esac\n}\n\n_hypertask_next() {\n    case \"$1\" in\n");
    for node in nodes.iter().filter(|node| !node.spellings.is_empty()) {
        let spellings = joined(node.spellings.iter().map(|spelling| posix_quote(spelling)), "|");
        let _ = writeln!(out, "        {spellings}) at='{}' ;;", node.trail);
    }
    out.push_str("        *) return 1 ;;\n    esac\n}\n");
    out
}

fn fish(nodes: &[Node]) -> String {
    let described = |entries: &[Entry]| {
        joined(entries.iter().map(|entry| fish_quote(&format!("{}\t{}", entry.name, entry.about))), " ")
    };
    let mut out = String::from("function __hypertask_table --no-scope-shadowing\n    switch \"$argv[1]\"\n");
    for node in nodes {
        let _ = writeln!(out, "        case '{}'", node.trail);
        let _ = writeln!(out, "            set subs {}", described(&node.subs));
        let _ = writeln!(out, "            set opts {}", described(&node.opts));
        let _ = writeln!(out, "            set valued {}", node.valued.join(" "));
    }
    out.push_str("    end\nend\n\nfunction __hypertask_next --no-scope-shadowing\n    switch \"$argv[1]\"\n");
    for node in nodes.iter().filter(|node| !node.spellings.is_empty()) {
        let spellings = joined(node.spellings.iter().map(|spelling| fish_quote(spelling)), " ");
        let _ = writeln!(out, "        case {spellings}\n            set at '{}'", node.trail);
    }
    out.push_str("        case '*'\n            return 1\n    end\n    return 0\nend\n\n");
    out.push_str(FISH);
    out
}

fn powershell(nodes: &[Node]) -> String {
    let described = |entries: &[Entry]| {
        joined(entries.iter().map(|entry| powershell_quote(&format!("{}\t{}", entry.name, entry.about))), ", ")
    };
    let mut out = String::from("function __hypertask_table([string]$at) {\n    switch -CaseSensitive ($at) {\n");
    for node in nodes {
        let (subs, opts) = (described(&node.subs), described(&node.opts));
        let valued = joined(node.valued.iter().map(|flag| powershell_quote(flag)), ", ");
        let table = format!("@{{ Subs = @({subs}); Opts = @({opts}); Valued = @({valued}) }}");
        let _ = writeln!(out, "        '{}' {{ return {table} }}", node.trail);
    }
    out.push_str("    }\n}\n\nfunction __hypertask_next([string]$trail) {\n    switch -CaseSensitive ($trail) {\n");
    for node in nodes {
        for spelling in &node.spellings {
            let _ = writeln!(out, "        {} {{ return '{}' }}", powershell_quote(spelling), node.trail);
        }
    }
    out.push_str("    }\n}\n\n");
    out.push_str(POWERSHELL);
    out
}

#[cfg(test)]
mod tests {
    use clap::{Arg, Command, CommandFactory};

    use super::{Shell, script};
    use crate::Cli;

    const SHELLS: [Shell; 4] = [Shell::Bash, Shell::Zsh, Shell::Fish, Shell::Powershell];

    #[test]
    fn every_script_lists_the_real_commands_and_flags() {
        let hooks = [
            "complete -o bashdefault -o default -F _hypertask hypertask",
            "#compdef hypertask",
            "complete -c hypertask -f -a '(__hypertask_complete)'",
            "Register-ArgumentCompleter -Native -CommandName hypertask",
        ];
        for (shell, hook) in SHELLS.into_iter().zip(hooks) {
            let text = script(shell, Cli::command());
            assert!(text.contains(hook), "{shell:?}");
            for word in ["task", "project", "comment", "completion", "--project", "--idempotency-key", "--markdown"] {
                assert!(text.contains(word), "{shell:?} lacks {word}");
            }
        }
    }

    #[test]
    fn a_new_command_reaches_every_script() {
        for shell in SHELLS {
            let flag = Arg::new("glow").long("glow").value_name("n").help("It's lit");
            let extra = Command::new("sparkle").alias("shine").about("Make it 'shine'").arg(flag);
            let text = script(shell, Cli::command().subcommand(extra));
            for word in ["sparkle", "'hypertask shine'", "--glow"] {
                assert!(text.contains(word), "{shell:?} lacks {word}");
            }
        }
    }

    #[test]
    fn aliases_lead_to_the_command_and_hidden_commands_are_not_offered() {
        let text = script(Shell::Bash, Cli::command());
        assert!(text.contains("'hypertask task'|'hypertask tasks'|"), "{text}");
        let root = text.lines().find(|line| line.trim_start().starts_with("'hypertask')")).unwrap();
        assert!(root.contains(" completion ") && !root.contains(" raw "), "{root}");
    }

    #[test]
    fn descriptions_are_escaped_for_the_shell() {
        let root = || Command::new("hypertask").subcommand(Command::new("x").about("it's a \\ test"));
        assert!(script(Shell::Zsh, root()).contains(r"'x:it'\''s a \ test'"));
        assert!(script(Shell::Fish, root()).contains("'x\tit\\'s a \\\\ test'"));
        assert!(script(Shell::Powershell, root()).contains("'x\tit''s a \\ test'"));
    }
}
