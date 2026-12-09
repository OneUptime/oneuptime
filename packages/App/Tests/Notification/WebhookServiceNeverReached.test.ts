import WebhookService, {
  WEBHOOK_RETRY_BASE_DELAY_MS,
} from "../../FeatureSet/Notification/Services/WebhookService";
import UserOnCallLogTimelineService from "Common/Server/Services/UserOnCallLogTimelineService";
import WebhookLogService from "Common/Server/Services/WebhookLogService";
import SafeWebhookRequest, {
  WebhookTarget,
} from "Common/Server/Utils/SafeWebhookRequest";
import WebhookLog from "Common/Models/DatabaseModels/WebhookLog";
import {
  hungUpRequestError,
  refusedOnEveryAddressRequestError,
  refusedRequestError,
  resetRequestError,
  timedOutRequestError,
  unresolvedNameRequestError,
} from "Common/Tests/Server/TestingUtils/NotificationRequestErrors";
import OnCallTimelineRows from "Common/Tests/Server/TestingUtils/OnCallTimelineRows";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import APIException from "Common/Types/Exception/ApiException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import WebhookStatus from "Common/Types/WebhookStatus";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import http from "http";
import { AddressInfo, Socket } from "net";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    EXTERNAL_FAULT: {},
    default: {
      debug: jest.fn(),
      error: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
    },
  };
});

/*
 * A WEBHOOK WHOSE RECEIVER WAS NOT REACHED IS SENT AGAIN, AS A 503 IS
 * (#12947).
 *
 * A receiver that refuses connections while it restarts sent nothing back
 * and took nothing: the event is sent again within WEBHOOK_MAX_RETRIES, as
 * it is for a 503 from the same receiver - which kept it before, while the
 * refused connection lost it. A reset, a hang-up or a timeout may come after
 * the receiver took the event, and is never sent again. The log says how
 * many times it was sent.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12947000-0000-4000-8000-000000000001",
);
const TIMELINE_ID: ObjectID = new ObjectID(
  "12947000-0000-4000-8000-000000000002",
);

type SendSpy = SpyInstance<
  (
    ...args: Parameters<typeof SafeWebhookRequest.send>
  ) => ReturnType<typeof SafeWebhookRequest.send>
>;

let logs: Array<WebhookLog> = [];
let sleeps: Array<number> = [];
let timeline: OnCallTimelineRows;

beforeEach(() => {
  logs = [];
  sleeps = [];

  jest.spyOn(WebhookLogService, "create").mockImplementation((async (data: {
    data: WebhookLog;
  }) => {
    logs.push(data.data);
    return data.data;
  }) as never);

  timeline = new OnCallTimelineRows();
  timeline.add(TIMELINE_ID, UserNotificationStatus.Sending);
  timeline.standIn(UserOnCallLogTimelineService);
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function sendWebhook(url: string): Promise<void> {
  await WebhookService.sendWebhook(
    {
      url: url,
      eventType: "incident.created",
      payload: { incident: "Checkout API is down" },
    },
    { projectId: PROJECT_ID, userOnCallLogTimelineId: TIMELINE_ID },
  );
}

function onlyLog(): WebhookLog {
  expect(logs).toHaveLength(1);
  return logs[0]!;
}

describe("a webhook whose receiver was not reached (#12947)", () => {
  beforeEach(() => {
    jest
      .spyOn(SafeWebhookRequest, "resolveTarget")
      .mockImplementation(async (url: string | URL): Promise<WebhookTarget> => {
        return {
          url: new globalThis.URL(url.toString()),
          addresses: [{ address: "93.184.216.34", family: 4 }],
        };
      });

    jest
      .spyOn(WebhookService, "sleep")
      .mockImplementation(async (ms: number): Promise<void> => {
        sleeps.push(ms);
      });
  });

  test.each([
    ["a refused connection (ECONNREFUSED)", refusedRequestError],
    [
      "a connection refused on every address",
      refusedOnEveryAddressRequestError,
    ],
    [
      "a name that did not resolve (ENOTFOUND)",
      (): APIException => {
        return unresolvedNameRequestError("ENOTFOUND");
      },
    ],
    [
      "a DNS hiccup (EAI_AGAIN)",
      (): APIException => {
        return unresolvedNameRequestError("EAI_AGAIN");
      },
    ],
  ])(
    "%s is sent again a second later: delivered once, its log says 2 attempts",
    async (_name: string, failure: () => APIException) => {
      const sendSpy: SendSpy = jest
        .spyOn(SafeWebhookRequest, "send")
        .mockRejectedValueOnce(failure() as never)
        .mockResolvedValueOnce(
          new HTTPResponse<JSONObject>(200, { received: true }, {}),
        );

      await sendWebhook("https://hooks.example.com/notify");

      expect(sendSpy).toHaveBeenCalledTimes(2);
      expect(sleeps).toEqual([WEBHOOK_RETRY_BASE_DELAY_MS]);
      expect(onlyLog().status).toBe(WebhookStatus.Success);
      expect(onlyLog().responseStatusCode).toBe(200);
      expect(onlyLog().attempts).toBe(2);
      expect(timeline.get(TIMELINE_ID)).toMatchObject({
        status: UserNotificationStatus.Sent,
      });
    },
  );

  test.each([
    ["a reset once the request went out (ECONNRESET)", resetRequestError],
    ["a hang-up", hungUpRequestError],
    ["a response timeout", timedOutRequestError],
  ])(
    "%s may come after the receiver took it: never sent again, its log says 1 attempt",
    async (_name: string, failure: () => APIException) => {
      const error: APIException = failure();
      const sendSpy: SendSpy = jest
        .spyOn(SafeWebhookRequest, "send")
        .mockRejectedValue(error as never);

      await expect(
        sendWebhook("https://hooks.example.com/notify"),
      ).rejects.toThrow(error.message);

      expect(sendSpy).toHaveBeenCalledTimes(1);
      expect(sleeps).toEqual([]);
      expect(onlyLog().status).toBe(WebhookStatus.Error);
      expect(onlyLog().attempts).toBe(1);
      expect(timeline.get(TIMELINE_ID)).toMatchObject({
        status: UserNotificationStatus.Error,
      });
    },
  );

  test("a receiver never reached is tried twice more, waiting as for a 503, then logged an error after 3 attempts", async () => {
    const sendSpy: SendSpy = jest
      .spyOn(SafeWebhookRequest, "send")
      .mockRejectedValue(refusedRequestError() as never);

    await expect(
      sendWebhook("https://hooks.example.com/notify"),
    ).rejects.toThrow("ECONNREFUSED");

    expect(sendSpy).toHaveBeenCalledTimes(3);
    expect(sleeps).toEqual([
      WEBHOOK_RETRY_BASE_DELAY_MS,
      WEBHOOK_RETRY_BASE_DELAY_MS * 2,
    ]);
    expect(onlyLog().status).toBe(WebhookStatus.Error);
    expect(onlyLog().attempts).toBe(3);
    expect(timeline.get(TIMELINE_ID)).toMatchObject({
      status: UserNotificationStatus.Error,
    });
  });

  test("a 503 and a refused connection share the same retries", async () => {
    const sendSpy: SendSpy = jest
      .spyOn(SafeWebhookRequest, "send")
      .mockResolvedValueOnce(
        new HTTPErrorResponse(503, { error: "restarting" }, {}),
      )
      .mockRejectedValueOnce(refusedRequestError() as never)
      .mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(200, { received: true }, {}),
      );

    await sendWebhook("https://hooks.example.com/notify");

    expect(sendSpy).toHaveBeenCalledTimes(3);
    expect(sleeps).toEqual([
      WEBHOOK_RETRY_BASE_DELAY_MS,
      WEBHOOK_RETRY_BASE_DELAY_MS * 2,
    ]);
    expect(onlyLog().status).toBe(WebhookStatus.Success);
    expect(onlyLog().attempts).toBe(3);
  });

  test("a receiver that answers at once is sent the event once: its log says 1 attempt", async () => {
    const sendSpy: SendSpy = jest
      .spyOn(SafeWebhookRequest, "send")
      .mockResolvedValue(
        new HTTPResponse<JSONObject>(202, { accepted: true }, {}),
      );

    await sendWebhook("https://hooks.example.com/notify");

    expect(sendSpy).toHaveBeenCalledTimes(1);
    expect(onlyLog().status).toBe(WebhookStatus.Success);
    expect(onlyLog().attempts).toBe(1);
  });
});

describe("a webhook receiver on this machine (#12947)", () => {
  const ENV_NAMES: Array<string> = [
    "PRIVATE_NETWORK_WEBHOOK_ALLOWLIST",
    "ALLOW_PRIVATE_NETWORK_WEBHOOKS",
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "BILLING_ENABLED",
    "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
  ];
  const savedEnv: Record<string, string | undefined> = {};
  let receiver: http.Server | null = null;
  const openSockets: Set<Socket> = new Set<Socket>();
  let received: Array<string> = [];
  // Null: the receiver takes the event and never answers.
  let answerStatus: number | null = 200;

  function startReceiver(port: number): Promise<number> {
    const server: http.Server = http.createServer(
      (request: http.IncomingMessage, response: http.ServerResponse) => {
        let body: string = "";

        request.on("data", (chunk: Buffer) => {
          body += chunk.toString();
        });

        request.on("end", () => {
          received.push(body);

          if (answerStatus === null) {
            return;
          }

          response.writeHead(answerStatus, {
            "Content-Type": "application/json",
          });
          response.end(JSON.stringify({ received: true }));
        });
      },
    );

    server.on("connection", (socket: Socket) => {
      openSockets.add(socket);
      socket.on("close", () => {
        openSockets.delete(socket);
      });
    });

    receiver = server;

    return new Promise<number>((resolve: (port: number) => void) => {
      server.listen(port, "127.0.0.1", () => {
        resolve((server.address() as AddressInfo).port);
      });
    });
  }

  async function stopReceiver(): Promise<void> {
    const server: http.Server | null = receiver;
    receiver = null;

    if (!server) {
      return;
    }

    server.closeAllConnections();

    await new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
    });
  }

  beforeEach(() => {
    received = [];
    answerStatus = 200;

    // A self-hosted install that lets a webhook reach this machine.
    for (const name of ENV_NAMES) {
      savedEnv[name] = process.env[name];
      delete process.env[name];
    }

    process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] = "localhost,127.0.0.0/8";
  });

  afterEach(async () => {
    await stopReceiver();
    SafeWebhookRequest.destroyPooledAgents();

    for (const [name, value] of Object.entries(savedEnv)) {
      if (value === undefined) {
        delete process.env[name];
      } else {
        process.env[name] = value;
      }
    }
  });

  test("one that refuses connections for a second, then takes them, gets the event once: its log says 2 attempts", async () => {
    // A port nothing listens on: the receiver is restarting.
    const port: number = await startReceiver(0);
    await stopReceiver();

    // It is back by the time the wait - a second - is over.
    jest
      .spyOn(WebhookService, "sleep")
      .mockImplementation(async (ms: number): Promise<void> => {
        sleeps.push(ms);
        await startReceiver(port);
      });

    await sendWebhook(`http://127.0.0.1:${port}/hook`);

    expect(sleeps).toEqual([WEBHOOK_RETRY_BASE_DELAY_MS]);
    expect(received).toHaveLength(1);
    expect(JSON.parse(received[0]!)).toEqual({
      incident: "Checkout API is down",
    });
    expect(onlyLog().status).toBe(WebhookStatus.Success);
    expect(onlyLog().attempts).toBe(2);
    expect(timeline.get(TIMELINE_ID)).toMatchObject({
      status: UserNotificationStatus.Sent,
    });
  });

  test("one that takes the event and does not answer in time is not sent it again: its log says 1 attempt", async () => {
    answerStatus = null;
    const port: number = await startReceiver(0);

    jest
      .spyOn(WebhookService, "sleep")
      .mockImplementation(async (ms: number): Promise<void> => {
        sleeps.push(ms);
      });

    // A webhook waits ten seconds; here a fiftieth of that.
    const realSend: typeof SafeWebhookRequest.send =
      SafeWebhookRequest.send.bind(SafeWebhookRequest);
    jest.spyOn(SafeWebhookRequest, "send").mockImplementation(((
      ...args: Parameters<typeof SafeWebhookRequest.send>
    ) => {
      return realSend(args[0], {
        ...(args[1] || {}),
        timeout: (args[1]?.timeout || 0) / 50,
      });
    }) as typeof SafeWebhookRequest.send);

    await expect(sendWebhook(`http://127.0.0.1:${port}/hook`)).rejects.toThrow(
      /timeout/i,
    );

    expect(received).toHaveLength(1);
    expect(sleeps).toEqual([]);
    expect(onlyLog().status).toBe(WebhookStatus.Error);
    expect(onlyLog().attempts).toBe(1);
  });
});
