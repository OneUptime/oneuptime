jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
  };
});

import QueueHandover, {
  buildMovedJobOptions,
  getQueueStateKey,
  isMovableJobId,
  MAX_JOBS_PER_QUEUE_PER_PASS,
  QUEUE_HANDOVER_LOCK_KEY,
  QueueHandoverEnvironment,
  QueueHandoverPassResult,
  QueueHandoverSourceQueue,
  QueueHandoverState,
  QueueHandoverTargetQueue,
} from "../../../Server/Infrastructure/QueueHandover";
import { QueueName } from "../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import GracefulShutdown, {
  ShutdownPriority,
} from "../../../Server/Utils/GracefulShutdown";
import logger from "../../../Server/Utils/Logger";
import { Job, JobsOptions, JobType } from "bullmq";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * The queue hand-over moves what a cache Valkey still holds - the jobs
 * waiting in its BullMQ queues and the keys they read - to a queue Valkey
 * split off from it (VALKEY_QUEUE_HOST), a bounded pass at a time, under a
 * lock. These run it against in-memory stand-ins for the two Valkeys and the
 * BullMQ queues on them: what BullMQ itself does with a locked job, a
 * deduplication id or a delayed score, and what Valkey does with DUMP,
 * RESTORE and BUSYKEY, is held in QueueHandoverValkey.test.ts (App), against
 * a real Valkey.
 */

const NOW: number = Date.parse("2026-12-03T12:00:00.000Z");
const DELAYED_SCORE_MULTIPLIER: number = 0x1000;

type StoredValue =
  | { type: "string"; value: string }
  | { type: "list"; value: Array<string> }
  | { type: "zset"; value: Map<string, number> };

interface StoredEntry {
  stored: StoredValue;
  // Milliseconds left, or -1 for none.
  pttl: number;
}

// Every command either Valkey or queue saw, in order, to tell what came first.
let operations: Array<string> = [];

class FakeValkey {
  public readonly entries: Map<string, StoredEntry> = new Map();
  public readonly commands: Array<string> = [];
  public restoreError: Error | null = null;

  public constructor(private readonly name: string) {}

  public record(command: string, key?: string | undefined): void {
    this.commands.push(command);
    operations.push(`${this.name}:${command}${key ? ` ${key}` : ""}`);
  }

  public putString(key: string, value: string, pttl: number = -1): void {
    this.entries.set(key, { stored: { type: "string", value }, pttl });
  }

  public list(key: string): Array<string> {
    const entry: StoredEntry | undefined = this.entries.get(key);

    if (entry && entry.stored.type === "list") {
      return entry.stored.value;
    }

    const value: Array<string> = [];
    this.entries.set(key, { stored: { type: "list", value }, pttl: -1 });
    return value;
  }

  public zset(key: string): Map<string, number> {
    const entry: StoredEntry | undefined = this.entries.get(key);

    if (entry && entry.stored.type === "zset") {
      return entry.stored.value;
    }

    const value: Map<string, number> = new Map();
    this.entries.set(key, { stored: { type: "zset", value }, pttl: -1 });
    return value;
  }

  public sortedIds(key: string): Array<[string, number]> {
    const entry: StoredEntry | undefined = this.entries.get(key);

    if (!entry || entry.stored.type !== "zset") {
      return [];
    }

    return Array.from(entry.stored.value.entries()).sort(
      (a: [string, number], b: [string, number]) => {
        return a[1] - b[1];
      },
    );
  }

  public llenNow(key: string): number {
    const entry: StoredEntry | undefined = this.entries.get(key);
    return entry && entry.stored.type === "list"
      ? entry.stored.value.length
      : 0;
  }

  public zcardNow(key: string): number {
    const entry: StoredEntry | undefined = this.entries.get(key);
    return entry && entry.stored.type === "zset" ? entry.stored.value.size : 0;
  }

  public lrangeNow(key: string): Array<string> {
    const entry: StoredEntry | undefined = this.entries.get(key);
    return entry && entry.stored.type === "list" ? [...entry.stored.value] : [];
  }

  public dumpNow(key: string): Buffer | null {
    const entry: StoredEntry | undefined = this.entries.get(key);

    if (!entry) {
      return null;
    }

    const stored: StoredValue = entry.stored;

    return Buffer.from(
      JSON.stringify(
        stored.type === "zset"
          ? { type: "zset", value: Array.from(stored.value.entries()) }
          : stored,
      ),
    );
  }

  public async set(
    key: string,
    value: string,
    ...args: Array<string | number>
  ): Promise<"OK" | null> {
    this.record("SET", key);

    if (args.includes("NX") && this.entries.has(key)) {
      return null;
    }

    const pxIndex: number = args.indexOf("PX");
    this.putString(key, value, pxIndex >= 0 ? Number(args[pxIndex + 1]) : -1);
    return "OK";
  }

  public async eval(
    script: string,
    _numberOfKeys: number,
    key: string,
    token: string,
    ttl?: string,
  ): Promise<number> {
    this.record("EVAL", key);

    const entry: StoredEntry | undefined = this.entries.get(key);

    if (
      !entry ||
      entry.stored.type !== "string" ||
      entry.stored.value !== token
    ) {
      return 0;
    }

    if (script.includes("PEXPIRE")) {
      entry.pttl = Number(ttl);
      return 1;
    }

    this.entries.delete(key);
    return 1;
  }

  public async scan(
    _cursor: string,
    _match: string,
    pattern: string,
  ): Promise<[string, Array<string>]> {
    this.record("SCAN");
    const prefix: string = pattern.replace(/\*$/, "");

    return [
      "0",
      Array.from(this.entries.keys()).filter((key: string) => {
        return key.startsWith(prefix);
      }),
    ];
  }

  public async restore(
    key: string,
    ttl: number,
    payload: Buffer,
  ): Promise<"OK"> {
    this.record("RESTORE", key);

    if (this.restoreError) {
      throw this.restoreError;
    }

    if (this.entries.has(key)) {
      throw new Error("BUSYKEY Target key name already exists.");
    }

    const parsed: { type: string; value: unknown } = JSON.parse(
      payload.toString(),
    );

    const stored: StoredValue =
      parsed.type === "zset"
        ? {
            type: "zset",
            value: new Map(parsed.value as Array<[string, number]>),
          }
        : (parsed as StoredValue);

    this.entries.set(key, { stored, pttl: ttl > 0 ? ttl : -1 });
    return "OK";
  }

  public async del(key: string): Promise<number> {
    this.record("DEL", key);
    return this.entries.delete(key) ? 1 : 0;
  }

  public async zrange(
    key: string,
    start: number,
    stop: number,
    withScores?: string,
  ): Promise<Array<string>> {
    this.record("ZRANGE", key);
    const sorted: Array<[string, number]> = this.sortedIds(key).slice(
      start,
      stop === -1 ? undefined : stop + 1,
    );

    return withScores
      ? sorted.flatMap(([id, score]: [string, number]) => {
          return [id, String(score)];
        })
      : sorted.map(([id]: [string, number]) => {
          return id;
        });
  }

  public pipeline(): FakePipeline {
    return new FakePipeline(this);
  }
}

class FakePipeline {
  private readonly steps: Array<() => unknown> = [];

  public constructor(private readonly valkey: FakeValkey) {}

  public llen(key: string): this {
    this.steps.push(() => {
      this.valkey.record("LLEN", key);
      return this.valkey.llenNow(key);
    });
    return this;
  }

  public zcard(key: string): this {
    this.steps.push(() => {
      this.valkey.record("ZCARD", key);
      return this.valkey.zcardNow(key);
    });
    return this;
  }

  public lrange(key: string): this {
    this.steps.push(() => {
      this.valkey.record("LRANGE", key);
      return this.valkey.lrangeNow(key);
    });
    return this;
  }

  public zrange(key: string): this {
    this.steps.push(() => {
      this.valkey.record("ZRANGE", key);
      return this.valkey.sortedIds(key).map(([id]: [string, number]) => {
        return id;
      });
    });
    return this;
  }

  public exists(key: string): this {
    this.steps.push(() => {
      this.valkey.record("EXISTS", key);
      return this.valkey.entries.has(key) ? 1 : 0;
    });
    return this;
  }

  public dumpBuffer(key: string): this {
    this.steps.push(() => {
      this.valkey.record("DUMP", key);
      return this.valkey.dumpNow(key);
    });
    return this;
  }

  public pttl(key: string): this {
    this.steps.push(() => {
      this.valkey.record("PTTL", key);
      const entry: StoredEntry | undefined = this.valkey.entries.get(key);
      return entry ? entry.pttl : -2;
    });
    return this;
  }

  public async exec(): Promise<Array<[Error | null, unknown]>> {
    return this.steps.map((step: () => unknown): [Error | null, unknown] => {
      return [null, step()];
    });
  }
}

interface FakeJobSpec {
  id: string;
  name?: string | undefined;
  data?: Record<string, unknown> | undefined;
  opts?: JobsOptions | undefined;
  timestamp?: number | undefined;
  priority?: number | undefined;
  repeatJobKey?: string | undefined;
  locked?: boolean | undefined;
}

// A BullMQ queue on the cache Valkey, as far as the hand-over uses one.
class FakeSourceQueue implements QueueHandoverSourceQueue {
  public readonly jobs: Map<string, Job> = new Map();
  // What CLIENT LIST shows of the workers on this queue, as BullMQ parses it.
  public workers: Array<Record<string, string>> = [];
  // What CLIENT LIST throws instead, where it is refused.
  public workersError: Error | null = null;
  public readonly putBack: Array<{
    name: string;
    data: unknown;
    opts?: JobsOptions | undefined;
  }> = [];

  public constructor(
    private readonly valkey: FakeValkey,
    private readonly queueName: QueueName,
  ) {}

  public addJob(spec: FakeJobSpec, state: QueueHandoverState): Job {
    const job: Job = {
      id: spec.id,
      name: spec.name || "Process",
      data: spec.data || {},
      opts: { jobId: spec.id, ...(spec.opts || {}) },
      timestamp: spec.timestamp ?? NOW - 60_000,
      priority: spec.priority ?? 0,
      repeatJobKey: spec.repeatJobKey,
      remove: async (): Promise<void> => {
        operations.push(`source-queue:remove ${spec.id}`);

        if (spec.locked) {
          throw new Error(
            `Job ${spec.id} could not be removed because it is locked by another worker`,
          );
        }

        this.forget(spec.id);
      },
    } as unknown as Job;

    this.jobs.set(spec.id, job);

    // BullMQ pushes new jobs on the left: the oldest is at the right.
    if (state === "wait" || state === "paused" || state === "active") {
      this.valkey
        .list(getQueueStateKey(this.queueName, state))
        .unshift(spec.id);
    }

    return job;
  }

  public addWaiting(spec: FakeJobSpec): Job {
    return this.addJob(spec, "wait");
  }

  // A job a worker took: locked while that worker runs it, not once it died.
  public addActive(spec: FakeJobSpec): Job {
    return this.addJob(spec, "active");
  }

  public addDelayed(spec: FakeJobSpec, dueAtMs: number): Job {
    const job: Job = this.addJob(spec, "delayed");
    this.valkey
      .zset(getQueueStateKey(this.queueName, "delayed"))
      .set(spec.id, dueAtMs * DELAYED_SCORE_MULTIPLIER);
    return job;
  }

  public addPrioritized(spec: FakeJobSpec): Job {
    const job: Job = this.addJob(spec, "prioritized");
    this.valkey
      .zset(getQueueStateKey(this.queueName, "prioritized"))
      .set(spec.id, spec.priority || 1);
    return job;
  }

  // An id in the delayed set with no job of its own: a scheduler's next run.
  public addSchedulerPlaceholder(id: string, dueAtMs: number): void {
    this.valkey
      .zset(getQueueStateKey(this.queueName, "delayed"))
      .set(id, dueAtMs * DELAYED_SCORE_MULTIPLIER);
  }

  public forget(jobId: string): void {
    this.jobs.delete(jobId);

    for (const state of [
      "wait",
      "paused",
      "active",
    ] as Array<QueueHandoverState>) {
      const list: Array<string> = this.valkey.list(
        getQueueStateKey(this.queueName, state),
      );
      const index: number = list.indexOf(jobId);

      if (index >= 0) {
        list.splice(index, 1);
      }
    }

    for (const state of [
      "prioritized",
      "delayed",
    ] as Array<QueueHandoverState>) {
      this.valkey.zset(getQueueStateKey(this.queueName, state)).delete(jobId);
    }
  }

  public async getRanges(
    types: Array<JobType>,
    start: number = 0,
    end: number = -1,
  ): Promise<Array<string>> {
    const state: QueueHandoverState = types[0] as QueueHandoverState;
    operations.push(`source-queue:getRanges ${state}`);
    const key: string = getQueueStateKey(this.queueName, state);

    const ordered: Array<string> =
      state === "wait" || state === "paused" || state === "active"
        ? [...this.valkey.lrangeNow(key)].reverse()
        : this.valkey.sortedIds(key).map(([id]: [string, number]) => {
            return id;
          });

    return ordered.slice(start, end === -1 ? undefined : end + 1);
  }

  public async getJob(jobId: string): Promise<Job | undefined> {
    return this.jobs.get(jobId);
  }

  public async getWorkers(): Promise<Array<Record<string, string>>> {
    operations.push(`source-queue:getWorkers ${this.queueName}`);

    if (this.workersError) {
      throw this.workersError;
    }

    return this.workers;
  }

  public async add(
    name: string,
    data: unknown,
    opts?: JobsOptions | undefined,
  ): Promise<unknown> {
    this.putBack.push({ name, data, opts });
    return {};
  }
}

class FakeTargetQueue implements QueueHandoverTargetQueue {
  public readonly added: Array<{
    name: string;
    data: unknown;
    opts: JobsOptions;
  }> = [];
  public refuse: boolean = false;

  public async add(
    name: string,
    data: unknown,
    opts?: JobsOptions | undefined,
  ): Promise<unknown> {
    operations.push(`target-queue:add ${opts?.jobId}`);

    if (this.refuse) {
      throw new Error(
        "OOM command not allowed when used memory > 'maxmemory'.",
      );
    }

    this.added.push({ name, data, opts: opts || {} });
    return {};
  }
}

let cacheValkey: FakeValkey;
let queueValkey: FakeValkey;
let sourceQueues: Map<QueueName, FakeSourceQueue>;
let targetQueues: Map<QueueName, FakeTargetQueue>;

function sourceQueue(queueName: QueueName): FakeSourceQueue {
  let queue: FakeSourceQueue | undefined = sourceQueues.get(queueName);

  if (!queue) {
    queue = new FakeSourceQueue(cacheValkey, queueName);
    sourceQueues.set(queueName, queue);
  }

  return queue;
}

function targetQueue(queueName: QueueName): FakeTargetQueue {
  let queue: FakeTargetQueue | undefined = targetQueues.get(queueName);

  if (!queue) {
    queue = new FakeTargetQueue();
    targetQueues.set(queueName, queue);
  }

  return queue;
}

function environment(
  overrides: Partial<QueueHandoverEnvironment> = {},
): QueueHandoverEnvironment {
  return {
    isQueueValkeySeparate: (): boolean => {
      return true;
    },
    getSourceClient: (): ClientType | null => {
      return cacheValkey as unknown as ClientType;
    },
    getTargetClient: (): ClientType | null => {
      return queueValkey as unknown as ClientType;
    },
    getSourceQueue: (queueName: QueueName): QueueHandoverSourceQueue => {
      return sourceQueue(queueName);
    },
    getTargetQueue: (queueName: QueueName): QueueHandoverTargetQueue => {
      return targetQueue(queueName);
    },
    queueNames: [
      QueueName.Telemetry,
      QueueName.Worker,
      QueueName.MonitorIngest,
    ],
    sourceDb: 0,
    keyPrefixes: ["incoming-request:pending:", "telemetry:body:"],
    now: (): number => {
      return NOW;
    },
    ...overrides,
  };
}

function movedTotal(result: QueueHandoverPassResult): number {
  return Object.values(result.movedJobs).reduce(
    (total: number, count: number | undefined): number => {
      return total + (count || 0);
    },
    0,
  );
}

beforeEach(() => {
  operations = [];
  cacheValkey = new FakeValkey("cache");
  queueValkey = new FakeValkey("queue");
  sourceQueues = new Map();
  targetQueues = new Map();
});

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("QueueHandover - when there is nothing to hand over", () => {
  test("does nothing at all while the queues share the cache Valkey", async () => {
    const result: QueueHandoverPassResult = await QueueHandover.runPass(
      environment({
        isQueueValkeySeparate: (): boolean => {
          return false;
        },
      }),
    );

    expect(result.skippedBecause).toBe("not-separate");
    expect(cacheValkey.commands).toEqual([]);
    expect(queueValkey.commands).toEqual([]);
  });

  test("is not started while the queues share the cache Valkey", () => {
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(false);
    const registerHandler: jest.SpyInstance = jest.spyOn(
      GracefulShutdown,
      "registerHandler",
    );
    const setTimeoutSpy: jest.SpyInstance = jest.spyOn(global, "setTimeout");

    QueueHandover.start({ jobDataKeyPrefixes: ["telemetry:body:"] });

    expect(QueueHandover.isRunning()).toBe(false);
    expect(registerHandler).not.toHaveBeenCalled();
    expect(setTimeoutSpy).not.toHaveBeenCalled();
  });

  test("a pass with nothing to do costs a few commands: the queue sizes, in one round trip", async () => {
    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.skippedBecause).toBe("nothing-to-do");
    /*
     * Five sizes a queue - wait, paused, prioritized, delayed, active - and
     * not a key scanned, a job read, or the clients listed.
     */
    const sizesOfOneQueue: Array<string> = [
      "LLEN",
      "LLEN",
      "ZCARD",
      "ZCARD",
      "LLEN",
    ];
    expect(cacheValkey.commands).toEqual([
      ...sizesOfOneQueue,
      ...sizesOfOneQueue,
      ...sizesOfOneQueue,
    ]);
    expect(cacheValkey.commands).not.toContain("SCAN");
    expect(
      operations.some((operation: string) => {
        return operation.startsWith("source-queue:getWorkers");
      }),
    ).toBe(false);
    // The lock, taken and given back.
    expect(queueValkey.commands).toEqual(["SET", "EVAL"]);
    expect(queueValkey.entries.has(QUEUE_HANDOVER_LOCK_KEY)).toBe(false);
  });

  test("a queue holding only a job scheduler's runs has nothing to hand over, and its keys are not scanned", async () => {
    sourceQueue(QueueName.Worker).addSchedulerPlaceholder(
      "repeat:4b0a1f5e8c:1796299200000",
      NOW + 30_000,
    );
    cacheValkey.putString("telemetry:body:left-behind", "otlp", 60_000);

    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.skippedBecause).toBe("nothing-to-do");
    expect(cacheValkey.commands).not.toContain("SCAN");
    expect(cacheValkey.entries.has("telemetry:body:left-behind")).toBe(true);
    expect(targetQueue(QueueName.Worker).added).toEqual([]);
  });

  test("waits its turn while another process holds the lock", async () => {
    queueValkey.putString(QUEUE_HANDOVER_LOCK_KEY, "another-process", 30_000);
    sourceQueue(QueueName.Telemetry).addWaiting({ id: "metrics-1" });

    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.skippedBecause).toBe("locked");
    expect(cacheValkey.commands).toEqual([]);
    expect(targetQueue(QueueName.Telemetry).added).toEqual([]);
    // The other process's lock is left alone.
    expect(queueValkey.entries.has(QUEUE_HANDOVER_LOCK_KEY)).toBe(true);
  });

  test("waits for both Valkeys to be connected", async () => {
    const result: QueueHandoverPassResult = await QueueHandover.runPass(
      environment({
        getTargetClient: (): ClientType | null => {
          return null;
        },
      }),
    );

    expect(result.skippedBecause).toBe("not-connected");
    expect(cacheValkey.commands).toEqual([]);
  });
});

describe("QueueHandover - the data the jobs read", () => {
  test("is copied before any job is moved, with its expiry, and deleted from the cache Valkey", async () => {
    cacheValkey.putString("telemetry:body:a", "otlp-a", 3_600_000);
    cacheValkey.putString("incoming-request:pending:hash-1", "request");
    cacheValkey.putString("session:not-job-data", "stays");
    sourceQueue(QueueName.Telemetry).addWaiting({
      id: "metrics-1",
      data: { bodyKey: "telemetry:body:a" },
    });

    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.copiedKeys).toBe(2);
    expect(movedTotal(result)).toBe(1);

    // Every RESTORE came before the first job was added on the queue Valkey.
    const firstAdd: number = operations.indexOf("target-queue:add metrics-1");
    const lastRestore: number = operations.lastIndexOf(
      "queue:RESTORE telemetry:body:a",
    );
    expect(lastRestore).toBeGreaterThanOrEqual(0);
    expect(firstAdd).toBeGreaterThan(lastRestore);
    expect(
      operations.indexOf("queue:RESTORE incoming-request:pending:hash-1"),
    ).toBeLessThan(firstAdd);

    expect(queueValkey.entries.get("telemetry:body:a")).toEqual({
      stored: { type: "string", value: "otlp-a" },
      pttl: 3_600_000,
    });
    // A key with no expiry gets none.
    expect(
      queueValkey.entries.get("incoming-request:pending:hash-1")?.pttl,
    ).toBe(-1);

    expect(cacheValkey.entries.has("telemetry:body:a")).toBe(false);
    expect(cacheValkey.entries.has("incoming-request:pending:hash-1")).toBe(
      false,
    );
    // Only the job-bound prefixes are touched.
    expect(cacheValkey.entries.has("session:not-job-data")).toBe(true);
    expect(queueValkey.entries.has("session:not-job-data")).toBe(false);
  });

  test("a key the queue Valkey has already holds newer data: it is left on both, not even read", async () => {
    cacheValkey.putString("incoming-request:pending:hash-1", "older");
    queueValkey.putString("incoming-request:pending:hash-1", "newer");
    sourceQueue(QueueName.MonitorIngest).addWaiting({ id: "incoming-1" });

    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.keysAlreadyThere).toBe(1);
    expect(result.copiedKeys).toBe(0);
    expect(cacheValkey.commands).not.toContain("DUMP");
    expect(
      queueValkey.entries.get("incoming-request:pending:hash-1")?.stored,
    ).toEqual({ type: "string", value: "newer" });
    expect(cacheValkey.entries.has("incoming-request:pending:hash-1")).toBe(
      true,
    );
  });

  test("a key written on the queue Valkey between the check and the copy (BUSYKEY) is left on both", async () => {
    cacheValkey.putString("telemetry:body:raced", "older");
    sourceQueue(QueueName.Telemetry).addWaiting({ id: "metrics-1" });

    const restore: typeof queueValkey.restore =
      queueValkey.restore.bind(queueValkey);
    jest
      .spyOn(queueValkey, "restore")
      .mockImplementation(
        async (key: string, ttl: number, payload: Buffer): Promise<"OK"> => {
          queueValkey.putString(key, "newer");
          return await restore(key, ttl, payload);
        },
      );

    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.keysAlreadyThere).toBe(1);
    expect(result.keysNotCopied).toBe(0);
    expect(queueValkey.entries.get("telemetry:body:raced")?.stored).toEqual({
      type: "string",
      value: "newer",
    });
    expect(cacheValkey.entries.has("telemetry:body:raced")).toBe(true);
    // The job is moved all the same: its body is still read from the cache.
    expect(movedTotal(result)).toBe(1);
  });

  test("a key the queue Valkey refuses for a reason of its own stays on the cache Valkey, and the reason is said once", async () => {
    queueValkey.restoreError = new Error(
      "ERR DUMP payload version or checksum are wrong",
    );
    cacheValkey.putString("telemetry:body:a", "otlp-a", 60_000);
    cacheValkey.putString("telemetry:body:b", "otlp-b", 60_000);
    sourceQueue(QueueName.Telemetry).addWaiting({ id: "metrics-1" });

    const first: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(first.keysNotCopied).toBe(2);
    expect(first.copiedKeys).toBe(0);
    expect(cacheValkey.entries.has("telemetry:body:a")).toBe(true);
    expect(cacheValkey.entries.has("telemetry:body:b")).toBe(true);

    sourceQueue(QueueName.Telemetry).addWaiting({ id: "metrics-2" });
    await QueueHandover.runPass(environment());

    const refusals: Array<unknown> = jest
      .mocked(logger.error)
      .mock.calls.filter((call: Array<unknown>) => {
        return String(call[0]).includes("payload version or checksum");
      });
    expect(refusals).toHaveLength(1);
  });
});

describe("QueueHandover - the jobs", () => {
  test("a job keeps its id, name, data and options on the queue Valkey, and leaves the cache Valkey", async () => {
    sourceQueue(QueueName.MonitorIngest).addWaiting({
      id: "incoming-request-0a1b",
      name: "ProcessIncomingRequestIngest",
      data: { secretKey: "abc", traceparent: "00-1-2-01" },
      opts: {
        attempts: 3,
        backoff: { type: "exponential", delay: 5000 },
        removeOnComplete: true,
        removeOnFail: true,
        deduplication: { id: "incoming-request-hash", keepLastIfActive: true },
        // Added with a delay it has waited out already.
        delay: 30_000,
      },
    });

    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.movedJobs[QueueName.MonitorIngest]).toBe(1);
    expect(targetQueue(QueueName.MonitorIngest).added).toEqual([
      {
        name: "ProcessIncomingRequestIngest",
        data: { secretKey: "abc", traceparent: "00-1-2-01" },
        opts: {
          jobId: "incoming-request-0a1b",
          attempts: 3,
          backoff: { type: "exponential", delay: 5000 },
          removeOnComplete: true,
          removeOnFail: true,
          deduplication: {
            id: "incoming-request-hash",
            keepLastIfActive: true,
          },
        },
      },
    ]);
    expect(sourceQueue(QueueName.MonitorIngest).jobs.size).toBe(0);
  });

  test("it is removed from the cache Valkey before it is added to the queue Valkey", async () => {
    sourceQueue(QueueName.Telemetry).addWaiting({ id: "metrics-1" });

    await QueueHandover.runPass(environment());

    expect(operations.indexOf("source-queue:remove metrics-1")).toBeLessThan(
      operations.indexOf("target-queue:add metrics-1"),
    );
  });

  test("a job an old pod holds the lock of is left to it", async () => {
    sourceQueue(QueueName.Telemetry).addWaiting({
      id: "metrics-running",
      locked: true,
    });
    sourceQueue(QueueName.Telemetry).addWaiting({ id: "metrics-waiting" });

    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.jobsLeftToOldPods).toBe(1);
    expect(
      targetQueue(QueueName.Telemetry).added.map(
        (added: { opts: JobsOptions }) => {
          return added.opts.jobId;
        },
      ),
    ).toEqual(["metrics-waiting"]);
    expect(sourceQueue(QueueName.Telemetry).jobs.has("metrics-running")).toBe(
      true,
    );
  });

  test("the runs of a job scheduler or a repeatable job are not moved: the queue Valkey's schedulers make their own", async () => {
    const queue: FakeSourceQueue = sourceQueue(QueueName.Worker);
    queue.addSchedulerPlaceholder("repeat:9f2c:1796299200000", NOW + 10_000);
    // A scheduler's run an old pod's worker promoted, and had not taken yet.
    cacheValkey
      .list(getQueueStateKey(QueueName.Worker, "wait"))
      .unshift("repeat:9f2c:1796299140000");
    queue.addWaiting({ id: "cron-run", repeatJobKey: "9f2c" });
    queue.addWaiting({
      id: "legacy-repeat",
      opts: { repeat: { pattern: "* * * * *" } },
    });
    queue.addWaiting({ id: "one-off" });

    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.schedulerJobsSkipped).toBe(3);
    expect(
      targetQueue(QueueName.Worker).added.map(
        (added: { opts: JobsOptions }) => {
          return added.opts.jobId;
        },
      ),
    ).toEqual(["one-off"]);
    // Nothing removed but the one-off job.
    expect(operations).not.toContain("source-queue:remove cron-run");
    expect(operations).not.toContain("source-queue:remove legacy-repeat");
    expect(
      cacheValkey.zcardNow(getQueueStateKey(QueueName.Worker, "delayed")),
    ).toBe(1);
  });

  test("a delayed job keeps the delay it had left; one already due runs at once", async () => {
    const queue: FakeSourceQueue = sourceQueue(QueueName.Worker);
    // Due in 45 seconds, by its score: a retry's backoff, say.
    queue.addDelayed(
      { id: "follow-up-later", timestamp: NOW - 3_600_000, opts: { delay: 0 } },
      NOW + 45_000,
    );
    queue.addDelayed({ id: "follow-up-due" }, NOW - 1_000);

    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.movedJobs[QueueName.Worker]).toBe(2);

    const added: Array<{ opts: JobsOptions }> = targetQueue(
      QueueName.Worker,
    ).added;
    expect(
      added.find((entry: { opts: JobsOptions }) => {
        return entry.opts.jobId === "follow-up-later";
      })?.opts.delay,
    ).toBe(45_000);
    expect(
      added.find((entry: { opts: JobsOptions }) => {
        return entry.opts.jobId === "follow-up-due";
      })?.opts.delay,
    ).toBeUndefined();
  });

  test("a prioritized job keeps its priority", async () => {
    sourceQueue(QueueName.Telemetry).addPrioritized({
      id: "logs-bulk",
      priority: 10,
      opts: { priority: 10 },
    });

    await QueueHandover.runPass(environment());

    expect(targetQueue(QueueName.Telemetry).added[0]?.opts).toEqual({
      jobId: "logs-bulk",
      priority: 10,
    });
  });

  test("a job the queue Valkey refuses goes back to the cache Valkey for the next pass", async () => {
    targetQueue(QueueName.Telemetry).refuse = true;
    sourceQueue(QueueName.Telemetry).addWaiting({
      id: "metrics-1",
      data: { bodyKey: "telemetry:body:a" },
    });

    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.jobsPutBack).toBe(1);
    expect(result.jobsLost).toBe(0);
    expect(sourceQueue(QueueName.Telemetry).putBack).toEqual([
      {
        name: "Process",
        data: { bodyKey: "telemetry:body:a" },
        opts: { jobId: "metrics-1" },
      },
    ]);
  });

  test(`moves at most ${MAX_JOBS_PER_QUEUE_PER_PASS} jobs of a queue a pass, and says more is left`, async () => {
    const queue: FakeSourceQueue = sourceQueue(QueueName.Telemetry);

    for (
      let index: number = 0;
      index < MAX_JOBS_PER_QUEUE_PER_PASS + 5;
      index++
    ) {
      queue.addWaiting({ id: `metrics-${index}` });
    }

    const first: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(first.movedJobs[QueueName.Telemetry]).toBe(
      MAX_JOBS_PER_QUEUE_PER_PASS,
    );
    expect(first.hitBound).toBe(true);
    // Oldest first.
    expect(targetQueue(QueueName.Telemetry).added[0]?.opts.jobId).toBe(
      "metrics-0",
    );

    const second: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(second.movedJobs[QueueName.Telemetry]).toBe(5);
    expect(second.hitBound).toBe(false);
    expect(queue.jobs.size).toBe(0);
  });
});

describe("QueueHandover - the options a moved job is added with", () => {
  function job(spec: Partial<Job> & { opts?: JobsOptions }): Job {
    return {
      id: "job-1",
      name: "Process",
      data: {},
      timestamp: NOW - 10_000,
      priority: 0,
      ...spec,
      opts: spec.opts || {},
    } as unknown as Job;
  }

  test("an id BullMQ made is not carried: BullMQ would refuse it as a custom id", () => {
    expect(
      buildMovedJobOptions({
        job: job({ id: "1234" }),
        state: "wait",
        nowMs: NOW,
      }).jobId,
    ).toBeUndefined();
  });

  test("an older BullMQ's debounce is carried as deduplication", () => {
    expect(
      buildMovedJobOptions({
        job: job({
          opts: { debounce: { id: "d-1" } } as unknown as JobsOptions,
        }),
        state: "wait",
        nowMs: NOW,
      }).deduplication,
    ).toEqual({ id: "d-1" });
  });

  test("a delayed job with no score is due at its timestamp plus its delay", () => {
    expect(
      buildMovedJobOptions({
        job: job({ timestamp: NOW - 10_000, opts: { delay: 25_000 } }),
        state: "delayed",
        nowMs: NOW,
      }).delay,
    ).toBe(15_000);
  });

  test("ids of a scheduler's runs and old markers are not jobs to move", () => {
    expect(isMovableJobId("repeat:abc:1796299200000")).toBe(false);
    expect(isMovableJobId("0:1796299200000")).toBe(false);
    expect(
      isMovableJobId("metrics-863451e2-ca8c-4511-9e8b-322596eea195-1"),
    ).toBe(true);
  });
});

describe("QueueHandover - start and stop", () => {
  test("runs at start, on a timer that keeps no process alive, and stops on shutdown", async () => {
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(true);
    const registerHandler: jest.SpyInstance = jest
      .spyOn(GracefulShutdown, "registerHandler")
      .mockImplementation(() => {
        return undefined;
      });

    const unref: jest.Mock = jest.fn();
    const timer: ReturnType<typeof setTimeout> = {
      unref: unref,
    } as unknown as ReturnType<typeof setTimeout>;
    const setTimeoutSpy: jest.SpyInstance = jest
      .spyOn(global, "setTimeout")
      .mockImplementation((() => {
        return timer;
      }) as unknown as typeof setTimeout);
    const clearTimeoutSpy: jest.SpyInstance = jest
      .spyOn(global, "clearTimeout")
      .mockImplementation(() => {
        return undefined;
      });

    QueueHandover.start({ jobDataKeyPrefixes: ["telemetry:body:"] });

    expect(QueueHandover.isRunning()).toBe(true);
    expect(registerHandler).toHaveBeenCalledWith(
      "QueueHandover",
      ShutdownPriority.Workers,
      expect.any(Function),
    );
    // The first pass at once.
    expect(setTimeoutSpy).toHaveBeenCalledWith(expect.any(Function), 0);
    expect(unref).toHaveBeenCalled();

    // A second start does not start a second timer.
    QueueHandover.start({ jobDataKeyPrefixes: ["telemetry:body:"] });
    expect(setTimeoutSpy).toHaveBeenCalledTimes(1);

    const onShutdown: () => Promise<void> | void = registerHandler.mock
      .calls[0]![2] as () => Promise<void> | void;
    await onShutdown();

    expect(clearTimeoutSpy).toHaveBeenCalledWith(timer);
    expect(QueueHandover.isRunning()).toBe(false);
  });
});

describe("QueueHandover - the order a pass looks at the states in", () => {
  test("wait, paused, prioritized, delayed, active", async () => {
    const queue: FakeSourceQueue = sourceQueue(QueueName.Telemetry);
    queue.addDelayed({ id: "d" }, NOW + 1_000);
    queue.addPrioritized({ id: "p", priority: 2, opts: { priority: 2 } });
    queue.addJob({ id: "z" }, "paused");
    queue.addWaiting({ id: "w" });
    queue.addActive({ id: "a" });

    await QueueHandover.runPass(environment());

    expect(
      targetQueue(QueueName.Telemetry).added.map(
        (added: { opts: JobsOptions }) => {
          return added.opts.jobId;
        },
      ),
    ).toEqual(["w", "z", "p", "d", "a"]);
  });
});

const HOUR_IN_MS: number = 60 * 60 * 1000;

/*
 * A worker as BullMQ's getWorkers gives it: CLIENT LIST's fields for the
 * connection BullMQ named after the queue, with "name" made the queue's.
 */
function workerOn(
  queueName: QueueName,
  db: string = "0",
): Record<string, string> {
  return {
    id: "7",
    addr: "10.0.0.7:51234",
    db: db,
    cmd: "bzpopmin",
    name: queueName,
    rawname: `bull:${Buffer.from(queueName).toString("base64")}`,
  };
}

function logged(
  level: "info" | "warn",
  containing: string,
): Array<Array<unknown>> {
  return jest
    .mocked(logger[level])
    .mock.calls.filter((call: Array<unknown>) => {
      return String(call[0]).includes(containing);
    });
}

function at(nowMs: number): Partial<QueueHandoverEnvironment> {
  return {
    now: (): number => {
      return nowMs;
    },
  };
}

describe("QueueHandover - while old pods' workers still take jobs from the cache Valkey", () => {
  test("nothing is handed over, not even the data their jobs read", async () => {
    cacheValkey.putString("telemetry:body:a", "otlp-a", 60_000);
    sourceQueue(QueueName.Telemetry).addWaiting({
      id: "metrics-1",
      data: { bodyKey: "telemetry:body:a" },
    });
    sourceQueue(QueueName.Worker).workers = [workerOn(QueueName.Worker)];

    const result: QueueHandoverPassResult = await QueueHandover.runPass(
      environment(at(NOW + HOUR_IN_MS)),
    );

    expect(result.skippedBecause).toBe("old-workers");
    expect(result.oldWorkersOn).toBe(QueueName.Worker);
    expect(cacheValkey.commands).not.toContain("SCAN");
    expect(cacheValkey.commands).not.toContain("DUMP");
    expect(queueValkey.commands).not.toContain("RESTORE");
    expect(
      operations.some((operation: string) => {
        return operation.startsWith("source-queue:remove");
      }),
    ).toBe(false);
    expect(targetQueue(QueueName.Telemetry).added).toEqual([]);
    expect(cacheValkey.entries.has("telemetry:body:a")).toBe(true);
    expect(sourceQueue(QueueName.Telemetry).jobs.has("metrics-1")).toBe(true);
    // The lock is given back.
    expect(queueValkey.entries.has(QUEUE_HANDOVER_LOCK_KEY)).toBe(false);
  });

  test("says so at most every few minutes", async () => {
    sourceQueue(QueueName.Telemetry).addWaiting({ id: "metrics-1" });
    sourceQueue(QueueName.Telemetry).workers = [workerOn(QueueName.Telemetry)];

    await QueueHandover.runPass(environment(at(NOW + 2 * HOUR_IN_MS)));
    await QueueHandover.runPass(environment(at(NOW + 2 * HOUR_IN_MS + 60_000)));

    expect(logged("info", "still takes jobs")).toHaveLength(1);

    await QueueHandover.runPass(
      environment(at(NOW + 2 * HOUR_IN_MS + 6 * 60_000)),
    );

    expect(logged("info", "still takes jobs")).toHaveLength(2);
  });

  test("everything is handed over once they are gone", async () => {
    cacheValkey.putString("telemetry:body:a", "otlp-a", 60_000);
    const queue: FakeSourceQueue = sourceQueue(QueueName.Telemetry);
    queue.addWaiting({
      id: "metrics-1",
      data: { bodyKey: "telemetry:body:a" },
    });
    queue.workers = [workerOn(QueueName.Telemetry)];

    const blocked: QueueHandoverPassResult = await QueueHandover.runPass(
      environment(at(NOW + 3 * HOUR_IN_MS)),
    );
    expect(blocked.skippedBecause).toBe("old-workers");

    // The old pod stopped: its worker's connection is gone.
    queue.workers = [];

    const result: QueueHandoverPassResult = await QueueHandover.runPass(
      environment(at(NOW + 3 * HOUR_IN_MS + 60_000)),
    );

    expect(result.skippedBecause).toBeUndefined();
    expect(result.copiedKeys).toBe(1);
    expect(result.movedJobs[QueueName.Telemetry]).toBe(1);
    expect(queueValkey.entries.has("telemetry:body:a")).toBe(true);
    expect(cacheValkey.entries.has("telemetry:body:a")).toBe(false);
  });

  test("a worker on another database of the same server is the queue Valkey's, a new pod's: it holds nothing up", async () => {
    sourceQueue(QueueName.Telemetry).addWaiting({ id: "metrics-1" });
    sourceQueue(QueueName.Telemetry).workers = [
      workerOn(QueueName.Telemetry, "15"),
    ];

    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.skippedBecause).toBeUndefined();
    expect(result.movedJobs[QueueName.Telemetry]).toBe(1);
  });

  test("a pass with nothing to do never lists the clients", async () => {
    sourceQueue(QueueName.Telemetry).workers = [workerOn(QueueName.Telemetry)];

    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.skippedBecause).toBe("nothing-to-do");
    expect(
      operations.some((operation: string) => {
        return operation.startsWith("source-queue:getWorkers");
      }),
    ).toBe(false);
  });
});

describe("QueueHandover - where the cache Valkey refuses CLIENT LIST", () => {
  test("it hands over what waits as before, leaves running jobs alone, and says once that it cannot tell", async () => {
    const queue: FakeSourceQueue = sourceQueue(QueueName.Telemetry);
    queue.workersError = new Error(
      "NOPERM User default has no permissions to run the 'client|list' command",
    );
    queue.addWaiting({ id: "metrics-1" });
    // Taken by a worker whose lock is gone: left alone, as it cannot be told whether that worker runs.
    queue.addActive({ id: "metrics-running" });

    const first: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(first.oldWorkersUnknown).toBe(true);
    expect(first.skippedBecause).toBeUndefined();
    expect(
      targetQueue(QueueName.Telemetry).added.map(
        (added: { opts: JobsOptions }) => {
          return added.opts.jobId;
        },
      ),
    ).toEqual(["metrics-1"]);
    expect(queue.jobs.has("metrics-running")).toBe(true);
    expect(operations).not.toContain("source-queue:remove metrics-running");

    queue.addWaiting({ id: "metrics-2" });
    await QueueHandover.runPass(environment());

    expect(targetQueue(QueueName.Telemetry).added).toHaveLength(2);
    expect(logged("warn", "would not list its clients")).toHaveLength(1);
  });

  test("BullMQ's made-up answer where CLIENT LIST is not a command counts as cannot tell", async () => {
    const queue: FakeSourceQueue = sourceQueue(QueueName.Telemetry);
    queue.workers = [{ name: "GCP does not support client list" }];
    queue.addWaiting({ id: "metrics-1" });
    queue.addActive({ id: "metrics-running" });

    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.oldWorkersUnknown).toBe(true);
    expect(result.movedJobs[QueueName.Telemetry]).toBe(1);
    expect(queue.jobs.has("metrics-running")).toBe(true);
  });

  test("with only running jobs left, there is nothing to do", async () => {
    const queue: FakeSourceQueue = sourceQueue(QueueName.Telemetry);
    queue.workersError = new Error("NOPERM");
    queue.addActive({ id: "metrics-running" });

    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.skippedBecause).toBe("nothing-to-do");
    expect(result.oldWorkersUnknown).toBe(true);
    expect(queue.jobs.has("metrics-running")).toBe(true);
  });
});

describe("QueueHandover - the active jobs a stopped old pod left behind", () => {
  test("one whose lock is gone is moved; one whose lock is still held is left until it runs out", async () => {
    const queue: FakeSourceQueue = sourceQueue(QueueName.MonitorIngest);
    queue.addActive({
      id: "incoming-stalled",
      opts: { attempts: 3, backoff: { type: "exponential", delay: 5000 } },
    });
    queue.addActive({ id: "incoming-held", locked: true });

    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.movedJobs[QueueName.MonitorIngest]).toBe(1);
    expect(result.jobsLeftToOldPods).toBe(1);
    expect(targetQueue(QueueName.MonitorIngest).added).toEqual([
      {
        name: "Process",
        data: {},
        opts: {
          jobId: "incoming-stalled",
          attempts: 3,
          backoff: { type: "exponential", delay: 5000 },
        },
      },
    ]);
    expect(queue.jobs.has("incoming-stalled")).toBe(false);
    expect(queue.jobs.has("incoming-held")).toBe(true);
  });

  test("a scheduler's run left active is not moved", async () => {
    const queue: FakeSourceQueue = sourceQueue(QueueName.Worker);
    cacheValkey
      .list(getQueueStateKey(QueueName.Worker, "active"))
      .unshift("repeat:9f2c:1796299140000");

    const result: QueueHandoverPassResult =
      await QueueHandover.runPass(environment());

    expect(result.skippedBecause).toBe("nothing-to-do");
    expect(queue.jobs.size).toBe(0);
    expect(targetQueue(QueueName.Worker).added).toEqual([]);
  });
});
