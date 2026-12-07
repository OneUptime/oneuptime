import SmsLog from "../../../../Models/DatabaseModels/SmsLog";
import UserOnCallLogTimeline from "../../../../Models/DatabaseModels/UserOnCallLogTimeline";
import SmsLogService from "../../../../Server/Services/SmsLogService";
import UserOnCallLogTimelineService from "../../../../Server/Services/UserOnCallLogTimelineService";
import FindBy from "../../../../Server/Types/Database/FindBy";
import logger from "../../../../Server/Utils/Logger";
import OnCallMethodDeliveries from "../../../../Server/Utils/OnCall/OnCallMethodDeliveries";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../../../Types/Database/LimitMax";
import ObjectID from "../../../../Types/ObjectID";
import { OnCallMethodUndelivered } from "../../../../Types/OnCallDutyPolicy/OnCallMethodDelivery";
import {
  ReadinessMethod,
  ReadinessMethodType,
} from "../../../../Types/OnCallDutyPolicy/OnCallReadiness";
import { getProviderDeliveryStatusMessage } from "../../../../Types/OnCallDutyPolicy/OnCallSentLine";
import UserNotificationStatus from "../../../../Types/UserNotification/UserNotificationStatus";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";

jest.mock("../../../../Server/Utils/Logger");

/*
 * READING WHICH OF A PROJECT'S METHODS NO LONGER GET THEIR PAGES (#12946).
 *
 * Readiness reads it for every responder of a project at once: one read
 * per channel judged, over every method of it, and one read of SMS logs,
 * only for methods whose last pages all failed as they were sent - the
 * code Twilio refused a send with is kept on its log alone. Bounded, and
 * never in the way: a read that fails leaves every method usable.
 *
 * An email address is read so too (#13086): a bounce the server's own mail
 * service reported is written onto the notification of the email's page,
 * which names the address in its own column.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();

interface StoredNotification {
  id: ObjectID;
  methodType: ReadinessMethodType;
  methodId: ObjectID;
  status: UserNotificationStatus;
  statusMessage?: string | undefined;
  // Minutes ago it was written.
  minutesAgo: number;
}

let notifications: Array<StoredNotification> = [];
let smsLogs: Array<{
  notificationId: ObjectID;
  errorCode?: string | undefined;
  minutesAgo: number;
}> = [];

let notificationFindBy: SpyInstance;
let smsLogFindBy: SpyInstance;

function method(
  methodType: ReadinessMethodType,
  more: Partial<ReadinessMethod> = {},
): ReadinessMethod {
  return {
    methodId: ObjectID.generate(),
    methodType: methodType,
    maskedIdentifier: "+1 •••• 4821",
    isVerified: true,
    ...more,
  };
}

function undelivered(code: string): Partial<StoredNotification> {
  return {
    status: UserNotificationStatus.Error,
    statusMessage: getProviderDeliveryStatusMessage({
      status: "Undelivered",
      messageId: "SM0123",
      errorCode: code,
    }),
  };
}

// What a bounce the mail service reported writes on an email's notification (EmailEventRecorder).
function bounced(
  code: string | undefined,
  answer: string | undefined,
): Partial<StoredNotification> {
  return {
    status: UserNotificationStatus.Error,
    statusMessage: getProviderDeliveryStatusMessage({
      status: "Bounced",
      errorCode: code,
      providerError: answer,
    }),
  };
}

const MAILBOX_GONE: Partial<StoredNotification> = bounced(
  "5.1.1",
  "550 5.1.1 The email account that you tried to reach does not exist",
);

const DELIVERED: Partial<StoredNotification> = {
  status: UserNotificationStatus.Sent,
  statusMessage: getProviderDeliveryStatusMessage({
    status: "Delivered",
    messageId: "SM0124",
  }),
};

// A page sent to the method, minutes ago.
function page(
  to: ReadinessMethod,
  minutesAgo: number,
  what: Partial<StoredNotification>,
): ObjectID {
  const id: ObjectID = ObjectID.generate();

  notifications.push({
    id: id,
    methodType: to.methodType as ReadinessMethodType,
    methodId: to.methodId,
    status: UserNotificationStatus.Sent,
    minutesAgo: minutesAgo,
    ...what,
  });

  return id;
}

function columnOf(methodType: ReadinessMethodType): string {
  if (methodType === ReadinessMethodType.Email) {
    return "userEmailId";
  }

  return methodType === ReadinessMethodType.SMS
    ? "userSmsId"
    : "userWhatsAppId";
}

/*
 * The values a query's list holds, as strings in lower case: QueryHelper.any
 * is a raw IN, whose values are its parameters.
 */
function idsIn(value: unknown): Array<string> {
  const parameters: Record<string, unknown> | undefined = (
    value as { objectLiteralParameters?: Record<string, unknown> } | undefined
  )?.objectLiteralParameters;

  return (parameters ? Object.values(parameters).flat() : []).map(
    (id: unknown): string => {
      return String(id).toLowerCase();
    },
  );
}

function read(
  methods: Array<ReadinessMethod>,
): Promise<Map<string, OnCallMethodUndelivered>> {
  return OnCallMethodDeliveries.readUndelivered({
    projectId: PROJECT_ID,
    methods: methods,
  });
}

beforeEach(() => {
  notifications = [];
  smsLogs = [];

  notificationFindBy = jest
    .spyOn(UserOnCallLogTimelineService, "findBy")
    .mockImplementation((async (
      findBy: FindBy<UserOnCallLogTimeline>,
    ): Promise<Array<UserOnCallLogTimeline>> => {
      const query: Record<string, unknown> = findBy.query as Record<
        string,
        unknown
      >;
      const column: string =
        ["userSmsId", "userEmailId"].find((each: string): boolean => {
          return Boolean(query[each]);
        }) || "userWhatsAppId";
      const methodIds: Array<string> = idsIn(query[column]);

      return notifications
        .filter((notification: StoredNotification): boolean => {
          return (
            columnOf(notification.methodType) === column &&
            methodIds.includes(notification.methodId.toString().toLowerCase())
          );
        })
        .sort((a: StoredNotification, b: StoredNotification): number => {
          return a.minutesAgo - b.minutesAgo;
        })
        .slice(0, findBy.limit as number)
        .map((notification: StoredNotification): UserOnCallLogTimeline => {
          const row: UserOnCallLogTimeline = new UserOnCallLogTimeline();
          row.id = notification.id;
          row.status = notification.status;

          if (notification.statusMessage !== undefined) {
            row.statusMessage = notification.statusMessage;
          }

          (row as unknown as Record<string, unknown>)[column] =
            notification.methodId;
          return row;
        });
    }) as never) as unknown as SpyInstance;

  smsLogFindBy = jest.spyOn(SmsLogService, "findBy").mockImplementation((async (
    findBy: FindBy<SmsLog>,
  ): Promise<Array<SmsLog>> => {
    const ids: Array<string> = idsIn(
      (findBy.query as Record<string, unknown>)["userOnCallLogTimelineId"],
    );

    return smsLogs
      .filter((log: { notificationId: ObjectID }): boolean => {
        return ids.includes(log.notificationId.toString().toLowerCase());
      })
      .sort((a: { minutesAgo: number }, b: { minutesAgo: number }): number => {
        return a.minutesAgo - b.minutesAgo;
      })
      .map(
        (log: {
          notificationId: ObjectID;
          errorCode?: string | undefined;
        }): SmsLog => {
          const row: SmsLog = new SmsLog();
          row.userOnCallLogTimelineId = log.notificationId;

          if (log.errorCode !== undefined) {
            row.errorCode = log.errorCode;
          }

          return row;
        },
      );
  }) as never) as unknown as SpyInstance;
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the issue's case: Ana's last 3 SMS were undelivered", () => {
  test("her SMS method no longer gets her pages, with the carrier's code", async () => {
    const sms: ReadinessMethod = method(ReadinessMethodType.SMS);

    page(sms, 300, undelivered("30005"));
    page(sms, 200, undelivered("30005"));
    page(sms, 100, undelivered("30005"));

    const result: Map<string, OnCallMethodUndelivered> = await read([sms]);

    expect(result.get(sms.methodId.toString().toLowerCase())).toEqual({
      pageCount: 3,
      codes: ["30005"],
    });
    // The carrier said why: no SMS log is read.
    expect(smsLogFindBy).not.toHaveBeenCalled();
  });

  test("an SMS delivered since makes it usable again", async () => {
    const sms: ReadinessMethod = method(ReadinessMethodType.SMS);

    page(sms, 400, undelivered("30005"));
    page(sms, 300, undelivered("30005"));
    page(sms, 200, undelivered("30005"));
    page(sms, 10, DELIVERED);

    expect((await read([sms])).size).toBe(0);
  });
});

describe("what is read, and how much", () => {
  test("one read per channel, over every verified method of it, the latest first, bounded, from the last 30 days, only pages that went out", async () => {
    const smsA: ReadinessMethod = method(ReadinessMethodType.SMS);
    const smsB: ReadinessMethod = method(ReadinessMethodType.SMS);
    const whatsApp: ReadinessMethod = method(ReadinessMethodType.WhatsApp);
    const email: ReadinessMethod = method(ReadinessMethodType.Email);

    await read([
      smsA,
      smsB,
      whatsApp,
      email,
      method(ReadinessMethodType.Call),
      method(ReadinessMethodType.Push),
    ]);

    expect(notificationFindBy).toHaveBeenCalledTimes(3);

    // The email address's, by the column that names it (#13086).
    const emailRead: FindBy<UserOnCallLogTimeline> = notificationFindBy.mock
      .calls[2]![0] as FindBy<UserOnCallLogTimeline>;

    expect(
      idsIn((emailRead.query as Record<string, unknown>)["userEmailId"]),
    ).toEqual([email.methodId.toString().toLowerCase()]);
    expect(emailRead.select).toMatchObject({
      status: true,
      statusMessage: true,
      userEmailId: true,
    });

    const smsRead: FindBy<UserOnCallLogTimeline> = notificationFindBy.mock
      .calls[0]![0] as FindBy<UserOnCallLogTimeline>;
    const query: Record<string, unknown> = smsRead.query as Record<
      string,
      unknown
    >;

    expect(idsIn(query["userSmsId"]).sort()).toEqual(
      [smsA, smsB]
        .map((each: ReadinessMethod): string => {
          return each.methodId.toString().toLowerCase();
        })
        .sort(),
    );
    expect(query["projectId"]).toEqual(PROJECT_ID);
    expect(query["createdAt"]).toBeDefined();
    expect(idsIn(query["status"]).sort()).toEqual(
      ["acknowledged", "error", "not answered", "passed on", "sent"].sort(),
    );
    expect(smsRead.sort).toEqual({ createdAt: SortOrder.Descending });
    expect(smsRead.limit).toBe(LIMIT_PER_PROJECT);
    expect(smsRead.select).toMatchObject({
      status: true,
      statusMessage: true,
      userSmsId: true,
    });
  });

  test("no method of a channel judged: nothing is read", async () => {
    await read([
      method(ReadinessMethodType.Call),
      method(ReadinessMethodType.Push),
      method(ReadinessMethodType.Telegram),
    ]);

    expect(notificationFindBy).not.toHaveBeenCalled();
  });

  test("a method no page reaches - not verified - is not read", async () => {
    await read([method(ReadinessMethodType.SMS, { isVerified: false })]);

    expect(notificationFindBy).not.toHaveBeenCalled();
  });

  test("a number an admin added, which a page reaches before it is verified, is read", async () => {
    const sms: ReadinessMethod = method(ReadinessMethodType.SMS, {
      isVerified: false,
      isUsableUnverified: true,
    });

    page(sms, 300, undelivered("30003"));
    page(sms, 200, undelivered("30003"));
    page(sms, 100, undelivered("30003"));

    expect((await read([sms])).size).toBe(1);
  });
});

describe("an email address whose last emails bounced (#13086)", () => {
  test("its last 3 bounced for the address's reason: it no longer gets her pages, with the mail server's code", async () => {
    const email: ReadinessMethod = method(ReadinessMethodType.Email, {
      maskedIdentifier: "a•••@acme.test",
    });

    page(email, 300, MAILBOX_GONE);
    page(email, 200, MAILBOX_GONE);
    page(email, 100, MAILBOX_GONE);

    expect(
      (await read([email])).get(email.methodId.toString().toLowerCase()),
    ).toEqual({ pageCount: 3, codes: ["550 5.1.1"] });
    // Only an SMS's refused send keeps its code on a log.
    expect(smsLogFindBy).not.toHaveBeenCalled();
  });

  test("an email sent since and not reported bounced makes it usable again", async () => {
    const email: ReadinessMethod = method(ReadinessMethodType.Email);

    page(email, 400, MAILBOX_GONE);
    page(email, 300, MAILBOX_GONE);
    page(email, 200, MAILBOX_GONE);
    page(email, 10, {
      status: UserNotificationStatus.Sent,
      statusMessage: "Email sent.",
    });

    expect((await read([email])).size).toBe(0);
  });

  test("never on bounces that are not the address's, or emails refused as they were sent", async () => {
    const refusedAsSpam: ReadinessMethod = method(ReadinessMethodType.Email);
    const refusedAsSent: ReadinessMethod = method(ReadinessMethodType.Email);

    for (const minutesAgo of [30, 20, 10]) {
      page(
        refusedAsSpam,
        minutesAgo,
        bounced("5.7.1", "550 5.7.1 Message rejected as spam"),
      );
      page(refusedAsSent, minutesAgo, {
        status: UserNotificationStatus.Error,
        statusMessage: "Connection timeout",
      });
    }

    expect((await read([refusedAsSpam, refusedAsSent])).size).toBe(0);
    expect(smsLogFindBy).not.toHaveBeenCalled();
  });
});

describe("a send Twilio refused keeps its code on the SMS's log", () => {
  test("read only for a method whose last 3 pages all failed, and only for those the carrier did not report", async () => {
    const sms: ReadinessMethod = method(ReadinessMethodType.SMS);
    const refused: Array<ObjectID> = [
      page(sms, 300, {
        status: UserNotificationStatus.Error,
        statusMessage: "Attempt to send to unsubscribed recipient",
      }),
      page(sms, 200, {
        status: UserNotificationStatus.Error,
        statusMessage: "Attempt to send to unsubscribed recipient",
      }),
    ];
    page(sms, 100, undelivered("30003"));

    for (const notificationId of refused) {
      smsLogs.push({
        notificationId: notificationId,
        errorCode: "21610",
        minutesAgo: 1,
      });
    }

    expect(
      (await read([sms])).get(sms.methodId.toString().toLowerCase()),
    ).toEqual({ pageCount: 3, codes: ["30003", "21610"] });

    expect(smsLogFindBy).toHaveBeenCalledTimes(1);
    expect(
      idsIn(
        (
          (smsLogFindBy.mock.calls[0]![0] as FindBy<SmsLog>).query as Record<
            string,
            unknown
          >
        )["userOnCallLogTimelineId"],
      ).sort(),
    ).toEqual(
      refused
        .map((id: ObjectID): string => {
          return id.toString().toLowerCase();
        })
        .sort(),
    );
  });

  test("a refusal that is not the number's - or a log with no code - keeps the method usable", async () => {
    const sms: ReadinessMethod = method(ReadinessMethodType.SMS);

    const first: ObjectID = page(sms, 300, {
      status: UserNotificationStatus.Error,
      statusMessage: "Authenticate",
    });
    page(sms, 200, undelivered("30003"));
    const last: ObjectID = page(sms, 100, {
      status: UserNotificationStatus.Error,
      statusMessage: "Something the gateway said",
    });

    smsLogs.push({ notificationId: first, errorCode: "20003", minutesAgo: 1 });
    smsLogs.push({ notificationId: last, minutesAgo: 1 });

    expect((await read([sms])).size).toBe(0);
  });

  test("a method whose last pages did not all fail reads no SMS log", async () => {
    const sms: ReadinessMethod = method(ReadinessMethodType.SMS);

    page(sms, 300, {
      status: UserNotificationStatus.Error,
      statusMessage: "Attempt to send to unsubscribed recipient",
    });
    page(sms, 200, DELIVERED);
    page(sms, 100, undelivered("30003"));

    expect((await read([sms])).size).toBe(0);
    expect(smsLogFindBy).not.toHaveBeenCalled();
  });
});

describe("only the latest 3 of each method, and only what it can be sure of", () => {
  test("each method on its own latest 3, read together", async () => {
    const failing: ReadinessMethod = method(ReadinessMethodType.SMS);
    const fine: ReadinessMethod = method(ReadinessMethodType.SMS);

    page(failing, 30, undelivered("30003"));
    page(fine, 25, DELIVERED);
    page(failing, 20, undelivered("30003"));
    page(fine, 15, undelivered("30003"));
    page(failing, 10, undelivered("30004"));

    const result: Map<string, OnCallMethodUndelivered> = await read([
      failing,
      fine,
    ]);

    expect(Array.from(result.keys())).toEqual([
      failing.methodId.toString().toLowerCase(),
    ]);
    expect(result.get(failing.methodId.toString().toLowerCase())).toEqual({
      pageCount: 3,
      codes: ["30004", "30003"],
    });
  });

  test("a read cut short at its limit judges the methods it holds 3 pages of, and no other", async () => {
    const busy: ReadinessMethod = method(ReadinessMethodType.SMS);
    const quiet: ReadinessMethod = method(ReadinessMethodType.SMS);

    // The quiet method's pages are older than every page the read can hold.
    page(quiet, 100000, undelivered("30003"));
    page(quiet, 99999, undelivered("30003"));
    page(quiet, 99998, undelivered("30003"));

    for (
      let minutesAgo: number = 1;
      minutesAgo <= LIMIT_PER_PROJECT;
      minutesAgo++
    ) {
      page(
        busy,
        minutesAgo,
        minutesAgo <= 3 ? undelivered("30003") : DELIVERED,
      );
    }

    const result: Map<string, OnCallMethodUndelivered> = await read([
      busy,
      quiet,
    ]);

    expect(result.has(busy.methodId.toString().toLowerCase())).toBe(true);
    expect(result.has(quiet.methodId.toString().toLowerCase())).toBe(false);
  });

  test("a WhatsApp number Meta could not deliver to", async () => {
    const whatsApp: ReadinessMethod = method(ReadinessMethodType.WhatsApp);

    for (const minutesAgo of [30, 20, 10]) {
      page(whatsApp, minutesAgo, {
        status: UserNotificationStatus.Error,
        statusMessage: getProviderDeliveryStatusMessage({
          status: "Failed",
          messageId: "wamid.1",
          providerError: "Message undeliverable (code 131026)",
        }),
      });
    }

    expect(
      (await read([whatsApp])).get(whatsApp.methodId.toString().toLowerCase()),
    ).toEqual({ pageCount: 3, codes: ["131026"] });
    expect(smsLogFindBy).not.toHaveBeenCalled();
  });
});

describe("never in readiness's way", () => {
  test("a read that fails leaves every method usable, and is logged", async () => {
    const sms: ReadinessMethod = method(ReadinessMethodType.SMS);
    const loggedErrors: Array<string> = [];

    jest.spyOn(logger, "error").mockImplementation(((
      message: unknown,
    ): void => {
      loggedErrors.push(String(message));
    }) as never);
    notificationFindBy.mockRejectedValue(
      new Error("The database is away.") as never,
    );

    await expect(read([sms])).resolves.toEqual(new Map());
    expect(
      loggedErrors.some((message: string): boolean => {
        return message.includes("every method counts as getting them");
      }),
    ).toBe(true);
  });

  test("no methods: nothing is read", async () => {
    expect((await read([])).size).toBe(0);
    expect(notificationFindBy).not.toHaveBeenCalled();
  });
});
