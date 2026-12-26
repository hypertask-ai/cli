use std::fmt;
use std::num::NonZeroU64;

use ht_core::ids::{BoardId, TaskId, TicketKey};
use ht_core::{CliError, Query};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::reply::{Reply, read};

/// The one task a request is about, in the three ways the server accepts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum TaskTarget {
    Id {
        task_id: TaskId,
    },
    Ticket {
        ticket_number: TicketKey,
        #[serde(skip_serializing_if = "Option::is_none")]
        project_id: Option<BoardId>,
    },
    Index {
        unique_index: NonZeroU64,
        project_id: BoardId,
    },
}

impl TaskTarget {
    pub fn add_query(&self, path: &mut Query) {
        match self {
            Self::Id { task_id } => {
                path.add("task_id", &task_id.to_string());
            }
            Self::Ticket { ticket_number, project_id } => {
                path.add("ticket_number", ticket_number.get());
                if let Some(project) = project_id {
                    path.add("project_id", &project.to_string());
                }
            }
            Self::Index { unique_index, project_id } => {
                path.add("unique_index", &unique_index.to_string()).add("project_id", &project_id.to_string());
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListTasksRequest {
    pub project: Option<BoardId>,
    pub created_by: Option<String>,
    pub sort_by: Option<String>,
    pub sort_order: Option<String>,
    pub status: Option<String>,
    pub assigned_to: Vec<String>,
    pub section: Option<String>,
    pub priorities: Vec<String>,
    pub labels: Vec<String>,
    pub has_due_date: bool,
    pub default_limit: Option<u32>,
    pub offset: Option<String>,
}

impl ListTasksRequest {
    #[must_use]
    pub fn path(&self) -> Query {
        let project = self.project.as_ref().map(ToString::to_string);
        let mut path = Query::new("/mcp/tasks");
        path.add_opt("project_id", project.as_deref())
            .add_opt("created_by", self.created_by.as_deref())
            .add_opt("sort_by", self.sort_by.as_deref())
            .add_opt("sort_order", self.sort_order.as_deref())
            .add_opt("status", self.status.as_deref());
        for assignee in &self.assigned_to {
            path.add("assigned_to", assignee);
        }
        path.add_opt("section", self.section.as_deref());
        for level in &self.priorities {
            path.add("priority", level);
        }
        for label in &self.labels {
            path.add("labels", label);
        }
        if self.has_due_date {
            path.add("has_due_date", "true");
        }
        if let Some(limit) = self.default_limit {
            path.add("limit", &limit.to_string());
        }
        path.add("offset", self.offset.as_deref().unwrap_or("0"));
        path
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ContentType {
    Markdown,
}

/// An update to a field that can also be cleared: untouched, sent as `null`, or set.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Patch<T> {
    #[default]
    Keep,
    Clear,
    Set(T),
}

impl<T> Patch<T> {
    #[must_use]
    pub fn is_keep(&self) -> bool {
        matches!(self, Self::Keep)
    }

    #[must_use]
    pub fn set_if(value: Option<T>) -> Self {
        value.map_or(Self::Keep, Self::Set)
    }
}

/// A label id: older labels are numbers, newer ones are UUIDs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LabelId {
    Number(u64),
    Text(String),
}

impl LabelId {
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let digits = text.bytes().all(|byte| byte.is_ascii_digit());
        text.parse().ok().filter(|_| digits).map_or_else(|| Self::Text(text.to_owned()), Self::Number)
    }
}

impl fmt::Display for LabelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(number) => write!(f, "{number}"),
            Self::Text(text) => f.write_str(text),
        }
    }
}

/// The fields a new task and a task update share.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TaskDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_type: Option<ContentType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimate: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CreateTaskRequest {
    pub project_id: BoardId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub compose: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_instructions: Option<String>,
    #[serde(flatten)]
    pub details: TaskDetails,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_task_id: Option<TaskId>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<LabelId>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub assignee: Vec<i64>,
    #[serde(skip)]
    pub idempotency_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UpdateTaskRequest {
    #[serde(flatten)]
    pub target: TaskTarget,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(flatten)]
    pub details: TaskDetails,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request_url: Option<String>,
    #[serde(skip_serializing_if = "Patch::is_keep")]
    pub due_date: Patch<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(rename = "sectionId", skip_serializing_if = "Option::is_none")]
    pub section_id: Option<u64>,
    #[serde(skip_serializing_if = "Patch::is_keep")]
    pub parent_task_id: Patch<TaskId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<LabelId>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub add_labels: Vec<LabelId>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub remove_labels: Vec<LabelId>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub assignee: Vec<i64>,
}

impl UpdateTaskRequest {
    /// An update of `target` that changes nothing yet.
    #[must_use]
    pub fn new(target: TaskTarget) -> Self {
        Self {
            target,
            title: None,
            details: TaskDetails::default(),
            pull_request_url: None,
            due_date: Patch::Keep,
            status: None,
            section_id: None,
            parent_task_id: Patch::Keep,
            labels: None,
            add_labels: Vec::new(),
            remove_labels: Vec::new(),
            assignee: Vec::new(),
        }
    }
}

/// A move to another board.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MoveTaskRequest {
    pub task_id: TaskId,
    pub target_project_id: BoardId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_section_id: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRecord {
    pub id: TaskId,
    pub title: String,
    pub project_id: BoardId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ticket_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub board_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

/// One row of a board list, where only the id is certain. A list that is only printed reads it as a plain number.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRow<I = TaskId> {
    pub id: I,
    pub title: Option<String>,
    pub project_id: Option<BoardId>,
}

/// Any task row, including one that `--fields` cut down: every field may be absent, none may change type.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSummary {
    pub id: Option<TaskId>,
    pub title: Option<String>,
    pub project_id: Option<BoardId>,
    pub ticket_number: Option<String>,
    pub description: Option<String>,
    pub board_title: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdentityWire {
    id: TaskId,
    project_id: Option<BoardId>,
    #[serde(rename = "project_id")]
    legacy_project_id: Option<BoardId>,
    ticket_number: Option<String>,
    board_title: Option<String>,
}

/// The task a reference resolved to.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "IdentityWire")]
pub struct TaskIdentity {
    pub id: TaskId,
    pub project_id: BoardId,
    pub ticket_number: Option<String>,
    pub board_title: Option<String>,
}

impl TryFrom<IdentityWire> for TaskIdentity {
    type Error = &'static str;

    fn try_from(wire: IdentityWire) -> Result<Self, Self::Error> {
        let project_id = wire.project_id.or(wire.legacy_project_id).ok_or("missing field `projectId`")?;
        Ok(Self { id: wire.id, project_id, ticket_number: wire.ticket_number, board_title: wire.board_title })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskListResponse<R = TaskRecord> {
    pub tasks: Vec<R>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

impl Reply<TaskListResponse<TaskSummary>> {
    /// Reads a task list whose rows must match `R`, unless the caller asked the server for fewer fields.
    pub fn tasks<R: serde::de::DeserializeOwned>(raw: Value, projected: bool) -> Result<Self, CliError> {
        if !projected {
            read::<TaskListResponse<R>>(&raw)?;
        }
        Self::parse(raw)
    }

    /// The server's own rows, in the order of `data.tasks`.
    pub fn rows_mut(&mut self) -> &mut [Value] {
        match self.raw.get_mut("tasks") {
            Some(Value::Array(rows)) => rows,
            _ => &mut [],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedTask {
    pub ticket_number: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CreateTaskResponse {
    pub task: Option<CreatedTask>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LabelRecord {
    pub id: LabelId,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LabelListResponse {
    pub labels: Vec<LabelRecord>,
}

#[cfg(test)]
mod tests {
    use ht_core::Query;
    use ht_core::ids::{BoardId, TaskId, TicketKey};
    use serde_json::{Value, json};

    use super::{
        LabelId, Patch, TaskIdentity, TaskListResponse, TaskRecord, TaskRow, TaskSummary, TaskTarget, UpdateTaskRequest,
    };
    use crate::reply::{Reply, body, read};

    fn wire() -> Value {
        json!({"id": 7, "title": "Fix it", "projectId": 15, "ticketNumber": "HTPR-7", "updatedAt": "2026-12-26"})
    }

    fn without(field: &str) -> Value {
        let mut row = wire();
        row.as_object_mut().unwrap().remove(field);
        row
    }

    #[test]
    fn task_records_round_trip() {
        let record: TaskRecord = read(&wire()).unwrap();
        assert_eq!((record.id.clone(), record.title.as_str()), (TaskId::parse("7").unwrap(), "Fix it"));
        assert_eq!(body(&record).unwrap(), wire());
        let page = json!({"tasks": [wire()], "total": 1, "nextCursor": "7"});
        let list: TaskListResponse = read(&page).unwrap();
        assert_eq!(body(&list).unwrap(), page);
    }

    #[test]
    fn a_missing_required_task_field_is_named() {
        for field in ["id", "title", "projectId"] {
            let error = read::<TaskRecord>(&without(field)).unwrap_err();
            assert_eq!(error.exit_code(), 7);
            assert!(error.report().contains(&format!("missing field `{field}`")), "{error:?}");
            let page = json!({"tasks": [without(field)]});
            assert_eq!(read::<TaskListResponse>(&page).unwrap_err().exit_code(), 7, "{field}");
        }
    }

    #[test]
    fn a_mistyped_task_field_or_envelope_is_refused() {
        for (field, bad) in
            [("id", json!(true)), ("id", json!("x")), ("title", json!(5)), ("projectId", json!({})), ("id", json!(0))]
        {
            let mut row = wire();
            row[field] = bad;
            assert_eq!(read::<TaskRecord>(&row).unwrap_err().exit_code(), 7, "{row}");
        }
        for bad in [json!(null), json!({}), json!({"items": []}), json!({"tasks": null}), json!({"tasks": [null]})] {
            assert_eq!(read::<TaskListResponse>(&bad).unwrap_err().exit_code(), 7, "{bad}");
        }
    }

    #[test]
    fn only_a_projected_list_may_drop_required_fields() {
        let page = json!({"tasks": [{"title": "Fix it"}]});
        assert!(Reply::tasks::<TaskRecord>(page.clone(), true).is_ok());
        assert!(Reply::tasks::<TaskRecord>(page.clone(), false).is_err());
        assert!(Reply::tasks::<TaskRow>(page, false).is_err());
        assert!(read::<TaskRow<u64>>(&json!({"id": 0})).is_ok() && read::<TaskRow>(&json!({"id": 0})).is_err());
        assert!(read::<TaskRow<u64>>(&json!({"taskId": 1})).is_err());
        assert!(Reply::tasks::<TaskRecord>(json!({"tasks": [{"title": 5}]}), true).is_err());
        assert!(read::<TaskListResponse<TaskSummary>>(&json!({"tasks": [{}]})).is_ok());
    }

    #[test]
    fn an_identity_needs_a_board_under_either_name() {
        let legacy: TaskIdentity = read(&json!({"id": "7", "project_id": 15})).unwrap();
        assert_eq!(legacy.project_id, BoardId::parse("15").unwrap());
        assert!(read::<TaskIdentity>(&json!({"id": 7})).unwrap_err().report().contains("projectId"));
    }

    #[test]
    fn targets_name_a_task_in_queries_and_bodies() {
        let board = BoardId::parse("15").unwrap();
        let key = TicketKey::parse("HTPR-7").unwrap();
        let cases = [
            (TaskTarget::Id { task_id: TaskId::parse("7").unwrap() }, "/x?task_id=7", json!({"task_id": 7})),
            (
                TaskTarget::Ticket { ticket_number: key, project_id: Some(board.clone()) },
                "/x?ticket_number=HTPR-7&project_id=15",
                json!({"ticket_number": "HTPR-7", "project_id": 15}),
            ),
            (
                TaskTarget::Index { unique_index: std::num::NonZeroU64::MIN, project_id: board },
                "/x?unique_index=1&project_id=15",
                json!({"unique_index": 1, "project_id": 15}),
            ),
        ];
        for (target, query, want) in cases {
            let mut path = Query::new("/x");
            target.add_query(&mut path);
            assert_eq!(path.as_str(), query);
            assert_eq!(body(&UpdateTaskRequest::new(target)).unwrap(), want);
        }
    }

    #[test]
    fn an_update_tells_clear_from_untouched() {
        let mut update = UpdateTaskRequest::new(TaskTarget::Id { task_id: TaskId::parse("7").unwrap() });
        update.due_date = Patch::Clear;
        update.parent_task_id = Patch::Set(TaskId::parse("9").unwrap());
        update.labels = Some(Vec::new());
        update.add_labels = vec![LabelId::parse("9"), LabelId::parse("cli-id")];
        let want =
            json!({"task_id": 7, "due_date": null, "parent_task_id": 9, "labels": [], "add_labels": [9, "cli-id"]});
        assert_eq!(body(&update).unwrap(), want);
    }
}
