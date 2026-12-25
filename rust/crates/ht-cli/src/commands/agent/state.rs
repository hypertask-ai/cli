use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use ht_core::CliError;
use ht_core::config::DEFAULT_API_URL;

use super::{Session, pick};

pub type LineSet = BTreeSet<String>;

const SECRET: [u64; 4] = [0xa076_1d64_78bd_642f, 0xe703_7ed1_a0b4_28db, 0x8ebc_6af0_9c88_c6e3, 0x5899_65cc_7537_4cc3];
const COMMENT_CURSOR: &str = "cursor:c:";
const REACTION_CURSOR: &str = "cursor:r:";

pub struct Identity<'a> {
    pub project: Option<&'a str>,
    pub slug: Option<&'a str>,
    pub state_dir: Option<&'a str>,
    pub agent_id: Option<&'a str>,
}

pub struct Paths {
    pub directory: PathBuf,
    lock: PathBuf,
    pub poll_lock: PathBuf,
    pub tickets_lock: PathBuf,
    pub seen: PathBuf,
    pub tickets: PathBuf,
    pub watermark: PathBuf,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursors {
    pub comment: i64,
    pub reaction: i64,
}

#[must_use]
pub fn missing_identity() -> CliError {
    let step = "pass --agent-id or set HT_AGENT_ID, then retry";
    CliError::Usage(format!("required command input is missing: {step}"))
        .with_stderr(format!("hypertask: required command input is missing\nNext: {step}."))
}

pub fn paths(session: &Session, identity: &Identity) -> Result<Paths, CliError> {
    let env = session.env;
    let directory = if let Some(directory) = pick(identity.state_dir, env, "HT_AGENT_STATE_DIR") {
        PathBuf::from(directory)
    } else {
        let home = env("HOME").ok_or_else(|| CliError::Config("no home directory: set HOME or --state-dir".into()))?;
        let name = pick(identity.slug, env, "HT_AGENT_SLUG").or_else(|| pick(identity.agent_id, env, "HT_AGENT_ID"));
        let name = name.ok_or_else(missing_identity)?;
        let project = pick(identity.project, env, "HT_AGENT_PROJECT_ID").unwrap_or_else(|| "global".into());
        let base = PathBuf::from(home).join(".local").join("state").join("hypertask-agent");
        base.join(endpoint(session.api_url)).join(project).join(name)
    };
    Ok(Paths {
        lock: directory.join("state.lock"),
        poll_lock: directory.join("poll.lock"),
        tickets_lock: directory.join("new-tickets.lock"),
        seen: directory.join("seen"),
        tickets: directory.join("tickets"),
        watermark: directory.join("watermark"),
        directory,
    })
}

#[must_use]
pub fn endpoint(api_url: &str) -> String {
    format!("{:x}", wyhash(0, api_url.as_bytes()))
}

#[must_use]
pub fn io_error(path: &Path, err: &io::Error) -> CliError {
    CliError::Config(format!("cannot use {}: {err}", path.display()))
}

pub fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}

pub fn ensure_directory(paths: &Paths) -> Result<(), CliError> {
    fs::create_dir_all(&paths.directory).map_err(|err| io_error(&paths.directory, &err))
}

pub fn lock(path: &Path) -> Result<File, CliError> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    let file = private(&mut options).open(path).map_err(|err| io_error(path, &err))?;
    file.lock().map_err(|err| io_error(path, &err))?;
    Ok(file)
}

pub fn read_optional(path: &Path) -> Result<Option<String>, CliError> {
    match fs::read(path) {
        Ok(raw) => Ok(Some(String::from_utf8_lossy(&raw).into_owned())),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(io_error(path, &err)),
    }
}

fn read_small(path: &Path) -> Result<String, CliError> {
    Ok(read_optional(path)?.unwrap_or_default().trim_matches([' ', '\t', '\r', '\n']).to_owned())
}

fn read_lines(path: &Path) -> Result<LineSet, CliError> {
    let raw = read_optional(path)?.unwrap_or_default();
    let lines = raw.split('\n').map(|line| line.trim_matches([' ', '\t', '\r'])).filter(|line| !line.is_empty());
    Ok(lines.map(str::to_owned).collect())
}

pub fn write_state_file(path: &Path, value: &str) -> Result<(), CliError> {
    let mut pending = path.as_os_str().to_owned();
    pending.push(format!(".next-{:x}", RandomState::new().hash_one((std::process::id(), SystemTime::now()))));
    let pending = PathBuf::from(pending);
    let written = write_new(&pending, value).and_then(|()| fs::rename(&pending, path));
    if written.is_err() {
        fs::remove_file(&pending).ok();
    }
    written.map_err(|err| io_error(path, &err))
}

fn write_new(path: &Path, value: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = private(&mut options).open(path)?;
    file.write_all(value.as_bytes())?;
    file.write_all(b"\n")
}

fn write_lines(path: &Path, values: &LineSet) -> Result<(), CliError> {
    let joined = values.iter().map(String::as_str).collect::<Vec<_>>().join("\n");
    write_state_file(path, joined.trim_end_matches(['\r', '\n']))
}

fn append_line(path: &Path, line: &str) -> Result<(), CliError> {
    let mut options = OpenOptions::new();
    options.append(true).create(true);
    let mut file = private(&mut options).open(path).map_err(|err| io_error(path, &err))?;
    file.write_all(format!("{line}\n").as_bytes()).map_err(|err| io_error(path, &err))
}

#[must_use]
pub fn state_key(ticket: &str, middle: &str, id: i64) -> String {
    format!("{ticket}:{middle}{id}")
}

fn ticket_suffix<'a>(key: &'a str, ticket: &str) -> Option<&'a str> {
    let after = |prefix: &str| key.strip_prefix(prefix).and_then(|rest| rest.strip_prefix(':'));
    after(ticket).or_else(|| after(ticket.rsplit_once('-')?.1))
}

#[must_use]
pub fn ticket_cursors(seen: &LineSet, ticket: &str) -> Cursors {
    let mut cursors = Cursors::default();
    for suffix in seen.iter().filter_map(|key| ticket_suffix(key, ticket)) {
        if let Some(id) = suffix.strip_prefix(COMMENT_CURSOR) {
            cursors.comment = cursors.comment.max(id.parse().unwrap_or(0));
        } else if let Some(id) = suffix.strip_prefix(REACTION_CURSOR) {
            cursors.reaction = cursors.reaction.max(id.parse().unwrap_or(0));
        }
    }
    cursors
}

fn covered(suffix: &str, cursors: Cursors) -> bool {
    if suffix.starts_with(COMMENT_CURSOR) || suffix.starts_with(REACTION_CURSOR) {
        return true;
    }
    let (id, cursor) = suffix.strip_prefix("r:").map_or((suffix, cursors.comment), |id| (id, cursors.reaction));
    id.parse::<i64>().is_ok_and(|id| id <= cursor)
}

pub fn compact_ticket(seen: &mut LineSet, ticket: &str, requested: Cursors) {
    let existing = ticket_cursors(seen, ticket);
    let cursors = Cursors {
        comment: requested.comment.max(existing.comment),
        reaction: requested.reaction.max(existing.reaction),
    };
    seen.retain(|key| !ticket_suffix(key, ticket).is_some_and(|suffix| covered(suffix, cursors)));
    if cursors.comment > 0 {
        seen.insert(format!("{ticket}:{COMMENT_CURSOR}{}", cursors.comment));
    }
    if cursors.reaction > 0 {
        seen.insert(format!("{ticket}:{REACTION_CURSOR}{}", cursors.reaction));
    }
}

fn cursor_entry(key: &str) -> Option<(&str, i64, bool)> {
    let index = key.find(":cursor:c:").or_else(|| key.find(":cursor:r:"))?;
    let reaction = key[index..].starts_with(":cursor:r:");
    let id: i64 = key[index + ":cursor:c:".len()..].parse().ok()?;
    (index > 0 && id > 0).then_some((&key[..index], id, reaction))
}

fn compact_merged(current: &mut LineSet, updates: &LineSet) {
    let mut tickets: BTreeMap<&str, Cursors> = BTreeMap::new();
    for (ticket, id, reaction) in updates.iter().filter_map(|key| cursor_entry(key.as_str())) {
        let cursors = tickets.entry(ticket).or_default();
        if reaction {
            cursors.reaction = cursors.reaction.max(id);
        } else {
            cursors.comment = cursors.comment.max(id);
        }
    }
    for (ticket, cursors) in tickets {
        compact_ticket(current, ticket, cursors);
    }
}

#[must_use]
pub fn seen_contains(seen: &LineSet, ticket: &str, middle: &str, id: i64) -> bool {
    seen.contains(&state_key(ticket, middle, id))
        || ticket.rsplit_once('-').is_some_and(|(_, legacy)| seen.contains(&state_key(legacy, middle, id)))
}

pub fn load_poll(session: &Session, paths: &Paths, identity: &Identity) -> Result<(LineSet, String), CliError> {
    let _state = lock(&paths.lock)?;
    migrate_legacy(session, paths, identity)?;
    Ok((read_lines(&paths.seen)?, read_small(&paths.watermark)?))
}

pub fn load_lines(session: &Session, paths: &Paths, identity: &Identity, path: &Path) -> Result<LineSet, CliError> {
    let _state = lock(&paths.lock)?;
    migrate_legacy(session, paths, identity)?;
    read_lines(path)
}

pub fn commit_poll(paths: &Paths, seen: &LineSet, newest: &str) -> Result<(), CliError> {
    let _state = lock(&paths.lock)?;
    let mut current = read_lines(&paths.seen)?;
    current.extend(seen.iter().cloned());
    compact_merged(&mut current, seen);
    write_lines(&paths.seen, &current)?;
    let watermark = read_small(&paths.watermark)?;
    if !newest.is_empty() && (watermark.is_empty() || newest > watermark.as_str()) {
        write_state_file(&paths.watermark, newest)?;
    }
    Ok(())
}

pub fn commit_lines(paths: &Paths, path: &Path, values: &LineSet) -> Result<(), CliError> {
    let _state = lock(&paths.lock)?;
    let mut current = read_lines(path)?;
    current.extend(values.iter().cloned());
    write_lines(path, &current)
}

pub fn append_seen(
    session: &Session,
    paths: &Paths,
    identity: &Identity,
    ticket: &str,
    id: i64,
) -> Result<(), CliError> {
    ensure_directory(paths)?;
    let _state = lock(&paths.lock)?;
    migrate_legacy(session, paths, identity)?;
    append_line(&paths.seen, &state_key(ticket, "", id))
}

fn migrate_legacy(session: &Session, paths: &Paths, identity: &Identity) -> Result<(), CliError> {
    let env = session.env;
    let (Some(home), Some(slug)) = (env("HOME"), pick(identity.slug, env, "HT_AGENT_SLUG")) else { return Ok(()) };
    let legacy = PathBuf::from(home).join(".config").join("hypertask-agents");
    if !legacy_scope_matches(session, identity, &legacy, &slug)? {
        return Ok(());
    }
    for (name, target) in [("seen", &paths.seen), ("tickets", &paths.tickets), ("watermark", &paths.watermark)] {
        match fs::metadata(target) {
            Ok(_) => continue,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(io_error(target, &err)),
        }
        if let Some(raw) = read_optional(&legacy.join(format!("{slug}.{name}")))? {
            write_state_file(target, raw.trim_end_matches(['\r', '\n']))?;
        }
    }
    Ok(())
}

fn legacy_scope_matches(session: &Session, identity: &Identity, legacy: &Path, slug: &str) -> Result<bool, CliError> {
    let env = session.env;
    if session.api_url != DEFAULT_API_URL {
        return Ok(false);
    }
    let agent_id = pick(identity.agent_id, env, "HT_AGENT_ID");
    let project = pick(identity.project, env, "HT_AGENT_PROJECT_ID");
    let (Some(agent_id), Some(project)) = (agent_id, project) else { return Ok(false) };
    let raw = read_optional(&legacy.join(format!("{slug}.env")))?;
    Ok(raw.is_some_and(|raw| legacy_fields_match(&raw, &agent_id, &project)))
}

fn legacy_fields_match(raw: &str, agent_id: &str, project: &str) -> bool {
    let Some(legacy_id) = legacy_value(raw, "HT_AGENT_ID") else { return false };
    let Some(projects) = legacy_value(raw, "HT_AGENT_PROJECTS") else { return false };
    let first = projects.split_once(',').map_or(projects, |(first, _)| first);
    legacy_id == agent_id && first.trim_matches([' ', '\t']) == project
}

fn legacy_value<'a>(raw: &'a str, name: &str) -> Option<&'a str> {
    raw.split('\n').find_map(|line| {
        let value = line.trim_matches([' ', '\t', '\r']).strip_prefix(name)?.strip_prefix('=')?;
        let value = value.trim_matches([' ', '\t']);
        let quoted = ['"', '\''].iter().find_map(|&quote| value.strip_prefix(quote)?.strip_suffix(quote));
        Some(quoted.unwrap_or(value))
    })
}

fn read(input: &[u8], at: usize, width: usize) -> u64 {
    input[at..at + width].iter().rev().fold(0, |value, &byte| (value << 8) | u64::from(byte))
}

fn mum(first: u64, second: u64) -> (u64, u64) {
    let product = u128::from(first) * u128::from(second);
    let low = u64::try_from(product & u128::from(u64::MAX)).unwrap_or_default();
    let high = u64::try_from(product >> 64).unwrap_or_default();
    (low, high)
}

fn mix(first: u64, second: u64) -> u64 {
    let (low, high) = mum(first, second);
    low ^ high
}

fn small_key(input: &[u8]) -> (u64, u64) {
    let length = input.len();
    if length >= 4 {
        let end = length - 4;
        let quarter = (length >> 3) << 2;
        let first = (read(input, 0, 4) << 32) | read(input, quarter, 4);
        let second = (read(input, end, 4) << 32) | read(input, end - quarter, 4);
        (first, second)
    } else if length > 0 {
        ((u64::from(input[0]) << 16) | (u64::from(input[length >> 1]) << 8) | u64::from(input[length - 1]), 0)
    } else {
        (0, 0)
    }
}

#[must_use]
pub fn wyhash(seed: u64, input: &[u8]) -> u64 {
    let start = seed ^ mix(seed ^ SECRET[0], SECRET[1]);
    let mut state = [start; 3];
    let length = input.len();
    let (first, second) = if length <= 16 {
        small_key(input)
    } else {
        let mut index = 0;
        if length >= 48 {
            while index + 48 < length {
                for (lane, value) in state.iter_mut().enumerate() {
                    let at = index + 16 * lane;
                    *value = mix(read(input, at, 8) ^ SECRET[lane + 1], read(input, at + 8, 8) ^ *value);
                }
                index += 48;
            }
            state[0] ^= state[1] ^ state[2];
        }
        while index + 16 < length {
            state[0] = mix(read(input, index, 8) ^ SECRET[1], read(input, index + 8, 8) ^ state[0]);
            index += 16;
        }
        (read(input, length - 16, 8), read(input, length - 8, 8))
    };
    let (low, high) = mum(first ^ SECRET[1], second ^ state[0]);
    mix(low ^ SECRET[0] ^ u64::try_from(length).unwrap_or(u64::MAX), high ^ SECRET[1])
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{
        Cursors, Identity, LineSet, compact_merged, compact_ticket, endpoint, legacy_fields_match, read_lines,
        read_optional, read_small, seen_contains, ticket_cursors, write_state_file, wyhash,
    };
    use crate::commands::agent::Session;
    use crate::commands::agent::tests::scratch;
    use crate::commands::fake::FakeApi;

    fn set(lines: &[&str]) -> LineSet {
        lines.iter().map(|line| (*line).to_owned()).collect()
    }

    #[test]
    fn wyhash_matches_the_zig_standard_library() {
        let long = "1234567890".repeat(8);
        let vectors: [(u64, u64, &str); 7] = [
            (0, 0x0409_638e_e2bd_e459, ""),
            (1, 0xa841_2d09_1b5f_e0a9, "a"),
            (2, 0x32dd_92e4_b291_5153, "abc"),
            (3, 0x8619_1240_89a3_a16b, "message digest"),
            (4, 0x7a43_afb6_1d7f_5f40, "abcdefghijklmnopqrstuvwxyz"),
            (5, 0xff42_329b_90e5_0d58, "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"),
            (6, 0xc39c_ab13_b115_aad3, long.as_str()),
        ];
        for (seed, expected, input) in vectors {
            assert_eq!(wyhash(seed, input.as_bytes()), expected, "{input}");
        }
        assert_eq!(endpoint("https://api.hypertask.ai/api"), "a3b53df42444ec6c");
    }

    #[test]
    fn seen_state_compacts_to_per_ticket_cursors() {
        let mut seen = set(&[
            "HTPR-5778:10",
            "5778:r:20",
            "HTPR-5778:cursor:c:5",
            "HTPR-5778:11",
            "HTPR-5778:r:21",
            "HTPR-9999:30",
        ]);
        assert_eq!(ticket_cursors(&seen, "HTPR-5778"), Cursors { comment: 5, reaction: 0 });
        compact_ticket(&mut seen, "HTPR-5778", Cursors { comment: 10, reaction: 20 });
        let expected =
            set(&["HTPR-5778:cursor:c:10", "HTPR-5778:cursor:r:20", "HTPR-5778:11", "HTPR-5778:r:21", "HTPR-9999:30"]);
        assert_eq!(seen, expected);
    }

    #[test]
    fn merged_cursor_state_prunes_covered_keys_and_keeps_concurrent_additions() {
        let mut current = set(&["HTPR-5778:cursor:c:5", "HTPR-5778:7", "HTPR-5778:11"]);
        let updates = set(&["HTPR-5778:cursor:c:10"]);
        current.extend(updates.iter().cloned());
        compact_merged(&mut current, &updates);
        assert_eq!(current, set(&["HTPR-5778:cursor:c:10", "HTPR-5778:11"]));
    }

    #[test]
    fn legacy_keys_and_scope_stay_compatible_with_ht_agent() {
        let seen = set(&["5778:123", "5778:r:456"]);
        assert!(seen_contains(&seen, "HTPR-5778", "", 123));
        assert!(seen_contains(&seen, "HTPR-5778", "r:", 456));
        assert!(!seen_contains(&seen, "HTPR-5778", "", 456));
        let raw = "HT_AGENT_NAME=Dev 3\nHT_AGENT_ID=agent-3\nHT_AGENT_PROJECTS=15,16\n";
        assert!(legacy_fields_match(raw, "agent-3", "15"));
        assert!(!legacy_fields_match(raw, "agent-2", "15"));
        assert!(!legacy_fields_match(raw, "agent-3", "16"));
        assert!(!legacy_fields_match("HT_AGENT_ID=agent-3\n", "agent-3", "15"));
        assert!(legacy_fields_match("HT_AGENT_ID=\"agent-3\"\nHT_AGENT_PROJECTS=' 15 '\n", "agent-3", "15"));
    }

    #[test]
    fn optional_reads_tell_missing_files_from_empty_state() {
        let path = scratch("state-read").join("state");
        assert_eq!(read_optional(&path).unwrap(), None);
        assert_eq!(read_lines(&path).unwrap(), LineSet::new());
        write_state_file(&path, "").unwrap();
        assert_eq!(read_optional(&path).unwrap().as_deref(), Some("\n"));
        assert_eq!(read_small(&path).unwrap(), "");
    }

    #[test]
    fn legacy_state_is_copied_once_for_the_matching_agent() {
        let home = scratch("state-legacy");
        let legacy = home.join(".config").join("hypertask-agents");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("dev-3.env"), "HT_AGENT_ID=agent-3\nHT_AGENT_PROJECTS=15\n").unwrap();
        fs::write(legacy.join("dev-3.seen"), "5778:1\n\n").unwrap();
        let home_text = home.display().to_string();
        let env = |name: &str| (name == "HOME").then(|| home_text.clone());
        let api = FakeApi::new(&[]);
        let session = Session {
            api: &api,
            api_url: "https://api.hypertask.ai/api",
            env: &env,
            out: &|_| {},
            deliver: &|_, _, _| Ok(200),
            now: 0,
        };
        let identity =
            Identity { project: Some("15"), slug: Some("dev-3"), state_dir: None, agent_id: Some("agent-3") };
        let paths = super::paths(&session, &identity).unwrap();
        let expected = home.join(".local/state/hypertask-agent/a3b53df42444ec6c/15/dev-3");
        assert_eq!(paths.directory, expected);
        super::ensure_directory(&paths).unwrap();
        let (seen, watermark) = super::load_poll(&session, &paths, &identity).unwrap();
        assert_eq!((seen, watermark), (set(&["5778:1"]), String::new()));
        fs::write(legacy.join("dev-3.seen"), "5778:2\n").unwrap();
        let (seen, _) = super::load_poll(&session, &paths, &identity).unwrap();
        assert_eq!(seen, set(&["5778:1"]));
        let stranger = Identity { agent_id: Some("agent-4"), state_dir: Some("/nonexistent/x"), ..identity };
        assert!(!super::legacy_scope_matches(&session, &stranger, &legacy, "dev-3").unwrap());
    }
}
