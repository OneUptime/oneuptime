//! HTTP route handlers for Attack Campaigns.

use super::actions::*;
use super::*;
use crate::caller::RequestHeaders;
use crate::caller_guard::{first_refusal, Check, Envelope};
use crate::dashboards_integrations::dashboard_pg_service;
use crate::security_arrivals::iso;
use crate::security_campaign_containment::{
    check_addresses, find_campaign_of_case_address, read_campaign_values, CampaignAddressCheck,
    CampaignAddressesCheck, CampaignCheckDeps, CampaignLookupError,
    SECURITY_CAMPAIGN_BLOCK_MAX_ADDRESSES,
};
use crate::security_data_hooks::common::{date_of, text_of};
use crate::security_data_hooks::security_block_rules::Action;
use crate::security_event_scope::event_filter;
use crate::state::PlatformDomainState;
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_db_pg::{InteractionProps, PgService};
use ou_model_hooks::js;
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// HTTP handlers
// ============================================================================

pub(super) fn parse_body(body: &Bytes) -> Value {
    serde_json::from_slice(body)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

pub(super) fn read_values_required(body: &Value) -> Result<Vec<String>, PlatformError> {
    let values = read_campaign_values(body.get("values"), SECURITY_CAMPAIGN_BLOCK_MAX_ADDRESSES);
    if values.is_empty() {
        return Err(bad_data("Choose the addresses to block."));
    }
    Ok(values)
}

pub(super) fn read_network_required(body: &Value) -> Result<String, PlatformError> {
    let value = body
        .get("value")
        .and_then(Value::as_str)
        .map(js::trim)
        .unwrap_or("");
    if value.is_empty() || js::length(value) > 100 {
        return Err(bad_data(INVALID_NETWORK_MESSAGE));
    }
    Ok(value.to_string())
}

pub(super) fn pg_service(pool: &sqlx::PgPool, state: &PlatformDomainState) -> Arc<PgService> {
    state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)))
}

pub(super) fn caller_context<'a>(
    state: &'a PlatformDomainState,
    headers: &'a RequestHeaders,
) -> Result<(&'a sqlx::PgPool, &'a InteractionProps, Uuid), PlatformError> {
    let pool = state.store.pg_pool().ok_or_else(|| PlatformError::Thrown {
        code: ExceptionCode::ServerException,
        message: "The project's database is not reachable.".to_string(),
    })?;
    let props = headers.props()?;
    let project_id = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or_else(|| bad_data("Project ID is required"))?;
    Ok((pool, props, project_id))
}

pub(super) fn addresses_check_to_json(check: &CampaignAddressesCheck) -> Value {
    let mut obj = Map::new();
    obj.insert(
        "addresses".to_string(),
        Value::Array(
            check
                .addresses
                .iter()
                .map(CampaignAddressCheck::to_json)
                .collect(),
        ),
    );
    if let Some(reason) = &check.signed_in_unknown_reason {
        obj.insert("signedInUnknownReason".to_string(), json!(reason));
    }
    Value::Object(obj)
}

pub(super) async fn run_with_checks<F>(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    checks: &'static [Check],
    body: &Bytes,
    handler: impl FnOnce(Value) -> F,
) -> Response
where
    F: std::future::Future<Output = Result<Value, PlatformError>>,
{
    let no_params = HashMap::new();
    let parsed = parse_body(body);
    if let Some(refused) = first_refusal(
        checks,
        Envelope::Thrown,
        state,
        headers,
        &no_params,
        &parsed,
    )
    .await
    {
        return refused;
    }
    match handler(parsed).await {
        Ok(answer) => Json(answer).into_response(),
        Err(error) => error.into_response(),
    }
}

/// `POST /security-event/attack-campaigns`.
pub(crate) async fn post_attack_campaigns(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let state_ref = state.as_ref();
    let headers_ref = &headers;
    run_with_checks(
        state_ref,
        headers_ref,
        &READER_CHECKS,
        &body,
        |body| async move {
            let (pool, props, project_id) = caller_context(state_ref, headers_ref)?;
            let clickhouse = state_ref.store.clickhouse_client().ok_or_else(|| {
                PlatformError::Internal(
                    "The project's security events are not reachable.".to_string(),
                )
            })?;
            let now = Utc::now();
            let (start_time, end_time) = read_campaign_window(&body, now)?;
            let is_by_network = body.get("groupBy").and_then(Value::as_str) == Some("network");
            let filter = event_filter(pool, props, "SecurityEventItemV1").await?;
            let limit = if is_by_network {
                SECURITY_ATTACK_NETWORK_ADDRESSES_MAX
            } else {
                SECURITY_ATTACK_CAMPAIGNS_MAX
            };

            let campaigns = find_attack_campaigns(
                clickhouse,
                project_id,
                start_time,
                end_time,
                limit,
                is_by_network.then_some(SECURITY_ATTACK_NETWORK_ADDRESSES_MAX),
                &filter,
            )
            .await?;
            let service = pg_service(pool, state_ref);
            let blocks =
                read_active_blocks_for_caller(state_ref, &service, headers_ref, project_id, now)
                    .await;

            if is_by_network {
                let truncated_addresses = campaigns.len() > SECURITY_ATTACK_NETWORK_ADDRESSES_MAX;
                let kept_campaigns =
                    &campaigns[..campaigns.len().min(SECURITY_ATTACK_NETWORK_ADDRESSES_MAX)];
                let grouped = group_attack_campaigns_by_network(kept_campaigns);
                let is_truncated =
                    truncated_addresses || grouped.len() > SECURITY_ATTACK_NETWORKS_MAX;
                let networks: Vec<Value> = grouped
                    .into_iter()
                    .take(SECURITY_ATTACK_NETWORKS_MAX)
                    .map(|mut network| {
                        if !network.network.is_empty() {
                            network.block =
                                find_campaign_row_block(&network.network, None, &blocks);
                        }
                        network.to_json()
                    })
                    .collect();
                return Ok(json!({
                    "networks": networks,
                    "startTime": iso(start_time),
                    "endTime": iso(end_time),
                    "isTruncated": is_truncated,
                }));
            }

            let is_truncated = campaigns.len() > SECURITY_ATTACK_CAMPAIGNS_MAX;
            let listed: Vec<Value> = campaigns
                .into_iter()
                .take(SECURITY_ATTACK_CAMPAIGNS_MAX)
                .map(|mut campaign| {
                    if !campaign.source_ip.is_empty() {
                        campaign.block = find_campaign_row_block(
                            &campaign.source_ip,
                            campaign.asn.as_deref(),
                            &blocks,
                        );
                    }
                    campaign.to_json()
                })
                .collect();

            Ok(json!({
                "campaigns": listed,
                "startTime": iso(start_time),
                "endTime": iso(end_time),
                "isTruncated": is_truncated,
            }))
        },
    )
    .await
}

/// `POST /security-event/attack-campaigns/block-check`.
pub(crate) async fn post_block_check(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let state_ref = state.as_ref();
    let headers_ref = &headers;
    run_with_checks(
        state_ref,
        headers_ref,
        &BLOCKER_CHECKS,
        &body,
        |body| async move {
            let (pool, props, project_id) = caller_context(state_ref, headers_ref)?;
            let values = read_values_required(&body)?;
            let service = pg_service(pool, state_ref);
            let protected =
                state_ref
                    .store
                    .protected_addresses()
                    .ok_or_else(|| PlatformError::Thrown {
                        code: ExceptionCode::ServerException,
                        message: "The project's protected addresses are not reachable.".to_string(),
                    })?;
            let deps = CampaignCheckDeps {
                pool,
                service: &service,
                clickhouse: state_ref.store.clickhouse_client(),
                protected: protected.as_ref(),
                encryption_secret: &state_ref.config.encryption_secret,
            };
            let check = check_addresses(&deps, project_id, &values, props, Utc::now())
                .await
                .map_err(PlatformError::Internal)?;
            Ok(addresses_check_to_json(&check))
        },
    )
    .await
}

/// `POST /security-event/attack-campaigns/block`.
pub(crate) async fn post_block(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let state_ref = state.as_ref();
    let headers_ref = &headers;
    run_with_checks(
        state_ref,
        headers_ref,
        &BLOCKER_CHECKS,
        &body,
        |body| async move {
            let (pool, props, project_id) = caller_context(state_ref, headers_ref)?;
            let values = read_values_required(&body)?;
            let action = if body.get("action").and_then(Value::as_str) == Some("Challenge") {
                Action::Challenge
            } else {
                Action::Block
            };
            let duration = read_campaign_duration(body.get("duration"))?;
            let reason = read_campaign_reason(body.get("reason"))?;
            let service = pg_service(pool, state_ref);
            let protected =
                state_ref
                    .store
                    .protected_addresses()
                    .ok_or_else(|| PlatformError::Thrown {
                        code: ExceptionCode::ServerException,
                        message: "The project's protected addresses are not reachable.".to_string(),
                    })?;
            let deps = CampaignCheckDeps {
                pool,
                service: &service,
                clickhouse: state_ref.store.clickhouse_client(),
                protected: protected.as_ref(),
                encryption_secret: &state_ref.config.encryption_secret,
            };
            let outcome = block_addresses(
                &deps,
                project_id,
                &values,
                action,
                duration,
                reason.as_deref(),
                props,
                Utc::now(),
            )
            .await?;
            Ok(addresses_check_to_json(&outcome))
        },
    )
    .await
}

/// `POST /security-event/attack-campaigns/network-check`.
pub(crate) async fn post_network_check(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let state_ref = state.as_ref();
    let headers_ref = &headers;
    run_with_checks(
        state_ref,
        headers_ref,
        &BLOCKER_CHECKS,
        &body,
        |body| async move {
            let (pool, props, project_id) = caller_context(state_ref, headers_ref)?;
            let now = Utc::now();
            let (start_time, end_time) = read_campaign_window(&body, now)?;
            let value = read_network_required(&body)?;
            let filter = event_filter(pool, props, "SecurityEventItemV1").await?;
            let service = pg_service(pool, state_ref);
            let protected =
                state_ref
                    .store
                    .protected_addresses()
                    .ok_or_else(|| PlatformError::Thrown {
                        code: ExceptionCode::ServerException,
                        message: "The project's protected addresses are not reachable.".to_string(),
                    })?;
            let deps = CampaignCheckDeps {
                pool,
                service: &service,
                clickhouse: state_ref.store.clickhouse_client(),
                protected: protected.as_ref(),
                encryption_secret: &state_ref.config.encryption_secret,
            };
            let check = check_network(
                &deps, project_id, &value, props, start_time, end_time, &filter, now,
            )
            .await?;
            Ok(check.to_json())
        },
    )
    .await
}

/// `POST /security-event/attack-campaigns/network-challenge`.
pub(crate) async fn post_network_challenge(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let state_ref = state.as_ref();
    let headers_ref = &headers;
    run_with_checks(
        state_ref,
        headers_ref,
        &BLOCKER_CHECKS,
        &body,
        |body| async move {
            let (pool, props, project_id) = caller_context(state_ref, headers_ref)?;
            let now = Utc::now();
            let (start_time, end_time) = read_campaign_window(&body, now)?;
            let value = read_network_required(&body)?;
            let duration = read_campaign_duration(body.get("duration"))?;
            let reason = read_campaign_reason(body.get("reason"))?;
            let acknowledges_unchecked =
                body.get("acknowledgesUnchecked").and_then(Value::as_bool) == Some(true);
            let filter = event_filter(pool, props, "SecurityEventItemV1").await?;
            let service = pg_service(pool, state_ref);
            let protected =
                state_ref
                    .store
                    .protected_addresses()
                    .ok_or_else(|| PlatformError::Thrown {
                        code: ExceptionCode::ServerException,
                        message: "The project's protected addresses are not reachable.".to_string(),
                    })?;
            let deps = CampaignCheckDeps {
                pool,
                service: &service,
                clickhouse: state_ref.store.clickhouse_client(),
                protected: protected.as_ref(),
                encryption_secret: &state_ref.config.encryption_secret,
            };
            let (check, block) = challenge_network(
                &deps,
                project_id,
                &value,
                duration,
                reason.as_deref(),
                acknowledges_unchecked,
                props,
                start_time,
                end_time,
                &filter,
                now,
            )
            .await?;
            let block_value = text_of(&block, "value")
                .filter(|v| !v.is_empty())
                .unwrap_or(&check.value);
            let block_id = block.get("_id").and_then(Value::as_str).unwrap_or("");
            let expires_at = block
                .get("expiresAt")
                .filter(|v| !js::is_falsy(Some(v)))
                .and_then(date_of)
                .map(iso);
            Ok(json!({
                "value": block_value,
                "blockId": block_id,
                "expiresAt": expires_at,
                "holders": check.holders,
            }))
        },
    )
    .await
}

/// `POST /security-event/attack-campaigns/of-case-address`.
pub(crate) async fn post_of_case_address(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let state_ref = state.as_ref();
    let headers_ref = &headers;
    run_with_checks(
        state_ref,
        headers_ref,
        &BLOCKER_CHECKS,
        &body,
        |body| async move {
            let (pool, props, project_id) = caller_context(state_ref, headers_ref)?;
            let case_id = body
                .get("securityCaseId")
                .and_then(Value::as_str)
                .map(str::trim)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| bad_data("Name the case to read the campaign of."))?;
            let address = body
                .get("address")
                .and_then(Value::as_str)
                .map(|s| js::slice(s, 100))
                .unwrap_or("");
            let filter = event_filter(pool, props, "SecurityEventItemV1").await?;
            let service = pg_service(pool, state_ref);
            let protected =
                state_ref
                    .store
                    .protected_addresses()
                    .ok_or_else(|| PlatformError::Thrown {
                        code: ExceptionCode::ServerException,
                        message: "The project's protected addresses are not reachable.".to_string(),
                    })?;
            let deps = CampaignCheckDeps {
                pool,
                service: &service,
                clickhouse: state_ref.store.clickhouse_client(),
                protected: protected.as_ref(),
                encryption_secret: &state_ref.config.encryption_secret,
            };
            let campaign = find_campaign_of_case_address(
                &deps,
                project_id,
                case_id,
                address,
                props,
                &filter,
                Utc::now(),
            )
            .await
            .map_err(|err| match err {
                CampaignLookupError::NotFound(msg) => not_found(msg),
                CampaignLookupError::BadData(msg) => bad_data(msg),
                CampaignLookupError::Internal(msg) => PlatformError::Internal(msg),
            })?;

            let mut obj = Map::new();
            obj.insert("address".to_string(), json!(campaign.address));
            obj.insert("userAgents".to_string(), json!(campaign.user_agents));
            obj.insert(
                "addresses".to_string(),
                Value::Array(
                    campaign
                        .addresses
                        .iter()
                        .map(CampaignAddressCheck::to_json)
                        .collect(),
                ),
            );
            obj.insert("isTruncated".to_string(), json!(campaign.is_truncated));
            if let Some(reason) = campaign.signed_in_unknown_reason {
                obj.insert("signedInUnknownReason".to_string(), json!(reason));
            }
            obj.insert("windowInDays".to_string(), json!(campaign.window_in_days));
            Ok(Value::Object(obj))
        },
    )
    .await
}
