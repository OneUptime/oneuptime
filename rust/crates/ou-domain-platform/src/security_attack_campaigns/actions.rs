//! ClickHouse campaign discovery, address blocking, and network challenge logic.

use super::*;
use crate::caller::RequestHeaders;
use crate::caller_guard::{first_refusal, Envelope};
use crate::security_arrivals::iso;
use crate::security_automatic_response::policy::BlockDuration as PolicyDuration;
use crate::security_automatic_response::repeat_offenders::{
    read_asn_record, read_record as read_repeat_record, suggested_duration, OffenderRecord,
};
use crate::security_automatic_response::signed_in::{
    read_clickhouse_time, SignedInCheck, SignedInManyCheck, SignedInReader, SignedInSource,
    SignedInUser,
};
use crate::security_block_destinations::find_for_project as find_block_destinations;
use crate::security_campaign_containment::{
    CampaignAddressCheck, CampaignAddressStanding, CampaignAddressesCheck, CampaignCheckDeps,
    CampaignSignedInUser, SECURITY_CAMPAIGN_BLOCK_MAX_ADDRESSES,
};
use crate::security_data_hooks::common::{date_of, date_text, object, select, table, text_of};
use crate::security_data_hooks::network_address_block::AddressFamily;
use crate::security_data_hooks::security_block::{
    find_covering_block_row, may_go_past_limits, ACKNOWLEDGES_UNCHECKED_NETWORK_KEY,
};
use crate::security_data_hooks::security_block_rules::{
    already_blocked_message, asn_unchecked_message, check_failed_message, checked_value,
    is_for_destination, is_in_force, largest_prefix, read_indicator, read_value, unheld_message,
    Action, BlockDuration, IndicatorType, IndicatorValue, Reach, NOT_AN_ADDRESS_MESSAGE,
    STATE_ACTIVE,
};
use crate::security_event_scope::push_event_filter;
use crate::security_protected_addresses::describe_protection;
use crate::state::PlatformDomainState;
use crate::PlatformError;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode, READ_TOOK_TOO_LONG,
};
use ou_db_pg::{CreateBy, DbError, InteractionProps, PgRow, PgService};
use ou_model_hooks::js;
use ou_security::log_parsers::scrubbed::USER_HIDDEN_BY_SCRUB_RULE;
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use uuid::Uuid;

// ============================================================================
// ClickHouse & PostgreSQL queries
// ============================================================================

pub(super) fn read_u64(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

pub(super) fn read_trimmed_strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Reads the project's web attack campaigns over `[start_time, end_time]`, worst first, up to
/// `limit + 1` rows (`SecurityEventService.findAttackCampaigns`).
///
/// # Errors
///
/// Returns `PlatformError` on ClickHouse read failure.
pub async fn find_attack_campaigns(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
    limit: usize,
    max_limit: Option<usize>,
    service_filter: &TelemetryServiceFilter,
) -> Result<Vec<AttackCampaign>, PlatformError> {
    let cap = max_limit.unwrap_or(SECURITY_ATTACK_CAMPAIGNS_MAX).clamp(
        SECURITY_ATTACK_CAMPAIGNS_MAX,
        SECURITY_ATTACK_NETWORK_ADDRESSES_MAX,
    );
    let effective_limit = limit.clamp(1, cap);

    let mut stmt = Statement::from_sql(
        "SELECT principalIp AS sourceIp, count() AS requestCount, countIf(requestOutcome = ",
    );
    stmt.push_text_param("Rejected", ParamOptions::plain());
    stmt.push_sql(") AS rejectedCount, countIf(requestOutcome = ");
    stmt.push_text_param("Reached App", ParamOptions::plain());
    stmt.push_sql(") AS reachedAppCount, countIf(requestOutcome = ");
    stmt.push_text_param("Errored", ParamOptions::plain());
    stmt.push_sql(") AS erroredCount, countIf(requestOutcome = ");
    stmt.push_text_param("Reached Database", ParamOptions::plain());
    stmt.push_sql(") AS reachedDatabaseCount, max(multiIf(requestOutcome = ");
    stmt.push_text_param("Reached Database", ParamOptions::plain());
    stmt.push_sql(", 4, requestOutcome = ");
    stmt.push_text_param("Errored", ParamOptions::plain());
    stmt.push_sql(", 3, requestOutcome = ");
    stmt.push_text_param("Reached App", ParamOptions::plain());
    stmt.push_sql(", 2, requestOutcome = ");
    stmt.push_text_param("Rejected", ParamOptions::plain());
    stmt.push_sql(", 1, 0)) AS worstOutcomeRank, max(severityId) AS maxSeverityId, groupUniqArray(5)(attributes[");
    stmt.push_text_param(WEB_ATTACK_KIND_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("]) AS attackKinds, groupUniqArray(3)(attributes[");
    stmt.push_text_param(USER_AGENT_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("]) AS userAgents, uniq(targetResource) AS targetCount, groupUniqArray(3)(substring(targetResource, 1, 300)) AS sampleTargets, min(time) AS firstSeen, max(time) AS lastSeen, countIf(principalIp = '' AND attributes[");
    stmt.push_text_param(CLIENT_ADDRESS_HIDDEN_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("] = ");
    stmt.push_text_param(USER_HIDDEN_BY_SCRUB_RULE, ParamOptions::plain());
    stmt.push_sql(") AS hiddenAddressCount, anyIf(attributes[");
    stmt.push_text_param(CLOUDFLARE_ASN_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("], attributes[");
    stmt.push_text_param(CLOUDFLARE_ASN_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("] != '') AS asn, anyIf(attributes[");
    stmt.push_text_param(CLOUDFLARE_ASN_NAME_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("], attributes[");
    stmt.push_text_param(CLOUDFLARE_ASN_NAME_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("] != '') AS asnName FROM ");
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(start_time),
    );
    stmt.push_sql(" AND time <= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(end_time),
    );
    stmt.push_sql(" AND classUid = ");
    stmt.push_param(ChParamType::Int64, HTTP_ACTIVITY_CLASS_UID.to_string());
    push_event_filter(&mut stmt, service_filter);
    stmt.push_sql(
        " GROUP BY sourceIp ORDER BY worstOutcomeRank DESC, requestCount DESC, sourceIp ASC LIMIT ",
    );
    stmt.push_param(ChParamType::Int64, (effective_limit + 1).to_string());

    let settings = QuerySettings {
        max_execution_time_secs: Some(30),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };

    let rows = clickhouse
        .query_readonly_statement_json_values(&stmt, &settings)
        .await
        .map_err(|err| {
            if err.is_timeout() {
                // Why is for the log: it names where ClickHouse runs.
                tracing::warn!(error = %err, "the read of a campaign's addresses ran out of time");
                PlatformError::Thrown {
                    code: ExceptionCode::QueryTimeoutException,
                    message: READ_TOOK_TOO_LONG.to_string(),
                }
            } else {
                PlatformError::Internal(err.to_string())
            }
        })?;

    Ok(rows
        .iter()
        .map(|row| {
            let asn = read_campaign_asn(row.get("asn"));
            let asn_name = asn.as_ref().and_then(|_| {
                row.get("asnName")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            });
            let hidden = read_u64(row.get("hiddenAddressCount"));
            let worst_outcome = row
                .get("worstOutcome")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| outcome_from_rank(read_u64(row.get("worstOutcomeRank"))))
                .to_string();
            AttackCampaign {
                source_ip: row
                    .get("sourceIp")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                asn,
                asn_name,
                request_count: read_u64(row.get("requestCount")),
                rejected_count: read_u64(row.get("rejectedCount")),
                reached_app_count: read_u64(row.get("reachedAppCount")),
                errored_count: read_u64(row.get("erroredCount")),
                reached_database_count: read_u64(row.get("reachedDatabaseCount")),
                worst_outcome,
                max_severity_id: read_u64(row.get("maxSeverityId")),
                attack_kinds: read_trimmed_strings(row.get("attackKinds")),
                user_agents: read_trimmed_strings(row.get("userAgents")),
                target_count: read_u64(row.get("targetCount")),
                sample_targets: read_trimmed_strings(row.get("sampleTargets")),
                first_seen: read_clickhouse_time(row.get("firstSeen"))
                    .map(iso)
                    .unwrap_or_default(),
                last_seen: read_clickhouse_time(row.get("lastSeen"))
                    .map(iso)
                    .unwrap_or_default(),
                hidden_address_count: (hidden > 0).then_some(hidden),
                block: None,
            }
        })
        .collect())
}

pub(super) async fn read_active_blocks_for_caller(
    state: &PlatformDomainState,
    service: &PgService,
    headers: &RequestHeaders,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Vec<ActiveBlockRow> {
    let no_params = HashMap::new();
    if first_refusal(
        &BLOCKLIST_READ_CHECK,
        Envelope::Thrown,
        state,
        headers,
        &no_params,
        &Value::Null,
    )
    .await
    .is_some()
    {
        return Vec::new();
    }

    let Ok(block_table) = table("SecurityBlock") else {
        return Vec::new();
    };
    let root = InteractionProps::root();
    let found = service
        .find_by(
            block_table,
            object([
                ("projectId", json!(project_id)),
                ("state", json!(STATE_ACTIVE)),
            ]),
            Some(&select(&[
                "_id",
                "value",
                "action",
                "reach",
                "state",
                "expiresAt",
            ])),
            None,
            0,
            BLOCKLIST_READ_LIMIT,
            &root,
            false,
        )
        .await;

    let rows = match found {
        Ok(res) => res.rows,
        Err(error) => {
            tracing::warn!(
                project_id = %project_id,
                %error,
                "SecurityAttackCampaignAPI: could not read project's blocks for its campaigns"
            );
            return Vec::new();
        }
    };

    rows.into_iter()
        .filter_map(|row| {
            let expiry = row
                .get("expiresAt")
                .filter(|v| !js::is_falsy(Some(v)))
                .map(date_of);
            if !is_in_force(text_of(&row, "state"), expiry, now) {
                return None;
            }
            let value = text_of(&row, "value")
                .filter(|s| !s.is_empty())?
                .to_string();
            let action = text_of(&row, "action").unwrap_or("Block").to_string();
            let reach = text_of(&row, "reach").map(str::to_string);
            let expires_at = expiry.flatten().map(iso);
            Some(ActiveBlockRow {
                value,
                action,
                reach,
                expires_at,
            })
        })
        .collect()
}

pub(super) fn to_campaign_signed_in_user(user: &SignedInUser) -> CampaignSignedInUser {
    CampaignSignedInUser {
        name: user.name.clone(),
        source: match user.source {
            SignedInSource::Requests => "Requests",
            SignedInSource::IdentityProvider => "IdentityProvider",
        },
        last_seen_at: user.last_seen_at.map(iso),
    }
}

// ============================================================================
// Block Addresses (POST .../block)
// ============================================================================

/// Blocks a list of campaign addresses in one go, skipping signed-in, protected, and already
/// blocked ones (`SecurityCampaignContainment.blockAddresses`).
///
/// # Errors
///
/// Returns `PlatformError` if the caller is not authorized to create blocks or a database write
/// fails unexpectedly.
#[allow(clippy::too_many_arguments)]
pub async fn block_addresses(
    deps: &CampaignCheckDeps<'_>,
    project_id: Uuid,
    values: &[String],
    action: Action,
    duration: BlockDuration,
    reason: Option<&str>,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<CampaignAddressesCheck, PlatformError> {
    let values = &values[..values.len().min(SECURITY_CAMPAIGN_BLOCK_MAX_ADDRESSES)];
    let since = now - Duration::days(SIGNED_IN_LOOKBACK_DAYS);
    let signed_in = match deps.clickhouse {
        Some(clickhouse) => {
            let reader = SignedInReader {
                pool: deps.pool,
                clickhouse,
                encryption_secret: deps.encryption_secret,
            };
            let pairs: Vec<(String, DateTime<Utc>)> =
                values.iter().map(|v| (v.clone(), since)).collect();
            reader.check_many(project_id, &pairs, now).await
        }
        None => SignedInManyCheck::CannotTell(
            "Security event storage is not reachable from this server.".to_string(),
        ),
    };

    let project_str = project_id.to_string();
    let may_past_limits = may_go_past_limits(props, &project_str);
    let block_table = table("SecurityBlock").map_err(thrown_db_error)?;
    let mut addresses = Vec::with_capacity(values.len());

    for typed in values {
        let raw_read = read_indicator(js::trim(typed));
        let Some(read) = raw_read
            .as_ref()
            .filter(|r| r.indicator_type == IndicatorType::IpAddress)
        else {
            addresses.push(CampaignAddressCheck {
                typed: typed.clone(),
                value: raw_read.map(|r| r.value),
                standing: CampaignAddressStanding::Refused,
                covered_by: None,
                protection: None,
                users: None,
                problem: Some(NOT_AN_ADDRESS_MESSAGE.to_string()),
                request_count: None,
                shared_target_count: None,
            });
            continue;
        };

        if let SignedInManyCheck::SignedIn(by_address) = &signed_in {
            if let Some(users) = by_address.get(&read.value).filter(|u| !u.is_empty()) {
                let first_name = &users[0].name;
                addresses.push(CampaignAddressCheck {
                    typed: typed.clone(),
                    value: Some(read.value.clone()),
                    standing: CampaignAddressStanding::SignedIn,
                    covered_by: None,
                    protection: None,
                    users: Some(users.iter().map(to_campaign_signed_in_user).collect()),
                    problem: Some(format!(
                        "{first_name} signed in from {} in the last 30 days, so OneUptime left it out.",
                        read.value
                    )),
                    request_count: None,
                    shared_target_count: None,
                });
                continue;
            }
        }

        if let Err(problem) = checked_value(Some(&read.value), may_past_limits) {
            addresses.push(CampaignAddressCheck {
                typed: typed.clone(),
                value: Some(read.value.clone()),
                standing: CampaignAddressStanding::Refused,
                covered_by: None,
                protection: None,
                users: None,
                problem: Some(problem),
                request_count: None,
                shared_target_count: None,
            });
            continue;
        }

        if let Some(row) =
            find_covering_block_row(deps.service, &project_str, read, Reach::Edge, now)
                .await
                .map_err(thrown_db_error)?
        {
            let by = text_of(&row, "value")
                .filter(|v| !v.is_empty())
                .unwrap_or(&read.value)
                .to_string();
            let message = already_blocked_message(&read.value, &by);
            addresses.push(CampaignAddressCheck {
                typed: typed.clone(),
                value: Some(read.value.clone()),
                standing: CampaignAddressStanding::AlreadyBlocked,
                covered_by: Some(by),
                protection: None,
                users: None,
                problem: Some(message),
                request_count: None,
                shared_target_count: None,
            });
            continue;
        }

        let protection_check = match read.block.as_ref() {
            Some(block) => deps.protected.find_protection(project_id, block).await,
            None => {
                deps.protected
                    .find_indicator_protection(project_id, read)
                    .await
            }
        };
        if let Some(found) = protection_check.protection {
            let seen = found.as_seen_by(props);
            let problem = describe_protection(&read.value, &seen);
            addresses.push(CampaignAddressCheck {
                typed: typed.clone(),
                value: Some(read.value.clone()),
                standing: CampaignAddressStanding::Protected,
                covered_by: None,
                protection: Some(seen),
                users: None,
                problem: Some(problem),
                request_count: None,
                shared_target_count: None,
            });
            continue;
        }
        if !protection_check.unread_sources.is_empty() {
            addresses.push(CampaignAddressCheck {
                typed: typed.clone(),
                value: Some(read.value.clone()),
                standing: CampaignAddressStanding::CannotTell,
                covered_by: None,
                protection: None,
                users: None,
                problem: Some(check_failed_message(&read.value)),
                request_count: None,
                shared_target_count: None,
            });
            continue;
        }

        let mut data = Map::new();
        data.insert("projectId".to_string(), json!(project_id));
        data.insert("value".to_string(), json!(read.value));
        data.insert("action".to_string(), json!(action.as_str()));
        data.insert("reach".to_string(), json!(Reach::Edge.as_str()));
        if let Some(expires_at) = duration.expiry_from(now) {
            data.insert("expiresAt".to_string(), json!(date_text(expires_at)));
        }
        if let Some(reason_text) = reason {
            data.insert("reason".to_string(), json!(reason_text));
        }

        let create_by = CreateBy::new(data, props.clone());
        match deps.service.create_with(block_table, create_by).await {
            Ok(created) => {
                let value = text_of(&created.record, "value")
                    .filter(|v| !v.is_empty())
                    .unwrap_or(&read.value)
                    .to_string();
                addresses.push(CampaignAddressCheck {
                    typed: typed.clone(),
                    value: Some(value),
                    standing: CampaignAddressStanding::Blocked,
                    covered_by: None,
                    protection: None,
                    users: None,
                    problem: None,
                    request_count: None,
                    shared_target_count: None,
                });
            }
            Err(error) => {
                // Concurrent block race: re-check covering block before treating as an error.
                if let Ok(Some(covering)) =
                    find_covering_block_row(deps.service, &project_str, read, Reach::Edge, now)
                        .await
                {
                    let by = text_of(&covering, "value")
                        .filter(|v| !v.is_empty())
                        .unwrap_or(&read.value)
                        .to_string();
                    let message = already_blocked_message(&read.value, &by);
                    addresses.push(CampaignAddressCheck {
                        typed: typed.clone(),
                        value: Some(read.value.clone()),
                        standing: CampaignAddressStanding::AlreadyBlocked,
                        covered_by: Some(by),
                        protection: None,
                        users: None,
                        problem: Some(message),
                        request_count: None,
                        shared_target_count: None,
                    });
                    continue;
                }
                match error {
                    DbError::BadData(message) => {
                        let standing = if message == check_failed_message(&read.value) {
                            CampaignAddressStanding::CannotTell
                        } else {
                            CampaignAddressStanding::Refused
                        };
                        addresses.push(CampaignAddressCheck {
                            typed: typed.clone(),
                            value: Some(read.value.clone()),
                            standing,
                            covered_by: None,
                            protection: None,
                            users: None,
                            problem: Some(message),
                            request_count: None,
                            shared_target_count: None,
                        });
                    }
                    other => return Err(thrown_db_error(other)),
                }
            }
        }
    }

    let signed_in_unknown_reason = match signed_in {
        SignedInManyCheck::CannotTell(reason) => Some(reason),
        SignedInManyCheck::SignedIn(_) => None,
    };

    Ok(CampaignAddressesCheck {
        addresses,
        signed_in_unknown_reason,
    })
}

// ============================================================================
// Challenge This Network (POST .../network-check & .../network-challenge)
// ============================================================================

pub(super) async fn find_network_holders(
    service: &PgService,
    project_id: Uuid,
    read: &IndicatorValue,
) -> Vec<String> {
    let found = find_block_destinations(service, project_id).await;
    let mut names: Vec<String> = Vec::new();
    for destination in &found.destinations {
        if !is_for_destination(
            destination.enforces_on_every_machine,
            Some(read.indicator_type.as_str()),
            Some(Reach::Edge.as_str()),
        ) || !destination.supports(read.indicator_type, Action::Challenge, &read.value)
        {
            continue;
        }
        let name = destination.name.trim();
        if !name.is_empty() && !names.iter().any(|existing| existing == name) {
            names.push(name.to_string());
        }
    }
    names
}

pub(super) async fn read_network_repeat(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    read: &IndicatorValue,
    now: DateTime<Utc>,
) -> Option<OffenderRecord> {
    let result = if read.indicator_type == IndicatorType::Asn {
        read_asn_record(pool, project_id, &read.value, now).await
    } else {
        read_repeat_record(pool, project_id, &read.value, now, &[]).await
    };
    result.ok()
}

pub(super) async fn read_asn_addresses(
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    asn: &str,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
    service_filter: &TelemetryServiceFilter,
) -> Result<Vec<String>, PlatformError> {
    let Some(clickhouse) = clickhouse else {
        return Ok(Vec::new());
    };
    let campaigns = find_attack_campaigns(
        clickhouse,
        project_id,
        start_time,
        end_time,
        SECURITY_ATTACK_NETWORK_ADDRESSES_MAX,
        Some(SECURITY_ATTACK_NETWORK_ADDRESSES_MAX),
        service_filter,
    )
    .await?;
    let mut addresses = Vec::new();
    for campaign in campaigns {
        if campaign.asn.as_deref() != Some(asn) {
            continue;
        }
        if let Some(addr) = read_value(&campaign.source_ip).map(|r| r.value) {
            if !addresses.iter().any(|existing| existing == &addr) {
                addresses.push(addr);
            }
        }
    }
    Ok(addresses)
}

pub(super) fn is_wider_than_largest_range(family: AddressFamily, prefix_length: u32) -> bool {
    prefix_length < largest_prefix(family)
}

/// Checks whether a network (CIDR range or ASN) may be challenged
/// (`SecurityCampaignContainment.checkNetwork`).
///
/// # Errors
///
/// Returns `PlatformError` if reading covering blocks or ASN campaign addresses fails.
#[allow(clippy::too_many_arguments)]
pub async fn check_network(
    deps: &CampaignCheckDeps<'_>,
    project_id: Uuid,
    raw_value: &str,
    props: &InteractionProps,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
    service_filter: &TelemetryServiceFilter,
    now: DateTime<Utc>,
) -> Result<NetworkChallengeCheck, PlatformError> {
    let project_str = project_id.to_string();
    let is_admin = may_go_past_limits(props, &project_str);
    let read = read_indicator(js::trim(raw_value));
    let kind = if read
        .as_ref()
        .is_some_and(|r| r.indicator_type == IndicatorType::Asn)
    {
        "Asn"
    } else {
        "Range"
    };

    let fallback_value = read
        .as_ref()
        .map_or_else(|| js::trim(raw_value).to_string(), |r| r.value.clone());
    let base = |standing, problem| NetworkChallengeCheck {
        value: fallback_value.clone(),
        kind,
        standing,
        holders: Vec::new(),
        is_admin,
        covered_by: None,
        protection: None,
        users: None,
        unchecked_reason: None,
        unchecked_reason_text: None,
        seen_address_count: None,
        repeat: None,
        suggested_duration: PolicyDuration::OneDay.as_str(),
        problem,
    };

    let Some(read) = read.filter(|r| {
        matches!(
            r.indicator_type,
            IndicatorType::IpRange | IndicatorType::Asn
        )
    }) else {
        return Ok(base(
            NetworkChallengeStanding::Refused,
            Some(INVALID_NETWORK_MESSAGE.to_string()),
        ));
    };

    if let Err(too_wide) = checked_value(Some(&read.value), true) {
        return Ok(base(NetworkChallengeStanding::Refused, Some(too_wide)));
    }

    let (holders, repeat, covered_res) = tokio::join!(
        find_network_holders(deps.service, project_id, &read),
        read_network_repeat(deps.pool, project_id, &read, now),
        find_covering_block_row(deps.service, &project_str, &read, Reach::Edge, now),
    );
    let covered_by = covered_res.map_err(thrown_db_error)?;
    let suggested = repeat
        .as_ref()
        .map_or(PolicyDuration::OneDay, |r| {
            suggested_duration(r.offence_count)
        })
        .as_str();

    let mut check = NetworkChallengeCheck {
        value: read.value.clone(),
        kind,
        standing: NetworkChallengeStanding::Challengeable,
        holders,
        is_admin,
        covered_by: None,
        protection: None,
        users: None,
        unchecked_reason: None,
        unchecked_reason_text: None,
        seen_address_count: None,
        repeat,
        suggested_duration: suggested,
        problem: None,
    };

    if check.holders.is_empty() {
        check.standing = NetworkChallengeStanding::NotHeld;
        check.problem = Some(
            unheld_message(read.indicator_type, Action::Challenge, Reach::Edge)
                .unwrap_or(
                    "Nothing you have connected challenges a network. Turn on Block Addresses on your Cloudflare connection.",
                )
                .to_string(),
        );
        return Ok(check);
    }

    if let Some(row) = covered_by {
        let block = block_row_to_campaign_block(&row, &read.value);
        let msg = already_blocked_message(&read.value, &block.value);
        check.standing = NetworkChallengeStanding::AlreadyCovered;
        check.covered_by = Some(block);
        check.problem = Some(msg);
        return Ok(check);
    }

    if let Some(block) = read.block.as_ref() {
        let protection = deps.protected.find_protection(project_id, block).await;
        if let Some(found) = protection.protection {
            let seen = found.as_seen_by(props);
            let msg = describe_protection(&read.value, &seen);
            check.standing = NetworkChallengeStanding::Protected;
            check.protection = Some(seen);
            check.problem = Some(msg);
            return Ok(check);
        }
        if !protection.unread_sources.is_empty() {
            check.standing = NetworkChallengeStanding::Refused;
            check.problem = Some(check_failed_message(&read.value));
            return Ok(check);
        }

        let since = now - Duration::days(SIGNED_IN_LOOKBACK_DAYS);
        let signed_in = match deps.clickhouse {
            Some(clickhouse) => {
                let reader = SignedInReader {
                    pool: deps.pool,
                    clickhouse,
                    encryption_secret: deps.encryption_secret,
                };
                reader.check(project_id, &read.value, now, since).await
            }
            None => SignedInCheck::CannotTell(
                "Security event storage is not reachable from this server.".to_string(),
            ),
        };

        if let SignedInCheck::SignedIn(users) = &signed_in {
            if let Some(first) = users.first() {
                check.standing = NetworkChallengeStanding::SignedIn;
                check.users = Some(users.iter().map(to_campaign_signed_in_user).collect());
                check.problem = Some(format!(
                    "{} signed in from {} in the last 30 days, so OneUptime will not challenge it.",
                    first.name, read.value
                ));
                return Ok(check);
            }
        }

        if !is_admin && is_wider_than_largest_range(block.family, block.prefix_length) {
            check.standing = NetworkChallengeStanding::NeedsSecurityAdmin;
            check.problem = checked_value(Some(&read.value), false).err();
            return Ok(check);
        }

        if let SignedInCheck::CannotTell(reason) = signed_in {
            check.standing = NetworkChallengeStanding::Unchecked;
            check.unchecked_reason = Some("SignedInCheck");
            check.unchecked_reason_text = Some(reason.clone());
            check.problem = Some(reason);
            return Ok(check);
        }

        check.standing = NetworkChallengeStanding::Challengeable;
        return Ok(check);
    }

    // ASN network.
    let seen = read_asn_addresses(
        deps.clickhouse,
        project_id,
        &read.value,
        start_time,
        end_time,
        service_filter,
    )
    .await?;
    check.seen_address_count = Some(seen.len());

    let signed_in = if seen.is_empty() {
        SignedInManyCheck::SignedIn(std::collections::BTreeMap::new())
    } else {
        match deps.clickhouse {
            Some(clickhouse) => {
                let since = now - Duration::days(SIGNED_IN_LOOKBACK_DAYS);
                let reader = SignedInReader {
                    pool: deps.pool,
                    clickhouse,
                    encryption_secret: deps.encryption_secret,
                };
                let pairs: Vec<(String, DateTime<Utc>)> =
                    seen.iter().map(|v| (v.clone(), since)).collect();
                reader.check_many(project_id, &pairs, now).await
            }
            None => SignedInManyCheck::CannotTell(
                "Security event storage is not reachable from this server.".to_string(),
            ),
        }
    };

    if let SignedInManyCheck::SignedIn(by_address) = &signed_in {
        let users: Vec<&SignedInUser> = by_address.values().flatten().collect();
        if let Some(first) = users.first() {
            check.standing = NetworkChallengeStanding::SignedIn;
            check.users = Some(
                users
                    .iter()
                    .map(|u| to_campaign_signed_in_user(u))
                    .collect(),
            );
            check.problem = Some(format!(
                "{} signed in from {} in the last 30 days, so OneUptime will not challenge it.",
                first.name, read.value
            ));
            return Ok(check);
        }
    }

    if !is_admin {
        check.standing = NetworkChallengeStanding::NeedsSecurityAdmin;
        check.problem = checked_value(Some(&read.value), false).err();
        return Ok(check);
    }

    check.standing = NetworkChallengeStanding::Unchecked;
    check.unchecked_reason = Some("Asn");
    if let SignedInManyCheck::CannotTell(reason) = signed_in {
        check.unchecked_reason_text = Some(reason);
    }
    check.problem = Some(asn_unchecked_message(&read.value));
    Ok(check)
}

/// Challenges a network through the Blocklist after re-checking it
/// (`SecurityCampaignContainment.challengeNetwork`).
///
/// # Errors
///
/// Returns `BadDataException` when the network cannot be challenged or an unchecked network lacks
/// explicit acknowledgement, or maps underlying database errors.
#[allow(clippy::too_many_arguments)]
pub async fn challenge_network(
    deps: &CampaignCheckDeps<'_>,
    project_id: Uuid,
    raw_value: &str,
    duration: BlockDuration,
    reason: Option<&str>,
    acknowledges_unchecked: bool,
    props: &InteractionProps,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
    service_filter: &TelemetryServiceFilter,
    now: DateTime<Utc>,
) -> Result<(NetworkChallengeCheck, PgRow), PlatformError> {
    let check = check_network(
        deps,
        project_id,
        raw_value,
        props,
        start_time,
        end_time,
        service_filter,
        now,
    )
    .await?;

    if !check.may_be_challenged() {
        let message = if check.standing == NetworkChallengeStanding::Unchecked {
            format!(
                "{} Only a Security Admin, a Project Admin or a Project Owner can challenge it anyway.",
                check.problem.as_deref().unwrap_or("")
            )
            .trim()
            .to_string()
        } else {
            check
                .problem
                .clone()
                .unwrap_or_else(|| format!("{} cannot be challenged.", check.value))
        };
        return Err(bad_data(message));
    }

    if check.standing == NetworkChallengeStanding::Unchecked && !acknowledges_unchecked {
        let message = format!(
            "{} Confirm that you know this to challenge it anyway.",
            check.problem.as_deref().unwrap_or("")
        )
        .trim()
        .to_string();
        return Err(bad_data(message));
    }

    let block_table = table("SecurityBlock").map_err(thrown_db_error)?;
    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(project_id));
    data.insert("value".to_string(), json!(check.value));
    data.insert("action".to_string(), json!(Action::Challenge.as_str()));
    data.insert("reach".to_string(), json!(Reach::Edge.as_str()));
    if let Some(expires_at) = duration.expiry_from(now) {
        data.insert("expiresAt".to_string(), json!(date_text(expires_at)));
    }
    if let Some(reason_text) = reason {
        data.insert("reason".to_string(), json!(reason_text));
    }

    let mut create_by = CreateBy::new(data, props.clone());
    if check.standing == NetworkChallengeStanding::Unchecked && acknowledges_unchecked {
        create_by
            .misc_data_props
            .insert(ACKNOWLEDGES_UNCHECKED_NETWORK_KEY.to_string(), json!(true));
    }

    let project_str = project_id.to_string();
    match deps.service.create_with(block_table, create_by).await {
        Ok(created) => Ok((check, created.record)),
        Err(error) => {
            if let Some(read) = read_indicator(&check.value) {
                if let Ok(Some(covering)) =
                    find_covering_block_row(deps.service, &project_str, &read, Reach::Edge, now)
                        .await
                {
                    let by = text_of(&covering, "value")
                        .filter(|v| !v.is_empty())
                        .unwrap_or(&check.value);
                    return Err(bad_data(already_blocked_message(&check.value, by)));
                }
            }
            Err(thrown_db_error(error))
        }
    }
}
