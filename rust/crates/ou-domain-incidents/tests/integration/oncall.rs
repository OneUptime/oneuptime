//! The on-call escalation engine (`escalation.rs`) and the on-call HTTP routes
//! (`oncall_api.rs`), pinned record by record to what the Node services they port do.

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
    StartExecutionRequest, TriggeredRecordKind, UserNotificationExecutionStatus,
    UserOnCallLogRecord, UserOnCallLogTimelineRecord,
};
use ou_domain_incidents::page_links::{is_valid_page_link_token, sign_page_link_token};
use ou_domain_incidents::schedule_layers_save::unchanged_request;
use ou_domain_incidents::schedule_math::ScheduleLayersState;
use ou_domain_incidents::schedule_math::{
    DailyRestriction, HolidayDates, LayerConfig, RestrictionTimes, RestrictionType,
    RotationInterval, RotationUnit, ScheduleLayersSaveUtil, UserOverrideRecord, WallClockTime,
};
use ou_domain_incidents::state::{
    schedule_layers_state_of, EscalationRuleRecord, HolidayCalendarRecord, InMemoryOnCallStore,
    IncidentRecord, IncidentsDomainState, IncidentsSharedParts, ManualClock, MonitorSummary,
    OnCallPolicyRecord, OnCallRuleKind, OnCallRuleRecord, OnCallRuleWhenToPage,
    OnCallScheduleRecord, OnCallStore, OnCallTimeLogRecord, ReadinessMethodRecord,
    RecordingNotificationDispatcher, StateDefinition, StateTimelineRecordKind, StoredScheduleLayer,
    StoredScheduleLayerUser, StoredUserOverride, TeamRecord, UserReadinessProfile,
    AUTHENTICATION_REQUIRED_MESSAGE, PAGE_NOT_WRITTEN_MESSAGE, READ_ONLY_CREDENTIAL_MESSAGE,
};
use ou_domain_incidents::state::{
    DomainClock, DomainError, FireDrillRecord, NotificationDispatcher, PagingLadderStep,
    ProjectRecord, UnconfiguredAiDraftProvider, UnconfiguredTranscriptProvider,
    UndeliveredNotificationDispatcher,
};
use ou_domain_incidents::testing::ProjectMembers;
use ou_domain_incidents::twilio::{
    expected_twilio_signature, InMemoryTwilioAccounts, TwilioAccount, TwilioCallbackKey,
    KEYPAD_CALLBACK, TWILIO_SIGNATURE_HEADER,
};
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

    async fn post(&self, uri: &str, who: Who, body: Value) -> Answer {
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

    /// The pages of a run, oldest first.
    async fn pages(
        &self,
        run_id: &str,
    ) -> Result<Vec<UserOnCallLogRecord>, Box<dyn std::error::Error>> {
        Ok(self
            .store
            .list_user_on_call_logs(PROJ)
            .await?
            .into_iter()
            .filter(|page| page.execution_log_id == run_id)
            .collect())
    }

    /// The messages sent to a person in a run.
    async fn messages(
        &self,
        run_id: &str,
        user_id: &str,
    ) -> Result<Vec<UserOnCallLogTimelineRecord>, Box<dyn std::error::Error>> {
        Ok(self
            .store
            .list_user_on_call_log_timelines(PROJ)
            .await?
            .into_iter()
            .filter(|m| m.execution_log_id == run_id && m.user_id == user_id)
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
                    starts_at,
                    ends_at,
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
            TwilioAccount {
                account_sid: twilio_sid(),
                auth_token: TWILIO_TOKEN.to_string(),
            },
        );
        self.state.set_twilio_accounts(accounts);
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

// ============================================================================
// Test pages answered from the On-Call app (OnCallTestPageAPI.ts)
// ============================================================================

const TEST_PAGE_MESSAGE_NOT_FOUND: &str = "This test page was not found. It may have been sent to you in another project, or to somebody else.";

async fn a_test_page_is_acknowledged_only_by_its_own_person_signed_in() -> TestResult {
    let w = world().await?;
    let (run, message) = w.test_page_to(MEMBER).await?;
    let uri = format!("/on-call-test-page/acknowledge/{message}");

    // Nobody signed in: answered 401, as an expired session is.
    let (status, body) = w.post(&uri, Who::Anonymous, json!({})).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    // Somebody else's message, even an admin's: as if there were none.
    let (status, body) = w.post(&uri, Who::Admin, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), TEST_PAGE_MESSAGE_NOT_FOUND);
    let (status, body) = w.post(&uri, Who::Key, json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    // A credential that may not write acknowledges nothing, before anything is read.
    let (status, body) = w.post(&uri, Who::ReadOnlyAdmin, json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), READ_ONLY);
    assert_eq!(w.run(&run).await?.status, OnCallDutyPolicyStatus::Executing);
    assert!(w.run(&run).await?.acknowledged_at.is_none());

    // Whether it is acknowledged is the person's own to ask, as a signed-in member.
    let (status, body) = w.get(&uri, Who::Member).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "isAcknowledged": false }));
    let (status, body) = w.get(&uri, Who::Admin).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), TEST_PAGE_MESSAGE_NOT_FOUND);
    let (status, _) = w.get(&uri, Who::Anonymous).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The person's own message: acknowledged, then acknowledged already.
    let (status, body) = w.post(&uri, Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "answer": "Acknowledged" }));
    let acknowledged = w.run(&run).await?;
    assert_eq!(
        acknowledged.status,
        OnCallDutyPolicyStatus::ExecutionCompleted
    );
    assert_eq!(
        acknowledged.acknowledged_by_user_id.as_deref(),
        Some(MEMBER)
    );
    let (status, body) = w.post(&uri, Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "answer": "AlreadyAcknowledged" }));
    let (status, body) = w.get(&uri, Who::Member).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "isAcknowledged": true }));
    Ok(())
}

async fn a_test_page_is_written_before_it_is_sent_and_says_whom_it_reached() -> TestResult {
    let w = world().await?;
    let (status, sent) = w
        .post(
            "/on-call-test-page/page-person",
            Who::Admin,
            json!({ "userId": MEMBER }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert_eq!(sent["pagedCount"], 1);
    let run_id = sent["executionLogId"].as_str().ok_or("no run")?;
    // Node's rows (startTestPage, startUserNotificationRuleExecution): the run pages the
    // person; their line and their page are written before the page goes out, and the
    // dispatcher's notification on the page is what the answer names.
    let run = w.run(run_id).await?;
    assert_eq!(run.status, OnCallDutyPolicyStatus::Executing);
    assert_eq!(
        run.status_message,
        "Test page sent to 1 person. Waiting for them to acknowledge it."
    );
    assert_eq!(run.user_notification_event_count, 1);
    assert_eq!(
        lines_of(&w, run_id, MEMBER).await?,
        [("Notification Sent".to_string(), "Alert Sent".to_string())]
    );
    let pages = w.pages(run_id).await?;
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].status, UserNotificationExecutionStatus::Scheduled);
    let message = first_message(&w, run_id, MEMBER).await?;
    assert_eq!(message.user_on_call_log_id, pages[0].id);
    assert_eq!(sent["userOnCallLogTimelineId"], json!(message.id));

    // A page that could not go out: the person's page and line are errors, and the run
    // reached nobody, saying so in Node's words.
    w.dispatcher.set_user_undeliverable(THIRD, true);
    let (status, sent) = w
        .post(
            "/on-call-test-page/page-person",
            Who::Admin,
            json!({ "userId": THIRD }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert_eq!(sent["pagedCount"], 0);
    let run_id = sent["executionLogId"].as_str().ok_or("no run")?;
    let run = w.run(run_id).await?;
    assert_eq!(
        serde_json::to_value(run.status)?,
        "Execution Completed - No One Notified"
    );
    assert_eq!(
        run.status_message,
        "Test page reached nobody. Each person's line says why."
    );
    assert_eq!(run.user_notification_event_count, 0);
    assert_eq!(
        lines_of(&w, run_id, THIRD).await?,
        [(
            "Error".to_string(),
            "The page to this person could not go out.".to_string()
        )]
    );
    assert_eq!(
        w.pages(run_id).await?[0].status,
        UserNotificationExecutionStatus::Error
    );
    Ok(())
}

async fn a_test_page_result_is_read_only_of_a_test_page_by_who_may_read_it() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;

    // A real page is no test page, whoever asks.
    let real = w.start(INCIDENT).await?;
    let (status, body) = w
        .get(
            &format!("/on-call-test-page/result/{}", real.id),
            Who::Admin,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "Test page not found.");
    let (status, body) = w
        .get(
            &format!("/on-call-test-page/result/{}", Uuid::new_v4()),
            Who::Admin,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "Test page not found.");
    let (status, body) = w
        .get("/on-call-test-page/result/not-an-id", Who::Admin)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "executionLogId is required.");

    // A test page to the responder: read by them (it paged them), by who may read the
    // project's execution logs, and by nobody else.
    let (run, _) = w.test_page_to(RESPONDER).await?;
    let uri = format!("/on-call-test-page/result/{run}");
    for who in [Who::Responder, Who::Admin, Who::Viewer, Who::Member] {
        let (status, body) = w.get(&uri, who).await?;
        assert_eq!(status, StatusCode::OK, "{who:?}: {body}");
        assert_eq!(body["executionLog"]["id"], run.as_str());
        assert_eq!(body["executionLog"]["startedByUserId"], ADMIN);
    }
    let (status, body) = w.get(&uri, Who::Editor).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    // A project API key sends no test page, and reads none: the route is a person's.
    let (status, body) = w.get(&uri, Who::Key).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    let (status, _) = w.get(&uri, Who::Outsider).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Who sent a test of a policy reads its result, though it paged somebody else.
    let (status, sent) = w
        .post(
            "/on-call-test-page/page-policy",
            Who::Admin,
            json!({ "onCallDutyPolicyId": POLICY }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let policy_test = sent["executionLogId"].as_str().ok_or("no run")?.to_string();
    assert_eq!(
        w.run(&policy_test).await?.started_by_user_id.as_deref(),
        Some(ADMIN)
    );
    let (status, body) = w
        .get(
            &format!("/on-call-test-page/result/{policy_test}"),
            Who::Admin,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

// ============================================================================
// Credentials that may not write (DatabaseCommonInteractionPropsUtil.assertCredentialCanWrite)
// ============================================================================

async fn a_read_only_credential_sends_no_test_page_and_saves_no_ladder() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let ladder =
        json!({ "steps": [{ "startAfterMinutes": 0, "methodType": "SMS", "methodId": null }] });
    let writes: [(&str, Value); 7] = [
        ("/on-call-test-page/preview", json!({ "userId": MEMBER })),
        ("/on-call-test-page/page-person", json!({ "userId": ADMIN })),
        (
            "/on-call-test-page/page-policy",
            json!({ "onCallDutyPolicyId": POLICY }),
        ),
        (
            "/on-call-test-page/fire-drill/preview",
            json!({ "monitorId": INCIDENT, "onCallDutyPolicyIds": [POLICY] }),
        ),
        (
            "/on-call-test-page/fire-drill/start",
            json!({ "monitorId": INCIDENT, "onCallDutyPolicyIds": [POLICY] }),
        ),
        (
            "/paging-ladder/apply-default",
            json!({ "userIds": [MEMBER] }),
        ),
        ("/paging-ladder/apply", ladder.clone()),
    ];
    for (uri, body) in writes {
        let (status, answer) = w.post(uri, Who::ReadOnlyAdmin, body).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}: {answer}");
        assert_eq!(message_of(&answer), READ_ONLY, "{uri}");
    }
    assert!(w.store.list_execution_logs(PROJ).await?.is_empty());
    assert!(w.dispatcher.sent().is_empty());
    assert!(w
        .store
        .get_user_paging_ladder(PROJ, ADMIN)
        .await?
        .is_empty());

    // A ladder is somebody's: a project API key saves none, and a non-member none either.
    for who in [Who::Key, Who::ReadOnlyKey] {
        let (status, answer) = w.post("/paging-ladder/apply", who, ladder.clone()).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(message_of(&answer), NOT_AUTHORIZED);
    }
    let (status, answer) = w
        .post("/paging-ladder/apply", Who::Outsider, ladder.clone())
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&answer), NOT_AUTHORIZED);
    Ok(())
}

// ============================================================================
// Permissions, as Node names them (Types/Permission.ts and each model's lists)
// ============================================================================

const TEST_POLICY_NOT_ALLOWED: &str =
    "You can test an on-call policy you can edit. Ask a Project Admin, or an owner of the policy.";
const FIRE_DRILL_NOT_ALLOWED: &str = "A fire drill tests every on-call policy this failure pages, so it needs you to be able to test each of them: that is, to edit them. Ask a Project Admin, or the policies' owners.";
const HOLIDAY_CALENDAR_NOT_FOUND: &str =
    "Holiday calendar not found, or you do not have access to it.";

async fn time_logs_and_schedule_layers_ask_their_tables_permissions() -> TestResult {
    let w = world().await?;
    let range = json!({ "startsAt": t0() - Duration::days(1), "endsAt": t0() });
    // A Viewer reads the project's time logs; a member who reads only incidents does not.
    let (status, body) = w
        .post(
            "/on-call-duty-policy-time-log/minutes-by-user",
            Who::Viewer,
            range.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = w
        .post(
            "/on-call-duty-policy-time-log/minutes-by-user",
            Who::Responder,
            range,
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        message_of(&body),
        "You do not have permission to read this project's on-call time logs."
    );

    // A project member changes the turn order of a schedule's layer; who may only edit
    // policies may not even read the schedule.
    let schedule = w.schedule(&[ADMIN, MEMBER]).await?;
    let mut save = unchanged_layers(&schedule)?;
    if let Some(users) = save["layers"][0]["users"].as_array_mut() {
        users.reverse();
    }
    let uri = format!("/on-call-duty-policy-schedule/{SCHEDULE}/save-layers");
    let (status, body) = w.post(&uri, Who::Editor, save.clone()).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        message_of(&body),
        "You do not have permission to read on-call schedules. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, On-Call Admin, On-Call Member, On-Call Viewer, Read On-Call Schedule."
    );
    let (status, body) = w.post(&uri, Who::Member, save).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["movedLayerUsers"], 2);
    Ok(())
}

async fn acting_on_another_member_asks_who_may_send_them_a_setup_reminder() -> TestResult {
    let w = world().await?;
    w.readiness(THIRD).await?;

    // A setup reminder, a test page and its preview for somebody else: an on-call admin may,
    // a project member may not - told in the router's one sentence.
    let (status, body) = w
        .post(
            "/on-call-readiness/send-setup-reminder",
            Who::Member,
            json!({ "userId": THIRD }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    let (status, body) = w
        .post(
            "/on-call-test-page/page-person",
            Who::Member,
            json!({ "userId": THIRD }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    let (status, body) = w
        .post(
            "/on-call-test-page/preview",
            Who::Member,
            json!({ "userId": THIRD }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    assert!(w.dispatcher.sent().is_empty());

    let (status, body) = w
        .post(
            "/on-call-readiness/send-setup-reminder",
            Who::OnCallAdmin,
            json!({ "userId": THIRD }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = w
        .post(
            "/on-call-test-page/page-person",
            Who::OnCallAdmin,
            json!({ "userId": THIRD }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = w
        .post(
            "/on-call-test-page/preview",
            Who::OnCallAdmin,
            json!({ "userId": THIRD }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["userId"], THIRD);

    // Anyone tests themselves.
    let (status, body) = w
        .post(
            "/on-call-test-page/page-person",
            Who::Responder,
            json!({ "userId": RESPONDER }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

async fn a_policy_is_tested_by_who_may_edit_it_and_only_in_its_project() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[THIRD]).await?;
    w.foreign_policy().await?;
    w.drill_monitor(&[POLICY]).await?;

    // A Viewer may not edit the policy, so tests and previews none of it.
    let test = json!({ "onCallDutyPolicyId": POLICY });
    let (status, body) = w
        .post("/on-call-test-page/page-policy", Who::Viewer, test.clone())
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), TEST_POLICY_NOT_ALLOWED);
    let (status, body) = w
        .post("/on-call-test-page/preview", Who::Viewer, test.clone())
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), TEST_POLICY_NOT_ALLOWED);
    let drill = json!({ "monitorId": MONITOR, "eventKey": DRILL_KEY });
    let (status, body) = w
        .post(
            "/on-call-test-page/fire-drill/start",
            Who::Viewer,
            drill.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), FIRE_DRILL_NOT_ALLOWED);

    // Another project's policy is answered as one the caller may not reach, and nothing pages.
    let foreign = json!({ "onCallDutyPolicyId": FOREIGN_POLICY });
    let (status, body) = w
        .post(
            "/on-call-test-page/page-policy",
            Who::Admin,
            foreign.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    let (status, body) = w
        .post("/on-call-test-page/preview", Who::Admin, foreign)
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    // A monitor referencing a foreign policy cannot be drilled even by a Project Admin, and nothing pages.
    w.drill_monitor(&[POLICY, FOREIGN_POLICY]).await?;
    let (status, body) = w
        .post(
            "/on-call-test-page/fire-drill/start",
            Who::Admin,
            drill.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    assert!(w.store.list_execution_logs(PROJ).await?.is_empty());
    assert!(w.store.list_execution_logs(OTHER_PROJ).await?.is_empty());
    assert!(w.dispatcher.sent().is_empty());

    // A project member may edit policies, so tests one, and drills it once the monitor only references own-project policies.
    w.drill_monitor(&[POLICY]).await?;
    let (status, body) = w
        .post("/on-call-test-page/page-policy", Who::Member, test)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagedUserIds"], json!([THIRD]));
    let (status, body) = w
        .post("/on-call-test-page/fire-drill/start", Who::Member, drill)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["startedByUserId"], MEMBER);
    Ok(())
}

async fn a_ladder_and_a_holiday_calendar_ask_who_may_change_them() -> TestResult {
    let w = world().await?;
    for person in [THIRD, MEMBER] {
        w.people.add_methods(PROJ, person, &["SMS"]).await?;
    }
    let ladder = |user: &str| json!({ "userId": user, "steps": [{ "startAfterMinutes": 0, "methodType": "SMS", "methodId": null }] });
    let (status, body) = w
        .post("/paging-ladder/apply", Who::Member, ladder(THIRD))
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        message_of(&body),
        "You can change your own ladder. To change a member's, ask a Project Admin, or someone who may edit members' notification rules."
    );
    let (status, body) = w
        .post("/paging-ladder/apply", Who::Admin, ladder("somebody"))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        "The member to save a ladder for is not one OneUptime knows. Open their page under Users, then save again."
    );
    assert!(w
        .store
        .get_user_paging_ladder(PROJ, THIRD)
        .await?
        .is_empty());
    let (status, body) = w
        .post("/paging-ladder/apply", Who::Admin, ladder(THIRD))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(w.store.get_user_paging_ladder(PROJ, THIRD).await?.len(), 1);
    let (status, body) = w
        .post("/paging-ladder/apply", Who::Member, ladder(MEMBER))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    // A calendar the caller may not update is answered as missing; a member updates it.
    w.calendar(Some("https://calendar.example.com/holidays.ics"))
        .await?;
    let uri = format!("/holiday-calendar/{CALENDAR}/read-now");
    let (status, body) = w.post(&uri, Who::Viewer, json!({})).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message_of(&body), HOLIDAY_CALENDAR_NOT_FOUND);
    let (status, body) = w
        .post(
            "/holiday-calendar/not-an-id/read-now",
            Who::Member,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), HOLIDAY_CALENDAR_NOT_FOUND);
    let (status, body) = w.post(&uri, Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

// ============================================================================
// Wire values, in Node's words (UserNotificationExecutionStatus.ts,
// OnCalDutyExecutionLogTimelineStatus.ts)
// ============================================================================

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

async fn pages_and_lines_are_stored_in_nodes_words() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let first = w.start(INCIDENT).await?;
    // The run's line that pages MEMBER, then their page, as Node writes them before the page
    // goes out (startUserNotificationRuleExecution); the dispatcher, handed the page only
    // once it is written, wrote its notification on it.
    assert_eq!(
        lines_of(&w, &first.id, MEMBER).await?,
        [("Notification Sent".to_string(), "Alert Sent".to_string())]
    );
    let pages = w.pages(&first.id).await?;
    assert_eq!(pages.len(), 1);
    assert_eq!(serde_json::to_value(pages[0].status)?, "Scheduled");
    assert_eq!(pages[0].status_message.as_deref(), Some("Scheduled"));
    let message = first_message(&w, &first.id, MEMBER).await?;
    assert_eq!(message.user_on_call_log_id, pages[0].id);
    assert_eq!(message.status, "Sent");

    // A second run about the same incident finds MEMBER paged already: their page is merged
    // into the first, sends nothing, and its line names the policy paging them.
    let second = w.start(INCIDENT).await?;
    let merged = w.pages(&second.id).await?;
    assert_eq!(merged.len(), 1);
    assert_eq!(serde_json::to_value(merged[0].status)?, "Already Paged");
    assert_eq!(
        merged[0].merged_into_user_on_call_log_id.as_deref(),
        Some(pages[0].id.as_str())
    );
    assert_eq!(
        merged[0].status_message.as_deref(),
        Some("Already paged about this by Primary, so not paged again.")
    );
    assert_eq!(
        lines_of(&w, &second.id, MEMBER).await?,
        [(
            "Already Paged".to_string(),
            "Already paged about this by Primary, so not paged again.".to_string()
        )]
    );
    assert!(w.messages(&second.id, MEMBER).await?.is_empty());
    assert_eq!(w.dispatcher.sent().len(), 1);

    // MEMBER passes the first run on: their page says so, and THIRD is paged.
    w.state
        .escalation_engine
        .pass_on_execution(&first.id, MEMBER, None)
        .await?;
    let pages = w.pages(&first.id).await?;
    let member_page = pages
        .iter()
        .find(|p| p.user_id == MEMBER)
        .ok_or("no page")?;
    assert_eq!(serde_json::to_value(member_page.status)?, "Passed On");
    assert_eq!(
        member_page.status_message.as_deref(),
        Some("Escalated: could not take this page.")
    );
    assert_eq!(
        line_statuses(&w, &first.id, MEMBER).await?,
        ["Notification Sent", "Passed On"]
    );

    // THIRD acknowledges: their page is completed, with when it was acknowledged.
    w.state
        .escalation_engine
        .acknowledge_execution(&first.id, THIRD)
        .await?;
    let pages = w.pages(&first.id).await?;
    let third_page = pages.iter().find(|p| p.user_id == THIRD).ok_or("no page")?;
    let wire = serde_json::to_value(third_page)?;
    assert_eq!(wire["status"], "Completed");
    assert_eq!(wire["statusMessage"], "Completed");
    assert_eq!(wire["acknowledgedAt"], json!(t0()));
    assert_eq!(
        line_statuses(&w, &first.id, THIRD).await?,
        ["Notification Sent", "Successfully Acknowledged"]
    );

    // A page that cannot be delivered is an error, and its line says it did not go out.
    w.dispatcher.set_user_undeliverable(MEMBER, true);
    let third = w.start("99999999-9999-4999-8999-999999999992").await?;
    let pages = w.pages(&third.id).await?;
    let failed = pages
        .iter()
        .find(|p| p.user_id == MEMBER)
        .ok_or("no page")?;
    assert_eq!(serde_json::to_value(failed.status)?, "Error");
    assert_eq!(
        failed.status_message.as_deref(),
        Some("The page to this person on level 'Level 1' could not go out.")
    );
    assert_eq!(
        lines_of(&w, &third.id, MEMBER).await?,
        [(
            "Error".to_string(),
            "The page to this person on level 'Level 1' could not go out.".to_string()
        )]
    );
    Ok(())
}

async fn a_server_that_cannot_page_says_no_page_went_out() -> TestResult {
    let w = world_that_cannot_page().await?;
    // A test page is written, not sent; the run says it reached nobody, and no notification
    // is said to have gone out.
    let (status, sent) = w
        .post(
            "/on-call-test-page/page-person",
            Who::Admin,
            json!({ "userId": MEMBER }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert_eq!(sent["pagedCount"], 0);
    assert_eq!(sent["userOnCallLogTimelineId"], Value::Null);
    let run_id = sent["executionLogId"].as_str().ok_or("no run")?;
    let run = w.run(run_id).await?;
    assert_eq!(
        run.status,
        OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified
    );
    assert_eq!(
        run.status_message,
        "Test page reached nobody. Each person's line says why."
    );
    assert!(w.messages(run_id, MEMBER).await?.is_empty());
    assert_eq!(
        w.pages(run_id).await?[0].status,
        UserNotificationExecutionStatus::Error
    );

    // A policy's run: no level's page goes out, so each level reached nobody and the run
    // moves on at once, each page and its line an error.
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    for (user, level) in [(MEMBER, "Level 1"), (THIRD, "Level 2")] {
        assert_eq!(
            lines_of(&w, &run.id, user).await?,
            [(
                "Error".to_string(),
                format!("The page to this person on level '{level}' could not go out.")
            )]
        );
    }
    let pages = w.pages(&run.id).await?;
    assert_eq!(pages.len(), 2);
    assert!(pages
        .iter()
        .all(|page| page.status == UserNotificationExecutionStatus::Error));

    // A holiday calendar's link is not read: the calendar says so, as Node writes a link it
    // could not reach, and is read again in an hour.
    w.calendar(Some("https://calendar.example.com/holidays.ics"))
        .await?;
    let (status, body) = w
        .post(
            &format!("/holiday-calendar/{CALENDAR}/read-now"),
            Who::Member,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["lastReadError"], "Unreachable");
    assert_eq!(body["lastReadAt"], Value::Null);
    assert_eq!(body["nextReadAt"], json!(t0() + Duration::minutes(60)));
    Ok(())
}

/// A pager that says itself what became of each page it is handed: it finds the page,
/// written before it is handed over, and writes it as started - then answers that it did
/// not go out.
#[derive(Debug)]
struct PagerThatSaysWhy {
    store: Arc<dyn OnCallStore>,
}

#[async_trait]
impl NotificationDispatcher for PagerThatSaysWhy {
    async fn dispatch_page(
        &self,
        project_id: &str,
        execution_log_id: &str,
        user_id: &str,
        _message: &str,
    ) -> Result<bool, DomainError> {
        let mut page = self
            .store
            .list_user_on_call_logs(project_id)
            .await?
            .into_iter()
            .find(|page| page.execution_log_id == execution_log_id && page.user_id == user_id)
            .ok_or_else(|| DomainError::Internal("The page is not written.".to_string()))?;
        page.status = UserNotificationExecutionStatus::Started;
        self.store.upsert_user_on_call_log(page).await?;
        Ok(false)
    }

    async fn dispatch_setup_reminder(
        &self,
        _project_id: &str,
        _user_id: &str,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    async fn refresh_holiday_calendar(
        &self,
        calendar: &HolidayCalendarRecord,
    ) -> Result<(Vec<HolidayDates>, u16), DomainError> {
        Ok((calendar.holidays.clone(), 200))
    }
}

async fn a_pager_that_says_why_a_page_did_not_go_out_is_left_to_say_it() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let pager = Arc::new(PagerThatSaysWhy {
        store: w.store.clone(),
    });
    let engine = EscalationEngine::new(w.store.clone(), pager, w.clock.clone());
    let (run, started) = engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: POLICY.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INCIDENT.to_string(),
            trigger_title: "Checkout is down".to_string(),
            is_test_page: false,
        })
        .await?;
    // Neither page went out, so each level reached nobody; what became of each page is the
    // pager's to say.
    assert!(started.paged_user_ids.is_empty());
    assert_eq!(started.skipped_rule_ids, [RULE_1, RULE_2]);
    for user in [MEMBER, THIRD] {
        let page = w
            .pages(&run.id)
            .await?
            .into_iter()
            .find(|page| page.user_id == user)
            .ok_or("no page")?;
        assert_eq!(page.status, UserNotificationExecutionStatus::Started);
        assert_eq!(
            lines_of(&w, &run.id, user).await?,
            [(
                "Executing".to_string(),
                "Sending notification to user.".to_string()
            )]
        );
    }
    Ok(())
}

// ============================================================================
// Passing a page on, and acknowledging it (OnCallPagePassOn.ts, OnCallPagePassOnAPI.ts)
// ============================================================================

const NOT_PAGED_SENTENCE: &str = "You are not being paged about this right now.";

async fn a_page_is_passed_on_and_acknowledged_only_by_whom_it_pages() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;

    // Somebody the run never paged has nothing to pass on, and acknowledges nothing.
    let (status, body) = w
        .get(
            &format!("/on-call-page/pass-on/incident/{INCIDENT}"),
            Who::Responder,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "pages": [] }));
    let (status, body) = w.pass_on(Who::Responder, json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "answers": [{ "passedOn": false, "refusal": "NotPaged", "sentence": NOT_PAGED_SENTENCE }] })
    );
    let (status, body) = w
        .post(
            &format!("/on-call-page/acknowledge/incident/{INCIDENT}"),
            Who::Responder,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "acknowledged": 0 }));
    let unchanged = w.run(&run.id).await?;
    assert_eq!(unchanged.status, OnCallDutyPolicyStatus::Executing);
    assert_eq!(
        unchanged.last_executed_escalation_rule_id.as_deref(),
        Some(RULE_1)
    );
    assert!(unchanged.acknowledged_at.is_none());
    assert!(unchanged.passed_on_user_ids.is_empty());
    assert_eq!(w.dispatcher.sent().len(), 1);

    // MEMBER is paged: they see what passing on would do, then pass it on.
    let (status, body) = w
        .get(
            &format!("/on-call-page/pass-on/incident/{INCIDENT}"),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["pages"][0]["executionLogId"], json!(run.id));
    assert_eq!(
        body["pages"][0]["preview"],
        json!({
            "outcome": "NextRulePaged",
            "isPreview": true,
            "isDirectPage": false,
            "policyName": "Primary",
            "rule": { "order": 2, "name": "Level 2" },
            "ruleCount": 2,
            "levelChoices": [{ "escalationRuleId": RULE_2, "order": 2, "name": "Level 2" }],
        })
    );
    assert!(body["pages"][0]["sentence"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));
    let (status, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    let answer = &body["answers"][0];
    assert_eq!(body["answers"].as_array().map(Vec::len), Some(1));
    assert_eq!(answer["passedOn"], true);
    assert_eq!(answer["executionLogId"], run.id);
    assert_eq!(
        answer["result"],
        json!({
            "outcome": "NextRulePaged",
            "isPreview": false,
            "isDirectPage": false,
            "policyName": "Primary",
            "rule": { "order": 2, "name": "Level 2" },
            "ruleCount": 2,
        })
    );
    assert!(answer["sentence"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(answer["advance"]["executedRuleId"], RULE_2);
    assert_eq!(answer["advance"]["pagedUserIds"], json!([THIRD]));
    let member_page = w
        .pages(&run.id)
        .await?
        .into_iter()
        .find(|p| p.user_id == MEMBER)
        .ok_or("page")?;
    assert_eq!(
        member_page.status,
        UserNotificationExecutionStatus::PassedOn
    );

    // THIRD acknowledges their own page: one page, and the run is taken.
    let (status, body) = w
        .post(
            &format!("/on-call-page/acknowledge/incident/{INCIDENT}"),
            Who::Third,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "acknowledged": 1 }));
    let taken = w.run(&run.id).await?;
    assert_eq!(taken.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    assert_eq!(taken.acknowledged_by_user_id.as_deref(), Some(THIRD));
    Ok(())
}

/// The answer of one page passed on: its outcome.
fn outcome_of(answer: &Value) -> &str {
    answer["result"]["outcome"].as_str().unwrap_or_default()
}

async fn passing_on_is_refused_as_node_refuses_it() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;

    // A level that is not one passing on may page is refused before anything changes.
    let (status, body) = w
        .pass_on(Who::Member, json!({ "targetEscalationRuleId": RULE_1 }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "answers": [{
            "executionLogId": run.id,
            "passedOn": false,
            "refusal": "LevelNotAvailable",
            "sentence": "The policy's levels have changed, so nothing was escalated. Escalate again to pick a level.",
        }] })
    );
    assert_eq!(
        w.pages(&run.id).await?[0].status,
        UserNotificationExecutionStatus::Scheduled
    );
    assert!(w.run(&run.id).await?.passed_on_user_ids.is_empty());
    assert_eq!(
        line_statuses(&w, &run.id, MEMBER).await?,
        ["Notification Sent"]
    );

    // Picking the next level is no pick; then the page is theirs no more.
    let (_, body) = w
        .pass_on(Who::Member, json!({ "targetEscalationRuleId": RULE_2 }))
        .await?;
    assert_eq!(outcome_of(&body["answers"][0]), "NextRulePaged");
    assert_eq!(body["answers"][0]["advance"]["skippedRuleIds"], json!([]));
    assert_eq!(
        line_statuses(&w, &run.id, MEMBER).await?,
        ["Notification Sent", "Passed On"]
    );
    let (_, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(body["answers"][0]["refusal"], "AlreadyPassedOn");
    assert_eq!(
        body["answers"][0]["sentence"],
        "You escalated it already, so you will not be paged again for it."
    );
    let (_, body) = w
        .post(
            &format!("/on-call-page/acknowledge/incident/{INCIDENT}"),
            Who::Third,
            json!({}),
        )
        .await?;
    assert_eq!(body, json!({ "acknowledged": 1 }));
    // Taken: THIRD's page answered, the run with it - asked of the run by its id.
    let taken = w
        .state
        .escalation_engine
        .pass_on_execution(&run.id, THIRD, None)
        .await?;
    assert_eq!(taken.refusal, Some(PassOnRefusal::RecordAcknowledged));
    assert_eq!(
        taken.sentence.as_deref(),
        Some("It is already acknowledged, so there is nothing to escalate.")
    );

    // A run that is not there pages nobody; a test page is never passed on.
    let missing = w
        .state
        .escalation_engine
        .pass_on_execution("00000000-0000-4000-8000-000000000000", MEMBER, None)
        .await?;
    assert_eq!(
        missing,
        PassOnOutcome::refused(
            Some("00000000-0000-4000-8000-000000000000"),
            PassOnRefusal::NotPaged
        )
    );
    let (test_run, _) = w.test_page_to(MEMBER).await?;
    let test = w
        .state
        .escalation_engine
        .pass_on_execution(&test_run, MEMBER, None)
        .await?;
    assert_eq!(test.refusal, Some(PassOnRefusal::PageOver));
    assert_eq!(
        test.sentence.as_deref(),
        Some("This page is over: the on-call policy has stopped paging.")
    );
    assert!(w
        .state
        .escalation_engine
        .pass_on_preview(&test_run, MEMBER)
        .await?
        .is_none());
    Ok(())
}

async fn a_page_that_could_not_go_out_is_over() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.dispatcher.set_user_undeliverable(MEMBER, true);
    w.start(INCIDENT).await?;
    let (_, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(body["answers"][0]["refusal"], "PageOver");
    Ok(())
}

async fn the_run_waits_for_whoever_else_is_on_the_level() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER, THIRD]).await?;
    w.rule(RULE_2, 2, 10, &[ADMIN]).await?;
    let run = w.start(INCIDENT).await?;

    let (_, body) = w.pass_on(Who::Member, json!({})).await?;
    let answer = &body["answers"][0];
    assert_eq!(answer["passedOn"], true);
    assert_eq!(outcome_of(answer), "OthersStillPaged");
    assert!(answer.get("advance").is_none());
    assert_eq!(
        w.run(&run.id)
            .await?
            .last_executed_escalation_rule_id
            .as_deref(),
        Some(RULE_1)
    );
    assert_eq!(w.dispatcher.sent().len(), 2);

    // The last of them passing on moves the run on.
    let (_, body) = w.pass_on(Who::Third, json!({})).await?;
    assert_eq!(outcome_of(&body["answers"][0]), "NextRulePaged");
    assert_eq!(
        body["answers"][0]["advance"]["pagedUserIds"],
        json!([ADMIN])
    );
    Ok(())
}

async fn a_page_from_a_level_the_run_moved_past_moves_nothing() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    w.state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;

    let (_, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(outcome_of(&body["answers"][0]), "AlreadyEscalated");
    assert!(body["answers"][0].get("advance").is_none());
    assert_eq!(
        w.run(&run.id)
            .await?
            .last_executed_escalation_rule_id
            .as_deref(),
        Some(RULE_2)
    );
    assert_eq!(w.dispatcher.sent().len(), 2);
    Ok(())
}

async fn passing_on_the_last_level_starts_the_policy_again_or_stops_it() -> TestResult {
    // With a repeat left, the policy starts again from its first level.
    let w = world().await?;
    w.policy(1).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    w.state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    let (_, body) = w
        .get(
            &format!("/on-call-page/pass-on/incident/{INCIDENT}"),
            Who::Third,
        )
        .await?;
    assert_eq!(
        body["pages"][0]["preview"],
        json!({
            "outcome": "PolicyStartedAgain",
            "isPreview": true,
            "isDirectPage": false,
            "policyName": "Primary",
            "rule": { "order": 1, "name": "Level 1" },
            "ruleCount": 2,
        })
    );
    let (_, body) = w.pass_on(Who::Third, json!({})).await?;
    assert_eq!(outcome_of(&body["answers"][0]), "PolicyStartedAgain");
    let again = w.run(&run.id).await?;
    assert_eq!(again.executed_policy_repeats, 1);
    assert_eq!(
        again.last_executed_escalation_rule_id.as_deref(),
        Some(RULE_1)
    );
    Ok(())
}

async fn passing_on_the_last_level_of_a_policy_that_does_not_repeat_ends_the_run() -> TestResult {
    // Without a repeat left, the run ends.
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    let (_, body) = w
        .get(
            &format!("/on-call-page/pass-on/incident/{INCIDENT}"),
            Who::Member,
        )
        .await?;
    assert_eq!(
        body["pages"][0]["preview"],
        json!({
            "outcome": "PagingStopped",
            "isPreview": true,
            "isDirectPage": false,
            "policyName": "Primary",
            "ruleCount": 1,
        })
    );
    let (_, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(outcome_of(&body["answers"][0]), "PagingStopped");
    assert_eq!(
        body["answers"][0]["advance"]["status"],
        "Execution Completed"
    );
    assert_eq!(
        w.run(&run.id).await?.status,
        OnCallDutyPolicyStatus::ExecutionCompleted
    );
    Ok(())
}

async fn what_passing_on_came_to_is_told_from_where_the_run_is() -> TestResult {
    // The next level paged nobody, and the run ended there.
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[]).await?;
    let run = w.start(INCIDENT).await?;
    let (_, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(outcome_of(&body["answers"][0]), "PagingStopped");
    assert_eq!(
        body["answers"][0]["advance"]["skippedRuleIds"],
        json!([RULE_2])
    );
    assert_eq!(
        w.run(&run.id).await?.status,
        OnCallDutyPolicyStatus::ExecutionCompleted
    );
    Ok(())
}

async fn passing_on_a_run_that_ended_while_the_page_went_out_moves_nothing() -> TestResult {
    // A run that ended while the person's page still goes out: passed on, nothing moves.
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    w.state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(
        w.run(&run.id).await?.status,
        OnCallDutyPolicyStatus::ExecutionCompleted
    );
    let (_, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(body["answers"][0]["passedOn"], true);
    assert_eq!(outcome_of(&body["answers"][0]), "PagingStopped");
    assert!(body["answers"][0].get("advance").is_none());
    Ok(())
}

async fn passing_on_a_run_somebody_else_moves_is_told_as_moved_past() -> TestResult {
    // A run somebody else is moving on: told as moved past the person's level.
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let mut run = w.start(INCIDENT).await?;
    run.status = OnCallDutyPolicyStatus::Started;
    w.store.upsert_execution_log(run.clone()).await?;
    let answer = w
        .state
        .escalation_engine
        .pass_on_execution(&run.id, MEMBER, None)
        .await?;
    assert_eq!(
        answer.result.map(|r| r.outcome),
        Some(PassOnOutcomeKind::AlreadyEscalated)
    );
    assert_eq!(answer.advance.map(|a| a.claimed), Some(false));
    Ok(())
}

async fn passing_on_answers_for_each_run_of_the_record() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.rule(RULE_3, 3, 10, &[ADMIN]).await?;
    // A second policy, without RULE_3, pages MEMBER about the same incident.
    w.store
        .upsert_policy(OnCallPolicyRecord {
            id: FOREIGN_POLICY.to_string(),
            project_id: PROJ.to_string(),
            name: "Second".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    w.store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: "55555555-5555-4555-8555-555555555559".to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: FOREIGN_POLICY.to_string(),
            name: "Only".to_string(),
            order: 1,
            escalate_after_in_minutes: 10,
            user_ids: vec![MEMBER.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    w.store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: "55555555-5555-4555-8555-55555555555a".to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: FOREIGN_POLICY.to_string(),
            name: "After".to_string(),
            order: 2,
            escalate_after_in_minutes: 10,
            user_ids: vec![VIEWER.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    let first = w.start(INCIDENT).await?;
    let (second, _) = w
        .state
        .escalation_engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: FOREIGN_POLICY.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INCIDENT.to_string(),
            trigger_title: "Checkout is down".to_string(),
            is_test_page: false,
        })
        .await?;

    // A run named in the body is the only one passed on; a malformed one is refused.
    let (status, body) = w
        .pass_on(Who::Member, json!({ "executionLogId": "not-an-id" }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "Invalid execution log ID.");

    // RULE_3 is a level of the first run only: it is paged there, and the second run's
    // refusal is told beside it.
    let (_, body) = w
        .pass_on(Who::Member, json!({ "targetEscalationRuleId": RULE_3 }))
        .await?;
    let answers = body["answers"].as_array().ok_or("answers")?;
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[0]["executionLogId"], first.id);
    assert_eq!(answers[0]["advance"]["skippedRuleIds"], json!([RULE_2]));
    assert_eq!(answers[0]["advance"]["executedRuleId"], RULE_3);
    assert_eq!(answers[1]["executionLogId"], second.id);
    assert_eq!(answers[1]["refusal"], "LevelNotAvailable");

    // Then the second run alone, by its id: nothing passed on elsewhere, and the refusal of
    // the first is not told.
    let (_, body) = w
        .pass_on(Who::Member, json!({ "executionLogId": second.id }))
        .await?;
    let answers = body["answers"].as_array().ok_or("answers")?;
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0]["executionLogId"], second.id);
    assert_eq!(outcome_of(&answers[0]), "NextRulePaged");
    Ok(())
}

// ============================================================================
// Who is asked: a person, or any principal (CommonAPI.assertAuthenticatedProjectMember)
// ============================================================================

async fn an_api_key_reads_no_person_s_on_call_and_is_asked_who_it_may_cover() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.schedule(&[ADMIN]).await?;
    w.readiness(MEMBER).await?;
    let range = json!({ "startsAt": t0() - Duration::days(1), "endsAt": t0() });
    let (status, body) = w
        .post(
            "/on-call-duty-policy-time-log/minutes-by-user",
            Who::Key,
            range,
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    let reads = [
        format!("/on-call-readiness/policy/{POLICY}"),
        "/on-call-readiness/project".to_string(),
        format!("/on-call-readiness/user/{MEMBER}"),
        "/on-call-schedule-timeline?from=2026-06-01T00:00:00Z&to=2026-06-02T00:00:00Z".to_string(),
        format!("/on-call-test-page/fire-drill/last/{MONITOR}"),
    ];
    for uri in &reads {
        let (status, body) = w.get(uri, Who::Key).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
        assert_eq!(message_of(&body), NOT_AUTHORIZED, "{uri}");
        // A person reads each of them.
        let (status, body) = w.get(uri, Who::Admin).await?;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    }

    // An API key is asked whom it may add overrides for, as a member is: nobody as itself.
    let (status, body) = w
        .post(
            "/on-call-duty-policy-user-override/add-access",
            Who::Key,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "global": true,
            "onCallDutyPolicyIds": [],
            "canAddForSelf": false,
            "canAddForOthers": true,
            "userId": null,
        })
    );
    let (status, body) = w
        .post(
            "/on-call-duty-policy-user-override/add-access",
            Who::Member,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "global": false,
            "onCallDutyPolicyIds": [],
            "canAddForSelf": true,
            "canAddForOthers": false,
            "userId": MEMBER,
        })
    );
    Ok(())
}

async fn a_page_route_names_its_record_exactly() -> TestResult {
    let w = world().await?;
    let unknown =
        "Unknown record type. Use one of: incident, alert, incident-episode, alert-episode.";
    for kind in ["Incident", "incidentepisode", "test-page", " alert"] {
        for (method, route) in [
            (Method::GET, "pass-on"),
            (Method::POST, "pass-on"),
            (Method::POST, "acknowledge"),
            (Method::GET, "seen"),
            (Method::POST, "seen"),
        ] {
            let uri = format!(
                "/on-call-page/{route}/{}/{INCIDENT}",
                kind.replace(' ', "%20")
            );
            let (status, body) = w.send(method.clone(), &uri, Who::Member, None).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
            assert_eq!(message_of(&body), unknown, "{uri}");
        }
    }
    let (status, body) = w
        .get("/on-call-page/seen/alert-episode/not-an-id", Who::Member)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "The record id is not a valid id.");
    for kind in ["incident", "alert", "incident-episode", "alert-episode"] {
        let (status, body) = w
            .get(
                &format!("/on-call-page/pass-on/{kind}/{INCIDENT}"),
                Who::Member,
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{kind}");
        assert_eq!(body, json!({ "pages": [] }));
    }
    Ok(())
}

// ============================================================================
// Ending an override now (OnCallDutyPolicyUserOverrideService.endNow, UserOverrideEdit.ts)
// ============================================================================

async fn an_override_ends_now_at_the_start_of_the_minute() -> TestResult {
    let w = world().await?;
    let at =
        |minutes: i64, seconds: i64| t0() + Duration::minutes(minutes) + Duration::seconds(seconds);
    let end_now = |id: &str| format!("/on-call-duty-policy-user-override/{id}/end-now");
    w.clock.set(at(0, 30));

    // Under way since an hour: it ends at the start of this minute.
    let under_way = "66666666-6666-4666-8666-666666666601";
    w.override_of_member(under_way, at(-60, 0), at(120, 0))
        .await?;
    let (status, body) = w.post(&end_now(under_way), Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "_id": under_way, "endsAt": t0() }));
    let stored = w.store.get_override(under_way).await?.ok_or("override")?;
    assert_eq!(stored.record.ends_at, t0());

    // Started within this minute: it ends now.
    let just_started = "66666666-6666-4666-8666-666666666602";
    w.override_of_member(just_started, at(0, 10), at(120, 0))
        .await?;
    let (_, body) = w
        .post(&end_now(just_started), Who::Member, json!({}))
        .await?;
    assert_eq!(body, json!({ "_id": just_started, "endsAt": at(0, 30) }));

    // Ended, not started, or ending within the minute anyway: refused, unchanged.
    let refusals = [
        (at(-60, 0), at(0, 30), "This override has already ended, so it can't be changed. Add a new override instead."),
        (at(0, 31), at(120, 0), "This override hasn't started yet, so there is nothing to end. To call it off, delete it."),
        (at(-60, 0), at(0, 59), "This override ends within the minute, so there is nothing left to end."),
    ];
    for (i, (starts_at, ends_at, refusal)) in refusals.into_iter().enumerate() {
        let id = format!("66666666-6666-4666-8666-66666666661{i}");
        w.override_of_member(&id, starts_at, ends_at).await?;
        let (status, body) = w.post(&end_now(&id), Who::Member, json!({})).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
        assert_eq!(message_of(&body), refusal);
        assert_eq!(
            w.store
                .get_override(&id)
                .await?
                .ok_or("override")?
                .record
                .ends_at,
            ends_at
        );
    }

    let (status, body) = w
        .post(
            &end_now("66666666-6666-4666-8666-666666666699"),
            Who::Member,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        message_of(&body),
        "This user override was not found. It may have been deleted: read the overrides again."
    );
    let (status, body) = w
        .post(&end_now("not-an-id"), Who::Member, json!({}))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "Invalid override ID.");
    Ok(())
}

async fn an_override_is_ended_by_who_may_change_overrides() -> TestResult {
    let w = world().await?;
    let id = "66666666-6666-4666-8666-666666666620";
    let uri = format!("/on-call-duty-policy-user-override/{id}/end-now");
    w.override_of_member(id, t0() - Duration::hours(1), t0() + Duration::hours(2))
        .await?;
    // A Viewer reads it but may not change it; one who reads no overrides does not find it.
    let (status, body) = w.post(&uri, Who::Viewer, json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        message_of(&body),
        "You do not have permission to end this override."
    );
    let (status, body) = w.post(&uri, Who::Responder, json!({})).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        message_of(&body),
        "This user override was not found. It may have been deleted: read the overrides again."
    );
    // Why it cannot end is told before who may end it.
    let ended = "66666666-6666-4666-8666-666666666621";
    w.override_of_member(ended, t0() - Duration::hours(2), t0() - Duration::hours(1))
        .await?;
    let (status, _) = w
        .post(
            &format!("/on-call-duty-policy-user-override/{ended}/end-now"),
            Who::Viewer,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Another project member ends MEMBER's override.
    let (status, body) = w.post(&uri, Who::Third, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        w.store
            .get_override(id)
            .await?
            .ok_or("override")?
            .record
            .ends_at,
        t0()
    );
    Ok(())
}

// ============================================================================
// How a run moves through its levels (OnCallEscalationAdvance.ts)
// ============================================================================

/// The run's line statuses for levels (no person), in order.
async fn level_lines(
    w: &World,
    run_id: &str,
) -> Result<Vec<(Option<String>, String)>, Box<dyn std::error::Error>> {
    Ok(w.store
        .list_execution_log_timelines(run_id)
        .await?
        .into_iter()
        .filter(|line| line.alerted_user_id.is_none())
        .map(|line| (line.escalation_rule_id, line.status_message))
        .collect())
}

async fn a_pass_that_reached_somebody_starts_again_past_empty_levels() -> TestResult {
    let w = world().await?;
    w.policy(1).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    let moved = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert!(moved.claimed);
    assert_eq!(moved.status, OnCallDutyPolicyStatus::Executing);
    assert_eq!(moved.skipped_rule_ids, [RULE_2]);
    assert_eq!(moved.executed_rule_id.as_deref(), Some(RULE_1));
    let again = w.run(&run.id).await?;
    assert_eq!(again.executed_policy_repeats, 1);
    assert_eq!(
        level_lines(&w, &run.id).await?,
        [(
            Some(RULE_2.to_string()),
            "This level has no responders, so the policy moved on at once.".to_string()
        )]
    );

    // The second pass reaches nobody past its first level, and is not started again.
    w.clock.advance(Duration::minutes(11));
    let ended = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(ended.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    assert_eq!(w.run(&run.id).await?.status_message, "Execution completed.");
    Ok(())
}

async fn a_run_that_reached_nobody_ends_saying_who_can_put_it_right() -> TestResult {
    let w = world().await?;
    w.policy(2).await?;
    w.rule(RULE_1, 1, 10, &[]).await?;
    let run = w.start(INCIDENT).await?;
    let ended = w.run(&run.id).await?;
    assert_eq!(
        ended.status,
        OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified
    );
    assert_eq!(ended.executed_policy_repeats, 0);
    assert_eq!(
        ended.status_message,
        "Execution completed, but no one was notified: no escalation rule of this policy had anybody to page. This policy's owners should add responders to its escalation rules, or check who is on call in its schedules."
    );
    Ok(())
}

async fn a_merged_page_counts_as_reaching_its_person() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.start(INCIDENT).await?;
    let second = w.start(INCIDENT).await?;
    assert_eq!(
        line_statuses(&w, &second.id, MEMBER).await?,
        ["Already Paged"]
    );
    w.clock.advance(Duration::minutes(11));
    let ended = w
        .state
        .escalation_engine
        .advance_execution(&second.id, None, false)
        .await?;
    assert_eq!(ended.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    assert_eq!(
        w.run(&second.id).await?.status_message,
        "Execution completed."
    );
    Ok(())
}

async fn everybody_passing_it_on_ends_the_run_saying_so() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    w.pass_on(Who::Member, json!({})).await?;
    let ended = w.run(&run.id).await?;
    assert_eq!(ended.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    assert_eq!(
        ended.status_message,
        "Execution completed: everybody it paged escalated it."
    );
    Ok(())
}

async fn a_level_whose_pages_could_not_go_out_is_passed_at_once() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.dispatcher.set_user_undeliverable(MEMBER, true);
    let (run, started) = w
        .state
        .escalation_engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: POLICY.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INCIDENT.to_string(),
            trigger_title: "Checkout is down".to_string(),
            is_test_page: false,
        })
        .await?;
    assert_eq!(started.skipped_rule_ids, [RULE_1]);
    assert_eq!(started.executed_rule_id.as_deref(), Some(RULE_2));
    assert_eq!(started.paged_user_ids, [THIRD]);
    assert_eq!(line_statuses(&w, &run.id, MEMBER).await?, ["Error"]);
    assert_eq!(
        level_lines(&w, &run.id).await?,
        [(
            Some(RULE_1.to_string()),
            "Nobody at this level could be paged, so the policy moved on at once.".to_string()
        )]
    );
    let message = w
        .messages(&run.id, MEMBER)
        .await?
        .into_iter()
        .next()
        .ok_or("no message")?;
    assert_eq!(message.status, "Error");
    Ok(())
}

async fn a_test_page_walks_the_levels_once_and_never_waits_for_hours() -> TestResult {
    // Not started again when nobody answers it.
    let w = world().await?;
    w.policy(1).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let (status, sent) = w
        .post(
            "/on-call-test-page/page-policy",
            Who::Admin,
            json!({ "onCallDutyPolicyId": POLICY }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let run_id = sent["executionLogId"].as_str().ok_or("run")?.to_string();
    w.clock.advance(Duration::minutes(11));
    let ended = w
        .state
        .escalation_engine
        .advance_execution(&run_id, None, false)
        .await?;
    assert_eq!(ended.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    let run = w.run(&run_id).await?;
    assert_eq!(run.executed_policy_repeats, 0);
    assert_eq!(
        run.status_message,
        "Test ended: it went through every escalation level and nobody acknowledged it."
    );
    Ok(())
}

async fn a_test_page_is_never_held_for_a_schedule_s_off_hours() -> TestResult {
    // A schedule in its off hours holds a run of the policy, but never its test.
    let w = world().await?;
    w.policy(0).await?;
    let mut schedule = w.schedule(&[]).await?;
    schedule.covers_only_active_hours = true;
    schedule.roster_off_hours_until = Some(t0() + Duration::hours(2));
    w.store.upsert_schedule(schedule).await?;
    w.store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: RULE_1.to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: POLICY.to_string(),
            name: "Level 1".to_string(),
            order: 1,
            escalate_after_in_minutes: 10,
            user_ids: Vec::new(),
            team_ids: Vec::new(),
            schedule_ids: vec![SCHEDULE.to_string()],
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    let held = w.start(INCIDENT).await?;
    assert_eq!(held.status, OnCallDutyPolicyStatus::Waiting);
    assert_eq!(held.wait_until, Some(t0() + Duration::hours(2)));
    let (status, sent) = w
        .post(
            "/on-call-test-page/page-policy",
            Who::Admin,
            json!({ "onCallDutyPolicyId": POLICY }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let test = w.run(sent["executionLogId"].as_str().ok_or("run")?).await?;
    assert_eq!(
        test.status,
        OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified
    );
    assert!(test.wait_until.is_none());
    Ok(())
}

async fn a_page_merges_only_into_another_run_s_open_page_and_never_a_test_s() -> TestResult {
    // A pass started again pages its person again, not into their page of the pass before.
    let w = world().await?;
    w.policy(1).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    let again = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(again.paged_user_ids, [MEMBER]);
    assert!(again.merged_user_ids.is_empty());
    assert_eq!(w.dispatcher.sent().len(), 2);
    Ok(())
}

async fn a_page_still_starting_stands_for_another_run_s() -> TestResult {
    // A page still starting stands for another run's.
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let first = w.start(INCIDENT).await?;
    let mut page = w.pages(&first.id).await?.remove(0);
    page.status = UserNotificationExecutionStatus::Started;
    w.store.upsert_user_on_call_log(page.clone()).await?;
    let (_, second) = w
        .state
        .escalation_engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: POLICY.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INCIDENT.to_string(),
            trigger_title: "Checkout is down".to_string(),
            is_test_page: false,
        })
        .await?;
    assert_eq!(second.merged_user_ids, [MEMBER]);
    Ok(())
}

async fn a_fire_drill_s_pages_never_merge() -> TestResult {
    // A fire drill of two policies pages MEMBER for each: a test's pages never merge.
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.store
        .upsert_policy(OnCallPolicyRecord {
            id: FOREIGN_POLICY.to_string(),
            project_id: PROJ.to_string(),
            name: "Second".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    w.store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: "55555555-5555-4555-8555-555555555559".to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: FOREIGN_POLICY.to_string(),
            name: "Only".to_string(),
            order: 1,
            escalate_after_in_minutes: 10,
            user_ids: vec![MEMBER.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    w.drill_monitor(&[POLICY, FOREIGN_POLICY]).await?;
    let (status, body) = w
        .post(
            "/on-call-test-page/fire-drill/start",
            Who::Admin,
            json!({ "monitorId": MONITOR, "eventKey": DRILL_KEY }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let statuses: Vec<UserNotificationExecutionStatus> = w
        .store
        .list_user_on_call_logs(PROJ)
        .await?
        .into_iter()
        .map(|page| page.status)
        .collect();
    assert_eq!(
        statuses,
        [
            UserNotificationExecutionStatus::Scheduled,
            UserNotificationExecutionStatus::Scheduled
        ]
    );
    assert_eq!(w.dispatcher.sent().len(), 2);
    Ok(())
}

async fn a_level_waits_as_long_as_it_did_when_it_started() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 30, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    assert_eq!(
        w.run(&run.id)
            .await?
            .execute_next_escalation_rule_in_minutes,
        10
    );
    // The level's wait is made longer while it pages: this wait stays as it started.
    w.rule(RULE_1, 1, 60, &[MEMBER]).await?;
    w.clock.advance(Duration::minutes(11));
    let moved = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(moved.executed_rule_id.as_deref(), Some(RULE_2));
    assert_eq!(
        w.run(&run.id)
            .await?
            .execute_next_escalation_rule_in_minutes,
        30
    );
    w.clock.advance(Duration::minutes(29));
    let early = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert!(!early.claimed);
    Ok(())
}

async fn the_next_level_is_read_from_where_the_run_s_level_is_now() -> TestResult {
    // The level the run is on was moved to the end: no level comes after it.
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    w.rule(RULE_1, 5, 10, &[MEMBER]).await?;
    w.clock.advance(Duration::minutes(11));
    let moved = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(moved.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    assert!(moved.paged_user_ids.is_empty());
    Ok(())
}

async fn a_deleted_level_is_followed_by_the_level_at_its_place() -> TestResult {
    // The level the run is on was deleted: a level at its place comes next.
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_3, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    w.state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    w.rule(RULE_2, 2, 10, &[ADMIN]).await?;
    w.store.delete_escalation_rule(POLICY, RULE_3).await?;
    w.clock.advance(Duration::minutes(11));
    let moved = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(moved.executed_rule_id.as_deref(), Some(RULE_2));
    assert_eq!(moved.paged_user_ids, [ADMIN]);
    Ok(())
}

/// A level none of whose pages was delivered, ten minutes of its wait left.
fn undelivered(rule_id: &str) -> NotDeliveredLevel {
    NotDeliveredLevel {
        rule_id: rule_id.to_string(),
        wait_ends_at: Utc::now() + Duration::minutes(10),
    }
}

async fn only_the_level_the_run_is_on_moves_it_on_undelivered() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.rule(RULE_3, 3, 10, &[ADMIN]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    w.state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    // An earlier level's pages reported undelivered: the run stays where it is.
    let ignored = w
        .state
        .escalation_engine
        .advance_from_undelivered(&run.id, &undelivered(RULE_1))
        .await?;
    assert!(!ignored.claimed);
    assert_eq!(ignored.executed_rule_id.as_deref(), Some(RULE_2));
    assert_eq!(w.dispatcher.sent().len(), 2);
    // The level it is on: the next level is paged at once.
    let moved = w
        .state
        .escalation_engine
        .advance_from_undelivered(&run.id, &undelivered(RULE_2))
        .await?;
    assert_eq!(moved.executed_rule_id.as_deref(), Some(RULE_3));

    // A test page is never moved on so.
    let (status, sent) = w
        .post(
            "/on-call-test-page/page-policy",
            Who::Admin,
            json!({ "onCallDutyPolicyId": POLICY }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let test = w
        .state
        .escalation_engine
        .advance_from_undelivered(
            sent["executionLogId"].as_str().ok_or("run")?,
            &undelivered(RULE_1),
        )
        .await?;
    assert!(!test.claimed);
    assert_eq!(test.executed_rule_id.as_deref(), Some(RULE_1));
    Ok(())
}

// ============================================================================
// Saving a schedule's layers (ScheduleLayersSave.ts)
// ============================================================================

async fn layers_are_saved_on_the_version_they_were_read_at() -> TestResult {
    let w = world().await?;
    let schedule = w.schedule(&[ADMIN, MEMBER]).await?;
    let version = ScheduleLayersSaveUtil::get_version(&schedule_layers_state_of(&schedule));
    let uri = format!("/on-call-duty-policy-schedule/{SCHEDULE}/save-layers");
    let made_to = |based_on: Value| -> Result<Value, Box<dyn std::error::Error>> {
        let mut save = unchanged_layers(&schedule)?;
        save["basedOnVersion"] = based_on;
        Ok(save)
    };

    // Saved changes are sent with the version they were made to, as Node names it.
    let (status, body) = w.post(&uri, Who::Member, made_to(json!(version))?).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut unversioned = made_to(Value::Null)?;
    if let Some(save) = unversioned.as_object_mut() {
        save.remove("basedOnVersion");
    }
    let (status, body) = w.post(&uri, Who::Member, unversioned).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        "Send basedOnVersion: the version of the layers your changes were made to. Read the layers again and send the version they are at."
    );
    let (status, _) = w.post(&uri, Who::Member, made_to(json!("  "))?).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = w
        .post(&uri, Who::Member, made_to(json!("v".repeat(201)))?)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // 200 characters as JavaScript counts them, though more bytes: a version, if not this one.
    let (status, _) = w
        .post(&uri, Who::Member, made_to(json!("\u{e9}".repeat(200)))?)
        .await?;
    assert_eq!(status, StatusCode::CONFLICT);

    // Changes made to layers that changed since are refused before what they change is asked
    // of the caller - once the caller has read the schedule.
    let (status, body) = w.post(&uri, Who::Viewer, made_to(json!("stale"))?).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        message_of(&body),
        "Someone else changed the layers of this schedule after you opened it, so your changes were not saved. Reload to see their changes, then make yours again."
    );
    let (status, body) = w
        .post(
            "/on-call-duty-policy-schedule/33333333-3333-4333-8333-333333333399/save-layers",
            Who::Member,
            json!({ "basedOnVersion": version, "layers": [] }),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message_of(&body), "On-Call Schedule not found.");
    Ok(())
}

/// Working hours live on on-call rules (`IncidentOnCallRule`, `AlertOnCallRule`, etc.)
/// together with `workingHoursTimezone` and `workingHoursHolidayCalendarId`, and hours that
/// never begin hold nothing (#14086).
async fn working_hours_that_never_begin_hold_nothing() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let hours = |from: u32, to: u32| RestrictionTimes {
        restriction_type: RestrictionType::Daily,
        day_restriction_times: Some(DailyRestriction {
            start_time: WallClockTime::new(from, 0, 0),
            end_time: WallClockTime::new(to, 0, 0),
        }),
        weekly_restriction_times: Vec::new(),
    };
    let on_call_rule_id = "88888888-8888-4888-8888-888888888801";
    let make_rule =
        |working_hours: RestrictionTimes, holiday_calendar_id: Option<String>| OnCallRuleRecord {
            id: on_call_rule_id.to_string(),
            project_id: PROJ.to_string(),
            kind: OnCallRuleKind::Incident,
            name: "Business hours rule".to_string(),
            is_enabled: true,
            when_to_page: OnCallRuleWhenToPage::WorkingHours,
            working_hours: Some(working_hours),
            working_hours_timezone: Some("UTC".to_string()),
            working_hours_holiday_calendar_id: holiday_calendar_id,
            ai_hold_time_in_minutes: None,
            on_call_duty_policy_ids: vec![POLICY.to_string()],
        };

    // Outside the rule's working hours, a run waits for them to begin (11:00Z).
    w.store
        .upsert_on_call_rule(make_rule(hours(11, 17), None))
        .await?;
    let held = w.start(INCIDENT).await?;
    assert_eq!(held.status, OnCallDutyPolicyStatus::Waiting);
    assert_eq!(held.wait_until, Some(t0() + Duration::hours(1)));
    assert!(w.dispatcher.sent().is_empty());

    // When today (2026-06-01) is a holiday on the rule's holiday calendar, working hours skip
    // onto tomorrow 11:00Z (2026-06-02 11:00Z).
    w.calendar(None).await?;
    let mut cal = w
        .store
        .get_holiday_calendar(CALENDAR)
        .await?
        .ok_or("no calendar")?;
    cal.holidays = vec![HolidayDates::new(
        Some("Day Off".to_string()),
        "2026-06-01",
        "2026-06-01",
    )];
    w.store.upsert_holiday_calendar(cal).await?;
    w.store
        .upsert_on_call_rule(make_rule(hours(11, 17), Some(CALENDAR.to_string())))
        .await?;
    let held_holiday = w.start(INCIDENT).await?;
    assert_eq!(held_holiday.status, OnCallDutyPolicyStatus::Waiting);
    assert_eq!(held_holiday.wait_until, Some(t0() + Duration::hours(25)));

    // A window that ends where it starts never opens: the run pages right away.
    w.store
        .upsert_on_call_rule(make_rule(hours(9, 9), None))
        .await?;
    let run = w.start(INCIDENT).await?;
    assert_eq!(run.status, OnCallDutyPolicyStatus::Executing);
    assert!(run.wait_until.is_none());
    assert_eq!(w.pages(&run.id).await?.len(), 1);
    assert_eq!(w.dispatcher.sent().len(), 1);
    Ok(())
}

// ============================================================================
// User On-Call Time (OnCallTimeByUser.ts, OnCallTimeByUserQuery.ts)
// ============================================================================

async fn minutes_on_call_are_one_entry_a_person_as_the_page_lists_them() -> TestResult {
    let w = world().await?;
    let stint = |id: &str, user: &str, from: Duration, to: Option<Duration>| OnCallTimeLogRecord {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        user_id: user.to_string(),
        on_call_duty_policy_id: None,
        starts_at: t0() + from,
        ends_at: to.map(|to| t0() + to),
    };
    for log in [
        stint(
            "77777777-7777-4777-8777-777777777702",
            MEMBER,
            Duration::minutes(-90),
            Some(Duration::minutes(-30)),
        ),
        stint(
            "77777777-7777-4777-8777-777777777701",
            THIRD,
            Duration::minutes(-90),
            Some(Duration::minutes(-50)),
        ),
        stint(
            "77777777-7777-4777-8777-777777777703",
            ADMIN,
            Duration::minutes(-120),
            None,
        ),
        stint(
            "77777777-7777-4777-8777-777777777704",
            VIEWER,
            Duration::minutes(-10),
            Some(Duration::seconds(-570)),
        ),
        // A person's first stint is where they are listed: a minute in the range, here.
        stint(
            "77777777-7777-4777-8777-777777777707",
            VIEWER,
            Duration::minutes(-95),
            Some(Duration::minutes(-59)),
        ),
        // Half a minute is no whole minute, and its person is listed.
        stint(
            "77777777-7777-4777-8777-777777777708",
            ONCALL_ADMIN,
            Duration::minutes(-5),
            Some(Duration::seconds(-270)),
        ),
        // Ended as the range starts, and started as it ends: neither is in it.
        stint(
            "77777777-7777-4777-8777-777777777705",
            EDITOR,
            Duration::minutes(-300),
            Some(Duration::minutes(-60)),
        ),
        stint(
            "77777777-7777-4777-8777-777777777706",
            RESPONDER,
            Duration::zero(),
            None,
        ),
    ] {
        w.store.upsert_time_log(log).await?;
    }
    let uri = "/on-call-duty-policy-time-log/minutes-by-user";
    let (status, body) = w
        .post(
            uri,
            Who::Admin,
            json!({ "startsAt": t0() - Duration::minutes(60), "endsAt": t0() }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The earliest first stint first; of two at one moment, the one with the smaller id.
    assert_eq!(
        body,
        json!({ "users": [
            { "userId": ADMIN, "minutes": 60, "user": { "_id": ADMIN } },
            { "userId": VIEWER, "minutes": 1, "user": { "_id": VIEWER } },
            { "userId": THIRD, "minutes": 10, "user": { "_id": THIRD } },
            { "userId": MEMBER, "minutes": 30, "user": { "_id": MEMBER } },
            { "userId": ONCALL_ADMIN, "minutes": 0, "user": { "_id": ONCALL_ADMIN } },
        ] })
    );

    // A range that ends before it starts is answered, as Node answers it.
    let (status, body) = w
        .post(
            uri,
            Who::Admin,
            json!({ "startsAt": t0(), "endsAt": t0() - Duration::minutes(60) }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "users": [{ "userId": ADMIN, "minutes": 0, "user": { "_id": ADMIN } }] })
    );

    // A range without both its ends as dates is refused in Node's words.
    for range in [
        json!({ "startsAt": t0() }),
        json!({ "startsAt": "yesterday", "endsAt": t0() }),
        json!({ "startsAt": 5, "endsAt": t0() }),
    ] {
        let (status, body) = w.post(uri, Who::Admin, range).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            message_of(&body),
            "The request must say when the range starts and when it ends, as dates."
        );
    }
    Ok(())
}

// ============================================================================
// Page links (UserOnCallLogTimelineAPI.ts)
// ============================================================================

async fn opening_an_acknowledge_link_acknowledges_nothing() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    let item = w
        .messages(&run.id, MEMBER)
        .await?
        .into_iter()
        .next()
        .ok_or("no message")?;
    let uri = format!("/user-notification-log-timeline/acknowledge/{}", item.id);

    let token = w.page_token(&item.id)?;

    // Opened - by a mail scanner, say - it shows the page whose button acknowledges, the
    // link's token carried on; nobody is told who referred them there.
    let opened = format!("{uri}?pageToken={token}");
    let request = Request::builder().uri(&opened).body(Body::empty())?;
    let response = w.app.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("referrer-policy")
            .map(|v| v.as_bytes()),
        Some(&b"no-referrer"[..])
    );
    let page = response.into_body().collect().await?.to_bytes();
    let page = String::from_utf8(page.to_vec())?;
    assert!(page.contains(&format!(
        "<form method=\"POST\" action=\"/api/user-notification-log-timeline/acknowledge/{}\"><input type=\"hidden\" name=\"pageToken\" value=\"{token}\">",
        item.id
    )), "missing /api acknowledge form action: {page}");
    let still = w.run(&run.id).await?;
    assert_eq!(still.status, OnCallDutyPolicyStatus::Executing);
    assert!(still.acknowledged_at.is_none());

    // A link without the page's token - none, another page's, an expired one, one signed
    // with another key, or something else signed - draws no button, and a press with it
    // acknowledges nothing: knowing the notification's id is not enough.
    let other_page = w.page_token(MISSING)?;
    let expired = sign_page_link_token("enc-secret", &item.id, t0() - Duration::days(8))
        .ok_or("not signed")?;
    let other_key =
        sign_page_link_token(concat!("another", "-key"), &item.id, t0()).ok_or("not signed")?;
    let not_a_page_token = ou_crypto::sign_hs256_jwt(
        &json!({ "purpose": "on-call-keypad", "notification": item.id }),
        "enc-secret",
    )?;
    for (refused, body) in [
        (None, None),
        (
            Some(other_page.as_str()),
            Some(json!({ "pageToken": other_page })),
        ),
        (
            Some(expired.as_str()),
            Some(json!({ "pageToken": expired })),
        ),
        (
            Some(other_key.as_str()),
            Some(json!({ "pageToken": other_key })),
        ),
        (
            Some(not_a_page_token.as_str()),
            Some(json!({ "pageToken": not_a_page_token })),
        ),
        (Some(""), Some(json!({ "pageToken": 7 }))),
    ] {
        let opened = match refused {
            Some(refused) => format!("{uri}?pageToken={refused}"),
            None => uri.clone(),
        };
        let (status, page) = w.get(&opened, Who::Anonymous).await?;
        assert_eq!(status, StatusCode::OK);
        let page = page.as_str().ok_or("not a page")?;
        assert!(!page.contains("<form"), "{page}");
        assert!(page.contains(
            "This link cannot acknowledge the page: it is not valid, or it has expired."
        ));
        let (status, answer) = w.send(Method::POST, &uri, Who::Anonymous, body).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
        assert_eq!(
            message_of(&answer),
            "This link cannot acknowledge the page: it is not valid, or it has expired. Use the link in the newest message you were paged with."
        );
    }
    // A token no OneUptime server signs is far shorter than this.
    let long = "a".repeat(2049);
    let (status, _) = w.post_form(&uri, format!("pageToken={long}")).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(w.run(&run.id).await?.acknowledged_at.is_none());

    // Its button acknowledges, the page's token in its form: returns branded HTML confirmation.
    let (status, body) = w.post_form(&uri, format!("pageToken={token}")).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body_html = body.as_str().ok_or("expected HTML confirmation")?;
    assert!(
        body_html.contains("Acknowledged") && body_html.contains("data-testid=\"status-check\""),
        "{body_html}"
    );
    // Pressed again, it renders already-acknowledged HTML and changes nothing more.
    let (status, again) = w.post_form(&uri, format!("pageToken={token}")).await?;
    assert_eq!(status, StatusCode::OK, "{again}");
    let again_html = again.as_str().ok_or("expected HTML already-acknowledged")?;
    assert!(
        again_html.contains("Already acknowledged") && !again_html.contains("<form"),
        "{again_html}"
    );
    let acknowledged = w.run(&run.id).await?;
    assert_eq!(
        acknowledged.status,
        OnCallDutyPolicyStatus::ExecutionCompleted
    );
    assert_eq!(
        acknowledged.acknowledged_by_user_id.as_deref(),
        Some(MEMBER)
    );
    Ok(())
}

// ============================================================================
// Read now (HolidayCalendarAPI.ts, HolidayCalendarRefresher.ts)
// ============================================================================

async fn a_holiday_calendar_is_read_now_as_the_refresher_reads_it() -> TestResult {
    let w = world().await?;
    let uri = format!("/holiday-calendar/{CALENDAR}/read-now");

    // A calendar with no link is refused before how lately it was read is asked.
    w.calendar(None).await?;
    let mut unlinked = w
        .store
        .get_holiday_calendar(CALENDAR)
        .await?
        .ok_or("no calendar")?;
    unlinked.last_read_attempt_at = Some(t0());
    w.store.upsert_holiday_calendar(unlinked).await?;
    let (status, body) = w.post(&uri, Who::Admin, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        "This calendar has no link to read. Add one, or type its holidays in."
    );

    // A read answers the calendar's status, and keeps what it found.
    w.calendar(Some("https://calendar.example.com/holidays.ics"))
        .await?;
    // A holiday is a whole calendar day (`YYYY-MM-DD`), as Node keeps it.
    let juneteenth = HolidayDates::new(Some("Juneteenth".to_string()), "2026-06-19", "2026-06-19");
    w.dispatcher
        .set_holiday_refresh(CALENDAR, Ok((vec![juneteenth.clone()], 200)));
    let (status, body) = w.post(&uri, Who::Admin, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "_id": CALENDAR,
            "name": "Holidays",
            "calendarHost": "calendar.example.com",
            "lastReadAt": t0(),
            "lastReadAttemptAt": t0(),
            "lastReadError": null,
            "lastReadHttpStatus": null,
            "nextReadAt": t0() + Duration::hours(24),
        })
    );
    let stored = w
        .store
        .get_holiday_calendar(CALENDAR)
        .await?
        .ok_or("no calendar")?;
    assert_eq!(stored.holidays, [juneteenth]);

    // Read again within half a minute, it is refused.
    w.clock.advance(Duration::seconds(29));
    let (status, body) = w.post(&uri, Who::Admin, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        "This calendar was read a moment ago. Try again in a few seconds."
    );

    // A read that fails is answered too: what failed, and a read again in an hour.
    w.clock.advance(Duration::seconds(1));
    w.dispatcher
        .set_holiday_refresh(CALENDAR, Err("The link answered 404.".to_string()));
    let later = t0() + Duration::seconds(30);
    let (status, body) = w.post(&uri, Who::Admin, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["lastReadAt"], json!(t0()));
    assert_eq!(body["lastReadAttemptAt"], json!(later));
    assert_eq!(body["lastReadError"], "NotFound");
    assert_eq!(body["lastReadHttpStatus"], 404);
    assert_eq!(body["nextReadAt"], json!(later + Duration::minutes(60)));
    let stored = w
        .store
        .get_holiday_calendar(CALENDAR)
        .await?
        .ok_or("no calendar")?;
    assert_eq!(stored.holidays.len(), 1);
    Ok(())
}

// ============================================================================
// Who a level pages, and when (EscalationEngine.resolve_rule_targets)
// ============================================================================

#[tokio::test]
async fn every_record_kind_names_itself_by_its_route_slug() -> TestResult {
    for slug in ["incident", "alert", "incident-episode", "alert-episode"] {
        assert_eq!(TriggeredRecordKind::from_route_slug(slug)?.as_slug(), slug);
    }
    // A test page has a kind of its own, which no page route names.
    assert_eq!(TriggeredRecordKind::TestPage.as_slug(), "test-page");
    assert!(TriggeredRecordKind::from_route_slug("test-page").is_err());
    Ok(())
}

/// A schedule of `users` that `covers_only_active_hours`, on call from `from` to `to` o'clock
/// UTC each day.
async fn active_hours_schedule(
    w: &World,
    id: &str,
    users: &[&str],
    from: u32,
    to: u32,
) -> Result<OnCallScheduleRecord, Box<dyn std::error::Error>> {
    let mut schedule = w.schedule(users).await?;
    schedule.id = id.to_string();
    schedule.covers_only_active_hours = true;
    for layer in &mut schedule.layers {
        // A layer of its own, as each schedule's layers are.
        layer.id = Uuid::new_v4().to_string();
        for layer_user in &mut layer.layer_users {
            layer_user.id = Uuid::new_v4().to_string();
        }
        layer.config.restriction_times = RestrictionTimes {
            restriction_type: RestrictionType::Daily,
            day_restriction_times: Some(DailyRestriction {
                start_time: WallClockTime::new(from, 0, 0),
                end_time: WallClockTime::new(to, 0, 0),
            }),
            weekly_restriction_times: Vec::new(),
        };
    }
    w.store.upsert_schedule(schedule.clone()).await?;
    Ok(schedule)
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

async fn a_level_pages_its_people_its_teams_and_who_is_next_in_rotation() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    // THIRD is away: a skip override, covered by nobody.
    w.store
        .upsert_override(StoredUserOverride {
            id: "45454545-4545-4545-8545-454545454501".to_string(),
            project_id: PROJ.to_string(),
            record: UserOverrideRecord {
                override_user_id: THIRD.to_string(),
                route_alerts_to_user_id: None,
                on_call_duty_policy_id: Some(POLICY.to_string()),
                starts_at: t0() - Duration::hours(1),
                ends_at: t0() + Duration::hours(1),
            },
        })
        .await?;
    w.store
        .upsert_team(TeamRecord {
            id: TEAM.to_string(),
            project_id: PROJ.to_string(),
            name: "Payments".to_string(),
            member_user_ids: vec![VIEWER.to_string(), THIRD.to_string()],
            created_at: t0(),
        })
        .await?;
    // A schedule with nobody in it has nobody on call, nor next.
    let nobody = "33333333-3333-4333-8333-333333333305";
    let mut empty = w.schedule(&[]).await?;
    empty.id = nobody.to_string();
    w.store.upsert_schedule(empty).await?;
    // ADMIN is on call now and MEMBER next; MEMBER, named twice, is paged once.
    w.schedule(&[ADMIN, MEMBER]).await?;
    level_of(
        &w,
        RULE_1,
        1,
        &[THIRD, EDITOR, MEMBER],
        &[TEAM, MISSING],
        &[MISSING, nobody],
        &[SCHEDULE, MISSING, nobody],
    )
    .await?;
    let run = w.start(INCIDENT).await?;
    let mut paged: Vec<String> = w
        .pages(&run.id)
        .await?
        .into_iter()
        .map(|p| p.user_id)
        .collect();
    paged.sort();
    assert_eq!(paged, [MEMBER, VIEWER, EDITOR]);
    Ok(())
}

async fn a_run_waits_for_the_first_schedule_to_begin_its_hours() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    // At 10:00 nobody is on call: one schedule begins at 13:00, one at 12:00, one never.
    let late = "33333333-3333-4333-8333-333333333301";
    let early = "33333333-3333-4333-8333-333333333302";
    let empty = "33333333-3333-4333-8333-333333333303";
    let later_still = "33333333-3333-4333-8333-333333333304";
    active_hours_schedule(&w, late, &[MEMBER], 13, 17).await?;
    active_hours_schedule(&w, early, &[THIRD], 12, 17).await?;
    active_hours_schedule(&w, empty, &[], 9, 17).await?;
    active_hours_schedule(&w, later_still, &[ADMIN], 15, 17).await?;
    level_of(&w, RULE_1, 1, &[], &[], &[late, early, empty, MISSING], &[]).await?;
    level_of(&w, RULE_2, 2, &[], &[], &[later_still], &[]).await?;

    let run = w.start(INCIDENT).await?;
    assert_eq!(run.status, OnCallDutyPolicyStatus::Waiting);
    assert_eq!(run.wait_until, Some(t0() + Duration::hours(2)));
    assert!(w.pages(&run.id).await?.is_empty());

    // It wakes when they begin, and pages whoever is on call then.
    let early_wake = w
        .state
        .escalation_engine
        .wake_waiting_execution(&run.id)
        .await?;
    assert!(!early_wake.claimed);
    assert_eq!(early_wake.status, OnCallDutyPolicyStatus::Waiting);
    w.clock.advance(Duration::hours(2));
    let woken = w
        .state
        .escalation_engine
        .wake_waiting_execution(&run.id)
        .await?;
    assert!(woken.claimed);
    assert_eq!(woken.status, OnCallDutyPolicyStatus::Executing);
    assert_eq!(woken.paged_user_ids, [THIRD]);
    let again = w
        .state
        .escalation_engine
        .wake_waiting_execution(&run.id)
        .await?;
    assert!(!again.claimed);
    assert_eq!(again.status, OnCallDutyPolicyStatus::Executing);
    Ok(())
}

/// Holidays are whole calendar days evaluated on the layer/schedule timezone clock (#14086).
async fn a_layer_reads_its_calendar_s_holidays_in_its_schedule_s_zone() -> TestResult {
    let w = world().await?;
    w.calendar(None).await?;
    let mut calendar = w
        .store
        .get_holiday_calendar(CALENDAR)
        .await?
        .ok_or("no calendar")?;
    calendar.holidays = vec![HolidayDates::new(
        Some("Company Day".to_string()),
        "2026-06-01",
        "2026-06-01",
    )];
    w.store.upsert_holiday_calendar(calendar).await?;
    let mut schedule = w.schedule(&[MEMBER]).await?;
    schedule.timezone = Some("America/New_York".to_string());
    for layer in &mut schedule.layers {
        // The layer names no zone of its own: its 09:00 to 17:00 and its 2026-06-01 holiday are New York's.
        layer.config.timezone = None;
        layer.config.restriction_times = RestrictionTimes {
            restriction_type: RestrictionType::Daily,
            day_restriction_times: Some(DailyRestriction {
                start_time: WallClockTime::new(9, 0, 0),
                end_time: WallClockTime::new(17, 0, 0),
            }),
            weekly_restriction_times: Vec::new(),
        };
        layer.holiday_calendar_id = Some(CALENDAR.to_string());
    }
    w.store.upsert_schedule(schedule).await?;

    let (status, body) = w
        .get(
            &format!(
                "/on-call-schedule-timeline?from={}&to={}",
                t0().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                (t0() + Duration::hours(48)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            ),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shifts: Vec<(String, Value, Value)> = body["schedules"][0]["shifts"]
        .as_array()
        .ok_or("no shifts")?
        .iter()
        .map(|e| {
            (
                e["userId"].as_str().unwrap_or_default().to_string(),
                e["start"].clone(),
                e["end"].clone(),
            )
        })
        .collect();
    // June 1 (04:00Z..June 2 04:00Z in America/New_York EDT) is a full holiday, so only June 2's
    // 09:00-17:00 EDT (13:00Z-21:00Z) appears.
    assert_eq!(
        shifts,
        [(
            MEMBER.to_string(),
            json!(iso_ms(t0() + Duration::hours(27))),
            json!(iso_ms(t0() + Duration::hours(35)))
        )]
    );
    Ok(())
}

async fn the_schedule_reads_refuse_a_range_or_schedule_they_cannot_read() -> TestResult {
    let w = world().await?;
    w.schedule(&[MEMBER]).await?;
    let at = |hours: i64| {
        (t0() + Duration::hours(hours)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    };
    let (status, body) = w
        .get(
            &format!("/on-call-schedule-timeline?from={}&to={}", at(1), at(1)),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "to must be after from.");
    let (status, body) = w
        .get(
            &format!("/on-call-schedule-timeline?to={}", at(2)),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "from is required.");
    let (status, body) = w
        .get("/on-call-schedule-timeline?from=yesterday", Who::Member)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "from must be an ISO 8601 date.");
    let (status, body) = w
        .get(
            &format!("/on-call-schedule-timeline?from={}&to=tomorrow", at(0)),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "to must be an ISO 8601 date.");
    let (status, body) = w
        .get(
            &format!("/on-call-schedule-timeline?from={}&teamId=sre", at(0)),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "teamId must be a valid id.");
    let (status, body) = w
        .get(
            &format!(
                "/on-call-schedule-timeline?from={}&to={}&teamId={MISSING}",
                at(0),
                at(1)
            ),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["schedules"], json!([]));
    assert_eq!(body["teams"], json!([]));
    assert_eq!(body["totalScheduleCount"], 0);
    let (status, body) = w
        .get(
            &format!("/on-call-duty-policy-schedule/{MISSING}/layers"),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message_of(&body), "On-Call Schedule not found.");
    Ok(())
}

// ============================================================================
// What the engine answers about what it cannot find, or what moved under it
// ============================================================================

async fn the_engine_answers_a_run_policy_or_page_it_cannot_find() -> TestResult {
    let w = world().await?;
    let engine = &w.state.escalation_engine;
    let not_found = |result: Result<(), ou_domain_incidents::state::DomainError>| match result {
        Err(ou_domain_incidents::state::DomainError::NotFound(message)) => message,
        other => format!("{other:?}"),
    };
    let start = engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: MISSING.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INCIDENT.to_string(),
            trigger_title: "Checkout is down".to_string(),
            is_test_page: false,
        })
        .await;
    assert_eq!(
        not_found(start.map(|_| ())),
        "On-call duty policy not found."
    );
    for result in [
        engine
            .advance_execution(MISSING, None, false)
            .await
            .map(|_| ()),
        engine.wake_waiting_execution(MISSING).await.map(|_| ()),
        engine
            .advance_from_undelivered(MISSING, &undelivered(RULE_1))
            .await
            .map(|_| ()),
        engine
            .acknowledge_execution(MISSING, MEMBER)
            .await
            .map(|_| ()),
    ] {
        assert_eq!(not_found(result), "Execution log not found.");
    }
    assert_eq!(
        not_found(
            engine
                .complete_primary_page_unacknowledged(PROJ, MISSING)
                .await
                .map(|_| ())
        ),
        "User on-call log not found."
    );

    // A run whose policy is gone is not moved.
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let mut run = w.start(INCIDENT).await?;
    run.on_call_duty_policy_id = MISSING.to_string();
    w.store.upsert_execution_log(run.clone()).await?;
    w.clock.advance(Duration::minutes(11));
    assert_eq!(
        not_found(
            engine
                .advance_execution(&run.id, None, false)
                .await
                .map(|_| ())
        ),
        "On-call duty policy not found."
    );
    assert_eq!(
        w.run(&run.id).await?.last_escalation_rule_executed_at,
        run.last_escalation_rule_executed_at
    );
    Ok(())
}

async fn a_pass_on_already_under_way_records_its_person_once() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER, THIRD]).await?;
    let mut run = w.start(INCIDENT).await?;
    // Another request of MEMBER's has recorded them, and not yet closed their page.
    run.passed_on_user_ids.push(MEMBER.to_string());
    w.store.upsert_execution_log(run.clone()).await?;
    let (status, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["answers"][0]["passedOn"], true);
    assert_eq!(w.run(&run.id).await?.passed_on_user_ids, [MEMBER]);
    Ok(())
}

async fn a_page_over_with_nothing_still_going_out_is_not_escalated() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    let ended = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(ended.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    // MEMBER's page went through its notifications unanswered.
    let page = w.pages(&run.id).await?.remove(0);
    w.state
        .escalation_engine
        .complete_primary_page_unacknowledged(PROJ, &page.id)
        .await?;
    // The record's screen no longer offers it; its message's link is told it is over.
    let (status, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["answers"][0]["refusal"], "NotPaged");
    let item = w
        .messages(&run.id, MEMBER)
        .await?
        .into_iter()
        .next()
        .ok_or("no message")?;
    let (status, body) = w
        .post(
            &format!("/user-notification-log-timeline/pass-on/{}", item.id),
            Who::Anonymous,
            json!({ "pageToken": w.page_token(&item.id)? }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "executionLogId": run.id,
            "passedOn": false,
            "refusal": "PageOver",
            "sentence": "This page is over: the on-call policy has stopped paging.",
        })
    );
    Ok(())
}

// ============================================================================
// A store whose next claim another worker wins
// ============================================================================

/// The in-memory store, but another worker claims a run's next move just before this one.
#[derive(Debug, Default)]
struct RacedStore {
    inner: InMemoryOnCallStore,
    race_next_claim: AtomicBool,
}

#[async_trait]
impl OnCallStore for RacedStore {
    async fn get_policy(&self, policy_id: &str) -> Result<Option<OnCallPolicyRecord>, DomainError> {
        self.inner.get_policy(policy_id).await
    }
    async fn list_policies(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallPolicyRecord>, DomainError> {
        self.inner.list_policies(project_id).await
    }
    async fn upsert_policy(&self, policy: OnCallPolicyRecord) -> Result<(), DomainError> {
        self.inner.upsert_policy(policy).await
    }
    async fn list_escalation_rules(
        &self,
        policy_id: &str,
    ) -> Result<Vec<EscalationRuleRecord>, DomainError> {
        self.inner.list_escalation_rules(policy_id).await
    }
    async fn upsert_escalation_rule(&self, rule: EscalationRuleRecord) -> Result<(), DomainError> {
        self.inner.upsert_escalation_rule(rule).await
    }
    async fn delete_escalation_rule(
        &self,
        policy_id: &str,
        rule_id: &str,
    ) -> Result<bool, DomainError> {
        self.inner.delete_escalation_rule(policy_id, rule_id).await
    }
    async fn get_schedule(
        &self,
        schedule_id: &str,
    ) -> Result<Option<OnCallScheduleRecord>, DomainError> {
        self.inner.get_schedule(schedule_id).await
    }
    async fn list_schedules(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallScheduleRecord>, DomainError> {
        self.inner.list_schedules(project_id).await
    }
    async fn upsert_schedule(&self, schedule: OnCallScheduleRecord) -> Result<(), DomainError> {
        self.inner.upsert_schedule(schedule).await
    }
    async fn compare_and_save_schedule_layers(
        &self,
        schedule_id: &str,
        expected_version: &str,
        new_layers: Vec<StoredScheduleLayer>,
    ) -> Result<ScheduleLayersState, DomainError> {
        self.inner
            .compare_and_save_schedule_layers(schedule_id, expected_version, new_layers)
            .await
    }
    async fn find_project_member_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<std::collections::HashSet<String>, DomainError> {
        self.inner
            .find_project_member_ids(project_id, user_ids)
            .await
    }
    async fn list_overrides(
        &self,
        project_id: &str,
    ) -> Result<Vec<StoredUserOverride>, DomainError> {
        self.inner.list_overrides(project_id).await
    }
    async fn get_override(
        &self,
        override_id: &str,
    ) -> Result<Option<StoredUserOverride>, DomainError> {
        self.inner.get_override(override_id).await
    }
    async fn upsert_override(&self, ov: StoredUserOverride) -> Result<(), DomainError> {
        self.inner.upsert_override(ov).await
    }
    async fn list_time_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallTimeLogRecord>, DomainError> {
        self.inner.list_time_logs(project_id).await
    }
    async fn upsert_time_log(&self, log: OnCallTimeLogRecord) -> Result<(), DomainError> {
        self.inner.upsert_time_log(log).await
    }
    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError> {
        self.inner.get_team(team_id).await
    }
    async fn list_teams(&self, project_id: &str) -> Result<Vec<TeamRecord>, DomainError> {
        self.inner.list_teams(project_id).await
    }
    async fn upsert_team(&self, team: TeamRecord) -> Result<(), DomainError> {
        self.inner.upsert_team(team).await
    }
    async fn get_user_readiness(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<UserReadinessProfile>, DomainError> {
        self.inner.get_user_readiness(project_id, user_id).await
    }
    async fn list_user_readiness(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserReadinessProfile>, DomainError> {
        self.inner.list_user_readiness(project_id).await
    }
    async fn upsert_user_readiness(
        &self,
        profile: UserReadinessProfile,
    ) -> Result<(), DomainError> {
        self.inner.upsert_user_readiness(profile).await
    }
    async fn get_default_paging_ladder(
        &self,
        project_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError> {
        self.inner.get_default_paging_ladder(project_id).await
    }
    async fn set_default_paging_ladder(
        &self,
        project_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        self.inner
            .set_default_paging_ladder(project_id, steps)
            .await
    }
    async fn get_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError> {
        self.inner.get_user_paging_ladder(project_id, user_id).await
    }
    async fn set_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        self.inner
            .set_user_paging_ladder(project_id, user_id, steps)
            .await
    }
    async fn upsert_on_call_rule(&self, rule: OnCallRuleRecord) -> Result<(), DomainError> {
        self.inner.upsert_on_call_rule(rule).await
    }
    async fn list_on_call_rules(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError> {
        self.inner.list_on_call_rules(project_id, kind).await
    }
    async fn list_on_call_rules_for_policy(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
        policy_id: &str,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError> {
        self.inner
            .list_on_call_rules_for_policy(project_id, kind, policy_id)
            .await
    }
    async fn get_holiday_calendar(
        &self,
        calendar_id: &str,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError> {
        self.inner.get_holiday_calendar(calendar_id).await
    }
    async fn upsert_holiday_calendar(
        &self,
        calendar: HolidayCalendarRecord,
    ) -> Result<(), DomainError> {
        self.inner.upsert_holiday_calendar(calendar).await
    }
    async fn get_last_fire_drill(
        &self,
        project_id: &str,
        monitor_id: &str,
    ) -> Result<Option<FireDrillRecord>, DomainError> {
        self.inner.get_last_fire_drill(project_id, monitor_id).await
    }
    async fn add_fire_drill(&self, drill: FireDrillRecord) -> Result<(), DomainError> {
        self.inner.add_fire_drill(drill).await
    }
    async fn get_execution_log(
        &self,
        execution_log_id: &str,
    ) -> Result<Option<ExecutionLogRecord>, DomainError> {
        self.inner.get_execution_log(execution_log_id).await
    }
    async fn list_execution_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<ExecutionLogRecord>, DomainError> {
        self.inner.list_execution_logs(project_id).await
    }
    async fn upsert_execution_log(&self, log: ExecutionLogRecord) -> Result<(), DomainError> {
        self.inner.upsert_execution_log(log).await
    }
    async fn claim_waiting_execution(
        &self,
        execution_log_id: &str,
        now: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError> {
        self.inner
            .claim_waiting_execution(execution_log_id, now, status_message)
            .await
    }
    async fn claim_escalation_advance(
        &self,
        execution_log_id: &str,
        expected_last_executed_at: Option<DateTime<Utc>>,
        new_last_executed_at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        // Another worker moves the run on first, from the place this one read.
        if self.race_next_claim.swap(false, Ordering::SeqCst) {
            self.inner
                .claim_escalation_advance(
                    execution_log_id,
                    expected_last_executed_at,
                    new_last_executed_at + Duration::milliseconds(1),
                )
                .await?;
        }
        self.inner
            .claim_escalation_advance(
                execution_log_id,
                expected_last_executed_at,
                new_last_executed_at,
            )
            .await
    }
    async fn give_back_escalation_advance(
        &self,
        execution_log_id: &str,
        claimed_at: DateTime<Utc>,
        previous_last_executed_at: Option<DateTime<Utc>>,
    ) -> Result<bool, DomainError> {
        self.inner
            .give_back_escalation_advance(execution_log_id, claimed_at, previous_last_executed_at)
            .await
    }
    async fn add_execution_log_timeline(
        &self,
        row: ExecutionLogTimelineRecord,
    ) -> Result<(), DomainError> {
        self.inner.add_execution_log_timeline(row).await
    }
    async fn list_execution_log_timelines(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<ExecutionLogTimelineRecord>, DomainError> {
        self.inner
            .list_execution_log_timelines(execution_log_id)
            .await
    }
    async fn set_execution_log_timeline_status(
        &self,
        id: &str,
        status: &str,
        status_message: &str,
    ) -> Result<(), DomainError> {
        self.inner
            .set_execution_log_timeline_status(id, status, status_message)
            .await
    }
    async fn get_user_on_call_log(
        &self,
        id: &str,
    ) -> Result<Option<UserOnCallLogRecord>, DomainError> {
        self.inner.get_user_on_call_log(id).await
    }
    async fn list_user_on_call_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserOnCallLogRecord>, DomainError> {
        self.inner.list_user_on_call_logs(project_id).await
    }
    async fn upsert_user_on_call_log(&self, log: UserOnCallLogRecord) -> Result<(), DomainError> {
        self.inner.upsert_user_on_call_log(log).await
    }
    async fn get_user_on_call_log_timeline(
        &self,
        id: &str,
    ) -> Result<Option<UserOnCallLogTimelineRecord>, DomainError> {
        self.inner.get_user_on_call_log_timeline(id).await
    }
    async fn list_user_on_call_log_timelines(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserOnCallLogTimelineRecord>, DomainError> {
        self.inner.list_user_on_call_log_timelines(project_id).await
    }
    async fn upsert_user_on_call_log_timeline(
        &self,
        row: UserOnCallLogTimelineRecord,
    ) -> Result<(), DomainError> {
        self.inner.upsert_user_on_call_log_timeline(row).await
    }
    async fn claim_user_on_call_log_timeline_acknowledge(
        &self,
        id: &str,
        from_statuses: &[&str],
        acknowledged_at: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError> {
        self.inner
            .claim_user_on_call_log_timeline_acknowledge(
                id,
                from_statuses,
                acknowledged_at,
                status_message,
            )
            .await
    }
    async fn transition_user_on_call_log_timelines_status(
        &self,
        user_on_call_log_id: &str,
        from_statuses: &[&str],
        to_status: &str,
        status_message: &str,
    ) -> Result<u64, DomainError> {
        self.inner
            .transition_user_on_call_log_timelines_status(
                user_on_call_log_id,
                from_statuses,
                to_status,
                status_message,
            )
            .await
    }
    async fn resolve_user_display_names(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, String>, DomainError> {
        self.inner
            .resolve_user_display_names(project_id, user_ids)
            .await
    }
}

async fn a_run_another_worker_moved_on_is_left_to_it() -> TestResult {
    let w = world().await?;
    let store = Arc::new(RacedStore::default());
    let dispatcher = Arc::new(RecordingNotificationDispatcher::paging_through(
        store.clone(),
    ));
    let engine = EscalationEngine::new(store.clone(), dispatcher.clone(), w.clock.clone());
    store
        .upsert_policy(OnCallPolicyRecord {
            id: POLICY.to_string(),
            project_id: PROJ.to_string(),
            name: "Checkout".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    for (id, order, user) in [(RULE_1, 1, MEMBER), (RULE_2, 2, THIRD)] {
        store
            .upsert_escalation_rule(EscalationRuleRecord {
                id: id.to_string(),
                project_id: PROJ.to_string(),
                on_call_duty_policy_id: POLICY.to_string(),
                name: format!("Level {order}"),
                order,
                escalate_after_in_minutes: 10,
                user_ids: vec![user.to_string()],
                team_ids: Vec::new(),
                schedule_ids: Vec::new(),
                next_in_rotation_schedule_ids: Vec::new(),
            })
            .await?;
    }
    let (run, _) = engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: POLICY.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INCIDENT.to_string(),
            trigger_title: "Checkout is down".to_string(),
            is_test_page: false,
        })
        .await?;
    w.clock.advance(Duration::minutes(11));

    // Another worker claims the move first: this one leaves the run to it.
    store.race_next_claim.store(true, Ordering::SeqCst);
    let lost = engine.advance_execution(&run.id, None, false).await?;
    assert!(!lost.claimed);
    assert!(lost.paged_user_ids.is_empty());
    assert_eq!(lost.executed_rule_id.as_deref(), Some(RULE_1));
    let stored = store.get_execution_log(&run.id).await?.ok_or("no run")?;
    assert_eq!(
        stored.last_escalation_rule_executed_at,
        Some(t0() + Duration::minutes(11) + Duration::milliseconds(1))
    );
    assert_eq!(dispatcher.sent().len(), 1);
    Ok(())
}

// ============================================================================
// The on-call reads and page links, answering what they cannot find
// ============================================================================

async fn on_duty_lists_only_the_policies_that_page_the_caller() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.store
        .upsert_policy(OnCallPolicyRecord {
            id: "22222222-2222-4222-8222-222222222298".to_string(),
            project_id: PROJ.to_string(),
            name: "Nights".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    let (status, body) = w
        .get(
            "/on-call-duty-policy/current-on-duty-escalation-policies",
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["evaluatedAt"], json!(t0()));
    assert_eq!(
        body["onCallDutyPolicies"],
        json!([{
            "projectId": PROJ,
            "policyId": POLICY,
            "policyName": "Primary",
            "escalationRuleIds": [RULE_1],
        }])
    );
    assert_eq!(
        body["escalationRulesByUser"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(
        body["escalationRulesByUser"][0]["onCallDutyPolicy"]["_id"],
        POLICY
    );
    assert_eq!(
        body["escalationRulesByUser"][0]["onCallDutyPolicy"]["name"],
        "Primary"
    );
    assert!(body["escalationRulesByTeam"].is_array());
    assert!(body["escalationRulesBySchedule"].is_array());
    Ok(())
}

async fn readiness_reads_list_whom_they_find_in_order() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.store
        .upsert_team(TeamRecord {
            id: TEAM.to_string(),
            project_id: PROJ.to_string(),
            name: "Payments".to_string(),
            member_user_ids: vec![THIRD.to_string()],
            created_at: t0(),
        })
        .await?;
    w.schedule(&[ADMIN]).await?;
    level_of(
        &w,
        RULE_1,
        1,
        &[MEMBER],
        &[TEAM, MISSING],
        &[SCHEDULE, MISSING],
        &[],
    )
    .await?;
    for user in [THIRD, MEMBER, ADMIN] {
        w.readiness(user).await?;
    }
    let ids = |body: &Value| -> Vec<String> {
        body["users"]
            .as_array()
            .map(|users| {
                users
                    .iter()
                    .map(|u| u["userId"].as_str().unwrap_or_default().to_string())
                    .collect()
            })
            .unwrap_or_default()
    };
    let (status, body) = w
        .get(&format!("/on-call-readiness/policy/{POLICY}"), Who::Admin)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), [ADMIN, MEMBER, THIRD]);
    assert_eq!(body["totalCount"], 3);
    assert_eq!(body["notReachableCount"], 0);
    assert_eq!(
        body["readyCount"].as_u64().unwrap_or(0)
            + body["partiallyReadyCount"].as_u64().unwrap_or(0),
        3
    );
    assert_eq!(body["isFallbackEnabled"], true);
    assert_eq!(body["isTruncated"], false);
    assert_eq!(body["hasMore"], false);
    assert_eq!(body["limit"], 100);
    assert_eq!(body["skip"], 0);
    assert!(matches!(
        body["users"][0]["status"].as_str(),
        Some("Ready" | "PartiallyReady")
    ));
    assert_eq!(body["users"][0]["reachedVia"], json!(["Schedule"]));
    assert_eq!(body["users"][1]["reachedVia"], json!(["Direct"]));
    assert_eq!(body["users"][2]["reachedVia"], json!(["Team"]));
    assert_eq!(body["users"][2]["teams"][0]["name"], "Payments");
    let (status, body) = w.get("/on-call-readiness/project", Who::Admin).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), [ADMIN, MEMBER, THIRD]);
    assert_eq!(body["totalCount"], 3);

    let (status, body) = w
        .get(&format!("/on-call-readiness/policy/{MISSING}"), Who::Admin)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message_of(&body), "On-call duty policy not found.");
    let (status, body) = w
        .get(&format!("/on-call-readiness/user/{VIEWER}"), Who::Admin)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "User is not a member of this project");
    Ok(())
}

async fn a_setup_reminder_goes_to_a_person_with_a_profile_once_its_wait_is_over() -> TestResult {
    let w = world().await?;
    let uri = "/on-call-readiness/send-setup-reminder";
    let (status, body) = w.post(uri, Who::Admin, json!({ "userId": MEMBER })).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message_of(&body), "User readiness profile not found.");

    w.readiness(MEMBER).await?;
    let (status, body) = w.post(uri, Who::Admin, json!({ "userId": MEMBER })).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The claim is kept in the cache every replica shares, under Node's key.
    let cache = w
        .state
        .cache_backend()
        .ok_or("the state has the shared cache")?;
    let claim = format!("oncall-setup-reminder-{PROJ}:{MEMBER}");
    assert!(cache.get(&claim).await?.is_some(), "{claim} is claimed");
    let (status, _) = w.post(uri, Who::Admin, json!({ "userId": MEMBER })).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    // Still throttled after 1h (Node uses a 24-hour quiet window).
    w.clock.advance(Duration::hours(1));
    let (status, _) = w.post(uri, Who::Admin, json!({ "userId": MEMBER })).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    // Allowed again once 24 hours have passed, when the shared cache has let the claim
    // expire. Its expiry runs on real time, not on this test's clock, so the test lets
    // it go.
    w.clock.advance(Duration::hours(23));
    cache.delete(&claim).await?;
    let (status, body) = w.post(uri, Who::Admin, json!({ "userId": MEMBER })).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "sent": true, "userId": MEMBER, "sentAt": t0() + Duration::hours(24) })
    );
    Ok(())
}

// The recording dispatcher's own contract, which needs no database: a page is written
// before it is handed over, so one handed over unwritten is a fault it names.
#[tokio::test]
async fn a_page_handed_over_before_it_is_written_is_refused() -> TestResult {
    let store: Arc<dyn OnCallStore> = Arc::new(InMemoryOnCallStore::new());
    let pager = RecordingNotificationDispatcher::paging_through(store);
    match pager
        .dispatch_page(PROJ, "run", MEMBER, "On-Call Page")
        .await
    {
        Err(DomainError::Internal(message)) => assert_eq!(message, PAGE_NOT_WRITTEN_MESSAGE),
        other => return Err(format!("{other:?}").into()),
    }
    Ok(())
}

async fn a_setup_reminder_that_cannot_be_sent_says_so_in_nodes_words() -> TestResult {
    let w = world_that_cannot_page().await?;
    w.readiness(MEMBER).await?;
    let uri = "/on-call-readiness/send-setup-reminder";
    let (status, body) = w.post(uri, Who::Admin, json!({ "userId": MEMBER })).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(
        message_of(&body),
        "We could not send this reminder. Nothing was delivered - try again, and check the notification settings for this install if it keeps failing."
    );
    // Nothing was sent, so nothing holds the next one back (`releaseReminderWindow`).
    let (status, _) = w.post(uri, Who::Admin, json!({ "userId": MEMBER })).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    Ok(())
}

async fn previews_read_who_a_page_or_drill_would_reach() -> TestResult {
    let w = world().await?;
    w.readiness(MEMBER).await?;
    // Without a person named, a preview is of the caller.
    let (status, body) = w
        .post("/on-call-test-page/preview", Who::Member, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "person");
    assert_eq!(body["userId"], MEMBER);
    assert_eq!(body["methods"][0]["methodType"], "Push");

    // A drill's preview names each policy of the project it can read, and its first level.
    w.policy(0).await?;
    w.foreign_policy().await?;
    let empty = "22222222-2222-4222-8222-222222222297";
    w.store
        .upsert_policy(OnCallPolicyRecord {
            id: empty.to_string(),
            project_id: PROJ.to_string(),
            name: "Empty".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.drill_monitor(&[POLICY, FOREIGN_POLICY, empty, MISSING])
        .await?;
    let (status, body) = w
        .post(
            "/on-call-test-page/fire-drill/preview",
            Who::Admin,
            json!({
                "monitorId": MONITOR,
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["monitorId"], MONITOR);
    assert_eq!(body["monitorName"], "Checkout API");
    assert_eq!(body["eventKey"], DRILL_KEY);
    assert!(body["cost"]["isPaid"].is_boolean());
    let policies = body["policies"].as_array().ok_or("policies array")?;
    assert_eq!(policies.len(), 4);
    assert_eq!(policies[0]["policyId"], POLICY);
    assert_eq!(policies[0]["policyName"], "Primary");
    assert_eq!(policies[0]["mayTest"], true);
    assert_eq!(policies[0]["firstLevelUserIds"], json!([MEMBER]));
    assert_eq!(policies[0]["walkLevels"], json!([]));
    assert_eq!(policies[0]["preview"]["kind"], "Policy");
    assert_eq!(policies[0]["preview"]["people"][0]["userId"], MEMBER);
    assert_eq!(
        policies[1],
        json!({ "policyId": FOREIGN_POLICY, "policyName": "", "mayTest": false })
    );
    assert_eq!(policies[2]["policyId"], empty);
    assert_eq!(policies[2]["policyName"], "Empty");
    assert_eq!(policies[2]["mayTest"], true);
    assert_eq!(policies[2]["firstLevelUserIds"], json!([]));
    assert_eq!(policies[2]["walkLevels"], json!([]));
    assert_eq!(policies[2]["preview"]["levelCount"], 0);
    assert_eq!(
        policies[3],
        json!({ "policyId": MISSING, "policyName": "", "mayTest": false })
    );
    Ok(())
}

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

/// A key pressed on the call that pages a person acknowledges the page once the callback is
/// checked as Twilio's and its keypad token as the call's, as Node checks both (#13872).
async fn a_key_press_acknowledges_a_page_only_when_twilio_signed_it() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    let member = first_message(&w, &run.id, MEMBER).await?;
    let query = format!("token={}", w.call_token(&member.id, true, None)?);
    let forbidden = (
        StatusCode::FORBIDDEN,
        "text/html; charset=utf-8".to_string(),
        "Forbidden".to_string(),
    );

    // Signed by an account that is neither the project's nor the server's; not signed; signed
    // with another auth token than the account's: refused, and nothing changes.
    assert_eq!(
        w.press(&member.id, &query, &["1"], Some(TWILIO_TOKEN))
            .await?,
        forbidden
    );
    w.twilio();
    for auth_token in [None, Some("another-auth-token")] {
        assert_eq!(
            w.press(&member.id, &query, &["1"], auth_token).await?,
            forbidden
        );
    }
    // The first refusal was logged as the operator's notice; those since are counted for the
    // next one.
    assert_eq!(
        w.state
            .twilio_callback_refusals
            .unlogged_count(KEYPAD_CALLBACK),
        2
    );
    assert!(w.run(&run.id).await?.acknowledged_at.is_none());
    let unchanged = first_message(&w, &run.id, MEMBER).await?;
    assert_eq!(unchanged.status, member.status);
    assert!(unchanged.acknowledged_at.is_none());

    // Signed: the page is acknowledged, and the call says what its key 1 says.
    w.clock.advance(Duration::minutes(1));
    assert_eq!(
        call_says(&w, &member.id, &query, &["1"]).await?,
        said("Thank you for acknowledging. Good bye.", None)
    );
    let acknowledged = first_message(&w, &run.id, MEMBER).await?;
    assert_eq!(acknowledged.status, "Acknowledged");
    assert_eq!(acknowledged.status_message, "Notification Acknowledged");
    assert_eq!(
        acknowledged.acknowledged_at,
        Some(t0() + Duration::minutes(1))
    );
    let taken = w.run(&run.id).await?;
    assert_eq!(taken.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    assert_eq!(taken.acknowledged_by_user_id.as_deref(), Some(MEMBER));
    // Pressed again, it is acknowledged still: said again.
    assert_eq!(
        call_says(&w, &member.id, &query, &["1"]).await?,
        said("Thank you for acknowledging. Good bye.", None)
    );
    // And 2 escalates nothing now that somebody took it.
    assert_eq!(
        call_says(&w, &member.id, &query, &["2"]).await?,
        said(
            "This incident is already acknowledged, so there is nothing to escalate. Good bye.",
            None
        )
    );

    // A notification that cannot be acknowledged - skipped - is not said to be.
    let mut skipped = first_message(&w, &run.id, MEMBER).await?;
    skipped.id = Uuid::new_v4().to_string();
    skipped.status = "Skipped".to_string();
    skipped.acknowledged_at = None;
    w.store
        .upsert_user_on_call_log_timeline(skipped.clone())
        .await?;
    let query = format!("token={}", w.call_token(&skipped.id, true, None)?);
    assert_eq!(
        call_says(&w, &skipped.id, &query, &["1"]).await?,
        said(
            "This page could not be acknowledged just now. Please acknowledge it from the dashboard. Good bye.",
            None
        )
    );
    let still_skipped = w
        .store
        .get_user_on_call_log_timeline(&skipped.id)
        .await?
        .ok_or("no message")?;
    assert_eq!(still_skipped.status, "Skipped");
    Ok(())
}

/// The keypad token must be the call's: signed for this notification, or - for a call placed
/// before keypad tokens named one - carried with the notification's page token.
async fn a_key_press_is_refused_with_a_keypad_token_of_another_call() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER, THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    let member = first_message(&w, &run.id, MEMBER).await?;
    let third = first_message(&w, &run.id, THIRD).await?;
    w.twilio();
    let key = w.state.token_signing_key().ok_or("no signing key")?;
    let forbidden = (
        StatusCode::FORBIDDEN,
        "text/html; charset=utf-8".to_string(),
        "Forbidden".to_string(),
    );

    // Signed for THIRD's notification, pressed on MEMBER's.
    let query = format!("token={}", w.call_token(&third.id, true, None)?);
    assert_eq!(
        w.press(&member.id, &query, &["1"], Some(TWILIO_TOKEN))
            .await?,
        forbidden
    );
    // Not a keypad token: a page link's.
    let query = format!("token={}", w.page_token(&member.id)?);
    assert_eq!(
        w.press(&member.id, &query, &["1"], Some(TWILIO_TOKEN))
            .await?,
        forbidden
    );
    // A call placed before: its token names no notification, so the page token must.
    let earlier = ou_crypto::sign_hs256_jwt(
        &json!({
            "1": { "sayMessage": "Thank you. Good bye." },
            "default": { "sayMessage": "Invalid input. Good bye." },
            "iat": t0().timestamp(),
            "exp": (t0() + Duration::days(1)).timestamp(),
        }),
        key,
    )?;
    assert_eq!(
        w.press(
            &member.id,
            &format!("token={earlier}"),
            &["1"],
            Some(TWILIO_TOKEN)
        )
        .await?,
        forbidden
    );
    let third_page_token = w.page_token(&third.id)?;
    assert_eq!(
        w.press(
            &member.id,
            &format!("token={earlier}&pageToken={third_page_token}"),
            &["1"],
            Some(TWILIO_TOKEN)
        )
        .await?,
        forbidden
    );
    assert!(w.run(&run.id).await?.acknowledged_at.is_none());
    let page_token = w.page_token(&member.id)?;
    assert_eq!(
        call_says(
            &w,
            &member.id,
            &format!("token={earlier}&pageToken={page_token}"),
            &["1"]
        )
        .await?,
        said("Thank you. Good bye.", None)
    );
    assert!(w.run(&run.id).await?.acknowledged_at.is_some());
    Ok(())
}

/// A key the call did not offer is answered as Node answers it: the call says so and asks
/// again, twice, then says what it said it would (#10949).
async fn a_wrong_key_is_asked_again_twice_then_answered() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    let member = first_message(&w, &run.id, MEMBER).await?;
    w.twilio();
    let token = w.call_token(&member.id, true, None)?;
    let ask_again = |base: &str, wrong_keys: u32| {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Response><Gather input=\"dtmf\" numDigits=\"1\" timeout=\"7\" action=\"{base}/api/user-notification-log-timeline/call/gather-input/{}?token={token}&amp;wrongKeys={wrong_keys}\" method=\"POST\" finishOnKey=\"\"><Say>That key does nothing.</Say><Say>Press 1 to acknowledge, or 2 to escalate.</Say></Gather><Say>You did not press a key. Good bye.</Say><Hangup/></Response>",
            member.id
        )
    };

    // On a server whose address is not set, the call posts the next key to localhost.
    assert_eq!(
        call_says(&w, &member.id, &format!("token={token}"), &["5"]).await?,
        ask_again("http://localhost", 1)
    );
    w.state
        .set_public_base_url(" https://oneuptime.example.com/ ");
    assert_eq!(
        w.state.public_base_url().as_deref(),
        Some("https://oneuptime.example.com")
    );
    assert_eq!(
        call_says(
            &w,
            &member.id,
            &format!("token={token}&wrongKeys=1"),
            &["*"]
        )
        .await?,
        ask_again("https://oneuptime.example.com", 2)
    );
    // Asked twice: the call's own answer to any other key.
    assert_eq!(
        call_says(
            &w,
            &member.id,
            &format!("token={token}&wrongKeys=2"),
            &["5"]
        )
        .await?,
        said("Invalid input. Good bye.", None)
    );
    // Two keys at once are no key the call offered.
    assert_eq!(
        call_says(
            &w,
            &member.id,
            &format!("token={token}&wrongKeys=2"),
            &["1", "1"]
        )
        .await?,
        said("Invalid input. Good bye.", None)
    );
    // A key the call offered is answered as it said.
    assert_eq!(
        call_says(&w, &member.id, &format!("token={token}"), &["#"]).await?,
        said("Hash.", None)
    );
    // A call with no prompt to say again ends on the first wrong key.
    let without_prompt = w.call_token(&member.id, false, None)?;
    assert_eq!(
        call_says(&w, &member.id, &format!("token={without_prompt}"), &["5"]).await?,
        said("Invalid input. Good bye.", None)
    );
    // In the call's voice, in its language.
    let in_german = w.call_token(&member.id, true, Some("Polly.Vicki-Neural"))?;
    let asked = call_says(&w, &member.id, &format!("token={in_german}"), &["5"]).await?;
    assert!(asked.contains(
        "<Say voice=\"Polly.Vicki-Neural\" language=\"de-DE\">Diese Taste hat keine Funktion.</Say>"
    ));
    assert!(asked.contains("&amp;wrongKeys=1\""));
    // None of it acknowledged or escalated anything.
    let still = w.run(&run.id).await?;
    assert!(still.acknowledged_at.is_none());
    assert_eq!(
        still.last_executed_escalation_rule_id.as_deref(),
        Some(RULE_1)
    );
    w.state.set_public_base_url("  ");
    assert_eq!(w.state.public_base_url(), None);
    Ok(())
}

/// Key 2 escalates the page from the call, and the call says what came of it in the words
/// Node's call says, about the record the page is for.
async fn a_key_press_of_2_escalates_the_page_from_the_call() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: THIRD.to_string(),
            project_id: PROJ.to_string(),
            user_name: "Sam Lee".to_string(),
            user_email: "sam@example.com".to_string(),
            user_profile_picture_id: None,
            timezone: Some("UTC".to_string()),
            methods: Vec::new(),
            coverage: Vec::new(),
            team_ids: Vec::new(),
            last_setup_reminder_sent_at: None,
        })
        .await?;
    w.twilio();
    let kinds = [
        (TriggeredRecordKind::Incident, "incident"),
        (TriggeredRecordKind::Alert, "alert"),
        (TriggeredRecordKind::IncidentEpisode, "incident episode"),
        (TriggeredRecordKind::AlertEpisode, "alert episode"),
    ];
    for (kind, noun) in kinds {
        let (run, _) = w
            .state
            .escalation_engine
            .start_execution(StartExecutionRequest {
                project_id: PROJ.to_string(),
                on_call_duty_policy_id: POLICY.to_string(),
                record_kind: kind,
                record_id: Uuid::new_v4().to_string(),
                trigger_title: "Checkout is down".to_string(),
                is_test_page: false,
            })
            .await?;
        let member = first_message(&w, &run.id, MEMBER).await?;
        let query = format!("token={}", w.call_token(&member.id, true, None)?);
        assert_eq!(
            call_says(&w, &member.id, &query, &["2"]).await?,
            said(
                &format!(
                    "You escalated this {noun}. The policy is now paging Level 2 of 2: Sam Lee. Good bye."
                ),
                None
            )
        );
        assert_eq!(
            w.run(&run.id)
                .await?
                .last_executed_escalation_rule_id
                .as_deref(),
            Some(RULE_2)
        );
        // Pressed again: escalated already.
        assert_eq!(
            call_says(&w, &member.id, &query, &["2"]).await?,
            said(
                "You escalated it already, so you will not be paged again for it. Good bye.",
                None
            )
        );
    }

    // In German, for a call that speaks it.
    let run = w.start(INCIDENT).await?;
    let member = first_message(&w, &run.id, MEMBER).await?;
    let query = format!(
        "token={}",
        w.call_token(&member.id, true, Some("Polly.Vicki-Neural"))?
    );
    assert_eq!(
        call_says(&w, &member.id, &query, &["2"]).await?,
        said(
            "Sie haben diesen Vorfall eskaliert. Die Richtlinie alarmiert jetzt Stufe 2 von 2: Sam Lee. Auf Wiederhören.",
            Some(("Polly.Vicki-Neural", "de-DE"))
        )
    );

    // A test page is acknowledged, never escalated.
    let (_, message) = w.test_page_to(MEMBER).await?;
    let query = format!("token={}", w.call_token(&message, true, None)?);
    assert_eq!(
        call_says(&w, &message, &query, &["2"]).await?,
        said(
            "This page is over: the on-call policy has stopped paging. Good bye.",
            None
        )
    );

    // A notification whose run is gone: nobody is paged about it.
    let mut orphan = first_message(&w, &run.id, MEMBER).await?;
    orphan.id = Uuid::new_v4().to_string();
    orphan.execution_log_id = Uuid::new_v4().to_string();
    w.store
        .upsert_user_on_call_log_timeline(orphan.clone())
        .await?;
    let query = format!("token={}", w.call_token(&orphan.id, true, None)?);
    assert_eq!(
        call_says(&w, &orphan.id, &query, &["2"]).await?,
        said(
            "You are not being paged about this right now. Good bye.",
            None
        )
    );
    Ok(())
}

async fn page_links_answer_an_unknown_item_and_pass_on_by_keypad_or_button() -> TestResult {
    let w = world().await?;
    for (method, uri, expects_html) in [
        (
            Method::GET,
            format!("/user-notification-log-timeline/acknowledge-page/{MISSING}"),
            true,
        ),
        (
            Method::POST,
            format!("/user-notification-log-timeline/acknowledge/{MISSING}"),
            false,
        ),
        (
            Method::GET,
            format!("/user-notification-log-timeline/pass-on-page/{MISSING}"),
            true,
        ),
        (
            Method::POST,
            format!("/user-notification-log-timeline/pass-on/{MISSING}"),
            false,
        ),
    ] {
        let (status, body) = w
            .send(method, &uri, Who::Anonymous, Some(json!({})))
            .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        if expects_html {
            let html = body.as_str().ok_or("expected refusal HTML")?;
            assert!(html.contains("This page is not available"), "{html}");
        } else {
            assert_eq!(message_of(&body), "Notification timeline item not found.");
        }
    }

    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.rule(RULE_3, 3, 10, &[ADMIN]).await?;
    let run = w.start(INCIDENT).await?;
    let item = |user: &'static str| {
        let w = &w;
        let run_id = run.id.clone();
        async move {
            w.messages(&run_id, user)
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| Box::<dyn std::error::Error>::from("no message"))
        }
    };
    let member = item(MEMBER).await?;

    // A key press needs a key and the call's token, signed by this server; then a
    // notification that is there.
    let call_token = ou_crypto::sign_hs256_jwt(
        &json!({
            "purpose": "on-call-keypad",
            "notification": member.id,
            "exp": (t0() + Duration::days(1)).timestamp(),
        }),
        "enc-secret",
    )?;
    let expired_call_token = ou_crypto::sign_hs256_jwt(
        &json!({ "notification": member.id, "exp": t0().timestamp() }),
        "enc-secret",
    )?;
    let early_call_token = ou_crypto::sign_hs256_jwt(
        &json!({ "notification": member.id, "nbf": (t0() + Duration::hours(1)).timestamp() }),
        "enc-secret",
    )?;
    let keypad = |id: &str, token: Option<&str>| match token {
        Some(token) => {
            format!("/user-notification-log-timeline/call/gather-input/{id}?token={token}")
        }
        None => format!("/user-notification-log-timeline/call/gather-input/{id}"),
    };
    let not_available = "This page is not available: it was removed, or the link is not right. Use the link in the newest message you were paged with, or open OneUptime to see what is paging you.";
    for (uri, body, refusal) in [
        (
            keypad(&member.id, Some(&call_token)),
            "Digits=".to_string(),
            "Invalid input",
        ),
        (
            keypad(&member.id, Some(&call_token)),
            "Other=2".to_string(),
            "Invalid input",
        ),
        (
            keypad(&member.id, None),
            "Digits=2".to_string(),
            "Invalid token",
        ),
        (
            keypad(&member.id, Some("not-a-token")),
            "Digits=2".to_string(),
            "Invalid token",
        ),
        (
            keypad(&member.id, Some(&expired_call_token)),
            "Digits=2".to_string(),
            "Invalid token",
        ),
        (
            keypad(&member.id, Some(&early_call_token)),
            "Digits=2".to_string(),
            "Invalid token",
        ),
        (
            keypad(MISSING, Some(&call_token)),
            "Digits=2".to_string(),
            not_available,
        ),
        (
            keypad("not-an-id", Some(&call_token)),
            "Digits=2".to_string(),
            not_available,
        ),
    ] {
        let (status, body) = w.post_form(&uri, body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(message_of(&body), refusal, "{uri}");
    }
    // A JSON body is read as Express reads it: a key that is no text is no key.
    let (status, body) = w
        .post(
            &keypad(&member.id, Some(&call_token)),
            Who::Anonymous,
            json!({ "Digits": 2 }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "Invalid input");

    // A key press Twilio did not sign is refused, as Node refuses one: pressing 2 escalates
    // nothing, and 1 acknowledges nothing.
    let (status, body) = w
        .post_form(
            &keypad(&member.id, Some(&call_token)),
            "Digits=2&Digits=1".to_string(),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, json!("Forbidden"));
    let (status, _) = w
        .post(
            &keypad(&member.id, Some(&call_token)),
            Who::Anonymous,
            json!({ "Digits": "1" }),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let still = w.run(&run.id).await?;
    assert_eq!(
        still.last_executed_escalation_rule_id.as_deref(),
        Some(RULE_1)
    );
    assert!(still.acknowledged_at.is_none());

    // The escalate page shows the button that escalates, the link's token carried on.
    let token = w.page_token(&member.id)?;
    let (status, page) = w
        .get(
            &format!(
                "/user-notification-log-timeline/pass-on-page/{}?pageToken={token}",
                member.id
            ),
            Who::Anonymous,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(page.as_str().ok_or("not a page")?.contains(&format!(
        "<form method=\"POST\" action=\"/api/user-notification-log-timeline/pass-on/{}\"",
        member.id
    )));
    // Without it, the page draws no button and the press escalates nothing.
    let (status, page) = w
        .get(
            &format!("/user-notification-log-timeline/pass-on-page/{}", member.id),
            Who::Anonymous,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let page = page.as_str().ok_or("not a page")?;
    assert!(!page.contains("<form"));
    assert!(
        page.contains("This link cannot escalate the page: it is not valid, or it has expired.")
    );
    let pass_on = format!("/user-notification-log-timeline/pass-on/{}", member.id);
    let (status, body) = w
        .post(
            &pass_on,
            Who::Anonymous,
            json!({ "targetEscalationRuleId": RULE_3 }),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        message_of(&body),
        "This link cannot escalate the page: it is not valid, or it has expired. Use the link in the newest message you were paged with."
    );
    assert_eq!(
        w.run(&run.id)
            .await?
            .last_executed_escalation_rule_id
            .as_deref(),
        Some(RULE_1)
    );

    // The button escalates with the page's token: posted as its form, to the next level,
    // returning a branded HTML confirmation page.
    let (status, body) = w.post_form(&pass_on, format!("pageToken={token}")).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body_html = body.as_str().ok_or("expected HTML confirmation")?;
    assert!(body_html.contains("Escalated"), "{body_html}");
    assert_eq!(
        w.run(&run.id)
            .await?
            .last_executed_escalation_rule_id
            .as_deref(),
        Some(RULE_2)
    );

    // Sent as JSON, to the level it names.
    let third = item(THIRD).await?;
    let (status, body) = w
        .post(
            &format!("/user-notification-log-timeline/pass-on/{}", third.id),
            Who::Anonymous,
            json!({ "pageToken": w.page_token(&third.id)?, "targetEscalationRuleId": RULE_3 }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["passedOn"], true);
    assert_eq!(body["advance"]["executedRuleId"], RULE_3);
    Ok(())
}

async fn a_ladder_applies_the_project_s_default_and_needs_a_step() -> TestResult {
    let w = world().await?;
    w.people.add_methods(PROJ, MEMBER, &["Call"]).await?;
    w.people.add_methods(PROJ, ADMIN, &["Email"]).await?;
    w.readiness(MEMBER).await?;
    w.readiness(THIRD).await?;
    // Seed caller's own ladder to verify apply-default NEVER overwrites the admin's own rules!
    let admin_own = vec![PagingLadderStep {
        start_after_minutes: 0,
        method_type: "Email".to_string(),
        method_id: None,
    }];
    w.store
        .set_user_paging_ladder(PROJ, ADMIN, admin_own.clone())
        .await?;

    // Non-admin member cannot apply default ladder to members (422).
    let (status, _) = w
        .post(
            "/paging-ladder/apply-default",
            Who::Member,
            json!({ "userIds": [MEMBER] }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Missing default ladder refuses cleanly without touching caller's rules.
    let (status, _) = w
        .post(
            "/paging-ladder/apply-default",
            Who::Admin,
            json!({ "userIds": [MEMBER] }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        w.store.get_user_paging_ladder(PROJ, ADMIN).await?,
        admin_own
    );

    let steps = vec![PagingLadderStep {
        start_after_minutes: 0,
        method_type: "Call".to_string(),
        method_id: None,
    }];
    w.store
        .set_default_paging_ladder(PROJ, steps.clone())
        .await?;
    // Update MEMBER's readiness profile with a verified Call method and THIRD with Email only.
    if let Some(mut p) = w.store.get_user_readiness(PROJ, MEMBER).await? {
        p.methods
            .push(ou_domain_incidents::state::ReadinessMethodRecord {
                method_id: "77777777-7777-4777-8777-777777777701".to_string(),
                method_type: "Call".to_string(),
                masked_identifier: "+1***1234".to_string(),
                is_verified: true,
                is_added_by_admin: false,
                is_usable_unverified: false,
                is_undelivered: false,
            });
        w.store.upsert_user_readiness(p).await?;
    }
    let (status, body) = w
        .post(
            "/paging-ladder/apply-default",
            Who::Admin,
            json!({ "userIds": [MEMBER, THIRD] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"][0]["userId"], MEMBER);
    assert_eq!(body["results"][0]["outcome"], "Applied");
    assert_eq!(body["results"][1]["userId"], THIRD);
    assert_eq!(body["results"][1]["outcome"], "Skipped");
    assert_eq!(
        w.store.get_user_paging_ladder(PROJ, ADMIN).await?,
        admin_own
    );

    let (status, body) = w
        .post("/paging-ladder/apply", Who::Member, json!({ "steps": [] }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        "Paging ladder must include at least one step."
    );
    Ok(())
}

/// A server still on a shipped `ENCRYPTION_SECRET` takes no token signed with it - anybody can
/// sign with a key this repository ships - but signs and checks with the installation's own
/// key once the composing binary passes it (`TokenSigningKey`, `InstanceTokenSigningKey`): the
/// links and the call keypad of its pages answer.
async fn a_server_on_a_shipped_secret_signs_its_pages_with_its_own_key() -> TestResult {
    let shipped = "please-change-this-to-random-value";
    let w = world_on(shipped).await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    let item = first_message(&w, &run.id, MEMBER).await?;
    let uri = format!("/user-notification-log-timeline/acknowledge/{}", item.id);
    let signed_with_shipped = sign_page_link_token(shipped, &item.id, t0()).ok_or("not signed")?;
    assert!(is_valid_page_link_token(
        Some(&signed_with_shipped),
        &item.id,
        Some(shipped),
        t0()
    ));

    // With no key of its own yet, it takes no token.
    assert_eq!(w.state.token_signing_key(), None);
    let (status, _) = w
        .post_form(&uri, format!("pageToken={signed_with_shipped}"))
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The installation's own key, set once as the server starts.
    let own_key = "a1".repeat(32);
    w.state.set_token_signing_key(own_key.clone())?;
    assert_eq!(w.state.token_signing_key(), Some(own_key.as_str()));
    assert_eq!(
        w.state.set_token_signing_key("b2".repeat(32)),
        Err(DomainError::Conflict(
            "This server's token signing key is set once, as it starts.".to_string()
        ))
    );
    assert_eq!(w.state.token_signing_key(), Some(own_key.as_str()));

    // A token signed with the shipped secret is still refused; one signed with its own key
    // acknowledges - from the call's keypad too.
    let (status, _) = w
        .post_form(&uri, format!("pageToken={signed_with_shipped}"))
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, page) = w
        .get(
            &format!("{uri}?pageToken={}", w.page_token(&item.id)?),
            Who::Anonymous,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        page.as_str().unwrap_or_default().contains("<form"),
        "{page}"
    );
    w.twilio();
    let query = format!("token={}", w.call_token(&item.id, false, None)?);
    let (status, _, said) = w
        .press(&item.id, &query, &["1"], Some(TWILIO_TOKEN))
        .await?;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(
        w.run(&run.id).await?.acknowledged_by_user_id.as_deref(),
        Some(MEMBER)
    );
    Ok(())
}

async fn a_shipped_placeholder_passed_as_the_key_signs_nothing() -> TestResult {
    let placeholder = world_on("please-change-this-to-random-value").await?;
    placeholder.state.set_token_signing_key("secret")?;
    assert_eq!(placeholder.state.token_signing_key(), None);
    Ok(())
}

/// The schedule reads take what reading a schedule's layers and their people takes: a member
/// who may read incidents but nothing on-call reads neither the layers nor the timeline
/// (`ScheduleLayersSave.read` with the caller's props, `assertCanReadTable`).
async fn reading_a_schedule_s_layers_takes_the_permission_to_read_them() -> TestResult {
    let w = world().await?;
    w.schedule(&[MEMBER]).await?;
    let (status, body) = w
        .get(
            &format!("/on-call-duty-policy-schedule/{SCHEDULE}/layers"),
            Who::Responder,
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        message_of(&body),
        "You do not have permission to read on-call schedules. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, On-Call Admin, On-Call Member, On-Call Viewer, Read On-Call Schedule."
    );
    let timeline = "/on-call-schedule-timeline?from=2026-06-01T00:00:00Z&to=2026-06-02T00:00:00Z";
    let (status, body) = w.get(timeline, Who::Responder).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        message_of(&body),
        "You do not have permission to read this project's on-call schedule layers."
    );
    for who in [Who::Viewer, Who::OnCallAdmin] {
        assert_eq!(
            w.get(
                &format!("/on-call-duty-policy-schedule/{SCHEDULE}/layers"),
                who
            )
            .await?
            .0,
            StatusCode::OK
        );
        assert_eq!(w.get(timeline, who).await?.0, StatusCode::OK);
    }
    Ok(())
}

/// The timeline serves the window `ScheduleTimelineUtil.clampWindow` serves: at most 45 days,
/// from 180 days back to 365 ahead, and the one day at the edge for a window wholly outside;
/// `to` defaults to `from + 7d`, repeated query params take the first value, and a window at
/// the end of time is read without panicking.
async fn the_timeline_serves_a_window_it_can_read() -> TestResult {
    let w = world().await?;
    w.schedule(&[MEMBER]).await?;
    let at = |time: DateTime<Utc>| time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let served = |from: &str, to: &str| {
        let w = &w;
        let uri = format!("/on-call-schedule-timeline?from={from}&to={to}");
        async move {
            let (status, body) = w.get(&uri, Who::Member).await?;
            assert_eq!(status, StatusCode::OK, "{body}");
            Ok::<_, Box<dyn std::error::Error>>((body["from"].clone(), body["to"].clone()))
        }
    };
    let day = |days: i64| t0() + Duration::days(days);

    assert_eq!(
        served(&at(day(0)), &at(day(60))).await?,
        (json!(iso_ms(day(0))), json!(iso_ms(day(45))))
    );
    assert_eq!(
        served(&at(day(-400)), &at(day(-300))).await?,
        (json!(iso_ms(day(-180))), json!(iso_ms(day(-179))))
    );
    assert_eq!(
        served(&at(day(1000)), &at(day(1001))).await?,
        (json!(iso_ms(day(364))), json!(iso_ms(day(365))))
    );
    assert_eq!(
        served(&at(day(-200)), &at(day(-170))).await?,
        (json!(iso_ms(day(-180))), json!(iso_ms(day(-170))))
    );
    // Omitted or empty `to` defaults to `from + 7 days`.
    for suffix in ["", "&to="] {
        let (status, body) = w
            .get(
                &format!("/on-call-schedule-timeline?from={}{suffix}", at(day(0))),
                Who::Member,
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            (body["from"].clone(), body["to"].clone()),
            (json!(iso_ms(day(0))), json!(iso_ms(day(7))))
        );
    }
    // Repeated `from` takes the first value.
    let (status, body) = w
        .get(
            &format!(
                "/on-call-schedule-timeline?from={}&from=2020-01-01T00:00:00Z&to={}",
                at(day(0)),
                at(day(2))
            ),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["from"], json!(iso_ms(day(0))));
    // The last days chrono holds: served as the far edge, and nothing panics.
    assert_eq!(
        served("%2B262142-12-30T00:00:00Z", "%2B262142-12-31T00:00:00Z").await?,
        (json!(iso_ms(day(364))), json!(iso_ms(day(365))))
    );
    Ok(())
}

/// A save of a schedule's layers changes their order and who takes turns in them, as Node's
/// does - never what a layer is: a layer the schedule does not have is refused, and a name,
/// rotation or holiday calendar sent with one is not read.
async fn saving_layers_keeps_what_each_layer_is() -> TestResult {
    let w = world().await?;
    let schedule = w.schedule(&[ADMIN, MEMBER]).await?;
    let uri = format!("/on-call-duty-policy-schedule/{SCHEDULE}/save-layers");

    let mut unknown = unchanged_layers(&schedule)?;
    unknown["layers"][0]["layerId"] = json!(MISSING.to_uppercase());
    let (status, body) = w.post(&uri, Who::Member, unknown).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        format!("{MISSING} is not a layer of this schedule. Read its layers again and save your changes to them.")
    );

    let mut changed = unchanged_layers(&schedule)?;
    let layer = &mut changed["layers"][0];
    layer["layerId"] = json!(LAYER.to_uppercase());
    layer["name"] = json!("Renamed");
    layer["rotation"] = json!({ "intervalType": "Year", "intervalCount": 300_000 });
    layer["holidayCalendarId"] = json!(CALENDAR);
    if let Some(users) = layer["users"].as_array_mut() {
        users.reverse();
    }
    let (status, body) = w.post(&uri, Who::Member, changed).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let saved = w.store.get_schedule(SCHEDULE).await?.ok_or("no schedule")?;
    let layer = saved.layers.first().ok_or("no layer")?;
    assert_eq!(
        (
            layer.id.as_str(),
            layer.name.as_str(),
            &layer.config,
            &layer.holiday_calendar_id
        ),
        (LAYER, "Layer", &schedule.layers[0].config, &None)
    );
    let mut turns = schedule.layers[0].layer_users.clone();
    turns.reverse();
    for (turn, row) in (1..).zip(turns.iter_mut()) {
        row.order = turn;
    }
    let mut saved_turns = layer.layer_users.clone();
    saved_turns.sort_by_key(|row| row.order);
    assert_eq!(saved_turns, turns);
    Ok(())
}

/// A layer reads only a holiday calendar of its schedule's own project: another project's
/// holidays are not its to keep, nor to show.
async fn a_layer_keeps_no_holidays_of_another_project() -> TestResult {
    let w = world().await?;
    w.store
        .upsert_holiday_calendar(HolidayCalendarRecord {
            id: CALENDAR.to_string(),
            project_id: OTHER_PROJ.to_string(),
            name: "Holidays".to_string(),
            calendar_url: None,
            calendar_host: None,
            holidays: vec![HolidayDates::new(
                Some("Their day off".to_string()),
                "2026-06-01",
                "2026-06-01",
            )],
            last_read_at: None,
            last_read_attempt_at: None,
            last_read_error: None,
            last_read_http_status: None,
            next_read_at: None,
        })
        .await?;
    let mut schedule = w.schedule(&[MEMBER]).await?;
    schedule.layers[0].holiday_calendar_id = Some(CALENDAR.to_string());
    w.store.upsert_schedule(schedule).await?;

    let (status, body) = w
        .get(
            &format!(
                "/on-call-schedule-timeline?from={}&to={}",
                t0().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                (t0() + Duration::hours(12)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            ),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shifts: Vec<(Value, Value)> = body["schedules"][0]["shifts"]
        .as_array()
        .ok_or("no shifts")?
        .iter()
        .map(|e| (e["start"].clone(), e["end"].clone()))
        .collect();
    // Widened to whole UTC days: June 1's full 24h turn (00:00..24:00 UTC) stays uncut by
    // OTHER_PROJ's holiday calendar.
    assert_eq!(
        shifts,
        [(
            json!(iso_ms(t0() - Duration::hours(10))),
            json!(iso_ms(t0() + Duration::hours(14)))
        )]
    );
    Ok(())
}

/// A fire drill, previewed or started, reads its monitor with the caller's props
/// (`WhoIsToldService.getForMonitor`): who may not read monitors learns nothing of the
/// policies a failure pages, nor who they page now.
async fn a_fire_drill_takes_the_permission_to_read_its_monitor() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let drill =
        json!({ "monitorId": MONITOR, "eventKey": DRILL_KEY, "onCallDutyPolicyIds": [POLICY] });
    for uri in [
        "/on-call-test-page/fire-drill/preview",
        "/on-call-test-page/fire-drill/start",
    ] {
        let (status, body) = w.post(uri, Who::Responder, drill.clone()).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}: {body}");
        assert_eq!(
            message_of(&body),
            "You do not have permission to read monitors. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Read Monitor."
        );
    }
    assert!(w.store.list_execution_logs(PROJ).await?.is_empty());
    Ok(())
}

/// A drill starts only for a monitor and a failure named as Node reads them
/// (`readObjectId`, `readFireDrillEventKey`), and not while On-Call is switched off.
async fn a_fire_drill_starts_for_a_failure_named_as_node_reads_it() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.drill_monitor(&[POLICY]).await?;
    let start = "/on-call-test-page/fire-drill/start";
    let drill = |monitor: Value, key: Value| json!({ "monitorId": monitor, "eventKey": key });
    for monitor in [json!(null), json!(""), json!("not-an-id"), json!(7)] {
        let (status, body) = w
            .post(start, Who::Admin, drill(monitor, json!(DRILL_KEY)))
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(message_of(&body), "monitorId is required.");
    }
    let too_long = "k".repeat(201);
    for key in [json!(null), json!("  "), json!(too_long), json!(["k"])] {
        let (status, body) = w
            .post(start, Who::Admin, drill(json!(MONITOR), key))
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(message_of(&body), "Say which failure to drill: eventKey.");
    }
    let (status, body) = w.send(Method::POST, start, Who::Admin, None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(message_of(&body), "monitorId is required.");
    // No drill has started for the monitor yet.
    let (status, last) = w
        .get(
            &format!("/on-call-test-page/fire-drill/last/{MONITOR}"),
            Who::Admin,
        )
        .await?;
    assert_eq!(
        (status, last),
        (StatusCode::OK, json!({ "fireDrill": null }))
    );
    // An eventKey no longer on the monitor is refused with FAILURE_CHANGED, and nothing pages.
    let (status, body) = w
        .post(
            start,
            Who::Admin,
            json!({ "monitorId": MONITOR, "eventKey": "stale:Incident::0" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "This monitor's criteria or on-call rules changed since the fire drill was opened, so nothing was paged. Open the fire drill again to see what it pages now."
    );
    assert!(w.store.list_execution_logs(PROJ).await?.is_empty());

    // The key and the monitor's id trimmed.
    let monitor = format!(" {} ", MONITOR.to_uppercase());
    let (status, body) = w
        .post(
            start,
            Who::Admin,
            drill(json!(monitor), json!(format!(" {DRILL_KEY} "))),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["monitorId"], MONITOR);
    assert_eq!(body["eventKey"], DRILL_KEY);
    // It is the monitor's last drill, with the runs it started (`OnCallFireDrillHistoryService`).
    let (status, last) = w
        .get(
            &format!("/on-call-test-page/fire-drill/last/{MONITOR}"),
            Who::Admin,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{last}");
    for key in [
        "id",
        "projectId",
        "monitorId",
        "eventKey",
        "startedByUserId",
        "executionLogIds",
    ] {
        assert_eq!(last["fireDrill"][key], body[key], "{key}: {last}");
    }

    w.state
        .server_disabled_products
        .write()
        .insert("OnCall".to_string());
    let (status, body) = w
        .post(start, Who::Admin, drill(json!(MONITOR), json!(DRILL_KEY)))
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        message_of(&body),
        "On-Call is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products. Nothing was deleted."
    );
    Ok(())
}

/// Readiness returns full `ReadinessSummaryPageWire` / `UserReadinessWire` shape, sorts
/// most-broken-first, enforces pagination (`?limit=&skip=`), caches for 10s with `?refresh=true`
/// bypass, and throttles batch setup reminders atomically via the cache backend without mutating
/// readiness profiles (#14081).
async fn readiness_wire_shape_caching_refresh_pagination_and_batch_throttle() -> TestResult {
    let w = world().await?;
    let cache = Arc::new(LocalCacheBackend::new(1024));
    w.state.set_cache(cache.clone(), cache.clone());

    w.policy(0).await?;
    w.store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: RULE_1.to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: POLICY.to_string(),
            name: "Level 1".to_string(),
            order: 1,
            escalate_after_in_minutes: 5,
            user_ids: vec![ADMIN.to_string(), MEMBER.to_string(), THIRD.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;

    // ADMIN & THIRD: fully Ready (including rules for every severity on PostgreSQL).
    for uid in [ADMIN, THIRD] {
        w.readiness(uid).await?;
        if let Some(mut prof) = w.store.get_user_readiness(PROJ, uid).await? {
            for cell in &mut prof.coverage {
                cell.has_rule = true;
            }
            w.store.upsert_user_readiness(prof).await?;
        }
    }
    // MEMBER: NotReachable (zero notification methods)
    w.store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: MEMBER.to_string(),
            project_id: PROJ.to_string(),
            user_name: "Bob Unreachable".to_string(),
            user_email: "bob@example.com".to_string(),
            user_profile_picture_id: None,
            timezone: Some("UTC".to_string()),
            methods: Vec::new(),
            coverage: Vec::new(),
            team_ids: Vec::new(),
            last_setup_reminder_sent_at: None,
        })
        .await?;

    // Most-broken-first sorting + pagination (?limit=1&skip=0).
    let (status, page1) = w
        .get(
            &format!("/on-call-readiness/policy/{POLICY}?limit=1&skip=0"),
            Who::Admin,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{page1}");
    assert_eq!(page1["totalCount"], 3);
    assert_eq!(page1["notReachableCount"], 1);
    assert_eq!(page1["readyCount"], 2);
    assert_eq!(page1["hasMore"], true);
    assert_eq!(page1["limit"], 1);
    assert_eq!(page1["skip"], 0);
    assert_eq!(page1["users"].as_array().map(Vec::len), Some(1));
    assert_eq!(page1["users"][0]["userId"], MEMBER);
    assert_eq!(page1["users"][0]["status"], "NotReachable");
    assert_eq!(page1["users"][0]["userEmail"], "bob@example.com");
    assert!(page1["users"][0]["reasons"]
        .as_array()
        .is_some_and(|r| !r.is_empty()));

    // Invalid limit (> 500 or non-digits) -> 400 BadData.
    let (status, _) = w
        .get("/on-call-readiness/project?limit=501", Who::Admin)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = w
        .get("/on-call-readiness/project?limit=12abc", Who::Admin)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 10-second cache hit vs ?refresh=true bypass.
    let (status, before_change) = w
        .get(&format!("/on-call-readiness/user/{MEMBER}"), Who::Admin)
        .await?;
    assert_eq!(status, StatusCode::OK, "{before_change}");
    assert_eq!(before_change["status"], "NotReachable");

    // Verify a method + cover all severities for MEMBER, then immediately query without refresh (cached 10s).
    w.readiness(MEMBER).await?;
    if let Some(mut prof) = w.store.get_user_readiness(PROJ, MEMBER).await? {
        for cell in &mut prof.coverage {
            cell.has_rule = true;
        }
        w.store.upsert_user_readiness(prof).await?;
    }
    let (status, cached) = w
        .get(&format!("/on-call-readiness/user/{MEMBER}"), Who::Admin)
        .await?;
    assert_eq!(status, StatusCode::OK, "{cached}");
    assert_eq!(cached["status"], "NotReachable");

    // `?refresh=true` bypasses and clears the cache immediately.
    let (status, refreshed) = w
        .get(
            &format!("/on-call-readiness/user/{MEMBER}?refresh=true"),
            Who::Admin,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{refreshed}");
    assert_eq!(refreshed["status"], "Ready");

    // Batch setup reminders (`{ userIds: [...] }`) throttle in cache without mutating readiness profiles.
    let (status, batch1) = w
        .post(
            "/on-call-readiness/send-setup-reminder",
            Who::Admin,
            json!({ "userIds": [MEMBER, VIEWER] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{batch1}");
    assert_eq!(batch1["sentCount"], 1);
    assert_eq!(batch1["skippedCount"], 1);
    assert_eq!(batch1["failedCount"], 0);
    assert_eq!(batch1["results"][0]["outcome"], "Sent");
    assert_eq!(batch1["results"][1]["outcome"], "SkippedNotAMember");
    // Verify cache key was written.
    let throttle_key = format!("oncall-setup-reminder-{PROJ}:{MEMBER}");
    assert!(cache.get(&throttle_key).await?.is_some());

    // Second batch immediately skips MEMBER as already reminded.
    let (status, batch2) = w
        .post(
            "/on-call-readiness/send-setup-reminder",
            Who::Admin,
            json!({ "userIds": [MEMBER] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{batch2}");
    assert_eq!(batch2["sentCount"], 0);
    assert_eq!(batch2["skippedCount"], 1);
    assert_eq!(batch2["results"][0]["outcome"], "SkippedAlreadyReminded");
    Ok(())
}

/// Regression test for #13929:
/// - Atomic CAS on `UserOnCallLogTimeline` acknowledge: two concurrent claims win exactly once.
/// - Press of `1` after escalation (`2`) is refused cleanly (never acknowledges an escalated page).
/// - `TwilioCallbackHealth` tracks both refused invalid signatures and accepted signed callbacks.
async fn keypad_acknowledge_cas_concurrency_race_with_escalation_and_twilio_health() -> TestResult {
    let w = world().await?;
    let cache = Arc::new(LocalCacheBackend::new(256));
    w.state.set_cache(cache.clone(), cache.clone());
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.twilio();

    // 1. Two concurrent CAS acknowledge claims on the same notification -> exactly ONE wins.
    let run1 = w.start(INCIDENT).await?;
    let msg1 = first_message(&w, &run1.id, MEMBER).await?;
    let (c1, c2) = tokio::join!(
        w.store.claim_user_on_call_log_timeline_acknowledge(
            &msg1.id,
            &["Sending", "Sent"],
            t0(),
            "Notification Acknowledged",
        ),
        w.store.claim_user_on_call_log_timeline_acknowledge(
            &msg1.id,
            &["Sending", "Sent"],
            t0(),
            "Notification Acknowledged",
        ),
    );
    assert_eq!(
        usize::from(c1?) + usize::from(c2?),
        1,
        "exactly one concurrent CAS claim must win"
    );

    // 2. Press of `1` on a notification that cannot move on (e.g. "Skipped") fails the CAS
    // and speaks `ON_CALL_CALL_NOT_ACKNOWLEDGED_SAY_MESSAGE` without acknowledging the run.
    let run2 = w.start(Uuid::new_v4().to_string().as_str()).await?;
    let mut msg2 = first_message(&w, &run2.id, MEMBER).await?;
    msg2.status = "Skipped".to_string();
    w.store
        .upsert_user_on_call_log_timeline(msg2.clone())
        .await?;
    let query2 = format!("token={}", w.call_token(&msg2.id, true, None)?);
    let refused_ack = call_says(&w, &msg2.id, &query2, &["1"]).await?;
    assert!(
        refused_ack.contains("could not be acknowledged"),
        "press of 1 when CAS fails and item is unacknowledged must speak not-acknowledged, got {refused_ack}"
    );
    assert!(
        w.run(&run2.id).await?.acknowledged_at.is_none(),
        "run must NOT be acknowledged when CAS fails"
    );

    // 3. Press of `1` and `2` racing concurrently: once `1` wins the CAS, `2` refuses cleanly
    // with "already acknowledged" and never overwrites the `"Acknowledged"` status with `"Passed On"`.
    let run3 = w.start(Uuid::new_v4().to_string().as_str()).await?;
    let msg3 = first_message(&w, &run3.id, MEMBER).await?;
    let query3 = format!("token={}", w.call_token(&msg3.id, true, None)?);
    let (ans1, ans2) = tokio::join!(
        call_says(&w, &msg3.id, &query3, &["1"]),
        call_says(&w, &msg3.id, &query3, &["2"]),
    );
    let ans1 = ans1?;
    let ans2 = ans2?;
    assert!(
        ans1.contains("Thank you for acknowledging"),
        "press of 1 must succeed: {ans1}"
    );
    // Whichever order won the race, the run ends acknowledged (Node allows taking a page over
    // PassedOn too) and if 1 beat 2 then 2 refused with already acknowledged.
    assert!(
        w.run(&run3.id).await?.acknowledged_at.is_some(),
        "run must be acknowledged after concurrent 1/2 race"
    );
    let final_msg3 = w
        .store
        .get_user_on_call_log_timeline(&msg3.id)
        .await?
        .ok_or("missing msg3")?;
    assert_eq!(final_msg3.status, "Acknowledged");
    // Pressing `2` strictly after `1` must refuse with already acknowledged and keep status Acknowledged.
    let late_pass_on = call_says(&w, &msg3.id, &query3, &["2"]).await?;
    assert!(
        late_pass_on.contains("already acknowledged")
            || ans2.contains("already acknowledged")
            || ans2.contains("escalated"),
        "late pass-on after ack must refuse: {late_pass_on} (raced: {ans2})"
    );
    assert!(
        late_pass_on.contains("already acknowledged"),
        "pass-on after ack must refuse with already acknowledged, got {late_pass_on}"
    );
    assert_eq!(
        w.store
            .get_user_on_call_log_timeline(&msg3.id)
            .await?
            .ok_or("missing msg3")?
            .status,
        "Acknowledged"
    );

    // 4. TwilioCallbackHealth tracks accepted callbacks and refused invalid signatures in shared cache.
    let bad_req = Request::builder()
        .method(Method::POST)
        .uri(format!(
            "/user-notification-log-timeline/call/gather-input/{}?{query2}",
            msg2.id
        ))
        .header("content-type", "application/x-www-form-urlencoded")
        .header(TWILIO_SIGNATURE_HEADER, "invalid-signature")
        .body(Body::from("Digits=1"))?;
    let bad_resp = w.app.clone().oneshot(bad_req).await?;
    assert_eq!(bad_resp.status(), StatusCode::FORBIDDEN);

    let snap = w
        .state
        .twilio_callback_health
        .snapshot(w.clock.now(), Some(cache.as_ref()))
        .await;
    let reading = snap
        .get(&TwilioCallbackKey::Keypad)
        .ok_or("missing keypad health")?;
    assert!(reading.refused_count >= 1);
    assert!(reading.last_refused_reason.is_some());
    assert!(reading.last_accepted_at.is_some());
    Ok(())
}

/// Regression test for #13876 (HTML link pages):
/// - Branded HTML pages with record title/number/description, XSS escaping, Dashboard link,
///   `/api/user-notification-log-timeline/...` form actions, and `Referrer-Policy: no-referrer`.
/// - Pass-on page with escalation level choices (`targetEscalationRuleId`), form POST returning
///   branded HTML confirmation, and last-level warning.
/// - Already-acknowledged page showing who acknowledged with check icon and no form.
/// - Observer page ("Mark as seen") that never acknowledges the execution log or incident.
async fn link_pages_render_branded_html_record_details_levels_already_acked_and_observer_pages(
) -> TestResult {
    let w = world().await?;
    w.state.set_public_base_url("https://status.example.com");
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.rule(RULE_3, 3, 10, &[ADMIN]).await?;

    // Seed an incident with a number, description, and XSS-sensitive title.
    let created_state = "91919191-1111-4111-8111-111111111111";
    w.state
        .incidents_store
        .upsert_state(
            StateTimelineRecordKind::Incident,
            StateDefinition {
                id: created_state.to_string(),
                project_id: PROJ.to_string(),
                name: "Investigating".to_string(),
                order: Some(1),
                is_created_state: true,
                is_acknowledged_state: false,
                is_resolved_state: false,
            },
        )
        .await?;
    let (inc_sevs, _) = w
        .state
        .incidents_store
        .list_project_severities(PROJ)
        .await?;
    let sev_id = inc_sevs.first().map(|(id, _)| id.clone());
    w.state
        .incidents_store
        .upsert_incident(IncidentRecord {
            id: INCIDENT.to_string(),
            project_id: PROJ.to_string(),
            title: "DB <script>alert(1)</script> Latency".to_string(),
            description: "Primary replica lag exceeded 30s".to_string(),
            current_incident_state_id: created_state.to_string(),
            incident_severity_id: sev_id,
            incident_number: 42,
            incident_number_with_prefix: "INC-42".to_string(),
            declared_at: Some(t0()),
            created_at: t0(),
            root_cause: None,
            postmortem_note: String::new(),
            postmortem_attachment_ids: Vec::new(),
            status_page_ids: Vec::new(),
            status_pages_notified_on_creation: Vec::new(),
            monitor_ids: Vec::new(),
            label_ids: Vec::new(),
            service_ids: Vec::new(),
            is_visible_on_status_page: false,
            privacy: Default::default(),
        })
        .await?;

    let run = w.start(INCIDENT).await?;
    let item = first_message(&w, &run.id, MEMBER).await?;
    let token = w.page_token(&item.id)?;

    // 1. Acknowledge page shows branded HTML, escaped title, INC-42 badge, Dashboard link,
    // `/api` form action, AND embedded pass-on block with escalation level choices (L2, L3).
    let (status, ack_page) = w
        .get(
            &format!(
                "/user-notification-log-timeline/acknowledge-page/{}?pageToken={token}",
                item.id
            ),
            Who::Anonymous,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let html = ack_page.as_str().ok_or("expected HTML")?;
    assert!(html.contains("OneUptime"), "{html}");
    assert!(html.contains("INC-42"), "{html}");
    assert!(
        html.contains("DB &lt;script&gt;alert(1)&lt;/script&gt; Latency"),
        "{html}"
    );
    assert!(
        !html.contains("<script>alert(1)</script>"),
        "XSS not escaped: {html}"
    );
    assert!(
        html.contains(&format!(
            "href=\"https://status.example.com/dashboard/{PROJ}/incidents/{INCIDENT}\""
        )),
        "missing dashboard link: {html}"
    );
    assert!(
        html.contains(&format!(
            "action=\"/api/user-notification-log-timeline/acknowledge/{}\"",
            item.id
        )),
        "missing /api ack action: {html}"
    );
    assert!(html.contains("data-testid=\"pass-on\""), "{html}");
    assert!(html.contains("data-testid=\"pass-on-levels\""), "{html}");
    assert!(html.contains(RULE_2) && html.contains(RULE_3), "{html}");

    // 2. Pass-on page offers level choices and Acknowledge-instead button; form POST jumps to RULE_3.
    let (status, po_page) = w
        .get(
            &format!(
                "/user-notification-log-timeline/pass-on-page/{}?pageToken={token}",
                item.id
            ),
            Who::Anonymous,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let po_html = po_page.as_str().ok_or("expected HTML")?;
    assert!(po_html.contains("Escalate Incident INC-42?"), "{po_html}");
    assert!(
        po_html.contains("data-testid=\"pass-on-levels\""),
        "{po_html}"
    );
    assert!(
        po_html.contains("data-testid=\"acknowledge-instead\""),
        "{po_html}"
    );

    let (status, po_post) = w
        .post_form(
            &format!("/user-notification-log-timeline/pass-on/{}", item.id),
            format!("pageToken={token}&targetEscalationRuleId={RULE_3}"),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let po_post_html = po_post.as_str().ok_or("expected HTML")?;
    assert!(po_post_html.contains("Escalated"), "{po_post_html}");
    assert!(po_post_html.contains("Level 3"), "{po_post_html}");
    assert_eq!(
        w.run(&run.id)
            .await?
            .last_executed_escalation_rule_id
            .as_deref(),
        Some(RULE_3)
    );

    // 3. Last-level responder (ADMIN) sees warning on pass-on page, then acknowledges via form POST.
    let admin_item = first_message(&w, &run.id, ADMIN).await?;
    let admin_token = w.page_token(&admin_item.id)?;
    let (status, last_po) = w
        .get(
            &format!(
                "/user-notification-log-timeline/pass-on-page/{}?pageToken={admin_token}",
                admin_item.id
            ),
            Who::Anonymous,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        last_po
            .as_str()
            .ok_or("expected HTML")?
            .contains("data-testid=\"pass-on-warning\""),
        "{last_po}"
    );
    let (status, ack_post) = w
        .post_form(
            &format!(
                "/user-notification-log-timeline/acknowledge/{}",
                admin_item.id
            ),
            format!("pageToken={admin_token}"),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let ack_post_html = ack_post.as_str().ok_or("expected HTML")?;
    assert!(ack_post_html.contains("Acknowledged"), "{ack_post_html}");
    assert!(
        ack_post_html.contains("data-testid=\"status-check\""),
        "{ack_post_html}"
    );

    // 4. Opening acknowledge-page AFTER ack shows already-acknowledged state with NO form.
    let (status, already) = w
        .get(
            &format!(
                "/user-notification-log-timeline/acknowledge-page/{}?pageToken={token}",
                item.id
            ),
            Who::Anonymous,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let already_html = already.as_str().ok_or("expected HTML")?;
    assert!(
        already_html.contains("Already acknowledged"),
        "{already_html}"
    );
    assert!(
        already_html.contains("data-testid=\"status-check\""),
        "{already_html}"
    );
    assert!(
        !already_html.contains("<form"),
        "already-acked page must have no form: {already_html}"
    );

    // 5. Observer page renders "Mark as seen", no pass-on block, and POST marks seen without acknowledging the run!
    let (obs_run, _) = w
        .state
        .escalation_engine
        .start_execution_with_options(
            StartExecutionRequest {
                project_id: PROJ.to_string(),
                on_call_duty_policy_id: POLICY.to_string(),
                record_kind: TriggeredRecordKind::Incident,
                record_id: INCIDENT.to_string(),
                trigger_title: "Observer incident".to_string(),
                is_test_page: false,
            },
            false,
            true,
        )
        .await?;
    let mut obs_item = first_message(&w, &obs_run.id, MEMBER).await?;
    obs_item.is_observer = true;
    w.store
        .upsert_user_on_call_log_timeline(obs_item.clone())
        .await?;
    let obs_token = w.page_token(&obs_item.id)?;

    let (status, obs_page) = w
        .get(
            &format!(
                "/user-notification-log-timeline/acknowledge-page/{}?pageToken={obs_token}",
                obs_item.id
            ),
            Who::Anonymous,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let obs_html = obs_page.as_str().ok_or("expected HTML")?;
    assert!(obs_html.contains("Mark as seen"), "{obs_html}");
    assert!(obs_html.contains("does not acknowledge"), "{obs_html}");
    assert!(!obs_html.contains("data-testid=\"pass-on\""), "{obs_html}");

    let (status, obs_post) = w
        .post_form(
            &format!(
                "/user-notification-log-timeline/acknowledge/{}",
                obs_item.id
            ),
            format!("pageToken={obs_token}"),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let obs_post_html = obs_post.as_str().ok_or("expected HTML")?;
    assert!(obs_post_html.contains("Marked as seen"), "{obs_post_html}");
    assert!(
        obs_post_html.contains("is not acknowledged by this"),
        "{obs_post_html}"
    );
    assert!(
        w.run(&obs_run.id).await?.acknowledged_at.is_none(),
        "observer Mark as seen must NEVER acknowledge the execution log"
    );
    Ok(())
}

/// Regression test for #13876 (Monitor-driven Fire Drill):
/// - Policies are derived strictly from monitor criteria + project on-call rules (forged request
///   `onCallDutyPolicyIds` are ignored).
/// - Preview annotates `mayTest` per caller (Admin=true with first-level & walkLevels; Viewer=false
///   with no responder leak).
/// - Empty monitor criteria return NOTHING_TO_PAGE.
/// - `walksEscalation: false` stops after Level 1; `walksEscalation: true` walks to Level 2.
async fn fire_drill_derives_policies_from_monitor_marks_may_test_and_honours_walks_escalation(
) -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;

    // Monitor with no policies -> NOTHING_TO_PAGE.
    w.drill_monitor(&[]).await?;
    let (status, empty_resp) = w
        .post(
            "/on-call-test-page/fire-drill/preview",
            Who::Admin,
            json!({ "monitorId": MONITOR, "onCallDutyPolicyIds": [POLICY] }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{empty_resp}");
    assert!(
        message_of(&empty_resp).contains("Nothing this monitor opens pages an on-call policy"),
        "{empty_resp}"
    );

    // Seed monitor with POLICY on criteria + verify preview annotates mayTest & walkLevels.
    w.drill_monitor(&[POLICY]).await?;
    let (status, admin_prev) = w
        .post(
            "/on-call-test-page/fire-drill/preview",
            Who::Admin,
            json!({ "monitorId": MONITOR, "onCallDutyPolicyIds": [FOREIGN_POLICY] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{admin_prev}");
    assert_eq!(admin_prev["eventKey"], DRILL_KEY);
    assert_eq!(admin_prev["events"].as_array().map(Vec::len), Some(1));
    assert_eq!(admin_prev["policies"][0]["policyId"], POLICY);
    assert_eq!(admin_prev["policies"][0]["mayTest"], true);
    assert_eq!(
        admin_prev["policies"][0]["firstLevelUserIds"],
        json!([MEMBER])
    );
    assert_eq!(admin_prev["policies"][0]["walkLevels"][0]["ruleId"], RULE_2);
    assert_eq!(
        admin_prev["policies"][0]["walkLevels"][0]["userIds"],
        json!([THIRD])
    );

    // Viewer can read monitor & policies, so preview succeeds with mayTest=false and omits responders!
    let (status, viewer_prev) = w
        .post(
            "/on-call-test-page/fire-drill/preview",
            Who::Viewer,
            json!({ "monitorId": MONITOR }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{viewer_prev}");
    assert_eq!(viewer_prev["policies"][0]["policyId"], POLICY);
    assert_eq!(viewer_prev["policies"][0]["mayTest"], false);
    assert!(viewer_prev["policies"][0]
        .get("firstLevelUserIds")
        .is_none());

    // Start with walksEscalation=false -> Level 1 only; advancing past wait settles without paging Level 2.
    let (status, no_walk) = w
        .post(
            "/on-call-test-page/fire-drill/start",
            Who::Admin,
            json!({ "monitorId": MONITOR, "eventKey": DRILL_KEY, "walksEscalation": false }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{no_walk}");
    assert_eq!(no_walk["walksEscalation"], false);
    let run_no_walk_id = no_walk["runs"][0]["executionLogId"]
        .as_str()
        .ok_or("no run id")?
        .to_string();
    assert_eq!(
        w.run(&run_no_walk_id)
            .await?
            .last_executed_escalation_rule_id
            .as_deref(),
        Some(RULE_1)
    );
    w.clock.advance(Duration::minutes(11));
    let after_no_walk = w
        .state
        .escalation_engine
        .advance_execution(&run_no_walk_id, None, false)
        .await?;
    assert_eq!(
        after_no_walk.status,
        OnCallDutyPolicyStatus::ExecutionCompleted
    );
    assert!(
        after_no_walk.paged_user_ids.is_empty(),
        "walksEscalation=false must NOT page Level 2"
    );

    // Start with walksEscalation=true -> Level 1 then advancing past wait DOES walk to Level 2 (THIRD)!
    let (status, walk) = w
        .post(
            "/on-call-test-page/fire-drill/start",
            Who::Admin,
            json!({ "monitorId": MONITOR, "eventKey": DRILL_KEY, "walksEscalation": true }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{walk}");
    assert_eq!(walk["walksEscalation"], true);
    let run_walk_id = walk["runs"][0]["executionLogId"]
        .as_str()
        .ok_or("no walk run id")?
        .to_string();
    w.clock.advance(Duration::minutes(11));
    let after_walk = w
        .state
        .escalation_engine
        .advance_execution(&run_walk_id, None, false)
        .await?;
    assert_eq!(after_walk.executed_rule_id.as_deref(), Some(RULE_2));
    assert_eq!(after_walk.paged_user_ids, vec![THIRD.to_string()]);
    Ok(())
}

/// `GET /on-call-schedule-timeline` enforces session authentication (401 for anonymous),
/// tenant scoping (400), project membership & non-API-key user (422), Growth plan (402),
/// layer-user read permission + team blocks (422), schedule read permission (422), and
/// master-admin bypass.
async fn the_timeline_enforces_auth_plan_and_table_permissions() -> TestResult {
    let w = world().await?;
    w.schedule(&[MEMBER]).await?;
    let uri = "/on-call-schedule-timeline?from=2026-06-01T00:00:00Z&to=2026-06-08T00:00:00Z";

    // Anonymous caller sending only tenant/project headers (like a stale dashboard tab) gets 401
    // and never sees any schedule name.
    let (status, body) = w
        .get_with_headers(uri, &[("tenantid", PROJ), ("projectid", PROJ)])
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(message_of(&body), AUTHENTICATION_REQUIRED_MESSAGE);
    assert!(!body.to_string().contains("Primary"));

    // Signed-in member without tenant header gets 400.
    let member_jwt = w.sessions.get(&Who::Member).ok_or("member jwt")?;
    let (status, _) = w
        .get_with_headers(uri, &[("authorization", &format!("Bearer {member_jwt}"))])
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Non-member (Outsider) and project API key get 422.
    let (status, body) = w.get(uri, Who::Outsider).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = w.get(uri, Who::Key).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // Helper to sign a custom test user with specific tenant permissions and optional master-admin.
    let register_user = |uid: &str,
                         perms: Vec<UserPermission>,
                         is_master_admin: bool|
     -> Result<String, Box<dyn std::error::Error>> {
        w.auth.set_user_global_permissions(
            uid,
            UserGlobalAccessPermission {
                project_ids: vec![PROJ.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        w.auth.set_user_tenant_permissions(
            uid,
            PROJ,
            UserTenantAccessPermission {
                permissions: perms,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        Ok(w.auth.sign_user_jwt(&UserSessionClaims {
            user_id: uid.to_string(),
            session_id: Some(format!("session-{uid}")),
            is_master_admin,
            exp: None,
        })?)
    };

    // Role that can list schedules but NOT read their layers -> 422 with exact layer refusal.
    let sched_only_jwt = register_user(
        "d1000001-0000-4000-8000-000000000001",
        vec![UserPermission::allow("ReadProjectOnCallDutyPolicySchedule")],
        false,
    )?;
    let (status, body) = w
        .get_with_headers(
            uri,
            &[
                ("authorization", &format!("Bearer {sched_only_jwt}")),
                (HEADER_PROJECT_ID, PROJ),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(
        message_of(&body),
        "You do not have permission to read this project's on-call schedule layers."
    );

    // Role that can read layers but NOT schedules -> 422 schedule read refusal.
    let layer_only_jwt = register_user(
        "d1000001-0000-4000-8000-000000000002",
        vec![UserPermission::allow("ReadOnCallDutyPolicyScheduleLayer")],
        false,
    )?;
    let (status, body) = w
        .get_with_headers(
            uri,
            &[
                ("authorization", &format!("Bearer {layer_only_jwt}")),
                (HEADER_PROJECT_ID, PROJ),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        message_of(&body).contains("read on-call schedules"),
        "expected schedule read refusal, got {body}"
    );

    // Team BLOCK on reading layers overrides ProjectMember allow.
    let blocked_layer_jwt = register_user(
        "d1000001-0000-4000-8000-000000000003",
        vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::block("ReadOnCallDutyPolicyScheduleLayer"),
        ],
        false,
    )?;
    let (status, body) = w
        .get_with_headers(
            uri,
            &[
                ("authorization", &format!("Bearer {blocked_layer_jwt}")),
                (HEADER_PROJECT_ID, PROJ),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        message_of(&body).contains("is in your team's permission block list"),
        "expected team block refusal, got {body}"
    );

    // Master admin bypasses team blocks on layers and overrides.
    let master_jwt = register_user(
        "d1000001-0000-4000-8000-000000000004",
        vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::block("ReadOnCallDutyPolicyScheduleLayer"),
            UserPermission::block("ReadOnCallDutyPolicyUserOverride"),
        ],
        true,
    )?;
    let (status, body) = w
        .get_with_headers(
            uri,
            &[
                ("authorization", &format!("Bearer {master_jwt}")),
                (HEADER_PROJECT_ID, PROJ),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["schedules"].as_array().map(Vec::len), Some(1));

    // Project below Growth plan -> 402 Payment Required naming Growth.
    w.auth.add_project(ProjectAuthState {
        project_id: PROJ.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Free),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let (status, body) = w.get(uri, Who::Member).await?;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert!(
        message_of(&body).contains("Growth"),
        "expected Growth plan refusal, got {body}"
    );
    Ok(())
}

/// Empty project returns 200 with empty schedules/teams; schedules appear sorted by name with
/// owner teams (deleted teams dropped, unused teams excluded, sorted by teamName), roster
/// membership, `?teamId=` filtering, ungrouped fallback without owner-team read perm, and
/// label-scoped schedule reads.
async fn the_timeline_returns_empty_project_and_sorted_schedules_with_teams_and_roster(
) -> TestResult {
    let w = world().await?;
    let uri = "/on-call-schedule-timeline?from=2026-06-01T00:00:00Z&to=2026-06-08T00:00:00Z";

    // 1. Fresh project with 0 schedules -> 200 empty timeline.
    let (status, empty) = w.get(uri, Who::Member).await?;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty["schedules"], json!([]));
    assert_eq!(empty["teams"], json!([]));
    assert_eq!(empty["totalScheduleCount"], 0);
    assert_eq!(empty["schedulesTruncated"], false);
    assert_eq!(empty["truncated"], false);
    assert_eq!(empty["from"], "2026-06-01T00:00:00.000Z");
    assert_eq!(empty["to"], "2026-06-08T00:00:00.000Z");
    assert_eq!(empty["generatedAt"], iso_ms(t0()));

    // 2. Seed teams (SRE, Payments, Unused) and two schedules created out of name order.
    let team_sre = "a1000001-0000-4000-8000-000000000001";
    let team_payments = "a1000001-0000-4000-8000-000000000002";
    let team_unused = "a1000001-0000-4000-8000-000000000003";
    let team_deleted = "a1000001-0000-4000-8000-000000000099";
    let label_a = "b1000001-0000-4000-8000-000000000001";
    let sched_alpha = "c1000001-0000-4000-8000-000000000001";
    let sched_bravo = "c1000001-0000-4000-8000-000000000002";

    let march = Utc
        .with_ymd_and_hms(2025, 3, 5, 9, 30, 0)
        .single()
        .ok_or("march")?;
    let nov = Utc
        .with_ymd_and_hms(2025, 11, 5, 9, 30, 0)
        .single()
        .ok_or("nov")?;
    for (id, name, members, created_at) in [
        (team_sre, "SRE", vec![MEMBER.to_string()], march),
        (team_payments, "Payments", vec![ADMIN.to_string()], nov),
        (team_unused, "Unused", vec![MEMBER.to_string()], march),
    ] {
        w.store
            .upsert_team(TeamRecord {
                id: id.to_string(),
                project_id: PROJ.to_string(),
                name: name.to_string(),
                member_user_ids: members,
                created_at,
            })
            .await?;
    }

    let start = t0() - Duration::hours(10);
    // Insert Bravo FIRST, Alpha SECOND: response must sort by name ASC (Alpha, Bravo).
    w.store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_bravo.to_string(),
            project_id: PROJ.to_string(),
            name: "Bravo rotation".to_string(),
            timezone: None,
            layers: vec![StoredScheduleLayer {
                id: "c2000001-0000-4000-8000-000000000002".to_string(),
                name: "Primary".to_string(),
                order: 1,
                config: LayerConfig {
                    start_date_time_of_layer: start,
                    hand_off_time: start,
                    rotation: RotationInterval::new(RotationUnit::Day, 1),
                    restriction_times: RestrictionTimes::default(),
                    timezone: None,
                },
                layer_users: vec![StoredScheduleLayerUser {
                    id: "c3000001-0000-4000-8000-000000000002".to_string(),
                    user_id: MEMBER.to_string(),
                    order: 1,
                }],
                holiday_calendar_id: None,
            }],
            owner_team_ids: vec![
                team_sre.to_string(),
                team_payments.to_string(),
                team_deleted.to_string(),
            ],
            ..OnCallScheduleRecord::default()
        })
        .await?;
    w.store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_alpha.to_string(),
            project_id: PROJ.to_string(),
            name: "Alpha rotation".to_string(),
            timezone: Some("America/New_York".to_string()),
            layers: vec![StoredScheduleLayer {
                id: "c2000001-0000-4000-8000-000000000001".to_string(),
                name: "Weekly".to_string(),
                order: 1,
                config: LayerConfig {
                    start_date_time_of_layer: start,
                    hand_off_time: start,
                    rotation: RotationInterval::new(RotationUnit::Week, 1),
                    restriction_times: RestrictionTimes::default(),
                    timezone: Some("America/New_York".to_string()),
                },
                layer_users: vec![StoredScheduleLayerUser {
                    id: "c3000001-0000-4000-8000-000000000001".to_string(),
                    user_id: ADMIN.to_string(),
                    order: 1,
                }],
                holiday_calendar_id: None,
            }],
            owner_team_ids: vec![team_payments.to_string()],
            label_ids: vec![label_a.to_string()],
            ..OnCallScheduleRecord::default()
        })
        .await?;

    let (status, body) = w.get(uri, Who::Member).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["totalScheduleCount"], 2);
    assert_eq!(body["schedulesTruncated"], false);
    assert_eq!(body["schedules"][0]["scheduleId"], sched_alpha);
    assert_eq!(body["schedules"][0]["scheduleName"], "Alpha rotation");
    assert_eq!(body["schedules"][0]["scheduleTimezone"], "America/New_York");
    assert_eq!(body["schedules"][0]["ownerTeamIds"], json!([team_payments]));
    assert_eq!(body["schedules"][0]["isCurrentUserOnRoster"], false);

    assert_eq!(body["schedules"][1]["scheduleId"], sched_bravo);
    assert_eq!(body["schedules"][1]["scheduleName"], "Bravo rotation");
    assert!(body["schedules"][1]["scheduleTimezone"].is_null());
    // Deleted team is dropped from ownerTeamIds.
    assert_eq!(
        body["schedules"][1]["ownerTeamIds"],
        json!([team_sre, team_payments])
    );
    assert_eq!(body["schedules"][1]["isCurrentUserOnRoster"], true);

    // Teams are sorted by teamName ASC (Payments, SRE), excluding Unused and deleted teams.
    assert_eq!(
        body["teams"],
        json!([
            {
                "teamId": team_payments,
                "teamName": "Payments",
                "isCurrentUserMember": false,
                "teamCreatedAt": iso_ms(nov),
            },
            {
                "teamId": team_sre,
                "teamName": "SRE",
                "isCurrentUserMember": true,
                "teamCreatedAt": iso_ms(march),
            },
        ])
    );

    // 3. `?teamId=` filters to schedules owned by that team; blank `?teamId=` is unfiltered.
    let (status, filtered) = w
        .get(&format!("{uri}&teamId={team_sre}"), Who::Member)
        .await?;
    assert_eq!(status, StatusCode::OK, "{filtered}");
    assert_eq!(filtered["totalScheduleCount"], 1);
    assert_eq!(filtered["schedules"].as_array().map(Vec::len), Some(1));
    assert_eq!(filtered["schedules"][0]["scheduleId"], sched_bravo);
    let (status, blank_team) = w
        .get(&format!("{uri}&teamId=%20%20%20"), Who::Member)
        .await?;
    assert_eq!(status, StatusCode::OK, "{blank_team}");
    assert_eq!(blank_team["totalScheduleCount"], 2);

    // 4. Caller without `ReadOnCallDutyPolicyScheduleOwnerTeam` gets ungrouped timeline on
    //    unfiltered requests, but 422 when explicitly filtering by `?teamId=`.
    let no_owner_uid = "d2000001-0000-4000-8000-000000000001";
    w.auth.set_user_global_permissions(
        no_owner_uid,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    w.auth.set_user_tenant_permissions(
        no_owner_uid,
        PROJ,
        access(&[
            "ReadProjectOnCallDutyPolicySchedule",
            "ReadOnCallDutyPolicyScheduleLayer",
        ]),
        Vec::new(),
    );
    let no_owner_jwt = w.auth.sign_user_jwt(&UserSessionClaims {
        user_id: no_owner_uid.to_string(),
        session_id: Some("session-no-owner".to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    let (status, ungrouped) = w
        .get_with_headers(
            uri,
            &[
                ("authorization", &format!("Bearer {no_owner_jwt}")),
                (HEADER_PROJECT_ID, PROJ),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ungrouped}");
    assert_eq!(ungrouped["schedules"].as_array().map(Vec::len), Some(2));
    assert_eq!(ungrouped["schedules"][0]["ownerTeamIds"], json!([]));
    assert_eq!(ungrouped["schedules"][1]["ownerTeamIds"], json!([]));
    assert_eq!(ungrouped["teams"], json!([]));

    let (status, refused_team) = w
        .get_with_headers(
            &format!("{uri}&teamId={team_sre}"),
            &[
                ("authorization", &format!("Bearer {no_owner_jwt}")),
                (HEADER_PROJECT_ID, PROJ),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused_team}");

    // 5. Label-scoped schedule reader only sees schedules carrying its label (even under ?teamId=).
    let label_uid = "d2000001-0000-4000-8000-000000000002";
    w.auth.set_user_global_permissions(
        label_uid,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    w.auth.set_user_tenant_permissions(
        label_uid,
        PROJ,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadProjectOnCallDutyPolicySchedule")
                    .with_scope(PermissionScope::Labels)
                    .with_labels([label_a]),
                UserPermission::allow("ReadOnCallDutyPolicyScheduleLayer"),
                UserPermission::allow("ReadOnCallDutyPolicyScheduleOwnerTeam"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let label_jwt = w.auth.sign_user_jwt(&UserSessionClaims {
        user_id: label_uid.to_string(),
        session_id: Some("session-label".to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    let (status, scoped) = w
        .get_with_headers(
            &format!("{uri}&teamId={team_payments}"),
            &[
                ("authorization", &format!("Bearer {label_jwt}")),
                (HEADER_PROJECT_ID, PROJ),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{scoped}");
    assert_eq!(scoped["totalScheduleCount"], 1);
    assert_eq!(scoped["schedules"].as_array().map(Vec::len), Some(1));
    assert_eq!(scoped["schedules"][0]["scheduleId"], sched_alpha);
    Ok(())
}

/// Multi-layer shift resolution with seam normalization, global cover & skip overrides,
/// exclusion of policy-scoped overrides, override provenance stripping when blocked, and
/// `onCallHours` + `offHoursUntil` for schedules covering only active hours (#12654).
async fn the_timeline_resolves_shifts_overrides_seam_normalization_and_on_call_hours() -> TestResult
{
    let w = world().await?;
    let day1 = Utc
        .with_ymd_and_hms(2026, 6, 1, 0, 0, 0)
        .single()
        .ok_or("day1")?;
    let day2 = day1 + Duration::days(1);
    let day3 = day1 + Duration::days(2);

    // Display names: ADMIN = "Alice Andersson", MEMBER = "Bob Berg", THIRD has none ("Unnamed user").
    for (uid, name, email) in [
        (ADMIN, "Alice Andersson", "alice@example.com"),
        (MEMBER, "Bob Berg", "bob@example.com"),
    ] {
        w.store
            .upsert_user_readiness(UserReadinessProfile {
                user_id: uid.to_string(),
                project_id: PROJ.to_string(),
                user_name: name.to_string(),
                user_email: email.to_string(),
                ..UserReadinessProfile::default()
            })
            .await?;
    }

    let sched_clock = "e1000001-0000-4000-8000-000000000001";
    let sched_office = "e1000001-0000-4000-8000-000000000002";
    let sched_past = "e1000001-0000-4000-8000-000000000003";
    let layer_daytime = "e2000001-0000-4000-8000-000000000001";
    let layer_fallback = "e2000001-0000-4000-8000-000000000002";
    let layer_office = "e2000001-0000-4000-8000-000000000003";

    // Schedule 1: around the clock (`covers_only_active_hours = false`), multi-layer.
    w.store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_clock.to_string(),
            project_id: PROJ.to_string(),
            name: "1 Around the clock".to_string(),
            timezone: Some("UTC".to_string()),
            covers_only_active_hours: false,
            roster_off_hours_until: Some(t0() + Duration::hours(48)),
            layers: vec![
                StoredScheduleLayer {
                    id: layer_daytime.to_string(),
                    name: "Daytime".to_string(),
                    order: 1,
                    config: LayerConfig {
                        start_date_time_of_layer: day1,
                        hand_off_time: day1,
                        rotation: RotationInterval::new(RotationUnit::Day, 1),
                        restriction_times: RestrictionTimes {
                            restriction_type: RestrictionType::Daily,
                            day_restriction_times: Some(DailyRestriction {
                                start_time: WallClockTime::new(9, 0, 0),
                                end_time: WallClockTime::new(17, 0, 0),
                            }),
                            weekly_restriction_times: Vec::new(),
                        },
                        timezone: Some("UTC".to_string()),
                    },
                    layer_users: vec![
                        StoredScheduleLayerUser {
                            id: "e3000001-0000-4000-8000-000000000001".to_string(),
                            user_id: ADMIN.to_string(),
                            order: 1,
                        },
                        StoredScheduleLayerUser {
                            id: "e3000001-0000-4000-8000-000000000002".to_string(),
                            user_id: THIRD.to_string(),
                            order: 2,
                        },
                    ],
                    holiday_calendar_id: None,
                },
                StoredScheduleLayer {
                    id: layer_fallback.to_string(),
                    name: "Fallback".to_string(),
                    order: 2,
                    config: LayerConfig {
                        start_date_time_of_layer: day1,
                        hand_off_time: day1,
                        rotation: RotationInterval::new(RotationUnit::Day, 1),
                        restriction_times: RestrictionTimes::default(),
                        timezone: Some("UTC".to_string()),
                    },
                    layer_users: vec![StoredScheduleLayerUser {
                        id: "e3000001-0000-4000-8000-000000000003".to_string(),
                        user_id: MEMBER.to_string(),
                        order: 1,
                    }],
                    holiday_calendar_id: None,
                },
            ],
            ..OnCallScheduleRecord::default()
        })
        .await?;

    // Schedule 2: covers only active hours, with future roster_off_hours_until.
    let future_until = t0() + Duration::hours(72);
    w.store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_office.to_string(),
            project_id: PROJ.to_string(),
            name: "2 Office hours".to_string(),
            timezone: Some("UTC".to_string()),
            covers_only_active_hours: true,
            roster_off_hours_until: Some(future_until),
            layers: vec![StoredScheduleLayer {
                id: layer_office.to_string(),
                name: "Office".to_string(),
                order: 1,
                config: LayerConfig {
                    start_date_time_of_layer: day1,
                    hand_off_time: day1,
                    rotation: RotationInterval::new(RotationUnit::Day, 1),
                    restriction_times: RestrictionTimes {
                        restriction_type: RestrictionType::Daily,
                        day_restriction_times: Some(DailyRestriction {
                            start_time: WallClockTime::new(8, 0, 0),
                            end_time: WallClockTime::new(16, 0, 0),
                        }),
                        weekly_restriction_times: Vec::new(),
                    },
                    timezone: Some("UTC".to_string()),
                },
                layer_users: vec![StoredScheduleLayerUser {
                    id: "e3000001-0000-4000-8000-000000000004".to_string(),
                    user_id: ADMIN.to_string(),
                    order: 1,
                }],
                holiday_calendar_id: None,
            }],
            ..OnCallScheduleRecord::default()
        })
        .await?;

    // Schedule 3: covers only active hours with 0 layers and expired roster_off_hours_until.
    w.store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_past.to_string(),
            project_id: PROJ.to_string(),
            name: "3 Past off hours".to_string(),
            timezone: Some("UTC".to_string()),
            covers_only_active_hours: true,
            roster_off_hours_until: Some(t0() - Duration::hours(1)),
            ..OnCallScheduleRecord::default()
        })
        .await?;

    // Global cover: Bob covers Alice on Day 1 11:00..14:00.
    w.store
        .upsert_override(StoredUserOverride {
            id: "e4000001-0000-4000-8000-000000000001".to_string(),
            project_id: PROJ.to_string(),
            record: UserOverrideRecord {
                override_user_id: ADMIN.to_string(),
                route_alerts_to_user_id: Some(MEMBER.to_string()),
                on_call_duty_policy_id: None,
                starts_at: day1 + Duration::hours(11),
                ends_at: day1 + Duration::hours(14),
            },
        })
        .await?;
    // Global skip: THIRD skipped on Day 2 09:00..17:00 -> handed to Alice with isSkip: true.
    w.store
        .upsert_override(StoredUserOverride {
            id: "e4000001-0000-4000-8000-000000000002".to_string(),
            project_id: PROJ.to_string(),
            record: UserOverrideRecord {
                override_user_id: THIRD.to_string(),
                route_alerts_to_user_id: None,
                on_call_duty_policy_id: None,
                starts_at: day2 + Duration::hours(9),
                ends_at: day2 + Duration::hours(17),
            },
        })
        .await?;
    // Policy-scoped override: must NOT affect the schedule timeline's base resolution.
    w.policy(0).await?;
    w.store
        .upsert_override(StoredUserOverride {
            id: "e4000001-0000-4000-8000-000000000003".to_string(),
            project_id: PROJ.to_string(),
            record: UserOverrideRecord {
                override_user_id: MEMBER.to_string(),
                route_alerts_to_user_id: Some(THIRD.to_string()),
                on_call_duty_policy_id: Some(POLICY.to_string()),
                starts_at: day1,
                ends_at: day1 + Duration::hours(9),
            },
        })
        .await?;

    let uri = format!(
        "/on-call-schedule-timeline?from={}&to={}",
        iso_ms(day1),
        iso_ms(day3)
    );
    let (status, body) = w.get(&uri, Who::Admin).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["totalScheduleCount"], 3);

    let s1 = &body["schedules"][0];
    assert_eq!(s1["scheduleId"], sched_clock);
    assert!(s1.get("onCallHours").is_none());
    assert!(s1.get("offHoursUntil").is_none());
    let shifts = s1["shifts"].as_array().ok_or("s1 shifts")?;
    assert_eq!(shifts.len(), 8, "shifts={shifts:?}");

    // Verify exact 8 wire keys on shift objects (no contentHash, no policies).
    let mut keys: Vec<&str> = shifts[0]
        .as_object()
        .ok_or("shift obj")?
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "end",
            "layerId",
            "layerName",
            "override",
            "shiftKey",
            "start",
            "userId",
            "userName",
        ]
    );

    // Shift 0: Fallback 00:00..09:00 (snapped from 08:59:59, policy-scoped override ignored).
    assert_eq!(shifts[0]["userId"], MEMBER);
    assert_eq!(shifts[0]["userName"], "Bob Berg");
    assert_eq!(shifts[0]["start"], iso_ms(day1));
    assert_eq!(shifts[0]["end"], iso_ms(day1 + Duration::hours(9)));
    assert_eq!(shifts[0]["layerId"], layer_fallback);
    assert_eq!(shifts[0]["layerName"], "Fallback");
    assert!(shifts[0]["override"].is_null());
    assert_eq!(
        shifts[0]["shiftKey"],
        format!("{sched_clock}:{}", day1.timestamp())
    );

    // Shift 2: Global cover 11:00..14:00 (Bob covering Alice; no `isSkip` key).
    assert_eq!(shifts[2]["userId"], MEMBER);
    assert_eq!(shifts[2]["userName"], "Bob Berg");
    assert_eq!(shifts[2]["start"], iso_ms(day1 + Duration::hours(11)));
    assert_eq!(shifts[2]["end"], iso_ms(day1 + Duration::hours(14)));
    assert_eq!(shifts[2]["layerId"], layer_daytime);
    assert_eq!(shifts[2]["layerName"], "Daytime");
    assert_eq!(
        shifts[2]["override"],
        json!({
            "originalUserId": ADMIN,
            "originalUserName": "Alice Andersson",
            "overrideStartsAt": iso_ms(day1 + Duration::hours(11)),
            "overrideEndsAt": iso_ms(day1 + Duration::hours(14)),
            "onCallDutyPolicyId": Value::Null,
        })
    );
    assert!(shifts[2]["override"].get("isSkip").is_none());

    // Shift 6: Day 2 09:00..17:00 global skip (THIRD skipped -> Alice with isSkip: true).
    assert_eq!(shifts[6]["userId"], ADMIN);
    assert_eq!(shifts[6]["userName"], "Alice Andersson");
    assert_eq!(shifts[6]["start"], iso_ms(day2 + Duration::hours(9)));
    assert_eq!(shifts[6]["end"], iso_ms(day2 + Duration::hours(17)));
    assert_eq!(
        shifts[6]["override"],
        json!({
            "originalUserId": THIRD,
            "originalUserName": "Unnamed user",
            "overrideStartsAt": iso_ms(day2 + Duration::hours(9)),
            "overrideEndsAt": iso_ms(day2 + Duration::hours(17)),
            "onCallDutyPolicyId": Value::Null,
            "isSkip": true,
        })
    );

    // Schedule 2: coversOnlyActiveHours = true carries clipped onCallHours and future offHoursUntil.
    let s2 = &body["schedules"][1];
    assert_eq!(s2["scheduleId"], sched_office);
    assert_eq!(
        s2["onCallHours"],
        json!([
            {
                "start": iso_ms(day1 + Duration::hours(8)),
                "end": iso_ms(day1 + Duration::hours(16)),
            },
            {
                "start": iso_ms(day2 + Duration::hours(8)),
                "end": iso_ms(day2 + Duration::hours(16)),
            },
        ])
    );
    assert_eq!(s2["offHoursUntil"], iso_ms(future_until));

    // Schedule 3: 0 layers -> empty onCallHours list, and expired offHoursUntil is omitted.
    let s3 = &body["schedules"][2];
    assert_eq!(s3["scheduleId"], sched_past);
    assert_eq!(s3["onCallHours"], json!([]));
    assert!(s3.get("offHoursUntil").is_none());

    // Caller with a team BLOCK on reading overrides still sees Bob's covering shift, but with
    // override provenance stripped to null.
    let no_ov_uid = "d3000001-0000-4000-8000-000000000001";
    w.auth.set_user_global_permissions(
        no_ov_uid,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    w.auth.set_user_tenant_permissions(
        no_ov_uid,
        PROJ,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::block("ReadOnCallDutyPolicyUserOverride"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let no_ov_jwt = w.auth.sign_user_jwt(&UserSessionClaims {
        user_id: no_ov_uid.to_string(),
        session_id: Some("session-no-ov".to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    let (status, restricted) = w
        .get_with_headers(
            &uri,
            &[
                ("authorization", &format!("Bearer {no_ov_jwt}")),
                (HEADER_PROJECT_ID, PROJ),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{restricted}");
    assert_eq!(restricted["schedules"][0]["shifts"][2]["userId"], MEMBER);
    assert_eq!(
        restricted["schedules"][0]["shifts"][2]["userName"],
        "Bob Berg"
    );
    assert!(restricted["schedules"][0]["shifts"][2]["override"].is_null());
    assert!(restricted["schedules"][0]["shifts"][6]["override"].is_null());
    Ok(())
}

/// Past `TIMELINE_MAX_SCHEDULES` (250), only the first 250 schedules by name are returned,
/// `totalScheduleCount` reports the full readable count, and `schedulesTruncated` is `true`.
#[tokio::test]
async fn the_timeline_caps_schedules_at_250_and_reports_total_count() -> TestResult {
    ou_domain_incidents::testing::in_memory(async {
        let w = world().await?;
        for idx in 0..252usize {
            w.store
                .upsert_schedule(OnCallScheduleRecord {
                    id: format!("f9000000-0000-4000-8000-{idx:012}"),
                    project_id: PROJ.to_string(),
                    name: format!("Schedule {idx:03}"),
                    ..OnCallScheduleRecord::default()
                })
                .await?;
        }
        let (status, body) = w
            .get(
                "/on-call-schedule-timeline?from=2026-06-01T00:00:00Z&to=2026-06-02T00:00:00Z",
                Who::Member,
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["schedules"].as_array().map(Vec::len), Some(250));
        assert_eq!(body["totalScheduleCount"], 252);
        assert_eq!(body["schedulesTruncated"], true);
        assert_eq!(body["schedules"][0]["scheduleName"], "Schedule 000");
        assert_eq!(body["schedules"][249]["scheduleName"], "Schedule 249");
        Ok::<_, Box<dyn std::error::Error>>(())
    })
    .await
}

ou_domain_incidents::twin_tests!(
    a_test_page_is_acknowledged_only_by_its_own_person_signed_in,
    a_test_page_is_written_before_it_is_sent_and_says_whom_it_reached,
    a_test_page_result_is_read_only_of_a_test_page_by_who_may_read_it,
    a_read_only_credential_sends_no_test_page_and_saves_no_ladder,
    time_logs_and_schedule_layers_ask_their_tables_permissions,
    a_policy_is_tested_by_who_may_edit_it_and_only_in_its_project,
    a_ladder_and_a_holiday_calendar_ask_who_may_change_them,
    pages_and_lines_are_stored_in_nodes_words,
    a_pager_that_says_why_a_page_did_not_go_out_is_left_to_say_it,
    a_server_that_cannot_page_says_no_page_went_out,
    a_page_is_passed_on_and_acknowledged_only_by_whom_it_pages,
    passing_on_is_refused_as_node_refuses_it,
    a_page_that_could_not_go_out_is_over,
    the_run_waits_for_whoever_else_is_on_the_level,
    a_page_from_a_level_the_run_moved_past_moves_nothing,
    passing_on_the_last_level_starts_the_policy_again_or_stops_it,
    passing_on_the_last_level_of_a_policy_that_does_not_repeat_ends_the_run,
    what_passing_on_came_to_is_told_from_where_the_run_is,
    passing_on_a_run_that_ended_while_the_page_went_out_moves_nothing,
    passing_on_a_run_somebody_else_moves_is_told_as_moved_past,
    passing_on_answers_for_each_run_of_the_record,
    a_page_route_names_its_record_exactly,
    an_override_ends_now_at_the_start_of_the_minute,
    an_override_is_ended_by_who_may_change_overrides,
    a_pass_that_reached_somebody_starts_again_past_empty_levels,
    a_run_that_reached_nobody_ends_saying_who_can_put_it_right,
    a_merged_page_counts_as_reaching_its_person,
    everybody_passing_it_on_ends_the_run_saying_so,
    a_level_whose_pages_could_not_go_out_is_passed_at_once,
    a_test_page_walks_the_levels_once_and_never_waits_for_hours,
    a_test_page_is_never_held_for_a_schedule_s_off_hours,
    a_page_merges_only_into_another_run_s_open_page_and_never_a_test_s,
    a_page_still_starting_stands_for_another_run_s,
    a_fire_drill_s_pages_never_merge,
    a_level_waits_as_long_as_it_did_when_it_started,
    the_next_level_is_read_from_where_the_run_s_level_is_now,
    a_deleted_level_is_followed_by_the_level_at_its_place,
    only_the_level_the_run_is_on_moves_it_on_undelivered,
    layers_are_saved_on_the_version_they_were_read_at,
    minutes_on_call_are_one_entry_a_person_as_the_page_lists_them,
    opening_an_acknowledge_link_acknowledges_nothing,
    a_holiday_calendar_is_read_now_as_the_refresher_reads_it,
    a_level_pages_its_people_its_teams_and_who_is_next_in_rotation,
    a_run_waits_for_the_first_schedule_to_begin_its_hours,
    the_schedule_reads_refuse_a_range_or_schedule_they_cannot_read,
    the_engine_answers_a_run_policy_or_page_it_cannot_find,
    a_pass_on_already_under_way_records_its_person_once,
    a_page_over_with_nothing_still_going_out_is_not_escalated,
    a_run_another_worker_moved_on_is_left_to_it,
    on_duty_lists_only_the_policies_that_page_the_caller,
    a_key_press_acknowledges_a_page_only_when_twilio_signed_it,
    a_key_press_is_refused_with_a_keypad_token_of_another_call,
    a_wrong_key_is_asked_again_twice_then_answered,
    a_key_press_of_2_escalates_the_page_from_the_call,
    page_links_answer_an_unknown_item_and_pass_on_by_keypad_or_button,
    a_ladder_applies_the_project_s_default_and_needs_a_step,
    a_server_on_a_shipped_secret_signs_its_pages_with_its_own_key,
    a_shipped_placeholder_passed_as_the_key_signs_nothing,
    reading_a_schedule_s_layers_takes_the_permission_to_read_them,
    the_timeline_serves_a_window_it_can_read,
    saving_layers_keeps_what_each_layer_is,
    a_layer_keeps_no_holidays_of_another_project,
    a_fire_drill_takes_the_permission_to_read_its_monitor,
    a_fire_drill_starts_for_a_failure_named_as_node_reads_it,
    acting_on_another_member_asks_who_may_send_them_a_setup_reminder,
    an_api_key_reads_no_person_s_on_call_and_is_asked_who_it_may_cover,
    readiness_reads_list_whom_they_find_in_order,
    a_setup_reminder_goes_to_a_person_with_a_profile_once_its_wait_is_over,
    a_setup_reminder_that_cannot_be_sent_says_so_in_nodes_words,
    previews_read_who_a_page_or_drill_would_reach,
    working_hours_that_never_begin_hold_nothing,
    a_layer_reads_its_calendar_s_holidays_in_its_schedule_s_zone,
    readiness_wire_shape_caching_refresh_pagination_and_batch_throttle,
    keypad_acknowledge_cas_concurrency_race_with_escalation_and_twilio_health,
    link_pages_render_branded_html_record_details_levels_already_acked_and_observer_pages,
    fire_drill_derives_policies_from_monitor_marks_may_test_and_honours_walks_escalation,
    the_timeline_enforces_auth_plan_and_table_permissions,
    the_timeline_returns_empty_project_and_sorted_schedules_with_teams_and_roster,
    the_timeline_resolves_shifts_overrides_seam_normalization_and_on_call_hours,
);
