use std::fmt::Write;

use ht_core::{CliError, Query};
use ring::hmac;
use serde_json::{Value, json};

use super::{ReplayArgs, Session};
use crate::commands::usage;

pub const DELIVERY_WINDOW: usize = 25;
const NO_SECRET: &str = concat!(
    "set HYPERTASK_WEBHOOK_SECRET (or WEBHOOK_SECRET) to the agent's webhook secret; ",
    "it is never read from the command line"
);
const NO_PAYLOADS: &str = concat!(
    "no recorded payloads came back. Ask the owner to switch on the htpr-6124-agent-dev-loop flag for this account, ",
    "and check the agent has run events switched on"
);

#[derive(Debug, PartialEq, Eq)]
pub struct Recorded {
    pub event: String,
    pub delivery_id: String,
    pub body: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub matches: Vec<Recorded>,
    pub saw_payload: bool,
    pub partial: bool,
}

struct Secret(Vec<u8>);

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.fill(0);
    }
}

#[must_use]
pub fn signature_header(secret: &[u8], timestamp: &str, body: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    let mut context = hmac::Context::with_key(&key);
    context.update(timestamp.as_bytes());
    context.update(b".");
    context.update(body.as_bytes());
    let mut header = String::from("sha256=");
    for byte in context.sign().as_ref() {
        let _ = write!(header, "{byte:02x}");
    }
    header
}

fn header_safe(value: &str) -> bool {
    (1..=200).contains(&value.len()) && value.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
}

fn broken(what: &str) -> CliError {
    CliError::Server(format!("a recorded delivery has {what}"))
}

pub fn select_run(deliveries: &[Value], run_id: &str) -> Result<Selection, CliError> {
    let mut selection = Selection::default();
    let mut oldest_matches = false;
    for (index, delivery) in deliveries.iter().enumerate().rev() {
        let Some(payload) = delivery.get("payload").filter(|payload| payload.is_object()) else { continue };
        selection.saw_payload = true;
        if payload["runId"].as_str() != Some(run_id) {
            continue;
        }
        oldest_matches |= index + 1 == deliveries.len();
        let event = payload["event"].as_str().ok_or_else(|| broken("no event name"))?;
        let delivery_id = payload["deliveryId"].as_str().ok_or_else(|| broken("no delivery id"))?;
        if !header_safe(event) || !header_safe(delivery_id) {
            return Err(broken("an unusable event or delivery id"));
        }
        let body = payload.to_string();
        selection.matches.push(Recorded { event: event.to_owned(), delivery_id: delivery_id.to_owned(), body });
    }
    selection.partial = oldest_matches && deliveries.len() >= DELIVERY_WINDOW;
    Ok(selection)
}

fn local_url(value: &str) -> Result<&str, CliError> {
    let scheme = value.split_once(':').map(|(scheme, _)| scheme).filter(|scheme| {
        scheme.starts_with(|first: char| first.is_ascii_alphabetic())
            && scheme.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
    });
    let scheme = scheme.ok_or_else(|| usage("--url must be a full URL, for example http://localhost:3000/"))?;
    if scheme != "http" && scheme != "https" {
        return Err(usage("--url must use http or https"));
    }
    Ok(value)
}

fn webhook_secret(session: &Session) -> Result<Secret, CliError> {
    let value = (session.env)("HYPERTASK_WEBHOOK_SECRET").or_else(|| (session.env)("WEBHOOK_SECRET"));
    value.map(|value| Secret(value.into_bytes())).ok_or_else(|| usage(NO_SECRET))
}

pub fn replay(session: &Session, args: &ReplayArgs) -> Result<String, CliError> {
    let url = local_url(&args.url)?;
    let agent = args.agent.as_deref().unwrap_or("self");
    let secret = webhook_secret(session)?;
    let mut path = Query::new("/mcp/webhooks");
    path.add("agent_id", agent);
    let reply = session.api.get(path.as_str())?;
    let deliveries = reply["deliveries"].as_array().map_or(&[][..], Vec::as_slice);
    let selection = select_run(deliveries, &args.run_id)?;
    if selection.matches.is_empty() {
        let message = if selection.saw_payload {
            format!("run {} is not in this agent's last {DELIVERY_WINDOW} recorded deliveries", args.run_id)
        } else {
            NO_PAYLOADS.to_owned()
        };
        return Err(CliError::NotFound(message));
    }
    if selection.partial {
        eprintln!(
            "warning: run {} reaches the oldest retained delivery, so earlier events of this run may be missing",
            args.run_id
        );
    }
    let timestamp = session.now.to_string();
    let mut failed = false;
    let mut replayed = Vec::new();
    for recorded in &selection.matches {
        let signature = signature_header(&secret.0, &timestamp, &recorded.body);
        let headers = [
            ("Content-Type", "application/json"),
            ("X-Hypertask-Event", recorded.event.as_str()),
            ("X-Hypertask-Delivery", recorded.delivery_id.as_str()),
            ("X-Hypertask-Timestamp", timestamp.as_str()),
            ("X-Hypertask-Signature", signature.as_str()),
        ];
        let mut entry = json!({"deliveryId": recorded.delivery_id, "event": recorded.event});
        match (session.deliver)(url, &headers, &recorded.body) {
            Ok(status) => {
                failed |= !(200..300).contains(&status);
                entry["status"] = status.into();
            }
            Err(error) => {
                failed = true;
                entry["status"] = Value::Null;
                entry["error"] = error.into();
            }
        }
        replayed.push(entry);
    }
    let summary = json!({"success": !failed, "runId": args.run_id, "partial": selection.partial, "replayed": replayed});
    if failed {
        (session.out)(&summary.to_string());
        return Err(CliError::Server("the local handler did not accept every replayed delivery".into()));
    }
    Ok(summary.to_string())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{DELIVERY_WINDOW, select_run, signature_header};
    use crate::commands::agent::tests::{Delivered, Fixture, drive, get};

    const SECRET: [(&str, &str); 1] = [("HYPERTASK_WEBHOOK_SECRET", "whsec_test")];

    fn delivery(run: &str, event: &str, id: &str) -> Value {
        json!({"payload": {"runId": run, "event": event, "deliveryId": id}})
    }

    #[test]
    fn signatures_match_the_app_and_sdk() {
        assert_eq!(
            signature_header(b"whsec_test", "1757000000", r#"{"event":"run.created"}"#),
            "sha256=86a3883ccc44eebb4560975dce265a6d7d8bd303f700840de0dc3e03a146a487"
        );
    }

    #[test]
    fn a_run_is_replayed_oldest_first_and_flags_a_truncated_window() {
        let deliveries = [
            delivery("run-1", "run.completed", "d3"),
            delivery("run-2", "run.created", "d2"),
            delivery("run-1", "run.created", "d1"),
            json!({"payload": null}),
        ];
        let selection = select_run(&deliveries, "run-1").unwrap();
        let events: Vec<_> = selection.matches.iter().map(|found| found.delivery_id.as_str()).collect();
        assert_eq!(events, ["d1", "d3"]);
        assert_eq!(selection.matches[0].body, deliveries[2]["payload"].to_string());
        assert!(selection.saw_payload && !selection.partial);
        let mut window = vec![delivery("run-2", "run.created", "x"); DELIVERY_WINDOW - 1];
        window.push(delivery("run-1", "run.created", "d1"));
        assert!(select_run(&window, "run-1").unwrap().partial);
        assert!(!select_run(&[json!({}), json!({"payload": "x"})], "run-1").unwrap().saw_payload);
        let smuggled = [delivery("run-1", "run.created\r\nX-Evil: 1", "d1")];
        assert_eq!(select_run(&smuggled, "run-1").unwrap_err().exit_code(), 7);
        let nameless = [json!({"payload": {"runId": "run-1", "deliveryId": "d1"}})];
        assert_eq!(select_run(&nameless, "run-1").unwrap_err().exit_code(), 7);
    }

    #[test]
    fn replay_signs_each_delivery_without_the_bearer_token() {
        let deliveries = [delivery("run-1", "run.completed", "d2"), delivery("run-1", "run.created", "d1")];
        let reply = json!({"deliveries": deliveries}).to_string();
        let fixture = Fixture { env: &SECRET, replies: &[(200, reply.as_str())], ..Fixture::default() };
        let outcome = drive(&["replay", "run-1", "--url", "http://localhost:3000/hook"], &fixture);
        let summary: Value = serde_json::from_str(&outcome.result.unwrap()).unwrap();
        let replayed = json!([
            {"deliveryId": "d1", "event": "run.created", "status": 200},
            {"deliveryId": "d2", "event": "run.completed", "status": 200}
        ]);
        assert_eq!(summary, json!({"success": true, "runId": "run-1", "partial": false, "replayed": replayed}));
        assert_eq!(outcome.calls, [get("/mcp/webhooks?agent_id=self")]);
        assert_eq!(outcome.delivered.len(), 2);
        let (url, headers, body) = &outcome.delivered[0];
        assert_eq!(url, "http://localhost:3000/hook");
        assert_eq!(body, &deliveries[1]["payload"].to_string());
        let signature = signature_header(b"whsec_test", "1757000000", body);
        let expected = [
            ("Content-Type", "application/json"),
            ("X-Hypertask-Event", "run.created"),
            ("X-Hypertask-Delivery", "d1"),
            ("X-Hypertask-Timestamp", "1757000000"),
            ("X-Hypertask-Signature", signature.as_str()),
        ];
        let named: Vec<(&str, &str)> = headers.iter().map(|(name, value)| (name.as_str(), value.as_str())).collect();
        assert_eq!(named, expected);
        assert!(!named.iter().any(|(name, _)| name.eq_ignore_ascii_case("authorization")));
    }

    #[test]
    fn a_rejected_or_unreachable_handler_prints_the_summary_and_fails() {
        let deliveries = [delivery("run-1", "run.completed", "d2"), delivery("run-1", "run.created", "d1")];
        let reply = json!({"deliveries": deliveries}).to_string();
        let statuses = [Ok(500), Err("connection refused")];
        let replies = [(200, reply.as_str())];
        let fixture = Fixture { env: &SECRET, replies: &replies, statuses: &statuses, ..Fixture::default() };
        let outcome = drive(&["replay", "run-1", "--url", "https://localhost:3000/", "--agent", "a1"], &fixture);
        assert_eq!(outcome.code(), Some(7));
        assert_eq!(outcome.calls, [get("/mcp/webhooks?agent_id=a1")]);
        let summary: Value = serde_json::from_str(&outcome.printed[0]).unwrap();
        assert_eq!(summary["success"], false);
        assert_eq!(summary["replayed"][0]["status"], 500);
        let unreachable =
            json!({"deliveryId": "d2", "event": "run.completed", "status": null, "error": "connection refused"});
        assert_eq!(summary["replayed"][1], unreachable);
    }

    #[test]
    fn replay_refuses_without_a_secret_a_local_url_or_a_recorded_run() {
        for (args, env) in [
            (&["replay", "run-1", "--url", "http://localhost:3000/"][..], &[][..]),
            (&["replay", "run-1", "--url", "ftp://localhost/"][..], &SECRET[..]),
            (&["replay", "run-1", "--url", "localhost:3000"][..], &SECRET[..]),
            (&["replay", "run-1", "--url", "/hook"][..], &SECRET[..]),
        ] {
            let outcome = drive(args, &Fixture { env, ..Fixture::default() });
            assert_eq!((outcome.code(), outcome.calls.len()), (Some(2), 0), "{args:?}");
        }
        let args = ["replay", "run-1", "--url", "http://localhost:3000/"];
        let other = json!({"deliveries": [delivery("run-2", "run.created", "d1")]}).to_string();
        for reply in [r#"{"deliveries":[]}"#, "{}", other.as_str()] {
            let outcome = drive(&args, &Fixture { env: &SECRET, replies: &[(200, reply)], ..Fixture::default() });
            assert_eq!(outcome.code(), Some(4), "{reply}");
            assert_eq!(outcome.delivered, [] as [Delivered; 0]);
        }
    }
}
