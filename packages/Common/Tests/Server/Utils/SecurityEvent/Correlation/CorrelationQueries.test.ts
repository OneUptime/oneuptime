import CorrelationQueries, {
  CORRELATION_GROUP_VALUE_SEPARATOR,
  CORRELATION_ROLLING_STEPS_PER_TIMESPAN,
  CORRELATION_STEP_TIMES_LIMIT,
  CorrelationReadWindow,
  CorrelationRollingWindow,
  buildCorrelationEventsRead,
  buildGroupExpression,
  compileStepCondition,
  getCorrelationRollingWindow,
} from "../../../../../Server/Utils/SecurityEvent/Correlation/CorrelationQueries";
import {
  SQL,
  Statement,
} from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import TableColumnType from "../../../../../Types/AnalyticsDatabase/TableColumnType";
import ObjectID from "../../../../../Types/ObjectID";
import {
  DetectionRuleDefinition,
  SigmaCorrelationStep,
} from "../../../../../Types/SecurityEvent/SigmaCorrelation";
import SigmaRuleSetParser from "../../../../../Utils/SecurityEvent/Sigma/SigmaRuleSetParser";
import { bindSigmaWatchlists } from "../../../../../Utils/SecurityEvent/Sigma/SigmaWatchlists";
import SecurityEventService from "../../../../../Server/Services/SecurityEventService";
import { SecurityEntityType } from "../../../../../Types/SecurityCase/SecurityEntity";
import { SigmaWatchlist } from "../../../../../Types/SecurityEvent/SecurityWatchlist";
import { findAliasShadows } from "../../../../Helpers/ClickhouseAliasScan";
import { readStatementValues } from "../../../../Helpers/StatementEcho";
import { getJestSpyOn } from "../../../../Spy";
import { describe, expect, jest, test } from "@jest/globals";

/*
 * The statements behind correlation rules, pinned as text and bound
 * values: every read is one project's (the project the first condition),
 * every value a rule holds is a bound parameter, and each type reads what
 * the engine needs - a rolling window per group for counts, the latest
 * times per step for sequences, and this run's new (group, value) pairs
 * against the history of the same groups. In real time every read takes
 * the window as one write found it, and only the groups its events name.
 * The real-server suites (App Tests/Telemetry/SecurityCorrelationRulesClickhouse
 * and SecurityRealTimeCountingClickhouse) run them.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);

const FAILED: string = `title: Failed sign-in
name: failed_sign_in
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection`;

const SUCCEEDED: string = `title: Successful sign-in
name: successful_sign_in
detection:
  selection:
    className: Authentication
    statusName: Success
  condition: selection`;

/*
 * A user as a distinct value, read past what Redact or Mask left (#10435,
 * buildSigmaDistinctCountExpression): a user a scrub rule hid is no value
 * to count. Compared with the parameters' numbers left out, since each
 * statement numbers its own.
 */
const DISTINCT_USER: string =
  "if((position(principalUser, {p}) > 0 OR position(principalUser, {p}) > 0), '', principalUser)";

function withoutParameterNumbers(query: string): string {
  return query.replace(/\{p\d+:String\}/g, "{p}");
}

function correlation(
  yaml: string,
): Extract<DetectionRuleDefinition, { kind: "correlation" }> {
  const definition: DetectionRuleDefinition = SigmaRuleSetParser.parse(yaml);

  if (definition.kind !== "correlation") {
    throw new Error("expected a correlation");
  }

  return definition;
}

const WINDOW: CorrelationReadWindow = {
  projectId: PROJECT_ID,
  readFrom: new Date("2026-10-21T09:50:00.000Z"),
  startTime: new Date("2026-10-21T10:00:00.000Z"),
  endTime: new Date("2026-10-21T10:05:00.000Z"),
};

function boundValues(statement: Statement): Array<unknown> {
  return Object.values(statement.query_params);
}

// One write's events, as a real-time read takes them (DetectionArrivalRead).
const ARRIVAL: NonNullable<CorrelationReadWindow["arrival"]> = {
  candidateIds: [
    "019a4f00-0001-7000-8000-000000000001",
    "019a4f00-0002-7000-8000-000000000002",
  ],
  firstId: "019a4f00-0001-7000-8000-000000000001",
  lastId: "019a4f00-0002-7000-8000-000000000002",
  candidateStartTime: new Date("2026-10-21T10:01:59.000Z"),
  candidateEndTime: new Date("2026-10-21T10:02:11.000Z"),
};

// How many times a statement names the text.
function occurrences(text: string, part: string): number {
  return text.split(part).length - 1;
}

describe("getCorrelationRollingWindow", () => {
  test("steps of a sixtieth of the timespan, a second at the finest", () => {
    const tenMinutes: CorrelationRollingWindow = getCorrelationRollingWindow({
      timespanInSeconds: 600,
      startTime: new Date("2026-10-21T10:00:00.000Z"),
    });

    expect(tenMinutes.bucketSeconds).toBe(
      600 / CORRELATION_ROLLING_STEPS_PER_TIMESPAN,
    );
    expect(tenMinutes.precedingBuckets).toBe(59);
    expect(tenMinutes.startBucket).toBe(
      Math.floor(Date.parse("2026-10-21T10:00:00.000Z") / 1000 / 10),
    );
    // The read starts a whole timespan of steps before the run's first step.
    expect(tenMinutes.readFrom.toISOString()).toBe("2026-10-21T09:50:10.000Z");

    const thirtySeconds: CorrelationRollingWindow = getCorrelationRollingWindow(
      {
        timespanInSeconds: 30,
        startTime: new Date("2026-10-21T10:00:07.500Z"),
      },
    );

    expect(thirtySeconds.bucketSeconds).toBe(1);
    expect(thirtySeconds.precedingBuckets).toBe(29);
    expect(thirtySeconds.readFrom.toISOString()).toBe(
      "2026-10-21T09:59:38.000Z",
    );
  });

  test("a timespan that is not a whole number of steps is rounded up to whole steps", () => {
    const window: CorrelationRollingWindow = getCorrelationRollingWindow({
      timespanInSeconds: 125,
      startTime: new Date("2026-10-21T10:00:00.000Z"),
    });

    expect(window.bucketSeconds).toBe(2);
    expect(window.precedingBuckets).toBe(62);
  });
});

describe("CorrelationQueries.buildCountStatement", () => {
  const eventCount: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
    correlation(`title: Brute force
correlation:
  type: event_count
  rules: [failed_sign_in]
  group-by: [principalIp]
  timespan: 10m
  condition:
    gte: 10
---
${FAILED}`);

  test("counts a rolling window per group, one project's, with every value bound", () => {
    const statement: Statement = CorrelationQueries.buildCountStatement({
      window: WINDOW,
      correlation: eventCount.correlation,
      steps: eventCount.steps,
      countDistinct: false,
      tableName: "oneuptime.SecurityEvent",
      limit: 101,
    });

    const query: string = statement.query;

    expect(query).toContain("intDiv(toUnixTimestamp(time), 10) AS __b");
    expect(query).toContain(
      "OVER (PARTITION BY __g0 ORDER BY __b ASC RANGE BETWEEN 59 PRECEDING AND CURRENT ROW) AS __rolling",
    );
    expect(query).toContain("toString(principalIp) AS __g0");
    expect(query).toContain(
      `WHERE __b >= ${Math.floor(WINDOW.startTime.getTime() / 10000)}`,
    );
    expect(query).toContain(
      "HAVING __g0 != '' AND eventsInRun > 0 AND matchCount >= ",
    );
    expect(query).toContain("ORDER BY matchCount DESC LIMIT ");
    expect(query).toContain("timeout_overflow_mode = 'throw'");
    expect(query).not.toContain("Authentication");
    expect(query).not.toContain(PROJECT_ID.toString());

    const values: Array<unknown> = boundValues(statement);

    expect(values).toContain(PROJECT_ID.toString());
    expect(values).toContain("authentication");
    expect(values).toContain("failure");
    expect(values).toContain(10);
    expect(values).toContain(101);
    // The project is the first condition of the read.
    expect(query.indexOf("projectId = {p")).toBeLessThan(
      query.indexOf("lowerUTF8"),
    );
  });

  test("value_count counts different values, rolling, empty values left out", () => {
    const valueCount: Extract<
      DetectionRuleDefinition,
      { kind: "correlation" }
    > = correlation(`title: Spraying
correlation:
  type: value_count
  rules: [failed_sign_in]
  group-by: [principalIp]
  timespan: 10m
  condition:
    field: principalUser
    gte: 5
---
${FAILED}`);

    const query: string = CorrelationQueries.buildCountStatement({
      window: WINDOW,
      correlation: valueCount.correlation,
      steps: valueCount.steps,
      countDistinct: true,
      tableName: "oneuptime.SecurityEvent",
      limit: 10,
    }).query;

    expect(withoutParameterNumbers(query)).toContain(
      `uniqExactStateIf(toString(ifNull(${DISTINCT_USER}, '')), toString(ifNull(${DISTINCT_USER}, '')) != '') AS __s`,
    );
    expect(query).toContain("uniqExactMerge(__s) OVER");
    expect(query).toContain("max(__rollingDistinct) AS distinctCount");
    expect(query).toContain("distinctCount >= ");
    expect(query).toContain("ORDER BY distinctCount DESC");
  });

  test("several value fields count their combinations", () => {
    const valueCount: Extract<
      DetectionRuleDefinition,
      { kind: "correlation" }
    > = correlation(`title: Spraying
correlation:
  type: value_count
  rules: [failed_sign_in]
  timespan: 10m
  condition:
    field: [principalUser, targetHost]
    gte: 5
---
${FAILED}`);

    const query: string = CorrelationQueries.buildCountStatement({
      window: WINDOW,
      correlation: valueCount.correlation,
      steps: valueCount.steps,
      countDistinct: true,
      tableName: "oneuptime.SecurityEvent",
      limit: 10,
    }).query;

    expect(withoutParameterNumbers(query)).toContain(
      `uniqExactStateIf(tuple(toString(ifNull(${DISTINCT_USER}, '')), toString(ifNull(targetHost, ''))), toString(ifNull(${DISTINCT_USER}, '')) != '' AND toString(ifNull(targetHost, '')) != '')`,
    );
  });

  test("without group-by everything is one group, and a run with no events never fires", () => {
    const global: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
      correlation(`title: Fewer than five
correlation:
  type: event_count
  rules: [failed_sign_in]
  timespan: 10m
  condition:
    lt: 5
---
${FAILED}`);

    const query: string = CorrelationQueries.buildCountStatement({
      window: WINDOW,
      correlation: global.correlation,
      steps: global.steps,
      countDistinct: false,
      tableName: "oneuptime.SecurityEvent",
      limit: 10,
    }).query;

    expect(query).not.toContain("GROUP BY __g0");
    expect(query).toContain(
      "OVER (ORDER BY __b ASC RANGE BETWEEN 59 PRECEDING AND CURRENT ROW)",
    );
    expect(query).toContain("HAVING eventsInRun > 0 AND matchCount < ");
  });

  test("a range condition is every comparison, ANDed", () => {
    const range: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
      correlation(`title: Range
correlation:
  type: event_count
  rules: [failed_sign_in]
  timespan: 10m
  condition:
    gt: 100
    lte: 200
---
${FAILED}`);

    const query: string = CorrelationQueries.buildCountStatement({
      window: WINDOW,
      correlation: range.correlation,
      steps: range.steps,
      countDistinct: false,
      tableName: "oneuptime.SecurityEvent",
      limit: 10,
    }).query;

    expect(query).toMatch(
      /matchCount > \{p\d+:Int32\} AND matchCount <= \{p\d+:Int32\}/,
    );
  });

  test("in real time: counted with what came in by the write's last, and before its first; fires when the write made it hold", () => {
    const statement: Statement = CorrelationQueries.buildCountStatement({
      window: { ...WINDOW, arrival: ARRIVAL },
      correlation: eventCount.correlation,
      steps: eventCount.steps,
      countDistinct: false,
      tableName: "oneuptime.SecurityEvent",
      limit: 101,
    });
    const query: string = statement.query;

    // Per step of the rolling window: what came in before the write, and the write's own events.
    expect(query).toMatch(
      /countIf\(_id < \{p\d+:String\}\) AS __cb, countIf\(has\(\{p\d+:Array\(String\)\}, _id\)\) AS __k/,
    );
    expect(query).toContain(
      "sum(__cb) OVER (PARTITION BY __g0 ORDER BY __b ASC RANGE BETWEEN 59 PRECEDING AND CURRENT ROW) AS __rollingBefore",
    );
    expect(query).toContain(
      "max(__rollingBefore) AS matchCountBefore, 0 AS distinctCountBefore, sum(__cb) AS eventsBefore, sum(__k) AS candidateEvents",
    );
    // The window as the write found it, and only the groups its events name.
    expect(query).toMatch(/AND _id <= \{p\d+:String\}/);
    expect(query).toMatch(
      /AND \(toString\(principalIp\)\) IN \(SELECT toString\(principalIp\) FROM oneuptime\.SecurityEvent WHERE projectId = \{p\d+:String\} AND time >= \{p\d+:DateTime64\(9\)\} AND time < \{p\d+:DateTime64\(9\)\} AND has\(\{p\d+:Array\(String\)\}, _id\)\)/,
    );
    expect(query).toMatch(
      /HAVING __g0 != '' AND eventsInRun > 0 AND matchCount >= \{p\d+:Int32\} AND candidateEvents > 0 AND NOT \(eventsBefore > 0 AND matchCountBefore >= \{p\d+:Int32\}\)/,
    );

    const values: Array<unknown> = boundValues(statement);

    expect(values).toContain(ARRIVAL.firstId);
    expect(values).toContain(ARRIVAL.lastId);
    expect(values).toContainEqual(ARRIVAL.candidateIds);
    // The threshold, for now and for before.
    expect(
      values.filter((value: unknown): boolean => {
        return value === 10;
      }),
    ).toHaveLength(2);
  });

  test("in real time, value_count counts the different values that came in before, too", () => {
    const valueCount: Extract<
      DetectionRuleDefinition,
      { kind: "correlation" }
    > = correlation(`title: Spraying
correlation:
  type: value_count
  rules: [failed_sign_in]
  group-by: [principalIp]
  timespan: 10m
  condition:
    field: principalUser
    gte: 5
---
${FAILED}`);

    const query: string = CorrelationQueries.buildCountStatement({
      window: { ...WINDOW, arrival: ARRIVAL },
      correlation: valueCount.correlation,
      steps: valueCount.steps,
      countDistinct: true,
      tableName: "oneuptime.SecurityEvent",
      limit: 10,
    }).query;

    expect(withoutParameterNumbers(query)).toContain(
      `uniqExactStateIf(toString(ifNull(${DISTINCT_USER}, '')), toString(ifNull(${DISTINCT_USER}, '')) != '' AND _id < {p}) AS __sb`,
    );
    expect(query).toContain("uniqExactMerge(__sb) OVER");
    expect(query).toContain(
      "max(__rollingDistinct) AS distinctCount, sum(__c) AS eventsInRun, max(__rollingBefore) AS matchCountBefore, max(__rollingDistinctBefore) AS distinctCountBefore",
    );
    expect(query).toMatch(
      /AND NOT \(eventsBefore > 0 AND distinctCountBefore >= \{p\d+:Int32\}\)/,
    );
  });

  test("without real time, a read names none of it", () => {
    const query: string = CorrelationQueries.buildCountStatement({
      window: WINDOW,
      correlation: eventCount.correlation,
      steps: eventCount.steps,
      countDistinct: false,
      tableName: "oneuptime.SecurityEvent",
      limit: 101,
    }).query;

    for (const part of ["__cb", "__k", "Before", "_id", "candidateEvents"]) {
      expect(query).not.toContain(part);
    }
  });

  test("a setup test's restriction is ANDed into the read", () => {
    const query: string = CorrelationQueries.buildCountStatement({
      window: {
        ...WINDOW,
        restrictTo: SQL`principalIp = ${{
          type: TableColumnType.Text,
          value: "203.0.113.77",
        }}`,
      },
      correlation: eventCount.correlation,
      steps: eventCount.steps,
      countDistinct: false,
      tableName: "oneuptime.SecurityEvent",
      limit: 10,
    }).query;

    expect(query).toMatch(/AND \(principalIp = \{p\d+:String\}\)/);
  });
});

describe("CorrelationQueries.buildTemporalStatement", () => {
  const sequence: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
    correlation(`title: Failures then success
correlation:
  type: temporal_ordered
  rules: [failed_sign_in, successful_sign_in]
  group-by: [principalUser]
  timespan: 10m
---
${FAILED}
---
${SUCCEEDED}`);

  test("reads each step's count and latest times for the groups that can match", () => {
    const query: string = CorrelationQueries.buildTemporalStatement({
      window: WINDOW,
      correlation: sequence.correlation,
      steps: sequence.steps,
      stepMinimums: [5, 1],
      minimumSteps: 2,
      tableName: "oneuptime.SecurityEvent",
      limit: 2000,
    }).query;

    expect(query).toContain(") AS __n0, ");
    expect(query).toContain(") AS __n1, ");
    expect(query).toContain(
      `groupArraySortedIf(${CORRELATION_STEP_TIMES_LIMIT})(0 - toUnixTimestamp64Milli(time), `,
    );
    expect(query).toContain(") AS __t0, ");
    expect(query).toContain(") AS __t1, ");
    expect(query).toContain("GROUP BY __g0");
    expect(query).toMatch(
      /HAVING __g0 != '' AND lastMatchAt >= \{p\d+:DateTime64\(9\)\} AND \(\(__n0 >= \{p\d+:Int32\}\) \+ \(__n1 >= \{p\d+:Int32\}\)\) >= \{p\d+:Int32\}/,
    );
    expect(query).toContain("ORDER BY lastMatchAt DESC LIMIT ");
  });

  test("in real time: each step's times again with what came in before the write, for groups with an event of it", () => {
    const statement: Statement = CorrelationQueries.buildTemporalStatement({
      window: { ...WINDOW, arrival: ARRIVAL },
      correlation: sequence.correlation,
      steps: sequence.steps,
      stepMinimums: [5, 1],
      minimumSteps: 2,
      tableName: "oneuptime.SecurityEvent",
      limit: 2000,
    });
    const query: string = statement.query;

    expect(query).toMatch(/\) AND _id < \{p\d+:String\}\) AS __tb0, /);
    expect(query).toMatch(/\) AND _id < \{p\d+:String\}\) AS __tb1, /);
    expect(query).toMatch(
      /countIf\(has\(\{p\d+:Array\(String\)\}, _id\)\) AS __k, count\(\) AS matchCount/,
    );
    expect(query).toMatch(/AND _id <= \{p\d+:String\}/);
    expect(query).toContain(
      "AND (toString(principalUser)) IN (SELECT toString(principalUser) FROM oneuptime.SecurityEvent WHERE ",
    );
    expect(query).toContain(
      "HAVING __g0 != '' AND __k > 0 AND lastMatchAt >= ",
    );
    // Two latest-times reads a step: now, and before the write.
    expect(occurrences(query, "groupArraySortedIf(")).toBe(4);
  });

  test("an aliased group-by takes the field of the step each event matched", () => {
    const aliased: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
      correlation(`title: Aliased
correlation:
  type: temporal
  rules: [failed_sign_in, successful_sign_in]
  group-by: [address]
  timespan: 5m
  aliases:
    address:
      failed_sign_in: principalIp
      successful_sign_in: targetIp
---
${FAILED}
---
${SUCCEEDED}`);

    const conditions: Array<Statement> =
      aliased.steps.map(compileStepCondition);

    const expression: string = buildGroupExpression({
      field: "address",
      correlation: aliased.correlation,
      steps: aliased.steps,
      stepConditions: conditions,
    }).query;

    expect(expression).toMatch(/^multiIf\(\(\(/);
    expect(expression).toContain("principalIp, ");
    expect(expression).toContain("targetIp, ''");

    // A field that is not an alias is the field itself.
    expect(
      buildGroupExpression({
        field: "principalUser",
        correlation: aliased.correlation,
        steps: aliased.steps,
        stepConditions: conditions,
      }).query,
    ).toBe("principalUser");
  });

  test("an event_count step is any of the rules it counts", () => {
    const counted: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
      correlation(`title: Many failures then success
correlation:
  type: temporal_ordered
  rules: [many_failures, successful_sign_in]
  group-by: [principalUser]
  timespan: 10m
---
title: Many failures
name: many_failures
correlation:
  type: event_count
  rules: [failed_sign_in, other_failure]
  timespan: 10m
  condition:
    gte: 5
---
${FAILED}
---
title: Other failure
name: other_failure
detection:
  selection:
    className: Account Change
    statusName: Failure
  condition: selection`);

    const condition: string = compileStepCondition(counted.steps[0]!).query;

    // Both rules' conditions, ORed: "((first) OR (second))", over several lines.
    expect(condition.startsWith("((")).toBe(true);
    expect(condition.endsWith("))")).toBe(true);
    expect(condition).toContain(") OR (");
  });

  test("a step that is not resolved to a rule cannot be compiled", () => {
    const unresolved: SigmaCorrelationStep = {
      reference: "elsewhere",
      title: "elsewhere",
      origin: "project",
    };

    expect(() => {
      compileStepCondition(unresolved);
    }).toThrow('Correlation step "elsewhere" is not resolved to a rule.');
  });
});

/*
 * How the events a correlation matched are read for keeping (#9795): any
 * of its steps' events, each under its group's value as the matcher names
 * the group - each group-by field's value, an alias by the step the event
 * matched, joined by " / " - so one read keeps every group it fired for.
 */
describe("buildCorrelationEventsRead", () => {
  test("reads any of its steps' events, each under its group's value", () => {
    const sequence: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
      correlation(`title: Failures then success
correlation:
  type: temporal_ordered
  rules: [failed_sign_in, successful_sign_in]
  group-by: [principalIp]
  timespan: 10m
---
${FAILED}
---
${SUCCEEDED}`);

    const read: ReturnType<typeof buildCorrelationEventsRead> =
      buildCorrelationEventsRead({
        correlation: sequence.correlation,
        steps: sequence.steps,
      });

    // Both steps' conditions, ORed, as the correlation's own reads take them.
    expect(read.condition.query.startsWith("((")).toBe(true);
    expect(read.condition.query.endsWith("))")).toBe(true);
    expect(read.condition.query).toContain(") OR (");
    expect(boundValues(read.condition)).toEqual(
      expect.arrayContaining(["failure", "success"]),
    );
    expect(read.groupExpression!.query).toBe(
      "arrayStringConcat([toString(principalIp)], ' / ')",
    );
    expect(CORRELATION_GROUP_VALUE_SEPARATOR).toBe(" / ");
  });

  test("several group-by fields are joined in their order, as the case names the group", () => {
    const counted: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
      correlation(`title: Many failures for one user from one address
correlation:
  type: event_count
  rules: [failed_sign_in]
  group-by: [principalUser, principalIp]
  timespan: 5m
  condition:
    gte: 5
---
${FAILED}`);

    expect(
      buildCorrelationEventsRead({
        correlation: counted.correlation,
        steps: counted.steps,
      }).groupExpression!.query,
    ).toBe(
      "arrayStringConcat([toString(principalUser), toString(principalIp)], ' / ')",
    );
  });

  test("an aliased field takes the field of the step each event matched", () => {
    const aliased: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
      correlation(`title: Aliased
correlation:
  type: temporal
  rules: [failed_sign_in, successful_sign_in]
  group-by: [address]
  timespan: 5m
  aliases:
    address:
      failed_sign_in: principalIp
      successful_sign_in: targetIp
---
${FAILED}
---
${SUCCEEDED}`);

    const expression: string = buildCorrelationEventsRead({
      correlation: aliased.correlation,
      steps: aliased.steps,
    }).groupExpression!.query;

    expect(expression).toMatch(/^arrayStringConcat\(\[toString\(multiIf\(/);
    expect(expression).toContain("principalIp, ");
    expect(expression).toContain("targetIp, ''");
  });

  test("a correlation that does not group keeps its events as one group", () => {
    const counted: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
      correlation(`title: Many failures anywhere
correlation:
  type: event_count
  rules: [failed_sign_in]
  timespan: 5m
  condition:
    gte: 100
---
${FAILED}`);

    expect(
      buildCorrelationEventsRead({
        correlation: counted.correlation,
        steps: counted.steps,
      }).groupExpression,
    ).toBeNull();
  });

  test("a value never becomes SQL: every value a rule holds is bound", () => {
    const counted: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
      correlation(`title: Injected
correlation:
  type: event_count
  rules: [injected]
  group-by: [principalIp]
  timespan: 5m
  condition:
    gte: 5
---
title: Injected
name: injected
detection:
  selection:
    message: "x'); DROP TABLE SecurityEvent; --"
  condition: selection`);

    const read: ReturnType<typeof buildCorrelationEventsRead> =
      buildCorrelationEventsRead({
        correlation: counted.correlation,
        steps: counted.steps,
      });

    expect(read.condition.query).not.toContain("DROP TABLE");
    expect(read.groupExpression!.query).not.toContain("DROP TABLE");
  });

  test("a step that is not resolved to a rule cannot be read", () => {
    const sequence: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
      correlation(`title: Failures then success
correlation:
  type: temporal_ordered
  rules: [failed_sign_in, successful_sign_in]
  group-by: [principalUser]
  timespan: 10m`);

    expect(() => {
      buildCorrelationEventsRead({
        correlation: sequence.correlation,
        steps: sequence.steps,
      });
    }).toThrow("is not resolved to a rule.");
  });
});

describe("CorrelationQueries.buildNewValueStatement", () => {
  const newValue: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
    correlation(`title: New address
correlation:
  type: new_value
  rules: [successful_sign_in]
  group-by: [principalUser]
  timespan: 30d
  condition:
    field: principalIp
---
${SUCCEEDED}`);

  test("this run's pairs, against the history of the same groups", () => {
    const statement: Statement = CorrelationQueries.buildNewValueStatement({
      window: WINDOW,
      historyFrom: new Date("2026-09-21T10:00:00.000Z"),
      correlation: newValue.correlation,
      steps: newValue.steps,
      tableName: "oneuptime.SecurityEvent",
      limit: 50,
    });
    const query: string = statement.query;

    expect(query.startsWith("WITH __recent AS (SELECT ")).toBe(true);
    expect(query).toContain(
      "toString(ifNull(principalUser, '')) AS __g0, toString(ifNull(principalIp, '')) AS __v0",
    );
    expect(query).toContain("HAVING __g0 != '' AND __v0 != ''");
    expect(query).toContain("GROUP BY __g0 ORDER BY firstSeenAt DESC LIMIT ");

    /*
     * #12244: the history once - its events as their pairs and as their
     * groups alone - against this run's pairs asking both, in one join.
     */
    expect(query).toContain(
      "SELECT __h0, if(__historyGroupAlone = 1, '', __hv0) AS __ha0 FROM (SELECT toString(ifNull(principalUser, '')) AS __h0, toString(ifNull(principalIp, '')) AS __hv0 FROM oneuptime.SecurityEvent WHERE ",
    );
    expect(query).toContain(
      ") AND (toString(ifNull(principalUser, ''))) IN (SELECT __g0 FROM __recent)) ARRAY JOIN [0, 1] AS __historyGroupAlone) AS __history RIGHT SEMI JOIN (SELECT __g0, __v0, __groupAlone, if(__groupAlone = 1, '', __v0) AS __q0, ",
    );
    expect(query).toContain(
      " FROM __recent ARRAY JOIN [0, 1] AS __groupAlone) AS __run ON __history.__h0 = __run.__g0 AND __history.__ha0 = __run.__q0 GROUP BY __run.__g0, __run.__v0 HAVING min(__run.__groupAlone) = 1) GROUP BY __g0 ",
    );
    // No IN set of the history's: what it saw is the join's to answer.
    expect(query).not.toContain("NOT IN");
    expect(occurrences(query, " IN (SELECT ")).toBe(1);
    // The run: read for the join and for the groups the history is narrowed to.
    expect(occurrences(query, "FROM __recent")).toBe(2);

    // Two reads of the project: this run's, and the history once; never another project's.
    const projectReads: number = query.split("projectId = {p").length - 1;
    expect(projectReads).toBe(2);
    expect(occurrences(query, "FROM oneuptime.SecurityEvent WHERE ")).toBe(2);

    const values: Array<unknown> = boundValues(statement);
    expect(values).toContain("2026-09-21 10:00:00.000000000");
  });

  test("groups and values of several fields: each field a column of the join, every value blanked when a pair asks for its group alone", () => {
    const route: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
      correlation(`title: New route
correlation:
  type: new_value
  rules: [successful_sign_in]
  group-by: [principalUser, principalHost]
  timespan: 30d
  condition:
    field: [principalIp, targetHost]
---
${SUCCEEDED}`);
    const statement: Statement = CorrelationQueries.buildNewValueStatement({
      window: WINDOW,
      historyFrom: new Date("2026-09-21T10:00:00.000Z"),
      correlation: route.correlation,
      steps: route.steps,
      tableName: "oneuptime.SecurityEvent",
      limit: 50,
    });
    const query: string = statement.query;

    expect(query).toContain(
      "SELECT __h0, __h1, if(__historyGroupAlone = 1, '', __hv0) AS __ha0, if(__historyGroupAlone = 1, '', __hv1) AS __ha1 FROM (SELECT ",
    );
    expect(query).toContain(
      "SELECT __g0, __g1, __v0, __v1, __groupAlone, if(__groupAlone = 1, '', __v0) AS __q0, if(__groupAlone = 1, '', __v1) AS __q1, ",
    );
    expect(query).toContain(
      " ON __history.__h0 = __run.__g0 AND __history.__h1 = __run.__g1 AND __history.__ha0 = __run.__q0 AND __history.__ha1 = __run.__q1 GROUP BY __run.__g0, __run.__g1, __run.__v0, __run.__v1 HAVING min(__run.__groupAlone) = 1) GROUP BY __g0, __g1 ",
    );
    expect(query).toContain("arrayStringConcat([__v0, __v1], ' / ')");
    // A pair of the run has every value: none of its questions is its group's.
    expect(query).toContain(
      "HAVING __g0 != '' AND __g1 != '' AND __v0 != '' AND __v1 != ''",
    );
    expect(occurrences(query, "projectId = {p")).toBe(2);
  });

  test("no name the statement gives is a column's own, read as something else", () => {
    const statement: Statement = CorrelationQueries.buildNewValueStatement({
      window: { ...WINDOW, arrival: ARRIVAL },
      historyFrom: new Date("2026-09-21T10:00:00.000Z"),
      correlation: newValue.correlation,
      steps: newValue.steps,
      tableName: "oneuptime.SecurityEvent",
      limit: 50,
    });

    expect(findAliasShadows(statement.query)).toEqual([]);
  });

  test("in real time: only the pairs the write brought, as it found the run and the history", () => {
    const statement: Statement = CorrelationQueries.buildNewValueStatement({
      window: { ...WINDOW, arrival: ARRIVAL },
      historyFrom: new Date("2026-09-21T10:00:00.000Z"),
      correlation: newValue.correlation,
      steps: newValue.steps,
      tableName: "oneuptime.SecurityEvent",
      limit: 50,
    });
    const query: string = statement.query;

    expect(query).toMatch(
      /min\(_id\) AS __firstArrivalId, countIf\(has\(\{p\d+:Array\(String\)\}, _id\)\) AS __k FROM /,
    );
    expect(query).toMatch(
      /HAVING __g0 != '' AND __v0 != '' AND __k > 0 AND __firstArrivalId >= \{p\d+:String\}\) SELECT /,
    );
    // The run and the history's one read take the window as the write found it.
    expect(occurrences(query, "_id <= {p")).toBe(2);
    expect(query).toContain(
      "AND (toString(principalUser)) IN (SELECT toString(principalUser) FROM oneuptime.SecurityEvent WHERE ",
    );
    expect(boundValues(statement)).toContain(ARRIVAL.firstId);
  });
});

/*
 * #10432: given the moment a run reads at, every read of a correlation -
 * the run's own, a count's rolling window, a sequence's steps, and the
 * read of a First seen rule's history - holds only the events still kept
 * then (retentionDate), so an event past its retention is never history,
 * whether or not its part is deleted yet. Without it, nothing changes.
 */
describe("a correlation's reads of the events the project keeps", () => {
  const KEPT_AT: Date = new Date("2026-10-21T10:06:00.000Z");
  const KEPT: RegExp = /retentionDate >= \{p\d+:DateTime\}/g;

  const firstSeen: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
    correlation(`title: New address
correlation:
  type: new_value
  rules: [successful_sign_in]
  group-by: [principalUser]
  timespan: 30d
  condition:
    field: principalIp
---
${SUCCEEDED}`);

  const count: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
    correlation(`title: Many failures
correlation:
  type: event_count
  rules: [failed_sign_in]
  group-by: [principalIp]
  timespan: 10m
  condition:
    gte: 5
---
${FAILED}`);

  const sequence: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
    correlation(`title: Failure then success
correlation:
  type: temporal_ordered
  rules: [failed_sign_in, successful_sign_in]
  group-by: [principalUser]
  timespan: 10m
---
${FAILED}
---
${SUCCEEDED}`);

  function keptReads(statement: Statement): number {
    return (statement.query.match(KEPT) || []).length;
  }

  test("a First seen rule: the run's pairs and the read of the history", () => {
    const statement: Statement = CorrelationQueries.buildNewValueStatement({
      window: { ...WINDOW, keptAt: KEPT_AT },
      historyFrom: new Date("2026-09-21T10:00:00.000Z"),
      correlation: firstSeen.correlation,
      steps: firstSeen.steps,
      tableName: "oneuptime.SecurityEvent",
      limit: 50,
    });

    expect(keptReads(statement)).toBe(2);
    expect(boundValues(statement)).toContain("2026-10-21 10:06:00");
    // Each read keeps its own project and time bounds beside it.
    expect(occurrences(statement.query, "projectId = {p")).toBe(2);
  });

  test("a First seen rule in real time: the write's reads too", () => {
    const statement: Statement = CorrelationQueries.buildNewValueStatement({
      window: { ...WINDOW, arrival: ARRIVAL, keptAt: KEPT_AT },
      historyFrom: new Date("2026-09-21T10:00:00.000Z"),
      correlation: firstSeen.correlation,
      steps: firstSeen.steps,
      tableName: "oneuptime.SecurityEvent",
      limit: 50,
    });

    expect(keptReads(statement)).toBe(2);
  });

  test("a count's rolling window", () => {
    const statement: Statement = CorrelationQueries.buildCountStatement({
      window: { ...WINDOW, keptAt: KEPT_AT },
      correlation: count.correlation,
      steps: count.steps,
      countDistinct: false,
      tableName: "oneuptime.SecurityEvent",
      limit: 50,
    });

    expect(keptReads(statement)).toBe(1);
    expect(boundValues(statement)).toContain("2026-10-21 10:06:00");
  });

  test("a sequence's steps", () => {
    const statement: Statement = CorrelationQueries.buildTemporalStatement({
      window: { ...WINDOW, keptAt: KEPT_AT },
      correlation: sequence.correlation,
      steps: sequence.steps,
      stepMinimums: [1, 1],
      minimumSteps: 2,
      tableName: "oneuptime.SecurityEvent",
      limit: 50,
    });

    expect(keptReads(statement)).toBe(1);
  });

  test("without the moment it reads at, no read names retention, as before", () => {
    expect(
      keptReads(
        CorrelationQueries.buildNewValueStatement({
          window: WINDOW,
          historyFrom: new Date("2026-09-21T10:00:00.000Z"),
          correlation: firstSeen.correlation,
          steps: firstSeen.steps,
          tableName: "oneuptime.SecurityEvent",
          limit: 50,
        }),
      ),
    ).toBe(0);
    expect(
      keptReads(
        CorrelationQueries.buildCountStatement({
          window: WINDOW,
          correlation: count.correlation,
          steps: count.steps,
          countDistinct: false,
          tableName: "oneuptime.SecurityEvent",
          limit: 50,
        }),
      ),
    ).toBe(0);
  });
});

/*
 * #12528: a correlation read keeps to its groups with an IN of the table
 * itself - the groups a real-time write names, and a First seen rule's
 * run's groups for its history. A sharded install reads the table through
 * a Distributed table, where a plain IN of it was refused on two shards
 * (Code 288): every read asks ClickHouse to read such a set once and hand
 * it to every shard (distributed_product_mode = 'global'). The IN stays a
 * plain IN in the text: on one shard ClickHouse keeps it as written, in
 * PREWHERE, which a GLOBAL IN written out never is. The real-server suites
 * (App Tests/Telemetry/SecurityRealTimeCountingClickhouse and
 * SecurityNewValueHistoryClickhouse) read each through two shards.
 */
describe("a correlation's reads on a sharded install", () => {
  const SHARDED_SETTING: RegExp =
    / SETTINGS [^\n]*\bdistributed_product_mode = 'global'(, |$)/;

  const firstSeen: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
    correlation(`title: New address
correlation:
  type: new_value
  rules: [successful_sign_in]
  group-by: [principalUser]
  timespan: 30d
  condition:
    field: principalIp
---
${SUCCEEDED}`);

  const count: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
    correlation(`title: Many failures
correlation:
  type: event_count
  rules: [failed_sign_in]
  group-by: [principalIp]
  timespan: 10m
  condition:
    gte: 5
---
${FAILED}`);

  const sequence: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
    correlation(`title: Failure then success
correlation:
  type: temporal_ordered
  rules: [failed_sign_in, successful_sign_in]
  group-by: [principalUser]
  timespan: 10m
---
${FAILED}
---
${SUCCEEDED}`);

  function statements(
    window: CorrelationReadWindow,
  ): Array<[string, Statement]> {
    return [
      [
        "a count",
        CorrelationQueries.buildCountStatement({
          window,
          correlation: count.correlation,
          steps: count.steps,
          countDistinct: false,
          tableName: "oneuptime.SecurityEvent",
          limit: 50,
        }),
      ],
      [
        "a sequence",
        CorrelationQueries.buildTemporalStatement({
          window,
          correlation: sequence.correlation,
          steps: sequence.steps,
          stepMinimums: [1, 1],
          minimumSteps: 2,
          tableName: "oneuptime.SecurityEvent",
          limit: 50,
        }),
      ],
      [
        "a First seen rule",
        CorrelationQueries.buildNewValueStatement({
          window,
          historyFrom: new Date("2026-09-21T10:00:00.000Z"),
          correlation: firstSeen.correlation,
          steps: firstSeen.steps,
          tableName: "oneuptime.SecurityEvent",
          limit: 50,
        }),
      ],
    ];
  }

  test("in real time, every read keeps to the write's groups with a plain IN of the table, and asks for its set to be handed to the shards", () => {
    for (const [name, statement] of statements({
      ...WINDOW,
      arrival: ARRIVAL,
    })) {
      expect([name, SHARDED_SETTING.test(statement.query)]).toEqual([
        name,
        true,
      ]);
      expect([name, statement.query.includes("GLOBAL IN")]).toEqual([
        name,
        false,
      ]);
      expect([
        name,
        statement.query.includes(
          ") IN (SELECT toString(principalUser) FROM oneuptime.SecurityEvent WHERE ",
        ) ||
          statement.query.includes(
            ") IN (SELECT toString(principalIp) FROM oneuptime.SecurityEvent WHERE ",
          ),
      ]).toEqual([name, true]);
    }
  });

  test("a scheduled run's reads ask the same; a First seen rule's history keeps to its run's groups with a plain IN", () => {
    const read: Array<[string, Statement]> = statements(WINDOW);

    for (const [name, statement] of read) {
      expect([name, SHARDED_SETTING.test(statement.query)]).toEqual([
        name,
        true,
      ]);
      expect([name, statement.query.includes("GLOBAL")]).toEqual([name, false]);
    }

    expect(read[2]![1].query).toContain(
      ") IN (SELECT __g0 FROM __recent)) ARRAY JOIN [0, 1] AS __historyGroupAlone",
    );
  });
});

/*
 * A correlation's steps that read watchlists carry them bound
 * (bindSigmaWatchlists): each step's condition matches the list's values,
 * in every place a statement names the step - and a read that would carry
 * more than one request can is refused before it is sent.
 */
describe("correlation steps that read watchlists", () => {
  const VIP_COUNT: string = `title: Five VIP failures
correlation:
  type: event_count
  rules:
    - vip_failure
  group-by:
    - principalUser
  timespan: 10m
  condition:
    gte: 5
---
title: VIP failure
name: vip_failure
detection:
  selection:
    principalUser|expand: '%vip_users%'
    statusName: Failure
  condition: selection`;

  function vipList(values: Array<string>): SigmaWatchlist {
    return {
      name: "vip_users",
      entityType: SecurityEntityType.User,
      exactValues: values,
      patterns: [],
      ranges: [],
    };
  }

  function boundSteps(values: Array<string>): Array<SigmaCorrelationStep> {
    const definition: DetectionRuleDefinition = bindSigmaWatchlists(
      correlation(VIP_COUNT),
      { vip_users: vipList(values) },
    );

    return (definition as { steps: Array<SigmaCorrelationStep> }).steps;
  }

  test("a bound step's condition matches the list's values", () => {
    const condition: Statement = compileStepCondition(
      boundSteps(["alice", "bob"])[0]!,
    );

    expect(condition.query).toContain(
      "lowerUTF8(principalUser) IN (SELECT arrayJoin(CAST(unhex(identity({p0:String})), 'Array(String)')))",
    );
    expect(readStatementValues(condition)).toContainEqual(["alice", "bob"]);
  });

  test("a step that is not bound is refused by name", () => {
    expect(() => {
      return compileStepCondition(correlation(VIP_COUNT).steps[0]!);
    }).toThrow("There is no watchlist named vip_users in this project.");
  });

  test("a read too large for one request is refused before it is sent", async () => {
    const values: Array<string> = [];

    for (let index: number = 0; index < 5000; index++) {
      values.push(`${"u".repeat(240)}${index}`);
    }

    getJestSpyOn(
      SecurityEventService.database,
      "getDatasourceOptions",
    ).mockReturnValue({ database: "oneuptime" } as never);
    const execute: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
      SecurityEventService,
      "executeQuery",
    );

    await expect(
      CorrelationQueries.findCountGroups({
        window: WINDOW,
        correlation: correlation(VIP_COUNT).correlation,
        steps: boundSteps(values),
        countDistinct: false,
        limit: 10,
      }),
    ).rejects.toThrow(
      "This rule reads more watchlist values than one read can send to the database",
    );
    expect(execute).not.toHaveBeenCalled();

    jest.restoreAllMocks();
  });
});

/*
 * #10337: a scheduled run reads a correlation's window as what ARRIVED in
 * the run found it (DetectionRunArrival) - by createdAt where real time
 * reads by id: what had arrived by the run's end, what had arrived by the
 * rule's last run, and what arrived in between, within a day of when it
 * happened. A burst, a sequence or a new value fires once, by the run whose
 * arrivals made it hold, whenever they happened.
 */
describe("a correlation's reads in a scheduled run, by what arrived", () => {
  const RUN: NonNullable<CorrelationReadWindow["arrival"]> = {
    kind: "run",
    arrivedAfter: new Date("2026-10-21T10:07:00.000Z"),
    arrivedUntil: new Date("2026-10-21T10:12:00.000Z"),
    candidateStartTime: new Date("2026-10-21T10:00:00.000Z"),
    candidateEndTime: new Date("2026-10-21T10:05:00.000Z"),
  };

  const AS_IT_STOOD: RegExp = /createdAt <= \{p\d+:DateTime\}/;
  const ARRIVED_IN_THE_RUN: RegExp =
    /\(createdAt > \{p\d+:DateTime\} AND createdAt <= \{p\d+:DateTime\} AND time >= createdAt - toIntervalSecond\(\{p\d+:Int32\}\)\)/;

  test("a count: counted with what had arrived by the run's end and by the last run, firing a group the run's arrivals made hold", () => {
    const eventCount: Extract<
      DetectionRuleDefinition,
      { kind: "correlation" }
    > = correlation(`title: Brute force
correlation:
  type: event_count
  rules: [failed_sign_in]
  group-by: [principalIp]
  timespan: 10m
  condition:
    gte: 10
---
${FAILED}`);

    const statement: Statement = CorrelationQueries.buildCountStatement({
      window: { ...WINDOW, arrival: RUN },
      correlation: eventCount.correlation,
      steps: eventCount.steps,
      countDistinct: false,
      tableName: "oneuptime.SecurityEvent",
      limit: 101,
    });
    const query: string = statement.query;

    expect(query).toMatch(
      /countIf\(createdAt <= \{p\d+:DateTime\}\) AS __cb, countIf\(\(createdAt > \{p\d+:DateTime\} AND createdAt <= \{p\d+:DateTime\} AND time >= createdAt - toIntervalSecond\(\{p\d+:Int32\}\)\)\) AS __k/,
    );
    expect(query).toMatch(AS_IT_STOOD);
    expect(query).toMatch(ARRIVED_IN_THE_RUN);
    expect(query).toMatch(
      /HAVING __g0 != '' AND eventsInRun > 0 AND matchCount >= \{p\d+:Int32\} AND candidateEvents > 0 AND NOT \(eventsBefore > 0 AND matchCountBefore >= \{p\d+:Int32\}\)/,
    );
    // Nothing by id: a run's events are not a write's.
    expect(query).not.toContain("_id");

    const values: Array<unknown> = boundValues(statement);

    expect(values).toContain("2026-10-21 10:07:00");
    expect(values).toContain("2026-10-21 10:12:00");
    expect(values).toContain(24 * 60 * 60);
  });

  test("a sequence: each step's times again with what had arrived by the last run, for groups the run's arrivals name", () => {
    const sequence: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
      correlation(`title: Failures then success
correlation:
  type: temporal_ordered
  rules: [failed_sign_in, successful_sign_in]
  group-by: [principalUser]
  timespan: 10m
---
${FAILED}
---
${SUCCEEDED}`);

    const query: string = CorrelationQueries.buildTemporalStatement({
      window: { ...WINDOW, arrival: RUN },
      correlation: sequence.correlation,
      steps: sequence.steps,
      stepMinimums: [5, 1],
      minimumSteps: 2,
      tableName: "oneuptime.SecurityEvent",
      limit: 2000,
    }).query;

    expect(query).toMatch(/\) AND createdAt <= \{p\d+:DateTime\}\) AS __tb0, /);
    expect(query).toMatch(/\) AND createdAt <= \{p\d+:DateTime\}\) AS __tb1, /);
    expect(query).toMatch(ARRIVED_IN_THE_RUN);
    expect(query).toContain(
      "AND (toString(principalUser)) IN (SELECT toString(principalUser) FROM oneuptime.SecurityEvent WHERE ",
    );
    expect(query).not.toContain("_id");
  });

  test("a new value: a pair none of whose events had arrived by the last run, against the history as the run found it", () => {
    const newValue: Extract<DetectionRuleDefinition, { kind: "correlation" }> =
      correlation(`title: New address
correlation:
  type: new_value
  rules: [successful_sign_in]
  group-by: [principalUser]
  timespan: 30d
  condition:
    field: principalIp
---
${SUCCEEDED}`);

    const statement: Statement = CorrelationQueries.buildNewValueStatement({
      window: { ...WINDOW, arrival: RUN },
      historyFrom: new Date("2026-09-21T10:00:00.000Z"),
      correlation: newValue.correlation,
      steps: newValue.steps,
      tableName: "oneuptime.SecurityEvent",
      limit: 50,
    });
    const query: string = statement.query;

    expect(query).toMatch(
      /min\(createdAt\) AS __firstArrivedAt, countIf\(\(createdAt > \{p\d+:DateTime\} AND createdAt <= \{p\d+:DateTime\} AND time >= createdAt - toIntervalSecond\(\{p\d+:Int32\}\)\)\) AS __k FROM /,
    );
    expect(query).toMatch(
      /HAVING __g0 != '' AND __v0 != '' AND __k > 0 AND __firstArrivedAt > \{p\d+:DateTime\}\) SELECT /,
    );
    // The run and both reads of the history take the window as the run found it.
    expect(occurrences(query, "createdAt <= {p")).toBeGreaterThanOrEqual(3);
    expect(query).not.toContain("_id");
    expect(boundValues(statement)).toContain("2026-10-21 10:07:00");
  });
});
