use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use ht_core::http::decode;
use ht_core::{CliError, Method, Query};
use serde_json::{Value, json};
use signal_hook::consts::{SIGINT, SIGTERM};

use super::state;
use super::{DevArgs, Session};
use crate::commands::{positive, usage};

const TUNNEL_WAIT: Duration = Duration::from_secs(30);
const TUNNEL_POLL: Duration = Duration::from_millis(200);
const INSTALL_WAIT: Duration = Duration::from_secs(120);
const INSTALL_RETRY: Duration = Duration::from_secs(3);
const LOG_LIMIT: u64 = 256 * 1024;
const NO_WINDOWS: &str = concat!(
    "`hypertask agent dev` is not available on Windows yet. Run it from WSL or a POSIX shell; ",
    "`hypertask agent replay` works everywhere."
);
const NO_TUNNEL: &str = "Install cloudflared, or pass --tunnel-url with your own public https tunnel";

type Pause<'a> = &'a dyn Fn(Duration);

#[derive(Debug, PartialEq, Eq)]
pub enum Install {
    Live,
    Stopped,
    Refused(CliError),
    Unknown(CliError),
}

struct Tunnel {
    child: Child,
}

impl Tunnel {
    fn start(port: u64, log: &Path) -> Result<(Self, String), CliError> {
        fs::remove_file(log).ok();
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        let output = state::private(&mut options).open(log).map_err(|err| state::io_error(log, &err))?;
        let errors = output.try_clone().map_err(|err| state::io_error(log, &err))?;
        let child = Command::new("cloudflared")
            .args(["tunnel", "--url", &format!("http://localhost:{port}")])
            .stdin(Stdio::null())
            .stdout(output)
            .stderr(errors)
            .spawn()
            .map_err(|err| CliError::Config(format!("could not start a tunnel ({err}). {NO_TUNNEL}")))?;
        let tunnel = Self { child };
        let mut waited = Duration::ZERO;
        while waited < TUNNEL_WAIT {
            thread::sleep(TUNNEL_POLL);
            waited += TUNNEL_POLL;
            if let Some(url) = read_log(log).as_deref().and_then(find_tunnel_url) {
                return Ok((tunnel, url.to_owned()));
            }
        }
        Err(CliError::Server(format!(
            "the tunnel did not report a public address within {} seconds; see {}",
            TUNNEL_WAIT.as_secs(),
            log.display()
        )))
    }

    fn exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            signal("-TERM", i64::from(self.child.id()));
            self.child.wait().ok();
        }
    }
}

fn read_log(path: &Path) -> Option<String> {
    let mut raw = Vec::new();
    File::open(path).ok()?.take(LOG_LIMIT).read_to_end(&mut raw).ok()?;
    Some(String::from_utf8_lossy(&raw).into_owned())
}

fn signal(flag: &str, pid: i64) -> bool {
    Command::new("sh")
        .args(["-c", "kill \"$1\" \"$2\"", "sh", flag, &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[must_use]
pub fn process_is_alive(pid: i64) -> bool {
    pid > 0 && signal("-0", pid)
}

#[must_use]
pub fn safe_state_name(value: &str) -> bool {
    (1..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

pub fn tunnel_path(value: &str) -> Result<&str, CliError> {
    if !value.starts_with('/') {
        return Err(usage("--path must start with /"));
    }
    if value.bytes().any(|byte| byte == b'?' || byte == b'#' || byte <= 0x20 || byte > 0x7e) {
        return Err(usage("--path must be a plain path, with no query string or fragment"));
    }
    Ok(value)
}

pub fn public_url(value: &str) -> Result<&str, CliError> {
    let trimmed = value.trim_end_matches('/');
    if !trimmed.starts_with("https://") || trimmed.len() < "https://a.b".len() {
        return Err(usage("the tunnel URL must be a public https URL"));
    }
    Ok(trimmed)
}

#[must_use]
pub fn find_tunnel_url(text: &str) -> Option<&str> {
    let mut rest = text;
    while let Some(start) = rest.find("https://") {
        let candidate = &rest[start..];
        let end = candidate.bytes().position(|byte| byte <= 0x20 || byte == b'"' || byte == 0x7f);
        let end = end.unwrap_or(candidate.len());
        let url = candidate[..end].trim_end_matches(['/', '.', ',']);
        if url.ends_with(".trycloudflare.com") {
            return Some(url);
        }
        rest = &candidate[end.max(1)..];
    }
    None
}

#[must_use]
pub fn host_not_resolved_yet(status: u16, body: &str) -> bool {
    let reply: Value = serde_json::from_str(body).unwrap_or_default();
    let message = reply["error"].as_str().unwrap_or_default();
    status == 400 && (message.contains("could not be resolved") || message.contains("did not resolve"))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn state_path(session: &Session, agent: &str) -> Result<PathBuf, CliError> {
    if !safe_state_name(agent) {
        return Err(usage("--agent must be an agent id (letters, digits, dashes)"));
    }
    let home = (session.env)("HOME")
        .ok_or_else(|| CliError::Config("HOME is not set, so the previous webhook URL cannot be saved".into()))?;
    let base = PathBuf::from(home).join(".local").join("state").join("hypertask-agent");
    let directory = base.join(state::endpoint(session.api_url)).join("agent-dev");
    fs::create_dir_all(&directory).map_err(|err| state::io_error(&directory, &err))?;
    Ok(directory.join(format!("{agent}.json")))
}

fn save(temporary: &Path, path: &Path, text: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    let mut file = state::private(&mut options).open(temporary)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(temporary, path)
}

fn write_saved(path: &Path, previous: Option<&str>, installed: &str) -> Result<(), CliError> {
    let body = json!({"previous": previous, "installed": installed, "pid": std::process::id()});
    save(&with_suffix(path, ".tmp"), path, &body.to_string()).map_err(|err| state::io_error(path, &err))
}

fn read_saved(path: &Path) -> Option<Value> {
    let mut raw = String::new();
    File::open(path).ok()?.take(8 * 1024).read_to_string(&mut raw).ok()?;
    serde_json::from_str(&raw).ok()
}

fn current_url(session: &Session, agent: &str) -> Result<Option<String>, CliError> {
    let mut path = Query::new("/mcp/webhooks");
    path.add("agent_id", agent);
    let reply = session.api.get(path.as_str())?;
    Ok(reply["subscription"]["url"].as_str().map(str::to_owned))
}

fn configure(session: &Session, agent: &str, url: &str) -> Result<(u16, String), CliError> {
    let body = json!({"action": "configure", "agent_id": agent, "url": url});
    session.api.request(Method::Post, "/mcp/webhooks", Some(&body))
}

pub fn install_url(session: &Session, agent: &str, url: &str, stop: &AtomicBool, pause: Pause) -> Install {
    let mut waited = Duration::ZERO;
    let mut announced = false;
    while !stop.load(Ordering::SeqCst) {
        let (status, body) = match configure(session, agent, url) {
            Ok(reply) => reply,
            Err(error) => return Install::Unknown(error),
        };
        let Err(error) = decode(status, &body) else { return Install::Live };
        if !host_not_resolved_yet(status, &body) {
            return if (400..500).contains(&status) { Install::Refused(error) } else { Install::Unknown(error) };
        }
        if waited >= INSTALL_WAIT {
            return Install::Refused(usage(format!(
                "Hypertask still could not resolve {url} after {} seconds. \
                 Check the tunnel is up, or pass --tunnel-url with a hostname that already resolves.",
                INSTALL_WAIT.as_secs()
            )));
        }
        if !announced {
            eprintln!("waiting for {url} to appear in public DNS; Hypertask refuses a webhook URL it cannot resolve");
            announced = true;
        }
        pause(INSTALL_RETRY);
        waited += INSTALL_RETRY;
    }
    Install::Stopped
}

pub fn restore(session: &Session, agent: &str, path: &Path, installed: &str, previous: Option<&str>) {
    let live = match current_url(session, agent) {
        Ok(live) => live,
        Err(error) => {
            eprintln!("could not read the webhook back ({}); the saved URL stays in {}", error.kind(), path.display());
            return;
        }
    };
    if live.as_deref() != Some(installed) {
        eprintln!("the webhook URL changed while this session ran, so it was left alone");
        fs::remove_file(path).ok();
        return;
    }
    if let Some(previous) = previous {
        if let Err(error) = configure(session, agent, previous).and_then(|(status, body)| decode(status, &body)) {
            eprintln!(
                "could not restore {previous} ({}); it is saved in {} and the next `hypertask agent dev` retries",
                error.kind(),
                path.display()
            );
            return;
        }
        eprintln!("restored the webhook URL to {previous}");
    }
    fs::remove_file(path).ok();
}

pub fn recover_stale(session: &Session, agent: &str, path: &Path) -> Result<(), CliError> {
    let Some(saved) = read_saved(path) else { return Ok(()) };
    let Some(installed) = saved["installed"].as_str() else {
        fs::remove_file(path).ok();
        return Ok(());
    };
    let pid = saved["pid"].as_i64().unwrap_or(0);
    if process_is_alive(pid) {
        return Err(usage(format!(
            "`hypertask agent dev` is already running for agent {agent} as process {pid}. Stop it first."
        )));
    }
    eprintln!("a previous `hypertask agent dev` session did not shut down cleanly; restoring first");
    restore(session, agent, path, installed, saved["previous"].as_str());
    Ok(())
}

fn stop_flag() -> Result<Arc<AtomicBool>, CliError> {
    let stop = Arc::new(AtomicBool::new(false));
    for number in [SIGINT, SIGTERM] {
        signal_hook::flag::register(number, Arc::clone(&stop))
            .map_err(|err| CliError::Config(format!("cannot catch Ctrl-C: {err}")))?;
    }
    Ok(stop)
}

fn watch(stop: &AtomicBool, tunnel: &mut Option<Tunnel>, log: &Path) {
    while !stop.load(Ordering::SeqCst) {
        thread::sleep(TUNNEL_POLL);
        if tunnel.as_mut().is_some_and(Tunnel::exited) {
            eprintln!("the tunnel exited; putting the webhook URL back. See {}", log.display());
            return;
        }
    }
}

fn no_webhook(agent: &str) -> CliError {
    CliError::NotFound(format!(
        "agent {agent} has no webhook yet. \
         Run `hypertask webhook configure --agent {agent} --url <https url> \
         --event run.created --event run.prompted` first: that call is the only place the webhook secret is shown."
    ))
}

pub fn dev(session: &Session, args: &DevArgs) -> Result<String, CliError> {
    if cfg!(windows) {
        return Err(usage(NO_WINDOWS));
    }
    let agent = args.agent.as_str();
    let port = positive(&args.port, "port")?;
    if port > 65_535 {
        return Err(usage("--port must be below 65536"));
    }
    let path = tunnel_path(args.path.as_deref().unwrap_or("/"))?;
    let saved = state_path(session, agent)?;
    recover_stale(session, agent, &saved)?;
    let previous = current_url(session, agent)?.ok_or_else(|| no_webhook(agent))?;
    let log = with_suffix(&saved, ".log");
    let (public, mut tunnel) = match &args.tunnel_url {
        Some(url) => (public_url(url)?.to_owned(), None),
        None => Tunnel::start(port, &log).map(|(tunnel, url)| (url, Some(tunnel)))?,
    };
    let installed = format!("{}{path}", public_url(&public)?);
    let stop = stop_flag()?;
    write_saved(&saved, Some(previous.as_str()), &installed)?;
    match install_url(session, agent, &installed, &stop, &thread::sleep) {
        Install::Live => {}
        Install::Stopped => {
            fs::remove_file(&saved).ok();
            eprintln!("stopped before the webhook URL changed; {previous} is untouched");
            return Ok(String::new());
        }
        Install::Refused(error) => {
            fs::remove_file(&saved).ok();
            return Err(error);
        }
        Install::Unknown(error) => return Err(error),
    }
    let summary = json!({"success": true, "agentId": agent, "url": installed, "previousUrl": previous, "port": port});
    (session.out)(&summary.to_string());
    eprintln!("listening. Press Ctrl-C to put {previous} back.");
    watch(&stop, &mut tunnel, &log);
    restore(session, agent, &saved, &installed, Some(previous.as_str()));
    Ok(String::new())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::AtomicBool;

    use serde_json::json;

    use super::{
        Install, find_tunnel_url, host_not_resolved_yet, install_url, process_is_alive, public_url, recover_stale,
        restore, safe_state_name, tunnel_path,
    };
    use crate::commands::agent::Session;
    use crate::commands::agent::tests::{Fixture, Sent, drive, get, post, scratch};
    use crate::commands::fake::FakeApi;

    const RESOLVING: &str = r#"{"success":false,"error":"url host could not be resolved","field":"url"}"#;
    const LIVE: &str = r#"{"subscription":{"url":"https://a.trycloudflare.com/hook"}}"#;

    fn with_session<T>(api: &FakeApi, work: impl FnOnce(&Session) -> T) -> T {
        let session = Session {
            api,
            api_url: "https://api.hypertask.ai/api",
            env: &|_| None,
            out: &|_| {},
            deliver: &|_, _, _| Ok(200),
            now: 0,
        };
        work(&session)
    }

    fn configure(url: &str) -> Sent {
        post("/mcp/webhooks", json!({"action": "configure", "agent_id": "a1", "url": url}))
    }

    fn lines(api: &FakeApi) -> Vec<Sent> {
        api.calls().into_iter().map(|(method, path, body)| (method.as_str().to_owned(), path, body)).collect()
    }

    #[test]
    fn dev_input_checks_match_the_zig_cli() {
        assert!(!safe_state_name("../../etc/passwd"));
        assert!(!safe_state_name(""));
        assert!(safe_state_name("95a19a8a-5c0b-4d65-93a6-71b8b283b536"));
        assert!(["webhook", "/hook?token=1", "/hook#f", "/a b"].iter().all(|bad| tunnel_path(bad).is_err()));
        assert_eq!(tunnel_path("/hook").unwrap(), "/hook");
        assert!(public_url("http://localhost:3000").is_err());
        assert!(public_url("https://").is_err());
        assert_eq!(public_url("https://a.trycloudflare.com/").unwrap(), "https://a.trycloudflare.com");
        assert!(cfg!(windows) || process_is_alive(i64::from(std::process::id())));
        assert!(!process_is_alive(0));
        assert!(!process_is_alive(-1));
    }

    #[test]
    fn the_tunnel_address_is_read_out_of_cloudflared_output() {
        let log = "2026-09-06T13:00:00Z INF Requesting new quick Tunnel on trycloudflare.com...\n\
                   2026-09-06T13:00:02Z INF |  https://odd-fox-runs-here.trycloudflare.com  |\n";
        assert_eq!(find_tunnel_url(log), Some("https://odd-fox-runs-here.trycloudflare.com"));
        assert_eq!(find_tunnel_url("see \"https://b.trycloudflare.com/\"."), Some("https://b.trycloudflare.com"));
        assert_eq!(find_tunnel_url("INF connecting to https://api.cloudflare.com/x"), None);
        assert_eq!(find_tunnel_url(""), None);
    }

    #[test]
    fn only_the_resolver_rejection_is_waited_out() {
        assert!(host_not_resolved_yet(400, RESOLVING));
        assert!(host_not_resolved_yet(400, r#"{"success":false,"error":"url host did not resolve"}"#));
        assert!(!host_not_resolved_yet(400, r#"{"error":"url host resolves to a private or reserved address"}"#));
        assert!(!host_not_resolved_yet(400, r#"{"error":"url must use HTTPS"}"#));
        assert!(!host_not_resolved_yet(404, r#"{"error":"Agent not found or access denied"}"#));
        assert!(!host_not_resolved_yet(502, "<html><body>502: the host could not be resolved</body></html>"));
        assert!(!host_not_resolved_yet(400, "not json at all"));
    }

    #[test]
    fn install_waits_out_dns_and_tells_refusals_from_unknown_failures() {
        let url = "https://a.trycloudflare.com/hook";
        let idle = AtomicBool::new(false);
        let run = |replies: &[(u16, &str)], stop: &AtomicBool| {
            let api = FakeApi::new(replies);
            let outcome = with_session(&api, |session| install_url(session, "a1", url, stop, &|_| {}));
            (outcome, api.calls().len())
        };
        assert_eq!(run(&[(400, RESOLVING), (200, r#"{"success":true}"#)], &idle), (Install::Live, 2));
        let (outcome, calls) = run(&[(400, r#"{"success":false,"error":"url must use HTTPS"}"#)], &idle);
        assert!(matches!(outcome, Install::Refused(error) if error.exit_code() == 2));
        assert_eq!(calls, 1);
        let (outcome, _) = run(&[(502, "bad gateway")], &idle);
        assert!(matches!(outcome, Install::Unknown(error) if error.exit_code() == 7));
        let (outcome, calls) = run(&[(400, RESOLVING); 41], &idle);
        assert!(matches!(outcome, Install::Refused(error) if error.exit_code() == 2));
        assert_eq!(calls, 41);
        assert_eq!(run(&[], &AtomicBool::new(true)), (Install::Stopped, 0));
        let api = FakeApi::new(&[(200, "")]);
        with_session(&api, |session| install_url(session, "a1", url, &idle, &|_| {}));
        assert_eq!(lines(&api), [configure(url)]);
    }

    #[test]
    fn restore_puts_the_old_url_back_only_while_ours_is_live() {
        let directory = scratch("dev-restore");
        let path = directory.join("a1.json");
        let installed = "https://a.trycloudflare.com/hook";
        let check = |replies: &[(u16, &str)], kept: bool| {
            fs::write(&path, "{}").unwrap();
            let api = FakeApi::new(replies);
            with_session(&api, |session| restore(session, "a1", &path, installed, Some("https://old.example/hook")));
            assert_eq!(path.exists(), kept);
            lines(&api)
        };
        let calls = check(&[(200, LIVE), (200, r#"{"success":true}"#)], false);
        assert_eq!(calls, [get("/mcp/webhooks?agent_id=a1"), configure("https://old.example/hook")]);
        let moved = r#"{"subscription":{"url":"https://someone.else/hook"}}"#;
        assert_eq!(check(&[(200, moved)], false), [get("/mcp/webhooks?agent_id=a1")]);
        assert_eq!(check(&[(404, r#"{"error":"gone"}"#)], true).len(), 1);
        assert_eq!(check(&[(200, LIVE), (500, r#"{"error":"down"}"#)], true).len(), 2);
    }

    #[test]
    fn a_state_file_from_a_live_session_is_never_taken_over() {
        let directory = scratch("dev-stale");
        let path = directory.join("a1.json");
        let recover = |saved: Option<serde_json::Value>, replies: &[(u16, &str)]| {
            fs::remove_file(&path).ok();
            if let Some(saved) = saved {
                fs::write(&path, saved.to_string()).unwrap();
            }
            let api = FakeApi::new(replies);
            let result = with_session(&api, |session| recover_stale(session, "a1", &path));
            (result.map_err(|error| error.exit_code()), lines(&api), path.exists())
        };
        let live = json!({"previous": "https://old.example/hook", "installed": "x", "pid": std::process::id()});
        if cfg!(unix) {
            assert_eq!(recover(Some(live), &[]), (Err(2), vec![], true));
        }
        assert_eq!(recover(None, &[]), (Ok(()), vec![], false));
        assert_eq!(recover(Some(json!({"pid": 1})), &[]), (Ok(()), vec![], false));
        let installed = "https://a.trycloudflare.com/hook";
        let dead = json!({"previous": "https://old.example/hook", "installed": installed, "pid": 0});
        let (result, calls, exists) = recover(Some(dead), &[(200, LIVE), (200, r#"{"success":true}"#)]);
        assert_eq!((result, exists), (Ok(()), false));
        assert_eq!(calls, [get("/mcp/webhooks?agent_id=a1"), configure("https://old.example/hook")]);
    }

    #[test]
    fn dev_refuses_bad_input_before_touching_the_webhook() {
        let home = scratch("dev-home").display().to_string();
        let env = [("HOME", home.as_str())];
        for args in [
            &["dev", "--agent", "a1", "--port", "0"][..],
            &["dev", "--agent", "a1", "--port", "70000"],
            &["dev", "--agent", "a1", "--port", "abc"],
            &["dev", "--agent", "a1", "--port", "3000", "--path", "hook"],
            &["dev", "--agent", "../a1", "--port", "3000"],
        ] {
            let outcome = drive(args, &Fixture { env: &env, ..Fixture::default() });
            assert_eq!((outcome.code(), outcome.calls.len()), (Some(2), 0), "{args:?}");
        }
        let outcome = drive(&["dev", "--agent", "a1", "--port", "3000"], &Fixture::default());
        assert_eq!((outcome.code(), outcome.calls.len()), (Some(if cfg!(windows) { 2 } else { 9 }), 0));
        if cfg!(windows) {
            return;
        }
        let fixture = Fixture { env: &env, replies: &[(200, r#"{"subscription":null}"#)], ..Fixture::default() };
        let outcome = drive(&["dev", "--agent", "a1", "--port", "3000", "--tunnel-url", "https://x.example"], &fixture);
        assert_eq!(outcome.code(), Some(4));
        let fixture = Fixture { env: &env, replies: &[(200, LIVE)], ..Fixture::default() };
        let outcome = drive(&["dev", "--agent", "a1", "--port", "3000", "--tunnel-url", "http://x.example"], &fixture);
        assert_eq!((outcome.code(), outcome.calls), (Some(2), vec![get("/mcp/webhooks?agent_id=a1")]));
    }
}
