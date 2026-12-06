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
    EXTERNAL_FAULT: {},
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
import ServerAlertDestinationSender from "../../../Server/Utils/ServerAlerts/ServerAlertDestinationSender";
import ServerAlertDestinationStore from "../../../Server/Utils/ServerAlerts/ServerAlertDestinationStore";
import { ExpressRouter } from "../../../Server/Utils/Express";
import { expressErrorHandler } from "../../../Server/Utils/StartServer";
import Email from "../../../Types/Email";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import JSONWebTokenData from "../../../Types/JsonWebTokenData";
import ObjectID from "../../../Types/ObjectID";
import {
  SERVER_ALERT_DESTINATION_PROBLEMS,
  ServerAlertDestination,
  ServerAlertDestinationKind,
} from "../../../Types/ServerSending/ServerAlertDestinations";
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
 * THE ALERT DESTINATIONS' ROUTES, OVER HTTP (#12789).
 *
 * GET /global-config/server-alerts/destinations answers the rows - never a
 * secret, a key or a whole webhook address; POST adds one once the server
 * checked it, and answers why when it did not; .../remove removes one;
 * .../test sends one a test and answers whether it was taken and what was
 * said. Master admins only: anyone else is refused before anything is read,
 * written or sent.
 */

const ROUTE: string = "/api/global-config/server-alerts/destinations";
const REMOVE_ROUTE: string =
  "/api/global-config/server-alerts/destinations/remove";
const TEST_ROUTE: string = "/api/global-config/server-alerts/destinations/test";
const ADA: string = "a1a1a1a1-0000-4000-8000-000000000001";

const WEBHOOK: ServerAlertDestination = {
  id: "webhook",
  kind: ServerAlertDestinationKind.Webhook,
  name: "Ops webhook",
  url: "https://hooks.example.test/oneuptime/secret-path-token",
  secret: "a-shared-secret-of-enough-length",
  addedAt: "2026-12-05T10:00:00.000Z",
};

const PAGERDUTY: ServerAlertDestination = {
  id: "pagerduty",
  kind: ServerAlertDestinationKind.PagerDuty,
  name: "Platform rota",
  key: "R0UTINGKEY0123456789abcdefABCDEF",
  addedAt: "2026-12-05T10:00:00.000Z",
};

interface HttpResult {
  status: number;
  body: JSONObject | null;
}

function request(data: {
  port: number;
  path: string;
  method: "GET" | "POST";
  body?: JSONObject | undefined;
}): Promise<HttpResult> {
  return new Promise<HttpResult>(
    (resolve: (result: HttpResult) => void, reject: (e: Error) => void) => {
      const payload: string = JSON.stringify(data.body || {});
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

describe("the alert destinations' routes, over HTTP", () => {
  let server: http.Server;
  let port: number;
  let read: jest.SpyInstance;
  let add: jest.SpyInstance;
  let remove: jest.SpyInstance;
  let find: jest.SpyInstance;
  let sendTest: jest.SpyInstance;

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
    read = jest
      .spyOn(ServerAlertDestinationStore, "read")
      .mockResolvedValue([WEBHOOK, PAGERDUTY]);
    add = jest
      .spyOn(ServerAlertDestinationStore, "add")
      .mockResolvedValue([WEBHOOK, PAGERDUTY]);
    remove = jest
      .spyOn(ServerAlertDestinationStore, "remove")
      .mockResolvedValue([PAGERDUTY]);
    find = jest
      .spyOn(ServerAlertDestinationStore, "find")
      .mockResolvedValue(PAGERDUTY);
    sendTest = jest
      .spyOn(ServerAlertDestinationSender, "sendTest")
      .mockResolvedValue({
        took: false,
        said: "The receiver answered 400: Invalid routing key",
      });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("anyone but a master admin is refused, and nothing is read, written or sent", async () => {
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
        [ROUTE, "POST"],
        [REMOVE_ROUTE, "POST"],
        [TEST_ROUTE, "POST"],
      ] as Array<[string, "GET" | "POST"]>) {
        const result: HttpResult = await request({
          port: port,
          path: path,
          method: method,
          body: { id: "webhook", destination: { kind: "webhook" } },
        });

        expect(result.status).toBeGreaterThanOrEqual(400);
        expect(result.status).toBeLessThan(500);
      }
    }

    expect(read).not.toHaveBeenCalled();
    expect(add).not.toHaveBeenCalled();
    expect(remove).not.toHaveBeenCalled();
    expect(sendTest).not.toHaveBeenCalled();
  });

  describe("for a master admin", () => {
    beforeEach(() => {
      jest
        .spyOn(UserMiddleware, "readRequestSession")
        .mockResolvedValue({ kind: "user", session: session(true) });
    });

    test("the rows, with no secret, key or whole address", async () => {
      const result: HttpResult = await request({
        port: port,
        path: ROUTE,
        method: "GET",
      });

      expect(result.status).toBe(200);

      const rows: Array<JSONObject> = result.body?.[
        "destinations"
      ] as Array<JSONObject>;

      expect(
        rows.map((row: JSONObject): unknown => {
          return [row["id"], row["kind"], row["name"]];
        }),
      ).toEqual([
        ["webhook", "webhook", "Ops webhook"],
        ["pagerduty", "pagerDuty", "Platform rota"],
      ]);

      const shown: string = JSON.stringify(result.body);

      expect(shown).not.toContain(WEBHOOK.secret);
      expect(shown).not.toContain("secret-path-token");
      expect(shown).not.toContain(PAGERDUTY.key);
    });

    test("adds what was sent, and answers the rows", async () => {
      const destination: JSONObject = {
        kind: "pagerDuty",
        name: "Platform rota",
        key: PAGERDUTY.key!,
      };

      const result: HttpResult = await request({
        port: port,
        path: ROUTE,
        method: "POST",
        body: { destination: destination },
      });

      expect(result.status).toBe(200);
      expect(add).toHaveBeenCalledWith(destination);
      expect((result.body?.["destinations"] as Array<JSONObject>).length).toBe(
        2,
      );
    });

    test("one refused says why, in the card's words", async () => {
      add.mockRejectedValue(
        new BadDataException(SERVER_ALERT_DESTINATION_PROBLEMS.slackUrl),
      );

      const result: HttpResult = await request({
        port: port,
        path: ROUTE,
        method: "POST",
        body: { destination: { kind: "slack", name: "Chat", url: "x" } },
      });

      expect(result.status).toBe(400);
      expect(JSON.stringify(result.body)).toContain(
        SERVER_ALERT_DESTINATION_PROBLEMS.slackUrl,
      );
    });

    test("removes one by its id", async () => {
      const result: HttpResult = await request({
        port: port,
        path: REMOVE_ROUTE,
        method: "POST",
        body: { id: "webhook" },
      });

      expect(result.status).toBe(200);
      expect(remove).toHaveBeenCalledWith("webhook");
      expect(
        (result.body?.["destinations"] as Array<JSONObject>).map(
          (row: JSONObject): unknown => {
            return row["id"];
          },
        ),
      ).toEqual(["pagerduty"]);
    });

    test("a request that names no destination is refused", async () => {
      for (const path of [REMOVE_ROUTE, TEST_ROUTE]) {
        const result: HttpResult = await request({
          port: port,
          path: path,
          method: "POST",
          body: {},
        });

        expect(result.status).toBe(400);
      }

      expect(remove).not.toHaveBeenCalled();
      expect(sendTest).not.toHaveBeenCalled();
    });

    test("Send Test answers whether it was taken, and what was said", async () => {
      const result: HttpResult = await request({
        port: port,
        path: TEST_ROUTE,
        method: "POST",
        body: { id: "pagerduty" },
      });

      expect(result.status).toBe(200);
      expect(find).toHaveBeenCalledWith("pagerduty");
      expect(result.body).toEqual({
        took: false,
        said: "The receiver answered 400: Invalid routing key",
      });
      expect(
        (sendTest.mock.calls[0]![0] as { destination: ServerAlertDestination })
          .destination,
      ).toEqual(PAGERDUTY);
    });

    test("a test of one removed meanwhile says so", async () => {
      find.mockRejectedValue(
        new BadDataException(SERVER_ALERT_DESTINATION_PROBLEMS.notFound),
      );

      const result: HttpResult = await request({
        port: port,
        path: TEST_ROUTE,
        method: "POST",
        body: { id: "gone" },
      });

      expect(result.status).toBe(400);
      expect(JSON.stringify(result.body)).toContain(
        SERVER_ALERT_DESTINATION_PROBLEMS.notFound,
      );
      expect(sendTest).not.toHaveBeenCalled();
    });
  });
});
