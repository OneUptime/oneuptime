import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import ConfigLogLevel from "../../../Server/Types/ConfigLogLevel";
import logger from "../../../Server/Utils/Logger";
import RaisedLogLevelAudit from "../../../Server/Utils/RaisedLogLevelAudit";
import RaisedLogLevelStore, {
  RAISED_LOG_LEVEL_NAMESPACE,
  RAISED_LOG_LEVEL_REFRESH_MS,
  raiseFor,
  raisedLogLevelServicesOf,
} from "../../../Server/Utils/RaisedLogLevelStore";
import BadDataException from "../../../Types/Exception/BadDataException";
import {
  RAISED_LOG_LEVEL_ANSWER_FIELD,
  RAISED_LOG_LEVEL_SERVICES,
  RaisedLogLevel,
  RaisedLogLevelName,
  RaisedLogLevelService,
} from "../../../Types/AdminDashboard/RaisedLogLevel";
import { messageOfPrintedLine } from "../../Helpers/PrintedLogLine";
import type { Mock } from "jest-mock";

/*
 * WHERE A RAISED LOG LEVEL IS KEPT, AND HOW THE APP'S PROCESSES TAKE IT UP
 * (#12835).
 *
 * Valkey is a map here: each raise is a key of its own, which runs out with
 * the raise. Every app process reads them all in one round trip every 10
 * seconds and logs at the one for the kinds of service it is.
 */

const NOW: number = Date.parse("2026-12-04T10:00:00.000Z");
const MINUTE: number = 60 * 1000;

const raiseOf: (data?: {
  service?: RaisedLogLevelService;
  level?: RaisedLogLevelName;
  minutes?: number;
  startMs?: number;
}) => RaisedLogLevel = (
  data: {
    service?: RaisedLogLevelService;
    level?: RaisedLogLevelName;
    minutes?: number;
    startMs?: number;
  } = {},
): RaisedLogLevel => {
  const startMs: number = data.startMs ?? NOW;

  return {
    service: data.service ?? RaisedLogLevelService.Worker,
    level: data.level ?? "DEBUG",
    raisedAt: new Date(startMs).toISOString(),
    until: new Date(startMs + (data.minutes ?? 15) * MINUTE).toISOString(),
    raisedByUserId: "admin-1",
  };
};

// Valkey: key -> value, and what was asked of it.
let valkey: Map<string, string>;
let valkeyIsDown: boolean;
let reads: number;
let printed: Array<string>;
let ranOut: Mock<(raise: RaisedLogLevel) => Promise<void>>;

const store: (raise: RaisedLogLevel) => void = (
  raise: RaisedLogLevel,
): void => {
  valkey.set(raise.service, JSON.stringify(raise));
};

// Let `ms` pass, and the refreshes its timers start finish.
const advance: (ms: number) => Promise<void> = async (
  ms: number,
): Promise<void> => {
  jest.advanceTimersByTime(ms);

  for (let hop: number = 0; hop < 20; hop++) {
    await Promise.resolve();
  }
};

beforeEach(() => {
  jest.useFakeTimers({ now: NOW });
  valkey = new Map();
  valkeyIsDown = false;
  reads = 0;
  printed = [];

  jest
    .spyOn(GlobalCache, "getStrings")
    .mockImplementation(
      async (
        namespace: string,
        keys: Array<string>,
      ): Promise<Array<string | null>> => {
        expect(namespace).toBe(RAISED_LOG_LEVEL_NAMESPACE);
        reads++;

        if (valkeyIsDown) {
          throw new Error("Cache is not connected");
        }

        return keys.map((key: string): string | null => {
          return valkey.get(key) || null;
        });
      },
    );

  jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (
        namespace: string,
        key: string,
        value: string,
        options: { expiresInSeconds: number },
      ): Promise<void> => {
        expect(namespace).toBe(RAISED_LOG_LEVEL_NAMESPACE);
        expect(options.expiresInSeconds).toBeGreaterThan(0);
        valkey.set(key, value);
      },
    );

  jest
    .spyOn(GlobalCache, "getAndDeleteString")
    .mockImplementation(
      async (namespace: string, key: string): Promise<string | null> => {
        expect(namespace).toBe(RAISED_LOG_LEVEL_NAMESPACE);
        const value: string | null = valkey.get(key) || null;
        valkey.delete(key);
        return value;
      },
    );

  ranOut = jest
    .spyOn(RaisedLogLevelAudit, "recordRanOut")
    .mockResolvedValue(undefined) as unknown as Mock<
    (raise: RaisedLogLevel) => Promise<void>
  >;

  const capture: (...args: Array<unknown>) => void = (
    ...args: Array<unknown>
  ): void => {
    printed.push(messageOfPrintedLine(args[0]));
  };

  for (const method of ["info", "debug", "warn", "error"] as const) {
    jest.spyOn(console, method).mockImplementation(capture);
  }

  jest
    .spyOn(logger, "getConfiguredLogLevel")
    .mockReturnValue(ConfigLogLevel.INFO);
});

afterEach(() => {
  RaisedLogLevelStore.stop();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("which kinds of service an app process is", () => {
  test.each([
    ["worker", true, [RaisedLogLevelService.Worker]],
    // A critical worker is one of the queues' consumers too (#12914).
    ["critical-worker", true, [RaisedLogLevelService.Worker]],
    ["telemetry-writer", false, [RaisedLogLevelService.TelemetryWriter]],
    ["all", true, [RaisedLogLevelService.App, RaisedLogLevelService.Worker]],
    ["all", false, [RaisedLogLevelService.App]],
    ["ingest", false, [RaisedLogLevelService.App]],
    ["status-page", false, [RaisedLogLevelService.App]],
  ])(
    "APP_ROLE=%s, running the queues' consumers: %s",
    (
      appRole: string,
      runsQueueWorkers: boolean,
      services: Array<RaisedLogLevelService>,
    ) => {
      expect(raisedLogLevelServicesOf({ appRole, runsQueueWorkers })).toEqual(
        services,
      );
    },
  );
});

describe("the raise a process logs at", () => {
  test("is the one for the kinds of service it is, the most verbose of them", () => {
    const appInfo: RaisedLogLevel = raiseOf({
      service: RaisedLogLevelService.App,
      level: "INFO",
    });
    const workerDebug: RaisedLogLevel = raiseOf();
    const probeDebug: RaisedLogLevel = raiseOf({
      service: RaisedLogLevelService.Probe,
    });

    expect(
      raiseFor({
        raises: [appInfo, workerDebug, probeDebug],
        services: [RaisedLogLevelService.App, RaisedLogLevelService.Worker],
        nowMs: NOW,
      }),
    ).toEqual(workerDebug);
    expect(
      raiseFor({
        raises: [appInfo, workerDebug, probeDebug],
        services: [RaisedLogLevelService.App],
        nowMs: NOW,
      }),
    ).toEqual(appInfo);
    expect(
      raiseFor({
        raises: [workerDebug, probeDebug],
        services: [RaisedLogLevelService.TelemetryWriter],
        nowMs: NOW,
      }),
    ).toBeNull();
  });

  test("is never one whose time is up", () => {
    expect(
      raiseFor({
        raises: [raiseOf({ startMs: NOW - 16 * MINUTE })],
        services: [RaisedLogLevelService.Worker],
        nowMs: NOW,
      }),
    ).toBeNull();
  });
});

describe("raising a service's level", () => {
  test("keeps the raise in Valkey under the service, for as long as it lasts", async () => {
    const setString: Mock = GlobalCache.setString as unknown as Mock;

    const raise: RaisedLogLevel = await RaisedLogLevelStore.raise({
      service: "worker",
      level: "DEBUG",
      minutes: 15,
      raisedByUserId: "admin-1",
    });

    expect(raise).toEqual(raiseOf());
    expect(setString).toHaveBeenCalledWith(
      RAISED_LOG_LEVEL_NAMESPACE,
      "worker",
      JSON.stringify(raise),
      { expiresInSeconds: 15 * 60 },
    );
  });

  test.each([
    ["a service there is none of", { service: "ingress" }],
    ["no service", { service: undefined }],
    ["a level a raise never takes", { level: "ERROR" }],
    ["OFF", { level: "OFF" }],
    ["no time", { minutes: 0 }],
    ["more than 4 hours", { minutes: 241 }],
    ["part of a minute", { minutes: 1.5 }],
    ["a time that is no number", { minutes: "an hour" }],
  ])(
    "refuses %s, and keeps nothing",
    async (_name: string, change: Record<string, unknown>) => {
      await expect(
        RaisedLogLevelStore.raise({
          service: "worker",
          level: "DEBUG",
          minutes: 15,
          ...change,
        }),
      ).rejects.toBeInstanceOf(BadDataException);

      expect(valkey.size).toBe(0);
    },
  );

  test("takes 4 hours, the longest a raise lasts", async () => {
    const raise: RaisedLogLevel = await RaisedLogLevelStore.raise({
      service: "app",
      level: "INFO",
      minutes: 240,
    });

    expect(raise.until).toBe(new Date(NOW + 240 * MINUTE).toISOString());
    expect(raise.raisedByUserId).toBeNull();
  });
});

describe("a master admin raises the worker's level to DEBUG for 15 minutes", () => {
  test("a worker logs its debug lines within 10 seconds, without a restart, and goes back by itself after 15 minutes", async () => {
    RaisedLogLevelStore.start([RaisedLogLevelService.Worker]);
    await RaisedLogLevelStore.refresh();

    logger.debug("before the raise");
    expect(printed).toEqual([]);

    // Raised from another process: this one reads it at its next refresh.
    store(raiseOf());
    await advance(RAISED_LOG_LEVEL_REFRESH_MS);

    expect(logger.getLogLevel()).toBe(ConfigLogLevel.DEBUG);
    logger.debug("while raised");
    expect(printed).toContain("while raised");

    // 15 minutes after it was raised.
    await advance(15 * MINUTE - RAISED_LOG_LEVEL_REFRESH_MS);

    expect(logger.getLogLevel()).toBe(ConfigLogLevel.INFO);
    expect(printed).toContain(
      "Logging at LOG_LEVEL=INFO again: the log level of the worker is no longer raised to DEBUG.",
    );

    printed = [];
    logger.debug("after the raise");
    expect(printed).toEqual([]);
  });

  test("the app, the telemetry writer and every other kind keep their level", async () => {
    store(raiseOf());

    for (const services of [
      [RaisedLogLevelService.App],
      [RaisedLogLevelService.TelemetryWriter],
    ]) {
      RaisedLogLevelStore.start(services);
      await RaisedLogLevelStore.refresh();

      expect(logger.getLogLevel()).toBe(ConfigLogLevel.INFO);
      logger.debug("a debug line");
      RaisedLogLevelStore.stop();
    }

    expect(printed).toEqual([]);
  });

  test("an app that runs the queues' consumers is the worker too", async () => {
    store(raiseOf());
    RaisedLogLevelStore.start(
      raisedLogLevelServicesOf({ appRole: "all", runsQueueWorkers: true }),
    );
    await RaisedLogLevelStore.refresh();

    expect(logger.getLogLevel()).toBe(ConfigLogLevel.DEBUG);
  });

  test("the process that raised it logs at it at once", async () => {
    RaisedLogLevelStore.start([RaisedLogLevelService.Worker]);
    await RaisedLogLevelStore.refresh();

    await RaisedLogLevelStore.raise({
      service: "worker",
      level: "DEBUG",
      minutes: 15,
    });

    expect(logger.getLogLevel()).toBe(ConfigLogLevel.DEBUG);
  });

  test("reads every raise in one round trip a refresh, never one a line", async () => {
    store(raiseOf());
    RaisedLogLevelStore.start([RaisedLogLevelService.Worker]);
    await RaisedLogLevelStore.refresh();
    const before: number = reads;

    for (let index: number = 0; index < 100; index++) {
      logger.debug(`line ${index}`);
    }

    expect(reads).toBe(before);
    expect(GlobalCache.getStrings).toHaveBeenLastCalledWith(
      RAISED_LOG_LEVEL_NAMESPACE,
      [...RAISED_LOG_LEVEL_SERVICES],
    );
  });

  test("ran out, it is recorded once, by the processes that saw it go", async () => {
    store(raiseOf());
    RaisedLogLevelStore.start([RaisedLogLevelService.Worker]);
    await RaisedLogLevelStore.refresh();

    jest.setSystemTime(NOW + 15 * MINUTE);
    valkey.clear();
    await RaisedLogLevelStore.refresh();
    await RaisedLogLevelStore.refresh();

    expect(ranOut).toHaveBeenCalledTimes(1);
    expect(ranOut).toHaveBeenCalledWith(raiseOf());
  });

  test("ended early by a master admin, it goes back at once, and is not recorded as run out", async () => {
    RaisedLogLevelStore.start([RaisedLogLevelService.Worker]);
    await RaisedLogLevelStore.raise({
      service: "worker",
      level: "DEBUG",
      minutes: 15,
      raisedByUserId: "admin-1",
    });

    const ended: RaisedLogLevel | null =
      await RaisedLogLevelStore.end("worker");

    expect(ended).toEqual(raiseOf());
    expect(valkey.size).toBe(0);
    expect(logger.getLogLevel()).toBe(ConfigLogLevel.INFO);

    await RaisedLogLevelStore.refresh();
    expect(ranOut).not.toHaveBeenCalled();
  });

  test("ending one that is not raised ends nothing", async () => {
    await expect(RaisedLogLevelStore.end("worker")).resolves.toBeNull();
    await expect(RaisedLogLevelStore.end("ingress")).rejects.toBeInstanceOf(
      BadDataException,
    );
  });

  test("with Valkey unreachable, the raise read last holds, and still ends on time", async () => {
    store(raiseOf());
    RaisedLogLevelStore.start([RaisedLogLevelService.Worker]);
    await RaisedLogLevelStore.refresh();

    valkeyIsDown = true;
    await advance(RAISED_LOG_LEVEL_REFRESH_MS);
    expect(logger.getLogLevel()).toBe(ConfigLogLevel.DEBUG);

    await advance(15 * MINUTE - RAISED_LOG_LEVEL_REFRESH_MS);
    expect(logger.getLogLevel()).toBe(ConfigLogLevel.INFO);
    expect(printed).toContain(
      "Logging at LOG_LEVEL=INFO again: the log level of the worker is no longer raised to DEBUG.",
    );
  });
});

describe("what Valkey holds", () => {
  test("is read as the raises that hold now, and nothing else", async () => {
    const worker: RaisedLogLevel = raiseOf();
    const probe: RaisedLogLevel = raiseOf({
      service: RaisedLogLevelService.Probe,
      level: "INFO",
    });

    valkey.set("worker", JSON.stringify(worker));
    valkey.set("probe", JSON.stringify(probe));
    // Not JSON, another service's raise under this key, and one whose time is up.
    valkey.set("app", "{not json");
    valkey.set(
      "runner",
      JSON.stringify(raiseOf({ service: RaisedLogLevelService.App })),
    );
    valkey.set(
      "telemetry-writer",
      JSON.stringify(
        raiseOf({
          service: RaisedLogLevelService.TelemetryWriter,
          startMs: NOW - 16 * MINUTE,
        }),
      ),
    );

    await expect(RaisedLogLevelStore.readAll()).resolves.toEqual([
      worker,
      probe,
    ]);
  });

  test("the global probes' raise is what a check-in is answered with, while it holds", async () => {
    const probe: RaisedLogLevel = raiseOf({
      service: RaisedLogLevelService.Probe,
    });
    store(probe);
    RaisedLogLevelStore.start([RaisedLogLevelService.App]);
    await RaisedLogLevelStore.refresh();

    expect(RaisedLogLevelStore.answerFor(RaisedLogLevelService.Probe)).toEqual({
      [RAISED_LOG_LEVEL_ANSWER_FIELD]: { ...probe, raisedByUserId: null },
    });
    expect(RaisedLogLevelStore.answerFor(RaisedLogLevelService.Runner)).toEqual(
      {},
    );
    // The app's own level is not the probes'.
    expect(logger.getLogLevel()).toBe(ConfigLogLevel.INFO);

    jest.setSystemTime(NOW + 15 * MINUTE);
    expect(RaisedLogLevelStore.answerFor(RaisedLogLevelService.Probe)).toEqual(
      {},
    );
  });
});
