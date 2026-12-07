import BootStatus from "../../../Server/Utils/BootStatus";
import DatastoreWait, {
  Datastore,
} from "../../../Server/Infrastructure/DatastoreWait";
import MigrationProgressLog, {
  MigrationKind,
} from "../../../Server/Utils/Database/MigrationProgressLog";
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
