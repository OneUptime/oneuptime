import ServerAlertDestinationPost, {
  ServerAlertDestinationPostResult,
} from "../../../../Server/Utils/ServerAlerts/ServerAlertDestinationPost";
import SafeWebhookRequest, {
  WebhookTarget,
} from "../../../../Server/Utils/SafeWebhookRequest";
import {
  WEBHOOK_MAX_RETRIES,
  WEBHOOK_RETRY_BASE_DELAY_MS,
} from "../../../../Server/Utils/Notification/WebhookRetryPolicy";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import URL from "../../../../Types/API/URL";
import { JSONObject } from "../../../../Types/JSON";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import crypto from "crypto";

jest.mock("../../../../Server/Utils/Logger", () => {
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
 * ONE REQUEST TO AN ALERT DESTINATION (#12789).
 *
 * A webhook's event is signed with its shared secret, as a project's
 * webhooks are: X-OneUptime-Signature is "sha256=" and the HMAC-SHA256 of
 * the body. A request is sent again by the webhooks' rules (#12031): a
 * 429 or a 5xx, at most twice, after a second and then two. What was not
 * taken says why, never with more of the address than a log keeps - a
 * Slack or Teams address is its credential - and nothing is thrown.
 */

const URL_WITH_TOKEN: string =
  "https://hooks.example.test/oneuptime/secret-token-123";
const BODY: JSONObject = { event: "opened", findingKey: "migration-failed" };

let sleeps: Array<number>;
let sendSpy: SpyInstance<
  (
    ...args: Parameters<typeof SafeWebhookRequest.send>
  ) => ReturnType<typeof SafeWebhookRequest.send>
>;

beforeEach(() => {
  sleeps = [];

  jest
    .spyOn(SafeWebhookRequest, "resolveTarget")
    .mockImplementation(async (url: string | URL): Promise<WebhookTarget> => {
      return {
        url: new globalThis.URL(url.toString()),
        addresses: [{ address: "93.184.216.34", family: 4 }],
      };
    });

  jest
    .spyOn(ServerAlertDestinationPost, "sleep")
    .mockImplementation(async (ms: number): Promise<void> => {
      sleeps.push(ms);
    });

  sendSpy = jest.spyOn(SafeWebhookRequest, "send");
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a webhook's event", () => {
  test("is signed with the shared secret, and names its event", async () => {
    sendSpy.mockResolvedValue(
      new HTTPResponse<JSONObject>(200, { ok: true }, {}) as never,
    );

    const result: ServerAlertDestinationPostResult =
      await ServerAlertDestinationPost.send({
        url: URL_WITH_TOKEN,
        body: BODY,
        secret: "a-shared-secret-of-enough-length",
        eventType: "server-alert.opened",
      });

    expect(result).toEqual({
      took: true,
      statusCode: 200,
      said: null,
      data: { ok: true },
    });

    const request: { headers: Record<string, string>; data: JSONObject } =
      sendSpy.mock.calls[0]![1] as unknown as {
        headers: Record<string, string>;
        data: JSONObject;
      };

    expect(request.data).toEqual(BODY);
    expect(request.headers["X-OneUptime-Event"]).toBe("server-alert.opened");
    expect(request.headers["X-OneUptime-Signature"]).toBe(
      `sha256=${crypto
        .createHmac("sha256", "a-shared-secret-of-enough-length")
        .update(JSON.stringify(BODY))
        .digest("hex")}`,
    );
  });

  test("with no secret, is not signed", async () => {
    sendSpy.mockResolvedValue(
      new HTTPResponse<JSONObject>(202, {}, {}) as never,
    );

    await ServerAlertDestinationPost.send({ url: URL_WITH_TOKEN, body: BODY });

    const headers: Record<string, string> = (
      sendSpy.mock.calls[0]![1] as unknown as {
        headers: Record<string, string>;
      }
    ).headers;

    expect(headers["X-OneUptime-Signature"]).toBeUndefined();
    expect(headers["Content-Type"]).toBe("application/json");
  });
});

describe("sent again", () => {
  test("a 503, then a 502, then taken: after a second, then two", async () => {
    sendSpy
      .mockResolvedValueOnce(
        new HTTPErrorResponse(503, { error: "overloaded" }, {}) as never,
      )
      .mockResolvedValueOnce(
        new HTTPErrorResponse(502, { error: "bad gateway" }, {}) as never,
      )
      .mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(200, {}, {}) as never,
      );

    const result: ServerAlertDestinationPostResult =
      await ServerAlertDestinationPost.send({
        url: URL_WITH_TOKEN,
        body: BODY,
      });

    expect(result.took).toBe(true);
    expect(sendSpy).toHaveBeenCalledTimes(3);
    expect(sleeps).toEqual([
      WEBHOOK_RETRY_BASE_DELAY_MS,
      WEBHOOK_RETRY_BASE_DELAY_MS * 2,
    ]);
  });

  test("at most twice: a receiver that keeps failing was not sent it, and says why", async () => {
    sendSpy.mockResolvedValue(
      new HTTPErrorResponse(500, { error: "down" }, {}) as never,
    );

    const result: ServerAlertDestinationPostResult =
      await ServerAlertDestinationPost.send({
        url: URL_WITH_TOKEN,
        body: BODY,
      });

    expect(sendSpy).toHaveBeenCalledTimes(WEBHOOK_MAX_RETRIES + 1);
    expect(result.took).toBe(false);
    expect(result.statusCode).toBe(500);
    expect(result.said).toContain("500");
  });

  test('a 4xx is not sent again: a wrong key is a refusal, never "sent"', async () => {
    sendSpy.mockResolvedValue(
      new HTTPErrorResponse(
        400,
        { message: "Invalid routing key" },
        {},
      ) as never,
    );

    const result: ServerAlertDestinationPostResult =
      await ServerAlertDestinationPost.send({
        url: URL_WITH_TOKEN,
        body: BODY,
      });

    expect(sendSpy).toHaveBeenCalledTimes(1);
    expect(sleeps).toEqual([]);
    expect(result).toMatchObject({ took: false, statusCode: 400 });
  });
});

describe("what is said of one not taken", () => {
  test("never names the whole address, and nothing is thrown", async () => {
    sendSpy.mockRejectedValue(
      new Error(`socket hang up while posting to ${URL_WITH_TOKEN}`) as never,
    );

    const result: ServerAlertDestinationPostResult =
      await ServerAlertDestinationPost.send({
        url: URL_WITH_TOKEN,
        body: BODY,
      });

    expect(result.took).toBe(false);
    expect(result.said).toContain("socket hang up");
    expect(result.said).not.toContain("secret-token-123");
    // A hang-up may come after the receiver took it: not sent again.
    expect(sendSpy).toHaveBeenCalledTimes(1);
  });

  test("an address that is refused is said, and nothing is sent", async () => {
    jest
      .spyOn(SafeWebhookRequest, "resolveTarget")
      .mockRejectedValue(
        new Error("Alert destination URL must use http or https.") as never,
      );

    const result: ServerAlertDestinationPostResult =
      await ServerAlertDestinationPost.send({
        url: "ftp://example.test/x",
        body: BODY,
      });

    expect(result).toEqual({
      took: false,
      statusCode: 0,
      said: "Alert destination URL must use http or https.",
      data: null,
    });
    expect(sendSpy).not.toHaveBeenCalled();
  });
});
