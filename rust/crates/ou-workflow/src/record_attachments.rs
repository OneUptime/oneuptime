//! The files a record holds, read as the run's caller to be attached to an email (Node's
//! `RecordAttachments`, #11477): its own lists of files, such as a note's attachments, and the
//! files of its File and Multiple files custom fields. What a caller is handed is decided in this
//! order:
//!
//! 1. The record is read as the caller: one they may not read is not there for them.
//! 2. Only the lists and custom fields they may read are looked in.
//! 3. Each file is looked up among the files of the record's own project alone: one of another
//!    project and a deleted one read as no file.
//! 4. A file is handed out when it is of a kind a file custom field takes and holds what its type
//!    says, within the limits on one file, on the number of files and on their total. Its bytes
//!    are read only then: the first query reads names, sizes and first bytes.
//!
//! The rest of what the record holds is listed as left out, with the reason.

use std::collections::HashMap;

use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use ou_base_api::{
    record_not_found, MARKDOWN_FILES_MAX_COUNT, MARKDOWN_FILES_MAX_REFERENCES,
    MARKDOWN_FILES_MAX_TOTAL_SIZE_IN_BYTES, MARKDOWN_FILE_MAX_SIZE_IN_BYTES,
};
use ou_crypto::sha256_hex;
use ou_db_pg::{
    custom_field_definition_table, extract_uuid, find_relation, DbError, InteractionProps,
    PgService, PostgresErrorTranslator, CUSTOM_FIELDS_COLUMN,
};
use ou_schema_ir::PgTableDescriptor;
use ou_security::file_content::{
    is_file_content_of_type, CUSTOM_FIELD_FILE_MIME_TYPES, HEAD_LENGTH,
};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use crate::js;

/// Why a file the record holds was not handed out (`AttachmentLeftOutReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RecordAttachmentLeftOutReason {
    /// No file of the record's project has this ID.
    NotFound,
    /// Not of a kind that is handed out (an SVG, a page), or not what its type says.
    NotAllowed,
    /// Larger than one file may be.
    TooLarge,
    /// It would take the read past what its files may come to.
    OverTotalSize,
    /// The read already holds as many files as it may.
    TooMany,
}

impl RecordAttachmentLeftOutReason {
    /// The reason in words (`ATTACHMENT_LEFT_OUT_MESSAGES`).
    const fn message(self) -> &'static str {
        match self {
            Self::NotFound => "No file of this project the workflow may see has this id. It may have been deleted, or belong to another project.",
            Self::NotAllowed => "Only documents, spreadsheets, presentations, pictures, text, data, archives and packet captures that hold what their type says are handed out. An SVG can carry script, so it is left out.",
            Self::TooLarge => "It is larger than 10\u{a0}MB, the most one file may be.",
            Self::OverTotalSize => "With the files before it, it would come to more than 10\u{a0}MB, the most one read hands out.",
            Self::TooMany => "The record holds more than 20 files. Only the first 20 are handed out.",
        }
    }
}

/// One file a record holds, handed out (`AttachmentFile`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordAttachment {
    /// As it was uploaded: `change-request.pdf`.
    pub name: String,
    /// Its type: `application/pdf`.
    pub mime_type: String,
    /// How many bytes it is.
    pub size_in_bytes: usize,
    /// Its bytes, in base64.
    pub base64: String,
    /// The ID it goes by in an email, the same from any record. Never the file's own.
    pub content_id: String,
    /// Where the record holds it: a list of its own (`attachments`), or a custom field's name.
    pub fields: Vec<String>,
}

/// One file a record holds that was not handed out (`AttachmentLeftOut`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecordAttachmentLeftOut {
    /// As it was uploaded. None when no file of the project has its ID.
    pub name: Option<String>,
    /// Where the record holds it.
    pub fields: Vec<String>,
    /// Why it was left out.
    pub reason: RecordAttachmentLeftOutReason,
    /// Why, in words.
    pub message: &'static str,
}

/// What a read of the files a record holds answers (`RecordAttachmentsResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordAttachments {
    /// The files handed out, in the order the record holds them.
    pub files: Vec<RecordAttachment>,
    /// The files it holds that were not.
    pub left_out: Vec<RecordAttachmentLeftOut>,
}

/// A file a record holds, before it is looked up (`AttachmentReference`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct HeldFile {
    id: Uuid,
    fields: Vec<String>,
}

impl HeldFile {
    /// This file as one left out for `reason`: with its `name`, where the caller may know it.
    fn left_out(
        self,
        reason: RecordAttachmentLeftOutReason,
        name: Option<&str>,
    ) -> RecordAttachmentLeftOut {
        RecordAttachmentLeftOut {
            name: name.map(str::to_string),
            fields: self.fields,
            reason,
            message: reason.message(),
        }
    }
}

/// The lists of files `table`'s records hold - a note's attachments, an incident's postmortem
/// attachments - in the order the model declares them (`getAttachmentColumns`).
fn attachment_columns(table: &PgTableDescriptor) -> Vec<&'static str> {
    let holds_files = |name: &&'static str| {
        find_relation(table, name).is_some_and(|relation| {
            relation.relation_type == "many-to-many" && relation.target_table == "File"
        })
    };
    let fields = table.field_order().iter().copied();
    fields.filter(holds_files).collect()
}

/// Whether the records of `table` can hold files (`canHoldAttachments`): records of a project with
/// a list of files of their own, or with custom fields, any of which may hold some.
pub(crate) fn can_hold_attachments(table: &PgTableDescriptor) -> bool {
    table.tenant_column.is_some()
        && (custom_field_definition_table(table).is_some() || !attachment_columns(table).is_empty())
}

/// The file `entry` names (`readCustomFieldFileReference`): a record of a list, what a custom
/// field keeps of a file (`fileId`), or its ID alone.
fn file_id(entry: &Value) -> Option<Uuid> {
    let read = |id: &Value| Uuid::parse_str(js::js_trim(id.as_str()?)).ok();
    let named = || {
        let ids = ["fileId", "_id", "id"].iter();
        ids.filter_map(|key| entry.get(*key)).find_map(read)
    };
    read(entry).or_else(named)
}

/// The files `held` names, each a field and what it holds, one file or a list of them: each file
/// once, in the order the fields hold them, naming every field that does.
fn held_files<'a>(held: impl IntoIterator<Item = (&'a str, &'a Value)>) -> Vec<HeldFile> {
    let mut files: Vec<HeldFile> = Vec::new();
    let mut by_id: HashMap<Uuid, usize> = HashMap::new();
    for (field, value) in held {
        let entries = value.as_array().map(Vec::as_slice);
        let entries = entries.unwrap_or(std::slice::from_ref(value));
        for id in entries.iter().filter_map(file_id) {
            let at = *by_id.entry(id).or_insert(files.len());
            if at == files.len() {
                let fields = Vec::new();
                files.push(HeldFile { id, fields });
            }
            if let Some(file) = files.get_mut(at) {
                // The fields come one after the other: one that holds the file twice was the last.
                if file.fields.last().is_none_or(|last| last != field) {
                    file.fields.push(field.to_string());
                }
            }
        }
    }
    files
}

/// What deciding whether to hand a file out reads of it: how it begins, never all of it.
const FILE_FACTS_SQL: &str = r#"
SELECT "_id", "name", "fileType", octet_length("file")::bigint, substring("file" FROM 1 FOR $3)
FROM "File"
WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2 AND "deletedAt" IS NULL
"#;

/// The bytes of the files handed out.
const FILE_BYTES_SQL: &str = r#"
SELECT "_id", "file"
FROM "File"
WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2 AND "deletedAt" IS NULL
"#;

/// A file of the project, as [`FILE_FACTS_SQL`] reads it.
#[derive(Debug, Clone)]
struct StoredFile {
    name: String,
    file_type: String,
    size: usize,
    head: Vec<u8>,
}

impl StoredFile {
    /// The type the file is handed out as, an older name for one read as it, when it is of a kind
    /// that is handed out and holds what its type says (`getAttachmentFileType`).
    fn kind(&self) -> Option<&'static str> {
        let file_type = js::js_trim(&self.file_type).to_lowercase();
        let file_type = match file_type.as_str() {
            "image/jpg" | "image/pjpeg" => "image/jpeg",
            "image/x-ms-bmp" => "image/bmp",
            known => known,
        };
        let mut kinds = CUSTOM_FIELD_FILE_MIME_TYPES.iter().copied();
        kinds
            .find(|kind| *kind == file_type)
            .filter(|kind| is_file_content_of_type(kind, &self.head, self.size))
    }
}

/// A file to hand out: where the record holds it, what is stored, and the type it goes out as.
type Chosen<'a> = (HeldFile, &'a StoredFile, &'static str);

/// Of the files `held`, those to hand out, given what is `stored` of the project's, and the rest
/// with the reason (`getAttachmentLeftOutReason`), both in the order held.
fn choose(
    held: Vec<HeldFile>,
    stored: &HashMap<Uuid, StoredFile>,
) -> (Vec<Chosen<'_>>, Vec<RecordAttachmentLeftOut>) {
    use RecordAttachmentLeftOutReason::{NotAllowed, NotFound, OverTotalSize, TooLarge, TooMany};
    let mut chosen: Vec<Chosen<'_>> = Vec::new();
    let mut left_out = Vec::new();
    let mut total: usize = 0;
    for file in held {
        let Some(facts) = stored.get(&file.id) else {
            left_out.push(file.left_out(NotFound, None));
            continue;
        };
        let with_it = total.saturating_add(facts.size);
        let answer = match facts.kind() {
            None => Err(NotAllowed),
            Some(_) if facts.size > MARKDOWN_FILE_MAX_SIZE_IN_BYTES => Err(TooLarge),
            Some(_) if chosen.len() >= MARKDOWN_FILES_MAX_COUNT => Err(TooMany),
            Some(_) if with_it > MARKDOWN_FILES_MAX_TOTAL_SIZE_IN_BYTES => Err(OverTotalSize),
            Some(kind) => Ok(kind),
        };
        match answer {
            Ok(kind) => {
                total = with_it;
                chosen.push((file, facts, kind));
            }
            Err(reason) => left_out.push(file.left_out(reason, Some(&facts.name))),
        }
    }
    (chosen, left_out)
}

/// The ID a file goes by in an email (`RecordAttachments.getContentId`).
fn content_id(file: Uuid) -> String {
    format!("attachment-{:.24}", sha256_hex(file.to_string().as_bytes()))
}

fn unread(error: &sqlx::Error, table: &str) -> DbError {
    PostgresErrorTranslator::translate_sqlx(error, Some(table))
}

/// The names of the project's custom fields that hold files, of those the table `definitions`
/// defines, in the order they were made. Read as OneUptime: which fields hold files is the
/// project's setup, not the caller's data.
async fn file_custom_fields(
    pool: &PgPool,
    definitions: &'static str,
    project_id: Uuid,
) -> Result<Vec<String>, DbError> {
    // The table's name is one of the schema's own.
    let sql = format!(
        r#"SELECT "name" FROM "{definitions}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND "customFieldType" IN ('File', 'MultipleFiles') AND "name" <> ''
           ORDER BY "createdAt", "name""#
    );
    sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(|error| unread(&error, definitions))
}

/// Each file `held` names, looked up among those of the project `project_id`: handed out, or left
/// out with the reason, in the order held.
async fn hand_out(
    pool: &PgPool,
    mut held: Vec<HeldFile>,
    project_id: Uuid,
) -> Result<RecordAttachments, DbError> {
    if held.is_empty() {
        return Ok(RecordAttachments::default());
    }
    // The rest are never looked up.
    let rest = held.split_off(held.len().min(MARKDOWN_FILES_MAX_REFERENCES));
    let ids: Vec<Uuid> = held.iter().map(|file| file.id).collect();
    let rows: Vec<(Uuid, String, String, i64, Vec<u8>)> = sqlx::query_as(FILE_FACTS_SQL)
        .bind(&ids)
        .bind(project_id)
        .bind(HEAD_LENGTH as i32)
        .fetch_all(pool)
        .await
        .map_err(|error| unread(&error, "File"))?;
    let stored: HashMap<Uuid, StoredFile> = rows
        .into_iter()
        .map(|(id, name, file_type, size, head)| {
            let size = usize::try_from(size).unwrap_or(usize::MAX);
            let file = StoredFile {
                name,
                file_type,
                size,
                head,
            };
            (id, file)
        })
        .collect();
    let (chosen, mut left_out) = choose(held, &stored);
    let too_many = |file: HeldFile| file.left_out(RecordAttachmentLeftOutReason::TooMany, None);
    left_out.extend(rest.into_iter().map(too_many));

    let ids: Vec<Uuid> = chosen.iter().map(|(file, _, _)| file.id).collect();
    let mut bytes: HashMap<Uuid, Vec<u8>> = HashMap::new();
    if !ids.is_empty() {
        let rows: Vec<(Uuid, Vec<u8>)> = sqlx::query_as(FILE_BYTES_SQL)
            .bind(&ids)
            .bind(project_id)
            .fetch_all(pool)
            .await
            .map_err(|error| unread(&error, "File"))?;
        bytes.extend(rows);
    }
    let mut files = Vec::with_capacity(chosen.len());
    for (file, facts, kind) in chosen {
        // Deleted between the two reads.
        let Some(bytes) = bytes.remove(&file.id) else {
            left_out.push(file.left_out(RecordAttachmentLeftOutReason::NotFound, None));
            continue;
        };
        files.push(RecordAttachment {
            name: facts.name.clone(),
            mime_type: kind.to_string(),
            size_in_bytes: bytes.len(),
            base64: BASE64_STD.encode(&bytes),
            content_id: content_id(file.id),
            fields: file.fields,
        });
    }
    Ok(RecordAttachments { files, left_out })
}

/// The files `table`'s record `record_id` holds, as the caller `props` name may have them
/// (`RecordAttachments.readRecordAttachments`). A record that does not exist, or that they may not
/// read, is not found; a caller who may not read the table at all is refused as any read of it is.
pub(crate) async fn read_record_attachments(
    service: &PgService,
    pool: &PgPool,
    table: &'static PgTableDescriptor,
    record_id: Uuid,
    props: &InteractionProps,
) -> Result<RecordAttachments, DbError> {
    let not_found = || record_not_found(table);
    let tenant_column = table
        .tenant_column
        .filter(|_| can_hold_attachments(table))
        .ok_or_else(not_found)?;
    let lists = attachment_columns(table);
    let definitions = custom_field_definition_table(table);

    let all = Value::Bool(true);
    // Of each list the IDs of its files: their bytes are read below, of those handed out alone.
    let mut held_in: Map<String, Value> = lists
        .iter()
        .map(|list| (list.to_string(), json!({ "_id": true })))
        .collect();
    held_in.extend(definitions.map(|_| (CUSTOM_FIELDS_COLUMN.to_string(), all.clone())));
    let rbac = service.rbac();
    let mut select = rbac.without_unreadable_columns(table, &held_in, props);
    select.extend(["_id", tenant_column].map(|column| (column.to_string(), all.clone())));
    let record = service
        .find_one_by_id(table, record_id, Some(&select), props)
        .await?
        .ok_or_else(not_found)?;
    let project_id = record
        .get(tenant_column)
        .and_then(|id| extract_uuid(id).ok())
        .ok_or_else(not_found)?;

    let custom_fields = record.get(CUSTOM_FIELDS_COLUMN).and_then(Value::as_object);
    let field_names = match (definitions, custom_fields) {
        (Some(definitions), Some(_)) => file_custom_fields(pool, definitions, project_id).await?,
        _ => Vec::new(),
    };
    let in_lists = lists
        .iter()
        .filter_map(|list| Some((*list, record.get(*list)?)));
    let in_fields = field_names
        .iter()
        .filter_map(|name| Some((name.as_str(), custom_fields?.get(name)?)));
    hand_out(pool, held_files(in_lists.chain(in_fields)), project_id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use RecordAttachmentLeftOutReason::{NotAllowed, NotFound, OverTotalSize, TooLarge, TooMany};

    fn files_of(held: &[(&str, Value)]) -> Vec<(u128, Vec<String>)> {
        let held = held.iter().map(|(field, value)| (*field, value));
        let files = held_files(held).into_iter();
        files.map(|file| (file.id.as_u128(), file.fields)).collect()
    }

    fn fields(names: &[&str]) -> Vec<String> {
        names.iter().map(ToString::to_string).collect()
    }

    /// A list of the record's own names its files by `_id`, a custom field by `fileId`, one file
    /// or a list of them, and a value set through the API may be the ID alone.
    #[test]
    fn each_file_a_record_holds_is_taken_once_with_every_field_that_holds_it() {
        let id = Uuid::from_u128;
        let held = [
            ("attachments", json!([{ "_id": id(1) }, { "_id": id(2) }])),
            ("Runbook", json!({ "fileId": id(3), "name": "a.md" })),
            (
                "Evidence",
                json!([{ "fileId": id(2) }, id(4), { "id": id(2) }, { "fileId": id(1) }]),
            ),
            ("Review", json!(format!(" {} ", id(4)))),
        ];
        assert_eq!(
            files_of(&held),
            [
                (1, fields(&["attachments", "Evidence"])),
                (2, fields(&["attachments", "Evidence"])),
                (3, fields(&["Runbook"])),
                (4, fields(&["Evidence", "Review"])),
            ]
        );
        for nothing in [
            Value::Null,
            json!(""),
            json!("review.pdf"),
            json!({ "name": "review.pdf" }),
            json!([null, 7, {}]),
        ] {
            let files = files_of(&[("Evidence", nothing.clone())]);
            assert!(files.is_empty(), "{nothing}");
        }
    }

    /// Files of `(name, type, size, first bytes)`, held one after the other: what each comes to,
    /// the type it goes out as or why it is left out.
    fn chosen(
        files: &[(&str, &str, usize, &[u8])],
    ) -> Vec<Result<&'static str, RecordAttachmentLeftOutReason>> {
        let mut stored = HashMap::new();
        let mut held = Vec::new();
        for (at, (name, file_type, size, head)) in files.iter().enumerate() {
            let id = Uuid::from_u128(at as u128);
            let file = StoredFile {
                name: name.to_string(),
                file_type: file_type.to_string(),
                size: *size,
                head: head.to_vec(),
            };
            stored.insert(id, file);
            held.push(HeldFile {
                id,
                fields: vec![name.to_string()],
            });
        }
        let (chosen, left_out) = choose(held, &stored);
        let chosen = chosen
            .into_iter()
            .map(|(file, _, kind)| (file.fields, Ok(kind)));
        let left_out = left_out.into_iter().map(|file| {
            assert_eq!(file.name.as_ref(), file.fields.first());
            assert_eq!(file.message, file.reason.message());
            (file.fields, Err(file.reason))
        });
        let told: HashMap<_, _> = chosen.chain(left_out).collect();
        let names = files.iter().map(|(name, ..)| vec![name.to_string()]);
        names.filter_map(|name| told.get(&name).copied()).collect()
    }

    /// The kinds of file a file custom field takes are handed out, under the name their type has
    /// now, when they hold what it says.
    #[test]
    fn a_file_is_handed_out_when_it_holds_what_its_type_says() {
        const JPEG: &[u8] = b"\xff\xd8\xff\xe0";
        let long_text = vec![b'x'; HEAD_LENGTH];
        assert_eq!(
            chosen(&[
                ("a.pdf", "application/pdf", 9, b"%PDF-1.7\n"),
                ("b.jpg", "image/jpeg", 4, JPEG),
                ("c.jpg", " Image/JPG ", 4, JPEG),
                ("d.jpg", "image/pjpeg", 4, JPEG),
                ("e.bmp", "image/x-ms-bmp", 4, b"BM\0\0"),
                ("e.gif", "image/gif", 8, b"GIF89a\x01\0"),
                ("e.webp", "image/webp", 12, b"RIFF\0\0\0\0WEBP"),
                ("e.tiff", "image/tiff", 6, b"II*\0\x08\0"),
                ("e.avif", "image/avif", 12, b"\0\0\0\x1cftypavif"),
                ("f.json", "application/json", 2, b"{}"),
                ("g.zip", "application/zip", 4, b"PK\x03\x04"),
                ("h.log", "text/plain", 1_000_000, &long_text),
                ("i.pdf", "application/pdf", 6, b"<html>"),
                ("j.svg", "image/svg+xml", 6, b"<svg/>"),
                ("k.ico", "image/x-icon", 4, b"\0\0\x01\0"),
                ("l.html", "text/html", 6, b"<html>"),
                ("m.png", "image/png", 0, b""),
                ("n.exe", "application/octet-stream", 2, b"MZ"),
            ]),
            [
                Ok("application/pdf"),
                Ok("image/jpeg"),
                Ok("image/jpeg"),
                Ok("image/jpeg"),
                Ok("image/bmp"),
                Ok("image/gif"),
                Ok("image/webp"),
                Ok("image/tiff"),
                Ok("image/avif"),
                Ok("application/json"),
                Ok("application/zip"),
                Ok("text/plain"),
                Err(NotAllowed),
                Err(NotAllowed),
                Err(NotAllowed),
                Err(NotAllowed),
                Err(NotAllowed),
                Err(NotAllowed),
            ]
        );
    }

    /// One file, their total and their number each have a limit. What goes past the total leaves
    /// room for a smaller file after it.
    #[test]
    fn files_past_a_limit_are_left_out() {
        const MOST: usize = MARKDOWN_FILE_MAX_SIZE_IN_BYTES;
        let text = |name, size| (name, "text/plain", size, b"text" as &[u8]);
        assert_eq!(chosen(&[text("a", MOST)]), [Ok("text/plain")]);
        assert_eq!(
            chosen(&[
                text("a", MOST + 1),
                text("b", MOST - 4),
                text("c", 5),
                text("d", 4)
            ]),
            [
                Err(TooLarge),
                Ok("text/plain"),
                Err(OverTotalSize),
                Ok("text/plain")
            ]
        );
        let names: Vec<String> = (0..22).map(|number| number.to_string()).collect();
        let small: Vec<_> = names.iter().map(|name| text(name.as_str(), 4)).collect();
        let told = chosen(&small);
        assert!(told[..20].iter().all(Result::is_ok));
        assert_eq!(told[20..], [Err(TooMany), Err(TooMany)]);
    }

    /// A file that is none of the project's is told without a name.
    #[test]
    fn a_file_of_none_or_of_another_project_is_told_without_its_name() {
        let held = vec![HeldFile {
            id: Uuid::from_u128(1),
            fields: fields(&["Evidence"]),
        }];
        let of_the_project = HashMap::new();
        let (chosen, left_out) = choose(held, &of_the_project);
        assert!(chosen.is_empty());
        let told: Vec<_> = left_out
            .iter()
            .map(|file| (&file.name, file.reason))
            .collect();
        assert_eq!(told, [(&None, NotFound)]);
    }

    /// The lists of files a kind of record has, in the order they are read.
    #[test]
    fn a_kind_of_record_names_its_own_lists_of_files() {
        let lists = |table| ou_db_pg::find_table(table).map(attachment_columns);
        assert_eq!(lists("Incident"), Some(vec!["postmortemAttachments"]));
        for table in [
            "AlertEpisodeInternalNote",
            "AlertInternalNote",
            "IncidentEpisodeInternalNote",
            "IncidentEpisodePublicNote",
            "IncidentInternalNote",
            "IncidentPublicNote",
            "ScheduledMaintenanceInternalNote",
            "ScheduledMaintenancePublicNote",
            "StatusPageAnnouncement",
        ] {
            assert_eq!(lists(table), Some(vec!["attachments"]), "{table}");
        }
        // Files of their own, in one column each: a logo is no attachment.
        assert_eq!(lists("StatusPage"), Some(Vec::new()));
    }
}
