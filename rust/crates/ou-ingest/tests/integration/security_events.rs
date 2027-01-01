//! Security events as `/security-events/v1/ingest` files them (`SecurityEventsIngestService.ts`):
//! under the service the request names, else the first event's product or vendor, else
//! `Security Events`; kept as long as that service or the project says; in the format the
//! address, the header or the body names; and a request with nothing to store is refused.

use crate::otlp_service::Pipeline;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use chrono::NaiveDateTime;
use http_body_util::BodyExt;
use ou_db_pg::testing::fresh_pool;
use ou_ingest::auth::{MemoryIngestBuffer, TelemetryKeyPolicy, TelemetryState};
use ou_ingest::secondary;
use ou_jobs::PgJobQueue;
use ou_telemetry::otlp_http::ProjectPipelineConfig;
use ou_telemetry::service_resolution::PgTelemetryServiceStore;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// What is sent, its headers and its body, the service it is filed under and the days it is kept.
type Sent<'a> = (&'a [(&'a str, &'a str)], String, &'a str, i64);

/// Posts `body` with these headers.
async fn send(
    app: &axum::Router,
    query: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> TestResult<Response> {
    let mut request = Request::post(format!("/security-events/v1/ingest{query}"))
        .header("x-oneuptime-token", "sec-key");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = request.body(Body::from(body.to_string()))?;
    Ok(app.clone().oneshot(request).await?)
}

/// The same, and what it is answered.
async fn post(
    app: &axum::Router,
    query: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> TestResult<(StatusCode, Value)> {
    let response = send(app, query, headers, body).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&bytes)?))
}

/// An ingest whose services are `pipeline`'s, with `project`'s key.
fn ingest(pipeline: &Pipeline, project: Uuid) -> (axum::Router, Arc<MemoryIngestBuffer>) {
    let (state, keys, buffer, _, _) = TelemetryState::in_memory();
    keys.upsert_key(TelemetryKeyPolicy::server(
        "k1",
        project.to_string(),
        "sec-key",
    ));
    let state = state.with_otlp_service(Arc::clone(&pipeline.service));
    (secondary::router(state), buffer)
}

/// The days between when a row was stored and when it is deleted.
fn days_kept(row: &Value) -> Option<i64> {
    let at = |column: &str| {
        NaiveDateTime::parse_from_str(row[column].as_str()?, "%Y-%m-%d %H:%M:%S").ok()
    };
    Some((at("retentionDate")? - at("createdAt")?).num_days())
}

async fn service_names(pool: &PgPool, project: Uuid) -> TestResult<Vec<(String, String)>> {
    Ok(
        sqlx::query_as(r#"SELECT "_id"::text, "name" FROM "Service" WHERE "projectId" = $1"#)
            .bind(project)
            .fetch_all(pool)
            .await?,
    )
}

#[tokio::test]
async fn events_are_filed_under_their_source_and_kept_as_long_as_it_or_the_project_says(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'SIEM', $2)"#,
    )
    .bind(project)
    .bind(format!("siem-{project}"))
    .execute(&pool)
    .await?;
    // One service of the project's keeps its security events for a time of its own.
    sqlx::query(
        r#"INSERT INTO "Service" ("version", "projectId", "name", "slug", "telemetryRetentionConfig")
           VALUES (1, $1, 'Sysmon', $2, '{"securityEvents": {"default": 90}}')"#,
    )
    .bind(project)
    .bind(format!("sysmon-{project}"))
    .execute(&pool)
    .await?;
    let pipeline = Pipeline::over(Arc::new(PgTelemetryServiceStore::new(pool.clone())))?;
    pipeline.projects.set_config(
        project.to_string(),
        ProjectPipelineConfig {
            retention_days: 15,
            project_retention_config: Some(json!({ "securityEvents": { "default": 365 } })),
            ..ProjectPipelineConfig::default()
        },
    );
    let (app, buffer) = ingest(&pipeline, project);

    let from = |vendor: &str, product: &str| {
        json!({ "message": "seen", "vendor": vendor, "product": product }).to_string()
    };
    let named = [("x-oneuptime-service-name", " Head Office ")];
    let cases: [Sent<'_>; 5] = [
        (&named, from("Microsoft", "Sysmon"), "Head Office", 365),
        (&[], from("Microsoft", "Sysmon"), "Sysmon", 90),
        (&[], from("Microsoft", ""), "Microsoft", 365),
        (
            &[],
            json!([{ "message": "seen" }, { "product": "Sysmon" }]).to_string(),
            "Security Events",
            365,
        ),
        (
            &[],
            r#"{"events":[{"message":"seen"}]}"#.to_string(),
            "Security Events",
            365,
        ),
    ];
    let mut expected = Vec::new();
    for (headers, body, service, days) in cases {
        let events = if body.starts_with('[') { 2 } else { 1 };
        assert_eq!(
            post(&app, "", headers, &body).await?,
            (StatusCode::OK, json!({ "ingested": events })),
            "{body}"
        );
        expected.extend(vec![(service.to_string(), Some(days)); events]);
    }

    let services = service_names(&pool, project).await?;
    assert_eq!(services.len(), 4, "one of each name: {services:?}");
    let rows = buffer.rows_for_table("SecurityEventItemV1");
    let filed: Vec<(String, Option<i64>)> = rows
        .iter()
        .map(|row| {
            let name = services
                .iter()
                .find(|(id, _)| row["primaryEntityId"] == **id)
                .map(|(_, name)| name.clone());
            (name.unwrap_or_default(), days_kept(row))
        })
        .collect();
    assert_eq!(filed, expected);
    assert!(rows
        .iter()
        .all(|row| row["primaryEntityType"] == "OpenTelemetry"
            && row["projectId"] == project.to_string()));
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn the_format_is_named_in_the_address_the_header_or_the_body() -> TestResult {
    let pipeline = Pipeline::in_memory()?;
    let project = Uuid::new_v4();
    let (app, buffer) = ingest(&pipeline, project);
    // Neither class nor severity number: only its name says it is OCSF.
    let event = r#"{"class_name":"Authentication","severity":"High"}"#;
    let in_body = |format: &str| format!(r#"{{"format":"{format}","events":[{event}]}}"#);
    let header = |format| [("x-oneuptime-security-event-format", format)];
    for (query, headers, body, class) in [
        ("?format=ocsf", vec![], event.to_string(), "Authentication"),
        (
            "",
            header("OCSF").to_vec(),
            event.to_string(),
            "Authentication",
        ),
        ("", vec![], in_body("ocsf"), "Authentication"),
        // The address wins over the header, the header over the body.
        (
            "?format=generic",
            header("ocsf").to_vec(),
            in_body("ocsf"),
            "Base Event",
        ),
        (
            "?format=",
            header("generic").to_vec(),
            in_body("ocsf"),
            "Base Event",
        ),
        // Named by nothing, or by no format there is: each event says what it is.
        ("?format=xml", vec![], event.to_string(), "Base Event"),
        ("", vec![], event.to_string(), "Base Event"),
    ] {
        let (status, answer) = post(&app, query, &headers, &body).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let rows = buffer.rows_for_table("SecurityEventItemV1");
        let class_name = rows.last().map(|row| row["className"].clone());
        assert_eq!(class_name, Some(json!(class)), "{query} {headers:?} {body}");
    }
    Ok(())
}

#[tokio::test]
async fn a_request_with_nothing_to_store_is_refused_and_one_that_cannot_be_filed_is_sent_again(
) -> TestResult {
    let pipeline = Pipeline::in_memory()?;
    let (app, buffer) = ingest(&pipeline, Uuid::new_v4());
    let unreadable = "Security events body must be valid JSON.";
    let nothing = "No security events found in request. Send a JSON object, an array of objects, or { \"events\": [...] }.";
    for (body, message) in [
        ("{bad", unreadable),
        ("", unreadable),
        ("42", nothing),
        ("[]", nothing),
        (r#"["text", 7, null]"#, nothing),
        (r#"{"events":[]}"#, nothing),
        (r#"{"format":"ocsf","events":[]}"#, nothing),
    ] {
        assert_eq!(
            post(&app, "", &[], body).await?,
            (StatusCode::BAD_REQUEST, json!({ "error": message })),
            "{body}"
        );
    }
    // An event that says nothing is no event, and no error.
    assert_eq!(
        post(&app, "", &[], "[{}]").await?,
        (StatusCode::OK, json!({ "ingested": 0 }))
    );
    assert!(buffer.rows_for_table("SecurityEventItemV1").is_empty());

    // PostgreSQL is away: the sender sends the events again.
    let away = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(50))
        .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
    let without_services = Pipeline::over(Arc::new(PgTelemetryServiceStore::new(away)))?;
    // Nor is anything stored while nobody can say for how long its project keeps it (#18869).
    let project = Uuid::new_v4();
    let without_settings = Pipeline::in_memory()?;
    without_settings
        .projects
        .set_unreadable(project.to_string(), true);
    for pipeline in [without_services, without_settings] {
        let (app, buffer) = ingest(&pipeline, project);
        let (status, answer) = post(&app, "", &[], r#"{"message":"seen"}"#).await?;
        assert_eq!(
            (status, answer),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                json!({ "error": "The security events could not be stored. Send them again." })
            )
        );
        assert!(buffer.rows_for_table("SecurityEventItemV1").is_empty());
    }
    Ok(())
}

/// JSON that breaks off is no JSON. Its values are not read until there: nobody counted them.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_body_that_breaks_off_takes_no_memory_for_its_values() -> TestResult {
    let (app, _) = ingest(&Pipeline::in_memory()?, Uuid::new_v4());
    let body = format!("[{}", r#"{"":0},"#.repeat(500_000));
    let before = ou_testkit::most_memory_kb()?;

    let answered = post(&app, "", &[], &body).await?;

    let taken = ou_testkit::most_memory_kb()? - before;
    let unreadable = json!({ "error": "Security events body must be valid JSON." });
    assert_eq!(answered, (StatusCode::BAD_REQUEST, unreadable));
    assert!(taken < 20_000, "{taken} kB");
    Ok(())
}

/// The project's rules that run in real time hear of an event before it is stored (#18824): the
/// sender of one they cannot be told of is asked for it again.
#[tokio::test]
async fn an_event_the_rules_cannot_be_told_of_is_not_stored_and_asked_for_again() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'SIEM', $2)"#,
    )
    .bind(project)
    .bind(format!("siem-{project}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DetectionRule" ("version", "projectId", "name", "sigmaRuleYaml", "isRealTime")
           VALUES (1, $1, 'Everything', $2, true)"#,
    )
    .bind(project)
    .bind("title: Everything\ndetection:\n  s: {'message|exists': true}\n  condition: s")
    .execute(&pool)
    .await?;
    let pipeline = Pipeline::over(Arc::new(PgTelemetryServiceStore::new(pool.clone())))?;
    let (state, keys, buffer, _, _) = TelemetryState::in_memory();
    let key = TelemetryKeyPolicy::server("k1", project.to_string(), "sec-key");
    keys.upsert_key(key);
    let mut state = state.with_otlp_service(Arc::clone(&pipeline.service));
    state.pg_pool = Some(pool.clone());
    let app = secondary::router(state);
    let event = r#"{"message":"seen","vendor":"Microsoft","product":"Sysmon"}"#;

    // Nobody can say which rules there are; then the queue takes no job.
    for (fails, works_again) in [
        (
            r#"ALTER TABLE "DetectionRule" RENAME TO "Away""#,
            r#"ALTER TABLE "Away" RENAME TO "DetectionRule""#,
        ),
        (
            r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "closed" CHECK (false) NOT VALID"#,
            r#"ALTER TABLE "ou_jobs" DROP CONSTRAINT "closed""#,
        ),
    ] {
        sqlx::raw_sql(fails).execute(&pool).await?;
        let answer = send(&app, "", &[], event).await?;
        assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE, "{fails}");
        assert_eq!(answer.headers()["retry-after"], "5");
        assert!(buffer.rows_for_table("SecurityEventItemV1").is_empty());
        sqlx::raw_sql(works_again).execute(&pool).await?;
    }

    let taken = (StatusCode::OK, json!({ "ingested": 1 }));
    assert_eq!(post(&app, "", &[], event).await?, taken);
    let rows = buffer.rows_for_table("SecurityEventItemV1");
    assert_eq!(rows.len(), 1);
    let told: Vec<Value> = sqlx::query_scalar(
        r#"SELECT "payload"->'data'->'events'->0->'id' FROM "ou_jobs"
           WHERE "payload"->>'jobName' = 'DetectionRules:EvaluateRealTime'"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(told, [rows[0]["_id"].clone()]);
    pool.close().await;
    Ok(())
}
