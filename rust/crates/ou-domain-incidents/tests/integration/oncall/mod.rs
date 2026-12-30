//! The on-call escalation engine (`escalation.rs`) and the on-call HTTP routes
//! (`oncall_api.rs`), pinned record by record to what the Node services they port do.

mod keypad_links_and_timeline;
mod on_duty;
mod pass_on_and_escalation;
mod reads_keypad_and_links;
mod schedule_reach;
mod schedules_and_engine;
mod test_pages_and_permissions;
mod timeline_of_policies;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{DateTime, Duration, SecondsFormat, TimeZone, Utc};
use http_body_util::BodyExt;
use ou_base_api::{
    InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims,
    HEADER_MCP_DELEGATION, HEADER_PROJECT_ID,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    PermissionScope, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_incidents::call_keypad::{sign_keypad_token, CallKeypadPrompt};
use ou_domain_incidents::escalation::{
    EscalationEngine, ExecutionLogTimelineRecord, NotDeliveredLevel,
};
use ou_domain_incidents::escalation::{
    ExecutionLogRecord, OnCallDutyPolicyStatus, PassOnOutcome, PassOnOutcomeKind, PassOnRefusal,
    RunPlace, StartExecutionRequest, TriggeredRecordKind, UserNotificationExecutionStatus,
    UserOnCallLogRecord, UserOnCallLogTimelineRecord,
};
use ou_domain_incidents::page_links::{is_valid_page_link_token, sign_page_link_token};
use ou_domain_incidents::readiness::PersonReadiness;
use ou_domain_incidents::schedule_layers_save::unchanged_request;
use ou_domain_incidents::schedule_math::ScheduleLayersState;
use ou_domain_incidents::schedule_math::{
    DailyRestriction, HolidayDates, LayerConfig, RestrictionTimes, RestrictionType,
    RotationInterval, RotationUnit, ScheduleLayersSaveUtil, UserOverrideRecord, WallClockTime,
};
use ou_domain_incidents::state::{
    schedule_layers_state_of, EscalationRuleRecord, HolidayCalendarRead, HolidayCalendarRecord,
    InMemoryOnCallStore, IncidentRecord, IncidentsDomainState, IncidentsSharedParts, ManualClock,
    MonitorSummary, OnCallPolicyRecord, OnCallRuleKind, OnCallRuleRecord, OnCallScheduleRecord,
    OnCallStore, OnCallTimeLogRecord, ReadinessMethodRecord, RecordingNotificationDispatcher,
    StateDefinition, StateTimelineRecordKind, StoredScheduleLayer, StoredScheduleLayerUser,
    StoredUserOverride, TeamRecord, UserReadinessProfile, AUTHENTICATION_REQUIRED_MESSAGE,
    PAGE_NOT_WRITTEN_MESSAGE, READ_ONLY_CREDENTIAL_MESSAGE,
};
use ou_domain_incidents::state::{
    DomainClock, DomainError, FireDrillRecord, NotificationDispatcher, PagingLadderStep,
    ProjectRecord, UnconfiguredAiDraftProvider, UnconfiguredTranscriptProvider,
    UndeliveredNotificationDispatcher,
};
use ou_domain_incidents::testing::{open_incident, ProjectMembers};
use ou_notifications::provider_webhooks::{twilio_callbacks_counted, InMemoryTwilioAccounts};
use ou_notifications::twilio_requests::{
    expected_twilio_signature, TwilioCallbackChecks, TwilioSigner, TWILIO_SIGNATURE_HEADER,
};
use ou_workers::external_calendars::{CalendarReadError, CalendarReadFailure};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Answer = Result<(StatusCode, Value), Box<dyn std::error::Error>>;

const PROJ: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_PROJ: &str = "12121212-1212-4212-8212-121212121212";
/// ProjectOwner and ProjectAdmin.
const ADMIN: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
/// ProjectMember.
const MEMBER: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
/// ProjectMember.
const THIRD: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
/// Viewer: reads the project, edits nothing.
const VIEWER: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
/// A member of another project only.
const OUTSIDER: &str = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
/// A member who reads incidents and nothing of on-call.
const RESPONDER: &str = "f1f1f1f1-f1f1-4f1f-8f1f-f1f1f1f1f1f1";
/// A member who may edit on-call policies, and read nothing of on-call.
const EDITOR: &str = "f2f2f2f2-f2f2-4f2f-8f2f-f2f2f2f2f2f2";
/// OnCallAdmin.
const ONCALL_ADMIN: &str = "f3f3f3f3-f3f3-4f3f-8f3f-f3f3f3f3f3f3";
const API_KEY: &str = "fefefefe-fefe-4fef-8fef-fefefefefe01";
const READ_ONLY_API_KEY: &str = "fefefefe-fefe-4fef-8fef-fefefefefe02";
const READ_ONLY_MCP: &str = "read-only-mcp-delegation";

const POLICY: &str = "22222222-2222-4222-8222-222222222222";
const RULE_1: &str = "55555555-5555-4555-8555-555555555551";
const RULE_2: &str = "55555555-5555-4555-8555-555555555552";
const RULE_3: &str = "55555555-5555-4555-8555-555555555553";
const INCIDENT: &str = "99999999-9999-4999-8999-999999999991";
const SCHEDULE: &str = "33333333-3333-4333-8333-333333333333";
const LAYER: &str = "44444444-4444-4444-8444-444444444441";
const CALENDAR: &str = "77777777-7777-4777-8777-777777777771";
const FOREIGN_POLICY: &str = "22222222-2222-4222-8222-222222222299";
const MONITOR: &str = "88888888-8888-4888-8888-888888888881";
/// A failure of `MONITOR` a drill is asked for (`getOnCallFireDrillEventKey`).
const DRILL_KEY: &str = "c1c1c1c1-0000-4000-8000-000000000001:Incident::0";

/// The auth token of the project's Twilio config.
const TWILIO_TOKEN: &str = "twilio-auth-token-of-the-project";

/// The SID of the project's Twilio account, made at run time.
fn twilio_sid() -> String {
    concat!("AC", "0123456789abcdef", "0123456789abcdef").to_string()
}

/// TwiML that says `sentence`, in `voice` (its value and language) when one is given.
fn said(sentence: &str, voice: Option<(&str, &str)>) -> String {
    let attributes = voice.map_or(String::new(), |(value, language)| {
        format!(" voice=\"{value}\" language=\"{language}\"")
    });
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Response><Say{attributes}>{sentence}</Say></Response>"
    )
}

/// CommonAPI.assertAuthenticatedProjectMember's refusal, of a caller who is not a member
/// of the project and of a project API key alike: the routes it guards are a person's.
const NOT_AUTHORIZED: &str = "You are not authorized to access this project's data.";
const READ_ONLY: &str = READ_ONLY_CREDENTIAL_MESSAGE;

/// Who sends a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Who {
    Anonymous,
    Admin,
    Member,
    Third,
    Viewer,
    Outsider,
    Responder,
    Editor,
    OnCallAdmin,
    Key,
    ReadOnlyKey,
    /// ADMIN, through an MCP delegation that may not write.
    ReadOnlyAdmin,
}

struct World {
    app: axum::Router,
    auth: Arc<InMemoryAuthResolver>,
    state: Arc<IncidentsDomainState>,
    store: Arc<dyn OnCallStore>,
    people: ProjectMembers,
    dispatcher: Arc<RecordingNotificationDispatcher>,
    clock: Arc<ManualClock>,
    sessions: HashMap<Who, String>,
}

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
        .single()
        .unwrap_or_default()
}

fn iso_ms(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn access(permissions: &[&str]) -> UserTenantAccessPermission {
    UserTenantAccessPermission {
        permissions: permissions
            .iter()
            .map(|p| UserPermission::allow(*p))
            .collect(),
        is_sso_sign_in_awaited: false,
    }
}

async fn world() -> Result<World, Box<dyn std::error::Error>> {
    world_on("enc-secret").await
}

/// The world of a server whose `ENCRYPTION_SECRET` is `encryption_secret`.
async fn world_on(encryption_secret: &str) -> Result<World, Box<dyn std::error::Error>> {
    let auth = Arc::new(InMemoryAuthResolver::new("oncall-test-secret"));
    for project in [PROJ, OTHER_PROJ] {
        auth.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let roles: [(Who, &str, &str, &[&str]); 8] = [
        (Who::Admin, ADMIN, PROJ, &["ProjectOwner", "ProjectAdmin"]),
        (Who::Member, MEMBER, PROJ, &["ProjectMember"]),
        (Who::Third, THIRD, PROJ, &["ProjectMember"]),
        (Who::Viewer, VIEWER, PROJ, &["Viewer"]),
        (Who::Outsider, OUTSIDER, OTHER_PROJ, &["ProjectOwner"]),
        (Who::Responder, RESPONDER, PROJ, &["ReadProjectIncident"]),
        (Who::Editor, EDITOR, PROJ, &["EditProjectOnCallDutyPolicy"]),
        (Who::OnCallAdmin, ONCALL_ADMIN, PROJ, &["OnCallAdmin"]),
    ];
    let mut sessions = HashMap::new();
    for (who, user, project, permissions) in roles {
        auth.set_user_global_permissions(
            user,
            UserGlobalAccessPermission {
                project_ids: vec![project.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        auth.set_user_tenant_permissions(user, project, access(permissions), Vec::new());
        let jwt = auth.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: Some(format!("session-{user}")),
            is_master_admin: false,
            exp: None,
        })?;
        sessions.insert(who, jwt);
    }
    auth.add_project_api_key(
        Uuid::parse_str(API_KEY)?,
        PROJ,
        "key-1",
        "Key",
        access(&["ProjectOwner"]),
        false,
    );
    auth.add_project_api_key(
        Uuid::parse_str(READ_ONLY_API_KEY)?,
        PROJ,
        "key-2",
        "Read-only key",
        access(&["ProjectOwner"]),
        true,
    );
    auth.set_mcp_oauth_enabled(true);
    auth.add_mcp_token(
        READ_ONLY_MCP,
        McpDelegationClaims {
            grant_id: "grant-1".to_string(),
            client_id: "client-1".to_string(),
            client_name: "Client".to_string(),
            user_id: ADMIN.to_string(),
            project_id: PROJ.to_string(),
            can_write: false,
        },
    );
    let auth_dyn = Arc::clone(&auth) as Arc<dyn ou_base_api::AuthResolver>;
    let (state, incidents, store, dispatcher, _transcripts, clock, people) =
        ou_domain_incidents::testing::bundle(auth_dyn, encryption_secret);
    for (project, name) in [(PROJ, "Acme"), (OTHER_PROJ, "Other")] {
        incidents
            .upsert_project(ProjectRecord::new(project, name))
            .await?;
    }
    for (_, user, project, _) in roles {
        people.add(project, user).await?;
    }
    clock.set(t0());
    open_incident(
        incidents.as_ref(),
        (PROJ, INCIDENT),
        "Checkout is down",
        t0(),
    )
    .await?;
    let app = ou_domain_incidents::build_router(Arc::clone(&state));
    Ok(World {
        app,
        auth,
        state,
        store,
        people,
        dispatcher,
        clock,
        sessions,
    })
}

/// The world of a server that cannot page anybody yet (#14048 brings the pager), nor ask
/// an LLM or a meeting provider: the stand-ins a production server runs until they come.
async fn world_that_cannot_page() -> Result<World, Box<dyn std::error::Error>> {
    let mut w = world().await?;
    let state = IncidentsDomainState::new(
        Arc::clone(&w.state.auth_resolver),
        Arc::clone(&w.state.incidents_store),
        Arc::clone(&w.store),
        Arc::new(UnconfiguredAiDraftProvider),
        Arc::new(UnconfiguredTranscriptProvider),
        Arc::new(UndeliveredNotificationDispatcher),
        "enc-secret",
        w.clock.clone(),
        IncidentsSharedParts::in_process(),
    );
    w.app = ou_domain_incidents::build_router(Arc::clone(&state));
    w.state = state;
    Ok(w)
}

impl World {
    async fn send(&self, method: Method, uri: &str, who: Who, body: Option<Value>) -> Answer {
        let mut builder = Request::builder().method(method).uri(uri);
        match who {
            Who::Anonymous => {}
            Who::Key => {
                builder = builder
                    .header("apikey", API_KEY)
                    .header(HEADER_PROJECT_ID, PROJ)
            }
            Who::ReadOnlyKey => {
                builder = builder
                    .header("apikey", READ_ONLY_API_KEY)
                    .header(HEADER_PROJECT_ID, PROJ)
            }
            Who::ReadOnlyAdmin => builder = builder.header(HEADER_MCP_DELEGATION, READ_ONLY_MCP),
            person => {
                let jwt = self.sessions.get(&person).ok_or("no session")?;
                builder = builder
                    .header("authorization", format!("Bearer {jwt}"))
                    .header(HEADER_PROJECT_ID, PROJ);
            }
        }
        let request = match body {
            Some(json_body) => builder
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&json_body)?))?,
            None => builder.body(Body::empty())?,
        };
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        Ok((status, value))
    }

    async fn get(&self, uri: &str, who: Who) -> Answer {
        self.send(Method::GET, uri, who, None).await
    }

    async fn get_with_headers(&self, uri: &str, headers: &[(&str, &str)]) -> Answer {
        let mut builder = Request::builder().method(Method::GET).uri(uri);
        for &(name, value) in headers {
            builder = builder.header(name, value);
        }
        let request = builder.body(Body::empty())?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        Ok((status, value))
    }

    /// Posts `body`. A test page that does not say what it stands in for is one of an incident,
    /// of the project's severity.
    async fn post(&self, uri: &str, who: Who, mut body: Value) -> Answer {
        let route = uri.strip_prefix("/on-call-test-page/");
        if matches!(route, Some("preview" | "page-person" | "page-policy"))
            && body.get("severityId").is_none()
        {
            let store = &self.state.incidents_store;
            let (severities, _) = store.list_project_severities(PROJ).await?;
            body["recordKind"] = json!("Incident");
            body["severityId"] = json!(severities.first().map(|(id, _)| id));
        }
        self.send(Method::POST, uri, who, Some(body)).await
    }

    /// Posts `body` as a form, as a page's button and Twilio post.
    async fn post_form(&self, uri: &str, body: String) -> Answer {
        let request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let value = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        Ok((status, value))
    }

    /// The token the links in a notification's messages carry, signed with the server's key
    /// at the world's time.
    fn page_token(&self, notification_id: &str) -> Result<String, Box<dyn std::error::Error>> {
        let key = self.state.token_signing_key().ok_or("no signing key")?;
        Ok(sign_page_link_token(key, notification_id, self.clock.now()).ok_or("not signed")?)
    }

    async fn policy(&self, repeat_times: u32) -> TestResult {
        self.store
            .upsert_policy(OnCallPolicyRecord {
                id: POLICY.to_string(),
                project_id: PROJ.to_string(),
                name: "Primary".to_string(),
                repeat_policy_if_no_one_acknowledges: repeat_times > 0,
                repeat_policy_if_no_one_acknowledges_no_of_times: repeat_times,
                owner_team_ids: Vec::new(),
            })
            .await?;
        Ok(())
    }

    /// A policy of another project.
    async fn foreign_policy(&self) -> TestResult {
        self.store
            .upsert_policy(OnCallPolicyRecord {
                id: FOREIGN_POLICY.to_string(),
                project_id: OTHER_PROJ.to_string(),
                name: "Theirs".to_string(),
                repeat_policy_if_no_one_acknowledges: false,
                repeat_policy_if_no_one_acknowledges_no_of_times: 0,
                owner_team_ids: Vec::new(),
            })
            .await?;
        Ok(())
    }

    /// A schedule of one layer whose people take a day each, from 2026-06-01 00:00 UTC.
    async fn schedule(
        &self,
        users: &[&str],
    ) -> Result<OnCallScheduleRecord, Box<dyn std::error::Error>> {
        let start = t0() - Duration::hours(10);
        let schedule = OnCallScheduleRecord {
            id: SCHEDULE.to_string(),
            project_id: PROJ.to_string(),
            name: "Primary".to_string(),
            timezone: Some("UTC".to_string()),
            layers: vec![StoredScheduleLayer {
                id: LAYER.to_string(),
                name: "Layer".to_string(),
                order: 1,
                config: LayerConfig {
                    start_date_time_of_layer: start,
                    hand_off_time: start,
                    rotation: RotationInterval::new(RotationUnit::Day, 1),
                    restriction_times: RestrictionTimes::default(),
                    timezone: Some("UTC".to_string()),
                },
                layer_users: users
                    .iter()
                    .enumerate()
                    .map(|(i, user)| StoredScheduleLayerUser {
                        id: format!("44444444-4444-4444-8444-4444444444{:02}", i + 10),
                        user_id: user.to_string(),
                        order: i32::try_from(i).unwrap_or_default() + 1,
                    })
                    .collect(),
                holiday_calendar_id: None,
            }],
            owner_team_ids: Vec::new(),
            covers_only_active_hours: false,
            roster_off_hours_until: None,
            ..OnCallScheduleRecord::default()
        };
        self.store.upsert_schedule(schedule.clone()).await?;
        Ok(schedule)
    }

    /// A person's readiness: one verified push device.
    async fn readiness(&self, user_id: &str) -> TestResult {
        self.store
            .upsert_user_readiness(UserReadinessProfile {
                user_id: user_id.to_string(),
                project_id: PROJ.to_string(),
                user_name: format!("Person {user_id}"),
                user_email: format!("{user_id}@example.com"),
                user_profile_picture_id: None,
                timezone: Some("UTC".to_string()),
                methods: vec![ReadinessMethodRecord {
                    method_id: user_id.to_string(),
                    method_type: "Push".to_string(),
                    masked_identifier: "Phone ••••".to_string(),
                    is_verified: true,
                    is_added_by_admin: false,
                    is_usable_unverified: false,
                    is_undelivered: false,
                }],
                coverage: Vec::new(),
                team_ids: Vec::new(),
                last_setup_reminder_sent_at: None,
            })
            .await?;
        Ok(())
    }

    /// A person with a method, and a rule of theirs for each kind of page and each severity.
    async fn ready(&self, user_id: &str) -> TestResult {
        self.readiness(user_id).await?;
        let mut profile = self
            .store
            .get_user_readiness(PROJ, user_id)
            .await?
            .ok_or("the person's readiness")?;
        for page in &mut profile.coverage {
            page.has_rule = true;
        }
        self.store.upsert_user_readiness(profile).await?;
        Ok(())
    }

    /// A person whose one method was never verified: nothing can page them.
    async fn unreachable(&self, user_id: &str) -> TestResult {
        self.readiness(user_id).await?;
        let mut profile = self
            .store
            .get_user_readiness(PROJ, user_id)
            .await?
            .ok_or("the person's readiness")?;
        for method in &mut profile.methods {
            method.is_verified = false;
        }
        self.store.upsert_user_readiness(profile).await?;
        Ok(())
    }

    /// A holiday calendar read from `url`, never read yet.
    async fn calendar(&self, url: Option<&str>) -> TestResult {
        self.store
            .upsert_holiday_calendar(HolidayCalendarRecord {
                id: CALENDAR.to_string(),
                project_id: PROJ.to_string(),
                name: "Holidays".to_string(),
                calendar_url: url.map(str::to_string),
                calendar_host: url.map(|_| "calendar.example.com".to_string()),
                holidays: Vec::new(),
                last_read_at: None,
                last_read_attempt_at: None,
                last_read_error: None,
                last_read_http_status: None,
                next_read_at: None,
            })
            .await?;
        Ok(())
    }

    /// Seeds `MONITOR` with a criteria matching `DRILL_KEY` that pages `policies` (`#13876`).
    async fn drill_monitor(&self, policies: &[&str]) -> TestResult {
        const SEV: &str = "77777777-7777-4777-8777-777777777799";
        let policy_vals: Vec<Value> = policies
            .iter()
            .map(|p| json!({ "_type": "ObjectID", "value": p }))
            .collect();
        self.state
            .incidents_store
            .upsert_monitor(MonitorSummary {
                id: MONITOR.to_string(),
                project_id: PROJ.to_string(),
                name: "Checkout API".to_string(),
                monitor_type: "API".to_string(),
                status_page_ids: Vec::new(),
                on_call_policy_ids: policies.iter().map(|s| s.to_string()).collect(),
                default_severity_id: Some(SEV.to_string()),
                monitor_group_ids: Vec::new(),
                monitor_steps: Some(json!({
                    "_type": "MonitorSteps",
                    "value": {
                        "monitorStepsInstanceArray": [{
                            "_type": "MonitorStep",
                            "value": {
                                "id": "step-1",
                                "monitorCriteria": {
                                    "_type": "MonitorCriteria",
                                    "value": {
                                        "monitorCriteriaInstanceArray": [{
                                            "_type": "MonitorCriteriaInstance",
                                            "value": {
                                                "id": "c1c1c1c1-0000-4000-8000-000000000001",
                                                "name": "Offline",
                                                "filterCondition": "Any",
                                                "filters": [],
                                                "createIncidents": true,
                                                "incidents": [{
                                                    "id": "",
                                                    "title": "Checkout API is offline",
                                                    "incidentSeverityId": { "_type": "ObjectID", "value": SEV },
                                                    "onCallPolicyIds": policy_vals,
                                                }],
                                                "alerts": []
                                            }
                                        }]
                                    }
                                }
                            }
                        }]
                    }
                })),
            })
            .await?;
        Ok(())
    }

    async fn rule(&self, id: &str, order: i32, wait: i64, users: &[&str]) -> TestResult {
        self.store
            .upsert_escalation_rule(EscalationRuleRecord {
                id: id.to_string(),
                project_id: PROJ.to_string(),
                on_call_duty_policy_id: POLICY.to_string(),
                name: format!("Level {order}"),
                order,
                escalate_after_in_minutes: wait,
                user_ids: users.iter().map(|u| u.to_string()).collect(),
                team_ids: Vec::new(),
                schedule_ids: Vec::new(),
                next_in_rotation_schedule_ids: Vec::new(),
            })
            .await?;
        Ok(())
    }

    async fn start(
        &self,
        record_id: &str,
    ) -> Result<ExecutionLogRecord, Box<dyn std::error::Error>> {
        let (run, _) = self
            .state
            .escalation_engine
            .start_execution(StartExecutionRequest {
                project_id: PROJ.to_string(),
                on_call_duty_policy_id: POLICY.to_string(),
                record_kind: TriggeredRecordKind::Incident,
                record_id: record_id.to_string(),
                trigger_title: "Checkout is down".to_string(),
                is_test_page: false,
            })
            .await?;
        Ok(run)
    }

    async fn run(&self, id: &str) -> Result<ExecutionLogRecord, Box<dyn std::error::Error>> {
        Ok(self.store.get_execution_log(id).await?.ok_or("no run")?)
    }

    /// How many runs were started, in any project.
    async fn runs_started(&self) -> Result<i64, Box<dyn std::error::Error>> {
        Ok(match &self.people {
            ProjectMembers::Memory(store) => i64::try_from(store.runs().len())?,
            ProjectMembers::Postgres(pool) => {
                sqlx::query_scalar(r#"SELECT count(*) FROM "OnCallDutyPolicyExecutionLog""#)
                    .fetch_one(pool)
                    .await?
            }
        })
    }

    /// How many runs were started in `project`.
    async fn runs_started_in(&self, project: &str) -> Result<i64, Box<dyn std::error::Error>> {
        Ok(match &self.people {
            ProjectMembers::Memory(store) => {
                let runs = store.runs();
                let of_project = |run: &&ExecutionLogRecord| run.project_id == project;
                i64::try_from(runs.iter().filter(of_project).count())?
            }
            ProjectMembers::Postgres(pool) => {
                sqlx::query_scalar(
                    r#"SELECT count(*) FROM "OnCallDutyPolicyExecutionLog" WHERE "projectId"::text = $1"#,
                )
                .bind(project)
                .fetch_one(pool)
                .await?
            }
        })
    }

    /// The pages of a run, oldest first.
    async fn pages(
        &self,
        run_id: &str,
    ) -> Result<Vec<UserOnCallLogRecord>, Box<dyn std::error::Error>> {
        Ok(self.store.list_pages_of_run(run_id).await?)
    }

    /// The messages sent to a person in a run.
    async fn messages(
        &self,
        run_id: &str,
        user_id: &str,
    ) -> Result<Vec<UserOnCallLogTimelineRecord>, Box<dyn std::error::Error>> {
        Ok(self
            .store
            .list_notifications_of_run(run_id)
            .await?
            .into_iter()
            .filter(|m| m.user_id == user_id)
            .collect())
    }

    /// An override of MEMBER's, covered by THIRD on POLICY, from `starts_at` to `ends_at`.
    async fn override_of_member(
        &self,
        id: &str,
        starts_at: DateTime<Utc>,
        ends_at: DateTime<Utc>,
    ) -> TestResult {
        self.store
            .upsert_override(StoredUserOverride {
                id: id.to_string(),
                project_id: PROJ.to_string(),
                record: UserOverrideRecord {
                    override_user_id: MEMBER.to_string(),
                    route_alerts_to_user_id: Some(THIRD.to_string()),
                    on_call_duty_policy_id: Some(POLICY.to_string()),
                    on_call_duty_policy_schedule_id: None,
                    starts_at,
                    ends_at,
                    cover_is_no_member: false,
                },
            })
            .await?;
        Ok(())
    }

    /// Passes on `who`'s pages about INCIDENT.
    async fn pass_on(&self, who: Who, body: Value) -> Answer {
        self.post(
            &format!("/on-call-page/pass-on/incident/{INCIDENT}"),
            who,
            body,
        )
        .await
    }

    /// Gives the project a Twilio config, which signs the key presses of its calls.
    fn twilio(&self) {
        let accounts = Arc::new(InMemoryTwilioAccounts::new());
        accounts.add_project_account(
            PROJ,
            TwilioSigner {
                account_sid: twilio_sid(),
                auth_token: TWILIO_TOKEN.to_string(),
            },
        );
        let cache = self.state.cache_backend();
        if let (Some(cache), Some(atomic)) = (cache, self.state.atomic_cache_backend()) {
            let checks = TwilioCallbackChecks::new(accounts, cache, atomic);
            self.state.set_twilio_checks(Arc::new(checks));
        }
    }

    /// The keypad token of a call about notification `item`, as the call was placed: what
    /// 1, 2 and # answer, and what any other key does - with a prompt to ask again with when
    /// `prompt`, in `voice`.
    fn call_token(
        &self,
        item: &str,
        prompt: bool,
        voice: Option<&str>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let key = self.state.token_signing_key().ok_or("no signing key")?;
        let answers = json!({
            "1": { "sayMessage": "Thank you for acknowledging. Good bye." },
            "2": { "sayMessage": "Escalating." },
            "#": { "sayMessage": "Hash." },
            "default": { "sayMessage": "Invalid input. Good bye." },
        });
        let prompt = prompt.then(|| CallKeypadPrompt {
            say_message: "Press 1 to acknowledge, or 2 to escalate.".to_string(),
            no_input_message: "You did not press a key. Good bye.".to_string(),
            timeout_in_seconds: 7,
        });
        Ok(sign_keypad_token(
            key,
            Some(item),
            answers.as_object().ok_or("no answers")?,
            prompt.as_ref(),
            voice,
            self.clock.now(),
        )
        .ok_or("not signed")?)
    }

    /// Presses `digits` on the call about `item`, posted to its keypad address with `query`
    /// as Twilio posts it - signed with `auth_token` at the public URL it was given, or not
    /// signed - and answers the status, the content type and the body.
    async fn press(
        &self,
        item: &str,
        query: &str,
        digits: &[&str],
        auth_token: Option<&str>,
    ) -> Result<(StatusCode, String, String), Box<dyn std::error::Error>> {
        let uri = format!("/user-notification-log-timeline/call/gather-input/{item}?{query}");
        let mut params = vec![
            ("AccountSid".to_string(), twilio_sid()),
            ("CallSid".to_string(), "CA42".to_string()),
        ];
        params.extend(
            digits
                .iter()
                .map(|digit| ("Digits".to_string(), digit.to_string())),
        );
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(&params)
            .finish();
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(&uri)
            .header("host", "oneuptime.example.com")
            .header("x-forwarded-proto", "https")
            .header("content-type", "application/x-www-form-urlencoded");
        if let Some(auth_token) = auth_token {
            request = request.header(
                TWILIO_SIGNATURE_HEADER,
                expected_twilio_signature(
                    auth_token,
                    &format!("https://oneuptime.example.com{uri}"),
                    &params,
                ),
            );
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(body))?)
            .await?;
        let status = response.status();
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            content_type,
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    }

    /// Sends a test page to `user_id` as ADMIN, and answers its run and its one message.
    async fn test_page_to(
        &self,
        user_id: &str,
    ) -> Result<(String, String), Box<dyn std::error::Error>> {
        let (status, sent) = self
            .post(
                "/on-call-test-page/page-person",
                Who::Admin,
                json!({ "userId": user_id }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{sent}");
        let run = sent["executionLogId"].as_str().ok_or("no run")?.to_string();
        let message = sent["userOnCallLogTimelineId"]
            .as_str()
            .ok_or("no message")?
            .to_string();
        Ok((run, message))
    }
}

fn message_of(body: &Value) -> &str {
    body["message"].as_str().unwrap_or_default()
}

/// A save of `schedule`'s layers that changes nothing (`requestToJSON(getUnchangedRequest)`).
fn unchanged_layers(schedule: &OnCallScheduleRecord) -> Result<Value, serde_json::Error> {
    serde_json::to_value(unchanged_request(&schedule_layers_state_of(schedule)))
}

/// The statuses of a run's timeline lines about `user_id`, in order.
async fn line_statuses(
    w: &World,
    run_id: &str,
    user_id: &str,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    Ok(w.store
        .list_execution_log_timelines(run_id)
        .await?
        .into_iter()
        .filter(|line| line.alerted_user_id.as_deref() == Some(user_id))
        .map(|line| line.status)
        .collect())
}

/// The run's lines for `user`, each with what it says.
async fn lines_of(
    w: &World,
    run_id: &str,
    user_id: &str,
) -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
    Ok(w.store
        .list_execution_log_timelines(run_id)
        .await?
        .into_iter()
        .filter(|line| line.alerted_user_id.as_deref() == Some(user_id))
        .map(|line| (line.status, line.status_message))
        .collect())
}

/// The level that `run` is on, none of whose pages was delivered.
fn undelivered(run: &ExecutionLogRecord) -> NotDeliveredLevel {
    NotDeliveredLevel {
        place: run.place(),
        is_escalated: false,
    }
}

/// A level of POLICY paging through schedules, teams and next-in-rotation schedules.
async fn level_of(
    w: &World,
    id: &str,
    order: i32,
    users: &[&str],
    team_ids: &[&str],
    schedule_ids: &[&str],
    next_in_rotation_schedule_ids: &[&str],
) -> TestResult {
    let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
    w.store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: id.to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: POLICY.to_string(),
            name: format!("Level {order}"),
            order,
            escalate_after_in_minutes: 10,
            user_ids: ids(users),
            team_ids: ids(team_ids),
            schedule_ids: ids(schedule_ids),
            next_in_rotation_schedule_ids: ids(next_in_rotation_schedule_ids),
        })
        .await?;
    Ok(())
}

const TEAM: &str = "66666666-6666-4666-8666-666666666661";
const MISSING: &str = "00000000-0000-4000-8000-000000000000";

/// The first notification of `user` in `run`.
async fn first_message(
    w: &World,
    run: &str,
    user: &str,
) -> Result<UserOnCallLogTimelineRecord, Box<dyn std::error::Error>> {
    Ok(w.messages(run, user)
        .await?
        .into_iter()
        .next()
        .ok_or("no message")?)
}

/// What the call says to a key, posted with `query` and signed by the project's account.
async fn call_says(
    w: &World,
    item: &str,
    query: &str,
    digits: &[&str],
) -> Result<String, Box<dyn std::error::Error>> {
    let (status, content_type, body) = w.press(item, query, digits, Some(TWILIO_TOKEN)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(content_type, "text/xml");
    Ok(body)
}
