/**
 * Builder for the trailing ` SETTINGS ...` clause appended to ClickHouse
 * read queries.
 *
 * Every read built through this helper carries a per-query memory ceiling
 * (max_memory_usage) and spills oversized GROUP BY / ORDER BY states to
 * disk (max_bytes_before_external_group_by / _sort) instead of letting a
 * single dashboard query take down the server — historically no layer
 * bounded per-query memory at all. Execution-time caps and overflow
 * behavior stay per-call-site: each caller keeps the value it shipped
 * with.
 *
 * All values emitted here MUST be trusted literals (numbers / hardcoded
 * strings) — the clause is appended verbatim to SQL, never parameterized.
 */

export type TimeoutOverflowMode = "break" | "throw";

export type QueryGuardrailTier =
  | "interactive"
  | "suggestion"
  | "export"
  | "background";

export interface QueryGuardrailLimits {
  maxBytesToRead: number;
  maxRowsToRead: number;
  maxResultRows: number;
}

// 3 GiB.
export const DEFAULT_MAX_MEMORY_USAGE_IN_BYTES: number = 3221225472;

// 1.5 GiB — half the memory ceiling so spill kicks in before the cap.
export const DEFAULT_MAX_BYTES_BEFORE_EXTERNAL_GROUP_BY_IN_BYTES: number = 1610612736;

// 1.5 GiB.
export const DEFAULT_MAX_BYTES_BEFORE_EXTERNAL_SORT_IN_BYTES: number = 1610612736;

/*
 * Tiered read guardrails (overrideable via environment variables).
 * Interactive tier: 10 GiB read, 500M rows scanned, 100k result rows.
 */
export const DEFAULT_INTERACTIVE_MAX_BYTES_TO_READ_IN_BYTES: number =
  10 * 1024 * 1024 * 1024;
export const DEFAULT_INTERACTIVE_MAX_ROWS_TO_READ: number = 500_000_000;
export const DEFAULT_INTERACTIVE_MAX_RESULT_ROWS: number = 100_000;

// Suggestion tier: 2 GiB read, 1M rows scanned, 1k result rows.
export const DEFAULT_SUGGESTION_MAX_BYTES_TO_READ_IN_BYTES: number =
  2 * 1024 * 1024 * 1024;
export const DEFAULT_SUGGESTION_MAX_ROWS_TO_READ: number = 1_000_000;
export const DEFAULT_SUGGESTION_MAX_RESULT_ROWS: number = 1_000;

// Export tier: 20 GiB read, 1B rows scanned, 100k result rows.
export const DEFAULT_EXPORT_MAX_BYTES_TO_READ_IN_BYTES: number =
  20 * 1024 * 1024 * 1024;
export const DEFAULT_EXPORT_MAX_ROWS_TO_READ: number = 1_000_000_000;
export const DEFAULT_EXPORT_MAX_RESULT_ROWS: number = 100_000;

// Background tier: 50 GiB read, 2B rows scanned, 500k result rows.
export const DEFAULT_BACKGROUND_MAX_BYTES_TO_READ_IN_BYTES: number =
  50 * 1024 * 1024 * 1024;
export const DEFAULT_BACKGROUND_MAX_ROWS_TO_READ: number = 2_000_000_000;
export const DEFAULT_BACKGROUND_MAX_RESULT_ROWS: number = 500_000;

function readPositiveIntEnv(
  envKey: string,
  fallback: number | undefined,
): number | undefined {
  const raw: string = (process.env[envKey] || "").trim();
  if (!raw) {
    return fallback;
  }
  const parsed: number = parseInt(raw, 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : fallback;
}

export function getGuardrailTierLimits(
  tier: QueryGuardrailTier,
): QueryGuardrailLimits {
  switch (tier) {
    case "interactive":
      return {
        maxBytesToRead:
          readPositiveIntEnv(
            "CLICKHOUSE_INTERACTIVE_MAX_BYTES_TO_READ",
            DEFAULT_INTERACTIVE_MAX_BYTES_TO_READ_IN_BYTES,
          ) || DEFAULT_INTERACTIVE_MAX_BYTES_TO_READ_IN_BYTES,
        maxRowsToRead:
          readPositiveIntEnv(
            "CLICKHOUSE_INTERACTIVE_MAX_ROWS_TO_READ",
            DEFAULT_INTERACTIVE_MAX_ROWS_TO_READ,
          ) || DEFAULT_INTERACTIVE_MAX_ROWS_TO_READ,
        maxResultRows:
          readPositiveIntEnv(
            "CLICKHOUSE_INTERACTIVE_MAX_RESULT_ROWS",
            DEFAULT_INTERACTIVE_MAX_RESULT_ROWS,
          ) || DEFAULT_INTERACTIVE_MAX_RESULT_ROWS,
      };
    case "suggestion":
      return {
        maxBytesToRead:
          readPositiveIntEnv(
            "CLICKHOUSE_SUGGESTION_MAX_BYTES_TO_READ",
            DEFAULT_SUGGESTION_MAX_BYTES_TO_READ_IN_BYTES,
          ) || DEFAULT_SUGGESTION_MAX_BYTES_TO_READ_IN_BYTES,
        maxRowsToRead:
          readPositiveIntEnv(
            "CLICKHOUSE_SUGGESTION_MAX_ROWS_TO_READ",
            DEFAULT_SUGGESTION_MAX_ROWS_TO_READ,
          ) || DEFAULT_SUGGESTION_MAX_ROWS_TO_READ,
        maxResultRows:
          readPositiveIntEnv(
            "CLICKHOUSE_SUGGESTION_MAX_RESULT_ROWS",
            DEFAULT_SUGGESTION_MAX_RESULT_ROWS,
          ) || DEFAULT_SUGGESTION_MAX_RESULT_ROWS,
      };
    case "export":
      return {
        maxBytesToRead:
          readPositiveIntEnv(
            "CLICKHOUSE_EXPORT_MAX_BYTES_TO_READ",
            DEFAULT_EXPORT_MAX_BYTES_TO_READ_IN_BYTES,
          ) || DEFAULT_EXPORT_MAX_BYTES_TO_READ_IN_BYTES,
        maxRowsToRead:
          readPositiveIntEnv(
            "CLICKHOUSE_EXPORT_MAX_ROWS_TO_READ",
            DEFAULT_EXPORT_MAX_ROWS_TO_READ,
          ) || DEFAULT_EXPORT_MAX_ROWS_TO_READ,
        maxResultRows:
          readPositiveIntEnv(
            "CLICKHOUSE_EXPORT_MAX_RESULT_ROWS",
            DEFAULT_EXPORT_MAX_RESULT_ROWS,
          ) || DEFAULT_EXPORT_MAX_RESULT_ROWS,
      };
    case "background":
      return {
        maxBytesToRead:
          readPositiveIntEnv(
            "CLICKHOUSE_BACKGROUND_MAX_BYTES_TO_READ",
            DEFAULT_BACKGROUND_MAX_BYTES_TO_READ_IN_BYTES,
          ) || DEFAULT_BACKGROUND_MAX_BYTES_TO_READ_IN_BYTES,
        maxRowsToRead:
          readPositiveIntEnv(
            "CLICKHOUSE_BACKGROUND_MAX_ROWS_TO_READ",
            DEFAULT_BACKGROUND_MAX_ROWS_TO_READ,
          ) || DEFAULT_BACKGROUND_MAX_ROWS_TO_READ,
        maxResultRows:
          readPositiveIntEnv(
            "CLICKHOUSE_BACKGROUND_MAX_RESULT_ROWS",
            DEFAULT_BACKGROUND_MAX_RESULT_ROWS,
          ) || DEFAULT_BACKGROUND_MAX_RESULT_ROWS,
      };
  }
}

/*
 * Optional global read-query guardrail ceilings configured via environment
 * variables (CLICKHOUSE_READ_MAX_BYTES_TO_READ / _MAX_ROWS_TO_READ /
 * _MAX_RESULT_ROWS). Returned as ClickHouse HTTP setting strings so
 * AnalyticsDatabaseService.getReadSettings can attach them as a safety floor
 * on every non-migration read when an operator opts in.
 *
 * CLICKHOUSE_READ_MAX_ROWS_TO_READ reaches the explorers' newest-first lists
 * too, and ClickHouse checks it against the rows a read may reach, not the
 * rows it reads (see stopsAtLimit): a list of the newest 100 spans of a
 * window holding more rows than it is refused. Set it above the rows of any
 * window a reader searches, or bound reads by bytes instead (issue #12263).
 */
export function getGlobalReadGuardrailSettings():
  | Record<string, string>
  | undefined {
  const maxBytesToRead: number | undefined = readPositiveIntEnv(
    "CLICKHOUSE_READ_MAX_BYTES_TO_READ",
    undefined,
  );
  const maxRowsToRead: number | undefined = readPositiveIntEnv(
    "CLICKHOUSE_READ_MAX_ROWS_TO_READ",
    undefined,
  );
  const maxResultRows: number | undefined = readPositiveIntEnv(
    "CLICKHOUSE_READ_MAX_RESULT_ROWS",
    undefined,
  );

  if (
    maxBytesToRead === undefined &&
    maxRowsToRead === undefined &&
    maxResultRows === undefined
  ) {
    return undefined;
  }

  return {
    ...(maxBytesToRead !== undefined
      ? { max_bytes_to_read: String(maxBytesToRead) }
      : {}),
    ...(maxRowsToRead !== undefined
      ? { max_rows_to_read: String(maxRowsToRead) }
      : {}),
    ...(maxResultRows !== undefined
      ? { max_result_rows: String(maxResultRows) }
      : {}),
  };
}

/*
 * Scan-side memory bound for wide-window aggregations.
 *
 * A GROUP BY over a log window has to visit every matching row, so unlike a
 * paginated list it cannot be made to read less. What it CAN be stopped from
 * doing is holding a huge amount of that data in flight at once: peak memory
 * is roughly (threads x block rows x bytes per row), and a row carrying the
 * fat `attributes` Map(String, String) is expensive. Reading the default
 * 65536 rows per block per thread is what pushes a filtered facet or a
 * projection-fallback histogram past max_memory_usage and into Code 241.
 *
 * These are execution-strategy settings only — ClickHouse returns the same
 * rows either way (asserted in QuerySettingsHelper.test.ts and verified
 * against a real server).
 *
 * Measured on ClickHouse 26.7, 3M rows shaped like LogItemV3, one facet
 * query filtered on an attribute:
 *
 *   default                                695 MiB peak
 *   max_block_size alone                    88 MiB peak (and faster)
 *   + preferred_block_size_bytes, threads   40 MiB peak
 *
 * NOTE: this bounds SCAN memory, not aggregation state. A facet on a
 * genuinely high-cardinality attribute builds a large hash table regardless;
 * that case is covered by max_bytes_before_external_group_by spilling to
 * disk, which is already applied to every read here.
 */
export const AGGREGATION_SCAN_MAX_BLOCK_SIZE: number = 8192;

// 1 MiB — caps a block by bytes when rows are unusually wide.
export const AGGREGATION_SCAN_PREFERRED_BLOCK_SIZE_IN_BYTES: number = 1048576;

/*
 * The Logs sidebar fans out one aggregation per facet key concurrently, so
 * per-query thread caps also bound how much of the server a single page load
 * can claim. Latency is barely affected — these queries are already bounded
 * by max_execution_time.
 */
export const AGGREGATION_SCAN_MAX_THREADS: number = 4;

/*
 * How long a read a person waits on may run — the telemetry explorers'
 * lists, charts, filter counts, totals and exports — and how it stops
 * (issue #4707).
 *
 * 45 s, under the ClickHouse client's 58 s request_timeout, so the server
 * answers before the client gives up on it. 'throw', so a read that runs out
 * of time is reported as exactly that: executeQuery turns it into a
 * QueryTimeoutException, the API answers 504 "This query took longer than 45
 * seconds and was stopped before it finished. Try a shorter time range or
 * more specific filters.", and the explorers say so where the results go.
 *
 * Not 'break'. It was chosen for these reads on the understanding that it
 * returns what was found so far, and it does not: ClickHouse answers a
 * grouped or sorted read it breaks off with an EMPTY body, and a read that
 * was streaming rows with the document cut off (measured on 24.8 and 26.7).
 * Every such search failed with a bare "Server Error" — or, where a caller
 * swallowed the error, showed nothing at all. And a partial answer that did
 * arrive would look complete: a list missing its newest rows, a chart with a
 * drop that never happened, counts too low to notice.
 */
export const INTERACTIVE_READ_TIME_LIMIT: Readonly<{
  maxExecutionTimeInSeconds: number;
  timeoutOverflowMode: TimeoutOverflowMode;
}> = {
  maxExecutionTimeInSeconds: 45,
  timeoutOverflowMode: "throw",
};

/*
 * How long a suggestion lookup may run — the values offered under `@key:` in
 * the search bars, the chart editors' value boxes, a dashboard's variable
 * dropdowns (issue #4708) — and how it stops.
 *
 * A suggestion is a convenience next to the reader's typing, not the answer
 * they are waiting for, so it gets far less than a search: a lookup reads a
 * bounded sample (TelemetryAttributeService) and finishes in well under a
 * second, and one that has not finished in 10 seconds is stopped with
 * 'throw', for the same reasons as above. The search bar then says it could
 * not load the values and the reader types one; the database is not held for
 * a list nobody is waiting on.
 */
export const SUGGESTION_READ_TIME_LIMIT: Readonly<{
  maxExecutionTimeInSeconds: number;
  timeoutOverflowMode: TimeoutOverflowMode;
}> = {
  maxExecutionTimeInSeconds: 10,
  timeoutOverflowMode: "throw",
};

export interface QuerySettingsOptions {
  /**
   * Wall-clock cap in seconds (max_execution_time). Omitted from the
   * clause entirely when undefined, leaving the server default in force.
   */
  maxExecutionTimeInSeconds?: number | undefined;
  /**
   * What ClickHouse does when max_execution_time fires: 'throw' fails the
   * query (the server default). 'break' is documented to return partial
   * results, but over HTTP it answers with an empty or cut-off body — see
   * INTERACTIVE_READ_TIME_LIMIT before reaching for it. Omitted from the
   * clause when undefined.
   */
  timeoutOverflowMode?: TimeoutOverflowMode | undefined;
  maxMemoryUsageInBytes?: number | undefined;
  maxBytesBeforeExternalGroupByInBytes?: number | undefined;
  maxBytesBeforeExternalSortInBytes?: number | undefined;
  /**
   * Bounds how much data a scan holds in flight, for aggregations that must
   * visit every row in a wide window. Emits max_block_size,
   * preferred_block_size_bytes and max_threads. Execution strategy only —
   * the result set is unchanged. See AGGREGATION_SCAN_MAX_BLOCK_SIZE.
   */
  boundScanMemory?: boolean | undefined;
  /**
   * Optional guardrail tier that supplies configurable defaults for
   * max_bytes_to_read, max_rows_to_read and max_result_rows. Explicit
   * per-call values override the tier defaults; 0 explicitly disables a
   * tier's limit for that setting.
   */
  tier?: QueryGuardrailTier | undefined;
  /**
   * The read stops at its LIMIT long before it has read the rows its ranges
   * hold: it walks the table's sort key in order (a newest-first page or
   * sample, the first rows of a range), or it is a LIMIT 1 probe. Leaves the
   * tier's max_rows_to_read out (issue #12263). Never for a read that groups
   * or sorts the whole window before its LIMIT: that one reads every row.
   *
   * Under read_overflow_mode 'throw', ClickHouse checks max_rows_to_read
   * against its estimate of the rows a read may reach - every row of the
   * ranges it opens, which for such a read is the whole window - not against
   * the rows it reads. So the cap refused the cheapest reads of a busy
   * project: on ClickHouse 26.7, the Traces explorer's facet sample, 1,000
   * newest spans of a 7-day window holding 505 million, read 125,000 rows in
   * 15 ms and was refused with TOO_MANY_ROWS under the interactive tier's
   * 500 million.
   *
   * The tier's max_bytes_to_read, which ClickHouse checks against the bytes
   * read, still bounds such a read when it has to scan far for its rows (a
   * filter few rows match); so do max_result_rows and an explicit
   * maxRowsToRead.
   */
  stopsAtLimit?: boolean | undefined;
  /**
   * Hard cap on uncompressed bytes ClickHouse may read for this query
   * (max_bytes_to_read). Positive integer; 0 or undefined omits the setting
   * unless supplied by `tier`.
   */
  maxBytesToRead?: number | undefined;
  /**
   * Hard cap on rows ClickHouse may read for this query (max_rows_to_read).
   * Positive integer; 0 or undefined omits the setting unless supplied by
   * `tier`.
   */
  maxRowsToRead?: number | undefined;
  /**
   * Hard cap on rows ClickHouse may return for this query (max_result_rows).
   * Positive integer; 0 or undefined omits the setting unless supplied by
   * `tier`.
   */
  maxResultRows?: number | undefined;
  /**
   * What ClickHouse does when max_rows_to_read or max_bytes_to_read fires
   * ('throw' fails the query; 'break' stops reading and returns rows scanned
   * so far). Omitted from the clause when undefined.
   */
  readOverflowMode?: TimeoutOverflowMode | undefined;
  /**
   * Site-specific passthrough settings (e.g. optimize_use_projections,
   * optimize_aggregation_in_order, max_threads). Keys and values are
   * emitted verbatim — string values are single-quoted.
   */
  additionalSettings?: Record<string, number | string> | undefined;
}

export function getQuerySettings(options?: QuerySettingsOptions): string {
  const parts: Array<string> = [];

  if (options?.maxExecutionTimeInSeconds !== undefined) {
    parts.push(`max_execution_time = ${options.maxExecutionTimeInSeconds}`);
  }

  if (options?.timeoutOverflowMode !== undefined) {
    parts.push(`timeout_overflow_mode = '${options.timeoutOverflowMode}'`);
  }

  parts.push(
    `max_memory_usage = ${
      options?.maxMemoryUsageInBytes ?? DEFAULT_MAX_MEMORY_USAGE_IN_BYTES
    }`,
  );
  parts.push(
    `max_bytes_before_external_group_by = ${
      options?.maxBytesBeforeExternalGroupByInBytes ??
      DEFAULT_MAX_BYTES_BEFORE_EXTERNAL_GROUP_BY_IN_BYTES
    }`,
  );
  parts.push(
    `max_bytes_before_external_sort = ${
      options?.maxBytesBeforeExternalSortInBytes ??
      DEFAULT_MAX_BYTES_BEFORE_EXTERNAL_SORT_IN_BYTES
    }`,
  );

  /*
   * Emitted before additionalSettings so a call site can still override any
   * one of these explicitly if it has a reason to.
   */
  if (options?.boundScanMemory) {
    parts.push(`max_block_size = ${AGGREGATION_SCAN_MAX_BLOCK_SIZE}`);
    parts.push(
      `preferred_block_size_bytes = ${AGGREGATION_SCAN_PREFERRED_BLOCK_SIZE_IN_BYTES}`,
    );
    parts.push(`max_threads = ${AGGREGATION_SCAN_MAX_THREADS}`);
  }

  const tierLimits: QueryGuardrailLimits | undefined = options?.tier
    ? getGuardrailTierLimits(options.tier)
    : undefined;

  const maxBytesToRead: number | undefined =
    options?.maxBytesToRead !== undefined
      ? options.maxBytesToRead
      : tierLimits?.maxBytesToRead;
  const maxRowsToRead: number | undefined =
    options?.maxRowsToRead !== undefined
      ? options.maxRowsToRead
      : options?.stopsAtLimit
        ? undefined
        : tierLimits?.maxRowsToRead;
  const maxResultRows: number | undefined =
    options?.maxResultRows !== undefined
      ? options.maxResultRows
      : tierLimits?.maxResultRows;

  if (
    maxBytesToRead !== undefined &&
    Number.isFinite(maxBytesToRead) &&
    maxBytesToRead > 0
  ) {
    parts.push(`max_bytes_to_read = ${Math.floor(maxBytesToRead)}`);
  }

  if (
    maxRowsToRead !== undefined &&
    Number.isFinite(maxRowsToRead) &&
    maxRowsToRead > 0
  ) {
    parts.push(`max_rows_to_read = ${Math.floor(maxRowsToRead)}`);
  }

  if (
    maxResultRows !== undefined &&
    Number.isFinite(maxResultRows) &&
    maxResultRows > 0
  ) {
    parts.push(`max_result_rows = ${Math.floor(maxResultRows)}`);
  }

  if (options?.readOverflowMode !== undefined) {
    parts.push(`read_overflow_mode = '${options.readOverflowMode}'`);
  }

  if (options?.additionalSettings) {
    for (const [key, value] of Object.entries(options.additionalSettings)) {
      parts.push(
        typeof value === "string" ? `${key} = '${value}'` : `${key} = ${value}`,
      );
    }
  }

  return ` SETTINGS ${parts.join(", ")}`;
}

export default class QuerySettingsHelper {
  public static getQuerySettings(options?: QuerySettingsOptions): string {
    return getQuerySettings(options);
  }
}
