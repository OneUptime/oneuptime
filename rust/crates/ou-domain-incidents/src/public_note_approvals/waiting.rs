//! Where a public note is in its approval, as it is now: the round it is in, the step it waits
//! for and whom that step asks (Node's `PublicNoteApproval`, `PublicNoteApprovalPolicy` and
//! `PublicNoteApprovalFeed.waitingFor`).

use super::{table_named, AskError, PublicNoteAsks};
use crate::policy_runs::shift_materializer::{people_in_project, FALLBACK_USER_NAME};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_notifications::public_note_approval::PublicNoteKind;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use uuid::Uuid;

/// The record a kind of public note is on, and how it is named (`PublicNoteApprovalHost`).
pub(super) struct Host {
    /// The record's table, and the note's column that names it.
    pub(super) record_table: &'static str,
    pub(super) record_column: &'static str,
    /// The record's number: "Incident INC-42" is `label` and what these columns hold.
    number_column: &'static str,
    prefixed_number_column: &'static str,
    label: &'static str,
    /// The record without its name: "the incident".
    pub(super) noun: &'static str,
    pub(super) event_type: WorkspaceEventType,
    /// The project's switch that asks for the approval of such notes.
    switch_column: &'static str,
    /// The column that names the note where whom it asked is kept (`PublicNoteApprovalRequest`,
    /// `WorkspacePublicNoteApprovalMessage`).
    pub(super) note_column: &'static str,
}

/// What is known of a kind of public note.
pub(super) const fn host_of(kind: PublicNoteKind) -> &'static Host {
    match kind {
        PublicNoteKind::Incident => &Host {
            record_table: "Incident",
            record_column: "incidentId",
            number_column: "incidentNumber",
            prefixed_number_column: "incidentNumberWithPrefix",
            label: "Incident",
            noun: "incident",
            event_type: WorkspaceEventType::Incident,
            switch_column: "requireApprovalForIncidentPublicNotes",
            note_column: "incidentPublicNoteId",
        },
        PublicNoteKind::IncidentEpisode => &Host {
            record_table: "IncidentEpisode",
            record_column: "incidentEpisodeId",
            number_column: "episodeNumber",
            prefixed_number_column: "episodeNumberWithPrefix",
            label: "Episode",
            noun: "incident episode",
            event_type: WorkspaceEventType::IncidentEpisode,
            switch_column: "requireApprovalForIncidentPublicNotes",
            note_column: "incidentEpisodePublicNoteId",
        },
        PublicNoteKind::ScheduledMaintenance => &Host {
            record_table: "ScheduledMaintenance",
            record_column: "scheduledMaintenanceId",
            number_column: "scheduledMaintenanceNumber",
            prefixed_number_column: "scheduledMaintenanceNumberWithPrefix",
            label: "Scheduled Maintenance",
            noun: "maintenance event",
            event_type: WorkspaceEventType::ScheduledMaintenance,
            switch_column: "requireApprovalForScheduledMaintenancePublicNotes",
            note_column: "scheduledMaintenancePublicNoteId",
        },
    }
}

/// Where a public note, or its edit, is in its approval (`PublicNoteApprovalState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum NoteState {
    /// Not on status pages: it waits for an approver.
    WaitingForApproval,
    /// Not on status pages: an approver said no.
    Rejected,
    /// On status pages; an edit of it waits for an approver.
    EditWaitingForApproval,
    /// On status pages; an edit of it was rejected.
    EditRejected,
    /// On status pages, with nothing waiting.
    Published,
}

impl NoteState {
    /// Where the note `row` holds is; the row has its `isPublished` and `approvalStatus`.
    pub(crate) fn of_row(row: &PgRow) -> Self {
        Self::of(
            row.get("isPublished").and_then(Value::as_bool),
            row.get("approvalStatus").and_then(Value::as_str),
        )
    }

    /// `PublicNoteApproval.getState`.
    pub(super) fn of(is_published: Option<bool>, status: Option<&str>) -> Self {
        match (is_published, status) {
            (Some(false), Some("Rejected")) => Self::Rejected,
            (Some(false), _) => Self::WaitingForApproval,
            (_, Some("WaitingForApproval")) => Self::EditWaitingForApproval,
            (_, Some("Rejected")) => Self::EditRejected,
            _ => Self::Published,
        }
    }

    /// Whether it waits for an approver.
    pub fn is_waiting(self) -> bool {
        matches!(
            self,
            Self::WaitingForApproval | Self::EditWaitingForApproval
        )
    }

    pub(super) fn is_rejected(self) -> bool {
        matches!(self, Self::Rejected | Self::EditRejected)
    }

    /// Whether the note is on status pages, where it stays while an edit of it waits.
    pub(crate) fn is_published(self) -> bool {
        !matches!(self, Self::WaitingForApproval | Self::Rejected)
    }

    /// Whether it is an edit of a published note that waits or was rejected.
    pub(crate) fn is_of_edit(self) -> bool {
        matches!(self, Self::EditWaitingForApproval | Self::EditRejected)
    }
}

/// Who decided a step of a round, when, and what they said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Decision {
    /// The step it was decided for; an approval always names one.
    pub(super) step_id: Option<String>,
    /// What the step was called then.
    pub(super) step_name: Option<String>,
    pub(super) user_id: Uuid,
    /// None when the moment kept cannot be read.
    pub(super) at: Option<DateTime<Utc>>,
    /// What an approver said to it, or why the note was rejected.
    pub(super) said: Option<String>,
}

/// The keys an approval and a rejection keep what was said under, and the moment of one that an
/// earlier version of this server wrote for a press in a chat.
const APPROVAL_KEYS: (&str, &str) = ("comment", "approvedAt");
const REJECTION_KEYS: (&str, &str) = ("reason", "rejectedAt");

impl Decision {
    /// The decision `value` keeps.
    fn read(value: &Value, (said, at_in_chat): (&str, &str)) -> Option<Self> {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
        };
        Some(Self {
            step_id: text("stepId").map(str::to_string),
            step_name: text("stepName").map(str::to_string),
            user_id: Uuid::try_parse(text("userId")?).ok()?,
            at: text("at").or_else(|| text(at_in_chat)).and_then(moment),
            said: text(said).map(str::to_string),
        })
    }

    /// The decision as Node keeps it.
    fn to_json(&self, (said, _): (&str, &str)) -> Value {
        let at = self.at.map(iso);
        let given = [
            ("stepId", self.step_id.as_deref()),
            ("stepName", self.step_name.as_deref()),
            ("at", at.as_deref()),
            (said, self.said.as_deref()),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_string(), json!(value?))));
        let mut decision: Map<String, Value> = given.collect();
        decision.insert("userId".to_string(), json!(self.user_id));
        Value::Object(decision)
    }
}

/// The round of approval a note is in (`PublicNoteApprovalRound`): when it was sent, which tells
/// it apart from the rounds before, and what was decided since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Round {
    pub(super) submitted_at: String,
    pub(super) submitted_by_user_id: Option<Uuid>,
    /// It is of an edit of a published note.
    pub(crate) is_edit: bool,
    /// Whoever edited the note wants subscribers told of the edit once it is approved.
    pub(crate) notify_subscribers_of_edit: bool,
    /// Whoever wrote the note chose the time it shows.
    pub(crate) keep_posted_at: bool,
    pub(super) approvals: Vec<Decision>,
    pub(super) rejection: Option<Decision>,
    pub(super) published_at: Option<DateTime<Utc>>,
    /// The approval the note had before its edit was sent: `{ status, round }`, as its columns
    /// held them.
    pub(crate) before: Option<Value>,
}

impl Round {
    /// One sent `now` by `submitted_by_user_id` (`PublicNoteApproval.startRound`).
    pub(crate) fn starting(now: DateTime<Utc>, submitted_by_user_id: Option<Uuid>) -> Self {
        Self {
            submitted_at: iso(now),
            submitted_by_user_id,
            is_edit: false,
            notify_subscribers_of_edit: false,
            keep_posted_at: false,
            approvals: Vec::new(),
            rejection: None,
            published_at: None,
            before: None,
        }
    }

    /// The next one, of the note sent as it is by `submitted_by_user_id`: nothing is decided in it
    /// yet, and what was chosen for the note stands.
    pub(crate) fn sent_again(
        &self,
        now: DateTime<Utc>,
        submitted_by_user_id: Option<Uuid>,
    ) -> Self {
        Self {
            is_edit: self.is_edit,
            notify_subscribers_of_edit: self.notify_subscribers_of_edit,
            keep_posted_at: self.keep_posted_at,
            before: self.before.clone(),
            ..Self::starting(now, submitted_by_user_id)
        }
    }

    /// `PublicNoteApproval.readRound`: none for a note that was never sent for approval.
    pub(crate) fn read(value: &Value) -> Option<Self> {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
        };
        let is = |key: &str| value.get(key) == Some(&Value::Bool(true));
        Some(Self {
            submitted_at: text("submittedAt")?.to_string(),
            submitted_by_user_id: text("submittedByUserId").and_then(|id| Uuid::try_parse(id).ok()),
            is_edit: is("isEdit"),
            notify_subscribers_of_edit: is("notifySubscribersOfEdit"),
            keep_posted_at: is("keepPostedAt"),
            approvals: value
                .get("approvals")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|given| Decision::read(given, APPROVAL_KEYS))
                .filter(|given| given.step_id.is_some())
                .collect(),
            // A rejection made from a chat is written as `rejected`.
            rejection: ["rejection", "rejected"]
                .into_iter()
                .filter_map(|key| value.get(key))
                .find_map(|rejection| Decision::read(rejection, REJECTION_KEYS)),
            published_at: text("publishedAt").and_then(moment),
            before: value
                .get("before")
                .filter(|before| before.is_object())
                .cloned(),
        })
    }

    /// The round as both servers keep it (`PublicNoteApproval.toJSON`).
    pub(crate) fn to_json(&self) -> Value {
        let approvals: Vec<Value> = self
            .approvals
            .iter()
            .map(|given| given.to_json(APPROVAL_KEYS))
            .collect();
        let mut round = Map::from_iter([
            ("submittedAt".to_string(), json!(self.submitted_at)),
            ("isEdit".to_string(), json!(self.is_edit)),
            ("approvals".to_string(), Value::Array(approvals)),
        ]);
        let rejection = self.rejection.as_ref();
        for (key, value) in [
            (
                "submittedByUserId",
                self.submitted_by_user_id.map(|id| json!(id)),
            ),
            (
                "notifySubscribersOfEdit",
                (self.is_edit && self.notify_subscribers_of_edit).then_some(json!(true)),
            ),
            (
                "keepPostedAt",
                (!self.is_edit && self.keep_posted_at).then_some(json!(true)),
            ),
            (
                "rejection",
                rejection.map(|rejection| rejection.to_json(REJECTION_KEYS)),
            ),
            ("publishedAt", self.published_at.map(|at| json!(iso(at)))),
            ("before", self.before.clone()),
        ] {
            if let Some(value) = value {
                round.insert(key.to_string(), value);
            }
        }
        Value::Object(round)
    }

    /// The approval `step_id` gave in this round.
    pub(super) fn approval_of(&self, step_id: &str) -> Option<&Decision> {
        self.approvals.iter().find(|given| {
            given
                .step_id
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(step_id))
        })
    }
}

pub(super) fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn moment(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// One of the project's approval steps (`PublicNoteApprovalStepRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Step {
    pub(super) id: String,
    pub(super) name: Option<String>,
    pub(super) user_ids: Vec<Uuid>,
    pub(super) team_ids: Vec<Uuid>,
}

/// Which step a note waits for (`PublicNoteApprovalPosition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Position {
    /// The step's place among the steps, from 0.
    pub(super) index: usize,
    /// Its approval publishes the note.
    pub(super) is_final: bool,
    /// Every step approved the note already - the one it waited for was taken out - so the last
    /// one is asked again: no change of the steps ever publishes a note.
    pub(super) is_asked_again: bool,
}

impl Position {
    /// `PublicNoteApproval.getPosition`: the first step, in the order they are in now, that has
    /// not approved the note in this round. None without steps.
    pub(super) fn of(steps: &[Step], round: &Round) -> Option<Self> {
        let mut remaining = steps
            .iter()
            .enumerate()
            .filter(|(_, step)| round.approval_of(&step.id).is_none())
            .map(|(index, _)| index);
        match remaining.next() {
            Some(index) => Some(Self {
                index,
                is_final: remaining.next().is_none(),
                is_asked_again: false,
            }),
            None => Some(Self {
                index: steps.len().checked_sub(1)?,
                is_final: true,
                is_asked_again: true,
            }),
        }
    }
}

/// What a note waits for: a step of the project's as they are now, and the people it asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Waiting {
    pub(super) steps: Vec<Step>,
    pub(super) position: Option<Position>,
    /// Who is asked: the people the step names and the members of its teams, less whoever sent
    /// the note and whoever approved it already.
    pub(super) people: Vec<Uuid>,
}

impl Waiting {
    /// The step it waits for; none when the project has no steps.
    pub(super) fn step(&self) -> Option<&Step> {
        self.steps.get(self.position?.index)
    }

    /// "step 1 of 2 (Support)", a single step's name, or "the approvers".
    fn step_markdown(&self) -> MarkdownText {
        let name = self.step().and_then(|step| step.name.as_deref());
        match (self.position, name) {
            (Some(position), name) if self.steps.len() > 1 => {
                numbered_step(position.index, self.steps.len(), name)
            }
            (_, Some(name)) => FeedMarkdown::builder().text(name).build(),
            (_, None) => FeedMarkdown::as_markdown("the approvers"),
        }
    }

    /// The step as an email's details name it: "Step 1 of 2 (Support)", or "Approval" for a
    /// single step without a name.
    pub(super) fn step_label(&self) -> String {
        let name = self.step().and_then(|step| step.name.as_deref());
        match (self.position, name) {
            (Some(position), Some(name)) if self.steps.len() > 1 => {
                format!(
                    "Step {} of {} ({name})",
                    position.index + 1,
                    self.steps.len()
                )
            }
            (Some(position), None) if self.steps.len() > 1 => {
                format!("Step {} of {}", position.index + 1, self.steps.len())
            }
            (_, name) => name.unwrap_or("Approval").to_string(),
        }
    }
}

/// "step 1 of 2 (Support)" (`PublicNoteApprovalFeed.approvedStepName`), of the step at `index`
/// among `count`.
pub(super) fn numbered_step(index: usize, count: usize, name: Option<&str>) -> MarkdownText {
    let step = format!("step {} of {count}", index + 1);
    match name {
        Some(name) => FeedMarkdown::builder()
            .text(&step)
            .lit(" (")
            .text(name)
            .lit(")")
            .build(),
        None => FeedMarkdown::as_markdown(&step),
    }
}

/// `PublicNoteApproval.getPeopleToAsk`: the people `step` names, then the `members` of its
/// teams, in the teams' order - less whoever sent the note and whoever approved it in this
/// round, once each.
fn people_to_ask(step: &Step, members: &[(Uuid, Uuid)], round: &Round) -> Vec<Uuid> {
    let of_teams = step.team_ids.iter().flat_map(|team| {
        members
            .iter()
            .filter(move |(of, _)| of == team)
            .map(|(_, user)| user)
    });
    let mut people = Vec::new();
    for user in step.user_ids.iter().chain(of_teams) {
        let is_left_out = round.submitted_by_user_id == Some(*user)
            || round.approvals.iter().any(|given| given.user_id == *user);
        if !is_left_out && !people.contains(user) {
            people.push(*user);
        }
    }
    people
}

/// What a note's row said of its approval when it was read: while it still does, the note waits
/// for whom it waited then.
#[derive(Debug, Clone, Default)]
pub(super) struct ApprovalColumns {
    pub(super) is_published: Option<bool>,
    pub(super) status: Option<String>,
    pub(super) round: Option<Value>,
}

/// A public note, and where it is in its approval now.
#[derive(Debug, Clone)]
pub(super) struct Note {
    pub(super) kind: PublicNoteKind,
    pub(super) id: Uuid,
    pub(super) project_id: Uuid,
    /// The incident, episode or maintenance event it is on.
    pub(super) record_id: Uuid,
    pub(super) state: NoteState,
    pub(super) is_edit: bool,
    /// What an approver is asked about: the edit that waits, for a note that is published, else
    /// the note (`PublicNoteApprovalEngine.getTextToApprove`).
    pub(super) text: String,
    /// The edit that waits, or was rejected.
    pub(super) pending: Option<String>,
    /// Which writing of the note this is: a decision is held to it.
    pub(super) version: Option<i32>,
    pub(super) created_by_user_id: Option<Uuid>,
    pub(super) round: Option<Round>,
    /// What it waits for; none for a note that does not wait, or that names no round.
    pub(super) waiting: Option<Waiting>,
    /// What its approval was read from.
    pub(super) columns: ApprovalColumns,
}

/// The record a note is on, as the messages about it name it (`PublicNoteApprovalRecordInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Record {
    /// "Incident INC-42".
    pub(super) label: String,
    pub(super) title: String,
    /// Its public notes in the Dashboard, where a note is decided.
    pub(super) notes_url: String,
}

/// How `row` numbers a record: "INC-42", else "#42".
fn number_of(row: &PgRow, host: &Host) -> String {
    let prefixed = row
        .get(host.prefixed_number_column)
        .and_then(Value::as_str)
        .filter(|number| !number.is_empty());
    match (prefixed, row.get(host.number_column)) {
        (Some(prefixed), _) => prefixed.to_string(),
        (None, Some(Value::Number(number))) => format!("#{number}"),
        _ => String::new(),
    }
}

/// Whether the project asks for its public notes of `kind` to be approved
/// (`PublicNoteApprovalPolicy.isRequired`).
pub(crate) async fn is_approval_required(
    service: &PgService,
    kind: PublicNoteKind,
    project_id: &str,
) -> Result<bool, DbError> {
    let Ok(project_id) = Uuid::parse_str(project_id) else {
        return Ok(false);
    };
    let (projects, switch) = (table_named("Project")?, host_of(kind).switch_column);
    let select = Map::from_iter([(switch.to_string(), json!(true))]);
    let project = service
        .find_one_by_id(
            projects,
            project_id,
            Some(&select),
            &InteractionProps::root(),
        )
        .await?;
    Ok(project.is_some_and(|project| project.get(switch) == Some(&json!(true))))
}

impl PublicNoteAsks {
    /// The note as it is now; none when it is gone.
    pub(super) async fn read_note(
        &self,
        kind: PublicNoteKind,
        note_id: Uuid,
    ) -> Result<Option<Note>, AskError> {
        type NoteRow = (
            Uuid,
            Uuid,
            Option<String>,
            Option<String>,
            Option<bool>,
            Option<String>,
            Option<Value>,
            Option<i32>,
            Option<Uuid>,
        );
        let row: Option<NoteRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "projectId", "{record}", "note", "pendingNote", "isPublished",
                      "approvalStatus", "approval", "version", "createdByUserId"
               FROM "{table}"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
                 AND "projectId" IS NOT NULL AND "{record}" IS NOT NULL"#,
            record = host_of(kind).record_column,
            table = kind.note_table(),
        )))
        .bind(note_id)
        .fetch_optional(&self.0.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let (project_id, record_id, note, pending, is_published, status, approval, version, by) =
            row;
        let state = NoteState::of(is_published, status.as_deref());
        let is_edit = is_published != Some(false);
        let round = approval.as_ref().and_then(Round::read);
        let waiting = match &round {
            Some(round) if state.is_waiting() => {
                Some(self.read_waiting(kind, project_id, round).await?)
            }
            _ => None,
        };
        Ok(Some(Note {
            kind,
            id: note_id,
            project_id,
            record_id,
            state,
            is_edit,
            text: pending
                .clone()
                .filter(|text| is_edit && !text.is_empty())
                .or(note)
                .unwrap_or_default(),
            pending,
            version,
            created_by_user_id: by,
            round,
            waiting,
            columns: ApprovalColumns {
                is_published,
                status,
                round: approval,
            },
        }))
    }

    /// The project's steps for `kind`, in their order, which of them a note in `round` waits
    /// for, and whom that step asks.
    pub(super) async fn read_waiting(
        &self,
        kind: PublicNoteKind,
        project_id: Uuid,
        round: &Round,
    ) -> Result<Waiting, sqlx::Error> {
        let steps = self.read_steps(kind, project_id).await?;
        let position = Position::of(&steps, round);
        let people = match position.and_then(|position| steps.get(position.index)) {
            Some(step) => {
                let members = self.read_team_members(project_id, &step.team_ids).await?;
                people_to_ask(step, &members, round)
            }
            None => Vec::new(),
        };
        Ok(Waiting {
            steps,
            position,
            people,
        })
    }

    /// The project's approval steps for `kind` in their order: those without a place last, the
    /// older first of two at one place (`PublicNoteApproval.sortSteps`).
    pub(super) async fn read_steps(
        &self,
        kind: PublicNoteKind,
        project_id: Uuid,
    ) -> Result<Vec<Step>, sqlx::Error> {
        type StepRow = (Uuid, Option<String>, Vec<Uuid>, Vec<Uuid>);
        let rows: Vec<StepRow> = sqlx::query_as(
            r#"SELECT s."_id", s."name",
                      ARRAY(SELECT u."userId" FROM "PublicNoteApprovalStepUser" u
                            WHERE u."publicNoteApprovalStepId" = s."_id" ORDER BY u."userId"),
                      ARRAY(SELECT t."teamId" FROM "PublicNoteApprovalStepTeam" t
                            WHERE t."publicNoteApprovalStepId" = s."_id" ORDER BY t."teamId")
               FROM "PublicNoteApprovalStep" s
               WHERE s."projectId" = $1 AND s."eventType" = $2 AND s."deletedAt" IS NULL
               ORDER BY s."order" NULLS LAST, s."createdAt", s."_id""#,
        )
        .bind(project_id)
        .bind(kind.approval_event_type())
        .fetch_all(&self.0.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, name, user_ids, team_ids)| Step {
                id: id.to_string(),
                name: name
                    .map(|name| name.trim().to_string())
                    .filter(|name| !name.is_empty()),
                user_ids,
                team_ids,
            })
            .collect())
    }

    /// Who is on each of these teams of the project now (`PublicNoteApprovalPolicy
    /// .getTeamMemberIds`), by team: nobody who was only invited.
    pub(super) async fn read_team_members(
        &self,
        project_id: Uuid,
        team_ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
        if team_ids.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query_as(
            r#"SELECT "teamId", "userId" FROM "TeamMember"
               WHERE "projectId" = $1 AND "teamId" = ANY($2) AND "userId" IS NOT NULL
                 AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL
               ORDER BY "createdAt", "userId""#,
        )
        .bind(project_id)
        .bind(team_ids)
        .fetch_all(&self.0.pool)
        .await
    }

    /// Who the note waits for now, in the feed's words (`PublicNoteApprovalFeed.waitingFor`):
    /// "It waits for step 1 of 2 (Support): Bob, Platform."
    pub(super) async fn waiting_for(
        &self,
        project_id: Uuid,
        waiting: &Waiting,
    ) -> Result<MarkdownText, AskError> {
        let step = waiting.step_markdown();
        let names = match waiting.step() {
            Some(named) => self.names_on(project_id, named).await?,
            None => Vec::new(),
        };
        if names.is_empty() {
            return Ok(FeedMarkdown::builder()
                .lit("It waits for ")
                .markdown(&step)
                .lit(", which names nobody who can approve it yet.")
                .build());
        }
        let names: Vec<MarkdownArg<'_>> =
            names.iter().map(|name| MarkdownArg::Text(name)).collect();
        let names = FeedMarkdown::join(&names, ", ");
        Ok(FeedMarkdown::builder()
            .lit("It waits for ")
            .markdown(&step)
            .lit(": ")
            .markdown(&names)
            .lit(".")
            .build())
    }

    /// What these teams are called; nothing of one that is gone.
    pub(super) async fn team_names(
        &self,
        team_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, sqlx::Error> {
        if team_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let teams: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT "_id", "name" FROM "Team"
               WHERE "_id" = ANY($1) AND "deletedAt" IS NULL AND "name" <> ''"#,
        )
        .bind(team_ids)
        .fetch_all(&self.0.pool)
        .await?;
        Ok(teams.into_iter().collect())
    }

    /// Whom a step names: its people, as the project names them, then its teams.
    async fn names_on(&self, project_id: Uuid, step: &Step) -> Result<Vec<String>, AskError> {
        let people = self.names_in_project(project_id, &step.user_ids).await?;
        let teams = self.team_names(&step.team_ids).await?;
        Ok(step
            .user_ids
            .iter()
            .filter_map(|id| people.get(id))
            .chain(step.team_ids.iter().filter_map(|id| teams.get(id)))
            .cloned()
            .collect())
    }

    /// People's names as the project shows them (`PublicNoteApprovalNotifications
    /// .getUserNames`): somebody only invited by the name typed for them, else their address.
    /// Nobody who is gone.
    pub(super) async fn names_in_project(
        &self,
        project_id: Uuid,
        user_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, AskError> {
        let people = people_in_project(&self.0.pool, project_id, user_ids).await?;
        Ok(user_ids
            .iter()
            .filter_map(|id| {
                let name = people.get(&id.to_string())?.user_name.as_str();
                let name = if name == FALLBACK_USER_NAME {
                    "A team member"
                } else {
                    name
                };
                Some((*id, name.to_string()))
            })
            .collect())
    }

    /// The record a note is on, as the messages name it; none when it is gone.
    pub(super) async fn read_record(
        &self,
        kind: PublicNoteKind,
        project_id: Uuid,
        record_id: Uuid,
    ) -> Result<Option<Record>, AskError> {
        let host = host_of(kind);
        let table = table_named(host.record_table)?;
        let select: Map<String, Value> = ["title", host.number_column, host.prefixed_number_column]
            .into_iter()
            .map(|column| (column.to_string(), json!(true)))
            .collect();
        let found = self
            .0
            .service
            .find_one_by_id(table, record_id, Some(&select), &InteractionProps::root())
            .await?;
        let page = WorkspaceRecord::new(
            project_id.to_string(),
            host.event_type,
            record_id.to_string(),
        );
        Ok(found.map(|row| Record {
            label: format!("{} {}", host.label, number_of(&row, host))
                .trim_end()
                .to_string(),
            title: row
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            notes_url: format!("{}/public-notes", self.0.feeds.link(&page)),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANA: Uuid = Uuid::from_u128(1);
    const BEN: Uuid = Uuid::from_u128(2);
    const CAM: Uuid = Uuid::from_u128(3);
    const TEAM: Uuid = Uuid::from_u128(4);
    const OTHER_TEAM: Uuid = Uuid::from_u128(5);

    fn step(id: &str, name: Option<&str>) -> Step {
        Step {
            id: id.to_string(),
            name: name.map(str::to_string),
            user_ids: Vec::new(),
            team_ids: Vec::new(),
        }
    }

    fn round(approved: &[(&str, Uuid)]) -> Round {
        Round {
            approvals: approved
                .iter()
                .map(|(step_id, user_id)| Decision {
                    step_id: Some((*step_id).to_string()),
                    step_name: None,
                    user_id: *user_id,
                    at: None,
                    said: None,
                })
                .collect(),
            submitted_at: "2026-06-01T10:00:00.000Z".to_string(),
            ..Round::starting(DateTime::<Utc>::MIN_UTC, Some(ANA))
        }
    }

    #[test]
    fn a_note_waits_for_the_first_step_in_their_order_now_that_has_not_approved_it() {
        let at = |index, is_final, is_asked_again| {
            Some(Position {
                index,
                is_final,
                is_asked_again,
            })
        };
        let (one, two, three) = (step("1", None), step("2", None), step("3", None));
        let none = round(&[]);
        let first = round(&[("1", BEN)]);
        assert_eq!(Position::of(&[], &none), None);
        assert_eq!(
            Position::of(&[one.clone(), two.clone()], &none),
            at(0, false, false)
        );
        assert_eq!(
            Position::of(&[one.clone(), two.clone()], &first),
            at(1, true, false)
        );
        // Moved: the step that has not approved is first now, and is still the one it waits for.
        assert_eq!(
            Position::of(&[two.clone(), one.clone()], &first),
            at(0, true, false)
        );
        // Added in front of the step that approved: it is asked, and then the other.
        assert_eq!(
            Position::of(&[three, one.clone(), two], &first),
            at(0, false, false)
        );
        // The step it waited for was taken out: the last one left is asked again.
        assert_eq!(Position::of(&[one], &first), at(0, true, true));
    }

    #[test]
    fn a_step_asks_its_people_and_its_teams_but_never_who_sent_or_approved_the_note() {
        let mut asked = step("2", None);
        asked.user_ids = vec![BEN, ANA, CAM];
        asked.team_ids = vec![OTHER_TEAM, TEAM];
        let members = [(TEAM, CAM), (TEAM, ANA), (OTHER_TEAM, Uuid::nil())];
        assert_eq!(
            people_to_ask(&asked, &members, &round(&[("1", BEN)])),
            [CAM, Uuid::nil()]
        );
    }

    #[test]
    fn a_round_is_read_as_either_server_writes_it() {
        let node = json!({
            "submittedAt": "2026-06-01T10:00:00.000Z",
            "submittedByUserId": ANA.to_string(),
            "publishedAt": "2026-06-01T12:00:00.000Z",
            "approvals": [
                { "stepId": "1", "userId": BEN.to_string(), "at": "2026-06-01T11:00:00.000Z" },
                { "stepId": "", "userId": BEN.to_string(), "at": "2026-06-01T11:00:00.000Z" },
                { "stepId": "2", "userId": "nobody", "at": "2026-06-01T11:00:00.000Z" },
            ],
            "rejection": { "userId": CAM.to_string(), "at": "2026-06-01T12:00:00.000Z", "reason": "No." },
        });
        let read = Round::read(&node);
        assert_eq!(
            read.as_ref()
                .map(|round| (round.submitted_by_user_id, round.approvals.len())),
            Some((Some(ANA), 1))
        );
        // As a press in a chat writes it.
        let chat = json!({
            "submittedAt": "2026-06-01T10:00:00.000Z",
            "submittedByUserId": ANA.to_string(),
            "publishedAt": "2026-06-01T12:00:00.000Z",
            "approvals": [
                { "stepId": "1", "userId": BEN.to_string(), "approvedAt": "2026-06-01T11:00:00.000Z" },
            ],
            "rejected": { "userId": CAM.to_string(), "rejectedAt": "2026-06-01T12:00:00.000Z", "reason": "No." },
        });
        assert_eq!(Round::read(&chat), read);
        // Written again, it is as Node writes it.
        let written = read.map(|round| round.to_json()).unwrap_or_default();
        assert_eq!(
            written,
            json!({
                "submittedAt": "2026-06-01T10:00:00.000Z",
                "submittedByUserId": ANA,
                "isEdit": false,
                "publishedAt": "2026-06-01T12:00:00.000Z",
                "approvals": [{ "stepId": "1", "userId": BEN, "at": "2026-06-01T11:00:00.000Z" }],
                "rejection": { "userId": CAM, "at": "2026-06-01T12:00:00.000Z", "reason": "No." },
            })
        );
        for unsent in [json!(null), json!({}), json!({ "submittedAt": "" })] {
            assert_eq!(Round::read(&unsent), None, "{unsent}");
        }
    }

    #[test]
    fn where_a_note_stands_is_told_from_its_two_columns() {
        for (is_published, status, state) in [
            (Some(false), None, NoteState::WaitingForApproval),
            (
                Some(false),
                Some("WaitingForApproval"),
                NoteState::WaitingForApproval,
            ),
            (Some(false), Some("Rejected"), NoteState::Rejected),
            (
                Some(true),
                Some("WaitingForApproval"),
                NoteState::EditWaitingForApproval,
            ),
            (None, Some("Rejected"), NoteState::EditRejected),
            (Some(true), Some("Approved"), NoteState::Published),
            (Some(true), None, NoteState::Published),
        ] {
            assert_eq!(NoteState::of(is_published, status), state);
        }
    }

    #[test]
    fn a_step_is_named_by_its_place_when_there_are_more() {
        let waiting = |steps: Vec<Step>, index: usize| Waiting {
            position: Some(Position {
                index,
                is_final: true,
                is_asked_again: false,
            }),
            steps,
            people: Vec::new(),
        };
        let two = vec![step("1", Some("Sup*port")), step("2", None)];
        for (waiting, markdown, label) in [
            (
                waiting(two.clone(), 0),
                r"step 1 of 2 (Sup\*port)",
                "Step 1 of 2 (Sup*port)",
            ),
            (waiting(two, 1), "step 2 of 2", "Step 2 of 2"),
            (waiting(vec![step("1", Some("Legal"))], 0), "Legal", "Legal"),
            (
                waiting(vec![step("1", None)], 0),
                "the approvers",
                "Approval",
            ),
        ] {
            assert_eq!(waiting.step_markdown().as_str(), markdown);
            assert_eq!(waiting.step_label(), label);
        }
    }
}
