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

use super::{columns, find_rows, id_of, is_set, object, project_of, table, IncidentsHookDeps};
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::relation_id::read as read_id;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, PgService, UpdateBy,
};
use ou_model_hooks::alert_episode_feed::{
    create_alert_episode_feed_item, AlertEpisodeFeedEventType, AlertEpisodeFeedItem,
};
use ou_model_hooks::alert_feed::{create_alert_feed_item, AlertFeedEventType, AlertFeedItem};
use ou_model_hooks::feed::{
    create_feed_item, FeedItem, BLUE_500, GRAY_500, ON_CALL_DUTY_POLICY_FEED, RED_500,
    SCHEDULED_MAINTENANCE_FEED,
};
use ou_model_hooks::incident_episode_feed::{
    create_incident_episode_feed_item, IncidentEpisodeFeedEventType, IncidentEpisodeFeedItem,
};
use ou_model_hooks::incident_feed::{
    create_incident_feed_item, FeedApiKeyActor, IncidentFeedEventType, IncidentFeedItem,
};
use ou_model_hooks::state_order;
use ou_workers::consumers::record_created_follow_up::{
    EPISODE_MEMBERS_ADDED_POST_JOB, RECORD_CREATED_FOLLOW_UP_JOB, RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
};
use ou_workers::queues::QueueName;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use tracing::{error, warn};
use uuid::Uuid;

/// Registers internal note, owner, episode-member, and scheduled maintenance feed & delete hooks.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    // Private / internal notes: default `postedAt` AND post `PrivateNote` feed entry.
    for kind in [
        InternalNoteKind::Incident,
        InternalNoteKind::Alert,
        InternalNoteKind::IncidentEpisode,
        InternalNoteKind::AlertEpisode,
        InternalNoteKind::ScheduledMaintenance,
    ] {
        registry.register_additional(kind.table(), Arc::new(InternalNoteHooks { kind }))?;
    }

    // Owner tables: post OwnerUserAdded/Removed and OwnerTeamAdded/Removed feed entries.
    for spec in OWNER_FEED_SPECS {
        registry.register_additional(spec.table, Arc::new(OwnerFeedHooks { spec }))?;
    }

    // Episode member tables: post IncidentAdded/Removed and AlertAdded/Removed feed entries
    // and enqueue `EpisodeMembersAddedPost` when deferred.
    registry.register_additional(
        "IncidentEpisodeMember",
        Arc::new(EpisodeMemberFeedHooks {
            is_incident: true,
            postgres: deps.postgres.clone(),
        }),
    )?;
    registry.register_additional(
        "AlertEpisodeMember",
        Arc::new(EpisodeMemberFeedHooks {
            is_incident: false,
            postgres: deps.postgres.clone(),
        }),
    )?;

    // ScheduledMaintenance: layer feed + delete monitor-release hooks on top of
    // `ou-model-hooks::resource_defaults::ScheduledMaintenanceHooks`.
    registry.register_additional(
        "ScheduledMaintenance",
        Arc::new(ScheduledMaintenanceLifecycleHooks {
            postgres: deps.postgres.clone(),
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
    if let Err(err) = sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at")
           VALUES ($1, $2, 'queued', $3, NOW())
           ON CONFLICT DO NOTHING"#,
    )
    .bind(QueueName::RecordCreatedFollowUp.as_str())
    .bind(payload)
    .bind(idempotency_key)
    .execute(pool)
    .await
    {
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

/// Enqueues `RecordCreatedFollowUp` onto `QueueName::RecordCreatedFollowUp`.
pub(crate) async fn enqueue_record_created_follow_up(
    pool: Option<&PgPool>,
    record_type: &str,
    record_id: &str,
) {
    let Some(pool) = pool else {
        return;
    };
    let key = format!(
        "record-created-follow-up:{record_type}:{}",
        record_id.to_ascii_lowercase()
    );
    enqueue_follow_up_job(
        pool,
        RECORD_CREATED_FOLLOW_UP_JOB,
        json!({
            "recordType": record_type,
            "recordId": record_id,
        }),
        &key,
    )
    .await;
}

/// Enqueues `RecordStateChangeFollowUp` onto `QueueName::RecordCreatedFollowUp`.
pub(crate) async fn enqueue_record_state_change_follow_up(
    pool: Option<&PgPool>,
    record_type: &str,
    record_id: &str,
    project_id: &str,
    state_change_id: &str,
    feed_info_in_markdown: &str,
    display_color: &str,
) {
    let Some(pool) = pool else {
        return;
    };
    let key = format!(
        "record-state-change-follow-up:{record_type}:{}:{}",
        record_id.to_ascii_lowercase(),
        state_change_id.to_ascii_lowercase()
    );
    enqueue_follow_up_job(
        pool,
        RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
        json!({
            "recordType": record_type,
            "recordId": record_id,
            "projectId": project_id,
            "post": {
                "feedInfoInMarkdown": feed_info_in_markdown,
                "displayColor": display_color,
                "postedAt": Utc::now().to_rfc3339(),
            },
        }),
        &key,
    )
    .await;
}

/// Enqueues `EpisodeMembersAddedPost` onto `QueueName::RecordCreatedFollowUp`.
pub(crate) async fn enqueue_episode_members_added_post(
    pool: Option<&PgPool>,
    member_type: &str,
    episode_id: &str,
    record_ids: &[String],
) {
    let Some(pool) = pool else {
        return;
    };
    if record_ids.is_empty() {
        return;
    }
    let key = format!(
        "episode-members-added-post:{member_type}:{}:{}",
        episode_id.to_ascii_lowercase(),
        Uuid::new_v4()
    );
    enqueue_follow_up_job(
        pool,
        EPISODE_MEMBERS_ADDED_POST_JOB,
        json!({
            "memberType": member_type,
            "episodeId": episode_id,
            "recordIds": record_ids,
        }),
        &key,
    )
    .await;
}

// ============================================================================
// Shared Feed Writers (Incident, Alert, Episodes, ScheduledMaintenance, OnCall)
// ============================================================================

/// Which of the six feed-bearing record families a feed write targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FeedRecordKind {
    Incident,
    Alert,
    IncidentEpisode,
    AlertEpisode,
    ScheduledMaintenance,
    OnCallDutyPolicy,
}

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
    let markdown = markdown.into();
    let actor_user = props.user_id.as_deref().filter(|id| !id.is_empty());
    let api_key = FeedApiKeyActor::from_props(props);
    match kind {
        FeedRecordKind::Incident => {
            let mut item = IncidentFeedItem::new(
                record_id,
                project_id,
                incident_event_type(event_type),
                markdown,
            );
            if let Some(more) = more_info.filter(|s| !s.is_empty()) {
                item = item.more_information(more);
            }
            if let Some(color) = display_color.filter(|s| !s.is_empty()) {
                item = item.display_color(color);
            }
            if let Some(uid) = actor_user {
                item = item.user(uid);
            } else if api_key.api_key_id.is_some() {
                item = item.api_key(api_key);
            }
            let _ = create_incident_feed_item(service, item).await;
        }
        FeedRecordKind::Alert => {
            let mut item = AlertFeedItem::new(
                record_id,
                project_id,
                alert_event_type(event_type),
                markdown,
            );
            if let Some(more) = more_info.filter(|s| !s.is_empty()) {
                item = item.more_information(more);
            }
            if let Some(color) = display_color.filter(|s| !s.is_empty()) {
                item = item.display_color(color);
            }
            if let Some(uid) = actor_user {
                item = item.user(uid);
            }
            let _ = create_alert_feed_item(service, item).await;
        }
        FeedRecordKind::IncidentEpisode => {
            let mut item = IncidentEpisodeFeedItem::new(
                record_id,
                project_id,
                incident_episode_event_type(event_type),
                markdown,
            );
            if let Some(more) = more_info.filter(|s| !s.is_empty()) {
                item = item.more_information(more);
            }
            if let Some(color) = display_color.filter(|s| !s.is_empty()) {
                item = item.display_color(color);
            }
            if let Some(uid) = actor_user {
                item = item.user(uid);
            }
            let _ = create_incident_episode_feed_item(service, item).await;
        }
        FeedRecordKind::AlertEpisode => {
            let mut item = AlertEpisodeFeedItem::new(
                record_id,
                project_id,
                alert_episode_event_type(event_type),
                markdown,
            );
            if let Some(more) = more_info.filter(|s| !s.is_empty()) {
                item = item.more_information(more);
            }
            if let Some(color) = display_color.filter(|s| !s.is_empty()) {
                item = item.display_color(color);
            }
            if let Some(uid) = actor_user {
                item = item.user(uid);
            }
            let _ = create_alert_episode_feed_item(service, item).await;
        }
        FeedRecordKind::ScheduledMaintenance => {
            let item = FeedItem {
                record_id: record_id.to_string(),
                project_id: project_id.to_string(),
                event_type: event_type.to_string(),
                feed_info_in_markdown: markdown,
                more_information_in_markdown: more_info.filter(|s| !s.is_empty()),
                display_color: display_color.filter(|s| !s.is_empty()),
                user_id: actor_user.map(str::to_string),
                posted_at: None,
                extra: Default::default(),
            };
            let _ = create_feed_item(service, SCHEDULED_MAINTENANCE_FEED, item).await;
        }
        FeedRecordKind::OnCallDutyPolicy => {
            let item = FeedItem {
                record_id: record_id.to_string(),
                project_id: project_id.to_string(),
                event_type: event_type.to_string(),
                feed_info_in_markdown: markdown,
                more_information_in_markdown: more_info.filter(|s| !s.is_empty()),
                display_color: display_color.filter(|s| !s.is_empty()),
                user_id: actor_user.map(str::to_string),
                posted_at: None,
                extra: Default::default(),
            };
            let _ = create_feed_item(service, ON_CALL_DUTY_POLICY_FEED, item).await;
        }
    }
}

fn incident_event_type(name: &str) -> IncidentFeedEventType {
    match name {
        "IncidentCreated" => IncidentFeedEventType::INCIDENT_CREATED,
        "IncidentStateChanged" => IncidentFeedEventType::INCIDENT_STATE_CHANGED,
        "IncidentUpdated" => IncidentFeedEventType::INCIDENT_UPDATED,
        "RootCause" => IncidentFeedEventType::ROOT_CAUSE,
        "RemediationNotes" => IncidentFeedEventType::REMEDIATION_NOTES,
        "PostmortemNote" => IncidentFeedEventType::POSTMORTEM_NOTE,
        "PublicNote" => IncidentFeedEventType::PUBLIC_NOTE,
        "PrivateNote" => IncidentFeedEventType::PRIVATE_NOTE,
        "PublicNoteApproval" => IncidentFeedEventType::PUBLIC_NOTE_APPROVAL,
        "OwnerUserAdded" => IncidentFeedEventType::OWNER_USER_ADDED,
        "OwnerUserRemoved" => IncidentFeedEventType::OWNER_USER_REMOVED,
        "OwnerTeamAdded" => IncidentFeedEventType::OWNER_TEAM_ADDED,
        "OwnerTeamRemoved" => IncidentFeedEventType::OWNER_TEAM_REMOVED,
        "IncidentMemberAdded" => IncidentFeedEventType::INCIDENT_MEMBER_ADDED,
        "IncidentMemberRemoved" => IncidentFeedEventType::INCIDENT_MEMBER_REMOVED,
        "AlertLinked" => IncidentFeedEventType::ALERT_LINKED,
        "AlertUnlinked" => IncidentFeedEventType::ALERT_UNLINKED,
        "OnCallPolicy" => IncidentFeedEventType::ON_CALL_POLICY,
        _ => IncidentFeedEventType::INCIDENT_UPDATED,
    }
}

fn alert_event_type(name: &str) -> AlertFeedEventType {
    match name {
        "AlertCreated" => AlertFeedEventType::ALERT_CREATED,
        "AlertStateChanged" => AlertFeedEventType::ALERT_STATE_CHANGED,
        "AlertUpdated" => AlertFeedEventType::ALERT_UPDATED,
        "RootCause" => AlertFeedEventType::ROOT_CAUSE,
        "RemediationNotes" => AlertFeedEventType::REMEDIATION_NOTES,
        "PrivateNote" => AlertFeedEventType::PRIVATE_NOTE,
        "OwnerUserAdded" => AlertFeedEventType::OWNER_USER_ADDED,
        "OwnerUserRemoved" => AlertFeedEventType::OWNER_USER_REMOVED,
        "OwnerTeamAdded" => AlertFeedEventType::OWNER_TEAM_ADDED,
        "OwnerTeamRemoved" => AlertFeedEventType::OWNER_TEAM_REMOVED,
        "AddedToEpisode" => AlertFeedEventType::ADDED_TO_EPISODE,
        "RemovedFromEpisode" => AlertFeedEventType::REMOVED_FROM_EPISODE,
        "LinkedToIncident" => AlertFeedEventType::LINKED_TO_INCIDENT,
        "UnlinkedFromIncident" => AlertFeedEventType::UNLINKED_FROM_INCIDENT,
        "OnCallPolicy" => AlertFeedEventType::ON_CALL_POLICY,
        _ => AlertFeedEventType::ALERT_UPDATED,
    }
}

fn incident_episode_event_type(name: &str) -> IncidentEpisodeFeedEventType {
    match name {
        "EpisodeCreated" => IncidentEpisodeFeedEventType::EPISODE_CREATED,
        "EpisodeStateChanged" => IncidentEpisodeFeedEventType::EPISODE_STATE_CHANGED,
        "EpisodeUpdated" => IncidentEpisodeFeedEventType::EPISODE_UPDATED,
        "IncidentAdded" => IncidentEpisodeFeedEventType::INCIDENT_ADDED,
        "IncidentRemoved" => IncidentEpisodeFeedEventType::INCIDENT_REMOVED,
        "PublicNote" => IncidentEpisodeFeedEventType::PUBLIC_NOTE,
        "PrivateNote" => IncidentEpisodeFeedEventType::PRIVATE_NOTE,
        "PublicNoteApproval" => IncidentEpisodeFeedEventType::PUBLIC_NOTE_APPROVAL,
        "RootCause" => IncidentEpisodeFeedEventType::ROOT_CAUSE,
        "RemediationNotes" => IncidentEpisodeFeedEventType::REMEDIATION_NOTES,
        "PostmortemNote" => IncidentEpisodeFeedEventType::POSTMORTEM_NOTE,
        "OwnerUserAdded" => IncidentEpisodeFeedEventType::OWNER_USER_ADDED,
        "OwnerUserRemoved" => IncidentEpisodeFeedEventType::OWNER_USER_REMOVED,
        "OwnerTeamAdded" => IncidentEpisodeFeedEventType::OWNER_TEAM_ADDED,
        "OwnerTeamRemoved" => IncidentEpisodeFeedEventType::OWNER_TEAM_REMOVED,
        "SeverityChanged" => IncidentEpisodeFeedEventType::SEVERITY_CHANGED,
        _ => IncidentEpisodeFeedEventType::EPISODE_UPDATED,
    }
}

fn alert_episode_event_type(name: &str) -> AlertEpisodeFeedEventType {
    match name {
        "EpisodeCreated" => AlertEpisodeFeedEventType::EPISODE_CREATED,
        "EpisodeStateChanged" => AlertEpisodeFeedEventType::EPISODE_STATE_CHANGED,
        "EpisodeUpdated" => AlertEpisodeFeedEventType::EPISODE_UPDATED,
        "AlertAdded" => AlertEpisodeFeedEventType::ALERT_ADDED,
        "AlertRemoved" => AlertEpisodeFeedEventType::ALERT_REMOVED,
        "PrivateNote" => AlertEpisodeFeedEventType::PRIVATE_NOTE,
        "RootCause" => AlertEpisodeFeedEventType::ROOT_CAUSE,
        "OwnerUserAdded" => AlertEpisodeFeedEventType::OWNER_USER_ADDED,
        "OwnerUserRemoved" => AlertEpisodeFeedEventType::OWNER_USER_REMOVED,
        "OwnerTeamAdded" => AlertEpisodeFeedEventType::OWNER_TEAM_ADDED,
        "OwnerTeamRemoved" => AlertEpisodeFeedEventType::OWNER_TEAM_REMOVED,
        "SeverityChanged" => AlertEpisodeFeedEventType::SEVERITY_CHANGED,
        _ => AlertEpisodeFeedEventType::EPISODE_UPDATED,
    }
}

/// Reads a state row's `(name, color)` for composing a state-change feed line.
pub(crate) async fn read_state_name_and_color(
    ctx: HookContext<'_>,
    state_table: &str,
    state_id: &str,
) -> (String, String) {
    if state_id.is_empty() {
        return ("Unknown".to_string(), BLUE_500.to_string());
    }
    let rows = find_rows(
        ctx,
        state_table,
        object([("_id", json!(state_id))]),
        columns(&["name", "color"]),
        None,
        1,
    )
    .await
    .unwrap_or_default();
    let Some(row) = rows.first() else {
        return ("Unknown".to_string(), BLUE_500.to_string());
    };
    let name = row
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown")
        .to_string();
    let color = extract_color_hex(row.get("color")).unwrap_or_else(|| BLUE_500.to_string());
    (name, color)
}

fn extract_color_hex(value: Option<&Value>) -> Option<String> {
    let raw = match value? {
        Value::String(s) => s.as_str(),
        Value::Object(obj) => obj.get("value").and_then(Value::as_str)?,
        _ => return None,
    };
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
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

/// Reads a team's name for feed entries.
pub(crate) async fn read_team_name(ctx: HookContext<'_>, team_id: &str) -> String {
    if team_id.is_empty() {
        return "a team".to_string();
    }
    let rows = find_rows(
        ctx,
        "Team",
        object([("_id", json!(team_id))]),
        columns(&["name"]),
        None,
        1,
    )
    .await
    .unwrap_or_default();
    rows.first()
        .and_then(|r| r.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("a team")
        .to_string()
}

// ============================================================================
// Internal / Private Note Hooks (`#14421` Findings 3 & 6)
// ============================================================================

#[derive(Debug, Clone, Copy)]
enum InternalNoteKind {
    Incident,
    Alert,
    IncidentEpisode,
    AlertEpisode,
    ScheduledMaintenance,
}

impl InternalNoteKind {
    const fn table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentInternalNote",
            Self::Alert => "AlertInternalNote",
            Self::IncidentEpisode => "IncidentEpisodeInternalNote",
            Self::AlertEpisode => "AlertEpisodeInternalNote",
            Self::ScheduledMaintenance => "ScheduledMaintenanceInternalNote",
        }
    }

    const fn parent_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentId",
            Self::Alert => "alertId",
            Self::IncidentEpisode => "incidentEpisodeId",
            Self::AlertEpisode => "alertEpisodeId",
            Self::ScheduledMaintenance => "scheduledMaintenanceId",
        }
    }

    const fn feed_kind(self) -> FeedRecordKind {
        match self {
            Self::Incident => FeedRecordKind::Incident,
            Self::Alert => FeedRecordKind::Alert,
            Self::IncidentEpisode => FeedRecordKind::IncidentEpisode,
            Self::AlertEpisode => FeedRecordKind::AlertEpisode,
            Self::ScheduledMaintenance => FeedRecordKind::ScheduledMaintenance,
        }
    }
}

struct InternalNoteHooks {
    kind: InternalNoteKind,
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
        let project_id = id_of(&created, "projectId");
        let parent_id = id_of(&created, self.kind.parent_column());
        let note_text = created
            .get("note")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if !project_id.is_empty() && !parent_id.is_empty() {
            write_feed_entry(
                ctx.service,
                self.kind.feed_kind(),
                &project_id,
                &parent_id,
                "PrivateNote",
                "A private note was posted.",
                note_text,
                Some(GRAY_500.to_string()),
                &on_create.create_by.props,
            )
            .await;
        }
        Ok(created)
    }
}

// ============================================================================
// Owner Added / Removed Feed Hooks (all 12 owner tables)
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct OwnerFeedSpec {
    table: &'static str,
    record_column: &'static str,
    is_team: bool,
    feed_kind: FeedRecordKind,
}

const OWNER_FEED_SPECS: [OwnerFeedSpec; 12] = [
    OwnerFeedSpec {
        table: "IncidentOwnerUser",
        record_column: "incidentId",
        is_team: false,
        feed_kind: FeedRecordKind::Incident,
    },
    OwnerFeedSpec {
        table: "IncidentOwnerTeam",
        record_column: "incidentId",
        is_team: true,
        feed_kind: FeedRecordKind::Incident,
    },
    OwnerFeedSpec {
        table: "AlertOwnerUser",
        record_column: "alertId",
        is_team: false,
        feed_kind: FeedRecordKind::Alert,
    },
    OwnerFeedSpec {
        table: "AlertOwnerTeam",
        record_column: "alertId",
        is_team: true,
        feed_kind: FeedRecordKind::Alert,
    },
    OwnerFeedSpec {
        table: "IncidentEpisodeOwnerUser",
        record_column: "incidentEpisodeId",
        is_team: false,
        feed_kind: FeedRecordKind::IncidentEpisode,
    },
    OwnerFeedSpec {
        table: "IncidentEpisodeOwnerTeam",
        record_column: "incidentEpisodeId",
        is_team: true,
        feed_kind: FeedRecordKind::IncidentEpisode,
    },
    OwnerFeedSpec {
        table: "AlertEpisodeOwnerUser",
        record_column: "alertEpisodeId",
        is_team: false,
        feed_kind: FeedRecordKind::AlertEpisode,
    },
    OwnerFeedSpec {
        table: "AlertEpisodeOwnerTeam",
        record_column: "alertEpisodeId",
        is_team: true,
        feed_kind: FeedRecordKind::AlertEpisode,
    },
    OwnerFeedSpec {
        table: "ScheduledMaintenanceOwnerUser",
        record_column: "scheduledMaintenanceId",
        is_team: false,
        feed_kind: FeedRecordKind::ScheduledMaintenance,
    },
    OwnerFeedSpec {
        table: "ScheduledMaintenanceOwnerTeam",
        record_column: "scheduledMaintenanceId",
        is_team: true,
        feed_kind: FeedRecordKind::ScheduledMaintenance,
    },
    OwnerFeedSpec {
        table: "OnCallDutyPolicyOwnerUser",
        record_column: "onCallDutyPolicyId",
        is_team: false,
        feed_kind: FeedRecordKind::OnCallDutyPolicy,
    },
    OwnerFeedSpec {
        table: "OnCallDutyPolicyOwnerTeam",
        record_column: "onCallDutyPolicyId",
        is_team: true,
        feed_kind: FeedRecordKind::OnCallDutyPolicy,
    },
];

struct OwnerFeedHooks {
    spec: OwnerFeedSpec,
}

#[derive(Debug)]
struct DeletedOwnerRows {
    rows: Vec<PgRow>,
}

#[async_trait]
impl ModelHooks for OwnerFeedHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let project_id = id_of(&created, "projectId");
        let record_id = id_of(&created, self.spec.record_column);
        if project_id.is_empty() || record_id.is_empty() {
            return Ok(created);
        }
        let (event_type, markdown) = if self.spec.is_team {
            let team_id = id_of(&created, "teamId");
            let name = read_team_name(ctx, &team_id).await;
            ("OwnerTeamAdded", format!("Added team **{name}** as owner."))
        } else {
            let user_id = id_of(&created, "userId");
            let name = read_user_display_name(ctx, &user_id).await;
            ("OwnerUserAdded", format!("Added **{name}** as owner."))
        };
        write_feed_entry(
            ctx.service,
            self.spec.feed_kind,
            &project_id,
            &record_id,
            event_type,
            markdown,
            None,
            Some(BLUE_500.to_string()),
            &on_create.create_by.props,
        )
        .await;
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let target_col = if self.spec.is_team {
            "teamId"
        } else {
            "userId"
        };
        let select = columns(&["_id", "projectId", self.spec.record_column, target_col]);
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
        if deleted_ids.is_empty() {
            return Ok(());
        }
        let Some(carried) = on_delete.carry_forward.take::<DeletedOwnerRows>() else {
            return Ok(());
        };
        let deleted_set: HashSet<String> = deleted_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();
        for row in carried.rows {
            if !deleted_set.contains(&id_of(&row, "_id").to_ascii_lowercase()) {
                continue;
            }
            let project_id = id_of(&row, "projectId");
            let record_id = id_of(&row, self.spec.record_column);
            if project_id.is_empty() || record_id.is_empty() {
                continue;
            }
            let (event_type, markdown) = if self.spec.is_team {
                let team_id = id_of(&row, "teamId");
                let name = read_team_name(ctx, &team_id).await;
                (
                    "OwnerTeamRemoved",
                    format!("Removed team **{name}** as owner."),
                )
            } else {
                let user_id = id_of(&row, "userId");
                let name = read_user_display_name(ctx, &user_id).await;
                ("OwnerUserRemoved", format!("Removed **{name}** as owner."))
            };
            write_feed_entry(
                ctx.service,
                self.spec.feed_kind,
                &project_id,
                &record_id,
                event_type,
                markdown,
                None,
                Some(RED_500.to_string()),
                &on_delete.delete_by.props,
            )
            .await;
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
}

#[derive(Debug)]
struct DeletedEpisodeMembers {
    rows: Vec<PgRow>,
}

#[async_trait]
impl ModelHooks for EpisodeMemberFeedHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let project_id = id_of(&created, "projectId");
        let (ep_col, rec_col, member_type, feed_kind, event_type, noun) = if self.is_incident {
            (
                "incidentEpisodeId",
                "incidentId",
                "Incident",
                FeedRecordKind::IncidentEpisode,
                "IncidentAdded",
                "incident",
            )
        } else {
            (
                "alertEpisodeId",
                "alertId",
                "Alert",
                FeedRecordKind::AlertEpisode,
                "AlertAdded",
                "alert",
            )
        };
        let ep_id = id_of(&created, ep_col);
        let rec_id = id_of(&created, rec_col);
        if project_id.is_empty() || ep_id.is_empty() || rec_id.is_empty() {
            return Ok(created);
        }

        let defer = on_create
            .create_by
            .misc_data_props
            .get("deferEpisodeMembersAddedPost")
            == Some(&Value::Bool(true));
        if defer {
            enqueue_episode_members_added_post(
                self.postgres.as_ref(),
                member_type,
                &ep_id,
                &[rec_id],
            )
            .await;
        } else {
            write_feed_entry(
                ctx.service,
                feed_kind,
                &project_id,
                &ep_id,
                event_type,
                format!("Added {noun} to this episode."),
                None,
                Some(BLUE_500.to_string()),
                &on_create.create_by.props,
            )
            .await;
        }
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let (ep_col, rec_col) = if self.is_incident {
            ("incidentEpisodeId", "incidentId")
        } else {
            ("alertEpisodeId", "alertId")
        };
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
        let (ep_col, feed_kind, event_type, noun) = if self.is_incident {
            (
                "incidentEpisodeId",
                FeedRecordKind::IncidentEpisode,
                "IncidentRemoved",
                "incident",
            )
        } else {
            (
                "alertEpisodeId",
                FeedRecordKind::AlertEpisode,
                "AlertRemoved",
                "alert",
            )
        };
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
            if project_id.is_empty() || ep_id.is_empty() {
                continue;
            }
            write_feed_entry(
                ctx.service,
                feed_kind,
                &project_id,
                &ep_id,
                event_type,
                format!("Removed {noun} from this episode."),
                None,
                Some(RED_500.to_string()),
                &on_delete.delete_by.props,
            )
            .await;
        }
        Ok(())
    }
}

// ============================================================================
// ScheduledMaintenance Feed + Delete Monitor Release (`#14421` F3, `#14406` F1)
// ============================================================================

struct ScheduledMaintenanceLifecycleHooks {
    postgres: Option<PgPool>,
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
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let project_id = project_of(&created, on_create.create_by.props.tenant_id.as_deref())
            .unwrap_or_default();
        let event_id = id_of(&created, "_id");
        let title = created
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Scheduled Maintenance");
        if !project_id.is_empty() && !event_id.is_empty() {
            write_feed_entry(
                ctx.service,
                FeedRecordKind::ScheduledMaintenance,
                &project_id,
                &event_id,
                "ScheduledMaintenanceCreated",
                format!("Scheduled maintenance event **{title}** was created."),
                None,
                Some(BLUE_500.to_string()),
                &on_create.create_by.props,
            )
            .await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let watches = update_by.data.contains_key("title")
            || update_by.data.contains_key("description")
            || update_by.data.contains_key("startsAt")
            || update_by.data.contains_key("endsAt");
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
        if changed_fields.is_empty() {
            return Ok(());
        }
        let summary = format!(
            "Scheduled maintenance {} updated.",
            changed_fields.join(", ")
        );
        let updated_set: HashSet<String> = updated_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();
        for row in snapshot.rows {
            let id = id_of(&row, "_id");
            if !updated_set.contains(&id.to_ascii_lowercase()) {
                continue;
            }
            let project_id = id_of(&row, "projectId");
            if !project_id.is_empty() && !id.is_empty() {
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

/// Releases monitors paused by a deleted (or resolved) `Incident`: clears
/// `disableActiveMonitoringBecauseOfManualIncident` whenever no other open holding incident
/// holds the monitor, and restores `currentMonitorStatusId` to the project's canonical
/// operational status when no other open incident or in-progress maintenance holds it.
pub(crate) async fn release_monitors_for_incident(
    ctx: HookContext<'_>,
    pool: Option<&PgPool>,
    project_id: &str,
    monitor_ids: &[String],
) -> Result<(), DbError> {
    if monitor_ids.is_empty() {
        return Ok(());
    }
    let unresolved_incident_states =
        unresolved_state_ids_for_table(ctx, "IncidentState", project_id).await?;
    let in_progress_maint_states = in_progress_maintenance_state_ids(ctx, project_id).await?;
    let operational_status_id = canonical_operational_monitor_status(ctx, project_id).await?;
    let root = InteractionProps::root();
    let monitor_table = table("Monitor")?;

    for monitor_id in monitor_ids {
        let Some(mon_uuid) = Uuid::parse_str(monitor_id).ok() else {
            continue;
        };
        let (other_manual_inc, other_any_inc, other_maint) = if let Some(pool) = pool {
            let unresolved_uuids: Vec<Uuid> = unresolved_incident_states
                .iter()
                .filter_map(|s| Uuid::parse_str(s).ok())
                .collect();
            let maint_uuids: Vec<Uuid> = in_progress_maint_states
                .iter()
                .filter_map(|s| Uuid::parse_str(s).ok())
                .collect();

            let manual: bool = if unresolved_uuids.is_empty() {
                false
            } else {
                sqlx::query_scalar(
                    r#"SELECT EXISTS(
                           SELECT 1
                           FROM "IncidentMonitor" im
                           JOIN "Incident" i ON i."_id" = im."incidentId"
                           WHERE im."monitorId" = $1
                             AND i."deletedAt" IS NULL
                             AND i."isCreatedAutomatically" = FALSE
                             AND COALESCE(i."holdsMonitors", TRUE) = TRUE
                             AND i."currentIncidentStateId" = ANY($2)
                       )"#,
                )
                .bind(mon_uuid)
                .bind(&unresolved_uuids)
                .fetch_one(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?
            };
            let any_inc: bool = if unresolved_uuids.is_empty() {
                false
            } else {
                sqlx::query_scalar(
                    r#"SELECT EXISTS(
                           SELECT 1
                           FROM "IncidentMonitor" im
                           JOIN "Incident" i ON i."_id" = im."incidentId"
                           WHERE im."monitorId" = $1
                             AND i."deletedAt" IS NULL
                             AND i."currentIncidentStateId" = ANY($2)
                       )"#,
                )
                .bind(mon_uuid)
                .bind(&unresolved_uuids)
                .fetch_one(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?
            };
            let maint: bool = if maint_uuids.is_empty() {
                false
            } else {
                sqlx::query_scalar(
                    r#"SELECT EXISTS(
                           SELECT 1
                           FROM "ScheduledMaintenanceMonitor" smm
                           JOIN "ScheduledMaintenance" sm ON sm."_id" = smm."scheduledMaintenanceId"
                           WHERE smm."monitorId" = $1
                             AND sm."deletedAt" IS NULL
                             AND sm."currentScheduledMaintenanceStateId" = ANY($2)
                       )"#,
                )
                .bind(mon_uuid)
                .bind(&maint_uuids)
                .fetch_one(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?
            };
            (manual, any_inc, maint)
        } else {
            (false, false, false)
        };

        let mut update = serde_json::Map::new();
        if !other_manual_inc {
            update.insert(
                "disableActiveMonitoringBecauseOfManualIncident".to_string(),
                json!(false),
            );
        }
        if !other_any_inc && !other_maint {
            if let Some(ref op_status_id) = operational_status_id {
                update.insert("currentMonitorStatusId".to_string(), json!(op_status_id));
            }
        }
        if !update.is_empty() {
            let mut root_no_hooks = root.clone();
            root_no_hooks.ignore_hooks = true;
            let _ = ctx
                .service
                .update_one_by_id(monitor_table, mon_uuid, update, None, &root_no_hooks)
                .await;
        }
    }
    Ok(())
}

/// Releases monitors paused by a deleted `ScheduledMaintenance` event: clears
/// `disableActiveMonitoringBecauseOfScheduledMaintenanceEvent` whenever no other in-progress
/// maintenance event holds the monitor, and restores `currentMonitorStatusId` to the project's
/// canonical operational status when no active incident or other maintenance holds it.
pub(crate) async fn release_monitors_for_deleted_maintenance(
    ctx: HookContext<'_>,
    pool: Option<&PgPool>,
    project_id: &str,
    monitor_ids: &[String],
) -> Result<(), DbError> {
    if monitor_ids.is_empty() {
        return Ok(());
    }
    let unresolved_incident_states =
        unresolved_state_ids_for_table(ctx, "IncidentState", project_id).await?;
    let in_progress_maint_states = in_progress_maintenance_state_ids(ctx, project_id).await?;
    let operational_status_id = canonical_operational_monitor_status(ctx, project_id).await?;
    let monitor_table = table("Monitor")?;
    let mut root_no_hooks = InteractionProps::root();
    root_no_hooks.ignore_hooks = true;

    for monitor_id in monitor_ids {
        let Some(mon_uuid) = Uuid::parse_str(monitor_id).ok() else {
            continue;
        };
        let (other_maint, other_inc) = if let Some(pool) = pool {
            let maint_uuids: Vec<Uuid> = in_progress_maint_states
                .iter()
                .filter_map(|s| Uuid::parse_str(s).ok())
                .collect();
            let inc_uuids: Vec<Uuid> = unresolved_incident_states
                .iter()
                .filter_map(|s| Uuid::parse_str(s).ok())
                .collect();
            let maint: bool = if maint_uuids.is_empty() {
                false
            } else {
                sqlx::query_scalar(
                    r#"SELECT EXISTS(
                           SELECT 1
                           FROM "ScheduledMaintenanceMonitor" smm
                           JOIN "ScheduledMaintenance" sm ON sm."_id" = smm."scheduledMaintenanceId"
                           WHERE smm."monitorId" = $1
                             AND sm."deletedAt" IS NULL
                             AND sm."currentScheduledMaintenanceStateId" = ANY($2)
                       )"#,
                )
                .bind(mon_uuid)
                .bind(&maint_uuids)
                .fetch_one(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?
            };
            let inc: bool = if inc_uuids.is_empty() {
                false
            } else {
                sqlx::query_scalar(
                    r#"SELECT EXISTS(
                           SELECT 1
                           FROM "IncidentMonitor" im
                           JOIN "Incident" i ON i."_id" = im."incidentId"
                           WHERE im."monitorId" = $1
                             AND i."deletedAt" IS NULL
                             AND i."currentIncidentStateId" = ANY($2)
                       )"#,
                )
                .bind(mon_uuid)
                .bind(&inc_uuids)
                .fetch_one(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?
            };
            (maint, inc)
        } else {
            (false, false)
        };

        let mut update = serde_json::Map::new();
        if !other_maint {
            update.insert(
                "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent".to_string(),
                json!(false),
            );
        }
        if !other_maint && !other_inc {
            if let Some(ref op_status_id) = operational_status_id {
                update.insert("currentMonitorStatusId".to_string(), json!(op_status_id));
            }
        }
        if !update.is_empty() {
            let _ = ctx
                .service
                .update_one_by_id(monitor_table, mon_uuid, update, None, &root_no_hooks)
                .await;
        }
    }
    Ok(())
}

async fn unresolved_state_ids_for_table(
    ctx: HookContext<'_>,
    state_table: &str,
    project_id: &str,
) -> Result<Vec<String>, DbError> {
    let Some(definition) = state_order::state_list_of_table(state_table) else {
        return Ok(Vec::new());
    };
    let rows = find_rows(
        ctx,
        state_table,
        object([("projectId", json!(project_id))]),
        columns(&[
            "_id",
            "order",
            "isCreatedState",
            "isAcknowledgedState",
            "isResolvedState",
            "isArchived",
        ]),
        None,
        super::LIMIT_PER_PROJECT,
    )
    .await?;
    let list_rows: Vec<state_order::StateListRow> = rows
        .iter()
        .map(|r| state_order::to_state_list_row(definition, r))
        .collect();
    Ok(state_order::sort_rows(&list_rows)
        .into_iter()
        .filter(|row| {
            !row.id.is_empty()
                && !row.has("isResolvedState")
                && state_order::reached_built_in(definition, &list_rows, row)
                    != Some("isResolvedState")
        })
        .map(|row| row.id)
        .collect())
}

async fn in_progress_maintenance_state_ids(
    ctx: HookContext<'_>,
    project_id: &str,
) -> Result<Vec<String>, DbError> {
    let Some(definition) = state_order::state_list_of_table("ScheduledMaintenanceState") else {
        return Ok(Vec::new());
    };
    let rows = find_rows(
        ctx,
        "ScheduledMaintenanceState",
        object([("projectId", json!(project_id))]),
        columns(&[
            "_id",
            "order",
            "isScheduledState",
            "isOngoingState",
            "isEndedState",
            "isResolvedState",
            "isArchived",
        ]),
        None,
        super::LIMIT_PER_PROJECT,
    )
    .await?;
    let list_rows: Vec<state_order::StateListRow> = rows
        .iter()
        .map(|r| state_order::to_state_list_row(definition, r))
        .collect();
    Ok(state_order::sort_rows(&list_rows)
        .into_iter()
        .filter(|row| {
            !row.id.is_empty()
                && !row.has("isEndedState")
                && !row.has("isResolvedState")
                && (row.has("isOngoingState")
                    || state_order::reached_built_in(definition, &list_rows, row)
                        == Some("isOngoingState"))
        })
        .map(|row| row.id)
        .collect())
}

async fn canonical_operational_monitor_status(
    ctx: HookContext<'_>,
    project_id: &str,
) -> Result<Option<String>, DbError> {
    let rows = find_rows(
        ctx,
        "MonitorStatus",
        object([
            ("projectId", json!(project_id)),
            ("isOperationalState", json!(true)),
        ]),
        columns(&["_id", "priority", "createdAt"]),
        Some(("priority", "ASC")),
        1,
    )
    .await?;
    Ok(rows
        .first()
        .map(|r| id_of(r, "_id"))
        .filter(|id| !id.is_empty()))
}
