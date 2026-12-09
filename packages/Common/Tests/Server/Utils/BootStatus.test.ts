import BootStatus from "../../../Server/Utils/BootStatus";
import DatastoreWait, {
  Datastore,
} from "../../../Server/Infrastructure/DatastoreWait";
import ClickhouseSchemaSyncWait from "../../../Server/Infrastructure/Postgres/ClickhouseSchemaSyncWait";
import SchemaMigrationWait from "../../../Server/Infrastructure/Postgres/SchemaMigrationWait";
import MigrationProgressLog, {
  MigrationKind,
} from "../../../Server/Utils/Database/MigrationProgressLog";
import MigrationWaitStatus, {
  MigrationWaitPhase,
} from "../../../Server/Utils/Database/MigrationWaitStatus";
import GracefulShutdown from "../../../Server/Utils/GracefulShutdown";
import logger from "../../../Server/Utils/Logger";
import ProcessLiveness from "../../../Server/Utils/ProcessLiveness";
import StartupGate from "../../../Server/Utils/StartupGate";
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
import { DataSource } from "typeorm";

/*
 * #12920: the App listens before it connects to its datastores, and answers
 * its status routes meanwhile. /status/live answers 200, so Kubernetes does
 * not restart it while it waits; /status/ready answers 503 with the datastore
 * it waits for and why; every other route answers "starting". Once
 * StartServer.init has mounted the real routes it hands over, and the
 * middleware steps aside.
 *
 * A real Express app on an ephemeral port, with the middleware mounted
 * first, as BootStatus.start mounts it, and a route after it that stands for
 * what StartServer mounts later.
 */

interface HttpResult {
  status: number;
  headers: http.IncomingHttpHeaders;
  body: string;
}

function send(port: number, method: string, path: string): Promise<HttpResult> {
  return new Promise<HttpResult>(
    (resolve: (result: HttpResult) => void, reject: (err: Error) => void) => {
      const request: http.ClientRequest = http.request(
        { host: "127.0.0.1", port: port, method: method, path: path },
        (response: http.IncomingMessage) => {
          let body: string = "";
          response.setEncoding("utf8");
          response.on("data", (chunk: string) => {
            body += chunk;
          });
          response.on("end", () => {
            resolve({
              status: response.statusCode || 0,
              headers: response.headers,
              body,
            });
          });
        },
      );
      request.on("error", reject);
      request.end();
    },
  );
}

describe("BootStatus over HTTP", () => {
  let server: http.Server;
  let port: number;

  beforeAll(async () => {
    const app: express.Express = express();

    app.use(BootStatus.middleware);

    // What StartServer.init mounts once the datastores are connected.
    app.get("/status/ready", (_req: express.Request, res: express.Response) => {
      res.json({ status: "real ready route" });
    });

    server = http.createServer(app);
    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    port = (server.address() as AddressInfo).port;
  });

  afterAll(async () => {
    await new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
    });
  });

  beforeEach(() => {
    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }

    StartupGate.reset();
    DatastoreWait.reset();
    // As BootStatus.start does, without listening on the App's own port.
    DatastoreWait.waitAtBoot({
      datastores: [Datastore.Postgres, Datastore.Valkey, Datastore.ClickHouse],
      env: {},
    });
    (BootStatus as unknown as { isAnsweringNow: boolean }).isAnsweringNow =
      true;
    (BootStatus as unknown as { appName: string }).appName = "api";
  });

  afterEach(() => {
    BootStatus.reset();
    DatastoreWait.reset();
    MigrationWaitStatus.reset();
    jest.restoreAllMocks();
  });

  test("/status/live answers 200 while the datastores are connected, also under the app's prefix", async () => {
    for (const path of ["/status/live", "/api/status/live", "/status"]) {
      const result: HttpResult = await send(port, "GET", path);

      expect({ path, status: result.status }).toEqual({ path, status: 200 });
      expect(JSON.parse(result.body)).toEqual({ status: "ok" });
    }
  });

  // #12922: as StatusAPI answers it once it has taken over.
  test("/status/live fails for a process still running past its exit after an uncaught exception, and /status does not", async () => {
    ProcessLiveness.markFatal(
      "the process did not exit within 15 s of an uncaught exception",
    );

    try {
      const live: HttpResult = await send(port, "GET", "/status/live");

      expect(live.status).toBe(500);
      expect(JSON.parse(live.body)).toEqual({
        error:
          "Server is not live: the process did not exit within 15 s of an uncaught exception.",
      });
      expect((await send(port, "GET", "/status")).status).toBe(200);
    } finally {
      ProcessLiveness.reset();
    }
  });

  test("/status/ready answers 503 with the datastore it waits for, and why", async () => {
    jest.spyOn(Sleep, "sleep").mockImplementation(() => {
      // Never settles: the wait stays in its pause.
      return new Promise<void>(() => {});
    });

    // ClickHouse refuses, and the wait pauses before its next round.
    void DatastoreWait.connect({
      datastore: Datastore.ClickHouse,
      target: "clickhouse:8123",
      attempt: async (): Promise<void> => {
        throw Object.assign(new Error("connect ECONNREFUSED 10.0.0.9:8123"), {
          code: "ECONNREFUSED",
        });
      },
    });

    for (let tick: number = 0; tick < 10; tick++) {
      await Promise.resolve();
    }

    const result: HttpResult = await send(port, "GET", "/status/ready");
    const body: Record<string, unknown> = JSON.parse(result.body);

    expect(result.status).toBe(503);
    expect(result.headers["retry-after"]).toBe("5");
    expect(result.headers["cache-control"]).toBe("no-store");
    expect(body).toEqual({
      error: "Waiting for ClickHouse at clickhouse:8123: connection refused.",
      waitingFor: "clickhouse",
      reason: "connection refused",
      since: expect.any(String),
    });
    expect(Number.isNaN(Date.parse(body["since"] as string))).toBe(false);
  });

  /*
   * #12924: the schema migrations run inside the PostgreSQL connect, before
   * the App is ready. An upgrade's may take minutes: /status/ready says
   * which one runs and for how long, not that it waits for PostgreSQL.
   */
  test("/status/ready names the migration being applied and how long it has run, not the PostgreSQL connect it runs in", async () => {
    // The connect the migrations run in: it does not end while they run.
    void DatastoreWait.connect({
      datastore: Datastore.Postgres,
      target: "postgres:5432",
      attempt: (): Promise<void> => {
        return new Promise<void>(() => {});
      },
    });

    let nowMs: number = Date.parse("2026-12-04T10:00:00.000Z");
    const progress: MigrationProgressLog = new MigrationProgressLog({
      kind: MigrationKind.Schema,
      total: 12,
      now: (): number => {
        return nowMs;
      },
    });

    try {
      progress.started({ name: "AddFooIndex1809230000000", index: 3 });
      nowMs += 4 * 60 * 1000 + 30 * 1000;

      const result: HttpResult = await send(port, "GET", "/status/ready");

      expect(result.status).toBe(503);
      expect(result.headers["retry-after"]).toBe("5");
      expect(JSON.parse(result.body)).toEqual({
        error:
          "Applying schema migration AddFooIndex1809230000000 (3 of 12), 4m30s so far. The app is ready once its migrations are done: restarting it rolls this one back, and the next start runs it again.",
        waitingFor: null,
        phase: "migrating",
        migration: "AddFooIndex1809230000000",
        since: "2026-12-04T10:00:00.000Z",
      });

      // Done: what it waits for next, here the rest of the connect.
      progress.finished("AddFooIndex1809230000000");

      const after: Record<string, unknown> = JSON.parse(
        (await send(port, "GET", "/status/ready")).body,
      );

      expect(after["waitingFor"]).toBe(Datastore.Postgres);
      expect(after["phase"]).toBeUndefined();
    } finally {
      progress.stop();
    }
  });

  /*
   * #13078: a pod that leaves the migrations to the migrate Job holds its
   * start until the Job has applied them, inside the PostgreSQL connect.
   * PostgreSQL answers meanwhile: /status/ready names the migrations it
   * waits for, and since when, not that it connects to PostgreSQL.
   */
  test("/status/ready names the schema migrations a pod waits for the migrate Job to apply, not the PostgreSQL connect they are waited for in", async () => {
    let nowMs: number = Date.parse("2026-12-04T10:00:00.000Z");
    const pending: Array<string> = [
      "AddArchiveToMoreResources1797200000000",
      "AddLlmLogProjectCreatedAtIndex1798300000000",
      "AddFooIndex1809230000000",
    ];

    jest.spyOn(Date, "now").mockImplementation((): number => {
      return nowMs;
    });
    jest
      .spyOn(SchemaMigrationWait, "getPendingMigrationNames")
      .mockResolvedValue(pending);
    jest
      .spyOn(SchemaMigrationWait, "getKnownMigrationNames")
      .mockResolvedValue(["InitialMigration1717678334852", ...pending]);

    // The Job takes its time: each pause of the wait lasts until the test ends.
    const pauses: Array<() => void> = [];
    jest.spyOn(Sleep, "sleep").mockImplementation((): Promise<void> => {
      return new Promise<void>((resolve: () => void) => {
        pauses.push(resolve);
      });
    });

    // The connect the wait runs in: PostgreSQL answered, the migrations are not applied.
    void DatastoreWait.connect({
      datastore: Datastore.Postgres,
      target: "postgres:5432",
      attempt: async (): Promise<void> => {
        await SchemaMigrationWait.waitForPendingMigrations(
          {} as unknown as DataSource,
          {
            timeoutInMs: 15 * 60 * 1000,
            pollIntervalInMs: 5 * 1000,
            logIntervalInMs: 60 * 1000,
          },
        );
      },
    });

    for (let tick: number = 0; tick < 20 && pauses.length === 0; tick++) {
      await Promise.resolve();
    }

    expect(pauses).toHaveLength(1);
    nowMs += 2 * 60 * 1000;

    const result: HttpResult = await send(port, "GET", "/status/ready");

    expect(result.status).toBe(503);
    expect(result.headers["retry-after"]).toBe("5");
    expect(JSON.parse(result.body)).toEqual({
      error:
        "Waiting for 3 schema migrations to be applied, 2m00s so far: AddArchiveToMoreResources1797200000000, AddLlmLogProjectCreatedAtIndex1798300000000, AddFooIndex1809230000000. This process does not apply them itself (RUN_DATABASE_MIGRATIONS_ON_BOOT=false): in the Helm chart the migrate Job does, and its log says how they go.",
      waitingFor: null,
      phase: "waitingForMigrations",
      pending: pending,
      pendingCount: 3,
      since: "2026-12-04T10:00:00.000Z",
    });
  });

  test("/status/ready says when which schema migrations are applied could not be read, with the list read before, if any", () => {
    const nowMs: number = Date.parse("2026-12-04T10:00:45.000Z");

    jest.spyOn(Date, "now").mockReturnValue(nowMs);
    MigrationWaitStatus.set({
      phase: MigrationWaitPhase.SchemaMigrations,
      pending: null,
      readError: "Connection terminated unexpectedly",
      since: new Date(nowMs - 45 * 1000),
    });

    expect(BootStatus.getNotReadyAnswer()).toEqual({
      error:
        "Waiting for the schema migrations to be applied, 45s so far: which ones are applied could not be read (Connection terminated unexpectedly). This process does not apply them itself (RUN_DATABASE_MIGRATIONS_ON_BOOT=false): in the Helm chart the migrate Job does, and its log says how they go.",
      waitingFor: null,
      phase: "waitingForMigrations",
      pending: null,
      since: "2026-12-04T10:00:00.000Z",
    });

    MigrationWaitStatus.set({
      phase: MigrationWaitPhase.SchemaMigrations,
      pending: ["AddFooIndex1809230000000"],
      readError: "Connection terminated unexpectedly",
      since: new Date(nowMs - 45 * 1000),
    });

    expect(BootStatus.getNotReadyAnswer().error).toBe(
      "Waiting for 1 schema migration to be applied, 45s so far: AddFooIndex1809230000000. The last read of which ones are applied failed: Connection terminated unexpectedly. This process does not apply them itself (RUN_DATABASE_MIGRATIONS_ON_BOOT=false): in the Helm chart the migrate Job does, and its log says how they go.",
    );
  });

  // A new database: every migration this code has, over a thousand.
  test("/status/ready names the first schema migrations and counts them all, not every name", () => {
    const pending: Array<string> = Array.from(
      { length: 25 },
      (_value: unknown, index: number): string => {
        return `Migration${String(index + 1).padStart(2, "0")}`;
      },
    );

    const nowMs: number = Date.parse("2026-12-04T10:00:10.000Z");

    jest.spyOn(Date, "now").mockReturnValue(nowMs);
    MigrationWaitStatus.set({
      phase: MigrationWaitPhase.SchemaMigrations,
      pending: pending,
      since: new Date(nowMs - 10 * 1000),
    });

    const answer: ReturnType<typeof BootStatus.getNotReadyAnswer> =
      BootStatus.getNotReadyAnswer();

    expect(answer.pending).toEqual(pending.slice(0, 20));
    expect(answer.pendingCount).toBe(25);
    expect(answer.error).toContain(
      "Waiting for 25 schema migrations to be applied, 10s so far: Migration01, Migration02, Migration03, Migration04, Migration05 and 20 more.",
    );
  });

  test("/status/ready names one schema migration in the singular", () => {
    const nowMs: number = Date.parse("2026-12-04T10:00:05.000Z");

    jest.spyOn(Date, "now").mockReturnValue(nowMs);
    MigrationWaitStatus.set({
      phase: MigrationWaitPhase.SchemaMigrations,
      pending: ["AddFooIndex1809230000000"],
      since: new Date(nowMs - 5 * 1000),
    });

    expect(BootStatus.getNotReadyAnswer().error).toBe(
      "Waiting for 1 schema migration to be applied, 5s so far: AddFooIndex1809230000000. This process does not apply them itself (RUN_DATABASE_MIGRATIONS_ON_BOOT=false): in the Helm chart the migrate Job does, and its log says how they go.",
    );
  });

  test("/status/ready then names the migrate Job's sync of ClickHouse's schema, while a pod waits for it", async () => {
    let nowMs: number = Date.parse("2026-12-04T10:00:00.000Z");

    jest.spyOn(Date, "now").mockImplementation((): number => {
      return nowMs;
    });
    jest.spyOn(Sleep, "sleep").mockImplementation((): Promise<void> => {
      return new Promise<void>(() => {});
    });

    // A run of this release's migrate Job is running, and has not synced ClickHouse yet.
    const dataSource: DataSource = {
      query: async (sql: string): Promise<Array<unknown>> => {
        return sql.includes("to_regclass")
          ? [{ exists: true }]
          : [{ running: 1, synced: 0 }];
      },
    } as unknown as DataSource;

    void ClickhouseSchemaSyncWait.waitForSync(
      dataSource,
      {
        timeoutInMs: 10 * 60 * 1000,
        pollIntervalInMs: 5 * 1000,
        logIntervalInMs: 60 * 1000,
      },
      "18.4.0",
    );

    for (let tick: number = 0; tick < 20; tick++) {
      await Promise.resolve();
    }

    nowMs += 30 * 1000;

    expect(BootStatus.getNotReadyAnswer()).toEqual({
      error:
        "Waiting for the migrate Job to sync ClickHouse's schema for 18.4.0, 30s so far: what this release adds to ClickHouse fails until then. The Job's log says how it goes.",
      waitingFor: null,
      phase: "waitingForClickhouseSchema",
      since: "2026-12-04T10:00:00.000Z",
    });
  });

  // #13078: a round that failed before PostgreSQL came up is over once a later round connects.
  test("/status/ready says it connects again, not why an earlier round failed, once a later round is under way", async () => {
    jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);

    let rounds: number = 0;

    void DatastoreWait.connect({
      datastore: Datastore.Postgres,
      target: "postgres:5432",
      attempt: (): Promise<void> => {
        rounds++;

        if (rounds === 1) {
          return Promise.reject(
            Object.assign(new Error("connect ECONNREFUSED 10.0.0.9:5432"), {
              code: "ECONNREFUSED",
            }),
          );
        }

        // Connected: what follows the connect takes its time.
        return new Promise<void>(() => {});
      },
    });

    for (let tick: number = 0; tick < 20 && rounds < 2; tick++) {
      await Promise.resolve();
    }

    expect(rounds).toBe(2);
    expect(BootStatus.getNotReadyAnswer()).toEqual({
      error: "Waiting for PostgreSQL at postgres:5432: connecting.",
      waitingFor: Datastore.Postgres,
      reason: "connecting",
      since: expect.any(String),
    });
  });

  test("/status/ready answers 503 'starting' between the datastores", async () => {
    const result: HttpResult = await send(port, "GET", "/api/status/ready");

    expect(result.status).toBe(503);
    expect(JSON.parse(result.body)).toEqual({
      error: StartupGate.getStartingMessage(),
      waitingFor: null,
    });
  });

  test("/status/ready says so once a shutdown has begun", async () => {
    jest.spyOn(GracefulShutdown, "isInProgress").mockReturnValue(true);

    const result: HttpResult = await send(port, "GET", "/status/ready");

    expect(result.status).toBe(503);
    expect(JSON.parse(result.body)).toEqual({
      error: "Server is shutting down.",
      waitingFor: null,
    });
  });

  test("every other route answers 'starting', 503 with Retry-After", async () => {
    const result: HttpResult = await send(port, "POST", "/otlp/v1/logs");

    expect(result.status).toBe(503);
    expect(result.headers["retry-after"]).toBe(
      String(StartupGate.RETRY_AFTER_SECONDS),
    );
    expect(JSON.parse(result.body)).toEqual({
      error: StartupGate.getStartingMessage(),
    });
  });

  test("after the hand-over, the routes StartServer mounted answer, and the boot wait is over", async () => {
    expect(DatastoreWait.isWaitingUntilConnected(Datastore.ClickHouse)).toBe(
      true,
    );

    BootStatus.handOver();

    const result: HttpResult = await send(port, "GET", "/status/ready");

    expect(result.status).toBe(200);
    expect(JSON.parse(result.body)).toEqual({ status: "real ready route" });
    expect(BootStatus.isAnswering()).toBe(false);
    expect(DatastoreWait.isWaitingUntilConnected(Datastore.ClickHouse)).toBe(
      false,
    );
  });
});
