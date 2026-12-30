//! Whether ClickHouse is still applying what an erasure told it
//! (`SecurityUserErasureMutations.ts`, #12246).
//!
//! Queries `clusterAllReplicas(<cluster>, system.mutations)` for pending (`is_done = 0 AND
//! is_killed = 0`) mutations on the erasure's local tables whose command names any of the
//! request's tokens (never PII). Fails open to `false` if the query errors, so the erasure falls
//! back to checking events directly.

use ou_db_ch::{
    to_array_text, ChParamType, ClickHouseClient, QuerySettings, Statement, TimeoutOverflowMode,
};
use ou_security::log_parsers::scrubbed::is_current_scrub_hash_token;
use std::collections::HashSet;

/// Timeout for reading `system.mutations` (`PENDING_MUTATIONS_READ_TIME_LIMIT_IN_SECONDS`).
pub const PENDING_MUTATIONS_READ_TIME_LIMIT_IN_SECONDS: u32 = 30;

/// Cap on tokens in one `multiSearchAny` call (`MAX_PENDING_MUTATION_TOKENS`).
pub const MAX_PENDING_MUTATION_TOKENS: usize = 255;

fn erasable_tokens(tokens: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for tok in tokens {
        if is_current_scrub_hash_token(tok) && seen.insert(tok.clone()) {
            out.push(tok.clone());
            if out.len() >= MAX_PENDING_MUTATION_TOKENS {
                break;
            }
        }
    }
    out
}

/// Builds the `clusterAllReplicas(<cluster>, system.mutations)` pending-mutation count query.
pub fn to_pending_statement(
    database: &str,
    cluster: &str,
    tables: &[&str],
    tokens: &[String],
    max_age_in_seconds: u64,
) -> Statement {
    let table_names: Vec<String> = tables.iter().map(|t| (*t).to_string()).collect();
    let mut stmt =
        Statement::from_sql("SELECT count() AS pendingMutations FROM clusterAllReplicas(");
    stmt.push_param(ChParamType::String, cluster.to_string());
    stmt.push_sql(", system.mutations) WHERE database = ");
    stmt.push_param(ChParamType::String, database.to_string());
    stmt.push_sql(" AND table IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(&table_names));
    stmt.push_sql(" AND is_done = 0 AND is_killed = 0 AND create_time > now() - toIntervalSecond(");
    stmt.push_param(ChParamType::UInt64, max_age_in_seconds.max(1).to_string());
    stmt.push_sql(") AND multiSearchAny(command, ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(tokens));
    stmt.push_sql(")");
    stmt
}

/// Returns `true` if any replica still has a pending erasure mutation naming one of `tokens`.
pub async fn is_any_pending(
    clickhouse: &ClickHouseClient,
    cluster: &str,
    tables: &[&str],
    tokens: &[String],
    max_age_in_seconds: u64,
) -> bool {
    let tokens = erasable_tokens(tokens);
    if tokens.is_empty() || tables.is_empty() {
        return false;
    }

    let stmt = to_pending_statement(
        clickhouse.database(),
        cluster,
        tables,
        &tokens,
        max_age_in_seconds,
    );
    let settings = QuerySettings {
        max_execution_time_secs: Some(PENDING_MUTATIONS_READ_TIME_LIMIT_IN_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };

    match clickhouse
        .query_statement_json_values(&stmt, &settings)
        .await
    {
        Ok(rows) => {
            let count = rows
                .first()
                .and_then(|r| r.get("pendingMutations"))
                .and_then(|v| {
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
                })
                .unwrap_or(0);
            count > 0
        }
        Err(error) => {
            tracing::warn!(
                %error,
                "SecurityUserErasureMutations: could not read pending mutations; proceeding to check events directly"
            );
            false
        }
    }
}
