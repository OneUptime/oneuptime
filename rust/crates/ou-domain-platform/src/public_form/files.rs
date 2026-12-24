//! The files a stranger sends through a public form, with a submission or with a message to a
//! request: how each is checked (`FormPublic.validateOneFile`, `Types/Form/FormFileAnswer.ts`)
//! and how they are stored (`FormService.storeFormFiles`).
//!
//! A file comes with the request, as `{ "name", "fileType", "data": <base64> }`, and is always a
//! new one. Nothing else an entry says is read, a `fileId` above all: whoever fills a form in may
//! have no account, so they name no file that is stored already. What is attached to a record,
//! and what is taken away again when a request does not go through, are the rows this request
//! stored and no others.

use super::file_content::is_file_content_of_type;
use super::submission::slug_of;
use super::*;
use crate::pg_store::{id_of, SYSTEM_ACTOR};
use crate::state::{FormRecord, PlatformDomainState};
use crate::PlatformError;
use base64::alphabet;
use base64::engine::{GeneralPurpose, GeneralPurposeConfig};
use base64::Engine;
use ou_security::malware_scan::{
    MalwareScanRefusal, ScanLogAttributes, ScannedFile, MALWARE_SCAN_UNAVAILABLE_MESSAGE,
};
use ou_security::RateLimitDecision;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// What a file's name is stored in (`File.name`).
const FILE_NAME_MAX_LENGTH: usize = 100;

/// The longest ending a name keeps when it is cut, its dot included.
const KEPT_EXTENSION_MAX_LENGTH: usize = 10;

/// The answer to a request that passed every check and could not be carried out
/// (`FORM_SUBMIT_FAILED_MESSAGE`).
const FORM_SUBMIT_FAILED_MESSAGE: &str =
    "Your response could not be submitted. Please try again in a few minutes.";

/// Standard base64, padded to a whole number of four characters (`decodeBase64`). As Node reads
/// it, the unused bits of the last group may be anything.
const FILE_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);

/// A file's name as it is kept (`cleanFormFileName`): its last part only (a browser may send
/// `C:\fakepath\report.pdf`), without control characters, runs of spaces as one, trimmed, and cut
/// to what [`FILE_NAME_MAX_LENGTH`] allows, keeping its ending. Empty for a name that holds
/// nothing.
fn clean_file_name(name: &str) -> String {
    let last_part = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut cleaned = String::with_capacity(last_part.len());
    for character in last_part
        .chars()
        .filter(|character| !character.is_control())
    {
        if character != ' ' || !cleaned.ends_with(' ') {
            cleaned.push(character);
        }
    }
    let cleaned = ou_config::js::trim(&cleaned);
    if cleaned.chars().count() <= FILE_NAME_MAX_LENGTH {
        return cleaned.to_string();
    }
    let extension = cleaned
        .rfind('.')
        .filter(|&dot| dot > 0)
        .map(|dot| &cleaned[dot..])
        .filter(|ending| ou_config::js::utf16_len(ending) <= KEPT_EXTENSION_MAX_LENGTH)
        .unwrap_or_default();
    let kept: String = cleaned[..cleaned.len() - extension.len()]
        .chars()
        .take(FILE_NAME_MAX_LENGTH - extension.chars().count())
        .collect();
    format!("{}{extension}", ou_config::js::trim_end(&kept))
}

/// How many bytes a base64 text holds, from its length and its padding, before anything is
/// decoded, so that one too large is refused unread. `None` for a length no base64 text has.
fn decoded_length(text: &str) -> Option<usize> {
    let padding = match text.strip_suffix('=') {
        Some(rest) if rest.ends_with('=') => 2,
        Some(_) => 1,
        None => 0,
    };
    text.len()
        .is_multiple_of(4)
        .then(|| text.len() / 4 * 3 - padding)
}

/// How many bytes the checked file `file` holds.
pub(super) fn form_file_size(file: &Value) -> usize {
    file.get("data")
        .and_then(Value::as_str)
        .and_then(decoded_length)
        .unwrap_or_default()
}

fn not_a_file(label: &str) -> String {
    format!("{label} takes a file chosen on the form, with its name, its type and its contents.")
}

/// One file of the answer to the question called `label`, as it is kept: with a name, of a kind a
/// file question takes, its data strict base64 of at most [`FORM_FILE_MAX_SIZE_IN_BYTES`]
/// (measured before it is read) that holds what its type says. Otherwise what is wrong with it.
pub(super) fn check_form_file(label: &str, entry: &Value) -> Result<Value, String> {
    let text_of = |key: &str| entry.get(key).and_then(Value::as_str);
    let name = text_of("name").map(clean_file_name).unwrap_or_default();
    let (Some(file_type), Some(data)) = (text_of("fileType"), text_of("data")) else {
        return Err(not_a_file(label));
    };
    if name.is_empty() {
        return Err(not_a_file(label));
    }
    let file_type = ou_config::js::trim(file_type).to_lowercase();
    if !CUSTOM_FIELD_FILE_MIME_TYPES.contains(&file_type.as_str()) {
        return Err(format!(
            "{label} takes PDF, Office and OpenDocument files, pictures, text, CSV, JSON, ZIP or PCAP files."
        ));
    }
    match decoded_length(data) {
        None => return Err(not_a_file(label)),
        Some(size) if size > FORM_FILE_MAX_SIZE_IN_BYTES => {
            return Err(format!("Each file in {label} can be at most 10 MB."));
        }
        Some(0) => return Err(format!("A file in {label} is empty.")),
        Some(_) => {}
    }
    let Ok(bytes) = FILE_BASE64.decode(data) else {
        return Err(not_a_file(label));
    };
    if !is_file_content_of_type(&file_type, &bytes) {
        return Err(format!(
            "A file in {label} does not hold what its type says. Upload the file as it was saved."
        ));
    }
    Ok(json!({ "name": name, "fileType": file_type, "data": data }))
}

/// A checked file to store, and the question it answers, which a refusal names.
pub(crate) struct FormFileToStore<'a> {
    pub(crate) label: &'a str,
    pub(crate) file: &'a Value,
}

/// A file a request stored: what an answer or a message keeps of it (`CustomFieldFile`), never
/// its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StoredFormFile {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    pub(crate) file_type: String,
    pub(crate) size: usize,
}

impl StoredFormFile {
    pub(crate) fn to_value(&self) -> Value {
        json!({
            "fileId": self.id.to_string(),
            "name": self.name,
            "fileType": self.file_type,
            "size": self.size,
        })
    }
}

struct ReadFormFile<'a> {
    name: &'a str,
    file_type: &'a str,
    bytes: Vec<u8>,
}

fn read_form_file<'a>(entry: &FormFileToStore<'a>) -> Result<ReadFormFile<'a>, PlatformError> {
    let text_of = |key: &str| entry.file.get(key).and_then(Value::as_str);
    let read = || {
        Some(ReadFormFile {
            name: text_of("name")?,
            file_type: text_of("fileType")?,
            bytes: FILE_BASE64.decode(text_of("data")?).ok()?,
        })
    };
    // The answer's check read every one of them already.
    read().ok_or_else(|| PlatformError::BadData(not_a_file(entry.label)))
}

/// Counts `bytes` against the files `form` takes in an hour (`FormFileAllowance.reserve`), which
/// its submissions and the messages to its requests share.
async fn reserve_form_file_bytes(
    state: &PlatformDomainState,
    form: &FormRecord,
    bytes: usize,
) -> Result<(), PlatformError> {
    match state
        .form_rate_limit
        .reserve_form_file_bytes(Some(&form.share_key), bytes as u64 / 1000)
        .await
    {
        RateLimitDecision::Allowed => Ok(()),
        RateLimitDecision::RateLimited {
            retry_after_seconds,
            ..
        } => Err(PlatformError::TooManyRequests {
            message: "This form is receiving too many files right now. Please try again later."
                .to_string(),
            retry_after_secs: retry_after_seconds.max(1),
        }),
        RateLimitDecision::CounterUnavailable => Err(PlatformError::ServiceUnavailable {
            message: "Submissions cannot be accepted right now. Please try again in a few minutes."
                .to_string(),
            retry_after_secs: None,
        }),
    }
}

/// Stores the files a stranger sent through `form`, in the order given: read again from the
/// base64 their check read, scanned for malware where the installation scans files (400 for one
/// the scanner flags, 503 while it cannot be asked), counted against the form's hourly allowance
/// of files (429, or 503) and only then written, as private files of the form's project that
/// nobody uploaded. When one cannot be stored, those stored before it are taken away again (500).
///
/// `context` says what sent them, for the log. Without a PostgreSQL database nothing is written.
pub(crate) async fn store_form_files(
    state: &PlatformDomainState,
    form: &FormRecord,
    files: &[FormFileToStore<'_>],
    context: &str,
) -> Result<Vec<StoredFormFile>, PlatformError> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let read = files
        .iter()
        .map(read_form_file)
        .collect::<Result<Vec<_>, _>>()?;

    let scanned: Vec<ScannedFile<'_>> = read
        .iter()
        .map(|file| ScannedFile {
            name: file.name,
            bytes: &file.bytes,
        })
        .collect();
    let log = ScanLogAttributes {
        project_id: Some(&form.project_id),
        user_id: None,
    };
    state
        .config
        .malware_scanner
        .assert_clean(&scanned, context, &log)
        .await
        .map_err(|refusal| match refusal {
            MalwareScanRefusal::Found(message) => PlatformError::BadData(message),
            MalwareScanRefusal::Unavailable => PlatformError::ServiceUnavailable {
                message: MALWARE_SCAN_UNAVAILABLE_MESSAGE.to_string(),
                retry_after_secs: None,
            },
        })?;

    let total = read.iter().map(|file| file.bytes.len()).sum();
    reserve_form_file_bytes(state, form, total).await?;

    let database = state.store.pg_pool().zip(id_of(&form.project_id));
    let mut stored: Vec<StoredFormFile> = Vec::with_capacity(read.len());
    for file in &read {
        let id = Uuid::new_v4();
        if let Some((pool, project_id)) = database {
            if let Err(error) = insert_form_file(pool, project_id, id, file).await {
                tracing::error!(
                    form_id = %form.id,
                    project_id = %form.project_id,
                    %error,
                    "Could not store the files of {context}"
                );
                delete_stored_form_files(state, form, &stored).await;
                return Err(PlatformError::Internal(
                    FORM_SUBMIT_FAILED_MESSAGE.to_string(),
                ));
            }
        }
        stored.push(StoredFormFile {
            id,
            name: file.name.to_string(),
            file_type: file.file_type.to_string(),
            size: file.bytes.len(),
        });
    }
    Ok(stored)
}

/// Writes one file's row as `FileService` does for OneUptime itself: private, uploaded by nobody,
/// with the token its picture is shown by.
async fn insert_form_file(
    pool: &PgPool,
    project_id: Uuid,
    id: Uuid,
    file: &ReadFormFile<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "File" (
               "_id", "projectId", "name", "fileType", "file", "slug", "imageAccessToken",
               "isPublic", "createdByUserId", "version", "createdByActorType",
               "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, $5, $6, $7, FALSE, NULL, 1, $8, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(file.name)
    .bind(file.file_type)
    .bind(&file.bytes)
    .bind(slug_of(file.name, "file"))
    .bind(ou_crypto::generate_password_salt())
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map(|_| ())
}

/// Takes away the files a request to `form` stored when the request did not go through
/// (`FormService.deleteStoredFormFiles`). `files` is what [`store_form_files`] returned, so
/// nothing but this request's own files can be named. Best-effort: a failure is logged.
pub(crate) async fn delete_stored_form_files(
    state: &PlatformDomainState,
    form: &FormRecord,
    files: &[StoredFormFile],
) {
    let (Some(pool), false) = (state.store.pg_pool(), files.is_empty()) else {
        return;
    };
    let ids: Vec<Uuid> = files.iter().map(|file| file.id).collect();
    if let Err(error) = sqlx::query(r#"DELETE FROM "File" WHERE "_id" = ANY($1)"#)
        .bind(&ids)
        .execute(pool)
        .await
    {
        tracing::error!(
            form_id = %form.id,
            project_id = %form.project_id,
            %error,
            "Could not take away the stored files of a request to a form that did not go through"
        );
    }
}

/// Stores the files of a submission's file questions (`FormService.storeSubmissionFiles`): each
/// answer then names its files as they were stored, which is what the submission keeps, what the
/// record's custom fields hold and what a webhook is sent.
pub(crate) async fn store_submission_files(
    state: &PlatformDomainState,
    form: &FormRecord,
    fields: &[PublicFormField],
    mut answers: Map<String, Value>,
) -> Result<(Map<String, Value>, Vec<StoredFormFile>), PlatformError> {
    let sent: Vec<(&PublicFormField, Vec<Value>)> = fields
        .iter()
        .filter(|field| field.is_file_field)
        .filter_map(|field| match answers.remove(&field.id)? {
            Value::Array(files) => Some((field, files)),
            file => Some((field, vec![file])),
        })
        .collect();
    let entries: Vec<FormFileToStore<'_>> = sent
        .iter()
        .flat_map(|(field, files)| {
            files.iter().map(|file| FormFileToStore {
                label: &field.label,
                file,
            })
        })
        .collect();
    let stored = store_form_files(state, form, &entries, "a public form's submission").await?;

    let mut remaining = stored.iter().map(StoredFormFile::to_value);
    for (field, files) in &sent {
        let mut kept: Vec<Value> = remaining.by_ref().take(files.len()).collect();
        let answer = if field.field_type == "MultipleFiles" {
            Value::Array(kept)
        } else {
            kept.pop().unwrap_or_default()
        };
        answers.insert(field.id.clone(), answer);
    }
    Ok((answers, stored))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Node's `cleanFormFileName` answers for each.
    #[test]
    fn a_name_is_kept_as_its_last_part_and_cut_to_what_its_column_holds() {
        let long = |letter: &str, count: usize| letter.repeat(count);
        for (name, kept) in [
            ("C:\\fakepath\\report.pdf".to_string(), "report.pdf".into()),
            ("../../etc/passwd".into(), "passwd".into()),
            ("  a \t b  c.txt ".into(), "a b c.txt".into()),
            (
                format!("{}.tar.gz", long("x", 120)),
                format!("{}.gz", long("x", 97)),
            ),
            // An ending too long to be one is cut with the rest.
            (
                format!("{}.toolongextension", long("x", 120)),
                long("x", 100),
            ),
            (
                format!("{}.png", long("\u{1f600}", 101)),
                format!("{}.png", long("\u{1f600}", 96)),
            ),
            (
                format!(".hidden{}", long("y", 100)),
                format!(".hidden{}", long("y", 93)),
            ),
            (
                format!("{}  .txtx", long("x", 94)),
                format!("{} .txtx", long("x", 94)),
            ),
            ("\u{feff}a.txt\u{85}".into(), "a.txt".into()),
            ("\u{a0}name\u{a0}.txt".into(), "name\u{a0}.txt".into()),
            ("a/b/".into(), String::new()),
            ("\u{0}\u{1b}".into(), String::new()),
        ] {
            let cleaned = clean_file_name(&name);
            assert_eq!(cleaned, kept, "{name:?}");
            assert!(cleaned.chars().count() <= FILE_NAME_MAX_LENGTH);
        }
    }

    /// What Node's `getBase64DecodedLength` and `decodeBase64` answer for each.
    #[test]
    fn only_padded_standard_base64_is_read_and_measured() {
        for (text, length, bytes) in [
            ("", Some(0), Some(&b""[..])),
            ("QQ==", Some(1), Some(b"A")),
            // The unused bits of the last group are not looked at.
            ("QR==", Some(1), Some(b"A")),
            ("QUI=", Some(2), Some(b"AB")),
            ("QUJD", Some(3), Some(b"ABC")),
            ("QUJDQQ==", Some(4), Some(b"ABCA")),
            ("QUJ", None, None),
            ("QUJD\n", None, None),
            ("Q===", Some(1), None),
            ("QU-D", Some(3), None),
            ("=UJD", Some(3), None),
            ("QUJDR\nQ=", Some(5), None),
            ("QUI=QUJD", Some(6), None),
            ("QQ=A", Some(3), None),
        ] {
            assert_eq!(decoded_length(text), length, "{text:?}");
            assert_eq!(FILE_BASE64.decode(text).ok().as_deref(), bytes, "{text:?}");
        }
    }
}
