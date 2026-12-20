//! Blocklist enforcement, Cloudflare stopped requests, AWS WAF sampled requests, and every-machine
//! indicator block evidence readers (`AddressBlocks.ts`, `BlocklistAddressBlocks.ts`,
//! `CloudflareStoppedRequests.ts`, `AwsWafBlockedRequests.ts`, `IndicatorBlocks.ts`).

use crate::security_case_step_checks::evidence::address_requests::get_address_request_spellings;
use crate::security_case_step_checks::types::{
    plain_sentence, sentence, words, AddressBlockEvidence, EvidenceReadError, IndicatorBlock,
    IndicatorBlockDestination, IndicatorBlockNotHolding, IndicatorBlockReading, ResponseLink,
    SecurityCaseStepCheckSentence, SentenceExtras,
};
use crate::security_cloud_waf::aws::AwsWafBlocklistGroup;
use crate::security_cloud_waf::service::{
    does_waf_blocklist_add_rule, is_waf_blocklist_on, load_connection, load_project_cloud_wafs,
    CloudWafContext,
};
use crate::security_cloud_waf::types::{
    parse_aws_waf_arn, AwsWafArn, AwsWafRuleNames, AwsWafScope, CloudWafStatus,
};
use crate::security_data_hooks::network_address_block;
use crate::security_data_hooks::security_block_rules::{
    read_value as read_security_block_value, value_key as security_block_value_key, Action,
    IndicatorType,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, QuerySettings, Statement,
    TimeoutOverflowMode,
};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_security::edge_action::{EdgeAction, EDGE_ACTION_ATTRIBUTE, EDGE_SAMPLE_INTERVAL_ATTRIBUTE};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// Confirmation freshness window (10 minutes; `SECURITY_BLOCK_CONFIRMATION_MAX_AGE_IN_MS`).
pub const CONFIRMATION_MAX_AGE_MINUTES: i64 = 10;
/// AWS WAF sampled request retention window (3 hours; `AWS_WAF_SAMPLE_WINDOW_IN_MS`).
pub const AWS_WAF_SAMPLE_WINDOW_HOURS: i64 = 3;

const EVERY_MACHINE_PROVIDERS: &[&str] = &["MicrosoftDefender", "CrowdStrike"];
const CLOUDFLARE_VENDOR_NAME: &str = "Cloudflare";
const CLOUDFLARE_RULE_REF_ATTR: &str = "cloudflare.rule.ref";
const CLOUDFLARE_RULE_ID_ATTR: &str = "cloudflare.rule.id";
const SECURITY_CONNECTION_READ_TIMEOUT_SECS: u32 = 15;

fn cloudflare_rule_ref(action: Action) -> &'static str {
    match action {
        Action::Challenge => "oneuptime_blocklist_challenge",
        Action::Block | Action::BlockAndQuarantine => "oneuptime_blocklist_block",
    }
}

/// JS `encodeURIComponent` unreserved set: `A-Z a-z 0-9 - _ . ! ~ * ' ( )`.
const JS_ENCODE_URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// AWS WAF console URL for a web ACL (`getAwsWafConsoleUrl`).
pub fn get_aws_waf_console_url(web_acl: &AwsWafArn) -> String {
    let region = if web_acl.scope == AwsWafScope::CloudFront {
        "global"
    } else {
        web_acl.region.as_str()
    };
    let name_enc = utf8_percent_encode(&web_acl.name, JS_ENCODE_URI_COMPONENT);
    let id_enc = utf8_percent_encode(&web_acl.id, JS_ENCODE_URI_COMPONENT);
    let region_enc = utf8_percent_encode(region, JS_ENCODE_URI_COMPONENT);
    format!(
        "https://console.aws.amazon.com/wafv2/homev2/web-acl/{name_enc}/{id_enc}/overview?region={region_enc}"
    )
}

/// Loads effective destination confirmations (`SecurityBlockDestinationConfirmation` merge; #12499).
async fn load_destination_confirmations(
    pool: &PgPool,
    enforcement_ids: &[Uuid],
) -> Result<HashMap<Uuid, DateTime<Utc>>, sqlx::Error> {
    if enforcement_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "enforcement"."_id", "confirmation"."confirmedAt"
           FROM "SecurityBlockEnforcement" AS "enforcement"
           INNER JOIN "SecurityBlockDestinationConfirmation" AS "confirmation"
             ON "confirmation"."projectId" = "enforcement"."projectId"
             AND "confirmation"."destinationKey" = "enforcement"."destinationKey"
           WHERE "enforcement"."_id" = ANY($1)
             AND "enforcement"."state" = 'Applied'
             AND "enforcement"."lastConfirmedAt" IS NOT NULL
             AND "confirmation"."confirmedAt" IS NOT NULL"#,
    )
    .bind(enforcement_ids)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

fn effective_confirmed_at(
    state: &str,
    own: Option<DateTime<Utc>>,
    dest: Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    if state != "Applied" {
        return own;
    }
    match (own, dest) {
        (Some(o), Some(d)) => Some(o.max(d)),
        (o, _) => o,
    }
}

fn is_enforcement_holding(
    state: &str,
    confirmed_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> bool {
    state == "Applied"
        && confirmed_at
            .is_some_and(|at| (now - at) <= Duration::minutes(CONFIRMATION_MAX_AGE_MINUTES))
}

fn is_block_in_force(state: &str, expires_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    state == "Active" && expires_at.is_none_or(|exp| exp > now)
}

async fn read_cloudflare_stopped_facts(
    ch: &ClickHouseClient,
    project_id: Uuid,
    address: &str,
    action: Action,
    access_rule_id: Option<&str>,
    applied_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Vec<SecurityCaseStepCheckSentence> {
    let db = ch.database();
    let mut stmt = Statement::new();
    stmt.push_sql("SELECT sum(greatest(toUInt64(1), toUInt64OrZero(attributes[");
    stmt.push_param(ChParamType::String, EDGE_SAMPLE_INTERVAL_ATTRIBUTE);
    stmt.push_sql("]))) AS requests, max(toUInt64OrZero(attributes[");
    stmt.push_param(ChParamType::String, EDGE_SAMPLE_INTERVAL_ATTRIBUTE);
    stmt.push_sql(&format!(
        "])) AS maxSampleInterval FROM {db}.SecurityEventItemV1 WHERE projectId = "
    ));
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(applied_at),
    );
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
    let spellings = get_address_request_spellings(address);
    stmt.push_sql(" AND principalIp IN ");
    stmt.push_hex_set_param(&spellings);
    stmt.push_sql(" AND vendorName = ");
    stmt.push_param(ChParamType::String, CLOUDFLARE_VENDOR_NAME);
    let edge_actions = vec![
        EdgeAction::Blocked.as_str().to_string(),
        EdgeAction::Challenged.as_str().to_string(),
    ];
    stmt.push_sql(" AND attributes[");
    stmt.push_param(ChParamType::String, EDGE_ACTION_ATTRIBUTE);
    stmt.push_sql("] IN (");
    stmt.push_text_in_list(&edge_actions, false);
    stmt.push_sql(") AND (attributes[");
    stmt.push_param(ChParamType::String, CLOUDFLARE_RULE_REF_ATTR);
    stmt.push_sql("] = ");
    stmt.push_param(ChParamType::String, cloudflare_rule_ref(action));
    if let Some(rule_id) = access_rule_id.filter(|s| !s.is_empty()) {
        stmt.push_sql(" OR attributes[");
        stmt.push_param(ChParamType::String, CLOUDFLARE_RULE_ID_ATTR);
        stmt.push_sql("] = ");
        stmt.push_param(ChParamType::String, rule_id);
    }
    stmt.push_sql(")");

    let settings = QuerySettings {
        max_execution_time_secs: Some(SECURITY_CONNECTION_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = match ch
        .query_statement_rows::<Map<String, Value>>(&stmt, &settings)
        .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                project_id = %project_id,
                address,
                error = %err,
                "CloudflareStoppedRequests: could not count Cloudflare stopped requests"
            );
            return Vec::new();
        }
    };
    let Some(row) = rows.first() else {
        return Vec::new();
    };
    let num = |k: &str| -> i64 {
        match row.get(k) {
            Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
            Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
            _ => 0,
        }
    };
    let requests = num("requests");
    if requests <= 0 {
        return Vec::new();
    }
    let is_estimate = num("maxSampleInterval") > 1;
    let tmpl = match (action == Action::Challenge, is_estimate) {
        (true, true) => words::CHECK_BLOCK_CLOUDFLARE_CHALLENGED_ABOUT,
        (true, false) => words::CHECK_BLOCK_CLOUDFLARE_CHALLENGED,
        (false, true) => words::CHECK_BLOCK_CLOUDFLARE_STOPPED_ABOUT,
        (false, false) => words::CHECK_BLOCK_CLOUDFLARE_STOPPED,
    };
    vec![sentence(
        tmpl,
        [("address", address)],
        SentenceExtras {
            count: Some(requests),
            times: BTreeMap::from([("time".to_string(), Some(applied_at))]),
            ..SentenceExtras::default()
        },
    )]
}

struct BlockRow {
    id: Uuid,
    value: String,
    action: Action,
    created_at: DateTime<Utc>,
}

struct EnforcementRow {
    id: Uuid,
    security_block_id: Uuid,
    destination_name: String,
    provider: String,
    state: String,
    applied_at: Option<DateTime<Utc>>,
    last_confirmed_at: Option<DateTime<Utc>>,
    provider_ref: Option<String>,
    error: Option<String>,
}

/// Reads blocklist and AWS WAF sampled-request evidence for `address` (`AddressBlocks.read`).
#[allow(clippy::too_many_arguments)]
pub async fn read_address_blocks(
    pool: &PgPool,
    ch: Option<&ClickHouseClient>,
    clouds: Option<&Arc<Clouds>>,
    encryption_secret: Option<&str>,
    previous_encryption_secret: Option<&str>,
    project_id: Uuid,
    address: &str,
    now: DateTime<Utc>,
) -> Result<Vec<AddressBlockEvidence>, EvidenceReadError> {
    let Some(parsed_addr) = read_security_block_value(address) else {
        return Ok(Vec::new());
    };
    let Some(addr_block) = parsed_addr.block else {
        return Ok(Vec::new());
    };

    // 1. Blocklist source (`SecurityBlocklistAddressBlockSource`)
    let rows = sqlx::query(
        r#"SELECT "_id", "value", "action", "state", "expiresAt", "createdAt"
           FROM "SecurityBlock"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "state" = 'Active'
             AND ("value" = $2 OR "indicatorType" = 'IpRange')
           LIMIT 500"#,
    )
    .bind(project_id)
    .bind(&parsed_addr.value)
    .fetch_all(pool)
    .await
    .map_err(|e| EvidenceReadError::Failed(e.to_string()))?;

    let mut holding_blocks: Vec<BlockRow> = Vec::new();
    for r in rows {
        let id: Uuid = r.try_get("_id").unwrap_or_default();
        let value: String = r
            .try_get::<Option<String>, _>("value")
            .ok()
            .flatten()
            .unwrap_or_default();
        let state: String = r
            .try_get::<Option<String>, _>("state")
            .ok()
            .flatten()
            .unwrap_or_default();
        let expires_at: Option<DateTime<Utc>> = r.try_get("expiresAt").ok().flatten();
        let created_at: DateTime<Utc> = r
            .try_get::<Option<DateTime<Utc>>, _>("createdAt")
            .ok()
            .flatten()
            .unwrap_or(now);
        let action_str: Option<String> = r.try_get("action").ok().flatten();
        let action = action_str
            .as_deref()
            .and_then(Action::from_name)
            .unwrap_or(Action::Block);

        if !is_block_in_force(&state, expires_at, now) {
            continue;
        }
        let Some(block_val) = read_security_block_value(&value) else {
            continue;
        };
        let holds = block_val.value == parsed_addr.value
            || block_val
                .block
                .is_some_and(|b| network_address_block::contains_block(&b, &addr_block));
        if holds {
            holding_blocks.push(BlockRow {
                id,
                value,
                action,
                created_at,
            });
        }
    }

    let mut evidence: Vec<AddressBlockEvidence> = Vec::new();

    if !holding_blocks.is_empty() {
        let block_ids: Vec<Uuid> = holding_blocks.iter().map(|b| b.id).collect();
        let enf_rows = sqlx::query(
            r#"SELECT "_id", "securityBlockId", "destinationName", "provider", "state",
                      "appliedAt", "lastConfirmedAt", "providerRef", "error"
               FROM "SecurityBlockEnforcement"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "securityBlockId" = ANY($2)
               LIMIT 2000"#,
        )
        .bind(project_id)
        .bind(&block_ids)
        .fetch_all(pool)
        .await
        .map_err(|e| EvidenceReadError::Failed(e.to_string()))?;

        let enforcements: Vec<EnforcementRow> = enf_rows
            .into_iter()
            .map(|r| EnforcementRow {
                id: r.try_get("_id").unwrap_or_default(),
                security_block_id: r.try_get("securityBlockId").unwrap_or_default(),
                destination_name: r
                    .try_get::<Option<String>, _>("destinationName")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                provider: r
                    .try_get::<Option<String>, _>("provider")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                state: r
                    .try_get::<Option<String>, _>("state")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                applied_at: r.try_get("appliedAt").ok().flatten(),
                last_confirmed_at: r.try_get("lastConfirmedAt").ok().flatten(),
                provider_ref: r.try_get("providerRef").ok().flatten(),
                error: r.try_get("error").ok().flatten(),
            })
            .collect();

        let enf_ids: Vec<Uuid> = enforcements.iter().map(|e| e.id).collect();
        let confirmations = load_destination_confirmations(pool, &enf_ids)
            .await
            .map_err(|e| EvidenceReadError::Failed(e.to_string()))?;

        for block in &holding_blocks {
            let of_block: Vec<&EnforcementRow> = enforcements
                .iter()
                .filter(|e| {
                    e.security_block_id == block.id
                        && !EVERY_MACHINE_PROVIDERS.contains(&e.provider.as_str())
                })
                .collect();
            let mut held_count = 0usize;
            for row in &of_block {
                let confirmed = effective_confirmed_at(
                    &row.state,
                    row.last_confirmed_at,
                    confirmations.get(&row.id).copied(),
                );
                if !is_enforcement_holding(&row.state, confirmed, now) {
                    continue;
                }
                held_count += 1;
                let dest = row.destination_name.trim().to_string();
                let applied_at = row.applied_at.or(confirmed).unwrap_or(block.created_at);
                let confirmed_at = confirmed.unwrap_or(applied_at);
                let read_block = read_security_block_value(&block.value);
                let is_range = read_block
                    .as_ref()
                    .is_some_and(|b| b.indicator_type == IndicatorType::IpRange);
                let is_challenge = block.action == Action::Challenge;
                let tmpl = match (is_range, is_challenge) {
                    (true, true) => words::CHECK_BLOCK_RANGE_CHALLENGED_AT,
                    (true, false) => words::CHECK_BLOCK_RANGE_ENFORCED_AT,
                    (false, true) => words::CHECK_BLOCK_CHALLENGED_AT,
                    (false, false) => words::CHECK_BLOCK_ENFORCED_AT,
                };
                let mut vals = vec![
                    ("address", address.to_string()),
                    ("destination", dest.clone()),
                ];
                if is_range {
                    if let Some(ref rb) = read_block {
                        vals.push(("range", rb.value.clone()));
                    }
                }
                let block_link_val = read_block
                    .as_ref()
                    .map(|b| b.value.clone())
                    .unwrap_or_else(|| address.to_string());
                let facts = if row.provider == "Cloudflare" {
                    if let Some(ch_client) = ch {
                        read_cloudflare_stopped_facts(
                            ch_client,
                            project_id,
                            address,
                            block.action,
                            row.provider_ref.as_deref(),
                            applied_at,
                            now,
                        )
                        .await
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                };
                evidence.push(AddressBlockEvidence {
                    destination: dest,
                    applied_at,
                    sentence: sentence(
                        tmpl,
                        vals,
                        SentenceExtras {
                            times: BTreeMap::from([
                                ("since".to_string(), Some(applied_at)),
                                ("confirmed".to_string(), Some(confirmed_at)),
                            ]),
                            ..SentenceExtras::default()
                        },
                    ),
                    link: Some(ResponseLink::OpenBlocklist {
                        value: block_link_val,
                    }),
                    facts,
                    is_not_enforced: false,
                    is_applying: false,
                });
            }

            if held_count == 0 {
                let display_val = if !block.value.is_empty() {
                    block.value.clone()
                } else {
                    address.to_string()
                };
                let is_applying = of_block
                    .iter()
                    .any(|r| r.state == "Pending" || r.state == "Applied");
                evidence.push(AddressBlockEvidence {
                    destination: String::new(),
                    applied_at: block.created_at,
                    sentence: plain_sentence(
                        words::CHECK_BLOCK_NOT_ENFORCED,
                        [("value", display_val.as_str())],
                    ),
                    link: Some(ResponseLink::OpenBlocklist { value: display_val }),
                    facts: Vec::new(),
                    is_not_enforced: true,
                    is_applying,
                });
            }
        }
    }

    // 2. AWS WAF sampled requests (`AwsWafBlockedRequests`): only when address is blocked
    if !holding_blocks.is_empty() {
        if let (Some(clouds), Some(secret)) = (clouds, encryption_secret) {
            let sampled = read_aws_waf_sampled_blocks(
                pool,
                clouds,
                secret,
                previous_encryption_secret,
                project_id,
                &parsed_addr.value,
                now,
            )
            .await;
            evidence.extend(sampled);
        }
    }

    Ok(evidence)
}

async fn read_aws_waf_sampled_blocks(
    pool: &PgPool,
    clouds: &Arc<Clouds>,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    project_id: Uuid,
    canonical_addr: &str,
    now: DateTime<Utc>,
) -> Vec<AddressBlockEvidence> {
    let wafs = match load_project_cloud_wafs(pool, project_id).await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                "AwsWafBlockedRequests: could not read web ACLs of project {project_id}: {}",
                err.message()
            );
            return Vec::new();
        }
    };

    let mut evidence = Vec::new();
    let project_id_str = project_id.to_string();
    let rule_names = AwsWafRuleNames::for_project(&project_id_str);
    let from = now - Duration::hours(AWS_WAF_SAMPLE_WINDOW_HOURS);

    let waf_ctx = CloudWafContext {
        pool,
        cache: None,
        lock_cache: None,
        clouds: Arc::clone(clouds),
        encryption_secret,
        previous_encryption_secret,
    };

    for waf in wafs {
        if waf.cloud_provider != "aws" || waf.status != CloudWafStatus::Enforcing.as_str() {
            continue;
        }
        let Some(conn_id) = waf.cloud_connection_id else {
            continue;
        };
        let Some(web_acl) = parse_aws_waf_arn(&waf.waf_id) else {
            continue;
        };
        let Ok(conn) = load_connection(
            &waf_ctx,
            project_id,
            Some(conn_id),
            "Cloud connection not found.",
        )
        .await
        else {
            continue;
        };
        if conn.provider != "aws" || !is_waf_blocklist_on(conn.config.as_ref()) {
            continue;
        }
        let adds_rule = does_waf_blocklist_add_rule(conn.config.as_ref());
        let recorded = waf
            .rule_details
            .as_ref()
            .and_then(|d| d.get("sampledMetricNames"))
            .and_then(Value::as_object);
        let mut metric_names: HashMap<Action, String> = HashMap::new();
        for action in [Action::Block, Action::Challenge] {
            let rec_name = recorded
                .and_then(|m| m.get(action.as_str()))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(name) = rec_name {
                metric_names.insert(action, name.to_string());
            } else if adds_rule {
                metric_names.insert(action, rule_names.for_action(action).to_string());
            }
        }
        if metric_names.is_empty() {
            continue;
        }

        let mut group = AwsWafBlocklistGroup::new(
            Arc::clone(clouds),
            conn.settings,
            &project_id_str,
            web_acl.account_id.clone(),
            web_acl.region.clone(),
            web_acl.scope,
        );
        let latest = match group
            .read_sampled_blocks(
                &web_acl,
                waf.client_address,
                &metric_names,
                canonical_addr,
                from,
                now,
            )
            .await
        {
            Ok(l) => l,
            Err(err) => {
                tracing::warn!(
                    "AwsWafBlockedRequests: could not read sampled requests for {}: {}",
                    waf.name,
                    err.message
                );
                continue;
            }
        };

        let link = ResponseLink::OpenProvider {
            provider: "AWS WAF".to_string(),
            url: get_aws_waf_console_url(&web_acl),
        };
        for action in [Action::Block, Action::Challenge] {
            let Some(&at) = latest.get(&action) else {
                continue;
            };
            let dest_name = if !waf.name.is_empty() {
                format!("AWS WAF ({})", waf.name)
            } else {
                format!("AWS WAF ({})", web_acl.name)
            };
            evidence.push(AddressBlockEvidence {
                destination: dest_name,
                applied_at: at,
                sentence: plain_sentence(
                    if action == Action::Challenge {
                        words::CHECK_CHALLENGE_AWS_WAF_SAMPLED
                    } else {
                        words::CHECK_BLOCK_AWS_WAF_SAMPLED
                    },
                    [
                        ("address", canonical_addr),
                        ("webAcl", web_acl.name.as_str()),
                    ],
                ),
                link: Some(link.clone()),
                facts: Vec::new(),
                is_not_enforced: false,
                is_applying: false,
            });
        }
    }

    evidence
}

/// Reads active and recently-ended blocks on an indicator (`IndicatorBlocks.read`).
pub async fn read_indicator_blocks(
    pool: &PgPool,
    project_id: Uuid,
    value: &str,
    now: DateTime<Utc>,
) -> Result<IndicatorBlockReading, EvidenceReadError> {
    let key = security_block_value_key(value);
    let rows = sqlx::query(
        r#"SELECT "_id", "reach", "action", "state", "createdAt", "expiresAt", "liftedAt"
           FROM "SecurityBlock"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "value" = $2
           ORDER BY "createdAt" DESC
           LIMIT 20"#,
    )
    .bind(project_id)
    .bind(&key)
    .fetch_all(pool)
    .await
    .map_err(|e| EvidenceReadError::Failed(e.to_string()))?;

    struct IndRow {
        id: Uuid,
        reach: String,
        action: String,
        state: String,
        created_at: DateTime<Utc>,
        expires_at: Option<DateTime<Utc>>,
        lifted_at: Option<DateTime<Utc>>,
    }

    let parsed: Vec<IndRow> = rows
        .into_iter()
        .map(|r| IndRow {
            id: r.try_get("_id").unwrap_or_default(),
            reach: r
                .try_get::<Option<String>, _>("reach")
                .ok()
                .flatten()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Edge".to_string()),
            action: r
                .try_get::<Option<String>, _>("action")
                .ok()
                .flatten()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Block".to_string()),
            state: r
                .try_get::<Option<String>, _>("state")
                .ok()
                .flatten()
                .unwrap_or_default(),
            created_at: r
                .try_get::<Option<DateTime<Utc>>, _>("createdAt")
                .ok()
                .flatten()
                .unwrap_or(now),
            expires_at: r.try_get("expiresAt").ok().flatten(),
            lifted_at: r.try_get("liftedAt").ok().flatten(),
        })
        .collect();

    let in_force: Vec<&IndRow> = parsed
        .iter()
        .filter(|r| is_block_in_force(&r.state, r.expires_at, now))
        .collect();

    let enforcements: Vec<EnforcementRow> = if in_force.is_empty() {
        Vec::new()
    } else {
        let block_ids: Vec<Uuid> = in_force.iter().map(|r| r.id).collect();
        let limit = (in_force.len() * 20) as i64;
        sqlx::query(
            r#"SELECT "_id", "securityBlockId", "destinationName", "provider", "state",
                      "appliedAt", "lastConfirmedAt", "providerRef", "error"
               FROM "SecurityBlockEnforcement"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "securityBlockId" = ANY($2)
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&block_ids)
        .bind(limit)
        .fetch_all(pool)
        .await
        .map_err(|e| EvidenceReadError::Failed(e.to_string()))?
        .into_iter()
        .map(|r| EnforcementRow {
            id: r.try_get("_id").unwrap_or_default(),
            security_block_id: r.try_get("securityBlockId").unwrap_or_default(),
            destination_name: r
                .try_get::<Option<String>, _>("destinationName")
                .ok()
                .flatten()
                .unwrap_or_default(),
            provider: r
                .try_get::<Option<String>, _>("provider")
                .ok()
                .flatten()
                .unwrap_or_default(),
            state: r
                .try_get::<Option<String>, _>("state")
                .ok()
                .flatten()
                .unwrap_or_default(),
            applied_at: r.try_get("appliedAt").ok().flatten(),
            last_confirmed_at: r.try_get("lastConfirmedAt").ok().flatten(),
            provider_ref: r.try_get("providerRef").ok().flatten(),
            error: r.try_get("error").ok().flatten(),
        })
        .collect()
    };

    let enf_ids: Vec<Uuid> = enforcements.iter().map(|e| e.id).collect();
    let confirmations = load_destination_confirmations(pool, &enf_ids)
        .await
        .map_err(|e| EvidenceReadError::Failed(e.to_string()))?;

    let blocks: Vec<IndicatorBlock> = in_force
        .iter()
        .map(|row| {
            let mut holding = Vec::new();
            let mut not_holding = Vec::new();
            for enf in &enforcements {
                if enf.security_block_id != row.id
                    || enf.state == "Removed"
                    || enf.state == "Removing"
                {
                    continue;
                }
                let confirmed = effective_confirmed_at(
                    &enf.state,
                    enf.last_confirmed_at,
                    confirmations.get(&enf.id).copied(),
                );
                if is_enforcement_holding(&enf.state, confirmed, now) {
                    holding.push(IndicatorBlockDestination {
                        destination: enf.destination_name.clone(),
                        provider: enf.provider.clone(),
                        applied_at: enf.applied_at,
                    });
                } else {
                    not_holding.push(IndicatorBlockNotHolding {
                        destination: enf.destination_name.clone(),
                        provider: enf.provider.clone(),
                        reason: enf.error.clone(),
                    });
                }
            }
            IndicatorBlock {
                id: row.id.to_string(),
                reach: row.reach.clone(),
                action: row.action.clone(),
                created_at: row.created_at,
                expires_at: row.expires_at,
                holding,
                not_holding,
            }
        })
        .collect();

    let mut last_ended_at: Option<DateTime<Utc>> = None;
    for row in &parsed {
        if is_block_in_force(&row.state, row.expires_at, now) {
            continue;
        }
        let ended = if row.state == "Lifted" && row.lifted_at.is_some() {
            row.lifted_at
        } else {
            row.expires_at
        };
        if let Some(ended) = ended {
            if last_ended_at.is_none_or(|prev| ended > prev) {
                last_ended_at = Some(ended);
            }
        }
    }

    Ok(IndicatorBlockReading {
        blocks,
        last_ended_at,
    })
}
