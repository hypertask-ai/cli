/// A path with a query string, encoded byte for byte like the Zig CLI's `query.Builder`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    path: String,
    has_query: bool,
}

impl Query {
    #[must_use]
    pub fn new(path: &str) -> Self {
        Self { path: path.to_owned(), has_query: false }
    }

    pub fn add(&mut self, name: &str, value: &str) -> &mut Self {
        self.path.push(if self.has_query { '&' } else { '?' });
        self.has_query = true;
        encode_into(&mut self.path, name);
        self.path.push('=');
        encode_into(&mut self.path, value);
        self
    }

    /// Adds the pair only when the value is present.
    pub fn add_opt(&mut self, name: &str, value: Option<&str>) -> &mut Self {
        if let Some(value) = value {
            self.add(name, value);
        }
        self
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.path
    }
}

/// Percent-encodes everything but ASCII letters, digits and `-_.~`, for one query value or path segment.
#[must_use]
pub fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    encode_into(&mut out, value);
    out
}

fn encode_into(out: &mut String, value: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0xf)]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Query, encode};

    #[test]
    fn values_are_encoded_like_the_zig_builder() {
        let mut query = Query::new("/mcp/test");
        query.add("team_id", "team/one").add_opt("skip", None).add("filter.section", "AI Review");
        assert_eq!(query.as_str(), "/mcp/test?team_id=team%2Fone&filter.section=AI%20Review");
        assert_eq!(encode("updatedAt:desc,é"), "updatedAt%3Adesc%2C%C3%A9");
        assert_eq!(Query::new("/mcp/x").as_str(), "/mcp/x");
    }
}
