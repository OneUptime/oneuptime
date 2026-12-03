import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import Dictionary from "../../../../Types/Dictionary";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import SigmaRule from "../../../../Types/SecurityEvent/SigmaRule";
import {
  SigmaComparison,
  SigmaComparisonOperator,
  SigmaCorrelation,
  SigmaCorrelationStep,
} from "../../../../Types/SecurityEvent/SigmaCorrelation";
import SecurityEventService, {
  DETECTION_GROUP_SET_SETTINGS,
  DetectionArrivalRead,
  detectionArrivedBefore,
  detectionArrivedBy,
  isDetectionArrivalCandidate,
} from "../../../Services/SecurityEventService";
import {
  Results,
  DbJSONResponse,
} from "../../../Services/AnalyticsDatabaseService";
import { getQuerySettings } from "../../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../../AnalyticsDatabase/Statement";
import SigmaClickhouseCompiler, {
  buildSigmaDistinctCountExpression,
  buildSigmaFieldExpression,
} from "../Sigma/SigmaClickhouseCompiler";
import { assertDetectionReadFits } from "../Watchlists/SecurityWatchlistMatch";

/*
 * The ClickHouse reads behind correlation rules. Each builds one Statement
 * over the SecurityEvent table - always one project's rows, the project the
 * first condition - from the steps' compiled Sigma conditions, so every
 * value a rule holds is a bound parameter, as in single rules.
 *
 *   - Counts (event_count, value_count): each group's events, or different
 *     values, over the timespan that ends now, kept when the condition holds
 *     and the group has an event since the last run (so one burst is
 *     reported once, by the run that saw it complete).
 *   - Temporal (temporal, temporal_ordered): each group's latest times per
 *     step, for CorrelationTimeline to find the steps together or in order.
 *     The read keeps only groups with an event since the last run and every
 *     step it needs, so the arrays are read for candidates only.
 *   - New values (new_value): the (group, value) pairs of this run the
 *     history never held, for groups the history did hold - a new address
 *     for a known account, not every address of an account never seen.
 *
 * Group values are read as text; a group whose value is empty is not a
 * group (a sequence "by the same user" of events naming no user is not one).
 *
 * In real time (Types/SecurityEvent/RealTimeDetection) a run is the window
 * of the rule's interval a write's events fall in, as it stood when the
 * write came in (`arrival`: every read takes the events whose id is no
 * later than the write's last, and only the groups its events name). A
 * group fires when the write is what made the condition hold in the
 * window: with only what came in before the write's first id, it did not.
 */

// The latest times read per step and group, for the temporal arithmetic.
export const CORRELATION_STEP_TIMES_LIMIT: number = 500;
// Groups read per temporal run, the most recently active first.
export const CORRELATION_TEMPORAL_CANDIDATE_LIMIT: number = 2000;
// New values named per group in one finding.
export const CORRELATION_NEW_VALUES_PER_GROUP: number = 10;
// Background reads: under the ClickHouse client's own timeout, and failing loudly.
const CORRELATION_READ_TIME_LIMIT_IN_SECONDS: number = 45;

const SQL_OPERATORS: Record<SigmaComparisonOperator, string> = {
  gt: ">",
  gte: ">=",
  lt: "<",
  lte: "<=",
  eq: "=",
  neq: "!=",
};

export interface CorrelationReadWindow {
  projectId: ObjectID;
  // Events from here on are read.
  readFrom: Date;
  // Where this run's window starts: a group must have an event since.
  startTime: Date;
  // Exclusive.
  endTime: Date;
  // ANDed into every read, for a setup test that reads only its own events.
  restrictTo?: Statement | undefined;
  // In real time: the window as one write found it.
  arrival?: DetectionArrivalRead | undefined;
  /*
   * Read only the events still kept at this moment (retentionDate): one
   * past its retention is deleted, whether or not its part is yet (#10432).
   * A First seen rule's history then holds only what the project keeps.
   */
  keptAt?: Date | undefined;
}

export interface CorrelationGroupKey {
  // Each group-by field's value, in group-by order.
  values: Array<string>;
}

export interface CorrelationCountRow extends CorrelationGroupKey {
  // The highest count of any timespan ending in this run.
  matchCount: number;
  // value_count: the highest number of different values in any such timespan.
  distinctCount: number;
  // The group's events in this run itself.
  eventsInRun: number;
  sampleMessage: string;
  sampleObservables: Array<string>;
}

/*
 * How a count correlation's rolling window is stepped: the timespan in steps
 * of a sixtieth of it (a second at the finest), the steps before each one
 * its window holds, and the step this run's window starts in.
 */
export interface CorrelationRollingWindow {
  bucketSeconds: number;
  precedingBuckets: number;
  startBucket: number;
  // Where the read starts: the start of the step a timespan before the run.
  readFrom: Date;
}

export const CORRELATION_ROLLING_STEPS_PER_TIMESPAN: number = 60;

export function getCorrelationRollingWindow(data: {
  timespanInSeconds: number;
  startTime: Date;
}): CorrelationRollingWindow {
  const timespan: number = Math.max(1, Math.floor(data.timespanInSeconds));
  const bucketSeconds: number = Math.max(
    1,
    Math.floor(timespan / CORRELATION_ROLLING_STEPS_PER_TIMESPAN),
  );
  const buckets: number = Math.ceil(timespan / bucketSeconds);
  const startSeconds: number = Math.floor(data.startTime.getTime() / 1000);
  const startBucket: number = Math.floor(startSeconds / bucketSeconds);
  const readFromSeconds: number = (startBucket - (buckets - 1)) * bucketSeconds;

  return {
    bucketSeconds,
    precedingBuckets: buckets - 1,
    startBucket,
    readFrom: new Date(readFromSeconds * 1000),
  };
}

export interface CorrelationTemporalRow extends CorrelationGroupKey {
  // Events per step in the read window.
  stepCounts: Array<number>;
  // The latest times per step (ms), at most CORRELATION_STEP_TIMES_LIMIT, any order.
  stepTimes: Array<Array<number>>;
  // In real time: the same, of what came in before the write.
  stepTimesBefore?: Array<Array<number>> | undefined;
  matchCount: number;
  lastMatchAt: Date | null;
  sampleMessage: string;
  sampleObservables: Array<string>;
}

export interface CorrelationNewValueRow extends CorrelationGroupKey {
  // The new values, each as its field(s) joined with " / ".
  newValues: Array<string>;
  newValueCount: number;
  matchCount: number;
  firstSeenAt: Date | null;
  sampleMessage: string;
  sampleObservables: Array<string>;
}

function readDate(value: unknown): Date | null {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  const text: string = String(value);
  // ClickHouse renders DateTime64 as "2026-10-14 09:00:00.000000000", in UTC.
  const date: Date = new Date(
    text.includes("T") ? text : `${text.replace(" ", "T")}Z`,
  );

  return Number.isNaN(date.getTime()) ? null : date;
}

function readStringArray(value: unknown): Array<string> {
  return Array.isArray(value)
    ? value.map((item: unknown): string => {
        return String(item);
      })
    : [];
}

function readNumberArray(value: unknown): Array<number> {
  return Array.isArray(value)
    ? value
        .map((item: unknown): number => {
          return Number(item);
        })
        .filter((item: number): boolean => {
          return Number.isFinite(item);
        })
    : [];
}

function wrap(inner: Statement): Statement {
  const statement: Statement = SQL`(`;
  statement.append(inner);
  statement.append(")");
  return statement;
}

function orAll(parts: Array<Statement>): Statement {
  const statement: Statement = new Statement();

  parts.forEach((part: Statement, index: number): void => {
    if (index > 0) {
      statement.append(" OR ");
    }

    statement.append(wrap(part));
  });

  return statement;
}

function numberParam(value: number): Statement {
  return SQL`${{ type: TableColumnType.Number, value: value }}`;
}

/*
 * What a step's events are: its Sigma rule's compiled condition, or - for an
 * event_count step - any of the rules it counts.
 */
export function compileStepCondition(step: SigmaCorrelationStep): Statement {
  if (step.rule) {
    return wrap(SigmaClickhouseCompiler.compile(step.rule));
  }

  if (step.count) {
    return wrap(
      orAll(
        step.count.rules.map((rule: SigmaRule): Statement => {
          return SigmaClickhouseCompiler.compile(rule);
        }),
      ),
    );
  }

  throw new Error(
    `Correlation step "${step.reference}" is not resolved to a rule.`,
  );
}

/*
 * The value one group-by entry takes on an event: the field itself, or -
 * for an alias - the field of the step the event matched (the first step it
 * matched, when it matches several).
 */
export function buildGroupExpression(data: {
  field: string;
  correlation: SigmaCorrelation;
  steps: Array<SigmaCorrelationStep>;
  stepConditions: Array<Statement>;
}): Statement {
  const aliases: Dictionary<string> | undefined =
    Object.prototype.hasOwnProperty.call(data.correlation.aliases, data.field)
      ? data.correlation.aliases[data.field]
      : undefined;

  if (!aliases) {
    return buildSigmaFieldExpression(data.field);
  }

  const statement: Statement = SQL`multiIf(`;

  data.steps.forEach((step: SigmaCorrelationStep, index: number): void => {
    statement.append(data.stepConditions[index]!);
    statement.append(", ");
    statement.append(buildSigmaFieldExpression(aliases[step.reference]!));
    statement.append(", ");
  });

  statement.append("'')");

  return statement;
}

// Between a group's values, as a correlation names its group ("alice / 203.0.113.7").
export const CORRELATION_GROUP_VALUE_SEPARATOR: string = " / ";

/*
 * How the events a correlation matched are read for keeping (#9795), for
 * every group it fired for at once: any of its steps' events - what its
 * reads count - each under its group's value, as the correlation's reads
 * take each group-by field (an alias by the step the event matched) and
 * as the matcher names a group: the values, joined by " / ". A group
 * always has every value (the reads leave out a group with an empty one),
 * so an event that lacks one is no group's. A correlation that does not
 * group keeps its events as one group (groupExpression null).
 *
 * Throws, as the reads do, for a step that is not resolved to a rule.
 */
export function buildCorrelationEventsRead(data: {
  correlation: SigmaCorrelation;
  steps: Array<SigmaCorrelationStep>;
}): { condition: Statement; groupExpression: Statement | null } {
  const stepConditions: Array<Statement> = data.steps.map(compileStepCondition);
  const groups: Array<Statement> = data.correlation.groupBy.map(
    (field: string): Statement => {
      return buildGroupExpression({
        field,
        correlation: data.correlation,
        steps: data.steps,
        stepConditions,
      });
    },
  );
  const condition: Statement = wrap(orAll(stepConditions));

  if (groups.length === 0) {
    return { condition, groupExpression: null };
  }

  const groupExpression: Statement = SQL`arrayStringConcat([`;

  groups.forEach((group: Statement, index: number): void => {
    if (index > 0) {
      groupExpression.append(", ");
    }

    groupExpression.append("toString(");
    groupExpression.append(group);
    groupExpression.append(")");
  });

  // The code's own separator, written as text: it holds no value.
  groupExpression.append(`], '${CORRELATION_GROUP_VALUE_SEPARATOR}')`);

  return { condition, groupExpression };
}

/*
 * "projectId = ? AND time >= ? AND time < ?", a setup test's own
 * restriction, and - in real time - the window as one write found it.
 */
function baseWhere(data: {
  projectId: ObjectID;
  from: Date;
  until: Date;
  restrictTo?: Statement | undefined;
  arrival?: DetectionArrivalRead | undefined;
  keptAt?: Date | undefined;
}): Statement {
  const statement: Statement = SQL`projectId = ${{
    type: TableColumnType.ObjectID,
    value: data.projectId,
  }} AND time >= ${{
    type: TableColumnType.DateTime64,
    value: data.from,
  }} AND time < ${{
    type: TableColumnType.DateTime64,
    value: data.until,
  }}`;

  if (data.restrictTo) {
    statement.append(" AND ");
    statement.append(wrap(data.restrictTo));
  }

  if (data.arrival) {
    statement.append(" AND ");
    statement.append(arrivedBy(data.arrival));
  }

  if (data.keptAt) {
    statement.append(
      SQL` AND retentionDate >= ${{
        type: TableColumnType.Date,
        value: data.keptAt,
      }}`,
    );
  }

  return statement;
}

/*
 * The events that had come in when the events judged did: by the write's
 * last id, or by the end of a scheduled run (DetectionArrivalRead).
 */
function arrivedBy(arrival: DetectionArrivalRead): Statement {
  return detectionArrivedBy(arrival);
}

// The events that came in before them: judged already.
function arrivedBefore(arrival: DetectionArrivalRead): Statement {
  return detectionArrivedBefore(arrival);
}

// One of the events judged: the write's, or one that arrived in the run.
function isArrivalCandidate(arrival: DetectionArrivalRead): Statement {
  return isDetectionArrivalCandidate(arrival);
}

/*
 * " AND (g0, g1) IN (...)": only the groups the events judged name, read
 * where they happened - so a read aggregates the groups it can fire, and
 * the bloom indexes of the typed columns can skip the rest. An IN of the
 * table itself, which a sharded install reads as a GLOBAL IN
 * (DETECTION_GROUP_SET_SETTINGS, in settings()).
 */
function appendArrivalGroups(data: {
  statement: Statement;
  groups: Array<Statement>;
  projectId: ObjectID;
  arrival: DetectionArrivalRead | undefined;
  tableName: string;
}): void {
  if (!data.arrival || data.groups.length === 0) {
    return;
  }

  const appendGroups: (target: Statement) => void = (
    target: Statement,
  ): void => {
    data.groups.forEach((group: Statement, index: number): void => {
      if (index > 0) {
        target.append(", ");
      }

      target.append("toString(");
      target.append(group);
      target.append(")");
    });
  };

  data.statement.append(" AND (");
  appendGroups(data.statement);
  data.statement.append(") IN (SELECT ");
  appendGroups(data.statement);
  data.statement.append(` FROM ${data.tableName} WHERE `);
  data.statement.append(
    baseWhere({
      projectId: data.projectId,
      from: data.arrival.candidateStartTime,
      until: data.arrival.candidateEndTime,
    }),
  );
  data.statement.append(" AND ");
  data.statement.append(isArrivalCandidate(data.arrival));
  data.statement.append(")");
}

function comparisonsOn(
  column: string,
  comparisons: Array<SigmaComparison>,
): Statement {
  const statement: Statement = new Statement();

  comparisons.forEach((comparison: SigmaComparison, index: number): void => {
    if (index > 0) {
      statement.append(" AND ");
    }

    statement.append(`${column} ${SQL_OPERATORS[comparison.operator]} `);
    statement.append(numberParam(comparison.value));
  });

  return statement;
}

function groupColumns(count: number): Array<string> {
  const columns: Array<string> = [];

  for (let index: number = 0; index < count; index++) {
    columns.push(`__g${index}`);
  }

  return columns;
}

function selectGroups(
  expressions: Array<Statement>,
  statement: Statement,
): void {
  expressions.forEach((expression: Statement, index: number): void => {
    statement.append("toString(");
    statement.append(expression);
    statement.append(`) AS __g${index}, `);
  });
}

function nonEmptyGroups(columns: Array<string>): string {
  return columns
    .map((column: string): string => {
      return `${column} != ''`;
    })
    .join(" AND ");
}

function readGroupValues(row: JSONObject, count: number): Array<string> {
  const values: Array<string> = [];

  for (let index: number = 0; index < count; index++) {
    values.push(String(row[`__g${index}`] ?? ""));
  }

  return values;
}

const SAMPLE_COLUMNS: string =
  "any(message) AS sampleMessage, arrayDistinct(arrayFlatten(groupArray(20)(observables))) AS sampleObservables";

export default class CorrelationQueries {
  private static tableName(): string {
    const service: typeof SecurityEventService = SecurityEventService;

    if (!service.database) {
      service.useDefaultDatabase();
    }

    const databaseName: string =
      service.database!.getDatasourceOptions().database!;

    return `${databaseName}.${service.model.tableName}`;
  }

  private static settings(): string {
    return getQuerySettings({
      maxExecutionTimeInSeconds: CORRELATION_READ_TIME_LIMIT_IN_SECONDS,
      timeoutOverflowMode: "throw",
      /*
       * The IN of the table itself a read keeps to its groups with - the
       * groups a real-time write names, a First seen rule's run's - read
       * once and handed to every shard of a sharded install (#12528).
       */
      additionalSettings: DETECTION_GROUP_SET_SETTINGS,
    });
  }

  private static async read(statement: Statement): Promise<Array<JSONObject>> {
    // A step's watchlists travel with every read that names the step.
    assertDetectionReadFits(statement);

    const result: Results = await SecurityEventService.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();

    return response.data || [];
  }

  /*
   * event_count and value_count, as a rolling window: each group's events
   * (or different values) are counted in steps of a sixtieth of the
   * timespan, and every step of this run is checked with the timespan that
   * ends at it - so a burst is counted whole whichever run it straddles, and
   * however long the run's window is (a rule run every hour still sees a
   * five-minute burst). The highest count of any window ending in this run
   * is what the condition is checked against; a group fires only with
   * events in this run.
   *
   * In real time it is counted twice in the same read: with every event
   * that had come in by the write's last, and with only those that came in
   * before its first. A group fires when the first holds and the second
   * did not, with an event of the write among its own.
   */
  public static buildCountStatement(data: {
    window: CorrelationReadWindow;
    correlation: SigmaCorrelation;
    steps: Array<SigmaCorrelationStep>;
    countDistinct: boolean;
    tableName: string;
    limit: number;
  }): Statement {
    const stepConditions: Array<Statement> =
      data.steps.map(compileStepCondition);
    const groups: Array<Statement> = data.correlation.groupBy.map(
      (field: string): Statement => {
        return buildGroupExpression({
          field,
          correlation: data.correlation,
          steps: data.steps,
          stepConditions,
        });
      },
    );
    const columns: Array<string> = groupColumns(groups.length);
    const rolling: CorrelationRollingWindow = getCorrelationRollingWindow({
      timespanInSeconds: data.correlation.timespanInSeconds,
      startTime: data.window.startTime,
    });
    const arrival: DetectionArrivalRead | undefined = data.window.arrival;

    // Per group and step: the events, their latest time, a sample, and the distinct values' state.
    const inner: Statement = SQL`SELECT `;
    selectGroups(groups, inner);
    inner.append(
      `intDiv(toUnixTimestamp(time), ${rolling.bucketSeconds}) AS __b, count() AS __c, any(message) AS __m, arrayDistinct(arrayFlatten(groupArray(5)(observables))) AS __o`,
    );

    if (arrival) {
      // What came in before the write, and the write's own events.
      inner.append(", countIf(");
      inner.append(arrivedBefore(arrival));
      inner.append(") AS __cb, countIf(");
      inner.append(isArrivalCandidate(arrival));
      inner.append(") AS __k");
    }

    if (data.countDistinct) {
      const values: Array<Statement> = data.correlation.condition.fields.map(
        (field: string): Statement => {
          const expression: Statement = SQL`toString(ifNull(`;
          expression.append(buildSigmaDistinctCountExpression(field));
          expression.append(", ''))");
          return expression;
        },
      );

      const appendDistinctState: (alias: string, before: boolean) => void = (
        alias: string,
        before: boolean,
      ): void => {
        inner.append(", uniqExactStateIf(");

        if (values.length === 1) {
          inner.append(values[0]!);
        } else {
          inner.append("tuple(");
          values.forEach((value: Statement, index: number): void => {
            if (index > 0) {
              inner.append(", ");
            }
            inner.append(value);
          });
          inner.append(")");
        }

        inner.append(", ");
        values.forEach((value: Statement, index: number): void => {
          if (index > 0) {
            inner.append(" AND ");
          }
          inner.append(value);
          inner.append(" != ''");
        });

        if (before && arrival) {
          inner.append(" AND ");
          inner.append(arrivedBefore(arrival));
        }

        inner.append(`) AS ${alias}`);
      };

      appendDistinctState("__s", false);

      if (arrival) {
        appendDistinctState("__sb", true);
      }
    }

    inner.append(` FROM ${data.tableName} WHERE `);
    inner.append(
      baseWhere({
        projectId: data.window.projectId,
        from: data.window.readFrom,
        until: data.window.endTime,
        restrictTo: data.window.restrictTo,
        arrival,
        keptAt: data.window.keptAt,
      }),
    );
    inner.append(" AND (");
    inner.append(orAll(stepConditions));
    inner.append(")");
    appendArrivalGroups({
      statement: inner,
      groups,
      projectId: data.window.projectId,
      arrival,
      tableName: data.tableName,
    });
    inner.append(` GROUP BY ${[...columns, "__b"].join(", ")}`);

    // Every step's count over the timespan that ends at it.
    const frame: string = `(${
      columns.length > 0 ? `PARTITION BY ${columns.join(", ")} ` : ""
    }ORDER BY __b ASC RANGE BETWEEN ${rolling.precedingBuckets} PRECEDING AND CURRENT ROW)`;

    const windowed: Statement = SQL`SELECT `;
    windowed.append(
      [
        ...columns,
        "__b",
        "__c",
        "__m",
        "__o",
        ...(arrival ? ["__cb", "__k"] : []),
      ]
        .map((column: string): string => {
          return `${column}, `;
        })
        .join(""),
    );
    windowed.append(`sum(__c) OVER ${frame} AS __rolling`);

    if (arrival) {
      windowed.append(`, sum(__cb) OVER ${frame} AS __rollingBefore`);
    }

    if (data.countDistinct) {
      windowed.append(
        `, uniqExactMerge(__s) OVER ${frame} AS __rollingDistinct`,
      );

      if (arrival) {
        windowed.append(
          `, uniqExactMerge(__sb) OVER ${frame} AS __rollingDistinctBefore`,
        );
      }
    }

    windowed.append(" FROM (");
    windowed.append(inner);
    windowed.append(")");

    const statement: Statement = SQL`SELECT `;
    statement.append(
      columns
        .map((column: string): string => {
          return `${column}, `;
        })
        .join(""),
    );
    statement.append(
      `max(__rolling) AS matchCount, ${
        data.countDistinct ? "max(__rollingDistinct)" : "0"
      } AS distinctCount, sum(__c) AS eventsInRun, `,
    );

    if (arrival) {
      statement.append(
        `max(__rollingBefore) AS matchCountBefore, ${
          data.countDistinct ? "max(__rollingDistinctBefore)" : "0"
        } AS distinctCountBefore, sum(__cb) AS eventsBefore, sum(__k) AS candidateEvents, `,
      );
    }

    statement.append(
      `any(__m) AS sampleMessage, arrayDistinct(arrayFlatten(groupArray(4)(__o))) AS sampleObservables FROM (`,
    );
    statement.append(windowed);
    statement.append(`) WHERE __b >= ${rolling.startBucket}`);

    if (columns.length > 0) {
      statement.append(` GROUP BY ${columns.join(", ")}`);
    }

    statement.append(" HAVING ");

    if (columns.length > 0) {
      statement.append(`${nonEmptyGroups(columns)} AND `);
    }

    statement.append("eventsInRun > 0 AND ");
    statement.append(
      comparisonsOn(
        data.countDistinct ? "distinctCount" : "matchCount",
        data.correlation.condition.comparisons,
      ),
    );

    if (arrival) {
      /*
       * The write is what made it hold: one of its events is the group's,
       * and with only what came in before it the condition did not hold.
       */
      statement.append(
        " AND candidateEvents > 0 AND NOT (eventsBefore > 0 AND ",
      );
      statement.append(
        comparisonsOn(
          data.countDistinct ? "distinctCountBefore" : "matchCountBefore",
          data.correlation.condition.comparisons,
        ),
      );
      statement.append(")");
    }

    statement.append(
      ` ORDER BY ${data.countDistinct ? "distinctCount" : "matchCount"} DESC LIMIT `,
    );
    statement.append(numberParam(Math.max(1, Math.trunc(data.limit))));
    statement.append(this.settings());

    return statement;
  }

  public static async findCountGroups(data: {
    window: CorrelationReadWindow;
    correlation: SigmaCorrelation;
    steps: Array<SigmaCorrelationStep>;
    countDistinct: boolean;
    limit: number;
  }): Promise<Array<CorrelationCountRow>> {
    const rows: Array<JSONObject> = await this.read(
      this.buildCountStatement({ ...data, tableName: this.tableName() }),
    );

    return rows.map((row: JSONObject): CorrelationCountRow => {
      return {
        values: readGroupValues(row, data.correlation.groupBy.length),
        matchCount: Number(row["matchCount"] || 0),
        distinctCount: Number(row["distinctCount"] || 0),
        eventsInRun: Number(row["eventsInRun"] || 0),
        sampleMessage: String(row["sampleMessage"] ?? ""),
        sampleObservables: readStringArray(row["sampleObservables"]),
      };
    });
  }

  /*
   * temporal and temporal_ordered: per group, how many events each step
   * matched and the latest times of each, for the groups that had an event
   * since startTime and at least `minimumSteps` steps with the events each
   * needs (a step that counts needs its count). In real time, each step's
   * latest times also with only what came in before the write, for groups
   * with an event of the write.
   */
  public static buildTemporalStatement(data: {
    window: CorrelationReadWindow;
    correlation: SigmaCorrelation;
    steps: Array<SigmaCorrelationStep>;
    // Events each step needs before it can have happened.
    stepMinimums: Array<number>;
    minimumSteps: number;
    tableName: string;
    limit: number;
  }): Statement {
    const stepConditions: Array<Statement> =
      data.steps.map(compileStepCondition);
    const groups: Array<Statement> = data.correlation.groupBy.map(
      (field: string): Statement => {
        return buildGroupExpression({
          field,
          correlation: data.correlation,
          steps: data.steps,
          stepConditions,
        });
      },
    );
    const columns: Array<string> = groupColumns(groups.length);
    const arrival: DetectionArrivalRead | undefined = data.window.arrival;

    const statement: Statement = SQL`SELECT `;
    selectGroups(groups, statement);

    stepConditions.forEach((condition: Statement, index: number): void => {
      statement.append("countIf(");
      statement.append(condition);
      statement.append(`) AS __n${index}, `);
      /*
       * The latest times: the smallest negated milliseconds. Bounded per
       * group, however busy the group is.
       */
      statement.append(
        `groupArraySortedIf(${CORRELATION_STEP_TIMES_LIMIT})(0 - toUnixTimestamp64Milli(time), `,
      );
      statement.append(condition);
      statement.append(`) AS __t${index}, `);

      if (arrival) {
        statement.append(
          `groupArraySortedIf(${CORRELATION_STEP_TIMES_LIMIT})(0 - toUnixTimestamp64Milli(time), (`,
        );
        statement.append(condition);
        statement.append(") AND ");
        statement.append(arrivedBefore(arrival));
        statement.append(`) AS __tb${index}, `);
      }
    });

    if (arrival) {
      statement.append("countIf(");
      statement.append(isArrivalCandidate(arrival));
      statement.append(") AS __k, ");
    }

    statement.append(
      `count() AS matchCount, max(time) AS lastMatchAt, ${SAMPLE_COLUMNS} FROM ${data.tableName} WHERE `,
    );
    statement.append(
      baseWhere({
        projectId: data.window.projectId,
        from: data.window.readFrom,
        until: data.window.endTime,
        restrictTo: data.window.restrictTo,
        arrival,
        keptAt: data.window.keptAt,
      }),
    );
    statement.append(" AND (");
    statement.append(orAll(stepConditions));
    statement.append(")");
    appendArrivalGroups({
      statement,
      groups,
      projectId: data.window.projectId,
      arrival,
      tableName: data.tableName,
    });

    if (columns.length > 0) {
      statement.append(` GROUP BY ${columns.join(", ")}`);
    }

    statement.append(" HAVING ");

    if (columns.length > 0) {
      statement.append(`${nonEmptyGroups(columns)} AND `);
    }

    // In real time, only a group with an event of the write.
    if (arrival) {
      statement.append("__k > 0 AND ");
    }

    statement.append(
      SQL`lastMatchAt >= ${{
        type: TableColumnType.DateTime64,
        value: data.window.startTime,
      }} AND (`,
    );

    data.stepMinimums.forEach((minimum: number, index: number): void => {
      if (index > 0) {
        statement.append(" + ");
      }

      statement.append(`(__n${index} >= `);
      statement.append(numberParam(Math.max(1, Math.trunc(minimum))));
      statement.append(")");
    });

    statement.append(") >= ");
    statement.append(numberParam(Math.max(1, Math.trunc(data.minimumSteps))));
    statement.append(" ORDER BY lastMatchAt DESC LIMIT ");
    statement.append(numberParam(Math.max(1, Math.trunc(data.limit))));
    statement.append(this.settings());

    return statement;
  }

  public static async findTemporalGroups(data: {
    window: CorrelationReadWindow;
    correlation: SigmaCorrelation;
    steps: Array<SigmaCorrelationStep>;
    stepMinimums: Array<number>;
    minimumSteps: number;
    limit: number;
  }): Promise<Array<CorrelationTemporalRow>> {
    const rows: Array<JSONObject> = await this.read(
      this.buildTemporalStatement({ ...data, tableName: this.tableName() }),
    );

    return rows.map((row: JSONObject): CorrelationTemporalRow => {
      const stepCounts: Array<number> = [];
      const stepTimes: Array<Array<number>> = [];
      const stepTimesBefore: Array<Array<number>> = [];

      data.steps.forEach((_step: SigmaCorrelationStep, index: number): void => {
        stepCounts.push(Number(row[`__n${index}`] || 0));
        stepTimes.push(
          readNumberArray(row[`__t${index}`]).map((negated: number): number => {
            return -negated;
          }),
        );
        stepTimesBefore.push(
          readNumberArray(row[`__tb${index}`]).map(
            (negated: number): number => {
              return -negated;
            },
          ),
        );
      });

      return {
        values: readGroupValues(row, data.correlation.groupBy.length),
        stepCounts,
        stepTimes,
        ...(data.window.arrival ? { stepTimesBefore } : {}),
        matchCount: Number(row["matchCount"] || 0),
        lastMatchAt: readDate(row["lastMatchAt"]),
        sampleMessage: String(row["sampleMessage"] ?? ""),
        sampleObservables: readStringArray(row["sampleObservables"]),
      };
    });
  }

  /*
   * new_value: per group, the values of the condition's field(s) that this
   * run's events show and the history before startTime never did, for the
   * groups the history did hold. The history read is narrowed to this run's
   * groups, so only their events reach the join. The bloom indexes of the
   * typed columns do not skip by it: the groups are compared as
   * toString(ifNull(...)), and EXPLAIN shows the read keeping every
   * granule of the project's range (#12244). In real time, only the pairs
   * the write brought: an event of the write is the pair's, and none of
   * the pair's in this run came in before it.
   *
   * The history is read once (#12244). Each of its events is taken twice:
   * as its group with its value(s), and as its group alone, its values ''.
   * Each of this run's pairs asks the same two questions - its group with
   * its value(s), and its group with '' - and a RIGHT SEMI JOIN keeps the
   * questions the history answers. A pair is new when only "its group
   * alone" was answered: its group was seen, the pair never was (a run's
   * pair never has an empty value, so the two cannot be confused). The
   * run's pairs are the join's hash table and the history streams past
   * them, so a long history is a read, not a set of all its pairs held in
   * memory. It was read twice before - once for its groups, once for its
   * pairs, each an IN set of the whole history's - and four times under
   * the older analyzer.
   */
  public static buildNewValueStatement(data: {
    window: CorrelationReadWindow;
    // How far back "seen before" reaches.
    historyFrom: Date;
    correlation: SigmaCorrelation;
    steps: Array<SigmaCorrelationStep>;
    tableName: string;
    limit: number;
  }): Statement {
    const stepConditions: Array<Statement> =
      data.steps.map(compileStepCondition);
    const condition: Statement = orAll(stepConditions);
    const groups: Array<Statement> = data.correlation.groupBy.map(
      (field: string): Statement => {
        return buildGroupExpression({
          field,
          correlation: data.correlation,
          steps: data.steps,
          stepConditions,
        });
      },
    );
    const values: Array<Statement> = data.correlation.condition.fields.map(
      (field: string): Statement => {
        return buildSigmaDistinctCountExpression(field);
      },
    );
    const groupNames: Array<string> = groupColumns(groups.length);
    const valueNames: Array<string> = values.map(
      (_value: Statement, index: number): string => {
        return `__v${index}`;
      },
    );

    /*
     * The expressions, as text, in the order the IN tuples compare them -
     * each named, when names are given.
     */
    const appendExpressions: (
      target: Statement,
      expressions: Array<Statement>,
      names?: Array<string>,
    ) => void = (
      target: Statement,
      expressions: Array<Statement>,
      names?: Array<string>,
    ): void => {
      expressions.forEach((expression: Statement, index: number): void => {
        if (index > 0) {
          target.append(", ");
        }

        target.append("toString(ifNull(");
        target.append(expression);
        target.append(names ? `, '')) AS ${names[index]}` : ", ''))");
      });
    };

    // The history's side of the join: each of its events as its pair, and as its group alone.
    const historyGroupNames: Array<string> = groups.map(
      (_group: Statement, index: number): string => {
        return `__h${index}`;
      },
    );
    const historyValueNames: Array<string> = values.map(
      (_value: Statement, index: number): string => {
        return `__hv${index}`;
      },
    );
    const historyAnswerNames: Array<string> = values.map(
      (_value: Statement, index: number): string => {
        return `__ha${index}`;
      },
    );
    const history: Statement = SQL`SELECT `;
    history.append(
      [
        ...historyGroupNames,
        ...historyValueNames.map((name: string, index: number): string => {
          return `if(__historyGroupAlone = 1, '', ${name}) AS ${historyAnswerNames[index]}`;
        }),
      ].join(", "),
    );
    history.append(" FROM (SELECT ");
    appendExpressions(
      history,
      [...groups, ...values],
      [...historyGroupNames, ...historyValueNames],
    );
    history.append(` FROM ${data.tableName} WHERE `);
    history.append(
      baseWhere({
        projectId: data.window.projectId,
        from: data.historyFrom,
        until: data.window.startTime,
        restrictTo: data.window.restrictTo,
        arrival: data.window.arrival,
        keptAt: data.window.keptAt,
      }),
    );
    history.append(" AND (");
    history.append(condition);
    history.append(") AND (");
    appendExpressions(history, groups);
    history.append(
      `) IN (SELECT ${groupNames.join(", ")} FROM __recent)) ARRAY JOIN [0, 1] AS __historyGroupAlone`,
    );

    /*
     * The run's side: each pair twice, as its pair and as its group alone.
     * Only the second can say the pair is new, so only it carries the
     * pair's wide sample columns into the join's hash table.
     */
    const questionNames: Array<string> = values.map(
      (_value: Statement, index: number): string => {
        return `__q${index}`;
      },
    );
    const run: string = `SELECT ${[
      ...groupNames,
      ...valueNames,
      "__groupAlone",
      ...valueNames.map((name: string, index: number): string => {
        return `if(__groupAlone = 1, '', ${name}) AS ${questionNames[index]}`;
      }),
      "__firstSeenAt",
      "__matchCount",
      "if(__groupAlone = 1, __sampleMessage, '') AS __askedSampleMessage",
      "if(__groupAlone = 1, __sampleObservables, []) AS __askedSampleObservables",
    ].join(", ")} FROM __recent ARRAY JOIN [0, 1] AS __groupAlone`;
    const joinedOn: string = [
      ...historyGroupNames.map((name: string, index: number): string => {
        return `__history.${name} = __run.${groupNames[index]}`;
      }),
      ...historyAnswerNames.map((name: string, index: number): string => {
        return `__history.${name} = __run.${questionNames[index]}`;
      }),
    ].join(" AND ");
    const runPair: Array<string> = [...groupNames, ...valueNames].map(
      (name: string): string => {
        return `__run.${name}`;
      },
    );

    // The CTE's select list, each expression named: the join and the history's IN set read them by name.
    const arrival: DetectionArrivalRead | undefined = data.window.arrival;
    const query: Statement = SQL`WITH __recent AS (SELECT `;
    appendExpressions(
      query,
      [...groups, ...values],
      [...groupNames, ...valueNames],
    );
    query.append(
      `, min(time) AS __firstSeenAt, count() AS __matchCount, any(message) AS __sampleMessage, groupArray(5)(observables) AS __sampleObservables`,
    );

    if (arrival) {
      /*
       * When the pair first came in, in this run, and whether the events
       * judged brought one of its events: the first id of a write, or the
       * first arrival of a scheduled run's.
       */
      query.append(
        arrival.kind === "run"
          ? ", min(createdAt) AS __firstArrivedAt, countIf("
          : ", min(_id) AS __firstArrivalId, countIf(",
      );
      query.append(isArrivalCandidate(arrival));
      query.append(") AS __k");
    }

    query.append(` FROM ${data.tableName} WHERE `);
    query.append(
      baseWhere({
        projectId: data.window.projectId,
        from: data.window.startTime,
        until: data.window.endTime,
        restrictTo: data.window.restrictTo,
        arrival,
        keptAt: data.window.keptAt,
      }),
    );
    query.append(" AND (");
    query.append(condition);
    query.append(")");
    appendArrivalGroups({
      statement: query,
      groups,
      projectId: data.window.projectId,
      arrival,
      tableName: data.tableName,
    });
    query.append(
      ` GROUP BY ${[...groupNames, ...valueNames].join(", ")} HAVING ${nonEmptyGroups([...groupNames, ...valueNames])}`,
    );

    // A pair none of whose events had come in before the events judged: new to the window now.
    if (arrival?.kind === "run") {
      query.append(" AND __k > 0 AND __firstArrivedAt > ");
      query.append(
        SQL`${{
          type: TableColumnType.Date,
          value: arrival.arrivedAfter,
        }}`,
      );
    } else if (arrival) {
      query.append(" AND __k > 0 AND __firstArrivalId >= ");
      query.append(
        SQL`${{
          type: TableColumnType.Text,
          value: arrival.firstId,
        }}`,
      );
    }

    query.append(") SELECT ");
    query.append(groupNames.join(", "));
    query.append(
      `, groupArray(${CORRELATION_NEW_VALUES_PER_GROUP})(${
        valueNames.length === 1
          ? valueNames[0]
          : `arrayStringConcat([${valueNames.join(", ")}], ' / ')`
      }) AS newValues, count() AS newValueCount, sum(__pairMatchCount) AS matchCount, min(__pairFirstSeenAt) AS firstSeenAt, any(__pairSampleMessage) AS sampleMessage, arrayDistinct(arrayFlatten(groupArray(4)(arrayFlatten(__pairSampleObservables)))) AS sampleObservables FROM (SELECT ${runPair
        .map((name: string, index: number): string => {
          return `${name} AS ${[...groupNames, ...valueNames][index]}`;
        })
        .join(
          ", ",
        )}, min(__run.__firstSeenAt) AS __pairFirstSeenAt, any(__run.__matchCount) AS __pairMatchCount, any(__run.__askedSampleMessage) AS __pairSampleMessage, any(__run.__askedSampleObservables) AS __pairSampleObservables FROM (`,
    );
    query.append(history);
    // Each pair once, with the questions the history answered: new when only "its group alone" was.
    query.append(
      `) AS __history RIGHT SEMI JOIN (${run}) AS __run ON ${joinedOn} GROUP BY ${runPair.join(", ")} HAVING min(__run.__groupAlone) = 1) GROUP BY ${groupNames.join(", ")} ORDER BY firstSeenAt DESC LIMIT `,
    );
    query.append(numberParam(Math.max(1, Math.trunc(data.limit))));
    query.append(this.settings());

    return query;
  }

  public static async findNewValueGroups(data: {
    window: CorrelationReadWindow;
    historyFrom: Date;
    correlation: SigmaCorrelation;
    steps: Array<SigmaCorrelationStep>;
    limit: number;
  }): Promise<Array<CorrelationNewValueRow>> {
    const rows: Array<JSONObject> = await this.read(
      this.buildNewValueStatement({ ...data, tableName: this.tableName() }),
    );

    return rows.map((row: JSONObject): CorrelationNewValueRow => {
      return {
        values: readGroupValues(row, data.correlation.groupBy.length),
        newValues: readStringArray(row["newValues"]),
        newValueCount: Number(row["newValueCount"] || 0),
        matchCount: Number(row["matchCount"] || 0),
        firstSeenAt: readDate(row["firstSeenAt"]),
        sampleMessage: String(row["sampleMessage"] ?? ""),
        sampleObservables: readStringArray(row["sampleObservables"]),
      };
    });
  }
}
