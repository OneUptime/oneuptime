import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DEFAULT_INSTALLATION_HEALTH_READERS } from "../../API/AdminHealth";
import {
  ClickhouseAppInstance,
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import {
  FanInSubmitResult,
  TelemetryFanInWriter,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import TelemetryInsertRefusals from "Common/Server/Utils/Telemetry/TelemetryInsertRefusals";
import InstallationHealthUtil, {
  InstallationHealthClickhouseSnapshot,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { JSONObject } from "Common/Types/JSON";
import logger from "Common/Server/Utils/Logger";

/*
 * CLICKHOUSE TABLES THAT REFUSE INSERTS, FROM CLICKHOUSE TO THE DOCTOR
 * (#12765).
 *
 * The doctor's ClickHouse reader (DEFAULT_INSTALLATION_HEALTH_READERS's
 * clickhouseHealth: getClickhouseDoctorHealth and the refusals the writers
 * kept) on a fake ClickHouse and a fake Valkey, into the findings:
 *
 *   - a read-only table in system.replicas is clickhouse-replicas-read-only,
 *     something to fix;
 *   - an insert a telemetry writer had refused with TABLE_IS_READ_ONLY is
 *     said at the next check: "ClickHouse refused inserts into Log:
 *     TABLE_IS_READ_ONLY";
 *   - a healthy single node says nothing.
 */

type Answer = Array<JSONObject> | Error;

const HEALTHY: Record<string, Answer> = {
  "system.mutations": [{ failed: "0" }],
  "system.parts": [],
  "system.replicas": [
    {
      tables: "38",
      read_only: "0",
      session_expired: "0",
      max_delay: "0",
      missing_replicas: "0",
      read_only_tables: [],
    },
  ],
  "system.distribution_queue": [
    { files: "0", failing_files: "0", max_errors: "0", failing_table: "" },
  ],
  "system.zookeeper_connection": [{ sessions: "1", expired: "0" }],
};

function fakeClickhouse(answers: Record<string, Answer>): ClickhouseClient {
  return {
    query: async (params: {
      query: string;
    }): Promise<{ json: () => Promise<{ data: Array<JSONObject> }> }> => {
      for (const [table, answer] of Object.entries(answers)) {
        if (params.query.includes(table)) {
          if (answer instanceof Error) {
            throw answer;
          }

          return {
            json: async (): Promise<{ data: Array<JSONObject> }> => {
              return { data: answer };
            },
          };
        }
      }

      throw new Error(`no answer for ${params.query}`);
    },
  } as unknown as ClickhouseClient;
}

// A Valkey holding what the writers keep, in memory.
function fakeValkey(): ClientType {
  const hashes: Map<string, Map<string, string>> = new Map();

  return {
    exists: async (): Promise<number> => {
      return 0;
    },
    hset: async (
      key: string,
      field: string,
      value: string,
    ): Promise<number> => {
      const hash: Map<string, string> = hashes.get(key) || new Map();
      hash.set(field, value);
      hashes.set(key, hash);
      return 1;
    },
    pexpire: async (): Promise<number> => {
      return 1;
    },
    hdel: async (key: string, field: string): Promise<number> => {
      return hashes.get(key)?.delete(field) ? 1 : 0;
    },
    hgetall: async (key: string): Promise<Record<string, string>> => {
      return Object.fromEntries(hashes.get(key) || new Map());
    },
  } as unknown as ClientType;
}

function healthyFacts(
  clickhouseHealth: InstallationHealthClickhouseSnapshot | null,
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "14.0.108",
      latest: "14.0.108",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    clickhouseHealth: clickhouseHealth,
  };
}

async function doctorFindings(): Promise<Array<InstallationHealthFinding>> {
  const snapshot: InstallationHealthClickhouseSnapshot | null =
    await DEFAULT_INSTALLATION_HEALTH_READERS.clickhouseHealth!();

  return InstallationHealthUtil.evaluate(healthyFacts(snapshot));
}

beforeEach(() => {
  for (const level of ["debug", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((): void => {
      return undefined;
    });
  }
  jest.spyOn(Redis, "getClient").mockReturnValue(fakeValkey());
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  TelemetryInsertRefusals.reset();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the doctor, on ClickHouse tables that refuse inserts", () => {
  test("a healthy single node says nothing", async () => {
    jest
      .spyOn(ClickhouseAppInstance, "getDataSource")
      .mockReturnValue(fakeClickhouse(HEALTHY));

    expect(await doctorFindings()).toEqual([]);
  });

  test("a read-only table in system.replicas is clickhouse-replicas-read-only, something to fix", async () => {
    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue(
      fakeClickhouse({
        ...HEALTHY,
        "system.replicas": [
          {
            tables: "38",
            read_only: "1",
            session_expired: "0",
            max_delay: "0",
            missing_replicas: "0",
            read_only_tables: ["oneuptime.LogItemV3Local"],
          },
        ],
      }),
    );

    const findings: Array<InstallationHealthFinding> = await doctorFindings();

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe(
      InstallationHealthFindingId.ClickhouseReplicasReadOnly,
    );
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
    expect(findings[0]!.sentence).toBe(
      "1 ClickHouse table is read-only (oneuptime.LogItemV3Local). ClickHouse refuses every insert into a read-only table, so that telemetry is not saved.",
    );
    expect(findings[0]!.fixSentence).toContain("SYSTEM RESTART REPLICA");
  });

  test("an insert a writer had refused with TABLE_IS_READ_ONLY is said at the next check", async () => {
    jest
      .spyOn(ClickhouseAppInstance, "getDataSource")
      .mockReturnValue(fakeClickhouse(HEALTHY));

    // A telemetry writer whose insert into the logs ClickHouse refuses.
    const writer: TelemetryFanInWriter = new TelemetryFanInWriter({
      maxBatchRows: 2,
      maxWaitMs: 60_000,
      maxConcurrentInserts: 1,
      maxPendingRows: 100,
      retryMaxAttempts: 3,
      retryBaseDelayMs: 1,
      retryMaxDelayMs: 2,
      sleep: async (): Promise<void> => {
        // no backoff
      },
    });
    const result: FanInSubmitResult = await writer.submit(
      {
        model: { tableName: "LogItemV3" },
        insertJsonRows: async (): Promise<void> => {
          // As the ClickHouse client throws it: its code a string.
          throw Object.assign(
            new Error(
              "Table is in readonly mode: replica_path=/clickhouse/tables/0/oneuptime/LogItemV3Local",
            ),
            { code: "242", type: "TABLE_IS_READ_ONLY" },
          );
        },
      },
      [{ seq: 1 }, { seq: 2 }],
    );
    await expect(result.flushed).rejects.toThrow();
    // The mark is written without the insert waiting for it.
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });

    const findings: Array<InstallationHealthFinding> = await doctorFindings();

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe(
      `${InstallationHealthFindingId.ClickhouseInsertsRefused}-242`,
    );
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
    expect(findings[0]!.sentence).toMatch(
      /^ClickHouse refused inserts into Log: TABLE_IS_READ_ONLY, most recently at \d{4}-\d{2}-\d{2} \d{2}:\d{2} UTC\. That telemetry was not saved\.$/,
    );
  });
});
