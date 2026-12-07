import SmsService from "../../FeatureSet/Notification/Services/SmsService";
import CallService from "../../FeatureSet/Notification/Services/CallService";
import CallLog from "Common/Models/DatabaseModels/CallLog";
import Project from "Common/Models/DatabaseModels/Project";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";
import CallLogService from "Common/Server/Services/CallLogService";
import NotificationService from "Common/Server/Services/NotificationService";
import ProjectService from "Common/Server/Services/ProjectService";
import SmsLogService from "Common/Server/Services/SmsLogService";
import UserOnCallLogTimelineService from "Common/Server/Services/UserOnCallLogTimelineService";
import MessagingBalance from "Common/Server/Utils/Billing/MessagingBalance";
import CustomChannelActionToken from "Common/Server/Utils/OnCall/CustomChannelActionToken";
import ProjectSendingOutcomes, {
  ProjectSenderType,
  ProjectSendingRecord,
} from "Common/Server/Utils/ProjectSending/ProjectSendingOutcomes";
import ServerSendingOutcomes, {
  ServerSendingOutcome,
} from "Common/Server/Utils/ServerSending/ServerSendingOutcomes";
import CallRequest from "Common/Types/Call/CallRequest";
import TwilioConfig from "Common/Types/CallAndSMS/TwilioConfig";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import { ProjectSendingPart } from "Common/Types/ProjectSending/ProjectSendingHealth";
import { ServerSendingFailureScope } from "Common/Types/ServerSending/ServerSendingStatus";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import Twilio from "twilio";

/*
 * HOW A PROJECT'S OWN TWILIO CONFIG'S SMS AND CALLS WENT, AS THEIR SENDERS
 * TELL IT (#12937).
 *
 * An SMS or a call through a project's own Twilio config tells
 * ProjectSendingOutcomes how it went, naming the config - it went out, or
 * Twilio refused it, with Twilio's words, its code and whose problem that
 * is - so the config's row, Setup Health and its owners can say it fails.
 * One through the server's own account tells the server's channel instead,
 * never a project's config; one the project held back tells nothing.
 */

// Twilio's client stood in for; its TwiML builder, which a call needs, as it is.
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
    SMSDefaultCostInCents: 10,
    SMSHighRiskCostInCents: 10,
    CallDefaultCostInCentsPerMinute: 20,
    CallHighRiskCostInCentsPerMinute: 20,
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
  "12937000-0000-4000-8000-0000000000a1",
);

const CONFIG_ID: ObjectID = new ObjectID(
  "12937000-0000-4000-8000-000000000001",
);

const SERVER_TWILIO: TwilioConfig = {
  accountSid: "AC-server",
  authToken: "server-token",
  primaryPhoneNumber: new Phone("+14155550100"),
  secondaryPhoneNumbers: [],
};

// The project's default config, as ProjectCallSMSConfigService hands it.
const PROJECT_TWILIO: TwilioConfig = {
  accountSid: "AC-project",
  authToken: "rotated-token",
  primaryPhoneNumber: new Phone("+14155550199"),
  secondaryPhoneNumbers: [],
  projectCallSmsConfigId: CONFIG_ID,
};

const TO: Phone = new Phone("+15555550123");

// What the Twilio client throws when Twilio refuses a request.
function twilioRefusal(data: {
  message: string;
  code: number;
  status: number;
}): Error {
  return Object.assign(new Error(data.message), {
    code: data.code,
    status: data.status,
  });
}

function call(): CallRequest {
  return {
    to: TO,
    data: [{ sayMessage: "This is a call from OneUptime" }],
  };
}

let createMessage: jest.Mock;
let createCall: jest.Mock;
let project: Project | null;
const records: Array<ProjectSendingRecord> = [];
const serverOutcomes: Array<ServerSendingOutcome> = [];

beforeEach(() => {
  setTestBillingEnabled(false);
  records.length = 0;
  serverOutcomes.length = 0;

  ProjectSendingOutcomes.register(
    async (record: ProjectSendingRecord): Promise<void> => {
      records.push(record);
    },
  );
  ServerSendingOutcomes.register(
    async (outcome: ServerSendingOutcome): Promise<void> => {
      serverOutcomes.push(outcome);
    },
  );

  (getCallAndSmsGateway as unknown as jest.Mock).mockReset();
  (getCallAndSmsGateway as unknown as jest.Mock).mockResolvedValue(null);
  (getTwilioConfig as unknown as jest.Mock).mockReset();
  (getTwilioConfig as unknown as jest.Mock).mockResolvedValue(SERVER_TWILIO);

  createMessage = jest
    .fn()
    .mockResolvedValue({ status: "queued", sid: "SM-1" });
  createCall = jest.fn().mockResolvedValue({ sid: "CA-1", duration: "0" });
  (Twilio as unknown as jest.Mock).mockReset();
  (Twilio as unknown as jest.Mock).mockImplementation(() => {
    return {
      messages: { create: createMessage },
      calls: { create: createCall },
    };
  });

  project = new Project();
  project._id = PROJECT_ID.toString();
  project.name = "Acme";
  project.enableSmsNotifications = true;
  project.enableCallNotifications = true;
  project.smsOrCallCurrentBalanceInUSDCents = 10000;
  project.lowCallAndSMSBalanceNotificationSentToOwners = true;
  project.notEnabledSmsOrCallNotificationSentToOwners = true;

  jest.spyOn(ProjectService, "findOneById").mockImplementation((() => {
    return Promise.resolve(project);
  }) as never);
  jest.spyOn(ProjectService, "updateOneById").mockResolvedValue(1 as never);
  jest
    .spyOn(ProjectService, "sendEmailToProjectOwners")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(NotificationService, "rechargeIfBalanceIsLow")
    .mockImplementation((() => {
      return Promise.resolve(project?.smsOrCallCurrentBalanceInUSDCents);
    }) as never);
  jest
    .spyOn(MessagingBalance, "shouldTellOwnersBalanceIsLow")
    .mockResolvedValue(false);
  jest.spyOn(MessagingBalance, "payForSentMessage").mockResolvedValue(0);

  jest.spyOn(SmsLogService, "create").mockImplementation(((data: {
    data: SmsLog;
  }) => {
    const row: SmsLog = data.data;
    row._id = ObjectID.generate().toString();
    return Promise.resolve(row);
  }) as never);
  jest
    .spyOn(SmsLogService, "updateColumnsByIdWithoutHooks")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
    .mockResolvedValue(true as never);
  jest.spyOn(CallLogService, "create").mockImplementation(((data: {
    data: CallLog;
  }) => {
    const row: CallLog = data.data;
    row._id = ObjectID.generate().toString();
    return Promise.resolve(row);
  }) as never);
  jest
    .spyOn(UserOnCallLogTimelineService, "findOneById")
    .mockResolvedValue(null as never);
  jest
    .spyOn(UserOnCallLogTimelineService, "updateOneBy")
    .mockResolvedValue(0 as never);
  jest
    .spyOn(UserOnCallLogTimelineService, "markNotSent")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(CustomChannelActionToken, "getActionLinks")
    .mockResolvedValue(null as never);
});

afterEach(() => {
  ProjectSendingOutcomes.register(null);
  ServerSendingOutcomes.register(null);
  jest.restoreAllMocks();
});

describe("an SMS through a project's own Twilio config", () => {
  test("that went out: the config's SMS work", async () => {
    await SmsService.sendSms(TO, "Checkout is down.", {
      projectId: PROJECT_ID,
      customTwilioConfig: PROJECT_TWILIO,
    });

    expect(createMessage).toHaveBeenCalledTimes(1);
    expect(records).toHaveLength(1);
    expect(records[0]!.projectId.toString()).toBe(PROJECT_ID.toString());
    expect(records[0]!.senderType).toBe(ProjectSenderType.TwilioConfig);
    expect(records[0]!.senderId.toString()).toBe(CONFIG_ID.toString());
    expect(records[0]!.outcome).toEqual({
      kind: ProjectSendingPart.SMS,
      succeeded: true,
    });
    // The server's own channel is told nothing of it.
    expect(serverOutcomes).toEqual([]);
  });

  test("whose auth token Twilio refused: Twilio's words, 20003, and its account's", async () => {
    createMessage.mockRejectedValue(
      twilioRefusal({ message: "Authenticate", code: 20003, status: 401 }),
    );

    await SmsService.sendSms(TO, "Checkout is down.", {
      projectId: PROJECT_ID,
      customTwilioConfig: PROJECT_TWILIO,
    }).catch(() => {
      // Thrown or not, the outcome is what is read here.
    });

    expect(records).toHaveLength(1);
    expect(records[0]!.senderId.toString()).toBe(CONFIG_ID.toString());
    expect(records[0]!.outcome).toMatchObject({
      kind: ProjectSendingPart.SMS,
      succeeded: false,
      errorCode: "20003",
      scope: ServerSendingFailureScope.Server,
      isAccountWide: true,
    });
    expect(records[0]!.outcome.reason).toContain("Authenticate");
    expect(serverOutcomes).toEqual([]);
  });

  test("to a number that is not one (21211): that recipient's, never the config's", async () => {
    createMessage.mockRejectedValue(
      twilioRefusal({
        message: "The 'To' number +15555550123 is not a valid phone number.",
        code: 21211,
        status: 400,
      }),
    );

    await SmsService.sendSms(TO, "Checkout is down.", {
      projectId: PROJECT_ID,
      customTwilioConfig: PROJECT_TWILIO,
    }).catch(() => {
      // Thrown or not, the outcome is what is read here.
    });

    expect(records[0]!.outcome).toMatchObject({
      succeeded: false,
      errorCode: "21211",
      scope: ServerSendingFailureScope.Recipient,
      isAccountWide: false,
    });
  });

  test("held back by the project - SMS switched off - tells nothing", async () => {
    project!.enableSmsNotifications = false;

    await SmsService.sendSms(TO, "Checkout is down.", {
      projectId: PROJECT_ID,
      customTwilioConfig: PROJECT_TWILIO,
    }).catch(() => {
      // Thrown or not, the outcome is what is read here.
    });

    expect(createMessage).not.toHaveBeenCalled();
    expect(records).toEqual([]);
  });
});

describe("an SMS through the server's own Twilio account", () => {
  test("never tells a project's config, whether it goes out or not", async () => {
    await SmsService.sendSms(TO, "Checkout is down.", {
      projectId: PROJECT_ID,
    });

    createMessage.mockRejectedValue(
      twilioRefusal({ message: "Authenticate", code: 20003, status: 401 }),
    );

    await SmsService.sendSms(TO, "Checkout is down.", {
      projectId: PROJECT_ID,
    }).catch(() => {
      // Thrown or not, the outcome is what is read here.
    });

    expect(records).toEqual([]);
    expect(serverOutcomes).toHaveLength(2);
  });
});

describe("a call through a project's own Twilio config", () => {
  test("that went out: the config's calls work", async () => {
    await CallService.makeCall(call(), {
      projectId: PROJECT_ID,
      customTwilioConfig: PROJECT_TWILIO,
    });

    expect(createCall).toHaveBeenCalledTimes(1);
    expect(records).toHaveLength(1);
    expect(records[0]!.outcome).toEqual({
      kind: ProjectSendingPart.Call,
      succeeded: true,
    });
    expect(serverOutcomes).toEqual([]);
  });

  test("that Twilio refused: why, and whose problem it is", async () => {
    createCall.mockRejectedValue(
      twilioRefusal({
        message: "Account is not active",
        code: 20005,
        status: 401,
      }),
    );

    await CallService.makeCall(call(), {
      projectId: PROJECT_ID,
      customTwilioConfig: PROJECT_TWILIO,
    }).catch(() => {
      // Thrown or not, the outcome is what is read here.
    });

    expect(records).toHaveLength(1);
    expect(records[0]!.outcome).toMatchObject({
      kind: ProjectSendingPart.Call,
      succeeded: false,
      errorCode: "20005",
      isAccountWide: true,
    });
    expect(records[0]!.outcome.reason).toContain("Account is not active");
  });

  test("through the server's own account: never a project's config", async () => {
    await CallService.makeCall(call(), { projectId: PROJECT_ID });

    expect(records).toEqual([]);
  });
});
