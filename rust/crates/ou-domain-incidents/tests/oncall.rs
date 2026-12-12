//! The on-call escalation engine (`escalation.rs`) and the on-call HTTP routes
//! (`oncall_api.rs`), pinned record by record to what the Node services they port do.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{DateTime, Duration, TimeZone, Utc};
use http_body_util::BodyExt;
use ou_base_api::{
    InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims,
    HEADER_MCP_DELEGATION, HEADER_PROJECT_ID,
};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_incidents::escalation::{
    ExecutionLogRecord, OnCallDutyPolicyStatus, PassOnOutcome, PassOnOutcomeKind, PassOnRefusal,
    StartExecutionRequest, TriggeredRecordKind, UserNotificationExecutionStatus,
    UserOnCallLogRecord, UserOnCallLogTimelineRecord,
};
use ou_domain_incidents::schedule_math::{
    DailyRestriction, HolidayDates, LayerConfig, RestrictionTimes, RestrictionType,
    RotationInterval, RotationUnit, ScheduleLayersSaveUtil, UserOverrideRecord, WallClockTime,
};
use ou_domain_incidents::state::{
    schedule_layers_state_of, EscalationRuleRecord, HolidayCalendarRecord, InMemoryOnCallStore,
    IncidentsDomainState, ManualClock, OnCallPolicyRecord, OnCallScheduleRecord, OnCallStore,
    OnCallTimeLogRecord, ReadinessMethodRecord, RecordingNotificationDispatcher,
    StoredScheduleLayer, StoredScheduleLayerUser, StoredUserOverride, UserReadinessProfile,
    READ_ONLY_CREDENTIAL_MESSAGE,
};
use serde_json::{json, Value};
use std::collections::HashMap;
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
    state: Arc<IncidentsDomainState>,
    store: Arc<InMemoryOnCallStore>,
    dispatcher: Arc<RecordingNotificationDispatcher>,
    clock: Arc<ManualClock>,
    sessions: HashMap<Who, String>,
}

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
        .single()
        .unwrap_or_default()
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
    let (state, _incidents, store, dispatcher, _transcripts, clock) =
        IncidentsDomainState::in_memory(auth, "enc-secret");
    clock.set(t0());
    let app = ou_domain_incidents::build_router(Arc::clone(&state));
    Ok(World {
        app,
        state,
        store,
        dispatcher,
        clock,
        sessions,
    })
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

    async fn post(&self, uri: &str, who: Who, body: Value) -> Answer {
        self.send(Method::POST, uri, who, Some(body)).await
    }

    async fn policy(&self, repeat_times: u32) -> TestResult {
        self.store
            .upsert_policy(OnCallPolicyRecord {
                id: POLICY.to_string(),
                project_id: PROJ.to_string(),
                name: "Primary".to_string(),
                repeat_policy_if_no_one_acknowledges: repeat_times > 0,
                repeat_policy_if_no_one_acknowledges_no_of_times: repeat_times,
                working_hours: None,
                working_hours_timezone: None,
                working_hours_holiday_calendar_id: None,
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
                working_hours: None,
                working_hours_timezone: None,
                working_hours_holiday_calendar_id: None,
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
                timezone: Some("UTC".to_string()),
                methods: vec![ReadinessMethodRecord {
                    method_id: format!("push-{user_id}"),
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

// ============================================================================
// Test pages answered from the On-Call app (OnCallTestPageAPI.ts)
// ============================================================================

const TEST_PAGE_MESSAGE_NOT_FOUND: &str = "This test page was not found. It may have been sent to you in another project, or to somebody else.";

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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
        ("/paging-ladder/apply-default", json!({})),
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

#[tokio::test]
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

    // A project member edits a schedule's layers; who may only edit policies does not.
    let schedule = w.schedule(&[ADMIN, MEMBER]).await?;
    let version = ScheduleLayersSaveUtil::get_version(&schedule_layers_state_of(&schedule));
    let save = json!({ "version": version, "layers": schedule.layers });
    let uri = format!("/on-call-duty-policy-schedule/{SCHEDULE}/save-layers");
    let (status, body) = w.post(&uri, Who::Editor, save.clone()).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        message_of(&body),
        "You do not have permission to edit schedule layers."
    );
    let (status, body) = w.post(&uri, Who::Member, save).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

#[tokio::test]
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

#[tokio::test]
async fn a_policy_is_tested_by_who_may_edit_it_and_only_in_its_project() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[THIRD]).await?;
    w.foreign_policy().await?;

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
    let drill = json!({ "monitorId": MONITOR, "onCallDutyPolicyIds": [POLICY] });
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
    let (status, body) = w
        .post(
            "/on-call-test-page/fire-drill/start",
            Who::Admin,
            json!({ "monitorId": MONITOR, "onCallDutyPolicyIds": [POLICY, FOREIGN_POLICY] }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    assert!(w.store.list_execution_logs(PROJ).await?.is_empty());
    assert!(w.store.list_execution_logs(OTHER_PROJ).await?.is_empty());
    assert!(w.dispatcher.sent().is_empty());

    // A project member may edit policies, so tests one, and drills it.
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

#[tokio::test]
async fn a_ladder_and_a_holiday_calendar_ask_who_may_change_them() -> TestResult {
    let w = world().await?;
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

#[tokio::test]
async fn pages_and_lines_are_stored_in_nodes_words() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let first = w.start(INCIDENT).await?;
    // A second run about the same incident finds MEMBER paged already.
    let second = w.start(INCIDENT).await?;
    let merged = w.pages(&second.id).await?;
    assert_eq!(merged.len(), 1);
    assert_eq!(serde_json::to_value(merged[0].status)?, "Already Paged");
    assert_eq!(
        line_statuses(&w, &second.id, MEMBER).await?,
        ["Already Paged"]
    );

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
    assert_eq!(wire["acknowledgedAt"], json!(t0()));
    assert_eq!(
        line_statuses(&w, &first.id, THIRD).await?,
        ["Notification Sent", "Successfully Acknowledged"]
    );

    // A page that cannot be delivered is an error.
    w.dispatcher.set_user_undeliverable(MEMBER, true);
    let third = w.start("99999999-9999-4999-8999-999999999992").await?;
    let pages = w.pages(&third.id).await?;
    let failed = pages
        .iter()
        .find(|p| p.user_id == MEMBER)
        .ok_or("no page")?;
    assert_eq!(serde_json::to_value(failed.status)?, "Error");
    Ok(())
}

// ============================================================================
// Passing a page on, and acknowledging it (OnCallPagePassOn.ts, OnCallPagePassOnAPI.ts)
// ============================================================================

const NOT_PAGED_SENTENCE: &str = "You are not being paged about this right now.";

#[tokio::test]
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
    assert_eq!(
        body,
        json!({ "pages": [{
            "executionLogId": run.id,
            "preview": {
                "outcome": "NextRulePaged",
                "isPreview": true,
                "levelChoices": [{ "escalationRuleId": RULE_2, "order": 2, "name": "Level 2" }],
            },
        }] })
    );
    let (status, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    let answer = &body["answers"][0];
    assert_eq!(body["answers"].as_array().map(Vec::len), Some(1));
    assert_eq!(answer["passedOn"], true);
    assert_eq!(answer["executionLogId"], run.id);
    assert_eq!(
        answer["result"],
        json!({ "outcome": "NextRulePaged", "isPreview": false })
    );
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

#[tokio::test]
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
        UserNotificationExecutionStatus::Executing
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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
        json!({ "outcome": "PolicyStartedAgain", "isPreview": true })
    );
    let (_, body) = w.pass_on(Who::Third, json!({})).await?;
    assert_eq!(outcome_of(&body["answers"][0]), "PolicyStartedAgain");
    let again = w.run(&run.id).await?;
    assert_eq!(again.executed_policy_repeats, 1);
    assert_eq!(
        again.last_executed_escalation_rule_id.as_deref(),
        Some(RULE_1)
    );

    // Without one, the run ends.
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
        json!({ "outcome": "PagingStopped", "isPreview": true })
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

#[tokio::test]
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

#[tokio::test]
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
            working_hours: None,
            working_hours_timezone: None,
            working_hours_holiday_calendar_id: None,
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

#[tokio::test]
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
        format!(
            "/on-call-schedule-timeline?scheduleId={SCHEDULE}&startsAt=2026-06-01T00:00:00Z&endsAt=2026-06-02T00:00:00Z"
        ),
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
        json!({ "canAddForSelf": false, "canAddForOthers": true, "userId": null })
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
        json!({ "canAddForSelf": true, "canAddForOthers": false, "userId": MEMBER })
    );
    Ok(())
}

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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
            working_hours: None,
            working_hours_timezone: None,
            working_hours_holiday_calendar_id: None,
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
    let (status, body) = w
        .post(
            "/on-call-test-page/fire-drill/start",
            Who::Admin,
            json!({ "monitorId": MONITOR, "onCallDutyPolicyIds": [POLICY, FOREIGN_POLICY] }),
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
            UserNotificationExecutionStatus::Executing,
            UserNotificationExecutionStatus::Executing
        ]
    );
    assert_eq!(w.dispatcher.sent().len(), 2);
    Ok(())
}

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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
        .report_level_undelivered(&run.id, RULE_1)
        .await?;
    assert!(!ignored.claimed);
    assert_eq!(ignored.executed_rule_id.as_deref(), Some(RULE_2));
    assert_eq!(w.dispatcher.sent().len(), 2);
    // The level it is on: the next level is paged at once.
    let moved = w
        .state
        .escalation_engine
        .report_level_undelivered(&run.id, RULE_2)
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
        .report_level_undelivered(sent["executionLogId"].as_str().ok_or("run")?, RULE_1)
        .await?;
    assert!(!test.claimed);
    assert_eq!(test.executed_rule_id.as_deref(), Some(RULE_1));
    Ok(())
}

// ============================================================================
// Saving a schedule's layers (ScheduleLayersSave.ts)
// ============================================================================

#[tokio::test]
async fn layers_are_saved_on_the_version_they_were_read_at() -> TestResult {
    let w = world().await?;
    let schedule = w.schedule(&[ADMIN, MEMBER]).await?;
    let version = ScheduleLayersSaveUtil::get_version(&schedule_layers_state_of(&schedule));
    let uri = format!("/on-call-duty-policy-schedule/{SCHEDULE}/save-layers");

    // Saved changes are sent with the version they were made to, as Node names it.
    let (status, body) = w
        .post(
            &uri,
            Who::Member,
            json!({ "basedOnVersion": version, "layers": schedule.layers }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = w
        .post(&uri, Who::Member, json!({ "layers": schedule.layers }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        "Send basedOnVersion: the version of the layers your changes were made to. Read the layers again and send the version they are at."
    );
    let (status, _) = w
        .post(
            &uri,
            Who::Member,
            json!({ "basedOnVersion": "  ", "layers": schedule.layers }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = w
        .post(
            &uri,
            Who::Member,
            json!({ "basedOnVersion": "v".repeat(201), "layers": schedule.layers }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Changes made to layers that changed since are refused first, whoever sends them.
    let (status, body) = w
        .post(
            &uri,
            Who::Editor,
            json!({ "basedOnVersion": "stale", "layers": schedule.layers }),
        )
        .await?;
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
    assert_eq!(message_of(&body), "On-call schedule not found.");
    Ok(())
}

#[tokio::test]
async fn working_hours_that_never_begin_hold_nothing() -> TestResult {
    let w = world().await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let hours = |from: u32, to: u32| RestrictionTimes {
        restriction_type: RestrictionType::Daily,
        day_restriction_times: Some(DailyRestriction {
            start_time: WallClockTime::new(from, 0, 0),
            end_time: WallClockTime::new(to, 0, 0),
        }),
        weekly_restriction_times: Vec::new(),
    };
    let policy = |working_hours: RestrictionTimes| OnCallPolicyRecord {
        id: POLICY.to_string(),
        project_id: PROJ.to_string(),
        name: "Checkout".to_string(),
        repeat_policy_if_no_one_acknowledges: false,
        repeat_policy_if_no_one_acknowledges_no_of_times: 0,
        working_hours: Some(working_hours),
        working_hours_timezone: Some("UTC".to_string()),
        working_hours_holiday_calendar_id: None,
        owner_team_ids: Vec::new(),
    };

    // Outside its hours, a run waits for them to begin.
    w.store.upsert_policy(policy(hours(11, 17))).await?;
    let held = w.start(INCIDENT).await?;
    assert_eq!(held.status, OnCallDutyPolicyStatus::Waiting);
    assert_eq!(held.wait_until, Some(t0() + Duration::hours(1)));
    assert!(w.dispatcher.sent().is_empty());

    // A window that ends where it starts never opens: the run pages right away.
    w.store.upsert_policy(policy(hours(9, 9))).await?;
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

#[tokio::test]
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

#[tokio::test]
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

    // Opened - by a mail scanner, say - it shows the page whose button acknowledges.
    let (status, page) = w.send(Method::GET, &uri, Who::Anonymous, None).await?;
    assert_eq!(status, StatusCode::OK);
    let page = page.as_str().ok_or("not a page")?;
    assert!(page.contains(&format!(
        "<form method=\"POST\" action=\"/user-notification-log-timeline/acknowledge/{}\">",
        item.id
    )));
    let still = w.run(&run.id).await?;
    assert_eq!(still.status, OnCallDutyPolicyStatus::Executing);
    assert!(still.acknowledged_at.is_none());

    // Its button acknowledges.
    let (status, body) = w.send(Method::POST, &uri, Who::Anonymous, None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["acknowledged"], true);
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

#[tokio::test]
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
    let juneteenth = HolidayDates {
        name: Some("Juneteenth".to_string()),
        starts_at: t0() + Duration::days(18),
        ends_at: t0() + Duration::days(19),
    };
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
    assert_eq!(body["lastReadError"], "The link answered 404.");
    assert_eq!(body["nextReadAt"], json!(later + Duration::minutes(60)));
    let stored = w
        .store
        .get_holiday_calendar(CALENDAR)
        .await?
        .ok_or("no calendar")?;
    assert_eq!(stored.holidays.len(), 1);
    Ok(())
}
