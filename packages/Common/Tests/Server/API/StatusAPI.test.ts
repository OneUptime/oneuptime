import StatusAPI, { StatusAPIOptions } from "../../../Server/API/StatusAPI";
import { ClickhouseAppInstance } from "../../../Server/Infrastructure/ClickhouseDatabase";
import InMemoryTTLCache from "../../../Server/Infrastructure/InMemoryTTLCache";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import Redis from "../../../Server/Infrastructure/Redis";
import InfrastructureStatus from "../../../Server/Infrastructure/Status";
import GracefulShutdown from "../../../Server/Utils/GracefulShutdown";
import logger from "../../../Server/Utils/Logger";
import ProcessLiveness from "../../../Server/Utils/ProcessLiveness";
import ServiceUnavailableException from "../../../Types/Exception/ServiceUnavailableException";
import { JSONObject } from "../../../Types/JSON";
import Sleep from "../../../Types/Sleep";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import express from "express";
import http from "http";
import { AddressInfo } from "net";
import type { SpyInstance } from "jest-mock";

/*
 * What the kubelet sees when a datastore is down, end to end: the real
 * InfrastructureStatus checks behind the real StatusAPI routes, wired the way
 * App/Index.ts wires them, with only the datastore pings stubbed.
 *
 *  - /status/ready fails, naming the datastore, so the pod leaves its Service;
 *  - /status/live keeps answering 200, so the pod is not restarted;
 *  - the per-datastore check of the datastore that is down fails, and the
 *    other two still answer 200.
 *
 * Before checkStatusWithRetry rethrew, every one of these answered 200.
 */

type CheckFunction = () => Promise<void>;

type Datastores = {
  checkRedisStatus: boolean;
  checkPostgresStatus: boolean;
  checkClickhouseStatus: boolean;
};

const checkOf: (datastores: Datastores) => CheckFunction = (
  datastores: Datastores,
): CheckFunction => {
  return async (): Promise<void> => {
    return await InfrastructureStatus.checkStatusWithRetry({
      ...datastores,
      retryCount: 3,
    });
  };
};

const OPTIONS: StatusAPIOptions = {
  liveCheck: async () => {},
  readyCheck: checkOf({
    checkRedisStatus: true,
    checkPostgresStatus: true,
    checkClickhouseStatus: true,
  }),
  databaseCheck: checkOf({
    checkRedisStatus: false,
    checkPostgresStatus: true,
    checkClickhouseStatus: false,
  }),
  globalCacheCheck: checkOf({
    checkRedisStatus: true,
    checkPostgresStatus: false,
    checkClickhouseStatus: false,
  }),
  analyticsDatabaseCheck: checkOf({
    checkRedisStatus: false,
    checkPostgresStatus: false,
    checkClickhouseStatus: true,
  }),
};

const DEEP_ROUTES: Array<string> = [
  "/status/database",
  "/status/global-cache",
  "/status/analytics-database",
];

type HttpResult = { status: number; body: JSONObject | null };

function get(port: number, path: string): Promise<HttpResult> {
  return new Promise<HttpResult>(
    (resolve: (result: HttpResult) => void, reject: (err: Error) => void) => {
      const request: http.ClientRequest = http.get(
        { host: "127.0.0.1", port, path },
        (response: http.IncomingMessage) => {
          const chunks: Array<Buffer> = [];

          response.on("data", (chunk: Buffer) => {
            chunks.push(chunk);
          });

          response.on("end", () => {
            const raw: string = Buffer.concat(chunks).toString("utf8");
            resolve({
              status: response.statusCode || 0,
              body: raw ? (JSON.parse(raw) as JSONObject) : null,
            });
          });
        },
      );

      request.on("error", reject);
    },
  );
}

describe("StatusAPI probes when a datastore is down", () => {
  let server: http.Server;
  let port: number;
  let pings: {
    postgres: SpyInstance<() => Promise<boolean>>;
    valkey: SpyInstance<() => Promise<boolean>>;
    clickhouse: SpyInstance<() => Promise<boolean>>;
  };
  let logs: {
    debug: SpyInstance<typeof logger.debug>;
    info: SpyInstance<typeof logger.info>;
    warn: SpyInstance<typeof logger.warn>;
    error: SpyInstance<typeof logger.error>;
  };

  beforeAll(async () => {
    const quiet: () => never = (): never => {
      return undefined as never;
    };

    logs = {
      debug: jest.spyOn(logger, "debug").mockImplementation(quiet),
      info: jest.spyOn(logger, "info").mockImplementation(quiet),
      warn: jest.spyOn(logger, "warn").mockImplementation(quiet),
      error: jest.spyOn(logger, "error").mockImplementation(quiet),
    };

    jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);

    pings = {
      postgres: jest.spyOn(PostgresAppInstance, "checkConnnectionStatus"),
      valkey: jest.spyOn(Redis, "checkConnnectionStatus"),
      clickhouse: jest.spyOn(ClickhouseAppInstance, "checkConnnectionStatus"),
    };

    const app: express.Express = express();
    app.use("/", StatusAPI.init(OPTIONS));

    server = http.createServer(app);

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });

    port = (server.address() as AddressInfo).port;
  });

  beforeEach(() => {
    pings.postgres.mockResolvedValue(true);
    pings.valkey.mockResolvedValue(true);
    pings.clickhouse.mockResolvedValue(true);

    // StatusAPI caches each result for five seconds; every test starts cold.
    (
      StatusAPI as unknown as { checkResultCache: InMemoryTTLCache<unknown> }
    ).checkResultCache.clear();
  });

  afterAll(async () => {
    await new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
    });

    jest.restoreAllMocks();
  });

  test("every probe answers 200 while all three datastores are up", async () => {
    for (const path of ["/status/ready", "/status/live", ...DEEP_ROUTES]) {
      const result: HttpResult = await get(port, path);

      expect({ path, ...result }).toEqual({
        path,
        status: 200,
        body: { status: "ok" },
      });
    }
  });

  /*
   * The kubelet probes readiness every ten seconds and a result is kept for
   * five, so every probe runs the check. A healthy one wrote five lines at
   * info a probe, on every pod (#12176).
   */
  describe("what a probe logs (#12176)", () => {
    const firstArguments: (
      spy: SpyInstance<typeof logger.info>,
    ) => Array<unknown> = (
      spy: SpyInstance<typeof logger.info>,
    ): Array<unknown> => {
      return spy.mock.calls.map(
        (call: Parameters<typeof logger.info>): unknown => {
          return call[0];
        },
      );
    };

    beforeEach(() => {
      for (const spy of Object.values(logs)) {
        spy.mockClear();
      }

      pings.postgres.mockClear();
      pings.valkey.mockClear();
      pings.clickhouse.mockClear();
    });

    test("a healthy probe of every route runs its check and writes no line at info, warn or error", async () => {
      for (const path of ["/status/ready", "/status/live", ...DEEP_ROUTES]) {
        expect(await get(port, path)).toEqual({
          status: 200,
          body: { status: "ok" },
        });
      }

      // Each check ran: none of these was answered from a kept result.
      expect(pings.postgres).toHaveBeenCalledTimes(2);
      expect(pings.valkey).toHaveBeenCalledTimes(2);
      expect(pings.clickhouse).toHaveBeenCalledTimes(2);
      expect({
        info: firstArguments(logs.info),
        warn: firstArguments(logs.warn),
        error: firstArguments(logs.error),
      }).toEqual({ info: [], warn: [], error: [] });
    });

    test("a failed readiness probe logs each failed attempt at error, naming the datastore", async () => {
      pings.valkey.mockResolvedValue(false);

      expect(await get(port, "/status/ready")).toEqual({
        status: 500,
        body: { message: "Valkey is not connected" },
      });

      const errors: Array<unknown> = firstArguments(logs.error);

      expect(
        errors.filter((line: unknown): boolean => {
          return typeof line === "string";
        }),
      ).toEqual([
        "Error checking infrastructure status (attempt 1 of 3)",
        "Error checking infrastructure status (attempt 2 of 3)",
        "Error checking infrastructure status (attempt 3 of 3)",
        "Ready check: failed",
      ]);
      // Each attempt's error: every one names Valkey.
      const thrown: Array<string> = errors
        .filter((line: unknown): boolean => {
          return typeof line !== "string";
        })
        .map((line: unknown): string => {
          return (line as Error).message;
        });

      expect(thrown).toEqual([
        "Valkey is not connected",
        "Valkey is not connected",
        "Valkey is not connected",
      ]);
      expect(firstArguments(logs.info)).toEqual([]);
      expect(firstArguments(logs.warn)).toEqual([]);
    });

    /*
     * The last attempt's error was logged three times: by the retry loop that
     * threw it, by the ready check under "Ready check: failed", and by
     * Response.sendErrorResponse, which logs every 5xx it answers with.
     */
    test("a failed probe logs each error once: the attempts it retried, then the one it answers with", async () => {
      pings.valkey.mockResolvedValue(false);

      for (const path of ["/status/ready", "/status/global-cache"]) {
        for (const spy of Object.values(logs)) {
          spy.mockClear();
        }
        (
          StatusAPI as unknown as {
            checkResultCache: InMemoryTTLCache<unknown>;
          }
        ).checkResultCache.clear();

        expect({ path, ...(await get(port, path)) }).toEqual({
          path,
          status: 500,
          body: { message: "Valkey is not connected" },
        });

        const logged: Array<unknown> = firstArguments(logs.error).filter(
          (line: unknown): boolean => {
            return typeof line !== "string";
          },
        );

        // One error an attempt, each a new one, and none of them twice.
        expect({ path, errors: logged.length }).toEqual({ path, errors: 3 });
        expect({ path, distinct: new Set<unknown>(logged).size }).toEqual({
          path,
          distinct: 3,
        });
      }
    });

    /*
     * What a check threw, logged once: an Exception by the answer, which is
     * it; anything else before the answer, which replaces it with a
     * ServerException of the route's own.
     */
    test.each([
      {
        path: "/status/live",
        option: "liveCheck",
        failedLine: ["Live check: failed"],
        replacedWith: "Server is not live",
      },
      {
        path: "/status/database",
        option: "databaseCheck",
        failedLine: [],
        replacedWith: "Database is not ready",
      },
    ])(
      "a failed $path check logs what it threw once, and what isn't an Exception before its answer",
      async ({
        path,
        option,
        failedLine,
        replacedWith,
      }: {
        path: string;
        option: string;
        failedLine: Array<string>;
        replacedWith: string;
      }) => {
        const exception: ServiceUnavailableException =
          new ServiceUnavailableException("The event loop is stuck.");
        const plainError: Error = new Error(
          "A check that threw a plain Error.",
        );
        const thrown: Array<Error> = [exception, plainError];
        let next: number = 0;
        const app: express.Express = express();
        app.use(
          "/",
          StatusAPI.init({
            ...OPTIONS,
            [option]: async (): Promise<void> => {
              throw thrown[next++];
            },
          }),
        );
        const checkServer: http.Server = http.createServer(app);
        await new Promise<void>((resolve: () => void) => {
          checkServer.listen(0, "127.0.0.1", resolve);
        });
        const checkPort: number = (checkServer.address() as AddressInfo).port;

        const probe: () => Promise<{
          result: HttpResult;
          logged: Array<unknown>;
        }> = async (): Promise<{
          result: HttpResult;
          logged: Array<unknown>;
        }> => {
          for (const spy of Object.values(logs)) {
            spy.mockClear();
          }
          (
            StatusAPI as unknown as {
              checkResultCache: InMemoryTTLCache<unknown>;
            }
          ).checkResultCache.clear();

          const result: HttpResult = await get(checkPort, path);

          return { result, logged: firstArguments(logs.error) };
        };

        try {
          // An Exception: the answer is it, and logs it.
          const failed: { result: HttpResult; logged: Array<unknown> } =
            await probe();

          expect(failed.result).toEqual({
            status: 503,
            body: { message: "The event loop is stuck." },
          });
          expect(failed.logged).toEqual([...failedLine, exception]);

          // A plain Error: logged, then the answer that replaces it.
          const replaced: { result: HttpResult; logged: Array<unknown> } =
            await probe();

          expect(replaced.result).toEqual({
            status: 500,
            body: { message: replacedWith },
          });
          expect(replaced.logged.slice(0, failedLine.length + 1)).toEqual([
            ...failedLine,
            plainError,
          ]);
          expect(
            replaced.logged
              .slice(failedLine.length + 1)
              .map((line: unknown): string => {
                return (line as Error).message;
              }),
          ).toEqual([replacedWith]);
        } finally {
          await new Promise<void>((resolve: () => void) => {
            checkServer.close(() => {
              resolve();
            });
          });
        }
      },
    );
  });

  type Outage = {
    datastore: keyof typeof pings;
    message: string;
    deepRoute: string;
  };

  const OUTAGES: Array<Outage> = [
    {
      datastore: "postgres",
      message: "Postgres is not connected",
      deepRoute: "/status/database",
    },
    {
      datastore: "valkey",
      message: "Valkey is not connected",
      deepRoute: "/status/global-cache",
    },
    {
      datastore: "clickhouse",
      message: "Clickhouse is not connected",
      deepRoute: "/status/analytics-database",
    },
  ];

  describe.each(OUTAGES)("with $datastore down", (outage: Outage) => {
    beforeEach(() => {
      pings[outage.datastore].mockResolvedValue(false);
    });

    test("readiness fails and names it", async () => {
      const result: HttpResult = await get(port, "/status/ready");

      expect(result).toEqual({
        status: 500,
        body: { message: outage.message },
      });
    });

    test("liveness still answers 200", async () => {
      const result: HttpResult = await get(port, "/status/live");

      expect(result).toEqual({ status: 200, body: { status: "ok" } });
    });

    test("its own deep check fails and the others answer 200", async () => {
      for (const path of DEEP_ROUTES) {
        const result: HttpResult = await get(port, path);

        expect({ path, ...result }).toEqual(
          path === outage.deepRoute
            ? { path, status: 500, body: { message: outage.message } }
            : { path, status: 200, body: { status: "ok" } },
        );
      }
    });
  });

  describe("graceful shutdown awareness and readiness timeout ceiling (#12028)", () => {
    test("DEFAULT_READY_CHECK_TIMEOUT_MS stays strictly below K8s 5s readinessProbe timeout", () => {
      expect(StatusAPI.DEFAULT_READY_CHECK_TIMEOUT_MS).toBeGreaterThan(0);
      expect(StatusAPI.DEFAULT_READY_CHECK_TIMEOUT_MS).toBeLessThan(5000);
    });

    test("/status/ready immediately returns 503 during GracefulShutdown, bypassing a warm 200 cache entry while /status/live stays 200", async () => {
      // Populate the 5s cache with a healthy 200 readiness response first.
      const beforeShutdown: HttpResult = await get(port, "/status/ready");
      expect(beforeShutdown).toEqual({ status: 200, body: { status: "ok" } });

      const cache: InMemoryTTLCache<unknown> = (
        StatusAPI as unknown as { checkResultCache: InMemoryTTLCache<unknown> }
      ).checkResultCache;
      expect(cache.get("ready")).toBeDefined();

      const shutdownSpy: SpyInstance<() => boolean> = jest
        .spyOn(GracefulShutdown, "isInProgress")
        .mockReturnValue(true);

      try {
        pings.postgres.mockClear();
        pings.valkey.mockClear();

        const duringShutdown: HttpResult = await get(port, "/status/ready");
        expect(duringShutdown).toEqual({
          status: 503,
          body: { message: "Server is shutting down." },
        });

        // Cache entry was invalidated and underlying datastore checks were not run.
        expect(cache.get("ready")).toBeUndefined();
        expect(pings.postgres).not.toHaveBeenCalled();
        expect(pings.valkey).not.toHaveBeenCalled();

        // Liveness probe MUST remain 200 during drain so kubelet does not SIGKILL the pod.
        const liveDuringShutdown: HttpResult = await get(port, "/status/live");
        expect(liveDuringShutdown).toEqual({
          status: 200,
          body: { status: "ok" },
        });
      } finally {
        shutdownSpy.mockRestore();
      }
    });

    test("/status/ready returns 503 if GracefulShutdown starts while a readiness check is already in flight and does not cache ok", async () => {
      let releaseCheck: () => void = () => {};
      let shuttingDown: boolean = false;
      const shutdownSpy: SpyInstance<() => boolean> = jest
        .spyOn(GracefulShutdown, "isInProgress")
        .mockImplementation(() => {
          return shuttingDown;
        });

      const app: express.Express = express();
      app.use(
        "/",
        StatusAPI.init({
          liveCheck: async () => {},
          readyCheck: () => {
            return new Promise<void>((resolve: () => void) => {
              releaseCheck = resolve;
            });
          },
        }),
      );

      const tempServer: http.Server = http.createServer(app);
      await new Promise<void>((resolve: () => void) => {
        tempServer.listen(0, "127.0.0.1", resolve);
      });
      const tempPort: number = (tempServer.address() as AddressInfo).port;

      try {
        const requestPromise: Promise<HttpResult> = get(
          tempPort,
          "/status/ready",
        );

        // Give the route handler a tick to enter readyCheck().
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 20);
        });

        // SIGTERM arrives while readyCheck is still in flight.
        shuttingDown = true;
        releaseCheck();

        const result: HttpResult = await requestPromise;
        expect(result).toEqual({
          status: 503,
          body: { message: "Server is shutting down." },
        });

        const cache: InMemoryTTLCache<unknown> = (
          StatusAPI as unknown as {
            checkResultCache: InMemoryTTLCache<unknown>;
          }
        ).checkResultCache;
        expect(cache.get("ready")).toBeUndefined();
      } finally {
        shutdownSpy.mockRestore();
        await new Promise<void>((resolve: () => void) => {
          tempServer.close(() => {
            resolve();
          });
        });
      }
    });

    test("/status/ready bounds a hanging readyCheck with 503 and caches the failure for subsequent probes", async () => {
      const readyCheck: ReturnType<typeof jest.fn> = jest.fn(() => {
        return new Promise<void>(() => {
          // Simulates a permanently hung readiness check.
        });
      });

      const app: express.Express = express();
      app.use(
        "/",
        StatusAPI.init({
          liveCheck: async () => {},
          readyCheck: readyCheck as () => Promise<void>,
          readyCheckTimeoutMs: 50,
        }),
      );

      const tempServer: http.Server = http.createServer(app);
      await new Promise<void>((resolve: () => void) => {
        tempServer.listen(0, "127.0.0.1", resolve);
      });
      const tempPort: number = (tempServer.address() as AddressInfo).port;

      try {
        const startedAt: number = Date.now();
        const first: HttpResult = await get(tempPort, "/status/ready");
        const firstElapsedMs: number = Date.now() - startedAt;

        expect(first).toEqual({
          status: 503,
          body: { message: "Readiness check timed out." },
        });
        expect(firstElapsedMs).toBeLessThan(500);
        expect(readyCheck).toHaveBeenCalledTimes(1);

        // Second probe within 5s TTL must hit the cached failure immediately.
        const secondStart: number = Date.now();
        const second: HttpResult = await get(tempPort, "/status/ready");
        const secondElapsedMs: number = Date.now() - secondStart;

        expect(second).toEqual({
          status: 503,
          body: { message: "Readiness check timed out." },
        });
        expect(secondElapsedMs).toBeLessThan(50);
        expect(readyCheck).toHaveBeenCalledTimes(1);
      } finally {
        await new Promise<void>((resolve: () => void) => {
          tempServer.close(() => {
            resolve();
          });
        });
      }
    });
  });

  /*
   * #12922: liveness could not fail at all, so a process an uncaught
   * exception left broken was never restarted. It fails now for a state of
   * the process that only a restart ends - and still never for a datastore.
   */
  describe("what fails liveness (#12922)", () => {
    afterEach(() => {
      ProcessLiveness.reset();
    });

    test("with PostgreSQL, Valkey and ClickHouse all down, liveness still answers 200", async () => {
      pings.postgres.mockResolvedValue(false);
      pings.valkey.mockResolvedValue(false);
      pings.clickhouse.mockResolvedValue(false);

      expect((await get(port, "/status/ready")).status).toBe(500);
      expect(await get(port, "/status/live")).toEqual({
        status: 200,
        body: { status: "ok" },
      });
    });

    test("a process still running past the exit after an uncaught exception fails it, saying why, through a warm cache", async () => {
      expect(await get(port, "/status/live")).toEqual({
        status: 200,
        body: { status: "ok" },
      });

      ProcessLiveness.markFatal(
        "the process did not exit within 15 s of an uncaught exception",
      );

      expect(await get(port, "/status/live")).toEqual({
        status: 500,
        body: {
          message:
            "Server is not live: the process did not exit within 15 s of an uncaught exception.",
        },
      });
    });

    test("a queue worker that stopped taking jobs fails it, naming the queue", async () => {
      ProcessLiveness.queueLoopStopped(
        {},
        "the queue worker for Telemetry stopped taking jobs: Connection is closed",
      );

      expect(await get(port, "/status/live")).toEqual({
        status: 500,
        body: {
          message:
            "Server is not live: the queue worker for Telemetry stopped taking jobs: Connection is closed.",
        },
      });
    });
  });
});
