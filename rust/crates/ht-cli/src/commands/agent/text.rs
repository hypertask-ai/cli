#[must_use]
pub fn bounded_text(value: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for character in value.chars() {
        let code = u32::from(character);
        if code <= 0x20 || (0x7f..=0x9f).contains(&code) || code == 0x2028 || code == 0x2029 {
            pending_space = !out.is_empty();
            continue;
        }
        let width = character.len_utf8();
        if pending_space {
            if out.len() + 1 + width > limit {
                break;
            }
            out.push(' ');
            pending_space = false;
        }
        if out.len() + width > limit {
            break;
        }
        out.push(character);
    }
    out
}

#[must_use]
pub fn addresses_agent(html: &str, agent_id: &str, agent_name: &str) -> bool {
    let mut remaining = html;
    while let Some(start) = remaining.find("<span") {
        remaining = &remaining[start..];
        let Some(end) = remaining.find('>') else { return false };
        let chip = &remaining[..=end];
        let mentioned = match attribute(chip, "data-label").and_then(|label| label.strip_prefix("agent-")) {
            Some(id) => id == agent_id,
            None => !agent_name.is_empty() && attribute(chip, "data-id") == Some(agent_name),
        };
        if mentioned && attribute(chip, "data-type") == Some("mention") {
            return true;
        }
        remaining = &remaining[end + 1..];
    }
    false
}

fn space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let skip_space = |mut index: usize| {
        while index < bytes.len() && space(bytes[index]) {
            index += 1;
        }
        index
    };
    let mut index = 0;
    while index < bytes.len() {
        index = skip_space(index);
        if index >= bytes.len() || bytes[index] == b'>' {
            return None;
        }
        let name_start = index;
        while index < bytes.len() && !space(bytes[index]) && !matches!(bytes[index], b'=' | b'>' | b'/') {
            index += 1;
        }
        if index == name_start {
            index += 1;
            continue;
        }
        let attribute_name = &bytes[name_start..index];
        index = skip_space(index);
        if index >= bytes.len() || bytes[index] != b'=' {
            continue;
        }
        index = skip_space(index + 1);
        if index >= bytes.len() || !matches!(bytes[index], b'"' | b'\'') {
            continue;
        }
        let quote = bytes[index];
        let value_start = index + 1;
        let length = bytes[value_start..].iter().position(|&byte| byte == quote)?;
        index = value_start + length + 1;
        if attribute_name == name.as_bytes() {
            return tag.get(value_start..value_start + length);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{addresses_agent, bounded_text};

    #[test]
    fn bounded_text_produces_one_safe_line() {
        assert_eq!(bounded_text(" \nhello\tworld\x1b[31m\x7f! ", 100), "hello world [31m !");
        assert_eq!(bounded_text("éééé", 7), "ééé");
        assert_eq!(bounded_text("a\u{2028}b\u{85}c", 100), "a b c");
        assert_eq!(bounded_text("ab cd", 3), "ab");
    }

    #[test]
    fn mention_matching_only_accepts_exact_mention_identifiers() {
        let yes = [
            "<p><span data-type=\"mention\" data-id=\"Dev\" data-label=\"agent-agent-1\">@Dev</span></p>",
            "<span data-type='mention' data-label='agent-agent-1'>@Dev</span>",
            "<span data-type=\"mention\" data-id=\"Dev\">@Dev</span>",
        ];
        let no = [
            "<p>agent-1 without a mention chip</p>",
            "<span data-type=\"mention\" data-id=\"Other\" data-label=\"agent-agent-10\">@Other</span>",
            "<span data-type=\"mention\" data-id=\"Dev\" data-label=\"agent-agent-10\">@Dev</span>",
            "<span data-type=\"mention\" data-other=\"agent-1\" data-id=\"Other\">@Other</span>",
            "<span xdata-type=\"mention\" data-label=\"agent-agent-1\">@Other</span>",
            "<span data-type=\"mention\" xdata-label=\"agent-agent-1\" data-id=\"Other\">@Other</span>",
            "<span title=\"data-label='agent-agent-1'\" data-type=\"mention\" data-id=\"Other\">@Other</span>",
            "<span data-type=\"mention\" data-label=\"agent-agent-1",
        ];
        assert!(yes.iter().all(|html| addresses_agent(html, "agent-1", "Dev")));
        assert!(no.iter().all(|html| !addresses_agent(html, "agent-1", "Dev")), "{no:?}");
        assert!(!addresses_agent("<span data-type=\"mention\" data-id=\"\">@</span>", "agent-1", ""));
    }
}
