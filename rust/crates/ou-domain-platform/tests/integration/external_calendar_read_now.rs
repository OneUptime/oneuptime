//! `POST /api/scheduled-maintenance-external-calendar/:id/read-now`, answered from a PostgreSQL
//! database of the test's own as Node answers it (`ScheduledMaintenanceExternalCalendarAPI`):
//! the calendar is read at once for someone who may change it, its events are kept as the
//! scheduled read keeps them, and the answer is what the calendar then says of itself.
use crate::common;
use crate::common::{api_key_headers, member_headers, outsider_headers, send_json, TestResult};
use axum::http::{Method, StatusCode};
use axum::routing::get;
use axum::Router;
use ou_config::EnvSource;
use ou_domain_platform::external_calendar_read_now::NOT_FOUND_MESSAGE;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::testing::TwinStore;
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_workers::external_calendars::{ExternalCalendarReader, LinkAccess, LinkSecrets};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

/// The platform's router over `pool`, reading calendars of this machine, and the store to seed it
/// through.
fn platform_over(pool: &PgPool) -> (Router, Arc<TwinStore>) {
    let config = PlatformConfig::default();
    let store = TwinStore::over(pool.clone(), &config);
    let access = LinkAccess {
        policy: SsrfPolicy {
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        },
        ..LinkAccess::from_env(&EnvSource::new(), false)
    };
    let reader = ExternalCalendarReader::new(pool.clone(), LinkSecrets::default(), access);
    let state = PlatformDomainState::with_components(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    )
    .with_external_calendar_reader(reader);
    (common::router(Arc::new(state)), store)
}

/// A server holding a calendar of a daily event, ten times from tomorrow on, and its address.
async fn calendar_server() -> TestResult<String> {
    let first = chrono::Utc::now() + chrono::Duration::days(1);
    let text = format!(
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:daily\r\nSUMMARY:Batch run\r\nDTSTART:{}\r\nRRULE:FREQ=DAILY;COUNT=10\r\nEND:VEVENT\r\nEND:VCALENDAR",
        first.format("%Y%m%dT020000Z")
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    let router = Router::new().route("/team.ics", get(move || async move { text }));
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(address)
}

async fn seed_calendar(
    store: &TwinStore,
    project: &str,
    link: &str,
    is_enabled: bool,
) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    store
        .seed_row(
            "ScheduledMaintenanceExternalCalendar",
            json!({
                "_id": id, "projectId": project, "name": "Team", "calendarUrl": link,
                "color": "#2ecc71", "isEnabled": is_enabled, "refreshIntervalInMinutes": 15,
            }),
        )
        .await?;
    Ok(id)
}

async fn read_now(
    router: &Router,
    id: &str,
    headers: &[(&str, &str)],
) -> TestResult<(StatusCode, Value)> {
    let uri = format!("/api/scheduled-maintenance-external-calendar/{id}/read-now");
    let response = send_json(router, Method::POST, &uri, headers, &json!({})).await?;
    Ok((response.status, response.json()?))
}

fn thrown(status: StatusCode, message: &str) -> (StatusCode, Value) {
    (status, json!({ "error": message }))
}

async fn event_count(pool: &PgPool, id: &str) -> TestResult<i64> {
    Ok(sqlx::query_scalar(
        r#"SELECT count(*) FROM "ScheduledMaintenanceExternalCalendarEvent"
           WHERE "scheduledMaintenanceExternalCalendarId" = $1"#,
    )
    .bind(Uuid::parse_str(id)?)
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn a_calendar_is_read_now_for_whoever_may_change_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(&pool);
    let address = calendar_server().await?;
    let (project, user) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let link = format!("{address}/team.ics");
    let id = seed_calendar(&store, &project, &link, true).await?;
    let editor = member_headers(&user, &project, "ScheduledMaintenanceMember");

    let (status, body) = read_now(&router, &id, &editor).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(event_count(&pool, &id).await?, 10);
    // What the calendar then says, as Calendar Settings reads it, and never its link.
    let mut keys: Vec<&str> = body
        .as_object()
        .ok_or("an object")?
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "_id",
            "eventCount",
            "hasMoreEvents",
            "isEnabled",
            "lastReadAt",
            "lastReadAttemptAt",
            "lastReadError",
            "lastReadHttpStatus",
            "name",
            "nextReadAt",
        ]
    );
    assert_eq!(body["_id"], json!(id));
    assert_eq!(body["eventCount"], json!(10));
    assert_eq!(body["hasMoreEvents"], json!(false));
    assert_eq!(body["lastReadError"], Value::Null);
    assert_eq!(body["lastReadAt"]["_type"], json!("DateTime"));

    // Not twice within half a minute.
    assert_eq!(
        read_now(&router, &id, &editor).await?,
        thrown(
            StatusCode::BAD_REQUEST,
            "This calendar was read a moment ago. Try again in a few seconds.",
        )
    );

    // A read that fails is an answer too: it says why.
    let gone = seed_calendar(&store, &project, &format!("{address}/gone.ics"), true).await?;
    let (status, body) = read_now(&router, &gone, &editor).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["lastReadError"], json!("NotFound"));
    assert_eq!(body["lastReadHttpStatus"], json!(404));

    let off = seed_calendar(&store, &project, &link, false).await?;
    assert_eq!(
        read_now(&router, &off, &editor).await?,
        thrown(
            StatusCode::BAD_REQUEST,
            "This calendar is turned off. Turn it on to read it.",
        )
    );
    Ok(())
}

/// A calendar the caller may not change, or of another project, is not read, and an id that is
/// none never reaches the database.
#[tokio::test]
async fn a_calendar_is_read_for_nobody_else() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(&pool);
    let address = calendar_server().await?;
    let (project, other) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let link = format!("{address}/team.ics");
    let id = seed_calendar(&store, &project, &link, true).await?;
    let theirs = seed_calendar(&store, &other, &link, true).await?;
    let (editor, viewer, outsider) = (
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
    );
    let editor = member_headers(&editor, &project, "ScheduledMaintenanceMember");
    let missing = thrown(StatusCode::NOT_FOUND, NOT_FOUND_MESSAGE);
    assert_eq!(read_now(&router, &theirs, &editor).await?, missing);
    let nowhere = Uuid::new_v4().to_string();
    assert_eq!(read_now(&router, &nowhere, &editor).await?, missing);
    assert_eq!(
        read_now(&router, "not-an-id", &editor).await?,
        thrown(StatusCode::BAD_REQUEST, NOT_FOUND_MESSAGE)
    );

    let viewer = member_headers(&viewer, &project, "ScheduledMaintenanceViewer");
    let (status, body) = read_now(&router, &id, &viewer).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let outsider = outsider_headers(&outsider, &project);
    let (status, body) = read_now(&router, &id, &outsider).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = read_now(&router, &id, &[("tenantid", &project)]).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    for id in [&id, &theirs] {
        assert_eq!(event_count(&pool, id).await?, 0);
    }

    // The project's API key may.
    let (status, body) = read_now(&router, &id, &api_key_headers(&project)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(event_count(&pool, &id).await?, 10);
    Ok(())
}
