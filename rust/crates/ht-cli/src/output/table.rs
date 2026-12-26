use std::fs::File;
use std::process::{Command, Stdio};

const DEFAULT_WIDTH: usize = 100;
const NARROWEST: usize = 40;
const NARROWEST_COLUMN: usize = 12;
const GUTTER: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    Plain,
    Dim,
    Bold,
    Accent,
}

/// Where readable text goes: whether it is a terminal, whether it takes colour, and how wide it is.
pub struct Screen {
    pub is_terminal: bool,
    pub has_color: bool,
    pub width: usize,
}

impl Screen {
    #[must_use]
    pub fn new(is_terminal: bool, env: &dyn Fn(&str) -> Option<String>, measured: Option<usize>) -> Self {
        let is = |name: &str, value: &str| env(name).is_some_and(|found| found == value);
        let refuses_color = env("NO_COLOR").is_some_and(|value| !value.is_empty());
        let has_color = is_terminal && !cfg!(windows) && !refuses_color && !is("CLICOLOR", "0") && !is("TERM", "dumb");
        let columns = env("COLUMNS").and_then(|columns| columns.parse().ok()).or(measured);
        let width = columns.filter(|width| *width > 0).unwrap_or(DEFAULT_WIDTH).max(NARROWEST);
        Self { is_terminal, has_color, width }
    }

    #[must_use]
    pub fn paint(&self, ink: Ink, text: &str) -> String {
        let code = match ink {
            Ink::Plain => return text.to_owned(),
            Ink::Dim => "2",
            Ink::Bold => "1",
            Ink::Accent => "36",
        };
        if self.has_color && !text.is_empty() { format!("\x1b[{code}m{text}\x1b[0m") } else { text.to_owned() }
    }
}

/// The terminal's width from `stty`, because the standard library cannot ask for it.
#[must_use]
pub fn terminal_width() -> Option<usize> {
    let terminal = File::open("/dev/tty").ok()?;
    let reply = Command::new("stty").arg("size").stdin(terminal).stderr(Stdio::null()).output().ok()?;
    String::from_utf8(reply.stdout).ok()?.split_whitespace().nth(1)?.parse().ok()
}

pub struct Column {
    pub name: String,
    pub ink: Ink,
    pub shrinks: bool,
    pub cells: Vec<String>,
}

impl Column {
    fn width(&self) -> usize {
        self.cells.iter().map(|cell| width(cell)).fold(width(&self.name), usize::max)
    }
}

fn total(widths: &[usize]) -> usize {
    widths.iter().sum::<usize>() + GUTTER * widths.len().saturating_sub(1)
}

#[must_use]
pub fn fits(columns: &[Column], room: usize) -> bool {
    total(&columns.iter().map(Column::width).collect::<Vec<_>>()) <= room
}

/// Aligned columns, one row per line. Only columns that shrink are cut to fit the screen.
#[must_use]
pub fn table(columns: &[Column], screen: &Screen) -> Vec<String> {
    let mut widths: Vec<usize> = columns.iter().map(Column::width).collect();
    while total(&widths) > screen.width {
        let shrinkable = columns.iter().zip(widths.iter_mut()).filter(|(column, _)| column.shrinks);
        let widest = shrinkable.map(|(_, width)| width).max_by_key(|width| **width);
        let Some(widest) = widest.filter(|width| **width > NARROWEST_COLUMN) else { break };
        *widest -= 1;
    }
    let rows = columns.first().map_or(0, |column| column.cells.len());
    let header: Vec<_> = columns.iter().map(|column| (Ink::Dim, column.name.as_str())).collect();
    let cells = |row: usize| columns.iter().map(move |column| (column.ink, column.cells[row].as_str()));
    let body = (0..rows).map(|row| cells(row).collect::<Vec<_>>());
    std::iter::once(header).chain(body).map(|cells| line(cells, &widths, screen)).collect()
}

fn line(cells: Vec<(Ink, &str)>, widths: &[usize], screen: &Screen) -> String {
    let mut out = String::new();
    let mut gap = 0;
    for ((ink, cell), room) in cells.into_iter().zip(widths) {
        let shown = truncate(cell, *room);
        if !shown.is_empty() {
            out.extend(std::iter::repeat_n(' ', gap));
            out.push_str(&screen.paint(ink, &shown));
            gap = 0;
        }
        gap += room.saturating_sub(width(&shown)) + GUTTER;
    }
    out
}

#[must_use]
pub fn truncate(text: &str, room: usize) -> String {
    if width(text) <= room {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut used = 1;
    for next in text.chars() {
        used += char_width(next);
        if used > room {
            break;
        }
        out.push(next);
    }
    out.truncate(out.trim_end().len());
    out.push('…');
    out
}

#[must_use]
pub fn width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

fn char_width(c: char) -> usize {
    match c {
        '\u{300}'..='\u{36F}' | '\u{200B}'..='\u{200F}' | '\u{20D0}'..='\u{20FF}' | '\u{FE00}'..='\u{FE0F}' => 0,
        '\u{1100}'..='\u{115F}'
        | '\u{2705}'
        | '\u{2728}'
        | '\u{274C}'
        | '\u{2B50}'
        | '\u{2E80}'..='\u{A4CF}'
        | '\u{AC00}'..='\u{D7A3}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{FE30}'..='\u{FE6F}'
        | '\u{FF00}'..='\u{FF60}'
        | '\u{FFE0}'..='\u{FFE6}'
        | '\u{1F300}'..='\u{1F64F}'
        | '\u{1F680}'..='\u{1F6FF}'
        | '\u{1F900}'..='\u{1F9FF}'
        | '\u{20000}'..='\u{3FFFD}' => 2,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::{Column, Ink, Screen, table, truncate, width};

    #[test]
    fn color_needs_a_terminal_that_wants_it() {
        let has_color = |is_terminal: bool, name: &'static str, value: &'static str| {
            let env = move |asked: &str| (asked == name).then(|| value.to_owned());
            Screen::new(is_terminal, &env, None).has_color
        };
        assert_eq!(has_color(true, "TERM", "xterm"), !cfg!(windows));
        assert_eq!(has_color(true, "NO_COLOR", ""), !cfg!(windows));
        assert!(!has_color(true, "NO_COLOR", "1") && !has_color(true, "CLICOLOR", "0"));
        assert!(!has_color(true, "TERM", "dumb") && !has_color(false, "TERM", "xterm"));
    }

    #[test]
    fn width_comes_from_columns_then_the_terminal_then_a_default() {
        let wide = |name: &str| (name == "COLUMNS").then(|| "132".to_owned());
        assert_eq!(Screen::new(true, &wide, Some(80)).width, 132);
        assert_eq!(Screen::new(true, &|_| None, Some(80)).width, 80);
        assert_eq!(Screen::new(true, &|_| None, Some(0)).width, 100);
        assert_eq!(Screen::new(true, &|_| None, Some(5)).width, 40);
    }

    #[test]
    fn long_and_wide_text_is_cut_by_what_the_eye_sees() {
        assert_eq!(truncate("résumé review", 8), "résumé…");
        assert_eq!(truncate("short", 5), "short");
        assert_eq!(width("QA ✅"), 5);
        assert_eq!(truncate("日本語テキスト", 7), "日本語…");
    }

    #[test]
    fn only_shrinking_columns_are_cut() {
        let column = |name: &str, shrinks: bool, cell: &str| Column {
            name: name.to_owned(),
            ink: Ink::Plain,
            shrinks,
            cells: vec![cell.to_owned()],
        };
        let columns = [column("ID", false, &"7".repeat(30)), column("TITLE", true, &"word ".repeat(20))];
        let screen = Screen { is_terminal: false, has_color: false, width: 50 };
        let lines = table(&columns, &screen);
        assert!(lines[1].starts_with(&"7".repeat(30)) && lines[1].ends_with('…'), "{lines:?}");
        assert!(lines.iter().all(|line| width(line) <= 50), "{lines:?}");
    }
}
