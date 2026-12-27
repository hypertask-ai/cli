use std::fmt::Write;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::{Args, Subcommand};
use ht_core::config::{RECOVERY_HINT, SavedConfig, config_path};
use ht_core::{Api, CliError, Config, Method, SecretToken};
use serde_json::{Value, json};

use super::device_login::{self, Transport, jwt_payload};
use super::update::is_newer;
use super::{LazyClient, usage};

const SAVED: &str = r#"{"success":true,"saved":true,"configPath":"~/.hypertask/config.json"}"#;
const GUIDE_TIMEOUT: Duration = Duration::from_millis(1500);
const RENEW_WINDOW: i64 = 7 * 24 * 60 * 60;
const UNUSABLE: &str = "the server returned a response the CLI could not use";

const LOGIN_STEP: &str = "run 'hypertask login' (or 'hypertask status' to check your saved token).";
const AGENT_STEP: &str = concat!(
    "copy this agent's current token from https://app.hypertask.ai/agents, ",
    "then run: hypertask login --token <token>."
);
const GIVEN_TOKEN_STEP: &str = concat!(
    "replace the token given with --token, HT_TOKEN, HT_AGENT_TOKEN or HYPERTASKS_JWT_TOKEN, ",
    "then check it with: hypertask status."
);

#[derive(Args, Debug)]
pub struct LoginArgs {
    #[arg(long, value_name = "agent-name", help = "Agent name for browser approval (1-60 printable characters)")]
    name: Option<String>,
    #[arg(long, value_name = "code", help = "Five-minute agent sign-in code")]
    code: Option<String>,
    #[arg(long, help = "Print the approval link and sign-in guide as text")]
    pub human: bool,
}

#[derive(Subcommand, Debug)]
pub enum TokenCommand {
    #[command(about = "Refresh the current JWT token")]
    Refresh,
    #[command(about = "Save a management key for agent-management commands")]
    SetManagementKey(ManagementKeyArgs),
}

#[derive(Args, Debug)]
pub struct ManagementKeyArgs {
    #[arg(value_name = "key", help = "Management key, starting with htmk_")]
    key: String,
}

pub fn login(
    net: &dyn Transport,
    config: &Config,
    path: &Path,
    args: &LoginArgs,
    flag_token: Option<&str>,
) -> Result<String, CliError> {
    SavedConfig::read(path)?;
    let json = !args.human;
    let issued = match (&args.code, flag_token) {
        (Some(code), _) => Some(device_login::code_login(net, &config.api_url, code, flag_token.is_some())?),
        (None, None) => Some(device_login::browser_login(net, &config.api_url, args.name.as_deref(), json)?),
        (None, Some(_)) => None,
    };
    let token = issued.as_deref().or(flag_token).unwrap_or_default();
    SavedConfig::update(path, |saved| {
        saved.set("token", Some(token));
        saved.set("apiUrl", Some(&config.api_url));
    })?;
    if issued.is_some() {
        device_login::acknowledge(net, &config.api_url, token)?;
    }
    let hello = net.send(&format!("{}/mcp/hello", config.api_url), None, Some(token), GUIDE_TIMEOUT);
    let hello = hello.ok().filter(|(status, _)| (200..300).contains(status));
    Ok(hello.and_then(|(_, body)| guide(&body, json)).unwrap_or_else(|| SAVED.to_owned()))
}

struct Board {
    id: i64,
    title: String,
    url: String,
}

impl Board {
    fn parse(value: &Value) -> Option<Self> {
        let text = |key: &str| value[key].as_str().map(str::to_owned);
        Some(Self { id: value["id"].as_i64()?, title: text("title")?, url: text("boardUrl")? })
    }

    fn first_steps(&self) -> Vec<(String, String)> {
        let id = self.id;
        vec![
            ("See the board".into(), format!("hypertask task list --project {id}")),
            ("Create a first task".into(), format!("hypertask task create --project {id} --title \"My first task\"")),
            ("Read the board rules".into(), format!("hypertask project playbook {id}")),
        ]
    }
}

struct Guide<'a> {
    name: &'a str,
    owner: Option<&'a str>,
    board: Option<Board>,
    steps: Vec<(String, String)>,
    total: i64,
}

fn optional<'a>(hello: &'a Value, key: &str) -> Option<&'a Value> {
    hello.get(key).filter(|value| !value.is_null())
}

impl<'a> Guide<'a> {
    fn parse(hello: &'a Value) -> Option<Self> {
        if !hello.is_object() || !hello.get("success").map_or(Some(true), Value::as_bool)? {
            return None;
        }
        let user = optional(hello, "user").filter(|user| user.is_object())?;
        let user_name = user["displayName"].as_str().or_else(|| user["email"].as_str())?;
        let agent = optional(hello, "agent");
        let name = agent.map_or(user_name, |agent| agent["displayName"].as_str().unwrap_or(user_name));
        let boards = hello.get("boards")?.as_array()?.iter().map(Board::parse).collect::<Option<Vec<_>>>()?;
        let total = match optional(hello, "boardsTotal") {
            Some(total) => total.as_i64()?,
            None => i64::try_from(boards.len()).ok()?,
        };
        let start = match optional(hello, "startBoard") {
            Some(start) => Some(Board::parse(start)?),
            None => None,
        };
        let board = start.or_else(|| boards.into_iter().next());
        let steps = match optional(hello, "nextSteps") {
            Some(steps) => steps.as_array()?.iter().map(step).collect::<Option<Vec<_>>>()?,
            None => board.as_ref().map_or_else(Vec::new, Board::first_steps),
        };
        Some(Self { name, owner: agent.map(|_| user_name), board, steps, total })
    }

    fn text(&self) -> String {
        let mut out = format!("Signed in as {}", self.name);
        if let Some(owner) = self.owner {
            let _ = write!(out, " (agent of {owner})");
        }
        out.push('\n');
        if let Some(board) = &self.board {
            let _ = writeln!(out, "Board: {}\n{}", board.title, board.url);
            if self.total > 1 {
                let _ = writeln!(out, "You have {} boards: hypertask project list", self.total);
            }
        } else {
            out.push_str("No board yet. Create one in your Hypertask web app.\n");
        }
        if !self.steps.is_empty() {
            out.push_str("\nNext steps your agent can run now:\n");
            for (index, (step, command)) in self.steps.iter().enumerate() {
                let pad = 23_usize.saturating_sub(step.len()).max(1);
                let _ = writeln!(out, "  {}. {step}:{:pad$}{command}", index + 1, "");
            }
        }
        out.push_str("\nOr just ask your agent: \"What's on my Hypertask board?\"\n");
        out
    }

    fn json(&self) -> String {
        let mut out: Value = serde_json::from_str(SAVED).unwrap_or_default();
        let mut signed = json!({"name": self.name});
        if let Some(owner) = self.owner {
            signed["owner"] = owner.into();
        }
        let board = self.board.as_ref().map(|board| json!({"id": board.id, "title": board.title, "url": board.url}));
        let steps = self.steps.iter().map(|(step, command)| json!({"step": step, "command": command}));
        out["signedInAs"] = signed;
        out["board"] = board.unwrap_or_default();
        out["nextSteps"] = steps.collect();
        if self.total > 1 {
            out["moreBoards"] = json!({"total": self.total, "command": "hypertask project list"});
        }
        out.to_string()
    }
}

fn step(value: &Value) -> Option<(String, String)> {
    Some((value["step"].as_str()?.to_owned(), value["command"].as_str()?.to_owned()))
}

fn guide(body: &str, json: bool) -> Option<String> {
    let hello: Value = serde_json::from_str(body).ok()?;
    let guide = Guide::parse(&hello)?;
    Some(if json { guide.json() } else { guide.text() })
}

pub fn logout(api: &dyn Api, config: &Config, path: &Path, flag_token: bool) -> Result<String, CliError> {
    if flag_token {
        return Ok(r#"{"success":true,"message":"Saved authentication unchanged"}"#.to_owned());
    }
    config.require_token()?;
    SavedConfig::read(path)?;
    api.request(Method::Delete, "/mcp/token", None).ok();
    SavedConfig::update(path, SavedConfig::sign_out)?;
    Ok(r#"{"success":true,"message":"Logged out"}"#.to_owned())
}

pub fn refresh(api: &dyn Api, path: &Path, persist: bool) -> Result<Value, CliError> {
    if persist {
        SavedConfig::read(path)?;
    }
    let reply = api.post("/mcp/token/refresh", None)?;
    let Some(token) = reply["token"].as_str().filter(|_| persist) else { return Ok(reply) };
    save_token(path, token)?;
    let mut saved = json!({"success": true, "token": token});
    if let Some(expires) = reply["expiresAt"].as_str() {
        saved["expiresAt"] = expires.into();
    }
    saved["saved"] = true.into();
    Ok(saved)
}

fn save_token(path: &Path, token: &str) -> Result<(), CliError> {
    SavedConfig::update(path, |saved| saved.set("token", Some(token)))
}

/// Swaps a saved token that expires within a week for a fresh one. A failed refresh keeps the saved token.
#[must_use]
pub fn renew(config: Config) -> Config {
    let expiring = config.token.as_ref().is_some_and(|token| expires_by(token.expose(), unix_now() + RENEW_WINDOW));
    if !config.is_saved_token || !expiring {
        return config;
    }
    let reply = LazyClient::new(&config).post("/mcp/token/refresh", None).unwrap_or_default();
    let Some(token) = reply["token"].as_str().filter(|token| !token.is_empty()) else { return config };
    if let Ok(path) = config_path() {
        save_token(&path, token).ok();
    }
    config.with_token(token)
}

fn unix_now() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX - RENEW_WINDOW)
}

fn expires_by(token: &str, deadline: i64) -> bool {
    jwt_payload(token).and_then(|payload| payload["exp"].as_i64()).is_some_and(|expiry| expiry <= deadline)
}

pub fn set_management_key(config: &Config, path: &Path, args: &ManagementKeyArgs) -> Result<String, CliError> {
    if !args.key.starts_with("htmk_") {
        return Err(usage("management key must start with htmk_"));
    }
    SavedConfig::read(path)?;
    config.require_token()?;
    SavedConfig::update(path, |saved| saved.set("managementKey", Some(&args.key)))?;
    Ok(SAVED.to_owned())
}

#[must_use]
pub fn explain_rejection(error: CliError, config: &Config, latest: Option<&str>) -> CliError {
    let token = config.token.as_ref().map_or("", SecretToken::expose);
    let is_agent = jwt_payload(token).is_some_and(|payload| agent_id(&payload).is_some());
    let step = match (config.is_saved_token, is_agent) {
        (false, _) => GIVEN_TOKEN_STEP,
        (true, true) => AGENT_STEP,
        (true, false) => LOGIN_STEP,
    };
    match latest.filter(|latest| is_newer(latest, env!("CARGO_PKG_VERSION"))) {
        Some(latest) => error.with_login_step(&format!("{step}\nUpdate available: {latest}. Run: hypertask update")),
        None => error.with_login_step(step),
    }
}

type Check = (String, bool, Option<CliError>);

fn check_hello(api: &dyn Api) -> Check {
    let unverified = |cause: CliError| ("unverified".to_owned(), false, Some(cause));
    let (code, body) = match api.request(Method::Get, "/mcp/hello", None) {
        Ok(reply) => reply,
        Err(error) => return unverified(error),
    };
    let reply: Value = serde_json::from_str(&body).unwrap_or_default();
    match code {
        200..=299 if reply["success"] == true => ("authenticated".to_owned(), true, None),
        401 => {
            let reason = reply["reason"].as_str().unwrap_or_default();
            let state = if reason.is_empty() { "invalid_token" } else { reason };
            let refused = CliError::from_status(code, reason);
            let guidance = format!("hypertask: {}\nNext: {RECOVERY_HINT}", refused.message());
            (state.to_owned(), true, Some(refused.with_stderr(guidance)))
        }
        200..=299 => unverified(CliError::Server(UNUSABLE.to_owned())),
        _ => unverified(CliError::from_status(code, "")),
    }
}

pub fn status(api: &dyn Api, config: &Config, path: &Path) -> (Value, Option<CliError>) {
    let (state, verified, failure) = if config.token.is_some() {
        check_hello(api)
    } else {
        ("missing_token".to_owned(), true, config.require_token().err())
    };
    let mut report = json!({"authenticated": failure.is_none(), "verified": verified, "status": state});
    report["hasToken"] = config.token.is_some().into();
    if failure.is_some() {
        let retry = "Could not verify this login. Check the connection and retry: hypertask status";
        report["message"] = (if verified { RECOVERY_HINT } else { retry }).into();
    }
    append_identity(&mut report, config.token.as_ref().map_or("", SecretToken::expose));
    report["apiUrl"] = config.api_url.clone().into();
    report["configPath"] = path.display().to_string().into();
    (report, failure)
}

fn agent_id(payload: &Value) -> Option<&Value> {
    Some(&payload["agentId"]).filter(|id| id.is_string() || id.as_i64().is_some())
}

fn append_identity(report: &mut Value, token: &str) {
    let payload = jwt_payload(token).filter(Value::is_object).unwrap_or_default();
    let agent = agent_id(&payload);
    report["identity"] = (if agent.is_some() { "agent" } else { "user" }).into();
    report["agentId"] = agent.cloned().unwrap_or_default();
    report["expiresAt"] = payload["exp"].as_i64().and_then(expiry).map_or(Value::Null, Value::from);
}

fn expiry(seconds: i64) -> Option<String> {
    if !(0..=253_402_300_799).contains(&seconds) {
        return None;
    }
    let clock = seconds % 86_400;
    let shifted = seconds / 86_400 + 719_468;
    let era = shifted / 146_097;
    let era_day = shifted % 146_097;
    let era_year = (era_day - era_day / 1460 + era_day / 36_524 - era_day / 146_096) / 365;
    let ordinal = era_day - (365 * era_year + era_year / 4 - era_year / 100);
    let march_month = (5 * ordinal + 2) / 153;
    let day = ordinal - (153 * march_month + 2) / 5 + 1;
    let month = if march_month < 10 { march_month + 3 } else { march_month - 9 };
    let year = era_year + era * 400 + i64::from(month <= 2);
    let (hour, minute, second) = (clock / 3600, clock % 3600 / 60, clock % 60);
    Some(format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.000Z"))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use clap::Parser;
    use ht_core::{CliError, Config};
    use serde_json::{Value, json};

    use super::{
        TokenCommand, expires_by, expiry, explain_rejection, guide, logout, refresh, set_management_key, status,
    };
    use crate::commands::device_login::fake::FakeNet;
    use crate::commands::fake::FakeApi;
    use crate::{Cli, Command};

    const AGENT_HELLO: &str = concat!(
        r#"{"success":true,"user":{"displayName":"Maria Lopez","email":"m@example.com"},"agent":{"id":"agent-1","#,
        r#""displayName":"Claude Code"},"boards":[{"id":9142,"title":"Product Launch","#,
        r#""boardUrl":"https://app.hypertask.ai/project?id=9142"}],"boardsTotal":1}"#
    );
    const AGENT_GUIDE: &str = "Signed in as Claude Code (agent of Maria Lopez)
Board: Product Launch
https://app.hypertask.ai/project?id=9142

Next steps your agent can run now:
  1. See the board:          hypertask task list --project 9142
  2. Create a first task:    hypertask task create --project 9142 --title \"My first task\"
  3. Read the board rules:   hypertask project playbook 9142

Or just ask your agent: \"What's on my Hypertask board?\"
";
    const APPROVAL: &str = concat!(
        r#"{"id":"device-fixture","approvalUrl":"http://127.0.0.1:9/approve","expiresAt":"2030-01-01T00:05:00.000Z","#,
        r#""interval":1}"#
    );

    fn scratch(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!("ht-cli-auth-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&directory).ok();
        std::fs::create_dir_all(&directory).unwrap();
        directory.join(".hypertask").join("config.json")
    }

    fn config(file: &Value, token: Option<&str>) -> Config {
        Config::resolve(file, &|_| None, token.map(str::to_owned), Some("http://127.0.0.1:9/api".into()))
    }

    fn login(input: &[&str], net: &FakeNet, file: &Value, path: &Path) -> Result<String, CliError> {
        let cli = Cli::try_parse_from(input.iter().copied()).unwrap();
        let Command::Login(args) = cli.command else { panic!("not a login command: {input:?}") };
        super::login(net, &config(file, cli.token.as_deref()), path, &args, cli.token.as_deref())
    }

    fn store(path: &Path, file: &Value) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, file.to_string()).unwrap();
    }

    fn saved(path: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn a_token_is_renewed_only_near_its_expiry() {
        let token = format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(r#"{"exp":1000}"#));
        assert!(expires_by(&token, 1000) && !expires_by(&token, 999));
        assert!(!expires_by("opaque-token", i64::MAX) && !expires_by("e30.e30.sig", i64::MAX));
    }

    #[test]
    fn guide_shows_the_agent_owner_and_exact_next_steps() {
        assert_eq!(guide(AGENT_HELLO, false).unwrap(), AGENT_GUIDE);
        let want = concat!(
            r#"{"success":true,"saved":true,"configPath":"~/.hypertask/config.json","#,
            r#""signedInAs":{"name":"Claude Code","owner":"Maria Lopez"},"board":{"id":9142,"title":"Product Launch","#,
            r#""url":"https://app.hypertask.ai/project?id=9142"},"nextSteps":[{"step":"See the board","#,
            r#""command":"hypertask task list --project 9142"},{"step":"Create a first task","#,
            r#""command":"hypertask task create --project 9142 --title \"My first task\""},"#,
            r#"{"step":"Read the board rules","command":"hypertask project playbook 9142"}]}"#
        );
        assert_eq!(guide(AGENT_HELLO, true).unwrap(), want);
    }

    #[test]
    fn guide_honours_server_steps_start_boards_and_empty_accounts() {
        let steps = concat!(
            r#"{"user":{"email":"m@example.com"},"boards":[{"id":7,"title":"Only Board","#,
            r#""boardUrl":"https://example.test/board/7"}],"nextSteps":[{"step":"Browse tasks","#,
            r#""command":"hypertask task list --project 7","tool":"x"}]}"#
        );
        let parsed: Value = serde_json::from_str(&guide(steps, true).unwrap()).unwrap();
        let browse = json!({"step": "Browse tasks", "command": "hypertask task list --project 7"});
        assert_eq!(parsed["nextSteps"], json!([browse]));
        assert!(parsed["signedInAs"].get("owner").is_none());
        let text = guide(steps, false).unwrap();
        assert!(text.contains("1. Browse tasks:") && !text.contains("create"), "{text}");
        let server_steps = r#"[{"step":"Browse tasks","command":"hypertask task list --project 7","tool":"x"}]"#;
        let empty = steps.replace(server_steps, "[]");
        assert!(guide(&empty, true).unwrap().ends_with(r#""nextSteps":[]}"#));
        assert!(!guide(&empty, false).unwrap().contains("Next steps"));
        let start = concat!(
            r#"{"user":{"email":"m@example.com"},"agent":null,"boards":[{"id":1,"title":"Alpha","#,
            r#""boardUrl":"https://app.hypertask.ai/project?id=1"}],"boardsTotal":3,"startBoard":{"id":2,"#,
            r#""title":"Beta","boardUrl":"https://app.hypertask.ai/project?id=2"}}"#
        );
        let parsed: Value = serde_json::from_str(&guide(start, true).unwrap()).unwrap();
        assert_eq!((parsed["board"]["id"].as_i64(), parsed["moreBoards"]["total"].as_i64()), (Some(2), Some(3)));
        let text = guide(start, false).unwrap();
        let head = concat!(
            "Signed in as m@example.com\nBoard: Beta\nhttps://app.hypertask.ai/project?id=2\nYou have 3 boards: ",
            "hypertask project list\n"
        );
        assert!(text.starts_with(head) && text.contains("hypertask task list --project 2"), "{text}");
        let none = r#"{"user":{"email":"m@example.com"},"agent":{"id":"agent-1"},"boards":[],"startBoard":null}"#;
        let want = concat!(
            r#"{"success":true,"saved":true,"configPath":"~/.hypertask/config.json","#,
            r#""signedInAs":{"name":"m@example.com","owner":"m@example.com"},"board":null,"nextSteps":[]}"#
        );
        assert_eq!(guide(none, true).unwrap(), want);
        let text = concat!(
            "Signed in as m@example.com (agent of m@example.com)\nNo board yet. Create one in your Hypertask web ",
            "app.\n\nOr just ask your agent: \"What's on my Hypertask board?\"\n"
        );
        assert_eq!(guide(none, false).unwrap(), text);
    }

    #[test]
    fn guide_escapes_server_strings_and_rejects_invalid_hellos() {
        let body = concat!(
            r#"{"user":{"displayName":"Maria \"M\"\nLopez"},"boards":[{"id":1,"title":"Product \"Launch\"","#,
            r#""boardUrl":"u"}]}"#
        );
        let parsed: Value = serde_json::from_str(&guide(body, true).unwrap()).unwrap();
        assert_eq!(parsed["signedInAs"]["name"], "Maria \"M\"\nLopez");
        assert_eq!(parsed["board"]["title"], "Product \"Launch\"");
        let invalid = ["not json", "null", "{}", "[]", r#"{"user":null,"boards":[]}"#];
        let refused = r#"{"success":false,"user":{"email":"m@example.com"},"boards":[]}"#;
        assert!(invalid.iter().chain([&refused]).all(|body| guide(body, true).is_none()));
    }

    #[test]
    fn token_login_saves_before_any_server_check_and_keeps_the_management_key() {
        let path = scratch("token");
        let file = json!({"managementKey": "keep-management-key"});
        store(&path, &file);
        let net = FakeNet::new(&[]);
        let printed = login(&["hypertask", "login", "--token", "fixture-token"], &net, &file, &path).unwrap();
        assert_eq!(printed, super::SAVED);
        let stored = saved(&path);
        assert_eq!(stored["token"], "fixture-token");
        assert_eq!(stored["apiUrl"], "http://127.0.0.1:9/api");
        assert_eq!(stored["managementKey"], "keep-management-key");
        assert_eq!(net.sent.borrow().len(), 1);
        let net = FakeNet::new(&[(200, AGENT_HELLO)]);
        let argv = ["hypertask", "login", "--token", "fixture-token", "--human"];
        let printed = login(&argv, &net, &file, &path).unwrap();
        assert_eq!(printed, AGENT_GUIDE);
    }

    #[test]
    fn browser_login_saves_acknowledges_and_prints_the_guide() {
        let path = scratch("browser");
        let hello = r#"{"success":true,"user":{"id":7,"email":"agent@example.test"},"boards":[]}"#;
        let pending = r#"{"error":"authorization_pending"}"#;
        let issued = r#"{"token":"issued-token"}"#;
        let replies = [(200, APPROVAL), (400, pending), (200, issued), (200, hello), (200, hello)];
        let net = FakeNet::new(&replies);
        let argv = ["hypertask", "login", "--human", "--name", " Build agent "];
        let printed = login(&argv, &net, &json!({"token": "saved-old-token"}), &path).unwrap();
        assert!(printed.starts_with("Signed in as agent@example.test\n"), "{printed}");
        assert_eq!(net.shown.borrow().as_slice(), ["Open this link to approve sign-in: http://127.0.0.1:9/approve"]);
        assert_eq!(saved(&path)["token"], "issued-token");
        let sent = net.sent.borrow();
        assert_eq!(sent[0].0, "http://127.0.0.1:9/api/cli/device/request");
        let hellos: Vec<_> = sent.iter().filter(|call| call.0.ends_with("/mcp/hello")).map(|call| &call.2).collect();
        let bearer = Some("issued-token".to_owned());
        assert_eq!(hellos, [&bearer, &bearer]);
    }

    #[test]
    fn failed_logins_leave_saved_credentials_untouched() {
        let path = scratch("denied");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"token":"saved-old-token"}"#).unwrap();
        let net = FakeNet::new(&[(200, APPROVAL), (403, r#"{"error":"access_denied"}"#)]);
        let error = login(&["hypertask", "login", "--json"], &net, &json!({}), &path).unwrap_err();
        assert_eq!((error.exit_code(), error.message()), (10, "agent sign-in was declined or is unavailable"));
        let offline = FakeNet::new(&[]);
        let bad_code = login(&["hypertask", "login", "--code", "BAD"], &offline, &json!({}), &path).unwrap_err();
        assert_eq!(bad_code.exit_code(), 2);
        assert_eq!(offline.sent.borrow().len(), 0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), r#"{"token":"saved-old-token"}"#);
    }

    #[test]
    fn logout_clears_the_saved_login_unless_a_flag_token_is_used() {
        let path = scratch("logout");
        let file = json!({"token": "t", "managementKey": "htmk_x", "error_reports": false});
        store(&path, &file);
        let api = FakeApi::new(&[]);
        assert!(logout(&api, &config(&file, None), &path, true).unwrap().contains("unchanged"));
        assert_eq!(api.lines(), [] as [String; 0]);
        let done = logout(&api, &config(&file, None), &path, false).unwrap();
        assert_eq!(done, r#"{"success":true,"message":"Logged out"}"#);
        assert_eq!(api.lines(), ["DELETE /mcp/token"]);
        assert_eq!(saved(&path), json!({"apiUrl": "https://api.hypertask.ai/api", "error_reports": false}));
        assert_eq!(logout(&api, &config(&json!({}), None), &path, false).unwrap_err().exit_code(), 10);
    }

    #[test]
    fn token_refresh_saves_only_when_the_token_came_from_disk() {
        let path = scratch("refresh");
        let reply = r#"{"success":true,"token":"fresh","expiresAt":"2030-01-01T00:00:00.000Z"}"#;
        let api = FakeApi::new(&[(200, reply), (200, reply)]);
        let want = json!({"success": true, "token": "fresh", "expiresAt": "2030-01-01T00:00:00.000Z", "saved": true});
        assert_eq!(refresh(&api, &path, true).unwrap(), want);
        assert_eq!(saved(&path)["token"], "fresh");
        let raw = refresh(&api, &path, false).unwrap();
        assert_eq!(raw, serde_json::from_str::<Value>(reply).unwrap());
        assert_eq!(api.lines(), ["POST /mcp/token/refresh", "POST /mcp/token/refresh"]);
    }

    #[test]
    fn management_keys_need_the_prefix_and_a_saved_token() {
        let path = scratch("key");
        let parse = |key: &str| {
            let cli = Cli::try_parse_from(["hypertask", "token", "set-management-key", key]).unwrap();
            let Command::Token { command: TokenCommand::SetManagementKey(args) } = cli.command else { panic!() };
            args
        };
        store(&path, &json!({"token": "t"}));
        let stored = config(&json!({"token": "from-environment"}), None);
        assert_eq!(set_management_key(&stored, &path, &parse("bad")).unwrap_err().exit_code(), 2);
        let tokenless = config(&json!({}), None);
        assert_eq!(set_management_key(&tokenless, &path, &parse("htmk_1")).unwrap_err().exit_code(), 10);
        set_management_key(&stored, &path, &parse("htmk_1")).unwrap();
        let stored = saved(&path);
        assert_eq!((&stored["token"], &stored["managementKey"]), (&json!("t"), &json!("htmk_1")));
    }

    #[test]
    fn status_reports_identity_and_exits_by_cause() {
        let path = PathBuf::from("/home/x/.hypertask/config.json");
        let agent = "h.eyJhZ2VudElkIjoiYWdlbnQtMSIsImV4cCI6MTcwMDAwMDAwMH0.s";
        let api = FakeApi::new(&[(200, r#"{"success":true}"#)]);
        let (report, failure) = status(&api, &config(&json!({}), Some(agent)), &path);
        assert!(failure.is_none());
        let keys: Vec<&str> = report.as_object().unwrap().keys().map(String::as_str).collect();
        let order = "authenticated,verified,status,hasToken,identity,agentId,expiresAt,apiUrl,configPath";
        assert_eq!(keys.join(","), order);
        assert_eq!((&report["identity"], &report["agentId"]), (&json!("agent"), &json!("agent-1")));
        assert_eq!(report["expiresAt"], "2023-11-14T22:13:20.000Z");
        let refused = FakeApi::new(&[(401, r#"{"success":false,"error":"Unauthorized"}"#)]);
        let (report, failure) = status(&refused, &config(&json!({}), Some("h.eyJhZ2VudElkIjo3fQ.s")), &path);
        assert_eq!(report["status"], "invalid_token");
        assert_eq!(failure.as_ref().map(CliError::exit_code), Some(10));
        assert_eq!((&report["identity"], &report["agentId"]), (&json!("agent"), &json!(7)));
        let offline = FakeApi::new(&[(0, "connection refused")]);
        let human = config(&json!({}), Some("h.eyJ1c2VySWQiOjQyLCJleHAiOi01fQ.s"));
        let (report, failure) = status(&offline, &human, &path);
        assert_eq!((report["status"].as_str(), report["identity"].as_str()), (Some("unverified"), Some("user")));
        let failure = failure.unwrap();
        assert_eq!((failure.message(), failure.exit_code()), ("connection refused", 8));
        let forbidden = FakeApi::new(&[(403, r#"{"error":"Forbidden"}"#)]);
        let (report, failure) = status(&forbidden, &human, &path);
        assert_eq!((report["status"].as_str(), report["verified"].as_bool()), (Some("unverified"), Some(false)));
        let failure = failure.unwrap();
        assert_eq!(failure.exit_code(), 5);
        let text = format!("{report}{}", failure.report());
        assert!(!text.contains("rotate-token"), "{text}");
        let (report, failure) = status(&FakeApi::new(&[]), &config(&json!({}), None), &path);
        assert_eq!((report["status"].as_str(), report["hasToken"].as_bool()), (Some("missing_token"), Some(false)));
        assert_eq!(failure.unwrap().exit_code(), 10);
        assert!(report["expiresAt"].is_null() && report["agentId"].is_null());
    }

    #[test]
    fn a_rejected_login_names_one_step_for_its_token_and_only_a_newer_release() {
        let agent = "h.eyJhZ2VudElkIjo3fQ.s";
        let body = r#"{"error":"Unauthorized. Older CLI? Update available: rotate-token"}"#;
        let explain = |config: &Config, latest: Option<&str>| {
            explain_rejection(CliError::from_status(401, body).with_stdout(body), config, latest).readable_report()
        };
        let person = config(&json!({"token": "t"}), None);
        let want = concat!(
            "hypertask: this login was rejected because the token is invalid or expired: Unauthorized\n",
            "Next: run 'hypertask login' (or 'hypertask status' to check your saved token)."
        );
        for latest in [None, Some(env!("CARGO_PKG_VERSION")), Some("0.2.1"), Some("not-a-version")] {
            assert_eq!(explain(&person, latest), want, "{latest:?}");
        }
        let outdated = format!("{want}\nUpdate available: 99.0.0. Run: hypertask update");
        assert_eq!(explain(&person, Some("99.0.0")), outdated);
        let saved_agent = explain(&config(&json!({"token": agent}), None), None);
        assert!(saved_agent.contains("Next: copy this agent's current token from https://"), "{saved_agent}");
        let given = explain(&config(&json!({}), Some(agent)), None);
        assert!(given.contains("Next: replace the token given with --token, HT_TOKEN"), "{given}");
        let denied = explain_rejection(CliError::from_status(403, "no"), &person, Some("99.0.0"));
        assert_eq!(denied, CliError::from_status(403, "no"));
    }

    #[test]
    fn expiry_matches_the_zig_formatter() {
        assert_eq!(expiry(0).as_deref(), Some("1970-01-01T00:00:00.000Z"));
        assert_eq!(expiry(951_782_400).as_deref(), Some("2000-02-29T00:00:00.000Z"));
        assert_eq!(expiry(253_402_300_799).as_deref(), Some("9999-12-31T23:59:59.000Z"));
        assert!(expiry(-1).is_none() && expiry(253_402_300_800).is_none());
    }
}
