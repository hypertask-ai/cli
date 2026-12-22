use std::num::NonZeroU64;

use crate::CliError;

/// An id that only `parse` can build, so every value passed its check.
macro_rules! id {
    ($name:ident($inner:ty), $parse:expr) => {
        #[derive(Clone, Debug, PartialEq, Eq, Hash)]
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
    };
}

id!(BoardId(NonZeroU64), |text| text.parse().ok());
id!(TaskId(NonZeroU64), |text| text.parse().ok());
id!(CommentId(NonZeroU64), |text| text.parse().ok());
id!(AgentId(String), |text| {
    let valid = !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    valid.then(|| text.to_owned())
});
// An uppercase prefix that starts with a letter, a dash, then a positive number: `HTPR-10583`.
id!(TicketKey(String), |text| {
    let (prefix, number) = text.split_once('-')?;
    let prefix_ok = prefix.starts_with(|c: char| c.is_ascii_uppercase())
        && prefix.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    let number_ok = number.bytes().all(|b| b.is_ascii_digit()) && number.parse::<NonZeroU64>().is_ok();
    (prefix_ok && number_ok).then(|| text.to_owned())
});

#[cfg(test)]
mod tests {
    use super::{AgentId, BoardId, CommentId, TaskId, TicketKey};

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
