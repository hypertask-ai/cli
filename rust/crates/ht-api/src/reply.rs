use ht_core::error::UNUSABLE;
use ht_core::http::decode;
use ht_core::{Api, CliError};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::generated::ProblemDetails;

/// A reply that matched `T`, next to the server's own JSON, which commands print unchanged.
#[derive(Clone, Debug, PartialEq)]
pub struct Reply<T> {
    pub raw: Value,
    pub data: T,
}

impl<T: DeserializeOwned> Reply<T> {
    pub fn parse(raw: Value) -> Result<Self, CliError> {
        let data = read(&raw)?;
        Ok(Self { raw, data })
    }

    pub fn decode(status: u16, text: &str) -> Result<Self, CliError> {
        Self::parse(decode(status, text)?)
    }

    pub fn get(api: &dyn Api, path: &str) -> Result<Self, CliError> {
        Self::parse(api.get(path)?)
    }
}

/// Checks a reply against `T`. A missing or mistyped required field is a server error that names the field.
pub fn read<T: DeserializeOwned>(raw: &Value) -> Result<T, CliError> {
    if raw.is_null() {
        return Err(CliError::Server(UNUSABLE.into()));
    }
    T::deserialize(raw).map_err(|error| CliError::Server(format!("the server returned an invalid response: {error}")))
}

/// The JSON body of a typed request.
pub fn body<T: Serialize>(request: &T) -> Result<Value, CliError> {
    serde_json::to_value(request).map_err(|error| CliError::Usage(format!("the request is not valid JSON: {error}")))
}

/// The failure fields any route can answer with, whatever the status.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Failure {
    pub success: Option<bool>,
    pub error: Option<String>,
    pub message: Option<String>,
}

impl Failure {
    #[must_use]
    pub fn read(text: &str) -> Self {
        let failure: Self = serde_json::from_str(text).unwrap_or_default();
        if failure.error.is_some() || failure.message.is_some() {
            return failure;
        }
        let problem = serde_json::from_str::<ProblemDetails>(text).ok();
        Self { error: problem.map(|problem| problem.detail), ..failure }
    }

    #[must_use]
    pub fn error_contains(&self, text: &str) -> bool {
        self.error.as_deref().is_some_and(|error| error.contains(text))
    }
}

#[cfg(test)]
mod tests {
    use super::Failure;

    #[test]
    fn failures_are_read_from_any_body() {
        let failure = Failure::read(r#"{"success":false,"error":"Task not found"}"#);
        assert!(failure.success == Some(false) && failure.error_contains("not found"));
        assert_eq!(Failure::read("<html>"), Failure::default());
        let problem = r#"{"type":"about:blank","title":"Not Found","status":404,"detail":"Task not found"}"#;
        assert!(Failure::read(problem).error_contains("not found"));
        let both =
            r#"{"type":"x","title":"t","status":409,"detail":"new","error":"old","allowed_values":[1,"a",null]}"#;
        assert_eq!(Failure::read(both).error.as_deref(), Some("old"));
    }
}
