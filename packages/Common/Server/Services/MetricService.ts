import ClickhouseDatabase from "../Infrastructure/ClickhouseDatabase";
import GlobalCache from "../Infrastructure/GlobalCache";
import { ResponseJSON, ResultSet } from "@clickhouse/client";
import AnalyticsDatabaseService from "./AnalyticsDatabaseService";
import { OnFind } from "../Types/AnalyticsDatabase/Hooks";
import { MutableMetricService as MutableMetricServiceClass } from "./MutableMetricService";
import Metric from "../../Models/AnalyticsModels/Metric";
import AnalyticsBaseModel from "../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AggregateBy, {
  AggregateUtil,
} from "../Types/AnalyticsDatabase/AggregateBy";
import DeleteBy from "../Types/AnalyticsDatabase/DeleteBy";
import FindBy from "../Types/AnalyticsDatabase/FindBy";
import Query from "../Types/AnalyticsDatabase/Query";
import RowDeletion from "../Utils/AnalyticsDatabase/RowDeletion";
import { SQL, Statement } from "../Utils/AnalyticsDatabase/Statement";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../Utils/AnalyticsDatabase/QuerySettingsHelper";
import {
  getDistributionAwareAggregationExpression,
  getRollupAggregationExpression,
  isDistributionPointType,
} from "../Utils/AnalyticsDatabase/DistributionAggregation";
import {
  appendClassicHistogramBucketSource,
  getClassicHistogramFanoutExpression,
  isClassicHistogramBucketName,
} from "../Utils/AnalyticsDatabase/ClassicHistogramPercentile";
import AggregationType, {
  getPercentileLevel,
  isPercentileAggregation,
} from "../../Types/BaseDatabase/AggregationType";
import AggregationInterval from "../../Types/BaseDatabase/AggregationInterval";
import AggregatedResult from "../../Types/BaseDatabase/AggregatedResult";
import AggregatedModel from "../../Types/BaseDatabase/AggregatedModel";
import AnalyticsTableName from "../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../Types/AnalyticsDatabase/TableColumnType";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import {
  canonicalizeEntityValue,
  keyForHost,
  keyForKubernetesCluster,
  keyForService,
} from "../../Utils/Telemetry/EntityKey";
import { keyForContainer } from "../Utils/Telemetry/TelemetryEntity";
import TelemetryReadScopeUtil, {
  TelemetryServiceFilter,
} from "../Utils/Telemetry/TelemetryReadScope";
import SnappedWindowCache, {
  SnappedWindowBucket,
} from "../Utils/Telemetry/SnappedWindowCache";
import SingleFlight from "../Utils/SingleFlight";
import TelemetryRowRetention from "../Utils/Telemetry/TelemetryRowRetention";
import { getEntityBudget } from "../Utils/Telemetry/EntityRegistry";
import { EntityScopeQueryValue } from "../Utils/AnalyticsDatabase/StatementGenerator";
import Includes from "../../Types/BaseDatabase/Includes";
import InBetween from "../../Types/BaseDatabase/InBetween";
import MinuteRollupRange, {
  MinuteRollupSplit,
} from "../Utils/AnalyticsDatabase/MinuteRollupRange";
import {
  METRIC_ROLLUP_BUCKET_FROM_RAW_ROWS,
  METRIC_ROLLUP_ROWS_FROM_RAW_ROWS,
  METRIC_ROLLUP_STATE_COLUMNS,
  METRIC_ROLLUP_STATES_FROM_RAW_ROWS,
} from "../Utils/AnalyticsDatabase/MetricRollupStates";
import EqualTo from "../../Types/BaseDatabase/EqualTo";
import NotEqual from "../../Types/BaseDatabase/NotEqual";
import InventoryItemService from "./InventoryItemService";
import InventoryItem from "../../Models/DatabaseModels/InventoryItem";
import EntityType from "../../Types/Telemetry/EntityType";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import logger, { LogAttributes } from "../Utils/Logger";
import OldestKeyMap from "../../Utils/OldestKeyMap";
import ModelPermission, {
  CheckReadPermissionType,
} from "../Types/AnalyticsDatabase/ModelPermission";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { MetricSeriesArrivalAggregates } from "../../Utils/Metrics/MetricSeriesArrivalUtil";
import { readOwnValue } from "../../Utils/LookupTable";
import { getMetricRowHasRecordedValueSql } from "../../Types/AnalyticsDatabase/MetricRecordedValue";
import MonitorStepColumnReads from "../Utils/Monitor/MonitorStepColumnReads";
import {
  MONITOR_STEP_ID_ATTRIBUTE,
  MONITOR_STEP_ID_COLUMN,
} from "../../Types/Monitor/MonitorStepIdColumn";
import Sort from "../Types/AnalyticsDatabase/Sort";
import Select from "../Types/AnalyticsDatabase/Select";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../Types/Date";
import Exception from "../../Types/Exception/Exception";
import { EventLoopBudget } from "../Utils/EventLoop";

const MAX_GROUP_BY_ATTRIBUTE_KEYS: number = 10;
const MAX_GROUP_BY_ATTRIBUTE_KEY_LENGTH: number = 256;

const POINT_TYPE_CACHE_TTL_MS: number = 10 * 60 * 1000;
const POINT_TYPE_CACHE_MAX_ENTRIES: number = 5000;

/*
 * Deliberately short: the registry gains a row for a NEW namespaced
 * service variant asynchronously (throttled reconcile), and until this
 * cache expires a routed service query would keep serving the stale
 * (smaller) key set. 60s bounds that staleness to about one dashboard
 * refresh while still collapsing the burst of per-metric aggregates a
 * single refresh fires.
 */
const SERVICE_ENTITY_KEYS_CACHE_TTL_MS: number = 60 * 1000;
const SERVICE_ENTITY_KEYS_CACHE_MAX_ENTRIES: number = 5000;

// How ClickHouse's JSON writes a DateTime64: "2026-11-22 16:00:00.000".
const SPACED_DATE: RegExp = /^\d{4}-\d{2}-\d{2} /;
// A time that names its zone: "Z", "+01:00", "-0500".
const TIME_ZONE_SUFFIX: RegExp = /[zZ]|[+-]\d{2}:?\d{2}$/;

type EntityMVRoute = {
  /** The resource attribute the entity detail pages filter by. */
  attributeKey: string;
  /** The per-entity 1-minute rollup that serves the filter. */
  tableName: AnalyticsTableName;
  /** Scalar entity-key column — same name on the raw table and the MV. */
  keyColumn: string;
  /**
   * Read-side key derivation, byte-identical to the ingest stamp. Only
   * single-attribute identities are derivable this way; `null` means the
   * key set must come from the registry instead (service — ingest folds
   * service.namespace into the key when present, so one name can map to
   * several keys and a computed bare key would silently drop the
   * namespaced variants' data).
   */
  keyForValue: ((projectId: string, value: string) => string) | null;
};

// The per-entity rollup a query can be read from, and which of its rows.
export interface MetricEntityRollup {
  tableName: AnalyticsTableName;
  keyColumn: string;
  keys: Array<string>;
}

const ENTITY_MV_ROUTES: ReadonlyArray<EntityMVRoute> = [
  {
    attributeKey: "resource.host.name",
    tableName: AnalyticsTableName.MetricItemAggMV1mByHostV2,
    keyColumn: "hostEntityKey",
    keyForValue: keyForHost,
  },
  {
    attributeKey: "resource.k8s.cluster.name",
    tableName: AnalyticsTableName.MetricItemAggMV1mByK8sCluster,
    keyColumn: "k8sClusterEntityKey",
    keyForValue: keyForKubernetesCluster,
  },
  {
    attributeKey: "resource.container.id",
    tableName: AnalyticsTableName.MetricItemAggMV1mByContainer,
    keyColumn: "containerEntityKey",
    keyForValue: keyForContainer,
  },
  {
    attributeKey: "resource.service.name",
    tableName: AnalyticsTableName.MetricItemAggMV1mByService,
    keyColumn: "serviceEntityKey",
    keyForValue: null,
  },
];

/*
 * One series of a query, as readSeriesArrivals reads it: its grouped
 * attribute keys (the same map a grouped read's rows carry, {} for an
 * ungrouped query) and what its rows say about when they arrived.
 */
export interface MetricSeriesArrivalRow {
  attributes: JSONObject;
  aggregates: MetricSeriesArrivalAggregates;
}

/*
 * Several aggregations of a metric's `value` over one whole window, grouped
 * by attribute keys, in one read (MetricService.aggregateWindowByAttributes,
 * #12257).
 */
export interface MetricWindowAggregateBy {
  // The rows read: its `time` range is the window.
  query: Query<Metric>;
  // Each worked out of a group's rows as aggregateBy works it out.
  aggregationTypes: Array<AggregationType>;
  // What the rows are grouped by: at least one key.
  groupByAttributeKeys: Array<string>;
  // The most groups answered, those whose first reading is newest first.
  limit: number;
  props: DatabaseCommonInteractionProps;
}

export class MetricService extends AnalyticsDatabaseService<Metric> {
  /*
   * Whether a monitor's reads filter its step by the monitorStepId column
   * now, or by the attributes map while a table refuses the column
   * (MonitorStepColumnReads, #11581).
   */
  public readonly monitorStepColumn: MonitorStepColumnReads =
    new MonitorStepColumnReads();

  /*
   * (projectId|metricName) -> metricPointType, resolved lazily on the
   * aggregate path so scalar aggregations of distribution metrics can
   * skip the MVs (whose states collapse `value` — the histogram sum)
   * and use the count-weighted expressions instead. Bounded + TTL'd so
   * a tenant churning metric names can't grow it without limit.
   */
  private metricPointTypeCache: OldestKeyMap<
    string,
    { pointType: string | null; expiresAt: number }
  > = new OldestKeyMap();

  /*
   * Point-type hint per aggregateBy call. toAggregateStatement is a
   * synchronous override, so the async lookup happens in aggregateBy
   * and is handed over keyed on the (shared) aggregateBy object.
   */
  private pointTypeHintByAggregate: WeakMap<
    AggregateBy<Metric>,
    string | null
  > = new WeakMap();

  private inFlightPointTypeLookups: Map<string, Promise<string | null>> =
    new Map();

  /*
   * Registry-resolved serviceEntityKey set per aggregateBy call, for
   * queries filtering by `resource.service.name`. Same hand-over pattern
   * as the point-type hint: toAggregateStatement is synchronous, so the
   * async Postgres lookup happens in aggregateBy and is keyed on the
   * (shared) aggregateBy object. An empty array means "registry has no
   * rows for this name" — the builder then refuses to route (raw path).
   */
  private serviceEntityKeysHintByAggregate: WeakMap<
    AggregateBy<Metric>,
    Array<string>
  > = new WeakMap();

  /*
   * (projectId|canonical service name) -> serviceEntityKey set. Bounded +
   * short-TTL'd (see SERVICE_ENTITY_KEYS_CACHE_TTL_MS): a dashboard
   * refresh fires one aggregate per metric name, all for the same
   * service, and each would otherwise hit Postgres.
   */
  private serviceEntityKeysCache: OldestKeyMap<
    string,
    { keys: Array<string>; expiresAt: number }
  > = new OldestKeyMap();

  private inFlightServiceEntityKeyLookups: Map<string, Promise<Array<string>>> =
    new Map();

  public constructor(clickhouseDatabase?: ClickhouseDatabase | undefined) {
    super({ modelType: Metric, database: clickhouseDatabase });
  }

  /*
   * Every read of the raw table leaves a stale marker out, after the
   * retention filter: a row with no value and no count ends its series and
   * is no reading (#11647, MetricRecordedValue). So a bucket that holds only
   * markers is no bucket, and a marker beside real values changes none of
   * them: what a chart, a monitor, an export and the AI's tools read. A read
   * of a rollup keeps the retention filter alone (buildRollupSource): its
   * views roll no marker up. PromQL reads the markers on purpose, to end a
   * series where Prometheus would (PromQLMetricSeriesSource).
   */
  protected override getReadFilter(): string {
    return `${super.getReadFilter()} AND ${getMetricRowHasRecordedValueSql(
      this.model.tableName,
    )}`;
  }

  // Its resource's retention for metrics, as on ingest.
  protected override async getRetentionDateOnCreate(
    metric: Metric,
  ): Promise<Date | null> {
    return await TelemetryRowRetention.getRetentionDate({
      row: metric,
      pillar: "metrics",
    });
  }

  private isExemplarListQuery(query: Query<Metric> | undefined): boolean {
    if (!query || typeof query !== "object") {
      return false;
    }

    const traceIdFilter: unknown = (
      query as unknown as Record<string, unknown>
    )["traceId"];

    return (
      traceIdFilter instanceof NotEqual &&
      (traceIdFilter.value === "" ||
        traceIdFilter.value === null ||
        traceIdFilter.value === undefined)
    );
  }

  protected override async onBeforeFind(
    findBy: FindBy<Metric>,
  ): Promise<OnFind<Metric>> {
    if (this.isExemplarListQuery(findBy.query)) {
      return {
        findBy: {
          ...findBy,
          query: this.withRawEntityKeyPrune(findBy.query),
        },
        carryForward: null,
      };
    }

    return { findBy, carryForward: null };
  }

  /*
   * Exemplar list reads (`traceId != ''`) scan raw `MetricItemV3` across the
   * full chart window for the 95%+ of metrics that never emit exemplars.
   * Cache permission-scoped exemplar reads in Redis with snapped window keys
   * and SingleFlight coalescing — using a 5-minute negative TTL when zero
   * exemplars are found so repeated chart mounts / auto-refresh ticks stop
   * re-scanning raw rows.
   */
  public override async findBy(findBy: FindBy<Metric>): Promise<Array<Metric>> {
    if (
      !this.isExemplarListQuery(findBy.query) ||
      !findBy.props?.tenantId ||
      findBy.props.ignoreHooks
    ) {
      return await super.findBy(findBy);
    }

    const permitted: CheckReadPermissionType<Metric> =
      await ModelPermission.checkReadPermission(
        this.modelType,
        { ...(findBy.query || {}) },
        findBy.select || {},
        findBy.props,
      );

    const timeFilter: unknown = (
      findBy.query as unknown as Record<string, unknown>
    )["time"];
    const startDate: Date | undefined =
      timeFilter instanceof InBetween && timeFilter.startValue instanceof Date
        ? timeFilter.startValue
        : undefined;
    const endDate: Date | undefined =
      timeFilter instanceof InBetween && timeFilter.endValue instanceof Date
        ? timeFilter.endValue
        : undefined;

    const bucket: SnappedWindowBucket = SnappedWindowCache.getBucketForWindow(
      startDate,
      endDate,
    );
    const tenantId: string = findBy.props.tenantId.toString();
    const cacheNamespace: string = "metric-exemplars";
    const cacheKey: string = `${tenantId}:${SnappedWindowCache.hashKey(
      SnappedWindowCache.stableSerialize(
        {
          scopedQuery: permitted.query,
          rawQuery: findBy.query,
          select: findBy.select || {},
          sort: findBy.sort || {},
          limit: findBy.limit,
          skip: findBy.skip,
        },
        bucket.bucketMs,
      ),
    )}`;

    try {
      const cached: JSONObject | null = await GlobalCache.getJSONObject(
        cacheNamespace,
        cacheKey,
      );
      if (cached && Array.isArray(cached["items"])) {
        return AnalyticsBaseModel.fromJSONArray<Metric>(
          cached["items"] as Array<JSONObject>,
          Metric,
        );
      }
    } catch (err) {
      logger.debug("metric-exemplars cache read failed");
      logger.debug(err);
    }

    return await SingleFlight.run<Array<Metric>>(
      `${cacheNamespace}:${cacheKey}`,
      async (): Promise<Array<Metric>> => {
        const items: Array<Metric> = await super.findBy(findBy);

        try {
          const serialized: Array<JSONObject> = AnalyticsBaseModel.toJSONArray(
            items,
            Metric,
          );
          await GlobalCache.setJSON(
            cacheNamespace,
            cacheKey,
            { items: serialized as unknown as JSONObject },
            {
              // 5-minute negative cache for zero-exemplar metrics; snapped TTL otherwise.
              expiresInSeconds: items.length === 0 ? 300 : bucket.ttlSeconds,
            },
          );
        } catch (err) {
          logger.debug("metric-exemplars cache write failed");
          logger.debug(err);
        }

        return items;
      },
    );
  }

  /**
   * Batched, cached check reporting which metric names in `metricNames` have
   * at least one exemplar row (`traceId != ''`) in the requested window.
   *
   * Used by `MetricCharts` before firing per-chart `fetchExemplars` reads so
   * the 95%+ of metrics without exemplars never trigger raw `MetricItemV3`
   * scans on chart mount or auto-refresh.
   */
  public async checkMetricsHaveExemplars(data: {
    projectId: ObjectID;
    metricNames: Array<string>;
    startTime: Date;
    endTime: Date;
    serviceFilter?: TelemetryServiceFilter | undefined;
  }): Promise<Record<string, boolean>> {
    const uniqueNames: Array<string> = Array.from(
      new Set(
        data.metricNames
          .map((name: string): string => {
            return typeof name === "string" ? name.trim() : "";
          })
          .filter((name: string): boolean => {
            return name.length > 0;
          }),
      ),
    ).slice(0, 200);

    const result: Record<string, boolean> = {};
    if (uniqueNames.length === 0) {
      return result;
    }

    const projectIdStr: string = data.projectId.toString();
    const serviceScopeKey: string = SnappedWindowCache.hashKey(
      SnappedWindowCache.stableSerialize({
        serviceIds: (data.serviceFilter?.serviceIds || [])
          .map((id: ObjectID): string => {
            return id.toString();
          })
          .sort(),
        excludedServiceIds: (data.serviceFilter?.excludedServiceIds || [])
          .map((id: ObjectID): string => {
            return id.toString();
          })
          .sort(),
      }),
    );
    const cacheNamespace: string = "metric-has-exemplars";
    const snappedBucketMs: number = 5 * 60 * 1000;
    const windowKey: string = `${SnappedWindowCache.snapDateToIso(
      data.startTime,
      snappedBucketMs,
    )}|${SnappedWindowCache.snapDateToIso(data.endTime, snappedBucketMs)}`;

    const uncachedNames: Array<string> = [];
    for (const metricName of uniqueNames) {
      const entryKey: string = `${projectIdStr}:${SnappedWindowCache.hashKey(
        `${projectIdStr}|${serviceScopeKey}|${windowKey}|${metricName}`,
      )}`;
      try {
        const cached: JSONObject | null = await GlobalCache.getJSONObject(
          cacheNamespace,
          entryKey,
        );
        if (cached && typeof cached["hasExemplars"] === "boolean") {
          result[metricName] = cached["hasExemplars"] as boolean;
          continue;
        }
      } catch (err) {
        logger.debug("metric-has-exemplars cache read failed");
        logger.debug(err);
      }
      uncachedNames.push(metricName);
    }

    if (uncachedNames.length === 0) {
      return result;
    }

    const flightKey: string = `${cacheNamespace}:${projectIdStr}:${serviceScopeKey}:${windowKey}:${SnappedWindowCache.hashKey(
      uncachedNames.slice().sort().join("\n"),
    )}`;

    const foundSet: Set<string> = await SingleFlight.run<Set<string>>(
      flightKey,
      async (): Promise<Set<string>> => {
        if (!this.database) {
          this.useDefaultDatabase();
        }
        const databaseName: string =
          this.database.getDatasourceOptions().database!;

        const statement: Statement = SQL`SELECT DISTINCT name FROM `;
        statement.append(`${databaseName}.${this.model.tableName}`);
        statement.append(
          SQL` WHERE projectId = ${{
            value: projectIdStr,
            type: TableColumnType.ObjectID,
          }} AND name IN (${{
            value: new Includes(uncachedNames),
            type: TableColumnType.Text,
          }}) AND time >= ${{
            value: data.startTime,
            type: TableColumnType.Date,
          }} AND time <= ${{
            value: data.endTime,
            type: TableColumnType.Date,
          }} AND retentionDate >= now() AND traceId != ''`,
        );

        if (data.serviceFilter) {
          TelemetryReadScopeUtil.appendServiceFilter(
            statement,
            data.serviceFilter,
          );
        }

        statement.append(
          SQL` LIMIT ${{
            value: uncachedNames.length,
            type: TableColumnType.Number,
          }}`,
        );
        statement.append(
          getQuerySettings({
            maxExecutionTimeInSeconds: 5,
            timeoutOverflowMode: "break",
            additionalSettings: {
              optimize_move_to_prewhere: 1,
              max_threads: 2,
            },
          }),
        );

        const startedAt: number = Date.now();
        const dbResult: ResultSet<"JSON"> = await this.executeQuery(statement);
        const elapsedMs: number = Date.now() - startedAt;
        const responseJSON: ResponseJSON<JSONObject> =
          await dbResult.json<JSONObject>();

        const found: Set<string> = new Set<string>();
        for (const row of responseJSON.data || []) {
          if (typeof row["name"] === "string" && row["name"]) {
            found.add(row["name"]);
          }
        }

        // If query approached the 5s break cap, keep negative cache shorter (60s) vs 5m.
        const negativeTtlSeconds: number = elapsedMs >= 4000 ? 60 : 300;
        for (const metricName of uncachedNames) {
          const hasAny: boolean = found.has(metricName);
          const entryKey: string = `${projectIdStr}:${SnappedWindowCache.hashKey(
            `${projectIdStr}|${serviceScopeKey}|${windowKey}|${metricName}`,
          )}`;
          try {
            await GlobalCache.setJSON(
              cacheNamespace,
              entryKey,
              { hasExemplars: hasAny },
              { expiresInSeconds: hasAny ? 300 : negativeTtlSeconds },
            );
          } catch (err) {
            logger.debug("metric-has-exemplars cache write failed");
            logger.debug(err);
          }
        }

        return found;
      },
    );

    for (const metricName of uncachedNames) {
      result[metricName] = foundSet.has(metricName);
    }

    return result;
  }

  public override async aggregateBy(
    aggregateBy: AggregateBy<Metric>,
  ): Promise<AggregatedResult> {
    /*
     * The reader's zone (#7277) is refused with a 400 here, before the
     * point-type and service-key lookups below read anything: the base
     * class checks it too, but only after them.
     */
    AggregateUtil.readTimezone(aggregateBy.timezone);

    /*
     * A percentile of a `_bucket` metric is a classic histogram's when the
     * metric is a sum or a gauge (ClassicHistogramPercentile): its point
     * type is read now, into the cache the statement builder reads.
     */
    if (this.mayBeClassicHistogramBucketAggregate(aggregateBy)) {
      await this.resolveMetricPointType(aggregateBy);
    }

    if (
      aggregateBy.includeSampleAttributes === true &&
      this.getSanitizedGroupByAttributeKeys(aggregateBy).length > 0
    ) {
      return await this.aggregateByWithSeriesSamples(aggregateBy);
    }

    /*
     * Only scalar aggregations over `value` need the point type — the
     * percentile path is already distribution-aware via the bucket
     * fanout, and MV routing is the only decision the hint drives.
     * Queries grouped on attribute keys or non-MV columns never route to
     * the MVs, so the lookup is skipped there; queries ungrouped OR grouped
     * solely on MV key columns (name, primaryEntityId, entity key columns)
     * DO route to the MVs and need the point-type & service-key hints.
     */
    if (
      !isPercentileAggregation(aggregateBy.aggregationType) &&
      aggregateBy.aggregateColumnName.toString() === "value" &&
      this.hasOnlyMVGroupableColumns(aggregateBy.groupBy) &&
      (!aggregateBy.groupByAttributeKeys ||
        aggregateBy.groupByAttributeKeys.length === 0)
    ) {
      const pointType: string | null =
        await this.resolveMetricPointType(aggregateBy);
      this.pointTypeHintByAggregate.set(aggregateBy, pointType);

      /*
       * Service-scoped queries need the registry-resolved serviceEntityKey
       * set before the synchronous statement builder runs. Skipped when
       * the point type already rules out MV routing (distribution
       * metrics never touch the rollups).
       */
      if (!isDistributionPointType(pointType)) {
        const serviceKeys: Array<string> | null =
          await this.resolveServiceEntityKeysHint(aggregateBy);
        if (serviceKeys) {
          this.serviceEntityKeysHintByAggregate.set(aggregateBy, serviceKeys);
        }
      }
    }

    return super.aggregateBy(aggregateBy);
  }

  private hasOnlyMVGroupableColumns(
    groupBy: AggregateBy<Metric>["groupBy"],
  ): boolean {
    if (!groupBy) {
      return true;
    }

    const mvGroupableColumns: Set<string> = new Set<string>([
      "name",
      "primaryEntityId",
      "hostEntityKey",
      "k8sClusterEntityKey",
      "containerEntityKey",
      "serviceEntityKey",
    ]);

    for (const key of Object.keys(groupBy)) {
      if (!mvGroupableColumns.has(key)) {
        return false;
      }
    }

    return true;
  }

  private extractStringValuesFromEqualityOrIncludes(
    value: unknown,
  ): Array<string> | null {
    if (typeof value === "string") {
      return value ? [value] : null;
    }

    if (value instanceof EqualTo) {
      return typeof value.value === "string" && value.value
        ? [value.value]
        : null;
    }

    if (value instanceof Includes) {
      const rawValues: Array<unknown> = (value.values as Array<unknown>) || [];
      if (rawValues.length === 0) {
        return null;
      }
      const out: Array<string> = [];
      for (const item of rawValues) {
        if (typeof item !== "string" || !item) {
          return null;
        }
        if (!out.includes(item)) {
          out.push(item);
        }
      }
      return out.length > 0 ? out : null;
    }

    return null;
  }

  private isNonEmptyEntityFilter(value: unknown): boolean {
    return (
      value instanceof NotEqual &&
      (value.value === "" || value.value === null || value.value === undefined)
    );
  }

  /**
   * Resolves the serviceEntityKey set for a query whose only entity
   * filter is a `resource.service.name` equality or `Includes` — the
   * shapes the entity-MV builder routes to the per-service rollup.
   * Returns null for every other query shape so no lookup is wasted.
   */
  private async resolveServiceEntityKeysHint(
    aggregateBy: AggregateBy<Metric>,
  ): Promise<Array<string> | null> {
    const queryRecord: Record<string, unknown> =
      (aggregateBy.query as unknown as Record<string, unknown>) || {};

    // service + entityScope is never routed (see the entity-MV builder).
    if (
      queryRecord["entityScope"] !== undefined &&
      queryRecord["entityScope"] !== null
    ) {
      return null;
    }

    const attrs: unknown = queryRecord["attributes"];
    if (!attrs || typeof attrs !== "object") {
      return null;
    }
    const attrEntries: Array<[string, unknown]> = Object.entries(
      attrs as Record<string, unknown>,
    );
    if (attrEntries.length !== 1) {
      return null;
    }
    const [attrKey, attrValue] = attrEntries[0]!;
    if (attrKey !== "resource.service.name") {
      return null;
    }

    const serviceNames: Array<string> | null =
      this.extractStringValuesFromEqualityOrIncludes(attrValue);
    if (!serviceNames || serviceNames.length === 0) {
      return null;
    }

    const projectIdValue: unknown = queryRecord["projectId"];
    let projectId: string = "";
    if (projectIdValue instanceof ObjectID) {
      projectId = projectIdValue.toString();
    } else if (typeof projectIdValue === "string") {
      projectId = projectIdValue;
    }
    if (!projectId) {
      return null;
    }

    const resolveSingleServiceKeys: (
      serviceName: string,
    ) => Promise<Array<string>> = async (
      serviceName: string,
    ): Promise<Array<string>> => {
      const cacheKey: string = `${projectId}|${canonicalizeEntityValue(
        serviceName,
      )}`;
      const cached: { keys: Array<string>; expiresAt: number } | undefined =
        this.serviceEntityKeysCache.get(cacheKey);
      if (cached && cached.expiresAt > Date.now()) {
        return cached.keys;
      }

      const inFlight: Promise<Array<string>> | undefined =
        this.inFlightServiceEntityKeyLookups.get(cacheKey);
      if (inFlight) {
        return inFlight;
      }

      const lookup: Promise<Array<string>> = this.lookupServiceEntityKeys(
        projectId,
        serviceName,
      )
        .then((keys: Array<string>) => {
          this.evictExpiredServiceEntityKeyCacheEntries();
          this.serviceEntityKeysCache.set(cacheKey, {
            keys,
            expiresAt: Date.now() + SERVICE_ENTITY_KEYS_CACHE_TTL_MS,
          });
          return keys;
        })
        .finally(() => {
          this.inFlightServiceEntityKeyLookups.delete(cacheKey);
        });

      this.inFlightServiceEntityKeyLookups.set(cacheKey, lookup);
      return lookup;
    };

    if (serviceNames.length === 1) {
      return resolveSingleServiceKeys(serviceNames[0]!);
    }

    const perServiceKeys: Array<Array<string>> = await Promise.all(
      serviceNames.map((serviceName: string) => {
        return resolveSingleServiceKeys(serviceName);
      }),
    );

    const combined: Set<string> = new Set<string>();
    for (const keys of perServiceKeys) {
      /*
       * Every requested service must resolve in the registry — a single
       * miss or budget-capped service would make an IN(...) MV read return
       * fewer rows than the raw predicate it replaces.
       */
      if (keys.length === 0) {
        return [];
      }
      for (const key of keys) {
        combined.add(key);
      }
    }

    return Array.from(combined).sort();
  }

  /**
   * All serviceEntityKeys the ingest pipeline can have stamped for rows
   * reporting this `service.name`, from the Postgres InventoryItem
   * registry. Service identity folds `service.namespace` into the key
   * when the resource carries one (see the service resolver in
   * Common/Server/Utils/Telemetry/TelemetryEntity), so one name maps to
   * one key per namespace variant — only the registry knows them all.
   *
   * `displayName` equals the canonicalized service.name for every
   * Service row the registry mints (deriveDisplayName prefers the
   * `service.name` identifying attribute), so the query is indexed and
   * tiny; the identifyingAttributes re-check below guards against a
   * displayName that came from some other identity shape. Returns []
   * on a registry miss, on any lookup failure, or when the project's
   * Service registry is at/over its entity budget (new variants stop
   * minting rows there, so the key set can be permanently partial) —
   * the caller then refuses to route (an MV query must never return
   * less data than the raw predicate it replaces, and rows of a
   * namespaced service the registry does not know about would be
   * silently dropped).
   */
  private async lookupServiceEntityKeys(
    projectId: string,
    serviceName: string,
  ): Promise<Array<string>> {
    try {
      const canonicalName: string = canonicalizeEntityValue(serviceName);

      const rows: Array<InventoryItem> = await InventoryItemService.findBy({
        query: {
          projectId: new ObjectID(projectId),
          entityType: EntityType.Service,
          displayName: canonicalName,
        },
        select: {
          entityKey: true,
          identifyingAttributes: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: { isRoot: true },
      });

      const keys: Set<string> = new Set<string>();
      for (const row of rows) {
        const identifying: Record<string, unknown> =
          (row.identifyingAttributes as Record<string, unknown>) || {};
        if (identifying["service.name"] !== canonicalName) {
          continue;
        }
        if (typeof row.entityKey === "string" && row.entityKey) {
          keys.add(row.entityKey);
        }
      }

      if (keys.size === 0) {
        return [];
      }

      /*
       * Budget-capped projects must not route. At/over the per-type
       * entity budget, ingest stops minting NEW Service registry rows
       * forever (InventoryItemService.beforeCreate) while namespaced
       * serviceEntityKeys keep flowing on signal rows — so a non-empty
       * registry key set may be PERMANENTLY missing identity variants,
       * and a routed `serviceEntityKey IN (...)` would silently return
       * less data than the raw attributes predicate it replaces (the
       * invariant documented above). Same signal as the ingest-side
       * gate; the [] is cached for 60s alongside key hits, so the extra
       * countBy amortizes to one per (project, service name) per minute.
       */
      const serviceEntityCount: PositiveNumber =
        await InventoryItemService.countBy({
          query: {
            projectId: new ObjectID(projectId),
            entityType: EntityType.Service,
          },
          props: { isRoot: true },
        });
      if (
        serviceEntityCount.toNumber() >= getEntityBudget(EntityType.Service)
      ) {
        logger.debug(
          "Service entity registry is budget-capped; refusing MV routing",
        );
        return [];
      }

      /*
       * Union in the deterministic namespace-less key: a service that
       * ALSO reports without a namespace may not have minted its bare
       * registry row yet (reconcile is throttled and budget-gated), and
       * adding a key can only widen the MV result, never narrow it.
       */
      keys.add(keyForService(projectId, serviceName));

      return Array.from(keys).sort();
    } catch (err) {
      /*
       * Lookup failures must not fail the aggregation — without the hint
       * the builder falls back to the raw table, which is always correct.
       */
      logger.debug("Service entity key lookup failed");
      logger.debug(err);
      return [];
    }
  }

  private evictExpiredServiceEntityKeyCacheEntries(): void {
    if (
      this.serviceEntityKeysCache.size < SERVICE_ENTITY_KEYS_CACHE_MAX_ENTRIES
    ) {
      return;
    }
    const now: number = Date.now();
    for (const [key, entry] of this.serviceEntityKeysCache) {
      if (entry.expiresAt <= now) {
        this.serviceEntityKeysCache.delete(key);
      }
    }
    // Mirrors evictExpiredPointTypeCacheEntries: never clear() wholesale.
    while (
      this.serviceEntityKeysCache.size >= SERVICE_ENTITY_KEYS_CACHE_MAX_ENTRIES
    ) {
      const oldestKey: string | undefined =
        this.serviceEntityKeysCache.oldestKey();
      if (oldestKey === undefined) {
        break;
      }
      this.serviceEntityKeysCache.delete(oldestKey);
    }
  }

  private async resolveMetricPointType(
    aggregateBy: AggregateBy<Metric>,
  ): Promise<string | null> {
    const target: {
      projectId: string;
      metricName: string;
      cacheKey: string;
    } | null = this.getMetricPointTypeTarget(aggregateBy);

    if (!target) {
      return this.resolveMultiMetricPointType(aggregateBy);
    }

    const { projectId, metricName, cacheKey } = target;

    const cached: { pointType: string | null; expiresAt: number } | undefined =
      this.metricPointTypeCache.get(cacheKey);
    if (cached && cached.expiresAt > Date.now()) {
      return cached.pointType;
    }

    /*
     * Coalesce concurrent misses: a dashboard refresh fires many
     * aggregates for the same metric at once; without this every one
     * of them would issue the same lookup before any could populate
     * the cache.
     */
    const inFlight: Promise<string | null> | undefined =
      this.inFlightPointTypeLookups.get(cacheKey);
    if (inFlight) {
      return inFlight;
    }

    const lookup: Promise<string | null> = this.lookupMetricPointType(
      aggregateBy,
      projectId,
      metricName,
    )
      .then((pointType: string | null) => {
        this.evictExpiredPointTypeCacheEntries();
        this.metricPointTypeCache.set(cacheKey, {
          pointType,
          expiresAt: Date.now() + POINT_TYPE_CACHE_TTL_MS,
        });
        return pointType;
      })
      .finally(() => {
        this.inFlightPointTypeLookups.delete(cacheKey);
      });

    this.inFlightPointTypeLookups.set(cacheKey, lookup);
    return lookup;
  }

  /*
   * Multi-metric point-type check for `name: new Includes([...])` queries
   * (such as batched sparkline reads): if ANY requested metric is a
   * distribution metric (Histogram/ExponentialHistogram/Summary), return
   * that point type so MV routing declines and the raw count-weighted
   * builder runs instead. Uses the shared per-metric point-type cache and
   * fetches misses in a single GROUP BY query.
   */
  private async resolveMultiMetricPointType(
    aggregateBy: AggregateBy<Metric>,
  ): Promise<string | null> {
    const queryRecord: Record<string, unknown> =
      (aggregateBy.query as unknown as Record<string, unknown>) || {};
    const metricNames: Array<string> | null =
      this.extractStringValuesFromEqualityOrIncludes(queryRecord["name"]);
    if (!metricNames || metricNames.length <= 1 || metricNames.length > 200) {
      return null;
    }

    const projectIdValue: unknown = queryRecord["projectId"];
    let projectId: string = "";
    if (projectIdValue instanceof ObjectID) {
      projectId = projectIdValue.toString();
    } else if (typeof projectIdValue === "string") {
      projectId = projectIdValue;
    }
    if (!projectId) {
      return null;
    }

    const now: number = Date.now();
    const missingNames: Array<string> = [];
    for (const metricName of metricNames) {
      const cacheKey: string = `${projectId}|${metricName}`;
      const cached:
        | { pointType: string | null; expiresAt: number }
        | undefined = this.metricPointTypeCache.get(cacheKey);
      if (cached && cached.expiresAt > now) {
        if (isDistributionPointType(cached.pointType)) {
          return cached.pointType;
        }
      } else {
        missingNames.push(metricName);
      }
    }

    if (missingNames.length === 0) {
      return null;
    }

    try {
      if (!this.database) {
        this.useDefaultDatabase();
      }
      const databaseName: string =
        this.database.getDatasourceOptions().database!;

      const statement: Statement = SQL`SELECT name, any(metricPointType) AS resolvedMetricPointType FROM `;
      statement.append(`${databaseName}.${this.model.tableName}`);
      statement.append(
        SQL` WHERE projectId = ${{
          value: projectId,
          type: TableColumnType.ObjectID,
        }} AND name IN ${{
          value: missingNames,
          type: TableColumnType.ArrayText,
        }} AND isNotNull(metricPointType)`,
      );

      if (aggregateBy.startTimestamp && aggregateBy.endTimestamp) {
        statement.append(
          ` AND time >= toDateTime('${this.formatDateTime(
            aggregateBy.startTimestamp,
          )}') AND time <= toDateTime('${this.formatDateTime(
            aggregateBy.endTimestamp,
          )}')`,
        );
      }

      statement.append(` GROUP BY name`);

      const dbResult: ResultSet<"JSON"> = await this.executeQuery(statement);
      const responseJSON: ResponseJSON<JSONObject> =
        await dbResult.json<JSONObject>();
      const foundByName: Map<string, string | null> = new Map();
      for (const row of responseJSON.data || []) {
        const name: unknown = row["name"];
        const pt: unknown = row["resolvedMetricPointType"];
        if (typeof name === "string") {
          foundByName.set(name, typeof pt === "string" ? pt : null);
        }
      }

      let distributionFound: string | null = null;
      const expiresAt: number = Date.now() + POINT_TYPE_CACHE_TTL_MS;
      for (const metricName of missingNames) {
        const pt: string | null = foundByName.get(metricName) ?? null;
        this.evictExpiredPointTypeCacheEntries();
        this.metricPointTypeCache.set(`${projectId}|${metricName}`, {
          pointType: pt,
          expiresAt,
        });
        if (!distributionFound && isDistributionPointType(pt)) {
          distributionFound = pt;
        }
      }

      return distributionFound;
    } catch (err) {
      logger.debug("Batch metric point type lookup failed");
      logger.debug(err);
      return null;
    }
  }

  private async lookupMetricPointType(
    aggregateBy: AggregateBy<Metric>,
    projectId: string,
    metricName: string,
  ): Promise<string | null> {
    try {
      if (!this.database) {
        this.useDefaultDatabase();
      }
      const databaseName: string =
        this.database.getDatasourceOptions().database!;

      const statement: Statement = SQL`SELECT metricPointType FROM `;
      statement.append(`${databaseName}.${this.model.tableName}`);
      statement.append(
        SQL` WHERE projectId = ${{
          value: projectId,
          type: TableColumnType.ObjectID,
        }} AND name = ${{
          value: metricName,
          type: TableColumnType.Text,
        }} AND isNotNull(metricPointType)`,
      );

      /*
       * Bound the lookup to the aggregation's own window so ClickHouse
       * can prune daily partitions (the table partitions on
       * toYYYYMMDD(time)); without this the LIMIT 1 seek could touch
       * every partition in retention for a metric with all-null point
       * types. The point type is stable per metric name, so any window
       * that has data answers correctly.
       */
      if (aggregateBy.startTimestamp && aggregateBy.endTimestamp) {
        statement.append(
          ` AND time >= toDateTime('${this.formatDateTime(
            aggregateBy.startTimestamp,
          )}') AND time <= toDateTime('${this.formatDateTime(
            aggregateBy.endTimestamp,
          )}')`,
        );
      }

      statement.append(SQL` LIMIT 1`);

      const dbResult: ResultSet<"JSON"> = await this.executeQuery(statement);
      const responseJSON: ResponseJSON<JSONObject> =
        await dbResult.json<JSONObject>();
      const row: JSONObject | undefined = (responseJSON.data || [])[0];
      const rawPointType: unknown = row ? row["metricPointType"] : undefined;
      return typeof rawPointType === "string" ? rawPointType : null;
    } catch (err) {
      /*
       * Lookup failures must not fail the aggregation — fall back to
       * the (possibly MV-served) scalar path, which is today's
       * behavior for unknown point types.
       */
      logger.debug("Metric point type lookup failed");
      logger.debug(err);
      return null;
    }
  }

  private evictExpiredPointTypeCacheEntries(): void {
    if (this.metricPointTypeCache.size < POINT_TYPE_CACHE_MAX_ENTRIES) {
      return;
    }
    const now: number = Date.now();
    for (const [key, entry] of this.metricPointTypeCache) {
      if (entry.expiresAt <= now) {
        this.metricPointTypeCache.delete(key);
      }
    }
    /*
     * Still full after dropping expired entries: evict oldest-inserted
     * until under the cap (Map preserves insertion order). Never
     * clear() — that would stampede every active dashboard into
     * re-issuing its lookup at once.
     */
    while (this.metricPointTypeCache.size >= POINT_TYPE_CACHE_MAX_ENTRIES) {
      const oldestKey: string | undefined =
        this.metricPointTypeCache.oldestKey();
      if (oldestKey === undefined) {
        break;
      }
      this.metricPointTypeCache.delete(oldestKey);
    }
  }

  /*
   * A percentile of `value` over one metric named `<family>_bucket`: a
   * classic histogram's buckets, if the metric is a sum or a gauge.
   */
  private mayBeClassicHistogramBucketAggregate(
    aggregateBy: AggregateBy<Metric>,
  ): boolean {
    if (
      !isPercentileAggregation(aggregateBy.aggregationType) ||
      aggregateBy.aggregateColumnName.toString() !== "value"
    ) {
      return false;
    }

    const metricName: string | null = this.getExactMetricNameFromQuery(
      aggregateBy.query,
    );

    return Boolean(metricName && isClassicHistogramBucketName(metricName));
  }

  /*
   * Whether a percentile reads a classic histogram from its `_bucket`
   * series: a candidate (above) whose metric's point type, cached by
   * aggregateBy, is a sum's or a gauge's - never a histogram that only
   * happens to be named `_bucket`, whose own buckets the fanout reads.
   */
  private isClassicHistogramBucketAggregate(
    aggregateBy: AggregateBy<Metric>,
  ): boolean {
    if (!this.mayBeClassicHistogramBucketAggregate(aggregateBy)) {
      return false;
    }

    const target: {
      projectId: string;
      metricName: string;
      cacheKey: string;
    } | null = this.getMetricPointTypeTarget(aggregateBy);

    if (!target) {
      return false;
    }

    const cached: { pointType: string | null; expiresAt: number } | undefined =
      this.metricPointTypeCache.get(target.cacheKey);

    return Boolean(
      cached &&
        cached.expiresAt > Date.now() &&
        (cached.pointType === "Sum" || cached.pointType === "Gauge"),
    );
  }

  /*
   * The project and the one metric a query names, and their point type
   * cache key (`<projectId>|<metric name>`); null when it names no one
   * metric of one project.
   */
  private getMetricPointTypeTarget(aggregateBy: AggregateBy<Metric>): {
    projectId: string;
    metricName: string;
    cacheKey: string;
  } | null {
    const metricName: string | null = this.getExactMetricNameFromQuery(
      aggregateBy.query,
    );

    if (!metricName) {
      return null;
    }

    const queryRecord: Record<string, unknown> =
      (aggregateBy.query as unknown as Record<string, unknown>) || {};
    const projectIdValue: unknown = queryRecord["projectId"];
    let projectId: string = "";

    if (projectIdValue instanceof ObjectID) {
      projectId = projectIdValue.toString();
    } else if (typeof projectIdValue === "string") {
      projectId = projectIdValue;
    }

    if (!projectId) {
      return null;
    }

    return {
      projectId: projectId,
      metricName: metricName,
      cacheKey: `${projectId}|${metricName}`,
    };
  }

  private isDistributionMetricAggregate(
    aggregateBy: AggregateBy<Metric>,
  ): boolean {
    const pointType: string | null | undefined =
      this.pointTypeHintByAggregate.get(aggregateBy);
    return isDistributionPointType(pointType);
  }

  /**
   * Validated, deduplicated attribute keys to group the aggregation by.
   * Keys are bound as query parameters wherever they reach SQL, so this
   * is shape validation (not injection defense): drop non-strings and
   * empties, cap key length and count.
   */
  private getSanitizedGroupByAttributeKeys(
    aggregateBy: AggregateBy<Metric>,
  ): Array<string> {
    return this.sanitizeGroupByAttributeKeys(aggregateBy.groupByAttributeKeys);
  }

  private sanitizeGroupByAttributeKeys(
    rawKeys: Array<string> | undefined,
  ): Array<string> {
    const keys: Array<string> = [];
    for (const rawKey of rawKeys || []) {
      if (typeof rawKey !== "string") {
        continue;
      }
      const key: string = rawKey.trim();
      if (
        !key ||
        key.length > MAX_GROUP_BY_ATTRIBUTE_KEY_LENGTH ||
        keys.includes(key)
      ) {
        continue;
      }
      keys.push(key);
    }

    if (keys.length > MAX_GROUP_BY_ATTRIBUTE_KEYS) {
      throw new BadDataException(
        `A maximum of ${MAX_GROUP_BY_ATTRIBUTE_KEYS} group-by attribute keys is supported.`,
      );
    }

    return keys;
  }

  /**
   * A grouped read whose rows carry each series' context
   * (includeSampleAttributes): the buckets as any grouped read returns
   * them - the grouped keys alone on each - and, beside it, a whole-window
   * read (Total) of one row per series whose map is its newest
   * datapoint's, the grouped keys laid over it. Every row of a series then
   * takes that one map, so a read of fifty thousand buckets carries a map
   * a series, never a map a bucket: a series' context is the same in every
   * bucket, and a bucket's map would make the read ten times the size.
   * The two reads run side by side; a series the whole-window read did not
   * return (past its limit) keeps the grouped keys alone.
   */
  private async aggregateByWithSeriesSamples(
    aggregateBy: AggregateBy<Metric>,
  ): Promise<AggregatedResult> {
    const attributeKeys: Array<string> =
      this.getSanitizedGroupByAttributeKeys(aggregateBy);
    const columnKeys: Array<string> = Object.keys(
      aggregateBy.groupBy || {},
    ).filter((key: string): boolean => {
      return key !== "attributes" && Boolean(this.model.getTableColumn(key));
    });

    // Which series a row is of: its grouped keys' values, then its columns'.
    const seriesKeyOf: (row: AggregatedModel) => string = (
      row: AggregatedModel,
    ): string => {
      const attributes: JSONObject = (row["attributes"] as JSONObject) || {};

      return JSON.stringify([
        ...attributeKeys.map((key: string): string => {
          // The row's own value: a grouped key may be named constructor.
          const value: unknown = readOwnValue(attributes, key);
          return value === undefined || value === null ? "" : String(value);
        }),
        ...columnKeys.map((key: string): string => {
          const value: unknown = row[key];
          return value === undefined || value === null ? "" : String(value);
        }),
      ]);
    };

    const [buckets, samples]: [AggregatedResult, AggregatedResult] =
      await Promise.all([
        super.aggregateBy({
          ...aggregateBy,
          includeSampleAttributes: false,
        }),
        super.aggregateBy({
          ...aggregateBy,
          // The value is not read: the cheapest fold of the window.
          aggregationType: AggregationType.Count,
          aggregationInterval: AggregationInterval.Total,
          includeSampleAttributes: true,
          sort: undefined,
          skip: 0,
        }),
      ]);

    const sampleBySeries: Map<string, JSONObject> = new Map();

    for (const row of samples.data) {
      const attributes: unknown = row["attributes"];

      if (attributes && typeof attributes === "object") {
        sampleBySeries.set(seriesKeyOf(row), attributes as JSONObject);
      }
    }

    for (const row of buckets.data) {
      const sample: JSONObject | undefined = sampleBySeries.get(
        seriesKeyOf(row),
      );

      if (sample) {
        row["attributes"] = sample as AggregatedModel[string];
      }
    }

    return buckets;
  }

  /**
   * When each series of a query got its data: one row per series - per
   * value of the grouped attribute keys, as the grouped read groups them -
   * or one row for an ungrouped query, over the query's window (its `time`).
   * A metric row's `createdAt` is the second OneUptime's ingest wrote it, its
   * `time` the moment its source says it measured; from them each row says
   * the series' newest and oldest arrival, how many distinct minutes
   * something of it arrived in, and when its newest data point (by `time`)
   * arrived and what time it carries. MetricSeriesArrivalUtil turns that into
   * a MetricSeriesArrival: how long nothing new has arrived, how late the
   * data arrives, and how often.
   *
   * The metric monitor worker reads this when a query's data looks behind
   * (an "All Values" criteria or a forecast must tell a series that is late
   * from one that stopped), and only then: it reads the window's rows, as
   * the grouped read does. The raw table always, never a rollup: the rollups
   * keep no createdAt. Its own statement, so nothing a chart reads changes.
   * Fails loud on a timeout, as the monitor's other reads do.
   */
  public async readSeriesArrivals(input: {
    query: Query<Metric>;
    groupByAttributeKeys?: Array<string> | undefined;
    limit: number;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<MetricSeriesArrivalRow>> {
    const attributeGroupKeys: Array<string> = this.sanitizeGroupByAttributeKeys(
      input.groupByAttributeKeys,
    );

    const permitted: CheckReadPermissionType<Metric> =
      await ModelPermission.checkReadPermission(
        this.modelType,
        input.query,
        {
          createdAt: true,
          time: true,
          ...(attributeGroupKeys.length > 0 ? { attributes: true } : {}),
        },
        input.props,
      );

    const statement: Statement = this.toSeriesArrivalsStatement({
      query: this.withRawEntityKeyPrune(permitted.query),
      attributeGroupKeys: attributeGroupKeys,
      limit: input.limit,
    });

    const dbResult: ResultSet<"JSON"> = await this.executeQuery(statement);
    const responseJSON: ResponseJSON<JSONObject> =
      await dbResult.json<JSONObject>();

    const rows: Array<MetricSeriesArrivalRow> = [];

    for (const item of responseJSON.data || []) {
      const attributes: unknown = item["attributes"];

      rows.push({
        attributes:
          attributes && typeof attributes === "object"
            ? (attributes as JSONObject)
            : {},
        aggregates: {
          newestArrivalMs: Number(item["__arrival_newest"]) * 1000,
          oldestArrivalMs: Number(item["__arrival_oldest"]) * 1000,
          arrivalMinuteCount: Number(item["__arrival_minutes"]),
          newestPointArrivalMs: Number(item["__arrival_newest_point"]) * 1000,
          newestPointTimeMs: Number(item["__arrival_newest_point_time"]),
        },
      });
    }

    return rows;
  }

  /*
   * The statement readSeriesArrivals runs: the window's rows, their
   * createdAt and time - and the grouped keys' values, extracted one level
   * down (`__attr_grp_<i>`) so the `map(...) AS attributes` above them never
   * shadows the real column the WHERE reads - folded per series. Every
   * value is bound as a parameter.
   */
  public toSeriesArrivalsStatement(input: {
    query: Query<Metric>;
    attributeGroupKeys: Array<string>;
    limit: number;
  }): Statement {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;

    const whereStatement: Statement = this.statementGenerator.toWhereStatement(
      input.query,
    );

    const statement: Statement = SQL``;

    statement.append(
      `SELECT toUnixTimestamp(max(createdAt)) AS __arrival_newest, toUnixTimestamp(min(createdAt)) AS __arrival_oldest, uniq(toStartOfMinute(createdAt)) AS __arrival_minutes, toUnixTimestamp(argMax(createdAt, time)) AS __arrival_newest_point, toUnixTimestamp64Milli(max(time)) AS __arrival_newest_point_time`,
    );
    this.appendAttributeGroupMapColumn(statement, input.attributeGroupKeys);

    statement.append(SQL` FROM (`);
    statement.append(`SELECT createdAt, time`);
    this.appendAttributeGroupExtractionColumns(
      statement,
      input.attributeGroupKeys,
    );
    statement.append(
      ` FROM ${databaseName}.${this.model.tableName} WHERE TRUE `,
    );
    statement.append(whereStatement);
    statement.append(this.getReadFilter());
    statement.append(SQL`) `);

    if (input.attributeGroupKeys.length > 0) {
      statement.append(SQL` GROUP BY `).append(
        input.attributeGroupKeys
          .map((_key: string, index: number): string => {
            return `__attr_grp_${index}`;
          })
          .join(", "),
      );
    } else {
      // An empty window would otherwise read one row of zeros.
      statement.append(SQL` HAVING count() > 0`);
    }

    statement.append(
      SQL` LIMIT ${{
        value: Number(input.limit),
        type: TableColumnType.Number,
      }}`,
    );

    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: 45,
        timeoutOverflowMode: "throw",
        additionalSettings: {
          optimize_move_to_prewhere: 1,
          max_threads: 4,
        },
      }),
    );

    return statement;
  }

  /**
   * Whether a grouped read's rows carry the attributes of a datapoint of
   * their bucket besides the grouped keys (AggregateBy's
   * includeSampleAttributes): only when grouped by attribute keys. Only
   * the whole-window read of aggregateByWithSeriesSamples asks for it, a
   * row a series.
   */
  private wantsSampleAttributes(
    aggregateBy: AggregateBy<Metric>,
    attributeGroupKeys: Array<string>,
  ): boolean {
    return (
      aggregateBy.includeSampleAttributes === true &&
      attributeGroupKeys.length > 0
    );
  }

  /**
   * Appends `, attributes[{key}] AS __attr_grp_<i>` for every group-by
   * attribute key. Used in the (inner) SELECT so the outer/main query
   * can group on and re-project the extracted values.
   *
   * With sample attributes, the row's whole map and its time ride along
   * too (`__sample_attrs`, `__sample_time`), under names of their own so
   * the outer `... AS attributes` can never shadow the real column.
   */
  private appendAttributeGroupExtractionColumns(
    statement: Statement,
    attributeGroupKeys: Array<string>,
    sample?: { timestampColumn: string } | undefined,
  ): void {
    attributeGroupKeys.forEach((key: string, index: number) => {
      statement.append(`, `);
      statement.append(
        SQL`attributes[${{ value: key, type: TableColumnType.Text }}]`,
      );
      statement.append(` AS __attr_grp_${index}`);
    });

    if (sample && attributeGroupKeys.length > 0) {
      statement.append(
        `, attributes AS __sample_attrs, ${sample.timestampColumn} AS __sample_time`,
      );
    }
  }

  /**
   * Appends `, map({key0}, __attr_grp_0, ...) AS attributes` so grouped
   * rows return exactly the selected keys as an attributes map — the
   * same shape series splitters already read (`row.attributes[key]`).
   *
   * With sample attributes, the map is the newest datapoint of the
   * bucket's whole map with the grouped keys laid over it:
   * `mapUpdate(argMax(__sample_attrs, __sample_time), map(...))`. The
   * grouped keys keep their grouped values ('' where a row lacks one),
   * so a series' labels and fingerprint are the same either way.
   */
  private appendAttributeGroupMapColumn(
    statement: Statement,
    attributeGroupKeys: Array<string>,
    withSampleAttributes?: boolean | undefined,
  ): void {
    if (attributeGroupKeys.length === 0) {
      return;
    }
    statement.append(
      withSampleAttributes
        ? `, mapUpdate(argMax(__sample_attrs, __sample_time), map(`
        : `, map(`,
    );
    attributeGroupKeys.forEach((key: string, index: number) => {
      if (index > 0) {
        statement.append(`, `);
      }
      statement.append(SQL`${{ value: key, type: TableColumnType.Text }}`);
      statement.append(`, __attr_grp_${index}`);
    });
    statement.append(
      withSampleAttributes ? `)) AS attributes` : `) AS attributes`,
    );
  }

  /**
   * Validated Top-K spec, or null when the caller did not request one.
   * `count` is parameter-bound where it reaches SQL and `rankBy` only
   * ever selects between two hardcoded aggregate names, so this is
   * shape validation (like getSanitizedGroupByAttributeKeys), not
   * injection defense.
   */
  private getSanitizedTopK(
    aggregateBy: AggregateBy<Metric>,
  ): { count: number; rankBy: "max" | "avg" } | null {
    const topK: AggregateBy<Metric>["topK"] = aggregateBy.topK;
    if (!topK) {
      return null;
    }
    const count: number = Math.floor(Number(topK.count));
    if (!Number.isFinite(count) || count < 1 || count > LIMIT_PER_PROJECT) {
      throw new BadDataException(
        `A top series read keeps 1 to ${LIMIT_PER_PROJECT} series. Set topK.count to a whole number in that range.`,
      );
    }
    if (topK.rankBy !== "max" && topK.rankBy !== "avg") {
      throw new BadDataException(
        `A top series read ranks the series by their highest or average value. Set topK.rankBy to 'max' or 'avg'.`,
      );
    }
    return { count, rankBy: topK.rankBy };
  }

  /**
   * Appends the raw-table expressions that identify a group — model
   * group-by columns as identifiers, attribute keys as parameter-bound
   * `attributes[...]` lookups — in a FIXED order, so the Top-K
   * IN-restriction tuple, the ranking subquery's SELECT/GROUP BY, and
   * the totalGroups counter always line up element-for-element.
   */
  private appendRawGroupExpressionList(
    statement: Statement,
    groupByKeys: Array<string>,
    attributeGroupKeys: Array<string>,
  ): void {
    let isFirst: boolean = true;
    for (const key of groupByKeys) {
      if (!isFirst) {
        statement.append(`, `);
      }
      statement.append(key);
      isFirst = false;
    }
    for (const key of attributeGroupKeys) {
      if (!isFirst) {
        statement.append(`, `);
      }
      statement.append(
        SQL`attributes[${{ value: key, type: TableColumnType.Text }}]`,
      );
      isFirst = false;
    }
  }

  /**
   * Builds a single-pass Top-K grouped aggregation using nested subqueries
   * and ClickHouse window functions so `MetricItemV3` is scanned ONCE
   * instead of three times (main read + GLOBAL IN ranking subquery +
   * `uniqExact` total-groups subquery).
   *
   * - For `Total` (whole-window, 1 row per group): ranks groups directly
   *   with `count() OVER () AS __total_groups` before `LIMIT {topK.count}`,
   *   then applies the caller's outer `ORDER BY / LIMIT / OFFSET`.
   * - For bucketed intervals: aggregates once per `(bucket, group)` while
   *   tracking whole-window ranking inputs (`max(value)` or exact
   *   `sum / count` for `avg(value)` on scalar reads; `max/avg(__agg_value)`
   *   on percentiles), computes the per-group whole-window score with a
   *   `PARTITION BY <group>` window, assigns a deterministic rank via
   *   `dense_rank() OVER (ORDER BY __group_score DESC NULLS LAST, <group>)`,
   *   computes `max(__group_rank) OVER () AS __total_groups` before trimming,
   *   and filters `WHERE __group_rank <= {topK.count}`.
   *
   * Because there is no `GLOBAL IN`, this avoids double-distributed
   * subqueries on multi-shard clusters and handles Nullable group columns
   * natively without `transform_null_in`.
   */
  private buildSinglePassTopKStatement(data: {
    aggregationColumn: string;
    aggregationTimestampColumn: string;
    resolvedInterval: AggregationInterval;
    bucketByTime: boolean;
    timezone: AggregateBy<Metric>["timezone"];
    valueSelectExpression: string;
    groupByKeys: Array<string>;
    attributeGroupKeys: Array<string>;
    withSampleAttributes: boolean;
    topK: { count: number; rankBy: "max" | "avg" };
    rankFromRawValue: boolean;
    appendFromSource: (statement: Statement) => void;
    sortStatement: Statement;
    limit: number;
    skip: number;
  }): Statement {
    AggregateUtil.readTimezone(data.timezone);

    const attrGroupAliases: Array<string> = data.attributeGroupKeys.map(
      (_key: string, index: number): string => {
        return `__attr_grp_${index}`;
      },
    );
    const groupTerms: Array<string> = [
      ...data.groupByKeys,
      ...attrGroupAliases,
    ];
    const groupListSql: string = groupTerms.join(", ");
    const tieBreakerOrderSql: string = groupTerms
      .map((term: string): string => {
        return `${term} ASC NULLS LAST`;
      })
      .join(", ");

    const hasAttrMap: boolean = data.attributeGroupKeys.length > 0;
    const outputPassThroughCols: Array<string> = [
      ...data.groupByKeys,
      ...(hasAttrMap ? ["attributes"] : []),
    ];
    const passThroughClause: string =
      outputPassThroughCols.length > 0
        ? `, ${outputPassThroughCols.join(", ")}`
        : "";

    const carryGroupCols: Array<string> = [
      ...data.groupByKeys,
      ...attrGroupAliases,
      ...(hasAttrMap ? ["attributes"] : []),
    ];
    const carryGroupClause: string =
      carryGroupCols.length > 0 ? `, ${carryGroupCols.join(", ")}` : "";

    const statement: Statement = SQL``;

    if (!data.bucketByTime) {
      statement.append(
        `SELECT __agg_value AS ${data.aggregationColumn}, __agg_time AS ${data.aggregationTimestampColumn}${passThroughClause}, __total_groups FROM (SELECT ${data.valueSelectExpression} AS __agg_value, min(${data.aggregationTimestampColumn}) AS __agg_time`,
      );
      for (const key of data.groupByKeys) {
        statement.append(`, ${key}`);
      }
      this.appendAttributeGroupMapColumn(
        statement,
        data.attributeGroupKeys,
        data.withSampleAttributes,
      );
      if (data.rankFromRawValue) {
        statement.append(
          `, ${data.topK.rankBy}(${data.aggregationColumn}) AS __group_score`,
        );
      }
      statement.append(`, count() OVER () AS __total_groups`);
      data.appendFromSource(statement);
      statement.append(` GROUP BY ${groupListSql}`);
      statement.append(
        ` ORDER BY ${data.rankFromRawValue ? "__group_score" : "__agg_value"} DESC NULLS LAST, ${tieBreakerOrderSql}`,
      );
      statement.append(
        SQL` LIMIT ${{
          value: data.topK.count,
          type: TableColumnType.Number,
        }}`,
      );
      statement.append(`) ORDER BY `).append(data.sortStatement);
      statement.append(
        SQL` LIMIT ${{
          value: Number(data.limit),
          type: TableColumnType.Number,
        }}`,
      );
      statement.append(
        SQL` OFFSET ${{
          value: Number(data.skip),
          type: TableColumnType.Number,
        }} `,
      );
      return statement;
    }

    const scoreWindowExpr: string = data.rankFromRawValue
      ? data.topK.rankBy === "max"
        ? `max(__rank_val) OVER (PARTITION BY ${groupListSql})`
        : `sum(__rank_sum) OVER (PARTITION BY ${groupListSql}) / nullIf(sum(__rank_cnt) OVER (PARTITION BY ${groupListSql}), 0)`
      : `${data.topK.rankBy}(__agg_value) OVER (PARTITION BY ${groupListSql})`;

    statement.append(
      `SELECT __agg_value AS ${data.aggregationColumn}, __agg_time AS ${data.aggregationTimestampColumn}${passThroughClause}, __total_groups FROM (SELECT __agg_value, __agg_time${passThroughClause}, __group_rank, max(__group_rank) OVER () AS __total_groups FROM (SELECT __agg_value, __agg_time${passThroughClause}, dense_rank() OVER (ORDER BY __group_score DESC NULLS LAST, ${tieBreakerOrderSql}) AS __group_rank FROM (SELECT __agg_value, __agg_time${carryGroupClause}, ${scoreWindowExpr} AS __group_score FROM (SELECT ${data.valueSelectExpression} AS __agg_value, `,
    );
    statement
      .append(
        AggregateUtil.buildBucketTimestampStatement(
          data.resolvedInterval,
          data.aggregationTimestampColumn,
          data.timezone,
        ),
      )
      .append(` AS __agg_time`);

    for (const key of data.groupByKeys) {
      statement.append(`, ${key}`);
    }
    for (const alias of attrGroupAliases) {
      statement.append(`, ${alias}`);
    }
    this.appendAttributeGroupMapColumn(
      statement,
      data.attributeGroupKeys,
      data.withSampleAttributes,
    );
    if (data.rankFromRawValue) {
      if (data.topK.rankBy === "max") {
        statement.append(`, max(${data.aggregationColumn}) AS __rank_val`);
      } else {
        statement.append(
          `, ifNull(sum(toFloat64(${data.aggregationColumn})), 0) AS __rank_sum, count(${data.aggregationColumn}) AS __rank_cnt`,
        );
      }
    }

    data.appendFromSource(statement);
    statement.append(` GROUP BY __agg_time, ${groupListSql}`);
    statement.append(`)))) WHERE __group_rank <= `);
    statement.append(
      SQL`${{
        value: data.topK.count,
        type: TableColumnType.Number,
      }}`,
    );
    statement.append(SQL` ORDER BY `).append(data.sortStatement);
    statement.append(
      SQL` LIMIT ${{
        value: Number(data.limit),
        type: TableColumnType.Number,
      }}`,
    );
    statement.append(
      SQL` OFFSET ${{
        value: Number(data.skip),
        type: TableColumnType.Number,
      }} `,
    );

    return statement;
  }

  /*
   * Cascade deletes from `MetricItemV3` into the aggregating
   * materialized-view target tables.
   *
   * `MetricItemAggMV1m` and `MetricBaselineHourly` are AggregatingMergeTree
   * tables populated by attached MVs that only fire on inserts — a delete
   * from the source table does not roll back the
   * previously-accumulated `sumState`/`countState` rows already in the MV
   * tables. Without a matching DELETE on each MV, dashboard widgets that
   * read from `MetricItemAggMV1m` keep counting and averaging metrics
   * belonging to entities (incidents, alerts) the user has just deleted.
   * See https://github.com/OneUptime/oneuptime/issues/2419.
   *
   * The cascade only runs when the caller scoped the delete by
   * `primaryEntityId`. Global time-based purges (TTL cleanup) are handled
   * by each MV table's own `retentionDate TTL DELETE`, so cascading those
   * would pointlessly scan the whole MV. The per-entity MVs
   * (`MetricItemAggMV1mByHostV2` / `...ByService` / `...ByK8sCluster` /
   * `...ByContainer`) are keyed by their scalar entity-key column rather
   * than `primaryEntityId`, so an entity-scoped delete has nothing to
   * remove there — skip them.
   */
  public override async deleteBy(deleteBy: DeleteBy<Metric>): Promise<void> {
    /*
     * What the caller asked to delete, before the deleter's scope is written
     * onto deleteBy.query: whether the rollups go too is the caller's
     * question (did they name the resources?), not the scope's.
     */
    const requested: Query<Metric> = { ...(deleteBy.query || {}) };

    await super.deleteBy(deleteBy);

    const cascadeQuery: Query<Metric> | null = this.buildMVCascadeQuery({
      requested: requested,
      deleted: deleteBy.query,
    });
    if (!cascadeQuery) {
      return;
    }

    if (!this.database) {
      this.useDefaultDatabase();
    }
    const databaseName: string = this.database.getDatasourceOptions().database!;
    const whereStatement: Statement =
      this.statementGenerator.toWhereStatement(cascadeQuery);

    const cascadeTargets: ReadonlyArray<AnalyticsTableName> = [
      AnalyticsTableName.MetricItemAggMV1m,
      AnalyticsTableName.MetricBaselineHourly,
    ];

    for (const tableName of cascadeTargets) {
      try {
        /*
         * From the rollup's local table, ON CLUSTER, as deleteBy deletes
         * (RowDeletion): a lightweight DELETE, or the mutation where
         * ClickHouse refuses one. The DELETE went to the Distributed table
         * before, which ClickHouse refuses ("DELETE query is not supported
         * for table"), so no rollup row was ever deleted (#12235).
         */
        await RowDeletion.run({
          executor: this,
          statements: RowDeletion.toStatements({
            databaseName: databaseName,
            tableName: tableName,
            where: SQL`TRUE `.append(whereStatement),
          }),
        });
      } catch (err) {
        logger.error(
          `Cascade delete into ${tableName} failed; dashboard widgets reading from this MV may temporarily show stale aggregated values for the deleted entity.`,
        );
        logger.error(err);
      }
    }
  }

  /*
   * The rollup rows to delete with a delete of metrics: only for a delete
   * whose caller NAMED the resources it removes (one id, or a list of ids) -
   * the scope a deleter's permissions add (TelemetryReadScope.applyToQuery)
   * names resources too, but a delete the caller did not aim at resources
   * must not empty the rollups of every resource the deleter may reach. The
   * resources are taken from the delete as it ran (`deleted`), so the
   * rollups go only for the resources whose metrics went.
   */
  private buildMVCascadeQuery(data: {
    requested: Query<Metric>;
    deleted: Query<Metric>;
  }): Query<Metric> | null {
    if (
      !data.requested ||
      typeof data.requested !== "object" ||
      !data.deleted ||
      typeof data.deleted !== "object"
    ) {
      return null;
    }

    const requested: Record<string, unknown> =
      data.requested as unknown as Record<string, unknown>;
    const deleted: Record<string, unknown> = data.deleted as unknown as Record<
      string,
      unknown
    >;

    /*
     * Cascade only when the delete is scoped by primaryEntityId. The MV
     * sort key is (projectId, name, primaryEntityId, bucketTime); without
     * primaryEntityId the DELETE would scan a huge swath of unrelated
     * rows and risk removing data that belongs to other entities sharing
     * the same project.
     */
    if (!this.namesResources(requested["primaryEntityId"])) {
      return null;
    }

    /*
     * Only project the keys the MV target tables actually expose.
     * `time`, `attributes`, `primaryEntityType`, and the metric-payload
     * columns don't exist on the MV schema and would either fail
     * where-statement generation or reference a missing column.
     */
    const allowedKeys: ReadonlyArray<string> = [
      "projectId",
      "name",
      "primaryEntityId",
    ];
    const out: Record<string, unknown> = {};
    for (const key of allowedKeys) {
      const value: unknown = deleted[key];
      if (value !== undefined) {
        out[key] = value;
      }
    }

    return out as unknown as Query<Metric>;
  }

  /*
   * A filter that names resources outright: one id, a list of ids, or an
   * Includes of ids - the shapes the read scope narrows the same way
   * (TelemetryReadScopeUtil.getRequestedIds).
   */
  private namesResources(filter: unknown): boolean {
    return TelemetryReadScopeUtil.getRequestedIds(filter) !== null;
  }

  /**
   * Histogram-aware aggregation override.
   *
   * For non-percentile aggregations (Sum/Avg/Min/Max/Count) we delegate
   * to the base implementation. For percentile aggregations
   * (P50/P75/P90/P95/P99) we build a subquery that fans each metric row out
   * into one or more `(midpoint, weight)` samples — derived from
   * histogram buckets when present — and then runs
   * `quantileExactWeighted` over the fanned-out distribution. This means
   * a P95 of `http.server.request.duration` returns a real
   * bucket-derived 95th percentile of observed values, not the 95th
   * percentile of per-row `sum`s.
   *
   * Per `metricPointType` the fanout is:
   *
   *   Histogram             -> one (midpoint, count) per explicit bucket;
   *                            midpoint = (lower + upper) / 2, with the
   *                            implicit -inf/+inf buckets approximated
   *                            against the nearest bound.
   *   ExponentialHistogram  -> one (geomean, count) per positive bucket;
   *                            base = 2^(2^-scale); bucket index `k` is
   *                            `positiveOffset + i - 1` (1-indexed) and
   *                            we use the geometric midpoint
   *                            base^(k + 0.5). Negative buckets are
   *                            currently ignored (rare in practice and
   *                            would require a separate fanout).
   *   Summary               -> exactly one sample: the value at the
   *                            stored quantile closest to (and >=) the
   *                            target `p`, weighted 1; falls back to the
   *                            highest stored quantile when nothing
   *                            covers `p`.
   *   Sum / Gauge / unknown -> raw `value` weighted 1 (same as the
   *                            generic `quantile(p)(value)` path).
   */
  public override toAggregateStatement(aggregateBy: AggregateBy<Metric>): {
    statement: Statement;
    columns: Array<string>;
  } {
    const mutableMetricStatement: {
      statement: Statement;
      columns: Array<string>;
    } | null = this.tryBuildMutableMetricAggregateStatement(aggregateBy);

    if (mutableMetricStatement) {
      return mutableMetricStatement;
    }

    const attributeGroupKeys: Array<string> =
      this.getSanitizedGroupByAttributeKeys(aggregateBy);

    if (!isPercentileAggregation(aggregateBy.aggregationType)) {
      /*
       * Try the per-entity MVs first — entity detail pages (host, k8s
       * cluster, container, service) are the dominant filtered path and
       * the entity-keyed rollups are the only ones that can serve them.
       * If none applies (no entity filter, or extra attrs/groupBy), fall
       * through to the project/primaryEntityId MV, then to the base
       * table.
       *
       * Distribution metrics (histograms/summaries) must skip the
       * MVs entirely: their states collapse `value`, which for
       * distribution rows is the datapoint SUM — merging those can
       * only ever produce sum-scale results. The base-table builder
       * below weights by the datapoint `count` instead.
       */
      if (
        attributeGroupKeys.length === 0 &&
        !this.isDistributionMetricAggregate(aggregateBy)
      ) {
        const entityMvStatement: {
          statement: Statement;
          columns: Array<string>;
        } | null = this.tryBuildEntityAggregateMVStatement(aggregateBy);
        if (entityMvStatement) {
          return entityMvStatement;
        }
        const mvStatement: {
          statement: Statement;
          columns: Array<string>;
        } | null = this.tryBuildMinuteAggregateMVStatement(aggregateBy);
        if (mvStatement) {
          return mvStatement;
        }
      }

      /*
       * No rollup can serve this aggregation, so it reads the raw table.
       * Narrow that scan to the queried entity before it is compiled.
       */
      this.applyRawEntityKeyPrune(aggregateBy);

      if (
        aggregateBy.aggregateColumnName.toString() === "value" &&
        aggregateBy.aggregationTimestampColumnName.toString() === "time"
      ) {
        return this.buildScalarAggregateStatement(
          aggregateBy,
          attributeGroupKeys,
        );
      }

      return super.toAggregateStatement(aggregateBy);
    }

    /*
     * Percentiles never route to a rollup (the MVs store sum/count/min/max
     * states, not quantile states), so every percentile aggregation reads
     * the raw table and wants the same entity prune.
     */
    this.applyRawEntityKeyPrune(aggregateBy);

    const percentileLevel: number | null = getPercentileLevel(
      aggregateBy.aggregationType,
    );
    if (percentileLevel === null) {
      return super.toAggregateStatement(aggregateBy);
    }

    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;

    const aggregationColumn: string =
      aggregateBy.aggregateColumnName.toString();
    const aggregationTimestampColumn: string =
      aggregateBy.aggregationTimestampColumnName.toString();
    const resolvedInterval: AggregationInterval =
      AggregateUtil.getAggregationInterval({
        startDate: aggregateBy.startTimestamp!,
        endDate: aggregateBy.endTimestamp!,
        aggregationInterval: aggregateBy.aggregationInterval,
      });
    const bucketByTime: boolean =
      !AggregateUtil.isTotalAggregation(resolvedInterval);

    /*
     * Group-by columns from the caller need to be carried through the
     * inner subquery so the outer GROUP BY can reference them. Only
     * columns that exist on the model are accepted (matches the base
     * generator's safety net). A whole-map `attributes` group-by is
     * dropped when key-scoped grouping is requested — keeping both
     * would fragment the series again and collide with the
     * `map(...) AS attributes` projection.
     */
    const groupByKeys: Array<string> = [];
    if (aggregateBy.groupBy) {
      for (const key of Object.keys(aggregateBy.groupBy)) {
        if (!this.model.getTableColumn(key)) {
          continue;
        }
        if (key === "attributes" && attributeGroupKeys.length > 0) {
          continue;
        }
        groupByKeys.push(key);
      }
    }

    const whereStatement: Statement = this.statementGenerator.toWhereStatement(
      aggregateBy.query,
    );
    const sortStatement: Statement = this.statementGenerator.toSortStatement(
      aggregateBy.sort!,
    );

    /*
     * Per-row fanout. The result of multiIf is `Array(Tuple(Float64,
     * Float64))` — element 1 is the sample midpoint, element 2 is the
     * weight (rounded to UInt64 in the outer SELECT for
     * quantileExactWeighted). Each branch is guarded by a presence
     * check so a row missing its expected payload (e.g. a zero-bucket
     * histogram) silently drops to the scalar fallback rather than
     * exploding.
     */
    const isClassicHistogram: boolean =
      this.isClassicHistogramBucketAggregate(aggregateBy);

    const fanoutExpression: string = isClassicHistogram
      ? getClassicHistogramFanoutExpression()
      : this.getPercentileSampleFanoutExpression(percentileLevel);

    /*
     * Inner subquery: keeps the row's timestamp and any group-by
     * columns, then fans the row into per-sample rows via arrayJoin.
     * We use `__pcl_pair` so the column name doesn't collide with any
     * model column should ClickHouse ever surface it through a tooling
     * layer.
     */
    const innerSelectColumns: Array<string> = [aggregationTimestampColumn];
    for (const key of groupByKeys) {
      if (!innerSelectColumns.includes(key)) {
        innerSelectColumns.push(key);
      }
    }

    const innerSelectClause: string = `${innerSelectColumns.join(", ")}, arrayJoin(${fanoutExpression}) AS __pcl_pair`;

    const percentileSampleAttributes: boolean = this.wantsSampleAttributes(
      aggregateBy,
      attributeGroupKeys,
    );

    const percentileTopK: { count: number; rankBy: "max" | "avg" } | null =
      this.getSanitizedTopK(aggregateBy);
    const percentileApplyTopK: boolean = Boolean(
      percentileTopK &&
        (groupByKeys.length > 0 || attributeGroupKeys.length > 0),
    );

    const appendPercentileFilters: (target: Statement) => void = (
      target: Statement,
    ): void => {
      target.append(whereStatement);
      target.append(this.getReadFilter());
    };

    const appendPercentileFromSource: (target: Statement) => void = (
      target: Statement,
    ): void => {
      target.append(SQL` FROM (`);
      target.append(`SELECT ${innerSelectClause}`);
      this.appendAttributeGroupExtractionColumns(
        target,
        attributeGroupKeys,
        percentileSampleAttributes
          ? { timestampColumn: aggregationTimestampColumn }
          : undefined,
      );

      if (isClassicHistogram) {
        // Each series' scrape as one histogram (ClassicHistogramPercentile).
        target.append(` FROM `);
        appendClassicHistogramBucketSource({
          statement: target,
          table: `${databaseName}.${this.model.tableName}`,
          timestampColumn: aggregationTimestampColumn,
          groupByColumns: groupByKeys,
          appendFilters: appendPercentileFilters,
        });
      } else {
        target.append(
          ` FROM ${databaseName}.${this.model.tableName} WHERE TRUE `,
        );
        appendPercentileFilters(target);
      }
      target.append(SQL`) `);
    };

    const quantileSelectExpr: string = `quantileExactWeighted(${percentileLevel})(__pcl_pair.1, toUInt64(greatest(0, round(__pcl_pair.2))))`;

    let statement: Statement;

    if (percentileApplyTopK) {
      statement = this.buildSinglePassTopKStatement({
        aggregationColumn,
        aggregationTimestampColumn,
        resolvedInterval,
        bucketByTime,
        timezone: aggregateBy.timezone,
        valueSelectExpression: quantileSelectExpr,
        groupByKeys,
        attributeGroupKeys,
        withSampleAttributes: percentileSampleAttributes,
        topK: percentileTopK!,
        rankFromRawValue: false,
        appendFromSource: appendPercentileFromSource,
        sortStatement,
        limit: Number(aggregateBy.limit),
        skip: Number(aggregateBy.skip),
      });
    } else {
      statement = SQL``;

      /*
       * Outer SELECT: time bucket + weighted quantile + carry-forward
       * group-by columns. Quantile weight must be UInt for
       * quantileExactWeighted; we round to nearest integer (a count of
       * 0.5 rounds to 0 which drops the sample, but bucket counts are
       * always whole numbers in practice).
       */
      statement
        .append(`SELECT ${quantileSelectExpr} as ${aggregationColumn}, `)
        .append(
          AggregateUtil.buildBucketTimestampSelectStatement(
            resolvedInterval,
            aggregationTimestampColumn,
            aggregateBy.timezone,
          ),
        );

      for (const key of groupByKeys) {
        statement.append(`, ${key}`);
      }

      /*
       * Attribute-key grouping: the inner subquery extracts each selected
       * key into `__attr_grp_<i>`; the outer query groups on those and
       * folds them back into a per-row `attributes` map so the result
       * shape matches what series splitters read. Grouping happens on the
       * individual keys — NOT the whole attributes map, which would
       * fragment the quantile into one near-constant series per unique
       * attribute combination.
       */
      this.appendAttributeGroupMapColumn(
        statement,
        attributeGroupKeys,
        percentileSampleAttributes,
      );

      appendPercentileFromSource(statement);

      /*
       * `Total` collapses the window into one row per group: the timestamp
       * becomes an aggregate (`min(...)`) and drops out of GROUP BY, and
       * when nothing else is grouped the clause is omitted entirely.
       */
      const percentileGroupByTerms: Array<string> = [];
      if (bucketByTime) {
        percentileGroupByTerms.push(aggregationTimestampColumn);
      }
      for (const key of groupByKeys) {
        percentileGroupByTerms.push(key);
      }
      attributeGroupKeys.forEach((_key: string, index: number) => {
        percentileGroupByTerms.push(`__attr_grp_${index}`);
      });
      if (percentileGroupByTerms.length > 0) {
        statement
          .append(SQL` GROUP BY `)
          .append(percentileGroupByTerms.join(", "));
      } else {
        /*
         * Group-less Total: suppress the single phantom row an empty window
         * would otherwise return (min(time) → 1970 epoch). Only reachable
         * under Total — a bucketed query always groups by the time column.
         */
        statement.append(SQL` HAVING count() > 0`);
      }

      statement.append(SQL` ORDER BY `).append(sortStatement);

      statement.append(
        SQL` LIMIT ${{
          value: Number(aggregateBy.limit),
          type: TableColumnType.Number,
        }}`,
      );
      statement.append(
        SQL` OFFSET ${{
          value: Number(aggregateBy.skip),
          type: TableColumnType.Number,
        }} `,
      );
    }

    /*
     * Match the read-path settings the base aggregator now appends (see
     * AnalyticsDatabaseService.toAggregateStatement), including the 45s
     * execution cap and the caller-selected overflow mode. The
     * percentile path bypasses the base method, so we mirror them here
     * to keep cluster behavior consistent across aggregation kinds.
     */
    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: 45,
        timeoutOverflowMode: this.getTimeoutOverflowMode(aggregateBy),
        additionalSettings: {
          optimize_aggregation_in_order: 1,
          optimize_move_to_prewhere: 1,
          max_threads: 4,
        },
      }),
    );

    const columns: Array<string> = [
      aggregationColumn,
      aggregationTimestampColumn,
      ...groupByKeys,
      ...(attributeGroupKeys.length > 0 ? ["attributes"] : []),
    ];

    logger.debug(`${this.model.tableName} Percentile Aggregate Statement`, {
      tableName: this.model.tableName,
    } as LogAttributes);
    logger.debug(statement, {
      tableName: this.model.tableName,
    } as LogAttributes);

    return { statement, columns };
  }

  /*
   * A row's samples for a percentile at `percentileLevel`, as an array of
   * (value, weight) tuples: an exponential histogram's buckets, a
   * histogram's, a summary's stored quantile nearest the level, or the
   * row's own value. The percentile read above fans a row out into them
   * (arrayJoin); aggregateWindowByAttributes takes them as an array. One
   * expression for both, so the two cannot drift apart.
   */
  private getPercentileSampleFanoutExpression(percentileLevel: number): string {
    return `
      multiIf(
        metricPointType = 'ExponentialHistogram' AND notEmpty(positiveBucketCounts),
          arrayMap(
            i -> tuple(
              pow(
                pow(2.0, pow(2.0, -toFloat64(coalesce(scale, 0)))),
                toFloat64(coalesce(positiveOffset, 0)) + toFloat64(i) - 0.5
              ),
              toFloat64(positiveBucketCounts[i])
            ),
            arrayEnumerate(positiveBucketCounts)
          ),
        metricPointType = 'Histogram' AND notEmpty(bucketCounts),
          arrayMap(
            i -> tuple(
              multiIf(
                length(explicitBounds) = 0,
                  toFloat64(coalesce(value, sum, 0)),
                i = 1,
                  toFloat64(explicitBounds[1]) / 2.0,
                i > length(explicitBounds),
                  toFloat64(explicitBounds[length(explicitBounds)]) * 1.5,
                (toFloat64(explicitBounds[i - 1]) + toFloat64(explicitBounds[i])) / 2.0
              ),
              toFloat64(bucketCounts[i])
            ),
            arrayEnumerate(bucketCounts)
          ),
        metricPointType = 'Summary' AND notEmpty(summaryValues),
          [tuple(
            if(
              arrayFirstIndex(q -> q >= ${percentileLevel}, summaryQuantiles) > 0,
              summaryValues[arrayFirstIndex(q -> q >= ${percentileLevel}, summaryQuantiles)],
              summaryValues[length(summaryValues)]
            ),
            1.0
          )],
        [tuple(toFloat64(coalesce(value, sum, 0)), 1.0)]
      )
    `;
  }

  /*
   * Several aggregations of `value` over one whole window, grouped by
   * attribute keys, in ONE read of the raw table (#12257). Each is what
   * aggregateBy answers for it with AggregationInterval.Total and the same
   * query and keys: the same rows (its read permission, the raw read's
   * entity prune and read filter), the same distribution-aware expression
   * or percentile over each row's samples, the same order (a group's first
   * reading, newest first) and limit. An aggregateBy each read the window
   * once per aggregation - three times for a right-sizing's CPU. Answered as
   * one list of rows per aggregation, in the order asked, a row per group in
   * each, as aggregateBy's rows.
   *
   * The raw table's grouped reads alone: an ungrouped read may be answered
   * by a rollup, a metric the mutable table holds by that table, and a
   * classic histogram's `_bucket` percentile from its buckets - each
   * through aggregateBy, and refused here.
   */
  public async aggregateWindowByAttributes(
    data: MetricWindowAggregateBy,
  ): Promise<Array<Array<AggregatedModel>>> {
    try {
      const keys: Array<string> = this.sanitizeGroupByAttributeKeys(
        data.groupByAttributeKeys,
      );

      if (keys.length === 0) {
        throw new BadDataException(
          "A window's aggregations are read grouped by at least one attribute key.",
        );
      }

      if (data.aggregationTypes.length === 0) {
        throw new BadDataException(
          "A window's read needs at least one aggregation.",
        );
      }

      const allowed: Array<string> = Object.values(AggregationType);

      for (const aggregationType of data.aggregationTypes) {
        if (!allowed.includes(aggregationType)) {
          throw new BadDataException(
            `A window's read cannot make the aggregation "${aggregationType}". Ask for one of these instead: ${allowed.join(", ")}.`,
          );
        }
      }

      const metricName: string | null = this.getExactMetricNameFromQuery(
        data.query,
      );

      if (
        MutableMetricServiceClass.isMutableMetricName(metricName || undefined)
      ) {
        throw new BadDataException(
          `${metricName} is read through aggregateBy: the mutable metric table holds it.`,
        );
      }

      if (
        metricName &&
        isClassicHistogramBucketName(metricName) &&
        data.aggregationTypes.some((aggregationType: AggregationType) => {
          return isPercentileAggregation(aggregationType);
        })
      ) {
        throw new BadDataException(
          `A percentile of ${metricName} is read through aggregateBy: from a classic histogram's buckets.`,
        );
      }

      const sort: Sort<Metric> = {
        time: SortOrder.Descending,
      } as Sort<Metric>;

      // Held to the reader's permission as aggregateBy holds its read (#8839).
      const permitted: CheckReadPermissionType<Metric> =
        await ModelPermission.checkReadPermission(
          this.modelType,
          await this.bindReadQueryOf(data.query, data.props),
          ModelPermission.getSelectWithGroupBy(
            this.modelType,
            { value: true, time: true } as Select<Metric>,
            undefined,
          ),
          data.props,
          undefined,
          sort,
        );

      const statement: Statement = this.toWindowAggregateStatement({
        query: permitted.query,
        aggregationTypes: data.aggregationTypes,
        groupByAttributeKeys: keys,
        sort,
        limit: data.limit,
      });

      const answers: Array<Array<AggregatedModel>> = data.aggregationTypes.map(
        (): Array<AggregatedModel> => {
          return [];
        },
      );

      // A row a group, read as the rows arrive, as a grouped aggregateBy (#10316).
      await this.readRowsAsTheyArrive({
        statement,
        budget: new EventLoopBudget(),
        onRow: (row: JSONObject): void => {
          // A row with no time is left out, as aggregateBy leaves it out.
          if (!row["time"]) {
            return;
          }

          const timestamp: Date = OneUptimeDate.fromString(
            row["time"] as string,
          );

          data.aggregationTypes.forEach(
            (_type: AggregationType, index: number) => {
              const value: unknown = row[`__window_value_${index}`];

              // A 64-bit figure written as text is read as a number, as aggregateBy reads it.
              answers[index]!.push({
                timestamp,
                value: (typeof value === "string"
                  ? Number.parseFloat(value)
                  : value) as number,
                attributes: row["attributes"] as AggregatedModel[string],
              });
            },
          );
        },
      });

      return answers;
    } catch (error) {
      await this.onFindError(error as Exception);
      throw this.getException(error as Exception);
    }
  }

  /*
   * The statement aggregateWindowByAttributes reads: a row a group of the
   * keys' values, each aggregation as `__window_value_<i>`, its first
   * reading's time as `time` and the keys as `attributes`. The raw table is
   * read once. A percentile takes each row's samples as one array (the
   * -Array combinator) where the percentile read fans a row out into a row
   * a sample (arrayJoin) - the same samples, so the same quantile - and so
   * every other aggregation still sees each row once: under arrayJoin a
   * histogram's count would be added once a bucket.
   */
  public toWindowAggregateStatement(data: {
    query: Query<Metric>;
    aggregationTypes: Array<AggregationType>;
    // Sanitized (sanitizeGroupByAttributeKeys), at least one.
    groupByAttributeKeys: Array<string>;
    sort: Sort<Metric>;
    limit: number;
  }): Statement {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;
    const keys: Array<string> = data.groupByAttributeKeys;
    // The raw reads' prune: a restriction on the scan, never on the result.
    const query: Query<Metric> = this.withRawEntityKeyPrune(data.query);
    const whereStatement: Statement = this.statementGenerator.toWhereStatement(
      query,
      { tableAlias: this.model.tableName },
    );
    const sortStatement: Statement = this.statementGenerator.toSortStatement(
      data.sort,
    );

    // The percentile levels asked: a row's samples once a level.
    const levels: Array<number> = [];

    for (const aggregationType of data.aggregationTypes) {
      const level: number | null = getPercentileLevel(aggregationType);

      if (level !== null && !levels.includes(level)) {
        levels.push(level);
      }
    }

    const statement: Statement = SQL``;

    statement.append(`SELECT `);

    data.aggregationTypes.forEach(
      (aggregationType: AggregationType, index: number) => {
        const level: number | null = getPercentileLevel(aggregationType);
        const samples: string = `__pcl_pairs_${levels.indexOf(level as number)}`;
        const expression: string =
          level === null
            ? getDistributionAwareAggregationExpression(
                aggregationType,
                "value",
              )
            : `quantileExactWeightedArray(${level})(arrayMap(__pcl_pair -> __pcl_pair.1, ${samples}), arrayMap(__pcl_pair -> toUInt64(greatest(0, round(__pcl_pair.2))), ${samples}))`;

        statement.append(`${expression} AS __window_value_${index}, `);
      },
    );

    statement.append(
      AggregateUtil.buildBucketTimestampSelectStatement(
        AggregationInterval.Total,
        "time",
      ),
    );
    this.appendAttributeGroupMapColumn(statement, keys);

    statement.append(SQL` FROM (`);
    statement.append(`SELECT time, value, sum, count, min, max`);
    levels.forEach((level: number, index: number) => {
      statement.append(
        `, ${this.getPercentileSampleFanoutExpression(level)} AS __pcl_pairs_${index}`,
      );
    });
    this.appendAttributeGroupExtractionColumns(statement, keys);
    statement.append(
      ` FROM ${databaseName}.${this.model.tableName} WHERE TRUE `,
    );
    statement.append(whereStatement);
    statement.append(this.getReadFilter());
    statement.append(SQL`) `);

    statement.append(SQL` GROUP BY `).append(
      keys
        .map((_key: string, index: number): string => {
          return `__attr_grp_${index}`;
        })
        .join(", "),
    );
    statement.append(SQL` ORDER BY `).append(sortStatement);
    statement.append(
      SQL` LIMIT ${{
        value: Number(data.limit),
        type: TableColumnType.Number,
      }}`,
    );
    statement.append(
      SQL` OFFSET ${{
        value: 0,
        type: TableColumnType.Number,
      }} `,
    );

    // The settings and time limit of aggregateBy's raw reads.
    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: 45,
        timeoutOverflowMode: "throw",
        additionalSettings: {
          optimize_aggregation_in_order: 1,
          optimize_move_to_prewhere: 1,
          max_threads: 4,
        },
      }),
    );

    return statement;
  }

  /**
   * Base-table statement for non-percentile aggregations over `value`,
   * used whenever the MV fast paths don't apply (attribute filters,
   * group-by, or a distribution metric). Compared to the generic
   * statement in AnalyticsDatabaseService this adds:
   *
   *   - distribution-aware aggregation expressions (see
   *     getDistributionAwareAggregationExpression), and
   *   - grouping by individual attribute keys via
   *     `attributes['<key>']` (aliased and re-projected as a compact
   *     `attributes` map), which GroupBy<Metric> cannot express since
   *     it only references whole model columns.
   *
   * Model-column group-bys (including the legacy whole-map
   * `groupBy: { attributes: true }` used by the infra pages) are
   * carried through unchanged, appended as raw identifiers exactly
   * like the percentile path does.
   */
  private buildScalarAggregateStatement(
    aggregateBy: AggregateBy<Metric>,
    attributeGroupKeys: Array<string>,
  ): { statement: Statement; columns: Array<string> } {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;

    const aggregationColumn: string =
      aggregateBy.aggregateColumnName.toString();
    const aggregationTimestampColumn: string =
      aggregateBy.aggregationTimestampColumnName.toString();
    const resolvedInterval: AggregationInterval =
      AggregateUtil.getAggregationInterval({
        startDate: aggregateBy.startTimestamp!,
        endDate: aggregateBy.endTimestamp!,
        aggregationInterval: aggregateBy.aggregationInterval,
      });
    const bucketByTime: boolean =
      !AggregateUtil.isTotalAggregation(resolvedInterval);

    const groupByKeys: Array<string> = [];
    if (aggregateBy.groupBy) {
      for (const key of Object.keys(aggregateBy.groupBy)) {
        if (!this.model.getTableColumn(key)) {
          continue;
        }
        /*
         * Key-scoped grouping supersedes a whole-map `attributes`
         * group-by: keeping both would fragment the series again AND
         * collide with the `map(...) AS attributes` projection below.
         */
        if (key === "attributes" && attributeGroupKeys.length > 0) {
          continue;
        }
        groupByKeys.push(key);
      }
    }

    /*
     * The SELECT below aliases aggregates to real column names
     * (`<agg> as value`, `min(time) as time` under Total). In the
     * non-subquery form the WHERE sits at the same level, so its column
     * references must be table-qualified or ClickHouse resolves them to
     * those aliases (ILLEGAL_AGGREGATION under Total). Both forms read
     * FROM this model's table, so the table name is a valid qualifier
     * in either.
     */
    const whereStatement: Statement = this.statementGenerator.toWhereStatement(
      aggregateBy.query,
      { tableAlias: this.model.tableName },
    );
    const sortStatement: Statement = this.statementGenerator.toSortStatement(
      aggregateBy.sort!,
    );

    const aggregationExpression: string =
      getDistributionAwareAggregationExpression(
        aggregateBy.aggregationType,
        aggregationColumn,
      );

    const scalarTopK: { count: number; rankBy: "max" | "avg" } | null =
      this.getSanitizedTopK(aggregateBy);
    const scalarApplyTopK: boolean = Boolean(
      scalarTopK && (groupByKeys.length > 0 || attributeGroupKeys.length > 0),
    );
    const scalarSampleAttributes: boolean = this.wantsSampleAttributes(
      aggregateBy,
      attributeGroupKeys,
    );

    const appendScalarFromSource: (target: Statement) => void = (
      target: Statement,
    ): void => {
      if (attributeGroupKeys.length > 0) {
        /*
         * Subquery form: extract the selected keys into `__attr_grp_<i>`
         * one level down so the outer `map(...) AS attributes` alias can
         * never shadow (or cycle with) the real `attributes` column the
         * extraction and WHERE filters read. Mirrors the percentile path.
         */
        const innerColumns: Array<string> = [
          aggregationTimestampColumn,
          "value",
          "sum",
          "count",
          "min",
          "max",
        ];
        for (const key of groupByKeys) {
          if (!innerColumns.includes(key)) {
            innerColumns.push(key);
          }
        }

        target.append(SQL` FROM (`);
        target.append(`SELECT ${innerColumns.join(", ")}`);
        this.appendAttributeGroupExtractionColumns(
          target,
          attributeGroupKeys,
          scalarSampleAttributes
            ? { timestampColumn: aggregationTimestampColumn }
            : undefined,
        );
        target.append(
          ` FROM ${databaseName}.${this.model.tableName} WHERE TRUE `,
        );
        target.append(whereStatement);
        target.append(this.getReadFilter());
        target.append(SQL`) `);
      } else {
        target.append(
          ` FROM ${databaseName}.${this.model.tableName} WHERE TRUE `,
        );
        target.append(whereStatement);
        target.append(this.getReadFilter());
      }
    };

    let statement: Statement;

    if (scalarApplyTopK) {
      statement = this.buildSinglePassTopKStatement({
        aggregationColumn,
        aggregationTimestampColumn,
        resolvedInterval,
        bucketByTime,
        timezone: aggregateBy.timezone,
        valueSelectExpression: aggregationExpression,
        groupByKeys,
        attributeGroupKeys,
        withSampleAttributes: scalarSampleAttributes,
        topK: scalarTopK!,
        rankFromRawValue: true,
        appendFromSource: appendScalarFromSource,
        sortStatement,
        limit: Number(aggregateBy.limit),
        skip: Number(aggregateBy.skip),
      });
    } else {
      statement = SQL``;

      statement
        .append(`SELECT ${aggregationExpression} as ${aggregationColumn}, `)
        .append(
          AggregateUtil.buildBucketTimestampSelectStatement(
            resolvedInterval,
            aggregationTimestampColumn,
            aggregateBy.timezone,
          ),
        );
      for (const key of groupByKeys) {
        statement.append(`, ${key}`);
      }
      this.appendAttributeGroupMapColumn(
        statement,
        attributeGroupKeys,
        scalarSampleAttributes,
      );

      appendScalarFromSource(statement);

      /*
       * `Total` drops the time bucket from GROUP BY (it becomes an
       * aggregate `min(...)`), leaving one row per group — or a single
       * global row when nothing else is grouped, in which case the GROUP
       * BY clause is omitted entirely.
       */
      const scalarGroupByTerms: Array<string> = [];
      if (bucketByTime) {
        scalarGroupByTerms.push(aggregationTimestampColumn);
      }
      for (const key of groupByKeys) {
        scalarGroupByTerms.push(key);
      }
      attributeGroupKeys.forEach((_key: string, index: number) => {
        scalarGroupByTerms.push(`__attr_grp_${index}`);
      });
      if (scalarGroupByTerms.length > 0) {
        statement.append(SQL` GROUP BY `).append(scalarGroupByTerms.join(", "));
      } else {
        /*
         * Group-less Total: suppress the single phantom row an empty window
         * would otherwise return (min(time) → 1970 epoch). Only reachable
         * under Total — a bucketed query always groups by the time column.
         */
        statement.append(SQL` HAVING count() > 0`);
      }

      statement.append(SQL` ORDER BY `).append(sortStatement);

      statement.append(
        SQL` LIMIT ${{
          value: Number(aggregateBy.limit),
          type: TableColumnType.Number,
        }}`,
      );
      statement.append(
        SQL` OFFSET ${{
          value: Number(aggregateBy.skip),
          type: TableColumnType.Number,
        }} `,
      );
    }

    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: 45,
        timeoutOverflowMode: this.getTimeoutOverflowMode(aggregateBy),
        additionalSettings: {
          optimize_aggregation_in_order: 1,
          optimize_move_to_prewhere: 1,
          max_threads: 4,
        },
      }),
    );

    const columns: Array<string> = [
      aggregationColumn,
      aggregationTimestampColumn,
      ...groupByKeys,
      ...(attributeGroupKeys.length > 0 ? ["attributes"] : []),
    ];

    logger.debug(`${this.model.tableName} Scalar Aggregate Statement`, {
      tableName: this.model.tableName,
    } as LogAttributes);
    logger.debug(statement, {
      tableName: this.model.tableName,
    } as LogAttributes);

    return { statement, columns };
  }

  private tryBuildMutableMetricAggregateStatement(
    aggregateBy: AggregateBy<Metric>,
  ): { statement: Statement; columns: Array<string> } | null {
    const metricName: string | null = this.getExactMetricNameFromQuery(
      aggregateBy.query,
    );

    if (
      !MutableMetricServiceClass.isMutableMetricName(metricName || undefined)
    ) {
      return null;
    }

    if (!this.canRouteAggregateToMutableMetricTable(aggregateBy)) {
      return null;
    }

    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;

    const select: { statement: Statement; columns: Array<string> } =
      this.statementGenerator.toAggregateSelectStatement(aggregateBy);

    const innerWhereStatement: Statement =
      this.statementGenerator.toWhereStatement(
        this.getMutableMetricInnerQuery(aggregateBy.query),
      );
    /*
     * The outer SELECT aliases aggregates to real column names
     * (`<agg> as value`, `min(time) as time` under Total) at the same
     * level as this WHERE, so its column references must be qualified
     * with the dedup subquery's alias — unqualified ones would resolve
     * to those aliases (ILLEGAL_AGGREGATION under Total).
     */
    const outerWhereStatement: Statement =
      this.statementGenerator.toWhereStatement(aggregateBy.query, {
        tableAlias: "mutable_metric_latest",
      });
    const sortStatement: Statement = this.statementGenerator.toSortStatement(
      aggregateBy.sort!,
    );

    /*
     * Server-side Top-K for the (model-column) grouped mutable path.
     * The ranking subquery and totalGroups counter each re-run the
     * dedup subquery (buildMutableMetricDedupSource) — acceptable
     * because the mutable table is small by design (bounded-cardinality
     * business metrics), unlike the raw Metric table.
     */
    const mutableTopK: { count: number; rankBy: "max" | "avg" } | null =
      this.getSanitizedTopK(aggregateBy);
    const mutableGroupByKeys: Array<string> = aggregateBy.groupBy
      ? Object.keys(aggregateBy.groupBy)
      : [];
    const mutableApplyTopK: boolean = Boolean(
      mutableTopK && mutableGroupByKeys.length > 0,
    );

    const statement: Statement = SQL``;

    statement.append(SQL`SELECT `).append(select.statement);

    if (mutableApplyTopK) {
      statement.append(`, (SELECT uniqExact(`);
      this.appendRawGroupExpressionList(statement, mutableGroupByKeys, []);
      statement.append(`)`);
      statement.append(
        this.buildMutableMetricDedupSource(databaseName, aggregateBy),
      );
      statement.append(`) AS __total_groups`);
    }

    statement
      .append(
        SQL`
          FROM (
            SELECT
              projectId,
              name,
              primaryEntityId,
              primaryEntityType,
              metricPointId,
              argMax(metricPointType, version) AS metricPointType,
              argMax(time, version) AS time,
              argMax(timeUnixNano, version) AS timeUnixNano,
              argMax(attributes, version) AS attributes,
              argMax(attributeKeys, version) AS attributeKeys,
              argMax(value, version) AS value,
              argMax(retentionDate, version) AS retentionDate,
              argMax(isDeleted, version) AS isDeleted
            FROM ${databaseName}.${AnalyticsTableName.MutableMetric}
            WHERE TRUE
        `,
      )
      .append(innerWhereStatement)
      .append(
        SQL`
            GROUP BY
              projectId,
              name,
              primaryEntityId,
              primaryEntityType,
              metricPointId
          ) AS mutable_metric_latest
          WHERE isDeleted = false
        `,
      )
      .append(outerWhereStatement)
      .append(SQL` AND retentionDate >= now()`);

    if (mutableApplyTopK) {
      /*
       * Plain (non-GLOBAL) IN is deliberate here, unlike
       * appendTopKGroupRestriction: this predicate sits in the OUTER
       * query whose FROM is the argMax-dedup subquery — the initiator
       * evaluates it, so it is not a double-distributed subquery and
       * multi-shard ClickHouse accepts it as-is.
       */
      statement.append(` AND (`);
      this.appendRawGroupExpressionList(statement, mutableGroupByKeys, []);
      statement.append(`) IN (SELECT `);
      this.appendRawGroupExpressionList(statement, mutableGroupByKeys, []);
      statement.append(
        this.buildMutableMetricDedupSource(databaseName, aggregateBy),
      );
      statement.append(` GROUP BY `);
      this.appendRawGroupExpressionList(statement, mutableGroupByKeys, []);
      statement.append(
        ` ORDER BY ${mutableTopK!.rankBy}(${aggregateBy.aggregateColumnName.toString()}) DESC`,
      );
      statement.append(
        SQL` LIMIT ${{
          value: mutableTopK!.count,
          type: TableColumnType.Number,
        }}`,
      );
      statement.append(`)`);
    }

    /*
     * Mirror the base builder's Total handling: the SELECT above (shared
     * toAggregateSelectStatement) already emits `min(time)` for a `Total`
     * interval, so the time column must NOT appear in GROUP BY — grouping
     * by an aggregate alias is a ClickHouse error. Omit the clause
     * entirely when nothing else is grouped.
     */
    const mutableResolvedInterval: AggregationInterval =
      AggregateUtil.getAggregationInterval({
        startDate: aggregateBy.startTimestamp!,
        endDate: aggregateBy.endTimestamp!,
        aggregationInterval: aggregateBy.aggregationInterval,
      });
    const mutableBucketByTime: boolean = !AggregateUtil.isTotalAggregation(
      mutableResolvedInterval,
    );
    const mutableHasGroupBy: boolean = Boolean(
      aggregateBy.groupBy && Object.keys(aggregateBy.groupBy).length > 0,
    );

    if (mutableBucketByTime) {
      statement
        .append(SQL` GROUP BY `)
        .append(`${aggregateBy.aggregationTimestampColumnName.toString()}`);
      if (mutableHasGroupBy) {
        statement
          .append(SQL` , `)
          .append(
            this.statementGenerator.toGroupByStatement(aggregateBy.groupBy!),
          );
      }
    } else if (mutableHasGroupBy) {
      statement
        .append(SQL` GROUP BY `)
        .append(
          this.statementGenerator.toGroupByStatement(aggregateBy.groupBy!),
        );
    }

    /*
     * Group-less Total: suppress the single phantom row an empty window
     * would otherwise return (min(time) → 1970 epoch). No-op for bucketed
     * or grouped queries.
     */
    if (!mutableBucketByTime && !mutableHasGroupBy) {
      statement.append(SQL` HAVING count() > 0`);
    }

    statement.append(SQL` ORDER BY `).append(sortStatement);

    statement.append(
      SQL` LIMIT ${{
        value: Number(aggregateBy.limit),
        type: TableColumnType.Number,
      }}`,
    );

    statement.append(
      SQL` OFFSET ${{
        value: Number(aggregateBy.skip),
        type: TableColumnType.Number,
      }}`,
    );

    /*
     * transform_null_in=1 only when the Top-K IN restriction is present
     * — see the percentile path's settings comment for the rationale
     * (mutable group-by keys are Nullable model columns too, e.g.
     * primaryEntityType).
     */
    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: 45,
        timeoutOverflowMode: this.getTimeoutOverflowMode(aggregateBy),
        additionalSettings: {
          optimize_move_to_prewhere: 1,
          max_threads: 4,
          ...(mutableApplyTopK ? { transform_null_in: 1 } : {}),
        },
      }),
    );

    logger.debug("Mutable metric aggregate statement", {
      metricName: metricName || "",
    } as LogAttributes);
    logger.debug(statement, {
      metricName: metricName || "",
    } as LogAttributes);

    return {
      statement,
      columns: select.columns,
    };
  }

  /**
   * A fresh `FROM (...) WHERE ...` fragment over the argMax-deduped
   * mutable-metric rows — the same source the main mutable aggregate
   * reads from — for the Top-K ranking subquery and totalGroups
   * counter, which need their own scan of the deduped rows (the
   * versioned raw rows must never be ranked directly, or a metric
   * updated N times would rank by its stalest value).
   */
  private buildMutableMetricDedupSource(
    databaseName: string,
    aggregateBy: AggregateBy<Metric>,
  ): Statement {
    const source: Statement = SQL``;
    source
      .append(
        SQL`
          FROM (
            SELECT
              projectId,
              name,
              primaryEntityId,
              primaryEntityType,
              metricPointId,
              argMax(metricPointType, version) AS metricPointType,
              argMax(time, version) AS time,
              argMax(timeUnixNano, version) AS timeUnixNano,
              argMax(attributes, version) AS attributes,
              argMax(attributeKeys, version) AS attributeKeys,
              argMax(value, version) AS value,
              argMax(retentionDate, version) AS retentionDate,
              argMax(isDeleted, version) AS isDeleted
            FROM ${databaseName}.${AnalyticsTableName.MutableMetric}
            WHERE TRUE
        `,
      )
      .append(
        this.statementGenerator.toWhereStatement(
          this.getMutableMetricInnerQuery(aggregateBy.query),
        ),
      )
      .append(
        SQL`
            GROUP BY
              projectId,
              name,
              primaryEntityId,
              primaryEntityType,
              metricPointId
          )
          WHERE isDeleted = false
        `,
      )
      .append(this.statementGenerator.toWhereStatement(aggregateBy.query))
      .append(SQL` AND retentionDate >= now()`);
    return source;
  }

  private getMutableMetricInnerQuery(query: Query<Metric>): Query<Metric> {
    const queryRecord: Record<string, unknown> = query as unknown as Record<
      string,
      unknown
    >;
    const allowedInnerKeys: Array<string> = [
      "projectId",
      "name",
      "primaryEntityId",
      "primaryEntityType",
    ];
    const innerQuery: Record<string, unknown> = {};

    for (const key of allowedInnerKeys) {
      if (queryRecord[key] !== undefined) {
        innerQuery[key] = queryRecord[key];
      }
    }

    return innerQuery as unknown as Query<Metric>;
  }

  private getExactMetricNameFromQuery(query: Query<Metric>): string | null {
    const queryRecord: Record<string, unknown> = query as unknown as Record<
      string,
      unknown
    >;
    const metricName: unknown = queryRecord["name"];

    if (typeof metricName !== "string") {
      return null;
    }

    return metricName;
  }

  private canRouteAggregateToMutableMetricTable(
    aggregateBy: AggregateBy<Metric>,
  ): boolean {
    if (
      aggregateBy.groupByAttributeKeys &&
      aggregateBy.groupByAttributeKeys.length > 0
    ) {
      return false;
    }

    const supportedColumns: Set<string> = new Set<string>([
      "projectId",
      "name",
      "primaryEntityId",
      "primaryEntityType",
      "metricPointType",
      "time",
      "timeUnixNano",
      "attributes",
      "attributeKeys",
      "value",
      "retentionDate",
    ]);

    const queryRecord: Record<string, unknown> =
      aggregateBy.query as unknown as Record<string, unknown>;

    for (const key of Object.keys(queryRecord)) {
      if (!supportedColumns.has(key)) {
        return false;
      }
    }

    if (
      !supportedColumns.has(aggregateBy.aggregateColumnName.toString()) ||
      !supportedColumns.has(
        aggregateBy.aggregationTimestampColumnName.toString(),
      )
    ) {
      return false;
    }

    if (aggregateBy.groupBy) {
      for (const key of Object.keys(aggregateBy.groupBy)) {
        if (!supportedColumns.has(key)) {
          return false;
        }
      }
    }

    if (aggregateBy.sort) {
      for (const key of Object.keys(aggregateBy.sort)) {
        if (!supportedColumns.has(key)) {
          return false;
        }
      }
    }

    return true;
  }

  /*
   * Materialized-view fast path for scalar aggregations.
   *
   * Returns a statement that reads from MetricItemAggMV1m (the
   * 1-minute pre-aggregate created by
   * AddMetricMinuteAggregateMaterializedView) when:
   *
   *   - The aggregation is Sum/Avg/Min/Max/Count over `value`.
   *   - The dashboard's effective bucket interval is >= 1 minute (the
   *     MV stores 1-minute states; sub-minute requests need raw rows).
   *   - The query carries no per-attribute filter or group-by, since
   *     the MV is keyed by (projectId, name, primaryEntityId, bucketTime)
   *     only — it does not preserve attribute breakdowns.
   *   - The query carries no group-by other than the time bucket.
   *
   * Returns `null` if any condition fails so the caller falls back to
   * the base table. The result row shape (columns: aggregateColumn,
   * timestampColumn) matches the base statement so downstream code
   * needs no changes.
   */
  private tryBuildMinuteAggregateMVStatement(
    aggregateBy: AggregateBy<Metric>,
  ): { statement: Statement; columns: Array<string> } | null {
    /*
     * A check's window is read exactly (MinuteRollupRange): whole from the
     * rollup when its ends are whole minutes, its whole minutes from the
     * rollup and its partial ones from the raw rows when it holds some
     * (#11373), from the raw rows otherwise.
     */
    if (
      !this.canRollupServe(aggregateBy) &&
      !this.getRollupSplit(aggregateBy)
    ) {
      return null;
    }

    const aggType: AggregationType = aggregateBy.aggregationType;
    const supported: ReadonlyArray<AggregationType> = [
      AggregationType.Sum,
      AggregationType.Avg,
      AggregationType.Min,
      AggregationType.Max,
      AggregationType.Count,
    ];
    if (!supported.includes(aggType)) {
      return null;
    }

    if (
      aggregateBy.aggregateColumnName.toString() !== "value" ||
      aggregateBy.aggregationTimestampColumnName.toString() !== "time"
    ) {
      return null;
    }

    const interval: AggregationInterval = AggregateUtil.getAggregationInterval({
      startDate: aggregateBy.startTimestamp!,
      endDate: aggregateBy.endTimestamp!,
      aggregationInterval: aggregateBy.aggregationInterval,
    });
    const bucketByTime: boolean = !AggregateUtil.isTotalAggregation(interval);
    AggregateUtil.readTimezone(aggregateBy.timezone);

    const queryRecord: Record<string, unknown> =
      (aggregateBy.query as unknown as Record<string, unknown>) || {};
    const attrs: unknown = queryRecord["attributes"];
    if (
      attrs !== undefined &&
      attrs !== null &&
      !(
        typeof attrs === "object" &&
        Object.keys(attrs as Record<string, unknown>).length === 0
      )
    ) {
      return null;
    }

    const mvGroupByKeys: Array<string> = [];
    if (aggregateBy.groupBy) {
      for (const key of Object.keys(aggregateBy.groupBy)) {
        if (key !== "name" && key !== "primaryEntityId") {
          return null;
        }
        mvGroupByKeys.push(key);
      }
    }

    // Grouped Top-K needs __total_groups — let the single-pass Top-K builder handle it.
    if (aggregateBy.topK && mvGroupByKeys.length > 0) {
      return null;
    }

    if (
      aggregateBy.groupByAttributeKeys &&
      aggregateBy.groupByAttributeKeys.length > 0
    ) {
      return null;
    }

    if (aggregateBy.sort) {
      const allowedSortColumns: Set<string> = new Set<string>([
        "value",
        "time",
        ...mvGroupByKeys,
      ]);
      for (const sortKey of Object.keys(aggregateBy.sort)) {
        if (!allowedSortColumns.has(sortKey)) {
          return null;
        }
      }
    }

    /*
     * The MV only carries projectId/name/primaryEntityId/bucketTime, so a
     * query filtering on any other column (e.g. entityKeys membership,
     * which exists only on the raw Metric table) must fall back to the
     * raw-table path or the generated WHERE would reference a column the
     * MV does not have.
     */
    const mvQueryableColumns: ReadonlyArray<string> = [
      "projectId",
      "name",
      "primaryEntityId",
      "time", // stripped below; bucketTime range is added explicitly
      "attributes", // guarded empty above
    ];
    for (const queryKey of Object.keys(queryRecord)) {
      if (!mvQueryableColumns.includes(queryKey)) {
        return null;
      }
    }

    if (!this.database) {
      this.useDefaultDatabase();
    }
    const databaseName: string = this.database.getDatasourceOptions().database!;

    const mergedExpr: string = getRollupAggregationExpression(aggType);

    /*
     * Build the WHERE on a copy of the query with `time` removed so
     * the generator never references a column that doesn't exist on
     * the MV. We then add an explicit `bucketTime` range from
     * startTimestamp/endTimestamp.
     */
    const nonTimeWhere: Statement = this.statementGenerator.toWhereStatement(
      this.stripTimeFromQuery(aggregateBy.query) as typeof aggregateBy.query,
    );
    const sortStatement: Statement = this.statementGenerator.toSortStatement(
      aggregateBy.sort!,
    );

    const statement: Statement = SQL``;

    statement.append(`SELECT ${mergedExpr} as value, `);
    if (bucketByTime) {
      statement
        .append(
          AggregateUtil.buildBucketTimestampStatement(
            interval,
            "bucketTime",
            aggregateBy.timezone,
          ),
        )
        .append(` as time`);
    } else {
      statement.append(`min(bucketTime) as time`);
    }
    for (const key of mvGroupByKeys) {
      statement.append(`, ${key}`);
    }
    statement.append(
      this.buildRollupSource({
        aggregateBy: aggregateBy,
        databaseName: databaseName,
        rollupTableName: AnalyticsTableName.MetricItemAggMV1m,
        filter: SQL` `.append(nonTimeWhere),
        groupByKeys: mvGroupByKeys,
      }),
    );

    const mvGroupByTerms: Array<string> = [
      ...(bucketByTime ? ["time"] : []),
      ...mvGroupByKeys,
    ];
    if (mvGroupByTerms.length > 0) {
      statement.append(SQL` GROUP BY `).append(mvGroupByTerms.join(", "));
    } else {
      statement.append(SQL` HAVING count() > 0`);
    }
    statement.append(SQL` ORDER BY `).append(sortStatement);
    statement.append(
      SQL` LIMIT ${{
        value: Number(aggregateBy.limit),
        type: TableColumnType.Number,
      }}`,
    );
    statement.append(
      SQL` OFFSET ${{
        value: Number(aggregateBy.skip),
        type: TableColumnType.Number,
      }} `,
    );
    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: 45,
        timeoutOverflowMode: this.getTimeoutOverflowMode(aggregateBy),
        additionalSettings: {
          optimize_aggregation_in_order: 1,
          optimize_move_to_prewhere: 1,
          max_threads: 4,
        },
      }),
    );

    logger.debug(`${this.model.tableName} MV Aggregate Statement`, {
      tableName: this.model.tableName,
    } as LogAttributes);
    logger.debug(statement, {
      tableName: this.model.tableName,
    } as LogAttributes);

    return {
      statement,
      columns: [
        aggregateBy.aggregateColumnName.toString(),
        aggregateBy.aggregationTimestampColumnName.toString(),
        ...mvGroupByKeys,
      ],
    };
  }

  /*
   * Entity-scoped materialized-view fast path (per-entity 1-minute
   * rollups, keyed by the ingest-stamped scalar entity-key columns).
   * Entity keys canonicalize their value (trim + lowercase), so spelling
   * drift in the reported identity still lands on one rollup stream.
   *
   * Routing decision table — ALL of these outer gates must hold:
   *   Sum/Avg/Min/Max/Count over `value` bucketed by `time`; no group-by
   *   of any kind (an entity-key-keyed MV cannot label legend series);
   *   not a distribution metric and not a percentile (enforced by the
   *   caller); a bucketed (non-Total) interval; a projectId (the entity
   *   key is tenant-scoped by construction); and no query columns beyond
   *   projectId/name/time/attributes/entityScope.
   * Then exactly ONE of these entity-filter shapes routes:
   *
   *   attributes == {resource.host.name: v}
   *     -> MetricItemAggMV1mByHostV2, hostEntityKey = keyForHost(projectId, v)
   *   attributes == {resource.k8s.cluster.name: v}
   *     -> MetricItemAggMV1mByK8sCluster, k8sClusterEntityKey = keyForKubernetesCluster(projectId, v)
   *   attributes == {resource.container.id: v}
   *     -> MetricItemAggMV1mByContainer, containerEntityKey = keyForContainer(projectId, v)
   *   attributes == {resource.service.name: v}
   *     -> MetricItemAggMV1mByService, serviceEntityKey IN (<registry key set>)
   *        The key set is resolved asynchronously in aggregateBy() from
   *        the Postgres InventoryItem registry — service identity folds
   *        service.namespace into the key at ingest, so one name can map
   *        to several keys. No registry rows -> NO routing (raw path).
   *   entityScope only, attributeKey in {host/k8s-cluster/container} and
   *   entityKeys verified byte-equal to [keyFor<type>(projectId, attributeValue)]
   *     -> same MV as the matching attribute shape. The scope's attribute
   *        OR-fallback only adds rows ingested before the entity-key
   *        columns existed — the same retention-bounded gap the original
   *        per-host path accepted.
   *   attributes(single recognized key) + entityScope agreeing on
   *   attributeKey/attributeValue (the host/k8s Metrics-tab sparkline
   *   shape; the scope is then redundant — A AND (B OR A) === A)
   *     -> same MV as the attribute shape (service excluded).
   *
   * Everything else falls through (minute MV, then raw): service +
   * entityScope (a bare-key translation would drop namespaced variants),
   * unverifiable or multi-key scopes, extra attribute filters, non-string
   * values, k8s pod/node identities (composite cluster(+namespace)+uid —
   * not derivable from a single attribute), and any other query column.
   * When in doubt this method returns null; the raw path is always
   * correct.
   *
   * The result row shape (columns: aggregateColumn, timestampColumn)
   * matches the base statement so downstream code needs no changes.
   */
  private tryBuildEntityAggregateMVStatement(
    aggregateBy: AggregateBy<Metric>,
  ): { statement: Statement; columns: Array<string> } | null {
    /*
     * A check's window is read exactly (MinuteRollupRange): whole from the
     * rollup when its ends are whole minutes, its whole minutes from the
     * rollup and its partial ones from the raw rows when it holds some
     * (#11373), from the raw rows otherwise.
     */
    if (
      !this.canRollupServe(aggregateBy) &&
      !this.getRollupSplit(aggregateBy)
    ) {
      return null;
    }

    const aggType: AggregationType = aggregateBy.aggregationType;
    const supported: ReadonlyArray<AggregationType> = [
      AggregationType.Sum,
      AggregationType.Avg,
      AggregationType.Min,
      AggregationType.Max,
      AggregationType.Count,
    ];
    if (!supported.includes(aggType)) {
      return null;
    }

    if (
      aggregateBy.aggregateColumnName.toString() !== "value" ||
      aggregateBy.aggregationTimestampColumnName.toString() !== "time"
    ) {
      return null;
    }

    if (
      aggregateBy.groupByAttributeKeys &&
      aggregateBy.groupByAttributeKeys.length > 0
    ) {
      return null;
    }

    const queryRecord: Record<string, unknown> =
      (aggregateBy.query as unknown as Record<string, unknown>) || {};

    /*
     * The entity keys fold the tenant in (sha256(projectId|type|...)), so
     * MV rows can only be located when the query is project-scoped.
     * Dashboard reads always are; anything else falls back safely.
     */
    const projectIdValue: unknown = queryRecord["projectId"];
    let projectId: string = "";
    if (projectIdValue instanceof ObjectID) {
      projectId = projectIdValue.toString();
    } else if (typeof projectIdValue === "string") {
      projectId = projectIdValue;
    }
    if (!projectId) {
      return null;
    }

    const resolved: {
      route: EntityMVRoute;
      keys: Array<string> | null;
    } | null = this.resolveEntityMVRouteAndKeys(
      aggregateBy,
      queryRecord,
      projectId,
    );
    if (!resolved) {
      return null;
    }

    const mvGroupByKeys: Array<string> = [];
    if (aggregateBy.groupBy) {
      for (const key of Object.keys(aggregateBy.groupBy)) {
        if (key !== "name" && key !== resolved.route.keyColumn) {
          return null;
        }
        mvGroupByKeys.push(key);
      }
    }

    // Grouped Top-K needs __total_groups — let the single-pass Top-K builder handle it.
    if (aggregateBy.topK && mvGroupByKeys.length > 0) {
      return null;
    }

    if (aggregateBy.sort) {
      const allowedSortColumns: Set<string> = new Set<string>([
        "value",
        "time",
        ...mvGroupByKeys,
      ]);
      for (const sortKey of Object.keys(aggregateBy.sort)) {
        if (!allowedSortColumns.has(sortKey)) {
          return null;
        }
      }
    }

    /*
     * Each MV only carries projectId/name/<entity key>/bucketTime. Any
     * other query key (primaryEntityId, entityKeys, ...) would compile to
     * a WHERE over a column the MV does not have, so fall back to the raw
     * table for those. Mirrors tryBuildMinuteAggregateMVStatement.
     * `attributes` and `entityScope` are validated and rewritten into the
     * entity-key predicate by resolveEntityMVRouteAndKeys above.
     */
    const mvQueryableColumns: ReadonlyArray<string> = [
      "projectId",
      "name",
      "time", // stripped below; bucketTime range is added explicitly
      "attributes",
      "entityScope",
    ];
    for (const queryKey of Object.keys(queryRecord)) {
      if (!mvQueryableColumns.includes(queryKey)) {
        return null;
      }
    }

    const interval: AggregationInterval = AggregateUtil.getAggregationInterval({
      startDate: aggregateBy.startTimestamp!,
      endDate: aggregateBy.endTimestamp!,
      aggregationInterval: aggregateBy.aggregationInterval,
    });
    const bucketByTime: boolean = !AggregateUtil.isTotalAggregation(interval);
    AggregateUtil.readTimezone(aggregateBy.timezone);

    if (!this.database) {
      this.useDefaultDatabase();
    }
    const databaseName: string = this.database.getDatasourceOptions().database!;

    const mergedExpr: string = getRollupAggregationExpression(aggType);

    /*
     * Strip `time` (column doesn't exist on the MV; we inject an
     * explicit bucketTime range below) plus `attributes`/`entityScope`
     * (the entity filter is now an explicit predicate against the MV's
     * entity-key column).
     */
    const filteredQuery: typeof aggregateBy.query =
      this.stripEntityFilterAndTimeFromQuery(
        aggregateBy.query,
      ) as typeof aggregateBy.query;
    const nonTimeWhere: Statement =
      this.statementGenerator.toWhereStatement(filteredQuery);
    const sortStatement: Statement = this.statementGenerator.toSortStatement(
      aggregateBy.sort!,
    );

    const statement: Statement = SQL``;

    statement.append(`SELECT ${mergedExpr} as value, `);
    if (bucketByTime) {
      statement
        .append(
          AggregateUtil.buildBucketTimestampStatement(
            interval,
            "bucketTime",
            aggregateBy.timezone,
          ),
        )
        .append(` as time`);
    } else {
      statement.append(`min(bucketTime) as time`);
    }
    for (const key of mvGroupByKeys) {
      statement.append(`, ${key}`);
    }
    // The entity's rows: its key (or non-empty key for scoped "All"), which the rollup and the raw rows both hold.
    const entityFilter: Statement = new Statement().append(
      ` AND ${resolved.route.keyColumn}`,
    );
    if (resolved.keys === null) {
      entityFilter.append(` != ''`);
    } else if (resolved.keys.length === 1) {
      entityFilter.append(
        SQL` = ${{
          value: resolved.keys[0]!,
          type: TableColumnType.Text,
        }}`,
      );
    } else {
      entityFilter.append(
        SQL` IN ${{
          value: resolved.keys,
          type: TableColumnType.ArrayText,
        }}`,
      );
    }
    entityFilter.append(SQL` `).append(nonTimeWhere);

    statement.append(
      this.buildRollupSource({
        aggregateBy: aggregateBy,
        databaseName: databaseName,
        rollupTableName: resolved.route.tableName,
        filter: entityFilter,
        groupByKeys: mvGroupByKeys,
      }),
    );

    const mvGroupByTerms: Array<string> = [
      ...(bucketByTime ? ["time"] : []),
      ...mvGroupByKeys,
    ];
    if (mvGroupByTerms.length > 0) {
      statement.append(SQL` GROUP BY `).append(mvGroupByTerms.join(", "));
    } else {
      statement.append(SQL` HAVING count() > 0`);
    }
    statement.append(SQL` ORDER BY `).append(sortStatement);
    statement.append(
      SQL` LIMIT ${{
        value: Number(aggregateBy.limit),
        type: TableColumnType.Number,
      }}`,
    );
    statement.append(
      SQL` OFFSET ${{
        value: Number(aggregateBy.skip),
        type: TableColumnType.Number,
      }} `,
    );
    statement.append(
      getQuerySettings({
        maxExecutionTimeInSeconds: 45,
        timeoutOverflowMode: this.getTimeoutOverflowMode(aggregateBy),
        additionalSettings: {
          optimize_aggregation_in_order: 1,
          optimize_move_to_prewhere: 1,
          max_threads: 4,
        },
      }),
    );

    logger.debug(`${this.model.tableName} Entity MV Aggregate Statement`, {
      tableName: this.model.tableName,
    } as LogAttributes);
    logger.debug(statement, {
      tableName: this.model.tableName,
    } as LogAttributes);

    return {
      statement,
      columns: [
        aggregateBy.aggregateColumnName.toString(),
        aggregateBy.aggregationTimestampColumnName.toString(),
        ...mvGroupByKeys,
      ],
    };
  }

  /**
   * The single entity filter of a query, resolved to the MV route that
   * serves it and the exact entity-key set to filter by (`null` when the
   * query is a scoped "All" `NotEqual("")` over a recognized entity
   * attribute, which maps to `<keyColumn> != ''` on that entity's MV) —
   * or null when no branch of the routing decision table matches.
   */
  private resolveEntityMVRouteAndKeys(
    aggregateBy: AggregateBy<Metric>,
    queryRecord: Record<string, unknown>,
    projectId: string,
  ): { route: EntityMVRoute; keys: Array<string> | null } | null {
    const attrs: unknown = queryRecord["attributes"];
    if (attrs !== undefined && attrs !== null && typeof attrs !== "object") {
      return null;
    }
    const attrEntries: Array<[string, unknown]> =
      attrs && typeof attrs === "object"
        ? Object.entries(attrs as Record<string, unknown>)
        : [];
    if (attrEntries.length > 1) {
      return null;
    }

    const scopeValue: unknown = queryRecord["entityScope"];
    const scope: EntityScopeQueryValue | null =
      scopeValue !== undefined &&
      scopeValue !== null &&
      typeof scopeValue === "object"
        ? (scopeValue as EntityScopeQueryValue)
        : null;
    // A present-but-malformed entityScope is a filter we cannot honor.
    if (scopeValue !== undefined && scopeValue !== null && !scope) {
      return null;
    }

    if (attrEntries.length === 1) {
      const [attrKey, attrValue] = attrEntries[0]!;
      const route: EntityMVRoute | undefined = ENTITY_MV_ROUTES.find(
        (candidate: EntityMVRoute) => {
          return candidate.attributeKey === attrKey;
        },
      );
      if (!route) {
        return null;
      }

      /*
       * Scoped "All" view (#11475): e.g. `resource.k8s.cluster.name != ''`
       * on the Kubernetes / Containers / Services / Hosts overview pages.
       * Every per-entity MV already filters `WHERE <keyColumn> != ''`, so
       * querying the entity MV with `<keyColumn> != ''` serves the exact
       * entity-scoped rows without scanning raw MetricItemV3.
       */
      if (this.isNonEmptyEntityFilter(attrValue)) {
        if (scope) {
          return null;
        }
        return { route, keys: null };
      }

      if (route.keyForValue === null) {
        // Service: equality / EqualTo / Includes resolved via registry hint.
        if (scope) {
          return null;
        }
        const serviceNames: Array<string> | null =
          this.extractStringValuesFromEqualityOrIncludes(attrValue);
        if (!serviceNames || serviceNames.length === 0) {
          return null;
        }
        const hintKeys: Array<string> | undefined =
          this.serviceEntityKeysHintByAggregate.get(aggregateBy);
        if (!hintKeys || hintKeys.length === 0) {
          return null;
        }
        return { route, keys: hintKeys };
      }

      const derivedKeys: Array<string> | null =
        this.getEntityKeysForAttributeFilter({
          route,
          projectId,
          attributeValue: attrValue,
        });
      if (!derivedKeys || derivedKeys.length === 0) {
        return null;
      }

      if (scope) {
        /*
         * The host/k8s Metrics tabs send the attribute filter AND a
         * matching entityScope in the same query. When the scope is
         * provably the SAME single entity filter (same attributeKey/value),
         * the conjunction reduces to the attribute equality — the scope's
         * OR-fallback is subsumed — so route on the attribute alone. Any
         * disagreement (or multi-value Includes + scope) means a genuine
         * second filter: fall back.
         */
        const singleValue: string | null =
          typeof attrValue === "string"
            ? attrValue
            : attrValue instanceof EqualTo &&
                typeof attrValue.value === "string"
              ? attrValue.value
              : null;
        if (
          !singleValue ||
          scope.attributeKey !== attrKey ||
          String(scope.attributeValue ?? "") !== singleValue
        ) {
          return null;
        }
      }

      return { route, keys: derivedKeys };
    }

    // No attribute filter: entityScope-only shape.
    if (!scope) {
      return null;
    }
    const route: EntityMVRoute | undefined = ENTITY_MV_ROUTES.find(
      (candidate: EntityMVRoute) => {
        return candidate.attributeKey === scope.attributeKey;
      },
    );
    if (!route || route.keyForValue === null) {
      return null;
    }
    const scopeAttributeValue: unknown = scope.attributeValue;
    if (typeof scopeAttributeValue !== "string" || !scopeAttributeValue) {
      return null;
    }

    /*
     * `hasAny(entityKeys, [...])` is only translatable to the scalar
     * entity-key column when every listed key IS the key this scope's
     * attribute value derives to — recompute it server-side and require
     * byte equality (a foreign or extra key would make the raw predicate
     * match rows the MV predicate cannot).
     */
    const expectedKey: string = route.keyForValue(
      projectId,
      scopeAttributeValue,
    );
    const scopeKeys: Array<string> = Array.isArray(scope.entityKeys)
      ? scope.entityKeys
      : [];
    if (scopeKeys.length !== 1 || scopeKeys[0] !== expectedKey) {
      return null;
    }

    return { route, keys: [expectedKey] };
  }

  /**
   * Entity keys derivable from ONE attribute filter on a recognized
   * entity attribute, or null when this filter shape yields no provable
   * key set.
   *
   * Accepts the shapes an entity filter actually arrives in — a bare
   * string, `EqualTo(string)`, and `Includes([...strings])` ("is any
   * of") — because for each of those the set of matching rows is exactly
   * the union of the listed values' entities. Everything else (negations
   * like NotEqual / IncludesNone, substring operators, numbers, arrays of
   * AND-ed operators) is refused: their matching set is not a finite
   * enumerable key set, so no key predicate could be proven lossless.
   */
  private getEntityKeysForAttributeFilter(data: {
    route: EntityMVRoute;
    projectId: string;
    attributeValue: unknown;
  }): Array<string> | null {
    const keyForValue: ((projectId: string, value: string) => string) | null =
      data.route.keyForValue;

    /*
     * Service is excluded for the same reason it is excluded from the
     * single-attribute MV route: ingest folds `service.namespace` into
     * the key, so a bare name does not derive the stamped key and the
     * predicate could drop the namespaced variants' rows.
     */
    if (!keyForValue) {
      return null;
    }

    const rawValues: Array<unknown> =
      data.attributeValue instanceof Includes
        ? (data.attributeValue.values as Array<unknown>) || []
        : [
            data.attributeValue instanceof EqualTo
              ? (data.attributeValue.value as unknown)
              : data.attributeValue,
          ];

    const keys: Array<string> = [];
    for (const rawValue of rawValues) {
      /*
       * One non-string (or empty) member makes the whole union
       * underivable — refuse rather than prune to a partial set, which
       * would silently drop rows.
       */
      if (typeof rawValue !== "string" || !rawValue) {
        return null;
      }
      const key: string = keyForValue(data.projectId, rawValue);
      if (!keys.includes(key)) {
        keys.push(key);
      }
    }

    return keys.length > 0 ? keys : null;
  }

  /**
   * Narrow a raw-table aggregation to the entity it filters on, by
   * ANDing a predicate on the bloom-indexed scalar entity-key column
   * onto the query.
   *
   * WHY: `attributes` is a Map column with no index and no place in the
   * sort key, so `attributes['resource.host.name'] = 'web-1'` cannot
   * prune a single granule — ClickHouse reads EVERY row for the
   * project+metric in the window and evaluates the map lookup per row.
   * The per-entity rollups (tryBuildEntityAggregateMVStatement) hide
   * that for the common single-filter case, but they decline as soon as
   * the query carries anything they cannot express: a second attribute
   * filter (`state is any of system, user`), a group-by, a percentile, a
   * distribution metric, a `Total` interval. Those queries then fall to
   * the raw table UNPRUNED, and the scan cost grows with the window —
   * measured on a production project, one host's `system.cpu.utilization`
   * with a second attribute filter took ~1.5s over 1 hour but blew
   * through the 45s `max_execution_time` over 1 week, returning either a
   * 500 or (under `timeout_overflow_mode = 'break'`) a silently partial
   * chart. With this prune the same 1-week query returns complete
   * results in ~2.4s.
   *
   * WHY IT IS LOSSLESS: the added predicate can only ever remove rows the
   * attribute predicate already removed. A row matching
   * `attributes[<entity attr>] = v` either
   *   - was ingested with the scalar key columns stamped, in which case
   *     its `<keyColumn>` IS `keyFor<type>(projectId, v)` — the ingest
   *     stamp and `keyForValue` are the same canonicalizing function
   *     (see Common/Utils/Telemetry/EntityKey); or
   *   - predates those columns, in which case it reads the non-Nullable
   *     default `''`.
   * Both are in the emitted `IN` set, so the predicate is a pure
   * restriction on the scan, not on the result. (This is strictly safer
   * than the rollup path it backstops, which drops the `''` rows.)
   *
   * Applied only after MV routing has declined — adding a key column to
   * the query beforehand would fail the MVs' `mvQueryableColumns` gate
   * and disable the fast path this backstops.
   */
  private applyRawEntityKeyPrune(aggregateBy: AggregateBy<Metric>): void {
    /*
     * Replace `query` rather than mutating it in place: callers (the API
     * aggregate cache, the metric-monitor worker) may still hold the
     * object they passed in. `aggregateBy` itself keeps its identity, so
     * the point-type / service-key hints keyed on it in WeakMaps survive.
     */
    aggregateBy.query = this.withRawEntityKeyPrune(aggregateBy.query);
  }

  // A query with that predicate on it, as a new query: see above.
  public withRawEntityKeyPrune(query: Query<Metric>): Query<Metric> {
    const queryRecord: Record<string, unknown> =
      (query as unknown as Record<string, unknown>) || {};

    /*
     * Entity keys fold the tenant into the hash, so they are only
     * derivable for a project-scoped query. Dashboard reads always are.
     */
    const projectIdValue: unknown = queryRecord["projectId"];
    let projectId: string = "";
    if (projectIdValue instanceof ObjectID) {
      projectId = projectIdValue.toString();
    } else if (typeof projectIdValue === "string") {
      projectId = projectIdValue;
    }
    if (!projectId) {
      return query;
    }

    const attrs: unknown = queryRecord["attributes"];
    if (!attrs || typeof attrs !== "object" || Array.isArray(attrs)) {
      return query;
    }

    const prunePredicates: Record<string, Includes> = {};

    for (const [attrKey, attrValue] of Object.entries(
      attrs as Record<string, unknown>,
    )) {
      const route: EntityMVRoute | undefined = ENTITY_MV_ROUTES.find(
        (candidate: EntityMVRoute) => {
          return candidate.attributeKey === attrKey;
        },
      );
      if (!route) {
        continue;
      }

      /*
       * Never touch a key column the caller already constrained — theirs
       * is the authoritative predicate, and a second one could only
       * narrow it further.
       */
      if (queryRecord[route.keyColumn] !== undefined) {
        continue;
      }

      // Models without the column (older schema) simply get no prune.
      if (!this.model.getTableColumn(route.keyColumn)) {
        continue;
      }

      const keys: Array<string> | null = this.getEntityKeysForAttributeFilter({
        route,
        projectId,
        attributeValue: attrValue,
      });
      if (!keys) {
        continue;
      }

      // '' keeps rows ingested before the key columns existed. See above.
      prunePredicates[route.keyColumn] = new Includes([...keys, ""]);
    }

    if (Object.keys(prunePredicates).length === 0) {
      return query;
    }

    return {
      ...(query as unknown as Record<string, unknown>),
      ...prunePredicates,
    } as unknown as Query<Metric>;
  }

  /**
   * The per-entity rollup that holds what a query reads, or null when no
   * branch of the routing decision table (tryBuildEntityAggregateMVStatement)
   * matches. It is the decision the query's own read takes, for a caller that
   * reads the rollup by other hours than a window's: only that read's filter,
   * and nothing about what it aggregates, which is the caller's to hold to
   * what a rollup can say.
   */
  public async getEntityRollup(
    query: Query<Metric>,
  ): Promise<MetricEntityRollup | null> {
    const queryRecord: Record<string, unknown> =
      (query as unknown as Record<string, unknown>) || {};
    const projectIdValue: unknown = queryRecord["projectId"];
    const projectId: string =
      projectIdValue instanceof ObjectID || typeof projectIdValue === "string"
        ? projectIdValue.toString()
        : "";

    if (!projectId) {
      return null;
    }

    const aggregateBy: AggregateBy<Metric> = {
      query,
    } as unknown as AggregateBy<Metric>;
    const serviceKeys: Array<string> | null =
      await this.resolveServiceEntityKeysHint(aggregateBy);

    if (serviceKeys) {
      this.serviceEntityKeysHintByAggregate.set(aggregateBy, serviceKeys);
    }

    const resolved: {
      route: EntityMVRoute;
      keys: Array<string> | null;
    } | null = this.resolveEntityMVRouteAndKeys(
      aggregateBy,
      queryRecord,
      projectId,
    );

    return resolved && resolved.keys !== null
      ? {
          tableName: resolved.route.tableName,
          keyColumn: resolved.route.keyColumn,
          keys: resolved.keys,
        }
      : null;
  }

  private stripEntityFilterAndTimeFromQuery(query: unknown): typeof query {
    if (!query || typeof query !== "object") {
      return query;
    }
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(query as Record<string, unknown>)) {
      if (k === "time" || k === "attributes" || k === "entityScope") {
        continue;
      }
      out[k] = v;
    }
    return out as typeof query;
  }

  // The read's time range, when it has one: what a rollup is asked to serve.
  private getTimeRange(
    aggregateBy: AggregateBy<Metric>,
  ): InBetween<Date | string | number> | null {
    const time: unknown = (
      aggregateBy.query as unknown as Record<string, unknown> | undefined
    )?.["time"];

    return time instanceof InBetween ? time : null;
  }

  /*
   * Whether a one-minute rollup may serve the read: a range that holds both
   * its ends always, a telemetry check's window only when both its ends are
   * whole minutes (MinuteRollupRange, issue #11334).
   */
  private canRollupServe(aggregateBy: AggregateBy<Metric>): boolean {
    const range: InBetween<Date | string | number> | null =
      this.getTimeRange(aggregateBy);

    return !range || MinuteRollupRange.canServe(range);
  }

  // How a rollup read compares its buckets with the read's end.
  private getRollupEndOperator(aggregateBy: AggregateBy<Metric>): "<" | "<=" {
    const range: InBetween<Date | string | number> | null =
      this.getTimeRange(aggregateBy);

    return range ? MinuteRollupRange.getEndOperator(range) : "<=";
  }

  /*
   * A check's window the rollup cannot serve whole, split into its whole
   * minutes and its partial ones (MinuteRollupRange.split, issue #11373);
   * null when the rollup serves the read whole, or the raw rows must.
   */
  private getRollupSplit(
    aggregateBy: AggregateBy<Metric>,
  ): MinuteRollupSplit | null {
    const range: InBetween<Date | string | number> | null =
      this.getTimeRange(aggregateBy);

    return range ? MinuteRollupRange.split(range) : null;
  }

  /*
   * Where a rollup read takes its rows from, as the read's FROM: the
   * rollup's buckets of the read's range, its end held or left out as the
   * range has it (MinuteRollupRange.getEndOperator).
   *
   * Or, for a check's window the rollup cannot serve whole (issue #11373),
   * one source of two parts that follow on: the rollup's buckets of the
   * window's whole minutes, and the raw rows of each partial minute at its
   * ends - from its start, up to its end - rolled up by minute into the
   * states the rollups' views store (MetricRollupStates). So the read merges
   * them as if the rollup held a bucket of exactly the window's own part of
   * each edge minute, at any bucket interval, a minute's or a day's: every
   * record in the window read once, the one on its end by none. An ungrouped
   * Host check over the past hour reads its host's sixty buckets and at most
   * a minute of raw points, where its raw read read the whole hour's.
   *
   * `filter` is what the read filters by beyond its time - its project and
   * metric, an entity's key - on columns the rollup and the raw table both
   * have, so the raw rows of an edge are the rows the rollup's view rolled
   * up into that minute's bucket, and no others. The rows a view rolls up
   * at all are held to them too (METRIC_ROLLUP_ROWS_FROM_RAW_ROWS): never a
   * stale marker (#11647). The rollup's own rows keep the retention filter
   * alone: it has no value to filter by, and its views left markers out.
   */
  private buildRollupSource(data: {
    aggregateBy: AggregateBy<Metric>;
    databaseName: string;
    rollupTableName: string;
    filter: Statement;
    groupByKeys?: ReadonlyArray<string> | undefined;
  }): Statement {
    const split: MinuteRollupSplit | null = this.canRollupServe(
      data.aggregateBy,
    )
      ? null
      : this.getRollupSplit(data.aggregateBy);
    const retention: string = this.getRetentionReadFilter();

    if (!split) {
      return new Statement()
        .append(SQL` FROM ${data.databaseName}.`)
        .append(data.rollupTableName)
        .append(
          ` WHERE bucketTime >= toDateTime('${this.formatDateTime(data.aggregateBy.startTimestamp!)}') AND bucketTime ${this.getRollupEndOperator(data.aggregateBy)} toDateTime('${this.formatDateTime(data.aggregateBy.endTimestamp!)}')${retention}`,
        )
        .append(data.filter);
    }

    const extraCols: string =
      data.groupByKeys && data.groupByKeys.length > 0
        ? `, ${data.groupByKeys.join(", ")}`
        : "";

    const source: Statement = new Statement()
      .append(
        ` FROM (SELECT bucketTime${extraCols}, ${METRIC_ROLLUP_STATE_COLUMNS.join(", ")}`,
      )
      .append(SQL` FROM ${data.databaseName}.`)
      .append(data.rollupTableName)
      .append(
        ` WHERE bucketTime >= toDateTime('${this.formatDateTime(split.wholeFrom)}') AND bucketTime < toDateTime('${this.formatDateTime(split.wholeTo)}')${retention}`,
      )
      .append(data.filter);

    for (const edge of MinuteRollupRange.getEdges(split)) {
      const edgeTime: Statement = this.statementGenerator.toWhereStatement({
        time: new InBetween<Date>(edge.from, edge.to, { includesEnd: false }),
      } as Query<Metric>);

      source
        .append(
          ` UNION ALL SELECT ${METRIC_ROLLUP_BUCKET_FROM_RAW_ROWS}${extraCols}, ${METRIC_ROLLUP_STATES_FROM_RAW_ROWS.join(", ")}`,
        )
        .append(SQL` FROM ${data.databaseName}.`)
        .append(this.model.tableName)
        .append(` WHERE TRUE `)
        .append(edgeTime)
        .append(retention)
        .append(` AND ${METRIC_ROLLUP_ROWS_FROM_RAW_ROWS}`)
        .append(data.filter)
        .append(` GROUP BY bucketTime${extraCols}`);
    }

    return source.append(`)`);
  }

  private stripTimeFromQuery(query: unknown): typeof query {
    if (!query || typeof query !== "object") {
      return query;
    }
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(query as Record<string, unknown>)) {
      if (k === "time") {
        continue;
      }
      out[k] = v;
    }
    return out as typeof query;
  }

  private formatDateTime(d: Date): string {
    /*
     * ClickHouse's DateTime parser accepts 'YYYY-MM-DD HH:MM:SS'.
     * toISOString gives 'YYYY-MM-DDTHH:MM:SS.sssZ'; trim the milliseconds
     * and the trailing 'Z' and replace 'T' with a space.
     */
    return new Date(d).toISOString().replace("T", " ").substring(0, 19);
  }

  /**
   * One monitor's checks of one series over a window, counted in the
   * database (#10355): for each group of rows - each probe, and each disk
   * of a disk series - how many checks there were, how many met the
   * condition, how often the condition changed from one check to the next,
   * whether the first and the last met it, and when they were.
   *
   * What a criteria's "more than 30 failed checks in the last 8 hours" reads.
   * One statement whatever the number of groups, over the table's own sort
   * key (projectId, name, primaryEntityId, time): a bounded range of one
   * monitor's rows, read in place and handed back as one small row a group,
   * never the rows themselves. The changes are counted over the rows sorted
   * by time inside each group.
   *
   * The condition is one comparison of a row's value with a number, its
   * operator one of a fixed list and its number a bound parameter, so
   * nothing written in a criteria reaches the statement as text.
   */
  public async summarizeMonitorChecks(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    metricName: string;
    windowStart: Date;
    windowEnd: Date;
    /*
     * Rows whose attribute equals the value, or one of the values: the filter
     * key of a match history, the step of a series (MonitorStepSeries).
     */
    attributes?: MonitorCheckAttributeFilter | undefined;
    // The attributes each group is one value of: probeId, and diskPath.
    groupByAttributeKeys: Array<string>;
    condition: MonitorCheckCondition;
  }): Promise<Array<MonitorCheckSummaryRow>> {
    const operator: string | undefined =
      MONITOR_CHECK_CONDITION_OPERATORS[data.condition.comparison];

    if (!operator || !Number.isFinite(data.condition.threshold)) {
      throw new BadDataException(
        "A check is counted against a comparison with a number.",
      );
    }

    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;

    const groupKeys: Array<string> = data.groupByAttributeKeys.slice(0, 4);

    // Whether a row meets the condition, as 1 or 0.
    /*
     * Whether a check met the condition, 1 or 0. The value column is
     * Nullable, and so would each check's state be, which arraySum refuses
     * ("array aggregation function cannot be performed on type Nullable"):
     * the WHERE below keeps only checks with a value, so it is read as one.
     */
    const conditionStatement: () => Statement = (): Statement => {
      return SQL`toUInt8(assumeNotNull(value) `.append(operator).append(
        SQL` ${{
          value: data.condition.threshold,
          type: TableColumnType.Decimal,
        }})`,
      );
    };

    const toStatement: (readsStepColumn: boolean) => Statement = (
      readsStepColumn: boolean,
    ): Statement => {
      const statement: Statement = SQL`SELECT `;

      groupKeys.forEach((_key: string, index: number): void => {
        statement.append(`g${index}, `);
      });

      statement.append(
        ` checkCount, matchCount, firstAt, lastAt, states[1] AS firstState, states[length(states)] AS lastState, arraySum(arrayMap((a, b) -> a != b, arrayPopBack(states), arrayPopFront(states))) AS changeCount FROM (SELECT `,
      );

      groupKeys.forEach((key: string, index: number): void => {
        statement
          .append(
            SQL`attributes[${{ value: key, type: TableColumnType.Text }}]`,
          )
          .append(` AS g${index}, `);
      });

      statement
        .append(` count() AS checkCount, sum(`)
        .append(conditionStatement())
        .append(
          ` ) AS matchCount, min(time) AS firstAt, max(time) AS lastAt, arrayMap(x -> x.2, arraySort(x -> x.1, groupArray((time, `,
        )
        .append(conditionStatement())
        .append(`)))) AS states FROM ${databaseName}.${this.model.tableName}`)
        /*
         * The sort key in PREWHERE, the attributes after it: only this
         * monitor's rows of the window go on to the WHERE, so the attributes
         * map is read for them alone, not for the other series' rows the
         * same granules hold (readMonitorWindowRows says more). On ClickHouse
         * 26.7, 36 million rows, an hour's count of one step's checks: 146 ms
         * of CPU and 145 MiB read with the four conditions in WHERE, 71 ms
         * and 58 MiB here.
         */
        .append(
          SQL` PREWHERE projectId = ${{
            value: data.projectId.toString(),
            type: TableColumnType.ObjectID,
          }} AND name = ${{
            value: data.metricName,
            type: TableColumnType.Text,
          }} AND primaryEntityId = ${{
            value: data.monitorId.toString(),
            type: TableColumnType.ObjectID,
          }} AND time >= ${{
            value: data.windowStart,
            type: TableColumnType.DateTime64,
          }} AND time <= ${{
            value: data.windowEnd,
            type: TableColumnType.DateTime64,
          }} WHERE isNotNull(value)`,
        );

      MetricService.appendMonitorCheckAttributeFilter({
        statement: statement,
        attributes: data.attributes,
        readsStepColumn: readsStepColumn,
      });

      statement.append(this.getRetentionReadFilter());

      if (groupKeys.length > 0) {
        statement.append(
          ` GROUP BY ${groupKeys
            .map((_key: string, index: number): string => {
              return `g${index}`;
            })
            .join(", ")}`,
        );
      }

      return statement
        .append(`)`)
        .append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));
    };

    const rows: Array<JSONObject> = await this.readMonitorCheckRows({
      attributes: data.attributes,
      // Grouped by attributes of the map: the step is read from it too.
      readAttributeKeys: groupKeys,
      toStatement: toStatement,
    });

    return rows.map((row: JSONObject): MonitorCheckSummaryRow => {
      const group: Record<string, string> = {};

      groupKeys.forEach((key: string, index: number): void => {
        group[key] = String(row[`g${index}`] ?? "");
      });

      return {
        group: group,
        checkCount: Number(row["checkCount"] || 0),
        matchCount: Number(row["matchCount"] || 0),
        changeCount: Number(row["changeCount"] || 0),
        firstAt: MetricService.readSummaryTime(row["firstAt"]),
        lastAt: MetricService.readSummaryTime(row["lastAt"]),
        firstMatched: Number(row["firstState"]) === 1,
        lastMatched: Number(row["lastState"]) === 1,
      };
    });
  }

  /**
   * Each group's previous check of one monitor's series (#10821): for every
   * probe - and every disk of a disk series - the newest row before `before`
   * that is no older than `windowStart`, its value and when it was written.
   * What a criteria that compares a check with the one before it reads:
   * "the response time is more than 50% above the previous check".
   *
   * `before` is when the check being judged was written, to the second the
   * rows are kept in, so its own rows - written before it is judged - are
   * not read as its previous check. One statement whatever the number of
   * groups, over the table's own sort key (projectId, name, primaryEntityId,
   * time) as summarizeMonitorChecks reads it: a bounded range of one
   * monitor's rows, read in place and handed back as one row a group.
   */
  public async readPreviousMonitorChecks(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    metricName: string;
    windowStart: Date;
    before: Date;
    /*
     * Rows whose attribute equals the value, or one of the values: the filter
     * key of a match history, the step of a series (MonitorStepSeries).
     */
    attributes?: MonitorCheckAttributeFilter | undefined;
    // The attributes each group is one value of: probeId, and diskPath.
    groupByAttributeKeys: Array<string>;
    /*
     * An attribute of the previous check's row to read beside its value: what
     * the value stands for, in words (a DNS answer beside its fingerprint).
     */
    textAttributeKey?: string | undefined;
  }): Promise<Array<MonitorPreviousCheckRow>> {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;

    const groupKeys: Array<string> = data.groupByAttributeKeys.slice(0, 4);

    /*
     * A check's rows are written to the second (MonitorMetricUtil), so the
     * check written at 12:00:05.300 has rows at 12:00:05: the bound is the
     * second it was written in, or its own rows would read as before it.
     */
    const before: Date = new Date(
      Math.floor(data.before.getTime() / 1000) * 1000,
    );

    const toStatement: (readsStepColumn: boolean) => Statement = (
      readsStepColumn: boolean,
    ): Statement => {
      const statement: Statement = SQL`SELECT `;

      groupKeys.forEach((key: string, index: number): void => {
        statement
          .append(
            SQL`attributes[${{ value: key, type: TableColumnType.Text }}]`,
          )
          .append(` AS g${index}, `);
      });

      /*
       * The value is Nullable, like each check's state in
       * summarizeMonitorChecks: the WHERE keeps only checks with a value, so
       * it is read as one.
       */
      // The newest row's own text, as its value is: of the same row.
      if (data.textAttributeKey) {
        statement
          .append(
            SQL`argMax(attributes[${{
              value: data.textAttributeKey,
              type: TableColumnType.Text,
            }}], time)`,
          )
          .append(` AS previousText, `);
      }

      statement
        .append(
          ` argMax(assumeNotNull(value), time) AS previousValue, max(time) AS previousAt FROM ${databaseName}.${this.model.tableName}`,
        )
        // The sort key in PREWHERE, as summarizeMonitorChecks reads it.
        .append(
          SQL` PREWHERE projectId = ${{
            value: data.projectId.toString(),
            type: TableColumnType.ObjectID,
          }} AND name = ${{
            value: data.metricName,
            type: TableColumnType.Text,
          }} AND primaryEntityId = ${{
            value: data.monitorId.toString(),
            type: TableColumnType.ObjectID,
          }} AND time >= ${{
            value: data.windowStart,
            type: TableColumnType.DateTime64,
          }} AND time < ${{
            value: before,
            type: TableColumnType.DateTime64,
          }} WHERE isNotNull(value)`,
        );

      MetricService.appendMonitorCheckAttributeFilter({
        statement: statement,
        attributes: data.attributes,
        readsStepColumn: readsStepColumn,
      });

      statement.append(this.getRetentionReadFilter());

      if (groupKeys.length > 0) {
        statement.append(
          ` GROUP BY ${groupKeys
            .map((_key: string, index: number): string => {
              return `g${index}`;
            })
            .join(", ")}`,
        );
      }

      return statement.append(
        getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }),
      );
    };

    const rows: Array<MonitorPreviousCheckRow> = [];

    for (const row of await this.readMonitorCheckRows({
      attributes: data.attributes,
      // Grouped by attributes of the map, and its text read from it.
      readAttributeKeys: data.textAttributeKey
        ? [...groupKeys, data.textAttributeKey]
        : groupKeys,
      toStatement: toStatement,
    })) {
      const value: number = Number(row["previousValue"]);
      const at: Date | null = MetricService.readSummaryTime(row["previousAt"]);

      if (!Number.isFinite(value) || !at) {
        continue;
      }

      const group: Record<string, string> = {};

      groupKeys.forEach((key: string, index: number): void => {
        group[key] = String(row[`g${index}`] ?? "");
      });

      rows.push({
        group: group,
        value: value,
        at: at,
        ...(data.textAttributeKey
          ? { text: String(row["previousText"] ?? "") }
          : {}),
      });
    }

    return rows;
  }

  /**
   * One monitor's rows of one series over a window, newest first, at most
   * `limit` of them: the window an over-time filter judges
   * (EvaluateOverTime.readWindowRows) and the window a match history is
   * read from (CriteriaFilterMatchHistory). Each row carries its time, its
   * value and the attributes `readAttributeKeys` names, nothing else; a row
   * with no value is left out, as both readers leave it out.
   *
   * Every probe result reads one of these for each window its over-time
   * filters judge (EvaluateOverTime's OverTimeWindowReads), so this is the
   * read monitoring sends ClickHouse most.
   * It reads in one pass over the table's own sort key (projectId, name,
   * primaryEntityId, time), with those four conditions in PREWHERE: only
   * the rows of this monitor's series in the window go on to the WHERE,
   * so the attributes map - the widest column, about 450 bytes a row -
   * is read for them alone, not for the other series' rows the same
   * granules hold. A find through findBy read `_id` and sorted by it as a
   * tiebreaker, and so read the window's granules twice to page exactly
   * (toSortKeyPageBound), none of which a window needs. On ClickHouse 26.7,
   * 36 million rows of telemetry and monitor checks, a ten-minute window of
   * one monitor's step: 352 ms of CPU and 170 MiB read through findBy, 108
   * ms and 41 MiB with the step read from the map, 65 ms and 15 MiB with it
   * read from the monitorStepId column (#11581) - what the read costs with
   * no step filter at all (Tests/Server/Services/MetricServiceMonitorWindow
   * pins the statement).
   *
   * Each attribute filter is one of a fixed shape with its values bound
   * (appendMonitorCheckAttributeFilter), as a counted window's is, the step
   * by its column (readMonitorCheckRows).
   */
  public async readMonitorWindowRows(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    metricName: string;
    windowStart: Date;
    windowEnd: Date;
    /*
     * Rows whose attribute equals the value, or one of the values: a step
     * of a series (MonitorStepSeries), a disk, a match history's filter key.
     */
    attributes?: MonitorCheckAttributeFilter | undefined;
    // The attributes each row hands back, as its `attributes`: probeId.
    readAttributeKeys?: Array<string> | undefined;
    limit: number;
  }): Promise<Array<Metric>> {
    const limit: number = Math.floor(Number(data.limit));

    if (!Number.isSafeInteger(limit) || limit < 1) {
      throw new BadDataException(
        "A monitor's window is read up to a whole number of rows.",
      );
    }

    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;

    const readAttributeKeys: Array<string> = data.readAttributeKeys || [];

    const toStatement: (readsStepColumn: boolean) => Statement = (
      readsStepColumn: boolean,
    ): Statement => {
      const statement: Statement = SQL`SELECT time, value`;

      readAttributeKeys.forEach((key: string, index: number): void => {
        statement
          .append(
            SQL`, attributes[${{ value: key, type: TableColumnType.Text }}]`,
          )
          .append(` AS attribute${index}`);
      });

      statement
        .append(` FROM ${databaseName}.${this.model.tableName}`)
        .append(
          SQL` PREWHERE projectId = ${{
            value: data.projectId.toString(),
            type: TableColumnType.ObjectID,
          }} AND name = ${{
            value: data.metricName,
            type: TableColumnType.Text,
          }} AND primaryEntityId = ${{
            value: data.monitorId.toString(),
            type: TableColumnType.ObjectID,
          }} AND time >= ${{
            value: data.windowStart,
            type: TableColumnType.DateTime64,
          }} AND time <= ${{
            value: data.windowEnd,
            type: TableColumnType.DateTime64,
          }}`,
        )
        .append(` WHERE isNotNull(value)`);

      MetricService.appendMonitorCheckAttributeFilter({
        statement: statement,
        attributes: data.attributes,
        readsStepColumn: readsStepColumn,
      });

      return statement
        .append(this.getRetentionReadFilter())
        .append(
          SQL` ORDER BY time DESC LIMIT ${{
            value: limit,
            type: TableColumnType.Number,
          }}`,
        )
        .append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));
    };

    const rows: Array<JSONObject> = (
      await this.readMonitorCheckRows({
        attributes: data.attributes,
        readAttributeKeys: readAttributeKeys,
        toStatement: toStatement,
      })
    ).map((row: JSONObject): JSONObject => {
      const item: JSONObject = {
        time: row["time"],
        value: row["value"],
      };

      if (readAttributeKeys.length > 0) {
        const attributes: JSONObject = {};

        readAttributeKeys.forEach((key: string, index: number): void => {
          const value: unknown = row[`attribute${index}`];

          // A map reads a missing key as "": the row has no such attribute.
          if (value !== undefined && value !== null && value !== "") {
            attributes[key] = String(value);
          }
        });

        item["attributes"] = attributes;
      }

      return item;
    });

    return AnalyticsBaseModel.fromJSONArray<Metric>(rows, Metric);
  }

  /**
   * Computes over-time window aggregates directly in ClickHouse SQL
   * (`count`, `avg`, `sum`, `min`, `max`, `quantileExactInclusive`, `countIf`,
   * `min(time)`, `max(time)`) instead of transferring up to 10,000 raw rows
   * into Node.js (#10823, #11746).
   *
   * Scans the table's sort key in PREWHERE (projectId, name, primaryEntityId,
   * time), uses the `monitorStepId` column when filtering only by step so the
   * wide `attributes` map is never decoded, and returns a single aggregated
   * row covering the ENTIRE window regardless of sample count.
   */
  public async aggregateMonitorWindow(data: {
    projectId: ObjectID;
    monitorId: ObjectID;
    metricName: string;
    windowStart: Date;
    windowEnd: Date;
    attributes?: MonitorCheckAttributeFilter | undefined;
    /*
     * Optional percentile in [0, 100] (e.g. 95 for P95). When provided,
     * ClickHouse computes `quantileExactInclusive(level)(assumeNotNull(value))`
     * matching CompareCriteria.getPercentileOf's linear rank interpolation.
     */
    percentile?: number | undefined;
    /*
     * Optional comparison condition for `countIf(...)` (used by AnyValue /
     * AllValues equality / inequality checks such as `statusCode != 200`).
     */
    condition?: MonitorCheckCondition | undefined;
    /*
     * When true (rare: AllValues on a monitor with no monitoringInterval),
     * also computes the widest consecutive timestamp gap in milliseconds inside
     * ClickHouse so cadence inference never needs raw rows.
     */
    includeWidestGap?: boolean | undefined;
  }): Promise<MonitorWindowAggregate> {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string = this.database.getDatasourceOptions().database!;

    let quantileLevel: number | null = null;
    if (data.percentile !== undefined) {
      const clamped: number =
        Number.isFinite(data.percentile) &&
        data.percentile > 0 &&
        data.percentile < 100
          ? data.percentile
          : 95;
      quantileLevel = clamped / 100;
    }

    let conditionOperator: string | null = null;
    if (data.condition) {
      const op: string | undefined =
        MONITOR_CHECK_CONDITION_OPERATORS[data.condition.comparison];
      if (!op || !Number.isFinite(data.condition.threshold)) {
        throw new BadDataException(
          "A window condition must compare against a finite number.",
        );
      }
      conditionOperator = op;
    }

    const toStatement: (readsStepColumn: boolean) => Statement = (
      readsStepColumn: boolean,
    ): Statement => {
      const statement: Statement = SQL`SELECT count() AS sampleCount, avg(assumeNotNull(value)) AS avgValue, sum(assumeNotNull(value)) AS sumValue, min(assumeNotNull(value)) AS minValue, max(assumeNotNull(value)) AS maxValue, min(time) AS firstAt, max(time) AS lastAt`;

      if (quantileLevel !== null) {
        statement.append(
          `, quantileExactInclusive(${quantileLevel})(assumeNotNull(value)) AS quantileValue`,
        );
      }

      if (conditionOperator !== null && data.condition) {
        const thresholdParam: { value: number; type: TableColumnType } = {
          value: data.condition.threshold,
          type: TableColumnType.Decimal,
        };
        statement
          .append(`, countIf(assumeNotNull(value) ${conditionOperator} `)
          .append(SQL`${thresholdParam}) AS matchCount`)
          .append(
            `, minIf(assumeNotNull(value), assumeNotNull(value) ${conditionOperator} `,
          )
          .append(SQL`${thresholdParam}) AS matchMinValue`)
          .append(
            `, maxIf(assumeNotNull(value), assumeNotNull(value) ${conditionOperator} `,
          )
          .append(SQL`${thresholdParam}) AS matchMaxValue`);
      }

      if (data.includeWidestGap) {
        statement.append(
          `, if(count() >= 2, arrayMax(arrayDifference(arraySort(groupArray(toUnixTimestamp64Milli(time))))), NULL) AS widestGapMs`,
        );
      }

      statement
        .append(` FROM ${databaseName}.${this.model.tableName}`)
        .append(
          SQL` PREWHERE projectId = ${{
            value: data.projectId.toString(),
            type: TableColumnType.ObjectID,
          }} AND name = ${{
            value: data.metricName,
            type: TableColumnType.Text,
          }} AND primaryEntityId = ${{
            value: data.monitorId.toString(),
            type: TableColumnType.ObjectID,
          }} AND time >= ${{
            value: data.windowStart,
            type: TableColumnType.DateTime64,
          }} AND time <= ${{
            value: data.windowEnd,
            type: TableColumnType.DateTime64,
          }}`,
        )
        .append(` WHERE isNotNull(value)`);

      MetricService.appendMonitorCheckAttributeFilter({
        statement: statement,
        attributes: data.attributes,
        readsStepColumn: readsStepColumn,
      });

      return statement
        .append(this.getRetentionReadFilter())
        .append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));
    };

    const rows: Array<JSONObject> = await this.readMonitorCheckRows({
      attributes: data.attributes,
      readAttributeKeys: [],
      toStatement: toStatement,
    });

    const row: JSONObject | undefined = rows[0];
    const sampleCount: number = Number(row?.["sampleCount"] || 0);

    if (!row || !Number.isFinite(sampleCount) || sampleCount <= 0) {
      return {
        sampleCount: 0,
        avgValue: null,
        sumValue: null,
        minValue: null,
        maxValue: null,
        quantileValue: null,
        matchCount: conditionOperator !== null ? 0 : null,
        matchMinValue: null,
        matchMaxValue: null,
        firstAt: null,
        lastAt: null,
        widestGapMs: null,
      };
    }

    const toFiniteNumberOrNull: (raw: unknown) => number | null = (
      raw: unknown,
    ): number | null => {
      if (raw === undefined || raw === null || raw === "") {
        return null;
      }
      const parsed: number = Number(raw);
      return Number.isFinite(parsed) ? parsed : null;
    };

    const matchCount: number | null =
      conditionOperator !== null
        ? toFiniteNumberOrNull(row["matchCount"])
        : null;

    return {
      sampleCount: sampleCount,
      avgValue: toFiniteNumberOrNull(row["avgValue"]),
      sumValue: toFiniteNumberOrNull(row["sumValue"]),
      minValue: toFiniteNumberOrNull(row["minValue"]),
      maxValue: toFiniteNumberOrNull(row["maxValue"]),
      quantileValue:
        quantileLevel !== null
          ? toFiniteNumberOrNull(row["quantileValue"])
          : null,
      matchCount: matchCount,
      matchMinValue:
        matchCount !== null && matchCount > 0
          ? toFiniteNumberOrNull(row["matchMinValue"])
          : null,
      matchMaxValue:
        matchCount !== null && matchCount > 0
          ? toFiniteNumberOrNull(row["matchMaxValue"])
          : null,
      firstAt: MetricService.readSummaryTime(row["firstAt"]),
      lastAt: MetricService.readSummaryTime(row["lastAt"]),
      widestGapMs: data.includeWidestGap
        ? toFiniteNumberOrNull(row["widestGapMs"])
        : null,
    };
  }

  /*
   * The rows of a monitor check read - readMonitorWindowRows,
   * summarizeMonitorChecks, readPreviousMonitorChecks - with its step
   * filtered by the monitorStepId column (#11581) when the step is all the
   * read takes from the attributes map (MonitorStepColumnReads
   * .filtersOnlyByStep): an over-time window then reads no part of the map.
   * A read that decodes the map anyway, for an attribute it filters by,
   * groups by or hands back (`readAttributeKeys`), reads the step from it
   * too, as before the column. When ClickHouse refuses the column, because a
   * table the read goes through has not been given it yet, the read is sent
   * again with the step read from the map, and so are the reads after it for
   * a while. Both read the same rows: the column holds what the map holds
   * under the step's key.
   */
  private async readMonitorCheckRows(data: {
    attributes: MonitorCheckAttributeFilter | undefined;
    readAttributeKeys: Array<string>;
    toStatement: (readsStepColumn: boolean) => Statement;
  }): Promise<Array<JSONObject>> {
    const readsStepColumn: boolean =
      MonitorStepColumnReads.filtersOnlyByStep({
        attributes: data.attributes,
        readAttributeKeys: data.readAttributeKeys,
      }) && this.monitorStepColumn.readsColumn();

    try {
      return await this.readRowsOf(data.toStatement(readsStepColumn));
    } catch (error) {
      if (
        !readsStepColumn ||
        !MonitorStepColumnReads.isMissingColumnError(error)
      ) {
        throw error;
      }

      this.monitorStepColumn.markRefused(error);

      return await this.readRowsOf(data.toStatement(false));
    }
  }

  private async readRowsOf(statement: Statement): Promise<Array<JSONObject>> {
    const dbResult: ResultSet<"JSON"> = await this.executeQuery(statement);
    const responseJSON: ResponseJSON<JSONObject> =
      await dbResult.json<JSONObject>();

    return responseJSON.data || [];
  }

  /*
   * The attribute filter of a monitor check read: each attribute equal to
   * its value, or to one of its values - "" for a row that does not have
   * the attribute, as a map reads a missing key. Every value a bound
   * parameter.
   *
   * With readsStepColumn, the step is read from the monitorStepId column
   * instead of attributes['monitorStepId'] (#11581): what the map holds under
   * the key, and "" where it holds nothing, read without the map - the
   * table's widest column - for the monitor's rows. A part stored before the
   * column was added reads it from the map, through its DEFAULT, until a
   * merge writes it out.
   */
  public static appendMonitorCheckAttributeFilter(data: {
    statement: Statement;
    attributes: MonitorCheckAttributeFilter | undefined;
    readsStepColumn?: boolean | undefined;
  }): void {
    for (const [key, value] of Object.entries(data.attributes || {})) {
      const readsColumn: boolean =
        Boolean(data.readsStepColumn) && key === MONITOR_STEP_ID_ATTRIBUTE;

      if (Array.isArray(value)) {
        /*
         * No value at all matches no row: never a filter left out, which
         * would read every row of the series.
         */
        if (value.length === 0) {
          data.statement.append(` AND 0`);
          continue;
        }

        if (readsColumn) {
          data.statement.append(` AND ${MONITOR_STEP_ID_COLUMN}`).append(
            SQL` IN ${{
              value: new Includes(value),
              type: TableColumnType.Text,
            }}`,
          );

          continue;
        }

        data.statement.append(
          SQL` AND attributes[${{
            value: key,
            type: TableColumnType.Text,
          }}] IN ${{
            value: new Includes(value),
            type: TableColumnType.Text,
          }}`,
        );

        continue;
      }

      if (readsColumn) {
        data.statement
          .append(` AND ${MONITOR_STEP_ID_COLUMN}`)
          .append(SQL` = ${{ value: value, type: TableColumnType.Text }}`);

        continue;
      }

      data.statement.append(
        SQL` AND attributes[${{
          value: key,
          type: TableColumnType.Text,
        }}] = ${{ value: value, type: TableColumnType.Text }}`,
      );
    }
  }

  // A DateTime64 as the JSON format writes it, read on UTC's clock.
  private static readSummaryTime(value: unknown): Date | null {
    if (value === undefined || value === null || value === "") {
      return null;
    }

    const text: string = String(value);
    // "2026-11-22 16:00:00.000000000", written with no zone: it is UTC.
    const isSpacedDate: boolean = SPACED_DATE.test(text);
    const hasZone: boolean = TIME_ZONE_SUFFIX.test(text);
    const at: Date = new Date(
      isSpacedDate && !hasZone ? `${text.replace(" ", "T")}Z` : text,
    );

    return isNaN(at.getTime()) ? null : at;
  }
}

/*
 * How a monitor check's value is compared, for summarizeMonitorChecks: one
 * of a fixed list of comparisons, with a number.
 */
export type MonitorCheckComparison = "gt" | "gte" | "lt" | "lte" | "eq" | "ne";

export interface MonitorCheckCondition {
  comparison: MonitorCheckComparison;
  threshold: number;
}

/*
 * Which rows of a monitor's series a check read takes, by their attributes:
 * each attribute equal to its value, or to one of its values ("" for a row
 * without the attribute) - a match history's filter key, a series' step.
 */
export type MonitorCheckAttributeFilter = Record<
  string,
  string | Array<string>
>;

const MONITOR_CHECK_CONDITION_OPERATORS: Record<
  MonitorCheckComparison,
  string
> = {
  gt: ">",
  gte: ">=",
  lt: "<",
  lte: "<=",
  eq: "=",
  ne: "!=",
};

// One group of a monitor's checks over a window, as summarizeMonitorChecks reads it.
export interface MonitorCheckSummaryRow {
  // Each grouped attribute's value in this group: "" when the rows have none.
  group: Record<string, string>;
  checkCount: number;
  matchCount: number;
  // How often the condition changed between two checks in a row.
  changeCount: number;
  firstAt: Date | null;
  lastAt: Date | null;
  firstMatched: boolean;
  lastMatched: boolean;
}

/*
 * One group's previous check of a monitor's series, as
 * readPreviousMonitorChecks reads it.
 */
export interface MonitorPreviousCheckRow {
  // Each grouped attribute's value in this group: "" when the rows have none.
  group: Record<string, string>;
  value: number;
  // When its row was written, on the server's clock.
  at: Date;
  /*
   * What the value stands for, in words, when the read asked for it
   * (textAttributeKey): a DNS answer beside its fingerprint.
   */
  text?: string | undefined;
}

// Aggregated statistics of one monitor series over a window (aggregateMonitorWindow).
export interface MonitorWindowAggregate {
  sampleCount: number;
  avgValue: number | null;
  sumValue: number | null;
  minValue: number | null;
  maxValue: number | null;
  quantileValue: number | null;
  matchCount: number | null;
  matchMinValue?: number | null | undefined;
  matchMaxValue?: number | null | undefined;
  firstAt: Date | null;
  lastAt: Date | null;
  widestGapMs: number | null;
}

export default new MetricService();
