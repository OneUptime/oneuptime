import {
  describe,
  expect,
  test,
  jest,
  beforeEach,
  afterEach,
} from "@jest/globals";
import EventEmitter from "events";
import crypto from "crypto";
import ObjectID from "../../../Types/ObjectID";
import Runner from "../../../Models/DatabaseModels/Runner";
import RunnerJob from "../../../Models/DatabaseModels/RunnerJob";
import KubernetesAiAgent from "../../../Models/DatabaseModels/KubernetesAiAgent";
import RunnerJobStatus from "../../../Types/Runbook/RunnerJobStatus";
import RunnerJobOrigin from "../../../Types/Runbook/RunnerJobOrigin";
import RunbookStepType from "../../../Types/Runbook/RunbookStepType";
import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import RunnerJobService, {
  RUNNER_JOB_TERMINAL_CHANNEL,
  Service as RunnerJobServiceClass,
} from "../../../Server/Services/RunnerJobService";
import RunnerService, {
  RUNNER_AUTH_CACHE_TTL_SECONDS,
  Service as RunnerServiceClass,
} from "../../../Server/Services/RunnerService";
import KubernetesAiAgentService, {
  KUBERNETES_AI_AGENT_AUTH_CACHE_TTL_SECONDS,
  Service as KubernetesAiAgentServiceClass,
} from "../../../Server/Services/KubernetesAiAgentService";

class FakeRedisClient extends EventEmitter {
  public status: string = "ready";
  public store: Map<string, string> = new Map<string, string>();
  public ttls: Map<string, number> = new Map<string, number>();
  public subscribedChannels: Set<string> = new Set<string>();
  public duplicates: Array<FakeRedisClient> = [];

  public async get(key: string): Promise<string | null> {
    return this.store.get(key) ?? null;
  }

  public async mget(...keys: Array<string>): Promise<Array<string | null>> {
    return keys.map((k: string): string | null => {
      return this.store.get(k) ?? null;
    });
  }

  public async set(
    key: string,
    value: string,
    mode?: string,
    ttl?: number,
  ): Promise<"OK"> {
    this.store.set(key, value);
    if (mode === "EX" && typeof ttl === "number") {
      this.ttls.set(key, ttl);
    }
    return "OK";
  }

  public async del(...keys: Array<string>): Promise<number> {
    let count: number = 0;
    for (const key of keys) {
      if (this.store.delete(key)) {
        count++;
      }
      this.ttls.delete(key);
    }
    return count;
  }

  public pipeline(): {
    incr: (key: string) => void;
    expire: (key: string, ttl: number) => void;
    del: (key: string) => void;
    exec: () => Promise<Array<[null, unknown]>>;
  } {
    const ops: Array<() => unknown> = [];
    return {
      incr: (key: string): void => {
        ops.push(() => {
          const next: number = parseInt(this.store.get(key) || "0", 10) + 1;
          this.store.set(key, String(next));
          return next;
        });
      },
      expire: (key: string, ttl: number): void => {
        ops.push(() => {
          this.ttls.set(key, ttl);
          return 1;
        });
      },
      del: (key: string): void => {
        ops.push(() => {
          this.store.delete(key);
          return 1;
        });
      },
      exec: async (): Promise<Array<[null, unknown]>> => {
        return ops.map((op: () => unknown): [null, unknown] => {
          return [null, op()];
        });
      },
    };
  }

  public async eval(
    _script: string,
    _numKeys: number,
    idleKey: string,
    seqKey: string,
    expectedSeq: string,
    ttlStr: string,
  ): Promise<number> {
    const currentSeq: string = this.store.get(seqKey) || "0";
    if (currentSeq === expectedSeq) {
      this.store.set(idleKey, "1");
      this.ttls.set(idleKey, parseInt(ttlStr, 10));
      return 1;
    }
    return 0;
  }

  public duplicate(): FakeRedisClient {
    const sub: FakeRedisClient = new FakeRedisClient();
    this.duplicates.push(sub);
    return sub;
  }

  public async subscribe(...channels: Array<string>): Promise<number> {
    for (const channel of channels) {
      this.subscribedChannels.add(channel);
    }
    return this.subscribedChannels.size;
  }

  public async publish(channel: string, message: string): Promise<number> {
    let delivered: number = 0;
    for (const sub of this.duplicates) {
      if (sub.subscribedChannels.has(channel)) {
        sub.emit("message", channel, message);
        delivered++;
      }
    }
    return delivered;
  }

  public disconnect(): void {
    this.status = "end";
    this.emit("end");
  }
}

describe("RunnerJobService Redis fast-path hints & Pub/Sub wakeups", () => {
  let fakeRedis: FakeRedisClient;

  beforeEach(() => {
    fakeRedis = new FakeRedisClient();
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(Redis, "getClient")
      .mockReturnValue(fakeRedis as unknown as ClientType);
  });

  afterEach(async () => {
    await RunnerJobServiceClass.disconnectTerminalSubscriber();
    jest.restoreAllMocks();
  });

  test("claimNextJob caches idle hint in Redis and skips Postgres on subsequent idle polls until a new job arrives", async () => {
    const agentId: ObjectID = ObjectID.generate();
    const projectId: ObjectID = ObjectID.generate();
    const query: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return [[], 0];
    });
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue({ query } as never);

    // First poll hits Postgres, sees 0 rows, and stamps idle hint in Redis.
    expect(
      await RunnerJobService.claimNextJob({ agentId, projectId }),
    ).toBeNull();
    expect(query).toHaveBeenCalledTimes(1);

    // Second poll short-circuits in Redis without touching Postgres.
    expect(
      await RunnerJobService.claimNextJob({ agentId, projectId }),
    ).toBeNull();
    expect(query).toHaveBeenCalledTimes(1);

    // Enqueueing a job clears the idle hint and bumps the sequence.
    const created: RunnerJob = new RunnerJob();
    created.targetAgentId = agentId;
    await RunnerJobServiceClass.notifyPendingJobForRow(created);

    // Next poll queries Postgres again.
    expect(
      await RunnerJobService.claimNextJob({ agentId, projectId }),
    ).toBeNull();
    expect(query).toHaveBeenCalledTimes(2);
  });

  test("claimNextGlobalJob skips Postgres transaction and advisory lock while idle hint is active", async () => {
    const agentId: ObjectID = ObjectID.generate();
    const managerQuery: ReturnType<typeof jest.fn> = jest.fn(async () => {
      return [[], 0];
    });
    const transaction: ReturnType<typeof jest.fn> = jest.fn(
      async (
        cb: (m: { query: ReturnType<typeof jest.fn> }) => Promise<unknown>,
      ) => {
        return await cb({ query: managerQuery });
      },
    );
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue({ transaction } as never);

    expect(await RunnerJobService.claimNextGlobalJob({ agentId })).toBeNull();
    expect(transaction).toHaveBeenCalledTimes(1);

    // Second poll skips Postgres & pg_advisory_xact_lock completely.
    expect(await RunnerJobService.claimNextGlobalJob({ agentId })).toBeNull();
    expect(transaction).toHaveBeenCalledTimes(1);

    // Concurrent enqueue during a Postgres query prevents stamping a stale idle hint.
    await RunnerJobServiceClass.notifyPendingJobHint({ kind: "global" });
    transaction.mockImplementationOnce(
      async (
        cb: (m: { query: ReturnType<typeof jest.fn> }) => Promise<unknown>,
      ) => {
        await RunnerJobServiceClass.notifyPendingJobHint({ kind: "global" });
        return await cb({ query: managerQuery });
      },
    );
    expect(await RunnerJobService.claimNextGlobalJob({ agentId })).toBeNull();
    // Because seq changed mid-query, idle hint was NOT stamped, so next poll checks Postgres.
    expect(await RunnerJobService.claimNextGlobalJob({ agentId })).toBeNull();
    expect(transaction).toHaveBeenCalledTimes(3);
  });

  test("pollUntilTerminal wakes immediately on Redis Pub/Sub terminal signal instead of sleeping 5s", async () => {
    const jobId: ObjectID = ObjectID.generate();
    let reads: number = 0;

    jest
      .spyOn(RunnerJobService, "findOneById")
      .mockImplementation(async (): Promise<RunnerJob> => {
        reads++;
        const row: RunnerJob = new RunnerJob();
        row._id = jobId.toString();
        row.origin = RunnerJobOrigin.Runbook;
        row.stepType = RunbookStepType.Bash;
        row.claimDeadlineAt = new Date(Date.now() + 60_000);
        row.leaseExpiresAt = new Date(Date.now() + 60_000);
        row.status =
          reads === 1 ? RunnerJobStatus.Running : RunnerJobStatus.Succeeded;
        row.output = reads === 1 ? "" : "done";
        return row;
      });

    const startMs: number = Date.now();
    const waitPromise: Promise<RunnerJob> = RunnerJobService.pollUntilTerminal({
      jobId,
      claimTimeoutInMs: 60_000,
      executionTimeoutInMs: 60_000,
    });

    // Publish terminal signal shortly after pollUntilTerminal registers waiter.
    setTimeout(() => {
      void fakeRedis.publish(RUNNER_JOB_TERMINAL_CHANNEL, jobId.toString());
    }, 30);

    const terminal: RunnerJob = await waitPromise;
    const elapsedMs: number = Date.now() - startMs;

    expect(terminal.status).toBe(RunnerJobStatus.Succeeded);
    expect(terminal.output).toBe("done");
    expect(reads).toBe(2);
    expect(elapsedMs).toBeLessThan(1_000);
  });
});

describe("Short-TTL Redis credential caches", () => {
  let fakeRedis: FakeRedisClient;

  beforeEach(() => {
    fakeRedis = new FakeRedisClient();
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(Redis, "getClient")
      .mockReturnValue(fakeRedis as unknown as ClientType);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("RunnerService.findByIdAndKey caches authenticated Runner for 30s and invalidates on demand", async () => {
    const agentId: ObjectID = ObjectID.generate();
    const projectId: ObjectID = ObjectID.generate();
    const agentKey: string = crypto.randomBytes(24).toString("hex");

    const dbRunner: Runner = new Runner();
    dbRunner._id = agentId.toString();
    dbRunner.projectId = projectId;
    dbRunner.name = "build-runner";
    dbRunner.canRunRunbooks = true;
    dbRunner.canRunAiCommands = false;

    const findSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(RunnerService, "findOneByPresentedKey")
      .mockResolvedValue(dbRunner);

    // First lookup misses cache -> hits DB -> populates Redis with 30s TTL.
    const first: Runner | null = await RunnerService.findByIdAndKey({
      agentId,
      agentKey,
    });
    expect(first?._id).toBe(agentId.toString());
    expect(findSpy).toHaveBeenCalledTimes(1);
    expect(
      fakeRedis.ttls.get(
        RunnerServiceClass.getAuthCacheKey(agentId.toString()),
      ),
    ).toBe(RUNNER_AUTH_CACHE_TTL_SECONDS);

    // Second lookup with same key hits Redis cache -> 0 DB calls.
    const second: Runner | null = await RunnerService.findByIdAndKey({
      agentId,
      agentKey,
    });
    expect(second?._id).toBe(agentId.toString());
    expect(second?.projectId?.toString()).toBe(projectId.toString());
    expect(findSpy).toHaveBeenCalledTimes(1);

    // Wrong key never matches cached hash and falls through to DB.
    findSpy.mockResolvedValueOnce(null);
    const wrong: Runner | null = await RunnerService.findByIdAndKey({
      agentId,
      agentKey: crypto.randomBytes(24).toString("hex"),
    });
    expect(wrong).toBeNull();
    expect(findSpy).toHaveBeenCalledTimes(2);

    // Invalidation clears cache so next lookup hits DB again.
    await RunnerServiceClass.invalidateAuthCache(agentId);
    const afterInvalidation: Runner | null = await RunnerService.findByIdAndKey(
      {
        agentId,
        agentKey,
      },
    );
    expect(afterInvalidation?._id).toBe(agentId.toString());
    expect(findSpy).toHaveBeenCalledTimes(3);
  });

  test("KubernetesAiAgentService.authenticate caches authenticated agent for 30s without exposing keyHash and invalidates on disconnect", async () => {
    const agentId: ObjectID = ObjectID.generate();
    const projectId: ObjectID = ObjectID.generate();
    const clusterId: ObjectID = ObjectID.generate();
    const agentKey: string = KubernetesAiAgentServiceClass.generateKey();
    const keyHash: string = KubernetesAiAgentServiceClass.hashKey(agentKey);

    const makeRow: () => KubernetesAiAgent = (): KubernetesAiAgent => {
      const row: KubernetesAiAgent = new KubernetesAiAgent();
      row._id = agentId.toString();
      row.projectId = projectId;
      row.kubernetesClusterId = clusterId;
      row.keyHash = keyHash;
      row.connectionStatus = "connected";
      row.lastAliveAt = new Date();
      return row;
    };

    const findSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(KubernetesAiAgentService, "findOneBy")
      .mockImplementation(async () => {
        return makeRow();
      });

    const first: KubernetesAiAgent | null =
      await KubernetesAiAgentService.authenticate({ agentId, agentKey });
    expect(first?._id).toBe(agentId.toString());
    expect(first?.keyHash).toBeUndefined();
    expect(findSpy).toHaveBeenCalledTimes(1);
    expect(
      fakeRedis.ttls.get(
        KubernetesAiAgentServiceClass.getAuthCacheKey(agentId.toString()),
      ),
    ).toBe(KUBERNETES_AI_AGENT_AUTH_CACHE_TTL_SECONDS);

    // Second auth hits Redis cache -> 0 extra DB queries, no keyHash exposed.
    const second: KubernetesAiAgent | null =
      await KubernetesAiAgentService.authenticate({ agentId, agentKey });
    expect(second?._id).toBe(agentId.toString());
    expect(second?.keyHash).toBeUndefined();
    expect(findSpy).toHaveBeenCalledTimes(1);

    // Disconnect invalidates the Redis cache.
    jest
      .spyOn(KubernetesAiAgentService, "updateColumnsByIdWithoutHooks")
      .mockResolvedValue(1 as never);
    await KubernetesAiAgentService.markDisconnected({
      kubernetesAiAgentId: agentId,
    });

    const third: KubernetesAiAgent | null =
      await KubernetesAiAgentService.authenticate({ agentId, agentKey });
    expect(third?._id).toBe(agentId.toString());
    expect(findSpy).toHaveBeenCalledTimes(2);
  });
});
