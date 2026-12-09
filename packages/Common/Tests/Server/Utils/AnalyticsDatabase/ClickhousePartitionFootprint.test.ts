import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { ClickhouseDatabase } from "../../../../Server/EnvironmentConfig";
import { ClickhouseClient } from "../../../../Server/Infrastructure/ClickhouseDatabase";
import {
  ClickhousePartitionFootprintRead,
  parseClickhousePartitionFootprint,
  readClickhousePartitionFootprint,
  readClickhouseRetentionBacklog,
} from "../../../../Server/Utils/AnalyticsDatabase/ClickhousePartitionFootprint";
import { ClickhouseRetentionBacklog } from "../../../../Types/AnalyticsDatabase/ClickhouseRetention";
import { JSONObject } from "../../../../Types/JSON";

/*
 * WHAT EACH PARTITION OF ONEUPTIME'S CLICKHOUSE TABLES TAKES, AND WHEN ITS
 * ROWS EXPIRE (#12779).
 *
 * One read of system.parts - metadata only, bounded by max_execution_time
 * = 10 - on every replica, on a fake ClickHouse client. The telemetry kept
 * past its retention is judged only from every node's parts: a day past its
 * retention on this node can hold rows within theirs on another shard.
 */

interface FakeClickhouse {
  client: ClickhouseClient;
  queries: Array<{ query: string; settings: unknown }>;
}

/*
 * A ClickHouse that answers the read across the cluster with `everyReplica`
 * (or fails it, given an Error), and this node's own system.parts with
 * `thisNode`.
 */
function fakeClickhouse(data: {
  everyReplica: Array<JSONObject> | Error;
  thisNode?: Array<JSONObject> | undefined;
}): FakeClickhouse {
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

      const answer: Array<JSONObject> | Error | undefined =
        params.query.includes("clusterAllReplicas(")
          ? data.everyReplica
          : data.thisNode;

      if (answer === undefined) {
        throw new Error(`no answer for ${params.query}`);
      }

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

  return { client: client, queries: queries };
}

// 2026-11-25T00:00:00Z and 2026-12-20T00:00:00Z, in seconds.
const EXPIRED: number = Date.UTC(2026, 10, 25) / 1000;
const KEPT: number = Date.UTC(2026, 11, 20) / 1000;
const NOW: Date = new Date("2026-12-04T10:00:00.000Z");

// A day of logs on one disk of one node, as ClickHouse's JSON has it: 64-bit counts as strings.
function row(data: {
  host: string;
  partitionId: string;
  ttlMax: number;
  bytes?: string;
}): JSONObject {
  return {
    host: data.host,
    disk: "default",
    table: "LogItemV3Local",
    partition_id: data.partitionId,
    parts: "6",
    bytes: data.bytes || "38000000000",
    bytes_without_ttl: "0",
    ttl_max: data.ttlMax,
  };
}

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

describe("reading each partition's footprint", () => {
  test("one query of system.parts alone, on every replica, of OneUptime's database, bounded to 10 seconds", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse({ everyReplica: [] });

    expect(await readClickhousePartitionFootprint(clickhouse.client)).toEqual({
      partitions: [],
      everyReplica: true,
    });
    expect(clickhouse.queries).toHaveLength(1);

    const sent: { query: string; settings: unknown } = clickhouse.queries[0]!;

    expect(sent.settings).toEqual({ max_execution_time: 10 });
    expect(sent.query).toContain(
      "FROM clusterAllReplicas('oneuptime', system.parts) WHERE active",
    );
    expect(sent.query).toContain(`database = '${ClickhouseDatabase}'`);
    expect(sent.query).toContain("GROUP BY host, disk, table, partition_id");
    // Part metadata only: no other system table, and no table's rows.
    expect(sent.query.match(/system\.[a-z_]+/g)).toEqual(["system.parts"]);
    expect(sent.query.match(/\bFROM\b/g)).toHaveLength(1);
  });

  test("on the cluster the server is told to use", async () => {
    process.env["CLICKHOUSE_CLUSTER_NAME"] = "prod_cluster";

    const clickhouse: FakeClickhouse = fakeClickhouse({ everyReplica: [] });

    await readClickhousePartitionFootprint(clickhouse.client);

    expect(clickhouse.queries[0]!.query).toContain(
      "clusterAllReplicas('prod_cluster', system.parts)",
    );
  });

  test("ClickHouse's JSON as partitions: counts given as strings, a part with no expiry as none, names that cannot be a table left out", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse({
      everyReplica: [
        row({ host: "chi-0-0", partitionId: "20261109", ttlMax: EXPIRED }),
        {
          ...row({ host: "chi-0-0", partitionId: "20261001", ttlMax: 0 }),
          bytes_without_ttl: "38000000000",
        },
        { ...row({ host: "chi-0-0", partitionId: "x", ttlMax: 0 }), table: "" },
        row({ host: "chi-0-0", partitionId: "2026'1109", ttlMax: EXPIRED }),
      ],
    });

    const read: ClickhousePartitionFootprintRead =
      await readClickhousePartitionFootprint(clickhouse.client);

    expect(read).toEqual({
      partitions: [
        {
          host: "chi-0-0",
          disk: "default",
          table: "LogItemV3Local",
          partitionId: "20261109",
          parts: 6,
          bytes: 38000000000,
          bytesWithoutTtl: 0,
          ttlMax: "2026-11-25T00:00:00.000Z",
        },
        {
          host: "chi-0-0",
          disk: "default",
          table: "LogItemV3Local",
          partitionId: "20261001",
          parts: 6,
          bytes: 38000000000,
          bytesWithoutTtl: 38000000000,
          ttlMax: null,
        },
      ],
      everyReplica: true,
    });
  });

  test("a row ClickHouse cannot have written is no partition", () => {
    expect(parseClickhousePartitionFootprint({})).toBeNull();
    expect(
      parseClickhousePartitionFootprint({
        table: "LogItemV3Local",
        partition_id: "20261109",
        bytes: "not a number",
        ttl_max: "not a time",
      }),
    ).toEqual({
      host: "",
      disk: "",
      table: "LogItemV3Local",
      partitionId: "20261109",
      parts: 0,
      bytes: 0,
      bytesWithoutTtl: 0,
      ttlMax: null,
    });
  });

  test("a cluster that cannot be asked: this node's parts, said to be this node's alone", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse({
      everyReplica: new Error("All connection tries failed"),
      thisNode: [
        row({ host: "chi-0-0", partitionId: "20261109", ttlMax: EXPIRED }),
      ],
    });

    const read: ClickhousePartitionFootprintRead =
      await readClickhousePartitionFootprint(clickhouse.client);

    expect(read.everyReplica).toBe(false);
    expect(read.partitions).toHaveLength(1);
    expect(clickhouse.queries[1]!.query).toContain(
      "FROM system.parts WHERE active",
    );
    expect(clickhouse.queries[1]!.query).not.toContain("clusterAllReplicas");
  });
});

describe("reading the telemetry kept past its retention", () => {
  test("from every replica's parts: the days whose every row expired more than two days ago, every copy counted", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse({
      everyReplica: [
        row({ host: "chi-0-0", partitionId: "20261109", ttlMax: EXPIRED }),
        row({ host: "chi-0-1", partitionId: "20261109", ttlMax: EXPIRED }),
        row({ host: "chi-0-0", partitionId: "20261203", ttlMax: KEPT }),
        row({ host: "chi-0-1", partitionId: "20261203", ttlMax: KEPT }),
      ],
    });

    expect(
      await readClickhouseRetentionBacklog(clickhouse.client, NOW),
    ).toEqual({
      bytes: 76000000000,
      tables: [
        {
          table: "LogItemV3Local",
          bytes: 76000000000,
          partitions: 1,
          oldestPartitionId: "20261109",
          newestPartitionId: "20261109",
        },
      ],
      tableCount: 1,
      database: ClickhouseDatabase,
      cluster: "oneuptime",
    });
  });

  test("retention applied on time: nothing past it", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse({
      everyReplica: [
        row({ host: "chi-0-0", partitionId: "20261203", ttlMax: KEPT }),
      ],
    });

    const backlog: ClickhouseRetentionBacklog | null =
      await readClickhouseRetentionBacklog(clickhouse.client, NOW);

    expect(backlog?.bytes).toBe(0);
    expect(backlog?.tables).toEqual([]);
  });

  test("from this node's parts alone it is not judged: unknown, not on time", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse({
      everyReplica: new Error("All connection tries failed"),
      thisNode: [
        row({ host: "chi-0-0", partitionId: "20261109", ttlMax: EXPIRED }),
      ],
    });

    expect(
      await readClickhouseRetentionBacklog(clickhouse.client, NOW),
    ).toBeNull();
  });

  test("a ClickHouse that cannot be read at all fails the read: the caller says it is unknown", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse({
      everyReplica: new Error("Connection refused"),
      thisNode: undefined,
    });

    await expect(
      readClickhouseRetentionBacklog(clickhouse.client, NOW),
    ).rejects.toThrow();
  });
});
