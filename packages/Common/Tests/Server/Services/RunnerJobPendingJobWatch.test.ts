import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import FakePendingJobValkey from "../TestingUtils/Redis/FakePendingJobValkey";
import RunnerJob from "../../../Models/DatabaseModels/RunnerJob";
import ObjectID from "../../../Types/ObjectID";
import GracefulShutdown, {
  ShutdownCallback,
  ShutdownPriority,
} from "../../../Server/Utils/GracefulShutdown";
import {
  PENDING_JOB_RECHECK_WITHOUT_PUBSUB_MS,
  PendingJobHintScope,
  PendingJobWatch,
  RUNNER_JOB_PENDING_CHANNEL,
  Service as RunnerJobServiceClass,
} from "../../../Server/Services/RunnerJobService";

/*
 * A CLAIM THAT WAITS FOR WORK (#12448): RunnerJobService.watchPendingJobs.
 *
 * An AI agent's claim waits at the server until a job becomes pending for
 * it. The wake-up is the Pub/Sub message every enqueue already sends
 * through notifyPendingJobHint (RUNNER_JOB_PENDING_CHANNEL), so it reaches
 * the claim on whichever server holds it; RunnerJobPendingJobWatchValkey
 * runs the same over a real Valkey, with two servers.
 *
 * Valkey here is an in-memory stand-in (FakePendingJobValkey): a
 * duplicate() connection that subscribes, and publish() delivering to it.
 */

const AGENT: PendingJobHintScope = {
  kind: "resource-agent",
  agentId: ObjectID.generate().toString(),
};

const OTHER_AGENT: PendingJobHintScope = {
  kind: "resource-agent",
  agentId: ObjectID.generate().toString(),
};

const SAME_ID_OTHER_KIND: PendingJobHintScope = {
  kind: "k8s-agent",
  agentId: AGENT.agentId,
};

async function timed<T>(
  work: Promise<T>,
): Promise<{ value: T; elapsedMs: number }> {
  const startedAt: number = Date.now();
  const value: T = await work;
  return { value, elapsedMs: Date.now() - startedAt };
}

function later(ms: number, work: () => unknown): void {
  setTimeout((): void => {
    void work();
  }, ms);
}

describe("RunnerJobService.watchPendingJobs: a claim waiting for work", () => {
  let valkey: FakePendingJobValkey;
  const watches: Array<PendingJobWatch> = [];

  async function watch(
    scope: PendingJobHintScope = AGENT,
  ): Promise<PendingJobWatch> {
    const created: PendingJobWatch =
      await RunnerJobServiceClass.watchPendingJobs(scope);
    watches.push(created);
    return created;
  }

  beforeEach(() => {
    valkey = new FakePendingJobValkey();
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(Redis, "getClient")
      .mockReturnValue(valkey as unknown as ClientType);
  });

  afterEach(async () => {
    for (const created of watches.splice(0)) {
      created.close();
    }
    RunnerJobServiceClass.resetPendingJobWatchesForTests();
    await RunnerJobServiceClass.disconnectTerminalSubscriber();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test("a job enqueued for the agent wakes its waiting claim at once", async () => {
    const waiting: PendingJobWatch = await watch();

    later(50, (): Promise<void> => {
      return RunnerJobServiceClass.notifyPendingJobHint(AGENT);
    });

    const { value, elapsedMs } = await timed(waiting.wait(25_000));

    expect(value).toBe(true);
    expect(elapsedMs).toBeLessThan(1_000);
  });

  test("an enqueue wakes the claim through the subscriber, by the scope's name on the pending channel", async () => {
    const waiting: PendingJobWatch = await watch();
    const woken: Promise<boolean> = waiting.wait(25_000);

    await RunnerJobServiceClass.notifyPendingJobHint(AGENT);

    expect(valkey.published).toEqual([
      {
        channel: RUNNER_JOB_PENDING_CHANNEL,
        message: `resource-agent:${AGENT.agentId}`,
      },
    ]);
    // One subscriber connection, on both channels, for every claim.
    expect(valkey.subscribers).toHaveLength(1);
    expect(
      valkey.subscribers[0]!.channels.has(RUNNER_JOB_PENDING_CHANNEL),
    ).toBe(true);
    expect(await woken).toBe(true);
  });

  test("the idle hint is gone before the wake-up: the woken claim reads Postgres", async () => {
    const { idleKey } = RunnerJobServiceClass.getIdleHintKeys(AGENT);
    valkey.store.set(idleKey, "1");
    let idleHintAtWakeUp: string | null | undefined = undefined;

    const waiting: PendingJobWatch = await watch();
    const woken: Promise<boolean> = waiting
      .wait(25_000)
      .then(async (lookAgain: boolean): Promise<boolean> => {
        idleHintAtWakeUp = (await RunnerJobServiceClass.checkIdleHint(AGENT))
          .isIdle
          ? "1"
          : null;
        return lookAgain;
      });

    await RunnerJobServiceClass.notifyPendingJobHint(AGENT);

    expect(await woken).toBe(true);
    expect(idleHintAtWakeUp).toBeNull();
  });

  test("a job created through the enqueue hook wakes the claim of the agent it targets", async () => {
    const waiting: PendingJobWatch = await watch();
    const woken: Promise<boolean> = waiting.wait(25_000);

    const created: RunnerJob = new RunnerJob();
    created.targetResourceAiAgentId = new ObjectID(AGENT.agentId);
    await RunnerJobServiceClass.notifyPendingJobForRow(created);

    expect(await woken).toBe(true);
  });

  test("a job for another agent, the same id of another kind, or the Runner pool does not wake it", async () => {
    const waiting: PendingJobWatch = await watch();

    later(20, async (): Promise<void> => {
      await RunnerJobServiceClass.notifyPendingJobHint(OTHER_AGENT);
      await RunnerJobServiceClass.notifyPendingJobHint(SAME_ID_OTHER_KIND);
      await RunnerJobServiceClass.notifyPendingJobHint({ kind: "global" });
    });

    const { value, elapsedMs } = await timed(waiting.wait(400));

    expect(value).toBe(false);
    expect(elapsedMs).toBeGreaterThanOrEqual(380);
  });

  test("a job enqueued during the claim's first look, before it waits, is not missed", async () => {
    const waiting: PendingJobWatch = await watch();

    // The look found nothing, and the job was enqueued right after it.
    await RunnerJobServiceClass.notifyPendingJobHint(AGENT);

    const { value, elapsedMs } = await timed(waiting.wait(25_000));

    expect(value).toBe(true);
    expect(elapsedMs).toBeLessThan(100);
  });

  test("one wake-up is one look: the next wait waits again", async () => {
    const waiting: PendingJobWatch = await watch();

    await RunnerJobServiceClass.notifyPendingJobHint(AGENT);
    await RunnerJobServiceClass.notifyPendingJobHint(AGENT);

    expect(await waiting.wait(25_000)).toBe(true);

    const { value, elapsedMs } = await timed(waiting.wait(200));

    expect(value).toBe(false);
    expect(elapsedMs).toBeGreaterThanOrEqual(180);
  });

  test("every claim waiting for the agent is woken, and each of its own watch only", async () => {
    const first: PendingJobWatch = await watch();
    const second: PendingJobWatch = await watch();
    const other: PendingJobWatch = await watch(OTHER_AGENT);

    const woken: Promise<Array<boolean>> = Promise.all([
      first.wait(25_000),
      second.wait(25_000),
      other.wait(300),
    ]);

    await RunnerJobServiceClass.notifyPendingJobHint(AGENT);

    expect(await woken).toEqual([true, true, false]);
  });

  test("the agent leaving ends the wait at once", async () => {
    const waiting: PendingJobWatch = await watch();
    const controller: AbortController = new AbortController();

    later(30, (): void => {
      controller.abort();
    });

    const { value, elapsedMs } = await timed(
      waiting.wait(25_000, controller.signal),
    );

    expect(value).toBe(false);
    expect(elapsedMs).toBeLessThan(1_000);
  });

  test("an agent already gone does not wait at all", async () => {
    const waiting: PendingJobWatch = await watch();
    const controller: AbortController = new AbortController();
    controller.abort();

    const { value, elapsedMs } = await timed(
      waiting.wait(25_000, controller.signal),
    );

    expect(value).toBe(false);
    expect(elapsedMs).toBeLessThan(100);
  });

  test("a closed watch is woken no more, and later watches of the agent still are", async () => {
    const closed: PendingJobWatch = await watch();
    closed.close();

    await RunnerJobServiceClass.notifyPendingJobHint(AGENT);

    const { value, elapsedMs } = await timed(closed.wait(200));

    expect(value).toBe(false);
    expect(elapsedMs).toBeGreaterThanOrEqual(180);

    const reopened: PendingJobWatch = await watch();
    const woken: Promise<boolean> = reopened.wait(25_000);
    await RunnerJobServiceClass.notifyPendingJobHint(AGENT);

    expect(await woken).toBe(true);
  });

  test("a subscriber that lost its connection is not replaced: claims look again every 5 seconds until it is back and subscribed again (#12177)", async () => {
    await watch();
    expect(valkey.subscribers).toHaveLength(1);

    // Lost: the client reconnects by itself, with the app's retry strategy.
    const subscriber: FakePendingJobValkey = valkey.subscribers[0]!;
    subscriber.status = "reconnecting";
    subscriber.emit("close");

    jest.useFakeTimers();
    const meanwhile: PendingJobWatch = await watch();
    let lookAgain: boolean | null = null;
    void meanwhile.wait(25_000).then((answer: boolean): void => {
      lookAgain = answer;
    });

    jest.advanceTimersByTime(PENDING_JOB_RECHECK_WITHOUT_PUBSUB_MS);
    await Promise.resolve();

    expect(lookAgain).toBe(true);
    // No connection opened beside it, and it was not closed.
    expect(valkey.subscribers).toHaveLength(1);
    expect(subscriber.status).toBe("reconnecting");
    jest.useRealTimers();

    // Back: both channels are subscribed again, and wake-ups arrive again.
    subscriber.status = "ready";
    subscriber.emit("ready");
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });

    const waiting: PendingJobWatch = await watch();
    const woken: Promise<boolean> = waiting.wait(25_000);
    await RunnerJobServiceClass.notifyPendingJobHint(AGENT);

    expect(await woken).toBe(true);
    expect(valkey.subscribers).toHaveLength(1);
  });

  test("shutdown: every waiting claim is answered at once, and none waits after", async () => {
    const first: PendingJobWatch = await watch();
    const second: PendingJobWatch = await watch(OTHER_AGENT);
    const waits: Promise<Array<boolean>> = Promise.all([
      first.wait(25_000),
      second.wait(25_000),
    ]);

    const startedAt: number = Date.now();
    RunnerJobServiceClass.releasePendingJobWatches();

    expect(await waits).toEqual([false, false]);
    expect(Date.now() - startedAt).toBeLessThan(100);
    expect(RunnerJobServiceClass.arePendingJobWatchesReleased()).toBe(true);

    // A claim that arrives during the shutdown answers at once.
    const arriving: PendingJobWatch = await watch();
    const { value, elapsedMs } = await timed(arriving.wait(25_000));

    expect(value).toBe(false);
    expect(elapsedMs).toBeLessThan(100);
  });

  test("without Pub/Sub (Valkey down), a waiting claim looks again every 5 seconds", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    jest.useFakeTimers();

    const waiting: PendingJobWatch = await watch();
    let answer: boolean | null = null;
    void waiting.wait(25_000).then((lookAgain: boolean): void => {
      answer = lookAgain;
    });

    jest.advanceTimersByTime(PENDING_JOB_RECHECK_WITHOUT_PUBSUB_MS - 1);
    await Promise.resolve();
    expect(answer).toBeNull();

    jest.advanceTimersByTime(1);
    await Promise.resolve();
    expect(answer).toBe(true);

    // What is left of the wait is shorter than a recheck: it just ends.
    let last: boolean | null = null;
    void waiting.wait(3_000).then((lookAgain: boolean): void => {
      last = lookAgain;
    });

    jest.advanceTimersByTime(3_000);
    await Promise.resolve();
    expect(last).toBe(false);
  });
});

describe("RunnerJobService.watchPendingJobs at shutdown", () => {
  interface RegisteredHandler {
    name: string;
    priority: ShutdownPriority;
    callback: ShutdownCallback;
  }

  test("the first watch registers a handler in the HTTP server's tier, which ends every wait", async () => {
    // A fresh copy of the modules: the handler is registered once per process.
    let isolatedShutdown: typeof GracefulShutdown | null = null;
    let isolatedRedis: typeof Redis | null = null;
    let isolatedService: typeof RunnerJobServiceClass | null = null;

    jest.isolateModules((): void => {
      /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
      isolatedShutdown =
        require("../../../Server/Utils/GracefulShutdown").default;
      isolatedRedis = require("../../../Server/Infrastructure/Redis").default;
      isolatedService =
        require("../../../Server/Services/RunnerJobService").Service;
      /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    });

    const registered: Array<RegisteredHandler> = [];

    jest
      .spyOn(isolatedShutdown!, "registerHandler")
      .mockImplementation(
        (
          name: string,
          priority: ShutdownPriority,
          callback: ShutdownCallback,
        ): void => {
          registered.push({ name, priority, callback });
        },
      );
    jest.spyOn(isolatedRedis!, "isConnected").mockReturnValue(false);

    const service: typeof RunnerJobServiceClass = isolatedService!;
    const first: PendingJobWatch = await service.watchPendingJobs(AGENT);
    const second: PendingJobWatch = await service.watchPendingJobs(OTHER_AGENT);

    const handlers: Array<RegisteredHandler> = registered.filter(
      (handler: RegisteredHandler): boolean => {
        return handler.name === "RunnerJobService.pendingJobWatches";
      },
    );

    // Once per process, with the HTTP server: its close waits for the claims.
    expect(handlers).toHaveLength(1);
    expect(handlers[0]!.priority).toBe(ShutdownPriority.HttpServer);

    const waits: Promise<Array<boolean>> = Promise.all([
      first.wait(25_000),
      second.wait(25_000),
    ]);
    await handlers[0]!.callback();

    expect(await waits).toEqual([false, false]);

    first.close();
    second.close();
    service.resetPendingJobWatchesForTests();
    jest.restoreAllMocks();
  });
});
