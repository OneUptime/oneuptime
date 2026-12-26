//! Blocking an address, or a whole attack campaign, from a security case in one click
//! (Node's `Server/Utils/SecurityPlaybook/SecurityPlaybookOneStepRuns.ts` and
//! `Server/API/SecurityPlaybookRunAPI.ts`, #10342, #10354, #15727):
//!
//! - `POST /security-playbook-run/block-address`
//! - `POST /security-playbook-run/block-campaign`
//!
//! Starts a real one-step `SecurityPlaybookRun` (no playbook written first) via
//! [`OneStepBlockRunStarter`] (`ou_domain_security::playbook::run_hooks::start_one_step_run`),
//! enforcing every check and approval rule Node enforced before any run is written.

use crate::caller::RequestHeaders;
use crate::caller_guard::{first_refusal, Check, Envelope, Model, Permissions};
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::security_campaign_containment::{
    check_addresses, find_campaign_of_case_address, read_campaign_values, CampaignAddressCheck,
    CampaignAddressStanding, CampaignCheckDeps, CampaignLookupError,
    SECURITY_CAMPAIGN_OF_ADDRESS_MAX,
};
use crate::security_case_matches::{build_case_matches_for_root, is_case_blockable_address};
use crate::security_data::SECURITY_EVENT_READ;
use crate::security_data_hooks::common::holds_any_of;
use crate::security_data_hooks::security_block::{
    find_covering_block_row, may_go_past_limits, SECURITY_BLOCK_ADMIN_PERMISSIONS,
};
use crate::security_data_hooks::security_block_rules::{
    already_blocked_message, check_failed_message, checked_value, is_address_type, read_indicator,
    read_value, Action, BlockDuration, Reach, NOT_AN_ADDRESS_MESSAGE,
    UNTIL_LIFTED_TAKES_ADMIN_MESSAGE,
};
use crate::security_event_scope::event_filter;
use crate::security_protected_addresses::{describe_protection, ProtectedAddresses};
use crate::security_signals::entities::{read_security_entities, ENTITY_IP_ADDRESS};
use crate::state::PlatformDomainState;
use crate::PlatformError;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{SecondsFormat, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, DatabaseRequestType, InteractionProps, PgService};
use ou_model_hooks::js;
use ou_model_hooks::security_playbook::may_turn_off_containment_approval;
use ou_security::log_parsers::client_address_trust::canonical_address;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Exact permission refusal for one-step block routes (`ONE_STEP_BLOCK_REFUSED_MESSAGE`).
pub const ONE_STEP_BLOCK_REFUSED_MESSAGE: &str =
    "Blocking an address from a case takes a role that can run playbooks and block addresses.";

/// Refusal when the address is not a public address the case's requests came from
/// (`NOT_BLOCKABLE_MESSAGE`).
pub const NOT_BLOCKABLE_MESSAGE: &str = "Only a public address the case's requests came from can be blocked from the case. An address the requests only claimed, or a private one, is never blocked from here.";

/// Refusal when the case's matched events could not be read (`MATCHES_UNREAD_MESSAGE`).
pub const MATCHES_UNREAD_MESSAGE: &str =
    "OneUptime could not read the case's requests to check the address. Try again in a minute.";

/// Refusal when every address of a campaign is left out (`NOTHING_LEFT_IN_CAMPAIGN_MESSAGE`).
pub const NOTHING_LEFT_IN_CAMPAIGN_MESSAGE: &str = "Every address of the campaign is left out: each is already blocked, one of your own or protected, or used by a signed-in user lately. Nothing was blocked.";

/// Route-level checks for `POST /security-playbook-run/block-address` in Node's order.
static BLOCK_ADDRESS_CHECKS: [Check; 5] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
    Check::Permitted(
        Permissions::Of(
            Model::Table("SecurityPlaybookRun"),
            DatabaseRequestType::Create,
        ),
        ONE_STEP_BLOCK_REFUSED_MESSAGE,
    ),
    Check::CanCreate("SecurityBlock", ONE_STEP_BLOCK_REFUSED_MESSAGE),
];

/// Route-level checks for `POST /security-playbook-run/block-campaign` in Node's order.
static BLOCK_CAMPAIGN_CHECKS: [Check; 6] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
    Check::Permitted(
        Permissions::Of(
            Model::Table("SecurityPlaybookRun"),
            DatabaseRequestType::Create,
        ),
        ONE_STEP_BLOCK_REFUSED_MESSAGE,
    ),
    Check::CanCreate("SecurityBlock", ONE_STEP_BLOCK_REFUSED_MESSAGE),
    Check::Permitted(SECURITY_EVENT_READ, ONE_STEP_BLOCK_REFUSED_MESSAGE),
];

/// Payload passed to [`OneStepBlockRunStarter`] to start a person's one-step `Block Address` run
/// through `ou-domain-security`'s real `start_one_step_run` hooks.
#[derive(Debug, Clone)]
pub struct OneStepBlockRunRequest {
    /// Case's project id.
    pub project_id: Uuid,
    /// Case id.
    pub security_case_id: Uuid,
    /// Person who asked for the block.
    pub user_id: Uuid,
    /// Single `Block Address` step JSON (with `requiresApproval` and optional `approvalTurnedOff`).
    pub step: Value,
    /// Targets (`SecurityPlaybookTarget` JSON objects).
    pub targets: Vec<Value>,
}

/// Cross-crate hook allowing `ou-domain-platform` routes to start real one-step playbook runs
/// through `ou-domain-security::playbook::run_hooks::start_one_step_run`.
#[async_trait]
pub trait OneStepBlockRunStarter: Send + Sync {
    /// Creates and queues the one-step run, returning its id.
    async fn start(&self, request: OneStepBlockRunRequest) -> Result<Uuid, PlatformError>;
}

/// Parsed request for `POST /security-playbook-run/block-address` (`OneStepBlockRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OneStepBlockRequest {
    /// Target case id.
    pub security_case_id: Uuid,
    /// Address to block.
    pub value: String,
    /// `Block` or `Challenge`.
    pub block_action: Action,
    /// Block duration.
    pub duration: BlockDuration,
}

/// Parsed request for `POST /security-playbook-run/block-campaign` (`CampaignBlockRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CampaignBlockRequest {
    /// Target case id.
    pub security_case_id: Uuid,
    /// Case's address whose campaign it is.
    pub value: String,
    /// Campaign sibling addresses the person kept; empty means every one.
    pub values: Vec<String>,
    /// `Block` or `Challenge`.
    pub block_action: Action,
    /// Block duration.
    pub duration: BlockDuration,
}

/// Result of [`start_block`] (`OneStepBlockStarted`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OneStepBlockStarted {
    /// Created run id.
    pub run_id: Uuid,
    /// Whether the step waits for someone else's approval.
    pub needs_approval: bool,
}

/// Result of [`start_campaign_block`] (`CampaignBlockStarted`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CampaignBlockStarted {
    /// Created run id.
    pub run_id: Uuid,
    /// Whether the step waits for someone else's approval.
    pub needs_approval: bool,
    /// Addresses proposed for blocking.
    pub blocking: Vec<String>,
    /// Addresses left out, with why.
    pub left_out: Vec<CampaignAddressCheck>,
}

/// Dependencies needed to run [`start_block`] and [`start_campaign_block`].
pub struct OneStepBlockDeps<'a> {
    /// PostgreSQL pool (case matches & scrub rules).
    pub pool: &'a PgPool,
    /// Hooked PostgreSQL service (case readability & covering block lookup).
    pub service: &'a PgService,
    /// ClickHouse client (case matches fallback, campaign discovery & signed-in check).
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// Protected-address lookup.
    pub protected: &'a ProtectedAddresses,
    /// Encryption secret for hashed-address signed-in checks.
    pub encryption_secret: &'a str,
    /// Live one-step playbook run starter (`ou-domain-security`).
    pub starter: &'a dyn OneStepBlockRunStarter,
}

impl std::fmt::Debug for OneStepBlockDeps<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OneStepBlockDeps")
            .field("has_clickhouse", &self.clickhouse.is_some())
            .finish_non_exhaustive()
    }
}

fn read_text(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).map(js::trim).unwrap_or("")
}

/// Reads and validates a single-address one-step block request body
/// (`SecurityPlaybookOneStepRuns.readBlockRequest`).
///
/// # Errors
///
/// `PlatformError::BadData` in Node's exact words.
pub fn read_block_request(body: &Value) -> Result<OneStepBlockRequest, PlatformError> {
    let case_id_str = read_text(body.get("securityCaseId"));
    let value = read_text(body.get("value"));
    let block_action_str = read_text(body.get("blockAction"));
    let duration_str = read_text(body.get("duration"));

    let security_case_id = if case_id_str.len() == 36 {
        Uuid::parse_str(case_id_str).ok()
    } else {
        None
    }
    .ok_or_else(|| {
        PlatformError::BadData("Name the case to block the address from.".to_string())
    })?;

    if value.is_empty() || js::length(value) > 100 {
        return Err(PlatformError::BadData(
            "Name the address to block.".to_string(),
        ));
    }

    let block_action = match block_action_str {
        "" | "Block" => Action::Block,
        "Challenge" => Action::Challenge,
        _ => {
            return Err(PlatformError::BadData(
                "Choose Block or Challenge.".to_string(),
            ))
        }
    };

    let duration = if duration_str.is_empty() {
        BlockDuration::DEFAULT
    } else {
        BlockDuration::from_name(duration_str).ok_or_else(|| {
            PlatformError::BadData(
                "Choose how long the block lasts: 1 hour, 24 hours, 7 days, 30 days, or until someone lifts it."
                    .to_string(),
            )
        })?
    };

    Ok(OneStepBlockRequest {
        security_case_id,
        value: value.to_string(),
        block_action,
        duration,
    })
}

/// Reads and validates a campaign one-step block request body
/// (`SecurityPlaybookOneStepRuns.readCampaignBlockRequest`).
///
/// # Errors
///
/// `PlatformError::BadData` in Node's exact words.
pub fn read_campaign_block_request(body: &Value) -> Result<CampaignBlockRequest, PlatformError> {
    let single = read_block_request(body)?;
    Ok(CampaignBlockRequest {
        security_case_id: single.security_case_id,
        value: single.value,
        values: read_campaign_values(body.get("values"), SECURITY_CAMPAIGN_OF_ADDRESS_MAX),
        block_action: single.block_action,
        duration: single.duration,
    })
}

fn build_block_step(
    block_action: Action,
    duration: BlockDuration,
    may_run_without_approval: bool,
    user_id: Uuid,
) -> Value {
    let mut step = Map::new();
    step.insert("id".to_string(), json!(Uuid::new_v4().to_string()));
    step.insert("action".to_string(), json!("Block Address"));
    step.insert(
        "config".to_string(),
        json!({
            "blockAction": block_action.as_str(),
            "duration": duration.as_str(),
        }),
    );
    step.insert(
        "requiresApproval".to_string(),
        json!(!may_run_without_approval),
    );
    step.insert("continueOnFailure".to_string(), json!(false));
    step.insert("onlyIfThreatIntelMatched".to_string(), json!(false));
    if may_run_without_approval {
        step.insert(
            "approvalTurnedOff".to_string(),
            json!({
                "byUserId": user_id.to_string(),
                "at": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            }),
        );
    }
    Value::Object(step)
}

fn require_person_and_duration(
    project_id: Uuid,
    duration: BlockDuration,
    props: &InteractionProps,
) -> Result<Uuid, PlatformError> {
    let user_id = props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
        .ok_or_else(|| {
            PlatformError::BadData("Only a person can block from a case.".to_string())
        })?;

    if duration == BlockDuration::UntilLifted
        && !props.is_master_admin
        && !holds_any_of(
            props,
            &project_id.to_string(),
            &SECURITY_BLOCK_ADMIN_PERMISSIONS,
        )
    {
        return Err(PlatformError::BadData(
            UNTIL_LIFTED_TAKES_ADMIN_MESSAGE.to_string(),
        ));
    }
    Ok(user_id)
}

async fn read_case_and_verify_blockable(
    deps: &OneStepBlockDeps<'_>,
    project_id: Uuid,
    security_case_id: Uuid,
    raw_value: &str,
    props: &InteractionProps,
) -> Result<String, PlatformError> {
    let case_table = find_table("SecurityCase")
        .ok_or_else(|| PlatformError::Internal("Unknown table: SecurityCase".to_string()))?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(security_case_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("entities".to_string(), Value::Bool(true));

    let found = deps
        .service
        .find_by(case_table, query, Some(&select), None, 0, 1, props, false)
        .await
        .map_err(map_db_error)?;
    let Some(case_row) = found.rows.into_iter().next() else {
        return Err(PlatformError::NotFound(
            "Security case not found.".to_string(),
        ));
    };

    let matches = match build_case_matches_for_root(
        deps.pool,
        deps.clickhouse,
        project_id,
        security_case_id,
        Utc::now(),
    )
    .await
    {
        Ok(matches) => matches,
        Err(error) => {
            tracing::error!(
                case_id = %security_case_id,
                %error,
                "SecurityPlaybookOneStepRuns: could not read case's requests to check an address"
            );
            return Err(PlatformError::BadData(MATCHES_UNREAD_MESSAGE.to_string()));
        }
    };

    let entities = read_security_entities(case_row.get("entities"));
    let address = canonical_address(raw_value);
    let Some(address) =
        address.filter(|addr| is_case_blockable_address(addr, &entities, matches.as_ref()))
    else {
        return Err(PlatformError::BadData(NOT_BLOCKABLE_MESSAGE.to_string()));
    };

    Ok(address)
}

async fn assert_blockable(
    deps: &OneStepBlockDeps<'_>,
    project_id: Uuid,
    address: &str,
    props: &InteractionProps,
) -> Result<(), PlatformError> {
    let project_str = project_id.to_string();
    let read = read_indicator(js::trim(address));
    let problem = checked_value(Some(address), may_go_past_limits(props, &project_str)).err();

    let Some(read) =
        read.filter(|r| problem.is_none() && is_address_type(Some(r.indicator_type.as_str())))
    else {
        return Err(PlatformError::BadData(
            problem.unwrap_or_else(|| NOT_AN_ADDRESS_MESSAGE.to_string()),
        ));
    };

    let covered =
        find_covering_block_row(deps.service, &project_str, &read, Reach::Edge, Utc::now())
            .await
            .map_err(map_db_error)?;
    if let Some(row) = covered {
        let by = row
            .get("value")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .unwrap_or(&read.value);
        return Err(PlatformError::BadData(already_blocked_message(
            &read.value,
            by,
        )));
    }

    let protection = match read.block.as_ref() {
        Some(block) => deps.protected.find_protection(project_id, block).await,
        None => {
            deps.protected
                .find_indicator_protection(project_id, &read)
                .await
        }
    };

    if let Some(found) = protection.protection {
        let seen = found.as_seen_by(deps.service, props).await;
        return Err(PlatformError::BadData(describe_protection(
            &read.value,
            &seen,
        )));
    }

    if !protection.unread_sources.is_empty() {
        return Err(PlatformError::BadData(check_failed_message(&read.value)));
    }

    Ok(())
}

/// Starts a person's one-step block of one of the case's addresses
/// (`SecurityPlaybookOneStepRuns.startBlock`).
///
/// # Errors
///
/// Refusals in Node's exact words (`BadData` / `NotFound`) before any run is written.
pub async fn start_block(
    deps: &OneStepBlockDeps<'_>,
    project_id: Uuid,
    request: &OneStepBlockRequest,
    props: &InteractionProps,
) -> Result<OneStepBlockStarted, PlatformError> {
    let user_id = require_person_and_duration(project_id, request.duration, props)?;
    let address = read_case_and_verify_blockable(
        deps,
        project_id,
        request.security_case_id,
        &request.value,
        props,
    )
    .await?;

    assert_blockable(deps, project_id, &address, props).await?;

    let may_run_without_approval = may_turn_off_containment_approval(props);
    let step = build_block_step(
        request.block_action,
        request.duration,
        may_run_without_approval,
        user_id,
    );
    let target = json!({
        "type": ENTITY_IP_ADDRESS,
        "value": address,
        "reason": "On the Case",
        "state": "Proposed",
    });

    let run_id = deps
        .starter
        .start(OneStepBlockRunRequest {
            project_id,
            security_case_id: request.security_case_id,
            user_id,
            step,
            targets: vec![target],
        })
        .await?;

    Ok(OneStepBlockStarted {
        run_id,
        needs_approval: !may_run_without_approval,
    })
}

/// Starts Block the Whole Campaign from a case (`SecurityPlaybookOneStepRuns.startCampaignBlock`).
///
/// # Errors
///
/// Refusals in Node's exact words (`BadData` / `NotFound`) before any run is written.
pub async fn start_campaign_block(
    deps: &OneStepBlockDeps<'_>,
    project_id: Uuid,
    request: &CampaignBlockRequest,
    props: &InteractionProps,
    service_filter: &TelemetryServiceFilter,
) -> Result<CampaignBlockStarted, PlatformError> {
    let user_id = require_person_and_duration(project_id, request.duration, props)?;
    let address = read_case_and_verify_blockable(
        deps,
        project_id,
        request.security_case_id,
        &request.value,
        props,
    )
    .await?;

    let now = Utc::now();
    let check_deps = CampaignCheckDeps {
        pool: deps.pool,
        service: deps.service,
        clickhouse: deps.clickhouse,
        protected: deps.protected,
        encryption_secret: deps.encryption_secret,
    };

    let campaign = find_campaign_of_case_address(
        &check_deps,
        project_id,
        request.security_case_id,
        &address,
        props,
        service_filter,
        now,
    )
    .await
    .map_err(|err| match err {
        CampaignLookupError::NotFound(msg) => PlatformError::NotFound(msg),
        CampaignLookupError::BadData(msg) => PlatformError::BadData(msg),
        CampaignLookupError::Internal(msg) => PlatformError::Internal(msg),
    })?;

    let own = check_addresses(&check_deps, project_id, &[campaign.address], props, now)
        .await
        .map_err(PlatformError::Internal)?;

    let picked: HashSet<String> = request
        .values
        .iter()
        .map(|value| read_value(value).map_or_else(|| value.clone(), |r| r.value))
        .collect();

    let others: Vec<CampaignAddressCheck> = campaign
        .addresses
        .into_iter()
        .filter(|check| {
            picked.is_empty()
                || picked.contains(check.value.as_deref().unwrap_or(check.typed.as_str()))
        })
        .collect();

    let mut targets: Vec<Value> = Vec::new();
    let mut blocking: Vec<String> = Vec::new();
    let mut left_out: Vec<CampaignAddressCheck> = Vec::new();

    for (check, reason) in own
        .addresses
        .into_iter()
        .map(|c| (c, "On the Case"))
        .chain(others.into_iter().map(|c| (c, "In the Campaign")))
    {
        let value = check.value.clone().unwrap_or_else(|| check.typed.clone());

        if check.standing == CampaignAddressStanding::Blockable {
            targets.push(json!({
                "type": ENTITY_IP_ADDRESS,
                "value": value,
                "reason": reason,
                "state": "Proposed",
            }));
            blocking.push(value);
            continue;
        }

        if check.standing == CampaignAddressStanding::Protected {
            if let Some(protection) = &check.protection {
                targets.push(json!({
                    "type": ENTITY_IP_ADDRESS,
                    "value": value,
                    "reason": reason,
                    "state": "Protected",
                    "detail": describe_protection(&value, protection),
                }));
            }
        }

        left_out.push(check);
    }

    if blocking.is_empty() {
        return Err(PlatformError::BadData(
            NOTHING_LEFT_IN_CAMPAIGN_MESSAGE.to_string(),
        ));
    }

    let may_run_without_approval = may_turn_off_containment_approval(props);
    let step = build_block_step(
        request.block_action,
        request.duration,
        may_run_without_approval,
        user_id,
    );

    let run_id = deps
        .starter
        .start(OneStepBlockRunRequest {
            project_id,
            security_case_id: request.security_case_id,
            user_id,
            step,
            targets,
        })
        .await?;

    Ok(CampaignBlockStarted {
        run_id,
        needs_approval: !may_run_without_approval,
        blocking,
        left_out,
    })
}

/// Axum handler for `POST /api/security-playbook-run/block-address`.
pub(crate) async fn post_block_address(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        &BLOCK_ADDRESS_CHECKS,
        Envelope::Sent,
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
    let request = match read_block_request(&body) {
        Ok(req) => req,
        Err(err) => return err.into_response(),
    };

    let (Some(pool), Some(protected), Some(starter), Ok(project_id)) = (
        state.store.pg_pool(),
        state.store.protected_addresses(),
        state.one_step_block_run_starter.as_deref(),
        Uuid::parse_str(&props.normalized_tenant_id().unwrap_or_default()),
    ) else {
        return PlatformError::ServiceUnavailable {
            message: "Blocking an address from a case is not configured on this server."
                .to_string(),
            retry_after_secs: None,
        }
        .into_response();
    };

    let service = dashboard_pg_service(pool, &state);
    let deps = OneStepBlockDeps {
        pool,
        service: &service,
        clickhouse: state.store.clickhouse_client(),
        protected: &protected,
        encryption_secret: &state.config.encryption_secret,
        starter,
    };

    match start_block(&deps, project_id, &request, &props).await {
        Ok(started) => Json(json!({
            "runId": started.run_id.to_string(),
            "needsApproval": started.needs_approval,
        }))
        .into_response(),
        Err(err) => err.into_response(),
    }
}

/// Axum handler for `POST /api/security-playbook-run/block-campaign`.
pub(crate) async fn post_block_campaign(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        &BLOCK_CAMPAIGN_CHECKS,
        Envelope::Sent,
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
    let request = match read_campaign_block_request(&body) {
        Ok(req) => req,
        Err(err) => return err.into_response(),
    };

    let (Some(pool), Some(protected), Some(starter), Ok(project_id)) = (
        state.store.pg_pool(),
        state.store.protected_addresses(),
        state.one_step_block_run_starter.as_deref(),
        Uuid::parse_str(&props.normalized_tenant_id().unwrap_or_default()),
    ) else {
        return PlatformError::ServiceUnavailable {
            message: "Blocking a campaign from a case is not configured on this server."
                .to_string(),
            retry_after_secs: None,
        }
        .into_response();
    };

    let service_filter = match event_filter(pool, &props, "SecurityEventItemV1").await {
        Ok(filter) => filter,
        Err(err) => return err.into_response(),
    };

    let service = dashboard_pg_service(pool, &state);
    let deps = OneStepBlockDeps {
        pool,
        service: &service,
        clickhouse: state.store.clickhouse_client(),
        protected: &protected,
        encryption_secret: &state.config.encryption_secret,
        starter,
    };

    match start_campaign_block(&deps, project_id, &request, &props, &service_filter).await {
        Ok(started) => Json(json!({
            "runId": started.run_id.to_string(),
            "needsApproval": started.needs_approval,
            "blocking": started.blocking,
            "leftOut": started.left_out.iter().map(CampaignAddressCheck::to_json).collect::<Vec<_>>(),
        }))
        .into_response(),
        Err(err) => err.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_block_request_validates_every_field_in_nodes_exact_words() {
        let case_id = Uuid::new_v4().to_string();
        let err_of = |body: Value| read_block_request(&body).err().map(|e| e.to_string());
        assert_eq!(
            err_of(json!({})).as_deref(),
            Some("Name the case to block the address from.")
        );
        assert_eq!(
            err_of(json!({ "securityCaseId": "not-a-uuid", "value": "35.205.11.131" })).as_deref(),
            Some("Name the case to block the address from.")
        );
        assert_eq!(
            err_of(json!({ "securityCaseId": case_id, "value": "   " })).as_deref(),
            Some("Name the address to block.")
        );
        assert_eq!(
            err_of(json!({ "securityCaseId": case_id, "value": "a".repeat(101) })).as_deref(),
            Some("Name the address to block.")
        );
        assert_eq!(
            err_of(json!({
                "securityCaseId": case_id,
                "value": "35.205.11.131",
                "blockAction": "Tarpit",
            }))
            .as_deref(),
            Some("Choose Block or Challenge.")
        );
        assert_eq!(
            err_of(json!({
                "securityCaseId": case_id,
                "value": "35.205.11.131",
                "duration": "Forever",
            }))
            .as_deref(),
            Some(
                "Choose how long the block lasts: 1 hour, 24 hours, 7 days, 30 days, or until someone lifts it."
            )
        );

        let parsed = read_block_request(&json!({
            "securityCaseId": case_id,
            "value": " 35.205.11.131 ",
        }));
        assert!(parsed.is_ok());
        if let Ok(req) = parsed {
            assert_eq!(req.value, "35.205.11.131");
            assert_eq!(req.block_action, Action::Block);
            assert_eq!(req.duration, BlockDuration::OneDay);
        }

        let challenge = read_block_request(&json!({
            "securityCaseId": case_id,
            "value": "35.205.11.131",
            "blockAction": "Challenge",
            "duration": "UntilLifted",
        }));
        assert!(challenge.is_ok());
        if let Ok(req) = challenge {
            assert_eq!(req.block_action, Action::Challenge);
            assert_eq!(req.duration, BlockDuration::UntilLifted);
        }
    }
}
