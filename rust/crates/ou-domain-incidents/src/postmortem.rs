//! Collaborative postmortem CRDT edit log & compaction engine (`PostmortemDocumentEngine`),
//! public note approval workflow (`PublicNoteApprovalEngine`), feeds, and `FileOwnership`
//! attachment checks.

use crate::incidents_api::{
    TableAccess, INCIDENT_EPISODE_PUBLIC_NOTE_READ, INCIDENT_EPISODE_PUBLIC_NOTE_UPDATE,
    INCIDENT_PUBLIC_NOTE_READ, INCIDENT_PUBLIC_NOTE_UPDATE, SCHEDULED_MAINTENANCE_PUBLIC_NOTE_READ,
    SCHEDULED_MAINTENANCE_PUBLIC_NOTE_UPDATE,
};
use crate::record_locks::{RecordLockGuard, RecordLocks};
use crate::state::{
    assert_authenticated_project_member, assert_authenticated_project_principal,
    assert_authenticated_user, assert_credential_can_write, DomainClock, DomainError, EpisodeKind,
    FeedItemRecord, FileRecord, IncidentRecord, IncidentsStore, NoteKind, NoteRecord, PrivacyScope,
    PublicNoteApprovalPolicy, PublicNoteApprovalPolicyStep, PublicNoteApprovalRequestRecord,
    PublicNoteApprovalStatus, PublicNoteApprovalStepRecord, WriteSource,
};
use crate::state_timeline::can_access_related_record;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::InteractionProps;
use parking_lot::{Mutex as SyncMutex, RwLock};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Postmortem CRDT Edit Log & Compaction (`IncidentPostmortemDocumentService.ts`)
// ============================================================================

/// Compaction threshold on pending edit count (`POSTMORTEM_EDIT_LOG_FOLD_EDITS`).
pub const POSTMORTEM_EDIT_LOG_FOLD_EDITS: usize = 1000;
/// Compaction threshold on pending edit bytes (`POSTMORTEM_EDIT_LOG_FOLD_BYTES = 2 MiB`).
pub const POSTMORTEM_EDIT_LOG_FOLD_BYTES: usize = 2 * 1024 * 1024;
/// Idle duration before an editing session closes (`2 minutes`).
pub const POSTMORTEM_EDITING_SESSION_IDLE_MS: i64 = 2 * 60 * 1000;
/// Why an edit to a document nobody opened is refused (`PostmortemDocumentRefusal.NotJoined`).
pub const POSTMORTEM_NOT_JOINED: &str =
    "This postmortem is not open for editing. Reload it, then try again.";
/// The largest edit kept, in bytes (`MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES`, 4 MiB).
pub const MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES: usize = 4 * 1024 * 1024;
/// The largest a document may grow to with its edits, in bytes (`MAX_POSTMORTEM_DOCUMENT_BYTES`,
/// 16 MiB).
pub const MAX_POSTMORTEM_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;
/// Why an edit over [`MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES`] is refused
/// (`PostmortemDocumentRefusal.TooLarge`).
pub const POSTMORTEM_EDIT_TOO_LARGE: &str =
    "This edit is too large to keep. Paste less at once, then try again.";
/// Why an edit that would take the document over [`MAX_POSTMORTEM_DOCUMENT_BYTES`] is refused
/// (`PostmortemDocumentRefusal.TooLarge`).
pub const POSTMORTEM_DOCUMENT_TOO_LARGE: &str = "This postmortem is too large to keep editing. Remove some of it, or move long logs to attachments.";
/// How many of the latest edits a document tells again by their bytes: as many as its log
/// holds before it is due to be folded.
pub const POSTMORTEM_SEEN_UPDATES_KEPT: usize = POSTMORTEM_EDIT_LOG_FOLD_EDITS;
/// Max length of approval comment / rejection reason text.
pub const PUBLIC_NOTE_APPROVAL_TEXT_MAX_LENGTH: usize = 2000;
/// Max notes queried in a single `approval/notes` request.
pub const PUBLIC_NOTE_APPROVAL_SUMMARY_LIMIT: usize = 100;

/// One appended CRDT update in `IncidentPostmortemDocumentEdit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostmortemEditEntry {
    /// Edit UUID.
    pub id: String,
    /// Raw Yjs/CRDT update payload bytes.
    pub update_bytes: Vec<u8>,
    /// Settled markdown snapshot represented by this update (if available).
    pub markdown_snapshot: Option<String>,
    /// Editor user UUID.
    pub user_id: Option<String>,
    /// Timestamp recorded.
    pub created_at: DateTime<Utc>,
}

/// Persisted state of an incident's collaborative postmortem document.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostmortemDocumentState {
    /// Project UUID.
    pub project_id: String,
    /// Incident UUID.
    pub incident_id: String,
    /// Compacted CRDT state bytes.
    pub state: Vec<u8>,
    /// Current markdown reconstructed from state + edit log.
    pub current_markdown: String,
    /// Markdown last written back to `Incident.postmortemNote`.
    pub written_markdown: Option<String>,
    /// Whether settled edits await write-back.
    pub is_write_back_pending: bool,
    /// Timestamp of last edit.
    pub last_edited_at: Option<DateTime<Utc>>,
    /// User who made the last edit.
    pub last_edited_by_user_id: Option<String>,
    /// Editing session start timestamp.
    pub editing_started_at: Option<DateTime<Utc>>,
    /// Markdown at start of current editing session (rebased on external edits).
    pub editing_started_markdown: Option<String>,
    /// Distinct editor user IDs in current editing session.
    pub editing_user_ids: Vec<String>,
    /// Distinct mentioned user IDs in current session.
    pub mentioned_user_ids: Vec<String>,
    /// Map of `mentioned_user_id -> first_mentioner_user_id`.
    pub mentioned_by_user_ids: BTreeMap<String, String>,
    /// Pending uncompacted edit log entries.
    pub edit_log: Vec<PostmortemEditEntry>,
    /// Number of pending edits in `edit_log`.
    pub pending_edit_count: usize,
    /// Total byte length of pending edits in `edit_log`.
    pub pending_edit_bytes: usize,
    /// Content hashes of the latest [`POSTMORTEM_SEEN_UPDATES_KEPT`] updates kept, oldest
    /// first: the same update sent again is not kept twice.
    pub seen_update_digests: VecDeque<String>,
    /// Optimistic concurrency version incremented on compaction/write-back.
    pub version: u64,
}

/// Result of opening a postmortem document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedPostmortemDocument {
    /// Project UUID.
    pub project_id: String,
    /// Merged document bytes (compacted state + pending edit log).
    pub state: Vec<u8>,
    /// Current markdown.
    pub markdown: String,
    /// Whether an external note written outside the editor was merged in.
    pub merged_external_note: bool,
}

/// Outcome of appending an edit to the document's log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptPostmortemEdit {
    /// False if the update brought nothing new (idempotent replay).
    pub is_changed: bool,
    /// True once `pending_edit_count >= 1000` or `pending_edit_bytes >= 2 MiB`.
    pub is_fold_due: bool,
}

/// Outcome of writing settled markdown back to `Incident.postmortemNote`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostmortemWriteBackResult {
    /// True when `Incident.postmortemNote` was updated under `WriteSource::PostmortemEditor`.
    pub is_note_written: bool,
    /// Write source used (`WriteSource::PostmortemEditor`).
    pub write_source: WriteSource,
    /// The document's markdown, written back or not; empty when nobody opened the document.
    pub markdown: String,
}

/// Summary returned when an editing session closes and emits its single feed item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedPostmortemSession {
    /// Project UUID.
    pub project_id: String,
    /// Incident UUID.
    pub incident_id: String,
    /// Markdown before the editing session began.
    pub markdown_before: String,
    /// Markdown as the session left it.
    pub markdown_after: String,
    /// Editors credited on the single feed entry.
    pub editor_user_ids: Vec<String>,
    /// True if a single feed entry was emitted (false if edits cancelled out).
    pub feed_emitted: bool,
}

/// The live document of an incident's postmortem (`IncidentPostmortemDocumentService`), kept
/// as Node keeps it as far as that goes without Yjs: opened from the incident's note, edits
/// added to a log that is folded at `1000` edits or `2 MiB`, written back as
/// `WriteSource::PostmortemEditor`, and one feed item for an editing session that changed it.
///
/// Not a port of the service: Node's document is a Yjs document, no Yjs is ported here, and
/// nothing reaches this engine yet, for none of the realtime routes
/// (`PostmortemCollaboration`) are ported. Where that shows (follow-ups):
/// - An edit is not decoded: it brings its markdown along. Node refuses an edit it cannot
///   read (`InvalidRequest`), where an empty edit here changes nothing, and it tells an edit
///   already held by what the document holds (`isKnownToDocument`), not by its bytes; here
///   the same bytes are told only among the latest [`POSTMORTEM_SEEN_UPDATES_KEPT`] edits.
/// - A document's size is its state's and its log's bytes; Node's is its Yjs state's, which
///   a fold makes smaller, so an edit refused as too large here is not kept once folded.
/// - Node keeps a document in its table for good; here one done with (nothing to write
///   back, no session open, nobody in it for an editing session's idle time) is let go as
///   another is opened, and opened from its incident's note again the next time.
/// - A note written elsewhere is put in front of the edits not written back yet, and the
///   session's starting point moves to it; Node merges both three ways (`mergeNoteIntoState`,
///   `rebaseEditingStartedMarkdown`).
/// - `close_editing_session` writes back first, as `PostmortemCollaboration.settle` does,
///   then closes as `closeEditingSession` does; `force` closes a session that is not idle
///   yet, which Node never does.
/// - Node words the feed item through `IncidentService.writePostmortemNoteFeedItem` ("📘
///   Postmortem Note updated for" the incident, linked in the dashboard, or "cleared" when
///   the note is empty) and posts it to the incident's workspace channels; this crate knows
///   no dashboard address, so the words here are its own.
/// - Node tells the people a session mentions anew (`PostmortemMentionNotifications`), keeps
///   who the document mentioned for the next session, and keeps the session as a version
///   (`IncidentPostmortemVersionService`); here mentions are kept for the session only,
///   nobody is told and no version is kept.
pub struct PostmortemDocumentEngine {
    store: Arc<dyn IncidentsStore>,
    clock: Arc<dyn DomainClock>,
    /// Each incident's row lock, while it is held or waited for: every call that reads or
    /// changes a document holds it first.
    row_locks: RecordLocks<String>,
    /// Each document opened and not let go yet, behind its own lock: a call finds its
    /// document once and holds on to it, so a document it found cannot be missing later in
    /// the same call.
    docs: RwLock<HashMap<String, OpenPostmortemDocument>>,
}

/// A document opened, and when it was last opened.
struct OpenPostmortemDocument {
    doc: Arc<SyncMutex<PostmortemDocumentState>>,
    opened_at: DateTime<Utc>,
}

impl OpenPostmortemDocument {
    /// Whether the document is done with at `now`: nothing to write back, no editing session
    /// open, and nobody opened or edited it for an editing session's idle time.
    fn is_done_with(&self, now: DateTime<Utc>) -> bool {
        let doc = self.doc.lock();
        let last_used = doc
            .last_edited_at
            .map_or(self.opened_at, |edited_at| edited_at.max(self.opened_at));
        !doc.is_write_back_pending
            && doc.editing_started_at.is_none()
            && now >= last_used + Duration::milliseconds(POSTMORTEM_EDITING_SESSION_IDLE_MS)
    }
}

impl fmt::Debug for PostmortemDocumentEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PostmortemDocumentEngine")
            .field("open_docs", &self.docs.read().len())
            .field("row_locks", &self.row_locks.len())
            .finish()
    }
}

impl PostmortemDocumentEngine {
    /// Creates a new `PostmortemDocumentEngine`.
    pub fn new(store: Arc<dyn IncidentsStore>, clock: Arc<dyn DomainClock>) -> Self {
        Self {
            store,
            clock,
            row_locks: RecordLocks::new(),
            docs: RwLock::new(HashMap::new()),
        }
    }

    /// Waits for the incident's row lock, held until the guard is dropped.
    async fn row_lock(&self, incident_id: &str) -> RecordLockGuard<'_, String> {
        self.row_locks.lock(incident_id.to_lowercase()).await
    }

    /// The incident's document, if it was opened and not let go since.
    fn document(&self, incident_id: &str) -> Option<Arc<SyncMutex<PostmortemDocumentState>>> {
        self.docs
            .read()
            .get(&incident_id.to_lowercase())
            .map(|open| Arc::clone(&open.doc))
    }

    /// Lets go of the documents done with at `now` (see `is_done_with`), so documents do not
    /// pile up for as long as the server runs. The next to open one opens it from its
    /// incident's note again, as the first did; a page that edits one in the meantime is told
    /// it has not joined it (`NotJoined`), and joins again, as Node's pages do.
    ///
    /// A document whose row lock somebody holds or waits for is theirs, and kept. Every call
    /// that changes a document finds it under its row lock, and finds it in `docs`, which is
    /// held here: a call that takes the row lock as this runs finds the document gone.
    fn let_go_of_documents_done_with(&self, now: DateTime<Utc>) {
        self.docs.write().retain(|incident_id, open| {
            self.row_locks.is_held(incident_id) || !open.is_done_with(now)
        });
    }

    /// Reads the current snapshot of a document (if opened).
    pub fn get_document(&self, incident_id: &str) -> Option<PostmortemDocumentState> {
        self.document(incident_id).map(|doc| doc.lock().clone())
    }

    /// Opens an incident's postmortem document, seeding from `Incident.postmortemNote` on
    /// first open and merging any external note written elsewhere since last write-back.
    pub async fn open_document(
        &self,
        incident_id: &str,
    ) -> Result<Option<OpenedPostmortemDocument>, DomainError> {
        let Some(incident) = self.store.get_incident(incident_id).await? else {
            return Ok(None);
        };
        let _row = self.row_lock(incident_id).await;
        let now = self.clock.now();
        self.let_go_of_documents_done_with(now);

        let handle = {
            let mut docs = self.docs.write();
            let open =
                docs.entry(incident.id.to_lowercase())
                    .or_insert_with(|| OpenPostmortemDocument {
                        doc: Arc::new(SyncMutex::new(Self::document_of_note(&incident))),
                        opened_at: now,
                    });
            open.opened_at = now;
            Arc::clone(&open.doc)
        };
        let mut doc = handle.lock();
        let merged_external_note =
            Self::merge_note_written_elsewhere(&mut doc, &incident.postmortem_note);

        let mut merged_state = doc.state.clone();
        for entry in &doc.edit_log {
            merged_state.extend_from_slice(&entry.update_bytes);
        }

        Ok(Some(OpenedPostmortemDocument {
            project_id: doc.project_id.clone(),
            state: merged_state,
            markdown: doc.current_markdown.clone(),
            merged_external_note,
        }))
    }

    /// A document opened for the first time: the incident's note, as written back.
    fn document_of_note(incident: &IncidentRecord) -> PostmortemDocumentState {
        PostmortemDocumentState {
            project_id: incident.project_id.clone(),
            incident_id: incident.id.clone(),
            state: incident.postmortem_note.as_bytes().to_vec(),
            current_markdown: incident.postmortem_note.clone(),
            written_markdown: Some(incident.postmortem_note.clone()),
            is_write_back_pending: false,
            last_edited_at: None,
            last_edited_by_user_id: None,
            editing_started_at: None,
            editing_started_markdown: None,
            editing_user_ids: Vec::new(),
            mentioned_user_ids: Vec::new(),
            mentioned_by_user_ids: BTreeMap::new(),
            edit_log: Vec::new(),
            pending_edit_count: 0,
            pending_edit_bytes: 0,
            seen_update_digests: VecDeque::new(),
            version: 1,
        }
    }

    /// Merges a note written somewhere else since the document was last written back: the
    /// edit log folded first, then the note put in front of edits not written back yet.
    /// Whether there was such a note.
    fn merge_note_written_elsewhere(doc: &mut PostmortemDocumentState, note: &str) -> bool {
        if doc.written_markdown.as_deref().unwrap_or("") == note {
            return false;
        }
        Self::fold_log_in_place(doc);
        if doc.is_write_back_pending && doc.current_markdown != note {
            // Keep unsaved local edits alongside external text.
            doc.current_markdown = format!(
                "{}\n\n{}",
                note.trim_end(),
                doc.current_markdown.trim_start()
            );
        } else {
            doc.current_markdown = note.to_string();
        }
        doc.state = doc.current_markdown.as_bytes().to_vec();
        doc.written_markdown = Some(note.to_string());
        if doc.editing_started_markdown.is_some() {
            doc.editing_started_markdown = Some(note.to_string());
        }
        doc.version += 1;
        true
    }

    /// Appends one CRDT update to the incident's edit log without rewriting the base state
    /// until compaction (`1000` edits or `2 MiB`) or write-back.
    ///
    /// As `applyUpdate` does, refuses an edit over [`MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES`]
    /// before anything else ([`POSTMORTEM_EDIT_TOO_LARGE`]), and one that would take the
    /// document with its log over [`MAX_POSTMORTEM_DOCUMENT_BYTES`]
    /// ([`POSTMORTEM_DOCUMENT_TOO_LARGE`]), its log folded all the same.
    pub async fn apply_edit(
        &self,
        incident_id: &str,
        update_bytes: Vec<u8>,
        markdown_snapshot: Option<String>,
        user_id: Option<String>,
        mentioned_user_ids: Vec<String>,
    ) -> Result<KeptPostmortemEdit, DomainError> {
        if update_bytes.is_empty() {
            return Ok(KeptPostmortemEdit {
                is_changed: false,
                is_fold_due: false,
            });
        }
        if update_bytes.len() > MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES {
            return Err(DomainError::BadData(POSTMORTEM_EDIT_TOO_LARGE.to_string()));
        }
        let _row = self.row_lock(incident_id).await;
        let now = self.clock.now();

        // `applyUpdate` keeps edits of a document a page opened, and opens none itself.
        let handle = self
            .document(incident_id)
            .ok_or_else(|| DomainError::BadData(POSTMORTEM_NOT_JOINED.to_string()))?;
        let mut doc = handle.lock();

        // Deduplicate identical update payloads.
        let digest = hex::encode(Sha256::digest(&update_bytes));
        if doc.seen_update_digests.contains(&digest) {
            return Ok(KeptPostmortemEdit {
                is_changed: false,
                is_fold_due: Self::is_fold_due(doc.pending_edit_count, doc.pending_edit_bytes),
            });
        }

        // `addEdit` keeps the edit only while the document with its log and the edit stays
        // within the limit; otherwise `applyUpdate` folds the log, which makes room in a Yjs
        // document, and refuses the edit if there is still none. Folded here, the log's
        // bytes join the state's, so no room is made: the edit is refused, the fold kept.
        if doc.state.len() + doc.pending_edit_bytes + update_bytes.len()
            > MAX_POSTMORTEM_DOCUMENT_BYTES
        {
            Self::fold_log_in_place(&mut doc);
            return Err(DomainError::BadData(
                POSTMORTEM_DOCUMENT_TOO_LARGE.to_string(),
            ));
        }
        if doc.seen_update_digests.len() == POSTMORTEM_SEEN_UPDATES_KEPT {
            doc.seen_update_digests.pop_front();
        }
        doc.seen_update_digests.push_back(digest);

        if doc.editing_started_at.is_none() {
            doc.editing_started_at = Some(now);
            doc.editing_started_markdown = Some(doc.current_markdown.clone());
        }

        let byte_len = update_bytes.len();
        if let Some(ref md) = markdown_snapshot {
            doc.current_markdown = md.clone();
        }
        doc.edit_log.push(PostmortemEditEntry {
            id: Uuid::new_v4().to_string(),
            update_bytes,
            markdown_snapshot,
            user_id: user_id.clone(),
            created_at: now,
        });
        doc.pending_edit_count += 1;
        doc.pending_edit_bytes += byte_len;
        doc.is_write_back_pending = true;
        doc.last_edited_at = Some(now);

        if let Some(uid) = user_id {
            let lower = uid.to_lowercase();
            doc.last_edited_by_user_id = Some(lower.clone());
            if !doc.editing_user_ids.contains(&lower) {
                doc.editing_user_ids.push(lower.clone());
            }
            for mentioned in mentioned_user_ids {
                let m_lower = mentioned.to_lowercase();
                if !doc.mentioned_user_ids.contains(&m_lower) {
                    doc.mentioned_user_ids.push(m_lower.clone());
                }
                doc.mentioned_by_user_ids
                    .entry(m_lower)
                    .or_insert_with(|| lower.clone());
            }
        }

        let fold_due = Self::is_fold_due(doc.pending_edit_count, doc.pending_edit_bytes);
        Ok(KeptPostmortemEdit {
            is_changed: true,
            is_fold_due: fold_due,
        })
    }

    /// Deterministically compacts the pending edit log into `state`, clearing the edit log
    /// and incrementing `version`. Returns the number of edits folded.
    pub async fn compact(&self, incident_id: &str) -> Result<usize, DomainError> {
        let _row = self.row_lock(incident_id).await;

        // `compact`: a document nobody opened has nothing to fold.
        let Some(handle) = self.document(incident_id) else {
            return Ok(0);
        };
        let folded = Self::fold_log_in_place(&mut handle.lock());
        Ok(folded)
    }

    /// Writes settled markdown back to `Incident.postmortemNote` under
    /// `WriteSource::PostmortemEditor`, folding the edit log under the row lock.
    pub async fn write_back(
        &self,
        incident_id: &str,
    ) -> Result<PostmortemWriteBackResult, DomainError> {
        let _row = self.row_lock(incident_id).await;

        // `writeBack`: a document nobody opened has nothing to write back.
        let Some(handle) = self.document(incident_id) else {
            return Ok(PostmortemWriteBackResult {
                is_note_written: false,
                write_source: WriteSource::PostmortemEditor,
                markdown: String::new(),
            });
        };
        let is_waiting = handle.lock().is_write_back_pending;
        // Nothing waiting to be written back, or no incident left to write it to.
        let Some(mut incident) = self
            .store
            .get_incident(incident_id)
            .await?
            .filter(|_| is_waiting)
        else {
            return Ok(PostmortemWriteBackResult {
                is_note_written: false,
                write_source: WriteSource::PostmortemEditor,
                markdown: handle.lock().current_markdown.clone(),
            });
        };
        let markdown = {
            let mut doc = handle.lock();
            // A note written elsewhere since the last write-back is merged in first.
            Self::merge_note_written_elsewhere(&mut doc, &incident.postmortem_note);
            Self::fold_log_in_place(&mut doc);
            doc.current_markdown.clone()
        };
        // `writeBack` writes the incident only when the document changes its note.
        let is_note_written = incident.postmortem_note != markdown;
        if is_note_written {
            incident.postmortem_note = markdown.clone();
            self.store.upsert_incident(incident).await?;
        }

        {
            let mut doc = handle.lock();
            doc.written_markdown = Some(markdown.clone());
            doc.is_write_back_pending = false;
            doc.version += 1;
        }

        Ok(PostmortemWriteBackResult {
            is_note_written,
            write_source: WriteSource::PostmortemEditor,
            markdown,
        })
    }

    /// Closes an idle editing session (or forces close when `force = true`), flushing any
    /// pending write-back and emitting a SINGLE `IncidentFeed` entry when markdown changed.
    pub async fn close_editing_session(
        &self,
        incident_id: &str,
        force: bool,
    ) -> Result<Option<ClosedPostmortemSession>, DomainError> {
        let now = self.clock.now();
        // Ensure settled markdown is written back first.
        let _ = self.write_back(incident_id).await?;

        let _row = self.row_lock(incident_id).await;

        let Some(handle) = self.document(incident_id) else {
            return Ok(None);
        };
        let (summary, last_editor) = {
            let mut doc = handle.lock();
            if doc.editing_started_at.is_none() {
                return Ok(None);
            }
            if !force {
                let last_edit = doc.last_edited_at.unwrap_or(now);
                if now < last_edit + Duration::milliseconds(POSTMORTEM_EDITING_SESSION_IDLE_MS) {
                    return Ok(None);
                }
            }

            let markdown_before = doc.editing_started_markdown.clone().unwrap_or_default();
            let markdown_after = doc.current_markdown.clone();
            let editors = std::mem::take(&mut doc.editing_user_ids);
            let last_editor = doc.last_edited_by_user_id.clone();
            let project_id = doc.project_id.clone();
            let inc_id = doc.incident_id.clone();

            doc.editing_started_at = None;
            doc.editing_started_markdown = None;
            doc.mentioned_user_ids.clear();
            doc.mentioned_by_user_ids.clear();

            let feed_emitted = markdown_before != markdown_after;
            (
                ClosedPostmortemSession {
                    project_id,
                    incident_id: inc_id,
                    markdown_before,
                    markdown_after,
                    editor_user_ids: editors,
                    feed_emitted,
                },
                last_editor,
            )
        };

        if summary.feed_emitted {
            self.store
                .append_feed_items(vec![FeedItemRecord {
                    id: Uuid::new_v4().to_string(),
                    project_id: summary.project_id.clone(),
                    record_kind: "Incident".to_string(),
                    record_id: summary.incident_id.clone(),
                    feed_info_in_markdown: "Postmortem note was updated.".to_string(),
                    user_id: last_editor,
                    // `IncidentFeedEventType.PostmortemNote`.
                    event_type: "PostmortemNote".to_string(),
                    created_at: now,
                }])
                .await?;
        }

        Ok(Some(summary))
    }

    /// Returns whether pending edit count or bytes has reached the compaction threshold.
    pub const fn is_fold_due(pending_edit_count: usize, pending_edit_bytes: usize) -> bool {
        pending_edit_count >= POSTMORTEM_EDIT_LOG_FOLD_EDITS
            || pending_edit_bytes >= POSTMORTEM_EDIT_LOG_FOLD_BYTES
    }

    fn fold_log_in_place(doc: &mut PostmortemDocumentState) -> usize {
        let count = doc.edit_log.len();
        if count == 0 {
            return 0;
        }
        for entry in doc.edit_log.drain(..) {
            doc.state.extend_from_slice(&entry.update_bytes);
        }
        doc.pending_edit_count = 0;
        doc.pending_edit_bytes = 0;
        doc.version += 1;
        count
    }
}

// ============================================================================
// Public Note Approval Engine (`PublicNoteApprovalEngine.ts` + `Routes`)
// ============================================================================

/// Why a caller who is not a person may not decide (`PublicNoteApprovalMessages.notAPerson`).
pub(crate) const PUBLIC_NOTE_DECIDER_NOT_A_PERSON: &str =
    "Only a signed-in person can approve or reject a public note: approvers are people.";

/// Where a public note stands (`PublicNoteApprovalState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PublicNoteApprovalState {
    /// On the status page; nothing waiting.
    Published,
    /// Not published yet: it waits for an approver.
    WaitingForApproval,
    /// Not published: an approver said no.
    Rejected,
    /// Published; an edit of it waits for an approver.
    EditWaitingForApproval,
    /// Published; an edit of it was rejected.
    EditRejected,
}

impl PublicNoteApprovalState {
    /// `PublicNoteApproval.getState`, with the approval request's status standing in for the
    /// note's `approvalStatus` column (no request, no status). Only a note that is not
    /// published is held: an unpublished note that is not rejected waits.
    pub fn of(note: &NoteRecord, request: Option<&PublicNoteApprovalRequestRecord>) -> Self {
        let status = request.map(|r| r.status);
        match (note.is_published, status) {
            (false, Some(PublicNoteApprovalStatus::Rejected)) => Self::Rejected,
            (false, _) => Self::WaitingForApproval,
            (true, Some(PublicNoteApprovalStatus::PendingApproval)) => Self::EditWaitingForApproval,
            (true, Some(PublicNoteApprovalStatus::Rejected)) => Self::EditRejected,
            (true, _) => Self::Published,
        }
    }
}

/// What `approve`, `reject`, `resubmit` and `discard-edit` answer
/// (`PublicNoteApprovalOutcome`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicNoteApprovalOutcome {
    /// Target note UUID.
    pub note_id: String,
    /// Where the note stands after the action.
    pub state: PublicNoteApprovalState,
    /// Whether the note is on status pages: a published note's edit leaves it there.
    pub is_published: bool,
}

impl PublicNoteApprovalOutcome {
    fn of(note: &NoteRecord, request: &PublicNoteApprovalRequestRecord) -> Self {
        Self {
            note_id: note.id.clone(),
            state: PublicNoteApprovalState::of(note, Some(request)),
            is_published: note.is_published,
        }
    }
}

/// Summary of a note's approval status returned by `POST <base>/approval/notes`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicNoteApprovalNoteSummary {
    /// Note UUID.
    pub note_id: String,
    /// Current approval status (`None` when note does not require approval).
    pub status: Option<PublicNoteApprovalStatus>,
    /// Current step order.
    pub current_step_order: Option<u32>,
    /// Whether note is published.
    pub is_published: bool,
    /// Whether a pending edit exists on top of a published note.
    pub has_pending_edit: bool,
    /// Whether the caller can approve/reject the current step.
    pub can_caller_decide: bool,
}

/// Public note approval engine handling multi-step human-only approve/reject, resubmit,
/// discard-edit, batch status summaries, and policy inspection.
pub struct PublicNoteApprovalEngine {
    store: Arc<dyn IncidentsStore>,
    clock: Arc<dyn DomainClock>,
}

impl fmt::Debug for PublicNoteApprovalEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PublicNoteApprovalEngine").finish()
    }
}

impl PublicNoteApprovalEngine {
    /// Creates a new `PublicNoteApprovalEngine`.
    pub fn new(store: Arc<dyn IncidentsStore>, clock: Arc<dyn DomainClock>) -> Self {
        Self { store, clock }
    }

    /// `PublicNoteApprovalEngine.decide`: a signed-in person who may read the note, named on
    /// the step it waits for, approves or rejects it. The last step's approval publishes it
    /// (with its waiting edit, if any).
    pub async fn decide(
        &self,
        note_kind: NoteKind,
        note_id: &str,
        approve: bool,
        text: &str,
        props: &InteractionProps,
        caller_team_ids: &[String],
    ) -> Result<PublicNoteApprovalOutcome, DomainError> {
        let user_id = assert_authenticated_user(props, PUBLIC_NOTE_DECIDER_NOT_A_PERSON)?;
        let (project_id, _) = assert_authenticated_project_member(props)?;
        // `readNoteAsReader`: the note is read with the caller's props.
        public_note_access(note_kind)?
            .read
            .assert_held(props, &project_id, "read")?;
        let mut note = self
            .readable_note(note_kind, note_id, props, &project_id, caller_team_ids)
            .await?
            .ok_or_else(|| DomainError::NotFound("Public note not found.".to_string()))?;

        let steps = self.steps_of(&project_id, note_kind).await?;
        let request = self.store.get_approval_request(note_kind, &note.id).await?;
        let state = PublicNoteApprovalState::of(&note, request.as_ref());
        let position = decision_position(
            state,
            &note,
            request.as_ref(),
            &steps,
            &user_id,
            caller_team_ids,
            approve,
        )
        .map_err(DomainError::BadData)?;

        let text = clean_approval_text(text);
        if !approve && text.is_empty() {
            return Err(DomainError::BadData(REASON_REQUIRED.to_string()));
        }

        // A note that waits without a request was never asked about: it starts at the first step.
        let mut request = request.unwrap_or_else(|| PublicNoteApprovalRequestRecord {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.clone(),
            note_kind,
            note_id: note.id.clone(),
            status: PublicNoteApprovalStatus::PendingApproval,
            current_step_order: position.step.order,
            step_records: Vec::new(),
            submitted_by_user_id: note.created_by_user_id.clone(),
        });
        request.step_records.push(PublicNoteApprovalStepRecord {
            order: position.step.order,
            status: if approve { "Approved" } else { "Rejected" }.to_string(),
            decided_by_user_id: Some(user_id),
            text: (!text.is_empty()).then_some(text),
            decided_at: Some(self.clock.now()),
        });
        match (approve, position.next) {
            (false, _) => request.status = PublicNoteApprovalStatus::Rejected,
            (true, Some(next)) => {
                request.status = PublicNoteApprovalStatus::PendingApproval;
                request.current_step_order = next.order;
            }
            (true, None) => {
                request.status = PublicNoteApprovalStatus::Approved;
                if let Some(edit) = note.pending_edit_note.take() {
                    note.note = edit;
                }
                note.is_published = true;
                self.store.upsert_note(note.clone()).await?;
            }
        }
        self.store.upsert_approval_request(request.clone()).await?;

        Ok(PublicNoteApprovalOutcome::of(&note, &request))
    }

    /// The note in the caller's project, as they may read it: the note of an incident that is
    /// private to others is not one they may read.
    async fn readable_note(
        &self,
        note_kind: NoteKind,
        note_id: &str,
        props: &InteractionProps,
        project_id: &str,
        caller_team_ids: &[String],
    ) -> Result<Option<NoteRecord>, DomainError> {
        let note = self
            .store
            .get_note(note_kind, note_id)
            .await?
            .filter(|n| n.project_id.eq_ignore_ascii_case(project_id));
        let Some(note) = note else {
            return Ok(None);
        };
        // As its service reads it (`applyIncidentRelatedRecordPrivacyFilter`,
        // `applyIncidentEpisodeRelatedRecordPrivacyFilter`): only a note whose incident or
        // episode is there and the caller may see; one whose parent is gone, only by a caller
        // who sees every private record.
        let parent = match note_kind {
            NoteKind::IncidentPublicNote => self
                .store
                .get_incident(&note.parent_id)
                .await?
                .map(|incident| incident.privacy),
            NoteKind::IncidentEpisodePublicNote => self
                .store
                .get_episode(EpisodeKind::Incident, &note.parent_id)
                .await?
                .map(|episode| episode.privacy),
            _ => return Ok(Some(note)),
        };
        let gone = PrivacyScope {
            is_private: true,
            ..PrivacyScope::default()
        };
        let readable = can_access_related_record(
            parent.as_ref().unwrap_or(&gone),
            project_id,
            props,
            caller_team_ids,
        );
        Ok(readable.then_some(note))
    }

    /// The project's approval steps for the kind, in their order, as they are now
    /// (`PublicNoteApprovalPolicy.getSteps`), whether approval is switched on or not.
    async fn steps_of(
        &self,
        project_id: &str,
        note_kind: NoteKind,
    ) -> Result<Vec<PublicNoteApprovalPolicyStep>, DomainError> {
        let mut steps = self
            .store
            .get_approval_policy(project_id, note_kind)
            .await?
            .map(|policy| policy.steps)
            .unwrap_or_default();
        steps.sort_by_key(|step| step.order);
        Ok(steps)
    }

    /// `PublicNoteApprovalEngine.resubmit`: a rejected note, or a rejected edit, sent for
    /// approval again as it is, by someone who may edit the note. The round starts again at
    /// the first step.
    pub async fn resubmit(
        &self,
        note_kind: NoteKind,
        note_id: &str,
        props: &InteractionProps,
        caller_team_ids: &[String],
    ) -> Result<PublicNoteApprovalOutcome, DomainError> {
        let project_id = assert_authenticated_project_principal(props)?;
        let note = self
            .read_note_as_editor(note_kind, note_id, props, &project_id, caller_team_ids)
            .await?;
        let request = self.store.get_approval_request(note_kind, &note.id).await?;
        let state = PublicNoteApprovalState::of(&note, request.as_ref());
        if state == PublicNoteApprovalState::Published {
            return Err(DomainError::BadData(NOT_WAITING.to_string()));
        }
        // Once the project no longer asks for approval, Node publishes the note here instead;
        // this port does not publish a note without approval.
        let policy = self
            .store
            .get_approval_policy(&project_id, note_kind)
            .await?
            .filter(|policy| policy.is_enabled)
            .ok_or_else(|| {
                DomainError::BadData(
                    "Public note approval is not enabled for this project.".to_string(),
                )
            })?;
        let mut request = request
            .filter(|_| {
                matches!(
                    state,
                    PublicNoteApprovalState::Rejected | PublicNoteApprovalState::EditRejected
                )
            })
            .ok_or_else(|| DomainError::BadData(STILL_WAITING.to_string()))?;

        request.status = PublicNoteApprovalStatus::PendingApproval;
        request.current_step_order = policy.steps.iter().map(|s| s.order).min().unwrap_or(0);
        // Whoever sends it again sent this round (`startRound`): someone else decides it.
        request.submitted_by_user_id = props.user_id.clone();
        self.store.upsert_approval_request(request.clone()).await?;

        Ok(PublicNoteApprovalOutcome::of(&note, &request))
    }

    /// `PublicNoteApprovalEngine.discardEdit`: a waiting or rejected edit of a published note
    /// dropped by someone who may edit the note; status pages keep the note as it was
    /// approved.
    pub async fn discard_edit(
        &self,
        note_kind: NoteKind,
        note_id: &str,
        props: &InteractionProps,
        caller_team_ids: &[String],
    ) -> Result<PublicNoteApprovalOutcome, DomainError> {
        let project_id = assert_authenticated_project_principal(props)?;
        let mut note = self
            .read_note_as_editor(note_kind, note_id, props, &project_id, caller_team_ids)
            .await?;
        let request = self.store.get_approval_request(note_kind, &note.id).await?;
        let state = PublicNoteApprovalState::of(&note, request.as_ref());
        let mut request = request
            .filter(|_| {
                matches!(
                    state,
                    PublicNoteApprovalState::EditWaitingForApproval
                        | PublicNoteApprovalState::EditRejected
                )
            })
            .ok_or_else(|| DomainError::BadData(NO_EDIT_WAITING.to_string()))?;

        note.pending_edit_note = None;
        self.store.upsert_note(note.clone()).await?;
        request.status = PublicNoteApprovalStatus::Approved;
        self.store.upsert_approval_request(request.clone()).await?;

        Ok(PublicNoteApprovalOutcome::of(&note, &request))
    }

    /// `readNoteAsEditor`: the note as the caller may edit it, else refused as an update is -
    /// a read-only credential, then a caller without an update permission on the kind of
    /// note, then `getUnwrittenByIdError`'s "Incident Public Note not found." for a note they
    /// cannot see.
    async fn read_note_as_editor(
        &self,
        note_kind: NoteKind,
        note_id: &str,
        props: &InteractionProps,
        project_id: &str,
        caller_team_ids: &[String],
    ) -> Result<NoteRecord, DomainError> {
        let access = public_note_access(note_kind)?;
        assert_credential_can_write(props)?;
        access.update.assert_held(props, project_id, "update")?;
        self.readable_note(note_kind, note_id, props, project_id, caller_team_ids)
            .await?
            .ok_or_else(|| DomainError::NotFound(format!("{} not found.", access.singular_name)))
    }

    /// Batch status lookup for `POST <base>/approval/notes` (max 100 note IDs).
    pub async fn describe_notes(
        &self,
        note_kind: NoteKind,
        note_ids: &[String],
        props: &InteractionProps,
        caller_team_ids: &[String],
    ) -> Result<Vec<PublicNoteApprovalNoteSummary>, DomainError> {
        let project_id = assert_authenticated_project_principal(props)?;
        let access = public_note_access(note_kind)?;
        if note_ids.is_empty() {
            return Ok(Vec::new());
        }
        // The notes are read with the caller's props: only those they may read.
        access.read.assert_held(props, &project_id, "read")?;
        let steps = self.steps_of(&project_id, note_kind).await?;
        // Node's `canApprove`: whether `decide` would take this caller's approval now.
        let decider = assert_authenticated_user(props, PUBLIC_NOTE_DECIDER_NOT_A_PERSON).ok();

        let mut out = Vec::with_capacity(note_ids.len());
        for nid in note_ids {
            let Some(note) = self
                .readable_note(note_kind, nid, props, &project_id, caller_team_ids)
                .await?
            else {
                continue;
            };
            let req = self.store.get_approval_request(note_kind, &note.id).await?;
            let state = PublicNoteApprovalState::of(&note, req.as_ref());
            let can_decide = decider.as_deref().is_some_and(|user_id| {
                decision_position(
                    state,
                    &note,
                    req.as_ref(),
                    &steps,
                    user_id,
                    caller_team_ids,
                    true,
                )
                .is_ok()
            });

            out.push(PublicNoteApprovalNoteSummary {
                note_id: note.id,
                status: req.as_ref().map(|r| r.status),
                current_step_order: req.as_ref().map(|r| r.current_step_order),
                is_published: note.is_published,
                has_pending_edit: note.pending_edit_note.is_some(),
                can_caller_decide: can_decide,
            });
        }
        Ok(out)
    }

    /// Reads the approval policy for `(project_id, note_kind)` (`POST <base>/approval/policy`).
    pub async fn describe_policy(
        &self,
        note_kind: NoteKind,
        props: &InteractionProps,
    ) -> Result<PublicNoteApprovalPolicy, DomainError> {
        let project_id = assert_authenticated_project_principal(props)?;
        // Who approves is told to those who read the notes they approve
        // (`CommonAPI.assertPermittedInProject` with the model's read permissions).
        if !public_note_access(note_kind)?
            .read
            .is_held(props, &project_id)
        {
            return Err(DomainError::NotAuthorized(
                "Reading who approves public notes takes a role that can read them.".to_string(),
            ));
        }

        Ok(self
            .store
            .get_approval_policy(&project_id, note_kind)
            .await?
            .unwrap_or(PublicNoteApprovalPolicy {
                project_id,
                is_enabled: false,
                steps: Vec::new(),
            }))
    }
}

/// `PublicNoteApprovalMessages`: why a decision is refused.
const NOT_WAITING: &str = "This public note is not waiting for approval.";
const NO_STEPS: &str = "Nobody can approve this public note: no approvers are set up. A Project Admin can add them in Settings > Public Note Approval.";
const SENT_BY_YOU: &str =
    "You sent this public note for approval, so someone else has to approve or reject it.";
const APPROVED_EARLIER_STEP: &str =
    "You approved an earlier step of this public note, so someone else has to approve this one.";
const REASON_REQUIRED: &str = "Say why the public note is rejected: its author sees the reason.";

const STILL_WAITING: &str = "This public note is already waiting for approval.";
const NO_EDIT_WAITING: &str = "This public note has no edit waiting for approval.";

/// A kind of public note's table: who may read and update it, and its model's singular name.
#[derive(Debug)]
struct PublicNoteAccess {
    read: &'static TableAccess,
    update: &'static TableAccess,
    singular_name: &'static str,
}

const INCIDENT_PUBLIC_NOTE_ACCESS: PublicNoteAccess = PublicNoteAccess {
    read: &INCIDENT_PUBLIC_NOTE_READ,
    update: &INCIDENT_PUBLIC_NOTE_UPDATE,
    singular_name: "Incident Public Note",
};

const INCIDENT_EPISODE_PUBLIC_NOTE_ACCESS: PublicNoteAccess = PublicNoteAccess {
    read: &INCIDENT_EPISODE_PUBLIC_NOTE_READ,
    update: &INCIDENT_EPISODE_PUBLIC_NOTE_UPDATE,
    singular_name: "Incident Episode Public Note",
};

const SCHEDULED_MAINTENANCE_PUBLIC_NOTE_ACCESS: PublicNoteAccess = PublicNoteAccess {
    read: &SCHEDULED_MAINTENANCE_PUBLIC_NOTE_READ,
    update: &SCHEDULED_MAINTENANCE_PUBLIC_NOTE_UPDATE,
    singular_name: "Maintenance Event Public Note",
};

/// The table of a kind of public note. Node approves public notes only: an internal note has
/// no approval.
fn public_note_access(note_kind: NoteKind) -> Result<&'static PublicNoteAccess, DomainError> {
    match note_kind {
        NoteKind::IncidentPublicNote => Ok(&INCIDENT_PUBLIC_NOTE_ACCESS),
        NoteKind::IncidentEpisodePublicNote => Ok(&INCIDENT_EPISODE_PUBLIC_NOTE_ACCESS),
        NoteKind::ScheduledMaintenancePublicNote => Ok(&SCHEDULED_MAINTENANCE_PUBLIC_NOTE_ACCESS),
        NoteKind::IncidentInternalNote | NoteKind::AlertInternalNote => Err(DomainError::BadData(
            "Internal notes are not approved: only public notes are.".to_string(),
        )),
    }
}

/// `PublicNoteApproval.cleanText`: trimmed, and at most `PUBLIC_NOTE_APPROVAL_TEXT_MAX_LENGTH`
/// JavaScript characters (UTF-16 code units). A pair that JavaScript's `substring` would cut
/// in half at the limit is left out whole: a Rust string cannot keep half of one.
pub(crate) fn clean_approval_text(text: &str) -> String {
    let mut units = 0;
    text.trim()
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= PUBLIC_NOTE_APPROVAL_TEXT_MAX_LENGTH
        })
        .collect()
}

/// The step a waiting note waits for (`PublicNoteApprovalPosition`).
struct StepPosition<'a> {
    step: &'a PublicNoteApprovalPolicyStep,
    /// The step's place among the steps, from 1.
    number: usize,
    count: usize,
    /// The step after it; none when its approval publishes the note.
    next: Option<&'a PublicNoteApprovalPolicyStep>,
}

impl<'a> StepPosition<'a> {
    /// `PublicNoteApproval.getPosition`, over the steps in their order. The request has passed
    /// the steps before `current_step_order`, so the note waits for the first step at or after
    /// it; when that step was taken out and none follows, the last step is asked again. None
    /// without steps.
    fn of(steps: &'a [PublicNoteApprovalPolicyStep], current_step_order: u32) -> Option<Self> {
        let last = steps.last()?;
        let count = steps.len();
        let (index, step) = steps
            .iter()
            .enumerate()
            .find(|(_, step)| step.order >= current_step_order)
            .unwrap_or((count - 1, last));
        Some(Self {
            step,
            number: index + 1,
            count,
            next: steps.get(index + 1),
        })
    }

    /// `PublicNoteApproval.getStepLabel`: how a sentence names the step.
    fn label(&self) -> String {
        let name = self.step.name.trim();
        match (self.count <= 1, name.is_empty()) {
            (true, true) => "the approval step".to_string(),
            (true, false) => format!("the approval step \"{name}\""),
            (false, true) => format!("step {}", self.number),
            (false, false) => format!("step {} (\"{name}\")", self.number),
        }
    }

    /// `PublicNoteApproval.isApproverOf`: the step names the person, or a team of theirs.
    fn names(&self, user_id: &str, caller_team_ids: &[String]) -> bool {
        self.step
            .approver_user_ids
            .iter()
            .any(|u| u.eq_ignore_ascii_case(user_id))
            || self.step.approver_team_ids.iter().any(|team_id| {
                caller_team_ids
                    .iter()
                    .any(|mine| mine.eq_ignore_ascii_case(team_id))
            })
    }
}

/// Whether the person approved a step in this round: since the note was last rejected, as a
/// rejected note is sent again as a new round (`PublicNoteApprovalWrites.forResubmission`).
fn approved_in_round(request: &PublicNoteApprovalRequestRecord, user_id: &str) -> bool {
    let round_start = request
        .step_records
        .iter()
        .rposition(|record| record.status == "Rejected")
        .map_or(0, |rejection| rejection + 1);
    request.step_records.iter().skip(round_start).any(|record| {
        record.status == "Approved"
            && record
                .decided_by_user_id
                .as_deref()
                .is_some_and(|by| by.eq_ignore_ascii_case(user_id))
    })
}

/// `PublicNoteApproval.getDecisionRefusal` for a person: the step the note waits for, or why
/// they may not make this decision on it now. Either decision takes someone named on that
/// step who did not send the note for approval - its author, or who sent it again - so no
/// note reaches status pages on its sender's word alone; approving also takes someone who
/// did not approve an earlier step in this round.
fn decision_position<'a>(
    state: PublicNoteApprovalState,
    note: &NoteRecord,
    request: Option<&PublicNoteApprovalRequestRecord>,
    steps: &'a [PublicNoteApprovalPolicyStep],
    user_id: &str,
    caller_team_ids: &[String],
    approve: bool,
) -> Result<StepPosition<'a>, String> {
    if !matches!(
        state,
        PublicNoteApprovalState::WaitingForApproval
            | PublicNoteApprovalState::EditWaitingForApproval
    ) {
        return Err(NOT_WAITING.to_string());
    }
    let current_step_order = request.map_or(0, |request| request.current_step_order);
    let position = StepPosition::of(steps, current_step_order).ok_or(NO_STEPS)?;
    if !position.names(user_id, caller_team_ids) {
        return Err(format!(
            "You are not an approver of {}, which this public note is waiting for.",
            position.label()
        ));
    }
    // A note that waits without a request was sent by its author when it was written.
    let sender = match request {
        Some(request) => request.submitted_by_user_id.as_deref(),
        None => note.created_by_user_id.as_deref(),
    };
    if sender.is_some_and(|sender| sender.eq_ignore_ascii_case(user_id)) {
        return Err(SENT_BY_YOU.to_string());
    }
    if approve && request.is_some_and(|request| approved_in_round(request, user_id)) {
        return Err(APPROVED_EARLIER_STEP.to_string());
    }
    Ok(position)
}

// ============================================================================
// Feeds & FileOwnership Helpers
// ============================================================================

/// Creates batched state change feed items (`createStateChangeFeedItems`), one per record,
/// credited to the user given with it.
///
/// Not Node's: Node words each item as the incident's own state change words it
/// (`IncidentStateTimelineService.getStateChangeFeedText`, from `IncidentStatesChange`) and
/// credits nobody, for OneUptime moved the incidents. Nothing here calls this yet; it is to be
/// ported with that batched state change (a follow-up).
pub async fn create_state_change_feed_items(
    store: &dyn IncidentsStore,
    project_id: &str,
    record_kind: &str,
    entries: Vec<(String, String, Option<String>)>,
    now: DateTime<Utc>,
) -> Result<(), DomainError> {
    if entries.is_empty() {
        return Ok(());
    }
    let items = entries
        .into_iter()
        .map(|(record_id, state_name, user_id)| FeedItemRecord {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_lowercase(),
            record_kind: record_kind.to_string(),
            record_id: record_id.to_lowercase(),
            feed_info_in_markdown: format!("State changed to **{state_name}**."),
            user_id,
            event_type: "StateChanged".to_string(),
            created_at: now,
        })
        .collect();
    store.append_feed_items(items).await
}

/// Enforces `FileOwnership.findProjectAttachment`: verifies `file_id` is listed in
/// `attached_file_ids` AND that the stored file belongs to `project_id`. Masks all failures
/// as `404 Attachment not found`.
pub async fn find_project_attachment(
    store: &dyn IncidentsStore,
    attached_file_ids: &[String],
    file_id: &str,
    project_id: &str,
) -> Result<FileRecord, DomainError> {
    if !attached_file_ids
        .iter()
        .any(|id| id.eq_ignore_ascii_case(file_id))
    {
        return Err(DomainError::NotFound("Attachment not found".to_string()));
    }
    let file = store
        .get_file(file_id)
        .await?
        .filter(|f| f.project_id.eq_ignore_ascii_case(project_id))
        .ok_or_else(|| DomainError::NotFound("Attachment not found".to_string()))?;
    Ok(file)
}
