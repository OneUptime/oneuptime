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
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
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
 * ClickHouse side: we reach into AnalyticsDatabaseService.executeQuery
 * (inherited by MetricService) to run the grouped aggregation per source.
 * Using SQL directly keeps the cron tight and avoids bending the existing
 * AggregateBy type (which is designed for charting, not rule-compute).
 */

/*
 * The empty string is used as the "no-group" group key when the rule has no
 * groupByAttribute set. We round source timestamps to the evaluation bucket
 * so a cron tick that arrives late still aggregates the full 1-minute slice.
 */

type PerGroupBindings = Map<string, Record<string, number>>;

interface EvaluatedMetricRuleBatch {
  rule: MetricRecordingRule;
  outRows: Array<JSONObject>;
}

/*
 * Evaluate-window lag: we wait this long before computing the window so late
 * data points (up to this amount late) still get included. Trades point
 * freshness for completeness. Kept small since a long lag defeats the point
 * of sub-minute cadence.
 */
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
  "Metrics:ComputeRecordingRules",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    try {
      /*
       * Compute one 1-minute bucket that ends EVALUATION_LAG_SECONDS ago,
       * rounded to the prior minute boundary.
       */
      const now: Date = OneUptimeDate.getCurrentDate();
      const endTime: Date = startOfMinute(
        OneUptimeDate.addRemoveSeconds(now, -EVALUATION_LAG_SECONDS),
      );
      const startTime: Date = OneUptimeDate.addRemoveMinutes(endTime, -1);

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
        `ComputeRecordingRules cron failed: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  },
);

async function evaluateAndFlushRules(args: {
  rules: Array<MetricRecordingRule>;
  startTime: Date;
  endTime: Date;
  concurrency: number;
  deadline: JobDeadline;
}): Promise<void> {
  const { rules, startTime, endTime, concurrency, deadline } = args;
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
            return await evaluateRuleForBucket({ rule, startTime, endTime });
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
  batches: Array<EvaluatedMetricRuleBatch>,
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
   * fail a bucket already written.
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
      `Recording rule ${rule._id?.toString() ?? "?"} wrote ${batch.outRows.length} derived row(s) for bucket ${startTime.toISOString()}`,
    );
  }
}

async function evaluateRuleForBucket(args: {
  rule: MetricRecordingRule;
  startTime: Date;
  endTime: Date;
}): Promise<EvaluatedMetricRuleBatch | null> {
  const { rule, startTime, endTime } = args;

  if (!rule.projectId || !rule.outputMetricName || !rule.definition) {
    return null;
  }

  /*
   * The FormFieldSchemaType.JSON field in the Dashboard stores the value
   * JSON-encoded as a string inside the JSONB column, so we handle both
   * shapes defensively.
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
  const ast: ExpressionNode = parsed.ast;

  /*
   * Query each source separately and collect per-group values. For simple
   * v1 volumes this is fine; if per-cron query count becomes the bottleneck
   * later, we can union them into one query.
   */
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

  /*
   * Evaluate the expression per group. Skip groups with a non-finite result
   * (division by zero, missing binding, overflow) — we don't want to write
   * bad data points.
   */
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
  source: RecordingRuleSource;
  startTime: Date;
  endTime: Date;
  groupByAttribute?: string;
}): Promise<Array<{ group: string; value: number }>> {
  const { projectId, source, startTime, endTime, groupByAttribute } = args;

  const aggregateSql: string = toAggregateSql(source.aggregationType);

  /*
   * We build a plain SQL string with values escaped ourselves. Inputs are
   * tightly constrained (UUID projectId, validated metric name, ISO dates,
   * optional single-attribute key/value from the same user who authored the
   * rule). No untrusted end-user data reaches this path.
   */
  const projectIdStr: string = projectId.toString();
  const startIso: string = OneUptimeDate.toClickhouseDateTime64(startTime);
  const endIso: string = OneUptimeDate.toClickhouseDateTime64(endTime);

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
  let groupSqlGroupBy: string = "";
  if (groupByAttribute) {
    groupSqlSelect = `attributes['${esc(groupByAttribute)}'] AS groupKey`;
    groupSqlGroupBy = "GROUP BY groupKey";
  }

  const sql: string = `
    SELECT ${groupSqlSelect}, ${aggregateSql} AS value
    FROM oneuptime.MetricItemV3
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
      data: Array<{ groupKey: string; value: number | string }>;
    }>;
  } = (await MetricService.executeQuery(sql)) as unknown as {
    json: () => Promise<{
      data: Array<{ groupKey: string; value: number | string }>;
    }>;
  };

  const parsed: {
    data: Array<{ groupKey: string; value: number | string }>;
  } = await resultSet.json();

  const out: Array<{ group: string; value: number }> = [];
  for (const row of parsed.data) {
    const n: number =
      typeof row.value === "number" ? row.value : Number(row.value);
    if (!Number.isFinite(n)) {
      continue;
    }
    out.push({ group: row.groupKey ?? "", value: n });
  }
  return out;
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

function startOfMinute(d: Date): Date {
  const r: Date = new Date(d.getTime());
  r.setSeconds(0, 0);
  return r;
}
