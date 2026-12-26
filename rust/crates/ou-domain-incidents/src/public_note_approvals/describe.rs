//! What people are shown of a public note's approval, and of who approves (Node's
//! `PublicNoteApprovalEngine.describeNotes` and `describePolicy`).

use super::decisions::{person, Approvers, NOT_A_PERSON};
use super::waiting::{is_approval_required, iso, Decision, NoteState, Position, Round, Step};
use super::{table_of, AskError, PublicNoteAsks};
use crate::state::DomainError;
use chrono::DateTime;
use ou_db_pg::{InteractionProps, PgRow};
use ou_notifications::public_note_approval::PublicNoteKind;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// Who is named for somebody the project no longer knows.
const NOBODY_KNOWN: &str = "A former team member";

/// A note's approval, as the Dashboard shows it (`PublicNoteApprovalNoteSummary`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NoteSummary {
    note_id: Uuid,
    state: NoteState,
    is_edit: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    submitted_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    submitted_by: Option<String>,
    /// The step it waits for, while it waits.
    #[serde(skip_serializing_if = "Option::is_none")]
    step: Option<StepSummary>,
    approvals: Vec<Given>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rejection: Option<Given>,
    can_approve: bool,
    can_reject: bool,
    /// Why the person reading may not approve it, when they may not.
    #[serde(skip_serializing_if = "Option::is_none")]
    decision_refusal: Option<String>,
}

/// An approval, with what was said to it, or a rejection, with why.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Given {
    by: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    step_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    comment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

/// The step a note waits for (`PublicNoteApprovalStepSummary`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct StepSummary {
    number: usize,
    count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    is_final: bool,
    is_asked_again: bool,
    people: Vec<String>,
    teams: Vec<String>,
    /// The project's members the step names now, and how many of them may approve this note.
    active_approver_count: usize,
    eligible_approver_count: usize,
}

/// Whether a project's public notes need approval, and who approves them
/// (`PublicNoteApprovalPolicySummary`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PolicySummary {
    is_required: bool,
    steps: Vec<PolicyStep>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PolicyStep {
    id: String,
    number: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    people: Vec<String>,
    teams: Vec<String>,
    active_approver_count: usize,
}

/// What a note that waits is waiting for, for one person (the approval inbox).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    /// Whether an edit of a published note waits, rather than the note.
    pub is_edit: bool,
    /// When it was sent: what tells this round of its approval from another. Empty when that was
    /// never written.
    pub submitted_at: String,
    pub submitted_by_user_id: Option<Uuid>,
    /// Who approved it in this round, in their order.
    pub approved_by_user_ids: Vec<Uuid>,
    pub step_id: Option<String>,
    pub step_name: Option<String>,
    /// The step's place among the project's, from 1, and how many there are; 0 without any.
    pub step_number: usize,
    pub step_count: usize,
    /// Its approval publishes the note.
    pub is_final: bool,
    /// Why the person may not approve it.
    pub refusal: Option<String>,
}

/// A note's approval, as its row says it.
struct Approval {
    state: NoteState,
    round: Option<Round>,
    created_by_user_id: Option<Uuid>,
}

impl Approval {
    fn read(row: &PgRow) -> Self {
        Self {
            state: NoteState::of_row(row),
            round: row.get("approval").and_then(Round::read),
            created_by_user_id: row
                .get("createdByUserId")
                .and_then(Value::as_str)
                .and_then(|user_id| Uuid::parse_str(user_id).ok()),
        }
    }

    /// Its round, or for a note that names none the one its author sent it in.
    fn round(&self) -> Round {
        self.round
            .clone()
            .unwrap_or_else(|| Round::starting(DateTime::UNIX_EPOCH, self.created_by_user_id))
    }
}

/// The columns [`Approval::read`] reads.
const APPROVAL_COLUMNS: [&str; 5] = [
    "_id",
    "isPublished",
    "approvalStatus",
    "approval",
    "createdByUserId",
];

impl Approvers {
    /// What the note `row` waits for, and why `user_id` may not approve it; none for a note that
    /// does not wait. `row` holds the note's `isPublished`, `approvalStatus`, `approval` and
    /// `createdByUserId`.
    pub fn standing(&self, row: &PgRow, user_id: Option<Uuid>) -> Option<Standing> {
        let approval = Approval::read(row);
        if !approval.state.is_waiting() {
            return None;
        }
        let round = approval.round();
        let position = Position::of(&self.steps, &round);
        let step = position.and_then(|position| self.steps.get(position.index));
        Some(Standing {
            is_edit: approval.state.is_published(),
            submitted_at: approval
                .round
                .as_ref()
                .map(|round| round.submitted_at.clone())
                .unwrap_or_default(),
            submitted_by_user_id: round.submitted_by_user_id,
            approved_by_user_ids: round.approvals.iter().map(|given| given.user_id).collect(),
            step_id: step.map(|step| step.id.clone()),
            step_name: step.and_then(|step| step.name.clone()),
            step_number: position.map_or(0, |position| position.index + 1),
            step_count: self.steps.len(),
            is_final: position.is_some_and(|position| position.is_final),
            refusal: self.refusal(approval.state, &round, user_id, true),
        })
    }

    /// Why `user_id` may not approve, or reject, a note in `round`.
    fn refusal(
        &self,
        state: NoteState,
        round: &Round,
        user_id: Option<Uuid>,
        is_approval: bool,
    ) -> Option<String> {
        match user_id {
            Some(user_id) => self
                .step_to_decide(state, round, user_id, is_approval)
                .err(),
            None => Some(NOT_A_PERSON.to_string()),
        }
    }

    /// The project's members `step` names now, themselves or through a team, once each:
    /// `accepted` are those of the people steps name who are members.
    fn active_on(&self, step: &Step, accepted: &HashSet<Uuid>) -> BTreeSet<Uuid> {
        let people = step
            .user_ids
            .iter()
            .filter(|user_id| accepted.contains(user_id));
        let of_teams = self
            .members
            .iter()
            .filter(|(team, _)| step.team_ids.contains(team))
            .map(|(_, user_id)| user_id);
        people.chain(of_teams).copied().collect()
    }
}

/// How the project names the people and teams a summary speaks of.
struct Names {
    people: HashMap<Uuid, String>,
    teams: HashMap<Uuid, String>,
}

impl Names {
    fn person(&self, user_id: Uuid) -> String {
        self.people
            .get(&user_id)
            .map_or(NOBODY_KNOWN, String::as_str)
            .to_string()
    }

    /// Whom `step` names; nobody the project no longer knows.
    fn people_on(&self, step: &Step) -> Vec<String> {
        let named = step.user_ids.iter().filter_map(|id| self.people.get(id));
        named.cloned().collect()
    }

    fn teams_on(&self, step: &Step) -> Vec<String> {
        let named = step.team_ids.iter().filter_map(|id| self.teams.get(id));
        named.cloned().collect()
    }

    fn approval(&self, given: &Decision) -> Given {
        Given {
            by: self.person(given.user_id),
            at: given.at.map(iso),
            step_name: given.step_name.clone(),
            comment: given.said.clone(),
            reason: None,
        }
    }
}

impl PublicNoteAsks {
    /// The approval of those of `note_ids` in the project that the caller may read, as they see
    /// it.
    pub(crate) async fn describe_notes(
        &self,
        kind: PublicNoteKind,
        project_id: Uuid,
        note_ids: &[Uuid],
        props: &InteractionProps,
    ) -> Result<Vec<NoteSummary>, DomainError> {
        if note_ids.is_empty() {
            return Ok(Vec::new());
        }
        let query = Map::from_iter([
            (
                "_id".to_string(),
                json!({ "_type": "Includes", "value": note_ids }),
            ),
            ("projectId".to_string(), json!(project_id)),
        ]);
        let select: Map<String, Value> = APPROVAL_COLUMNS
            .into_iter()
            .map(|column| (column.to_string(), json!(true)))
            .collect();
        let limit = u32::try_from(note_ids.len()).unwrap_or(u32::MAX);
        let found = self
            .0
            .service
            .find_by(
                table_of(kind)?,
                query,
                Some(&select),
                None,
                0,
                limit,
                props,
                false,
            )
            .await?;
        let approvers = self.approvers(kind, project_id).await?;
        let notes: Vec<(Uuid, Approval)> = found
            .rows
            .iter()
            .filter_map(|row| {
                let id = Uuid::parse_str(row.get("_id")?.as_str()?).ok()?;
                Some((id, Approval::read(row)))
            })
            .collect();
        let of_rounds: Vec<Uuid> = notes
            .iter()
            .filter_map(|(_, approval)| approval.round.as_ref())
            .flat_map(|round| {
                let decided = round.approvals.iter().chain(&round.rejection);
                decided
                    .map(|given| given.user_id)
                    .chain(round.submitted_by_user_id)
            })
            .collect();
        let names = self.names(project_id, &approvers.steps, &of_rounds).await?;
        let accepted = self.accepted(project_id, &approvers.steps).await?;
        let reader = person(props);
        Ok(notes
            .into_iter()
            .map(|(id, approval)| summary(id, &approval, &approvers, &names, &accepted, reader))
            .collect())
    }

    /// Whether the project's notes of `kind` need approval, and who approves them.
    pub(crate) async fn describe_policy(
        &self,
        kind: PublicNoteKind,
        project_id: Uuid,
    ) -> Result<PolicySummary, DomainError> {
        let approvers = self.approvers(kind, project_id).await?;
        let steps = &approvers.steps;
        let names = self.names(project_id, steps, &[]).await?;
        let accepted = self.accepted(project_id, steps).await?;
        Ok(PolicySummary {
            is_required: is_approval_required(&self.0.service, kind, &project_id.to_string())
                .await?,
            steps: steps
                .iter()
                .enumerate()
                .map(|(index, step)| PolicyStep {
                    id: step.id.clone(),
                    number: index + 1,
                    name: step.name.clone(),
                    people: names.people_on(step),
                    teams: names.teams_on(step),
                    active_approver_count: approvers.active_on(step, &accepted).len(),
                })
                .collect(),
        })
    }

    /// The names of whom `steps` name, and of `others`.
    async fn names(
        &self,
        project_id: Uuid,
        steps: &[Step],
        others: &[Uuid],
    ) -> Result<Names, AskError> {
        let people: BTreeSet<Uuid> = steps
            .iter()
            .flat_map(|step| step.user_ids.iter().copied())
            .chain(others.iter().copied())
            .collect();
        let people: Vec<Uuid> = people.into_iter().collect();
        let teams: Vec<Uuid> = steps
            .iter()
            .flat_map(|step| step.team_ids.iter().copied())
            .collect();
        Ok(Names {
            people: self.names_in_project(project_id, &people).await?,
            teams: self.team_names(&teams).await?,
        })
    }

    /// Those of the people `steps` name who are members of the project, not only invited.
    async fn accepted(&self, project_id: Uuid, steps: &[Step]) -> Result<HashSet<Uuid>, AskError> {
        let named: Vec<Uuid> = steps
            .iter()
            .flat_map(|step| step.user_ids.iter().copied())
            .collect();
        let accepted: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "userId" FROM "TeamMember"
               WHERE "projectId" = $1 AND "userId" = ANY($2)
                 AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&named)
        .fetch_all(&self.0.pool)
        .await?;
        Ok(accepted.into_iter().collect())
    }
}

fn summary(
    note_id: Uuid,
    approval: &Approval,
    approvers: &Approvers,
    names: &Names,
    accepted: &HashSet<Uuid>,
    reader: Option<Uuid>,
) -> NoteSummary {
    let sent = approval.round.as_ref();
    let mut summary = NoteSummary {
        note_id,
        state: approval.state,
        is_edit: approval.state.is_published() || sent.is_some_and(|round| round.is_edit),
        submitted_at: sent.map(|round| round.submitted_at.clone()),
        submitted_by: sent
            .and_then(|round| round.submitted_by_user_id)
            .map(|user_id| names.person(user_id)),
        step: None,
        approvals: sent
            .into_iter()
            .flat_map(|round| &round.approvals)
            .map(|given| names.approval(given))
            .collect(),
        rejection: sent
            .and_then(|round| round.rejection.as_ref())
            .map(|given| Given {
                reason: Some(given.said.clone().unwrap_or_default()),
                comment: None,
                ..names.approval(given)
            }),
        can_approve: false,
        can_reject: false,
        decision_refusal: None,
    };
    if !approval.state.is_waiting() {
        return summary;
    }
    let round = approval.round();
    let position = Position::of(&approvers.steps, &round);
    summary.step = position.and_then(|position| {
        let step = approvers.steps.get(position.index)?;
        let active = approvers.active_on(step, accepted);
        let eligible = active.iter().filter(|user_id| {
            round.submitted_by_user_id != Some(**user_id)
                && !round
                    .approvals
                    .iter()
                    .any(|given| given.user_id == **user_id)
        });
        Some(StepSummary {
            number: position.index + 1,
            count: approvers.steps.len(),
            name: step.name.clone(),
            is_final: position.is_final,
            is_asked_again: position.is_asked_again,
            people: names.people_on(step),
            teams: names.teams_on(step),
            eligible_approver_count: eligible.count(),
            active_approver_count: active.len(),
        })
    });
    let refusal = |is_approval| approvers.refusal(approval.state, &round, reader, is_approval);
    summary.decision_refusal = refusal(true);
    summary.can_approve = summary.decision_refusal.is_none();
    summary.can_reject = refusal(false).is_none();
    summary
}
