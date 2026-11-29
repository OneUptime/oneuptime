/*
 * A STALE MARKER ENDS ITS SERIES; IT IS NOT A READING (#11647).
 *
 * OpenTelemetry flags a data point that holds no value NO_RECORDED_VALUE:
 * flags 1, and no asInt or asDouble. The Prometheus receiver every OneUptime
 * agent runs sends one, a stale marker, for each series a scrape no longer
 * returns, and for every series of a target whose scrape fails: each series
 * served without a timestamp of its own. A probe reading XCP-ng sends one
 * when a read fails (#11318).
 *
 * OneUptime stores a marker as a metric row with no value and no count
 * (OtelMetricsIngestService: a histogram's or a summary's marker too). It
 * says the series ended at its time, as Prometheus reads it. PromQL ends the
 * series there (PromQLMetricRows), and every other read leaves the row out:
 * a monitor's and a chart's aggregations, the minute and hourly rollups'
 * views, when a series' data arrived, an SLO's counts. So a time bucket that
 * holds only markers is no data, never 0, and a marker beside real values
 * changes none of them.
 *
 * A histogram's and a summary's points always carry their count, so the
 * rows this leaves out are the markers, and a gauge or sum point sent with
 * no value at all, which says the same. A histogram that sends no sum, or a
 * summary whose sum is 0, is kept.
 */

// The OTLP data point flag of a point that holds no value: a stale marker.
export const OTLP_FLAG_NO_RECORDED_VALUE: number = 1;

// Whether an OTLP data point (as ingest decodes it) is flagged as holding no value.
export function isNoRecordedValueDataPoint(dataPoint: {
  [key: string]: unknown;
}): boolean {
  const flags: number = Number(dataPoint["flags"] ?? 0);

  return (
    Number.isInteger(flags) &&
    (flags & OTLP_FLAG_NO_RECORDED_VALUE) === OTLP_FLAG_NO_RECORDED_VALUE
  );
}

/*
 * The rows of the metric table that hold a reading, as a read's condition.
 * Unqualified, for a statement whose SELECT names nothing `value` or
 * `count`: a rollup's view, a subquery's rows.
 */
export const METRIC_ROW_HAS_RECORDED_VALUE_SQL: string =
  "(isNotNull(value) OR isNotNull(count))";

// A table's name, as SQL may write it bare.
const TABLE_NAME_PATTERN: RegExp = /^[A-Za-z_][A-Za-z0-9_]*$/;

/*
 * The same condition with its columns named through the table it reads, for
 * a statement whose SELECT names an aggregate `value` or `count`: ClickHouse
 * reads a bare name in WHERE as the SELECT's alias, an aggregate, which a
 * WHERE cannot hold.
 */
export function getMetricRowHasRecordedValueSql(tableName: string): string {
  if (!TABLE_NAME_PATTERN.test(tableName)) {
    throw new Error(`Not a table name: ${tableName}`);
  }

  return `(isNotNull(${tableName}.value) OR isNotNull(${tableName}.count))`;
}

// Whether a stored metric row holds a reading: the same condition, in code.
export function isMetricRowWithRecordedValue(row: {
  value?: unknown;
  count?: unknown;
}): boolean {
  return (
    (row.value !== null && row.value !== undefined) ||
    (row.count !== null && row.count !== undefined)
  );
}
