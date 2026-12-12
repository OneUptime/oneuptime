//! Collaborative postmortem CRDT edit log & compaction engine (`PostmortemDocumentEngine`),
//! public note approval workflow (`PublicNoteApprovalEngine`), feeds, and `FileOwnership`
//! attachment checks.

use crate::state::{
    assert_authenticated_project_member, assert_authenticated_project_principal,
    assert_authenticated_user, holds_any_permission, DomainClock, DomainError, FeedItemRecord,
    FileRecord, IncidentsStore, NoteKind, NoteRecord, PublicNoteApprovalPolicy,
    PublicNoteApprovalRequestRecord, PublicNoteApprovalStatus, PublicNoteApprovalStepRecord,
    WriteSource,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::InteractionProps;
use parking_lot::{Mutex as SyncMutex, RwLock};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use tokio::sync::Mutex as AsyncMutex;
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
    /// Content hashes of already-applied updates for idempotent deduplication.
    pub seen_update_digests: HashSet<String>,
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
    /// Markdown written back.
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

/// Collaborative postmortem document engine with row locking, deterministic compaction
/// (`1000` edits or `2 MiB`), `WriteSource::PostmortemEditor` write-back, and single-feed
/// session closing.
pub struct PostmortemDocumentEngine {
    store: Arc<dyn IncidentsStore>,
    clock: Arc<dyn DomainClock>,
    row_locks: SyncMutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    docs: RwLock<HashMap<String, PostmortemDocumentState>>,
}

impl fmt::Debug for PostmortemDocumentEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PostmortemDocumentEngine")
            .field("open_docs", &self.docs.read().len())
            .finish()
    }
}

impl PostmortemDocumentEngine {
    /// Creates a new `PostmortemDocumentEngine`.
    pub fn new(store: Arc<dyn IncidentsStore>, clock: Arc<dyn DomainClock>) -> Self {
        Self {
            store,
            clock,
            row_locks: SyncMutex::new(HashMap::new()),
            docs: RwLock::new(HashMap::new()),
        }
    }

    fn row_lock(&self, incident_id: &str) -> Arc<AsyncMutex<()>> {
        let mut guard = self.row_locks.lock();
        Arc::clone(
            guard
                .entry(incident_id.to_lowercase())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    /// Reads the current snapshot of a document (if opened).
    pub fn get_document(&self, incident_id: &str) -> Option<PostmortemDocumentState> {
        self.docs.read().get(&incident_id.to_lowercase()).cloned()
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
        let lock = self.row_lock(incident_id);
        let _guard = lock.lock().await;

        let key = incident.id.to_lowercase();
        let mut docs = self.docs.write();
        let doc = docs.entry(key).or_insert_with(|| PostmortemDocumentState {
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
            seen_update_digests: HashSet::new(),
            version: 1,
        });

        let mut merged_external_note = false;
        if doc.written_markdown.as_deref().unwrap_or("") != incident.postmortem_note {
            // Fold pending edits first, then merge external note.
            Self::fold_log_in_place(doc);
            if doc.is_write_back_pending && doc.current_markdown != incident.postmortem_note {
                // Keep unsaved local edits alongside external text.
                doc.current_markdown = format!(
                    "{}\n\n{}",
                    incident.postmortem_note.trim_end(),
                    doc.current_markdown.trim_start()
                );
            } else {
                doc.current_markdown = incident.postmortem_note.clone();
            }
            doc.state = doc.current_markdown.as_bytes().to_vec();
            doc.written_markdown = Some(incident.postmortem_note.clone());
            if doc.editing_started_markdown.is_some() {
                doc.editing_started_markdown = Some(incident.postmortem_note.clone());
            }
            doc.version += 1;
            merged_external_note = true;
        }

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

    /// Appends one CRDT update to the incident's edit log without rewriting the base state
    /// until compaction (`1000` edits or `2 MiB`) or write-back.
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
        // Ensure document exists before locking for edit.
        if self.get_document(incident_id).is_none()
            && self.open_document(incident_id).await?.is_none()
        {
            return Err(DomainError::NotFound("Incident not found.".to_string()));
        }

        let lock = self.row_lock(incident_id);
        let _guard = lock.lock().await;
        let now = self.clock.now();

        let key = incident_id.to_lowercase();
        let mut docs = self.docs.write();
        let doc = docs
            .get_mut(&key)
            .ok_or_else(|| DomainError::NotFound("Postmortem document not found.".to_string()))?;

        // Deduplicate identical update payloads.
        let digest = hex::encode(Sha256::digest(&update_bytes));
        if !doc.seen_update_digests.insert(digest) {
            return Ok(KeptPostmortemEdit {
                is_changed: false,
                is_fold_due: Self::is_fold_due(doc.pending_edit_count, doc.pending_edit_bytes),
            });
        }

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
        let lock = self.row_lock(incident_id);
        let _guard = lock.lock().await;

        let mut docs = self.docs.write();
        let doc = docs
            .get_mut(&incident_id.to_lowercase())
            .ok_or_else(|| DomainError::NotFound("Postmortem document not found.".to_string()))?;
        Ok(Self::fold_log_in_place(doc))
    }

    /// Writes settled markdown back to `Incident.postmortemNote` under
    /// `WriteSource::PostmortemEditor`, folding the edit log under the row lock.
    pub async fn write_back(
        &self,
        incident_id: &str,
    ) -> Result<PostmortemWriteBackResult, DomainError> {
        let lock = self.row_lock(incident_id);
        let _guard = lock.lock().await;

        let markdown = {
            let mut docs = self.docs.write();
            let doc = docs.get_mut(&incident_id.to_lowercase()).ok_or_else(|| {
                DomainError::NotFound("Postmortem document not found.".to_string())
            })?;
            Self::fold_log_in_place(doc);
            if !doc.is_write_back_pending {
                return Ok(PostmortemWriteBackResult {
                    is_note_written: false,
                    write_source: WriteSource::PostmortemEditor,
                    markdown: doc.current_markdown.clone(),
                });
            }
            doc.current_markdown.clone()
        };

        let mut incident = self
            .store
            .get_incident(incident_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Incident not found.".to_string()))?;
        incident.postmortem_note = markdown.clone();
        self.store.upsert_incident(incident).await?;

        let mut docs = self.docs.write();
        if let Some(doc) = docs.get_mut(&incident_id.to_lowercase()) {
            doc.written_markdown = Some(markdown.clone());
            doc.is_write_back_pending = false;
            doc.version += 1;
        }

        Ok(PostmortemWriteBackResult {
            is_note_written: true,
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

        let lock = self.row_lock(incident_id);
        let _guard = lock.lock().await;

        let closed = {
            let mut docs = self.docs.write();
            let Some(doc) = docs.get_mut(&incident_id.to_lowercase()) else {
                return Ok(None);
            };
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

        let (summary, last_editor) = closed;
        if summary.feed_emitted {
            self.store
                .append_feed_items(vec![FeedItemRecord {
                    id: Uuid::new_v4().to_string(),
                    project_id: summary.project_id.clone(),
                    record_kind: "Incident".to_string(),
                    record_id: summary.incident_id.clone(),
                    feed_info_in_markdown: "Postmortem note was updated.".to_string(),
                    user_id: last_editor,
                    event_type: "PostmortemUpdated".to_string(),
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

    /// Approves or rejects a pending public note (human signed-in approvers only).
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

        let mut note = self
            .store
            .get_note(note_kind, note_id)
            .await?
            .filter(|n| n.project_id.eq_ignore_ascii_case(&project_id))
            .ok_or_else(|| DomainError::NotFound("Public note not found.".to_string()))?;

        let policy = self
            .store
            .get_approval_policy(&project_id, note_kind)
            .await?
            .filter(|p| p.is_enabled && !p.steps.is_empty())
            .ok_or_else(|| {
                DomainError::BadData(
                    "Public note approval is not enabled for this project.".to_string(),
                )
            })?;

        let mut request = self
            .store
            .get_approval_request(note_kind, note_id)
            .await?
            .ok_or_else(|| {
                DomainError::BadData("This note is not awaiting approval.".to_string())
            })?;

        if request.status != PublicNoteApprovalStatus::PendingApproval {
            return Err(DomainError::BadData(
                "This note is no longer waiting for approval.".to_string(),
            ));
        }

        let current_step = policy
            .steps
            .iter()
            .find(|s| s.order == request.current_step_order)
            .ok_or_else(|| DomainError::BadData("Approval step not found.".to_string()))?;

        let is_named_approver = props.is_master_admin
            || current_step
                .approver_user_ids
                .iter()
                .any(|u| u.eq_ignore_ascii_case(&user_id))
            || caller_team_ids.iter().any(|t| {
                current_step
                    .approver_team_ids
                    .iter()
                    .any(|at| at.eq_ignore_ascii_case(t))
            });

        if !is_named_approver {
            return Err(DomainError::NotAuthorized(
                "You are not an approver for this step.".to_string(),
            ));
        }

        let trimmed_text = text
            .trim()
            .chars()
            .take(PUBLIC_NOTE_APPROVAL_TEXT_MAX_LENGTH)
            .collect::<String>();
        if !approve && trimmed_text.is_empty() {
            return Err(DomainError::BadData(
                "Give a reason when rejecting a public note.".to_string(),
            ));
        }

        let now = self.clock.now();
        let step_record = PublicNoteApprovalStepRecord {
            order: current_step.order,
            status: if approve { "Approved" } else { "Rejected" }.to_string(),
            decided_by_user_id: Some(user_id),
            text: if trimmed_text.is_empty() {
                None
            } else {
                Some(trimmed_text)
            },
            decided_at: Some(now),
        };
        request.step_records.push(step_record);

        if approve {
            let next_step = policy
                .steps
                .iter()
                .filter(|s| s.order > current_step.order)
                .min_by_key(|s| s.order);
            if let Some(next) = next_step {
                request.current_step_order = next.order;
            } else {
                request.status = PublicNoteApprovalStatus::Approved;
                if let Some(pending_edit) = note.pending_edit_note.take() {
                    note.note = pending_edit;
                }
                note.is_published = true;
                self.store.upsert_note(note.clone()).await?;
            }
        } else {
            request.status = PublicNoteApprovalStatus::Rejected;
        }

        self.store.upsert_approval_request(request.clone()).await?;

        Ok(PublicNoteApprovalOutcome::of(&note, &request))
    }

    /// Resubmits a rejected public note back to step 1 (`PendingApproval`).
    pub async fn resubmit(
        &self,
        note_kind: NoteKind,
        note_id: &str,
        props: &InteractionProps,
    ) -> Result<PublicNoteApprovalOutcome, DomainError> {
        let project_id = assert_authenticated_project_principal(props)?;
        let note = self
            .store
            .get_note(note_kind, note_id)
            .await?
            .filter(|n| n.project_id.eq_ignore_ascii_case(&project_id))
            .ok_or_else(|| DomainError::NotFound("Public note not found.".to_string()))?;

        let policy = self
            .store
            .get_approval_policy(&project_id, note_kind)
            .await?
            .filter(|p| p.is_enabled && !p.steps.is_empty())
            .ok_or_else(|| {
                DomainError::BadData(
                    "Public note approval is not enabled for this project.".to_string(),
                )
            })?;

        let mut request = self
            .store
            .get_approval_request(note_kind, note_id)
            .await?
            .ok_or_else(|| {
                DomainError::BadData("No approval request found for this note.".to_string())
            })?;

        if request.status != PublicNoteApprovalStatus::Rejected {
            return Err(DomainError::BadData(
                "Only a rejected public note can be resubmitted.".to_string(),
            ));
        }

        let first_order = policy.steps.iter().map(|s| s.order).min().unwrap_or(1);
        request.status = PublicNoteApprovalStatus::PendingApproval;
        request.current_step_order = first_order;
        self.store.upsert_approval_request(request.clone()).await?;

        Ok(PublicNoteApprovalOutcome::of(&note, &request))
    }

    /// Discards a pending edit on an already-published public note and restores published state.
    pub async fn discard_edit(
        &self,
        note_kind: NoteKind,
        note_id: &str,
        props: &InteractionProps,
    ) -> Result<PublicNoteApprovalOutcome, DomainError> {
        let project_id = assert_authenticated_project_principal(props)?;
        let mut note = self
            .store
            .get_note(note_kind, note_id)
            .await?
            .filter(|n| n.project_id.eq_ignore_ascii_case(&project_id))
            .ok_or_else(|| DomainError::NotFound("Public note not found.".to_string()))?;

        if note.pending_edit_note.is_none() {
            return Err(DomainError::BadData(
                "This public note has no pending edit to discard.".to_string(),
            ));
        }

        note.pending_edit_note = None;
        self.store.upsert_note(note.clone()).await?;

        let mut request = self
            .store
            .get_approval_request(note_kind, note_id)
            .await?
            .unwrap_or(PublicNoteApprovalRequestRecord {
                id: Uuid::new_v4().to_string(),
                project_id,
                note_kind,
                note_id: note.id.clone(),
                status: PublicNoteApprovalStatus::Approved,
                current_step_order: 1,
                step_records: Vec::new(),
            });
        request.status = PublicNoteApprovalStatus::Approved;
        self.store.upsert_approval_request(request.clone()).await?;

        Ok(PublicNoteApprovalOutcome::of(&note, &request))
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
        let policy = self
            .store
            .get_approval_policy(&project_id, note_kind)
            .await?;

        let mut out = Vec::with_capacity(note_ids.len());
        for nid in note_ids {
            let Some(note) = self
                .store
                .get_note(note_kind, nid)
                .await?
                .filter(|n| n.project_id.eq_ignore_ascii_case(&project_id))
            else {
                continue;
            };
            let req = self.store.get_approval_request(note_kind, &note.id).await?;
            let can_decide = match (&req, &policy, props.user_id.as_deref()) {
                (Some(r), Some(pol), Some(uid))
                    if r.status == PublicNoteApprovalStatus::PendingApproval
                        && props.api_key_id.is_none() =>
                {
                    pol.steps
                        .iter()
                        .find(|s| s.order == r.current_step_order)
                        .is_some_and(|step| {
                            props.is_master_admin
                                || step
                                    .approver_user_ids
                                    .iter()
                                    .any(|u| u.eq_ignore_ascii_case(uid))
                                || caller_team_ids.iter().any(|t| {
                                    step.approver_team_ids
                                        .iter()
                                        .any(|at| at.eq_ignore_ascii_case(t))
                                })
                        })
                }
                _ => false,
            };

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
        let read_perms: &[&str] = match note_kind {
            NoteKind::IncidentPublicNote => &[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "ReadIncidentPublicNote",
                "ReadProjectIncident",
            ],
            NoteKind::IncidentEpisodePublicNote => &[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "ReadIncidentEpisodePublicNote",
                "ReadIncidentEpisode",
            ],
            NoteKind::ScheduledMaintenancePublicNote => &[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "ReadScheduledMaintenancePublicNote",
                "ReadProjectScheduledMaintenance",
            ],
            NoteKind::IncidentInternalNote | NoteKind::AlertInternalNote => {
                &["ProjectOwner", "ProjectAdmin"]
            }
        };
        if !holds_any_permission(props, &project_id, read_perms) {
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

// ============================================================================
// Feeds & FileOwnership Helpers
// ============================================================================

/// Creates batched state change feed items (`createStateChangeFeedItems`).
/// Server writes skip membership validation so former project members stay credited.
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
