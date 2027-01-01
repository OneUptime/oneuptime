//! Sentry's endpoints (`POST /sentry/api/{sentryProjectId}/{envelope,store}`), for its SDKs as
//! they are, as Node's `SentryEnvelope` read them.

mod envelope;
mod events;
mod profiles;
mod records;
mod spans;
mod stack_traces;
#[cfg(test)]
mod tests;
mod values;

use super::*;
use envelope::{read_envelope, read_event, SentryTelemetry};
use ou_telemetry::kept_times::kept_unix_nano;
use ou_telemetry::otlp_codec::OtlpProfilesRequest;

#[derive(Debug, Deserialize, Default)]
pub(super) struct SentryQuery {
    sentry_key: Option<String>,
}

/// The key of a Sentry SDK's request: `X-Sentry-Auth: Sentry sentry_key=<key>, ...`
/// (server SDKs), else `?sentry_key=<key>` (browser SDKs, so a report is a
/// simple request with no CORS preflight); a key in OneUptime's own headers
/// wins, as on every compatible endpoint.
pub(super) fn extract_sentry_key(headers: &HeaderMap, query: &SentryQuery) -> Option<String> {
    oneuptime_header_key(headers).or_else(|| {
        sentry_auth_key(headers)
            .or_else(|| query.sentry_key.as_deref().and_then(usable_key))
            .map(|key| normalize_key(&key))
    })
}

/// `sentry_key` among the comma-separated pairs of `X-Sentry-Auth`, after an
/// optional leading `Sentry` word, any case.
pub(super) fn sentry_auth_key(headers: &HeaderMap) -> Option<String> {
    let header = header_str(headers, "x-sentry-auth")?.trim();
    let pairs = match header.get(..6) {
        Some(word) if word.eq_ignore_ascii_case("sentry") => {
            let rest = header[6..].trim_start();
            if rest.len() < header.len() - 6 {
                rest
            } else {
                header
            }
        }
        _ => header,
    };
    pairs.split(',').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        // The first sentry_key pair decides, even when it holds no key.
        name.trim()
            .eq_ignore_ascii_case("sentry_key")
            .then(|| usable_key(value))
    })?
}

pub(super) async fn resolve_sentry_materialize_context(
    pool: &PgPool,
    project_id: &str,
    resource: Option<&OtlpResource>,
    pinned_service: Option<&str>,
    now: DateTime<Utc>,
) -> (Option<OtlpResource>, RowMaterializeContext) {
    let effective_res = ensure_service_resource(resource, pinned_service, None);

    let texts = attribute_texts(
        effective_res
            .as_ref()
            .map_or(&[][..], |res| &res.attributes),
    );
    let explicit_service_name = texts.get("service.name").cloned();
    let service_name = explicit_service_name
        .clone()
        .unwrap_or_else(|| UNKNOWN_SERVICE_NAME.to_string());

    let mut primary_entity_id = project_id.to_string();
    let mut retention_days = DEFAULT_TELEMETRY_RETENTION_DAYS;
    if let Some(ref svc_name) = explicit_service_name {
        if Uuid::parse_str(project_id).is_ok() {
            let store = PgTelemetryServiceStore::new(pool.clone());
            let found = match store.find_service(project_id, svc_name).await {
                Ok(Some(res)) => Some(res),
                Ok(None) => store.create_service(project_id, svc_name).await.ok(),
                Err(_) => None,
            };
            if let Some(res) = found {
                primary_entity_id = res.service_id;
                // The service's own days count only while `telemetry-retention` is active
                // (`applyRetentionOverrideEdition`).
                let own_days = RetentionOverrides {
                    resource_days: res.retain_telemetry_data_for_days,
                    ..RetentionOverrides::default()
                }
                .counted()
                .resource_days;
                if let Some(days) = own_days.filter(|&d| d > 0) {
                    retention_days = days;
                }
            }
        }
    }

    let (entity_keys, scalar_entity_keys) = extract_resource_entity_keys(project_id, &texts);
    let mut resource_stamps = BTreeMap::new();
    resource_stamps.insert(
        "oneuptime.service.id".to_string(),
        primary_entity_id.clone(),
    );
    resource_stamps.insert("oneuptime.service.name".to_string(), service_name);
    let ctx = RowMaterializeContext {
        project_id: project_id.to_string(),
        primary_entity_id,
        primary_entity_type: SERVICE_ENTITY_TYPE.to_string(),
        entity_keys,
        scalar_entity_keys,
        resource_stamps,
        retention_days,
        now,
    };
    (effective_res, ctx)
}

/// Stores what a request became, each signal counted at the bytes it came from.
async fn store_telemetry(
    state: &TelemetryState,
    policy: &TelemetryKeyPolicy,
    headers: &HeaderMap,
    telemetry: SentryTelemetry,
) -> Result<(), Response> {
    let otlp_handles_pg_exceptions = state
        .otlp_service
        .as_ref()
        .is_some_and(|svc| svc.service_resolver.pg_pool().is_some());

    if otlp_handles_pg_exceptions || state.pg_pool.is_none() {
        if !telemetry.traces.resource_spans.is_empty() {
            ingest_otlp_traces(
                state,
                policy,
                headers,
                ready(Ok(Some(telemetry.traces))),
                telemetry.trace_bytes,
                OverBudget::Dropped,
            )
            .await?;
        }
        if !telemetry.logs.resource_logs.is_empty() {
            ingest_otlp_logs(
                state,
                policy,
                headers,
                ready(Ok(Some(telemetry.logs))),
                telemetry.log_bytes,
                OverBudget::Dropped,
            )
            .await?;
        }
        return store_profiles(state, policy, headers, telemetry.profiles).await;
    }

    let Some(pool) = state.pg_pool.as_ref() else {
        return Ok(());
    };
    let now = Utc::now();
    // To read a long exception takes a while: others have their turn between two records.
    let mut turns = Turns::start();

    if !telemetry.traces.resource_spans.is_empty() {
        let mut span_rows = Vec::new();
        let mut exc_pairs: Vec<(ExceptionItemV3, OccurrenceFingerprints)> = Vec::new();
        for rs in &telemetry.traces.resource_spans {
            let (effective_res, ctx) = resolve_sentry_materialize_context(
                pool,
                &policy.project_id,
                rs.resource.as_ref(),
                policy.pinned_service_name.as_deref(),
                now,
            )
            .await;
            for ss in &rs.scope_spans {
                for sp in &ss.spans {
                    turns.next().await;
                    let mut row = span_to_row(sp, effective_res.as_ref(), ss.scope.as_ref(), &ctx);
                    if !apply_span_repairs(&mut row) {
                        continue;
                    }
                    for exception in extract_exceptions_with_fingerprints_from_span(
                        &row,
                        None,
                        "",
                        now,
                        ctx.retention_days,
                    ) {
                        exc_pairs.push(exception);
                        turns.next().await;
                    }
                    if let Ok(val) = serde_json::to_value(&row) {
                        span_rows.push(val);
                    }
                }
            }
        }

        let exc_payloads = resolve_exception_items_in_pg(pool, &mut exc_pairs, &[]).await;

        if state.otlp_service.is_some() {
            ingest_otlp_traces(
                state,
                policy,
                headers,
                ready(Ok(Some(telemetry.traces))),
                telemetry.trace_bytes,
                OverBudget::Dropped,
            )
            .await?;
        } else if count_batch(
            budget_gate(state),
            &policy.project_id,
            &policy.id,
            BudgetSignal::Traces,
            telemetry.trace_bytes,
            OverBudget::Dropped,
        )
        .await?
        .is_some()
        {
            let exc_json: Vec<Value> = exc_pairs
                .into_iter()
                .filter_map(|(row, _)| serde_json::to_value(&row).ok())
                .collect();
            write_rows_http(state.ingest_buffer.as_ref(), "SpanItemV3", &span_rows).await?;
            write_rows_http(state.ingest_buffer.as_ref(), "ExceptionItemV3", &exc_json).await?;
        }

        if !exc_payloads.is_empty() {
            if let Err(err) =
                save_or_update_telemetry_exceptions_batch(pool, &exc_payloads, now).await
            {
                tracing::warn!(
                    project_id = %policy.project_id,
                    count = exc_payloads.len(),
                    error = %err,
                    "Failed to upsert TelemetryException issues from Sentry traces"
                );
            }
        }
    }

    if !telemetry.logs.resource_logs.is_empty() {
        let mut log_rows = Vec::new();
        let mut exc_pairs: Vec<(ExceptionItemV3, OccurrenceFingerprints)> = Vec::new();
        let mut exc_stored_only: Vec<Vec<String>> = Vec::new();
        for rl in &telemetry.logs.resource_logs {
            let (effective_res, ctx) = resolve_sentry_materialize_context(
                pool,
                &policy.project_id,
                rl.resource.as_ref(),
                policy.pinned_service_name.as_deref(),
                now,
            )
            .await;
            for sl in &rl.scope_logs {
                for record in &sl.log_records {
                    turns.next().await;
                    let mut row =
                        log_record_to_row(record, effective_res.as_ref(), sl.scope.as_ref(), &ctx);
                    let has_time = kept_unix_nano(record.time_unix_nano, now).is_some();
                    apply_special_log_parsers(&mut row, has_time);
                    if let Some((exc, fps, stored_only)) = extract_exception_from_log_with_stored(
                        &row,
                        &row,
                        "",
                        now,
                        ctx.retention_days,
                    ) {
                        exc_pairs.push((exc, fps));
                        exc_stored_only.push(stored_only);
                    }
                    if let Ok(val) = serde_json::to_value(&row) {
                        log_rows.push(val);
                    }
                }
            }
        }

        let exc_payloads =
            resolve_exception_items_in_pg(pool, &mut exc_pairs, &exc_stored_only).await;

        if state.otlp_service.is_some() {
            ingest_otlp_logs(
                state,
                policy,
                headers,
                ready(Ok(Some(telemetry.logs))),
                telemetry.log_bytes,
                OverBudget::Dropped,
            )
            .await?;
        } else if count_batch(
            budget_gate(state),
            &policy.project_id,
            &policy.id,
            BudgetSignal::Logs,
            telemetry.log_bytes,
            OverBudget::Dropped,
        )
        .await?
        .is_some()
        {
            let exc_json: Vec<Value> = exc_pairs
                .into_iter()
                .filter_map(|(row, _)| serde_json::to_value(&row).ok())
                .collect();
            write_rows_http(state.ingest_buffer.as_ref(), "LogItemV3", &log_rows).await?;
            write_rows_http(state.ingest_buffer.as_ref(), "ExceptionItemV3", &exc_json).await?;
        }

        if !exc_payloads.is_empty() {
            if let Err(err) =
                save_or_update_telemetry_exceptions_batch(pool, &exc_payloads, now).await
            {
                tracing::warn!(
                    project_id = %policy.project_id,
                    count = exc_payloads.len(),
                    error = %err,
                    "Failed to upsert TelemetryException issues from Sentry logs"
                );
            }
        }
    }

    store_profiles(state, policy, headers, telemetry.profiles).await
}

async fn store_profiles(
    state: &TelemetryState,
    policy: &TelemetryKeyPolicy,
    headers: &HeaderMap,
    profiles: Vec<(OtlpProfilesRequest, u64)>,
) -> Result<(), Response> {
    for (profile, bytes) in profiles {
        ingest_otlp_profiles(state, policy, headers, profile, bytes, OverBudget::Dropped).await?;
    }
    Ok(())
}

pub(super) async fn sentry_envelope(
    State(state): State<TelemetryState>,
    Path(_sentry_project_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<SentryQuery>,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let key = extract_sentry_key(&headers, &query);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        key.as_deref(),
        TelemetryIngestSurface::Sentry,
    )
    .await?;
    let policy = pinned_by_header(policy, &headers);

    // Refused when every signal it may carry is shed, counted under the first.
    if let (Some(traces), Some(_), Some(_)) = (
        state
            .shedding
            .check_shed_refusal(&policy.project_id, IngestSignal::Traces),
        state
            .shedding
            .check_shed_for(&policy.project_id, IngestSignal::Logs),
        state
            .shedding
            .check_shed_for(&policy.project_id, IngestSignal::Profiles),
    ) {
        traces.count(refused_key(&policy));
        return Err(shed_refusal_with_message(
            traces.retry_after_seconds,
            traces.message,
        ));
    }

    let decoded = read_body_http(&headers, &body, LARGE_BODY_LIMIT, false).await?;
    let read = || read_envelope(&decoded, Utc::now());
    let telemetry = out_of_the_way(decoded.len(), read)
        .await
        .map_err(sentry_failure)?;
    let event_id = telemetry.event_id.clone();
    store_telemetry(&state, &policy, &headers, telemetry).await?;

    Ok(sentry_answer(event_id))
}

pub(super) async fn sentry_store(
    State(state): State<TelemetryState>,
    Path(_sentry_project_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<SentryQuery>,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let key = extract_sentry_key(&headers, &query);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        key.as_deref(),
        TelemetryIngestSurface::Sentry,
    )
    .await?;
    let policy = pinned_by_header(policy, &headers);
    // Refused when every signal it may carry is shed, counted under the first.
    if let (Some(traces), Some(_)) = (
        state
            .shedding
            .check_shed_refusal(&policy.project_id, IngestSignal::Traces),
        state
            .shedding
            .check_shed_for(&policy.project_id, IngestSignal::Logs),
    ) {
        traces.count(refused_key(&policy));
        return Err(shed_refusal_with_message(
            traces.retry_after_seconds,
            traces.message,
        ));
    }

    let decoded = read_body_http(&headers, &body, LARGE_BODY_LIMIT, false).await?;
    let read = || read_event(&decoded, Utc::now());
    let telemetry = out_of_the_way(decoded.len(), read)
        .await
        .map_err(sentry_failure)?;
    let event_id = telemetry.event_id.clone();
    store_telemetry(&state, &policy, &headers, telemetry).await?;

    Ok(sentry_answer(event_id))
}

fn sentry_failure(refusal: BodyRefusal) -> Response {
    let detail = refusal.to_string();
    (refusal.status(), Json(json!({ "detail": detail }))).into_response()
}

pub(super) fn sentry_answer(event_id: Option<String>) -> Response {
    let body = event_id.map_or_else(|| json!({}), |id| json!({ "id": id }));
    (StatusCode::OK, Json(body)).into_response()
}
