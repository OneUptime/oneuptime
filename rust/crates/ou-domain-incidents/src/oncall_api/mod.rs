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
mod on_call_time;
mod pass_on_readiness;
mod schedule_reach;
mod schedules;
mod setup_reminder;
mod test_page;
mod test_page_line;
mod test_page_preview;
mod test_page_result;
mod timeline;

use keypad_ladder_holidays::*;
use layers_audit::LayersAudit;
use pass_on_readiness::*;
use schedule_reach::{CallerReach, OverrideScopes};
use schedules::*;
use setup_reminder::readiness_send_setup_reminder;
use test_page::*;
use test_page_preview::{test_page_preview, TestPreview};
pub(crate) use test_page_result::read_test_page_result;
use test_page_result::test_page_result;
use timeline::*;

use crate::call_keypad::{answer_keypad_press, KeypadPress};
use crate::custom_channel_actions;
use crate::escalation::{
    ExecutionLogRecord, ExecutionLogTimelineRecord, OnCallDutyPolicyStatus, PassOnOutcome,
    PassOnReader, PassOnRefusal, PassOnWords, StartExecutionRequest, TriggeredRecordKind,
    UserNotificationExecutionStatus, UserOnCallLogRecord, UserOnCallLogTimelineRecord,
    PAGE_SCHEDULED_MESSAGE, SENDING_NOTIFICATION_TO_USER_MESSAGE,
};
use crate::fire_drill::{
    build_who_is_told_from_monitor, failure_to_preview, failure_to_start, fire_drill_event,
    fire_drill_failures, fire_drill_policies, fire_drill_severity_id, read_fire_drill_event_key,
    read_object_id, MonitorWhoIsToldContext, PolicyToTest, WhoIsToldResult,
    ON_CALL_FIRE_DRILL_EVENT_KEY_MISSING_MESSAGE, ON_CALL_FIRE_DRILL_NOT_ALLOWED_MESSAGE,
};
use crate::hooks::{user_overrides, ON_DUTY_POLICIES_CACHE_NAMESPACE};
use crate::incidents_api::{
    find_readable_ids_via_pg, is_uuid_text, monitor_who_is_told, read_monitor_as_caller,
    TableAccess, MONITOR_READ,
};
use crate::link_pages::{
    handle_acknowledge_post, handle_pass_on_post, render_acknowledge_page, render_pass_on_page,
};
use crate::page_links::PAGE_LINK_TOKEN_PARAM;
use crate::readiness::{self, PersonReadiness, ReadinessSummary, Status as ReadinessStatus};
use crate::schedule_layers_save::{
    parse_save_layers_request, plan_save_layers, unchanged_request, ScheduleLayersSavePlan,
};
use crate::schedule_math::{
    schedule_on_call_hours, OverrideContext, ScheduleLayersSaveUtil, ScheduleResolution,
    TimelineShift, UserOverrideRecord, UtcInterval,
};
use crate::state::{
    assert_authenticated_project_member, assert_authenticated_project_principal,
    assert_credential_can_write, assert_credentials_present, assert_tenant_scoped,
    authenticate_http, get_openable_project_ids, holds_any_permission, json_no_cache, parse_uuid,
    schedule_layers_state_of, CachedProjectOnDuty, DomainError, EscalationRuleRecord,
    FireDrillRecord, HolidayCalendarRecord, IncidentsDomainState, OnCallPolicyRecord,
    OnCallRuleKind, OnCallScheduleRecord, PagingLadderKeepCard, PagingLadderRuleChange,
    PagingLadderSaveResult, PagingLadderSaveStep, PagingLadderStep, ProjectReadinessSettings,
    StoredScheduleLayer, StoredScheduleLayerUser, TeamRecord, SCHEDULE_LAYERS_CONFLICT_MESSAGE,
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
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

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

/// The refusal of a caller who may not do something in the project, in the words every
/// route's is (`CommonAPI.assertResourceBelongsToProject`), so it tells nothing apart.
pub(super) const NOT_AUTHORIZED: &str = "You are not authorized to access this project's data.";

/// `HOLIDAY_CALENDAR_READ_TOO_SOON_MESSAGE`.
pub(super) const HOLIDAY_READ_TOO_SOON: &str =
    "This calendar was read a moment ago. Try again in a few seconds.";
/// `HOLIDAY_CALENDAR_NO_LINK_MESSAGE`.
pub(super) const HOLIDAY_CALENDAR_NO_LINK: &str =
    "This calendar has no link to read. Add one, or type its holidays in.";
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
            post(on_call_time::time_log_minutes_by_user),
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

/// Maximum lifetime for cached per-(project, user) on-duty answers (matching Node's
/// `OnDutyPoliciesCache.TTL_MS`).
const ON_DUTY_CACHE_TTL_SECS: i64 = 60;

/// Evaluates or returns the cached on-duty escalation rules for `(project_id, user_id)` at `now`,
/// reading each project's policies, escalation rules, teams, schedules, holiday calendars, and
/// overrides in O(1) queries independent of policy/rule count (#21650).
pub(crate) async fn project_on_duty_for_user(
    state: &IncidentsDomainState,
    project_id: &str,
    user_id: &str,
    now: DateTime<Utc>,
) -> Result<CachedProjectOnDuty, DomainError> {
    let project_key = project_id.to_lowercase();
    let cache_key = format!("{project_key}:{}", user_id.to_lowercase());
    let generation = match state.cache_backend() {
        Some(cache) => cache
            .get(&format!("{ON_DUTY_POLICIES_CACHE_NAMESPACE}-{project_key}"))
            .await
            .ok()
            .flatten(),
        None => None,
    };
    let store_epoch = state.oncall_store.mutation_epoch();

    {
        let guard = state.on_duty_cache.read();
        if let Some(entry) = guard.get(&cache_key) {
            if entry.generation == generation
                && entry.store_epoch == store_epoch
                && now >= entry.cached_at
                && now < entry.expires_at
            {
                return Ok(entry.clone());
            }
        }
    }

    // Nobody is on call for an archived policy: it pages nobody.
    let policies = state
        .oncall_store
        .list_policies_in_service(project_id)
        .await?;
    let all_rules = state
        .oncall_store
        .list_project_escalation_rules(project_id)
        .await?;
    let mut rules_by_policy: HashMap<String, Vec<EscalationRuleRecord>> = HashMap::new();
    let mut needs_teams = false;
    let mut referenced_schedule_ids: HashSet<String> = HashSet::new();
    for rule in all_rules {
        if !rule.team_ids.is_empty() {
            needs_teams = true;
        }
        for sched_id in &rule.schedule_ids {
            referenced_schedule_ids.insert(sched_id.to_lowercase());
        }
        rules_by_policy
            .entry(rule.on_call_duty_policy_id.to_lowercase())
            .or_default()
            .push(rule);
    }

    let teams: HashMap<String, TeamRecord> = if needs_teams {
        state
            .oncall_store
            .list_teams(project_id)
            .await?
            .into_iter()
            .map(|t| (t.id.to_lowercase(), t))
            .collect()
    } else {
        HashMap::new()
    };
    let overrides: Vec<UserOverrideRecord> = state
        .oncall_store
        .list_overrides(project_id)
        .await?
        .into_iter()
        .map(|o| o.record)
        .collect();
    let schedules: HashMap<String, OnCallScheduleRecord> = if referenced_schedule_ids.is_empty() {
        HashMap::new()
    } else {
        state
            .oncall_store
            .list_schedules(project_id)
            .await?
            .into_iter()
            .map(|s| (s.id.to_lowercase(), s))
            .collect()
    };
    let mut calendar_ids: Vec<String> = Vec::new();
    for sched_id in &referenced_schedule_ids {
        if let Some(sched) = schedules.get(sched_id) {
            for layer in &sched.layers {
                if let Some(cal_id) = layer.holiday_calendar_id.as_deref() {
                    calendar_ids.push(cal_id.to_lowercase());
                }
            }
        }
    }
    calendar_ids.sort();
    calendar_ids.dedup();
    let calendars: HashMap<String, HolidayCalendarRecord> = if calendar_ids.is_empty() {
        HashMap::new()
    } else {
        state
            .oncall_store
            .list_holiday_calendars_by_ids(&calendar_ids)
            .await?
            .into_iter()
            .map(|c| (c.id.to_lowercase(), c))
            .collect()
    };

    let matched = state
        .escalation_engine
        .project_on_duty_ways(
            project_id,
            &policies,
            &rules_by_policy,
            &teams,
            &schedules,
            &calendars,
            &overrides,
            user_id,
            now,
        )
        .await?;

    let mut by_user: Vec<Value> = Vec::new();
    let mut by_team: Vec<Value> = Vec::new();
    let mut by_schedule: Vec<Value> = Vec::new();
    let mut matched_by_policy: HashMap<usize, Vec<String>> = HashMap::new();

    for (pol_idx, rule_idx, ways) in matched {
        let pol = &policies[pol_idx];
        let Some(rule) = rules_by_policy
            .get(&pol.id.to_lowercase())
            .and_then(|rules| rules.get(rule_idx))
        else {
            continue;
        };
        matched_by_policy
            .entry(pol_idx)
            .or_default()
            .push(rule.id.clone());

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
        for way in ways {
            if let Some(team_id) = way.team_id {
                let team = teams.get(&team_id);
                by_team.push(json!({
                    "_id": format!("{}:{team_id}:team", rule.id),
                    "projectId": project_id,
                    "teamId": team_id,
                    "onCallDutyPolicyId": pol.id,
                    "onCallDutyPolicyEscalationRuleId": rule.id,
                    "team": { "_id": team_id, "name": team.map(|team| &team.name) },
                    "onCallDutyPolicy": policy_obj,
                    "onCallDutyPolicyEscalationRule": rule_obj,
                }));
            } else if let Some(schedule_id) = way.schedule_id {
                let schedule = schedules.get(&schedule_id);
                by_schedule.push(json!({
                    "_id": format!("{}:{schedule_id}:schedule", rule.id),
                    "projectId": project_id,
                    "onCallDutyPolicyScheduleId": schedule_id,
                    "onCallDutyPolicyId": pol.id,
                    "onCallDutyPolicyEscalationRuleId": rule.id,
                    "onCallDutyPolicySchedule": {
                        "_id": schedule_id,
                        "name": schedule.map(|schedule| &schedule.name),
                    },
                    "onCallDutyPolicy": policy_obj,
                    "onCallDutyPolicyEscalationRule": rule_obj,
                }));
            } else {
                by_user.push(json!({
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
    }

    let mut on_duty_policies: Vec<Value> = Vec::new();
    for (pol_idx, pol) in policies.iter().enumerate() {
        if let Some(matched_rule_ids) = matched_by_policy.remove(&pol_idx) {
            on_duty_policies.push(json!({
                "projectId": project_id,
                "policyId": pol.id,
                "policyName": pol.name,
                "escalationRuleIds": matched_rule_ids,
            }));
        }
    }

    let mut expires_at = now + Duration::seconds(ON_DUTY_CACHE_TTL_SECS);
    for ov in &overrides {
        for edge in [ov.starts_at, ov.ends_at] {
            if edge > now && edge < expires_at {
                expires_at = edge;
            }
        }
    }

    let entry = CachedProjectOnDuty {
        cached_at: now,
        expires_at,
        generation,
        store_epoch,
        by_user,
        by_team,
        by_schedule,
        policies: on_duty_policies,
    };

    let mut guard = state.on_duty_cache.write();
    if guard.len() > 4096 {
        guard.retain(|_, cached| now >= cached.cached_at && now < cached.expires_at);
    }
    guard.insert(cache_key, entry.clone());
    Ok(entry)
}

/// The escalation rules the signed-in caller is currently on duty for (`OnCallDutyPolicyAPI.ts`),
/// answering `escalationRulesByUser`, `escalationRulesByTeam`, and `escalationRulesBySchedule`
/// (with nested `onCallDutyPolicy`, `onCallDutyPolicyEscalationRule`, `team`, and
/// `onCallDutyPolicySchedule` objects) alongside compat `onCallDutyPolicies` and `evaluatedAt`.
///
/// A page decides it: whoever a level would page now is on duty for it, and nobody a user override
/// covers or skips. The next person in a rotation is not, though a level pages them.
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
        let mut projects = get_openable_project_ids(&props);
        if projects.is_empty() && (props.is_root || props.is_master_admin) {
            projects = state
                .oncall_store
                .list_user_projects_with_on_call_policies(&uid)
                .await?
                .iter()
                .map(|project| project.to_lowercase())
                .collect();
            projects.sort();
            projects.dedup();
        }
        (projects, uid)
    } else {
        let (project_id, uid) = assert_authenticated_project_member(&props)?;
        state
            .assert_product_enabled(Some(&project_id), "OnCall")
            .await?;
        (vec![project_id], uid)
    };

    let now = state.clock.now();
    let mut escalation_rules_by_user: Vec<Value> = Vec::new();
    let mut escalation_rules_by_team: Vec<Value> = Vec::new();
    let mut escalation_rules_by_schedule: Vec<Value> = Vec::new();
    let mut on_duty: Vec<Value> = Vec::new();

    for project_id in &project_ids {
        let cached = project_on_duty_for_user(&state, project_id, &user_id, now).await?;
        escalation_rules_by_user.extend(cached.by_user);
        escalation_rules_by_team.extend(cached.by_team);
        escalation_rules_by_schedule.extend(cached.by_schedule);
        on_duty.extend(cached.policies);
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
// 4. OnCallDutyPolicyUserOverrideAPI (`add-access`, `end-now`)
// ============================================================================

/// Maximum on-call policies, and on-call schedules, that
/// `POST /on-call-duty-policy-user-override/add-access` accepts
/// (`USER_OVERRIDE_ADD_ACCESS_MAX_IDS`).
pub(super) const USER_OVERRIDE_ADD_ACCESS_MAX_IDS: usize = 100;

/// The ids that `asked`, what a caller sent, lists under `key`, each once in lower case, as
/// `UserOverrideAddAccessUtil.parseRequest` reads them; no list asks about none. `kind` is what a
/// refusal calls them.
fn ids_asked_about(
    asked: &Map<String, Value>,
    key: &str,
    kind: (&str, &str),
) -> Result<Vec<String>, DomainError> {
    let (one, several) = kind;
    let Some(sent) = asked.get(key).filter(|sent| !sent.is_null()) else {
        return Ok(Vec::new());
    };
    let not_a_list = || DomainError::BadData(format!("{key} must be a list of {one} IDs."));
    let mut ids: Vec<String> = Vec::new();
    for item in sent.as_array().ok_or_else(not_a_list)? {
        let id = item.as_str().map(str::trim).filter(|id| is_uuid_text(id));
        let id = id.ok_or_else(not_a_list)?.to_lowercase();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    if ids.len() > USER_OVERRIDE_ADD_ACCESS_MAX_IDS {
        return Err(DomainError::BadData(format!(
            "Ask about at most {USER_OVERRIDE_ADD_ACCESS_MAX_IDS} {several} at a time."
        )));
    }
    Ok(ids)
}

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

/// `POST /on-call-duty-policy-user-override/add-access`: answers `{ global, onCallDutyPolicyIds,
/// onCallDutyPolicyScheduleIds }`, of the policies and the schedules asked about those the caller
/// may add an override on (`UserOverrideAddAccessUtil`, `#14416`), plus compat `{ canAddForSelf,
/// canAddForOthers, userId }`.
pub(super) async fn override_add_access(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let project_id = assert_authenticated_project_principal(&props)?;

    let asked = match body {
        Some(Json(Value::Object(asked))) => asked,
        _ => Map::new(),
    };
    let policies = ("on-call policy", "on-call policies");
    let schedules = ("on-call schedule", "on-call schedules");
    let asked_policies = ids_asked_about(&asked, "onCallDutyPolicyIds", policies)?;
    let asked_schedules = ids_asked_about(&asked, "onCallDutyPolicyScheduleIds", schedules)?;

    if let Some(service) = state.record_service() {
        let access =
            user_overrides::add_access(&service, &asked_policies, &asked_schedules, &props).await?;
        return Ok(json_no_cache(&json!({
            "global": access.global,
            "onCallDutyPolicyIds": access.policy_ids,
            "onCallDutyPolicyScheduleIds": access.schedule_ids,
        })));
    }

    let can_add_for_others = holds_any_permission(&props, &project_id, OVERRIDE_WRITE_PERMS);
    let global = holds_global_permission(&props, &project_id, OVERRIDE_WRITE_PERMS);

    let mut allowed_policy_ids: Vec<String> = Vec::new();
    let mut allowed_schedule_ids: Vec<String> = Vec::new();
    if can_add_for_others && !(asked_policies.is_empty() && asked_schedules.is_empty()) {
        let caller_teams = caller_team_ids_for_schedule(&state, &props, &project_id).await;
        // On a policy or a schedule that `owner_teams` own.
        let may_add_on = |owner_teams: &[String]| {
            let owns = owner_teams
                .iter()
                .any(|team| caller_teams.contains(&team.to_lowercase()));
            global
                || props
                    .user_tenant_access_permission
                    .iter()
                    .find(|(tenant, _)| tenant.eq_ignore_ascii_case(&project_id))
                    .is_some_and(|(_, tenant)| {
                        !tenant.is_sso_sign_in_awaited
                            && tenant.permissions.iter().any(|row| {
                                !row.is_block_permission
                                    && OVERRIDE_WRITE_PERMS.contains(&row.permission.as_str())
                                    && (row.scope != Some(PermissionScope::Owned) || owns)
                            })
                    })
        };
        if !asked_policies.is_empty() {
            let known = state.oncall_store.list_policies(&project_id).await?;
            allowed_policy_ids.extend(asked_policies.into_iter().filter(|id| {
                known.iter().any(|policy| {
                    policy.id.eq_ignore_ascii_case(id) && may_add_on(&policy.owner_team_ids)
                })
            }));
        }
        if !asked_schedules.is_empty() {
            let known = state.oncall_store.list_schedules(&project_id).await?;
            allowed_schedule_ids.extend(asked_schedules.into_iter().filter(|id| {
                known.iter().any(|schedule| {
                    schedule.id.eq_ignore_ascii_case(id) && may_add_on(&schedule.owner_team_ids)
                })
            }));
        }
    }

    Ok(json_no_cache(&json!({
        "global": global,
        "onCallDutyPolicyIds": allowed_policy_ids,
        "onCallDutyPolicyScheduleIds": allowed_schedule_ids,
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
