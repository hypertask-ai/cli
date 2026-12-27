use std::fmt;
use std::fs::OpenOptions;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::CliError;

pub const DEFAULT_API_URL: &str = "https://api.hypertask.ai/api";
const LEGACY_API_URL: &str = "https://app.hypertask.ai/api";
/// Read in this order, so a later name wins, as in the Zig CLI.
const TOKEN_VARIABLES: [&str; 3] = ["HYPERTASKS_JWT_TOKEN", "HT_AGENT_TOKEN", "HT_TOKEN"];
const TOKEN_HINT: &str = concat!(
    "create or open an agent at https://app.hypertask.ai/agents, copy its token, ",
    "then run: hypertask login --token <token>"
);
pub const RECOVERY_HINT: &str = concat!(
    "Open https://app.hypertask.ai/agents. An owner can renew the SAME agent: set HYPERTASK_MANAGEMENT_KEY, ",
    "then run: hypertask agents rotate-token --id <agent-id>. ",
    "The old token stops working. Then run: hypertask login --token <new-token>. ",
    "For environment or --token logins, replace that token at its source. ",
    "Revoked tokens cannot be refreshed; do not create another identity."
);

/// A JWT whose `Debug` output never shows it.
#[derive(Clone)]
pub struct SecretToken(String);

impl SecretToken {
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl From<String> for SecretToken {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Debug for SecretToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub token: Option<SecretToken>,
    pub api_url: String,
    pub management_key: Option<SecretToken>,
    pub error_reports: bool,
    /// The token came from `config.json`, not from the environment or a flag.
    pub is_saved_token: bool,
}

impl Config {
    /// Precedence, lowest first: the `config.json` value, environment, flags. Empty environment values are ignored,
    /// except an empty `HYPERTASK_MANAGEMENT_KEY`, which hides the saved key as in the Zig CLI.
    #[must_use]
    pub fn resolve(
        file: &Value,
        env: &dyn Fn(&str) -> Option<String>,
        token: Option<String>,
        url: Option<String>,
    ) -> Self {
        let var = |name: &str| env(name).filter(|value| !value.is_empty());
        let saved = |key: &str| file[key].as_str().map(str::to_owned);
        let given = token.or_else(|| TOKEN_VARIABLES.into_iter().rev().find_map(var));
        let is_saved_token = given.is_none();
        let token = given.or_else(|| saved("token"));
        let file_url =
            saved("apiUrl").map(|saved| if saved == LEGACY_API_URL { DEFAULT_API_URL.to_owned() } else { saved });
        let url = url.or_else(|| var("HYPERTASKS_API_URL")).or(file_url);
        let api_url = url.as_deref().unwrap_or(DEFAULT_API_URL).trim_end_matches('/').to_owned();
        let management_key = env("HYPERTASK_MANAGEMENT_KEY").or_else(|| saved("managementKey"));
        let secret = |value: Option<String>| value.filter(|value| !value.is_empty()).map(SecretToken);
        Self {
            token: secret(token),
            api_url,
            management_key: secret(management_key),
            error_reports: file["error_reports"].as_bool().unwrap_or(true),
            is_saved_token,
        }
    }

    #[must_use]
    pub fn for_management(&self, flag: Option<&str>) -> Self {
        let flag = flag.filter(|key| !key.is_empty()).map(|key| SecretToken(key.to_owned()));
        let key = flag.or_else(|| self.management_key.clone()).or_else(|| self.token.clone());
        Self { token: self.token.as_ref().and(key), management_key: None, ..self.clone() }
    }

    #[must_use]
    pub fn with_token(self, token: &str) -> Self {
        Self { token: Some(SecretToken(token.to_owned())), ..self }
    }

    /// Reads `config.json`, when it exists and parses, and the process environment.
    #[must_use]
    pub fn load(token: Option<String>, url: Option<String>) -> Self {
        let saved = config_path().map_or_else(|_| Ok(SavedConfig::default()), |path| SavedConfig::read(&path));
        Self::from_saved(saved, &|name| std::env::var(name).ok(), token, url)
    }

    fn from_saved(
        saved: Result<SavedConfig, CliError>,
        env: &dyn Fn(&str) -> Option<String>,
        token: Option<String>,
        url: Option<String>,
    ) -> Self {
        let is_damaged = saved.is_err();
        let config = Self::resolve(&saved.unwrap_or_default().0.into(), env, token, url);
        Self { error_reports: config.error_reports && !is_damaged, ..config }
    }

    pub fn require_token(&self) -> Result<&SecretToken, CliError> {
        self.token.as_ref().ok_or_else(|| {
            CliError::Auth(format!("authentication token is missing: {TOKEN_HINT}"))
                .with_stderr(format!("hypertask: authentication token is missing\nNext: {TOKEN_HINT}."))
        })
    }
}

/// What `config.json` holds, and the only value written back to it. `Config` also carries the environment and flags,
/// so it has no way to reach the disk. Keys this version does not know are kept.
#[derive(Default)]
pub struct SavedConfig(Map<String, Value>);

impl SavedConfig {
    /// A missing file reads as empty. A file that is not a JSON object is an error, so nothing overwrites it.
    pub fn read(path: &Path) -> Result<Self, CliError> {
        let raw = match std::fs::read(path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            raw => raw.map_err(|err| CliError::Config(format!("cannot read {}: {err}", path.display())))?,
        };
        serde_json::from_slice(&raw).map(Self).map_err(|_| {
            let summary = format!("{} is not a valid JSON object, so it was left unchanged", path.display());
            let report =
                format!("hypertask: {summary}\nNext: fix that file or move it away, then run the command again.");
            CliError::Config(summary).with_stderr(report)
        })
    }

    /// Reads the file again, changes it and saves it, so an edit made since the last read is kept.
    pub fn update(path: &Path, change: impl FnOnce(&mut Self)) -> Result<(), CliError> {
        let mut saved = Self::read(path)?;
        change(&mut saved);
        write_config(path, &saved.0.into())
    }

    /// Sets one key, or removes it when there is no value.
    pub fn set(&mut self, key: &str, value: Option<&str>) {
        if let Some(value) = value {
            self.0.insert(key.to_owned(), value.into());
        } else {
            self.0.shift_remove(key);
        }
    }

    /// Drops the login and what belongs to it.
    pub fn sign_out(&mut self) {
        for key in ["token", "managementKey", "mission", "profile"] {
            self.set(key, None);
        }
        self.set("apiUrl", Some(DEFAULT_API_URL));
    }
}

#[must_use]
pub fn has_environment_token() -> bool {
    TOKEN_VARIABLES.into_iter().any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

fn write_config(path: &Path, body: &Value) -> Result<(), CliError> {
    let failed = |err: io::Error| CliError::Config(format!("cannot save {}: {err}", path.display()));
    let directory = path.parent().ok_or_else(|| CliError::Config("no home directory: set HOME".into()))?;
    match std::fs::create_dir(directory) {
        Err(err) if err.kind() != io::ErrorKind::AlreadyExists => return Err(failed(err)),
        _ => restrict(directory, 0o700).map_err(failed)?,
    }
    write_private(path, &format!("{body}\n")).map_err(failed)
}

pub fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let mut pending = path.as_os_str().to_owned();
    pending.push(format!(".tmp-{:x}", RandomState::new().build_hasher().finish()));
    let pending = PathBuf::from(pending);
    let written = replace_with(&pending, path, text);
    if written.is_err() {
        std::fs::remove_file(&pending).ok();
    }
    written
}

fn replace_with(pending: &Path, path: &Path, text: &str) -> io::Result<()> {
    let mut file = private_options().create_new(true).open(pending)?;
    restrict(pending, 0o600)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(pending, path)
}

#[cfg(unix)]
#[must_use]
pub fn private_options() -> OpenOptions {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = OpenOptions::new();
    options.write(true).mode(0o600);
    options
}

#[cfg(not(unix))]
#[must_use]
pub fn private_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true);
    options
}

#[cfg(unix)]
pub fn restrict(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
pub fn restrict(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// `~/.hypertask/config.json`, with the home directory from `HOME` then `USERPROFILE`, as in the Zig CLI.
pub fn config_path() -> Result<PathBuf, CliError> {
    let home = ["HOME", "USERPROFILE"].into_iter().filter_map(std::env::var_os).find(|home| !home.is_empty());
    let home = home.ok_or_else(|| CliError::Config("no home directory: set HOME".into()))?;
    Ok(PathBuf::from(home).join(".hypertask").join("config.json"))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::json;

    use super::{Config, DEFAULT_API_URL, SavedConfig};

    fn resolve(file: &str, env: &[(&str, &str)], token: Option<&str>) -> (Option<String>, String) {
        let var = |name: &str| env.iter().find(|(key, _)| *key == name).map(|&(_, value)| value.to_owned());
        let config = Config::resolve(&serde_json::from_str(file).unwrap(), &var, token.map(str::to_owned), None);
        (config.token.map(|token| token.expose().to_owned()), config.api_url)
    }

    #[test]
    fn debug_never_prints_the_token() {
        let config = Config::resolve(&serde_json::json!({"token": "eyJhbGciOi.secret.sig"}), &|_| None, None, None);
        let shown = format!("{config:?}");
        assert!(shown.contains("[REDACTED]") && !shown.contains("secret"), "{shown}");
    }

    #[test]
    fn flag_beats_environment_beats_file() {
        let file = r#"{"token":"saved","apiUrl":"https://app.hypertask.ai/api","error_reports":false}"#;
        let env = [("HYPERTASKS_JWT_TOKEN", "env"), ("HT_TOKEN", ""), ("HYPERTASKS_API_URL", "https://env.test/api/")];
        assert_eq!(resolve(file, &[], None), (Some("saved".into()), DEFAULT_API_URL.into()));
        assert_eq!(resolve(file, &env, None), (Some("env".into()), "https://env.test/api".into()));
        assert_eq!(resolve(file, &env, Some("flag")).0.as_deref(), Some("flag"));
        assert_eq!(resolve("{}", &[], None), (None, DEFAULT_API_URL.into()));
    }

    #[test]
    fn management_key_flag_beats_environment_beats_file_beats_login() {
        let token = |config: &Config| config.token.as_ref().map(|token| token.expose().to_owned());
        let file = serde_json::json!({"token": "login", "managementKey": "saved-key"});
        let saved = Config::resolve(&file, &|_| None, None, None);
        assert_eq!(token(&saved.for_management(None)).as_deref(), Some("saved-key"));
        assert_eq!(token(&saved.for_management(Some("flag-key"))).as_deref(), Some("flag-key"));
        let env = |name: &str| (name == "HYPERTASK_MANAGEMENT_KEY").then(|| "env-key".to_owned());
        assert_eq!(token(&Config::resolve(&file, &env, None, None).for_management(None)).as_deref(), Some("env-key"));
        let login = Config::resolve(&serde_json::json!({"token": "login"}), &|_| None, None, None);
        assert_eq!(token(&login.for_management(Some(""))).as_deref(), Some("login"));
        let signed_out = Config::resolve(&serde_json::json!({}), &|_| None, None, None);
        assert!(signed_out.for_management(Some("flag-key")).token.is_none());
    }

    fn scratch(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!("ht-core-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&directory).ok();
        std::fs::create_dir_all(&directory).unwrap();
        directory.join(".hypertask").join("config.json")
    }

    #[test]
    fn a_save_changes_only_its_own_key_and_keeps_unknown_ones() {
        let path = scratch("save");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut want = json!({"token": "old", "managementKey": "htmk_keep", "newer": [1], "error_reports": false});
        std::fs::write(&path, want.to_string()).unwrap();
        SavedConfig::update(&path, |saved| saved.set("token", Some("new"))).unwrap();
        want["token"] = "new".into();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{want}\n"));
        SavedConfig::update(&path, SavedConfig::sign_out).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved, json!({"apiUrl": DEFAULT_API_URL, "newer": [1], "error_reports": false}));
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn a_file_that_is_not_a_json_object_is_never_overwritten() {
        let path = scratch("corrupt");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for text in [r#"{"token":"SECRET","#, r#""SECRET""#, "[]", ""] {
            std::fs::write(&path, text).unwrap();
            let error = SavedConfig::update(&path, |saved| saved.set("token", Some("new"))).unwrap_err();
            assert!(error.exit_code() == 9 && error.message().contains(&path.display().to_string()), "{error:?}");
            assert!(!error.report().contains("SECRET"), "{error:?}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn a_damaged_config_turns_error_reports_off() {
        let path = scratch("reports");
        let error_reports = || Config::from_saved(SavedConfig::read(&path), &|_| None, None, None).error_reports;
        assert!(error_reports());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let cases = [
            ("{}", true),
            (r#"{"error_reports":true}"#, true),
            (r#"{"error_reports":false}"#, false),
            (r#"{"error_reports":true,"#, false),
            ("[]", false),
            ("", false),
        ];
        for (text, want) in cases {
            std::fs::write(&path, text).unwrap();
            assert_eq!(error_reports(), want, "{text}");
        }
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(!error_reports());
    }

    #[cfg(unix)]
    #[test]
    fn saved_config_is_private() {
        use std::os::unix::fs::PermissionsExt;

        let path = scratch("modes");
        let directory = path.parent().unwrap();
        std::fs::create_dir_all(directory).unwrap();
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o777)).unwrap();
        SavedConfig::update(&path, |saved| saved.set("token", Some("t"))).unwrap();
        let mode = |file: &std::path::Path| std::fs::metadata(file).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(path.as_path()), mode(directory)), (0o600, 0o700));
    }

    #[test]
    fn management_key_comes_from_environment_then_file() {
        let key = |file: &str, env: &[(&str, &str)]| {
            let var = |name: &str| env.iter().find(|(key, _)| *key == name).map(|&(_, value)| value.to_owned());
            let config = Config::resolve(&serde_json::from_str(file).unwrap(), &var, None, None);
            config.management_key.map(|key| key.expose().to_owned())
        };
        let file = r#"{"managementKey":"htmk_file"}"#;
        assert_eq!(key(file, &[]).as_deref(), Some("htmk_file"));
        assert_eq!(key(file, &[("HYPERTASK_MANAGEMENT_KEY", "htmk_env")]).as_deref(), Some("htmk_env"));
        assert_eq!(key(file, &[("HYPERTASK_MANAGEMENT_KEY", "")]), None);
        assert_eq!(key("{}", &[]), None);
    }
}
