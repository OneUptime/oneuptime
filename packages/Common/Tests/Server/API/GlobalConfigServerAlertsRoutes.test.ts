jest.mock("../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: jest.fn(),
      isConnected: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

import GlobalConfigAPI from "../../../Server/API/GlobalConfigAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import UserService from "../../../Server/Services/UserService";
import ServerAlertReachReader from "../../../Server/Utils/ServerAlerts/ServerAlertReachReader";
import ServerAlertTest from "../../../Server/Utils/ServerAlerts/ServerAlertTest";
import ServerAlertToldReader from "../../../Server/Utils/ServerAlerts/ServerAlertToldReader";
import { ExpressRouter } from "../../../Server/Utils/Express";
import { expressErrorHandler } from "../../../Server/Utils/StartServer";
import User from "../../../Models/DatabaseModels/User";
import Email from "../../../Types/Email";
import { JSONObject } from "../../../Types/JSON";
import JSONWebTokenData from "../../../Types/JsonWebTokenData";
import ObjectID from "../../../Types/ObjectID";
import { ServerAlertReach } from "../../../Types/ServerSending/ServerAlertReach";
import {
  ServerAlertChannel,
  ServerAlertCondition,
  ServerAlertSubject,
} from "../../../Types/ServerSending/ServerAlerts";
import { ServerAlertToldRow } from "../../../Types/ServerSending/ServerAlertsAnswer";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import express from "express";
import http from "http";
import { AddressInfo } from "net";
import timers from "timers";

// jsdom has no setImmediate, and Express needs it.
if (
  typeof (globalThis as unknown as { setImmediate?: unknown }).setImmediate !==
  "function"
) {
  (globalThis as unknown as { setImmediate: unknown }).setImmediate =
    timers.setImmediate;
}

/*
 * THE OUTAGE NOTIFICATIONS CARD'S ROUTES, OVER HTTP (#12787).
 *
 * GET /global-config/server-alerts answers whom outage notifications reach
 * now - null when that could not be read, never "nobody" - and POST
 * /global-config/server-alerts/test sends a test through every way chosen,
 * the master admins' own email to the admin who pressed it alone. Master
 * admins only: anyone else is refused before anything is read or sent.
 */

const ROUTE: string = "/api/global-config/server-alerts";
const TEST_ROUTE: string = "/api/global-config/server-alerts/test";
const ADA: string = "a1a1a1a1-0000-4000-8000-000000000001";

// What each subject last told (#12788), as ServerAlertToldReader reads it.
const TOLD: Array<ServerAlertToldRow> = [
  {
    subject: ServerAlertSubject.Backups,
    told: ServerAlertCondition.Failing,
    toldAt: "2026-12-04T09:00:00.000Z",
    channels: [ServerAlertChannel.Push, ServerAlertChannel.MasterAdmins],
  },
  {
    subject: ServerAlertSubject.HealthFindings,
    told: null,
    toldAt: null,
    channels: [],
  },
];

const REACH: ServerAlertReach = {
  push: {
    isOn: true,
    canSend: true,
    reaches: true,
    devices: 2,
    masterAdminsWithDevices: 1,
    masterAdmins: 1,
  },
  sms: { isOn: false, canSend: true, reaches: false },
  adminNotificationEmail: { isOn: false, canSend: true, reaches: false },
  masterAdminsEmail: {
    isOn: true,
    canSend: true,
    reaches: true,
    masterAdmins: 1,
  },
  reachesWhenEmailFails: true,
};

interface HttpResult {
  status: number;
  body: JSONObject | null;
}

function request(data: {
  port: number;
  path: string;
  method: "GET" | "POST";
}): Promise<HttpResult> {
  return new Promise<HttpResult>(
    (resolve: (result: HttpResult) => void, reject: (e: Error) => void) => {
      const payload: string = "{}";
      const outgoing: http.ClientRequest = http.request(
        {
          host: "127.0.0.1",
          port: data.port,
          path: data.path,
          method: data.method,
          headers: {
            "content-type": "application/json",
            "content-length": Buffer.byteLength(payload),
          },
        },
        (response: http.IncomingMessage) => {
          const chunks: Array<Buffer> = [];

          response.on("data", (chunk: Buffer) => {
            chunks.push(chunk);
          });

          response.on("end", () => {
            const raw: string = Buffer.concat(chunks).toString("utf8");
            let body: JSONObject | null = null;

            try {
              body = raw ? (JSON.parse(raw) as JSONObject) : null;
            } catch {
              body = null;
            }

            resolve({ status: response.statusCode || 0, body });
          });
        },
      );

      outgoing.on("error", reject);
      outgoing.write(payload);
      outgoing.end();
    },
  );
}

function session(isMasterAdmin: boolean): JSONWebTokenData {
  return {
    userId: new ObjectID(ADA),
    email: new Email("ada@example.test"),
    isMasterAdmin: isMasterAdmin,
    isGlobalLogin: true,
  } as JSONWebTokenData;
}

describe("the Outage Notifications card's routes, over HTTP", () => {
  let server: http.Server;
  let port: number;
  let reachRead: jest.SpyInstance;
  let toldRead: jest.SpyInstance;
  let testSend: jest.SpyInstance;
  let userRead: jest.SpyInstance;

  beforeAll(async () => {
    const app: express.Express = express();
    app.use(express.json());
    const router: ExpressRouter = express.Router();
    router.use(new GlobalConfigAPI().getRouter());
    app.use("/api", router);
    app.use(expressErrorHandler);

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
    reachRead = jest
      .spyOn(ServerAlertReachReader, "read")
      .mockResolvedValue(REACH);
    toldRead = jest
      .spyOn(ServerAlertToldReader, "read")
      .mockResolvedValue(TOLD);
    testSend = jest.spyOn(ServerAlertTest, "send").mockResolvedValue([
      { channel: ServerAlertChannel.Push, took: true, said: null },
      {
        channel: ServerAlertChannel.MasterAdmins,
        took: false,
        said: "Your account has no email address.",
      },
    ]);
    userRead = jest
      .spyOn(UserService, "findOneById")
      .mockImplementation(async (): Promise<User> => {
        const user: User = new User();
        user.email = new Email("ada@example.test");
        return user;
      });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("anyone but a master admin is refused, and nothing is read or sent", async () => {
    for (const [kind, isMasterAdmin] of [
      ["none", false],
      ["user", false],
    ] as Array<["none" | "user", boolean]>) {
      jest
        .spyOn(UserMiddleware, "readRequestSession")
        .mockResolvedValue(
          kind === "none"
            ? { kind: "none" }
            : { kind: "user", session: session(isMasterAdmin) },
        );

      for (const [path, method] of [
        [ROUTE, "GET"],
        [TEST_ROUTE, "POST"],
      ] as Array<[string, "GET" | "POST"]>) {
        const result: HttpResult = await request({
          port: port,
          path: path,
          method: method,
        });

        expect(result.status).toBeGreaterThanOrEqual(400);
        expect(result.status).toBeLessThan(500);
      }
    }

    expect(reachRead).not.toHaveBeenCalled();
    expect(toldRead).not.toHaveBeenCalled();
    expect(testSend).not.toHaveBeenCalled();
  });

  describe("for a master admin", () => {
    beforeEach(() => {
      jest
        .spyOn(UserMiddleware, "readRequestSession")
        .mockResolvedValue({ kind: "user", session: session(true) });
    });

    test("whom they reach now, and what each subject last told (#12788)", async () => {
      const result: HttpResult = await request({
        port: port,
        path: ROUTE,
        method: "GET",
      });

      expect(result.status).toBe(200);
      expect(result.body).toEqual({ reach: REACH, told: TOLD });
    });

    test("whom they reach, unread, is null - never nobody", async () => {
      reachRead.mockRejectedValue(new Error("statement timeout"));
      toldRead.mockRejectedValue(new Error("statement timeout"));

      const result: HttpResult = await request({
        port: port,
        path: ROUTE,
        method: "GET",
      });

      expect(result.status).toBe(200);
      expect(result.body).toEqual({ reach: null, told: null });
    });

    test("Send Test tries every way chosen, their own email at the admin who pressed it", async () => {
      const result: HttpResult = await request({
        port: port,
        path: TEST_ROUTE,
        method: "POST",
      });

      expect(result.status).toBe(200);
      expect(result.body).toEqual({
        results: [
          { channel: ServerAlertChannel.Push, took: true, said: null },
          {
            channel: ServerAlertChannel.MasterAdmins,
            took: false,
            said: "Your account has no email address.",
          },
        ],
      });
      expect(String((userRead.mock.calls[0]![0] as { id: ObjectID }).id)).toBe(
        ADA,
      );
      expect(
        String(
          (testSend.mock.calls[0]![0] as { requesterEmail: Email })
            .requesterEmail,
        ),
      ).toBe("ada@example.test");
    });
  });
});
