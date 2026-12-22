use clap::{Args, Subcommand};
use ht_core::{Api, CliError};
use serde_json::{Map, Value};

use super::missing;
use super::task::insert_text;

#[derive(Subcommand, Debug)]
pub enum UserCommand {
    #[command(about = "Update current user profile")]
    Update(ProfileArgs),
}

#[derive(Args, Debug)]
pub struct ProfileArgs {
    #[arg(long, allow_hyphen_values = true, value_name = "displayName", help = "Display name")]
    name: Option<String>,
    #[arg(long, value_name = "url", help = "Profile photo URL")]
    photo: Option<String>,
}

pub fn run(api: &dyn Api, command: &UserCommand) -> Result<Value, CliError> {
    let UserCommand::Update(args) = command;
    if args.name.is_none() && args.photo.is_none() {
        return Err(missing("--name <displayName> or --photo <url>"));
    }
    let mut body = Map::new();
    insert_text(&mut body, "displayName", args.name.as_deref());
    insert_text(&mut body, "photoURL", args.photo.as_deref());
    api.patch("/mcp/user/profile", &body.into())
}

#[cfg(test)]
mod tests {
    use ht_core::{CliError, Method};
    use serde_json::{Value, json};

    use crate::Command;
    use crate::commands::fake::{self, Call, FakeApi};

    fn run(args: &[&str]) -> (Result<Value, CliError>, Vec<Call>) {
        let api = FakeApi::new(&[]);
        let Command::User { command } = fake::command(&[&["user"][..], args].concat()) else { panic!("{args:?}") };
        (super::run(&api, &command), api.calls())
    }

    #[test]
    fn update_patches_the_profile() {
        let (result, calls) = run(&["update", "--name", "Ada", "--photo", "https://x.test/a.png"]);
        result.unwrap();
        let body = json!({"displayName": "Ada", "photoURL": "https://x.test/a.png"});
        assert_eq!(calls, [(Method::Patch, "/mcp/user/profile".to_owned(), Some(body))]);
        let (_, calls) = run(&["update", "--photo", "https://x.test/b.png"]);
        assert_eq!(calls[0].2, Some(json!({"photoURL": "https://x.test/b.png"})));
    }

    #[test]
    fn update_needs_a_field() {
        let (result, calls) = run(&["update"]);
        assert_eq!((result.unwrap_err().exit_code(), calls.len()), (2, 0));
        assert!(fake::rejected(&["user", "delete"]));
    }
}
