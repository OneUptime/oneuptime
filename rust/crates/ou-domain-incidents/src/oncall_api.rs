//! Wave 4 On-Call HTTP API Routes (`#13742`).
//!
//! Mounts all custom Wave 4 endpoints under `/api` (or root depending on parent router):
//! - `OnCallDutyPolicyAPI`: `GET /on-call-duty-policy/current-on-duty-escalation-policies`
//! - `OnCallDutyPolicyScheduleAPI`:
//!   - `GET /on-call-duty-policy-schedule/:id/layers`
//!   - `POST /on-call-duty-policy-schedule/:id/save-layers` (**409 Conflict** on stale version)
//! - `OnCallDutyPolicyTimeLogAPI`: `POST /on-call-duty-policy-time-log/minutes-by-user`
//! - `OnCallDutyPolicyUserOverrideAPI`: `POST .../add-access`, `POST .../:id/end-now`
//! - `OnCallPagePassOnAPI`:
//!   - `GET|POST /on-call-page/pass-on/:recordType/:recordId`
//!   - `POST /on-call-page/acknowledge/:recordType/:recordId`
//!   - `GET|POST /on-call-page/seen/:recordType/:recordId` (observer seen; NEVER acknowledges record)
//! - `OnCallReadinessAPI`:
//!   - `GET /on-call-readiness/policy/:policyId`
//!   - `GET /on-call-readiness/project`
//!   - `GET /on-call-readiness/user/:userId`
//!   - `POST /on-call-readiness/send-setup-reminder`
//! - `OnCallScheduleTimelineAPI`: `GET /on-call-schedule-timeline`
//! - `OnCallTestPageAPI`:
//!   - `POST /on-call-test-page/{preview,page-person,page-policy,fire-drill/preview,fire-drill/start}`
//!   - `GET /on-call-test-page/fire-drill/last/:monitorId`
//!   - `GET|POST /on-call-test-page/acknowledge/:userOnCallLogTimelineId`
//!   - `GET /on-call-test-page/result/:executionLogId`
//! - `UserOnCallLogTimelineAPI` (`/user-notification-log-timeline`):
//!   - `POST .../call/gather-input/:itemId` (Twilio's keypad callback, signed by Twilio with
//!     an account of the project's or the server's: `call_keypad`)
//!   - `GET .../acknowledge-page/:itemId` and `GET .../acknowledge/:itemId` (the page, which
//!     acknowledges nothing), `POST .../acknowledge/:itemId` (with the page's own token)
//!   - `GET .../pass-on-page/:itemId`, `POST .../pass-on/:itemId` (with the page's own token)
//! - `PagingLadderAPI`: `POST /paging-ladder/{apply-default,apply}`
//! - `HolidayCalendarAPI`: `POST /holiday-calendar/:id/read-now`

use crate::call_keypad::{answer_keypad_press, KeypadPress};
use crate::escalation::{
    ExecutionLogRecord, ExecutionLogTimelineRecord, OnCallDutyPolicyStatus, PassOnOutcome,
    PassOnRefusal, StartExecutionRequest, TriggeredRecordKind, UserNotificationExecutionStatus,
    UserOnCallLogRecord, UserOnCallLogTimelineRecord, PAGE_SCHEDULED_MESSAGE,
    SENDING_NOTIFICATION_TO_USER_MESSAGE,
};
use crate::fire_drill::{
    build_who_is_told_from_monitor, failure_to_preview, failure_to_start, fire_drill_event,
    fire_drill_failures, fire_drill_policies, fire_drill_severity_id, read_fire_drill_event_key,
    read_object_id, MonitorWhoIsToldContext, WhoIsToldResult,
    ON_CALL_FIRE_DRILL_EVENT_KEY_MISSING_MESSAGE, ON_CALL_FIRE_DRILL_NOT_ALLOWED_MESSAGE,
};
use crate::incidents_api::{is_uuid_text, TableAccess, MONITOR_READ};
use crate::link_pages::{
    handle_acknowledge_post, handle_pass_on_post, render_acknowledge_page, render_pass_on_page,
};
use crate::page_links::PAGE_LINK_TOKEN_PARAM;
use crate::schedule_layers_save::{
    parse_save_layers_request, plan_save_layers, unchanged_request, ScheduleLayersSavePlan,
};
use crate::schedule_math::{
    group_events_into_timeline_shifts, schedule_on_call_hours, ScheduleLayersSaveUtil,
    ScheduleResolution, SimulationCaps, TimelineShift, UserOverrideRecord, UtcInterval,
};
use crate::state::{
    assert_authenticated_project_member, assert_authenticated_project_principal,
    assert_credential_can_write, assert_credentials_present, assert_tenant_scoped,
    authenticate_http, holds_any_permission, json_no_cache, parse_uuid, schedule_layers_state_of,
    DomainError, FireDrillRecord, IncidentsDomainState, OnCallPolicyRecord, OnCallRuleKind,
    OnCallScheduleRecord, PagingLadderStep, ProjectReadinessSettings, ReadinessCoverageCellRecord,
    ReadinessMethodRecord, StoredScheduleLayer, StoredScheduleLayerUser, TeamRecord,
    UserReadinessProfile, SCHEDULE_LAYERS_CONFLICT_MESSAGE,
};
use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, Query, RawQuery, State};
use axum::http::{header, HeaderMap};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, SecondsFormat, Timelike, Utc};
use ou_db_pg::rbac::{plan_required_message, PLAN_UNKNOWN_MESSAGE, SUBSCRIPTION_UNPAID_MESSAGE};
use ou_db_pg::service::AuditEvent;
use ou_db_pg::table_permission::{
    assert_can_operate_on_table, check_model_permissions, ModelPermissions,
};
use ou_db_pg::{DatabaseRequestType, InteractionProps, PermissionScope, PlanType};
use ou_schema_ir::table_permissions as ir_table_permissions;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// Who may read the project's on-call time logs: the read permissions of
/// `OnCallDutyPolicyTimeLog` (`Models/DatabaseModels/OnCallDutyPolicyTimeLog.ts`), which
/// `OnCallDutyPolicyTimeLogAPI.ts` asks with `assertCanReadTable`.
const TIME_LOG_READ_PERMS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "OnCallAdmin",
    "OnCallMember",
    "OnCallViewer",
    "ReadOnCallDutyPolicyTimeLog",
];

/// Who may act on another member: send them a test page or a setup reminder
/// (`OnCallTestPageService.ts`, `ON_CALL_TEST_PAGE_FOR_MEMBER_PERMISSIONS`, which is
/// `OnCallReadinessAPI.ts`'s `SETUP_REMINDER_PERMISSIONS`).
const ACT_ON_MEMBER_PERMS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "OnCallAdmin",
    "EditProjectOnCallDutyPolicy",
];

/// Who may test an on-call policy: who may edit it, the update permissions of
/// `OnCallDutyPolicy` (`TestSendAccess.assertMaySendTestOfSetting`).
const POLICY_EDIT_PERMS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "OnCallAdmin",
    "OnCallMember",
    "EditProjectOnCallDutyPolicy",
];

/// Who may change another member's paging ladder (`PagingLadderDefault.ts`,
/// `PAGING_LADDER_ADMIN_PERMISSIONS`).
const PAGING_LADDER_ADMIN_PERMS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "EditProjectUserNotificationRule",
];

/// Who may update a holiday calendar, and so read it now: its update permissions
/// (`Models/DatabaseModels/HolidayCalendar.ts`), which `findOneUpdatableById` asks.
const HOLIDAY_CALENDAR_UPDATE_PERMS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "OnCallAdmin",
    "OnCallMember",
    "EditProjectOnCallDutyPolicySchedule",
];

/// `OnCallTestPageAPI.ts`, `ON_CALL_TEST_POLICY_NOT_ALLOWED_MESSAGE`.
const TEST_POLICY_NOT_ALLOWED: &str =
    "You can test an on-call policy you can edit. Ask a Project Admin, or an owner of the policy.";

/// `PagingLadderService.ts`, `PAGING_LADDER_NOT_ALLOWED_MESSAGE`.
const PAGING_LADDER_NOT_ALLOWED: &str = "You can change your own ladder. To change a member's, ask a Project Admin, or someone who may edit members' notification rules.";

/// `HolidayCalendarAPI.ts`, `HOLIDAY_CALENDAR_NOT_FOUND_MESSAGE`: a calendar the caller may
/// not update is answered as missing.
const HOLIDAY_CALENDAR_NOT_FOUND: &str =
    "Holiday calendar not found, or you do not have access to it.";

/// Who may read an override, and so find it to end it: the read permissions of
/// `OnCallDutyPolicyUserOverride` (`Models/DatabaseModels/OnCallDutyPolicyUserOverride.ts`).
const OVERRIDE_READ_PERMS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "OnCallAdmin",
    "OnCallMember",
    "OnCallViewer",
    "ReadOnCallDutyPolicyUserOverride",
];

/// Who may change an override, and so end it: its update permissions, but
/// `ManageTeamOnCallDutyPolicyUserOverride`, which reaches only the overrides of policies the
/// holder's team owns (`@OwnedThrough`), a scope this port does not read.
const OVERRIDE_UPDATE_PERMS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "OnCallAdmin",
    "OnCallMember",
    "EditOnCallDutyPolicyUserOverride",
];

/// Who may add an override for somebody else (`add-access`'s own answer, which Node words as
/// the policies the caller may add one on).
const OVERRIDE_WRITE_PERMS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "CreateOnCallDutyPolicyUserOverride",
    "EditOnCallDutyPolicyUserOverride",
];

/// Who may read a test page's result besides who sent it and who it paged: who may read the
/// project's on-call execution logs (`OnCallTestPageService.ts`,
/// `ON_CALL_TEST_PAGE_RESULT_READ_PERMISSIONS`).
const TEST_PAGE_RESULT_READ_PERMS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "OnCallAdmin",
    "OnCallMember",
    "OnCallViewer",
    "ReadProjectOnCallDutyPolicyExecutionLog",
];

/// The refusal of a caller who may not do something in the project, in the words every
/// route's is (`CommonAPI.assertResourceBelongsToProject`), so it tells nothing apart.
const NOT_AUTHORIZED: &str = "You are not authorized to access this project's data.";

/// `HOLIDAY_CALENDAR_READ_NOW_COOLDOWN_IN_SECONDS`: a calendar is read at most this often.
const HOLIDAY_READ_COOLDOWN_SECS: i64 = 30;
/// `HOLIDAY_CALENDAR_READ_TOO_SOON_MESSAGE`.
const HOLIDAY_READ_TOO_SOON: &str =
    "This calendar was read a moment ago. Try again in a few seconds.";
/// `HOLIDAY_CALENDAR_NO_LINK_MESSAGE`.
const HOLIDAY_CALENDAR_NO_LINK: &str =
    "This calendar has no link to read. Add one, or type its holidays in.";
/// Setup reminder quiet window: 24 hours (`OnCallSetupReminderService.REMINDER_WINDOW_IN_SECONDS`).
const SETUP_REMINDER_COOLDOWN_SECS: i64 = 24 * 60 * 60;
/// Valkey namespace for setup-reminder throttling (`REMINDER_THROTTLE_NAMESPACE`).
const SETUP_REMINDER_THROTTLE_NAMESPACE: &str = "oncall-setup-reminder";
/// Max recipients in one batch setup-reminder request (`SETUP_REMINDER_MAX_RECIPIENTS`).
const SETUP_REMINDER_MAX_RECIPIENTS: usize = 250;
/// Short TTL for cached on-call readiness answers (seconds).
const READINESS_CACHE_TTL_SECS: i64 = 10;
/// Default page size for paged readiness summaries (`READINESS_PAGE_SIZE_DEFAULT`).
const READINESS_PAGE_SIZE_DEFAULT: usize = 100;
/// Maximum page size for paged readiness summaries (`READINESS_PAGE_SIZE_MAX`).
const READINESS_PAGE_SIZE_MAX: usize = 500;

/// Mounts all Wave 4 On-Call custom routes.
pub fn router() -> Router<Arc<IncidentsDomainState>> {
    Router::new()
        // OnCallDutyPolicyAPI
        .route(
            "/on-call-duty-policy/current-on-duty-escalation-policies",
            get(current_on_duty_escalation_policies),
        )
        // OnCallDutyPolicyScheduleAPI
        .route(
            "/on-call-duty-policy-schedule/{id}/layers",
            get(get_schedule_layers),
        )
        .route(
            "/on-call-duty-policy-schedule/{id}/save-layers",
            post(save_schedule_layers),
        )
        // OnCallDutyPolicyTimeLogAPI
        .route(
            "/on-call-duty-policy-time-log/minutes-by-user",
            post(time_log_minutes_by_user),
        )
        // OnCallDutyPolicyUserOverrideAPI
        .route(
            "/on-call-duty-policy-user-override/add-access",
            post(override_add_access),
        )
        .route(
            "/on-call-duty-policy-user-override/{id}/end-now",
            post(override_end_now),
        )
        // OnCallPagePassOnAPI (Mobile + Web)
        .route(
            "/on-call-page/pass-on/{recordType}/{recordId}",
            get(get_pass_on_options).post(post_pass_on),
        )
        .route(
            "/on-call-page/acknowledge/{recordType}/{recordId}",
            post(post_acknowledge_page),
        )
        .route(
            "/on-call-page/seen/{recordType}/{recordId}",
            get(get_seen_status).post(post_mark_seen),
        )
        // OnCallReadinessAPI
        .route(
            "/on-call-readiness/policy/{policyId}",
            get(readiness_policy),
        )
        .route("/on-call-readiness/project", get(readiness_project))
        .route("/on-call-readiness/user/{userId}", get(readiness_user))
        .route(
            "/on-call-readiness/send-setup-reminder",
            post(readiness_send_setup_reminder),
        )
        // OnCallScheduleTimelineAPI
        .route("/on-call-schedule-timeline", get(get_schedule_timeline))
        // OnCallTestPageAPI
        .route("/on-call-test-page/preview", post(test_page_preview))
        .route("/on-call-test-page/page-person", post(test_page_person))
        .route("/on-call-test-page/page-policy", post(test_page_policy))
        .route(
            "/on-call-test-page/fire-drill/preview",
            post(fire_drill_preview),
        )
        .route(
            "/on-call-test-page/fire-drill/start",
            post(fire_drill_start),
        )
        .route(
            "/on-call-test-page/fire-drill/last/{monitorId}",
            get(fire_drill_last),
        )
        .route(
            "/on-call-test-page/acknowledge/{userOnCallLogTimelineId}",
            get(test_page_acknowledge_get).post(test_page_acknowledge_post),
        )
        .route(
            "/on-call-test-page/result/{executionLogId}",
            get(test_page_result),
        )
        // UserOnCallLogTimelineAPI
        .route(
            "/user-notification-log-timeline/call/gather-input/{itemId}",
            post(timeline_call_gather_input),
        )
        .route(
            "/user-notification-log-timeline/acknowledge-page/{itemId}",
            get(timeline_acknowledge_page),
        )
        // Opened rather than sent - an old page's button, or a mail scanner following the
        // links - the acknowledge link acknowledges nothing: it shows the page whose button
        // does (`UserOnCallLogTimelineAPI`).
        .route(
            "/user-notification-log-timeline/acknowledge/{itemId}",
            get(timeline_acknowledge_page).post(timeline_acknowledge),
        )
        .route(
            "/user-notification-log-timeline/pass-on-page/{itemId}",
            get(timeline_pass_on_page),
        )
        .route(
            "/user-notification-log-timeline/pass-on/{itemId}",
            post(timeline_pass_on),
        )
        // PagingLadderAPI
        .route(
            "/paging-ladder/apply-default",
            post(paging_ladder_apply_default),
        )
        .route("/paging-ladder/apply", post(paging_ladder_apply))
        // HolidayCalendarAPI
        .route(
            "/holiday-calendar/{id}/read-now",
            post(holiday_calendar_read_now),
        )
}

async fn resolve_auth(
    state: &IncidentsDomainState,
    headers: &HeaderMap,
) -> Result<InteractionProps, DomainError> {
    authenticate_http(
        state.auth_resolver.as_ref(),
        headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await
}

// ============================================================================
// 1. OnCallDutyPolicyAPI
// ============================================================================

/// The escalation rules the caller is on duty for now, in the tenant project.
///
/// Not yet Node's answer: `OnCallDutyPolicyAPI` answers the rule-user, rule-team and
/// rule-schedule rows naming the caller (`escalationRulesByUser`, `...ByTeam`,
/// `...BySchedule`), with the `is-multi-tenant-query` header for every project they may
/// open. This store keeps a rule's people, teams and schedules as lists, not rows, so the
/// route answers each policy with the rules whose targets now include the caller, a port
/// left to do.
async fn current_on_duty_escalation_policies(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, user_id) = assert_authenticated_project_member(&props)?;
    state
        .assert_product_enabled(Some(&project_id), "OnCall")
        .await?;

    let now = state.clock.now();
    let policies = state.oncall_store.list_policies(&project_id).await?;
    let overrides: Vec<UserOverrideRecord> = state
        .oncall_store
        .list_overrides(&project_id)
        .await?
        .into_iter()
        .map(|o| o.record)
        .collect();
    let empty_passed = HashSet::new();

    let mut on_duty = Vec::new();
    for pol in policies {
        let rules = state.oncall_store.list_escalation_rules(&pol.id).await?;
        let mut matched_rule_ids = Vec::new();
        for rule in &rules {
            let (targets, _) = state
                .escalation_engine
                .resolve_rule_targets(&pol, rule, &overrides, &empty_passed, now)
                .await?;
            if targets.iter().any(|u| u.eq_ignore_ascii_case(&user_id)) {
                matched_rule_ids.push(rule.id.clone());
            }
        }
        if !matched_rule_ids.is_empty() {
            on_duty.push(json!({
                "policyId": pol.id,
                "policyName": pol.name,
                "escalationRuleIds": matched_rule_ids,
            }));
        }
    }

    Ok(json_no_cache(&json!({
        "onCallDutyPolicies": on_duty,
        "evaluatedAt": now,
    })))
}

// ============================================================================
// 2. OnCallDutyPolicyScheduleAPI (`layers` & `save-layers` w/ 409 Conflict)
// ============================================================================

/// `OnCallDutyPolicySchedule` read permissions.
const ONCALL_POLICY_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY,
    DatabaseRequestType::Read,
);

const ONCALL_SCHEDULE_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE,
    DatabaseRequestType::Read,
);

/// `OnCallDutyPolicyScheduleLayer` read permissions, which its people
/// (`OnCallDutyPolicyScheduleLayerUser`) share.
const ONCALL_SCHEDULE_LAYER_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE_LAYER,
    DatabaseRequestType::Read,
);

/// `OnCallDutyPolicyScheduleLayer` delete permissions.
const ONCALL_SCHEDULE_LAYER_DELETE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE_LAYER,
    DatabaseRequestType::Delete,
);

/// `OnCallDutyPolicyScheduleLayer` update permissions, which its `order` column takes too.
const ONCALL_SCHEDULE_LAYER_UPDATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE_LAYER,
    DatabaseRequestType::Update,
);

/// `OnCallDutyPolicyScheduleLayerUser` delete permissions: a layer's.
const ONCALL_SCHEDULE_LAYER_USER_DELETE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE_LAYER_USER,
    DatabaseRequestType::Delete,
);

/// `OnCallDutyPolicyScheduleLayerUser` update permissions: a layer's.
const ONCALL_SCHEDULE_LAYER_USER_UPDATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE_LAYER_USER,
    DatabaseRequestType::Update,
);

/// `OnCallDutyPolicyScheduleLayerUser` create permissions, which each column it writes takes
/// too.
const ONCALL_SCHEDULE_LAYER_USER_CREATE: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE_LAYER_USER,
    DatabaseRequestType::Create,
);

/// What a schedule that is not there, or not the caller's to read, is answered with
/// (`${singularName} not found.`).
const SCHEDULE_NOT_FOUND: &str = "On-Call Schedule not found.";

/// As much of a refused value as a refusal repeats (`refusedValue`): its first 80 UTF-16
/// units, never half of a character, then "…".
fn refused_value(text: &str) -> String {
    const MAX_REFUSED_VALUE_LENGTH: usize = 80;
    if text.encode_utf16().count() <= MAX_REFUSED_VALUE_LENGTH {
        return text.to_string();
    }
    let mut units = 0;
    let mut cut: String = text
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= MAX_REFUSED_VALUE_LENGTH
        })
        .collect();
    cut.push('\u{2026}');
    cut
}

/// The id a route names, lower-cased (`ObjectID.validateUUID`): a UUID as it was sent, or a
/// 400 that repeats what was.
fn validate_route_id(id: &str) -> Result<String, DomainError> {
    if is_uuid_text(id) {
        return Ok(id.to_lowercase());
    }
    Err(DomainError::BadData(format!(
        "Invalid ID format: \"{}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").",
        refused_value(id)
    )))
}

/// Resolves all team IDs the caller belongs to in `project_id` (combining session claims and
/// stored team memberships, lowercased).
async fn caller_team_ids_for_schedule(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
) -> HashSet<String> {
    let mut teams: HashSet<String> = props
        .user_team_ids
        .iter()
        .map(|t| t.to_lowercase())
        .collect();
    if let Some(uid) = props.user_id.as_deref() {
        if let Ok(project_teams) = state.oncall_store.list_teams(project_id).await {
            for team in project_teams {
                if team
                    .member_user_ids
                    .iter()
                    .any(|m| m.eq_ignore_ascii_case(uid))
                {
                    teams.insert(team.id.to_lowercase());
                }
            }
        }
    }
    teams
}

/// Whether the caller owns `schedule` directly (`owner_user_ids`) or through one of `teams`
/// (`owner_team_ids`).
fn caller_owns_schedule(
    schedule: &OnCallScheduleRecord,
    props: &InteractionProps,
    teams: &HashSet<String>,
) -> bool {
    let owns_by_user = props.user_id.as_deref().is_some_and(|uid| {
        schedule
            .owner_user_ids
            .iter()
            .any(|ou| ou.eq_ignore_ascii_case(uid))
    });
    let owns_by_team = schedule
        .owner_team_ids
        .iter()
        .any(|ot| teams.contains(&ot.to_lowercase()));
    owns_by_user || owns_by_team
}

/// Whether the caller's grants for `access` reach `schedule`, honouring project-wide grants,
/// owner-scoped grants (`PermissionScope::Owned`), label-scoped grants (`label_ids`), and
/// label-scoped or unlabelled block permissions (`#13928`).
fn schedule_reached_by_access(
    props: &InteractionProps,
    project_id: &str,
    access: &TableAccess,
    schedule: &OnCallScheduleRecord,
    teams: &HashSet<String>,
) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    let permissions = access.names();
    let Some((_, tenant)) = props
        .user_tenant_access_permission
        .iter()
        .find(|(t, _)| t.eq_ignore_ascii_case(project_id))
    else {
        return false;
    };
    if tenant.is_sso_sign_in_awaited {
        return false;
    }
    let sched_labels: HashSet<String> = schedule
        .label_ids
        .iter()
        .map(|l| l.to_lowercase())
        .collect();
    // Any matching block permission (unlabelled, or naming a label attached to this schedule) wins.
    let blocked = tenant.permissions.iter().any(|row| {
        row.is_block_permission
            && permissions.contains(&row.permission.as_str())
            && (row.label_ids.is_empty()
                || row
                    .label_ids
                    .iter()
                    .any(|l| sched_labels.contains(&l.to_lowercase())))
    });
    if blocked {
        return false;
    }
    let owns = caller_owns_schedule(schedule, props, teams);
    tenant.permissions.iter().any(|row| {
        if row.is_block_permission || !permissions.contains(&row.permission.as_str()) {
            return false;
        }
        let is_owned_only = row.scope == Some(PermissionScope::Owned);
        let has_labels = !row.label_ids.is_empty();
        if !is_owned_only && !has_labels {
            return true;
        }
        let label_matches = !has_labels
            || row
                .label_ids
                .iter()
                .any(|l| sched_labels.contains(&l.to_lowercase()));
        let owner_matches = !is_owned_only || owns;
        label_matches && owner_matches
    })
}

/// The schedule `id` of the caller's project, narrowed by the caller's owner and label read
/// grants (`ScheduleLayersSave`: one they may not read is answered as missing).
async fn read_schedule_of_project(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    sched_id: &str,
    project_id: &str,
    teams: &HashSet<String>,
) -> Result<OnCallScheduleRecord, DomainError> {
    let sched = state
        .oncall_store
        .get_schedule(sched_id)
        .await?
        .filter(|s| s.project_id.eq_ignore_ascii_case(project_id))
        .ok_or_else(|| DomainError::NotFound(SCHEDULE_NOT_FOUND.to_string()))?;
    if !schedule_reached_by_access(props, project_id, &ONCALL_SCHEDULE_READ, &sched, teams) {
        return Err(DomainError::NotFound(SCHEDULE_NOT_FOUND.to_string()));
    }
    Ok(sched)
}

/// `GET /on-call-duty-policy-schedule/:id/layers` (`ScheduleLayersSave.read`): the layers as
/// a save that changes nothing, with the version they are at - what an API caller or
/// Terraform changes and sends back to `save-layers`.
async fn get_schedule_layers(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let sched_id = validate_route_id(&id)?;
    // `ScheduleLayersSave.read`: the schedule, then its layers and their people, read with
    // the caller's props (including owner & label scoping).
    ONCALL_SCHEDULE_READ.assert_held(&props, &project_id, "read")?;
    let teams = caller_team_ids_for_schedule(&state, &props, &project_id).await;
    let sched = read_schedule_of_project(&state, &props, &sched_id, &project_id, &teams).await?;
    ONCALL_SCHEDULE_LAYER_READ.assert_held(&props, &project_id, "read")?;
    Ok(json_no_cache(&unchanged_request(
        &schedule_layers_state_of(&sched),
    )))
}

/// Checks `CallerPlan` / `@TableBillingAccessControl` for `OnCallDutyPolicyScheduleLayer` and
/// `OnCallDutyPolicyScheduleLayerUser` (`PlanType::Growth`; deletes allowed below plan as
/// downgrade leftovers, creates & order updates require Growth; unpaid subscription -> 402).
fn check_schedule_layers_billing_plan(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    plan: &ScheduleLayersSavePlan,
) -> Result<(), DomainError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    if props.is_subscription_unpaid {
        return Err(DomainError::PaymentRequired(
            SUBSCRIPTION_UNPAID_MESSAGE.to_string(),
        ));
    }
    let has_create_or_update = !plan.layer_user_creates.is_empty()
        || (plan.layer_order_updates_are_moves && !plan.layer_order_updates.is_empty())
        || !plan.layer_user_moves.is_empty();
    if !has_create_or_update {
        return Ok(());
    }
    match props.current_plan {
        Some(current) if current.satisfies(PlanType::Growth) => Ok(()),
        Some(_) => Err(DomainError::PaymentRequired(plan_required_message(
            PlanType::Growth,
        ))),
        None if state.is_billing_enabled() => {
            Err(DomainError::NotAuthorized(PLAN_UNKNOWN_MESSAGE.to_string()))
        }
        None => Ok(()),
    }
}

/// Builds Node's `CreateScopePermission` refusal sentence when a caller's `create` grant on
/// `OnCallDutyPolicyScheduleLayerUser` does not reach `schedule` (honouring label-limited vs
/// owner-limited vs combined grants).
async fn format_layer_user_create_scope_refusal(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
) -> String {
    let permissions = ONCALL_SCHEDULE_LAYER_USER_CREATE.names();
    let mut granted_label_ids: Vec<String> = Vec::new();
    let mut has_owned_grant = false;
    if let Some((_, tenant)) = props
        .user_tenant_access_permission
        .iter()
        .find(|(t, _)| t.eq_ignore_ascii_case(project_id))
    {
        for row in &tenant.permissions {
            if row.is_block_permission || !permissions.contains(&row.permission.as_str()) {
                continue;
            }
            if row.scope == Some(PermissionScope::Owned) {
                has_owned_grant = true;
            }
            for lid in &row.label_ids {
                let lower = lid.to_lowercase();
                if !granted_label_ids.contains(&lower) {
                    granted_label_ids.push(lower);
                }
            }
        }
    }
    if !granted_label_ids.is_empty() {
        let resolved = state
            .oncall_store
            .resolve_label_names(project_id, &granted_label_ids)
            .await
            .unwrap_or_default();
        let mut names: Vec<String> = granted_label_ids
            .iter()
            .map(|id| resolved.get(id).cloned().unwrap_or_else(|| id.clone()))
            .collect();
        names.sort();
        let labels = names.join(", ");
        if has_owned_grant {
            format!(
                "Your access lets you create On-Call Schedule Layer Users only for records with one of these labels: {labels}, or for the On-Call Schedules you or your teams own."
            )
        } else {
            format!(
                "Your access lets you create On-Call Schedule Layer Users only for records with one of these labels: {labels}."
            )
        }
    } else {
        "Your access lets you create On-Call Schedule Layer Users only for the On-Call Schedules you or your teams own."
            .to_string()
    }
}

/// A change of a save, checked as it is when made on its own (`assertCallerReaches`): the
/// caller holds a permission to make it (`access`, refused in its table's words) that reaches
/// `schedule` under owner-scoped and label-scoped grants (`#13928`).
fn assert_change_reached(
    props: &InteractionProps,
    project_id: &str,
    access: &TableAccess,
    operation: &str,
    schedule: &OnCallScheduleRecord,
    teams: &HashSet<String>,
    refusal: &str,
) -> Result<(), DomainError> {
    access.assert_held(props, project_id, operation)?;
    if schedule_reached_by_access(props, project_id, access, schedule, teams) {
        return Ok(());
    }
    Err(DomainError::NotAuthorized(refusal.to_string()))
}

/// The permission each change of a save takes, as `ScheduleLayersSave.checkPermissions`
/// checks it - a caller refused any of them saves none of them - plus `CallerPlan` billing
/// checks and project-membership validation (`ProjectReferenceCheck.validateCreate`).
async fn check_layers_save(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    schedule: &OnCallScheduleRecord,
    teams: &HashSet<String>,
    plan: &ScheduleLayersSavePlan,
) -> Result<(), DomainError> {
    assert_credential_can_write(props)?;
    check_schedule_layers_billing_plan(state, props, plan)?;
    if !plan.layer_deletes.is_empty() {
        assert_change_reached(
            props,
            project_id,
            &ONCALL_SCHEDULE_LAYER_DELETE,
            "delete",
            schedule,
            teams,
            "You do not have permission to delete the layers of this schedule.",
        )?;
    }
    if plan.layer_order_updates_are_moves && !plan.layer_order_updates.is_empty() {
        assert_change_reached(
            props,
            project_id,
            &ONCALL_SCHEDULE_LAYER_UPDATE,
            "update",
            schedule,
            teams,
            "You do not have permission to change the priority of this schedule's layers.",
        )?;
    }
    if !plan.layer_user_deletes.is_empty() {
        assert_change_reached(
            props,
            project_id,
            &ONCALL_SCHEDULE_LAYER_USER_DELETE,
            "delete",
            schedule,
            teams,
            "You do not have permission to take people out of this schedule's layers.",
        )?;
    }
    if !plan.layer_user_moves.is_empty() {
        assert_change_reached(
            props,
            project_id,
            &ONCALL_SCHEDULE_LAYER_USER_UPDATE,
            "update",
            schedule,
            teams,
            "You do not have permission to change the turn order of this schedule's layers.",
        )?;
    }
    // People added: as an addition of each - the caller may create the row, and the person
    // is a member of the project. Someone added twice to one layer is asked about once.
    let mut asked: HashSet<(&str, &str)> = HashSet::new();
    for create in &plan.layer_user_creates {
        if !asked.insert((&create.layer_id, &create.user_id)) {
            continue;
        }
        ONCALL_SCHEDULE_LAYER_USER_CREATE.assert_held(props, project_id, "create")?;
        if !schedule_reached_by_access(
            props,
            project_id,
            &ONCALL_SCHEDULE_LAYER_USER_CREATE,
            schedule,
            teams,
        ) {
            let msg = format_layer_user_create_scope_refusal(state, props, project_id).await;
            return Err(DomainError::NotAuthorized(msg));
        }
        let members = state
            .oncall_store
            .find_project_member_ids(project_id, std::slice::from_ref(&create.user_id))
            .await?;
        if !members.contains(&create.user_id) {
            return Err(DomainError::BadData(format!(
                "This on-call schedule layer user references records that are not in this project: User \"{}\". Please pick values from this project and try again.",
                create.user_id
            )));
        }
    }
    Ok(())
}

/// The layers of `schedule` once `plan` is written: the layers deleted gone with their
/// people, the people taken out gone, the places and turns it writes written, and the people
/// added - each by a row of their own - at theirs. A list is read by its places and turns
/// (`build_layer_inputs`, `getVersion`), so rows keep where they are stored.
fn layers_after_save(
    schedule: &OnCallScheduleRecord,
    plan: &ScheduleLayersSavePlan,
) -> Vec<StoredScheduleLayer> {
    let deleted_layers: HashSet<&str> = plan
        .layer_deletes
        .iter()
        .map(|layer| layer.id.as_str())
        .collect();
    let deleted_rows: HashSet<&str> = plan
        .layer_user_deletes
        .iter()
        .map(|row| row.id.as_str())
        .collect();
    let layer_places: HashMap<&str, i32> = plan
        .layer_order_updates
        .iter()
        .map(|write| (write.layer.id.as_str(), write.order))
        .collect();
    let row_turns: HashMap<&str, i32> = plan
        .layer_user_order_updates
        .iter()
        .map(|write| (write.layer_user.id.as_str(), write.order))
        .collect();
    let mut layers: Vec<StoredScheduleLayer> = Vec::with_capacity(schedule.layers.len());
    for stored in &schedule.layers {
        let layer_id = stored.id.to_lowercase();
        if deleted_layers.contains(layer_id.as_str()) {
            continue;
        }
        let mut layer = stored.clone();
        layer.order = layer_places
            .get(layer_id.as_str())
            .copied()
            .unwrap_or(layer.order);
        layer
            .layer_users
            .retain(|row| !deleted_rows.contains(row.id.to_lowercase().as_str()));
        for row in &mut layer.layer_users {
            row.order = row_turns
                .get(row.id.to_lowercase().as_str())
                .copied()
                .unwrap_or(row.order);
        }
        layer.layer_users.extend(
            plan.layer_user_creates
                .iter()
                .filter(|create| create.layer_id == layer_id)
                .map(|create| StoredScheduleLayerUser {
                    id: Uuid::new_v4().to_string(),
                    user_id: create.user_id.clone(),
                    order: create.order,
                }),
        );
        layers.push(layer);
    }
    layers
}

/// Runs Node's post-save steps after `save_schedule_layers` commits (#13928):
/// 1. Refreshes `currentUserIdOnRoster` / `nextUserIdOnRoster` / handoff times and bumps
///    `shiftConfigVersion` on the schedule.
/// 2. Propagates shift config change (purges Valkey calendar feed caches for schedule & named
///    users and clears cached readiness summaries).
/// 3. Emits `AuditEvent` entries for each deleted/updated layer and deleted/updated/created layer user.
async fn run_after_save_schedule_layers(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    schedule_id: &str,
    plan: &ScheduleLayersSavePlan,
    created_layer_user_ids: &[String],
) {
    // 1. Refresh roster + bump shiftConfigVersion.
    let now = state.clock.now();
    if let Ok(Some(updated)) = state.oncall_store.get_schedule(schedule_id).await {
        if let Ok(layers) = state.escalation_engine.build_layer_inputs(&updated).await {
            let overrides: Vec<UserOverrideRecord> = state
                .oncall_store
                .list_overrides(project_id)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|o| o.record)
                .collect();
            let resolved = ScheduleResolution::resolve(
                &layers,
                &overrides,
                None,
                now,
                now + Duration::days(7),
                SimulationCaps::default(),
            );
            let current = resolved
                .events
                .iter()
                .find(|ev| ev.starts_at <= now && ev.ends_at > now);
            let next = resolved.events.iter().find(|ev| {
                ev.starts_at > now
                    && current.is_none_or(|c| !c.user_id.eq_ignore_ascii_case(&ev.user_id))
            });
            let off_hours_until = if current.is_none() {
                resolved.events.first().map(|ev| ev.starts_at)
            } else {
                None
            };
            let _ = state
                .oncall_store
                .refresh_schedule_roster_and_bump_version(
                    schedule_id,
                    current.map(|e| e.user_id.clone()),
                    next.map(|e| e.user_id.clone()),
                    current.map(|e| e.starts_at),
                    current.map(|e| e.ends_at),
                    off_hours_until,
                )
                .await;
        }
    }

    // 2. propagateShiftConfigChange: purge calendar feed cache keys and clear readiness cache.
    state.clear_readiness_cache(Some(project_id));
    if let Some(cache) = state.cache_backend() {
        let sched_key = format!(
            "on-call-calendar-feed-schedule-{}",
            schedule_id.to_lowercase()
        );
        let _ = cache.delete(&sched_key).await;
        let mut user_ids: HashSet<String> = HashSet::new();
        for del in &plan.layer_user_deletes {
            user_ids.insert(del.user_id.to_lowercase());
        }
        for cr in &plan.layer_user_creates {
            user_ids.insert(cr.user_id.to_lowercase());
        }
        for mv in &plan.layer_user_moves {
            user_ids.insert(mv.layer_user.user_id.to_lowercase());
        }
        for uid in user_ids {
            let user_key = format!(
                "on-call-calendar-feed-user-{}:{}",
                project_id.to_lowercase(),
                uid
            );
            let _ = cache.delete(&user_key).await;
        }
    }

    // 3. Record audit log events for every written row (`ScheduleLayersSave.recordInAuditLog`).
    let (actor_type, actor_id) = props.actor_attribution();
    let emit = |table: &str, op: &str, record_id: String| AuditEvent {
        table_name: table.to_string(),
        operation: op.to_string(),
        record_id,
        tenant_id: Some(project_id.to_string()),
        user_id: props.user_id.clone(),
        actor_type: actor_type.to_string(),
        actor_id: actor_id.clone(),
        api_key_name: None,
        mcp_client_name: None,
        workflow_name: None,
    };
    for del in &plan.layer_deletes {
        state
            .record_audit_event(emit(
                "OnCallDutyPolicyScheduleLayer",
                "delete",
                del.id.clone(),
            ))
            .await;
    }
    for upd in &plan.layer_order_updates {
        state
            .record_audit_event(emit(
                "OnCallDutyPolicyScheduleLayer",
                "update",
                upd.layer.id.clone(),
            ))
            .await;
    }
    for del in &plan.layer_user_deletes {
        state
            .record_audit_event(emit(
                "OnCallDutyPolicyScheduleLayerUser",
                "delete",
                del.id.clone(),
            ))
            .await;
    }
    for upd in &plan.layer_user_order_updates {
        state
            .record_audit_event(emit(
                "OnCallDutyPolicyScheduleLayerUser",
                "update",
                upd.layer_user.id.clone(),
            ))
            .await;
    }
    for created_id in created_layer_user_ids {
        state
            .record_audit_event(emit(
                "OnCallDutyPolicyScheduleLayerUser",
                "create",
                created_id.clone(),
            ))
            .await;
    }
}

/// `POST /on-call-duty-policy-schedule/:id/save-layers` (`ScheduleLayersSave.save`): the
/// changes made on a schedule's Layers page - who takes turns in each layer and in what order,
/// the layers' priority, the layers deleted - saved at once, to the version they were made
/// to (409 once the layers changed since).
async fn save_schedule_layers(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let project_id = assert_tenant_scoped(&props)?;
    let sched_id = validate_route_id(&id)?;
    let body = body.map_or_else(|| Value::Object(serde_json::Map::new()), |Json(body)| body);
    let request = parse_save_layers_request(&body).map_err(DomainError::BadData)?;

    // 1. The schedule, as the caller reads it (narrowed by owner & label grants).
    ONCALL_SCHEDULE_READ.assert_held(&props, &project_id, "read")?;
    let teams = caller_team_ids_for_schedule(&state, &props, &project_id).await;
    let existing = read_schedule_of_project(&state, &props, &sched_id, &project_id, &teams).await?;

    // 2. The layers and their people as they are saved, at the version the save was made to:
    // a save made to layers that changed since is refused before what it changes is asked of
    // the caller.
    let stored = schedule_layers_state_of(&existing);
    if ScheduleLayersSaveUtil::get_version(&stored) != request.based_on_version {
        return Err(DomainError::Conflict(
            SCHEDULE_LAYERS_CONFLICT_MESSAGE.to_string(),
        ));
    }

    // 3. What the save writes: nothing, for a save that changes nothing.
    let plan = plan_save_layers(&stored, &request).map_err(DomainError::BadData)?;
    if plan.is_empty() {
        let version = ScheduleLayersSaveUtil::get_version(&stored);
        return Ok(json_no_cache(&plan.result(version)));
    }

    // 4. The permission and plan each change takes.
    check_layers_save(&state, &props, &project_id, &existing, &teams, &plan).await?;

    // 5. Written at once, held to the version.
    let new_layers = layers_after_save(&existing, &plan);
    let existing_lu_ids: HashSet<String> = existing
        .layers
        .iter()
        .flat_map(|l| l.layer_users.iter().map(|u| u.id.to_lowercase()))
        .collect();
    let created_lu_ids: Vec<String> = new_layers
        .iter()
        .flat_map(|l| l.layer_users.iter())
        .filter(|u| !existing_lu_ids.contains(&u.id.to_lowercase()))
        .map(|u| u.id.clone())
        .collect();
    let saved = state
        .oncall_store
        .compare_and_save_schedule_layers(&existing.id, &request.based_on_version, new_layers)
        .await?;

    // 6. Refresh roster, propagate shift config change, and record audit events.
    run_after_save_schedule_layers(
        &state,
        &props,
        &project_id,
        &existing.id,
        &plan,
        &created_lu_ids,
    )
    .await;

    let version = ScheduleLayersSaveUtil::get_version(&saved);
    Ok(json_no_cache(&plan.result(version)))
}

// ============================================================================
// 3. OnCallDutyPolicyTimeLogAPI (`minutes-by-user`)
// ============================================================================

/// The range `readOnCallTimeByUserRequest` reads: when it starts and when it ends, each a
/// moment in ISO 8601. Read here as RFC 3339, which Node's reader takes too; it also takes a
/// time without seconds, or an offset without its colon, which are refused here.
///
/// `onCallDutyPolicyId`, which Node has no word for and so never sends, counts only that
/// policy's logs: a filter of this port's own callers, kept for them.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MinutesByUserRequest {
    #[serde(default)]
    starts_at: Option<serde_json::Value>,
    #[serde(default)]
    ends_at: Option<serde_json::Value>,
    #[serde(default)]
    on_call_duty_policy_id: Option<String>,
}

/// A moment of the range, as `readOnCallTimeByUserRequest` reads one: none when it is not
/// a date with its time and offset.
fn range_moment(value: Option<&serde_json::Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

async fn time_log_minutes_by_user(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Json(body): Json<MinutesByUserRequest>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    if !holds_any_permission(&props, &project_id, TIME_LOG_READ_PERMS) {
        return Err(DomainError::NotAuthorized(
            "You do not have permission to read this project's on-call time logs.".to_string(),
        ));
    }
    let (Some(starts_at), Some(ends_at)) = (
        range_moment(body.starts_at.as_ref()),
        range_moment(body.ends_at.as_ref()),
    ) else {
        return Err(DomainError::BadData(
            "The request must say when the range starts and when it ends, as dates.".to_string(),
        ));
    };

    let policy_filter = match body.on_call_duty_policy_id.as_deref() {
        Some(raw) if !raw.trim().is_empty() => Some(parse_uuid(raw, "Invalid policy ID.")?),
        _ => None,
    };

    // The logs `OnCallTimeByUserQuery` reads: of a person, started before the range ends,
    // and ended after it starts or still going on.
    let logs: Vec<_> = state
        .oncall_store
        .list_time_logs(&project_id)
        .await?
        .into_iter()
        .filter(|l| {
            policy_filter.as_deref().is_none_or(|pid| {
                l.on_call_duty_policy_id
                    .as_deref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(pid))
            }) && !l.user_id.is_empty()
                && l.starts_at < ends_at
                && l.ends_at.is_none_or(|end| end > starts_at)
        })
        .collect();
    let stints: Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>)> = logs
        .iter()
        .map(|l| (l.user_id.clone(), l.starts_at, l.ends_at))
        .collect();
    let minutes_map =
        ScheduleResolution::minutes_by_user(&stints, starts_at, ends_at, state.clock.now());

    // Everybody with a log is listed, as the page listed them (`OnCallTimeByUserTally`): it
    // read the stints the earliest start first, then by id, and listed each person as it
    // first met them.
    let mut stints_in_order: Vec<((i64, String), String)> = logs
        .iter()
        .map(|l| {
            let at = (l.starts_at.timestamp_millis(), l.id.to_lowercase());
            (at, l.user_id.to_lowercase())
        })
        .collect();
    stints_in_order.sort();
    let mut listed: HashSet<String> = HashSet::new();

    // Node joins in the User - its name, email and picture - which this crate has no table
    // of: the person is named by their id.
    let users: Vec<serde_json::Value> = stints_in_order
        .into_iter()
        .filter_map(|(_, user_id)| listed.insert(user_id.clone()).then_some(user_id))
        .map(|user_id| {
            json!({
                "userId": user_id,
                "minutes": minutes_map.get(&user_id).copied().unwrap_or(0),
                "user": { "_id": user_id },
            })
        })
        .collect();
    Ok(json_no_cache(&json!({ "users": users })))
}

// ============================================================================
// 4. OnCallDutyPolicyUserOverrideAPI (`add-access`, `end-now`)
// ============================================================================

/// `POST /on-call-duty-policy-user-override/add-access`: whom the caller may add overrides
/// for. Any signed-in principal of the project is asked, an API key as a member is
/// (`OnCallDutyPolicyUserOverrideAPI.ts`: `requireUserAuthentication`, `assertTenantScoped`);
/// a key has no self to add one for.
async fn override_add_access(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let project_id = assert_authenticated_project_principal(&props)?;
    let can_add_for_others = holds_any_permission(&props, &project_id, OVERRIDE_WRITE_PERMS);
    Ok(json_no_cache(&json!({
        "canAddForSelf": props.user_id.is_some(),
        "canAddForOthers": can_add_for_others,
        "userId": props.user_id,
    })))
}

/// `POST /on-call-duty-policy-user-override/:id/end-now`: ends an override under way at the
/// server's own now, as `OnCallDutyPolicyUserOverrideService.endNow` does, and answers
/// `{_id, endsAt}`.
async fn override_end_now(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let project_id = assert_authenticated_project_principal(&props)?;
    assert_credential_can_write(&props)?;
    let override_id = parse_uuid(&id, "Invalid override ID.")?;

    let mut ov = state
        .oncall_store
        .get_override(&override_id)
        .await?
        .filter(|o| {
            o.project_id.eq_ignore_ascii_case(&project_id)
                && holds_any_permission(&props, &project_id, OVERRIDE_READ_PERMS)
        })
        .ok_or_else(|| {
            DomainError::NotFound(
                "This user override was not found. It may have been deleted: read the overrides again."
                    .to_string(),
            )
        })?;

    let ends_at = end_now(ov.record.starts_at, ov.record.ends_at, state.clock.now())?;
    if !holds_any_permission(&props, &project_id, OVERRIDE_UPDATE_PERMS) {
        return Err(DomainError::NotAuthorized(
            "You do not have permission to end this override.".to_string(),
        ));
    }
    ov.record.ends_at = ends_at;
    state.oncall_store.upsert_override(ov.clone()).await?;
    Ok(json_no_cache(&json!({
        "_id": ov.id,
        "endsAt": ends_at,
    })))
}

/// The end End Now gives an override saved as `starts_at`..`ends_at`, at `now`
/// (`UserOverrideEdit.getEndNow`): the start of the current minute, as a picker holds it -
/// or now itself for one that started within this minute. One that has ended, has not
/// started, or ends within this minute anyway is refused (`getEndNowRefusal`).
fn end_now(
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>, DomainError> {
    let refusal = if ends_at <= now {
        "This override has already ended, so it can't be changed. Add a new override instead."
    } else if starts_at > now {
        "This override hasn't started yet, so there is nothing to end. To call it off, delete it."
    } else if start_of_minute(ends_at) == start_of_minute(now) {
        "This override ends within the minute, so there is nothing left to end."
    } else {
        let minute = start_of_minute(now);
        return Ok(if minute > starts_at { minute } else { now });
    };
    Err(DomainError::BadData(refusal.to_string()))
}

/// The start of the minute `at` is in.
fn start_of_minute(at: DateTime<Utc>) -> DateTime<Utc> {
    at - Duration::seconds(i64::from(at.second()))
        - Duration::nanoseconds(i64::from(at.nanosecond()))
}

// ============================================================================
// 5. OnCallPagePassOnAPI (`pass-on`, `acknowledge`, `seen`)
// ============================================================================

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PassOnRequest {
    /// The level to page instead of the next. Node's body maps each run to its level
    /// (`escalateTo`); this names one level, for the run `executionLogId` names or for each.
    #[serde(default)]
    target_escalation_rule_id: Option<String>,
    #[serde(default)]
    execution_log_id: Option<String>,
}

/// The runs about a record that may still have a page of the caller's, newest first: the
/// record's runs still paging, and the runs of the caller's own pages still going out
/// (`OnCallPagePassOn.getRunIdsForRecord`).
async fn runs_paging_caller(
    state: &IncidentsDomainState,
    project_id: &str,
    record_kind: TriggeredRecordKind,
    record_id: &str,
    user_id: &str,
) -> Result<Vec<String>, DomainError> {
    let mut run_ids: Vec<String> = state
        .oncall_store
        .list_execution_logs(project_id)
        .await?
        .into_iter()
        .filter(|run| {
            run.record_kind == record_kind
                && run.record_id.eq_ignore_ascii_case(record_id)
                && run.status.is_paging()
        })
        .map(|run| run.id)
        .collect();
    for page in state
        .oncall_store
        .list_user_on_call_logs(project_id)
        .await?
    {
        if page.user_id.eq_ignore_ascii_case(user_id)
            && page.record_kind == record_kind
            && page.record_id.eq_ignore_ascii_case(record_id)
            && page.status.is_sending()
            && !run_ids.contains(&page.execution_log_id)
        {
            run_ids.push(page.execution_log_id);
        }
    }
    Ok(run_ids)
}

/// The signed-in member asking about their pages, and the record the route names, read as
/// `OnCallPagePassOnAPI.readRecord` reads it.
async fn page_caller(
    state: &IncidentsDomainState,
    headers: &HeaderMap,
    record_type: &str,
    record_id: &str,
) -> Result<(String, String, TriggeredRecordKind, String), DomainError> {
    let props = resolve_auth(state, headers).await?;
    let (project_id, user_id) = assert_authenticated_project_member(&props)?;
    let kind = TriggeredRecordKind::from_route_slug(record_type)?;
    let rid = parse_uuid(record_id, "The record id is not a valid id.")?;
    Ok((project_id, user_id, kind, rid))
}

/// Same as [`page_caller`], enforcing that the server's On-Call product is switched on
/// before mutating page state.
async fn page_write_caller(
    state: &IncidentsDomainState,
    headers: &HeaderMap,
    record_type: &str,
    record_id: &str,
) -> Result<(String, String, TriggeredRecordKind, String), DomainError> {
    let props = resolve_auth(state, headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let (project_id, user_id) = assert_authenticated_project_member(&props)?;
    let kind = TriggeredRecordKind::from_route_slug(record_type)?;
    let rid = parse_uuid(record_id, "The record id is not a valid id.")?;
    Ok((project_id, user_id, kind, rid))
}

/// `GET /on-call-page/pass-on/:recordType/:recordId`: the caller's own pages about the
/// record that they can pass on, each with what passing it on would do; none when they are
/// not paged about it.
async fn get_pass_on_options(
    State(state): State<Arc<IncidentsDomainState>>,
    Path((record_type, record_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let (project_id, user_id, kind, rid) =
        page_caller(&state, &headers, &record_type, &record_id).await?;
    let mut pages = Vec::new();
    for run_id in runs_paging_caller(&state, &project_id, kind, &rid, &user_id).await? {
        if let Some(preview) = state
            .escalation_engine
            .pass_on_preview(&run_id, &user_id)
            .await?
        {
            pages.push(json!({ "executionLogId": run_id, "preview": preview }));
        }
    }
    Ok(json_no_cache(&json!({ "pages": pages })))
}

/// `POST /on-call-page/pass-on/:recordType/:recordId`: passes on the caller's own pages about
/// the record and says what came of each - none at all is one answer, not paged
/// (`OnCallPagePassOn.passOnForRecord`).
async fn post_pass_on(
    State(state): State<Arc<IncidentsDomainState>>,
    Path((record_type, record_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Option<Json<PassOnRequest>>,
) -> Result<Response, DomainError> {
    let (project_id, user_id, kind, rid) =
        page_write_caller(&state, &headers, &record_type, &record_id).await?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let mut run_ids = runs_paging_caller(&state, &project_id, kind, &rid, &user_id).await?;
    if let Some(raw) = req.execution_log_id.as_deref() {
        let named = parse_uuid(raw, "Invalid execution log ID.")?;
        run_ids.retain(|id| id.eq_ignore_ascii_case(&named));
    }

    let mut answers = Vec::new();
    let mut refusals = Vec::new();
    for run_id in run_ids {
        let answer = state
            .escalation_engine
            .pass_on_execution(&run_id, &user_id, req.target_escalation_rule_id.as_deref())
            .await?;
        if answer.passed_on {
            answers.push(answer);
        } else if answer.refusal != Some(PassOnRefusal::NotPaged) {
            refusals.push(answer);
        }
    }
    // A level picked that was not there is told beside what was passed on; with nothing
    // passed on, the most telling reason is told once.
    let (not_available, others): (Vec<_>, Vec<_>) = refusals
        .into_iter()
        .partition(|answer| answer.refusal == Some(PassOnRefusal::LevelNotAvailable));
    if answers.is_empty() {
        answers.extend(
            not_available
                .into_iter()
                .chain(others)
                .next()
                .or_else(|| Some(PassOnOutcome::refused(None, PassOnRefusal::NotPaged))),
        );
    } else {
        answers.extend(not_available);
    }
    Ok(json_no_cache(&json!({ "answers": answers })))
}

/// `POST /on-call-page/acknowledge/:recordType/:recordId`: acknowledges the caller's own open
/// pages about the record, and answers how many: `{acknowledged: N}`, 0 when there was none
/// (`OnCallAcknowledgementTimeout.acknowledgePagesAgainForRecord`, whose pages again are the
/// pages this port has: a page whose run has not been acknowledged is open until answered).
async fn post_acknowledge_page(
    State(state): State<Arc<IncidentsDomainState>>,
    Path((record_type, record_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let (project_id, user_id, kind, rid) =
        page_write_caller(&state, &headers, &record_type, &record_id).await?;
    let open_pages: Vec<UserOnCallLogRecord> = state
        .oncall_store
        .list_user_on_call_logs(&project_id)
        .await?
        .into_iter()
        .filter(|page| {
            page.user_id.eq_ignore_ascii_case(&user_id)
                && page.record_kind == kind
                && page.record_id.eq_ignore_ascii_case(&rid)
                && matches!(
                    page.status,
                    UserNotificationExecutionStatus::Scheduled
                        | UserNotificationExecutionStatus::Started
                        | UserNotificationExecutionStatus::Executing
                )
        })
        .collect();
    for page in &open_pages {
        state
            .escalation_engine
            .acknowledge_execution(&page.execution_log_id, &user_id)
            .await?;
    }
    Ok(json_no_cache(&json!({ "acknowledged": open_pages.len() })))
}

/// Whether the caller marked their pages about a record seen.
///
/// Not yet Node's routes: `OnCallObserverPageSeen` answers only pages of runs that page as
/// observers (`isObserverPage`) - the GET each open one (`{pages: [{executionLogId,
/// policyName}]}`), the POST how many runs it answered (`{seen: n}`), each page answered as
/// its link answers it. This port has no observer runs yet, so these mark and read the
/// caller's pages about the record, and never acknowledge anything: a port left to do with
/// observer paging.
async fn get_seen_status(
    State(state): State<Arc<IncidentsDomainState>>,
    Path((record_type, record_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let (project_id, user_id, kind, rid) =
        page_caller(&state, &headers, &record_type, &record_id).await?;

    let logs = state
        .oncall_store
        .list_user_on_call_logs(&project_id)
        .await?;
    let seen_at = logs
        .into_iter()
        .find(|l| {
            l.record_kind == kind
                && l.record_id.eq_ignore_ascii_case(&rid)
                && l.user_id.eq_ignore_ascii_case(&user_id)
                && l.seen_at.is_some()
        })
        .and_then(|l| l.seen_at);

    Ok(json_no_cache(&json!({
        "recordType": kind.as_slug(),
        "recordId": rid,
        "userId": user_id,
        "seen": seen_at.is_some(),
        "seenAt": seen_at,
        "acknowledgedRecord": false,
    })))
}

async fn post_mark_seen(
    State(state): State<Arc<IncidentsDomainState>>,
    Path((record_type, record_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let (project_id, user_id, kind, rid) =
        page_write_caller(&state, &headers, &record_type, &record_id).await?;

    let outcome = state
        .escalation_engine
        .mark_observer_seen(&project_id, kind, &rid, &user_id)
        .await?;
    Ok(json_no_cache(&outcome))
}

// ============================================================================
// 6. OnCallReadinessAPI
// ============================================================================
//
// Not yet Node's answers: `OnCallReadinessAPI` answers paged summaries (`limit`, `skip`,
// whole-scope counts, the most broken first) and sends setup reminders to a list of
// `userIds`, answering each person's result - one reminded in the last day is skipped, not
// refused. These routes answer one person, or every person in one page sorted by id, and
// remind one person at most once an hour: a port left to do.

// ============================================================================
// 6. OnCallReadinessAPI (`OnCallReadinessService` + `OnCallSetupReminderService`)
// ============================================================================

/// Wire team entry on a `UserReadinessWire` (`ReadinessTeam`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReadinessTeamWire {
    #[serde(rename = "_id")]
    id: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    created_at: Option<DateTime<Utc>>,
}

/// Full Dashboard `UserReadinessWire` shape (`ReadinessTypes.ts:412-455`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UserReadinessWire {
    user_id: String,
    user_name: String,
    user_email: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_profile_picture_id: Option<String>,
    status: &'static str,
    methods: Vec<ReadinessMethodRecord>,
    coverage: Vec<ReadinessCoverageCellRecord>,
    reasons: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_missing_phone_method: Option<bool>,
    reached_via: Vec<&'static str>,
    teams: Vec<ReadinessTeamWire>,
}

/// Whole-scope readiness summary before paging (`ReadinessSummary`).
#[derive(Debug, Clone)]
struct ReadinessSummaryData {
    project_id: String,
    on_call_duty_policy_id: Option<String>,
    ready_count: usize,
    partially_ready_count: usize,
    not_reachable_count: usize,
    is_fallback_enabled: bool,
    is_truncated: bool,
    users: Vec<UserReadinessWire>,
}

fn readiness_status_rank(status: &str) -> u8 {
    match status {
        "NotReachable" => 0,
        "PartiallyReady" => 1,
        _ => 2,
    }
}

fn is_phone_method_type(method_type: &str) -> bool {
    matches!(method_type, "SMS" | "Call" | "WhatsApp")
}

fn build_user_readiness_wire(
    profile: &UserReadinessProfile,
    settings: ProjectReadinessSettings,
    reached_via: Vec<&'static str>,
    teams: Vec<ReadinessTeamWire>,
) -> UserReadinessWire {
    let usable_count = profile
        .methods
        .iter()
        .filter(|m| (m.is_verified || m.is_usable_unverified) && !m.is_undelivered)
        .count();
    let undelivered: Vec<&ReadinessMethodRecord> = profile
        .methods
        .iter()
        .filter(|m| m.is_undelivered)
        .collect();
    let missing_coverage_count = profile
        .coverage
        .iter()
        .filter(|c| !c.has_rule && !c.is_opt_out)
        .count();

    let status: &'static str = if usable_count == 0 {
        "NotReachable"
    } else if !undelivered.is_empty() || missing_coverage_count > 0 {
        "PartiallyReady"
    } else {
        "Ready"
    };

    let mut reasons: Vec<String> = Vec::new();
    if usable_count == 0 {
        if profile.methods.is_empty() {
            reasons.push("No notification methods configured.".to_string());
        } else if !undelivered.is_empty() {
            reasons.push(
                "No working notification methods: recent pages to configured methods were not delivered."
                    .to_string(),
            );
        } else {
            reasons.push("No verified notification methods.".to_string());
        }
    }
    for m in &undelivered {
        reasons.push(format!(
            "Recent pages to {} ({}) were not delivered.",
            m.method_type, m.masked_identifier
        ));
    }
    if usable_count > 0 && missing_coverage_count > 0 {
        if settings.is_fallback_enabled {
            reasons.push(format!(
                "Missing notification rules for {missing_coverage_count} severity combination(s); pages will use fallback."
            ));
        } else {
            reasons.push(format!(
                "Missing notification rules for {missing_coverage_count} severity combination(s), and fallback is disabled."
            ));
        }
    }

    let has_verified_phone = profile
        .methods
        .iter()
        .any(|m| is_phone_method_type(&m.method_type) && (m.is_verified || m.is_usable_unverified));
    let is_missing_phone_method =
        (settings.require_phone_method_for_on_call && !has_verified_phone).then_some(true);
    if is_missing_phone_method == Some(true) {
        reasons.push(
            "No verified phone notification method (SMS, Call, or WhatsApp) configured."
                .to_string(),
        );
    }

    UserReadinessWire {
        user_id: profile.user_id.clone(),
        user_name: profile.user_name.clone(),
        user_email: profile.user_email.clone(),
        user_profile_picture_id: profile.user_profile_picture_id.clone(),
        status,
        methods: profile.methods.clone(),
        coverage: profile.coverage.clone(),
        reasons,
        is_missing_phone_method,
        reached_via,
        teams,
    }
}

fn parse_readiness_refresh(q: &HashMap<String, String>) -> bool {
    q.get("refresh")
        .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1")
}

fn parse_whole_number_param(
    q: &HashMap<String, String>,
    name: &str,
    default: usize,
) -> Result<usize, DomainError> {
    let Some(raw) = q.get(name).filter(|s| !s.is_empty()) else {
        return Ok(default);
    };
    if !raw.chars().all(|c| c.is_ascii_digit()) {
        return Err(DomainError::BadData(format!(
            "{name} must be a whole number. Received: \"{raw}\"."
        )));
    }
    raw.parse::<usize>().map_err(|_| {
        DomainError::BadData(format!(
            "{name} must be a whole number. Received: \"{raw}\"."
        ))
    })
}

fn parse_readiness_page_params(q: &HashMap<String, String>) -> Result<(usize, usize), DomainError> {
    let limit = parse_whole_number_param(q, "limit", READINESS_PAGE_SIZE_DEFAULT)?;
    if limit == 0 || limit > READINESS_PAGE_SIZE_MAX {
        return Err(DomainError::BadData(format!(
            "limit must be between 1 and {READINESS_PAGE_SIZE_MAX}. Received: {limit}."
        )));
    }
    let skip = parse_whole_number_param(q, "skip", 0)?;
    Ok((limit, skip))
}

fn serialize_readiness_page(summary: &ReadinessSummaryData, limit: usize, skip: usize) -> Value {
    let total_count = summary.users.len();
    let page_users: Vec<&UserReadinessWire> = summary.users.iter().skip(skip).take(limit).collect();
    let has_more = skip + page_users.len() < total_count;
    let mut obj = serde_json::Map::new();
    obj.insert("projectId".to_string(), json!(summary.project_id));
    if let Some(ref pid) = summary.on_call_duty_policy_id {
        obj.insert("onCallDutyPolicyId".to_string(), json!(pid));
    }
    obj.insert("readyCount".to_string(), json!(summary.ready_count));
    obj.insert(
        "partiallyReadyCount".to_string(),
        json!(summary.partially_ready_count),
    );
    obj.insert(
        "notReachableCount".to_string(),
        json!(summary.not_reachable_count),
    );
    obj.insert(
        "isFallbackEnabled".to_string(),
        json!(summary.is_fallback_enabled),
    );
    obj.insert("isTruncated".to_string(), json!(summary.is_truncated));
    obj.insert("totalCount".to_string(), json!(total_count));
    obj.insert("limit".to_string(), json!(limit));
    obj.insert("skip".to_string(), json!(skip));
    obj.insert("hasMore".to_string(), json!(has_more));
    obj.insert("users".to_string(), json!(page_users));
    Value::Object(obj)
}

/// Resolves responder reach sources (`Direct`, `Team`, `Schedule`, `Override`) and routing teams
/// across a set of policies (one policy or all policies in a project).
async fn collect_responder_sources(
    state: &IncidentsDomainState,
    project_id: &str,
    policy_ids: &[String],
) -> Result<
    (
        BTreeMap<String, BTreeSet<&'static str>>,
        HashMap<String, Vec<ReadinessTeamWire>>,
    ),
    DomainError,
> {
    let mut sources: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    let mut teams_by_user: HashMap<String, BTreeMap<String, ReadinessTeamWire>> = HashMap::new();
    let mut teams_cache: HashMap<String, Option<TeamRecord>> = HashMap::new();
    let mut schedules_cache: HashMap<String, Option<OnCallScheduleRecord>> = HashMap::new();

    for policy_id in policy_ids {
        let rules = state.oncall_store.list_escalation_rules(policy_id).await?;
        for rule in rules {
            for uid in rule.user_ids {
                sources
                    .entry(uid.to_lowercase())
                    .or_default()
                    .insert("Direct");
            }
            for tid in rule.team_ids {
                let tid_l = tid.to_lowercase();
                if !teams_cache.contains_key(&tid_l) {
                    let loaded = state.oncall_store.get_team(&tid_l).await?;
                    teams_cache.insert(tid_l.clone(), loaded);
                }
                if let Some(Some(team)) = teams_cache.get(&tid_l) {
                    let wire = ReadinessTeamWire {
                        id: team.id.clone(),
                        name: team.name.clone(),
                        created_at: Some(team.created_at),
                    };
                    for uid in &team.member_user_ids {
                        let ul = uid.to_lowercase();
                        sources.entry(ul.clone()).or_default().insert("Team");
                        teams_by_user
                            .entry(ul)
                            .or_default()
                            .insert(team.id.to_lowercase(), wire.clone());
                    }
                }
            }
            for sid in rule
                .schedule_ids
                .into_iter()
                .chain(rule.next_in_rotation_schedule_ids)
            {
                let sid_l = sid.to_lowercase();
                if !schedules_cache.contains_key(&sid_l) {
                    let loaded = state.oncall_store.get_schedule(&sid_l).await?;
                    schedules_cache.insert(sid_l.clone(), loaded);
                }
                if let Some(Some(sched)) = schedules_cache.get(&sid_l) {
                    for layer in &sched.layers {
                        for lu in &layer.layer_users {
                            sources
                                .entry(lu.user_id.to_lowercase())
                                .or_default()
                                .insert("Schedule");
                        }
                    }
                }
            }
        }
    }

    // Active / upcoming overrides that route pages to a responder for these policies.
    let now = state.clock.now();
    let policy_set: HashSet<String> = policy_ids.iter().map(|p| p.to_lowercase()).collect();
    for ov in state.oncall_store.list_overrides(project_id).await? {
        if ov.record.ends_at <= now {
            continue;
        }
        let matches_scope = ov
            .record
            .on_call_duty_policy_id
            .as_deref()
            .is_none_or(|p| policy_set.is_empty() || policy_set.contains(&p.to_lowercase()));
        if matches_scope {
            if let Some(ref to_uid) = ov.record.route_alerts_to_user_id {
                sources
                    .entry(to_uid.to_lowercase())
                    .or_default()
                    .insert("Override");
            }
        }
    }

    let ordered_teams: HashMap<String, Vec<ReadinessTeamWire>> = teams_by_user
        .into_iter()
        .map(|(uid, map)| {
            let mut list: Vec<ReadinessTeamWire> = map.into_values().collect();
            list.sort_by(|a, b| {
                a.name
                    .to_lowercase()
                    .cmp(&b.name.to_lowercase())
                    .then_with(|| a.id.cmp(&b.id))
            });
            (uid, list)
        })
        .collect();

    Ok((sources, ordered_teams))
}

fn ordered_reached_via(set: Option<&BTreeSet<&'static str>>) -> Vec<&'static str> {
    const ORDER: [&str; 4] = ["Direct", "Team", "Schedule", "Override"];
    let Some(s) = set else {
        return Vec::new();
    };
    ORDER.iter().copied().filter(|k| s.contains(k)).collect()
}

fn sort_readiness_users(users: &mut [UserReadinessWire]) {
    users.sort_by(|a, b| {
        readiness_status_rank(a.status)
            .cmp(&readiness_status_rank(b.status))
            .then_with(|| a.user_name.to_lowercase().cmp(&b.user_name.to_lowercase()))
            .then_with(|| a.user_id.cmp(&b.user_id))
    });
}

fn get_cached_readiness(
    state: &IncidentsDomainState,
    cache_key: &str,
    now: DateTime<Utc>,
) -> Option<Value> {
    let guard = state.readiness_cache.read();
    guard.get(cache_key).and_then(|(cached_at, val)| {
        ((now - *cached_at).num_seconds() < READINESS_CACHE_TTL_SECS).then(|| val.clone())
    })
}

fn put_cached_readiness(
    state: &IncidentsDomainState,
    cache_key: String,
    now: DateTime<Utc>,
    val: Value,
) {
    let mut guard = state.readiness_cache.write();
    if guard.len() > 2048 {
        guard.retain(|_, (ts, _)| (now - *ts).num_seconds() < READINESS_CACHE_TTL_SECS);
    }
    guard.insert(cache_key, (now, val));
}

async fn readiness_policy(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(policy_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let pid = parse_uuid(&policy_id, "Invalid policy ID.")?;
    let (limit, skip) = parse_readiness_page_params(&q)?;
    let refresh = parse_readiness_refresh(&q);
    if refresh {
        state.clear_readiness_cache(Some(&project_id));
    }
    let pol = state
        .oncall_store
        .get_policy(&pid)
        .await?
        .filter(|p| p.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("On-call duty policy not found.".to_string()))?;

    let now = state.clock.now();
    let cache_key = format!(
        "{}:policy:{}:{}:{}",
        project_id.to_lowercase(),
        pol.id.to_lowercase(),
        limit,
        skip
    );
    if !refresh {
        if let Some(cached) = get_cached_readiness(&state, &cache_key, now) {
            return Ok(json_no_cache(&cached));
        }
    }

    let settings = state
        .oncall_store
        .get_project_readiness_settings(&project_id)
        .await?;
    let (sources, teams_by_user) =
        collect_responder_sources(&state, &project_id, std::slice::from_ref(&pol.id)).await?;

    let mut users = Vec::new();
    for (uid, src_set) in &sources {
        if let Some(prof) = state
            .oncall_store
            .get_user_readiness(&project_id, uid)
            .await?
        {
            let teams = teams_by_user.get(uid).cloned().unwrap_or_default();
            users.push(build_user_readiness_wire(
                &prof,
                settings,
                ordered_reached_via(Some(src_set)),
                teams,
            ));
        }
    }
    sort_readiness_users(&mut users);

    let summary = ReadinessSummaryData {
        project_id: project_id.clone(),
        on_call_duty_policy_id: Some(pol.id),
        ready_count: users.iter().filter(|u| u.status == "Ready").count(),
        partially_ready_count: users
            .iter()
            .filter(|u| u.status == "PartiallyReady")
            .count(),
        not_reachable_count: users.iter().filter(|u| u.status == "NotReachable").count(),
        is_fallback_enabled: settings.is_fallback_enabled,
        is_truncated: false,
        users,
    };
    let page = serialize_readiness_page(&summary, limit, skip);
    put_cached_readiness(&state, cache_key, now, page.clone());
    Ok(json_no_cache(&page))
}

async fn readiness_project(
    State(state): State<Arc<IncidentsDomainState>>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let (limit, skip) = parse_readiness_page_params(&q)?;
    let refresh = parse_readiness_refresh(&q);
    if refresh {
        state.clear_readiness_cache(Some(&project_id));
    }

    let now = state.clock.now();
    let cache_key = format!("{}:project:{}:{}", project_id.to_lowercase(), limit, skip);
    if !refresh {
        if let Some(cached) = get_cached_readiness(&state, &cache_key, now) {
            return Ok(json_no_cache(&cached));
        }
    }

    let settings = state
        .oncall_store
        .get_project_readiness_settings(&project_id)
        .await?;
    let policies = state.oncall_store.list_policies(&project_id).await?;
    let policy_ids: Vec<String> = policies.into_iter().map(|p| p.id).collect();
    let (sources, teams_by_user) =
        collect_responder_sources(&state, &project_id, &policy_ids).await?;

    let profiles = state.oncall_store.list_user_readiness(&project_id).await?;
    let mut users: Vec<UserReadinessWire> = profiles
        .iter()
        .map(|prof| {
            let uid_l = prof.user_id.to_lowercase();
            let teams = teams_by_user.get(&uid_l).cloned().unwrap_or_default();
            build_user_readiness_wire(
                prof,
                settings,
                ordered_reached_via(sources.get(&uid_l)),
                teams,
            )
        })
        .collect();
    sort_readiness_users(&mut users);

    let summary = ReadinessSummaryData {
        project_id: project_id.clone(),
        on_call_duty_policy_id: None,
        ready_count: users.iter().filter(|u| u.status == "Ready").count(),
        partially_ready_count: users
            .iter()
            .filter(|u| u.status == "PartiallyReady")
            .count(),
        not_reachable_count: users.iter().filter(|u| u.status == "NotReachable").count(),
        is_fallback_enabled: settings.is_fallback_enabled,
        is_truncated: false,
        users,
    };
    let page = serialize_readiness_page(&summary, limit, skip);
    put_cached_readiness(&state, cache_key, now, page.clone());
    Ok(json_no_cache(&page))
}

async fn readiness_user(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(user_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let refresh = parse_readiness_refresh(&q);
    if refresh {
        state.clear_readiness_cache(Some(&project_id));
    }

    let now = state.clock.now();
    let cache_key = format!("{}:user:{}", project_id.to_lowercase(), uid.to_lowercase());
    if !refresh {
        if let Some(cached) = get_cached_readiness(&state, &cache_key, now) {
            return Ok(json_no_cache(&cached));
        }
    }

    let prof = state
        .oncall_store
        .get_user_readiness(&project_id, &uid)
        .await?
        .ok_or_else(|| DomainError::NotFound("User readiness profile not found.".to_string()))?;
    let settings = state
        .oncall_store
        .get_project_readiness_settings(&project_id)
        .await?;
    let policies = state.oncall_store.list_policies(&project_id).await?;
    let policy_ids: Vec<String> = policies.into_iter().map(|p| p.id).collect();
    let (sources, teams_by_user) =
        collect_responder_sources(&state, &project_id, &policy_ids).await?;
    let uid_l = prof.user_id.to_lowercase();
    let teams = teams_by_user.get(&uid_l).cloned().unwrap_or_default();
    let wire = build_user_readiness_wire(
        &prof,
        settings,
        ordered_reached_via(sources.get(&uid_l)),
        teams,
    );
    let val = json!(wire);
    put_cached_readiness(&state, cache_key, now, val.clone());
    Ok(json_no_cache(&val))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendSetupReminderRequest {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    user_ids: Option<Vec<String>>,
}

fn setup_reminder_throttle_key(project_id: &str, user_id: &str) -> String {
    format!(
        "{SETUP_REMINDER_THROTTLE_NAMESPACE}-{}:{}",
        project_id.to_lowercase(),
        user_id.to_lowercase()
    )
}

/// Atomically claims the 24-hour setup-reminder window for `(project_id, user_id)` in Valkey
/// (falling back to the in-process throttle map). Returns `Some(token)` if claimed, `None` if
/// already reminded within the window.
async fn claim_setup_reminder_window(
    state: &IncidentsDomainState,
    project_id: &str,
    user_id: &str,
    now: DateTime<Utc>,
    last_sent_hint: Option<DateTime<Utc>>,
) -> Option<String> {
    let key = setup_reminder_throttle_key(project_id, user_id);
    if last_sent_hint.is_some_and(|last| (now - last).num_seconds() < SETUP_REMINDER_COOLDOWN_SECS)
    {
        return None;
    }
    let token = Uuid::new_v4().to_string();
    {
        let mut local = state.setup_reminder_throttle.write();
        if let Some((claimed_at, _)) = local.get(&key) {
            if (now - *claimed_at).num_seconds() < SETUP_REMINDER_COOLDOWN_SECS {
                return None;
            }
        }
        local.insert(key.clone(), (now, token.clone()));
    }
    if let Some(atomic) = state.atomic_cache_backend() {
        let ttl = StdDuration::from_secs(SETUP_REMINDER_COOLDOWN_SECS as u64);
        match atomic.set_if_absent(&key, token.clone(), ttl).await {
            Ok(true) => {}
            Ok(false) => {
                return None;
            }
            Err(err) => {
                tracing::warn!(error = %err, key = %key, "setup reminder Valkey claim failed; using local throttle");
            }
        }
    }
    Some(token)
}

/// Releases a previously claimed setup-reminder window after a failed delivery so the responder
/// is not silenced for 24 hours over an SMTP error (`OnCallSetupReminderService.releaseReminderWindow`).
async fn release_setup_reminder_window(
    state: &IncidentsDomainState,
    project_id: &str,
    user_id: &str,
    token: &str,
) {
    let key = setup_reminder_throttle_key(project_id, user_id);
    {
        let mut local = state.setup_reminder_throttle.write();
        if local.get(&key).is_some_and(|(_, t)| t == token) {
            local.remove(&key);
        }
    }
    if let Some(atomic) = state.atomic_cache_backend() {
        if let Err(err) = atomic.delete_if_value(&key, token).await {
            tracing::warn!(error = %err, key = %key, "could not release setup reminder Valkey claim");
        }
    }
}

async fn readiness_send_setup_reminder(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Json(body): Json<SendSetupReminderRequest>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let (project_id, _caller_id) = assert_authenticated_project_member(&props)?;
    if !holds_any_permission(&props, &project_id, ACT_ON_MEMBER_PERMS) {
        return Err(DomainError::NotAuthorized(NOT_AUTHORIZED.to_string()));
    }
    let now = state.clock.now();

    // Node's batch contract: `{ userIds: [...] }` -> per-user outcomes without mutating readiness profiles.
    if let Some(raw_ids) = body.user_ids {
        let mut seen: HashSet<String> = HashSet::new();
        let mut target_ids: Vec<String> = Vec::new();
        for raw in raw_ids {
            let parsed = parse_uuid(&raw, "Invalid user ID.")?;
            if seen.insert(parsed.clone()) {
                target_ids.push(parsed);
            }
        }
        if target_ids.is_empty() {
            return Err(DomainError::BadData(
                "Select at least one responder to send a setup reminder to.".to_string(),
            ));
        }
        if target_ids.len() > SETUP_REMINDER_MAX_RECIPIENTS {
            return Err(DomainError::BadData(format!(
                "A setup reminder can be sent to at most {SETUP_REMINDER_MAX_RECIPIENTS} responders at a time. Received {}. Send the rest in a second batch.",
                target_ids.len()
            )));
        }

        let mut results = Vec::with_capacity(target_ids.len());
        let mut sent_count = 0usize;
        let mut skipped_count = 0usize;
        let mut failed_count = 0usize;

        for target_uid in target_ids {
            let Some(prof) = state
                .oncall_store
                .get_user_readiness(&project_id, &target_uid)
                .await?
            else {
                skipped_count += 1;
                results.push(json!({
                    "userId": target_uid,
                    "outcome": "SkippedNotAMember",
                    "message": "Has not joined this project yet - no reminder was sent.",
                }));
                continue;
            };
            let Some(token) = claim_setup_reminder_window(
                &state,
                &project_id,
                &target_uid,
                now,
                prof.last_setup_reminder_sent_at,
            )
            .await
            else {
                skipped_count += 1;
                results.push(json!({
                    "userId": target_uid,
                    "outcome": "SkippedAlreadyReminded",
                    "message": "A setup reminder was already sent to this user within the last 24 hours.",
                }));
                continue;
            };
            match state
                .notification_dispatcher
                .dispatch_setup_reminder(&project_id, &target_uid)
                .await
            {
                Ok(()) => {
                    sent_count += 1;
                    results.push(json!({
                        "userId": target_uid,
                        "outcome": "Sent",
                        "message": "Setup reminder sent.",
                    }));
                }
                Err(err) => {
                    release_setup_reminder_window(&state, &project_id, &target_uid, &token).await;
                    failed_count += 1;
                    results.push(json!({
                        "userId": target_uid,
                        "outcome": "Failed",
                        "message": err.to_string(),
                    }));
                }
            }
        }

        return Ok(json_no_cache(&json!({
            "results": results,
            "sentCount": sent_count,
            "skippedCount": skipped_count,
            "failedCount": failed_count,
        })));
    }

    // Single-user contract: `{ userId: "..." }` -> Valkey/in-process 24h throttle without mutating readiness profile.
    let raw_uid = body
        .user_id
        .ok_or_else(|| DomainError::BadData("userId or userIds is required.".to_string()))?;
    let target_uid = parse_uuid(&raw_uid, "Invalid user ID.")?;
    let prof = state
        .oncall_store
        .get_user_readiness(&project_id, &target_uid)
        .await?
        .ok_or_else(|| DomainError::NotFound("User readiness profile not found.".to_string()))?;

    let Some(token) = claim_setup_reminder_window(
        &state,
        &project_id,
        &target_uid,
        now,
        prof.last_setup_reminder_sent_at,
    )
    .await
    else {
        return Err(DomainError::TooManyRequests(
            "A setup reminder was already sent to this user recently.".to_string(),
        ));
    };

    if let Err(err) = state
        .notification_dispatcher
        .dispatch_setup_reminder(&project_id, &target_uid)
        .await
    {
        release_setup_reminder_window(&state, &project_id, &target_uid, &token).await;
        return Err(err);
    }

    Ok(json_no_cache(&json!({
        "sent": true,
        "userId": target_uid,
        "sentAt": now,
    })))
}

// ============================================================================
// 7. OnCallScheduleTimelineAPI
// ============================================================================

/// How far back the timeline reads (`TIMELINE_MAX_PAST_DAYS`).
const TIMELINE_MAX_PAST_DAYS: i64 = 180;
/// How far ahead the timeline reads (`TIMELINE_MAX_FUTURE_DAYS`).
const TIMELINE_MAX_FUTURE_DAYS: i64 = 365;
/// The widest window the timeline serves (`TIMELINE_MAX_SPAN_DAYS`).
const TIMELINE_MAX_SPAN_DAYS: i64 = 45;
/// Default span when `to` is absent (`TIMELINE_DEFAULT_SPAN_DAYS`).
const TIMELINE_DEFAULT_SPAN_DAYS: i64 = 7;
/// Maximum schedules returned in one timeline response (`TIMELINE_MAX_SCHEDULES`).
const TIMELINE_MAX_SCHEDULES: usize = 250;
/// Fallback display name when a shift's user has no resolved name or email
/// (`OnCallCalendarFeedUtil.FALLBACK_USER_NAME`).
const TIMELINE_FALLBACK_USER_NAME: &str = "Unnamed user";
/// Fallback team name when an owner team row has an empty name (`OnCallScheduleTimelineAPI`).
const TIMELINE_FALLBACK_TEAM_NAME: &str = "Unnamed team";

/// `OnCallDutyPolicySchedule` table permissions (`ModelPermissions`).
const ONCALL_SCHEDULE_MODEL: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE);

/// `OnCallDutyPolicyScheduleLayerUser` table permissions (`ModelPermissions`).
const ONCALL_SCHEDULE_LAYER_USER_MODEL: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE_LAYER_USER);

/// `OnCallDutyPolicyScheduleOwnerTeam` table permissions (`ModelPermissions`).
const ONCALL_SCHEDULE_OWNER_TEAM_MODEL: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE_OWNER_TEAM);

/// `OnCallDutyPolicyUserOverride` table permissions (`ModelPermissions`).
const ONCALL_USER_OVERRIDE_MODEL: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::ON_CALL_DUTY_POLICY_USER_OVERRIDE);

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ScheduleTimelineOverrideJson {
    original_user_id: String,
    original_user_name: String,
    override_starts_at: String,
    override_ends_at: String,
    on_call_duty_policy_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_skip: Option<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ScheduleTimelineShiftJson {
    shift_key: String,
    user_id: String,
    user_name: String,
    start: String,
    end: String,
    layer_id: Option<String>,
    layer_name: Option<String>,
    #[serde(rename = "override")]
    override_info: Option<ScheduleTimelineOverrideJson>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ScheduleTimelineIntervalJson {
    start: String,
    end: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ScheduleTimelineScheduleJson {
    schedule_id: String,
    schedule_name: String,
    schedule_timezone: Option<String>,
    owner_team_ids: Vec<String>,
    is_current_user_on_roster: bool,
    truncated: bool,
    shifts: Vec<ScheduleTimelineShiftJson>,
    #[serde(skip_serializing_if = "Option::is_none")]
    on_call_hours: Option<Vec<ScheduleTimelineIntervalJson>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    off_hours_until: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ScheduleTimelineTeamJson {
    team_id: String,
    team_name: String,
    is_current_user_member: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    team_created_at: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ScheduleTimelineResponse {
    from: String,
    to: String,
    generated_at: String,
    truncated: bool,
    total_schedule_count: usize,
    schedules_truncated: bool,
    schedules: Vec<ScheduleTimelineScheduleJson>,
    teams: Vec<ScheduleTimelineTeamJson>,
}

/// Formats a UTC timestamp in JavaScript `Date.prototype.toISOString()` format (`.sssZ`).
fn iso_millis(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Parses URL query parameters, keeping the first occurrence of any repeated key
/// (matching Express `Array.isArray(raw) ? raw[0] : raw` in `OnCallScheduleTimelineAPI.ts`).
fn parse_first_query_params(raw_query: Option<&str>) -> HashMap<String, String> {
    let mut params = HashMap::new();
    if let Some(raw) = raw_query {
        for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
            params
                .entry(key.into_owned())
                .or_insert_with(|| value.into_owned());
        }
    }
    params
}

/// Parses an ISO-8601 date/time query parameter (`ScheduleTimelineUtil.readDate`).
fn parse_timeline_date_param(
    value: Option<&str>,
    name: &str,
    required: bool,
) -> Result<Option<DateTime<Utc>>, DomainError> {
    let Some(raw) = value.filter(|s| !s.is_empty()) else {
        if required {
            return Err(DomainError::BadData(format!("{name} is required.")));
        }
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DomainError::BadData(format!(
            "{name} must be an ISO 8601 date."
        )));
    }
    if let Ok(dt) = trimmed.parse::<DateTime<Utc>>() {
        return Ok(Some(dt));
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(Some(dt.with_timezone(&Utc)));
    }
    if let Ok(naive_dt) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S%.f") {
        return Ok(Some(DateTime::<Utc>::from_naive_utc_and_offset(
            naive_dt, Utc,
        )));
    }
    if let Some(naive_dt) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
    {
        return Ok(Some(DateTime::<Utc>::from_naive_utc_and_offset(
            naive_dt, Utc,
        )));
    }
    Err(DomainError::BadData(format!(
        "{name} must be an ISO 8601 date."
    )))
}

/// The window the timeline serves for the one asked (`ScheduleTimelineUtil.clampWindow`): one
/// too wide or too far away is pulled back in rather than refused - at most 45 days, from 180
/// days back to 365 ahead - and one wholly outside that range is the one day at its edge.
fn clamp_timeline_window(
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    now: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let span_cap = from
        .checked_add_signed(Duration::days(TIMELINE_MAX_SPAN_DAYS))
        .unwrap_or(DateTime::<Utc>::MAX_UTC);
    let to = to.min(span_cap);
    let addressable_from = now - Duration::days(TIMELINE_MAX_PAST_DAYS);
    let addressable_to = now + Duration::days(TIMELINE_MAX_FUTURE_DAYS);
    let clamped_from = from.max(addressable_from);
    let clamped_to = to.min(addressable_to);
    if clamped_to > clamped_from {
        (clamped_from, clamped_to)
    } else if to <= addressable_from {
        (addressable_from, addressable_from + Duration::days(1))
    } else {
        (addressable_to - Duration::days(1), addressable_to)
    }
}

/// Validates and clamps the requested `[from, to)` window (`readTimelineWindow`).
fn read_timeline_window(
    params: &HashMap<String, String>,
    now: DateTime<Utc>,
) -> Result<(DateTime<Utc>, DateTime<Utc>), DomainError> {
    let from = parse_timeline_date_param(params.get("from").map(String::as_str), "from", true)?
        .ok_or_else(|| DomainError::BadData("from is required.".to_string()))?;
    let to = match parse_timeline_date_param(params.get("to").map(String::as_str), "to", false)? {
        Some(dt) => dt,
        None => from
            .checked_add_signed(Duration::days(TIMELINE_DEFAULT_SPAN_DAYS))
            .unwrap_or(DateTime::<Utc>::MAX_UTC),
    };
    if to <= from {
        return Err(DomainError::BadData("to must be after from.".to_string()));
    }
    Ok(clamp_timeline_window(from, to, now))
}

/// Validates the optional `?teamId=` filter (`readTimelineTeamFilter`).
fn read_timeline_team_filter(
    params: &HashMap<String, String>,
) -> Result<Option<String>, DomainError> {
    let Some(raw) = params.get("teamId") else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    parse_uuid(trimmed, "teamId must be a valid id.").map(Some)
}

/// Midnight UTC at the start of `at`'s calendar day.
fn start_of_utc_day(at: DateTime<Utc>) -> DateTime<Utc> {
    at.date_naive().and_hms_opt(0, 0, 0).map_or(at, |naive| {
        DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc)
    })
}

/// Widens `[from, to)` to whole UTC days for shift expansion (`ScheduleTimelineUtil.getCacheWindow`),
/// keeping shift boundaries and `shiftKey`s stable across client timezones.
fn timeline_cache_window(from: DateTime<Utc>, to: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    let window_start = start_of_utc_day(from);
    let end_day_start = start_of_utc_day(to);
    let window_end = if to > end_day_start {
        end_day_start
            .checked_add_signed(Duration::days(1))
            .unwrap_or(DateTime::<Utc>::MAX_UTC)
    } else {
        end_day_start
    };
    (window_start, window_end)
}

/// Clips on-call hours intervals to `[window_from, window_to)` in chronological order
/// (`ScheduleTimelineUtil.toTimelineIntervals`).
fn clip_timeline_intervals(
    intervals: Vec<UtcInterval>,
    window_from: DateTime<Utc>,
    window_to: DateTime<Utc>,
) -> Vec<ScheduleTimelineIntervalJson> {
    let mut clipped: Vec<UtcInterval> = intervals
        .into_iter()
        .filter_map(|(s, e)| {
            let cs = s.max(window_from);
            let ce = e.min(window_to);
            (ce > cs).then_some((cs, ce))
        })
        .collect();
    clipped.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    clipped
        .into_iter()
        .map(|(s, e)| ScheduleTimelineIntervalJson {
            start: iso_millis(s),
            end: iso_millis(e),
        })
        .collect()
}

/// Checks `BillingPermissions.checkFeatureIsOnPlan(OnCallDutyPolicySchedule, props, Read)`:
/// working out who is on call over time requires the Growth plan or above (or self-hosted
/// without billing enabled).
fn check_schedule_timeline_billing_plan(
    state: &IncidentsDomainState,
    props: &InteractionProps,
) -> Result<(), DomainError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    if props.is_subscription_unpaid {
        return Err(DomainError::PaymentRequired(
            SUBSCRIPTION_UNPAID_MESSAGE.to_string(),
        ));
    }
    match props.current_plan {
        Some(current) if current.satisfies(PlanType::Growth) => Ok(()),
        Some(_) => Err(DomainError::PaymentRequired(plan_required_message(
            PlanType::Growth,
        ))),
        None if state.is_billing_enabled() => {
            Err(DomainError::NotAuthorized(PLAN_UNKNOWN_MESSAGE.to_string()))
        }
        None => Ok(()),
    }
}

/// `CommonAPI.assertCanReadTable`: requires an allow grant from `model`'s read list and no
/// unlabelled team block on any of them; root and master admins pass.
fn assert_can_read_table(
    model: &ModelPermissions,
    props: &InteractionProps,
    message: &str,
) -> Result<(), DomainError> {
    if props.is_root {
        return Ok(());
    }
    assert_can_operate_on_table(model, props, DatabaseRequestType::Read, message)
        .map_err(DomainError::from)
}

/// Whether the caller may read user overrides (`canReadUserOverrides`).
fn can_read_user_overrides(props: &InteractionProps) -> bool {
    assert_can_read_table(&ONCALL_USER_OVERRIDE_MODEL, props, "").is_ok()
}

fn empty_timeline_response(
    window_from: DateTime<Utc>,
    window_to: DateTime<Utc>,
    now: DateTime<Utc>,
) -> ScheduleTimelineResponse {
    ScheduleTimelineResponse {
        from: iso_millis(window_from),
        to: iso_millis(window_to),
        generated_at: iso_millis(now),
        truncated: false,
        total_schedule_count: 0,
        schedules_truncated: false,
        schedules: Vec::new(),
        teams: Vec::new(),
    }
}

/// Pre-projection data resolved for one schedule before batching user display name lookups.
struct ResolvedTimelineSchedule {
    schedule: OnCallScheduleRecord,
    owner_team_ids: Vec<String>,
    is_current_user_on_roster: bool,
    truncated: bool,
    shifts: Vec<TimelineShift>,
    layer_names: HashMap<String, String>,
    on_call_hours: Option<Vec<ScheduleTimelineIntervalJson>>,
    off_hours_until: Option<String>,
}

/// Resolves display name for `user_id`, falling back to [`TIMELINE_FALLBACK_USER_NAME`].
fn timeline_user_display_name(user_names: &HashMap<String, String>, user_id: &str) -> String {
    user_names
        .get(&user_id.to_lowercase())
        .filter(|name| !name.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| TIMELINE_FALLBACK_USER_NAME.to_string())
}

async fn get_schedule_timeline(
    State(state): State<Arc<IncidentsDomainState>>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, user_id) = assert_authenticated_project_member(&props)?;

    // Plan check (`BillingPermissions.checkFeatureIsOnPlan(OnCallDutyPolicySchedule, Read)`).
    check_schedule_timeline_billing_plan(&state, &props)?;

    // The rosters are layer-user data: reading them takes what reading those takes.
    assert_can_read_table(
        &ONCALL_SCHEDULE_LAYER_USER_MODEL,
        &props,
        "You do not have permission to read this project's on-call schedule layers.",
    )?;

    let include_overrides = can_read_user_overrides(&props);

    let now = state.clock.now();
    let params = parse_first_query_params(raw_query.as_deref());
    let (window_from, window_to) = read_timeline_window(&params, now)?;
    let team_filter = read_timeline_team_filter(&params)?;

    // When filtering by `?teamId=`, reading owner-team rows respects the caller's permission
    // on `OnCallDutyPolicyScheduleOwnerTeam` and short-circuits to an empty timeline when the
    // team owns no schedules.
    let candidates: Vec<OnCallScheduleRecord> = if let Some(ref tid) = team_filter {
        check_model_permissions(
            &ONCALL_SCHEDULE_OWNER_TEAM_MODEL,
            &props,
            DatabaseRequestType::Read,
        )
        .map_err(DomainError::from)?;
        let team_schedules: Vec<OnCallScheduleRecord> = state
            .oncall_store
            .list_schedules(&project_id)
            .await?
            .into_iter()
            .filter(|s| s.owner_team_ids.iter().any(|t| t.eq_ignore_ascii_case(tid)))
            .collect();
        if team_schedules.is_empty() {
            return Ok(json_no_cache(&empty_timeline_response(
                window_from,
                window_to,
                now,
            )));
        }
        check_model_permissions(&ONCALL_SCHEDULE_MODEL, &props, DatabaseRequestType::Read)
            .map_err(DomainError::from)?;
        team_schedules
    } else {
        check_model_permissions(&ONCALL_SCHEDULE_MODEL, &props, DatabaseRequestType::Read)
            .map_err(DomainError::from)?;
        state.oncall_store.list_schedules(&project_id).await?
    };

    if candidates.is_empty() {
        return Ok(json_no_cache(&empty_timeline_response(
            window_from,
            window_to,
            now,
        )));
    }

    let project_teams = state.oncall_store.list_teams(&project_id).await?;
    let mut caller_teams: HashSet<String> = props
        .user_team_ids
        .iter()
        .map(|t| t.to_lowercase())
        .collect();
    for team in &project_teams {
        if team
            .member_user_ids
            .iter()
            .any(|m| m.eq_ignore_ascii_case(&user_id))
        {
            caller_teams.insert(team.id.to_lowercase());
        }
    }

    let readable: Vec<OnCallScheduleRecord> = candidates
        .into_iter()
        .filter(|s| {
            schedule_reached_by_access(&props, &project_id, &ONCALL_SCHEDULE_READ, s, &caller_teams)
        })
        .collect();

    if readable.is_empty() {
        return Ok(json_no_cache(&empty_timeline_response(
            window_from,
            window_to,
            now,
        )));
    }

    let total_schedule_count = readable.len();
    let schedules_truncated = total_schedule_count > TIMELINE_MAX_SCHEDULES;
    let page_schedules: Vec<OnCallScheduleRecord> =
        readable.into_iter().take(TIMELINE_MAX_SCHEDULES).collect();

    // A caller who can read schedules but not their owner-team rows gets an ungrouped timeline.
    let can_read_owner_teams = check_model_permissions(
        &ONCALL_SCHEDULE_OWNER_TEAM_MODEL,
        &props,
        DatabaseRequestType::Read,
    )
    .is_ok();

    let teams_by_id: HashMap<String, &TeamRecord> = if can_read_owner_teams {
        project_teams
            .iter()
            .map(|t| (t.id.to_lowercase(), t))
            .collect()
    } else {
        HashMap::new()
    };

    let overrides: Vec<UserOverrideRecord> = if page_schedules.iter().any(|s| !s.layers.is_empty())
    {
        state
            .oncall_store
            .list_overrides(&project_id)
            .await?
            .into_iter()
            .map(|o| o.record)
            .collect()
    } else {
        Vec::new()
    };

    let (cache_start, cache_end) = timeline_cache_window(window_from, window_to);
    let mut used_team_ids: HashSet<String> = HashSet::new();
    let mut needed_user_ids: BTreeSet<String> = BTreeSet::new();
    let mut any_truncated = false;
    let mut resolved_schedules: Vec<ResolvedTimelineSchedule> =
        Vec::with_capacity(page_schedules.len());

    for schedule in page_schedules {
        let mut owner_team_ids = Vec::new();
        if can_read_owner_teams {
            let mut seen_teams = HashSet::new();
            for raw_tid in &schedule.owner_team_ids {
                let key = raw_tid.to_lowercase();
                if let Some(team) = teams_by_id
                    .get(&key)
                    .filter(|_| seen_teams.insert(key.clone()))
                {
                    owner_team_ids.push(team.id.clone());
                    used_team_ids.insert(key);
                }
            }
        }

        let is_current_user_on_roster = schedule.layers.iter().any(|layer| {
            layer
                .layer_users
                .iter()
                .any(|lu| lu.user_id.eq_ignore_ascii_case(&user_id))
        });

        let layer_names: HashMap<String, String> = schedule
            .layers
            .iter()
            .map(|l| (l.id.to_lowercase(), l.name.clone()))
            .collect();

        let layers = state
            .escalation_engine
            .build_layer_inputs(&schedule)
            .await?;
        let resolved = ScheduleResolution::resolve(
            &layers,
            &overrides,
            None,
            cache_start,
            cache_end,
            SimulationCaps::calendar_feed(),
        );
        any_truncated |= resolved.truncated;

        let shifts: Vec<TimelineShift> = group_events_into_timeline_shifts(&resolved.events)
            .into_iter()
            .filter(|shift| shift.end > window_from && shift.start < window_to)
            .collect();

        for shift in &shifts {
            needed_user_ids.insert(shift.user_id.to_lowercase());
            if let Some(meta) = include_overrides
                .then_some(shift.override_meta.as_ref())
                .flatten()
            {
                needed_user_ids.insert(meta.original_user_id.to_lowercase());
            }
        }

        let (on_call_hours, off_hours_until) = if schedule.covers_only_active_hours {
            let raw_hours = schedule_on_call_hours(&layers, cache_start, cache_end);
            let clipped = clip_timeline_intervals(raw_hours, window_from, window_to);
            let until = schedule
                .roster_off_hours_until
                .filter(|&dt| dt > now)
                .map(iso_millis);
            (Some(clipped), until)
        } else {
            (None, None)
        };

        resolved_schedules.push(ResolvedTimelineSchedule {
            schedule,
            owner_team_ids,
            is_current_user_on_roster,
            truncated: resolved.truncated,
            shifts,
            layer_names,
            on_call_hours,
            off_hours_until,
        });
    }

    let user_names: HashMap<String, String> = if needed_user_ids.is_empty() {
        HashMap::new()
    } else {
        let user_id_list: Vec<String> = needed_user_ids.into_iter().collect();
        state
            .oncall_store
            .resolve_user_display_names(&project_id, &user_id_list)
            .await?
    };

    let schedules_json: Vec<ScheduleTimelineScheduleJson> = resolved_schedules
        .into_iter()
        .map(|item| {
            let schedule_id = item.schedule.id.clone();
            let schedule_timezone = item
                .schedule
                .timezone
                .as_deref()
                .map(str::trim)
                .filter(|tz| !tz.is_empty())
                .map(str::to_string);

            let mut shifts_with_sort: Vec<(DateTime<Utc>, ScheduleTimelineShiftJson)> = item
                .shifts
                .into_iter()
                .map(|shift| {
                    let shift_key = format!("{schedule_id}:{}", shift.start.timestamp());
                    let layer_name = shift
                        .layer_id
                        .as_deref()
                        .and_then(|lid| item.layer_names.get(&lid.to_lowercase()))
                        .filter(|name| !name.is_empty())
                        .cloned();
                    let override_info = if include_overrides {
                        shift
                            .override_meta
                            .map(|meta| ScheduleTimelineOverrideJson {
                                original_user_name: timeline_user_display_name(
                                    &user_names,
                                    &meta.original_user_id,
                                ),
                                original_user_id: meta.original_user_id,
                                override_starts_at: iso_millis(
                                    meta.override_starts_at.unwrap_or(shift.start),
                                ),
                                override_ends_at: iso_millis(
                                    meta.override_ends_at.unwrap_or(shift.end),
                                ),
                                on_call_duty_policy_id: meta.on_call_duty_policy_id,
                                is_skip: meta.is_skip.then_some(true),
                            })
                    } else {
                        None
                    };
                    let start_dt = shift.start;
                    let json_shift = ScheduleTimelineShiftJson {
                        shift_key,
                        user_name: timeline_user_display_name(&user_names, &shift.user_id),
                        user_id: shift.user_id,
                        start: iso_millis(shift.start),
                        end: iso_millis(shift.end),
                        layer_id: shift.layer_id,
                        layer_name,
                        override_info,
                    };
                    (start_dt, json_shift)
                })
                .collect();
            shifts_with_sort.sort_by_key(|a| a.0);
            let shifts = shifts_with_sort.into_iter().map(|(_, s)| s).collect();

            ScheduleTimelineScheduleJson {
                schedule_id,
                schedule_name: item.schedule.name,
                schedule_timezone,
                owner_team_ids: item.owner_team_ids,
                is_current_user_on_roster: item.is_current_user_on_roster,
                truncated: item.truncated,
                shifts,
                on_call_hours: item.on_call_hours,
                off_hours_until: item.off_hours_until,
            }
        })
        .collect();

    let mut teams_json: Vec<ScheduleTimelineTeamJson> = used_team_ids
        .into_iter()
        .filter_map(|key| teams_by_id.get(&key).copied())
        .map(|team| {
            let team_name = if team.name.trim().is_empty() {
                TIMELINE_FALLBACK_TEAM_NAME.to_string()
            } else {
                team.name.clone()
            };
            let is_current_user_member = team
                .member_user_ids
                .iter()
                .any(|m| m.eq_ignore_ascii_case(&user_id));
            ScheduleTimelineTeamJson {
                team_id: team.id.clone(),
                team_name,
                is_current_user_member,
                team_created_at: Some(iso_millis(team.created_at)),
            }
        })
        .collect();
    teams_json.sort_by(|a, b| {
        a.team_name
            .to_lowercase()
            .cmp(&b.team_name.to_lowercase())
            .then_with(|| a.team_name.cmp(&b.team_name))
            .then_with(|| a.team_id.cmp(&b.team_id))
    });

    let returned_count = schedules_json.len();
    let payload = ScheduleTimelineResponse {
        from: iso_millis(window_from),
        to: iso_millis(window_to),
        generated_at: iso_millis(now),
        truncated: any_truncated,
        total_schedule_count: total_schedule_count.max(returned_count),
        schedules_truncated,
        schedules: schedules_json,
        teams: teams_json,
    };

    Ok(json_no_cache(&payload))
}

// ============================================================================
// 8. OnCallTestPageAPI (incl. Fire Drills)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TestPagePreviewRequest {
    #[serde(default)]
    on_call_duty_policy_id: Option<String>,
    #[serde(default)]
    user_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PagePersonRequest {
    user_id: String,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PagePolicyRequest {
    on_call_duty_policy_id: String,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    walks_escalation: bool,
}

/// Whether the caller may act on a member other than themselves - send them a test page, or
/// read what one would send them (`OnCallTestPageService.assertMaySendToMember`).
fn assert_may_act_on_member(props: &InteractionProps, project_id: &str) -> Result<(), DomainError> {
    if holds_any_permission(props, project_id, ACT_ON_MEMBER_PERMS) {
        return Ok(());
    }
    Err(DomainError::NotAuthorized(NOT_AUTHORIZED.to_string()))
}

/// The policy a test is of, for a caller who may test it: who may edit it, asked before the
/// policy is read, and a policy of the caller's own project - one of another project and none
/// at all are answered alike (`TestSendAccess.assertMaySendTestOfSetting`).
async fn policy_to_test(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    policy_id: &str,
    refusal: &str,
) -> Result<OnCallPolicyRecord, DomainError> {
    if !holds_any_permission(props, project_id, POLICY_EDIT_PERMS) {
        return Err(DomainError::NotAuthorized(refusal.to_string()));
    }
    state
        .oncall_store
        .get_policy(policy_id)
        .await?
        .filter(|p| p.project_id.eq_ignore_ascii_case(project_id))
        .ok_or_else(|| DomainError::NotAuthorized(NOT_AUTHORIZED.to_string()))
}

async fn test_page_preview(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Json(body): Json<TestPagePreviewRequest>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, caller_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    let now = state.clock.now();

    if let Some(pid_raw) = body.on_call_duty_policy_id.as_deref() {
        let pid = parse_uuid(pid_raw, "Invalid policy ID.")?;
        let pol =
            policy_to_test(&state, &props, &project_id, &pid, TEST_POLICY_NOT_ALLOWED).await?;
        let rules = state.oncall_store.list_escalation_rules(&pol.id).await?;
        let overrides: Vec<UserOverrideRecord> = state
            .oncall_store
            .list_overrides(&project_id)
            .await?
            .into_iter()
            .map(|o| o.record)
            .collect();
        let empty = HashSet::new();
        let mut levels = Vec::new();
        for rule in &rules {
            let (targets, _) = state
                .escalation_engine
                .resolve_rule_targets(&pol, rule, &overrides, &empty, now)
                .await?;
            levels.push(json!({
                "ruleId": rule.id,
                "name": rule.name,
                "order": rule.order,
                "targetUserIds": targets,
            }));
        }
        return Ok(json_no_cache(&json!({
            "mode": "policy",
            "policyId": pol.id,
            "levels": levels,
        })));
    }

    let uid = match body.user_id.as_deref() {
        Some(raw) => parse_uuid(raw, "Invalid user ID.")?,
        None => caller_id.clone(),
    };
    if uid != caller_id {
        assert_may_act_on_member(&props, &project_id)?;
    }
    let methods = state
        .oncall_store
        .get_user_readiness(&project_id, &uid)
        .await?
        .map(|p| p.methods)
        .unwrap_or_default();
    Ok(json_no_cache(&json!({
        "mode": "person",
        "userId": uid,
        "methods": methods,
    })))
}

/// A test page's run as it starts paging (`ON_CALL_RUN_PAGING_STARTED_MESSAGE`,
/// `OnCallRunStart.ts`).
const TEST_PAGE_PAGING_STARTED: &str = "Paging started...";

/// A test page that paged its one person (`getOnCallTestPagePagingMessage(1)`,
/// `OnCallTestPage.ts`).
const TEST_PAGE_SENT_TO_ONE: &str =
    "Test page sent to 1 person. Waiting for them to acknowledge it.";

/// A test page that reached nobody (`ON_CALL_TEST_PAGE_NOBODY_PAGED_MESSAGE`).
const TEST_PAGE_REACHED_NOBODY: &str = "Test page reached nobody. Each person's line says why.";

/// The line of a person a test page could not be sent to.
const TEST_PAGE_NOT_SENT: &str = "The page to this person could not go out.";

async fn test_page_person(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Json(body): Json<PagePersonRequest>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let (project_id, caller_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    let target_uid = parse_uuid(&body.user_id, "Invalid user ID.")?;
    if target_uid != caller_id {
        assert_may_act_on_member(&props, &project_id)?;
    }

    let now = state.clock.now();
    let exec_id = Uuid::new_v4().to_string();
    let user_log_id = Uuid::new_v4().to_string();
    let line_id = Uuid::new_v4().to_string();
    let msg = body
        .message
        .unwrap_or_else(|| "OneUptime On-Call Test Page".to_string());

    // The run, paging (`OnCallDutyPolicyExecutionLogService.startTestPage`).
    let mut run = ExecutionLogRecord {
        id: exec_id.clone(),
        project_id: project_id.clone(),
        on_call_duty_policy_id: String::new(),
        record_kind: TriggeredRecordKind::TestPage,
        record_id: exec_id.clone(),
        trigger_title: msg.clone(),
        status: OnCallDutyPolicyStatus::Started,
        status_message: TEST_PAGE_PAGING_STARTED.to_string(),
        last_executed_escalation_rule_order: 1,
        last_executed_escalation_rule_id: None,
        last_escalation_rule_executed_at: Some(now),
        execute_next_escalation_rule_in_minutes: 0,
        executed_policy_repeats: 0,
        user_notification_event_count: 0,
        wait_until: None,
        acknowledged_by_user_id: None,
        acknowledged_at: None,
        created_at: now,
        passed_on_user_ids: Vec::new(),
        is_test_page: true,
        started_by_user_id: Some(caller_id.clone()),
        walks_escalation: false,
        is_observer_page: false,
    };
    state.oncall_store.upsert_execution_log(run.clone()).await?;

    // The run's line that pages the person, then their page, as Node writes them; then the
    // dispatcher, which finds the page and sends it (`startUserNotificationRuleExecution`).
    state
        .oncall_store
        .add_execution_log_timeline(ExecutionLogTimelineRecord {
            id: line_id.clone(),
            execution_log_id: exec_id.clone(),
            project_id: project_id.clone(),
            on_call_duty_policy_id: String::new(),
            escalation_rule_id: None,
            escalation_rule_order: None,
            alerted_user_id: Some(target_uid.clone()),
            status: "Executing".to_string(),
            status_message: SENDING_NOTIFICATION_TO_USER_MESSAGE.to_string(),
            is_skipped: false,
            created_at: now,
        })
        .await?;
    state
        .oncall_store
        .upsert_user_on_call_log(UserOnCallLogRecord {
            id: user_log_id.clone(),
            project_id: project_id.clone(),
            user_id: target_uid.clone(),
            execution_log_id: exec_id.clone(),
            escalation_rule_id: None,
            record_kind: TriggeredRecordKind::TestPage,
            record_id: exec_id.clone(),
            status: UserNotificationExecutionStatus::Scheduled,
            merged_into_user_on_call_log_id: None,
            status_message: Some(PAGE_SCHEDULED_MESSAGE.to_string()),
            seen_at: None,
            acknowledged_at: None,
            created_at: now,
            updated_at: now,
        })
        .await?;
    let delivered = state
        .notification_dispatcher
        .dispatch_page(&project_id, &exec_id, &target_uid, &msg)
        .await?;

    // What the run comes to: paging the person, or - the page not sent - reaching nobody,
    // with the person's line saying why.
    if delivered {
        run.status = OnCallDutyPolicyStatus::Executing;
        run.status_message = TEST_PAGE_SENT_TO_ONE.to_string();
        run.user_notification_event_count = 1;
    } else {
        state
            .escalation_engine
            .end_page_not_sent(&user_log_id, &line_id, TEST_PAGE_NOT_SENT, now)
            .await?;
        run.status = OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified;
        run.status_message = TEST_PAGE_REACHED_NOBODY.to_string();
    }
    state.oncall_store.upsert_execution_log(run).await?;

    // The page's notification the dispatcher wrote, if any: what its links answer.
    let message_id = state
        .oncall_store
        .list_user_on_call_log_timelines(&project_id)
        .await?
        .into_iter()
        .find(|message| {
            message
                .user_on_call_log_id
                .eq_ignore_ascii_case(&user_log_id)
        })
        .map(|message| message.id);

    Ok(json_no_cache(&json!({
        "executionLogId": exec_id,
        "pagedCount": u8::from(delivered),
        "userOnCallLogTimelineId": message_id,
        "userId": target_uid,
    })))
}

/// Records who started a test run by hand, for who may read its result.
async fn record_sender(
    state: &IncidentsDomainState,
    mut run: ExecutionLogRecord,
    user_id: &str,
) -> Result<ExecutionLogRecord, DomainError> {
    run.started_by_user_id = Some(user_id.to_string());
    state.oncall_store.upsert_execution_log(run.clone()).await?;
    Ok(run)
}

async fn test_page_policy(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Json(body): Json<PagePolicyRequest>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let (project_id, caller_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    let pid = parse_uuid(&body.on_call_duty_policy_id, "Invalid policy ID.")?;
    let pol = policy_to_test(&state, &props, &project_id, &pid, TEST_POLICY_NOT_ALLOWED).await?;
    let (log, outcome) = state
        .escalation_engine
        .start_execution_with_options(
            StartExecutionRequest {
                project_id,
                on_call_duty_policy_id: pol.id,
                record_kind: TriggeredRecordKind::TestPage,
                record_id: Uuid::new_v4().to_string(),
                trigger_title: body
                    .message
                    .unwrap_or_else(|| "Policy Test Page".to_string()),
                is_test_page: true,
            },
            body.walks_escalation,
            false,
        )
        .await?;
    let log = record_sender(&state, log, &caller_id).await?;

    Ok(json_no_cache(&json!({
        "executionLogId": log.id,
        "status": outcome.status,
        "pagedUserIds": outcome.paged_user_ids,
    })))
}

/// Reads a monitor's failures and the on-call policies each failure pages directly from the
/// monitor's criteria (`monitorSteps`) and the project's on-call rules (`WhoIsToldService.getForMonitor`,
/// `#13876`). Policies are never taken from the request payload.
async fn read_monitor_who_is_told(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    monitor_id: &str,
) -> Result<WhoIsToldResult, DomainError> {
    let monitor = state
        .incidents_store
        .get_monitor(monitor_id)
        .await?
        .filter(|m| m.project_id.eq_ignore_ascii_case(project_id))
        .ok_or_else(|| DomainError::NotFound("Monitor not found.".to_string()))?;

    let policies = state.oncall_store.list_policies(project_id).await?;
    let policy_names: HashMap<String, String> = policies
        .into_iter()
        .map(|p| (p.id.to_lowercase(), p.name))
        .collect();
    let can_read_policies = ONCALL_POLICY_READ.is_held(props, project_id);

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
    Ok(build_who_is_told_from_monitor(&monitor, &ctx))
}

/// `POST /on-call-test-page/fire-drill/preview`: derives the monitor's drillable failures and
/// their policies from the monitor's criteria and project rules via `fire_drill.rs` (`#13876`),
/// marking each policy with whether the caller may test it (`mayTest`) and resolving first-level
/// and escalation-walk targets only for policies the caller may test.
async fn fire_drill_preview(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, _caller_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    // `WhoIsToldService.getForMonitor`: the monitor is read with the caller's props.
    MONITOR_READ.assert_held(&props, &project_id, "read")?;
    let body = body.map_or(Value::Null, |Json(body)| body);
    let mid = read_object_id(body.get("monitorId"), "monitorId")?;
    let requested_key = read_fire_drill_event_key(body.get("eventKey"));

    let who_is_told = read_monitor_who_is_told(&state, &props, &project_id, &mid).await?;
    let failures = fire_drill_failures(&who_is_told);
    let failure = failure_to_preview(&failures, requested_key.as_deref())?;
    let _severity_id = fire_drill_severity_id(failure.event)?;

    let can_edit_policies = holds_any_permission(&props, &project_id, POLICY_EDIT_PERMS);
    let project_policies: HashMap<String, OnCallPolicyRecord> = state
        .oncall_store
        .list_policies(&project_id)
        .await?
        .into_iter()
        .map(|p| (p.id.to_lowercase(), p))
        .collect();
    let annotated = fire_drill_policies(failure.event, &mut |pid| {
        can_edit_policies && project_policies.contains_key(&pid.to_lowercase())
    });

    let now = state.clock.now();
    let overrides: Vec<UserOverrideRecord> = state
        .oncall_store
        .list_overrides(&project_id)
        .await?
        .into_iter()
        .map(|o| o.record)
        .collect();
    let empty = HashSet::new();

    let mut policy_previews = Vec::with_capacity(annotated.len());
    for entry in annotated {
        if !entry.may_test {
            policy_previews.push(json!({
                "policyId": entry.policy_id,
                "policyName": entry.policy_name,
                "mayTest": false,
            }));
            continue;
        }
        let Some(pol) = project_policies.get(&entry.policy_id.to_lowercase()) else {
            policy_previews.push(json!({
                "policyId": entry.policy_id,
                "policyName": entry.policy_name,
                "mayTest": false,
            }));
            continue;
        };
        let rules = state.oncall_store.list_escalation_rules(&pol.id).await?;
        let first_targets = if let Some(r) = rules.first() {
            state
                .escalation_engine
                .resolve_rule_targets(pol, r, &overrides, &empty, now)
                .await?
                .0
        } else {
            Vec::new()
        };
        let mut walk_levels = Vec::new();
        for rule in rules.iter().skip(1) {
            let (targets, _) = state
                .escalation_engine
                .resolve_rule_targets(pol, rule, &overrides, &empty, now)
                .await?;
            walk_levels.push(json!({
                "ruleId": rule.id,
                "ruleName": rule.name,
                "order": rule.order,
                "escalateAfterInMinutes": rule.escalate_after_in_minutes,
                "userIds": targets,
            }));
        }
        policy_previews.push(json!({
            "policyId": entry.policy_id,
            "policyName": entry.policy_name,
            "mayTest": true,
            "firstLevelUserIds": first_targets,
            "walkLevels": walk_levels,
        }));
    }

    let events: Vec<_> = failures.iter().map(fire_drill_event).collect();
    Ok(json_no_cache(&json!({
        "monitorId": mid,
        "monitorName": who_is_told.monitor_name,
        "events": events,
        "eventKey": failure.key,
        "policies": policy_previews,
    })))
}

/// `POST /on-call-test-page/fire-drill/start`: reads the monitor's failures afresh from its
/// criteria (`WhoIsToldService.getForMonitor` + `fire_drill.rs`, `#13876`), verifies the caller
/// may test EVERY policy the failure pages (all-or-nothing), and starts one test run per policy
/// honouring `walksEscalation`.
async fn fire_drill_start(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let (project_id, caller_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    let body = body.map_or(Value::Null, |Json(body)| body);
    let mid = read_object_id(body.get("monitorId"), "monitorId")?;
    let event_key = read_fire_drill_event_key(body.get("eventKey")).ok_or_else(|| {
        DomainError::BadData(ON_CALL_FIRE_DRILL_EVENT_KEY_MISSING_MESSAGE.to_string())
    })?;
    let walks_escalation = body
        .get("walksEscalation")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    MONITOR_READ.assert_held(&props, &project_id, "read")?;

    let who_is_told = read_monitor_who_is_told(&state, &props, &project_id, &mid).await?;
    let failures = fire_drill_failures(&who_is_told);
    let failure = failure_to_start(&failures, &event_key)?;
    let _severity_id = fire_drill_severity_id(failure.event)?;

    // Every policy may be tested before any is: a drill never pages some of its policies and
    // is refused the rest.
    let mut policies = Vec::with_capacity(failure.event.policies.len());
    for pol_ref in &failure.event.policies {
        policies.push(
            policy_to_test(
                &state,
                &props,
                &project_id,
                &pol_ref.id,
                ON_CALL_FIRE_DRILL_NOT_ALLOWED_MESSAGE,
            )
            .await?,
        );
    }

    let mut exec_ids = Vec::with_capacity(policies.len());
    let mut runs = Vec::with_capacity(policies.len());
    for pol in policies {
        let (log, _) = state
            .escalation_engine
            .start_execution_with_options(
                StartExecutionRequest {
                    project_id: project_id.clone(),
                    on_call_duty_policy_id: pol.id.clone(),
                    record_kind: TriggeredRecordKind::TestPage,
                    record_id: mid.clone(),
                    trigger_title: format!("Fire Drill ({event_key})"),
                    is_test_page: true,
                },
                walks_escalation,
                false,
            )
            .await?;
        let log = record_sender(&state, log, &caller_id).await?;
        runs.push(json!({
            "policyId": pol.id,
            "policyName": pol.name,
            "executionLogId": log.id,
        }));
        exec_ids.push(log.id);
    }

    let drill = FireDrillRecord {
        id: Uuid::new_v4().to_string(),
        project_id,
        monitor_id: mid,
        event_key,
        started_by_user_id: caller_id,
        started_at: state.clock.now(),
        execution_log_ids: exec_ids,
    };
    state.oncall_store.add_fire_drill(drill.clone()).await?;
    Ok(json_no_cache(&json!({
        "fireDrillId": drill.id,
        "runs": runs,
        "walksEscalation": walks_escalation,
        "id": drill.id,
        "projectId": drill.project_id,
        "monitorId": drill.monitor_id,
        "eventKey": drill.event_key,
        "startedByUserId": drill.started_by_user_id,
        "startedAt": drill.started_at,
        "executionLogIds": drill.execution_log_ids,
    })))
}

async fn fire_drill_last(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(monitor_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let mid = parse_uuid(&monitor_id, "Invalid monitor ID.")?;
    let last = state
        .oncall_store
        .get_last_fire_drill(&project_id, &mid)
        .await?;
    Ok(json_no_cache(&json!({ "fireDrill": last })))
}

/// What a message that is not the caller's own of a test page is answered with
/// (`OnCallTestPageService.ts`, `ON_CALL_TEST_PAGE_MESSAGE_NOT_FOUND_MESSAGE`): somebody
/// else's message, another project's, a real page's and none at all alike, so nobody learns
/// of a message that is not theirs.
const TEST_PAGE_MESSAGE_NOT_FOUND: &str = "This test page was not found. It may have been sent to you in another project, or to somebody else.";

/// The signed-in person's own message of a test page, in the project the request names, and
/// its run (`OnCallTestPageService.readOwnTestPageMessage`).
async fn read_own_test_page_message(
    state: &IncidentsDomainState,
    project_id: &str,
    user_id: &str,
    raw_id: &str,
) -> Result<(UserOnCallLogTimelineRecord, ExecutionLogRecord), DomainError> {
    let id = parse_uuid(raw_id, "userOnCallLogTimelineId is required.")?;
    let not_found = || DomainError::BadData(TEST_PAGE_MESSAGE_NOT_FOUND.to_string());
    let message = state
        .oncall_store
        .get_user_on_call_log_timeline(&id)
        .await?
        .filter(|message| {
            message.project_id.eq_ignore_ascii_case(project_id)
                && message.user_id.eq_ignore_ascii_case(user_id)
        })
        .ok_or_else(not_found)?;
    let run = state
        .oncall_store
        .get_execution_log(&message.execution_log_id)
        .await?
        .filter(|run| run.is_test_page)
        .ok_or_else(not_found)?;
    Ok((message, run))
}

/// Whether the person acknowledged the test page already, from this message or another of
/// theirs (`OnCallTestPageAcknowledge.isAnswered`).
async fn is_test_page_answered(
    state: &IncidentsDomainState,
    message: &UserOnCallLogTimelineRecord,
) -> Result<bool, DomainError> {
    Ok(state
        .oncall_store
        .list_user_on_call_log_timelines(&message.project_id)
        .await?
        .iter()
        .any(|m| {
            m.execution_log_id == message.execution_log_id
                && m.user_id == message.user_id
                && m.acknowledged_at.is_some()
        }))
}

/// `GET /on-call-test-page/acknowledge/:id`: whether the signed-in person acknowledged their
/// own test page already, as the On-Call app's test page screen asks when it opens.
async fn test_page_acknowledge_get(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(item_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, user_id) = assert_authenticated_project_member(&props)?;
    let (message, _run) =
        read_own_test_page_message(&state, &project_id, &user_id, &item_id).await?;
    let is_acknowledged = is_test_page_answered(&state, &message).await?;
    Ok(json_no_cache(&json!({ "isAcknowledged": is_acknowledged })))
}

/// `POST /on-call-test-page/acknowledge/:id`: acknowledges the signed-in person's own test
/// page, on a credential that may make changes (`TestSendAccess.getCaller`), and answers
/// `{ answer }` as `OnCallTestPageAcknowledge` does.
async fn test_page_acknowledge_post(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(item_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, user_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    let (message, run) =
        read_own_test_page_message(&state, &project_id, &user_id, &item_id).await?;
    if is_test_page_answered(&state, &message).await? {
        return Ok(json_no_cache(&json!({ "answer": "AlreadyAcknowledged" })));
    }
    state
        .escalation_engine
        .acknowledge_execution(&run.id, &user_id)
        .await?;
    Ok(json_no_cache(&json!({ "answer": "Acknowledged" })))
}

/// `GET /on-call-test-page/result/:executionLogId`: what became of a test page, for a
/// signed-in member (`OnCallTestPageAPI.ts`). A run that is not a test page of the caller's
/// project is no test page at all (`OnCallTestPageService.getResult`); it is read by who sent
/// it, who it paged, and who may read the project's execution logs
/// (`OnCallTestPageService.assertMayReadResult`).
async fn test_page_result(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(execution_log_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, user_id) = assert_authenticated_project_member(&props)?;
    let eid = parse_uuid(&execution_log_id, "executionLogId is required.")?;
    let log = state
        .oncall_store
        .get_execution_log(&eid)
        .await?
        .filter(|e| e.project_id.eq_ignore_ascii_case(&project_id) && e.is_test_page)
        .ok_or_else(|| DomainError::BadData("Test page not found.".to_string()))?;
    let sent_it = log.started_by_user_id.as_deref() == Some(user_id.as_str());
    let was_paged = state
        .oncall_store
        .list_user_on_call_logs(&project_id)
        .await?
        .iter()
        .any(|page| page.execution_log_id == log.id && page.user_id == user_id);
    if !sent_it
        && !was_paged
        && !holds_any_permission(&props, &project_id, TEST_PAGE_RESULT_READ_PERMS)
    {
        return Err(DomainError::NotAuthorized(NOT_AUTHORIZED.to_string()));
    }
    let timelines = state
        .oncall_store
        .list_execution_log_timelines(&log.id)
        .await?;
    Ok(json_no_cache(&json!({
        "executionLog": log,
        "timelines": timelines,
    })))
}

// ============================================================================
// 9. UserOnCallLogTimelineAPI (DTMF keypad ack/escalate + web pages)
// ============================================================================

/// What a key press and a link's button post, as Express reads either body: a form - as
/// Twilio and a page's button send it, each value as posted - or JSON. Only text values
/// count; any other body is no fields at all.
fn posted_params(headers: &HeaderMap, body: &[u8]) -> Vec<(String, String)> {
    let is_form = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("application/x-www-form-urlencoded")
        });
    if is_form {
        return url::form_urlencoded::parse(body)
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
    }
    let Ok(Value::Object(object)) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    object
        .into_iter()
        .filter_map(|(name, value)| match value {
            Value::String(text) => Some((name, text)),
            _ => None,
        })
        .collect()
}

/// The fields a page's form or a JSON body posted, the first value of each.
fn posted_fields(headers: &HeaderMap, body: &[u8]) -> HashMap<String, String> {
    let mut fields = HashMap::new();
    for (name, value) in posted_params(headers, body) {
        fields.entry(name).or_insert(value);
    }
    fields
}

/// `POST /user-notification-log-timeline/call/gather-input/:itemId`: the key a person
/// pressed on an on-call call, as Twilio posts it.
///
/// It takes a key only with a call token this server signed, on a request Twilio signed with
/// the auth token of the account that placed the call, and only when that call token names
/// this notification (`call_keypad::answer_keypad_press`).
async fn timeline_call_gather_input(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(item_id): Path<String>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, DomainError> {
    let press = KeypadPress {
        item_id,
        original_url: uri
            .path_and_query()
            .map_or("", |path| path.as_str())
            .to_string(),
        params: posted_params(&headers, &body),
        headers,
    };
    Ok(answer_keypad_press(&state, &press).await?.into_response())
}

/// `GET .../acknowledge-page/:itemId` and `GET .../acknowledge/:itemId`: the branded HTML page
/// a message's Acknowledge link opens, with its `pageToken` (`link_pages::render_acknowledge_page`,
/// `#13876`).
async fn timeline_acknowledge_page(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let token = query.get(PAGE_LINK_TOKEN_PARAM).map(String::as_str);
    render_acknowledge_page(&state, &item_id, token).await
}

/// `POST .../acknowledge/:itemId`: the Acknowledge (or observer Mark as seen) button.
/// Validates `pageToken`, uses atomic CAS, and returns a branded HTML confirmation page for
/// browser form posts (or JSON for JSON API clients, `#13876`).
async fn timeline_acknowledge(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(item_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, DomainError> {
    let fields = posted_fields(&headers, &body);
    handle_acknowledge_post(&state, &item_id, &headers, &fields).await
}

/// `GET .../pass-on-page/:itemId`: the branded HTML page a message's Escalate link opens, with
/// escalation level choices, warnings, record details, and an Acknowledge-instead form (`#13876`).
async fn timeline_pass_on_page(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let token = query.get(PAGE_LINK_TOKEN_PARAM).map(String::as_str);
    render_pass_on_page(&state, &item_id, token).await
}

/// `POST .../pass-on/:itemId`: the Escalate button, to the level `targetEscalationRuleId`
/// names or the next. Validates `pageToken` and returns a branded HTML confirmation page for
/// browser form posts (or JSON for JSON API clients, `#13876`).
async fn timeline_pass_on(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(item_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, DomainError> {
    let fields = posted_fields(&headers, &body);
    handle_pass_on_post(&state, &item_id, &headers, &fields).await
}

// ============================================================================
// 10. PagingLadderAPI
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PagingLadderApplyRequest {
    steps: Vec<PagingLadderStep>,
    #[serde(default)]
    user_id: Option<String>,
}

async fn paging_ladder_apply_default(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, user_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    let default_steps = state
        .oncall_store
        .get_default_paging_ladder(&project_id)
        .await?;
    let steps = if default_steps.is_empty() {
        vec![
            PagingLadderStep {
                start_after_minutes: 0,
                method_type: "Push".to_string(),
                method_id: None,
            },
            PagingLadderStep {
                start_after_minutes: 2,
                method_type: "SMS".to_string(),
                method_id: None,
            },
            PagingLadderStep {
                start_after_minutes: 5,
                method_type: "Call".to_string(),
                method_id: None,
            },
        ]
    } else {
        default_steps
    };
    state
        .oncall_store
        .set_user_paging_ladder(&project_id, &user_id, steps.clone())
        .await?;
    Ok(json_no_cache(&json!({
        "applied": true,
        "userId": user_id,
        "steps": steps,
    })))
}

async fn paging_ladder_apply(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Json(body): Json<PagingLadderApplyRequest>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, caller_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    if body.steps.is_empty() {
        return Err(DomainError::BadData(
            "Paging ladder must include at least one step.".to_string(),
        ));
    }
    let target_uid = match body.user_id.as_deref() {
        Some(raw) => parse_uuid(
            raw,
            "The member to save a ladder for is not one OneUptime knows. Open their page under Users, then save again.",
        )?,
        None => caller_id.clone(),
    };
    if target_uid != caller_id
        && !holds_any_permission(&props, &project_id, PAGING_LADDER_ADMIN_PERMS)
    {
        return Err(DomainError::NotAuthorized(
            PAGING_LADDER_NOT_ALLOWED.to_string(),
        ));
    }

    state
        .oncall_store
        .set_user_paging_ladder(&project_id, &target_uid, body.steps.clone())
        .await?;
    Ok(json_no_cache(&json!({
        "applied": true,
        "userId": target_uid,
        "steps": body.steps,
    })))
}

// ============================================================================
// 11. HolidayCalendarAPI (`read-now`)
// ============================================================================

async fn holiday_calendar_read_now(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let project_id = assert_authenticated_project_principal(&props)?;
    assert_credential_can_write(&props)?;
    let cal_id = parse_uuid(&id, HOLIDAY_CALENDAR_NOT_FOUND)?;
    let mut cal = state
        .oncall_store
        .get_holiday_calendar(&cal_id)
        .await?
        .filter(|c| {
            c.project_id.eq_ignore_ascii_case(&project_id)
                && holds_any_permission(&props, &project_id, HOLIDAY_CALENDAR_UPDATE_PERMS)
        })
        .ok_or_else(|| DomainError::NotFound(HOLIDAY_CALENDAR_NOT_FOUND.to_string()))?;

    // `HolidayCalendarRefresher.readNow`: a calendar with a link, not read a moment ago.
    if cal
        .calendar_host
        .as_deref()
        .is_none_or(|host| host.trim().is_empty())
    {
        return Err(DomainError::BadData(HOLIDAY_CALENDAR_NO_LINK.to_string()));
    }
    let now = state.clock.now();
    if cal
        .last_read_attempt_at
        .is_some_and(|last| (now - last).num_seconds() < HOLIDAY_READ_COOLDOWN_SECS)
    {
        return Err(DomainError::BadData(HOLIDAY_READ_TOO_SOON.to_string()));
    }

    // `readCalendar`: what the read found is written on the calendar - a failed read too,
    // read again in an hour (`HOLIDAY_CALENDAR_RETRY_AFTER_FAILURE_IN_MINUTES`) - and the
    // answer is the calendar's status either way. A failure is kept in the dispatcher's
    // words, with no status: it reports neither Node's error code nor the link's status.
    cal.last_read_attempt_at = Some(now);
    match state
        .notification_dispatcher
        .refresh_holiday_calendar(&cal)
        .await
    {
        Ok((holidays, _)) => {
            cal.holidays = holidays;
            cal.last_read_at = Some(now);
            cal.last_read_error = None;
            cal.last_read_http_status = None;
            cal.next_read_at = Some(now + Duration::hours(24));
        }
        Err(err) => {
            cal.last_read_error = Some(err.to_string());
            cal.last_read_http_status = None;
            cal.next_read_at = Some(now + Duration::minutes(60));
        }
    }
    state
        .oncall_store
        .upsert_holiday_calendar(cal.clone())
        .await?;
    Ok(json_no_cache(&json!({
        "_id": cal.id,
        "name": cal.name,
        "calendarHost": cal.calendar_host,
        "lastReadAt": cal.last_read_at,
        "lastReadAttemptAt": cal.last_read_attempt_at,
        "lastReadError": cal.last_read_error,
        "lastReadHttpStatus": cal.last_read_http_status,
        "nextReadAt": cal.next_read_at,
    })))
}

/// Helper summarizing mobile on-call endpoint contract coverage for integration checks.
pub fn mobile_oncall_contract_routes() -> HashMap<&'static str, &'static str> {
    HashMap::from([
        (
            "currentOnDutyPolicies",
            "GET /on-call-duty-policy/current-on-duty-escalation-policies",
        ),
        ("passOn", "POST /on-call-page/pass-on/:recordType/:recordId"),
        (
            "acknowledge",
            "POST /on-call-page/acknowledge/:recordType/:recordId",
        ),
        ("seen", "POST /on-call-page/seen/:recordType/:recordId"),
        (
            "overrideAddAccess",
            "POST /on-call-duty-policy-user-override/add-access",
        ),
        (
            "overrideEndNow",
            "POST /on-call-duty-policy-user-override/:id/end-now",
        ),
        ("testPagePerson", "POST /on-call-test-page/page-person"),
        (
            "testPageAcknowledge",
            "POST /on-call-test-page/acknowledge/:userOnCallLogTimelineId",
        ),
        (
            "testPageResult",
            "GET /on-call-test-page/result/:executionLogId",
        ),
    ])
}
