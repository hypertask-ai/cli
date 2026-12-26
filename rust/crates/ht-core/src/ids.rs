use std::fmt;
use std::num::NonZeroU64;

use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::Value;

use crate::CliError;

/// An id that only `parse` can build, so every value passed its check.
macro_rules! id {
    ($name:ident($inner:ty), $parse:expr) => {
        #[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
        #[serde(transparent)]
        pub struct $name($inner);

        impl $name {
            pub fn parse(text: &str) -> Result<Self, CliError> {
                let parse: fn(&str) -> Option<$inner> = $parse;
                let invalid = || CliError::Usage(format!("invalid {}: {text:?}", stringify!($name)));
                parse(text.trim()).map(Self).ok_or_else(invalid)
            }

            #[must_use]
            pub fn get(&self) -> &$inner {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = match Value::deserialize(deserializer)? {
                    Value::String(text) => text,
                    Value::Number(number) => number.to_string(),
                    _ => return Err(de::Error::custom(concat!("invalid type for ", stringify!($name)))),
                };
                Self::parse(&text).map_err(|_| de::Error::custom(format!("invalid {}: {text:?}", stringify!($name))))
            }
        }

        impl From<$name> for Value {
            fn from(id: $name) -> Self {
                serde_json::to_value(id).unwrap_or_default()
            }
        }
    };
}

id!(BoardId(NonZeroU64), |text| text.parse().ok());
id!(TaskId(NonZeroU64), |text| text.parse().ok());
id!(CommentId(NonZeroU64), |text| text.parse().ok());
id!(AgentId(String), |text| {
    let valid = !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    valid.then(|| text.to_owned())
});
id!(TicketKey(String), |text| {
    let (prefix, number) = text.split_once('-')?;
    let prefix_ok = prefix.starts_with(|c: char| c.is_ascii_uppercase())
        && prefix.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
    let number_ok = number.bytes().all(|b| b.is_ascii_digit()) && number.parse::<NonZeroU64>().is_ok();
    (prefix_ok && number_ok).then(|| text.to_owned())
});

#[cfg(test)]
mod tests {
    use super::{AgentId, BoardId, CommentId, TaskId, TicketKey};

    #[test]
    fn ids_read_numbers_or_numeric_strings_and_write_their_inner_value() {
        assert_eq!(serde_json::from_str::<TaskId>("7").unwrap(), TaskId::parse("7").unwrap());
        assert_eq!(serde_json::from_str::<CommentId>("\"7\"").unwrap(), CommentId::parse("7").unwrap());
        for bad in ["null", "true", "0", "-1", "1.5", "\"x\"", "[]"] {
            assert!(serde_json::from_str::<TaskId>(bad).is_err(), "{bad}");
        }
        assert_eq!(serde_json::Value::from(TaskId::parse("7").unwrap()), serde_json::json!(7));
        assert_eq!(serde_json::Value::from(TicketKey::parse("A_B-7").unwrap()), serde_json::json!("A_B-7"));
    }

    #[test]
    fn ids_accept_only_their_shape() {
        assert_eq!(BoardId::parse(" 15 ").unwrap().get().get(), 15);
        assert_eq!(TicketKey::parse("HTPR-10583").unwrap().get(), "HTPR-10583");
        assert!(AgentId::parse("agent_7-x").is_ok());
        assert!(["0", "-3", "abc", ""].iter().all(|bad| TaskId::parse(bad).is_err() && CommentId::parse(bad).is_err()));
        assert!(["", "a b", "a/b"].iter().all(|bad| AgentId::parse(bad).is_err()));
        let bad_keys = ["HTPR", "HTPR-0", "htpr-1", "-1", "HTPR-1a", "HTPR-+1", "1X-2"];
        assert!(bad_keys.iter().all(|bad| TicketKey::parse(bad).is_err()));
    }
}
