/**
 * @jest-environment-options {"customExportConditions": ["node", "require", "default"]}
 */
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Job, Worker } from "bullmq";
import net from "net";

/*
 * WHILE THE QUEUE VALKEY IS AWAY, A JOB ADDED OUTSIDE A QUEUE JOB IS REFUSED
 * AT ONCE, AND NOTHING OF IT RUNS ONCE VALKEY IS BACK (#12923), against a
 * real Valkey, real BullMQ and a real worker.
 *
 * Every add went through BullMQ's shared client, which holds a command while
 * Valkey is away and sends it once it is back. A request that queued a job -
 * an OTLP export, a probe's results - was held open for the whole outage,
 * its client sent it again, and every held add ran when Valkey came back: a
 * batch stored once for each time it was sent. Now such an add goes through
 * the fail-fast client and is refused within 2 seconds with a 503 that says
 * when to send it again. A job added inside a queue job, and a schedule,
 * still wait for Valkey, and the worker takes jobs again once it is back.
 *
 * Valkey goes away here as it does when it is stopped: a proxy in front of
 * it closes every connection and refuses new ones, then lets them through
 * again.
 *
 * It needs Valkey: CI's test-setup.sh starts one, and `npm test` exports its
 * settings from config.env. Locally:
 *
 *   docker run -d --rm -p 16918:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16918 \
 *     npx jest Tests/Server/Infrastructure/QueueUnavailableValkey.test.ts
 *
 * The jest config maps "bullmq" to a stand-in, so this suite hands Queue the
 * real one, as QueueDeduplicatedAddsValkey.test.ts does.
 */

jest.mock("bullmq", () => {
  return jest.requireActual("bullmq/dist/cjs/index.js");
});

jest.mock("../../../Server/Utils/Logger");

jest.mock("../../../Server/Infrastructure/Queue", () => {
  const actual: Record<string, unknown> & {
    QueueName: Record<string, string>;
  } = jest.requireActual("../../../Server/Infrastructure/Queue") as Record<
    string,
    unknown
  > & { QueueName: Record<string, string> };
  actual.QueueName["Worker"] =
    `QueueUnavailableTest-${process.pid}-${Date.now()}`;
  return { ...actual, __esModule: true };
});

type QueueModule = typeof import("../../../Server/Infrastructure/Queue");
type RedisModule = typeof import("../../../Server/Infrastructure/Redis");
type QueueUnavailableModule =
  typeof import("../../../Server/Infrastructure/QueueUnavailable");
type QueueJobConnectionsModule =
  typeof import("../../../Server/Infrastructure/Postgres/QueueJobConnections");
type BullQueue = ReturnType<QueueModule["default"]["getQueue"]>;
type ClientType = NonNullable<ReturnType<RedisModule["default"]["getClient"]>>;

jest.setTimeout(120_000);

/*
 * Stands between the app and Valkey. down() is Valkey stopping: every
 * connection closes, and a new one is refused. up() lets them through again.
 */
class ValkeyProxy {
  public port: number = 0;
  private server: net.Server | null = null;
  private sockets: Set<net.Socket> = new Set<net.Socket>();
  private target: { host: string; port: number };

  public constructor(target: { host: string; port: number }) {
    this.target = target;
  }

  public async up(): Promise<void> {
    if (this.server) {
      return;
    }

    const server: net.Server = net.createServer((client: net.Socket) => {
      const upstream: net.Socket = net.connect(
        this.target.port,
        this.target.host,
      );
      const close: () => void = (): void => {
        client.destroy();
        upstream.destroy();
        this.sockets.delete(client);
        this.sockets.delete(upstream);
      };

      this.sockets.add(client);
      this.sockets.add(upstream);
      client.on("error", close);
      upstream.on("error", close);
      client.on("close", close);
      upstream.on("close", close);
      client.pipe(upstream);
      upstream.pipe(client);
    });

    await new Promise<void>((resolve: () => void) => {
      server.listen(this.port, "127.0.0.1", resolve);
    });

    this.port = (server.address() as net.AddressInfo).port;
    this.server = server;
  }

  public async down(): Promise<void> {
    const server: net.Server | null = this.server;
    this.server = null;

    if (!server) {
      return;
    }

    const closed: Promise<void> = new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
    });

    for (const socket of this.sockets) {
      socket.destroy();
    }

    this.sockets.clear();

    await closed;
  }
}

const proxy: ValkeyProxy = new ValkeyProxy({
  host: process.env["VALKEY_HOST"] || process.env["REDIS_HOST"] || "localhost",
  port: Number(process.env["VALKEY_PORT"] || process.env["REDIS_PORT"] || 6379),
});

let Queue: QueueModule["default"];
let QueueName: QueueModule["QueueName"];
let Redis: RedisModule["default"];
let QueueUnavailable: QueueUnavailableModule["default"];
let QueueUnavailableException: QueueUnavailableModule["QueueUnavailableException"];
let QueueJobConnections: QueueJobConnectionsModule["default"];

let worker: Worker | null = null;
// How many times the worker ran each job, by id.
const runs: Map<string, number> = new Map<string, number>();

function queue(): BullQueue {
  return Queue.getQueue(QueueName.Worker);
}

function sleep(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

async function waitUntil(
  what: string,
  isDone: () => boolean | Promise<boolean>,
): Promise<void> {
  const deadline: number = Date.now() + 30_000;

  while (!(await isDone())) {
    if (Date.now() > deadline) {
      throw new Error(`Timed out waiting until ${what}`);
    }

    await sleep(50);
  }
}

// A one-off job, as a request adds one: its id says what it stands for.
function addMarker(id: string): Promise<Job> {
  return Queue.addJob(QueueName.Worker, id, "Marker", { marker: id });
}

function failFastClient(): ClientType {
  return Redis.getBullMqFailFastClient()!;
}

// What ioredis holds for later: commands waiting to be sent, and sent ones not answered.
function heldCommands(client: ClientType): number {
  const internals: {
    offlineQueue: { length: number };
    commandQueue: { length: number };
  } = client as unknown as {
    offlineQueue: { length: number };
    commandQueue: { length: number };
  };

  return internals.offlineQueue.length + internals.commandQueue.length;
}

describe("a job added while the queue Valkey is away, against a real Valkey", () => {
  beforeAll(async () => {
    await proxy.up();

    // The app reaches Valkey through the proxy.
    process.env["VALKEY_HOST"] = "127.0.0.1";
    process.env["VALKEY_PORT"] = String(proxy.port);
    delete process.env["REDIS_HOST"];
    delete process.env["REDIS_PORT"];

    const queueModule: QueueModule = await import(
      "../../../Server/Infrastructure/Queue"
    );
    Queue = queueModule.default;
    QueueName = queueModule.QueueName;
    Redis = (await import("../../../Server/Infrastructure/Redis")).default;
    const queueUnavailableModule: QueueUnavailableModule = await import(
      "../../../Server/Infrastructure/QueueUnavailable"
    );
    QueueUnavailable = queueUnavailableModule.default;
    QueueUnavailableException =
      queueUnavailableModule.QueueUnavailableException;
    QueueJobConnections = (
      await import(
        "../../../Server/Infrastructure/Postgres/QueueJobConnections"
      )
    ).default;

    await Redis.connect();
    await queue().obliterate({ force: true });

    // Each of its connection's errors while Valkey is away, said elsewhere.
    queue().on("error", () => {
      return undefined;
    });

    // A worker on the shared connection, as QueueWorker builds one.
    worker = new Worker(
      QueueName.Worker,
      async (job: Job): Promise<void> => {
        runs.set(job.id!, (runs.get(job.id!) || 0) + 1);
      },
      { connection: Redis.getBullMQConnection() as ClientType },
    );
    worker.on("error", () => {
      // Its connection drops with Valkey's: it says so, and reconnects.
    });
  });

  afterAll(async () => {
    // Open connections would keep the Jest worker from exiting.
    await proxy.up();
    /*
     * At once, as every job has run by now. The worker's blocking connection
     * may still be reconnecting after the second outage, and close() waits
     * for its blocking read, which nothing answers then: beside the other
     * Valkey suites, as CI runs them, it waited past the hook's timeout.
     */
    await worker?.close(true);
    await queue().obliterate({ force: true });
    await queue().close();
    await Redis.disconnect();
    await proxy.down();
    QueueUnavailable.reset();
  });

  test("is refused within 3 seconds, holds nothing for later, and is never added once Valkey is back", async () => {
    await addMarker("before");
    expect(failFastClient().status).toBe("ready");

    await proxy.down();
    await waitUntil("the fail-fast client sees Valkey go", () => {
      return failFastClient().status !== "ready";
    });

    // The first add after Valkey went waits at most 2 seconds for it.
    const firstStartedAt: number = Date.now();
    await expect(addMarker("refused-first")).rejects.toBeInstanceOf(
      QueueUnavailableException,
    );
    expect(Date.now() - firstStartedAt).toBeLessThan(3_000);

    // Many more, at once: each refused at once, and none held for later.
    const manyStartedAt: number = Date.now();
    const outcomes: Array<unknown> = await Promise.all(
      Array.from({ length: 200 }, (_value: unknown, index: number) => {
        return addMarker(`refused-${index}`).then(
          () => {
            return "added";
          },
          (error: unknown) => {
            return error;
          },
        );
      }),
    );
    expect(Date.now() - manyStartedAt).toBeLessThan(3_000);

    for (const outcome of outcomes) {
      expect(outcome).toBeInstanceOf(QueueUnavailableException);
    }

    expect(heldCommands(failFastClient())).toBe(0);

    // A job added inside a queue job waits for Valkey, as before.
    let isInJobAddDone: boolean = false;
    const inJobAdd: Promise<Job> = QueueJobConnections.runAsQueueJob(
      QueueName.Worker,
      () => {
        return addMarker("in-job");
      },
    ).then((job: Job) => {
      isInJobAddDone = true;
      return job;
    });

    await sleep(1_000);
    expect(isInJobAddDone).toBe(false);

    await proxy.up();
    await inJobAdd;

    // Jobs added outside a queue job are queued again once the client is back.
    await waitUntil(
      "an add outside a queue job goes through again",
      async () => {
        try {
          await addMarker("after");
          return true;
        } catch (error) {
          if (error instanceof QueueUnavailableException) {
            return false;
          }

          throw error;
        }
      },
    );

    // The worker is back too, and runs each job that was added, once.
    await waitUntil("the worker ran every job that was added", () => {
      return runs.has("before") && runs.has("in-job") && runs.has("after");
    });

    // Anything held for later would have run by now.
    await sleep(2_000);

    expect(Object.fromEntries(runs)).toEqual({
      before: 1,
      "in-job": 1,
      after: 1,
    });

    const stored: Array<string> = (
      await queue().getJobs([
        "waiting",
        "delayed",
        "active",
        "completed",
        "failed",
      ])
    )
      .map((job: Job) => {
        return job.id!;
      })
      .sort();

    expect(stored).toEqual(["after", "before", "in-job"]);
  });

  test("a schedule added while Valkey is away is in place once it is back, as before", async () => {
    await proxy.down();
    await waitUntil("the shared client sees Valkey go", () => {
      return Redis.getBullMqClient()!.status !== "ready";
    });

    let isScheduled: boolean = false;
    const scheduling: Promise<void> = Queue.addJob(
      QueueName.Worker,
      "schedule-while-away",
      "ScheduledWhileAway",
      {},
      { scheduleAt: "*/5 * * * *" },
    ).then(() => {
      isScheduled = true;
    });

    await sleep(1_000);
    expect(isScheduled).toBe(false);

    await proxy.up();
    await scheduling;

    const names: Array<string> = (await queue().getRepeatableJobs()).map(
      (repeatable: { name: string }) => {
        return repeatable.name;
      },
    );

    expect(names).toContain("ScheduledWhileAway");
  });
});
