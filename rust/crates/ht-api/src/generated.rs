//! Generated from `spec/openapi.json` by `scripts/gen_openapi_models.py`. Do not edit.

use ht_core::Query;
use ht_core::ids::{BoardId, CommentId, TaskId, TicketKey};
use serde::{Deserialize, Serialize};

use crate::tasks::{LabelId, Patch};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContentType {
    #[serde(rename = "html")]
    Html,
    #[serde(rename = "markdown")]
    Markdown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateCommentRequestAttachment {
    pub filename: String,
    pub content_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTaskRequest {
    pub project_id: BoardId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_type: Option<ContentType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inline_images: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimate: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<LabelId>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_task_id: Option<TaskId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee: Option<Vec<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compose: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_instructions: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateTaskRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ticket_number: Option<TicketKey>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unique_index: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<BoardId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_type: Option<ContentType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inline_images: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimate: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(rename = "sectionId", skip_serializing_if = "Option::is_none")]
    pub section_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<LabelId>>,
    #[serde(default = "Patch::keep", skip_serializing_if = "Patch::is_keep")]
    pub due_date: Patch<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee: Option<Vec<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remove_agents: Option<Vec<String>>,
    #[serde(default = "Patch::keep", skip_serializing_if = "Patch::is_keep")]
    pub parent_task_id: Patch<TaskId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub add_labels: Option<Vec<LabelId>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remove_labels: Option<Vec<LabelId>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateCommentRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ticket_number: Option<TicketKey>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unique_index: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<BoardId>,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_type: Option<ContentType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inline_images: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mentions: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<CreateCommentRequestAttachment>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_attachments: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to_comment_id: Option<CommentId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to_invocation_id: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListTasksQuery {
    pub project_id: Option<BoardId>,
    pub created_by: Option<String>,
    pub sort_by: Option<String>,
    pub sort_order: Option<String>,
    pub status: Option<String>,
    pub assigned_to: Vec<String>,
    pub section: Option<String>,
    pub priority: Vec<String>,
    pub labels: Vec<String>,
    pub has_due_date: Option<bool>,
    pub limit: Option<u64>,
    pub offset: Option<String>,
    pub cursor: Option<String>,
    pub fields: Vec<String>,
    pub query: Option<String>,
    pub section_id: Option<u64>,
    pub sort: Option<String>,
    pub task_id: Option<TaskId>,
    pub ticket_number: Option<TicketKey>,
    pub unique_index: Option<u64>,
}

impl ListTasksQuery {
    /// The route with every parameter that is set.
    #[must_use]
    pub fn path(&self) -> Query {
        let mut path = Query::new("/mcp/tasks");
        if let Some(value) = &self.project_id {
            path.add("project_id", &value.to_string());
        }
        path.add_opt("created_by", self.created_by.as_deref());
        path.add_opt("sort_by", self.sort_by.as_deref());
        path.add_opt("sort_order", self.sort_order.as_deref());
        path.add_opt("status", self.status.as_deref());
        for value in &self.assigned_to {
            path.add("assigned_to", value);
        }
        path.add_opt("section", self.section.as_deref());
        for value in &self.priority {
            path.add("priority", value);
        }
        for value in &self.labels {
            path.add("labels", value);
        }
        if let Some(value) = &self.has_due_date {
            path.add("has_due_date", &value.to_string());
        }
        if let Some(value) = &self.limit {
            path.add("limit", &value.to_string());
        }
        path.add_opt("offset", self.offset.as_deref());
        path.add_opt("cursor", self.cursor.as_deref());
        for value in &self.fields {
            path.add("fields", value);
        }
        path.add_opt("query", self.query.as_deref());
        if let Some(value) = &self.section_id {
            path.add("section_id", &value.to_string());
        }
        path.add_opt("sort", self.sort.as_deref());
        if let Some(value) = &self.task_id {
            path.add("task_id", &value.to_string());
        }
        if let Some(value) = &self.ticket_number {
            path.add("ticket_number", &value.to_string());
        }
        if let Some(value) = &self.unique_index {
            path.add("unique_index", &value.to_string());
        }
        path
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListProjectsQuery {
    pub status: Option<String>,
    pub limit: Option<u64>,
    pub offset: Option<String>,
    pub cursor: Option<String>,
    pub fields: Vec<String>,
    pub query: Option<String>,
    pub search: Option<String>,
    pub sort: Option<String>,
    pub sort_by: Option<String>,
    pub sort_order: Option<String>,
}

impl ListProjectsQuery {
    /// The route with every parameter that is set.
    #[must_use]
    pub fn path(&self) -> Query {
        let mut path = Query::new("/mcp/projects");
        path.add_opt("status", self.status.as_deref());
        if let Some(value) = &self.limit {
            path.add("limit", &value.to_string());
        }
        path.add_opt("offset", self.offset.as_deref());
        path.add_opt("cursor", self.cursor.as_deref());
        for value in &self.fields {
            path.add("fields", value);
        }
        path.add_opt("query", self.query.as_deref());
        path.add_opt("search", self.search.as_deref());
        path.add_opt("sort", self.sort.as_deref());
        path.add_opt("sort_by", self.sort_by.as_deref());
        path.add_opt("sort_order", self.sort_order.as_deref());
        path
    }
}
