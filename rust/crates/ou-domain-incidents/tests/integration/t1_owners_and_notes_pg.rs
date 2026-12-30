//! Live-PostgreSQL regression tests for:
//! - #21642: owners picked while creating private / restricted-read records (incidents, alerts,
//!   episodes, scheduled maintenance) are saved on the creator's behalf instead of dropped;
//! - #21645: refused escalation rule creates with unknown/cross-project/unauthorized targets
//!   leave no partial rule behind;
//! - #21648: legacy `internalNote` on alert state changes and untrimmed Markdown notes.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
};
use ou_db_pg::{
    PermissionScope, PgHookRegistry, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111201";
const ELSEWHERE: &str = "11111111-1111-4111-8111-111111111202";
const ADA: &str = "22222222-2222-4222-8222-222222222201";
const BO: &str = "22222222-2222-4222-8222-222222222202";
const STRANGER: &str = "22222222-2222-4222-8222-222222222203";
const MASTER: &str = "22222222-2222-4222-8222-222222222204";
const TEAM_A: &str = "33333333-3333-4333-8333-333333333201";
const THEIR_TEAM: &str = "33333333-3333-4333-8333-333333333202";
const LABEL_A: &str = "44444444-4444-4444-8444-444444444201";
const INC_SEV: &str = "55555555-5555-4555-8555-555555555201";
const INC_STATE_CREATED: &str = "55555555-5555-4555-8555-555555555202";
const INC_STATE_ACK: &str = "55555555-5555-4555-8555-555555555203";
const ALERT_SEV: &str = "66666666-6666-4666-8666-666666666201";
const ALERT_STATE_CREATED: &str = "66666666-6666-4666-8666-666666666202";
const ALERT_STATE_ACK: &str = "66666666-6666-4666-8666-666666666203";
const MAINT_STATE_SCHED: &str = "77777777-7777-4777-8777-777777777201";
const POLICY: &str = "88888888-8888-4888-8888-888888888201";
const SCHEDULE_A: &str = "88888888-8888-4888-8888-888888888202";
const THEIR_SCHEDULE: &str = "88888888-8888-4888-8888-888888888203";

struct TestServer {
    _db: TestPgDatabase,
    pool: PgPool,
    auth: Arc<InMemoryAuthResolver>,
    app: Router,
}

impl TestServer {
    async fn start() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version") VALUES
                 ('{ADA}', 'Ada', 'ada@example.com', 'ada', 1),
                 ('{BO}', 'Bo', 'bo@example.com', 'bo', 1),
                 ('{STRANGER}', 'Cy', 'cy@example.com', 'cy', 1),
                 ('{MASTER}', 'Ma', 'ma@example.com', 'ma', 1);
               INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES
                 ('{PROJECT}', 'Acme', 'acme', 1),
                 ('{ELSEWHERE}', 'Globex', 'globex', 1);
               INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES
                 ('{TEAM_A}', '{PROJECT}', 'Ops', 'ops', 1),
                 ('{THEIR_TEAM}', '{ELSEWHERE}', 'Theirs', 'theirs', 1);
               INSERT INTO "TeamMember" ("projectId", "teamId", "userId", "hasAcceptedInvitation", "version") VALUES
                 ('{PROJECT}', '{TEAM_A}', '{ADA}', TRUE, 1),
                 ('{PROJECT}', '{TEAM_A}', '{BO}', TRUE, 1),
                 ('{ELSEWHERE}', '{THEIR_TEAM}', '{STRANGER}', TRUE, 1);
               INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version") VALUES
                 ('{LABEL_A}', '{PROJECT}', 'Payments', 'payments', '#ff0000', 1);
               INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version") VALUES
                 ('{INC_SEV}', '{PROJECT}', 'Critical', 'critical', '#ff0000', 1, 1);
               INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "version") VALUES
                 ('{INC_STATE_CREATED}', '{PROJECT}', 'Identified', 'identified', '#ff0000', 1, TRUE, FALSE, 1),
                 ('{INC_STATE_ACK}', '{PROJECT}', 'Acknowledged', 'acknowledged', '#ffaa00', 2, FALSE, TRUE, 1);
               INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version") VALUES
                 ('{ALERT_SEV}', '{PROJECT}', 'Critical', 'critical', '#ff0000', 1, 1);
               INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "version") VALUES
                 ('{ALERT_STATE_CREATED}', '{PROJECT}', 'Triggered', '#ff0000', 1, TRUE, FALSE, 1),
                 ('{ALERT_STATE_ACK}', '{PROJECT}', 'Acknowledged', '#ffaa00', 2, FALSE, TRUE, 1);
               INSERT INTO "ScheduledMaintenanceState" ("_id", "projectId", "name", "slug", "color", "order", "isScheduledState", "version") VALUES
                 ('{MAINT_STATE_SCHED}', '{PROJECT}', 'Scheduled', 'scheduled', '#0000ff', 1, TRUE, 1);
               INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version") VALUES
                 ('{POLICY}', '{PROJECT}', 'Primary', 'primary', 1);
               INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "version") VALUES
                 ('{SCHEDULE_A}', '{PROJECT}', 'Primary Schedule', 'primary-schedule', 1),
                 ('{THEIR_SCHEDULE}', '{ELSEWHERE}', 'Other Schedule', 'other-schedule', 1);"#
        )))
        .execute(&pool)
        .await?;

        let auth = Arc::new(InMemoryAuthResolver::new("t1-owners-and-notes-secret"));
        for pid in [PROJECT, ELSEWHERE] {
            auth.add_project(ProjectAuthState {
                project_id: pid.to_string(),
                is_blocked: false,
                current_plan: Some(PlanType::Enterprise),
                is_subscription_unpaid: false,
                requires_sso: false,
            });
        }
        let mut hooks = PgHookRegistry::new();
        register_base_model_hooks(&mut hooks, &ModelHookDeps::default())?;
        register_model_hooks(
            &mut hooks,
            &IncidentsHookDeps::default().with_postgres(pool.clone()),
        )?;
        let app = BaseApiRouter::build(BaseApiConfig {
            executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            auth_resolver: auth.clone(),
            service_config: PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        });
        Ok(Some(Self {
            _db: db,
            pool,
            auth,
            app,
        }))
    }

    fn user_token(
        &self,
        user_id: &str,
        permissions: Vec<UserPermission>,
        is_master_admin: bool,
    ) -> TestResult<String> {
        self.auth.set_user_global_permissions(
            user_id,
            UserGlobalAccessPermission {
                project_ids: vec![PROJECT.to_string()],
                global_permissions: ["Public", "User", "CurrentUser"].map(String::from).to_vec(),
            },
        );
        self.auth.set_user_tenant_permissions(
            user_id,
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
            vec![TEAM_A.to_string()],
        );
        Ok(self.auth.sign_user_jwt(&UserSessionClaims {
            user_id: user_id.to_string(),
            session_id: None,
            is_master_admin,
            exp: None,
        })?)
    }

    fn api_key(&self, permissions: Vec<UserPermission>) -> String {
        let key = Uuid::new_v4();
        self.auth.add_project_api_key(
            key,
            PROJECT.to_string(),
            Uuid::new_v4().to_string(),
            "Incident Creator Key",
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
            false,
        );
        key.to_string()
    }

    async fn post_as_user(
        &self,
        path: &str,
        token: &str,
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let req = Request::builder()
            .method("POST")
            .uri(format!("/api{path}"))
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .header("tenantid", PROJECT)
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let resp = self.app.clone().oneshot(req).await?;
        let status = resp.status();
        let bytes = resp.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    async fn post_as_key(
        &self,
        path: &str,
        key: &str,
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let req = Request::builder()
            .method("POST")
            .uri(format!("/api{path}"))
            .header("content-type", "application/json")
            .header("apikey", key)
            .header("tenantid", PROJECT)
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let resp = self.app.clone().oneshot(req).await?;
        let status = resp.status();
        let bytes = resp.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }
}

/// #21642: owners picked on create (`miscDataProps.ownerTeams` / `ownerUsers`) must be persisted
/// when the creator's own read permission does not yet reach the new record (private records
/// created by a Project Member or API key, or public records under label/owned-limited reads),
/// while cross-project teams remain skipped.
#[tokio::test]
async fn picked_owners_survive_create_when_creator_cannot_read_new_record() -> TestResult {
    let Some(server) = TestServer::start().await? else {
        return Ok(());
    };
    let member_ada = server.user_token(ADA, vec![UserPermission::allow("ProjectMember")], false)?;
    let member_bo = server.user_token(BO, vec![UserPermission::allow("ProjectMember")], false)?;

    // 1. Project Member creates a private Incident with ownerTeams=[TEAM_A, THEIR_TEAM] and
    //    ownerUsers=[BO]: TEAM_A and BO are added (THEIR_TEAM skipped), and BO can open it.
    let (status, inc) = server
        .post_as_user(
            "/incident",
            &member_ada,
            json!({
                "data": {
                    "title": "Private incident",
                    "description": "Confidential",
                    "incidentSeverityId": INC_SEV,
                    "isPrivate": true,
                },
                "miscDataProps": {
                    "ownerTeams": [TEAM_A, THEIR_TEAM],
                    "ownerUsers": [BO],
                }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{inc}");
    let inc_id = inc["_id"].as_str().ok_or("incident _id")?;
    let team_owners: Vec<String> = sqlx::query_scalar(
        r#"SELECT "teamId"::text FROM "IncidentOwnerTeam" WHERE "incidentId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_all(&server.pool)
    .await?;
    assert_eq!(team_owners, vec![TEAM_A.to_string()]);
    let user_owners: Vec<String> = sqlx::query_scalar(
        r#"SELECT "userId"::text FROM "IncidentOwnerUser" WHERE "incidentId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_all(&server.pool)
    .await?;
    assert!(user_owners.contains(&BO.to_string()), "{user_owners:?}");
    let (bo_status, bo_inc) = server
        .post_as_user(
            &format!("/incident/{inc_id}/get-item"),
            &member_bo,
            json!({}),
        )
        .await?;
    assert_eq!(
        bo_status,
        StatusCode::OK,
        "owner BO must open private incident: {bo_inc}"
    );

    // 2. Private Alert, IncidentEpisode, and AlertEpisode created by Project Member keep picked owners.
    let (status, alert) = server
        .post_as_user(
            "/alert",
            &member_ada,
            json!({
                "data": {
                    "title": "Private alert",
                    "description": "Confidential",
                    "alertSeverityId": ALERT_SEV,
                    "isPrivate": true,
                },
                "miscDataProps": { "ownerTeams": [TEAM_A], "ownerUsers": [BO] }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{alert}");
    let alert_id = alert["_id"].as_str().ok_or("alert _id")?;
    let alert_teams: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AlertOwnerTeam" WHERE "alertId" = $1::uuid AND "teamId" = $2::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .bind(TEAM_A)
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(alert_teams, 1);
    let (bo_status, _) = server
        .post_as_user(
            &format!("/alert/{alert_id}/get-item"),
            &member_bo,
            json!({}),
        )
        .await?;
    assert_eq!(bo_status, StatusCode::OK);

    let (status, inc_ep) = server
        .post_as_user(
            "/incident-episode",
            &member_ada,
            json!({
                "data": {
                    "title": "Private incident episode",
                    "incidentSeverityId": INC_SEV,
                    "isPrivate": true,
                },
                "miscDataProps": { "ownerTeams": [TEAM_A], "ownerUsers": [BO] }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{inc_ep}");
    let inc_ep_id = inc_ep["_id"].as_str().ok_or("inc_ep _id")?;
    let (bo_status, _) = server
        .post_as_user(
            &format!("/incident-episode/{inc_ep_id}/get-item"),
            &member_bo,
            json!({}),
        )
        .await?;
    assert_eq!(bo_status, StatusCode::OK);

    let (status, alert_ep) = server
        .post_as_user(
            "/alert-episode",
            &member_ada,
            json!({
                "data": {
                    "title": "Private alert episode",
                    "alertSeverityId": ALERT_SEV,
                    "isPrivate": true,
                },
                "miscDataProps": { "ownerTeams": [TEAM_A], "ownerUsers": [BO] }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{alert_ep}");
    let alert_ep_id = alert_ep["_id"].as_str().ok_or("alert_ep _id")?;
    let (bo_status, _) = server
        .post_as_user(
            &format!("/alert-episode/{alert_ep_id}/get-item"),
            &member_bo,
            json!({}),
        )
        .await?;
    assert_eq!(bo_status, StatusCode::OK);

    // 3. Project API key creating a private Incident keeps picked ownerTeams.
    let key = server.api_key(vec![
        UserPermission::allow("CreateProjectIncident"),
        UserPermission::allow("ReadProjectIncident"),
        UserPermission::allow("CreateIncidentOwnerTeam"),
        UserPermission::allow("ReadProjectTeam"),
        UserPermission::allow("ReadProjectIncidentSeverity"),
        UserPermission::allow("ReadProjectIncidentState"),
    ]);
    let (status, key_inc) = server
        .post_as_key(
            "/incident",
            &key,
            json!({
                "data": {
                    "title": "API key private incident",
                    "description": "Secret",
                    "incidentSeverityId": INC_SEV,
                    "isPrivate": true,
                },
                "miscDataProps": { "ownerTeams": [TEAM_A] }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{key_inc}");
    let key_inc_id = key_inc["_id"].as_str().ok_or("key_inc _id")?;
    let key_teams: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentOwnerTeam" WHERE "incidentId" = $1::uuid AND "teamId" = $2::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(key_inc_id)
    .bind(TEAM_A)
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(key_teams, 1);

    // 4. Label-limited reader creating a public incident without that label keeps picked ownerTeams.
    let label_limited = server.user_token(
        ADA,
        vec![
            UserPermission::allow("CreateProjectIncident"),
            UserPermission::allow("ReadProjectIncident")
                .with_labels([LABEL_A])
                .with_scope(PermissionScope::Labels),
            UserPermission::allow("CreateIncidentOwnerTeam"),
            UserPermission::allow("ReadProjectTeam"),
            UserPermission::allow("ReadProjectIncidentSeverity"),
            UserPermission::allow("ReadProjectIncidentState"),
        ],
        false,
    )?;
    let (status, lbl_inc) = server
        .post_as_user(
            "/incident",
            &label_limited,
            json!({
                "data": {
                    "title": "Unlabelled public incident",
                    "description": "Body",
                    "incidentSeverityId": INC_SEV,
                },
                "miscDataProps": { "ownerTeams": [TEAM_A] }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{lbl_inc}");
    let lbl_inc_id = lbl_inc["_id"].as_str().ok_or("lbl_inc _id")?;
    let lbl_teams: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentOwnerTeam" WHERE "incidentId" = $1::uuid AND "teamId" = $2::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(lbl_inc_id)
    .bind(TEAM_A)
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(lbl_teams, 1);

    // 5. Owned-limited reader creating ScheduledMaintenance keeps picked ownerTeams.
    let owned_maint = server.user_token(
        ADA,
        vec![
            UserPermission::allow("CreateProjectScheduledMaintenance"),
            UserPermission::allow("ReadProjectScheduledMaintenance")
                .with_scope(PermissionScope::Owned),
            UserPermission::allow("CreateScheduledMaintenanceOwnerTeam"),
            UserPermission::allow("ReadProjectTeam"),
            UserPermission::allow("ReadProjectScheduledMaintenanceState"),
        ],
        false,
    )?;
    let (status, maint) = server
        .post_as_user(
            "/scheduled-maintenance",
            &owned_maint,
            json!({
                "data": {
                    "title": "Planned upgrade",
                    "description": "DB upgrade",
                    "startsAt": "2027-06-01T10:00:00.000Z",
                    "endsAt": "2027-06-01T11:00:00.000Z",
                    "currentScheduledMaintenanceStateId": MAINT_STATE_SCHED,
                },
                "miscDataProps": { "ownerTeams": [TEAM_A] }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{maint}");
    let maint_id = maint["_id"].as_str().ok_or("maint _id")?;
    let maint_teams: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ScheduledMaintenanceOwnerTeam" WHERE "scheduledMaintenanceId" = $1::uuid AND "teamId" = $2::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(maint_id)
    .bind(TEAM_A)
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(maint_teams, 1);

    Ok(())
}

/// #21645: creating an escalation rule with an unknown, cross-project, or unauthorized user, team,
/// or schedule refuses the whole request and leaves zero orphan rule rows behind.
#[tokio::test]
async fn refused_escalation_rule_targets_leave_no_orphan_level() -> TestResult {
    let Some(server) = TestServer::start().await? else {
        return Ok(());
    };
    let owner = server.user_token(ADA, vec![UserPermission::allow("ProjectOwner")], false)?;
    let master = server.user_token(MASTER, vec![], true)?;
    let no_user_perm = server.user_token(
        BO,
        vec![
            UserPermission::allow("ReadProjectOnCallDutyPolicy"),
            UserPermission::allow("CreateProjectOnCallDutyPolicyEscalationRule"),
            UserPermission::allow("ReadProjectOnCallDutyPolicyEscalationRule"),
        ],
        false,
    )?;

    let unknown = "11111111-1111-4111-8111-111111111999";
    for (token, misc, expected_status) in [
        (
            owner.as_str(),
            json!({ "users": [ADA, unknown] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            owner.as_str(),
            json!({ "users": [ADA, STRANGER] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            owner.as_str(),
            json!({ "teams": [TEAM_A, THEIR_TEAM] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            owner.as_str(),
            json!({ "onCallSchedules": [SCHEDULE_A, THEIR_SCHEDULE] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            owner.as_str(),
            json!({ "nextInRotationSchedules": [SCHEDULE_A, THEIR_SCHEDULE] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            master.as_str(),
            json!({ "users": [ADA, STRANGER] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            no_user_perm.as_str(),
            json!({ "users": [ADA] }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (status, answer) = server
            .post_as_user(
                "/on-call-duty-policy-escalation-rule",
                token,
                json!({
                    "data": {
                        "onCallDutyPolicyId": POLICY,
                        "name": "First",
                        "escalateAfterInMinutes": 30,
                    },
                    "miscDataProps": misc,
                }),
            )
            .await?;
        assert_eq!(status, expected_status, "{misc} -> {answer}");
    }

    let rules_left: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRule" WHERE "onCallDutyPolicyId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(POLICY)
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(
        rules_left, 0,
        "refused creates must leave zero escalation rules"
    );

    // Re-submitting with valid users creates a single Level 1 with both users.
    let (status, created) = server
        .post_as_user(
            "/on-call-duty-policy-escalation-rule",
            &owner,
            json!({
                "data": {
                    "onCallDutyPolicyId": POLICY,
                    "name": "First",
                    "escalateAfterInMinutes": 30,
                },
                "miscDataProps": { "users": [ADA, BO] },
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["order"], json!(1));
    let rule_id = created["_id"].as_str().ok_or("rule _id")?;
    let rule_users: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleUser" WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(rule_id)
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(rule_users, 2);

    Ok(())
}

/// #21648: `internalNote` on alert state changes creates an `AlertInternalNote`, both
/// `internalNote` and `privateNote` are saved when both are sent, permission refusal blocks the
/// state change whole, and leading spaces in Markdown notes are preserved.
#[tokio::test]
async fn alert_state_change_honors_legacy_internal_note_and_preserves_markdown_indent() -> TestResult
{
    let Some(server) = TestServer::start().await? else {
        return Ok(());
    };
    let owner = server.user_token(ADA, vec![UserPermission::allow("ProjectOwner")], false)?;
    let no_note_perm = server.user_token(
        BO,
        vec![
            UserPermission::allow("ReadProjectAlert"),
            UserPermission::allow("CreateAlertStateTimeline"),
            UserPermission::allow("ReadProjectAlertState"),
        ],
        false,
    )?;

    // Create two alerts.
    let create_alert = |title: &str| {
        json!({
            "data": {
                "title": title,
                "description": "Desc",
                "alertSeverityId": ALERT_SEV,
            }
        })
    };
    let (s1, a1) = server
        .post_as_user("/alert", &owner, create_alert("Alert 1"))
        .await?;
    assert_eq!(s1, StatusCode::OK, "{a1}");
    let a1_id = a1["_id"].as_str().ok_or("a1 _id")?;

    let (s2, a2) = server
        .post_as_user("/alert", &owner, create_alert("Alert 2"))
        .await?;
    assert_eq!(s2, StatusCode::OK, "{a2}");
    let a2_id = a2["_id"].as_str().ok_or("a2 _id")?;

    // 1. Caller without internal-note permission is refused whole when sending `internalNote`.
    let (status, refused) = server
        .post_as_user(
            "/alert-state-timeline",
            &no_note_perm,
            json!({
                "data": { "alertId": a1_id, "alertStateId": ALERT_STATE_ACK },
                "miscDataProps": { "internalNote": "    code by internalNote" }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    let state_after_refusal: String = sqlx::query_scalar(
        r#"SELECT "currentAlertStateId"::text FROM "Alert" WHERE "_id" = $1::uuid"#,
    )
    .bind(a1_id)
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(state_after_refusal, ALERT_STATE_CREATED);

    // 2. Owner sending `internalNote` with leading spaces persists exact untrimmed text.
    let indented = "    code by internalNote\n    line 2";
    let (status, ok1) = server
        .post_as_user(
            "/alert-state-timeline",
            &owner,
            json!({
                "data": { "alertId": a1_id, "alertStateId": ALERT_STATE_ACK },
                "miscDataProps": { "internalNote": indented }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ok1}");
    let notes1: Vec<String> = sqlx::query_scalar(
        r#"SELECT "note" FROM "AlertInternalNote" WHERE "alertId" = $1::uuid AND "deletedAt" IS NULL ORDER BY "createdAt" ASC"#,
    )
    .bind(a1_id)
    .fetch_all(&server.pool)
    .await?;
    assert_eq!(notes1, vec![indented.to_string()]);

    // 3. Sending both `internalNote` and `privateNote` posts both notes without trimming.
    let (status, ok2) = server
        .post_as_user(
            "/alert-state-timeline",
            &owner,
            json!({
                "data": { "alertId": a2_id, "alertStateId": ALERT_STATE_ACK },
                "miscDataProps": {
                    "internalNote": "  legacy note",
                    "privateNote": "    modern note"
                }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ok2}");
    let notes2: Vec<String> = sqlx::query_scalar(
        r#"SELECT "note" FROM "AlertInternalNote" WHERE "alertId" = $1::uuid AND "deletedAt" IS NULL ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(a2_id)
    .fetch_all(&server.pool)
    .await?;
    assert_eq!(
        notes2,
        vec!["  legacy note".to_string(), "    modern note".to_string()]
    );

    Ok(())
}
