import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { ClickHouseError } from "@clickhouse/client";
import { ClickhouseDatabase } from "../../../../Server/EnvironmentConfig";
import { ClickhouseClient } from "../../../../Server/Infrastructure/ClickhouseDatabase";
import {
  ClickhouseReplicationReading,
  readClickhouseReplicationHealth,
} from "../../../../Server/Utils/AnalyticsDatabase/ClickhouseReplicationReader";
import { JSONObject } from "../../../../Types/JSON";

/*
 * WHAT THE DOCTOR READS OF CLICKHOUSE'S REPLICATION (#12765).
 *
 * Three small aggregates of ClickHouse's system tables, each bounded by
 * max_execution_time = 10, on a fake ClickHouse client: read-only tables
 * (system.replicas), the Distributed tables' insert queue
 * (system.distribution_queue) and the Keeper session
 * (system.zookeeper_connection). Each that fails is null - unknown, never
 * healthy - and fails no other.
 */

type Answer = Array<JSONObject> | Error;

interface FakeClickhouse {
  client: ClickhouseClient;
  queries: Array<{ query: string; settings: unknown }>;
}

/*
 * A ClickHouse that answers each query by the first rule whose text it
 * holds, and fails one no rule names.
 */
function fakeClickhouse(rules: Array<[string, Answer]>): FakeClickhouse {
  const queries: Array<{ query: string; settings: unknown }> = [];
  const client: ClickhouseClient = {
    query: async (params: {
      query: string;
      clickhouse_settings?: unknown;
    }): Promise<{ json: () => Promise<{ data: Array<JSONObject> }> }> => {
      queries.push({
        query: params.query,
        settings: params.clickhouse_settings,
      });

      for (const [text, answer] of rules) {
        if (params.query.includes(text)) {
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

  return { client: client, queries: queries };
}

const HEALTHY_SINGLE_NODE: Array<[string, Answer]> = [
  // JSON quotes ClickHouse's 64-bit integers.
  [
    "system.replicas",
    [
      {
        tables: "38",
        read_only: "0",
        session_expired: "0",
        max_delay: "0",
        missing_replicas: "0",
        read_only_tables: [],
      },
    ],
  ],
  [
    "system.distribution_queue",
    [{ files: "0", failing_files: "0", max_errors: "0", failing_table: "" }],
  ],
  ["system.zookeeper_connection", [{ sessions: "1", expired: "0" }]],
];

let previousCluster: string | undefined;

beforeEach(() => {
  previousCluster = process.env["CLICKHOUSE_CLUSTER_NAME"];
  delete process.env["CLICKHOUSE_CLUSTER_NAME"];
});

afterEach(() => {
  if (previousCluster === undefined) {
    delete process.env["CLICKHOUSE_CLUSTER_NAME"];
  } else {
    process.env["CLICKHOUSE_CLUSTER_NAME"] = previousCluster;
  }
});

describe("reading ClickHouse's replication", () => {
  test("a healthy single node: tables that take inserts, nothing queued, one Keeper session", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse(HEALTHY_SINGLE_NODE);

    expect(await readClickhouseReplicationHealth(clickhouse.client)).toEqual({
      replicas: {
        tables: 38,
        readOnlyTables: 0,
        sessionExpiredTables: 0,
        maxDelaySeconds: 0,
        missingReplicas: 0,
        readOnlyTableNames: [],
      },
      distributionQueue: {
        files: 0,
        failingFiles: 0,
        maxErrorCount: 0,
        failingTable: null,
      },
      keeper: { sessions: 1, expiredSessions: 0, errorCode: null },
    });
  });

  test("three queries, each bounded to 10 seconds, of OneUptime's database, the replicas and the queue on every replica", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse(HEALTHY_SINGLE_NODE);

    await readClickhouseReplicationHealth(clickhouse.client);

    expect(clickhouse.queries).toHaveLength(3);

    for (const sent of clickhouse.queries) {
      expect(sent.settings).toEqual({ max_execution_time: 10 });
    }

    const replicas: string = clickhouse.queries.find(
      (sent: { query: string }) => {
        return sent.query.includes("system.replicas");
      },
    )!.query;

    expect(replicas).toContain(
      "FROM clusterAllReplicas('oneuptime', system.replicas)",
    );
    expect(replicas).toContain(`WHERE database = '${ClickhouseDatabase}'`);
    expect(replicas).toContain("is_readonly");
    expect(replicas).toContain("is_session_expired");
    expect(replicas).toContain("max(absolute_delay)");
    expect(replicas).toContain("total_replicas - active_replicas");

    expect(
      clickhouse.queries.find((sent: { query: string }) => {
        return sent.query.includes("system.distribution_queue");
      })!.query,
    ).toContain(
      `FROM clusterAllReplicas('oneuptime', system.distribution_queue) WHERE database = '${ClickhouseDatabase}'`,
    );
    expect(
      clickhouse.queries.find((sent: { query: string }) => {
        return sent.query.includes("system.zookeeper_connection");
      })!.query,
    ).toContain("countIf(is_expired)");
  });

  test("read-only tables after Keeper's session expired, named for the commands that bring them back", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse([
      [
        "system.replicas",
        [
          {
            tables: "38",
            read_only: "7",
            session_expired: "7",
            max_delay: "412",
            missing_replicas: "0",
            read_only_tables: [
              "oneuptime.ExceptionItemV3Local",
              "oneuptime.LogItemV3Local",
              "oneuptime.MetricItemV3Local",
              "oneuptime.MonitorLogV4Local",
              "oneuptime.SpanItemV3Local",
              "oneuptime.ProfileItemV3Local",
              "oneuptime.bad name",
            ],
          },
        ],
      ],
      ...HEALTHY_SINGLE_NODE.slice(1),
    ]);

    const reading: ClickhouseReplicationReading =
      await readClickhouseReplicationHealth(clickhouse.client);

    expect(reading.replicas).toEqual({
      tables: 38,
      readOnlyTables: 7,
      sessionExpiredTables: 7,
      maxDelaySeconds: 412,
      missingReplicas: 0,
      readOnlyTableNames: [
        "oneuptime.ExceptionItemV3Local",
        "oneuptime.LogItemV3Local",
        "oneuptime.MetricItemV3Local",
        "oneuptime.MonitorLogV4Local",
        "oneuptime.SpanItemV3Local",
      ],
    });
  });

  test("files stuck in the distributed insert queue, with the table whose sends fail", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse([
      HEALTHY_SINGLE_NODE[0]!,
      [
        "system.distribution_queue",
        [
          {
            files: "130",
            failing_files: "120",
            max_errors: "57",
            failing_table: "LogItemV3",
          },
        ],
      ],
      HEALTHY_SINGLE_NODE[2]!,
    ]);

    expect(
      (await readClickhouseReplicationHealth(clickhouse.client))
        .distributionQueue,
    ).toEqual({
      files: 130,
      failingFiles: 120,
      maxErrorCount: 57,
      failingTable: "LogItemV3",
    });
  });

  test("a ClickHouse that cannot open a Keeper session answers with Keeper's error: that is the answer", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse([
      ...HEALTHY_SINGLE_NODE.slice(0, 2),
      [
        "system.zookeeper_connection",
        new ClickHouseError({
          message:
            "Coordination::Exception: All connection tries failed while connecting to ZooKeeper",
          code: "999",
          type: "KEEPER_EXCEPTION",
        }),
      ],
    ]);

    expect(
      (await readClickhouseReplicationHealth(clickhouse.client)).keeper,
    ).toEqual({ sessions: 0, expiredSessions: 0, errorCode: "999" });
  });

  test("a cluster that cannot be asked: this node's tables are read", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse([
      [
        "clusterAllReplicas",
        new ClickHouseError({
          message: "Requested cluster 'oneuptime' not found",
          code: "701",
          type: "CLUSTER_DOESNT_EXIST",
        }),
      ],
      ...HEALTHY_SINGLE_NODE,
    ]);

    const reading: ClickhouseReplicationReading =
      await readClickhouseReplicationHealth(clickhouse.client);

    expect(reading.replicas?.tables).toBe(38);
    expect(reading.distributionQueue?.files).toBe(0);
    expect(
      clickhouse.queries.some((sent: { query: string }) => {
        return sent.query.includes("FROM system.replicas WHERE");
      }),
    ).toBe(true);
  });

  test("each part that cannot be read is unknown, and the others are still read", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse([
      ["system.replicas", new Error("Memory limit exceeded")],
      HEALTHY_SINGLE_NODE[1]!,
      [
        "system.zookeeper_connection",
        new ClickHouseError({
          message: "Not enough privileges",
          code: "497",
          type: "ACCESS_DENIED",
        }),
      ],
    ]);

    const failures: Array<string> = [];

    expect(
      await readClickhouseReplicationHealth(clickhouse.client, {
        onFailure: (what: string, err: unknown): void => {
          failures.push(`${what}: ${(err as Error).message}`);
        },
      }),
    ).toEqual({
      replicas: null,
      distributionQueue: {
        files: 0,
        failingFiles: 0,
        maxErrorCount: 0,
        failingTable: null,
      },
      keeper: null,
    });

    // Each named, so the doctor says its check could not run (#12759).
    expect(failures.sort()).toEqual([
      "the Keeper session: Not enough privileges",
      "the replicated tables: Memory limit exceeded",
    ]);
  });

  /*
   * #12760: the doctor's signal ends each query at its read's deadline, and
   * a read it ended does not ask this node alone instead.
   */
  test("each query takes the doctor's signal, and one it ended asks nothing more", async () => {
    const controller: AbortController = new AbortController();
    const signals: Array<AbortSignal | undefined> = [];
    const client: ClickhouseClient = {
      query: async (params: {
        query: string;
        abort_signal?: AbortSignal;
      }): Promise<never> => {
        signals.push(params.abort_signal);
        controller.abort();
        throw new Error("The user aborted a request.");
      },
    } as unknown as ClickhouseClient;
    const failures: Array<string> = [];

    expect(
      await readClickhouseReplicationHealth(client, {
        abortSignal: controller.signal,
        onFailure: (what: string): void => {
          failures.push(what);
        },
      }),
    ).toEqual({ replicas: null, distributionQueue: null, keeper: null });

    // One query each: the cluster-wide ones are not asked again of this node.
    expect(signals).toEqual([
      controller.signal,
      controller.signal,
      controller.signal,
    ]);
    expect(failures.sort()).toEqual([
      "the Keeper session",
      "the distributed insert queue",
      "the replicated tables",
    ]);
  });

  test("the cluster named in CLICKHOUSE_CLUSTER_NAME is the one asked", async () => {
    process.env["CLICKHOUSE_CLUSTER_NAME"] = "prod's";
    const clickhouse: FakeClickhouse = fakeClickhouse(HEALTHY_SINGLE_NODE);

    await readClickhouseReplicationHealth(clickhouse.client);

    expect(clickhouse.queries[0]!.query).toContain(
      "clusterAllReplicas('prod\\'s',",
    );
  });
});
