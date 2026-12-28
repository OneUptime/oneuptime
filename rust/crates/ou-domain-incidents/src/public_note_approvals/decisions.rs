//! Deciding a public note that waits for approval, sending one again and taking an edit back
//! (Node's `PublicNoteApprovalEngine`, by the rules of `PublicNoteApproval`).
//!
//! The Dashboard, the approval inbox and the buttons in the chats all decide here, so the same
//! people may decide everywhere, and the same follows. What is decided is written only while the
//! note is as it was read: of two decisions made at once one is, and whoever made the other is
//! told to look again.

use super::feed::Turn;
use super::notices::{owed_to_sender, LooksAfterNotes};
use super::waiting::{
    is_approval_required, numbered_step, Decision, Note, NoteState, Position, Round, Step,
};
use super::{table_of, writes, AskError, PublicNoteAsks};
use crate::state::{assert_authenticated_user, DomainError};
use chrono::{DateTime, Utc};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::owed_notices::OwedNotice;
use ou_db_pg::{DatabaseRequestType, InteractionProps, UpdateBy, WorkflowChange};
use ou_markdown::MarkdownText;
use ou_model_hooks::note_entries::NoteTable;
use ou_notifications::public_note_approval::{PublicNoteKind, PUBLIC_NOTE_REJECT_REASON_REQUIRED};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// Most characters of a comment or of a reason, as JavaScript counts them.
const TEXT_MAX_LENGTH: usize = 2000;

/// Why a caller who is not a person may not decide (`PublicNoteApprovalMessages.notAPerson`).
pub(crate) const NOT_A_PERSON: &str =
    "Only a signed-in person can approve or reject a public note: approvers are people.";
const NOT_WAITING: &str = "This public note is not waiting for approval.";
const NO_STEPS: &str = "Nobody can approve this public note: no approvers are set up. A Project Admin can add them in Settings > Public Note Approval.";
const SENT_BY_YOU: &str =
    "You sent this public note for approval, so someone else has to approve or reject it.";
const APPROVED_EARLIER_STEP: &str =
    "You approved an earlier step of this public note, so someone else has to approve this one.";
pub(super) const DECIDED_MEANWHILE: &str =
    "Somebody decided on this public note a moment ago. Refresh to see what they chose.";
const STILL_WAITING: &str = "This public note is already waiting for approval.";
const NO_EDIT_WAITING: &str = "This public note has no edit waiting for approval.";
const NOT_FOUND: &str = "Public note not found.";

/// What a person decides on a public note that waits for approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteDecision<'a> {
    Approve {
        /// What they say to it, if anything.
        comment: &'a str,
    },
    Reject {
        /// Why: whoever wrote the note sees it.
        reason: &'a str,
    },
}

/// Where a decision, a resubmission or a withdrawal leaves the note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicNoteApprovalOutcome {
    pub note_id: Uuid,
    pub state: NoteState,
    /// Whether the note is on status pages: a published note stays there while its edit waits.
    pub is_published: bool,
}

/// Who approves a kind of a project's public notes now: the steps in their order, and who is on
/// the teams they name.
#[derive(Debug, Clone)]
pub struct Approvers {
    pub(super) steps: Vec<Step>,
    /// Each a team and one of its members.
    pub(super) members: Vec<(Uuid, Uuid)>,
}

impl Approvers {
    /// Whether `step` names the person, themselves or through a team they are on now.
    fn are_on(&self, step: &Step, user_id: Uuid) -> bool {
        step.user_ids.contains(&user_id)
            || self
                .members
                .iter()
                .any(|(team, member)| *member == user_id && step.team_ids.contains(team))
    }

    /// The step a note in `round` waits for, which `user_id` may decide on now - else why they
    /// may not (`PublicNoteApproval.getDecisionRefusal`). Either decision takes somebody the step
    /// names who did not send the note. Approving also takes somebody who approved no earlier
    /// step of it; an earlier approver may still reject, which publishes nothing.
    pub(super) fn step_to_decide(
        &self,
        state: NoteState,
        round: &Round,
        user_id: Uuid,
        is_approval: bool,
    ) -> Result<(Position, &Step), String> {
        if !state.is_waiting() {
            return Err(NOT_WAITING.to_string());
        }
        let (position, step) = Position::of(&self.steps, round)
            .and_then(|position| Some((position, self.steps.get(position.index)?)))
            .ok_or(NO_STEPS)?;
        if !self.are_on(step, user_id) {
            let named = step.name.as_deref().map(|name| format!("\"{name}\""));
            let number = position.index + 1;
            let step = match (self.steps.len() > 1, named) {
                (true, Some(name)) => format!("step {number} ({name})"),
                (true, None) => format!("step {number}"),
                (false, Some(name)) => format!("the approval step {name}"),
                (false, None) => "the approval step".to_string(),
            };
            return Err(format!(
                "You are not an approver of {step}, which this public note is waiting for."
            ));
        }
        if round.submitted_by_user_id == Some(user_id) {
            return Err(SENT_BY_YOU.to_string());
        }
        if is_approval && round.approvals.iter().any(|given| given.user_id == user_id) {
            return Err(APPROVED_EARLIER_STEP.to_string());
        }
        Ok((position, step))
    }
}

/// `PublicNoteApproval.cleanText`: trimmed, and cut to [`TEXT_MAX_LENGTH`]. A character that
/// JavaScript counts as two and the cut would halve is left out.
fn clean(text: &str) -> String {
    let mut length = 0;
    text.trim()
        .chars()
        .take_while(|c| {
            length += c.len_utf16();
            length <= TEXT_MAX_LENGTH
        })
        .collect()
}

fn refused(message: &str) -> DomainError {
    DomainError::BadData(message.to_string())
}

fn not_found() -> DomainError {
    DomainError::NotFound(NOT_FOUND.to_string())
}

/// The person `props` are, where they are one.
pub(super) fn person(props: &InteractionProps) -> Option<Uuid> {
    let user_id = assert_authenticated_user(props, NOT_A_PERSON).ok()?;
    Uuid::parse_str(&user_id).ok()
}

/// What a decision came to.
#[derive(Debug)]
pub(super) struct Decided {
    pub(super) outcome: PublicNoteApprovalOutcome,
    /// For an approval with another step to go; none too when that cannot be read.
    pub(super) next: Option<Next>,
}

/// The step an approval was given for, and whom the note waits for since.
#[derive(Debug)]
pub(super) struct Next {
    pub(super) approved: MarkdownText,
    pub(super) waiting_for: MarkdownText,
}

impl Note {
    /// The round it is in. A note that names none was sent by whoever wrote it.
    pub(super) fn round_since(&self, now: DateTime<Utc>) -> Round {
        self.round.clone().unwrap_or_else(|| Round {
            is_edit: self.is_edit,
            ..Round::starting(now, self.created_by_user_id)
        })
    }

    fn left(&self, state: NoteState) -> PublicNoteApprovalOutcome {
        PublicNoteApprovalOutcome {
            note_id: self.id,
            state,
            is_published: state.is_published(),
        }
    }
}

impl PublicNoteAsks {
    /// Who approves the project's public notes of `kind` now.
    pub async fn approvers(
        &self,
        kind: PublicNoteKind,
        project_id: Uuid,
    ) -> Result<Approvers, DomainError> {
        let read = async {
            let steps = self.read_steps(kind, project_id).await?;
            let team_ids: Vec<Uuid> = steps
                .iter()
                .flat_map(|step| step.team_ids.iter().copied())
                .collect();
            let members = self.read_team_members(project_id, &team_ids).await?;
            Ok::<_, AskError>(Approvers { steps, members })
        };
        Ok(read.await?)
    }

    /// A person approves a waiting note, or its waiting edit, or rejects it
    /// (`PublicNoteApprovalEngine.decide`). They may who can read the note and
    /// [`Approvers::step_to_decide`] lets; the last step's approval publishes it.
    pub async fn decide(
        &self,
        kind: PublicNoteKind,
        note_id: Uuid,
        decision: NoteDecision<'_>,
        props: &InteractionProps,
    ) -> Result<PublicNoteApprovalOutcome, DomainError> {
        let decided = self.decided(kind, note_id, decision, props).await?;
        Ok(decided.outcome)
    }

    /// [`Self::decide`], and whom the note waits for next.
    pub(super) async fn decided(
        &self,
        kind: PublicNoteKind,
        note_id: Uuid,
        decision: NoteDecision<'_>,
        props: &InteractionProps,
    ) -> Result<Decided, DomainError> {
        let user_id =
            person(props).ok_or_else(|| DomainError::NotAuthorized(NOT_A_PERSON.to_string()))?;
        let note = self.note_to_read(kind, note_id, props).await?;
        let approvers = self.approvers(kind, note.project_id).await?;
        let now = Utc::now();
        let mut round = note.round_since(now);
        let (is_approval, said) = match decision {
            NoteDecision::Approve { comment } => (true, clean(comment)),
            NoteDecision::Reject { reason } => (false, clean(reason)),
        };
        let (position, step) = approvers
            .step_to_decide(note.state, &round, user_id, is_approval)
            .map_err(DomainError::BadData)?;
        if !is_approval && said.is_empty() {
            return Err(refused(PUBLIC_NOTE_REJECT_REASON_REQUIRED));
        }
        let decided = Decision {
            step_id: Some(step.id.clone()),
            step_name: step.name.clone(),
            user_id,
            at: Some(now),
            said: (!said.is_empty()).then(|| said.clone()),
        };
        if !is_approval {
            round.rejection = Some(decided);
            let owed = owed_to_sender(&note, &round, user_id, Some(&said), now);
            self.write(&note, writes::rejected(&round), owed).await?;
            self.write_turn(&note, Turn::Rejected { reason: &said }, None, props)
                .await;
            return Ok(Decided {
                outcome: note.left(if note.is_edit {
                    NoteState::EditRejected
                } else {
                    NoteState::Rejected
                }),
                next: None,
            });
        }
        round.approvals.push(decided);
        round.rejection = None;
        if position.is_final {
            round.published_at = Some(now);
            let owed = owed_to_sender(&note, &round, user_id, None, now);
            let written = writes::published(&note, Some(&round), now);
            let created = self.publish(&note, written, owed).await?;
            self.write_turn(&note, Turn::Approved, None, props).await;
            self.announce(&note, &round, created.as_ref(), props).await;
            return Ok(Decided {
                outcome: note.left(NoteState::Published),
                next: None,
            });
        }
        self.write(&note, writes::step_approved(&round), None)
            .await?;
        let count = approvers.steps.len();
        let next = match self.who_is_next(&note, &round).await {
            Ok(waiting_for) => {
                let next = Next {
                    approved: numbered_step(position.index, count, step.name.as_deref()),
                    waiting_for,
                };
                self.write_turn(&note, Turn::StepApproved(&next), None, props)
                    .await;
                Some(next)
            }
            Err(error) => {
                log(&note, &error);
                None
            }
        };
        Ok(Decided {
            outcome: note.left(note.state),
            next,
        })
    }

    /// A rejected note, or a rejected edit, sent for approval again as it is by somebody who may
    /// edit it. Once its project asks for no approval, this publishes one that waits or was
    /// rejected instead: whoever may post a note may publish it.
    pub(crate) async fn resubmit(
        &self,
        kind: PublicNoteKind,
        note_id: Uuid,
        props: &InteractionProps,
    ) -> Result<PublicNoteApprovalOutcome, DomainError> {
        let note = self.note_to_edit(kind, note_id, props).await?;
        if note.state == NoteState::Published {
            return Err(refused(NOT_WAITING));
        }
        let now = Utc::now();
        let project_id = note.project_id.to_string();
        if !is_approval_required(&self.0.service, kind, &project_id).await? {
            let written = writes::published(&note, None, now);
            let created = self.publish(&note, written, None).await?;
            self.write_turn(&note, Turn::PublishedWithoutApproval, None, props)
                .await;
            // Some of its steps may have approved it: that is not what published it.
            let unapproved = Round {
                approvals: Vec::new(),
                ..note.round_since(now)
            };
            self.announce(&note, &unapproved, created.as_ref(), props)
                .await;
            return Ok(note.left(NoteState::Published));
        }
        if !note.state.is_rejected() {
            return Err(refused(STILL_WAITING));
        }
        let sent = props
            .user_id
            .as_deref()
            .and_then(|user_id| Uuid::parse_str(user_id).ok());
        let round = note.round_since(now).sent_again(now, sent);
        self.write(&note, writes::waiting(&round), None).await?;
        self.tell_sent(kind, note_id, true, props).await;
        Ok(note.left(if note.is_edit {
            NoteState::EditWaitingForApproval
        } else {
            NoteState::WaitingForApproval
        }))
    }

    /// A waiting or rejected edit of a published note dropped by somebody who may edit the note:
    /// status pages keep the note as it was approved.
    pub(crate) async fn discard_edit(
        &self,
        kind: PublicNoteKind,
        note_id: Uuid,
        props: &InteractionProps,
    ) -> Result<PublicNoteApprovalOutcome, DomainError> {
        let note = self.note_to_edit(kind, note_id, props).await?;
        if !note.state.is_of_edit() {
            return Err(refused(NO_EDIT_WAITING));
        }
        self.write(&note, writes::dropped_edit(note.round.as_ref()), None)
            .await?;
        self.tell_edit_withdrawn(kind, note_id, props).await;
        Ok(note.left(NoteState::Published))
    }

    /// The note, where the caller may read it (`readNoteAsReader`).
    async fn note_to_read(
        &self,
        kind: PublicNoteKind,
        note_id: Uuid,
        props: &InteractionProps,
    ) -> Result<Note, DomainError> {
        self.0
            .service
            .find_one_by_id(table_of(kind)?, note_id, Some(&only_its_id()), props)
            .await?
            .ok_or_else(not_found)?;
        self.note_in_project(kind, note_id, props).await
    }

    /// The note, where the caller may edit it - else refused as an update is
    /// (`readNoteAsEditor`).
    async fn note_to_edit(
        &self,
        kind: PublicNoteKind,
        note_id: Uuid,
        props: &InteractionProps,
    ) -> Result<Note, DomainError> {
        let (service, table) = (&self.0.service, table_of(kind)?);
        let editable = service
            .find_one_updatable_by_id(table, note_id, &only_its_id(), props)
            .await?;
        if editable.is_none() {
            let update = DatabaseRequestType::Update;
            let refusal = service.get_unwritten_by_id_error(table, note_id, props, update);
            return Err(refusal.await.into());
        }
        self.note_in_project(kind, note_id, props).await
    }

    async fn note_in_project(
        &self,
        kind: PublicNoteKind,
        note_id: Uuid,
        props: &InteractionProps,
    ) -> Result<Note, DomainError> {
        let project_id = props.tenant_id.as_deref();
        self.read_note(kind, note_id)
            .await?
            .filter(|note| {
                project_id.is_none_or(|id| Uuid::parse_str(id).ok() == Some(note.project_id))
            })
            .ok_or_else(not_found)
    }

    /// [`Self::write`], for a note, or its edit, that is published. To its workflows a new note is
    /// created now: where one waits for it, the job that starts them is written with it, and what
    /// they wait for is returned.
    async fn publish(
        &self,
        note: &Note,
        written: Map<String, Value>,
        owed: Option<OwedNotice>,
    ) -> Result<Option<WorkflowChange>, DomainError> {
        let mut created = None;
        if !note.is_edit {
            let (table, project_id) = (table_of(note.kind)?, note.project_id.to_string());
            let service = &self.0.service;
            created = service
                .awaited_create(table, note.id, Some(project_id))
                .await;
        }
        let job = created.as_ref().map(WorkflowChange::job);
        self.write_with(note, written, owed, job).await?;
        Ok(created)
    }

    /// Writes the note's approval while the note is at the version it was read at. As OneUptime,
    /// with no hooks: theirs are for edits. With it goes that whoever it waits for now is to be
    /// asked, that the chat messages that asked about it are to say what became of it, and what is
    /// `owed` whoever sent it.
    async fn write(
        &self,
        note: &Note,
        written: Map<String, Value>,
        owed: Option<OwedNotice>,
    ) -> Result<(), DomainError> {
        self.write_with(note, written, owed, None).await
    }

    /// [`Self::write`], with a job that is queued as the note is written.
    async fn write_with(
        &self,
        note: &Note,
        written: Map<String, Value>,
        owed: Option<OwedNotice>,
        job: Option<JobWithRecord>,
    ) -> Result<(), DomainError> {
        let version = note.version.ok_or_else(|| refused(DECIDED_MEANWHILE))?;
        let as_it_was = Map::from_iter([
            ("_id".to_string(), json!(note.id)),
            ("version".to_string(), json!(version)),
        ]);
        let mut write = UpdateBy::new(as_it_was, written, InteractionProps::root_no_hooks());
        write.limit = 1;
        write.jobs.extend(job.map(|job| (note.id, job)));
        write.writes.push(Arc::new(LooksAfterNotes(note.kind)));
        if let Some(owed) = owed {
            write.writes.push(Arc::new(owed));
        }
        let table = table_of(note.kind)?;
        match self.0.service.update_by(table, write).await? {
            0 => Err(refused(DECIDED_MEANWHILE)),
            _ => Ok(()),
        }
    }

    /// Whom `note` waits for once `round` holds its last approval, in the feed's words.
    async fn who_is_next(&self, note: &Note, round: &Round) -> Result<MarkdownText, AskError> {
        let waiting = self.read_waiting(note.kind, note.project_id, round).await?;
        self.waiting_for(note.project_id, &waiting).await
    }

    /// What was held back while the note, or its edit, waited happens now that it is published:
    /// its entry in its record's feed and channels, with who approved it in `round`, and for a
    /// new note, `created` now, the workflows that wait for one. Its subscribers and its record's
    /// owners are told by their jobs.
    async fn announce(
        &self,
        note: &Note,
        round: &Round,
        created: Option<&WorkflowChange>,
        props: &InteractionProps,
    ) {
        let ids: Vec<Uuid> = round.approvals.iter().map(|given| given.user_id).collect();
        let approved_by: Vec<String> = match self.names_in_project(note.project_id, &ids).await {
            Ok(names) => ids.iter().filter_map(|id| names.get(id)).cloned().collect(),
            Err(error) => {
                log(note, &error);
                Vec::new()
            }
        };
        let (feeds, service) = (&self.0.feeds, &self.0.service);
        let Some(of) = NoteTable::named(note.kind.note_table()) else {
            return;
        };
        if note.is_edit {
            // Its editor's, as they sent it.
            let editor = InteractionProps {
                user_id: round
                    .submitted_by_user_id
                    .map(|user_id| user_id.to_string()),
                ..InteractionProps::default()
            };
            feeds
                .tell_note_updated(service, of, note.id, &approved_by, &editor)
                .await;
            return;
        }
        let posted = async {
            let table = table_of(note.kind)?;
            let root = InteractionProps::root();
            let row = service.find_one_by_id(table, note.id, None, &root).await?;
            if let Some(row) = &row {
                feeds
                    .tell_note_posted(service, of, row, &approved_by, props)
                    .await;
            }
            Ok::<_, AskError>(())
        };
        if let Err(error) = posted.await {
            log(note, &error);
        }
        if let Some(created) = created {
            service.start_awaited_workflows(created).await;
        }
    }
}

pub(super) fn only_its_id() -> Map<String, Value> {
    Map::from_iter([("_id".to_string(), json!(true))])
}

/// What follows a decision never undoes it: what fails is logged.
fn log(note: &Note, error: &AskError) {
    tracing::error!(project_id = %note.project_id, note_id = %note.id, %error, "Public note approval: could not tell what became of a public note");
}
