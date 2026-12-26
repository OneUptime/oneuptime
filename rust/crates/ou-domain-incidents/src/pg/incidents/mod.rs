//! [`IncidentsStore`] over Node's tables: incidents, alerts and their episodes, their states
//! and state timelines, notes and the approval of public notes, feeds, postmortem action
//! items, video calls, and the monitors and status pages the routes read.

mod records_notes;
mod rows;
mod who_told_ai;

pub(super) use super::{
    actor_of, decode, decode_all, failed, fit, id_to_write, ids_to_write, optional_id, uuid_of,
    IN_ORDER, SYSTEM_ACTOR,
};
pub(super) use crate::state::{
    AffectedResourceEntry, AiActivityLogEntry, AiActivityStoreExtras, AiHeldPageRow,
    AiPreventiveInsightRow, AiPullRequestFixRow, CallSummaryStatus, DomainError, EpisodeKind,
    EpisodeMemberRecord, EpisodeRecord, FeedItemRecord, FileRecord, IncidentRecord,
    IncidentVideoCallRecord, IncidentsStore, MonitorSummary, NoteKind, NoteRecord, NumberKind,
    PostmortemActionItemRecord, PrivacyScope, ProjectRecord, PublicNoteApprovalPolicy,
    PublicNoteApprovalPolicyStep, PublicNoteApprovalRequestRecord, PublicNoteApprovalStatus,
    PublicNoteApprovalStepRecord, RootCauseSuggestionStatus, StateDefinition,
    StateTimelineRecordKind, StateTimelineRow, StatusPageSummary, WhoWasToldEntry,
};
pub(super) use crate::state::{AlertRecord, NumberSequenceConfig};
pub(super) use async_trait::async_trait;
pub(super) use chrono::{DateTime, NaiveDate, Utc};
pub(super) use ou_db_pg::Slug;
pub(super) use serde::Deserialize;
pub(super) use serde_json::{json, Value};
pub(super) use sqlx::{PgPool, Postgres, Transaction};
pub(super) use std::collections::HashMap;
pub(super) use url::Url;
pub(super) use uuid::Uuid;

/// The color Node gives a feed item it has no other color for (`Gray500`).
pub(super) const FEED_COLOR: &str = "#6b7280";

/// The color a state or severity this store writes is shown in, when it writes one: Node
/// requires one (`color`), and the record of this crate carries none.
pub(super) const DEFAULT_COLOR: &str = "#6b7280";

/// [`IncidentsStore`] over Node's tables, through `pool`.
#[derive(Debug, Clone)]
pub struct PgIncidentsStore {
    pool: PgPool,
}

impl PgIncidentsStore {
    /// A store over `pool`'s database.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub(super) async fn begin(&self) -> Result<Transaction<'static, Postgres>, DomainError> {
        self.pool.begin().await.map_err(failed)
    }

    pub(super) async fn one(&self, sql: &str, id: Uuid) -> Result<Option<Value>, DomainError> {
        sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)
    }

    pub(super) async fn all(&self, sql: &str, id: Uuid) -> Result<Vec<Value>, DomainError> {
        sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)
    }
}

// ---------------------------------------------------------------------------------------
// Tables of each kind of record
// ---------------------------------------------------------------------------------------

/// The columns of a project that number one kind of record (`ProjectService`'s counter).
pub(super) fn sequence_columns(kind: NumberKind) -> (&'static str, &'static str, &'static str) {
    match kind {
        NumberKind::Incident => (
            "incidentCounter",
            "incidentNumbersStartAt",
            "incidentNumberPrefix",
        ),
        NumberKind::Alert => ("alertCounter", "alertNumbersStartAt", "alertNumberPrefix"),
        NumberKind::ScheduledMaintenance => (
            "scheduledMaintenanceCounter",
            "scheduledMaintenanceNumbersStartAt",
            "scheduledMaintenanceNumberPrefix",
        ),
        NumberKind::IncidentEpisode => (
            "incidentEpisodeCounter",
            "incidentEpisodeNumbersStartAt",
            "incidentEpisodeNumberPrefix",
        ),
        NumberKind::AlertEpisode => (
            "alertEpisodeCounter",
            "alertEpisodeNumbersStartAt",
            "alertEpisodeNumberPrefix",
        ),
        NumberKind::SecurityCase => (
            "securityCaseCounter",
            "securityCaseNumbersStartAt",
            "securityCaseNumberPrefix",
        ),
    }
}

pub(super) const NUMBER_KINDS: [(NumberKind, &str); 6] = [
    (NumberKind::Incident, "incident"),
    (NumberKind::Alert, "alert"),
    (NumberKind::ScheduledMaintenance, "scheduledMaintenance"),
    (NumberKind::IncidentEpisode, "incidentEpisode"),
    (NumberKind::AlertEpisode, "alertEpisode"),
    (NumberKind::SecurityCase, "securityCase"),
];

/// A kind of state: its table, and the columns its flags are read from. A scheduled
/// maintenance's states are scheduled, ongoing and resolved where the others' are created,
/// acknowledged and resolved.
pub(super) struct StateTable {
    pub(super) table: &'static str,
    pub(super) created: &'static str,
    pub(super) acknowledged: &'static str,
    pub(super) has_slug: bool,
}

pub(super) fn state_table(kind: StateTimelineRecordKind) -> StateTable {
    match kind {
        StateTimelineRecordKind::Incident | StateTimelineRecordKind::IncidentEpisode => {
            StateTable {
                table: "IncidentState",
                created: "isCreatedState",
                acknowledged: "isAcknowledgedState",
                has_slug: true,
            }
        }
        StateTimelineRecordKind::Alert | StateTimelineRecordKind::AlertEpisode => StateTable {
            table: "AlertState",
            created: "isCreatedState",
            acknowledged: "isAcknowledgedState",
            has_slug: false,
        },
        StateTimelineRecordKind::ScheduledMaintenance => StateTable {
            table: "ScheduledMaintenanceState",
            created: "isScheduledState",
            acknowledged: "isOngoingState",
            has_slug: true,
        },
    }
}

/// A kind of record's state timeline: its table, its record's column, its state's column,
/// and the record's table and current-state column.
pub(super) struct TimelineTable {
    pub(super) table: &'static str,
    pub(super) record: &'static str,
    pub(super) state: &'static str,
    pub(super) parent: &'static str,
    pub(super) parent_state: &'static str,
}

pub(super) fn timeline_table(kind: StateTimelineRecordKind) -> TimelineTable {
    match kind {
        StateTimelineRecordKind::Incident => TimelineTable {
            table: "IncidentStateTimeline",
            record: "incidentId",
            state: "incidentStateId",
            parent: "Incident",
            parent_state: "currentIncidentStateId",
        },
        StateTimelineRecordKind::Alert => TimelineTable {
            table: "AlertStateTimeline",
            record: "alertId",
            state: "alertStateId",
            parent: "Alert",
            parent_state: "currentAlertStateId",
        },
        StateTimelineRecordKind::IncidentEpisode => TimelineTable {
            table: "IncidentEpisodeStateTimeline",
            record: "incidentEpisodeId",
            state: "incidentStateId",
            parent: "IncidentEpisode",
            parent_state: "currentIncidentStateId",
        },
        StateTimelineRecordKind::AlertEpisode => TimelineTable {
            table: "AlertEpisodeStateTimeline",
            record: "alertEpisodeId",
            state: "alertStateId",
            parent: "AlertEpisode",
            parent_state: "currentAlertStateId",
        },
        StateTimelineRecordKind::ScheduledMaintenance => TimelineTable {
            table: "ScheduledMaintenanceStateTimeline",
            record: "scheduledMaintenanceId",
            state: "scheduledMaintenanceStateId",
            parent: "ScheduledMaintenance",
            parent_state: "currentScheduledMaintenanceStateId",
        },
    }
}

/// A kind of episode's tables and columns.
pub(super) struct EpisodeTable {
    pub(super) table: &'static str,
    pub(super) state: &'static str,
    pub(super) rule: &'static str,
    pub(super) last_added: &'static str,
    pub(super) count: &'static str,
    pub(super) members: &'static str,
    pub(super) member_episode: &'static str,
    pub(super) member_record: &'static str,
    pub(super) record_table: &'static str,
    pub(super) record_episode: &'static str,
    pub(super) owner_users: &'static str,
    pub(super) owner_teams: &'static str,
    pub(super) timeline: StateTimelineRecordKind,
}

pub(super) fn episode_table(kind: EpisodeKind) -> EpisodeTable {
    match kind {
        EpisodeKind::Incident => EpisodeTable {
            table: "IncidentEpisode",
            state: "currentIncidentStateId",
            rule: "incidentGroupingRuleId",
            last_added: "lastIncidentAddedAt",
            count: "incidentCount",
            members: "IncidentEpisodeMember",
            member_episode: "incidentEpisodeId",
            member_record: "incidentId",
            record_table: "Incident",
            record_episode: "incidentEpisodeId",
            owner_users: "IncidentEpisodeOwnerUser",
            owner_teams: "IncidentEpisodeOwnerTeam",
            timeline: StateTimelineRecordKind::IncidentEpisode,
        },
        EpisodeKind::Alert => EpisodeTable {
            table: "AlertEpisode",
            state: "currentAlertStateId",
            rule: "alertGroupingRuleId",
            last_added: "lastAlertAddedAt",
            count: "alertCount",
            members: "AlertEpisodeMember",
            member_episode: "alertEpisodeId",
            member_record: "alertId",
            record_table: "Alert",
            record_episode: "alertEpisodeId",
            owner_users: "AlertEpisodeOwnerUser",
            owner_teams: "AlertEpisodeOwnerTeam",
            timeline: StateTimelineRecordKind::AlertEpisode,
        },
    }
}

/// A kind of note's table, its parent's column, its files' table and column, and whether it
/// is a public note (published, and approved where the project asks for approval).
pub(super) struct NoteTable {
    pub(super) table: &'static str,
    pub(super) parent: &'static str,
    pub(super) files: &'static str,
    pub(super) file_note: &'static str,
    pub(super) is_public: bool,
    pub(super) event_type: Option<&'static str>,
}

pub(super) fn note_table(kind: NoteKind) -> NoteTable {
    match kind {
        NoteKind::IncidentPublicNote => NoteTable {
            table: "IncidentPublicNote",
            parent: "incidentId",
            files: "IncidentPublicNoteFile",
            file_note: "incidentPublicNoteId",
            is_public: true,
            event_type: Some("Incident"),
        },
        NoteKind::IncidentInternalNote => NoteTable {
            table: "IncidentInternalNote",
            parent: "incidentId",
            files: "IncidentInternalNoteFile",
            file_note: "incidentInternalNoteId",
            is_public: false,
            event_type: None,
        },
        NoteKind::IncidentEpisodePublicNote => NoteTable {
            table: "IncidentEpisodePublicNote",
            parent: "incidentEpisodeId",
            files: "IncidentEpisodePublicNoteFile",
            file_note: "incidentEpisodePublicNoteId",
            is_public: true,
            event_type: Some("Incident"),
        },
        NoteKind::AlertInternalNote => NoteTable {
            table: "AlertInternalNote",
            parent: "alertId",
            files: "AlertInternalNoteFile",
            file_note: "alertInternalNoteId",
            is_public: false,
            event_type: None,
        },
        NoteKind::ScheduledMaintenancePublicNote => NoteTable {
            table: "ScheduledMaintenancePublicNote",
            parent: "scheduledMaintenanceId",
            files: "ScheduledMaintenancePublicNoteFile",
            file_note: "scheduledMaintenancePublicNoteId",
            is_public: true,
            event_type: Some("ScheduledMaintenance"),
        },
    }
}

/// A kind of record's feed: its table, its record's column, its event type's column, and
/// the event type Node writes for a change of the record's state.
pub(super) struct FeedTable {
    pub(super) table: &'static str,
    pub(super) record: &'static str,
    pub(super) event_type: &'static str,
    pub(super) state_changed: &'static str,
}

/// The feed of the record kind a feed item names (`"Incident"`, `"alert"`,
/// `"IncidentEpisode"`...), in any case and with or without separators.
pub(super) fn feed_table(record_kind: &str) -> Option<FeedTable> {
    let kind: String = record_kind
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    let table = match kind.as_str() {
        "incident" => FeedTable {
            table: "IncidentFeed",
            record: "incidentId",
            event_type: "incidentFeedEventType",
            state_changed: "IncidentStateChanged",
        },
        "alert" => FeedTable {
            table: "AlertFeed",
            record: "alertId",
            event_type: "alertFeedEventType",
            state_changed: "AlertStateChanged",
        },
        "incidentepisode" => FeedTable {
            table: "IncidentEpisodeFeed",
            record: "incidentEpisodeId",
            event_type: "incidentEpisodeFeedEventType",
            state_changed: "EpisodeStateChanged",
        },
        "alertepisode" => FeedTable {
            table: "AlertEpisodeFeed",
            record: "alertEpisodeId",
            event_type: "alertEpisodeFeedEventType",
            state_changed: "EpisodeStateChanged",
        },
        "scheduledmaintenance" => FeedTable {
            table: "ScheduledMaintenanceFeed",
            record: "scheduledMaintenanceId",
            event_type: "scheduledMaintenanceFeedEventType",
            state_changed: "ScheduledMaintenanceStateChanged",
        },
        _ => return None,
    };
    Some(table)
}

/// The state-changed event type this crate writes (`"StateChanged"`), as each feed names it.
pub(super) const STATE_CHANGED: &str = "StateChanged";

// ---------------------------------------------------------------------------------------
// Rows as they are read
// ---------------------------------------------------------------------------------------

#[async_trait]
impl IncidentsStore for PgIncidentsStore {
    fn pg_pool(&self) -> Option<&PgPool> {
        Some(&self.pool)
    }

    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectRecord>, DomainError> {
        self.get_project_impl(project_id).await
    }

    async fn upsert_project(&self, project: ProjectRecord) -> Result<(), DomainError> {
        self.upsert_project_impl(project).await
    }

    async fn take_next_number(
        &self,
        project_id: &str,
        kind: NumberKind,
    ) -> Result<(i64, Option<String>), DomainError> {
        self.take_next_number_impl(project_id, kind).await
    }

    async fn list_states(
        &self,
        project_id: &str,
        record_kind: StateTimelineRecordKind,
    ) -> Result<Vec<StateDefinition>, DomainError> {
        self.list_states_impl(project_id, record_kind).await
    }

    async fn upsert_state(
        &self,
        record_kind: StateTimelineRecordKind,
        state: StateDefinition,
    ) -> Result<(), DomainError> {
        self.upsert_state_impl(record_kind, state).await
    }

    async fn list_timeline_rows(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
    ) -> Result<Vec<StateTimelineRow>, DomainError> {
        self.list_timeline_rows_impl(record_kind, record_id).await
    }

    async fn save_timeline_row(&self, row: StateTimelineRow) -> Result<(), DomainError> {
        self.save_timeline_row_impl(row).await
    }

    async fn set_record_current_state(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
        state_id: &str,
        resolved_at: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        self.set_record_current_state_impl(record_kind, record_id, state_id, resolved_at)
            .await
    }

    async fn get_incident(&self, incident_id: &str) -> Result<Option<IncidentRecord>, DomainError> {
        self.get_incident_impl(incident_id).await
    }

    async fn list_incidents(&self, project_id: &str) -> Result<Vec<IncidentRecord>, DomainError> {
        self.list_incidents_impl(project_id).await
    }

    async fn upsert_incident(&self, incident: IncidentRecord) -> Result<(), DomainError> {
        self.upsert_incident_impl(incident).await
    }

    async fn get_alert(&self, alert_id: &str) -> Result<Option<AlertRecord>, DomainError> {
        self.get_alert_impl(alert_id).await
    }

    async fn list_alerts(&self, project_id: &str) -> Result<Vec<AlertRecord>, DomainError> {
        self.list_alerts_impl(project_id).await
    }

    async fn upsert_alert(&self, alert: AlertRecord) -> Result<(), DomainError> {
        self.upsert_alert_impl(alert).await
    }

    async fn get_episode(
        &self,
        kind: EpisodeKind,
        episode_id: &str,
    ) -> Result<Option<EpisodeRecord>, DomainError> {
        self.get_episode_impl(kind, episode_id).await
    }

    async fn list_episodes(
        &self,
        project_id: &str,
        kind: EpisodeKind,
    ) -> Result<Vec<EpisodeRecord>, DomainError> {
        self.list_episodes_impl(project_id, kind).await
    }

    async fn upsert_episode(&self, episode: EpisodeRecord) -> Result<(), DomainError> {
        self.upsert_episode_impl(episode).await
    }

    async fn list_memberships_for_record(
        &self,
        project_id: &str,
        kind: EpisodeKind,
        record_id: &str,
    ) -> Result<Vec<EpisodeMemberRecord>, DomainError> {
        self.list_memberships_for_record_impl(project_id, kind, record_id)
            .await
    }

    async fn list_members_of_episode(
        &self,
        kind: EpisodeKind,
        episode_id: &str,
    ) -> Result<Vec<EpisodeMemberRecord>, DomainError> {
        self.list_members_of_episode_impl(kind, episode_id).await
    }

    async fn add_episode_member(&self, member: EpisodeMemberRecord) -> Result<(), DomainError> {
        self.add_episode_member_impl(member).await
    }

    async fn get_file(&self, file_id: &str) -> Result<Option<FileRecord>, DomainError> {
        self.get_file_impl(file_id).await
    }

    async fn upsert_file(&self, file: FileRecord) -> Result<(), DomainError> {
        self.upsert_file_impl(file).await
    }

    async fn get_note(
        &self,
        kind: NoteKind,
        note_id: &str,
    ) -> Result<Option<NoteRecord>, DomainError> {
        self.get_note_impl(kind, note_id).await
    }

    async fn upsert_note(&self, note: NoteRecord) -> Result<(), DomainError> {
        self.upsert_note_impl(note).await
    }

    async fn get_approval_policy(
        &self,
        project_id: &str,
        note_kind: NoteKind,
    ) -> Result<Option<PublicNoteApprovalPolicy>, DomainError> {
        self.get_approval_policy_impl(project_id, note_kind).await
    }

    async fn upsert_approval_policy(
        &self,
        note_kind: NoteKind,
        policy: PublicNoteApprovalPolicy,
    ) -> Result<(), DomainError> {
        self.upsert_approval_policy_impl(note_kind, policy).await
    }

    async fn get_approval_request(
        &self,
        note_kind: NoteKind,
        note_id: &str,
    ) -> Result<Option<PublicNoteApprovalRequestRecord>, DomainError> {
        self.get_approval_request_impl(note_kind, note_id).await
    }

    async fn upsert_approval_request(
        &self,
        req: PublicNoteApprovalRequestRecord,
    ) -> Result<(), DomainError> {
        self.upsert_approval_request_impl(req).await
    }

    async fn append_feed_items(&self, items: Vec<FeedItemRecord>) -> Result<(), DomainError> {
        self.append_feed_items_impl(items).await
    }

    async fn list_feed_items(
        &self,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Vec<FeedItemRecord>, DomainError> {
        self.list_feed_items_impl(record_kind, record_id).await
    }

    async fn list_action_items(
        &self,
        incident_id: &str,
    ) -> Result<Vec<PostmortemActionItemRecord>, DomainError> {
        self.list_action_items_impl(incident_id).await
    }

    async fn get_action_item(
        &self,
        action_item_id: &str,
    ) -> Result<Option<PostmortemActionItemRecord>, DomainError> {
        self.get_action_item_impl(action_item_id).await
    }

    async fn upsert_action_item(
        &self,
        item: PostmortemActionItemRecord,
    ) -> Result<(), DomainError> {
        self.upsert_action_item_impl(item).await
    }

    async fn get_video_call(
        &self,
        call_id: &str,
    ) -> Result<Option<IncidentVideoCallRecord>, DomainError> {
        self.get_video_call_impl(call_id).await
    }

    async fn upsert_video_call(&self, call: IncidentVideoCallRecord) -> Result<(), DomainError> {
        self.upsert_video_call_impl(call).await
    }

    async fn review_suggested_root_cause(
        &self,
        call_id: &str,
        decision: RootCauseSuggestionStatus,
        reviewed: Option<(DateTime<Utc>, Option<String>)>,
    ) -> Result<bool, DomainError> {
        self.review_suggested_root_cause_impl(call_id, decision, reviewed)
            .await
    }

    async fn list_affected_resources(
        &self,
        project_id: &str,
    ) -> Result<Vec<AffectedResourceEntry>, DomainError> {
        self.list_affected_resources_impl(project_id).await
    }

    async fn upsert_affected_resource(
        &self,
        entry: AffectedResourceEntry,
    ) -> Result<(), DomainError> {
        self.upsert_affected_resource_impl(entry).await
    }

    async fn get_monitor(&self, monitor_id: &str) -> Result<Option<MonitorSummary>, DomainError> {
        self.get_monitor_impl(monitor_id).await
    }

    async fn list_monitors(&self, project_id: &str) -> Result<Vec<MonitorSummary>, DomainError> {
        self.list_monitors_impl(project_id).await
    }

    async fn list_project_severities(
        &self,
        project_id: &str,
    ) -> Result<(Vec<(String, String)>, Vec<(String, String)>), DomainError> {
        self.list_project_severities_impl(project_id).await
    }

    async fn upsert_monitor(&self, monitor: MonitorSummary) -> Result<(), DomainError> {
        self.upsert_monitor_impl(monitor).await
    }

    async fn list_status_pages(
        &self,
        project_id: &str,
    ) -> Result<Vec<StatusPageSummary>, DomainError> {
        self.list_status_pages_impl(project_id).await
    }

    async fn upsert_status_page(&self, page: StatusPageSummary) -> Result<(), DomainError> {
        self.upsert_status_page_impl(page).await
    }

    async fn list_who_was_told(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Vec<WhoWasToldEntry>, DomainError> {
        self.list_who_was_told_impl(project_id, record_kind, record_id)
            .await
    }

    async fn add_who_was_told(&self, entry: WhoWasToldEntry) -> Result<(), DomainError> {
        self.add_who_was_told_impl(entry).await
    }

    async fn list_ai_activity_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<AiActivityLogEntry>, DomainError> {
        self.list_ai_activity_logs_impl(project_id).await
    }

    async fn list_ai_activity_extras(
        &self,
        project_id: &str,
    ) -> Result<AiActivityStoreExtras, DomainError> {
        self.list_ai_activity_extras_impl(project_id).await
    }

    async fn add_ai_activity_log(&self, entry: AiActivityLogEntry) -> Result<(), DomainError> {
        self.add_ai_activity_log_impl(entry).await
    }
}
