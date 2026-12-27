use clap::Args;
use ht_core::http::decode;
use ht_core::{Api, CliError};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::Value;

use super::usage;

const MAX_LENGTH: usize = 256;

#[derive(Args, Debug)]
pub struct KeyArg {
    #[arg(
        long,
        value_name = "key",
        help = "Reuse the key from a failed run, with the same input, so the retry cannot create a duplicate"
    )]
    idempotency_key: Option<String>,
}

impl KeyArg {
    /// The caller's key, or a new one when the flag is absent.
    pub fn resolve(&self) -> Result<IdempotencyKey, CliError> {
        self.idempotency_key.as_deref().map_or_else(IdempotencyKey::generate, IdempotencyKey::parse)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct IdempotencyKey(String);

impl IdempotencyKey {
    pub fn generate() -> Result<Self, CliError> {
        let mut bytes = [0_u8; 16];
        let failed = |_| CliError::Config("the system random source is unavailable".into());
        SystemRandom::new().fill(&mut bytes).map_err(failed)?;
        Ok(Self(format!("ht-cli-{:032x}", u128::from_be_bytes(bytes))))
    }

    /// The server treats a blank key as no key, so a blank one is refused here.
    fn parse(text: &str) -> Result<Self, CliError> {
        if text.is_empty() || text.len() > MAX_LENGTH || !text.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(usage("--idempotency-key must be 1 to 256 ASCII characters without spaces"));
        }
        Ok(Self(text.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Sends one create and returns the status and body, whatever the status.
    pub fn send(&self, api: &dyn Api, path: &str, body: &Value) -> Result<(u16, String), CliError> {
        api.create(path, body, &self.0)
    }

    pub fn post(&self, api: &dyn Api, path: &str, body: &Value) -> Result<Value, CliError> {
        let (status, text) = self.send(api, path, body)?;
        decode(status, &text)
    }

    /// The next step after a create failed in a way worth repeating.
    pub fn retry_step(&self) -> String {
        format!("retry the same command with --idempotency-key {} so it cannot create a duplicate.", self.0)
    }
}

/// Posts one create under a new key, for commands without `--idempotency-key`.
pub fn create(api: &dyn Api, path: &str, body: &Value) -> Result<Value, CliError> {
    IdempotencyKey::generate()?.post(api, path, body)
}

#[cfg(test)]
mod tests {
    use super::IdempotencyKey;
    use crate::Command;
    use crate::commands::fake::{FakeApi, command};
    use crate::commands::{
        admin, ai, chat, comment, decision, draft, fields, labels, pages, project, report, section, skills, task, time,
        view, webhook,
    };

    fn keys(words: &[&str], replies: &[(u16, &str)]) -> Vec<String> {
        let api = FakeApi::new(replies);
        match command(words) {
            Command::Task { command } => drop(task::run(&api, &command)),
            Command::Comment { command } => drop(comment::run(&api, &command, true)),
            Command::Activity { command } => drop(comment::run_activity(&api, &command, true)),
            Command::Pages { command } => drop(pages::run(&api, &command)),
            Command::Report { command } => drop(report::run(&api, &command)),
            Command::Project { command } => drop(project::run(&api, command)),
            Command::Ai { command } => drop(ai::run(&api, &command)),
            Command::Admin { command, .. } => drop(admin::run(&api, &command)),
            Command::Chat { command: chat::ChatCommand::Reply(args) } => drop(chat::reply(&api, &args)),
            Command::Decision { command } => drop(decision::run(&api, &command)),
            Command::Draft { command } => drop(draft::run(&api, &command)),
            Command::Fields { command } => drop(fields::run(&api, &command)),
            Command::Labels { command } => drop(labels::run(&api, &command)),
            Command::Section { command } => drop(section::run(&api, &command)),
            Command::Skills { command } => drop(skills::run(&api, &command)),
            Command::Time { command } => drop(time::run(&api, &command)),
            Command::View { command } => drop(view::run(&api, &command)),
            Command::Webhook { command } => drop(webhook::run(&api, &command)),
            _ => panic!("{words:?}"),
        }
        api.keys()
    }

    #[test]
    fn generated_keys_are_unique_and_valid() {
        let (first, second) = (IdempotencyKey::generate().unwrap(), IdempotencyKey::generate().unwrap());
        assert_ne!(first, second);
        let digits = first.0.strip_prefix("ht-cli-").unwrap();
        assert!(digits.len() == 32 && digits.bytes().all(|byte| byte.is_ascii_hexdigit()), "{first:?}");
        assert_eq!(IdempotencyKey::parse(&first.0).unwrap(), first);
    }

    #[test]
    fn blank_long_and_unprintable_keys_are_refused() {
        let long = "k".repeat(257);
        for bad in ["", " ", "a b", "a\nb", "clé", long.as_str()] {
            assert_eq!(IdempotencyKey::parse(bad).unwrap_err().exit_code(), 2, "{bad:?}");
        }
        assert!(IdempotencyKey::parse(&long[1..]).is_ok());
    }

    #[test]
    fn a_given_key_is_sent_in_both_flag_forms() {
        let creates: [&[&str]; 2] =
            [&["task", "create", "--project", "15", "--title", "T"], &["comment", "add", "HTPR-1", "--text", "x"]];
        for words in creates {
            for flag in [&["--idempotency-key", "my-key-123"][..], &["--idempotency-key=my-key-123"]] {
                assert_eq!(keys(&[words, flag].concat(), &[]), ["my-key-123"], "{words:?} {flag:?}");
            }
            assert_eq!(keys(&[words, &["--idempotency-key", ""]].concat(), &[]), Vec::<String>::new(), "{words:?}");
        }
        let replies = [(200, r#"{"tasks":[{"id":94391,"projectId":15}]}"#), (200, r#"{"run":{"id":"one"}}"#)];
        let note = ["activity", "add", "HTPR-1", "--text", "x", "--idempotency-key", "my-key-123"];
        assert_eq!(keys(&note, &replies), ["my-key-123"]);
    }

    #[test]
    fn every_create_the_server_can_replay_gets_a_key() {
        let creates: [&[&str]; 17] = [
            &["task", "create", "--project", "15", "--title", "T"],
            &["comment", "add", "HTPR-1", "--text", "x"],
            &["pages", "create", "--task", "HTPR-1", "--content", "x"],
            &["report", "create", "weekly", "--project", "15", "--title", "T", "--body", "<p>x</p>"],
            &["project", "create-board", "--team", "t1", "--title", "B"],
            &["ai", "write", "note", "--project", "15", "--create"],
            &["admin", "keys", "create", "--name", "K"],
            &["decision", "create", "HTPR-1", "--question", "Q", "--option", "a", "--option", "b"],
            &["draft", "create", "HTPR-1", "--text", "x"],
            &["fields", "create", "--project", "15", "--name", "F"],
            &["labels", "create", "--project", "15", "--name", "L"],
            &["section", "create", "--project", "15", "--title", "S"],
            &["skills", "create", "--name", "s", "--description", "d", "--body", "b"],
            &["time", "log", "HTPR-1", "30"],
            &["time", "start", "HTPR-1"],
            &["view", "create", "--project", "15", "--title", "V"],
            &["webhook", "configure", "--url", "https://example.test/hook"],
        ];
        for words in creates {
            let sent = keys(words, &[]);
            assert!(sent.len() == 1 && sent[0].starts_with("ht-cli-"), "{words:?}: {sent:?}");
        }
        let history = [(200, r#"{"messages":[{"id":"m1","role":"human"}]}"#)];
        assert_eq!(keys(&["chat", "reply", "chat-1", "--text", "x"], &history).len(), 1);
        let replies = [
            (200, r#"{"success":true,"comment":{"id":7}}"#),
            (200, r#"{"success":true,"attachments":[{"id":1}]}"#),
        ];
        let attach = ["comment", "add", "HTPR-1", "--text", "x", "--attach", "https://example.test/a.png"];
        let sent = keys(&attach, &replies);
        assert!(sent.len() == 2 && sent[0] != sent[1], "{sent:?}");
    }

    #[test]
    fn other_writes_get_no_key() {
        let writes: [&[&str]; 5] = [
            &["report", "delete", "weekly", "--project", "15", "--confirm"],
            &["admin", "agents", "create", "--name", "A"],
            &["admin", "tokens", "mint"],
            &["time", "stop", "HTPR-1"],
            &["webhook", "rotate-secret"],
        ];
        for words in writes {
            assert_eq!(keys(words, &[]), Vec::<String>::new(), "{words:?}");
        }
    }
}
