import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  getApplicationLogs,
  getDiagnosticLogs,
} from "../../API/AdminHealthProbes";
import { ClickhouseAppInstance } from "Common/Server/Infrastructure/ClickhouseDatabase";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import Redis from "Common/Server/Infrastructure/Redis";
import FleetLogStream from "Common/Server/Utils/Fleet/FleetLogStream";
import logger from "Common/Server/Utils/Logger";
import {
  DEFAULT_FLEET_LOG_QUERY,
  FleetLogAnswer,
  FleetLogLevelFilter,
  FleetLogQuery,
  FleetLogSource,
  SUPPORT_BUNDLE_LOG_LINES_PER_ROLE,
} from "Common/Types/Fleet/FleetLog";
import { FleetRole } from "Common/Types/Fleet/FleetRole";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import type { SpyInstance } from "jest-mock";
import {
  MESSAGE_WITH_A_SECRET,
  MESSAGE_WITH_A_SECRET_SCRUBBED,
} from "./MessageWithASecret";

/*
 * ---------------------------------------------------------------------------
 * ONEUPTIME HEALTH > DIAGNOSTIC LOGS, AND THE SUPPORT BUNDLE, SHOW EVERY
 * ONEUPTIME PROCESS'S WARNINGS AND ERRORS (#12827).
 *
 * Each line says which role and which replica (the pod or the container)
 * wrote it, the reference of the request it was written in, and its stack
 * - with credentials scrubbed once more, as every log line the page shows
 * is. The support bundle holds each role's newest lines, so a busy app
 * never pushes a worker's errors out of it. When Valkey cannot be read,
 * the answer says the lines are only the answering process's, and why.
 * ---------------------------------------------------------------------------
 */

const SECRET: string = "hunter2";

const fleetAnswer: (patch?: Partial<FleetLogAnswer>) => FleetLogAnswer = (
  patch?: Partial<FleetLogAnswer>,
): FleetLogAnswer => {
  return {
    source: FleetLogSource.Fleet,
    records: [
      {
        id: "worker-1764849598000-0",
        time: "2026-12-04T11:59:58.000Z",
        level: "ERROR",
        role: FleetRole.Worker,
        replica: "oneuptime-worker-7d9f8-abcde",
        reference: "1a2b3c4d",
        message: `connect postgres://oneuptime:${SECRET}@db:5432/oneuptime failed`,
        stack: `Error: connect postgres://oneuptime:${SECRET}@db:5432/oneuptime failed\n    at connect (Postgres.ts:1:1)`,
      },
      {
        id: "probe-1764849590000-0",
        time: "2026-12-04T11:59:50.000Z",
        level: "WARN",
        role: FleetRole.Probe,
        replica: "oneuptime-probe-1-6c9d",
        reference: null,
        message: "A check took longer than its interval.",
        stack: null,
      },
    ],
    isTruncated: false,
    replicas: [
      { role: FleetRole.Worker, replica: "oneuptime-worker-7d9f8-abcde" },
      { role: FleetRole.Probe, replica: "oneuptime-probe-1-6c9d" },
    ],
    answeredBy: { role: FleetRole.App, replica: "oneuptime-app-6f7-q2" },
    unavailableReason: null,
    keptForHours: 24,
    ...patch,
  };
};

let read: SpyInstance<typeof FleetLogStream.read>;

beforeEach(() => {
  read = jest
    .spyOn(FleetLogStream, "read")
    .mockResolvedValue(fleetAnswer() as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the application section of Diagnostic Logs", () => {
  test("lists every process's lines with their role, replica, reference and stack, credentials scrubbed", async () => {
    const logs: JSONObject = await getApplicationLogs();
    const entries: JSONArray = logs["entries"] as JSONArray;

    expect(logs["source"]).toBe(FleetLogSource.Fleet);
    expect(logs["count"]).toBe(2);
    expect(logs["keptForHours"]).toBe(24);
    expect(logs["unavailableReason"]).toBeNull();
    expect(logs["note"]).toContain("every OneUptime process");
    expect(logs["replicas"]).toEqual([
      { role: "worker", replica: "oneuptime-worker-7d9f8-abcde" },
      { role: "probe", replica: "oneuptime-probe-1-6c9d" },
    ]);
    expect(entries[0]).toEqual({
      id: "worker-1764849598000-0",
      time: "2026-12-04T11:59:58.000Z",
      level: "ERROR",
      role: "worker",
      replica: "oneuptime-worker-7d9f8-abcde",
      reference: "1a2b3c4d",
      message:
        "connect postgres://oneuptime:***REDACTED***@db:5432/oneuptime failed",
      stack: expect.stringContaining("\n    at connect (Postgres.ts:1:1)"),
    });
    expect(entries[1]).toMatchObject({
      role: "probe",
      replica: "oneuptime-probe-1-6c9d",
      reference: null,
      stack: null,
    });
    expect(JSON.stringify(logs)).not.toContain(SECRET);
  });

  test("reads as the reader's filters ask, and says what they asked", async () => {
    const query: FleetLogQuery = {
      levelFilter: FleetLogLevelFilter.Errors,
      roles: [FleetRole.Worker],
      replica: "oneuptime-worker-7d9f8-abcde",
      windowInMinutes: 60,
      search: "1a2b3c4d",
      limit: 100,
    };

    const logs: JSONObject = await getApplicationLogs(query);

    expect(read).toHaveBeenCalledWith(query, undefined);
    expect(logs["query"]).toEqual({
      level: "errors",
      roles: ["worker"],
      replica: "oneuptime-worker-7d9f8-abcde",
      minutes: 60,
      search: "1a2b3c4d",
      limit: 100,
      limitPerRole: null,
    });
  });

  test("the support bundle's read keeps each role's newest lines", async () => {
    const logs: JSONObject = await getApplicationLogs(DEFAULT_FLEET_LOG_QUERY, {
      limitPerRole: SUPPORT_BUNDLE_LOG_LINES_PER_ROLE,
    });

    expect(read).toHaveBeenCalledWith(DEFAULT_FLEET_LOG_QUERY, {
      limitPerRole: SUPPORT_BUNDLE_LOG_LINES_PER_ROLE,
    });
    expect(logs["query"]).toMatchObject({
      limit: null,
      limitPerRole: SUPPORT_BUNDLE_LOG_LINES_PER_ROLE,
    });

    // The bundle asks for every role's lines, a limit for each role.
    const adminHealth: string = fs
      .readFileSync(
        path.join(__dirname, "..", "..", "API", "AdminHealth.ts"),
        "utf8",
      )
      .replace(/\s+/g, " ");

    expect(adminHealth).toContain(
      "getDiagnosticLogs(DEFAULT_FLEET_LOG_QUERY, { limitPerRole: SUPPORT_BUNDLE_LOG_LINES_PER_ROLE, })",
    );
  });

  test("when Valkey cannot be read, says the lines are only the answering process's, and why, scrubbed", async () => {
    read.mockResolvedValue(
      fleetAnswer({
        source: FleetLogSource.ThisProcess,
        records: [],
        replicas: [{ role: FleetRole.App, replica: "oneuptime-app-6f7-q2" }],
        unavailableReason: `Valkey could not be read (connect redis://default:${SECRET}@valkey:6379 failed), so the lines of the other OneUptime processes cannot be shown.`,
      }) as never,
    );

    const logs: JSONObject = await getApplicationLogs();

    expect(logs["source"]).toBe(FleetLogSource.ThisProcess);
    expect(logs["unavailableReason"]).toContain("Valkey could not be read");
    expect(logs["note"]).toContain("oneuptime-app-6f7-q2");
    expect(logs["answeredBy"]).toEqual({
      role: "app",
      replica: "oneuptime-app-6f7-q2",
    });
    expect(JSON.stringify(logs)).not.toContain(SECRET);
  });
});

describe("the messages Diagnostic Logs shows keep their words (#13393)", () => {
  test("a process's line, its stack and why Valkey could not be read keep the word after a keyword, with the secret out", async () => {
    read.mockResolvedValue(
      fleetAnswer({
        source: FleetLogSource.ThisProcess,
        records: [
          {
            id: "app-1764849598000-0",
            time: "2026-12-04T11:59:58.000Z",
            level: "ERROR",
            role: FleetRole.App,
            replica: "oneuptime-app-6f7-q2",
            reference: null,
            message: MESSAGE_WITH_A_SECRET,
            stack: `Error: ${MESSAGE_WITH_A_SECRET}\n    at order (Order.ts:1:1)`,
          },
        ],
        replicas: [{ role: FleetRole.App, replica: "oneuptime-app-6f7-q2" }],
        unavailableReason: MESSAGE_WITH_A_SECRET,
      }) as never,
    );

    const logs: JSONObject = await getApplicationLogs();

    expect((logs["entries"] as JSONArray)[0]).toMatchObject({
      message: MESSAGE_WITH_A_SECRET_SCRUBBED,
      stack: `Error: ${MESSAGE_WITH_A_SECRET_SCRUBBED}\n    at order (Order.ts:1:1)`,
    });
    expect(logs["unavailableReason"]).toBe(MESSAGE_WITH_A_SECRET_SCRUBBED);
  });

  test("ClickHouse's errors and its failed queries' exceptions keep the word after a keyword, with the secret out", async () => {
    jest.spyOn(logger, "debug").mockImplementation((): void => {});
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(null);
    jest.spyOn(Redis, "getClient").mockReturnValue(null);
    // ClickHouse here answers each query by the table it reads.
    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue({
      query: async (options: {
        query: string;
      }): Promise<{ json: () => Promise<JSONObject> }> => {
        let data: Array<JSONObject> = [];

        if (options.query.includes("system.errors")) {
          data = [
            {
              name: "AUTHENTICATION_FAILED",
              code: 516,
              count: 3,
              last_error_time: "2026-12-04 11:59:58",
              last_error_message: MESSAGE_WITH_A_SECRET,
            },
          ];
        } else if (options.query.includes("system.query_log")) {
          data = [
            {
              event_time: "2026-12-04 11:59:58",
              query_id: "a1b2c3",
              type: "ExceptionWhileProcessing",
              exception_code: 516,
              exception: MESSAGE_WITH_A_SECRET,
            },
          ];
        }

        return {
          json: async (): Promise<JSONObject> => {
            return { data: data };
          },
        };
      },
    } as unknown as ReturnType<typeof ClickhouseAppInstance.getDataSource>);

    const clickhouse: JSONObject = (await getDiagnosticLogs())[
      "clickhouse"
    ] as JSONObject;

    expect((clickhouse["errors"] as JSONArray)[0]).toMatchObject({
      name: "AUTHENTICATION_FAILED",
      lastErrorMessage: MESSAGE_WITH_A_SECRET_SCRUBBED,
    });
    expect((clickhouse["failedQueries"] as JSONArray)[0]).toMatchObject({
      queryId: "a1b2c3",
      exception: MESSAGE_WITH_A_SECRET_SCRUBBED,
    });
  });
});
