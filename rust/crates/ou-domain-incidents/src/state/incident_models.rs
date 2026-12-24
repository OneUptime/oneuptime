//! Wave 3 data models (incidents, alerts, episodes, notes, postmortems, video calls, AI activity).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

// ============================================================================
// Wave 3 Data Models
// ============================================================================

/// Numbering sequence kinds managed atomically on a `Project`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NumberKind {
    /// `incidentCounter` / `incidentNumberPrefix` (`INC-`).
    Incident,
    /// `alertCounter` / `alertNumberPrefix` (`ALT-`).
    Alert,
    /// `scheduledMaintenanceCounter` / `scheduledMaintenanceNumberPrefix` (`SM-`).
    ScheduledMaintenance,
    /// `incidentEpisodeCounter` / `incidentEpisodeNumberPrefix` (`IE-`).
    IncidentEpisode,
    /// `alertEpisodeCounter` / `alertEpisodeNumberPrefix` (`AE-`).
    AlertEpisode,
    /// `securityCaseCounter` / `securityCaseNumberPrefix` (`CASE-`).
    SecurityCase,
}

/// Per-sequence counter state stored on a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NumberSequenceConfig {
    /// Last assigned counter value.
    pub counter: i64,
    /// Optional minimum starting number (`COALESCE(startsAt, 0)`).
    pub starts_at: Option<i64>,
    /// Optional prefix (e.g. `"INC-"`). `None` or empty falls back to `"#"`.
    pub prefix: Option<String>,
}

/// Project settings needed by Incidents, Alerts, Episodes, Postmortems, and On-Call.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRecord {
    /// Project UUID.
    pub id: String,
    /// Project display name.
    pub name: String,
    /// AI kill switch (`Project.enableAi`).
    pub enable_ai: bool,
    /// Optional project-level AI context prompt.
    pub ai_context: Option<String>,
    /// Optional single-episode membership enforcement for incidents.
    pub limit_incidents_to_one_episode: bool,
    /// Optional single-episode membership enforcement for alerts.
    pub limit_alerts_to_one_episode: bool,
    /// Atomic numbering counters per kind.
    pub sequences: HashMap<NumberKind, NumberSequenceConfig>,
    /// Whether on-call fallback to verified methods is enabled when no rule matches.
    pub is_on_call_fallback_enabled: bool,
    /// Whether project requires a phone method for on-call responders.
    pub require_phone_method_for_on_call: bool,
}

impl ProjectRecord {
    /// Creates a new project record with OneUptime defaults.
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        let mut sequences = HashMap::new();
        sequences.insert(
            NumberKind::Incident,
            NumberSequenceConfig {
                counter: 0,
                starts_at: None,
                prefix: Some("INC-".to_string()),
            },
        );
        sequences.insert(
            NumberKind::Alert,
            NumberSequenceConfig {
                counter: 0,
                starts_at: None,
                prefix: Some("ALT-".to_string()),
            },
        );
        sequences.insert(
            NumberKind::ScheduledMaintenance,
            NumberSequenceConfig {
                counter: 0,
                starts_at: None,
                prefix: Some("SM-".to_string()),
            },
        );
        sequences.insert(
            NumberKind::IncidentEpisode,
            NumberSequenceConfig {
                counter: 0,
                starts_at: None,
                prefix: Some("IE-".to_string()),
            },
        );
        sequences.insert(
            NumberKind::AlertEpisode,
            NumberSequenceConfig {
                counter: 0,
                starts_at: None,
                prefix: Some("AE-".to_string()),
            },
        );
        sequences.insert(
            NumberKind::SecurityCase,
            NumberSequenceConfig {
                counter: 0,
                starts_at: None,
                prefix: Some("CASE-".to_string()),
            },
        );
        Self {
            id: id.into().to_lowercase(),
            name: name.into(),
            enable_ai: true,
            ai_context: None,
            limit_incidents_to_one_episode: false,
            limit_alerts_to_one_episode: false,
            sequences,
            is_on_call_fallback_enabled: true,
            require_phone_method_for_on_call: false,
        }
    }
}

/// Ordered state definition (IncidentState, AlertState, ScheduledMaintenanceState).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateDefinition {
    /// State UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Human-readable name (e.g. `"Created"`, `"Acknowledged"`, `"Resolved"`).
    pub name: String,
    /// Strict ordering position (ascending). `None` for unplaced states.
    pub order: Option<i32>,
    /// True for the initial created state.
    pub is_created_state: bool,
    /// True for the acknowledged state.
    pub is_acknowledged_state: bool,
    /// True for the resolved / ended state.
    pub is_resolved_state: bool,
}

/// Whether a record in state `state_id` is resolved, by the one rule
/// (`ResolvedStateUtil.isResolved`, Common/Utils/ResolvedState.ts): among the
/// project's `states`, the state flagged resolved, or one placed at or after the
/// first state flagged resolved, flagged or not (`getStateListReachedBuiltIn`).
/// A state the list does not have is not resolved.
pub fn is_resolved_among(states: &[StateDefinition], state_id: &str) -> bool {
    let id = state_id.trim().to_lowercase();
    let Some(state) = states.iter().find(|s| s.id.to_lowercase() == id) else {
        return false;
    };
    let resolved_order = states
        .iter()
        .filter(|s| s.is_resolved_state)
        .filter_map(|s| s.order)
        .min();
    state.is_resolved_state
        || matches!((state.order, resolved_order), (Some(order), Some(first)) if order >= first)
}

/// Whether a record in state `state_id` is acknowledged - or further along: resolved counts
/// too - by the one rule (`AcknowledgedStateUtil.isAcknowledged`,
/// Common/Utils/AcknowledgedState.ts): among the project's `states`, a state flagged
/// acknowledged or resolved, or one placed at or after the first state flagged acknowledged
/// or the first flagged resolved (`getStateListReachedBuiltIn`). A state the list does not
/// have is not acknowledged.
pub fn is_acknowledged_among(states: &[StateDefinition], state_id: &str) -> bool {
    let id = state_id.trim().to_lowercase();
    let Some(state) = states.iter().find(|s| s.id.to_lowercase() == id) else {
        return false;
    };
    let first_flagged = |flagged: fn(&StateDefinition) -> bool| {
        states
            .iter()
            .filter(|s| flagged(s))
            .filter_map(|s| s.order)
            .min()
    };
    let reached = |first: Option<i32>| matches!((state.order, first), (Some(order), Some(first)) if order >= first);
    state.is_acknowledged_state
        || state.is_resolved_state
        || reached(first_flagged(|s| s.is_acknowledged_state))
        || reached(first_flagged(|s| s.is_resolved_state))
}

/// Record kind participating in `StateTimelineEngine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StateTimelineRecordKind {
    /// Incident state timeline.
    Incident,
    /// Alert state timeline.
    Alert,
    /// Incident episode state timeline.
    IncidentEpisode,
    /// Alert episode state timeline.
    AlertEpisode,
    /// Scheduled maintenance state timeline.
    ScheduledMaintenance,
}

/// One row of a state timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateTimelineRow {
    /// Timeline row UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Parent record kind.
    pub record_kind: StateTimelineRecordKind,
    /// Parent record UUID.
    pub record_id: String,
    /// State UUID.
    pub state_id: String,
    /// State name snapshot.
    pub state_name: String,
    /// Whether this row's state is the created state.
    pub is_created_state: bool,
    /// Whether this row's state is a resolved state.
    pub is_resolved_state: bool,
    /// When this state took effect.
    pub starts_at: DateTime<Utc>,
    /// When this state ended (chained to successor's `starts_at`, `None` for current row).
    pub ends_at: Option<DateTime<Utc>>,
    /// Soft-delete timestamp (never kept by retention cleanup).
    pub deleted_at: Option<DateTime<Utc>>,
}

/// Ownership metadata for privacy-filtered records (private incidents / alerts).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyScope {
    /// Whether this record is marked private.
    pub is_private: bool,
    /// Direct owner user UUIDs.
    pub owner_user_ids: Vec<String>,
    /// Owner team UUIDs.
    pub owner_team_ids: Vec<String>,
}

/// Stored incident entity.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncidentRecord {
    /// Incident UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Incident title.
    pub title: String,
    /// Description markdown.
    pub description: String,
    /// Current incident state UUID.
    pub current_incident_state_id: String,
    /// Incident severity UUID.
    pub incident_severity_id: Option<String>,
    /// Numeric counter value.
    pub incident_number: i64,
    /// Formatted number with prefix (e.g. `"INC-42"`).
    pub incident_number_with_prefix: String,
    /// Declaration timestamp (`declaredAt`).
    pub declared_at: Option<DateTime<Utc>>,
    /// Creation timestamp (`createdAt`).
    pub created_at: DateTime<Utc>,
    /// Root cause text.
    pub root_cause: Option<String>,
    /// Postmortem note markdown.
    pub postmortem_note: String,
    /// Attached postmortem file IDs.
    pub postmortem_attachment_ids: Vec<String>,
    /// Linked monitor UUIDs.
    pub monitor_ids: Vec<String>,
    /// Linked label UUIDs.
    pub label_ids: Vec<String>,
    /// Linked service UUIDs.
    pub service_ids: Vec<String>,
    /// Linked status page UUIDs.
    pub status_page_ids: Vec<String>,
    /// Status page IDs already notified on incident creation.
    pub status_pages_notified_on_creation: Vec<String>,
    /// Privacy metadata.
    pub privacy: PrivacyScope,
    /// Whether public notes are visible on status pages.
    pub is_visible_on_status_page: bool,
}

/// Stored alert entity.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertRecord {
    /// Alert UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Alert title.
    pub title: String,
    /// Alert description.
    pub description: String,
    /// Current alert state UUID.
    pub current_alert_state_id: String,
    /// Alert severity UUID.
    pub alert_severity_id: Option<String>,
    /// Numeric counter value.
    pub alert_number: i64,
    /// Formatted number with prefix (e.g. `"ALT-7"`).
    pub alert_number_with_prefix: String,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Linked monitor UUID.
    pub monitor_id: Option<String>,
    /// Linked label UUIDs.
    pub label_ids: Vec<String>,
    /// Linked service UUIDs.
    pub service_ids: Vec<String>,
    /// Affected resource identifier.
    pub affected_resource_id: Option<String>,
    /// Telemetry series fingerprint.
    pub series_fingerprint: Option<String>,
    /// Privacy metadata.
    pub privacy: PrivacyScope,
}

/// Episode kind (incident or alert).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EpisodeKind {
    /// Incident episode.
    Incident,
    /// Alert episode.
    Alert,
}

/// Stored episode entity (shared structure for IncidentEpisode & AlertEpisode).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpisodeRecord {
    /// Episode UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Kind (`Incident` or `Alert`).
    pub kind: EpisodeKind,
    /// Episode title.
    pub title: String,
    /// Optional rendered episode description.
    #[serde(default)]
    pub description: Option<String>,
    /// Pre-processed title template keeping `{{incidentCount}}`/`{{alertCount}}` for live updates.
    #[serde(default)]
    pub title_template: Option<String>,
    /// Pre-processed description template keeping `{{incidentCount}}`/`{{alertCount}}` for live updates.
    #[serde(default)]
    pub description_template: Option<String>,
    /// Current state UUID.
    pub current_state_id: String,
    /// Grouping rule UUID that opened this episode (if automatic).
    pub grouping_rule_id: Option<String>,
    /// Stored grouping key (`titleHmac:` for private records; `sha256:` if > 500 chars).
    pub grouping_key: Option<String>,
    /// Episode number.
    pub episode_number: i64,
    /// Formatted number with prefix.
    pub episode_number_with_prefix: String,
    /// Postmortem markdown (for IncidentEpisode).
    pub postmortem_note: String,
    /// Linked status page IDs.
    pub status_page_ids: Vec<String>,
    /// Whether visible on status page.
    pub is_visible_on_status_page: bool,
    /// When the episode was created.
    pub created_at: DateTime<Utc>,
    /// Last member added timestamp (for inactivity timeout).
    pub last_activity_at: DateTime<Utc>,
    /// When resolved (if currently resolved).
    pub resolved_at: Option<DateTime<Utc>>,
    /// Reopen timestamps (for flapping detection).
    pub reopen_timestamps: Vec<DateTime<Utc>>,
    /// Whether flapping has been flagged.
    pub is_flapping: bool,
    /// Who may see an incident episode that is private (`IncidentEpisode.isPrivate`, its
    /// owner users and teams: `IncidentEpisodePrivacyFilter`). An alert episode keeps none.
    #[serde(default)]
    pub privacy: PrivacyScope,
}

/// Episode membership row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpisodeMemberRecord {
    /// Member row UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Episode kind.
    pub kind: EpisodeKind,
    /// Episode UUID.
    pub episode_id: String,
    /// Member record UUID (incident or alert).
    pub record_id: String,
    /// Added timestamp.
    pub added_at: DateTime<Utc>,
}

/// Stored file blob for attachment endpoints (`FileOwnership` checks `project_id`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRecord {
    /// File UUID.
    pub id: String,
    /// Owning project UUID (strictly checked by `FileOwnership`).
    pub project_id: String,
    /// File name.
    pub name: String,
    /// MIME type.
    pub file_type: String,
    /// Raw file bytes.
    pub bytes: Vec<u8>,
}

/// Kind of note supporting attachments and/or public note approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NoteKind {
    /// Incident public note.
    IncidentPublicNote,
    /// Incident internal note.
    IncidentInternalNote,
    /// Incident episode public note.
    IncidentEpisodePublicNote,
    /// Alert internal note.
    AlertInternalNote,
    /// Scheduled maintenance public note.
    ScheduledMaintenancePublicNote,
}

/// Stored note record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteRecord {
    /// Note UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Note kind.
    pub kind: NoteKind,
    /// Parent record UUID (incident, incident episode, alert, scheduled maintenance).
    pub parent_id: String,
    /// Published / current markdown body.
    pub note: String,
    /// Pending edited markdown awaiting re-approval (`discard-edit` clears this).
    pub pending_edit_note: Option<String>,
    /// Attached file UUIDs.
    pub attachment_ids: Vec<String>,
    /// Whether the note is published to status pages.
    pub is_published: bool,
    /// Creator user UUID.
    pub created_by_user_id: Option<String>,
}

/// Public note approval status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PublicNoteApprovalStatus {
    /// Waiting on a step's approver.
    PendingApproval,
    /// All steps approved and note published.
    Approved,
    /// Rejected by an approver; may be resubmitted.
    Rejected,
}

/// One step in a project's public note approval policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicNoteApprovalPolicyStep {
    /// Step UUID, by which an approval names the step it was given for wherever the step is
    /// moved to; none in a store that tells steps apart by their order alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Step order (1-based).
    pub order: u32,
    /// Step display name.
    pub name: String,
    /// Named approver user UUIDs.
    pub approver_user_ids: Vec<String>,
    /// Named approver team UUIDs.
    pub approver_team_ids: Vec<String>,
}

/// Public note approval policy for a project and note kind.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicNoteApprovalPolicy {
    /// Project UUID.
    pub project_id: String,
    /// Whether approval is enabled.
    pub is_enabled: bool,
    /// Ordered approval steps.
    pub steps: Vec<PublicNoteApprovalPolicyStep>,
}

/// Individual step decision history entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicNoteApprovalStepRecord {
    /// Step UUID; none in a store that tells steps apart by their order alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_id: Option<String>,
    /// Step order (1-based) as the steps are now; 0 for a step that was taken out since.
    pub order: u32,
    /// Decision (`"Approved"`, `"Rejected"`, or `"Pending"`).
    pub status: String,
    /// Acting user UUID.
    pub decided_by_user_id: Option<String>,
    /// Comment or rejection reason.
    pub text: Option<String>,
    /// Decision timestamp.
    pub decided_at: Option<DateTime<Utc>>,
}

impl PublicNoteApprovalStepRecord {
    /// Whether the decision was made for `step`, wherever the step is among the steps now.
    pub(crate) fn is_for(&self, step: &PublicNoteApprovalPolicyStep) -> bool {
        match (&self.step_id, &step.id) {
            (Some(decided), Some(id)) => decided.eq_ignore_ascii_case(id),
            _ => self.order == step.order,
        }
    }
}

/// Stored approval request for a public note.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicNoteApprovalRequestRecord {
    /// Request UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Note kind.
    pub note_kind: NoteKind,
    /// Target note UUID.
    pub note_id: String,
    /// Current approval status.
    pub status: PublicNoteApprovalStatus,
    /// Current pending step order (1-based).
    pub current_step_order: u32,
    /// Per-step decision log.
    pub step_records: Vec<PublicNoteApprovalStepRecord>,
    /// Who sent the note for approval in this round (`round.submittedByUserId`): its author,
    /// or the person who sent it again. They may not decide it themselves. `None` when no
    /// person sent it (an API key).
    #[serde(default)]
    pub submitted_by_user_id: Option<String>,
}

/// Feed item written for an incident/alert/episode.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedItemRecord {
    /// Feed row UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Parent record kind (`"Incident"`, `"Alert"`, etc.).
    pub record_kind: String,
    /// Parent record UUID.
    pub record_id: String,
    /// Human-readable feed summary markdown.
    pub feed_info_in_markdown: String,
    /// Optional credited user UUID (kept even for former project members).
    pub user_id: Option<String>,
    /// Event category.
    pub event_type: String,
    /// Created timestamp.
    pub created_at: DateTime<Utc>,
}

/// Postmortem action item entity.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostmortemActionItemRecord {
    /// Action item UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Incident UUID.
    pub incident_id: String,
    /// Action item title.
    pub title: String,
    /// Optional due date string.
    pub due_date: Option<String>,
    /// Whether it is closed: done, or decided against.
    pub is_completed: bool,
}

/// Video call transcript summary status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallSummaryStatus {
    /// No summary yet.
    NotStarted,
    /// Summary running.
    Running,
    /// Summary ready.
    Ready,
    /// Summary failed.
    Failed,
}

/// Root cause suggestion review status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RootCauseSuggestionStatus {
    /// Suggested by AI, awaiting human review.
    Suggested,
    /// Accepted and written to `Incident.rootCause`.
    Accepted,
    /// Dismissed by responder.
    Dismissed,
}

/// Stored incident video call record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncidentVideoCallRecord {
    /// Call UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Incident UUID.
    pub incident_id: String,
    /// Provider name (e.g. `"Zoom"`, `"GoogleMeet"`).
    pub provider: String,
    /// Call title.
    pub title: String,
    /// Stored transcript text.
    pub transcript: Option<String>,
    /// Transcript source (`"Upload"` or `"Provider"`).
    pub transcript_source: Option<String>,
    /// AI summary status.
    pub call_summary_status: CallSummaryStatus,
    /// Structured `CallSummary` v1 JSON with transcript-line citations
    /// (`packages/Common/Types/VideoCall/CallSummary.ts`).
    #[serde(default)]
    pub call_summary: Option<serde_json::Value>,
    /// AI summary text.
    pub call_summary_text: Option<String>,
    /// Suggested root cause text from AI summary.
    pub suggested_root_cause: Option<String>,
    /// Review status of suggested root cause.
    pub root_cause_suggestion_status: Option<RootCauseSuggestionStatus>,
    /// Review timestamp.
    pub root_cause_suggestion_reviewed_at: Option<DateTime<Utc>>,
    /// Reviewer user UUID.
    pub root_cause_suggestion_reviewed_by_user_id: Option<String>,
    /// Workspace channel messages posted for this call's summary.
    pub posted_channel_names: Vec<String>,
    /// Channels where deletion failed (simulated/returned on remove).
    pub undeletable_channel_names: Vec<String>,
}

/// Affected resource catalog entry for `POST /affected-resources/search`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AffectedResourceEntry {
    /// Resource UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Kind (camelCase or PascalCase `AffectedResourceKind`, e.g. `"Monitor"`, `"Host"`,
    /// `"NetworkDevice"`, `"KubernetesCluster"`, `"DockerHost"`, etc.).
    pub kind: String,
    /// Display name.
    pub name: String,
    /// Optional subtitle/description.
    pub subtitle: Option<String>,
    /// Optional disambiguating detail shown on the picker match (e.g. `NetworkDevice.hostname`).
    #[serde(default)]
    pub detail: Option<String>,
    /// Optional concatenated extra searchable fields (`hostIdentifier`, `hostIpAddresses`,
    /// `hostname`, `dnsName`, `description`).
    #[serde(default)]
    pub search_text: Option<String>,
    /// Label UUIDs attached to this resource (for label-scoped read access).
    #[serde(default)]
    pub label_ids: Vec<String>,
    /// User owner UUIDs (for owned-scoped read access).
    #[serde(default)]
    pub owner_user_ids: Vec<String>,
    /// Team owner UUIDs (for owned-scoped read access).
    #[serde(default)]
    pub owner_team_ids: Vec<String>,
}

/// Monitor definition (subset needed by `WhoIsTold`, `SubscriberAudience`, and `FireDrill`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorSummary {
    /// Monitor UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Monitor name.
    pub name: String,
    /// Monitor type (e.g. `"Website"`, `"API"`, `"Ping"`).
    pub monitor_type: String,
    /// Linked status page IDs.
    pub status_page_ids: Vec<String>,
    /// On-call duty policy IDs triggered on failure.
    pub on_call_policy_ids: Vec<String>,
    /// Severity ID triggered on failure.
    pub default_severity_id: Option<String>,
    /// Monitor group IDs containing this monitor.
    pub monitor_group_ids: Vec<String>,
    /// Raw Node `MonitorSteps` JSONB (criteria, incidents, alerts, severities, and on-call policies,
    /// used by monitor-driven Fire Drill in `#13876`).
    #[serde(default)]
    pub monitor_steps: Option<Value>,
}

/// Status page subscriber summary (for `subscriber-audience` and `public-note-reach`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageSummary {
    /// Status page UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Status page name.
    pub name: String,
    /// Verified email subscribers count.
    pub email_subscriber_count: usize,
    /// Verified SMS subscribers count.
    pub sms_subscriber_count: usize,
    /// Webhook/Slack/Teams subscribers count.
    pub webhook_subscriber_count: usize,
    /// Whether status page sends incident/note notifications.
    pub enable_notifications: bool,
}

/// Notification delivery audit row for `GET /who-was-told/{incident,alert}/:id`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhoWasToldEntry {
    /// Entry UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Record kind (`"incident"` or `"alert"`).
    pub record_kind: String,
    /// Record UUID.
    pub record_id: String,
    /// Channel (`"Email"`, `"SMS"`, `"Call"`, `"Push"`, `"WhatsApp"`, `"Telegram"`, `"Webhook"`,
    /// `"Slack"`, `"MicrosoftTeams"`, `"Mattermost"`, `"Matrix"`).
    pub channel: String,
    /// Recipient display name or destination address/channel.
    pub recipient_label: String,
    /// Status (`"Sent"`, `"Success"`, `"Delivered"`, `"Error"`, `"Failed"`, etc.).
    pub status: String,
    /// Sent timestamp.
    pub sent_at: DateTime<Utc>,
    /// Whether caller needs restricted read permission to see this entry.
    pub restricted: bool,
    /// Target user UUID when the notification went to a project user.
    #[serde(default)]
    pub user_id: Option<String>,
    /// Target user display name when known.
    #[serde(default)]
    pub user_name: Option<String>,
    /// Provider or server status message (shown only when failed / not answered).
    #[serde(default)]
    pub status_message: Option<String>,
    /// Optional error code (e.g. Twilio SMS/Call error code).
    #[serde(default)]
    pub error_code: Option<String>,
    /// Workspace type when posted to a workspace (`"Slack"`, `"MicrosoftTeams"`, etc.).
    #[serde(default)]
    pub workspace_type: Option<String>,
    /// Workspace channel ID when posted to a workspace.
    #[serde(default)]
    pub channel_id: Option<String>,
    /// Workspace channel name when posted to a workspace.
    #[serde(default)]
    pub channel_name: Option<String>,
    /// Destination address / webhook host when not sent to a user.
    #[serde(default)]
    pub address: Option<String>,
    /// Whether the notification was sent as part of an on-call duty policy page.
    #[serde(default)]
    pub is_on_call_page: bool,
}

/// AI activity log entry for `IncidentAlertAiActivityAPI`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiActivityLogEntry {
    /// Log UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Subject kind (`"incident"` or `"alert"`).
    pub subject_kind: String,
    /// Subject record UUID.
    pub subject_id: String,
    /// Activity kind (`"Investigation"`, `"Fix"`, `"FixTask"`, `"Command"`).
    pub kind: String,
    /// Outcome (`"Confirmed"`, `"Rejected"`, `"Verified"`, `"Failed"`, etc.).
    pub outcome: String,
    /// Model identifier.
    pub model: String,
    /// Short summary text.
    pub summary: String,
    /// Created timestamp.
    pub created_at: DateTime<Utc>,
    /// Row-native status (`AIRunStatus`, `AutoRemediationSuggestionStatus`, `RunnerJobStatus`).
    #[serde(default)]
    pub status: Option<String>,
    /// When an investigation, fix task, or command completed.
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
    /// Report summary fallback when `analysisTldr` is empty.
    #[serde(default)]
    pub report_summary: Option<String>,
    /// Human verdict on an investigation (`Confirmed`, `Rejected`).
    #[serde(default)]
    pub human_verdict: Option<String>,
    /// Automatic grade on an investigation (`Match`, `Partial`, `Mismatch`).
    #[serde(default)]
    pub auto_grade: Option<String>,
    /// Auto-remediation suggestion type (`Runbook`, `CommandPlan`, etc.).
    #[serde(default)]
    pub suggestion_type: Option<String>,
    /// Auto-remediation execution mode (`Suggest`, `FullAuto`).
    #[serde(default)]
    pub execution_mode: Option<String>,
    /// Auto-remediation verification status (`Pending`, `Verified`, `Failed`, `Skipped`).
    #[serde(default)]
    pub verification_status: Option<String>,
    /// Where an approved fix was approved (`Dashboard`, `Slack`, `MicrosoftTeams`).
    #[serde(default)]
    pub approved_from: Option<String>,
    /// User who gave the first approval (two-person approval).
    #[serde(default)]
    pub first_approved_by_user_id: Option<String>,
    /// Runbook name snapshot for a remediation fix.
    #[serde(default)]
    pub runbook_name: Option<String>,
    /// Rule name snapshot for a remediation fix.
    #[serde(default)]
    pub rule_name: Option<String>,
    /// Code task number (`AIRun.taskNumber`).
    #[serde(default)]
    pub task_number: Option<i64>,
    /// Code fix recipe (`AIRun.codeFixTaskType`).
    #[serde(default)]
    pub code_fix_task_type: Option<String>,
    /// Linked pull request number (for `FixTask`).
    #[serde(default)]
    pub pull_request_number: Option<i64>,
    /// Linked pull request title (for `FixTask`).
    #[serde(default)]
    pub pull_request_title: Option<String>,
    /// Linked pull request URL (for `FixTask`).
    #[serde(default)]
    pub pull_request_url: Option<String>,
    /// Production check kind (`Exception`, `Performance`, `Recurrence`, `Telemetry`).
    #[serde(default)]
    pub production_check: Option<String>,
    /// Production verification status (`AwaitingDeploy`, `Watching`, `Verified`, `Regressed`, `Unverifiable`).
    #[serde(default)]
    pub production_status: Option<String>,
    /// Production verification summary sentence.
    #[serde(default)]
    pub production_summary: Option<String>,
    /// Production verification status timestamp.
    #[serde(default)]
    pub production_status_at: Option<DateTime<Utc>>,
    /// Runner job origin (`AiInvestigation`, `AiRemediation`).
    #[serde(default)]
    pub command_origin: Option<String>,
    /// Runner job exit code.
    #[serde(default)]
    pub exit_code: Option<i32>,
    /// Runner job error message.
    #[serde(default)]
    pub error_message: Option<String>,
}

/// A held on-call execution row counted by `AiOutcomes.pages`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiHeldPageRow {
    /// Execution log UUID.
    pub id: String,
    /// Subject kind (`"incident"` or `"alert"`), if linked.
    pub subject_kind: Option<String>,
    /// Subject UUID, if linked.
    pub subject_id: Option<String>,
    /// `OnCallDutyPolicyExecutionLog.aiHoldOutcome`.
    pub outcome: String,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
}

/// A merged fix pull request row counted by `AiOutcomes.pullRequestFixes`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiPullRequestFixRow {
    /// `AIAgentTaskPullRequest._id`.
    pub id: String,
    /// Subject kind (`"incident"` or `"alert"`), if linked via `AIRun`.
    pub subject_kind: Option<String>,
    /// Subject UUID, if linked via `AIRun`.
    pub subject_id: Option<String>,
    /// `productionStatus` (`AwaitingDeploy`, `Watching`, `Verified`, `Regressed`, `Unverifiable`).
    pub production_status: String,
    /// `productionCheck` (`Exception`, `Performance`, `Recurrence`, `Telemetry`, etc.).
    pub production_check: Option<String>,
    /// Pull request number.
    pub pull_request_number: Option<i64>,
    /// Pull request title.
    pub pull_request_title: Option<String>,
    /// Pull request URL.
    pub pull_request_url: Option<String>,
    /// Creation timestamp of the pull request.
    pub created_at: DateTime<Utc>,
    /// When the fix task (`AIRun`) started, if known.
    pub fix_started_at: Option<DateTime<Utc>>,
}

/// An open preventive `AIInsight` row shown on `IncidentAlertAiInsights`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiPreventiveInsightRow {
    /// `AIInsight._id`.
    pub id: String,
    /// Finding title.
    pub title: String,
    /// `AIInsightType`.
    pub insight_type: String,
    /// `AIInsightSeverity`.
    pub severity: String,
    /// `AIInsightStatus`.
    pub status: String,
    /// Last seen timestamp.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Occurrence count.
    pub occurrence_count: Option<i64>,
}

/// Supplementary AI activity rows for insights and outcomes (#14083).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiActivityStoreExtras {
    /// Recorded `aiInvestigationDecision.code` per `(subject_kind, subject_id_lower)`.
    pub not_started_codes: HashMap<(String, String), String>,
    /// On-call execution runs with non-null `aiHoldOutcome`: those the reader may read, which the
    /// routes ask with their permissions. A store on PostgreSQL gives none.
    pub held_pages: Vec<AiHeldPageRow>,
    /// Fix pull requests with non-null `productionStatus`.
    pub pull_request_fixes: Vec<AiPullRequestFixRow>,
    /// Open preventive `AIInsight` rows: those the reader may read, asked in the same way.
    pub preventive_insights: Vec<AiPreventiveInsightRow>,
}
