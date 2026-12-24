//! A source map a team uploads after its build, and all that read it when an error of the web app
//! comes in: the exception's page, AI's exception analysis, and Data Security, which says where in
//! the code personal data leaks from (#17142).

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::request::Parts;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use ou_ai::stack_frame_enricher::{enrich, EnrichInput};
use ou_analytics_api::caller::CallerResolver;
use ou_analytics_api::scope::CallerContext;
use ou_analytics_api::{analytics_router, AnalyticsApiError, AnalyticsApiState};
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_domain_platform::data_security::content_scan::setup::scan_setup;
use ou_domain_platform::data_security::kinds::kind;
use ou_domain_platform::data_security::telemetry::leak_locator::{
    locate_finding, TelemetryLeakFindingToLocate,
};
use ou_ingest::auth::{InMemoryTelemetryKeyStore, TelemetryKeyPolicy};
use ou_ingest::source_maps::{self, SourceMapState};
use ou_telemetry::source_maps::DEFAULT_MAX_BYTES_PER_RESOLVE;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use crate::support::TestResult;

const KEY: &str = "source-maps-test-key";
const RELEASE: &str = "1.2.3";
/// The map of `main.abc123.js`: column 46 of its one line is `onSelect` in line 6 of
/// `src/greet.ts`, column 61 `greet` in line 7.
const MAP: &str = r#"{"version":3,"file":"main.abc123.js","names":["greet","name","onSelect"],"sources":["webpack://my-app/./src/greet.ts"],"sourcesContent":["export function greet(user) {\n  const name = user.name;\n  return `Hello, ${name}!`;\n}\n\nexport function onSelect(item) {\n  return greet(item.owner);\n}"],"mappings":"AAAgBA,oBACRC,yBAIQC,eACPF"}"#;
const STACK: &str = "TypeError: item is undefined
    at t.n (https://shop.example.com/assets/main.abc123.js:1:46)
    at t.r (https://shop.example.com/assets/main.abc123.js:1:61)";

/// The owner of a project, whoever asks.
struct Owner(Uuid);

#[async_trait]
impl CallerResolver for Owner {
    async fn resolve_caller(
        &self,
        _request: &Parts,
        _body: Option<&Value>,
    ) -> Result<CallerContext, AnalyticsApiError> {
        let user = Uuid::nil().to_string();
        Ok(CallerContext::project_owner(self.0.to_string(), user))
    }
}

async fn post(
    router: Router,
    uri: &str,
    content_type: &str,
    body: impl Into<Body>,
) -> TestResult<Value> {
    let answer = router
        .oneshot(
            Request::post(uri)
                .header("x-oneuptime-token", KEY)
                .header("content-type", content_type)
                .body(body.into())?,
        )
        .await?;
    let status = answer.status();
    let body: Value = serde_json::from_slice(&to_bytes(answer.into_body(), 1 << 20).await?)?;
    assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    Ok(body)
}

#[tokio::test]
async fn an_uploaded_source_map_names_the_file_and_the_line_wherever_it_is_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', 'shop')"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;

    let keys = InMemoryTelemetryKeyStore::new();
    keys.upsert_key(TelemetryKeyPolicy::server(
        Uuid::new_v4().to_string(),
        project.to_string(),
        KEY,
    ));
    let uploads = source_maps::router(SourceMapState::postgres(
        Arc::new(keys),
        BlobStore::from_config(&BlobBackendConfig::Memory)?,
        pool.clone(),
    ));
    let part = |disposition: &str, value: &str| {
        format!("--form\r\nContent-Disposition: form-data; {disposition}\r\n\r\n{value}\r\n")
    };
    let form = [
        part(r#"name="serviceName""#, "web-shop"),
        part(r#"name="serviceVersion""#, RELEASE),
        part(r#"name="files"; filename="main.abc123.js.map""#, MAP),
        "--form--\r\n".to_string(),
    ]
    .concat();
    let uploaded = post(
        uploads,
        "/source-maps/v1/upload",
        "multipart/form-data; boundary=form",
        form,
    )
    .await?;
    let service = uploaded["serviceId"].as_str().ok_or("no service")?;

    // The exception's page.
    let frame = |column: u32| {
        json!({
            "functionName": "n",
            "fileName": "https://shop.example.com/assets/main.abc123.js",
            "lineNumber": 1,
            "columnNumber": column,
            "inApp": true,
        })
    };
    let page = post(
        analytics_router(Arc::new(
            AnalyticsApiState::new(ch.clone(), Arc::new(Owner(project))).with_pg_pool(pool.clone()),
        )),
        "/telemetry/exceptions/resolve-stack-trace",
        "application/json",
        json!({
            "serviceId": service,
            "serviceVersion": RELEASE,
            "frames": [frame(46), frame(61)],
        })
        .to_string(),
    )
    .await?;
    let counts = (&page["sourceMapCount"], &page["resolvedCount"]);
    assert_eq!(counts, (&json!(1), &json!(2)), "{page}");
    let first = &page["frames"][0];
    assert_eq!(first["originalFileName"], "src/greet.ts");
    assert_eq!(first["originalLineNumber"], 6);
    assert_eq!(first["originalFunctionName"], "onSelect");
    assert_eq!(first["sourceCodeSnippet"]["highlightLine"], 6);

    // AI's exception analysis.
    let told = enrich(
        Some(&pool),
        EnrichInput {
            project_id: project,
            service_id: Some(service),
            service_version: Some(RELEASE),
            fallback_service_version: None,
            stack_trace: STACK,
            include_snippets: true,
        },
        DEFAULT_MAX_BYTES_PER_RESOLVE,
    )
    .await;
    assert_eq!(told.resolved_count, 2);
    let line_of = |line: &str| told.enriched_stack_trace.contains(line);
    assert!(
        line_of("src/greet.ts:6") && line_of("src/greet.ts:7"),
        "{}",
        told.enriched_stack_trace
    );

    // Data Security: a log of the web app holds an address, and the stack it was sent from.
    let app = Uuid::new_v4();
    let now = Utc::now();
    let at = now - Duration::minutes(5);
    ch.insert_json_each_row_bytes(
        "LogItemV3",
        json!({
            "_id": Uuid::now_v7().to_string(),
            "projectId": project.to_string(),
            "primaryEntityId": app.to_string(),
            "primaryEntityType": "RealUserMonitor",
            "time": format_clickhouse_datetime64(at),
            "timeUnixNano": at.timestamp_nanos_opt().ok_or("a time")?,
            "severityText": "ERROR",
            "severityNumber": 17,
            "body": "Checkout failed",
            "attributes": {
                "user.email": "bob@acme.io",
                "resource.service.version": RELEASE,
                "exception.stacktrace": STACK,
            },
            "sessionId": "session-1",
            "retentionDate": format_clickhouse_datetime(at + Duration::days(15)),
            "createdAt": format_clickhouse_datetime(at),
        })
        .to_string()
        .as_bytes(),
    )
    .await?;
    let located = locate_finding(
        &pool,
        Some(&ch),
        project,
        &TelemetryLeakFindingToLocate {
            finding_id: "finding".to_string(),
            store_kind: kind::TELEMETRY_SESSION_REPLAYS.to_string(),
            owner_id: app.to_string(),
            source_map_service_id: Some(service.to_string()),
            location: "logs.attributes.user.email".to_string(),
            data_type_id: "email-address".to_string(),
            sample_records: Vec::new(),
            last_seen_at: Some(now),
            is_found_by_model: false,
        },
        &scan_setup(&pool, project, "", now).await?,
        &|id: &str| id.to_string(),
        now,
    )
    .await;
    let [place] = located.places.as_slice() else {
        return Err(format!("not one place: {located:?}").into());
    };
    assert_eq!(place.file_path.as_deref(), Some("src/greet.ts"));
    assert_eq!(place.function_name.as_deref(), Some("onSelect"));
    assert_eq!(place.line_number, Some(6));
    Ok(())
}
