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
import AdminHealthRouter from "../../API/AdminHealth";
import {
  getDeliveryBundle,
  readDeliveryFacts,
} from "../../API/AdminHealthDelivery";
import Redis from "Common/Server/Infrastructure/Redis";
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import UserMiddleware, {
  RequestSession,
} from "Common/Server/Middleware/UserAuthorization";
import {
  createExpressApp,
  ExpressApplication,
  ExpressJson,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import NotificationDeliveryLedger, {
  NotificationDeliveryLedgerRecord,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryLedger";
import FakeNotificationDeliveryValkey from "Common/Tests/Server/TestingUtils/Redis/FakeNotificationDeliveryValkey";
import Exception from "Common/Types/Exception/Exception";
import { JSONObject } from "Common/Types/JSON";
import {
  NotificationDeliveryBundle,
  NotificationDeliveryLedgerChannel,
  NotificationDeliveryLedgerConfig,
  NotificationDeliveryLedgerOutcome,
} from "Common/Types/NotificationDelivery/NotificationDeliveryLedger";
import ObjectID from "Common/Types/ObjectID";

/*
 * GET /api/admin/health/delivery (#12948): how every project's
 * notifications went in the last hour and the last 24 hours, by channel,
 * and why they failed - each reason with what it means and its provider's
 * page - counted in Valkey as each was sent, so it needs no OpenTelemetry
 * exporter. For OneUptime Health's Delivery page, on every edition.
 *
 * Real HTTP through the real AdminHealth router and the real master-admin
 * middleware, with the session it reads and Valkey stood in for:
 *
 *   - only a master admin's own session reaches it;
 *   - the counts come by channel, the projects a failure affects apart by
 *     whose settings sent it, each reason described;
 *   - counts that could not be read say so, never that nothing failed;
 *   - the support bundle keeps the last 24 hours by the hour, and Admin
 *     Health's reader throws when it cannot read, so its check is said not
 *     to have run.
 */

type RouteLayer = {
  route?: {
    path: string;
    methods: Record<string, boolean>;
    stack: Array<{ handle: unknown }>;
  };
};

const PROJECT_A: string = "d1e10000-0000-4000-8000-00000000000a";
const PROJECT_B: string = "d1e10000-0000-4000-8000-00000000000b";

const BUNDLE_NOW: Date = new Date("2026-12-04T10:30:00.000Z");

let valkey: FakeNotificationDeliveryValkey;
let httpServer: Server;
let baseUrl: string = "";

const signInAs: (requestSession: RequestSession) => void = (
  requestSession: RequestSession,
): void => {
  jest
    .spyOn(UserMiddleware, "readRequestSession")
    .mockResolvedValue(requestSession);
};

const masterAdmin: (isMasterAdmin: boolean) => RequestSession = (
  isMasterAdmin: boolean,
): RequestSession => {
  return {
    kind: "user",
    session: {
      userId: ObjectID.generate(),
      email: "admin@example.com",
      name: "Admin",
      isMasterAdmin,
    },
  } as unknown as RequestSession;
};

const get: () => Promise<{
  status: number;
  body: JSONObject;
}> = async (): Promise<{ status: number; body: JSONObject }> => {
  const response: globalThis.Response = await fetch(
    `${baseUrl}/api/admin/health/delivery`,
    { method: "GET" },
  );

  return {
    status: response.status,
    body: (await response.json()) as JSONObject,
  };
};

// Counts `times` messages, as each sender's record does.
async function count(
  times: number,
  record: NotificationDeliveryLedgerRecord,
): Promise<void> {
  for (let index: number = 0; index < times; index++) {
    await NotificationDeliveryLedger.write(record);
  }
}

function findChannel(body: JSONObject, channel: string): JSONObject {
  return (body["channels"] as unknown as Array<JSONObject>).find(
    (entry: JSONObject): boolean => {
      return entry["channel"] === channel;
    },
  )!;
}

beforeAll(async () => {
  const app: ExpressApplication = createExpressApp();
  app.use(ExpressJson());
  app.use("/api/admin/health", AdminHealthRouter);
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
  valkey = new FakeNotificationDeliveryValkey();
  jest.spyOn(Redis, "getClient").mockReturnValue(valkey as never);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  jest.spyOn(logger, "warn").mockImplementation((): void => {
    return undefined;
  });
  jest.spyOn(logger, "debug").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("who may read how notifications went", () => {
  test("the route takes a master admin's session only, never the master API key", () => {
    const layers: Array<RouteLayer> = (
      AdminHealthRouter as unknown as { stack: Array<RouteLayer> }
    ).stack.filter((layer: RouteLayer): boolean => {
      return layer.route?.path === "/delivery";
    });

    expect(layers).toHaveLength(1);
    expect(layers[0]?.route?.methods).toEqual({ get: true });
    expect(layers[0]?.route?.stack[0]?.handle).toBe(
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
    );
  });

  test("a user who is not a master admin is refused, and nothing is read", async () => {
    signInAs(masterAdmin(false));

    const result: { status: number; body: JSONObject } = await get();

    expect(result.status).toBe(422);
    expect(valkey.execs).toBe(0);
  });
});

describe("how every project's notifications went", () => {
  test("by channel, the projects a failure affects apart by whose settings sent it, each reason with what it means and its page", async () => {
    const sms: NotificationDeliveryLedgerRecord = {
      channel: NotificationDeliveryLedgerChannel.SMS,
      config: NotificationDeliveryLedgerConfig.Server,
      isOnCallPage: true,
      outcome: NotificationDeliveryLedgerOutcome.Failed,
      reason: "twilio:20003",
      projectId: PROJECT_A,
    };

    await count(10, sms);
    await count(2, {
      ...sms,
      outcome: NotificationDeliveryLedgerOutcome.Sent,
      reason: "",
    });
    await count(3, {
      ...sms,
      channel: NotificationDeliveryLedgerChannel.Email,
      config: NotificationDeliveryLedgerConfig.Project,
      reason: "smtp:535",
      projectId: PROJECT_B,
    });
    signInAs(masterAdmin(true));

    const result: { status: number; body: JSONObject } = await get();

    expect(result.status).toBe(200);
    expect(result.body["isChecked"]).toBe(true);
    expect(findChannel(result.body, "sms")["lastHour"]).toEqual({
      counts: {
        sent: 2,
        failed: 10,
        notSent: 0,
        delivered: 0,
        undelivered: 0,
        answered: 0,
        notAnswered: 0,
      },
      successPercent: (2 / 12) * 100,
    });
    expect(findChannel(result.body, "sms")["projectsAffected"]).toEqual({
      lastHour: { server: 1, project: 0 },
      lastDay: { server: 1, project: 0 },
    });
    expect(findChannel(result.body, "email")["projectsAffected"]).toEqual({
      lastHour: { server: 0, project: 1 },
      lastDay: { server: 0, project: 1 },
    });
    expect(result.body["reasons"]).toEqual([
      {
        channel: "sms",
        config: "server",
        reason: "twilio:20003",
        label: "Twilio 20003",
        meaning: "Twilio did not accept the account's credentials.",
        url: "https://www.twilio.com/docs/api/errors/20003",
        lastHour: 10,
        lastDay: 10,
      },
      {
        channel: "email",
        config: "project",
        reason: "smtp:535",
        label: "SMTP 535",
        meaning: "The mail server did not accept the username or the password.",
        url: "/docs/emails/smtp#troubleshooting",
        lastHour: 3,
        lastDay: 3,
      },
    ]);
    // A project is counted, never named: not even by its id.
    expect(JSON.stringify(result.body)).not.toContain("d1e10000");
  });

  test("a failure that says no code is listed without one", async () => {
    await count(1, {
      channel: NotificationDeliveryLedgerChannel.Push,
      config: NotificationDeliveryLedgerConfig.Server,
      isOnCallPage: true,
      outcome: NotificationDeliveryLedgerOutcome.Failed,
      reason: "",
    });
    signInAs(masterAdmin(true));

    const result: { status: number; body: JSONObject } = await get();

    expect(result.body["reasons"]).toEqual([
      expect.objectContaining({
        channel: "push",
        reason: "",
        label: "",
        meaning: null,
        url: null,
      }),
    ]);
  });

  test("counts that could not be read say so, never that nothing failed", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    signInAs(masterAdmin(true));

    const result: { status: number; body: JSONObject } = await get();

    expect(result.status).toBe(200);
    expect(result.body["isChecked"]).toBe(false);
    expect(result.body["channels"]).toEqual([]);
    expect(result.body["reasons"]).toEqual([]);
  });
});

describe("the support bundle and Admin Health", () => {
  test("the support bundle keeps the last 24 hours by the hour, and none when they could not be read", async () => {
    await count(4, {
      channel: NotificationDeliveryLedgerChannel.Call,
      config: NotificationDeliveryLedgerConfig.Server,
      isOnCallPage: true,
      outcome: NotificationDeliveryLedgerOutcome.Failed,
      reason: "twilio:21215",
      projectId: PROJECT_A,
      at: BUNDLE_NOW,
    });

    const bundle: NotificationDeliveryBundle =
      await getDeliveryBundle(BUNDLE_NOW);

    expect(bundle.isChecked).toBe(true);
    expect(bundle.hours).toHaveLength(24);
    expect(bundle.hours[23]!.counts).toEqual([
      {
        channel: "call",
        config: "server",
        isOnCallPage: true,
        outcome: "failed",
        reason: "twilio:21215",
        count: 4,
      },
    ]);

    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    const unread: NotificationDeliveryBundle = await getDeliveryBundle();

    expect(unread.isChecked).toBe(false);
    expect(unread.hours).toEqual([]);
  });

  test("Admin Health's reader throws when the counts could not be read, so its check is said not to have run", async () => {
    await expect(readDeliveryFacts()).resolves.toMatchObject({
      onCallFailuresLastHour: [],
      policyRunsNotStartedLastHour: 0,
    });

    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    await expect(readDeliveryFacts()).rejects.toThrow(
      "Valkey did not answer with the notification counts.",
    );
  });
});
