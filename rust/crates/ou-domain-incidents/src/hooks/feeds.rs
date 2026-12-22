//! Activity feeds and deferred follow-up queues for incidents, alerts, episodes,
//! scheduled maintenance events, and on-call duty policies (`#14421` Findings 3 & 6,
//! `#14406` Finding 1).
//!
//! Wires:
//! - Follow-up job enqueues onto PostgreSQL `"ou_jobs"` (`QueueName::RecordCreatedFollowUp`):
//!   `RecordCreatedFollowUp`, `RecordStateChangeFollowUp`, and `EpisodeMembersAddedPost`.
//! - Immediate activity feed entries on `IncidentFeed`, `AlertFeed`, `IncidentEpisodeFeed`,
//!   `AlertEpisodeFeed`, `ScheduledMaintenanceFeed`, and `OnCallDutyPolicyFeed` for creates,
//!   state changes, edits, owners added/removed, internal notes, episode members, and on-call
//!   policy lifecycle events.
//! - Defaulting `postedAt` on all five internal note tables (`IncidentInternalNote`,
//!   `AlertInternalNote`, `ScheduledMaintenanceInternalNote`, `IncidentEpisodeInternalNote`,
//!   `AlertEpisodeInternalNote`) so handover timelines always sort chronologically.
//! - Releasing monitors paused by a deleted `ScheduledMaintenance` event (and recording
//!   `ScheduledMaintenanceFeed` items via `register_additional`).

use super::records::add_owners;
use super::state_on_update::SCHEDULED_MAINTENANCE_STATE;
use super::{
    columns, find_rows, id_of, is_set, lifecycle, moved_together, object, project_of, refuse,
    IncidentsHookDeps,
};
use crate::grouping::{EpisodeTemplateVariables, EPISODE_MEMBERS_ADDED_TOGETHER};
use crate::monitor_pause::{give_monitors_back, LetGo};
use crate::rules::{
    apply_label_rules, apply_owner_rules, apply_runbook_rules, refresh_reminder_schedule,
    ReminderRecordKind, RuleRecordKind,
};
use crate::state::EpisodeKind;
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::relation_id::read as read_id;
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceInviteReason, WorkspaceRecord, WorkspaceUpdateKind,
};
use ou_db_pg::{
    find_table, CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError,
    InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, PgService,
    UpdateBy,
};
use ou_markdown::MarkdownArg;
use ou_model_hooks::alert_episode_feed::ALERT_EPISODE_FEED;
use ou_model_hooks::alert_feed::ALERT_FEED;
use ou_model_hooks::entry_words::owner_changed;
use ou_model_hooks::feed::{
    create_feed_item, team_name, text_markdown, user_markdown, FeedItem, FeedTable, BLUE_500,
    GRAY_500, RED_500, SCHEDULED_MAINTENANCE_FEED,
};
use ou_model_hooks::incident_episode_feed::INCIDENT_EPISODE_FEED;
use ou_model_hooks::incident_feed::{FeedApiKeyActor, INCIDENT_FEED};
use ou_model_hooks::note_entries::{NoteKind, NoteTable, NOTE_TABLES};
use ou_model_hooks::owner_feeds::OwnerKind;
use ou_model_hooks::owner_picks::{check_owners_picked_on_create, OwnerPicks};
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_model_hooks::state_changes::{in_background, StateChange};
use ou_model_hooks::{card_facts, record_follow_up};
use ou_runtime::app_metrics::worker::{count_enqueue, Enqueued};
use ou_workers::consumers::record_created_follow_up::{
    EPISODE_MEMBERS_ADDED_POST_JOB, RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
};
use ou_workers::queues::QueueName;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::sync::Arc;
use tracing::{error, warn};
use uuid::Uuid;

/// Registers internal note, owner, episode-member, and scheduled maintenance feed & delete hooks.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    // Private / internal notes: default `postedAt` and tell of them in their records' feeds and
    // channels.
    for of in NOTE_TABLES {
        if of.kind == NoteKind::Private {
            let feeds = deps.feeds();
            registry.register_additional(of.table, Arc::new(InternalNoteHooks { of, feeds }))?;
        }
    }

    // Owner tables: tell of owners added and removed, and add them to the record's channels.
    for of in OWNER_TABLES {
        let feeds = deps.feeds();
        registry.register_additional(of.table, Arc::new(OwnerFeedHooks { of, feeds }))?;
    }

    // Episode member tables: post IncidentAdded/Removed and AlertAdded/Removed feed entries
    // and enqueue `EpisodeMembersAddedPost` when deferred.
    registry.register_additional(
        "IncidentEpisodeMember",
        Arc::new(EpisodeMemberFeedHooks {
            is_incident: true,
            postgres: deps.postgres.clone(),
            feeds: deps.feeds(),
        }),
    )?;
    registry.register_additional(
        "AlertEpisodeMember",
        Arc::new(EpisodeMemberFeedHooks {
            is_incident: false,
            postgres: deps.postgres.clone(),
            feeds: deps.feeds(),
        }),
    )?;

    // ScheduledMaintenance: layer feed + delete monitor-release hooks on top of
    // `ou-model-hooks::resource_defaults::ScheduledMaintenanceHooks`.
    registry.register_additional(
        "ScheduledMaintenance",
        Arc::new(ScheduledMaintenanceLifecycleHooks {
            postgres: deps.postgres.clone(),
            feeds: deps.feeds(),
        }),
    )?;

    Ok(())
}

// ============================================================================
// Deferred Follow-Up Job Enqueues (`ou_jobs` -> `QueueName::RecordCreatedFollowUp`)
// ============================================================================

async fn enqueue_follow_up_job(pool: &PgPool, job_name: &str, data: Value, idempotency_key: &str) {
    let payload = json!({
        "jobName": job_name,
        "data": data,
    });
    let queued = sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at")
           VALUES ($1, $2, 'queued', $3, NOW())
           ON CONFLICT DO NOTHING"#,
    )
    .bind(QueueName::RecordCreatedFollowUp.as_str())
    .bind(payload)
    .bind(idempotency_key)
    .execute(pool)
    .await;
    count_enqueue(
        QueueName::RecordCreatedFollowUp.as_str(),
        Enqueued::of_insert(&queued.as_ref().map(|done| done.rows_affected())),
    );
    if let Err(err) = queued {
        // Unit test DBs built solely from `baseline/schema.sql` may not have `ou_jobs`;
        // log loudly so production issues are always visible without aborting the record write.
        warn!(
            job_name,
            idempotency_key,
            error = %err,
            "Failed to enqueue follow-up job onto RecordCreatedFollowUp queue"
        );
    }
}

/// Writes in a record's feed that it moved into another state, and tells its channels: the updates
/// it was posted as, none when it was not posted.
///
/// A record that moves along with another is told with the rest of them
/// ([`super::moved_together`]). A writer that may not wait for a workspace - a monitor's evaluation
/// - has it posted by the record's follow-up queue (`deferStateChangeFeed`).
pub(crate) async fn tell_state_changed(
    ctx: HookContext<'_>,
    feeds: &RecordFeeds,
    pool: Option<&PgPool>,
    misc_data_props: &PgRow,
    state_change_id: &str,
    change: &StateChange<'_>,
) -> Option<Vec<WorkspaceUpdateKind>> {
    feeds.show_state(change).await;
    let mut post = feeds.state_change_post(ctx.service, change).await?;
    if moved_together::is_along(change) {
        post = post.for_its_feed_alone();
    }
    let posted_as = post.posted_as();
    let defers =
        change.props.is_root && misc_data_props.get("deferStateChangeFeed") == Some(&json!(true));
    match (pool, change.record.event_type.table()) {
        (Some(pool), Some(table)) if defers => {
            let record = &change.record;
            let key = format!(
                "record-state-change-follow-up:{table}:{}:{}",
                record.id.to_ascii_lowercase(),
                state_change_id.to_ascii_lowercase()
            );
            let job = json!({
                "recordType": table,
                "recordId": record.id,
                "projectId": record.project_id,
                "post": post.to_json(),
            });
            enqueue_follow_up_job(pool, RECORD_STATE_CHANGE_FOLLOW_UP_JOB, job, &key).await;
        }
        _ => {
            feeds
                .post_state_change(ctx.service, &change.record, post)
                .await;
        }
    }
    posted_as
}

/// Has the follow-up queue tell of the records `added_by` added to an episode at once: its feed and
/// channels, and each record's own feed (`EpisodeMembersAddedPost`).
pub(crate) async fn enqueue_episode_members_added_post(
    pool: Option<&PgPool>,
    project_id: &str,
    member_type: &str,
    episode_id: &str,
    record_ids: &[String],
    added_by: Option<&str>,
) {
    let (Some(pool), false) = (pool, record_ids.is_empty()) else {
        return;
    };
    let key = format!(
        "episode-members-added-post:{member_type}:{}:{}",
        episode_id.to_ascii_lowercase(),
        Uuid::new_v4()
    );
    enqueue_follow_up_job(
        pool,
        EPISODE_MEMBERS_ADDED_POST_JOB,
        json!({
            "projectId": project_id,
            "memberType": member_type,
            "episodeId": episode_id,
            "recordIds": record_ids,
            "addedByUserId": added_by,
        }),
        &key,
    )
    .await;
}

// ============================================================================
// Shared Feed Writers (Incident, Alert, Episodes, ScheduledMaintenance)
// ============================================================================

/// Which of the five feed-bearing record families a feed write targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FeedRecordKind {
    Incident,
    Alert,
    IncidentEpisode,
    AlertEpisode,
    ScheduledMaintenance,
}

impl FeedRecordKind {
    const fn feed(self) -> FeedTable {
        match self {
            Self::Incident => INCIDENT_FEED,
            Self::Alert => ALERT_FEED,
            Self::IncidentEpisode => INCIDENT_EPISODE_FEED,
            Self::AlertEpisode => ALERT_EPISODE_FEED,
            Self::ScheduledMaintenance => SCHEDULED_MAINTENANCE_FEED,
        }
    }
}

/// Writes an entry of a record's feed that its channels do not hear of.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn write_feed_entry(
    service: &PgService,
    kind: FeedRecordKind,
    project_id: &str,
    record_id: &str,
    event_type: &str,
    markdown: impl Into<String>,
    more_info: Option<String>,
    display_color: Option<String>,
    props: &InteractionProps,
) {
    if project_id.is_empty() || record_id.is_empty() {
        return;
    }
    let user_id = props.user_id.clone().filter(|id| !id.is_empty());
    let mut extra = PgRow::new();
    let api_key = FeedApiKeyActor::from_props(props);
    // Only an incident's feed keeps which API key made a change.
    if let Some(key) = api_key
        .api_key_id
        .filter(|_| kind == FeedRecordKind::Incident && user_id.is_none())
    {
        extra.insert("apiKeyId".to_string(), json!(key));
        extra.insert("apiKeyName".to_string(), json!(api_key.api_key_name));
    }
    let item = FeedItem {
        record_id: record_id.to_string(),
        project_id: project_id.to_string(),
        event_type: event_type.to_string(),
        feed_info_in_markdown: markdown.into(),
        more_information_in_markdown: more_info,
        display_color,
        user_id,
        posted_at: None,
        extra,
    };
    let _ = create_feed_item(service, kind.feed(), item).await;
}

/// Reads a user's display name (never an email address) for feed entries.
pub(crate) async fn read_user_display_name(ctx: HookContext<'_>, user_id: &str) -> String {
    if user_id.is_empty() {
        return "Somebody".to_string();
    }
    let rows = find_rows(
        ctx,
        "User",
        object([("_id", json!(user_id))]),
        columns(&["name", "email"]),
        None,
        1,
    )
    .await
    .unwrap_or_default();
    let Some(row) = rows.first() else {
        return "Somebody".to_string();
    };
    if let Some(name) = row
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains('@'))
    {
        return name.to_string();
    }
    if let Some(email) = row.get("email").and_then(Value::as_str) {
        if let Some((local, _)) = email.trim().split_once('@') {
            if !local.is_empty() {
                return local.to_string();
            }
        }
    }
    "User".to_string()
}

// ============================================================================
// Internal / Private Note Hooks (`#14421` Findings 3 & 6)
// ============================================================================

/// The hooks of one table of notes only the project's people read.
struct InternalNoteHooks {
    of: NoteTable,
    feeds: RecordFeeds,
}

#[async_trait]
impl ModelHooks for InternalNoteHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !is_set(&create_by.data, "postedAt") {
            create_by
                .data
                .insert("postedAt".to_string(), json!(Utc::now().to_rfc3339()));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        self.feeds
            .tell_note_posted(
                ctx.service,
                self.of,
                &created,
                &[],
                &on_create.create_by.props,
            )
            .await;
        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if is_set(&on_update.update_by.data, "note") {
            for &note_id in updated_ids {
                let props = &on_update.update_by.props;
                self.feeds
                    .tell_note_updated(ctx.service, self.of, note_id, &[], props)
                    .await;
            }
        }
        Ok(())
    }
}

// ============================================================================
// Owners added and removed (all 12 owner tables)
// ============================================================================

/// A table of the owners of one kind of record.
#[derive(Debug, Clone, Copy)]
struct OwnerTable {
    table: &'static str,
    record_type: WorkspaceEventType,
    record_column: &'static str,
    owner: OwnerKind,
}

const OWNER_TABLES: [OwnerTable; 12] = {
    use OwnerKind::{Team, User};
    use WorkspaceEventType as Record;
    const fn of(
        table: &'static str,
        record_type: Record,
        record_column: &'static str,
        owner: OwnerKind,
    ) -> OwnerTable {
        OwnerTable {
            table,
            record_type,
            record_column,
            owner,
        }
    }
    [
        of("IncidentOwnerUser", Record::Incident, "incidentId", User),
        of("IncidentOwnerTeam", Record::Incident, "incidentId", Team),
        of("AlertOwnerUser", Record::Alert, "alertId", User),
        of("AlertOwnerTeam", Record::Alert, "alertId", Team),
        of(
            "IncidentEpisodeOwnerUser",
            Record::IncidentEpisode,
            "incidentEpisodeId",
            User,
        ),
        of(
            "IncidentEpisodeOwnerTeam",
            Record::IncidentEpisode,
            "incidentEpisodeId",
            Team,
        ),
        of(
            "AlertEpisodeOwnerUser",
            Record::AlertEpisode,
            "alertEpisodeId",
            User,
        ),
        of(
            "AlertEpisodeOwnerTeam",
            Record::AlertEpisode,
            "alertEpisodeId",
            Team,
        ),
        of(
            "ScheduledMaintenanceOwnerUser",
            Record::ScheduledMaintenance,
            "scheduledMaintenanceId",
            User,
        ),
        of(
            "ScheduledMaintenanceOwnerTeam",
            Record::ScheduledMaintenance,
            "scheduledMaintenanceId",
            Team,
        ),
        of(
            "OnCallDutyPolicyOwnerUser",
            Record::OnCallDutyPolicy,
            "onCallDutyPolicyId",
            User,
        ),
        of(
            "OnCallDutyPolicyOwnerTeam",
            Record::OnCallDutyPolicy,
            "onCallDutyPolicyId",
            Team,
        ),
    ]
};

struct OwnerFeedHooks {
    of: OwnerTable,
    feeds: RecordFeeds,
}

#[derive(Debug)]
struct DeletedOwnerRows {
    rows: Vec<PgRow>,
}

impl OwnerFeedHooks {
    /// Writes in a record's feed that the owner of `row` was added to it or removed from it, and
    /// posts it in the record's channels. An owner nobody can name is not written about.
    async fn tell(
        &self,
        service: &PgService,
        row: &PgRow,
        is_removed: bool,
        made_by: Option<&str>,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let OwnerTable {
            record_type,
            record_column,
            owner,
            ..
        } = self.of;
        let record = WorkspaceRecord::new(
            id_of(row, "projectId"),
            record_type,
            id_of(row, record_column),
        );
        let owner_id = id_of(row, owner.column());
        if record.project_id.is_empty() || record.id.is_empty() || owner_id.is_empty() {
            return Ok(());
        }
        let (named, fact) = match owner {
            OwnerKind::User => {
                let dashboard = &self.feeds.dashboard_url;
                let project = Some(record.project_id.as_str());
                let user = user_markdown(service, dashboard, &owner_id, project).await?;
                (user, card_facts::owner_user(&owner_id))
            }
            OwnerKind::Team => {
                let team = team_name(service, &owner_id).await?.unwrap_or_default();
                (text_markdown(&team), card_facts::owner_team(&owner_id))
            }
        };
        if named.is_empty() {
            return Ok(());
        }
        let name = self.feeds.name(service, &record).await?.markdown();
        let said = owner_changed(owner, is_removed, MarkdownArg::Markdown(&named), &name);
        let entry = if is_removed {
            RecordEntry::new(owner.removed_event_type(), said).color(RED_500)
        } else {
            RecordEntry::new(owner.added_event_type(), said)
                .color(GRAY_500)
                .shown_on_card_as(vec![fact])
        };
        let entry = entry.made_by(made_by, props).posted_with_author();
        self.feeds.write(service, &record, entry).await;
        Ok(())
    }

    /// Adds a new owner to the record's channels whose rules add its owners, in the background.
    async fn invite(&self, row: &PgRow) {
        let messaging = Arc::clone(&self.feeds.workspace_messaging);
        let record = WorkspaceRecord::new(
            id_of(row, "projectId"),
            self.of.record_type,
            id_of(row, self.of.record_column),
        );
        let owners = vec![id_of(row, self.of.owner.column())];
        let owner = self.of.owner;
        in_background(async move {
            match owner {
                OwnerKind::User => {
                    let reason = WorkspaceInviteReason::Owners;
                    messaging.invite_users(&record, &owners, reason).await;
                }
                OwnerKind::Team => messaging.invite_teams(&record, &owners).await,
            }
        })
        .await;
    }

    fn log_failure(&self, told: Result<(), DbError>) {
        if let Err(err) = told {
            error!(
                table = self.of.table,
                error = %err,
                "an owner added or removed could not be written in its record's feed"
            );
        }
    }
}

#[async_trait]
impl ModelHooks for OwnerFeedHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let made_by = created.get("createdByUserId").and_then(Value::as_str);
        let props = &on_create.create_by.props;
        self.log_failure(
            self.tell(ctx.service, &created, false, made_by, props)
                .await,
        );
        self.invite(&created).await;
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = columns(&[
            "_id",
            "projectId",
            self.of.record_column,
            self.of.owner.column(),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(DeletedOwnerRows { rows }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carried) = on_delete.carry_forward.take::<DeletedOwnerRows>() else {
            return Ok(());
        };
        let props = &on_delete.delete_by.props;
        for row in carried.rows {
            let id = id_of(&row, "_id");
            if deleted_ids
                .iter()
                .any(|deleted| deleted.to_string().eq_ignore_ascii_case(&id))
            {
                self.log_failure(self.tell(ctx.service, &row, true, None, props).await);
            }
        }
        Ok(())
    }
}

// ============================================================================
// Episode Member Feed Hooks (`IncidentEpisodeMember`, `AlertEpisodeMember`)
// ============================================================================

struct EpisodeMemberFeedHooks {
    is_incident: bool,
    postgres: Option<PgPool>,
    feeds: RecordFeeds,
}

impl EpisodeMemberFeedHooks {
    /// The columns a member names its episode and its record by.
    const fn columns(&self) -> (&'static str, &'static str) {
        if self.is_incident {
            ("incidentEpisodeId", "incidentId")
        } else {
            ("alertEpisodeId", "alertId")
        }
    }

    /// The episode as its channels know it.
    fn episode(&self, project_id: &str, episode_id: &str) -> WorkspaceRecord {
        let kind = if self.is_incident {
            WorkspaceEventType::IncidentEpisode
        } else {
            WorkspaceEventType::AlertEpisode
        };
        WorkspaceRecord::new(project_id, kind, episode_id)
    }
}

#[derive(Debug)]
struct DeletedEpisodeMembers {
    rows: Vec<PgRow>,
}

/// Builds an internal root `InteractionProps` that preserves caller actor attribution (`user_id`,
/// `api_key_id`, `api_key_name`, `user_type`, `request_id`) and tenant scope so `PgService`
/// audit logs, user attribution columns, and feed author rendering reflect who asked for the
/// write while skipping redundant caller RBAC checks that were already enforced up front.
pub(crate) fn actor_root_props(project_id: &str, caller: &InteractionProps) -> InteractionProps {
    let mut props = InteractionProps::root();
    props.tenant_id = Some(project_id.to_string());
    props.user_id = caller.user_id.clone();
    props.user_type = caller.user_type;
    props.api_key_id = caller.api_key_id.clone();
    props.api_key_name = caller.api_key_name.clone();
    props.mcp_oauth_grant_id = caller.mcp_oauth_grant_id.clone();
    props.mcp_client_name = caller.mcp_client_name.clone();
    props.workflow_id = caller.workflow_id.clone();
    props.workflow_name = caller.workflow_name.clone();
    props.request_id = caller.request_id.clone();
    props
}

/// Returns `true` when either the episode or the member incident/alert is private (fail-closed
/// on missing/unknown rows) so workflow triggers are never emitted for private records.
async fn is_episode_member_private(
    pool: &PgPool,
    is_incident: bool,
    episode_id: Uuid,
    record_id: Uuid,
) -> Result<bool, DbError> {
    let (ep_table, rec_table) = if is_incident {
        ("IncidentEpisode", "Incident")
    } else {
        ("AlertEpisode", "Alert")
    };
    let ep_private: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COALESCE("isPrivate", FALSE) FROM "{ep_table}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(episode_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    if ep_private != Some(false) {
        return Ok(true);
    }
    let rec_private: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COALESCE("isPrivate", FALSE) FROM "{rec_table}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(record_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    Ok(rec_private != Some(false))
}

/// Returns the most severe severity ID (lowest `order`) among `record_ids`, matching Node's
/// `IncidentEpisodeMemberService.getMostSevereSeverityId` / `AlertEpisodeMemberService`.
pub(crate) async fn most_severe_severity_of_records(
    pool: &PgPool,
    is_incident: bool,
    record_ids: &[Uuid],
) -> Result<Option<Uuid>, DbError> {
    if record_ids.is_empty() {
        return Ok(None);
    }
    let (rec_table, sev_col, sev_table) = if is_incident {
        ("Incident", "incidentSeverityId", "IncidentSeverity")
    } else {
        ("Alert", "alertSeverityId", "AlertSeverity")
    };
    let sev_id: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT s."_id"
           FROM "{rec_table}" r
           JOIN "{sev_table}" s ON s."_id" = r."{sev_col}" AND s."deletedAt" IS NULL
           WHERE r."_id" = ANY($1::uuid[]) AND r."deletedAt" IS NULL
           ORDER BY COALESCE(s."order", 1000) ASC, s."_id" ASC
           LIMIT 1"#
    )))
    .bind(record_ids)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    Ok(sev_id)
}

/// Recounts live episode members, updates `incidentCount`/`alertCount`, `last*AddedAt` (when
/// `added` is true), and re-renders count-based title/description templates without triggering
/// episode update hooks (matching Node's `countIncidentsAdded` / `countAlertsAdded`).
/// Returns the updated member count.
pub(crate) async fn sync_episode_count_and_templates(
    pool: &PgPool,
    is_incident: bool,
    project_id: Uuid,
    episode_id: Uuid,
    added: bool,
) -> Result<i32, DbError> {
    let (ep_table, member_table, ep_col, rec_col, rec_table, count_col, last_col, kind) =
        if is_incident {
            (
                "IncidentEpisode",
                "IncidentEpisodeMember",
                "incidentEpisodeId",
                "incidentId",
                "Incident",
                "incidentCount",
                "lastIncidentAddedAt",
                EpisodeKind::Incident,
            )
        } else {
            (
                "AlertEpisode",
                "AlertEpisodeMember",
                "alertEpisodeId",
                "alertId",
                "Alert",
                "alertCount",
                "lastAlertAddedAt",
                EpisodeKind::Alert,
            )
        };

    let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COUNT(*)::bigint
           FROM "{member_table}" m
           JOIN "{rec_table}" r ON r."_id" = m."{rec_col}" AND r."deletedAt" IS NULL
           WHERE m."{ep_col}" = $1 AND m."deletedAt" IS NULL"#
    )))
    .bind(episode_id)
    .fetch_one(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let count_i32 = i32::try_from(count.max(0)).unwrap_or(i32::MAX);
    let count_usize = usize::try_from(count.max(0)).unwrap_or(0);

    let ep_row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "titleTemplate", "descriptionTemplate"
           FROM "{ep_table}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(episode_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let Some(ep_row) = ep_row else {
        return Ok(count_i32);
    };
    let title_template: Option<String> = ep_row.try_get("titleTemplate").ok().flatten();
    let desc_template: Option<String> = ep_row.try_get("descriptionTemplate").ok().flatten();

    let rendered_title = title_template
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|tpl| {
            let r = EpisodeTemplateVariables::render_with_count(tpl, kind, count_usize.max(1));
            EpisodeTemplateVariables::fit_episode_title(&r)
        })
        .filter(|s| !s.is_empty());
    let rendered_desc = desc_template
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|tpl| EpisodeTemplateVariables::render_with_count(tpl, kind, count_usize.max(1)));

    let now = Utc::now();
    if added {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{ep_table}"
               SET "{count_col}" = $2,
                   "{last_col}" = GREATEST(COALESCE("{last_col}", $3), $3),
                   "title" = COALESCE($4, "title"),
                   "description" = COALESCE($5, "description"),
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        )))
        .bind(episode_id)
        .bind(count_i32)
        .bind(now)
        .bind(rendered_title)
        .bind(rendered_desc)
        .execute(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    } else {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{ep_table}"
               SET "{count_col}" = $2,
                   "title" = COALESCE($3, "title"),
                   "description" = COALESCE($4, "description"),
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        )))
        .bind(episode_id)
        .bind(count_i32)
        .bind(rendered_title)
        .bind(rendered_desc)
        .execute(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    }
    Ok(count_i32)
}

/// Raises the episode's severity through `PgService::update_by` when any record in `record_ids`
/// has a strictly higher severity (lower `order`) than the episode's current severity (or the
/// episode has none), matching Node's `IncidentEpisodeService.updateEpisodeSeverity(..., true)` /
/// `AlertEpisodeService.updateEpisodeSeverity(..., true)` so feed entries, waiting on-call rule
/// re-evaluation, and `On Update` workflows fire on actual severity increases.
pub(crate) async fn raise_episode_severity_via_service(
    pool: &PgPool,
    service: &PgService,
    is_incident: bool,
    project_id: Uuid,
    episode_id: Uuid,
    record_ids: &[Uuid],
    caller: &InteractionProps,
) -> Result<bool, DbError> {
    let Some(candidate_sev) =
        most_severe_severity_of_records(pool, is_incident, record_ids).await?
    else {
        return Ok(false);
    };
    let (ep_table, sev_col, sev_table) = if is_incident {
        ("IncidentEpisode", "incidentSeverityId", "IncidentSeverity")
    } else {
        ("AlertEpisode", "alertSeverityId", "AlertSeverity")
    };
    let current_sev: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{sev_col}" FROM "{ep_table}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(episode_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?
    .flatten();

    let should_raise = match current_sev {
        None => true,
        Some(cur) if cur == candidate_sev => false,
        Some(cur) => {
            let orders: Vec<(Uuid, i32)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT "_id", COALESCE("order", 1000)::int FROM "{sev_table}"
                   WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#
            )))
            .bind(&[cur, candidate_sev][..])
            .fetch_all(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            let cand_order = orders
                .iter()
                .find(|(id, _)| *id == candidate_sev)
                .map(|(_, o)| *o);
            let cur_order = orders.iter().find(|(id, _)| *id == cur).map(|(_, o)| *o);
            match (cand_order, cur_order) {
                (Some(cand), Some(cur_o)) => cand < cur_o,
                (Some(_), None) => true,
                _ => false,
            }
        }
    };
    if !should_raise {
        return Ok(false);
    }

    let Some(ep_desc) = find_table(ep_table) else {
        return Ok(false);
    };
    let mut data = PgRow::new();
    data.insert(sev_col.to_string(), json!(candidate_sev.to_string()));
    let props = actor_root_props(&project_id.to_string(), caller);
    let _ = service
        .update_by(ep_desc, UpdateBy::by_id(episode_id, data, props))
        .await?;
    Ok(true)
}

/// Updates an incident's `incidentEpisodeId` or alert's `alertEpisodeId` through
/// `PgService::update_by` so `On Update Incident` / `On Update Alert` workflows watching that
/// column fire (matching Node's `IncidentService.updateOneById` / `AlertService.updateOneById`).
async fn update_record_episode_pointer_via_service(
    service: &PgService,
    is_incident: bool,
    project_id: &str,
    record_id: Uuid,
    episode_id: Option<Uuid>,
    caller: &InteractionProps,
) -> Result<(), DbError> {
    let (rec_table, ep_col) = if is_incident {
        ("Incident", "incidentEpisodeId")
    } else {
        ("Alert", "alertEpisodeId")
    };
    let Some(table) = find_table(rec_table) else {
        return Ok(());
    };
    let mut data = PgRow::new();
    data.insert(
        ep_col.to_string(),
        match episode_id {
            Some(ep) => Value::String(ep.to_string()),
            None => Value::Null,
        },
    );
    let props = actor_root_props(project_id, caller);
    let _ = service
        .update_by(table, UpdateBy::by_id(record_id, data, props))
        .await?;
    Ok(())
}

/// Synchronizes episode member pointer (`incidentEpisodeId`/`alertEpisodeId`), member count,
/// `last*AddedAt`, episode severity elevation, and count-based title/description templates after
/// adding or removing a member (`#14419` Finding 8).
pub(crate) async fn sync_episode_after_member_change(
    pool: &PgPool,
    is_incident: bool,
    project_id: Uuid,
    episode_id: Uuid,
    record_id: Option<Uuid>,
    added: bool,
) -> Result<(), DbError> {
    let (
        ep_table,
        member_table,
        ep_col,
        rec_col,
        rec_table,
        count_col,
        last_col,
        sev_col,
        sev_table,
        kind,
    ) = if is_incident {
        (
            "IncidentEpisode",
            "IncidentEpisodeMember",
            "incidentEpisodeId",
            "incidentId",
            "Incident",
            "incidentCount",
            "lastIncidentAddedAt",
            "incidentSeverityId",
            "IncidentSeverity",
            EpisodeKind::Incident,
        )
    } else {
        (
            "AlertEpisode",
            "AlertEpisodeMember",
            "alertEpisodeId",
            "alertId",
            "Alert",
            "alertCount",
            "lastAlertAddedAt",
            "alertSeverityId",
            "AlertSeverity",
            EpisodeKind::Alert,
        )
    };

    // 1. Update record's direct episode pointer (`incidentEpisodeId` / `alertEpisodeId`).
    if let Some(rec_uuid) = record_id {
        if added {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{rec_table}"
                   SET "{ep_col}" = $1, "updatedAt" = NOW(), "version" = "version" + 1
                   WHERE "_id" = $2 AND "deletedAt" IS NULL"#
            )))
            .bind(episode_id)
            .bind(rec_uuid)
            .execute(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
        } else {
            let fallback_ep: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT "{ep_col}"
                   FROM "{member_table}"
                   WHERE "{rec_col}" = $1
                     AND "deletedAt" IS NULL
                   ORDER BY "addedAt" DESC, "createdAt" DESC
                   LIMIT 1"#
            )))
            .bind(rec_uuid)
            .fetch_optional(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;

            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{rec_table}"
                   SET "{ep_col}" = $1, "updatedAt" = NOW(), "version" = "version" + 1
                   WHERE "_id" = $2 AND "deletedAt" IS NULL"#
            )))
            .bind(fallback_ep)
            .bind(rec_uuid)
            .execute(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
        }
    }

    // 2. Recount live members.
    let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COUNT(*)::bigint
           FROM "{member_table}" m
           JOIN "{rec_table}" r ON r."_id" = m."{rec_col}" AND r."deletedAt" IS NULL
           WHERE m."{ep_col}" = $1 AND m."deletedAt" IS NULL"#
    )))
    .bind(episode_id)
    .fetch_one(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let count_i32 = i32::try_from(count.max(0)).unwrap_or(i32::MAX);
    let count_usize = usize::try_from(count.max(0)).unwrap_or(0);

    // 3. Load current episode templates & severity.
    let ep_row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{sev_col}", "titleTemplate", "descriptionTemplate"
           FROM "{ep_table}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(episode_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let Some(ep_row) = ep_row else {
        return Ok(());
    };
    let current_sev: Option<Uuid> = ep_row.try_get(sev_col).ok().flatten();
    let title_template: Option<String> = ep_row.try_get("titleTemplate").ok().flatten();
    let desc_template: Option<String> = ep_row.try_get("descriptionTemplate").ok().flatten();

    // 4. Raise episode severity if the newly added member has a higher severity (lower `order`).
    let mut new_sev = current_sev;
    if added {
        if let Some(rec_uuid) = record_id {
            let rec_sev: Option<(Uuid, i32)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT s."_id", COALESCE(s."order", 1000)::int
                   FROM "{rec_table}" r
                   JOIN "{sev_table}" s ON s."_id" = r."{sev_col}" AND s."deletedAt" IS NULL
                   WHERE r."_id" = $1 AND r."deletedAt" IS NULL"#
            )))
            .bind(rec_uuid)
            .fetch_optional(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;

            if let Some((rec_sev_id, rec_order)) = rec_sev {
                let should_raise = match current_sev {
                    None => true,
                    Some(cur_id) if cur_id == rec_sev_id => false,
                    Some(cur_id) => {
                        let cur_order: Option<i32> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                            r#"SELECT COALESCE("order", 1000)::int FROM "{sev_table}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
                        )))
                        .bind(cur_id)
                        .fetch_optional(pool)
                        .await
                        .map_err(|e| DbError::Database(e.to_string()))?;
                        cur_order.is_none_or(|co| rec_order < co)
                    }
                };
                if should_raise {
                    new_sev = Some(rec_sev_id);
                }
            }
        }
    }

    // 5. Re-render title / description templates if present.
    let rendered_title = title_template
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|tpl| {
            let r = EpisodeTemplateVariables::render_with_count(tpl, kind, count_usize.max(1));
            EpisodeTemplateVariables::fit_episode_title(&r)
        })
        .filter(|s| !s.is_empty());
    let rendered_desc = desc_template
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|tpl| EpisodeTemplateVariables::render_with_count(tpl, kind, count_usize.max(1)));

    let now = Utc::now();
    if added {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{ep_table}"
               SET "{count_col}" = $2,
                   "{last_col}" = GREATEST(COALESCE("{last_col}", $3), $3),
                   "{sev_col}" = COALESCE($4, "{sev_col}"),
                   "title" = COALESCE($5, "title"),
                   "description" = COALESCE($6, "description"),
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        )))
        .bind(episode_id)
        .bind(count_i32)
        .bind(now)
        .bind(new_sev)
        .bind(rendered_title)
        .bind(rendered_desc)
        .execute(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    } else {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{ep_table}"
               SET "{count_col}" = $2,
                   "title" = COALESCE($3, "title"),
                   "description" = COALESCE($4, "description"),
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        )))
        .bind(episode_id)
        .bind(count_i32)
        .bind(rendered_title)
        .bind(rendered_desc)
        .execute(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    }

    Ok(())
}

#[async_trait]
impl ModelHooks for EpisodeMemberFeedHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let (ep_col, rec_col, member_table, limit_col, owners_notified_col, noun) =
            if self.is_incident {
                (
                    "incidentEpisodeId",
                    "incidentId",
                    "IncidentEpisodeMember",
                    "limitIncidentsToOneEpisode",
                    "isOwnerNotifiedOfIncidentAdded",
                    "incident",
                )
            } else {
                (
                    "alertEpisodeId",
                    "alertId",
                    "AlertEpisodeMember",
                    "limitAlertsToOneEpisode",
                    "isOwnerNotifiedOfAlertAdded",
                    "alert",
                )
            };

        if !is_set(&create_by.data, "addedAt") {
            create_by
                .data
                .insert("addedAt".to_string(), json!(Utc::now().to_rfc3339()));
        }
        if !create_by.props.is_root {
            if let Some(uid) = &create_by.props.user_id {
                create_by
                    .data
                    .insert("addedByUserId".to_string(), Value::String(uid.clone()));
            }
        }

        let ep_id = id_of(&create_by.data, ep_col);
        let rec_id = id_of(&create_by.data, rec_col);
        let project_id =
            project_of(&create_by.data, create_by.props.tenant_id.as_deref()).unwrap_or_default();

        if let (Some(pool), Ok(proj_uuid), Ok(ep_uuid), Ok(rec_uuid)) = (
            self.postgres.as_ref(),
            Uuid::parse_str(&project_id),
            Uuid::parse_str(&ep_id),
            Uuid::parse_str(&rec_id),
        ) {
            let dup: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "{member_table}"
                       WHERE "{ep_col}" = $1
                         AND "{rec_col}" = $2
                         AND "deletedAt" IS NULL
                   )"#
            )))
            .bind(ep_uuid)
            .bind(rec_uuid)
            .fetch_one(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            if dup {
                return refuse(format!("This {noun} is already a member of this episode."));
            }

            let in_other: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "{member_table}"
                       WHERE "{rec_col}" = $1
                         AND "{ep_col}" <> $2
                         AND "deletedAt" IS NULL
                   )"#
            )))
            .bind(rec_uuid)
            .bind(ep_uuid)
            .fetch_one(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;

            let limit_one: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT COALESCE("{limit_col}", FALSE)
                   FROM "Project"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            )))
            .bind(proj_uuid)
            .fetch_optional(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?
            .unwrap_or(false);
            if limit_one && in_other {
                return refuse(format!(
                    "This {noun} is already in another episode, and this project allows each {noun} in only one episode."
                ));
            }

            if !is_set(&create_by.data, "isFirstMembership") {
                create_by
                    .data
                    .insert("isFirstMembership".to_string(), Value::Bool(!in_other));
            }
            if !is_set(&create_by.data, owners_notified_col) {
                let any_member: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    r#"SELECT EXISTS(
                           SELECT 1 FROM "{member_table}"
                           WHERE "{ep_col}" = $1 AND "deletedAt" IS NULL
                       )"#
                )))
                .bind(ep_uuid)
                .fetch_one(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
                if !any_member {
                    create_by
                        .data
                        .insert(owners_notified_col.to_string(), Value::Bool(true));
                }
            }
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let project_id = id_of(&created, "projectId");
        let (ep_col, rec_col) = self.columns();
        let ep_id = id_of(&created, ep_col);
        let rec_id = id_of(&created, rec_col);
        if project_id.is_empty() || ep_id.is_empty() || rec_id.is_empty() {
            return Ok(created);
        }

        // One of several records added at once (`EpisodeMembersBatch`): the caller updates the
        // episode count, writes the consolidated feed entry, and raises severity once.
        let misc = &on_create.create_by.misc_data_props;
        let is_added_together = on_create.create_by.props.is_root
            && misc.get(EPISODE_MEMBERS_ADDED_TOGETHER) == Some(&Value::Bool(true));

        if let (Some(pool), Ok(proj_uuid), Ok(ep_uuid), Ok(rec_uuid)) = (
            self.postgres.as_ref(),
            Uuid::parse_str(&project_id),
            Uuid::parse_str(&ep_id),
            Uuid::parse_str(&rec_id),
        ) {
            // Private incidents, alerts, or episodes must never fire member workflows (fail-closed).
            match is_episode_member_private(pool, self.is_incident, ep_uuid, rec_uuid).await {
                Ok(true) | Err(_) => {
                    on_create.starts_workflows = false;
                }
                Ok(false) => {}
            }

            // Mirror `incidentEpisodeId` / `alertEpisodeId` on the incident/alert through
            // `PgService::update_by` so `On Update Incident` / `On Update Alert` watching that
            // column fires (Node's `IncidentEpisodeMemberService.onCreateSuccess`).
            if let Err(err) = update_record_episode_pointer_via_service(
                ctx.service,
                self.is_incident,
                &project_id,
                rec_uuid,
                Some(ep_uuid),
                &on_create.create_by.props,
            )
            .await
            {
                error!(
                    episode_id = %ep_uuid,
                    record_id = %rec_uuid,
                    error = %err,
                    "Failed updating record episode pointer after member create"
                );
            }

            if !is_added_together {
                if let Err(err) = sync_episode_count_and_templates(
                    pool,
                    self.is_incident,
                    proj_uuid,
                    ep_uuid,
                    true,
                )
                .await
                {
                    error!(
                        episode_id = %ep_uuid,
                        record_id = %rec_uuid,
                        error = %err,
                        "Failed syncing episode count/templates after member create"
                    );
                }
            }
        }

        if is_added_together {
            return Ok(created);
        }

        self.feeds
            .tell_members_added(
                ctx.service,
                &self.episode(&project_id, &ep_id),
                std::slice::from_ref(&rec_id),
                created.get("addedByUserId").and_then(Value::as_str),
                &on_create.create_by.props,
            )
            .await;

        if let (Some(pool), Ok(proj_uuid), Ok(ep_uuid), Ok(rec_uuid)) = (
            self.postgres.as_ref(),
            Uuid::parse_str(&project_id),
            Uuid::parse_str(&ep_id),
            Uuid::parse_str(&rec_id),
        ) {
            if let Err(err) = raise_episode_severity_via_service(
                pool,
                ctx.service,
                self.is_incident,
                proj_uuid,
                ep_uuid,
                &[rec_uuid],
                &on_create.create_by.props,
            )
            .await
            {
                error!(
                    episode_id = %ep_uuid,
                    record_id = %rec_uuid,
                    error = %err,
                    "Failed raising episode severity after member create"
                );
            }
        }

        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let (ep_col, rec_col) = self.columns();
        let select = columns(&["_id", "projectId", ep_col, rec_col]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(DeletedEpisodeMembers { rows }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        let Some(carried) = on_delete.carry_forward.take::<DeletedEpisodeMembers>() else {
            return Ok(());
        };
        let (ep_col, rec_col) = self.columns();
        let deleted_set: HashSet<String> = deleted_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();
        for row in carried.rows {
            if !deleted_set.contains(&id_of(&row, "_id").to_ascii_lowercase()) {
                continue;
            }
            let project_id = id_of(&row, "projectId");
            let ep_id = id_of(&row, ep_col);
            let rec_id = id_of(&row, rec_col);
            if project_id.is_empty() || ep_id.is_empty() {
                continue;
            }
            if let (Some(pool), Ok(proj_uuid), Ok(ep_uuid)) = (
                self.postgres.as_ref(),
                Uuid::parse_str(&project_id),
                Uuid::parse_str(&ep_id),
            ) {
                let rec_uuid = Uuid::parse_str(&rec_id).ok();
                if let Err(err) = sync_episode_after_member_change(
                    pool,
                    self.is_incident,
                    proj_uuid,
                    ep_uuid,
                    rec_uuid,
                    false,
                )
                .await
                {
                    error!(
                        episode_id = %ep_uuid,
                        record_id = %rec_id,
                        error = %err,
                        "Failed syncing episode after member delete"
                    );
                }
            }
            self.feeds
                .tell_member_removed(
                    ctx.service,
                    &self.episode(&project_id, &ep_id),
                    &rec_id,
                    &on_delete.delete_by.props,
                )
                .await;
        }
        Ok(())
    }
}

// ============================================================================
// ScheduledMaintenance Lifecycle: Rules, Reminders, Feed & Delete Monitor Release
// ============================================================================

const SCHEDULED_MAINTENANCE_OWNER_PICKS: OwnerPicks<'static> = OwnerPicks {
    owner_user_table: "ScheduledMaintenanceOwnerUser",
    owner_team_table: "ScheduledMaintenanceOwnerTeam",
    record_column: "scheduledMaintenanceId",
};

struct ScheduledMaintenanceLifecycleHooks {
    postgres: Option<PgPool>,
    feeds: RecordFeeds,
}

#[derive(Debug)]
struct DeletedMaintenanceEvents {
    events: Vec<(String, String, Vec<String>)>,
}

#[derive(Debug)]
struct UpdatedMaintenanceSnapshot {
    rows: Vec<PgRow>,
}

#[async_trait]
impl ModelHooks for ScheduledMaintenanceLifecycleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_owners_picked_on_create(
            ctx,
            SCHEDULED_MAINTENANCE_OWNER_PICKS,
            &create_by.data,
            &create_by.misc_data_props,
            &create_by.props,
        )
        .await?;

        if !create_by
            .data
            .contains_key("nextSubscriberNotificationBeforeTheEventAt")
        {
            if let Some(next_at) = lifecycle::compute_next_subscriber_reminder_for_maintenance(
                &create_by.data,
                Utc::now(),
            ) {
                create_by.data.insert(
                    "nextSubscriberNotificationBeforeTheEventAt".to_string(),
                    json!(next_at.to_rfc3339()),
                );
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let project_id = project_of(&created, on_create.create_by.props.tenant_id.as_deref())
            .unwrap_or_default();
        let event_id = id_of(&created, "_id");

        if !project_id.is_empty() && !event_id.is_empty() {
            let record = WorkspaceRecord::new(
                project_id.as_str(),
                WorkspaceEventType::ScheduledMaintenance,
                event_id.as_str(),
            );
            // What the create says about the event waits for its Created message in its channels.
            record_follow_up::hold(self.postgres.as_ref(), &record).await;
            let misc = &on_create.create_by.misc_data_props;
            let notifies =
                on_create.create_by.props.is_root && misc.get("notifyOwners") == Some(&json!(true));
            if let Err(err) = add_owners(
                ctx,
                SCHEDULED_MAINTENANCE_OWNER_PICKS,
                &event_id,
                &project_id,
                misc,
                &on_create.create_by.props,
                Some(!notifies),
            )
            .await
            {
                error!(
                    event_id,
                    project_id,
                    error = %err,
                    "Add owners failed in ScheduledMaintenance.onCreateSuccess"
                );
            }

            if let (Some(pool), Ok(proj_uuid), Ok(ev_uuid)) = (
                self.postgres.as_ref(),
                Uuid::parse_str(&project_id),
                Uuid::parse_str(&event_id),
            ) {
                if let Err(err) = apply_label_rules(
                    pool,
                    RuleRecordKind::ScheduledMaintenance,
                    proj_uuid,
                    ev_uuid,
                )
                .await
                {
                    error!(event_id, project_id, error = %err, "Label rules failed on ScheduledMaintenance create");
                }
                if let Err(err) = apply_owner_rules(
                    pool,
                    ctx.service,
                    RuleRecordKind::ScheduledMaintenance,
                    proj_uuid,
                    ev_uuid,
                )
                .await
                {
                    error!(event_id, project_id, error = %err, "Owner rules failed on ScheduledMaintenance create");
                }
                if let Err(err) = apply_runbook_rules(
                    pool,
                    RuleRecordKind::ScheduledMaintenance,
                    proj_uuid,
                    ev_uuid,
                )
                .await
                {
                    error!(event_id, project_id, error = %err, "Runbook rules failed on ScheduledMaintenance create");
                }
                if let Err(err) = refresh_reminder_schedule(
                    pool,
                    ReminderRecordKind::ScheduledMaintenance,
                    proj_uuid,
                    ev_uuid,
                    Utc::now(),
                )
                .await
                {
                    error!(event_id, project_id, error = %err, "Reminder schedule refresh failed on ScheduledMaintenance create");
                }
            }

            self.feeds
                .write_created(ctx.service, &record, &on_create.create_by.props)
                .await;
            record_follow_up::let_go(self.postgres.as_ref(), &record, false).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // A state the update writes moves the event: held to its timeline's rule before
        // anything is written.
        SCHEDULED_MAINTENANCE_STATE
            .check_move(ctx, &mut update_by)
            .await?;
        lifecycle::resolve_maintenance_subscriber_reminder_on_update(ctx, &mut update_by).await?;

        let watches = update_by.data.contains_key("title")
            || update_by.data.contains_key("description")
            || update_by.data.contains_key("startsAt")
            || update_by.data.contains_key("endsAt")
            || update_by.data.contains_key("labels")
            || update_by.data.contains_key("monitors")
            || update_by.data.contains_key("enableReminders");
        if !watches {
            return Ok(OnUpdate::new(update_by));
        }
        let select = columns(&["_id", "projectId", "title"]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(UpdatedMaintenanceSnapshot { rows }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        // A state the update wrote is a change of the event's state, recorded on its timeline.
        let _ = SCHEDULED_MAINTENANCE_STATE
            .record_move(ctx, &on_update.update_by, updated_ids)
            .await?;
        let Some(snapshot) = on_update.carry_forward.take::<UpdatedMaintenanceSnapshot>() else {
            return Ok(());
        };
        let mut changed_fields: Vec<&str> = Vec::new();
        for (col, label) in [
            ("title", "title"),
            ("description", "description"),
            ("startsAt", "start time"),
            ("endsAt", "end time"),
        ] {
            if on_update.update_by.data.contains_key(col) {
                changed_fields.push(label);
            }
        }
        let affects_rules = on_update.update_by.data.contains_key("title")
            || on_update.update_by.data.contains_key("description")
            || on_update.update_by.data.contains_key("labels")
            || on_update.update_by.data.contains_key("monitors");
        let affects_reminders =
            affects_rules || on_update.update_by.data.contains_key("enableReminders");

        let updated_set: HashSet<String> = updated_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();
        let now = Utc::now();
        for row in snapshot.rows {
            let id = id_of(&row, "_id");
            if !updated_set.contains(&id.to_ascii_lowercase()) {
                continue;
            }
            let project_id = id_of(&row, "projectId");
            if project_id.is_empty() || id.is_empty() {
                continue;
            }
            if !changed_fields.is_empty() {
                let summary = format!(
                    "Scheduled maintenance {} updated.",
                    changed_fields.join(", ")
                );
                write_feed_entry(
                    ctx.service,
                    FeedRecordKind::ScheduledMaintenance,
                    &project_id,
                    &id,
                    "ScheduledMaintenanceUpdated",
                    &summary,
                    None,
                    Some(BLUE_500.to_string()),
                    &on_update.update_by.props,
                )
                .await;
            }
            if let (Some(pool), Ok(proj_uuid), Ok(ev_uuid)) = (
                self.postgres.as_ref(),
                Uuid::parse_str(&project_id),
                Uuid::parse_str(&id),
            ) {
                if affects_rules {
                    if let Err(err) = apply_owner_rules(
                        pool,
                        ctx.service,
                        RuleRecordKind::ScheduledMaintenance,
                        proj_uuid,
                        ev_uuid,
                    )
                    .await
                    {
                        error!(event_id = %ev_uuid, project_id = %proj_uuid, error = %err, "Owner rules failed on ScheduledMaintenance update");
                    }
                }
                if affects_reminders {
                    if let Err(err) = refresh_reminder_schedule(
                        pool,
                        ReminderRecordKind::ScheduledMaintenance,
                        proj_uuid,
                        ev_uuid,
                        now,
                    )
                    .await
                    {
                        error!(event_id = %ev_uuid, project_id = %proj_uuid, error = %err, "Reminder schedule refresh failed on ScheduledMaintenance update");
                    }
                }
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = columns(&["_id", "projectId"]);
        select.insert("monitors".to_string(), json!({ "_id": true }));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let mut events = Vec::with_capacity(rows.len());
        for row in rows {
            let id = id_of(&row, "_id");
            let project_id = id_of(&row, "projectId");
            let monitor_ids = extract_relation_ids(row.get("monitors"));
            if !id.is_empty() && !project_id.is_empty() {
                events.push((id, project_id, monitor_ids));
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(DeletedMaintenanceEvents { events }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        let Some(carried) = on_delete.carry_forward.take::<DeletedMaintenanceEvents>() else {
            return Ok(());
        };
        let deleted_set: HashSet<String> = deleted_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();
        for (event_id, project_id, monitor_ids) in carried.events {
            if !deleted_set.contains(&event_id.to_ascii_lowercase()) || monitor_ids.is_empty() {
                continue;
            }
            if let Err(err) = release_monitors_for_deleted_maintenance(
                ctx,
                self.postgres.as_ref(),
                &project_id,
                &monitor_ids,
            )
            .await
            {
                error!(
                    event_id,
                    project_id,
                    error = %err,
                    "Failed releasing monitors after ScheduledMaintenance delete"
                );
            }
        }
        Ok(())
    }
}

/// Extracts UUID strings from a M2M relation array (`[{ "_id": "..." }]` or `["..."]`).
pub(crate) fn extract_relation_ids(value: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if let Some(id) = read_id(item) {
            let lower = id.to_ascii_lowercase();
            if seen.insert(lower.clone()) {
                out.push(lower);
            }
        }
    }
    out
}

/// Gives back the monitors a deleted incident held, or those an update took off it
/// ([`give_monitors_back`]).
pub(crate) async fn release_monitors_for_incident(
    ctx: HookContext<'_>,
    pool: Option<&PgPool>,
    project_id: &str,
    monitor_ids: &[String],
) -> Result<(), DbError> {
    if monitor_ids.is_empty() {
        return Ok(());
    }
    let (Some(pool), Ok(proj_uuid)) = (pool, Uuid::parse_str(project_id)) else {
        return Ok(());
    };
    let mon_uuids: Vec<Uuid> = monitor_ids
        .iter()
        .filter_map(|s| Uuid::parse_str(s).ok())
        .collect();
    if mon_uuids.is_empty() {
        return Ok(());
    }
    let let_go = LetGo::Incident { starts_at: None };
    give_monitors_back(ctx.service, pool, proj_uuid, &mon_uuids, let_go)
        .await
        .map_err(|e| DbError::Database(e.to_string()))
}

/// Gives back the monitors a deleted maintenance event held, or those an update took off it
/// ([`give_monitors_back`]).
pub(crate) async fn release_monitors_for_deleted_maintenance(
    ctx: HookContext<'_>,
    pool: Option<&PgPool>,
    project_id: &str,
    monitor_ids: &[String],
) -> Result<(), DbError> {
    if monitor_ids.is_empty() {
        return Ok(());
    }
    let (Some(pool), Ok(proj_uuid)) = (pool, Uuid::parse_str(project_id)) else {
        return Ok(());
    };
    let mon_uuids: Vec<Uuid> = monitor_ids
        .iter()
        .filter_map(|s| Uuid::parse_str(s).ok())
        .collect();
    if mon_uuids.is_empty() {
        return Ok(());
    }
    give_monitors_back(
        ctx.service,
        pool,
        proj_uuid,
        &mon_uuids,
        LetGo::MaintenanceEvent,
    )
    .await
    .map_err(|e| DbError::Database(e.to_string()))
}
