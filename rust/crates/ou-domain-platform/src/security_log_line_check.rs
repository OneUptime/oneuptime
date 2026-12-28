//! What pasted log lines become (`POST /security-log-lines/check`, `SecurityLogLineCheck.ts`):
//! read as the log scan reads the project's logs, with the proxies the project trusts, for a
//! person setting up their logs. The text is read, never stored and never written to a log.

use crate::caller::RequestHeaders;
use crate::caller_guard::{first_refusal, Check, Envelope};
use crate::custom_domain_readiness::no_cache_json;
use crate::security_data::SECURITY_EVENT_READ;
use crate::security_trusted_proxies::{read_sources, TrustedProxySources};
use crate::state::PlatformDomainState;
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use ou_db_pg::server_products::ProductKey;
use ou_http_kit::ssrf::SsrfPolicy;
use ou_security::log_parsers::log_line_check::{check_security_log_lines, checked_event_to_json};
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

static CHECKS: [Check; 4] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
    Check::Permitted(
        SECURITY_EVENT_READ,
        "Checking a log line takes a role that can read security events.",
    ),
];

/// `POST /security-log-lines/check` with `{ text }`: `{ linesRead, eventCount, events,
/// trustedProxies }`, the proxies with why each is trusted.
pub(crate) async fn post_check(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let refused = first_refusal(
        &CHECKS,
        Envelope::Thrown,
        &state,
        &headers,
        &HashMap::new(),
        &Value::Null,
    )
    .await;
    if let Some(refused) = refused {
        return refused;
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let Some(text) = body.get("text").and_then(Value::as_str) else {
        return PlatformError::Thrown {
            code: ExceptionCode::BadDataException,
            message: "Send the log lines to check as text, one line a line.".to_string(),
        }
        .into_response();
    };
    let project = headers
        .props()
        .ok()
        .and_then(|props| props.normalized_tenant_id())
        .and_then(|id| Uuid::parse_str(&id).ok());
    let sources = match (state.store.pg_pool(), project) {
        (Some(pool), Some(project)) => read_sources(pool, &SsrfPolicy::default(), project).await.0,
        _ => TrustedProxySources::default(),
    };
    let checked = check_security_log_lines(text, &sources.proxies(), Utc::now());
    let trusted: Vec<Value> = checked
        .proxies()
        .iter()
        .filter_map(|address| sources.reason_of(address))
        .map(|reason| {
            json!({
                "address": reason.address,
                "source": reason.source,
                "edgeName": reason.edge_name,
            })
        })
        .collect();
    no_cache_json(json!({
        "linesRead": checked.lines_read,
        "eventCount": checked.event_count,
        "events": checked.events.iter().map(checked_event_to_json).collect::<Vec<_>>(),
        "trustedProxies": trusted,
    }))
}
