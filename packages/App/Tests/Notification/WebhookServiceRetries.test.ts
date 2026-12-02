import WebhookService, {
  WEBHOOK_MAX_RETRY_AFTER_MS,
  WEBHOOK_RETRY_BASE_DELAY_MS,
} from "../../FeatureSet/Notification/Services/WebhookService";
import UserOnCallLogTimelineService from "Common/Server/Services/UserOnCallLogTimelineService";
import WebhookLogService from "Common/Server/Services/WebhookLogService";
import SafeWebhookRequest, {
  WebhookTarget,
} from "Common/Server/Utils/SafeWebhookRequest";
import WebhookLog from "Common/Models/DatabaseModels/WebhookLog";
import OnCallTimelineRows from "Common/Tests/Server/TestingUtils/OnCallTimelineRows";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import BadDataException from "Common/Types/Exception/BadDataException";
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

const PROJECT_ID: ObjectID = new ObjectID(
  "12031000-0000-4000-8000-000000000001",
);
const TIMELINE_ID: ObjectID = new ObjectID(
  "12031000-0000-4000-8000-000000000002",
);

describe("WebhookService transient retries and non-2xx error handling (#12031)", () => {
  let logs: Array<WebhookLog>;
  let sleeps: Array<number>;
  let timeline: OnCallTimelineRows;

  beforeEach(() => {
    logs = [];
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
      .spyOn(WebhookService, "sleep")
      .mockImplementation(async (ms: number): Promise<void> => {
        sleeps.push(ms);
      });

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

  test("retries transient 503 responses with bounded exponential backoff and succeeds on retry", async () => {
    const sendSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(SafeWebhookRequest, "send")
      .mockResolvedValueOnce(
        new HTTPErrorResponse(503, { error: "overloaded" }, {}),
      )
      .mockResolvedValueOnce(
        new HTTPErrorResponse(502, { error: "bad gateway" }, {}),
      )
      .mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(200, { received: true }, {}),
      );

    await WebhookService.sendWebhook(
      {
        url: "https://hooks.example.com/notify",
        eventType: "incident.created",
        payload: { id: "1" },
      },
      { projectId: PROJECT_ID, userOnCallLogTimelineId: TIMELINE_ID },
    );

    expect(sendSpy).toHaveBeenCalledTimes(3);
    expect(sleeps).toEqual([
      WEBHOOK_RETRY_BASE_DELAY_MS,
      WEBHOOK_RETRY_BASE_DELAY_MS * 2,
    ]);
    expect(logs).toHaveLength(1);
    expect(logs[0]!.status).toBe(WebhookStatus.Success);
    expect(logs[0]!.responseStatusCode).toBe(200);
    expect(timeline.get(TIMELINE_ID)).toMatchObject({
      status: UserNotificationStatus.Sent,
    });
  });

  test("retries HTTP 429 honoring Retry-After capped safely at WEBHOOK_MAX_RETRY_AFTER_MS", async () => {
    const sendSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(SafeWebhookRequest, "send")
      .mockResolvedValueOnce(
        new HTTPErrorResponse(
          429,
          { error: "rate limited" },
          { "retry-after": "2" },
        ),
      )
      .mockResolvedValueOnce(
        new HTTPErrorResponse(
          429,
          { error: "still rate limited" },
          { "retry-after": "3600" },
        ),
      )
      .mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(202, { accepted: true }, {}),
      );

    await WebhookService.sendWebhook(
      {
        url: "https://hooks.example.com/rate-limited",
        eventType: "alert.created",
        payload: { id: "2" },
      },
      { projectId: PROJECT_ID },
    );

    expect(sendSpy).toHaveBeenCalledTimes(3);
    expect(sleeps).toEqual([2_000, WEBHOOK_MAX_RETRY_AFTER_MS]);
    expect(logs[0]!.status).toBe(WebhookStatus.Success);
  });

  test("exhausting retries on persistent 500 logs error, marks timeline failed, and throws BadDataException", async () => {
    const sendSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(SafeWebhookRequest, "send")
      .mockResolvedValue(
        new HTTPErrorResponse(500, { error: "internal error" }, {}),
      );

    await expect(
      WebhookService.sendWebhook(
        {
          url: "https://hooks.example.com/broken",
          eventType: "incident.created",
          payload: { id: "3" },
        },
        { projectId: PROJECT_ID, userOnCallLogTimelineId: TIMELINE_ID },
      ),
    ).rejects.toThrow(BadDataException);

    expect(sendSpy).toHaveBeenCalledTimes(3);
    expect(logs).toHaveLength(1);
    expect(logs[0]!.status).toBe(WebhookStatus.Error);
    expect(logs[0]!.responseStatusCode).toBe(500);
    expect(logs[0]!.statusMessage).toBe(
      "Webhook endpoint returned status 500 after 3 attempts.",
    );
    expect(timeline.get(TIMELINE_ID)).toMatchObject({
      status: UserNotificationStatus.Error,
    });
  });

  test("does not retry non-retryable 4xx responses such as 404", async () => {
    const sendSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(SafeWebhookRequest, "send")
      .mockResolvedValue(
        new HTTPErrorResponse(404, { error: "not found" }, {}),
      );

    await WebhookService.sendWebhook(
      {
        url: "https://hooks.example.com/missing",
        eventType: "incident.created",
        payload: { id: "4" },
      },
      { projectId: PROJECT_ID },
    );

    expect(sendSpy).toHaveBeenCalledTimes(1);
    expect(sleeps).toEqual([]);
    expect(logs[0]!.status).toBe(WebhookStatus.Error);
    expect(logs[0]!.statusMessage).toBe(
      "Webhook endpoint returned status 404.",
    );
  });
});
