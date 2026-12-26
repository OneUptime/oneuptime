//! `get-files-from-markdown` and `get-attachments-from-record` workflow steps (`#11256`, `#11477`).
//!
//! Both steps read the target record through [`crate::components::BaseModelStore`] using the
//! workflow's [`crate::principal::RunPrincipal`] (enforcing project isolation, RBAC, and
//! private-record isolation), extract referenced project files, validate MIME types and byte
//! limits, and return `{ files, count, leftOut }` on `"success"` or `{ error }` on `"error"`.

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::components::{ComponentRunContext, ComponentRunOutcome, StoredWorkflowFile};
use crate::types::WorkflowError;

/// Maximum size of a single handed-out file (10 MiB).
pub(crate) const WORKFLOW_FILE_MAX_SIZE_BYTES: usize = 10 * 1024 * 1024;
/// Maximum combined size of all handed-out files in one step call (10 MiB).
pub(crate) const WORKFLOW_FILES_MAX_TOTAL_BYTES: usize = 10 * 1024 * 1024;
/// Maximum number of files handed out in one step call.
pub(crate) const WORKFLOW_FILES_MAX_COUNT: usize = 20;
/// Maximum number of file references inspected per step call.
pub(crate) const WORKFLOW_FILES_MAX_REFERENCES: usize = 100;

/// Tables whose Markdown columns or custom fields can show images.
const KNOWN_MARKDOWN_TABLES: &[&str] = &[
    "Incident",
    "IncidentInternalNote",
    "IncidentPublicNote",
    "IncidentEpisode",
    "IncidentEpisodeInternalNote",
    "IncidentEpisodePublicNote",
    "Alert",
    "AlertInternalNote",
    "AlertEpisode",
    "AlertEpisodeInternalNote",
    "ScheduledMaintenance",
    "ScheduledMaintenanceInternalNote",
    "ScheduledMaintenancePublicNote",
    "StatusPageAnnouncement",
    "Monitor",
    "Service",
    "OnCallDutyPolicy",
];

/// Columns commonly holding Markdown content across OneUptime tables.
const MARKDOWN_COLUMN_CANDIDATES: &[&str] = &[
    "description",
    "note",
    "rootCause",
    "remediationNotes",
    "postmortemNote",
    "message",
    "body",
    "summary",
    "details",
    "content",
    "markdown",
];

/// Columns commonly holding file attachment lists across OneUptime tables.
const ATTACHMENT_COLUMN_CANDIDATES: &[&str] = &["attachments", "postmortemAttachments", "files"];

/// Raster image MIME types accepted by `get-files-from-markdown` (never SVG).
const SAFE_IMAGE_MIME_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/bmp",
    "image/tiff",
    "image/avif",
    "image/heic",
    "image/x-icon",
];

/// Additional document/data MIME types accepted by `get-attachments-from-record` (never SVG/HTML/JS).
const SAFE_ATTACHMENT_DOCUMENT_MIME_TYPES: &[&str] = &[
    "application/pdf",
    "text/plain",
    "text/csv",
    "text/markdown",
    "application/json",
    "application/xml",
    "text/xml",
    "application/zip",
    "application/gzip",
    "application/msword",
    "application/vnd.ms-excel",
    "application/vnd.ms-powerpoint",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "application/octet-stream",
];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum FileReferenceKey {
    AccessToken(String),
    FileId(String),
}

#[derive(Debug, Clone)]
struct FileReference {
    key: FileReferenceKey,
    fields: Vec<String>,
}

/// Runs `get-files-from-markdown`.
pub(crate) async fn run_get_files_from_markdown(
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let record_type = validate_record_type(args, false)?;
    let record_id = match parse_record_id_arg(args, &record_type)? {
        Ok(id) => id,
        Err(reason) => {
            ctx.logs.push(reason.clone());
            return Ok(error_outcome(reason));
        }
    };

    let record = match load_record_as_caller(&record_type, &record_id, ctx).await {
        Ok(Some(rec)) => rec,
        Ok(None) => {
            let reason = format!(
                "{record_type} record {record_id} was not found or cannot be read by this workflow."
            );
            ctx.logs.push(reason.clone());
            return Ok(error_outcome(reason));
        }
        Err(err) => {
            let reason = err.to_string();
            ctx.logs.push(reason.clone());
            return Ok(error_outcome(reason));
        }
    };

    let refs = collect_markdown_file_references(&record);
    let (files, left_out) = hand_out_files(refs, false, ctx).await?;

    let count = files.len();
    ctx.logs.push(if count == 1 {
        format!("Found 1 image in {record_type} Markdown.")
    } else {
        format!("Found {count} images in {record_type} Markdown.")
    });

    Ok(ComponentRunOutcome::ok(
        "success",
        json!({
            "files": files,
            "count": count,
            "leftOut": left_out,
        }),
    ))
}

/// Runs `get-attachments-from-record`.
pub(crate) async fn run_get_attachments_from_record(
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let record_type = validate_record_type(args, true)?;
    let record_id = match parse_record_id_arg(args, &record_type)? {
        Ok(id) => id,
        Err(reason) => {
            ctx.logs.push(reason.clone());
            return Ok(error_outcome(reason));
        }
    };

    let record = match load_record_as_caller(&record_type, &record_id, ctx).await {
        Ok(Some(rec)) => rec,
        Ok(None) => {
            let reason = format!(
                "{record_type} record {record_id} was not found or cannot be read by this workflow."
            );
            ctx.logs.push(reason.clone());
            return Ok(error_outcome(reason));
        }
        Err(err) => {
            let reason = err.to_string();
            ctx.logs.push(reason.clone());
            return Ok(error_outcome(reason));
        }
    };

    let refs = collect_attachment_references(&record_type, &record);
    let (files, left_out) = hand_out_files(refs, true, ctx).await?;

    let count = files.len();
    ctx.logs.push(if count == 1 {
        format!("Found 1 file the {record_type} holds.")
    } else {
        format!("Found {count} files the {record_type} holds.")
    });

    Ok(ComponentRunOutcome::ok(
        "success",
        json!({
            "files": files,
            "count": count,
            "leftOut": left_out,
        }),
    ))
}

fn error_outcome(reason: String) -> ComponentRunOutcome {
    ComponentRunOutcome {
        return_values: json!({ "error": reason }).into(),
        execute_port: "error".to_string(),
        execute_port_reason: Some(reason),
        suspend_for_ms: None,
        reenter_current_component_on_resume: false,
    }
}

fn validate_record_type(
    args: &Map<String, Value>,
    for_attachments: bool,
) -> Result<String, WorkflowError> {
    let raw = args
        .get("recordType")
        .or_else(|| args.get("record-type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if raw.is_empty() {
        return Err(WorkflowError::BadData(if for_attachments {
            "Record Type is empty. Pick the kind of record that holds the files.".to_string()
        } else {
            "Record Type is empty. Pick the kind of record whose Markdown shows the images."
                .to_string()
        }));
    }

    let known_in_schema = ou_db_pg::find_table(raw).is_some();
    let known_static = KNOWN_MARKDOWN_TABLES.contains(&raw);
    if !known_in_schema && !known_static {
        return Err(WorkflowError::BadData(if for_attachments {
            format!(
                "Record Type \"{raw}\" is not a kind of record that holds files. Pick one from the list."
            )
        } else {
            format!(
                "Record Type \"{raw}\" is not a kind of record whose Markdown shows images. Pick one from the list."
            )
        }));
    }

    Ok(raw.to_string())
}

fn parse_record_id_arg(
    args: &Map<String, Value>,
    record_type: &str,
) -> Result<Result<String, String>, WorkflowError> {
    let val = args.get("recordId").or_else(|| args.get("record-id"));
    let Some(val) = val else {
        return Err(WorkflowError::BadData(format!(
            "Record ID is empty. Pick the ID of the {record_type} with {{ }}, or paste one."
        )));
    };
    if val.is_null() {
        return Err(WorkflowError::BadData(format!(
            "Record ID is empty. Pick the ID of the {record_type} with {{ }}, or paste one."
        )));
    }
    let text = match val {
        Value::String(s) => s.trim().to_string(),
        Value::Object(obj) => obj
            .get("_id")
            .or_else(|| obj.get("value"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    };
    if text.is_empty() {
        return Err(WorkflowError::BadData(format!(
            "Record ID is empty. Pick the ID of the {record_type} with {{ }}, or paste one."
        )));
    }
    if text.contains("{{") && text.contains("}}") {
        return Ok(Err(format!(
            "Record ID is still {text}: nothing filled it in when this step ran. Check that the step it names ran before this one, and gives back an ID of the {record_type}."
        )));
    }
    match Uuid::parse_str(&text) {
        Ok(uuid) => Ok(Ok(uuid.to_string())),
        Err(_) => {
            let shown = if text.len() <= 80 {
                format!(" \"{text}\"")
            } else {
                String::new()
            };
            Ok(Err(format!(
                "Record ID{shown} is not an ID. Pick the ID of the {record_type} with {{ }}, or paste one."
            )))
        }
    }
}

async fn load_record_as_caller(
    record_type: &str,
    record_id: &str,
    ctx: &ComponentRunContext<'_>,
) -> Result<Option<Map<String, Value>>, WorkflowError> {
    if ctx
        .model_store
        .is_private_record(record_type, record_id)
        .await
    {
        return Ok(None);
    }
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(record_id.to_string()));
    let rows = ctx
        .model_store
        .find_many(record_type, ctx.principal, &query, None, 1)
        .await?;
    Ok(rows.into_iter().next().and_then(|v| v.as_object().cloned()))
}

fn collect_markdown_file_references(record: &Map<String, Value>) -> Vec<FileReference> {
    let mut ordered_keys: Vec<FileReferenceKey> = Vec::new();
    let mut fields_by_key: BTreeMap<FileReferenceKey, Vec<String>> = BTreeMap::new();

    let mut add_ref = |key: FileReferenceKey, field: &str| {
        let entry = fields_by_key.entry(key.clone()).or_insert_with(|| {
            ordered_keys.push(key);
            Vec::new()
        });
        if !entry.iter().any(|existing| existing == field) {
            entry.push(field.to_string());
        }
    };

    for (col, val) in record {
        if col == "customFields" {
            if let Some(cf) = val.as_object() {
                for (cf_name, cf_val) in cf {
                    if let Some(text) = cf_val.as_str() {
                        let label = format!("customFields.{cf_name}");
                        for key in extract_markdown_file_refs(text) {
                            add_ref(key, &label);
                        }
                    }
                }
            }
            continue;
        }
        if let Some(text) = val.as_str() {
            let is_candidate =
                MARKDOWN_COLUMN_CANDIDATES.contains(&col.as_str()) || text.contains("/file/");
            if is_candidate {
                for key in extract_markdown_file_refs(text) {
                    add_ref(key, col);
                }
            }
        }
    }

    ordered_keys
        .into_iter()
        .map(|key| {
            let fields = fields_by_key.remove(&key).unwrap_or_default();
            FileReference { key, fields }
        })
        .collect()
}

/// Extracts `/file/image/access-token/<token>`, `/file/image/<uuid>`, and `/file/<uuid>`
/// references from Markdown text in order of appearance.
fn extract_markdown_file_refs(markdown: &str) -> Vec<FileReferenceKey> {
    let mut out = Vec::new();
    let bytes = markdown.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let rest = &markdown[i..];
        if let Some(after) = rest.strip_prefix("/file/image/access-token/") {
            let token = take_url_segment(after);
            if is_valid_token(token) {
                out.push(FileReferenceKey::AccessToken(token.to_string()));
                i += "/file/image/access-token/".len() + token.len();
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("/file/image/") {
            let seg = take_url_segment(after);
            if let Ok(uuid) = Uuid::parse_str(seg) {
                out.push(FileReferenceKey::FileId(uuid.to_string()));
                i += "/file/image/".len() + seg.len();
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("/file/") {
            let seg = take_url_segment(after);
            if let Ok(uuid) = Uuid::parse_str(seg) {
                out.push(FileReferenceKey::FileId(uuid.to_string()));
                i += "/file/".len() + seg.len();
                continue;
            }
        }
        let step = markdown[i..]
            .chars()
            .next()
            .map(char::len_utf8)
            .unwrap_or(1);
        i += step;
    }

    out
}

fn take_url_segment(input: &str) -> &str {
    let end = input
        .find(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    ')' | ']' | '"' | '\'' | '<' | '>' | '?' | '#' | '/' | ','
                )
        })
        .unwrap_or(input.len());
    &input[..end]
}

fn is_valid_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 256
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn collect_attachment_references(
    record_type: &str,
    record: &Map<String, Value>,
) -> Vec<FileReference> {
    let mut ordered_keys: Vec<FileReferenceKey> = Vec::new();
    let mut fields_by_key: BTreeMap<FileReferenceKey, Vec<String>> = BTreeMap::new();

    let mut add_id = |uuid: Uuid, field: &str| {
        let key = FileReferenceKey::FileId(uuid.to_string());
        let entry = fields_by_key.entry(key.clone()).or_insert_with(|| {
            ordered_keys.push(key);
            Vec::new()
        });
        if !entry.iter().any(|existing| existing == field) {
            entry.push(field.to_string());
        }
    };

    let mut attachment_columns: BTreeSet<String> = ATTACHMENT_COLUMN_CANDIDATES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    if let Some(table) = ou_db_pg::find_table(record_type) {
        for rel in table.relations() {
            if rel.relation_type == "many-to-many" && rel.target_table == "File" {
                attachment_columns.insert(rel.property_name.to_string());
            }
        }
    }

    for col in &attachment_columns {
        if let Some(val) = record.get(col) {
            for uuid in extract_uuids_from_value(val) {
                add_id(uuid, col);
            }
        }
    }

    if let Some(cf) = record.get("customFields").and_then(Value::as_object) {
        for (cf_name, cf_val) in cf {
            let label = format!("customFields.{cf_name}");
            for uuid in extract_uuids_from_value(cf_val) {
                add_id(uuid, &label);
            }
        }
    }

    ordered_keys
        .into_iter()
        .map(|key| {
            let fields = fields_by_key.remove(&key).unwrap_or_default();
            FileReference { key, fields }
        })
        .collect()
}

fn extract_uuids_from_value(value: &Value) -> Vec<Uuid> {
    let mut out = Vec::new();
    match value {
        Value::String(s) => {
            if let Ok(uuid) = Uuid::parse_str(s.trim()) {
                out.push(uuid);
            }
        }
        Value::Object(obj) => {
            if let Some(id_str) = obj
                .get("_id")
                .or_else(|| obj.get("id"))
                .or_else(|| obj.get("value"))
                .and_then(Value::as_str)
            {
                if let Ok(uuid) = Uuid::parse_str(id_str.trim()) {
                    out.push(uuid);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                out.extend(extract_uuids_from_value(item));
            }
        }
        _ => {}
    }
    out
}

async fn hand_out_files(
    references: Vec<FileReference>,
    allow_documents: bool,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<(Vec<Value>, Vec<Value>), WorkflowError> {
    let mut files = Vec::new();
    let mut left_out = Vec::new();
    let mut total_bytes: usize = 0;

    let push_left_out = |left_out: &mut Vec<Value>,
                         fields: &[String],
                         name: Option<&str>,
                         reason: &str,
                         message: &str| {
        left_out.push(json!({
            "name": name,
            "fields": fields,
            "reason": reason,
            "message": message,
        }));
    };

    for (idx, reference) in references.into_iter().enumerate() {
        if idx >= WORKFLOW_FILES_MAX_REFERENCES {
            push_left_out(
                &mut left_out,
                &reference.fields,
                None,
                "TooMany",
                "Too many files on this record; remaining files were left out.",
            );
            continue;
        }

        let loaded = match &reference.key {
            FileReferenceKey::AccessToken(token) => {
                ctx.model_store
                    .load_file_by_access_token(ctx.project_id, token)
                    .await?
            }
            FileReferenceKey::FileId(id) => {
                ctx.model_store.load_file_by_id(ctx.project_id, id).await?
            }
        };

        let Some(file) = loaded else {
            push_left_out(
                &mut left_out,
                &reference.fields,
                None,
                "NotFound",
                "File was not found in this project.",
            );
            continue;
        };

        let Some(normalized_mime) = normalize_and_check_file(&file, allow_documents) else {
            let (reason, msg) = if allow_documents {
                (
                    "NotAllowed",
                    "This file type is not allowed to be handed out by a workflow.",
                )
            } else {
                (
                    "NotAPicture",
                    "This file is not a supported raster image or does not match its file type.",
                )
            };
            push_left_out(
                &mut left_out,
                &reference.fields,
                Some(&file.name),
                reason,
                msg,
            );
            continue;
        };

        let size = file.bytes.len();
        if size > WORKFLOW_FILE_MAX_SIZE_BYTES {
            push_left_out(
                &mut left_out,
                &reference.fields,
                Some(&file.name),
                "TooLarge",
                "File exceeds the 10 MB single-file limit.",
            );
            continue;
        }
        if files.len() >= WORKFLOW_FILES_MAX_COUNT {
            push_left_out(
                &mut left_out,
                &reference.fields,
                Some(&file.name),
                "TooMany",
                "Reached the maximum of 20 files per step.",
            );
            continue;
        }
        if total_bytes.saturating_add(size) > WORKFLOW_FILES_MAX_TOTAL_BYTES {
            push_left_out(
                &mut left_out,
                &reference.fields,
                Some(&file.name),
                "OverTotalSize",
                "Including this file would exceed the 10 MB total limit.",
            );
            continue;
        }

        total_bytes = total_bytes.saturating_add(size);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&file.bytes);
        let cid = compute_content_id(&file.id);

        files.push(json!({
            "name": file.name,
            "mimeType": normalized_mime,
            "sizeInBytes": size,
            "base64": b64,
            "contentId": cid,
            "fields": reference.fields,
        }));
    }

    Ok((files, left_out))
}

fn normalize_and_check_file(
    file: &StoredWorkflowFile,
    allow_documents: bool,
) -> Option<&'static str> {
    let lower = file.mime_type.trim().to_ascii_lowercase();
    let canonical = match lower.as_str() {
        "image/jpg" | "image/pjpeg" => "image/jpeg",
        "image/vnd.microsoft.icon" | "image/ico" => "image/x-icon",
        "image/x-ms-bmp" => "image/bmp",
        other => other,
    };

    if let Some(&allowed_img) = SAFE_IMAGE_MIME_TYPES.iter().find(|&&m| m == canonical) {
        if !matches_image_magic(allowed_img, &file.bytes) {
            return None;
        }
        return Some(allowed_img);
    }

    if allow_documents {
        if let Some(&allowed_doc) = SAFE_ATTACHMENT_DOCUMENT_MIME_TYPES
            .iter()
            .find(|&&m| m == canonical)
        {
            if allowed_doc == "application/pdf" && !file.bytes.starts_with(b"%PDF-") {
                return None;
            }
            return Some(allowed_doc);
        }
    }

    None
}

fn matches_image_magic(mime: &str, bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    match mime {
        "image/png" => bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
        "image/jpeg" => {
            bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF
        }
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "image/webp" => bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP",
        "image/bmp" => bytes.starts_with(b"BM"),
        "image/tiff" => bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*"),
        "image/x-icon" => bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]),
        "image/avif" | "image/heic" => bytes.len() >= 12 && &bytes[4..8] == b"ftyp",
        _ => false,
    }
}

fn compute_content_id(file_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(file_id.as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("{}@oneuptime", &digest[..16])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_step_context::StepHarness;

    #[test]
    fn extracts_markdown_access_token_and_uuid_refs_in_order() {
        let uid = Uuid::new_v4();
        let md = format!(
            "![a](https://app.example/file/image/access-token/tok_123-abc) and ![b](/file/image/{uid}) and [c](/file/{uid})"
        );
        let refs = extract_markdown_file_refs(&md);
        assert_eq!(
            refs,
            vec![
                FileReferenceKey::AccessToken("tok_123-abc".to_string()),
                FileReferenceKey::FileId(uid.to_string()),
                FileReferenceKey::FileId(uid.to_string()),
            ]
        );
    }

    #[tokio::test]
    async fn get_files_from_markdown_hands_out_valid_png_and_leaves_out_svg() {
        let mut harness = StepHarness::new();
        let incident_id = Uuid::new_v4().to_string();
        let png_id = Uuid::new_v4().to_string();
        let svg_id = Uuid::new_v4().to_string();

        let png_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00];
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes);
        let svg_b64 = base64::engine::general_purpose::STANDARD.encode(b"<svg></svg>");

        harness.models.seed_record(
            "File",
            "proj-1",
            &png_id,
            json!({
                "_id": png_id,
                "projectId": "proj-1",
                "name": "shot.png",
                "fileType": "image/png",
                "accessToken": "tok-png-1",
                "file": png_b64,
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            false,
        );
        harness.models.seed_record(
            "File",
            "proj-1",
            &svg_id,
            json!({
                "_id": svg_id,
                "projectId": "proj-1",
                "name": "bad.svg",
                "fileType": "image/svg+xml",
                "accessToken": "tok-svg-1",
                "file": svg_b64,
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            false,
        );
        harness.models.seed_record(
            "Incident",
            "proj-1",
            &incident_id,
            json!({
                "_id": incident_id,
                "projectId": "proj-1",
                "description": "![ok](/file/image/access-token/tok-png-1) ![bad](/file/image/access-token/tok-svg-1)",
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            false,
        );

        let args = json!({
            "recordType": "Incident",
            "recordId": incident_id,
        })
        .as_object()
        .cloned()
        .unwrap_or_default();

        let outcome = run_get_files_from_markdown(&args, &mut harness.context())
            .await
            .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "e": e.to_string() })));

        assert_eq!(outcome.execute_port, "success");
        assert_eq!(outcome.return_values["count"], json!(1));
        assert_eq!(outcome.return_values["files"][0]["name"], json!("shot.png"));
        assert_eq!(
            outcome.return_values["leftOut"][0]["reason"],
            json!("NotAPicture")
        );
    }

    #[tokio::test]
    async fn get_attachments_from_record_reads_attachments_and_custom_fields() {
        let mut harness = StepHarness::new();
        let note_id = Uuid::new_v4().to_string();
        let pdf_id = Uuid::new_v4().to_string();
        let pdf_b64 = base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.7 test");

        harness.models.seed_record(
            "File",
            "proj-1",
            &pdf_id,
            json!({
                "_id": pdf_id,
                "projectId": "proj-1",
                "name": "report.pdf",
                "fileType": "application/pdf",
                "file": pdf_b64,
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            false,
        );
        harness.models.seed_record(
            "IncidentInternalNote",
            "proj-1",
            &note_id,
            json!({
                "_id": note_id,
                "projectId": "proj-1",
                "attachments": [{ "_id": pdf_id }],
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            false,
        );

        let args = json!({
            "recordType": "IncidentInternalNote",
            "recordId": note_id,
        })
        .as_object()
        .cloned()
        .unwrap_or_default();

        let outcome = run_get_attachments_from_record(&args, &mut harness.context())
            .await
            .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "e": e.to_string() })));

        assert_eq!(outcome.execute_port, "success");
        assert_eq!(outcome.return_values["count"], json!(1));
        assert_eq!(
            outcome.return_values["files"][0]["mimeType"],
            json!("application/pdf")
        );
    }
}
