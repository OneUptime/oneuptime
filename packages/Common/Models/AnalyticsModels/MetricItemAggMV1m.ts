import AnalyticsBaseModel from "./AnalyticsBaseModel/AnalyticsBaseModel";
import AnalyticsTableEngine from "../../Types/AnalyticsDatabase/AnalyticsTableEngine";
import AnalyticsTableName from "../../Types/AnalyticsDatabase/AnalyticsTableName";
import { RETENTION_TTL_ROUNDED_UP_TO_DAY } from "../../Types/AnalyticsDatabase/RetentionTtl";
import AnalyticsTableColumn from "../../Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "../../Types/AnalyticsDatabase/TableColumnType";
import { METRIC_ROW_HAS_RECORDED_VALUE_SQL } from "../../Types/AnalyticsDatabase/MetricRecordedValue";

/**
 * Per-minute pre-aggregated rollup of `MetricItemV3` value samples.
 *
 * Populated by the attached materialized view `MetricItemAggMV1m_mv`
 * (declared below in `materializedViews` and applied idempotently by
 * the analytics schema-sync on every boot), which fires on every
 * insert into `MetricItemV3`. Each row holds AggregateFunction
 * *states* — partial intermediate values combined by background merges
 * and finalized at read time via `*Merge()` (e.g.
 * `sumMerge(valueSumState)`).
 *
 * Read access goes through `MetricService.tryBuildMinuteAggregateMVStatement`
 * for chart aggregation queries that span ≥ 1 minute and don't filter
 * by attributes — those paths can serve from this MV instead of
 * scanning raw rows.
 *
 * The table is created on app startup via the auto-create flow
 * (registered through `AnalyticsServices`) AND through the legacy
 * migration. Both run `CREATE TABLE IF NOT EXISTS` so the duplication
 * is harmless and ensures backward compat with existing deployments.
 *
 * No CRUD API is exposed (`crudApiPath` and `enableMCP` are unset);
 * this is read-only infrastructure.
 */
export default class MetricItemAggMV1m extends AnalyticsBaseModel {
  public constructor() {
    const projectIdColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "projectId",
      title: "Project ID",
      description: "ID of project (tenant key, replicated from MetricItemV3)",
      required: true,
      type: TableColumnType.Text,
      isTenantId: true,
    });

    const nameColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "name",
      title: "Metric Name",
      description: "Metric name (replicated from MetricItemV3)",
      required: true,
      type: TableColumnType.Text,
    });

    const primaryEntityIdColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "primaryEntityId",
        title: "Service ID",
        description: "Primary entity ID (replicated from MetricItemV3)",
        required: true,
        type: TableColumnType.Text,
      });

    const bucketTimeColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "bucketTime",
      title: "Bucket Time",
      description:
        "Start of the 1-minute bucket this row aggregates. Computed by the MV as toStartOfMinute(time).",
      required: true,
      type: TableColumnType.Date,
    });

    const valueSumStateColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "valueSumState",
      title: "Sum (state)",
      description:
        "AggregateFunction(sum, Float64) state for valueSum. Read via sumMerge(valueSumState).",
      required: true,
      type: TableColumnType.AggregateFunction,
      aggregateFunctionDefinition: "sum, Float64",
    });

    const valueCountStateColumn: AnalyticsTableColumn =
      new AnalyticsTableColumn({
        key: "valueCountState",
        title: "Count (state)",
        description:
          "AggregateFunction(count, Float64) state for valueCount. Read via countMerge(valueCountState).",
        required: true,
        type: TableColumnType.AggregateFunction,
        aggregateFunctionDefinition: "count, Float64",
      });

    const valueMinStateColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "valueMinState",
      title: "Min (state)",
      description:
        "AggregateFunction(min, Float64) state. Read via minMerge(valueMinState).",
      required: true,
      type: TableColumnType.AggregateFunction,
      aggregateFunctionDefinition: "min, Float64",
    });

    const valueMaxStateColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "valueMaxState",
      title: "Max (state)",
      description:
        "AggregateFunction(max, Float64) state. Read via maxMerge(valueMaxState).",
      required: true,
      type: TableColumnType.AggregateFunction,
      aggregateFunctionDefinition: "max, Float64",
    });

    const retentionDateColumn: AnalyticsTableColumn = new AnalyticsTableColumn({
      key: "retentionDate",
      title: "Retention Date",
      description:
        "Latest date after which this aggregate bucket is eligible for TTL deletion. Stored as SimpleAggregateFunction(max, DateTime) so partial rows keep the maximum expiry when AggregatingMergeTree merges them.",
      required: true,
      type: TableColumnType.Date,
      simpleAggregateFunction: "max",
    });

    super({
      tableName: AnalyticsTableName.MetricItemAggMV1m,
      tableEngine: AnalyticsTableEngine.AggregatingMergeTree,
      singularName: "Metric 1-Minute Aggregate",
      pluralName: "Metric 1-Minute Aggregates",
      tableColumns: [
        projectIdColumn,
        nameColumn,
        primaryEntityIdColumn,
        bucketTimeColumn,
        valueSumStateColumn,
        valueCountStateColumn,
        valueMinStateColumn,
        valueMaxStateColumn,
        retentionDateColumn,
      ],
      projections: [],
      /*
       * Materialized view that pre-rolls MetricItemV3 value samples into
       * 1-minute buckets. This is the canonical definition: the analytics
       * schema-sync (AnalyticsTableManagement.createMaterializedViews)
       * creates it on every boot if missing, so a wiped/recreated
       * ClickHouse volume self-heals even when the one-time DataMigration
       * is already recorded as executed in Postgres. Kept idempotent with
       * `IF NOT EXISTS`.
       *
       * Only rows with a value or a count are rolled up: a stale marker ends
       * its series and is no observation of 0 (MetricRecordedValue, #11647).
       * Every metric rollup's view holds the same condition, and
       * LeaveStaleMarkersOutOfMetricRollups puts it on the views an install
       * already has (schema-sync does not see a condition inside a view).
       */
      materializedViews: [
        {
          name: "MetricItemAggMV1m_mv",
          query: `CREATE MATERIALIZED VIEW IF NOT EXISTS MetricItemAggMV1m_mv
TO MetricItemAggMV1m
AS
SELECT
  projectId,
  name,
  primaryEntityId,
  toStartOfMinute(time) AS bucketTime,
  sumState(toFloat64(coalesce(value, sum, 0))) AS valueSumState,
  countState(toFloat64(coalesce(value, sum, 0))) AS valueCountState,
  minState(toFloat64(coalesce(value, sum, 0))) AS valueMinState,
  maxState(toFloat64(coalesce(value, sum, 0))) AS valueMaxState,
  maxSimpleState(retentionDate) AS retentionDate
FROM MetricItemV3
WHERE ${METRIC_ROW_HAS_RECORDED_VALUE_SQL}
GROUP BY projectId, name, primaryEntityId, bucketTime`,
        },
      ],
      sortKeys: ["projectId", "name", "primaryEntityId", "bucketTime"],
      primaryKeys: ["projectId", "name", "primaryEntityId", "bucketTime"],
      partitionKey: "toYYYYMM(bucketTime)",
      /*
       * Match the source Metric sharding (the series) so each series' rollup
       * states stay on a single shard — no cross-shard partial-state merge.
       */
      shardingKey: "cityHash64(projectId, name, primaryEntityId)",
      /*
       * No ttl_only_drop_parts, for the same reason as the raw Metric table
       * this MV aggregates: monitor metrics and telemetry metrics share a
       * (here monthly) partition with different retentions, so a part never
       * expires as a whole. The per-dimension MVs (…ByService / …ByHostV2 /
       * …ByContainer / …ByK8sCluster) no longer declare it either (#12222).
       * Monitor metrics never reach them - they keep only rows that carry
       * their dimension - but two services with different retentions share
       * their partitions all the same, so the longer one held the shorter
       * one's rows there too.
       */
      tableSettings: "non_replicated_deduplication_window = 10000",
      /*
       * Rounded up to the midnight after retentionDate (see RetentionTtl):
       * a monthly partition loses one day of rows at a time, in one merge a
       * day, instead of being rewritten every merge_with_ttl_timeout for the
       * month its rows take to expire. Not lined up with the event's day
       * like the raw table: there is no ingest time here, and a bucket's
       * retentionDate is already the latest of its rows'.
       */
      ttlExpression: RETENTION_TTL_ROUNDED_UP_TO_DAY,
      includeBaseColumns: false,
      defaultSortColumn: "bucketTime",
    });
  }
}
