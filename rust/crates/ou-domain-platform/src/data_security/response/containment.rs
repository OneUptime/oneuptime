//! Reads what hides a telemetry issue's data at ingest, and whether the code still writes it
//! (Node's `DataSecurityIssueContainment.ts`).

use crate::data_security::checks::{
    is_telemetry_finding_check, telemetry_check_of_data_type, CheckedFinding,
    FINDING_FRESHNESS_IN_DAYS,
};
use crate::data_security::resolution::resolved;
use crate::data_security::telemetry::occurrences::telemetry_store_owner_id;
use crate::data_security::telemetry_scrub_coverage::{
    find_covering_scrub_rule, scrub_coverage, TelemetryFindingReference,
};
use chrono::{DateTime, Duration, NaiveDateTime, SecondsFormat, Utc};
use ou_database_agent::js::is_js_uuid;
use ou_database_agent::rows::js_date_parse;
use ou_db_ch::{
    format_clickhouse_datetime, ChParamType, ClickHouseClient, ParamOptions, QueryGuardrailTier,
    QuerySettings, Statement, TimeoutOverflowMode,
};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_telemetry::otlp_codec::TABLE_SCRUB_RULE_VALUE_COUNT_V1;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Default lookback window in days (`ISSUE_CONTAINMENT_DAYS`).
pub const ISSUE_CONTAINMENT_DAYS: i64 = 7;
const MAX_FINDINGS_READ: i64 = 200;

/// One scrub rule that hides a telemetry issue's data at ingest
/// (`DataSecurityIssueContainmentRule`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueContainmentRule {
    /// Scrub rule ID.
    pub id: String,
    /// `"log"`, `"trace"`, or `"metric"`.
    pub signal: String,
    /// Rule display name.
    pub name: String,
    /// Values changed in the issue's service over the last `days`, or `None` when not counted / unreadable.
    pub values_changed: Option<u64>,
    /// ISO-8601 timestamp when the rule last scrubbed a value in this service.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_changed_at: Option<String>,
    /// Service version when the rule last scrubbed a value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_changed_version: Option<String>,
    /// True if this rule was kept as defense-in-depth after a verified `FixedInCode` fix.
    pub is_kept: bool,
    /// Values changed since the verified code fix (only set when `is_kept` and `fixedAt` exist).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub values_changed_since_fix: Option<u64>,
}

/// Telemetry issue containment payload (`DataSecurityIssueContainment`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueContainment {
    /// Lookback days (`7`).
    pub days: i64,
    /// Number of active scrubbed findings for this issue.
    pub contained_finding_count: usize,
    /// Covering and kept scrub rules with live ClickHouse counts.
    pub rules: Vec<IssueContainmentRule>,
}

/// One row read from `ScrubRuleValueCountV1` grouped by hour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueCountRow {
    /// Lowercased scrub rule UUID.
    pub scrub_rule_id: String,
    /// Service UUID (or `""`).
    pub service_id: String,
    /// Service version (or `""`).
    pub service_version: String,
    /// Hour bucket timestamp.
    pub hour: Option<DateTime<Utc>>,
    /// Total values changed in this bucket.
    pub value_count: u64,
    /// Latest change timestamp in this bucket.
    pub last_changed_at: Option<DateTime<Utc>>,
}

/// Aggregated counts for one rule in one service (`RuleCounts`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuleCounts {
    /// Total values changed across matching buckets.
    pub values_changed: u64,
    /// Most recent change timestamp.
    pub last_changed_at: Option<DateTime<Utc>>,
    /// Service version of the most recent change.
    pub last_changed_version: String,
}

/// Folds `ScrubRuleValueCountV1` rows for `service_id`, keyed by lowercased `scrubRuleId`
/// (`foldRuleCounts`).
pub fn fold_rule_counts<'a>(
    rows: impl Iterator<Item = &'a ValueCountRow>,
    service_id: &str,
) -> HashMap<String, RuleCounts> {
    let target_service = service_id.to_lowercase();
    let mut by_rule: HashMap<String, RuleCounts> = HashMap::new();
    for row in rows {
        if row.service_id.to_lowercase() != target_service || row.value_count == 0 {
            continue;
        }
        let entry = by_rule.entry(row.scrub_rule_id.to_lowercase()).or_default();
        entry.values_changed = entry.values_changed.saturating_add(row.value_count);
        if let Some(at) = row.last_changed_at {
            if entry.last_changed_at.is_none_or(|prev| at > prev) {
                entry.last_changed_at = Some(at);
                entry.last_changed_version.clone_from(&row.service_version);
            }
        }
    }
    by_rule
}

fn db(err: sqlx::Error) -> DbError {
    DbError::Database(err.to_string())
}

fn parse_ch_time(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S"))
        .ok()
        .map(|dt| dt.and_utc())
}

/// Builds the ClickHouse query reading `ScrubRuleValueCountV1` grouped by `(scrubRuleId, serviceId,
/// serviceVersion, hour)`.
pub fn build_containment_counts_statement(
    database: &str,
    project_id: &str,
    rule_ids: &[String],
    since: DateTime<Utc>,
) -> Statement {
    let mut stmt = Statement::from_sql(
        "SELECT scrubRuleId AS readRuleId, serviceId AS readServiceId, serviceVersion AS readServiceVersion, toString(hour) AS readHour, toString(sum(valueCount)) AS readValueCount, toString(max(lastChangedAt)) AS readLastChangedAt FROM ",
    );
    stmt.push_identifier(database);
    stmt.push_sql(".");
    stmt.push_identifier(TABLE_SCRUB_RULE_VALUE_COUNT_V1);
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND scrubRuleId IN ");
    stmt.push_text_array_param(rule_ids, ParamOptions::plain());
    stmt.push_sql(" AND hour >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(since));
    stmt.push_sql(
        " GROUP BY scrubRuleId, serviceId, serviceVersion, hour ORDER BY sum(valueCount) DESC, serviceId, serviceVersion LIMIT 10000",
    );
    stmt
}

struct ContainedFinding {
    data_type_id: String,
    location: String,
    is_found_by_context: Option<bool>,
    is_found_by_model: Option<bool>,
}

async fn load_contained_telemetry_findings(
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
    check_id: &str,
    now: DateTime<Utc>,
) -> Result<Vec<ContainedFinding>, DbError> {
    let fresh_cutoff = now - Duration::days(FINDING_FRESHNESS_IN_DAYS);
    let finding_rows = sqlx::query(
        r#"SELECT "dataTypeId", "location", "confidence", "matchCount",
                  "isConfirmed", "isAiSuggested", "isScrubbed", "fixedAt",
                  "isFoundByContext", "isFoundByModel"
           FROM "DataStoreFinding"
           WHERE "projectId" = $1 AND "dataStoreId" = $2
             AND "isSuppressed" = false AND "isScrubbed" = true
             AND "lastSeenAt" >= $3 AND "deletedAt" IS NULL
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(store_id)
    .bind(fresh_cutoff)
    .bind(MAX_FINDINGS_READ)
    .fetch_all(pool)
    .await
    .map_err(db)?;

    let mut contained: Vec<ContainedFinding> = Vec::new();
    for row in finding_rows {
        let data_type_id: String = row
            .try_get::<Option<String>, _>("dataTypeId")
            .map_err(db)?
            .unwrap_or_default();
        let location: String = row
            .try_get::<Option<String>, _>("location")
            .map_err(db)?
            .unwrap_or_default();
        let confidence: Option<String> = row.try_get("confidence").map_err(db)?;
        let match_count: i64 = i64::from(
            row.try_get::<Option<i32>, _>("matchCount")
                .map_err(db)?
                .unwrap_or(0),
        );
        let is_confirmed: bool = row
            .try_get::<Option<bool>, _>("isConfirmed")
            .map_err(db)?
            .unwrap_or(false);
        let is_ai_suggested: bool = row
            .try_get::<Option<bool>, _>("isAiSuggested")
            .map_err(db)?
            .unwrap_or(false);
        let is_scrubbed: bool = row
            .try_get::<Option<bool>, _>("isScrubbed")
            .map_err(db)?
            .unwrap_or(false);
        let fixed_at: Option<DateTime<Utc>> = row.try_get("fixedAt").map_err(db)?;
        let is_found_by_context: Option<bool> = row.try_get("isFoundByContext").map_err(db)?;
        let is_found_by_model: Option<bool> = row.try_get("isFoundByModel").map_err(db)?;

        let checked = CheckedFinding {
            confidence: confidence.as_deref(),
            match_count: match_count.max(0),
            is_confirmed,
            is_ai_suggested,
            is_scrubbed,
            is_fixed: fixed_at.is_some(),
        };
        if checked.is_contained_telemetry()
            && telemetry_check_of_data_type(&data_type_id) == check_id
        {
            contained.push(ContainedFinding {
                data_type_id,
                location,
                is_found_by_context,
                is_found_by_model,
            });
        }
    }
    Ok(contained)
}

async fn append_kept_fix_rules(
    pool: &PgPool,
    project_id: Uuid,
    resolution_details: Option<&Value>,
    rule_order: &mut Vec<String>,
    rules_by_id: &mut HashMap<String, IssueContainmentRule>,
) -> Result<Option<DateTime<Utc>>, DbError> {
    let kept_ids: Vec<Uuid> = resolution_details
        .and_then(|d| d.get("scrubRules"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.get("id").and_then(Value::as_str))
        .filter(|id| is_js_uuid(id))
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    if !kept_ids.is_empty() {
        let log_rows = sqlx::query(
            r#"SELECT "_id", "name" FROM "LogScrubRule"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&kept_ids)
        .fetch_all(pool)
        .await
        .map_err(db)?;

        let trace_rows = sqlx::query(
            r#"SELECT "_id", "name" FROM "TraceScrubRule"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&kept_ids)
        .fetch_all(pool)
        .await
        .map_err(db)?;

        for (signal, rows) in [("log", log_rows), ("trace", trace_rows)] {
            for row in rows {
                let id = row.try_get::<Uuid, _>("_id").map_err(db)?.to_string();
                let name = row
                    .try_get::<Option<String>, _>("name")
                    .map_err(db)?
                    .unwrap_or_default();
                if let Some(existing) = rules_by_id.get_mut(&id) {
                    existing.is_kept = true;
                } else {
                    rule_order.push(id.clone());
                    rules_by_id.insert(
                        id.clone(),
                        IssueContainmentRule {
                            id,
                            signal: signal.to_string(),
                            name,
                            values_changed: None,
                            last_changed_at: None,
                            last_changed_version: None,
                            is_kept: true,
                            values_changed_since_fix: None,
                        },
                    );
                }
            }
        }
    }

    Ok(resolution_details
        .and_then(|d| d.get("at"))
        .and_then(Value::as_str)
        .and_then(js_date_parse)
        .and_then(DateTime::from_timestamp_millis))
}

async fn populate_containment_rule_counts(
    ch: &ClickHouseClient,
    project_id: Uuid,
    service_id: &str,
    now: DateTime<Utc>,
    fixed_at: Option<DateTime<Utc>>,
    rules: &mut [IssueContainmentRule],
) {
    let counted_ids: Vec<String> = rules
        .iter()
        .filter(|r| r.signal == "log" || r.signal == "trace")
        .map(|r| r.id.clone())
        .collect();
    if counted_ids.is_empty() {
        return;
    }

    let window_since = now - Duration::days(ISSUE_CONTAINMENT_DAYS);
    let query_since = match fixed_at {
        Some(fixed) if fixed < window_since => fixed,
        _ => window_since,
    };
    let statement = build_containment_counts_statement(
        ch.database(),
        &project_id.to_string(),
        &counted_ids,
        query_since,
    );
    let settings = QuerySettings {
        max_execution_time_secs: Some(15),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        tier: Some(QueryGuardrailTier::Interactive),
        ..QuerySettings::default()
    };
    match ch.query_statement_json_values(&statement, &settings).await {
        Ok(raw_rows) => {
            let parsed: Vec<ValueCountRow> = raw_rows
                .iter()
                .map(|row| {
                    let get = |k: &str| row.get(k).and_then(Value::as_str).unwrap_or_default();
                    let value_count = row
                        .get("readValueCount")
                        .and_then(|v| {
                            v.as_u64()
                                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                        })
                        .unwrap_or(0);
                    ValueCountRow {
                        scrub_rule_id: get("readRuleId").to_lowercase(),
                        service_id: get("readServiceId").to_string(),
                        service_version: get("readServiceVersion").to_string(),
                        hour: parse_ch_time(get("readHour")),
                        value_count,
                        last_changed_at: parse_ch_time(get("readLastChangedAt")),
                    }
                })
                .collect();

            let lately = fold_rule_counts(
                parsed
                    .iter()
                    .filter(|r| r.hour.is_some_and(|h| h >= window_since)),
                service_id,
            );
            let since_fix = fixed_at.map(|fixed| {
                fold_rule_counts(
                    parsed
                        .iter()
                        .filter(|r| r.last_changed_at.is_some_and(|at| at >= fixed)),
                    service_id,
                )
            });

            for rule in rules {
                if rule.signal != "log" && rule.signal != "trace" {
                    continue;
                }
                let key = rule.id.to_lowercase();
                let counts = lately.get(&key);
                rule.values_changed = Some(counts.map_or(0, |c| c.values_changed));
                if let Some(c) = counts {
                    if let Some(at) = c.last_changed_at {
                        rule.last_changed_at =
                            Some(at.to_rfc3339_opts(SecondsFormat::Millis, true));
                        if !c.last_changed_version.is_empty() {
                            rule.last_changed_version = Some(c.last_changed_version.clone());
                        }
                    }
                }
                if let Some(ref map) = since_fix {
                    if rule.is_kept {
                        rule.values_changed_since_fix =
                            Some(map.get(&key).map_or(0, |c| c.values_changed));
                    }
                }
            }
        }
        Err(err) => {
            tracing::warn!(
                "DataSecurity: could not read what the scrub rules of project {project_id} changed, for an issue's containment: {err}"
            );
        }
    }
}

/// Reads containment rules and live ClickHouse counts for a telemetry issue
/// (`DataSecurityIssueContainmentReader.read`).
pub async fn read_issue_containment(
    pool: &PgPool,
    service: &PgService,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    issue_id: Uuid,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<Option<IssueContainment>, DbError> {
    // 1. Caller's own read first: an issue they may not read returns null.
    let issue_table = find_table("DataSecurityIssue")
        .ok_or_else(|| DbError::Database("DataSecurityIssue is not in the schema.".to_string()))?;
    let mut query = serde_json::Map::new();
    query.insert("_id".to_string(), json!(issue_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    let mut select = serde_json::Map::new();
    select.insert("_id".to_string(), json!(true));
    let readable = service
        .find_by(issue_table, query, Some(&select), None, 0, 1, props, false)
        .await?;
    if readable.rows.is_empty() {
        return Ok(None);
    }

    // 2. Read issue details as root.
    let issue_row = sqlx::query(
        r#"SELECT "checkId", "dataStoreId", "resolution", "resolutionDetails"
           FROM "DataSecurityIssue"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(issue_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;

    let Some(issue_row) = issue_row else {
        return Ok(None);
    };
    let check_id: String = issue_row
        .try_get::<Option<String>, _>("checkId")
        .map_err(db)?
        .unwrap_or_default();
    let Some(store_id) = issue_row
        .try_get::<Option<Uuid>, _>("dataStoreId")
        .map_err(db)?
    else {
        return Ok(None);
    };
    if !is_telemetry_finding_check(&check_id) {
        return Ok(None);
    }

    // 3. Read store and resolve owning service/RUM application ID.
    let store_row = sqlx::query(
        r#"SELECT "kind", "serviceId", "storeKey"
           FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(store_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let Some(store_row) = store_row else {
        return Ok(None);
    };
    let store_kind: String = store_row
        .try_get::<Option<String>, _>("kind")
        .map_err(db)?
        .unwrap_or_default();
    let store_service_id: Option<Uuid> = store_row.try_get("serviceId").map_err(db)?;
    let store_key: Option<String> = store_row.try_get("storeKey").map_err(db)?;
    let Some(service_id) =
        telemetry_store_owner_id(Some(&store_kind), store_service_id, store_key.as_deref())
    else {
        return Ok(None);
    };

    let resolution: Option<String> = issue_row.try_get("resolution").map_err(db)?;
    let resolution_details: Option<Value> = issue_row.try_get("resolutionDetails").map_err(db)?;
    let is_fixed_in_code = resolution.as_deref() == Some(resolved::FIXED_IN_CODE);

    // 4. Load fresh, non-suppressed, scrubbed findings on this store.
    let contained =
        load_contained_telemetry_findings(pool, project_id, store_id, &check_id, now).await?;

    let mut rule_order: Vec<String> = Vec::new();
    let mut rules_by_id: HashMap<String, IssueContainmentRule> = HashMap::new();

    if !contained.is_empty() {
        let coverage = scrub_coverage(pool, project_id).await.map_err(db)?;
        for finding in &contained {
            let reference = TelemetryFindingReference {
                kind: &store_kind,
                data_type_id: &finding.data_type_id,
                location: &finding.location,
                service_id: Some(service_id.as_str()),
                is_found_by_context: finding.is_found_by_context,
                is_found_by_model: finding.is_found_by_model,
            };
            if let Some(rule) = find_covering_scrub_rule(&coverage, &reference) {
                if !rules_by_id.contains_key(&rule.id) {
                    rule_order.push(rule.id.clone());
                    rules_by_id.insert(
                        rule.id.clone(),
                        IssueContainmentRule {
                            id: rule.id.clone(),
                            signal: rule.signal.as_str().to_string(),
                            name: rule.name.clone(),
                            values_changed: None,
                            last_changed_at: None,
                            last_changed_version: None,
                            is_kept: false,
                            values_changed_since_fix: None,
                        },
                    );
                }
            }
        }
    }

    // 5. After a verified code fix: include kept rules recorded in resolutionDetails.scrubRules
    //    while they still exist.
    let fixed_at = if is_fixed_in_code {
        append_kept_fix_rules(
            pool,
            project_id,
            resolution_details.as_ref(),
            &mut rule_order,
            &mut rules_by_id,
        )
        .await?
    } else {
        None
    };

    let mut rules: Vec<IssueContainmentRule> = rule_order
        .into_iter()
        .filter_map(|id| rules_by_id.remove(&id))
        .collect();

    // 6. Query ClickHouse ScrubRuleValueCountV1 for log & trace rules (non-fatal on failure).
    if let Some(ch) = clickhouse {
        populate_containment_rule_counts(ch, project_id, &service_id, now, fixed_at, &mut rules)
            .await;
    }

    Ok(Some(IssueContainment {
        days: ISSUE_CONTAINMENT_DAYS,
        contained_finding_count: contained.len(),
        rules,
    }))
}
