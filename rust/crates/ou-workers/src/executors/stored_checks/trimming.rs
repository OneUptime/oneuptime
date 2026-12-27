//! Oversized and aged stored monitor check trimming walks.

use super::screenshots::*;
use super::*;
use crate::catalog::JobExecutionResult;
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

// ---------------------------------------------------------------------------------------------
// Trimming one row (the oversized and the aged walks)
// ---------------------------------------------------------------------------------------------

/// How one row's trim went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrimOutcome {
    /// Trimmed in SQL.
    Trimmed,
    /// Too big to trim in SQL: replaced by the markers alone.
    ReplacedByMarkers,
    /// Trimmed, deleted or emptied since the page was read: nothing written.
    Skipped,
    /// Logged, and tried again next run.
    Failed,
}

/// One row: trimmed by `trim`, or, when Postgres cannot trim it within its limits, replaced by
/// the markers alone (`markers`). Never fails: a failure is logged and reported.
pub(super) async fn trim_row(
    pool: &PgPool,
    walk: &str,
    table: StoredLogTable,
    id: Uuid,
    trim: &Statement,
    markers: &Statement,
    limits: &StoredCheckLimits,
) -> (TrimOutcome, i64) {
    let column = table.column();
    let written = |rows: Vec<PgRow>, outcome: TrimOutcome| match rows.first() {
        None => (TrimOutcome::Skipped, 0),
        Some(row) => (outcome, read_stored_bytes(row).unwrap_or(0)),
    };
    match run_in_own_transaction(pool, trim, limits).await {
        Ok(rows) => return written(rows, TrimOutcome::Trimmed),
        Err(error) if !is_over_database_limits(&error) => {
            tracing::error!(
                error = %error,
                "{walk}: trimming {table}.{column} of row {id} failed. It is tried again next run."
            );
            return (TrimOutcome::Failed, 0);
        }
        Err(_) => {
            tracing::warn!(
                "{walk}: {table}.{column} of row {id} could not be trimmed within the database's limits, so it is replaced by a note that it was trimmed."
            );
        }
    }
    match run_in_own_transaction(pool, markers, limits).await {
        Ok(rows) => written(rows, TrimOutcome::ReplacedByMarkers),
        Err(error) => {
            tracing::error!(
                error = %error,
                "{walk}: replacing {table}.{column} of row {id} failed. It is tried again next run."
            );
            (TrimOutcome::Failed, 0)
        }
    }
}

/// What a trim walk did in a run (the oversized and the aged walks).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrimmedChecksSummary {
    /// Tables whose walk the run worked on, the failed ones among them.
    pub tables: u64,
    /// Rows trimmed in SQL.
    pub rows_trimmed: u64,
    /// Rows too big to trim in SQL, replaced by the markers alone.
    pub rows_replaced_by_markers: u64,
    /// What the rows trimmed or replaced took as stored, before.
    pub stored_bytes_before: i64,
    /// And after.
    pub stored_bytes_after: i64,
    /// Rows that failed: logged, and tried again next run.
    pub failed_rows: u64,
    /// Tables whose walk failed this run: logged, and tried again next run.
    pub failed_tables: u64,
    /// Tables whose walk reached its end this run (the oversized walk): never walked again.
    pub finished_tables: Vec<StoredLogTable>,
    /// The time budget ran out before every table was done.
    pub is_cut_short: bool,
    /// Every table was done before the run (the oversized walk): it read nothing else.
    pub is_every_table_done: bool,
    /// How long checks are kept in full (the aged walk): 0 for Forever.
    pub kept_in_full_for_days: i64,
    /// The length could not be read (the aged walk): nothing was trimmed this run.
    pub is_length_unread: bool,
}

#[derive(Debug, Default)]
pub(super) struct TrimTableResult {
    pub(super) rows_trimmed: u64,
    pub(super) rows_replaced_by_markers: u64,
    pub(super) stored_bytes_before: i64,
    pub(super) stored_bytes_after: i64,
    pub(super) failed_rows: u64,
    pub(super) is_finished: bool,
    pub(super) is_cut_short: bool,
}

impl TrimTableResult {
    pub(super) fn count(
        &mut self,
        outcome: TrimOutcome,
        stored_bytes_before: i64,
        stored_bytes_after: i64,
    ) {
        match outcome {
            TrimOutcome::Trimmed => self.rows_trimmed += 1,
            TrimOutcome::ReplacedByMarkers => self.rows_replaced_by_markers += 1,
            TrimOutcome::Skipped | TrimOutcome::Failed => return,
        }
        self.stored_bytes_before += stored_bytes_before;
        self.stored_bytes_after += stored_bytes_after;
    }
}

impl TrimmedChecksSummary {
    pub(super) fn add(&mut self, result: &TrimTableResult) {
        self.rows_trimmed += result.rows_trimmed;
        self.rows_replaced_by_markers += result.rows_replaced_by_markers;
        self.stored_bytes_before += result.stored_bytes_before;
        self.stored_bytes_after += result.stored_bytes_after;
        self.failed_rows += result.failed_rows;
    }

    pub(super) fn rows_written(&self) -> u64 {
        self.rows_trimmed + self.rows_replaced_by_markers
    }
}

// ---------------------------------------------------------------------------------------------
// Monitor:TrimOversizedStoredChecks
// ---------------------------------------------------------------------------------------------

pub(super) const OVERSIZED_WALK: &str = "Oversized stored checks";

/// One row's check, trimmed in SQL to what a row written today keeps, as near as SQL can make
/// it (Node's `OversizedStoredChecks.buildTrimStatement`): every top-level field but the series
/// lists and the points; for a record about one series, that series' entry of each list, its
/// points, its arrivals and `evidenceScope`; the markers. A result still past the limit keeps
/// only its small top-level fields, and one still past it the markers alone.
pub(super) fn oversized_trim_statement(table: StoredLogTable, id: Uuid) -> Statement {
    const TEMPLATE: &str = r#"WITH "target" AS (
  SELECT t."_id" AS "id", t."__COLUMN__" AS "log",
    __FINGERPRINT__ AS "fingerprint"
  FROM "__TABLE__" t__JOIN__
  WHERE t."_id" = $1::uuid
    AND pg_column_size(t."__COLUMN__") >= $2
    AND jsonb_typeof(t."__COLUMN__") = 'object'
),
"lists" AS (
  SELECT g."id", l."name", l."position",
    jsonb_array_length(g."log" -> l."name") AS "length",
    CASE WHEN g."fingerprint" IS NULL THEN NULL
      ELSE jsonb_path_query_first(g."log" -> l."name", '$[*] ? (@."fingerprint" == $fingerprint)', jsonb_build_object('fingerprint', g."fingerprint")) END AS "entry"
  FROM "target" g
  CROSS JOIN LATERAL unnest(__SERIES_LISTS__) WITH ORDINALITY AS l("name", "position")
  WHERE jsonb_typeof(g."log" -> l."name") = 'array'
),
"scoped" AS (
  SELECT g."id",
    g."log" - __BIG_FIELDS__ AS "rest",
    (SELECT COALESCE(jsonb_agg(k ORDER BY k), '[]'::jsonb) FROM jsonb_object_keys(g."log") k WHERE k = ANY(__BIG_FIELDS__)) AS "trimmedFields",
    (SELECT COALESCE(jsonb_agg(k ORDER BY k), '[]'::jsonb) FROM jsonb_object_keys(g."log") k) AS "allFields",
    CASE WHEN g."fingerprint" IS NULL OR NOT EXISTS (SELECT 1 FROM "lists" x WHERE x."id" = g."id") THEN '{}'::jsonb
    ELSE (
      SELECT jsonb_object_agg(x."name", CASE WHEN x."entry" IS NULL THEN '[]'::jsonb ELSE jsonb_build_array(x."entry") END) FROM "lists" x WHERE x."id" = g."id"
    ) || COALESCE((
      SELECT jsonb_strip_nulls(jsonb_build_object(
        'metricResult', CASE WHEN jsonb_typeof(g."log" -> 'metricResult') IS DISTINCT FROM 'array' THEN NULL
          WHEN jsonb_typeof(x."entry" -> 'aggregatedResults') = 'array' THEN x."entry" -> 'aggregatedResults'
          ELSE '[]'::jsonb END,
        'metricResultArrivals', CASE WHEN NOT (g."log" ? 'metricResultArrivals') THEN NULL
          WHEN jsonb_typeof(x."entry" -> 'arrivals') = 'array' THEN x."entry" -> 'arrivals'
          ELSE NULL END
      )) FROM "lists" x WHERE x."id" = g."id" AND x."name" = 'seriesBreakdown'
    ), '{}'::jsonb) || jsonb_build_object('evidenceScope', jsonb_build_object(
      'seriesFingerprint', g."fingerprint",
      'seriesInEvaluation', (SELECT x."length" FROM "lists" x WHERE x."id" = g."id" ORDER BY x."position" LIMIT 1)
    ))
    END AS "series"
  FROM "target" g
),
"trimmed" AS (
  SELECT s."id",
    s."rest" || s."series" || __MARKERS_TRIMMED__ AS "withSeries",
    s."rest",
    s."allFields"
  FROM "scoped" s
),
"result" AS (
  SELECT m."id",
    CASE WHEN octet_length(m."withSeries"::text) <= $3 THEN m."withSeries"
    ELSE (
      SELECT CASE WHEN octet_length(f."log"::text) <= $3 THEN f."log"
        ELSE __MARKERS_ALL__ END
      FROM (
        SELECT k."small" || __MARKERS_LEFT_OUT__ AS "log"
        FROM (
          SELECT COALESCE(jsonb_object_agg(e."key", e."value"), '{}'::jsonb) AS "small"
          FROM jsonb_each(m."rest") e
          WHERE octet_length(e."value"::text) <= $4
        ) k
      ) f
    ) END AS "log"
  FROM "trimmed" m
)
UPDATE "__TABLE__" t
SET "__COLUMN__" = r."log"
FROM "result" r
WHERE t."_id" = r."id"
  AND pg_column_size(t."__COLUMN__") >= $2
RETURNING t."_id"::text AS "id", pg_column_size(t."__COLUMN__") AS "storedBytes""#;

    let mut params = vec![
        Param::Uuid(id),
        Param::Int(STORED_CHECK_MAX_SIZE_IN_BYTES),
        Param::Int(STORED_CHECK_MAX_SIZE_IN_BYTES),
        Param::Int(OVERSIZED_SMALL_FIELD_MAX_BYTES),
        Param::Text(TRIMMED_BY_CLEANUP_NOTE.to_string()),
    ];
    let (fingerprint, join) = match table.series_source() {
        Some(source) => {
            params.push(Param::Text(WHOLE_MONITOR_FINGERPRINT.to_string()));
            let (fingerprint, join) = match source.record_id_column {
                Some(id_column) => (
                    r#"r."seriesFingerprint""#.to_string(),
                    format!(
                        "\n  LEFT JOIN \"{}\" r ON r.\"_id\" = t.\"{id_column}\"",
                        source.record_table
                    ),
                ),
                None => (r#"t."seriesFingerprint""#.to_string(), String::new()),
            };
            (
                format!(
                    "CASE WHEN {fingerprint} = '' OR {fingerprint} = $6::text THEN NULL ELSE {fingerprint} END"
                ),
                join,
            )
        }
        // A record about the whole monitor (or no record) is about no series.
        None => ("NULL::text".to_string(), String::new()),
    };
    let markers = |trimmed_fields: &str| {
        format!(
            "jsonb_build_object('isEvidenceTruncated', true, '{TRIMMED_BY_CLEANUP_FIELD}', jsonb_build_object('note', $5::text, 'trimmedFields', {trimmed_fields}))"
        )
    };
    let series_lists = "ARRAY['seriesBreakdown', 'groupBreakdown', 'resolvedGroups']::text[]";
    let big_fields = "ARRAY['seriesBreakdown', 'groupBreakdown', 'resolvedGroups', 'metricResult', 'metricResultArrivals']::text[]";
    Statement {
        sql: TEMPLATE
            .replace("__FINGERPRINT__", &fingerprint)
            .replace("__JOIN__", &join)
            .replace("__SERIES_LISTS__", series_lists)
            .replace("__BIG_FIELDS__", big_fields)
            .replace("__MARKERS_TRIMMED__", &markers(r#"s."trimmedFields""#))
            .replace("__MARKERS_ALL__", &markers(r#"m."allFields""#))
            .replace(
                "__MARKERS_LEFT_OUT__",
                &markers(
                    r#"(SELECT COALESCE(jsonb_agg(a ORDER BY a), '[]'::jsonb) FROM jsonb_array_elements_text(m."allFields") a WHERE NOT (k."small" ? a))"#,
                ),
            )
            .replace("__TABLE__", table.name())
            .replace("__COLUMN__", table.column()),
        params,
    }
}

/// One row's check replaced by the oversized walk's markers alone, while it is still stored at
/// the limit or more: for a check too big to trim in SQL. Reads none of it.
pub(super) fn oversized_markers_only_statement(table: StoredLogTable, id: Uuid) -> Statement {
    let column = table.column();
    Statement {
        sql: format!(
            "UPDATE \"{table}\" t
SET \"{column}\" = jsonb_build_object('isEvidenceTruncated', true, '{TRIMMED_BY_CLEANUP_FIELD}', jsonb_build_object('note', $3::text, 'trimmedFields', '\"all\"'::jsonb))
WHERE t.\"_id\" = $1::uuid
  AND pg_column_size(t.\"{column}\") >= $2
RETURNING t.\"_id\"::text AS \"id\", pg_column_size(t.\"{column}\") AS \"storedBytes\"",
            table = table.name()
        ),
        params: vec![
            Param::Uuid(id),
            Param::Int(STORED_CHECK_MAX_SIZE_IN_BYTES),
            Param::Text(TRIMMED_BY_CLEANUP_NOTE.to_string()),
        ],
    }
}

/// The oversized walk of every table not done yet, in turn, as far as the time budget - and
/// the job's deadline - go (Node's `OversizedStoredChecks.run`).
pub async fn run_oversized_stored_checks(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    limits: &StoredCheckLimits,
) -> Result<TrimmedChecksSummary, HandlerError> {
    let clock = RunClock::start(limits.time_budget, deadline);
    let mut summary = TrimmedChecksSummary::default();
    let done = read_done_tables(
        &deps.pool,
        OVERSIZED_DONE_MARKER_PREFIX,
        &OVERSIZED_CHECK_TABLES,
    )
    .await
    .map_err(failed)?;
    let tables_left: Vec<StoredLogTable> = OVERSIZED_CHECK_TABLES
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
        match trim_oversized_table(deps, table, limits, &clock).await {
            Ok(result) => {
                summary.add(&result);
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
                    "{OVERSIZED_WALK}: trimming the checks kept in {table}.{} failed. It is tried again next run, from where its walk got to.",
                    table.column()
                );
            }
        }
    }
    Ok(summary)
}

pub(super) async fn trim_oversized_table(
    deps: &ExecutorDeps,
    table: StoredLogTable,
    limits: &StoredCheckLimits,
    clock: &RunClock<'_>,
) -> Result<TrimTableResult, HandlerError> {
    let mut result = TrimTableResult::default();
    let mut cursor = read_cursor_text(
        deps,
        OVERSIZED_WALK,
        OVERSIZED_CURSOR_NAMESPACE,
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
            STORED_CHECK_MAX_SIZE_IN_BYTES,
        )
        .await?;

        let mut done_through = cursor;
        let mut has_failed = false;
        let mut is_cut_short = false;
        for candidate in &candidates {
            if clock.is_out_of_time() {
                is_cut_short = true;
                break;
            }
            let (outcome, stored_bytes_after) = trim_row(
                &deps.pool,
                OVERSIZED_WALK,
                table,
                candidate.id,
                &oversized_trim_statement(table, candidate.id),
                &oversized_markers_only_statement(table, candidate.id),
                limits,
            )
            .await;
            result.count(outcome, candidate.stored_bytes, stored_bytes_after);
            if outcome == TrimOutcome::Failed {
                result.failed_rows += 1;
                has_failed = true;
                break;
            }
            done_through = Some(candidate.id);
            // One row's work at a time: let the rest of the process run.
            tokio::task::yield_now().await;
        }

        if has_failed || is_cut_short {
            if let Some(done_through) = done_through.filter(|id| Some(*id) != cursor) {
                save_cursor_text(
                    deps,
                    OVERSIZED_WALK,
                    OVERSIZED_CURSOR_NAMESPACE,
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
            mark_table_done(&deps.pool, OVERSIZED_DONE_MARKER_PREFIX, table)
                .await
                .map_err(failed)?;
            forget_cursor(deps, OVERSIZED_WALK, OVERSIZED_CURSOR_NAMESPACE, table).await;
            result.is_finished = true;
            return Ok(result);
        };
        cursor = Some(page_end);
        save_cursor_text(
            deps,
            OVERSIZED_WALK,
            OVERSIZED_CURSOR_NAMESPACE,
            table,
            page_end.to_string(),
            "the beginning",
        )
        .await;
    }
}

/// `Monitor:TrimOversizedStoredChecks`: the oversized walk, its failed tables and rows
/// reported so the run ends failed once the rest was worked on (#13052).
pub async fn trim_oversized_stored_checks(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
    limits: &StoredCheckLimits,
) -> Result<JobExecutionResult, HandlerError> {
    let summary = match run_oversized_stored_checks(deps, &ctx.deadline, limits).await {
        Ok(summary) => summary,
        Err(error) => {
            tracing::error!(
                error = %error,
                "{OVERSIZED_WALK}: trimming the oversized checks kept before they were bounded failed. It is tried again next run."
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
        "stored checks",
        summary.failed_rows,
        summary.rows_written(),
        None,
    );
    let said = describe_trimmed(&summary, OVERSIZED_WALK, |written| {
        format!(
            "trimmed {written} oversized stored {}",
            plural(written, "check", "checks")
        )
    });
    if let Some(said) = &said {
        tracing::info!("{said}");
    }
    Ok(JobExecutionResult {
        records_processed: summary.rows_written(),
        summary: said.unwrap_or_else(|| {
            if summary.is_every_table_done {
                format!("{OVERSIZED_WALK}: every table is done.")
            } else {
                format!("{OVERSIZED_WALK}: nothing to trim.")
            }
        }),
    })
}

/// The line Node logs for a trim run, or none when it did nothing to tell.
pub(super) fn describe_trimmed(
    summary: &TrimmedChecksSummary,
    walk: &str,
    what: impl Fn(u64) -> String,
) -> Option<String> {
    let written = summary.rows_written();
    if written == 0
        && summary.finished_tables.is_empty()
        && summary.failed_rows == 0
        && summary.failed_tables == 0
    {
        return None;
    }
    let mut parts = vec![format!(
        "{} ({} as stored before, {} after)",
        what(written),
        format_stored_bytes(summary.stored_bytes_before),
        format_stored_bytes(summary.stored_bytes_after)
    )];
    let markers = summary.rows_replaced_by_markers;
    if markers > 0 {
        parts.push(format!(
            "{markers} of them could not be trimmed within the database's limits and {} only a note that {} trimmed",
            plural(markers, "keeps", "keep"),
            plural(markers, "it was", "they were")
        ));
    }
    push_common_parts(
        &mut parts,
        &summary.finished_tables,
        summary.failed_rows,
        summary.failed_tables,
        summary.is_cut_short,
    );
    Some(format!("{walk}: {}.", parts.join("; ")))
}

// ---------------------------------------------------------------------------------------------
// Monitor:TrimAgedStoredChecks
// ---------------------------------------------------------------------------------------------

pub(super) const AGED_WALK: &str = "Aged stored checks";

/// Where a table's aged walk got to: the age and id of the last row it is done with. The age
/// is kept as text, to the microsecond, as Postgres keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AgedCursor {
    pub(super) at: String,
    pub(super) id: Uuid,
}

impl AgedCursor {
    pub(super) fn to_text(&self) -> String {
        json!({ "at": self.at, "id": self.id.to_string() }).to_string()
    }

    /// A cursor as the cache kept it, or none when it is none.
    pub(super) fn read(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        let at = value
            .get("at")
            .and_then(Value::as_str)
            .filter(|at| is_cursor_time(at))?;
        let id = value
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())?;
        Some(Self {
            at: at.to_string(),
            id,
        })
    }

    pub(super) fn moment(&self) -> Option<DateTime<Utc>> {
        DateTime::parse_from_rfc3339(&self.at)
            .ok()
            .map(|at| at.with_timezone(&Utc))
    }

    /// Is this cursor past `other`, in the walk's order? Ages compare to the microsecond, then
    /// the ids.
    pub(super) fn is_after(&self, other: Option<&Self>) -> bool {
        let Some(other) = other else {
            return true;
        };
        match (self.moment(), other.moment()) {
            (Some(a), Some(b)) if a != b => a > b,
            _ => self.id > other.id,
        }
    }
}

/// An ISO 8601 time, to the microsecond at most, in UTC: what a cursor's age may be
/// (`^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{1,6})?Z$`).
pub(super) fn is_cursor_time(text: &str) -> bool {
    let bytes = text.as_bytes();
    let shape = b"0000-00-00T00:00:00";
    if bytes.len() < shape.len() + 1 || bytes.last() != Some(&b'Z') {
        return false;
    }
    let fits = shape.iter().zip(bytes).all(|(want, got)| match want {
        b'0' => got.is_ascii_digit(),
        other => got == other,
    });
    let rest = &bytes[shape.len()..bytes.len() - 1];
    fits && match rest.split_first() {
        None => true,
        Some((b'.', digits)) => {
            (1..=6).contains(&digits.len()) && digits.iter().all(u8::is_ascii_digit)
        }
        Some(_) => false,
    }
}

/// A row's age as a cursor keeps it: UTC, to the microsecond.
pub(super) fn time_text(column: &str) -> String {
    format!(r#"to_char(t."{column}" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')"#)
}

/// The rows a page may take: older than the cutoff, and after the cursor.
pub(super) fn age_walk_conditions(
    params: &mut Params,
    time_column: &str,
    before: &str,
    after: Option<&AgedCursor>,
) -> Vec<String> {
    let mut conditions = vec![format!(
        "t.\"{time_column}\" < {}::timestamptz",
        params.add(Param::Text(before.to_string()))
    )];
    if let Some(after) = after {
        let at = params.add(Param::Text(after.at.clone()));
        let id = params.add(Param::Uuid(after.id));
        conditions.push(format!("t.\"{time_column}\" >= {at}::timestamptz"));
        conditions.push(format!(
            "(t.\"{time_column}\", t.\"_id\") > ({at}::timestamptz, {id}::uuid)"
        ));
    }
    conditions
}

pub(super) fn aged_page_end_statement(
    table: StoredLogTable,
    before: &str,
    after: Option<&AgedCursor>,
    page_size: i64,
) -> Statement {
    let time_column = table.age_column();
    let mut params = Params::default();
    let conditions = age_walk_conditions(&mut params, time_column, before, after);
    let offset = params.add(Param::Int(to_positive_count(page_size) - 1));
    Statement {
        sql: format!(
            "SELECT {} AS \"at\", t.\"_id\"::text AS \"id\"\nFROM \"{}\" t\nWHERE {}\nORDER BY t.\"{time_column}\" ASC, t.\"_id\" ASC\nOFFSET {offset} LIMIT 1",
            time_text(time_column),
            table.name(),
            conditions.join("\n  AND ")
        ),
        params: params.0,
    }
}

pub(super) fn aged_page_candidates_statement(
    table: StoredLogTable,
    before: &str,
    after: Option<&AgedCursor>,
    through: Option<&AgedCursor>,
) -> Statement {
    let time_column = table.age_column();
    let column = table.column();
    let mut params = Params::default();
    let mut conditions = age_walk_conditions(&mut params, time_column, before, after);
    if let Some(through) = through {
        let at = params.add(Param::Text(through.at.clone()));
        let id = params.add(Param::Uuid(through.id));
        conditions.push(format!("t.\"{time_column}\" <= {at}::timestamptz"));
        conditions.push(format!(
            "(t.\"{time_column}\", t.\"_id\") <= ({at}::timestamptz, {id}::uuid)"
        ));
    }
    conditions.push(format!(
        "pg_column_size(t.\"{column}\") >= {}",
        params.add(Param::Int(AGED_CANDIDATE_MIN_STORED_BYTES))
    ));
    Statement {
        sql: format!(
            "SELECT t.\"_id\"::text AS \"id\", {} AS \"at\",\n  pg_column_size(t.\"{column}\") AS \"storedBytes\"\nFROM \"{}\" t\nWHERE {}\nORDER BY t.\"{time_column}\" ASC, t.\"_id\" ASC",
            time_text(time_column),
            table.name(),
            conditions.join("\n  AND ")
        ),
        params: params.0,
    }
}

/// The markers a check trimmed for its age carries: `isEvidenceTruncated`, and why, after how
/// many days, and what went.
pub(super) fn aged_markers(note: &str, days: &str, removed_fields: &str) -> String {
    format!(
        "jsonb_build_object('isEvidenceTruncated', true, '{TRIMMED_FOR_AGE_FIELD}', jsonb_build_object('note', {note}::text, 'keptInFullForDays', {days}::integer, 'removedFields', {removed_fields}))"
    )
}

/// One row's check, trimmed to its summary in SQL (Node's `AgedStoredChecks.buildTrimStatement`):
/// its evaluation summary when it fits, then its other top-level fields, the smallest first,
/// while the whole fits; the markers. Skips a check trimmed for its age before.
pub(super) fn aged_trim_statement(
    table: StoredLogTable,
    id: Uuid,
    kept_in_full_for_days: i64,
) -> Statement {
    const TEMPLATE: &str = r#"WITH "target" AS (
  SELECT t."_id" AS "id", t."__COLUMN__" AS "log"
  FROM "__TABLE__" t
  WHERE t."_id" = $1::uuid
    AND pg_column_size(t."__COLUMN__") >= $2
    AND jsonb_typeof(t."__COLUMN__") = 'object'
    AND NOT (t."__COLUMN__" ? '__TRIMMED_FOR_AGE__')
),
"fields" AS (
  SELECT e."key", e."value",
    octet_length(e."key") + octet_length(e."value"::text) + 6 AS "bytes"
  FROM "target" g
  CROSS JOIN LATERAL jsonb_each(g."log") e
),
"summary" AS (
  SELECT COALESCE(max(f."bytes") FILTER (WHERE f."key" = 'evaluationSummary' AND f."bytes" <= $3), 0) AS "bytes"
  FROM "fields" f
),
"others" AS (
  SELECT f."key", f."value",
    sum(f."bytes") OVER (ORDER BY f."bytes", f."key" ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS "running"
  FROM "fields" f
  WHERE f."key" <> 'evaluationSummary'
),
"kept" AS (
  SELECT f."key", f."value"
  FROM "fields" f, "summary" s
  WHERE f."key" = 'evaluationSummary' AND s."bytes" > 0
  UNION ALL
  SELECT o."key", o."value"
  FROM "others" o, "summary" s
  WHERE o."running" + s."bytes" <= $3
),
"result" AS (
  SELECT g."id",
    COALESCE((SELECT jsonb_object_agg(k."key", k."value") FROM "kept" k), '{}'::jsonb)
      || __MARKERS__ AS "log"
  FROM "target" g
)
UPDATE "__TABLE__" t
SET "__COLUMN__" = r."log"
FROM "result" r
WHERE t."_id" = r."id"
  AND pg_column_size(t."__COLUMN__") >= $2
RETURNING t."_id"::text AS "id", pg_column_size(t."__COLUMN__") AS "storedBytes""#;
    Statement {
        sql: TEMPLATE
            .replace(
                "__MARKERS__",
                &aged_markers(
                    "$4",
                    "$5",
                    r#"COALESCE((SELECT jsonb_agg(f."key" ORDER BY f."key") FROM "fields" f WHERE NOT EXISTS (SELECT 1 FROM "kept" k WHERE k."key" = f."key")), '[]'::jsonb)"#,
                ),
            )
            .replace("__TRIMMED_FOR_AGE__", TRIMMED_FOR_AGE_FIELD)
            .replace("__TABLE__", table.name())
            .replace("__COLUMN__", table.column()),
        params: vec![
            Param::Uuid(id),
            Param::Int(AGED_CANDIDATE_MIN_STORED_BYTES),
            Param::Int(AGED_KEPT_FIELDS_MAX_BYTES),
            Param::Text(TRIMMED_FOR_AGE_NOTE.to_string()),
            Param::Int(to_positive_count(kept_in_full_for_days)),
        ],
    }
}

/// One row's check replaced by the aged walk's markers alone, while it is still stored at the
/// threshold or more: for a check too big to trim in SQL. Reads none of it.
pub(super) fn aged_markers_only_statement(
    table: StoredLogTable,
    id: Uuid,
    kept_in_full_for_days: i64,
) -> Statement {
    let column = table.column();
    Statement {
        sql: format!(
            "UPDATE \"{table}\" t\nSET \"{column}\" = {}\nWHERE t.\"_id\" = $1::uuid\n  AND pg_column_size(t.\"{column}\") >= $2\nRETURNING t.\"_id\"::text AS \"id\", pg_column_size(t.\"{column}\") AS \"storedBytes\"",
            aged_markers("$3", "$4", "'\"all\"'::jsonb"),
            table = table.name()
        ),
        params: vec![
            Param::Uuid(id),
            Param::Int(AGED_CANDIDATE_MIN_STORED_BYTES),
            Param::Text(TRIMMED_FOR_AGE_NOTE.to_string()),
            Param::Int(to_positive_count(kept_in_full_for_days)),
        ],
    }
}

/// How long this server keeps a check in full: OneUptime Cloud's own length where billing is
/// on, else the master admin's pick (`GlobalConfig.fullCheckRetentionInDays`) - 0, keeping
/// every check, for Forever, for empty, and where there are no settings yet.
pub(super) async fn read_kept_in_full_for_days(deps: &ExecutorDeps) -> Result<i64, sqlx::Error> {
    if deps.billing_enabled {
        return Ok(CLOUD_FULL_CHECK_RETENTION_IN_DAYS);
    }
    let length: Option<Option<i32>> = sqlx::query_scalar(
        r#"SELECT "fullCheckRetentionInDays" FROM "GlobalConfig"
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .fetch_optional(&deps.pool)
    .await?;
    Ok(match length.flatten().map(i64::from) {
        Some(days) if days > 0 => days.max(FULL_CHECK_RETENTION_SHORTEST_IN_DAYS),
        _ => KEEP_EVERY_CHECK_IN_FULL,
    })
}

/// The aged walk of every table, in turn, as far as the time budget - and the job's deadline -
/// go (Node's `AgedStoredChecks.run`). One table's failure is logged and the rest go on.
pub async fn run_aged_stored_checks(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    limits: &StoredCheckLimits,
) -> TrimmedChecksSummary {
    let clock = RunClock::start(limits.time_budget, deadline);
    let mut summary = TrimmedChecksSummary::default();
    match read_kept_in_full_for_days(deps).await {
        Ok(days) => summary.kept_in_full_for_days = days,
        Err(error) => {
            summary.is_length_unread = true;
            tracing::error!(
                error = %error,
                "{AGED_WALK}: how long checks are kept in full could not be read, so no check is trimmed this run."
            );
            return summary;
        }
    }
    if summary.kept_in_full_for_days == KEEP_EVERY_CHECK_IN_FULL {
        return summary;
    }
    // A length of time, N x 24 hours, to the millisecond, as Node's cutoff is.
    let before = (Utc::now() - ChronoDuration::days(summary.kept_in_full_for_days))
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    for table in STORED_LOG_TABLES {
        if clock.is_out_of_time() {
            summary.is_cut_short = true;
            return summary;
        }
        summary.tables += 1;
        match trim_aged_table(
            deps,
            table,
            &before,
            summary.kept_in_full_for_days,
            limits,
            &clock,
        )
        .await
        {
            Ok(result) => {
                summary.add(&result);
                if result.is_cut_short {
                    summary.is_cut_short = true;
                    return summary;
                }
            }
            Err(error) => {
                summary.failed_tables += 1;
                tracing::error!(
                    error = %error,
                    "{AGED_WALK}: trimming the checks kept in {table}.{} failed. It is tried again next run, from where its walk got to.",
                    table.column()
                );
            }
        }
    }
    summary
}

/// One table's aged walk, from where it got to, a page at a time, until it reaches the cutoff
/// (which it keeps, for the next run to start at), or the time budget runs out, or a row
/// fails: then where it got to is kept, and the next run starts there.
pub(super) async fn trim_aged_table(
    deps: &ExecutorDeps,
    table: StoredLogTable,
    before: &str,
    kept_in_full_for_days: i64,
    limits: &StoredCheckLimits,
    clock: &RunClock<'_>,
) -> Result<TrimTableResult, HandlerError> {
    let mut result = TrimTableResult::default();
    let cutoff = AgedCursor {
        at: before.to_string(),
        id: ZERO_UUID,
    };
    let mut cursor = read_cursor_text(
        deps,
        AGED_WALK,
        AGED_CURSOR_NAMESPACE,
        table,
        "the oldest row",
    )
    .await
    .and_then(|text| AgedCursor::read(&text));

    // A length made longer: the walk is past the cutoff, and waits there.
    if cursor.is_some() && !cutoff.is_after(cursor.as_ref()) {
        result.is_finished = true;
        return Ok(result);
    }

    loop {
        if clock.is_out_of_time() {
            result.is_cut_short = true;
            return Ok(result);
        }
        let end_rows = run_query(
            &deps.pool,
            &aged_page_end_statement(table, before, cursor.as_ref(), limits.scan_page_size),
        )
        .await
        .map_err(failed)?;
        let page_end = end_rows.first().and_then(read_aged_row);
        if !end_rows.is_empty() && page_end.is_none() {
            return Err(HandlerError::Failed(format!(
                "The end of a page of {table} could not be read."
            )));
        }
        let candidate_rows = run_query(
            &deps.pool,
            &aged_page_candidates_statement(table, before, cursor.as_ref(), page_end.as_ref()),
        )
        .await
        .map_err(failed)?;

        let mut done_through = cursor.clone();
        let mut has_failed = false;
        let mut is_cut_short = false;
        for row in &candidate_rows {
            let Some(candidate) = read_aged_row(row) else {
                continue;
            };
            if clock.is_out_of_time() {
                is_cut_short = true;
                break;
            }
            let stored_bytes = read_stored_bytes(row).unwrap_or(0);
            let (outcome, stored_bytes_after) = trim_row(
                &deps.pool,
                AGED_WALK,
                table,
                candidate.id,
                &aged_trim_statement(table, candidate.id, kept_in_full_for_days),
                &aged_markers_only_statement(table, candidate.id, kept_in_full_for_days),
                limits,
            )
            .await;
            if outcome == TrimOutcome::Failed {
                result.failed_rows += 1;
                has_failed = true;
                break;
            }
            result.count(outcome, stored_bytes, stored_bytes_after);
            done_through = Some(candidate);
            // One row's work at a time: let the rest of the process run.
            tokio::task::yield_now().await;
        }

        if has_failed || is_cut_short {
            if let Some(done_through) = done_through.filter(|done| Some(done) != cursor.as_ref()) {
                save_cursor_text(
                    deps,
                    AGED_WALK,
                    AGED_CURSOR_NAMESPACE,
                    table,
                    done_through.to_text(),
                    "the oldest row",
                )
                .await;
            }
            result.is_cut_short = is_cut_short;
            return Ok(result);
        }

        let Some(page_end) = page_end else {
            // Every row before the cutoff is done: the next run starts there.
            save_cursor_text(
                deps,
                AGED_WALK,
                AGED_CURSOR_NAMESPACE,
                table,
                cutoff.to_text(),
                "the oldest row",
            )
            .await;
            result.is_finished = true;
            return Ok(result);
        };
        save_cursor_text(
            deps,
            AGED_WALK,
            AGED_CURSOR_NAMESPACE,
            table,
            page_end.to_text(),
            "the oldest row",
        )
        .await;
        cursor = Some(page_end);
    }
}

/// A row of an aged page: its age and id, or none when either cannot be read.
pub(super) fn read_aged_row(row: &PgRow) -> Option<AgedCursor> {
    let at = row
        .try_get::<Option<String>, _>("at")
        .ok()
        .flatten()
        .filter(|at| is_cursor_time(at))?;
    Some(AgedCursor {
        at,
        id: read_id(row, "id")?,
    })
}

/// `Monitor:TrimAgedStoredChecks`: the aged walk, its failed tables and rows reported so the run
/// ends failed once the rest was worked on (#13052, #21029).
pub async fn trim_aged_stored_checks(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
    limits: &StoredCheckLimits,
) -> Result<JobExecutionResult, HandlerError> {
    let summary = run_aged_stored_checks(deps, &ctx.deadline, limits).await;
    if summary.is_length_unread {
        return Err(HandlerError::Failed(format!(
            "{AGED_WALK}: how long checks are kept in full could not be read."
        )));
    }
    ctx.report.partial(
        "tables",
        summary.failed_tables,
        summary.tables.saturating_sub(summary.failed_tables),
        None,
    );
    ctx.report.partial(
        "stored checks",
        summary.failed_rows,
        summary.rows_written(),
        None,
    );
    let days = summary.kept_in_full_for_days;
    let said = describe_trimmed(&summary, AGED_WALK, |written| {
        format!(
            "trimmed {written} stored {} older than {days} days to their summary",
            plural(written, "check", "checks")
        )
    });
    if let Some(said) = &said {
        tracing::info!("{said}");
    }
    Ok(JobExecutionResult {
        records_processed: summary.rows_written(),
        summary: said.unwrap_or_else(|| {
            if days == KEEP_EVERY_CHECK_IN_FULL {
                format!("{AGED_WALK}: every check is kept in full.")
            } else {
                format!("{AGED_WALK}: nothing to trim.")
            }
        }),
    })
}
