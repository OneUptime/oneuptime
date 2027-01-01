//! Setup Health (`GET /setup-health`, `/setup-health/summary`, `/setup-health/record`) as the
//! server answers it: a project's records, saved in PostgreSQL, read through the router as a
//! signed-in member asks for them. What each person may read, the dismissed findings, the
//! minute the findings are kept, the monitors' chains as each reader's cards tell them - what
//! an owner rule inherits from the resources a monitor is about included.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, Utc};
use hmac::{Hmac, Mac};
use http_body_util::BodyExt;
use ou_ai::incidents_tool_reads::{no_monitor_named, FoundMonitor, IncidentsToolReader};
use ou_ai::{ObservabilityToolExecutor, PgClickHouseToolExecutor, ToolCallerContext};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_config::EnvSource;
use ou_db_pg::{
    InteractionProps, PermissionScope, PlanType, ReadAudience, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::ai_tool_reads::IncidentsAiToolReader;
use ou_domain_incidents::build_router;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::setup_health::model::{iso, Fix};
use ou_domain_incidents::setup_health::tool::fix_page;
use ou_domain_incidents::setup_health::SetupHealthSettings;
use ou_domain_incidents::state::{
    DomainClock, IncidentsDomainState, IncidentsSharedParts, IncidentsStore, ManualClock,
    OnCallStore, ReferenceAiDraftProvider, ReferenceTranscriptProvider,
    UndeliveredNotificationDispatcher,
};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "setup-health-secret";

/// One project, its owner and a person who may only read on-call, signed in.
struct Project {
    pool: PgPool,
    state: Arc<IncidentsDomainState>,
    resolver: Arc<InMemoryAuthResolver>,
    router: axum::Router,
    clock: Arc<ManualClock>,
    id: Uuid,
    owner: Uuid,
    owner_token: String,
    viewer_token: String,
    policy: Uuid,
    schedule: Uuid,
    status_page: Uuid,
}

async fn exec(pool: &PgPool, sql: &str, ids: &[Uuid]) -> TestResult {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()));
    for id in ids {
        query = query.bind(*id);
    }
    query.execute(pool).await?;
    Ok(())
}

async fn add_user(pool: &PgPool, id: Uuid, name: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(format!("{}@acme.test", id.simple()))
    .bind(name)
    .bind(format!("user-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn add_status_page(pool: &PgPool, project: Uuid, name: &str) -> TestResult<Uuid> {
    let page = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, 1, NOW(), NOW())"#,
    )
    .bind(page)
    .bind(project)
    .bind(name)
    .bind(format!("page-{}", page.simple()))
    .execute(pool)
    .await?;
    Ok(page)
}

fn sign_in(
    resolver: &InMemoryAuthResolver,
    project: Uuid,
    user: Uuid,
    permission: &str,
) -> TestResult<String> {
    let held = vec![UserPermission::allow(permission)];
    sign_in_holding(resolver, project, user, held)
}

fn sign_in_holding(
    resolver: &InMemoryAuthResolver,
    project: Uuid,
    user: Uuid,
    permissions: Vec<UserPermission>,
) -> TestResult<String> {
    resolver.set_user_global_permissions(
        user.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        user.to_string(),
        project.to_string(),
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    Ok(format!("Bearer {token}"))
}

/// A project with an on-call policy nothing runs, which pages a schedule with no rotations, and
/// a status page that shows nothing: on OneUptime Cloud, so the server's email is not asked.
async fn project(pool: PgPool) -> TestResult<Project> {
    let id = Uuid::new_v4();
    let owner = Uuid::new_v4();
    let viewer = Uuid::new_v4();
    exec(
        &pool,
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Acme', 'acme-' || $1::text, NOW(), NOW(), 1)"#,
        &[id],
    )
    .await?;
    add_user(&pool, owner, "Ana Owner").await?;
    add_user(&pool, viewer, "Vic Viewer").await?;

    let policy = Uuid::new_v4();
    let rule = Uuid::new_v4();
    let schedule = Uuid::new_v4();
    exec(
        &pool,
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Escalate', 'escalate-' || $1::text, 1, NOW(), NOW())"#,
        &[policy, id],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Primary', 'primary-' || $1::text, 'UTC', 1, NOW(), NOW())"#,
        &[schedule, id],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "projectId", "onCallDutyPolicyId", "name", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'First', 1, 1, NOW(), NOW())"#,
        &[rule, id, policy],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule" ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 1, NOW(), NOW())"#,
        &[Uuid::new_v4(), id, policy, rule, schedule],
    )
    .await?;
    let status_page = add_status_page(&pool, id, "Public").await?;

    let resolver = Arc::new(InMemoryAuthResolver::default());
    resolver.add_project(ProjectAuthState {
        project_id: id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let owner_token = sign_in(&resolver, id, owner, "ProjectOwner")?;
    let viewer_token = sign_in(&resolver, id, viewer, "OnCallViewer")?;

    let incidents: Arc<dyn IncidentsStore> = Arc::new(PgIncidentsStore::new(pool.clone()));
    let oncall: Arc<dyn OnCallStore> = Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    let clock = Arc::new(ManualClock::new(Utc::now()));
    let state = IncidentsDomainState::new(
        resolver.clone(),
        incidents,
        oncall,
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(UndeliveredNotificationDispatcher),
        SECRET,
        clock.clone(),
        IncidentsSharedParts::in_process(),
    );
    state.setup_health.configure(SetupHealthSettings {
        is_billing_enabled: true,
        ..SetupHealthSettings::default()
    });
    let router = build_router(Arc::clone(&state));
    Ok(Project {
        pool,
        state,
        resolver,
        router,
        clock,
        id,
        owner,
        owner_token,
        viewer_token,
        policy,
        schedule,
        status_page,
    })
}

impl Project {
    async fn get_as(&self, token: Option<&str>, uri: &str) -> TestResult<(StatusCode, Value)> {
        let mut request = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .header(HEADER_PROJECT_ID, self.id.to_string());
        if let Some(token) = token {
            request = request.header("authorization", token);
        }
        let response = self
            .router
            .clone()
            .oneshot(request.body(Body::empty())?)
            .await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    async fn get(&self, uri: &str) -> TestResult<(StatusCode, Value)> {
        self.get_as(Some(&self.owner_token), uri).await
    }

    /// The time the facts are read at, as an answer says it.
    fn now(&self) -> String {
        iso(self.clock.now())
    }
}

fn checks(answer: &Value, list: &str) -> Vec<String> {
    answer[list]
        .as_array()
        .map(|findings| {
            findings
                .iter()
                .map(|finding| {
                    let finding = finding.get("finding").unwrap_or(finding);
                    finding["check"].as_str().unwrap_or_default().to_string()
                })
                .collect()
        })
        .unwrap_or_default()
}

fn refusal(message: &str) -> Value {
    json!({ "message": message })
}

#[tokio::test]
async fn each_person_reads_the_findings_about_what_they_may_read_and_the_dismissed_apart(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    sqlx::query(
        r#"INSERT INTO "RecommendationDismissal" ("_id", "projectId", "recommendationType", "recommendationId",
               "resourceType", "resourceId", "dismissalReason", "createdByUserId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'SetupHealth', 'policy_not_run', 'OnCallDutyPolicy', $3, 'Paged by hand', $4, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project.id)
    .bind(project.policy)
    .bind(project.owner)
    .execute(&project.pool)
    .await?;

    let (status, answer) = project.get("/setup-health").await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let checked_at = project.now();
    assert_eq!(answer["checkedAt"], json!(checked_at));
    assert_eq!(answer["monitorCount"], json!(0));
    assert_eq!(
        answer["findings"],
        json!([
            {
                "key": format!("schedule_has_nobody_on_call||OnCallDutyPolicySchedule|{}", project.schedule),
                "check": "schedule_has_nobody_on_call",
                "level": "worth_fixing",
                "subject": "",
                "reason": "no_rotations",
                "record": { "kind": "OnCallDutyPolicySchedule", "id": project.schedule.to_string(), "name": "Primary" },
                "related": [],
                "fix": "OnCallSchedule",
                "fixRecordId": project.schedule.to_string(),
                "words": "On-call schedule {{schedule}} has no rotations, so nobody is ever on call in it.",
                "values": { "schedule": "Primary" },
                "sentence": "On-call schedule Primary has no rotations, so nobody is ever on call in it."
            },
            {
                "key": format!("status_page_shows_no_monitor||StatusPage|{}", project.status_page),
                "check": "status_page_shows_no_monitor",
                "level": "worth_fixing",
                "subject": "",
                "reason": "",
                "record": { "kind": "StatusPage", "id": project.status_page.to_string(), "name": "Public" },
                "related": [],
                "fix": "StatusPageResources",
                "fixRecordId": project.status_page.to_string(),
                "words": "Status page {{statusPage}} shows no monitors yet.",
                "values": { "statusPage": "Public" },
                "sentence": "Status page Public shows no monitors yet."
            }
        ])
    );
    assert_eq!(checks(&answer, "dismissed"), vec!["policy_not_run"]);
    let dismissed = &answer["dismissed"][0];
    assert_eq!(
        dismissed["finding"]["sentence"],
        json!("On-call policy Escalate pages nobody: no on-call rule and no monitor runs it.")
    );
    assert_eq!(dismissed["dismissal"]["reason"], json!("Paged by hand"));
    assert_eq!(
        dismissed["dismissal"]["dismissedByName"],
        json!("Ana Owner")
    );
    assert_eq!(
        dismissed["dismissal"]["resourceId"],
        json!(project.policy.to_string())
    );
    assert_eq!(
        answer["counts"],
        json!({ "pagesWillNotArrive": 0, "worthFixing": 2, "suggestion": 0, "needsALook": 2 })
    );

    // Home's count, from the same minute-old findings.
    let (status, summary) = project.get("/setup-health/summary").await?;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(
        summary,
        json!({ "counts": answer["counts"], "checkedAt": checked_at })
    );

    // Somebody who may read on-call but no status page is told nothing about one.
    let (status, viewed) = project
        .get_as(Some(&project.viewer_token), "/setup-health")
        .await?;
    assert_eq!(status, StatusCode::OK, "{viewed}");
    assert_eq!(
        checks(&viewed, "findings"),
        vec!["schedule_has_nobody_on_call"]
    );
    assert_eq!(checks(&viewed, "dismissed"), vec!["policy_not_run"]);
    assert_eq!(viewed["counts"]["worthFixing"], json!(1));

    // A record's page: its own open findings, never a dismissed one.
    let (status, page) = project
        .get(&format!(
            "/setup-health/record?kind=StatusPage&id={}",
            project.status_page
        ))
        .await?;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["findings"], json!([answer["findings"][1]]));
    assert_eq!(page["checkedAt"], json!(checked_at));
    let (_, policy) = project
        .get(&format!(
            "/setup-health/record?kind=OnCallDutyPolicy&id={}",
            project.policy
        ))
        .await?;
    assert_eq!(policy, json!({ "findings": [], "checkedAt": checked_at }));
    let (_, hidden) = project
        .get_as(
            Some(&project.viewer_token),
            &format!(
                "/setup-health/record?kind=StatusPage&id={}",
                project.status_page
            ),
        )
        .await?;
    assert_eq!(hidden, json!({ "findings": [], "checkedAt": checked_at }));
    Ok(())
}

#[tokio::test]
async fn a_projects_findings_are_kept_a_minute_unless_asked_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    let (_, first) = project.get("/setup-health").await?;
    assert_eq!(first["counts"]["worthFixing"], json!(3));

    add_status_page(&project.pool, project.id, "Second").await?;
    project.clock.advance(Duration::seconds(59));
    let (_, kept) = project.get("/setup-health").await?;
    assert_eq!(kept, first, "the minute-old answer");

    let (_, refreshed) = project.get("/setup-health?refresh=true").await?;
    assert_eq!(refreshed["counts"]["worthFixing"], json!(4));
    assert_eq!(refreshed["checkedAt"], json!(project.now()));

    add_status_page(&project.pool, project.id, "Third").await?;
    let (_, summary) = project.get("/setup-health/summary").await?;
    assert_eq!(
        summary["counts"]["worthFixing"],
        json!(4),
        "kept from the refresh"
    );
    project.clock.advance(Duration::seconds(61));
    let (_, later) = project.get("/setup-health/summary").await?;
    assert_eq!(later["counts"]["worthFixing"], json!(5));

    // A record's page may ask again after a fix made from it.
    exec(
        &project.pool,
        r#"INSERT INTO "StatusPageResource" ("_id", "projectId", "statusPageId", "displayName", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Checkout', 1, 1, NOW(), NOW())"#,
        &[Uuid::new_v4(), project.id, project.status_page],
    )
    .await?;
    let uri = format!(
        "/setup-health/record?kind=StatusPage&id={}",
        project.status_page
    );
    let (_, still) = project.get(&uri).await?;
    assert_eq!(still["findings"].as_array().map(Vec::len), Some(1));
    let (_, fixed) = project.get(&format!("{uri}&refresh=1")).await?;
    assert_eq!(fixed["findings"], json!([]));
    Ok(())
}

#[tokio::test]
async fn a_monitors_chain_is_checked_with_the_owners_its_rules_inherit_from_its_resources(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    let status = Uuid::new_v4();
    let monitor = Uuid::new_v4();
    exec(
        &project.pool,
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Operational', 'operational', '#22c55e', 1, TRUE, NOW(), NOW(), 1)"#,
        &[status, project.id],
    )
    .await?;
    exec(
        &project.pool,
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Checkout API', 'checkout-api', 'API', $3, NOW(), NOW(), 1)"#,
        &[monitor, project.id, status],
    )
    .await?;

    // Its chain: none of its criteria does anything.
    let (code, answer) = project.get("/setup-health").await?;
    assert_eq!(code, StatusCode::OK, "{answer}");
    assert_eq!(answer["monitorCount"], json!(1));
    assert!(
        checks(&answer, "findings").contains(&"monitor_tells_nobody".to_string()),
        "{answer}"
    );
    let (code, page) = project
        .get(&format!("/setup-health/record?kind=Monitor&id={monitor}"))
        .await?;
    assert_eq!(code, StatusCode::OK, "{page}");
    assert_eq!(checks(&page, "findings"), vec!["monitor_tells_nobody"]);

    // An owner rule that inherits from hosts, and a criteria that opens an incident of a
    // monitor linked by hand to a host Eve owns, who is not in the project: the Created email
    // never reaches her, and the owner rule is why.
    let (severity, host, eve, rule) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    add_user(&project.pool, eve, "Eve Elsewhere").await?;
    exec(
        &project.pool,
        r#"INSERT INTO "IncidentOwnerRule" ("_id", "projectId", "name", "isEnabled", "inheritOwnersFromHosts", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Host owners', TRUE, TRUE, 1, NOW(), NOW())"#,
        &[rule, project.id],
    )
    .await?;
    exec(
        &project.pool,
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Critical', 'critical-' || $1::text, '#dc2626', 1, 1, NOW(), NOW())"#,
        &[severity, project.id],
    )
    .await?;
    exec(
        &project.pool,
        r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Web', 'web-' || $1::text, 'web-01', 1, NOW(), NOW())"#,
        &[host, project.id],
    )
    .await?;
    exec(
        &project.pool,
        r#"INSERT INTO "HostOwnerUser" ("_id", "projectId", "hostId", "userId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, 1, NOW(), NOW())"#,
        &[Uuid::new_v4(), project.id, host, eve],
    )
    .await?;
    exec(
        &project.pool,
        r#"INSERT INTO "MonitorHost" ("monitorId", "hostId") VALUES ($1, $2)"#,
        &[monitor, host],
    )
    .await?;
    let steps = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": {
                "id": "step-1",
                "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                    "monitorCriteriaInstanceArray": [{
                        "_type": "MonitorCriteriaInstance",
                        "value": {
                            "id": "offline",
                            "name": "Offline",
                            "createIncidents": true,
                            "incidents": [{
                                "id": "incident-1",
                                "title": "Checkout API is down",
                                "incidentSeverityId": { "_type": "ObjectID", "value": severity.to_string() },
                                "onCallPolicyIds": [{ "_type": "ObjectID", "value": project.policy.to_string() }]
                            }]
                        }
                    }]
                } }
            }
        }] }
    });
    sqlx::query(r#"UPDATE "Monitor" SET "monitorSteps" = $1 WHERE "_id" = $2"#)
        .bind(steps)
        .bind(monitor)
        .execute(&project.pool)
        .await?;
    let (code, answer) = project.get("/setup-health?refresh=true").await?;
    assert_eq!(code, StatusCode::OK, "{answer}");
    let not_emailed: Vec<&Value> = answer["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|finding| finding["check"] == json!("owner_not_emailed"))
        .collect();
    assert_eq!(not_emailed.len(), 1, "{answer}");
    assert_eq!(
        not_emailed[0]["subject"],
        json!("owner_rule_not_in_project"),
        "{answer}"
    );
    assert_eq!(
        not_emailed[0]["record"]["id"],
        json!(rule.to_string()),
        "{answer}"
    );
    let (code, summary) = project.get("/setup-health/summary").await?;
    assert_eq!(code, StatusCode::OK, "{summary}");
    for uri in [
        format!("/setup-health/record?kind=Monitor&id={monitor}"),
        format!(
            "/setup-health/record?kind=OnCallDutyPolicy&id={}",
            project.policy
        ),
    ] {
        let (code, answer) = project.get(&uri).await?;
        assert_eq!(code, StatusCode::OK, "{uri}: {answer}");
    }
    // A manual monitor opens nothing by itself: it has no chain, and its owners are nobody's.
    exec(
        &project.pool,
        r#"UPDATE "Monitor" SET "monitorType" = 'Manual' WHERE "_id" = $1"#,
        &[monitor],
    )
    .await?;
    let (code, answer) = project.get("/setup-health?refresh=true").await?;
    assert_eq!(code, StatusCode::OK, "{answer}");
    assert_eq!(answer["monitorCount"], json!(0));
    assert!(
        !checks(&answer, "findings").contains(&"owner_not_emailed".to_string()),
        "{answer}"
    );
    let (code, page) = project
        .get(&format!("/setup-health/record?kind=Monitor&id={monitor}"))
        .await?;
    assert_eq!(code, StatusCode::OK, "{page}");
    Ok(())
}

/// The query of a criteria was deleted while the criteria still compared it (#20119).
#[tokio::test]
async fn a_monitor_that_compares_a_query_it_does_not_have_is_worth_fixing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    let (status, monitor) = (Uuid::new_v4(), Uuid::new_v4());
    exec(
        &project.pool,
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Operational', 'operational', '#22c55e', 1, TRUE, NOW(), NOW(), 1)"#,
        &[status, project.id],
    )
    .await?;
    let criteria = json!({ "_type": "MonitorCriteriaInstance", "value": {
        "id": "slow", "name": "Too slow", "filters": [{
            "checkOn": "Metric Value", "filterType": "Greater Than", "value": 5,
            "metricMonitorOptions": { "metricAlias": "b" },
        }],
    } });
    let steps = json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [{
        "_type": "MonitorStep", "value": {
            "id": "step-1",
            "metricMonitor": { "metricViewConfig": {
                "queryConfigs": [{ "metricAliasData": { "metricVariable": "a" } }],
                "formulaConfigs": [],
            } },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": [criteria],
            } },
        },
    }] } });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "monitorSteps", "currentMonitorStatusId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Checkout', 'checkout', 'Metrics', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(monitor)
    .bind(project.id)
    .bind(steps)
    .bind(status)
    .execute(&project.pool)
    .await?;

    let page = format!("/setup-health/record?kind=Monitor&id={monitor}");
    let (code, page) = project.get(&page).await?;
    assert_eq!(code, StatusCode::OK, "{page}");
    let mut findings = page["findings"].as_array().into_iter().flatten();
    let found = findings
        .find(|finding| finding["check"] == "monitor_condition_without_query")
        .ok_or_else(|| format!("nothing is said of the query: {page}"))?;
    let expected = json!([
        "worth_fixing",
        "MonitorCriteria",
        "Checkout has no query or formula \"b\", which its criteria \"Too slow\" compares. It is judged by \"a\" instead.",
    ]);
    let shown = json!([found["level"], found["fix"], found["sentence"]]);
    assert_eq!(shown, expected);
    Ok(())
}

#[tokio::test]
async fn a_private_incidents_breaks_and_owners_are_said_only_to_whoever_may_read_it() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    let member = Uuid::new_v4();
    add_user(&project.pool, member, "Mia Member").await?;
    let member_token = sign_in(&project.resolver, project.id, member, "ProjectMember")?;
    let (severity, status, monitor, eve) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    add_user(&project.pool, eve, "Eve Elsewhere").await?;
    exec(
        &project.pool,
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Critical', 'critical-' || $1::text, '#dc2626', 1, 1, NOW(), NOW())"#,
        &[severity, project.id],
    )
    .await?;
    exec(
        &project.pool,
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Offline', 'offline-' || $1::text, '#dc2626', 3, 1, NOW(), NOW())"#,
        &[status, project.id],
    )
    .await?;
    let object_id = |id: Uuid| json!({ "_type": "ObjectID", "value": id.to_string() });
    // A criteria that opens a private incident, owned by somebody not in the project, paging
    // nobody.
    let steps = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": {
                "id": "step-1",
                "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                    "monitorCriteriaInstanceArray": [{
                        "_type": "MonitorCriteriaInstance",
                        "value": {
                            "id": "offline",
                            "name": "Offline",
                            "changeMonitorStatus": false,
                            "createIncidents": true,
                            "incidents": [{
                                "id": "incident-1",
                                "title": "Checkout is down",
                                "incidentSeverityId": object_id(severity),
                                "isPrivate": true,
                                "ownerUserIds": [object_id(eve)]
                            }]
                        }
                    }]
                } }
            }
        }] }
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "monitorSteps", "currentMonitorStatusId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Checkout', 'checkout', 'Website', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(monitor)
    .bind(project.id)
    .bind(steps)
    .bind(status)
    .execute(&project.pool)
    .await?;

    let about_monitor = |answer: &Value| -> Vec<(String, String)> {
        answer["findings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|finding| finding["record"]["id"] == json!(monitor.to_string()))
            .map(|finding| {
                (
                    finding["check"].as_str().unwrap_or_default().to_string(),
                    finding["subject"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect()
    };
    // Its owner sees every private record.
    let (code, owners) = project.get("/setup-health").await?;
    assert_eq!(code, StatusCode::OK, "{owners}");
    assert_eq!(
        about_monitor(&owners),
        vec![
            ("monitor_pages_nobody".to_string(), "incident".to_string()),
            (
                "owner_not_emailed".to_string(),
                "criteria_not_in_project".to_string()
            ),
        ]
    );
    // A member who is not its owner is told nothing of whom it tells.
    let (code, members) = project.get_as(Some(&member_token), "/setup-health").await?;
    assert_eq!(code, StatusCode::OK, "{members}");
    assert_eq!(about_monitor(&members), Vec::<(String, String)>::new());
    let (code, page) = project
        .get_as(
            Some(&member_token),
            &format!("/setup-health/record?kind=Monitor&id={monitor}"),
        )
        .await?;
    assert_eq!(code, StatusCode::OK, "{page}");
    assert_eq!(page["findings"], json!([]));
    Ok(())
}

/// A person on the policy's first rule, in the project's team `team` when it is given, and
/// whether they accepted its invitation - which names them as they were invited.
async fn add_person(
    project: &Project,
    rule: Uuid,
    team: Option<(Uuid, bool)>,
    name: &str,
) -> TestResult<Uuid> {
    let person = Uuid::new_v4();
    add_user(&project.pool, person, name).await?;
    if let Some((team, accepted)) = team {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "inviteeName", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, $6, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project.id)
        .bind(team)
        .bind(person)
        .bind(accepted)
        .bind(name)
        .execute(&project.pool)
        .await?;
    }
    exec(
        &project.pool,
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 1, NOW(), NOW())"#,
        &[Uuid::new_v4(), project.id, project.policy, rule, person],
    )
    .await?;
    Ok(person)
}

/// The finding of `check` about the person `user`.
fn about_person<'a>(answer: &'a Value, check: &str, user: Uuid) -> Option<&'a Value> {
    answer["findings"].as_array()?.iter().find(|finding| {
        finding["check"] == json!(check) && finding["record"]["id"] == json!(user.to_string())
    })
}

#[tokio::test]
async fn the_people_an_on_call_policy_pages_are_checked_as_readiness_sees_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    let rule: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OnCallDutyPolicyEscalationRule" WHERE "onCallDutyPolicyId" = $1"#,
    )
    .bind(project.policy)
    .fetch_one(&project.pool)
    .await?;
    let team = Uuid::new_v4();
    exec(
        &project.pool,
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Responders', 'responders-' || $1::text, NOW(), NOW(), 1)"#,
        &[team, project.id],
    )
    .await?;
    exec(
        &project.pool,
        r#"UPDATE "Project" SET "requirePhoneMethodForOnCall" = TRUE WHERE "_id" = $1"#,
        &[project.id],
    )
    .await?;
    // Never in the project's teams, invited and not joined, joined with nothing verified, and
    // joined with a verified email but no phone the project asks for.
    let left = add_person(&project, rule, None, "Lou Left").await?;
    let invited = add_person(&project, rule, Some((team, false)), "Ivy Invited").await?;
    let unverified = add_person(&project, rule, Some((team, true)), "Max Member").await?;
    let no_phone = add_person(&project, rule, Some((team, true)), "Pia Phoneless").await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "isVerified",
                                   "verificationCode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'pia@acme.test', TRUE, '000000', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project.id)
    .bind(no_phone)
    .execute(&project.pool)
    .await?;
    // The project has SMS off, and this one has only a number for texts.
    let only_texts = add_person(&project, rule, Some((team, true)), "Tia Texter").await?;
    exec(
        &project.pool,
        r#"INSERT INTO "UserSMS" ("_id", "projectId", "userId", "phone", "isVerified",
                                 "verificationCode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, '+15555550101', TRUE, '000000', NOW(), NOW(), 1)"#,
        &[Uuid::new_v4(), project.id, only_texts],
    )
    .await?;

    let (code, answer) = project.get("/setup-health").await?;
    assert_eq!(code, StatusCode::OK, "{answer}");
    for (user, name, reason, sentence) in [
        (
            left,
            "Lou Left",
            "not_a_member",
            "Lou Left is no longer a member of this project, but an on-call policy still pages them.",
        ),
        (
            invited,
            "Ivy Invited",
            "invitation_not_accepted",
            "Ivy Invited hasn't accepted the invitation to this project, so pages don't reach them.",
        ),
        (
            unverified,
            "Max Member",
            "no_verified_method",
            "Max Member has no verified notification method, so pages don't reach them.",
        ),
        (
            only_texts,
            "Tia Texter",
            "channels_off",
            "Tia Texter can be reached only by channels that are switched off, so pages don't reach them.",
        ),
    ] {
        let finding = about_person(&answer, "responder_cannot_be_paged", user)
            .ok_or(format!("{name} can't be paged: {answer}"))?;
        assert_eq!(finding["level"], json!("pages_will_not_arrive"), "{name}");
        assert_eq!(finding["reason"], json!(reason), "{name}");
        assert_eq!(finding["record"]["kind"], json!("User"), "{name}");
        assert_eq!(finding["record"]["name"], json!(name), "{name}");
        assert_eq!(finding["fix"], json!("OnCallReadiness"), "{name}");
        assert_eq!(finding["sentence"], json!(sentence), "{name}");
    }
    // Somebody nothing reaches is told so once, not also for a phone.
    assert!(about_person(&answer, "responder_has_no_phone", unverified).is_none());
    let phone = about_person(&answer, "responder_has_no_phone", no_phone)
        .ok_or(format!("Pia has no phone: {answer}"))?;
    assert_eq!(phone["level"], json!("worth_fixing"));
    assert_eq!(
        phone["sentence"],
        json!("Pia Phoneless is on call but has no verified phone method, which this project asks everyone on call to have.")
    );
    assert!(about_person(&answer, "responder_cannot_be_paged", no_phone).is_none());
    assert_eq!(answer["counts"]["pagesWillNotArrive"], json!(4), "{answer}");

    // Who may not read on-call policies is told nothing of the people on them.
    let resolver = Arc::clone(&project.resolver);
    let outsider = Uuid::new_v4();
    add_user(&project.pool, outsider, "Sam Status").await?;
    let token = sign_in(&resolver, project.id, outsider, "StatusPageViewer")?;
    let (code, viewed) = project.get_as(Some(&token), "/setup-health").await?;
    assert_eq!(code, StatusCode::OK, "{viewed}");
    assert!(
        about_person(&viewed, "responder_cannot_be_paged", left).is_none(),
        "{viewed}"
    );
    assert!(about_person(&viewed, "responder_has_no_phone", no_phone).is_none());
    Ok(())
}

/// A role limited to some on-call policies is named the people that those policies page, here as
/// in Readiness, and nobody who is on the others alone.
#[tokio::test]
async fn the_people_of_a_policy_are_named_to_who_may_read_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    let rule: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OnCallDutyPolicyEscalationRule" WHERE "onCallDutyPolicyId" = $1"#,
    )
    .bind(project.policy)
    .fetch_one(&project.pool)
    .await?;
    // Somebody who left the project is still on each of two policies. The second one carries a
    // label, and Ana owns it.
    let lou = add_person(&project, rule, None, "Lou Left").await?;
    let (nia, sam) = (Uuid::new_v4(), Uuid::new_v4());
    add_user(&project.pool, nia, "Nia Gone").await?;
    add_user(&project.pool, sam, "Sam Reader").await?;
    let (id, ana) = (project.id, project.owner);
    let (security, rule, label) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r##"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version")
            VALUES ('{security}', '{id}', 'Security', 'security', 1);
            INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "projectId", "onCallDutyPolicyId", "name", "order", "version")
            VALUES ('{rule}', '{id}', '{security}', 'First', 1, 1);
            INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId", "version")
            VALUES ('{id}', '{security}', '{rule}', '{nia}', 1);
            INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
            VALUES ('{label}', '{id}', 'Security', 'security', '#111111', 1);
            INSERT INTO "OnCallDutyPolicyLabel" ("onCallDutyPolicyId", "labelId")
            VALUES ('{security}', '{label}');
            INSERT INTO "OnCallDutyPolicyOwnerUser" ("projectId", "onCallDutyPolicyId", "userId", "version")
            VALUES ('{id}', '{security}', '{ana}', 1);"##
    )))
    .execute(&project.pool)
    .await?;

    let viewer = UserPermission::allow("OnCallViewer");
    let labelled = viewer.clone().with_labels([label.to_string()]);
    let but_labelled = UserPermission::block("OnCallViewer").with_labels([label.to_string()]);
    let owned = viewer.clone().with_scope(PermissionScope::Owned);
    for (reader, held, people) in [
        (sam, vec![viewer.clone()], vec![lou, nia]),
        (sam, vec![labelled], vec![nia]),
        (sam, vec![viewer, but_labelled], vec![lou]),
        (ana, vec![owned.clone()], vec![nia]),
        (sam, vec![owned], Vec::new()),
        (
            sam,
            vec![UserPermission::allow("StatusPageViewer")],
            Vec::new(),
        ),
    ] {
        let case = format!("{held:?}");
        let token = sign_in_holding(&project.resolver, id, reader, held)?;
        let people: BTreeSet<String> = people.iter().map(Uuid::to_string).collect();
        let (code, answer) = project.get_as(Some(&token), "/setup-health").await?;
        assert_eq!(code, StatusCode::OK, "{case}: {answer}");
        let findings = answer["findings"].as_array().into_iter().flatten();
        let named: BTreeSet<String> = findings
            .filter(|finding| finding["record"]["kind"] == json!("User"))
            .filter_map(|finding| finding["record"]["id"].as_str().map(str::to_string))
            .collect();
        assert_eq!(named, people, "{case}: {answer}");
        let uri = "/on-call-readiness/project";
        let (_, readiness) = project.get_as(Some(&token), uri).await?;
        let users = readiness["users"].as_array().into_iter().flatten();
        let shown: BTreeSet<String> = users
            .filter_map(|user| user["userId"].as_str().map(str::to_string))
            .collect();
        assert_eq!(shown, people, "{case}: {readiness}");
    }
    Ok(())
}

/// Node's fingerprint of email settings saved as `parts` (`ServerSendingSettings.fingerprint`).
fn fingerprint(parts: &[&str]) -> TestResult<String> {
    let message: String = std::iter::once("server-sending-settings:v1")
        .chain(parts.iter().copied())
        .map(|part| format!("{}:{part}", part.encode_utf16().count()))
        .collect();
    let mut mac =
        Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).map_err(|error| error.to_string())?;
    mac.update(message.as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}

#[tokio::test]
async fn a_self_hosted_servers_email_is_read_as_it_was_learned() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    project
        .state
        .setup_health
        .configure(SetupHealthSettings::default());
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Sendgrid', "sendgridApiKey" = 'SG.key',
               "sendgridFromEmail" = 'ops@acme.test', "sendgridFromName" = 'Acme Ops'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&project.pool)
    .await?;
    let failing = |fingerprint: Option<&str>| {
        let mut entry = json!({
            "failingSince": "2026-12-01T00:00:00.000Z",
            "lastFailure": "The API key was refused."
        });
        if let (Some(fingerprint), Some(entry)) = (fingerprint, entry.as_object_mut()) {
            entry.insert("settingsFingerprint".to_string(), json!(fingerprint));
        }
        json!({ "email": entry })
    };
    let set_health = |health: Value| {
        let pool = project.pool.clone();
        async move {
            sqlx::query(r#"UPDATE "GlobalConfig" SET "serverSendingHealth" = $1 WHERE "_id" = $2"#)
                .bind(health)
                .bind(Uuid::nil())
                .execute(&pool)
                .await
        }
    };

    // Learned with the saved settings, which send now.
    set_health(failing(None)).await?;
    let (code, answer) = project.get("/setup-health?refresh=true").await?;
    assert_eq!(code, StatusCode::OK, "{answer}");
    assert_eq!(answer["findings"][0]["check"], json!("server_cannot_send"));
    assert_eq!(answer["findings"][0]["subject"], json!("email"));
    assert_eq!(answer["counts"]["pagesWillNotArrive"], json!(1));

    // Learned with other settings: nothing is known of these.
    set_health(failing(Some("0f0f"))).await?;
    let (_, answer) = project.get("/setup-health?refresh=true").await?;
    assert_eq!(answer["counts"]["pagesWillNotArrive"], json!(0), "{answer}");

    // Learned with these, as Node marks it.
    let current = fingerprint(&["email", "Sendgrid", "SG.key", "ops@acme.test", "Acme Ops"])?;
    set_health(failing(Some(&current))).await?;
    let (_, answer) = project.get("/setup-health?refresh=true").await?;
    assert_eq!(answer["counts"]["pagesWillNotArrive"], json!(1), "{answer}");

    // Once GLOBAL_EMAIL_SERVER_TYPE is set, the variables' settings are the ones email goes
    // out with: what was learned with the saved ones is nothing known of them.
    let environment = |pairs: &[(&'static str, &'static str)]| SetupHealthSettings {
        env: EnvSource::from_pairs(pairs.iter().copied()),
        ..SetupHealthSettings::default()
    };
    project.state.setup_health.configure(environment(&[
        ("GLOBAL_EMAIL_SERVER_TYPE", "Resend"),
        ("GLOBAL_EMAIL_RESEND_API_KEY", " re_key "),
        ("GLOBAL_EMAIL_FROM_EMAIL", "Ops@Acme.test"),
    ]));
    let (code, answer) = project.get("/setup-health?refresh=true").await?;
    assert_eq!(code, StatusCode::OK, "{answer}");
    assert_eq!(answer["counts"]["pagesWillNotArrive"], json!(0), "{answer}");

    // Learned with the variables' settings, as Node describes them: the type, then that type's
    // columns as they are read - trimmed, the address lowercased, no name.
    let from_variables = fingerprint(&["email", "Resend", "re_key", "ops@acme.test", ""])?;
    set_health(failing(Some(&from_variables))).await?;
    let (code, answer) = project.get("/setup-health?refresh=true").await?;
    assert_eq!(code, StatusCode::OK, "{answer}");
    assert_eq!(answer["findings"][0]["check"], json!("server_cannot_send"));
    assert_eq!(answer["findings"][0]["subject"], json!("email"));
    assert_eq!(answer["counts"]["pagesWillNotArrive"], json!(1));

    // This server marks nothing it remembers: what it remembers unmarked it learned with the
    // settings it sends with now, the variables'.
    set_health(failing(None)).await?;
    let (_, answer) = project.get("/setup-health?refresh=true").await?;
    assert_eq!(answer["counts"]["pagesWillNotArrive"], json!(1), "{answer}");

    // Another key in the variables is other settings.
    set_health(failing(Some(&from_variables))).await?;
    project.state.setup_health.configure(environment(&[
        ("GLOBAL_EMAIL_SERVER_TYPE", "resend"),
        ("GLOBAL_EMAIL_RESEND_API_KEY", "re_other"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "ops@acme.test"),
    ]));
    let (_, answer) = project.get("/setup-health?refresh=true").await?;
    assert_eq!(answer["counts"]["pagesWillNotArrive"], json!(0), "{answer}");

    // Variables that repeat the saved settings keep what was learned with them.
    set_health(failing(Some(&current))).await?;
    project.state.setup_health.configure(environment(&[
        ("GLOBAL_EMAIL_SERVER_TYPE", "sendgrid"),
        ("GLOBAL_EMAIL_SENDGRID_API_KEY", "SG.key"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "ops@acme.test"),
        ("GLOBAL_EMAIL_FROM_NAME", "Acme Ops"),
    ]));
    let (_, answer) = project.get("/setup-health?refresh=true").await?;
    assert_eq!(answer["counts"]["pagesWillNotArrive"], json!(1), "{answer}");

    // Working, whichever settings it was learned with.
    set_health(json!({ "email": { "lastSucceededAt": "2026-12-01T00:00:00.000Z" } })).await?;
    let (code, answer) = project.get("/setup-health?refresh=true").await?;
    assert_eq!(code, StatusCode::OK, "{answer}");
    assert_eq!(answer["counts"]["pagesWillNotArrive"], json!(0));
    Ok(())
}

#[tokio::test]
async fn the_caller_and_the_record_asked_about_are_checked_first() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    for uri in [
        "/setup-health",
        "/setup-health/summary",
        "/setup-health/record",
    ] {
        let (code, _) = project.get_as(None, uri).await?;
        assert_eq!(code, StatusCode::UNAUTHORIZED, "{uri}");
    }
    let (code, answer) = project
        .get(&format!(
            "/setup-health/record?kind=User&id={}",
            project.owner
        ))
        .await?;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer,
        refusal(
            "Setup Health can't check a record of that kind. Send kind as one of Monitor, OnCallDutyPolicy, OnCallDutyPolicySchedule, StatusPage, TelemetryIngestionKey."
        )
    );
    let (code, answer) = project
        .get("/setup-health/record?kind=StatusPage&id=not-an-id")
        .await?;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer,
        refusal(
            "Setup Health can't check that record, because its id is not valid. Send the id of the record whose page is open."
        )
    );
    Ok(())
}

/// OneUptime AI's `get_setup_health` (Node's `GetSetupHealthTool`), as an investigation reads it:
/// the findings the Setup Health page shows, each with the page that fixes it, the counts with
/// the dismissed ones', and those dismissed - with why - only when asked.
#[tokio::test]
async fn oneuptime_ai_reads_setup_health_as_the_page_shows_it_with_where_each_is_fixed(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    sqlx::query(
        r#"INSERT INTO "RecommendationDismissal" ("_id", "projectId", "recommendationType", "recommendationId",
               "resourceType", "resourceId", "dismissalReason", "createdByUserId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'SetupHealth', 'policy_not_run', 'OnCallDutyPolicy', $3, 'Paged by hand', $4, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project.id)
    .bind(project.policy)
    .bind(project.owner)
    .execute(&project.pool)
    .await?;
    let (status, page) = project.get("/setup-health").await?;
    assert_eq!(status, StatusCode::OK, "{page}");

    let executor = PgClickHouseToolExecutor::new(
        project.pool.clone(),
        None,
        ToolCallerContext {
            project_id: project.id,
            user_id: None,
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        },
    )
    .with_incidents_tool_reader(Arc::new(IncidentsAiToolReader::new(Arc::clone(
        &project.state,
    ))));
    let read = |arguments: Value| {
        let executor = &executor;
        let project_id = project.id.to_string();
        async move {
            let arguments = arguments.as_object().cloned().unwrap_or_default();
            executor
                .execute_observability_tool(&project_id, "get_setup_health", &arguments)
                .await
        }
    };
    let fixed_on = |finding: &Value| {
        Fix::ALL
            .iter()
            .find(|fix| Some(fix.as_str()) == finding["fix"].as_str())
            .map(|fix| fix_page(*fix))
    };
    let for_model = |finding: &Value| {
        json!({
            "level": finding["level"],
            "check": finding["check"],
            "finding": finding["sentence"],
            "fixedOn": fixed_on(finding),
        })
    };

    let outcome = read(json!({})).await?;
    // As Node wrote it: JSON.stringify(data, null, 1).
    assert!(outcome.text.starts_with("{\n \""), "{}", outcome.text);
    let answer: Value = serde_json::from_str(&outcome.text)?;
    let findings: Vec<Value> = page["findings"]
        .as_array()
        .map(|findings| findings.iter().map(for_model).collect())
        .unwrap_or_default();
    assert_eq!(findings.len(), 2, "{page}");
    assert_eq!(answer["findings"], json!(findings));
    assert_eq!(
        answer["findings"][0]["fixedOn"],
        json!("the on-call schedule's page")
    );
    assert_eq!(
        answer["counts"],
        json!({
            "pagesWillNotArrive": page["counts"]["pagesWillNotArrive"],
            "worthFixing": page["counts"]["worthFixing"],
            "suggestion": page["counts"]["suggestion"],
            "dismissed": 1,
        })
    );
    assert_eq!(answer["monitorsChecked"], page["monitorCount"]);
    assert_eq!(answer["checkedAt"], page["checkedAt"]);
    assert_eq!(answer.get("dismissed"), None);
    assert_eq!(answer.get("summary"), None);
    assert_eq!(outcome.row_count, Some(2));

    // The dismissed ones, with why, only when asked.
    let answer: Value =
        serde_json::from_str(&read(json!({ "includeDismissed": true })).await?.text)?;
    assert_eq!(
        answer["dismissed"],
        json!([{
            "level": page["dismissed"][0]["finding"]["level"],
            "check": "policy_not_run",
            "finding": "On-call policy Escalate pages nobody: no on-call rule and no monitor runs it.",
            "fixedOn": fixed_on(&page["dismissed"][0]["finding"]),
            "dismissedBecause": "Paged by hand",
        }])
    );
    Ok(())
}

/// OneUptime AI's `who_is_told` reads the monitor through `PgService` as the caller (Node's
/// `MonitorService.findBy` / `findOneBy` with `props: ctx.props`): a monitor carrying a label the
/// caller is blocked from is not found, by name or by id, while a readable one is answered.
#[tokio::test]
async fn who_is_told_hides_monitors_the_caller_may_not_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(pool).await?;
    let label = Uuid::new_v4();
    let hidden = Uuid::new_v4();
    let visible = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Restricted', 'restricted', '#000000', 1, NOW(), NOW())"#,
    )
    .bind(label)
    .bind(project.id)
    .execute(&project.pool)
    .await?;
    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Online', 'online-who-is-told', '#22c55e', 1, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(status_id)
    .bind(project.id)
    .execute(&project.pool)
    .await?;
    for (id, name, slug) in [
        (hidden, "Billing API", "billing-api"),
        (visible, "Checkout API", "checkout-api"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 'Website', $5, 1, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project.id)
        .bind(name)
        .bind(slug)
        .bind(status_id)
        .execute(&project.pool)
        .await?;
    }
    sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
        .bind(hidden)
        .bind(label)
        .execute(&project.pool)
        .await?;

    let mut blocked_label = UserPermission::allow("ProjectMember");
    blocked_label.is_block_permission = true;
    blocked_label.label_ids = vec![label.to_string()];
    let mut caller = InteractionProps {
        user_id: Some(project.owner.to_string()),
        tenant_id: Some(project.id.to_string()),
        ..InteractionProps::default()
    };
    caller.user_tenant_access_permission.insert(
        project.id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectMember"), blocked_label],
        },
    );

    let reader = IncidentsAiToolReader::new(Arc::clone(&project.state));
    let shown = reader
        .who_is_told(project.id, &caller, "Checkout API")
        .await
        .map_err(|error| format!("readable monitor refused: {error}"))?;
    assert!(
        shown
            .text
            .starts_with("Who is told when monitor \"Checkout API\" goes down"),
        "{}",
        shown.text
    );
    let named = |id, name: &str| {
        let name = name.to_string();
        Some(FoundMonitor { id, name })
    };
    assert_eq!(shown.found_monitor, named(visible, "Checkout API"));

    // OneUptime AI, when others read what it writes and the label keeps one of them from it.
    let readers = ReadAudience {
        labelled_permissions: vec!["ReadProjectMonitor".to_string()],
        ..ReadAudience::of_project(project.id)
    }
    .read_props();
    for asked in ["Billing API", &hidden.to_string()] {
        for asker in [&caller, &readers] {
            assert_eq!(
                reader.who_is_told(project.id, asker, asked).await.err(),
                Some(no_monitor_named(asked))
            );
        }
    }
    // Only for a reader who reads everything is it told.
    let told = reader
        .who_is_told(project.id, &InteractionProps::root(), "Billing API")
        .await?;
    assert_eq!(told.found_monitor, named(hidden, "Billing API"));
    Ok(())
}
