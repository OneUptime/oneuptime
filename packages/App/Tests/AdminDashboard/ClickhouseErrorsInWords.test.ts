import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  ClickhouseDoctorHealthSnapshot,
  getClickhouseDiagnostics,
  getClickhouseDoctorHealth,
} from "../../API/AdminHealthProbes";
import {
  ClickhouseAppInstance,
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import logger from "Common/Server/Utils/Logger";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import {
  MESSAGE_WITH_A_SECRET,
  MESSAGE_WITH_A_SECRET_SCRUBBED,
} from "./MessageWithASecret";

/*
 * WHAT CLICKHOUSE SAID, IN WORDS (#13393).
 *
 * Why the doctor's ClickHouse reads failed, and the errors the support
 * bundle's ClickHouse diagnostics hold - a failed mutation's reason, a
 * distributed DDL entry's exception, a distributed insert's last exception
 * - keep their words, the word after "token" too, and hide the secret:
 * scrubbed as text, they read "the token '***REDACTED***' invalid". A
 * credential a statement quotes, or sets with "=", is hidden either way.
 */

type Answer = Array<JSONObject> | Error;

// ClickHouse answering each query by the first answer whose text it holds, and with no rows by none.
function fakeClickhouse(
  answers: Array<{ queryHolds: string; answer: Answer }>,
): ClickhouseClient {
  return {
    query: async (params: {
      query: string;
    }): Promise<{ json: () => Promise<{ data: Array<JSONObject> }> }> => {
      const answer: Answer =
        answers.find((entry: { queryHolds: string }): boolean => {
          return params.query.includes(entry.queryHolds);
        })?.answer || [];

      if (answer instanceof Error) {
        throw answer;
      }

      return {
        json: async (): Promise<{ data: Array<JSONObject> }> => {
          return { data: answer };
        },
      };
    },
  } as unknown as ClickhouseClient;
}

beforeEach(() => {
  for (const level of ["debug", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((): void => {
      return undefined;
    });
  }
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the doctor's ClickHouse reads that failed", () => {
  test("each says why in words, the word after a keyword too, with the secret out", async () => {
    jest
      .spyOn(ClickhouseAppInstance, "getDataSource")
      .mockReturnValue(
        fakeClickhouse([
          { queryHolds: "", answer: new Error(MESSAGE_WITH_A_SECRET) },
        ]),
      );

    const snapshot: ClickhouseDoctorHealthSnapshot | null =
      await getClickhouseDoctorHealth();

    expect(snapshot?.failures).toEqual(
      expect.arrayContaining([
        `the failed mutations: ${MESSAGE_WITH_A_SECRET_SCRUBBED}`,
        `the active parts: ${MESSAGE_WITH_A_SECRET_SCRUBBED}`,
        `the replicated tables: ${MESSAGE_WITH_A_SECRET_SCRUBBED}`,
        `the telemetry past its retention: ${MESSAGE_WITH_A_SECRET_SCRUBBED}`,
      ]),
    );

    for (const failure of snapshot?.failures || []) {
      expect(failure.endsWith(`: ${MESSAGE_WITH_A_SECRET_SCRUBBED}`)).toBe(
        true,
      );
    }
  });
});

describe("the support bundle's ClickHouse diagnostics", () => {
  test("a failed mutation's reason, a DDL entry's exception and a distributed insert's last exception say why in words, with the secret out", async () => {
    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue(
      fakeClickhouse([
        {
          queryHolds: "latest_fail_reason FROM system.mutations WHERE",
          answer: [
            {
              database: "oneuptime",
              table: "LogItemV3",
              mutation_id: "mutation_7.txt",
              is_done: 0,
              parts_to_do: 12,
              create_time: "2026-12-04 08:00:00",
              latest_fail_time: "2026-12-04 09:00:00",
              latest_fail_reason: MESSAGE_WITH_A_SECRET,
            },
          ],
        },
        {
          queryHolds: "exception_text",
          answer: [
            {
              entry: "query-0000000007",
              host: "clickhouse-1",
              status: "Active",
              exception_code: 516,
              exception_text: MESSAGE_WITH_A_SECRET,
              query_duration_ms: 12,
            },
          ],
        },
        {
          queryHolds: "substring(last_exception, 1, 1000) AS last_exception",
          answer: [
            {
              database: "oneuptime",
              table: "LogItemV3",
              data_path: "/var/lib/clickhouse/store/abc/shard1_replica1/",
              is_blocked: 0,
              error_count: 3,
              last_exception: MESSAGE_WITH_A_SECRET,
              last_exception_time: "2026-12-04 09:00:00",
              data_files: 2,
              data_compressed_bytes: 1024,
            },
          ],
        },
      ]),
    );

    const diagnostics: JSONObject = await getClickhouseDiagnostics();
    const clusterHealth: JSONObject = diagnostics[
      "clusterHealth"
    ] as JSONObject;

    expect(
      ((diagnostics["mutations"] as JSONObject)["items"] as JSONArray)[0],
    ).toMatchObject({
      mutationId: "mutation_7.txt",
      latestFailReason: MESSAGE_WITH_A_SECRET_SCRUBBED,
    });
    expect(
      (
        (clusterHealth["distributedDdlQueue"] as JSONObject)[
          "items"
        ] as JSONArray
      )[0],
    ).toMatchObject({
      entry: "query-0000000007",
      exceptionText: MESSAGE_WITH_A_SECRET_SCRUBBED,
    });
    expect(
      (
        (clusterHealth["distributedInsertQueue"] as JSONObject)[
          "items"
        ] as JSONArray
      )[0],
    ).toMatchObject({
      errorCount: 3,
      lastException: MESSAGE_WITH_A_SECRET_SCRUBBED,
    });
  });
});
