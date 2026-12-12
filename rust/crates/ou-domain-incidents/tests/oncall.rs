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
    ExecutionLogRecord, OnCallDutyPolicyStatus, StartExecutionRequest, TriggeredRecordKind,
    UserNotificationExecutionStatus, UserOnCallLogRecord, UserOnCallLogTimelineRecord,
};
use ou_domain_incidents::state::{
    EscalationRuleRecord, InMemoryOnCallStore, IncidentsDomainState, ManualClock,
    OnCallPolicyRecord, OnCallStore, RecordingNotificationDispatcher,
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
const API_KEY: &str = "fefefefe-fefe-4fef-8fef-fefefefefe01";
const READ_ONLY_API_KEY: &str = "fefefefe-fefe-4fef-8fef-fefefefefe02";
const READ_ONLY_MCP: &str = "read-only-mcp-delegation";

const POLICY: &str = "22222222-2222-4222-8222-222222222222";
const RULE_1: &str = "55555555-5555-4555-8555-555555555551";
const RULE_2: &str = "55555555-5555-4555-8555-555555555552";
const RULE_3: &str = "55555555-5555-4555-8555-555555555553";
const INCIDENT: &str = "99999999-9999-4999-8999-999999999991";

const NOT_AUTHORIZED: &str = "You are not authorized to access this project's data.";
const READ_ONLY: &str = "This credential is read-only and cannot make changes.";
const API_KEY_REFUSED: &str = "This endpoint requires a signed-in user session, not an API key.";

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
    let roles: [(Who, &str, &str, &[&str]); 7] = [
        (Who::Admin, ADMIN, PROJ, &["ProjectOwner", "ProjectAdmin"]),
        (Who::Member, MEMBER, PROJ, &["ProjectMember"]),
        (Who::Third, THIRD, PROJ, &["ProjectMember"]),
        (Who::Viewer, VIEWER, PROJ, &["Viewer"]),
        (Who::Outsider, OUTSIDER, OTHER_PROJ, &["ProjectOwner"]),
        (Who::Responder, RESPONDER, PROJ, &["ReadProjectIncident"]),
        (Who::Editor, EDITOR, PROJ, &["EditProjectOnCallDutyPolicy"]),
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
    assert_eq!(message_of(&body), API_KEY_REFUSED);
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
    assert_eq!(message_of(&body), API_KEY_REFUSED);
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
        assert_eq!(message_of(&answer), API_KEY_REFUSED);
    }
    let (status, answer) = w
        .post("/paging-ladder/apply", Who::Outsider, ladder.clone())
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&answer), NOT_AUTHORIZED);
    Ok(())
}
