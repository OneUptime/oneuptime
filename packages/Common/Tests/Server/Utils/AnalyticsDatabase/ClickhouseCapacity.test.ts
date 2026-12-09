import {
  ClickhouseAppInstance,
  ClickhouseClient,
  ClickhouseIngestInstance,
  ClickhouseMigrationInstance,
} from "../../../../Server/Infrastructure/ClickhouseDatabase";
import {
  buildClickhousePruningPlan,
  ClickhouseAnsweringDiskSnapshots,
  ClickhouseDiskSnapshot,
  ClickhousePartitionCandidate,
  ClickhousePlannedPartition,
  ClickhousePruningPlan,
  dropClickhousePartition,
  getClickhouseDiskSnapshots,
  getClickhouseDiskSnapshotsOfAnsweringReplicas,
} from "../../../../Server/Utils/AnalyticsDatabase/ClickhouseCapacity";
import "../../TestingUtils/Init";

function disk(data: {
  host: string;
  diskName?: string;
  usedInBytes: number;
  totalInBytes?: number;
}): ClickhouseDiskSnapshot {
  const totalInBytes: number = data.totalInBytes ?? 100;
  const unreservedInBytes: number = totalInBytes - data.usedInBytes;

  return {
    shardNum: 1,
    host: data.host,
    diskName: data.diskName || "default",
    path: "/var/lib/clickhouse",
    freeInBytes: unreservedInBytes,
    unreservedInBytes,
    totalInBytes,
    usedInBytes: data.usedInBytes,
    utilizationPercent: (data.usedInBytes / totalInBytes) * 100,
  };
}

function candidate(data: {
  partitionId: string;
  host: string;
  diskName?: string;
  sizeInBytes: number;
  tableName?: string;
}): ClickhousePartitionCandidate {
  return {
    tableName: data.tableName || "LogItemV3Local",
    partitionId: data.partitionId,
    partition: data.partitionId,
    locations: [
      {
        shardNum: 1,
        host: data.host,
        diskName: data.diskName || "default",
        sizeInBytes: data.sizeInBytes,
      },
    ],
    totalSizeInBytes: data.sizeInBytes,
  };
}

describe("ClickHouse capacity pruning planner", () => {
  test("sorts oldest-first and stops as soon as every disk reaches the target", () => {
    const plan: ClickhousePruningPlan = buildClickhousePruningPlan({
      disks: [
        disk({ host: "shard-1", usedInBytes: 95 }),
        disk({ host: "shard-2", usedInBytes: 60 }),
      ],
      candidates: [
        candidate({
          partitionId: "20260103",
          host: "shard-1",
          sizeInBytes: 10,
        }),
        candidate({
          partitionId: "20260101",
          host: "shard-1",
          sizeInBytes: 10,
        }),
        candidate({
          partitionId: "20260102",
          host: "shard-1",
          sizeInBytes: 10,
        }),
      ],
      targetPercent: 80,
    });

    expect(
      plan.partitions.map((partition: ClickhousePlannedPartition) => {
        return partition.partitionId;
      }),
    ).toStrictEqual(["20260101", "20260102"]);
    expect(plan.estimatedFreedBytes).toBe(20);
    expect(plan.projectedMaxUtilizationPercent).toBe(75);
    expect(plan.targetReachable).toBe(true);
  });

  test("only selects partitions that relieve a physical disk still over target", () => {
    const plan: ClickhousePruningPlan = buildClickhousePruningPlan({
      disks: [
        disk({
          host: "shard-1",
          diskName: "hot",
          usedInBytes: 95,
        }),
        disk({
          host: "shard-1",
          diskName: "archive",
          usedInBytes: 40,
        }),
      ],
      candidates: [
        candidate({
          partitionId: "20260101",
          host: "shard-1",
          diskName: "archive",
          sizeInBytes: 30,
        }),
        candidate({
          partitionId: "20260102",
          host: "shard-1",
          diskName: "hot",
          sizeInBytes: 20,
        }),
      ],
      targetPercent: 80,
    });

    expect(plan.partitions).toStrictEqual([
      {
        tableName: "LogItemV3Local",
        partitionId: "20260102",
        estimatedFreedBytes: 20,
      },
    ]);
    expect(plan.projectedMaxUtilizationPercent).toBe(75);
    expect(plan.targetReachable).toBe(true);
  });

  test("caps a run at 25 partitions and reports when the target is unreachable", () => {
    const candidates: Array<ClickhousePartitionCandidate> = Array.from(
      { length: 30 },
      (_value: unknown, index: number): ClickhousePartitionCandidate => {
        return candidate({
          partitionId: `202601${String(index + 1).padStart(2, "0")}`,
          host: "shard-1",
          sizeInBytes: 1,
        });
      },
    );

    const plan: ClickhousePruningPlan = buildClickhousePruningPlan({
      disks: [disk({ host: "shard-1", usedInBytes: 100 })],
      candidates,
      targetPercent: 50,
      maxPartitions: 100,
    });

    expect(plan.partitions).toHaveLength(25);
    expect(plan.estimatedFreedBytes).toBe(25);
    expect(plan.projectedMaxUtilizationPercent).toBe(75);
    expect(plan.targetReachable).toBe(false);
  });
});

describe("dropClickhousePartition", () => {
  const command: jest.Mock = jest.fn();

  beforeEach(() => {
    command.mockReset();
    command.mockResolvedValue({});
    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue({
      command,
    } as unknown as ClickhouseClient);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  /*
   * A day of spans on a large instance far exceeds the server's default 50 GB
   * drop guard, which rejects the drop with TABLE_SIZE_EXCEEDS_MAX_DROP_SIZE_LIMIT
   * unless the statement lifts it. Without the SETTINGS clause capacity pruning
   * cannot prune the tables it exists for.
   */
  test("lifts the server drop-size guard on the statement", async () => {
    await dropClickhousePartition({
      tableName: "SpanItemV3Local",
      partitionId: "20260101",
    });

    expect(command).toHaveBeenCalledWith({
      query:
        "ALTER TABLE `oneuptime`.`SpanItemV3Local` ON CLUSTER 'oneuptime' " +
        "DROP PARTITION ID '20260101' SETTINGS max_partition_size_to_drop = 0",
    });
  });

  // Lifting the size guard must not widen WHAT is droppable.
  test("refuses a table outside the pruning allowlist", async () => {
    await expect(
      dropClickhousePartition({
        tableName: "AuditLogV2Local",
        partitionId: "20260101",
      }),
    ).rejects.toThrow("ClickHouse table is not eligible for pruning");

    expect(command).not.toHaveBeenCalled();
  });

  test("refuses a partition id that is not a daily partition", async () => {
    await expect(
      dropClickhousePartition({
        tableName: "SpanItemV3Local",
        partitionId: "202601",
      }),
    ).rejects.toThrow("Invalid ClickHouse daily partition id");

    expect(command).not.toHaveBeenCalled();
  });

  test("routes DROP PARTITION to ClickhouseMigrationInstance (primary) ahead of ingest and read-replica app pools", async () => {
    const migrationCommand: jest.Mock = jest.fn().mockResolvedValue({});
    const ingestCommand: jest.Mock = jest.fn().mockResolvedValue({});

    jest.spyOn(ClickhouseMigrationInstance, "getDataSource").mockReturnValue({
      command: migrationCommand,
    } as unknown as ClickhouseClient);
    jest.spyOn(ClickhouseIngestInstance, "getDataSource").mockReturnValue({
      command: ingestCommand,
    } as unknown as ClickhouseClient);

    await dropClickhousePartition({
      tableName: "SpanItemV3Local",
      partitionId: "20260101",
    });

    expect(migrationCommand).toHaveBeenCalledTimes(1);
    expect(migrationCommand).toHaveBeenCalledWith({
      query:
        "ALTER TABLE `oneuptime`.`SpanItemV3Local` ON CLUSTER 'oneuptime' " +
        "DROP PARTITION ID '20260101' SETTINGS max_partition_size_to_drop = 0",
    });
    expect(ingestCommand).not.toHaveBeenCalled();
    expect(command).not.toHaveBeenCalled();
  });

  test("falls back to ClickhouseIngestInstance (primary) when ClickhouseMigrationInstance is disconnected", async () => {
    const ingestCommand: jest.Mock = jest.fn().mockResolvedValue({});

    jest
      .spyOn(ClickhouseMigrationInstance, "getDataSource")
      .mockReturnValue(null);
    jest.spyOn(ClickhouseIngestInstance, "getDataSource").mockReturnValue({
      command: ingestCommand,
    } as unknown as ClickhouseClient);

    await dropClickhousePartition({
      tableName: "LogItemV3Local",
      partitionId: "20260102",
    });

    expect(ingestCommand).toHaveBeenCalledTimes(1);
    expect(ingestCommand).toHaveBeenCalledWith({
      query:
        "ALTER TABLE `oneuptime`.`LogItemV3Local` ON CLUSTER 'oneuptime' " +
        "DROP PARTITION ID '20260102' SETTINGS max_partition_size_to_drop = 0",
    });
    expect(command).not.toHaveBeenCalled();
  });

  test("throws when no ClickHouse client is connected", async () => {
    jest
      .spyOn(ClickhouseMigrationInstance, "getDataSource")
      .mockReturnValue(null);
    jest.spyOn(ClickhouseIngestInstance, "getDataSource").mockReturnValue(null);
    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue(null);

    await expect(
      dropClickhousePartition({
        tableName: "SpanItemV3Local",
        partitionId: "20260101",
      }),
    ).rejects.toThrow("ClickHouse is not connected.");
  });
});

/*
 * #12759: OneUptime Health reads ClickHouse's disks on the replicas that
 * answer, so one replica down hides only its own disks, and is named. The
 * pruning job's read never skips a replica: it must keep stopping while one
 * does not answer, rather than drop data on a part of the cluster's view.
 */
describe("ClickHouse's disks for OneUptime Health", () => {
  type QueryArguments = {
    query: string;
    clickhouse_settings?: Record<string, unknown>;
    abort_signal?: AbortSignal;
  };

  const asked: Array<QueryArguments> = [];

  // A client whose disk rows and configured replicas are these.
  const answering: (data: {
    disks: Array<Record<string, unknown>>;
    replicas: Array<string>;
  }) => void = (data: {
    disks: Array<Record<string, unknown>>;
    replicas: Array<string>;
  }): void => {
    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue({
      query: async (
        args: QueryArguments,
      ): Promise<{ json: () => Promise<unknown> }> => {
        asked.push(args);

        return {
          json: async (): Promise<unknown> => {
            return {
              data: args.query.includes("system.clusters")
                ? data.replicas.map((host: string): Record<string, unknown> => {
                    return { host_name: host };
                  })
                : data.disks,
            };
          },
        };
      },
    } as unknown as ClickhouseClient);
  };

  const row: (
    host: string,
    overrides?: Record<string, unknown>,
  ) => Record<string, unknown> = (
    host: string,
    overrides: Record<string, unknown> = {},
  ): Record<string, unknown> => {
    return {
      shard_num: 1,
      host: host,
      disk_name: "default",
      path: "/var/lib/clickhouse/",
      free_space: 60,
      unreserved_space: 60,
      total_space: 100,
      is_local_writable: 1,
      ...overrides,
    };
  };

  beforeEach(() => {
    asked.length = 0;
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a replica that does not answer is named by its host, and the others' disks are read", async () => {
    answering({
      disks: [
        row("oneuptime-clickhouse-shard0-0"),
        // A disk that is no local, writable one says its replica answered, and is left out.
        row("oneuptime-clickhouse-shard0-2", { is_local_writable: 0 }),
      ],
      replicas: [
        "oneuptime-clickhouse-shard0-0.oneuptime-clickhouse-headless.oneuptime.svc.cluster.local",
        "oneuptime-clickhouse-shard0-1.oneuptime-clickhouse-headless.oneuptime.svc.cluster.local",
        "oneuptime-clickhouse-shard0-2.oneuptime-clickhouse-headless.oneuptime.svc.cluster.local",
      ],
    });

    const read: ClickhouseAnsweringDiskSnapshots =
      await getClickhouseDiskSnapshotsOfAnsweringReplicas();

    expect(
      read.disks.map((snapshot: ClickhouseDiskSnapshot): string => {
        return snapshot.host;
      }),
    ).toEqual(["oneuptime-clickhouse-shard0-0"]);
    expect(read.disks[0]!.utilizationPercent).toBe(40);
    expect(read.unansweredReplicas).toEqual([
      "oneuptime-clickhouse-shard0-1.oneuptime-clickhouse-headless.oneuptime.svc.cluster.local",
    ]);

    const disksQuery: QueryArguments | undefined = asked.find(
      (args: QueryArguments): boolean => {
        return args.query.includes("system.disks");
      },
    );

    expect(disksQuery?.clickhouse_settings).toEqual({
      max_execution_time: 10,
      skip_unavailable_shards: 1,
    });
  });

  test("where a replica answers with another name than the cluster's, as on Docker, how many did not answer", async () => {
    answering({
      disks: [row("3f9a1c2b7d4e")],
      replicas: ["clickhouse", "clickhouse-2"],
    });

    expect(
      (await getClickhouseDiskSnapshotsOfAnsweringReplicas())
        .unansweredReplicas,
    ).toEqual(["1 of 2 replicas"]);

    // One ClickHouse, which answered with its container's name.
    answering({ disks: [row("3f9a1c2b7d4e")], replicas: ["clickhouse"] });

    expect(
      (await getClickhouseDiskSnapshotsOfAnsweringReplicas())
        .unansweredReplicas,
    ).toEqual([]);
  });

  test("the pruning job's read never skips a replica that does not answer", async () => {
    answering({ disks: [row("oneuptime-clickhouse-shard0-0")], replicas: [] });

    await getClickhouseDiskSnapshots();

    expect(asked).toHaveLength(1);
    expect(asked[0]!.clickhouse_settings).toEqual({ max_execution_time: 10 });
    expect(asked[0]!.query).toContain("is_remote = 0");
  });

  // #12760: the doctor's signal aborts both queries at its read's deadline.
  test("the doctor's signal is handed to both queries, and none is without one", async () => {
    const controller: AbortController = new AbortController();

    answering({ disks: [row("oneuptime-clickhouse-shard0-0")], replicas: [] });
    await getClickhouseDiskSnapshotsOfAnsweringReplicas({
      abortSignal: controller.signal,
    });

    expect(asked).toHaveLength(2);
    expect(
      asked.map((args: QueryArguments): AbortSignal | undefined => {
        return args.abort_signal;
      }),
    ).toEqual([controller.signal, controller.signal]);

    // The Admin Health disk view hands none.
    asked.length = 0;
    await getClickhouseDiskSnapshotsOfAnsweringReplicas();

    expect(asked).toHaveLength(2);
    expect(
      asked.some((args: QueryArguments): boolean => {
        return "abort_signal" in args;
      }),
    ).toBe(false);
  });
});
