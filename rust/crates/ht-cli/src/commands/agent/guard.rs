use ht_core::CliError;

use super::Session;

pub fn guard(session: &Session, slug: Option<&str>, ticket: Option<&str>) -> Result<(), CliError> {
    let env = session.env;
    let scoped_slug = env("HT_CAPABILITY_AGENT_SLUG");
    let environment_slug = env("HT_AGENT_SLUG");
    let actual_slug = guarded_slug(scoped_slug.as_deref(), slug, environment_slug.as_deref())?;
    let scoped_ticket = env("HT_CAPABILITY_TICKET");
    let expires_at = env("HT_CAPABILITY_EXPIRES_AT").map(|value| expiry(&value)).transpose()?;
    check(session.now, expires_at, scoped_slug.as_deref(), actual_slug, scoped_ticket.as_deref(), ticket)
}

fn expiry(value: &str) -> Result<i64, CliError> {
    value.parse().map_err(|_| CliError::Config(format!("HT_CAPABILITY_EXPIRES_AT must be Unix seconds, got {value:?}")))
}

fn denied(reason: &str) -> CliError {
    CliError::Permission(format!(
        "this token does not have the required access: {reason}. Request a fresh capability for this agent and ticket."
    ))
}

fn guarded_slug<'a>(
    scoped: Option<&str>,
    option: Option<&'a str>,
    environment: Option<&'a str>,
) -> Result<Option<&'a str>, CliError> {
    if scoped.is_some() && option.is_some() {
        return Err(denied("a scoped capability does not accept --slug"));
    }
    Ok(if scoped.is_some() { environment } else { option.or(environment) })
}

fn check(
    now: i64,
    expires_at: Option<i64>,
    scoped_slug: Option<&str>,
    actual_slug: Option<&str>,
    scoped_ticket: Option<&str>,
    ticket: Option<&str>,
) -> Result<(), CliError> {
    if expires_at.is_some_and(|expires_at| now > expires_at) {
        return Err(denied("the capability has expired"));
    }
    if scoped_slug.is_some_and(|expected| actual_slug != Some(expected)) {
        return Err(denied("the capability belongs to another agent"));
    }
    if scoped_ticket.is_some_and(|expected| ticket != Some(expected)) {
        return Err(denied("the capability is scoped to another ticket"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{check, guarded_slug};
    use crate::commands::agent::tests::{Fixture, drive};

    #[test]
    fn capability_guards_reject_expired_and_cross_ticket_operations() {
        let code = |result: Result<(), ht_core::CliError>| result.unwrap_err().exit_code();
        assert_eq!(code(check(11, Some(10), None, None, None, None)), 5);
        assert_eq!(code(check(10, Some(10), Some("dev-3"), Some("dev-2"), None, None)), 5);
        assert_eq!(code(check(10, None, None, None, Some("HTPR-1"), Some("HTPR-2"))), 5);
        assert_eq!(code(check(10, None, None, None, Some("HTPR-1"), None)), 5);
        assert!(check(10, Some(10), Some("dev-3"), Some("dev-3"), Some("HTPR-1"), Some("HTPR-1")).is_ok());
    }

    #[test]
    fn a_scoped_capability_rejects_command_line_slug_overrides() {
        assert_eq!(guarded_slug(Some("dev-3"), Some("dev-3"), Some("dev-3")).unwrap_err().exit_code(), 5);
        assert_eq!(guarded_slug(Some("dev-3"), None, Some("dev-3")).unwrap(), Some("dev-3"));
        assert_eq!(guarded_slug(None, Some("dev-2"), Some("dev-3")).unwrap(), Some("dev-2"));
    }

    #[test]
    fn a_ticket_outside_the_capability_is_refused_before_any_request() {
        let env = [("HT_CAPABILITY_TICKET", "HTPR-1"), ("HT_CAPABILITY_EXPIRES_AT", "1757000001")];
        let fixture = Fixture { env: &env, ..Fixture::default() };
        let other = drive(&["say", "htpr-2", "<p>hi</p>"], &fixture);
        assert_eq!((other.code(), other.calls.len()), (Some(5), 0));
        let late = Fixture { env: &env, now: 1_757_000_002, ..Fixture::default() };
        let expired = drive(&["take", "HTPR-1"], &late);
        assert_eq!((expired.code(), expired.calls.len()), (Some(5), 0));
        let scoped = [("HT_CAPABILITY_AGENT_SLUG", "dev-3"), ("HT_AGENT_SLUG", "dev-3")];
        let fixture = Fixture { env: &scoped, ..Fixture::default() };
        let overridden = drive(&["move", "HTPR-1", "Done", "--slug", "dev-3"], &fixture);
        assert_eq!((overridden.code(), overridden.calls.len()), (Some(5), 0));
        let broken = [("HT_CAPABILITY_EXPIRES_AT", "soon")];
        let fixture = Fixture { env: &broken, ..Fixture::default() };
        assert_eq!(drive(&["drop", "HTPR-1"], &fixture).code(), Some(9));
    }
}
