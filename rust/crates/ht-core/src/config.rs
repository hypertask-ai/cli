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
    "Open https://app.hypertask.ai/agents. An owner can renew the SAME agent using: ",
    "hypertask agents rotate-token --id <agent-id> --management-key <owner-management-key>. ",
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
    pub mission: String,
    pub profile: String,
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
            mission: saved("mission").unwrap_or_default(),
            profile: saved("profile").unwrap_or_default(),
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
        let read = |path: PathBuf| std::fs::read(path).ok().and_then(|raw| serde_json::from_slice(&raw).ok());
        let file: Value = config_path().ok().and_then(read).unwrap_or_default();
        Self::resolve(&file, &|name| std::env::var(name).ok(), token, url)
    }

    pub fn require_token(&self) -> Result<&SecretToken, CliError> {
        self.token.as_ref().ok_or_else(|| {
            CliError::Usage(format!("authentication token is missing: {TOKEN_HINT}"))
                .with_stderr(format!("hypertask: authentication token is missing\nNext: {TOKEN_HINT}."))
        })
    }

    pub fn save_token(&self, path: &Path, token: &str) -> Result<(), CliError> {
        write_config(path, &self.file_body(token, expose(self.management_key.as_ref()), &self.api_url, true))
    }

    pub fn save_management_key(&self, path: &Path, key: &str) -> Result<(), CliError> {
        write_config(path, &self.file_body(expose(self.token.as_ref()), key, &self.api_url, true))
    }

    pub fn clear(&self, path: &Path) -> Result<(), CliError> {
        write_config(path, &self.file_body("", "", DEFAULT_API_URL, false))
    }

    fn file_body(&self, token: &str, key: &str, api_url: &str, keep: bool) -> Value {
        let (mission, profile) = if keep { (self.mission.as_str(), self.profile.as_str()) } else { ("", "") };
        let mut body = Map::new();
        put_present(&mut body, [("token", token), ("managementKey", key)]);
        body.insert("apiUrl".to_owned(), api_url.into());
        put_present(&mut body, [("mission", mission), ("profile", profile)]);
        body.insert("error_reports".to_owned(), self.error_reports.into());
        body.into()
    }
}

#[must_use]
pub fn has_environment_token() -> bool {
    TOKEN_VARIABLES.into_iter().any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

fn expose(secret: Option<&SecretToken>) -> &str {
    secret.map_or("", SecretToken::expose)
}

fn put_present(body: &mut Map<String, Value>, pairs: [(&str, &str); 2]) {
    for (name, value) in pairs {
        if !value.is_empty() {
            body.insert(name.to_owned(), value.into());
        }
    }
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

    use super::{Config, DEFAULT_API_URL};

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
    fn saves_keep_the_other_saved_fields_and_clear_resets_them() {
        let path = scratch("save");
        let file = json!({"token": "old", "managementKey": "htmk_keep", "apiUrl": "https://x.test/api"});
        let config = Config::resolve(&file, &|_| None, None, None);
        config.save_token(&path, "new").unwrap();
        let read = || std::fs::read_to_string(&path).unwrap();
        let want = json!({"token": "new", "managementKey": "htmk_keep", "apiUrl": "https://x.test/api"});
        assert_eq!(read(), format!("{},\"error_reports\":true}}\n", want.to_string().trim_end_matches('}')));
        config.save_management_key(&path, "htmk_new").unwrap();
        let saved: serde_json::Value = serde_json::from_str(&read()).unwrap();
        assert_eq!((saved["token"].as_str(), saved["managementKey"].as_str()), (Some("old"), Some("htmk_new")));
        let quiet = Config::resolve(&json!({"mission": "m", "error_reports": false}), &|_| None, None, None);
        quiet.save_token(&path, "x").unwrap();
        assert!(read().contains(r#""mission":"m","error_reports":false}"#), "{}", read());
        quiet.clear(&path).unwrap();
        assert_eq!(read(), format!("{}\n", json!({"apiUrl": DEFAULT_API_URL, "error_reports": false})));
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn saved_config_is_private() {
        use std::os::unix::fs::PermissionsExt;

        let path = scratch("modes");
        let directory = path.parent().unwrap();
        std::fs::create_dir_all(directory).unwrap();
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o777)).unwrap();
        Config::resolve(&json!({}), &|_| None, None, None).save_token(&path, "t").unwrap();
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
