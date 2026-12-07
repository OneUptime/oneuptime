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
import { createServer, Server } from "http";
import { AddressInfo } from "net";

/*
 * RAISE ONE KIND OF SERVICE'S LOG LEVEL FOR A WHILE (#12835), over HTTP
 * through the real router: master admins signed in only - never the master
 * API key, as DEBUG lines are sensitive - and every raise, and every raise
 * ended early, recorded in OneUptime Health > Instance Logs.
 *
 * Master-admin sign-in is a header here; Valkey is a map.
 */

const ADMIN_ID: string = "6f1d2c3b-4a59-4e6f-8a7b-9c0d1e2f3a4b";

jest.mock("Common/Server/Middleware/MasterAdminAuthorization", () => {
  type Request = { headers: Record<string, string | undefined> };
  type Response = {
    status: (code: number) => { json: (body: unknown) => void };
  };

  const isMasterAdmin: (req: Request) => boolean = (req: Request): boolean => {
    return req.headers["x-test-master-admin"] === "yes";
  };

  return {
    __esModule: true,
    default: {
      isAuthorizedMasterAdminMiddleware: (
        req: Request,
        res: Response,
        next: () => void,
      ): void => {
        if (isMasterAdmin(req)) {
          return next();
        }

        res.status(401).json({ message: "Master admins only." });
      },
      isAuthorizedMasterAdminOrMasterApiKeyMiddleware: (
        req: Request,
        res: Response,
        next: () => void,
      ): void => {
        if (isMasterAdmin(req) || req.headers["x-test-master-api-key"]) {
          return next();
        }

        res.status(401).json({ message: "Master admins only." });
      },
    },
  };
});

jest.mock("Common/Server/Middleware/MasterAdminUser", () => {
  const ObjectIDClass: typeof import("Common/Types/ObjectID").default = (
    jest.requireActual("Common/Types/ObjectID") as {
      default: typeof import("Common/Types/ObjectID").default;
    }
  ).default;

  return {
    __esModule: true,
    readMasterAdminUserId: (req: {
      headers: Record<string, string | undefined>;
    }): unknown => {
      return req.headers["x-test-master-admin"] === "yes"
        ? new ObjectIDClass("6f1d2c3b-4a59-4e6f-8a7b-9c0d1e2f3a4b")
        : undefined;
    },
  };
});

import AdminLogLevelRouter from "../../API/AdminLogLevel";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
} from "Common/Models/DatabaseModels/InstanceHealthLog";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import InstanceHealthLogService from "Common/Server/Services/InstanceHealthLogService";
import {
  createExpressApp,
  ExpressApplication,
  ExpressJson,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import RaisedLogLevelStore from "Common/Server/Utils/RaisedLogLevelStore";
import Exception from "Common/Types/Exception/Exception";
import { JSONObject } from "Common/Types/JSON";

interface HttpResult {
  status: number;
  body: JSONObject;
}

let httpServer: Server;
let baseUrl: string = "";
let valkey: Map<string, string>;
let claims: Set<string>;
let rows: Array<InstanceHealthLog>;

const call: (data: {
  method: "GET" | "POST";
  path?: string;
  body?: JSONObject;
  as?: "master-admin" | "master-api-key" | "nobody";
}) => Promise<HttpResult> = async (data: {
  method: "GET" | "POST";
  path?: string;
  body?: JSONObject;
  as?: "master-admin" | "master-api-key" | "nobody";
}): Promise<HttpResult> => {
  const as: string = data.as || "master-admin";
  const response: globalThis.Response = await fetch(
    `${baseUrl}/api/admin/log-level${data.path || ""}`,
    {
      method: data.method,
      headers: {
        "Content-Type": "application/json",
        ...(as === "master-admin" ? { "x-test-master-admin": "yes" } : {}),
        ...(as === "master-api-key" ? { "x-test-master-api-key": "key" } : {}),
      },
      ...(data.body ? { body: JSON.stringify(data.body) } : {}),
    },
  );

  return {
    status: response.status,
    body: (await response.json()) as JSONObject,
  };
};

beforeAll(async () => {
  const app: ExpressApplication = createExpressApp();
  app.use(ExpressJson());
  app.use("/api/admin/log-level", AdminLogLevelRouter);
  app.use(
    (
      error: Exception,
      _req: ExpressRequest,
      res: ExpressResponse,
      _next: NextFunction,
    ): void => {
      const status: number =
        typeof error.code === "number" && error.code >= 400 && error.code < 600
          ? error.code
          : 500;
      res.status(status).json({ message: error.message });
    },
  );

  httpServer = createServer(app);
  await new Promise<void>((resolve: () => void) => {
    httpServer.listen(0, "127.0.0.1", resolve);
  });
  baseUrl = `http://127.0.0.1:${(httpServer.address() as AddressInfo).port}`;
});

afterAll(async () => {
  await new Promise<void>((resolve: () => void) => {
    httpServer.close((): void => {
      resolve();
    });
  });
});

beforeEach(() => {
  valkey = new Map();
  claims = new Set();
  rows = [];

  jest
    .spyOn(GlobalCache, "getStrings")
    .mockImplementation(
      async (
        _namespace: string,
        keys: Array<string>,
      ): Promise<Array<string | null>> => {
        return keys.map((key: string): string | null => {
          return valkey.get(key) || null;
        });
      },
    );
  jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (_namespace: string, key: string, value: string): Promise<void> => {
        valkey.set(key, value);
      },
    );
  jest
    .spyOn(GlobalCache, "getAndDeleteString")
    .mockImplementation(
      async (_namespace: string, key: string): Promise<string | null> => {
        const value: string | null = valkey.get(key) || null;
        valkey.delete(key);
        return value;
      },
    );
  // Which entry says how a raise went back: the first to claim it.
  jest
    .spyOn(GlobalCache, "setStringIfNotExists")
    .mockImplementation(
      async (namespace: string, key: string): Promise<boolean> => {
        const name: string = `${namespace}-${key}`;

        if (claims.has(name)) {
          return false;
        }

        claims.add(name);
        return true;
      },
    );
  jest
    .spyOn(InstanceHealthLogService, "create")
    .mockImplementation((async (data: {
      data: InstanceHealthLog;
    }): Promise<InstanceHealthLog> => {
      rows.push(data.data);
      return data.data;
    }) as never);

  for (const method of ["info", "debug", "warn", "error"] as const) {
    jest.spyOn(console, method).mockImplementation((): void => {
      return undefined;
    });
  }
});

afterEach(() => {
  RaisedLogLevelStore.stop();
  jest.restoreAllMocks();
});

describe("a master admin raises the worker's level to DEBUG for 15 minutes", () => {
  test("the raise is kept for 15 minutes, listed, and recorded in Instance Logs with who raised it", async () => {
    const raised: HttpResult = await call({
      method: "POST",
      body: { service: "worker", level: "DEBUG", minutes: 15 },
    });

    expect(raised.status).toBe(200);
    const raise: JSONObject = raised.body["raise"] as JSONObject;
    expect(raise).toEqual(
      expect.objectContaining({
        service: "worker",
        level: "DEBUG",
        raisedByUserId: ADMIN_ID,
      }),
    );
    expect(
      Date.parse(String(raise["until"])) -
        Date.parse(String(raise["raisedAt"])),
    ).toBe(15 * 60 * 1000);
    expect(valkey.has("worker")).toBe(true);

    expect(rows).toHaveLength(1);
    expect(rows[0]!.eventType).toBe(InstanceHealthLogEventType.LogLevelRaised);
    expect(rows[0]!.message).toBe(
      `Master admin ${ADMIN_ID} raised the log level of the worker to DEBUG until ${String(raise["until"])}. It goes back to LOG_LEVEL by itself then.`,
    );

    const listed: HttpResult = await call({ method: "GET" });
    expect(listed.status).toBe(200);
    expect(listed.body["raises"]).toEqual([raise]);
  });

  test("ended early, it is gone, and Instance Logs says who ended it", async () => {
    await call({
      method: "POST",
      body: { service: "worker", level: "DEBUG", minutes: 15 },
    });

    const ended: HttpResult = await call({
      method: "POST",
      path: "/end",
      body: { service: "worker" },
    });

    expect(ended.status).toBe(200);
    expect(ended.body["ended"]).toEqual(
      expect.objectContaining({ service: "worker", level: "DEBUG" }),
    );
    expect(valkey.size).toBe(0);
    expect(
      rows.map((row: InstanceHealthLog) => {
        return row.eventType;
      }),
    ).toEqual([
      InstanceHealthLogEventType.LogLevelRaised,
      InstanceHealthLogEventType.LogLevelRaiseEnded,
    ]);
    expect(rows[1]!.message).toContain(`Master admin ${ADMIN_ID} ended`);

    const listed: HttpResult = await call({ method: "GET" });
    expect(listed.body["raises"]).toEqual([]);
  });

  test("with Postgres unreachable, the raise holds all the same, and the server's log says Instance Logs could not record it", async () => {
    jest
      .spyOn(InstanceHealthLogService, "create")
      .mockRejectedValue(new Error("Postgres is away"));
    const errors: Array<unknown> = [];
    jest.spyOn(logger, "error").mockImplementation((message: unknown): void => {
      errors.push(message);
    });

    const raised: HttpResult = await call({
      method: "POST",
      body: { service: "worker", level: "DEBUG", minutes: 15 },
    });

    expect(raised.status).toBe(200);
    expect(valkey.has("worker")).toBe(true);
    expect(errors).toContain(
      "Could not record in OneUptime Health > Instance Logs that the log level of the worker was raised: the server's log above says so.",
    );
  });

  test("ending a level that is not raised records nothing", async () => {
    const ended: HttpResult = await call({
      method: "POST",
      path: "/end",
      body: { service: "app" },
    });

    expect(ended.status).toBe(200);
    expect(ended.body["ended"]).toBeNull();
    expect(rows).toEqual([]);
  });
});

describe("what is refused", () => {
  test.each([
    [
      "longer than 4 hours",
      { service: "worker", level: "DEBUG", minutes: 241 },
    ],
    [
      "a level a raise never takes",
      { service: "worker", level: "TRACE", minutes: 15 },
    ],
    [
      "a service there is none of",
      { service: "everything", level: "DEBUG", minutes: 15 },
    ],
  ])("a raise %s", async (_name: string, body: JSONObject) => {
    const answer: HttpResult = await call({ method: "POST", body });

    expect(answer.status).toBe(400);
    expect(valkey.size).toBe(0);
    expect(rows).toEqual([]);
  });

  test.each([
    ["GET", "", undefined],
    ["POST", "", { service: "worker", level: "DEBUG", minutes: 15 }],
    ["POST", "/end", { service: "worker" }],
  ] as Array<["GET" | "POST", string, JSONObject | undefined]>)(
    "%s %s, to anyone but a master admin signed in, the master API key included",
    async (
      method: "GET" | "POST",
      path: string,
      body: JSONObject | undefined,
    ) => {
      for (const as of ["nobody", "master-api-key"] as const) {
        const answer: HttpResult = await call({
          method,
          path,
          ...(body ? { body } : {}),
          as,
        });

        expect(answer.status).toBe(401);
      }

      expect(valkey.size).toBe(0);
      expect(rows).toEqual([]);
    },
  );
});
