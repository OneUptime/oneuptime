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
  PurchasedPhoneNumber,
  WebhookRequest,
} from "Common/Types/Call/CallProvider";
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
import CallProviderFactory from "../../FeatureSet/Notification/Providers/CallProviderFactory";
import { CallProviderSendResult } from "../../FeatureSet/Notification/Providers/IOutboundCallProvider";
import { SmsProviderSendResult } from "../../FeatureSet/Notification/Providers/ISmsProvider";
import OutboundCallProviderRegistry from "../../FeatureSet/Notification/Providers/OutboundCallProviderRegistry";
import { ensureDefaultCallAndSmsProvidersRegistered } from "../../FeatureSet/Notification/Providers/RegisterDefaultProviders";
import SmsProviderRegistry from "../../FeatureSet/Notification/Providers/SmsProviderRegistry";
import TelnyxCallProvider from "../../FeatureSet/Notification/Providers/Telnyx/TelnyxCallProvider";
import {
  processTelnyxCallStatusCallback,
  processTelnyxSmsStatusCallback,
} from "../../FeatureSet/Notification/Providers/Telnyx/TelnyxDeliveryCallback";
import TelnyxOutboundCallProvider from "../../FeatureSet/Notification/Providers/Telnyx/TelnyxOutboundCallProvider";
import TelnyxSmsProvider from "../../FeatureSet/Notification/Providers/Telnyx/TelnyxSmsProvider";
import { verifyTelnyxWebhookSignature } from "../../FeatureSet/Notification/Providers/Telnyx/TelnyxWebhookSignature";
import ProviderHttpClient, {
  ProviderHttpRequest,
  ProviderHttpResponse,
} from "../../FeatureSet/Notification/Utils/ProviderHttpClient";
import MessageLogRow from "./Fixtures/MessageLogRow";

function generateEd25519Pair(): {
  privateKey: crypto.KeyObject;
  publicKeyPem: string;
  rawPublicKeyBase64: string;
} {
  const { publicKey, privateKey } = crypto.generateKeyPairSync("ed25519");
  const spkiDer: Buffer = publicKey.export({
    type: "spki",
    format: "der",
  }) as Buffer;
  const raw32: Buffer = spkiDer.subarray(spkiDer.length - 32);
  const publicKeyPem: string = publicKey.export({
    type: "spki",
    format: "pem",
  }) as string;

  return {
    privateKey,
    publicKeyPem,
    rawPublicKeyBase64: raw32.toString("base64"),
  };
}

function signTelnyx(
  privateKey: crypto.KeyObject,
  timestamp: string,
  rawBody: string,
): string {
  const sig: Buffer = crypto.sign(
    null,
    Buffer.from(`${timestamp}|${rawBody}`, "utf8"),
    privateKey,
  );
  return sig.toString("base64");
}

describe("TelnyxWebhookSignature (Ed25519)", () => {
  test("verifies raw 32-byte Base64 and PEM Ed25519 signatures and rejects tampering and replay timestamps", () => {
    const pair: {
      privateKey: crypto.KeyObject;
      publicKeyPem: string;
      rawPublicKeyBase64: string;
    } = generateEd25519Pair();
    const nowSec: number = 1765000000;
    const rawBody: string = '{"data":{"event_type":"message.finalized"}}';
    const ts: string = String(nowSec);
    const sig: string = signTelnyx(pair.privateKey, ts, rawBody);

    expect(
      verifyTelnyxWebhookSignature({
        rawBody,
        signatureBase64: sig,
        timestampHeader: ts,
        publicKey: pair.rawPublicKeyBase64,
        nowEpochSeconds: nowSec,
      }),
    ).toBe(true);

    expect(
      verifyTelnyxWebhookSignature({
        rawBody,
        signatureBase64: sig,
        timestampHeader: ts,
        publicKey: pair.publicKeyPem,
        nowEpochSeconds: nowSec,
      }),
    ).toBe(true);

    // Tampered payload rejected
    expect(
      verifyTelnyxWebhookSignature({
        rawBody: `${rawBody} `,
        signatureBase64: sig,
        timestampHeader: ts,
        publicKey: pair.rawPublicKeyBase64,
        nowEpochSeconds: nowSec,
      }),
    ).toBe(false);

    // Replay window exceeded (> 300s old) rejected
    expect(
      verifyTelnyxWebhookSignature({
        rawBody,
        signatureBase64: sig,
        timestampHeader: ts,
        publicKey: pair.rawPublicKeyBase64,
        nowEpochSeconds: nowSec + 600,
      }),
    ).toBe(false);
  });
});

describe("Telnyx SMS, TeXML Voice, Incoming Call & Delivery Callbacks", () => {
  let httpSpy: SpyInstance<typeof ProviderHttpClient.request>;

  beforeEach(() => {
    httpSpy = jest.spyOn(ProviderHttpClient, "request");
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("registers Telnyx in SMS, Outbound Call, and Incoming Call registries", () => {
    ensureDefaultCallAndSmsProvidersRegistered();
    expect(SmsProviderRegistry.has(CallAndSmsProviderType.Telnyx)).toBe(true);
    expect(
      OutboundCallProviderRegistry.has(CallAndSmsProviderType.Telnyx),
    ).toBe(true);

    const incoming: ICallProvider =
      CallProviderFactory.getProviderForResolvedConfig({
        providerType: CallAndSmsProviderType.Telnyx,
        providerConfig: { fromNumber: "+14155550100" },
        providerSecrets: { apiKey: "KEY_telnyx_123" },
      });
    expect(incoming).toBeInstanceOf(TelnyxCallProvider);
    expect(incoming.getResponseContentType?.()).toBe("text/xml");
  });

  test("TelnyxSmsProvider sends SMS, picks country-matched sender, rewrites webhook_url, and scrubs errors", async () => {
    httpSpy.mockResolvedValueOnce({
      status: 200,
      headers: {},
      bodyText: JSON.stringify({ data: { id: "telnyx-msg-42" } }),
      attempts: 1,
    } satisfies ProviderHttpResponse);

    const res: SmsProviderSendResult = await TelnyxSmsProvider.sendSms({
      to: new Phone("+442079460958"),
      message: "EU cluster alert",
      config: {
        providerType: CallAndSmsProviderType.Telnyx,
        providerConfig: {
          fromNumber: "+14155550100",
          smsPhoneNumbers: "+14155550100, +442079460000",
          messagingProfileId: "mp-uuid-1",
        },
        providerSecrets: {
          apiKey: "KEY_secret_telnyx_abc",
        },
      },
      smsLogId: ObjectID.generate(),
      statusCallbackUrl:
        "https://oneuptime.example/notification/sms/status-callback/log1/tok1?pc=global#rc=1",
      isSensitive: false,
    });

    expect(res.status).toBe(SmsStatus.Sent);
    expect(res.providerMessageId).toBe("telnyx-msg-42");
    expect(res.fromNumber?.toString()).toBe("+442079460000");

    const req: ProviderHttpRequest = httpSpy.mock.calls[0]![0];
    expect(req.url).toBe("https://api.telnyx.com/v2/messages");
    expect(req.headers!["Authorization"]).toBe("Bearer KEY_secret_telnyx_abc");
    expect(JSON.parse(req.body!)).toEqual({
      to: "+442079460958",
      text: "EU cluster alert",
      from: "+442079460000",
      messaging_profile_id: "mp-uuid-1",
      webhook_url:
        "https://oneuptime.example/notification/sms/telnyx-status-callback/log1/tok1",
    });

    // Error response scrubs API key
    httpSpy.mockResolvedValueOnce({
      status: 422,
      headers: {},
      bodyText: JSON.stringify({
        errors: [
          {
            code: "40001",
            title: "Invalid destination",
            detail: "Refused for KEY_secret_telnyx_abc",
          },
        ],
      }),
      attempts: 1,
    });

    let thrown: unknown = null;
    try {
      await TelnyxSmsProvider.sendSms({
        to: new Phone("+15551234567"),
        message: "Error test",
        config: {
          providerType: CallAndSmsProviderType.Telnyx,
          providerConfig: { fromNumber: "+14155550100" },
          providerSecrets: { apiKey: "KEY_secret_telnyx_abc" },
        },
        isSensitive: false,
      });
    } catch (err: unknown) {
      thrown = err;
    }

    expect(thrown).toBeInstanceOf(BadDataException);
    expect((thrown as Error).message).toContain("40001");
    expect((thrown as Error).message).not.toContain("KEY_secret_telnyx_abc");
  });

  test("TelnyxOutboundCallProvider places TeXML call with DTMF Gather, AMD, and rewritten StatusCallback", async () => {
    httpSpy.mockResolvedValueOnce({
      status: 200,
      headers: {},
      bodyText: JSON.stringify({ data: { call_sid: "texml-call-99" } }),
      attempts: 1,
    });

    const callRequest: CallRequest = {
      to: new Phone("+15559876543"),
      data: [
        { sayMessage: 'Incident "Checkout <API> & DB" triggered.' },
        {
          introMessage: "Press 1 to acknowledge or 2 to escalate.",
          numDigits: 1,
          timeoutInSeconds: 10,
          responseUrl: URL.fromString(
            "https://oneuptime.example/api/on-call/keypad/123",
          ),
          noInputMessage: "No input received. Goodbye.",
          onInputCallRequest: {
            default: { sayMessage: "Invalid input." },
          },
        },
      ],
    };

    const res: CallProviderSendResult =
      await TelnyxOutboundCallProvider.makeCall({
        callRequest,
        spokenMessage: "Incident triggered",
        config: {
          providerType: CallAndSmsProviderType.Telnyx,
          providerConfig: {
            fromNumber: "+14155550100",
            texmlApplicationId: "app-texml-123",
            callVoice: "Polly.Matthew",
          },
          providerSecrets: {
            apiKey: "KEY_telnyx_voice",
          },
        },
        callLogId: ObjectID.generate(),
        detectVoicemail: true,
        statusCallbackUrl:
          "https://oneuptime.example/notification/call/status-callback/call1/tok1?pc=global#rc=1",
        isSensitive: false,
      });

    expect(res.status).toBe(CallStatus.Success);
    expect(res.providerCallId).toBe("texml-call-99");

    const req: ProviderHttpRequest = httpSpy.mock.calls[0]![0];
    expect(req.url).toBe("https://api.telnyx.com/v2/texml/calls/app-texml-123");
    const body: Record<string, unknown> = JSON.parse(req.body!) as Record<
      string,
      unknown
    >;
    expect(body["MachineDetection"]).toBe("DetectMessageEnd");
    expect(body["StatusCallback"]).toBe(
      "https://oneuptime.example/notification/call/telnyx-status-callback/call1/tok1",
    );
    const texml: string = body["Texml"] as string;
    expect(texml).toContain('<Gather input="dtmf" numDigits="1"');
    expect(texml).toContain(
      "Incident &quot;Checkout &lt;API&gt; &amp; DB&quot; triggered.",
    );
    expect(texml).toContain("Press 1 to acknowledge or 2 to escalate.");
    expect(texml).toContain("<Hangup/>");
  });

  test("TelnyxCallProvider manages numbers, generates TeXML, parses webhooks, and verifies Ed25519 signatures", async () => {
    const pair: {
      privateKey: crypto.KeyObject;
      publicKeyPem: string;
      rawPublicKeyBase64: string;
    } = generateEd25519Pair();

    const provider: TelnyxCallProvider = new TelnyxCallProvider({
      providerType: CallAndSmsProviderType.Telnyx,
      providerConfig: {
        texmlApplicationId: "app-in-1",
        publicKey: pair.rawPublicKeyBase64,
      },
      providerSecrets: { apiKey: "KEY_telnyx_in" },
    });

    // Search available numbers
    httpSpy.mockResolvedValueOnce({
      status: 200,
      headers: {},
      bodyText: JSON.stringify({
        data: [
          {
            phone_number: "+14155550199",
            region_information: [{ region_type: "state", region_name: "CA" }],
          },
        ],
      }),
      attempts: 1,
    });
    const avail: Array<AvailablePhoneNumber> =
      await provider.searchAvailableNumbers({
        countryCode: "US",
        areaCode: "415",
      });
    expect(avail).toEqual([
      {
        phoneNumber: "+14155550199",
        friendlyName: "+14155550199",
        country: "US",
        region: "CA",
      },
    ]);

    // List owned numbers
    httpSpy.mockResolvedValueOnce({
      status: 200,
      headers: {},
      bodyText: JSON.stringify({
        data: [
          {
            id: "pn-1",
            phone_number: "+14155550100",
            connection_name: "OnCall",
          },
        ],
      }),
      attempts: 1,
    });
    const owned: Array<OwnedPhoneNumber> = await provider.listOwnedNumbers();
    expect(owned[0]!.phoneNumberId).toBe("pn-1");

    // Purchase number + update webhook URL
    httpSpy
      .mockResolvedValueOnce({
        status: 200,
        headers: {},
        bodyText: JSON.stringify({
          data: { id: "ord-1", phone_numbers: [{ id: "pn-new-1" }] },
        }),
        attempts: 1,
      })
      .mockResolvedValueOnce({
        status: 200,
        headers: {},
        bodyText: "{}",
        attempts: 1,
      });
    const purchased: PurchasedPhoneNumber = await provider.purchaseNumber(
      "+14155550199",
      "https://oneuptime.example/incoming/policy-1",
    );
    expect(purchased).toEqual({
      phoneNumberId: "pn-new-1",
      phoneNumber: "+14155550199",
    });

    // TeXML markup
    const escXml: string = provider.generateEscalationResponse(
      "Escalating <level 2>",
      {
        toPhoneNumber: "+15552223333",
        fromPhoneNumber: "+14155550199",
        timeoutSeconds: 25,
        statusCallbackUrl: "https://oneuptime.example/dial-status",
      },
      "en-US",
    );
    expect(escXml).toContain("Escalating &lt;level 2&gt;");
    expect(escXml).toContain('<Dial timeout="25"');
    expect(escXml).toContain("<Number>+15552223333</Number>");

    // Parse incoming call & dial status webhooks
    const incomingData: IncomingCallData = provider.parseIncomingCallWebhook({
      body: { CallSid: "cs-1", From: "+15551110000", To: "+14155550199" },
      headers: {},
      originalUrl: "/incoming",
      url: "/incoming",
      protocol: "https",
      get: (): undefined => {
        return undefined;
      },
    });
    expect(incomingData).toEqual({
      callId: "cs-1",
      callerPhoneNumber: "+15551110000",
      calledPhoneNumber: "+14155550199",
    });

    const dialData: DialStatusData = provider.parseDialStatusWebhook({
      body: {
        CallSid: "cs-1",
        DialCallStatus: "no-answer",
        DialCallDuration: "0",
        CallStatus: "completed",
      },
      headers: {},
      originalUrl: "/dial",
      url: "/dial",
      protocol: "https",
      get: (): undefined => {
        return undefined;
      },
    });
    expect(dialData).toEqual({
      callId: "cs-1",
      dialStatus: "no-answer",
      dialDurationSeconds: 0,
      callerHungUp: true,
    });

    // Real Ed25519 webhook signature verification
    const rawBody: string = '{"CallSid":"cs-1"}';
    const ts: string = String(Math.floor(Date.now() / 1000));
    const sig: string = signTelnyx(pair.privateKey, ts, rawBody);
    const webhookReq: WebhookRequest & { rawBody: string } = {
      body: { CallSid: "cs-1" },
      rawBody,
      headers: {
        "telnyx-signature-ed25519": sig,
        "telnyx-timestamp": ts,
      },
      originalUrl: "/incoming",
      url: "/incoming",
      protocol: "https",
      get: (name: string): string | undefined => {
        return webhookReq.headers[name.toLowerCase()] as string | undefined;
      },
    };
    expect(provider.validateWebhookSignature(webhookReq, sig)).toBe(true);
    expect(provider.validateWebhookSignature(webhookReq, "bad-sig")).toBe(
      false,
    );
  });

  test("TelnyxDeliveryCallback updates SmsLog (delivered) and CallLog (AMD Voicemail) with dual token + Ed25519 auth", async () => {
    const pair: {
      privateKey: crypto.KeyObject;
      publicKeyPem: string;
      rawPublicKeyBase64: string;
    } = generateEd25519Pair();

    const smsLogId: ObjectID = ObjectID.generate();
    const callLogId: ObjectID = ObjectID.generate();
    const timelineId: ObjectID = ObjectID.generate();

    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.Telnyx,
        providerConfig: { publicKey: pair.rawPublicKeyBase64 },
        providerSecrets: { apiKey: "KEY_x" },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);

    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue({
      id: smsLogId,
      status: SmsStatus.Sent,
      statusCallbackToken: "sms-token-secret",
      userOnCallLogTimelineId: timelineId,
      createdAt: new Date(Date.now() - 800),
    } as unknown as SmsLog);
    const smsCasSpy: SpyInstance<
      typeof SmsLogService.compareAndSetColumnsByIdWithoutHooks
    > = jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);

    jest.spyOn(CallLogService, "findOneById").mockResolvedValue({
      id: callLogId,
      status: CallStatus.Success,
      statusCallbackToken: "call-token-secret",
      userOnCallLogTimelineId: timelineId,
      createdAt: new Date(Date.now() - 1200),
    } as unknown as CallLog);
    const callCasSpy: SpyInstance<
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

    // 1. SMS delivered callback with valid Ed25519 signature
    const smsPayload: JSONObject = {
      data: {
        event_type: "message.finalized",
        payload: { to: [{ status: "delivered" }] },
      },
    };
    const smsRaw: string = JSON.stringify(smsPayload);
    const ts: string = String(Math.floor(Date.now() / 1000));
    const smsSig: string = signTelnyx(pair.privateKey, ts, smsRaw);

    const smsRes: { statusCode: number; message: string } =
      await processTelnyxSmsStatusCallback({
        smsLogIdRaw: smsLogId.toString(),
        token: "sms-token-secret",
        rawBody: smsRaw,
        body: smsPayload,
        signatureBase64: smsSig,
        timestampHeader: ts,
      });

    expect(smsRes.statusCode).toBe(200);
    expect(smsCasSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: smsLogId,
        data: expect.objectContaining({ status: SmsStatus.Delivered }),
      }),
    );
    expect(metricsSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Telnyx,
        providerConfig: NotificationProviderConfig.Global,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );

    // 1b. A project's own Telnyx account: its callback's address says so.
    await processTelnyxSmsStatusCallback({
      smsLogIdRaw: smsLogId.toString(),
      token: "sms-token-secret",
      rawBody: smsRaw,
      body: smsPayload,
      signatureBase64: smsSig,
      timestampHeader: ts,
      query: { providerConfig: "project" },
    });
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Telnyx,
        providerConfig: NotificationProviderConfig.Project,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );

    // 2. Call AMD machine_end_beep -> Voicemail
    const callPayload: JSONObject = {
      CallStatus: "in-progress",
      AnsweredBy: "machine_end_beep",
    };
    const callRaw: string = JSON.stringify(callPayload);
    const callSig: string = signTelnyx(pair.privateKey, ts, callRaw);

    // Override status to "Ringing" (before outcome) so AMD transition applies
    jest.spyOn(CallLogService, "findOneById").mockResolvedValueOnce({
      id: callLogId,
      status: CallStatus.Calling,
      statusCallbackToken: "call-token-secret",
      userOnCallLogTimelineId: timelineId,
      createdAt: new Date(Date.now() - 1200),
    } as unknown as CallLog);

    const callRes: { statusCode: number; message: string } =
      await processTelnyxCallStatusCallback({
        callLogIdRaw: callLogId.toString(),
        token: "call-token-secret",
        rawBody: callRaw,
        body: callPayload,
        signatureBase64: callSig,
        timestampHeader: ts,
        query: { providerConfig: "project" },
      });

    expect(callRes.statusCode).toBe(200);
    // Placed on a project's own Telnyx account, as its callback's address says.
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Telnyx,
        providerConfig: NotificationProviderConfig.Project,
      }),
    );
    expect(callCasSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: callLogId,
        data: expect.objectContaining({ status: CallStatus.Voicemail }),
      }),
    );
    expect(timelineSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        userOnCallLogTimelineId: timelineId,
        status: UserNotificationStatus.NotAnswered,
      }),
    );

    // 3. Invalid Ed25519 signature rejected with 403
    const badSigRes: { statusCode: number; message: string } =
      await processTelnyxSmsStatusCallback({
        smsLogIdRaw: smsLogId.toString(),
        token: "sms-token-secret",
        rawBody: smsRaw,
        body: smsPayload,
        signatureBase64: "invalid-signature",
        timestampHeader: ts,
      });
    expect(badSigRes.statusCode).toBe(403);
  });

  /*
   * A final status is counted for the project its log names, which
   * OneUptime Health > Delivery counts the projects a failure affects by
   * (#13447).
   */
  test("TelnyxDeliveryCallback counts the SMS's and the call's final status for the project of the log it read", async () => {
    const pair: {
      privateKey: crypto.KeyObject;
      publicKeyPem: string;
      rawPublicKeyBase64: string;
    } = generateEd25519Pair();
    const projectId: ObjectID = ObjectID.generate();
    const smsLogId: ObjectID = ObjectID.generate();
    const callLogId: ObjectID = ObjectID.generate();

    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.Telnyx,
        providerConfig: { publicKey: pair.rawPublicKeyBase64 },
        providerSecrets: { apiKey: "KEY_x" },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);
    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue({
      id: smsLogId,
      projectId: projectId,
      status: SmsStatus.Sent,
      statusCallbackToken: "sms-token-secret",
      createdAt: new Date(Date.now() - 800),
    } as unknown as SmsLog);
    jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    jest.spyOn(CallLogService, "findOneById").mockResolvedValue({
      id: callLogId,
      projectId: projectId,
      status: CallStatus.Calling,
      statusCallbackToken: "call-token-secret",
      createdAt: new Date(Date.now() - 1200),
    } as unknown as CallLog);
    jest
      .spyOn(CallLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});

    const ts: string = String(Math.floor(Date.now() / 1000));
    const smsPayload: JSONObject = {
      data: {
        event_type: "message.finalized",
        payload: { to: [{ status: "delivery_failed" }] },
      },
    };
    const smsRaw: string = JSON.stringify(smsPayload);

    await processTelnyxSmsStatusCallback({
      smsLogIdRaw: smsLogId.toString(),
      token: "sms-token-secret",
      rawBody: smsRaw,
      body: smsPayload,
      signatureBase64: signTelnyx(pair.privateKey, ts, smsRaw),
      timestampHeader: ts,
    });
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Telnyx,
        status: NotificationDeliveryStatus.Undelivered,
        projectId: projectId,
      }),
    );

    const callPayload: JSONObject = { CallStatus: "no-answer" };
    const callRaw: string = JSON.stringify(callPayload);

    await processTelnyxCallStatusCallback({
      callLogIdRaw: callLogId.toString(),
      token: "call-token-secret",
      rawBody: callRaw,
      body: callPayload,
      signatureBase64: signTelnyx(pair.privateKey, ts, callRaw),
      timestampHeader: ts,
    });
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Telnyx,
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
  test("TelnyxDeliveryCallback counts each final status once: not for a report sent again, nor for one whose write lost", async () => {
    const pair: {
      privateKey: crypto.KeyObject;
      publicKeyPem: string;
      rawPublicKeyBase64: string;
    } = generateEd25519Pair();

    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.Telnyx,
        providerConfig: { publicKey: pair.rawPublicKeyBase64 },
        providerSecrets: { apiKey: "KEY_x" },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});

    const ts: string = String(Math.floor(Date.now() / 1000));
    const smsPayload: JSONObject = {
      data: {
        event_type: "message.finalized",
        payload: { to: [{ status: "delivered" }] },
      },
    };
    const smsRaw: string = JSON.stringify(smsPayload);
    const callPayload: JSONObject = { CallStatus: "completed" };
    const callRaw: string = JSON.stringify(callPayload);

    const reportSms: (row: MessageLogRow) => Promise<void> = async (
      row: MessageLogRow,
    ): Promise<void> => {
      await processTelnyxSmsStatusCallback({
        smsLogIdRaw: row.id.toString(),
        token: "sms-token-secret",
        rawBody: smsRaw,
        body: smsPayload,
        signatureBase64: signTelnyx(pair.privateKey, ts, smsRaw),
        timestampHeader: ts,
      });
    };
    const reportCall: (row: MessageLogRow) => Promise<void> = async (
      row: MessageLogRow,
    ): Promise<void> => {
      await processTelnyxCallStatusCallback({
        callLogIdRaw: row.id.toString(),
        token: "call-token-secret",
        rawBody: callRaw,
        body: callPayload,
        signatureBase64: signTelnyx(pair.privateKey, ts, callRaw),
        timestampHeader: ts,
      });
    };

    // An SMS delivered, and Telnyx saying so twice.
    const sms: MessageLogRow = new MessageLogRow({
      status: SmsStatus.Sent,
      statusCallbackToken: "sms-token-secret",
    });
    sms.standIn(SmsLogService);
    await reportSms(sms);
    await reportSms(sms);

    expect(sms.columns.status).toBe(SmsStatus.Delivered);
    expect(metricsSpy).toHaveBeenCalledTimes(1);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Telnyx,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );

    // Two copies at once: the other copy wrote between this read and this write.
    const raced: MessageLogRow = new MessageLogRow({
      status: SmsStatus.Sent,
      statusCallbackToken: "sms-token-secret",
    });
    raced.standIn(SmsLogService);
    raced.landFirst({ status: SmsStatus.Delivered });
    await reportSms(raced);

    expect(metricsSpy).toHaveBeenCalledTimes(1);

    // A call answered - its log said Success as it was placed - reported twice.
    const call: MessageLogRow = new MessageLogRow({
      status: CallStatus.Success,
      statusMessage: "Accepted by Telnyx TeXML. Call ID: v3:call-1",
      statusCallbackToken: "call-token-secret",
    });
    call.standIn(CallLogService);
    await reportCall(call);
    await reportCall(call);

    expect(call.writes).toHaveLength(1);
    expect(metricsSpy).toHaveBeenCalledTimes(2);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Telnyx,
        status: NotificationDeliveryStatus.Answered,
      }),
    );

    const racedCall: MessageLogRow = new MessageLogRow({
      status: CallStatus.Success,
      statusMessage: "Accepted by Telnyx TeXML. Call ID: v3:call-2",
      statusCallbackToken: "call-token-secret",
    });
    racedCall.standIn(CallLogService);
    racedCall.landFirst({
      status: CallStatus.Success,
      statusMessage: "Telnyx reported call status: Success.",
    });
    await reportCall(racedCall);

    expect(metricsSpy).toHaveBeenCalledTimes(2);
  });
});
