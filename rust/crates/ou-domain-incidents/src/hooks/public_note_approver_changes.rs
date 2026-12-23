//! Reconciling `WaitingForApproval` public notes when approval steps or approver team
//! memberships change (`PublicNoteApproverChanges.ts`, `PublicNoteApprovalRequests.ts`,
//! `PublicNoteApprovalEngine.followUp`, `#6353`, `A5-T2-14`).
//!
//! Whenever a project's `PublicNoteApprovalStep` rows are created, updated, deleted, or
//! reordered — or whenever accepted `TeamMember` rows change in a project — every
//! `WaitingForApproval` public note of the affected event type (`IncidentPublicNote` and
//! `IncidentEpisodePublicNote` for `Incident`; `ScheduledMaintenancePublicNote` for
//! `ScheduledMaintenance`) is reconciled against the live approval steps and team memberships:
//!
//! 1. Computes the note's current approval position (`step`, `is_final`, `is_asked_again`) from
//!    the live ordered `PublicNoteApprovalStep` rows and the note's `approval` round.
//! 2. Computes eligible approvers (`step.userIds` + accepted `TeamMember` rows for
//!    `step.teamIds`, excluding the note submitter and anyone who already approved an earlier
//!    step in this round).
//! 3. Releases stale `WorkspacePublicNoteApprovalMessage` copies (and their corresponding
//!    `Chat` rows in `PublicNoteApprovalRequest`) whose step, round, finality, or recipient no
//!    longer matches the live position.
//! 4. Atomically claims `PublicNoteApprovalRequest` rows (`Notifications` and `Chat`) via
//!    `ON CONFLICT DO NOTHING` for newly eligible approvers (or changed `isFinal` / `isAskedAgain`
//!    states), ensuring no approver is ever double-notified for the same step.

use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;
use tokio::task::JoinHandle;
use tracing::{error, warn};
use uuid::Uuid;

/// Maximum waiting public notes reconciled per pass (`PublicNoteApproverChanges.MAX_NOTES_PER_PASS`).
pub const MAX_WAITING_NOTES_PER_PASS: usize = 50;

/// Which family of public notes a `PublicNoteApprovalStep` governs (`PublicNoteApprovalEventType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PublicNoteApprovalEventType {
    /// Incident and IncidentEpisode public notes.
    Incident,
    /// ScheduledMaintenance public notes.
    ScheduledMaintenance,
}

impl PublicNoteApprovalEventType {
    /// Wire / database string value stored in `PublicNoteApprovalStep.eventType`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
        }
    }

    /// Parses a `PublicNoteApprovalStep.eventType` string.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "Incident" => Some(Self::Incident),
            "ScheduledMaintenance" => Some(Self::ScheduledMaintenance),
            _ => None,
        }
    }

    /// Every approval event type in deterministic order.
    pub const fn all() -> [Self; 2] {
        [Self::Incident, Self::ScheduledMaintenance]
    }
}

/// Concrete public note table governed by public note approval (`PublicNoteKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PublicNoteKind {
    /// `IncidentPublicNote`
    Incident,
    /// `IncidentEpisodePublicNote`
    IncidentEpisode,
    /// `ScheduledMaintenancePublicNote`
    ScheduledMaintenance,
}

impl PublicNoteKind {
    /// PostgreSQL table holding notes of this kind.
    pub const fn note_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentPublicNote",
            Self::IncidentEpisode => "IncidentEpisodePublicNote",
            Self::ScheduledMaintenance => "ScheduledMaintenancePublicNote",
        }
    }

    /// Column on `PublicNoteApprovalRequest` and `WorkspacePublicNoteApprovalMessage` naming
    /// notes of this kind.
    pub const fn request_note_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentPublicNoteId",
            Self::IncidentEpisode => "incidentEpisodePublicNoteId",
            Self::ScheduledMaintenance => "scheduledMaintenancePublicNoteId",
        }
    }

    /// Approval event type governing this kind of public note.
    pub const fn event_type(self) -> PublicNoteApprovalEventType {
        match self {
            Self::Incident | Self::IncidentEpisode => PublicNoteApprovalEventType::Incident,
            Self::ScheduledMaintenance => PublicNoteApprovalEventType::ScheduledMaintenance,
        }
    }

    /// Maps a public note table name to its [`PublicNoteKind`].
    pub fn from_note_table(table: &str) -> Option<Self> {
        match table {
            "IncidentPublicNote" => Some(Self::Incident),
            "IncidentEpisodePublicNote" => Some(Self::IncidentEpisode),
            "ScheduledMaintenancePublicNote" => Some(Self::ScheduledMaintenance),
            _ => None,
        }
    }

    /// All concrete public note kinds governed by `event_type`.
    pub const fn for_event_type(event_type: PublicNoteApprovalEventType) -> &'static [Self] {
        match event_type {
            PublicNoteApprovalEventType::Incident => &[Self::Incident, Self::IncidentEpisode],
            PublicNoteApprovalEventType::ScheduledMaintenance => &[Self::ScheduledMaintenance],
        }
    }
}

/// One `(project_id, event_type)` approval scope whose waiting notes must be reconciled
/// (`PublicNoteApproverChange`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PublicNoteApproverChange {
    /// Project owning the steps and waiting public notes.
    pub project_id: Uuid,
    /// Event type whose steps changed (`Incident` or `ScheduledMaintenance`).
    pub event_type: PublicNoteApprovalEventType,
}

/// Summary of reconciliation work performed on waiting public notes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PublicNoteReconcileOutcome {
    /// Number of waiting notes inspected and reconciled.
    pub notes_followed_up: usize,
    /// Number of stale `WorkspacePublicNoteApprovalMessage` rows released.
    pub stale_chat_messages_released: usize,
    /// Number of new `PublicNoteApprovalRequest` rows claimed (`Notifications` + `Chat`).
    pub approval_requests_claimed: usize,
}

impl PublicNoteReconcileOutcome {
    fn merge(&mut self, other: Self) {
        self.notes_followed_up = self
            .notes_followed_up
            .saturating_add(other.notes_followed_up);
        self.stale_chat_messages_released = self
            .stale_chat_messages_released
            .saturating_add(other.stale_chat_messages_released);
        self.approval_requests_claimed = self
            .approval_requests_claimed
            .saturating_add(other.approval_requests_claimed);
    }
}

#[derive(Debug, Clone)]
struct ApprovalRoundData {
    submitted_at: String,
    submitted_by_user_id: Option<Uuid>,
    approved_step_ids: HashSet<Uuid>,
    approved_user_ids: HashSet<Uuid>,
}

#[derive(Debug, Clone)]
struct StepRuleRow {
    id: Uuid,
    user_ids: Vec<Uuid>,
    team_ids: Vec<Uuid>,
}

#[derive(Debug, Clone)]
struct ApprovalPosition<'a> {
    step: &'a StepRuleRow,
    is_final: bool,
    is_asked_again: bool,
}

#[derive(Debug, Clone, Copy)]
struct WaitingNoteRef {
    kind: PublicNoteKind,
    id: Uuid,
    updated_at: DateTime<Utc>,
}

#[derive(Default)]
struct SchedulerState {
    /// Active coalesced passes by `(project_id, event_type)`. `true` means asked again while running.
    passes: HashMap<PublicNoteApproverChange, bool>,
    /// Handles for in-flight background tasks so [`PublicNoteApproverChanges::settle`] can await them.
    handles: Vec<JoinHandle<()>>,
}

static SCHEDULER: LazyLock<Mutex<SchedulerState>> =
    LazyLock::new(|| Mutex::new(SchedulerState::default()));

/// Coordinates reconciliation of `WaitingForApproval` public notes when approval steps or
/// approver team memberships change (`PublicNoteApproverChanges`).
#[derive(Debug)]
pub struct PublicNoteApproverChanges;

impl PublicNoteApproverChanges {
    /// Maximum waiting public notes reconciled per pass.
    pub const MAX_NOTES_PER_PASS: usize = MAX_WAITING_NOTES_PER_PASS;

    /// Schedules background coalesced reconciliation for each `(project_id, event_type)` pair
    /// (`PublicNoteApproverChanges.afterStepsChanged`).
    pub fn after_steps_changed(pool: PgPool, changes: Vec<PublicNoteApproverChange>) {
        let unique: BTreeSet<PublicNoteApproverChange> = changes.into_iter().collect();
        for change in unique {
            Self::schedule(pool.clone(), change);
        }
    }

    /// Looks up the projects and event types of `step_ids` in the background and schedules
    /// coalesced reconciliation for each (`PublicNoteApproverChanges.afterStepsUpdated`).
    pub fn after_steps_updated(pool: PgPool, step_ids: Vec<Uuid>) {
        if step_ids.is_empty() {
            return;
        }
        Self::spawn_tracked(async move {
            let changes = load_changes_for_step_ids(&pool, &step_ids).await;
            Self::after_steps_changed(pool, changes);
        });
    }

    /// Schedules background coalesced reconciliation across both `Incident` and
    /// `ScheduledMaintenance` public notes for each affected project after accepted team
    /// memberships change (`PublicNoteApproverChanges.afterTeamMembersChanged`).
    pub fn after_team_members_changed(pool: PgPool, project_ids: Vec<Uuid>) {
        let mut changes = Vec::new();
        for project_id in project_ids {
            for event_type in PublicNoteApprovalEventType::all() {
                changes.push(PublicNoteApproverChange {
                    project_id,
                    event_type,
                });
            }
        }
        Self::after_steps_changed(pool, changes);
    }

    /// Awaits all background passes scheduled via [`Self::after_steps_changed`],
    /// [`Self::after_steps_updated`], and [`Self::after_team_members_changed`].
    pub async fn settle() {
        loop {
            let handles = {
                let mut state = SCHEDULER.lock();
                std::mem::take(&mut state.handles)
            };
            if handles.is_empty() {
                break;
            }
            for handle in handles {
                let _ = handle.await;
            }
        }
    }

    /// Directly reconciles up to [`MAX_WAITING_NOTES_PER_PASS`] waiting public notes for a
    /// single `(project_id, event_type)` scope (`PublicNoteApproverChanges.followUpProject`).
    pub async fn follow_up_project(
        pool: &PgPool,
        change: PublicNoteApproverChange,
    ) -> PublicNoteReconcileOutcome {
        let waiting = find_waiting_notes(pool, change).await;
        let mut total = PublicNoteReconcileOutcome::default();
        for note in waiting {
            let one = Self::follow_up_note(pool, note.kind, change.project_id, note.id).await;
            total.merge(one);
        }
        total
    }

    /// Reconciles one waiting public note against its project's live approval steps and accepted
    /// team memberships (`PublicNoteApprovalEngine.followUp`).
    pub async fn follow_up_note(
        pool: &PgPool,
        kind: PublicNoteKind,
        project_id: Uuid,
        note_id: Uuid,
    ) -> PublicNoteReconcileOutcome {
        match reconcile_single_note(pool, kind, project_id, note_id).await {
            Ok(outcome) => outcome,
            Err(err) => {
                error!(
                    project_id = %project_id,
                    note_id = %note_id,
                    table = kind.note_table(),
                    error = %err,
                    "Public note approval: failed reconciling waiting public note after approver change"
                );
                PublicNoteReconcileOutcome::default()
            }
        }
    }

    /// Directly reconciles waiting public notes for deduplicated `(project_id, event_type)` pairs.
    pub async fn reconcile_steps(
        pool: &PgPool,
        changes: &[PublicNoteApproverChange],
    ) -> PublicNoteReconcileOutcome {
        let unique: BTreeSet<PublicNoteApproverChange> = changes.iter().copied().collect();
        let mut total = PublicNoteReconcileOutcome::default();
        for change in unique {
            total.merge(Self::follow_up_project(pool, change).await);
        }
        total
    }

    /// Directly reconciles waiting public notes for the projects/event types of `step_ids`.
    pub async fn reconcile_step_ids(
        pool: &PgPool,
        step_ids: &[Uuid],
    ) -> PublicNoteReconcileOutcome {
        if step_ids.is_empty() {
            return PublicNoteReconcileOutcome::default();
        }
        let changes = load_changes_for_step_ids(pool, step_ids).await;
        Self::reconcile_steps(pool, &changes).await
    }

    /// Directly reconciles waiting public notes across all event types (`Incident` and
    /// `ScheduledMaintenance`) for each project whose accepted team memberships changed.
    pub async fn reconcile_team_change(
        pool: &PgPool,
        project_ids: &[Uuid],
    ) -> PublicNoteReconcileOutcome {
        let unique_projects: BTreeSet<Uuid> = project_ids.iter().copied().collect();
        let mut changes = Vec::with_capacity(unique_projects.len() * 2);
        for project_id in unique_projects {
            for event_type in PublicNoteApprovalEventType::all() {
                changes.push(PublicNoteApproverChange {
                    project_id,
                    event_type,
                });
            }
        }
        Self::reconcile_steps(pool, &changes).await
    }

    fn schedule(pool: PgPool, change: PublicNoteApproverChange) {
        {
            let mut state = SCHEDULER.lock();
            if let Some(asked_again) = state.passes.get_mut(&change) {
                *asked_again = true;
                return;
            }
            state.passes.insert(change, false);
        }

        Self::spawn_tracked(async move {
            loop {
                let _ = Self::follow_up_project(&pool, change).await;
                let run_again = {
                    let mut state = SCHEDULER.lock();
                    match state.passes.get_mut(&change) {
                        Some(asked_again) if *asked_again => {
                            *asked_again = false;
                            true
                        }
                        _ => {
                            state.passes.remove(&change);
                            false
                        }
                    }
                };
                if !run_again {
                    break;
                }
            }
        });
    }

    fn spawn_tracked(fut: impl std::future::Future<Output = ()> + Send + 'static) {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let handle = runtime.spawn(fut);
            let mut state = SCHEDULER.lock();
            state.handles.retain(|h| !h.is_finished());
            state.handles.push(handle);
        }
    }
}

/// Reconciles `WaitingForApproval` public notes for one or more `(project_id, event_type)`
/// approval step changes (`A5-T2-14`).
pub async fn reconcile_waiting_public_notes_for_steps(
    pool: &PgPool,
    changes: &[PublicNoteApproverChange],
) -> PublicNoteReconcileOutcome {
    PublicNoteApproverChanges::reconcile_steps(pool, changes).await
}

/// Reconciles `WaitingForApproval` public notes for updated `PublicNoteApprovalStep` IDs
/// (`A5-T2-14`).
pub async fn reconcile_waiting_public_notes_for_step_ids(
    pool: &PgPool,
    step_ids: &[Uuid],
) -> PublicNoteReconcileOutcome {
    PublicNoteApproverChanges::reconcile_step_ids(pool, step_ids).await
}

/// Reconciles `WaitingForApproval` public notes across both `Incident` (incident + episode) and
/// `ScheduledMaintenance` notes when accepted `TeamMember` rows change in `project_ids`
/// (`A5-T2-14`). Intended to be wired into `TeamMemberHooks` by `ou-app`.
pub async fn reconcile_waiting_public_notes_for_team_change(
    pool: &PgPool,
    project_ids: &[Uuid],
) -> PublicNoteReconcileOutcome {
    PublicNoteApproverChanges::reconcile_team_change(pool, project_ids).await
}

/// Reconciles one waiting public note against its project's live approval steps (`A5-T2-14`).
pub async fn reconcile_waiting_public_note(
    pool: &PgPool,
    kind: PublicNoteKind,
    project_id: Uuid,
    note_id: Uuid,
) -> PublicNoteReconcileOutcome {
    PublicNoteApproverChanges::follow_up_note(pool, kind, project_id, note_id).await
}

async fn load_changes_for_step_ids(
    pool: &PgPool,
    step_ids: &[Uuid],
) -> Vec<PublicNoteApproverChange> {
    let rows: Result<Vec<(Uuid, String)>, sqlx::Error> = sqlx::query_as(
        r#"SELECT DISTINCT "projectId", "eventType"
           FROM "PublicNoteApprovalStep"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(step_ids)
    .fetch_all(pool)
    .await;

    match rows {
        Ok(rows) => rows
            .into_iter()
            .filter_map(|(project_id, event_type)| {
                Some(PublicNoteApproverChange {
                    project_id,
                    event_type: PublicNoteApprovalEventType::parse(&event_type)?,
                })
            })
            .collect(),
        Err(err) => {
            error!(
                error = %err,
                "Public note approval: failed loading changed approval steps"
            );
            Vec::new()
        }
    }
}

async fn find_waiting_notes(
    pool: &PgPool,
    change: PublicNoteApproverChange,
) -> Vec<WaitingNoteRef> {
    let limit = i64::try_from(MAX_WAITING_NOTES_PER_PASS + 1).unwrap_or(51);
    let mut found: Vec<WaitingNoteRef> = Vec::new();
    for &kind in PublicNoteKind::for_event_type(change.event_type) {
        let sql = format!(
            r#"SELECT "_id", "updatedAt"
               FROM "{table}"
               WHERE "projectId" = $1
                 AND "approvalStatus" = 'WaitingForApproval'
                 AND "deletedAt" IS NULL
               ORDER BY "updatedAt" DESC
               LIMIT $2"#,
            table = kind.note_table()
        );
        match sqlx::query_as::<_, (Uuid, DateTime<Utc>)>(sqlx::AssertSqlSafe(sql))
            .bind(change.project_id)
            .bind(limit)
            .fetch_all(pool)
            .await
        {
            Ok(rows) => {
                for (id, updated_at) in rows {
                    found.push(WaitingNoteRef {
                        kind,
                        id,
                        updated_at,
                    });
                }
            }
            Err(err) => {
                error!(
                    project_id = %change.project_id,
                    table = kind.note_table(),
                    error = %err,
                    "Public note approval: failed listing waiting public notes"
                );
            }
        }
    }
    found.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
    if found.len() > MAX_WAITING_NOTES_PER_PASS {
        warn!(
            project_id = %change.project_id,
            event_type = change.event_type.as_str(),
            "Public note approval: more than {MAX_WAITING_NOTES_PER_PASS} public notes wait for approval; following up the {MAX_WAITING_NOTES_PER_PASS} changed most recently"
        );
        found.truncate(MAX_WAITING_NOTES_PER_PASS);
    }
    found
}

fn is_waiting_state(is_published: Option<bool>, approval_status: Option<&str>) -> bool {
    if is_published == Some(false) {
        return approval_status != Some("Rejected");
    }
    approval_status == Some("WaitingForApproval")
}

fn parse_approval_round(approval: Option<&Value>) -> Option<ApprovalRoundData> {
    let obj = approval?.as_object()?;
    let submitted_at = obj
        .get("submittedAt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let submitted_by_user_id = obj
        .get("submittedByUserId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let mut approved_step_ids = HashSet::new();
    let mut approved_user_ids = HashSet::new();
    if let Some(arr) = obj.get("approvals").and_then(Value::as_array) {
        for entry in arr {
            if let Some(step_id) = entry
                .get("stepId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
            {
                approved_step_ids.insert(step_id);
            }
            if let Some(user_id) = entry
                .get("userId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
            {
                approved_user_ids.insert(user_id);
            }
        }
    }
    Some(ApprovalRoundData {
        submitted_at,
        submitted_by_user_id,
        approved_step_ids,
        approved_user_ids,
    })
}

fn compute_position<'a>(
    round: &ApprovalRoundData,
    sorted_steps: &'a [StepRuleRow],
) -> Option<ApprovalPosition<'a>> {
    if sorted_steps.is_empty() {
        return None;
    }
    let remaining: Vec<&StepRuleRow> = sorted_steps
        .iter()
        .filter(|step| !round.approved_step_ids.contains(&step.id))
        .collect();
    if remaining.is_empty() {
        let last = sorted_steps.last()?;
        return Some(ApprovalPosition {
            step: last,
            is_final: true,
            is_asked_again: true,
        });
    }
    Some(ApprovalPosition {
        step: remaining[0],
        is_final: remaining.len() == 1,
        is_asked_again: false,
    })
}

fn parse_uuid_array(val: &Value) -> Vec<Uuid> {
    let Some(items) = val.as_array() else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if let Some(id) = item.as_str().and_then(|s| Uuid::parse_str(s).ok()) {
            if seen.insert(id) {
                out.push(id);
            }
        }
    }
    out
}

async fn load_sorted_steps(
    pool: &PgPool,
    project_id: Uuid,
    event_type: PublicNoteApprovalEventType,
) -> Result<Vec<StepRuleRow>, sqlx::Error> {
    let rows: Vec<(Uuid, Value, Value)> = sqlx::query_as(
        r#"SELECT s."_id",
                  COALESCE((SELECT jsonb_agg(u."userId"::text ORDER BY u."userId"::text)
                            FROM "PublicNoteApprovalStepUser" u
                            WHERE u."publicNoteApprovalStepId" = s."_id"), '[]'::jsonb),
                  COALESCE((SELECT jsonb_agg(t."teamId"::text ORDER BY t."teamId"::text)
                            FROM "PublicNoteApprovalStepTeam" t
                            WHERE t."publicNoteApprovalStepId" = s."_id"), '[]'::jsonb)
           FROM "PublicNoteApprovalStep" s
           WHERE s."projectId" = $1
             AND s."eventType" = $2
             AND s."deletedAt" IS NULL
           ORDER BY s."order" ASC NULLS LAST, s."createdAt" ASC, s."_id" ASC"#,
    )
    .bind(project_id)
    .bind(event_type.as_str())
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|(id, users_json, teams_json)| StepRuleRow {
            id,
            user_ids: parse_uuid_array(&users_json),
            team_ids: parse_uuid_array(&teams_json),
        })
        .collect())
}

async fn compute_people_to_ask(
    pool: &PgPool,
    project_id: Uuid,
    step: &StepRuleRow,
    round: &ApprovalRoundData,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let mut excluded = round.approved_user_ids.clone();
    if let Some(submitter) = round.submitted_by_user_id {
        excluded.insert(submitter);
    }

    let mut team_members: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    if !step.team_ids.is_empty() {
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "teamId", "userId"
               FROM "TeamMember"
               WHERE "projectId" = $1
                 AND "teamId" = ANY($2)
                 AND "hasAcceptedInvitation" = TRUE
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "userId" ASC"#,
        )
        .bind(project_id)
        .bind(&step.team_ids)
        .fetch_all(pool)
        .await?;
        for (team_id, user_id) in rows {
            let entry = team_members.entry(team_id).or_default();
            if !entry.contains(&user_id) {
                entry.push(user_id);
            }
        }
    }

    let mut people = Vec::new();
    let mut seen = HashSet::new();
    for &uid in &step.user_ids {
        if !excluded.contains(&uid) && seen.insert(uid) {
            people.push(uid);
        }
    }
    for team_id in &step.team_ids {
        if let Some(members) = team_members.get(team_id) {
            for &uid in members {
                if !excluded.contains(&uid) && seen.insert(uid) {
                    people.push(uid);
                }
            }
        }
    }
    Ok(people)
}

async fn reconcile_single_note(
    pool: &PgPool,
    kind: PublicNoteKind,
    project_id: Uuid,
    note_id: Uuid,
) -> Result<PublicNoteReconcileOutcome, sqlx::Error> {
    let note_sql = format!(
        r#"SELECT "isPublished", "approvalStatus", "approval"
           FROM "{table}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        table = kind.note_table()
    );
    let note_row: Option<(Option<bool>, Option<String>, Option<Value>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(note_sql))
            .bind(note_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await?;

    let Some((is_published, approval_status, approval)) = note_row else {
        return Ok(PublicNoteReconcileOutcome::default());
    };
    if !is_waiting_state(is_published, approval_status.as_deref()) {
        return Ok(PublicNoteReconcileOutcome::default());
    }
    let Some(round) = parse_approval_round(approval.as_ref()) else {
        return Ok(PublicNoteReconcileOutcome::default());
    };

    let steps = load_sorted_steps(pool, project_id, kind.event_type()).await?;
    let position = compute_position(&round, &steps);
    let people = match &position {
        Some(pos) => compute_people_to_ask(pool, project_id, pos.step, &round).await?,
        None => Vec::new(),
    };
    let people_set: HashSet<Uuid> = people.iter().copied().collect();

    let mut outcome = PublicNoteReconcileOutcome {
        notes_followed_up: 1,
        stale_chat_messages_released: 0,
        approval_requests_claimed: 0,
    };

    // Release any kept WorkspacePublicNoteApprovalMessage copies that no longer match the live
    // round/step/finality/recipient, and release their Chat claim in PublicNoteApprovalRequest.
    let note_col = kind.request_note_column();
    let msg_sql = format!(
        r#"SELECT "_id", "userId", "submittedAt", "stepId", "isFinal"
           FROM "WorkspacePublicNoteApprovalMessage"
           WHERE "projectId" = $1
             AND "{note_col}" = $2
             AND "deletedAt" IS NULL"#
    );
    let kept_messages: Vec<(Uuid, Uuid, String, String, bool)> =
        sqlx::query_as(sqlx::AssertSqlSafe(msg_sql))
            .bind(project_id)
            .bind(note_id)
            .fetch_all(pool)
            .await?;

    for (msg_id, msg_user_id, msg_submitted_at, msg_step_id, msg_is_final) in kept_messages {
        let still_valid = position.as_ref().is_some_and(|pos| {
            msg_submitted_at == round.submitted_at
                && msg_step_id.eq_ignore_ascii_case(&pos.step.id.to_string())
                && msg_is_final == pos.is_final
                && people_set.contains(&msg_user_id)
        });
        if still_valid {
            continue;
        }
        let updated = sqlx::query(
            r#"UPDATE "WorkspacePublicNoteApprovalMessage"
               SET "deletedAt" = NOW(), "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(msg_id)
        .execute(pool)
        .await?;
        if updated.rows_affected() > 0 {
            outcome.stale_chat_messages_released =
                outcome.stale_chat_messages_released.saturating_add(1);
            let _ = sqlx::query(
                r#"DELETE FROM "PublicNoteApprovalRequest"
                   WHERE "projectId" = $1
                     AND "noteId" = $2
                     AND "submittedAt" = $3
                     AND "stepId" = $4
                     AND "kind" = 'Chat'
                     AND "isFinal" = $5
                     AND "isAskedAgain" = FALSE
                     AND "userId" = $6"#,
            )
            .bind(project_id)
            .bind(note_id)
            .bind(&msg_submitted_at)
            .bind(&msg_step_id)
            .bind(msg_is_final)
            .bind(msg_user_id)
            .execute(pool)
            .await;
        }
    }

    // Atomically claim Notifications + Chat requests for each eligible approver on the live step.
    if let Some(pos) = position {
        let step_id_str = pos.step.id.to_string();
        let claim_sql = format!(
            r#"INSERT INTO "PublicNoteApprovalRequest" (
                   "projectId", "userId", "noteId", "{note_col}",
                   "submittedAt", "stepId", "kind", "isFinal", "isAskedAgain", "version"
               )
               VALUES
                   ($1, $2, $3, $3, $4, $5, 'Notifications', FALSE, $6, 1),
                   ($1, $2, $3, $3, $4, $5, 'Chat', $7, FALSE, 1)
               ON CONFLICT DO NOTHING
               RETURNING "kind""#
        );
        for user_id in people {
            let claimed: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(claim_sql.clone()))
                .bind(project_id)
                .bind(user_id)
                .bind(note_id)
                .bind(&round.submitted_at)
                .bind(&step_id_str)
                .bind(pos.is_asked_again)
                .bind(pos.is_final)
                .fetch_all(pool)
                .await?;
            outcome.approval_requests_claimed = outcome
                .approval_requests_claimed
                .saturating_add(claimed.len());
        }
    }

    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn computes_position_across_step_addition_reorder_and_deletion(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let s1 = Uuid::from_u128(1);
        let s2 = Uuid::from_u128(2);
        let u1 = Uuid::from_u128(10);
        let step1 = StepRuleRow {
            id: s1,
            user_ids: vec![u1],
            team_ids: Vec::new(),
        };
        let step2 = StepRuleRow {
            id: s2,
            user_ids: vec![u1],
            team_ids: Vec::new(),
        };

        let round = parse_approval_round(Some(&json!({
            "submittedAt": "2026-04-01T00:00:00.000Z",
            "approvals": []
        })))
        .ok_or("round parsed")?;

        // Single step: step1 is final and not asked again.
        let pos_single = compute_position(&round, std::slice::from_ref(&step1));
        assert!(pos_single.is_some_and(|p| p.step.id == s1 && p.is_final && !p.is_asked_again));

        // Two steps: step1 is NOT final.
        let two_steps = vec![step1.clone(), step2.clone()];
        let pos_two = compute_position(&round, &two_steps);
        assert!(pos_two.is_some_and(|p| p.step.id == s1 && !p.is_final && !p.is_asked_again));

        // Reordered: step2 first -> now waiting on step2.
        let reordered = vec![step2, step1.clone()];
        let pos_reordered = compute_position(&round, &reordered);
        assert!(pos_reordered.is_some_and(|p| p.step.id == s2 && !p.is_final && !p.is_asked_again));

        // Step1 already approved, step2 deleted -> last step (step1) asked again (`is_asked_again = true`).
        let approved_round = parse_approval_round(Some(&json!({
            "submittedAt": "2026-04-01T00:00:00.000Z",
            "approvals": [{ "stepId": s1.to_string(), "userId": u1.to_string(), "at": "2026-04-01T00:01:00.000Z" }]
        })))
        .ok_or("approved round parsed")?;
        let single_step = [step1];
        let pos_again = compute_position(&approved_round, &single_step);
        assert!(pos_again.is_some_and(|p| p.step.id == s1 && p.is_final && p.is_asked_again));

        // No steps -> None.
        assert!(compute_position(&round, &[]).is_none());
        Ok(())
    }
}
