use std::io::Write;
use std::path::{Path, PathBuf};

use crate::{CliError, Method, error};

const REFUSAL: &str = "helpers never write to the board; report to your runner";
const PROMPT_FLAGS: [&str; 3] = ["-p", "--prompt", "--print"];
/// POST routes that change no board: text generation, and credential refresh and pickup.
const HARMLESS_POSTS: [&str; 5] =
    ["/mcp/ai/improve", "/mcp/ai/task-writer", "/mcp/token/refresh", "/cli/device/claim", "/cli/device/token"];

/// A headless helper session, which may read a board but never write to it.
#[must_use]
pub fn is_helper() -> bool {
    if std::env::var("VCC_HELPER").is_ok_and(|marker| marker == "1") {
        return true;
    }
    let root = std::env::var_os("VCC_HELPER_PROC_ROOT").filter(|root| !root.is_empty());
    let root = root.map_or_else(|| PathBuf::from("/proc"), PathBuf::from);
    cfg!(target_os = "linux") && has_prompt_ancestor(&root, parent_pid())
}

/// Ends the process with exit code 3 when a helper is about to write. Some commands catch request errors, so an
/// error value could be swallowed.
pub fn check(method: Method, path: &str) {
    if !is_harmless(method, path) && is_helper() {
        let refusal = CliError::Refused(REFUSAL.to_owned());
        if let Some(text) = refusal.render(error::json_requested()) {
            writeln!(std::io::stdout(), "{text}").ok();
        }
        eprintln!("hypertask: {REFUSAL}");
        std::process::exit(refusal.exit_code().into());
    }
}

/// Checks the real destination too, so an `--api-url` with a query cannot disguise a write as a harmless path.
pub fn check_url(method: Method, url: &str) {
    check(method, plain_path(url));
}

fn is_harmless(method: Method, path: &str) -> bool {
    method == Method::Get || (method == Method::Post && HARMLESS_POSTS.contains(&path))
}

fn plain_path(url: &str) -> &str {
    let rest = url.split_once("://").map_or("", |(_, rest)| rest);
    if rest.contains(['?', '#']) {
        return "";
    }
    let path = rest.find('/').map_or("", |start| &rest[start..]);
    if path.starts_with("/api/") { &path[4..] } else { path }
}

#[cfg(unix)]
fn parent_pid() -> u32 {
    std::os::unix::process::parent_id()
}

#[cfg(not(unix))]
fn parent_pid() -> u32 {
    0
}

fn read(root: &Path, pid: u32, name: &str) -> Option<String> {
    let raw = std::fs::read(root.join(pid.to_string()).join(name)).ok()?;
    Some(String::from_utf8_lossy(&raw).into_owned())
}

fn name_of(root: &Path, pid: u32) -> Option<String> {
    read(root, pid, "comm").map(|name| name.trim_end_matches('\n').to_owned())
}

fn parent_of(root: &Path, pid: u32) -> Option<u32> {
    let stat = read(root, pid, "stat")?;
    let (_, fields) = stat.rsplit_once(") ")?;
    fields.split_whitespace().nth(1)?.parse().ok().filter(|parent| *parent != pid)
}

fn has_word(root: &Path, pid: u32, wanted: impl Fn(&str) -> bool) -> bool {
    read(root, pid, "cmdline").is_some_and(|line| line.split('\0').any(wanted))
}

fn has_prompt_ancestor(root: &Path, parent: u32) -> bool {
    let mut current = Some(parent);
    while let Some(pid) = current.filter(|pid| *pid > 1) {
        let Some(name) = name_of(root, pid) else { return false };
        if name == "hax" && has_word(root, pid, |word| PROMPT_FLAGS.contains(&word)) {
            return !is_fleet_run(root, pid);
        }
        current = parent_of(root, pid);
    }
    false
}

fn is_fleet_run(root: &Path, session: u32) -> bool {
    let mut current = parent_of(root, session);
    while let Some(pid) = current.filter(|pid| *pid > 1) {
        let Some(name) = name_of(root, pid) else { return false };
        if name != "timeout" {
            return has_word(root, pid, |word| word.ends_with("/fleet/runner"));
        }
        current = parent_of(root, pid);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{is_harmless, plain_path};
    use crate::Method;

    #[test]
    fn harmless_requests_are_exact_paths_and_methods() {
        assert!(is_harmless(Method::Get, "/mcp/search?q=test"));
        for path in super::HARMLESS_POSTS {
            assert!(is_harmless(Method::Post, path) && !is_harmless(Method::Delete, path), "{path}");
        }
        for path in ["/mcp/tasks/update", "/mcp/token/refresh?x=1", "/cli/device/approve", ""] {
            assert!(!is_harmless(Method::Post, path), "{path}");
        }
    }

    #[test]
    fn a_url_cannot_hide_its_real_path() {
        assert_eq!(plain_path("http://localhost/api/mcp/token/refresh"), "/mcp/token/refresh");
        assert_eq!(plain_path("http://localhost/mcp/ai/improve"), "/mcp/ai/improve");
        for url in ["not-a-url", "http://h/api/mcp/tasks?x=/mcp/token/refresh", "http://h?x=/mcp/ai/improve"] {
            assert_eq!(plain_path(url), "", "{url}");
        }
    }
}
