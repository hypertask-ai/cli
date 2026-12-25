use ht_core::{CliError, Method, guard};

use super::usage;

const BLOCK_TAGS: [&str; 6] = ["p", "ul", "ol", "h2", "blockquote", "pre"];
const WHITESPACE: [char; 4] = [' ', '\t', '\r', '\n'];
const WRAPPED_NOTICE: &str = "Notice: wrapped bare text in HTML paragraph tags.";
const IMPROVE_COMMANDS: &str = "improve-readability, fix-spelling, summarize, make-shorter, translate:<language>";

pub fn normalize(input: &str) -> (String, bool) {
    let trimmed = input.trim_matches(WHITESPACE);
    if starts_with_block_tag(trimmed) {
        return (trimmed.to_owned(), false);
    }
    let bytes = trimmed.as_bytes();
    let mut html = String::new();
    let (mut start, mut index) = (0, 0);
    while index < bytes.len() {
        if let Some(end) = blank_line_end(bytes, index) {
            push_paragraph(&mut html, &trimmed[start..index]);
            start = end;
            index = end;
        } else {
            index += 1;
        }
    }
    push_paragraph(&mut html, &trimmed[start..]);
    if html.is_empty() {
        html.push_str("<p></p>");
    }
    (html, true)
}

pub fn html_or_markdown(text: &str, markdown: bool) -> String {
    if markdown {
        return text.to_owned();
    }
    let (html, wrapped) = normalize(text);
    if wrapped {
        guard::check(Method::Post, "/mcp/comments");
        eprintln!("{WRAPPED_NOTICE}");
    }
    html
}

fn starts_with_block_tag(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 3 || bytes[0] != b'<' {
        return false;
    }
    BLOCK_TAGS.iter().any(|tag| {
        let end = tag.len() + 1;
        bytes.len() > end
            && bytes[1..end].eq_ignore_ascii_case(tag.as_bytes())
            && (bytes[end] == b'>' || bytes[end].is_ascii_whitespace())
    })
}

fn blank_line_end(bytes: &[u8], index: usize) -> Option<usize> {
    if bytes[index] != b'\n' {
        return None;
    }
    let mut cursor = index + 1;
    while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t' | b'\r') {
        cursor += 1;
    }
    (cursor < bytes.len() && bytes[cursor] == b'\n').then_some(cursor + 1)
}

fn push_paragraph(html: &mut String, input: &str) {
    let paragraph = input.trim_matches(WHITESPACE);
    if !paragraph.is_empty() {
        html.push_str("<p>");
        html.push_str(paragraph);
        html.push_str("</p>");
    }
}

pub fn improve_command(value: &str) -> Result<String, CliError> {
    let fixed = match value {
        "improve-readability" => Some("ImproveReadability"),
        "fix-spelling" => Some("FixSpellingAndGrammar"),
        "summarize" => Some("Summarize"),
        "make-shorter" => Some("MakeShorter"),
        _ => None,
    };
    if let Some(command) = fixed {
        return Ok(command.to_owned());
    }
    let prefix = "translate:";
    let language = value
        .get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &value[prefix.len()..])
        .filter(|language| valid_language(language));
    language
        .map(translation)
        .ok_or_else(|| usage(format!("invalid improve command: {value}; valid improve commands: {IMPROVE_COMMANDS}")))
}

fn valid_language(language: &str) -> bool {
    let mut chars = language.chars();
    language.len() <= 40
        && chars.next().is_some_and(|first| first.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphabetic() || c == ' ' || c == '-')
}

fn translation(language: &str) -> String {
    let mut out = String::from("Translate:");
    let mut capitalize = true;
    for c in language.chars() {
        out.push(if capitalize { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() });
        capitalize = c == ' ' || c == '-';
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{improve_command, normalize};

    #[test]
    fn bare_text_becomes_paragraphs_and_block_html_stays() {
        let wrapped = normalize(" First paragraph\r\n \r\nSecond paragraph ");
        assert_eq!(wrapped, ("<p>First paragraph</p><p>Second paragraph</p>".to_owned(), true));
        for tag in ["p", "ul", "ol", "h2", "blockquote", "pre"] {
            let html = format!("  <{tag} class=\"x\">Already HTML</{tag}>  ");
            assert_eq!(normalize(&html), (html.trim().to_owned(), false), "{tag}");
        }
        assert_eq!(normalize("<strong>Important</strong>").0, "<p><strong>Important</strong></p>");
        assert_eq!(normalize("   ").0, "<p></p>");
    }

    #[test]
    fn improve_commands_reject_typos_and_keep_translations() {
        assert_eq!(improve_command("summarize").unwrap(), "Summarize");
        assert_eq!(improve_command("translate:brazilian portuguese").unwrap(), "Translate:Brazilian Portuguese");
        assert_eq!(improve_command("TRANSLATE:german").unwrap(), "Translate:German");
        for bad in ["summarise", "translate:", "translate:German!", "translate:1x"] {
            assert_eq!(improve_command(bad).unwrap_err().exit_code(), 2, "{bad}");
        }
    }
}
