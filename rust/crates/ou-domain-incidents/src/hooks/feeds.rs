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

use super::lifecycle;
use super::records::add_owners;
use super::{columns, find_rows, id_of, is_set, object, project_of, refuse, IncidentsHookDeps};
use crate::grouping::{EpisodeTemplateVariables, EPISODE_MEMBERS_ADDED_TOGETHER};
use crate::monitor_pause::sync_monitors_after_release;
use crate::rules::{
    apply_label_rules, apply_owner_rules, apply_runbook_rules, refresh_reminder_schedule,
    ReminderRecordKind, RuleRecordKind,
};
use crate::state::EpisodeKind;
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::relation_id::read as read_id;
use ou_db_pg::saved_chat_message::write_handed_over;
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
use ou_model_hooks::owner_picks::{check_owners_picked_on_create, OwnerPicks};
use ou_workers::consumers::record_created_follow_up::{
    EPISODE_MEMBERS_ADDED_POST_JOB, RECORD_CREATED_FOLLOW_UP_JOB, RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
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

    /// A note saved from a chat message says which one, once its create is permitted.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        write_handed_over(&mut on_create.create_by);
        Ok(())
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
        let (ep_col, rec_col, member_table, limit_col, noun) = if self.is_incident {
            (
                "incidentEpisodeId",
                "incidentId",
                "IncidentEpisodeMember",
                "limitIncidentsToOneEpisode",
                "incident",
            )
        } else {
            (
                "alertEpisodeId",
                "alertId",
                "AlertEpisodeMember",
                "limitAlertsToOneEpisode",
                "alert",
            )
        };

        if !is_set(&create_by.data, "addedAt") {
            create_by
                .data
                .insert("addedAt".to_string(), json!(Utc::now().to_rfc3339()));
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
            if limit_one {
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
                if in_other {
                    return refuse(format!(
                        "This {noun} is already in another episode, and this project allows each {noun} in only one episode."
                    ));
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

        if let (Some(pool), Ok(proj_uuid), Ok(ep_uuid), Ok(rec_uuid)) = (
            self.postgres.as_ref(),
            Uuid::parse_str(&project_id),
            Uuid::parse_str(&ep_id),
            Uuid::parse_str(&rec_id),
        ) {
            if let Err(err) = sync_episode_after_member_change(
                pool,
                self.is_incident,
                proj_uuid,
                ep_uuid,
                Some(rec_uuid),
                true,
            )
            .await
            {
                error!(
                    episode_id = %ep_uuid,
                    record_id = %rec_uuid,
                    error = %err,
                    "Failed syncing episode after member create"
                );
            }
        }

        let misc = &on_create.create_by.misc_data_props;
        // One of several records added at once (`EpisodeMembersBatch`): whoever added them
        // writes the one entry that names them all.
        if on_create.create_by.props.is_root
            && misc.get(EPISODE_MEMBERS_ADDED_TOGETHER) == Some(&Value::Bool(true))
        {
            return Ok(created);
        }
        let defer = misc.get("deferEpisodeMembersAddedPost") == Some(&Value::Bool(true));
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
        let (ep_col, rec_col, feed_kind, event_type, noun) = if self.is_incident {
            (
                "incidentEpisodeId",
                "incidentId",
                FeedRecordKind::IncidentEpisode,
                "IncidentRemoved",
                "incident",
            )
        } else {
            (
                "alertEpisodeId",
                "alertId",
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
// ScheduledMaintenance Lifecycle: Rules, Reminders, Feed & Delete Monitor Release
// ============================================================================

const SCHEDULED_MAINTENANCE_OWNER_PICKS: OwnerPicks<'static> = OwnerPicks {
    owner_user_table: "ScheduledMaintenanceOwnerUser",
    owner_team_table: "ScheduledMaintenanceOwnerTeam",
    record_column: "scheduledMaintenanceId",
};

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

            let title = created
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Scheduled Maintenance");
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

/// Releases monitors paused by a deleted (or resolved) `Incident`: delegates to
/// [`sync_monitors_after_release`] so pause flags, most-severe remaining held status,
/// operational restoration, and `MonitorStatusTimeline` rows stay consistent.
pub(crate) async fn release_monitors_for_incident(
    _ctx: HookContext<'_>,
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
    sync_monitors_after_release(
        pool,
        proj_uuid,
        &mon_uuids,
        Utc::now(),
        "Monitor status restored to operational because the incident was deleted.",
    )
    .await
    .map_err(|e| DbError::Database(e.to_string()))
}

/// Releases monitors paused by a deleted `ScheduledMaintenance` event: delegates to
/// [`sync_monitors_after_release`] so pause flags, remaining held status, operational
/// restoration, and `MonitorStatusTimeline` rows stay consistent.
pub(crate) async fn release_monitors_for_deleted_maintenance(
    _ctx: HookContext<'_>,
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
    sync_monitors_after_release(
        pool,
        proj_uuid,
        &mon_uuids,
        Utc::now(),
        "Monitor status restored to operational because the scheduled maintenance event was deleted.",
    )
    .await
    .map_err(|e| DbError::Database(e.to_string()))
}
