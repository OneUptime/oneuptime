import AnalyticsDatabaseService from "../../../Server/Services/AnalyticsDatabaseService";
import { LogService } from "../../../Server/Services/LogService";
import { MetricService } from "../../../Server/Services/MetricService";
import { RumSessionService } from "../../../Server/Services/RumSessionService";
import { SpanService } from "../../../Server/Services/SpanService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

/*
 * getProjectIdsWithRows is how the daily usage report learns which of a
 * page of projects have telemetry it may have to stage, so that a project
 * with none is not visited (MeteredReportVisits, #12340). One read for the
 * whole page: projectId and the timestamp only, the page's ids bound as one
 * array, never a partial answer that would pass over a project with usage
 * to bill. These tests pin the SQL with no ClickHouse in the loop; the
 * ClickHouse suite beside them (AnalyticsProjectIdsWithRowsClickhouse
 * Integration) runs it.
 */

const PROJECT_A: ObjectID = new ObjectID(
  "0a1b2c3d-0000-4000-8000-00000000000a",
);
const PROJECT_B: ObjectID = new ObjectID(
  "0a1b2c3d-0000-4000-8000-00000000000b",
);
const WINDOW_START: Date = new Date("2026-11-26T00:00:00.000Z");
const WINDOW_END: Date = new Date("2026-12-02T23:59:59.999Z");

interface CapturedProjectQuery {
  queries: Array<{ query: string; params: Record<string, unknown> }>;
  result: Set<string>;
}

async function captureProjectQuery<TBaseModel extends AnalyticsBaseModel>(
  service: AnalyticsDatabaseService<TBaseModel>,
  options: {
    projectIds?: Array<ObjectID> | undefined;
    timestampColumnName?: string | undefined;
    excludeNames?: Array<string> | undefined;
    responseRows?: Array<JSONObject> | undefined;
  } = {},
): Promise<CapturedProjectQuery> {
  const captured: CapturedProjectQuery = { queries: [], result: new Set() };

  service.executeQuery = ((statement: Statement): Promise<unknown> => {
    captured.queries.push({
      query: statement.query,
      params: statement.query_params,
    });

    return Promise.resolve({
      json: (): Promise<{ data: Array<JSONObject> }> => {
        return Promise.resolve({ data: options.responseRows || [] });
      },
    });
  }) as unknown as typeof service.executeQuery;

  captured.result = await service.getProjectIdsWithRows({
    projectIds: options.projectIds || [PROJECT_A, PROJECT_B],
    timestampColumnName: options.timestampColumnName || "time",
    startDate: WINDOW_START,
    endDate: WINDOW_END,
    ...(options.excludeNames ? { excludeNames: options.excludeNames } : {}),
  });

  return captured;
}

function beforeSettings(query: string): string {
  const settingsIndex: number = query.indexOf(" SETTINGS ");
  expect(settingsIndex).toBeGreaterThan(-1);

  return query.slice(0, settingsIndex);
}

describe("getProjectIdsWithRows", () => {
  test("reads which of the projects have a row in the window, in one read, reading only projectId and the timestamp", async () => {
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new LogService(),
    );

    expect(captured.queries).toHaveLength(1);
    expect(beforeSettings(captured.queries[0]!.query)).toBe(
      "SELECT DISTINCT projectId AS projectId FROM {p0:Identifier}.{p1:Identifier} WHERE projectId IN {p2:Array(String)} AND {p3:Identifier} >= {p4:DateTime64(9)} AND {p5:Identifier} <= {p6:DateTime64(9)}",
    );

    const params: Record<string, unknown> = captured.queries[0]!.params;

    expect(params["p1"]).toBe("LogItemV3");
    // Every id of the page, as one parameter: never one field each.
    expect(params["p2"]).toEqual([PROJECT_A.toString(), PROJECT_B.toString()]);
    expect(params["p3"]).toBe("time");
    expect(params["p5"]).toBe("time");
    expect(captured.queries[0]!.query).not.toContain("byteSize");
  });

  test("uses the timestamp column it is given", async () => {
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new RumSessionService(),
      { timestampColumnName: "startTime" },
    );

    expect(captured.queries[0]!.params["p1"]).toBe("RumSessionV1");
    expect(captured.queries[0]!.params["p3"]).toBe("startTime");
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

    expect(captured.queries[0]!.params["p2"]).toEqual([
      PROJECT_A.toString(),
      PROJECT_B.toString(),
    ]);
  });

  test("leaves out excluded names inside the WHERE, bound as one parameter", async () => {
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new MetricService(),
      { excludeNames: ["oneuptime.session_replay.budget"] },
    );

    expect(beforeSettings(captured.queries[0]!.query)).toContain(
      "AND {p5:Identifier} <= {p6:DateTime64(9)} AND name NOT IN {p7:Array(String)}",
    );
    expect(captured.queries[0]!.params["p7"]).toEqual([
      "oneuptime.session_replay.budget",
    ]);
  });

  test("never trades a timeout for a partial answer", async () => {
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new LogService(),
    );

    expect(captured.queries[0]!.query).toContain(" SETTINGS ");
    expect(captured.queries[0]!.query).toContain("max_execution_time");
    expect(captured.queries[0]!.query).not.toContain("timeout_overflow_mode");
  });

  test("answers the projects ClickHouse names, in lower case, and only those it was asked about", async () => {
    const captured: CapturedProjectQuery = await captureProjectQuery(
      new LogService(),
      {
        responseRows: [
          { projectId: PROJECT_B.toString().toUpperCase() },
          { projectId: "" },
          { projectId: null },
          { projectId: "0a1b2c3d-0000-4000-8000-0000000000ff" },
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

    expect(captured.queries).toHaveLength(0);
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
      "SpanItemV3 has no required name column, so rows cannot be left out by their names.",
    );
    expect(executed).toBe(false);
  });
});
