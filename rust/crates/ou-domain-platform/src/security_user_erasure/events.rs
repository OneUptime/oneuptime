//! ClickHouse events and user-vault statements for security user erasure
//! (`SecurityUserErasureEvents.ts` and the erasure methods of `SecurityUserVaultService.ts`,
//! #10908, #12590, #12609).
//!
//! Every statement names ONLY the project, tokens, timestamps, and attribute keys — NEVER the
//! person's plaintext name — because ClickHouse retains mutation commands in `system.mutations`
//! and Keeper, and query texts in `system.query_log`.

use ou_db_ch::{
    to_array_text, ChParamType, ClickHouseClient, ClickHouseError, QuerySettings, SettingValue,
    Statement,
};
use ou_security::log_parsers::scrubbed::{
    erased_user_attribute, hashed_user_attribute, is_current_scrub_hash_token,
    scrubbed_user_attributes, ScrubbedUserRole, REQUEST_USER_ATTRIBUTE, SCRUBBED_USER_ROLES,
    USER_ERASED_ON_REQUEST, USER_HIDDEN_BY_SCRUB_RULE,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// Security events Distributed table name.
pub const SECURITY_EVENTS_TABLE: &str = "SecurityEventItemV1";
/// Security events local storage table name.
pub const SECURITY_EVENTS_LOCAL_TABLE: &str = "SecurityEventItemV1Local";
/// User vault Distributed table name.
pub const SECURITY_USER_VAULT_TABLE: &str = "SecurityUserVaultV1";
/// User vault local storage table name.
pub const SECURITY_USER_VAULT_LOCAL_TABLE: &str = "SecurityUserVaultV1Local";

/// Most named pairs returned per role (`MAX_NAMED_PAIRS_PER_ROLE`).
pub const MAX_NAMED_PAIRS_PER_ROLE: usize = 1000;

/// Most hours returned by one `count_events_by_hour` read (`MAX_EVENT_HOURS_PER_READ`).
pub const MAX_EVENT_HOURS_PER_READ: usize = 10_000;

/// One hour in milliseconds.
pub const HOUR_MS: i64 = 60 * 60 * 1000;

/// A stretch of a project's events by event time (`[from_ms, to_ms)` in Unix ms; `None` = unbounded).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SecurityEventsStretch {
    /// Inclusive lower bound in ms since epoch.
    pub from_ms: Option<i64>,
    /// Exclusive upper bound in ms since epoch.
    pub to_ms: Option<i64>,
}

/// Event count for one hour bucket (`SecurityEventsHour`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecurityEventsHour {
    /// Start of the hour in ms since epoch.
    pub start_ms: i64,
    /// Events in that hour.
    pub events: u64,
}

/// Hourly event counts returned by [`count_events_by_hour`] (`SecurityEventsByHour`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityEventsByHour {
    /// Hours with >0 events, sorted ascending.
    pub hours: Vec<SecurityEventsHour>,
    /// Whether this read reached the end (fewer than `limit` rows returned).
    pub is_complete: bool,
}

/// A named user and what the Hash rule left in their place (`SecurityUserErasurePair`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityUserErasurePair {
    /// Plaintext user as stored in `principalUser` / `targetUser`.
    pub named: String,
    /// What the Hash rule left (`attributes['oneuptime.<role>_user_hashed_as']`).
    pub hashed: String,
}

/// A user-vault row (`SecurityUserVaultEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityUserVaultEntry {
    /// The Hash rule token (`[HASHED:<16hex>]`).
    pub token: String,
    /// The plaintext user behind `token`.
    pub user: String,
}

/// Event column name for a user role (`getEventUserColumn`).
pub fn event_user_column(role: ScrubbedUserRole) -> &'static str {
    match role {
        ScrubbedUserRole::Principal => "principalUser",
        ScrubbedUserRole::Target => "targetUser",
    }
}

/// Filters `tokens` to distinct current 16-hex Hash tokens (`[HASHED:<16hex>]`).
pub fn erasable_tokens(tokens: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for token in tokens {
        if is_current_scrub_hash_token(token) && seen.insert(token.clone()) {
            out.push(token.clone());
        }
    }
    out
}

/// Appends ` ON CLUSTER '<cluster>'` when `cluster` is non-empty.
pub fn push_on_cluster(stmt: &mut Statement, cluster: &str) {
    if !cluster.is_empty() {
        let cluster = ou_db_ch::quote_clickhouse_string(cluster);
        stmt.push_sql(&format!(" ON CLUSTER {cluster}"));
    }
}

/// Appends stretch `time >= ...` and `time < ...` bounds onto a `WHERE` clause.
pub fn append_events_stretch(stmt: &mut Statement, stretch: Option<SecurityEventsStretch>) {
    let Some(stretch) = stretch else {
        return;
    };
    if let Some(from_ms) = stretch.from_ms {
        let nanos = i128::from(from_ms).saturating_mul(1_000_000);
        stmt.push_sql(" AND time >= fromUnixTimestamp64Nano(");
        stmt.push_param(ChParamType::Int64, nanos.to_string());
        stmt.push_sql(")");
    }
    if let Some(to_ms) = stretch.to_ms {
        let nanos = i128::from(to_ms).saturating_mul(1_000_000);
        stmt.push_sql(" AND time < fromUnixTimestamp64Nano(");
        stmt.push_param(ChParamType::Int64, nanos.to_string());
        stmt.push_sql(")");
    }
}

fn hours_from(by_hour: &SecurityEventsByHour, from_ms: Option<i64>) -> Vec<SecurityEventsHour> {
    let mut hours: Vec<SecurityEventsHour> = by_hour
        .hours
        .iter()
        .copied()
        .filter(|h| from_ms.is_none_or(|f| h.start_ms.saturating_add(HOUR_MS) > f))
        .collect();
    hours.sort_by_key(|h| h.start_ms);
    hours
}

/// `canPlanStretchFrom`: whether `by_hour` can plan the next stretch from `from_ms`.
pub fn can_plan_stretch_from(by_hour: &SecurityEventsByHour, from_ms: Option<i64>) -> bool {
    by_hour.is_complete || !hours_from(by_hour, from_ms).is_empty()
}

/// `planEventsStretch`: plans the next event stretch holding at most `max_events` (always at
/// least one hour when any remain).
pub fn plan_events_stretch(
    from_ms: Option<i64>,
    by_hour: &SecurityEventsByHour,
    max_events: u64,
) -> SecurityEventsStretch {
    let hours = hours_from(by_hour, from_ms);
    let mut events = 0u64;
    let mut index = 0usize;

    while index < hours.len()
        && (index == 0 || events.saturating_add(hours[index].events) <= max_events)
    {
        events = events.saturating_add(hours[index].events);
        index += 1;
    }

    if index < hours.len() {
        return SecurityEventsStretch {
            from_ms,
            to_ms: Some(hours[index].start_ms),
        };
    }

    if hours.is_empty() || by_hour.is_complete {
        return SecurityEventsStretch {
            from_ms,
            to_ms: None,
        };
    }

    let last_start = hours[hours.len() - 1].start_ms;
    SecurityEventsStretch {
        from_ms,
        to_ms: Some(last_start.saturating_add(HOUR_MS)),
    }
}

fn read_text(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).unwrap_or("").to_string()
}

fn read_u64(value: Option<&Value>) -> u64 {
    value
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        })
        .unwrap_or(0)
}

fn read_i64(value: Option<&Value>) -> Option<i64> {
    value.and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
    })
}

fn append_holds_token(stmt: &mut Statement, role: ScrubbedUserRole, tokens: &[String]) {
    stmt.push_sql("multiSearchAny(attributes[");
    stmt.push_param(ChParamType::String, hashed_user_attribute(role).to_string());
    stmt.push_sql("], ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(tokens));
    stmt.push_sql(")");
}

fn mutation_settings(sync_mutations: bool) -> QuerySettings {
    let mut settings = QuerySettings::default();
    if sync_mutations {
        settings
            .additional_settings
            .insert("mutations_sync".to_string(), SettingValue::Int(1));
    }
    settings
}

// ---------------------------------------------------------------------------
// SecurityUserVaultService erasure methods
// ---------------------------------------------------------------------------

/// `SecurityUserVaultService.findEntriesOfTokens`: vault rows of `tokens` at any age.
pub async fn find_vault_entries_of_tokens(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    tokens: &[String],
) -> Result<Vec<SecurityUserVaultEntry>, ClickHouseError> {
    let tokens = erasable_tokens(tokens);
    if tokens.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = Statement::from_sql("SELECT token, userValue FROM ");
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".");
    stmt.push_identifier(SECURITY_USER_VAULT_TABLE);
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND token IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(&tokens));
    stmt.push_sql(" GROUP BY token, userValue ORDER BY token, userValue");

    let rows = clickhouse
        .query_statement_json_values(&stmt, &QuerySettings::default())
        .await?;
    let token_set: HashSet<&str> = tokens.iter().map(String::as_str).collect();
    let mut entries = Vec::new();
    for row in rows {
        let token = read_text(row.get("token"));
        let user = read_text(row.get("userValue"));
        if token_set.contains(token.as_str()) && !user.is_empty() {
            entries.push(SecurityUserVaultEntry { token, user });
        }
    }
    Ok(entries)
}

/// `SecurityUserVaultService.countRowsOfTokens`: counts vault rows of `tokens` at any age.
pub async fn count_vault_rows_of_tokens(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    tokens: &[String],
) -> Result<u64, ClickHouseError> {
    let tokens = erasable_tokens(tokens);
    if tokens.is_empty() {
        return Ok(0);
    }
    let mut stmt = Statement::from_sql("SELECT count() AS vaultRows FROM ");
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".");
    stmt.push_identifier(SECURITY_USER_VAULT_TABLE);
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND token IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(&tokens));

    let rows = clickhouse
        .query_statement_json_values(&stmt, &QuerySettings::default())
        .await?;
    Ok(rows.first().map_or(0, |r| read_u64(r.get("vaultRows"))))
}

/// Builds `ALTER TABLE <db>.SecurityUserVaultV1Local ON CLUSTER '<cluster>' DELETE WHERE ...`.
pub fn to_erase_vault_tokens_statement(
    database: &str,
    cluster: &str,
    project_id: Uuid,
    tokens: &[String],
) -> Statement {
    let mut stmt = Statement::from_sql("ALTER TABLE ");
    stmt.push_identifier(database);
    stmt.push_sql(".");
    stmt.push_identifier(SECURITY_USER_VAULT_LOCAL_TABLE);
    push_on_cluster(&mut stmt, cluster);
    stmt.push_sql(" DELETE WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND token IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(tokens));
    stmt
}

/// `SecurityUserVaultService.eraseTokens`: queues (or runs synchronously if `sync_mutations`)
/// `ALTER TABLE ... DELETE` on `SecurityUserVaultV1Local` for `tokens`.
pub async fn erase_vault_tokens(
    clickhouse: &ClickHouseClient,
    cluster: &str,
    project_id: Uuid,
    tokens: &[String],
    sync_mutations: bool,
) -> Result<(), ClickHouseError> {
    let tokens = erasable_tokens(tokens);
    if tokens.is_empty() {
        return Ok(());
    }
    let stmt = to_erase_vault_tokens_statement(clickhouse.database(), cluster, project_id, &tokens);
    clickhouse
        .execute_statement(&stmt, &mutation_settings(sync_mutations))
        .await
        .map(|_| ())
}

// ---------------------------------------------------------------------------
// SecurityUserErasureEvents
// ---------------------------------------------------------------------------

/// Builds the named-pairs query for one role (`toNamedPairsStatement`).
pub fn to_named_pairs_statement(
    database: &str,
    project_id: Uuid,
    role: ScrubbedUserRole,
    tokens: &[String],
    stretch: Option<SecurityEventsStretch>,
) -> Statement {
    let mut stmt = Statement::from_sql("SELECT ");
    stmt.push_sql(event_user_column(role));
    stmt.push_sql(" AS named, attributes[");
    stmt.push_param(ChParamType::String, hashed_user_attribute(role).to_string());
    stmt.push_sql("] AS hashed FROM ");
    stmt.push_identifier(database);
    stmt.push_sql(".");
    stmt.push_identifier(SECURITY_EVENTS_TABLE);
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    append_events_stretch(&mut stmt, stretch);
    stmt.push_sql(" AND ");
    append_holds_token(&mut stmt, role, tokens);
    stmt.push_sql(&format!(
        " GROUP BY named, hashed ORDER BY named, hashed LIMIT {MAX_NAMED_PAIRS_PER_ROLE}"
    ));
    stmt
}

/// `SecurityUserErasureEvents.findNamedPairs`.
pub async fn find_named_pairs(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    tokens: &[String],
    stretch: Option<SecurityEventsStretch>,
    settings: &QuerySettings,
) -> Result<Vec<SecurityUserErasurePair>, ClickHouseError> {
    let tokens = erasable_tokens(tokens);
    if tokens.is_empty() {
        return Ok(Vec::new());
    }
    let mut pairs: BTreeMap<(String, String), SecurityUserErasurePair> = BTreeMap::new();
    for role in SCRUBBED_USER_ROLES {
        let stmt =
            to_named_pairs_statement(clickhouse.database(), project_id, role, &tokens, stretch);
        let rows = clickhouse
            .query_statement_json_values(&stmt, settings)
            .await?;
        for row in rows {
            let named = read_text(row.get("named")).trim().to_string();
            let hashed = read_text(row.get("hashed")).trim().to_string();
            if !named.is_empty() && !hashed.is_empty() && named != hashed {
                pairs.insert(
                    (named.clone(), hashed.clone()),
                    SecurityUserErasurePair { named, hashed },
                );
            }
        }
    }
    Ok(pairs.into_values().collect())
}

/// Builds the count-named-events query (`toCountEventsStatement`).
pub fn to_count_events_statement(
    database: &str,
    project_id: Uuid,
    tokens: &[String],
    stretch: Option<SecurityEventsStretch>,
) -> Statement {
    let mut stmt = Statement::from_sql("SELECT count() AS namedEvents FROM ");
    stmt.push_identifier(database);
    stmt.push_sql(".");
    stmt.push_identifier(SECURITY_EVENTS_TABLE);
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    append_events_stretch(&mut stmt, stretch);
    stmt.push_sql(" AND (");
    for (idx, role) in SCRUBBED_USER_ROLES.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(" OR ");
        }
        append_holds_token(&mut stmt, *role, tokens);
    }
    stmt.push_sql(")");
    stmt
}

/// `SecurityUserErasureEvents.countNamedEvents`.
pub async fn count_named_events(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    tokens: &[String],
    stretch: Option<SecurityEventsStretch>,
    settings: &QuerySettings,
) -> Result<u64, ClickHouseError> {
    let tokens = erasable_tokens(tokens);
    if tokens.is_empty() {
        return Ok(0);
    }
    let stmt = to_count_events_statement(clickhouse.database(), project_id, &tokens, stretch);
    let rows = clickhouse
        .query_statement_json_values(&stmt, settings)
        .await?;
    Ok(rows.first().map_or(0, |r| read_u64(r.get("namedEvents"))))
}

/// Builds the events-by-hour query (`toEventsByHourStatement`).
pub fn to_events_by_hour_statement(
    database: &str,
    project_id: Uuid,
    from_ms: Option<i64>,
    limit: usize,
) -> Statement {
    let mut stmt = Statement::from_sql(format!(
        "SELECT intDiv(toUnixTimestamp64Milli(time), {HOUR_MS}) AS eventsHour, count() AS hourEvents FROM "
    ));
    stmt.push_identifier(database);
    stmt.push_sql(".");
    stmt.push_identifier(SECURITY_EVENTS_TABLE);
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    append_events_stretch(
        &mut stmt,
        Some(SecurityEventsStretch {
            from_ms,
            to_ms: None,
        }),
    );
    stmt.push_sql(" GROUP BY eventsHour ORDER BY eventsHour LIMIT ");
    stmt.push_param(ChParamType::UInt64, limit.max(1).to_string());
    stmt
}

/// `SecurityUserErasureEvents.countEventsByHour`.
pub async fn count_events_by_hour(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    from_ms: Option<i64>,
    limit: usize,
    settings: &QuerySettings,
) -> Result<SecurityEventsByHour, ClickHouseError> {
    let limit = limit.max(1);
    let stmt = to_events_by_hour_statement(clickhouse.database(), project_id, from_ms, limit);
    let rows = clickhouse
        .query_statement_json_values(&stmt, settings)
        .await?;
    let mut hours = Vec::with_capacity(rows.len());
    for row in &rows {
        let Some(hour) = read_i64(row.get("eventsHour")) else {
            continue;
        };
        let events = read_u64(row.get("hourEvents"));
        if events > 0 {
            hours.push(SecurityEventsHour {
                start_ms: hour.saturating_mul(HOUR_MS),
                events,
            });
        }
    }
    Ok(SecurityEventsByHour {
        hours,
        is_complete: rows.len() < limit,
    })
}

fn append_erased_attributes(stmt: &mut Statement, role: ScrubbedUserRole) {
    let hashed_as = hashed_user_attribute(role);
    let [hidden_key, scrubbed_key, _, _] = scrubbed_user_attributes(role);
    let erased_key = erased_user_attribute(role);
    let user_column = event_user_column(role);

    stmt.push_sql("mapUpdate(");
    if role == ScrubbedUserRole::Principal {
        stmt.push_sql(
            "mapApply((attributeKey, attributeValue) -> (attributeKey, if(attributeKey = ",
        );
        stmt.push_param(ChParamType::String, REQUEST_USER_ATTRIBUTE.to_string());
        stmt.push_sql(" AND attributeValue = ");
        stmt.push_sql(user_column);
        stmt.push_sql(", attributes[");
        stmt.push_param(ChParamType::String, hashed_as.to_string());
        stmt.push_sql(
            "], attributeValue)), mapFilter((attributeKey, attributeValue) -> attributeKey != ",
        );
        stmt.push_param(ChParamType::String, hashed_as.to_string());
        stmt.push_sql(", attributes))");
    } else {
        stmt.push_sql("mapFilter((attributeKey, attributeValue) -> attributeKey != ");
        stmt.push_param(ChParamType::String, hashed_as.to_string());
        stmt.push_sql(", attributes)");
    }

    stmt.push_sql(", map(");
    stmt.push_param(ChParamType::String, hidden_key.to_string());
    stmt.push_sql(", ");
    stmt.push_param(ChParamType::String, USER_HIDDEN_BY_SCRUB_RULE.to_string());
    stmt.push_sql(", ");
    stmt.push_param(ChParamType::String, scrubbed_key.to_string());
    stmt.push_sql(", attributes[");
    stmt.push_param(ChParamType::String, hashed_as.to_string());
    stmt.push_sql("], ");
    stmt.push_param(ChParamType::String, erased_key.to_string());
    stmt.push_sql(", ");
    stmt.push_param(ChParamType::String, USER_ERASED_ON_REQUEST.to_string());
    stmt.push_sql("))");
}

/// Builds the `ALTER TABLE ... UPDATE` statement that puts the Hash token back into
/// `SecurityEventItemV1Local` for `role` (`toUnnameEventsStatement`).
pub fn to_unname_events_statement(
    database: &str,
    cluster: &str,
    project_id: Uuid,
    role: ScrubbedUserRole,
    tokens: &[String],
) -> Statement {
    let hashed_as = hashed_user_attribute(role);
    let user_column = event_user_column(role);
    let mut stmt = Statement::from_sql("ALTER TABLE ");
    stmt.push_identifier(database);
    stmt.push_sql(".");
    stmt.push_identifier(SECURITY_EVENTS_LOCAL_TABLE);
    push_on_cluster(&mut stmt, cluster);
    stmt.push_sql(&format!(" UPDATE {user_column} = attributes["));
    stmt.push_param(ChParamType::String, hashed_as.to_string());
    stmt.push_sql("], observables = arrayDistinct(arrayConcat(arrayFilter(observable -> lowerUTF8(observable) != lowerUTF8(");
    stmt.push_sql(user_column);
    stmt.push_sql("), observables), [attributes[");
    stmt.push_param(ChParamType::String, hashed_as.to_string());
    stmt.push_sql("]])), attributes = ");
    append_erased_attributes(&mut stmt, role);
    stmt.push_sql(", attributeKeys = mapKeys(");
    append_erased_attributes(&mut stmt, role);
    stmt.push_sql(") WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND ");
    append_holds_token(&mut stmt, role, tokens);
    stmt
}

/// `SecurityUserErasureEvents.unnameEvents`: queues (or runs sync) the token-restoration update
/// for both principal and target roles.
pub async fn unname_events(
    clickhouse: &ClickHouseClient,
    cluster: &str,
    project_id: Uuid,
    tokens: &[String],
    sync_mutations: bool,
) -> Result<(), ClickHouseError> {
    let tokens = erasable_tokens(tokens);
    if tokens.is_empty() {
        return Ok(());
    }
    let settings = mutation_settings(sync_mutations);
    for role in SCRUBBED_USER_ROLES {
        let stmt =
            to_unname_events_statement(clickhouse.database(), cluster, project_id, role, &tokens);
        clickhouse.execute_statement(&stmt, &settings).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stretch_planning_splits_by_max_events_and_leaves_no_gap() {
        let by_hour = SecurityEventsByHour {
            hours: vec![
                SecurityEventsHour {
                    start_ms: 10 * HOUR_MS,
                    events: 6,
                },
                SecurityEventsHour {
                    start_ms: 11 * HOUR_MS,
                    events: 5,
                },
                SecurityEventsHour {
                    start_ms: 12 * HOUR_MS,
                    events: 4,
                },
            ],
            is_complete: true,
        };
        let first = plan_events_stretch(None, &by_hour, 10);
        assert_eq!(first.from_ms, None);
        assert_eq!(first.to_ms, Some(11 * HOUR_MS));
        let second = plan_events_stretch(first.to_ms, &by_hour, 10);
        assert_eq!(second.from_ms, Some(11 * HOUR_MS));
        assert_eq!(second.to_ms, None);
    }

    #[test]
    fn unname_statement_contains_only_tokens_and_never_plaintext_names() {
        let stmt = to_unname_events_statement(
            "oneuptime",
            "oneuptime",
            Uuid::nil(),
            ScrubbedUserRole::Principal,
            &["[HASHED:0123456789abcdef]".to_string()],
        );
        let sql = &stmt.sql;
        assert!(sql.contains("ALTER TABLE"));
        assert!(stmt
            .params
            .values()
            .any(|v| v == SECURITY_EVENTS_LOCAL_TABLE));
        assert!(sql.contains("ON CLUSTER 'oneuptime' UPDATE principalUser = attributes["));
        assert!(sql.contains("mapUpdate("));
        assert!(sql.contains("attributeKeys = mapKeys("));
        assert!(!sql.contains("alice@example.com"));
    }

    #[test]
    fn a_clusters_name_stays_one_literal() {
        let mut stmt = Statement::new();
        push_on_cluster(&mut stmt, r"one\'up\");
        assert_eq!(stmt.sql, r" ON CLUSTER 'one\\\'up\\'");

        let mut stmt = Statement::new();
        push_on_cluster(&mut stmt, "");
        assert_eq!(stmt.sql, "");
    }
}
