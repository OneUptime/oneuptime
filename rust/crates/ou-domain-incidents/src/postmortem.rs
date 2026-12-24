//! Public note approval workflow (`PublicNoteApprovalEngine`), feeds, and `FileOwnership`
//! attachment checks.

use crate::incidents_api::{
    TableAccess, INCIDENT_EPISODE_PUBLIC_NOTE_READ, INCIDENT_EPISODE_PUBLIC_NOTE_UPDATE,
    INCIDENT_PUBLIC_NOTE_READ, INCIDENT_PUBLIC_NOTE_UPDATE, SCHEDULED_MAINTENANCE_PUBLIC_NOTE_READ,
    SCHEDULED_MAINTENANCE_PUBLIC_NOTE_UPDATE,
};
use crate::state::{
    assert_authenticated_project_member, assert_authenticated_project_principal,
    assert_authenticated_user, assert_credential_can_write, DomainClock, DomainError, EpisodeKind,
    FeedItemRecord, FileRecord, IncidentsStore, NoteKind, NoteRecord, PrivacyScope,
    PublicNoteApprovalPolicy, PublicNoteApprovalPolicyStep, PublicNoteApprovalRequestRecord,
    PublicNoteApprovalStatus, PublicNoteApprovalStepRecord,
};
use crate::state_timeline::can_access_related_record;
use chrono::{DateTime, Utc};
use ou_db_pg::InteractionProps;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// Max length of approval comment / rejection reason text.
pub const PUBLIC_NOTE_APPROVAL_TEXT_MAX_LENGTH: usize = 2000;
/// Max notes queried in a single `approval/notes` request.
pub const PUBLIC_NOTE_APPROVAL_SUMMARY_LIMIT: usize = 100;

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
            step_id: position.step.id.clone(),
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
    /// `PublicNoteApproval.getPosition`, over the steps in their order now: the note waits for
    /// the first one that has not approved it in this round, wherever the ones that have were
    /// moved to. When every step has - one that had not was taken out - the last step is asked
    /// again, so that no change of the steps publishes a note. None without steps.
    fn of(
        steps: &'a [PublicNoteApprovalPolicyStep],
        request: Option<&PublicNoteApprovalRequestRecord>,
    ) -> Option<Self> {
        let count = steps.len();
        let approved: Vec<_> = request.into_iter().flat_map(approvals_in_round).collect();
        let mut remaining = steps
            .iter()
            .enumerate()
            .filter(|(_, step)| !approved.iter().any(|record| record.is_for(step)));
        let (index, step) = match remaining.next() {
            Some(waited_for) => waited_for,
            None => (count.checked_sub(1)?, steps.last()?),
        };
        Some(Self {
            step,
            number: index + 1,
            count,
            next: remaining.next().map(|(_, step)| step),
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

/// The approvals the note was given in this round: since it was last rejected, as a rejected
/// note is sent again as a new round (`PublicNoteApprovalWrites.forResubmission`).
fn approvals_in_round(
    request: &PublicNoteApprovalRequestRecord,
) -> impl Iterator<Item = &PublicNoteApprovalStepRecord> {
    let round_start = request
        .step_records
        .iter()
        .rposition(|record| record.status == "Rejected")
        .map_or(0, |rejection| rejection + 1);
    request
        .step_records
        .iter()
        .skip(round_start)
        .filter(|record| record.status == "Approved")
}

/// Whether the person approved a step in this round.
fn approved_in_round(request: &PublicNoteApprovalRequestRecord, user_id: &str) -> bool {
    approvals_in_round(request).any(|record| {
        record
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
    let position = StepPosition::of(steps, request).ok_or(NO_STEPS)?;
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
/// credited to the user given with it. Wired from `StateTimelineEngine::transition_state`
/// (`#14421` Finding 3).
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
