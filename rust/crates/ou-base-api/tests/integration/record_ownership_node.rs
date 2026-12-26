//! `POST /<record>/record-ownership`, pinned to Node.
//!
//! `fixtures/record_ownership_rows.sql` writes people, two projects, teams given grants on
//! monitors (scoped to Owned, over every monitor, of a role no scope applies to, a block), a
//! probe, and monitors with who owns each: a person, teams, rows since deleted or filed under
//! the other project. `fixtures/node_record_ownership.json` is what Node's
//! `POST /monitor/record-ownership` (`RecordOwnershipRoute`: `UserMiddleware`,
//! `requireUserAuthentication`, the route, and `expressErrorHandler` for what it hands on)
//! answered each caller there - its status, its body and the headers it keeps the answer from
//! caches with - run with ts-jest against a database seeded from that file. Each case here asks
//! the Rust route the same, as the same person in the same session, of a database seeded the
//! same way.

use axum::body::Body;
use axum::Router;
use http::{header, Method, Request};
use http_body_util::BodyExt as _;
use ou_base_api::router::{BaseApiConfig, BaseApiRouter};
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn Error>>;

const SIGNING_KEY: &str = concat!("record-", "ownership-", "signing-", "value");

/// The longest one ask may take before the test gives up on it.
const ASK_BOUND: Duration = Duration::from_secs(60);

fn answers() -> Result<Value, serde_json::Error> {
    serde_json::from_str(include_str!("../fixtures/node_record_ownership.json"))
}

/// A fresh database with Node's schema and the fixture's rows.
async fn seeded() -> Result<Option<(TestPgDatabase, PgPool)>, Box<dyn Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    sqlx::raw_sql(include_str!("../fixtures/record_ownership_rows.sql"))
        .execute(&pool)
        .await?;
    Ok(Some((db, pool)))
}

/// The API over the database, as the server mounts it: Node's billing and Enterprise Edition
/// off, as the run that wrote the answers had them.
fn api_on(pool: &PgPool) -> Router {
    let settings = PgAuthSettings {
        encryption_secret: Some(SIGNING_KEY.to_string()),
        previous_encryption_secret: None,
        billing_enabled: false,
        subscription_plans: Vec::new(),
        mcp_oauth_enabled: false,
        enterprise_edition: false,
    };
    BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        auth_resolver: Arc::new(PgAuthResolver::with_signing_key(
            pool.clone(),
            settings,
            SIGNING_KEY.to_string(),
        )),
        service_config: PgServiceConfig::default(),
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    })
}

fn text<'a>(case: &'a Value, name: &str) -> Result<&'a str, Box<dyn Error>> {
    Ok(case[name]
        .as_str()
        .ok_or_else(|| format!("{name} is not text in {case}"))?)
}

/// What the Rust route answers the case's caller, in the fixture's terms.
async fn rust_answer(app: &Router, case: &Value) -> Result<Value, Box<dyn Error>> {
    let now = chrono::Utc::now().timestamp();
    let token = sign_session_token(
        SIGNING_KEY,
        &SessionTokenFields {
            user_id: text(case, "userId")?.to_string(),
            email: "someone@example.com".to_string(),
            name: "Someone".to_string(),
            timezone: None,
            is_master_admin: case["isMasterAdmin"].as_bool() == Some(true),
            is_global_login: true,
            session_id: text(case, "sessionId")?.to_string(),
            signed_in_at_ms: None,
            last_active_at_ms: None,
        },
        now - 60,
        900,
    );
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/monitor/record-ownership")
        .header("authorization", format!("Bearer {token}"))
        .header("tenantid", text(case, "tenantId")?)
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(
            &json!({ "ids": case["ids"] }),
        )?))?;
    let response = tokio::time::timeout(ASK_BOUND, app.clone().oneshot(request)).await??;
    let header_text = |name: header::HeaderName| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    };
    let status = response.status().as_u16();
    let (cache_control, pragma, expires) = (
        header_text(header::CACHE_CONTROL),
        header_text(header::PRAGMA),
        header_text(header::EXPIRES),
    );
    let body = tokio::time::timeout(ASK_BOUND, response.into_body().collect())
        .await??
        .to_bytes();
    Ok(json!({
        "status": status,
        "cacheControl": cache_control,
        "pragma": pragma,
        "expires": expires,
        "body": serde_json::from_slice::<Value>(&body)?,
    }))
}

/// What Node's route answered, and what is new since: an AI insight about a monitor is for those
/// who own the monitor (#18911).
fn with_insights(body: &Value) -> Result<Value, Box<dyn Error>> {
    let mut body = body.clone();
    let tables = body["tables"].as_array_mut().ok_or("no tables")?;
    let tests = tables
        .iter()
        .position(|table| table["tableName"] == "MonitorTest")
        .ok_or("no tests of the monitor")?;
    tables.insert(
        tests,
        json!({
            "tableName": "AIInsight",
            "key": "resourceId",
            "operations": ["create", "read", "update", "delete"],
        }),
    );
    Ok(body)
}

#[tokio::test]
async fn each_caller_is_answered_as_node_answers_them() -> TestResult {
    let answers = answers()?;
    let cases = answers["cases"].as_array().ok_or("no cases")?;
    assert_eq!(cases.len(), 4);
    let (_db, pool) = ou_testkit::or_skip!(seeded().await?);
    let app = api_on(&pool);
    for case in cases {
        let node = json!({
            "status": case["status"],
            "cacheControl": case["cacheControl"],
            "pragma": case["pragma"],
            "expires": case["expires"],
            "body": with_insights(&case["body"])?,
        });
        assert_eq!(rust_answer(&app, case).await?, node, "{}", case["name"]);
    }
    Ok(())
}
