import CallService from "../../FeatureSet/Notification/Services/CallService";
import CallLog from "Common/Models/DatabaseModels/CallLog";
import Project from "Common/Models/DatabaseModels/Project";
import CallLogService from "Common/Server/Services/CallLogService";
import NotificationService from "Common/Server/Services/NotificationService";
import ProjectService from "Common/Server/Services/ProjectService";
import UserOnCallLogTimelineService from "Common/Server/Services/UserOnCallLogTimelineService";
import MessagingBalance from "Common/Server/Utils/Billing/MessagingBalance";
import CallRequest from "Common/Types/Call/CallRequest";
import CallStatus from "Common/Types/Call/CallStatus";
import TwilioConfig from "Common/Types/CallAndSMS/TwilioConfig";
import { NotificationProviderConfig } from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import OnCallTimelineRows from "Common/Tests/Server/TestingUtils/OnCallTimelineRows";
import { STUCK_NOTIFICATION_STATUS_MESSAGE } from "Common/Server/Utils/OnCall/OnCallNotificationStatus";
import {
  getCallAwaitingOutcomeMessage,
  getCallIdStatusMessage,
} from "Common/Types/OnCallDutyPolicy/OnCallSentLine";
import NotificationLogKind from "Common/Types/Notification/NotificationLogKind";
import { readPageNotificationLogStatus } from "Common/Types/Notification/NotificationLogStatus";
import { OnCallPageChannel } from "Common/Types/OnCallDutyPolicy/OnCallPageChannel";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import Twilio from "twilio";

/*
 * EVERY CALL ASKS TWILIO TO SAY HOW IT ENDED (#6586).
 *
 * A call is logged the moment Twilio accepts it - nobody has picked up yet:
 * Calling, until Twilio says how it ended (#11138), and Success at once on
 * a server Twilio cannot call back. So each call a project places through
 * Twilio names a status
 * callback: POST, once the call is over, to this server's public host, at
 * /notification/call/status-callback/<the call log's id>/<a token only that
 * log holds>. The log is given its id before the call is placed, as it is
 * written only after, and keeps the on-call notification the call was made
 * for, so the callback can tell it. A server with no public host, or a call
 * of no project - which keeps no log - asks for no callback.
 *
 * A call placed on the project's own Twilio account says so in its
 * callback's query (?providerConfig=project), so how it ended is counted as
 * the project's account, as its send was (issue #6648). The server's own
 * account adds nothing to the query.
 *
 * Every callback's fragment asks Twilio to send it again when this server
 * answers it with a 5xx - Twilio otherwise retries only a connection that
 * failed - so a callback the database failed for is not lost (issue
 * #6874, StatusCallbackRetry). A request never carries the fragment.
 */

// The server's public host, set per test (setHost): read as each call is made.
jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    Host: "oneuptime.example.com",
    HttpProtocol: "https://",
    IsBillingEnabled: false,
  };
});

function setHost(host: string): void {
  (
    jest.requireMock("Common/Server/EnvironmentConfig") as { Host: string }
  ).Host = host;
}

jest.mock("twilio", () => {
  const actual: { twiml: unknown } = jest.requireActual("twilio") as {
    twiml: unknown;
  };
  const client: ((...args: Array<unknown>) => unknown) & {
    twiml?: unknown;
  } = jest.fn();
  client.twiml = actual.twiml;

  return {
    __esModule: true,
    default: client,
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      error: jest.fn(),
      warn: jest.fn(),
    },
    EXTERNAL_FAULT: {},
  };
});

jest.mock("../../FeatureSet/Notification/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../FeatureSet/Notification/Config",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    getTwilioConfig: jest.fn(),
    getCallAndSmsGateway: jest.fn(),
  };
});

import {
  getCallAndSmsGateway,
  getTwilioConfig,
} from "../../FeatureSet/Notification/Config";

const PROJECT_ID: ObjectID = new ObjectID(
  "6c0e0000-0000-4000-8000-000000000b01",
);
let timeline: OnCallTimelineRows;

const NOTIFICATION_ID: ObjectID = new ObjectID(
  "6c0e0000-0000-4000-8000-000000000b02",
);

const TWILIO_CONFIG: TwilioConfig = {
  accountSid: "AC-account",
  authToken: "auth-token",
  primaryPhoneNumber: new Phone("+14155550100"),
  secondaryPhoneNumbers: [],
};

const UUID: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

// What asks Twilio to send the callback again on a 5xx (StatusCallbackRetry).
const RETRY_FRAGMENT: string = "#rc=3&rp=ct,5xx";

const CALLBACK: RegExp = new RegExp(
  "^https://oneuptime\\.example\\.com/notification/call/status-callback/([0-9a-f-]{36})/([0-9a-f-]{36})#rc=3&rp=ct,5xx$",
);

// A call on the project's own Twilio account: the same URL, saying so.
const PROJECT_ACCOUNT_CALLBACK: RegExp = new RegExp(
  "^https://oneuptime\\.example\\.com/notification/call/status-callback/([0-9a-f-]{36})/([0-9a-f-]{36})\\?providerConfig=project#rc=3&rp=ct,5xx$",
);

let createCall: jest.Mock;
let callLogs: Array<CallLog>;

function pageCall(): CallRequest {
  return {
    to: new Phone("+15555550142"),
    data: [{ sayMessage: "A new incident has been created" }],
  };
}

function twilioRequest(index: number = 0): JSONObject {
  return createCall.mock.calls[index]![0] as JSONObject;
}

beforeEach(() => {
  setHost("oneuptime.example.com");

  (getCallAndSmsGateway as unknown as jest.Mock).mockReset();
  (getCallAndSmsGateway as unknown as jest.Mock).mockResolvedValue(null);
  (getTwilioConfig as unknown as jest.Mock).mockReset();
  (getTwilioConfig as unknown as jest.Mock).mockResolvedValue(TWILIO_CONFIG);

  createCall = jest.fn().mockResolvedValue({
    sid: "CA0123456789abcdef0123456789abcdef",
    duration: "0",
  });
  (Twilio as unknown as jest.Mock).mockReset();
  (Twilio as unknown as jest.Mock).mockImplementation(() => {
    return { calls: { create: createCall } };
  });

  const project: Project = new Project();
  project._id = PROJECT_ID.toString();
  project.name = "Acme";
  project.enableCallNotifications = true;
  project.smsOrCallCurrentBalanceInUSDCents = 10000;

  jest.spyOn(ProjectService, "findOneById").mockResolvedValue(project);
  jest.spyOn(ProjectService, "updateOneById").mockResolvedValue(1 as never);
  jest
    .spyOn(NotificationService, "rechargeIfBalanceIsLow")
    .mockResolvedValue(10000 as never);
  jest
    .spyOn(MessagingBalance, "shouldTellOwnersBalanceIsLow")
    .mockResolvedValue(false);
  jest.spyOn(MessagingBalance, "payForSentMessage").mockResolvedValue(0);

  callLogs = [];

  jest.spyOn(CallLogService, "create").mockImplementation(((data: {
    data: CallLog;
  }) => {
    callLogs.push(data.data);
    return Promise.resolve(data.data);
  }) as never);
  /*
   * The on-call notification the call was made for, Sending as its page
   * wrote it. The send's result is written over Sending only, at the version
   * read (OnCallNotificationStatus).
   */
  timeline = new OnCallTimelineRows();
  timeline.add(NOTIFICATION_ID, UserNotificationStatus.Sending);
  timeline.standIn(UserOnCallLogTimelineService);

  // The blind write by id the send once made: never made now.
  jest
    .spyOn(UserOnCallLogTimelineService, "updateOneById")
    .mockResolvedValue(undefined as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a project's call through Twilio", () => {
  test("names its status callback: POST, once the call is over, on the server's public host", async () => {
    await CallService.makeCall(pageCall(), {
      projectId: PROJECT_ID,
      userOnCallLogTimelineId: NOTIFICATION_ID,
    });

    expect(createCall).toHaveBeenCalledTimes(1);

    const request: JSONObject = twilioRequest();

    expect(String(request["statusCallback"])).toMatch(CALLBACK);
    expect(request["statusCallbackEvent"]).toEqual(["completed"]);
    expect(request["statusCallbackMethod"]).toBe("POST");
  });

  test("the URL names the call's own log, which is written with that id and the token the URL carries", async () => {
    await CallService.makeCall(pageCall(), { projectId: PROJECT_ID });

    const [, logId, token] = CALLBACK.exec(
      String(twilioRequest()["statusCallback"]),
    )!;

    expect(callLogs).toHaveLength(1);
    expect(callLogs[0]!.id?.toString()).toBe(logId);
    expect(callLogs[0]!.statusCallbackToken).toBe(token);
    /*
     * Placed and ringing: Calling, until the callback says how it ended
     * (#11138) - never Success while nobody has picked up.
     */
    expect(callLogs[0]!.status).toBe(CallStatus.Calling);
  });

  test("the token is unguessable, each call's its own, and never in the log's message", async () => {
    await CallService.makeCall(pageCall(), { projectId: PROJECT_ID });
    await CallService.makeCall(pageCall(), { projectId: PROJECT_ID });

    const first: CallLog = callLogs[0]!;
    const second: CallLog = callLogs[1]!;

    expect(first.statusCallbackToken).toMatch(UUID);
    expect(second.statusCallbackToken).toMatch(UUID);
    expect(first.statusCallbackToken).not.toBe(second.statusCallbackToken);
    expect(first.id?.toString()).not.toBe(second.id?.toString());
    expect(first.statusCallbackToken).not.toBe(first.id?.toString());
    expect(first.statusMessage).toBe(
      "Call ID: CA0123456789abcdef0123456789abcdef",
    );
    expect(first.statusMessage).not.toContain(first.statusCallbackToken!);
  });

  test("the log keeps the on-call notification the call was made for", async () => {
    await CallService.makeCall(pageCall(), {
      projectId: PROJECT_ID,
      userOnCallLogTimelineId: NOTIFICATION_ID,
    });

    expect(callLogs[0]!.userOnCallLogTimelineId?.toString()).toBe(
      NOTIFICATION_ID.toString(),
    );
  });

  test("the on-call notification says the call was placed: Sent, over Sending, at the version read", async () => {
    await CallService.makeCall(pageCall(), {
      projectId: PROJECT_ID,
      userOnCallLogTimelineId: NOTIFICATION_ID,
    });

    // A call that is Calling went out: its page says Sent, never Error (#11138).
    expect(callLogs[0]!.status).toBe(CallStatus.Calling);

    /*
     * And that it is still ringing (#11525): Twilio will say how it ended,
     * so a person's On-Call Logs draw it Calling, as its log does. The
     * log's own message is the call's id, as before.
     */
    expect(callLogs[0]!.statusMessage).toBe(
      getCallIdStatusMessage("CA0123456789abcdef0123456789abcdef"),
    );
    expect(UserOnCallLogTimelineService.updateOneBy).toHaveBeenCalledWith({
      query: {
        _id: NOTIFICATION_ID.toString(),
        status: UserNotificationStatus.Sending,
        version: 1,
      },
      data: {
        status: UserNotificationStatus.Sent,
        statusMessage: getCallAwaitingOutcomeMessage(
          "CA0123456789abcdef0123456789abcdef",
        ),
      },
      props: { isRoot: true },
    });
    expect(timeline.get(NOTIFICATION_ID)!.status).toBe(
      UserNotificationStatus.Sent,
    );
    expect(
      readPageNotificationLogStatus({
        channel: OnCallPageChannel.Call,
        status: timeline.get(NOTIFICATION_ID)!.status,
        statusMessage: timeline.get(NOTIFICATION_ID)!.statusMessage,
      }),
    ).toEqual({ kind: NotificationLogKind.Call, status: CallStatus.Calling });
  });

  /*
   * Twilio's status callback can land before the send's own write - a call
   * that is not answered ends in seconds - and the person can acknowledge
   * the page by another channel meanwhile. The send never undoes either
   * (issue #6873): it once wrote Sent by id, over both.
   */
  test.each([
    [UserNotificationStatus.NotAnswered, "Call not answered (no-answer)."],
    [UserNotificationStatus.Error, "Call failed (failed)."],
    [UserNotificationStatus.Acknowledged, "Acknowledged by SMS."],
  ])(
    "a notification the callback or the person already moved to %s stays",
    async (status: UserNotificationStatus, message: string) => {
      timeline.get(NOTIFICATION_ID)!.status = status;
      timeline.get(NOTIFICATION_ID)!.statusMessage = message;

      await CallService.makeCall(pageCall(), {
        projectId: PROJECT_ID,
        userOnCallLogTimelineId: NOTIFICATION_ID,
      });

      expect(timeline.get(NOTIFICATION_ID)).toMatchObject({
        status: status,
        statusMessage: message,
      });
      expect(timeline.writes).toEqual([]);
      expect(UserOnCallLogTimelineService.updateOneById).not.toHaveBeenCalled();
    },
  );

  test("the callback landing between the send's read and its write stays: read again, and left", async () => {
    timeline.whenRead((row: { status: UserNotificationStatus | null }) => {
      row.status = UserNotificationStatus.NotAnswered;
    });

    await CallService.makeCall(pageCall(), {
      projectId: PROJECT_ID,
      userOnCallLogTimelineId: NOTIFICATION_ID,
    });

    expect(timeline.get(NOTIFICATION_ID)!.status).toBe(
      UserNotificationStatus.NotAnswered,
    );
    expect(timeline.writes).toEqual([]);
    expect(UserOnCallLogTimelineService.findOneById).toHaveBeenCalledTimes(2);
  });

  test("a call that finished after the stuck check gave up on it says how it went after all", async () => {
    timeline.get(NOTIFICATION_ID)!.status = UserNotificationStatus.Error;
    timeline.get(NOTIFICATION_ID)!.statusMessage =
      STUCK_NOTIFICATION_STATUS_MESSAGE;

    await CallService.makeCall(pageCall(), {
      projectId: PROJECT_ID,
      userOnCallLogTimelineId: NOTIFICATION_ID,
    });

    expect(timeline.get(NOTIFICATION_ID)!.status).toBe(
      UserNotificationStatus.Sent,
    );
  });

  test("a call Twilio refused: the notification says it failed, in Twilio's words, over Sending", async () => {
    createCall.mockRejectedValue(
      Object.assign(new Error("Authenticate"), { code: 20003, status: 401 }),
    );

    await CallService.makeCall(pageCall(), {
      projectId: PROJECT_ID,
      userOnCallLogTimelineId: NOTIFICATION_ID,
    }).catch(() => {
      // Thrown or not, the notification is what is read here.
    });

    expect(timeline.get(NOTIFICATION_ID)!.status).toBe(
      UserNotificationStatus.Error,
    );
    expect(timeline.get(NOTIFICATION_ID)!.statusMessage).toContain(
      "Authenticate",
    );
  });

  test("a call made for no notification - a test call - keeps none", async () => {
    await CallService.makeCall(pageCall(), { projectId: PROJECT_ID });

    expect(callLogs[0]!.userOnCallLogTimelineId).toBeUndefined();
  });

  test("the project's own Twilio account names the callback too, saying whose account the call is on", async () => {
    await CallService.makeCall(pageCall(), {
      projectId: PROJECT_ID,
      customTwilioConfig: TWILIO_CONFIG,
    });

    const url: string = String(twilioRequest()["statusCallback"]);

    expect(url).toMatch(PROJECT_ACCOUNT_CALLBACK);

    const [, logId, token] = PROJECT_ACCOUNT_CALLBACK.exec(url)!;

    expect(callLogs[0]!.id?.toString()).toBe(logId);
    expect(callLogs[0]!.statusCallbackToken).toBe(token);
  });

  test("the server's own account adds nothing to the URL", async () => {
    await CallService.makeCall(pageCall(), { projectId: PROJECT_ID });

    const url: string = String(twilioRequest()["statusCallback"]);

    expect(url).toMatch(CALLBACK);
    expect(url).not.toContain("?");
    expect(url).not.toContain("providerConfig");
  });

  test("asks Twilio to send the callback again on a 5xx, in a fragment no request carries - on either account", async () => {
    await CallService.makeCall(pageCall(), { projectId: PROJECT_ID });
    await CallService.makeCall(pageCall(), {
      projectId: PROJECT_ID,
      customTwilioConfig: TWILIO_CONFIG,
    });

    for (const call of createCall.mock.calls) {
      const url: globalThis.URL = new globalThis.URL(
        String((call[0] as JSONObject)["statusCallback"]),
      );

      expect(url.hash).toBe(RETRY_FRAGMENT);
      expect(
        Object.fromEntries(new URLSearchParams(url.hash.slice(1))),
      ).toEqual({ rc: "3", rp: "ct,5xx" });
      // The path and the query the route reads are as before.
      expect(url.pathname.split("/").slice(0, 4)).toEqual([
        "",
        "notification",
        "call",
        "status-callback",
      ]);
    }

    expect(createCall).toHaveBeenCalledTimes(2);
  });
});

describe("no callback is asked for", () => {
  test("by a server with no public host: Twilio could not reach it", async () => {
    setHost("");

    await CallService.makeCall(pageCall(), { projectId: PROJECT_ID });

    const request: JSONObject = twilioRequest();

    expect(request).not.toHaveProperty("statusCallback");
    expect(request).not.toHaveProperty("statusCallbackEvent");
    expect(request).not.toHaveProperty("statusCallbackMethod");
    expect(callLogs[0]!.statusCallbackToken).toBeUndefined();
    // Nothing will say how it ended: Success already, never Calling for good.
    expect(callLogs[0]!.status).toBe(CallStatus.Success);
  });

  test("a call placed with no callback still tells its on-call notification it was sent", async () => {
    setHost("");

    await CallService.makeCall(pageCall(), {
      projectId: PROJECT_ID,
      userOnCallLogTimelineId: NOTIFICATION_ID,
    });

    expect(timeline.get(NOTIFICATION_ID)!.status).toBe(
      UserNotificationStatus.Sent,
    );

    /*
     * With the call's id alone, as before (#11525): nothing will say how it
     * ended, so it never reads as a call still ringing - the notification's
     * own Sent is drawn, and its log's Success says the rest.
     */
    expect(timeline.get(NOTIFICATION_ID)!.statusMessage).toBe(
      getCallIdStatusMessage("CA0123456789abcdef0123456789abcdef"),
    );
    expect(
      readPageNotificationLogStatus({
        channel: OnCallPageChannel.Call,
        status: timeline.get(NOTIFICATION_ID)!.status,
        statusMessage: timeline.get(NOTIFICATION_ID)!.statusMessage,
      }),
    ).toBeNull();
  });

  test("for a call of no project, which keeps no log to tell", async () => {
    await CallService.makeCall(pageCall(), {});

    expect(createCall).toHaveBeenCalledTimes(1);
    expect(twilioRequest()).not.toHaveProperty("statusCallback");
    expect(callLogs).toEqual([]);
  });
});

describe("prepareStatusCallback", () => {
  test("keeps an id the log has, and gives it a token", () => {
    const log: CallLog = new CallLog();
    const id: ObjectID = ObjectID.generate();
    log.id = id;

    const url: string | null = CallService.prepareStatusCallback(log);

    expect(log.id!.toString()).toBe(id.toString());
    expect(url).toBe(
      `https://oneuptime.example.com/notification/call/status-callback/${id.toString()}/${log.statusCallbackToken}${RETRY_FRAGMENT}`,
    );
  });

  test("the server's own account, said or not, adds nothing to the query", () => {
    const log: CallLog = new CallLog();
    log.id = ObjectID.generate();

    const url: string | null = CallService.prepareStatusCallback(
      log,
      NotificationProviderConfig.Global,
    );

    expect(url).toBe(
      `https://oneuptime.example.com/notification/call/status-callback/${log.id.toString()}/${log.statusCallbackToken}${RETRY_FRAGMENT}`,
    );
  });

  test("the project's own account says so in the query", () => {
    const log: CallLog = new CallLog();
    log.id = ObjectID.generate();

    const url: string | null = CallService.prepareStatusCallback(
      log,
      NotificationProviderConfig.Project,
    );

    expect(url).toBe(
      `https://oneuptime.example.com/notification/call/status-callback/${log.id.toString()}/${log.statusCallbackToken}?providerConfig=project${RETRY_FRAGMENT}`,
    );
  });

  test("without a public host: null, and the log is left as it was", () => {
    setHost("");

    const log: CallLog = new CallLog();

    expect(CallService.prepareStatusCallback(log)).toBeNull();
    expect(log.id).toBeNull();
    expect(log.statusCallbackToken).toBeUndefined();
  });
});
