use std::fmt;
use std::path::PathBuf;

use serde_json::Value;

use crate::CliError;

pub const DEFAULT_API_URL: &str = "https://api.hypertask.ai/api";
const LEGACY_API_URL: &str = "https://app.hypertask.ai/api";
/// Read in this order, so a later name wins, as in the Zig CLI.
const TOKEN_VARIABLES: [&str; 3] = ["HYPERTASKS_JWT_TOKEN", "HT_AGENT_TOKEN", "HT_TOKEN"];
const TOKEN_HINT: &str = "create or open an agent at https://app.hypertask.ai/agents, copy its token, then run: hypertask login --token <token>";
pub const RECOVERY_HINT: &str = "Open https://app.hypertask.ai/agents. An owner can renew the SAME agent using: hypertask agents rotate-token --id <agent-id> --management-key <owner-management-key>. The old token stops working. Then run: hypertask login --token <new-token>. For environment or --token logins, replace that token at its source. Revoked tokens cannot be refreshed; do not create another identity.";

/// A JWT whose `Debug` output never shows it.
#[derive(Clone)]
pub struct SecretToken(String);

impl SecretToken {
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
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
}

impl Config {
    /// Precedence, lowest first: the `config.json` value, environment, flags. Empty environment values are ignored.
    #[must_use]
    pub fn resolve(
        file: &Value,
        env: &dyn Fn(&str) -> Option<String>,
        token: Option<String>,
        url: Option<String>,
    ) -> Self {
        let var = |name: &str| env(name).filter(|value| !value.is_empty());
        let saved = |key: &str| file[key].as_str().map(str::to_owned);
        let token = token.or_else(|| TOKEN_VARIABLES.into_iter().rev().find_map(var)).or_else(|| saved("token"));
        let file_url =
            saved("apiUrl").map(|saved| if saved == LEGACY_API_URL { DEFAULT_API_URL.to_owned() } else { saved });
        let url = url.or_else(|| var("HYPERTASKS_API_URL")).or(file_url);
        let api_url = url.as_deref().unwrap_or(DEFAULT_API_URL).trim_end_matches('/').to_owned();
        Self { token: token.filter(|token| !token.is_empty()).map(SecretToken), api_url }
    }

    /// Reads `config.json`, when it exists and parses, and the process environment.
    #[must_use]
    pub fn load(token: Option<String>, url: Option<String>) -> Self {
        let read = |path: PathBuf| std::fs::read(path).ok().and_then(|raw| serde_json::from_slice(&raw).ok());
        let file: Value = config_path().ok().and_then(read).unwrap_or_default();
        Self::resolve(&file, &|name| std::env::var(name).ok(), token, url)
    }

    pub fn require_token(&self) -> Result<&SecretToken, CliError> {
        self.token.as_ref().ok_or_else(|| CliError::Usage(format!("authentication token is missing: {TOKEN_HINT}")))
    }
}

/// `~/.hypertask/config.json`, with the home directory from `HOME` then `USERPROFILE`, as in the Zig CLI.
pub fn config_path() -> Result<PathBuf, CliError> {
    let home = ["HOME", "USERPROFILE"].into_iter().filter_map(std::env::var_os).find(|home| !home.is_empty());
    let home = home.ok_or_else(|| CliError::Config("no home directory: set HOME".into()))?;
    Ok(PathBuf::from(home).join(".hypertask").join("config.json"))
}

#[cfg(test)]
mod tests {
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
}
