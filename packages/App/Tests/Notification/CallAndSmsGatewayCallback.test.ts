import crypto from "crypto";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import gatewayRouter, {
  mapGatewayCallStatus,
  mapGatewaySmsStatus,
  verifyGatewayCallbackSignature,
} from "../../FeatureSet/Notification/API/CallAndSmsGateway";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";
import CallLog from "Common/Models/DatabaseModels/CallLog";
import ProjectCallSMSConfig from "Common/Models/DatabaseModels/ProjectCallSMSConfig";
import SmsLogService from "Common/Server/Services/SmsLogService";
import CallLogService from "Common/Server/Services/CallLogService";
import ProjectCallSMSConfigService from "Common/Server/Services/ProjectCallSMSConfigService";
import * as OnCallNotificationStatus from "Common/Server/Utils/OnCall/OnCallNotificationStatus";
import NotificationDeliveryMetrics, {
  NotificationDeliveryProvider,
  NotificationDeliveryStatus,
  NotificationProviderConfig,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import CallStatus from "Common/Types/Call/CallStatus";
import SmsStatus from "Common/Types/SmsStatus";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import ObjectID from "Common/Types/ObjectID";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import MessageLogRow from "./Fixtures/MessageLogRow";

jest.mock("../../FeatureSet/Notification/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../FeatureSet/Notification/Config",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    getCallAndSmsGateway: jest.fn(),
    getGlobalChannelProviderConfig: jest.fn(),
  };
});

import {
  getCallAndSmsGateway,
  getGlobalChannelProviderConfig,
} from "../../FeatureSet/Notification/Config";

const SECRET: string =
  "gateway-callback-secret-64-chars-1234567890abcdef1234567890";
const PROJECT_SECRET: string =
  "project-gateway-secret-64-chars-abcdef1234567890abcdef12345";
const LOG_ID: ObjectID = new ObjectID("88000000-0000-4000-8000-000000000001");
const PROJECT_ID: ObjectID = new ObjectID(
  "88000000-0000-4000-8000-000000000002",
);
const TIMELINE_ID: ObjectID = new ObjectID(
  "88000000-0000-4000-8000-000000000003",
);
const TOKEN: string = "valid-callback-token-xyz";

function signBody(body: string, secret: string): string {
  return `sha256=${crypto.createHmac("sha256", secret).update(body, "utf8").digest("hex")}`;
}

type RouteHandler = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: (err?: unknown) => void,
) => Promise<unknown>;

function getStatusCallbackHandler(): RouteHandler {
  const stack: Array<{
    route?: {
      path?: string;
      stack: Array<{ handle: RouteHandler }>;
    };
  }> = (gatewayRouter as unknown as { stack: Array<unknown> }).stack as Array<{
    route?: {
      path?: string;
      stack: Array<{ handle: RouteHandler }>;
    };
  }>;

  const layer:
    | { route?: { path?: string; stack: Array<{ handle: RouteHandler }> } }
    | undefined = stack.find((entry: { route?: { path?: string } }) => {
    return entry.route?.path === "/status-callback/:channel/:logId/:token";
  });

  if (!layer?.route?.stack[0]?.handle) {
    throw new Error("Status callback handler not found on gateway router.");
  }

  return layer.route.stack[0].handle;
}

async function invokeCallback(options: {
  channel: string;
  logId: string;
  token: string;
  body: Record<string, unknown>;
  secret?: string | undefined;
  overrideSignature?: string | undefined;
  // The callback address's query: whose gateway the message went out on.
  query?: Record<string, unknown> | undefined;
}): Promise<{ statusCode: number; bodyText: string }> {
  const rawBody: string = JSON.stringify(options.body);
  const signature: string | undefined =
    options.overrideSignature !== undefined
      ? options.overrideSignature
      : options.secret
        ? signBody(rawBody, options.secret)
        : undefined;

  let statusCode: number = 200;
  let bodyText: string = "";

  const req: ExpressRequest = {
    params: {
      channel: options.channel,
      logId: options.logId,
      token: options.token,
    },
    headers: signature ? { "x-oneuptime-signature": signature } : {},
    query: options.query || {},
    body: options.body,
    rawBody,
  } as unknown as ExpressRequest;

  const res: ExpressResponse = {
    status: (code: number): ExpressResponse => {
      statusCode = code;
      return res;
    },
    send: (text: string): ExpressResponse => {
      bodyText = String(text);
      return res;
    },
  } as unknown as ExpressResponse;

  const handler: RouteHandler = getStatusCallbackHandler();
  await handler(req, res, (err?: unknown) => {
    if (err) {
      throw err;
    }
  });

  return { statusCode, bodyText };
}

describe("CallAndSmsGateway status callback verification and mapping", () => {
  test("verifyGatewayCallbackSignature validates exact HMAC-SHA256 and rejects tampered/missing signatures", () => {
    const body: string = '{"status":"delivered"}';
    const validSig: string = signBody(body, SECRET);

    expect(
      verifyGatewayCallbackSignature({
        rawBody: body,
        signatureHeader: validSig,
        candidateSecrets: [SECRET],
      }),
    ).toBe(true);

    expect(
      verifyGatewayCallbackSignature({
        rawBody: '{"status":"failed"}',
        signatureHeader: validSig,
        candidateSecrets: [SECRET],
      }),
    ).toBe(false);

    expect(
      verifyGatewayCallbackSignature({
        rawBody: body,
        signatureHeader: validSig.replace("sha256=", ""),
        candidateSecrets: [SECRET],
      }),
    ).toBe(false);

    expect(
      verifyGatewayCallbackSignature({
        rawBody: body,
        signatureHeader: undefined,
        candidateSecrets: [SECRET],
      }),
    ).toBe(false);
  });

  test("mapGatewaySmsStatus and mapGatewayCallStatus map expected carrier outcomes", () => {
    expect(mapGatewaySmsStatus("delivered")).toBe(SmsStatus.Delivered);
    expect(mapGatewaySmsStatus("undelivered")).toBe(SmsStatus.Undelivered);
    expect(mapGatewaySmsStatus("expired")).toBe(SmsStatus.Undelivered);
    expect(mapGatewaySmsStatus("failed")).toBe(SmsStatus.Failed);
    expect(mapGatewaySmsStatus("queued")).toBe(SmsStatus.Sent);
    expect(mapGatewaySmsStatus("unknown")).toBeNull();

    expect(mapGatewayCallStatus("answered")?.callStatus).toBe(
      CallStatus.Success,
    );
    expect(mapGatewayCallStatus("no-answer")?.callStatus).toBe(
      CallStatus.MissedCall,
    );
    expect(mapGatewayCallStatus("busy")?.callStatus).toBe(CallStatus.Busy);
    expect(mapGatewayCallStatus("voicemail")?.callStatus).toBe(
      CallStatus.Voicemail,
    );
    expect(mapGatewayCallStatus("failed")?.callStatus).toBe(CallStatus.Error);
    expect(mapGatewayCallStatus("ringing")).toBeNull();
  });
});

describe("POST /call-and-sms-gateway/status-callback/:channel/:logId/:token", () => {
  let smsCasSpy: jest.SpyInstance;
  let callCasSpy: jest.SpyInstance;
  let timelineReportSpy: jest.SpyInstance;
  let metricsSpy: jest.SpyInstance;

  beforeEach(() => {
    (getCallAndSmsGateway as unknown as jest.Mock).mockResolvedValue({
      url: "https://gw.internal.example.com/hook",
      secret: SECRET,
    });
    (getGlobalChannelProviderConfig as unknown as jest.Mock).mockResolvedValue(
      null,
    );

    jest.spyOn(ProjectCallSMSConfigService, "findBy").mockResolvedValue([]);

    smsCasSpy = jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    callCasSpy = jest
      .spyOn(CallLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);
    timelineReportSpy = jest
      .spyOn(OnCallNotificationStatus, "recordProviderReport")
      .mockResolvedValue(true);
    metricsSpy = jest
      .spyOn(NotificationDeliveryMetrics, "recordDelivery")
      .mockImplementation(() => {});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("valid SMS callback updates SmsLog, timeline, and delivery metrics", async () => {
    const smsLog: SmsLog = new SmsLog();
    smsLog._id = LOG_ID.toString();
    smsLog.projectId = PROJECT_ID;
    smsLog.status = SmsStatus.Sent;
    smsLog.statusCallbackToken = TOKEN;
    smsLog.userOnCallLogTimelineId = TIMELINE_ID;
    smsLog.createdAt = new Date();

    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue(smsLog);

    const res: { statusCode: number; bodyText: string } = await invokeCallback({
      channel: "sms",
      logId: LOG_ID.toString(),
      token: TOKEN,
      body: {
        status: "delivered",
        statusMessage: "Carrier confirmed delivery",
      },
      secret: SECRET,
    });

    expect(res.statusCode).toBe(200);
    expect(smsCasSpy).toHaveBeenCalledWith({
      id: LOG_ID,
      data: {
        status: SmsStatus.Delivered,
        statusMessage: "Carrier confirmed delivery",
      },
      expectedData: {
        status: SmsStatus.Sent,
      },
    });
    expect(timelineReportSpy).toHaveBeenCalledWith({
      userOnCallLogTimelineId: TIMELINE_ID,
      status: UserNotificationStatus.Sent,
      statusMessage: "Carrier confirmed delivery",
    });
    expect(metricsSpy).toHaveBeenCalledTimes(1);
    // The installation's own gateway: its callback's address names no project.
    expect(metricsSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.SmsAndCallGateway,
        providerConfig: NotificationProviderConfig.Global,
      }),
    );
  });

  test("valid Call callback updates CallLog with errorCode and reports NotAnswered on busy", async () => {
    const callLog: CallLog = new CallLog();
    callLog._id = LOG_ID.toString();
    callLog.projectId = PROJECT_ID;
    callLog.status = CallStatus.Calling;
    callLog.statusCallbackToken = TOKEN;
    callLog.userOnCallLogTimelineId = TIMELINE_ID;
    callLog.createdAt = new Date();

    jest.spyOn(CallLogService, "findOneById").mockResolvedValue(callLog);

    const res: { statusCode: number; bodyText: string } = await invokeCallback({
      channel: "call",
      logId: LOG_ID.toString(),
      token: TOKEN,
      body: {
        status: "busy",
        statusMessage: "Line busy (SIP 486)",
        errorCode: "486",
      },
      secret: SECRET,
      query: { providerConfig: "project" },
    });

    expect(res.statusCode).toBe(200);
    // A project's own gateway placed it, as its callback's address says.
    expect(metricsSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.SmsAndCallGateway,
        providerConfig: NotificationProviderConfig.Project,
        status: NotificationDeliveryStatus.NotAnswered,
      }),
    );
    expect(callCasSpy).toHaveBeenCalledWith({
      id: LOG_ID,
      data: {
        status: CallStatus.Busy,
        statusMessage: "Line busy (SIP 486)",
        errorCode: "486",
      },
      // Held to the message read too: of two reports at once, one writes (#13497).
      expectedData: {
        status: CallStatus.Calling,
        statusMessage: null,
      },
    });
    expect(timelineReportSpy).toHaveBeenCalledWith({
      userOnCallLogTimelineId: TIMELINE_ID,
      status: UserNotificationStatus.NotAnswered,
      statusMessage: "Line busy (SIP 486)",
    });
  });

  test("accepts project-scoped Gateway secret when global Gateway is unset", async () => {
    (getCallAndSmsGateway as unknown as jest.Mock).mockResolvedValue(null);

    const projectConfig: ProjectCallSMSConfig = new ProjectCallSMSConfig();
    projectConfig.providerSecrets = JSON.stringify({ secret: PROJECT_SECRET });
    jest
      .spyOn(ProjectCallSMSConfigService, "findBy")
      .mockResolvedValue([projectConfig]);

    const smsLog: SmsLog = new SmsLog();
    smsLog._id = LOG_ID.toString();
    smsLog.projectId = PROJECT_ID;
    smsLog.status = SmsStatus.Sent;
    smsLog.statusCallbackToken = TOKEN;
    smsLog.createdAt = new Date();

    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue(smsLog);

    const res: { statusCode: number; bodyText: string } = await invokeCallback({
      channel: "sms",
      logId: LOG_ID.toString(),
      token: TOKEN,
      body: { status: "failed", errorCode: "500" },
      secret: PROJECT_SECRET,
      query: { providerConfig: "project" },
    });

    expect(res.statusCode).toBe(200);
    expect(smsCasSpy).toHaveBeenCalledTimes(1);
    // Its failure is the project's to look into, not the installation's.
    expect(metricsSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.SmsAndCallGateway,
        providerConfig: NotificationProviderConfig.Project,
        status: NotificationDeliveryStatus.Failed,
      }),
    );
  });

  /*
   * A final status is counted for the project its log names, which
   * OneUptime Health > Delivery counts the projects a failure affects by
   * (#13447).
   */
  test("counts an SMS's and a call's final status for the project of the log it read", async () => {
    const smsLog: SmsLog = new SmsLog();
    smsLog._id = LOG_ID.toString();
    smsLog.projectId = PROJECT_ID;
    smsLog.status = SmsStatus.Sent;
    smsLog.statusCallbackToken = TOKEN;
    smsLog.createdAt = new Date();

    const callLog: CallLog = new CallLog();
    callLog._id = LOG_ID.toString();
    callLog.projectId = PROJECT_ID;
    callLog.status = CallStatus.Calling;
    callLog.statusCallbackToken = TOKEN;
    callLog.createdAt = new Date();

    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue(smsLog);
    jest.spyOn(CallLogService, "findOneById").mockResolvedValue(callLog);

    await invokeCallback({
      channel: "sms",
      logId: LOG_ID.toString(),
      token: TOKEN,
      body: { status: "undelivered" },
      secret: SECRET,
    });
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.SmsAndCallGateway,
        status: NotificationDeliveryStatus.Undelivered,
        projectId: PROJECT_ID,
      }),
    );

    await invokeCallback({
      channel: "call",
      logId: LOG_ID.toString(),
      token: TOKEN,
      body: { status: "failed" },
      secret: SECRET,
    });
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.SmsAndCallGateway,
        status: NotificationDeliveryStatus.Failed,
        projectId: PROJECT_ID,
      }),
    );
    expect(metricsSpy).toHaveBeenCalledTimes(2);
  });

  test("rejects wrong token with 403 and performs no updates", async () => {
    const smsLog: SmsLog = new SmsLog();
    smsLog._id = LOG_ID.toString();
    smsLog.projectId = PROJECT_ID;
    smsLog.status = SmsStatus.Sent;
    smsLog.statusCallbackToken = TOKEN;

    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue(smsLog);

    const res: { statusCode: number; bodyText: string } = await invokeCallback({
      channel: "sms",
      logId: LOG_ID.toString(),
      token: "wrong-token",
      body: { status: "delivered" },
      secret: SECRET,
    });

    expect(res.statusCode).toBe(403);
    expect(smsCasSpy).not.toHaveBeenCalled();
  });

  test("rejects invalid HMAC signature with 403 and performs no updates", async () => {
    const smsLog: SmsLog = new SmsLog();
    smsLog._id = LOG_ID.toString();
    smsLog.projectId = PROJECT_ID;
    smsLog.status = SmsStatus.Sent;
    smsLog.statusCallbackToken = TOKEN;

    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue(smsLog);

    const res: { statusCode: number; bodyText: string } = await invokeCallback({
      channel: "sms",
      logId: LOG_ID.toString(),
      token: TOKEN,
      body: { status: "delivered" },
      secret: "wrong-secret",
    });

    expect(res.statusCode).toBe(403);
    expect(smsCasSpy).not.toHaveBeenCalled();
  });

  test("ignores stale non-final SMS status after Delivered", async () => {
    const smsLog: SmsLog = new SmsLog();
    smsLog._id = LOG_ID.toString();
    smsLog.projectId = PROJECT_ID;
    smsLog.status = SmsStatus.Delivered;
    smsLog.statusCallbackToken = TOKEN;

    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue(smsLog);

    const res: { statusCode: number; bodyText: string } = await invokeCallback({
      channel: "sms",
      logId: LOG_ID.toString(),
      token: TOKEN,
      body: { status: "queued" },
      secret: SECRET,
    });

    expect(res.statusCode).toBe(200);
    expect(smsCasSpy).not.toHaveBeenCalled();
  });

  test("returns 400 for invalid channel", async () => {
    const res: { statusCode: number; bodyText: string } = await invokeCallback({
      channel: "email",
      logId: LOG_ID.toString(),
      token: TOKEN,
      body: { status: "delivered" },
      secret: SECRET,
    });

    expect(res.statusCode).toBe(400);
  });

  /*
   * A final status is counted by the report whose write moved the log into
   * it (ProviderReportWrite, #13497): the same report the gateway sends
   * again counts nothing more, and neither does a copy whose write lost to
   * the other.
   */
  test("counts each final status once: not for a report sent again, nor for one whose write lost", async () => {
    const report: (
      channel: string,
      row: MessageLogRow,
      status: string,
    ) => Promise<void> = async (
      channel: string,
      row: MessageLogRow,
      status: string,
    ): Promise<void> => {
      const res: { statusCode: number; bodyText: string } =
        await invokeCallback({
          channel: channel,
          logId: row.id.toString(),
          token: TOKEN,
          body: { status: status },
          secret: SECRET,
        });

      expect(res.statusCode).toBe(200);
    };

    // An SMS delivered, and the gateway saying so twice.
    const sms: MessageLogRow = new MessageLogRow({
      projectId: PROJECT_ID,
      status: SmsStatus.Sent,
      statusCallbackToken: TOKEN,
    });
    sms.standIn(SmsLogService);
    await report("sms", sms, "delivered");
    await report("sms", sms, "delivered");

    expect(sms.columns.status).toBe(SmsStatus.Delivered);
    expect(metricsSpy).toHaveBeenCalledTimes(1);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.SmsAndCallGateway,
        status: NotificationDeliveryStatus.Delivered,
      }),
    );

    // Two copies at once: the other copy wrote between this read and this write.
    const raced: MessageLogRow = new MessageLogRow({
      projectId: PROJECT_ID,
      status: SmsStatus.Sent,
      statusCallbackToken: TOKEN,
    });
    raced.standIn(SmsLogService);
    raced.landFirst({ status: SmsStatus.Delivered });
    await report("sms", raced, "delivered");

    expect(metricsSpy).toHaveBeenCalledTimes(1);

    // A call answered - its log said Success as it was placed - reported twice.
    const call: MessageLogRow = new MessageLogRow({
      projectId: PROJECT_ID,
      status: CallStatus.Success,
      statusMessage: "Sent to the SMS and call gateway (HTTP 202).",
      statusCallbackToken: TOKEN,
    });
    call.standIn(CallLogService);
    await report("call", call, "completed");
    await report("call", call, "completed");

    expect(call.writes).toHaveLength(1);
    expect(metricsSpy).toHaveBeenCalledTimes(2);
    expect(metricsSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        provider: NotificationDeliveryProvider.SmsAndCallGateway,
        status: NotificationDeliveryStatus.Answered,
      }),
    );

    const racedCall: MessageLogRow = new MessageLogRow({
      projectId: PROJECT_ID,
      status: CallStatus.Success,
      statusMessage: "Sent to the SMS and call gateway (HTTP 202).",
      statusCallbackToken: TOKEN,
    });
    racedCall.standIn(CallLogService);
    racedCall.landFirst({
      status: CallStatus.Success,
      statusMessage: "Gateway reported call status: Success.",
    });
    await report("call", racedCall, "completed");

    expect(metricsSpy).toHaveBeenCalledTimes(2);
  });
});
