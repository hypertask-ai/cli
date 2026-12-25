use serde_json::{Map, Value};

#[must_use]
pub fn present(text: String, body: Option<&str>, human: bool) -> String {
    if human {
        return format_human(&text);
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

#[must_use]
pub fn format_human(text: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(text) else { return text.to_owned() };
    let mut out = String::new();
    write_value(&mut out, &value, 0);
    out.trim_end_matches('\n').to_owned()
}

fn write_value(out: &mut String, value: &Value, indent: usize) {
    match value {
        Value::Object(fields) => {
            for (key, field) in fields {
                pad(out, indent);
                out.push_str(&flat(key));
                if is_scalar(field) {
                    out.push_str(": ");
                    out.push_str(&cell(field));
                    out.push('\n');
                } else {
                    out.push_str(":\n");
                    write_value(out, field, indent + 2);
                }
            }
        }
        Value::Array(rows) => write_rows(out, rows, indent),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            pad(out, indent);
            out.push_str(&cell(value));
            out.push('\n');
        }
    }
}

fn write_rows(out: &mut String, rows: &[Value], indent: usize) {
    if rows.is_empty() {
        pad(out, indent);
        out.push_str("(none)\n");
        return;
    }
    if let Some(columns) = table_columns(rows) {
        let header: Vec<String> = columns.keys().map(|key| flat(key)).collect();
        write_line(out, &header, indent);
        for row in rows {
            let cells: Vec<String> = columns.keys().map(|key| cell(&row[key.as_str()])).collect();
            write_line(out, &cells, indent);
        }
        return;
    }
    for row in rows {
        pad(out, indent);
        if is_scalar(row) {
            out.push_str("- ");
            out.push_str(&cell(row));
            out.push('\n');
        } else {
            out.push_str("-\n");
            write_value(out, row, indent + 2);
        }
    }
}

fn table_columns(rows: &[Value]) -> Option<&Map<String, Value>> {
    let columns = rows.first()?.as_object()?;
    let fits = |row: &Value| {
        row.as_object().is_some_and(|fields| {
            fields.len() == columns.len() && columns.keys().all(|key| fields.get(key).is_some_and(is_scalar))
        })
    };
    rows.iter().all(fits).then_some(columns)
}

fn write_line(out: &mut String, cells: &[String], indent: usize) {
    pad(out, indent);
    out.push_str(&cells.join("\t"));
    out.push('\n');
}

fn pad(out: &mut String, indent: usize) {
    out.extend(std::iter::repeat_n(' ', indent));
}

fn is_scalar(value: &Value) -> bool {
    !value.is_object() && !value.is_array()
}

fn cell(value: &Value) -> String {
    match value {
        Value::Null => "-".to_owned(),
        Value::String(text) => flat(text),
        Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => value.to_string(),
    }
}

fn flat(text: &str) -> String {
    text.replace(['\t', '\r', '\n'], " ")
}

#[cfg(test)]
mod tests {
    use super::{format_human, present};

    #[test]
    fn human_output_matches_the_zig_layout() {
        let projected = r#"{"success":true,"tasks":[{"title":"Search"}],"total":1,"boardId":15,"nextCursor":"32507"}"#;
        let want = "success: true\ntasks:\n  title\n  Search\ntotal: 1\nboardId: 15\nnextCursor: 32507";
        assert_eq!(format_human(projected), want);
        let nested = r#"{"a":[],"b":[1,"x\ty"],"c":[{"d":null,"e":[2]}]}"#;
        let want = "a:\n  (none)\nb:\n  - 1\n  - x y\nc:\n  -\n    d: -\n    e:\n      - 2";
        assert_eq!(format_human(nested), want);
        assert_eq!(format_human("ticket\tstate"), "ticket\tstate");
    }

    #[test]
    fn an_unchanged_reply_is_printed_byte_for_byte() {
        let body = r#"{"success": true, "text": "r\u00e9sum\u00e9"}"#;
        let printed = r#"{"success":true,"text":"résumé"}"#;
        assert_eq!(present(printed.to_owned(), Some(body), false), body);
        assert_eq!(present("{}".to_owned(), Some(body), false), "{}");
        assert_eq!(present(printed.to_owned(), None, false), printed);
        assert_eq!(present(printed.to_owned(), Some(body), true), "success: true\ntext: résumé");
    }
}
