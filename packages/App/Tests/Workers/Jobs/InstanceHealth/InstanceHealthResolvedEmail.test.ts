import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "Common/Models/DatabaseModels/InstanceHealthLog";
import User from "Common/Models/DatabaseModels/User";
import InstanceHealthLogService from "Common/Server/Services/InstanceHealthLogService";
import MailService from "Common/Server/Services/MailService";
import UserService from "Common/Server/Services/UserService";
import CreateBy from "Common/Server/Types/Database/CreateBy";
import logger from "Common/Server/Utils/Logger";
import OneUptimeDate from "Common/Types/Date";
import Email from "Common/Types/Email";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import ObjectID from "Common/Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(),
  };
});

import {
  evaluateInstanceHealthNotification,
  getAdminDashboardHealthLink,
  InstanceHealthCheckResult,
} from "../../../../FeatureSet/Workers/Jobs/InstanceHealth/InstanceHealthNotification";
import {
  getIncidentStartedAt,
  getIncidentStartedAtToKeep,
  getResolvedEmailHtml,
  INCIDENT_STARTED_AT_KEY,
} from "../../../../FeatureSet/Workers/Jobs/InstanceHealth/InstanceHealthResolvedEmail";

/*
 * SAYING IT IS OVER, AND SAYING IT ONCE (#12788).
 *
 * A notification that sends one - the capacity checks - emails the master
 * admins once its condition clears, with how long it lasted, counted from
 * when it began across any retries, and the page to look at; only once the
 * email that said it began went out. And a breach the notification that
 * tells the same condition already emailed is noted as told, and not
 * emailed again.
 */

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");
const LATER: Date = new Date("2026-12-04T13:00:00.000Z");
const HOUR: number = 60 * 60 * 1000;
const EVENT_TYPE: InstanceHealthLogEventType =
  InstanceHealthLogEventType.ValkeyCapacityNotification;

function makeCheck(
  isBreaching: boolean,
  overrides: Partial<InstanceHealthCheckResult> = {},
): InstanceHealthCheckResult {
  return {
    isBreaching,
    isCritical: false,
    subject: "ACTION REQUIRED: Valkey is near its memory limit (72% used)",
    badgeText: "Capacity Warning",
    details: [],
    remediation: "Raise valkey.master.resources.limits.memory.",
    breachMessage: "Valkey memory: near the limit. 72% used.",
    resolvedMessage: "Valkey memory: healthy again. 41% used.",
    resolvedSubject: "Healthy again: Valkey memory",
    observedPercent: isBreaching ? 72 : 41,
    thresholdPercent: 70,
    metadata: { capacityCheck: { check: "valkey-memory" } },
    ...overrides,
  };
}

function makeLog(
  status: InstanceHealthLogStatus,
  metadata?: Record<string, unknown>,
): InstanceHealthLog {
  const log: InstanceHealthLog = new InstanceHealthLog();
  log.id = new ObjectID("latest-log");
  log.eventType = EVENT_TYPE;
  log.status = status;
  log.createdAt = new Date(NOW.getTime() - HOUR);
  if (metadata) {
    log.metadata = metadata as never;
  }
  return log;
}

function makeAdmin(id: string, email: string): User {
  const admin: User = new User();
  admin.id = new ObjectID(id);
  admin.email = new Email(email);
  return admin;
}

describe("InstanceHealthNotification: saying it is over, and once", () => {
  let createSpy: SpyInstance<typeof InstanceHealthLogService.create>;
  let updateSpy: SpyInstance<typeof InstanceHealthLogService.updateOneById>;
  let mailSpy: SpyInstance<typeof MailService.sendMail>;

  beforeEach(() => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
    jest.spyOn(OneUptimeDate, "getSomeMinutesAfter").mockReturnValue(LATER);
    jest.spyOn(logger, "error").mockImplementation((): void => {});

    createSpy = jest
      .spyOn(InstanceHealthLogService, "create")
      .mockImplementation(
        async (
          createBy: CreateBy<InstanceHealthLog>,
        ): Promise<InstanceHealthLog> => {
          createBy.data.id = new ObjectID("created-log");
          return createBy.data;
        },
      );
    updateSpy = jest
      .spyOn(InstanceHealthLogService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(UserService, "findBy")
      .mockResolvedValue([
        makeAdmin("admin-1", "admin@example.com"),
        makeAdmin("admin-2", "second@example.com"),
      ] as never);
    mailSpy = jest.spyOn(MailService, "sendMail").mockResolvedValue({
      isSuccess: (): boolean => {
        return true;
      },
    } as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  const evaluate: (data: {
    latestLog: InstanceHealthLog | null;
    check: InstanceHealthCheckResult;
    sendsResolvedEmail?: boolean | undefined;
    isToldElsewhere?: (() => Promise<boolean>) | undefined;
    escalatesWhenCritical?: boolean | undefined;
  }) => Promise<void> = (data: {
    latestLog: InstanceHealthLog | null;
    check: InstanceHealthCheckResult;
    sendsResolvedEmail?: boolean | undefined;
    isToldElsewhere?: (() => Promise<boolean>) | undefined;
    escalatesWhenCritical?: boolean | undefined;
  }): Promise<void> => {
    return evaluateInstanceHealthNotification({
      eventType: EVENT_TYPE,
      templateType: EmailTemplateType.InstanceCapacityWarning,
      healthRoute: "/health/capacity",
      healthPageButtonText: "View Capacity",
      isEnabled: true,
      ...data,
    });
  };

  test("once it clears, every master admin is emailed that it is over, how long it lasted, and where to look", async () => {
    await evaluate({
      latestLog: makeLog(InstanceHealthLogStatus.NotificationActive, {
        [INCIDENT_STARTED_AT_KEY]: new Date(
          NOW.getTime() - 2 * HOUR - 5 * 60 * 1000,
        ).toISOString(),
      }),
      check: makeCheck(false),
      sendsResolvedEmail: true,
    });

    expect(createSpy).toHaveBeenCalledTimes(1);
    expect(createSpy.mock.calls[0]![0].data.status).toBe(
      InstanceHealthLogStatus.Resolved,
    );
    expect(mailSpy).toHaveBeenCalledTimes(2);

    const mail: Parameters<typeof MailService.sendMail>[0] =
      mailSpy.mock.calls[0]![0];

    expect(mail.toEmail.toString()).toBe("admin@example.com");
    expect(mail.templateType).toBe(EmailTemplateType.SimpleMessage);
    expect(mail.subject).toBe("Healthy again: Valkey memory");
    expect(mail.vars["message"]).toContain(
      "Valkey memory: healthy again. 41% used. It lasted 2 hours.",
    );
    expect(mail.vars["message"]).toContain(
      getAdminDashboardHealthLink("/health/capacity"),
    );

    // The Resolved row says whom it reached.
    expect(updateSpy).toHaveBeenCalledTimes(1);

    const update: { id: ObjectID; data: Record<string, unknown> } = updateSpy
      .mock.calls[0]![0] as unknown as {
      id: ObjectID;
      data: Record<string, unknown>;
    };

    expect(update.id.toString()).toBe("created-log");
    expect(update.data["metadata"]).toMatchObject({
      resolutionReason: "ConditionCleared",
      resolvedEmailDelivered: true,
      resolvedEmailDelivery: { attempted: 2, succeeded: 2, failed: 0 },
    });
  });

  test("never for a breach nobody was emailed of, nor one another notification told", async () => {
    for (const latestLog of [
      makeLog(InstanceHealthLogStatus.Failed),
      makeLog(InstanceHealthLogStatus.Running),
      makeLog(InstanceHealthLogStatus.NotificationActive, {
        toldElsewhere: true,
      }),
    ]) {
      await evaluate({
        latestLog: latestLog,
        check: makeCheck(false),
        sendsResolvedEmail: true,
      });
    }

    expect(createSpy).toHaveBeenCalledTimes(3);
    expect(mailSpy).not.toHaveBeenCalled();
  });

  test("not from a notification that sends none", async () => {
    await evaluate({
      latestLog: makeLog(InstanceHealthLogStatus.NotificationActive),
      check: makeCheck(false),
    });

    expect(createSpy).toHaveBeenCalledTimes(1);
    expect(mailSpy).not.toHaveBeenCalled();
    expect(updateSpy).not.toHaveBeenCalled();
  });

  test("an email that cannot be sent is recorded, and changes nothing else", async () => {
    mailSpy.mockRejectedValue(new Error("SMTP is down"));

    await expect(
      evaluate({
        latestLog: makeLog(InstanceHealthLogStatus.NotificationActive),
        check: makeCheck(false),
        sendsResolvedEmail: true,
      }),
    ).resolves.toBeUndefined();

    const update: { data: Record<string, unknown> } = updateSpy.mock
      .calls[0]![0] as unknown as { data: Record<string, unknown> };

    expect(update.data["metadata"]).toMatchObject({
      resolvedEmailDelivered: false,
      resolvedEmailDelivery: { attempted: 2, succeeded: 0, failed: 2 },
    });
  });

  test("when the incident began is kept across retries, for how long it lasted", async () => {
    const began: string = new Date(NOW.getTime() - 3 * HOUR).toISOString();

    // Its email failed, and is tried again: still the incident that began then.
    await evaluate({
      latestLog: makeLog(InstanceHealthLogStatus.Failed, {
        [INCIDENT_STARTED_AT_KEY]: began,
      }),
      check: makeCheck(true),
      sendsResolvedEmail: true,
    });

    // One that begins now.
    await evaluate({
      latestLog: makeLog(InstanceHealthLogStatus.Resolved),
      check: makeCheck(true),
      sendsResolvedEmail: true,
    });

    const started: Array<unknown> = createSpy.mock.calls.map(
      (call: [CreateBy<InstanceHealthLog>]): unknown => {
        return call[0].data.metadata?.[INCIDENT_STARTED_AT_KEY];
      },
    );

    expect(started).toEqual([began, NOW.toISOString()]);

    // A notification that sends none keeps its rows as they were.
    createSpy.mockClear();
    await evaluate({ latestLog: null, check: makeCheck(true) });
    expect(createSpy.mock.calls[0]![0].data.metadata).toEqual(
      makeCheck(true).metadata,
    );
  });

  test("a breach another notification already emailed is noted as told, and nobody is emailed", async () => {
    const isToldElsewhere: Mock<() => Promise<boolean>> = jest
      .fn<() => Promise<boolean>>()
      .mockResolvedValue(true);

    await evaluate({
      latestLog: null,
      check: makeCheck(true),
      isToldElsewhere: isToldElsewhere,
    });

    expect(isToldElsewhere).toHaveBeenCalledTimes(1);
    expect(mailSpy).not.toHaveBeenCalled();
    expect(createSpy).toHaveBeenCalledTimes(1);

    const noted: InstanceHealthLog = createSpy.mock.calls[0]![0].data;

    expect(noted.status).toBe(InstanceHealthLogStatus.NotificationActive);
    expect(noted.message).toBe(
      "Valkey memory: near the limit. 72% used. Not emailed: another notification already told the master admins of it.",
    );
    expect(noted.metadata).toEqual({
      capacityCheck: { check: "valkey-memory" },
      toldElsewhere: true,
    });
  });

  test("told nowhere else, or already out, it goes on as before", async () => {
    const isToldElsewhere: Mock<() => Promise<boolean>> = jest
      .fn<() => Promise<boolean>>()
      .mockResolvedValue(false);

    await evaluate({
      latestLog: null,
      check: makeCheck(true),
      isToldElsewhere: isToldElsewhere,
    });

    expect(mailSpy).toHaveBeenCalledTimes(2);
    expect(createSpy.mock.calls[0]![0].data.status).toBe(
      InstanceHealthLogStatus.Running,
    );

    isToldElsewhere.mockClear();
    mailSpy.mockClear();
    createSpy.mockClear();

    // Out already: nothing more, and nothing is asked.
    await evaluate({
      latestLog: makeLog(InstanceHealthLogStatus.NotificationActive),
      check: makeCheck(true),
      isToldElsewhere: isToldElsewhere,
    });

    expect(isToldElsewhere).not.toHaveBeenCalled();
    expect(createSpy).not.toHaveBeenCalled();
    expect(mailSpy).not.toHaveBeenCalled();
  });

  /*
   * #12783: a capacity check told near its limit is told once more when it
   * turns critical. One another notification told near its limit is told
   * from here then, as any other - and from when it began, for how long it
   * lasted.
   */
  test("told elsewhere near its limit, critical now: told once more, from when it began", async () => {
    const isToldElsewhere: Mock<() => Promise<boolean>> = jest
      .fn<() => Promise<boolean>>()
      .mockResolvedValue(true);

    await evaluate({
      latestLog: null,
      check: makeCheck(true),
      sendsResolvedEmail: true,
      escalatesWhenCritical: true,
      isToldElsewhere: isToldElsewhere,
    });

    expect(mailSpy).not.toHaveBeenCalled();
    expect(createSpy.mock.calls[0]![0].data.metadata).toEqual({
      capacityCheck: { check: "valkey-memory" },
      toldElsewhere: true,
      notifiedAsCritical: false,
    });

    createSpy.mockClear();

    await evaluate({
      latestLog: makeLog(InstanceHealthLogStatus.NotificationActive, {
        capacityCheck: { check: "valkey-memory" },
        toldElsewhere: true,
        notifiedAsCritical: false,
      }),
      check: makeCheck(true, { isCritical: true }),
      sendsResolvedEmail: true,
      escalatesWhenCritical: true,
      isToldElsewhere: isToldElsewhere,
    });

    expect(mailSpy).toHaveBeenCalledTimes(2);

    const escalated: InstanceHealthLog = createSpy.mock.calls[0]![0].data;

    expect(escalated.status).toBe(InstanceHealthLogStatus.Running);
    expect(escalated.message).toContain("It is critical now");
    expect(escalated.metadata).toEqual({
      capacityCheck: { check: "valkey-memory" },
      notifiedAsCritical: true,
      // When the row that noted it was made: the incident it is in still.
      [INCIDENT_STARTED_AT_KEY]: new Date(NOW.getTime() - HOUR).toISOString(),
    });
  });
});

describe("InstanceHealthResolvedEmail", () => {
  test("the body is text, escaped, then the page", () => {
    expect(
      getResolvedEmailHtml({
        message: "Global probe <b>EU</b> & co: healthy again.",
        lastedMs: 90 * 60 * 1000,
        healthPageLink: "https://oneuptime.acme.io/admin/health/capacity",
      }),
    ).toBe(
      'Global probe &lt;b&gt;EU&lt;/b&gt; &amp; co: healthy again. It lasted 1 hour. <br/> <br/> <a href="https://oneuptime.acme.io/admin/health/capacity">https://oneuptime.acme.io/admin/health/capacity</a>',
    );
    expect(
      getResolvedEmailHtml({
        message: "Healthy again.",
        lastedMs: null,
        healthPageLink: "",
      }),
    ).toBe("Healthy again.");
  });

  test("when an incident began: as kept, else when its row was made", () => {
    const kept: InstanceHealthLog = makeLog(
      InstanceHealthLogStatus.NotificationActive,
      { [INCIDENT_STARTED_AT_KEY]: "2026-12-04T08:00:00.000Z" },
    );

    expect(getIncidentStartedAt(kept)?.toISOString()).toBe(
      "2026-12-04T08:00:00.000Z",
    );
    expect(
      getIncidentStartedAt(
        makeLog(InstanceHealthLogStatus.NotificationActive),
      )?.toISOString(),
    ).toBe(new Date(NOW.getTime() - HOUR).toISOString());
    expect(getIncidentStartedAt(null)).toBeNull();

    // A new row keeps it only while the incident goes on.
    expect(
      getIncidentStartedAtToKeep(
        makeLog(InstanceHealthLogStatus.Failed, {
          [INCIDENT_STARTED_AT_KEY]: "2026-12-04T08:00:00.000Z",
        }),
        NOW,
      ).toISOString(),
    ).toBe("2026-12-04T08:00:00.000Z");
    /*
     * Out, and told once more now it is critical (#12783,
     * escalatesWhenCritical): the same incident too.
     */
    expect(getIncidentStartedAtToKeep(kept, NOW).toISOString()).toBe(
      "2026-12-04T08:00:00.000Z",
    );
    expect(
      getIncidentStartedAtToKeep(
        makeLog(InstanceHealthLogStatus.Resolved, {
          [INCIDENT_STARTED_AT_KEY]: "2026-12-04T08:00:00.000Z",
        }),
        NOW,
      ),
    ).toBe(NOW);
    expect(getIncidentStartedAtToKeep(null, NOW)).toBe(NOW);
  });
});
