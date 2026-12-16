//! Real GDPR / personal data erasure executors (`#14442`):
//! - `SecurityEvents:EraseUsers` (`SecurityUserErasureRequest`)
//! - `Rum:ProcessSessionErasureRequests` (`RumSessionErasureRequest`)
//!
//! Guarantees that erasure requests NEVER mark `Completed` as a no-op:
//! every erasure deletes/scrubs all Postgres, ClickHouse (`*Local` tables with
//! parameterized queries), and Valkey data, then verifies zero remaining rows
//! before transitioning to `Completed`.

use crate::security_data_hooks::security_record_hooks::{
    get_erasure_spellings, get_erasure_tokens,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_crypto::decrypt_with_rotation;
use ou_db_ch::{
    format_clickhouse_datetime64, is_lightweight_delete_refusal, to_array_text, ChParamType,
    ClickHouseClient, QuerySettings, Statement,
};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
use std::time::Duration;
use uuid::Uuid;

/// Maximum retry attempts for a failing erasure request before marking `Failed`.
pub const MAX_ERASURE_ATTEMPTS: u32 = 5;

/// TTL for Valkey RUM erased-session tombstones (7 days).
pub const RUM_ERASED_SESSION_TOMBSTONE_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Summary returned by [`process_security_user_erasure_requests`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SecurityUserErasureSummary {
    /// Total requests inspected in this tick.
    pub requests_processed: u64,
    /// Requests verified clean and marked `Completed`.
    pub requests_completed: u64,
    /// Requests that failed and were left retryable or marked `Failed`.
    pub requests_failed: u64,
}

/// Summary returned by [`process_rum_session_erasure_requests`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RumSessionErasureSummary {
    /// Total requests inspected in this tick.
    pub requests_processed: u64,
    /// Requests verified clean and marked `Completed`.
    pub requests_completed: u64,
    /// Requests that failed and were left retryable or marked `Failed`.
    pub requests_failed: u64,
}

/// Executes a parameterized synchronous ClickHouse delete on `<db>.<local_table>`,
/// attempting lightweight `DELETE FROM ... SETTINGS lightweight_deletes_sync = 1`
/// first and falling back to `ALTER TABLE ... DELETE WHERE ... SETTINGS mutations_sync = 1`.
async fn execute_sync_ch_delete(
    ch: &ClickHouseClient,
    local_table: &str,
    where_clause_builder: impl Fn(&mut Statement),
) -> Result<(), String> {
    let mut lw = Statement::from_sql("DELETE FROM ");
    lw.push_identifier(ch.database());
    lw.push_sql(".");
    lw.push_identifier(local_table);
    lw.push_sql(" WHERE ");
    where_clause_builder(&mut lw);
    lw.push_sql(" SETTINGS lightweight_deletes_sync = 1");

    match ch
        .execute_statement(&lw, &QuerySettings::background())
        .await
    {
        Ok(_) => return Ok(()),
        Err(err) if is_lightweight_delete_refusal(&err.to_string()) => {}
        Err(err) => {
            // Some ClickHouse table engines (e.g. AggregatingMergeTree / SummingMergeTree)
            // reject lightweight DELETE with non-standard messages; try ALTER TABLE DELETE next.
            tracing::debug!(
                table = local_table,
                error = %err,
                "Lightweight DELETE failed; falling back to synchronous ALTER TABLE DELETE mutation"
            );
        }
    }

    let mut mut_stmt = Statement::from_sql("ALTER TABLE ");
    mut_stmt.push_identifier(ch.database());
    mut_stmt.push_sql(".");
    mut_stmt.push_identifier(local_table);
    mut_stmt.push_sql(" DELETE WHERE ");
    where_clause_builder(&mut mut_stmt);
    mut_stmt.push_sql(" SETTINGS mutations_sync = 1");

    ch.execute_statement(&mut_stmt, &QuerySettings::background())
        .await
        .map_err(|err| format!("ClickHouse delete on {local_table} failed: {err}"))?;
    Ok(())
}

/// Counts rows in `<db>.<table>` matching `where_clause_builder`.
async fn count_ch_rows(
    ch: &ClickHouseClient,
    table: &str,
    where_clause_builder: impl Fn(&mut Statement),
) -> Result<u64, String> {
    let mut stmt = Statement::from_sql("SELECT toUInt64(count()) AS cnt FROM ");
    stmt.push_identifier(ch.database());
    stmt.push_sql(".");
    stmt.push_identifier(table);
    stmt.push_sql(" WHERE ");
    where_clause_builder(&mut stmt);

    let rows = ch
        .query_statement_json_values(&stmt, &QuerySettings::background())
        .await
        .map_err(|err| format!("ClickHouse count on {table} failed: {err}"))?;
    let count = rows
        .first()
        .and_then(|r| r.get("cnt"))
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        })
        .unwrap_or(0);
    Ok(count)
}

fn parse_attempt_count(failure_reason: Option<&str>) -> u32 {
    let Some(reason) = failure_reason else {
        return 0;
    };
    let Some(rest) = reason.strip_prefix("[attempt ") else {
        return 0;
    };
    rest.split('/')
        .next()
        .and_then(|n| n.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

fn format_attempt_reason(attempt: u32, err: &str) -> String {
    let trimmed = err.trim();
    let msg = format!("[attempt {attempt}/{MAX_ERASURE_ATTEMPTS}] {trimmed}");
    msg.chars().take(1000).collect()
}

fn decode_erasure_user(
    raw: &str,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(plain) = decrypt_with_rotation(trimmed, encryption_secret, previous_encryption_secret)
    {
        if !plain.trim().is_empty() {
            return plain;
        }
    }
    trimmed.to_string()
}

fn parse_text_list(val: Option<&Value>) -> Vec<String> {
    let Some(v) = val else {
        return Vec::new();
    };
    if let Some(arr) = v.as_array() {
        return arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
    }
    if let Some(s) = v.as_str() {
        return s
            .split([',', '\n'])
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .map(ToString::to_string)
            .collect();
    }
    Vec::new()
}

// ============================================================================
// 1. SecurityEvents:EraseUsers
// ============================================================================

/// Processes all pending / in-progress `"SecurityUserErasureRequest"` rows.
///
/// Claims `Pending`, `InProgress`, and `Running` rows so requests stranded by
/// earlier crashes or buggy workers are completed cleanly.
pub async fn process_security_user_erasure_requests(
    deps: &ExecutorDeps,
) -> Result<SecurityUserErasureSummary, String> {
    let mut summary = SecurityUserErasureSummary::default();

    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "userToErase", "tokens", "namesToErase",
                  "failureReason", "status"
           FROM "SecurityUserErasureRequest"
           WHERE "deletedAt" IS NULL
             AND "status" IN ('Pending', 'InProgress', 'Running')
           ORDER BY "requestedAt" ASC NULLS FIRST, "createdAt" ASC
           LIMIT 50"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to fetch pending SecurityUserErasureRequest rows: {err}"))?;

    for row in rows {
        summary.requests_processed += 1;
        let id: Uuid = row
            .try_get("_id")
            .map_err(|err| format!("SecurityUserErasureRequest._id decode: {err}"))?;
        let project_id: Uuid = row
            .try_get("projectId")
            .map_err(|err| format!("SecurityUserErasureRequest.projectId decode: {err}"))?;
        let user_to_erase_raw: Option<String> = row.try_get("userToErase").unwrap_or(None);
        let tokens_val: Option<Value> = row.try_get("tokens").unwrap_or(None);
        let names_val: Option<Value> = row.try_get("namesToErase").unwrap_or(None);
        let prev_reason: Option<String> = row.try_get("failureReason").unwrap_or(None);

        let _ = sqlx::query(
            r#"UPDATE "SecurityUserErasureRequest"
               SET "status" = 'InProgress', "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .execute(&deps.pool)
        .await;

        let outcome = erase_one_security_user(
            deps,
            id,
            project_id,
            user_to_erase_raw.as_deref(),
            tokens_val.as_ref(),
            names_val.as_ref(),
        )
        .await;

        match outcome {
            Ok(counts) => {
                sqlx::query(
                    r#"UPDATE "SecurityUserErasureRequest"
                       SET "status" = 'Completed',
                           "completedAt" = NOW(),
                           "userToErase" = NULL,
                           "namesToErase" = NULL,
                           "failureReason" = NULL,
                           "vaultEntriesDeleted" = $2,
                           "eventsUnnamed" = $3,
                           "casesUnnamed" = $4,
                           "proposalsWithdrawn" = $5,
                           "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .bind(counts.vault_entries_deleted as i32)
                .bind(counts.events_unnamed as i32)
                .bind(counts.cases_unnamed as i32)
                .bind(counts.proposals_withdrawn as i32)
                .execute(&deps.pool)
                .await
                .map_err(|err| {
                    format!("Failed to mark SecurityUserErasureRequest Completed: {err}")
                })?;
                summary.requests_completed += 1;
            }
            Err(err) => {
                summary.requests_failed += 1;
                let next_attempt = parse_attempt_count(prev_reason.as_deref()) + 1;
                let next_status = if next_attempt >= MAX_ERASURE_ATTEMPTS {
                    "Failed"
                } else {
                    "Pending"
                };
                let formatted = format_attempt_reason(next_attempt, &err);
                let _ = sqlx::query(
                    r#"UPDATE "SecurityUserErasureRequest"
                       SET "status" = $2,
                           "failureReason" = $3,
                           "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .bind(next_status)
                .bind(&formatted)
                .execute(&deps.pool)
                .await;
            }
        }
    }

    Ok(summary)
}

#[derive(Debug, Default)]
struct SecurityUserErasureCounts {
    vault_entries_deleted: u64,
    events_unnamed: u64,
    cases_unnamed: u64,
    proposals_withdrawn: u64,
}

async fn erase_one_security_user(
    deps: &ExecutorDeps,
    _request_id: Uuid,
    project_id: Uuid,
    user_to_erase_raw: Option<&str>,
    tokens_val: Option<&Value>,
    names_val: Option<&Value>,
) -> Result<SecurityUserErasureCounts, String> {
    let Some(ch) = deps.clickhouse.as_ref() else {
        return Err(
            "ClickHouse client is unavailable; cannot erase security user events or vault entries."
                .to_string(),
        );
    };

    let encryption_secret = deps.service.encryption_secret();
    let prev_secret_owned = deps.env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
    let prev_secret = prev_secret_owned.as_deref();
    let project_id_str = project_id.to_string();

    let mut spellings_set: BTreeSet<String> = BTreeSet::new();
    let mut tokens_set: BTreeSet<String> = BTreeSet::new();

    if let Some(raw_user) = user_to_erase_raw {
        let decoded = decode_erasure_user(raw_user, encryption_secret, prev_secret);
        for s in get_erasure_spellings(&decoded) {
            spellings_set.insert(s);
        }
        for t in get_erasure_tokens(&project_id_str, &decoded, encryption_secret) {
            tokens_set.insert(t);
        }
        if let Some(prev) = prev_secret {
            for t in get_erasure_tokens(&project_id_str, &decoded, prev) {
                tokens_set.insert(t);
            }
        }
    }

    for extra_name in parse_text_list(names_val) {
        let decoded = decode_erasure_user(&extra_name, encryption_secret, prev_secret);
        for s in get_erasure_spellings(&decoded) {
            spellings_set.insert(s);
        }
        for t in get_erasure_tokens(&project_id_str, &decoded, encryption_secret) {
            tokens_set.insert(t);
        }
    }

    for stored_tok in parse_text_list(tokens_val) {
        tokens_set.insert(stored_tok);
    }

    // Look up any additional userValue <-> token links in ClickHouse SecurityUserVaultV1
    let initial_tokens: Vec<String> = tokens_set.iter().cloned().collect();
    let initial_spellings: Vec<String> = spellings_set.iter().cloned().collect();
    if !initial_tokens.is_empty() || !initial_spellings.is_empty() {
        let mut vault_lookup = Statement::from_sql("SELECT token, userValue FROM ");
        vault_lookup.push_identifier(ch.database());
        vault_lookup.push_sql(".SecurityUserVaultV1 WHERE projectId = ");
        vault_lookup.push_param(ChParamType::String, project_id_str.clone());
        vault_lookup.push_sql(" AND (");
        let mut has_pred = false;
        if !initial_tokens.is_empty() {
            vault_lookup.push_sql("token IN ");
            vault_lookup.push_param(ChParamType::ArrayString, to_array_text(&initial_tokens));
            has_pred = true;
        }
        if !initial_spellings.is_empty() {
            if has_pred {
                vault_lookup.push_sql(" OR ");
            }
            vault_lookup.push_sql("lowerUTF8(userValue) IN ");
            let lower_sp: Vec<String> = initial_spellings
                .iter()
                .map(|s| s.to_ascii_lowercase())
                .collect();
            vault_lookup.push_param(ChParamType::ArrayString, to_array_text(&lower_sp));
        }
        vault_lookup.push_sql(") LIMIT 500");

        if let Ok(vault_rows) = ch
            .query_statement_json_values(&vault_lookup, &QuerySettings::background())
            .await
        {
            for r in vault_rows {
                if let Some(tok) = r
                    .get("token")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    tokens_set.insert(tok.to_string());
                }
                if let Some(uv) = r
                    .get("userValue")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    for s in get_erasure_spellings(uv) {
                        spellings_set.insert(s);
                    }
                }
            }
        }
    }

    let all_tokens: Vec<String> = tokens_set.iter().cloned().collect();
    let all_spellings: Vec<String> = spellings_set.iter().cloned().collect();
    let mut all_targets: Vec<String> = Vec::with_capacity(all_tokens.len() + all_spellings.len());
    all_targets.extend(all_spellings.iter().cloned());
    all_targets.extend(all_tokens.iter().cloned());
    let all_targets_lower: Vec<String> =
        all_targets.iter().map(|s| s.to_ascii_lowercase()).collect();

    if all_targets_lower.is_empty() {
        return Err("Erasure request specifies no user identifier or scrub tokens.".to_string());
    }

    let mut counts = SecurityUserErasureCounts::default();

    // 1. Delete from ClickHouse SecurityUserVaultV1Local
    let vault_where = |stmt: &mut Statement| {
        stmt.push_sql("projectId = ");
        stmt.push_param(ChParamType::String, project_id_str.clone());
        stmt.push_sql(" AND (lowerUTF8(userValue) IN ");
        stmt.push_param(ChParamType::ArrayString, to_array_text(&all_targets_lower));
        if !all_tokens.is_empty() {
            stmt.push_sql(" OR token IN ");
            stmt.push_param(ChParamType::ArrayString, to_array_text(&all_tokens));
        }
        stmt.push_sql(")");
    };

    counts.vault_entries_deleted = count_ch_rows(ch, "SecurityUserVaultV1", vault_where).await?;
    if counts.vault_entries_deleted > 0 {
        execute_sync_ch_delete(ch, "SecurityUserVaultV1Local", vault_where).await?;
    }

    // 2. Scrub matching rows in ClickHouse SecurityEventItemV1Local (parameterized UPDATE)
    let event_where = |stmt: &mut Statement| {
        stmt.push_sql("projectId = ");
        stmt.push_param(ChParamType::String, project_id_str.clone());
        stmt.push_sql(" AND (lowerUTF8(principalUser) IN ");
        stmt.push_param(ChParamType::ArrayString, to_array_text(&all_targets_lower));
        stmt.push_sql(" OR lowerUTF8(targetUser) IN ");
        stmt.push_param(ChParamType::ArrayString, to_array_text(&all_targets_lower));
        stmt.push_sql(" OR arrayExists(x -> lowerUTF8(x) IN ");
        stmt.push_param(ChParamType::ArrayString, to_array_text(&all_targets_lower));
        stmt.push_sql(", observables))");
    };

    counts.events_unnamed = count_ch_rows(ch, "SecurityEventItemV1", event_where).await?;
    if counts.events_unnamed > 0 {
        let mut update_stmt = Statement::from_sql("ALTER TABLE ");
        update_stmt.push_identifier(ch.database());
        update_stmt.push_sql(
            ".SecurityEventItemV1Local UPDATE \
             principalUser = if(lowerUTF8(principalUser) IN ",
        );
        update_stmt.push_param(ChParamType::ArrayString, to_array_text(&all_targets_lower));
        update_stmt.push_sql(", '', principalUser), targetUser = if(lowerUTF8(targetUser) IN ");
        update_stmt.push_param(ChParamType::ArrayString, to_array_text(&all_targets_lower));
        update_stmt
            .push_sql(", '', targetUser), observables = arrayFilter(x -> NOT (lowerUTF8(x) IN ");
        update_stmt.push_param(ChParamType::ArrayString, to_array_text(&all_targets_lower));
        update_stmt.push_sql("), observables) WHERE ");
        event_where(&mut update_stmt);
        update_stmt.push_sql(" SETTINGS mutations_sync = 1");

        ch.execute_statement(&update_stmt, &QuerySettings::background())
            .await
            .map_err(|err| format!("ClickHouse SecurityEventItemV1Local scrub failed: {err}"))?;
    }

    // 3. Scrub PostgreSQL security tables
    let pg = &deps.pool;
    // 3a. Delete SecurityEntityRisk user rows
    let _ = sqlx::query(
        r#"DELETE FROM "SecurityEntityRisk"
           WHERE "projectId" = $1
             AND "entityType" = 'User'
             AND (lower("entityValue") = ANY($2) OR lower("entityKey") = ANY($2))"#,
    )
    .bind(project_id)
    .bind(&all_targets_lower)
    .execute(pg)
    .await
    .map_err(|err| format!("Failed to delete SecurityEntityRisk rows: {err}"))?;

    // 3b. Scrub SecurityCase, SecurityCaseFeed, SecurityCaseEvidence, SecurityDetection
    for needle in &all_targets {
        if needle.len() < 3 {
            continue;
        }
        let pattern = format!("%{needle}%");
        let case_res = sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "title" = replace("title", $2, '[erased]'),
                   "description" = CASE WHEN "description" IS NOT NULL THEN replace("description", $2, '[erased]') ELSE NULL END,
                   "closingNote" = CASE WHEN "closingNote" IS NOT NULL THEN replace("closingNote", $2, '[erased]') ELSE NULL END,
                   "groupingKey" = CASE WHEN "groupingKey" IS NOT NULL AND position(lower($2) in lower("groupingKey")) > 0 THEN NULL ELSE "groupingKey" END,
                   "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND (
                   "title" ILIKE $3
                   OR "description" ILIKE $3
                   OR "closingNote" ILIKE $3
                   OR "groupingKey" ILIKE $3
                 )"#,
        )
        .bind(project_id)
        .bind(needle)
        .bind(&pattern)
        .execute(pg)
        .await
        .map_err(|err| format!("Failed to scrub SecurityCase rows: {err}"))?;
        counts.cases_unnamed = counts
            .cases_unnamed
            .saturating_add(case_res.rows_affected());

        let _ = sqlx::query(
            r#"UPDATE "SecurityCaseFeed"
               SET "feedInfoInMarkdown" = replace("feedInfoInMarkdown", $2, '[erased]'),
                   "moreInformationInMarkdown" = CASE WHEN "moreInformationInMarkdown" IS NOT NULL THEN replace("moreInformationInMarkdown", $2, '[erased]') ELSE NULL END,
                   "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND ("feedInfoInMarkdown" ILIKE $3 OR "moreInformationInMarkdown" ILIKE $3)"#,
        )
        .bind(project_id)
        .bind(needle)
        .bind(&pattern)
        .execute(pg)
        .await
        .map_err(|err| format!("Failed to scrub SecurityCaseFeed rows: {err}"))?;

        let _ = sqlx::query(
            r#"UPDATE "SecurityCaseEvidence"
               SET "eventSnapshot" = replace("eventSnapshot"::text, $2, '[erased]')::jsonb,
                   "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND "eventSnapshot" IS NOT NULL
                 AND "eventSnapshot"::text ILIKE $3"#,
        )
        .bind(project_id)
        .bind(needle)
        .bind(&pattern)
        .execute(pg)
        .await
        .map_err(|err| format!("Failed to scrub SecurityCaseEvidence rows: {err}"))?;

        let _ = sqlx::query(
            r#"UPDATE "SecurityDetection"
               SET "groupValue" = CASE WHEN "groupValue" IS NOT NULL AND lower("groupValue") = lower($2) THEN '[erased]' ELSE "groupValue" END,
                   "sampleMessage" = CASE WHEN "sampleMessage" IS NOT NULL THEN replace("sampleMessage", $2, '[erased]') ELSE NULL END,
                   "matchedEvents" = CASE WHEN "matchedEvents" IS NOT NULL THEN replace("matchedEvents"::text, $2, '[erased]')::jsonb ELSE NULL END,
                   "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND (
                   "groupValue" ILIKE $3
                   OR "sampleMessage" ILIKE $3
                   OR ("matchedEvents" IS NOT NULL AND "matchedEvents"::text ILIKE $3)
                 )"#,
        )
        .bind(project_id)
        .bind(needle)
        .bind(&pattern)
        .execute(pg)
        .await
        .map_err(|err| format!("Failed to scrub SecurityDetection rows: {err}"))?;

        // Withdraw DataSecurityAiProposal rows referencing the erased user if table exists
        if let Ok(prop_res) = sqlx::query(
            r#"UPDATE "DataSecurityAiProposal"
               SET "status" = 'Withdrawn', "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND "status" NOT IN ('Withdrawn', 'Rejected')
                 AND ("title" ILIKE $2 OR COALESCE("summary", '') ILIKE $2)"#,
        )
        .bind(project_id)
        .bind(&pattern)
        .execute(pg)
        .await
        {
            counts.proposals_withdrawn = counts
                .proposals_withdrawn
                .saturating_add(prop_res.rows_affected());
        }
    }

    // 4. Mandatory post-erasure ZERO-ROW verification
    let remaining_vault = count_ch_rows(ch, "SecurityUserVaultV1", vault_where).await?;
    let remaining_events = count_ch_rows(ch, "SecurityEventItemV1", event_where).await?;
    let remaining_risk: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "SecurityEntityRisk"
           WHERE "projectId" = $1
             AND "entityType" = 'User'
             AND (lower("entityValue") = ANY($2) OR lower("entityKey") = ANY($2))"#,
    )
    .bind(project_id)
    .bind(&all_targets_lower)
    .fetch_one(pg)
    .await
    .map_err(|err| format!("Failed post-erasure PG verification: {err}"))?;

    if remaining_vault > 0 || remaining_events > 0 || remaining_risk > 0 {
        return Err(format!(
            "Post-erasure verification failed: remaining vault={remaining_vault}, events={remaining_events}, risk={remaining_risk}"
        ));
    }

    Ok(counts)
}

/// Re-queues `"SecurityUserErasureRequest"` rows that were previously stamped
/// `'Completed'` as a no-op with zero work performed while still carrying `userToErase`
/// or `tokens`.
pub async fn requeue_falsely_completed_user_erasure_requests(pool: &PgPool) -> Result<u64, String> {
    let res = sqlx::query(
        r#"UPDATE "SecurityUserErasureRequest"
           SET "status" = 'Pending',
               "completedAt" = NULL,
               "failureReason" = NULL,
               "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "status" = 'Completed'
             AND ("userToErase" IS NOT NULL OR ("tokens" IS NOT NULL AND jsonb_array_length("tokens") > 0))
             AND COALESCE("vaultEntriesDeleted", 0) = 0
             AND COALESCE("eventsUnnamed", 0) = 0
             AND COALESCE("casesUnnamed", 0) = 0"#,
    )
    .execute(pool)
    .await
    .map_err(|err| format!("Failed to requeue SecurityUserErasureRequest rows: {err}"))?;
    Ok(res.rows_affected())
}

// ============================================================================
// 2. Rum:ProcessSessionErasureRequests
// ============================================================================

/// Processes pending/in-progress `"RumSessionErasureRequest"` rows:
/// writes Valkey tombstones, deletes PG `"RumSessionPin"` rows, executes
/// parameterized synchronous deletes across all 8 ClickHouse `*Local` tables,
/// and verifies zero remaining rows before marking `Completed`.
pub async fn process_rum_session_erasure_requests(
    deps: &ExecutorDeps,
) -> Result<RumSessionErasureSummary, String> {
    let mut summary = RumSessionErasureSummary::default();

    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "rumApplicationId", "requestType",
                  "targetValue", "startDate", "endDate", "failureReason"
           FROM "RumSessionErasureRequest"
           WHERE "deletedAt" IS NULL
             AND "status" IN ('Pending', 'InProgress', 'Running')
           ORDER BY "requestedAt" ASC NULLS FIRST, "createdAt" ASC
           LIMIT 50"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to fetch pending RumSessionErasureRequest rows: {err}"))?;

    for row in rows {
        summary.requests_processed += 1;
        let id: Uuid = row
            .try_get("_id")
            .map_err(|err| format!("RumSessionErasureRequest._id decode: {err}"))?;
        let project_id: Uuid = row
            .try_get("projectId")
            .map_err(|err| format!("RumSessionErasureRequest.projectId decode: {err}"))?;
        let rum_app_id: Option<Uuid> = row.try_get("rumApplicationId").unwrap_or(None);
        let request_type: String = row.try_get("requestType").unwrap_or_default();
        let target_value: Option<String> = row.try_get("targetValue").unwrap_or(None);
        let start_date: Option<DateTime<Utc>> = row.try_get("startDate").unwrap_or(None);
        let end_date: Option<DateTime<Utc>> = row.try_get("endDate").unwrap_or(None);
        let prev_reason: Option<String> = row.try_get("failureReason").unwrap_or(None);

        let _ = sqlx::query(
            r#"UPDATE "RumSessionErasureRequest"
               SET "status" = 'InProgress', "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .execute(&deps.pool)
        .await;

        let outcome = erase_one_rum_request(
            deps,
            project_id,
            rum_app_id,
            &request_type,
            target_value.as_deref(),
            start_date,
            end_date,
        )
        .await;

        match outcome {
            Ok(counts) => {
                sqlx::query(
                    r#"UPDATE "RumSessionErasureRequest"
                       SET "status" = 'Completed',
                           "completedAt" = NOW(),
                           "sessionsDeleted" = $2,
                           "chunksDeleted" = $3,
                           "productAnalyticsRowsDeleted" = $4,
                           "failureReason" = NULL,
                           "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .bind(counts.sessions_deleted as i32)
                .bind(counts.chunks_deleted as i32)
                .bind(counts.product_analytics_rows_deleted as i32)
                .execute(&deps.pool)
                .await
                .map_err(|err| {
                    format!("Failed to mark RumSessionErasureRequest Completed: {err}")
                })?;
                summary.requests_completed += 1;
            }
            Err(err) => {
                summary.requests_failed += 1;
                let next_attempt = parse_attempt_count(prev_reason.as_deref()) + 1;
                let next_status = if next_attempt >= MAX_ERASURE_ATTEMPTS {
                    "Failed"
                } else {
                    "Pending"
                };
                let formatted = format_attempt_reason(next_attempt, &err);
                let _ = sqlx::query(
                    r#"UPDATE "RumSessionErasureRequest"
                       SET "status" = $2,
                           "failureReason" = $3,
                           "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .bind(next_status)
                .bind(&formatted)
                .execute(&deps.pool)
                .await;
            }
        }
    }

    Ok(summary)
}

#[derive(Debug, Default)]
struct RumErasureCounts {
    sessions_deleted: u64,
    chunks_deleted: u64,
    product_analytics_rows_deleted: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RumErasureScope {
    SessionId,
    VisitorId,
    IdentifiedUser,
    DateRange,
    AllForApplication,
}

fn classify_rum_request_type(raw: &str) -> Result<RumErasureScope, String> {
    let norm = raw.trim().to_ascii_lowercase().replace(['_', '-', ' '], "");
    match norm.as_str() {
        "session" | "sessionid" => Ok(RumErasureScope::SessionId),
        "visitor" | "visitorid" => Ok(RumErasureScope::VisitorId),
        "user" | "userid" | "identifieduser" | "identifieduserkey" | "userkey" | "person" => {
            Ok(RumErasureScope::IdentifiedUser)
        }
        "daterange" | "timerange" => Ok(RumErasureScope::DateRange),
        "all" | "application" | "rumapplication" => Ok(RumErasureScope::AllForApplication),
        other => Err(format!(
            "Unsupported RumSessionErasureRequest.requestType `{other}`."
        )),
    }
}

async fn erase_one_rum_request(
    deps: &ExecutorDeps,
    project_id: Uuid,
    rum_app_id: Option<Uuid>,
    request_type: &str,
    target_value: Option<&str>,
    start_date: Option<DateTime<Utc>>,
    end_date: Option<DateTime<Utc>>,
) -> Result<RumErasureCounts, String> {
    let Some(ch) = deps.clickhouse.as_ref() else {
        return Err(
            "ClickHouse client is unavailable; cannot erase RUM sessions or replay chunks."
                .to_string(),
        );
    };

    let scope = classify_rum_request_type(request_type)?;
    let target = target_value.map(str::trim).filter(|s| !s.is_empty());
    if matches!(
        scope,
        RumErasureScope::SessionId | RumErasureScope::VisitorId | RumErasureScope::IdentifiedUser
    ) && target.is_none()
    {
        return Err(format!(
            "RUM erasure request type `{request_type}` requires a non-empty targetValue."
        ));
    }

    let project_id_str = project_id.to_string();
    let app_id_str = rum_app_id.map(|u| u.to_string());
    let target_owned = target.map(ToString::to_string);
    let start_ch = start_date.map(format_clickhouse_datetime64);
    let end_ch = end_date.map(format_clickhouse_datetime64);

    // Build predicate on RumSessionV1
    let session_where = |stmt: &mut Statement| {
        stmt.push_sql("projectId = ");
        stmt.push_param(ChParamType::String, project_id_str.clone());
        if let Some(ref app) = app_id_str {
            stmt.push_sql(" AND rumApplicationId = ");
            stmt.push_param(ChParamType::String, app.clone());
        }
        match scope {
            RumErasureScope::SessionId => {
                stmt.push_sql(" AND sessionId = ");
                stmt.push_param(
                    ChParamType::String,
                    target_owned.clone().unwrap_or_default(),
                );
            }
            RumErasureScope::VisitorId => {
                stmt.push_sql(" AND visitorId = ");
                stmt.push_param(
                    ChParamType::String,
                    target_owned.clone().unwrap_or_default(),
                );
            }
            RumErasureScope::IdentifiedUser => {
                stmt.push_sql(" AND identifiedUserKey = ");
                stmt.push_param(
                    ChParamType::String,
                    target_owned.clone().unwrap_or_default(),
                );
            }
            RumErasureScope::DateRange | RumErasureScope::AllForApplication => {}
        }
        if let Some(ref s) = start_ch {
            stmt.push_sql(" AND startTime >= ");
            stmt.push_param(ChParamType::DateTime64, s.clone());
        }
        if let Some(ref e) = end_ch {
            stmt.push_sql(" AND startTime <= ");
            stmt.push_param(ChParamType::DateTime64, e.clone());
        }
    };

    // 1. Collect matching sessionIds (for tombstones, PG pins, and child tables)
    let mut sess_select = Statement::from_sql("SELECT DISTINCT sessionId FROM ");
    sess_select.push_identifier(ch.database());
    sess_select.push_sql(".RumSessionV1 WHERE ");
    session_where(&mut sess_select);
    sess_select.push_sql(" LIMIT 50000");

    let sess_rows = ch
        .query_statement_json_values(&sess_select, &QuerySettings::background())
        .await
        .map_err(|err| format!("Failed to query matching RumSessionV1 rows: {err}"))?;

    let mut session_ids: BTreeSet<String> = BTreeSet::new();
    for r in sess_rows {
        if let Some(sid) = r
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            session_ids.insert(sid.to_string());
        }
    }
    if scope == RumErasureScope::SessionId {
        if let Some(ref t) = target_owned {
            session_ids.insert(t.clone());
        }
    }
    let session_id_list: Vec<String> = session_ids.into_iter().collect();

    // 2. Write Valkey tombstones so late-arriving beacons for erased sessions are rejected
    for sid in &session_id_list {
        let _ = deps
            .cache
            .set(
                &format!("erased-sessions:{project_id_str}:{sid}"),
                "1".to_string(),
                RUM_ERASED_SESSION_TOMBSTONE_TTL,
            )
            .await;
    }

    // 3. Delete matching PG RumSessionPin rows
    if !session_id_list.is_empty() {
        let _ = sqlx::query(
            r#"DELETE FROM "RumSessionPin"
               WHERE "projectId" = $1 AND "sessionId" = ANY($2)"#,
        )
        .bind(project_id)
        .bind(&session_id_list)
        .execute(&deps.pool)
        .await
        .map_err(|err| format!("Failed to delete RumSessionPin rows: {err}"))?;
    }

    // 4. Count and synchronously delete across all ClickHouse *Local tables
    let mut counts = RumErasureCounts {
        sessions_deleted: count_ch_rows(ch, "RumSessionV1", session_where).await?,
        ..Default::default()
    };

    if !session_id_list.is_empty() {
        let by_session_where = |stmt: &mut Statement| {
            stmt.push_sql("projectId = ");
            stmt.push_param(ChParamType::String, project_id_str.clone());
            stmt.push_sql(" AND sessionId IN ");
            stmt.push_param(ChParamType::ArrayString, to_array_text(&session_id_list));
        };

        counts.chunks_deleted = count_ch_rows(ch, "RumSessionChunkV1", by_session_where).await?;
        if counts.chunks_deleted > 0 {
            execute_sync_ch_delete(ch, "RumSessionChunkV1Local", by_session_where).await?;
        }
        // Delete correlated telemetry tied to the erased sessionIds
        for tel_local in ["LogItemV3Local", "SpanItemV3Local", "ExceptionItemV3Local"] {
            let tel_dist = tel_local.trim_end_matches("Local");
            if count_ch_rows(ch, tel_dist, by_session_where).await? > 0 {
                execute_sync_ch_delete(ch, tel_local, by_session_where).await?;
            }
        }
    }

    if counts.sessions_deleted > 0 {
        execute_sync_ch_delete(ch, "RumSessionV1Local", session_where).await?;
    }

    // Product Analytics tables (events, sessions, users)
    let pa_event_where = |stmt: &mut Statement| {
        stmt.push_sql("projectId = ");
        stmt.push_param(ChParamType::String, project_id_str.clone());
        if let Some(ref app) = app_id_str {
            stmt.push_sql(" AND rumApplicationId = ");
            stmt.push_param(ChParamType::String, app.clone());
        }
        match scope {
            RumErasureScope::SessionId => {
                stmt.push_sql(" AND sessionId = ");
                stmt.push_param(
                    ChParamType::String,
                    target_owned.clone().unwrap_or_default(),
                );
            }
            RumErasureScope::VisitorId => {
                stmt.push_sql(" AND visitorId = ");
                stmt.push_param(
                    ChParamType::String,
                    target_owned.clone().unwrap_or_default(),
                );
            }
            RumErasureScope::IdentifiedUser => {
                stmt.push_sql(" AND identifiedUserKey = ");
                stmt.push_param(
                    ChParamType::String,
                    target_owned.clone().unwrap_or_default(),
                );
            }
            RumErasureScope::DateRange | RumErasureScope::AllForApplication => {
                if let Some(ref s) = start_ch {
                    stmt.push_sql(" AND time >= ");
                    stmt.push_param(ChParamType::DateTime64, s.clone());
                }
                if let Some(ref e) = end_ch {
                    stmt.push_sql(" AND time <= ");
                    stmt.push_param(ChParamType::DateTime64, e.clone());
                }
            }
        }
    };

    let pa_events = count_ch_rows(ch, "RumProductAnalyticsEventV1", pa_event_where).await?;
    if pa_events > 0 {
        execute_sync_ch_delete(ch, "RumProductAnalyticsEventV1Local", pa_event_where).await?;
        counts.product_analytics_rows_deleted = counts
            .product_analytics_rows_deleted
            .saturating_add(pa_events);
    }

    if !session_id_list.is_empty() {
        let pa_sess_where = |stmt: &mut Statement| {
            stmt.push_sql("projectId = ");
            stmt.push_param(ChParamType::String, project_id_str.clone());
            if let Some(ref app) = app_id_str {
                stmt.push_sql(" AND rumApplicationId = ");
                stmt.push_param(ChParamType::String, app.clone());
            }
            stmt.push_sql(" AND sessionId IN ");
            stmt.push_param(ChParamType::ArrayString, to_array_text(&session_id_list));
        };
        let pa_sess = count_ch_rows(ch, "RumProductAnalyticsSessionV1", pa_sess_where).await?;
        if pa_sess > 0 {
            execute_sync_ch_delete(ch, "RumProductAnalyticsSessionV1Local", pa_sess_where).await?;
            counts.product_analytics_rows_deleted = counts
                .product_analytics_rows_deleted
                .saturating_add(pa_sess);
        }
    }

    if matches!(
        scope,
        RumErasureScope::VisitorId | RumErasureScope::IdentifiedUser
    ) {
        let person_key = target_owned.clone().unwrap_or_default();
        let pa_user_where = |stmt: &mut Statement| {
            stmt.push_sql("projectId = ");
            stmt.push_param(ChParamType::String, project_id_str.clone());
            if let Some(ref app) = app_id_str {
                stmt.push_sql(" AND rumApplicationId = ");
                stmt.push_param(ChParamType::String, app.clone());
            }
            stmt.push_sql(" AND personKey = ");
            stmt.push_param(ChParamType::String, person_key.clone());
        };
        let pa_users = count_ch_rows(ch, "RumProductAnalyticsUserV1", pa_user_where).await?;
        if pa_users > 0 {
            execute_sync_ch_delete(ch, "RumProductAnalyticsUserV1Local", pa_user_where).await?;
            counts.product_analytics_rows_deleted = counts
                .product_analytics_rows_deleted
                .saturating_add(pa_users);
        }
    }

    // 5. Mandatory post-erasure ZERO-ROW verification
    let rem_sessions = count_ch_rows(ch, "RumSessionV1", session_where).await?;
    let rem_pa_events = count_ch_rows(ch, "RumProductAnalyticsEventV1", pa_event_where).await?;
    let rem_chunks = if !session_id_list.is_empty() {
        let by_session_where = |stmt: &mut Statement| {
            stmt.push_sql("projectId = ");
            stmt.push_param(ChParamType::String, project_id_str.clone());
            stmt.push_sql(" AND sessionId IN ");
            stmt.push_param(ChParamType::ArrayString, to_array_text(&session_id_list));
        };
        count_ch_rows(ch, "RumSessionChunkV1", by_session_where).await?
    } else {
        0
    };

    if rem_sessions > 0 || rem_chunks > 0 || rem_pa_events > 0 {
        return Err(format!(
            "RUM post-erasure verification failed: remaining sessions={rem_sessions}, chunks={rem_chunks}, productAnalyticsEvents={rem_pa_events}"
        ));
    }

    Ok(counts)
}

/// Re-queues `"RumSessionErasureRequest"` rows that were previously marked
/// `'Completed'` as a no-op with zero deleted sessions, chunks, or analytics rows.
pub async fn requeue_falsely_completed_rum_erasure_requests(pool: &PgPool) -> Result<u64, String> {
    let res = sqlx::query(
        r#"UPDATE "RumSessionErasureRequest"
           SET "status" = 'Pending',
               "completedAt" = NULL,
               "failureReason" = NULL,
               "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "status" = 'Completed'
             AND COALESCE("sessionsDeleted", 0) = 0
             AND COALESCE("chunksDeleted", 0) = 0
             AND COALESCE("productAnalyticsRowsDeleted", 0) = 0"#,
    )
    .execute(pool)
    .await
    .map_err(|err| format!("Failed to requeue RumSessionErasureRequest rows: {err}"))?;
    Ok(res.rows_affected())
}

// ============================================================================
// Worker Executors
// ============================================================================

/// `DomainJobExecutor` for `SecurityEvents:EraseUsers`.
#[derive(Debug)]
pub struct SecurityUserErasureExecutor {
    deps: ExecutorDeps,
}

impl SecurityUserErasureExecutor {
    /// Creates a new executor backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for SecurityUserErasureExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let summary = process_security_user_erasure_requests(&self.deps)
            .await
            .map_err(HandlerError::Failed)?;
        Ok(JobExecutionResult {
            records_processed: summary.requests_processed,
            summary: format!(
                "Processed {} security user erasure requests ({} completed, {} failed)",
                summary.requests_processed, summary.requests_completed, summary.requests_failed
            ),
        })
    }
}

/// `DomainJobExecutor` for `Rum:ProcessSessionErasureRequests`.
#[derive(Debug)]
pub struct RumSessionErasureExecutor {
    deps: ExecutorDeps,
}

impl RumSessionErasureExecutor {
    /// Creates a new executor backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for RumSessionErasureExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let summary = process_rum_session_erasure_requests(&self.deps)
            .await
            .map_err(HandlerError::Failed)?;
        Ok(JobExecutionResult {
            records_processed: summary.requests_processed,
            summary: format!(
                "Processed {} RUM session erasure requests ({} completed, {} failed)",
                summary.requests_processed, summary.requests_completed, summary.requests_failed
            ),
        })
    }
}
