use std::path::Path;

use ht_api::generated::CreateCommentRequestAttachment;
use ht_api::tasks::TaskTarget;
use ht_core::http::serde::Serialize;
use ht_core::ids::CommentId;
use ht_core::{Api, CliError};
use serde_json::{Value, json};

use super::idempotency;
use super::resolve::TaskRef;
use super::usage;

const MAX_FILE_SIZE: usize = 3 * 1024 * 1024;
const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

#[derive(Serialize)]
#[serde(crate = "ht_core::http::serde")]
struct AttachRequest<'a> {
    #[serde(flatten)]
    task: TaskTarget,
    #[serde(skip_serializing_if = "Option::is_none")]
    comment_id: Option<&'a CommentId>,
    files: [CreateCommentRequestAttachment; 1],
}

pub fn validate_inputs(inputs: &[String]) -> Result<(), CliError> {
    for input in inputs.iter().filter(|input| !is_url(input)) {
        read(input)?;
    }
    Ok(())
}

pub fn upload(
    api: &dyn Api,
    reference: &TaskRef,
    project: Option<&str>,
    comment_id: Option<&CommentId>,
    inputs: &[String],
) -> Result<Value, CliError> {
    let mut linked = Vec::with_capacity(inputs.len());
    for input in inputs {
        let attachment = upload_one(api, reference, project, comment_id, input).inspect_err(|err| {
            eprintln!(
                "Attachment '{input}' failed: {}. The comment/task and any earlier attachments may already exist.",
                err.kind()
            );
        })?;
        linked.push(attachment);
    }
    Ok(json!({"success": true, "attachment_status": "complete", "attachments": linked}))
}

fn upload_one(
    api: &dyn Api,
    reference: &TaskRef,
    project: Option<&str>,
    comment_id: Option<&CommentId>,
    input: &str,
) -> Result<Value, CliError> {
    let file = file_part(input)?;
    let request = AttachRequest { task: reference.target(project)?, comment_id, files: [file] };
    let mut reply = idempotency::create(api, "/mcp/tasks/attachments", &ht_api::body(&request)?)?;
    let invalid = || CliError::Server("the server reply has no linked attachment".into());
    if reply["success"] != true {
        return Err(invalid());
    }
    let Some([attachment]) = reply["attachments"].as_array_mut().map(Vec::as_mut_slice) else { return Err(invalid()) };
    if attachment["id"].as_i64().is_none_or(|id| id <= 0) {
        return Err(invalid());
    }
    Ok(attachment.take())
}

fn file_part(input: &str) -> Result<CreateCommentRequestAttachment, CliError> {
    if is_url(input) {
        return Ok(CreateCommentRequestAttachment {
            filename: url_filename(input),
            content_type: mime_type(input).to_owned(),
            data: None,
            url: Some(input.to_owned()),
        });
    }
    let data = read(input)?;
    let filename = Path::new(input).file_name().map_or_else(|| input.into(), |name| name.to_string_lossy());
    Ok(CreateCommentRequestAttachment {
        filename: filename.into_owned(),
        content_type: sniff_mime(&data).unwrap_or_else(|| mime_type(input)).to_owned(),
        data: Some(base64(&data)),
        url: None,
    })
}

fn read(input: &str) -> Result<Vec<u8>, CliError> {
    let data = std::fs::read(input).map_err(|err| usage(format!("cannot attach '{input}': {err}")))?;
    if data.len() > MAX_FILE_SIZE {
        return Err(usage(format!(
            "cannot attach '{input}': local attachments must be at most 3 MiB; use --attach with an https URL for larger files"
        )));
    }
    Ok(data)
}

fn is_url(value: &str) -> bool {
    value.starts_with("http://") || value.starts_with("https://")
}

fn url_filename(value: &str) -> String {
    let without_query = value.split('?').next().unwrap_or(value);
    let name = Path::new(without_query).file_name().map(|name| name.to_string_lossy().into_owned());
    name.filter(|name| !name.is_empty()).unwrap_or_else(|| "attachment".into())
}

fn mime_type(path: &str) -> &'static str {
    let extension = Path::new(path).extension().and_then(|extension| extension.to_str()).unwrap_or_default();
    let types: [(&[&str], &str); 10] = [
        (&["png"], "image/png"),
        (&["jpg", "jpeg"], "image/jpeg"),
        (&["webp"], "image/webp"),
        (&["gif"], "image/gif"),
        (&["pdf"], "application/pdf"),
        (&["md", "markdown"], "text/markdown"),
        (&["txt"], "text/plain"),
        (&["json"], "application/json"),
        (&["csv"], "text/csv"),
        (&["html", "htm"], "text/html"),
    ];
    types
        .iter()
        .find(|(names, _)| names.iter().any(|name| name.eq_ignore_ascii_case(extension)))
        .map_or("application/octet-stream", |&(_, mime)| mime)
}

fn sniff_mime(data: &[u8]) -> Option<&'static str> {
    let signatures: [(&[u8], &str); 5] = [
        (b"\x89PNG", "image/png"),
        (b"\xff\xd8\xff", "image/jpeg"),
        (b"GIF87a", "image/gif"),
        (b"GIF89a", "image/gif"),
        (b"%PDF", "application/pdf"),
    ];
    signatures.iter().find(|(magic, _)| data.starts_with(magic)).map(|&(_, mime)| mime)
}

fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let bytes = [chunk[0], chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        let packed = (u32::from(bytes[0]) << 16) | (u32::from(bytes[1]) << 8) | u32::from(bytes[2]);
        for (index, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            let sextet = usize::try_from((packed >> shift) & 0x3f).unwrap_or_default();
            out.push(if index <= chunk.len() { char::from(BASE64[sextet]) } else { '=' });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use ht_core::ids::CommentId;
    use serde_json::json;

    use super::{AttachRequest, base64, file_part, mime_type, sniff_mime, upload, url_filename};
    use crate::commands::fake::FakeApi;
    use crate::commands::resolve::TaskRef;

    #[test]
    fn mime_types_come_from_extensions_and_signatures() {
        assert_eq!(mime_type("IMAGE.PNG"), "image/png");
        assert_eq!(mime_type("photo.jpeg"), "image/jpeg");
        assert_eq!(mime_type("notes.md"), "text/markdown");
        assert_eq!(mime_type("archive.bin"), "application/octet-stream");
        assert_eq!(sniff_mime(b"\x89PNG\r\n"), Some("image/png"));
        assert_eq!(sniff_mime(b"GIF89a..."), Some("image/gif"));
        assert_eq!(sniff_mime(b"plain text"), None);
        assert_eq!(url_filename("https://example.test/a/c.webm?x=1"), "c.webm");
    }

    #[test]
    fn base64_matches_the_standard_alphabet() {
        let cases = [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")];
        for (plain, encoded) in cases {
            assert_eq!(base64(plain.as_bytes()), encoded, "{plain}");
        }
        assert_eq!(base64(&[0xff, 0xfe]), "//4=");
    }

    #[test]
    fn a_local_file_is_sent_as_data_without_a_url_or_an_empty_comment_id() {
        let path = std::env::temp_dir().join(format!("ht-attach-{}.txt", std::process::id()));
        std::fs::write(&path, "foo").unwrap();
        let file = file_part(path.to_str().unwrap());
        std::fs::remove_file(&path).unwrap();
        let task = TaskRef::parse("HTPR-6834").unwrap().target(Some("15")).unwrap();
        let body = ht_api::body(&AttachRequest { task, comment_id: None, files: [file.unwrap()] }).unwrap();
        let name = path.file_name().unwrap().to_str();
        let file = json!({"filename": name, "content_type": "text/plain", "data": "Zm9v"});
        assert_eq!(body, json!({"ticket_number": "HTPR-6834", "project_id": 15, "files": [file]}));
    }

    #[test]
    fn every_input_uploads_separately_with_the_comment_id() {
        let replies = [
            (200, r#"{"success":true,"attachments":[{"id":1}]}"#),
            (200, r#"{"success":true,"attachments":[{"id":2}]}"#),
        ];
        let api = FakeApi::new(&replies);
        let inputs = ["https://example.test/a.png".to_owned(), "https://example.test/c.webm".to_owned()];
        let ticket = TaskRef::parse("HTPR-6834").unwrap();
        let comment = CommentId::parse("7").unwrap();
        let uploaded = upload(&api, &ticket, None, Some(&comment), &inputs).unwrap();
        assert_eq!(
            uploaded,
            json!({"success": true, "attachment_status": "complete", "attachments": [{"id": 1}, {"id": 2}]})
        );
        let file = json!({"filename": "c.webm", "content_type": "application/octet-stream", "url": inputs[1]});
        let body = json!({"ticket_number": "HTPR-6834", "comment_id": 7, "files": [file]});
        assert_eq!(api.calls()[1].2, Some(body));
        let empty = FakeApi::new(&[(200, r#"{"success":true,"attachments":[]}"#)]);
        assert_eq!(upload(&empty, &ticket, None, Some(&comment), &inputs[..1]).unwrap_err().exit_code(), 7);
    }
}
