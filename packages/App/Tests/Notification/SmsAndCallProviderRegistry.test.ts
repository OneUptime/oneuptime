import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import SmsService from "../../FeatureSet/Notification/Services/SmsService";
import CallService from "../../FeatureSet/Notification/Services/CallService";
import SmsProviderRegistry from "../../FeatureSet/Notification/Providers/SmsProviderRegistry";
import OutboundCallProviderRegistry from "../../FeatureSet/Notification/Providers/OutboundCallProviderRegistry";
import CallProviderFactory from "../../FeatureSet/Notification/Providers/CallProviderFactory";
import {
  ISmsProvider,
  SmsProviderSendInput,
  SmsProviderSendResult,
} from "../../FeatureSet/Notification/Providers/ISmsProvider";
import {
  CallProviderSendInput,
  CallProviderSendResult,
} from "../../FeatureSet/Notification/Providers/IOutboundCallProvider";
import Project from "Common/Models/DatabaseModels/Project";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";
import CallLog from "Common/Models/DatabaseModels/CallLog";
import ProjectService from "Common/Server/Services/ProjectService";
import SmsLogService from "Common/Server/Services/SmsLogService";
import CallLogService from "Common/Server/Services/CallLogService";
import NotificationService from "Common/Server/Services/NotificationService";
import UserOnCallLogTimelineService from "Common/Server/Services/UserOnCallLogTimelineService";
import MessagingBalance from "Common/Server/Utils/Billing/MessagingBalance";
import CustomChannelActionToken from "Common/Server/Utils/OnCall/CustomChannelActionToken";
import OnCallTimelineRows from "Common/Tests/Server/TestingUtils/OnCallTimelineRows";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import { ResolvedCallAndSmsProviderConfig } from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import CallAndSmsProviderResolver from "Common/Types/CallAndSMS/CallAndSmsProviderResolver";
import { TwilioConfigUse } from "Common/Types/CallAndSMS/TwilioConfigUse";
import { TwilioMessageKind } from "Common/Utils/Project/TwilioAccount";
import CallRequest from "Common/Types/Call/CallRequest";
import CallStatus from "Common/Types/Call/CallStatus";
import { ICallProvider } from "Common/Types/Call/CallProvider";
import CallProviderType from "Common/Types/Call/CallProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import SmsStatus from "Common/Types/SmsStatus";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import Twilio from "twilio";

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
    getGlobalSmsProviderConfig: jest.fn(),
    getGlobalCallProviderConfig: jest.fn(),
  };
});

import {
  getCallAndSmsGateway,
  getGlobalCallProviderConfig,
  getGlobalSmsProviderConfig,
  getTwilioConfig,
} from "../../FeatureSet/Notification/Config";
import { setTestBillingEnabled } from "Common/Tests/Server/Enterprise/TestBillingFlag";

const PROJECT_ID: ObjectID = new ObjectID(
  "99000000-0000-4000-8000-000000000001",
);
const TIMELINE_ID: ObjectID = new ObjectID(
  "99000000-0000-4000-8000-000000000002",
);
const TO_PHONE: Phone = new Phone("+15555550199");

describe("Multi-provider SMS & Call registry and mix-and-match dispatch", () => {
  let smsLogs: Array<SmsLog>;
  let smsLogUpdates: Array<Record<string, unknown>>;
  let callLogs: Array<CallLog>;
  let timeline: OnCallTimelineRows;
  let createTwilioCall: jest.Mock;
  let createTwilioMessage: jest.Mock;
  let paySpy: jest.SpyInstance;

  beforeEach(() => {
    setTestBillingEnabled(false);

    (getCallAndSmsGateway as unknown as jest.Mock).mockReset();
    (getCallAndSmsGateway as unknown as jest.Mock).mockResolvedValue(null);
    (getTwilioConfig as unknown as jest.Mock).mockReset();
    (getTwilioConfig as unknown as jest.Mock).mockResolvedValue(null);
    (getGlobalSmsProviderConfig as unknown as jest.Mock).mockReset();
    (getGlobalSmsProviderConfig as unknown as jest.Mock).mockResolvedValue(
      null,
    );
    (getGlobalCallProviderConfig as unknown as jest.Mock).mockReset();
    (getGlobalCallProviderConfig as unknown as jest.Mock).mockResolvedValue(
      null,
    );

    createTwilioMessage = jest
      .fn()
      .mockResolvedValue({ sid: "SM-twilio", status: "queued" });
    createTwilioCall = jest
      .fn()
      .mockResolvedValue({ sid: "CA-twilio", duration: "0" });
    (Twilio as unknown as jest.Mock).mockReset();
    (Twilio as unknown as jest.Mock).mockImplementation(() => {
      return {
        messages: { create: createTwilioMessage },
        calls: { create: createTwilioCall },
      };
    });

    const project: Project = new Project();
    project._id = PROJECT_ID.toString();
    project.name = "MixMatchCorp";
    project.enableSmsNotifications = true;
    project.enableCallNotifications = true;
    project.smsOrCallCurrentBalanceInUSDCents = 5000;
    project.lowCallAndSMSBalanceNotificationSentToOwners = true;
    project.notEnabledSmsOrCallNotificationSentToOwners = true;

    jest
      .spyOn(ProjectService, "findOneById")
      .mockResolvedValue(project as never);
    jest.spyOn(ProjectService, "updateOneById").mockResolvedValue(1 as never);
    jest
      .spyOn(ProjectService, "sendEmailToProjectOwners")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(NotificationService, "rechargeIfBalanceIsLow")
      .mockResolvedValue(5000 as never);
    jest
      .spyOn(MessagingBalance, "shouldTellOwnersBalanceIsLow")
      .mockResolvedValue(false);
    paySpy = jest
      .spyOn(MessagingBalance, "payForSentMessage")
      .mockResolvedValue(0);

    smsLogs = [];
    smsLogUpdates = [];
    jest.spyOn(SmsLogService, "create").mockImplementation(((data: {
      data: SmsLog;
    }) => {
      const row: SmsLog = data.data;
      row._id = ObjectID.generate().toString();
      smsLogs.push(Object.assign(new SmsLog(), row));
      return Promise.resolve(row);
    }) as never);
    jest
      .spyOn(SmsLogService, "updateColumnsByIdWithoutHooks")
      .mockImplementation(((data: Record<string, unknown>) => {
        smsLogUpdates.push(data);
        return Promise.resolve();
      }) as never);
    jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockImplementation(((data: Record<string, unknown>) => {
        smsLogUpdates.push(data);
        return Promise.resolve(true);
      }) as never);

    callLogs = [];
    jest.spyOn(CallLogService, "create").mockImplementation(((data: {
      data: CallLog;
    }) => {
      callLogs.push(data.data);
      return Promise.resolve(data.data);
    }) as never);

    timeline = new OnCallTimelineRows();
    timeline.add(TIMELINE_ID, UserNotificationStatus.Sending);
    timeline.standIn(UserOnCallLogTimelineService);
    jest
      .spyOn(UserOnCallLogTimelineService, "markNotSent")
      .mockResolvedValue(undefined as never);

    jest.spyOn(CustomChannelActionToken, "getActionLinks").mockResolvedValue({
      acknowledge: "https://oneuptime.example.com/ack",
      escalate: "https://oneuptime.example.com/esc",
      resolve: "https://oneuptime.example.com/res",
    });
  });

  afterEach(() => {
    SmsProviderRegistry.clear();
    OutboundCallProviderRegistry.clear();
    CallProviderFactory.clearRegisteredIncomingProviders();
    jest.restoreAllMocks();
  });

  test("mix-and-match global: SMPP for SMS and Twilio for Calls independently", async () => {
    const smppSend: jest.Mock = jest.fn(
      async (input: SmsProviderSendInput): Promise<SmsProviderSendResult> => {
        expect(input.to.toString()).toBe("+15555550199");
        expect(input.config.providerType).toBe(CallAndSmsProviderType.Smpp);
        return {
          status: SmsStatus.Sent,
          statusMessage: "Submitted to SMPP SMSC.",
          providerMessageId: "smpp-msg-9001",
          fromNumber: new Phone("+14155550111"),
        };
      },
    );

    const mockSmppProvider: ISmsProvider = {
      providerType: CallAndSmsProviderType.Smpp,
      sendSms: smppSend,
    };

    SmsProviderRegistry.register(mockSmppProvider);

    (getGlobalSmsProviderConfig as unknown as jest.Mock).mockResolvedValue({
      providerType: CallAndSmsProviderType.Smpp,
      providerConfig: { host: "smsc.internal", port: 2775 },
      providerSecrets: { systemId: "sys", password: "pw" },
    } satisfies ResolvedCallAndSmsProviderConfig);

    (getTwilioConfig as unknown as jest.Mock).mockResolvedValue({
      accountSid: "AC123",
      authToken: "tok",
      primaryPhoneNumber: new Phone("+14155550100"),
      secondaryPhoneNumbers: [],
    });

    await SmsService.sendSms(TO_PHONE, "DB primary failover", {
      projectId: PROJECT_ID,
      userOnCallLogTimelineId: TIMELINE_ID,
    });

    expect(smppSend).toHaveBeenCalledTimes(1);
    expect(createTwilioMessage).not.toHaveBeenCalled();
    expect(smsLogs[0]!.providerType).toBe(CallAndSmsProviderType.Smpp);
    expect(smsLogUpdates[0]).toMatchObject({
      data: {
        status: SmsStatus.Sent,
        providerMessageId: "smpp-msg-9001",
        statusMessage: "Submitted to SMPP SMSC.",
      },
    });

    const callReq: CallRequest = {
      to: TO_PHONE,
      data: [{ sayMessage: "DB primary failover" }],
    };

    await CallService.makeCall(callReq, {
      projectId: PROJECT_ID,
    });

    expect(createTwilioCall).toHaveBeenCalledTimes(1);
    expect(callLogs[0]!.providerType).toBe(CallAndSmsProviderType.Twilio);
  });

  test("project-level non-Twilio providers: customProviderConfig overrides global and skips billing", async () => {
    setTestBillingEnabled(true);

    const telnyxSmsMock: jest.Mock = jest.fn(
      async (): Promise<SmsProviderSendResult> => {
        return {
          status: SmsStatus.Sent,
          statusMessage: "Accepted by Telnyx.",
          providerMessageId: "telnyx-sms-42",
          fromNumber: new Phone("+18005550101"),
        };
      },
    );

    const sipCallMock: jest.Mock = jest.fn(
      async (input: CallProviderSendInput): Promise<CallProviderSendResult> => {
        expect(input.spokenMessage).toContain("API latency spike");
        expect(input.actions?.acknowledge).toBe(
          "https://oneuptime.example.com/ack",
        );
        return {
          status: CallStatus.Success,
          statusMessage: "Dispatched to SIP Voice Gateway.",
          providerCallId: "sip-call-77",
          fromNumber: new Phone("+18005550102"),
        };
      },
    );

    SmsProviderRegistry.register({
      providerType: CallAndSmsProviderType.Telnyx,
      sendSms: telnyxSmsMock,
    });

    OutboundCallProviderRegistry.register({
      providerType: CallAndSmsProviderType.SipVoiceGateway,
      makeCall: sipCallMock,
    });

    const projectSmsProvider: ResolvedCallAndSmsProviderConfig = {
      providerType: CallAndSmsProviderType.Telnyx,
      configId: ObjectID.generate().toString(),
      use: TwilioConfigUse.SmsOnly,
      providerConfig: { fromNumber: "+18005550101" },
      providerSecrets: { apiKey: "KEY_123" },
    };

    const projectCallProvider: ResolvedCallAndSmsProviderConfig = {
      providerType: CallAndSmsProviderType.SipVoiceGateway,
      configId: ObjectID.generate().toString(),
      use: TwilioConfigUse.CallsOnly,
      providerConfig: { gatewayUrl: "http://sip-gateway.local:3500" },
      providerSecrets: { sharedSecret: "s".repeat(32) },
    };

    await SmsService.sendSms(TO_PHONE, "API latency spike", {
      projectId: PROJECT_ID,
      customProviderConfig: projectSmsProvider,
    });

    await CallService.makeCall(
      {
        to: TO_PHONE,
        data: [{ sayMessage: "API latency spike" }],
      },
      {
        projectId: PROJECT_ID,
        userOnCallLogTimelineId: TIMELINE_ID,
        customProviderConfig: projectCallProvider,
      },
    );

    expect(telnyxSmsMock).toHaveBeenCalledTimes(1);
    expect(sipCallMock).toHaveBeenCalledTimes(1);
    expect(paySpy).not.toHaveBeenCalled();
    expect(smsLogs[0]!.providerType).toBe(CallAndSmsProviderType.Telnyx);
    expect(callLogs[0]!.providerType).toBe(
      CallAndSmsProviderType.SipVoiceGateway,
    );
    expect(callLogs[0]!.providerCallId).toBe("sip-call-77");
    expect(timeline.writes[0]).toMatchObject({
      id: TIMELINE_ID.toString(),
      data: {
        status: UserNotificationStatus.Sent,
        statusMessage: "Dispatched to SIP Voice Gateway.",
      },
    });
  });

  test("unregistered provider fails cleanly with BadDataException without falling back to Twilio", async () => {
    (getTwilioConfig as unknown as jest.Mock).mockResolvedValue({
      accountSid: "AC123",
      authToken: "tok",
      primaryPhoneNumber: new Phone("+14155550100"),
      secondaryPhoneNumbers: [],
    });

    (getGlobalSmsProviderConfig as unknown as jest.Mock).mockResolvedValue({
      providerType: CallAndSmsProviderType.Sinch,
      providerConfig: { servicePlanId: "sp-1", fromNumber: "+14155550123" },
      providerSecrets: { apiToken: "tok" },
    } satisfies ResolvedCallAndSmsProviderConfig);

    await expect(
      SmsService.sendSms(TO_PHONE, "Test", { projectId: PROJECT_ID }),
    ).rejects.toBeInstanceOf(BadDataException);

    expect(createTwilioMessage).not.toHaveBeenCalled();
  });

  test("CallProviderFactory registers and resolves non-Twilio incoming-call providers with custom content type", () => {
    const mockVonageProvider: ICallProvider = {
      providerType: CallProviderType.Vonage,
      getResponseContentType: (): "application/json" => {
        return "application/json";
      },
      searchAvailableNumbers: jest.fn(),
      listOwnedNumbers: jest.fn(),
      purchaseNumber: jest.fn(),
      assignExistingNumber: jest.fn(),
      releaseNumber: jest.fn(),
      updateWebhookUrl: jest.fn(),
      generateGreetingResponse: jest.fn(),
      generateDialResponse: jest.fn(),
      generateHangupResponse: jest.fn(),
      generateEscalationResponse: jest.fn(),
      getGreetingLanguage: jest.fn(),
      validateWebhookSignature: jest.fn(),
      parseIncomingCallWebhook: jest.fn(),
      parseDialStatusWebhook: jest.fn(),
    } as unknown as ICallProvider;

    CallProviderFactory.registerIncomingProvider(
      CallAndSmsProviderType.Vonage,
      (): ICallProvider => {
        return mockVonageProvider;
      },
    );

    const resolved: ICallProvider =
      CallProviderFactory.getProviderForResolvedConfig({
        providerType: CallAndSmsProviderType.Vonage,
        providerConfig: { applicationId: "app-1", fromNumber: "+15551234567" },
        providerSecrets: { privateKeyPem: "-----BEGIN PRIVATE KEY-----" },
      });

    expect(resolved).toBe(mockVonageProvider);
    expect(resolved.getResponseContentType?.()).toBe("application/json");
  });

  test("CallAndSmsProviderResolver.toCustomProviderOption returns empty object for Twilio and resolved config for non-Twilio", () => {
    expect(
      CallAndSmsProviderResolver.toCustomProviderOption(
        undefined,
        TwilioMessageKind.SMS,
      ),
    ).toEqual({});

    expect(
      CallAndSmsProviderResolver.toCustomProviderOption(
        {
          providerType: CallAndSmsProviderType.Twilio,
          usedFor: TwilioConfigUse.CallsAndSms,
        },
        TwilioMessageKind.SMS,
      ),
    ).toEqual({});

    const option: {
      customProviderConfig?: ResolvedCallAndSmsProviderConfig | undefined;
    } = CallAndSmsProviderResolver.toCustomProviderOption(
      {
        _id: "cfg-1",
        providerType: CallAndSmsProviderType.Telnyx,
        usedFor: TwilioConfigUse.SmsOnly,
        providerConfig: { fromNumber: "+14155550123" },
        providerSecrets: JSON.stringify({ apiKey: "KEY_secret" }),
      },
      TwilioMessageKind.SMS,
    );

    expect(option.customProviderConfig?.providerType).toBe(
      CallAndSmsProviderType.Telnyx,
    );
    expect(option.customProviderConfig?.configId).toBe("cfg-1");

    // CallsOnly config must not resolve for SMS
    expect(
      CallAndSmsProviderResolver.toCustomProviderOption(
        {
          _id: "cfg-2",
          providerType: CallAndSmsProviderType.Telnyx,
          usedFor: TwilioConfigUse.CallsOnly,
          providerConfig: { fromNumber: "+14155550123" },
          providerSecrets: JSON.stringify({ apiKey: "KEY_secret" }),
        },
        TwilioMessageKind.SMS,
      ),
    ).toEqual({});
  });
});
