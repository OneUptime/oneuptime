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

mod keypad_ladder_holidays;
mod layers_audit;
mod pass_on_readiness;
mod schedules;
mod test_page;
mod timeline;

pub use keypad_ladder_holidays::mobile_oncall_contract_routes;
use keypad_ladder_holidays::*;
use layers_audit::LayersAudit;
use pass_on_readiness::*;
use schedules::*;
use test_page::*;
use timeline::*;

use crate::call_keypad::{answer_keypad_press, KeypadPress};
use crate::custom_channel_actions;
use crate::escalation::{
    pass_on_result_sentence, ExecutionLogRecord, ExecutionLogTimelineRecord,
    OnCallDutyPolicyStatus, PassOnOutcome, PassOnRefusal, StartExecutionRequest,
    TriggeredRecordKind, UserNotificationExecutionStatus, UserOnCallLogRecord,
    UserOnCallLogTimelineRecord, ON_CALL_PAGE_SENT_STATUS_MESSAGE, PAGE_SCHEDULED_MESSAGE,
    SENDING_NOTIFICATION_TO_USER_MESSAGE,
};
use crate::fire_drill::{
    build_who_is_told_from_monitor, failure_to_preview, failure_to_start, fire_drill_event,
    fire_drill_failures, fire_drill_policies, fire_drill_severity_id, read_fire_drill_event_key,
    read_object_id, MonitorWhoIsToldContext, WhoIsToldResult,
    ON_CALL_FIRE_DRILL_EVENT_KEY_MISSING_MESSAGE, ON_CALL_FIRE_DRILL_NOT_ALLOWED_MESSAGE,
};
use crate::hooks::user_overrides;
use crate::incidents_api::{is_uuid_text, TableAccess, MONITOR_READ};
use crate::link_pages::{
    handle_acknowledge_post, handle_pass_on_post, render_acknowledge_page, render_pass_on_page,
};
use crate::live_notifications::parse_calendar_read_error;
use crate::page_links::PAGE_LINK_TOKEN_PARAM;
use crate::readiness::{self, PersonReadiness, ReadinessSummary, Status as ReadinessStatus};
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
    OnCallScheduleRecord, PagingLadderKeepCard, PagingLadderRuleChange, PagingLadderSaveResult,
    PagingLadderSaveStep, PagingLadderStep, ProjectReadinessSettings, StoredScheduleLayer,
    StoredScheduleLayerUser, TeamRecord, SCHEDULE_LAYERS_CONFLICT_MESSAGE,
};
use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, Query, RawQuery, State};
use axum::http::{header, HeaderMap};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, SecondsFormat, Timelike, Utc};
use ou_db_pg::rbac::{plan_required_message, PLAN_UNKNOWN_MESSAGE, SUBSCRIPTION_UNPAID_MESSAGE};
use ou_db_pg::service::{AuditEvent, AuditUpdate};
use ou_db_pg::table_permission::{
    assert_can_operate_on_table, check_model_permissions, ModelPermissions,
};
use ou_db_pg::{DatabaseRequestType, InteractionProps, PermissionScope, PlanType};
use ou_schema_ir::table_permissions as ir_table_permissions;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// Who may read the project's on-call time logs: the read permissions of
/// `OnCallDutyPolicyTimeLog` (`Models/DatabaseModels/OnCallDutyPolicyTimeLog.ts`), which
/// `OnCallDutyPolicyTimeLogAPI.ts` asks with `assertCanReadTable`.
pub(super) const TIME_LOG_READ_PERMS: &[&str] = &[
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
pub(super) const ACT_ON_MEMBER_PERMS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "OnCallAdmin",
    "EditProjectOnCallDutyPolicy",
];

/// Who may test an on-call policy: who may edit it, the update permissions of
/// `OnCallDutyPolicy` (`TestSendAccess.assertMaySendTestOfSetting`).
pub(super) const POLICY_EDIT_PERMS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "OnCallAdmin",
    "OnCallMember",
    "EditProjectOnCallDutyPolicy",
];

/// Who may change another member's paging ladder (`PagingLadderDefault.ts`,
/// `PAGING_LADDER_ADMIN_PERMISSIONS`).
pub(super) const PAGING_LADDER_ADMIN_PERMS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "EditProjectUserNotificationRule",
];

/// Who may update a holiday calendar, and so read it now: its update permissions
/// (`Models/DatabaseModels/HolidayCalendar.ts`), which `findOneUpdatableById` asks.
pub(super) const HOLIDAY_CALENDAR_UPDATE_PERMS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "OnCallAdmin",
    "OnCallMember",
    "EditProjectOnCallDutyPolicySchedule",
];

/// `OnCallTestPageAPI.ts`, `ON_CALL_TEST_POLICY_NOT_ALLOWED_MESSAGE`.
pub(super) const TEST_POLICY_NOT_ALLOWED: &str =
    "You can test an on-call policy you can edit. Ask a Project Admin, or an owner of the policy.";

/// `PagingLadderService.ts`, `PAGING_LADDER_NOT_ALLOWED_MESSAGE`.
pub(super) const PAGING_LADDER_NOT_ALLOWED: &str = "You can change your own ladder. To change a member's, ask a Project Admin, or someone who may edit members' notification rules.";

/// `HolidayCalendarAPI.ts`, `HOLIDAY_CALENDAR_NOT_FOUND_MESSAGE`: a calendar the caller may
/// not update is answered as missing.
pub(super) const HOLIDAY_CALENDAR_NOT_FOUND: &str =
    "Holiday calendar not found, or you do not have access to it.";

/// Who may read an override, and so find it to end it: the read permissions of
/// `OnCallDutyPolicyUserOverride` (`Models/DatabaseModels/OnCallDutyPolicyUserOverride.ts`).
pub(super) const OVERRIDE_READ_PERMS: &[&str] = &[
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
pub(super) const OVERRIDE_UPDATE_PERMS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "OnCallAdmin",
    "OnCallMember",
    "EditOnCallDutyPolicyUserOverride",
];

/// Who may add an override for somebody else (`add-access`'s own answer, which Node words as
/// the policies the caller may add one on).
pub(super) const OVERRIDE_WRITE_PERMS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "CreateOnCallDutyPolicyUserOverride",
    "EditOnCallDutyPolicyUserOverride",
];

/// Who may read a test page's result besides who sent it and who it paged: who may read the
/// project's on-call execution logs (`OnCallTestPageService.ts`,
/// `ON_CALL_TEST_PAGE_RESULT_READ_PERMISSIONS`).
pub(super) const TEST_PAGE_RESULT_READ_PERMS: &[&str] = &[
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
pub(super) const NOT_AUTHORIZED: &str = "You are not authorized to access this project's data.";

/// `HOLIDAY_CALENDAR_READ_NOW_COOLDOWN_IN_SECONDS`: a calendar is read at most this often.
pub(super) const HOLIDAY_READ_COOLDOWN_SECS: i64 = 30;
/// `HOLIDAY_CALENDAR_READ_TOO_SOON_MESSAGE`.
pub(super) const HOLIDAY_READ_TOO_SOON: &str =
    "This calendar was read a moment ago. Try again in a few seconds.";
/// `HOLIDAY_CALENDAR_NO_LINK_MESSAGE`.
pub(super) const HOLIDAY_CALENDAR_NO_LINK: &str =
    "This calendar has no link to read. Add one, or type its holidays in.";
/// Setup reminder quiet window: 24 hours (`OnCallSetupReminderService.REMINDER_WINDOW_IN_SECONDS`).
pub(super) const SETUP_REMINDER_COOLDOWN_SECS: i64 = 24 * 60 * 60;
/// Valkey namespace for setup-reminder throttling (`REMINDER_THROTTLE_NAMESPACE`).
pub(super) const SETUP_REMINDER_THROTTLE_NAMESPACE: &str = "oncall-setup-reminder";
/// Max recipients in one batch setup-reminder request (`SETUP_REMINDER_MAX_RECIPIENTS`).
pub(super) const SETUP_REMINDER_MAX_RECIPIENTS: usize = 250;
/// Short TTL for cached on-call readiness answers (seconds).
pub(super) const READINESS_CACHE_TTL_SECS: i64 = 10;
/// Default page size for paged readiness summaries (`READINESS_PAGE_SIZE_DEFAULT`).
pub(super) const READINESS_PAGE_SIZE_DEFAULT: usize = 100;
/// Maximum page size for paged readiness summaries (`READINESS_PAGE_SIZE_MAX`).
pub(super) const READINESS_PAGE_SIZE_MAX: usize = 500;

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
        // CustomNotificationChannelAPI's action links (`CustomChannelActions`).
        .route(
            "/custom-notification-channel/page/{notificationId}/{action}",
            post(custom_channel_page_action),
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

pub(super) async fn resolve_auth(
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

/// The escalation rules the signed-in caller is currently on duty for (`OnCallDutyPolicyAPI.ts`),
/// answering `escalationRulesByUser`, `escalationRulesByTeam`, and `escalationRulesBySchedule`
/// (with nested `onCallDutyPolicy`, `onCallDutyPolicyEscalationRule`, `team`, and
/// `onCallDutyPolicySchedule` objects) alongside compat `onCallDutyPolicies` and `evaluatedAt`.
///
/// Supports both single-tenant (tenant header) and cross-project (`is-multi-tenant-query: true`)
/// requests used by the Dashboard header, My On-Call Policies, and the mobile app (`#14416`).
pub(super) async fn current_on_duty_escalation_policies(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;

    let is_multi_tenant = props.is_multi_tenant_request
        || headers
            .get("is-multi-tenant-query")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");

    let (project_ids, user_id) = if is_multi_tenant {
        let uid = props
            .user_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| DomainError::BadData("Invalid userId.".to_string()))?
            .to_lowercase();
        let mut seen: HashSet<String> = HashSet::new();
        let mut projects: Vec<String> = Vec::new();
        for (pid, tenant) in &props.user_tenant_access_permission {
            if !is_uuid_text(pid) || tenant.is_sso_sign_in_awaited {
                continue;
            }
            if holds_any_permission(&props, pid, &["ProjectUser"])
                && seen.insert(pid.to_lowercase())
            {
                projects.push(pid.to_lowercase());
            }
        }
        if projects.is_empty() && (props.is_root || props.is_master_admin) {
            for pid in state
                .oncall_store
                .list_user_projects_with_on_call_policies(&uid)
                .await?
            {
                if seen.insert(pid.to_lowercase()) {
                    projects.push(pid.to_lowercase());
                }
            }
        }
        projects.sort();
        (projects, uid)
    } else {
        let (project_id, uid) = assert_authenticated_project_member(&props)?;
        state
            .assert_product_enabled(Some(&project_id), "OnCall")
            .await?;
        (vec![project_id], uid)
    };

    let now = state.clock.now();
    let empty_passed = HashSet::new();
    let mut escalation_rules_by_user: Vec<Value> = Vec::new();
    let mut escalation_rules_by_team: Vec<Value> = Vec::new();
    let mut escalation_rules_by_schedule: Vec<Value> = Vec::new();
    let mut on_duty: Vec<Value> = Vec::new();

    for project_id in &project_ids {
        let policies = state.oncall_store.list_policies(project_id).await?;
        let teams: HashMap<String, TeamRecord> = state
            .oncall_store
            .list_teams(project_id)
            .await?
            .into_iter()
            .map(|t| (t.id.to_lowercase(), t))
            .collect();
        let schedules: HashMap<String, OnCallScheduleRecord> = state
            .oncall_store
            .list_schedules(project_id)
            .await?
            .into_iter()
            .map(|s| (s.id.to_lowercase(), s))
            .collect();
        let overrides: Vec<UserOverrideRecord> = state
            .oncall_store
            .list_overrides(project_id)
            .await?
            .into_iter()
            .map(|o| o.record)
            .collect();

        // Pre-resolve which schedules currently have `user_id` on duty (honoring active overrides).
        let mut active_schedule_ids: HashSet<String> = HashSet::new();
        for (sched_key, sched) in &schedules {
            let layers = state.escalation_engine.build_layer_inputs(sched).await?;
            let current = ScheduleResolution::resolve_current_user(
                &layers,
                &overrides,
                None,
                now,
                SimulationCaps::default(),
            );
            if current
                .as_deref()
                .is_some_and(|u| u.eq_ignore_ascii_case(&user_id))
            {
                active_schedule_ids.insert(sched_key.clone());
            }
        }

        for pol in policies {
            let rules = state.oncall_store.list_escalation_rules(&pol.id).await?;
            let mut matched_rule_ids = Vec::new();
            for rule in &rules {
                let (targets, _) = state
                    .escalation_engine
                    .resolve_rule_targets(&pol, rule, &overrides, &empty_passed, now)
                    .await?;
                let user_is_target = targets.iter().any(|u| u.eq_ignore_ascii_case(&user_id));
                if user_is_target {
                    matched_rule_ids.push(rule.id.clone());
                }

                let policy_obj = json!({
                    "_id": pol.id,
                    "name": pol.name,
                    "projectId": project_id,
                });
                let rule_obj = json!({
                    "_id": rule.id,
                    "name": rule.name,
                    "order": rule.order,
                    "projectId": project_id,
                });

                let directly_named = rule
                    .user_ids
                    .iter()
                    .any(|u| u.eq_ignore_ascii_case(&user_id));
                let mut matched_via_team_or_sched = false;

                for team_id in &rule.team_ids {
                    if let Some(team) = teams.get(&team_id.to_lowercase()) {
                        if team
                            .member_user_ids
                            .iter()
                            .any(|m| m.eq_ignore_ascii_case(&user_id))
                        {
                            matched_via_team_or_sched = true;
                            escalation_rules_by_team.push(json!({
                                "_id": format!("{}:{}:team", rule.id, team.id),
                                "projectId": project_id,
                                "teamId": team.id,
                                "onCallDutyPolicyId": pol.id,
                                "onCallDutyPolicyEscalationRuleId": rule.id,
                                "team": { "_id": team.id, "name": team.name },
                                "onCallDutyPolicy": policy_obj,
                                "onCallDutyPolicyEscalationRule": rule_obj,
                            }));
                        }
                    }
                }

                for sched_id in &rule.schedule_ids {
                    let key = sched_id.to_lowercase();
                    if let Some(sched) = schedules.get(&key) {
                        let on_sched = active_schedule_ids.contains(&key)
                            || state
                                .escalation_engine
                                .build_layer_inputs(sched)
                                .await
                                .ok()
                                .and_then(|layers| {
                                    ScheduleResolution::resolve_current_user(
                                        &layers,
                                        &overrides,
                                        Some(&pol.id),
                                        now,
                                        SimulationCaps::default(),
                                    )
                                })
                                .is_some_and(|u| u.eq_ignore_ascii_case(&user_id));
                        if on_sched {
                            matched_via_team_or_sched = true;
                            escalation_rules_by_schedule.push(json!({
                                "_id": format!("{}:{}:schedule", rule.id, sched.id),
                                "projectId": project_id,
                                "onCallDutyPolicyScheduleId": sched.id,
                                "onCallDutyPolicyId": pol.id,
                                "onCallDutyPolicyEscalationRuleId": rule.id,
                                "onCallDutyPolicySchedule": { "_id": sched.id, "name": sched.name },
                                "onCallDutyPolicy": policy_obj,
                                "onCallDutyPolicyEscalationRule": rule_obj,
                            }));
                        }
                    }
                }

                // Direct rule assignment, or covering via override when not already listed via team/schedule.
                if directly_named || (user_is_target && !matched_via_team_or_sched) {
                    escalation_rules_by_user.push(json!({
                        "_id": format!("{}:{}:user", rule.id, user_id),
                        "projectId": project_id,
                        "userId": user_id,
                        "onCallDutyPolicyId": pol.id,
                        "onCallDutyPolicyEscalationRuleId": rule.id,
                        "onCallDutyPolicy": policy_obj,
                        "onCallDutyPolicyEscalationRule": rule_obj,
                    }));
                }
            }
            if !matched_rule_ids.is_empty() {
                on_duty.push(json!({
                    "projectId": project_id,
                    "policyId": pol.id,
                    "policyName": pol.name,
                    "escalationRuleIds": matched_rule_ids,
                }));
            }
        }
    }

    Ok(json_no_cache(&json!({
        "escalationRulesByUser": escalation_rules_by_user,
        "escalationRulesByTeam": escalation_rules_by_team,
        "escalationRulesBySchedule": escalation_rules_by_schedule,
        "onCallDutyPolicies": on_duty,
        "evaluatedAt": now,
    })))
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
pub(super) struct MinutesByUserRequest {
    #[serde(default)]
    starts_at: Option<serde_json::Value>,
    #[serde(default)]
    ends_at: Option<serde_json::Value>,
    #[serde(default)]
    on_call_duty_policy_id: Option<String>,
}

/// A moment of the range, as `readOnCallTimeByUserRequest` reads one: none when it is not
/// a date with its time and offset.
pub(super) fn range_moment(value: Option<&serde_json::Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

pub(super) async fn time_log_minutes_by_user(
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

    // Resolve User name, email and profilePictureId (`OnCallDutyPolicyTimeLogAPI.ts`, #14416, #14397).
    let ordered_user_ids: Vec<String> = stints_in_order
        .into_iter()
        .filter_map(|(_, user_id)| listed.insert(user_id.clone()).then_some(user_id))
        .collect();
    let profiles = state
        .oncall_store
        .resolve_user_profiles(&project_id, &ordered_user_ids)
        .await
        .unwrap_or_default();

    let users: Vec<serde_json::Value> = ordered_user_ids
        .into_iter()
        .map(|user_id| {
            let mut user_obj = serde_json::Map::new();
            user_obj.insert("_id".to_string(), json!(user_id));
            if let Some(profile) = profiles.get(&user_id) {
                if let Some(ref name) = profile.name {
                    if !name.trim().is_empty() {
                        user_obj.insert("name".to_string(), json!(name));
                    }
                }
                if let Some(ref email) = profile.email {
                    if !email.trim().is_empty() {
                        user_obj.insert("email".to_string(), json!(email));
                    }
                }
                if let Some(ref pic) = profile.profile_picture_id {
                    if !pic.trim().is_empty() {
                        user_obj.insert("profilePictureId".to_string(), json!(pic));
                    }
                }
            }
            json!({
                "userId": user_id,
                "minutes": minutes_map.get(&user_id).copied().unwrap_or(0),
                "user": Value::Object(user_obj),
            })
        })
        .collect();
    Ok(json_no_cache(&json!({ "users": users })))
}

// ============================================================================
// 4. OnCallDutyPolicyUserOverrideAPI (`add-access`, `end-now`)
// ============================================================================

/// Maximum on-call policies `POST /on-call-duty-policy-user-override/add-access` accepts
/// (`USER_OVERRIDE_ADD_ACCESS_MAX_POLICIES`).
pub(super) const USER_OVERRIDE_ADD_ACCESS_MAX_POLICIES: usize = 100;

/// Checks whether the caller holds a project-wide (unscoped, unblocked) grant in `permissions`.
pub(super) fn holds_global_permission(
    props: &InteractionProps,
    project_id: &str,
    permissions: &[&str],
) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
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
    let blocked_globally = tenant.permissions.iter().any(|row| {
        row.is_block_permission
            && permissions.contains(&row.permission.as_str())
            && row.label_ids.is_empty()
    });
    if blocked_globally {
        return false;
    }
    tenant.permissions.iter().any(|row| {
        !row.is_block_permission
            && permissions.contains(&row.permission.as_str())
            && row.scope != Some(PermissionScope::Owned)
            && row.label_ids.is_empty()
    })
}

/// `POST /on-call-duty-policy-user-override/add-access`: answers `{ global, onCallDutyPolicyIds }`
/// (`UserOverrideAddAccessUtil`, `#14416`) plus compat `{ canAddForSelf, canAddForOthers, userId }`.
pub(super) async fn override_add_access(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let project_id = assert_authenticated_project_principal(&props)?;

    // Parse optional `onCallDutyPolicyIds` exactly as `UserOverrideAddAccessUtil.parseRequest` does.
    let mut asked_ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    if let Some(Json(Value::Object(map))) = body {
        if let Some(val) = map.get("onCallDutyPolicyIds") {
            if !val.is_null() {
                let Some(arr) = val.as_array() else {
                    return Err(DomainError::BadData(
                        "onCallDutyPolicyIds must be a list of on-call policy IDs.".to_string(),
                    ));
                };
                for item in arr {
                    let Some(raw) = item.as_str() else {
                        return Err(DomainError::BadData(
                            "onCallDutyPolicyIds must be a list of on-call policy IDs.".to_string(),
                        ));
                    };
                    let trimmed = raw.trim();
                    if !is_uuid_text(trimmed) {
                        return Err(DomainError::BadData(
                            "onCallDutyPolicyIds must be a list of on-call policy IDs.".to_string(),
                        ));
                    }
                    let lower = trimmed.to_lowercase();
                    if seen.insert(lower.clone()) {
                        asked_ids.push(lower);
                    }
                }
                if asked_ids.len() > USER_OVERRIDE_ADD_ACCESS_MAX_POLICIES {
                    return Err(DomainError::BadData(format!(
                        "Ask about at most {USER_OVERRIDE_ADD_ACCESS_MAX_POLICIES} on-call policies at a time."
                    )));
                }
            }
        }
    }

    if let Some(service) = state.record_service() {
        let access = user_overrides::add_access(&service, &asked_ids, &props).await?;
        return Ok(json_no_cache(&json!({
            "global": access.global,
            "onCallDutyPolicyIds": access.policy_ids,
        })));
    }

    let can_add_for_others = holds_any_permission(&props, &project_id, OVERRIDE_WRITE_PERMS);
    let global = holds_global_permission(&props, &project_id, OVERRIDE_WRITE_PERMS);

    let mut allowed_policy_ids: Vec<String> = Vec::new();
    if !asked_ids.is_empty() && can_add_for_others {
        let caller_teams = caller_team_ids_for_schedule(&state, &props, &project_id).await;
        let project_policies: HashMap<String, OnCallPolicyRecord> = state
            .oncall_store
            .list_policies(&project_id)
            .await?
            .into_iter()
            .map(|p| (p.id.to_lowercase(), p))
            .collect();
        for pid in asked_ids {
            let Some(policy) = project_policies.get(&pid) else {
                continue;
            };
            if global {
                allowed_policy_ids.push(pid);
                continue;
            }
            let owns = policy
                .owner_team_ids
                .iter()
                .any(|t| caller_teams.contains(&t.to_lowercase()));
            let allowed = props
                .user_tenant_access_permission
                .iter()
                .find(|(t, _)| t.eq_ignore_ascii_case(&project_id))
                .is_some_and(|(_, tenant)| {
                    !tenant.is_sso_sign_in_awaited
                        && tenant.permissions.iter().any(|row| {
                            !row.is_block_permission
                                && OVERRIDE_WRITE_PERMS.contains(&row.permission.as_str())
                                && (row.scope != Some(PermissionScope::Owned) || owns)
                        })
                });
            if allowed {
                allowed_policy_ids.push(pid);
            }
        }
    }

    Ok(json_no_cache(&json!({
        "global": global,
        "onCallDutyPolicyIds": allowed_policy_ids,
        "canAddForSelf": props.user_id.is_some(),
        "canAddForOthers": can_add_for_others,
        "userId": props.user_id,
    })))
}

/// `POST /on-call-duty-policy-user-override/:id/end-now`: ends an override under way at the
/// server's own now, as `OnCallDutyPolicyUserOverrideService.endNow` does - an edit of its end
/// by the caller, with the permission, the rules and what is told of any edit of one - and
/// answers `{_id, endsAt}`.
pub(super) async fn override_end_now(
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
    if let (Some(service), Ok(id)) = (state.record_service(), Uuid::parse_str(&override_id)) {
        let ends_at =
            user_overrides::end_override_now(&service, id, &props, state.clock.now()).await?;
        return Ok(json_no_cache(&json!({
            "_id": override_id,
            "endsAt": ends_at,
        })));
    }

    let mut ov = state
        .oncall_store
        .get_override(&override_id)
        .await?
        .filter(|o| {
            o.project_id.eq_ignore_ascii_case(&project_id)
                && holds_any_permission(&props, &project_id, OVERRIDE_READ_PERMS)
        })
        .ok_or_else(|| {
            DomainError::NotFound(user_overrides::USER_OVERRIDE_NOT_FOUND_MESSAGE.to_string())
        })?;

    let ends_at = end_now(ov.record.starts_at, ov.record.ends_at, state.clock.now())?;
    if !holds_any_permission(&props, &project_id, OVERRIDE_UPDATE_PERMS) {
        return Err(DomainError::NotAuthorized(
            user_overrides::END_OVERRIDE_REFUSAL.to_string(),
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
pub(crate) fn end_now(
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
pub(super) fn start_of_minute(at: DateTime<Utc>) -> DateTime<Utc> {
    at - Duration::seconds(i64::from(at.second()))
        - Duration::nanoseconds(i64::from(at.nanosecond()))
}

#[cfg(test)]
mod routes_coverage_tests;
