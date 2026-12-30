//! Stored synthetic monitor log screenshot clearing walk.

use super::*;
use crate::catalog::JobExecutionResult;
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

// ---------------------------------------------------------------------------------------------
// Monitor:ClearStoredLogScreenshots
// ---------------------------------------------------------------------------------------------

/// Whether a Synthetic run's screenshots hold anything: a name with an image.
pub(super) fn run_has_screenshots(run: &Value) -> bool {
    run.get(SCREENSHOTS_FIELD)
        .and_then(Value::as_object)
        .is_some_and(|screenshots| !screenshots.is_empty())
}

/// Whether a log carries a Synthetic monitor's screenshots anywhere (Node's
/// `StateChangeLogScreenshots.hasAny`).
pub(super) fn has_screenshots(value: &Value, depth: usize) -> bool {
    if depth > SCREENSHOTS_MAX_DEPTH {
        return false;
    }
    match value {
        Value::Array(items) => items.iter().any(|item| has_screenshots(item, depth + 1)),
        Value::Object(object) => object.iter().any(|(key, child)| {
            let runs = child.as_array().filter(|_| key == SYNTHETIC_RUNS_FIELD);
            runs.is_some_and(|runs| runs.iter().any(run_has_screenshots))
                || has_screenshots(child, depth + 1)
        }),
        _ => false,
    }
}

pub(super) fn copy_without_screenshots(value: &Value, depth: usize) -> Value {
    if depth > SCREENSHOTS_MAX_DEPTH {
        return value.clone();
    }
    match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| copy_without_screenshots(item, depth + 1))
                .collect(),
        ),
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(key, child)| {
                    let copy = match child {
                        Value::Array(runs) if key == SYNTHETIC_RUNS_FIELD => Value::Array(
                            runs.iter()
                                .map(|run| run_without_screenshots(run, depth + 2))
                                .collect(),
                        ),
                        _ => copy_without_screenshots(child, depth + 1),
                    };
                    (key.clone(), copy)
                })
                .collect(),
        ),
        _ => value.clone(),
    }
}

/// One Synthetic run, its screenshots left out when it had some.
pub(super) fn run_without_screenshots(run: &Value, depth: usize) -> Value {
    let mut copy = copy_without_screenshots(run, depth);
    if let (true, Value::Object(fields)) = (run_has_screenshots(run), &mut copy) {
        fields.remove(SCREENSHOTS_FIELD);
        fields.insert(SCREENSHOTS_OMITTED_FIELD.to_string(), json!(true));
    }
    copy
}

/// The log as a state change keeps it (Node's `StateChangeLogScreenshots.leaveOut`): a copy
/// without a Synthetic monitor's screenshots, each run that had some saying so, or none when
/// the log has none to leave out.
pub fn leave_out_screenshots(log: &Value) -> Option<Value> {
    (log.is_object() && has_screenshots(log, 0)).then(|| copy_without_screenshots(log, 0))
}

/// What one read batch did with each of its rows.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ScreenshotOutcome {
    /// Its log was read into this process: it holds screenshots, by Postgres.
    pub(super) is_read: bool,
    /// It holds screenshots, or may, but is too big to read: logged and left as it is.
    pub(super) is_too_big_to_read: bool,
    /// Its screenshots were cleared.
    pub(super) is_cleared: bool,
    /// Reading or writing it failed: logged, and tried again next run.
    pub(super) is_failed: bool,
}

/// What the screenshot walk did in a run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredLogScreenshotsSummary {
    /// Tables whose walk the run worked on, the failed ones among them.
    pub tables: u64,
    /// Logs read into this process: those that hold screenshots.
    pub rows_read: u64,
    /// Logs too big to read: logged and left as they are.
    pub rows_too_big_to_read: u64,
    /// Logs whose screenshots were cleared.
    pub rows_cleared: u64,
    /// What those logs took as stored, before.
    pub stored_bytes_cleared: i64,
    /// Rows that failed: logged, and tried again next run.
    pub failed_rows: u64,
    /// Tables whose walk failed this run: logged, and tried again next run.
    pub failed_tables: u64,
    /// Tables whose walk reached its end this run: never walked again.
    pub finished_tables: Vec<StoredLogTable>,
    /// The time budget ran out before every table was done.
    pub is_cut_short: bool,
    /// Every table was done before the run: it read nothing else.
    pub is_every_table_done: bool,
}

#[derive(Debug, Default)]
pub(super) struct ScreenshotTableResult {
    pub(super) rows_read: u64,
    pub(super) rows_too_big_to_read: u64,
    pub(super) rows_cleared: u64,
    pub(super) stored_bytes_cleared: i64,
    pub(super) failed_rows: u64,
    pub(super) is_finished: bool,
    pub(super) is_cut_short: bool,
}

pub(super) const SCREENSHOTS_WALK: &str = "Stored log screenshots";

/// The rows of `ids` whose log holds a Synthetic run's screenshots, as Postgres finds them:
/// each with the size it is stored at and, when that is `max_stored_bytes` or less, the log as
/// text. Every other log stays in Postgres.
pub(super) fn read_logs_statement(
    table: StoredLogTable,
    ids: Vec<Uuid>,
    max_stored_bytes: i64,
) -> Statement {
    let column = table.column();
    Statement {
        sql: format!(
            "SELECT t.\"_id\"::text AS \"id\", pg_column_size(t.\"{column}\") AS \"storedBytes\",
  CASE WHEN pg_column_size(t.\"{column}\") <= $3 THEN t.\"{column}\"::text END AS \"log\"
FROM \"{table}\" t
WHERE t.\"_id\" = ANY($1::uuid[])
  AND t.\"{column}\" IS NOT NULL
  AND jsonb_path_exists(t.\"{column}\", $2::jsonpath, '{{}}'::jsonb, true)",
            table = table.name()
        ),
        params: vec![
            Param::Uuids(ids),
            Param::Text(SCREENSHOTS_JSON_PATH.to_string()),
            Param::Int(to_positive_count(max_stored_bytes)),
        ],
    }
}

/// One row's log, without its screenshots: that column alone, by the row's id, and only if it
/// is still stored at the size it was read at.
pub(super) fn clear_log_statement(
    table: StoredLogTable,
    id: Uuid,
    log: &Value,
    read_stored_bytes: i64,
) -> Statement {
    let column = table.column();
    Statement {
        sql: format!(
            "UPDATE \"{table}\" t
SET \"{column}\" = $2::jsonb
WHERE t.\"_id\" = $1::uuid
  AND pg_column_size(t.\"{column}\") = $3
RETURNING t.\"_id\"::text AS \"id\"",
            table = table.name()
        ),
        params: vec![
            Param::Uuid(id),
            Param::Text(log.to_string()),
            Param::Int(read_stored_bytes),
        ],
    }
}

/// One row's log, stored too big to read here, without the screenshots of its top-level runs
/// (where a check keeps them), cleared by Postgres by the same rule; written only when such a
/// run is there, and only while the log is stored at the size it was read at.
pub(super) fn clear_log_in_database_statement(
    table: StoredLogTable,
    id: Uuid,
    read_stored_bytes: i64,
) -> Statement {
    const TEMPLATE: &str = r#"UPDATE "__TABLE__" t
SET "__COLUMN__" = jsonb_set(t."__COLUMN__", '{syntheticMonitorResponse}', (
  SELECT jsonb_agg(
    CASE WHEN __HAS_SCREENSHOTS__
      THEN (r."run" - 'screenshots') || '{"areScreenshotsOmitted": true}'::jsonb
      ELSE r."run"
    END ORDER BY r."n")
  FROM jsonb_array_elements(__RUNS__) WITH ORDINALITY AS r("run", "n")
))
WHERE t."_id" = $1::uuid
  AND pg_column_size(t."__COLUMN__") = $2
  AND jsonb_typeof(__RUNS__) = 'array'
  AND EXISTS (
    SELECT 1 FROM jsonb_array_elements(__RUNS__) AS r("run")
    WHERE __HAS_SCREENSHOTS__
  )
RETURNING t."_id"::text AS "id", pg_column_size(t."__COLUMN__") AS "storedBytes""#;
    let column = table.column();
    Statement {
        sql: TEMPLATE
            .replace(
                "__HAS_SCREENSHOTS__",
                r#"jsonb_typeof(r."run"->'screenshots') = 'object' AND r."run"->'screenshots' <> '{}'::jsonb"#,
            )
            .replace("__RUNS__", &format!("t.\"{column}\"->'syntheticMonitorResponse'"))
            .replace("__TABLE__", table.name())
            .replace("__COLUMN__", column),
        params: vec![Param::Uuid(id), Param::Int(read_stored_bytes)],
    }
}

/// A page's rows split into read batches, in order: at most `max_rows` each, and at most
/// `max_stored_bytes` of them - a row bigger than that alone.
pub(super) fn to_read_batches(
    candidates: &[Candidate],
    max_rows: usize,
    max_stored_bytes: i64,
) -> Vec<Vec<Candidate>> {
    let max_rows = max_rows.max(1);
    let mut batches = Vec::new();
    let mut batch: Vec<Candidate> = Vec::new();
    let mut batch_bytes: i64 = 0;
    for candidate in candidates {
        if !batch.is_empty()
            && (batch.len() >= max_rows
                || batch_bytes.saturating_add(candidate.stored_bytes) > max_stored_bytes)
        {
            batches.push(std::mem::take(&mut batch));
            batch_bytes = 0;
        }
        batch.push(*candidate);
        batch_bytes = batch_bytes.saturating_add(candidate.stored_bytes);
    }
    if !batch.is_empty() {
        batches.push(batch);
    }
    batches
}

/// The screenshot walk of every table not done yet, in turn, as far as the time budget - and
/// the job's deadline - go (Node's `StoredLogScreenshots.run`). One table's failure is logged
/// and the rest go on: it is tried again next run.
pub async fn run_stored_log_screenshots(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    limits: &StoredCheckLimits,
) -> Result<StoredLogScreenshotsSummary, HandlerError> {
    let clock = RunClock::start(limits.time_budget, deadline);
    let mut summary = StoredLogScreenshotsSummary::default();
    let done = read_done_tables(
        &deps.pool,
        SCREENSHOTS_DONE_MARKER_PREFIX,
        &STORED_LOG_TABLES,
    )
    .await
    .map_err(failed)?;
    let tables_left: Vec<StoredLogTable> = STORED_LOG_TABLES
        .into_iter()
        .filter(|table| !done.contains(table))
        .collect();
    if tables_left.is_empty() {
        summary.is_every_table_done = true;
        return Ok(summary);
    }
    for table in tables_left {
        if clock.is_out_of_time() {
            summary.is_cut_short = true;
            return Ok(summary);
        }
        summary.tables += 1;
        match clear_table(deps, table, limits, &clock).await {
            Ok(result) => {
                summary.rows_read += result.rows_read;
                summary.rows_too_big_to_read += result.rows_too_big_to_read;
                summary.rows_cleared += result.rows_cleared;
                summary.stored_bytes_cleared += result.stored_bytes_cleared;
                summary.failed_rows += result.failed_rows;
                if result.is_finished {
                    summary.finished_tables.push(table);
                }
                if result.is_cut_short {
                    summary.is_cut_short = true;
                    return Ok(summary);
                }
            }
            Err(error) => {
                summary.failed_tables += 1;
                tracing::error!(
                    error = %error,
                    "{SCREENSHOTS_WALK}: clearing the screenshots kept in {table}.{} failed. It is tried again next run, from where its walk got to.",
                    table.column()
                );
            }
        }
    }
    Ok(summary)
}

/// One table's walk, from where it got to, a page at a time, until it reaches the table's end
/// (then the table is marked done), or the time budget runs out, or a row fails: then where
/// it got to is kept, and the next run starts there.
pub(super) async fn clear_table(
    deps: &ExecutorDeps,
    table: StoredLogTable,
    limits: &StoredCheckLimits,
    clock: &RunClock<'_>,
) -> Result<ScreenshotTableResult, HandlerError> {
    let mut result = ScreenshotTableResult::default();
    let mut cursor = read_cursor_text(
        deps,
        SCREENSHOTS_WALK,
        SCREENSHOTS_CURSOR_NAMESPACE,
        table,
        "the beginning",
    )
    .await
    .and_then(|text| Uuid::parse_str(&text).ok());

    loop {
        if clock.is_out_of_time() {
            result.is_cut_short = true;
            return Ok(result);
        }
        let (page_end, candidates) = read_page_by_id(
            &deps.pool,
            table,
            cursor,
            limits.scan_page_size,
            SCREENSHOTS_CANDIDATE_MIN_STORED_BYTES,
        )
        .await?;

        // The last row every row up to which is done: the walk keeps it when it stops inside
        // the page.
        let mut done_through = cursor;
        let mut has_failed = false;
        let mut is_cut_short = false;
        for batch in to_read_batches(
            &candidates,
            limits.read_batch_size,
            limits.read_batch_max_stored_bytes,
        ) {
            if clock.is_out_of_time() {
                is_cut_short = true;
                break;
            }
            for (candidate, outcome) in clear_batch(&deps.pool, table, &batch, limits).await {
                if outcome.is_read {
                    result.rows_read += 1;
                }
                if outcome.is_too_big_to_read {
                    result.rows_too_big_to_read += 1;
                }
                if outcome.is_cleared {
                    result.rows_cleared += 1;
                    result.stored_bytes_cleared += candidate.stored_bytes;
                }
                if outcome.is_failed {
                    result.failed_rows += 1;
                    has_failed = true;
                } else if !has_failed {
                    done_through = Some(candidate.id);
                }
            }
        }

        if has_failed || is_cut_short {
            if let Some(done_through) = done_through.filter(|id| Some(*id) != cursor) {
                save_cursor_text(
                    deps,
                    SCREENSHOTS_WALK,
                    SCREENSHOTS_CURSOR_NAMESPACE,
                    table,
                    done_through.to_string(),
                    "the beginning",
                )
                .await;
            }
            result.is_cut_short = is_cut_short;
            return Ok(result);
        }

        let Some(page_end) = page_end else {
            mark_table_done(&deps.pool, SCREENSHOTS_DONE_MARKER_PREFIX, table)
                .await
                .map_err(failed)?;
            forget_cursor(deps, SCREENSHOTS_WALK, SCREENSHOTS_CURSOR_NAMESPACE, table).await;
            result.is_finished = true;
            return Ok(result);
        };
        cursor = Some(page_end);
        save_cursor_text(
            deps,
            SCREENSHOTS_WALK,
            SCREENSHOTS_CURSOR_NAMESPACE,
            table,
            page_end.to_string(),
            "the beginning",
        )
        .await;
    }
}

/// One read batch: Postgres looks in each row's log for screenshots, and only a log that holds
/// some is read here, judged by [`leave_out_screenshots`] and, when it changes, written back
/// without them. A read that goes past what Postgres allows one statement is asked again a
/// row at a time, and a row that still does is left as it is; a read that fails otherwise
/// fails the batch's rows, logged once.
pub(super) async fn clear_batch(
    pool: &PgPool,
    table: StoredLogTable,
    candidates: &[Candidate],
    limits: &StoredCheckLimits,
) -> Vec<(Candidate, ScreenshotOutcome)> {
    match read_logs(pool, table, candidates, limits).await {
        Ok(found) => clear_found(pool, table, candidates, found, limits).await,
        Err(error) if is_over_database_limits(&error) && candidates.len() > 1 => {
            // Each row alone, so one row past the limits does not hold up the rest.
            let mut outcomes = Vec::with_capacity(candidates.len());
            for candidate in candidates {
                let alone = std::slice::from_ref(candidate);
                match read_logs(pool, table, alone, limits).await {
                    Ok(found) => {
                        outcomes.extend(clear_found(pool, table, alone, found, limits).await)
                    }
                    Err(error) => outcomes.extend(read_failed(table, alone, &error)),
                }
            }
            outcomes
        }
        Err(error) => read_failed(table, candidates, &error),
    }
}

/// What a read that failed leaves of its rows: too big to look through, when Postgres could
/// not within its limits; failed, to be tried again next run, otherwise.
pub(super) fn read_failed(
    table: StoredLogTable,
    candidates: &[Candidate],
    error: &sqlx::Error,
) -> Vec<(Candidate, ScreenshotOutcome)> {
    let ids = candidates
        .iter()
        .map(|candidate| candidate.id.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let column = table.column();
    let outcome = if is_over_database_limits(error) {
        tracing::warn!(
            "{SCREENSHOTS_WALK}: {table}.{column} of row {ids} could not be looked through within the database's limits, so it is left as it is."
        );
        ScreenshotOutcome {
            is_too_big_to_read: true,
            ..ScreenshotOutcome::default()
        }
    } else {
        tracing::error!(
            error = %error,
            "{SCREENSHOTS_WALK}: reading {table}.{column} of rows {ids} failed. They are tried again next run."
        );
        ScreenshotOutcome {
            is_failed: true,
            ..ScreenshotOutcome::default()
        }
    };
    candidates
        .iter()
        .map(|candidate| (*candidate, outcome))
        .collect()
}

/// A row of the read: the size its log is stored at, and the log as text when it was small
/// enough to read.
pub(super) type FoundLog = (Option<i64>, Option<String>);

pub(super) async fn read_logs(
    pool: &PgPool,
    table: StoredLogTable,
    candidates: &[Candidate],
    limits: &StoredCheckLimits,
) -> Result<HashMap<Uuid, FoundLog>, sqlx::Error> {
    let statement = read_logs_statement(
        table,
        candidates.iter().map(|candidate| candidate.id).collect(),
        limits.read_max_stored_bytes,
    );
    let rows = run_in_own_transaction(pool, &statement, limits).await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let id = read_id(row, "id")?;
            let log = row.try_get::<Option<String>, _>("log").ok().flatten();
            Some((id, (read_stored_bytes(row), log)))
        })
        .collect())
}

pub(super) async fn clear_found(
    pool: &PgPool,
    table: StoredLogTable,
    candidates: &[Candidate],
    mut found: HashMap<Uuid, FoundLog>,
    limits: &StoredCheckLimits,
) -> Vec<(Candidate, ScreenshotOutcome)> {
    let column = table.column();
    let mut outcomes = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        // No screenshots, by Postgres - or deleted, or emptied, since the page was read:
        // nothing to clear, and nothing read.
        let Some((stored_bytes, text)) = found.remove(&candidate.id) else {
            outcomes.push((*candidate, ScreenshotOutcome::default()));
            continue;
        };
        // Screenshots, but stored too big to read here: Postgres clears them.
        let (Some(text), Some(stored_bytes)) = (text, stored_bytes) else {
            let read_stored_bytes = stored_bytes.unwrap_or(candidate.stored_bytes);
            outcomes.push((
                *candidate,
                clear_in_database(pool, table, candidate, read_stored_bytes, limits).await,
            ));
            continue;
        };
        let written = match serde_json::from_str::<Value>(&text) {
            Ok(log) => match leave_out_screenshots(&log) {
                // A log with no screenshots by the rule is left untouched.
                None => Ok(false),
                Some(without) => run_in_own_transaction(
                    pool,
                    &clear_log_statement(table, candidate.id, &without, stored_bytes),
                    limits,
                )
                .await
                .map(|rows| !rows.is_empty())
                .map_err(|error| error.to_string()),
            },
            Err(error) => Err(error.to_string()),
        };
        outcomes.push((
            *candidate,
            match written {
                // Not written: the log was rewritten since it was read, by someone else.
                Ok(is_cleared) => ScreenshotOutcome {
                    is_read: true,
                    is_cleared,
                    ..ScreenshotOutcome::default()
                },
                Err(error) => {
                    tracing::error!(
                        error = %error,
                        "{SCREENSHOTS_WALK}: clearing {table}.{column} of row {} failed. It is tried again next run.",
                        candidate.id
                    );
                    ScreenshotOutcome {
                        is_read: true,
                        is_failed: true,
                        ..ScreenshotOutcome::default()
                    }
                }
            },
        ));
        // One log's work at a time: let the rest of the process run.
        tokio::task::yield_now().await;
    }
    outcomes
}

/// One row whose log holds screenshots but is stored too big to read here: the screenshots of
/// its top-level runs cleared by Postgres. A log that keeps them elsewhere, or that Postgres
/// cannot rewrite within its limits, is logged and left as it is; any other failure is tried
/// again next run.
pub(super) async fn clear_in_database(
    pool: &PgPool,
    table: StoredLogTable,
    candidate: &Candidate,
    read_stored_bytes: i64,
    limits: &StoredCheckLimits,
) -> ScreenshotOutcome {
    let column = table.column();
    let left_as_it_is = ScreenshotOutcome {
        is_too_big_to_read: true,
        ..ScreenshotOutcome::default()
    };
    match run_in_own_transaction(
        pool,
        &clear_log_in_database_statement(table, candidate.id, read_stored_bytes),
        limits,
    )
    .await
    {
        Ok(rows) if !rows.is_empty() => ScreenshotOutcome {
            is_cleared: true,
            ..ScreenshotOutcome::default()
        },
        Ok(_) => {
            tracing::warn!(
                "{SCREENSHOTS_WALK}: {table}.{column} of row {} holds screenshots but is stored at {}, too big to read, and keeps them where they cannot be cleared in the database (or changed since), so it is left as it is.",
                candidate.id,
                format_stored_bytes(read_stored_bytes)
            );
            left_as_it_is
        }
        Err(error) if is_over_database_limits(&error) => {
            tracing::warn!(
                "{SCREENSHOTS_WALK}: {table}.{column} of row {} holds screenshots but is stored at {}, too big to clear within the database's limits, so it is left as it is.",
                candidate.id,
                format_stored_bytes(read_stored_bytes)
            );
            left_as_it_is
        }
        Err(error) => {
            tracing::error!(
                error = %error,
                "{SCREENSHOTS_WALK}: clearing {table}.{column} of row {} in the database failed. It is tried again next run.",
                candidate.id
            );
            ScreenshotOutcome {
                is_failed: true,
                ..ScreenshotOutcome::default()
            }
        }
    }
}

/// `Monitor:ClearStoredLogScreenshots`: the screenshot walk, its failed tables and rows
/// reported so the run ends failed once the rest was worked on (#13052).
pub async fn clear_stored_log_screenshots(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
    limits: &StoredCheckLimits,
) -> Result<JobExecutionResult, HandlerError> {
    let summary = match run_stored_log_screenshots(deps, &ctx.deadline, limits).await {
        Ok(summary) => summary,
        Err(error) => {
            tracing::error!(
                error = %error,
                "{SCREENSHOTS_WALK}: clearing the screenshots kept in stored logs failed. It is tried again next run."
            );
            return Err(error);
        }
    };
    ctx.report.partial(
        "tables",
        summary.failed_tables,
        summary.tables.saturating_sub(summary.failed_tables),
        None,
    );
    ctx.report.partial(
        "stored logs",
        summary.failed_rows,
        summary.rows_cleared + summary.rows_too_big_to_read,
        None,
    );
    let said = describe_screenshots(&summary);
    if let Some(said) = &said {
        tracing::info!("{said}");
    }
    Ok(JobExecutionResult {
        records_processed: summary.rows_cleared,
        summary: said.unwrap_or_else(|| {
            if summary.is_every_table_done {
                format!("{SCREENSHOTS_WALK}: every table is done.")
            } else {
                format!("{SCREENSHOTS_WALK}: nothing to clear.")
            }
        }),
    })
}

pub(super) fn joined(tables: &[StoredLogTable]) -> String {
    tables
        .iter()
        .map(|table| table.name())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The line Node logs for a screenshot run, or none when it did nothing to tell.
pub(super) fn describe_screenshots(summary: &StoredLogScreenshotsSummary) -> Option<String> {
    if summary.rows_cleared == 0
        && summary.rows_too_big_to_read == 0
        && summary.finished_tables.is_empty()
        && summary.failed_rows == 0
        && summary.failed_tables == 0
    {
        return None;
    }
    let cleared = summary.rows_cleared;
    let mut parts = vec![format!(
        "cleared the Synthetic monitor screenshots kept in {cleared} stored {} ({} as stored)",
        plural(cleared, "log", "logs"),
        format_stored_bytes(summary.stored_bytes_cleared)
    )];
    let too_big = summary.rows_too_big_to_read;
    if too_big > 0 {
        parts.push(format!(
            "{too_big} {} too big to read and {} left as {}",
            plural(too_big, "log was", "logs were"),
            plural(too_big, "is", "are"),
            plural(too_big, "it is", "they are")
        ));
    }
    push_common_parts(
        &mut parts,
        &summary.finished_tables,
        summary.failed_rows,
        summary.failed_tables,
        summary.is_cut_short,
    );
    Some(format!("{SCREENSHOTS_WALK}: {}.", parts.join("; ")))
}

pub(super) fn push_common_parts(
    parts: &mut Vec<String>,
    finished_tables: &[StoredLogTable],
    failed_rows: u64,
    failed_tables: u64,
    is_cut_short: bool,
) {
    if !finished_tables.is_empty() {
        parts.push(format!(
            "{} {} done and not read again",
            joined(finished_tables),
            if finished_tables.len() == 1 {
                "is"
            } else {
                "are"
            }
        ));
    }
    if failed_rows > 0 {
        parts.push(format!(
            "{failed_rows} {} failed and {} tried again next run",
            plural(failed_rows, "row", "rows"),
            plural(failed_rows, "is", "are")
        ));
    }
    if failed_tables > 0 {
        parts.push(format!(
            "{failed_tables} {} failed and {} tried again next run",
            plural(failed_tables, "table", "tables"),
            plural(failed_tables, "is", "are")
        ));
    }
    if is_cut_short {
        parts.push("the rest wait for the next run".to_string());
    }
}
