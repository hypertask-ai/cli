use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use clap::Args;
use ht_core::config::config_path;
use ht_core::http::decode;
use ht_core::{Api, ApiClient, CliError, Config, SecretToken};
use serde_json::{Map, Value, json};

use crate::commands::management_key;
use crate::commands::resolve::integer_field;

const NAME_RULE: &str = "--name must contain 1 to 60 printable characters; pass --name \"My Agent\"";
const PROFILE_RULE: &str = "--profile must contain 1 to 60 printable characters; pass --profile \"work\"";
const MISSION_RULE: &str = "--mission must contain text; pass --mission \"What this agent does\"";
const BASE_URL_RULE: &str = "--base-url must be an http or https URL; pass --base-url https://api.hypertask.ai/api";
const TOO_MANY_BOARDS: &str = "--project accepts at most 100 board ids; pass only the boards this agent needs";
const NO_NAME: &str = concat!(
    "agents setup needs --name <display-name>; ",
    "run: hypertask agents setup --name \"My Agent\" --management-key <htmk_...>"
);
const NO_KEY: &str = concat!(
    "agents setup needs --management-key <htmk_...> or a saved login; ",
    "run: hypertask agents setup --name \"My Agent\" --management-key <htmk_...> ",
    "(or set HYPERTASK_MANAGEMENT_KEY, or run: hypertask login --token <token>)"
);
const CONFIG_SHOWN: &str = "~/.hypertask/config.json";
const NO_AGENT: &str = "the server did not return the new agent. Run: hypertask agents list";
const NO_ID: &str = "the server returned no agent id. Run: hypertask agents list";

#[derive(Args, Debug)]
pub struct SetupArgs {
    #[arg(long, value_name = "display-name", help = "Agent display name")]
    name: Option<String>,
    #[arg(long, value_name = "id", help = "Board id to add the agent to (repeatable or comma-separated)")]
    project: Vec<String>,
    #[arg(long, value_name = "text", allow_hyphen_values = true, help = "Agent mission text saved with the setup")]
    mission: Option<String>,
    #[arg(
        long = "management-key",
        value_name = "htmk",
        help = "Management key for this request (or HYPERTASK_MANAGEMENT_KEY)"
    )]
    management_key: Option<SecretToken>,
    #[arg(long = "base-url", value_name = "url", help = "Hypertask API base URL")]
    base_url: Option<String>,
    #[arg(long, value_name = "name", help = "Profile label saved with the setup")]
    profile: Option<String>,
    #[arg(long = "print-token", help = "Also print the new bearer token once")]
    print_token: bool,
    #[arg(long, hide = true, help = "Print a readable summary instead of JSON")]
    human: bool,
}

struct Plan {
    name: String,
    projects: Vec<i64>,
    mission: Option<String>,
    profile: Option<String>,
    api_url: String,
    saved_key: Option<SecretToken>,
    print_token: bool,
    human: bool,
}

struct Created {
    id: String,
    name: String,
    token: SecretToken,
}

type Board<'a> = (i64, &'a str, Option<&'a str>);

struct Ready<'a> {
    name: &'a str,
    owner: Option<&'a str>,
    email: Option<&'a str>,
    boards: Vec<Board<'a>>,
    total: i64,
}

pub fn run(config: &Config, args: &SetupArgs, api_url_flag: Option<&str>) -> Result<String, CliError> {
    let plan = prepare(config, args, api_url_flag)?;
    let request_key = management_key(config, args.management_key.as_ref())
        .or_else(|| config.token.clone())
        .ok_or_else(|| CliError::Usage(NO_KEY.into()))?;
    let path = config_path()?;
    let management = ApiClient::new(&plan.api_url, request_key);
    let hello = |token: &SecretToken| ApiClient::new(&plan.api_url, token.clone()).send("/mcp/hello");
    setup(&management, &hello, &plan, &path)
}

fn prepare(config: &Config, args: &SetupArgs, api_url_flag: Option<&str>) -> Result<Plan, CliError> {
    let name = printable(args.name.as_deref().ok_or_else(|| CliError::Usage(NO_NAME.into()))?, NAME_RULE)?;
    let projects = project_ids(&super::option_list(&args.project))?;
    let mission = args.mission.as_deref().map(trim);
    if mission == Some("") {
        return Err(CliError::Usage(MISSION_RULE.into()));
    }
    let profile = args.profile.as_deref().map(|profile| printable(profile, PROFILE_RULE)).transpose()?;
    let api_url = match &args.base_url {
        Some(base) => base_url(base, api_url_flag)?,
        None => config.api_url.clone(),
    };
    Ok(Plan {
        name,
        projects,
        mission: mission.map(str::to_owned),
        profile,
        api_url,
        saved_key: management_key(config, args.management_key.as_ref()),
        print_token: args.print_token,
        human: args.human,
    })
}

fn trim(text: &str) -> &str {
    text.trim_matches([' ', '\t', '\r', '\n'])
}

fn printable(raw: &str, rule: &str) -> Result<String, CliError> {
    let text = trim(raw);
    let valid = !text.is_empty() && text.len() <= 60 && text.bytes().all(|byte| (0x20..0x7f).contains(&byte));
    if valid { Ok(text.to_owned()) } else { Err(CliError::Usage(rule.into())) }
}

fn project_ids(inputs: &[String]) -> Result<Vec<i64>, CliError> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for input in inputs {
        let Some(id) = input.parse::<i64>().ok().filter(|id| *id > 0) else {
            return Err(CliError::Usage(format!(
                "--project must be a positive integer, got \"{input}\"; \
                 pass --project <board-id> (repeatable or comma-separated)"
            )));
        };
        if seen.insert(id) {
            ids.push(id);
        }
    }
    if ids.len() > 100 {
        return Err(CliError::Usage(TOO_MANY_BOARDS.into()));
    }
    Ok(ids)
}

fn base_url(raw: &str, api_url_flag: Option<&str>) -> Result<String, CliError> {
    let normalized = trim(raw).trim_end_matches('/');
    if !valid_base_url(normalized) {
        return Err(CliError::Usage(BASE_URL_RULE.into()));
    }
    if api_url_flag.is_some_and(|flag| trim(flag).trim_end_matches('/') != normalized) {
        return Err(CliError::Usage("--base-url and --api-url disagree; pass only one".into()));
    }
    Ok(normalized.to_owned())
}

fn valid_base_url(value: &str) -> bool {
    if value.is_empty() || value.bytes().any(|byte| byte <= b' ' || byte == 0x7f) {
        return false;
    }
    let Some((scheme, rest)) = value.split_once("://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let host = host.rsplit_once(':').map_or(host, |(name, _)| name);
    !host.is_empty() && (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
}

type Hello<'a> = &'a dyn Fn(&SecretToken) -> Result<(u16, String), CliError>;

fn setup(management: &dyn Api, hello: Hello, plan: &Plan, path: &Path) -> Result<String, CliError> {
    let mut body = json!({"display_name": plan.name});
    if !plan.projects.is_empty() {
        body["project_ids"] = plan.projects.clone().into();
    }
    body["role"] = "write".into();
    let created = parse_created(&management.post("/mcp/admin/agents", Some(&body))?, &plan.name)?;
    let unsaved = |err: io::Error| CliError::Config(format!("cannot save {}: {err}", path.display()));
    save(path, plan, &created.token).map_err(unsaved)?;
    let (status, text) = hello(&created.token)?;
    let reply = decode(status, &text).inspect_err(|_| {
        eprintln!(
            "agent {} was created and its token was saved; sign-in check failed. Run: hypertask status",
            created.id
        );
    })?;
    let ready = ready(&reply, &created)?;
    Ok(if plan.human { text_summary(&ready, &created, plan) } else { json_summary(&ready, &created, plan) })
}

fn parse_created(reply: &Value, requested: &str) -> Result<Created, CliError> {
    let agent = reply.get("agent").filter(|agent| agent.is_object());
    let agent = agent.ok_or_else(|| CliError::Server(NO_AGENT.into()))?;
    let id = agent["id"].as_str().filter(|id| !id.is_empty());
    let id = id.ok_or_else(|| CliError::Server(NO_ID.into()))?;
    let token = reply["token"].as_str().or_else(|| agent["token"].as_str()).filter(|token| !token.is_empty());
    let Some(token) = token else {
        return Err(CliError::Server(format!(
            "the server created agent {id} but returned no bearer token. \
             Run: hypertask agents rotate-token --id {id} --management-key <htmk_...>"
        )));
    };
    let name = agent["display_name"].as_str().or_else(|| agent["displayName"].as_str()).unwrap_or(requested);
    Ok(Created { id: id.to_owned(), name: name.to_owned(), token: SecretToken::from(token.to_owned()) })
}

fn save(path: &Path, plan: &Plan, token: &SecretToken) -> io::Result<()> {
    let existing: Value = fs::read(path).ok().and_then(|raw| serde_json::from_slice(&raw).ok()).unwrap_or_default();
    let mut config = Map::new();
    config.insert("token".into(), token.expose().into());
    if let Some(key) = &plan.saved_key {
        config.insert("managementKey".into(), key.expose().into());
    }
    config.insert("apiUrl".into(), plan.api_url.as_str().into());
    if let Some(mission) = &plan.mission {
        config.insert("mission".into(), mission.as_str().into());
    }
    if let Some(profile) = &plan.profile {
        config.insert("profile".into(), profile.as_str().into());
    }
    config.insert("error_reports".into(), existing["error_reports"].as_bool().unwrap_or(true).into());
    if let Some(directory) = path.parent() {
        secure_directory(directory)?;
    }
    let mut pending = path.as_os_str().to_owned();
    pending.push(format!(".tmp-{:x}", RandomState::new().hash_one((std::process::id(), SystemTime::now()))));
    let pending = PathBuf::from(pending);
    let written = write_private(&pending, &Value::Object(config).to_string()).and_then(|()| fs::rename(&pending, path));
    if written.is_err() {
        fs::remove_file(&pending).ok();
    }
    written
}

fn secure_directory(directory: &Path) -> io::Result<()> {
    let made = fs::create_dir(directory);
    if made.as_ref().is_err_and(|err| err.kind() != io::ErrorKind::AlreadyExists) {
        return made;
    }
    #[cfg(unix)]
    fs::set_permissions(directory, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(text.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()
}

fn ready<'a>(reply: &'a Value, created: &'a Created) -> Result<Ready<'a>, CliError> {
    let agent = &reply["agent"];
    let Some(hello_id) = agent["id"].as_str() else {
        return Err(CliError::Server(format!(
            "agent {} was created and its token was saved, \
             but the sign-in check returned an unexpected response. Run: hypertask status",
            created.id
        )));
    };
    if hello_id != created.id {
        return Err(CliError::Server(format!(
            "setup could not verify agent {0}: the server answered for agent {hello_id}. \
             Run: hypertask agents rotate-token --id {0} --management-key <htmk_...>",
            created.id
        )));
    }
    let user = &reply["user"];
    let boards: Vec<Board> = reply["boards"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|board| {
            let title = board["title"].as_str().or_else(|| board["name"].as_str()).unwrap_or_default();
            Some((integer_field(board, "id")?, title, board["boardUrl"].as_str().or_else(|| board["url"].as_str())))
        })
        .collect();
    let listed = reply["boards"].as_array().map_or(0, Vec::len);
    Ok(Ready {
        name: agent["displayName"].as_str().or_else(|| agent["display_name"].as_str()).unwrap_or(&created.name),
        owner: user["displayName"].as_str().or_else(|| user["email"].as_str()),
        email: user["email"].as_str(),
        total: integer_field(reply, "boardsTotal").unwrap_or_else(|| i64::try_from(listed).unwrap_or(i64::MAX)),
        boards,
    })
}

fn json_summary(ready: &Ready, created: &Created, plan: &Plan) -> String {
    let name = ready.name;
    let mut out = json!({"success": true, "ready": true, "verified": true, "name": name, "id": created.id});
    out["agent"] = json!({"id": created.id, "name": name, "displayName": name});
    if let Some(owner) = ready.owner {
        out["owner"] = json!({"displayName": owner});
        if let Some(email) = ready.email {
            out["owner"]["email"] = email.into();
        }
    }
    out["configPath"] = CONFIG_SHOWN.into();
    out["apiUrl"] = plan.api_url.as_str().into();
    out["saved"] = true.into();
    if let Some(mission) = &plan.mission {
        out["mission"] = mission.as_str().into();
    }
    if let Some(profile) = &plan.profile {
        out["profile"] = profile.as_str().into();
    }
    let rows = ready.boards.iter().map(|&(id, title, url)| {
        let mut row = json!({"id": id, "title": title});
        if let Some(url) = url {
            row["url"] = url.into();
        }
        row
    });
    out["boards"] = rows.collect::<Vec<_>>().into();
    out["boardsTotal"] = ready.total.into();
    if plan.print_token {
        out["token"] = created.token.expose().into();
    }
    out.to_string()
}

fn text_summary(ready: &Ready, created: &Created, plan: &Plan) -> String {
    let mut text = format!("Agent ready: {} ({})\n", ready.name, created.id);
    if let Some(profile) = &plan.profile {
        let _ = writeln!(text, "Profile: {profile}");
    }
    if let Some(mission) = &plan.mission {
        let _ = writeln!(text, "Mission: {mission}");
    }
    match (ready.owner, ready.email) {
        (Some(owner), Some(email)) => {
            let _ = writeln!(text, "Owner: {owner} ({email})");
        }
        (Some(owner), None) => {
            let _ = writeln!(text, "Owner: {owner}");
        }
        (None, _) => {}
    }
    let listed: Vec<String> = ready
        .boards
        .iter()
        .map(|&(id, title, _)| if title.is_empty() { id.to_string() } else { format!("{id} {title}") })
        .collect();
    let _ = writeln!(text, "Boards: {}", if listed.is_empty() { "none".to_owned() } else { listed.join(", ") });
    let _ = writeln!(text, "Saved to {CONFIG_SHOWN} for {}", plan.api_url);
    if plan.print_token {
        let _ = writeln!(text, "Token: {}", created.token.expose());
    }
    text
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use clap::Parser;
    use ht_core::{Api, CliError, Config, Method, SecretToken};
    use serde_json::{Value, json};

    use super::{Plan, SetupArgs, prepare, setup};
    use crate::commands::agents::AgentsCommand;
    use crate::commands::fake::FakeApi;
    use crate::{Cli, Command};

    const CREATED: &str =
        r#"{"success":true,"agent":{"id":"agent-1","display_name":"Release Agent"},"token":"new-agent-token"}"#;
    const USER: &str = r#""user":{"id":6,"displayName":"Maria Lopez","email":"m@example.com"}"#;
    const BOARDS: &str =
        r#""boards":[{"id":15,"title":"Launch","boardUrl":"https://x.test/15"},{"id":42,"name":"Docs"}]"#;

    fn hello(agent: &str) -> String {
        format!(r#"{{"success":true,{USER},"agent":{{"id":"{agent}","displayName":"Release Agent"}},{BOARDS}}}"#)
    }

    fn args(flags: &[&str]) -> Box<SetupArgs> {
        let full = [&["hypertask", "agents", "setup"][..], flags].concat();
        let Command::Agents { command } = Cli::try_parse_from(full).unwrap().command else { panic!("{flags:?}") };
        let AgentsCommand::Setup(args) = command else { panic!("{flags:?}") };
        args
    }

    fn config() -> Config {
        let file = json!({"token": "old-token", "managementKey": "htmk_saved"});
        Config::resolve(&file, &|_| None, None, Some("https://example.test/api".into()))
    }

    fn plan(flags: &[&str]) -> Plan {
        prepare(&config(), &args(flags), None).unwrap()
    }

    fn scratch(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!("ht-setup-{name}-{}", std::process::id()));
        fs::remove_dir_all(&directory).ok();
        fs::create_dir_all(&directory).unwrap();
        directory.join("config.json")
    }

    fn refusal(flags: &[&str], api_url: Option<&str>) -> String {
        match prepare(&config(), &args(flags), api_url) {
            Err(CliError::Usage(message)) => message,
            Err(other) => panic!("{other:?}"),
            Ok(_) => panic!("{flags:?} was accepted"),
        }
    }

    fn hello_from(api: &FakeApi) -> impl Fn(&SecretToken) -> Result<(u16, String), CliError> + '_ {
        move |token| {
            assert_eq!(token.expose(), "new-agent-token");
            api.request(Method::Get, "/mcp/hello", None)
        }
    }

    fn saved(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn setup_rejects_bad_input_before_any_request() {
        let long = "a".repeat(61);
        let cases: [(&[&str], &str); 7] = [
            (&[], "--name <display-name>"),
            (&["--name", "   "], "--name must contain 1 to 60 printable characters"),
            (&["--name", "Agent", "--project", "0"], "--project must be a positive integer"),
            (&["--name", "Agent", "--project", "abc"], "--project must be a positive integer"),
            (&["--name", "Agent", "--base-url", "ftp://example.test"], "--base-url must be an http or https URL"),
            (&["--name", "Agent", "--mission", "   "], "--mission must contain text"),
            (&["--name", "Agent", "--profile", &long], "--profile must contain 1 to 60 printable characters"),
        ];
        for (flags, expected) in cases {
            assert!(refusal(flags, None).contains(expected), "{flags:?}");
        }
        let disagree = refusal(&["--name", "A", "--base-url", "https://a.test/api"], Some("https://b.test/api"));
        assert!(disagree.contains("--base-url and --api-url disagree"), "{disagree}");
        assert!(refusal(&["--name", "Agént"], None).contains("printable"));
    }

    #[test]
    fn setup_creates_saves_and_verifies_the_agent() {
        let path = scratch("flow");
        fs::write(&path, r#"{"token":"old","error_reports":false}"#).unwrap();
        let plan = plan(&[
            "--name",
            "Release Agent",
            "--project",
            "15,42",
            "--project",
            "15",
            "--mission",
            "Ship releases",
            "--profile",
            "release",
            "--management-key",
            "htmk_test",
            "--base-url",
            "https://example.test/api/",
        ]);
        let reply = hello("agent-1");
        let api = FakeApi::new(&[(200, CREATED), (200, reply.as_str())]);
        let printed = setup(&api, &hello_from(&api), &plan, &path).unwrap();
        let body = json!({"display_name": "Release Agent", "project_ids": [15, 42], "role": "write"});
        assert_eq!(api.calls()[0], (Method::Post, "/mcp/admin/agents".into(), Some(body)));
        assert_eq!(api.lines(), ["POST /mcp/admin/agents", "GET /mcp/hello"]);
        assert!(!printed.contains("new-agent-token"), "{printed}");
        let shown: Value = serde_json::from_str(&printed).unwrap();
        assert_eq!((shown["name"].as_str(), shown["id"].as_str()), (Some("Release Agent"), Some("agent-1")));
        let launch = json!({"id": 15, "title": "Launch", "url": "https://x.test/15"});
        assert_eq!(shown["boards"], json!([launch, {"id": 42, "title": "Docs"}]));
        assert_eq!(shown["owner"], json!({"displayName": "Maria Lopez", "email": "m@example.com"}));
        let expected = json!({
            "token": "new-agent-token",
            "managementKey": "htmk_test",
            "apiUrl": "https://example.test/api",
            "mission": "Ship releases",
            "profile": "release",
            "error_reports": false
        });
        assert_eq!(saved(&path), expected);
    }

    #[test]
    fn print_token_and_human_output_show_what_was_asked() {
        let path = scratch("print");
        let reply = hello("agent-1");
        let api = FakeApi::new(&[(200, CREATED), (200, reply.as_str())]);
        let printed = setup(&api, &hello_from(&api), &plan(&["--name", "Release Agent", "--print-token"]), &path);
        assert!(printed.unwrap().contains("new-agent-token"));
        let file = saved(&path);
        assert_eq!(file["managementKey"], "htmk_saved");
        assert_eq!(file["error_reports"], true);
        let api = FakeApi::new(&[(200, CREATED), (200, reply.as_str())]);
        let text = setup(&api, &hello_from(&api), &plan(&["--name", "Release Agent", "--human"]), &path).unwrap();
        assert!(text.starts_with("Agent ready: Release Agent (agent-1)\n"), "{text}");
        assert!(text.contains("Owner: Maria Lopez (m@example.com)\nBoards: 15 Launch, 42 Docs\n"), "{text}");
    }

    #[test]
    fn setup_refuses_a_reply_for_another_agent_or_without_a_token() {
        let path = scratch("refuse");
        let plan = plan(&["--name", "Release Agent"]);
        let other = hello("agent-2");
        let api = FakeApi::new(&[(200, CREATED), (200, other.as_str())]);
        let error = setup(&api, &hello_from(&api), &plan, &path).unwrap_err();
        assert!(error.render(false).contains("the server answered for agent agent-2"), "{error:?}");
        let tokenless = r#"{"success":true,"agent":{"id":"agent-1"}}"#;
        let api = FakeApi::new(&[(200, tokenless)]);
        let error = setup(&api, &hello_from(&api), &plan, &path).unwrap_err();
        assert!(error.render(false).contains("returned no bearer token"), "{error:?}");
        assert_eq!(api.lines(), ["POST /mcp/admin/agents"]);
    }
}
