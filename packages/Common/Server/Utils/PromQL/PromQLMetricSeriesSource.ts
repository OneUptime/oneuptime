import MetricService from "../../Services/MetricService";
import MetricTypeService from "../../Services/MetricTypeService";
import { MutableMetricService } from "../../Services/MutableMetricService";
import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import { getQuerySettings } from "../AnalyticsDatabase/QuerySettingsHelper";
import TelemetryReadScopeUtil, {
  TelemetryServiceFilter,
} from "../Telemetry/TelemetryReadScope";
import {
  DbJSONResponse,
  Results,
} from "../../Services/AnalyticsDatabaseService";
import MetricType from "../../../Models/DatabaseModels/MetricType";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../../Types/BaseDatabase/Includes";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  PROMQL_METRIC_NAME_LABEL,
  PromQLLabelMatcher,
  PromQLMatchType,
} from "../../../Utils/PromQL/PromQLAst";
import {
  PromQLSeries,
  PromQLSeriesSelection,
  PromQLSeriesSource,
} from "../../../Utils/PromQL/PromQLEngineTypes";
import PromQLError, {
  PromQLErrorType,
} from "../../../Utils/PromQL/PromQLError";
import {
  PromQLLabelsTest,
  compilePromQLMatchers,
} from "../../../Utils/PromQL/PromQLLabels";
import {
  PROMQL_LABEL_NAME_SQL_PATTERN,
  PromQLMetricRequest,
  PromQLStoredMetric,
  PromQLStoredMetricEntry,
  canonicalPromQLNamesOf,
  resolvePromQLMetricName,
  toPromQLStoredMetric,
} from "../../../Utils/PromQL/PromQLMetricNames";
import PromQLLabelOrigins from "../../../Utils/PromQL/PromQLLabelOrigins";
import { compilePromQLRegex } from "../../../Utils/PromQL/PromQLRegex";
import {
  keyForHost,
  keyForKubernetesCluster,
  keyForService,
} from "../../../Utils/Telemetry/EntityKey";
import { keyForContainer } from "../Telemetry/TelemetryEntity";
import {
  PromQLMetricRow,
  parsePromQLMetricRows,
  promQLSeriesFromRows,
} from "./PromQLMetricRows";

/*
 * Reads a project's metrics from ClickHouse for the PromQL engine
 * (issue #6796).
 *
 * Every read is the project's own: it filters on projectId first (the
 * table's leading sort key) and on the services the caller may read
 * (TelemetryReadAccess), so a PromQL query reaches exactly the rows the
 * Metrics explorer would show the same caller. A query never runs as SQL:
 * the engine hands this source selectors, and this source writes the SQL,
 * with every value bound as a parameter.
 */

// The most rows one selector may read before the query is refused.
export const PROMQL_DEFAULT_MAX_ROWS: number = 1000000;

// How long one read may run in ClickHouse.
export const PROMQL_QUERY_TIMEOUT_SECONDS: number = 30;

// Labels the series kind or the resource sets, never an attribute's.
const NOT_PUSHED_DOWN_LABELS: ReadonlySet<string> = new Set<string>([
  PROMQL_METRIC_NAME_LABEL,
  "le",
  "quantile",
  "job",
  "instance",
]);

const STORED_METRICS_CACHE_MS: number = 60 * 1000;

const storedMetricsCache: Map<
  string,
  { metrics: Array<PromQLStoredMetric>; expiresAt: number }
> = new Map();

/*
 * The metrics a project stores, from the metric catalog, kept for a
 * minute: each name with the unit and monotonicity its exporter declared,
 * which its Prometheus names carry (issue #7715). Read as root: the
 * catalog only decides which rows to read, and the rows themselves are
 * read through the caller's service scope.
 */
export const listStoredMetrics: (
  projectId: ObjectID,
) => Promise<Array<PromQLStoredMetric>> = async (
  projectId: ObjectID,
): Promise<Array<PromQLStoredMetric>> => {
  const key: string = projectId.toString();
  const cached:
    | { metrics: Array<PromQLStoredMetric>; expiresAt: number }
    | undefined = storedMetricsCache.get(key);

  if (cached && cached.expiresAt > Date.now()) {
    return cached.metrics;
  }

  const metricTypes: Array<MetricType> = await MetricTypeService.findBy({
    query: { projectId },
    select: { name: true, unit: true, isMonotonic: true },
    limit: LIMIT_PER_PROJECT,
    skip: 0,
    props: { isRoot: true },
  });

  const metrics: Array<PromQLStoredMetric> = [];

  for (const metricType of metricTypes) {
    const name: string = (metricType.name || "").toLowerCase();

    if (name.length === 0) {
      continue;
    }

    metrics.push({
      name,
      unit: metricType.unit || undefined,
      isMonotonic: metricType.isMonotonic === true,
    });
  }

  if (storedMetricsCache.size > 1000) {
    storedMetricsCache.clear();
  }

  storedMetricsCache.set(key, {
    metrics,
    expiresAt: Date.now() + STORED_METRICS_CACHE_MS,
  });

  return metrics;
};

/*
 * The stored metrics, and which of their series, a selector asks for. A
 * selector with a `__name__="x"` matcher means the metrics that name can
 * mean (resolvePromQLMetricName); any other selector means every stored
 * metric whose series' names its name matchers accept - each series under
 * the one name Prometheus gives it, with its unit (canonicalPromQLNamesOf),
 * so `{__name__=~"http_.+"}` never reads a series twice, under its name
 * with the unit and without it, and `{__name__!="x"}` leaves it out.
 */
export const resolvePromQLSelection: (
  matchers: Array<PromQLLabelMatcher>,
  storedMetrics: ReadonlyArray<PromQLStoredMetricEntry>,
) => Array<PromQLMetricRequest> = (
  matchers: Array<PromQLLabelMatcher>,
  storedMetrics: ReadonlyArray<PromQLStoredMetricEntry>,
): Array<PromQLMetricRequest> => {
  const nameMatchers: Array<PromQLLabelMatcher> = matchers.filter(
    (matcher: PromQLLabelMatcher): boolean => {
      return matcher.name === PROMQL_METRIC_NAME_LABEL;
    },
  );
  const equality: PromQLLabelMatcher | undefined = nameMatchers.find(
    (matcher: PromQLLabelMatcher): boolean => {
      return matcher.type === PromQLMatchType.Equal;
    },
  );

  if (equality) {
    return resolvePromQLMetricName(equality.value, storedMetrics);
  }

  const requests: Array<PromQLMetricRequest> = [];
  // The name matchers' patterns, compiled once for every stored name below.
  const acceptsName: PromQLLabelsTest = compilePromQLMatchers(nameMatchers);

  for (const entry of storedMetrics) {
    const metric: PromQLStoredMetric = toPromQLStoredMetric(entry);

    for (const { name, kind } of canonicalPromQLNamesOf(metric)) {
      if (acceptsName({ [PROMQL_METRIC_NAME_LABEL]: name })) {
        requests.push({ storedName: metric.name, kind, seriesName: name });
      }
    }
  }

  return requests;
};

/*
 * Lossless entity-key pushdown for `MetricItemV3` (bloom-indexed scalar
 * entity-key columns). Always includes `''` alongside derived keys so rows
 * ingested before the key columns existed (or carrying an unusual non-dot
 * key spelling) survive intact. `serviceEntityKey` folds `service.namespace`
 * into the hash, so it is pushed down only when BOTH `service.name` and
 * `service.namespace` are pinned with `=`.
 */
const appendEntityKeyPushdown: (
  statement: Statement,
  projectId: ObjectID,
  matchers: Array<PromQLLabelMatcher>,
) => void = (
  statement: Statement,
  projectId: ObjectID,
  matchers: Array<PromQLLabelMatcher>,
): void => {
  const projectIdStr: string = projectId.toString();
  const hostValues: Array<string> = [];
  const k8sClusterValues: Array<string> = [];
  const containerValues: Array<string> = [];
  let serviceNameValue: string | null = null;
  let serviceNamespaceValue: string | null = null;

  for (const matcher of matchers) {
    if (matcher.type !== PromQLMatchType.Equal || matcher.value.length === 0) {
      continue;
    }

    if (
      matcher.name === "resource_host_name" ||
      matcher.name === "resource.host.name"
    ) {
      hostValues.push(matcher.value);
    } else if (
      matcher.name === "resource_k8s_cluster_name" ||
      matcher.name === "resource.k8s.cluster.name"
    ) {
      k8sClusterValues.push(matcher.value);
    } else if (
      matcher.name === "resource_container_id" ||
      matcher.name === "resource.container.id"
    ) {
      containerValues.push(matcher.value);
    } else if (
      matcher.name === "resource_service_name" ||
      matcher.name === "resource.service.name"
    ) {
      serviceNameValue = matcher.value;
    } else if (
      matcher.name === "resource_service_namespace" ||
      matcher.name === "resource.service.namespace"
    ) {
      serviceNamespaceValue = matcher.value;
    }
  }

  const appendColumnKeys: (column: string, keys: Array<string>) => void = (
    column: string,
    keys: Array<string>,
  ): void => {
    const unique: Array<string> = Array.from(new Set([...keys, ""]));
    statement.append(` AND ${column} IN (`);
    statement.append(
      SQL`${{
        type: TableColumnType.Text,
        value: new Includes(unique),
      }}`,
    );
    statement.append(")");
  };

  if (hostValues.length > 0) {
    appendColumnKeys(
      "hostEntityKey",
      hostValues.map((value: string): string => {
        return keyForHost(projectIdStr, value);
      }),
    );
  }

  if (k8sClusterValues.length > 0) {
    appendColumnKeys(
      "k8sClusterEntityKey",
      k8sClusterValues.map((value: string): string => {
        return keyForKubernetesCluster(projectIdStr, value);
      }),
    );
  }

  if (containerValues.length > 0) {
    appendColumnKeys(
      "containerEntityKey",
      containerValues.map((value: string): string => {
        return keyForContainer(projectIdStr, value);
      }),
    );
  }

  if (serviceNameValue !== null && serviceNamespaceValue !== null) {
    appendColumnKeys("serviceEntityKey", [
      keyForService(projectIdStr, serviceNameValue, serviceNamespaceValue),
    ]);
  }
};

/*
 * Appends `(k = {name} OR replaceRegexpAll(k, '[^a-zA-Z0-9_]', '_') = {name})`
 * inside a ClickHouse array lambda.
 */
const appendNormalizedKeyMatch: (
  statement: Statement,
  labelName: string,
) => void = (statement: Statement, labelName: string): void => {
  statement.append(
    SQL`(k = ${{
      type: TableColumnType.Text,
      value: labelName,
    }} OR replaceRegexpAll(k, '`,
  );
  statement.append(PROMQL_LABEL_NAME_SQL_PATTERN);
  statement.append(
    SQL`', '_') = ${{
      type: TableColumnType.Text,
      value: labelName,
    }})`,
  );
};

/*
 * Tests whether a PromQL regex matcher matches the empty string `""` (which
 * represents an absent label in PromQL), or returns `null` when the pattern
 * is invalid (skip pushdown so PromQLEngine surfaces its own PromQLError).
 */
const regexMatchesEmpty: (pattern: string) => boolean | null = (
  pattern: string,
): boolean | null => {
  try {
    return compilePromQLRegex(pattern).test("");
  } catch {
    return null;
  }
};

/*
 * ClickHouse RE2 pattern equivalent to PromQL's full-string dotall match:
 * `\A` and `\z` stay anchored to the whole string even if `pattern` turns on
 * `(?m)`, and `(?s)` makes `.` match newlines, matching Prometheus'
 * `^(?s:<pattern>)$`.
 */
const toClickHouseAnchoredRegex: (pattern: string) => string = (
  pattern: string,
): string => {
  return `(?s)\\A(?:${pattern})\\z`;
};

/*
 * Attribute matchers ClickHouse can check before rows leave the server.
 * The JS PromQL engine checks every matcher again on the materialized
 * series, so every pushed-down predicate only has to be a lossless superset:
 *
 *   - `=` (non-empty): `has(mapValues(col), val)` short-circuits before the
 *     `replaceRegexpAll` key scan, then `arrayExists(...)` confirms the key.
 *   - `=` (empty): excludes rows carrying any non-empty attribute for that
 *     label (`NOT arrayExists(v != '' AND keyMatches)`).
 *   - `!=` (empty): keeps only rows carrying a non-empty attribute for that
 *     label (`arrayExists(v != '' AND keyMatches)`).
 *   - `!=` (non-empty): excludes rows where the sole non-empty matching
 *     attribute equals `val` (guarded by `has(mapValues(col), val)` and
 *     `arrayCount(...) = 1` so colliding keys that join with ';' survive).
 *   - `=~`: skipped when the regex matches `""` (absent labels match);
 *     otherwise requires a matching non-empty attribute (or colliding keys).
 *   - `!~`: when regex matches `""`, requires the label to be present;
 *     otherwise excludes rows where the sole non-empty matching attribute
 *     matches the regex.
 */
const appendAttributeMatchers: (
  statement: Statement,
  matchers: Array<PromQLLabelMatcher>,
  column: "attributes" | "latestAttributes",
) => void = (
  statement: Statement,
  matchers: Array<PromQLLabelMatcher>,
  column: "attributes" | "latestAttributes",
): void => {
  // The column is one of the two this file names, never a caller's.
  const keysAndValues: string = `mapKeys(${column}), mapValues(${column})`;

  for (const matcher of matchers) {
    if (NOT_PUSHED_DOWN_LABELS.has(matcher.name)) {
      continue;
    }

    if (matcher.type === PromQLMatchType.Equal) {
      if (matcher.value.length > 0) {
        statement.append(` AND has(mapValues(${column}), `);
        statement.append(
          SQL`${{
            type: TableColumnType.Text,
            value: matcher.value,
          }}) AND arrayExists((k, v) -> v = ${{
            type: TableColumnType.Text,
            value: matcher.value,
          }} AND `,
        );
        appendNormalizedKeyMatch(statement, matcher.name);
        statement.append(`, ${keysAndValues})`);
      } else {
        statement.append(` AND NOT arrayExists((k, v) -> v != '' AND `);
        appendNormalizedKeyMatch(statement, matcher.name);
        statement.append(`, ${keysAndValues})`);
      }
      continue;
    }

    if (matcher.type === PromQLMatchType.NotEqual) {
      if (matcher.value.length === 0) {
        statement.append(` AND arrayExists((k, v) -> v != '' AND `);
        appendNormalizedKeyMatch(statement, matcher.name);
        statement.append(`, ${keysAndValues})`);
      } else {
        statement.append(` AND NOT (has(mapValues(${column}), `);
        statement.append(
          SQL`${{
            type: TableColumnType.Text,
            value: matcher.value,
          }}) AND arrayExists((k, v) -> v = ${{
            type: TableColumnType.Text,
            value: matcher.value,
          }} AND `,
        );
        appendNormalizedKeyMatch(statement, matcher.name);
        statement.append(
          `, ${keysAndValues}) AND arrayCount((k, v) -> v != '' AND `,
        );
        appendNormalizedKeyMatch(statement, matcher.name);
        statement.append(`, ${keysAndValues}) = 1)`);
      }
      continue;
    }

    if (matcher.type === PromQLMatchType.RegexMatch) {
      const matchesEmpty: boolean | null = regexMatchesEmpty(matcher.value);
      if (matchesEmpty === null || matchesEmpty === true) {
        continue;
      }

      const re2Pattern: string = toClickHouseAnchoredRegex(matcher.value);
      statement.append(
        SQL` AND (arrayExists((k, v) -> v != '' AND match(v, ${{
          type: TableColumnType.Text,
          value: re2Pattern,
        }}) AND `,
      );
      appendNormalizedKeyMatch(statement, matcher.name);
      statement.append(
        `, ${keysAndValues}) OR arrayCount((k, v) -> v != '' AND `,
      );
      appendNormalizedKeyMatch(statement, matcher.name);
      statement.append(`, ${keysAndValues}) > 1)`);
      continue;
    }

    if (matcher.type === PromQLMatchType.RegexNoMatch) {
      const matchesEmpty: boolean | null = regexMatchesEmpty(matcher.value);
      if (matchesEmpty === null) {
        continue;
      }

      if (matchesEmpty === true) {
        statement.append(` AND arrayExists((k, v) -> v != '' AND `);
        appendNormalizedKeyMatch(statement, matcher.name);
        statement.append(`, ${keysAndValues})`);
      } else {
        const re2Pattern: string = toClickHouseAnchoredRegex(matcher.value);
        statement.append(
          SQL` AND NOT (arrayExists((k, v) -> v != '' AND match(v, ${{
            type: TableColumnType.Text,
            value: re2Pattern,
          }}) AND `,
        );
        appendNormalizedKeyMatch(statement, matcher.name);
        statement.append(
          `, ${keysAndValues}) AND arrayCount((k, v) -> v != '' AND `,
        );
        appendNormalizedKeyMatch(statement, matcher.name);
        statement.append(`, ${keysAndValues}) = 1)`);
      }
    }
  }
};

// The whole second the `time` column holds for a time in milliseconds.
const toWholeSecond: (timeMs: number) => Date = (timeMs: number): Date => {
  return new Date(Math.floor(timeMs / 1000) * 1000);
};

export interface PromQLMetricRowsStatementData {
  projectId: ObjectID;
  storedNames: Array<string>;
  // Rows after this time are read...
  startTimeMs: number;
  // ...up to and with this one.
  endTimeMs: number;
  serviceFilter: TelemetryServiceFilter;
  matchers: Array<PromQLLabelMatcher>;
  limit: number;
}

/*
 * Each column of a series' points, as a list in the order of its points
 * (`points`, below): the point's time, value, count and sum, then its
 * histogram's bucket counts and bounds and its summary's quantiles and
 * values - a list a point, sent only for a series one of whose points has
 * any, so a gauge or a sum sends none.
 */
const SERIES_POINT_COLUMNS: string = [
  "arrayMap(p -> p.1, points) AS timestampsMs",
  "arrayMap(p -> p.2, points) AS values",
  "arrayMap(p -> p.3, points) AS counts",
  "arrayMap(p -> p.4, points) AS sums",
  "if(arrayExists(p -> notEmpty(p.5), points), arrayMap(p -> p.5, points), []) AS bucketCounts",
  "if(arrayExists(p -> notEmpty(p.6), points), arrayMap(p -> p.6, points), []) AS explicitBounds",
  "if(arrayExists(p -> notEmpty(p.7), points), arrayMap(p -> p.7, points), []) AS summaryQuantiles",
  "if(arrayExists(p -> notEmpty(p.8), points), arrayMap(p -> p.8, points), []) AS summaryValues",
].join(", ");

/*
 * The SELECT for a selector's points in the metric table, a row per series
 * (#12691). The points are read as they always were - the window's, at
 * most `limit` of them - and grouped by the series they are stored as:
 * name, point type, temporality and attributes. Each series' attributes
 * are sent once, not with every point, and each of its points' columns as
 * a list (SERIES_POINT_COLUMNS), oldest first; parsePromQLMetricRows reads
 * them back into points that share the series' attributes. A point is a
 * tuple until then: a list of a Nullable column would leave out its NULLs,
 * a stale marker's value and count.
 *
 * A 3-hour range query over 768 request counters reads 568,320 points: as
 * a row each, with six attributes, its answer was 329 MB of JSON for Node
 * to parse, and with sixteen, 587 MB - past the longest string V8 holds,
 * so the read failed whatever the time it was given.
 *
 * `time` holds whole seconds, so the window is widened to them here and
 * narrowed to the millisecond, from timeUnixNano, when the rows become
 * series.
 */
export const buildPromQLMetricRowsStatement: (
  data: PromQLMetricRowsStatementData,
) => Statement = (data: PromQLMetricRowsStatementData): Statement => {
  const statement: Statement = SQL`SELECT name, metricPointType, aggregationTemporality, attributes, `;
  statement.append(SERIES_POINT_COLUMNS);
  statement.append(
    " FROM (SELECT name, metricPointType, aggregationTemporality, attributes, arraySort(p -> p.1, groupArray((timestampMs, value, count, sum, bucketCounts, explicitBounds, summaryQuantiles, summaryValues))) AS points FROM (",
  );
  statement.append(
    SQL`SELECT name, metricPointType, aggregationTemporality, attributes, if(timeUnixNano > 0, toInt64(intDiv(timeUnixNano, 1000000)), toUnixTimestamp64Milli(time)) AS timestampMs, value, count, sum, bucketCounts, explicitBounds, summaryQuantiles, summaryValues FROM ${AnalyticsTableName.Metric} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND name IN (${{
      type: TableColumnType.Text,
      value: new Includes(data.storedNames),
    }}) AND time >= ${{
      type: TableColumnType.DateTime64,
      value: toWholeSecond(data.startTimeMs),
    }} AND time <= ${{
      type: TableColumnType.DateTime64,
      value: toWholeSecond(data.endTimeMs),
    }}`,
  );

  // Rows past their retention stay on disk until the midnight after it.
  statement.append(" AND retentionDate >= now()");
  TelemetryReadScopeUtil.appendServiceFilter(statement, data.serviceFilter);
  appendEntityKeyPushdown(statement, data.projectId, data.matchers);
  appendAttributeMatchers(statement, data.matchers, "attributes");
  // The limit is on points, before they are grouped: what the read may hold.
  statement.append(
    SQL` LIMIT ${{ type: TableColumnType.Number, value: data.limit }}`,
  );
  statement.append(
    ") GROUP BY name, metricPointType, aggregationTemporality, attributes)",
  );
  statement.append(promQLReadSettings());

  return statement;
};

/*
 * The same read from the table that keeps incident, alert and maintenance
 * metrics, where a point can be rewritten: each point's latest version, and
 * not a deleted one.
 */
export const buildPromQLMutableMetricRowsStatement: (
  data: PromQLMetricRowsStatementData,
) => Statement = (data: PromQLMetricRowsStatementData): Statement => {
  /*
   * The inner query names each latest value apart from its column: an alias
   * named like the column would be what the inner WHERE reads, and an
   * aggregate cannot be filtered on there. The window is checked on the raw
   * rows first (any version in it) and on the latest version after.
   */
  const statement: Statement = SQL`SELECT name, latestPointType AS metricPointType, '' AS aggregationTemporality, latestAttributes AS attributes, if(latestTimeUnixNano > 0, toInt64(intDiv(latestTimeUnixNano, 1000000)), toUnixTimestamp64Milli(latestTime)) AS timestampMs, latestValue AS value FROM (SELECT name, primaryEntityId, metricPointId, argMax(metricPointType, version) AS latestPointType, argMax(attributes, version) AS latestAttributes, argMax(time, version) AS latestTime, argMax(timeUnixNano, version) AS latestTimeUnixNano, argMax(value, version) AS latestValue, argMax(isDeleted, version) AS latestDeleted, argMax(retentionDate, version) AS latestRetentionDate FROM ${AnalyticsTableName.MutableMetric} WHERE projectId = ${{
    type: TableColumnType.ObjectID,
    value: data.projectId,
  }} AND name IN (${{
    type: TableColumnType.Text,
    value: new Includes(data.storedNames),
  }}) AND time >= ${{
    type: TableColumnType.DateTime64,
    value: toWholeSecond(data.startTimeMs),
  }} AND time <= ${{
    type: TableColumnType.DateTime64,
    value: toWholeSecond(data.endTimeMs),
  }}`;

  TelemetryReadScopeUtil.appendServiceFilter(statement, data.serviceFilter);
  statement.append(
    SQL` GROUP BY name, primaryEntityId, metricPointId) WHERE latestDeleted = false AND latestRetentionDate >= now() AND latestTime >= ${{
      type: TableColumnType.DateTime64,
      value: toWholeSecond(data.startTimeMs),
    }} AND latestTime <= ${{
      type: TableColumnType.DateTime64,
      value: toWholeSecond(data.endTimeMs),
    }}`,
  );
  appendAttributeMatchers(statement, data.matchers, "latestAttributes");
  statement.append(
    SQL` LIMIT ${{ type: TableColumnType.Number, value: data.limit }}`,
  );
  statement.append(promQLReadSettings());

  return statement;
};

const promQLReadSettings: () => string = (): string => {
  return getQuerySettings({
    maxExecutionTimeInSeconds: PROMQL_QUERY_TIMEOUT_SECONDS,
    timeoutOverflowMode: "throw",
    boundScanMemory: true,
    additionalSettings: { optimize_move_to_prewhere: 1 },
  });
};

const readRowsFromClickhouse: (
  statement: Statement,
) => Promise<Array<JSONObject>> = async (
  statement: Statement,
): Promise<Array<JSONObject>> => {
  const result: Results = await MetricService.executeQuery(statement);
  const response: DbJSONResponse = await result.json<{
    data?: Array<JSONObject>;
  }>();

  return response.data || [];
};

export interface PromQLMetricSeriesSourceOptions {
  projectId: ObjectID;
  // The services the caller may read (TelemetryReadAccess.getServiceFilter).
  serviceFilter: TelemetryServiceFilter;
  maxRows?: number | undefined;
  // How rows are read; tests hand in their own.
  readRows?: ((statement: Statement) => Promise<Array<JSONObject>>) | undefined;
  /*
   * The metrics the project stores, by name or with their units; tests
   * hand in their own.
   */
  listStoredNames?: (() => Promise<Array<PromQLStoredMetricEntry>>) | undefined;
  /*
   * Where to record which attributes made each label of the rows it reads
   * (#10559): a PromQL monitor's check reads its series back to them, for
   * the links of what it opens. None elsewhere: the PromQL tab, the
   * Prometheus API and Grafana read labels only.
   */
  labelOrigins?: PromQLLabelOrigins | undefined;
}

export default class PromQLMetricSeriesSource implements PromQLSeriesSource {
  private readonly options: PromQLMetricSeriesSourceOptions;

  public constructor(options: PromQLMetricSeriesSourceOptions) {
    this.options = options;
  }

  private get maxRows(): number {
    return this.options.maxRows ?? PROMQL_DEFAULT_MAX_ROWS;
  }

  public async select(
    selection: PromQLSeriesSelection,
  ): Promise<Array<PromQLSeries>> {
    const storedMetrics: Array<PromQLStoredMetricEntry> = await (
      this.options.listStoredNames ||
      ((): Promise<Array<PromQLStoredMetricEntry>> => {
        return listStoredMetrics(this.options.projectId);
      })
    )();
    const requests: Array<PromQLMetricRequest> = resolvePromQLSelection(
      selection.matchers,
      storedMetrics,
    );

    if (requests.length === 0) {
      return [];
    }

    const names: Array<string> = Array.from(
      new Set<string>(
        requests.map((request: PromQLMetricRequest): string => {
          return request.storedName;
        }),
      ),
    );
    const mutableNames: Array<string> = names.filter(
      (name: string): boolean => {
        return MutableMetricService.isMutableMetricName(name);
      },
    );
    const regularNames: Array<string> = names.filter(
      (name: string): boolean => {
        return !MutableMetricService.isMutableMetricName(name);
      },
    );

    const readRows: (statement: Statement) => Promise<Array<JSONObject>> =
      this.options.readRows || readRowsFromClickhouse;
    const base: Omit<PromQLMetricRowsStatementData, "storedNames"> = {
      projectId: this.options.projectId,
      startTimeMs: selection.startTimeMs,
      endTimeMs: selection.endTimeMs,
      serviceFilter: this.options.serviceFilter,
      matchers: selection.matchers,
      // One more than allowed, to tell "exactly at the limit" from "over".
      limit: this.maxRows + 1,
    };

    const reads: Array<Promise<Array<JSONObject>>> = [];

    if (regularNames.length > 0) {
      reads.push(
        readRows(
          buildPromQLMetricRowsStatement({
            ...base,
            storedNames: regularNames,
          }),
        ),
      );
    }

    if (mutableNames.length > 0) {
      reads.push(
        readRows(
          buildPromQLMutableMetricRowsStatement({
            ...base,
            storedNames: mutableNames,
          }),
        ),
      );
    }

    const rows: Array<PromQLMetricRow> = [];

    // A row of the metric table's read is a series, the mutable read's a point.
    for (const batch of await Promise.all(reads)) {
      for (const row of batch) {
        for (const point of parsePromQLMetricRows(
          row as Record<string, unknown>,
        )) {
          rows.push(point);
        }
      }
    }

    if (rows.length > this.maxRows) {
      throw new PromQLError(
        `The query reads more than ${this.maxRows.toLocaleString("en-US")} metric points. Add label matchers, shorten the time range, or use a larger step.`,
        PromQLErrorType.Execution,
      );
    }

    return promQLSeriesFromRows({
      rows,
      requests,
      matchers: selection.matchers,
      startTimeMs: selection.startTimeMs,
      endTimeMs: selection.endTimeMs,
      labelOrigins: this.options.labelOrigins,
    });
  }
}
