//! `POST /telemetry/exceptions/resolve-stack-trace` (`TelemetryAPI.ts`, #14251): the caller's
//! minified stack frames, resolved through the source maps uploaded for the service's release
//! ([`ou_telemetry::source_maps`]), honoring the caller's `ExceptionItemV3` read scope on
//! `serviceId`.

pub use ou_telemetry::source_maps::*;

use crate::caller::RequestCaller;
use crate::telemetry_api::authorize_guarded_read;
use crate::{AnalyticsApiError, AnalyticsApiState};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_wire::copy_safe_json_value;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

/// Axum handler for `POST /telemetry/exceptions/resolve-stack-trace` matching Node's
/// `TelemetryAPI.ts`.
pub(crate) async fn resolve_stack_trace_handler(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, scope) = authorize_guarded_read(
        &headers,
        Some(&raw_body),
        "ExceptionItemV3",
        "Invalid Project ID",
    )
    .await?;

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let service_id = body
        .get("serviceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("serviceId is required".into()))?
        .to_string();
    if Uuid::parse_str(&service_id).is_err() {
        return Err(AnalyticsApiError::BadData(
            "serviceId must be a valid UUID".into(),
        ));
    }

    let service_version = body
        .get("serviceVersion")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("serviceVersion is required".into()))?
        .to_string();

    let raw_frames = body
        .get("frames")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            AnalyticsApiError::BadData("frames must be an array of stack frames".into())
        })?;

    if raw_frames.len() > MAX_FRAMES_PER_RESOLVE_REQUEST {
        return Err(AnalyticsApiError::BadData(format!(
            "frames must contain at most {MAX_FRAMES_PER_RESOLVE_REQUEST} stack frames."
        )));
    }

    let frames = sanitize_minified_stack_frames(raw_frames);

    // A service whose exceptions the caller may not read answers identically to a service
    // with no source maps: every frame left unresolved, never disclosing map existence.
    let result = if scope.is_readable(&service_id) {
        resolve_frames_for_service(
            state.pg_pool(),
            &project_id,
            &service_id,
            &service_version,
            &frames,
            state.source_map_max_bytes(),
        )
        .await
    } else {
        ResolveStackTraceResult {
            frames: frames.iter().map(ResolvedStackFrame::unresolved).collect(),
            resolved_count: 0,
            source_map_count: 0,
            source_maps_skipped_for_size: 0,
        }
    };

    Ok((StatusCode::OK, Json(result)).into_response())
}
