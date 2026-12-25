const TAGS: [&str; 45] = [
    "a",
    "b",
    "blockquote",
    "br",
    "code",
    "col",
    "colgroup",
    "del",
    "details",
    "div",
    "em",
    "figcaption",
    "figure",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "i",
    "iframe",
    "img",
    "input",
    "label",
    "li",
    "mark",
    "ol",
    "p",
    "pre",
    "s",
    "section",
    "span",
    "strong",
    "sub",
    "summary",
    "sup",
    "table",
    "tbody",
    "td",
    "th",
    "thead",
    "tr",
    "u",
    "ul",
];
const LONGEST_ENTITY: usize = 10;

struct Tag<'a> {
    name: String,
    closes: bool,
    attributes: &'a str,
}

/// Turns ticket and comment HTML into readable text. Text without HTML keeps its own line breaks.
#[must_use]
pub fn plain_text(source: &str) -> String {
    let is_markup = source.match_indices('<').any(|(at, _)| parse_tag(&source[at..]).is_some());
    let mut page = Page { verbatim: usize::from(!is_markup), ..Page::default() };
    let mut rest = source;
    while let Some(next) = rest.chars().next() {
        if let Some((tag, after)) = parse_tag(rest) {
            page.tag(&tag);
            rest = after;
        } else if let Some((decoded, after)) = parse_entity(rest) {
            page.push(decoded);
            rest = after;
        } else {
            page.push(next);
            rest = &rest[next.len_utf8()..];
        }
    }
    page.finish()
}

fn parse_tag(text: &str) -> Option<(Tag<'_>, &str)> {
    let body = text.strip_prefix('<')?;
    if let Some(comment) = body.strip_prefix("!--") {
        let (_, after) = comment.split_once("-->")?;
        return Some((Tag { name: String::new(), closes: false, attributes: "" }, after));
    }
    let (closes, body) = body.strip_prefix('/').map_or((false, body), |body| (true, body));
    let length = body.bytes().take_while(u8::is_ascii_alphanumeric).count();
    let name = body[..length].to_ascii_lowercase();
    let inner = &body[length..];
    if !TAGS.contains(&name.as_str()) || !inner.starts_with([' ', '\t', '\r', '\n', '/', '>']) {
        return None;
    }
    let mut quote = None;
    let end = inner.find(|c| {
        if let Some(open) = quote {
            quote = Some(open).filter(|open| *open != c);
            return false;
        }
        quote = Some(c).filter(|c| matches!(c, '"' | '\''));
        c == '>'
    })?;
    Some((Tag { name, closes, attributes: &inner[..end] }, &inner[end + 1..]))
}

fn parse_entity(text: &str) -> Option<(char, &str)> {
    let body = text.strip_prefix('&')?;
    let end = body.bytes().take(LONGEST_ENTITY).position(|byte| byte == b';')?;
    let decoded = match &body[..end] {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "hellip" => '…',
        "mdash" => '—',
        "ndash" => '–',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "bull" => '•',
        "rarr" => '→',
        name => {
            let number = name.strip_prefix('#')?;
            let hex = number.strip_prefix(['x', 'X']);
            let code = hex.map_or_else(|| number.parse(), |hex| u32::from_str_radix(hex, 16)).ok()?;
            char::from_u32(code)?
        }
    };
    Some((decoded, &body[end + 1..]))
}

fn attribute(tag: &Tag<'_>, name: &str) -> Option<String> {
    let (_, after) = tag.attributes.split_once(&format!(" {name}=\""))?;
    after.split_once('"').map(|(value, _)| value.replace("&amp;", "&"))
}

#[derive(Default)]
struct Page {
    out: String,
    breaks: usize,
    is_spaced: bool,
    bullet: Option<String>,
    lists: Vec<Option<usize>>,
    verbatim: usize,
    link: Option<(String, usize)>,
}

impl Page {
    fn push(&mut self, next: char) {
        let next = if next.is_control() && !next.is_whitespace() { ' ' } else { next };
        if self.verbatim == 0 && next.is_whitespace() {
            self.is_spaced = true;
            return;
        }
        self.flush();
        self.out.push(if next.is_control() && next != '\n' { ' ' } else { next });
    }

    fn flush(&mut self) {
        let starts_line = self.breaks > 0;
        if !self.out.is_empty() {
            self.out.extend(std::iter::repeat_n('\n', self.breaks));
        }
        if let Some(bullet) = self.bullet.take() {
            self.out.push_str(&bullet);
        } else if starts_line {
            self.out.extend(std::iter::repeat_n("  ", self.lists.len()));
        } else if self.is_spaced && !self.out.is_empty() {
            self.out.push(' ');
        }
        self.breaks = 0;
        self.is_spaced = false;
    }

    fn end_line(&mut self, breaks: usize) {
        self.breaks = self.breaks.max(breaks);
    }

    fn end_block(&mut self) {
        self.end_line(if self.lists.is_empty() { 2 } else { 1 });
    }

    fn tag(&mut self, tag: &Tag<'_>) {
        match tag.name.as_str() {
            "li" if !tag.closes => self.item(attribute(tag, "data-checked").as_deref()),
            "br" => self.breaks = (self.breaks + 1).min(2),
            "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" | "table" | "figure" => self.end_block(),
            "li" | "div" | "tr" | "hr" | "details" | "summary" | "section" | "figcaption" => self.end_line(1),
            "td" | "th" => self.is_spaced = true,
            "pre" => {
                self.end_block();
                self.verbatim = if tag.closes { self.verbatim.saturating_sub(1) } else { self.verbatim + 1 };
            }
            "ul" | "ol" if tag.closes => {
                self.lists.pop();
                self.end_block();
            }
            "ul" | "ol" => {
                self.end_block();
                self.lists.push((tag.name == "ol").then_some(0));
            }
            "a" if tag.closes => self.end_link(),
            "a" => self.link = attribute(tag, "href").map(|href| (href, self.out.len())),
            "img" => self.image(attribute(tag, "src")),
            _ => {}
        }
    }

    fn item(&mut self, checked: Option<&str>) {
        self.end_line(1);
        let indent = "  ".repeat(self.lists.len().saturating_sub(1));
        let marker = match (self.lists.last_mut(), checked) {
            (_, Some("true")) => "[x]".to_owned(),
            (_, Some(_)) => "[ ]".to_owned(),
            (Some(Some(count)), None) => {
                *count += 1;
                format!("{count}.")
            }
            _ => "-".to_owned(),
        };
        self.bullet = Some(format!("{indent}{marker} "));
    }

    fn end_link(&mut self) {
        let Some((href, start)) = self.link.take() else { return };
        let label = self.out.get(start..).unwrap_or_default();
        if href.starts_with("http") && !label.contains(href.trim_end_matches('/')) {
            self.write(&format!(" ({href})"));
        }
    }

    fn image(&mut self, source: Option<String>) {
        self.flush();
        let source = source.filter(|source| source.starts_with("http"));
        self.write(&source.map_or_else(|| "[image]".to_owned(), |source| format!("[image: {source}]")));
    }

    fn write(&mut self, text: &str) {
        self.out.extend(text.chars().filter(|c| !c.is_control()));
    }

    fn finish(self) -> String {
        let lines: Vec<&str> = self.out.trim_matches('\n').lines().map(str::trim_end).collect();
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::plain_text;

    #[test]
    fn ticket_html_becomes_readable_text() {
        let source = concat!(
            "<h2>Problem</h2>\n<ul>\n<li><p>Tom &amp; Jerry</p></li>\n<li><p>say &quot;hi&quot;</p>",
            "<ol><li>one</li><li>two</li></ol></li>\n</ul><p>First<br>second &lt;id&gt; <strong>bold</strong></p>",
        );
        let want = "Problem\n\n- Tom & Jerry\n- say \"hi\"\n  1. one\n  2. two\n\nFirst\nsecond <id> bold";
        assert_eq!(plain_text(source), want);
    }

    #[test]
    fn links_images_code_and_checkboxes_keep_their_meaning() {
        let link = concat!(
            r#"<p><a class="x" href="https://x.test/?a=1&amp;b=2">docs</a> and "#,
            r#"<a href="https://y.test/">https://y.test</a></p>"#,
        );
        assert_eq!(plain_text(link), "docs (https://x.test/?a=1&b=2) and https://y.test");
        assert_eq!(plain_text(r#"<img alt="a > b" src="https://x.test/a.png">"#), "[image: https://x.test/a.png]");
        assert_eq!(plain_text("<pre><code>if a {\n    b\n}</code></pre><p>end</p>"), "if a {\n    b\n}\n\nend");
        let boxes =
            r#"<ul data-type="taskList"><li data-checked="true">done</li><li data-checked="false">open</li></ul>"#;
        assert_eq!(plain_text(boxes), "[x] done\n[ ] open");
    }

    #[test]
    fn text_that_is_not_html_is_kept() {
        assert_eq!(plain_text("a < b\n\n  use <id> & <button>"), "a < b\n\n  use <id> & <button>");
        assert_eq!(plain_text("AT&T &bogus; &#39;x&#x27;"), "AT&T &bogus; 'x'");
        assert_eq!(plain_text("&amp;lt;p&amp;gt;"), "&lt;p&gt;");
        assert_eq!(plain_text("<p>red\u{1b}[31m</p>"), "red [31m");
        assert_eq!(plain_text(""), "");
    }
}
