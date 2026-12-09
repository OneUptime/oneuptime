import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import http from "http";
import CallLog from "Common/Models/DatabaseModels/CallLog";
import ProjectCallSMSConfig from "Common/Models/DatabaseModels/ProjectCallSMSConfig";
import CallLogService from "Common/Server/Services/CallLogService";
import ProjectCallSMSConfigService from "Common/Server/Services/ProjectCallSMSConfigService";
import * as OnCallNotificationStatus from "Common/Server/Utils/OnCall/OnCallNotificationStatus";
import SafeWebhookRequest from "Common/Server/Utils/SafeWebhookRequest";
import NotificationDeliveryMetrics, {
  NotificationDeliveryChannel,
  NotificationDeliveryProvider,
  NotificationDeliveryStatus,
  NotificationProviderConfig,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import CallRequest from "Common/Types/Call/CallRequest";
import CallStatus from "Common/Types/Call/CallStatus";
import { CallAndSmsProviderType } from "Common/Types/CallAndSMS/CallAndSmsProviderType";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import * as NotificationConfig from "../../FeatureSet/Notification/Config";
import { CallProviderSendResult } from "../../FeatureSet/Notification/Providers/IOutboundCallProvider";
import OutboundCallProviderRegistry from "../../FeatureSet/Notification/Providers/OutboundCallProviderRegistry";
import { ensureDefaultCallAndSmsProvidersRegistered } from "../../FeatureSet/Notification/Providers/RegisterDefaultProviders";
import {
  mapSipVoiceGatewayOutcome,
  processSipVoiceGatewayStatusCallback,
} from "../../FeatureSet/Notification/Providers/SipVoiceGateway/SipVoiceGatewayCallback";
import SipVoiceGatewayCallProvider, {
  extractSipGatewaySettings,
  ParsedSipGatewaySettings,
  signSipVoiceGatewayPayload,
  verifySipVoiceGatewaySignature,
} from "../../FeatureSet/Notification/Providers/SipVoiceGateway/SipVoiceGatewayCallProvider";
import MessageLogRow from "./Fixtures/MessageLogRow";

interface CapturedRequest {
  method: string;
  url: string;
  headers: http.IncomingHttpHeaders;
  body: string;
}

describe("SipVoiceGatewayCallProvider & SipVoiceGatewayCallback", () => {
  let server: http.Server;
  let gatewayBaseUrl: string;
  let previousAllowlist: string | undefined;
  let capturedRequests: Array<CapturedRequest> = [];
  let nextResponse: { status: number; body: string } = {
    status: 202,
    body: '{"ok":true,"callId":"gw-call-1","status":"calling"}',
  };

  beforeAll(async () => {
    previousAllowlist = process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] = "127.0.0.1";

    server = http.createServer(
      (req: http.IncomingMessage, res: http.ServerResponse) => {
        const chunks: Array<Buffer> = [];
        req.on("data", (c: Buffer) => {
          chunks.push(c);
        });
        req.on("end", () => {
          capturedRequests.push({
            method: req.method || "GET",
            url: req.url || "/",
            headers: req.headers,
            body: Buffer.concat(chunks).toString("utf8"),
          });
          res.writeHead(nextResponse.status, {
            "Content-Type": "application/json",
          });
          res.end(nextResponse.body);
        });
      },
    );

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    const addr: { port: number } = server.address() as { port: number };
    gatewayBaseUrl = `http://127.0.0.1:${addr.port}`;
  });

  afterAll(async () => {
    SafeWebhookRequest.destroyPooledAgents();

    if (previousAllowlist === undefined) {
      delete process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"];
    } else {
      process.env["PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"] = previousAllowlist;
    }

    await new Promise<void>((resolve: () => void) => {
      server.closeAllConnections?.();
      server.close(() => {
        resolve();
      });
    });
  });

  beforeEach(() => {
    capturedRequests = [];
    nextResponse = {
      status: 202,
      body: '{"ok":true,"callId":"gw-call-1","status":"calling"}',
    };
  });

  afterEach(() => {
    jest.restoreAllMocks();
    SafeWebhookRequest.destroyPooledAgents();
  });

  test("registers SipVoiceGatewayCallProvider in OutboundCallProviderRegistry", () => {
    ensureDefaultCallAndSmsProvidersRegistered();
    expect(
      OutboundCallProviderRegistry.has(CallAndSmsProviderType.SipVoiceGateway),
    ).toBe(true);
  });

  test("extractSipGatewaySettings supports both API config keys and UI form keys", () => {
    const fromUiKeys: ParsedSipGatewaySettings = extractSipGatewaySettings({
      providerType: CallAndSmsProviderType.SipVoiceGateway,
      providerConfig: {
        gatewayUrl: "http://sip-voice-gateway:3500/",
        callerId: "+15551112222",
        voice: "en_US-lessac-medium",
        customCaPem:
          "-----BEGIN CERTIFICATE-----\nMOCK\n-----END CERTIFICATE-----",
      },
      providerSecrets: {
        sharedSecret: "ui-shared-secret",
      },
    });

    expect(fromUiKeys.gatewayUrl).toBe("http://sip-voice-gateway:3500");
    expect(fromUiKeys.gatewaySecret).toBe("ui-shared-secret");
    expect(fromUiKeys.fromNumber).toBe("+15551112222");
    expect(fromUiKeys.voiceLanguage).toBe("en_US-lessac-medium");
    expect(fromUiKeys.customCaPem).toContain("BEGIN CERTIFICATE");

    const fromApiKeys: ParsedSipGatewaySettings = extractSipGatewaySettings({
      providerType: CallAndSmsProviderType.SipVoiceGateway,
      providerConfig: {
        gatewayUrl: "http://10.0.0.50:3500",
        fromNumber: "+15553334444",
        sipPbxHost: "10.0.0.10",
        sipPbxPort: 5061,
        sipTransport: "tls",
        sipUsername: "oneuptime",
        sipDomain: "pbx.corp.internal",
        voiceLanguage: "de-DE",
        timeoutMs: 12000,
      },
      providerSecrets: {
        gatewaySecret: "api-gw-secret",
        sipPassword: "sip-trunk-password",
      },
    });

    expect(fromApiKeys.gatewaySecret).toBe("api-gw-secret");
    expect(fromApiKeys.fromNumber).toBe("+15553334444");
    expect(fromApiKeys.sipOverride).toEqual({
      pbxHost: "10.0.0.10",
      pbxPort: 5061,
      transport: "tls",
      domain: "pbx.corp.internal",
      username: "oneuptime",
      password: "sip-trunk-password",
      fromNumber: "+15553334444",
    });
    expect(fromApiKeys.secretsToScrub).toEqual([
      "api-gw-secret",
      "sip-trunk-password",
    ]);

    expect(() => {
      extractSipGatewaySettings({
        providerType: CallAndSmsProviderType.SipVoiceGateway,
        providerConfig: {},
      });
    }).toThrow(BadDataException);
  });

  test("signs and verifies HMAC-SHA256 payloads in constant time", () => {
    const raw: string = '{"callId":"c-1","status":"answered"}';
    const sig: string = signSipVoiceGatewayPayload(raw, "top-secret");
    expect(sig.startsWith("sha256=")).toBe(true);
    expect(verifySipVoiceGatewaySignature(raw, sig, "top-secret")).toBe(true);
    expect(verifySipVoiceGatewaySignature(raw, sig, "other-secret")).toBe(
      false,
    );
    expect(verifySipVoiceGatewaySignature(raw, "bad", "top-secret")).toBe(
      false,
    );
  });

  test("dispatches HMAC-signed /call request with DTMF actions, rewritten status callback URL, and SIP overrides", async () => {
    const callLogId: ObjectID = ObjectID.generate();
    const callRequest: CallRequest = {
      to: new Phone("+15559998888"),
      data: [{ sayMessage: "Critical alert on prod cluster" }],
    };

    const result: CallProviderSendResult =
      await SipVoiceGatewayCallProvider.makeCall({
        callRequest,
        spokenMessage:
          "Critical alert on prod cluster. Press 1 to acknowledge.",
        isSensitive: false,
        inLanguage: {
          language: "en-US",
          message: "Critical alert on prod cluster.",
        },
        callLogId,
        actions: {
          acknowledge: "https://oneuptime.internal/ack/1",
          escalate: "https://oneuptime.internal/esc/2",
          resolve: "https://oneuptime.internal/res/3",
        },
        statusCallbackUrl: `https://oneuptime.internal/notification/call/status-callback/${callLogId.toString()}/tok-abc?provider=global`,
        config: {
          providerType: CallAndSmsProviderType.SipVoiceGateway,
          configId: "sip-cfg-1",
          providerConfig: {
            gatewayUrl: gatewayBaseUrl,
            callerId: "+15550001111",
            sipPbxHost: "10.1.2.3",
            sipPbxPort: 5060,
            sipTransport: "udp",
            sipUsername: "alertbot",
          },
          providerSecrets: {
            sharedSecret: "my-sip-hmac-secret",
            sipPassword: "my-pbx-password",
          },
        },
      });

    expect(result.status).toBe(CallStatus.Calling);
    expect(result.awaitsCallback).toBe(true);
    expect(result.providerCallId).toBe("gw-call-1");
    expect(result.fromNumber?.toString()).toBe("+15550001111");

    expect(capturedRequests).toHaveLength(1);
    const req: CapturedRequest = capturedRequests[0]!;
    expect(req.method).toBe("POST");
    expect(req.url).toBe("/call");

    const sigHeader: string = String(
      req.headers["x-oneuptime-signature"] || "",
    );
    expect(
      verifySipVoiceGatewaySignature(req.body, sigHeader, "my-sip-hmac-secret"),
    ).toBe(true);

    const payload: Record<string, unknown> = JSON.parse(req.body) as Record<
      string,
      unknown
    >;
    expect(payload["callId"]).toBe(callLogId.toString());
    expect(payload["to"]).toBe("+15559998888");
    expect(payload["from"]).toBe("+15550001111");
    expect(payload["language"]).toBe("en-US");
    expect(payload["statusCallbackUrl"]).toBe(
      `https://oneuptime.internal/notification/call/sip-status-callback/${callLogId.toString()}/tok-abc`,
    );
    expect(payload["actions"]).toEqual({
      "1": "https://oneuptime.internal/ack/1",
      "2": "https://oneuptime.internal/esc/2",
      "3": "https://oneuptime.internal/res/3",
    });
    expect(payload["sip"]).toEqual({
      pbxHost: "10.1.2.3",
      pbxPort: 5060,
      transport: "udp",
      username: "alertbot",
      password: "my-pbx-password",
      fromNumber: "+15550001111",
    });
  });

  test("maps synchronous gateway call outcomes directly without waiting for callback", async () => {
    const cases: Array<{ outcome: string; expectedStatus: CallStatus }> = [
      { outcome: "answered", expectedStatus: CallStatus.Success },
      { outcome: "busy", expectedStatus: CallStatus.Busy },
      { outcome: "no-answer", expectedStatus: CallStatus.MissedCall },
      { outcome: "failed", expectedStatus: CallStatus.Error },
    ];

    for (const c of cases) {
      nextResponse = {
        status: 200,
        body: JSON.stringify({
          ok: c.outcome === "answered",
          callId: `sync-${c.outcome}`,
          outcome: c.outcome,
          statusMessage: `Gateway sync ${c.outcome}`,
        }),
      };

      const res: CallProviderSendResult =
        await SipVoiceGatewayCallProvider.makeCall({
          callRequest: { to: new Phone("+15550009999"), data: [] },
          spokenMessage: "Test message",
          isSensitive: false,
          config: {
            providerType: CallAndSmsProviderType.SipVoiceGateway,
            providerConfig: { gatewayUrl: gatewayBaseUrl },
          },
        });

      expect(res.status).toBe(c.expectedStatus);
      expect(res.awaitsCallback).toBe(false);
      expect(res.providerCallId).toBe(`sync-${c.outcome}`);
    }
  });

  test("scrubs gatewaySecret and sipPassword if gateway echoes them in an error response", async () => {
    nextResponse = {
      status: 400,
      body: '{"error":"rejected secret-gw-token-99 and sip-pass-77"}',
    };

    let caughtMessage: string = "";
    try {
      await SipVoiceGatewayCallProvider.makeCall({
        callRequest: { to: new Phone("+15550009999"), data: [] },
        spokenMessage: "Test",
        isSensitive: false,
        config: {
          providerType: CallAndSmsProviderType.SipVoiceGateway,
          providerConfig: {
            gatewayUrl: gatewayBaseUrl,
            sipPbxHost: "10.0.0.10",
          },
          providerSecrets: {
            gatewaySecret: "secret-gw-token-99",
            sipPassword: "sip-pass-77",
          },
        },
      });
    } catch (err: unknown) {
      caughtMessage = err instanceof Error ? err.message : String(err);
    }

    expect(caughtMessage).toBeTruthy();
    expect(caughtMessage).not.toContain("secret-gw-token-99");
    expect(caughtMessage).not.toContain("sip-pass-77");
  });

  test("mapSipVoiceGatewayOutcome maps answered, busy, no-answer, and failed statuses", () => {
    expect(mapSipVoiceGatewayOutcome("answered")?.callStatus).toBe(
      CallStatus.Success,
    );
    expect(mapSipVoiceGatewayOutcome("busy")?.callStatus).toBe(CallStatus.Busy);
    expect(mapSipVoiceGatewayOutcome("no-answer")?.callStatus).toBe(
      CallStatus.MissedCall,
    );
    expect(mapSipVoiceGatewayOutcome("failed")?.callStatus).toBe(
      CallStatus.Error,
    );
    expect(mapSipVoiceGatewayOutcome("unknown")).toBeNull();
  });

  test("processSipVoiceGatewayStatusCallback verifies token + HMAC signature, updates CallLog, metrics, and on-call timeline", async () => {
    const callLogId: ObjectID = ObjectID.generate();
    const projectId: ObjectID = ObjectID.generate();
    const timelineId: ObjectID = ObjectID.generate();
    const mockCallLog: CallLog = new CallLog();
    mockCallLog._id = callLogId.toString();
    mockCallLog.projectId = projectId;
    mockCallLog.status = CallStatus.Calling;
    mockCallLog.statusCallbackToken = "secret-call-token-123";
    mockCallLog.userOnCallLogTimelineId = timelineId;
    mockCallLog.createdAt = new Date(Date.now() - 2500);

    const findLogSpy: SpyInstance<typeof CallLogService.findOneById> = jest
      .spyOn(CallLogService, "findOneById")
      .mockResolvedValue(mockCallLog);
    const casSpy: SpyInstance<
      typeof CallLogService.compareAndSetColumnsByIdWithoutHooks
    > = jest
      .spyOn(CallLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});
    const reportSpy: SpyInstance<
      typeof OnCallNotificationStatus.recordProviderReport
    > = jest
      .spyOn(OnCallNotificationStatus, "recordProviderReport")
      .mockResolvedValue(true);
    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue(null);

    const projCfg: ProjectCallSMSConfig = new ProjectCallSMSConfig();
    projCfg.providerSecrets = JSON.stringify({
      sharedSecret: "project-sip-secret",
    });
    jest
      .spyOn(ProjectCallSMSConfigService, "findBy")
      .mockResolvedValue([projCfg]);

    const body: JSONObject = {
      callId: callLogId.toString(),
      status: "answered",
      statusMessage: "Call answered; callee pressed DTMF 1.",
      sipStatusCode: 200,
      dtmfDigit: "1",
      durationSeconds: 12,
    };
    const rawBody: string = JSON.stringify(body);
    const validSig: string = signSipVoiceGatewayPayload(
      rawBody,
      "project-sip-secret",
    );

    // 1. Bad token -> 403
    const badTokenRes: { statusCode: number; message: string } =
      await processSipVoiceGatewayStatusCallback({
        callLogIdRaw: callLogId.toString(),
        token: "wrong-token",
        rawBody,
        signatureHeader: validSig,
        body,
      });
    expect(badTokenRes.statusCode).toBe(403);

    // 2. Valid token but invalid HMAC -> 403
    const badSigRes: { statusCode: number; message: string } =
      await processSipVoiceGatewayStatusCallback({
        callLogIdRaw: callLogId.toString(),
        token: "secret-call-token-123",
        rawBody,
        signatureHeader: "sha256=0000",
        body,
      });
    expect(badSigRes.statusCode).toBe(403);
    expect(casSpy).not.toHaveBeenCalled();

    /*
     * 3. Valid token + valid HMAC -> 200 + CallLog/Metrics/Timeline updated,
     * on the project's own gateway, as its callback's address says.
     */
    const okRes: { statusCode: number; message: string } =
      await processSipVoiceGatewayStatusCallback({
        callLogIdRaw: callLogId.toString(),
        token: "secret-call-token-123",
        rawBody,
        signatureHeader: validSig,
        body,
        query: { providerConfig: "project" },
      });
    expect(okRes.statusCode).toBe(200);
    expect(findLogSpy).toHaveBeenCalled();
    expect(casSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: callLogId,
        data: expect.objectContaining({
          status: CallStatus.Success,
          statusMessage: expect.stringContaining("SIP 200, DTMF 1"),
        }),
        // Held to the message read too: of two reports at once, one writes (#13497).
        expectedData: { status: CallStatus.Calling, statusMessage: null },
      }),
    );
    expect(metricsSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        channel: NotificationDeliveryChannel.Call,
        provider: NotificationDeliveryProvider.SipVoiceGateway,
        providerConfig: NotificationProviderConfig.Project,
        status: NotificationDeliveryStatus.Answered,
        isOnCallPage: true,
        projectId,
      }),
    );
    expect(reportSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        userOnCallLogTimelineId: timelineId,
        status: UserNotificationStatus.Sent,
      }),
    );

    // 4. Duplicate callback after terminal outcome -> idempotent no-op
    casSpy.mockClear();
    mockCallLog.status = CallStatus.Busy;
    const dupRes: { statusCode: number; message: string } =
      await processSipVoiceGatewayStatusCallback({
        callLogIdRaw: callLogId.toString(),
        token: "secret-call-token-123",
        rawBody,
        signatureHeader: validSig,
        body,
      });
    expect(dupRes.statusCode).toBe(200);
    expect(casSpy).not.toHaveBeenCalled();
  });

  /*
   * A call's end is counted by the report whose write moved the log into
   * it (ProviderReportWrite, #13497): the same report the gateway sends
   * again counts nothing more, and neither does a copy whose write lost to
   * the other.
   */
  test("processSipVoiceGatewayStatusCallback counts a call's end once: not for a report sent again, nor for one whose write lost", async () => {
    const metricsSpy: SpyInstance<
      typeof NotificationDeliveryMetrics.recordDelivery
    > = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});
    jest
      .spyOn(NotificationConfig, "getGlobalChannelProviderConfig")
      .mockResolvedValue(null);

    const projCfg: ProjectCallSMSConfig = new ProjectCallSMSConfig();
    projCfg.providerSecrets = JSON.stringify({
      sharedSecret: "project-sip-secret",
    });
    jest
      .spyOn(ProjectCallSMSConfigService, "findBy")
      .mockResolvedValue([projCfg]);

    const body: JSONObject = { status: "answered", sipStatusCode: 200 };
    const rawBody: string = JSON.stringify(body);

    const report: (row: MessageLogRow) => Promise<void> = async (
      row: MessageLogRow,
    ): Promise<void> => {
      const res: { statusCode: number; message: string } =
        await processSipVoiceGatewayStatusCallback({
          callLogIdRaw: row.id.toString(),
          token: "secret-call-token-123",
          rawBody,
          signatureHeader: signSipVoiceGatewayPayload(
            rawBody,
            "project-sip-secret",
          ),
          body,
        });

      expect(res.statusCode).toBe(200);
    };

    const call: MessageLogRow = new MessageLogRow({
      status: CallStatus.Calling,
      statusMessage:
        "Call dispatched to SIP Voice Gateway; awaiting call outcome callback.",
      statusCallbackToken: "secret-call-token-123",
    });
    call.standIn(CallLogService);
    await report(call);
    await report(call);

    expect(call.columns.status).toBe(CallStatus.Success);
    expect(call.writes).toHaveLength(1);
    expect(metricsSpy).toHaveBeenCalledTimes(1);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.SipVoiceGateway,
        status: NotificationDeliveryStatus.Answered,
      }),
    );

    // Two copies at once: the other copy wrote between this read and this write.
    const raced: MessageLogRow = new MessageLogRow({
      status: CallStatus.Calling,
      statusMessage:
        "Call dispatched to SIP Voice Gateway; awaiting call outcome callback.",
      statusCallbackToken: "secret-call-token-123",
    });
    raced.standIn(CallLogService);
    raced.landFirst({
      status: CallStatus.Success,
      statusMessage: call.columns.statusMessage,
    });
    await report(raced);

    expect(metricsSpy).toHaveBeenCalledTimes(1);
  });
});
