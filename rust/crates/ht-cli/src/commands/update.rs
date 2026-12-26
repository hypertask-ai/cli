use std::cmp::Ordering;
use std::env::consts::{ARCH, EXE_SUFFIX, OS};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::Args;
use ht_core::CliError;
use ht_core::http::{download, send_once};
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};

const RELEASES: &str = "https://api.github.com/repos/hypertask-ai/cli/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/hypertask-ai/cli/releases/latest";
const DOWNLOADS: &str = "https://github.com/hypertask-ai/cli/releases/download";
const INSTALL: &str = "curl -fsSL https://raw.githubusercontent.com/hypertask-ai/cli/main/scripts/install.sh | bash";
const UNUSABLE: &str = "the server returned a response the CLI could not use";
const LARGEST_DOWNLOAD: u64 = 64 * 1024 * 1024;

type Version<'a> = ([u64; 3], Option<&'a str>);
type Fetch<'a> = &'a dyn Fn(&str) -> Result<Vec<u8>, CliError>;

#[derive(Args, Debug)]
pub struct UpdateArgs {
    #[arg(long, help = "Report whether a newer release exists, without installing it")]
    check: bool,
}

pub fn run(args: &UpdateArgs) -> Result<Value, CliError> {
    let agent = format!("hypertask/{}", env!("CARGO_PKG_VERSION"));
    let headers = [("User-Agent", agent.as_str()), ("Accept", "application/vnd.github+json")];
    let (status, body) = send_once(RELEASES, &headers, None, Duration::from_secs(60))?;
    if !(200..300).contains(&status) {
        let failed = format!("the server could not complete the command (HTTP {status} from GitHub)");
        return Err(CliError::Server(failed));
    }
    let mut result = update_result(&body, env!("CARGO_PKG_VERSION"))?;
    if args.check || result["available"] != true {
        return Ok(result);
    }
    let latest = result["latest"].as_str().unwrap_or_default().to_owned();
    if cfg!(windows) {
        let next = format!("download {DOWNLOADS}/v{latest}/{} and replace this program with it.", asset());
        return Err(failure("Windows cannot replace a program while it runs", &next));
    }
    let running = std::env::current_exe().and_then(fs::canonicalize);
    let target = running.map_err(|err| refused(Path::new("the running program"), &err))?;
    install(&|url| download(url, LARGEST_DOWNLOAD, Duration::from_secs(300)), &target, &latest)?;
    result["message"] = format!("Updated to {latest}").into();
    result["updated"] = true.into();
    result["path"] = target.display().to_string().into();
    Ok(result)
}

/// Replaces `target` with the published binary, or changes nothing.
fn install(fetch: Fetch<'_>, target: &Path, latest: &str) -> Result<(), CliError> {
    let staged = Staged::beside(target).map_err(|err| refused(target, &err))?;
    let asset = asset();
    let checksums = fetch(&format!("{DOWNLOADS}/v{latest}/checksums.txt"))?;
    let expected = published_digest(&String::from_utf8_lossy(&checksums), &asset).ok_or_else(|| {
        failure(&format!("release {latest} has no checksum for {asset}"), &format!("see {RELEASE_PAGE}."))
    })?;
    let binary = fetch(&format!("{DOWNLOADS}/v{latest}/{asset}"))?;
    if sha256(&binary) != expected {
        let failed = format!("{asset} does not match its published SHA-256 checksum, so nothing was changed");
        return Err(failure(
            &failed,
            "run hypertask update again; if it fails twice, report it with hypertask feedback.",
        ));
    }
    staged.replace(target, &binary).map_err(|err| refused(target, &err))
}

/// A new file beside the program it will replace. It is removed unless the replacement succeeds.
struct Staged {
    path: PathBuf,
    file: File,
}

impl Staged {
    fn beside(target: &Path) -> io::Result<Self> {
        let path = target.with_file_name(format!(".hypertask-update-{}", std::process::id()));
        let file = File::create_new(&path)?;
        Ok(Self { path, file })
    }

    fn replace(&self, target: &Path, binary: &[u8]) -> io::Result<()> {
        let mut file = &self.file;
        file.write_all(binary)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        file.sync_all()?;
        fs::rename(&self.path, target)
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        fs::remove_file(&self.path).ok();
    }
}

fn failure(summary: &str, next: &str) -> CliError {
    CliError::Config(summary.to_owned()).with_stderr(format!("hypertask: {summary}\nNext: {next}"))
}

fn refused(target: &Path, err: &io::Error) -> CliError {
    let next = if err.kind() == ErrorKind::PermissionDenied {
        format!("run hypertask update as the user who owns that file, or install your own copy with: {INSTALL}")
    } else {
        "check the free space and permissions of that folder, then run hypertask update again.".to_owned()
    };
    failure(&format!("cannot replace {}: {err}", target.display()), &next)
}

fn asset() -> String {
    format!("hypertask-{OS}-{ARCH}{EXE_SUFFIX}")
}

fn sha256(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(64);
    for byte in digest(&SHA256, bytes).as_ref() {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn published_digest(checksums: &str, asset: &str) -> Option<String> {
    let entries = checksums.lines().filter_map(|line| line.split_once(char::is_whitespace));
    let mut named = entries.filter(|(_, name)| name.trim().trim_start_matches('*') == asset);
    let (digest, _) = named.next()?;
    let is_digest = digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit());
    is_digest.then(|| digest.to_ascii_lowercase())
}

fn update_result(body: &str, current: &str) -> Result<Value, CliError> {
    let invalid = || CliError::Server(UNUSABLE.into());
    let release: Value = serde_json::from_str(body).map_err(|_| invalid())?;
    let latest = release["tag_name"].as_str().and_then(|tag| tag.strip_prefix('v')).ok_or_else(invalid)?;
    let next = version(latest).ok_or_else(invalid)?;
    let now = version(current).ok_or_else(invalid)?;
    let available = is_later(next, now);
    let mut result = json!({"current": current, "latest": latest, "available": available});
    result["message"] = (if available { "Update available" } else { "Already up to date" }).into();
    result["url"] = RELEASE_PAGE.into();
    result["command"] = INSTALL.into();
    Ok(result)
}

#[must_use]
pub fn is_newer(latest: &str, current: &str) -> bool {
    version(latest).zip(version(current)).is_some_and(|(latest, current)| is_later(latest, current))
}

fn is_later(next: Version<'_>, now: Version<'_>) -> bool {
    now.0.cmp(&next.0).then_with(|| prerelease(now.1, next.1)) == Ordering::Less
}

fn digits(text: &str) -> Option<u64> {
    text.parse().ok().filter(|_| text.bytes().all(|byte| byte.is_ascii_digit()))
}

fn version(text: &str) -> Option<Version<'_>> {
    let text = text.split_once('+').map_or(text, |(version, _)| version);
    let (core, pre) = text.split_once('-').map_or((text, None), |(core, pre)| (core, Some(pre)));
    let numbers: Vec<u64> = core.split('.').map(digits).collect::<Option<_>>()?;
    let &[major, minor, patch] = numbers.as_slice() else { return None };
    if pre.is_some_and(|pre| pre.split('.').any(str::is_empty)) {
        return None;
    }
    Some(([major, minor, patch], pre))
}

fn prerelease(left: Option<&str>, right: Option<&str>) -> Ordering {
    let rank = |part: &str| digits(part).map_or((true, 0, part.to_owned()), |number| (false, number, String::new()));
    match (left, right) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(left), Some(right)) => left.split('.').map(rank).cmp(right.split('.').map(rank)),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::path::{Path, PathBuf};

    use clap::Parser;
    use ht_core::CliError;

    use super::{asset, install, published_digest, sha256, update_result, version};
    use crate::{Cli, Command};

    fn installed(name: &str) -> (PathBuf, PathBuf) {
        let folder = std::env::temp_dir().join(format!("ht-update-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let target = folder.join("hypertask");
        fs::write(&target, "old").unwrap();
        (folder, target)
    }

    fn names(folder: &Path) -> Vec<String> {
        let entries = fs::read_dir(folder).unwrap();
        entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect()
    }

    #[test]
    fn update_compares_published_releases_to_this_version() {
        let current = env!("CARGO_PKG_VERSION");
        let same = format!("v{current}");
        for (tag, available) in [("v99.0.0", true), (same.as_str(), false), ("v0.2.15", false)] {
            let result = update_result(&format!(r#"{{"tag_name":"{tag}"}}"#), current).unwrap();
            assert_eq!(result["available"], available, "{tag}");
            assert_eq!(result["current"], current);
            assert_eq!(result["url"], "https://github.com/hypertask-ai/cli/releases/latest");
        }
        let result = update_result(r#"{"tag_name":"v1.0.0"}"#, "0.9.9").unwrap();
        let keys: Vec<&str> = result.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["current", "latest", "available", "message", "url", "command"]);
        assert_eq!(update_result(r#"{"tag_name":"not-a-release"}"#, current).unwrap_err().exit_code(), 7);
        assert_eq!(update_result(r#"{"tag_name":"v1.2"}"#, current).unwrap_err().exit_code(), 7);
        let newer = |now: &str, next: &str| {
            let release = format!(r#"{{"tag_name":"v{next}"}}"#);
            update_result(&release, now).unwrap()["available"].as_bool().unwrap()
        };
        assert!(newer("1.0.0-beta.2", "1.0.0-beta.11") && newer("1.0.0-alpha", "1.0.0"));
        assert!(newer("1.0.0-alpha.1", "1.0.0-alpha.beta"));
        assert!(!newer("1.0.0", "1.0.0-rc.1") && !newer("1.0.0+build.1", "1.0.0+build.2"));
        assert!(version("1.2.3-").is_none() && version("01.2.x").is_none());
    }

    #[test]
    fn sha256_matches_the_nist_vectors() {
        let vectors = [
            ("", "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
            ("abc", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
            (
                "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            ),
        ];
        for (message, want) in vectors {
            assert_eq!(sha256(message.as_bytes()), want);
        }
    }

    #[test]
    fn a_checksum_is_read_only_for_the_exact_file() {
        let (first, second) = ("a".repeat(64), "B".repeat(64));
        let list = format!("{first}  hypertask-linux-x86_64\n{second} *hypertask-windows-x86_64.exe\nshort  odd\n");
        assert_eq!(published_digest(&list, "hypertask-linux-x86_64"), Some(first));
        assert_eq!(published_digest(&list, "hypertask-windows-x86_64.exe"), Some("b".repeat(64)));
        assert_eq!(published_digest(&list, "hypertask-linux"), None);
        assert_eq!(published_digest(&list, "odd"), None);
    }

    #[test]
    fn a_verified_download_replaces_the_program() {
        let (folder, target) = installed("good");
        let urls = RefCell::new(Vec::new());
        let fetch = |url: &str| {
            urls.borrow_mut().push(url.to_owned());
            let sums = format!("{}  {}\n", sha256(b"new"), asset());
            Ok(if url.contains("checksums") { sums.into_bytes() } else { b"new".to_vec() })
        };
        install(&fetch, &target, "0.2.74").unwrap();
        let base = "https://github.com/hypertask-ai/cli/releases/download/v0.2.74";
        assert_eq!(*urls.borrow(), [format!("{base}/checksums.txt"), format!("{base}/{}", asset())]);
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert_eq!(names(&folder), ["hypertask"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o755);
        }
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_bad_or_failed_download_changes_nothing() {
        let (folder, target) = installed("bad");
        let sums = |bytes: &[u8]| format!("{}  {}\n", sha256(bytes), asset()).into_bytes();
        let tampered = |url: &str| Ok(if url.contains("checksums") { sums(b"new") } else { b"evil".to_vec() });
        let error = install(&tampered, &target, "0.2.74").unwrap_err();
        assert_eq!(error.exit_code(), 9);
        assert!(error.report().contains("does not match its published SHA-256 checksum"), "{}", error.report());
        let unlisted = install(&|_| Ok(b"nothing here".to_vec()), &target, "0.2.74").unwrap_err();
        assert!(unlisted.report().contains("has no checksum for hypertask-"), "{}", unlisted.report());
        let offline = install(&|_| Err(CliError::Network("offline".into())), &target, "0.2.74").unwrap_err();
        assert_eq!(offline.kind(), "network");
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert_eq!(names(&folder), ["hypertask"]);
        let missing = install(&tampered, &folder.join("gone/hypertask"), "0.2.74").unwrap_err();
        assert!(missing.report().contains("cannot replace ") && missing.report().contains("\nNext: check the free"));
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn check_is_an_option_of_update() {
        let is_check = |words: &[&str]| match Cli::try_parse_from(words.iter().copied()).unwrap().command {
            Command::Update(args) => args.check,
            _ => panic!("not an update command"),
        };
        assert!(is_check(&["hypertask", "update", "--check"]) && !is_check(&["hypertask", "update"]));
    }
}
