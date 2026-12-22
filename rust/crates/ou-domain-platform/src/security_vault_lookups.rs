//! Security Events vault lookups and scrub-rule naming (`SecurityAddressVaultLookup.ts`,
//! `SecurityUserVaultLookup.ts`, `ScrubbedClientAddresses.ts`, `#10395`, `#10397`, `#10419`,
//! `#10632`, `#10908`).
//!
//! Runs on each page of scanned log or trace security events after request follow-up and before
//! threat-intel enrichment:
//! 1. [`name_hashed_addresses`]: resolves 16-hex Hash tokens in `SecurityAddressVaultV1` (last
//!    30 days, refusing collisions with 2+ distinct addresses and checking
//!    `can_name_resolved_client_address` against the project's trusted proxies).
//! 2. [`name_hashed_users`]: resolves 16-hex Hash tokens in `SecurityUserVaultV1` (last 30 days,
//!    refusing collisions and fail-closed refusing any token of an open/completed
//!    `SecurityUserErasureRequest` via `security_user_erasure::erased_tokens`).
//! 3. [`name_scrub_rules`]: names the first enabled IP-address `LogScrubRule` or `TraceScrubRule`
//!    that explains each address that remains hidden.

use crate::security_trusted_proxies::trusted_proxies_of;
use crate::security_user_erasure::erased_tokens::get_erased_tokens;
use chrono::{Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, to_array_text, ChParamType, ClickHouseClient, QuerySettings,
    Statement,
};
use ou_security::log_parsers::client_address_trust::{
    can_name_resolved_client_address, TrustedProxies,
};
use ou_security::log_parsers::js::js_trim;
use ou_security::log_parsers::log_line::SECURITY_LOG_RESOURCE_ID_ATTRIBUTE;
use ou_security::log_parsers::scrubbed::{
    clear_address_scrubbed, find_all_hash_tokens, find_scrub_rule_that_hid, is_address_vault_token,
    name_address_scrub_rule, name_hashed_event_user, read_hidden_address, AddressScrubRule,
    HiddenAddress, ScrubbedAddressRole, ScrubbedAddressSignal, ScrubbedUserRole,
    SCRUBBED_ADDRESS_ROLES, SCRUBBED_USER_ROLES,
};
use ou_security::log_parsers::web_attack::request_attributes;
use ou_security::normalized_event::NormalizedEvent;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

/// Retention window for `SecurityAddressVaultV1` and `SecurityUserVaultV1` (30 days).
pub const SECURITY_VAULT_RETENTION_IN_DAYS: i64 = 30;
/// Maximum tokens per address/user vault query (`MAX_TOKENS_PER_VAULT_LOOKUP`).
pub const MAX_TOKENS_PER_VAULT_LOOKUP: usize = 2000;
/// Timeout for point vault lookups in seconds (`VAULT_LOOKUP_TIME_LIMIT_IN_SECONDS`).
pub const VAULT_LOOKUP_TIME_LIMIT_IN_SECONDS: u32 = 10;
/// Cache TTL for enabled IP-address scrub rules (`ADDRESS_SCRUB_RULES_CACHE_TTL_MS`).
const ADDRESS_SCRUB_RULES_CACHE_TTL: StdDuration = StdDuration::from_secs(60);
const MAX_CACHED_RULE_KEYS: usize = 10_000;
/// Pattern type for IP address scrub rules (`LogScrubPatternType.IPAddress`).
const IP_ADDRESS_PATTERN_TYPE: &str = "ipAddress";

type ScrubRuleCacheMap = HashMap<(Uuid, ScrubbedAddressSignal), (Instant, Vec<AddressScrubRule>)>;

static SCRUB_RULE_CACHE: LazyLock<Mutex<ScrubRuleCacheMap>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Clears the in-process cache of IP-address scrub rules (for tests).
pub fn clear_scrub_rule_cache() {
    SCRUB_RULE_CACHE.lock().clear();
}

fn add_observable_ci(event: &mut NormalizedEvent, value: &str) {
    let lower = value.to_ascii_lowercase();
    if !event
        .observables
        .iter()
        .any(|existing| existing.to_ascii_lowercase() == lower)
    {
        event.observables.push(value.to_owned());
    }
}

// ============================================================================
// 1. SecurityAddressVaultLookup
// ============================================================================

fn address_for_role(event: &NormalizedEvent, role: ScrubbedAddressRole) -> &str {
    match role {
        ScrubbedAddressRole::Principal => &event.principal_ip,
        ScrubbedAddressRole::Target => &event.target_ip,
    }
}

/// Returns the vault Hash token hiding `role` on `event`, if any (`readVaultTokenOf`).
pub fn read_vault_token_of(event: &NormalizedEvent, role: ScrubbedAddressRole) -> Option<String> {
    let hidden = read_hidden_address(address_for_role(event, role), &event.attributes, role)?;
    if is_address_vault_token(hidden.kind, &hidden.value) {
        Some(hidden.value)
    } else {
        None
    }
}

/// Applies a resolved address from the vault onto `event.principal_ip` (`nameVaultAddress`).
pub fn name_vault_address(event: &mut NormalizedEvent, address: &str) {
    event.principal_ip = address.to_owned();
    event.attributes.insert(
        request_attributes::CLIENT_ADDRESS.to_owned(),
        Value::String(address.to_owned()),
    );
    add_observable_ci(event, address);
    clear_address_scrubbed(&mut event.attributes, ScrubbedAddressRole::Principal);
}

/// Applies a resolved destination address from the vault onto `event.target_ip`
/// (`nameVaultTargetAddress`).
pub fn name_vault_target_address(event: &mut NormalizedEvent, address: &str) {
    event.target_ip = address.to_owned();
    add_observable_ci(event, address);
    clear_address_scrubbed(&mut event.attributes, ScrubbedAddressRole::Target);
}

async fn find_addresses_of_tokens(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    tokens: &[String],
) -> Result<HashMap<String, String>, String> {
    let mut distinct: Vec<String> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for tok in tokens {
        if seen.insert(tok.as_str()) {
            distinct.push(tok.clone());
            if distinct.len() >= MAX_TOKENS_PER_VAULT_LOOKUP {
                break;
            }
        }
    }
    if distinct.is_empty() {
        return Ok(HashMap::new());
    }

    let seen_after = Utc::now() - Duration::days(SECURITY_VAULT_RETENTION_IN_DAYS);
    let mut stmt =
        Statement::from_sql("SELECT token, groupUniqArray(2)(address) AS vaultAddresses FROM ");
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".SecurityAddressVaultV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND token IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(&distinct));
    stmt.push_sql(" AND lastSeenAt >= ");
    stmt.push_param(ChParamType::String, format_clickhouse_datetime(seen_after));
    stmt.push_sql(" GROUP BY token");

    let mut settings = QuerySettings::background();
    settings.max_execution_time_secs = Some(VAULT_LOOKUP_TIME_LIMIT_IN_SECONDS);
    let rows = clickhouse
        .query_statement_json_values(&stmt, &settings)
        .await
        .map_err(|e| format!("SecurityAddressVaultV1 lookup failed: {e}"))?;

    let mut out = HashMap::new();
    for row in &rows {
        let Some(token) = row.get("token").and_then(Value::as_str) else {
            continue;
        };
        let Some(arr) = row.get("vaultAddresses").and_then(Value::as_array) else {
            continue;
        };
        // Only a unique 1:1 mapping names the address; 2+ distinct addresses means collision.
        if arr.len() == 1 {
            if let Some(addr) = arr[0].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                out.insert(token.to_owned(), addr.to_owned());
            }
        }
    }
    Ok(out)
}

/// Resolves every Hash-rule client and destination address token on `events` from
/// `SecurityAddressVaultV1` in one query (`SecurityAddressVaultLookup.nameHashedAddresses`).
/// Returns how many addresses were named; never fails the caller.
pub async fn name_hashed_addresses(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    events: &mut [NormalizedEvent],
) -> usize {
    let mut pending: Vec<(usize, ScrubbedAddressRole, String)> = Vec::new();
    for (idx, event) in events.iter().enumerate() {
        for role in SCRUBBED_ADDRESS_ROLES {
            if let Some(token) = read_vault_token_of(event, role) {
                pending.push((idx, role, token));
            }
        }
    }
    if pending.is_empty() {
        return 0;
    }

    let tokens: Vec<String> = pending.iter().map(|(_, _, t)| t.clone()).collect();
    let addresses = match find_addresses_of_tokens(clickhouse, project_id, &tokens).await {
        Ok(map) => map,
        Err(error) => {
            tracing::warn!(
                %project_id,
                %error,
                "SecurityAddressVaultLookup: could not look up hashed addresses; events keep scrub markers"
            );
            return 0;
        }
    };

    let mut proxies: Option<TrustedProxies> = None;
    let mut named = 0usize;

    for (idx, role, token) in pending {
        let Some(address) = addresses.get(&token) else {
            continue;
        };
        if role == ScrubbedAddressRole::Target {
            name_vault_target_address(&mut events[idx], address);
            named += 1;
            continue;
        }
        let trusted = match &proxies {
            Some(p) => p,
            None => {
                let loaded = trusted_proxies_of(deps, project_id).await;
                proxies = Some(loaded);
                match &proxies {
                    Some(p) => p,
                    None => continue,
                }
            }
        };
        if can_name_resolved_client_address(&events[idx].attributes, address, Some(trusted)) {
            name_vault_address(&mut events[idx], address);
            named += 1;
        }
    }

    named
}

// ============================================================================
// 2. SecurityUserVaultLookup
// ============================================================================

/// Replaces every `[HASHED:<16hex>]` token inside `hashed` using `users`; returns `None` if any
/// token is missing from `users` (`nameHashedUser`).
pub fn name_hashed_user(hashed: &str, users: &HashMap<String, String>) -> Option<String> {
    let tokens = find_all_hash_tokens(hashed);
    if tokens.is_empty() {
        return None;
    }
    let mut named = hashed.to_owned();
    for token in &tokens {
        let user = users.get(token)?;
        named = named.replace(token, user);
    }
    let trimmed = js_trim(&named);
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

async fn find_users_of_tokens(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    tokens: &[String],
) -> Result<HashMap<String, String>, String> {
    let mut distinct: Vec<String> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for tok in tokens {
        if seen.insert(tok.as_str()) {
            distinct.push(tok.clone());
            if distinct.len() >= MAX_TOKENS_PER_VAULT_LOOKUP {
                break;
            }
        }
    }
    if distinct.is_empty() {
        return Ok(HashMap::new());
    }

    let seen_after = Utc::now() - Duration::days(SECURITY_VAULT_RETENTION_IN_DAYS);
    let mut stmt =
        Statement::from_sql("SELECT token, groupUniqArray(2)(userValue) AS vaultUsers FROM ");
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".SecurityUserVaultV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND token IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(&distinct));
    stmt.push_sql(" AND lastSeenAt >= ");
    stmt.push_param(ChParamType::String, format_clickhouse_datetime(seen_after));
    stmt.push_sql(" GROUP BY token");

    let mut settings = QuerySettings::background();
    settings.max_execution_time_secs = Some(VAULT_LOOKUP_TIME_LIMIT_IN_SECONDS);
    let rows = clickhouse
        .query_statement_json_values(&stmt, &settings)
        .await
        .map_err(|e| format!("SecurityUserVaultV1 lookup failed: {e}"))?;

    let mut out = HashMap::new();
    for row in &rows {
        let Some(token) = row.get("token").and_then(Value::as_str) else {
            continue;
        };
        let Some(arr) = row.get("vaultUsers").and_then(Value::as_array) else {
            continue;
        };
        if arr.len() == 1 {
            if let Some(user) = arr[0].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                out.insert(token.to_owned(), user.to_owned());
            }
        }
    }
    Ok(out)
}

/// Resolves every Hash-rule principal and target user token on `events` from
/// `SecurityUserVaultV1`, respecting erased tokens fail-closed
/// (`SecurityUserVaultLookup.nameHashedUsers`). Returns how many users were named.
pub async fn name_hashed_users(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    events: &mut [NormalizedEvent],
) -> usize {
    let mut pending: Vec<(usize, ScrubbedUserRole, String, Vec<String>)> = Vec::new();
    for (idx, event) in events.iter().enumerate() {
        for role in SCRUBBED_USER_ROLES {
            let hashed = match role {
                ScrubbedUserRole::Principal => js_trim(&event.principal_user),
                ScrubbedUserRole::Target => js_trim(&event.target_user),
            };
            let tokens = find_all_hash_tokens(hashed);
            if !tokens.is_empty() {
                pending.push((idx, role, hashed.to_owned(), tokens));
            }
        }
    }
    if pending.is_empty() {
        return 0;
    }

    // Fail-closed: if erased tokens cannot be read from Postgres, name nobody (#10908).
    let Some(erased) = get_erased_tokens(pool, project_id).await else {
        return 0;
    };

    let nameable: Vec<(usize, ScrubbedUserRole, String, Vec<String>)> = pending
        .into_iter()
        .filter(|(_, _, _, tokens)| !tokens.iter().any(|tok| erased.contains(tok)))
        .collect();
    if nameable.is_empty() {
        return 0;
    }

    let lookup_tokens: Vec<String> = nameable
        .iter()
        .flat_map(|(_, _, _, toks)| toks.iter().cloned())
        .collect();
    let users = match find_users_of_tokens(clickhouse, project_id, &lookup_tokens).await {
        Ok(map) => map,
        Err(error) => {
            tracing::warn!(
                %project_id,
                %error,
                "SecurityUserVaultLookup: could not look up hashed users; events keep tokens"
            );
            return 0;
        }
    };

    let mut named = 0usize;
    for (idx, role, hashed, _) in nameable {
        let Some(user) = name_hashed_user(&hashed, &users) else {
            continue;
        };
        name_hashed_event_user(&mut events[idx], role, &hashed, &user);
        named += 1;
    }

    named
}

// ============================================================================
// 3. ScrubbedClientAddresses
// ============================================================================

async fn load_address_scrub_rules(
    pool: &PgPool,
    project_id: Uuid,
    signal: ScrubbedAddressSignal,
) -> Result<Vec<AddressScrubRule>, String> {
    let table = match signal {
        ScrubbedAddressSignal::Log => "LogScrubRule",
        ScrubbedAddressSignal::Trace => "TraceScrubRule",
    };
    let sql = format!(
        r#"SELECT "_id", "name", "patternType", "scrubAction", "fieldsToScrub", "serviceId"
           FROM "{table}"
           WHERE "projectId" = $1
             AND "isEnabled" = true
             AND "patternType" = $2
             AND "deletedAt" IS NULL
           ORDER BY "sortOrder" ASC NULLS LAST, "createdAt" ASC
           LIMIT 500"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(IP_ADDRESS_PATTERN_TYPE)
        .fetch_all(pool)
        .await
        .map_err(|e| format!("Failed to read {table} IP rules: {e}"))?;

    let mut rules = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let service_id: Option<String> = row
            .try_get::<Option<Uuid>, _>("serviceId")
            .ok()
            .flatten()
            .map(|u| u.to_string().to_ascii_lowercase());
        rules.push(AddressScrubRule {
            id: id.to_string(),
            name: row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .unwrap_or_default(),
            pattern_type: row
                .try_get::<Option<String>, _>("patternType")
                .ok()
                .flatten()
                .unwrap_or_default(),
            scrub_action: row
                .try_get::<Option<String>, _>("scrubAction")
                .ok()
                .flatten()
                .unwrap_or_default(),
            fields_to_scrub: row
                .try_get::<Option<String>, _>("fieldsToScrub")
                .ok()
                .flatten()
                .unwrap_or_default(),
            service_id,
        });
    }
    Ok(rules)
}

async fn get_cached_address_scrub_rules(
    pool: &PgPool,
    project_id: Uuid,
    signal: ScrubbedAddressSignal,
) -> Result<Vec<AddressScrubRule>, String> {
    if let Some((cached_at, rules)) = SCRUB_RULE_CACHE.lock().get(&(project_id, signal)) {
        if cached_at.elapsed() < ADDRESS_SCRUB_RULES_CACHE_TTL {
            return Ok(rules.clone());
        }
    }
    let rules = load_address_scrub_rules(pool, project_id, signal).await?;
    let mut guard = SCRUB_RULE_CACHE.lock();
    if guard.len() >= MAX_CACHED_RULE_KEYS {
        guard.retain(|_, (cached_at, _)| cached_at.elapsed() < ADDRESS_SCRUB_RULES_CACHE_TTL);
    }
    guard.insert((project_id, signal), (Instant::now(), rules.clone()));
    Ok(rules)
}

fn read_record_service_id(event: &NormalizedEvent) -> Option<String> {
    event
        .attributes
        .get(SECURITY_LOG_RESOURCE_ID_ATTRIBUTE)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
}

/// Names the enabled IP-address scrub rule that explains each hidden address on `events`
/// (`ScrubbedClientAddresses.nameScrubRules`). Never fails the caller.
pub async fn name_scrub_rules(pool: &PgPool, project_id: Uuid, events: &mut [NormalizedEvent]) {
    let mut hidden: Vec<(usize, ScrubbedAddressRole, HiddenAddress)> = Vec::new();
    for (idx, event) in events.iter().enumerate() {
        for role in SCRUBBED_ADDRESS_ROLES {
            if let Some(addr) =
                read_hidden_address(address_for_role(event, role), &event.attributes, role)
            {
                if addr.place.is_some() && addr.signal.is_some() {
                    hidden.push((idx, role, addr));
                }
            }
        }
    }
    if hidden.is_empty() {
        return;
    }

    let mut rules_by_signal: HashMap<ScrubbedAddressSignal, Vec<AddressScrubRule>> = HashMap::new();
    for signal in [ScrubbedAddressSignal::Log, ScrubbedAddressSignal::Trace] {
        if !hidden
            .iter()
            .any(|(_, _, addr)| addr.signal == Some(signal))
        {
            continue;
        }
        match get_cached_address_scrub_rules(pool, project_id, signal).await {
            Ok(rules) => {
                rules_by_signal.insert(signal, rules);
            }
            Err(error) => {
                tracing::warn!(
                    %project_id,
                    ?signal,
                    %error,
                    "ScrubbedClientAddresses: could not read scrub rules; hidden addresses remain unnamed"
                );
            }
        }
    }

    for (idx, role, addr) in hidden {
        let (Some(signal), Some(place)) = (addr.signal, addr.place) else {
            continue;
        };
        let Some(rules) = rules_by_signal.get(&signal) else {
            continue;
        };
        let service_id = read_record_service_id(&events[idx]);
        if let Some(rule) = find_scrub_rule_that_hid(rules, addr.kind, place, service_id.as_deref())
        {
            name_address_scrub_rule(&mut events[idx].attributes, role, &rule.id, &rule.name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_hashed_user_replaces_single_and_compound_tokens_or_returns_none_if_incomplete() {
        let mut users = HashMap::new();
        users.insert(
            "[HASHED:0123456789abcdef]".to_owned(),
            "alice@example.com".to_owned(),
        );
        users.insert("[HASHED:fedcba9876543210]".to_owned(), "org-7".to_owned());

        assert_eq!(
            name_hashed_user("[HASHED:0123456789abcdef]", &users).as_deref(),
            Some("alice@example.com")
        );
        assert_eq!(
            name_hashed_user("auth0|[HASHED:0123456789abcdef]", &users).as_deref(),
            Some("auth0|alice@example.com")
        );
        assert_eq!(
            name_hashed_user(
                "[HASHED:fedcba9876543210]/[HASHED:0123456789abcdef]",
                &users
            )
            .as_deref(),
            Some("org-7/alice@example.com")
        );
        assert_eq!(
            name_hashed_user(
                "[HASHED:0123456789abcdef]/[HASHED:aaaaaaaaaaaaaaaa]",
                &users
            ),
            None
        );
        assert_eq!(name_hashed_user("plain-user", &users), None);
    }
}
