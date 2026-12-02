import { EVERY_MINUTE } from "Common/Utils/CronTime";
import { getQuerySettings } from "Common/Server/Utils/AnalyticsDatabase/QuerySettingsHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import RunCron from "../../Utils/Cron";
import logger from "Common/Server/Utils/Logger";
import TraceRecordingRuleService from "Common/Server/Services/TraceRecordingRuleService";
import MetricService from "Common/Server/Services/MetricService";
import TelemetryUtil from "Common/Server/Utils/Telemetry/Telemetry";
import TraceRecordingRule from "Common/Models/DatabaseModels/TraceRecordingRule";
import MetricType from "Common/Models/DatabaseModels/MetricType";
import TraceRecordingRuleDefinition, {
  TraceRecordingRuleAttributeFilter,
  TraceRecordingRuleDefinitionUtil,
  TraceRecordingRuleSource,
} from "Common/Types/Trace/TraceRecordingRuleDefinition";
import TraceAggregationType from "Common/Types/Trace/TraceAggregationType";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import { MetricPointType } from "Common/Models/AnalyticsModels/Metric";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import { JSONObject } from "Common/Types/JSON";
import {
  evaluate,
  parse as parseExpression,
  type Node as ExpressionNode,
  type ParseError,
  type ParseResult,
} from "Common/Utils/Metrics/RecordingRuleExpression";

/*
 * Trace recording rules — mirror of Metrics/ComputeRecordingRules but source
 * rows come from SpanItemV3 with span-specific aggregations (count, error
 * count, duration percentiles), and the output is still a Metric row so the
 * rest of the system (dashboards, alerts) can use derived values like any
 * other metric.
 */

type PerGroupBindings = Map<string, Record<string, number>>;

interface EvaluatedTraceRuleBatch {
  rule: TraceRecordingRule;
  outRows: Array<JSONObject>;
}

// Match the metrics worker: 30s lag lets late-arriving spans land in-bucket.
const EVALUATION_LAG_SECONDS: number = 30;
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
  "Traces:ComputeRecordingRules",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    try {
      const now: Date = OneUptimeDate.getCurrentDate();
      const endTime: Date = startOfMinute(
        OneUptimeDate.addRemoveSeconds(now, -EVALUATION_LAG_SECONDS),
      );
      const startTime: Date = OneUptimeDate.addRemoveMinutes(endTime, -1);

      const concurrency: number = getRuleConcurrency();
      let skip: number = 0;

      while (!deadline.hasPassed()) {
        const rules: Array<TraceRecordingRule> =
          await TraceRecordingRuleService.findBy({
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
            },
            props: { isRoot: true },
          });

        if (rules.length === 0) {
          break;
        }

        logger.debug(
          `Traces:ComputeRecordingRules: evaluating ${rules.length} enabled rule(s) (skip=${skip})`,
        );

        await evaluateAndFlushRules({
          rules,
          startTime,
          endTime,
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
        `Traces:ComputeRecordingRules cron failed: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  },
);

async function evaluateAndFlushRules(args: {
  rules: Array<TraceRecordingRule>;
  startTime: Date;
  endTime: Date;
  concurrency: number;
  deadline: JobDeadline;
}): Promise<void> {
  const { rules, startTime, endTime, concurrency, deadline } = args;
  let pendingBatches: Array<EvaluatedTraceRuleBatch> = [];
  let pendingRowCount: number = 0;

  for (let offset: number = 0; offset < rules.length; offset += concurrency) {
    if (deadline.hasPassed()) {
      logger.debug(
        "Traces:ComputeRecordingRules: stopping early because job deadline passed.",
      );
      break;
    }

    const chunk: Array<TraceRecordingRule> = rules.slice(
      offset,
      offset + concurrency,
    );

    const evaluated: Array<EvaluatedTraceRuleBatch | null> = await Promise.all(
      chunk.map(
        async (
          rule: TraceRecordingRule,
        ): Promise<EvaluatedTraceRuleBatch | null> => {
          try {
            return await evaluateRuleForBucket({ rule, startTime, endTime });
          } catch (err) {
            logger.error(
              `Trace recording rule ${rule._id} for project ${rule.projectId?.toString() ?? "?"} failed: ${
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
        await flushEvaluatedBatches(pendingBatches, startTime);
        pendingBatches = [];
        pendingRowCount = 0;
      }
    }
  }

  if (pendingBatches.length > 0) {
    await flushEvaluatedBatches(pendingBatches, startTime);
  }
}

async function flushEvaluatedBatches(
  batches: Array<EvaluatedTraceRuleBatch>,
  startTime: Date,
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
      logger.error(
        `Trace recording rule ${batch.rule._id} for project ${batch.rule.projectId?.toString() ?? "?"} failed: ${message}`,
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
   * fail a bucket already written.
   */
  for (const batch of batches) {
    const rule: TraceRecordingRule = batch.rule;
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
      `Trace recording rule ${rule._id?.toString() ?? "?"} wrote ${batch.outRows.length} derived row(s) for bucket ${startTime.toISOString()}`,
    );
  }
}

async function evaluateRuleForBucket(args: {
  rule: TraceRecordingRule;
  startTime: Date;
  endTime: Date;
}): Promise<EvaluatedTraceRuleBatch | null> {
  const { rule, startTime, endTime } = args;

  if (!rule.projectId || !rule.outputMetricName || !rule.definition) {
    return null;
  }

  let def: TraceRecordingRuleDefinition;
  const raw: unknown = rule.definition as unknown;
  if (typeof raw === "string") {
    try {
      def = JSON.parse(raw) as TraceRecordingRuleDefinition;
    } catch (err) {
      logger.warn(
        `Trace recording rule ${rule._id} has unparseable definition JSON: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
      return null;
    }
  } else {
    def = raw as TraceRecordingRuleDefinition;
  }
  if (!def.sources || def.sources.length === 0 || !def.expression) {
    return null;
  }

  const parsed: ParseResult | ParseError = parseExpression(def.expression);
  if (!parsed.ok) {
    logger.warn(
      `Trace recording rule ${rule._id} has invalid expression "${def.expression}": ${parsed.error}`,
    );
    return null;
  }
  const ast: ExpressionNode = parsed.ast;

  const bindingsByGroup: PerGroupBindings = new Map();

  for (const source of def.sources) {
    const rows: Array<{ group: string; value: number }> = await runSourceQuery({
      projectId: rule.projectId,
      source,
      startTime,
      endTime,
      ...(def.groupByAttribute
        ? { groupByAttribute: def.groupByAttribute }
        : {}),
    });

    for (const row of rows) {
      let bucket: Record<string, number> | undefined = bindingsByGroup.get(
        row.group,
      );
      if (!bucket) {
        bucket = {};
        bindingsByGroup.set(row.group, bucket);
      }
      bucket[source.alias] = row.value;
    }
  }

  if (bindingsByGroup.size === 0) {
    return null;
  }

  const outRows: Array<JSONObject> = [];
  for (const [groupValue, bindings] of bindingsByGroup.entries()) {
    const result: number | null = evaluate(ast, bindings);
    if (result === null) {
      continue;
    }
    outRows.push(
      buildDerivedMetricRow({
        rule,
        groupAttribute: def.groupByAttribute,
        groupValue,
        value: result,
        bucketStart: startTime,
      }),
    );
  }

  if (outRows.length === 0) {
    return null;
  }

  return { rule, outRows };
}

async function runSourceQuery(args: {
  projectId: ObjectID;
  source: TraceRecordingRuleSource;
  startTime: Date;
  endTime: Date;
  groupByAttribute?: string;
}): Promise<Array<{ group: string; value: number }>> {
  const { projectId, source, startTime, endTime, groupByAttribute } = args;

  const aggregateSql: string = toSpanAggregateSql(source.aggregationType);

  const projectIdStr: string = projectId.toString();
  const startIso: string = OneUptimeDate.toClickhouseDateTime64(startTime);
  const endIso: string = OneUptimeDate.toClickhouseDateTime64(endTime);

  const esc: (s: string) => string = (s: string): string => {
    return s.replace(/\\/g, "\\\\").replace(/'/g, "\\'");
  };

  const filters: Array<string> = [];

  if (source.spanNameRegex) {
    /*
     * Basic regex guard — ClickHouse match() with user input. Input is
     * rule-author controlled, not end-user.
     */
    filters.push(`match(name, '${esc(source.spanNameRegex)}')`);
  }

  if (source.spanKind) {
    filters.push(`kind = '${esc(source.spanKind)}'`);
  }

  if (source.onlyErrors) {
    filters.push(`statusCode = 2`);
  }

  // Multi-filter array + legacy single pair, ANDed (e.g. route AND tenant).
  /*
   * Index-friendly attribute matching (#11741):
   *  - Prefix with `has(mapValues(attributes), value)` (when non-empty) so
   *    SpanItemV3's `idx_attribute_values` bloom filter prunes granules that
   *    do not carry the value at all.
   *  - Try exact-key `has(attributeKeys, key) AND attributes[key] = value`
   *    first (O(1) map lookup without lowercasing every key).
   *  - Fall back to case-insensitive `arrayExists(lowerUTF8(k) = ...)` so
   *    mixed-case OTel attribute keys still match the explorer.
   */
  const attributeFilters: Array<TraceRecordingRuleAttributeFilter> =
    TraceRecordingRuleDefinitionUtil.getSourceAttributeFilters(source);
  for (const attributeFilter of attributeFilters) {
    const escapedKey: string = esc(attributeFilter.key);
    const escapedValue: string = esc(attributeFilter.value);
    const valueIndexGuard: string =
      attributeFilter.value.length > 0
        ? `has(mapValues(attributes), '${escapedValue}') AND `
        : "";
    filters.push(
      `(${valueIndexGuard}((has(attributeKeys, '${escapedKey}') AND attributes['${escapedKey}'] = '${escapedValue}') OR arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8('${escapedKey}') AND v = '${escapedValue}', mapKeys(attributes), mapValues(attributes))))`,
    );
  }

  const filterSql: string =
    filters.length > 0 ? `AND ${filters.join(" AND ")}` : "";

  let groupSqlSelect: string = "'' AS groupKey";
  let groupSqlGroupBy: string = "";
  if (groupByAttribute) {
    groupSqlSelect = `attributes['${esc(groupByAttribute)}'] AS groupKey`;
    groupSqlGroupBy = "GROUP BY groupKey";
  }

  const sql: string = `
    SELECT ${groupSqlSelect}, ${aggregateSql} AS value
    FROM oneuptime.SpanItemV3
    WHERE projectId = '${esc(projectIdStr)}'
      AND startTime >= toDateTime64('${startIso}', 9)
      AND startTime < toDateTime64('${endIso}', 9)
      ${filterSql}
    ${groupSqlGroupBy}
    ${getQuerySettings({ maxExecutionTimeInSeconds: 60, additionalSettings: { max_threads: 4 } })}
  `;

  const resultSet: {
    json: () => Promise<{
      data: Array<{ groupKey: string; value: number | string }>;
    }>;
  } = (await MetricService.executeQuery(sql)) as unknown as {
    json: () => Promise<{
      data: Array<{ groupKey: string; value: number | string }>;
    }>;
  };

  const parsedResult: {
    data: Array<{ groupKey: string; value: number | string }>;
  } = await resultSet.json();

  const out: Array<{ group: string; value: number }> = [];
  for (const row of parsedResult.data) {
    const n: number =
      typeof row.value === "number" ? row.value : Number(row.value);
    if (!Number.isFinite(n)) {
      continue;
    }
    out.push({ group: row.groupKey ?? "", value: n });
  }
  return out;
}

function toSpanAggregateSql(type: TraceAggregationType): string {
  switch (type) {
    case TraceAggregationType.Count:
      return "count()";
    case TraceAggregationType.ErrorCount:
      return "countIf(statusCode = 2)";
    case TraceAggregationType.AvgDurationSeconds:
      return "avg(durationUnixNano) / 1e9";
    case TraceAggregationType.P50DurationSeconds:
      return "quantile(0.5)(durationUnixNano) / 1e9";
    case TraceAggregationType.P90DurationSeconds:
      return "quantile(0.9)(durationUnixNano) / 1e9";
    case TraceAggregationType.P95DurationSeconds:
      return "quantile(0.95)(durationUnixNano) / 1e9";
    case TraceAggregationType.P99DurationSeconds:
      return "quantile(0.99)(durationUnixNano) / 1e9";
    case TraceAggregationType.MaxDurationSeconds:
      return "max(durationUnixNano) / 1e9";
    case TraceAggregationType.MinDurationSeconds:
      return "min(durationUnixNano) / 1e9";
    default:
      return "count()";
  }
}

function buildDerivedMetricRow(args: {
  rule: TraceRecordingRule;
  groupAttribute: string | undefined;
  groupValue: string;
  value: number;
  bucketStart: Date;
}): JSONObject {
  const { rule, groupAttribute, groupValue, value, bucketStart } = args;

  const attributes: Record<string, string> = {
    "oneuptime.derived.trace_rule_id": rule._id?.toString() ?? "",
  };
  if (groupAttribute && groupValue !== "") {
    attributes[groupAttribute] = groupValue;
  }

  const now: Date = OneUptimeDate.getCurrentDate();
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
    `Written every minute by the trace recording rule "${ruleName}".`;

  return metricType;
}

function startOfMinute(d: Date): Date {
  const r: Date = new Date(d.getTime());
  r.setSeconds(0, 0);
  return r;
}
