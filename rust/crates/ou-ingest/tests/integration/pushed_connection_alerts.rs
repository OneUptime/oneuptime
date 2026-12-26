//! The alerts a product sends through its connection (`SecurityEventsIngestService.ts`,
//! `PushedConnectionAlerts.ts`): a request that names a connection, by `?connection=` or the
//! header, is refused when it is none of the project's that receives alerts, and its alerts are
//! handed to the app's security connections as its product's format reads them - not stored as the
//! project's plain events.

use crate::otlp_service::Pipeline;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_ingest::auth::{MemoryIngestBuffer, TelemetryKeyPolicy, TelemetryState};
use ou_ingest::pushed_alerts::{
    PushedAlertsStored, PushedConnection, PushedConnectionAlerts, PushedConnectionRefusal,
    PUSHED_CONNECTION_HEADER,
};
use ou_ingest::secondary;
use ou_security::event_normalizer::SecurityEventFormat;
use ou_security::normalized_event::NormalizedEvent;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "1c6e9a4b-2f3d-4e5a-9b7c-8d0e1f2a3b4c";
const CONNECTION: &str = "6f1c2d3e-4b5a-4c6d-8e7f-9a0b1c2d3e4f";
const NOT_A_CONNECTION_ID: &str = "The connection this request names is not a connection's ID.";
const NO_SUCH_CONNECTION: &str = "This project has no connection of that ID that receives alerts.";

/// What the app's connections were handed: the project, the connection, and the rule each alert
/// is of.
type Received = (Uuid, Uuid, Vec<String>);

/// The project's one CrowdSec connection, as the app finds it.
#[derive(Debug, Default)]
struct Connections {
    received: Mutex<Vec<Received>>,
    /// Why it takes no alerts now, if it does not.
    refuses: Mutex<Option<String>>,
}

#[async_trait]
impl PushedConnectionAlerts for Connections {
    async fn find_connection(
        &self,
        project_id: Uuid,
        connection_id: &str,
    ) -> Result<PushedConnection, PushedConnectionRefusal> {
        let Ok(id) = Uuid::parse_str(connection_id) else {
            return Err(PushedConnectionRefusal::Refused(NOT_A_CONNECTION_ID.into()));
        };
        if project_id.to_string() == PROJECT && id.to_string() == CONNECTION {
            Ok(PushedConnection {
                id,
                format: Some(SecurityEventFormat::CrowdSec),
            })
        } else {
            Err(PushedConnectionRefusal::Refused(NO_SUCH_CONNECTION.into()))
        }
    }

    async fn receive(
        &self,
        project_id: Uuid,
        connection: &PushedConnection,
        events: Vec<NormalizedEvent>,
    ) -> Result<PushedAlertsStored, String> {
        if let Some(why) = self.refuses.lock().clone() {
            return Err(why);
        }
        let rules = events.iter().map(|event| event.rule_name.clone()).collect();
        self.received
            .lock()
            .push((project_id, connection.id, rules));
        Ok(PushedAlertsStored {
            rows: events.iter().map(|_| json!({ "stored": true })).collect(),
        })
    }
}

fn alerts() -> Value {
    json!([
        {
            "scenario": "crowdsecurity/ssh-bf", "scenario_version": "0.1", "events_count": 6,
            "leakspeed": "10s", "capacity": 5,
            "source": { "ip": "192.0.2.44", "scope": "Ip", "value": "192.0.2.44" },
            "decisions": [{ "type": "ban", "duration": "4h", "origin": "crowdsec", "scope": "Ip", "value": "192.0.2.44" }],
        },
        {
            "scenario": "crowdsecurity/http-probing", "scenario_version": "0.4", "events_count": 11,
            "leakspeed": "10s", "capacity": 10,
            "source": { "ip": "198.51.100.9", "scope": "Ip", "value": "198.51.100.9" },
            "decisions": [],
        },
    ])
}

struct App {
    _pipeline: Pipeline,
    router: axum::Router,
    connections: Arc<Connections>,
    buffer: Arc<MemoryIngestBuffer>,
}

fn app() -> Result<App, Box<dyn std::error::Error>> {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", PROJECT, "sec-key"));
    let connections = Arc::new(Connections::default());
    let pipeline = Pipeline::in_memory()?;
    let state = state
        .with_pushed_connection_alerts(connections.clone())
        .with_otlp_service(Arc::clone(&pipeline.service));
    Ok(App {
        _pipeline: pipeline,
        router: secondary::router(state),
        connections,
        buffer,
    })
}

async fn post(
    app: &App,
    uri: &str,
    header: Option<&str>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("x-oneuptime-token", "sec-key");
    if let Some(connection) = header {
        request = request.header(PUSHED_CONNECTION_HEADER, connection);
    }
    let response = app
        .router
        .clone()
        .oneshot(request.body(Body::from(alerts().to_string()))?)
        .await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

fn project() -> Uuid {
    Uuid::parse_str(PROJECT).unwrap_or_default()
}

fn connection() -> Uuid {
    Uuid::parse_str(CONNECTION).unwrap_or_default()
}

#[tokio::test]
async fn alerts_naming_their_connection_are_handed_to_it_in_its_products_format() -> TestResult {
    let app = app()?;
    let (status, body) = post(
        &app,
        &format!("/security-events/v1/ingest?connection={CONNECTION}"),
        None,
    )
    .await?;
    assert_eq!((status, body), (StatusCode::OK, json!({ "ingested": 2 })));
    assert_eq!(
        *app.connections.received.lock(),
        [(
            project(),
            connection(),
            vec!["SSH Bruteforce".to_string(), "HTTP Probing".to_string()]
        )]
    );
    // The connection keeps them: none is stored again as a plain event.
    assert!(app.buffer.rows_for_table("SecurityEventItemV1").is_empty());
    Ok(())
}

#[tokio::test]
async fn the_header_names_it_too_and_a_format_the_request_names_wins() -> TestResult {
    let app = app()?;
    let (status, _) = post(
        &app,
        "/security-events/v1/ingest?format=generic",
        Some(CONNECTION),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        *app.connections.received.lock(),
        // As any JSON is read: a scenario is no rule's name.
        [(project(), connection(), vec![String::new(), String::new()])]
    );
    Ok(())
}

#[tokio::test]
async fn a_connection_that_is_none_of_the_projects_is_refused_with_what_to_do() -> TestResult {
    let app = app()?;
    for (uri, header, refusal) in [
        (
            "/security-events/v1/ingest?connection=not-an-id".to_string(),
            None,
            NOT_A_CONNECTION_ID,
        ),
        (
            "/security-events/v1/ingest".to_string(),
            Some(Uuid::new_v4().to_string()),
            NO_SUCH_CONNECTION,
        ),
    ] {
        let (status, body) = post(&app, &uri, header.as_deref()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
        assert!(body.to_string().contains(refusal), "{body}");
    }
    assert!(app.connections.received.lock().is_empty());
    assert!(app.buffer.rows_for_table("SecurityEventItemV1").is_empty());
    Ok(())
}

#[tokio::test]
async fn alerts_naming_no_connection_are_the_projects_events() -> TestResult {
    let app = app()?;
    let (status, body) = post(&app, "/security-events/v1/ingest", None).await?;
    assert_eq!((status, body), (StatusCode::OK, json!({ "ingested": 2 })));
    assert!(app.connections.received.lock().is_empty());
    let rows = app.buffer.rows_for_table("SecurityEventItemV1");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["vendorName"], "CrowdSec");
    Ok(())
}

/// CrowdSec and NeuVector send again what was answered so (#18795).
#[tokio::test]
async fn alerts_that_could_not_be_taken_are_asked_for_again() -> TestResult {
    let app = app()?;
    let uri = format!("/security-events/v1/ingest?connection={CONNECTION}");
    let why = "The alerts could not be stored. Send them again.";
    *app.connections.refuses.lock() = Some(why.to_string());
    let request = Request::builder()
        .method(Method::POST)
        .uri(&uri)
        .header("x-oneuptime-token", "sec-key")
        .body(Body::from(alerts().to_string()))?;
    let response = app.router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()["retry-after"], "5");
    let body = response.into_body().collect().await?.to_bytes();
    assert_eq!(
        serde_json::from_slice::<Value>(&body)?,
        json!({ "error": why })
    );

    *app.connections.refuses.lock() = None;
    assert_eq!(
        post(&app, &uri, None).await?,
        (StatusCode::OK, json!({ "ingested": 2 }))
    );
    Ok(())
}
