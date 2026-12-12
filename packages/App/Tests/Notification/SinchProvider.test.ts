import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import CallLog from "Common/Models/DatabaseModels/CallLog";
import ProjectCallSMSConfig from "Common/Models/DatabaseModels/ProjectCallSMSConfig";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";
import CallLogService from "Common/Server/Services/CallLogService";
import ProjectCallSMSConfigService from "Common/Server/Services/ProjectCallSMSConfigService";
import SmsLogService from "Common/Server/Services/SmsLogService";
import * as OnCallNotificationStatus from "Common/Server/Utils/OnCall/OnCallNotificationStatus";
import NotificationDeliveryMetrics, {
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
import { CallProviderSendResult } from "../../FeatureSet/Notification/Providers/IOutboundCallProvider";
import { SmsProviderSendResult } from "../../FeatureSet/Notification/Providers/ISmsProvider";
import OutboundCallProviderRegistry from "../../FeatureSet/Notification/Providers/OutboundCallProviderRegistry";
import { ensureDefaultCallAndSmsProvidersRegistered } from "../../FeatureSet/Notification/Providers/RegisterDefaultProviders";
import {
  getSinchSmsBaseUrl,
  getSinchVoiceBaseUrl,
  normalizeSinchRegion,
  signSinchVoiceRequest,
  verifySinchVoiceCallbackSignature,
} from "../../FeatureSet/Notification/Providers/Sinch/SinchAuth";
import SinchCallProvider, {
  clearSinchInMemoryCallState,
} from "../../FeatureSet/Notification/Providers/Sinch/SinchCallProvider";
import {
  processSinchSmsStatusCallback,
  processSinchVoiceCallback,
} from "../../FeatureSet/Notification/Providers/Sinch/SinchDeliveryCallback";
import SinchSmsProvider from "../../FeatureSet/Notification/Providers/Sinch/SinchSmsProvider";
import SmsProviderRegistry from "../../FeatureSet/Notification/Providers/SmsProviderRegistry";
import ProviderHttpClient, {
  ProviderHttpRequest,
  ProviderHttpResponse,
} from "../../FeatureSet/Notification/Utils/ProviderHttpClient";
import MessageLogRow from "./Fixtures/MessageLogRow";

const TEST_APP_KEY: string = "sinch-app-key-uuid-1";
const TEST_APP_SECRET: string = Buffer.from(
  "sinch-app-secret-key-bytes!!",
  "utf8",
).toString("base64");

describe("SinchAuth regional routing & Voice HMAC-SHA256", () => {
  test("maps all 5 Sinch regions and rejects unsupported regions", () => {
    expect(getSinchSmsBaseUrl("eu")).toBe("https://eu.sms.api.sinch.com");
    expect(getSinchSmsBaseUrl("au")).toBe("https://au.sms.api.sinch.com");
    expect(getSinchVoiceBaseUrl("eu")).toBe(
      "https://calling-euc1.api.sinch.com",
    );
    expect(getSinchVoiceBaseUrl("br")).toBe(
      "https://calling-sae1.api.sinch.com",
    );
    expect(() => {
      normalizeSinchRegion("mars");
    }).toThrow(BadDataException);
  });

  test("signs and verifies Sinch Application HMAC-SHA256 callbacks and rejects tampering", () => {
    const rawBody: string = '{"event":"dice","result":"ANSWERED"}';
    const path: string = "/notification/call/sinch-voice-callback";
    const contentType: string = "application/json; charset=UTF-8";
    const signed: {
      headers: Record<string, string>;
      signature: string;
      timestamp: string;
    } = signSinchVoiceRequest({
      method: "POST",
      path,
      body: rawBody,
      contentType,
      applicationKey: TEST_APP_KEY,
      applicationSecret: TEST_APP_SECRET,
      date: new Date("2026-12-07T19:15:00.000Z"),
    });

    expect(
      verifySinchVoiceCallbackSignature({
        method: "POST",
        path,
        rawBody,
        contentType,
        timestampHeader: signed.timestamp,
        authorizationHeader: signed.headers["Authorization"],
        applicationKey: TEST_APP_KEY,
        applicationSecret: TEST_APP_SECRET,
      }),
    ).toBe(true);

    expect(
      verifySinchVoiceCallbackSignature({
        method: "POST",
        path,
        rawBody: '{"event":"dice","result":"TAMPERED"}',
        contentType,
        timestampHeader: signed.timestamp,
        authorizationHeader: signed.headers["Authorization"],
        applicationKey: TEST_APP_KEY,
        applicationSecret: TEST_APP_SECRET,
      }),
    ).toBe(false);
  });
});

describe("Sinch SMS, Voice SVAML & Delivery Callbacks", () => {
  let httpSpy: SpyInstance<typeof ProviderHttpClient.request>;

  beforeEach(() => {
    httpSpy = jest.spyOn(ProviderHttpClient, "request");
    clearSinchInMemoryCallState();
  });

  afterEach(() => {
    jest.restoreAllMocks();
    clearSinchInMemoryCallState();
  });

  test("registers Sinch in SMS and Outbound Call registries", () => {
    ensureDefaultCallAndSmsProvidersRegistered();
    expect(SmsProviderRegistry.has(CallAndSmsProviderType.Sinch)).toBe(true);
    expect(OutboundCallProviderRegistry.has(CallAndSmsProviderType.Sinch)).toBe(
      true,
    );
  });

  test("SinchSmsProvider sends regional EU SMS batch with Bearer auth and rewritten callback_url", async () => {
    httpSpy.mockResolvedValueOnce({
      status: 201,
      headers: {},
      bodyText: JSON.stringify({ id: "sinch-batch-404" }),
      attempts: 1,
    } satisfies ProviderHttpResponse);

    const smsLogId: ObjectID = ObjectID.generate();
    const res: SmsProviderSendResult = await SinchSmsProvider.sendSms({
      to: new Phone("+49301234567"),
      message: "EU region latency alert",
      config: {
        providerType: CallAndSmsProviderType.Sinch,
        providerConfig: {
          region: "eu",
          servicePlanId: "sp-eu-99",
          smsFrom: "+49309990000",
        },
        providerSecrets: {
          apiToken: "sinch-bearer-secret-token",
        },
      },
      smsLogId,
      statusCallbackUrl:
        "https://oneuptime.example/notification/sms/status-callback/log1/tok1?pc=global#rc=1",
      isSensitive: false,
    });

    expect(res.status).toBe(SmsStatus.Sent);
    expect(res.providerMessageId).toBe("sinch-batch-404");

    const req: ProviderHttpRequest = httpSpy.mock.calls[0]![0];
    expect(req.url).toBe(
      "https://eu.sms.api.sinch.com/xms/v1/sp-eu-99/batches",
    );
    expect(req.headers!["Authorization"]).toBe(
      "Bearer sinch-bearer-secret-token",
    );
    expect(JSON.parse(req.body!)).toEqual({
      from: "49309990000",
      to: ["49301234567"],
      body: "EU region latency alert",
      delivery_report: "per_recipient",
      callback_url:
        "https://oneuptime.example/notification/sms/sinch-status-callback/log1/tok1",
      client_reference: smsLogId.toString(),
    });
  });

  test("SinchCallProvider places SVAML customCallout for DTMF and handles ACE -> PIE -> DiCE callbacks", async () => {
    httpSpy.mockResolvedValueOnce({
      status: 200,
      headers: {},
      bodyText: JSON.stringify({ callId: "sinch-call-id-77" }),
      attempts: 1,
    });

    const callLogId: ObjectID = ObjectID.generate();
    const timelineId: ObjectID = ObjectID.generate();
    const callRequest: CallRequest = {
      to: new Phone("+49301234567"),
      data: [
        { sayMessage: "Redis primary unresponsive." },
        {
          introMessage: "Press 1 to acknowledge or 2 to escalate.",
          numDigits: 1,
          timeoutInSeconds: 10,
          responseUrl: URL.fromString(
            "https://oneuptime.example/api/on-call/keypad/77",
          ),
          noInputMessage: "Goodbye.",
          onInputCallRequest: {
            default: { sayMessage: "Invalid input." },
          },
        },
      ],
    };

    const callRes: CallProviderSendResult = await SinchCallProvider.makeCall({
      callRequest,
      spokenMessage: "Redis primary unresponsive.",
      config: {
        providerType: CallAndSmsProviderType.Sinch,
        providerConfig: {
          region: "eu",
          applicationKey: TEST_APP_KEY,
          fromNumber: "+49309990000",
        },
        providerSecrets: {
          applicationSecret: TEST_APP_SECRET,
        },
      },
      callLogId,
      isSensitive: false,
    });

    expect(callRes.status).toBe(CallStatus.Success);
    expect(callRes.providerCallId).toBe("sinch-call-id-77");
    expect(httpSpy.mock.calls[0]![0].url).toBe(
      "https://calling-euc1.api.sinch.com/calling/v1/callouts",
    );
    expect(httpSpy.mock.calls[0]![0].headers!["Authorization"]).toMatch(
      /^Application sinch-app-key-uuid-1:/,
    );

    // Mock Sinch app credentials for callback verification
    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.Sinch,
        providerConfig: { applicationKey: TEST_APP_KEY },
        providerSecrets: { applicationSecret: TEST_APP_SECRET },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);

    const cbPath: string = "/notification/call/sinch-voice-callback";
    const cbContentType: string = "application/json";

    // 1. ACE callback returns SVAML runMenu
    const aceBody: JSONObject = {
      event: "ace",
      custom: JSON.stringify({ callLogId: callLogId.toString() }),
    };
    const aceRaw: string = JSON.stringify(aceBody);
    const aceSig: { headers: Record<string, string>; timestamp: string } =
      signSinchVoiceRequest({
        method: "POST",
        path: cbPath,
        body: aceRaw,
        contentType: cbContentType,
        applicationKey: TEST_APP_KEY,
        applicationSecret: TEST_APP_SECRET,
      });

    const aceOutcome: { statusCode: number; svaml: Record<string, unknown> } =
      await processSinchVoiceCallback({
        path: cbPath,
        rawBody: aceRaw,
        contentType: cbContentType,
        timestampHeader: aceSig.timestamp,
        authorizationHeader: aceSig.headers["Authorization"],
        body: aceBody,
      });
    expect(aceOutcome.statusCode).toBe(200);
    expect(
      (aceOutcome.svaml["action"] as Record<string, unknown>)["name"],
    ).toBe("runMenu");

    // 2. PIE callback bridges DTMF digit "1" to keypad URL and returns hangup SVAML
    httpSpy.mockResolvedValueOnce({
      status: 200,
      headers: {},
      bodyText: "OK",
      attempts: 1,
    });
    const pieBody: JSONObject = {
      event: "pie",
      custom: JSON.stringify({ callLogId: callLogId.toString() }),
      menuResult: { type: "return", value: "1" },
    };
    const pieRaw: string = JSON.stringify(pieBody);
    const pieSig: { headers: Record<string, string>; timestamp: string } =
      signSinchVoiceRequest({
        method: "POST",
        path: cbPath,
        body: pieRaw,
        contentType: cbContentType,
        applicationKey: TEST_APP_KEY,
        applicationSecret: TEST_APP_SECRET,
      });

    const pieOutcome: { statusCode: number; svaml: Record<string, unknown> } =
      await processSinchVoiceCallback({
        path: cbPath,
        rawBody: pieRaw,
        contentType: cbContentType,
        timestampHeader: pieSig.timestamp,
        authorizationHeader: pieSig.headers["Authorization"],
        body: pieBody,
      });
    expect(pieOutcome.statusCode).toBe(200);
    expect(pieOutcome.svaml).toEqual({ action: { name: "hangup" } });
    expect(httpSpy.mock.calls[1]![0].url).toBe(
      "https://oneuptime.example/api/on-call/keypad/77",
    );
    expect(httpSpy.mock.calls[1]![0].body).toBe("Digits=1");

    const callProjectId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();

    // 3. DiCE callback (NOANSWER) updates CallLog -> MissedCall, metrics, and timeline
    jest.spyOn(CallLogService, "findOneById").mockResolvedValue({
      id: callLogId,
      projectId: callProjectId,
      providerType: CallAndSmsProviderType.Sinch,
      status: CallStatus.Calling,
      userOnCallLogTimelineId: timelineId,
      createdAt: new Date(Date.now() - 1000),
    } as unknown as CallLog);
    const callCas: SpyInstance<
      typeof CallLogService.compareAndSetColumnsByIdWithoutHooks
    > = jest
      .spyOn(CallLogService, "compareAndSetColumnsByIdWithoutHooks")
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

    const diceBody: JSONObject = {
      event: "dice",
      result: "NOANSWER",
      reason: "TIMEOUT",
      custom: JSON.stringify({ callLogId: callLogId.toString() }),
    };
    const diceRaw: string = JSON.stringify(diceBody);
    const diceSig: { headers: Record<string, string>; timestamp: string } =
      signSinchVoiceRequest({
        method: "POST",
        path: cbPath,
        body: diceRaw,
        contentType: cbContentType,
        applicationKey: TEST_APP_KEY,
        applicationSecret: TEST_APP_SECRET,
      });

    const diceOutcome: { statusCode: number; svaml: Record<string, unknown> } =
      await processSinchVoiceCallback({
        path: cbPath,
        rawBody: diceRaw,
        contentType: cbContentType,
        timestampHeader: diceSig.timestamp,
        authorizationHeader: diceSig.headers["Authorization"],
        body: diceBody,
      });

    expect(diceOutcome.statusCode).toBe(200);
    expect(callCas).toHaveBeenCalledWith(
      expect.objectContaining({
        id: callLogId,
        data: expect.objectContaining({ status: CallStatus.MissedCall }),
      }),
    );
    // Signed by the installation's own Sinch application: its account.
    expect(metricsSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Sinch,
        providerConfig: NotificationProviderConfig.Global,
        status: NotificationDeliveryStatus.NotAnswered,
      }),
    );
    expect(timelineSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        userOnCallLogTimelineId: timelineId,
        status: UserNotificationStatus.NotAnswered,
      }),
    );

    /*
     * Signed by a project's own Sinch application: the call went out on the
     * project's account. Its callbacks come to one address for every call,
     * so the application that signed it names the account.
     */
    const projectAppKey: string = "sinch-project-app-key";
    const projectAppSecret: string = Buffer.from(
      "sinch-project-app-secret",
    ).toString("base64");

    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([
      {
        projectId: callProjectId,
        providerConfig: { applicationKey: projectAppKey },
        providerSecrets: JSON.stringify({
          applicationSecret: projectAppSecret,
        }),
      } as unknown as ProjectCallSMSConfig,
      {
        projectId: otherProjectId,
        providerConfig: { applicationKey: "sinch-other-project-key" },
        providerSecrets: JSON.stringify({
          applicationSecret: Buffer.from("sinch-other-project-secret").toString(
            "base64",
          ),
        }),
      } as unknown as ProjectCallSMSConfig,
    ]);

    const projectSig: { headers: Record<string, string>; timestamp: string } =
      signSinchVoiceRequest({
        method: "POST",
        path: cbPath,
        body: diceRaw,
        contentType: cbContentType,
        applicationKey: projectAppKey,
        applicationSecret: projectAppSecret,
      });

    const projectOutcome: {
      statusCode: number;
      svaml: Record<string, unknown>;
    } = await processSinchVoiceCallback({
      path: cbPath,
      rawBody: diceRaw,
      contentType: cbContentType,
      timestampHeader: projectSig.timestamp,
      authorizationHeader: projectSig.headers["Authorization"],
      body: diceBody,
    });

    expect(projectOutcome.statusCode).toBe(200);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Sinch,
        providerConfig: NotificationProviderConfig.Project,
        status: NotificationDeliveryStatus.NotAnswered,
      }),
    );

    /*
     * Cross-tenant isolation: another project's Sinch credentials must NOT
     * read this project's active call prompt (ACE), bridge DTMF (PIE), or
     * mutate its CallLog / on-call timeline (DiCE).
     */
    const otherSecret: string = Buffer.from(
      "sinch-other-project-secret",
    ).toString("base64");
    const foreignAceSig: {
      headers: Record<string, string>;
      timestamp: string;
    } = signSinchVoiceRequest({
      method: "POST",
      path: cbPath,
      body: aceRaw,
      contentType: cbContentType,
      applicationKey: "sinch-other-project-key",
      applicationSecret: otherSecret,
    });
    const foreignAce: { statusCode: number; svaml: Record<string, unknown> } =
      await processSinchVoiceCallback({
        path: cbPath,
        rawBody: aceRaw,
        contentType: cbContentType,
        timestampHeader: foreignAceSig.timestamp,
        authorizationHeader: foreignAceSig.headers["Authorization"],
        body: aceBody,
      });
    expect(foreignAce.statusCode).toBe(403);

    const foreignDiceSig: {
      headers: Record<string, string>;
      timestamp: string;
    } = signSinchVoiceRequest({
      method: "POST",
      path: cbPath,
      body: diceRaw,
      contentType: cbContentType,
      applicationKey: "sinch-other-project-key",
      applicationSecret: otherSecret,
    });
    const casCallsBefore: number = callCas.mock.calls.length;
    const timelineCallsBefore: number = timelineSpy.mock.calls.length;
    const foreignDice: { statusCode: number; svaml: Record<string, unknown> } =
      await processSinchVoiceCallback({
        path: cbPath,
        rawBody: diceRaw,
        contentType: cbContentType,
        timestampHeader: foreignDiceSig.timestamp,
        authorizationHeader: foreignDiceSig.headers["Authorization"],
        body: diceBody,
      });
    expect(foreignDice.statusCode).toBe(403);
    expect(callCas.mock.calls.length).toBe(casCallsBefore);
    expect(timelineSpy.mock.calls.length).toBe(timelineCallsBefore);
  });

  test("Sinch SMS delivery callback updates SmsLog and rejects invalid token", async () => {
    const smsLogId: ObjectID = ObjectID.generate();
    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue({
      id: smsLogId,
      status: SmsStatus.Sent,
      statusCallbackToken: "sinch-sms-tok",
      createdAt: new Date(Date.now() - 500),
    } as unknown as SmsLog);
    const smsCas: SpyInstance<
      typeof SmsLogService.compareAndSetColumnsByIdWithoutHooks
    > = jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);

    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});

    const ok: { statusCode: number; message: string } =
      await processSinchSmsStatusCallback({
        smsLogIdRaw: smsLogId.toString(),
        token: "sinch-sms-tok",
        body: { status: "Delivered", code: 0 },
      });
    expect(ok.statusCode).toBe(200);
    expect(smsCas).toHaveBeenCalledWith(
      expect.objectContaining({
        id: smsLogId,
        data: expect.objectContaining({ status: SmsStatus.Delivered }),
      }),
    );
    // No account in the callback's address: the installation's own.
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Sinch,
        providerConfig: NotificationProviderConfig.Global,
      }),
    );

    // A project's own Sinch account: its callback's address says so.
    await processSinchSmsStatusCallback({
      smsLogIdRaw: smsLogId.toString(),
      token: "sinch-sms-tok",
      body: { status: "Delivered", code: 0 },
      query: { providerConfig: "project" },
    });
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Sinch,
        providerConfig: NotificationProviderConfig.Project,
      }),
    );

    const denied: { statusCode: number; message: string } =
      await processSinchSmsStatusCallback({
        smsLogIdRaw: smsLogId.toString(),
        token: "wrong-token",
        body: { status: "Delivered" },
      });
    expect(denied.statusCode).toBe(403);
  });

  /*
   * A final status is counted for the project its log names, which
   * OneUptime Health > Delivery counts the projects a failure affects by
   * (#13447): an SMS's, on its own callback address, and a call's, on the
   * voice application's callback.
   */
  test("Sinch callbacks count the SMS's and the call's final status for the project of the log they read", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const smsLogId: ObjectID = ObjectID.generate();
    const callLogId: ObjectID = ObjectID.generate();

    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.Sinch,
        providerConfig: { applicationKey: TEST_APP_KEY },
        providerSecrets: { applicationSecret: TEST_APP_SECRET },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);
    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue({
      id: smsLogId,
      projectId: projectId,
      status: SmsStatus.Sent,
      statusCallbackToken: "sinch-sms-tok",
      createdAt: new Date(Date.now() - 500),
    } as unknown as SmsLog);
    jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    jest.spyOn(CallLogService, "findOneById").mockResolvedValue({
      id: callLogId,
      projectId: projectId,
      status: CallStatus.Calling,
      createdAt: new Date(Date.now() - 1000),
    } as unknown as CallLog);
    jest
      .spyOn(CallLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});

    await processSinchSmsStatusCallback({
      smsLogIdRaw: smsLogId.toString(),
      token: "sinch-sms-tok",
      body: { status: "Failed", code: 402 },
    });
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Sinch,
        status: NotificationDeliveryStatus.Failed,
        projectId: projectId,
      }),
    );

    const cbPath: string = "/notification/call/sinch-voice-callback";
    const cbContentType: string = "application/json";
    const diceBody: JSONObject = {
      event: "dice",
      result: "BUSY",
      reason: "CALLEEBUSY",
      custom: JSON.stringify({ callLogId: callLogId.toString() }),
    };
    const diceRaw: string = JSON.stringify(diceBody);
    const diceSig: { headers: Record<string, string>; timestamp: string } =
      signSinchVoiceRequest({
        method: "POST",
        path: cbPath,
        body: diceRaw,
        contentType: cbContentType,
        applicationKey: TEST_APP_KEY,
        applicationSecret: TEST_APP_SECRET,
      });

    await processSinchVoiceCallback({
      path: cbPath,
      rawBody: diceRaw,
      contentType: cbContentType,
      timestampHeader: diceSig.timestamp,
      authorizationHeader: diceSig.headers["Authorization"],
      body: diceBody,
    });
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Sinch,
        status: NotificationDeliveryStatus.NotAnswered,
        projectId: projectId,
      }),
    );
    expect(metricsSpy).toHaveBeenCalledTimes(2);
  });

  /*
   * A final status is counted by the report whose write moved the log into
   * it (ProviderReportWrite, #13497): the same report sent again counts
   * nothing more, and neither does a copy whose write lost to the other.
   */
  test("Sinch callbacks count each final status once: not for a report sent again, nor for one whose write lost", async () => {
    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.Sinch,
        providerConfig: { applicationKey: TEST_APP_KEY },
        providerSecrets: { applicationSecret: TEST_APP_SECRET },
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
      await processSinchSmsStatusCallback({
        smsLogIdRaw: row.id.toString(),
        token: "sinch-sms-tok",
        body: { status: "Delivered" },
      });
    };
    const reportCall: (row: MessageLogRow) => Promise<void> = async (
      row: MessageLogRow,
    ): Promise<void> => {
      const path: string = "/notification/call/sinch-voice-callback";
      const contentType: string = "application/json";
      const body: JSONObject = {
        event: "dice",
        result: "ANSWERED",
        reason: "CALLEEHANGUP",
        custom: JSON.stringify({ callLogId: row.id.toString() }),
      };
      const raw: string = JSON.stringify(body);
      const signed: { headers: Record<string, string>; timestamp: string } =
        signSinchVoiceRequest({
          method: "POST",
          path: path,
          body: raw,
          contentType: contentType,
          applicationKey: TEST_APP_KEY,
          applicationSecret: TEST_APP_SECRET,
        });

      await processSinchVoiceCallback({
        path: path,
        rawBody: raw,
        contentType: contentType,
        timestampHeader: signed.timestamp,
        authorizationHeader: signed.headers["Authorization"],
        body: body,
      });
    };

    // An SMS delivered, and Sinch saying so twice.
    const sms: MessageLogRow = new MessageLogRow({
      status: SmsStatus.Sent,
      statusCallbackToken: "sinch-sms-tok",
    });
    sms.standIn(SmsLogService);
    await reportSms(sms);
    await reportSms(sms);

    expect(sms.columns.status).toBe(SmsStatus.Delivered);
    expect(metricsSpy).toHaveBeenCalledTimes(1);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Sinch,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );

    // Two copies at once: the other copy wrote between this read and this write.
    const raced: MessageLogRow = new MessageLogRow({
      status: SmsStatus.Sent,
      statusCallbackToken: "sinch-sms-tok",
    });
    raced.standIn(SmsLogService);
    raced.landFirst({ status: SmsStatus.Delivered });
    await reportSms(raced);

    expect(metricsSpy).toHaveBeenCalledTimes(1);

    // A call answered - its log said Success as it was placed - its DiCE sent twice.
    const call: MessageLogRow = new MessageLogRow({
      status: CallStatus.Success,
      statusMessage: "Accepted by Sinch Voice (EU). Call ID: call-1",
    });
    call.standIn(CallLogService);
    await reportCall(call);
    await reportCall(call);

    expect(call.writes).toHaveLength(1);
    expect(metricsSpy).toHaveBeenCalledTimes(2);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Sinch,
        status: NotificationDeliveryStatus.Answered,
      }),
    );

    const racedCall: MessageLogRow = new MessageLogRow({
      status: CallStatus.Success,
      statusMessage: "Accepted by Sinch Voice (EU). Call ID: call-2",
    });
    racedCall.standIn(CallLogService);
    racedCall.landFirst({
      status: CallStatus.Success,
      statusMessage: call.columns.statusMessage,
    });
    await reportCall(racedCall);

    expect(metricsSpy).toHaveBeenCalledTimes(2);
  });
});
