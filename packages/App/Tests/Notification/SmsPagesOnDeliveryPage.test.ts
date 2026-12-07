import SmsService from "../../FeatureSet/Notification/Services/SmsService";
import {
  getDeliveryAnswer,
  getDeliveryBundle,
  readDeliveryFacts,
} from "../../API/AdminHealthDelivery";
import Project from "Common/Models/DatabaseModels/Project";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";
import Redis from "Common/Server/Infrastructure/Redis";
import NotificationService from "Common/Server/Services/NotificationService";
import ProjectService from "Common/Server/Services/ProjectService";
import SmsLogService from "Common/Server/Services/SmsLogService";
import UserOnCallLogTimelineService from "Common/Server/Services/UserOnCallLogTimelineService";
import MessagingBalance from "Common/Server/Utils/Billing/MessagingBalance";
import CustomChannelActionToken from "Common/Server/Utils/OnCall/CustomChannelActionToken";
import ServerSendingOutcomes from "Common/Server/Utils/ServerSending/ServerSendingOutcomes";
import OnCallTimelineRows from "Common/Tests/Server/TestingUtils/OnCallTimelineRows";
import FakeNotificationDeliveryValkey from "Common/Tests/Server/TestingUtils/Redis/FakeNotificationDeliveryValkey";
import TwilioConfig from "Common/Types/CallAndSMS/TwilioConfig";
import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
} from "Common/Types/InstallationHealth/InstallationHealth";
import {
  NotificationDeliveryAnswer,
  NotificationDeliveryBundle,
  NotificationDeliveryChannelSummary,
  NotificationDeliveryFacts,
} from "Common/Types/NotificationDelivery/NotificationDeliveryLedger";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Twilio from "twilio";

/*
 * ON-CALL SMS TWILIO REFUSED, ON ONEUPTIME HEALTH > DELIVERY, WITH NO
 * EXPORTER (#12948).
 *
 * SmsService runs as it is, and so does the metrics code it records
 * through - with no OpenTelemetry exporter, as on a default Docker Compose
 * install. Twilio, the database and Valkey are stood in for. After ten
 * on-call SMS Twilio refused for the account's credentials:
 *
 *   - the Delivery page's answer has ten failures under SMS, with Twilio's
 *     code, what it means and Twilio's page for it;
 *   - Admin Health says on-call pages fail, naming the code;
 *   - the support bundle has them in its hour;
 *   - and no phone number or address is in Valkey, the answer or the
 *     bundle.
 */

jest.mock("twilio", () => {
  return {
    __esModule: true,
    default: jest.fn(),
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

// No billing, and a host Twilio could call back on.
jest.mock("Common/Server/EnvironmentConfig", () => {
  const billingFlag: typeof import("Common/Tests/Server/Enterprise/TestBillingFlag") =
    jest.requireActual(
      "Common/Tests/Server/Enterprise/TestBillingFlag",
    ) as typeof import("Common/Tests/Server/Enterprise/TestBillingFlag");

  const mocked: Record<string, unknown> = billingFlag.withLiveBillingFlag(
    jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );

  mocked["Host"] = "oneuptime.example.com";

  return mocked;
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
import { setTestBillingEnabled } from "Common/Tests/Server/Enterprise/TestBillingFlag";

const PROJECT_ID: ObjectID = new ObjectID(
  "12948000-0000-4000-8000-000000000001",
);

const SERVER_TWILIO: TwilioConfig = {
  accountSid: "AC-server",
  authToken: "server-token",
  primaryPhoneNumber: new Phone("+14155550100"),
  secondaryPhoneNumbers: [],
};

const PROJECT_TWILIO: TwilioConfig = {
  accountSid: "AC-project",
  authToken: "project-token",
  primaryPhoneNumber: new Phone("+14155550199"),
  secondaryPhoneNumbers: [],
};

const TO: Phone = new Phone("+15555550123");

const MESSAGE: string =
  "Incident Checkout down on Site 03. Reply to on-call@example.com.";

let valkey: FakeNotificationDeliveryValkey;
let timeline: OnCallTimelineRows;
let createMessage: jest.Mock;

// Twilio's refusal as its client throws it: a RestException.
function twilioRefusal(code: number): Error {
  return Object.assign(
    new Error(`Authenticate: the 'To' number ${TO.toString()} was refused.`),
    {
      status: 401,
      code: code,
      moreInfo: `https://www.twilio.com/docs/errors/${code}`,
    },
  );
}

async function rejectionOf(promise: Promise<void>): Promise<unknown> {
  try {
    await promise;
  } catch (err) {
    return err;
  }

  throw new Error("Expected the send to be rejected, but it resolved.");
}

// Ten on-call SMS pages, each its own timeline row, as a policy sends them.
async function pageTenTimes(
  customTwilioConfig?: TwilioConfig | undefined,
): Promise<void> {
  for (let index: number = 0; index < 10; index++) {
    const timelineId: ObjectID = ObjectID.generate();

    timeline.add(timelineId, UserNotificationStatus.Sending);

    await rejectionOf(
      SmsService.sendSms(TO, MESSAGE, {
        projectId: PROJECT_ID,
        userOnCallLogTimelineId: timelineId,
        customTwilioConfig: customTwilioConfig,
      }),
    );
  }

  // The counts are written without waiting.
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 0);
  });
}

function sms(
  answer: NotificationDeliveryAnswer,
): NotificationDeliveryChannelSummary {
  return answer.channels.find(
    (channel: NotificationDeliveryChannelSummary): boolean => {
      return channel.channel === "sms";
    },
  )!;
}

function factsWith(
  notificationDelivery: NotificationDeliveryFacts,
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    notificationDelivery: notificationDelivery,
    version: {
      current: "18.1.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
  };
}

beforeEach(() => {
  setTestBillingEnabled(false);
  ServerSendingOutcomes.register(null);

  valkey = new FakeNotificationDeliveryValkey();
  jest.spyOn(Redis, "getClient").mockReturnValue(valkey as never);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);

  (getCallAndSmsGateway as unknown as jest.Mock).mockReset();
  (getCallAndSmsGateway as unknown as jest.Mock).mockResolvedValue(
    null as never,
  );
  (getTwilioConfig as unknown as jest.Mock).mockReset();
  (getTwilioConfig as unknown as jest.Mock).mockResolvedValue(
    SERVER_TWILIO as never,
  );

  createMessage = jest
    .fn()
    .mockRejectedValue(twilioRefusal(20003) as never) as unknown as jest.Mock;
  (Twilio as unknown as jest.Mock).mockReset();
  (Twilio as unknown as jest.Mock).mockImplementation(() => {
    return { messages: { create: createMessage } };
  });

  const project: Project = new Project();
  project._id = PROJECT_ID.toString();
  project.name = "Acme";
  project.enableSmsNotifications = true;
  project.smsOrCallCurrentBalanceInUSDCents = 10000;
  project.lowCallAndSMSBalanceNotificationSentToOwners = true;
  project.notEnabledSmsOrCallNotificationSentToOwners = true;

  jest.spyOn(ProjectService, "findOneById").mockResolvedValue(project);
  jest.spyOn(ProjectService, "updateOneById").mockResolvedValue(1 as never);
  jest
    .spyOn(ProjectService, "sendEmailToProjectOwners")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(NotificationService, "rechargeIfBalanceIsLow")
    .mockResolvedValue(10000 as never);
  jest
    .spyOn(MessagingBalance, "shouldTellOwnersBalanceIsLow")
    .mockResolvedValue(false as never);
  jest
    .spyOn(MessagingBalance, "payForSentMessage")
    .mockResolvedValue(0 as never);

  jest.spyOn(SmsLogService, "create").mockImplementation(((data: {
    data: SmsLog;
  }) => {
    data.data._id = ObjectID.generate().toString();
    return Promise.resolve(data.data);
  }) as never);
  jest
    .spyOn(SmsLogService, "updateColumnsByIdWithoutHooks")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
    .mockResolvedValue(true as never);
  jest
    .spyOn(UserOnCallLogTimelineService, "updateOneById")
    .mockResolvedValue(undefined as never);

  timeline = new OnCallTimelineRows();
  timeline.standIn(UserOnCallLogTimelineService);
  jest
    .spyOn(UserOnCallLogTimelineService, "markNotSent")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(CustomChannelActionToken, "getActionLinks")
    .mockResolvedValue(undefined as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ten on-call SMS Twilio refused, with no exporter", () => {
  test("the Delivery page has ten failures under SMS, with Twilio's code, what it means and its page", async () => {
    await pageTenTimes();

    expect(createMessage).toHaveBeenCalledTimes(10);

    const answer: NotificationDeliveryAnswer = await getDeliveryAnswer();

    expect(answer.isChecked).toBe(true);
    expect(sms(answer).lastHour.counts.failed).toBe(10);
    expect(sms(answer).lastHour.successPercent).toBe(0);
    expect(sms(answer).projectsAffected.lastHour).toEqual({
      server: 1,
      project: 0,
    });
    expect(answer.onCallPages.lastHour.counts.failed).toBe(10);
    expect(answer.reasons).toEqual([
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
    ]);
  });

  test("Admin Health says on-call pages fail, naming the code, and points at the Delivery page", async () => {
    await pageTenTimes();

    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(factsWith(await readDeliveryFacts()));

    expect(
      findings.map((finding: InstallationHealthFinding): unknown => {
        return [finding.level, finding.sentence, finding.adminPath];
      }),
    ).toEqual([
      [
        "fix",
        "10 on-call pages failed to deliver in the last hour: SMS: Twilio 20003 (10).",
        "/admin/health/delivery",
      ],
    ]);
  });

  test("the support bundle has them in their hour", async () => {
    await pageTenTimes();

    const bundle: NotificationDeliveryBundle = await getDeliveryBundle();

    expect(bundle.hours).toHaveLength(24);
    expect(
      bundle.hours.flatMap((hour: NotificationDeliveryBundle["hours"][0]) => {
        return hour.counts;
      }),
    ).toEqual([
      {
        channel: "sms",
        config: "server",
        isOnCallPage: true,
        outcome: "failed",
        reason: "twilio:20003",
        count: 10,
      },
    ]);
  });

  test("no phone number or address is in Valkey, the answer or the bundle", async () => {
    await pageTenTimes();

    const written: string = [
      ...valkey.getEveryKeyAndField(),
      JSON.stringify(await getDeliveryAnswer()),
      JSON.stringify(await getDeliveryBundle()),
    ].join("\n");

    for (const personal of [
      "5555550123",
      "4155550100",
      "@",
      "on-call@example.com",
      "Acme",
    ]) {
      expect({ personal, found: written.includes(personal) }).toEqual({
        personal,
        found: false,
      });
    }
  });

  test("on the project's own Twilio account, counted apart from the server's", async () => {
    await pageTenTimes(PROJECT_TWILIO);

    const answer: NotificationDeliveryAnswer = await getDeliveryAnswer();

    expect(sms(answer).projectsAffected.lastHour).toEqual({
      server: 0,
      project: 1,
    });
    expect(answer.reasons).toEqual([
      expect.objectContaining({
        channel: "sms",
        config: "project",
        reason: "twilio:20003",
        lastHour: 10,
      }),
    ]);
  });
});
