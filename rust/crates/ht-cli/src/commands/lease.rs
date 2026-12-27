//! The agent mutation lease that some task writes need.
use ht_api::Failure;
use ht_api::generated::{ClaimLeaseRequest, ReleaseLeaseRequest};
use ht_core::http::decode;
use ht_core::ids::TaskId;
use ht_core::{Api, CliError, Method};
use serde_json::Value;

const TTL_SECONDS: u64 = 120;
const MISSING_CODE: &str = "agent_mutation_lease_missing";
/// The same refusal from a route that sends no code.
const MISSING_TEXT: &str = "Caller holds no agent mutation lease";

/// Claims a lease only when the server asks for one, and releases on drop only what it claimed.
/// Claiming up front would fail for an agent that already holds the lease.
pub struct Lease<'a> {
    api: &'a dyn Api,
    claimed: Option<TaskId>,
}

impl<'a> Lease<'a> {
    pub fn new(api: &'a dyn Api) -> Self {
        Self { api, claimed: None }
    }

    /// Posts one write. `task` finds the task to lease and runs only when the server asks for a lease.
    pub fn post(
        &mut self,
        path: &str,
        body: &Value,
        task: impl FnOnce() -> Result<TaskId, CliError>,
    ) -> Result<Value, CliError> {
        let (status, text) = self.api.request(Method::Post, path, Some(body))?;
        if self.claimed.is_some() || !is_missing(&text) {
            return decode(status, &text);
        }
        let task_id = task()?;
        let claim = ClaimLeaseRequest {
            task_id: task_id.clone(),
            ttl_seconds: Some(TTL_SECONDS),
            lease_token: None,
            require_assignment: None,
            require_unassigned: None,
            require_no_agent_assignment: None,
        };
        self.api.post("/mcp/tasks/lease/claim", Some(&ht_api::body(&claim)?))?;
        self.claimed = Some(task_id);
        self.api.post(path, Some(body))
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let Some(task_id) = self.claimed.take() else { return };
        if let Ok(release) = ht_api::body(&ReleaseLeaseRequest { task_id, lease_token: None }) {
            self.api.post("/mcp/tasks/lease/release", Some(&release)).ok();
        }
    }
}

fn is_missing(text: &str) -> bool {
    let reply: Value = serde_json::from_str(text).unwrap_or_default();
    reply["code"] == MISSING_CODE || Failure::read(text).error_contains(MISSING_TEXT)
}
