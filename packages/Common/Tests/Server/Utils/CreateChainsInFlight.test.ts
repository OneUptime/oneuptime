import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import timers from "timers";
import CreateChainsInFlight, {
  CREATE_CHAINS_SHUTDOWN_WAIT_MS,
  CreateChainRecord,
} from "../../../Server/Utils/CreateChainsInFlight";
import GracefulShutdown, {
  ShutdownPriority,
} from "../../../Server/Utils/GracefulShutdown";
import logger from "../../../Server/Utils/Logger";
import AppMetrics from "../../../Server/Utils/Telemetry/AppMetrics";
import {
  NotificationMetricAttribute,
  NotificationTriggerType,
} from "../../../Server/Utils/Telemetry/NotificationDeliveryMetrics";
import ObjectID from "../../../Types/ObjectID";

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

/*
 * A SERVER SHUTTING DOWN WAITS FOR THE CREATE CHAINS STILL RUNNING
 * (CreateChainsInFlight).
 *
 * A new incident's, alert's or episode's create returns before its chain -
 * its rules, its first state, its on-call pages, its channels - has run.
 * On a rollout the server stopped taking requests, finished its queue jobs
 * and closed its database pools under those chains: a chain stopped before
 * its pages paged nobody, ever. Now each chain is kept while it runs, and
 * the shutdown waits for them in a tier of its own
 * (ShutdownPriority.BackgroundWork): after the queue workers have finished,
 * before buffers are flushed and the data stores are closed - for a bounded
 * time, the chains it gave up on logged by record and counted.
 *
 * Common's jest environment is jsdom, whose timers have no unref(); the
 * shutdown's own timers need Node's, so the suites that run a shutdown swap
 * them in (as GracefulShutdown.test.ts does).
 */

interface MutableCreateChains {
  chains: Set<unknown>;
  isShutdownHandlerRegistered: boolean;
}

interface MutableGracefulShutdown {
  handlers: Array<{ name: string; priority: ShutdownPriority }>;
  isShuttingDown: boolean;
  started: Promise<void> | null;
  resolveStarted: (() => void) | null;
  signalListenersInstalled: boolean;
  perHandlerTimeoutMs: number | null;
  overallTimeoutMs: number | null;
}

const chainsInternals: MutableCreateChains =
  CreateChainsInFlight as unknown as MutableCreateChains;

const shutdownInternals: MutableGracefulShutdown =
  GracefulShutdown as unknown as MutableGracefulShutdown;

const PROJECT_ID: ObjectID = new ObjectID(
  "0ad00000-0000-4000-8000-000000000001",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "0ad00000-0000-4000-8000-000000000002",
);
const ALERT_ID: ObjectID = new ObjectID("0ad00000-0000-4000-8000-000000000003");
const EPISODE_ID: ObjectID = new ObjectID(
  "0ad00000-0000-4000-8000-000000000004",
);

const INCIDENT: CreateChainRecord = {
  type: NotificationTriggerType.Incident,
  id: INCIDENT_ID,
  projectId: PROJECT_ID,
};

const ALERT: CreateChainRecord = {
  type: NotificationTriggerType.Alert,
  id: ALERT_ID,
  projectId: PROJECT_ID,
};

const EPISODE: CreateChainRecord = {
  type: NotificationTriggerType.IncidentEpisode,
  id: EPISODE_ID,
  projectId: PROJECT_ID,
};

interface Deferred {
  promise: Promise<void>;
  release: () => void;
  fail: (error: Error) => void;
}

// A chain the test lets finish by hand.
function deferred(): Deferred {
  let release: () => void = (): void => {};
  let fail: (error: Error) => void = (): void => {};

  const promise: Promise<void> = new Promise<void>(
    (resolve: () => void, reject: (error: Error) => void) => {
      release = resolve;
      fail = reject;
    },
  );

  return {
    promise: promise,
    release: (): void => {
      release();
    },
    fail: (error: Error): void => {
      fail(error);
    },
  };
}

// Lets every promise that can settle now settle.
async function flush(): Promise<void> {
  for (let i: number = 0; i < 10; i++) {
    await Promise.resolve();
  }
}

function resetChains(): void {
  chainsInternals.chains.clear();
  chainsInternals.isShutdownHandlerRegistered = false;
}

let countUnfinished: jest.Mock;

beforeEach(() => {
  resetChains();

  countUnfinished = jest.fn() as unknown as jest.Mock;
  jest
    .spyOn(AppMetrics, "getCreateChainsUnfinishedAtShutdownCounter")
    .mockReturnValue({ add: countUnfinished } as never);
});

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();
  resetChains();
});

describe("keeping the chains that run", () => {
  beforeEach(() => {
    jest
      .spyOn(GracefulShutdown, "registerHandler")
      .mockImplementation((): void => {
        // Not wired to the process here.
      });
  });

  test("a chain is kept while it runs, and forgotten once it ends", async () => {
    const chain: Deferred = deferred();

    CreateChainsInFlight.track(INCIDENT, chain.promise);

    expect(CreateChainsInFlight.countInFlight()).toBe(1);
    expect(CreateChainsInFlight.getRecordsInFlight()).toEqual([INCIDENT]);

    chain.release();
    await flush();

    expect(CreateChainsInFlight.countInFlight()).toBe(0);
  });

  test("a chain that rejects is forgotten too, and its rejection is its own", async () => {
    const chain: Deferred = deferred();

    CreateChainsInFlight.track(ALERT, chain.promise);
    chain.fail(new Error("chain broke"));
    await flush();

    expect(CreateChainsInFlight.countInFlight()).toBe(0);
    // Watched, never handled here: the chain's own catch reports it.
    await expect(chain.promise).rejects.toThrow("chain broke");
  });

  test("the records running are named oldest first", async () => {
    const first: Deferred = deferred();
    const second: Deferred = deferred();

    CreateChainsInFlight.track(INCIDENT, first.promise);
    CreateChainsInFlight.track(EPISODE, second.promise);

    expect(CreateChainsInFlight.getRecordsInFlight()).toEqual([
      INCIDENT,
      EPISODE,
    ]);

    first.release();
    second.release();
    await flush();
  });

  test("the first chain registers the shutdown's wait, once, in the tier after the queue workers and before the buffers and data stores", () => {
    const register: SpyInstance<typeof GracefulShutdown.registerHandler> =
      GracefulShutdown.registerHandler as unknown as SpyInstance<
        typeof GracefulShutdown.registerHandler
      >;

    CreateChainsInFlight.track(INCIDENT, deferred().promise);
    CreateChainsInFlight.track(ALERT, deferred().promise);

    expect(register).toHaveBeenCalledTimes(1);
    expect(register.mock.calls[0]![0]).toBe("CreateChainsInFlight");
    expect(register.mock.calls[0]![1]).toBe(ShutdownPriority.BackgroundWork);
    expect(ShutdownPriority.BackgroundWork).toBeGreaterThan(
      ShutdownPriority.Workers,
    );
    expect(ShutdownPriority.BackgroundWork).toBeLessThan(
      ShutdownPriority.Buffers,
    );
  });

  test("keeping a chain never throws into the create, even when the shutdown cannot be told", () => {
    (
      GracefulShutdown.registerHandler as unknown as SpyInstance<
        typeof GracefulShutdown.registerHandler
      >
    ).mockImplementation((): void => {
      throw new Error("no coordinator");
    });

    expect(() => {
      CreateChainsInFlight.track(INCIDENT, Promise.resolve());
    }).not.toThrow();
  });
});

describe("waiting for them", () => {
  beforeEach(() => {
    jest
      .spyOn(GracefulShutdown, "registerHandler")
      .mockImplementation((): void => {
        // Not wired to the process here.
      });
  });

  test("with nothing running, the wait is over at once", async () => {
    await expect(CreateChainsInFlight.waitForAll(10_000)).resolves.toBe(true);
  });

  test("waits until the chain ends", async () => {
    const chain: Deferred = deferred();
    CreateChainsInFlight.track(INCIDENT, chain.promise);

    let finished: boolean | null = null;
    const waiting: Promise<void> = CreateChainsInFlight.waitForAll(10_000).then(
      (allFinished: boolean) => {
        finished = allFinished;
      },
    );

    await flush();
    expect(finished).toBeNull();

    chain.release();
    await waiting;

    expect(finished).toBe(true);
  });

  test("a chain started while it waits - an incident opening an episode - is waited for too", async () => {
    const incident: Deferred = deferred();
    const episode: Deferred = deferred();
    CreateChainsInFlight.track(INCIDENT, incident.promise);

    let finished: boolean | null = null;
    const waiting: Promise<void> = CreateChainsInFlight.waitForAll(10_000).then(
      (allFinished: boolean) => {
        finished = allFinished;
      },
    );

    CreateChainsInFlight.track(EPISODE, episode.promise);
    incident.release();
    await flush();

    expect(finished).toBeNull();

    episode.release();
    await waiting;

    expect(finished).toBe(true);
    expect(CreateChainsInFlight.countInFlight()).toBe(0);
  });

  test("gives up at its limit, and says the chains did not all finish", async () => {
    CreateChainsInFlight.track(INCIDENT, deferred().promise);

    const startedAt: number = Date.now();

    await expect(CreateChainsInFlight.waitForAll(50)).resolves.toBe(false);

    expect(Date.now() - startedAt).toBeGreaterThanOrEqual(40);
    expect(CreateChainsInFlight.countInFlight()).toBe(1);
  });

  test("at shutdown, with nothing running, nothing is waited for or said", async () => {
    await CreateChainsInFlight.waitAtShutdown(1_000);

    expect(logger.info).not.toHaveBeenCalled();
    expect(logger.error).not.toHaveBeenCalled();
    expect(countUnfinished).not.toHaveBeenCalled();
  });

  test("at shutdown, the chains still running at the limit are logged by record and project, and counted by kind", async () => {
    CreateChainsInFlight.track(INCIDENT, deferred().promise);
    CreateChainsInFlight.track(ALERT, deferred().promise);
    CreateChainsInFlight.track(
      { ...INCIDENT, id: EPISODE_ID },
      deferred().promise,
    );
    const finishing: Deferred = deferred();
    CreateChainsInFlight.track(EPISODE, finishing.promise);
    finishing.release();

    await CreateChainsInFlight.waitAtShutdown(30);

    const errors: Array<Array<unknown>> = (logger.error as unknown as jest.Mock)
      .mock.calls as Array<Array<unknown>>;

    expect(String(errors[0]![0])).toContain(
      "3 incident, alert and episode create chain(s) were still running",
    );

    const perRecord: Array<Array<unknown>> = errors.slice(1);

    expect(perRecord).toHaveLength(3);
    expect(String(perRecord[0]![0])).toContain(
      `incident ${INCIDENT_ID.toString()}`,
    );
    expect(perRecord[0]![1]).toEqual({
      projectId: PROJECT_ID.toString(),
      incidentId: INCIDENT_ID.toString(),
    });
    expect(String(perRecord[1]![0])).toContain(`alert ${ALERT_ID.toString()}`);
    expect(perRecord[1]![1]).toEqual({
      projectId: PROJECT_ID.toString(),
      alertId: ALERT_ID.toString(),
    });

    expect(countUnfinished).toHaveBeenCalledWith(2, {
      [NotificationMetricAttribute.TriggerType]:
        NotificationTriggerType.Incident,
    });
    expect(countUnfinished).toHaveBeenCalledWith(1, {
      [NotificationMetricAttribute.TriggerType]: NotificationTriggerType.Alert,
    });
    expect(countUnfinished).toHaveBeenCalledTimes(2);
  });

  test("at shutdown, chains that finish in time are not reported", async () => {
    const chain: Deferred = deferred();
    CreateChainsInFlight.track(INCIDENT, chain.promise);

    const waiting: Promise<void> = CreateChainsInFlight.waitAtShutdown(10_000);
    chain.release();
    await waiting;

    expect(logger.error).not.toHaveBeenCalled();
    expect(countUnfinished).not.toHaveBeenCalled();
  });

  test("the wait is ten seconds at most, and ends a second before the shutdown would give up on it", () => {
    const perHandler: SpyInstance<
      typeof GracefulShutdown.getPerHandlerTimeoutMs
    > = jest.spyOn(GracefulShutdown, "getPerHandlerTimeoutMs");

    perHandler.mockReturnValue(15_000);
    expect(CreateChainsInFlight.getShutdownWaitMs()).toBe(
      CREATE_CHAINS_SHUTDOWN_WAIT_MS,
    );
    expect(CREATE_CHAINS_SHUTDOWN_WAIT_MS).toBe(10_000);

    perHandler.mockReturnValue(6_000);
    expect(CreateChainsInFlight.getShutdownWaitMs()).toBe(5_000);

    perHandler.mockReturnValue(1_000);
    expect(CreateChainsInFlight.getShutdownWaitMs()).toBe(0);
  });
});

/*
 * Through the real coordinator: what the pods' SIGTERM runs. process.exit is
 * stubbed - the real one would end the test runner - and the coordinator's
 * state is reset, as GracefulShutdown.test.ts resets it.
 */
describe("a server shutting down", () => {
  let exitSpy: SpyInstance<(code?: number) => never>;
  let jsdomSetTimeout: typeof globalThis.setTimeout;
  let jsdomClearTimeout: typeof globalThis.clearTimeout;
  let signalListenersBefore: Array<NodeJS.SignalsListener>;

  beforeEach(() => {
    shutdownInternals.handlers = [];
    shutdownInternals.isShuttingDown = false;
    shutdownInternals.started = null;
    shutdownInternals.resolveStarted = null;
    shutdownInternals.signalListenersInstalled = false;
    shutdownInternals.perHandlerTimeoutMs = 15_000;
    shutdownInternals.overallTimeoutMs = 45_000;

    jsdomSetTimeout = globalThis.setTimeout;
    jsdomClearTimeout = globalThis.clearTimeout;
    globalThis.setTimeout = timers.setTimeout as typeof globalThis.setTimeout;
    globalThis.clearTimeout =
      timers.clearTimeout as typeof globalThis.clearTimeout;

    signalListenersBefore = [
      ...process.listeners("SIGTERM"),
      ...process.listeners("SIGINT"),
    ] as Array<NodeJS.SignalsListener>;

    exitSpy = jest.spyOn(process, "exit").mockImplementation((): never => {
      return undefined as never;
    }) as SpyInstance<(code?: number) => never>;
  });

  afterEach(() => {
    exitSpy.mockRestore();
    globalThis.setTimeout = jsdomSetTimeout;
    globalThis.clearTimeout = jsdomClearTimeout;

    for (const signal of ["SIGTERM", "SIGINT"] as const) {
      for (const listener of process.listeners(signal)) {
        if (
          !signalListenersBefore.includes(listener as NodeJS.SignalsListener)
        ) {
          process.removeListener(signal, listener as NodeJS.SignalsListener);
        }
      }
    }

    shutdownInternals.handlers = [];
    shutdownInternals.isShuttingDown = false;
  });

  test("waits for a create chain still running - its pages among it - before it closes the database", async () => {
    const order: Array<string> = [];
    const chain: Deferred = deferred();

    GracefulShutdown.registerHandler(
      "postgres",
      ShutdownPriority.DataStores,
      (): void => {
        order.push("database closed");
      },
    );

    CreateChainsInFlight.track(
      INCIDENT,
      chain.promise.then(() => {
        order.push("incident paged");
      }),
    );

    const shuttingDown: Promise<void> = GracefulShutdown.shutdown("SIGTERM");

    await new Promise<void>((resolve: () => void) => {
      timers.setTimeout(resolve, 20);
    });

    // Held: the database stays open while the chain runs.
    expect(order).toEqual([]);

    chain.release();
    await shuttingDown;

    expect(order).toEqual(["incident paged", "database closed"]);
    expect(exitSpy).toHaveBeenCalledWith(0);
  });

  test("a chain that never ends holds the shutdown only as long as the wait, and is named", async () => {
    const order: Array<string> = [];

    /*
     * One second for each handler: less the wait's margin, that leaves it
     * nothing, so the chain is given up on at once.
     */
    shutdownInternals.perHandlerTimeoutMs = 1_000;

    GracefulShutdown.registerHandler(
      "postgres",
      ShutdownPriority.DataStores,
      (): void => {
        order.push("database closed");
      },
    );

    CreateChainsInFlight.track(INCIDENT, deferred().promise);

    await GracefulShutdown.shutdown("SIGTERM");

    expect(order).toEqual(["database closed"]);
    expect(
      (logger.error as unknown as jest.Mock).mock.calls.some(
        (call: Array<unknown>): boolean => {
          return String(call[0]).includes(`incident ${INCIDENT_ID.toString()}`);
        },
      ),
    ).toBe(true);
    expect(countUnfinished).toHaveBeenCalledWith(1, {
      [NotificationMetricAttribute.TriggerType]:
        NotificationTriggerType.Incident,
    });
    expect(exitSpy).toHaveBeenCalledWith(0);
  });

  test("the process's first chain, set off by a queue job finishing as the workers drain, is still waited for", async () => {
    const order: Array<string> = [];
    const chain: Deferred = deferred();

    GracefulShutdown.registerHandler(
      "queue-worker",
      ShutdownPriority.Workers,
      (): void => {
        // The job's create returns; its chain runs on.
        CreateChainsInFlight.track(
          ALERT,
          chain.promise.then(() => {
            order.push("alert paged");
          }),
        );
        order.push("workers drained");
      },
    );

    GracefulShutdown.registerHandler(
      "postgres",
      ShutdownPriority.DataStores,
      (): void => {
        order.push("database closed");
      },
    );

    const shuttingDown: Promise<void> = GracefulShutdown.shutdown("SIGTERM");

    await new Promise<void>((resolve: () => void) => {
      timers.setTimeout(resolve, 20);
    });

    expect(order).toEqual(["workers drained"]);

    chain.release();
    await shuttingDown;

    expect(order).toEqual([
      "workers drained",
      "alert paged",
      "database closed",
    ]);
  });
});
