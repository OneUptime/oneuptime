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
import {
  AvailablePhoneNumber,
  DialStatusData,
  ICallProvider,
  IncomingCallData,
  OwnedPhoneNumber,
  WebhookRequest,
} from "Common/Types/Call/CallProvider";
import CallRequest from "Common/Types/Call/CallRequest";
import CallStatus from "Common/Types/Call/CallStatus";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import SmsStatus from "Common/Types/SmsStatus";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import * as NotificationConfig from "../../FeatureSet/Notification/Config";
import CallProviderFactory from "../../FeatureSet/Notification/Providers/CallProviderFactory";
import { CallProviderSendResult } from "../../FeatureSet/Notification/Providers/IOutboundCallProvider";
import { SmsProviderSendResult } from "../../FeatureSet/Notification/Providers/ISmsProvider";
import OutboundCallProviderRegistry from "../../FeatureSet/Notification/Providers/OutboundCallProviderRegistry";
import PlivoCallProvider from "../../FeatureSet/Notification/Providers/Plivo/PlivoCallProvider";
import {
  processPlivoAnswerWebhook,
  processPlivoCallStatusCallback,
  processPlivoSmsStatusCallback,
} from "../../FeatureSet/Notification/Providers/Plivo/PlivoDeliveryCallback";
import PlivoOutboundCallProvider, {
  clearPlivoInMemoryAnswerCache,
} from "../../FeatureSet/Notification/Providers/Plivo/PlivoOutboundCallProvider";
import PlivoSmsProvider from "../../FeatureSet/Notification/Providers/Plivo/PlivoSmsProvider";
import {
  computePlivoV3Signature,
  verifyPlivoV3Signature,
} from "../../FeatureSet/Notification/Providers/Plivo/PlivoWebhookSignature";
import { ensureDefaultCallAndSmsProvidersRegistered } from "../../FeatureSet/Notification/Providers/RegisterDefaultProviders";
import SmsProviderRegistry from "../../FeatureSet/Notification/Providers/SmsProviderRegistry";
import ProviderHttpClient, {
  ProviderHttpRequest,
  ProviderHttpResponse,
} from "../../FeatureSet/Notification/Utils/ProviderHttpClient";
import MessageLogRow from "./Fixtures/MessageLogRow";

describe("PlivoWebhookSignature (V3 HMAC-SHA256)", () => {
  test("verifies POST and GET V3 signatures including comma-separated rotation headers and rejects tampering", () => {
    const authToken: string = "plivo-auth-token-secret-xyz";
    const url: string =
      "https://oneuptime.example/notification/sms/plivo-status-callback/1/tok?b=2&a=1";
    const nonce: string = "1765000001234";
    const params: Record<string, string> = {
      Status: "delivered",
      MessageUUID: "uuid-123",
    };

    const sig: string = computePlivoV3Signature({
      method: "POST",
      url,
      nonce,
      authToken,
      params,
    });

    expect(
      verifyPlivoV3Signature({
        method: "POST",
        url,
        nonce,
        signatureHeader: `older-sig,${sig}`,
        authToken,
        params,
      }),
    ).toBe(true);

    // Tampered param fails
    expect(
      verifyPlivoV3Signature({
        method: "POST",
        url,
        nonce,
        signatureHeader: sig,
        authToken,
        params: { ...params, Status: "failed" },
      }),
    ).toBe(false);

    // Wrong nonce fails
    expect(
      verifyPlivoV3Signature({
        method: "POST",
        url,
        nonce: "wrong-nonce",
        signatureHeader: sig,
        authToken,
        params,
      }),
    ).toBe(false);
  });
});

describe("Plivo SMS, Plivo XML Voice, Incoming Call & Delivery Callbacks", () => {
  let httpSpy: SpyInstance<typeof ProviderHttpClient.request>;

  beforeEach(() => {
    httpSpy = jest.spyOn(ProviderHttpClient, "request");
    clearPlivoInMemoryAnswerCache();
  });

  afterEach(() => {
    jest.restoreAllMocks();
    clearPlivoInMemoryAnswerCache();
  });

  test("registers Plivo across SMS, Outbound Call, and Incoming Call registries", () => {
    ensureDefaultCallAndSmsProvidersRegistered();
    expect(SmsProviderRegistry.has(CallAndSmsProviderType.Plivo)).toBe(true);
    expect(OutboundCallProviderRegistry.has(CallAndSmsProviderType.Plivo)).toBe(
      true,
    );

    const incoming: ICallProvider =
      CallProviderFactory.getProviderForResolvedConfig({
        providerType: CallAndSmsProviderType.Plivo,
        providerConfig: { authId: "MA123", fromNumber: "+14155550100" },
        providerSecrets: { authToken: "tok123" },
      });
    expect(incoming).toBeInstanceOf(PlivoCallProvider);
    expect(incoming.getResponseContentType?.()).toBe("text/xml");
  });

  test("PlivoSmsProvider sends Basic-authenticated SMS with rewritten status callback URL", async () => {
    httpSpy.mockResolvedValueOnce({
      status: 202,
      headers: {},
      bodyText: JSON.stringify({
        message: "message(s) queued",
        message_uuid: ["plivo-msg-uuid-77"],
      }),
      attempts: 1,
    } satisfies ProviderHttpResponse);

    const res: SmsProviderSendResult = await PlivoSmsProvider.sendSms({
      to: new Phone("+15551234567"),
      message: "Plivo incident alert",
      config: {
        providerType: CallAndSmsProviderType.Plivo,
        providerConfig: {
          authId: "MA_TEST_AUTH_ID",
          fromNumber: "+14155550100",
        },
        providerSecrets: {
          authToken: "plivo-secret-token-99",
        },
      },
      statusCallbackUrl:
        "https://oneuptime.example/notification/sms/status-callback/log1/tok1?pc=global#rc=1",
      isSensitive: false,
    });

    expect(res.status).toBe(SmsStatus.Sent);
    expect(res.providerMessageId).toBe("plivo-msg-uuid-77");
    const req: ProviderHttpRequest = httpSpy.mock.calls[0]![0];
    expect(req.url).toBe(
      "https://api.plivo.com/v1/Account/MA_TEST_AUTH_ID/Message/",
    );
    expect(req.headers!["Authorization"]).toBe(
      `Basic ${Buffer.from("MA_TEST_AUTH_ID:plivo-secret-token-99").toString("base64")}`,
    );
    expect(JSON.parse(req.body!)).toEqual({
      src: "+14155550100",
      dst: "+15551234567",
      text: "Plivo incident alert",
      url: "https://oneuptime.example/notification/sms/plivo-status-callback/log1/tok1",
      method: "POST",
    });
  });

  test("PlivoOutboundCallProvider caches Plivo XML (<GetInput> DTMF), sends AMD Call, and serves XML via /plivo-answer", async () => {
    httpSpy.mockResolvedValueOnce({
      status: 201,
      headers: {},
      bodyText: JSON.stringify({ request_uuid: "plivo-call-req-88" }),
      attempts: 1,
    });

    const callLogId: ObjectID = ObjectID.generate();
    const callRequest: CallRequest = {
      to: new Phone("+15559876543"),
      data: [
        { sayMessage: "Core DB <primary> & replica offline." },
        {
          introMessage: "Press 1 to acknowledge or 2 to escalate.",
          numDigits: 1,
          timeoutInSeconds: 10,
          responseUrl: URL.fromString(
            "https://oneuptime.example/api/on-call/keypad/1",
          ),
          noInputMessage: "Goodbye.",
          onInputCallRequest: {
            default: { sayMessage: "Invalid input." },
          },
        },
      ],
    };

    const res: CallProviderSendResult =
      await PlivoOutboundCallProvider.makeCall({
        callRequest,
        spokenMessage: "Core DB offline",
        config: {
          providerType: CallAndSmsProviderType.Plivo,
          providerConfig: {
            authId: "MA_CALL_ID",
            fromNumber: "+14155550100",
            callVoice: "Polly.Matthew",
          },
          providerSecrets: { authToken: "plivo-call-tok" },
        },
        callLogId,
        detectVoicemail: true,
        statusCallbackUrl: `https://oneuptime.example/notification/call/status-callback/${callLogId.toString()}/secret-tok`,
        isSensitive: false,
      });

    expect(res.status).toBe(CallStatus.Success);
    expect(res.providerCallId).toBe("plivo-call-req-88");

    const reqBody: Record<string, unknown> = JSON.parse(
      httpSpy.mock.calls[0]![0].body!,
    ) as Record<string, unknown>;
    expect(reqBody["answer_url"]).toBe(
      `https://oneuptime.example/notification/call/plivo-answer/${callLogId.toString()}/secret-tok`,
    );
    expect(reqBody["machine_detection"]).toBe("true");
    expect(reqBody["hangup_url"]).toBe(
      `https://oneuptime.example/notification/call/plivo-status-callback/${callLogId.toString()}/secret-tok`,
    );

    // Serve cached XML via processPlivoAnswerWebhook
    jest.spyOn(CallLogService, "findOneById").mockResolvedValue({
      id: callLogId,
      statusCallbackToken: "secret-tok",
    } as unknown as CallLog);

    const answer: { statusCode: number; xml: string } =
      await processPlivoAnswerWebhook({
        callLogIdRaw: callLogId.toString(),
        token: "secret-tok",
      });
    expect(answer.statusCode).toBe(200);
    expect(answer.xml).toContain('<GetInput inputType="dtmf" numDigits="1"');
    expect(answer.xml).toContain(
      "Core DB &lt;primary&gt; &amp; replica offline.",
    );

    // Wrong token on answer webhook -> 403
    const forbiddenAnswer: { statusCode: number; xml: string } =
      await processPlivoAnswerWebhook({
        callLogIdRaw: callLogId.toString(),
        token: "wrong-token",
      });
    expect(forbiddenAnswer.statusCode).toBe(403);
  });

  test("PlivoCallProvider manages numbers, generates Plivo XML, parses webhooks, and validates V3 signature", async () => {
    const authToken: string = "plivo-in-tok";
    const provider: PlivoCallProvider = new PlivoCallProvider({
      providerType: CallAndSmsProviderType.Plivo,
      providerConfig: { authId: "MA_IN", appId: "app-plivo-1" },
      providerSecrets: { authToken },
    });

    httpSpy
      .mockResolvedValueOnce({
        status: 200,
        headers: {},
        bodyText: JSON.stringify({
          objects: [{ number: "14155550199", region: "CA", city: "SF" }],
        }),
        attempts: 1,
      })
      .mockResolvedValueOnce({
        status: 200,
        headers: {},
        bodyText: JSON.stringify({
          objects: [{ number: "14155550100", alias: "OnCall" }],
        }),
        attempts: 1,
      });

    const avail: Array<AvailablePhoneNumber> =
      await provider.searchAvailableNumbers({ countryCode: "US" });
    expect(avail[0]).toMatchObject({
      phoneNumber: "+14155550199",
      region: "CA",
      locality: "SF",
    });
    const owned: Array<OwnedPhoneNumber> = await provider.listOwnedNumbers();
    expect(owned[0]!.phoneNumberId).toBe("14155550100");

    const xml: string = provider.generateEscalationResponse(
      "Transferring <on-call>",
      {
        toPhoneNumber: "+15552223333",
        fromPhoneNumber: "+14155550100",
        timeoutSeconds: 20,
        statusCallbackUrl: "https://oneuptime.example/dial",
      },
      "en-US",
    );
    expect(xml).toContain("<Speak");
    expect(xml).toContain("Transferring &lt;on-call&gt;");
    expect(xml).toContain("<Number>+15552223333</Number>");

    const incoming: IncomingCallData = provider.parseIncomingCallWebhook({
      body: { CallUUID: "cu-1", From: "15551110000", To: "14155550100" },
      headers: {},
      originalUrl: "/in",
      url: "/in",
      protocol: "https",
      get: (): undefined => {
        return undefined;
      },
    });
    expect(incoming).toEqual({
      callId: "cu-1",
      callerPhoneNumber: "+15551110000",
      calledPhoneNumber: "+14155550100",
    });

    const dial: DialStatusData = provider.parseDialStatusWebhook({
      body: { CallUUID: "cu-1", DialStatus: "busy", DialBLegDuration: "0" },
      headers: {},
      originalUrl: "/dial",
      url: "/dial",
      protocol: "https",
      get: (): undefined => {
        return undefined;
      },
    });
    expect(dial.dialStatus).toBe("busy");

    // V3 Signature check
    const bodyObj: Record<string, string> = { CallUUID: "cu-1", From: "1555" };
    const nonce: string = "nonce-123";
    const sig: string = computePlivoV3Signature({
      method: "POST",
      url: "https://oneuptime.example/incoming/policy-1",
      nonce,
      authToken,
      params: bodyObj,
    });
    const req: WebhookRequest = {
      body: bodyObj,
      headers: {
        host: "oneuptime.example",
        "x-forwarded-proto": "https",
        "x-plivo-signature-v3": sig,
        "x-plivo-signature-v3-nonce": nonce,
      },
      originalUrl: "/incoming/policy-1",
      url: "/incoming/policy-1",
      protocol: "https",
      get: (n: string): string | undefined => {
        return req.headers[n.toLowerCase()] as string | undefined;
      },
    };
    expect(provider.validateWebhookSignature(req, sig)).toBe(true);
    expect(provider.validateWebhookSignature(req, "bad-sig")).toBe(false);
  });

  test("PlivoDeliveryCallback updates SmsLog and CallLog (AMD Machine=true -> Voicemail) with V3 signature auth", async () => {
    const authToken: string = "plivo-cb-auth-token";
    const smsLogId: ObjectID = ObjectID.generate();
    const callLogId: ObjectID = ObjectID.generate();
    const timelineId: ObjectID = ObjectID.generate();

    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.Plivo,
        providerConfig: { authId: "MA_CB" },
        providerSecrets: { authToken },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);

    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue({
      id: smsLogId,
      status: SmsStatus.Sent,
      statusCallbackToken: "sms-t",
      userOnCallLogTimelineId: timelineId,
      createdAt: new Date(Date.now() - 400),
    } as unknown as SmsLog);
    const smsCas: SpyInstance<
      typeof SmsLogService.compareAndSetColumnsByIdWithoutHooks
    > = jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);

    jest.spyOn(CallLogService, "findOneById").mockResolvedValue({
      id: callLogId,
      status: CallStatus.Calling,
      statusCallbackToken: "call-t",
      userOnCallLogTimelineId: timelineId,
      createdAt: new Date(Date.now() - 800),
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

    const smsUrl: string = `https://oneuptime.example/notification/sms/plivo-status-callback/${smsLogId.toString()}/sms-t`;
    const smsBody: Record<string, string> = { Status: "delivered" };
    const smsSig: string = computePlivoV3Signature({
      method: "POST",
      url: smsUrl,
      nonce: "n1",
      authToken,
      params: smsBody,
    });

    const smsRes: { statusCode: number; message: string } =
      await processPlivoSmsStatusCallback({
        smsLogIdRaw: smsLogId.toString(),
        token: "sms-t",
        fullUrl: smsUrl,
        body: smsBody,
        signatureHeader: smsSig,
        nonce: "n1",
      });
    expect(smsRes.statusCode).toBe(200);
    expect(smsCas).toHaveBeenCalledWith(
      expect.objectContaining({
        id: smsLogId,
        data: expect.objectContaining({ status: SmsStatus.Delivered }),
      }),
    );
    // No account in the callback's address: the installation's own.
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Plivo,
        providerConfig: NotificationProviderConfig.Global,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );

    /*
     * A project's own Plivo account: its callback's address says so, and
     * Plivo signs that address, query and all.
     */
    const projectSmsUrl: string = `${smsUrl}?providerConfig=project`;
    const projectSmsRes: { statusCode: number; message: string } =
      await processPlivoSmsStatusCallback({
        smsLogIdRaw: smsLogId.toString(),
        token: "sms-t",
        fullUrl: projectSmsUrl,
        body: smsBody,
        signatureHeader: computePlivoV3Signature({
          method: "POST",
          url: projectSmsUrl,
          nonce: "n3",
          authToken,
          params: smsBody,
        }),
        nonce: "n3",
        query: { providerConfig: "project" },
      });
    expect(projectSmsRes.statusCode).toBe(200);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Plivo,
        providerConfig: NotificationProviderConfig.Project,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );

    const callUrl: string = `https://oneuptime.example/notification/call/plivo-status-callback/${callLogId.toString()}/call-t?providerConfig=project`;
    const callBody: Record<string, string> = {
      CallStatus: "in-progress",
      Machine: "true",
    };
    const callSig: string = computePlivoV3Signature({
      method: "POST",
      url: callUrl,
      nonce: "n2",
      authToken,
      params: callBody,
    });

    const callRes: { statusCode: number; message: string } =
      await processPlivoCallStatusCallback({
        callLogIdRaw: callLogId.toString(),
        token: "call-t",
        fullUrl: callUrl,
        body: callBody,
        signatureHeader: callSig,
        nonce: "n2",
        query: { providerConfig: "project" },
      });
    expect(callRes.statusCode).toBe(200);
    expect(callCas).toHaveBeenCalledWith(
      expect.objectContaining({
        id: callLogId,
        data: expect.objectContaining({ status: CallStatus.Voicemail }),
      }),
    );
    expect(metricsSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Plivo,
        providerConfig: NotificationProviderConfig.Project,
        status: NotificationDeliveryStatus.NotAnswered,
      }),
    );
    expect(timelineSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        userOnCallLogTimelineId: timelineId,
        status: UserNotificationStatus.NotAnswered,
      }),
    );
  });

  /*
   * A final status is counted for the project its log names, which
   * OneUptime Health > Delivery counts the projects a failure affects by
   * (#13447).
   */
  test("PlivoDeliveryCallback counts the SMS's and the call's final status for the project of the log it read", async () => {
    const authToken: string = "plivo-cb-auth-token";
    const projectId: ObjectID = ObjectID.generate();
    const smsLogId: ObjectID = ObjectID.generate();
    const callLogId: ObjectID = ObjectID.generate();

    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.Plivo,
        providerConfig: { authId: "MA_CB" },
        providerSecrets: { authToken },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);
    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue({
      id: smsLogId,
      projectId: projectId,
      status: SmsStatus.Sent,
      statusCallbackToken: "sms-t",
      createdAt: new Date(Date.now() - 400),
    } as unknown as SmsLog);
    jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    jest.spyOn(CallLogService, "findOneById").mockResolvedValue({
      id: callLogId,
      projectId: projectId,
      status: CallStatus.Calling,
      statusCallbackToken: "call-t",
      createdAt: new Date(Date.now() - 800),
    } as unknown as CallLog);
    jest
      .spyOn(CallLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});

    const smsUrl: string = `https://oneuptime.example/notification/sms/plivo-status-callback/${smsLogId.toString()}/sms-t`;
    const smsBody: Record<string, string> = { Status: "failed" };

    await processPlivoSmsStatusCallback({
      smsLogIdRaw: smsLogId.toString(),
      token: "sms-t",
      fullUrl: smsUrl,
      body: smsBody,
      signatureHeader: computePlivoV3Signature({
        method: "POST",
        url: smsUrl,
        nonce: "n1",
        authToken,
        params: smsBody,
      }),
      nonce: "n1",
    });
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Plivo,
        status: NotificationDeliveryStatus.Failed,
        projectId: projectId,
      }),
    );

    const callUrl: string = `https://oneuptime.example/notification/call/plivo-status-callback/${callLogId.toString()}/call-t`;
    const callBody: Record<string, string> = { CallStatus: "busy" };

    await processPlivoCallStatusCallback({
      callLogIdRaw: callLogId.toString(),
      token: "call-t",
      fullUrl: callUrl,
      body: callBody,
      signatureHeader: computePlivoV3Signature({
        method: "POST",
        url: callUrl,
        nonce: "n2",
        authToken,
        params: callBody,
      }),
      nonce: "n2",
    });
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Plivo,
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
   * Plivo can report an answered call twice - "in-progress" to the machine
   * detection URL, then "completed" to the hangup URL - in the same words
   * on the log.
   */
  test("PlivoDeliveryCallback counts each final status once: not for a report sent again, nor for one whose write lost", async () => {
    const authToken: string = "plivo-cb-auth-token";

    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.Plivo,
        providerConfig: { authId: "MA_CB" },
        providerSecrets: { authToken },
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
      const url: string = `https://oneuptime.example/notification/sms/plivo-status-callback/${row.id.toString()}/sms-t`;
      const body: Record<string, string> = { Status: "delivered" };

      await processPlivoSmsStatusCallback({
        smsLogIdRaw: row.id.toString(),
        token: "sms-t",
        fullUrl: url,
        body: body,
        signatureHeader: computePlivoV3Signature({
          method: "POST",
          url: url,
          nonce: "n1",
          authToken,
          params: body,
        }),
        nonce: "n1",
      });
    };
    const reportCall: (
      row: MessageLogRow,
      callStatus: string,
    ) => Promise<void> = async (
      row: MessageLogRow,
      callStatus: string,
    ): Promise<void> => {
      const url: string = `https://oneuptime.example/notification/call/plivo-status-callback/${row.id.toString()}/call-t`;
      const body: Record<string, string> = { CallStatus: callStatus };

      await processPlivoCallStatusCallback({
        callLogIdRaw: row.id.toString(),
        token: "call-t",
        fullUrl: url,
        body: body,
        signatureHeader: computePlivoV3Signature({
          method: "POST",
          url: url,
          nonce: "n2",
          authToken,
          params: body,
        }),
        nonce: "n2",
      });
    };

    // An SMS delivered, and Plivo saying so twice.
    const sms: MessageLogRow = new MessageLogRow({
      status: SmsStatus.Sent,
      statusCallbackToken: "sms-t",
    });
    sms.standIn(SmsLogService);
    await reportSms(sms);
    await reportSms(sms);

    expect(sms.columns.status).toBe(SmsStatus.Delivered);
    expect(metricsSpy).toHaveBeenCalledTimes(1);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Plivo,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );

    // Two copies at once: the other copy wrote between this read and this write.
    const raced: MessageLogRow = new MessageLogRow({
      status: SmsStatus.Sent,
      statusCallbackToken: "sms-t",
    });
    raced.standIn(SmsLogService);
    raced.landFirst({ status: SmsStatus.Delivered });
    await reportSms(raced);

    expect(metricsSpy).toHaveBeenCalledTimes(1);

    // A call answered: in progress, then completed, and completed again.
    const call: MessageLogRow = new MessageLogRow({
      status: CallStatus.Success,
      statusMessage: "Accepted by Plivo Voice. Request UUID: call-1",
      statusCallbackToken: "call-t",
    });
    call.standIn(CallLogService);
    await reportCall(call, "in-progress");
    await reportCall(call, "completed");
    await reportCall(call, "completed");

    expect(call.writes).toHaveLength(1);
    expect(metricsSpy).toHaveBeenCalledTimes(2);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Plivo,
        status: NotificationDeliveryStatus.Answered,
      }),
    );

    const racedCall: MessageLogRow = new MessageLogRow({
      status: CallStatus.Success,
      statusMessage: "Accepted by Plivo Voice. Request UUID: call-2",
      statusCallbackToken: "call-t",
    });
    racedCall.standIn(CallLogService);
    racedCall.landFirst({
      status: CallStatus.Busy,
      statusMessage: "Plivo reported call status: Busy.",
    });
    await reportCall(racedCall, "busy");

    expect(metricsSpy).toHaveBeenCalledTimes(2);
  });
});
