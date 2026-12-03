/*
 * Row TTL for the telemetry tables whose partitions mix retentions, and so
 * expire row by row rather than a whole part at a time (no
 * ttl_only_drop_parts; DropTtlOnlyDropPartsFromMixedRetentionTables says
 * why). Those are MetricItemV3, its minute rollup MetricItemAggMV1m and
 * LogItemV3, and, since UnpinDayPartitionsFromLongestRetention (#12219), the
 * day-partitioned event tables whose retention is set per service, per span
 * status, per application or per cluster: spans, exceptions, profiles and
 * their samples, security events, change events, session replay headers and
 * Kubernetes cost allocations. And, since
 * UnpinMonthPartitionsFromLongestRetention (#12222), the month-partitioned
 * audit log, whose retention is set per project, and the per-service, -host,
 * -container and -cluster minute rollups of metrics.
 *
 * `retentionDate` is stamped per row at ingest (the ingest time plus the
 * row's retention), so one day's rows reach it spread over a whole day.
 * With `TTL retentionDate DELETE` ClickHouse rewrites the partition every
 * time merge_with_ttl_timeout (4 hours) lets it while they do: six or seven
 * rewrites per retention a daily partition holds, writing about three times
 * the partition in all, and six a day for a month on the monthly rollup.
 *
 * Rounded up to the next midnight instead, a day's rows of one retention
 * all expire at the same instant. ClickHouse tries dropping whole parts
 * before rewriting any (with or without ttl_only_drop_parts), so the last
 * retention a partition holds goes as a free drop, and each one before it
 * costs a single merge that writes only the rows that outlive it. On the
 * monthly rollup it is one merge a day instead of six.
 *
 * The cost is disk: an expired row stays up to a day longer, half a day on
 * average. Reads filter it out (`retentionDate >= now()`:
 * AnalyticsDatabaseService.getRetentionReadFilter, and the aggregation
 * services' own filters), and the TTL is always later than `retentionDate`,
 * so no row is deleted while a read can still return it. The exception is
 * the project-wide histograms of logs and spans: they read aggregate
 * projections that cannot filter on retentionDate, so a window reaching
 * back past the retention counts, at its far edge, up to a day of rows the
 * list no longer shows (LogAggregationService.buildHistogramStatement,
 * TraceAggregationService).
 *
 * Rounding alone is the TTL for a table with no ingest time to line its
 * rows up by - the minute rollups, whose bucket's retentionDate is already
 * the latest of its rows' - and for the tables whose `retentionDate` counts
 * from the time they are partitioned on, so that a day's rows of one
 * retention line up with their partition's day already: session replay
 * headers (from the session's start), Kubernetes cost allocations (from
 * the window's start) and audit log entries (from when they were recorded).
 *
 * Boot schema-sync does not reconcile TTL: RoundTtlToDayOnMixedRetentionTables,
 * UnpinDayPartitionsFromLongestRetention and
 * UnpinMonthPartitionsFromLongestRetention apply these to the tables an
 * existing install already has.
 */
export const RETENTION_TTL_ROUNDED_UP_TO_DAY: string =
  "toStartOfDay(retentionDate) + INTERVAL 1 DAY DELETE";

const COLUMN_NAME: RegExp = /^[A-Za-z_][A-Za-z0-9_]*$/;

/*
 * The same for the raw tables, which partition by the day the event
 * happened (`toYYYYMMDD(<eventTimeColumn>)`: `time` on most, `startTime` on
 * spans and profiles) while `retentionDate` counts from the moment the row
 * was ingested (`createdAt`). An event stamped ahead of the clock that
 * ingested it - a host clock running fast, a syslog device's local time read
 * as UTC - lands in a later day's partition than its stamp. Rounded on
 * `retentionDate` alone it would expire a day before the rest of that
 * partition, and removing a handful of such rows would cost a rewrite of
 * the whole partition. Shifting its expiry by how far ahead it is (at most
 * a day, which bounds what a broken clock can keep on disk) lines it up with
 * the day of its partition. A late event is left alone: lining it up would
 * delete it before its retentionDate.
 *
 * It relies on every writer stamping `createdAt` and `retentionDate` from
 * the same instant, which they do; a row without its `createdAt` only
 * reaches the cap. And neither `createdAt` nor the event time column can be
 * dropped or retyped while this TTL reads them.
 */
export function retentionTtlRoundedUpToEventDay(
  eventTimeColumn: string,
): string {
  if (!COLUMN_NAME.test(eventTimeColumn)) {
    throw new Error(
      `retentionTtlRoundedUpToEventDay: "${eventTimeColumn}" is not a column name`,
    );
  }

  return `toStartOfDay(retentionDate + toIntervalSecond(least(greatest(dateDiff('second', createdAt, ${eventTimeColumn}), 0), 86400))) + INTERVAL 1 DAY DELETE`;
}

// The raw tables partitioned on `time`: logs, metrics, exceptions and more.
export const RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY: string =
  retentionTtlRoundedUpToEventDay("time");
