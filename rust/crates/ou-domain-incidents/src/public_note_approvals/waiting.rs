//! Where a public note is in its approval, as it is now: the round it is in, the step it waits
//! for and whom that step asks (Node's `PublicNoteApproval`, `PublicNoteApprovalPolicy` and
//! `PublicNoteApprovalFeed.waitingFor`).

use super::{AskError, PublicNoteAsks};
use crate::policy_runs::shift_materializer::{people_in_project, FALLBACK_USER_NAME};
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_notifications::public_note_approval::PublicNoteKind;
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
    event_type: WorkspaceEventType,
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
            note_column: "scheduledMaintenancePublicNoteId",
        },
    }
}

/// Where a note, or its edit, is in its approval (`PublicNoteApprovalState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NoteState {
    WaitingForApproval,
    Rejected,
    EditWaitingForApproval,
    EditRejected,
    Published,
}

impl NoteState {
    /// `PublicNoteApproval.getState`.
    fn of(is_published: Option<bool>, status: Option<&str>) -> Self {
        match (is_published, status) {
            (Some(false), Some("Rejected")) => Self::Rejected,
            (Some(false), _) => Self::WaitingForApproval,
            (_, Some("WaitingForApproval")) => Self::EditWaitingForApproval,
            (_, Some("Rejected")) => Self::EditRejected,
            _ => Self::Published,
        }
    }

    pub(super) fn is_waiting(self) -> bool {
        matches!(
            self,
            Self::WaitingForApproval | Self::EditWaitingForApproval
        )
    }

    pub(super) fn is_rejected(self) -> bool {
        matches!(self, Self::Rejected | Self::EditRejected)
    }
}

/// Who decided a step of a round, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Decision {
    /// The step it was decided for; an approval always names one.
    pub(super) step_id: Option<String>,
    pub(super) user_id: Uuid,
    /// None when the moment kept cannot be read.
    pub(super) at: Option<DateTime<Utc>>,
}

impl Decision {
    /// The decision `value` keeps, its moment under `at` - or under `at_in_chat`, as one made
    /// from a chat is written.
    fn read(value: &Value, at_in_chat: &str) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(Value::as_str);
        Some(Self {
            step_id: text("stepId")
                .filter(|id| !id.is_empty())
                .map(str::to_string),
            user_id: Uuid::try_parse(text("userId")?).ok()?,
            at: text("at").or_else(|| text(at_in_chat)).and_then(moment),
        })
    }
}

/// The round of approval a note is in (`PublicNoteApprovalRound`): when it was sent, which tells
/// it apart from the rounds before, and what was decided since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Round {
    pub(super) submitted_at: String,
    pub(super) submitted_by_user_id: Option<Uuid>,
    pub(super) approvals: Vec<Decision>,
    pub(super) rejection: Option<Decision>,
    pub(super) published_at: Option<DateTime<Utc>>,
}

impl Round {
    /// `PublicNoteApproval.readRound`: none for a note that was never sent for approval.
    fn read(value: &Value) -> Option<Self> {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
        };
        Some(Self {
            submitted_at: text("submittedAt")?.to_string(),
            submitted_by_user_id: text("submittedByUserId").and_then(|id| Uuid::try_parse(id).ok()),
            approvals: value
                .get("approvals")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|given| Decision::read(given, "approvedAt"))
                .filter(|given| given.step_id.is_some())
                .collect(),
            // A rejection made from a chat is written as `rejected`.
            rejection: ["rejection", "rejected"]
                .into_iter()
                .filter_map(|key| value.get(key))
                .find_map(|rejection| Decision::read(rejection, "rejectedAt")),
            published_at: text("publishedAt").and_then(moment),
        })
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
        );
        let row: Option<NoteRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "projectId", "{record}", "note", "pendingNote", "isPublished",
                      "approvalStatus", "approval"
               FROM "{table}"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
                 AND "projectId" IS NOT NULL AND "{record}" IS NOT NULL"#,
            record = host_of(kind).record_column,
            table = kind.note_table(),
        )))
        .bind(note_id)
        .fetch_optional(&self.0.pool)
        .await?;
        let Some((project_id, record_id, note, pending, is_published, status, approval)) = row
        else {
            return Ok(None);
        };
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
                .filter(|text| is_edit && !text.is_empty())
                .or(note)
                .unwrap_or_default(),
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
    async fn read_waiting(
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
    async fn read_team_members(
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

    /// Whom a step names: its people, as the project names them, then its teams.
    async fn names_on(&self, project_id: Uuid, step: &Step) -> Result<Vec<String>, AskError> {
        let people = self.names_in_project(project_id, &step.user_ids).await?;
        let teams: HashMap<Uuid, String> = if step.team_ids.is_empty() {
            HashMap::new()
        } else {
            sqlx::query_as::<_, (Uuid, String)>(
                r#"SELECT "_id", "name" FROM "Team"
                   WHERE "_id" = ANY($1) AND "deletedAt" IS NULL AND "name" <> ''"#,
            )
            .bind(&step.team_ids)
            .fetch_all(&self.0.pool)
            .await?
            .into_iter()
            .collect()
        };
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
        let table = find_table(host.record_table).ok_or_else(|| {
            DbError::Database(format!("No table is named {}.", host.record_table))
        })?;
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
            submitted_at: "2026-06-01T10:00:00.000Z".to_string(),
            submitted_by_user_id: Some(ANA),
            approvals: approved
                .iter()
                .map(|(step_id, user_id)| Decision {
                    step_id: Some((*step_id).to_string()),
                    user_id: *user_id,
                    at: None,
                })
                .collect(),
            rejection: None,
            published_at: None,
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
