use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, Subcommand};
use ht_core::config::{config_path, private_options, write_private};
use ht_core::http::serde::Serialize;
use ht_core::query::encode;
use ht_core::{Api, CliError, Method};
use ring::digest::{Context, SHA256};
use serde_json::{Value, json};

use super::idempotency::IdempotencyKey;
use super::{missing, usage};

/// Sent as `{}`. A unit struct would be sent as `null`.
#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct HeartbeatRequest {}

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde", rename_all = "camelCase")]
struct ChatReplyRequest<'a> {
    text: &'a str,
    reply_to_message_id: &'a str,
}

const TOKEN_REQUIRED: &str = "Agent Chat requires an authorized agent token";
const ENDPOINT_MISSING: &str = concat!(
    "chat endpoint or session not found; the app must support POST /api/mcp/chat/heartbeat and GET ",
    "/api/mcp/chat/pending"
);
const LISTEN_ABOUT: &str = concat!(
    "Poll the agent inbox, send a fresh heartbeat, and print each new message once across restarts. Run ",
    "hypertask chat listen in the background; answer with hypertask chat reply <chat-id> --text <text>. State ",
    "is stored under ~/.hypertask/chat; it contains message IDs, never message text. Delivery is ",
    "at-most-once: state is saved before stdout."
);
const REPLY_ABOUT: &str = concat!(
    "Reply to the latest human message in this chat as the logged-in agent. The server deduplicates retries ",
    "by message ID."
);
const REQUEST_REJECTED: &str = "the server rejected the chat request";
const POLL_FAILED: &str = "the chat request failed; retry after the server recovers";
const UNUSABLE: &str = "the server returned a response the CLI could not use";

#[derive(Subcommand, Debug)]
pub enum ChatCommand {
    #[command(about = LISTEN_ABOUT)]
    Listen(ListenArgs),
    #[command(about = REPLY_ABOUT)]
    Reply(ReplyArgs),
}

#[derive(Args, Debug)]
pub struct ListenArgs {
    #[arg(long, help = "Send one heartbeat and poll once, then exit (nonzero on error).")]
    once: bool,
    #[arg(
        long,
        value_name = "s",
        help = "Polling interval in whole seconds (1-60, default 5); errors back off exponentially up to 60 seconds."
    )]
    interval: Option<String>,
}

#[derive(Args, Debug)]
pub struct ReplyArgs {
    #[arg(value_name = "chat-id")]
    chat_id: String,
    #[arg(long, allow_hyphen_values = true, value_name = "text", help = "Plain-text reply (1-8000 characters).")]
    text: String,
}

pub fn listen(api: &dyn Api, args: &ListenArgs, api_url: &str) -> Result<(), CliError> {
    let seconds = interval(args.interval.as_deref())?;
    let config = config_path()?;
    let mut place = Place { config: &config, api_url, directory: None };
    let mut pause = |seconds: u64| {
        std::thread::sleep(Duration::from_secs(seconds));
        true
    };
    listen_loop(api, &mut place, seconds, args.once, &mut io::stdout(), &mut pause)
}

fn interval(raw: Option<&str>) -> Result<u64, CliError> {
    let seconds = raw.unwrap_or("5").parse::<u64>().ok().filter(|seconds| (1..=60).contains(seconds));
    seconds.ok_or_else(|| usage("--interval must be a whole number of seconds from 1 to 60"))
}

fn token_required() -> CliError {
    CliError::Auth(TOKEN_REQUIRED.into())
}

fn invalid_response() -> CliError {
    CliError::Server(UNUSABLE.into())
}

fn retryable(error: &CliError) -> bool {
    matches!(error.kind(), "server" | "network" | "rate_limited")
}

fn state_error(err: &io::Error) -> CliError {
    let message = format!("cannot use the chat state: {err}");
    let fatal = [io::ErrorKind::PermissionDenied, io::ErrorKind::StorageFull, io::ErrorKind::QuotaExceeded];
    if fatal.contains(&err.kind()) { CliError::Config(message) } else { CliError::Server(message) }
}

fn checked(api: &dyn Api, method: Method, path: &str, body: Option<&Value>) -> Result<String, CliError> {
    let (status, text) = api.request(method, path, body)?;
    accepted(status, text)
}

fn accepted(status: u16, text: String) -> Result<String, CliError> {
    match status {
        200..=299 => {}
        401 => return Err(token_required()),
        403 => return Err(CliError::Permission(TOKEN_REQUIRED.into())),
        404 => return Err(CliError::NotFound(ENDPOINT_MISSING.into())),
        400 | 402 | 405..=428 | 430..=499 => return Err(CliError::Usage(REQUEST_REJECTED.into())),
        429 => return Err(CliError::RateLimited(POLL_FAILED.into())),
        _ => return Err(CliError::Server(POLL_FAILED.into())),
    }
    if serde_json::from_str::<Value>(&text).is_ok_and(|reply| reply["success"] == false) {
        return Err(CliError::Server(POLL_FAILED.into()));
    }
    Ok(text)
}

fn parse(text: &str) -> Result<Value, CliError> {
    serde_json::from_str(text).map_err(|_| invalid_response())
}

struct Place<'a> {
    config: &'a Path,
    api_url: &'a str,
    directory: Option<PathBuf>,
}

impl Place<'_> {
    fn directory(&mut self, api: &dyn Api) -> Result<PathBuf, CliError> {
        if let Some(found) = &self.directory {
            return Ok(found.clone());
        }
        let found = state_directory(api, self.config, self.api_url)?;
        self.directory = Some(found.clone());
        Ok(found)
    }
}

fn listen_loop(
    api: &dyn Api,
    place: &mut Place,
    seconds: u64,
    once: bool,
    out: &mut dyn Write,
    pause: &mut dyn FnMut(u64) -> bool,
) -> Result<(), CliError> {
    let mut delay = seconds;
    loop {
        match place.directory(api).and_then(|directory| poll(api, &directory, out)) {
            Ok(()) if once => return Ok(()),
            Ok(()) => delay = seconds,
            Err(error) if once || !retryable(&error) => return Err(error),
            Err(error) => {
                delay = (delay * 2).min(60);
                eprintln!("hypertask chat listen: {}; retrying in {delay}s", error.message());
            }
        }
        if !pause(delay) {
            return Ok(());
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let pairs = bytes.iter().flat_map(|byte| [DIGITS[usize::from(byte >> 4)], DIGITS[usize::from(byte & 0xf)]]);
    pairs.map(char::from).collect()
}

fn state_directory(api: &dyn Api, config: &Path, api_url: &str) -> Result<PathBuf, CliError> {
    let context = parse(&checked(api, Method::Get, "/mcp/user/context", None)?)?;
    let id = context["connected_agent"]["id"].as_str().filter(|id| !id.is_empty()).ok_or_else(token_required)?;
    let mut hash = Context::new(&SHA256);
    hash.update(api_url.as_bytes());
    hash.update(&[0]);
    hash.update(id.as_bytes());
    let home = config.parent().ok_or_else(|| CliError::Config("no home directory: set HOME".into()))?;
    Ok(home.join("chat").join(hex(hash.finish().as_ref())))
}

fn lock(path: &Path) -> io::Result<File> {
    let file = private_options().create(true).truncate(false).open(path)?;
    file.lock()?;
    Ok(file)
}

fn read_seen(path: &Path) -> io::Result<BTreeSet<String>> {
    let text = match std::fs::read_to_string(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
        other => other?,
    };
    let lines = text.lines().map(|line| line.trim_matches([' ', '\t', '\r'])).filter(|line| !line.is_empty());
    Ok(lines.map(str::to_owned).collect())
}

fn poll(api: &dyn Api, directory: &Path, out: &mut dyn Write) -> Result<(), CliError> {
    checked(api, Method::Post, "/mcp/chat/heartbeat", Some(&ht_api::body(&HeartbeatRequest {})?))?;
    std::fs::create_dir_all(directory).map_err(|err| state_error(&err))?;
    let held = lock(&directory.join("listen.lock")).map_err(|err| state_error(&err))?;
    let seen_path = directory.join("seen");
    let mut seen = read_seen(&seen_path).map_err(|err| state_error(&err))?;
    let pending = parse(&checked(api, Method::Get, "/mcp/chat/pending", None)?)?;
    let messages = pending["messages"].as_array().ok_or_else(invalid_response)?;
    let mut blocks = String::new();
    for message in messages {
        let field = |name: &str| message[name].as_str().ok_or_else(invalid_response);
        let (id, chat_id, text) = (field("id")?, field("sessionId")?, field("text")?);
        if id.is_empty() || chat_id.is_empty() {
            return Err(invalid_response());
        }
        if !seen.insert(json!([chat_id, id]).to_string()) {
            continue;
        }
        let sender = message["userName"].as_str().unwrap_or("Hypertask user");
        let _ = write!(blocks, "Chat: {chat_id}\nSender: {sender}\n{text}\n\n");
    }
    if !blocks.is_empty() {
        let lines: Vec<&str> = seen.iter().map(String::as_str).collect();
        write_private(&seen_path, &format!("{}\n", lines.join("\n"))).map_err(|err| state_error(&err))?;
        let written = out.write_all(blocks.as_bytes()).and_then(|()| out.flush());
        written.map_err(|err| CliError::Config(format!("cannot print chat messages: {err}")))?;
    }
    drop(held);
    Ok(())
}

pub fn reply(api: &dyn Api, args: &ReplyArgs) -> Result<String, CliError> {
    if args.chat_id.is_empty() {
        return Err(missing("chat-id"));
    }
    if matches!(args.chat_id.as_str(), "." | "..") {
        return Err(usage("chat-id must identify a chat session"));
    }
    let text = args.text.trim_matches([' ', '\t', '\r', '\n']);
    if text.is_empty() || text.encode_utf16().count() > 8000 {
        return Err(usage("--text must contain 1 to 8000 characters"));
    }
    let path = format!("/mcp/chat/sessions/{}/messages", encode(&args.chat_id));
    let history = parse(&checked(api, Method::Get, &path, None)?)?;
    let messages = history["messages"].as_array().ok_or_else(invalid_response)?;
    let Some(human) = messages.iter().rev().find(|message| message["role"] == "human") else {
        return Err(usage("this chat has no human message to reply to"));
    };
    let id = human["id"].as_str().ok_or_else(invalid_response)?;
    let body = ht_api::body(&ChatReplyRequest { text, reply_to_message_id: id })?;
    let (status, text) = IdempotencyKey::generate()?.send(api, &path, &body)?;
    accepted(status, text)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use clap::Parser;
    use serde_json::json;

    use ht_core::CliError;

    use super::{ChatCommand, Place, interval, listen, listen_loop, poll, reply, state_directory};
    use crate::commands::fake::FakeApi;
    use crate::{Cli, Command};

    const INBOX: &str = r#"{"success":true,"messages":[
        {"id":"m1","sessionId":"chat-1","text":"Hello\nthere","userName":"Valentin"},
        {"id":"m1","sessionId":"chat-1","text":"Hello\nthere","userName":"Valentin"},
        {"id":"m2","sessionId":"chat-2","text":"Another chat","userName":null}]}"#;
    const EMPTY: &str = r#"{"messages":[]}"#;

    fn scratch(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!("ht-cli-chat-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&directory).ok();
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn run(api: &FakeApi, command: &ChatCommand, api_url: &str) -> Result<String, CliError> {
        match command {
            ChatCommand::Listen(args) => listen(api, args, api_url).map(|()| String::new()),
            ChatCommand::Reply(args) => reply(api, args),
        }
    }

    fn parse_chat(argv: &[&str]) -> ChatCommand {
        let Command::Chat { command } = Cli::try_parse_from(argv.iter().copied()).unwrap().command else {
            panic!("not a chat command: {argv:?}")
        };
        command
    }

    type Drive = (Vec<u64>, Vec<u8>, Option<u8>);

    fn drive(api: &FakeApi, directory: &Path, seconds: u64, once: bool, recover: usize) -> Drive {
        let config = directory.join("config.json");
        let mut place = Place { config: &config, api_url: "https://x.test/api", directory: Some(directory.into()) };
        let (mut delays, mut out) = (Vec::new(), Vec::new());
        let mut pause = |seconds: u64| {
            delays.push(seconds);
            delays.len() < recover
        };
        let failure = listen_loop(api, &mut place, seconds, once, &mut out, &mut pause).err();
        (delays, out, failure.as_ref().map(CliError::exit_code))
    }

    #[test]
    fn poll_prints_new_messages_once_across_restarts() {
        let directory = scratch("poll");
        let api = FakeApi::new(&[(200, "{}"), (200, INBOX)]);
        let mut out = Vec::new();
        poll(&api, &directory, &mut out).unwrap();
        let printed =
            "Chat: chat-1\nSender: Valentin\nHello\nthere\n\nChat: chat-2\nSender: Hypertask user\nAnother chat\n\n";
        assert_eq!(String::from_utf8(out).unwrap(), printed);
        assert_eq!(api.lines(), ["POST /mcp/chat/heartbeat", "GET /mcp/chat/pending"]);
        assert_eq!(api.calls()[0].2, Some(json!({})));
        let restarted = FakeApi::new(&[(200, "{}"), (200, INBOX)]);
        let mut again = Vec::new();
        poll(&restarted, &directory, &mut again).unwrap();
        assert_eq!(again, [] as [u8; 0]);
        let persisted = std::fs::read_to_string(directory.join("seen")).unwrap();
        assert_eq!(persisted, "[\"chat-1\",\"m1\"]\n[\"chat-2\",\"m2\"]\n");
    }

    #[test]
    fn listen_backs_off_on_server_errors_and_resets_after_recovery() {
        let directory = scratch("backoff");
        let api = FakeApi::new(&[(503, "{}"), (503, "{}"), (200, "{}"), (200, EMPTY)]);
        assert_eq!(drive(&api, &directory, 5, false, 3).0, [10, 20, 5]);
        let api = FakeApi::new(&[(200, "{}"), (503, "{}"), (200, "{}"), (500, "{}"), (200, "{}"), (200, EMPTY)]);
        assert_eq!(drive(&api, &directory, 5, false, 3).0, [10, 20, 5]);
        assert_eq!(api.lines().len(), 6);
        let api = FakeApi::new(&[(0, "reset"), (0, "reset"), (0, "reset")]);
        assert_eq!(drive(&api, &directory, 40, false, 3).0, [60, 60, 60]);
    }

    #[test]
    fn once_polls_without_waiting_and_fatal_errors_stop_the_loop() {
        let directory = scratch("once");
        let api = FakeApi::new(&[(200, "{}"), (200, INBOX)]);
        let (delays, out, failure) = drive(&api, &directory, 5, true, 3);
        assert!(delays.is_empty() && !out.is_empty() && failure.is_none());
        let cases = [
            (500, "{}", true, 7),
            (401, "{}", false, 10),
            (403, "{}", false, 5),
            (429, "{}", true, 6),
            (404, "{}", false, 4),
            (200, r#"{"success":false}"#, true, 7),
        ];
        for (status, body, once, code) in cases {
            let (delays, _, failure) = drive(&FakeApi::new(&[(status, body)]), &directory, 5, once, 3);
            assert_eq!(delays, [] as [u64; 0]);
            assert_eq!(failure, Some(code), "{status} {body}");
        }
    }

    #[test]
    fn state_follows_the_agent_and_api_and_matches_the_zig_path() {
        let config = Path::new("/home/x/.hypertask/config.json");
        let api = FakeApi::new(&[
            (200, r#"{"connected_agent":{"id":"one"}}"#),
            (200, r#"{"connected_agent":{"id":"one"}}"#),
            (200, r#"{"connected_agent":{"id":"two"}}"#),
            (200, r#"{"connected_agent":null}"#),
        ]);
        let first = state_directory(&api, config, "https://x.test/api").unwrap();
        let hash = "92fcd11eaa777568edc07695601f380476d338ba3fb1ea8a4fdf664a5d2e0dca";
        assert_eq!(first, Path::new("/home/x/.hypertask/chat").join(hash));
        assert_ne!(state_directory(&api, config, "https://other.test/api").unwrap(), first);
        assert_ne!(state_directory(&api, config, "https://x.test/api").unwrap(), first);
        assert_eq!(state_directory(&api, config, "https://x.test/api").unwrap_err().exit_code(), 10);
        assert!(api.lines().iter().all(|line| line == "GET /mcp/user/context"));
    }

    #[test]
    fn reply_answers_the_latest_human_message() {
        let history =
            r#"{"messages":[{"id":"old","role":"human"},{"id":"new","role":"human"},{"id":"bot","role":"assistant"}]}"#;
        let api = FakeApi::new(&[(200, history), (200, r#"{"success":true}"#)]);
        let command = parse_chat(&["hypertask", "chat", "reply", "chat/one?", "--text", "Reply \"now\"\nnext"]);
        assert_eq!(run(&api, &command, "https://x.test/api").unwrap(), r#"{"success":true}"#);
        let path = "/mcp/chat/sessions/chat%2Fone%3F/messages";
        assert_eq!(api.lines(), [format!("GET {path}"), format!("POST {path}")]);
        assert_eq!(api.calls()[1].2, Some(json!({"text": "Reply \"now\"\nnext", "replyToMessageId": "new"})));
        let wire = r#"{"text":"Reply \"now\"\nnext","replyToMessageId":"new"}"#;
        assert_eq!(api.calls()[1].2.as_ref().unwrap().to_string(), wire);
    }

    #[test]
    fn chat_validates_intervals_text_ids_and_missing_human_turns() {
        assert_eq!(interval(None).unwrap(), 5);
        assert_eq!(interval(Some("60")).unwrap(), 60);
        for raw in ["0", "-1", "61", "1.5", "abc", "18446744073709551616"] {
            assert_eq!(interval(Some(raw)).unwrap_err().exit_code(), 2, "{raw}");
        }
        let api = FakeApi::new(&[(200, r#"{"messages":[{"role":"assistant","id":"bot"}]}"#)]);
        let refusals = [
            ["hypertask", "chat", "reply", "chat-1", "--text", "  "],
            ["hypertask", "chat", "reply", "..", "--text", "Hi"],
        ];
        for argv in refusals {
            assert_eq!(run(&api, &parse_chat(&argv), "https://x.test/api").unwrap_err().exit_code(), 2);
        }
        assert_eq!(api.lines(), [] as [String; 0]);
        let long = "x".repeat(8001);
        let too_long = parse_chat(&["hypertask", "chat", "reply", "c", "--text", long.as_str()]);
        assert_eq!(run(&api, &too_long, "https://x.test/api").unwrap_err().exit_code(), 2);
        let hello = parse_chat(&["hypertask", "chat", "reply", "chat-1", "--text", "Hello"]);
        let error = run(&api, &hello, "https://x.test/api").unwrap_err();
        assert_eq!((error.exit_code(), error.message()), (2, "this chat has no human message to reply to"));
        assert_eq!(api.lines(), ["GET /mcp/chat/sessions/chat-1/messages"]);
        let zero = parse_chat(&["hypertask", "chat", "listen", "--interval", "0"]);
        assert_eq!(run(&api, &zero, "https://x.test/api").unwrap_err().exit_code(), 2);
        assert_eq!(api.lines().len(), 1);
        assert!(Cli::try_parse_from(["hypertask", "chat", "reply", "--text", "Hello"]).is_err());
        assert!(Cli::try_parse_from(["hypertask", "chat", "reply", "chat-1"]).is_err());
    }

    #[test]
    fn chat_reply_failures_exit_by_cause() {
        let hello = parse_chat(&["hypertask", "chat", "reply", "chat-1", "--text", "Hello"]);
        let cases = [(500, "{}", 7), (200, "not json", 7), (200, r#"{"success":false}"#, 7), (0, "reset", 8)];
        for (status, body, code) in cases {
            let error = run(&FakeApi::new(&[(status, body)]), &hello, "https://x.test/api").unwrap_err();
            assert_eq!(error.exit_code(), code, "{status} {body}");
        }
    }
}
