import { mockRouter } from "Common/Tests/Server/API/Helpers";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import EmailLogService from "Common/Server/Services/EmailLogService";
import * as OnCallNotificationStatus from "Common/Server/Utils/OnCall/OnCallNotificationStatus";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import ServerSendingOutcomes, {
  ServerSendingOutcome,
} from "Common/Server/Utils/ServerSending/ServerSendingOutcomes";
import NotificationDeliveryMetrics, {
  NotificationDeliveryChannel,
  NotificationDeliveryProvider,
  NotificationDeliveryStatus,
  NotificationProviderConfig,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import EmailLog from "Common/Models/DatabaseModels/EmailLog";
import Includes from "Common/Types/BaseDatabase/Includes";
import Email from "Common/Types/Email";
import {
  EmailEventKind,
  EmailEventProvider,
} from "Common/Types/Email/EmailEvents";
import MailStatus from "Common/Types/Mail/MailStatus";
import ObjectID from "Common/Types/ObjectID";
import { getOnCallMethodPageRecipientCode } from "Common/Types/OnCallDutyPolicy/OnCallMethodDelivery";
import { ReadinessMethodType } from "Common/Types/OnCallDutyPolicy/OnCallReadiness";
import { readProviderDeliveryStatusMessage } from "Common/Types/OnCallDutyPolicy/OnCallSentLine";
import UserNotificationStatus from "Common/Types/UserNotification/UserNotificationStatus";
import { ServerDeliveryFailureKind } from "Common/Types/ServerSending/ServerDeliveryHealth";
import { ServerSendingChannel } from "Common/Types/ServerSending/ServerSendingStatus";
import {
  EmailEventSecrets,
  getEmailEventSecrets,
} from "../../FeatureSet/Notification/Config";
import EmailEventRecorder, {
  EmailEventRecordOutcome,
} from "../../FeatureSet/Notification/Services/EmailEvents/EmailEventRecorder";
import {
  SENDGRID_SIGNATURE_HEADER,
  SENDGRID_TIMESTAMP_HEADER,
} from "../../FeatureSet/Notification/Services/EmailEvents/EmailEventSignatures";
import {
  EMAIL_SENT_STATUS_MESSAGE,
  MAX_EMAIL_STATUS_MESSAGE_LENGTH,
  getSentWithoutImagesStatusMessage,
} from "../../FeatureSet/Notification/Utils/EmailStatusMessage";
import crypto from "crypto";

/*
 * POST /notification/email/events/<mail service> (#12950): WHAT THE
 * SERVER'S MAIL SERVICE SAYS LATER OF ITS EMAILS.
 *
 * A SendGrid bounce of an email the server sent marks its row in the
 * project's Email Log Bounced, with what the recipient's mail server
 * answered; it is counted once, as an email of the server's own settings
 * that was not delivered, with its SMTP reply code; and the address joins
 * the recipients the server's mail service refused (#9217). A post that
 * is not signed with SendGrid's key - unsigned, or signed by another - is
 * refused, and nothing is read or written. A delivery moves a row from
 * Success, a complaint from Delivered; a bounce SendGrid sends again is
 * handled once, and one of a row another event moved first changes
 * nothing.
 *
 * A bounce of an email sent for an on-call page is written onto the page's
 * notification its row names (#13086), as not delivered, with what the
 * recipient's mail server answered - once more when the mail service sends
 * it again after a write that failed, and counted once.
 *
 * The database is stood in for by the Email Log's service, Valkey by a
 * map, and the counts are watched where they are recorded.
 */

jest.mock("Common/Server/Utils/Express", () => {
  return {
    __esModule: true,
    default: {
      getRouter: () => {
        return mockRouter;
      },
    },
  };
});

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendEmptySuccessResponse: jest.fn(),
      sendErrorResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      error: jest.fn(),
      debug: jest.fn(),
      warn: jest.fn(),
      info: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
    EXTERNAL_FAULT: {},
  };
});

jest.mock("Common/Server/Middleware/WebhookRequestBody", () => {
  return {
    __esModule: true,
    default: {
      getReader: () => {
        return jest.fn();
      },
    },
  };
});

jest.mock("Common/Server/Services/EmailLogService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
      compareAndSetColumnsByIdWithoutHooks: jest.fn(),
    },
  };
});

jest.mock("../../FeatureSet/Notification/Config", () => {
  return {
    __esModule: true,
    getEmailEventSecrets: jest.fn(),
  };
});

// The route registers itself on the mocked router when it is loaded.
import "../../FeatureSet/Notification/API/EmailEvents";

type RouterFunction = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void | Promise<void>;

interface RegisteredRoute {
  method: string;
  uri: string;
  handlerFunction: RouterFunction;
}

const ROUTE: RegisteredRoute = (
  mockRouter.routes as unknown as Array<RegisteredRoute>
).find((route: RegisteredRoute): boolean => {
  return route.method === "POST" && route.uri === "/:provider";
}) as RegisteredRoute;

// A key pair, as crypto.generateKeyPairSync makes one.
interface KeyPair {
  publicKey: crypto.KeyObject;
  privateKey: crypto.KeyObject;
}

const SENDGRID_KEYS: KeyPair = crypto.generateKeyPairSync("ec", {
  namedCurve: "prime256v1",
});

const SECRETS: EmailEventSecrets = {
  sendgridVerificationKey: SENDGRID_KEYS.publicKey
    .export({ format: "der", type: "spki" })
    .toString("base64"),
  mailgunSigningKey: null,
  postmarkUsername: null,
  postmarkPassword: null,
  resendSigningSecret: null,
  amazonSesTopicArns: null,
};

const ROW_ID: ObjectID = new ObjectID("3a3a0000-0000-4000-8000-0000000000e1");
// The on-call page's notification an email was sent for (EmailLog.userOnCallLogTimelineId).
const TIMELINE_ID: ObjectID = new ObjectID(
  "3a3a0000-0000-4000-8000-0000000000e3",
);
const PROJECT_ID: ObjectID = new ObjectID(
  "3a3a0000-0000-4000-8000-0000000000e2",
);
const RECIPIENT: string = "gone@example.test";
const X_MESSAGE_ID: string = "14c5d75ce93dfd64b469";
const SENT_AT: Date = new Date("2026-12-05T09:59:00.000Z");
const BOUNCE_MESSAGE: string =
  "The recipient's mail server refused the email for good: 550 5.1.1 The email account that you tried to reach does not exist.";
// What a sent email's row says once SendGrid reported it delivered: no longer that delivery is not tracked.
const DELIVERED_MESSAGE: string =
  "Email sent successfully. SendGrid reported that the recipient's mail server accepted the email.";
const SPAM_REPORTED: string =
  "SendGrid reported that the recipient marked the email as spam.";
// What the page's notification is left with: a provider's report, as an SMS's carrier's is.
const PAGE_BOUNCE_MESSAGE: string =
  "Delivery status: Bounced. Provider error code: 5.1.1. Provider error: 550 5.1.1 The email account that you tried to reach does not exist.";

function sendGridEvent(
  event: string,
  extra: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    email: RECIPIENT,
    event: event,
    timestamp: Math.floor(Date.parse("2026-12-05T10:00:00.000Z") / 1000),
    sg_message_id: `${X_MESSAGE_ID}.filter0001.16648.5515E0B88.0`,
    ...extra,
  };
}

const BOUNCE: Record<string, unknown> = sendGridEvent("bounce", {
  type: "bounce",
  status: "5.1.1",
  reason: "550 5.1.1 The email account that you tried to reach does not exist.",
});

interface Answer {
  // What res.sendStatus answered, when it did.
  status: number | null;
  isEmptySuccess: boolean;
}

// What the route answered a post of these events, signed by `signWith` (or not at all).
async function post(data: {
  events: Array<Record<string, unknown>>;
  signWith: crypto.KeyObject | null;
  provider?: string | undefined;
}): Promise<Answer> {
  const rawBody: string = JSON.stringify(data.events);
  const timestamp: string = "1764928800";
  const headers: Record<string, string> = {};

  if (data.signWith) {
    headers[SENDGRID_TIMESTAMP_HEADER] = timestamp;
    headers[SENDGRID_SIGNATURE_HEADER] = crypto
      .sign(
        "sha256",
        Buffer.from(`${timestamp}${rawBody}`, "utf8"),
        data.signWith,
      )
      .toString("base64");
  }

  let status: number | null = null;

  const req: ExpressRequest = {
    params: { provider: data.provider || "sendgrid" },
    headers: headers,
    body: JSON.parse(rawBody),
    rawBody: rawBody,
  } as unknown as ExpressRequest;

  const res: ExpressResponse = {
    sendStatus: (code: number): void => {
      status = code;
    },
  } as unknown as ExpressResponse;

  const next: NextFunction = ((err?: unknown): void => {
    throw err;
  }) as NextFunction;

  const sendEmptySuccess: jest.Mock =
    Response.sendEmptySuccessResponse as jest.Mock;
  sendEmptySuccess.mockClear();

  await ROUTE.handlerFunction(req, res, next);

  return {
    status: status,
    isEmptySuccess: sendEmptySuccess.mock.calls.length === 1,
  };
}

// The row as the Email Log holds it, found by the X-Message-Id it was sent with.
function row(status: MailStatus, statusMessage?: string): EmailLog {
  const log: EmailLog = new EmailLog();
  log.id = ROW_ID;
  log.status = status;
  if (statusMessage !== undefined) {
    log.statusMessage = statusMessage;
  }
  log.projectId = PROJECT_ID;
  log.toEmail = new Email(RECIPIENT);
  log.createdAt = SENT_AT;
  if (rowTimelineId) {
    log.userOnCallLogTimelineId = rowTimelineId;
  }
  return log;
}

const readSecrets: jest.Mock = getEmailEventSecrets as unknown as jest.Mock;
const findRow: jest.Mock = EmailLogService.findOneBy as jest.Mock;
const writeRow: jest.Mock =
  EmailLogService.compareAndSetColumnsByIdWithoutHooks as jest.Mock;

let rowStatus: MailStatus | null;
let rowMessage: string | undefined;
let rowTimelineId: ObjectID | undefined;
let pageReports: SpyInstance<
  typeof OnCallNotificationStatus.recordProviderReport
>;
let outcomes: Array<ServerSendingOutcome>;
let deliveries: SpyInstance<typeof NotificationDeliveryMetrics.recordDelivery>;
let complaints: SpyInstance<typeof NotificationDeliveryMetrics.recordComplaint>;

beforeEach(() => {
  readSecrets.mockReset();
  readSecrets.mockImplementation((() => {
    return Promise.resolve(SECRETS);
  }) as never);

  // One row, written as Postgres would: a compare-and-set on its status.
  rowStatus = MailStatus.Success;
  rowMessage = EMAIL_SENT_STATUS_MESSAGE;
  rowTimelineId = undefined;
  findRow.mockReset();
  findRow.mockImplementation((() => {
    return Promise.resolve(rowStatus ? row(rowStatus, rowMessage) : null);
  }) as never);
  writeRow.mockReset();
  writeRow.mockImplementation(((input: {
    data: { status: MailStatus; statusMessage?: string };
    expectedData: { status: MailStatus };
  }) => {
    if (rowStatus !== input.expectedData.status) {
      return Promise.resolve(false);
    }

    rowStatus = input.data.status;
    rowMessage = input.data.statusMessage;
    return Promise.resolve(true);
  }) as never);

  outcomes = [];
  ServerSendingOutcomes.register(
    async (outcome: ServerSendingOutcome): Promise<void> => {
      outcomes.push(outcome);
    },
  );

  deliveries = jest
    .spyOn(NotificationDeliveryMetrics, "recordDelivery")
    .mockImplementation((): void => {});
  complaints = jest
    .spyOn(NotificationDeliveryMetrics, "recordComplaint")
    .mockImplementation((): void => {});

  // The page's notification, as OnCallNotificationStatus writes it: over Sent or Sending only.
  pageReports = jest
    .spyOn(OnCallNotificationStatus, "recordProviderReport")
    .mockResolvedValue(true);
});

afterEach(() => {
  ServerSendingOutcomes.register(null);
  jest.restoreAllMocks();
});

describe("a SendGrid bounce of an email the server sent", () => {
  test("marks its Email Log row Bounced, with what the recipient's mail server answered", async () => {
    const answer: Answer = await post({
      events: [BOUNCE],
      signWith: SENDGRID_KEYS.privateKey,
    });

    expect(answer).toEqual({ status: null, isEmptySuccess: true });

    // Found by the X-Message-Id the send was answered with.
    const query: { providerMessageId: Includes } = (
      findRow.mock.calls[0]![0] as { query: { providerMessageId: Includes } }
    ).query;
    expect(query.providerMessageId.values).toContain(X_MESSAGE_ID);

    expect(writeRow).toHaveBeenCalledTimes(1);
    expect(writeRow.mock.calls[0]![0]).toEqual({
      id: ROW_ID,
      data: { status: MailStatus.Bounced, statusMessage: BOUNCE_MESSAGE },
      expectedData: { status: MailStatus.Success },
    });
    expect(rowStatus).toBe(MailStatus.Bounced);

    // Read with the row: the page's notification it was sent for, if any (#13086).
    expect(
      (findRow.mock.calls[0]![0] as { select: Record<string, boolean> }).select[
        "userOnCallLogTimelineId"
      ],
    ).toBe(true);

    // Sent for no page: written onto none.
    expect(pageReports).not.toHaveBeenCalled();
  });

  test("is counted as an email of the server's settings not delivered, with its reply code", async () => {
    await post({ events: [BOUNCE], signWith: SENDGRID_KEYS.privateKey });

    expect(deliveries).toHaveBeenCalledTimes(1);
    expect(deliveries.mock.calls[0]![0]).toEqual({
      channel: NotificationDeliveryChannel.Email,
      provider: NotificationDeliveryProvider.SendGrid,
      providerConfig: NotificationProviderConfig.Global,
      isOnCallPage: false,
      status: NotificationDeliveryStatus.Undelivered,
      // The bounce came a minute after the row was written.
      timeToStatusInMs: 60000,
      reason: "smtp:550",
      projectId: PROJECT_ID.toString(),
    });
    expect(complaints).not.toHaveBeenCalled();
  });

  test("keeps the address with the recipients the server's mail service refused", async () => {
    await post({ events: [BOUNCE], signWith: SENDGRID_KEYS.privateKey });

    expect(outcomes).toEqual([
      {
        channel: ServerSendingChannel.Email,
        succeeded: false,
        reason: BOUNCE_MESSAGE,
        delivery: { kind: ServerDeliveryFailureKind.Recipient },
        recipient: RECIPIENT,
      },
    ]);
  });

  test("with an answer longer than its row holds, is cut to fit, not refused by the database", async () => {
    const long: string = `550 5.1.1 ${"The mailbox you wrote to is gone. ".repeat(30)}`;

    await post({
      events: [
        sendGridEvent("bounce", {
          type: "bounce",
          status: "5.1.1",
          reason: long,
        }),
      ],
      signWith: SENDGRID_KEYS.privateKey,
    });

    const written: string = (
      writeRow.mock.calls[0]![0] as { data: { statusMessage: string } }
    ).data.statusMessage;

    // Cut at the column's length, less a space it would end on.
    expect(written.length).toBeLessThanOrEqual(MAX_EMAIL_STATUS_MESSAGE_LENGTH);
    expect(written.length).toBeGreaterThan(MAX_EMAIL_STATUS_MESSAGE_LENGTH - 3);
    expect(
      written.startsWith(`${BOUNCE_MESSAGE.split(":")[0]}: 550 5.1.1`),
    ).toBe(true);
    expect(written.endsWith("…")).toBe(true);
    expect(rowStatus).toBe(MailStatus.Bounced);
  });

  test("of a row another event moved first, changes nothing and is not counted", async () => {
    rowStatus = MailStatus.Complained;

    await expect(
      EmailEventRecorder.record({
        provider: EmailEventProvider.SendGrid,
        kind: EmailEventKind.HardBounce,
        messageIds: [X_MESSAGE_ID],
        recipient: RECIPIENT,
        detail: "550 5.1.1 The email account does not exist.",
        code: "5.1.1",
        at: null,
      }),
    ).resolves.toBe(EmailEventRecordOutcome.Unchanged);

    expect(writeRow).not.toHaveBeenCalled();
    expect(deliveries).not.toHaveBeenCalled();
    expect(outcomes).toEqual([]);
  });

  test("moved by another post between the read and the write, is not counted twice", async () => {
    // Another post's write lands between this one's read and its write.
    writeRow.mockImplementation((() => {
      rowStatus = MailStatus.Bounced;
      return Promise.resolve(false);
    }) as never);

    await post({ events: [BOUNCE], signWith: SENDGRID_KEYS.privateKey });

    expect(deliveries).not.toHaveBeenCalled();
    expect(outcomes).toEqual([]);
  });
});

describe("a bounce of an email sent for an on-call page (#13086)", () => {
  beforeEach(() => {
    rowTimelineId = TIMELINE_ID;
  });

  test("is written onto the page's notification as not delivered, with what the recipient's mail server answered", async () => {
    const answer: Answer = await post({
      events: [BOUNCE],
      signWith: SENDGRID_KEYS.privateKey,
    });

    expect(answer).toEqual({ status: null, isEmptySuccess: true });
    expect(rowStatus).toBe(MailStatus.Bounced);
    expect(pageReports).toHaveBeenCalledTimes(1);
    expect(pageReports.mock.calls[0]![0]).toEqual({
      userOnCallLogTimelineId: TIMELINE_ID,
      status: UserNotificationStatus.Error,
      statusMessage: PAGE_BOUNCE_MESSAGE,
    });

    // Read back as a provider's report: what On-Call Readiness reads the code of.
    expect(readProviderDeliveryStatusMessage(PAGE_BOUNCE_MESSAGE)).toEqual({
      status: MailStatus.Bounced,
      errorCode: "5.1.1",
      providerError:
        "550 5.1.1 The email account that you tried to reach does not exist",
    });
  });

  test("is read by On-Call Readiness as the address's: what it counts the address no longer getting its pages by", () => {
    expect(
      getOnCallMethodPageRecipientCode({
        methodType: ReadinessMethodType.Email,
        page: {
          status: UserNotificationStatus.Error,
          statusMessage: PAGE_BOUNCE_MESSAGE,
        },
      }),
    ).toBe("550 5.1.1");

    // A bounce refused as spam is not the address's.
    expect(
      getOnCallMethodPageRecipientCode({
        methodType: ReadinessMethodType.Email,
        page: {
          status: UserNotificationStatus.Error,
          statusMessage: EmailEventRecorder.getPageBounceMessage({
            provider: EmailEventProvider.SendGrid,
            kind: EmailEventKind.HardBounce,
            messageIds: [X_MESSAGE_ID],
            recipient: RECIPIENT,
            detail: "550 5.7.1 Message rejected as spam.",
            code: "5.7.1",
            at: null,
          }),
        },
      }),
    ).toBeNull();
  });

  test("is counted as an on-call page's email not delivered, as its send was", async () => {
    await post({ events: [BOUNCE], signWith: SENDGRID_KEYS.privateKey });

    expect(deliveries).toHaveBeenCalledTimes(1);
    expect(deliveries.mock.calls[0]![0].isOnCallPage).toBe(true);
    expect(deliveries.mock.calls[0]![0].status).toBe(
      NotificationDeliveryStatus.Undelivered,
    );
  });

  test("written after it is counted and its address kept, so a write onto the page that fails loses neither", async () => {
    const order: Array<string> = [];
    deliveries.mockImplementation((): void => {
      order.push("counted");
    });
    pageReports.mockImplementation(async (): Promise<boolean> => {
      order.push(`written, with ${outcomes.length} address kept`);
      return true;
    });

    await post({ events: [BOUNCE], signWith: SENDGRID_KEYS.privateKey });

    expect(order).toEqual(["counted", "written, with 1 address kept"]);
  });

  test("a delivery or a complaint of it writes nothing onto the page, and a complaint is counted as an on-call page's", async () => {
    await post({
      events: [sendGridEvent("delivered")],
      signWith: SENDGRID_KEYS.privateKey,
    });
    await post({
      events: [sendGridEvent("spamreport")],
      signWith: SENDGRID_KEYS.privateKey,
    });

    expect(rowStatus).toBe(MailStatus.Complained);
    expect(pageReports).not.toHaveBeenCalled();
    expect(deliveries.mock.calls[0]![0].isOnCallPage).toBe(true);
    expect(complaints.mock.calls[0]![0].isOnCallPage).toBe(true);
  });

  test("of a row marked as spam - the email arrived - writes nothing onto the page", async () => {
    rowStatus = MailStatus.Complained;

    await post({ events: [BOUNCE], signWith: SENDGRID_KEYS.privateKey });

    expect(writeRow).not.toHaveBeenCalled();
    expect(pageReports).not.toHaveBeenCalled();
    expect(deliveries).not.toHaveBeenCalled();
  });

  test("of a row another bounce of its email moved first, is written onto the page - which changes nothing once it was - and not counted again", async () => {
    rowStatus = MailStatus.Bounced;
    rowMessage = BOUNCE_MESSAGE;
    // Written already: the notification says Error, so the report writes nothing.
    pageReports.mockResolvedValue(false);

    await expect(
      EmailEventRecorder.record({
        provider: EmailEventProvider.SendGrid,
        kind: EmailEventKind.HardBounce,
        messageIds: [X_MESSAGE_ID],
        recipient: RECIPIENT,
        detail:
          "550 5.1.1 The email account that you tried to reach does not exist.",
        code: "5.1.1",
        at: null,
      }),
    ).resolves.toBe(EmailEventRecordOutcome.Unchanged);

    expect(writeRow).not.toHaveBeenCalled();
    expect(pageReports).toHaveBeenCalledTimes(1);
    expect(deliveries).not.toHaveBeenCalled();
    expect(outcomes).toEqual([]);
  });

  test("a line too long for its column is cut so that it is still read back whole", () => {
    const long: string = `550 5.1.1 ${"The mailbox you wrote to is gone. ".repeat(30)}`;

    const line: string = EmailEventRecorder.getPageBounceMessage({
      provider: EmailEventProvider.SendGrid,
      kind: EmailEventKind.HardBounce,
      messageIds: [X_MESSAGE_ID],
      recipient: RECIPIENT,
      detail: long,
      code: "5.1.1",
      at: null,
    });

    expect(line.length).toBeLessThanOrEqual(MAX_EMAIL_STATUS_MESSAGE_LENGTH);
    expect(line.length).toBeGreaterThan(MAX_EMAIL_STATUS_MESSAGE_LENGTH - 3);
    expect(line.endsWith("….")).toBe(true);
    expect(readProviderDeliveryStatusMessage(line)?.errorCode).toBe("5.1.1");
    expect(
      readProviderDeliveryStatusMessage(line)?.providerError?.startsWith(
        "550 5.1.1 The mailbox you wrote to is gone.",
      ),
    ).toBe(true);
  });

  test("an answer on several lines is written on one, and one with no words or no code says what it has", () => {
    const bounce: {
      provider: EmailEventProvider;
      kind: EmailEventKind;
      messageIds: Array<string>;
      recipient: string;
      at: null;
    } = {
      provider: EmailEventProvider.Postmark,
      kind: EmailEventKind.HardBounce,
      messageIds: [X_MESSAGE_ID],
      recipient: RECIPIENT,
      at: null,
    };

    expect(
      EmailEventRecorder.getPageBounceMessage({
        ...bounce,
        detail:
          "550-5.1.1 The email account that you tried to reach does not exist.\r\n550 5.1.1 Please try double-checking the recipient's email address.",
        code: "5.1.1",
      }),
    ).toBe(
      "Delivery status: Bounced. Provider error code: 5.1.1. Provider error: 550-5.1.1 The email account that you tried to reach does not exist. 550 5.1.1 Please try double-checking the recipient's email address.",
    );
    expect(
      EmailEventRecorder.getPageBounceMessage({
        ...bounce,
        detail: "The server was unable to deliver your message.",
        code: null,
      }),
    ).toBe(
      "Delivery status: Bounced. Provider error: The server was unable to deliver your message.",
    );
    expect(
      EmailEventRecorder.getPageBounceMessage({
        ...bounce,
        detail: null,
        code: null,
      }),
    ).toBe("Delivery status: Bounced.");
  });
});

describe("a post that is not SendGrid's", () => {
  test("unsigned, is refused, and nothing is read or written", async () => {
    const answer: Answer = await post({ events: [BOUNCE], signWith: null });

    expect(answer).toEqual({ status: 401, isEmptySuccess: false });
    expect(findRow).not.toHaveBeenCalled();
    expect(writeRow).not.toHaveBeenCalled();
    expect(deliveries).not.toHaveBeenCalled();
    expect(outcomes).toEqual([]);
  });

  test("signed with another key, is refused, and nothing is read or written", async () => {
    const forger: KeyPair = crypto.generateKeyPairSync("ec", {
      namedCurve: "prime256v1",
    });

    const answer: Answer = await post({
      events: [BOUNCE],
      signWith: forger.privateKey,
    });

    expect(answer).toEqual({ status: 401, isEmptySuccess: false });
    expect(findRow).not.toHaveBeenCalled();
    expect(writeRow).not.toHaveBeenCalled();
    expect(deliveries).not.toHaveBeenCalled();
    expect(outcomes).toEqual([]);
  });

  test("with no verification key saved, every post is refused", async () => {
    readSecrets.mockImplementation((() => {
      return Promise.resolve({ ...SECRETS, sendgridVerificationKey: null });
    }) as never);

    const answer: Answer = await post({
      events: [BOUNCE],
      signWith: SENDGRID_KEYS.privateKey,
    });

    expect(answer).toEqual({ status: 403, isEmptySuccess: false });
    expect(findRow).not.toHaveBeenCalled();
  });

  test("to a mail service the server reads no events of: not found", async () => {
    const answer: Answer = await post({
      events: [BOUNCE],
      signWith: SENDGRID_KEYS.privateKey,
      provider: "smtp",
    });

    expect(answer).toEqual({ status: 404, isEmptySuccess: false });
    expect(readSecrets).not.toHaveBeenCalled();
  });
});

describe("deliveries and complaints", () => {
  test("a delivery moves a row from Success to Delivered, and takes the address off the refusals", async () => {
    await post({
      events: [sendGridEvent("delivered")],
      signWith: SENDGRID_KEYS.privateKey,
    });

    // Its message no longer says delivery is not tracked: it says what SendGrid reported.
    expect(writeRow.mock.calls[0]![0]).toEqual({
      id: ROW_ID,
      data: { status: MailStatus.Delivered, statusMessage: DELIVERED_MESSAGE },
      expectedData: { status: MailStatus.Success },
    });
    expect(deliveries.mock.calls[0]![0].status).toBe(
      NotificationDeliveryStatus.Delivered,
    );
    expect(deliveries.mock.calls[0]![0].reason).toBeNull();
    expect(outcomes).toEqual([
      {
        channel: ServerSendingChannel.Email,
        succeeded: true,
        delivery: {},
        recipient: RECIPIENT,
      },
    ]);
  });

  test("a complaint moves a delivered row to Marked as Spam, and is counted as a complaint only", async () => {
    rowStatus = MailStatus.Delivered;
    rowMessage = DELIVERED_MESSAGE;

    await post({
      events: [sendGridEvent("spamreport")],
      signWith: SENDGRID_KEYS.privateKey,
    });

    expect(writeRow.mock.calls[0]![0]).toEqual({
      id: ROW_ID,
      data: {
        status: MailStatus.Complained,
        statusMessage: `${DELIVERED_MESSAGE} ${SPAM_REPORTED}`,
      },
      expectedData: { status: MailStatus.Delivered },
    });
    expect(complaints).toHaveBeenCalledTimes(1);
    expect(complaints.mock.calls[0]![0]).toEqual({
      channel: NotificationDeliveryChannel.Email,
      providerConfig: NotificationProviderConfig.Global,
      isOnCallPage: false,
      projectId: PROJECT_ID.toString(),
    });
    expect(deliveries).not.toHaveBeenCalled();
    expect(outcomes).toEqual([]);
  });

  test("a complaint posted with its email's delivery moves the row on from where the delivery left it", async () => {
    // The delivery's write lands between the complaint's read and its write.
    writeRow.mockImplementationOnce((() => {
      rowStatus = MailStatus.Delivered;
      rowMessage = DELIVERED_MESSAGE;
      return Promise.resolve(false);
    }) as never);

    await post({
      events: [sendGridEvent("spamreport")],
      signWith: SENDGRID_KEYS.privateKey,
    });

    expect(writeRow).toHaveBeenCalledTimes(2);
    expect(writeRow.mock.calls[1]![0]).toEqual({
      id: ROW_ID,
      data: {
        status: MailStatus.Complained,
        statusMessage: `${DELIVERED_MESSAGE} ${SPAM_REPORTED}`,
      },
      expectedData: { status: MailStatus.Delivered },
    });
    expect(rowStatus).toBe(MailStatus.Complained);
    expect(complaints).toHaveBeenCalledTimes(1);
  });

  test("a delivery of an email sent without its images keeps why, and drops only that delivery is not tracked", () => {
    const refusal: string = "The images were too large.";

    expect(
      EmailEventRecorder.getStatusMessage(
        {
          provider: EmailEventProvider.SendGrid,
          kind: EmailEventKind.Delivered,
          messageIds: [X_MESSAGE_ID],
          recipient: RECIPIENT,
          detail: null,
          code: null,
          at: null,
        },
        getSentWithoutImagesStatusMessage(refusal),
      ),
    ).toBe(
      `Email sent successfully without its images, which the mail service refused: ${refusal} SendGrid reported that the recipient's mail server accepted the email.`,
    );
  });

  test("a bounce of an email with no row - one of the server's own - is counted, and its address kept", async () => {
    rowStatus = null;

    await post({ events: [BOUNCE], signWith: SENDGRID_KEYS.privateKey });

    expect(writeRow).not.toHaveBeenCalled();
    expect(deliveries).toHaveBeenCalledTimes(1);
    expect(deliveries.mock.calls[0]![0].projectId).toBeUndefined();
    expect(
      outcomes.map((outcome: ServerSendingOutcome): string | undefined => {
        return outcome.recipient;
      }),
    ).toEqual([RECIPIENT]);
  });
});

describe("sent again", () => {
  let kept: Map<string, string>;

  beforeEach(() => {
    // Valkey, as SET NX EX and DEL use it.
    kept = new Map<string, string>();

    const valkey: ClientType = {
      set: async (key: string, value: string): Promise<string | null> => {
        if (kept.has(key)) {
          return null;
        }

        kept.set(key, value);
        return "OK";
      },
      del: async (key: string): Promise<number> => {
        return kept.delete(key) ? 1 : 0;
      },
    } as unknown as ClientType;

    jest.spyOn(Redis, "getClient").mockReturnValue(valkey);
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  });

  test("a bounce SendGrid posts twice is counted once, and kept by a key that names no one", async () => {
    // Its row read as it was, as a second post can find it before the first writes.
    writeRow.mockImplementation((() => {
      return Promise.resolve(true);
    }) as never);
    findRow.mockImplementation((() => {
      return Promise.resolve(row(MailStatus.Success));
    }) as never);

    await post({ events: [BOUNCE], signWith: SENDGRID_KEYS.privateKey });
    const again: Answer = await post({
      events: [BOUNCE],
      signWith: SENDGRID_KEYS.privateKey,
    });

    expect(again).toEqual({ status: null, isEmptySuccess: true });
    expect(writeRow).toHaveBeenCalledTimes(1);
    expect(deliveries).toHaveBeenCalledTimes(1);
    expect(outcomes).toHaveLength(1);

    const keys: Array<string> = Array.from(kept.keys());
    expect(keys).toHaveLength(1);
    expect(keys[0]).toMatch(/^email-event-seen:[0-9a-f]{64}$/);
  });

  test("a post the database failed for is asked for again, and handled when it comes", async () => {
    findRow.mockImplementationOnce((() => {
      return Promise.reject(new Error("connection terminated"));
    }) as never);

    const first: Answer = await post({
      events: [BOUNCE],
      signWith: SENDGRID_KEYS.privateKey,
    });

    expect(first).toEqual({ status: 503, isEmptySuccess: false });
    expect(kept.size).toBe(0);

    const second: Answer = await post({
      events: [BOUNCE],
      signWith: SENDGRID_KEYS.privateKey,
    });

    expect(second).toEqual({ status: null, isEmptySuccess: true });
    expect(rowStatus).toBe(MailStatus.Bounced);
    expect(deliveries).toHaveBeenCalledTimes(1);
  });

  test("a bounce whose write onto its page failed is asked for again, written onto the page then, and counted once (#13086)", async () => {
    rowTimelineId = TIMELINE_ID;
    pageReports.mockRejectedValueOnce(new Error("connection terminated"));

    const first: Answer = await post({
      events: [BOUNCE],
      signWith: SENDGRID_KEYS.privateKey,
    });

    // The row moved, and the bounce was counted, before the page's write failed.
    expect(first).toEqual({ status: 503, isEmptySuccess: false });
    expect(kept.size).toBe(0);
    expect(rowStatus).toBe(MailStatus.Bounced);

    const second: Answer = await post({
      events: [BOUNCE],
      signWith: SENDGRID_KEYS.privateKey,
    });

    expect(second).toEqual({ status: null, isEmptySuccess: true });
    expect(writeRow).toHaveBeenCalledTimes(1);
    expect(pageReports).toHaveBeenCalledTimes(2);
    expect(pageReports.mock.calls[1]![0]).toEqual({
      userOnCallLogTimelineId: TIMELINE_ID,
      status: UserNotificationStatus.Error,
      statusMessage: PAGE_BOUNCE_MESSAGE,
    });
    expect(deliveries).toHaveBeenCalledTimes(1);
    expect(outcomes).toHaveLength(1);
  });
});
