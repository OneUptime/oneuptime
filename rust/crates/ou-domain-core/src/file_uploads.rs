//! An upload, as Node's `FileService.onBeforeCreate` takes it before it is
//! stored:
//!
//! - its type is one OneUptime takes;
//! - it is addressed by an access token the server makes;
//! - it goes into the project it was sent from, and only from someone who
//!   can act there;
//! - it is private;
//! - it is credited to whoever sent it;
//! - it is scanned for malware when the installation scans files
//!   (`ou_security::malware_scan`).
//!
//! OneUptime's own code (root) may bring its own token and say whether a
//! file is public. Its files are not scanned: nobody sent them, and a
//! public form's files are scanned with their submission.
//!
//! While files are scanned, a file is scanned as Node's `JSONFunctions`
//! sends it: a `Buffer`. One sent any other way is refused as one the
//! scanner cannot be asked about, so no file is stored unchecked.

use ou_db_pg::{CreateBy, DbError, InteractionProps, OnCreate, PgRow};
use ou_security::malware_scan::{
    MalwareScanRefusal, MalwareScanner, ScanLogAttributes, ScannedFile,
    MALWARE_SCAN_UNAVAILABLE_MESSAGE,
};
use rand::RngCore;
use serde_json::Value;

/// A file of a type OneUptime does not take, refused in Node's words.
pub const FILE_TYPE_NOT_SUPPORTED_MESSAGE: &str =
    "This file type is not supported. Please upload a supported file type.";

/// An upload into a project the uploader cannot act in, refused in Node's
/// words (`UPLOAD_OUTSIDE_PROJECT_MESSAGE`).
pub const UPLOAD_OUTSIDE_PROJECT_MESSAGE: &str =
    "You can upload files only to a project you are a member of.";

/// What the log says an upload's file came with.
const UPLOAD_CONTEXT: &str = "an upload";

/// What the log says of an upload refused because its file was not sent as
/// bytes, in the words of the scanner's own refusals.
const NOT_BYTES_LOG_LINE: &str = "MalwareScanner: a file of an upload could not be scanned, so it was refused: its contents were not sent as a file's bytes.";

/// The types a file may be: every value of Node's `MimeType` enum
/// (`ALLOWED_MIME_TYPES`).
const ALLOWED_MIME_TYPES: &[&str] = &[
    "audio/aac",
    "image/png",
    "image/jpeg",
    "image/svg+xml",
    "image/gif",
    "image/webp",
    "image/x-icon",
    "image/bmp",
    "image/tiff",
    "image/avif",
    "image/heic",
    "application/pdf",
    "application/msword",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "text/plain",
    "text/markdown",
    "text/csv",
    "application/rtf",
    "application/vnd.oasis.opendocument.text",
    "application/json",
    "application/zip",
    "application/vnd.ms-excel",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "application/vnd.oasis.opendocument.spreadsheet",
    "application/vnd.ms-powerpoint",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "application/vnd.oasis.opendocument.presentation",
    "video/mp4",
    "video/webm",
    "video/quicktime",
    "video/ogg",
    "application/vnd.tcpdump.pcap",
];

/// `FileService.onBeforeCreate`, in Node's order:
///
/// 1. The type, trimmed and in lower case, must be one OneUptime takes.
/// 2. The access token is the server's own, unless root brings one.
/// 3. The project is the request's, never the record's, and the uploader
///    must be able to act in it.
/// 4. The file is private unless root says otherwise.
/// 5. The uploader is the user making the request, or nobody.
/// 6. The bytes are scanned for anyone but root, while files are scanned.
pub(crate) async fn on_before_create(
    scanner: &MalwareScanner,
    mut create_by: CreateBy,
) -> Result<OnCreate, DbError> {
    let file_type = allowed_file_type(create_by.data.get("fileType"))?;
    create_by
        .data
        .insert("fileType".to_string(), Value::String(file_type));

    let props = &create_by.props;
    if !props.is_root || !is_truthy(create_by.data.get("imageAccessToken")) {
        create_by.data.insert(
            "imageAccessToken".to_string(),
            Value::String(image_access_token()),
        );
    }

    let project_id = props.normalized_tenant_id();
    if let Some(project_id) = &project_id {
        assert_may_upload_to_project(props, project_id)?;
    }
    create_by.data.insert(
        "projectId".to_string(),
        project_id.clone().map_or(Value::Null, Value::String),
    );

    if !props.is_root {
        create_by
            .data
            .insert("isPublic".to_string(), Value::Bool(false));
    }
    create_by.data.insert(
        "createdByUserId".to_string(),
        props.user_id.clone().map_or(Value::Null, Value::String),
    );

    if !props.is_root && scanner.is_enabled() && is_truthy(create_by.data.get("file")) {
        let attributes = ScanLogAttributes {
            project_id: project_id.as_deref(),
            user_id: props.user_id.as_deref(),
        };
        scan(scanner, &create_by.data, &attributes).await?;
    }
    Ok(OnCreate::new(create_by))
}

/// The type the upload says it is, trimmed and in lower case, when it is
/// one OneUptime takes. A type that is not text is none.
fn allowed_file_type(file_type: Option<&Value>) -> Result<String, DbError> {
    let file_type = match file_type {
        Some(Value::String(text)) => js_trim(text).to_lowercase(),
        _ => String::new(),
    };
    if ALLOWED_MIME_TYPES.contains(&file_type.as_str()) {
        return Ok(file_type);
    }
    Err(DbError::BadData(
        FILE_TYPE_NOT_SUPPORTED_MESSAGE.to_string(),
    ))
}

/// Refuses an upload into a project the uploader cannot act in
/// (`assertMayUploadToProject`). The request was resolved for the project it
/// names, so it carries the uploader's access there exactly when they have
/// it: a membership they have accepted, or an API key of the project. Server
/// admins act in every project, and OneUptime's own code says what it means.
fn assert_may_upload_to_project(props: &InteractionProps, project_id: &str) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin || props.tenant_access(project_id).is_some() {
        return Ok(());
    }
    Err(DbError::NotAuthorized(
        UPLOAD_OUTSIDE_PROJECT_MESSAGE.to_string(),
    ))
}

/// Scans the upload's file, refusing it when the scanner flags it (400,
/// naming it) or cannot be asked about it (503).
async fn scan(
    scanner: &MalwareScanner,
    data: &PgRow,
    attributes: &ScanLogAttributes<'_>,
) -> Result<(), DbError> {
    let Some(bytes) = data.get("file").and_then(buffer_bytes) else {
        let ScanLogAttributes {
            project_id,
            user_id,
        } = *attributes;
        tracing::error!(project_id, user_id, "{NOT_BYTES_LOG_LINE}");
        return Err(scanner_unavailable());
    };
    let name = data.get("name").and_then(Value::as_str).unwrap_or_default();
    let file = ScannedFile {
        name,
        bytes: &bytes,
    };
    scanner
        .assert_clean(&[file], UPLOAD_CONTEXT, attributes)
        .await
        .map_err(|refusal| match refusal {
            MalwareScanRefusal::Found(message) => DbError::BadData(message),
            MalwareScanRefusal::Unavailable => scanner_unavailable(),
        })
}

/// The refusal of a file the scanner could not be asked about.
fn scanner_unavailable() -> DbError {
    DbError::ServiceUnavailable(MALWARE_SCAN_UNAVAILABLE_MESSAGE.to_string())
}

/// What a file holds, sent as Node's `JSONFunctions` sends a `Buffer`:
/// `{"_type": "Buffer", "value": {"type": "Buffer", "data": [<byte>, ...]}}`.
/// `None` for anything else.
fn buffer_bytes(file: &Value) -> Option<Vec<u8>> {
    if file.get("_type")?.as_str()? != "Buffer" {
        return None;
    }
    let value = file.get("value")?;
    if value.get("type")?.as_str()? != "Buffer" {
        return None;
    }
    value
        .get("data")?
        .as_array()?
        .iter()
        .map(|byte| u8::try_from(byte.as_u64()?).ok())
        .collect()
}

/// An unguessable token for an inline image (Node's
/// `generateImageAccessToken`): 32 random bytes, in hex.
fn image_access_token() -> String {
    let mut bytes = [0_u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Whether JavaScript counts `value` as true: present, and not `null`,
/// `false`, `0` or `""`.
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// `String.prototype.trim`: JavaScript's spaces and line breaks and the
/// byte-order mark, but not U+0085, which Rust's `char::is_whitespace`
/// counts.
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}
