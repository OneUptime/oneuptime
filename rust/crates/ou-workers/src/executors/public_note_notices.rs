//! What a public note that has to be approved owes people: whoever it waits for is asked to approve
//! it, and whoever sent it hears how it was decided. Both are written down with the write of the
//! note ([`crate::owed_notices`]), and told through the server's approvals
//! ([`PublicNoteApprovals`]), which the crate that keeps the notes fills.

use crate::catalog::{DomainExecutorRegistry, JobDomain};
use crate::cron::HandlerError;
use crate::executors::support::ExecutorDeps;
use crate::owed_notices::{register_notice, Notice, Telling};
use async_trait::async_trait;
use ou_db_pg::owed_notices::OwedNotice;
use ou_notifications::public_note_approval::{PublicNoteApprovalPresses, PublicNoteKind};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The job that asks the approvers of a public note (`PublicNoteApprovalEngine.followUp`).
pub const ASK_APPROVERS_JOB_NAME: &str = "PublicNote:AskApprovers";

/// The job that tells whoever sent a public note how it was decided
/// (`PublicNoteApprovalNotifications.tellSender`).
pub const TELL_SENDER_JOB_NAME: &str = "PublicNote:TellSenderOfDecision";

/// The server's approvals of public notes, as its jobs use them.
#[async_trait]
pub trait PublicNoteApprovals: PublicNoteApprovalPresses {
    /// Asks whoever the note waits for now and was not asked about it yet, and has the messages
    /// that asked about it say what became of it.
    async fn ask_approvers(
        &self,
        note: &PublicNoteWritten,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError>;

    /// Tells whoever sent a note how it was decided.
    async fn tell_sender(
        &self,
        decided: &PublicNoteDecided,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError>;
}

/// The approval of a public note was written: it was sent for approval, decided on, edited,
/// published or withdrawn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicNoteWritten {
    /// What it is a note on.
    pub kind: PublicNoteKind,
    /// The note.
    pub note_id: Uuid,
}

impl PublicNoteWritten {
    /// The notice of this one write: each has its own, as a job that runs may have read the note
    /// before it. Nobody is asked twice by them, for whom a note asked is kept beside it.
    pub fn owed_now(&self) -> OwedNotice {
        let write = Uuid::new_v4();
        self.owed(format!("public-note-written:{}:{write}", self.note_id))
    }
}

/// A public note was approved by its last step, or rejected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicNoteDecided {
    /// What it is a note on.
    pub kind: PublicNoteKind,
    /// The note.
    pub note_id: Uuid,
    /// When it was sent for approval, which names the round it was decided in.
    pub submitted_at: String,
    /// Who sent it.
    pub sender: Uuid,
    /// Who decided it.
    pub decided_by: Uuid,
    /// Why it was rejected; none when it was approved.
    pub rejected_because: Option<String>,
    /// Whether it was an edit of a published note.
    pub is_edit: bool,
    /// The text that was decided on.
    pub text: String,
}

#[async_trait]
impl Notice for PublicNoteWritten {
    const JOB: &'static str = ASK_APPROVERS_JOB_NAME;
    const DOMAIN: JobDomain = JobDomain::Incident;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        approvals_of(deps)?.ask_approvers(self, telling).await
    }
}

#[async_trait]
impl Notice for PublicNoteDecided {
    const JOB: &'static str = TELL_SENDER_JOB_NAME;
    const DOMAIN: JobDomain = JobDomain::Incident;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        approvals_of(deps)?.tell_sender(self, telling).await
    }
}

fn approvals_of(deps: &ExecutorDeps) -> Result<&dyn PublicNoteApprovals, HandlerError> {
    (deps.public_note_approvals.as_deref()).ok_or_else(|| {
        HandlerError::Failed(
            "nothing here approves public notes, so nobody was asked or told".to_string(),
        )
    })
}

/// Registers both.
pub(crate) fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    register_notice::<PublicNoteWritten>(registry, deps);
    register_notice::<PublicNoteDecided>(registry, deps);
}
