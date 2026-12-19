//! What a block of a value would meet, asked before it is made (`POST /security-block/check`,
//! Node's `SecurityBlockAPI` and `SecurityBlockService.check`): the value as it would be kept,
//! what is wrong with it, the active block that covers it, what protects it, and whether it holds
//! the address the caller is using right now. It takes the permission to block, as what it
//! answers is what a block would be told.

use crate::caller::RequestHeaders;
use crate::custom_domain_readiness::no_cache_json;
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::security_data_hooks::common::{date_of, date_text};
use crate::security_data_hooks::network_address_block::{canonical_address, contains_block, parse};
use crate::security_data_hooks::security_block::{find_covering_block_row, may_go_past_limits};
use crate::security_data_hooks::security_block_rules::{
    checked_value, largest_prefix, reach_of, read_indicator, Reach, VALUE_MAX_LENGTH,
};
use crate::security_protected_addresses::AddressProtection;
use crate::state::PlatformDomainState;
use crate::unserved::{first_refusal, Check, Unserved};
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use ou_db_pg::server_products::ProductKey;
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Who may ask, in Node's order and words; a server without the database to read it from says
/// it does not serve the check.
pub(crate) static CHECK: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Principal,
        Check::CanCreate(
            "SecurityBlock",
            "Checking an address takes a role that can block addresses.",
        ),
    ],
    "Checking an address is not served by this OneUptime server yet.",
);

/// A protection as the check answers it (`protectionJson`): `{ source, protectedValue, name?,
/// kind?, where? }`.
fn protection_json(protection: &AddressProtection) -> Value {
    let mut answer = Map::new();
    answer.insert("source".to_string(), json!(protection.source.as_str()));
    answer.insert(
        "protectedValue".to_string(),
        json!(protection.protected_value),
    );
    if !protection.name.is_empty() {
        answer.insert("name".to_string(), json!(protection.name));
    }
    if let Some(kind) = &protection.kind {
        answer.insert("kind".to_string(), json!(kind));
    }
    if let Some(location) = &protection.location {
        answer.insert("where".to_string(), json!(location));
    }
    Value::Object(answer)
}

/// `POST /security-block/check` with `{ value, reach? }`.
pub(crate) async fn post_check(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        CHECK.checks,
        CHECK.envelope,
        &state,
        &headers,
        &no_params,
        &body,
    )
    .await
    {
        return refused;
    }
    let props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return refused.into_response(),
    };
    let project_id = props.normalized_tenant_id().unwrap_or_default();
    let (Some(pool), Some(protected), Ok(project)) = (
        state.store.pg_pool(),
        state.store.protected_addresses(),
        Uuid::parse_str(&project_id),
    ) else {
        return CHECK
            .answer_with_state(&state, &headers, &no_params, &body)
            .await;
    };
    // Twice the longest value: a URL a little long is told so, a page of text is not a value.
    let value: String = body
        .get("value")
        .and_then(Value::as_str)
        .map(|value| value.chars().take(VALUE_MAX_LENGTH * 2).collect())
        .unwrap_or_default();
    // Where it would be enforced: an address everywhere is covered only by a block everywhere.
    let reach = body
        .get("reach")
        .and_then(Value::as_str)
        .filter(|reach| Reach::is_reach(reach));
    let read = read_indicator(js::trim(&value));
    let problem = checked_value(Some(&value), may_go_past_limits(&props, &project_id)).err();

    let mut covered_by: Option<Map<String, Value>> = None;
    let mut protection = None;
    if let (Some(read), None) = (read.as_ref(), problem.as_ref()) {
        let service = dashboard_pg_service(pool, &state);
        let reach = reach_of(Some(read.indicator_type.as_str()), reach);
        covered_by =
            match find_covering_block_row(&service, &project_id, read, reach, Utc::now()).await {
                Ok(found) => found,
                Err(error) => return map_db_error(error).into_response(),
            };
        protection = Some(match read.block.as_ref() {
            Some(block) => protected.find_protection(project, block).await,
            None => protected.find_indicator_protection(project, read).await,
        });
    }

    // The address the caller is using right now, as the server sees it: a block of it can lock
    // them out of their own app.
    let your_address = headers.client_ip().and_then(canonical_address);
    let block = read.as_ref().and_then(|read| read.block.as_ref());
    let is_your_address = match (your_address.as_deref().and_then(parse), block) {
        (Some(yours), Some(block)) => contains_block(block, &yours),
        _ => false,
    };
    no_cache_json(json!({
        "value": read.as_ref().map(|read| read.value.clone()),
        "indicatorType": read.as_ref().map(|read| read.indicator_type.as_str()),
        "problem": problem,
        "isWiderThanLargestRange": block
            .is_some_and(|block| block.prefix_length < largest_prefix(block.family)),
        "coveredBy": covered_by.map(|row| json!({
            "_id": row.get("_id").and_then(ou_db_pg::relation_id::read),
            "value": row.get("value").and_then(Value::as_str).filter(|value| !value.is_empty()),
            "action": row.get("action").and_then(Value::as_str).filter(|action| !action.is_empty()),
            "expiresAt": row.get("expiresAt").and_then(date_of).map(date_text),
        })),
        "protection": protection
            .as_ref()
            .and_then(|check| check.protection.as_ref())
            .map(|found| protection_json(&found.as_seen_by(&props))),
        "cannotTell": protection
            .as_ref()
            .is_some_and(|check| check.protection.is_none() && !check.unread_sources.is_empty()),
        "isYourAddress": is_your_address,
        "yourAddress": your_address,
    }))
}
