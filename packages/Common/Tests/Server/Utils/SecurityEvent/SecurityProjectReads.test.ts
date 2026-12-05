import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import SecurityDataArrivals, {
  SECURITY_DATA_ARRIVAL_MARGIN_IN_MS,
  SECURITY_PROJECT_IDLE_TURN_INTERVAL_IN_MS,
} from "../../../../Server/Utils/SecurityEvent/SecurityDataArrivals";
import {
  SecurityProjectWatermark,
  buildDueFeedProjectsStatement,
  buildDueRuleProjectsStatement,
  buildDueRulesOfProjectStatement,
  buildForwardProjectsStatement,
  buildIntelMatchProjectsStatement,
  buildLogScanProjectsStatement,
  buildTelemetryScanProjectsStatement,
  projectsWithTurnsDue,
  readDueRules,
  readProjectIds,
  readWatermarks,
} from "../../../../Server/Utils/SecurityEvent/SecurityProjectReads";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import ObjectID from "../../../../Types/ObjectID";
import {
  DETECTION_EVALUATION_DELAY_IN_SECONDS,
  DETECTION_RETRY_AFTER_FAILURE_IN_MINUTES,
} from "../../../../Types/SecurityEvent/DetectionFindingConstants";
import { THREAT_INTEL_DEFAULT_POLL_INTERVAL_IN_MINUTES } from "../../../../Types/SecurityEvent/ThreatIntelConstants";
import {
  answerArrivals,
  stampsOf,
} from "../../TestingUtils/SecurityProjectReads";

/*
 * THE SECURITY CRONS' ONE READ EACH (#12148): the statements, what their
 * rows are read as, and which projects a cron puts in line. The statements
 * themselves run on Postgres in SecurityProjectReadsPostgres.test.ts.
 */

const PROJECT_A: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const PROJECT_B: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const PROJECT_C: string = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const NOW: Date = new Date("2026-12-03T10:00:00.000Z");

function minutesBefore(minutes: number): Date {
  return new Date(NOW.getTime() - minutes * 60 * 1000);
}

function ids(projectIds: Array<ObjectID>): Array<string> {
  return projectIds.map((projectId: ObjectID): string => {
    return projectId.toString();
  });
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the statements", () => {
  test("each pipeline that reads what arrives asks its own table for its live, enabled rows - one row a project - with no page limit", () => {
    for (const [statement, table, readThrough, lastTurn] of [
      [
        buildLogScanProjectsStatement(),
        "SecurityLogSource",
        "cursor",
        "lastScannedAt",
      ],
      [
        buildForwardProjectsStatement(),
        "SecurityEventDestination",
        "cursor",
        "lastAttemptAt",
      ],
      [
        buildIntelMatchProjectsStatement(),
        "ThreatIntelFeed",
        "lastEvaluatedAt",
        "lastEvaluatedAt",
      ],
    ] as const) {
      expect(statement.sql).toContain(`FROM "${table}"`);
      expect(statement.sql).toContain(
        `WHERE "isEnabled" = true AND "deletedAt" IS NULL`,
      );
      expect(statement.sql).toContain(`GROUP BY "projectId"`);
      expect(statement.sql).toContain(`NULL AS "kind"`);
      expect(statement.sql).toContain(`"${readThrough}"`);
      expect(statement.sql).toContain(
        `CASE WHEN bool_or("${lastTurn}" IS NULL) THEN NULL ELSE min("${lastTurn}") END AS "lastTurnAt"`,
      );
      expect(statement.sql).not.toMatch(/\bLIMIT\b|\bOFFSET\b/i);
      expect(statement.params).toEqual([]);
    }
  });

  test("a cursor counts only as the scans write it; anything else reads as not read yet", () => {
    const sql: string = buildLogScanProjectsStatement().sql;

    expect(sql).toContain(
      `(CASE WHEN "cursor" ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\\.[0-9]{3}Z$' THEN "cursor" END)`,
    );
    // A matching check's own time is a date: read as it is.
    expect(buildIntelMatchProjectsStatement().sql).toContain(
      `CASE WHEN bool_or("lastEvaluatedAt" IS NULL) THEN NULL ELSE min("lastEvaluatedAt") END AS "readThrough"`,
    );
  });

  test("the telemetry scan's asks for the kinds it reads, one row a project and kind", () => {
    const statement: ReturnType<typeof buildTelemetryScanProjectsStatement> =
      buildTelemetryScanProjectsStatement(["Traces", "AuditLog"]);

    expect(statement.sql).toContain(`FROM "SecurityTelemetrySource"`);
    expect(statement.sql).toContain(`"kind" AS "kind"`);
    expect(statement.sql).toContain(`AND "kind" = ANY($1::text[])`);
    expect(statement.sql).toContain(`GROUP BY "projectId", "kind"`);
    expect(statement.params).toEqual([["Traces", "AuditLog"]]);
  });

  test("the feeds' polling asks for the projects with a feed due, at the time it is asked", () => {
    const statement: ReturnType<typeof buildDueFeedProjectsStatement> =
      buildDueFeedProjectsStatement(NOW);

    expect(statement.sql).toMatch(
      /^SELECT DISTINCT "projectId" FROM "ThreatIntelFeed"/,
    );
    expect(statement.sql).toContain(
      `WHERE "isEnabled" = true AND "deletedAt" IS NULL`,
    );
    expect(statement.params).toEqual([
      NOW.toISOString(),
      THREAT_INTEL_DEFAULT_POLL_INTERVAL_IN_MINUTES,
    ]);
    expect(statement.sql).not.toMatch(/\bLIMIT\b|\bOFFSET\b/i);
  });

  test("the detection rules ask for the projects with a scheduled rule due, its retry after a failure as well", () => {
    const statement: ReturnType<typeof buildDueRuleProjectsStatement> =
      buildDueRuleProjectsStatement(NOW);

    expect(statement.sql).toMatch(
      /^SELECT DISTINCT "projectId" FROM "DetectionRule"/,
    );
    expect(statement.sql).toContain(
      `WHERE "isEnabled" = true AND "isRealTime" = false AND "deletedAt" IS NULL`,
    );
    expect(statement.sql).toContain(`"lastFailedAt"`);
    expect(statement.params).toEqual([
      NOW.toISOString(),
      DETECTION_RETRY_AFTER_FAILURE_IN_MINUTES,
      DETECTION_EVALUATION_DELAY_IN_SECONDS,
    ]);
    expect(statement.sql).not.toMatch(/\bLIMIT\b|\bOFFSET\b/i);
  });

  test("a project's turn asks for its due rules alone, by the cron's own condition, and none of their YAML (#12382)", () => {
    const cron: ReturnType<typeof buildDueRuleProjectsStatement> =
      buildDueRuleProjectsStatement(NOW);
    const turn: ReturnType<typeof buildDueRulesOfProjectStatement> =
      buildDueRulesOfProjectStatement(new ObjectID(PROJECT_A), NOW);

    expect(turn.sql).toMatch(
      /^SELECT "_id", "evaluationIntervalInMinutes", "lastEvaluatedAt", "evaluatingUntil", "lastFailedAt" FROM "DetectionRule"\n/,
    );
    expect(turn.sql).toContain(
      `WHERE "projectId" = $4 AND ${cron.sql.split("\nWHERE ")[1]!}\nORDER BY "_id"`,
    );
    expect(turn.sql).not.toMatch(/sigmaRuleYaml|description/);
    expect(turn.params).toEqual([...cron.params, PROJECT_A]);
    expect(turn.sql).not.toMatch(/\bLIMIT\b|\bOFFSET\b/i);
  });
});

describe("what the rows are read as", () => {
  test("a watermark: its project, its kind, and its two times - from a date or a cursor's text", () => {
    expect(
      readWatermarks([
        {
          projectId: PROJECT_A,
          kind: null,
          readThrough: "2026-12-03T09:59:30.000Z",
          lastTurnAt: new Date("2026-12-03T09:59:45.000Z"),
        },
        {
          projectId: PROJECT_B,
          kind: "Traces",
          readThrough: null,
          lastTurnAt: null,
        },
      ]),
    ).toEqual([
      {
        projectId: PROJECT_A,
        kind: null,
        readThrough: new Date("2026-12-03T09:59:30.000Z"),
        lastTurnAt: new Date("2026-12-03T09:59:45.000Z"),
      },
      {
        projectId: PROJECT_B,
        kind: "Traces",
        readThrough: null,
        lastTurnAt: null,
      },
    ]);
  });

  test("a time that cannot be read is no time; a row with no project is left out", () => {
    expect(
      readWatermarks([
        {
          projectId: PROJECT_A,
          readThrough: "yesterday",
          lastTurnAt: "",
        },
        { projectId: "", readThrough: null, lastTurnAt: null },
        { projectId: "not-a-project", readThrough: null, lastTurnAt: null },
        { readThrough: null, lastTurnAt: null },
      ]),
    ).toEqual([
      {
        projectId: PROJECT_A,
        kind: null,
        readThrough: null,
        lastTurnAt: null,
      },
    ]);
    expect(readWatermarks(undefined)).toEqual([]);
    expect(readWatermarks({ rows: [] })).toEqual([]);
  });

  test("a due rule: its id, its interval and its three times, as a turn reads them - from a date or text, and nothing that cannot be read", () => {
    const ruleA: string = "dddddddd-dddd-4ddd-8ddd-dddddddddd01";
    const ruleB: string = "dddddddd-dddd-4ddd-8ddd-dddddddddd02";

    expect(
      readDueRules([
        {
          _id: ruleA,
          evaluationIntervalInMinutes: 5,
          lastEvaluatedAt: new Date("2026-12-03T09:50:00.000Z"),
          evaluatingUntil: null,
          lastFailedAt: "2026-12-03T09:40:00.000Z",
        },
        {
          _id: ruleB,
          evaluationIntervalInMinutes: "15",
          lastEvaluatedAt: null,
          evaluatingUntil: "not a time",
        },
        { _id: ruleA, evaluationIntervalInMinutes: null },
        { _id: "not-a-rule", evaluationIntervalInMinutes: 5 },
        { evaluationIntervalInMinutes: 5 },
      ]),
    ).toEqual([
      {
        id: ruleA,
        evaluationIntervalInMinutes: 5,
        lastEvaluatedAt: new Date("2026-12-03T09:50:00.000Z"),
        evaluatingUntil: null,
        lastFailedAt: new Date("2026-12-03T09:40:00.000Z"),
      },
      {
        id: ruleB,
        evaluationIntervalInMinutes: 15,
        lastEvaluatedAt: null,
        evaluatingUntil: null,
        lastFailedAt: null,
      },
      {
        id: ruleA,
        evaluationIntervalInMinutes: null,
        lastEvaluatedAt: null,
        evaluatingUntil: null,
        lastFailedAt: null,
      },
    ]);
    expect(readDueRules(undefined)).toEqual([]);
  });

  test("project ids, in the order they came; anything else left out", () => {
    expect(
      ids(
        readProjectIds([
          { projectId: PROJECT_B },
          { projectId: PROJECT_A },
          { projectId: null },
          { projectId: "drop table" },
        ]),
      ),
    ).toEqual([PROJECT_B, PROJECT_A]);
    expect(readProjectIds(null)).toEqual([]);
  });
});

describe("the projects a cron puts in line", () => {
  const READ_THROUGH: Date = minutesBefore(2);

  function watermark(
    projectId: string,
    data: Partial<SecurityProjectWatermark> = {},
  ): SecurityProjectWatermark {
    return {
      projectId,
      kind: null,
      readThrough: READ_THROUGH,
      lastTurnAt: minutesBefore(1),
      ...data,
    };
  }

  test("a project with nothing new since what its turns read is left out; one with something new, or a source never read, is put in line (#12148)", async () => {
    const read: SpyInstance<typeof SecurityDataArrivals.read> = answerArrivals({
      [AnalyticsTableName.Log]: stampsOf({
        [PROJECT_A]: READ_THROUGH.getTime() + 1000,
        [PROJECT_B]:
          READ_THROUGH.getTime() - SECURITY_DATA_ARRIVAL_MARGIN_IN_MS,
      }),
    });

    const due: Array<ObjectID> = await projectsWithTurnsDue({
      watermarks: [
        watermark(PROJECT_A),
        watermark(PROJECT_B),
        watermark(PROJECT_C, { readThrough: null }),
      ],
      tableOf: (): string => {
        return AnalyticsTableName.Log;
      },
      now: NOW,
    });

    expect(ids(due)).toEqual([PROJECT_A, PROJECT_C]);
    // One read of the table's stamps, for every project of it.
    expect(read).toHaveBeenCalledTimes(1);
    expect(read).toHaveBeenCalledWith(AnalyticsTableName.Log, [
      PROJECT_A,
      PROJECT_B,
      PROJECT_C,
    ]);
  });

  test("before this change every project with an enabled source was put in line every minute; a quiet one now has a turn every few minutes", async () => {
    answerArrivals({ [AnalyticsTableName.Log]: stampsOf({}) });

    const atMinute: (
      minutesSinceTurn: number,
    ) => Promise<Array<string>> = async (
      minutesSinceTurn: number,
    ): Promise<Array<string>> => {
      return ids(
        await projectsWithTurnsDue({
          watermarks: [
            watermark(PROJECT_A, {
              lastTurnAt: minutesBefore(minutesSinceTurn),
            }),
          ],
          tableOf: (): string => {
            return AnalyticsTableName.Log;
          },
          now: NOW,
        }),
      );
    };

    const idleMinutes: number =
      SECURITY_PROJECT_IDLE_TURN_INTERVAL_IN_MS / 60 / 1000;

    for (let minute: number = 1; minute < idleMinutes; minute++) {
      expect(await atMinute(minute)).toEqual([]);
    }

    expect(await atMinute(idleMinutes)).toEqual([PROJECT_A]);
  });

  test("with the stamps unknown every project is put in line, as before", async () => {
    answerArrivals({});

    const due: Array<ObjectID> = await projectsWithTurnsDue({
      watermarks: [watermark(PROJECT_A), watermark(PROJECT_B)],
      tableOf: (): string => {
        return AnalyticsTableName.SecurityEvent;
      },
      now: NOW,
    });

    expect(ids(due)).toEqual([PROJECT_A, PROJECT_B]);
  });

  test("a project with several kinds is put in line once when one of them has something new, each kind read against its own table", async () => {
    const read: SpyInstance<typeof SecurityDataArrivals.read> = answerArrivals({
      [AnalyticsTableName.Span]: stampsOf({
        [PROJECT_A]: READ_THROUGH.getTime() + 1000,
      }),
      [AnalyticsTableName.AuditLog]: stampsOf({
        [PROJECT_A]: READ_THROUGH.getTime() + 1000,
      }),
      [AnalyticsTableName.NetworkFlow]: stampsOf({}),
    });
    const tables: Record<string, string> = {
      Traces: AnalyticsTableName.Span,
      AuditLog: AnalyticsTableName.AuditLog,
      NetworkFlows: AnalyticsTableName.NetworkFlow,
    };

    const due: Array<ObjectID> = await projectsWithTurnsDue({
      watermarks: [
        watermark(PROJECT_A, { kind: "Traces" }),
        watermark(PROJECT_A, { kind: "AuditLog" }),
        watermark(PROJECT_B, { kind: "NetworkFlows" }),
        // A kind the pipeline does not read: no turn of it, and no read.
        watermark(PROJECT_C, { kind: "CloudAudit", readThrough: null }),
      ],
      tableOf: (kind: string | null): string | null => {
        return (kind && tables[kind]) || null;
      },
      now: NOW,
    });

    expect(ids(due)).toEqual([PROJECT_A]);
    expect(
      read.mock.calls.map((call: Array<unknown>): unknown => {
        return call[0];
      }),
    ).toEqual([
      AnalyticsTableName.Span,
      AnalyticsTableName.AuditLog,
      AnalyticsTableName.NetworkFlow,
    ]);
  });

  test("no watermarks: nothing read, nothing put in line", async () => {
    const read: SpyInstance<typeof SecurityDataArrivals.read> = answerArrivals(
      {},
    );

    expect(
      await projectsWithTurnsDue({
        watermarks: [],
        tableOf: (): string => {
          return AnalyticsTableName.Log;
        },
        now: NOW,
      }),
    ).toEqual([]);
    expect(read).not.toHaveBeenCalled();
  });
});
