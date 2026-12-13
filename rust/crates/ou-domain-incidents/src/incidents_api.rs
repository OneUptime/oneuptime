//! Wave 3 HTTP API routes (`#13741`):
//! `IncidentAPI`, `IncidentEpisodeAPI`, `IncidentEpisodeMemberAPI`, `AlertAPI`,
//! `AlertEpisodeMemberAPI`, note attachment routes, `PublicNoteApprovalRoutes`,
//! `IncidentPostmortemActionItemAPI`, `IncidentVideoCallAPI`, `AffectedResourceSearchAPI`,
//! `WhoIsToldAPI`, `WhoWasToldAPI`, and `IncidentAlertAiActivityAPI`.

use crate::postmortem::{
    find_project_attachment, PUBLIC_NOTE_APPROVAL_SUMMARY_LIMIT, PUBLIC_NOTE_DECIDER_NOT_A_PERSON,
};
use crate::state::{
    apply_no_cache_headers, assert_authenticated_project_member,
    assert_authenticated_project_principal, assert_authenticated_user, assert_credential_can_write,
    assert_credentials_present, assert_tenant_scoped, authenticate_http, holds_any_permission,
    json_no_cache, parse_uuid, AiActivityLogEntry, CallSummaryStatus, DomainError, EpisodeKind,
    EpisodeMemberRecord, IncidentsDomainState, NoteKind, PostmortemActionItemRecord, PrivacyScope,
    ProviderTranscriptResult, RootCauseSuggestionStatus, StateTimelineRecordKind,
};
use crate::state_timeline::can_access_related_record;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::InteractionProps;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Maximum IDs per batch episode member add (`MAX_EPISODE_MEMBERS_PER_ADD`).
pub const MAX_EPISODE_MEMBERS_PER_ADD: usize = 100;
/// Maximum IDs accepted on `POST /incident/subscriber-audience`.
pub const MAX_SUBSCRIBER_AUDIENCE_IDS: usize = 100;
/// Maximum accepted root cause length from a video call suggestion (`50,000`).
pub const MAX_ACCEPTED_ROOT_CAUSE_LENGTH: usize = 50_000;
/// Valid AI log kinds (`INCIDENT_ALERT_AI_LOG_KINDS`).
pub const AI_LOG_KINDS: &[&str] = &["Investigation", "Fix", "FixTask", "Command"];
/// Valid AI outcomes parts (`AI_OUTCOMES_PARTS`).
pub const AI_OUTCOMES_PARTS: &[&str] = &[
    "pages",
    "remediationFixes",
    "pullRequestFixes",
    "rootCauses",
    "dataSecurityAnalyses",
    "dataSecurityChanges",
    "dataSecurityProposals",
    "issueVerdicts",
    "leaks",
];
/// The outcomes a records request may name for each part, as the part's counts are keyed
/// (`AI_OUTCOMES_PART_OUTCOMES`).
pub const AI_OUTCOMES_PART_OUTCOMES: &[(&str, &[&str])] = &[
    (
        "pages",
        &[
            "resolvedByAi",
            "recoveredOnItsOwn",
            "handledByPerson",
            "handedOff",
            "holdTimeRanOut",
            "pageNowPressed",
            "holding",
        ],
    ),
    (
        "remediationFixes",
        &["verified", "failed", "pending", "skipped"],
    ),
    (
        "pullRequestFixes",
        &[
            "verified",
            "regressed",
            "watching",
            "awaitingDeploy",
            "unverifiable",
        ],
    ),
    ("rootCauses", &["confirmed", "partial", "wrong"]),
    ("dataSecurityAnalyses", &["analyzed"]),
    (
        "dataSecurityChanges",
        &["proven", "waiting", "undone", "failed"],
    ),
    ("dataSecurityProposals", &["approved", "dismissed"]),
    (
        "issueVerdicts",
        &["agreed", "disagreed", "waiting", "cannotTell"],
    ),
    ("leaks", &["fixed", "open", "foundAfter"]),
];
/// Maximum `skip` value accepted by `POST /ai-activity/outcomes/records`
/// (`AI_OUTCOMES_SCAN_LIMIT`).
pub const AI_OUTCOMES_SCAN_LIMIT: u64 = 5000;

/// Who may see an incident's subscriber audience
/// (`IncidentSubscriberAudienceBuilder.PERMISSIONS`).
const SUBSCRIBER_AUDIENCE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "IncidentAdmin",
    "IncidentMember",
    "CreateProjectIncident",
    "EditProjectIncident",
    "CreateIncidentPublicNote",
];
/// Node's refusal of a caller who holds none of `SUBSCRIBER_AUDIENCE_PERMISSIONS`.
const SUBSCRIBER_AUDIENCE_REFUSAL: &str = "You do not have permission to see who this incident's status page notifications would reach. You need one of these permissions: Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Create Incident, Edit Incident, Create Incident Public Note.";

/// Mounts all Wave 3 custom HTTP routes (paths relative to `/api`).
pub fn router(state: Arc<IncidentsDomainState>) -> Router {
    let mut r = Router::new()
        // IncidentAPI
        .route(
            "/incident/postmortem/attachment/{projectId}/{incidentId}/{fileId}",
            get(get_incident_postmortem_attachment),
        )
        .route(
            "/incident/generate-postmortem-from-ai/{incidentId}",
            post(generate_incident_postmortem_from_ai),
        )
        .route(
            "/incident/generate-note-from-ai/{incidentId}",
            post(generate_incident_note_from_ai),
        )
        .route(
            "/incident/subscriber-audience",
            post(get_subscriber_audience),
        )
        .route(
            "/incident/public-note-reach",
            post(get_incident_public_note_reach),
        )
        .route("/incident/active/get-list", post(list_active_incidents))
        .route("/incident/active/count", post(count_active_incidents))
        // IncidentEpisodeAPI & IncidentEpisodeMemberAPI
        .route(
            "/incident-episode/generate-postmortem-from-ai/{episodeId}",
            post(generate_episode_postmortem_from_ai),
        )
        .route(
            "/incident-episode/public-note-reach",
            post(get_episode_public_note_reach),
        )
        .route(
            "/incident-episode-member/add-incidents",
            post(add_incidents_to_episode),
        )
        // AlertAPI & AlertEpisodeMemberAPI
        .route(
            "/alert/generate-note-from-ai/{alertId}",
            post(generate_alert_note_from_ai),
        )
        .route(
            "/alert-episode-member/add-alerts",
            post(add_alerts_to_episode),
        )
        // Note attachments
        .route(
            "/incident-public-note/attachment/{projectId}/{noteId}/{fileId}",
            get(get_incident_public_note_attachment),
        )
        .route(
            "/incident-internal-note/attachment/{projectId}/{noteId}/{fileId}",
            get(get_incident_internal_note_attachment),
        )
        .route(
            "/incident-episode-public-note/attachment/{projectId}/{noteId}/{fileId}",
            get(get_incident_episode_public_note_attachment),
        )
        .route(
            "/alert-internal-note/attachment/{projectId}/{noteId}/{fileId}",
            get(get_alert_internal_note_attachment),
        )
        // IncidentPostmortemActionItemAPI
        .route(
            "/incident-postmortem-action-item/track-from-postmortem",
            post(track_action_items_from_postmortem),
        )
        .route(
            "/incident-postmortem-action-item/start-code-task",
            post(start_action_item_code_task),
        )
        // IncidentVideoCallAPI
        .route(
            "/incident-video-call/{callId}/transcript",
            post(add_video_call_transcript).delete(remove_video_call_transcript),
        )
        .route(
            "/incident-video-call/{callId}/transcript/from-provider",
            post(read_video_call_transcript_from_provider),
        )
        .route(
            "/incident-video-call/{callId}/call-summary",
            post(regenerate_video_call_summary),
        )
        .route(
            "/incident-video-call/{callId}/root-cause-suggestion",
            post(review_root_cause_suggestion),
        )
        // AffectedResourceSearchAPI
        .route(
            "/affected-resources/search",
            post(search_affected_resources),
        )
        // WhoIsToldAPI
        .route("/who-is-told/draft", post(who_is_told_draft))
        .route("/who-is-told/monitor/{monitorId}", get(who_is_told_monitor))
        .route(
            "/who-is-told/monitor-group/{monitorGroupId}",
            get(who_is_told_monitor_group),
        )
        // WhoWasToldAPI
        .route(
            "/who-was-told/incident/{incidentId}",
            get(who_was_told_incident),
        )
        .route("/who-was-told/alert/{alertId}", get(who_was_told_alert))
        // IncidentAlertAiActivityAPI
        .route(
            "/ai-activity/incident/logs",
            post(ai_activity_incident_logs),
        )
        .route("/ai-activity/alert/logs", post(ai_activity_alert_logs))
        .route(
            "/ai-activity/incident/insights",
            post(ai_activity_incident_insights),
        )
        .route(
            "/ai-activity/alert/insights",
            post(ai_activity_alert_insights),
        )
        .route("/ai-activity/outcomes", post(ai_activity_outcomes))
        .route(
            "/ai-activity/outcomes/records",
            post(ai_activity_outcomes_records),
        );

    r = mount_public_note_approval_routes(
        r,
        "/incident-public-note",
        NoteKind::IncidentPublicNote,
        "Incidents",
    );
    r = mount_public_note_approval_routes(
        r,
        "/incident-episode-public-note",
        NoteKind::IncidentEpisodePublicNote,
        "Incidents",
    );
    r = mount_public_note_approval_routes(
        r,
        "/scheduled-maintenance-public-note",
        NoteKind::ScheduledMaintenancePublicNote,
        "ScheduledMaintenance",
    );

    r.with_state(state)
}

/// `PublicNoteApprovalRoutes.register`: `product` is the product the notes are of, which
/// `ServerProductRoutes.refuseWhileOff` asks about before a decision, a resubmission or a
/// withdrawn edit.
fn mount_public_note_approval_routes(
    router: Router<Arc<IncidentsDomainState>>,
    base_path: &str,
    note_kind: NoteKind,
    product: &'static str,
) -> Router<Arc<IncidentsDomainState>> {
    let notes = PublicNoteRoute { note_kind, product };
    router
        .route(
            &format!("{base_path}/{{noteId}}/approve"),
            post(move |state, headers, path, body| {
                handle_public_note_decide(state, headers, path, body, notes, true)
            }),
        )
        .route(
            &format!("{base_path}/{{noteId}}/reject"),
            post(move |state, headers, path, body| {
                handle_public_note_decide(state, headers, path, body, notes, false)
            }),
        )
        .route(
            &format!("{base_path}/{{noteId}}/resubmit"),
            post(move |state, headers, path| {
                handle_public_note_edit_action(state, headers, path, notes, false)
            }),
        )
        .route(
            &format!("{base_path}/{{noteId}}/discard-edit"),
            post(move |state, headers, path| {
                handle_public_note_edit_action(state, headers, path, notes, true)
            }),
        )
        .route(
            &format!("{base_path}/approval/notes"),
            post(move |state, headers, body| {
                handle_public_note_approval_notes(state, headers, body, note_kind)
            }),
        )
        .route(
            &format!("{base_path}/approval/policy"),
            post(move |state, headers| {
                handle_public_note_approval_policy(state, headers, note_kind)
            }),
        )
}

// ============================================================================
// Helpers
// ============================================================================

async fn caller_teams(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
) -> Vec<String> {
    let Some(uid) = props.user_id.as_deref() else {
        return Vec::new();
    };
    state
        .auth_resolver
        .get_user_team_ids(uid, project_id)
        .await
        .unwrap_or_default()
}

fn parse_body_obj(body: Option<Json<Value>>) -> Map<String, Value> {
    match body {
        Some(Json(Value::Object(map))) => map,
        _ => Map::new(),
    }
}

/// Whether `text` is an ID as `ObjectID.isValidUUID` reads one: a hyphenated UUID, nothing
/// around it.
pub(crate) fn is_uuid_text(text: &str) -> bool {
    text.len() == 36
        && text.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// Whether the caller sees a part of `parent` (an incident's, an alert's or an episode's),
/// as the related-record privacy filters read it: its rows are kept to those whose parent is a
/// live record the caller may see, so one whose parent is gone (`None`) is seen only by a
/// caller who sees every private record.
fn reaches_child_of(
    parent: Option<&PrivacyScope>,
    project_id: &str,
    props: &InteractionProps,
    teams: &[String],
) -> bool {
    let gone = PrivacyScope {
        is_private: true,
        ..PrivacyScope::default()
    };
    can_access_related_record(parent.unwrap_or(&gone), project_id, props, teams)
}

/// `IncidentPostmortemActionItemAPI.readId`: an ID from the body, text that is an ID with
/// nothing around it, or a refusal that names what is missing.
fn read_body_id(value: Option<&Value>, what: &str) -> Result<String, DomainError> {
    match value {
        Some(Value::String(text)) if is_uuid_text(text) => Ok(text.to_lowercase()),
        _ => Err(DomainError::BadData(format!(
            "Say which {what} you mean: its id is missing or is not an id."
        ))),
    }
}

/// The text of an ID as `IncidentAPI.parseObjectID` reads one: a string, or a serialized
/// `ObjectID` (`{"_type": "ObjectID", "value": ...}`). Any other value is no ID.
fn id_text(value: &Value) -> Option<&str> {
    if let Some(text) = value.as_str() {
        return Some(text);
    }
    if value.get("_type").and_then(Value::as_str) != Some("ObjectID") {
        return None;
    }
    value.get("value").and_then(Value::as_str)
}

fn parse_uuid_list(
    val: Option<&Value>,
    field_name: &str,
    max: usize,
) -> Result<Vec<String>, DomainError> {
    let Some(v) = val else {
        return Ok(Vec::new());
    };
    if v.is_null() {
        return Ok(Vec::new());
    }
    let arr = v
        .as_array()
        .ok_or_else(|| DomainError::BadData(format!("{field_name} must be a list of IDs.")))?;
    if arr.len() > max {
        return Err(DomainError::BadData(format!(
            "{field_name} can list at most {max} IDs."
        )));
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let raw = id_text(item)
            .ok_or_else(|| DomainError::BadData(format!("{field_name} must be a valid ID.")))?;
        out.push(parse_uuid(
            raw,
            &format!("{field_name} must be a valid ID."),
        )?);
    }
    Ok(out)
}

/// One table's permissions for one operation, as the Node model's `TableAccessControl`
/// lists them, each with the title `PermissionHelper` gives it.
#[derive(Debug)]
pub(crate) struct TableAccess {
    /// The records as a refusal names them (`PermissionRefusalUtil.getRecordsInSentence`).
    pub(crate) records: &'static str,
    /// `(Permission, title)` pairs, any one of which allows the operation.
    pub(crate) permissions: &'static [(&'static str, &'static str)],
}

impl TableAccess {
    /// Whether the caller holds one of the permissions in `project_id`.
    pub(crate) fn is_held(&self, props: &InteractionProps, project_id: &str) -> bool {
        let names: Vec<&str> = self.permissions.iter().map(|(name, _)| *name).collect();
        holds_any_permission(props, project_id, &names)
    }

    /// Refuses a caller who holds none of the permissions, as Node's database layer
    /// refuses the operation (`TablePermission` with
    /// `PermissionRefusalUtil.getMissingPermissionRefusal`).
    pub(crate) fn assert_held(
        &self,
        props: &InteractionProps,
        project_id: &str,
        operation: &str,
    ) -> Result<(), DomainError> {
        if self.is_held(props, project_id) {
            return Ok(());
        }
        let titles: Vec<&str> = self.permissions.iter().map(|(_, title)| *title).collect();
        Err(DomainError::NotAuthorized(format!(
            "You do not have permission to {operation} {}. Ask a Project Owner or Project Admin to give you one of these permissions: {}.",
            self.records,
            titles.join(", ")
        )))
    }
}

/// `Incident` read permissions.
pub(crate) const INCIDENT_READ: TableAccess = TableAccess {
    records: "incidents",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("IncidentAdmin", "Incident Admin"),
        ("IncidentMember", "Incident Member"),
        ("IncidentViewer", "Incident Viewer"),
        ("ReadProjectIncident", "Read Incident"),
    ],
};

/// `IncidentVideoCall` read permissions.
pub(crate) const INCIDENT_VIDEO_CALL_READ: TableAccess = TableAccess {
    records: "incident video calls",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("IncidentAdmin", "Incident Admin"),
        ("IncidentMember", "Incident Member"),
        ("IncidentViewer", "Incident Viewer"),
        ("ReadIncidentVideoCall", "Read Incident Video Call"),
    ],
};

/// `Monitor` read permissions.
pub(crate) const MONITOR_READ: TableAccess = TableAccess {
    records: "monitors",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("MonitorViewer", "Monitor Viewer"),
        ("ReadProjectMonitor", "Read Monitor"),
    ],
};

/// `Monitor` create permissions.
pub(crate) const MONITOR_CREATE: TableAccess = TableAccess {
    records: "monitors",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("CreateProjectMonitor", "Create Monitor"),
    ],
};

/// `MonitorType`'s values: the kinds of monitor there are.
const MONITOR_TYPES: &[&str] = &[
    "Manual",
    "Website",
    "API",
    "Ping",
    "Kubernetes",
    "Docker",
    "Host",
    "Podman",
    "Docker Swarm",
    "Proxmox",
    "OpenStack",
    "VMware",
    "XCP-ng",
    "Ceph",
    "Storage Array",
    "IoT Device",
    "IP",
    "Incoming Request",
    "Incoming Email",
    "Port",
    "Server",
    "SSL Certificate",
    "SQL Query",
    "Database",
    "Synthetic Monitor",
    "Custom JavaScript Code",
    "Logs",
    "Metrics",
    "Traces",
    "Exceptions",
    "Profiles",
    "Security Events",
    "AI / LLM",
    "Network Device",
    "DNS",
    "DNSSEC",
    "NTP",
    "Domain",
    "External Status Page",
    "Probe Status",
];

/// `MonitorGroup` read permissions.
pub(crate) const MONITOR_GROUP_READ: TableAccess = TableAccess {
    records: "monitor groups",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("MonitorAdmin", "Monitor Admin"),
        ("MonitorMember", "Monitor Member"),
        ("MonitorViewer", "Monitor Viewer"),
        ("ReadMonitorGroup", "Read Monitor Group"),
    ],
};

/// `Alert` read permissions.
pub(crate) const ALERT_READ: TableAccess = TableAccess {
    records: "alerts",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("AlertAdmin", "Alert Admin"),
        ("AlertMember", "Alert Member"),
        ("AlertViewer", "Alert Viewer"),
        ("ReadAlert", "Read Alert"),
    ],
};

/// `IncidentPublicNote` read permissions.
pub(crate) const INCIDENT_PUBLIC_NOTE_READ: TableAccess = TableAccess {
    records: "incident public notes",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("IncidentAdmin", "Incident Admin"),
        ("IncidentMember", "Incident Member"),
        ("IncidentViewer", "Incident Viewer"),
        ("ReadIncidentPublicNote", "Read Incident Status Page Note"),
    ],
};

/// `IncidentInternalNote` read permissions.
pub(crate) const INCIDENT_INTERNAL_NOTE_READ: TableAccess = TableAccess {
    records: "incident internal notes",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("IncidentAdmin", "Incident Admin"),
        ("IncidentMember", "Incident Member"),
        ("IncidentViewer", "Incident Viewer"),
        ("ReadIncidentInternalNote", "Read Incident Internal Note"),
    ],
};

/// `IncidentEpisodePublicNote` read permissions.
pub(crate) const INCIDENT_EPISODE_PUBLIC_NOTE_READ: TableAccess = TableAccess {
    records: "incident episode public notes",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("IncidentAdmin", "Incident Admin"),
        ("IncidentMember", "Incident Member"),
        ("IncidentViewer", "Incident Viewer"),
        (
            "ReadIncidentEpisodePublicNote",
            "Read Incident Episode Public Note",
        ),
    ],
};

/// `ScheduledMaintenancePublicNote` read permissions.
pub(crate) const SCHEDULED_MAINTENANCE_PUBLIC_NOTE_READ: TableAccess = TableAccess {
    records: "maintenance event public notes",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("ScheduledMaintenanceAdmin", "Scheduled Maintenance Admin"),
        ("ScheduledMaintenanceMember", "Scheduled Maintenance Member"),
        ("ScheduledMaintenanceViewer", "Scheduled Maintenance Viewer"),
        (
            "ReadScheduledMaintenancePublicNote",
            "Read Scheduled Maintenance Status Page Note",
        ),
    ],
};

/// `IncidentPublicNote` update permissions.
pub(crate) const INCIDENT_PUBLIC_NOTE_UPDATE: TableAccess = TableAccess {
    records: "incident public notes",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("IncidentAdmin", "Incident Admin"),
        ("IncidentMember", "Incident Member"),
        ("EditIncidentPublicNote", "Edit Incident Status Page Note"),
    ],
};

/// `IncidentEpisodePublicNote` update permissions.
pub(crate) const INCIDENT_EPISODE_PUBLIC_NOTE_UPDATE: TableAccess = TableAccess {
    records: "incident episode public notes",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("IncidentAdmin", "Incident Admin"),
        ("IncidentMember", "Incident Member"),
        (
            "EditIncidentEpisodePublicNote",
            "Edit Incident Episode Public Note",
        ),
    ],
};

/// `ScheduledMaintenancePublicNote` update permissions.
pub(crate) const SCHEDULED_MAINTENANCE_PUBLIC_NOTE_UPDATE: TableAccess = TableAccess {
    records: "maintenance event public notes",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("ScheduledMaintenanceAdmin", "Scheduled Maintenance Admin"),
        ("ScheduledMaintenanceMember", "Scheduled Maintenance Member"),
        (
            "EditScheduledMaintenancePublicNote",
            "Edit Scheduled Maintenance Status Page Note",
        ),
    ],
};

/// `AlertInternalNote` read permissions.
pub(crate) const ALERT_INTERNAL_NOTE_READ: TableAccess = TableAccess {
    records: "alert internal notes",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("AlertAdmin", "Alert Admin"),
        ("AlertMember", "Alert Member"),
        ("AlertViewer", "Alert Viewer"),
        ("ReadAlertInternalNote", "Read Alert Internal Note"),
    ],
};

fn file_response(file: crate::state::FileRecord) -> Response {
    let mut resp = (StatusCode::OK, file.bytes).into_response();
    if let Ok(ct) = HeaderValue::from_str(&file.file_type) {
        resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    apply_no_cache_headers(&mut resp);
    resp
}

/// What a project that switched AI off is told (`AIService.AI_DISABLED_MESSAGE`).
const AI_DISABLED_MESSAGE: &str =
    "AI features are disabled for this project. Enable them in Project Settings → AI → AI Features.";

/// The project AI kill switch (`AIService.assertProjectAIEnabled`): both refusals are
/// `BadDataException`s, a project with no row included.
async fn assert_project_ai_enabled(
    state: &IncidentsDomainState,
    project_id: &str,
) -> Result<(), DomainError> {
    let proj = state
        .incidents_store
        .get_project(project_id)
        .await?
        .ok_or_else(|| DomainError::BadData("Project not found.".to_string()))?;
    if !proj.enable_ai {
        return Err(DomainError::BadData(AI_DISABLED_MESSAGE.to_string()));
    }
    Ok(())
}

/// `ServerProductRoutes.refuseWhileOff`: a request while the product is off is refused before
/// the route reads anything, whoever sends it.
async fn refuse_while_off(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    product: &str,
) -> Result<(), DomainError> {
    let tenant_id = props.tenant_id.as_deref().map(str::to_lowercase);
    state
        .assert_product_enabled(tenant_id.as_deref(), product)
        .await
}

/// `UserMiddleware.requireUserAuthentication`, then `ServerProductRoutes.refuseWhileOff`: a
/// request with no credentials is refused, then one while the product is off, before the
/// route reads anything.
async fn require_credentials_while_on(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    product: &str,
) -> Result<(), DomainError> {
    assert_credentials_present(props)?;
    refuse_while_off(state, props, product).await
}

/// `IncidentEpisode` read permissions.
pub(crate) const INCIDENT_EPISODE_READ: TableAccess = TableAccess {
    records: "incident episodes",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("IncidentAdmin", "Incident Admin"),
        ("IncidentMember", "Incident Member"),
        ("IncidentViewer", "Incident Viewer"),
        ("ReadIncidentEpisode", "Read Incident Episode"),
    ],
};

// ============================================================================
// IncidentAPI Handlers
// ============================================================================

async fn get_incident_postmortem_attachment(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path((project_id_raw, incident_id_raw, file_id_raw)): Path<(String, String, String)>,
) -> Result<Response, DomainError> {
    let project_id = parse_uuid(&project_id_raw, "Attachment not found")
        .map_err(|_| DomainError::NotFound("Attachment not found".to_string()))?;
    let incident_id = parse_uuid(&incident_id_raw, "Attachment not found")
        .map_err(|_| DomainError::NotFound("Attachment not found".to_string()))?;
    let file_id = parse_uuid(&file_id_raw, "Attachment not found")
        .map_err(|_| DomainError::NotFound("Attachment not found".to_string()))?;

    let mut path_params = HashMap::new();
    path_params.insert("projectId".to_string(), project_id.clone());
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        path_params,
        HashMap::new(),
        None,
    )
    .await?;
    // Node reads the incident with the caller's props: no credentials is a 401, and a
    // caller who may not read incidents is refused as the database layer refuses.
    assert_credentials_present(&props)?;
    INCIDENT_READ.assert_held(&props, &project_id, "read")?;

    let incident = state
        .incidents_store
        .get_incident(&incident_id)
        .await?
        .filter(|i| i.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Attachment not found".to_string()))?;

    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&incident.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Attachment not found".to_string()));
    }

    let file = find_project_attachment(
        state.incidents_store.as_ref(),
        &incident.postmortem_attachment_ids,
        &file_id,
        &incident.project_id,
    )
    .await?;
    Ok(file_response(file))
}

async fn generate_incident_postmortem_from_ai(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(incident_id_raw): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    require_credentials_while_on(&state, &props, "Incidents").await?;
    // Node takes any text for the ID (`new ObjectID`) and its read then fails; this answers
    // what Node's check of it says.
    let incident_id = parse_uuid(&incident_id_raw, "Invalid Incident ID")?;
    let project_id = assert_tenant_scoped(&props)?;

    if !holds_any_permission(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin", "EditProjectIncident"],
    ) {
        return Err(DomainError::BadData(
            "You do not have permission to generate postmortem for this incident. You need to have one of these permissions: Project Owner, Project Admin, Edit Project Incident."
                .to_string(),
        ));
    }

    // `findOneById` with the caller's props.
    INCIDENT_READ.assert_held(&props, &project_id, "read")?;
    let incident = state
        .incidents_store
        .get_incident(&incident_id)
        .await?
        .filter(|i| i.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Incident not found".to_string()))?;

    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&incident.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Incident not found".to_string()));
    }

    assert_project_ai_enabled(&state, &project_id).await?;
    let template = body_map.get("template").and_then(Value::as_str);
    let draft = state
        .ai_provider
        .generate_postmortem(&project_id, &incident.title, template)
        .await?;

    Ok(json_no_cache(&json!({ "postmortemNote": draft })))
}

async fn generate_incident_note_from_ai(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(incident_id_raw): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    require_credentials_while_on(&state, &props, "Incidents").await?;
    // Node takes any text for the ID (`new ObjectID`) and its read then fails; this answers
    // what Node's check of it says.
    let incident_id = parse_uuid(&incident_id_raw, "Invalid Incident ID")?;
    let project_id = assert_tenant_scoped(&props)?;

    if !holds_any_permission(
        &props,
        &project_id,
        &[
            "ProjectOwner",
            "ProjectAdmin",
            "EditProjectIncident",
            "CreateIncidentInternalNote",
            "CreateIncidentPublicNote",
        ],
    ) {
        return Err(DomainError::BadData(
            "You do not have permission to generate notes for this incident.".to_string(),
        ));
    }

    // `(noteType as string) || "internal"`: every value JavaScript counts as false means
    // no type was sent, and any other value that is not text is no valid type.
    let note_type = match body_map.get("noteType") {
        None | Some(Value::Null | Value::Bool(false)) => "internal",
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => "internal",
        Some(Value::String(s)) if s.is_empty() => "internal",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => "",
    };
    if note_type != "public" && note_type != "internal" {
        return Err(DomainError::BadData(
            "Note type must be 'public' or 'internal'".to_string(),
        ));
    }

    // `findOneById` with the caller's props.
    INCIDENT_READ.assert_held(&props, &project_id, "read")?;
    let incident = state
        .incidents_store
        .get_incident(&incident_id)
        .await?
        .filter(|i| i.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Incident not found".to_string()))?;

    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&incident.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Incident not found".to_string()));
    }

    assert_project_ai_enabled(&state, &project_id).await?;
    let template = body_map.get("template").and_then(Value::as_str);
    let note = state
        .ai_provider
        .generate_note(&project_id, &incident.title, note_type, template)
        .await?;

    Ok(json_no_cache(&json!({ "note": note })))
}

async fn get_subscriber_audience(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let project_id = assert_tenant_scoped(&props)?;
    // `IncidentSubscriberAudienceBuilder.assertCallerMaySeeAudience`, before the body is read.
    if !holds_any_permission(&props, &project_id, SUBSCRIBER_AUDIENCE_PERMISSIONS) {
        return Err(DomainError::NotAuthorized(
            SUBSCRIBER_AUDIENCE_REFUSAL.to_string(),
        ));
    }

    let has_incident_id = body_map.get("incidentId").is_some_and(|v| !v.is_null());
    let has_draft = body_map.get("monitorIds").is_some_and(|v| !v.is_null())
        || body_map.get("statusPageIds").is_some_and(|v| !v.is_null());

    if has_incident_id && has_draft {
        return Err(DomainError::BadData(
            "Send either incidentId, or monitorIds and statusPageIds - not both.".to_string(),
        ));
    }
    if !has_incident_id && !has_draft {
        return Err(DomainError::BadData(
            "Send incidentId, or monitorIds and statusPageIds.".to_string(),
        ));
    }

    let pages = state.incidents_store.list_status_pages(&project_id).await?;
    let mut target_status_page_ids: HashSet<String> = HashSet::new();
    let mut excluded_page_ids: HashSet<String> = HashSet::new();

    if has_incident_id {
        let raw_id = body_map
            .get("incidentId")
            .and_then(id_text)
            .ok_or_else(|| DomainError::BadData("incidentId must be a valid ID.".to_string()))?;
        let inc_id = parse_uuid(raw_id, "incidentId must be a valid ID.")?;
        let incident = state
            .incidents_store
            .get_incident(&inc_id)
            .await?
            .filter(|i| i.project_id.eq_ignore_ascii_case(&project_id))
            .ok_or_else(|| DomainError::NotFound("Incident not found".to_string()))?;
        // Read with the caller's props in Node: a private incident they may not see is not found.
        let teams = caller_teams(&state, &props, &project_id).await;
        if !can_access_related_record(&incident.privacy, &project_id, &props, &teams) {
            return Err(DomainError::NotFound("Incident not found".to_string()));
        }
        for sp_id in &incident.status_page_ids {
            target_status_page_ids.insert(sp_id.to_lowercase());
        }
        for mon_id in &incident.monitor_ids {
            if let Some(mon) = state.incidents_store.get_monitor(mon_id).await? {
                for sp_id in &mon.status_page_ids {
                    target_status_page_ids.insert(sp_id.to_lowercase());
                }
            }
        }
        if body_map
            .get("excludeStatusPagesNotifiedOnCreation")
            .and_then(Value::as_bool)
            == Some(true)
        {
            for sp_id in &incident.status_pages_notified_on_creation {
                excluded_page_ids.insert(sp_id.to_lowercase());
            }
        }
    } else {
        let monitor_ids = parse_uuid_list(
            body_map.get("monitorIds"),
            "monitorIds",
            MAX_SUBSCRIBER_AUDIENCE_IDS,
        )?;
        let status_page_ids = parse_uuid_list(
            body_map.get("statusPageIds"),
            "statusPageIds",
            MAX_SUBSCRIBER_AUDIENCE_IDS,
        )?;
        // `IncidentSubscriberAudienceBuilder.assertBelongToProject`: every monitor and every
        // status page of a draft has to be one of the project's.
        for mon_id in monitor_ids {
            let mon = state
                .incidents_store
                .get_monitor(&mon_id)
                .await?
                .filter(|m| m.project_id.eq_ignore_ascii_case(&project_id))
                .ok_or_else(|| {
                    DomainError::BadData(
                        "One or more of these monitors were not found in this project.".to_string(),
                    )
                })?;
            for sp_id in mon.status_page_ids {
                target_status_page_ids.insert(sp_id.to_lowercase());
            }
        }
        if !status_page_ids
            .iter()
            .all(|id| pages.iter().any(|page| page.id.eq_ignore_ascii_case(id)))
        {
            return Err(DomainError::BadData(
                "One or more of these status pages were not found in this project.".to_string(),
            ));
        }
        target_status_page_ids.extend(status_page_ids);
    }

    let mut email_count = 0usize;
    let mut sms_count = 0usize;
    let mut webhook_count = 0usize;
    let mut matched_pages = Vec::new();

    for page in pages {
        let pid = page.id.to_lowercase();
        if target_status_page_ids.contains(&pid) && !excluded_page_ids.contains(&pid) {
            if page.enable_notifications {
                email_count += page.email_subscriber_count;
                sms_count += page.sms_subscriber_count;
                webhook_count += page.webhook_subscriber_count;
            }
            matched_pages.push(json!({
                "statusPageId": page.id,
                "name": page.name,
                "enableNotifications": page.enable_notifications,
                "subscriberCount": page.email_subscriber_count + page.sms_subscriber_count + page.webhook_subscriber_count,
            }));
        }
    }

    Ok(json_no_cache(&json!({
        "totalSubscribers": email_count + sms_count + webhook_count,
        "emailSubscribers": email_count,
        "smsSubscribers": sms_count,
        "webhookSubscribers": webhook_count,
        "statusPages": matched_pages,
    })))
}

async fn get_incident_public_note_reach(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_may_ask_public_note_reach(
        &props,
        &project_id,
        INCIDENT_PUBLIC_NOTE_WRITE_PERMISSIONS,
        "incident",
    )?;
    let inc_id = parse_public_note_event_id(&body_map)?;

    let incident = state
        .incidents_store
        .get_incident(&inc_id)
        .await?
        .filter(|i| i.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Incident not found.".to_string()))?;
    // Read with the caller's props in Node: a private incident they may not see is not found.
    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&incident.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Incident not found.".to_string()));
    }

    let pages = state.incidents_store.list_status_pages(&project_id).await?;
    let mut notified_subscribers = 0usize;
    let mut visible_pages = 0usize;
    if incident.is_visible_on_status_page {
        for sp in pages {
            if incident
                .status_page_ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(&sp.id))
            {
                visible_pages += 1;
                if sp.enable_notifications {
                    notified_subscribers += sp.email_subscriber_count
                        + sp.sms_subscriber_count
                        + sp.webhook_subscriber_count;
                }
            }
        }
    }

    Ok(json_no_cache(&json!({
        "isVisibleOnStatusPage": incident.is_visible_on_status_page && visible_pages > 0,
        "statusPageCount": visible_pages,
        "notifiedSubscriberCount": notified_subscribers,
    })))
}

/// Who may post or edit an incident's public notes (`IncidentPublicNote` create and update).
const INCIDENT_PUBLIC_NOTE_WRITE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "IncidentAdmin",
    "IncidentMember",
    "CreateIncidentPublicNote",
    "EditIncidentPublicNote",
];

/// Who may post or edit an episode's public notes (`IncidentEpisodePublicNote` create and
/// update).
const INCIDENT_EPISODE_PUBLIC_NOTE_WRITE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "IncidentAdmin",
    "IncidentMember",
    "CreateIncidentEpisodePublicNote",
    "EditIncidentEpisodePublicNote",
];

/// `PublicNoteReachBuilder.assertCallerMayAsk`: only a caller who may post or edit the
/// event's public notes asks where they are shown.
fn assert_may_ask_public_note_reach(
    props: &InteractionProps,
    project_id: &str,
    write_permissions: &[&str],
    event_name: &str,
) -> Result<(), DomainError> {
    if holds_any_permission(props, project_id, write_permissions) {
        return Ok(());
    }
    Err(DomainError::NotAuthorized(format!(
        "You do not have permission to see where this {event_name}'s public notes are shown. You need a permission that lets you post or edit them."
    )))
}

/// `PublicNoteReachBuilder.parseEventId`: the event is named by `eventId`.
fn parse_public_note_event_id(body: &Map<String, Value>) -> Result<String, DomainError> {
    const NO_EVENT: &str = "This request names no event. Send the ID of the incident, episode or maintenance event as eventId.";
    let raw = body
        .get("eventId")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData(NO_EVENT.to_string()))?;
    parse_uuid(raw, NO_EVENT)
}

/// The projects a caller belongs to, as a read across projects goes through them
/// (`ActiveIncidentsQuery.getProjectIdsOfRead`, `TenantPermission`):
/// `userGlobalAccessPermission.projectIds`, lower-cased, each once. Whether the caller may
/// read anything in one is asked of that project's own permissions.
fn member_project_ids(props: &InteractionProps) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let listed = props
        .user_global_access_permission
        .iter()
        .flat_map(|global| global.project_ids.iter());
    for id in listed.filter_map(|raw| parse_uuid(raw, "").ok()) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// The projects a read of incidents across projects reads, as
/// `TenantPermission.addTenantScopeToQuery` picks them: each project the caller belongs to
/// whose own permissions let the caller read incidents. None at all is refused as Node refuses
/// it, with the refusal of the last project left out or, for a caller in no project, "Does not
/// have permission to read Incident". Root and the master admin are never refused
/// (`BasePermission`).
fn incident_readable_member_projects(props: &InteractionProps) -> Result<Vec<String>, DomainError> {
    let mut readable = Vec::new();
    let mut refusal = None;
    for project_id in member_project_ids(props) {
        match INCIDENT_READ.assert_held(props, &project_id, "read") {
            Ok(()) => readable.push(project_id),
            Err(refused) => refusal = Some(refused),
        }
    }
    if readable.is_empty() && !props.is_root && !props.is_master_admin {
        return Err(refusal.unwrap_or_else(|| {
            DomainError::NotAuthorized("Does not have permission to read Incident".to_string())
        }));
    }
    Ok(readable)
}

async fn collect_active_incidents(
    state: &IncidentsDomainState,
    props: &InteractionProps,
) -> Result<Vec<crate::state::IncidentRecord>, DomainError> {
    // Read as get-list and count read (`BaseAPI` with `ActiveIncidentsQuery`): a caller
    // needs credentials, one project is read only by a caller who may read its incidents,
    // and a read across projects, or naming none, reads every project the caller belongs to
    // where they may (`TenantPermission`).
    assert_credentials_present(props)?;
    let project_ids: Vec<String> = match props.tenant_id {
        Some(_) if !props.is_multi_tenant_request => {
            let project_id = assert_tenant_scoped(props)?;
            INCIDENT_READ.assert_held(props, &project_id, "read")?;
            vec![project_id]
        }
        _ => incident_readable_member_projects(props)?,
    };

    let mut active = Vec::new();
    for pid in project_ids {
        let states = state
            .incidents_store
            .list_states(&pid, StateTimelineRecordKind::Incident)
            .await?;
        let resolved_min_order = states
            .iter()
            .filter(|s| s.is_resolved_state)
            .filter_map(|s| s.order)
            .min();
        // `IncidentStateService.getUnresolvedIncidentStateIds`: the project's states that are
        // not its resolved state or one after it. An incident is active only in one of them,
        // so one in a state that is none of the project's is not.
        let unresolved_ids: HashSet<String> = states
            .iter()
            .filter(|s| {
                !s.is_resolved_state
                    && !resolved_min_order
                        .is_some_and(|min_ord| s.order.is_some_and(|ord| ord >= min_ord))
            })
            .map(|s| s.id.to_lowercase())
            .collect();

        let teams = caller_teams(state, props, &pid).await;
        for inc in state.incidents_store.list_incidents(&pid).await? {
            if !unresolved_ids.contains(&inc.current_incident_state_id.to_lowercase()) {
                continue;
            }
            if !can_access_related_record(&inc.privacy, &pid, props, &teams) {
                continue;
            }
            active.push(inc);
        }
    }
    active.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
    Ok(active)
}

/// `LIMIT_PER_PROJECT`: the most records one page of a list reads.
const LIMIT_PER_PROJECT: usize = 10_000;

/// JavaScript's `parseInt(text, 10)`: leading white space, a sign, then the digits up to the
/// first that is not one; no digit at all is NaN (`None`).
fn js_parse_int(text: &str) -> Option<i64> {
    let text = text.trim_start();
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let digits: String = unsigned.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    let magnitude = digits.parse::<i64>().unwrap_or(i64::MAX);
    Some(if negative { -magnitude } else { magnitude })
}

/// `BaseAPI.getList`'s page: `skip` and `limit` from the query string, else from the body,
/// read by `parseInt` (no number, or 0, is 0 and `DEFAULT_LIMIT`, 10). A negative one is
/// refused as `PositiveNumber` refuses it, and a limit over `LIMIT_PER_PROJECT` as `getList`
/// refuses it. A body value that is neither text nor a number reads as no number (JavaScript
/// would read an array by its text).
fn list_page(
    query: &HashMap<String, String>,
    body: &Map<String, Value>,
) -> Result<(usize, usize), DomainError> {
    let read = |key: &str| match query.get(key).filter(|text| !text.is_empty()) {
        Some(text) => js_parse_int(text),
        None => match body.get(key) {
            Some(Value::String(text)) => js_parse_int(text),
            Some(Value::Number(number)) => js_parse_int(&number.to_string()),
            _ => None,
        },
    };
    let skip = read("skip").filter(|n| *n != 0).unwrap_or(0);
    let limit = read("limit").filter(|n| *n != 0).unwrap_or(10);
    let (Ok(skip), Ok(limit)) = (usize::try_from(skip), usize::try_from(limit)) else {
        return Err(DomainError::BadData(
            "positiveNumber cannot be less than 0".to_string(),
        ));
    };
    if limit > LIMIT_PER_PROJECT {
        return Err(DomainError::BadData(format!(
            "Limit should be less than {LIMIT_PER_PROJECT}"
        )));
    }
    Ok((skip, limit))
}

async fn list_active_incidents(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        query.clone(),
        Some(body_map.clone()),
    )
    .await?;
    // `requireUserAuthentication` comes before `getList` reads the page.
    assert_credentials_present(&props)?;
    let (skip, limit) = list_page(&query, &body_map)?;
    let active = collect_active_incidents(&state, &props).await?;
    let total = active.len();
    let page: Vec<_> = active.into_iter().skip(skip).take(limit).collect();

    Ok(json_no_cache(&json!({
        "data": page,
        "count": total,
        "skip": skip,
        "limit": limit,
    })))
}

async fn count_active_incidents(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map),
    )
    .await?;
    let active = collect_active_incidents(&state, &props).await?;
    Ok(json_no_cache(&json!({ "count": active.len() })))
}

// ============================================================================
// IncidentEpisodeAPI, IncidentEpisodeMemberAPI, AlertAPI, AlertEpisodeMemberAPI
// ============================================================================

async fn generate_episode_postmortem_from_ai(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(episode_id_raw): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    require_credentials_while_on(&state, &props, "Incidents").await?;
    // Node takes any text for the ID (`new ObjectID`) and its read then fails; this answers
    // what Node's check of it says.
    let episode_id = parse_uuid(&episode_id_raw, "Invalid Episode ID")?;
    let project_id = assert_tenant_scoped(&props)?;

    if !holds_any_permission(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin", "EditIncidentEpisode"],
    ) {
        return Err(DomainError::BadData(
            "You do not have permission to generate postmortem for this episode. You need to have one of these permissions: Project Owner, Project Admin, Edit Incident Episode."
                .to_string(),
        ));
    }

    // `findOneById` with the caller's props.
    INCIDENT_EPISODE_READ.assert_held(&props, &project_id, "read")?;
    let episode = state
        .incidents_store
        .get_episode(EpisodeKind::Incident, &episode_id)
        .await?
        .filter(|e| e.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Episode not found".to_string()))?;
    // A private episode the caller may not see is not found (`IncidentEpisodePrivacyFilter`).
    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&episode.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Episode not found".to_string()));
    }

    assert_project_ai_enabled(&state, &project_id).await?;
    let template = body_map.get("template").and_then(Value::as_str);
    let draft = state
        .ai_provider
        .generate_postmortem(&project_id, &episode.title, template)
        .await?;

    Ok(json_no_cache(&json!({ "postmortemNote": draft })))
}

async fn get_episode_public_note_reach(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_may_ask_public_note_reach(
        &props,
        &project_id,
        INCIDENT_EPISODE_PUBLIC_NOTE_WRITE_PERMISSIONS,
        "episode",
    )?;
    let episode_id = parse_public_note_event_id(&body_map)?;

    let episode = state
        .incidents_store
        .get_episode(EpisodeKind::Incident, &episode_id)
        .await?
        .filter(|e| e.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Episode not found.".to_string()))?;
    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&episode.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Episode not found.".to_string()));
    }

    let pages = state.incidents_store.list_status_pages(&project_id).await?;
    let mut visible_pages = 0usize;
    let mut notified = 0usize;
    if episode.is_visible_on_status_page {
        for sp in pages {
            if episode
                .status_page_ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(&sp.id))
            {
                visible_pages += 1;
                if sp.enable_notifications {
                    notified += sp.email_subscriber_count
                        + sp.sms_subscriber_count
                        + sp.webhook_subscriber_count;
                }
            }
        }
    }

    Ok(json_no_cache(&json!({
        "isVisibleOnStatusPage": episode.is_visible_on_status_page && visible_pages > 0,
        "statusPageCount": visible_pages,
        "notifiedSubscriberCount": notified,
    })))
}

async fn add_incidents_to_episode(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    add_records_to_episode(state, headers, body, EpisodeKind::Incident).await
}

async fn add_alerts_to_episode(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    add_records_to_episode(state, headers, body, EpisodeKind::Alert).await
}

/// What differs between adding incidents and adding alerts to an episode
/// (`IncidentEpisodeMemberService.addIncidentsToEpisode`, `AlertEpisodeMemberService`).
#[derive(Debug)]
struct EpisodeMembers {
    product: &'static str,
    episode_key: &'static str,
    ids_key: &'static str,
    singular: &'static str,
    plural: &'static str,
    create_access: TableAccess,
    not_found_reason: &'static str,
    in_another_episode_reason: &'static str,
}

const INCIDENT_EPISODE_MEMBERS: EpisodeMembers = EpisodeMembers {
    product: "Incidents",
    episode_key: "incidentEpisodeId",
    ids_key: "incidentIds",
    singular: "incident",
    plural: "incidents",
    create_access: TableAccess {
        records: "incident episode members",
        permissions: &[
            ("ProjectOwner", "Project Owner"),
            ("ProjectAdmin", "Project Admin"),
            ("ProjectMember", "Project Member"),
            ("IncidentAdmin", "Incident Admin"),
            ("IncidentMember", "Incident Member"),
            (
                "CreateIncidentEpisodeMember",
                "Create Incident Episode Member",
            ),
        ],
    },
    not_found_reason:
        "This incident does not exist in this project, or you do not have access to it.",
    in_another_episode_reason:
        "Already in another episode. An incident can be in only one episode in this project.",
};

const ALERT_EPISODE_MEMBERS: EpisodeMembers = EpisodeMembers {
    product: "Alerts",
    episode_key: "alertEpisodeId",
    ids_key: "alertIds",
    singular: "alert",
    plural: "alerts",
    create_access: TableAccess {
        records: "alert episode members",
        permissions: &[
            ("ProjectOwner", "Project Owner"),
            ("ProjectAdmin", "Project Admin"),
            ("ProjectMember", "Project Member"),
            ("AlertAdmin", "Alert Admin"),
            ("AlertMember", "Alert Member"),
            ("CreateAlertEpisodeMember", "Create Alert Episode Member"),
        ],
    },
    not_found_reason: "This alert does not exist in this project, or you do not have access to it.",
    in_another_episode_reason:
        "Already in another episode. An alert can be in only one episode in this project.",
};

/// `EpisodeMembersAdd.parseEpisodeId`.
fn parse_episode_id(value: Option<&Value>, key: &str) -> Result<String, DomainError> {
    let message = format!("{key} must be the ID of the episode to add to.");
    let raw = value
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData(message.clone()))?;
    parse_uuid(raw, &message)
}

/// `EpisodeMembersAdd.parseIds`: a list of ids, each named once, one to
/// `MAX_EPISODE_MEMBERS_PER_ADD` of them.
fn parse_episode_member_ids(
    value: Option<&Value>,
    members: &EpisodeMembers,
) -> Result<Vec<String>, DomainError> {
    let (key, singular) = (members.ids_key, members.singular);
    let items = value.and_then(Value::as_array).ok_or_else(|| {
        DomainError::BadData(format!("{key} must be an array of {singular} IDs."))
    })?;
    let invalid = format!("{key} must only contain {singular} IDs.");
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for item in items {
        let raw = item
            .as_str()
            .ok_or_else(|| DomainError::BadData(invalid.clone()))?;
        let id = parse_uuid(raw, &invalid)?;
        if seen.insert(id.clone()) {
            ids.push(id);
        }
    }
    if ids.is_empty() {
        return Err(DomainError::BadData(format!(
            "Please select at least one {singular} to add to the episode."
        )));
    }
    if ids.len() > MAX_EPISODE_MEMBERS_PER_ADD {
        return Err(DomainError::BadData(format!(
            "You can add at most {MAX_EPISODE_MEMBERS_PER_ADD} {} to an episode at a time. {} were selected.",
            members.plural,
            ids.len()
        )));
    }
    Ok(ids)
}

/// `addIncidentsToEpisode` / `addAlertsToEpisode`: each record is added, already in the
/// episode, or not added with the reason Node gives.
async fn add_records_to_episode(
    state: Arc<IncidentsDomainState>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
    kind: EpisodeKind,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let members = match kind {
        EpisodeKind::Incident => &INCIDENT_EPISODE_MEMBERS,
        EpisodeKind::Alert => &ALERT_EPISODE_MEMBERS,
    };
    require_credentials_while_on(&state, &props, members.product).await?;
    let tenant_id = props.tenant_id.as_deref().map(str::to_lowercase);

    let episode_id = parse_episode_id(body_map.get(members.episode_key), members.episode_key)?;
    let record_ids = parse_episode_member_ids(body_map.get(members.ids_key), members)?;
    let project_id = tenant_id.ok_or_else(|| {
        DomainError::BadData(format!(
            "A project is required to add {} to an episode.",
            members.plural
        ))
    })?;
    // `checkCallerMayAddMembers`: `ModelPermission.checkCreatePermissions` on the member.
    assert_credential_can_write(&props)?;
    members
        .create_access
        .assert_held(&props, &project_id, "create")?;

    // The episode is read with the caller's props: a private one they may not see is not
    // there for them (`IncidentEpisodePrivacyFilter`).
    let teams = caller_teams(&state, &props, &project_id).await;
    state
        .incidents_store
        .get_episode(kind, &episode_id)
        .await?
        .filter(|e| {
            e.project_id.eq_ignore_ascii_case(&project_id)
                && can_access_related_record(&e.privacy, &project_id, &props, &teams)
        })
        .ok_or_else(|| {
            DomainError::BadData(format!(
                "The episode to add the {} to does not exist in this project, or you do not have access to it.",
                members.plural
            ))
        })?;

    let existing_set: HashSet<String> = state
        .incidents_store
        .list_members_of_episode(kind, &episode_id)
        .await?
        .into_iter()
        .map(|m| m.record_id.to_lowercase())
        .collect();

    let mut added = Vec::new();
    let mut already_in_episode = Vec::new();
    let mut not_added = Vec::new();
    let now = state.clock.now();

    for rec_id in record_ids {
        // Read with the caller's props: a record of another project, or a private one the
        // caller may not see, does not exist for them.
        let privacy = match kind {
            EpisodeKind::Incident => state
                .incidents_store
                .get_incident(&rec_id)
                .await?
                .filter(|i| i.project_id.eq_ignore_ascii_case(&project_id))
                .map(|i| i.privacy),
            EpisodeKind::Alert => state
                .incidents_store
                .get_alert(&rec_id)
                .await?
                .filter(|a| a.project_id.eq_ignore_ascii_case(&project_id))
                .map(|a| a.privacy),
        };
        let is_visible = privacy.is_some_and(|privacy| {
            can_access_related_record(&privacy, &project_id, &props, &teams)
        });
        if !is_visible {
            not_added.push(json!({ "id": rec_id, "reason": members.not_found_reason }));
            continue;
        }
        if existing_set.contains(&rec_id) {
            already_in_episode.push(rec_id);
            continue;
        }
        let membership = state
            .grouping_engine
            .assert_single_membership(&project_id, kind, &rec_id, &episode_id)
            .await;
        if matches!(membership, Err(DomainError::RecordInAnotherEpisode(_))) {
            not_added.push(json!({ "id": rec_id, "reason": members.in_another_episode_reason }));
            continue;
        }
        membership?;
        state
            .incidents_store
            .add_episode_member(EpisodeMemberRecord {
                id: Uuid::new_v4().to_string(),
                project_id: project_id.clone(),
                kind,
                episode_id: episode_id.clone(),
                record_id: rec_id.clone(),
                added_at: now,
            })
            .await?;
        added.push(rec_id);
    }

    Ok(json_no_cache(&json!({
        "added": added,
        "alreadyInEpisode": already_in_episode,
        "notAdded": not_added,
    })))
}

async fn generate_alert_note_from_ai(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(alert_id_raw): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    require_credentials_while_on(&state, &props, "Alerts").await?;
    // Node takes any text for the ID (`new ObjectID`) and its read then fails; this answers
    // what Node's check of it says.
    let alert_id = parse_uuid(&alert_id_raw, "Invalid Alert ID")?;
    let project_id = assert_tenant_scoped(&props)?;

    if !holds_any_permission(
        &props,
        &project_id,
        &[
            "ProjectOwner",
            "ProjectAdmin",
            "EditAlert",
            "CreateAlertInternalNote",
        ],
    ) {
        return Err(DomainError::BadData(
            "You do not have permission to generate notes for this alert.".to_string(),
        ));
    }

    // `findOneById` with the caller's props.
    ALERT_READ.assert_held(&props, &project_id, "read")?;
    let alert = state
        .incidents_store
        .get_alert(&alert_id)
        .await?
        .filter(|a| a.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Alert not found".to_string()))?;

    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&alert.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Alert not found".to_string()));
    }

    assert_project_ai_enabled(&state, &project_id).await?;
    let template = body_map.get("template").and_then(Value::as_str);
    let note = state
        .ai_provider
        .generate_note(&project_id, &alert.title, "internal", template)
        .await?;

    Ok(json_no_cache(&json!({ "note": note })))
}

// ============================================================================
// Note Attachments & PublicNoteApprovalRoutes
// ============================================================================

/// The record a note is part of, which the note's service reads it through.
#[derive(Debug, Clone, Copy)]
enum NoteParent {
    Incident,
    Alert,
    IncidentEpisode,
}

async fn get_note_attachment_common(
    state: Arc<IncidentsDomainState>,
    headers: HeaderMap,
    (project_id_raw, note_id_raw, file_id_raw): (String, String, String),
    note_kind: NoteKind,
    note_read: &TableAccess,
    parent_kind: NoteParent,
) -> Result<Response, DomainError> {
    let project_id = parse_uuid(&project_id_raw, "Attachment not found")
        .map_err(|_| DomainError::NotFound("Attachment not found".to_string()))?;
    let note_id = parse_uuid(&note_id_raw, "Attachment not found")
        .map_err(|_| DomainError::NotFound("Attachment not found".to_string()))?;
    let file_id = parse_uuid(&file_id_raw, "Attachment not found")
        .map_err(|_| DomainError::NotFound("Attachment not found".to_string()))?;

    let mut path_params = HashMap::new();
    path_params.insert("projectId".to_string(), project_id.clone());
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        path_params,
        HashMap::new(),
        None,
    )
    .await?;
    // Read with the caller's props, as Node reads the note: a 401 without credentials, the
    // database layer's refusal without read permission on the note's table.
    assert_credentials_present(&props)?;
    note_read.assert_held(&props, &project_id, "read")?;

    let note = state
        .incidents_store
        .get_note(note_kind, &note_id)
        .await?
        .filter(|n| n.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Attachment not found".to_string()))?;

    // The note is read as its service reads it (`applyIncidentRelatedRecordPrivacyFilter`,
    // `applyAlertRelatedRecordPrivacyFilter`, `applyIncidentEpisodeRelatedRecordPrivacyFilter`):
    // a note of a parent the caller may not see, or of one that is gone, is not found.
    let teams = caller_teams(&state, &props, &project_id).await;
    let parent = match parent_kind {
        NoteParent::Incident => state
            .incidents_store
            .get_incident(&note.parent_id)
            .await?
            .map(|inc| inc.privacy),
        NoteParent::Alert => state
            .incidents_store
            .get_alert(&note.parent_id)
            .await?
            .map(|alert| alert.privacy),
        NoteParent::IncidentEpisode => state
            .incidents_store
            .get_episode(EpisodeKind::Incident, &note.parent_id)
            .await?
            .map(|episode| episode.privacy),
    };
    if !reaches_child_of(parent.as_ref(), &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Attachment not found".to_string()));
    }

    let file = find_project_attachment(
        state.incidents_store.as_ref(),
        &note.attachment_ids,
        &file_id,
        &note.project_id,
    )
    .await?;
    Ok(file_response(file))
}

async fn get_incident_public_note_attachment(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path((p, n, f)): Path<(String, String, String)>,
) -> Result<Response, DomainError> {
    get_note_attachment_common(
        state,
        headers,
        (p, n, f),
        NoteKind::IncidentPublicNote,
        &INCIDENT_PUBLIC_NOTE_READ,
        NoteParent::Incident,
    )
    .await
}

async fn get_incident_internal_note_attachment(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path((p, n, f)): Path<(String, String, String)>,
) -> Result<Response, DomainError> {
    get_note_attachment_common(
        state,
        headers,
        (p, n, f),
        NoteKind::IncidentInternalNote,
        &INCIDENT_INTERNAL_NOTE_READ,
        NoteParent::Incident,
    )
    .await
}

async fn get_incident_episode_public_note_attachment(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path((p, n, f)): Path<(String, String, String)>,
) -> Result<Response, DomainError> {
    get_note_attachment_common(
        state,
        headers,
        (p, n, f),
        NoteKind::IncidentEpisodePublicNote,
        &INCIDENT_EPISODE_PUBLIC_NOTE_READ,
        NoteParent::IncidentEpisode,
    )
    .await
}

async fn get_alert_internal_note_attachment(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path((p, n, f)): Path<(String, String, String)>,
) -> Result<Response, DomainError> {
    get_note_attachment_common(
        state,
        headers,
        (p, n, f),
        NoteKind::AlertInternalNote,
        &ALERT_INTERNAL_NOTE_READ,
        NoteParent::Alert,
    )
    .await
}

/// The kind of public note a `PublicNoteApprovalRoutes` route is mounted for.
#[derive(Debug, Clone, Copy)]
struct PublicNoteRoute {
    note_kind: NoteKind,
    product: &'static str,
}

impl PublicNoteRoute {
    /// `ServerProductRoutes.refuseWhileOff`: after the caller is read, before the route.
    async fn refuse_while_off(
        self,
        state: &IncidentsDomainState,
        props: &InteractionProps,
    ) -> Result<(), DomainError> {
        refuse_while_off(state, props, self.product).await
    }
}

/// `POST <note path>/:noteId/approve` and `/reject`: the caller is a signed-in member of the
/// project before the note ID and the comment (reason) are read.
async fn handle_public_note_decide(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(note_id_raw): Path<String>,
    body: Option<Json<Value>>,
    notes: PublicNoteRoute,
    approve: bool,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    notes.refuse_while_off(&state, &props).await?;
    assert_authenticated_user(&props, PUBLIC_NOTE_DECIDER_NOT_A_PERSON)?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let note_id = parse_uuid(&note_id_raw, "A valid note ID is required.")?;

    let text_key = if approve { "comment" } else { "reason" };
    let text = match body_map.get(text_key) {
        None | Some(Value::Null) => String::new(),
        // `readText`'s trim and cut is `PublicNoteApproval.cleanText`, which `decide` asks.
        Some(Value::String(s)) => s.clone(),
        Some(_) => return Err(DomainError::BadData(format!("{text_key} must be text."))),
    };

    let teams = caller_teams(&state, &props, &project_id).await;
    let outcome = state
        .approval_engine
        .decide(notes.note_kind, &note_id, approve, &text, &props, &teams)
        .await?;
    Ok(json_no_cache(&outcome))
}

/// `POST <note path>/:noteId/resubmit` and `/discard-edit`: the caller is a principal of the
/// project before the note ID is read.
async fn handle_public_note_edit_action(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(note_id_raw): Path<String>,
    notes: PublicNoteRoute,
    discard: bool,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    notes.refuse_while_off(&state, &props).await?;
    let project_id = assert_authenticated_project_principal(&props)?;
    let note_id = parse_uuid(&note_id_raw, "A valid note ID is required.")?;
    let teams = caller_teams(&state, &props, &project_id).await;
    let outcome = if discard {
        state
            .approval_engine
            .discard_edit(notes.note_kind, &note_id, &props, &teams)
            .await?
    } else {
        state
            .approval_engine
            .resubmit(notes.note_kind, &note_id, &props, &teams)
            .await?
    };
    Ok(json_no_cache(&outcome))
}

/// `POST <note path>/approval/notes`: the caller is a principal of the project before the
/// note IDs are read.
async fn handle_public_note_approval_notes(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
    note_kind: NoteKind,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let project_id = assert_authenticated_project_principal(&props)?;
    let raw_list = body_map
        .get("noteIds")
        .and_then(Value::as_array)
        .ok_or_else(|| DomainError::BadData("noteIds must be a list of note IDs.".to_string()))?;
    if raw_list.len() > PUBLIC_NOTE_APPROVAL_SUMMARY_LIMIT {
        return Err(DomainError::BadData(format!(
            "Ask about at most {PUBLIC_NOTE_APPROVAL_SUMMARY_LIMIT} notes at a time."
        )));
    }
    // `readNoteIds`: each an ID as `ObjectID.isValidUUID` reads one, each once.
    let mut ids = Vec::new();
    for item in raw_list {
        let id = item
            .as_str()
            .filter(|text| is_uuid_text(text))
            .map(str::to_lowercase)
            .ok_or_else(|| {
                DomainError::BadData("noteIds must be a list of note IDs.".to_string())
            })?;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let teams = caller_teams(&state, &props, &project_id).await;
    let summaries = state
        .approval_engine
        .describe_notes(note_kind, &ids, &props, &teams)
        .await?;
    Ok(json_no_cache(&json!({ "notes": summaries })))
}

async fn handle_public_note_approval_policy(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    note_kind: NoteKind,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let policy = state
        .approval_engine
        .describe_policy(note_kind, &props)
        .await?;
    Ok(json_no_cache(&policy))
}

// ============================================================================
// IncidentPostmortemActionItemAPI
// ============================================================================

/// What Node's `CommonAPI.assertAuthenticatedUser` tells a caller who is not a person.
const SIGNED_IN_USER_REQUIRED: &str = "A logged-in user session is required.";

/// `IncidentPostmortemActionItem` create permissions.
const ACTION_ITEM_CREATE: TableAccess = TableAccess {
    records: "postmortem action items",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("IncidentAdmin", "Incident Admin"),
        ("IncidentMember", "Incident Member"),
        (
            "CreateIncidentPostmortemActionItem",
            "Create Postmortem Action Item",
        ),
    ],
};

/// `IncidentPostmortemActionItem` read permissions.
const ACTION_ITEM_READ: TableAccess = TableAccess {
    records: "postmortem action items",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("IncidentAdmin", "Incident Admin"),
        ("IncidentMember", "Incident Member"),
        ("IncidentViewer", "Incident Viewer"),
        (
            "ReadIncidentPostmortemActionItem",
            "Read Postmortem Action Item",
        ),
    ],
};

/// Who may change an action item (`POSTMORTEM_ACTION_ITEM_UPDATE_PERMISSIONS`).
const ACTION_ITEM_UPDATE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "IncidentAdmin",
    "IncidentMember",
    "EditIncidentPostmortemActionItem",
];

/// Most characters of what a caller adds for OneUptime AI
/// (`MAX_ACTION_ITEM_INSTRUCTIONS_LENGTH`).
const MAX_ACTION_ITEM_INSTRUCTIONS_LENGTH: usize = 3000;

/// `IncidentPostmortemActionItemService.trackFromPostmortemNote`.
async fn track_action_items_from_postmortem(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    // `ServerProductRoutes.refuseWhileOff(Incidents)`, then `getSignedInProps`.
    refuse_while_off(&state, &props, "Incidents").await?;
    let _user_id = assert_authenticated_user(&props, SIGNED_IN_USER_REQUIRED)?;
    let project_id = assert_tenant_scoped(&props)?;

    let incident_id = read_body_id(body_map.get("incidentId"), "incident")?;

    // The incident is read with the caller's props: the database layer refuses a caller who
    // may not read incidents, and one they cannot see is not found.
    INCIDENT_READ.assert_held(&props, &project_id, "read")?;
    let teams = caller_teams(&state, &props, &project_id).await;
    let incident = state
        .incidents_store
        .get_incident(&incident_id)
        .await?
        .filter(|i| {
            i.project_id.eq_ignore_ascii_case(&project_id)
                && can_access_related_record(&i.privacy, &project_id, &props, &teams)
        })
        .ok_or_else(|| {
            DomainError::BadData(
                "The incident was not found, or you cannot read it. Open the incident again, then track its action items."
                    .to_string(),
            )
        })?;

    // Extract markdown checklist items (`- [ ] ...` or `* [ ] ...`); a checked one is done.
    let listed: Vec<(String, bool)> = incident
        .postmortem_note
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let (rest, is_done) = trimmed
                .strip_prefix("- [ ] ")
                .or_else(|| trimmed.strip_prefix("* [ ] "))
                .map(|rest| (rest, false))
                .or_else(|| {
                    trimmed
                        .strip_prefix("- [x] ")
                        .or_else(|| trimmed.strip_prefix("- [X] "))
                        .map(|rest| (rest, true))
                })?;
            let title = rest.trim();
            (!title.is_empty()).then(|| (title.to_string(), is_done))
        })
        .collect();

    let existing_titles: HashSet<String> = state
        .incidents_store
        .list_action_items(&incident_id)
        .await?
        .iter()
        .map(|i| i.title.trim().to_lowercase())
        .collect();
    let untracked: Vec<&(String, bool)> = listed
        .iter()
        .filter(|(title, _)| !existing_titles.contains(&title.to_lowercase()))
        .collect();
    if !untracked.is_empty() {
        // Each item is created with the caller's props.
        assert_credential_can_write(&props)?;
        ACTION_ITEM_CREATE.assert_held(&props, &project_id, "create")?;
    }

    for (title, is_done) in &untracked {
        state
            .incidents_store
            .upsert_action_item(PostmortemActionItemRecord {
                id: Uuid::new_v4().to_string(),
                project_id: project_id.clone(),
                incident_id: incident_id.clone(),
                title: title.clone(),
                due_date: None,
                is_completed: *is_done,
            })
            .await?;
    }

    Ok(json_no_cache(&json!({
        "trackedCount": untracked.len(),
        "listedCount": listed.len(),
    })))
}

/// `PostmortemActionItemCodeTasks.start`, as far as this port goes: the code task's
/// repository and gate checks are not ported.
async fn start_action_item_code_task(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    // `ServerProductRoutes.refuseWhileOff(Incidents)`, then `getSignedInProps`.
    refuse_while_off(&state, &props, "Incidents").await?;
    let _user_id = assert_authenticated_user(&props, SIGNED_IN_USER_REQUIRED)?;
    let project_id = assert_tenant_scoped(&props)?;

    let kind = body_map
        .get("kind")
        .and_then(Value::as_str)
        .filter(|&k| k == "PullRequest" || k == "Test")
        .ok_or_else(|| {
            DomainError::BadData(
                "Say what OneUptime AI should write for the action item: PullRequest or Test."
                    .to_string(),
            )
        })?;

    let action_item_id = read_body_id(body_map.get("actionItemId"), "action item")?;
    let repository_id = read_body_id(body_map.get("repositoryId"), "repository")?;

    // The item is read with the caller's props: refused without a read permission, and
    // not found when it is another project's or its private incident is out of sight.
    ACTION_ITEM_READ.assert_held(&props, &project_id, "read")?;
    let item = state
        .incidents_store
        .get_action_item(&action_item_id)
        .await?
        .filter(|i| i.project_id.eq_ignore_ascii_case(&project_id));
    let incident = match &item {
        Some(item) => {
            state
                .incidents_store
                .get_incident(&item.incident_id)
                .await?
        }
        None => None,
    };
    let teams = caller_teams(&state, &props, &project_id).await;
    let item = item
        .filter(|_| {
            incident.as_ref().is_some_and(|inc| {
                can_access_related_record(&inc.privacy, &project_id, &props, &teams)
            })
        })
        .ok_or_else(|| {
            DomainError::BadData(
                "The action item was not found, or you cannot read it. Open the postmortem again, then ask again."
                    .to_string(),
            )
        })?;

    if !holds_any_permission(&props, &project_id, ACTION_ITEM_UPDATE_PERMISSIONS) {
        return Err(DomainError::NotAuthorized(
            "Asking OneUptime AI to write an action item's pull request takes permission to edit the action item. Ask a Project Admin for the Edit Postmortem Action Item permission."
                .to_string(),
        ));
    }
    if item.is_completed {
        return Err(DomainError::BadData(
            "This action item is closed. Reopen it first, then ask OneUptime AI for its pull request."
                .to_string(),
        ));
    }
    assert_project_ai_enabled(&state, &project_id).await?;

    let instructions = body_map
        .get("instructions")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if instructions.encode_utf16().count() > MAX_ACTION_ITEM_INSTRUCTIONS_LENGTH {
        return Err(DomainError::BadData(format!(
            "What you add for OneUptime AI can be at most {MAX_ACTION_ITEM_INSTRUCTIONS_LENGTH} characters. Shorten it, and put the rest in the action item's description."
        )));
    }
    let task_id = state
        .ai_provider
        .start_code_task(
            &project_id,
            &item.id,
            kind,
            &repository_id,
            Some(instructions),
        )
        .await?;

    Ok(json_no_cache(&json!({ "taskId": task_id })))
}

// ============================================================================
// IncidentVideoCallAPI
// ============================================================================

/// Who may start an incident's calls (`IncidentVideoCall` create permissions).
const INCIDENT_VIDEO_CALL_CREATE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "IncidentAdmin",
    "IncidentMember",
    "CreateIncidentVideoCall",
];

/// `Incident` update permissions: accepting a call's root cause edits the incident.
const INCIDENT_UPDATE: TableAccess = TableAccess {
    records: "incidents",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("IncidentAdmin", "Incident Admin"),
        ("IncidentMember", "Incident Member"),
        ("EditProjectIncident", "Edit Incident"),
    ],
};

/// `MAX_ACCEPTED_ROOT_CAUSE_LENGTH` as `TranscriptText.formatCount` writes it.
const MAX_ACCEPTED_ROOT_CAUSE_LENGTH_TEXT: &str = "50,000";

/// `IncidentVideoCallAPI.assertCanWorkOnCalls` (`CommonAPI.assertCanCreateTable` on
/// `IncidentVideoCall`): who may add, read again, remove and dismiss is whoever may start
/// the incident's calls, never with a read-only credential.
fn assert_may_work_on_calls(props: &InteractionProps, project_id: &str) -> Result<(), DomainError> {
    assert_credential_can_write(props)?;
    if holds_any_permission(props, project_id, INCIDENT_VIDEO_CALL_CREATE_PERMISSIONS) {
        return Ok(());
    }
    Err(DomainError::NotAuthorized(
        "You do not have permission to work on this incident's calls. Ask for the Incident Member role, or the Create Incident Video Call permission.".to_string(),
    ))
}

async fn load_authorized_call(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    call_id_raw: &str,
) -> Result<crate::state::IncidentVideoCallRecord, DomainError> {
    // `IncidentVideoCallAPI.getCall`: an ID as `ObjectID.isValidUUID` reads one, then the call
    // read with the caller's props - refused without a permission to read calls.
    if !is_uuid_text(call_id_raw) {
        return Err(DomainError::BadData(
            "A valid video call ID is required.".to_string(),
        ));
    }
    INCIDENT_VIDEO_CALL_READ.assert_held(props, project_id, "read")?;
    let call_id = call_id_raw.to_lowercase();
    let call = state
        .incidents_store
        .get_video_call(&call_id)
        .await?
        .filter(|c| c.project_id.eq_ignore_ascii_case(project_id))
        .ok_or_else(|| DomainError::NotFound("Video call not found.".to_string()))?;

    // `IncidentVideoCallService` reads a call only of an incident the caller may see
    // (`applyIncidentRelatedRecordPrivacyFilter`): one whose incident is gone is not found.
    let teams = caller_teams(state, props, project_id).await;
    let incident = state
        .incidents_store
        .get_incident(&call.incident_id)
        .await?;
    if !reaches_child_of(
        incident.map(|inc| inc.privacy).as_ref(),
        project_id,
        props,
        &teams,
    ) {
        return Err(DomainError::NotFound("Video call not found.".to_string()));
    }
    Ok(call)
}

async fn add_video_call_transcript(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(call_id_raw): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let project_id = assert_authenticated_project_principal(&props)?;
    state
        .assert_product_enabled(Some(&project_id), "Incidents")
        .await?;
    assert_may_work_on_calls(&props, &project_id)?;
    let mut call = load_authorized_call(&state, &props, &project_id, &call_id_raw).await?;

    let text = body_map
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            DomainError::BadData(
                "Add the transcript: upload the file your meeting tool saved (.vtt, .srt or .txt), or paste its text."
                    .to_string(),
            )
        })?;
    call.transcript = Some(text.to_string());
    call.transcript_source = Some("Upload".to_string());
    read_call_transcript(&state, &project_id, &mut call, text).await;
    state
        .incidents_store
        .upsert_video_call(call.clone())
        .await?;

    Ok(json_no_cache(&json!({
        "transcriptSource": "Upload",
        "transcriptInfo": {
            "lineCount": text.lines().count(),
            "characterCount": text.chars().count(),
        },
        "callSummaryStatus": call.call_summary_status,
    })))
}

/// Has OneUptime AI read `transcript` into `call`'s summary, as `IncidentCallSummary` does:
/// its summary and the root cause it suggests, or - the AI refused it, as it does for a
/// project with no LLM provider, or failed - a summary that failed. The transcript is the
/// call's either way.
async fn read_call_transcript(
    state: &IncidentsDomainState,
    project_id: &str,
    call: &mut crate::state::IncidentVideoCallRecord,
    transcript: &str,
) {
    match state
        .ai_provider
        .summarize_call_transcript(project_id, &call.id, transcript)
        .await
    {
        Ok((summary, suggested_rc)) => {
            call.call_summary_status = CallSummaryStatus::Ready;
            call.call_summary_text = Some(summary);
            call.root_cause_suggestion_status = suggested_rc
                .as_ref()
                .map(|_| RootCauseSuggestionStatus::Suggested);
            call.suggested_root_cause = suggested_rc;
        }
        Err(_) => {
            call.call_summary_status = CallSummaryStatus::Failed;
            call.call_summary_text = None;
            call.suggested_root_cause = None;
            call.root_cause_suggestion_status = None;
        }
    }
}

async fn read_video_call_transcript_from_provider(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(call_id_raw): Path<String>,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let project_id = assert_authenticated_project_principal(&props)?;
    state
        .assert_product_enabled(Some(&project_id), "Incidents")
        .await?;
    assert_may_work_on_calls(&props, &project_id)?;

    let mut call = load_authorized_call(&state, &props, &project_id, &call_id_raw).await?;
    match state
        .transcript_provider
        .fetch_from_provider(&project_id, &call)
        .await?
    {
        ProviderTranscriptResult::Unavailable { reason, message } => Ok(json_no_cache(&json!({
            "added": false,
            "reason": reason,
            "message": message,
        }))),
        ProviderTranscriptResult::Found { text, format } => {
            call.transcript = Some(text.clone());
            call.transcript_source = Some("Provider".to_string());
            read_call_transcript(&state, &project_id, &mut call, &text).await;
            state
                .incidents_store
                .upsert_video_call(call.clone())
                .await?;

            Ok(json_no_cache(&json!({
                "added": true,
                "transcriptSource": "Provider",
                "transcriptInfo": {
                    "format": format,
                    "lineCount": text.lines().count(),
                },
                "callSummaryStatus": call.call_summary_status,
            })))
        }
    }
}

async fn remove_video_call_transcript(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(call_id_raw): Path<String>,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let project_id = assert_authenticated_project_principal(&props)?;
    state
        .assert_product_enabled(Some(&project_id), "Incidents")
        .await?;
    assert_may_work_on_calls(&props, &project_id)?;

    let mut call = load_authorized_call(&state, &props, &project_id, &call_id_raw).await?;
    let had_transcript = call.transcript.is_some();
    let messages_left_in = call.undeletable_channel_names.clone();
    call.transcript = None;
    call.transcript_source = None;
    call.call_summary_status = CallSummaryStatus::NotStarted;
    call.call_summary_text = None;
    call.suggested_root_cause = None;
    call.root_cause_suggestion_status = None;
    call.posted_channel_names.clear();
    state.incidents_store.upsert_video_call(call).await?;

    Ok(json_no_cache(&json!({
        "removed": had_transcript,
        "messagesLeftIn": messages_left_in,
        "mayHaveMessagesLeft": !messages_left_in.is_empty(),
    })))
}

async fn regenerate_video_call_summary(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(call_id_raw): Path<String>,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let project_id = assert_authenticated_project_principal(&props)?;
    state
        .assert_product_enabled(Some(&project_id), "Incidents")
        .await?;
    assert_may_work_on_calls(&props, &project_id)?;

    let mut call = load_authorized_call(&state, &props, &project_id, &call_id_raw).await?;
    let transcript = call
        .transcript
        .clone()
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| {
            DomainError::BadData("This call has no transcript to read. Add one first.".to_string())
        })?;

    read_call_transcript(&state, &project_id, &mut call, &transcript).await;
    state
        .incidents_store
        .upsert_video_call(call.clone())
        .await?;

    Ok(json_no_cache(&json!({
        "callSummaryStatus": call.call_summary_status,
    })))
}

async fn review_root_cause_suggestion(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(call_id_raw): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let project_id = assert_authenticated_project_principal(&props)?;
    state
        .assert_product_enabled(Some(&project_id), "Incidents")
        .await?;

    let decision = match body_map.get("decision").and_then(Value::as_str) {
        Some("Accepted") => RootCauseSuggestionStatus::Accepted,
        Some("Dismissed") => RootCauseSuggestionStatus::Dismissed,
        Some("Suggested") => RootCauseSuggestionStatus::Suggested,
        _ => {
            return Err(DomainError::BadData(
                "Decision must be Accepted, Dismissed or Suggested.".to_string(),
            ));
        }
    };

    // Dismissing (and undoing it) is work on the call; accepting is an edit of the incident.
    if decision != RootCauseSuggestionStatus::Accepted {
        assert_may_work_on_calls(&props, &project_id)?;
    }

    let mut call = load_authorized_call(&state, &props, &project_id, &call_id_raw).await?;
    if call.call_summary_status != CallSummaryStatus::Ready
        || call.suggested_root_cause.is_none()
        || call.root_cause_suggestion_status.is_none()
    {
        return Err(DomainError::BadData(
            "OneUptime AI did not suggest a root cause from this call.".to_string(),
        ));
    }

    if decision == RootCauseSuggestionStatus::Accepted {
        let raw_root_cause = body_map
            .get("rootCause")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| DomainError::BadData("Write the root cause to save.".to_string()))?;
        // JavaScript's `length`: UTF-16 code units of the text as sent.
        if raw_root_cause.encode_utf16().count() > MAX_ACCEPTED_ROOT_CAUSE_LENGTH {
            return Err(DomainError::BadData(format!(
                "The root cause is too long: it can be up to {MAX_ACCEPTED_ROOT_CAUSE_LENGTH_TEXT} characters."
            )));
        }
        let root_cause = raw_root_cause.trim();
        // `IncidentService.updateOneById` with the caller's props.
        assert_credential_can_write(&props)?;
        INCIDENT_UPDATE.assert_held(&props, &project_id, "update")?;
        let mut inc = state
            .incidents_store
            .get_incident(&call.incident_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Incident not found.".to_string()))?;
        inc.root_cause = Some(root_cause.to_string());
        state.incidents_store.upsert_incident(inc).await?;
    }

    call.root_cause_suggestion_status = Some(decision);
    if decision == RootCauseSuggestionStatus::Suggested {
        call.root_cause_suggestion_reviewed_at = None;
        call.root_cause_suggestion_reviewed_by_user_id = None;
    } else {
        call.root_cause_suggestion_reviewed_at = Some(state.clock.now());
        call.root_cause_suggestion_reviewed_by_user_id = props.user_id.clone();
    }
    state.incidents_store.upsert_video_call(call).await?;

    Ok(json_no_cache(&json!({
        "rootCauseSuggestionStatus": decision,
    })))
}

// ============================================================================
// AffectedResourceSearchAPI, WhoIsToldAPI, WhoWasToldAPI, AI Activity API
// ============================================================================

/// Whether the caller may read affected resources of `kind`, by the read permissions of the
/// model Node reads that kind from (`Host`, `NetworkDevice`, `KubernetesCluster`,
/// `DatabaseServer`, `CloudResource`, `Service`, `Monitor`). A kind the store names but Node
/// has no model for is read by nobody.
fn may_read_affected_resources(kind: &str, props: &InteractionProps, project_id: &str) -> bool {
    const SETTINGS_READERS: [&str; 7] = [
        "ProjectOwner",
        "ProjectAdmin",
        "ProjectMember",
        "Viewer",
        "SettingsAdmin",
        "SettingsMember",
        "SettingsViewer",
    ];
    let own_permission = match kind {
        "host" => "ReadHost",
        "networkDevice" => "ReadNetworkDevice",
        "kubernetesCluster" => "ReadKubernetesCluster",
        "databaseServer" => "ReadDatabaseServer",
        "cloudResource" => "ReadCloudResource",
        "service" => "ReadService",
        "monitor" => return MONITOR_READ.is_held(props, project_id),
        _ => return false,
    };
    let mut permissions = SETTINGS_READERS.to_vec();
    permissions.push(own_permission);
    holds_any_permission(props, project_id, &permissions)
}

/// `POST /affected-resources/search`, for a principal of the project. Each kind is read as
/// `AffectedResourceSearch` reads it, with the caller's props: a kind they may not read is
/// answered as unreadable, with nothing of it listed. The request and the answer are the
/// store's own, not yet Node's (`search`, `kinds` named as `AffectedResourceKind` and
/// required, `countKinds`, 15 a kind by default; `kinds`, `counts` and `unreadableKinds`).
async fn search_affected_resources(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let project_id = assert_authenticated_project_principal(&props)?;

    let query_text = body_map
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let requested_kinds: Vec<String> = body_map
        .get("kinds")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_else(|| {
            vec![
                "host".to_string(),
                "networkDevice".to_string(),
                "kubernetesCluster".to_string(),
                "databaseServer".to_string(),
                "cloudResource".to_string(),
                "service".to_string(),
                "monitor".to_string(),
            ]
        });
    let limit_per_kind = body_map
        .get("limitPerKind")
        .and_then(Value::as_u64)
        .unwrap_or(10)
        .clamp(1, 50) as usize;

    let all = state
        .incidents_store
        .list_affected_resources(&project_id)
        .await?;

    let mut groups = Vec::new();
    for kind in requested_kinds {
        let readable = may_read_affected_resources(&kind, &props, &project_id);
        let mut matched: Vec<_> = all
            .iter()
            .filter(|r| {
                readable
                    && r.kind.eq_ignore_ascii_case(&kind)
                    && (query_text.is_empty() || r.name.to_lowercase().contains(&query_text))
            })
            .cloned()
            .collect();
        matched.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        let total = matched.len();
        matched.truncate(limit_per_kind);
        groups.push(json!({
            "kind": kind,
            "totalCount": total,
            "readable": readable,
            "items": matched,
        }));
    }

    Ok(json_no_cache(&json!({ "groups": groups })))
}

async fn who_is_told_draft(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;

    // `readDraftFromBody`: a type that is one of `MonitorType`'s, and the saved monitor's ID
    // when the draft edits one.
    let monitor_type = body_map
        .get("monitorType")
        .and_then(Value::as_str)
        .filter(|s| MONITOR_TYPES.contains(s))
        .ok_or_else(|| {
            DomainError::BadData("Send the monitor's type as monitorType.".to_string())
        })?;
    let saved_monitor_id = match body_map.get("monitorId") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) if id.is_empty() => None,
        Some(Value::String(id)) if is_uuid_text(id) => Some(id.to_lowercase()),
        Some(_) => {
            return Err(DomainError::BadData(
                "Send monitorId as the monitor's ID, or leave it out for a monitor not saved yet."
                    .to_string(),
            ));
        }
    };

    let steps = body_map
        .get("monitorSteps")
        .filter(|v| v.is_object())
        .ok_or_else(|| {
            DomainError::BadData("Send the monitor's steps as monitorSteps.".to_string())
        })?;

    let policy_ids = parse_uuid_list(steps.get("onCallPolicyIds"), "onCallPolicyIds", 100)?;

    // `WhoIsToldService.getDraftMonitor`: a saved monitor is read with the caller's props;
    // seeing who a new one tells takes what creating it takes (`checkCallerMayCreate`).
    if let Some(monitor_id) = saved_monitor_id {
        MONITOR_READ.assert_held(&props, &project_id, "read")?;
        state
            .incidents_store
            .get_monitor(&monitor_id)
            .await?
            .filter(|m| m.project_id.eq_ignore_ascii_case(&project_id))
            .ok_or_else(|| DomainError::BadData("Monitor not found.".to_string()))?;
    } else {
        assert_credential_can_write(&props)?;
        MONITOR_CREATE.assert_held(&props, &project_id, "create")?;
    }

    let mut policies = Vec::new();
    for pid in policy_ids {
        if let Some(pol) = state.oncall_store.get_policy(&pid).await? {
            if pol.project_id.eq_ignore_ascii_case(&project_id) {
                policies.push(json!({ "policyId": pol.id, "policyName": pol.name }));
            }
        }
    }

    Ok(json_no_cache(&json!({
        "monitorType": monitor_type,
        "name": body_map.get("name").and_then(Value::as_str).unwrap_or(""),
        "policies": policies,
    })))
}

async fn who_is_told_monitor(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(monitor_id_raw): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        query.clone(),
        None,
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let monitor_id = parse_uuid(&monitor_id_raw, "Name the monitor by its ID.")?;

    // `WhoIsToldService.getForMonitor` reads the monitor with the caller's props: refused
    // without a permission to read monitors, and bad data when it is none of the project's.
    MONITOR_READ.assert_held(&props, &project_id, "read")?;
    let monitor = state
        .incidents_store
        .get_monitor(&monitor_id)
        .await?
        .filter(|m| m.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::BadData("Monitor not found.".to_string()))?;

    // The project's own policies: one another project keeps is never read here.
    let mut policies = Vec::new();
    for pid in &monitor.on_call_policy_ids {
        let policy = state.oncall_store.get_policy(pid).await?;
        if let Some(pol) = policy.filter(|p| p.project_id.eq_ignore_ascii_case(&project_id)) {
            let rules = state.oncall_store.list_escalation_rules(&pol.id).await?;
            policies.push(json!({
                "policyId": pol.id,
                "policyName": pol.name,
                "levelCount": rules.len(),
            }));
        }
    }
    let refreshed = query
        .get("refresh")
        .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");

    Ok(json_no_cache(&json!({
        "monitorId": monitor.id,
        "monitorName": monitor.name,
        "refreshed": refreshed,
        "policies": policies,
        "statusPageIds": monitor.status_page_ids,
    })))
}

async fn who_is_told_monitor_group(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(group_id_raw): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        query,
        None,
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let group_id = parse_uuid(&group_id_raw, "Name the monitor group by its ID.")?;

    // `WhoIsToldService.getForMonitorGroup` reads the group with the caller's props, and of
    // its monitors only those the caller may read. The store keeps no monitor groups, so a
    // group that does not exist answers no monitors, where Node says "Monitor group not
    // found.".
    MONITOR_GROUP_READ.assert_held(&props, &project_id, "read")?;
    let readable = if MONITOR_READ.is_held(&props, &project_id) {
        state.incidents_store.list_monitors(&project_id).await?
    } else {
        Vec::new()
    };
    let monitors: Vec<_> = readable
        .into_iter()
        .filter(|m| {
            m.monitor_group_ids
                .iter()
                .any(|g| g.eq_ignore_ascii_case(&group_id))
        })
        .collect();

    let mut monitor_results = Vec::new();
    for m in monitors {
        monitor_results.push(json!({
            "monitorId": m.id,
            "monitorName": m.name,
            "onCallPolicyIds": m.on_call_policy_ids,
            "statusPageIds": m.status_page_ids,
        }));
    }

    Ok(json_no_cache(&json!({
        "monitorGroupId": group_id,
        "monitors": monitor_results,
    })))
}

async fn who_was_told_incident(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(incident_id_raw): Path<String>,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let incident_id = parse_uuid(
        &incident_id_raw,
        "Name the incident by its ID, as the incident's page address has it.",
    )?;
    // `WhoWasToldService` reads the incident with the caller's props.
    INCIDENT_READ.assert_held(&props, &project_id, "read")?;

    let inc = state
        .incidents_store
        .get_incident(&incident_id)
        .await?
        .filter(|i| i.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Incident not found.".to_string()))?;
    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&inc.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Incident not found.".to_string()));
    }

    who_was_told_response(&state, &props, &project_id, "incident", &incident_id).await
}

async fn who_was_told_alert(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(alert_id_raw): Path<String>,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let alert_id = parse_uuid(
        &alert_id_raw,
        "Name the alert by its ID, as the alert's page address has it.",
    )?;
    // `WhoWasToldService` reads the alert with the caller's props.
    ALERT_READ.assert_held(&props, &project_id, "read")?;

    let alert = state
        .incidents_store
        .get_alert(&alert_id)
        .await?
        .filter(|a| a.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Alert not found.".to_string()))?;
    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&alert.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Alert not found.".to_string()));
    }

    who_was_told_response(&state, &props, &project_id, "alert", &alert_id).await
}

async fn who_was_told_response(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    record_kind: &str,
    record_id: &str,
) -> Result<Response, DomainError> {
    let entries = state
        .incidents_store
        .list_who_was_told(project_id, record_kind, record_id)
        .await?;
    let can_read_restricted =
        holds_any_permission(props, project_id, &["ProjectOwner", "ProjectAdmin"]);

    let mut visible = Vec::new();
    let mut hidden_count = 0usize;
    for entry in entries {
        if entry.restricted && !can_read_restricted {
            hidden_count += 1;
        } else {
            visible.push(entry);
        }
    }

    Ok(json_no_cache(&json!({
        "recordKind": record_kind,
        "recordId": record_id,
        "entries": visible,
        "hiddenCount": hidden_count,
    })))
}

/// The read permissions of an AI log's subject kind (`"incident"` or `"alert"`).
fn ai_subject_read_access(subject_kind: &str) -> &'static TableAccess {
    if subject_kind == "incident" {
        &INCIDENT_READ
    } else {
        &ALERT_READ
    }
}

/// The project's AI log entries the caller may read: Node's readers
/// (`IncidentAlertAiLogsReader`, `IncidentAlertAiInsightsReader`, `AiOutcomesReader`) read
/// every row with the caller's props, so each entry is about an incident or alert of the
/// project that the caller may read, a private one included only for its owners.
async fn readable_ai_logs(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
) -> Result<Vec<AiActivityLogEntry>, DomainError> {
    let teams = caller_teams(state, props, project_id).await;
    let mut readable = Vec::new();
    for log in state
        .incidents_store
        .list_ai_activity_logs(project_id)
        .await?
    {
        if !ai_subject_read_access(&log.subject_kind).is_held(props, project_id) {
            continue;
        }
        let privacy = if log.subject_kind == "incident" {
            state
                .incidents_store
                .get_incident(&log.subject_id)
                .await?
                .filter(|i| i.project_id.eq_ignore_ascii_case(project_id))
                .map(|i| i.privacy)
        } else {
            state
                .incidents_store
                .get_alert(&log.subject_id)
                .await?
                .filter(|a| a.project_id.eq_ignore_ascii_case(project_id))
                .map(|a| a.privacy)
        };
        if privacy
            .is_some_and(|privacy| can_access_related_record(&privacy, project_id, props, &teams))
        {
            readable.push(log);
        }
    }
    Ok(readable)
}

async fn ai_activity_incident_logs(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    ai_activity_logs(state, headers, body, "incident").await
}

async fn ai_activity_alert_logs(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    ai_activity_logs(state, headers, body, "alert").await
}

async fn ai_activity_logs(
    state: Arc<IncidentsDomainState>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
    subject_kind: &str,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    // `IncidentAlertAiLogsReader.assertCanReadSubjects`.
    ai_subject_read_access(subject_kind).assert_held(&props, &project_id, "read")?;

    // `parseLogsRequest` reads it with JavaScript's `new Date(text)`; it is read here as
    // RFC 3339 (what `Date.toISOString` writes), so a form only JavaScript reads - a date
    // alone, a date in words - is refused.
    let before: Option<DateTime<Utc>> = match body_map.get("before") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => Some(
            DateTime::parse_from_rfc3339(s)
                .map(|dt| dt.with_timezone(&Utc))
                .map_err(|_| DomainError::BadData("before must be an ISO date.".to_string()))?,
        ),
        Some(_) => {
            return Err(DomainError::BadData(
                "before must be an ISO date.".to_string(),
            ))
        }
    };

    let kinds: Option<Vec<String>> = match body_map.get("kinds") {
        None | Some(Value::Null) => None,
        Some(Value::Array(arr)) => {
            let mut parsed = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(k) = item.as_str().filter(|k| AI_LOG_KINDS.contains(k)) else {
                    return Err(DomainError::BadData(format!(
                        "kinds must be a list of: {}.",
                        AI_LOG_KINDS.join(", ")
                    )));
                };
                parsed.push(k.to_string());
            }
            Some(parsed)
        }
        Some(_) => {
            return Err(DomainError::BadData(format!(
                "kinds must be a list of: {}.",
                AI_LOG_KINDS.join(", ")
            )));
        }
    };

    let logs: Vec<_> = readable_ai_logs(&state, &props, &project_id)
        .await?
        .into_iter()
        .filter(|l| {
            l.subject_kind == subject_kind
                && before.is_none_or(|b| l.created_at < b)
                && kinds.as_ref().is_none_or(|ks| ks.contains(&l.kind))
        })
        .collect();

    Ok(json_no_cache(&json!({
        "subjectKind": subject_kind,
        "logs": logs,
    })))
}

async fn ai_activity_incident_insights(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    ai_activity_insights(state, headers, "incident").await
}

async fn ai_activity_alert_insights(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    ai_activity_insights(state, headers, "alert").await
}

async fn ai_activity_insights(
    state: Arc<IncidentsDomainState>,
    headers: HeaderMap,
    subject_kind: &str,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    // `IncidentAlertAiInsightsReader` asks `assertCanReadSubjects` too.
    ai_subject_read_access(subject_kind).assert_held(&props, &project_id, "read")?;

    let cutoff = state.clock.now() - Duration::days(30);
    let logs: Vec<_> = readable_ai_logs(&state, &props, &project_id)
        .await?
        .into_iter()
        .filter(|l| l.subject_kind == subject_kind && l.created_at >= cutoff)
        .collect();

    let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();
    for log in &logs {
        *by_kind.entry(log.kind.clone()).or_insert(0) += 1;
    }

    Ok(json_no_cache(&json!({
        "subjectKind": subject_kind,
        "windowDays": 30,
        "totalCount": logs.len(),
        "countsByKind": by_kind,
    })))
}

async fn ai_activity_outcomes(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let logs = readable_ai_logs(&state, &props, &project_id).await?;

    let mut by_outcome: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_model: BTreeMap<String, usize> = BTreeMap::new();
    for log in &logs {
        *by_outcome.entry(log.outcome.clone()).or_insert(0) += 1;
        *by_model.entry(log.model.clone()).or_insert(0) += 1;
    }

    Ok(json_no_cache(&json!({
        "totalCount": logs.len(),
        "byOutcome": by_outcome,
        "byModel": by_model,
    })))
}

async fn ai_activity_outcomes_records(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;

    let part = body_map
        .get("part")
        .and_then(Value::as_str)
        .filter(|p| AI_OUTCOMES_PARTS.contains(p))
        .ok_or_else(|| {
            DomainError::BadData(format!(
                "The part must be one of: {}.",
                AI_OUTCOMES_PARTS.join(", ")
            ))
        })?;

    // `isAiOutcomesPartOutcome`: one of the outcomes the part counts.
    let part_outcomes: &[&str] = AI_OUTCOMES_PART_OUTCOMES
        .iter()
        .find(|(name, _)| *name == part)
        .map_or(&[], |(_, outcomes)| outcomes);
    let outcome = body_map
        .get("outcome")
        .and_then(Value::as_str)
        .filter(|o| part_outcomes.contains(o))
        .ok_or_else(|| {
            DomainError::BadData(format!(
                "The outcome must be one of the outcomes of {part}, as the page counts them."
            ))
        })?;

    // Read as RFC 3339, where `parseRecordsRequest` reads JavaScript's `new Date(text)` (see
    // `before` in `ai_activity_logs`).
    let window_end: Option<DateTime<Utc>> = match body_map.get("windowEnd") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => Some(
            DateTime::parse_from_rfc3339(s)
                .map(|dt| dt.with_timezone(&Utc))
                .map_err(|_| {
                    DomainError::BadData("The windowEnd field must be an ISO date.".to_string())
                })?,
        ),
        Some(_) => {
            return Err(DomainError::BadData(
                "The windowEnd field must be an ISO date.".to_string(),
            ));
        }
    };

    let skip: usize = match body_map.get("skip") {
        None | Some(Value::Null) => 0,
        Some(v) => {
            // A JavaScript whole number (`Number.isInteger`): `10.0` is one.
            let n = v
                .as_f64()
                .filter(|n| n.fract() == 0.0 && (0.0..=AI_OUTCOMES_SCAN_LIMIT as f64).contains(n))
                .ok_or_else(|| {
                    DomainError::BadData(format!(
                        "The skip field must be a whole number from 0 to {AI_OUTCOMES_SCAN_LIMIT}."
                    ))
                })?;
            n as usize
        }
    };

    let records: Vec<_> = readable_ai_logs(&state, &props, &project_id)
        .await?
        .into_iter()
        .filter(|l| l.outcome == outcome && window_end.is_none_or(|we| l.created_at <= we))
        .skip(skip)
        .take(50)
        .collect();

    Ok(json_no_cache(&json!({
        "part": part,
        "outcome": outcome,
        "records": records,
    })))
}
