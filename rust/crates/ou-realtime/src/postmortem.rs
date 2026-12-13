//! The collaborative document of an incident's postmortem, kept as Node's
//! `IncidentPostmortemDocumentService` keeps it (#12071, #12174): one row per incident in
//! `IncidentPostmortemDocument` holding the document's Yjs state as base64, and every edit, as
//! it is made, in the document's log (`IncidentPostmortemDocumentEdit`), added by one statement
//! that also marks the document edited. The log is folded into the state once it grows long.
//! Node's own statements are used, so both releases read and write the same rows: Node's
//! Workers write back what is edited here (`PostmortemDocument:Settle`). Yjs updates are read,
//! merged and diffed by yrs, whose v1 encoding is yjs's.
//!
//! What Node does with the document's Markdown is not done here: a document is made from its
//! incident's note only while the note is empty (one empty paragraph, as Node makes it), a
//! note written elsewhere is not merged in as the document opens, and an edit names nobody it
//! mentions.

use crate::rooms::{PostmortemDocumentRefusal, MAX_POSTMORTEM_UPDATE_BYTES};
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use parking_lot::Mutex;
use sqlx::{PgConnection, PgPool, Row as _};
use std::collections::HashMap;
use uuid::Uuid;
use yrs::updates::decoder::Decode as _;
use yrs::{
    diff_updates_v1, encode_state_vector_from_update_v1, merge_updates_v1, Doc, ReadTxn as _,
    StateVector, Transact as _, Update, XmlElementPrelim, XmlFragment as _,
};

/// The largest a postmortem's document may grow to, all its history merged
/// (`MAX_POSTMORTEM_DOCUMENT_BYTES`).
pub const MAX_POSTMORTEM_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;

/// How many edits may wait in a document's log before it is folded into the state
/// (`POSTMORTEM_EDIT_LOG_FOLD_EDITS`).
pub const POSTMORTEM_EDIT_LOG_FOLD_EDITS: u32 = 1000;

/// How many bytes of edits may wait in a document's log before it is folded into the state
/// (`POSTMORTEM_EDIT_LOG_FOLD_BYTES`).
pub const POSTMORTEM_EDIT_LOG_FOLD_BYTES: u32 = 2 * 1024 * 1024;

/// The field of the Yjs document the dashboard's editor writes (`COLLABORATIVE_DOCUMENT_FIELD`).
pub const COLLABORATIVE_DOCUMENT_FIELD: &str = "default";

/// Where collaborative postmortem documents are kept.
#[async_trait]
pub trait PostmortemDocumentStore: Send + Sync + std::fmt::Debug {
    /// The document of the incident's postmortem for a page joining it (`openForPage`), made
    /// the first time anyone opens it: what the page lacks past `client_state_vector` - all of
    /// the document when that is empty or does not read - and the document's state vector,
    /// each as base64.
    async fn open_document(
        &self,
        tenant_id: &str,
        incident_id: &str,
        client_state_vector: &[u8],
    ) -> Result<(String, String), PostmortemDocumentRefusal>;

    /// Keeps an edit (a Yjs update) `editor_user_id` made to the document (`applyUpdate`),
    /// answering whether it changed the document: an edit that brings nothing is not kept, and
    /// the others in the room are not handed it.
    async fn apply_update(
        &self,
        tenant_id: &str,
        incident_id: &str,
        update: &[u8],
        editor_user_id: Option<&str>,
    ) -> Result<bool, PostmortemDocumentRefusal>;
}

/// How large an edit and a document may be, and how long a document's log grows before it is
/// folded: Node's limits, unless a test sets its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostmortemDocumentLimits {
    /// The largest edit kept (`MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES`).
    pub max_update_bytes: usize,
    /// The largest document kept (`MAX_POSTMORTEM_DOCUMENT_BYTES`).
    pub max_document_bytes: usize,
    /// How many edits make the log due to be folded (`POSTMORTEM_EDIT_LOG_FOLD_EDITS`).
    pub fold_edits: u32,
    /// How many bytes of edits make the log due to be folded (`POSTMORTEM_EDIT_LOG_FOLD_BYTES`).
    pub fold_bytes: u32,
}

impl Default for PostmortemDocumentLimits {
    fn default() -> Self {
        Self {
            max_update_bytes: MAX_POSTMORTEM_UPDATE_BYTES,
            max_document_bytes: MAX_POSTMORTEM_DOCUMENT_BYTES,
            fold_edits: POSTMORTEM_EDIT_LOG_FOLD_EDITS,
            fold_bytes: POSTMORTEM_EDIT_LOG_FOLD_BYTES,
        }
    }
}

impl PostmortemDocumentLimits {
    /// Whether a log of `count` edits taking `bytes` is due to be folded (`isFoldDue`).
    fn is_fold_due(&self, count: i64, bytes: i64) -> bool {
        count >= i64::from(self.fold_edits) || bytes >= i64::from(self.fold_bytes)
    }

    /// Whether a document stored as `state`, with `pending` bytes of edits in its log, keeps
    /// an edit of `edit` bytes: its state's size read from the length of its base64, as the
    /// database reads it (`octet_length("state") / 4 * 3`).
    fn keeps(&self, state: &[u8], pending: usize, edit: usize) -> bool {
        state.len().div_ceil(3) * 3 + pending + edit <= self.max_document_bytes
    }

    /// Whether `update` is an edit to keep: refused when it is too large or no Yjs update; not
    /// one when it brings nothing at all - no content, nothing deleted (`isKnownToDocument`
    /// with nothing known).
    fn is_edit(&self, update: &[u8]) -> Result<bool, PostmortemDocumentRefusal> {
        if update.len() > self.max_update_bytes {
            return Err(PostmortemDocumentRefusal::TooLarge);
        }
        let read =
            Update::decode_v1(update).map_err(|_| PostmortemDocumentRefusal::InvalidRequest)?;
        Ok(!read.insertions(true).is_empty() || !read.delete_set().is_empty())
    }
}

/// The document: its state with the edits waiting in its log merged in (`mergeEditLog`).
fn merge_edit_log(state: &[u8], edits: &[Vec<u8>]) -> Result<Vec<u8>, PostmortemDocumentRefusal> {
    if edits.is_empty() {
        return Ok(state.to_vec());
    }
    let state = (!state.is_empty()).then_some(state);
    merge_updates_v1(state.into_iter().chain(edits.iter().map(Vec::as_slice))).map_err(failed)
}

/// A document stored compacted, as a document made of it writes itself
/// (`encodeYDocState(createYDocFromState(...))`): what was deleted is collected.
fn compacted(document: &[u8]) -> Result<Vec<u8>, PostmortemDocumentRefusal> {
    let read = Update::decode_v1(document).map_err(failed)?;
    let doc = Doc::new();
    doc.transact_mut().apply_update(read).map_err(failed)?;
    let state = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    Ok(state)
}

/// The document of an empty note (`createYDocFromMarkdown("")`): one empty paragraph.
pub fn empty_note_document() -> Vec<u8> {
    let doc = Doc::new();
    let fragment = doc.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
    let mut txn = doc.transact_mut();
    fragment.insert(&mut txn, 0, XmlElementPrelim::empty("paragraph"));
    drop(txn);
    let state = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    state
}

/// What a page joining is handed (`openForPage`): what it lacks past its state vector, and the
/// document's state vector, as base64.
fn opening(
    document: &[u8],
    client_state_vector: &[u8],
) -> Result<(String, String), PostmortemDocumentRefusal> {
    let state_vector = encode_state_vector_from_update_v1(document).map_err(failed)?;
    let lacking = match client_state_vector {
        [] => document.to_vec(),
        // A state vector that does not read: the page gets all of it.
        known => diff_updates_v1(document, known).unwrap_or_else(|_| document.to_vec()),
    };
    Ok((STANDARD.encode(lacking), STANDARD.encode(state_vector)))
}

/// A failure of the store: the document cannot be read or written now.
fn failed(_: impl std::fmt::Display) -> PostmortemDocumentRefusal {
    PostmortemDocumentRefusal::Failed
}

// ============================================================================
// In memory
// ============================================================================

/// A document, as the in-memory store keeps it.
#[derive(Debug, Clone, Default)]
struct MemoryDocument {
    state: Vec<u8>,
    edits: Vec<Vec<u8>>,
    pending_bytes: usize,
}

impl MemoryDocument {
    /// Folds the log into the state (`foldEditLog`): whether there was anything to fold.
    fn fold(&mut self) -> Result<bool, PostmortemDocumentRefusal> {
        if self.edits.is_empty() {
            return Ok(false);
        }
        self.state = compacted(&merge_edit_log(&self.state, &self.edits)?)?;
        self.edits.clear();
        self.pending_bytes = 0;
        Ok(true)
    }
}

/// Postmortem documents kept in memory, for a server of its own and for tests, as the
/// PostgreSQL store keeps them. Its incidents are those it is told of; any other is there,
/// with an empty note.
#[derive(Debug, Default)]
pub struct InMemoryPostmortemDocumentStore {
    notes: Mutex<HashMap<String, Option<String>>>,
    documents: Mutex<HashMap<String, MemoryDocument>>,
    limits: PostmortemDocumentLimits,
}

impl InMemoryPostmortemDocumentStore {
    /// A store keeping documents within `limits`.
    pub fn with_limits(limits: PostmortemDocumentLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    /// The incident `incident_id`, with `note` as its postmortem note, or gone (`None`).
    pub fn set_incident(&self, incident_id: &str, note: Option<&str>) {
        self.notes
            .lock()
            .insert(incident_id.to_ascii_lowercase(), note.map(str::to_string));
    }
}

#[async_trait]
impl PostmortemDocumentStore for InMemoryPostmortemDocumentStore {
    async fn open_document(
        &self,
        _tenant_id: &str,
        incident_id: &str,
        client_state_vector: &[u8],
    ) -> Result<(String, String), PostmortemDocumentRefusal> {
        let incident_id = incident_id.to_ascii_lowercase();
        let note = self.notes.lock().get(&incident_id).cloned();
        // Gone: no postmortem to open.
        let note = note
            .unwrap_or_else(|| Some(String::new()))
            .ok_or(PostmortemDocumentRefusal::NotAuthorized)?;
        let mut documents = self.documents.lock();
        // Made from the note the first time anyone opens it: from a note with something in it,
        // only by Node.
        if note.trim().is_empty() {
            documents
                .entry(incident_id.clone())
                .or_insert_with(|| MemoryDocument {
                    state: empty_note_document(),
                    ..MemoryDocument::default()
                });
        }
        let document = documents
            .get(&incident_id)
            .ok_or(PostmortemDocumentRefusal::Failed)?;
        opening(
            &merge_edit_log(&document.state, &document.edits)?,
            client_state_vector,
        )
    }

    async fn apply_update(
        &self,
        _tenant_id: &str,
        incident_id: &str,
        update: &[u8],
        _editor_user_id: Option<&str>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        if !self.limits.is_edit(update)? {
            return Ok(false);
        }
        let mut documents = self.documents.lock();
        let document = documents
            .get_mut(&incident_id.to_ascii_lowercase())
            .ok_or(PostmortemDocumentRefusal::NotJoined)?;
        let limits = &self.limits;
        // Not kept: the edits in the log take more room than they will once merged, so it is
        // folded, and the edit asked for again.
        let keeps = |document: &MemoryDocument| {
            limits.keeps(&document.state, document.pending_bytes, update.len())
        };
        if !keeps(document) && !(document.fold()? && keeps(document)) {
            return Err(PostmortemDocumentRefusal::TooLarge);
        }
        document.edits.push(update.to_vec());
        document.pending_bytes += update.len();
        let count = i64::try_from(document.edits.len()).map_err(failed)?;
        let bytes = i64::try_from(document.pending_bytes).map_err(failed)?;
        if limits.is_fold_due(count, bytes) {
            document.fold()?;
        }
        Ok(true)
    }
}

// ============================================================================
// PostgreSQL
// ============================================================================

/// Makes the document of an incident the first time anyone opens it, unless it is there
/// already (`openDocument`).
pub const INSERT_DOCUMENT: &str = r#"INSERT INTO "IncidentPostmortemDocument" ("projectId", "incidentId", "state", "writtenMarkdown", "isWriteBackPending", "mentionedUserIds", "version") VALUES ($1, $2, $3, $4, false, '[]'::jsonb, 1) ON CONFLICT ("incidentId") DO NOTHING"#;

/// Reads the document's row, locked (`lockRow`).
pub const LOCK_DOCUMENT: &str = r#"SELECT "projectId", "incidentId", "state", "writtenMarkdown", "isWriteBackPending", "lastEditedAt", "lastEditedByUserId", "editingStartedAt", "editingStartedMarkdown", "editingUserIds", "mentionedUserIds", "mentionedByUserIds", "pendingEditCount", "pendingEditBytes" FROM "IncidentPostmortemDocument" WHERE "incidentId" = $1 FOR UPDATE"#;

/// Reads the edits waiting in the document's log (`readEditLog`).
pub const READ_EDIT_LOG: &str =
    r#"SELECT "_id", "yjsUpdate" FROM "IncidentPostmortemDocumentEdit" WHERE "incidentId" = $1"#;

/// Deletes the edits folded into the state (`deleteFoldedEdits`).
pub const DELETE_FOLDED_EDITS: &str =
    r#"DELETE FROM "IncidentPostmortemDocumentEdit" WHERE "_id" = ANY($1::uuid[])"#;

/// Adds an edit to the document's log and marks the document edited, when the document with
/// what waits in its log and the edit stays within the limit (`addEdit`): both or neither.
pub const ADD_EDIT: &str = r#"WITH "kept" AS (
         UPDATE "IncidentPostmortemDocument" SET
           "isWriteBackPending" = true,
           "lastEditedAt" = now(),
           "lastEditedByUserId" = COALESCE($2::uuid, "lastEditedByUserId"),
           "editingStartedMarkdown" = CASE WHEN "editingStartedAt" IS NULL THEN "writtenMarkdown" ELSE "editingStartedMarkdown" END,
           "editingStartedAt" = COALESCE("editingStartedAt", now()),
           "editingUserIds" = CASE
             WHEN $3::jsonb IS NULL THEN "editingUserIds"
             WHEN COALESCE("editingUserIds", '[]'::jsonb) @> $3::jsonb THEN "editingUserIds"
             ELSE COALESCE("editingUserIds", '[]'::jsonb) || $3::jsonb
           END,
           "mentionedByUserIds" = CASE
             WHEN "editingStartedAt" IS NULL THEN $7::jsonb
             WHEN $7::jsonb IS NULL THEN "mentionedByUserIds"
             ELSE $7::jsonb || COALESCE("mentionedByUserIds", '{}'::jsonb)
           END,
           "pendingEditCount" = "pendingEditCount" + 1,
           "pendingEditBytes" = "pendingEditBytes" + $4::integer,
           "updatedAt" = now(),
           "version" = "version" + 1
         WHERE "incidentId" = $1
           AND octet_length("state") / 4 * 3 + "pendingEditBytes" + $4::integer <= $5::integer
         RETURNING "projectId", "incidentId", "pendingEditCount", "pendingEditBytes"
       ), "added" AS (
         INSERT INTO "IncidentPostmortemDocumentEdit" ("projectId", "incidentId", "yjsUpdate", "version")
         SELECT "projectId", "incidentId", $6::bytea, 1 FROM "kept"
       )
       SELECT "pendingEditCount", "pendingEditBytes" FROM "kept""#;

/// Writes the state the log was folded into (`foldEditLog`).
pub const FOLD_EDIT_LOG: &str = r#"UPDATE "IncidentPostmortemDocument" SET "state" = $2, "pendingEditCount" = 0, "pendingEditBytes" = 0, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1"#;

/// Node's statements, as this store runs them: each is in `IncidentPostmortemDocumentService`,
/// its table names and columns written out.
pub const NODE_STATEMENTS: [&str; 6] = [
    INSERT_DOCUMENT,
    LOCK_DOCUMENT,
    READ_EDIT_LOG,
    DELETE_FOLDED_EDITS,
    ADD_EDIT,
    FOLD_EDIT_LOG,
];

/// Reads the incident's project and postmortem note as OneUptime reads them (`readIncident`:
/// by its id, as root, a deleted incident not there).
const READ_INCIDENT: &str = r#"SELECT "projectId", "postmortemNote" FROM "Incident" WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// Postmortem documents kept in Node's tables, `IncidentPostmortemDocument` and
/// `IncidentPostmortemDocumentEdit`, by Node's statements.
#[derive(Debug, Clone)]
pub struct PgPostmortemDocumentStore {
    pool: PgPool,
    limits: PostmortemDocumentLimits,
}

/// A document's row, as it is read to change it.
struct LockedDocument {
    state: String,
    pending_edit_count: i32,
    pending_edit_bytes: i32,
}

impl PgPostmortemDocumentStore {
    /// A store over the database `pool` connects to, within Node's limits.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            limits: PostmortemDocumentLimits::default(),
        }
    }

    /// This store, keeping documents within `limits`.
    #[must_use]
    pub fn with_limits(mut self, limits: PostmortemDocumentLimits) -> Self {
        self.limits = limits;
        self
    }

    /// The document's row, locked (`lockRow`): with none, the postmortem is not open for
    /// editing.
    async fn lock_document(
        connection: &mut PgConnection,
        incident_id: Uuid,
    ) -> Result<LockedDocument, PostmortemDocumentRefusal> {
        let row = sqlx::query(LOCK_DOCUMENT)
            .bind(incident_id)
            .fetch_optional(&mut *connection)
            .await
            .map_err(failed)?
            .ok_or(PostmortemDocumentRefusal::NotJoined)?;
        Ok(LockedDocument {
            state: row.try_get("state").map_err(failed)?,
            pending_edit_count: row.try_get("pendingEditCount").map_err(failed)?,
            pending_edit_bytes: row.try_get("pendingEditBytes").map_err(failed)?,
        })
    }

    /// The edits waiting in the document's log, read with its row locked (`readEditLog`): no
    /// edit is added meanwhile, so these are all of them.
    async fn read_edit_log(
        connection: &mut PgConnection,
        incident_id: Uuid,
    ) -> Result<Vec<(Uuid, Vec<u8>)>, PostmortemDocumentRefusal> {
        sqlx::query_as(READ_EDIT_LOG)
            .bind(incident_id)
            .fetch_all(&mut *connection)
            .await
            .map_err(failed)
    }

    /// Adds the edit to the document's log and marks the document edited, its editor among
    /// the session's (`addEdit`): what waits in the log then, or `None` when it was not added
    /// - no document, or no room for it. Who the edit mentions is not read here: nobody.
    async fn add_edit(
        &self,
        connection: &mut PgConnection,
        incident_id: Uuid,
        update: &[u8],
        editor: Option<Uuid>,
    ) -> Result<Option<(i32, i32)>, PostmortemDocumentRefusal> {
        let editors = editor.map(|editor| serde_json::json!([editor.to_string()]).to_string());
        sqlx::query_as(ADD_EDIT)
            .bind(incident_id)
            .bind(editor)
            .bind(editors)
            .bind(i32::try_from(update.len()).map_err(failed)?)
            .bind(i32::try_from(self.limits.max_document_bytes).map_err(failed)?)
            .bind(update)
            .bind(None::<String>)
            .fetch_optional(&mut *connection)
            .await
            .map_err(failed)
    }

    /// Folds the document's log into its state, with its row locked (`foldEditLog`): the state
    /// written compacted, the counts back to none, the edits deleted. Whether there was
    /// anything to fold.
    async fn fold_edit_log(
        connection: &mut PgConnection,
        incident_id: Uuid,
        document: &LockedDocument,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        let edits = Self::read_edit_log(connection, incident_id).await?;
        let counted = (document.pending_edit_count, document.pending_edit_bytes);
        if edits.is_empty() && counted == (0, 0) {
            return Ok(false);
        }
        let state = STANDARD.decode(&document.state).map_err(failed)?;
        let (ids, updates): (Vec<Uuid>, Vec<Vec<u8>>) = edits.into_iter().unzip();
        let state = compacted(&merge_edit_log(&state, &updates)?)?;
        sqlx::query(FOLD_EDIT_LOG)
            .bind(incident_id)
            .bind(STANDARD.encode(state))
            .execute(&mut *connection)
            .await
            .map_err(failed)?;
        sqlx::query(DELETE_FOLDED_EDITS)
            .bind(ids)
            .execute(&mut *connection)
            .await
            .map_err(failed)?;
        Ok(true)
    }

    /// Folds the document's log into its state now (`compact`): for a log that grew long.
    async fn compact(&self, incident_id: Uuid) -> Result<(), PostmortemDocumentRefusal> {
        let mut tx = self.pool.begin().await.map_err(failed)?;
        let document = Self::lock_document(&mut tx, incident_id).await?;
        Self::fold_edit_log(&mut tx, incident_id, &document).await?;
        tx.commit().await.map_err(failed)
    }
}

#[async_trait]
impl PostmortemDocumentStore for PgPostmortemDocumentStore {
    async fn open_document(
        &self,
        _tenant_id: &str,
        incident_id: &str,
        client_state_vector: &[u8],
    ) -> Result<(String, String), PostmortemDocumentRefusal> {
        let incident_id = Uuid::try_parse(incident_id).map_err(failed)?;
        let incident: Option<(Uuid, Option<String>)> = sqlx::query_as(READ_INCIDENT)
            .bind(incident_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        // Gone: no postmortem to open.
        let (project_id, note) = incident.ok_or(PostmortemDocumentRefusal::NotAuthorized)?;
        let note = note.unwrap_or_default();
        let mut tx = self.pool.begin().await.map_err(failed)?;
        // The row exists before it is locked: two first opens lock the same one. Made from the
        // note the first time anyone opens it: from a note with something in it, only by Node.
        if note.trim().is_empty() {
            sqlx::query(INSERT_DOCUMENT)
                .bind(project_id)
                .bind(incident_id)
                .bind(STANDARD.encode(empty_note_document()))
                .bind(&note)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;
        }
        let document = Self::lock_document(&mut tx, incident_id)
            .await
            .map_err(|_| PostmortemDocumentRefusal::Failed)?;
        let edits = Self::read_edit_log(&mut tx, incident_id).await?;
        tx.commit().await.map_err(failed)?;
        let state = STANDARD.decode(&document.state).map_err(failed)?;
        let edits: Vec<Vec<u8>> = edits.into_iter().map(|(_, update)| update).collect();
        opening(&merge_edit_log(&state, &edits)?, client_state_vector)
    }

    async fn apply_update(
        &self,
        _tenant_id: &str,
        incident_id: &str,
        update: &[u8],
        editor_user_id: Option<&str>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        if !self.limits.is_edit(update)? {
            return Ok(false);
        }
        let incident_id = Uuid::try_parse(incident_id).map_err(failed)?;
        let editor = editor_user_id.and_then(|id| Uuid::try_parse(id).ok());
        let mut connection = self.pool.acquire().await.map_err(failed)?;
        let added = self
            .add_edit(&mut connection, incident_id, update, editor)
            .await?;
        drop(connection);
        let (count, bytes) = match added {
            Some(pending) => pending,
            // Not added: the document is gone, or too large with the edit. The edits in its log
            // take more room than they will once merged, so the log is folded, and the edit
            // asked for again. The fold is kept even when the edit still does not fit.
            None => {
                let mut tx = self.pool.begin().await.map_err(failed)?;
                let document = Self::lock_document(&mut tx, incident_id).await?;
                let added = match Self::fold_edit_log(&mut tx, incident_id, &document).await? {
                    true => self.add_edit(&mut tx, incident_id, update, editor).await?,
                    false => None,
                };
                tx.commit().await.map_err(failed)?;
                added.ok_or(PostmortemDocumentRefusal::TooLarge)?
            }
        };
        // Folded meanwhile, without holding up the edit that found the log long.
        if self.limits.is_fold_due(count.into(), bytes.into()) {
            let store = self.clone();
            tokio::spawn(async move { store.compact(incident_id).await });
        }
        Ok(true)
    }
}
