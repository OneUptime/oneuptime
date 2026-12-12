import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import crypto from "crypto";
import type { SpyInstance } from "jest-mock";
import CallLog from "Common/Models/DatabaseModels/CallLog";
import ProjectCallSMSConfig from "Common/Models/DatabaseModels/ProjectCallSMSConfig";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";
import CallLogService from "Common/Server/Services/CallLogService";
import ProjectCallSMSConfigService from "Common/Server/Services/ProjectCallSMSConfigService";
import SmsLogService from "Common/Server/Services/SmsLogService";
import * as OnCallNotificationStatus from "Common/Server/Utils/OnCall/OnCallNotificationStatus";
import NotificationDeliveryMetrics, {
  NotificationDeliveryChannel,
  NotificationDeliveryProvider,
  NotificationDeliveryStatus,
  NotificationProviderConfig,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import URL from "Common/Types/API/URL";
import CallRequest from "Common/Types/Call/CallRequest";
import CallStatus from "Common/Types/Call/CallStatus";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import SmsStatus from "Common/Types/SmsStatus";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import * as NotificationConfig from "../../FeatureSet/Notification/Config";
import {
  isValidAzureAcsEndpoint,
  signAzureAcsRequest,
} from "../../FeatureSet/Notification/Providers/AzureAcs/AzureAcsAuth";
import AzureAcsCallProvider, {
  clearAzureAcsInMemoryCallState,
  resolveAzureNeuralVoice,
} from "../../FeatureSet/Notification/Providers/AzureAcs/AzureAcsCallProvider";
import {
  AzureAcsCallOutcome,
  mapAzureAcsCallEvent,
  mapAzureDtmfTonesToDigits,
  processAzureAcsCallEventsWebhook,
  processAzureEventGridSmsWebhook,
} from "../../FeatureSet/Notification/Providers/AzureAcs/AzureAcsEventCallback";
import AzureAcsSmsProvider from "../../FeatureSet/Notification/Providers/AzureAcs/AzureAcsSmsProvider";
import { CallProviderSendResult } from "../../FeatureSet/Notification/Providers/IOutboundCallProvider";
import { SmsProviderSendResult } from "../../FeatureSet/Notification/Providers/ISmsProvider";
import OutboundCallProviderRegistry from "../../FeatureSet/Notification/Providers/OutboundCallProviderRegistry";
import { ensureDefaultCallAndSmsProvidersRegistered } from "../../FeatureSet/Notification/Providers/RegisterDefaultProviders";
import SmsProviderRegistry from "../../FeatureSet/Notification/Providers/SmsProviderRegistry";
import ProviderHttpClient, {
  ProviderHttpRequest,
  ProviderHttpResponse,
} from "../../FeatureSet/Notification/Utils/ProviderHttpClient";
import MessageLogRow from "./Fixtures/MessageLogRow";

const TEST_ACCESS_KEY: string = Buffer.from(
  "azure-acs-super-secret-32-byte-key!!",
  "utf8",
).toString("base64");

describe("AzureAcsAuth HMAC-SHA256 & Sovereign Cloud Endpoints", () => {
  test("computes exact canonical ACS HMAC-SHA256 signature and validates commercial & Azure Gov endpoints", () => {
    expect(
      isValidAzureAcsEndpoint("https://oneuptime.communication.azure.com"),
    ).toBe(true);
    expect(
      isValidAzureAcsEndpoint("https://oneuptime-gov.communication.azure.us"),
    ).toBe(true);
    expect(isValidAzureAcsEndpoint("https://evil.example.com")).toBe(false);
    expect(
      isValidAzureAcsEndpoint("http://oneuptime.communication.azure.com"),
    ).toBe(false);

    const fixedDate: Date = new Date("2026-12-07T19:00:00.000Z");
    const body: string = '{"from":"+14155550100"}';
    const signed: {
      headers: Record<string, string>;
      stringToSign: string;
      signature: string;
    } = signAzureAcsRequest({
      method: "POST",
      url: "https://oneuptime-gov.communication.azure.us/sms?api-version=2021-03-07",
      body,
      accessKey: TEST_ACCESS_KEY,
      date: fixedDate,
    });

    const expectedHash: string = crypto
      .createHash("sha256")
      .update(body, "utf8")
      .digest("base64");
    const expectedStringToSign: string = `POST\n/sms?api-version=2021-03-07\nMon, 07 Dec 2026 19:00:00 GMT;oneuptime-gov.communication.azure.us;${expectedHash}`;
    const expectedSig: string = crypto
      .createHmac("sha256", Buffer.from(TEST_ACCESS_KEY, "base64"))
      .update(expectedStringToSign, "utf8")
      .digest("base64");

    expect(signed.stringToSign).toBe(expectedStringToSign);
    expect(signed.signature).toBe(expectedSig);
    expect(signed.headers["Authorization"]).toBe(
      `HMAC-SHA256 SignedHeaders=x-ms-date;host;x-ms-content-sha256&Signature=${expectedSig}`,
    );
  });
});

describe("Azure Communication Services SMS, Call Automation & Event Grid", () => {
  let httpSpy: SpyInstance<typeof ProviderHttpClient.request>;

  beforeEach(() => {
    httpSpy = jest.spyOn(ProviderHttpClient, "request");
    clearAzureAcsInMemoryCallState();
  });

  afterEach(() => {
    jest.restoreAllMocks();
    clearAzureAcsInMemoryCallState();
  });

  test("registers AzureCommunicationServices in SMS and Outbound Call registries", () => {
    ensureDefaultCallAndSmsProvidersRegistered();
    expect(
      SmsProviderRegistry.has(
        CallAndSmsProviderType.AzureCommunicationServices,
      ),
    ).toBe(true);
    expect(
      OutboundCallProviderRegistry.has(
        CallAndSmsProviderType.AzureCommunicationServices,
      ),
    ).toBe(true);
  });

  test("AzureAcsSmsProvider sends HMAC-signed SMS to Azure Gov and rejects unsuccessful recipient items", async () => {
    httpSpy.mockResolvedValueOnce({
      status: 202,
      headers: {},
      bodyText: JSON.stringify({
        value: [
          {
            to: "+15551234567",
            messageId: "acs-sms-msg-501",
            httpStatusCode: 202,
            successful: true,
          },
        ],
      }),
      attempts: 1,
    } satisfies ProviderHttpResponse);

    const smsLogId: ObjectID = ObjectID.generate();
    const res: SmsProviderSendResult = await AzureAcsSmsProvider.sendSms({
      to: new Phone("+15551234567"),
      message: "Azure Gov outage alert",
      config: {
        providerType: CallAndSmsProviderType.AzureCommunicationServices,
        providerConfig: {
          endpoint: "https://my-agency.communication.azure.us",
          fromNumber: "+14155550100",
        },
        providerSecrets: {
          accessKey: TEST_ACCESS_KEY,
        },
      },
      smsLogId,
      isSensitive: false,
    });

    expect(res.status).toBe(SmsStatus.Sent);
    expect(res.providerMessageId).toBe("acs-sms-msg-501");
    expect(res.awaitsCallback).toBe(true);

    const req: ProviderHttpRequest = httpSpy.mock.calls[0]![0];
    expect(req.url).toBe(
      "https://my-agency.communication.azure.us/sms?api-version=2021-03-07",
    );
    expect(req.headers!["Authorization"]).toMatch(
      /^HMAC-SHA256 SignedHeaders=/,
    );
    const body: Record<string, unknown> = JSON.parse(req.body!) as Record<
      string,
      unknown
    >;
    expect(body["smsSendOptions"]).toEqual({
      enableDeliveryReport: true,
      tag: smsLogId.toString(),
    });

    // Recipient rejected
    httpSpy.mockResolvedValueOnce({
      status: 202,
      headers: {},
      bodyText: JSON.stringify({
        value: [
          {
            to: "+15551234567",
            httpStatusCode: 400,
            successful: false,
            errorMessage: "Opted out",
          },
        ],
      }),
      attempts: 1,
    });
    await expect(
      AzureAcsSmsProvider.sendSms({
        to: new Phone("+15551234567"),
        message: "Test",
        config: {
          providerType: CallAndSmsProviderType.AzureCommunicationServices,
          providerConfig: {
            endpoint: "https://my-agency.communication.azure.com",
            fromNumber: "+14155550100",
          },
          providerSecrets: { accessKey: TEST_ACCESS_KEY },
        },
        isSensitive: false,
      }),
    ).rejects.toBeInstanceOf(BadDataException);
  });

  test("AzureAcsCallProvider places Call Automation call and handles CallConnected -> :recognize DTMF -> RecognizeCompleted -> :terminate", async () => {
    expect(resolveAzureNeuralVoice("", "ja-JP")).toBe("ja-JP-NanamiNeural");
    expect(mapAzureDtmfTonesToDigits(["one", "pound"])).toBe("1#");

    const callLogId: ObjectID = ObjectID.generate();
    const timelineId: ObjectID = ObjectID.generate();

    httpSpy.mockResolvedValueOnce({
      status: 201,
      headers: {},
      bodyText: JSON.stringify({ callConnectionId: "acs-conn-900" }),
      attempts: 1,
    });

    const callRequest: CallRequest = {
      to: new Phone("+15559876543"),
      data: [
        { sayMessage: "Payment gateway down." },
        {
          introMessage: "Press 1 to acknowledge.",
          numDigits: 1,
          timeoutInSeconds: 10,
          responseUrl: URL.fromString(
            "https://oneuptime.example/api/on-call/keypad/99",
          ),
          noInputMessage: "Goodbye.",
          onInputCallRequest: {
            default: { sayMessage: "Invalid input." },
          },
        },
      ],
    };

    const callRes: CallProviderSendResult = await AzureAcsCallProvider.makeCall(
      {
        callRequest,
        spokenMessage: "Payment gateway down.",
        config: {
          providerType: CallAndSmsProviderType.AzureCommunicationServices,
          providerConfig: {
            endpoint: "https://my-org.communication.azure.com",
            fromNumber: "+14155550100",
            cognitiveServicesEndpoint:
              "https://my-speech.cognitiveservices.azure.com",
          },
          providerSecrets: { accessKey: TEST_ACCESS_KEY },
        },
        callLogId,
        statusCallbackUrl: `https://oneuptime.example/notification/call/status-callback/${callLogId.toString()}/acs-tok-1`,
        isSensitive: false,
      },
    );

    expect(callRes.status).toBe(CallStatus.Success);
    expect(callRes.providerCallId).toBe("acs-conn-900");

    // Now simulate CloudEvents callbacks: CallConnected -> :recognize, then RecognizeCompleted -> keypad bridge + :terminate
    jest.spyOn(CallLogService, "findOneById").mockResolvedValue({
      id: callLogId,
      status: CallStatus.Calling,
      statusCallbackToken: "acs-tok-1",
      userOnCallLogTimelineId: timelineId,
      createdAt: new Date(Date.now() - 1000),
    } as unknown as CallLog);
    jest
      .spyOn(CallLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.AzureCommunicationServices,
        providerConfig: {
          endpoint: "https://my-org.communication.azure.com",
        },
        providerSecrets: { accessKey: TEST_ACCESS_KEY },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);

    httpSpy.mockResolvedValue({
      status: 202,
      headers: {},
      bodyText: "{}",
      attempts: 1,
    });

    // Event 1: CallConnected -> calls :recognize
    const connectedOutcome: { statusCode: number; message: string } =
      await processAzureAcsCallEventsWebhook({
        callLogIdRaw: callLogId.toString(),
        token: "acs-tok-1",
        events: [
          {
            type: "Microsoft.Communication.CallConnected",
            data: { callConnectionId: "acs-conn-900" },
          },
        ],
      });
    expect(connectedOutcome.statusCode).toBe(200);
    expect(httpSpy.mock.calls[1]![0].url).toContain(
      "/calling/callConnections/acs-conn-900:recognize",
    );

    // Event 2: RecognizeCompleted with DTMF "one" -> POSTs Digits=1 to keypad URL and terminates call
    const recOutcome: { statusCode: number; message: string } =
      await processAzureAcsCallEventsWebhook({
        callLogIdRaw: callLogId.toString(),
        token: "acs-tok-1",
        events: [
          {
            type: "Microsoft.Communication.RecognizeCompleted",
            data: {
              callConnectionId: "acs-conn-900",
              dtmfResult: { tones: ["one"] },
            },
          },
        ],
      });
    expect(recOutcome.statusCode).toBe(200);
    expect(httpSpy.mock.calls[2]![0].url).toBe(
      "https://oneuptime.example/api/on-call/keypad/99",
    );
    expect(httpSpy.mock.calls[2]![0].body).toBe("Digits=1");
    expect(httpSpy.mock.calls[3]![0].url).toContain(
      "/calling/callConnections/acs-conn-900:terminate",
    );
  });

  test("Event Grid webhook handles SubscriptionValidation handshake and SMSDeliveryReportReceived", async () => {
    const smsLogId: ObjectID = ObjectID.generate();
    const timelineId: ObjectID = ObjectID.generate();

    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.AzureCommunicationServices,
        providerConfig: { endpoint: "https://my-org.communication.azure.com" },
        providerSecrets: { webhookSecret: "eg-secret-77" },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);

    // 1. Unauthorized token -> 403
    const denied: { statusCode: number } =
      await processAzureEventGridSmsWebhook({
        token: "bad-tok",
        events: [],
      });
    expect(denied.statusCode).toBe(403);

    // 2. Event Grid SubscriptionValidation handshake
    const handshake: {
      statusCode: number;
      jsonBody?: Record<string, unknown> | undefined;
    } = await processAzureEventGridSmsWebhook({
      token: "eg-secret-77",
      events: [
        {
          eventType: "Microsoft.EventGrid.SubscriptionValidationEvent",
          data: { validationCode: "VAL-CODE-999" },
        },
      ],
    });
    expect(handshake.statusCode).toBe(200);
    expect(handshake.jsonBody).toEqual({ validationResponse: "VAL-CODE-999" });

    const smsProjectId: ObjectID = ObjectID.generate();
    const foreignProjectId: ObjectID = ObjectID.generate();

    // 3. SMSDeliveryReportReceived -> updates SmsLog, metrics, and on-call timeline
    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue({
      id: smsLogId,
      projectId: smsProjectId,
      providerType: CallAndSmsProviderType.AzureCommunicationServices,
      status: SmsStatus.Sent,
      userOnCallLogTimelineId: timelineId,
      createdAt: new Date(Date.now() - 500),
    } as unknown as SmsLog);
    const casSpy: SpyInstance<
      typeof SmsLogService.compareAndSetColumnsByIdWithoutHooks
    > = jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});
    const timelineSpy: SpyInstance<
      typeof OnCallNotificationStatus.recordProviderReport
    > = jest
      .spyOn(OnCallNotificationStatus, "recordProviderReport")
      .mockResolvedValue(true);

    const report: { statusCode: number } =
      await processAzureEventGridSmsWebhook({
        token: "eg-secret-77",
        events: [
          {
            eventType: "Microsoft.Communication.SMSDeliveryReportReceived",
            data: {
              messageId: "acs-sms-msg-501",
              deliveryStatus: "Delivered",
              deliveryStatusDetails: "Message delivered to handset",
              tag: smsLogId.toString(),
            },
          },
        ],
      });

    expect(report.statusCode).toBe(200);
    expect(casSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: smsLogId,
        data: expect.objectContaining({ status: SmsStatus.Delivered }),
      }),
    );
    // Came in on the installation's own Event Grid subscription: its account.
    expect(metricsSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.AzureCommunicationServices,
        providerConfig: NotificationProviderConfig.Global,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );
    expect(timelineSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        userOnCallLogTimelineId: timelineId,
        status: UserNotificationStatus.Sent,
      }),
    );

    /*
     * 4. Came in on a project's own subscription, by its secret: the SMS went
     * out on the project's account. Event Grid reports to one address for
     * the account, so the secret it came in on names the account.
     */
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([
      {
        projectId: smsProjectId,
        providerSecrets: JSON.stringify({ webhookSecret: "eg-project-secret" }),
      } as unknown as ProjectCallSMSConfig,
      {
        projectId: foreignProjectId,
        providerSecrets: JSON.stringify({
          webhookSecret: "eg-foreign-project-secret",
        }),
      } as unknown as ProjectCallSMSConfig,
    ]);

    const projectReport: { statusCode: number } =
      await processAzureEventGridSmsWebhook({
        token: "eg-project-secret",
        events: [
          {
            eventType: "Microsoft.Communication.SMSDeliveryReportReceived",
            data: {
              messageId: "acs-sms-msg-502",
              deliveryStatus: "Delivered",
              tag: smsLogId.toString(),
            },
          },
        ],
      });

    expect(projectReport.statusCode).toBe(200);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.AzureCommunicationServices,
        providerConfig: NotificationProviderConfig.Project,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );

    // 5. Cross-tenant isolation: another project's webhookSecret must NOT mutate this project's SmsLog or timeline
    const casCallsBeforeForeign: number = casSpy.mock.calls.length;
    const timelineCallsBeforeForeign: number = timelineSpy.mock.calls.length;
    await processAzureEventGridSmsWebhook({
      token: "eg-foreign-project-secret",
      events: [
        {
          eventType: "Microsoft.Communication.SMSDeliveryReportReceived",
          data: {
            messageId: "acs-sms-msg-503",
            deliveryStatus: "Failed",
            tag: smsLogId.toString(),
          },
        },
      ],
    });
    expect(casSpy.mock.calls.length).toBe(casCallsBeforeForeign);
    expect(timelineSpy.mock.calls.length).toBe(timelineCallsBeforeForeign);
  });

  test("a call that could not be placed counts on the account its callback's address names", async () => {
    const callLogId: ObjectID = ObjectID.generate();

    jest.spyOn(CallLogService, "findOneById").mockResolvedValue({
      id: callLogId,
      status: CallStatus.Calling,
      statusCallbackToken: "azure-call-tok",
      createdAt: new Date(Date.now() - 700),
    } as unknown as CallLog);
    jest
      .spyOn(CallLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});

    const failed: Array<JSONObject> = [
      {
        type: "Microsoft.Communication.CreateCallFailed",
        data: { resultInformation: { code: 480, message: "Unavailable" } },
      },
    ];

    for (const [query, account] of [
      [undefined, NotificationProviderConfig.Global],
      [{ providerConfig: "project" }, NotificationProviderConfig.Project],
    ] as Array<[unknown, NotificationProviderConfig]>) {
      const outcome: { statusCode: number } =
        await processAzureAcsCallEventsWebhook({
          callLogIdRaw: callLogId.toString(),
          token: "azure-call-tok",
          events: failed,
          query,
        });

      expect(outcome.statusCode).toBe(200);
      expect(metricsSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({
          provider: NotificationDeliveryProvider.AzureCommunicationServices,
          providerConfig: account,
          status: NotificationDeliveryStatus.NotAnswered,
        }),
      );
    }
  });

  /*
   * A final status is counted for the project its log names, which
   * OneUptime Health > Delivery counts the projects a failure affects by
   * (#13447): an SMS's, found by its tag or by Azure's message id, and a
   * call's, on its own callback address.
   */
  test("counts an SMS's and a call's final status for the project of the log it read", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const smsLogId: ObjectID = ObjectID.generate();
    const callLogId: ObjectID = ObjectID.generate();

    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.AzureCommunicationServices,
        providerConfig: { endpoint: "https://my-org.communication.azure.com" },
        providerSecrets: { webhookSecret: "eg-secret-77" },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);
    const smsLog: SmsLog = {
      id: smsLogId,
      projectId: projectId,
      status: SmsStatus.Sent,
      createdAt: new Date(Date.now() - 500),
    } as unknown as SmsLog;
    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue(smsLog);
    jest.spyOn(SmsLogService, "findOneBy").mockResolvedValue(smsLog);
    jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    jest.spyOn(CallLogService, "findOneById").mockResolvedValue({
      id: callLogId,
      projectId: projectId,
      status: CallStatus.Calling,
      statusCallbackToken: "azure-call-tok",
      createdAt: new Date(Date.now() - 700),
    } as unknown as CallLog);
    jest
      .spyOn(CallLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});

    for (const data of [
      { messageId: "acs-sms-msg-601", tag: smsLogId.toString() },
      { messageId: "acs-sms-msg-601" },
    ] as Array<JSONObject>) {
      await processAzureEventGridSmsWebhook({
        token: "eg-secret-77",
        events: [
          {
            eventType: "Microsoft.Communication.SMSDeliveryReportReceived",
            data: { ...data, deliveryStatus: "Undeliverable" },
          },
        ],
      });
      expect(metricsSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({
          provider: NotificationDeliveryProvider.AzureCommunicationServices,
          status: NotificationDeliveryStatus.Undelivered,
          projectId: projectId,
        }),
      );
    }

    await processAzureAcsCallEventsWebhook({
      callLogIdRaw: callLogId.toString(),
      token: "azure-call-tok",
      events: [
        {
          type: "Microsoft.Communication.CreateCallFailed",
          data: { resultInformation: { code: 500, message: "Error" } },
        },
      ],
    });
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.AzureCommunicationServices,
        status: NotificationDeliveryStatus.Failed,
        projectId: projectId,
      }),
    );
    expect(metricsSpy).toHaveBeenCalledTimes(3);
  });

  /*
   * A final status is counted by the report whose write moved the log into
   * it (ProviderReportWrite, #13497): the same event sent again counts
   * nothing more, and neither does a copy whose write lost to the other.
   */
  test("counts each final status once: not for an event sent again, nor for one whose write lost", async () => {
    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.AzureCommunicationServices,
        providerConfig: { endpoint: "https://my-org.communication.azure.com" },
        providerSecrets: { webhookSecret: "eg-secret-77" },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});

    const reportSms: (row: MessageLogRow) => Promise<void> = async (
      row: MessageLogRow,
    ): Promise<void> => {
      await processAzureEventGridSmsWebhook({
        token: "eg-secret-77",
        events: [
          {
            eventType: "Microsoft.Communication.SMSDeliveryReportReceived",
            data: {
              messageId: "acs-sms-msg-701",
              deliveryStatus: "Delivered",
              tag: row.id.toString(),
            },
          },
        ],
      });
    };
    const reportCall: (row: MessageLogRow) => Promise<void> = async (
      row: MessageLogRow,
    ): Promise<void> => {
      await processAzureAcsCallEventsWebhook({
        callLogIdRaw: row.id.toString(),
        token: "azure-call-tok",
        events: [
          {
            type: "Microsoft.Communication.CreateCallFailed",
            data: {
              resultInformation: { code: 486, message: "Busy Here" },
            },
          },
        ],
      });
    };

    // An SMS delivered, and Event Grid delivering its report twice.
    const sms: MessageLogRow = new MessageLogRow({ status: SmsStatus.Sent });
    sms.standIn(SmsLogService);
    await reportSms(sms);
    await reportSms(sms);

    expect(sms.columns.status).toBe(SmsStatus.Delivered);
    expect(metricsSpy).toHaveBeenCalledTimes(1);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.AzureCommunicationServices,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );

    // Two copies at once: the other copy wrote between this read and this write.
    const raced: MessageLogRow = new MessageLogRow({
      status: SmsStatus.Sent,
    });
    raced.standIn(SmsLogService);
    raced.landFirst({ status: SmsStatus.Delivered });
    await reportSms(raced);

    expect(metricsSpy).toHaveBeenCalledTimes(1);

    // A call the line was busy for, its event sent twice.
    const call: MessageLogRow = new MessageLogRow({
      status: CallStatus.Success,
      statusMessage:
        "Accepted by Azure Communication Services Call Automation. Connection ID: conn-1",
      statusCallbackToken: "azure-call-tok",
    });
    call.standIn(CallLogService);
    await reportCall(call);
    await reportCall(call);

    expect(call.columns).toEqual(
      expect.objectContaining({
        status: CallStatus.Busy,
        statusMessage: "Azure ACS call failed (Busy Here).",
      }),
    );
    expect(call.writes).toHaveLength(1);
    expect(metricsSpy).toHaveBeenCalledTimes(2);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.AzureCommunicationServices,
        status: NotificationDeliveryStatus.NotAnswered,
      }),
    );

    const racedCall: MessageLogRow = new MessageLogRow({
      status: CallStatus.Success,
      statusMessage:
        "Accepted by Azure Communication Services Call Automation. Connection ID: conn-2",
      statusCallbackToken: "azure-call-tok",
    });
    racedCall.standIn(CallLogService);
    racedCall.landFirst({
      status: CallStatus.Busy,
      statusMessage: "Azure ACS call failed (Busy Here).",
    });
    await reportCall(racedCall);

    expect(metricsSpy).toHaveBeenCalledTimes(2);
  });

  /*
   * A call that connects - the person, or their voicemail, picked up - ends
   * answered, as every other call provider counts one (#13497). Only the
   * calls that could not be placed were counted, so OneUptime Health >
   * Delivery showed every Azure call that worked as never finished.
   */
  test("says how each Call Automation event ends a call: connected is answered, a call that could not be placed is not", () => {
    const failed: (
      resultInformation: JSONObject,
    ) => AzureAcsCallOutcome | null = (
      resultInformation: JSONObject,
    ): AzureAcsCallOutcome | null => {
      return mapAzureAcsCallEvent({
        type: "Microsoft.Communication.CreateCallFailed",
        data: { resultInformation: resultInformation },
      });
    };

    expect(
      mapAzureAcsCallEvent({
        type: "Microsoft.Communication.CallConnected",
        data: { callConnectionId: "acs-conn-1" },
      }),
    ).toEqual({
      callStatus: CallStatus.Success,
      deliveryStatus: NotificationDeliveryStatus.Answered,
      // A call that connected is still only sent, until the person presses 1.
      notificationStatus: null,
      statusMessage: "Azure ACS call connected.",
    });
    expect(failed({ code: 486, message: "Busy Here" })).toEqual({
      callStatus: CallStatus.Busy,
      deliveryStatus: NotificationDeliveryStatus.NotAnswered,
      notificationStatus: UserNotificationStatus.NotAnswered,
      statusMessage: "Azure ACS call failed (Busy Here).",
    });
    expect(failed({ code: 403, subCode: 486 })?.callStatus).toBe(
      CallStatus.Busy,
    );

    for (const code of [480, 408]) {
      expect(failed({ code: code })).toEqual(
        expect.objectContaining({
          callStatus: CallStatus.MissedCall,
          deliveryStatus: NotificationDeliveryStatus.NotAnswered,
          notificationStatus: UserNotificationStatus.NotAnswered,
        }),
      );
    }

    expect(failed({ code: 500, message: "Error" })).toEqual({
      callStatus: CallStatus.Error,
      deliveryStatus: NotificationDeliveryStatus.Failed,
      notificationStatus: UserNotificationStatus.Error,
      statusMessage: "Azure ACS call failed (Error).",
    });
    expect(failed({})?.statusMessage).toBe("Azure ACS call failed (unknown).");

    for (const type of [
      "Microsoft.Communication.PlayCompleted",
      "Microsoft.Communication.RecognizeCompleted",
      "Microsoft.Communication.CallDisconnected",
      "",
    ]) {
      expect(mapAzureAcsCallEvent({ type: type, data: {} })).toBeNull();
    }
  });

  test("a call that connects counts as answered, once: for the project of its log, on the account its callback's address names", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const timelineId: ObjectID = ObjectID.generate();
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});
    const timelineSpy: SpyInstance<
      typeof OnCallNotificationStatus.recordProviderReport
    > = jest
      .spyOn(OnCallNotificationStatus, "recordProviderReport")
      .mockResolvedValue(true);

    const call: MessageLogRow = new MessageLogRow({
      projectId: projectId,
      status: CallStatus.Success,
      statusMessage:
        "Accepted by Azure Communication Services Call Automation. Connection ID: conn-3",
      statusCallbackToken: "azure-call-tok",
      userOnCallLogTimelineId: timelineId,
      createdAt: new Date(Date.now() - 9000),
    });
    call.standIn(CallLogService);

    const connected: () => Promise<void> = async (): Promise<void> => {
      const outcome: { statusCode: number } =
        await processAzureAcsCallEventsWebhook({
          callLogIdRaw: call.id.toString(),
          token: "azure-call-tok",
          events: [
            {
              type: "Microsoft.Communication.CallConnected",
              data: { callConnectionId: "conn-3" },
            },
          ],
          query: { providerConfig: "project" },
        });

      expect(outcome.statusCode).toBe(200);
    };

    // Event Grid delivers the event again: the call is counted once.
    await connected();
    await connected();

    expect(call.writes).toEqual([
      {
        status: CallStatus.Success,
        statusMessage: "Azure ACS call connected.",
      },
    ]);
    expect(metricsSpy).toHaveBeenCalledTimes(1);
    expect(metricsSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        channel: NotificationDeliveryChannel.Call,
        provider: NotificationDeliveryProvider.AzureCommunicationServices,
        providerConfig: NotificationProviderConfig.Project,
        isOnCallPage: true,
        status: NotificationDeliveryStatus.Answered,
        projectId: projectId,
      }),
    );
    // Timed from the call's placing to its connecting.
    expect(
      metricsSpy.mock.calls[0]![0].timeToStatusInMs,
    ).toBeGreaterThanOrEqual(9000);
    // The page's notification is left as its send wrote it: only sent, until the person presses 1.
    expect(timelineSpy).not.toHaveBeenCalled();
  });
});
