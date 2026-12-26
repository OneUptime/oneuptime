//! Activity feeds and deferred follow-up queues for incidents, alerts, episodes,
//! scheduled maintenance events, and on-call duty policies (`#14421` Findings 3 & 6,
//! `#14406` Finding 1).
//!
//! Wires:
//! - Follow-up job enqueues onto PostgreSQL `"ou_jobs"` (`QueueName::RecordCreatedFollowUp`):
//!   `RecordCreatedFollowUp`, `RecordStateChangeFollowUp`, `RecordStateChangeSteps`,
//!   `EpisodeMembersAddedPost`, `RecordChangedPaging`, `DeclaredAlertsFollowUp`, and
//!   `RecordVideoCalls`.
//! - Immediate activity feed entries on `IncidentFeed`, `AlertFeed`, `IncidentEpisodeFeed`,
//!   `AlertEpisodeFeed`, `ScheduledMaintenanceFeed`, and `OnCallDutyPolicyFeed` for creates,
//!   state changes, edits, owners added/removed, internal notes, episode members, and on-call
//!   policy lifecycle events.
//! - Defaulting `postedAt` on all five internal note tables (`IncidentInternalNote`,
//!   `AlertInternalNote`, `ScheduledMaintenanceInternalNote`, `IncidentEpisodeInternalNote`,
//!   `AlertEpisodeInternalNote`) so handover timelines always sort chronologically.
//! - Releasing monitors paused by a deleted `ScheduledMaintenance` event (and recording
//!   `ScheduledMaintenanceFeed` items via `register_additional`).

use super::records::{add_owners, run_feed, topic_follows_edit};
use super::state_on_update::SCHEDULED_MAINTENANCE_STATE;
use super::state_steps::StateSteps;
use super::{
    columns, id_of, invalidate_maintenance_suppression_projects, is_set, lifecycle, millis_text,
    moment_of, moved_together, project_of, queue_follow_up_with_record, refuse,
    request_network_site_rollups, IncidentsHookDeps, MeasuredRecordKind,
    MeasurementAndAnalyticsSink,
};
use crate::escalation::TriggeredRecordKind;
use crate::grouping::{EpisodeTemplateVariables, EPISODE_MEMBERS_ADDED_TOGETHER};
use crate::monitor_pause::{give_monitors_back, LetGo};
use crate::policy_runs::run_starter::RunStarterRelay;
use crate::record_on_call::{
    is_being_created, is_noted_in_create, queue_pages_of_new_texts, Changed, RecordChange,
};
use crate::rules::{
    apply_label_rules, apply_owner_rules, apply_runbook_rules, follow_moved_start,
    refresh_reminder_schedule, ReminderRecordKind, RuleRecordKind,
};
use crate::state::{DomainError, EpisodeKind};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::creator_owner::names_creator_of_new_record;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::relation_id::read as read_id;
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceInviteReason, WorkspaceRecord, WorkspaceUpdateKind,
};
use ou_db_pg::{
    announce_update, find_table, CarryForward, CreateBy, DbError, DeleteBy, HookContext,
    HookRegistryError, InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry,
    PgRow, PgService, UpdateBy,
};
use ou_markdown::MarkdownArg;
use ou_model_hooks::alert_episode_feed::ALERT_EPISODE_FEED;
use ou_model_hooks::alert_feed::ALERT_FEED;
use ou_model_hooks::card_facts;
use ou_model_hooks::column_value::to_stored_boolean;
use ou_model_hooks::edit_entries::select_to_tell;
use ou_model_hooks::entry_words::owner_changed;
use ou_model_hooks::feed::{
    create_feed_item, team_name, text_markdown, try_create_feed_item, user_markdown, FeedItem,
    FeedTable, GRAY_500, RED_500, SCHEDULED_MAINTENANCE_FEED,
};
use ou_model_hooks::incident_episode_feed::INCIDENT_EPISODE_FEED;
use ou_model_hooks::incident_feed::{FeedApiKeyActor, INCIDENT_FEED};
use ou_model_hooks::note_entries::{NoteKind, NoteTable, NOTE_TABLES};
use ou_model_hooks::owner_feeds::OwnerKind;
use ou_model_hooks::owner_picks::{check_owners_picked_on_create, OwnerPicks};
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_model_hooks::record_follow_up::{self, StepsDone};
use ou_model_hooks::state_changes::{in_background, StateChange};
use ou_workers::consumers::record_created_follow_up::{
    EPISODE_MEMBERS_ADDED_POST_JOB, RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
};
use ou_workers::queues::QueueName;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tracing::{error, warn};
use uuid::Uuid;

mod episode_members;
mod records_leaving;
mod scheduled_maintenance;

use episode_members::EpisodeMemberFeedHooks;
pub(crate) use episode_members::{
    actor_root_props, most_severe_severity_of_records, raise_episode_severity_via_service,
    sync_episode_after_member_change, sync_episode_count_and_templates,
    update_record_episode_pointer_via_service,
};
use records_leaving::updates_to_latest_episode;
pub(crate) use records_leaving::CountedWithout;
use scheduled_maintenance::ScheduledMaintenanceLifecycleHooks;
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

    // Owner tables: tell of owners added and removed, add them to the record's channels, and run
    // the on-call rules of alerts that ask who owns them.
    for of in OWNER_TABLES {
        let hooks = OwnerFeedHooks {
            of,
            feeds: deps.feeds(),
            postgres: deps.postgres.clone(),
            cache: deps.cache.clone(),
            run_starter: deps.run_starter.clone(),
        };
        registry.register_additional(of.table, Arc::new(hooks))?;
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
            cache: deps.cache.clone(),
            analytics: Arc::clone(&deps.measurement_and_analytics_sink),
        }),
    )?;

    Ok(())
}

// ============================================================================
// Deferred Follow-Up Job Enqueues (`ou_jobs` -> `QueueName::RecordCreatedFollowUp`)
// ============================================================================

/// A job of the follow-up queue that runs as soon as a worker is free.
pub(crate) fn follow_up_job(job_name: &str, data: Value, idempotency_key: String) -> JobWithRecord {
    JobWithRecord {
        queue: QueueName::RecordCreatedFollowUp.as_str(),
        idempotency_key,
        payload: json!({
            "jobName": job_name,
            "data": data,
        }),
        held_for: Duration::ZERO,
    }
}

/// Queues a job with nothing else, for whoever has another way where that fails.
pub(super) async fn try_enqueue_follow_up_job(
    pool: &PgPool,
    job: &JobWithRecord,
) -> Result<(), sqlx::Error> {
    let mut conn = pool.acquire().await?;
    job.queue_on(&mut conn).await
}

pub(crate) async fn enqueue_follow_up_job(pool: &PgPool, job: JobWithRecord) {
    if let Err(err) = try_enqueue_follow_up_job(pool, &job).await {
        warn!(
            idempotency_key = %job.idempotency_key,
            error = %err,
            "Failed to enqueue follow-up job onto RecordCreatedFollowUp queue"
        );
    }
}

/// Writes in a record's feed that it moved into another state, and tells its channels: the updates
/// it was posted as, none when it was not posted. What fails is one of `steps` that is left.
///
/// Whoever goes on with the change's line, `state_change_id`, leaves out what the feed tells
/// already.
///
/// A record that moves along with another is told with the rest of them
/// ([`super::moved_together`]). A writer that may not wait for a workspace - a monitor's evaluation
/// - has it posted by the record's follow-up queue (`deferStateChangeFeed`).
pub(super) async fn tell_state_changed(
    ctx: HookContext<'_>,
    feeds: &RecordFeeds,
    pool: Option<&PgPool>,
    on_create: &OnCreate,
    state_change_id: &str,
    change: &StateChange<'_>,
    steps: &StateSteps,
) -> Option<Vec<WorkspaceUpdateKind>> {
    let told = try_tell_state_changed(ctx, feeds, pool, on_create, state_change_id, change, steps);
    steps.left().or_left(
        told.await,
        None,
        &format!(
            "That {} {} moved into another state could not be written in its feed",
            change.record.event_type.as_str(),
            change.record.id
        ),
    )
}

async fn try_tell_state_changed(
    ctx: HookContext<'_>,
    feeds: &RecordFeeds,
    pool: Option<&PgPool>,
    on_create: &OnCreate,
    state_change_id: &str,
    change: &StateChange<'_>,
    steps: &StateSteps,
) -> Result<Option<Vec<WorkspaceUpdateKind>>, DbError> {
    let is_told =
        on_create.resumed.is_some() && feeds.is_told_of(ctx.service, change, steps.since()).await?;
    if !is_told {
        feeds.show_state(change).await;
    }
    let Some(mut post) = feeds.try_state_change_post(ctx.service, change).await? else {
        return Ok(None);
    };
    if moved_together::is_along(change) {
        post = post.for_its_feed_alone();
    }
    let posted_as = post.posted_as();
    if is_told {
        return Ok(posted_as);
    }
    let defers = change.props.is_root
        && on_create
            .create_by
            .misc_data_props
            .get("deferStateChangeFeed")
            == Some(&json!(true));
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
            let job = follow_up_job(RECORD_STATE_CHANGE_FOLLOW_UP_JOB, job, key);
            try_enqueue_follow_up_job(pool, &job)
                .await
                .map_err(|error| DbError::Database(error.to_string()))?;
        }
        _ => {
            let is_written = feeds
                .post_state_change(ctx.service, &change.record, post)
                .await;
            if !is_written {
                steps.left().leave();
                return Ok(None);
            }
        }
    }
    Ok(posted_as)
}

/// Has the follow-up queue tell of the records `added_by` added to an episode at once
/// ([`episode_members_added_post`]).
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
    let job = episode_members_added_post(project_id, member_type, episode_id, record_ids, added_by);
    enqueue_follow_up_job(pool, job).await;
}

/// The job that tells of the records `added_by` added to an episode at once: in its feed and
/// channels, and in each record's own feed (`EpisodeMembersAddedPost`).
fn episode_members_added_post(
    project_id: &str,
    member_type: &str,
    episode_id: &str,
    record_ids: &[String],
    added_by: Option<&str>,
) -> JobWithRecord {
    follow_up_job(
        EPISODE_MEMBERS_ADDED_POST_JOB,
        json!({
            "projectId": project_id,
            "memberType": member_type,
            "episodeId": episode_id,
            "recordIds": record_ids,
            "addedByUserId": added_by,
        }),
        format!(
            "{}:{}",
            episode_members_added_post_name(member_type, episode_id),
            Uuid::new_v4()
        ),
    )
}

/// How long what a grouping rule added to an episode waits for what it adds next.
const MEMBERS_GATHERED_FOR: Duration = Duration::from_secs(10);

/// A job that has gathered this many records gets no more of them: the next is begun.
const MOST_MEMBERS_GATHERED: i32 = 1_000;

/// Has the follow-up queue tell an episode's feed and channels, once the transaction of `conn` is
/// committed, of the records that its grouping rule added to it at `added_at`: in one entry with
/// those it adds in the next ten seconds, dated at the first (`EpisodeMembersAddedPost`). The
/// records' own feeds say it already.
pub(crate) async fn gather_episode_members_added_post(
    conn: &mut PgConnection,
    project_id: &str,
    member_type: &str,
    episode_id: &str,
    record_ids: &[String],
    added_at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let data = json!({
        "projectId": project_id,
        "memberType": member_type,
        "episodeId": episode_id,
        "recordIds": record_ids,
        "firstAddedAt": millis_text(&added_at),
    });
    let name = episode_members_added_post_name(member_type, episode_id);
    let mut job = follow_up_job(EPISODE_MEMBERS_ADDED_POST_JOB, data, name);
    job.held_for = MEMBERS_GATHERED_FOR;
    job.gather_on(conn, &["data", "recordIds"], MOST_MEMBERS_GATHERED)
        .await
}

fn episode_members_added_post_name(member_type: &str, episode_id: &str) -> String {
    format!(
        "episode-members-added-post:{member_type}:{}",
        episode_id.to_ascii_lowercase()
    )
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
    /// Its feed.
    pub(crate) const fn feed(self) -> FeedTable {
        match self {
            Self::Incident => INCIDENT_FEED,
            Self::Alert => ALERT_FEED,
            Self::IncidentEpisode => INCIDENT_EPISODE_FEED,
            Self::AlertEpisode => ALERT_EPISODE_FEED,
            Self::ScheduledMaintenance => SCHEDULED_MAINTENANCE_FEED,
        }
    }
}

/// Parameters for writing an entry on a record's feed via [`write_feed_entry`].
pub(crate) struct FeedEntryWrite<'a> {
    pub(crate) kind: FeedRecordKind,
    pub(crate) project_id: &'a str,
    pub(crate) record_id: &'a str,
    pub(crate) event_type: &'a str,
    pub(crate) markdown: String,
    pub(crate) more_info: Option<String>,
    pub(crate) display_color: Option<String>,
}

/// Writes an entry of a record's feed that its channels do not hear of. A failure is logged.
pub(crate) async fn write_feed_entry(
    service: &PgService,
    entry: FeedEntryWrite<'_>,
    props: &InteractionProps,
) {
    let feed = entry.kind.feed();
    if let Some(item) = feed_item_of(entry, props) {
        let _ = create_feed_item(service, feed, item).await;
    }
}

/// [`write_feed_entry`] for a step that is done again when it fails.
pub(crate) async fn try_write_feed_entry(
    service: &PgService,
    entry: FeedEntryWrite<'_>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let feed = entry.kind.feed();
    match feed_item_of(entry, props) {
        Some(item) => try_create_feed_item(service, feed, item).await.map(drop),
        None => Ok(()),
    }
}

/// The row of `entry`, written by whom `props` name. None without a project and a record.
fn feed_item_of(entry: FeedEntryWrite<'_>, props: &InteractionProps) -> Option<FeedItem> {
    let FeedEntryWrite {
        kind,
        project_id,
        record_id,
        event_type,
        markdown,
        more_info,
        display_color,
    } = entry;
    if project_id.is_empty() || record_id.is_empty() {
        return None;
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
    Some(FeedItem {
        record_id: record_id.to_string(),
        project_id: project_id.to_string(),
        event_type: event_type.to_string(),
        feed_info_in_markdown: markdown,
        more_information_in_markdown: more_info,
        display_color,
        user_id,
        posted_at: None,
        extra,
    })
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
    postgres: Option<PgPool>,
    cache: Option<Arc<dyn CacheBackend>>,
    /// What pages the first level of the on-call runs a new owner brings.
    run_starter: RunStarterRelay,
}

#[derive(Debug)]
struct DeletedOwnerRows {
    rows: Vec<PgRow>,
    /// The changes these are to alerts, each with the job that was queued with the delete.
    alerts: Vec<(RecordChange, JobWithRecord)>,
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

    /// The changes that a write of `owners` is to alerts, one for each: their on-call rules that
    /// ask who owns them run again. `tenant_id` is the project of an owner that names none.
    fn changes_of_alerts(&self, owners: &[PgRow], tenant_id: Option<&str>) -> Vec<RecordChange> {
        let mut changes: Vec<RecordChange> = Vec::new();
        if self.of.record_type != WorkspaceEventType::Alert {
            return changes;
        }
        for owner in owners {
            let project_id = project_of(owner, tenant_id).unwrap_or_default();
            let alert_id = Uuid::parse_str(&id_of(owner, self.of.record_column));
            let (Ok(project_id), Ok(record_id)) = (Uuid::parse_str(&project_id), alert_id) else {
                continue;
            };
            if changes.iter().all(|change| change.record_id != record_id) {
                changes.push(RecordChange {
                    kind: TriggeredRecordKind::Alert,
                    project_id,
                    record_id,
                    changed: Changed::Owners,
                });
            }
        }
        changes
    }

    /// Runs the on-call rules of an alert whose owners changed. While this server is still
    /// creating the alert, that create does.
    async fn page_for(&self, ctx: HookContext<'_>, change: &RecordChange, job: &JobWithRecord) {
        let Some(pool) = &self.postgres else {
            return;
        };
        if !is_noted_in_create(change.record_id) {
            let feed = run_feed(pool, ctx, &self.feeds, self.cache.as_deref());
            change.page_now(feed, &self.run_starter, job).await;
        }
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
    /// A new owner of an alert brings the job that pages for it, should this server stop. A new
    /// alert's own job does that for the owners its create adds.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let create_by = &on_create.create_by;
        if names_creator_of_new_record(create_by) {
            return Ok(());
        }
        let owner = &create_by.data;
        let tenant_id = create_by.props.tenant_id.as_deref();
        let changes = self.changes_of_alerts(std::slice::from_ref(owner), tenant_id);
        let owner_id = Uuid::parse_str(&id_of(owner, "_id"));
        if let (Some(change), Ok(owner_id)) = (changes.first(), owner_id) {
            if !is_being_created(change.record_id) {
                on_create.job = Some(change.job(owner_id));
            }
        }
        Ok(())
    }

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
        // A new record's creator counts as its owner from the start.
        if !names_creator_of_new_record(&on_create.create_by) {
            let owner_id = Uuid::parse_str(&id_of(&created, "_id")).unwrap_or_default();
            for change in self.changes_of_alerts(std::slice::from_ref(&created), None) {
                self.page_for(ctx, &change, &change.job(owner_id)).await;
            }
        }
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
        let changes = self.changes_of_alerts(&rows, None).into_iter();
        let alerts: Vec<_> = changes
            .map(|change| (change, change.job(Uuid::new_v4())))
            .collect();
        delete_by
            .jobs
            .extend(alerts.iter().map(|(_, job)| job.clone()));
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(DeletedOwnerRows { rows, alerts }),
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
        let mut removed = carried.rows;
        removed.retain(|row| {
            let id = id_of(row, "_id");
            deleted_ids
                .iter()
                .any(|deleted| deleted.to_string().eq_ignore_ascii_case(&id))
        });
        if removed.is_empty() {
            return Ok(());
        }
        for row in &removed {
            self.log_failure(self.tell(ctx.service, row, true, None, props).await);
        }
        for (change, job) in &carried.alerts {
            self.page_for(ctx, change, job).await;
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
