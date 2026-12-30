//! Keeps the installed program current. When a reply names a newer release, at most one command a day starts a
//! detached `hypertask update` after it has printed its own result.
use std::io::{self, Read, Seek, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use ht_core::config::{config_path, private_options, restrict};

use crate::commands::update::is_newer;
use crate::reports::is_opt_out;

const WORKER: &str = "HYPERTASK_INTERNAL_BG_UPDATE";
const OPT_OUT: &str = "HYPERTASK_NO_AUTO_UPDATE";
const STAMP: &str = "last-auto-update-check";
const DAY: u64 = 86_400;

/// Whether this process is the detached update itself, which must stay silent and always exit 0.
#[must_use]
pub fn is_worker() -> bool {
    is_on(WORKER, &variable)
}

/// Starts the detached update when `latest` is newer than this version and none was started in the last day.
/// Windows is left out because `hypertask update` cannot replace a running program there.
pub fn start_if_due(latest: Option<&str>) {
    if cfg!(windows) || !is_wanted(latest, &variable) {
        return;
    }
    let Ok(config) = config_path() else { return };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_secs());
    if claim(&config.with_file_name(STAMP), now).unwrap_or(false)
        && let Ok(program) = std::env::current_exe()
    {
        worker(&program).spawn().ok();
    }
}

fn is_wanted(latest: Option<&str>, env: &dyn Fn(&str) -> Option<String>) -> bool {
    let is_later = latest.is_some_and(|latest| is_newer(latest, env!("CARGO_PKG_VERSION")));
    is_later && !is_on(OPT_OUT, env) && !is_on(WORKER, env)
}

fn is_on(name: &str, env: &dyn Fn(&str) -> Option<String>) -> bool {
    env(name).is_some_and(|value| is_opt_out(&value))
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Records `now` as the last attempt, unless one was recorded less than a day ago. The lock covers the read and the
/// write, so only one of several commands running at once gets `true`.
fn claim(path: &Path, now: u64) -> io::Result<bool> {
    if let Some(folder) = path.parent()
        && !folder.exists()
    {
        std::fs::create_dir(folder)?;
        restrict(folder, 0o700)?;
    }
    let mut file = private_options().read(true).create(true).truncate(false).open(path)?;
    if file.try_lock().is_err() {
        return Ok(false);
    }
    let mut saved = Vec::new();
    file.read_to_end(&mut saved)?;
    let last: Option<u64> = String::from_utf8_lossy(&saved).trim().parse().ok();
    // The distance, not the age: a clock that was once far ahead must not stop updates until that date.
    if last.is_some_and(|last| now.abs_diff(last) < DAY) {
        return Ok(false);
    }
    file.set_len(0)?;
    file.rewind()?;
    writeln!(file, "{now}")?;
    Ok(true)
}

/// `hypertask update` with no access to this command's output, in its own process group so Ctrl-C does not reach it.
fn worker(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.arg("update").env(WORKER, "1");
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};

    use super::{DAY, OPT_OUT, STAMP, WORKER, claim, is_wanted, worker};

    const NOW: u64 = 1_800_000_000;

    fn stamp(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("ht-auto-update-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&home).ok();
        std::fs::create_dir_all(&home).unwrap();
        home.join(".hypertask").join(STAMP)
    }

    #[test]
    fn only_a_newer_release_is_wanted() {
        let wanted = |latest: Option<&str>| is_wanted(latest, &|_| None);
        assert!(wanted(Some("99.0.0")));
        for latest in [Some(env!("CARGO_PKG_VERSION")), Some("0.2.1"), Some("not-a-version"), Some(""), None] {
            assert!(!wanted(latest), "{latest:?}");
        }
    }

    #[test]
    fn the_opt_out_and_the_update_itself_start_nothing() {
        let wanted = |name: &'static str, value: &'static str| {
            is_wanted(Some("99.0.0"), &move |asked: &str| (asked == name).then(|| value.to_owned()))
        };
        for value in ["1", "true", "yes"] {
            assert!(!wanted(OPT_OUT, value), "{value}");
        }
        assert!(wanted(OPT_OUT, "") && wanted(OPT_OUT, "0"));
        assert!(!wanted(WORKER, "1"));
    }

    #[test]
    fn an_attempt_is_claimed_once_a_day() {
        let path = stamp("daily");
        assert!(claim(&path, NOW).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{NOW}\n"));
        assert!(!claim(&path, NOW).unwrap() && !claim(&path, NOW + DAY - 1).unwrap());
        assert!(claim(&path, NOW + DAY).unwrap());
        assert!(!claim(&path, NOW + DAY + 1).unwrap());
    }

    #[test]
    fn a_damaged_or_far_future_stamp_does_not_block_updates() {
        let path = stamp("damaged");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for saved in [&b""[..], b"soon", b"\xff\xfe", b"9999999999999"] {
            std::fs::write(&path, saved).unwrap();
            assert!(claim(&path, NOW).unwrap(), "{saved:?}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{NOW}\n"));
        }
    }

    #[test]
    fn commands_running_at_once_claim_one_attempt() {
        let path = stamp("race");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let claims = std::thread::scope(|scope| {
            let commands = [(); 8].map(|()| scope.spawn(|| claim(&path, NOW).unwrap()));
            commands.into_iter().map(|command| command.join().unwrap()).filter(|is_claimed| *is_claimed).count()
        });
        assert_eq!(claims, 1);
    }

    #[test]
    fn an_attempt_that_cannot_be_recorded_is_not_made() {
        let path = stamp("blocked");
        std::fs::write(path.parent().unwrap(), "a file, not a folder").unwrap();
        assert!(claim(&path, NOW).is_err());
    }

    #[test]
    fn the_worker_runs_this_program_as_a_marked_update() {
        let command = worker(Path::new("/opt/hypertask"));
        assert_eq!(command.get_program(), "/opt/hypertask");
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["update"]);
        assert_eq!(command.get_envs().collect::<Vec<_>>(), [(OsStr::new(WORKER), Some(OsStr::new("1")))]);
    }
}
