//! Setup Health (`GET /setup-health`, `/setup-health/summary`, `/setup-health/record`) as the
//! server answers it: a project's records, saved in PostgreSQL, read through the router as a
//! signed-in member asks for them. What each person may read, the dismissed findings, the
//! minute the findings are kept, and the answers refused while a check they need is not worked
//! out here.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, Utc};
use hmac::{Hmac, Mac};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_config::EnvSource;
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_incidents::build_router;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::setup_health::model::iso;
use ou_domain_incidents::setup_health::{
    SetupHealthSettings, NOT_SERVED_CHAINS, NOT_SERVED_RESPONDERS, NOT_SERVED_SERVER_EMAIL,
};
use ou_domain_incidents::state::{
    DomainClock, IncidentsDomainState, IncidentsSharedParts, IncidentsStore, ManualClock,
    OnCallStore, ReferenceAiDraftProvider, ReferenceTranscriptProvider,
    UndeliveredNotificationDispatcher,
};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "setup-health-secret";

/// One project, its owner and a person who may only read on-call, signed in.
struct Project {
    pool: PgPool,
    state: Arc<IncidentsDomainState>,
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
            permissions: vec![UserPermission::allow(permission)],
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
        resolver,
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
async fn an_answer_a_check_not_worked_out_here_would_change_is_refused() -> TestResult {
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

    // Whom the monitor's incidents and alerts page is not worked out here.
    let (code, answer) = project.get("/setup-health").await?;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(answer, refusal(NOT_SERVED_CHAINS));
    let (code, summary) = project.get("/setup-health/summary").await?;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(summary, refusal(NOT_SERVED_CHAINS));
    for uri in [
        format!("/setup-health/record?kind=Monitor&id={monitor}"),
        format!(
            "/setup-health/record?kind=OnCallDutyPolicy&id={}",
            project.policy
        ),
    ] {
        let (code, answer) = project.get(&uri).await?;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(answer, refusal(NOT_SERVED_CHAINS), "{uri}");
    }
    // A record whose findings no monitor's incidents or alerts bear on is answered.
    let (code, page) = project
        .get(&format!(
            "/setup-health/record?kind=OnCallDutyPolicySchedule&id={}",
            project.schedule
        ))
        .await?;
    assert_eq!(code, StatusCode::OK, "{page}");
    assert_eq!(
        checks(&page, "findings"),
        vec!["schedule_has_nobody_on_call"]
    );

    // A manual monitor opens nothing by itself; a person on the policy is paged, and whether
    // they can be is not worked out here.
    exec(
        &project.pool,
        r#"UPDATE "Monitor" SET "monitorType" = 'Manual' WHERE "_id" = $1"#,
        &[monitor],
    )
    .await?;
    let (code, _) = project.get("/setup-health?refresh=true").await?;
    assert_eq!(code, StatusCode::OK);
    let rule: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OnCallDutyPolicyEscalationRule" WHERE "onCallDutyPolicyId" = $1"#,
    )
    .bind(project.policy)
    .fetch_optional(&project.pool)
    .await?;
    exec(
        &project.pool,
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 1, NOW(), NOW())"#,
        &[
            Uuid::new_v4(),
            project.id,
            project.policy,
            rule.ok_or("the policy has a rule")?,
            project.owner,
        ],
    )
    .await?;
    let (code, answer) = project.get("/setup-health?refresh=true").await?;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(answer, refusal(NOT_SERVED_RESPONDERS));
    let (code, page) = project
        .get(&format!("/setup-health/record?kind=Monitor&id={monitor}"))
        .await?;
    assert_eq!(code, StatusCode::OK, "{page}");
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

    // Settings the environment gives are not described here: a failure is not judged.
    project.state.setup_health.configure(SetupHealthSettings {
        env: EnvSource::from_pairs([
            ("GLOBAL_EMAIL_SERVER_TYPE", "Resend"),
            ("GLOBAL_EMAIL_RESEND_API_KEY", "re_key"),
            ("GLOBAL_EMAIL_FROM_EMAIL", "ops@acme.test"),
        ]),
        ..SetupHealthSettings::default()
    });
    let (code, answer) = project.get("/setup-health?refresh=true").await?;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(answer, refusal(NOT_SERVED_SERVER_EMAIL));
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
