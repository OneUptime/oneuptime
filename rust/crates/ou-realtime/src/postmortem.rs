//! The collaborative document of an incident's postmortem, kept as Node's
//! `IncidentPostmortemDocumentService` keeps it (#12071, #12174, #14085, #14115, #14116,
//! #14117, #14118):
//!
//! - one row per incident in `IncidentPostmortemDocument` holding the document's Yjs state as
//!   base64, seeded from `Incident.postmortemNote` (Markdown -> Yjs) on first open, with
//!   external edits merged in three ways whenever `Incident.postmortemNote` diverges from
//!   `writtenMarkdown`;
//! - every edit appended to `IncidentPostmortemDocumentEdit` in one statement that also marks
//!   the document edited and records who newly mentioned whom in `mentionedByUserIds`;
//! - rejoining pages' re-sent state skipped without writing when already known to the document
//!   (`is_known_to_document` / `is_held_by_document`);
//! - edits folded into compacted Yjs state and written back to `Incident.postmortemNote` on
//!   Node's debounced timing (3s quiet / 20s max wait), with idle editing sessions closed after
//!   2 minutes (recording an `EditingSession` `IncidentPostmortemVersion`, one `IncidentFeed`
//!   entry, and author-attributed mention notifications).

use crate::collaborative_document::{
    create_ydoc_from_markdown, create_ydoc_from_state, encode_ydoc_state, get_mention_context,
    get_mentioned_ids_from_state, get_mentioned_ids_inserted_by, group_mentions_by_author,
    merge_note_into_state, rebase_editing_started_markdown, to_mentioned_by_user_ids_json,
    ydoc_to_markdown,
};
use crate::rooms::{is_object_id, PostmortemDocumentRefusal, MAX_POSTMORTEM_UPDATE_BYTES};
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool, Row as _};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;
use yrs::updates::decoder::Decode as _;
use yrs::updates::encoder::Encode as _;
use yrs::{
    diff_updates_v1, encode_state_vector_from_update_v1, merge_updates_v1, Doc, IdSet, StateVector,
    Transact as _, Update, XmlElementPrelim, XmlFragment as _,
};

/// The field of the Yjs document the dashboard's editor writes (`COLLABORATIVE_DOCUMENT_FIELD`).
pub use crate::collaborative_document::COLLABORATIVE_DOCUMENT_FIELD;

/// The largest a postmortem's document may grow to, all its history merged
/// (`MAX_POSTMORTEM_DOCUMENT_BYTES`).
pub const MAX_POSTMORTEM_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;

/// How many edits may wait in a document's log before it is folded into the state
/// (`POSTMORTEM_EDIT_LOG_FOLD_EDITS`).
pub const POSTMORTEM_EDIT_LOG_FOLD_EDITS: u32 = 1000;

/// How many bytes of edits may wait in a document's log before it is folded into the state
/// (`POSTMORTEM_EDIT_LOG_FOLD_BYTES`).
pub const POSTMORTEM_EDIT_LOG_FOLD_BYTES: u32 = 2 * 1024 * 1024;

/// How long edits settle quietly before being written back (`POSTMORTEM_WRITE_BACK_QUIET_MS`).
pub const POSTMORTEM_WRITE_BACK_QUIET_MS: u64 = 3_000;

/// How long continuous typing may go on before writing back anyway
/// (`POSTMORTEM_WRITE_BACK_MAX_WAIT_MS`).
pub const POSTMORTEM_WRITE_BACK_MAX_WAIT_MS: u64 = 20_000;

/// How long nobody edits before an editing session closes
/// (`POSTMORTEM_EDITING_SESSION_IDLE_MS`).
pub const POSTMORTEM_EDITING_SESSION_IDLE_MS: u64 = 2 * 60 * 1000;

/// Extra grace period added to the local session-close timer (`1000 ms`, matching Node).
pub const POSTMORTEM_SESSION_CLOSE_GRACE_MS: u64 = 1_000;

/// Maximum documents settled per periodic sweep (`MAX_POSTMORTEM_DOCUMENTS_PER_RUN`).
pub const MAX_POSTMORTEM_DOCUMENTS_PER_SETTLE_RUN: i64 = 200;

/// Display color for postmortem incident feed items (`Blue500`).
const POSTMORTEM_FEED_COLOR: &str = "#3b82f6";

/// Event type recorded on `IncidentFeed` when an editing session closes.
const POSTMORTEM_FEED_EVENT_TYPE: &str = "PostmortemNote";

/// Version kind recorded on `IncidentPostmortemVersion` when an editing session closes.
const POSTMORTEM_VERSION_KIND_EDITING_SESSION: &str = "EditingSession";

// ============================================================================
// Known-state checking (#14117)
// ============================================================================

/// What the server is known to hold of a postmortem's document when a page joined (#12174,
/// #14117): its encoded v1 state vector and every writer's deleted clock ranges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostmortemDocumentKnownState {
    /// Encoded Yjs v1 state vector.
    pub state_vector: Vec<u8>,
    /// All deleted clock ranges held by the document.
    pub deleted: IdSet,
}

impl PostmortemDocumentKnownState {
    /// Nothing known: only an update carrying no insertions and no deletions is known.
    pub fn nothing_known() -> Self {
        Self {
            state_vector: StateVector::default().encode_v1(),
            deleted: IdSet::new(),
        }
    }
}

/// Reads the state vector and deleted ranges held by a v1 Yjs `state`
/// (`readKnownDocumentState`).
pub fn read_known_document_state(
    state: &[u8],
) -> Result<PostmortemDocumentKnownState, PostmortemDocumentRefusal> {
    let state_vector = encode_state_vector_from_update_v1(state).map_err(failed)?;
    let diff = diff_updates_v1(state, &state_vector).map_err(failed)?;
    let deleted = Update::decode_v1(&diff)
        .map_err(failed)?
        .delete_set()
        .clone();
    Ok(PostmortemDocumentKnownState {
        state_vector,
        deleted,
    })
}

/// Whether `update` brings any content struct (`Item` or `GC`) past `state_vector`
/// (`addsContentBeyond`).
pub fn adds_content_beyond(
    update: &[u8],
    state_vector: &[u8],
) -> Result<bool, PostmortemDocumentRefusal> {
    let beyond = diff_updates_v1(update, state_vector)
        .map_err(|_| PostmortemDocumentRefusal::InvalidRequest)?;
    let decoded =
        Update::decode_v1(&beyond).map_err(|_| PostmortemDocumentRefusal::InvalidRequest)?;
    Ok(!decoded.insertions(true).is_empty())
}

/// Whether `update` brings any content struct past the state vector of `stored` (`addsContent`).
pub fn adds_content(update: &[u8], stored: &[u8]) -> Result<bool, PostmortemDocumentRefusal> {
    let sv = encode_state_vector_from_update_v1(stored).map_err(failed)?;
    adds_content_beyond(update, &sv)
}

/// Whether `update` brings nothing beyond `known`: no content past `known.state_vector` and no
/// deletion outside `known.deleted` (`isKnownToDocument`).
pub fn is_known_to_document(
    update: &[u8],
    known: &PostmortemDocumentKnownState,
) -> Result<bool, PostmortemDocumentRefusal> {
    if adds_content_beyond(update, &known.state_vector)? {
        return Ok(false);
    }
    let decoded =
        Update::decode_v1(update).map_err(|_| PostmortemDocumentRefusal::InvalidRequest)?;
    for client_id in decoded.delete_set().client_ids() {
        let Some(range) = decoded.delete_set().get(&client_id) else {
            continue;
        };
        let Some(known_range) = known.deleted.get(&client_id) else {
            return Ok(false);
        };
        if !range.subset_of(known_range) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether two Yjs document states hold the same client clocks and deleted ranges
/// (`isSameDocumentState`).
pub fn is_same_document_state(
    before: &[u8],
    after: &[u8],
) -> Result<bool, PostmortemDocumentRefusal> {
    let sv_before =
        StateVector::decode_v1(&encode_state_vector_from_update_v1(before).map_err(failed)?)
            .map_err(failed)?;
    let sv_after =
        StateVector::decode_v1(&encode_state_vector_from_update_v1(after).map_err(failed)?)
            .map_err(failed)?;
    if sv_before != sv_after {
        return Ok(false);
    }
    let known_before = read_known_document_state(before)?;
    let known_after = read_known_document_state(after)?;
    Ok(known_before.deleted == known_after.deleted)
}

// ============================================================================
// Store contracts & settle result types
// ============================================================================

/// What a page opening a postmortem document receives (`PostmortemDocumentOpening`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostmortemDocumentOpening {
    /// Base64 Yjs update of what the page lacks past its `client_state_vector`.
    pub update: String,
    /// Base64 Yjs state vector of the server document.
    pub state_vector: String,
    /// Base64 incremental Yjs update produced by merging an external `postmortemNote` on open,
    /// to broadcast to other pages already in the room.
    pub merged_update: Option<String>,
    /// What the server held when the page joined, for skipping re-sent state on its first edit.
    pub known: Option<PostmortemDocumentKnownState>,
}

/// Outcome of writing a postmortem document back to `Incident.postmortemNote`
/// (`PostmortemWriteBack`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostmortemWriteBack {
    /// Project owning the incident, when a row existed and was inspected.
    pub project_id: Option<String>,
    /// Whether `Incident.postmortemNote` was actually updated (changed from its prior value).
    pub is_note_written: bool,
    /// Base64 incremental Yjs update produced if an external note was merged during write-back.
    pub merged_update: Option<String>,
    /// Serialized Markdown written back (or current document Markdown).
    pub markdown: Option<String>,
}

/// Details of an editing session closed after idling (`ClosedPostmortemEditingSession`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedPostmortemEditingSession {
    /// Project UUID (lowercased).
    pub project_id: String,
    /// Incident UUID (lowercased).
    pub incident_id: String,
    /// Markdown as the editing session left it.
    pub markdown: String,
    /// Markdown as the editing session began (rebased for any external edits).
    pub markdown_before: String,
    /// Distinct editors who contributed during the session.
    pub editor_user_ids: Vec<String>,
    /// User who made the last edit in the session.
    pub last_edited_by_user_id: Option<String>,
    /// When the editing session started.
    pub started_at: Option<DateTime<Utc>>,
    /// When the last edit landed.
    pub ended_at: Option<DateTime<Utc>>,
    /// Compacted Yjs v1 state as the session left it.
    pub state: Vec<u8>,
    /// People mentioned in the document before this session.
    pub mentioned_user_ids_before: Vec<String>,
    /// People mentioned in the document at the end of this session.
    pub mentioned_user_ids: Vec<String>,
    /// Map of `mentioned_user_id -> first_mentioner_user_id` recorded during this session.
    pub mentioned_by_user_ids: HashMap<String, String>,
}

/// Author-grouped mention notification payload produced when an editing session closes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostmortemMentionDispatch {
    /// Project UUID.
    pub project_id: String,
    /// Incident UUID.
    pub incident_id: String,
    /// User who wrote the mention, or `None` when no single author can be named.
    pub mentioned_by_user_id: Option<String>,
    /// Newly mentioned user IDs attributed to `mentioned_by_user_id`.
    pub user_ids: Vec<String>,
    /// Plain-text excerpt of the first block mentioning one of `user_ids`.
    pub context_text: String,
}

/// Complete outcome of settling a postmortem document (`PostmortemCollaboration.settle`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostmortemSettleResult {
    /// Write-back outcome.
    pub write_back: PostmortemWriteBack,
    /// Closed editing session details, if an idle session was closed.
    pub closed_session: Option<ClosedPostmortemEditingSession>,
    /// Created `IncidentPostmortemVersion._id`, if the closed session changed Markdown.
    pub version_id: Option<String>,
    /// Created `IncidentFeed._id`, if the closed session changed Markdown.
    pub feed_id: Option<String>,
    /// Author-grouped mention notifications computed for newly mentioned users.
    pub mention_groups: Vec<PostmortemMentionDispatch>,
}

/// Hook for delivering postmortem mention notifications when an editing session closes.
#[async_trait]
pub trait PostmortemMentionNotifier: Send + Sync + std::fmt::Debug {
    /// Delivers mention notifications for one author-attributed mention group.
    async fn notify(&self, dispatch: &PostmortemMentionDispatch) -> Result<(), String>;
}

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

    /// Full page-open result, including any external-note `merged_update` and `known` state for
    /// skipping re-sent state on the page's first update (#14115, #14117).
    async fn open_document_for_page(
        &self,
        tenant_id: &str,
        incident_id: &str,
        client_state_vector: &[u8],
    ) -> Result<PostmortemDocumentOpening, PostmortemDocumentRefusal> {
        let (update, state_vector) = self
            .open_document(tenant_id, incident_id, client_state_vector)
            .await?;
        Ok(PostmortemDocumentOpening {
            update,
            state_vector,
            merged_update: None,
            known: None,
        })
    }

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

    /// Keeps an edit with optional `known` state from when the sending page joined (#14117).
    async fn apply_update_with_known(
        &self,
        tenant_id: &str,
        incident_id: &str,
        update: &[u8],
        editor_user_id: Option<&str>,
        _known: Option<&PostmortemDocumentKnownState>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        self.apply_update(tenant_id, incident_id, update, editor_user_id)
            .await
    }

    /// Folds the edit log, merges any external note, and writes the document's Markdown back to
    /// `Incident.postmortemNote` (`writeBack`, #14118).
    async fn write_back(
        &self,
        _incident_id: &str,
    ) -> Result<PostmortemWriteBack, PostmortemDocumentRefusal> {
        Ok(PostmortemWriteBack::default())
    }

    /// Runs `write_back` and, if the editing session has been idle since `idle_before`, closes
    /// the session, persists the version and feed entry, and dispatches mention notifications
    /// (`PostmortemCollaboration.settle`, #14118).
    async fn settle(
        &self,
        _incident_id: &str,
        _idle_before: DateTime<Utc>,
    ) -> Result<PostmortemSettleResult, PostmortemDocumentRefusal> {
        Ok(PostmortemSettleResult::default())
    }

    /// Finds and settles up to `limit` documents whose write-back or idle session window has
    /// elapsed (`PostmortemDocument:Settle`).
    async fn settle_due_documents(
        &self,
        _write_back_before: DateTime<Utc>,
        _idle_before: DateTime<Utc>,
        _limit: i64,
    ) -> Result<Vec<(String, PostmortemSettleResult)>, PostmortemDocumentRefusal> {
        Ok(Vec::new())
    }

    /// Merges an external note written elsewhere into an open postmortem document, returning
    /// the base64 incremental Yjs update if anything changed (`mergeNoteWrittenElsewhere`).
    async fn merge_note_written_elsewhere(
        &self,
        _incident_id: &str,
        _note: &str,
    ) -> Result<Option<String>, PostmortemDocumentRefusal> {
        Ok(None)
    }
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

    /// Validates `update` size and v1 encoding, returning whether it brings anything beyond
    /// `known` (or beyond nothing when `known` is `None`).
    fn check_edit(
        &self,
        update: &[u8],
        known: Option<&PostmortemDocumentKnownState>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        if update.len() > self.max_update_bytes {
            return Err(PostmortemDocumentRefusal::TooLarge);
        }
        let _ = Update::decode_v1(update).map_err(|_| PostmortemDocumentRefusal::InvalidRequest)?;
        let default_known = PostmortemDocumentKnownState::nothing_known();
        let baseline = known.unwrap_or(&default_known);
        Ok(!is_known_to_document(update, baseline)?)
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
    Ok(encode_ydoc_state(&doc))
}

/// The document of an empty note (`createYDocFromMarkdown("")`): one empty paragraph.
pub fn empty_note_document() -> Vec<u8> {
    let doc = Doc::new();
    let fragment = doc.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
    let mut txn = doc.transact_mut();
    fragment.insert(&mut txn, 0, XmlElementPrelim::empty("paragraph"));
    drop(txn);
    encode_ydoc_state(&doc)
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

/// Builds the incident feed Markdown matching `IncidentService.getPostmortemNoteFeedMarkdown`.
fn postmortem_feed_markdown(
    dashboard_url: Option<&str>,
    project_id: &str,
    incident_id: &str,
    incident_label: &str,
    note: &str,
) -> String {
    let base = dashboard_url
        .map(|s| s.trim_end_matches('/'))
        .filter(|s| !s.is_empty())
        .unwrap_or("/dashboard");
    let incident_link = format!("{base}/{project_id}/incidents/{incident_id}");
    let postmortem_link = format!("{incident_link}/postmortem");
    if !note.trim().is_empty() {
        format!(
            "**📘 Postmortem Note updated for [{incident_label}]({incident_link})**\n\n[View postmortem]({postmortem_link})"
        )
    } else {
        format!(
            "**📘 Postmortem Note cleared for [{incident_label}]({incident_link})**\n\nThe postmortem has no note now. [View postmortem]({postmortem_link})"
        )
    }
}

/// Computes author-grouped mention dispatches for a closed editing session.
fn build_mention_dispatches(
    closed: &ClosedPostmortemEditingSession,
) -> Vec<PostmortemMentionDispatch> {
    let before: HashSet<String> = closed
        .mentioned_user_ids_before
        .iter()
        .map(|id| id.to_ascii_lowercase())
        .collect();
    let newly_mentioned: Vec<String> = closed
        .mentioned_user_ids
        .iter()
        .filter(|id| !before.contains(&id.to_ascii_lowercase()))
        .cloned()
        .collect();

    if newly_mentioned.is_empty() {
        return Vec::new();
    }

    group_mentions_by_author(
        &newly_mentioned,
        &closed.mentioned_by_user_ids,
        &closed.editor_user_ids,
    )
    .into_iter()
    .map(|group| {
        let context_text = get_mention_context(&closed.state, &group.user_ids);
        PostmortemMentionDispatch {
            project_id: closed.project_id.clone(),
            incident_id: closed.incident_id.clone(),
            mentioned_by_user_id: group.mentioned_by_user_id,
            user_ids: group.user_ids,
            context_text,
        }
    })
    .collect()
}

/// A failure of the store: the document cannot be read or written now.
fn failed(_: impl std::fmt::Display) -> PostmortemDocumentRefusal {
    PostmortemDocumentRefusal::Failed
}

// ============================================================================
// In memory
// ============================================================================

/// A recorded editing-session version in [`InMemoryPostmortemDocumentStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InMemoryPostmortemVersion {
    /// Version UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Incident UUID.
    pub incident_id: String,
    /// Markdown snapshot.
    pub markdown: String,
    /// Version kind (`"EditingSession"`).
    pub kind: String,
    /// Distinct editor user IDs.
    pub editor_user_ids: Vec<String>,
    /// User who made the last edit.
    pub created_by_user_id: Option<String>,
}

/// A recorded incident feed entry in [`InMemoryPostmortemDocumentStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InMemoryPostmortemFeedItem {
    /// Feed item UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Incident UUID.
    pub incident_id: String,
    /// Markdown content.
    pub feed_info_in_markdown: String,
    /// Event type (`"PostmortemNote"`).
    pub event_type: String,
    /// User credited on the feed entry.
    pub user_id: Option<String>,
}

/// A document, as the in-memory store keeps it.
#[derive(Debug, Clone, Default)]
struct MemoryDocument {
    project_id: String,
    state: Vec<u8>,
    written_markdown: Option<String>,
    is_write_back_pending: bool,
    last_edited_at: Option<DateTime<Utc>>,
    last_edited_by_user_id: Option<String>,
    editing_started_at: Option<DateTime<Utc>>,
    editing_started_markdown: Option<String>,
    editing_user_ids: Vec<String>,
    mentioned_user_ids: Vec<String>,
    mentioned_by_user_ids: HashMap<String, String>,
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
    versions: Mutex<Vec<InMemoryPostmortemVersion>>,
    feed_items: Mutex<Vec<InMemoryPostmortemFeedItem>>,
    limits: PostmortemDocumentLimits,
    mention_notifier: Option<Arc<dyn PostmortemMentionNotifier>>,
    dashboard_url: Option<String>,
}

impl InMemoryPostmortemDocumentStore {
    /// A store keeping documents within `limits`.
    pub fn with_limits(limits: PostmortemDocumentLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    /// Configures a mention notification hook invoked when an editing session closes.
    #[must_use]
    pub fn with_mention_notifier(mut self, notifier: Arc<dyn PostmortemMentionNotifier>) -> Self {
        self.mention_notifier = Some(notifier);
        self
    }

    /// Configures the dashboard base URL used in postmortem feed items.
    #[must_use]
    pub fn with_dashboard_url(mut self, dashboard_url: impl Into<String>) -> Self {
        self.dashboard_url = Some(dashboard_url.into());
        self
    }

    /// The incident `incident_id`, with `note` as its postmortem note, or gone (`None`).
    pub fn set_incident(&self, incident_id: &str, note: Option<&str>) {
        self.notes
            .lock()
            .insert(incident_id.to_ascii_lowercase(), note.map(str::to_string));
    }

    /// Reads the current `postmortemNote` stored for `incident_id` (if present and not deleted).
    pub fn incident_note(&self, incident_id: &str) -> Option<String> {
        self.notes
            .lock()
            .get(&incident_id.to_ascii_lowercase())
            .cloned()
            .unwrap_or_else(|| Some(String::new()))
    }

    /// Returns whether `incident_id` currently has a pending write-back.
    pub fn is_write_back_pending(&self, incident_id: &str) -> bool {
        self.documents
            .lock()
            .get(&incident_id.to_ascii_lowercase())
            .is_some_and(|doc| doc.is_write_back_pending)
    }

    /// Returns the recorded `mentionedByUserIds` map for `incident_id`'s open session.
    pub fn mentioned_by_user_ids(&self, incident_id: &str) -> HashMap<String, String> {
        self.documents
            .lock()
            .get(&incident_id.to_ascii_lowercase())
            .map(|doc| doc.mentioned_by_user_ids.clone())
            .unwrap_or_default()
    }

    /// Returns recorded `EditingSession` versions for `incident_id`.
    pub fn versions(&self, incident_id: &str) -> Vec<InMemoryPostmortemVersion> {
        let key = incident_id.to_ascii_lowercase();
        self.versions
            .lock()
            .iter()
            .filter(|v| v.incident_id == key)
            .cloned()
            .collect()
    }

    /// Returns recorded postmortem feed items for `incident_id`.
    pub fn feed_items(&self, incident_id: &str) -> Vec<InMemoryPostmortemFeedItem> {
        let key = incident_id.to_ascii_lowercase();
        self.feed_items
            .lock()
            .iter()
            .filter(|f| f.incident_id == key)
            .cloned()
            .collect()
    }

    /// Overrides `last_edited_at` for `incident_id` (for deterministic tests).
    pub fn set_last_edited_at(&self, incident_id: &str, at: DateTime<Utc>) {
        if let Some(doc) = self
            .documents
            .lock()
            .get_mut(&incident_id.to_ascii_lowercase())
        {
            doc.last_edited_at = Some(at);
        }
    }

    fn close_editing_session_sync(
        &self,
        incident_id: &str,
        idle_before: DateTime<Utc>,
    ) -> Result<Option<ClosedPostmortemEditingSession>, PostmortemDocumentRefusal> {
        let key = incident_id.to_ascii_lowercase();
        let mut documents = self.documents.lock();
        let Some(doc) = documents.get_mut(&key) else {
            return Ok(None);
        };
        if doc.editing_started_at.is_none()
            || doc.is_write_back_pending
            || !doc.edits.is_empty()
            || doc.pending_bytes > 0
            || doc.last_edited_at.is_some_and(|at| at > idle_before)
        {
            return Ok(None);
        }

        let state = doc.state.clone();
        let mentioned_now = get_mentioned_ids_from_state(&state)?;
        let mentioned_before = doc.mentioned_user_ids.clone();
        let mut combined = mentioned_before.clone();
        for id in &mentioned_now {
            if !combined.contains(id) {
                combined.push(id.clone());
            }
        }

        let started_at = doc.editing_started_at.take();
        let markdown_before = doc.editing_started_markdown.take().unwrap_or_default();
        let editors = std::mem::take(&mut doc.editing_user_ids);
        let mentioned_by = std::mem::take(&mut doc.mentioned_by_user_ids);
        doc.mentioned_user_ids = combined;

        Ok(Some(ClosedPostmortemEditingSession {
            project_id: doc.project_id.clone(),
            incident_id: key,
            markdown: doc.written_markdown.clone().unwrap_or_default(),
            markdown_before,
            editor_user_ids: editors,
            last_edited_by_user_id: doc.last_edited_by_user_id.clone(),
            started_at,
            ended_at: doc.last_edited_at,
            state,
            mentioned_user_ids_before: mentioned_before,
            mentioned_user_ids: mentioned_now,
            mentioned_by_user_ids: mentioned_by,
        }))
    }
}

#[async_trait]
impl PostmortemDocumentStore for InMemoryPostmortemDocumentStore {
    async fn open_document(
        &self,
        tenant_id: &str,
        incident_id: &str,
        client_state_vector: &[u8],
    ) -> Result<(String, String), PostmortemDocumentRefusal> {
        let opened = self
            .open_document_for_page(tenant_id, incident_id, client_state_vector)
            .await?;
        Ok((opened.update, opened.state_vector))
    }

    async fn open_document_for_page(
        &self,
        tenant_id: &str,
        incident_id: &str,
        client_state_vector: &[u8],
    ) -> Result<PostmortemDocumentOpening, PostmortemDocumentRefusal> {
        let incident_key = incident_id.to_ascii_lowercase();
        let project_key = tenant_id.to_ascii_lowercase();
        let note = self.notes.lock().get(&incident_key).cloned();
        // Gone: no postmortem to open.
        let note = note
            .unwrap_or_else(|| Some(String::new()))
            .ok_or(PostmortemDocumentRefusal::NotAuthorized)?;

        let mut documents = self.documents.lock();
        let document = documents
            .entry(incident_key)
            .or_insert_with(|| MemoryDocument {
                project_id: project_key,
                state: encode_ydoc_state(&create_ydoc_from_markdown(&note)),
                written_markdown: Some(note.clone()),
                ..MemoryDocument::default()
            });

        let current = merge_edit_log(&document.state, &document.edits)?;
        let merged = merge_note_into_state(&current, document.written_markdown.as_deref(), &note)?;

        let (final_state, merged_update) = match merged {
            Some(m) => {
                if document.editing_started_at.is_some() {
                    document.editing_started_markdown = rebase_editing_started_markdown(
                        Some(document.editing_started_markdown.as_deref().unwrap_or("")),
                        document.written_markdown.as_deref(),
                        &note,
                    );
                }
                document.state = m.state.clone();
                document.written_markdown = Some(note);
                document.edits.clear();
                document.pending_bytes = 0;
                (m.state, m.update.map(|u| STANDARD.encode(u)))
            }
            None => (current, None),
        };

        let known = read_known_document_state(&final_state)?;
        let (update, state_vector) = opening(&final_state, client_state_vector)?;
        Ok(PostmortemDocumentOpening {
            update,
            state_vector,
            merged_update,
            known: Some(known),
        })
    }

    async fn apply_update(
        &self,
        tenant_id: &str,
        incident_id: &str,
        update: &[u8],
        editor_user_id: Option<&str>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        self.apply_update_with_known(tenant_id, incident_id, update, editor_user_id, None)
            .await
    }

    async fn apply_update_with_known(
        &self,
        _tenant_id: &str,
        incident_id: &str,
        update: &[u8],
        editor_user_id: Option<&str>,
        known: Option<&PostmortemDocumentKnownState>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        if !self.limits.check_edit(update, known)? {
            return Ok(false);
        }

        let key = incident_id.to_ascii_lowercase();
        let mut documents = self.documents.lock();
        let document = documents
            .get_mut(&key)
            .ok_or(PostmortemDocumentRefusal::NotJoined)?;

        if known.is_some() {
            let current = merge_edit_log(&document.state, &document.edits)?;
            let current_known = read_known_document_state(&current)?;
            if is_known_to_document(update, &current_known)? {
                return Ok(false);
            }
        }

        let limits = &self.limits;
        let keeps = |document: &MemoryDocument| {
            limits.keeps(&document.state, document.pending_bytes, update.len())
        };
        if !keeps(document) && !(document.fold()? && keeps(document)) {
            return Err(PostmortemDocumentRefusal::TooLarge);
        }

        let editor = editor_user_id
            .and_then(|id| Uuid::try_parse(id).ok())
            .map(|id| id.to_string().to_ascii_lowercase());
        let newly_mentioned = get_mentioned_ids_inserted_by(update);

        let now = Utc::now();
        let is_session_opening = document.editing_started_at.is_none();
        if is_session_opening {
            document.editing_started_at = Some(now);
            document.editing_started_markdown = document.written_markdown.clone();
            document.mentioned_by_user_ids.clear();
        }

        if let Some(ref editor_id) = editor {
            document.last_edited_by_user_id = Some(editor_id.clone());
            if !document.editing_user_ids.contains(editor_id) {
                document.editing_user_ids.push(editor_id.clone());
            }
            for mentioned_id in newly_mentioned {
                document
                    .mentioned_by_user_ids
                    .entry(mentioned_id)
                    .or_insert_with(|| editor_id.clone());
            }
        }

        document.is_write_back_pending = true;
        document.last_edited_at = Some(now);
        document.edits.push(update.to_vec());
        document.pending_bytes += update.len();

        let count = i64::try_from(document.edits.len()).map_err(failed)?;
        let bytes = i64::try_from(document.pending_bytes).map_err(failed)?;
        if limits.is_fold_due(count, bytes) {
            document.fold()?;
        }
        Ok(true)
    }

    async fn write_back(
        &self,
        incident_id: &str,
    ) -> Result<PostmortemWriteBack, PostmortemDocumentRefusal> {
        let key = incident_id.to_ascii_lowercase();
        let mut documents = self.documents.lock();
        let Some(document) = documents.get_mut(&key) else {
            return Ok(PostmortemWriteBack::default());
        };
        if !document.is_write_back_pending
            && document.edits.is_empty()
            && document.pending_bytes == 0
        {
            return Ok(PostmortemWriteBack {
                project_id: Some(document.project_id.clone()),
                is_note_written: false,
                merged_update: None,
                markdown: document.written_markdown.clone(),
            });
        }

        let incident_note = {
            let notes = self.notes.lock();
            match notes.get(&key) {
                Some(None) => {
                    return Ok(PostmortemWriteBack {
                        project_id: Some(document.project_id.clone()),
                        is_note_written: false,
                        merged_update: None,
                        markdown: None,
                    });
                }
                Some(Some(n)) => n.clone(),
                None => String::new(),
            }
        };

        let current = merge_edit_log(&document.state, &document.edits)?;
        let merged = merge_note_into_state(
            &current,
            document.written_markdown.as_deref(),
            &incident_note,
        )?;
        let state_for_doc = merged
            .as_ref()
            .map_or(current.as_slice(), |m| m.state.as_slice());
        let ydoc = create_ydoc_from_state(state_for_doc)?;
        let markdown = ydoc_to_markdown(&ydoc);
        let is_note_written = markdown != incident_note;

        if is_note_written {
            self.notes
                .lock()
                .insert(key.clone(), Some(markdown.clone()));
        }

        if merged.is_some() && document.editing_started_at.is_some() {
            document.editing_started_markdown = rebase_editing_started_markdown(
                Some(document.editing_started_markdown.as_deref().unwrap_or("")),
                document.written_markdown.as_deref(),
                &incident_note,
            );
        }

        document.state = encode_ydoc_state(&ydoc);
        document.written_markdown = Some(markdown.clone());
        document.is_write_back_pending = false;
        document.edits.clear();
        document.pending_bytes = 0;

        Ok(PostmortemWriteBack {
            project_id: Some(document.project_id.clone()),
            is_note_written,
            merged_update: merged.and_then(|m| m.update).map(|u| STANDARD.encode(u)),
            markdown: Some(markdown),
        })
    }

    async fn settle(
        &self,
        incident_id: &str,
        idle_before: DateTime<Utc>,
    ) -> Result<PostmortemSettleResult, PostmortemDocumentRefusal> {
        let write_back = self.write_back(incident_id).await?;
        let closed = self.close_editing_session_sync(incident_id, idle_before)?;

        let mut version_id = None;
        let mut feed_id = None;
        let mut mention_groups = Vec::new();

        if let Some(ref session) = closed {
            mention_groups = build_mention_dispatches(session);
            if let Some(ref notifier) = self.mention_notifier {
                for dispatch in &mention_groups {
                    let _ = notifier.notify(dispatch).await;
                }
            }

            if session.markdown != session.markdown_before {
                let vid = Uuid::new_v4().to_string();
                self.versions.lock().push(InMemoryPostmortemVersion {
                    id: vid.clone(),
                    project_id: session.project_id.clone(),
                    incident_id: session.incident_id.clone(),
                    markdown: session.markdown.clone(),
                    kind: POSTMORTEM_VERSION_KIND_EDITING_SESSION.to_string(),
                    editor_user_ids: session.editor_user_ids.clone(),
                    created_by_user_id: session.last_edited_by_user_id.clone(),
                });
                version_id = Some(vid);

                let fid = Uuid::new_v4().to_string();
                let feed_md = postmortem_feed_markdown(
                    self.dashboard_url.as_deref(),
                    &session.project_id,
                    &session.incident_id,
                    "Incident",
                    &session.markdown,
                );
                self.feed_items.lock().push(InMemoryPostmortemFeedItem {
                    id: fid.clone(),
                    project_id: session.project_id.clone(),
                    incident_id: session.incident_id.clone(),
                    feed_info_in_markdown: feed_md,
                    event_type: POSTMORTEM_FEED_EVENT_TYPE.to_string(),
                    user_id: session.last_edited_by_user_id.clone(),
                });
                feed_id = Some(fid);
            }
        }

        Ok(PostmortemSettleResult {
            write_back,
            closed_session: closed,
            version_id,
            feed_id,
            mention_groups,
        })
    }

    async fn settle_due_documents(
        &self,
        write_back_before: DateTime<Utc>,
        idle_before: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<(String, PostmortemSettleResult)>, PostmortemDocumentRefusal> {
        let cap = usize::try_from(limit.max(0)).unwrap_or(0);
        let due_ids: Vec<String> = {
            let documents = self.documents.lock();
            let mut due: Vec<(Option<DateTime<Utc>>, String)> = documents
                .iter()
                .filter(|(_, doc)| {
                    (doc.is_write_back_pending
                        && doc.last_edited_at.is_some_and(|at| at < write_back_before))
                        || (!doc.is_write_back_pending
                            && doc.editing_started_at.is_some()
                            && doc.last_edited_at.is_some_and(|at| at < idle_before))
                })
                .map(|(id, doc)| (doc.last_edited_at, id.clone()))
                .collect();
            due.sort_by_key(|(at, _)| *at);
            due.into_iter().take(cap).map(|(_, id)| id).collect()
        };

        let mut results = Vec::new();
        for incident_id in due_ids {
            if let Ok(outcome) = self.settle(&incident_id, idle_before).await {
                results.push((incident_id, outcome));
            }
        }
        Ok(results)
    }

    async fn merge_note_written_elsewhere(
        &self,
        incident_id: &str,
        note: &str,
    ) -> Result<Option<String>, PostmortemDocumentRefusal> {
        let key = incident_id.to_ascii_lowercase();
        let mut documents = self.documents.lock();
        let Some(document) = documents.get_mut(&key) else {
            return Ok(None);
        };
        if document.written_markdown.as_deref().unwrap_or_default() == note {
            return Ok(None);
        }

        let current = merge_edit_log(&document.state, &document.edits)?;
        let Some(merged) =
            merge_note_into_state(&current, document.written_markdown.as_deref(), note)?
        else {
            return Ok(None);
        };

        if document.editing_started_at.is_some() {
            document.editing_started_markdown = rebase_editing_started_markdown(
                Some(document.editing_started_markdown.as_deref().unwrap_or("")),
                document.written_markdown.as_deref(),
                note,
            );
        }

        document.state = merged.state;
        document.written_markdown = Some(note.to_string());
        document.edits.clear();
        document.pending_bytes = 0;

        Ok(merged.update.map(|u| STANDARD.encode(u)))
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

/// Reads a document's base state and edit log in one statement (`readDocumentState`).
pub const READ_DOCUMENT_STATE: &str = r#"SELECT "state", ARRAY(SELECT "yjsUpdate" FROM "IncidentPostmortemDocumentEdit" WHERE "incidentId" = $1) AS "edits" FROM "IncidentPostmortemDocument" WHERE "incidentId" = $1"#;

/// Writes the state after merging an external note (`openDocument` / `mergeNoteWrittenElsewhere`).
pub const UPDATE_MERGED_DOCUMENT: &str = r#"UPDATE "IncidentPostmortemDocument" SET "state" = $2, "writtenMarkdown" = $3, "editingStartedMarkdown" = $4, "pendingEditCount" = 0, "pendingEditBytes" = 0, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1"#;

/// Writes the compacted state and marks edits written back (`writeBack`).
pub const WRITE_BACK_DOCUMENT: &str = r#"UPDATE "IncidentPostmortemDocument" SET "state" = $2, "writtenMarkdown" = $3, "isWriteBackPending" = false, "editingStartedMarkdown" = $4, "pendingEditCount" = 0, "pendingEditBytes" = 0, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1"#;

/// Closes an idle editing session and keeps cumulative `mentionedUserIds` (`closeEditingSession`).
pub const CLOSE_EDITING_SESSION: &str = r#"UPDATE "IncidentPostmortemDocument" SET "editingStartedAt" = NULL, "editingStartedMarkdown" = NULL, "editingUserIds" = NULL, "mentionedUserIds" = $2::jsonb, "mentionedByUserIds" = NULL, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1"#;

/// Finds incidents whose documents need write-back or session closing (`findDocumentsToSettle`).
pub const FIND_DOCUMENTS_TO_SETTLE: &str = r#"SELECT "incidentId" FROM "IncidentPostmortemDocument"
         WHERE "deletedAt" IS NULL
           AND ("isWriteBackPending" = true OR "editingStartedAt" IS NOT NULL)
           AND (("isWriteBackPending" = true AND "lastEditedAt" < $1) OR ("isWriteBackPending" = false AND "editingStartedAt" IS NOT NULL AND "lastEditedAt" < $2))
         ORDER BY "lastEditedAt" ASC
         LIMIT $3"#;

/// Node's statements, as this store runs them: each is in `IncidentPostmortemDocumentService`,
/// its table names and columns written out.
pub const NODE_STATEMENTS: [&str; 11] = [
    INSERT_DOCUMENT,
    LOCK_DOCUMENT,
    READ_EDIT_LOG,
    DELETE_FOLDED_EDITS,
    ADD_EDIT,
    FOLD_EDIT_LOG,
    READ_DOCUMENT_STATE,
    UPDATE_MERGED_DOCUMENT,
    WRITE_BACK_DOCUMENT,
    CLOSE_EDITING_SESSION,
    FIND_DOCUMENTS_TO_SETTLE,
];

/// Reads the incident's project and postmortem note as OneUptime reads them (`readIncident`:
/// by its id, as root, a deleted incident not there).
const READ_INCIDENT: &str = r#"SELECT "projectId", "postmortemNote" FROM "Incident" WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// Updates `Incident.postmortemNote` during write-back (`WriteSource.PostmortemEditor`).
const UPDATE_INCIDENT_POSTMORTEM_NOTE: &str = r#"UPDATE "Incident" SET "postmortemNote" = $2, "updatedAt" = now(), "lastModifiedAt" = now(), "lastModifiedByUserId" = COALESCE($3::uuid, "lastModifiedByUserId"), "version" = "version" + 1 WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// Reads, with the incident's note, what the write-back's update compares the postmortem with
/// before it writes (`recordStoredValuesBeforeUpdate`): whether the status page is to show it,
/// and where its subscriber notification stands.
const READ_INCIDENT_POSTMORTEM: &str = r#"SELECT "projectId", "postmortemNote", "showPostmortemOnStatusPage", "subscriberNotificationStatusOnPostmortemPublished" FROM "Incident" WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// Puts the postmortem's subscriber notification back to Pending for
/// `Incident:SendPostmortemNotificationToSubscribers`, only while it still stands at `$2`
/// (`IncidentService.setPostmortemNotificationPending`: a hook-free compare-and-set, a null
/// matched as null).
const QUEUE_POSTMORTEM_NOTIFICATION: &str = r#"UPDATE "Incident" SET "subscriberNotificationStatusOnPostmortemPublished" = 'Pending', "subscriberNotificationStatusMessageOnPostmortemPublished" = $3, "updatedAt" = now() WHERE "_id" = $1 AND "deletedAt" IS NULL AND "subscriberNotificationStatusOnPostmortemPublished" IS NOT DISTINCT FROM $2"#;

/// What the postmortem's notification says while it waits for the job
/// (`IncidentPostmortemPublication.queuedMessage`).
pub const POSTMORTEM_QUEUED_MESSAGE: &str =
    "Postmortem published. Subscribers will be notified shortly.";

/// Whether the status page shows a postmortem whose Publish on Status Page switch is `show`
/// and whose note is `note`: switched on, with a note that says something
/// (`IncidentPostmortemPublication.isPublished`).
fn is_postmortem_published(show: bool, note: &str) -> bool {
    show && !note.trim().is_empty()
}

/// Whether a notification is on its way already: waiting for the job, or being sent
/// (`IncidentPostmortemPublication.isOnItsWay`).
fn is_notification_on_its_way(status: Option<&str>) -> bool {
    matches!(status, Some("Pending" | "InProgress"))
}

/// Reads an incident's number fields for composing its postmortem feed entry.
const READ_INCIDENT_NUMBER: &str = r#"SELECT "incidentNumber", "incidentNumberWithPrefix" FROM "Incident" WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// Records an `EditingSession` snapshot in `IncidentPostmortemVersion`.
const INSERT_POSTMORTEM_VERSION: &str = r#"INSERT INTO "IncidentPostmortemVersion" ("projectId", "incidentId", "markdown", "kind", "editorUserIds", "createdByUserId", "version") VALUES ($1, $2, $3, $4, $5::jsonb, $6, 1) RETURNING "_id""#;

/// Records one `PostmortemNote` feed entry in `IncidentFeed` when an editing session closes.
const INSERT_INCIDENT_FEED: &str = r#"INSERT INTO "IncidentFeed" ("projectId", "incidentId", "feedInfoInMarkdown", "incidentFeedEventType", "displayColor", "userId", "createdByUserId", "postedAt", "version") VALUES ($1, $2, $3, $4, $5, $6, $6, now(), 1) RETURNING "_id""#;

/// Postmortem documents kept in Node's tables, `IncidentPostmortemDocument` and
/// `IncidentPostmortemDocumentEdit`, by Node's statements.
#[derive(Debug, Clone)]
pub struct PgPostmortemDocumentStore {
    pool: PgPool,
    limits: PostmortemDocumentLimits,
    mention_notifier: Option<Arc<dyn PostmortemMentionNotifier>>,
    dashboard_url: Option<String>,
}

/// A document's row, as it is read to change it (`PostmortemDocumentRow`).
struct LockedDocument {
    project_id: Uuid,
    incident_id: Uuid,
    state: String,
    written_markdown: Option<String>,
    is_write_back_pending: bool,
    last_edited_at: Option<DateTime<Utc>>,
    last_edited_by_user_id: Option<Uuid>,
    editing_started_at: Option<DateTime<Utc>>,
    editing_started_markdown: Option<String>,
    editing_user_ids: Vec<String>,
    mentioned_user_ids: Vec<String>,
    mentioned_by_user_ids: HashMap<String, String>,
    pending_edit_count: i32,
    pending_edit_bytes: i32,
}

fn parse_uuid_list(value: Option<Value>) -> Vec<String> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|item| match item {
            Value::String(s) if is_object_id(s.trim()) => Some(s.trim().to_ascii_lowercase()),
            _ => None,
        })
        .collect()
}

fn parse_uuid_map(value: Option<Value>) -> HashMap<String, String> {
    let Some(Value::Object(entries)) = value else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for (k, v) in entries {
        if let Value::String(val) = v {
            if is_object_id(k.trim()) && is_object_id(val.trim()) {
                map.insert(
                    k.trim().to_ascii_lowercase(),
                    val.trim().to_ascii_lowercase(),
                );
            }
        }
    }
    map
}

impl PgPostmortemDocumentStore {
    /// A store over the database `pool` connects to, within Node's limits.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            limits: PostmortemDocumentLimits::default(),
            mention_notifier: None,
            dashboard_url: None,
        }
    }

    /// This store, keeping documents within `limits`.
    #[must_use]
    pub fn with_limits(mut self, limits: PostmortemDocumentLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Configures a mention notification hook invoked when an editing session closes.
    #[must_use]
    pub fn with_mention_notifier(mut self, notifier: Arc<dyn PostmortemMentionNotifier>) -> Self {
        self.mention_notifier = Some(notifier);
        self
    }

    /// Configures the dashboard base URL used in postmortem feed items.
    #[must_use]
    pub fn with_dashboard_url(mut self, dashboard_url: impl Into<String>) -> Self {
        self.dashboard_url = Some(dashboard_url.into());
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
            project_id: row.try_get("projectId").map_err(failed)?,
            incident_id: row.try_get("incidentId").map_err(failed)?,
            state: row.try_get("state").map_err(failed)?,
            written_markdown: row.try_get("writtenMarkdown").map_err(failed)?,
            is_write_back_pending: row.try_get("isWriteBackPending").map_err(failed)?,
            last_edited_at: row.try_get("lastEditedAt").map_err(failed)?,
            last_edited_by_user_id: row.try_get("lastEditedByUserId").map_err(failed)?,
            editing_started_at: row.try_get("editingStartedAt").map_err(failed)?,
            editing_started_markdown: row.try_get("editingStartedMarkdown").map_err(failed)?,
            editing_user_ids: parse_uuid_list(row.try_get("editingUserIds").map_err(failed)?),
            mentioned_user_ids: parse_uuid_list(row.try_get("mentionedUserIds").map_err(failed)?),
            mentioned_by_user_ids: parse_uuid_map(
                row.try_get("mentionedByUserIds").map_err(failed)?,
            ),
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

    /// Deletes folded edit rows when `ids` is non-empty (`deleteFoldedEdits`).
    async fn delete_folded_edits(
        connection: &mut PgConnection,
        ids: &[Uuid],
    ) -> Result<(), PostmortemDocumentRefusal> {
        if ids.is_empty() {
            return Ok(());
        }
        sqlx::query(DELETE_FOLDED_EDITS)
            .bind(ids)
            .execute(&mut *connection)
            .await
            .map_err(failed)?;
        Ok(())
    }

    /// Reads the document's full merged Yjs v1 state (base state + edit log) in one query
    /// (`readDocumentState`), or `None` if nobody has opened it yet.
    pub async fn read_document_state(
        &self,
        incident_id: Uuid,
    ) -> Result<Option<Vec<u8>>, PostmortemDocumentRefusal> {
        let row: Option<(String, Vec<Vec<u8>>)> = sqlx::query_as(READ_DOCUMENT_STATE)
            .bind(incident_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        let Some((state_b64, edits)) = row else {
            return Ok(None);
        };
        let state = STANDARD.decode(state_b64).map_err(failed)?;
        Ok(Some(merge_edit_log(&state, &edits)?))
    }

    /// Whether the document currently stored in PostgreSQL (state + log) already holds every
    /// insertion and deletion of `update` (`isHeldByDocument`).
    async fn is_held_by_document(
        &self,
        incident_id: Uuid,
        update: &[u8],
    ) -> Result<bool, PostmortemDocumentRefusal> {
        let Some(state) = self.read_document_state(incident_id).await? else {
            return Ok(false);
        };
        let known = read_known_document_state(&state)?;
        is_known_to_document(update, &known)
    }

    /// Adds the edit to the document's log and marks the document edited, recording its editor
    /// and who they newly mentioned (`addEdit`, #14116).
    async fn add_edit(
        &self,
        connection: &mut PgConnection,
        incident_id: Uuid,
        update: &[u8],
        editor: Option<Uuid>,
        mentioned_by_json: Option<&str>,
    ) -> Result<Option<(i32, i32)>, PostmortemDocumentRefusal> {
        let editors =
            editor.map(|editor| json!([editor.to_string().to_ascii_lowercase()]).to_string());
        sqlx::query_as(ADD_EDIT)
            .bind(incident_id)
            .bind(editor)
            .bind(editors)
            .bind(i32::try_from(update.len()).map_err(failed)?)
            .bind(i32::try_from(self.limits.max_document_bytes).map_err(failed)?)
            .bind(update)
            .bind(mentioned_by_json)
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
        Self::delete_folded_edits(connection, &ids).await?;
        Ok(true)
    }

    /// Folds the document's log into its state now (`compact`): for a log that grew long.
    pub async fn compact(&self, incident_id: Uuid) -> Result<bool, PostmortemDocumentRefusal> {
        let mut tx = self.pool.begin().await.map_err(failed)?;
        let document = match Self::lock_document(&mut tx, incident_id).await {
            Ok(doc) => doc,
            Err(PostmortemDocumentRefusal::NotJoined) => {
                tx.commit().await.map_err(failed)?;
                return Ok(false);
            }
            Err(err) => return Err(err),
        };
        let folded = Self::fold_edit_log(&mut tx, incident_id, &document).await?;
        tx.commit().await.map_err(failed)?;
        Ok(folded)
    }

    /// Closes an idle, written-back editing session (`closeEditingSession`).
    pub async fn close_editing_session(
        &self,
        incident_id: Uuid,
        idle_before: DateTime<Utc>,
    ) -> Result<Option<ClosedPostmortemEditingSession>, PostmortemDocumentRefusal> {
        let mut tx = self.pool.begin().await.map_err(failed)?;
        let document = match Self::lock_document(&mut tx, incident_id).await {
            Ok(doc) => doc,
            Err(PostmortemDocumentRefusal::NotJoined) => {
                tx.commit().await.map_err(failed)?;
                return Ok(None);
            }
            Err(err) => return Err(err),
        };

        if document.editing_started_at.is_none()
            || document.is_write_back_pending
            || document.pending_edit_count > 0
            || document.pending_edit_bytes > 0
            || document.last_edited_at.is_some_and(|at| at > idle_before)
        {
            tx.commit().await.map_err(failed)?;
            return Ok(None);
        }

        let state = STANDARD.decode(&document.state).map_err(failed)?;
        let mentioned_now = get_mentioned_ids_from_state(&state)?;
        let mentioned_before = document.mentioned_user_ids.clone();
        let mut mentioned = mentioned_before.clone();
        for id in &mentioned_now {
            if !mentioned.contains(id) {
                mentioned.push(id.clone());
            }
        }

        sqlx::query(CLOSE_EDITING_SESSION)
            .bind(incident_id)
            .bind(serde_json::to_string(&mentioned).map_err(failed)?)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        tx.commit().await.map_err(failed)?;

        Ok(Some(ClosedPostmortemEditingSession {
            project_id: document.project_id.to_string().to_ascii_lowercase(),
            incident_id: document.incident_id.to_string().to_ascii_lowercase(),
            markdown: document.written_markdown.unwrap_or_default(),
            markdown_before: document.editing_started_markdown.unwrap_or_default(),
            editor_user_ids: document.editing_user_ids,
            last_edited_by_user_id: document
                .last_edited_by_user_id
                .map(|id| id.to_string().to_ascii_lowercase()),
            started_at: document.editing_started_at,
            ended_at: document.last_edited_at,
            state,
            mentioned_user_ids_before: mentioned_before,
            mentioned_user_ids: mentioned_now,
            mentioned_by_user_ids: document.mentioned_by_user_ids,
        }))
    }

    /// Finds incidents whose documents need write-back or session closing (`findDocumentsToSettle`).
    pub async fn find_documents_to_settle(
        &self,
        write_back_before: DateTime<Utc>,
        idle_before: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<Uuid>, PostmortemDocumentRefusal> {
        sqlx::query_scalar(FIND_DOCUMENTS_TO_SETTLE)
            .bind(write_back_before)
            .bind(idle_before)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)
    }

    /// Reads an incident's formatted display label (`Incident #N` or `Incident PREFIX-N`).
    async fn read_incident_label(&self, incident_id: Uuid) -> String {
        let row: Option<(Option<i32>, Option<String>)> = sqlx::query_as(READ_INCIDENT_NUMBER)
            .bind(incident_id)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten();
        match row {
            Some((_, Some(prefix))) if !prefix.trim().is_empty() => format!("Incident {prefix}"),
            Some((Some(num), _)) => format!("Incident #{num}"),
            _ => "Incident".to_string(),
        }
    }
}

#[async_trait]
impl PostmortemDocumentStore for PgPostmortemDocumentStore {
    async fn open_document(
        &self,
        tenant_id: &str,
        incident_id: &str,
        client_state_vector: &[u8],
    ) -> Result<(String, String), PostmortemDocumentRefusal> {
        let opened = self
            .open_document_for_page(tenant_id, incident_id, client_state_vector)
            .await?;
        Ok((opened.update, opened.state_vector))
    }

    async fn open_document_for_page(
        &self,
        _tenant_id: &str,
        incident_id: &str,
        client_state_vector: &[u8],
    ) -> Result<PostmortemDocumentOpening, PostmortemDocumentRefusal> {
        let incident_id = Uuid::try_parse(incident_id).map_err(failed)?;
        let incident: Option<(Uuid, Option<String>)> = sqlx::query_as(READ_INCIDENT)
            .bind(incident_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        // Gone: no postmortem to open.
        let (project_id, note) = incident.ok_or(PostmortemDocumentRefusal::NotAuthorized)?;
        let note = note.unwrap_or_default();

        // Seed Yjs document from Markdown (empty or non-empty, #14115).
        let seed = STANDARD.encode(encode_ydoc_state(&create_ydoc_from_markdown(&note)));

        let mut tx = self.pool.begin().await.map_err(failed)?;
        // The row exists before it is locked: two first opens lock the same one.
        sqlx::query(INSERT_DOCUMENT)
            .bind(project_id)
            .bind(incident_id)
            .bind(&seed)
            .bind(&note)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;

        let document = Self::lock_document(&mut tx, incident_id)
            .await
            .map_err(|_| PostmortemDocumentRefusal::Failed)?;
        let edits = Self::read_edit_log(&mut tx, incident_id).await?;

        let state = STANDARD.decode(&document.state).map_err(failed)?;
        let (edit_ids, edit_updates): (Vec<Uuid>, Vec<Vec<u8>>) = edits.into_iter().unzip();
        let current = merge_edit_log(&state, &edit_updates)?;

        let merged = merge_note_into_state(&current, document.written_markdown.as_deref(), &note)?;

        // If an external note was merged in, persist the updated state and fold the log.
        if let Some(ref m) = merged {
            let rebased_start = document.editing_started_at.and_then(|_| {
                rebase_editing_started_markdown(
                    Some(document.editing_started_markdown.as_deref().unwrap_or("")),
                    document.written_markdown.as_deref(),
                    &note,
                )
            });
            sqlx::query(UPDATE_MERGED_DOCUMENT)
                .bind(incident_id)
                .bind(STANDARD.encode(&m.state))
                .bind(&note)
                .bind(rebased_start)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;
            Self::delete_folded_edits(&mut tx, &edit_ids).await?;
        }

        tx.commit().await.map_err(failed)?;

        let (final_state, merged_update) = match merged {
            Some(m) => (m.state, m.update.map(|u| STANDARD.encode(u))),
            None => (current, None),
        };
        let known = read_known_document_state(&final_state)?;
        let (update, state_vector) = opening(&final_state, client_state_vector)?;

        Ok(PostmortemDocumentOpening {
            update,
            state_vector,
            merged_update,
            known: Some(known),
        })
    }

    async fn apply_update(
        &self,
        tenant_id: &str,
        incident_id: &str,
        update: &[u8],
        editor_user_id: Option<&str>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        self.apply_update_with_known(tenant_id, incident_id, update, editor_user_id, None)
            .await
    }

    async fn apply_update_with_known(
        &self,
        _tenant_id: &str,
        incident_id: &str,
        update: &[u8],
        editor_user_id: Option<&str>,
        known: Option<&PostmortemDocumentKnownState>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        if !self.limits.check_edit(update, known)? {
            return Ok(false);
        }
        let incident_id = Uuid::try_parse(incident_id).map_err(failed)?;
        if known.is_some() && self.is_held_by_document(incident_id, update).await? {
            return Ok(false);
        }

        let editor = editor_user_id.and_then(|id| Uuid::try_parse(id).ok());
        let mentioned_ids = get_mentioned_ids_inserted_by(update);
        let mentioned_by = to_mentioned_by_user_ids_json(&mentioned_ids, editor);

        let mut connection = self.pool.acquire().await.map_err(failed)?;
        let added = self
            .add_edit(
                &mut connection,
                incident_id,
                update,
                editor,
                mentioned_by.as_deref(),
            )
            .await?;
        drop(connection);

        let (count, bytes) = match added {
            Some(pending) => pending,
            // Not added: the document is gone, or too large with the edit. Fold and retry once.
            None => {
                let mut tx = self.pool.begin().await.map_err(failed)?;
                let document = Self::lock_document(&mut tx, incident_id).await?;
                let added = match Self::fold_edit_log(&mut tx, incident_id, &document).await? {
                    true => {
                        self.add_edit(
                            &mut tx,
                            incident_id,
                            update,
                            editor,
                            mentioned_by.as_deref(),
                        )
                        .await?
                    }
                    false => None,
                };
                tx.commit().await.map_err(failed)?;
                added.ok_or(PostmortemDocumentRefusal::TooLarge)?
            }
        };

        // Folded meanwhile, without holding up the edit that found the log long.
        if self.limits.is_fold_due(count.into(), bytes.into()) {
            let store = self.clone();
            tokio::spawn(async move {
                let _ = store.compact(incident_id).await;
            });
        }
        Ok(true)
    }

    async fn write_back(
        &self,
        incident_id: &str,
    ) -> Result<PostmortemWriteBack, PostmortemDocumentRefusal> {
        let incident_id = Uuid::try_parse(incident_id).map_err(failed)?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        let document = match Self::lock_document(&mut tx, incident_id).await {
            Ok(doc) => doc,
            Err(PostmortemDocumentRefusal::NotJoined) => {
                tx.commit().await.map_err(failed)?;
                return Ok(PostmortemWriteBack::default());
            }
            Err(err) => return Err(err),
        };

        let project_id_str = document.project_id.to_string().to_ascii_lowercase();
        if !document.is_write_back_pending
            && document.pending_edit_count == 0
            && document.pending_edit_bytes == 0
        {
            tx.commit().await.map_err(failed)?;
            return Ok(PostmortemWriteBack {
                project_id: Some(project_id_str),
                is_note_written: false,
                merged_update: None,
                markdown: document.written_markdown,
            });
        }

        let incident: Option<(Uuid, Option<String>, bool, Option<String>)> =
            sqlx::query_as(READ_INCIDENT_POSTMORTEM)
                .bind(incident_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(failed)?;
        let Some((_inc_project_id, incident_note_opt, show_on_status_page, notification_status)) =
            incident
        else {
            tx.commit().await.map_err(failed)?;
            return Ok(PostmortemWriteBack {
                project_id: Some(project_id_str),
                is_note_written: false,
                merged_update: None,
                markdown: None,
            });
        };
        let incident_note = incident_note_opt.unwrap_or_default();

        let edits = Self::read_edit_log(&mut tx, incident_id).await?;
        let state = STANDARD.decode(&document.state).map_err(failed)?;
        let (edit_ids, edit_updates): (Vec<Uuid>, Vec<Vec<u8>>) = edits.into_iter().unzip();
        let current = merge_edit_log(&state, &edit_updates)?;

        let merged = merge_note_into_state(
            &current,
            document.written_markdown.as_deref(),
            &incident_note,
        )?;
        let state_for_doc = merged
            .as_ref()
            .map_or(current.as_slice(), |m| m.state.as_slice());
        let ydoc = create_ydoc_from_state(state_for_doc)?;
        let markdown = ydoc_to_markdown(&ydoc);
        let is_note_written = markdown != incident_note;

        if is_note_written {
            sqlx::query(UPDATE_INCIDENT_POSTMORTEM_NOTE)
                .bind(incident_id)
                .bind(&markdown)
                .bind(document.last_edited_by_user_id)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;

            // A note written into a postmortem that is switched on but had nothing to show
            // publishes it: its subscribers are told, as when the API writes it
            // (`IncidentService.applyPostmortemUpdate`). A notification on its way already is
            // left to go, unless the run holding it skipped it meanwhile, as not shown yet.
            if !is_postmortem_published(show_on_status_page, &incident_note)
                && is_postmortem_published(show_on_status_page, &markdown)
            {
                let expected_status = if is_notification_on_its_way(notification_status.as_deref())
                {
                    Some("Skipped")
                } else {
                    notification_status.as_deref()
                };
                sqlx::query(QUEUE_POSTMORTEM_NOTIFICATION)
                    .bind(incident_id)
                    .bind(expected_status)
                    .bind(POSTMORTEM_QUEUED_MESSAGE)
                    .execute(&mut *tx)
                    .await
                    .map_err(failed)?;
            }
        }

        let next_started_markdown = if merged.is_some() && document.editing_started_at.is_some() {
            rebase_editing_started_markdown(
                Some(document.editing_started_markdown.as_deref().unwrap_or("")),
                document.written_markdown.as_deref(),
                &incident_note,
            )
        } else {
            document.editing_started_markdown
        };

        let compacted_state = STANDARD.encode(encode_ydoc_state(&ydoc));
        sqlx::query(WRITE_BACK_DOCUMENT)
            .bind(incident_id)
            .bind(compacted_state)
            .bind(&markdown)
            .bind(next_started_markdown)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        Self::delete_folded_edits(&mut tx, &edit_ids).await?;
        tx.commit().await.map_err(failed)?;

        Ok(PostmortemWriteBack {
            project_id: Some(project_id_str),
            is_note_written,
            merged_update: merged.and_then(|m| m.update).map(|u| STANDARD.encode(u)),
            markdown: Some(markdown),
        })
    }

    async fn settle(
        &self,
        incident_id: &str,
        idle_before: DateTime<Utc>,
    ) -> Result<PostmortemSettleResult, PostmortemDocumentRefusal> {
        let write_back = self.write_back(incident_id).await?;
        let incident_uuid = Uuid::try_parse(incident_id).map_err(failed)?;
        let closed = self
            .close_editing_session(incident_uuid, idle_before)
            .await?;

        let mut version_id = None;
        let mut feed_id = None;
        let mut mention_groups = Vec::new();

        if let Some(ref session) = closed {
            mention_groups = build_mention_dispatches(session);
            if let Some(ref notifier) = self.mention_notifier {
                for dispatch in &mention_groups {
                    // One mention group failure never stops other notifications or version/feed writes.
                    let _ = notifier.notify(dispatch).await;
                }
            }

            if session.markdown != session.markdown_before {
                let project_uuid = Uuid::try_parse(&session.project_id).map_err(failed)?;
                let last_editor = session
                    .last_edited_by_user_id
                    .as_deref()
                    .and_then(|id| Uuid::try_parse(id).ok());
                let editors_json =
                    serde_json::to_string(&session.editor_user_ids).map_err(failed)?;
                let incident_label = self.read_incident_label(incident_uuid).await;
                let feed_md = postmortem_feed_markdown(
                    self.dashboard_url.as_deref(),
                    &session.project_id,
                    &session.incident_id,
                    &incident_label,
                    &session.markdown,
                );

                // Commit the EditingSession version and its IncidentFeed entry atomically.
                let mut tx = self.pool.begin().await.map_err(failed)?;
                let vid: Uuid = sqlx::query_scalar(INSERT_POSTMORTEM_VERSION)
                    .bind(project_uuid)
                    .bind(incident_uuid)
                    .bind(&session.markdown)
                    .bind(POSTMORTEM_VERSION_KIND_EDITING_SESSION)
                    .bind(editors_json)
                    .bind(last_editor)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(failed)?;
                let fid: Uuid = sqlx::query_scalar(INSERT_INCIDENT_FEED)
                    .bind(project_uuid)
                    .bind(incident_uuid)
                    .bind(feed_md)
                    .bind(POSTMORTEM_FEED_EVENT_TYPE)
                    .bind(POSTMORTEM_FEED_COLOR)
                    .bind(last_editor)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(failed)?;
                tx.commit().await.map_err(failed)?;
                version_id = Some(vid.to_string());
                feed_id = Some(fid.to_string());
            }
        }

        Ok(PostmortemSettleResult {
            write_back,
            closed_session: closed,
            version_id,
            feed_id,
            mention_groups,
        })
    }

    async fn settle_due_documents(
        &self,
        write_back_before: DateTime<Utc>,
        idle_before: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<(String, PostmortemSettleResult)>, PostmortemDocumentRefusal> {
        let due_ids = self
            .find_documents_to_settle(write_back_before, idle_before, limit)
            .await?;
        let mut settled = Vec::new();
        for incident_id in due_ids {
            let id_str = incident_id.to_string();
            // One document that fails to settle holds up none of the others.
            if let Ok(result) = self.settle(&id_str, idle_before).await {
                settled.push((id_str, result));
            }
        }
        Ok(settled)
    }

    async fn merge_note_written_elsewhere(
        &self,
        incident_id: &str,
        note: &str,
    ) -> Result<Option<String>, PostmortemDocumentRefusal> {
        let incident_id = Uuid::try_parse(incident_id).map_err(failed)?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        let document = match Self::lock_document(&mut tx, incident_id).await {
            Ok(doc) => doc,
            Err(PostmortemDocumentRefusal::NotJoined) => {
                tx.commit().await.map_err(failed)?;
                return Ok(None);
            }
            Err(err) => return Err(err),
        };

        if document.written_markdown.as_deref().unwrap_or_default() == note {
            tx.commit().await.map_err(failed)?;
            return Ok(None);
        }

        let edits = Self::read_edit_log(&mut tx, incident_id).await?;
        let state = STANDARD.decode(&document.state).map_err(failed)?;
        let (edit_ids, edit_updates): (Vec<Uuid>, Vec<Vec<u8>>) = edits.into_iter().unzip();
        let current = merge_edit_log(&state, &edit_updates)?;

        let Some(merged) =
            merge_note_into_state(&current, document.written_markdown.as_deref(), note)?
        else {
            tx.commit().await.map_err(failed)?;
            return Ok(None);
        };

        let rebased_start = document.editing_started_at.and_then(|_| {
            rebase_editing_started_markdown(
                Some(document.editing_started_markdown.as_deref().unwrap_or("")),
                document.written_markdown.as_deref(),
                note,
            )
        });

        sqlx::query(UPDATE_MERGED_DOCUMENT)
            .bind(incident_id)
            .bind(STANDARD.encode(&merged.state))
            .bind(note)
            .bind(rebased_start)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        Self::delete_folded_edits(&mut tx, &edit_ids).await?;
        tx.commit().await.map_err(failed)?;

        Ok(merged.update.map(|u| STANDARD.encode(u)))
    }
}
