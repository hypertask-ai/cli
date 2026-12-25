mod html;
mod table;
mod views;

use std::io::IsTerminal;

use serde_json::Value;

use table::{Screen, terminal_width};

const AGENT_MARKERS: [&str; 6] =
    ["AI_AGENT", "ANTIGRAVITY_AGENT", "CLAUDECODE", "CODEX_CI", "CURSOR_AGENT", "GEMINI_CLI"];

/// Whether plain `hypertask ...` should print readable text: a person is at the terminal, not an agent or a script.
#[must_use]
pub fn is_for_a_person(is_terminal: bool, env: &dyn Fn(&str) -> Option<String>) -> bool {
    let is = |name: &str, value: &str| env(name).is_some_and(|found| found == value);
    let is_agent = AGENT_MARKERS.iter().any(|name| env(name).is_some_and(|value| !value.is_empty()));
    is_terminal && !is_agent && !is("HYPERTASK_OUTPUT", "json") && !is("TERM", "dumb")
}

#[must_use]
pub fn is_a_person_here() -> bool {
    is_for_a_person(std::io::stdout().is_terminal(), &variable)
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

#[must_use]
pub fn present(text: String, body: Option<&str>, human: bool) -> String {
    if human {
        let is_terminal = std::io::stdout().is_terminal();
        let measured = if is_terminal { terminal_width() } else { None };
        return views::format(&text, &Screen::new(is_terminal, &variable, measured));
    }
    match body {
        Some(body) if same_document(&text, body) => body.to_owned(),
        _ => text,
    }
}

fn same_document(text: &str, body: &str) -> bool {
    let parse = |raw: &str| serde_json::from_str::<Value>(raw).ok();
    parse(text).is_some_and(|printed| parse(body) == Some(printed))
}

#[cfg(test)]
mod tests {
    use super::{is_for_a_person, present};

    #[test]
    fn an_unchanged_reply_is_printed_byte_for_byte() {
        let body = r#"{"success": true, "text": "r\u00e9sum\u00e9"}"#;
        let printed = r#"{"success":true,"text":"résumé"}"#;
        assert_eq!(present(printed.to_owned(), Some(body), false), body);
        assert_eq!(present("{}".to_owned(), Some(body), false), "{}");
        assert_eq!(present(printed.to_owned(), None, false), printed);
        assert_eq!(present(printed.to_owned(), Some(body), true), "success: true\ntext: résumé");
    }

    #[test]
    fn only_a_person_at_a_terminal_gets_readable_text_by_default() {
        let shows = |is_terminal: bool, name: &'static str, value: &'static str| {
            is_for_a_person(is_terminal, &move |asked: &str| (asked == name).then(|| value.to_owned()))
        };
        assert!(shows(true, "TERM", "xterm-256color") && shows(true, "HYPERTASK_OUTPUT", ""));
        assert!(!shows(false, "TERM", "xterm-256color"));
        for (name, value) in [("HYPERTASK_OUTPUT", "json"), ("TERM", "dumb"), ("CLAUDECODE", "1"), ("CODEX_CI", "1")] {
            assert!(!shows(true, name, value), "{name}");
        }
    }
}
