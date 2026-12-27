pub mod admin;
pub mod agent;
pub mod agents;
pub mod ai;
pub mod attachments;
pub mod auth;
pub mod blockers;
pub mod chat;
pub mod comment;
pub mod decision;
pub mod device_login;
pub mod draft;
pub mod feedback;
pub mod fields;
pub mod idempotency;
pub mod inbox;
pub mod labels;
pub mod lease;
pub mod messages;
pub mod meta;
pub mod pages;
pub mod project;
pub mod report;
pub mod resolve;
pub mod rich_text;
pub mod section;
pub mod skills;
pub mod task;
pub mod time;
pub mod update;
pub mod user;
pub mod view;
pub mod webhook;

use std::cell::{OnceCell, RefCell};
use std::io::Read;
use std::path::Path;

use clap::Args;
use ht_core::ids::BoardId;
use ht_core::{Api, ApiClient, CliError, Config, Method, Query, SecretToken};
use serde_json::Value;

/// Builds the API client on the first request, so bad input is reported before a missing token.
pub struct LazyClient<'a> {
    config: &'a Config,
    token: Option<SecretToken>,
    client: OnceCell<ApiClient>,
    body: RefCell<Option<String>>,
}

impl<'a> LazyClient<'a> {
    #[must_use]
    pub fn new(config: &'a Config) -> Self {
        Self { config, token: None, client: OnceCell::new(), body: RefCell::default() }
    }

    #[must_use]
    pub fn management(config: &'a Config, key: Option<&SecretToken>) -> Self {
        Self { config, token: management_key(config, key), client: OnceCell::new(), body: RefCell::default() }
    }

    /// The last reply exactly as the server sent it.
    #[must_use]
    pub fn take_body(&self) -> Option<String> {
        self.body.take()
    }

    fn client(&self) -> Result<&ApiClient, CliError> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }
        let token = match &self.token {
            Some(token) => token.clone(),
            None => self.config.require_token()?.clone(),
        };
        Ok(self.client.get_or_init(|| ApiClient::new(&self.config.api_url, token)))
    }

    fn keep(&self, reply: (u16, String)) -> (u16, String) {
        *self.body.borrow_mut() = Some(reply.1.clone());
        reply
    }
}

#[must_use]
pub fn management_key(config: &Config, flag: Option<&SecretToken>) -> Option<SecretToken> {
    flag.filter(|key| !key.expose().is_empty()).or(config.management_key.as_ref()).cloned()
}

impl Api for LazyClient<'_> {
    fn request(&self, method: Method, path: &str, body: Option<&Value>) -> Result<(u16, String), CliError> {
        self.client()?.request(method, path, body).map(|reply| self.keep(reply))
    }

    fn create(&self, path: &str, body: &Value, key: &str) -> Result<(u16, String), CliError> {
        self.client()?.create(path, body, key).map(|reply| self.keep(reply))
    }
}

/// The text a command prints: the JSON reply, or nothing for an empty success.
#[must_use]
pub fn render(value: &Value) -> String {
    if value.is_null() { String::new() } else { value.to_string() }
}

pub fn usage(message: impl Into<String>) -> CliError {
    CliError::Usage(message.into())
}

pub fn missing(what: &str) -> CliError {
    usage(format!("required command input is missing: {what}"))
}

pub fn board(text: &str) -> Result<BoardId, CliError> {
    BoardId::parse(text)
}

/// A positive integer, like the Zig CLI's `positiveInt`.
pub fn positive(text: &str, label: &str) -> Result<u64, CliError> {
    text.trim()
        .parse::<u64>()
        .ok()
        .filter(|value| *value > 0)
        .ok_or_else(|| usage(format!("{label} must be a positive integer")))
}

pub fn integer(text: &str, label: &str) -> Result<i64, CliError> {
    text.parse::<i64>().map_err(|_| usage(format!("invalid integer for {label}: {text}")))
}

pub fn confirm(confirmed: bool) -> Result<(), CliError> {
    if confirmed { Ok(()) } else { Err(usage("this permanent change needs --confirm")) }
}

pub fn read_stdin() -> Result<String, CliError> {
    let mut raw = String::new();
    std::io::stdin().read_to_string(&mut raw).map_err(|err| usage(format!("cannot read stdin: {err}")))?;
    Ok(raw)
}

pub fn read_file(path: &Path, limit: usize) -> Result<String, CliError> {
    let cannot = |reason: String| usage(format!("cannot read {}: {reason}", path.display()));
    let raw = std::fs::read(path).map_err(|err| cannot(err.to_string()))?;
    if raw.len() > limit {
        return Err(cannot(format!("the file is larger than {limit} bytes")));
    }
    String::from_utf8(raw).map_err(|_| cannot("the file is not UTF-8 text".into()))
}

/// Repeated, comma-separated values flattened into one list, blanks dropped.
#[must_use]
pub fn option_list(values: &[String]) -> Vec<String> {
    values
        .iter()
        .flat_map(|value| value.split(','))
        .map(|piece| piece.trim_matches([' ', '\t', '\r', '\n']))
        .filter(|piece| !piece.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A board named as `--project <id>` or as the positional id; naming two different boards is an error.
#[derive(Args, Debug)]
pub struct BoardArg {
    #[arg(value_name = "project-id", help = "Project ID")]
    positional: Option<String>,
    #[arg(long, value_name = "id", help = "Project ID")]
    project: Option<String>,
}

impl BoardArg {
    pub fn resolve(&self) -> Result<BoardId, CliError> {
        if matches!((&self.project, &self.positional), (Some(flag), Some(positional)) if flag != positional) {
            return Err(usage("--project and the positional project id disagree"));
        }
        board(self.project.as_deref().or(self.positional.as_deref()).ok_or_else(|| missing("--project <id>"))?)
    }
}

#[must_use]
pub fn is_projection(fields: Option<&str>) -> bool {
    fields.is_some_and(|fields| !fields.trim_matches([' ', ',', '\t', '\r', '\n']).is_empty())
}

/// The shared list flags: `--query`, `--filter`, `--sort`, `--fields`, `--limit`, `--cursor`.
#[derive(Args, Debug, Default)]
pub struct ListArgs {
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "Free-text search")]
    pub query: Option<String>,
    #[arg(
        long,
        value_name = "key=value",
        help = "Structured filter (repeatable). Keys: section, label, assignee, status, updated_since, has_pr"
    )]
    filter: Vec<String>,
    #[arg(long, value_name = "field", help = "Sort as field or field:asc|desc")]
    pub sort: Option<String>,
    #[arg(long, value_name = "names", help = "Comma-separated projection, for example title,url")]
    pub fields: Option<String>,
    #[arg(long, value_name = "n", help = "Maximum rows to return")]
    pub limit: Option<String>,
    #[arg(long, value_name = "token", help = "Opaque cursor from the previous page")]
    pub cursor: Option<String>,
}

impl ListArgs {
    /// Appends the flags in the Zig CLI's order. A filter is `key=value` or a raw JSON object.
    pub fn apply(&self, path: &mut Query) -> Result<(), CliError> {
        path.add_opt("query", self.query.as_deref());
        self.apply_without_query(path)
    }

    pub fn apply_without_query(&self, path: &mut Query) -> Result<(), CliError> {
        path.add_opt("sort", self.sort.as_deref())
            .add_opt("fields", self.fields.as_deref())
            .add_opt("limit", self.limit.as_deref())
            .add_opt("cursor", self.cursor.as_deref());
        for filter in &self.filter {
            if filter.starts_with('{') {
                path.add("filter", filter);
                continue;
            }
            let invalid = || usage(format!("invalid filter {filter:?}: use key=value"));
            let (key, value) = filter.split_once('=').ok_or_else(invalid)?;
            if key.is_empty() || value.is_empty() || key.len() > 57 {
                return Err(invalid());
            }
            path.add(&format!("filter.{key}"), value);
        }
        Ok(())
    }

    /// Whether `--fields` names a field, so the server may leave out every other one.
    #[must_use]
    pub fn is_projected(&self) -> bool {
        is_projection(self.fields.as_deref())
    }

    #[must_use]
    pub fn has_filter(&self, key: &str) -> bool {
        self.filter.iter().any(|filter| filter.split_once('=').is_some_and(|(name, _)| name == key))
    }
}

/// An API double that records each request and replays scripted replies, then `{}`.
#[cfg(test)]
pub mod fake {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use clap::Parser;
    use ht_core::{Api, CliError, Method};
    use serde_json::Value;

    use crate::{Cli, Command};

    pub type Call = (Method, String, Option<Value>);

    pub fn command(args: &[&str]) -> Command {
        Cli::try_parse_from([&["hypertask"][..], args].concat()).unwrap().command
    }

    pub fn rejected(args: &[&str]) -> bool {
        Cli::try_parse_from([&["hypertask"][..], args].concat()).is_err()
    }

    #[derive(Default)]
    pub struct FakeApi {
        calls: RefCell<Vec<Call>>,
        keys: RefCell<Vec<String>>,
        replies: RefCell<VecDeque<(u16, String)>>,
    }

    impl FakeApi {
        pub fn new(replies: &[(u16, &str)]) -> Self {
            let replies = replies.iter().map(|&(status, body)| (status, body.to_owned())).collect();
            Self { calls: RefCell::default(), keys: RefCell::default(), replies: RefCell::new(replies) }
        }

        pub fn calls(&self) -> Vec<Call> {
            self.calls.borrow().clone()
        }

        /// The idempotency key of every create.
        pub fn keys(&self) -> Vec<String> {
            self.keys.borrow().clone()
        }

        /// The method and path of every request, as `GET /mcp/...`.
        pub fn lines(&self) -> Vec<String> {
            self.calls.borrow().iter().map(|(method, path, _)| format!("{} {path}", method.as_str())).collect()
        }
    }

    impl Api for FakeApi {
        fn request(&self, method: Method, path: &str, body: Option<&Value>) -> Result<(u16, String), CliError> {
            self.calls.borrow_mut().push((method, path.to_owned(), body.cloned()));
            let (status, text) = self.replies.borrow_mut().pop_front().unwrap_or((200, "{}".to_owned()));
            if status == 0 { Err(CliError::Network(text)) } else { Ok((status, text)) }
        }

        fn create(&self, path: &str, body: &Value, key: &str) -> Result<(u16, String), CliError> {
            self.keys.borrow_mut().push(key.to_owned());
            self.request(Method::Post, path, Some(body))
        }
    }
}

#[cfg(test)]
mod tests {
    use ht_core::Query;

    use super::{BoardArg, ListArgs, option_list, positive};

    #[test]
    fn list_flags_become_query_params_in_zig_order() {
        let list = ListArgs {
            query: Some("review".into()),
            filter: vec!["section=AI Review".into(), "has_pr=red".into()],
            sort: Some("updatedAt:desc".into()),
            fields: Some("title,url".into()),
            limit: Some("20".into()),
            cursor: Some("abc".into()),
        };
        let mut path = Query::new("/mcp/tasks");
        list.apply(&mut path).unwrap();
        let want = concat!(
            "/mcp/tasks?query=review&sort=updatedAt%3Adesc&fields=title%2Curl&limit=20&cursor=abc",
            "&filter.section=AI%20Review&filter.has_pr=red"
        );
        assert_eq!(path.as_str(), want);
        let bad = ListArgs { filter: vec!["=x".into()], ..ListArgs::default() };
        assert_eq!(bad.apply(&mut Query::new("/x")).unwrap_err().exit_code(), 2);
    }

    #[test]
    fn boards_option_lists_and_positive_ids() {
        let both = |positional: &str, project: &str| BoardArg {
            positional: Some(positional.into()).filter(|v: &String| !v.is_empty()),
            project: Some(project.into()).filter(|v: &String| !v.is_empty()),
        };
        assert_eq!(both("15", "15").resolve().unwrap().get().get(), 15);
        assert_eq!(both("", "4242").resolve().unwrap().get().get(), 4242);
        assert!(both("15", "16").resolve().is_err() && both("", "").resolve().is_err());
        assert_eq!(option_list(&["a, b".into(), " ,c".into()]), ["a", "b", "c"]);
        assert_eq!(option_list(&[",".into()]), Vec::<String>::new());
        assert_eq!(positive("7", "after").unwrap(), 7);
        assert!(positive("0", "after").is_err() && positive("x", "after").is_err());
    }
}
