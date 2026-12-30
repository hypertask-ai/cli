use ht_core::ids::CommentId;
use ht_core::{CliError, Query};
use serde::{Deserialize, Serialize};

use crate::generated::{ContentType, CreateCommentRequest};
use crate::tasks::{TargetFields, TaskTarget};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListCommentsRequest {
    pub target: TaskTarget,
    pub include_activity: bool,
}

impl ListCommentsRequest {
    /// The route, with the shared list flags that `page` adds between the ticket and `include_activity`.
    pub fn path(&self, page: impl FnOnce(&mut Query) -> Result<(), CliError>) -> Result<Query, CliError> {
        let mut path = Query::new("/mcp/comments");
        self.target.add_query(&mut path);
        page(&mut path)?;
        if self.include_activity {
            path.add("include_activity", "true");
        }
        Ok(path)
    }
}

/// A new comment. It is sent as the generated body, which also keeps the key out of the JSON.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(into = "CreateCommentRequest")]
pub struct AddCommentRequest {
    pub target: TaskTarget,
    pub text: String,
    pub kind: Option<String>,
    pub content_type: Option<ContentType>,
    pub has_attachments: bool,
    pub idempotency_key: String,
}

impl From<AddCommentRequest> for CreateCommentRequest {
    fn from(request: AddCommentRequest) -> Self {
        let target = TargetFields::from(request.target);
        Self {
            task_id: target.task_id,
            ticket_number: target.ticket_number,
            unique_index: target.unique_index,
            project_id: target.project_id,
            text: request.text,
            content_type: request.content_type,
            inline_images: None,
            mentions: None,
            attachments: None,
            kind: request.kind,
            has_attachments: request.has_attachments.then_some(true),
            reply_to_comment_id: None,
            reply_to_invocation_id: None,
            dry_run: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UpdateCommentRequest {
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentRecord {
    pub id: CommentId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentListResponse<R = CommentRecord> {
    pub comments: Vec<R>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_more: Option<bool>,
}

impl<R> CommentListResponse<R> {
    /// Whether the board holds comments after this page.
    #[must_use]
    pub fn more_follow(&self) -> bool {
        let returned = i64::try_from(self.comments.len()).unwrap_or(i64::MAX);
        let (total, start) = (self.total.unwrap_or(returned), self.offset.unwrap_or(0));
        start >= 0 && total > start && returned < total - start
    }
}

/// The reply to a new comment. A note the server routed to the agent log has no comment.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddCommentResponse {
    pub routed_to: Option<String>,
    pub comment: Option<CommentRecord>,
}

#[cfg(test)]
mod tests {
    use ht_core::ids::{CommentId, TicketKey};
    use serde_json::json;

    use super::{AddCommentRequest, CommentListResponse, CommentRecord};
    use crate::reply::{body, read};
    use crate::tasks::{ContentType, TaskTarget};

    #[test]
    fn comment_records_round_trip() {
        let wire = json!({"id": 7, "text": "<p>Hi</p>", "createdAt": "2026-12-26T00:00:00Z"});
        let record: CommentRecord = read(&wire).unwrap();
        assert_eq!(record.id, CommentId::parse("7").unwrap());
        assert_eq!(body(&record).unwrap(), wire);
        let page = json!({"comments": [wire], "total": 3, "offset": 0});
        let list: CommentListResponse = read(&page).unwrap();
        assert!(list.more_follow());
        assert_eq!(body(&list).unwrap(), page);
    }

    #[test]
    fn renamed_or_mistyped_comment_fields_are_refused() {
        for bad in [
            json!({"text": "no id"}),
            json!({"commentId": 7}),
            json!({"id": null}),
            json!({"id": true}),
            json!({"id": 7, "text": 5}),
        ] {
            assert_eq!(read::<CommentRecord>(&bad).unwrap_err().exit_code(), 7, "{bad}");
            let page = json!({"comments": [bad]});
            assert_eq!(read::<CommentListResponse>(&page).unwrap_err().exit_code(), 7, "{page}");
        }
        for bad in [json!({}), json!({"items": []}), json!({"comments": null}), json!({"comments": [], "total": "3"})] {
            assert_eq!(read::<CommentListResponse>(&bad).unwrap_err().exit_code(), 7, "{bad}");
        }
    }

    #[test]
    fn a_new_comment_sends_only_what_was_set() {
        let target = TaskTarget::Ticket { ticket_number: TicketKey::parse("HTPR-1").unwrap(), project_id: None };
        let mut request = AddCommentRequest {
            target,
            text: "x".into(),
            kind: None,
            content_type: None,
            has_attachments: false,
            idempotency_key: "key-1".into(),
        };
        assert_eq!(body(&request).unwrap(), json!({"ticket_number": "HTPR-1", "text": "x"}));
        request.content_type = Some(ContentType::Markdown);
        request.has_attachments = true;
        let want = json!({"ticket_number": "HTPR-1", "text": "x", "content_type": "markdown", "has_attachments": true});
        assert_eq!(body(&request).unwrap(), want);
    }
}
