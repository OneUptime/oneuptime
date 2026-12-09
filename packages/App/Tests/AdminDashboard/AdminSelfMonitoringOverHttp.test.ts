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
import fs from "fs";
import { createServer, Server } from "http";
import { AddressInfo } from "net";
import path from "path";

/*
 * MONITOR THIS ONEUPTIME (#12833), over HTTP through the real router:
 * master admins signed in only - never the master API key, as turning it
 * on makes a project whose owner is the person who did - and this process
 * takes the change up before it answers.
 *
 * Master-admin sign-in is a header here; what turning it on makes is
 * SelfMonitoringSetup's, tested on its own.
 */

const ADMIN_ID: string = "6f1d2c3b-4a59-4e6f-8a7b-9c0d1e2f3a4b";

jest.mock("Common/Server/Middleware/MasterAdminAuthorization", () => {
  type Request = { headers: Record<string, string | undefined> };
  type Response = {
    status: (code: number) => { json: (body: unknown) => void };
  };

  // "no-user": a master admin's session the user id cannot be read from.
  const isMasterAdmin: (req: Request) => boolean = (req: Request): boolean => {
    return ["yes", "no-user"].includes(
      req.headers["x-test-master-admin"] || "",
    );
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

import AdminSelfMonitoringRouter, {
  SELF_MONITORING_ENABLED_REQUIRED_MESSAGE,
} from "../../API/AdminSelfMonitoring";
import {
  createExpressApp,
  ExpressApplication,
  ExpressJson,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import SelfMonitoringSetup, {
  SELF_MONITORING_BUSY_MESSAGE,
} from "Common/Server/Utils/SelfMonitoring/SelfMonitoringSetup";
import SelfMonitoringStatusReader from "Common/Server/Utils/SelfMonitoring/SelfMonitoringStatusReader";
import SelfMonitoringWatcher from "Common/Server/Utils/SelfMonitoring/SelfMonitoringWatcher";
import BadDataException from "Common/Types/Exception/BadDataException";
import Exception from "Common/Types/Exception/Exception";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  DEFAULT_SELF_MONITORING_SETTINGS,
  readSelfMonitoringStatus,
  SELF_MONITORING_SETTINGS_ROUTE,
  SelfMonitoringSettings,
  SelfMonitoringStatus,
} from "Common/Types/SelfMonitoring/SelfMonitoring";

interface HttpResult {
  status: number;
  body: JSONObject;
}

const ROUTE: string = `/api${SELF_MONITORING_SETTINGS_ROUTE}`;
const PROJECT_ID: string = ObjectID.generate().toString();

const statusOf: (enabled: boolean) => SelfMonitoringStatus = (
  enabled: boolean,
): SelfMonitoringStatus => {
  return {
    isAvailable: true,
    enabled,
    changedAt: "2026-12-04T10:00:00.000Z",
    changedBy: "Ada Admin",
    project: { id: PROJECT_ID, name: "OneUptime" },
    dashboard: null,
    monitors: [],
    ingestionKey: null,
    isIngestionKeyUsable: enabled,
    services: [{ name: "app", lastSeenAt: null }],
    isEnvironmentEndpointSet: false,
    isTelemetryIngestionDisabled: false,
    heartbeat: { host: null, lastSentAt: null, lastAnswered: null },
  };
};

let httpServer: Server;
let baseUrl: string = "";
let enabled: boolean;
let steps: Array<string>;

const call: (data: {
  method: "GET" | "POST";
  body?: JSONObject;
  as?:
    | "master-admin"
    | "master-admin-without-user"
    | "master-api-key"
    | "nobody";
}) => Promise<HttpResult> = async (data: {
  method: "GET" | "POST";
  body?: JSONObject;
  as?:
    | "master-admin"
    | "master-admin-without-user"
    | "master-api-key"
    | "nobody";
}): Promise<HttpResult> => {
  const as: string = data.as || "master-admin";
  const response: globalThis.Response = await fetch(`${baseUrl}${ROUTE}`, {
    method: data.method,
    headers: {
      "Content-Type": "application/json",
      ...(as === "master-admin" ? { "x-test-master-admin": "yes" } : {}),
      ...(as === "master-admin-without-user"
        ? { "x-test-master-admin": "no-user" }
        : {}),
      ...(as === "master-api-key" ? { "x-test-master-api-key": "key" } : {}),
    },
    ...(data.body ? { body: JSON.stringify(data.body) } : {}),
  });

  return {
    status: response.status,
    body: (await response.json()) as JSONObject,
  };
};

beforeAll(async () => {
  const app: ExpressApplication = createExpressApp();
  app.use(ExpressJson());
  app.use(ROUTE, AdminSelfMonitoringRouter);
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
  enabled = false;
  steps = [];

  const settingsAfter: (on: boolean) => SelfMonitoringSettings = (
    on: boolean,
  ): SelfMonitoringSettings => {
    return { ...DEFAULT_SELF_MONITORING_SETTINGS, enabled: on };
  };

  jest.spyOn(SelfMonitoringSetup, "turnOn").mockImplementation((async (data: {
    userId: ObjectID;
  }) => {
    steps.push(`turnOn by ${data.userId.toString()}`);
    enabled = true;
    return settingsAfter(true);
  }) as never);
  jest.spyOn(SelfMonitoringSetup, "turnOff").mockImplementation((async (data: {
    userId: ObjectID;
  }) => {
    steps.push(`turnOff by ${data.userId.toString()}`);
    enabled = false;
    return settingsAfter(false);
  }) as never);
  jest.spyOn(SelfMonitoringWatcher, "readNow").mockImplementation((async () => {
    steps.push("readNow");
  }) as never);
  jest
    .spyOn(SelfMonitoringStatusReader, "read")
    .mockImplementation((async () => {
      steps.push("read");
      return statusOf(enabled);
    }) as never);

  for (const method of ["info", "debug", "warn", "error"] as const) {
    jest.spyOn(console, method).mockImplementation((): void => {
      return undefined;
    });
  }
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Settings > Monitor This OneUptime, over HTTP", () => {
  test("is mounted where the Admin Dashboard calls it", () => {
    const index: string = fs.readFileSync(
      path.resolve(__dirname, "../../Index.ts"),
      "utf8",
    );

    expect(index).toContain(
      `expressApp.use("${ROUTE}", AdminSelfMonitoringAPI);`,
    );
    // Every App process reads the setting, and sends its own telemetry while it is on.
    expect(index).toContain("SelfMonitoringWatcher.start();");
    expect(index).toMatch(
      /Telemetry\.init\(\{\s*serviceName: APP_NAME,\s*selfMonitoring: true,\s*\}\)/,
    );
  });

  test("shows what it is now", async () => {
    const answer: HttpResult = await call({ method: "GET" });

    expect(answer.status).toBe(200);
    expect(readSelfMonitoringStatus(answer.body)).toEqual(statusOf(false));
    expect(steps).toEqual(["read"]);
  });

  test("turned on by a master admin: set up as them, taken up by this process, then shown", async () => {
    const answer: HttpResult = await call({
      method: "POST",
      body: { enabled: true },
    });

    expect(answer.status).toBe(200);
    expect(readSelfMonitoringStatus(answer.body).enabled).toBe(true);
    expect(steps).toEqual([`turnOn by ${ADMIN_ID}`, "readNow", "read"]);
  });

  test("turned off by a master admin: stopped as them, taken up by this process, then shown", async () => {
    enabled = true;

    const answer: HttpResult = await call({
      method: "POST",
      body: { enabled: false },
    });

    expect(answer.status).toBe(200);
    expect(readSelfMonitoringStatus(answer.body).enabled).toBe(false);
    expect(steps).toEqual([`turnOff by ${ADMIN_ID}`, "readNow", "read"]);
  });

  test.each([
    ["nothing", {}],
    ["a word", { enabled: "true" }],
    ["a number", { enabled: 1 }],
    ["null", { enabled: null }],
  ] as Array<[string, JSONObject]>)(
    "enabled given as %s is refused, and changes nothing",
    async (_name: string, body: JSONObject) => {
      const answer: HttpResult = await call({ method: "POST", body });

      expect(answer.status).toBe(400);
      expect(answer.body["message"]).toBe(
        SELF_MONITORING_ENABLED_REQUIRED_MESSAGE,
      );
      expect(steps).toEqual([]);
    },
  );

  test("another master admin's setup under way is said, and this process is not told of a change", async () => {
    jest
      .spyOn(SelfMonitoringSetup, "turnOn")
      .mockRejectedValue(new BadDataException(SELF_MONITORING_BUSY_MESSAGE));

    const answer: HttpResult = await call({
      method: "POST",
      body: { enabled: true },
    });

    expect(answer.status).toBe(400);
    expect(answer.body["message"]).toBe(SELF_MONITORING_BUSY_MESSAGE);
    expect(steps).toEqual([]);
  });

  test("a master admin whose user cannot be read is refused: the project needs an owner", async () => {
    const answer: HttpResult = await call({
      method: "POST",
      body: { enabled: true },
      as: "master-admin-without-user",
    });

    expect(answer.status).toBe(422);
    expect(steps).toEqual([]);
  });

  test.each([
    ["GET", undefined],
    ["POST", { enabled: true }],
  ] as Array<["GET" | "POST", JSONObject | undefined]>)(
    "%s, to anyone but a master admin signed in, the master API key included",
    async (method: "GET" | "POST", body: JSONObject | undefined) => {
      for (const as of ["nobody", "master-api-key"] as const) {
        const answer: HttpResult = await call({
          method,
          ...(body ? { body } : {}),
          as,
        });

        expect(answer.status).toBe(401);
      }

      expect(steps).toEqual([]);
    },
  );
});
