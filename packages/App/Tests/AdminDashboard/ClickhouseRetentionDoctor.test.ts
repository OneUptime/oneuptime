import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DEFAULT_INSTALLATION_HEALTH_READERS } from "../../API/AdminHealth";
import { getClickhouseStats } from "../../API/AdminHealthProbes";
import {
  ClickhouseAppInstance,
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import TelemetryInsertRefusals from "Common/Server/Utils/Telemetry/TelemetryInsertRefusals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_GUIDES,
  InstallationHealthClickhouseSnapshot,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { JSONObject } from "Common/Types/JSON";
import logger from "Common/Server/Utils/Logger";

/*
 * TELEMETRY KEPT PAST ITS RETENTION, FROM CLICKHOUSE TO THE DOCTOR AND THE
 * CLICKHOUSE PAGE (#12779).
 *
 * The doctor's ClickHouse reader (getClickhouseDoctorHealth, through
 * DEFAULT_INSTALLATION_HEALTH_READERS) and the ClickHouse page's figures
 * (getClickhouseStats) on a fake ClickHouse, from what system.parts says of
 * each partition on every replica:
 *
 *   - a day of logs ten days older than its retention is
 *     retention-not-applied, a warning naming the table, the size and the
 *     day, with the commands that free it, and the page's "Past retention";
 *   - retention applied on time says nothing;
 *   - a cluster that cannot be asked is not judged from one node: nothing
 *     said, and the page's figure unknown.
 */

type Answer = Array<JSONObject> | Error;

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

// The read of each partition's footprint: the one that asks for the expiries.
const FOOTPRINT: string = "delete_ttl_info_max";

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

/*
 * A ClickHouse that answers the footprint read across the cluster with
 * `everyReplica` and on this node with `thisNode`, and every other query
 * by the first system table it names.
 */
function fakeClickhouse(data: {
  everyReplica: Answer;
  thisNode?: Answer | undefined;
  others?: Record<string, Answer> | undefined;
}): ClickhouseClient {
  return {
    query: async (params: {
      query: string;
    }): Promise<{ json: () => Promise<{ data: Array<JSONObject> }> }> => {
      let answer: Answer | undefined = undefined;

      if (params.query.includes(FOOTPRINT)) {
        answer = params.query.includes("clusterAllReplicas(")
          ? data.everyReplica
          : data.thisNode;
      } else {
        for (const [table, tableAnswer] of Object.entries(
          data.others || HEALTHY,
        )) {
          if (params.query.includes(table)) {
            answer = tableAnswer;
            break;
          }
        }
      }

      if (answer === undefined) {
        throw new Error(`no answer for ${params.query}`);
      }

      if (answer instanceof Error) {
        throw answer;
      }

      const rows: Array<JSONObject> = answer;

      return {
        json: async (): Promise<{ data: Array<JSONObject> }> => {
          return { data: rows };
        },
      };
    },
  } as unknown as ClickhouseClient;
}

// A Valkey that holds no refused inserts.
function fakeValkey(): ClientType {
  return {
    hgetall: async (): Promise<Record<string, string>> => {
      return {};
    },
  } as unknown as ClientType;
}

// A day so many days before today (UTC): its partition id and how a person reads it.
function daysAgo(days: number): {
  partitionId: string;
  day: string;
  start: number;
} {
  const now: Date = new Date();
  const start: number =
    Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate()) -
    days * DAY_IN_MS;
  const day: string = new Date(start).toISOString().slice(0, 10);

  return { partitionId: day.replace(/-/g, ""), day: day, start: start };
}

/*
 * A day of logs on one replica, kept `retentionDays`, as system.parts and
 * ClickHouse's JSON say it: its rows' latest expiry the midnight after the
 * day and its retention, in seconds; 64-bit counts as strings.
 */
function logDay(data: {
  days: number;
  retentionDays: number;
  host: string;
}): JSONObject {
  const day: { partitionId: string; start: number } = daysAgo(data.days);

  return {
    host: data.host,
    disk: "default",
    table: "LogItemV3Local",
    partition_id: day.partitionId,
    parts: "6",
    bytes: "19000000000",
    bytes_without_ttl: "0",
    ttl_max: (day.start + (1 + data.retentionDays) * DAY_IN_MS) / 1000,
  };
}

// Fifteen days of logs kept fifteen days, on two replicas, and a day ten days older than that.
function withStuckDay(): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (const host of ["chi-oneuptime-0-0", "chi-oneuptime-0-1"]) {
    for (let days: number = 0; days <= 15; days++) {
      rows.push(logDay({ days: days, retentionDays: 15, host: host }));
    }

    rows.push(logDay({ days: 25, retentionDays: 15, host: host }));
  }

  return rows;
}

function onTime(): Array<JSONObject> {
  return withStuckDay().filter((row: JSONObject): boolean => {
    return row["partition_id"] !== daysAgo(25).partitionId;
  });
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

let previousCluster: string | undefined;

beforeEach(() => {
  previousCluster = process.env["CLICKHOUSE_CLUSTER_NAME"];
  delete process.env["CLICKHOUSE_CLUSTER_NAME"];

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

  if (previousCluster === undefined) {
    delete process.env["CLICKHOUSE_CLUSTER_NAME"];
  } else {
    process.env["CLICKHOUSE_CLUSTER_NAME"] = previousCluster;
  }
});

describe("the doctor, on telemetry ClickHouse keeps past its retention", () => {
  test("a day of logs ten days older than its retention: a warning naming the table, the size and the day, with the commands that free it", async () => {
    jest
      .spyOn(ClickhouseAppInstance, "getDataSource")
      .mockReturnValue(fakeClickhouse({ everyReplica: withStuckDay() }));

    const stuck: { partitionId: string; day: string } = daysAgo(25);
    const findings: Array<InstallationHealthFinding> = await doctorFindings();

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe(
      InstallationHealthFindingId.RetentionNotApplied,
    );
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    // Both replicas' copies: the room they take on ClickHouse's disks.
    expect(findings[0]!.sentence).toBe(
      `ClickHouse still keeps 38\u00A0GB of telemetry it should have deleted at least two days ago, in these tables and partitions: Log 38\u00A0GB, ${stuck.day}. Its disk fills faster than the retention settings allow.`,
    );
    expect(findings[0]!.fixSentence).toContain(
      `ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '${stuck.partitionId}'`,
    );
    expect(findings[0]!.fixSentence).toContain("system.mutations");
    expect(findings[0]!.fixSentence).toContain(
      `ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '${stuck.partitionId}' SETTINGS max_partition_size_to_drop = 0`,
    );
    expect(findings[0]!.adminPath).toBe(
      INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse,
    );
    expect(findings[0]!.guidePath).toBe(
      INSTALLATION_HEALTH_GUIDES.clickhouseRetention,
    );
  });

  test("retention applied on time says nothing", async () => {
    jest
      .spyOn(ClickhouseAppInstance, "getDataSource")
      .mockReturnValue(fakeClickhouse({ everyReplica: onTime() }));

    expect(await doctorFindings()).toEqual([]);
  });

  test("a cluster that cannot be asked is not judged from this node's parts: nothing said", async () => {
    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue(
      fakeClickhouse({
        everyReplica: new Error("All connection tries failed"),
        thisNode: withStuckDay(),
      }),
    );

    expect(await doctorFindings()).toEqual([]);
  });
});

describe("the ClickHouse page's Past retention", () => {
  test("every replica's copy of the telemetry past its retention", async () => {
    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue(
      fakeClickhouse({
        everyReplica: withStuckDay(),
        others: {},
      }),
    );

    const stats: JSONObject = await getClickhouseStats();

    expect(stats["connected"]).toBe(true);
    expect(stats["pastRetentionInBytes"]).toBe(38000000000);
  });

  test("none on time, and unknown when the cluster cannot be asked", async () => {
    jest
      .spyOn(ClickhouseAppInstance, "getDataSource")
      .mockReturnValue(fakeClickhouse({ everyReplica: onTime(), others: {} }));

    expect((await getClickhouseStats())["pastRetentionInBytes"]).toBe(0);

    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue(
      fakeClickhouse({
        everyReplica: new Error("All connection tries failed"),
        thisNode: withStuckDay(),
        others: {},
      }),
    );

    expect((await getClickhouseStats())["pastRetentionInBytes"]).toBeNull();

    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue(
      fakeClickhouse({
        everyReplica: new Error("Connection refused"),
        thisNode: new Error("Connection refused"),
        others: {},
      }),
    );

    expect((await getClickhouseStats())["pastRetentionInBytes"]).toBeNull();
  });
});
