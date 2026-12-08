import AnalyticsDatabaseService, {
  FIRST_ROW_READS_PER_STATEMENT,
  PROJECT_IDS_WITH_ROWS_MAX_ROWS_TO_READ,
} from "../../../Server/Services/AnalyticsDatabaseService";
import { LogService } from "../../../Server/Services/LogService";
import { MetricService } from "../../../Server/Services/MetricService";
import { Service as MonitorLogService } from "../../../Server/Services/MonitorLogService";
import { RumSessionService } from "../../../Server/Services/RumSessionService";
import { SpanService } from "../../../Server/Services/SpanService";
import { TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES } from "../../../Server/Services/TelemetryUsageBillingService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import BadDataException from "../../../Types/Exception/BadDataException";
import QueryTimeoutException from "../../../Types/Exception/QueryTimeoutException";
import QueryTooLargeException, {
  QueryReadLimit,
} from "../../../Types/Exception/QueryTooLargeException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { ClickHouseError } from "@clickhouse/client";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * getProjectIdsWithRows is how the daily usage report learns which of a
 * page of projects have telemetry it may have to stage, so that a project
 * with none is not visited (MeteredReportVisits, #12340). One read for the
 * whole page - projectId and the timestamp only, the page's ids bound as
 * one array - held to PROJECT_IDS_WITH_ROWS_MAX_ROWS_TO_READ rows. A page
 * that holds more, one with a project that sends a lot (#13448), is stopped
 * by ClickHouse once that many rows are read, and asked project by project,
 * each read stopping at the project's first row. Never a partial answer that would
 * pass over a project with usage to bill. These tests pin the SQL with no
 * ClickHouse in the loop; AnalyticsProjectIdsWithRowsClickhouseIntegration
 * runs it.
 */

const PROJECT_A: ObjectID = new ObjectID(
  "0a1b2c3d-0000-4000-8000-00000000000a",
);
const PROJECT_B: ObjectID = new ObjectID(
  "0a1b2c3d-0000-4000-8000-00000000000b",
);
const WINDOW_START: Date = new Date("2026-11-26T00:00:00.000Z");
const WINDOW_END: Date = new Date("2026-12-02T23:59:59.999Z");

// ClickHouse refusing a read for the rows of the ranges it would open.
function tooManyRows(): ClickHouseError {
  return new ClickHouseError({
    message:
      "Limit for rows (controlled by 'max_rows_to_read' setting) exceeded, max rows: 100.00 million, current rows: 8.40 billion",
    code: "158",
    type: "TOO_MANY_ROWS",
  });
}

interface CapturedStatement {
  query: string;
  params: Record<string, unknown>;
}

interface CapturedProjectQuery {
  statements: Array<CapturedStatement>;
  result: Set<string>;
}

async function captureProjectQuery<TBaseModel extends AnalyticsBaseModel>(
  service: AnalyticsDatabaseService<TBaseModel>,
  options: {
    projectIds?: Array<ObjectID> | undefined;
    timestampColumnName?: string | undefined;
    excludeNames?: Array<string> | undefined;
    excludeEntityTypes?: Array<string> | undefined;
    // What each statement is answered with, in turn: its rows, or a failure.
    answers?: Array<Array<JSONObject> | Error> | undefined;
  } = {},
): Promise<CapturedProjectQuery> {
  const captured: CapturedProjectQuery = { statements: [], result: new Set() };

  service.executeQuery = ((statement: Statement): Promise<unknown> => {
    const answer: Array<JSONObject> | Error =
      options.answers?.[captured.statements.length] || [];

    captured.statements.push({
      query: statement.query,
      params: statement.query_params,
    });

    if (answer instanceof Error) {
      return Promise.reject(answer);
    }

    return Promise.resolve({
      json: (): Promise<{ data: Array<JSONObject> }> => {
        return Promise.resolve({ data: answer });
      },
    });
  }) as unknown as typeof service.executeQuery;

  captured.result = await service.getProjectIdsWithRows({
    projectIds: options.projectIds || [PROJECT_A, PROJECT_B],
    timestampColumnName: options.timestampColumnName || "time",
    startDate: WINDOW_START,
    endDate: WINDOW_END,
    ...(options.excludeNames ? { excludeNames: options.excludeNames } : {}),
    ...(options.excludeEntityTypes
      ? { excludeEntityTypes: options.excludeEntityTypes }
      : {}),
  });

  return captured;
}

function beforeSettings(query: string): string {
  const settingsIndex: number = query.indexOf(" SETTINGS ");
  expect(settingsIndex).toBeGreaterThan(-1);

  return query.slice(0, settingsIndex);
}

function settingsOf(query: string): string {
  return query.slice(query.indexOf(" SETTINGS "));
}

// The reads of a statement of first-row reads, each between its parentheses.
function readsOf(query: string): Array<string> {
  return beforeSettings(query)
    .split(/\(\(| UNION ALL \(/)
    .slice(1)
    .map((read: string): string => {
      return read.replace(/\)+$/, "");
    });
}

function projectIdsOf(count: number): Array<ObjectID> {
  const projectIds: Array<ObjectID> = [];

  for (let index: number = 0; index < count; index++) {
    projectIds.push(
      new ObjectID(
        `0a1b2c3d-0000-4000-8000-${index.toString(16).padStart(12, "0")}`,
      ),
    );
  }

  return projectIds;
}

afterEach(() => {
  delete process.env["CLICKHOUSE_READ_MAX_ROWS_TO_READ"];
});

describe("getProjectIdsWithRows", () => {
  test("reads which of the projects have a row in the window, in one read, reading only projectId and the timestamp", async () => {
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new LogService(),
    );

    expect(captured.statements).toHaveLength(1);
    expect(beforeSettings(captured.statements[0]!.query)).toBe(
      "SELECT DISTINCT projectId AS projectId FROM {p0:Identifier}.{p1:Identifier} WHERE projectId IN {p2:Array(String)} AND {p3:Identifier} >= {p4:DateTime64(9)} AND {p5:Identifier} <= {p6:DateTime64(9)}",
    );

    const params: Record<string, unknown> = captured.statements[0]!.params;

    expect(params["p1"]).toBe("LogItemV3");
    // Every id of the page, as one parameter: never one field each.
    expect(params["p2"]).toEqual([PROJECT_A.toString(), PROJECT_B.toString()]);
    expect(params["p3"]).toBe("time");
    expect(params["p5"]).toBe("time");
    expect(captured.statements[0]!.query).not.toContain("byteSize");
  });

  test("holds that read to its rows, stopped with an error rather than answered in part", async () => {
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new LogService(),
    );

    expect(PROJECT_IDS_WITH_ROWS_MAX_ROWS_TO_READ).toBe(100_000_000);

    const settings: string = settingsOf(captured.statements[0]!.query);

    expect(settings).toContain("max_rows_to_read = 100000000");
    expect(settings).toContain("read_overflow_mode = 'throw'");
  });

  test("uses the timestamp column it is given", async () => {
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new RumSessionService(),
      { timestampColumnName: "startTime" },
    );

    expect(captured.statements[0]!.params["p1"]).toBe("RumSessionV1");
    expect(captured.statements[0]!.params["p3"]).toBe("startTime");
  });

  test("asks for each project once, by its id in lower case", async () => {
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new LogService(),
      {
        projectIds: [
          PROJECT_A,
          new ObjectID(PROJECT_A.toString().toUpperCase()),
          PROJECT_B,
        ],
      },
    );

    expect(captured.statements[0]!.params["p2"]).toEqual([
      PROJECT_A.toString(),
      PROJECT_B.toString(),
    ]);
  });

  test("leaves out excluded names inside the WHERE, bound as one parameter", async () => {
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new MetricService(),
      { excludeNames: ["oneuptime.session_replay.budget"] },
    );

    expect(beforeSettings(captured.statements[0]!.query)).toContain(
      "AND {p5:Identifier} <= {p6:DateTime64(9)} AND name NOT IN {p7:Array(String)}",
    );
    expect(captured.statements[0]!.params["p7"]).toEqual([
      "oneuptime.session_replay.budget",
    ]);
  });

  test("leaves out the resource types never billed after the names, keeping a row of no type", async () => {
    const types: Array<string> = [...TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES];
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new MetricService(),
      {
        excludeNames: ["oneuptime.session_replay.budget"],
        excludeEntityTypes: types,
      },
    );

    expect(beforeSettings(captured.statements[0]!.query)).toMatch(
      / AND name NOT IN \{p7:Array\(String\)\} AND ifNull\(primaryEntityType, ''\) NOT IN \{p8:Array\(String\)\}$/,
    );
    expect(captured.statements[0]!.params["p8"]).toEqual(types);
  });

  test("never trades a timeout for a partial answer", async () => {
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new LogService(),
    );

    expect(captured.statements[0]!.query).toContain(" SETTINGS ");
    expect(captured.statements[0]!.query).toContain("max_execution_time");
    expect(captured.statements[0]!.query).not.toContain(
      "timeout_overflow_mode",
    );
  });

  test("answers the projects ClickHouse names, in lower case, and only those it was asked about", async () => {
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new LogService(),
      {
        answers: [
          [
            { projectId: PROJECT_B.toString().toUpperCase() },
            { projectId: "" },
            { projectId: null },
            { projectId: "0a1b2c3d-0000-4000-8000-0000000000ff" },
          ],
        ],
      },
    );

    expect(captured.result).toEqual(new Set([PROJECT_B.toString()]));
  });

  test("reads nothing for no projects", async () => {
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new LogService(),
      { projectIds: [] },
    );

    expect(captured.statements).toHaveLength(0);
    expect(captured.result).toEqual(new Set());
  });

  test("refuses an unknown timestamp column before reading", async () => {
    const service: LogService = new LogService();

    await expect(
      captureProjectQuery(service, { timestampColumnName: "notAColumn" }),
    ).rejects.toThrow(BadDataException);
    await expect(
      captureProjectQuery(service, { timestampColumnName: "notAColumn" }),
    ).rejects.toThrow(
      "LogItemV3 has no column notAColumn to tell when a row was written, so which projects have rows cannot be read by it.",
    );
  });

  test("refuses to leave out names on a table without a required name column", async () => {
    const service: SpanService = new SpanService();
    let executed: boolean = false;

    service.executeQuery = (async (): Promise<never> => {
      executed = true;
      throw new Error("must not run");
    }) as unknown as typeof service.executeQuery;

    await expect(
      service.getProjectIdsWithRows({
        projectIds: [PROJECT_A],
        timestampColumnName: "startTime",
        startDate: WINDOW_START,
        endDate: WINDOW_END,
        excludeNames: ["anything"],
      }),
    ).rejects.toThrow(
      "excludeNames needs a required name column, and SpanItemV3 has none",
    );
    expect(executed).toBe(false);
  });

  test("refuses to leave out resource types on a table that records none", async () => {
    const service: MonitorLogService = new MonitorLogService();
    let executed: boolean = false;

    service.executeQuery = (async (): Promise<never> => {
      executed = true;
      throw new Error("must not run");
    }) as unknown as typeof service.executeQuery;

    await expect(
      service.getProjectIdsWithRows({
        projectIds: [PROJECT_A],
        timestampColumnName: "time",
        startDate: WINDOW_START,
        endDate: WINDOW_END,
        excludeEntityTypes: ["Monitor"],
      }),
    ).rejects.toThrow(
      "excludeEntityTypes needs a primaryEntityType column, and MonitorLogV4 has none",
    );
    expect(executed).toBe(false);
  });
});

describe("getProjectIdsWithRows, for a page that holds more rows than one read takes", () => {
  test("asks each project for its first row in the window, in one statement", async () => {
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new MetricService(),
      {
        excludeNames: ["oneuptime.session_replay.budget"],
        excludeEntityTypes: ["Monitor"],
        answers: [tooManyRows(), [{ projectId: PROJECT_B.toString() }]],
      },
    );

    expect(captured.statements).toHaveLength(2);

    const probe: CapturedStatement = captured.statements[1]!;

    expect(beforeSettings(probe.query)).toBe(
      "SELECT {p0:Identifier} FROM (" +
        "(SELECT projectId AS projectId FROM {p1:Identifier}.{p2:Identifier} WHERE projectId = {p3:String} AND {p4:Identifier} >= {p5:DateTime64(9)} AND {p6:Identifier} <= {p7:DateTime64(9)} AND name NOT IN {p8:Array(String)} AND ifNull(primaryEntityType, '') NOT IN {p9:Array(String)} LIMIT 1)" +
        " UNION ALL " +
        "(SELECT projectId AS projectId FROM {p10:Identifier}.{p11:Identifier} WHERE projectId = {p12:String} AND {p13:Identifier} >= {p14:DateTime64(9)} AND {p15:Identifier} <= {p16:DateTime64(9)} AND name NOT IN {p17:Array(String)} AND ifNull(primaryEntityType, '') NOT IN {p18:Array(String)} LIMIT 1)" +
        ")",
    );
    expect(probe.params["p0"]).toBe("projectId");
    expect(probe.params["p2"]).toBe("MetricItemV3");
    expect(probe.params["p3"]).toBe(PROJECT_A.toString());
    expect(probe.params["p12"]).toBe(PROJECT_B.toString());
    // Over the whole window, as the one read was.
    expect(probe.params["p5"]).toBe("2026-11-26 00:00:00.000000000");
    expect(probe.params["p7"]).toBe("2026-12-02 23:59:59.999000000");

    // The first-row reads carry no bound on the rows of their ranges.
    expect(settingsOf(probe.query)).toContain("max_execution_time = 120");
    expect(settingsOf(probe.query)).not.toContain("max_rows_to_read");
    expect(settingsOf(probe.query)).not.toContain("timeout_overflow_mode");

    expect(captured.result).toEqual(new Set([PROJECT_B.toString()]));
  });

  test("falls back as readily when the refusal has already been turned into a QueryTooLargeException", async () => {
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new LogService(),
      {
        answers: [
          new QueryTooLargeException("Too many rows.", QueryReadLimit.Rows),
          [
            { projectId: PROJECT_A.toString().toUpperCase() },
            { projectId: "0a1b2c3d-0000-4000-8000-0000000000ff" },
          ],
        ],
      },
    );

    expect(captured.statements).toHaveLength(2);
    expect(captured.result).toEqual(new Set([PROJECT_A.toString()]));
  });

  test("falls back for an operator's bound on the bytes read, too", async () => {
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new LogService(),
      {
        answers: [
          new ClickHouseError({
            message: "Limit for bytes to read exceeded",
            code: "307",
            type: "TOO_MANY_BYTES",
          }),
          [{ projectId: PROJECT_A.toString() }],
        ],
      },
    );

    expect(captured.statements).toHaveLength(2);
    expect(captured.result).toEqual(new Set([PROJECT_A.toString()]));
  });

  test("asks a whole page in statements of FIRST_ROW_READS_PER_STATEMENT projects", async () => {
    const page: Array<ObjectID> = projectIdsOf(120);

    const captured: CapturedProjectQuery = await captureProjectQuery(
      new MetricService(),
      {
        projectIds: page,
        excludeNames: ["oneuptime.session_replay.budget"],
        excludeEntityTypes: [...TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES],
        answers: [
          tooManyRows(),
          [{ projectId: page[3]!.toString() }],
          [],
          [{ projectId: page[119]!.toString() }],
        ],
      },
    );

    const probes: Array<CapturedStatement> = captured.statements.slice(1);

    expect(
      probes.map((probe: CapturedStatement): number => {
        return readsOf(probe.query).length;
      }),
    ).toEqual([
      FIRST_ROW_READS_PER_STATEMENT,
      FIRST_ROW_READS_PER_STATEMENT,
      120 - 2 * FIRST_ROW_READS_PER_STATEMENT,
    ]);

    // Each statement stays inside ClickHouse's 1,000 fields a request.
    for (const probe of probes) {
      expect(Object.keys(probe.params).length).toBeLessThan(1000);

      for (const read of readsOf(probe.query)) {
        expect(read.endsWith(" LIMIT 1")).toBe(true);
      }
    }

    // Every project of the page asked about once.
    const asked: Array<unknown> = probes.flatMap(
      (probe: CapturedStatement): Array<unknown> => {
        return readsOf(probe.query).map((read: string): unknown => {
          const name: string = read.match(/projectId = \{(p\d+):String\}/)![1]!;

          return probe.params[name];
        });
      },
    );

    expect(asked).toEqual(
      page.map((projectId: ObjectID): string => {
        return projectId.toString();
      }),
    );

    expect(captured.result).toEqual(
      new Set([page[3]!.toString(), page[119]!.toString()]),
    );
  });

  test("a failure other than the read's size is thrown, never taken for no rows nor asked about again", async () => {
    const timeout: QueryTimeoutException = new QueryTimeoutException(
      "This query took longer than 2 minutes and was stopped before it finished.",
    );

    await expect(
      captureProjectQuery(new LogService(), { answers: [timeout] }),
    ).rejects.toBe(timeout);

    const unreachable: Error = new Error("connect ECONNREFUSED 127.0.0.1:8123");
    const service: LogService = new LogService();
    let reads: number = 0;

    service.executeQuery = (async (): Promise<never> => {
      reads++;
      throw unreachable;
    }) as unknown as typeof service.executeQuery;

    await expect(
      service.getProjectIdsWithRows({
        projectIds: [PROJECT_A],
        timestampColumnName: "time",
        startDate: WINDOW_START,
        endDate: WINDOW_END,
      }),
    ).rejects.toBe(unreachable);
    expect(reads).toBe(1);
  });

  test("a first-row read that fails is thrown: a project is never taken to have no rows", async () => {
    const failure: Error = new Error("ClickHouse could not be reached");

    await expect(
      captureProjectQuery(new LogService(), {
        answers: [tooManyRows(), failure],
      }),
    ).rejects.toBe(failure);
  });
});

describe("the rows getProjectIdsWithRows reads at once", () => {
  test("are its own bound when the operator set none", () => {
    expect(AnalyticsDatabaseService.getProjectIdsReadMaxRows()).toBe(
      PROJECT_IDS_WITH_ROWS_MAX_ROWS_TO_READ,
    );
  });

  test("are the operator's CLICKHOUSE_READ_MAX_ROWS_TO_READ where that is lower, which the statement's own SETTINGS would otherwise override", async () => {
    process.env["CLICKHOUSE_READ_MAX_ROWS_TO_READ"] = "5000000";

    expect(AnalyticsDatabaseService.getProjectIdsReadMaxRows()).toBe(5_000_000);

    const captured: CapturedProjectQuery = await captureProjectQuery(
      new LogService(),
    );

    expect(settingsOf(captured.statements[0]!.query)).toContain(
      "max_rows_to_read = 5000000",
    );
  });

  test("are its own bound when the operator's is higher", () => {
    process.env["CLICKHOUSE_READ_MAX_ROWS_TO_READ"] = "900000000";

    expect(AnalyticsDatabaseService.getProjectIdsReadMaxRows()).toBe(
      PROJECT_IDS_WITH_ROWS_MAX_ROWS_TO_READ,
    );
  });
});
