//! A citation's evidence loaded again for someone who may read only part of what it read
//! (#14462), on PostgreSQL: as Node ran the tool under the viewer's own props, they are shown
//! what of it they may read - the monitors their labels reach, the telemetry of the resources
//! they may read, the setup health and the chain of a monitor as they may see them - and
//! refused, in Node's words, a tool whose permissions a team of theirs blocks.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_ai::incidents_tool_reads::{
    install_incidents_tool_reader, no_monitor_named, IncidentsToolRead, IncidentsToolReader,
};
use ou_ai::*;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::{Arc, Mutex};
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type AnyResult<T> = Result<T, Box<dyn std::error::Error>>;

/// A model that is never asked: the run is seeded as the runner wrote it.
#[derive(Debug)]
struct Silent;

#[async_trait]
impl LlmCompletionBackend for Silent {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        Err(LlmError::InvalidConfig(
            "no model is asked in this test".to_string(),
        ))
    }
}

/// The telemetry store: every query it is sent is kept, and it answers one log line.
#[derive(Debug, Default)]
struct Telemetry {
    sent: Mutex<Vec<String>>,
}

#[async_trait]
impl ClickHouseQueryClient for Telemetry {
    async fn query_json_rows(&self, sql: &str) -> Result<Vec<Value>, String> {
        self.sent
            .lock()
            .map_err(|_| "poisoned".to_string())?
            .push(sql.to_string());
        Ok(vec![
            json!({ "time": "2026-12-18 10:00:00", "body": "pool exhausted" }),
        ])
    }
}

/// The incidents domain, as the app installs it: it says whom it read as, and finds a monitor
/// by its name among `monitors`.
#[derive(Debug)]
struct Incidents {
    monitors: Vec<(&'static str, Uuid)>,
}

#[async_trait]
impl IncidentsToolReader for Incidents {
    async fn setup_health(
        &self,
        _project_id: Uuid,
        props: &InteractionProps,
        _include_dismissed: bool,
    ) -> Result<IncidentsToolRead, String> {
        Ok(IncidentsToolRead::json(
            &json!({ "readAs": props.user_id }),
            0,
        ))
    }

    async fn who_is_told(
        &self,
        _project_id: Uuid,
        props: &InteractionProps,
        monitor: &str,
    ) -> Result<IncidentsToolRead, String> {
        let (_, id) = self
            .monitors
            .iter()
            .find(|(name, _)| *name == monitor)
            .ok_or_else(|| no_monitor_named(monitor))?;
        Ok(IncidentsToolRead {
            text: format!(
                "{monitor} tells the on-call team (read as {}).",
                props.user_id.as_deref().unwrap_or_default()
            ),
            row_count: 1,
            found_monitor: Some(*id),
        })
    }
}

/// Whose telemetry each person may read: `limited` the logs of `service` alone.
struct Scopes {
    limited: Uuid,
    service: Uuid,
}

#[async_trait]
impl TelemetryReadScopes for Scopes {
    async fn read_scope(
        &self,
        props: &InteractionProps,
        table: &str,
    ) -> Result<TelemetryScope, String> {
        if props.user_id.as_deref() == Some(self.limited.to_string().as_str())
            && table == "LogItemV3"
        {
            return Ok(TelemetryScope {
                readable_ids: Some(vec![self.service.to_string()]),
                blocked_ids: Vec::new(),
            });
        }
        Ok(TelemetryScope::project_wide())
    }
}

fn provider() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("test-key".to_string()),
        base_url: None,
        model_name: Some("gpt-4o-mini".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

/// A signed-in person.
#[derive(Debug, Clone)]
struct Caller {
    user_id: Uuid,
    jwt: String,
    project: Uuid,
}

async fn one(pool: &PgPool, sql: &str, project: Uuid, text: &str) -> AnyResult<Uuid> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(project)
        .bind(text)
        .fetch_one(pool)
        .await?)
}

async fn caller(
    pool: &PgPool,
    resolver: &InMemoryAuthResolver,
    project: Uuid,
    permissions: Vec<UserPermission>,
) -> AnyResult<Caller> {
    let user_id = Uuid::new_v4();
    let email = format!("user-{user_id}@example.test");
    sqlx::query(r#"INSERT INTO "User" ("_id", version, email, slug) VALUES ($1, 1, $2, $2)"#)
        .bind(user_id)
        .bind(&email)
        .execute(pool)
        .await?;
    resolver.set_user_tenant_permissions(
        user_id.to_string(),
        project.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions,
        },
        vec![],
    );
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: Some(format!("session-{user_id}")),
        is_master_admin: false,
        exp: Some(Utc::now().timestamp() + 3600),
    })?;
    Ok(Caller {
        user_id,
        jwt,
        project,
    })
}

async fn seed_incident(
    pool: &PgPool,
    project: Uuid,
    title: &str,
    private: bool,
) -> AnyResult<Uuid> {
    let state = one(
        pool,
        r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState")
           VALUES (1, $1, 'Created', $2, '#ef4444', 1, TRUE) RETURNING "_id""#,
        project,
        &format!("created-{}", Uuid::new_v4().simple()),
    )
    .await?;
    let severity = one(
        pool,
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Sev1', $2, '#ef4444', 1) RETURNING "_id""#,
        project,
        &format!("sev-{}", Uuid::new_v4().simple()),
    )
    .await?;
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "isPrivate")
           VALUES (1, $1, $2, $3, $4, $5, $6) RETURNING "_id""#,
    )
    .bind(project)
    .bind(title)
    .bind(format!("incident-{}", Uuid::new_v4().simple()))
    .bind(state)
    .bind(severity)
    .bind(private)
    .fetch_one(pool)
    .await?)
}

async fn post(app: &axum::Router, caller: &Caller, body: Value) -> AnyResult<(StatusCode, Value)> {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/ai-investigation/evidence")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {}", caller.jwt))
        .header("tenantid", caller.project.to_string())
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

/// What the evidence's text says, read back as the tool's JSON answer.
fn answer_of(rows: &Value) -> AnyResult<Value> {
    let text = rows["text"].as_str().ok_or("the evidence has no text")?;
    Ok(serde_json::from_str(text)?)
}

/// The names of the monitors an answer lists.
fn monitor_names(answer: &Value) -> Vec<String> {
    answer["monitors"]
        .as_array()
        .map(|monitors| {
            monitors
                .iter()
                .filter_map(|monitor| monitor["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn evidence_is_loaded_again_with_what_its_viewer_may_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug, "enableAi") VALUES (1, 'Evidence', $1, TRUE) RETURNING "_id""#,
    )
    .bind(format!("evidence-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let resolver = Arc::new(InMemoryAuthResolver::new("evidence-for-viewer-jwt-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });

    // Two monitors, one of them labelled "checkout".
    let checkout = one(
        &pool,
        r#"INSERT INTO "Label" (version, "projectId", name, slug, color) VALUES (1, $1, 'checkout', $2, '#000000') RETURNING "_id""#,
        project,
        &format!("checkout-{}", Uuid::new_v4().simple()),
    )
    .await?;
    let online = one(
        &pool,
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", priority)
           VALUES (1, $1, 'Online', $2, '#22c55e', TRUE, 1) RETURNING "_id""#,
        project,
        &format!("online-{}", Uuid::new_v4().simple()),
    )
    .await?;
    let mut monitors = Vec::new();
    for name in ["Checkout API", "Billing API"] {
        let monitor: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
               VALUES (1, $1, $2, $3, 'API', $4) RETURNING "_id""#,
        )
        .bind(project)
        .bind(name)
        .bind(format!("monitor-{}", Uuid::new_v4().simple()))
        .bind(online)
        .fetch_one(&pool)
        .await?;
        monitors.push(monitor);
    }
    sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
        .bind(monitors[0])
        .bind(checkout)
        .execute(&pool)
        .await?;
    install_incidents_tool_reader(Arc::new(Incidents {
        monitors: vec![("Checkout API", monitors[0]), ("Billing API", monitors[1])],
    }));

    // The incident investigated, and a private one only its owners and the admins read.
    let incident = seed_incident(&pool, project, "Checkout API 503 spike", false).await?;
    let private = seed_incident(&pool, project, "Private incident", true).await?;

    let labelled = |permission: &str| {
        UserPermission::allow(permission).with_labels(vec![checkout.to_string()])
    };
    let owner = caller(
        &pool,
        &resolver,
        project,
        vec![UserPermission::allow("ProjectOwner")],
    )
    .await?;
    // Reads every incident, and the monitors labelled "checkout".
    let pat = caller(
        &pool,
        &resolver,
        project,
        vec![
            UserPermission::allow("ReadProjectIncident"),
            labelled("ReadProjectMonitor"),
        ],
    )
    .await?;
    // Reads every incident and nothing else.
    let ines = caller(
        &pool,
        &resolver,
        project,
        vec![UserPermission::allow("ReadProjectIncident")],
    )
    .await?;
    // Reads the project, but a team of theirs blocks the monitors labelled "checkout".
    let bea = caller(
        &pool,
        &resolver,
        project,
        vec![
            UserPermission::allow("Viewer"),
            UserPermission {
                is_block_permission: true,
                ..labelled("ReadProjectMonitor")
            },
        ],
    )
    .await?;
    // Reads every incident, and the logs of one service alone.
    let lou = caller(
        &pool,
        &resolver,
        project,
        vec![
            UserPermission::allow("ReadProjectIncident"),
            labelled("ReadTelemetryServiceLog"),
        ],
    )
    .await?;
    let service_of_lou = Uuid::new_v4();

    // The run, with the tool calls its report cites, as the runner writes them.
    let run: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId", "createdAt", "startedAt", "completedAt")
           VALUES (1, $1, 'Investigation', 'Completed', $2, now(), now(), now()) RETURNING "_id""#,
    )
    .bind(project)
    .bind(incident)
    .fetch_one(&pool)
    .await?;
    let calls = [
        ("C1", "query_monitors", json!({})),
        ("C2", "get_setup_health", json!({})),
        ("C3", "search_logs", json!({ "bodySearchText": "pool" })),
        (
            "C4",
            "get_incident_timeline",
            json!({ "incidentId": private.to_string() }),
        ),
        ("C5", "who_is_told", json!({ "monitor": "Checkout API" })),
        ("C6", "who_is_told", json!({ "monitor": "Billing API" })),
    ];
    for (sequence, (citation, tool, arguments)) in (1_i32..).zip(calls) {
        sqlx::query(
            r#"INSERT INTO "AIRunEvent" (version, "projectId", "aiRunId", sequence, "eventType", "toolName", "toolArguments", "resultSummary", "citationId", "createdAt")
               VALUES (1, $1, $2, $3, 'ToolCallCompleted', $4, $5, $6, $7, now())"#,
        )
        .bind(project)
        .bind(run)
        .bind(sequence)
        .bind(tool)
        .bind(&arguments)
        .bind(json!({ "rowCount": 1 }))
        .bind(citation)
        .execute(&pool)
        .await?;
    }

    let telemetry = Arc::new(Telemetry::default());
    let cache = Arc::new(ou_cache::LocalCacheBackend::new(100));
    let billing = Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger)));
    let store: Arc<dyn AiPipelineStore> = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&service),
    ));
    let state = AiState::with_pipeline_store(provider(), billing, Arc::new(Silent), store)
        .with_auth_resolver(Arc::clone(&resolver) as Arc<dyn AuthResolver>)
        .with_server_products(ServerProducts::new(Arc::clone(&service), "", false))
        .with_clickhouse_client(Arc::clone(&telemetry) as Arc<dyn ClickHouseQueryClient>)
        .with_telemetry_read_scopes(Arc::new(Scopes {
            limited: lou.user_id,
            service: service_of_lou,
        }));
    let app = build_app_pipelines_router(Arc::new(state));
    let evidence = |citation: &str| {
        let mut body = Map::new();
        body.insert("subjectType".to_string(), json!("incident"));
        body.insert("subjectId".to_string(), json!(incident.to_string()));
        body.insert("investigationRunId".to_string(), json!(run.to_string()));
        body.insert("citationId".to_string(), json!(citation));
        Value::Object(body)
    };

    // The monitors: the owner reads both, Pat the one their label reaches.
    let (status, rows) = post(&app, &owner, evidence("C1")).await?;
    assert_eq!(status, StatusCode::OK, "{rows}");
    assert_eq!(
        monitor_names(&answer_of(&rows)?),
        vec!["Billing API", "Checkout API"]
    );
    assert_eq!(rows["rowCount"], json!(2));
    let (status, rows) = post(&app, &pat, evidence("C1")).await?;
    assert_eq!(status, StatusCode::OK, "{rows}");
    let answer = answer_of(&rows)?;
    assert_eq!(monitor_names(&answer), vec!["Checkout API"]);
    assert_eq!(answer["count"], json!(1));
    assert_eq!(rows["rowCount"], json!(1));
    assert_eq!(rows["toolName"], json!("query_monitors"));
    assert_eq!(rows["isTruncated"], json!(false));

    // Who may not read monitors, or is blocked from some, is refused the tool in Node's words.
    for (viewer, citation, tool) in [
        (&ines, "C1", "query_monitors"),
        (&bea, "C1", "query_monitors"),
        (&ines, "C3", "search_logs"),
        (&ines, "C2", "get_setup_health"),
    ] {
        let (status, answer) = post(&app, viewer, evidence(citation)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(
            answer["message"],
            json!(format!("Permission denied for tool: {tool}"))
        );
    }

    // The setup health is read again as the viewer, who is told only of what they may read.
    for viewer in [&bea, &owner] {
        let (status, rows) = post(&app, viewer, evidence("C2")).await?;
        assert_eq!(status, StatusCode::OK, "{rows}");
        assert_eq!(
            answer_of(&rows)?["readAs"],
            json!(viewer.user_id.to_string())
        );
        assert_eq!(rows["toolName"], json!("get_setup_health"));
    }

    // Who a monitor tells is read again as the viewer, of a monitor they may read; one their
    // labels do not reach is not found, in Node's words.
    let (status, rows) = post(&app, &pat, evidence("C5")).await?;
    assert_eq!(status, StatusCode::OK, "{rows}");
    assert_eq!(
        rows["text"],
        json!(format!(
            "Checkout API tells the on-call team (read as {}).",
            pat.user_id
        ))
    );
    assert_eq!(rows["rowCount"], json!(1));
    let (status, answer) = post(&app, &pat, evidence("C6")).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["message"], json!(no_monitor_named("Billing API")));
    let (status, rows) = post(&app, &owner, evidence("C6")).await?;
    assert_eq!(status, StatusCode::OK, "{rows}");
    assert_eq!(
        rows["text"],
        json!(format!(
            "Billing API tells the on-call team (read as {}).",
            owner.user_id
        ))
    );

    // The logs are read from the resources the viewer may read, and from every one for the
    // owner.
    let sent = |telemetry: &Telemetry| -> AnyResult<Vec<String>> {
        Ok(telemetry
            .sent
            .lock()
            .map_err(|_| "poisoned")?
            .drain(..)
            .collect())
    };
    let (status, rows) = post(&app, &lou, evidence("C3")).await?;
    assert_eq!(status, StatusCode::OK, "{rows}");
    let queries = sent(&telemetry)?;
    assert_eq!(queries.len(), 1, "{queries:?}");
    assert!(
        queries[0].contains(&format!(
            "projectId = '{project}' AND primaryEntityId IN ('{service_of_lou}')"
        )),
        "{}",
        queries[0]
    );
    assert!(queries[0].contains("FROM LogItemV3"), "{}", queries[0]);
    assert_eq!(rows["rowCount"], json!(1));
    let (status, rows) = post(&app, &owner, evidence("C3")).await?;
    assert_eq!(status, StatusCode::OK, "{rows}");
    let queries = sent(&telemetry)?;
    assert_eq!(queries.len(), 1, "{queries:?}");
    // Held by no condition on the resources.
    assert!(
        !queries[0].contains("AND primaryEntityId"),
        "{}",
        queries[0]
    );

    // A private incident Pat may not read is not found, as Node's tool said; the owner reads
    // its timeline.
    let (status, rows) = post(&app, &pat, evidence("C4")).await?;
    assert_eq!(status, StatusCode::OK, "{rows}");
    assert_eq!(
        rows["text"],
        json!(format!("Incident {private} was not found in this project."))
    );
    assert_eq!(rows["rowCount"], json!(0));
    let (status, rows) = post(&app, &owner, evidence("C4")).await?;
    assert_eq!(status, StatusCode::OK, "{rows}");
    assert_eq!(answer_of(&rows)?["incidentId"], json!(private.to_string()));
    Ok(())
}
