//! Wave 3 HTTP API routes (`#13741`):
//! `IncidentAPI`, `IncidentEpisodeAPI`, `IncidentEpisodeMemberAPI`, `AlertAPI`,
//! `AlertEpisodeMemberAPI`, note attachment routes, `PublicNoteApprovalRoutes`,
//! `IncidentPostmortemActionItemAPI`, `IncidentVideoCallAPI`, `AffectedResourceSearchAPI`,
//! `WhoIsToldAPI`, `WhoWasToldAPI`, and `IncidentAlertAiActivityAPI`.

mod ai_activity;
mod episodes_alerts;
mod incidents;
mod postmortem_calls;
mod who_is_told;
mod who_is_told_draft;
mod who_is_told_pg;
mod who_is_told_serialize;
mod who_was_told;

use ai_activity::*;
pub use ai_activity::{read_ai_outcome_records, read_ai_outcomes, AiOutcomeRecordsRequest};
use episodes_alerts::*;
use incidents::*;
use postmortem_calls::*;
use who_is_told::*;
pub(crate) use who_is_told::{monitor_who_is_told, read_monitor_as_caller};
use who_is_told_draft::{who_is_told_draft, NewMonitor};
pub(crate) use who_is_told_serialize::find_readable_ids_via_pg;
use who_was_told::*;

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
use crate::grouping::EPISODE_MEMBERS_ADDED_TOGETHER;
use crate::hooks::{
    actor_root_props, enqueue_episode_members_added_post, raise_episode_severity_via_service,
    sync_episode_after_member_change, sync_episode_count_and_templates,
};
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
    ProviderTranscriptResult, RootCauseSuggestionStatus, StartCodeTaskRequest,
    StateTimelineRecordKind, WhoWasToldEntry,
};
use crate::state_timeline::can_access_related_record;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use ou_ai::code_task::{
    CODE_TASK_ASK_REFUSED_MESSAGE, CODE_TASK_PLAN_REQUIRED_MESSAGE,
    CODE_TASK_REPOSITORY_NOT_FOUND_MESSAGE, CODE_TASK_SUBSCRIPTION_UNPAID_MESSAGE,
};
use ou_base_api::wire_response::encode_row_for_wire;
use ou_db_pg::rbac::{RbacEngine, SUBSCRIPTION_UNPAID_MESSAGE};
use ou_db_pg::record_privacy::{
    private_parent_write_reason, ALERT as PRIV_ALERT, ALERT_EPISODE as PRIV_ALERT_EPISODE,
    INCIDENT as PRIV_INCIDENT, INCIDENT_EPISODE as PRIV_INCIDENT_EPISODE,
};
use ou_db_pg::table_permission::{missing_permission_refusal, ModelPermissions, TitledPermission};
use ou_db_pg::{
    find_table, CreateBy, DatabaseRequestType, DbError, FindBy, InteractionProps, PgRow, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy,
};
use ou_notifications::public_note_approval::PublicNoteKind;
use ou_schema_ir::{table_permissions as ir_table_permissions, TablePermissionsDescriptor};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

use crate::subscriber_audience::{
    build_subscriber_audience, parse_subscriber_audience_request, SUBSCRIBER_AUDIENCE_PERMISSIONS,
    SUBSCRIBER_AUDIENCE_REFUSAL,
};

/// Maximum IDs per batch episode member add (`MAX_EPISODE_MEMBERS_PER_ADD`).
pub const MAX_EPISODE_MEMBERS_PER_ADD: usize = 100;
pub use crate::subscriber_audience::MAX_SUBSCRIBER_AUDIENCE_IDS;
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
pub(super) fn json_never_kept(value: &Value) -> Response {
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
pub(super) async fn get_record_access(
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
pub(super) async fn post_owner_rule_preview(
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
pub(super) fn mount_public_note_approval_routes(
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

pub(super) async fn caller_teams(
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

pub(super) fn parse_body_obj(body: Option<Json<Value>>) -> Map<String, Value> {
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
pub(super) fn reaches_child_of(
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
pub(super) fn read_body_id(value: Option<&Value>, what: &str) -> Result<String, DomainError> {
    match value {
        Some(Value::String(text)) if is_uuid_text(text) => Ok(text.to_lowercase()),
        _ => Err(DomainError::BadData(format!(
            "Say which {what} you mean: its id is missing or is not an id."
        ))),
    }
}

/// The text of an ID as `IncidentAPI.parseObjectID` reads one: a string, or a serialized
/// `ObjectID` (`{"_type": "ObjectID", "value": ...}`). Any other value is no ID.
pub(crate) fn id_text(value: &Value) -> Option<&str> {
    if let Some(text) = value.as_str() {
        return Some(text);
    }
    if value.get("_type").and_then(Value::as_str) != Some("ObjectID") {
        return None;
    }
    value.get("value").and_then(Value::as_str)
}

pub(crate) fn parse_uuid_list(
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
pub(super) const MONITOR_TYPES: &[&str] = &[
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

/// `IncidentInternalNote` create permissions.
const INCIDENT_INTERNAL_NOTE_CREATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_INTERNAL_NOTE,
    DatabaseRequestType::Create,
);

/// `IncidentPublicNote` create permissions.
const INCIDENT_PUBLIC_NOTE_CREATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_PUBLIC_NOTE,
    DatabaseRequestType::Create,
);

/// `AlertInternalNote` create permissions.
const ALERT_INTERNAL_NOTE_CREATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ALERT_INTERNAL_NOTE,
    DatabaseRequestType::Create,
);

/// `ScheduledMaintenanceInternalNote` create permissions.
const SCHEDULED_MAINTENANCE_INTERNAL_NOTE_CREATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::SCHEDULED_MAINTENANCE_INTERNAL_NOTE,
    DatabaseRequestType::Create,
);

/// `ScheduledMaintenancePublicNote` create permissions.
const SCHEDULED_MAINTENANCE_PUBLIC_NOTE_CREATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::SCHEDULED_MAINTENANCE_PUBLIC_NOTE,
    DatabaseRequestType::Create,
);

pub(super) fn file_response(file: crate::state::FileRecord) -> Response {
    let mut resp = (StatusCode::OK, file.bytes).into_response();
    if let Ok(ct) = HeaderValue::from_str(&file.file_type) {
        resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    apply_no_cache_headers(&mut resp);
    resp
}

/// What a project that switched AI off is told (`AIService.AI_DISABLED_MESSAGE`).
pub(super) const AI_DISABLED_MESSAGE: &str =
    "AI features are disabled for this project. Enable them in Project Settings → AI → AI Features.";

/// The project AI kill switch (`AIService.assertProjectAIEnabled`): both refusals are
/// `BadDataException`s, a project with no row included.
pub(super) async fn assert_project_ai_enabled(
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
pub(super) async fn refuse_while_off(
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
pub(super) async fn require_credentials_while_on(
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

/// `IncidentEpisode` update permissions.
const INCIDENT_EPISODE_UPDATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::INCIDENT_EPISODE,
    DatabaseRequestType::Update,
);

/// `CodeRepository` read permissions.
pub(super) const CODE_REPOSITORY_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::CODE_REPOSITORY,
    DatabaseRequestType::Read,
);

/// `CodeRepository` update permissions (`CodeTaskAccess.canAskInRepository`).
pub(super) const CODE_REPOSITORY_UPDATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::CODE_REPOSITORY,
    DatabaseRequestType::Update,
);

/// Returns the `PgService` used for per-record RBAC and mutations: the server's registered
/// `record_service` when wired, or a `PgService` over `incidents_store.pg_pool()` in PG tests.
pub(super) fn pg_service_for_request(state: &IncidentsDomainState) -> Option<Arc<PgService>> {
    if let Some(service) = state.record_service() {
        return Some(service);
    }
    state
        .incidents_store
        .pg_pool()
        .map(|pool| Arc::new(active_incidents_pg_service(pool, state)))
}

/// Enforces per-record `Read` RBAC (label allow/block, `PermissionScope::Owned`, and
/// unpaid-subscription lockout) via `PgService::find_by` when backed by PostgreSQL
/// (`#16600` / `R3-T7-03`).
pub(super) async fn assert_record_readable_via_pg(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    table_name: &str,
    record_id: &str,
    not_found_err: impl FnOnce() -> DomainError,
) -> Result<(), DomainError> {
    if props.is_subscription_unpaid && !props.is_root && !props.is_master_admin {
        return Err(DomainError::NotAuthorized(
            SUBSCRIPTION_UNPAID_MESSAGE.to_string(),
        ));
    }
    let Some(service) = pg_service_for_request(state) else {
        return Ok(());
    };
    let Some(table) = find_table(table_name) else {
        return Ok(());
    };
    let mut caller_props = props.clone();
    caller_props.tenant_id = Some(project_id.to_string());
    caller_props.is_multi_tenant_request = false;
    let query = Map::from_iter([
        ("_id".to_string(), json!(record_id)),
        ("projectId".to_string(), json!(project_id)),
    ]);
    let select = Map::from_iter([("_id".to_string(), json!(true))]);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            1,
            &caller_props,
            false,
        )
        .await
        .map_err(DomainError::from)?;
    if found.rows.is_empty() {
        return Err(not_found_err());
    }
    Ok(())
}

/// Enforces per-record `Update` RBAC (label allow/block, `PermissionScope::Owned`, and
/// unpaid-subscription lockout) via `PgService::find_one_updatable_by_id` when backed by
/// PostgreSQL (`#16598`, `#16600`).
pub(super) async fn assert_record_updatable_via_pg(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    table_name: &str,
    record_id: &str,
    not_found_err: impl FnOnce() -> DomainError,
    forbidden_err: impl FnOnce(String) -> DomainError,
) -> Result<(), DomainError> {
    if props.is_subscription_unpaid && !props.is_root && !props.is_master_admin {
        return Err(DomainError::NotAuthorized(
            SUBSCRIPTION_UNPAID_MESSAGE.to_string(),
        ));
    }
    let Some(service) = pg_service_for_request(state) else {
        return Ok(());
    };
    let Some(table) = find_table(table_name) else {
        return Ok(());
    };
    let Ok(record_uuid) = Uuid::parse_str(record_id) else {
        return Err(not_found_err());
    };
    let mut caller_props = props.clone();
    caller_props.tenant_id = Some(project_id.to_string());
    caller_props.is_multi_tenant_request = false;
    let select = Map::from_iter([("_id".to_string(), json!(true))]);
    match service
        .find_one_updatable_by_id(table, record_uuid, &select, &caller_props)
        .await
    {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(not_found_err()),
        Err(DbError::NotAuthorized(msg)) => Err(forbidden_err(msg)),
        Err(other) => Err(DomainError::from(other)),
    }
}

#[cfg(test)]
mod routes_coverage_tests;
