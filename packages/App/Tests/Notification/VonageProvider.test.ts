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
  WebhookRequest,
} from "Common/Types/Call/CallProvider";
import CallRequest from "Common/Types/Call/CallRequest";
import CallStatus from "Common/Types/Call/CallStatus";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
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
import {
  signVonageJwt,
  verifyVonageWebhookJwt,
} from "../../FeatureSet/Notification/Providers/Vonage/VonageAuth";
import VonageCallProvider from "../../FeatureSet/Notification/Providers/Vonage/VonageCallProvider";
import {
  mapVonageCallStatus,
  processVonageCallStatusCallback,
  processVonageSmsStatusCallback,
} from "../../FeatureSet/Notification/Providers/Vonage/VonageDeliveryCallback";
import VonageOutboundCallProvider from "../../FeatureSet/Notification/Providers/Vonage/VonageOutboundCallProvider";
import VonageSmsProvider from "../../FeatureSet/Notification/Providers/Vonage/VonageSmsProvider";
import ProviderHttpClient, {
  ProviderHttpRequest,
  ProviderHttpResponse,
} from "../../FeatureSet/Notification/Utils/ProviderHttpClient";
import MessageLogRow from "./Fixtures/MessageLogRow";

const RSA_PAIR: { privateKeyPem: string; publicKeyPem: string } = ((): {
  privateKeyPem: string;
  publicKeyPem: string;
} => {
  const { publicKey, privateKey } = crypto.generateKeyPairSync("rsa", {
    modulusLength: 2048,
  });
  return {
    privateKeyPem: privateKey.export({
      type: "pkcs8",
      format: "pem",
    }) as string,
    publicKeyPem: publicKey.export({
      type: "spki",
      format: "pem",
    }) as string,
  };
})();

function makeHs256Jwt(secret: string, claims: Record<string, unknown>): string {
  const b64u: (s: string | Buffer) => string = (s: string | Buffer): string => {
    const buf: Buffer = typeof s === "string" ? Buffer.from(s, "utf8") : s;
    return buf
      .toString("base64")
      .replace(/\+/g, "-")
      .replace(/\//g, "_")
      .replace(/[=]+$/g, "");
  };
  const header: string = b64u(JSON.stringify({ alg: "HS256", typ: "JWT" }));
  const payload: string = b64u(JSON.stringify(claims));
  const sig: Buffer = crypto
    .createHmac("sha256", secret)
    .update(`${header}.${payload}`, "utf8")
    .digest();
  return `${header}.${payload}.${b64u(sig)}`;
}

describe("VonageAuth RS256 JWT & HS256 webhook verification", () => {
  test("signs valid RS256 JWT verifiable by RSA public key", () => {
    const token: string = signVonageJwt({
      applicationId: "app-uuid-1234",
      privateKeyPem: RSA_PAIR.privateKeyPem,
      nowEpochSeconds: 1765000000,
    });
    const parts: Array<string> = token.split(".");
    expect(parts).toHaveLength(3);

    const sigBuf: Buffer = Buffer.from(
      parts[2]!.replace(/-/g, "+").replace(/_/g, "/"),
      "base64",
    );
    const verified: boolean = crypto.verify(
      "RSA-SHA256",
      Buffer.from(`${parts[0]}.${parts[1]}`, "utf8"),
      RSA_PAIR.publicKeyPem,
      sigBuf,
    );
    expect(verified).toBe(true);

    const claims: Record<string, unknown> = JSON.parse(
      Buffer.from(
        parts[1]!.replace(/-/g, "+").replace(/_/g, "/"),
        "base64",
      ).toString("utf8"),
    ) as Record<string, unknown>;
    expect(claims["application_id"]).toBe("app-uuid-1234");
  });

  test("verifies HS256 webhook JWT with payload_hash and rejects tampering or expiry", () => {
    const secret: string = "vonage-sig-secret-123";
    const rawBody: string = '{"status":"delivered"}';
    const hash: string = crypto
      .createHash("sha256")
      .update(rawBody, "utf8")
      .digest("hex");
    const now: number = 1765000000;
    const jwt: string = makeHs256Jwt(secret, {
      api_key: "key1",
      iat: now,
      exp: now + 300,
      payload_hash: hash,
    });

    expect(
      verifyVonageWebhookJwt({
        authorizationHeader: `Bearer ${jwt}`,
        signatureSecret: secret,
        rawBody,
        nowEpochSeconds: now,
      }),
    ).toBe(true);

    expect(
      verifyVonageWebhookJwt({
        authorizationHeader: `Bearer ${jwt}`,
        signatureSecret: secret,
        rawBody: '{"status":"tampered"}',
        nowEpochSeconds: now,
      }),
    ).toBe(false);

    expect(
      verifyVonageWebhookJwt({
        authorizationHeader: `Bearer ${jwt}`,
        signatureSecret: secret,
        rawBody,
        nowEpochSeconds: now + 1000,
      }),
    ).toBe(false);
  });
});

describe("Vonage SMS, NCCO Voice, Incoming Call & Delivery Callbacks", () => {
  let httpSpy: SpyInstance<typeof ProviderHttpClient.request>;

  beforeEach(() => {
    httpSpy = jest.spyOn(ProviderHttpClient, "request");
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("registers Vonage across SMS, Outbound Call, and Incoming Call registries (application/json)", () => {
    ensureDefaultCallAndSmsProvidersRegistered();
    expect(SmsProviderRegistry.has(CallAndSmsProviderType.Vonage)).toBe(true);
    expect(
      OutboundCallProviderRegistry.has(CallAndSmsProviderType.Vonage),
    ).toBe(true);

    const incoming: ICallProvider =
      CallProviderFactory.getProviderForResolvedConfig({
        providerType: CallAndSmsProviderType.Vonage,
        providerConfig: { apiKey: "k1", fromNumber: "+14155550100" },
        providerSecrets: { apiSecret: "s1" },
      });
    expect(incoming).toBeInstanceOf(VonageCallProvider);
    expect(incoming.getResponseContentType?.()).toBe("application/json");
  });

  test("VonageSmsProvider supports both classic SMS API (with unicode auto-detect) and Messages API v1 (RS256 JWT)", async () => {
    // 1. Classic SMS API with Unicode
    httpSpy.mockResolvedValueOnce({
      status: 200,
      headers: {},
      bodyText: JSON.stringify({
        messages: [{ status: "0", "message-id": "nexmo-sms-11" }],
      }),
      attempts: 1,
    } satisfies ProviderHttpResponse);

    const res1: SmsProviderSendResult = await VonageSmsProvider.sendSms({
      to: new Phone("+15551234567"),
      message: "Alert 🚨 API down",
      config: {
        providerType: CallAndSmsProviderType.Vonage,
        providerConfig: {
          apiKey: "vonage-key-1",
          smsFrom: "OneUptime",
        },
        providerSecrets: {
          apiSecret: "vonage-super-secret",
        },
      },
      statusCallbackUrl:
        "https://oneuptime.example/notification/sms/status-callback/l1/t1?pc=global#rc=1",
      isSensitive: false,
    });

    expect(res1.status).toBe(SmsStatus.Sent);
    expect(res1.providerMessageId).toBe("nexmo-sms-11");
    const body1: Record<string, unknown> = JSON.parse(
      httpSpy.mock.calls[0]![0].body!,
    ) as Record<string, unknown>;
    expect(body1["type"]).toBe("unicode");
    expect(body1["to"]).toBe("15551234567");
    expect(body1["callback"]).toBe(
      "https://oneuptime.example/notification/sms/vonage-status-callback/l1/t1",
    );

    // 2. Non-zero status rejected cleanly
    httpSpy.mockResolvedValueOnce({
      status: 200,
      headers: {},
      bodyText: JSON.stringify({
        messages: [{ status: "2", "error-text": "Missing params" }],
      }),
      attempts: 1,
    });
    await expect(
      VonageSmsProvider.sendSms({
        to: new Phone("+15551234567"),
        message: "Fail test",
        config: {
          providerType: CallAndSmsProviderType.Vonage,
          providerConfig: { apiKey: "k", fromNumber: "+15550001111" },
          providerSecrets: { apiSecret: "s" },
        },
        isSensitive: false,
      }),
    ).rejects.toBeInstanceOf(BadDataException);

    // 3. Messages API v1 via RS256 JWT (UI key privateKeyPem supported!)
    httpSpy.mockResolvedValueOnce({
      status: 202,
      headers: {},
      bodyText: JSON.stringify({ message_uuid: "vonage-v1-uuid-7" }),
      attempts: 1,
    });
    const res3: SmsProviderSendResult = await VonageSmsProvider.sendSms({
      to: new Phone("+15551234567"),
      message: "JWT SMS",
      config: {
        providerType: CallAndSmsProviderType.Vonage,
        providerConfig: {
          applicationId: "app-jwt-1",
          fromNumber: "+14155550100",
        },
        providerSecrets: {
          privateKeyPem: RSA_PAIR.privateKeyPem,
        },
      },
      isSensitive: false,
    });
    expect(res3.providerMessageId).toBe("vonage-v1-uuid-7");
    expect(httpSpy.mock.calls[2]![0].url).toBe(
      "https://api.nexmo.com/v1/messages",
    );
    expect(httpSpy.mock.calls[2]![0].headers!["Authorization"]).toMatch(
      /^Bearer eyJ/,
    );
  });

  test("VonageOutboundCallProvider sends RS256-authenticated NCCO JSON with DTMF input and AMD", async () => {
    httpSpy.mockResolvedValueOnce({
      status: 201,
      headers: {},
      bodyText: JSON.stringify({ uuid: "vonage-call-uuid-55" }),
      attempts: 1,
    });

    const callRequest: CallRequest = {
      to: new Phone("+15559876543"),
      data: [
        { sayMessage: "Database latency critical." },
        {
          introMessage: "Press 1 to acknowledge or 2 to escalate.",
          numDigits: 1,
          timeoutInSeconds: 12,
          responseUrl: URL.fromString(
            "https://oneuptime.example/api/on-call/keypad/42",
          ),
          noInputMessage: "Goodbye.",
          onInputCallRequest: {
            default: { sayMessage: "Invalid input." },
          },
        },
      ],
    };

    const res: CallProviderSendResult =
      await VonageOutboundCallProvider.makeCall({
        callRequest,
        spokenMessage: "Database latency critical.",
        config: {
          providerType: CallAndSmsProviderType.Vonage,
          providerConfig: {
            applicationId: "app-voice-9",
            fromNumber: "+14155550100",
          },
          providerSecrets: {
            privateKey: RSA_PAIR.privateKeyPem,
          },
        },
        detectVoicemail: true,
        statusCallbackUrl:
          "https://oneuptime.example/notification/call/status-callback/c1/t1",
        isSensitive: false,
      });

    expect(res.status).toBe(CallStatus.Success);
    expect(res.providerCallId).toBe("vonage-call-uuid-55");

    const req: ProviderHttpRequest = httpSpy.mock.calls[0]![0];
    expect(req.url).toBe("https://api.nexmo.com/v1/calls");
    const body: Record<string, unknown> = JSON.parse(req.body!) as Record<
      string,
      unknown
    >;
    expect(body["machine_detection"]).toBe("continue");
    expect(body["event_url"]).toEqual([
      "https://oneuptime.example/notification/call/vonage-status-callback/c1/t1",
    ]);
    const ncco: Array<Record<string, unknown>> = body["ncco"] as Array<
      Record<string, unknown>
    >;
    expect(ncco[0]).toMatchObject({ action: "talk", bargeIn: true });
    expect(ncco[1]).toMatchObject({
      action: "input",
      type: ["dtmf"],
      dtmf: { maxDigits: 1, timeOut: 12 },
    });
  });

  test("VonageCallProvider generates NCCO JSON, manages numbers, parses webhooks, and validates HS256 JWT", async () => {
    const sigSecret: string = "vonage-incoming-secret";
    const provider: VonageCallProvider = new VonageCallProvider({
      providerType: CallAndSmsProviderType.Vonage,
      providerConfig: {
        apiKey: "vk-1",
        applicationId: "app-1",
        fromNumber: "+14155550100",
      },
      providerSecrets: {
        apiSecret: "vs-1",
        signatureSecret: sigSecret,
      },
    });

    // NCCO JSON escalation
    const escJson: Array<Record<string, unknown>> = JSON.parse(
      provider.generateEscalationResponse(
        "Connecting on-call engineer",
        {
          toPhoneNumber: "+15552223333",
          fromPhoneNumber: "+14155550100",
          timeoutSeconds: 20,
          statusCallbackUrl: "https://oneuptime.example/dial-status",
        },
        "en-GB",
      ),
    ) as Array<Record<string, unknown>>;
    expect(escJson).toHaveLength(2);
    expect(escJson[0]).toEqual({
      action: "talk",
      text: "Connecting on-call engineer",
      language: "en-GB",
    });
    expect(escJson[1]).toMatchObject({
      action: "connect",
      from: "14155550100",
      timeout: 20,
      endpoint: [{ type: "phone", number: "15552223333" }],
    });

    // Search & list owned numbers
    httpSpy
      .mockResolvedValueOnce({
        status: 200,
        headers: {},
        bodyText: JSON.stringify({
          numbers: [{ msisdn: "14155550199", country: "US" }],
        }),
        attempts: 1,
      })
      .mockResolvedValueOnce({
        status: 200,
        headers: {},
        bodyText: JSON.stringify({
          numbers: [
            {
              msisdn: "14155550100",
              country: "US",
              voiceCallbackValue: "app-1",
            },
          ],
        }),
        attempts: 1,
      });

    const avail: Array<AvailablePhoneNumber> =
      await provider.searchAvailableNumbers({ countryCode: "US" });
    expect(avail[0]!.phoneNumber).toBe("+14155550199");
    const owned: Array<OwnedPhoneNumber> = await provider.listOwnedNumbers();
    expect(owned[0]!.phoneNumberId).toBe("US:14155550100");

    // Parse webhooks
    const incoming: IncomingCallData = provider.parseIncomingCallWebhook({
      body: { uuid: "u-1", from: "15551110000", to: "14155550100" },
      headers: {},
      originalUrl: "/in",
      url: "/in",
      protocol: "https",
      get: (): undefined => {
        return undefined;
      },
    });
    expect(incoming).toEqual({
      callId: "u-1",
      callerPhoneNumber: "+15551110000",
      calledPhoneNumber: "+14155550100",
    });

    const dial: DialStatusData = provider.parseDialStatusWebhook({
      body: { uuid: "u-1", status: "timeout", duration: "0" },
      headers: {},
      originalUrl: "/dial",
      url: "/dial",
      protocol: "https",
      get: (): undefined => {
        return undefined;
      },
    });
    expect(dial.dialStatus).toBe("no-answer");

    // HS256 signature verification
    const jwt: string = makeHs256Jwt(sigSecret, {
      iat: Math.floor(Date.now() / 1000),
      exp: Math.floor(Date.now() / 1000) + 300,
    });
    const req: WebhookRequest = {
      body: { uuid: "u-1" },
      headers: { authorization: `Bearer ${jwt}` },
      originalUrl: "/in",
      url: "/in",
      protocol: "https",
      get: (n: string): string | undefined => {
        return req.headers[n.toLowerCase()] as string | undefined;
      },
    };
    expect(provider.validateWebhookSignature(req, `Bearer ${jwt}`)).toBe(true);
    expect(provider.validateWebhookSignature(req, "Bearer bad.jwt.tok")).toBe(
      false,
    );
  });

  test("VonageDeliveryCallback updates SmsLog and CallLog (machine -> Voicemail) with token + HS256 verification", async () => {
    const secret: string = "vonage-cb-secret";
    const smsLogId: ObjectID = ObjectID.generate();
    const callLogId: ObjectID = ObjectID.generate();
    const timelineId: ObjectID = ObjectID.generate();

    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.Vonage,
        providerConfig: {},
        providerSecrets: { signatureSecret: secret },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);

    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue({
      id: smsLogId,
      status: SmsStatus.Sent,
      statusCallbackToken: "sms-tok",
      userOnCallLogTimelineId: timelineId,
      createdAt: new Date(Date.now() - 500),
    } as unknown as SmsLog);
    const smsCas: SpyInstance<
      typeof SmsLogService.compareAndSetColumnsByIdWithoutHooks
    > = jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);

    jest.spyOn(CallLogService, "findOneById").mockResolvedValue({
      id: callLogId,
      status: CallStatus.Calling,
      statusCallbackToken: "call-tok",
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

    const jwt: string = makeHs256Jwt(secret, {
      iat: Math.floor(Date.now() / 1000),
      exp: Math.floor(Date.now() / 1000) + 300,
    });

    const smsRes: { statusCode: number; message: string } =
      await processVonageSmsStatusCallback({
        smsLogIdRaw: smsLogId.toString(),
        token: "sms-tok",
        body: { status: "delivered" },
        authorizationHeader: `Bearer ${jwt}`,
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
        provider: NotificationDeliveryProvider.Vonage,
        providerConfig: NotificationProviderConfig.Global,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );

    // A project's own Vonage account: its callback's address says so.
    await processVonageSmsStatusCallback({
      smsLogIdRaw: smsLogId.toString(),
      token: "sms-tok",
      body: { status: "delivered" },
      authorizationHeader: `Bearer ${jwt}`,
      query: { providerConfig: "project" },
    });
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Vonage,
        providerConfig: NotificationProviderConfig.Project,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );

    const callRes: { statusCode: number; message: string } =
      await processVonageCallStatusCallback({
        callLogIdRaw: callLogId.toString(),
        token: "call-tok",
        body: { status: "machine" },
        authorizationHeader: `Bearer ${jwt}`,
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
        provider: NotificationDeliveryProvider.Vonage,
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

    // Invalid JWT -> 403
    const badRes: { statusCode: number; message: string } =
      await processVonageCallStatusCallback({
        callLogIdRaw: callLogId.toString(),
        token: "call-tok",
        body: { status: "completed" },
        authorizationHeader: "Bearer invalid.jwt.here",
      });
    expect(badRes.statusCode).toBe(403);
  });

  /*
   * A final status is counted for the project its log names, which
   * OneUptime Health > Delivery counts the projects a failure affects by
   * (#13447).
   */
  test("VonageDeliveryCallback counts the SMS's and the call's final status for the project of the log it read", async () => {
    const secret: string = "vonage-cb-secret";
    const projectId: ObjectID = ObjectID.generate();
    const smsLogId: ObjectID = ObjectID.generate();
    const callLogId: ObjectID = ObjectID.generate();

    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.Vonage,
        providerConfig: {},
        providerSecrets: { signatureSecret: secret },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);
    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue({
      id: smsLogId,
      projectId: projectId,
      status: SmsStatus.Sent,
      statusCallbackToken: "sms-tok",
      createdAt: new Date(Date.now() - 500),
    } as unknown as SmsLog);
    jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    jest.spyOn(CallLogService, "findOneById").mockResolvedValue({
      id: callLogId,
      projectId: projectId,
      status: CallStatus.Calling,
      statusCallbackToken: "call-tok",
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

    const jwt: string = makeHs256Jwt(secret, {
      iat: Math.floor(Date.now() / 1000),
      exp: Math.floor(Date.now() / 1000) + 300,
    });

    await processVonageSmsStatusCallback({
      smsLogIdRaw: smsLogId.toString(),
      token: "sms-tok",
      body: { status: "rejected" },
      authorizationHeader: `Bearer ${jwt}`,
    });
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Vonage,
        status: NotificationDeliveryStatus.Undelivered,
        projectId: projectId,
      }),
    );

    await processVonageCallStatusCallback({
      callLogIdRaw: callLogId.toString(),
      token: "call-tok",
      body: { status: "failed" },
      authorizationHeader: `Bearer ${jwt}`,
    });
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Vonage,
        status: NotificationDeliveryStatus.Failed,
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
  test("VonageDeliveryCallback counts each final status once: not for a report sent again, nor for one whose write lost", async () => {
    const secret: string = "vonage-cb-secret";

    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.Vonage,
        providerConfig: {},
        providerSecrets: { signatureSecret: secret },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});

    const jwt: string = makeHs256Jwt(secret, {
      iat: Math.floor(Date.now() / 1000),
      exp: Math.floor(Date.now() / 1000) + 300,
    });

    const reportSms: (row: MessageLogRow) => Promise<void> = async (
      row: MessageLogRow,
    ): Promise<void> => {
      await processVonageSmsStatusCallback({
        smsLogIdRaw: row.id.toString(),
        token: "sms-tok",
        body: { status: "rejected", "err-code": "6" },
        authorizationHeader: `Bearer ${jwt}`,
      });
    };
    const reportCall: (row: MessageLogRow) => Promise<void> = async (
      row: MessageLogRow,
    ): Promise<void> => {
      await processVonageCallStatusCallback({
        callLogIdRaw: row.id.toString(),
        token: "call-tok",
        body: { status: "completed" },
        authorizationHeader: `Bearer ${jwt}`,
      });
    };

    // An SMS the carrier rejected, and Vonage saying so twice.
    const sms: MessageLogRow = new MessageLogRow({
      status: SmsStatus.Sent,
      statusCallbackToken: "sms-tok",
    });
    sms.standIn(SmsLogService);
    await reportSms(sms);
    await reportSms(sms);

    expect(sms.columns).toEqual(
      expect.objectContaining({
        status: SmsStatus.Undelivered,
        errorCode: "6",
      }),
    );
    expect(metricsSpy).toHaveBeenCalledTimes(1);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Vonage,
        status: NotificationDeliveryStatus.Undelivered,
      }),
    );

    // Two copies at once: the other copy wrote between this read and this write.
    const raced: MessageLogRow = new MessageLogRow({
      status: SmsStatus.Sent,
      statusCallbackToken: "sms-tok",
    });
    raced.standIn(SmsLogService);
    raced.landFirst({ status: SmsStatus.Undelivered });
    await reportSms(raced);

    expect(metricsSpy).toHaveBeenCalledTimes(1);

    // A call answered - its log said Success as it was placed - reported twice.
    const call: MessageLogRow = new MessageLogRow({
      status: CallStatus.Success,
      statusMessage: "Accepted by Vonage Voice. Call UUID: call-1",
      statusCallbackToken: "call-tok",
    });
    call.standIn(CallLogService);
    await reportCall(call);
    await reportCall(call);

    expect(call.writes).toHaveLength(1);
    expect(metricsSpy).toHaveBeenCalledTimes(2);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Vonage,
        status: NotificationDeliveryStatus.Answered,
      }),
    );

    const racedCall: MessageLogRow = new MessageLogRow({
      status: CallStatus.Success,
      statusMessage: "Accepted by Vonage Voice. Call UUID: call-2",
      statusCallbackToken: "call-tok",
    });
    racedCall.standIn(CallLogService);
    racedCall.landFirst({
      status: CallStatus.Success,
      statusMessage: "Vonage reported call status: completed.",
    });
    await reportCall(racedCall);

    expect(metricsSpy).toHaveBeenCalledTimes(2);
  });

  /*
   * Vonage says "answered" as a call is picked up, while it goes on, and
   * how it ended later (#13497): a call the person picked up is counted
   * once, answered, as it completes; one their voicemail picked up is
   * counted once, not answered, as the machine is heard.
   */
  test("VonageDeliveryCallback counts a call's end once: not as it is picked up, but as it completes or a machine is heard", async () => {
    const secret: string = "vonage-cb-secret";

    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue({
        providerType: CallAndSmsProviderType.Vonage,
        providerConfig: {},
        providerSecrets: { signatureSecret: secret },
      });
    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});

    const jwt: string = makeHs256Jwt(secret, {
      iat: Math.floor(Date.now() / 1000),
      exp: Math.floor(Date.now() / 1000) + 300,
    });

    const reportAll: (
      row: MessageLogRow,
      statuses: Array<string>,
    ) => Promise<void> = async (
      row: MessageLogRow,
      statuses: Array<string>,
    ): Promise<void> => {
      for (const status of statuses) {
        await processVonageCallStatusCallback({
          callLogIdRaw: row.id.toString(),
          token: "call-tok",
          body: { status: status },
          authorizationHeader: `Bearer ${jwt}`,
        });
      }
    };

    expect(mapVonageCallStatus("answered")).toBeNull();

    // The person picked up.
    const person: MessageLogRow = new MessageLogRow({
      status: CallStatus.Success,
      statusMessage: "Accepted by Vonage Voice. Call UUID: call-3",
      statusCallbackToken: "call-tok",
    });
    person.standIn(CallLogService);
    await reportAll(person, ["started", "ringing", "answered", "completed"]);

    expect(person.writes).toEqual([
      {
        status: CallStatus.Success,
        statusMessage: "Vonage reported call status: completed.",
      },
    ]);
    expect(metricsSpy).toHaveBeenCalledTimes(1);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Vonage,
        status: NotificationDeliveryStatus.Answered,
      }),
    );

    // Their voicemail picked up.
    const voicemail: MessageLogRow = new MessageLogRow({
      status: CallStatus.Success,
      statusMessage: "Accepted by Vonage Voice. Call UUID: call-4",
      statusCallbackToken: "call-tok",
    });
    voicemail.standIn(CallLogService);
    await reportAll(voicemail, [
      "started",
      "ringing",
      "answered",
      "machine",
      "completed",
    ]);

    expect(voicemail.columns.status).toBe(CallStatus.Voicemail);
    expect(voicemail.writes).toHaveLength(1);
    expect(metricsSpy).toHaveBeenCalledTimes(2);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.Vonage,
        status: NotificationDeliveryStatus.NotAnswered,
      }),
    );
  });
});
