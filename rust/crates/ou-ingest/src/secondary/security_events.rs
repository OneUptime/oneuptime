//! Security events sent to `/security-events/v1/ingest` (`SecurityEventsIngestService.ts`): read
//! in the format they are in, marked with what the project's threat intelligence says of them,
//! filed under the service they came from and kept as long as that service or the project says.

use super::*;
use crate::pushed_alerts::{
    requested_connection_id, PushedConnectionAlerts, PushedConnectionRefusal,
};
use crate::wire::{
    about_bytes, count_json, open_past_days_http, too_large_http, too_many_past_days,
};
use async_trait::async_trait;
use ou_security::event_normalizer::{normalize, SecurityEventFormat, SentEvents};
use ou_security::log_parsers::json::JsObject;
use ou_security::normalized_event::NormalizedEvent;
use ou_telemetry::billable::estimate_row_bytes;
use ou_telemetry::past_days::open_past_days;
use ou_telemetry::security_event_rows::{
    build_security_event_row, is_security_event_time_kept, TelemetryServiceMetadata,
};
use ou_telemetry::service_resolution::SERVICE_ENTITY_TYPE;
use ou_telemetry::unpacked::{texts_bytes, Unpacked};

const EVENT_TABLE: &str = "SecurityEventItemV1";
/// The service of events that name neither one, nor a product, nor a vendor.
const DEFAULT_SERVICE_NAME: &str = "Security Events";
const FORMAT_HEADER: &str = "x-oneuptime-security-event-format";
const NO_EVENTS_MESSAGE: &str = "No security events found in request. Send a JSON object, an array of objects, or { \"events\": [...] }.";
const NOT_STORED_MESSAGE: &str = "The security events could not be stored. Send them again.";
/// What the row of an event takes beside what the record of any signal does: it has more columns.
const EVENT_ROW_BYTES: usize = 3 * 1024;

/// The project's threat intelligence, as the ingest marks events with it: the app's, in
/// production.
#[async_trait]
pub trait ThreatStamps: Send + Sync + std::fmt::Debug {
    /// Writes the `threat.*` attributes of each event that names an active indicator of the
    /// project's (`ThreatIntelEnricher.enrichNormalizedEvents`). A lookup that cannot be made
    /// leaves the events as they are.
    async fn stamp(&self, project_id: Uuid, events: &mut [NormalizedEvent]);
}

#[derive(Debug, Deserialize, Default)]
pub(super) struct SecurityEventQuery {
    pub(super) format: Option<String>,
    /// The connection the alerts belong to (`PUSHED_CONNECTION_QUERY_PARAM`).
    pub(super) connection: Option<String>,
}

pub(super) async fn security_events_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    Query(query): Query<SecurityEventQuery>,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = compatible_key(&headers, &[KeyScheme::Basic]);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::SecurityEvents,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::SecurityEvents)?;

    let decoded = read_body_http(&headers, &body, LARGE_BODY_LIMIT, false).await?;
    let count = || count_json(&decoded, &mut Unpacked::default());
    out_of_the_way(decoded.len(), count)
        .await
        .map_err(too_large_http)?;
    let charge = count_batch(
        budget_gate(&state),
        &policy.project_id,
        &policy.id,
        BudgetSignal::SecurityEvents,
        decoded.len() as u64,
        OverBudget::Refused(TelemetryIngestSurface::SecurityEvents),
    )
    .await?
    .and_then(|counted| counted.charge);

    let read = || {
        let mut lines = Unpacked::default();
        SentEvents::read(&String::from_utf8_lossy(&decoded), |text| lines.lines(text))
    };
    let sent = match out_of_the_way(decoded.len(), read).await {
        Ok(sent) => sent,
        Err(err) => return Err(not_taken(&state, charge.as_ref(), too_large_http(err)).await),
    };
    let Some(sent) = sent else {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "Security events body must be valid JSON.",
        ));
    };
    if sent.events.is_empty() {
        return Err(json_refusal(StatusCode::BAD_REQUEST, NO_EVENTS_MESSAGE));
    }
    let format = named_format(&query, &headers, &sent.format);

    let project = Uuid::parse_str(&policy.project_id).map_err(|error| {
        tracing::error!(%error, "a security event ingest key names no project");
        unexplained_refusal_response(None)
    })?;

    // Alerts a product sends through its connection are kept as its poll would keep them, and
    // open its cases (`PushedConnectionAlerts`): a connection that is none of the project's that
    // receives alerts is refused, with what to do.
    let connection_id = requested_connection_id(query.connection.as_deref(), &headers);
    if let (Some(pushed), false) = (state.pushed_alerts.clone(), connection_id.is_empty()) {
        return receive_pushed_alerts(
            &state,
            pushed.as_ref(),
            (project, connection_id),
            &sent.events,
            format,
            charge,
        )
        .await;
    }

    let normalize = || normalized(&sent.events, format);
    let mut events = match out_of_the_way(decoded.len(), normalize).await {
        Ok(events) => events,
        Err(refusal) => return Err(not_taken(&state, charge.as_ref(), refusal).await),
    };
    let stored = match events.first() {
        None => Ok(Vec::new()),
        Some(first) => {
            let named_service = service_name_header(&headers);
            let service_name = named_service
                .as_deref()
                .into_iter()
                .chain([first.product_name.as_str(), first.vendor_name.as_str()])
                .find(|name| !name.is_empty())
                .unwrap_or(DEFAULT_SERVICE_NAME)
                .to_string();
            store(&state, project, &service_name, &mut events).await
        }
    };
    // Counted at the rows it stored, as Security Events usage is; a batch that
    // could not be stored, and is sent again, counts nothing.
    settle(&state, charge.as_ref(), stored.as_deref().unwrap_or(&[])).await;
    let rows = stored?;
    let answer = ingested(&rows);
    // They are many small pieces: to let go of them takes about as long as to make them did.
    out_of_the_way(about_bytes(rows.len()), || drop((sent, events, rows))).await;
    Ok(answer)
}

/// The format a request names: in its address, else in a header, else at the top of its body.
fn named_format(
    query: &SecurityEventQuery,
    headers: &HeaderMap,
    in_body: &str,
) -> Option<SecurityEventFormat> {
    [
        query.format.as_deref().unwrap_or_default(),
        header_str(headers, FORMAT_HEADER).unwrap_or_default(),
        in_body,
    ]
    .into_iter()
    .find(|name| !name.is_empty())
    .and_then(SecurityEventFormat::parse)
}

/// The events as OneUptime keeps them, each counted with the names of its attributes, which its
/// row has twice.
fn normalized(
    events: &[JsObject],
    format: Option<SecurityEventFormat>,
) -> Result<Vec<NormalizedEvent>, Response> {
    let mut unpacked = Unpacked::default();
    let mut kept = Vec::new();
    for event in events.iter().filter_map(|event| normalize(event, format)) {
        let names = texts_bytes(event.attributes.keys().map(String::as_str));
        unpacked
            .records(1, EVENT_ROW_BYTES + 2 * names)
            .map_err(too_large_http)?;
        kept.push(event);
    }
    Ok(kept)
}

/// Stores the events under the project's service of that name, once its rules that run in real
/// time are told of them, and says what was stored.
async fn store(
    state: &TelemetryState,
    project: Uuid,
    service_name: &str,
    events: &mut [NormalizedEvent],
) -> Result<Vec<Value>, Response> {
    let service = service_named(state, project, service_name, Utc::now()).await?;
    if let Some(threats) = &state.threat_stamps {
        threats.stamp(project, events).await;
    }
    let arrived_at = Utc::now();
    let row = |event| build_security_event_row(event, project, &service, arrived_at);
    let rows = || events.iter().map(row).collect::<Vec<Value>>();
    let rows = out_of_the_way(about_bytes(events.len()), rows).await;
    open_past_days_http(&project.to_string(), EVENT_TABLE, &rows)?;
    // They judge them once they can be read.
    if let Some(pool) = &state.pg_pool {
        ou_security_rules::real_time::screen(pool, project, &rows)
            .await
            .map_err(|error| not_stored(project, &error))?;
    }
    write_rows_http(state.ingest_buffer.as_ref(), EVENT_TABLE, &rows).await?;
    Ok(rows)
}

/// The answer to events that could not be stored, which are to be sent again.
fn not_stored(project: Uuid, error: &str) -> Response {
    tracing::error!(%project, error, "security events could not be stored");
    json_refusal_with_retry_after(StatusCode::SERVICE_UNAVAILABLE, NOT_STORED_MESSAGE, 5)
}

/// The project's service of that name, made when it has none, and how long security events are
/// kept there: as the service says, else the project.
async fn service_named(
    state: &TelemetryState,
    project: Uuid,
    name: &str,
    now: DateTime<Utc>,
) -> Result<TelemetryServiceMetadata, Response> {
    let Some(otlp) = state.otlp_service.as_deref() else {
        tracing::error!("security events need a service, but this ingest has no service resolver");
        return Err(unexplained_refusal_response(None));
    };
    let no_service = |error: String| {
        not_stored(
            project,
            &format!("their service could not be read: {error}"),
        )
    };
    let project_id = project.to_string();
    let service = otlp
        .service_resolver
        .telemetry_service_from_name(&project_id, name, now)
        .await
        .map_err(|error| no_service(error.to_string()))?;
    let config = otlp
        .pipeline_config
        .get_project_config(&project_id, BudgetSignal::SecurityEvents)
        .await
        .map_err(|error| no_service(error.to_string()))?;
    Ok(TelemetryServiceMetadata {
        service_id: Uuid::parse_str(&service.service_id)
            .map_err(|error| no_service(error.to_string()))?,
        entity_type: SERVICE_ENTITY_TYPE,
        retention_days: resolve_telemetry_retention_days(
            TelemetryPillar::SecurityEvents,
            None,
            service.telemetry_retention_config.as_ref(),
            service.retain_telemetry_data_for_days,
            config.project_retention_config.as_ref(),
            (config.retention_days > 0).then_some(config.retention_days),
            config.max_retention_days,
        ),
    })
}

fn ingested(rows: &[Value]) -> Response {
    (StatusCode::OK, Json(json!({ "ingested": rows.len() }))).into_response()
}

/// Hands a request's alerts to the project's connection `connection_id` names, and counts what it
/// stored toward the project's budget: nothing when the connection is refused or the alerts could
/// not be stored, which the sender sends again.
async fn receive_pushed_alerts(
    state: &TelemetryState,
    pushed: &dyn PushedConnectionAlerts,
    (project, connection_id): (Uuid, &str),
    events: &[JsObject],
    named: Option<SecurityEventFormat>,
    charge: Option<BudgetCharge>,
) -> Result<Response, Response> {
    let connection = match pushed.find_connection(project, connection_id).await {
        Ok(connection) => connection,
        Err(refusal) => {
            settle(state, charge.as_ref(), &[]).await;
            return Err(match refusal {
                PushedConnectionRefusal::Refused(message) => {
                    json_refusal(StatusCode::BAD_REQUEST, message)
                }
                PushedConnectionRefusal::Unavailable(message) => {
                    json_refusal_with_retry_after(StatusCode::SERVICE_UNAVAILABLE, message, 5)
                }
            });
        }
    };
    let normalize = || normalized(events, named.or(connection.format));
    let events = match out_of_the_way(about_bytes(events.len()), normalize).await {
        Ok(events) => events,
        Err(refusal) => return Err(not_taken(state, charge.as_ref(), refusal).await),
    };
    let now = Utc::now();
    let kept = events.iter().map(|event| event.time);
    let days = kept
        .filter(|time| is_security_event_time_kept(*time, now))
        .map(|time| (EVENT_TABLE, time.date_naive().to_string()));
    if let Err(refusal) = open_past_days(&project.to_string(), days) {
        return Err(not_taken(state, charge.as_ref(), too_many_past_days(&refusal)).await);
    }
    match pushed.receive(project, &connection, events).await {
        Ok(stored) => {
            settle(state, charge.as_ref(), &stored.rows).await;
            Ok(ingested(&stored.rows))
        }
        Err(message) => {
            settle(state, charge.as_ref(), &[]).await;
            Err(json_refusal_with_retry_after(
                StatusCode::SERVICE_UNAVAILABLE,
                message,
                5,
            ))
        }
    }
}

/// The refusal of a request that was charged for, which then counts nothing.
async fn not_taken(
    state: &TelemetryState,
    charge: Option<&BudgetCharge>,
    refusal: Response,
) -> Response {
    settle(state, charge, &[]).await;
    refusal
}

/// Settles a request's budget charge at the bytes of the rows it stored.
async fn settle(state: &TelemetryState, charge: Option<&BudgetCharge>, rows: &[Value]) {
    if let (Some(gate), Some(charge)) = (budget_gate(state), charge) {
        let count = || rows.iter().map(estimate_row_bytes).sum();
        let stored_bytes = out_of_the_way(about_bytes(rows.len()), count).await;
        gate.settle_charge(charge, stored_bytes).await;
    }
}
