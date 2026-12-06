import { EVERY_MINUTE } from "Common/Utils/CronTime";
import { getQuerySettings } from "Common/Server/Utils/AnalyticsDatabase/QuerySettingsHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import RunCron from "../../Utils/Cron";
import logger from "Common/Server/Utils/Logger";
import MetricRecordingRuleService from "Common/Server/Services/MetricRecordingRuleService";
import MetricService from "Common/Server/Services/MetricService";
import TelemetryUtil from "Common/Server/Utils/Telemetry/Telemetry";
import MetricRecordingRule from "Common/Models/DatabaseModels/MetricRecordingRule";
import MetricType from "Common/Models/DatabaseModels/MetricType";
import RecordingRuleDefinition, {
  RecordingRuleSource,
} from "Common/Types/Metrics/RecordingRuleDefinition";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import { MetricPointType } from "Common/Models/AnalyticsModels/Metric";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import { JSONObject } from "Common/Types/JSON";
import LogRecordingRuleWindowUtil, {
  LOG_RECORDING_RULE_MAX_CATCH_UP_IN_MINUTES,
  LogRecordingRuleWindow,
} from "Common/Utils/Telemetry/LogRecordingRuleWindow";
import {
  evaluate,
  parse as parseExpression,
  type Node as ExpressionNode,
  type ParseError,
  type ParseResult,
} from "Common/Utils/Metrics/RecordingRuleExpression";

/*
 * ClickHouse side: we reach into AnalyticsDatabaseService.executeQuery
 * (inherited by MetricService) to run the grouped aggregation per source.
 * Using SQL directly keeps the cron tight and avoids bending the existing
 * AggregateBy type (which is designed for charting, not rule-compute). The
 * table is named without a database, so it is read from the one the
 * connection uses (CLICKHOUSE_DATABASE), as every other read is.
 */

/*
 * WHICH MINUTES A RUN COMPUTES (#12159). Every minute, each rule computes
 * the 1-minute buckets since the last one it wrote, up to the newest that
 * has fully elapsed, with the log recording rules' watermark and bounds
 * (Common/Utils/Telemetry/LogRecordingRuleWindow): MetricRecordingRule.
 * computedUntil is the end of the last minute written. A run that does not
 * happen - the previous run still going, the worker restarting, a deploy,
 * a run stopped at its deadline - is caught up by the next one, as long as
 * the minutes are at most an hour old, a bounded number a run; and a run
 * claims its window with a compare-and-set on the watermark before it
 * queries anything, so two overlapping runs never write the same minute,
 * and hands it back when the query or the write fails. Each source is read
 * once for the whole window, grouped by minute.
 *
 * The empty string is used as the "no-group" group key when the rule has no
 * groupByAttribute set. A minute such a rule's query has no row for had no
 * points (#12648). A sum or a count of no points is 0, so the minute is bound
 * to 0. Any other aggregation of no points (an average, a percentile, a
 * minimum, a maximum) has no value, so the minute is left unbound and
 * nothing is written for it, as for a grouped rule, rather than a made-up
 * 0. A value ClickHouse answers as null (an aggregation over NaN, which its
 * JSON writes as null) has no value either.
 */

// What a source's query answers for one minute bucket and group.
interface SourcePoint {
  // The bucket's start, in milliseconds.
  bucketStart: number;
  group: string;
  // Null when ClickHouse answered something that is not a number.
  value: number | null;
}

// Per minute bucket (its start, in milliseconds): per group, alias -> value.
type PerBucketBindings = Map<number, Map<string, Record<string, number>>>;

interface EvaluatedMetricRuleBatch {
  rule: MetricRecordingRule;
  // The watermark the run found, to hand the window back to.
  computedUntil: Date | null;
  window: LogRecordingRuleWindow;
  outRows: Array<JSONObject>;
}

const DEFAULT_RECORDING_RULE_CONCURRENCY: number = 8;
const RECORDING_RULE_WRITE_BATCH_ROWS: number = 5_000;

function getRuleConcurrency(): number {
  const raw: string | undefined = process.env["RECORDING_RULE_CONCURRENCY"];
  if (!raw) {
    return DEFAULT_RECORDING_RULE_CONCURRENCY;
  }
  const parsed: number = Number(raw);
  if (!Number.isFinite(parsed) || parsed < 1) {
    return DEFAULT_RECORDING_RULE_CONCURRENCY;
  }
  return Math.floor(parsed);
}

RunCron(
  "Metrics:ComputeRecordingRules",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    try {
      const now: Date = OneUptimeDate.getCurrentDate();
      const concurrency: number = getRuleConcurrency();
      let skip: number = 0;

      while (!deadline.hasPassed()) {
        const rules: Array<MetricRecordingRule> =
          await MetricRecordingRuleService.findBy({
            query: { isEnabled: true },
            skip: skip,
            limit: LIMIT_MAX,
            select: {
              _id: true,
              projectId: true,
              name: true,
              description: true,
              outputMetricName: true,
              definition: true,
              computedUntil: true,
            },
            props: { isRoot: true },
          });

        if (rules.length === 0) {
          break;
        }

        logger.debug(
          `ComputeRecordingRules: evaluating ${rules.length} enabled rule(s) (skip=${skip})`,
        );

        await evaluateAndFlushRules({
          rules,
          now,
          concurrency,
          deadline,
        });

        if (rules.length < LIMIT_MAX) {
          break;
        }

        skip += rules.length;
      }
    } catch (err) {
      logger.error(
        `ComputeRecordingRules cron failed: ${err instanceof Error ? err.message : String(err)}`,
      );
      throw err;
    }
  },
);

async function evaluateAndFlushRules(args: {
  rules: Array<MetricRecordingRule>;
  now: Date;
  concurrency: number;
  deadline: JobDeadline;
}): Promise<void> {
  const { rules, now, concurrency, deadline } = args;
  let pendingBatches: Array<EvaluatedMetricRuleBatch> = [];
  let pendingRowCount: number = 0;

  for (let offset: number = 0; offset < rules.length; offset += concurrency) {
    if (deadline.hasPassed()) {
      logger.debug(
        "ComputeRecordingRules: stopping early because job deadline passed.",
      );
      break;
    }

    const chunk: Array<MetricRecordingRule> = rules.slice(
      offset,
      offset + concurrency,
    );

    const evaluated: Array<EvaluatedMetricRuleBatch | null> = await Promise.all(
      chunk.map(
        async (
          rule: MetricRecordingRule,
        ): Promise<EvaluatedMetricRuleBatch | null> => {
          try {
            return await computeRule({ rule, now });
          } catch (err) {
            logger.error(
              `Recording rule ${rule._id} for project ${rule.projectId?.toString() ?? "?"} failed: ${
                err instanceof Error ? err.message : String(err)
              }`,
            );
            return null;
          }
        },
      ),
    );

    for (const item of evaluated) {
      if (!item || item.outRows.length === 0) {
        continue;
      }
      pendingBatches.push(item);
      pendingRowCount += item.outRows.length;

      if (pendingRowCount >= RECORDING_RULE_WRITE_BATCH_ROWS) {
        await flushEvaluatedBatches(pendingBatches);
        pendingBatches = [];
        pendingRowCount = 0;
      }
    }
  }

  if (pendingBatches.length > 0) {
    await flushEvaluatedBatches(pendingBatches);
  }
}

async function flushEvaluatedBatches(
  batches: Array<EvaluatedMetricRuleBatch>,
): Promise<void> {
  const combinedRows: Array<JSONObject> = [];
  for (const batch of batches) {
    for (const row of batch.outRows) {
      combinedRows.push(row);
    }
  }

  if (combinedRows.length === 0) {
    return;
  }

  try {
    await MetricService.insertJsonRows(combinedRows);
  } catch (err) {
    const message: string = err instanceof Error ? err.message : String(err);
    for (const batch of batches) {
      await releaseWindow({
        ruleId: batch.rule.id!,
        computedUntil: batch.computedUntil,
        window: batch.window,
      });
      logger.error(
        `Recording rule ${batch.rule._id} for project ${batch.rule.projectId?.toString() ?? "?"} failed: ${message}`,
      );
    }
    return;
  }

  /*
   * Registering the name is what lists the output metric in the Metric
   * Explorer's and the Metrics monitor's metric pickers (they read MetricType
   * rows). Fire-and-forget, like the other derived-metric writers: the
   * catalogue is fenced by a cache and reconciles on the next run, so a slow
   * or failed index write must not hold up the rules after this one, nor
   * fail - and so hand back - a window already written.
   */
  for (const batch of batches) {
    const rule: MetricRecordingRule = batch.rule;
    TelemetryUtil.indexMetricNameServiceNameMap({
      projectId: rule.projectId!,
      metricNameServiceNameMap: {
        [rule.outputMetricName!]: buildOutputMetricType({
          outputMetricName: rule.outputMetricName!,
          ruleName: rule.name,
          ruleDescription: rule.description,
        }),
      },
    }).catch((err: Error) => {
      logger.error(err);
    });

    logger.debug(
      `Recording rule ${rule._id?.toString() ?? "?"} wrote ${batch.outRows.length} derived row(s) for ${batch.window.startTime.toISOString()} - ${batch.window.endTime.toISOString()}`,
    );
  }
}

async function computeRule(args: {
  rule: MetricRecordingRule;
  now: Date;
}): Promise<EvaluatedMetricRuleBatch | null> {
  const { rule, now } = args;

  if (
    !rule.id ||
    !rule.projectId ||
    !rule.outputMetricName ||
    !rule.definition
  ) {
    return null;
  }

  /*
   * The FormFieldSchemaType.JSON field in the Dashboard stores the value
   * JSON-encoded as a string inside the JSONB column, so we handle both
   * shapes defensively. A rule that cannot be evaluated is skipped, not
   * claimed: once it is fixed, its missed minutes are still within reach of
   * the catch-up.
   */
  let def: RecordingRuleDefinition;
  const raw: unknown = rule.definition as unknown;
  if (typeof raw === "string") {
    try {
      def = JSON.parse(raw) as RecordingRuleDefinition;
    } catch (err) {
      logger.warn(
        `Recording rule ${rule._id} has unparseable definition JSON: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
      return null;
    }
  } else {
    def = raw as RecordingRuleDefinition;
  }
  if (!def.sources || def.sources.length === 0 || !def.expression) {
    return null;
  }

  /*
   * Parse the expression once per rule evaluation — cheap, and lets us bail
   * early on bad input without touching ClickHouse.
   */
  const parsed: ParseResult | ParseError = parseExpression(def.expression);
  if (!parsed.ok) {
    logger.warn(
      `Recording rule ${rule._id} has invalid expression "${def.expression}": ${parsed.error}`,
    );
    return null;
  }

  const computedUntil: Date | null = rule.computedUntil || null;

  const window: LogRecordingRuleWindow | null =
    LogRecordingRuleWindowUtil.getWindow({ now, computedUntil });

  if (!window) {
    return null;
  }

  if (window.skippedMinutes > 0) {
    logger.warn(
      `Recording rule ${rule.id.toString()} last ran more than ${LOG_RECORDING_RULE_MAX_CATCH_UP_IN_MINUTES} minutes ago: ${window.skippedMinutes} minute(s) before ${window.startTime.toISOString()} were not computed.`,
    );
  }

  /*
   * Claim the window: the watermark moves only if it still holds what this
   * run read. Another run that got there first wins, and this one leaves
   * the window to it.
   */
  const claimed: boolean =
    await MetricRecordingRuleService.compareAndSetColumnsByIdWithoutHooks({
      id: rule.id,
      data: { computedUntil: window.endTime },
      expectedData: { computedUntil: computedUntil },
      skipUpdateDateColumn: true,
    });

  if (!claimed) {
    logger.debug(
      `Recording rule ${rule.id.toString()}: another run claimed the window ending ${window.endTime.toISOString()}.`,
    );
    return null;
  }

  try {
    return await computeWindow({
      rule,
      definition: def,
      ast: parsed.ast,
      computedUntil,
      window,
    });
  } catch (err) {
    await releaseWindow({ ruleId: rule.id, computedUntil, window });
    throw err;
  }
}

async function computeWindow(args: {
  rule: MetricRecordingRule;
  definition: RecordingRuleDefinition;
  ast: ExpressionNode;
  computedUntil: Date | null;
  window: LogRecordingRuleWindow;
}): Promise<EvaluatedMetricRuleBatch | null> {
  const { rule, definition, ast, computedUntil, window } = args;

  /*
   * Query each source separately and collect per-minute, per-group values.
   * For simple v1 volumes this is fine; if per-cron query count becomes the
   * bottleneck later, we can union them into one query.
   */
  const bindings: PerBucketBindings = new Map();

  for (const source of definition.sources) {
    const points: Array<SourcePoint> = await runSourceQuery({
      projectId: rule.projectId!,
      source,
      window,
      ...(definition.groupByAttribute
        ? { groupByAttribute: definition.groupByAttribute }
        : {}),
    });

    const answeredBuckets: Set<number> = new Set();

    for (const point of points) {
      answeredBuckets.add(point.bucketStart);

      if (point.value === null) {
        continue;
      }

      bind(bindings, point.bucketStart, point.group, source.alias, point.value);
    }

    // Ungrouped, a minute with no points sums or counts to 0; it has no other value.
    if (
      !definition.groupByAttribute &&
      isZeroOverNoPoints(source.aggregationType)
    ) {
      for (const bucketStart of LogRecordingRuleWindowUtil.getBucketStarts(
        window,
      )) {
        if (!answeredBuckets.has(bucketStart.getTime())) {
          bind(bindings, bucketStart.getTime(), "", source.alias, 0);
        }
      }
    }
  }

  if (bindings.size === 0) {
    return null;
  }

  /*
   * Evaluate the expression per minute and group. Skip groups with a
   * non-finite result (division by zero, missing binding, overflow) — we
   * don't want to write bad data points.
   */
  const outRows: Array<JSONObject> = [];
  const bucketStarts: Array<number> = Array.from(bindings.keys()).sort(
    (a: number, b: number): number => {
      return a - b;
    },
  );

  for (const bucketStart of bucketStarts) {
    for (const [groupValue, groupBindings] of bindings
      .get(bucketStart)!
      .entries()) {
      const result: number | null = evaluate(ast, groupBindings);
      if (result === null) {
        continue;
      }
      outRows.push(
        buildDerivedMetricRow({
          rule,
          groupAttribute: definition.groupByAttribute,
          groupValue,
          value: result,
          bucketStart: new Date(bucketStart),
        }),
      );
    }
  }

  if (outRows.length === 0) {
    return null;
  }

  return { rule, computedUntil, window, outRows };
}

/*
 * Whether an aggregation over no points is 0: a sum or a count. An average,
 * a percentile, a minimum or a maximum of no points has no value (#12648).
 */
function isZeroOverNoPoints(type: AggregationType): boolean {
  return type === AggregationType.Sum || type === AggregationType.Count;
}

function bind(
  bindings: PerBucketBindings,
  bucketStart: number,
  group: string,
  alias: string,
  value: number,
): void {
  let groups: Map<string, Record<string, number>> | undefined =
    bindings.get(bucketStart);
  if (!groups) {
    groups = new Map();
    bindings.set(bucketStart, groups);
  }

  let groupBindings: Record<string, number> | undefined = groups.get(group);
  if (!groupBindings) {
    groupBindings = {};
    groups.set(group, groupBindings);
  }

  groupBindings[alias] = value;
}

/*
 * Moves the watermark back to where this run found it, if it is still where
 * this run put it, so the next run computes the window again instead of
 * leaving a gap. Best effort: if it fails too, the window is lost - logged.
 */
async function releaseWindow(args: {
  ruleId: ObjectID;
  computedUntil: Date | null;
  window: LogRecordingRuleWindow;
}): Promise<void> {
  try {
    await MetricRecordingRuleService.compareAndSetColumnsByIdWithoutHooks({
      id: args.ruleId,
      data: { computedUntil: args.computedUntil },
      expectedData: { computedUntil: args.window.endTime },
      skipUpdateDateColumn: true,
    });
  } catch (err) {
    logger.error(
      `Recording rule ${args.ruleId.toString()} could not hand back the window ${args.window.startTime.toISOString()} - ${args.window.endTime.toISOString()}; those minutes will not be computed: ${
        err instanceof Error ? err.message : String(err)
      }`,
    );
  }
}

async function runSourceQuery(args: {
  projectId: ObjectID;
  source: RecordingRuleSource;
  window: LogRecordingRuleWindow;
  groupByAttribute?: string;
}): Promise<Array<SourcePoint>> {
  const { projectId, source, window, groupByAttribute } = args;

  const aggregateSql: string = toAggregateSql(source.aggregationType);

  /*
   * We build a plain SQL string with values escaped ourselves. Inputs are
   * tightly constrained (UUID projectId, validated metric name, ISO dates,
   * optional single-attribute key/value from the same user who authored the
   * rule). No untrusted end-user data reaches this path.
   */
  const projectIdStr: string = projectId.toString();
  const startIso: string = OneUptimeDate.toClickhouseDateTime64(
    window.startTime,
  );
  const endIso: string = OneUptimeDate.toClickhouseDateTime64(window.endTime);

  const esc: (s: string) => string = (s: string): string => {
    return s.replace(/\\/g, "\\\\").replace(/'/g, "\\'");
  };

  let filterSql: string = "";
  if (source.filterAttributeKey && source.filterAttributeValue) {
    const escapedKey: string = esc(source.filterAttributeKey);
    const escapedValue: string = esc(source.filterAttributeValue);
    filterSql = `AND has(attributeKeys, '${escapedKey}') AND attributes['${escapedKey}'] = '${escapedValue}'`;
  }

  let groupSqlSelect: string = "'' AS groupKey";
  let groupSqlGroupBy: string = "GROUP BY bucket";
  if (groupByAttribute) {
    groupSqlSelect = `attributes['${esc(groupByAttribute)}'] AS groupKey`;
    groupSqlGroupBy = "GROUP BY bucket, groupKey";
  }

  const sql: string = `
    SELECT toUnixTimestamp(toStartOfMinute(time)) AS bucket, ${groupSqlSelect}, ${aggregateSql} AS value
    FROM ${AnalyticsTableName.Metric}
    WHERE projectId = '${esc(projectIdStr)}'
      AND name = '${esc(source.metricName)}'
      AND time >= toDateTime64('${startIso}', 9)
      AND time < toDateTime64('${endIso}', 9)
      ${filterSql}
    ${groupSqlGroupBy}
    ${getQuerySettings({ maxExecutionTimeInSeconds: 60, additionalSettings: { max_threads: 4 } })}
  `;

  const resultSet: {
    json: () => Promise<{
      data: Array<SourceRow>;
    }>;
  } = (await MetricService.executeQuery(sql)) as unknown as {
    json: () => Promise<{
      data: Array<SourceRow>;
    }>;
  };

  const parsed: {
    data: Array<SourceRow>;
  } = await resultSet.json();

  return readSourcePoints(parsed.data, window);
}

interface SourceRow {
  bucket: number | string;
  groupKey: string;
  value: number | string | null;
}

/*
 * A row per minute and group, as the query answers it. A value that is not
 * a number is kept as null, to be left unbound: null itself (an aggregation
 * over NaN, which ClickHouse's JSON writes as null) is no value, never 0
 * (#12648).
 */
function readSourcePoints(
  rows: Array<SourceRow>,
  window: LogRecordingRuleWindow,
): Array<SourcePoint> {
  const out: Array<SourcePoint> = [];
  for (const row of rows) {
    const bucketStart: number = Number(row.bucket) * 1000;
    if (
      !Number.isFinite(bucketStart) ||
      bucketStart < window.startTime.getTime() ||
      bucketStart >= window.endTime.getTime()
    ) {
      continue;
    }
    out.push({
      bucketStart,
      group: row.groupKey ?? "",
      value: readValue(row.value),
    });
  }
  return out;
}

// A row's value, or null when ClickHouse answered something that is not a number.
function readValue(value: number | string | null | undefined): number | null {
  if (value === null || value === undefined || value === "") {
    return null;
  }
  const n: number = typeof value === "number" ? value : Number(value);
  return Number.isFinite(n) ? n : null;
}

function toAggregateSql(type: AggregationType): string {
  switch (type) {
    case AggregationType.Sum:
      return "sum(value)";
    case AggregationType.Avg:
      return "avg(value)";
    case AggregationType.Count:
      return "count()";
    case AggregationType.Max:
      return "max(value)";
    case AggregationType.Min:
      return "min(value)";
    /*
     * Percentile recording rules materialize against the per-row `value`
     * column. For Sum/Gauge metrics this is the right thing. For
     * histograms it gives a percentile-of-aggregated-value rather than a
     * percentile-of-distribution; users who want bucket-derived
     * percentiles in materialized rules should pre-flatten with
     * MetricService's percentile aggregation instead.
     */
    case AggregationType.P50:
      return "quantile(0.5)(value)";
    case AggregationType.P75:
      return "quantile(0.75)(value)";
    case AggregationType.P90:
      return "quantile(0.9)(value)";
    case AggregationType.P95:
      return "quantile(0.95)(value)";
    case AggregationType.P99:
      return "quantile(0.99)(value)";
  }
}

function buildDerivedMetricRow(args: {
  rule: MetricRecordingRule;
  groupAttribute: string | undefined;
  groupValue: string;
  value: number;
  bucketStart: Date;
}): JSONObject {
  const { rule, groupAttribute, groupValue, value, bucketStart } = args;

  const attributes: Record<string, string> = {
    "oneuptime.derived.rule_id": rule._id?.toString() ?? "",
  };
  if (groupAttribute && groupValue !== "") {
    attributes[groupAttribute] = groupValue;
  }

  const now: Date = OneUptimeDate.getCurrentDate();
  /*
   * Derived rows inherit project default retention since they may span
   * many services. 15 days matches the Service default.
   */
  const retentionDate: Date = OneUptimeDate.addRemoveDurationInDays(now, 15);

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    projectId: rule.projectId!.toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(now),
    time: OneUptimeDate.toClickhouseDateTime(bucketStart),
    timeUnixNano: (bucketStart.getTime() * 1_000_000).toString(),
    primaryEntityType: ServiceType.OpenTelemetry,
    name: rule.outputMetricName,
    metricPointType: MetricPointType.Gauge,
    value: value,
    attributes: attributes,
    attributeKeys: Object.keys(attributes).sort(),
    retentionDate: OneUptimeDate.toClickhouseDateTime(retentionDate),
  };
}

/*
 * The catalogue entry for the output metric. As for log recording rules, the
 * rule's own description, when it has one, describes the metric; otherwise
 * the entry says which rule writes it.
 */
function buildOutputMetricType(args: {
  outputMetricName: string;
  ruleName: string | undefined;
  ruleDescription: string | undefined;
}): MetricType {
  const metricType: MetricType = new MetricType();
  metricType.name = args.outputMetricName;

  const ruleName: string =
    (args.ruleName || "").trim() || args.outputMetricName;

  metricType.description =
    (args.ruleDescription || "").trim() ||
    `Written every minute by the metric recording rule "${ruleName}".`;

  return metricType;
}
