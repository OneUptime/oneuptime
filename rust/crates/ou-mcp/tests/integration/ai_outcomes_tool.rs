//! `get_ai_outcomes` reads AI Results as Node's tool did (#14784): what OneUptime AI's work came
//! to across the caller's project over twelve weeks, or the records one of its numbers counts -
//! through the readers the AI Results page's routes call, as its caller, an API key too, each
//! part as they may read it; their text redacted; a part they may not read refused with the
//! route's words; arguments Node refused refused.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, TimeZone, Utc};
use http_body_util::BodyExt as _;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_incidents::incidents_api::{
    read_ai_outcome_records, read_ai_outcomes, AiOutcomeRecordsRequest,
};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::state::{
    AiActivityLogEntry, IncidentsDomainState, IncidentsSharedParts, IncidentsStore, ManualClock,
    ReferenceAiDraftProvider, ReferenceTranscriptProvider, UndeliveredNotificationDispatcher,
};
use ou_mcp::closed_loop_tools::GET_AI_OUTCOMES_TOOL_NAME;
use ou_mcp::telemetry_tools::suggestion_for_status;
use ou_mcp::*;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "ai-outcomes-tool-secret";
const DASHBOARD: &str = "https://oneuptime.test/dashboard";
const CANNOT_READ: &str =
    "Your role cannot read what this number counts. A Project Admin can give you access.";

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 3, 18, 15, 0, 0)
        .single()
        .unwrap_or_default()
}

/// AI Results through the incidents domain's own readers, as the app hands them over.
#[derive(Debug)]
struct DomainAiOutcomes(Arc<IncidentsDomainState>);

fn read_error(error: ou_domain_incidents::state::DomainError) -> AiOutcomesReadError {
    AiOutcomesReadError {
        status: error.status_code().as_u16(),
        message: error.to_string(),
    }
}

#[async_trait::async_trait]
impl McpAiOutcomes for DomainAiOutcomes {
    async fn outcomes(
        &self,
        props: &InteractionProps,
        project_id: &str,
    ) -> Result<Value, AiOutcomesReadError> {
        read_ai_outcomes(&self.0, props, project_id)
            .await
            .map_err(read_error)
    }

    async fn records(
        &self,
        props: &InteractionProps,
        project_id: &str,
        ask: &AiOutcomeRecordsAsk,
    ) -> Result<Value, AiOutcomesReadError> {
        let request = AiOutcomeRecordsRequest {
            part: ask.part.clone(),
            outcome: ask.outcome.clone(),
            window_end: None,
            skip: ask.skip,
            page_size: ask.page_size,
        };
        read_ai_outcome_records(&self.0, props, project_id, &request)
            .await
            .map_err(read_error)
    }
}

/// The API keys the tests call with.
struct Keys {
    member: String,
    incidents: String,
    security: String,
    blocked: String,
    master: String,
}

struct World {
    pool: PgPool,
    store: Arc<PgIncidentsStore>,
    app: Router,
    keys: Keys,
    project: Uuid,
    state_id: Uuid,
    severity: Uuid,
}

fn grant(permission: &str) -> UserTenantAccessPermission {
    UserTenantAccessPermission {
        permissions: vec![UserPermission::allow(permission)],
        is_sso_sign_in_awaited: false,
    }
}

async fn exec(pool: &PgPool, sql: &str, ids: &[Uuid]) -> TestResult {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()));
    for id in ids {
        query = query.bind(*id);
    }
    query.execute(pool).await?;
    Ok(())
}

async fn world() -> Result<Option<(ou_testkit::TestPgDatabase, World)>, Box<dyn std::error::Error>>
{
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let [project, blocked_project, state_id, severity] = [(); 4].map(|()| Uuid::new_v4());
    for (id, name) in [(project, "AI Results"), (blocked_project, "Blocked")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $1::text, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(name)
        .execute(&pool)
        .await?;
    }
    exec(
        &pool,
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color",
               "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Identified', $1::text, '#000000', 1, TRUE, FALSE, FALSE, NOW(), NOW())"#,
        &[state_id, project],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color",
               "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Sev 1', $1::text, '#000000', 1, NOW(), NOW())"#,
        &[severity, project],
    )
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(SECRET));
    for (id, is_blocked) in [(project, false), (blocked_project, true)] {
        resolver.add_project(ProjectAuthState {
            project_id: id.to_string(),
            is_blocked,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let keys = Keys {
        member: Uuid::new_v4().to_string(),
        incidents: Uuid::new_v4().to_string(),
        security: Uuid::new_v4().to_string(),
        blocked: Uuid::new_v4().to_string(),
        master: Uuid::new_v4().to_string(),
    };
    for (key, project_id, permission) in [
        (&keys.member, project, "ProjectMember"),
        (&keys.incidents, project, "ReadProjectIncident"),
        (&keys.security, project, "SecurityViewer"),
        (&keys.blocked, blocked_project, "ProjectOwner"),
    ] {
        resolver.add_project_api_key(
            Uuid::parse_str(key)?,
            project_id.to_string(),
            Uuid::new_v4().to_string(),
            "Agent",
            grant(permission),
            false,
        );
    }
    resolver.set_master_api_key(Uuid::parse_str(&keys.master)?, None);

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let store = Arc::new(PgIncidentsStore::new(pool.clone()));
    let incidents = IncidentsDomainState::new(
        resolver.clone(),
        store.clone(),
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(UndeliveredNotificationDispatcher),
        SECRET,
        Arc::new(ManualClock::new(now())),
        IncidentsSharedParts::in_process(),
    );
    incidents.set_record_service(Arc::clone(&service));
    let backend = PgMcpBackend::with_auth_resolver(service, resolver.clone())
        .with_dashboard_base_url(DASHBOARD)
        .with_ai_outcomes(Arc::new(DomainAiOutcomes(incidents)));
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let oauth = Arc::new(McpOAuthServer::new(
        McpOAuthConfig::new("https", "mcp.oneuptime.test", "test-signing-key"),
        Arc::new(CimdResolver::new()),
        Arc::new(InMemoryLiveAccessChecker::new()),
        Arc::new(McpRateLimiter::new(cache)),
    ));
    let state = Arc::new(McpState::with_components(
        Arc::new(McpCatalog::build_from_schema_ir()),
        oauth,
        WritePolicy::default(),
        Arc::new(backend),
        Arc::new(PgApiKeyVerifier::new(resolver)),
    ));
    Ok(Some((
        database,
        World {
            pool,
            store,
            app: build_router(state),
            keys,
            project,
            state_id,
            severity,
        },
    )))
}

impl World {
    /// Calls `get_ai_outcomes` with `arguments` over `/mcp` as `api_key`: whether it failed, and
    /// what it said.
    async fn call(
        &self,
        api_key: &str,
        arguments: Value,
    ) -> Result<(bool, Value), Box<dyn std::error::Error>> {
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": GET_AI_OUTCOMES_TOOL_NAME, "arguments": arguments }
        });
        let request = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json")
            .header(HEADER_X_API_KEY, api_key)
            .body(Body::from(body.to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await?.to_bytes();
        let answer: Value = serde_json::from_slice(&bytes)?;
        let result = &answer["result"];
        Ok((
            result["isError"].as_bool().unwrap_or(false),
            result["structuredContent"].clone(),
        ))
    }

    async fn incident(&self, title: &str) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId",
                   "incidentSeverityId", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $1::text, $4, $5, 1, 'System', $6, $6)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(title)
        .bind(self.state_id)
        .bind(self.severity)
        .bind(now() - Duration::days(1))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// An investigation of `incident` a person confirmed, `hours_ago`.
    async fn investigation(
        &self,
        incident: Uuid,
        summary: &str,
        hours_ago: i64,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        self.store
            .add_ai_activity_log(AiActivityLogEntry {
                id: id.to_string(),
                project_id: self.project.to_string(),
                subject_kind: "incident".to_string(),
                subject_id: incident.to_string(),
                kind: "Investigation".to_string(),
                outcome: "Confirmed".to_string(),
                model: "gpt-5.1".to_string(),
                summary: summary.to_string(),
                created_at: now() - Duration::hours(hours_ago),
                ..AiActivityLogEntry::default()
            })
            .await?;
        Ok(id)
    }

    /// A Data Security issue and a proposal for it a person dismissed yesterday.
    async fn dismissed_proposal(&self) -> TestResult {
        let [store, issue, proposal] = [(); 3].map(|()| Uuid::new_v4());
        exec(
            &self.pool,
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Store', $1::text, 'S3Bucket', NOW(), NOW())"#,
            &[store, self.project],
        )
        .await?;
        exec(
            &self.pool,
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "title", "severity", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $1::text, 'public-read', 'Bucket is public', 'High', NOW(), NOW())"#,
            &[issue, self.project, store],
        )
        .await?;
        sqlx::query(
            r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId",
                   "dataSecurityIssueId", "kind", "work", "safety", "status", "title", "planKey",
                   "planFingerprint", "autonomy", "dismissedAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'BlockPublicAccess', 'Store', 'Safe', 'Dismissed',
                   'Block public access', $1::text, $1::text, 'Ask', $4, NOW(), NOW())"#,
        )
        .bind(proposal)
        .bind(self.project)
        .bind(issue)
        .bind(now() - Duration::days(1))
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// A refusal as Node's `buildErrorResult` answered it.
fn refused(status: u16, error: &str) -> Value {
    json!({
        "success": false,
        "tool": GET_AI_OUTCOMES_TOOL_NAME,
        "error": error,
        "statusCode": status,
        "suggestion": suggestion_for_status(status, false),
    })
}

fn ids_of(answer: &Value) -> Vec<String> {
    answer["records"]
        .as_array()
        .map(|records| {
            records
                .iter()
                .filter_map(|record| record["id"].as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The summary and the records, as an API key may read them: the numbers of the parts it may
/// read, null for the rest; a page of the records one number counts, their text redacted.
#[tokio::test]
async fn ai_results_are_read_as_the_api_key_may_read_them() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let checkout = w.incident("Checkout is down").await?;
    let first = w
        .investigation(checkout, "The 14:02 deploy broke checkout.", 3)
        .await?;
    let second = w
        .investigation(
            checkout,
            "Restarted by jane@example.com with password=hunter2",
            1,
        )
        .await?;
    w.dismissed_proposal().await?;

    let (failed, answer) = w.call(&w.keys.member, json!({})).await?;
    assert!(!failed, "{answer}");
    assert_eq!(answer["success"], true);
    assert_eq!(answer["tool"], GET_AI_OUTCOMES_TOOL_NAME);
    assert_eq!(answer["redactionCount"], 0);
    let outcomes = &answer["outcomes"];
    assert_eq!(outcomes["rootCauses"]["confirmed"], 2);
    assert_eq!(outcomes["rootCauses"]["completed"], 2);
    // A Project Member reads no Data Security.
    assert_eq!(outcomes["dataSecurity"], Value::Null);
    assert_eq!(outcomes["weeks"].as_array().map(Vec::len), Some(12));
    assert_eq!(
        answer["citation"],
        json!({
            "label": "AI Outcomes (12-week summary)",
            "url": format!("{DASHBOARD}/{}/ai/results", w.project),
        })
    );

    let (failed, answer) = w.call(&w.keys.security, json!({})).await?;
    assert!(!failed, "{answer}");
    assert_eq!(
        answer["outcomes"]["dataSecurity"]["proposals"]["dismissed"],
        1
    );
    assert_eq!(answer["outcomes"]["rootCauses"], Value::Null);

    // The records one number counts, a page at a time, newest first.
    let (failed, answer) = w
        .call(
            &w.keys.member,
            json!({ "part": "rootCauses", "outcome": "confirmed", "limit": 1 }),
        )
        .await?;
    assert!(!failed, "{answer}");
    assert_eq!(answer["part"], "rootCauses");
    assert_eq!(answer["outcome"], "confirmed");
    assert_eq!(answer["returnedCount"], 1);
    assert_eq!(answer["totalCount"], 2);
    assert_eq!(answer["nextSkip"], 1);
    assert_eq!(ids_of(&answer), vec![second.to_string()]);
    let summary = answer["records"][0]["summary"].as_str().ok_or("summary")?;
    assert!(
        !summary.contains("jane@example.com") && !summary.contains("hunter2"),
        "{answer}"
    );
    assert!(answer["redactionCount"]
        .as_u64()
        .is_some_and(|count| count >= 2));
    assert_eq!(answer["records"][0]["subject"]["title"], "Checkout is down");
    assert_eq!(
        answer["citation"],
        json!({
            "label": "AI Outcomes: rootCauses/confirmed (2)",
            "url": format!("{DASHBOARD}/{}/ai/results", w.project),
        })
    );
    let (_, answer) = w
        .call(
            &w.keys.member,
            json!({ "part": "rootCauses", "outcome": "confirmed", "limit": 1, "skip": 1 }),
        )
        .await?;
    assert_eq!(ids_of(&answer), vec![first.to_string()]);
    assert_eq!(answer["nextSkip"], Value::Null);
    assert_eq!(answer["redactionCount"], 0);
    Ok(())
}

/// What Node refused is refused: a part the key may not read (the route's words), a part or an
/// outcome alone, an outcome the part does not count, a part there is none of, an argument the
/// tool does not take, the Master API Key and a blocked project.
#[tokio::test]
async fn what_node_refused_is_refused() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let (failed, answer) = w
        .call(
            &w.keys.incidents,
            json!({ "part": "dataSecurityChanges", "outcome": "proven" }),
        )
        .await?;
    assert!(failed);
    assert_eq!(answer, refused(422, CANNOT_READ));
    let (failed, answer) = w
        .call(
            &w.keys.incidents,
            json!({ "part": "pages", "outcome": "holding" }),
        )
        .await?;
    assert!(failed);
    assert_eq!(answer, refused(422, CANNOT_READ));

    let both = "Pass both 'part' and 'outcome' to drill into AI outcome records, or omit both for the 12-week summary.";
    for arguments in [json!({ "part": "leaks" }), json!({ "outcome": "fixed" })] {
        let (failed, answer) = w.call(&w.keys.member, arguments).await?;
        assert!(failed);
        assert_eq!(answer, refused(400, both));
    }
    let (failed, answer) = w
        .call(
            &w.keys.member,
            json!({ "part": "leaks", "outcome": "confirmed" }),
        )
        .await?;
    assert!(failed);
    assert_eq!(
        answer,
        refused(400, "Invalid outcome 'confirmed' for part 'leaks'.")
    );
    let (failed, answer) = w
        .call(
            &w.keys.member,
            json!({ "part": "investigations", "outcome": "confirmed" }),
        )
        .await?;
    assert!(failed);
    assert_eq!(answer["statusCode"], 400);
    assert!(answer["error"]
        .as_str()
        .is_some_and(|error| error.starts_with("Invalid 'part': \"investigations\".")));
    let (failed, answer) = w.call(&w.keys.member, json!({ "window": "7d" })).await?;
    assert!(failed);
    assert_eq!(
        answer,
        refused(400, "Unexpected argument(s) for 'get_ai_outcomes': window.")
    );

    for key in [&w.keys.master, &w.keys.blocked] {
        let (failed, answer) = w.call(key, json!({})).await?;
        assert!(failed, "{answer}");
        assert!(answer.get("outcomes").is_none(), "{answer}");
    }
    Ok(())
}
