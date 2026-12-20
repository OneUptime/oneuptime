//! [`IncidentsStore`] over Node's tables: incidents, alerts and their episodes, their states
//! and state timelines, notes and the approval of public notes, feeds, postmortem action
//! items, video calls, and the monitors and status pages the routes read.

use super::{
    actor_of, decode, decode_all, failed, fit, id_to_write, ids_to_write, optional_id, uuid_of,
    IN_ORDER, SYSTEM_ACTOR,
};
use crate::state::{
    AffectedResourceEntry, AiActivityLogEntry, AiActivityStoreExtras, AiHeldPageRow,
    AiPreventiveInsightRow, AiPullRequestFixRow, CallSummaryStatus, DomainError, EpisodeKind,
    EpisodeMemberRecord, EpisodeRecord, FeedItemRecord, FileRecord, IncidentRecord,
    IncidentVideoCallRecord, IncidentsStore, MonitorSummary, NoteKind, NoteRecord, NumberKind,
    PostmortemActionItemRecord, PrivacyScope, ProjectRecord, PublicNoteApprovalPolicy,
    PublicNoteApprovalPolicyStep, PublicNoteApprovalRequestRecord, PublicNoteApprovalStatus,
    PublicNoteApprovalStepRecord, RootCauseSuggestionStatus, StateDefinition,
    StateTimelineRecordKind, StateTimelineRow, StatusPageSummary, WhoWasToldEntry,
};
use crate::state::{AlertRecord, NumberSequenceConfig};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use ou_db_pg::Slug;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Transaction};
use std::collections::HashMap;
use url::Url;
use uuid::Uuid;

/// The color Node gives a feed item it has no other color for (`Gray500`).
const FEED_COLOR: &str = "#6b7280";

/// The color a state or severity this store writes is shown in, when it writes one: Node
/// requires one (`color`), and the record of this crate carries none.
const DEFAULT_COLOR: &str = "#6b7280";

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

    async fn begin(&self) -> Result<Transaction<'static, Postgres>, DomainError> {
        self.pool.begin().await.map_err(failed)
    }

    async fn one(&self, sql: &str, id: Uuid) -> Result<Option<Value>, DomainError> {
        sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)
    }

    async fn all(&self, sql: &str, id: Uuid) -> Result<Vec<Value>, DomainError> {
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
fn sequence_columns(kind: NumberKind) -> (&'static str, &'static str, &'static str) {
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

const NUMBER_KINDS: [(NumberKind, &str); 6] = [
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
struct StateTable {
    table: &'static str,
    created: &'static str,
    acknowledged: &'static str,
    has_slug: bool,
}

fn state_table(kind: StateTimelineRecordKind) -> StateTable {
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
struct TimelineTable {
    table: &'static str,
    record: &'static str,
    state: &'static str,
    parent: &'static str,
    parent_state: &'static str,
}

fn timeline_table(kind: StateTimelineRecordKind) -> TimelineTable {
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
struct EpisodeTable {
    table: &'static str,
    state: &'static str,
    rule: &'static str,
    last_added: &'static str,
    count: &'static str,
    members: &'static str,
    member_episode: &'static str,
    member_record: &'static str,
    record_table: &'static str,
    record_episode: &'static str,
    owner_users: &'static str,
    owner_teams: &'static str,
    timeline: StateTimelineRecordKind,
}

fn episode_table(kind: EpisodeKind) -> EpisodeTable {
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
struct NoteTable {
    table: &'static str,
    parent: &'static str,
    files: &'static str,
    file_note: &'static str,
    is_public: bool,
    event_type: Option<&'static str>,
}

fn note_table(kind: NoteKind) -> NoteTable {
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
struct FeedTable {
    table: &'static str,
    record: &'static str,
    event_type: &'static str,
    state_changed: &'static str,
}

/// The feed of the record kind a feed item names (`"Incident"`, `"alert"`,
/// `"IncidentEpisode"`...), in any case and with or without separators.
fn feed_table(record_kind: &str) -> Option<FeedTable> {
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
const STATE_CHANGED: &str = "StateChanged";

// ---------------------------------------------------------------------------------------
// Rows as they are read
// ---------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectRow {
    id: String,
    name: String,
    enable_ai: bool,
    ai_context: Option<String>,
    limit_incidents_to_one_episode: bool,
    limit_alerts_to_one_episode: bool,
    disable_on_call_notification_fallback: bool,
    require_phone_method_for_on_call: bool,
    sequences: HashMap<String, (i64, Option<i64>, Option<String>)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrivacyRow {
    is_private: bool,
    owner_user_ids: Vec<String>,
    owner_team_ids: Vec<String>,
}

impl From<PrivacyRow> for PrivacyScope {
    fn from(row: PrivacyRow) -> Self {
        Self {
            is_private: row.is_private,
            owner_user_ids: row.owner_user_ids,
            owner_team_ids: row.owner_team_ids,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IncidentRow {
    id: String,
    project_id: String,
    title: String,
    description: Option<String>,
    current_incident_state_id: String,
    incident_severity_id: Option<String>,
    incident_number: Option<i64>,
    incident_number_with_prefix: Option<String>,
    declared_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    root_cause: Option<String>,
    postmortem_note: Option<String>,
    postmortem_attachment_ids: Vec<String>,
    monitor_ids: Vec<String>,
    label_ids: Vec<String>,
    service_ids: Vec<String>,
    status_page_ids: Vec<String>,
    status_pages_notified_on_creation: Option<Value>,
    privacy: PrivacyRow,
    is_visible_on_status_page: bool,
}

/// The ids a JSON column holds as a list of strings (`statusPagesNotifiedOnCreation`):
/// anything else in it is not an id.
fn id_list(value: Option<Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| item.as_str().map(str::to_lowercase))
            .collect(),
        _ => Vec::new(),
    }
}

impl From<IncidentRow> for IncidentRecord {
    fn from(row: IncidentRow) -> Self {
        Self {
            id: row.id,
            project_id: row.project_id,
            title: row.title,
            description: row.description.unwrap_or_default(),
            current_incident_state_id: row.current_incident_state_id,
            incident_severity_id: row.incident_severity_id,
            incident_number: row.incident_number.unwrap_or_default(),
            incident_number_with_prefix: row.incident_number_with_prefix.unwrap_or_default(),
            declared_at: row.declared_at,
            created_at: row.created_at,
            root_cause: row.root_cause,
            postmortem_note: row.postmortem_note.unwrap_or_default(),
            postmortem_attachment_ids: row.postmortem_attachment_ids,
            monitor_ids: row.monitor_ids,
            label_ids: row.label_ids,
            service_ids: row.service_ids,
            status_page_ids: row.status_page_ids,
            status_pages_notified_on_creation: id_list(row.status_pages_notified_on_creation),
            privacy: row.privacy.into(),
            is_visible_on_status_page: row.is_visible_on_status_page,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AlertRow {
    id: String,
    project_id: String,
    title: String,
    description: Option<String>,
    current_alert_state_id: String,
    alert_severity_id: Option<String>,
    alert_number: Option<i64>,
    alert_number_with_prefix: Option<String>,
    created_at: DateTime<Utc>,
    monitor_id: Option<String>,
    label_ids: Vec<String>,
    service_ids: Vec<String>,
    affected_resource_id: Option<String>,
    series_fingerprint: Option<String>,
    privacy: PrivacyRow,
}

impl From<AlertRow> for AlertRecord {
    fn from(row: AlertRow) -> Self {
        Self {
            id: row.id,
            project_id: row.project_id,
            title: row.title,
            description: row.description.unwrap_or_default(),
            current_alert_state_id: row.current_alert_state_id,
            alert_severity_id: row.alert_severity_id,
            alert_number: row.alert_number.unwrap_or_default(),
            alert_number_with_prefix: row.alert_number_with_prefix.unwrap_or_default(),
            created_at: row.created_at,
            monitor_id: row.monitor_id,
            label_ids: row.label_ids,
            service_ids: row.service_ids,
            affected_resource_id: row.affected_resource_id,
            series_fingerprint: row.series_fingerprint,
            privacy: row.privacy.into(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NoteRow {
    id: String,
    project_id: String,
    parent_id: String,
    note: String,
    pending_note: Option<String>,
    attachment_ids: Vec<String>,
    is_published: bool,
    created_by_user_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApprovalStepRow {
    id: String,
    name: Option<String>,
    order: u32,
    user_ids: Vec<String>,
    team_ids: Vec<String>,
}

/// A note's approval as Node keeps it (`approvalStatus`, `approval`: the round it is in).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NoteApprovalRow {
    id: String,
    project_id: String,
    approval_status: String,
    approval: Option<Value>,
}

/// One step's approval of a note in a round (`PublicNoteApprovalGiven`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApprovalGiven {
    step_id: String,
    user_id: String,
    at: DateTime<Utc>,
    comment: Option<String>,
}

/// A round's rejection (`PublicNoteApprovalRejection`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApprovalRejection {
    step_id: Option<String>,
    user_id: String,
    at: DateTime<Utc>,
    reason: String,
}

/// A note's round (`PublicNoteApprovalRound`): what this crate reads of it.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ApprovalRound {
    submitted_by_user_id: Option<String>,
    approvals: Vec<ApprovalGiven>,
    rejection: Option<ApprovalRejection>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FeedRow {
    id: String,
    project_id: String,
    record_id: String,
    feed_info_in_markdown: String,
    user_id: Option<String>,
    event_type: String,
    created_at: DateTime<Utc>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActionItemRow {
    id: String,
    project_id: String,
    incident_id: String,
    title: String,
    due_date: Option<DateTime<Utc>>,
    status: Option<String>,
}

impl From<ActionItemRow> for PostmortemActionItemRecord {
    fn from(row: ActionItemRow) -> Self {
        Self {
            id: row.id,
            project_id: row.project_id,
            incident_id: row.incident_id,
            title: row.title,
            due_date: row.due_date.map(|due| due.to_rfc3339()),
            is_completed: row.status.as_deref() == Some("Done"),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VideoCallRow {
    id: String,
    project_id: String,
    incident_id: String,
    provider: String,
    title: Option<String>,
    transcript: Option<String>,
    transcript_source: Option<String>,
    call_summary_status: Option<String>,
    call_summary: Option<Value>,
    root_cause_suggestion_status: Option<String>,
    root_cause_suggestion_reviewed_at: Option<DateTime<Utc>>,
    root_cause_suggestion_reviewed_by_user_id: Option<String>,
    call_summary_posts: Option<Value>,
}

/// The status of a call's summary as Node words it (`CallSummaryStatus`): none until one is
/// asked for, `Pending` while it is read.
fn call_summary_status_text(status: CallSummaryStatus) -> Option<&'static str> {
    match status {
        CallSummaryStatus::NotStarted => None,
        CallSummaryStatus::Running => Some("Pending"),
        CallSummaryStatus::Ready => Some("Ready"),
        CallSummaryStatus::Failed => Some("Failed"),
    }
}

fn call_summary_status_of(text: Option<&str>) -> CallSummaryStatus {
    match text {
        Some("Pending") => CallSummaryStatus::Running,
        Some("Ready") => CallSummaryStatus::Ready,
        Some("Failed") => CallSummaryStatus::Failed,
        _ => CallSummaryStatus::NotStarted,
    }
}

fn root_cause_status_text(status: RootCauseSuggestionStatus) -> &'static str {
    match status {
        RootCauseSuggestionStatus::Suggested => "Suggested",
        RootCauseSuggestionStatus::Accepted => "Accepted",
        RootCauseSuggestionStatus::Dismissed => "Dismissed",
    }
}

fn root_cause_status_of(text: Option<&str>) -> Option<RootCauseSuggestionStatus> {
    match text {
        Some("Suggested") => Some(RootCauseSuggestionStatus::Suggested),
        Some("Accepted") => Some(RootCauseSuggestionStatus::Accepted),
        Some("Dismissed") => Some(RootCauseSuggestionStatus::Dismissed),
        _ => None,
    }
}

/// A call's summary as Node keeps it (`CallSummary`, version 1): prefers the structured
/// transcript-cited `call.call_summary` JSON when present; falls back to legacy fields only
/// when `call.call_summary` was not provided.
fn call_summary_json(call: &IncidentVideoCallRecord, generated_at: DateTime<Utc>) -> Option<Value> {
    if let Some(ref structured) = call.call_summary {
        return Some(structured.clone());
    }
    if call.call_summary_text.is_none() && call.suggested_root_cause.is_none() {
        return None;
    }
    let root_cause = match &call.suggested_root_cause {
        Some(cause) => json!({"outcome": "Suggested", "summary": cause, "citations": []}),
        None => json!({"outcome": "NotEnoughDiscussion", "citations": []}),
    };
    let findings: Vec<Value> = call
        .call_summary_text
        .iter()
        .map(|text| json!({"text": text, "citations": [], "kind": "Confirmed"}))
        .collect();
    Some(json!({
        "version": 1,
        "runId": call.id,
        "generatedAt": generated_at.to_rfc3339(),
        "rootCause": root_cause,
        "findings": findings,
        "stepsTried": [],
        "decisions": [],
        "actions": [],
        "openQuestions": [],
        "linesRead": 0,
        "partsRead": 0,
    }))
}

/// The workspaces a call's summary may be posted in (`WorkspaceType`).
const WORKSPACE_TYPES: [&str; 4] = ["Slack", "MicrosoftTeams", "Mattermost", "Matrix"];

/// The posts a call's column keeps (`CallSummaryPosts.read`): none unless it holds a list.
fn posts_of(posts: Option<&Value>) -> impl Iterator<Item = &Value> {
    posts
        .and_then(|posts| posts.get("posts"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// A post's messages that are messages (`readWorkspacePostedMessage`): in a workspace
/// OneUptime knows, in a channel it names.
fn messages_of(post: &Value) -> impl Iterator<Item = &Value> {
    post.get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|message| {
            let text = |key: &str| message.get(key).and_then(Value::as_str);
            text("workspaceType").is_some_and(|w| WORKSPACE_TYPES.contains(&w))
                && text("channelId").is_some_and(|id| !id.is_empty())
        })
}

/// The channel a message was posted in, by its name, else its id; and whether OneUptime can
/// delete the message there, which it can only by the id the workspace gave it
/// (`WorkspacePostedMessage.messageId`).
fn channel_of(message: &Value) -> (String, bool) {
    let text = |key: &str| {
        message
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    let channel = text("channelName").or_else(|| text("channelId"));
    (
        channel.unwrap_or_default().to_string(),
        text("messageId").is_some(),
    )
}

/// The channels of a call's posts: those OneUptime can take its message back from, and
/// those where its message stays.
fn channels_of_posts(posts: Option<&Value>) -> (Vec<String>, Vec<String>) {
    let mut posted = Vec::new();
    let mut undeletable = Vec::new();
    for message in posts_of(posts).flat_map(messages_of) {
        let (channel, deletable) = channel_of(message);
        if deletable {
            posted.push(channel);
        } else {
            undeletable.push(channel);
        }
    }
    (posted, undeletable)
}

/// The call's posts as Node keeps them (`CallSummaryPosts`), from those `stored`. This crate
/// posts in no workspace, so it only takes posts back: each message stays while the call
/// names its channel among those of its kind, and a post with no message stays while the
/// call has its transcript. None when no post is left (`CallSummaryPosts.toValue`).
fn call_summary_posts_json(
    call: &IncidentVideoCallRecord,
    stored: Option<&Value>,
) -> Option<Value> {
    let kept = |message: &&Value| {
        let (channel, deletable) = channel_of(message);
        let named = if deletable {
            &call.posted_channel_names
        } else {
            &call.undeletable_channel_names
        };
        named.contains(&channel)
    };
    let posts: Vec<Value> = posts_of(stored)
        .filter_map(|post| {
            let had_messages = messages_of(post).next().is_some();
            let messages: Vec<Value> = messages_of(post).filter(kept).cloned().collect();
            if messages.is_empty() && (had_messages || call.transcript.is_none()) {
                return None;
            }
            let mut post = post.as_object()?.clone();
            post.insert("messages".to_string(), Value::Array(messages));
            Some(Value::Object(post))
        })
        .collect();
    (!posts.is_empty()).then(|| json!({ "posts": posts }))
}

impl From<VideoCallRow> for IncidentVideoCallRecord {
    fn from(row: VideoCallRow) -> Self {
        let summary = row.call_summary.as_ref();
        let call_summary_text = summary
            .and_then(|s| s.pointer("/findings/0/text"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let suggested_root_cause = summary
            .filter(|s| {
                s.pointer("/rootCause/outcome").and_then(Value::as_str) == Some("Suggested")
            })
            .and_then(|s| s.pointer("/rootCause/summary"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let (posted_channel_names, undeletable_channel_names) =
            channels_of_posts(row.call_summary_posts.as_ref());
        Self {
            id: row.id,
            project_id: row.project_id,
            incident_id: row.incident_id,
            provider: row.provider,
            title: row.title.unwrap_or_default(),
            transcript: row.transcript,
            transcript_source: row.transcript_source,
            call_summary_status: call_summary_status_of(row.call_summary_status.as_deref()),
            call_summary: row.call_summary,
            call_summary_text,
            suggested_root_cause,
            root_cause_suggestion_status: root_cause_status_of(
                row.root_cause_suggestion_status.as_deref(),
            ),
            root_cause_suggestion_reviewed_at: row.root_cause_suggestion_reviewed_at,
            root_cause_suggestion_reviewed_by_user_id: row
                .root_cause_suggestion_reviewed_by_user_id,
            posted_channel_names,
            undeletable_channel_names,
        }
    }
}

// ---------------------------------------------------------------------------------------
// Queries
// ---------------------------------------------------------------------------------------

/// The ids a join table links a record to, as a JSON list.
fn links(table: &str, owner: &str, link: &str, alias: &str) -> String {
    format!(
        r#"COALESCE((SELECT jsonb_agg(l."{link}" ORDER BY l."{link}") FROM "{table}" l WHERE l."{owner}" = {alias}."_id"), '[]'::jsonb)"#
    )
}

/// The ids an owner table (`IncidentOwnerUser`...) names for a record, as a JSON list.
fn owners(table: &str, owner: &str, link: &str, alias: &str) -> String {
    format!(
        r#"COALESCE((SELECT jsonb_agg(o."{link}" ORDER BY o."createdAt", o."_id") FROM "{table}" o WHERE o."{owner}" = {alias}."_id" AND o."deletedAt" IS NULL), '[]'::jsonb)"#
    )
}

fn incident_select(filter: &str) -> String {
    format!(
        r#"SELECT jsonb_build_object(
            'id', i."_id", 'projectId', i."projectId", 'title', i."title",
            'description', i."description", 'currentIncidentStateId', i."currentIncidentStateId",
            'incidentSeverityId', i."incidentSeverityId", 'incidentNumber', i."incidentNumber",
            'incidentNumberWithPrefix', i."incidentNumberWithPrefix", 'declaredAt', i."declaredAt",
            'createdAt', i."createdAt", 'rootCause', i."rootCause", 'postmortemNote', i."postmortemNote",
            'postmortemAttachmentIds', {attachments}, 'monitorIds', {monitors},
            'labelIds', {labels}, 'serviceIds', {services}, 'statusPageIds', {pages},
            'statusPagesNotifiedOnCreation', i."statusPagesNotifiedOnCreation",
            'isVisibleOnStatusPage', i."isVisibleOnStatusPage",
            'privacy', jsonb_build_object('isPrivate', i."isPrivate", 'ownerUserIds', {users},
                'ownerTeamIds', {teams}))
        FROM "Incident" i WHERE {filter} AND i."deletedAt" IS NULL"#,
        attachments = links(
            "IncidentPostmortemAttachmentFile",
            "incidentId",
            "fileId",
            "i"
        ),
        monitors = links("IncidentMonitor", "incidentId", "monitorId", "i"),
        labels = links("IncidentLabel", "incidentId", "labelId", "i"),
        services = links("IncidentService", "incidentId", "serviceId", "i"),
        pages = links("IncidentStatusPage", "incidentId", "statusPageId", "i"),
        users = owners("IncidentOwnerUser", "incidentId", "userId", "i"),
        teams = owners("IncidentOwnerTeam", "incidentId", "teamId", "i"),
    )
}

/// The resource an alert is about, of the kinds an alert names one by (its host, network
/// device, Kubernetes cluster, Docker host or cloud resource), the first of them.
const ALERT_RESOURCE: &str = r#"COALESCE(
    (SELECT r."hostId"::text FROM "AlertHost" r WHERE r."alertId" = a."_id" ORDER BY r."hostId" LIMIT 1),
    (SELECT r."networkDeviceId"::text FROM "AlertNetworkDevice" r WHERE r."alertId" = a."_id" ORDER BY r."networkDeviceId" LIMIT 1),
    (SELECT r."kubernetesClusterId"::text FROM "AlertKubernetesCluster" r WHERE r."alertId" = a."_id" ORDER BY r."kubernetesClusterId" LIMIT 1),
    (SELECT r."dockerHostId"::text FROM "AlertDockerHost" r WHERE r."alertId" = a."_id" ORDER BY r."dockerHostId" LIMIT 1),
    (SELECT r."cloudResourceId"::text FROM "AlertCloudResource" r WHERE r."alertId" = a."_id" ORDER BY r."cloudResourceId" LIMIT 1))"#;

fn alert_select(filter: &str) -> String {
    format!(
        r#"SELECT jsonb_build_object(
            'id', a."_id", 'projectId', a."projectId", 'title', a."title",
            'description', a."description", 'currentAlertStateId', a."currentAlertStateId",
            'alertSeverityId', a."alertSeverityId", 'alertNumber', a."alertNumber",
            'alertNumberWithPrefix', a."alertNumberWithPrefix", 'createdAt', a."createdAt",
            'monitorId', a."monitorId", 'labelIds', {labels}, 'serviceIds', {services},
            'affectedResourceId', {ALERT_RESOURCE}, 'seriesFingerprint', a."seriesFingerprint",
            'privacy', jsonb_build_object('isPrivate', a."isPrivate", 'ownerUserIds', {users},
                'ownerTeamIds', {teams}))
        FROM "Alert" a WHERE {filter} AND a."deletedAt" IS NULL"#,
        labels = links("AlertLabel", "alertId", "labelId", "a"),
        services = links("AlertService", "alertId", "serviceId", "a"),
        users = owners("AlertOwnerUser", "alertId", "userId", "a"),
        teams = owners("AlertOwnerTeam", "alertId", "teamId", "a"),
    )
}

/// An episode as this crate reads it. Node keeps no list of the times an episode was opened
/// again: they are the times its state timeline went back to a created state after its
/// first row. An incident episode is on the status pages its incidents are on, and is never
/// flapping (Node flags flapping on alert episodes only).
fn episode_select(kind: EpisodeKind, filter: &str) -> String {
    let t = episode_table(kind);
    let tl = timeline_table(t.timeline);
    let st = state_table(t.timeline);
    let (postmortem, visible, flapping, pages) = match kind {
        EpisodeKind::Incident => (
            r#"COALESCE(e."postmortemNote", '')"#,
            r#"e."isVisibleOnStatusPage""#,
            "false",
            r#"COALESCE((SELECT jsonb_agg(DISTINCT p."statusPageId") FROM "IncidentEpisodeMember" m
                JOIN "IncidentStatusPage" p ON p."incidentId" = m."incidentId"
                WHERE m."incidentEpisodeId" = e."_id" AND m."deletedAt" IS NULL), '[]'::jsonb)"#,
        ),
        EpisodeKind::Alert => ("''", "false", r#"e."isFlapping""#, "'[]'::jsonb"),
    };
    let kind_name = match kind {
        EpisodeKind::Incident => "Incident",
        EpisodeKind::Alert => "Alert",
    };
    format!(
        r#"SELECT jsonb_build_object(
            'id', e."_id", 'projectId', e."projectId", 'kind', '{kind_name}', 'title', e."title",
            'description', e."description", 'titleTemplate', e."titleTemplate",
            'descriptionTemplate', e."descriptionTemplate",
            'currentStateId', e."{state}", 'groupingRuleId', e."{rule}",
            'groupingKey', e."groupingKey", 'episodeNumber', COALESCE(e."episodeNumber", 0),
            'episodeNumberWithPrefix', COALESCE(e."episodeNumberWithPrefix", ''),
            'postmortemNote', {postmortem}, 'statusPageIds', {pages},
            'isVisibleOnStatusPage', {visible}, 'createdAt', e."createdAt",
            'lastActivityAt', COALESCE(e."{last}", e."createdAt"), 'resolvedAt', e."resolvedAt",
            'reopenTimestamps', COALESCE((SELECT jsonb_agg(r."startsAt" ORDER BY r."startsAt")
                FROM "{tl_table}" r JOIN "{st_table}" s ON s."_id" = r."{tl_state}"
                WHERE r."{tl_record}" = e."_id" AND r."deletedAt" IS NULL AND s."{created}"
                AND r."startsAt" > (SELECT MIN(f."startsAt") FROM "{tl_table}" f
                    WHERE f."{tl_record}" = e."_id" AND f."deletedAt" IS NULL)), '[]'::jsonb),
            'isFlapping', {flapping},
            'privacy', jsonb_build_object('isPrivate', e."isPrivate", 'ownerUserIds', {users},
                'ownerTeamIds', {teams}))
        FROM "{table}" e WHERE {filter} AND e."deletedAt" IS NULL"#,
        state = t.state,
        rule = t.rule,
        last = t.last_added,
        table = t.table,
        tl_table = tl.table,
        tl_state = tl.state,
        tl_record = tl.record,
        st_table = st.table,
        created = st.created,
        users = owners(t.owner_users, t.member_episode, "userId", "e"),
        teams = owners(t.owner_teams, t.member_episode, "teamId", "e"),
    )
}

/// Replaces the ids a join table links a record to with `ids`.
async fn replace_links(
    tx: &mut Transaction<'static, Postgres>,
    table: &str,
    owner: &str,
    link: &str,
    owner_id: Uuid,
    ids: &[Uuid],
) -> Result<(), DomainError> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"DELETE FROM "{table}" WHERE "{owner}" = $1 AND NOT ("{link}" = ANY($2))"#
    )))
    .bind(owner_id)
    .bind(ids)
    .execute(&mut **tx)
    .await
    .map_err(failed)?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("{owner}", "{link}") SELECT $1, x FROM unnest($2::uuid[]) x
           ON CONFLICT DO NOTHING"#
    )))
    .bind(owner_id)
    .bind(ids)
    .execute(&mut **tx)
    .await
    .map_err(failed)?;
    Ok(())
}

/// Replaces the users or teams an owner table (`IncidentOwnerUser`...) names for a record
/// with `ids`: those no longer named are deleted, as Node deletes them, and each one newly
/// named gets its row.
async fn replace_owners(
    tx: &mut Transaction<'static, Postgres>,
    table: &str,
    owner: &str,
    link: &str,
    project_id: Uuid,
    owner_id: Uuid,
    ids: &[Uuid],
) -> Result<(), DomainError> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"DELETE FROM "{table}" WHERE "{owner}" = $1 AND NOT ("{link}" = ANY($2))"#
    )))
    .bind(owner_id)
    .bind(ids)
    .execute(&mut **tx)
    .await
    .map_err(failed)?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "{link}", "{owner}", "version",
               "createdByActorType", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), $3, x.id, $1, 1, '{SYSTEM_ACTOR}', {IN_ORDER}, {IN_ORDER}
           FROM unnest($2::uuid[]) WITH ORDINALITY AS x(id, n)
           WHERE NOT EXISTS (SELECT 1 FROM "{table}" o WHERE o."{owner}" = $1 AND o."{link}" = x.id
               AND o."deletedAt" IS NULL)"#
    )))
    .bind(owner_id)
    .bind(ids)
    .bind(project_id)
    .execute(&mut **tx)
    .await
    .map_err(failed)?;
    Ok(())
}

/// An action item's due date as a time: an instant, or a day (its start, in UTC).
fn due_date_of(raw: Option<&str>) -> Result<Option<DateTime<Utc>>, DomainError> {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Ok(None);
    };
    if let Ok(at) = DateTime::parse_from_rfc3339(raw) {
        return Ok(Some(at.with_timezone(&Utc)));
    }
    NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .ok()
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .map(|at| Some(at.and_utc()))
        .ok_or_else(|| DomainError::BadData(format!("\"{raw}\" is not a valid due date.")))
}

#[async_trait]
impl IncidentsStore for PgIncidentsStore {
    fn pg_pool(&self) -> Option<&PgPool> {
        Some(&self.pool)
    }

    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(None);
        };
        let sequences: Vec<String> = NUMBER_KINDS
            .iter()
            .map(|(kind, name)| {
                let (counter, starts_at, prefix) = sequence_columns(*kind);
                format!(
                    r#"'{name}', jsonb_build_array(p."{counter}", p."{starts_at}", p."{prefix}")"#
                )
            })
            .collect();
        let sql = format!(
            r#"SELECT jsonb_build_object('id', p."_id", 'name', p."name", 'enableAi', p."enableAi",
                'aiContext', p."aiContext",
                'limitIncidentsToOneEpisode', p."limitIncidentsToOneEpisode",
                'limitAlertsToOneEpisode', p."limitAlertsToOneEpisode",
                'disableOnCallNotificationFallback', p."disableOnCallNotificationFallback",
                'requirePhoneMethodForOnCall', COALESCE(p."requirePhoneMethodForOnCall", false),
                'sequences', jsonb_build_object({}))
            FROM "Project" p WHERE p."_id" = $1 AND p."deletedAt" IS NULL"#,
            sequences.join(", ")
        );
        let Some(row) = self.one(&sql, id).await? else {
            return Ok(None);
        };
        let row: ProjectRow = decode(row)?;
        let sequences = NUMBER_KINDS
            .iter()
            .filter_map(|(kind, name)| {
                row.sequences
                    .get(*name)
                    .map(|(counter, starts_at, prefix)| {
                        let config = NumberSequenceConfig {
                            counter: *counter,
                            starts_at: *starts_at,
                            prefix: prefix.clone(),
                        };
                        (*kind, config)
                    })
            })
            .collect();
        Ok(Some(ProjectRecord {
            id: row.id,
            name: row.name,
            enable_ai: row.enable_ai,
            ai_context: row.ai_context,
            limit_incidents_to_one_episode: row.limit_incidents_to_one_episode,
            limit_alerts_to_one_episode: row.limit_alerts_to_one_episode,
            sequences,
            is_on_call_fallback_enabled: !row.disable_on_call_notification_fallback,
            require_phone_method_for_on_call: row.require_phone_method_for_on_call,
        }))
    }

    async fn upsert_project(&self, project: ProjectRecord) -> Result<(), DomainError> {
        let id = id_to_write(&project.id)?;
        let mut tx = self.begin().await?;
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "enableAi", "aiContext",
                   "limitIncidentsToOneEpisode", "limitAlertsToOneEpisode",
                   "disableOnCallNotificationFallback", "requirePhoneMethodForOnCall", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, $10, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "enableAi" = EXCLUDED."enableAi", "aiContext" = EXCLUDED."aiContext",
                   "limitIncidentsToOneEpisode" = EXCLUDED."limitIncidentsToOneEpisode",
                   "limitAlertsToOneEpisode" = EXCLUDED."limitAlertsToOneEpisode",
                   "disableOnCallNotificationFallback" = EXCLUDED."disableOnCallNotificationFallback",
                   "requirePhoneMethodForOnCall" = EXCLUDED."requirePhoneMethodForOnCall",
                   "version" = "Project"."version" + 1, "updatedAt" = now()"#,
        )
        .bind(id)
        .bind(fit(&project.name, 100))
        .bind(Slug::get_slug(&project.name, Some(100)))
        .bind(project.enable_ai)
        .bind(&project.ai_context)
        .bind(project.limit_incidents_to_one_episode)
        .bind(project.limit_alerts_to_one_episode)
        .bind(!project.is_on_call_fallback_enabled)
        .bind(project.require_phone_method_for_on_call)
        .bind(SYSTEM_ACTOR)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        // A kind the project keeps no counter for is a counter at 0 with no prefix, as its
        // columns are kept for every project.
        let none = NumberSequenceConfig {
            counter: 0,
            starts_at: None,
            prefix: None,
        };
        for (kind, _) in NUMBER_KINDS {
            let config = project.sequences.get(&kind).unwrap_or(&none);
            let (counter, starts_at, prefix) = sequence_columns(kind);
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "Project" SET "{counter}" = $2, "{starts_at}" = $3, "{prefix}" = $4
                   WHERE "_id" = $1"#
            )))
            .bind(id)
            .bind(i32::try_from(config.counter).unwrap_or(i32::MAX))
            .bind(
                config
                    .starts_at
                    .map(|n| i32::try_from(n).unwrap_or(i32::MAX)),
            )
            .bind(&config.prefix)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        tx.commit().await.map_err(failed)
    }

    /// `ProjectService`'s counter: one statement takes the next number of a kind, so two
    /// records made at once never share one.
    async fn take_next_number(
        &self,
        project_id: &str,
        kind: NumberKind,
    ) -> Result<(i64, Option<String>), DomainError> {
        let not_found = || DomainError::NotFound("Project not found.".to_string());
        let id = uuid_of(project_id).ok_or_else(not_found)?;
        let (counter, starts_at, prefix) = sequence_columns(kind);
        let taken: Option<(i32, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "Project" SET "{counter}" = GREATEST("{counter}" + 1, COALESCE("{starts_at}", 0))
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               RETURNING "{counter}" AS "counter", "{prefix}" AS "prefix""#
        )))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let (number, prefix) = taken.ok_or_else(not_found)?;
        Ok((i64::from(number), prefix))
    }

    async fn list_states(
        &self,
        project_id: &str,
        record_kind: StateTimelineRecordKind,
    ) -> Result<Vec<StateDefinition>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let t = state_table(record_kind);
        let sql = format!(
            r#"SELECT jsonb_build_object('id', s."_id", 'projectId', s."projectId", 'name', s."name",
                   'order', s."order", 'isCreatedState', s."{created}",
                   'isAcknowledgedState', s."{acknowledged}", 'isResolvedState', s."isResolvedState")
               FROM "{table}" s WHERE s."projectId" = $1 AND s."deletedAt" IS NULL
               ORDER BY s."order", s."_id""#,
            created = t.created,
            acknowledged = t.acknowledged,
            table = t.table,
        );
        decode_all(self.all(&sql, id).await?)
    }

    async fn upsert_state(
        &self,
        record_kind: StateTimelineRecordKind,
        state: StateDefinition,
    ) -> Result<(), DomainError> {
        let id = id_to_write(&state.id)?;
        let project_id = id_to_write(&state.project_id)?;
        let t = state_table(record_kind);
        let (slug_column, slug_value) = if t.has_slug {
            (r#", "slug""#, ", $9")
        } else {
            ("", "")
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "name", "color", "order", "{created}",
                   "{acknowledged}", "isResolvedState", "version", "createdByActorType",
                   "createdAt", "updatedAt"{slug_column})
               VALUES ($1, $2, $3, $4, COALESCE($5, (SELECT COALESCE(MAX(o."order"), 0) + 1
                   FROM "{table}" o WHERE o."projectId" = $2)), $6, $7, $8, 1, '{SYSTEM_ACTOR}',
                   now(), now(){slug_value})
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "order" = EXCLUDED."order", "{created}" = EXCLUDED."{created}",
                   "{acknowledged}" = EXCLUDED."{acknowledged}",
                   "isResolvedState" = EXCLUDED."isResolvedState",
                   "version" = "{table}"."version" + 1, "updatedAt" = now()"#,
            table = t.table,
            created = t.created,
            acknowledged = t.acknowledged,
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&state.name, 100))
        .bind(DEFAULT_COLOR)
        .bind(
            state
                .order
                .map(|order| i16::try_from(order).unwrap_or(i16::MAX)),
        )
        .bind(state.is_created_state)
        .bind(state.is_acknowledged_state)
        .bind(state.is_resolved_state)
        .bind(Slug::get_slug(&state.name, Some(100)))
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn list_timeline_rows(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
    ) -> Result<Vec<StateTimelineRow>, DomainError> {
        let Some(id) = uuid_of(record_id) else {
            return Ok(Vec::new());
        };
        let tl = timeline_table(record_kind);
        let st = state_table(record_kind);
        let kind = serde_json::to_value(record_kind).map_err(super::undecodable)?;
        let sql = format!(
            r#"SELECT jsonb_build_object('id', t."_id", 'projectId', t."projectId",
                   'recordKind', $2::jsonb, 'recordId', t."{record}", 'stateId', t."{state}",
                   'stateName', COALESCE(s."name", ''),
                   'isCreatedState', COALESCE(s."{created}", false),
                   'isResolvedState', COALESCE(s."isResolvedState", false),
                   'startsAt', COALESCE(t."startsAt", t."createdAt"), 'endsAt', t."endsAt",
                   'deletedAt', t."deletedAt")
               FROM "{table}" t LEFT JOIN "{states}" s ON s."_id" = t."{state}"
               WHERE t."{record}" = $1 AND t."deletedAt" IS NULL
               ORDER BY COALESCE(t."startsAt", t."createdAt"), t."endsAt" NULLS LAST, t."_id""#,
            record = tl.record,
            state = tl.state,
            table = tl.table,
            states = st.table,
            created = st.created,
        );
        let rows = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(kind)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        decode_all(rows)
    }

    async fn save_timeline_row(&self, row: StateTimelineRow) -> Result<(), DomainError> {
        let tl = timeline_table(row.record_kind);
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "{record}", "{state}", "startsAt",
                   "endsAt", "deletedAt", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "{state}" = EXCLUDED."{state}",
                   "startsAt" = EXCLUDED."startsAt", "endsAt" = EXCLUDED."endsAt",
                   "deletedAt" = EXCLUDED."deletedAt", "version" = "{table}"."version" + 1,
                   "updatedAt" = now()"#,
            table = tl.table,
            record = tl.record,
            state = tl.state,
        )))
        .bind(id_to_write(&row.id)?)
        .bind(id_to_write(&row.project_id)?)
        .bind(id_to_write(&row.record_id)?)
        .bind(id_to_write(&row.state_id)?)
        .bind(row.starts_at)
        .bind(row.ends_at)
        .bind(row.deleted_at)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn delete_timeline_row(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
        row_id: &str,
    ) -> Result<bool, DomainError> {
        let (Some(record_id), Some(row_id)) = (uuid_of(record_id), uuid_of(row_id)) else {
            return Ok(false);
        };
        let tl = timeline_table(record_kind);
        let done = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"DELETE FROM "{table}" WHERE "_id" = $1 AND "{record}" = $2"#,
            table = tl.table,
            record = tl.record,
        )))
        .bind(row_id)
        .bind(record_id)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(done.rows_affected() > 0)
    }

    async fn set_record_current_state(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
        state_id: &str,
        resolved_at: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        let tl = timeline_table(record_kind);
        let is_episode = matches!(
            record_kind,
            StateTimelineRecordKind::IncidentEpisode | StateTimelineRecordKind::AlertEpisode
        );
        let resolved = if is_episode {
            r#", "resolvedAt" = $3"#
        } else {
            ""
        };
        let sql = format!(
            r#"UPDATE "{parent}" SET "{column}" = $2{resolved}, "updatedAt" = now(),
                   "version" = "version" + 1 WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            parent = tl.parent,
            column = tl.parent_state,
        );
        let query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id_to_write(record_id)?)
            .bind(id_to_write(state_id)?);
        let query = if is_episode {
            query.bind(resolved_at)
        } else {
            query
        };
        query.execute(&self.pool).await.map_err(failed)?;
        Ok(())
    }

    async fn get_incident(&self, incident_id: &str) -> Result<Option<IncidentRecord>, DomainError> {
        let Some(id) = uuid_of(incident_id) else {
            return Ok(None);
        };
        let row = self.one(&incident_select(r#"i."_id" = $1"#), id).await?;
        row.map(|row| decode::<IncidentRow>(row).map(Into::into))
            .transpose()
    }

    async fn list_incidents(&self, project_id: &str) -> Result<Vec<IncidentRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            "{} ORDER BY i.\"createdAt\" DESC, i.\"_id\"",
            incident_select(r#"i."projectId" = $1"#)
        );
        let rows: Vec<IncidentRow> = decode_all(self.all(&sql, id).await?)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Writes the incident's own columns, and its monitors, labels, services, status pages,
    /// postmortem attachments and owners. A new incident takes a slug from its title, as
    /// `IncidentService` makes one, and needs a severity, as Node's does.
    async fn upsert_incident(&self, incident: IncidentRecord) -> Result<(), DomainError> {
        let id = id_to_write(&incident.id)?;
        let project_id = id_to_write(&incident.project_id)?;
        let notified: Vec<String> = incident
            .status_pages_notified_on_creation
            .iter()
            .map(|page| page.to_lowercase())
            .collect();
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(
            r#"INSERT INTO "Incident" ("_id", "projectId", "title", "description", "slug",
                   "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
                   "incidentNumberWithPrefix", "declaredAt", "rootCause", "postmortemNote",
                   "isVisibleOnStatusPage", "isScopedToStatusPages", "statusPagesNotifiedOnCreation",
                   "isPrivate", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, COALESCE($7, (SELECT x."incidentSeverityId"
                   FROM "Incident" x WHERE x."_id" = $1)), $8, $9, COALESCE($10, $17), $11, $12,
                   $13, $14, $15, $16, 1, '{SYSTEM}', $17, $17)
               ON CONFLICT ("_id") DO UPDATE SET "title" = EXCLUDED."title",
                   "description" = EXCLUDED."description",
                   "currentIncidentStateId" = EXCLUDED."currentIncidentStateId",
                   "incidentSeverityId" = EXCLUDED."incidentSeverityId",
                   "incidentNumber" = EXCLUDED."incidentNumber",
                   "incidentNumberWithPrefix" = EXCLUDED."incidentNumberWithPrefix",
                   "declaredAt" = EXCLUDED."declaredAt", "rootCause" = EXCLUDED."rootCause",
                   "postmortemNote" = EXCLUDED."postmortemNote",
                   "isVisibleOnStatusPage" = EXCLUDED."isVisibleOnStatusPage",
                   "isScopedToStatusPages" = EXCLUDED."isScopedToStatusPages",
                   "statusPagesNotifiedOnCreation" = EXCLUDED."statusPagesNotifiedOnCreation",
                   "isPrivate" = EXCLUDED."isPrivate", "version" = "Incident"."version" + 1,
                   "updatedAt" = now()"#
                .replace("{SYSTEM}", SYSTEM_ACTOR),
        ))
        .bind(id)
        .bind(project_id)
        .bind(fit(&incident.title, 500))
        .bind(&incident.description)
        .bind(Slug::get_slug(&incident.title, Some(100)))
        .bind(id_to_write(&incident.current_incident_state_id)?)
        .bind(optional_id(incident.incident_severity_id.as_deref())?)
        .bind(i32::try_from(incident.incident_number).unwrap_or(i32::MAX))
        .bind(&incident.incident_number_with_prefix)
        .bind(incident.declared_at)
        .bind(&incident.root_cause)
        .bind(&incident.postmortem_note)
        .bind(incident.is_visible_on_status_page)
        .bind(!incident.status_page_ids.is_empty())
        .bind(json!(notified))
        .bind(incident.privacy.is_private)
        .bind(incident.created_at)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let attachments = ids_to_write(&incident.postmortem_attachment_ids)?;
        replace_links(
            &mut tx,
            "IncidentPostmortemAttachmentFile",
            "incidentId",
            "fileId",
            id,
            &attachments,
        )
        .await?;
        let monitors = ids_to_write(&incident.monitor_ids)?;
        replace_links(
            &mut tx,
            "IncidentMonitor",
            "incidentId",
            "monitorId",
            id,
            &monitors,
        )
        .await?;
        let labels = ids_to_write(&incident.label_ids)?;
        replace_links(
            &mut tx,
            "IncidentLabel",
            "incidentId",
            "labelId",
            id,
            &labels,
        )
        .await?;
        let services = ids_to_write(&incident.service_ids)?;
        replace_links(
            &mut tx,
            "IncidentService",
            "incidentId",
            "serviceId",
            id,
            &services,
        )
        .await?;
        let pages = ids_to_write(&incident.status_page_ids)?;
        replace_links(
            &mut tx,
            "IncidentStatusPage",
            "incidentId",
            "statusPageId",
            id,
            &pages,
        )
        .await?;
        let users = ids_to_write(&incident.privacy.owner_user_ids)?;
        replace_owners(
            &mut tx,
            "IncidentOwnerUser",
            "incidentId",
            "userId",
            project_id,
            id,
            &users,
        )
        .await?;
        let teams = ids_to_write(&incident.privacy.owner_team_ids)?;
        replace_owners(
            &mut tx,
            "IncidentOwnerTeam",
            "incidentId",
            "teamId",
            project_id,
            id,
            &teams,
        )
        .await?;
        tx.commit().await.map_err(failed)
    }

    async fn get_alert(&self, alert_id: &str) -> Result<Option<AlertRecord>, DomainError> {
        let Some(id) = uuid_of(alert_id) else {
            return Ok(None);
        };
        let row = self.one(&alert_select(r#"a."_id" = $1"#), id).await?;
        row.map(|row| decode::<AlertRow>(row).map(Into::into))
            .transpose()
    }

    async fn list_alerts(&self, project_id: &str) -> Result<Vec<AlertRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            "{} ORDER BY a.\"createdAt\" DESC, a.\"_id\"",
            alert_select(r#"a."projectId" = $1"#)
        );
        let rows: Vec<AlertRow> = decode_all(self.all(&sql, id).await?)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Writes the alert's own columns, labels, services and owners. The resource it is about
    /// is read from the resources it names (`AlertHost` and the others), which this does not
    /// write: an alert names them as its monitor finds them.
    async fn upsert_alert(&self, alert: AlertRecord) -> Result<(), DomainError> {
        let id = id_to_write(&alert.id)?;
        let project_id = id_to_write(&alert.project_id)?;
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "Alert" ("_id", "projectId", "title", "description",
                   "currentAlertStateId", "alertSeverityId", "alertNumber",
                   "alertNumberWithPrefix", "monitorId", "seriesFingerprint", "isPrivate",
                   "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, COALESCE($6, (SELECT x."alertSeverityId"
                   FROM "Alert" x WHERE x."_id" = $1)), $7, $8, $9, $10, $11, 1, '{SYSTEM_ACTOR}',
                   $12, $12)
               ON CONFLICT ("_id") DO UPDATE SET "title" = EXCLUDED."title",
                   "description" = EXCLUDED."description",
                   "currentAlertStateId" = EXCLUDED."currentAlertStateId",
                   "alertSeverityId" = EXCLUDED."alertSeverityId",
                   "alertNumber" = EXCLUDED."alertNumber",
                   "alertNumberWithPrefix" = EXCLUDED."alertNumberWithPrefix",
                   "monitorId" = EXCLUDED."monitorId",
                   "seriesFingerprint" = EXCLUDED."seriesFingerprint",
                   "isPrivate" = EXCLUDED."isPrivate", "version" = "Alert"."version" + 1,
                   "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&alert.title, 500))
        .bind(&alert.description)
        .bind(id_to_write(&alert.current_alert_state_id)?)
        .bind(optional_id(alert.alert_severity_id.as_deref())?)
        .bind(i32::try_from(alert.alert_number).unwrap_or(i32::MAX))
        .bind(&alert.alert_number_with_prefix)
        .bind(optional_id(alert.monitor_id.as_deref())?)
        .bind(&alert.series_fingerprint)
        .bind(alert.privacy.is_private)
        .bind(alert.created_at)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let labels = ids_to_write(&alert.label_ids)?;
        replace_links(&mut tx, "AlertLabel", "alertId", "labelId", id, &labels).await?;
        let services = ids_to_write(&alert.service_ids)?;
        replace_links(
            &mut tx,
            "AlertService",
            "alertId",
            "serviceId",
            id,
            &services,
        )
        .await?;
        let users = ids_to_write(&alert.privacy.owner_user_ids)?;
        replace_owners(
            &mut tx,
            "AlertOwnerUser",
            "alertId",
            "userId",
            project_id,
            id,
            &users,
        )
        .await?;
        let teams = ids_to_write(&alert.privacy.owner_team_ids)?;
        replace_owners(
            &mut tx,
            "AlertOwnerTeam",
            "alertId",
            "teamId",
            project_id,
            id,
            &teams,
        )
        .await?;
        tx.commit().await.map_err(failed)
    }

    async fn get_episode(
        &self,
        kind: EpisodeKind,
        episode_id: &str,
    ) -> Result<Option<EpisodeRecord>, DomainError> {
        let Some(id) = uuid_of(episode_id) else {
            return Ok(None);
        };
        let row = self
            .one(&episode_select(kind, r#"e."_id" = $1"#), id)
            .await?;
        row.map(decode).transpose()
    }

    async fn list_episodes(
        &self,
        project_id: &str,
        kind: EpisodeKind,
    ) -> Result<Vec<EpisodeRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            "{} ORDER BY e.\"createdAt\" DESC, e.\"_id\"",
            episode_select(kind, r#"e."projectId" = $1"#)
        );
        decode_all(self.all(&sql, id).await?)
    }

    /// Writes the episode's own columns and owners. Node keeps an alert episode's flapping,
    /// how many times it was opened again and when it started flapping; an incident
    /// episode's postmortem and whether it shows on status pages. The times it was opened
    /// again are read from its state timeline, and its status pages from its incidents'.
    async fn upsert_episode(&self, episode: EpisodeRecord) -> Result<(), DomainError> {
        let t = episode_table(episode.kind);
        let id = id_to_write(&episode.id)?;
        let project_id = id_to_write(&episode.project_id)?;
        let (columns, values, updates) = match episode.kind {
            EpisodeKind::Incident => (
                r#", "postmortemNote", "isVisibleOnStatusPage""#,
                ", $16, $17",
                r#", "postmortemNote" = EXCLUDED."postmortemNote",
                   "isVisibleOnStatusPage" = EXCLUDED."isVisibleOnStatusPage""#,
            ),
            EpisodeKind::Alert => (
                r#", "isFlapping", "reopenCount", "flappingDetectedAt""#,
                ", $16, $17, CASE WHEN $16 THEN now() END",
                r#", "isFlapping" = EXCLUDED."isFlapping", "reopenCount" = EXCLUDED."reopenCount",
                   "flappingDetectedAt" = CASE WHEN EXCLUDED."isFlapping"
                       THEN COALESCE("AlertEpisode"."flappingDetectedAt", now()) END"#,
            ),
        };
        let mut tx = self.begin().await?;
        let sql = format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "title", "description",
                   "titleTemplate", "descriptionTemplate", "{state}", "{rule}",
                   "groupingKey", "episodeNumber", "episodeNumberWithPrefix", "createdAt",
                   "{last}", "resolvedAt", "isPrivate", "version", "createdByActorType",
                   "updatedAt"{columns})
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, 1, '{SYSTEM_ACTOR}',
                   now(){values})
               ON CONFLICT ("_id") DO UPDATE SET "title" = EXCLUDED."title",
                   "description" = EXCLUDED."description",
                   "titleTemplate" = EXCLUDED."titleTemplate",
                   "descriptionTemplate" = EXCLUDED."descriptionTemplate",
                   "{state}" = EXCLUDED."{state}", "{rule}" = EXCLUDED."{rule}",
                   "groupingKey" = EXCLUDED."groupingKey",
                   "episodeNumber" = EXCLUDED."episodeNumber",
                   "episodeNumberWithPrefix" = EXCLUDED."episodeNumberWithPrefix",
                   "{last}" = EXCLUDED."{last}", "resolvedAt" = EXCLUDED."resolvedAt",
                   "isPrivate" = EXCLUDED."isPrivate", "version" = "{table}"."version" + 1,
                   "updatedAt" = now(){updates}"#,
            table = t.table,
            state = t.state,
            rule = t.rule,
            last = t.last_added,
        );
        let query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(project_id)
            .bind(fit(&episode.title, 500))
            .bind(&episode.description)
            .bind(&episode.title_template)
            .bind(&episode.description_template)
            .bind(id_to_write(&episode.current_state_id)?)
            .bind(optional_id(episode.grouping_rule_id.as_deref())?)
            .bind(&episode.grouping_key)
            .bind(i32::try_from(episode.episode_number).unwrap_or(i32::MAX))
            .bind(&episode.episode_number_with_prefix)
            .bind(episode.created_at)
            .bind(episode.last_activity_at)
            .bind(episode.resolved_at)
            .bind(episode.privacy.is_private);
        let query = match episode.kind {
            EpisodeKind::Incident => query
                .bind(&episode.postmortem_note)
                .bind(episode.is_visible_on_status_page),
            EpisodeKind::Alert => query
                .bind(episode.is_flapping)
                .bind(i32::try_from(episode.reopen_timestamps.len()).unwrap_or(i32::MAX)),
        };
        query.execute(&mut *tx).await.map_err(failed)?;
        let users = ids_to_write(&episode.privacy.owner_user_ids)?;
        replace_owners(
            &mut tx,
            t.owner_users,
            t.member_episode,
            "userId",
            project_id,
            id,
            &users,
        )
        .await?;
        let teams = ids_to_write(&episode.privacy.owner_team_ids)?;
        replace_owners(
            &mut tx,
            t.owner_teams,
            t.member_episode,
            "teamId",
            project_id,
            id,
            &teams,
        )
        .await?;
        tx.commit().await.map_err(failed)
    }

    async fn list_memberships_for_record(
        &self,
        project_id: &str,
        kind: EpisodeKind,
        record_id: &str,
    ) -> Result<Vec<EpisodeMemberRecord>, DomainError> {
        let (Some(project_id), Some(record_id)) = (uuid_of(project_id), uuid_of(record_id)) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(member_select(
            kind,
            r#"m."projectId" = $1 AND m."{record}" = $2"#,
        )))
        .bind(project_id)
        .bind(record_id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        decode_all(rows)
    }

    async fn list_members_of_episode(
        &self,
        kind: EpisodeKind,
        episode_id: &str,
    ) -> Result<Vec<EpisodeMemberRecord>, DomainError> {
        let Some(id) = uuid_of(episode_id) else {
            return Ok(Vec::new());
        };
        decode_all(
            self.all(&member_select(kind, r#"m."{episode}" = $1"#), id)
                .await?,
        )
    }

    /// Adds the record to the episode, once, as `IncidentEpisodeMemberService` does: the
    /// record names its episode, and the episode counts its records and keeps when the last
    /// one was added. Node's feed items about the add and its raise of the episode's
    /// severity are not written here.
    async fn add_episode_member(&self, member: EpisodeMemberRecord) -> Result<(), DomainError> {
        let t = episode_table(member.kind);
        let episode_id = id_to_write(&member.episode_id)?;
        let record_id = id_to_write(&member.record_id)?;
        let mut tx = self.begin().await?;
        let added = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{members}" ("_id", "projectId", "{episode}", "{record}", "addedAt",
                   "isFirstMembership", "version", "createdByActorType", "createdAt", "updatedAt")
               SELECT $1, $2, $3, $4, $5, NOT EXISTS (SELECT 1 FROM "{members}" f
                   WHERE f."{record}" = $4 AND f."deletedAt" IS NULL), 1, '{SYSTEM_ACTOR}', $5, $5
               WHERE NOT EXISTS (SELECT 1 FROM "{members}" m WHERE m."{episode}" = $3
                   AND m."{record}" = $4 AND m."deletedAt" IS NULL)"#,
            members = t.members,
            episode = t.member_episode,
            record = t.member_record,
        )))
        .bind(id_to_write(&member.id)?)
        .bind(id_to_write(&member.project_id)?)
        .bind(episode_id)
        .bind(record_id)
        .bind(member.added_at)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        if added.rows_affected() > 0 {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{records}" SET "{record_episode}" = $1, "updatedAt" = now(),
                       "version" = "version" + 1 WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
                records = t.record_table,
                record_episode = t.record_episode,
            )))
            .bind(episode_id)
            .bind(record_id)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{table}" SET "{count}" = (SELECT COUNT(*) FROM "{members}" m
                       WHERE m."{episode}" = $1 AND m."deletedAt" IS NULL),
                       "{last}" = GREATEST(COALESCE("{last}", $2), $2), "updatedAt" = now(),
                       "version" = "version" + 1
                   WHERE "_id" = $1"#,
                table = t.table,
                count = t.count,
                members = t.members,
                episode = t.member_episode,
                last = t.last_added,
            )))
            .bind(episode_id)
            .bind(member.added_at)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        tx.commit().await.map_err(failed)
    }

    async fn get_file(&self, file_id: &str) -> Result<Option<FileRecord>, DomainError> {
        let Some(id) = uuid_of(file_id) else {
            return Ok(None);
        };
        let row: Option<(Uuid, Option<Uuid>, String, String, Vec<u8>)> = sqlx::query_as(
            r#"SELECT "_id", "projectId", "name", "fileType", "file" FROM "File"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        Ok(
            row.map(|(id, project_id, name, file_type, bytes)| FileRecord {
                id: id.to_string(),
                project_id: project_id.map(|p| p.to_string()).unwrap_or_default(),
                name,
                file_type,
                bytes,
            }),
        )
    }

    async fn upsert_file(&self, file: FileRecord) -> Result<(), DomainError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "File" ("_id", "projectId", "name", "fileType", "file", "slug",
                   "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "projectId" = EXCLUDED."projectId",
                   "name" = EXCLUDED."name", "fileType" = EXCLUDED."fileType",
                   "file" = EXCLUDED."file", "version" = "File"."version" + 1,
                   "updatedAt" = now()"#
        )))
        .bind(id_to_write(&file.id)?)
        .bind(optional_id(Some(&file.project_id))?)
        .bind(fit(&file.name, 100))
        .bind(fit(&file.file_type, 100))
        .bind(&file.bytes)
        .bind(Slug::get_slug(&file.name, Some(100)))
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn get_note(
        &self,
        kind: NoteKind,
        note_id: &str,
    ) -> Result<Option<NoteRecord>, DomainError> {
        let Some(id) = uuid_of(note_id) else {
            return Ok(None);
        };
        let t = note_table(kind);
        let (pending, published) = if t.is_public {
            (r#"n."pendingNote""#, r#"n."isPublished""#)
        } else {
            ("NULL::text", "true")
        };
        let sql = format!(
            r#"SELECT jsonb_build_object('id', n."_id", 'projectId', n."projectId",
                   'parentId', n."{parent}", 'note', n."note", 'pendingNote', {pending},
                   'attachmentIds', {files}, 'isPublished', {published},
                   'createdByUserId', n."createdByUserId")
               FROM "{table}" n WHERE n."_id" = $1 AND n."deletedAt" IS NULL"#,
            parent = t.parent,
            files = links(t.files, t.file_note, "fileId", "n"),
            table = t.table,
        );
        let Some(row) = self.one(&sql, id).await? else {
            return Ok(None);
        };
        let row: NoteRow = decode(row)?;
        Ok(Some(NoteRecord {
            id: row.id,
            project_id: row.project_id,
            kind,
            parent_id: row.parent_id,
            note: row.note,
            pending_edit_note: row.pending_note,
            attachment_ids: row.attachment_ids,
            is_published: row.is_published,
            created_by_user_id: row.created_by_user_id,
        }))
    }

    /// Writes the note and its files. A public note published here for the first time is
    /// posted now (`postedAt`), as Node posts a note its last approval publishes.
    async fn upsert_note(&self, note: NoteRecord) -> Result<(), DomainError> {
        let t = note_table(note.kind);
        let id = id_to_write(&note.id)?;
        let (columns, values, updates) = if t.is_public {
            (
                r#", "pendingNote", "isPublished", "postedAt""#,
                ", $7, $8, CASE WHEN $8 THEN now() END",
                format!(
                    r#", "pendingNote" = EXCLUDED."pendingNote", "isPublished" = EXCLUDED."isPublished",
                       "postedAt" = CASE WHEN EXCLUDED."isPublished" AND NOT "{table}"."isPublished"
                           THEN now() ELSE "{table}"."postedAt" END"#,
                    table = t.table
                ),
            )
        } else {
            (r#", "postedAt""#, ", now()", String::new())
        };
        let mut tx = self.begin().await?;
        let sql = format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "{parent}", "note", "createdByUserId",
                   "version", "createdByActorType", "createdAt", "updatedAt"{columns})
               VALUES ($1, $2, $3, $4, $5, 1, $6, now(), now(){values})
               ON CONFLICT ("_id") DO UPDATE SET "note" = EXCLUDED."note",
                   "version" = "{table}"."version" + 1, "updatedAt" = now(){updates}"#,
            table = t.table,
            parent = t.parent,
        );
        let query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(id_to_write(&note.project_id)?)
            .bind(id_to_write(&note.parent_id)?)
            .bind(&note.note)
            .bind(optional_id(note.created_by_user_id.as_deref())?)
            .bind(actor_of(note.created_by_user_id.as_deref()));
        let query = if t.is_public {
            query.bind(&note.pending_edit_note).bind(note.is_published)
        } else {
            query
        };
        query.execute(&mut *tx).await.map_err(failed)?;
        let files = ids_to_write(&note.attachment_ids)?;
        replace_links(&mut tx, t.files, t.file_note, "fileId", id, &files).await?;
        tx.commit().await.map_err(failed)
    }

    /// The project's approval steps for the note's kind (`PublicNoteApprovalStep`, with its
    /// users and teams), in their order: approval is on while there is a step.
    async fn get_approval_policy(
        &self,
        project_id: &str,
        note_kind: NoteKind,
    ) -> Result<Option<PublicNoteApprovalPolicy>, DomainError> {
        let (Some(id), Some(event_type)) = (uuid_of(project_id), note_table(note_kind).event_type)
        else {
            return Ok(None);
        };
        let steps: Vec<ApprovalStepRow> = decode_all(
            sqlx::query_scalar::<_, Value>(APPROVAL_STEPS)
                .bind(id)
                .bind(event_type)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?,
        )?;
        if steps.is_empty() {
            return Ok(None);
        }
        Ok(Some(PublicNoteApprovalPolicy {
            project_id: id.to_string(),
            is_enabled: true,
            steps: steps
                .into_iter()
                .map(|step| PublicNoteApprovalPolicyStep {
                    order: step.order,
                    name: step.name.unwrap_or_default(),
                    approver_user_ids: step.user_ids,
                    approver_team_ids: step.team_ids,
                })
                .collect(),
        }))
    }

    /// Replaces the project's approval steps for the note's kind. Node has no switch apart
    /// from the steps: a policy that is not enabled is kept as no steps.
    async fn upsert_approval_policy(
        &self,
        note_kind: NoteKind,
        policy: PublicNoteApprovalPolicy,
    ) -> Result<(), DomainError> {
        let event_type = note_table(note_kind)
            .event_type
            .ok_or_else(|| DomainError::BadData("Only public notes are approved.".to_string()))?;
        let project_id = id_to_write(&policy.project_id)?;
        let mut tx = self.begin().await?;
        sqlx::query(
            r#"DELETE FROM "PublicNoteApprovalStep" WHERE "projectId" = $1 AND "eventType" = $2"#,
        )
        .bind(project_id)
        .bind(event_type)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let steps = if policy.is_enabled {
            policy.steps
        } else {
            Vec::new()
        };
        for step in steps {
            let step_id = Uuid::new_v4();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "PublicNoteApprovalStep" ("_id", "projectId", "eventType", "name",
                       "order", "version", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, 1, '{SYSTEM_ACTOR}', now(), now())"#
            )))
            .bind(step_id)
            .bind(project_id)
            .bind(event_type)
            .bind(Some(step.name.as_str()).filter(|name| !name.is_empty()))
            .bind(i32::try_from(step.order).unwrap_or(i32::MAX))
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
            let users = ids_to_write(&step.approver_user_ids)?;
            replace_links(
                &mut tx,
                "PublicNoteApprovalStepUser",
                "publicNoteApprovalStepId",
                "userId",
                step_id,
                &users,
            )
            .await?;
            let teams = ids_to_write(&step.approver_team_ids)?;
            replace_links(
                &mut tx,
                "PublicNoteApprovalStepTeam",
                "publicNoteApprovalStepId",
                "teamId",
                step_id,
                &teams,
            )
            .await?;
        }
        tx.commit().await.map_err(failed)
    }

    /// A public note's approval, from its columns (`approvalStatus`, `approval`): the round it
    /// is in, its approvals and its rejection, each at the place of its step now.
    async fn get_approval_request(
        &self,
        note_kind: NoteKind,
        note_id: &str,
    ) -> Result<Option<PublicNoteApprovalRequestRecord>, DomainError> {
        let t = note_table(note_kind);
        let (Some(id), Some(event_type)) = (uuid_of(note_id), t.event_type) else {
            return Ok(None);
        };
        let sql = format!(
            r#"SELECT jsonb_build_object('id', n."_id", 'projectId', n."projectId",
                   'approvalStatus', n."approvalStatus", 'approval', n."approval")
               FROM "{table}" n WHERE n."_id" = $1 AND n."deletedAt" IS NULL
                   AND n."approvalStatus" IS NOT NULL"#,
            table = t.table
        );
        let Some(row) = self.one(&sql, id).await? else {
            return Ok(None);
        };
        let row: NoteApprovalRow = decode(row)?;
        let project_id = id_to_write(&row.project_id)?;
        let steps: Vec<ApprovalStepRow> = decode_all(
            sqlx::query_scalar::<_, Value>(APPROVAL_STEPS)
                .bind(project_id)
                .bind(event_type)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?,
        )?;
        let round: ApprovalRound = row
            .approval
            .clone()
            .map(decode)
            .transpose()?
            .unwrap_or_default();
        Ok(Some(request_of(row, note_kind, &steps, round)))
    }

    /// Writes a public note's approval as Node keeps it: its status, and the round it is in
    /// (`PublicNoteApprovalRound`) - who sent it, whether it is an edit, and the approvals and
    /// rejection since it was last sent. A round sent again starts with none.
    async fn upsert_approval_request(
        &self,
        req: PublicNoteApprovalRequestRecord,
    ) -> Result<(), DomainError> {
        let t = note_table(req.note_kind);
        let event_type = t
            .event_type
            .ok_or_else(|| DomainError::BadData("Only public notes are approved.".to_string()))?;
        let note_id = id_to_write(&req.note_id)?;
        let project_id = id_to_write(&req.project_id)?;
        let steps: Vec<ApprovalStepRow> = decode_all(
            sqlx::query_scalar::<_, Value>(APPROVAL_STEPS)
                .bind(project_id)
                .bind(event_type)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?,
        )?;
        let round = round_of(&req, &steps);
        let status = match req.status {
            PublicNoteApprovalStatus::PendingApproval => "WaitingForApproval",
            PublicNoteApprovalStatus::Approved => "Approved",
            PublicNoteApprovalStatus::Rejected => "Rejected",
        };
        let done = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}" SET "approvalStatus" = $2,
                   "approval" = jsonb_set($3::jsonb, '{{submittedAt}}', COALESCE(
                       CASE WHEN "approval"->>'submittedByUserId' IS NOT DISTINCT FROM $4
                           THEN "approval"->'submittedAt' END, to_jsonb(now()))),
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            table = t.table
        )))
        .bind(note_id)
        .bind(status)
        .bind(round)
        .bind(req.submitted_by_user_id.as_deref().map(str::to_lowercase))
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        if done.rows_affected() == 0 {
            return Err(DomainError::NotFound("Public note not found.".to_string()));
        }
        Ok(())
    }

    async fn append_feed_items(&self, items: Vec<FeedItemRecord>) -> Result<(), DomainError> {
        let mut tx = self.begin().await?;
        for item in items {
            let feed = feed_table(&item.record_kind).ok_or_else(|| {
                DomainError::BadData(format!("{} has no feed.", item.record_kind))
            })?;
            let event_type = if item.event_type == STATE_CHANGED {
                feed.state_changed.to_string()
            } else {
                item.event_type.clone()
            };
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{table}" ("_id", "projectId", "{record}", "feedInfoInMarkdown",
                       "{event}", "displayColor", "userId", "postedAt", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, $9, $8, $8)"#,
                table = feed.table,
                record = feed.record,
                event = feed.event_type,
            )))
            .bind(id_to_write(&item.id)?)
            .bind(id_to_write(&item.project_id)?)
            .bind(id_to_write(&item.record_id)?)
            .bind(&item.feed_info_in_markdown)
            .bind(fit(&event_type, 100))
            .bind(FEED_COLOR)
            .bind(optional_id(item.user_id.as_deref())?)
            .bind(item.created_at)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        tx.commit().await.map_err(failed)
    }

    async fn list_feed_items(
        &self,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Vec<FeedItemRecord>, DomainError> {
        let (Some(feed), Some(id)) = (feed_table(record_kind), uuid_of(record_id)) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            r#"SELECT jsonb_build_object('id', f."_id", 'projectId', f."projectId",
                   'recordId', f."{record}", 'feedInfoInMarkdown', f."feedInfoInMarkdown",
                   'userId', f."userId", 'eventType', f."{event}",
                   'createdAt', COALESCE(f."postedAt", f."createdAt"))
               FROM "{table}" f WHERE f."{record}" = $1 AND f."deletedAt" IS NULL
               ORDER BY f."createdAt", f.xmin::text::bigint, f."_id""#,
            record = feed.record,
            event = feed.event_type,
            table = feed.table,
        );
        let rows: Vec<FeedRow> = decode_all(self.all(&sql, id).await?)?;
        Ok(rows
            .into_iter()
            .map(|row| FeedItemRecord {
                id: row.id,
                project_id: row.project_id,
                record_kind: record_kind.to_string(),
                record_id: row.record_id,
                feed_info_in_markdown: row.feed_info_in_markdown,
                user_id: row.user_id,
                event_type: if row.event_type == feed.state_changed {
                    STATE_CHANGED.to_string()
                } else {
                    row.event_type
                },
                created_at: row.created_at,
            })
            .collect())
    }

    async fn list_action_items(
        &self,
        incident_id: &str,
    ) -> Result<Vec<PostmortemActionItemRecord>, DomainError> {
        let Some(id) = uuid_of(incident_id) else {
            return Ok(Vec::new());
        };
        let sql = format!("{ACTION_ITEMS} WHERE a.\"incidentId\" = $1 AND a.\"deletedAt\" IS NULL ORDER BY a.\"_id\"");
        let rows: Vec<ActionItemRow> = decode_all(self.all(&sql, id).await?)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn get_action_item(
        &self,
        action_item_id: &str,
    ) -> Result<Option<PostmortemActionItemRecord>, DomainError> {
        let Some(id) = uuid_of(action_item_id) else {
            return Ok(None);
        };
        let sql = format!("{ACTION_ITEMS} WHERE a.\"_id\" = $1 AND a.\"deletedAt\" IS NULL");
        let row = self.one(&sql, id).await?;
        row.map(|row| decode::<ActionItemRow>(row).map(Into::into))
            .transpose()
    }

    /// Writes the action item: done is `Done` and closed now, open is `Open`
    /// (`PostmortemActionItemStatus`).
    async fn upsert_action_item(
        &self,
        item: PostmortemActionItemRecord,
    ) -> Result<(), DomainError> {
        let status = if item.is_completed { "Done" } else { "Open" };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "IncidentPostmortemActionItem" ("_id", "projectId", "incidentId",
                   "title", "dueDate", "status", "closedAt", "version", "createdByActorType",
                   "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, CASE WHEN $6 = 'Done' THEN now() END, 1,
                   '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "title" = EXCLUDED."title",
                   "dueDate" = EXCLUDED."dueDate", "status" = EXCLUDED."status",
                   "closedAt" = CASE WHEN EXCLUDED."status" = 'Done'
                       THEN COALESCE("IncidentPostmortemActionItem"."closedAt", now()) END,
                   "version" = "IncidentPostmortemActionItem"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id_to_write(&item.id)?)
        .bind(id_to_write(&item.project_id)?)
        .bind(id_to_write(&item.incident_id)?)
        .bind(fit(&item.title, 500))
        .bind(due_date_of(item.due_date.as_deref())?)
        .bind(status)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn get_video_call(
        &self,
        call_id: &str,
    ) -> Result<Option<IncidentVideoCallRecord>, DomainError> {
        let Some(id) = uuid_of(call_id) else {
            return Ok(None);
        };
        let row = self
            .one(
                r#"SELECT jsonb_build_object('id', c."_id", 'projectId', c."projectId",
                       'incidentId', c."incidentId", 'provider', c."provider", 'title', c."title",
                       'transcript', c."transcript", 'transcriptSource', c."transcriptSource",
                       'callSummaryStatus', c."callSummaryStatus", 'callSummary', c."callSummary",
                       'rootCauseSuggestionStatus', c."rootCauseSuggestionStatus",
                       'rootCauseSuggestionReviewedAt', c."rootCauseSuggestionReviewedAt",
                       'rootCauseSuggestionReviewedByUserId', c."rootCauseSuggestionReviewedByUserId",
                       'callSummaryPosts', c."callSummaryPosts")
                   FROM "IncidentVideoCall" c WHERE c."_id" = $1 AND c."deletedAt" IS NULL"#,
                id,
            )
            .await?;
        row.map(|row| decode::<VideoCallRow>(row).map(Into::into))
            .transpose()
    }

    /// Writes the call as Node keeps it: its summary as a `CallSummary`, the channels it was
    /// posted in as `callSummaryPosts`. A call this crate starts has no meeting link yet
    /// (`joinUrl`): it is written empty.
    async fn upsert_video_call(&self, call: IncidentVideoCallRecord) -> Result<(), DomainError> {
        let now = Utc::now();
        let id = id_to_write(&call.id)?;
        let mut tx = self.begin().await?;
        let stored: Option<Value> = sqlx::query_scalar::<_, Option<Value>>(
            r#"SELECT "callSummaryPosts" FROM "IncidentVideoCall" WHERE "_id" = $1 FOR UPDATE"#,
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(failed)?
        .flatten();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "IncidentVideoCall" ("_id", "projectId", "incidentId", "provider",
                   "title", "joinUrl", "transcript", "transcriptSource", "transcriptAddedAt",
                   "callSummaryStatus", "callSummary", "callSummaryUpdatedAt",
                   "rootCauseSuggestionStatus", "rootCauseSuggestionReviewedAt",
                   "rootCauseSuggestionReviewedByUserId", "callSummaryPosts", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, '', $6, $7, CASE WHEN $6 IS NOT NULL THEN now() END,
                   $8, $9, CASE WHEN $9 IS NOT NULL THEN now() END, $10, $11, $12, $13, 1,
                   '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "provider" = EXCLUDED."provider",
                   "title" = EXCLUDED."title", "transcript" = EXCLUDED."transcript",
                   "transcriptSource" = EXCLUDED."transcriptSource",
                   "transcriptAddedAt" = CASE WHEN EXCLUDED."transcript" IS NULL THEN NULL
                       WHEN "IncidentVideoCall"."transcript" IS NOT DISTINCT FROM EXCLUDED."transcript"
                       THEN "IncidentVideoCall"."transcriptAddedAt" ELSE now() END,
                   "callSummaryStatus" = EXCLUDED."callSummaryStatus",
                   "callSummary" = EXCLUDED."callSummary",
                   "callSummaryUpdatedAt" = EXCLUDED."callSummaryUpdatedAt",
                   "rootCauseSuggestionStatus" = EXCLUDED."rootCauseSuggestionStatus",
                   "rootCauseSuggestionReviewedAt" = EXCLUDED."rootCauseSuggestionReviewedAt",
                   "rootCauseSuggestionReviewedByUserId" = EXCLUDED."rootCauseSuggestionReviewedByUserId",
                   "callSummaryPosts" = EXCLUDED."callSummaryPosts",
                   "version" = "IncidentVideoCall"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(id_to_write(&call.project_id)?)
        .bind(id_to_write(&call.incident_id)?)
        .bind(fit(&call.provider, 100))
        .bind(fit(&call.title, 100))
        .bind(&call.transcript)
        .bind(&call.transcript_source)
        .bind(call_summary_status_text(call.call_summary_status))
        .bind(call_summary_json(&call, now))
        .bind(call.root_cause_suggestion_status.map(root_cause_status_text))
        .bind(call.root_cause_suggestion_reviewed_at)
        .bind(optional_id(call.root_cause_suggestion_reviewed_by_user_id.as_deref())?)
        .bind(call_summary_posts_json(&call, stored.as_ref()))
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)
    }

    /// Lists affected resources across Node's 18 resource tables (`AffectedResourceSearch`),
    /// including each table's searchable text fields, `NetworkDevice.hostname` detail, labels,
    /// and user/team owners so `POST /api/affected-resources/search` enforces label and owned
    /// scopes accurately (#14084).
    async fn list_affected_resources(
        &self,
        project_id: &str,
    ) -> Result<Vec<AffectedResourceEntry>, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let branches: Vec<String> = AFFECTED_RESOURCE_TABLES
            .iter()
            .map(|spec| {
                let archived_filter = if spec.has_archived {
                    r#" AND r."isArchived" = false"#
                } else {
                    ""
                };
                let subtitle_expr = if spec.table == "NetworkDevice" {
                    r#"CASE WHEN btrim(COALESCE(r."hostname", '')) <> ''
                            AND lower(btrim(r."hostname")) <> lower(btrim(r."name"))
                        THEN btrim(r."hostname")
                        ELSE NULL END"#
                } else {
                    r#"NULLIF(btrim(COALESCE(r."description", '')), '')"#
                };
                let detail_expr = if spec.table == "NetworkDevice" {
                    r#"CASE WHEN btrim(COALESCE(r."hostname", '')) <> ''
                            AND lower(btrim(r."hostname")) <> lower(btrim(r."name"))
                        THEN btrim(r."hostname")
                        ELSE NULL END"#
                } else {
                    "NULL::text"
                };
                let search_text_expr = match spec.table {
                    "Host" => {
                        r#"NULLIF(btrim(concat_ws(' ', r."name", r."hostIdentifier", r."hostIpAddresses"::text, r."description")), '')"#
                    }
                    "NetworkDevice" => {
                        r#"NULLIF(btrim(concat_ws(' ', r."name", r."hostname", r."dnsName", r."description")), '')"#
                    }
                    _ => r#"NULLIF(btrim(concat_ws(' ', r."name", r."description")), '')"#,
                };
                let fk_col = format!("{}Id", spec.canonical_kind);
                format!(
                    r#"SELECT r."_id", r."projectId", '{kind}'::text AS kind, r."name",
                           {subtitle_expr} AS subtitle,
                           {detail_expr} AS detail,
                           {search_text_expr} AS search_text,
                           COALESCE((SELECT jsonb_agg(l."labelId")
                               FROM "{table}Label" l WHERE l."{fk_col}" = r."_id"), '[]'::jsonb) AS label_ids,
                           COALESCE((SELECT jsonb_agg(ou."userId")
                               FROM "{table}OwnerUser" ou
                               WHERE ou."{fk_col}" = r."_id" AND ou."deletedAt" IS NULL), '[]'::jsonb) AS owner_user_ids,
                           COALESCE((SELECT jsonb_agg(ot."teamId")
                               FROM "{table}OwnerTeam" ot
                               WHERE ot."{fk_col}" = r."_id" AND ot."deletedAt" IS NULL), '[]'::jsonb) AS owner_team_ids
                       FROM "{table}" r
                       WHERE r."projectId" = $1 AND r."deletedAt" IS NULL{archived_filter}"#,
                    kind = spec.canonical_kind,
                    table = spec.table,
                )
            })
            .collect();
        let sql = format!(
            r#"SELECT jsonb_build_object(
                   'id', q."_id",
                   'projectId', q."projectId",
                   'kind', q.kind,
                   'name', q."name",
                   'subtitle', q.subtitle,
                   'detail', q.detail,
                   'searchText', q.search_text,
                   'labelIds', q.label_ids,
                   'ownerUserIds', q.owner_user_ids,
                   'ownerTeamIds', q.owner_team_ids
               )
               FROM ({}) q
               ORDER BY q.kind, q."name", q."_id""#,
            branches.join(" UNION ALL ")
        );
        decode_all(self.all(&sql, project_id).await?)
    }

    /// Upserts an affected resource row into the matching Node resource table.
    async fn upsert_affected_resource(
        &self,
        entry: AffectedResourceEntry,
    ) -> Result<(), DomainError> {
        let id = id_to_write(&entry.id)?;
        let project_id = id_to_write(&entry.project_id)?;
        let spec = affected_resource_spec(&entry.kind).ok_or_else(|| {
            DomainError::BadData(format!("Unknown affected resource kind: {}", entry.kind))
        })?;
        let name = fit(&entry.name, 100);
        let slug = unique_slug(&entry.name, id);
        let description: Option<String> = entry
            .subtitle
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| fit(s, 500));

        match spec.insert_kind {
            ResourceInsertKind::Monitor => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "description",
                           "monitorType", "currentMonitorStatusId", "version", "createdByActorType",
                           "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, 'Manual',
                           (SELECT s."_id" FROM "MonitorStatus" s
                            WHERE s."projectId" = $2 AND s."deletedAt" IS NULL
                            ORDER BY s."priority", s."_id" LIMIT 1),
                           1, '{SYSTEM_ACTOR}', now(), now())
                       ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                           "description" = EXCLUDED."description",
                           "isArchived" = false, "deletedAt" = NULL,
                           "version" = "Monitor"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(&name)
                .bind(&slug)
                .bind(&description)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            ResourceInsertKind::NetworkDevice => {
                let hostname = entry
                    .subtitle
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map_or_else(|| fit(&entry.name, 100), |s| fit(s, 100));
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "slug",
                           "description", "hostname", "version", "createdByActorType",
                           "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 1, '{SYSTEM_ACTOR}', now(), now())
                       ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                           "description" = EXCLUDED."description",
                           "hostname" = EXCLUDED."hostname",
                           "isArchived" = false, "deletedAt" = NULL,
                           "version" = "NetworkDevice"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(&name)
                .bind(&slug)
                .bind(&description)
                .bind(&hostname)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            ResourceInsertKind::DatabaseServer => {
                let db_identifier = id.to_string();
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "DatabaseServer" ("_id", "projectId", "name", "slug",
                           "description", "databaseIdentifier", "dbSystem", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 'postgresql', 1, '{SYSTEM_ACTOR}', now(), now())
                       ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                           "description" = EXCLUDED."description",
                           "isArchived" = false, "deletedAt" = NULL,
                           "version" = "DatabaseServer"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(&name)
                .bind(&slug)
                .bind(&description)
                .bind(&db_identifier)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            ResourceInsertKind::WithIdentifier(ident_col) => {
                let ident_val = id.to_string();
                let archived_set = if spec.has_archived {
                    r#""isArchived" = false, "#
                } else {
                    ""
                };
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "{table}" ("_id", "projectId", "name", "slug", "description",
                           "{ident_col}", "version", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 1, '{SYSTEM_ACTOR}', now(), now())
                       ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                           "description" = EXCLUDED."description",
                           {archived_set}"deletedAt" = NULL,
                           "version" = "{table}"."version" + 1, "updatedAt" = now()"#,
                    table = spec.table,
                )))
                .bind(id)
                .bind(project_id)
                .bind(&name)
                .bind(&slug)
                .bind(&description)
                .bind(&ident_val)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            ResourceInsertKind::Standard => {
                let archived_set = if spec.has_archived {
                    r#""isArchived" = false, "#
                } else {
                    ""
                };
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "{table}" ("_id", "projectId", "name", "slug", "description",
                           "version", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, 1, '{SYSTEM_ACTOR}', now(), now())
                       ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                           "description" = EXCLUDED."description",
                           {archived_set}"deletedAt" = NULL,
                           "version" = "{table}"."version" + 1, "updatedAt" = now()"#,
                    table = spec.table,
                )))
                .bind(id)
                .bind(project_id)
                .bind(&name)
                .bind(&slug)
                .bind(&description)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
        }
        Ok(())
    }

    async fn get_monitor(&self, monitor_id: &str) -> Result<Option<MonitorSummary>, DomainError> {
        let Some(id) = uuid_of(monitor_id) else {
            return Ok(None);
        };
        let row = self.one(&monitor_select(r#"m."_id" = $1"#), id).await?;
        row.map(decode).transpose()
    }

    async fn list_monitors(&self, project_id: &str) -> Result<Vec<MonitorSummary>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            "{} ORDER BY m.\"name\", m.\"_id\"",
            monitor_select(r#"m."projectId" = $1"#)
        );
        decode_all(self.all(&sql, id).await?)
    }

    async fn list_project_severities(
        &self,
        project_id: &str,
    ) -> Result<(Vec<(String, String)>, Vec<(String, String)>), DomainError> {
        let Some(pid) = uuid_of(project_id) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let incident_rows: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT "_id", "name" FROM "IncidentSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "order" ASC, "name" ASC"#,
        )
        .bind(pid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let alert_rows: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT "_id", "name" FROM "AlertSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "order" ASC, "name" ASC"#,
        )
        .bind(pid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok((
            incident_rows
                .into_iter()
                .map(|(id, name)| (id.to_string(), name))
                .collect(),
            alert_rows
                .into_iter()
                .map(|(id, name)| (id.to_string(), name))
                .collect(),
        ))
    }

    /// Writes the monitor's name and type, the status pages it is shown on
    /// (`StatusPageResource`), its monitor groups (`MonitorGroupResource`), and the on-call
    /// policies and severity its incidents are declared with, in its criteria
    /// (`monitorSteps`). A new monitor starts in the project's first monitor status.
    async fn upsert_monitor(&self, monitor: MonitorSummary) -> Result<(), DomainError> {
        let id = id_to_write(&monitor.id)?;
        let project_id = id_to_write(&monitor.project_id)?;
        let steps = monitor_steps_json(&monitor)?;
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
                   "monitorSteps", "currentMonitorStatusId", "version", "createdByActorType",
                   "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, (SELECT s."_id" FROM "MonitorStatus" s
                   WHERE s."projectId" = $2 AND s."deletedAt" IS NULL ORDER BY s."priority" LIMIT 1),
                   1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "monitorType" = EXCLUDED."monitorType", "monitorSteps" = EXCLUDED."monitorSteps",
                   "version" = "Monitor"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&monitor.name, 100))
        .bind(Slug::get_slug(&monitor.name, Some(100)))
        .bind(fit(&monitor.monitor_type, 100))
        .bind(steps)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let pages = ids_to_write(&monitor.status_page_ids)?;
        sqlx::query(
            r#"DELETE FROM "StatusPageResource" WHERE "monitorId" = $1 AND NOT ("statusPageId" = ANY($2))"#,
        )
        .bind(id)
        .bind(&pages)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "StatusPageResource" ("_id", "projectId", "statusPageId", "monitorId",
                   "displayName", "order", "version", "createdByActorType", "createdAt", "updatedAt")
               SELECT gen_random_uuid(), $2, x, $1, $3, (SELECT COALESCE(MAX(r."order"), 0) + 1
                   FROM "StatusPageResource" r WHERE r."statusPageId" = x), 1, '{SYSTEM_ACTOR}',
                   now(), now()
               FROM unnest($4::uuid[]) x WHERE NOT EXISTS (SELECT 1 FROM "StatusPageResource" r
                   WHERE r."statusPageId" = x AND r."monitorId" = $1 AND r."deletedAt" IS NULL)"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&monitor.name, 100))
        .bind(&pages)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let groups = ids_to_write(&monitor.monitor_group_ids)?;
        replace_owners(
            &mut tx,
            "MonitorGroupResource",
            "monitorId",
            "monitorGroupId",
            project_id,
            id,
            &groups,
        )
        .await?;
        tx.commit().await.map_err(failed)
    }

    /// The project's status pages, each with how many subscribers it tells by email, by SMS
    /// and by webhook, Slack or Microsoft Teams: confirmed subscribers who have not
    /// unsubscribed.
    async fn list_status_pages(
        &self,
        project_id: &str,
    ) -> Result<Vec<StatusPageSummary>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let rows = self
            .all(
                r#"SELECT jsonb_build_object('id', p."_id", 'projectId', p."projectId",
                       'name', p."name", 'enableNotifications', p."sendSubscriberNotifications",
                       'emailSubscriberCount', (SELECT COUNT(*) FROM "StatusPageSubscriber" s
                           WHERE s."statusPageId" = p."_id" AND s."deletedAt" IS NULL
                           AND NOT s."isUnsubscribed" AND s."isSubscriptionConfirmed"
                           AND s."subscriberEmail" IS NOT NULL),
                       'smsSubscriberCount', (SELECT COUNT(*) FROM "StatusPageSubscriber" s
                           WHERE s."statusPageId" = p."_id" AND s."deletedAt" IS NULL
                           AND NOT s."isUnsubscribed" AND s."isSubscriptionConfirmed"
                           AND s."subscriberPhone" IS NOT NULL),
                       'webhookSubscriberCount', (SELECT COUNT(*) FROM "StatusPageSubscriber" s
                           WHERE s."statusPageId" = p."_id" AND s."deletedAt" IS NULL
                           AND NOT s."isUnsubscribed" AND (s."subscriberWebhook" IS NOT NULL
                               OR s."slackIncomingWebhookUrl" IS NOT NULL
                               OR s."microsoftTeamsIncomingWebhookUrl" IS NOT NULL)))
                   FROM "StatusPage" p WHERE p."projectId" = $1 AND p."deletedAt" IS NULL
                   ORDER BY p."name", p."_id""#,
                id,
            )
            .await?;
        decode_all(rows)
    }

    /// Writes the status page's name and whether it tells its subscribers. Its subscriber
    /// counts are read from its subscribers (`StatusPageSubscriber`), which this does not
    /// write.
    async fn upsert_status_page(&self, page: StatusPageSummary) -> Result<(), DomainError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug",
                   "sendSubscriberNotifications", "version", "createdByActorType", "createdAt",
                   "updatedAt")
               VALUES ($1, $2, $3, $4, $5, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "sendSubscriberNotifications" = EXCLUDED."sendSubscriberNotifications",
                   "version" = "StatusPage"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id_to_write(&page.id)?)
        .bind(id_to_write(&page.project_id)?)
        .bind(fit(&page.name, 100))
        .bind(Slug::get_slug(&page.name, Some(100)))
        .bind(page.enable_notifications)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// Lists notification audit entries across Node's 8 notification log tables
    /// (`WhoWasToldService`), excluding status page subscriber logs (`statusPageId IS NULL`).
    async fn list_who_was_told(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Vec<WhoWasToldEntry>, DomainError> {
        let (Some(project_id), Some(record_id)) = (uuid_of(project_id), uuid_of(record_id)) else {
            return Ok(Vec::new());
        };
        let (record_col, canonical_kind) = if record_kind.eq_ignore_ascii_case("incident") {
            ("incidentId", "incident")
        } else if record_kind.eq_ignore_ascii_case("alert") {
            ("alertId", "alert")
        } else {
            return Ok(Vec::new());
        };
        let sql = format!(
            r#"SELECT jsonb_build_object(
                   'id', q."_id",
                   'projectId', q."projectId",
                   'channel', q.channel,
                   'userId', q.user_id,
                   'userName', q.user_name,
                   'userEmail', q.user_email,
                   'destination', q.destination,
                   'isWebhook', q.is_webhook,
                   'status', q.status,
                   'statusMessage', q.status_message,
                   'errorCode', q.error_code,
                   'workspaceType', q.workspace_type,
                   'channelId', q.channel_id,
                   'channelName', q.channel_name,
                   'isOnCallPage', q.is_on_call_page,
                   'sentAt', q."createdAt"
               )
               FROM (
                   SELECT l."_id", l."projectId", 'Email'::text AS channel,
                          l."userId" AS user_id,
                          u."name" AS user_name, u."email" AS user_email,
                          l."toEmail"::text AS destination, false AS is_webhook,
                          l."status"::text AS status,
                          l."statusMessage"::text AS status_message,
                          NULL::text AS error_code,
                          NULL::text AS workspace_type,
                          NULL::text AS channel_id,
                          NULL::text AS channel_name,
                          (l."onCallDutyPolicyId" IS NOT NULL) AS is_on_call_page,
                          l."createdAt"
                   FROM "EmailLog" l
                   LEFT JOIN "User" u ON u."_id" = l."userId" AND u."deletedAt" IS NULL
                   WHERE l."projectId" = $1 AND l."{record_col}" = $2
                     AND l."statusPageId" IS NULL AND l."deletedAt" IS NULL

                   UNION ALL

                   SELECT l."_id", l."projectId", 'SMS'::text AS channel,
                          l."userId" AS user_id,
                          u."name" AS user_name, u."email" AS user_email,
                          l."toNumber"::text AS destination, false AS is_webhook,
                          l."status"::text AS status,
                          l."statusMessage"::text AS status_message,
                          l."errorCode"::text AS error_code,
                          NULL::text AS workspace_type,
                          NULL::text AS channel_id,
                          NULL::text AS channel_name,
                          (l."onCallDutyPolicyId" IS NOT NULL) AS is_on_call_page,
                          l."createdAt"
                   FROM "SmsLog" l
                   LEFT JOIN "User" u ON u."_id" = l."userId" AND u."deletedAt" IS NULL
                   WHERE l."projectId" = $1 AND l."{record_col}" = $2
                     AND l."statusPageId" IS NULL AND l."deletedAt" IS NULL

                   UNION ALL

                   SELECT l."_id", l."projectId", 'Call'::text AS channel,
                          l."userId" AS user_id,
                          u."name" AS user_name, u."email" AS user_email,
                          l."toNumber"::text AS destination, false AS is_webhook,
                          l."status"::text AS status,
                          l."statusMessage"::text AS status_message,
                          l."errorCode"::text AS error_code,
                          NULL::text AS workspace_type,
                          NULL::text AS channel_id,
                          NULL::text AS channel_name,
                          (l."onCallDutyPolicyId" IS NOT NULL) AS is_on_call_page,
                          l."createdAt"
                   FROM "CallLog" l
                   LEFT JOIN "User" u ON u."_id" = l."userId" AND u."deletedAt" IS NULL
                   WHERE l."projectId" = $1 AND l."{record_col}" = $2
                     AND l."statusPageId" IS NULL AND l."deletedAt" IS NULL

                   UNION ALL

                   SELECT l."_id", l."projectId", 'Push'::text AS channel,
                          l."userId" AS user_id,
                          u."name" AS user_name, u."email" AS user_email,
                          l."deviceName"::text AS destination, false AS is_webhook,
                          l."status"::text AS status,
                          l."statusMessage"::text AS status_message,
                          NULL::text AS error_code,
                          NULL::text AS workspace_type,
                          NULL::text AS channel_id,
                          NULL::text AS channel_name,
                          (l."onCallDutyPolicyId" IS NOT NULL) AS is_on_call_page,
                          l."createdAt"
                   FROM "PushNotificationLog" l
                   LEFT JOIN "User" u ON u."_id" = l."userId" AND u."deletedAt" IS NULL
                   WHERE l."projectId" = $1 AND l."{record_col}" = $2
                     AND l."statusPageId" IS NULL AND l."deletedAt" IS NULL

                   UNION ALL

                   SELECT l."_id", l."projectId", 'WhatsApp'::text AS channel,
                          l."userId" AS user_id,
                          u."name" AS user_name, u."email" AS user_email,
                          l."toNumber"::text AS destination, false AS is_webhook,
                          l."status"::text AS status,
                          l."statusMessage"::text AS status_message,
                          NULL::text AS error_code,
                          NULL::text AS workspace_type,
                          NULL::text AS channel_id,
                          NULL::text AS channel_name,
                          (l."onCallDutyPolicyId" IS NOT NULL) AS is_on_call_page,
                          l."createdAt"
                   FROM "WhatsAppLog" l
                   LEFT JOIN "User" u ON u."_id" = l."userId" AND u."deletedAt" IS NULL
                   WHERE l."projectId" = $1 AND l."{record_col}" = $2
                     AND l."statusPageId" IS NULL AND l."deletedAt" IS NULL

                   UNION ALL

                   SELECT l."_id", l."projectId", 'Telegram'::text AS channel,
                          l."userId" AS user_id,
                          u."name" AS user_name, u."email" AS user_email,
                          l."toChatId"::text AS destination, false AS is_webhook,
                          l."status"::text AS status,
                          l."statusMessage"::text AS status_message,
                          NULL::text AS error_code,
                          NULL::text AS workspace_type,
                          NULL::text AS channel_id,
                          NULL::text AS channel_name,
                          (l."onCallDutyPolicyId" IS NOT NULL) AS is_on_call_page,
                          l."createdAt"
                   FROM "TelegramLog" l
                   LEFT JOIN "User" u ON u."_id" = l."userId" AND u."deletedAt" IS NULL
                   WHERE l."projectId" = $1 AND l."{record_col}" = $2
                     AND l."statusPageId" IS NULL AND l."deletedAt" IS NULL

                   UNION ALL

                   SELECT l."_id", l."projectId", 'Webhook'::text AS channel,
                          l."userId" AS user_id,
                          u."name" AS user_name, u."email" AS user_email,
                          l."webhookUrl"::text AS destination, true AS is_webhook,
                          l."status"::text AS status,
                          l."statusMessage"::text AS status_message,
                          NULL::text AS error_code,
                          NULL::text AS workspace_type,
                          NULL::text AS channel_id,
                          NULL::text AS channel_name,
                          (l."onCallDutyPolicyId" IS NOT NULL) AS is_on_call_page,
                          l."createdAt"
                   FROM "WebhookLog" l
                   LEFT JOIN "User" u ON u."_id" = l."userId" AND u."deletedAt" IS NULL
                   WHERE l."projectId" = $1 AND l."{record_col}" = $2
                     AND l."statusPageId" IS NULL AND l."deletedAt" IS NULL

                   UNION ALL

                   SELECT l."_id", l."projectId", l."workspaceType"::text AS channel,
                          l."userId" AS user_id,
                          u."name" AS user_name, u."email" AS user_email,
                          COALESCE(NULLIF(btrim(l."channelName"), ''), NULLIF(btrim(l."channelId"), '')) AS destination,
                          false AS is_webhook,
                          l."status"::text AS status,
                          l."statusMessage"::text AS status_message,
                          NULL::text AS error_code,
                          l."workspaceType"::text AS workspace_type,
                          l."channelId"::text AS channel_id,
                          l."channelName"::text AS channel_name,
                          (l."onCallDutyPolicyId" IS NOT NULL) AS is_on_call_page,
                          l."createdAt"
                   FROM "WorkspaceNotificationLog" l
                   LEFT JOIN "User" u ON u."_id" = l."userId" AND u."deletedAt" IS NULL
                   WHERE l."projectId" = $1 AND l."{record_col}" = $2
                     AND l."statusPageId" IS NULL AND l."actionType" = 'SendMessage'
                     AND l."deletedAt" IS NULL
               ) q
               ORDER BY q."createdAt" DESC, q."_id" ASC"#
        );
        let raw_rows: Vec<Value> =
            sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(project_id)
                .bind(record_id)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
        let rows: Vec<WhoWasToldRow> = decode_all(raw_rows)?;
        let record_id_str = record_id.to_string();
        Ok(rows
            .into_iter()
            .map(|row| {
                let recipient_label = resolve_who_was_told_recipient(
                    row.user_name.as_deref(),
                    row.user_email.as_deref(),
                    row.destination.as_deref(),
                    row.is_webhook,
                );
                let user_display = row
                    .user_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        row.user_email
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .map(str::to_string);
                let address = if row.is_webhook {
                    Some(resolve_who_was_told_recipient(
                        None,
                        None,
                        row.destination.as_deref(),
                        true,
                    ))
                    .filter(|s| !s.is_empty())
                } else {
                    row.destination
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                };
                WhoWasToldEntry {
                    id: row.id,
                    project_id: row.project_id,
                    record_kind: canonical_kind.to_string(),
                    record_id: record_id_str.clone(),
                    channel: row.channel,
                    recipient_label,
                    status: row.status,
                    sent_at: row.sent_at,
                    restricted: false,
                    user_id: row.user_id,
                    user_name: user_display,
                    status_message: row.status_message,
                    error_code: row.error_code,
                    workspace_type: row.workspace_type,
                    channel_id: row.channel_id,
                    channel_name: row.channel_name,
                    address,
                    is_on_call_page: row.is_on_call_page,
                }
            })
            .collect())
    }

    /// Inserts or updates a notification audit row in the matching Node notification log table.
    async fn add_who_was_told(&self, entry: WhoWasToldEntry) -> Result<(), DomainError> {
        let id = id_to_write(&entry.id)?;
        let project_id = id_to_write(&entry.project_id)?;
        let record_id = id_to_write(&entry.record_id)?;
        let (incident_id, alert_id) = if entry.record_kind.eq_ignore_ascii_case("incident") {
            (Some(record_id), None)
        } else if entry.record_kind.eq_ignore_ascii_case("alert") {
            (None, Some(record_id))
        } else {
            return Err(DomainError::BadData(format!(
                "Unsupported record kind for who-was-told: {}",
                entry.record_kind
            )));
        };
        let status = fit(&entry.status, 100);
        let channel_key = entry.channel.trim().to_ascii_lowercase();
        match channel_key.as_str() {
            "email" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "EmailLog" ("_id", "projectId", "incidentId", "alertId",
                           "toEmail", "subject", "status", "version", "createdByActorType",
                           "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, 'Notification', $6, 1, '{SYSTEM_ACTOR}', $7, $7)
                       ON CONFLICT ("_id") DO UPDATE SET "toEmail" = EXCLUDED."toEmail",
                           "status" = EXCLUDED."status", "deletedAt" = NULL,
                           "version" = "EmailLog"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(fit(&entry.recipient_label, 100))
                .bind(&status)
                .bind(entry.sent_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "sms" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "SmsLog" ("_id", "projectId", "incidentId", "alertId",
                           "toNumber", "status", "smsCostInUSDCents", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 0, 1, '{SYSTEM_ACTOR}', $7, $7)
                       ON CONFLICT ("_id") DO UPDATE SET "toNumber" = EXCLUDED."toNumber",
                           "status" = EXCLUDED."status", "deletedAt" = NULL,
                           "version" = "SmsLog"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(fit(&entry.recipient_label, 30))
                .bind(&status)
                .bind(entry.sent_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "call" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "CallLog" ("_id", "projectId", "incidentId", "alertId",
                           "toNumber", "callData", "status", "callCostInUSDCents", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, '{{}}'::jsonb, $6, 0, 1, '{SYSTEM_ACTOR}', $7, $7)
                       ON CONFLICT ("_id") DO UPDATE SET "toNumber" = EXCLUDED."toNumber",
                           "status" = EXCLUDED."status", "deletedAt" = NULL,
                           "version" = "CallLog"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(fit(&entry.recipient_label, 30))
                .bind(&status)
                .bind(entry.sent_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "push" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "PushNotificationLog" ("_id", "projectId", "incidentId",
                           "alertId", "title", "deviceName", "status", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, 'Notification', $5, $6, 1, '{SYSTEM_ACTOR}', $7, $7)
                       ON CONFLICT ("_id") DO UPDATE SET "deviceName" = EXCLUDED."deviceName",
                           "status" = EXCLUDED."status", "deletedAt" = NULL,
                           "version" = "PushNotificationLog"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(fit(&entry.recipient_label, 100))
                .bind(&status)
                .bind(entry.sent_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "whatsapp" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "WhatsAppLog" ("_id", "projectId", "incidentId", "alertId",
                           "toNumber", "status", "whatsAppCostInUSDCents", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 0, 1, '{SYSTEM_ACTOR}', $7, $7)
                       ON CONFLICT ("_id") DO UPDATE SET "toNumber" = EXCLUDED."toNumber",
                           "status" = EXCLUDED."status", "deletedAt" = NULL,
                           "version" = "WhatsAppLog"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(fit(&entry.recipient_label, 30))
                .bind(&status)
                .bind(entry.sent_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "telegram" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "TelegramLog" ("_id", "projectId", "incidentId", "alertId",
                           "toChatId", "status", "telegramCostInUSDCents", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 0, 1, '{SYSTEM_ACTOR}', $7, $7)
                       ON CONFLICT ("_id") DO UPDATE SET "toChatId" = EXCLUDED."toChatId",
                           "status" = EXCLUDED."status", "deletedAt" = NULL,
                           "version" = "TelegramLog"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(fit(&entry.recipient_label, 100))
                .bind(&status)
                .bind(entry.sent_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "webhook" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "WebhookLog" ("_id", "projectId", "incidentId", "alertId",
                           "webhookUrl", "status", "version", "createdByActorType",
                           "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 1, '{SYSTEM_ACTOR}', $7, $7)
                       ON CONFLICT ("_id") DO UPDATE SET "webhookUrl" = EXCLUDED."webhookUrl",
                           "status" = EXCLUDED."status", "deletedAt" = NULL,
                           "version" = "WebhookLog"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(fit(&entry.recipient_label, 500))
                .bind(&status)
                .bind(entry.sent_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            _ => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "WorkspaceNotificationLog" ("_id", "projectId", "incidentId",
                           "alertId", "workspaceType", "channelName", "actionType", "status",
                           "version", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 'SendMessage', $7, 1, '{SYSTEM_ACTOR}', $8, $8)
                       ON CONFLICT ("_id") DO UPDATE SET "workspaceType" = EXCLUDED."workspaceType",
                           "channelName" = EXCLUDED."channelName",
                           "status" = EXCLUDED."status", "deletedAt" = NULL,
                           "version" = "WorkspaceNotificationLog"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(fit(entry.channel.trim(), 100))
                .bind(fit(&entry.recipient_label, 500))
                .bind(&status)
                .bind(entry.sent_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
        }
        Ok(())
    }

    /// Lists AI activity logs across `"AIRun"`, `"AutoRemediationSuggestion"`, and
    /// `"RunnerJob"` (`IncidentAlertAiLogsReader`), enforcing incident-over-alert precedence
    /// and returning full metadata for Logs, Insights, and Outcomes (#14083).
    async fn list_ai_activity_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<AiActivityLogEntry>, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let rows = self
            .all(
                r#"SELECT jsonb_build_object(
                       'id', q."_id",
                       'projectId', q."projectId",
                       'subjectKind', q.subject_kind,
                       'subjectId', q.subject_id,
                       'kind', q.kind,
                       'outcome', q.outcome,
                       'model', q.model,
                       'summary', q.summary,
                       'createdAt', q."createdAt",
                       'status', q.status,
                       'completedAt', q.completed_at,
                       'reportSummary', q.report_summary,
                       'humanVerdict', q.human_verdict,
                       'autoGrade', q.auto_grade,
                       'suggestionType', q.suggestion_type,
                       'executionMode', q.execution_mode,
                       'verificationStatus', q.verification_status,
                       'approvedFrom', q.approved_from,
                       'firstApprovedByUserId', q.first_approved_by_user_id,
                       'runbookName', q.runbook_name,
                       'ruleName', q.rule_name,
                       'taskNumber', q.task_number,
                       'codeFixTaskType', q.code_fix_task_type,
                       'pullRequestNumber', q.pull_request_number,
                       'pullRequestTitle', q.pull_request_title,
                       'pullRequestUrl', q.pull_request_url,
                       'productionCheck', q.production_check,
                       'productionStatus', q.production_status,
                       'productionSummary', q.production_summary,
                       'productionStatusAt', q.production_status_at,
                       'commandOrigin', q.command_origin,
                       'exitCode', q.exit_code,
                       'errorMessage', q.error_message
                   )
                   FROM (
                       -- Investigations (AIRun.runType = 'Investigation')
                       SELECT r."_id", r."projectId",
                              CASE WHEN r."triggeredByIncidentId" IS NOT NULL THEN 'incident' ELSE 'alert' END AS subject_kind,
                              COALESCE(r."triggeredByIncidentId", r."triggeredByAlertId")::text AS subject_id,
                              'Investigation'::text AS kind,
                              COALESCE(NULLIF(btrim(r."humanVerdict"), ''), NULLIF(btrim(r."autoGrade"), ''), r."status", '') AS outcome,
                              COALESCE(r."modelName", '') AS model,
                              COALESCE(NULLIF(btrim(r."analysisTldr"), ''), NULLIF(btrim(r."title"), ''), '') AS summary,
                              r."createdAt",
                              r."status"::text AS status,
                              r."completedAt" AS completed_at,
                              NULL::text AS report_summary,
                              NULLIF(btrim(r."humanVerdict"), '') AS human_verdict,
                              NULLIF(btrim(r."autoGrade"), '') AS auto_grade,
                              NULL::text AS suggestion_type,
                              NULL::text AS execution_mode,
                              NULL::text AS verification_status,
                              NULL::text AS approved_from,
                              NULL::text AS first_approved_by_user_id,
                              NULL::text AS runbook_name,
                              NULL::text AS rule_name,
                              NULL::bigint AS task_number,
                              NULL::text AS code_fix_task_type,
                              NULL::bigint AS pull_request_number,
                              NULL::text AS pull_request_title,
                              NULL::text AS pull_request_url,
                              NULL::text AS production_check,
                              NULL::text AS production_status,
                              NULL::text AS production_summary,
                              NULL::timestamptz AS production_status_at,
                              NULL::text AS command_origin,
                              NULL::int AS exit_code,
                              NULLIF(btrim(r."errorMessage"), '') AS error_message
                       FROM "AIRun" r
                       WHERE r."projectId" = $1 AND r."deletedAt" IS NULL
                         AND r."runType" = 'Investigation'
                         AND (r."triggeredByIncidentId" IS NOT NULL OR r."triggeredByAlertId" IS NOT NULL)

                       UNION ALL

                       -- FixTasks (AIRun.runType = 'CodeFix' AND codeTaskId IS NULL)
                       SELECT r."_id", r."projectId",
                              CASE WHEN r."triggeredByIncidentId" IS NOT NULL THEN 'incident' ELSE 'alert' END AS subject_kind,
                              COALESCE(r."triggeredByIncidentId", r."triggeredByAlertId")::text AS subject_id,
                              'FixTask'::text AS kind,
                              COALESCE(NULLIF(btrim(pr."productionStatus"), ''), NULLIF(btrim(r."humanVerdict"), ''), r."status", '') AS outcome,
                              COALESCE(r."modelName", '') AS model,
                              COALESCE(NULLIF(btrim(r."analysisTldr"), ''), NULLIF(btrim(pr."productionSummary"), ''), NULLIF(btrim(r."title"), ''), NULLIF(btrim(pr."title"), ''), '') AS summary,
                              r."createdAt",
                              r."status"::text AS status,
                              r."completedAt" AS completed_at,
                              NULL::text AS report_summary,
                              NULLIF(btrim(r."humanVerdict"), '') AS human_verdict,
                              NULLIF(btrim(r."autoGrade"), '') AS auto_grade,
                              NULL::text AS suggestion_type,
                              NULL::text AS execution_mode,
                              NULL::text AS verification_status,
                              NULL::text AS approved_from,
                              NULL::text AS first_approved_by_user_id,
                              NULL::text AS runbook_name,
                              NULL::text AS rule_name,
                              r."taskNumber"::bigint AS task_number,
                              NULLIF(btrim(r."codeFixTaskType"), '') AS code_fix_task_type,
                              pr."pullRequestNumber"::bigint AS pull_request_number,
                              NULLIF(btrim(pr."title"), '') AS pull_request_title,
                              NULLIF(btrim(pr."pullRequestUrl"), '') AS pull_request_url,
                              NULLIF(btrim(pr."productionCheck"), '') AS production_check,
                              NULLIF(btrim(pr."productionStatus"), '') AS production_status,
                              NULLIF(btrim(pr."productionSummary"), '') AS production_summary,
                              pr."productionStatusAt" AS production_status_at,
                              NULL::text AS command_origin,
                              NULL::int AS exit_code,
                              NULLIF(btrim(r."errorMessage"), '') AS error_message
                       FROM "AIRun" r
                       LEFT JOIN LATERAL (
                           SELECT p."productionCheck", p."productionStatus", p."productionSummary",
                                  p."productionStatusAt", p."pullRequestNumber", p."pullRequestUrl",
                                  p."title"
                           FROM "AIAgentTaskPullRequest" p
                           WHERE p."projectId" = $1 AND p."deletedAt" IS NULL
                             AND (p."aiRunId" = r."_id" OR p."aiRunId" IN (
                                 SELECT reply."_id" FROM "AIRun" reply
                                 WHERE reply."codeTaskId" = r."_id" AND reply."deletedAt" IS NULL
                             ))
                           ORDER BY p."createdAt" DESC, p."_id" DESC
                           LIMIT 1
                       ) pr ON true
                       WHERE r."projectId" = $1 AND r."deletedAt" IS NULL
                         AND r."runType" = 'CodeFix' AND r."codeTaskId" IS NULL
                         AND (r."triggeredByIncidentId" IS NOT NULL OR r."triggeredByAlertId" IS NOT NULL)

                       UNION ALL

                       -- Fixes (AutoRemediationSuggestion)
                       SELECT s."_id", s."projectId",
                              CASE WHEN s."incidentId" IS NOT NULL THEN 'incident' ELSE 'alert' END AS subject_kind,
                              COALESCE(s."incidentId", s."alertId")::text AS subject_id,
                              'Fix'::text AS kind,
                              COALESCE(NULLIF(btrim(s."verificationStatus"), ''), s."status", '') AS outcome,
                              COALESCE(NULLIF(btrim(s."ruleNameSnapshot"), ''), NULLIF(btrim(s."runbookNameSnapshot"), ''), '') AS model,
                              COALESCE(NULLIF(btrim(s."rationaleMarkdown"), ''), NULLIF(btrim(s."runbookNameSnapshot"), ''), '') AS summary,
                              s."createdAt",
                              s."status"::text AS status,
                              s."verificationCompletedAt" AS completed_at,
                              NULL::text AS report_summary,
                              NULL::text AS human_verdict,
                              NULL::text AS auto_grade,
                              NULLIF(btrim(s."suggestionType"), '') AS suggestion_type,
                              NULLIF(btrim(s."executionMode"), '') AS execution_mode,
                              NULLIF(btrim(s."verificationStatus"), '') AS verification_status,
                              NULLIF(btrim(s."approvedFrom"), '') AS approved_from,
                              s."firstApprovedByUserId"::text AS first_approved_by_user_id,
                              NULLIF(btrim(s."runbookNameSnapshot"), '') AS runbook_name,
                              NULLIF(btrim(s."ruleNameSnapshot"), '') AS rule_name,
                              NULL::bigint AS task_number,
                              NULL::text AS code_fix_task_type,
                              NULL::bigint AS pull_request_number,
                              NULL::text AS pull_request_title,
                              NULL::text AS pull_request_url,
                              NULL::text AS production_check,
                              NULL::text AS production_status,
                              NULL::text AS production_summary,
                              NULL::timestamptz AS production_status_at,
                              NULL::text AS command_origin,
                              NULL::int AS exit_code,
                              NULL::text AS error_message
                       FROM "AutoRemediationSuggestion" s
                       WHERE s."projectId" = $1 AND s."deletedAt" IS NULL
                         AND (s."incidentId" IS NOT NULL OR s."alertId" IS NOT NULL)

                       UNION ALL

                       -- Commands (RunnerJob with origin IN ('AiInvestigation', 'AiRemediation'))
                       SELECT cmd."_id", cmd."projectId",
                              CASE WHEN cmd.inc_id IS NOT NULL THEN 'incident' ELSE 'alert' END AS subject_kind,
                              COALESCE(cmd.inc_id, cmd.alt_id) AS subject_id,
                              'Command'::text AS kind,
                              cmd.outcome,
                              cmd.model,
                              cmd.summary,
                              cmd."createdAt",
                              cmd.status,
                              cmd.completed_at,
                              NULL::text AS report_summary,
                              NULL::text AS human_verdict,
                              NULL::text AS auto_grade,
                              NULL::text AS suggestion_type,
                              NULL::text AS execution_mode,
                              NULL::text AS verification_status,
                              NULL::text AS approved_from,
                              NULL::text AS first_approved_by_user_id,
                              NULL::text AS runbook_name,
                              NULL::text AS rule_name,
                              NULL::bigint AS task_number,
                              NULL::text AS code_fix_task_type,
                              NULL::bigint AS pull_request_number,
                              NULL::text AS pull_request_title,
                              NULL::text AS pull_request_url,
                              NULL::text AS production_check,
                              NULL::text AS production_status,
                              NULL::text AS production_summary,
                              NULL::timestamptz AS production_status_at,
                              cmd.command_origin,
                              cmd.exit_code,
                              cmd.error_message
                       FROM (
                           SELECT j."_id", j."projectId",
                                  COALESCE(
                                      s."incidentId"::text,
                                      r."triggeredByIncidentId"::text,
                                      NULLIF(btrim(j."payload"->>'incidentId'), '')
                                  ) AS inc_id,
                                  COALESCE(
                                      s."alertId"::text,
                                      r."triggeredByAlertId"::text,
                                      NULLIF(btrim(j."payload"->>'alertId'), '')
                                  ) AS alt_id,
                                  COALESCE(j."status", '') AS outcome,
                                  COALESCE(
                                      NULLIF(btrim(r."modelName"), ''),
                                      NULLIF(btrim(j."payload"->>'model'), ''),
                                      ''
                                  ) AS model,
                                  COALESCE(
                                      NULLIF(btrim(j."payload"->>'displayCommand'), ''),
                                      NULLIF(btrim(j."payload"->>'command'), ''),
                                      NULLIF(btrim(j."script"), ''),
                                      ''
                                  ) AS summary,
                                  j."createdAt",
                                  j."status"::text AS status,
                                  j."completedAt" AS completed_at,
                                  NULLIF(btrim(j."origin"), '') AS command_origin,
                                  j."exitCode" AS exit_code,
                                  NULLIF(btrim(j."errorMessage"), '') AS error_message
                           FROM "RunnerJob" j
                           LEFT JOIN "AutoRemediationSuggestion" s
                             ON s."_id" = j."autoRemediationSuggestionId" AND s."deletedAt" IS NULL
                           LEFT JOIN "AIRun" r
                             ON r."_id" = j."aiRunId" AND r."deletedAt" IS NULL
                           WHERE j."projectId" = $1 AND j."deletedAt" IS NULL
                             AND j."origin" IN ('AiInvestigation', 'AiRemediation')
                       ) cmd
                       WHERE cmd.inc_id IS NOT NULL OR cmd.alt_id IS NOT NULL
                   ) q
                   ORDER BY q."createdAt" DESC, q."_id" ASC"#,
                project_id,
            )
            .await?;
        decode_all(rows)
    }

    async fn list_ai_activity_extras(
        &self,
        project_id: &str,
    ) -> Result<AiActivityStoreExtras, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(AiActivityStoreExtras::default());
        };
        let mut extras = AiActivityStoreExtras::default();

        // 1. Not-started investigation codes from Incident and Alert.
        let not_started_rows: Vec<(String, String, String)> = sqlx::query_as(
            r#"SELECT 'incident'::text, i."_id"::text, btrim(i."aiInvestigationDecision"->>'code')
               FROM "Incident" i
               WHERE i."projectId" = $1 AND i."deletedAt" IS NULL
                 AND i."aiInvestigationDecision" IS NOT NULL
                 AND NULLIF(btrim(i."aiInvestigationDecision"->>'code'), '') IS NOT NULL
               UNION ALL
               SELECT 'alert'::text, a."_id"::text, btrim(a."aiInvestigationDecision"->>'code')
               FROM "Alert" a
               WHERE a."projectId" = $1 AND a."deletedAt" IS NULL
                 AND a."aiInvestigationDecision" IS NOT NULL
                 AND NULLIF(btrim(a."aiInvestigationDecision"->>'code'), '') IS NOT NULL"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        for (kind, id, code) in not_started_rows {
            extras
                .not_started_codes
                .insert((kind, id.to_lowercase()), code);
        }

        // 2. Held on-call execution logs with aiHoldOutcome.
        let held_rows = self
            .all(
                r#"SELECT jsonb_build_object(
                       'id', e."_id"::text,
                       'subjectKind', CASE
                           WHEN e."triggeredByIncidentId" IS NOT NULL THEN 'incident'
                           WHEN e."triggeredByAlertId" IS NOT NULL THEN 'alert'
                           ELSE NULL
                       END,
                       'subjectId', COALESCE(e."triggeredByIncidentId", e."triggeredByAlertId")::text,
                       'outcome', btrim(e."aiHoldOutcome"),
                       'createdAt', e."createdAt"
                   )
                   FROM "OnCallDutyPolicyExecutionLog" e
                   WHERE e."projectId" = $1 AND e."deletedAt" IS NULL
                     AND NULLIF(btrim(e."aiHoldOutcome"), '') IS NOT NULL
                   ORDER BY e."createdAt" DESC, e."_id" DESC
                   LIMIT 5000"#,
                project_id,
            )
            .await?;
        extras.held_pages = decode_all::<AiHeldPageRow>(held_rows)?;

        // 3. Fix pull requests with productionStatus, each with the fix task it was opened by
        //    (`AiOutcomesReader.readFixTaskRuns`): a pull request a later turn of a Code task
        //    opened - the fix asked again, a reply - is its task's, so what it was a fix of and
        //    when it started are the first turn's. Only a fix task (`CodeFix`) is a fix of an
        //    incident or alert.
        let pr_rows = self
            .all(
                r#"SELECT jsonb_build_object(
                       'id', p."_id"::text,
                       'subjectKind', CASE
                           WHEN t.run_type <> 'CodeFix' THEN NULL
                           WHEN t.incident_id IS NOT NULL THEN 'incident'
                           WHEN t.alert_id IS NOT NULL THEN 'alert'
                           ELSE NULL
                       END,
                       'subjectId', CASE
                           WHEN t.run_type <> 'CodeFix' THEN NULL
                           ELSE COALESCE(t.incident_id, t.alert_id)::text
                       END,
                       'productionStatus', btrim(p."productionStatus"),
                       'productionCheck', NULLIF(btrim(p."productionCheck"), ''),
                       'pullRequestNumber', p."pullRequestNumber"::bigint,
                       'pullRequestTitle', NULLIF(btrim(p."title"), ''),
                       'pullRequestUrl', NULLIF(btrim(p."pullRequestUrl"), ''),
                       'createdAt', p."createdAt",
                       'fixStartedAt', t.created_at
                   )
                   FROM "AIAgentTaskPullRequest" p
                   LEFT JOIN "AIRun" r ON r."_id" = p."aiRunId" AND r."deletedAt" IS NULL
                   LEFT JOIN "AIRun" f ON f."_id" = r."codeTaskId" AND f."deletedAt" IS NULL
                   LEFT JOIN LATERAL (
                       SELECT
                           CASE WHEN f."_id" IS NOT NULL THEN f."runType" ELSE r."runType" END AS run_type,
                           CASE WHEN f."_id" IS NOT NULL THEN f."triggeredByIncidentId" ELSE r."triggeredByIncidentId" END AS incident_id,
                           CASE WHEN f."_id" IS NOT NULL THEN f."triggeredByAlertId" ELSE r."triggeredByAlertId" END AS alert_id,
                           CASE WHEN f."_id" IS NOT NULL THEN f."createdAt" ELSE r."createdAt" END AS created_at
                   ) t ON true
                   WHERE p."projectId" = $1 AND p."deletedAt" IS NULL
                     AND NULLIF(btrim(p."productionStatus"), '') IS NOT NULL
                   ORDER BY p."createdAt" DESC, p."_id" DESC
                   LIMIT 5000"#,
                project_id,
            )
            .await?;
        extras.pull_request_fixes = decode_all::<AiPullRequestFixRow>(pr_rows)?;

        // 4. Open preventive AIInsight rows.
        let insight_rows = self
            .all(
                r#"SELECT jsonb_build_object(
                       'id', i."_id"::text,
                       'title', COALESCE(i."title", ''),
                       'insightType', COALESCE(i."insightType", ''),
                       'severity', COALESCE(i."severity", ''),
                       'status', COALESCE(i."status", ''),
                       'lastSeenAt', i."lastSeenAt",
                       'occurrenceCount', i."occurrenceCount"::bigint
                   )
                   FROM "AIInsight" i
                   WHERE i."projectId" = $1 AND i."deletedAt" IS NULL
                     AND COALESCE(i."status", '') NOT IN ('Resolved', 'Dismissed', 'Ignored')
                   ORDER BY i."lastSeenAt" DESC NULLS LAST, i."createdAt" DESC
                   LIMIT 20"#,
                project_id,
            )
            .await?;
        extras.preventive_insights = decode_all::<AiPreventiveInsightRow>(insight_rows)?;

        Ok(extras)
    }

    /// Inserts or updates an AI activity log entry in `"AIRun"`, `"AutoRemediationSuggestion"`,
    /// or `"RunnerJob"`.
    async fn add_ai_activity_log(&self, entry: AiActivityLogEntry) -> Result<(), DomainError> {
        let id = id_to_write(&entry.id)?;
        let project_id = id_to_write(&entry.project_id)?;
        let subject_id = id_to_write(&entry.subject_id)?;
        let (incident_id, alert_id) = if entry.subject_kind.eq_ignore_ascii_case("incident") {
            (Some(subject_id), None)
        } else if entry.subject_kind.eq_ignore_ascii_case("alert") {
            (None, Some(subject_id))
        } else {
            return Err(DomainError::BadData(format!(
                "Unsupported AI activity subject kind: {}",
                entry.subject_kind
            )));
        };
        let outcome = fit(&entry.outcome, 100);
        let model = fit(&entry.model, 100);
        let summary_short = fit(&entry.summary, 500);
        match entry.kind.trim().to_ascii_lowercase().as_str() {
            "investigation" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "AIRun" ("_id", "projectId", "runType", "status", "humanVerdict",
                           "modelName", "analysisTldr", "triggeredByIncidentId", "triggeredByAlertId",
                           "version", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, 'Investigation', 'Completed', NULLIF($3, ''), NULLIF($4, ''),
                           NULLIF($5, ''), $6, $7, 1, '{SYSTEM_ACTOR}', $8, $8)
                       ON CONFLICT ("_id") DO UPDATE SET "humanVerdict" = EXCLUDED."humanVerdict",
                           "modelName" = EXCLUDED."modelName",
                           "analysisTldr" = EXCLUDED."analysisTldr",
                           "triggeredByIncidentId" = EXCLUDED."triggeredByIncidentId",
                           "triggeredByAlertId" = EXCLUDED."triggeredByAlertId",
                           "deletedAt" = NULL,
                           "version" = "AIRun"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(&outcome)
                .bind(&model)
                .bind(&summary_short)
                .bind(incident_id)
                .bind(alert_id)
                .bind(entry.created_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "fixtask" | "pullrequest" | "codefix" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "AIRun" ("_id", "projectId", "runType", "status", "humanVerdict",
                           "modelName", "analysisTldr", "title", "triggeredByIncidentId",
                           "triggeredByAlertId", "version", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, 'CodeFix', 'Completed', NULLIF($3, ''), NULLIF($4, ''),
                           NULLIF($5, ''), NULLIF($5, ''), $6, $7, 1, '{SYSTEM_ACTOR}', $8, $8)
                       ON CONFLICT ("_id") DO UPDATE SET "humanVerdict" = EXCLUDED."humanVerdict",
                           "modelName" = EXCLUDED."modelName",
                           "analysisTldr" = EXCLUDED."analysisTldr",
                           "title" = EXCLUDED."title",
                           "triggeredByIncidentId" = EXCLUDED."triggeredByIncidentId",
                           "triggeredByAlertId" = EXCLUDED."triggeredByAlertId",
                           "deletedAt" = NULL,
                           "version" = "AIRun"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(&outcome)
                .bind(&model)
                .bind(&summary_short)
                .bind(incident_id)
                .bind(alert_id)
                .bind(entry.created_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "fix" => {
                let status = if outcome.is_empty() {
                    "Suggested".to_string()
                } else {
                    outcome.clone()
                };
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "projectId", "incidentId",
                           "alertId", "status", "executionMode", "verificationStatus",
                           "rationaleMarkdown", "ruleNameSnapshot", "version", "createdByActorType",
                           "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, 'Suggest', NULLIF($6, ''), NULLIF($7, ''),
                           NULLIF($8, ''), 1, '{SYSTEM_ACTOR}', $9, $9)
                       ON CONFLICT ("_id") DO UPDATE SET "status" = EXCLUDED."status",
                           "verificationStatus" = EXCLUDED."verificationStatus",
                           "rationaleMarkdown" = EXCLUDED."rationaleMarkdown",
                           "ruleNameSnapshot" = EXCLUDED."ruleNameSnapshot",
                           "deletedAt" = NULL,
                           "version" = "AutoRemediationSuggestion"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(&status)
                .bind(&outcome)
                .bind(&entry.summary)
                .bind(&model)
                .bind(entry.created_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "command" => {
                let status = if outcome.is_empty() {
                    "Succeeded".to_string()
                } else {
                    outcome.clone()
                };
                let mut payload = serde_json::Map::new();
                if let Some(inc) = incident_id {
                    payload.insert("incidentId".to_string(), json!(inc.to_string()));
                }
                if let Some(alt) = alert_id {
                    payload.insert("alertId".to_string(), json!(alt.to_string()));
                }
                if !entry.summary.is_empty() {
                    payload.insert("displayCommand".to_string(), json!(entry.summary));
                }
                if !model.is_empty() {
                    payload.insert("model".to_string(), json!(model));
                }
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "RunnerJob" ("_id", "projectId", "stepId", "status", "script",
                           "timeoutInMs", "claimDeadlineAt", "stepType", "payload", "origin",
                           "version", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, 'ai-command', $3, $4, 60000, $5, 'Bash', $6,
                           'AiInvestigation', 1, '{SYSTEM_ACTOR}', $5, $5)
                       ON CONFLICT ("_id") DO UPDATE SET "status" = EXCLUDED."status",
                           "script" = EXCLUDED."script", "payload" = EXCLUDED."payload",
                           "deletedAt" = NULL,
                           "version" = "RunnerJob"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(&status)
                .bind(&entry.summary)
                .bind(entry.created_at)
                .bind(Value::Object(payload))
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            _ => {
                return Err(DomainError::BadData(format!(
                    "Unsupported AI activity log kind: {}",
                    entry.kind
                )));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum ResourceInsertKind {
    Monitor,
    NetworkDevice,
    DatabaseServer,
    WithIdentifier(&'static str),
    Standard,
}

struct AffectedResourceTableSpec {
    canonical_kind: &'static str,
    table: &'static str,
    has_archived: bool,
    insert_kind: ResourceInsertKind,
}

const AFFECTED_RESOURCE_TABLES: [AffectedResourceTableSpec; 18] = [
    AffectedResourceTableSpec {
        canonical_kind: "monitor",
        table: "Monitor",
        has_archived: true,
        insert_kind: ResourceInsertKind::Monitor,
    },
    AffectedResourceTableSpec {
        canonical_kind: "host",
        table: "Host",
        has_archived: true,
        insert_kind: ResourceInsertKind::WithIdentifier("hostIdentifier"),
    },
    AffectedResourceTableSpec {
        canonical_kind: "networkDevice",
        table: "NetworkDevice",
        has_archived: true,
        insert_kind: ResourceInsertKind::NetworkDevice,
    },
    AffectedResourceTableSpec {
        canonical_kind: "kubernetesCluster",
        table: "KubernetesCluster",
        has_archived: true,
        insert_kind: ResourceInsertKind::WithIdentifier("clusterIdentifier"),
    },
    AffectedResourceTableSpec {
        canonical_kind: "databaseServer",
        table: "DatabaseServer",
        has_archived: true,
        insert_kind: ResourceInsertKind::DatabaseServer,
    },
    AffectedResourceTableSpec {
        canonical_kind: "cloudResource",
        table: "CloudResource",
        has_archived: true,
        insert_kind: ResourceInsertKind::WithIdentifier("resourceIdentifier"),
    },
    AffectedResourceTableSpec {
        canonical_kind: "service",
        table: "Service",
        has_archived: true,
        insert_kind: ResourceInsertKind::Standard,
    },
    AffectedResourceTableSpec {
        canonical_kind: "dockerHost",
        table: "DockerHost",
        has_archived: true,
        insert_kind: ResourceInsertKind::WithIdentifier("hostIdentifier"),
    },
    AffectedResourceTableSpec {
        canonical_kind: "podmanHost",
        table: "PodmanHost",
        has_archived: true,
        insert_kind: ResourceInsertKind::WithIdentifier("hostIdentifier"),
    },
    AffectedResourceTableSpec {
        canonical_kind: "proxmoxCluster",
        table: "ProxmoxCluster",
        has_archived: true,
        insert_kind: ResourceInsertKind::Standard,
    },
    AffectedResourceTableSpec {
        canonical_kind: "openStackCloud",
        table: "OpenStackCloud",
        has_archived: true,
        insert_kind: ResourceInsertKind::Standard,
    },
    AffectedResourceTableSpec {
        canonical_kind: "vmwareVCenter",
        table: "VMwareVCenter",
        has_archived: true,
        insert_kind: ResourceInsertKind::Standard,
    },
    AffectedResourceTableSpec {
        canonical_kind: "xcpNgPool",
        table: "XcpNgPool",
        has_archived: true,
        insert_kind: ResourceInsertKind::WithIdentifier("poolIdentifier"),
    },
    AffectedResourceTableSpec {
        canonical_kind: "cephCluster",
        table: "CephCluster",
        has_archived: true,
        insert_kind: ResourceInsertKind::Standard,
    },
    AffectedResourceTableSpec {
        canonical_kind: "storageArray",
        table: "StorageArray",
        has_archived: true,
        insert_kind: ResourceInsertKind::Standard,
    },
    AffectedResourceTableSpec {
        canonical_kind: "dockerSwarmCluster",
        table: "DockerSwarmCluster",
        has_archived: true,
        insert_kind: ResourceInsertKind::Standard,
    },
    AffectedResourceTableSpec {
        canonical_kind: "iotFleet",
        table: "IoTFleet",
        has_archived: true,
        insert_kind: ResourceInsertKind::Standard,
    },
    AffectedResourceTableSpec {
        canonical_kind: "networkSite",
        table: "NetworkSite",
        has_archived: false,
        insert_kind: ResourceInsertKind::Standard,
    },
];

fn affected_resource_spec(kind: &str) -> Option<&'static AffectedResourceTableSpec> {
    let trimmed = kind.trim();
    AFFECTED_RESOURCE_TABLES.iter().find(|spec| {
        spec.canonical_kind.eq_ignore_ascii_case(trimmed)
            || spec.table.eq_ignore_ascii_case(trimmed)
    })
}

fn unique_slug(name: &str, id: Uuid) -> String {
    let base = Slug::get_slug(name, Some(100));
    if base.is_empty() {
        id.to_string()
    } else {
        base
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WhoWasToldRow {
    id: String,
    project_id: String,
    channel: String,
    user_id: Option<String>,
    user_name: Option<String>,
    user_email: Option<String>,
    destination: Option<String>,
    is_webhook: bool,
    status: String,
    status_message: Option<String>,
    error_code: Option<String>,
    workspace_type: Option<String>,
    channel_id: Option<String>,
    channel_name: Option<String>,
    is_on_call_page: bool,
    sent_at: DateTime<Utc>,
}

fn resolve_who_was_told_recipient(
    user_name: Option<&str>,
    user_email: Option<&str>,
    destination: Option<&str>,
    is_webhook: bool,
) -> String {
    if let Some(name) = user_name.map(str::trim).filter(|s| !s.is_empty()) {
        return name.to_string();
    }
    if let Some(email) = user_email.map(str::trim).filter(|s| !s.is_empty()) {
        return email.to_string();
    }
    let dest = destination.map(str::trim).unwrap_or("");
    if is_webhook && !dest.is_empty() {
        if let Ok(parsed) = Url::parse(dest) {
            if let Some(host) = parsed.host_str() {
                return host.to_string();
            }
        }
    }
    dest.to_string()
}

/// An episode's members of a kind, in the order they were added.
fn member_select(kind: EpisodeKind, filter: &str) -> String {
    let t = episode_table(kind);
    let kind_name = match kind {
        EpisodeKind::Incident => "Incident",
        EpisodeKind::Alert => "Alert",
    };
    let filter = filter
        .replace("{record}", t.member_record)
        .replace("{episode}", t.member_episode);
    format!(
        r#"SELECT jsonb_build_object('id', m."_id", 'projectId', m."projectId",
               'kind', '{kind_name}', 'episodeId', m."{episode}", 'recordId', m."{record}",
               'addedAt', COALESCE(m."addedAt", m."createdAt"))
           FROM "{members}" m WHERE {filter} AND m."deletedAt" IS NULL
           ORDER BY COALESCE(m."addedAt", m."createdAt"), m."_id""#,
        episode = t.member_episode,
        record = t.member_record,
        members = t.members,
    )
}

/// The project's approval steps of an event type (`PublicNoteApprovalStep`), in their order:
/// those with none last, the older first of two at one place (`Utils/ListOrder`).
const APPROVAL_STEPS: &str = r#"SELECT jsonb_build_object('id', s."_id", 'name', s."name",
        'order', s."order",
        'userIds', COALESCE((SELECT jsonb_agg(u."userId" ORDER BY u."userId")
            FROM "PublicNoteApprovalStepUser" u WHERE u."publicNoteApprovalStepId" = s."_id"), '[]'::jsonb),
        'teamIds', COALESCE((SELECT jsonb_agg(t."teamId" ORDER BY t."teamId")
            FROM "PublicNoteApprovalStepTeam" t WHERE t."publicNoteApprovalStepId" = s."_id"), '[]'::jsonb))
    FROM "PublicNoteApprovalStep" s
    WHERE s."projectId" = $1 AND s."eventType" = $2 AND s."deletedAt" IS NULL
    ORDER BY s."order" NULLS LAST, s."createdAt", s."_id""#;

const ACTION_ITEMS: &str = r#"SELECT jsonb_build_object('id', a."_id", 'projectId', a."projectId",
        'incidentId', a."incidentId", 'title', a."title", 'dueDate', a."dueDate",
        'status', a."status")
    FROM "IncidentPostmortemActionItem" a"#;

/// A note's approval as this crate reads it, from the round Node keeps: the approvals and
/// rejection of the round, each at its step's place; the step it waits on next, the one
/// after the last approved (the first when none is), or the rejected one.
fn request_of(
    row: NoteApprovalRow,
    note_kind: NoteKind,
    steps: &[ApprovalStepRow],
    round: ApprovalRound,
) -> PublicNoteApprovalRequestRecord {
    let order_of = |step_id: &str| {
        steps
            .iter()
            .find(|step| step.id.eq_ignore_ascii_case(step_id))
            .map_or(0, |step| step.order)
    };
    let mut step_records: Vec<PublicNoteApprovalStepRecord> = round
        .approvals
        .iter()
        .map(|given| PublicNoteApprovalStepRecord {
            order: order_of(&given.step_id),
            status: "Approved".to_string(),
            decided_by_user_id: Some(given.user_id.to_lowercase()),
            text: given.comment.clone(),
            decided_at: Some(given.at),
        })
        .collect();
    let status = match row.approval_status.as_str() {
        "Approved" => PublicNoteApprovalStatus::Approved,
        "Rejected" => PublicNoteApprovalStatus::Rejected,
        _ => PublicNoteApprovalStatus::PendingApproval,
    };
    let last_approved = step_records.iter().map(|record| record.order).max();
    let mut current_step_order = match last_approved {
        Some(last) => steps
            .iter()
            .map(|step| step.order)
            .find(|order| *order > last)
            .unwrap_or(last),
        None => steps.first().map_or(0, |step| step.order),
    };
    if let Some(rejection) = round.rejection {
        current_step_order = rejection
            .step_id
            .as_deref()
            .map_or(current_step_order, order_of);
        step_records.push(PublicNoteApprovalStepRecord {
            order: current_step_order,
            status: "Rejected".to_string(),
            decided_by_user_id: Some(rejection.user_id.to_lowercase()),
            text: Some(rejection.reason),
            decided_at: Some(rejection.at),
        });
    }
    PublicNoteApprovalRequestRecord {
        id: row.id.clone(),
        project_id: row.project_id,
        note_kind,
        note_id: row.id,
        status,
        current_step_order,
        step_records,
        submitted_by_user_id: round.submitted_by_user_id.map(|id| id.to_lowercase()),
    }
}

/// The round a note's approval is in, as Node keeps it (`PublicNoteApprovalRound`): the
/// decisions since it was last rejected and sent again - a rejected round keeps its
/// rejection - each named by its step.
fn round_of(req: &PublicNoteApprovalRequestRecord, steps: &[ApprovalStepRow]) -> Value {
    let records = &req.step_records;
    let last_rejection = records
        .iter()
        .rposition(|record| record.status == "Rejected");
    let round: &[PublicNoteApprovalStepRecord] = match (req.status, last_rejection) {
        (PublicNoteApprovalStatus::Rejected, Some(at)) => {
            let start = records[..at]
                .iter()
                .rposition(|record| record.status == "Rejected")
                .map_or(0, |earlier| earlier + 1);
            &records[start..=at]
        }
        (_, Some(at)) => &records[at + 1..],
        (_, None) => records,
    };
    let step_of = |order: u32| steps.iter().find(|step| step.order == order);
    let approvals: Vec<Value> = round
        .iter()
        .filter(|record| record.status == "Approved")
        .map(|record| {
            let step = step_of(record.order);
            json!({
                "stepId": step.map(|s| s.id.clone()).unwrap_or_default(),
                "stepName": step.and_then(|s| s.name.clone()),
                "userId": record.decided_by_user_id.clone().unwrap_or_default(),
                "at": record.decided_at.unwrap_or_else(Utc::now).to_rfc3339(),
                "comment": record.text,
            })
        })
        .collect();
    let rejection = round
        .iter()
        .filter(|record| record.status == "Rejected")
        .map(|record| {
            let step = step_of(record.order);
            json!({
                "stepId": step.map(|s| s.id.clone()),
                "stepName": step.and_then(|s| s.name.clone()),
                "userId": record.decided_by_user_id.clone().unwrap_or_default(),
                "at": record.decided_at.unwrap_or_else(Utc::now).to_rfc3339(),
                "reason": record.text.clone().unwrap_or_default(),
            })
        })
        .next_back();
    let mut value = json!({
        "submittedByUserId": req.submitted_by_user_id.as_deref().map(str::to_lowercase),
        "isEdit": false,
        "approvals": approvals,
    });
    if let (Some(rejection), Some(object)) = (rejection, value.as_object_mut()) {
        object.insert("rejection".to_string(), rejection);
    }
    value
}

/// A monitor as this crate reads it: the status pages it is shown on, its monitor groups,
/// and the on-call policies and first severity its criteria declare incidents with.
fn monitor_select(filter: &str) -> String {
    format!(
        r#"SELECT jsonb_build_object('id', m."_id", 'projectId', m."projectId", 'name', m."name",
               'monitorType', m."monitorType",
               'statusPageIds', COALESCE((SELECT jsonb_agg(DISTINCT r."statusPageId")
                   FROM "StatusPageResource" r WHERE r."monitorId" = m."_id"
                   AND r."deletedAt" IS NULL), '[]'::jsonb),
               'onCallPolicyIds', COALESCE((SELECT jsonb_agg(DISTINCT lower(v #>> '{{}}'))
                   FROM jsonb_path_query(COALESCE(m."monitorSteps", '{{}}'::jsonb),
                       'lax $.**.incidents[*].onCallPolicyIds[*].value') v), '[]'::jsonb),
               'defaultSeverityId', (SELECT lower(v #>> '{{}}') FROM jsonb_path_query(
                   COALESCE(m."monitorSteps", '{{}}'::jsonb),
                   'lax $.**.incidents[*].incidentSeverityId.value') v LIMIT 1),
               'monitorGroupIds', COALESCE((SELECT jsonb_agg(DISTINCT g."monitorGroupId")
                   FROM "MonitorGroupResource" g WHERE g."monitorId" = m."_id"
                   AND g."deletedAt" IS NULL), '[]'::jsonb),
               'monitorSteps', m."monitorSteps")
           FROM "Monitor" m WHERE {filter} AND m."deletedAt" IS NULL"#
    )
}

/// A monitor's criteria as Node keeps them (`MonitorSteps`), holding what this crate reads
/// of them: one step whose one criteria declares an incident with the monitor's severity and
/// on-call policies, with what Node's reader asks of a step, a criteria and an incident
/// (`MonitorCriteriaInstance.fromJSON`: its ids, how its filters combine, and its filters).
fn monitor_steps_json(monitor: &MonitorSummary) -> Result<Value, DomainError> {
    let object_id = |id: &str| -> Result<Value, DomainError> {
        Ok(json!({"_type": "ObjectID", "value": id_to_write(id)?.to_string()}))
    };
    let policies: Vec<Value> = monitor
        .on_call_policy_ids
        .iter()
        .map(|id| object_id(id))
        .collect::<Result<_, _>>()?;
    if let Some(ref raw_steps) = monitor.monitor_steps {
        return Ok(raw_steps.clone());
    }
    let mut incident = json!({
        "id": Uuid::new_v4().to_string(),
        "title": format!("{} is offline", monitor.name),
        "description": "",
        "onCallPolicyIds": policies,
    });
    if let (Some(severity), Some(object)) = (
        monitor.default_severity_id.as_deref(),
        incident.as_object_mut(),
    ) {
        object.insert("incidentSeverityId".to_string(), object_id(severity)?);
    }
    Ok(json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": Uuid::new_v4().to_string(),
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": Uuid::new_v4().to_string(),
                                    "name": "Offline",
                                    "filterCondition": "Any",
                                    "filters": [],
                                    "createIncidents": true,
                                    "incidents": [incident],
                                    "alerts": [],
                                }
                            }]
                        }
                    }
                }
            }]
        }
    }))
}
