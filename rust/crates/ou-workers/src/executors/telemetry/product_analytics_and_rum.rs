//! Product analytics retention enforcement and RUM session finalization.

use super::*;
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, NaiveDate, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// Normalizes a Product Analytics retention tier to the valid set `{3, 6, 13, 25}`,
/// defaulting to `13` months (`RumProductAnalyticsRetention.ts`).
pub fn normalize_pa_retention_months(raw: Option<i32>) -> i32 {
    match raw {
        Some(m) if PA_VALID_RETENTION_MONTHS.contains(&m) => m,
        _ => PA_DEFAULT_RETENTION_MONTHS,
    }
}

/// Subtracts exact calendar months in UTC, clamping the day to the target month's
/// last day (e.g. March 31 - 1 month = Feb 28/29), matching JS `setUTCMonth`.
pub fn subtract_calendar_months(now: DateTime<Utc>, months: i32) -> DateTime<Utc> {
    let total_months = now.year() * 12 + (now.month() as i32 - 1) - months.max(1);
    let target_year = total_months.div_euclid(12);
    let target_month = (total_months.rem_euclid(12) + 1) as u32;
    let max_day = days_in_month(target_year, target_month);
    let day = now.day().min(max_day);
    let date =
        NaiveDate::from_ymd_opt(target_year, target_month, day).unwrap_or_else(|| now.date_naive());
    let naive_dt = date.and_time(now.time());
    DateTime::<Utc>::from_naive_utc_and_offset(naive_dt, Utc)
}

pub(super) fn days_in_month(year: i32, month: u32) -> u32 {
    let (next_y, next_m) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(next_y, next_m, 1)
        .and_then(|d| d.pred_opt())
        .map(|d| d.day())
        .unwrap_or(28)
}

/// Retention bucket: either specific custom-retention apps (`Only`) or every app
/// except the custom-retention ones (`AllBut`, covering default + disabled + deleted apps).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaRetentionBucket {
    /// Enforce `months` only on these `(project_id, app_id)` pairs.
    Only {
        /// Retention in calendar months.
        months: i32,
        /// Matching application IDs.
        app_ids: Vec<String>,
    },
    /// Enforce default `13` months on every application NOT in `excluded_app_ids`
    /// (including disabled and soft-deleted `RumApplication` rows).
    AllBut {
        /// Retention in calendar months (13).
        months: i32,
        /// Application IDs with explicit non-default retention.
        excluded_app_ids: Vec<String>,
    },
}

/// Groups non-deleted `RumApplication` rows into retention buckets, skipping the
/// 25-month tier (which ClickHouse's table TTL already drops automatically).
pub fn build_pa_retention_buckets(apps: &[(Uuid, Option<i32>)]) -> Vec<PaRetentionBucket> {
    let mut by_tier: BTreeMap<i32, Vec<String>> = BTreeMap::new();
    let mut non_default_ids: Vec<String> = Vec::new();
    for &(app_id, raw_months) in apps {
        let months = normalize_pa_retention_months(raw_months);
        if months != PA_DEFAULT_RETENTION_MONTHS {
            let aid = app_id.to_string();
            non_default_ids.push(aid.clone());
            if months < PA_MAX_TTL_MONTHS {
                by_tier.entry(months).or_default().push(aid);
            }
        }
    }
    let mut buckets: Vec<PaRetentionBucket> = by_tier
        .into_iter()
        .map(|(months, app_ids)| PaRetentionBucket::Only { months, app_ids })
        .collect();
    buckets.push(PaRetentionBucket::AllBut {
        months: PA_DEFAULT_RETENTION_MONTHS,
        excluded_app_ids: non_default_ids,
    });
    buckets
}

/// Enforces per-application (and deleted/disabled default-13m) Product Analytics
/// retention on `*Local ON CLUSTER` ClickHouse tables (`#14441`).
pub(super) async fn enforce_product_analytics_retention(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    // Keyset-paginate all non-deleted RumApplication rows (including disabled ones)
    // in bounded pages so custom tiers are respected without unbounded queries (`#14409`).
    let mut apps: Vec<(Uuid, Option<i32>)> = Vec::new();
    let mut after_id: Option<Uuid> = None;
    const PA_APPS_PAGE_SIZE: i64 = 5000;
    loop {
        if deadline.has_passed() {
            return Ok(0);
        }
        let page: Vec<(Uuid, Option<i32>)> = sqlx::query_as(
            r#"SELECT "_id", "productAnalyticsRetentionInMonths"
               FROM "RumApplication"
               WHERE "deletedAt" IS NULL
                 AND ($1::uuid IS NULL OR "_id" > $1)
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(after_id)
        .bind(PA_APPS_PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;
        let page_len = page.len();
        if let Some((last_id, _)) = page.last() {
            after_id = Some(*last_id);
        }
        apps.extend(page);
        if i64::try_from(page_len).unwrap_or(0) < PA_APPS_PAGE_SIZE {
            break;
        }
    }

    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };
    // It acts on what it reads, so it reads the primary (#14692).
    let ch = &ch.reading_from_primary();

    let db = ch.database();
    let cluster_clause = clickhouse_on_cluster_clause(deps, ch).await;
    let now = Utc::now();
    let buckets = build_pa_retention_buckets(&apps);
    let mut mutations_issued = 0u64;

    #[derive(Debug, Deserialize)]
    struct ProbeRow {
        #[serde(rename = "found")]
        _found: u8,
    }

    for bucket in buckets {
        if deadline.has_passed() {
            break;
        }
        let (months, app_predicate) = match bucket {
            PaRetentionBucket::Only { months, app_ids } => {
                if app_ids.is_empty() {
                    continue;
                }
                let list = app_ids
                    .iter()
                    .map(|id| format!("'{}'", escape_ch_lit(id)))
                    .collect::<Vec<_>>()
                    .join(", ");
                (months, format!("rumApplicationId IN ({list})"))
            }
            PaRetentionBucket::AllBut {
                months,
                excluded_app_ids,
            } => {
                if excluded_app_ids.is_empty() {
                    (months, "1 = 1".to_string())
                } else {
                    let list = excluded_app_ids
                        .iter()
                        .map(|id| format!("'{}'", escape_ch_lit(id)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    (months, format!("rumApplicationId NOT IN ({list})"))
                }
            }
        };

        let cutoff_dt = subtract_calendar_months(now, months);
        let cutoff_ts = cutoff_dt.format("%Y-%m-%d %H:%M:%S").to_string();
        // RumProductAnalyticsUserV1Local stores `month` (DateTime at 1st of month 00:00:00 UTC).
        let cutoff_month = cutoff_dt.format("%Y-%m-01 00:00:00").to_string();

        let targets = [
            (
                "RumProductAnalyticsEventV1",
                "RumProductAnalyticsEventV1Local",
                format!("time < '{cutoff_ts}'"),
            ),
            (
                "RumProductAnalyticsSessionV1",
                "RumProductAnalyticsSessionV1Local",
                format!("startTime < '{cutoff_ts}'"),
            ),
            (
                "RumProductAnalyticsUserV1",
                "RumProductAnalyticsUserV1Local",
                format!("month < '{cutoff_month}'"),
            ),
        ];

        for (dist_table, local_table, time_pred) in targets {
            if deadline.has_passed() {
                break;
            }
            let probe_sql = format!(
                "SELECT 1 AS found FROM {db}.{dist_table} WHERE {app_predicate} AND {time_pred} LIMIT 1"
            );
            let rows = ch
                .query_readonly_json_rows::<ProbeRow>(&probe_sql, 30)
                .await
                .map_err(failed)?;
            if rows.is_empty() {
                continue;
            }
            let delete_sql = format!(
                "ALTER TABLE {db}.{local_table}{cluster_clause} DELETE WHERE {app_predicate} AND {time_pred}"
            );
            ch.execute(&delete_sql).await.map_err(failed)?;
            mutations_issued = mutations_issued.saturating_add(1);
        }
    }

    Ok(mutations_issued)
}

/// Whether erasure tombstoned the session (`replay:erased:<projectId>`,
/// `isSessionErased`); an error when Valkey cannot answer, as Node's throws.
pub(super) async fn is_session_erased(
    deps: &ExecutorDeps,
    project_id: &str,
    session_id: &str,
) -> Result<bool, String> {
    if session_id.is_empty() {
        return Ok(false);
    }
    let Some(client) = deps
        .valkey
        .as_ref()
        .map(|valkey| valkey.client())
        .filter(|client| fred::interfaces::ClientLike::is_connected(*client))
    else {
        return Err(
            "Redis is not connected; cannot check the session replay erasure tombstone".to_string(),
        );
    };
    let member: i64 = fred::interfaces::ClientLike::custom(
        client,
        fred::types::CustomCommand::new_static(
            "SISMEMBER",
            fred::types::ClusterHash::FirstKey,
            false,
        ),
        vec![
            format!("replay:erased:{project_id}"),
            session_id.to_string(),
        ],
    )
    .await
    .map_err(|err| format!("Session replay erasure tombstone lookup failed: {err}"))?;
    Ok(member == 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FinalizeMode {
    /// Every tab has ended (`isFinal` or max chunk index >= 479) and 60s grace
    /// elapsed (`Rum:FinalizeEndedSessions`).
    Ended,
    /// No chunk arrived for 10 minutes (`Rum:FinalizeSessions`).
    IdleTimeout,
    /// A session never finalized, past the longest a session records
    /// (`Rum:SweepNeverFinalizedSessions`): sealed from its chunks, or as
    /// `recording-lost` when none are left.
    OrphanSweep,
}

/// The longest a session records (`SESSION_REPLAY_MAX_SESSION_MS`).
pub(super) const SESSION_REPLAY_MAX_SESSION_MS: i64 = 4 * 60 * 60 * 1000;
/// Trace ids a session header keeps at most (`MAX_TRACE_IDS_PER_SESSION`).
pub(super) const MAX_TRACE_IDS_PER_SESSION: usize = 200;
/// Exception groups a session header keeps at most
/// (`MAX_EXCEPTION_FINGERPRINTS_PER_SESSION`).
pub(super) const MAX_EXCEPTION_FINGERPRINTS_PER_SESSION: usize = 100;
/// Padding of the correlation reads' window, for clock skew and ingest
/// delay (`SESSION_CORRELATION_WINDOW_PADDING_MS`).
pub(super) const SESSION_CORRELATION_WINDOW_PADDING_MS: i64 = 30 * 60 * 1000;
/// How old a never-finalized session must be to be swept: past the longest
/// a session records, and half an hour more (`SWEEP_MIN_SESSION_AGE_MS`).
pub(super) const SWEEP_MIN_SESSION_AGE_MS: i64 = SESSION_REPLAY_MAX_SESSION_MS + 30 * 60 * 1000;
/// How far back one sweep looks (`SWEEP_LOOKBACK_MS`).
pub(super) const SWEEP_LOOKBACK_DAYS: i64 = 35;
/// Sessions one sweep takes (`MAX_SWEEP_SESSIONS_PER_RUN`).
pub(super) const MAX_SWEEP_SESSIONS_PER_RUN: usize = 500;

/// Why a session was sealed, as Node's `resolveSealedReason` says it: the
/// ingest's own reason (`budget`, `truncated`) stands; else a tab that sent
/// its final chunk, a session at the longest one records, one at the chunk
/// cap, and otherwise one that went quiet.
pub(super) fn resolve_sealed_reason(
    existing_reason: &str,
    has_final_chunk: bool,
    duration_ms: i64,
    max_chunk_index: i64,
) -> &'static str {
    match existing_reason {
        "budget" => "budget",
        "truncated" => "truncated",
        _ if has_final_chunk => "final-chunk",
        _ if duration_ms >= SESSION_REPLAY_MAX_SESSION_MS => "duration-cap",
        _ if max_chunk_index + 1 >= SESSION_REPLAY_MAX_CHUNKS_PER_TAB => "truncated",
        _ => "idle-timeout",
    }
}

/// The seal reason the ingest gate left for the session
/// (`replay:seal:<projectId>:<sessionId>`, `readSealHint`). Best effort: no
/// Valkey, or a failed read, is no hint.
pub(super) async fn seal_hint(
    deps: &ExecutorDeps,
    project_id: &str,
    session_id: &str,
) -> Option<String> {
    let client = deps
        .valkey
        .as_ref()
        .map(|valkey| valkey.client())
        .filter(|client| fred::interfaces::ClientLike::is_connected(*client))?;
    let hint: Option<String> = fred::interfaces::ClientLike::custom(
        client,
        fred::types::CustomCommand::new_static("GET", fred::types::ClusterHash::FirstKey, false),
        vec![format!("replay:seal:{project_id}:{session_id}")],
    )
    .await
    .ok()
    .flatten();
    hint.filter(|hint| !hint.is_empty())
}

/// `existing` first, then `additional`, each value once, at most `cap`
/// (`mergeCappedArray`): the ids the session showed while live keep their place.
pub(super) fn merge_capped(existing: &[String], additional: &[String], cap: usize) -> Vec<String> {
    let mut merged: Vec<String> = Vec::new();
    for value in existing.iter().chain(additional) {
        if merged.len() >= cap {
            break;
        }
        if !value.is_empty() && !merged.contains(value) {
            merged.push(value.clone());
        }
    }
    merged
}

/// The texts of a JSON array.
pub(super) fn text_array(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The traces and exception groups each session of a project took part in
/// (`fetchSessionCorrelation`): read from the spans and the exception
/// occurrences stamped with the session, an exception counted once (its
/// repeats name the session that delivered them). A read that fails is
/// logged, and the sessions are sealed without it.
pub(super) async fn session_correlation(
    ch: &ou_db_ch::ClickHouseClient,
    project_id: &str,
    session_ids: &[String],
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> HashMap<String, (Vec<String>, Vec<String>)> {
    let mut correlation: HashMap<String, (Vec<String>, Vec<String>)> = HashMap::new();
    if session_ids.is_empty() {
        return correlation;
    }
    let read = |table: &str, select: &str, time_column: &str, extra: &str| {
        let mut statement = ou_db_ch::Statement::from_sql(select);
        statement.push_sql(" FROM ");
        statement.push_identifier(ch.database());
        statement.push_sql(".");
        statement.push_identifier(table);
        statement.push_sql(" WHERE projectId = ");
        statement.push_param(ou_db_ch::ChParamType::String, project_id.to_string());
        statement.push_sql(&format!(" AND {time_column} >= "));
        statement.push_param(
            ou_db_ch::ChParamType::DateTime64,
            ou_db_ch::format_clickhouse_datetime64(window_start),
        );
        statement.push_sql(&format!(" AND {time_column} <= "));
        statement.push_param(
            ou_db_ch::ChParamType::DateTime64,
            ou_db_ch::format_clickhouse_datetime64(window_end),
        );
        statement.push_sql(" AND sessionId IN ");
        statement.push_param(
            ou_db_ch::ChParamType::ArrayString,
            ou_db_ch::to_array_text(session_ids),
        );
        statement.push_sql(extra);
        statement.push_sql(" GROUP BY sessionId");
        statement
    };
    let settings = ou_db_ch::QuerySettings {
        max_execution_time_secs: Some(50),
        ..ou_db_ch::QuerySettings::default()
    };
    let fingerprints = read(
        "ExceptionItemV3",
        &format!("SELECT sessionId AS sessionId, groupUniqArray({MAX_EXCEPTION_FINGERPRINTS_PER_SESSION})(fingerprint) AS exceptionFingerprints"),
        "time",
        " AND fingerprint != '' AND duplicateOf = ''",
    );
    match ch.query_statement_json_values(&fingerprints, &settings).await {
        Ok(rows) => {
            for row in rows {
                if let Some(session) = row.get("sessionId").and_then(Value::as_str) {
                    correlation.entry(session.to_string()).or_default().1 =
                        text_array(row.get("exceptionFingerprints"));
                }
            }
        }
        Err(err) => tracing::error!(
            "Rum:FinalizeSessions: could not read exception fingerprints for {} session(s) in project {project_id}; finalizing without them: {err}",
            session_ids.len()
        ),
    }
    let traces = read(
        "SpanItemV3",
        &format!("SELECT sessionId AS sessionId, groupUniqArray({MAX_TRACE_IDS_PER_SESSION})(traceId) AS traceIds"),
        "startTime",
        " AND traceId != ''",
    );
    match ch.query_statement_json_values(&traces, &settings).await {
        Ok(rows) => {
            for row in rows {
                if let Some(session) = row.get("sessionId").and_then(Value::as_str) {
                    correlation.entry(session.to_string()).or_default().0 =
                        text_array(row.get("traceIds"));
                }
            }
        }
        Err(err) => tracing::error!(
            "Rum:FinalizeSessions: could not read span trace ids for {} session(s) in project {project_id}; finalizing without them: {err}",
            session_ids.len()
        ),
    }
    correlation
}

#[derive(Debug, Deserialize)]
struct RumCandidateSession {
    #[serde(rename = "projectId")]
    project_id: String,
    #[serde(rename = "rumApplicationId")]
    rum_application_id: String,
    #[serde(rename = "sessionId")]
    session_id: String,
}

fn build_rum_candidate_sql(db: &str, mode: FinalizeMode, now: DateTime<Utc>) -> String {
    match mode {
        FinalizeMode::Ended => {
            let grace_cutoff = (now - ChronoDuration::seconds(SESSION_REPLAY_ENDED_GRACE_SECS))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            let max_idx_cap = SESSION_REPLAY_MAX_CHUNKS_PER_TAB - 1;
            // Sessions currently unfinalized whose every tab has sealed and newest chunk is older than 60s.
            format!(
                "SELECT s.projectId AS projectId, s.rumApplicationId AS rumApplicationId, s.sessionId AS sessionId \
                 FROM ( \
                   SELECT projectId, rumApplicationId, sessionId \
                   FROM {db}.RumSessionV1 \
                   WHERE retentionDate >= now() \
                   GROUP BY projectId, rumApplicationId, sessionId \
                   HAVING argMax(isFinalized, version) = false \
                 ) AS s \
                 INNER JOIN ( \
                   SELECT projectId, rumApplicationId, sessionId \
                   FROM ( \
                     SELECT projectId, rumApplicationId, sessionId, tabId, \
                            max(isFinal) AS tabFinal, max(chunkIndex) AS tabMaxIdx, max(createdAt) AS tabLastAt \
                     FROM {db}.RumSessionChunkV1 \
                     WHERE retentionDate >= now() \
                     GROUP BY projectId, rumApplicationId, sessionId, tabId \
                   ) \
                   GROUP BY projectId, rumApplicationId, sessionId \
                   HAVING min(if(tabFinal = true OR tabMaxIdx >= {max_idx_cap}, 1, 0)) = 1 \
                      AND max(tabLastAt) <= '{grace_cutoff}' \
                 ) AS c \
                 ON s.projectId = c.projectId AND s.rumApplicationId = c.rumApplicationId AND s.sessionId = c.sessionId \
                 LIMIT 200"
            )
        }
        FinalizeMode::IdleTimeout => {
            let cutoff = (now - ChronoDuration::minutes(10))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            format!(
                "SELECT projectId, rumApplicationId, sessionId \
                 FROM {db}.RumSessionV1 \
                 WHERE retentionDate >= now() \
                 GROUP BY projectId, rumApplicationId, sessionId \
                 HAVING argMax(isFinalized, version) = false \
                    AND greatest(argMax(endTime, version), argMax(startTime, version)) <= '{cutoff}' \
                 LIMIT 200"
            )
        }
        FinalizeMode::OrphanSweep => {
            // Sessions with a provisional row in the last 35 days, past the
            // longest a session records; re-checked from a session length
            // before the floor, so a finalized row at an earlier start is seen
            // (`buildNeverFinalizedStatement`).
            let format = |at: DateTime<Utc>| at.format("%Y-%m-%d %H:%M:%S%.3f").to_string();
            let cutoff = format(now - ChronoDuration::milliseconds(SWEEP_MIN_SESSION_AGE_MS));
            let floor = now - ChronoDuration::days(SWEEP_LOOKBACK_DAYS);
            let recheck_floor =
                format(floor - ChronoDuration::milliseconds(SESSION_REPLAY_MAX_SESSION_MS));
            let floor = format(floor);
            format!(
                "SELECT projectId, rumApplicationId, sessionId \
                 FROM {db}.RumSessionV1 \
                 WHERE startTime >= '{recheck_floor}' AND startTime < '{cutoff}' \
                   AND retentionDate >= now() \
                   AND (projectId, rumApplicationId, sessionId) GLOBAL IN ( \
                     SELECT projectId, rumApplicationId, sessionId FROM {db}.RumSessionV1 \
                     WHERE startTime >= '{floor}' AND startTime < '{cutoff}' \
                       AND retentionDate >= now() AND isFinalized = false \
                   ) \
                 GROUP BY projectId, rumApplicationId, sessionId \
                 HAVING argMax(toUInt8(isFinalized), version) = 0 \
                 ORDER BY max(startTime) DESC \
                 LIMIT {MAX_SWEEP_SESSIONS_PER_RUN}"
            )
        }
    }
}

struct RumChunkAggregates {
    chunk_count: i64,
    max_chunk_index: i64,
    missing_chunks: i64,
    event_count: i64,
    payload_bytes: i64,
    error_count: i64,
    rage_count: i64,
    dead_count: i64,
    err_click_count: i64,
    refresh_count: i64,
    click_count: i64,
    custom_event_count: i64,
    custom_sig_count: i64,
    custom_frust_count: i64,
    max_end_offset_ms: i64,
    active_ms: i64,
    first_error_offset_ms: Option<i64>,
    full_snap_indexes: BTreeSet<i32>,
    custom_sig_names: BTreeSet<String>,
    routes: Vec<String>,
    first_url: String,
    last_url: String,
    has_final_chunk: bool,
}

fn aggregate_rum_chunks(chunks: &[Value]) -> RumChunkAggregates {
    let mut agg = RumChunkAggregates {
        chunk_count: 0,
        max_chunk_index: 0,
        missing_chunks: 0,
        event_count: 0,
        payload_bytes: 0,
        error_count: 0,
        rage_count: 0,
        dead_count: 0,
        err_click_count: 0,
        refresh_count: 0,
        click_count: 0,
        custom_event_count: 0,
        custom_sig_count: 0,
        custom_frust_count: 0,
        max_end_offset_ms: 0,
        active_ms: 0,
        first_error_offset_ms: None,
        full_snap_indexes: BTreeSet::new(),
        custom_sig_names: BTreeSet::new(),
        routes: Vec::new(),
        first_url: String::new(),
        last_url: String::new(),
        has_final_chunk: false,
    };
    let mut seen_routes: HashSet<String> = HashSet::new();
    let mut per_tab_indexes: HashMap<String, Vec<i64>> = HashMap::new();

    for c in chunks {
        let Some(co) = c.as_object() else {
            continue;
        };
        let n = |k: &str| {
            co.get(k)
                .and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
                        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                })
                .unwrap_or(0)
        };
        let b = |k: &str| {
            co.get(k)
                .and_then(|v| v.as_bool().or_else(|| v.as_i64().map(|x| x != 0)))
                .unwrap_or(false)
        };
        let tab_id = co
            .get("tabId")
            .and_then(Value::as_str)
            .unwrap_or("tab-0")
            .to_string();
        let cidx = n("chunkIndex");
        let start_off = n("chunkStartOffsetMs");
        let end_off = n("chunkEndOffsetMs").max(start_off);
        let evs = n("eventCount");
        let errs = n("errorCount");
        let clicks = n("clickCount");

        agg.chunk_count += 1;
        agg.max_chunk_index = agg.max_chunk_index.max(cidx);
        agg.event_count += evs;
        agg.payload_bytes += n("payloadBytes");
        agg.error_count += errs;
        agg.rage_count += n("rageClickCount");
        agg.dead_count += n("deadClickCount");
        agg.err_click_count += n("errorClickCount");
        agg.refresh_count += n("refreshRageCount");
        agg.click_count += clicks;
        agg.custom_event_count += n("customEventCount");
        agg.custom_sig_count += n("customSignalCount");
        agg.custom_frust_count += n("customSignalFrustrationCount");
        agg.max_end_offset_ms = agg.max_end_offset_ms.max(end_off);
        if evs > 0 || clicks > 0 {
            agg.active_ms += (end_off - start_off).max(0);
        }
        if errs > 0 {
            agg.first_error_offset_ms = Some(
                agg.first_error_offset_ms
                    .map_or(start_off, |p| p.min(start_off)),
            );
        }
        agg.has_final_chunk |= b("isFinal");
        if b("hasFullSnapshot") {
            if let Ok(ci32) = i32::try_from(cidx) {
                agg.full_snap_indexes.insert(ci32);
            }
        }
        per_tab_indexes.entry(tab_id).or_default().push(cidx);

        if let Some(arr) = co.get("customSignalNames").and_then(Value::as_array) {
            for sn in arr.iter().filter_map(Value::as_str) {
                if !sn.is_empty() {
                    agg.custom_sig_names.insert(sn.to_string());
                }
            }
        }
        if let Some(arr) = co.get("routes").and_then(Value::as_array) {
            for r in arr.iter().filter_map(Value::as_str) {
                if !r.is_empty() && agg.routes.len() < 100 && seen_routes.insert(r.to_string()) {
                    agg.routes.push(r.to_string());
                }
            }
        }
        if let Some(u) = co
            .get("url")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if agg.first_url.is_empty() {
                agg.first_url = u.to_string();
            }
            agg.last_url = u.to_string();
            if agg.routes.len() < 100 && seen_routes.insert(u.to_string()) {
                agg.routes.push(u.to_string());
            }
        }
    }

    for mut idxs in per_tab_indexes.into_values() {
        idxs.sort_unstable();
        idxs.dedup();
        if let Some(&max_i) = idxs.last() {
            let expected = max_i + 1;
            agg.missing_chunks += (expected - idxs.len() as i64).max(0);
        }
    }

    agg
}

async fn build_finalized_rum_session_row(
    deps: &ExecutorDeps,
    ch: &ou_db_ch::ClickHouseClient,
    db: &str,
    mode: FinalizeMode,
    cand: &RumCandidateSession,
) -> Result<Option<Value>, HandlerError> {
    // An erased session gets no header: its deletes are in flight, and a
    // row written now would outlive them (`isSessionErased`). Fails closed.
    match is_session_erased(deps, &cand.project_id, &cand.session_id).await {
        Ok(false) => {}
        Ok(true) => return Ok(None),
        Err(err) => {
            tracing::warn!(
                session_id = %cand.session_id,
                "Rum: could not check the session's erasure tombstone, so it is not sealed this run: {err}"
            );
            return Ok(None);
        }
    }
    let pid_esc = escape_ch_lit(&cand.project_id);
    let aid_esc = escape_ch_lit(&cand.rum_application_id);
    let sid_esc = escape_ch_lit(&cand.session_id);

    // Read newest existing header row so we preserve device/identity/tags/retentionDate.
    let hdr_sql = format!(
        "SELECT * FROM {db}.RumSessionV1 \
         WHERE projectId = '{pid_esc}' \
           AND rumApplicationId = '{aid_esc}' \
           AND sessionId = '{sid_esc}' \
           AND retentionDate >= now() \
         ORDER BY version DESC LIMIT 1"
    );
    let hdr_rows = ch
        .query_readonly_json_rows::<Value>(&hdr_sql, 15)
        .await
        .map_err(failed)?;
    let Some(mut hdr_val) = hdr_rows.into_iter().next() else {
        return Ok(None);
    };
    let Some(hdr_obj) = hdr_val.as_object_mut() else {
        return Ok(None);
    };

    // Read all deduplicated chunks for this session (without payload column).
    let chunk_sql = format!(
        "SELECT tabId, chunkIndex, chunkStartOffsetMs, chunkEndOffsetMs, \
         eventCount, hasFullSnapshot, isFinal, payloadBytes, errorCount, \
         rageClickCount, deadClickCount, errorClickCount, refreshRageCount, \
         clickCount, customEventCount, customSignalCount, customSignalFrustrationCount, \
         customSignalNames, url, routes \
         FROM {db}.RumSessionChunkV1 \
         WHERE projectId = '{pid_esc}' \
           AND rumApplicationId = '{aid_esc}' \
           AND sessionId = '{sid_esc}' \
           AND retentionDate >= now() \
         ORDER BY tabId ASC, chunkIndex ASC, version DESC \
         LIMIT 1 BY tabId, chunkIndex"
    );
    let chunks = ch
        .query_readonly_json_rows::<Value>(&chunk_sql, 30)
        .await
        .map_err(failed)?;
    let agg = aggregate_rum_chunks(&chunks);

    let existing_entry = hdr_obj
        .get("entryUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let final_entry = if !existing_entry.is_empty() {
        existing_entry
    } else {
        agg.first_url
    };
    let existing_exit = hdr_obj
        .get("exitUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let final_exit = if !agg.last_url.is_empty() {
        agg.last_url
    } else if !existing_exit.is_empty() {
        existing_exit
    } else {
        final_entry.clone()
    };

    // The idle and ended finalizers seal only sessions with chunks: one
    // with none is the sweep's, which seals it as lost once it can no
    // longer receive any (`no-chunks`).
    let recording_lost = agg.chunk_count == 0;
    if recording_lost && mode != FinalizeMode::OrphanSweep {
        return Ok(None);
    }

    let existing_dur = hdr_obj
        .get("durationMs")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
        })
        .unwrap_or(0);
    // A lost recording ends where it started: nothing of it is left.
    let duration_ms = if recording_lost {
        0
    } else {
        existing_dur.max(agg.max_end_offset_ms)
    };
    // What the ingest gate left about why uploads stopped wins over the
    // header's own reason: it learned it after the header was written.
    let existing_reason = match seal_hint(deps, &cand.project_id, &cand.session_id).await {
        Some(hint) => hint,
        None => hdr_obj
            .get("sealedReason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    };
    let sealed_reason = if recording_lost {
        "recording-lost"
    } else {
        resolve_sealed_reason(
            &existing_reason,
            agg.has_final_chunk,
            duration_ms,
            agg.max_chunk_index,
        )
    };
    let start_time = hdr_obj
        .get("startTime")
        .map(ou_db_ch::parse_datetime_value)
        .and_then(Result::ok);
    if let Some(start) = start_time {
        hdr_obj.insert(
            "endTime".to_string(),
            json!(ou_db_ch::format_clickhouse_datetime64(
                start + ChronoDuration::milliseconds(duration_ms)
            )),
        );
    }
    let new_version = Utc::now().timestamp_millis().max(1) as u64;

    hdr_obj.insert("version".to_string(), json!(new_version));
    hdr_obj.insert("isFinalized".to_string(), json!(true));
    hdr_obj.insert("sealedReason".to_string(), json!(sealed_reason));
    hdr_obj.insert("durationMs".to_string(), json!(duration_ms));
    hdr_obj.insert("chunkCount".to_string(), json!(agg.chunk_count));
    hdr_obj.insert("maxChunkIndex".to_string(), json!(agg.max_chunk_index));
    hdr_obj.insert("missingChunkCount".to_string(), json!(agg.missing_chunks));
    hdr_obj.insert("eventCount".to_string(), json!(agg.event_count));
    hdr_obj.insert("payloadBytes".to_string(), json!(agg.payload_bytes));
    // A lost recording keeps what the ingest counted from its first
    // chunk: the only evidence left of the session (`sealLostSession`).
    if !recording_lost {
        hdr_obj.insert("hasError".to_string(), json!(agg.error_count > 0));
        hdr_obj.insert("errorCount".to_string(), json!(agg.error_count));
        hdr_obj.insert("rageClickCount".to_string(), json!(agg.rage_count));
        hdr_obj.insert("deadClickCount".to_string(), json!(agg.dead_count));
        hdr_obj.insert("errorClickCount".to_string(), json!(agg.err_click_count));
        hdr_obj.insert("refreshRageCount".to_string(), json!(agg.refresh_count));
        hdr_obj.insert("customSignalCount".to_string(), json!(agg.custom_sig_count));
        hdr_obj.insert(
            "customSignalFrustrationCount".to_string(),
            json!(agg.custom_frust_count),
        );
        hdr_obj.insert(
            "customSignalNames".to_string(),
            json!(agg.custom_sig_names.into_iter().collect::<Vec<_>>()),
        );
    }
    hdr_obj.insert("clickCount".to_string(), json!(agg.click_count));
    hdr_obj.insert(
        "customEventCount".to_string(),
        json!(agg.custom_event_count),
    );
    // Wall clock: never more than the session lasted, however many tabs.
    hdr_obj.insert(
        "activeMs".to_string(),
        json!(agg.active_ms.clamp(0, duration_ms.max(0))),
    );
    hdr_obj.insert(
        "firstErrorOffsetMs".to_string(),
        json!(agg.first_error_offset_ms.unwrap_or(0)),
    );
    hdr_obj.insert("entryUrl".to_string(), json!(final_entry));
    hdr_obj.insert("exitUrl".to_string(), json!(final_exit));
    if !recording_lost {
        hdr_obj.insert("pageCount".to_string(), json!(agg.routes.len().max(1)));
        hdr_obj.insert("routes".to_string(), json!(agg.routes));
    }
    hdr_obj.insert(
        "fullSnapshotChunkIndexes".to_string(),
        json!(agg.full_snap_indexes.into_iter().collect::<Vec<_>>()),
    );
    // Remove DEFAULT-materialized attributeKeys column if ClickHouse returned it,
    // so JSONEachRow insert cleanly recomputes it or preserves mapKeys(attributes).
    hdr_obj.remove("attributeKeys");

    Ok(Some(hdr_val))
}

async fn merge_rum_session_correlations(
    ch: &ou_db_ch::ClickHouseClient,
    mode: FinalizeMode,
    finalized_rows: &mut [Value],
) {
    let mut by_project: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, row) in finalized_rows.iter().enumerate() {
        if let Some(project_id) = row.get("projectId").and_then(Value::as_str) {
            by_project
                .entry(project_id.to_string())
                .or_default()
                .push(index);
        }
    }
    for (project_id, indexes) in by_project {
        let mut session_ids: Vec<String> = Vec::new();
        let mut window: Option<(DateTime<Utc>, DateTime<Utc>)> = None;
        for &index in &indexes {
            let Some(row) = finalized_rows.get(index) else {
                continue;
            };
            if let Some(session) = row.get("sessionId").and_then(Value::as_str) {
                session_ids.push(session.to_string());
            }
            let start = row
                .get("startTime")
                .map(ou_db_ch::parse_datetime_value)
                .and_then(Result::ok);
            let end = row
                .get("endTime")
                .map(ou_db_ch::parse_datetime_value)
                .and_then(Result::ok);
            if let Some(start) = start {
                // The sweep knows a session's start: its window closes a
                // whole session length after it.
                let end = if mode == FinalizeMode::OrphanSweep {
                    start + ChronoDuration::milliseconds(SESSION_REPLAY_MAX_SESSION_MS)
                } else {
                    end.unwrap_or(start).max(start)
                };
                window = Some(match window {
                    Some((low, high)) => (low.min(start), high.max(end)),
                    None => (start, end),
                });
            }
        }
        let Some((low, high)) = window else {
            continue;
        };
        let padding = ChronoDuration::milliseconds(SESSION_CORRELATION_WINDOW_PADDING_MS);
        let correlation =
            session_correlation(ch, &project_id, &session_ids, low - padding, high + padding).await;
        for index in indexes {
            let Some(row) = finalized_rows.get_mut(index).and_then(Value::as_object_mut) else {
                continue;
            };
            let session = row
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let (traces, fingerprints) = correlation.get(&session).cloned().unwrap_or_default();
            let trace_ids = merge_capped(
                &text_array(row.get("traceIds")),
                &traces,
                MAX_TRACE_IDS_PER_SESSION,
            );
            let exception_fingerprints = merge_capped(
                &text_array(row.get("exceptionFingerprints")),
                &fingerprints,
                MAX_EXCEPTION_FINGERPRINTS_PER_SESSION,
            );
            row.insert("traceIds".to_string(), json!(trace_ids));
            row.insert(
                "exceptionFingerprints".to_string(),
                json!(exception_fingerprints),
            );
        }
    }
}

/// Finalizes ended/idle/orphaned `RumSessionV1` headers by computing real aggregate
/// stats from `RumSessionChunkV1` and inserting a finalized `ReplacingMergeTree` row
/// into `RumSessionV1` (NEVER `ALTER TABLE` on a Distributed table; propagates errors).
pub(super) async fn finalize_rum_sessions(
    deps: &ExecutorDeps,
    mode: FinalizeMode,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };
    let db = ch.database();
    let candidate_sql = build_rum_candidate_sql(db, mode, Utc::now());

    let candidates = ch
        .query_readonly_json_rows::<RumCandidateSession>(&candidate_sql, 30)
        .await
        .map_err(failed)?;

    if candidates.is_empty() {
        return Ok(0);
    }

    let mut finalized_rows: Vec<Value> = Vec::new();
    for cand in candidates {
        if deadline.has_passed() {
            break;
        }
        if let Some(row) = build_finalized_rum_session_row(deps, ch, db, mode, &cand).await? {
            finalized_rows.push(row);
        }
    }

    // The traces and exception groups each session took part in, one read
    // of each table per project, merged after the ids its header showed
    // while live.
    merge_rum_session_correlations(ch, mode, &mut finalized_rows).await;

    // Checked again right before the insert: an erasure may have tombstoned
    // a session while its header was being built.
    let mut unerased = Vec::with_capacity(finalized_rows.len());
    for row in finalized_rows {
        let project_id = row
            .get("projectId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let session_id = row
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if let Ok(false) = is_session_erased(deps, project_id, session_id).await {
            unerased.push(row);
        }
    }
    let finalized_rows = unerased;

    if !finalized_rows.is_empty() {
        let mut buf = Vec::with_capacity(finalized_rows.len() * 512);
        for row in &finalized_rows {
            let line = serde_json::to_vec(row).map_err(failed)?;
            buf.extend_from_slice(&line);
            buf.push(b'\n');
        }
        ch.insert_json_each_row_bytes("RumSessionV1", &buf)
            .await
            .map_err(failed)?;
    }

    Ok(u64::try_from(finalized_rows.len()).unwrap_or(0))
}

pub(super) const CHUNK_COPY_COLS: &str = "projectId, sessionId, tabId, chunkIndex, version, \
    rumApplicationId, primaryEntityId, primaryEntityType, sessionStartTime, \
    chunkStartOffsetMs, chunkEndOffsetMs, chunkStartTime, chunkEndTime, \
    eventCount, hasFullSnapshot, isFinal, isPinnedCopy, snapshotPartIndex, \
    snapshotPartTotal, recorderKind, payloadEncoding, schemaVersion, payload, \
    payloadBytes, errorCount, rageClickCount, deadClickCount, errorClickCount, \
    refreshRageCount, routeCount, clickCount, customEventCount, customSignalCount, \
    customSignalFrustrationCount, url, routes, customSignalNames, retentionDate, _id, createdAt";

pub(super) const SESSION_COPY_COLS: &str =
    "projectId, rumApplicationId, primaryEntityId, primaryEntityType, \
    startTime, sessionId, version, isFinalized, sealedReason, endTime, clientReportedStartTime, \
    durationMs, chunkCount, maxChunkIndex, missingChunkCount, eventCount, payloadBytes, \
    viewportWidth, viewportHeight, clockSkewMs, firstErrorOffsetMs, activeMs, errorCount, \
    rageClickCount, deadClickCount, errorClickCount, refreshRageCount, pageCount, clickCount, \
    customEventCount, customSignalCount, customSignalFrustrationCount, hasError, triggerReason, \
    samplePercentageAtCapture, entryUrl, exitUrl, routes, customSignalNames, browserName, \
    browserVersion, osName, deviceType, maskingMode, consentState, recorderKind, recorderVersion, \
    rrwebVersion, appVersion, countryCode, identifiedUserKey, identifiedUserLabel, \
    identifiedUserTraits, visitorId, tags, traceIds, exceptionFingerprints, fidelityNotices, \
    fullSnapshotChunkIndexes, schemaVersion, wireVersion, isLegalHold, isPinnedCopy, \
    attributes, entityKeys, retentionDate, _id, createdAt";

/// Copies chunks and header rows of unmaterialized `RumSessionPin` rows to far-future
/// retention in ClickHouse (`INSERT INTO ... SELECT ...` with non-colliding aliases
/// and `GLOBAL NOT IN`) BEFORE stamping `materializedAt = NOW()` in PostgreSQL (`#14441`).
pub(super) async fn materialize_pinned_sessions(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ref ch) = deps.clickhouse else {
        // Never stamp materializedAt without actually copying rows in ClickHouse.
        return Ok(0);
    };
    // It acts on what it reads, so it reads the primary (#14692).
    let ch = &ch.reading_from_primary();

    type PendingPinRow = (Uuid, Uuid, Uuid, String, Option<DateTime<Utc>>);
    let pins: Vec<PendingPinRow> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "rumApplicationId", "sessionId", "expiresAt"
           FROM "RumSessionPin"
           WHERE "deletedAt" IS NULL
             AND "materializedAt" IS NULL
           ORDER BY "_id" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    if pins.is_empty() {
        return Ok(0);
    }

    let db = ch.database();
    let now = Utc::now();
    let mut materialized = 0u64;

    #[derive(Debug, Deserialize)]
    struct FinalizedCheck {
        fin: u8,
    }
    #[derive(Debug, Deserialize)]
    struct ChunkCnt {
        cnt: u64,
    }

    for (pin_id, project_id, app_id, session_id, expires_at) in pins {
        if deadline.has_passed() {
            break;
        }
        // Skip & soft-delete pins whose expiry already passed.
        if let Some(exp) = expires_at {
            if exp <= now {
                sqlx::query(
                    r#"UPDATE "RumSessionPin" SET "deletedAt" = $2, "updatedAt" = $2 WHERE "_id" = $1"#,
                )
                .bind(pin_id)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
                continue;
            }
        }

        let pid_esc = escape_ch_lit(&project_id.to_string());
        let aid_esc = escape_ch_lit(&app_id.to_string());
        let sid_esc = escape_ch_lit(&session_id);

        // Wait until the session is finalized before materializing its pinned copy.
        let fin_rows = ch
            .query_readonly_json_rows::<FinalizedCheck>(
                &format!(
                    "SELECT toUInt8(argMax(isFinalized, version)) AS fin \
                     FROM {db}.RumSessionV1 \
                     WHERE projectId = '{pid_esc}' \
                       AND rumApplicationId = '{aid_esc}' \
                       AND sessionId = '{sid_esc}' \
                       AND retentionDate >= now()"
                ),
                15,
            )
            .await
            .map_err(failed)?;
        if fin_rows.first().map(|r| r.fin).unwrap_or(0) == 0 {
            continue;
        }

        let chunk_cnt = ch
            .query_readonly_json_rows::<ChunkCnt>(
                &format!(
                    "SELECT count() AS cnt FROM {db}.RumSessionChunkV1 \
                     WHERE projectId = '{pid_esc}' \
                       AND rumApplicationId = '{aid_esc}' \
                       AND sessionId = '{sid_esc}' \
                       AND retentionDate >= now()"
                ),
                15,
            )
            .await
            .map_err(failed)?
            .first()
            .map(|r| r.cnt)
            .unwrap_or(0);
        if chunk_cnt == 0 {
            continue;
        }

        let pinned_retention = expires_at
            .unwrap_or_else(|| now + ChronoDuration::days(SESSION_REPLAY_PIN_FAR_FUTURE_DAYS))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let pinned_version = Utc::now().timestamp_millis().max(1) as u64;

        // Copy chunks to far-future retention. Note non-colliding aliases
        // (`pinnedVersion`, `pinnedRetentionDate`, `pinnedCopy`) so ClickHouse
        // does not shadow physical columns in WHERE/ORDER BY.
        let copy_chunks_sql = format!(
            "INSERT INTO {db}.RumSessionChunkV1 ({CHUNK_COPY_COLS}) \
             SELECT projectId, sessionId, tabId, chunkIndex, \
                    toUInt64({pinned_version}) AS pinnedVersion, \
                    rumApplicationId, primaryEntityId, primaryEntityType, sessionStartTime, \
                    chunkStartOffsetMs, chunkEndOffsetMs, chunkStartTime, chunkEndTime, \
                    eventCount, hasFullSnapshot, isFinal, true AS pinnedCopy, \
                    snapshotPartIndex, snapshotPartTotal, recorderKind, payloadEncoding, \
                    schemaVersion, payload, payloadBytes, errorCount, rageClickCount, \
                    deadClickCount, errorClickCount, refreshRageCount, routeCount, clickCount, \
                    customEventCount, customSignalCount, customSignalFrustrationCount, \
                    url, routes, customSignalNames, \
                    toDateTime('{pinned_retention}') AS pinnedRetentionDate, _id, createdAt \
             FROM {db}.RumSessionChunkV1 \
             WHERE projectId = '{pid_esc}' \
               AND rumApplicationId = '{aid_esc}' \
               AND sessionId = '{sid_esc}' \
               AND retentionDate >= now() \
               AND (tabId, chunkIndex) GLOBAL NOT IN ( \
                 SELECT tabId, chunkIndex FROM {db}.RumSessionChunkV1 \
                 WHERE projectId = '{pid_esc}' \
                   AND rumApplicationId = '{aid_esc}' \
                   AND sessionId = '{sid_esc}' \
                   AND isPinnedCopy = true \
                   AND retentionDate >= now() \
               ) \
             ORDER BY version DESC \
             LIMIT 1 BY tabId, chunkIndex"
        );
        ch.execute(&copy_chunks_sql).await.map_err(failed)?;

        // Copy header row to far-future retention with isPinnedCopy = true.
        let copy_header_sql = format!(
            "INSERT INTO {db}.RumSessionV1 ({SESSION_COPY_COLS}) \
             SELECT projectId, rumApplicationId, primaryEntityId, primaryEntityType, \
                    startTime, sessionId, toUInt64({pinned_version}) AS pinnedVersion, \
                    isFinalized, sealedReason, endTime, clientReportedStartTime, \
                    durationMs, chunkCount, maxChunkIndex, missingChunkCount, eventCount, \
                    payloadBytes, viewportWidth, viewportHeight, clockSkewMs, firstErrorOffsetMs, \
                    activeMs, errorCount, rageClickCount, deadClickCount, errorClickCount, \
                    refreshRageCount, pageCount, clickCount, customEventCount, customSignalCount, \
                    customSignalFrustrationCount, hasError, triggerReason, \
                    samplePercentageAtCapture, entryUrl, exitUrl, routes, customSignalNames, \
                    browserName, browserVersion, osName, deviceType, maskingMode, consentState, \
                    recorderKind, recorderVersion, rrwebVersion, appVersion, countryCode, \
                    identifiedUserKey, identifiedUserLabel, identifiedUserTraits, visitorId, \
                    tags, traceIds, exceptionFingerprints, fidelityNotices, \
                    fullSnapshotChunkIndexes, schemaVersion, wireVersion, isLegalHold, \
                    true AS pinnedCopy, attributes, entityKeys, \
                    toDateTime('{pinned_retention}') AS pinnedRetentionDate, _id, createdAt \
             FROM {db}.RumSessionV1 \
             WHERE projectId = '{pid_esc}' \
               AND rumApplicationId = '{aid_esc}' \
               AND sessionId = '{sid_esc}' \
               AND retentionDate >= now() \
             ORDER BY version DESC \
             LIMIT 1"
        );
        ch.execute(&copy_header_sql).await.map_err(failed)?;

        // Only after BOTH ClickHouse copies succeed, stamp materializedAt in Postgres.
        sqlx::query(
            r#"UPDATE "RumSessionPin"
               SET "materializedAt" = $2, "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pin_id)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        materialized = materialized.saturating_add(1);
    }

    Ok(materialized)
}

/// Reconciles pinned session copies in ClickHouse: soft-deletes expired `RumSessionPin`
/// rows, tops up live pins with any late-arriving chunks, and reverts/deletes pinned
/// copies on `*Local ON CLUSTER` tables when no active pin remains (`#14441`).
pub(super) async fn reconcile_pinned_copies(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();

    // 1. Soft-delete expired pins in Postgres.
    let expired_res = sqlx::query(
        r#"UPDATE "RumSessionPin"
           SET "deletedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "RumSessionPin"
               WHERE "deletedAt" IS NULL
                 AND "expiresAt" IS NOT NULL
                 AND "expiresAt" <= $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    let mut reconciled = expired_res.rows_affected();

    let Some(ref ch) = deps.clickhouse else {
        return Ok(reconciled);
    };
    // It acts on what it reads, so it reads the primary (#14692).
    let ch = &ch.reading_from_primary();
    let db = ch.database();
    let cluster_clause = clickhouse_on_cluster_clause(deps, ch).await;

    #[derive(Debug, Deserialize)]
    struct PinnedSessionKey {
        #[serde(rename = "projectId")]
        project_id: String,
        #[serde(rename = "rumApplicationId")]
        rum_application_id: String,
        #[serde(rename = "sessionId")]
        session_id: String,
    }

    let pinned_sessions = ch
        .query_readonly_json_rows::<PinnedSessionKey>(
            &format!(
                "SELECT DISTINCT projectId, rumApplicationId, sessionId \
                 FROM {db}.RumSessionV1 \
                 WHERE isPinnedCopy = true AND retentionDate >= now() \
                 LIMIT 200"
            ),
            30,
        )
        .await
        .map_err(failed)?;

    for item in pinned_sessions {
        if deadline.has_passed() {
            break;
        }
        let Ok(pid) = Uuid::parse_str(item.project_id.trim()) else {
            continue;
        };
        let Ok(aid) = Uuid::parse_str(item.rum_application_id.trim()) else {
            continue;
        };
        let pid_esc = escape_ch_lit(&item.project_id);
        let aid_esc = escape_ch_lit(&item.rum_application_id);
        let sid_esc = escape_ch_lit(&item.session_id);

        let active_pin: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(
            r#"SELECT "expiresAt"
               FROM "RumSessionPin"
               WHERE "projectId" = $1
                 AND "rumApplicationId" = $2
                 AND "sessionId" = $3
                 AND "deletedAt" IS NULL
                 AND ("expiresAt" IS NULL OR "expiresAt" > $4)
               LIMIT 1"#,
        )
        .bind(pid)
        .bind(aid)
        .bind(&item.session_id)
        .bind(now)
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?;

        let version_ms = Utc::now().timestamp_millis().max(1) as u64;

        if let Some(pin_expires) = active_pin {
            // Top up any late-arriving non-pinned chunks into the pinned retention tier.
            let pinned_retention = pin_expires
                .unwrap_or_else(|| now + ChronoDuration::days(SESSION_REPLAY_PIN_FAR_FUTURE_DAYS))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            let topup_sql = format!(
                "INSERT INTO {db}.RumSessionChunkV1 ({CHUNK_COPY_COLS}) \
                 SELECT projectId, sessionId, tabId, chunkIndex, \
                        toUInt64({version_ms}) AS pinnedVersion, \
                        rumApplicationId, primaryEntityId, primaryEntityType, sessionStartTime, \
                        chunkStartOffsetMs, chunkEndOffsetMs, chunkStartTime, chunkEndTime, \
                        eventCount, hasFullSnapshot, isFinal, true AS pinnedCopy, \
                        snapshotPartIndex, snapshotPartTotal, recorderKind, payloadEncoding, \
                        schemaVersion, payload, payloadBytes, errorCount, rageClickCount, \
                        deadClickCount, errorClickCount, refreshRageCount, routeCount, clickCount, \
                        customEventCount, customSignalCount, customSignalFrustrationCount, \
                        url, routes, customSignalNames, \
                        toDateTime('{pinned_retention}') AS pinnedRetentionDate, _id, createdAt \
                 FROM {db}.RumSessionChunkV1 \
                 WHERE projectId = '{pid_esc}' \
                   AND rumApplicationId = '{aid_esc}' \
                   AND sessionId = '{sid_esc}' \
                   AND isPinnedCopy = false \
                   AND retentionDate >= now() \
                   AND (tabId, chunkIndex) GLOBAL NOT IN ( \
                     SELECT tabId, chunkIndex FROM {db}.RumSessionChunkV1 \
                     WHERE projectId = '{pid_esc}' \
                       AND rumApplicationId = '{aid_esc}' \
                       AND sessionId = '{sid_esc}' \
                       AND isPinnedCopy = true \
                       AND retentionDate >= now() \
                   ) \
                 ORDER BY version DESC \
                 LIMIT 1 BY tabId, chunkIndex"
            );
            ch.execute(&topup_sql).await.map_err(failed)?;
        } else {
            // No active pin remains: revert header to ordinary retention and delete pinned copies on *Local tables.
            let ret_days: i64 = sqlx::query_scalar::<_, Option<i32>>(
                r#"SELECT "sessionReplayRetentionInDays"
                   FROM "RumApplication"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(aid)
            .bind(pid)
            .fetch_optional(&deps.pool)
            .await
            .ok()
            .flatten()
            .flatten()
            .map(i64::from)
            .filter(|&d| d > 0)
            .unwrap_or(SESSION_REPLAY_DEFAULT_RETENTION_DAYS);

            let revert_sql = format!(
                "INSERT INTO {db}.RumSessionV1 ({SESSION_COPY_COLS}) \
                 SELECT projectId, rumApplicationId, primaryEntityId, primaryEntityType, \
                        startTime, sessionId, toUInt64({version_ms}) AS revertVersion, \
                        isFinalized, sealedReason, endTime, clientReportedStartTime, \
                        durationMs, chunkCount, maxChunkIndex, missingChunkCount, eventCount, \
                        payloadBytes, viewportWidth, viewportHeight, clockSkewMs, firstErrorOffsetMs, \
                        activeMs, errorCount, rageClickCount, deadClickCount, errorClickCount, \
                        refreshRageCount, pageCount, clickCount, customEventCount, customSignalCount, \
                        customSignalFrustrationCount, hasError, triggerReason, \
                        samplePercentageAtCapture, entryUrl, exitUrl, routes, customSignalNames, \
                        browserName, browserVersion, osName, deviceType, maskingMode, consentState, \
                        recorderKind, recorderVersion, rrwebVersion, appVersion, countryCode, \
                        identifiedUserKey, identifiedUserLabel, identifiedUserTraits, visitorId, \
                        tags, traceIds, exceptionFingerprints, fidelityNotices, \
                        fullSnapshotChunkIndexes, schemaVersion, wireVersion, isLegalHold, \
                        false AS revertPinnedCopy, attributes, entityKeys, \
                        toDateTime(startTime) + toIntervalDay({ret_days}) AS ordinaryRetentionDate, \
                        _id, createdAt \
                 FROM {db}.RumSessionV1 \
                 WHERE projectId = '{pid_esc}' \
                   AND rumApplicationId = '{aid_esc}' \
                   AND sessionId = '{sid_esc}' \
                   AND retentionDate >= now() \
                 ORDER BY version DESC \
                 LIMIT 1"
            );
            ch.execute(&revert_sql).await.map_err(failed)?;

            let del_chunks_sql = format!(
                "ALTER TABLE {db}.RumSessionChunkV1Local{cluster_clause} DELETE \
                 WHERE projectId = '{pid_esc}' \
                   AND rumApplicationId = '{aid_esc}' \
                   AND sessionId = '{sid_esc}' \
                   AND isPinnedCopy = true"
            );
            ch.execute(&del_chunks_sql).await.map_err(failed)?;

            let del_hdr_sql = format!(
                "ALTER TABLE {db}.RumSessionV1Local{cluster_clause} DELETE \
                 WHERE projectId = '{pid_esc}' \
                   AND rumApplicationId = '{aid_esc}' \
                   AND sessionId = '{sid_esc}' \
                   AND isPinnedCopy = true"
            );
            ch.execute(&del_hdr_sql).await.map_err(failed)?;
            reconciled = reconciled.saturating_add(1);
        }
    }

    Ok(reconciled)
}
