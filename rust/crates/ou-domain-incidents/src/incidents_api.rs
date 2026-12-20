//! Wave 3 HTTP API routes (`#13741`):
//! `IncidentAPI`, `IncidentEpisodeAPI`, `IncidentEpisodeMemberAPI`, `AlertAPI`,
//! `AlertEpisodeMemberAPI`, note attachment routes, `PublicNoteApprovalRoutes`,
//! `IncidentPostmortemActionItemAPI`, `IncidentVideoCallAPI`, `AffectedResourceSearchAPI`,
//! `WhoIsToldAPI`, `WhoWasToldAPI`, and `IncidentAlertAiActivityAPI`.

use crate::ai_activity::{
    build_insights_response, build_logs_response, build_outcomes_records_response,
    build_outcomes_response, AiActivityAccess, ReadableSubject, AI_INSIGHTS_WINDOW_DAYS,
    AI_OUTCOMES_RECORDS_PAGE_SIZE,
};
use crate::ai_outcomes_data_security::{
    DataSecurityOutcomeRows, DataSecurityPart, DataSecurityReads, CANNOT_READ_PART_MESSAGE,
};
use crate::call_transcripts::providers::TranscriptRead;
use crate::call_transcripts::reading::ReadingStart;
use crate::call_transcripts::{
    text as transcript_text, CallTranscripts, TranscriptToSave, PROVIDER_SOURCE, UPLOAD_SOURCE,
};
use crate::escalation::{OnCallDutyPolicyStatus, TriggeredRecordKind};
use crate::fire_drill::{build_who_is_told_from_monitor, MonitorWhoIsToldContext, WhoIsToldResult};
use crate::owner_rule_preview::{
    assert_caller_may_preview, build_owner_rule_preview, parse_draft, OwnerRulePreviewEvent,
};
use crate::postmortem::{
    find_project_attachment, PUBLIC_NOTE_APPROVAL_SUMMARY_LIMIT, PUBLIC_NOTE_DECIDER_NOT_A_PERSON,
};
use crate::record_access::{build_record_access, parse_record_id, RecordAccessKind};
use crate::schedule_math::UserOverrideRecord;
use crate::state::{
    apply_no_cache_headers, assert_authenticated_project_member,
    assert_authenticated_project_principal, assert_authenticated_user, assert_credential_can_write,
    assert_credentials_present, assert_tenant_scoped, authenticate_http, holds_any_permission,
    json_no_cache, parse_uuid, AffectedResourceEntry, AiActivityLogEntry, CallSummaryStatus,
    DomainError, DraftKind, DraftRequest, EpisodeKind, EpisodeMemberRecord,
    IncidentVideoCallRecord, IncidentsDomainState, MonitorSummary, NoteAudience, NoteKind,
    OnCallPolicyRecord, OnCallRuleKind, PostmortemActionItemRecord, PrivacyScope,
    ProviderTranscriptResult, RootCauseSuggestionStatus, StateTimelineRecordKind, WhoWasToldEntry,
};
use crate::state_timeline::can_access_related_record;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use ou_base_api::wire_response::encode_row_for_wire;
use ou_db_pg::rbac::RbacEngine;
use ou_db_pg::table_permission::{missing_permission_refusal, ModelPermissions, TitledPermission};
use ou_db_pg::{
    find_table, DatabaseRequestType, DbError, FindBy, InteractionProps, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_schema_ir::{table_permissions as ir_table_permissions, TablePermissionsDescriptor};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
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
        // ScheduledMaintenanceAPI
        .route(
            "/scheduled-maintenance/generate-note-from-ai/{scheduledMaintenanceId}",
            post(generate_scheduled_maintenance_note_from_ai),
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

    // RecordAccessRoute, under each record's API: answered while the record's product is off,
    // as a read is.
    for kind in RecordAccessKind::ALL {
        r = r.route(
            &format!("{}/record-access/{{recordId}}", kind.api_path()),
            get(move |state, headers, path| get_record_access(state, headers, path, kind)),
        );
    }
    // OwnerRulePreviewRoute, under each event's API: it only reads.
    for event in OwnerRulePreviewEvent::ALL {
        r = r.route(
            &format!("{}/owner-rule-preview", event.api_path()),
            post(move |state, headers, body| post_owner_rule_preview(state, headers, body, event)),
        );
    }

    r.with_state(state)
}

/// `Response.setNoCacheHeaders`, on a JSON answer that is never kept.
fn json_never_kept(value: &Value) -> Response {
    let mut response = (StatusCode::OK, Json(value)).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
    response
}

/// `GET /<record>/record-access/:recordId` (`RecordAccessRoute`): what the reader may do on one
/// incident, alert, episode or maintenance event and on its parts, each operation allowed or
/// refused with why. Behind the session guards: a request with no session is answered 401, so
/// an idle tab refreshes it rather than showing an error. The project is the request's tenant;
/// a project API key is admitted like a member, its permissions deciding. A record the caller
/// may not read is answered as missing, as its own GET answers it.
async fn get_record_access(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(record_id_raw): Path<String>,
    kind: RecordAccessKind,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    assert_credentials_present(&props)?;
    assert_tenant_scoped(&props)?;
    let (record_id, record_id_text) = parse_record_id(&record_id_raw)?;
    let service = state.record_service().ok_or_else(|| {
        DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string())
    })?;
    let answer = build_record_access(&service, kind, record_id, &record_id_text, &props).await?;
    Ok(json_never_kept(&answer))
}

/// `POST /<event>/owner-rule-preview` (`OwnerRulePreviewRoute`): which owner rules would run for
/// an incident, alert or episode being created, and whom they would add. A POST because the
/// event being created travels in the body. Behind the same guards as the record access route;
/// a project API key has no creator.
async fn post_owner_rule_preview(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
    event: OwnerRulePreviewEvent,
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
    assert_credentials_present(&props)?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_caller_may_preview(&props, &project_id, event)?;
    let draft = parse_draft(&body_map, event)?;
    let project_uuid = Uuid::parse_str(&project_id).map_err(|_| {
        DomainError::BadData(
            "Project ID is required. Please pass the project ID in the 'tenantid' header."
                .to_string(),
        )
    })?;
    let pool = state.incidents_store.pg_pool().ok_or_else(|| {
        DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string())
    })?;
    let answer = build_owner_rule_preview(pool, event, project_uuid, &props, &draft).await?;
    Ok(json_never_kept(&answer))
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

/// One table's permissions for one operation, derived from the canonical Schema IR
/// (`ou_schema_ir::table_permissions` / `ou_db_pg::table_permission::ModelPermissions::from_ir`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct TableAccess {
    /// The model's Schema IR permissions.
    pub(crate) model: ModelPermissions,
    /// The operation (`Create`, `Read`, `Update`, `Delete`).
    pub(crate) op: DatabaseRequestType,
}

impl TableAccess {
    /// Builds a `TableAccess` from a compile-time `ou_schema_ir::table_permissions` descriptor.
    pub(crate) const fn from_ir(ir: TablePermissionsDescriptor, op: DatabaseRequestType) -> Self {
        Self {
            model: ModelPermissions::from_ir(ir),
            op,
        }
    }

    /// The records as a refusal names them (`PermissionRefusalUtil.getRecordsInSentence`).
    pub(crate) const fn records(&self) -> &'static str {
        self.model.records
    }

    /// `(Permission, title)` pairs, any one of which allows the operation.
    pub(crate) const fn permissions(&self) -> &'static [TitledPermission] {
        self.model.permissions(self.op)
    }

    /// Permission names for this operation (without the operational-resource wildcard).
    pub(crate) fn names(&self) -> Vec<&'static str> {
        self.model.names(self.op)
    }

    /// Whether the caller holds one of the permissions in `project_id` (or the model's
    /// `*AllOperationalResources` wildcard when applicable and unblocked).
    pub(crate) fn is_held(&self, props: &InteractionProps, project_id: &str) -> bool {
        if props.is_root || props.is_master_admin {
            return true;
        }
        let names = self.names();
        // A table-level unlabelled block on any of the model's own permissions refuses all.
        let tenant = props
            .user_tenant_access_permission
            .iter()
            .find_map(|(k, p)| k.eq_ignore_ascii_case(project_id).then_some(p));
        let rows = tenant.map_or(&[][..], |p| p.permissions.as_slice());
        if rows.iter().any(|r| {
            r.is_block_permission
                && r.label_ids.is_empty()
                && names.contains(&r.permission.as_str())
        }) {
            return false;
        }
        if holds_any_permission(props, project_id, &names) {
            return true;
        }
        if let Some(wildcard) = self.model.wildcard(self.op) {
            return holds_any_permission(props, project_id, &[wildcard]);
        }
        false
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
        Err(DomainError::NotAuthorized(missing_permission_refusal(
            operation,
            self.records(),
            self.permissions(),
            None,
        )))
    }
}

/// `Incident` read permissions.
pub(crate) const INCIDENT_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::INCIDENT, DatabaseRequestType::Read);

/// `IncidentVideoCall` read permissions.
pub(crate) const INCIDENT_VIDEO_CALL_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_VIDEO_CALL,
    DatabaseRequestType::Read,
);

/// `Monitor` read permissions.
pub(crate) const MONITOR_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::MONITOR, DatabaseRequestType::Read);

/// `Monitor` create permissions.
pub(crate) const MONITOR_CREATE: TableAccess =
    TableAccess::from_ir(ir_table_permissions::MONITOR, DatabaseRequestType::Create);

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
pub(crate) const MONITOR_GROUP_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::MONITOR_GROUP,
    DatabaseRequestType::Read,
);

/// `Alert` read permissions.
pub(crate) const ALERT_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::ALERT, DatabaseRequestType::Read);

/// `IncidentPublicNote` read permissions.
pub(crate) const INCIDENT_PUBLIC_NOTE_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_PUBLIC_NOTE,
    DatabaseRequestType::Read,
);

/// `IncidentInternalNote` read permissions.
pub(crate) const INCIDENT_INTERNAL_NOTE_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_INTERNAL_NOTE,
    DatabaseRequestType::Read,
);

/// `IncidentEpisodePublicNote` read permissions.
pub(crate) const INCIDENT_EPISODE_PUBLIC_NOTE_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_EPISODE_PUBLIC_NOTE,
    DatabaseRequestType::Read,
);

/// `ScheduledMaintenancePublicNote` read permissions.
pub(crate) const SCHEDULED_MAINTENANCE_PUBLIC_NOTE_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::SCHEDULED_MAINTENANCE_PUBLIC_NOTE,
    DatabaseRequestType::Read,
);

/// `IncidentPublicNote` update permissions.
pub(crate) const INCIDENT_PUBLIC_NOTE_UPDATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_PUBLIC_NOTE,
    DatabaseRequestType::Update,
);

/// `IncidentEpisodePublicNote` update permissions.
pub(crate) const INCIDENT_EPISODE_PUBLIC_NOTE_UPDATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_EPISODE_PUBLIC_NOTE,
    DatabaseRequestType::Update,
);

/// `ScheduledMaintenancePublicNote` update permissions.
pub(crate) const SCHEDULED_MAINTENANCE_PUBLIC_NOTE_UPDATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::SCHEDULED_MAINTENANCE_PUBLIC_NOTE,
    DatabaseRequestType::Update,
);

/// `AlertInternalNote` read permissions.
pub(crate) const ALERT_INTERNAL_NOTE_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ALERT_INTERNAL_NOTE,
    DatabaseRequestType::Read,
);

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
pub(crate) const INCIDENT_EPISODE_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_EPISODE,
    DatabaseRequestType::Read,
);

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
    let draft = state
        .ai_provider
        .generate_draft(&DraftRequest {
            project_id,
            kind: DraftKind::IncidentPostmortem,
            record_id: incident_id,
            record_title: incident.title,
            template: template_in(&body_map),
            reader: props,
            llm_provider_id: None,
        })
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

    let audience = note_audience_in(&body_map)?;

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
    let note = state
        .ai_provider
        .generate_draft(&DraftRequest {
            project_id,
            kind: DraftKind::IncidentNote(audience),
            record_id: incident_id,
            record_title: incident.title,
            template: template_in(&body_map),
            reader: props,
            llm_provider_id: None,
        })
        .await?;

    Ok(json_no_cache(&json!({ "note": note })))
}

/// The template the Dashboard sent (`template`), as text.
fn template_in(body_map: &Map<String, Value>) -> Option<String> {
    body_map
        .get("template")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// The note type the Dashboard sent, as Node reads it: `(noteType as string) || "internal"`.
/// Every value JavaScript counts as false means no type was sent, and any other value that
/// is not "public" or "internal" is refused.
fn note_audience_in(body_map: &Map<String, Value>) -> Result<NoteAudience, DomainError> {
    let note_type = match body_map.get("noteType") {
        None | Some(Value::Null | Value::Bool(false)) => "internal",
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => "internal",
        Some(Value::String(s)) if s.is_empty() => "internal",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => "",
    };
    match note_type {
        "public" => Ok(NoteAudience::Public),
        "internal" => Ok(NoteAudience::Internal),
        _ => Err(DomainError::BadData(
            "Note type must be 'public' or 'internal'".to_string(),
        )),
    }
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
    let (has_monitors, is_scoped, is_hidden_from_status_pages);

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
        has_monitors = !incident.monitor_ids.is_empty();
        is_scoped = !incident.status_page_ids.is_empty();
        is_hidden_from_status_pages =
            incident.privacy.is_private || !incident.is_visible_on_status_page;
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
        has_monitors = !monitor_ids.is_empty();
        is_scoped = !status_page_ids.is_empty();
        is_hidden_from_status_pages = false;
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
                "subscriberCounts": {
                    "email": if page.enable_notifications { page.email_subscriber_count } else { 0 },
                    "sms": if page.enable_notifications { page.sms_subscriber_count } else { 0 },
                    "webhook": if page.enable_notifications { page.webhook_subscriber_count } else { 0 },
                },
            }));
        }
    }

    Ok(json_no_cache(&json!({
        "hasMonitors": has_monitors,
        "isScoped": is_scoped,
        "isHiddenFromStatusPages": is_hidden_from_status_pages,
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

const ACTIVE_INCIDENTS_STATE_FILTER_MESSAGE: &str = "This list reads incidents that are not resolved yet. Filter it by the IDs of incident states, one ID or a list of IDs (Includes), or leave currentIncidentStateId out.";

fn map_pg_db_error(err: DbError) -> DomainError {
    match err {
        DbError::BadData(msg)
        | DbError::ReauthenticationRequired { message: msg, .. }
        | DbError::NameTaken { message: msg, .. }
        | DbError::ValueTaken { message: msg, .. }
        | DbError::Conflict(msg) => DomainError::BadData(msg),
        DbError::NotAuthenticated(msg) => DomainError::NotAuthenticated(msg),
        DbError::NotAuthorized(msg)
        | DbError::Forbidden(msg)
        | DbError::PaymentRequired(msg)
        | DbError::SsoRequired(msg) => DomainError::NotAuthorized(msg),
        DbError::NotFound(msg) | DbError::TenantNotFound(msg) => DomainError::NotFound(msg),
        DbError::TooManyRequests(msg)
        | DbError::Database(msg)
        | DbError::ServiceUnavailable(msg)
        | DbError::QueryTimeout(msg) => DomainError::Internal(msg),
    }
}

fn parse_active_incident_states_asked(
    value: Option<&Value>,
) -> Result<Option<HashSet<String>>, DomainError> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let read_one_uuid = |item: &Value| -> Result<String, DomainError> {
        let text = match item {
            Value::String(s) => s.as_str(),
            Value::Object(obj) if obj.get("_type").and_then(Value::as_str) == Some("ObjectID") => {
                obj.get("value").and_then(Value::as_str).ok_or_else(|| {
                    DomainError::BadData(ACTIVE_INCIDENTS_STATE_FILTER_MESSAGE.to_string())
                })?
            }
            _ => {
                return Err(DomainError::BadData(
                    ACTIVE_INCIDENTS_STATE_FILTER_MESSAGE.to_string(),
                ));
            }
        };
        parse_uuid(text, ACTIVE_INCIDENTS_STATE_FILTER_MESSAGE)
    };

    let mut asked = HashSet::new();
    if let Some(obj) = raw.as_object() {
        if obj.get("_type").and_then(Value::as_str) == Some("Includes") {
            let Some(arr) = obj.get("value").and_then(Value::as_array) else {
                return Err(DomainError::BadData(
                    ACTIVE_INCIDENTS_STATE_FILTER_MESSAGE.to_string(),
                ));
            };
            for item in arr {
                asked.insert(read_one_uuid(item)?.to_ascii_lowercase());
            }
            return Ok(Some(asked));
        }
    }
    asked.insert(read_one_uuid(raw)?.to_ascii_lowercase());
    Ok(Some(asked))
}

async fn resolve_active_incident_project_ids(
    props: &InteractionProps,
) -> Result<Vec<String>, DomainError> {
    assert_credentials_present(props)?;
    match props.tenant_id {
        Some(_) if !props.is_multi_tenant_request => {
            let project_id = assert_tenant_scoped(props)?;
            INCIDENT_READ.assert_held(props, &project_id, "read")?;
            Ok(vec![project_id])
        }
        _ => incident_readable_member_projects(props),
    }
}

async fn unresolved_incident_state_ids_for_projects(
    state: &IncidentsDomainState,
    project_ids: &[String],
) -> Result<Vec<String>, DomainError> {
    let mut all_ids: Vec<String> = Vec::new();
    for pid in project_ids {
        let states = state
            .incidents_store
            .list_states(pid, StateTimelineRecordKind::Incident)
            .await?;
        let resolved_min_order = states
            .iter()
            .filter(|s| s.is_resolved_state)
            .filter_map(|s| s.order)
            .min();
        for s in states {
            let is_resolved = s.is_resolved_state
                || resolved_min_order
                    .is_some_and(|min_ord| s.order.is_some_and(|ord| ord >= min_ord));
            if !is_resolved {
                all_ids.push(s.id.to_ascii_lowercase());
            }
        }
    }
    Ok(all_ids)
}

fn parse_bool_flag(query: &HashMap<String, String>, body: &Map<String, Value>, key: &str) -> bool {
    if let Some(raw) = query.get(key) {
        if raw.eq_ignore_ascii_case("true") || raw == "1" {
            return true;
        }
    }
    matches!(body.get(key), Some(Value::Bool(true)))
}

fn parse_count_up_to(
    query: &HashMap<String, String>,
    body: &Map<String, Value>,
) -> Result<Option<u64>, DomainError> {
    let raw = query
        .get("countUpTo")
        .filter(|s| !s.is_empty())
        .and_then(|s| js_parse_int(s))
        .or_else(|| match body.get("countUpTo") {
            Some(Value::Number(n)) => js_parse_int(&n.to_string()),
            Some(Value::String(s)) => js_parse_int(s),
            _ => None,
        });
    let Some(n) = raw else {
        return Ok(None);
    };
    if n < 0 {
        return Err(DomainError::BadData(
            "positiveNumber cannot be less than 0".to_string(),
        ));
    }
    Ok(Some(n as u64))
}

fn active_incidents_pg_service(pool: &sqlx::PgPool, state: &IncidentsDomainState) -> PgService {
    let config = PgServiceConfig {
        encryption_secret: state.encryption_secret.clone(),
        ..PgServiceConfig::default()
    };
    PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config)
}

fn active_incidents_effective_props(props: &InteractionProps) -> InteractionProps {
    let mut out = props.clone();
    if out.tenant_id.is_none() {
        out.is_multi_tenant_request = true;
    }
    out
}

async fn narrow_active_incidents_query(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    caller_query: Map<String, Value>,
) -> Result<Map<String, Value>, DomainError> {
    let project_ids = resolve_active_incident_project_ids(props).await?;
    let states_asked =
        parse_active_incident_states_asked(caller_query.get("currentIncidentStateId"))?;
    let mut state_ids = unresolved_incident_state_ids_for_projects(state, &project_ids).await?;
    if let Some(asked) = states_asked {
        state_ids.retain(|id| asked.contains(&id.to_ascii_lowercase()));
    }
    let mut narrowed = caller_query;
    narrowed.insert(
        "currentIncidentStateId".to_string(),
        json!({
            "_type": "Includes",
            "value": state_ids,
        }),
    );
    Ok(narrowed)
}

/// Fallback for the in-memory reference store (unit tests without PostgreSQL):
/// applies unresolved state filtering, caller `currentIncidentStateId` and
/// `currentIncidentState.isCreatedState` ("Not acknowledged") filters, `sort`,
/// and emits wire-shaped objects carrying `_id` (plus `currentIncidentState` / `incidentSeverity`
/// when selected).
async fn collect_active_incidents_in_memory(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    caller_query: &Map<String, Value>,
    caller_sort: Option<&Map<String, Value>>,
    caller_select: Option<&Map<String, Value>>,
) -> Result<Vec<Value>, DomainError> {
    let project_ids = resolve_active_incident_project_ids(props).await?;
    let states_asked =
        parse_active_incident_states_asked(caller_query.get("currentIncidentStateId"))?;
    let created_state_only = caller_query
        .get("currentIncidentState")
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("isCreatedState"))
        == Some(&Value::Bool(true));

    let mut matched: Vec<(
        crate::state::IncidentRecord,
        Option<crate::state::StateDefinition>,
    )> = Vec::new();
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
        let mut state_by_id: HashMap<String, crate::state::StateDefinition> = HashMap::new();
        let mut unresolved_ids: HashSet<String> = HashSet::new();
        for s in states {
            let lower = s.id.to_ascii_lowercase();
            let is_resolved = s.is_resolved_state
                || resolved_min_order
                    .is_some_and(|min_ord| s.order.is_some_and(|ord| ord >= min_ord));
            if !is_resolved {
                unresolved_ids.insert(lower.clone());
            }
            state_by_id.insert(lower, s);
        }

        let teams = caller_teams(state, props, &pid).await;
        for inc in state.incidents_store.list_incidents(&pid).await? {
            let state_key = inc.current_incident_state_id.to_ascii_lowercase();
            if !unresolved_ids.contains(&state_key) {
                continue;
            }
            if let Some(ref asked) = states_asked {
                if !asked.contains(&state_key) {
                    continue;
                }
            }
            let st = state_by_id.get(&state_key).cloned();
            if created_state_only && !st.as_ref().is_some_and(|s| s.is_created_state) {
                continue;
            }
            if !can_access_related_record(&inc.privacy, &pid, props, &teams) {
                continue;
            }
            matched.push((inc, st));
        }
    }

    let asc_created = caller_sort
        .and_then(|s| s.get("createdAt"))
        .and_then(Value::as_str)
        .is_some_and(|dir| dir.eq_ignore_ascii_case("ASC"));
    if asc_created {
        matched.sort_by(|a, b| {
            a.0.created_at
                .cmp(&b.0.created_at)
                .then(a.0.id.cmp(&b.0.id))
        });
    } else {
        matched.sort_by(|a, b| {
            b.0.created_at
                .cmp(&a.0.created_at)
                .then(a.0.id.cmp(&b.0.id))
        });
    }

    let select_state = caller_select
        .and_then(|s| s.get("currentIncidentState"))
        .is_some();
    let rows = matched
        .into_iter()
        .map(|(inc, st)| {
            let mut obj = Map::new();
            obj.insert("_id".to_string(), json!(inc.id));
            obj.insert("projectId".to_string(), json!(inc.project_id));
            obj.insert("title".to_string(), json!(inc.title));
            obj.insert("incidentNumber".to_string(), json!(inc.incident_number));
            obj.insert(
                "incidentNumberWithPrefix".to_string(),
                json!(inc.incident_number_with_prefix),
            );
            obj.insert(
                "currentIncidentStateId".to_string(),
                json!(inc.current_incident_state_id),
            );
            obj.insert(
                "incidentSeverityId".to_string(),
                json!(inc.incident_severity_id),
            );
            obj.insert("isPrivate".to_string(), json!(inc.privacy.is_private));
            obj.insert(
                "createdAt".to_string(),
                json!({ "_type": "DateTime", "value": inc.created_at.to_rfc3339() }),
            );
            if select_state {
                if let Some(s) = st {
                    obj.insert(
                        "currentIncidentState".to_string(),
                        json!({
                            "_id": s.id,
                            "name": s.name,
                            "isCreatedState": s.is_created_state,
                            "isAcknowledgedState": s.is_acknowledged_state,
                            "isResolvedState": s.is_resolved_state,
                        }),
                    );
                }
            }
            Value::Object(obj)
        })
        .collect();
    Ok(rows)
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
    let count_up_to = parse_count_up_to(&query, &body_map)?;
    let count_cap = count_up_to.map(|c| c.max((skip as u64).saturating_add(limit as u64)));
    let skip_count = parse_bool_flag(&query, &body_map, "skipCount");
    let readable_only = parse_bool_flag(&query, &body_map, "readableColumnsOnly");

    let caller_query = body_map
        .get("query")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut select = body_map.get("select").and_then(Value::as_object).cloned();
    let sort = body_map
        .get("sort")
        .and_then(Value::as_object)
        .cloned()
        .or_else(|| {
            let mut default_sort = Map::new();
            default_sort.insert("createdAt".to_string(), json!("DESC"));
            Some(default_sort)
        });

    if let Some(pool) = state.incidents_store.pg_pool() {
        let narrowed = narrow_active_incidents_query(&state, &props, caller_query).await?;
        let effective_props = active_incidents_effective_props(&props);
        let incident_table = find_table("Incident")
            .ok_or_else(|| DomainError::Internal("Incident table metadata missing".to_string()))?;
        let service = active_incidents_pg_service(pool, &state);

        if readable_only {
            if let Some(ref sel) = select {
                select = Some(service.rbac().without_unreadable_columns(
                    incident_table,
                    sel,
                    &effective_props,
                ));
            }
        }

        let mut find_by = FindBy::new(narrowed.clone(), effective_props.clone());
        find_by.select = select;
        find_by.sort = sort;
        find_by.skip = skip as u64;
        find_by.limit = limit as u32;

        let (list_res, count_res) = if skip_count {
            let lr = service.find_with(incident_table, find_by).await;
            (
                lr,
                Ok(ou_db_pg::CountResult {
                    count: 0,
                    is_capped: false,
                }),
            )
        } else {
            tokio::join!(
                service.find_with(incident_table, find_by),
                service.count_by(incident_table, narrowed, count_cap, &effective_props, false)
            )
        };

        let list = list_res.map_err(map_pg_db_error)?;
        let count = count_res.map_err(map_pg_db_error)?;
        let wire_rows: Vec<Value> = list
            .rows
            .into_iter()
            .map(|row| Value::Object(encode_row_for_wire(incident_table, row)))
            .collect();

        let mut envelope = json!({
            "data": wire_rows,
            "count": count.count,
            "skip": skip,
            "limit": limit,
        });
        if count.is_capped {
            if let Some(obj) = envelope.as_object_mut() {
                obj.insert("isCountCapped".to_string(), json!(true));
            }
        }
        return Ok(json_no_cache(&envelope));
    }

    let active = collect_active_incidents_in_memory(
        &state,
        &props,
        &caller_query,
        sort.as_ref(),
        select.as_ref(),
    )
    .await?;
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
        Some(body_map.clone()),
    )
    .await?;
    let caller_query = body_map
        .get("query")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    if let Some(pool) = state.incidents_store.pg_pool() {
        let narrowed = narrow_active_incidents_query(&state, &props, caller_query).await?;
        let effective_props = active_incidents_effective_props(&props);
        let incident_table = find_table("Incident")
            .ok_or_else(|| DomainError::Internal("Incident table metadata missing".to_string()))?;
        let service = active_incidents_pg_service(pool, &state);
        let count = service
            .count_by(incident_table, narrowed, None, &effective_props, false)
            .await
            .map_err(map_pg_db_error)?;
        return Ok(json_no_cache(&json!({ "count": count.count })));
    }

    let active =
        collect_active_incidents_in_memory(&state, &props, &caller_query, None, None).await?;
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
    let draft = state
        .ai_provider
        .generate_draft(&DraftRequest {
            project_id,
            kind: DraftKind::EpisodePostmortem,
            record_id: episode_id,
            record_title: episode.title,
            template: template_in(&body_map),
            reader: props,
            llm_provider_id: None,
        })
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
    create_access: TableAccess::from_ir(
        ir_table_permissions::INCIDENT_EPISODE_MEMBER,
        DatabaseRequestType::Create,
    ),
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
    create_access: TableAccess::from_ir(
        ir_table_permissions::ALERT_EPISODE_MEMBER,
        DatabaseRequestType::Create,
    ),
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

    if !added.is_empty() {
        if let (Some(pool), Ok(proj_uuid), Ok(ep_uuid)) = (
            state.incidents_store.pg_pool(),
            Uuid::parse_str(&project_id),
            Uuid::parse_str(&episode_id),
        ) {
            let is_incident = kind == EpisodeKind::Incident;
            for rec_id in &added {
                if let Ok(rec_uuid) = Uuid::parse_str(rec_id) {
                    if let Err(err) = crate::hooks::sync_episode_after_member_change(
                        pool,
                        is_incident,
                        proj_uuid,
                        ep_uuid,
                        Some(rec_uuid),
                        true,
                    )
                    .await
                    {
                        tracing::error!(
                            episode_id = %ep_uuid,
                            record_id = %rec_uuid,
                            error = %err,
                            "Failed syncing episode severity/templates after add-members API call"
                        );
                    }
                    if let Some(actor_uuid) = props
                        .user_id
                        .as_deref()
                        .and_then(|s| Uuid::parse_str(s).ok())
                    {
                        let (member_table, ep_col, rec_col) = if is_incident {
                            ("IncidentEpisodeMember", "incidentEpisodeId", "incidentId")
                        } else {
                            ("AlertEpisodeMember", "alertEpisodeId", "alertId")
                        };
                        if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(format!(
                            r#"UPDATE "{member_table}"
                               SET "addedByUserId" = COALESCE("addedByUserId", $3),
                                   "createdByUserId" = COALESCE("createdByUserId", $3)
                               WHERE "{ep_col}" = $1 AND "{rec_col}" = $2 AND "deletedAt" IS NULL"#
                        )))
                        .bind(ep_uuid)
                        .bind(rec_uuid)
                        .bind(actor_uuid)
                        .execute(pool)
                        .await
                        {
                            tracing::warn!(
                                episode_id = %ep_uuid,
                                record_id = %rec_uuid,
                                error = %err,
                                "Failed stamping addedByUserId on episode member"
                            );
                        }
                    }
                }
            }
        }
        let member_type = match kind {
            EpisodeKind::Incident => "Incident",
            EpisodeKind::Alert => "Alert",
        };
        crate::hooks::enqueue_episode_members_added_post(
            state.incidents_store.pg_pool(),
            &project_id,
            member_type,
            &episode_id,
            &added,
            props.user_id.as_deref(),
        )
        .await;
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
    let note = state
        .ai_provider
        .generate_draft(&DraftRequest {
            project_id,
            kind: DraftKind::AlertNote,
            record_id: alert_id,
            record_title: alert.title,
            template: template_in(&body_map),
            reader: props,
            llm_provider_id: None,
        })
        .await?;

    Ok(json_no_cache(&json!({ "note": note })))
}

/// `ScheduledMaintenanceAPI.generateNoteFromAI`: a public or internal note of a scheduled
/// maintenance event, drafted by OneUptime AI from the event, its state timeline and its notes,
/// for whoever may write one.
async fn generate_scheduled_maintenance_note_from_ai(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(scheduled_maintenance_id_raw): Path<String>,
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
    require_credentials_while_on(&state, &props, "ScheduledMaintenance").await?;
    let scheduled_maintenance_id = parse_uuid(
        &scheduled_maintenance_id_raw,
        "Invalid Scheduled Maintenance ID",
    )?;
    let project_id = assert_tenant_scoped(&props)?;

    if !holds_any_permission(
        &props,
        &project_id,
        &[
            "ProjectOwner",
            "ProjectAdmin",
            "EditProjectScheduledMaintenance",
            "CreateScheduledMaintenanceInternalNote",
            "CreateScheduledMaintenancePublicNote",
        ],
    ) {
        return Err(DomainError::BadData(
            "You do not have permission to generate notes for this scheduled maintenance."
                .to_string(),
        ));
    }

    let audience = note_audience_in(&body_map)?;

    // `findOneById` with the caller's props: their permissions, labels and ownership.
    let not_found = || DomainError::NotFound("Scheduled Maintenance not found".to_string());
    let pool = state.incidents_store.pg_pool().ok_or_else(not_found)?;
    let table = find_table("ScheduledMaintenance").ok_or_else(|| {
        DomainError::Internal("ScheduledMaintenance table metadata missing".to_string())
    })?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(scheduled_maintenance_id));
    let mut select = Map::new();
    select.insert("_id".to_string(), json!(true));
    select.insert("projectId".to_string(), json!(true));
    select.insert("title".to_string(), json!(true));
    let found = active_incidents_pg_service(pool, &state)
        .find_by(table, query, Some(&select), None, 0, 1, &props, false)
        .await
        .map_err(DomainError::from)?;
    let maintenance = found.rows.first().ok_or_else(not_found)?;
    let record_project_id = maintenance
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(not_found)?;
    let title = maintenance
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    assert_project_ai_enabled(&state, &record_project_id).await?;
    let note = state
        .ai_provider
        .generate_draft(&DraftRequest {
            project_id: record_project_id,
            kind: DraftKind::ScheduledMaintenanceNote(audience),
            record_id: scheduled_maintenance_id,
            record_title: title,
            template: template_in(&body_map),
            reader: props,
            llm_provider_id: None,
        })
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
const ACTION_ITEM_CREATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_POSTMORTEM_ACTION_ITEM,
    DatabaseRequestType::Create,
);

/// `IncidentPostmortemActionItem` read permissions.
const ACTION_ITEM_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_POSTMORTEM_ACTION_ITEM,
    DatabaseRequestType::Read,
);

/// `IncidentPostmortemActionItem` update permissions.
const ACTION_ITEM_UPDATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_POSTMORTEM_ACTION_ITEM,
    DatabaseRequestType::Update,
);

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

    if !ACTION_ITEM_UPDATE.is_held(&props, &project_id) {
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

/// `IncidentVideoCall` create permissions.
const INCIDENT_VIDEO_CALL_CREATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_VIDEO_CALL,
    DatabaseRequestType::Create,
);

/// `Incident` update permissions: accepting a call's root cause edits the incident.
const INCIDENT_UPDATE: TableAccess =
    TableAccess::from_ir(ir_table_permissions::INCIDENT, DatabaseRequestType::Update);

/// `MAX_ACCEPTED_ROOT_CAUSE_LENGTH` as `TranscriptText.formatCount` writes it.
const MAX_ACCEPTED_ROOT_CAUSE_LENGTH_TEXT: &str = "50,000";

/// `IncidentVideoCallAPI.assertCanWorkOnCalls` (`CommonAPI.assertCanCreateTable` on
/// `IncidentVideoCall`): who may add, read again, remove and dismiss is whoever may start
/// the incident's calls, never with a read-only credential.
fn assert_may_work_on_calls(props: &InteractionProps, project_id: &str) -> Result<(), DomainError> {
    assert_credential_can_write(props)?;
    if INCIDENT_VIDEO_CALL_CREATE.is_held(props, project_id) {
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
) -> Result<IncidentVideoCallRecord, DomainError> {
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
    if let Some(transcripts) = state.call_transcripts() {
        let file_name = body_map.get("fileName").and_then(Value::as_str);
        let prepared = transcript_text::prepare(text, file_name).map_err(DomainError::BadData)?;
        let save = TranscriptToSave {
            prepared: &prepared,
            source: UPLOAD_SOURCE,
            user_id: props.user_id.as_deref(),
            sign_in_account_id: None,
        };
        let kept = keep_call_transcript(&transcripts, &call, &save).await?;
        return Ok(json_no_cache(&Value::Object(kept)));
    }
    call.transcript = Some(text.to_string());
    call.transcript_source = Some("Upload".to_string());
    read_call_transcript(
        &state,
        &project_id,
        &mut call,
        text,
        props.user_id.as_deref(),
    )
    .await;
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
    call: &mut IncidentVideoCallRecord,
    transcript: &str,
    user_id: Option<&str>,
) {
    match state
        .ai_provider
        .summarize_call_transcript(project_id, &call.id, transcript, user_id)
        .await
    {
        Ok(out) => {
            call.call_summary_status = CallSummaryStatus::Ready;
            call.call_summary = Some(out.summary);
            call.call_summary_text = Some(out.summary_text);
            call.root_cause_suggestion_status = out
                .suggested_root_cause
                .as_ref()
                .map(|_| RootCauseSuggestionStatus::Suggested);
            call.suggested_root_cause = out.suggested_root_cause;
        }
        Err(_) => {
            call.call_summary_status = CallSummaryStatus::Failed;
            call.call_summary = None;
            call.call_summary_text = None;
            call.suggested_root_cause = None;
            call.root_cause_suggestion_status = None;
        }
    }
}

fn id_of_call(call: &IncidentVideoCallRecord) -> Result<Uuid, DomainError> {
    Uuid::parse_str(&call.id)
        .map_err(|_| DomainError::BadData("A valid video call ID is required.".to_string()))
}

/// What OneUptime AI's reading of a transcript answers with
/// (`IncidentVideoCallAPI.describeStart`).
fn describe_reading(started: &ReadingStart) -> Map<String, Value> {
    let mut described = Map::new();
    described.insert("callSummaryStatus".to_string(), json!(started.status));
    if let Some(message) = &started.message {
        described.insert("callSummaryStatusMessage".to_string(), json!(message));
    }
    described
}

/// Keeps a transcript on a call, and answers with it (`IncidentVideoCallAPI.saveTranscript`).
async fn keep_call_transcript(
    transcripts: &CallTranscripts,
    call: &IncidentVideoCallRecord,
    save: &TranscriptToSave<'_>,
) -> Result<Map<String, Value>, DomainError> {
    let started = transcripts.save(id_of_call(call)?, save).await?;
    let mut answer = describe_reading(&started);
    answer.insert("transcriptSource".to_string(), json!(save.source));
    answer.insert("transcriptInfo".to_string(), save.prepared.info.to_json());
    Ok(answer)
}

/// Asks a call's provider for its transcript, and keeps the one it gives.
async fn read_call_transcript_from_provider(
    transcripts: &CallTranscripts,
    call: &IncidentVideoCallRecord,
    user_id: Option<&str>,
) -> Result<Response, DomainError> {
    let answer = transcripts
        .ask_provider(id_of_call(call)?, Utc::now())
        .await?;
    let (lines, format) = match answer.read {
        TranscriptRead::Found { lines, format } => (lines, format),
        TranscriptRead::Unavailable { reason, message } => {
            return Ok(json_no_cache(&json!({
                "added": false, "reason": reason.as_str(), "message": message
            })));
        }
    };
    let prepared =
        transcript_text::prepare_lines(&lines, format, None).map_err(DomainError::BadData)?;
    let save = TranscriptToSave {
        prepared: &prepared,
        source: PROVIDER_SOURCE,
        user_id,
        sign_in_account_id: answer.sign_in_account_id.as_deref(),
    };
    let mut kept = keep_call_transcript(transcripts, call, &save).await?;
    kept.insert("added".to_string(), json!(true));
    Ok(json_no_cache(&Value::Object(kept)))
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
    if let Some(transcripts) = state.call_transcripts() {
        return read_call_transcript_from_provider(&transcripts, &call, props.user_id.as_deref())
            .await;
    }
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
            read_call_transcript(
                &state,
                &project_id,
                &mut call,
                &text,
                props.user_id.as_deref(),
            )
            .await;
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
    if let Some(transcripts) = state.call_transcripts() {
        let outcome = transcripts
            .remove_by_person(id_of_call(&call)?, props.user_id.as_deref())
            .await?;
        return Ok(json_no_cache(&json!({
            "removed": outcome.removed,
            "messagesLeftIn": outcome.messages_left_in,
            "mayHaveMessagesLeft": outcome.may_have_messages_left,
        })));
    }
    let had_transcript = call.transcript.is_some();
    let messages_left_in = call.undeletable_channel_names.clone();
    call.transcript = None;
    call.transcript_source = None;
    call.call_summary_status = CallSummaryStatus::NotStarted;
    call.call_summary = None;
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

    if let Some(transcripts) = state.call_transcripts() {
        let started = transcripts
            .start_reading(id_of_call(&call)?, props.user_id.as_deref())
            .await?;
        return Ok(json_no_cache(&Value::Object(describe_reading(&started))));
    }
    read_call_transcript(
        &state,
        &project_id,
        &mut call,
        &transcript,
        props.user_id.as_deref(),
    )
    .await;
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

/// Default items listed per kind in `POST /affected-resources/search`
/// (`AFFECTED_RESOURCE_SEARCH_DEFAULT_LIMIT`).
const AFFECTED_RESOURCE_SEARCH_DEFAULT_LIMIT: usize = 15;
/// Maximum items listed per kind (`AFFECTED_RESOURCE_SEARCH_MAX_LIMIT`).
const AFFECTED_RESOURCE_SEARCH_MAX_LIMIT: usize = 50;
/// Maximum search text length (`AFFECTED_RESOURCE_SEARCH_MAX_TEXT_LENGTH`).
const AFFECTED_RESOURCE_SEARCH_MAX_TEXT_LENGTH: usize = 200;

/// Metadata for one of the 18 `AffectedResourceKind` models (`AffectedResourceSearch.ts`).
struct AffectedResourceKindMeta {
    /// PascalCase `AffectedResourceKind` wire name (e.g. `"Monitor"`, `"VMwareVCenter"`).
    kind: &'static str,
    /// camelCase internal store kind (e.g. `"monitor"`, `"vmwareVCenter"`).
    camel_kind: &'static str,
    /// Read permissions from canonical Schema IR.
    read: TableAccess,
}

/// All 18 `AffectedResourceKind` models in enum order (`AFFECTED_RESOURCE_KINDS`).
const AFFECTED_RESOURCE_KINDS_META: [AffectedResourceKindMeta; 18] = [
    AffectedResourceKindMeta {
        kind: "Monitor",
        camel_kind: "monitor",
        read: TableAccess::from_ir(ir_table_permissions::MONITOR, DatabaseRequestType::Read),
    },
    AffectedResourceKindMeta {
        kind: "Host",
        camel_kind: "host",
        read: TableAccess::from_ir(ir_table_permissions::HOST, DatabaseRequestType::Read),
    },
    AffectedResourceKindMeta {
        kind: "NetworkDevice",
        camel_kind: "networkDevice",
        read: TableAccess::from_ir(
            ir_table_permissions::NETWORK_DEVICE,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "KubernetesCluster",
        camel_kind: "kubernetesCluster",
        read: TableAccess::from_ir(
            ir_table_permissions::KUBERNETES_CLUSTER,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "DockerHost",
        camel_kind: "dockerHost",
        read: TableAccess::from_ir(ir_table_permissions::DOCKER_HOST, DatabaseRequestType::Read),
    },
    AffectedResourceKindMeta {
        kind: "PodmanHost",
        camel_kind: "podmanHost",
        read: TableAccess::from_ir(ir_table_permissions::PODMAN_HOST, DatabaseRequestType::Read),
    },
    AffectedResourceKindMeta {
        kind: "ProxmoxCluster",
        camel_kind: "proxmoxCluster",
        read: TableAccess::from_ir(
            ir_table_permissions::PROXMOX_CLUSTER,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "OpenStackCloud",
        camel_kind: "openStackCloud",
        read: TableAccess::from_ir(
            ir_table_permissions::OPEN_STACK_CLOUD,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "VMwareVCenter",
        camel_kind: "vmwareVCenter",
        read: TableAccess::from_ir(
            ir_table_permissions::V_MWARE_V_CENTER,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "XcpNgPool",
        camel_kind: "xcpNgPool",
        read: TableAccess::from_ir(ir_table_permissions::XCP_NG_POOL, DatabaseRequestType::Read),
    },
    AffectedResourceKindMeta {
        kind: "CephCluster",
        camel_kind: "cephCluster",
        read: TableAccess::from_ir(
            ir_table_permissions::CEPH_CLUSTER,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "StorageArray",
        camel_kind: "storageArray",
        read: TableAccess::from_ir(
            ir_table_permissions::STORAGE_ARRAY,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "DockerSwarmCluster",
        camel_kind: "dockerSwarmCluster",
        read: TableAccess::from_ir(
            ir_table_permissions::DOCKER_SWARM_CLUSTER,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "IoTFleet",
        camel_kind: "iotFleet",
        read: TableAccess::from_ir(ir_table_permissions::IO_T_FLEET, DatabaseRequestType::Read),
    },
    AffectedResourceKindMeta {
        kind: "DatabaseServer",
        camel_kind: "databaseServer",
        read: TableAccess::from_ir(
            ir_table_permissions::DATABASE_SERVER,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "CloudResource",
        camel_kind: "cloudResource",
        read: TableAccess::from_ir(
            ir_table_permissions::CLOUD_RESOURCE,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "NetworkSite",
        camel_kind: "networkSite",
        read: TableAccess::from_ir(
            ir_table_permissions::NETWORK_SITE,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "Service",
        camel_kind: "service",
        read: TableAccess::from_ir(ir_table_permissions::SERVICE, DatabaseRequestType::Read),
    },
];

fn find_affected_resource_kind_meta(raw: &str) -> Option<&'static AffectedResourceKindMeta> {
    AFFECTED_RESOURCE_KINDS_META.iter().find(|m| m.kind == raw)
}

fn valid_affected_resource_kinds_list() -> String {
    AFFECTED_RESOURCE_KINDS_META
        .iter()
        .map(|m| m.kind)
        .collect::<Vec<_>>()
        .join(", ")
}

fn parse_affected_resource_kinds(
    value: Option<&Value>,
    field_name: &str,
) -> Result<Vec<&'static AffectedResourceKindMeta>, DomainError> {
    let Some(val) = value else {
        return Ok(Vec::new());
    };
    if val.is_null() {
        return Ok(Vec::new());
    }
    let Some(arr) = val.as_array() else {
        return Err(DomainError::BadData(format!(
            "{field_name} must be a list of resource kinds."
        )));
    };
    let mut out: Vec<&'static AffectedResourceKindMeta> = Vec::new();
    let mut seen: HashSet<&'static str> = HashSet::new();
    for item in arr {
        let Some(name) = item.as_str() else {
            let preview: String = item.to_string().chars().take(60).collect();
            return Err(DomainError::BadData(format!(
                "{field_name} lists {preview}, which is not a kind of resource. Use one of: {}.",
                valid_affected_resource_kinds_list()
            )));
        };
        let Some(meta) = find_affected_resource_kind_meta(name) else {
            let preview: String = serde_json::to_string(name)
                .unwrap_or_else(|_| "\"\"".to_string())
                .chars()
                .take(60)
                .collect();
            return Err(DomainError::BadData(format!(
                "{field_name} lists {preview}, which is not a kind of resource. Use one of: {}.",
                valid_affected_resource_kinds_list()
            )));
        };
        if seen.insert(meta.kind) {
            out.push(meta);
        }
    }
    Ok(out)
}

/// Evaluates per-record label & owned-scope read access for one affected resource
/// (`AffectedResourceSearch` reads each kind with the caller's own props).
fn may_reach_affected_resource(
    meta: &AffectedResourceKindMeta,
    props: &InteractionProps,
    project_id: &str,
    caller_team_ids: &[String],
    entry: &AffectedResourceEntry,
) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    let held = RbacEngine::held_permissions_for(props, Some(project_id));
    let names = meta.read.names();
    let wildcard = meta.read.model.wildcard(DatabaseRequestType::Read);
    let carries_any = |target: &[String]| {
        target.iter().any(|l| {
            entry
                .label_ids
                .iter()
                .any(|own| own.trim().eq_ignore_ascii_case(l.trim()))
        })
    };
    // Any labelled block matching a label on this resource hides it.
    let mut blocking = names.clone();
    if let Some(wc) = wildcard {
        let wc_granting = held.allowed.contains(wc) && !held.blocked.contains(wc);
        let own_project_wide = names.iter().any(|n| held.allowed_project_wide.contains(*n));
        if wc_granting && !own_project_wide {
            blocking.push(wc);
        }
    }
    if meta.read.model.has_labels
        && held.rows.iter().any(|row| {
            row.is_block_row()
                && blocking.contains(&row.permission.as_str())
                && carries_any(&row.label_ids)
        })
    {
        return false;
    }

    let grants = held.matching_allow_rows(&names, wildcard);
    if grants.iter().any(|r| r.is_project_wide()) {
        return true;
    }
    // Global permission (unless SSO sign-in is awaited for this tenant).
    let sso_awaited = props
        .user_tenant_access_permission
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(project_id))
        .is_some_and(|(_, p)| p.is_sso_sign_in_awaited);
    if !sso_awaited {
        if let Some(ref g) = props.user_global_access_permission {
            if g.global_permissions
                .iter()
                .any(|p| names.contains(&p.as_str()) || wildcard == Some(p.as_str()))
            {
                return true;
            }
        }
    }
    if meta.read.model.has_labels
        && grants
            .iter()
            .filter(|r| r.is_limited_to_labels())
            .any(|r| carries_any(&r.label_ids))
    {
        return true;
    }
    if grants.iter().any(|r| r.is_owned_scoped()) {
        let user_owns = props.user_id.as_deref().is_some_and(|uid| {
            entry
                .owner_user_ids
                .iter()
                .any(|o| o.eq_ignore_ascii_case(uid))
        });
        let team_owns = caller_team_ids.iter().any(|tid| {
            entry
                .owner_team_ids
                .iter()
                .any(|o| o.eq_ignore_ascii_case(tid))
        });
        if user_owns || team_owns {
            return true;
        }
    }
    false
}

fn affected_resource_match_rank(entry: &AffectedResourceEntry, search_lower: &str) -> Option<u8> {
    if search_lower.is_empty() {
        return Some(0);
    }
    let name_lower = entry.name.to_lowercase();
    if name_lower == search_lower {
        return Some(0);
    }
    if name_lower.starts_with(search_lower) {
        return Some(1);
    }
    if name_lower.contains(search_lower) {
        return Some(2);
    }
    let extra_matches = entry
        .detail
        .as_deref()
        .is_some_and(|d| d.to_lowercase().contains(search_lower))
        || entry
            .subtitle
            .as_deref()
            .is_some_and(|s| s.to_lowercase().contains(search_lower))
        || entry
            .search_text
            .as_deref()
            .is_some_and(|t| t.to_lowercase().contains(search_lower));
    extra_matches.then_some(3)
}

/// `POST /affected-resources/search` (`AffectedResourceSearchAPI`, #14084).
///
/// Accepts `AffectedResourceSearchRequest` (`search`, required PascalCase `kinds` across all 18
/// `AffectedResourceKind` tables, optional `countKinds`, optional `limitPerKind` defaulting to 15),
/// enforces per-table read permissions and label/owned scope, matches name/description/detail,
/// and returns `AffectedResourceSearchResult` (`{ kinds, counts, unreadableKinds }`).
async fn search_affected_resources(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let raw_body = body.map(|Json(v)| v);
    let body_map = match raw_body {
        Some(Value::Object(map)) => map,
        _ => {
            return Err(DomainError::BadData(
                "The search must be a JSON object with search and kinds.".to_string(),
            ));
        }
    };
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let project_id = assert_authenticated_project_principal(&props)?;

    let search = match body_map.get("search") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            let capped: String = trimmed
                .chars()
                .take(AFFECTED_RESOURCE_SEARCH_MAX_TEXT_LENGTH)
                .collect();
            capped.trim().to_string()
        }
        Some(_) => {
            return Err(DomainError::BadData("search must be text.".to_string()));
        }
    };
    let search_lower = search.to_lowercase();

    let requested_kinds = parse_affected_resource_kinds(body_map.get("kinds"), "kinds")?;
    if requested_kinds.is_empty() {
        return Err(DomainError::BadData(
            "kinds must name at least one kind of resource to search.".to_string(),
        ));
    }
    let listed_set: HashSet<&'static str> = requested_kinds.iter().map(|m| m.kind).collect();
    let count_kinds: Vec<&'static AffectedResourceKindMeta> =
        parse_affected_resource_kinds(body_map.get("countKinds"), "countKinds")?
            .into_iter()
            .filter(|m| !listed_set.contains(m.kind))
            .collect();

    let limit_per_kind = match body_map.get("limitPerKind") {
        None | Some(Value::Null) => AFFECTED_RESOURCE_SEARCH_DEFAULT_LIMIT,
        Some(Value::Number(n)) => {
            let Some(f) = n.as_f64().filter(|v| v.is_finite()) else {
                return Err(DomainError::BadData(
                    "limitPerKind must be a number.".to_string(),
                ));
            };
            (f.floor() as i64).clamp(1, AFFECTED_RESOURCE_SEARCH_MAX_LIMIT as i64) as usize
        }
        Some(Value::String(s)) => {
            let parsed = s
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| {
                    DomainError::BadData("limitPerKind must be a number.".to_string())
                })?;
            (parsed.floor() as i64).clamp(1, AFFECTED_RESOURCE_SEARCH_MAX_LIMIT as i64) as usize
        }
        Some(_) => {
            return Err(DomainError::BadData(
                "limitPerKind must be a number.".to_string(),
            ));
        }
    };

    let all = state
        .incidents_store
        .list_affected_resources(&project_id)
        .await?;
    let teams = caller_teams(&state, &props, &project_id).await;

    let mut kinds_out = Vec::new();
    let mut counts_out = Vec::new();
    let mut unreadable_kinds: Vec<&'static str> = Vec::new();

    for meta in requested_kinds {
        if !meta.read.is_held(&props, &project_id) {
            unreadable_kinds.push(meta.kind);
            continue;
        }
        let mut matched: Vec<(u8, &AffectedResourceEntry)> = all
            .iter()
            .filter(|r| {
                (r.kind.eq_ignore_ascii_case(meta.kind)
                    || r.kind.eq_ignore_ascii_case(meta.camel_kind))
                    && may_reach_affected_resource(meta, &props, &project_id, &teams, r)
            })
            .filter_map(|r| affected_resource_match_rank(r, &search_lower).map(|rank| (rank, r)))
            .collect();
        matched.sort_by(|(ra, a), (rb, b)| {
            ra.cmp(rb)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
        let total = matched.len();
        let matches: Vec<Value> = matched
            .into_iter()
            .take(limit_per_kind)
            .map(|(_, r)| {
                let mut obj = Map::new();
                obj.insert("_id".to_string(), json!(r.id));
                obj.insert("name".to_string(), json!(r.name));
                let detail = r
                    .detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .or_else(|| {
                        (meta.kind == "NetworkDevice")
                            .then(|| {
                                r.subtitle
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                            })
                            .flatten()
                    });
                if let Some(detail) = detail {
                    obj.insert("detail".to_string(), json!(detail));
                }
                Value::Object(obj)
            })
            .collect();
        kinds_out.push(json!({
            "kind": meta.kind,
            "count": total,
            "matches": matches,
        }));
    }

    for meta in count_kinds {
        if !meta.read.is_held(&props, &project_id) {
            unreadable_kinds.push(meta.kind);
            continue;
        }
        let total = all
            .iter()
            .filter(|r| {
                (r.kind.eq_ignore_ascii_case(meta.kind)
                    || r.kind.eq_ignore_ascii_case(meta.camel_kind))
                    && may_reach_affected_resource(meta, &props, &project_id, &teams, r)
                    && affected_resource_match_rank(r, &search_lower).is_some()
            })
            .count();
        counts_out.push(json!({
            "kind": meta.kind,
            "count": total,
        }));
    }

    Ok(json_no_cache(&json!({
        "kinds": kinds_out,
        "counts": counts_out,
        "unreadableKinds": unreadable_kinds,
    })))
}

const WHO_IS_TOLD_POLICY_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY,
    DatabaseRequestType::Read,
);

/// Builds Dashboard's full `WhoIsToldResult` JSON (`packages/Common/Types/Monitor/WhoIsTold.ts`
/// + `WhoIsToldApi.ts:isWhoIsToldResult`) for a saved or draft monitor (`#14416` Row 6).
async fn build_full_who_is_told_json(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    monitor: &MonitorSummary,
    refreshed: bool,
    extra_fields: Option<(&str, &str)>,
) -> Result<(Value, Vec<Value>, Vec<String>, bool, usize), DomainError> {
    let now = state.clock.now();
    let policies_list = state.oncall_store.list_policies(project_id).await?;
    let policies_by_id: HashMap<String, OnCallPolicyRecord> = policies_list
        .iter()
        .map(|p| (p.id.to_lowercase(), p.clone()))
        .collect();
    let policy_names: HashMap<String, String> = policies_list
        .iter()
        .map(|p| (p.id.to_lowercase(), p.name.clone()))
        .collect();
    let can_read_policies = WHO_IS_TOLD_POLICY_READ.is_held(props, project_id);

    let (incident_sevs, alert_sevs) = state
        .incidents_store
        .list_project_severities(project_id)
        .await?;
    let default_incident_sev_id = incident_sevs.first().map(|(id, _)| id.as_str());
    let default_alert_sev_id = alert_sevs.first().map(|(id, _)| id.as_str());
    let incident_sev_names: HashMap<String, String> = incident_sevs
        .iter()
        .map(|(id, name)| (id.to_lowercase(), name.clone()))
        .collect();
    let alert_sev_names: HashMap<String, String> = alert_sevs
        .iter()
        .map(|(id, name)| (id.to_lowercase(), name.clone()))
        .collect();

    let incident_rules = state
        .oncall_store
        .list_on_call_rules(project_id, OnCallRuleKind::Incident)
        .await?;
    let alert_rules = state
        .oncall_store
        .list_on_call_rules(project_id, OnCallRuleKind::Alert)
        .await?;
    let overrides: Vec<UserOverrideRecord> = state
        .oncall_store
        .list_overrides(project_id)
        .await?
        .into_iter()
        .map(|o| o.record)
        .collect();
    let settings = state
        .oncall_store
        .get_project_readiness_settings(project_id)
        .await?;

    let ctx = MonitorWhoIsToldContext {
        policy_names: &policy_names,
        can_read_policies,
        incident_severity_names: &incident_sev_names,
        default_incident_severity_id: default_incident_sev_id,
        alert_severity_names: &alert_sev_names,
        default_alert_severity_id: default_alert_sev_id,
        incident_on_call_rules: &incident_rules,
        alert_on_call_rules: &alert_rules,
    };
    let parsed: WhoIsToldResult = build_who_is_told_from_monitor(monitor, &ctx);
    let empty_passed: HashSet<String> = HashSet::new();

    let mut criteria_json: Vec<Value> = Vec::with_capacity(parsed.criteria.len());
    let mut breaks: Vec<Value> = Vec::new();
    let mut compat_policies: Vec<Value> = Vec::new();
    let mut seen_compat_policies: HashSet<String> = HashSet::new();
    let mut visible_policy_names: Vec<String> = Vec::new();
    let mut seen_policy_names: HashSet<String> = HashSet::new();
    let mut has_hidden_policy = false;
    let mut reachable_user_ids: HashSet<String> = HashSet::new();

    if parsed.criteria.is_empty() {
        breaks.push(json!({
            "kind": "NothingHappens",
            "fix": "MonitorCriteria",
        }));
    }

    for crit in &parsed.criteria {
        let mut events_json: Vec<Value> = Vec::with_capacity(crit.events.len());
        for ev in &crit.events {
            let mut ev_policies_json: Vec<Value> = Vec::with_capacity(ev.policies.len());
            if ev.policies.is_empty() {
                breaks.push(json!({
                    "kind": "NobodyPaged",
                    "fix": "MonitorCriteria",
                    "criteriaName": crit.name,
                }));
            }
            for pol_ref in &ev.policies {
                let key = pol_ref.id.to_lowercase();
                let Some(pol) = policies_by_id.get(&key) else {
                    // Cross-project or nonexistent policy reference is never leaked.
                    continue;
                };
                let rules = state.oncall_store.list_escalation_rules(&pol.id).await?;
                if seen_compat_policies.insert(key.clone()) {
                    compat_policies.push(json!({
                        "policyId": pol.id,
                        "policyName": pol.name,
                        "levelCount": rules.len(),
                    }));
                }
                if pol_ref.is_hidden {
                    has_hidden_policy = true;
                    ev_policies_json.push(json!({
                        "id": pol.id,
                        "name": "",
                        "isHidden": true,
                        "isNamedByCriteria": true,
                        "ruleIds": [],
                        "pagesAtOnce": true,
                        "levelCount": rules.len(),
                        "people": [],
                        "notPaged": [],
                    }));
                    continue;
                }
                if seen_policy_names.insert(pol.name.clone()) {
                    visible_policy_names.push(pol.name.clone());
                }

                let mut people_json: Vec<Value> = Vec::new();
                let mut not_paged: Vec<String> = Vec::new();
                let mut not_paged_codes: Vec<Value> = Vec::new();
                let mut later_levels: Vec<Value> = Vec::new();

                if rules.is_empty() {
                    let msg = "This policy has no escalation levels.".to_string();
                    not_paged.push(msg.clone());
                    not_paged_codes.push(json!({
                        "code": "PolicyHasNoLevels",
                        "message": msg,
                    }));
                    breaks.push(json!({
                        "kind": "PolicyHasNoLevels",
                        "fix": "OnCallPolicy",
                        "policyId": pol.id,
                        "policyName": pol.name,
                    }));
                } else {
                    for (idx, rule) in rules.iter().enumerate() {
                        let (targets, _) = state
                            .escalation_engine
                            .resolve_rule_targets(pol, rule, &overrides, &empty_passed, now)
                            .await?;
                        let mut level_people: Vec<Value> = Vec::new();
                        let mut level_not_paged: Vec<String> = Vec::new();
                        let mut level_not_paged_codes: Vec<Value> = Vec::new();

                        if targets.is_empty() {
                            let msg = format!(
                                "Level {} reaches nobody who is on call right now.",
                                rule.order
                            );
                            level_not_paged.push(msg.clone());
                            level_not_paged_codes.push(json!({
                                "code": "LevelNamesNobody",
                                "levelOrder": rule.order,
                                "message": msg,
                            }));
                            if idx == 0 {
                                breaks.push(json!({
                                    "kind": "PolicyReachesNobody",
                                    "fix": "OnCallPolicy",
                                    "policyId": pol.id,
                                    "policyName": pol.name,
                                }));
                            } else {
                                breaks.push(json!({
                                    "kind": "PolicyLaterLevelReachesNobody",
                                    "fix": "OnCallPolicy",
                                    "policyId": pol.id,
                                    "policyName": pol.name,
                                    "levelOrder": rule.order,
                                }));
                            }
                        } else {
                            let profiles = state
                                .oncall_store
                                .resolve_user_profiles(project_id, &targets)
                                .await
                                .unwrap_or_default();
                            for uid in &targets {
                                let readiness = state
                                    .oncall_store
                                    .get_user_readiness(project_id, uid)
                                    .await?;
                                let name = readiness
                                    .as_ref()
                                    .map(|r| r.user_name.trim())
                                    .filter(|n| !n.is_empty())
                                    .map(str::to_string)
                                    .or_else(|| {
                                        profiles.get(&uid.to_lowercase()).and_then(|p| {
                                            p.name.clone().or_else(|| p.email.clone())
                                        })
                                    })
                                    .unwrap_or_else(|| uid.clone());
                                let is_opted_out = readiness.as_ref().is_some_and(|r| {
                                    !r.coverage.is_empty()
                                        && r.coverage.iter().all(|c| c.is_opt_out)
                                });
                                let has_rule = readiness
                                    .as_ref()
                                    .is_some_and(|r| r.coverage.iter().any(|c| c.has_rule));
                                let channels: Vec<String> = readiness
                                    .as_ref()
                                    .map(|r| {
                                        r.methods
                                            .iter()
                                            .filter(|m| {
                                                (m.is_verified || m.is_usable_unverified)
                                                    && !m.is_undelivered
                                            })
                                            .map(|m| m.method_type.clone())
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                let is_fallback = !has_rule && settings.is_fallback_enabled;
                                let (is_reachable, problem) = if is_opted_out {
                                    (false, Some("OptedOut"))
                                } else if !has_rule && !settings.is_fallback_enabled {
                                    (false, Some("NoRuleNoFallback"))
                                } else if readiness.is_some() && channels.is_empty() {
                                    (false, Some("NoVerifiedMethod"))
                                } else {
                                    (true, None)
                                };
                                if is_reachable {
                                    reachable_user_ids.insert(uid.to_lowercase());
                                } else if let Some(prob) = problem {
                                    breaks.push(json!({
                                        "kind": "PersonUnreachable",
                                        "fix": "UserOnCallRules",
                                        "policyId": pol.id,
                                        "policyName": pol.name,
                                        "userId": uid,
                                        "userName": name,
                                        "problem": prob,
                                    }));
                                }
                                let mut person_obj = Map::new();
                                person_obj.insert("userId".to_string(), json!(uid));
                                person_obj.insert("name".to_string(), json!(name));
                                person_obj.insert("channels".to_string(), json!(channels));
                                person_obj.insert("isFallback".to_string(), json!(is_fallback));
                                person_obj.insert("isReachable".to_string(), json!(is_reachable));
                                if let Some(prob) = problem {
                                    person_obj.insert("problem".to_string(), json!(prob));
                                }
                                level_people.push(Value::Object(person_obj));
                            }
                        }

                        if idx == 0 {
                            people_json = level_people;
                            not_paged = level_not_paged;
                            not_paged_codes = level_not_paged_codes;
                        } else {
                            later_levels.push(json!({
                                "order": rule.order,
                                "escalateAfterInMinutes": rule.escalate_after_in_minutes,
                                "people": level_people,
                                "notPaged": level_not_paged,
                                "notPagedCodes": level_not_paged_codes,
                            }));
                        }
                    }
                }

                let repeat_broken = pol.repeat_policy_if_no_one_acknowledges
                    && pol.repeat_policy_if_no_one_acknowledges_no_of_times == 0;
                if repeat_broken {
                    breaks.push(json!({
                        "kind": "PolicyBrokenRepeatLoop",
                        "fix": "OnCallPolicy",
                        "policyId": pol.id,
                        "policyName": pol.name,
                    }));
                }

                ev_policies_json.push(json!({
                    "id": pol.id,
                    "name": pol.name,
                    "isHidden": false,
                    "isNamedByCriteria": true,
                    "ruleIds": [],
                    "pagesAtOnce": true,
                    "levelCount": rules.len(),
                    "people": people_json,
                    "notPaged": not_paged,
                    "notPagedCodes": not_paged_codes,
                    "laterLevels": later_levels,
                    "repeatPolicy": {
                        "isEnabled": pol.repeat_policy_if_no_one_acknowledges,
                        "repeatTimes": pol.repeat_policy_if_no_one_acknowledges_no_of_times,
                        "isBroken": repeat_broken,
                    },
                }));
            }

            let status_pages: Vec<Value> =
                if ev.kind == crate::fire_drill::FireDrillRecordKind::Incident {
                    monitor
                        .status_page_ids
                        .iter()
                        .map(|sp_id| json!({ "id": sp_id, "name": "" }))
                        .collect()
                } else {
                    Vec::new()
                };

            let mut ev_obj = Map::new();
            ev_obj.insert("kind".to_string(), json!(ev.kind.as_str()));
            if let Some(ref eid) = ev.id {
                ev_obj.insert("id".to_string(), json!(eid));
            }
            if let Some(ref sid) = ev.severity_id {
                ev_obj.insert("severityId".to_string(), json!(sid));
            }
            ev_obj.insert("title".to_string(), json!(ev.title));
            ev_obj.insert("severityName".to_string(), json!(ev.severity_name));
            ev_obj.insert(
                "owners".to_string(),
                json!({
                    "source": "ProjectOwners",
                    "userNames": [],
                    "teamNames": [],
                }),
            );
            ev_obj.insert("ownerRules".to_string(), json!([]));
            ev_obj.insert("rules".to_string(), json!([]));
            ev_obj.insert("policies".to_string(), Value::Array(ev_policies_json));
            ev_obj.insert("statusPages".to_string(), Value::Array(status_pages));
            if let Some(hidden) = ev.is_hidden {
                ev_obj.insert("isHidden".to_string(), json!(hidden));
            }
            events_json.push(Value::Object(ev_obj));
        }

        criteria_json.push(json!({
            "id": crit.id,
            "name": crit.name,
            "events": events_json,
        }));
    }

    let mut payload = Map::new();
    payload.insert("monitorId".to_string(), json!(parsed.monitor_id));
    payload.insert("monitorName".to_string(), json!(parsed.monitor_name));
    payload.insert("checkedAt".to_string(), json!(now.to_rfc3339()));
    payload.insert("criteria".to_string(), Value::Array(criteria_json));
    payload.insert(
        "channels".to_string(),
        json!({
            "isBillingEnabled": false,
            "isSmsOn": true,
            "isCallOn": true,
            "isWhatsAppOn": true,
            "isTelegramOn": true,
            "hasOwnTwilioForSms": false,
            "hasOwnTwilioForCalls": false,
            "serverCanSendEmail": null,
            "serverCanSendSms": null,
            "serverCanCall": null,
        }),
    );
    payload.insert("breaks".to_string(), Value::Array(breaks.clone()));
    payload.insert("workflows".to_string(), json!([]));
    payload.insert("dependencies".to_string(), json!([]));
    payload.insert("maintenanceWindows".to_string(), json!([]));
    // Compat fields alongside the full WhoIsToldResult contract.
    payload.insert("refreshed".to_string(), json!(refreshed));
    payload.insert("policies".to_string(), Value::Array(compat_policies));
    payload.insert("statusPageIds".to_string(), json!(monitor.status_page_ids));
    if let Some((monitor_type, name)) = extra_fields {
        payload.insert("monitorType".to_string(), json!(monitor_type));
        payload.insert("name".to_string(), json!(name));
    }

    Ok((
        Value::Object(payload),
        breaks,
        visible_policy_names,
        has_hidden_policy,
        reachable_user_ids.len(),
    ))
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

    // Optional legacy `onCallPolicyIds` array alongside real Dashboard `monitorStepsInstanceArray`.
    let fallback_policy_ids =
        parse_uuid_list(steps.get("onCallPolicyIds"), "onCallPolicyIds", 100)?;

    // `WhoIsToldService.getDraftMonitor`: a saved monitor is read with the caller's props;
    // seeing who a new one tells takes what creating it takes (`checkCallerMayCreate`).
    let existing_monitor = if let Some(ref monitor_id) = saved_monitor_id {
        MONITOR_READ.assert_held(&props, &project_id, "read")?;
        Some(
            state
                .incidents_store
                .get_monitor(monitor_id)
                .await?
                .filter(|m| m.project_id.eq_ignore_ascii_case(&project_id))
                .ok_or_else(|| DomainError::BadData("Monitor not found.".to_string()))?,
        )
    } else {
        assert_credential_can_write(&props)?;
        MONITOR_CREATE.assert_held(&props, &project_id, "create")?;
        None
    };

    let draft_name = body_map
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let draft_monitor = MonitorSummary {
        id: saved_monitor_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string()),
        project_id: project_id.clone(),
        name: draft_name.clone(),
        monitor_type: monitor_type.to_string(),
        status_page_ids: existing_monitor
            .as_ref()
            .map(|m| m.status_page_ids.clone())
            .unwrap_or_default(),
        monitor_group_ids: existing_monitor
            .as_ref()
            .map(|m| m.monitor_group_ids.clone())
            .unwrap_or_default(),
        on_call_policy_ids: fallback_policy_ids,
        monitor_steps: Some(steps.clone()),
        default_severity_id: existing_monitor
            .as_ref()
            .and_then(|m| m.default_severity_id.clone()),
    };

    let (result, _, _, _, _) = build_full_who_is_told_json(
        &state,
        &props,
        &project_id,
        &draft_monitor,
        false,
        Some((monitor_type, &draft_name)),
    )
    .await?;

    Ok(json_no_cache(&result))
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

    let refreshed = query
        .get("refresh")
        .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");
    let (result, _, _, _, _) =
        build_full_who_is_told_json(&state, &props, &project_id, &monitor, refreshed, None).await?;

    Ok(json_no_cache(&result))
}

/// Who the monitor `monitor_id` tells when it goes down, as `props` may see it - the answer the
/// monitor's page is handed (`WhoIsToldService.getForMonitor`): refused without a permission
/// to read monitors, and bad data when it is none of the project's. OneUptime AI's
/// `who_is_told` reads it ([`crate::ai_tool_reads`]).
pub(crate) async fn monitor_who_is_told(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    monitor_id: &str,
) -> Result<Value, DomainError> {
    MONITOR_READ.assert_held(props, project_id, "read")?;
    let monitor = state
        .incidents_store
        .get_monitor(monitor_id)
        .await?
        .filter(|m| m.project_id.eq_ignore_ascii_case(project_id))
        .ok_or_else(|| DomainError::BadData("Monitor not found.".to_string()))?;
    let (result, _, _, _, _) =
        build_full_who_is_told_json(state, props, project_id, &monitor, false, None).await?;
    Ok(result)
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
    // its monitors only those the caller may read (`WhoIsToldMonitorGroupResult`, `#14416`).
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

    let checked_at = state.clock.now().to_rfc3339();
    let monitor_count = monitors.len();
    let mut monitors_with_breaks_count = 0usize;
    let mut monitor_results = Vec::with_capacity(monitor_count);
    for m in monitors {
        let (_, breaks, policy_names, has_hidden_policy, reachable_people_count) =
            build_full_who_is_told_json(&state, &props, &project_id, &m, false, None).await?;
        if !breaks.is_empty() {
            monitors_with_breaks_count = monitors_with_breaks_count.saturating_add(1);
        }
        monitor_results.push(json!({
            "monitorId": m.id,
            "monitorName": m.name,
            "breakCount": breaks.len(),
            "breaks": breaks,
            "policyNames": policy_names,
            "hasHiddenPolicy": has_hidden_policy,
            "reachablePeopleCount": reachable_people_count,
            "workspaceRuleCount": 0,
            "workflowCount": 0,
            "isSuppressedByDependency": false,
            "hasOngoingMaintenance": false,
            "onCallPolicyIds": m.on_call_policy_ids,
            "statusPageIds": m.status_page_ids,
        }));
    }

    Ok(json_no_cache(&json!({
        "monitorGroupId": group_id,
        "monitorGroupName": "",
        "checkedAt": checked_at,
        "monitorCount": monitor_count,
        "readableMonitorCount": monitor_count,
        "monitorsWithBreaksCount": monitors_with_breaks_count,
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

const EMAIL_LOG_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::EMAIL_LOG, DatabaseRequestType::Read);
const SMS_LOG_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::SMS_LOG, DatabaseRequestType::Read);
const CALL_LOG_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::CALL_LOG, DatabaseRequestType::Read);
const PUSH_LOG_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::PUSH_NOTIFICATION_LOG,
    DatabaseRequestType::Read,
);
const WHATSAPP_LOG_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::WHATS_APP_LOG,
    DatabaseRequestType::Read,
);
const TELEGRAM_LOG_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::TELEGRAM_LOG,
    DatabaseRequestType::Read,
);
const WEBHOOK_LOG_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::WEBHOOK_LOG, DatabaseRequestType::Read);
const WORKSPACE_LOG_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::WORKSPACE_NOTIFICATION_LOG,
    DatabaseRequestType::Read,
);
const ONCALL_EXECUTION_LOG_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_EXECUTION_LOG,
    DatabaseRequestType::Read,
);

/// Maps a notification entry's channel to `(WhoWasToldLogKind, OnCallPageChannel, Option<WorkspaceType>, TableAccess)`.
fn who_was_told_log_meta(
    entry: &WhoWasToldEntry,
) -> (
    &'static str,
    &'static str,
    Option<&'static str>,
    &'static TableAccess,
) {
    let ch = entry.channel.trim();
    match ch.to_ascii_lowercase().as_str() {
        "email" => ("Email", "Email", None, &EMAIL_LOG_READ),
        "sms" => ("SMS", "SMS", None, &SMS_LOG_READ),
        "call" => ("Call", "Call", None, &CALL_LOG_READ),
        "push" => ("Push", "Push", None, &PUSH_LOG_READ),
        "whatsapp" => ("WhatsApp", "WhatsApp", None, &WHATSAPP_LOG_READ),
        "telegram" => ("Telegram", "Telegram", None, &TELEGRAM_LOG_READ),
        "webhook" => ("Webhook", "Webhook", None, &WEBHOOK_LOG_READ),
        "slack" => ("Workspace", "Slack", Some("Slack"), &WORKSPACE_LOG_READ),
        "microsoftteams" | "microsoft teams" => (
            "Workspace",
            "MicrosoftTeams",
            Some("MicrosoftTeams"),
            &WORKSPACE_LOG_READ,
        ),
        "mattermost" => (
            "Workspace",
            "Mattermost",
            Some("Mattermost"),
            &WORKSPACE_LOG_READ,
        ),
        "matrix" => ("Workspace", "Matrix", Some("Matrix"), &WORKSPACE_LOG_READ),
        _ => ("Workspace", "Slack", Some("Slack"), &WORKSPACE_LOG_READ),
    }
}

/// Maps a notification log's raw status string to `OnCallTestPageDeliveryStatus`
/// (`Delivered`, `Sent`, `Sending`, `Failed`, `NotAnswered`).
fn who_was_told_delivery_status(kind: &str, raw_status: &str) -> &'static str {
    let lower = raw_status.trim().to_ascii_lowercase();
    match lower.as_str() {
        "delivered" => "Delivered",
        "success" | "sent" | "acknowledged" => "Sent",
        "error" | "failed" | "undelivered" => "Failed",
        "no-answer" | "no answer" | "busy" | "canceled" | "cancelled" | "notanswered"
            if kind == "Call" =>
        {
            "NotAnswered"
        }
        "queued" | "sending" | "calling" | "ringing" | "scheduled" | "pending" | "initiated" => {
            "Sending"
        }
        _ => "Sent",
    }
}

fn is_delivery_out(delivery_status: &str) -> bool {
    matches!(delivery_status, "Delivered" | "Sent" | "NotAnswered")
}

fn who_was_told_step_status(raw_status: &str) -> &'static str {
    match raw_status {
        "Successfully Acknowledged" | "Acknowledged" => "Acknowledged",
        "Skipped" => "Skipped",
        "Error" | "Failed" => "Failed",
        _ => "Paged",
    }
}

fn execution_log_status_str(status: OnCallDutyPolicyStatus) -> &'static str {
    match status {
        OnCallDutyPolicyStatus::Waiting => "Waiting",
        OnCallDutyPolicyStatus::Scheduled => "Scheduled",
        OnCallDutyPolicyStatus::Started => "Started",
        OnCallDutyPolicyStatus::Executing => "Executing",
        OnCallDutyPolicyStatus::ExecutionCompleted => "Executed",
        OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified => "Executed",
        OnCallDutyPolicyStatus::Error => "Error",
    }
}

fn aggregate_person_status(
    pages: &[Value],
    notifications: &[Value],
    pages_under_way: usize,
) -> &'static str {
    if pages
        .iter()
        .any(|p| p.get("status").and_then(Value::as_str) == Some("Acknowledged"))
    {
        return "Acknowledged";
    }
    let any_out = notifications.iter().any(|n| {
        n.get("status")
            .and_then(Value::as_str)
            .is_some_and(is_delivery_out)
    }) || pages.iter().any(|p| {
        p.get("status").and_then(Value::as_str) == Some("Paged")
            && p.get("channels")
                .and_then(Value::as_array)
                .is_some_and(|c| !c.is_empty())
    });
    if any_out {
        return "Told";
    }
    let any_sending = pages_under_way > 0
        || notifications
            .iter()
            .any(|n| n.get("status").and_then(Value::as_str) == Some("Sending"));
    if any_sending {
        return "Sending";
    }
    let any_failed = notifications
        .iter()
        .any(|n| n.get("status").and_then(Value::as_str) == Some("Failed"))
        || pages
            .iter()
            .any(|p| p.get("status").and_then(Value::as_str) == Some("Failed"));
    if any_failed {
        return "Failed";
    }
    if !pages.is_empty()
        && pages
            .iter()
            .all(|p| p.get("status").and_then(Value::as_str) == Some("Skipped"))
    {
        return "Skipped";
    }
    if !pages.is_empty() {
        "Told"
    } else {
        "Sending"
    }
}

fn map_notification_method_to_channel(method: &str) -> Option<&'static str> {
    match method.trim().to_ascii_lowercase().as_str() {
        "email" => Some("Email"),
        "sms" => Some("SMS"),
        "call" => Some("Call"),
        "push" | "pushnotification" => Some("Push"),
        "whatsapp" => Some("WhatsApp"),
        "telegram" => Some("Telegram"),
        "slack" => Some("Slack"),
        "microsoftteams" | "microsoft teams" => Some("MicrosoftTeams"),
        "mattermost" => Some("Mattermost"),
        "matrix" => Some("Matrix"),
        _ => None,
    }
}

/// Builds Node's full `WhoWasToldResult` (`packages/Common/Types/Notification/WhoWasTold.ts` &
/// `WhoWasToldApi.ts`, #14082) combining all 8 notification log tables with
/// `OnCallDutyPolicyExecutionLog` / `ExecutionLogTimeline` / `UserOnCallLog` /
/// `UserOnCallLogTimeline`.
async fn who_was_told_response(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    record_kind: &str,
    record_id: &str,
) -> Result<Response, DomainError> {
    let is_incident = record_kind.eq_ignore_ascii_case("incident");
    let wire_record_kind = if is_incident { "Incident" } else { "Alert" };
    let target_exec_kind = if is_incident {
        TriggeredRecordKind::Incident
    } else {
        TriggeredRecordKind::Alert
    };

    let entries = state
        .incidents_store
        .list_who_was_told(project_id, record_kind, record_id)
        .await?;
    let can_read_restricted =
        holds_any_permission(props, project_id, &["ProjectOwner", "ProjectAdmin"]);

    let mut hidden_notification_count = 0usize;
    let mut visible_logs: Vec<WhoWasToldEntry> = Vec::new();
    for entry in entries {
        let (_, _, _, table_access) = who_was_told_log_meta(&entry);
        let table_readable = table_access.is_held(props, project_id);
        let restricted_blocked = entry.restricted && !can_read_restricted;
        if !table_readable || restricted_blocked {
            hidden_notification_count += 1;
        } else {
            visible_logs.push(entry);
        }
    }

    // Read on-call execution logs, timelines, and user on-call logs for this record.
    let all_runs = state.oncall_store.list_execution_logs(project_id).await?;
    let matching_runs: Vec<_> = all_runs
        .into_iter()
        .filter(|r| {
            r.record_kind == target_exec_kind && r.record_id.eq_ignore_ascii_case(record_id)
        })
        .collect();

    let can_read_runs = ONCALL_EXECUTION_LOG_READ.is_held(props, project_id);
    let mut hidden_run_count = 0usize;
    let mut runs_out: Vec<Value> = Vec::new();
    let mut not_paged_out: Vec<Value> = Vec::new();

    struct PersonDraft {
        user_id: String,
        name: String,
        pages: Vec<(DateTime<Utc>, Value)>,
        notifications: Vec<(DateTime<Utc>, Value)>,
        acknowledged_times: Vec<DateTime<Utc>>,
        pages_under_way: usize,
        failed_count: usize,
    }
    struct ChannelDraft {
        key: String,
        channel: String,
        name: String,
        workspace_type: Option<String>,
        notifications: Vec<(DateTime<Utc>, Value)>,
        failed_count: usize,
    }

    let mut people_map: HashMap<String, PersonDraft> = HashMap::new();
    let mut channels_map: HashMap<String, ChannelDraft> = HashMap::new();

    if !can_read_runs {
        hidden_run_count = matching_runs.len();
    } else if !matching_runs.is_empty() {
        let user_logs = state
            .oncall_store
            .list_user_on_call_logs(project_id)
            .await?;
        let user_timelines = state
            .oncall_store
            .list_user_on_call_log_timelines(project_id)
            .await?;

        let mut policy_names: HashMap<String, String> = HashMap::new();
        let mut rule_info: HashMap<String, (i32, String)> = HashMap::new();
        for run in &matching_runs {
            let pid = run.on_call_duty_policy_id.to_lowercase();
            if !pid.is_empty() && !policy_names.contains_key(&pid) {
                if let Some(pol) = state.oncall_store.get_policy(&pid).await? {
                    policy_names.insert(pid.clone(), pol.name);
                }
                for rule in state.oncall_store.list_escalation_rules(&pid).await? {
                    rule_info.insert(rule.id.to_lowercase(), (rule.order, rule.name));
                }
            }
        }

        let mut sorted_runs = matching_runs;
        sorted_runs.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));

        for run in sorted_runs {
            let pid = run.on_call_duty_policy_id.to_lowercase();
            let is_direct_page = pid.is_empty();
            let policy_name = policy_names.get(&pid).cloned().unwrap_or_default();

            let mut run_obj = Map::new();
            run_obj.insert("id".to_string(), json!(run.id));
            if !is_direct_page {
                run_obj.insert("policyId".to_string(), json!(run.on_call_duty_policy_id));
            }
            run_obj.insert("policyName".to_string(), json!(policy_name));
            run_obj.insert("isDirectPage".to_string(), json!(is_direct_page));
            run_obj.insert(
                "status".to_string(),
                json!(execution_log_status_str(run.status)),
            );
            run_obj.insert("statusMessage".to_string(), json!(run.status_message));
            run_obj.insert("startedAt".to_string(), json!(run.created_at.to_rfc3339()));
            if let Some(ack_at) = run.acknowledged_at {
                run_obj.insert("acknowledgedAt".to_string(), json!(ack_at.to_rfc3339()));
            }
            runs_out.push(Value::Object(run_obj));

            let steps = state
                .oncall_store
                .list_execution_log_timelines(&run.id)
                .await?;
            let mut seen_run_users: HashSet<String> = HashSet::new();

            for step in steps {
                let rule_meta = step
                    .escalation_rule_id
                    .as_deref()
                    .and_then(|id| rule_info.get(&id.to_lowercase()));
                if let Some(ref uid) = step.alerted_user_id {
                    let uid_key = uid.to_lowercase();
                    seen_run_users.insert(uid_key.clone());

                    let matching_user_log = user_logs.iter().find(|ul| {
                        ul.execution_log_id.eq_ignore_ascii_case(&run.id)
                            && ul.user_id.eq_ignore_ascii_case(uid)
                    });
                    let mut channels: Vec<String> = Vec::new();
                    let mut user_ack_at = matching_user_log.and_then(|ul| ul.acknowledged_at);
                    for ut in user_timelines.iter().filter(|ut| {
                        ut.execution_log_id.eq_ignore_ascii_case(&run.id)
                            && ut.user_id.eq_ignore_ascii_case(uid)
                    }) {
                        if let Some(ch) = map_notification_method_to_channel(&ut.channel) {
                            if !channels.iter().any(|c| c == ch) {
                                channels.push(ch.to_string());
                            }
                        }
                        if user_ack_at.is_none() {
                            user_ack_at = ut.acknowledged_at;
                        }
                    }
                    let is_ack = user_ack_at.is_some()
                        || step.status == "Successfully Acknowledged"
                        || step.status == "Acknowledged";
                    let page_status = if is_ack {
                        "Acknowledged"
                    } else {
                        who_was_told_step_status(&step.status)
                    };
                    let under_way = matches!(step.status.as_str(), "Started" | "Executing");

                    let mut page_obj = Map::new();
                    page_obj.insert("id".to_string(), json!(step.id));
                    page_obj.insert("runId".to_string(), json!(run.id));
                    page_obj.insert("policyName".to_string(), json!(policy_name));
                    page_obj.insert("isDirectPage".to_string(), json!(is_direct_page));
                    if let Some((order, name)) = rule_meta {
                        page_obj.insert("levelOrder".to_string(), json!(order));
                        if !name.is_empty() {
                            page_obj.insert("levelName".to_string(), json!(name));
                        }
                    }
                    page_obj.insert("status".to_string(), json!(page_status));
                    page_obj.insert("statusMessage".to_string(), json!(step.status_message));
                    page_obj.insert("channels".to_string(), json!(channels));
                    page_obj.insert("pagedAt".to_string(), json!(step.created_at.to_rfc3339()));
                    if let Some(ack_at) = user_ack_at {
                        page_obj.insert("acknowledgedAt".to_string(), json!(ack_at.to_rfc3339()));
                    }

                    let draft = people_map.entry(uid_key).or_insert_with(|| PersonDraft {
                        user_id: uid.to_lowercase(),
                        name: String::new(),
                        pages: Vec::new(),
                        notifications: Vec::new(),
                        acknowledged_times: Vec::new(),
                        pages_under_way: 0,
                        failed_count: 0,
                    });
                    if under_way {
                        draft.pages_under_way += 1;
                    }
                    if let Some(ack_at) = user_ack_at {
                        draft.acknowledged_times.push(ack_at);
                    }
                    draft.pages.push((step.created_at, Value::Object(page_obj)));
                } else {
                    let mut target_obj = Map::new();
                    target_obj.insert("id".to_string(), json!(step.id));
                    target_obj.insert("runId".to_string(), json!(run.id));
                    target_obj.insert("policyName".to_string(), json!(policy_name));
                    target_obj.insert("isDirectPage".to_string(), json!(is_direct_page));
                    if let Some((order, name)) = rule_meta {
                        target_obj.insert("levelOrder".to_string(), json!(order));
                        if !name.is_empty() {
                            target_obj.insert("levelName".to_string(), json!(name));
                        }
                    }
                    target_obj.insert("statusMessage".to_string(), json!(step.status_message));
                    target_obj.insert("at".to_string(), json!(step.created_at.to_rfc3339()));
                    not_paged_out.push(Value::Object(target_obj));
                }
            }

            // Include any UserOnCallLog rows for this run whose user had no ExecutionLogTimeline row.
            for ul in user_logs
                .iter()
                .filter(|ul| ul.execution_log_id.eq_ignore_ascii_case(&run.id))
            {
                let uid_key = ul.user_id.to_lowercase();
                if !seen_run_users.insert(uid_key.clone()) {
                    continue;
                }
                let mut channels: Vec<String> = Vec::new();
                for ut in user_timelines.iter().filter(|ut| {
                    ut.execution_log_id.eq_ignore_ascii_case(&run.id)
                        && ut.user_id.eq_ignore_ascii_case(&ul.user_id)
                }) {
                    if let Some(ch) = map_notification_method_to_channel(&ut.channel) {
                        if !channels.iter().any(|c| c == ch) {
                            channels.push(ch.to_string());
                        }
                    }
                }
                let page_status = if ul.acknowledged_at.is_some() {
                    "Acknowledged"
                } else {
                    "Paged"
                };
                let mut page_obj = Map::new();
                page_obj.insert("id".to_string(), json!(ul.id));
                page_obj.insert("runId".to_string(), json!(run.id));
                page_obj.insert("policyName".to_string(), json!(policy_name));
                page_obj.insert("isDirectPage".to_string(), json!(is_direct_page));
                page_obj.insert("status".to_string(), json!(page_status));
                page_obj.insert("statusMessage".to_string(), json!(ul.status_message));
                page_obj.insert("channels".to_string(), json!(channels));
                page_obj.insert("pagedAt".to_string(), json!(ul.created_at.to_rfc3339()));
                if let Some(ack_at) = ul.acknowledged_at {
                    page_obj.insert("acknowledgedAt".to_string(), json!(ack_at.to_rfc3339()));
                }
                let draft = people_map.entry(uid_key).or_insert_with(|| PersonDraft {
                    user_id: ul.user_id.to_lowercase(),
                    name: String::new(),
                    pages: Vec::new(),
                    notifications: Vec::new(),
                    acknowledged_times: Vec::new(),
                    pages_under_way: 0,
                    failed_count: 0,
                });
                if let Some(ack_at) = ul.acknowledged_at {
                    draft.acknowledged_times.push(ack_at);
                }
                draft.pages.push((ul.created_at, Value::Object(page_obj)));
            }
        }
    }

    // Group visible notification logs into `people` (when targeting a userId) or `channels`.
    for entry in visible_logs {
        let (kind, channel, ws_type, _) = who_was_told_log_meta(&entry);
        let delivery_status = who_was_told_delivery_status(kind, &entry.status);
        let is_failed = delivery_status == "Failed";
        let workspace_type = entry
            .workspace_type
            .clone()
            .or_else(|| ws_type.map(str::to_string));

        let mut notif = Map::new();
        notif.insert("id".to_string(), json!(entry.id));
        notif.insert("kind".to_string(), json!(kind));
        notif.insert("channel".to_string(), json!(channel));
        notif.insert("status".to_string(), json!(delivery_status));
        notif.insert(
            "logStatus".to_string(),
            json!({ "kind": kind, "status": entry.status }),
        );
        notif.insert("sentAt".to_string(), json!(entry.sent_at.to_rfc3339()));
        notif.insert("isOnCallPage".to_string(), json!(entry.is_on_call_page));
        if matches!(delivery_status, "Failed" | "NotAnswered") {
            if let Some(ref msg) = entry.status_message {
                if !msg.trim().is_empty() {
                    notif.insert("statusMessage".to_string(), json!(msg));
                }
            }
            if let Some(ref code) = entry.error_code {
                if !code.trim().is_empty() {
                    notif.insert("errorCode".to_string(), json!(code.trim()));
                }
            }
        }
        if let Some(ref ws) = workspace_type {
            notif.insert("workspaceType".to_string(), json!(ws));
        }

        if let Some(uid) = entry.user_id.as_deref().filter(|s| !s.trim().is_empty()) {
            let uid_key = uid.to_lowercase();
            let display_name = entry
                .user_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(entry.recipient_label.trim());
            let draft = people_map.entry(uid_key).or_insert_with(|| PersonDraft {
                user_id: uid.to_lowercase(),
                name: display_name.to_string(),
                pages: Vec::new(),
                notifications: Vec::new(),
                acknowledged_times: Vec::new(),
                pages_under_way: 0,
                failed_count: 0,
            });
            if draft.name.is_empty() && !display_name.is_empty() {
                draft.name = display_name.to_string();
            }
            if is_failed {
                draft.failed_count += 1;
            }
            draft
                .notifications
                .push((entry.sent_at, Value::Object(notif)));
        } else {
            let target_name = if kind == "Workspace" {
                entry
                    .channel_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| entry.channel_id.as_deref().filter(|s| !s.trim().is_empty()))
                    .unwrap_or(entry.recipient_label.trim())
            } else {
                entry
                    .address
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(entry.recipient_label.trim())
            };
            let key_part = if kind == "Workspace" {
                entry
                    .channel_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(target_name)
            } else {
                target_name
            };
            let key = format!("{channel}|{}", key_part.to_lowercase());
            let draft = channels_map
                .entry(key.clone())
                .or_insert_with(|| ChannelDraft {
                    key,
                    channel: channel.to_string(),
                    name: target_name.to_string(),
                    workspace_type: workspace_type.clone(),
                    notifications: Vec::new(),
                    failed_count: 0,
                });
            if draft.name.is_empty() && !target_name.is_empty() {
                draft.name = target_name.to_string();
            }
            if is_failed {
                draft.failed_count += 1;
            }
            draft
                .notifications
                .push((entry.sent_at, Value::Object(notif)));
        }
    }

    let mut people_with_sort: Vec<(Option<DateTime<Utc>>, String, Value)> = Vec::new();
    for (_, mut draft) in people_map {
        draft.pages.sort_by_key(|(at, _)| *at);
        draft.notifications.sort_by_key(|(at, _)| *at);
        let first_at = draft
            .pages
            .iter()
            .map(|(at, _)| *at)
            .chain(draft.notifications.iter().map(|(at, _)| *at))
            .min();
        let last_at = draft
            .pages
            .iter()
            .map(|(at, _)| *at)
            .chain(draft.notifications.iter().map(|(at, _)| *at))
            .max();
        let pages_vals: Vec<Value> = draft.pages.into_iter().map(|(_, v)| v).collect();
        let notifs_vals: Vec<Value> = draft.notifications.into_iter().map(|(_, v)| v).collect();
        let status = aggregate_person_status(&pages_vals, &notifs_vals, draft.pages_under_way);
        let mut obj = Map::new();
        obj.insert("userId".to_string(), json!(draft.user_id));
        obj.insert("name".to_string(), json!(draft.name));
        obj.insert("status".to_string(), json!(status));
        obj.insert(
            "firstAt".to_string(),
            json!(first_at.map(|t| t.to_rfc3339()).unwrap_or_default()),
        );
        obj.insert(
            "lastAt".to_string(),
            json!(last_at.map(|t| t.to_rfc3339()).unwrap_or_default()),
        );
        if let Some(ack_at) = draft.acknowledged_times.into_iter().min() {
            obj.insert("acknowledgedAt".to_string(), json!(ack_at.to_rfc3339()));
        }
        obj.insert("pages".to_string(), Value::Array(pages_vals));
        obj.insert("notifications".to_string(), Value::Array(notifs_vals));
        obj.insert("failedCount".to_string(), json!(draft.failed_count));
        let tie_key = format!("{}\u{0}{}", draft.name, draft.user_id);
        people_with_sort.push((first_at, tie_key, Value::Object(obj)));
    }
    people_with_sort.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let people_out: Vec<Value> = people_with_sort.into_iter().map(|(_, _, v)| v).collect();

    let mut channels_with_sort: Vec<(Option<DateTime<Utc>>, String, Value)> = Vec::new();
    for (_, mut draft) in channels_map {
        draft.notifications.sort_by_key(|(at, _)| *at);
        let first_at = draft.notifications.iter().map(|(at, _)| *at).min();
        let last_at = draft.notifications.iter().map(|(at, _)| *at).max();
        let notifs_vals: Vec<Value> = draft.notifications.into_iter().map(|(_, v)| v).collect();
        let status = aggregate_person_status(&[], &notifs_vals, 0);
        let mut obj = Map::new();
        obj.insert("key".to_string(), json!(draft.key));
        obj.insert("channel".to_string(), json!(draft.channel));
        obj.insert("name".to_string(), json!(draft.name));
        if let Some(ws) = draft.workspace_type {
            obj.insert("workspaceType".to_string(), json!(ws));
        }
        obj.insert("status".to_string(), json!(status));
        obj.insert(
            "firstAt".to_string(),
            json!(first_at.map(|t| t.to_rfc3339()).unwrap_or_default()),
        );
        obj.insert(
            "lastAt".to_string(),
            json!(last_at.map(|t| t.to_rfc3339()).unwrap_or_default()),
        );
        obj.insert("notifications".to_string(), Value::Array(notifs_vals));
        obj.insert("failedCount".to_string(), json!(draft.failed_count));
        channels_with_sort.push((first_at, draft.key, Value::Object(obj)));
    }
    channels_with_sort.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let channels_out: Vec<Value> = channels_with_sort.into_iter().map(|(_, _, v)| v).collect();

    Ok(json_no_cache(&json!({
        "recordKind": wire_record_kind,
        "recordId": record_id,
        "checkedAt": state.clock.now().to_rfc3339(),
        "people": people_out,
        "channels": channels_out,
        "notPaged": not_paged_out,
        "runs": runs_out,
        "hiddenNotificationCount": hidden_notification_count,
        "hiddenRunCount": hidden_run_count,
        "isTruncated": false,
    })))
}

const AUTO_REMEDIATION_SUGGESTION_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::AUTO_REMEDIATION_SUGGESTION,
    DatabaseRequestType::Read,
);
const RUNNER_JOB_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::RUNNER_JOB, DatabaseRequestType::Read);
const AI_AGENT_TASK_PULL_REQUEST_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::AI_AGENT_TASK_PULL_REQUEST,
    DatabaseRequestType::Read,
);
const LLM_LOG_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::LLM_LOG, DatabaseRequestType::Read);
const AI_INSIGHT_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::AI_INSIGHT, DatabaseRequestType::Read);
const DATA_SECURITY_AI_PROPOSAL_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::DATA_SECURITY_AI_PROPOSAL,
    DatabaseRequestType::Read,
);
const DATA_SECURITY_AI_DECISION_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::DATA_SECURITY_AI_DECISION,
    DatabaseRequestType::Read,
);
const DATA_SECURITY_ISSUE_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::DATA_SECURITY_ISSUE,
    DatabaseRequestType::Read,
);
const CODE_REPOSITORY_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::CODE_REPOSITORY,
    DatabaseRequestType::Read,
);

const SERVICE_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::SERVICE, DatabaseRequestType::Read);

/// Computes the caller's read permissions across all tables consulted by AI Activity readers.
fn ai_activity_access_for(props: &InteractionProps, project_id: &str) -> AiActivityAccess {
    AiActivityAccess {
        can_read_incidents: INCIDENT_READ.is_held(props, project_id),
        can_read_alerts: ALERT_READ.is_held(props, project_id),
        can_read_fixes: AUTO_REMEDIATION_SUGGESTION_READ.is_held(props, project_id),
        can_read_commands: RUNNER_JOB_READ.is_held(props, project_id),
        can_read_pages: ONCALL_EXECUTION_LOG_READ.is_held(props, project_id),
        can_read_pull_requests: AI_AGENT_TASK_PULL_REQUEST_READ.is_held(props, project_id),
        can_read_models: LLM_LOG_READ.is_held(props, project_id),
        can_read_preventive_insights: AI_INSIGHT_READ.is_held(props, project_id),
        can_read_monitors: MONITOR_READ.is_held(props, project_id),
        can_read_services: SERVICE_READ.is_held(props, project_id),
        can_read_data_security_proposals: DATA_SECURITY_AI_PROPOSAL_READ.is_held(props, project_id),
        can_read_data_security_decisions: DATA_SECURITY_AI_DECISION_READ.is_held(props, project_id),
        can_read_data_security_issues: DATA_SECURITY_ISSUE_READ.is_held(props, project_id),
        can_read_code_repositories: CODE_REPOSITORY_READ.is_held(props, project_id),
    }
}

/// The read permissions of an AI log's subject kind (`"incident"` or `"alert"`).
fn ai_subject_read_access(subject_kind: &str) -> &'static TableAccess {
    if subject_kind == "incident" {
        &INCIDENT_READ
    } else {
        &ALERT_READ
    }
}

/// Builds the map of incidents and alerts in `project_id` that the caller may read, as Node's AI
/// readers read them with the caller's props: their table permissions, private records and, on
/// a server with the app's database service, everything else that service checks - labels and
/// what the caller owns ([`readable_ids_through_service`]).
async fn readable_ai_subjects(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    access: AiActivityAccess,
) -> Result<HashMap<(String, String), ReadableSubject>, DomainError> {
    let teams = caller_teams(state, props, project_id).await;
    let service = state.record_service();
    let mut subjects: HashMap<(String, String), ReadableSubject> = HashMap::new();
    if access.can_read_incidents {
        let incidents: Vec<_> = state
            .incidents_store
            .list_incidents(project_id)
            .await?
            .into_iter()
            .filter(|inc| can_access_related_record(&inc.privacy, project_id, props, &teams))
            .collect();
        let ids = incidents.iter().map(|inc| inc.id.to_lowercase()).collect();
        let readable =
            readable_ids_through_service(service.as_deref(), props, project_id, "Incident", ids)
                .await?;
        for inc in incidents {
            let s = ReadableSubject::from_incident(&inc);
            if readable.as_ref().is_none_or(|ids| ids.contains(&s.id)) {
                subjects.insert(("incident".to_string(), s.id.clone()), s);
            }
        }
    }
    if access.can_read_alerts {
        let alerts: Vec<_> = state
            .incidents_store
            .list_alerts(project_id)
            .await?
            .into_iter()
            .filter(|alert| can_access_related_record(&alert.privacy, project_id, props, &teams))
            .collect();
        let ids = alerts.iter().map(|alert| alert.id.to_lowercase()).collect();
        let readable =
            readable_ids_through_service(service.as_deref(), props, project_id, "Alert", ids)
                .await?;
        for alert in alerts {
            let s = ReadableSubject::from_alert(&alert);
            if readable.as_ref().is_none_or(|ids| ids.contains(&s.id)) {
                subjects.insert(("alert".to_string(), s.id.clone()), s);
            }
        }
    }
    Ok(subjects)
}

/// The ids of `ids` (lower-cased) of `table` the caller may read, read through the app's
/// database service with their props - labels, what they own and private records included - as
/// Node's AI readers read the incidents and alerts their entries are about
/// (`IncidentService.findBy` under the caller's props). A read refused for permission or plan
/// reads none. `None` on a server without the service (the in-memory stores), where the
/// store's own privacy check stands alone.
async fn readable_ids_through_service(
    service: Option<&PgService>,
    props: &InteractionProps,
    project_id: &str,
    table: &str,
    ids: Vec<String>,
) -> Result<Option<HashSet<String>>, DomainError> {
    let Some(service) = service else {
        return Ok(None);
    };
    if ids.is_empty() {
        return Ok(Some(HashSet::new()));
    }
    let descriptor = find_table(table)
        .ok_or_else(|| DomainError::Internal(format!("The schema has no table {table}.")))?;
    let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let query = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        (
            "_id".to_string(),
            json!({ "_type": "Includes", "value": ids }),
        ),
    ]);
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    match service
        .find_by(
            descriptor,
            query,
            Some(&select),
            None,
            0,
            limit,
            props,
            false,
        )
        .await
    {
        Ok(found) => Ok(Some(
            found
                .rows
                .iter()
                .filter_map(|row| row.get("_id").and_then(ou_db_pg::relation_id::read))
                .map(|id| id.to_lowercase())
                .collect(),
        )),
        Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Ok(Some(HashSet::new())),
        Err(error) => Err(error.into()),
    }
}

/// The project's AI log entries whose incident/alert subject is in `subjects`.
async fn readable_ai_logs(
    state: &IncidentsDomainState,
    project_id: &str,
    subjects: &HashMap<(String, String), ReadableSubject>,
) -> Result<Vec<AiActivityLogEntry>, DomainError> {
    let logs = state
        .incidents_store
        .list_ai_activity_logs(project_id)
        .await?
        .into_iter()
        .filter(|log| {
            subjects.contains_key(&(
                log.subject_kind.to_lowercase(),
                log.subject_id.to_lowercase(),
            ))
        })
        .collect();
    Ok(logs)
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

    let access = ai_activity_access_for(&props, &project_id);
    let subjects = readable_ai_subjects(&state, &props, &project_id, access).await?;
    let logs = readable_ai_logs(&state, &project_id, &subjects).await?;
    let body_out = build_logs_response(
        subject_kind,
        &logs,
        &subjects,
        access,
        before,
        kinds.as_deref(),
    );
    Ok(json_no_cache(&body_out))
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

    let now = state.clock.now();
    let window_start = now - Duration::days(AI_INSIGHTS_WINDOW_DAYS);
    let access = ai_activity_access_for(&props, &project_id);
    let subjects = readable_ai_subjects(&state, &props, &project_id, access).await?;
    let logs = readable_ai_logs(&state, &project_id, &subjects).await?;
    let extras = state
        .incidents_store
        .list_ai_activity_extras(&project_id)
        .await?;

    let window_subjects: Vec<ReadableSubject> = subjects
        .values()
        .filter(|s| s.kind == subject_kind && s.created_at >= window_start)
        .cloned()
        .collect();

    let mut monitor_names: HashMap<String, String> = HashMap::new();
    let mut service_names: HashMap<String, String> = HashMap::new();
    if access.can_read_monitors || access.can_read_services {
        for m in state.incidents_store.list_monitors(&project_id).await? {
            if access.can_read_monitors {
                monitor_names.insert(m.id.to_lowercase(), m.name);
            }
        }
        for res in state
            .incidents_store
            .list_affected_resources(&project_id)
            .await?
        {
            if res.kind.eq_ignore_ascii_case("monitor") && access.can_read_monitors {
                monitor_names
                    .entry(res.id.to_lowercase())
                    .or_insert(res.name);
            } else if res.kind.eq_ignore_ascii_case("service") && access.can_read_services {
                service_names
                    .entry(res.id.to_lowercase())
                    .or_insert(res.name);
            }
        }
    }

    let caller_uid = props.user_id.as_deref();
    let body_out = build_insights_response(
        subject_kind,
        now,
        &window_subjects,
        &logs,
        &subjects,
        &monitor_names,
        &service_names,
        &extras,
        access,
        caller_uid,
    );
    Ok(json_no_cache(&body_out))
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
    let body_out = read_ai_outcomes(&state, &props, &project_id).await?;
    Ok(json_no_cache(&body_out))
}

/// What OneUptime AI's work came to across `project_id` (`AiOutcomesReader.read`): the
/// `AiOutcomes` of AI Results, every part read as `props` may read it and a part they may not
/// read left out (null). The route asks it for a signed-in person; the MCP server's
/// `get_ai_outcomes` for its caller, an API key too, as Node's did.
pub async fn read_ai_outcomes(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
) -> Result<Value, DomainError> {
    let project_id = project_id.to_lowercase();
    let project_id = project_id.as_str();
    let now = state.clock.now();
    let access = ai_activity_access_for(props, project_id);
    let subjects = readable_ai_subjects(state, props, project_id, access).await?;
    let logs = readable_ai_logs(state, project_id, &subjects).await?;
    let extras = state
        .incidents_store
        .list_ai_activity_extras(project_id)
        .await?;
    // Data Security is read through the app's database service, which the in-memory stores
    // have none of: there it is left out.
    let data_security = match state.record_service() {
        Some(service) => {
            DataSecurityReads {
                service: &service,
                props,
                project_id,
            }
            .read_all(now)
            .await?
        }
        None => DataSecurityOutcomeRows::default(),
    };
    Ok(build_outcomes_response(
        now,
        &logs,
        &subjects,
        &extras,
        access,
        &data_security,
    ))
}

/// What a records request asks for (`AiOutcomesRecordsReadOptions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiOutcomeRecordsRequest {
    /// One of `AI_OUTCOMES_PARTS`.
    pub part: String,
    /// One of the part's outcomes (`AI_OUTCOMES_PART_OUTCOMES`).
    pub outcome: String,
    /// When the number was counted; now when left out, and never later than now.
    pub window_end: Option<DateTime<Utc>>,
    /// The records the reader already has.
    pub skip: usize,
    /// How many to list (`AI_OUTCOMES_RECORDS_PAGE_SIZE` on the page).
    pub page_size: usize,
}

/// The records one number of AI Results counts (`AiOutcomesReader.readRecords`, #7768): the rows
/// of its part that count under its outcome, newest first, a page at a time, each with what
/// `props` may see of it. Refused (422) for a part they may not read. The part and outcome are
/// checked against Node's lists first.
pub async fn read_ai_outcome_records(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    request: &AiOutcomeRecordsRequest,
) -> Result<Value, DomainError> {
    let project_id = project_id.to_lowercase();
    let project_id = project_id.as_str();
    let part = request.part.as_str();
    let outcome = request.outcome.as_str();
    let is_part_outcome = AI_OUTCOMES_PART_OUTCOMES
        .iter()
        .any(|(name, outcomes)| *name == part && outcomes.contains(&outcome));
    if !is_part_outcome {
        return Err(DomainError::BadData(format!(
            "The outcome must be one of the outcomes of {part}, as the page counts them."
        )));
    }
    let now = state.clock.now();
    let window_end = request.window_end.filter(|end| *end < now).unwrap_or(now);
    let page_size = request.page_size.max(1);

    // The Data Security parts, its verdicts and the leaks have readers of their own.
    if let Some(data_security_part) = DataSecurityPart::of_request(part) {
        let service = state.record_service().ok_or_else(|| {
            DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string())
        })?;
        return DataSecurityReads {
            service: &service,
            props,
            project_id,
        }
        .read_records(
            data_security_part,
            outcome,
            window_end,
            request.skip,
            page_size,
        )
        .await;
    }

    let access = ai_activity_access_for(props, project_id);
    let subjects = readable_ai_subjects(state, props, project_id, access).await?;
    let logs = readable_ai_logs(state, project_id, &subjects).await?;
    let extras = state
        .incidents_store
        .list_ai_activity_extras(project_id)
        .await?;
    build_outcomes_records_response(
        part,
        outcome,
        window_end,
        request.skip,
        page_size,
        &logs,
        &subjects,
        &extras,
        access,
    )
    .ok_or_else(|| DomainError::NotAuthorized(CANNOT_READ_PART_MESSAGE.to_string()))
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

    let request = AiOutcomeRecordsRequest {
        part: part.to_string(),
        outcome: outcome.to_string(),
        window_end,
        skip,
        page_size: AI_OUTCOMES_RECORDS_PAGE_SIZE,
    };
    let body_out = read_ai_outcome_records(&state, &props, &project_id, &request).await?;
    Ok(json_no_cache(&body_out))
}
