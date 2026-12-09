import Redis from "../../../../Server/Infrastructure/Redis";
import OnCallPolicyStartFailures from "../../../../Server/Utils/OnCall/OnCallPolicyStartFailures";
import logger from "../../../../Server/Utils/Logger";
import NotificationDeliveryLedger, {
  NotificationDeliveryLedgerRecord,
} from "../../../../Server/Utils/Telemetry/NotificationDeliveryLedger";
import NotificationDeliveryMetrics, {
  NotificationDeliveryChannel,
  NotificationDeliveryProvider,
  NotificationDeliveryStatus,
  NotificationDispatch,
  NotificationProviderConfig,
} from "../../../../Server/Utils/Telemetry/NotificationDeliveryMetrics";
import NotificationDeliveryLedgerUtil, {
  NotificationDeliveryAnswer,
  NotificationDeliveryChannelSummary,
  NotificationDeliveryFacts,
  NotificationDeliveryHourBucket,
  NotificationDeliveryLedgerChannel,
  NotificationDeliveryLedgerConfig,
  NotificationDeliveryLedgerOutcome,
  NotificationDeliveryLedgerRead,
  NotificationDeliveryReasonSummary,
} from "../../../../Types/NotificationDelivery/NotificationDeliveryLedger";
import ObjectID from "../../../../Types/ObjectID";
import FakeNotificationDeliveryValkey from "../../TestingUtils/Redis/FakeNotificationDeliveryValkey";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * EVERY PROJECT'S NOTIFICATIONS, COUNTED IN VALKEY (#12948).
 *
 * OneUptime's delivery metrics are kept only where it sends its telemetry
 * somewhere, and by default it sends none: so every message recorded
 * through NotificationDeliveryMetrics is also counted in Valkey, by the
 * minute for the last hour and by the hour for the day, with the projects
 * a failure affects. These pin, with Valkey stood in for and no exporter at
 * all (AppMetrics as it is, with no meter provider):
 *
 *   - what is written for each message: its channel, whose settings sent
 *     it, whether it was a page, how it went and why - a code, never a
 *     phone number, an address or a name - each key kept two days;
 *   - that counting never fails or slows a send;
 *   - what the page and Admin Health read back, in one round trip each;
 *   - that every sender's record reaches it: a send, a status a provider
 *     reported later, a message not sent on purpose, an on-call policy run
 *     that never started.
 */

const NOW: Date = new Date("2026-12-04T10:30:00.000Z");

const MINUTE_MS: number = 60 * 1000;

const HOUR_MS: number = 60 * MINUTE_MS;

const TWO_DAYS_IN_SECONDS: number = 48 * 60 * 60;

const PROJECT_A: string = "c1a10000-0000-4000-8000-00000000000a";
const PROJECT_B: string = "c1a10000-0000-4000-8000-00000000000b";
const PROJECT_C: string = "c1a10000-0000-4000-8000-00000000000c";
const PROJECT_D: string = "c1a10000-0000-4000-8000-00000000000d";
const PROJECT_E: string = "c1a10000-0000-4000-8000-00000000000e";

const PHONE_NUMBER: string = "+15551234567";
const EMAIL_ADDRESS: string = "on-call@example.com";

let valkey: FakeNotificationDeliveryValkey;

function at(iso: string): Date {
  return new Date(iso);
}

// Waits for the counts written without waiting.
async function flush(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 0);
  });
}

async function writeTimes(
  times: number,
  record: NotificationDeliveryLedgerRecord,
): Promise<void> {
  for (let index: number = 0; index < times; index++) {
    await NotificationDeliveryLedger.write(record);
  }
}

// A refusal as Twilio's client throws it: RestException.
function twilioRefusal(code: number): Error {
  return Object.assign(
    new Error(`Authenticate. The 'To' number ${PHONE_NUMBER} was refused.`),
    {
      status: 401,
      code: code,
      moreInfo: `https://www.twilio.com/docs/errors/${code}`,
    },
  );
}

function channelOf(
  answer: NotificationDeliveryAnswer,
  channel: NotificationDeliveryLedgerChannel,
): NotificationDeliveryChannelSummary {
  return answer.channels.find(
    (entry: NotificationDeliveryChannelSummary): boolean => {
      return entry.channel === channel;
    },
  )!;
}

beforeEach(() => {
  valkey = new FakeNotificationDeliveryValkey();
  jest.spyOn(Redis, "getClient").mockReturnValue(valkey as never);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  jest.spyOn(logger, "debug").mockImplementation((): void => {
    return undefined;
  });
  jest.spyOn(logger, "warn").mockImplementation((): void => {
    return undefined;
  });
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("what is written for each message", () => {
  test("a count by the minute and by the hour, and the project among those a failure affects, each key kept two days, in one round trip", async () => {
    const sentAt: Date = at("2026-12-04T10:20:42.000Z");
    const hourMs: number = Date.UTC(2026, 11, 4, 10);
    const minuteMs: number = Date.UTC(2026, 11, 4, 10, 20);

    await NotificationDeliveryLedger.write({
      channel: NotificationDeliveryLedgerChannel.SMS,
      config: NotificationDeliveryLedgerConfig.Server,
      isOnCallPage: true,
      outcome: NotificationDeliveryLedgerOutcome.Failed,
      reason: "twilio:20003",
      projectId: PROJECT_A,
      at: sentAt,
    });

    expect(valkey.execs).toBe(1);
    expect(
      valkey.runHgetall(`notification-delivery-minutes:${hourMs}`),
    ).toEqual({ [`${minuteMs}|sms|server|1|failed|twilio:20003`]: "1" });
    expect(valkey.runHgetall(`notification-delivery-hours:${hourMs}`)).toEqual({
      "sms|server|1|failed|twilio:20003": "1",
    });
    expect(
      Array.from(
        valkey.sortedSets
          .get("notification-delivery-failed-projects:sms:server")!
          .entries(),
      ),
    ).toEqual([[PROJECT_A, sentAt.getTime()]]);
    expect(Array.from(valkey.ttls.entries()).sort()).toEqual(
      [
        [`notification-delivery-minutes:${hourMs}`, TWO_DAYS_IN_SECONDS],
        [`notification-delivery-hours:${hourMs}`, TWO_DAYS_IN_SECONDS],
        [
          "notification-delivery-failed-projects:sms:server",
          TWO_DAYS_IN_SECONDS,
        ],
      ].sort(),
    );
  });

  test("a project is counted only when its message failed or never arrived, by its id alone, on its settings' own set", async () => {
    const base: NotificationDeliveryLedgerRecord = {
      channel: NotificationDeliveryLedgerChannel.Email,
      config: NotificationDeliveryLedgerConfig.Project,
      isOnCallPage: false,
      outcome: NotificationDeliveryLedgerOutcome.Sent,
      reason: "",
      at: NOW,
    };

    await NotificationDeliveryLedger.write({ ...base, projectId: PROJECT_A });
    await NotificationDeliveryLedger.write({
      ...base,
      outcome: NotificationDeliveryLedgerOutcome.Failed,
      // A name, never kept.
      projectId: "Acme Corp",
    });
    await NotificationDeliveryLedger.write({
      ...base,
      outcome: NotificationDeliveryLedgerOutcome.Undelivered,
      projectId: PROJECT_B,
    });

    expect(Array.from(valkey.sortedSets.keys())).toEqual([
      "notification-delivery-failed-projects:email:project",
    ]);
    expect(
      Array.from(
        valkey.sortedSets
          .get("notification-delivery-failed-projects:email:project")!
          .keys(),
      ),
    ).toEqual([PROJECT_B]);
  });

  test("why is kept for a failure only, and only as a code", async () => {
    const hourMs: number = Date.UTC(2026, 11, 4, 10);
    const base: NotificationDeliveryLedgerRecord = {
      channel: NotificationDeliveryLedgerChannel.SMS,
      config: NotificationDeliveryLedgerConfig.Server,
      isOnCallPage: false,
      outcome: NotificationDeliveryLedgerOutcome.Sent,
      reason: "twilio:20003",
      at: NOW,
    };

    await NotificationDeliveryLedger.write(base);
    await NotificationDeliveryLedger.write({
      ...base,
      outcome: NotificationDeliveryLedgerOutcome.Failed,
      reason: `phone:${PHONE_NUMBER}`,
    });
    await NotificationDeliveryLedger.write({
      ...base,
      outcome: NotificationDeliveryLedgerOutcome.Failed,
      reason: `smtp:${EMAIL_ADDRESS}`,
    });

    expect(valkey.runHgetall(`notification-delivery-hours:${hourMs}`)).toEqual({
      "sms|server|0|sent|": "1",
      "sms|server|0|failed|": "2",
    });
    expect(valkey.getEveryKeyAndField().join("\n")).not.toMatch(/[@+]/);
  });
});

describe("a count never fails or slows a send", () => {
  test("with Valkey down nothing is written, and nothing throws", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    await NotificationDeliveryLedger.write({
      channel: NotificationDeliveryLedgerChannel.SMS,
      config: NotificationDeliveryLedgerConfig.Server,
      isOnCallPage: true,
      outcome: NotificationDeliveryLedgerOutcome.Failed,
      reason: "twilio:20003",
    });

    expect(valkey.execs).toBe(0);
    expect(await NotificationDeliveryLedger.read(NOW)).toBeNull();
    expect(await NotificationDeliveryLedger.readFacts(NOW)).toBeNull();
  });

  test("a write Valkey drops is said at debug, and never rejects", async () => {
    valkey.failNextExec = true;

    await expect(
      NotificationDeliveryLedger.write({
        channel: NotificationDeliveryLedgerChannel.SMS,
        config: NotificationDeliveryLedgerConfig.Server,
        isOnCallPage: true,
        outcome: NotificationDeliveryLedgerOutcome.Failed,
        reason: "twilio:20003",
      }),
    ).resolves.toBeUndefined();
    expect(logger.debug).toHaveBeenCalledWith(
      expect.stringContaining("Could not count a notification"),
    );
  });

  test("record hands nothing back to wait for, even when the client throws", () => {
    jest.spyOn(Redis, "getClient").mockImplementation(() => {
      throw new Error("No client.");
    });

    expect(
      NotificationDeliveryLedger.record({
        channel: NotificationDeliveryLedgerChannel.Push,
        config: NotificationDeliveryLedgerConfig.Server,
        isOnCallPage: true,
        outcome: NotificationDeliveryLedgerOutcome.Failed,
        reason: "",
      }),
    ).toBeUndefined();
  });

  test("a read Valkey drops is null: nothing is said of delivery", async () => {
    valkey.failNextExec = true;
    expect(await NotificationDeliveryLedger.read(NOW)).toBeNull();

    valkey.failNextExec = true;
    expect(await NotificationDeliveryLedger.readFacts(NOW)).toBeNull();
    expect(logger.warn).toHaveBeenCalledTimes(2);
  });
});

describe("what the page and Admin Health read back", () => {
  async function writeADay(): Promise<void> {
    const sms: NotificationDeliveryLedgerRecord = {
      channel: NotificationDeliveryLedgerChannel.SMS,
      config: NotificationDeliveryLedgerConfig.Server,
      isOnCallPage: true,
      outcome: NotificationDeliveryLedgerOutcome.Failed,
      reason: "twilio:21211",
    };
    const email: NotificationDeliveryLedgerRecord = {
      channel: NotificationDeliveryLedgerChannel.Email,
      config: NotificationDeliveryLedgerConfig.Project,
      isOnCallPage: false,
      outcome: NotificationDeliveryLedgerOutcome.Failed,
      reason: "smtp:535",
    };

    // Before the last 24 hours: read by nothing.
    await NotificationDeliveryLedger.write({
      ...sms,
      projectId: PROJECT_D,
      at: at("2026-12-03T10:15:00.000Z"),
    });
    // In the hour the last 24 hours start in, after they start.
    await writeTimes(4, {
      ...sms,
      reason: "twilio:30034",
      projectId: PROJECT_C,
      at: at("2026-12-03T10:45:00.000Z"),
    });
    // Earlier today, before the last hour.
    await NotificationDeliveryLedger.write({
      ...email,
      projectId: PROJECT_E,
      at: at("2026-12-04T09:10:00.000Z"),
    });
    // In the last hour.
    await writeTimes(3, {
      ...email,
      projectId: PROJECT_B,
      at: at("2026-12-04T09:45:00.000Z"),
    });
    await NotificationDeliveryLedger.write({
      channel: NotificationDeliveryLedgerChannel.OnCallPolicy,
      config: NotificationDeliveryLedgerConfig.Server,
      isOnCallPage: true,
      outcome: NotificationDeliveryLedgerOutcome.NotStarted,
      reason: "",
      projectId: PROJECT_A,
      at: at("2026-12-04T10:05:00.000Z"),
    });
    await writeTimes(10, {
      ...sms,
      reason: "twilio:20003",
      projectId: PROJECT_A,
      at: at("2026-12-04T10:20:00.000Z"),
    });
    await writeTimes(2, {
      ...sms,
      outcome: NotificationDeliveryLedgerOutcome.Sent,
      reason: "",
      projectId: PROJECT_A,
      at: at("2026-12-04T10:21:00.000Z"),
    });
  }

  test("the last hour and the last 24 hours, by channel, with why and how many projects each failure affects, in one round trip", async () => {
    await writeADay();
    valkey.execs = 0;

    const read: NotificationDeliveryLedgerRead | null =
      await NotificationDeliveryLedger.read(NOW);

    expect(valkey.execs).toBe(1);
    expect(read).not.toBeNull();

    const answer: NotificationDeliveryAnswer =
      NotificationDeliveryLedgerUtil.summarize(read!, NOW);
    const sms: NotificationDeliveryChannelSummary = channelOf(
      answer,
      NotificationDeliveryLedgerChannel.SMS,
    );
    const email: NotificationDeliveryChannelSummary = channelOf(
      answer,
      NotificationDeliveryLedgerChannel.Email,
    );

    expect(sms.lastHour.counts).toMatchObject({ sent: 2, failed: 10 });
    expect(sms.lastHour.successPercent).toBeCloseTo((2 / 12) * 100, 5);
    expect(sms.lastDay.counts).toMatchObject({ sent: 2, failed: 14 });
    expect(sms.projectsAffected).toEqual({
      lastHour: { server: 1, project: 0 },
      // The project whose failure was before the last 24 hours is gone.
      lastDay: { server: 2, project: 0 },
    });
    expect(email.lastHour.counts).toMatchObject({ sent: 0, failed: 3 });
    expect(email.lastDay.counts).toMatchObject({ failed: 4 });
    expect(email.projectsAffected).toEqual({
      lastHour: { server: 0, project: 1 },
      lastDay: { server: 0, project: 2 },
    });
    expect(
      answer.reasons.map(
        (reason: NotificationDeliveryReasonSummary): unknown => {
          return [
            reason.channel,
            reason.config,
            reason.label,
            reason.lastHour,
            reason.lastDay,
          ];
        },
      ),
    ).toEqual([
      ["sms", "server", "Twilio 20003", 10, 10],
      ["email", "project", "SMTP 535", 3, 4],
      ["sms", "server", "Twilio 30034", 0, 4],
    ]);
    expect(answer.onCallPages.lastHour.counts).toMatchObject({
      sent: 2,
      failed: 10,
    });
    expect(answer.policyRunsNotStarted).toEqual({ lastHour: 1, lastDay: 1 });
  });

  test("the support bundle's 24 hours, by the hour, the oldest first", async () => {
    await writeADay();

    const read: NotificationDeliveryLedgerRead | null =
      await NotificationDeliveryLedger.read(NOW);
    const hours: Array<NotificationDeliveryHourBucket> =
      NotificationDeliveryLedgerUtil.getHourBuckets(read!, NOW);

    expect(hours).toHaveLength(24);
    expect(hours[0]!.hourStart).toBe("2026-12-03T11:00:00.000Z");
    expect(hours[23]!.hourStart).toBe("2026-12-04T10:00:00.000Z");
    expect(hours[23]!.counts).toEqual(
      expect.arrayContaining([
        {
          channel: "sms",
          config: "server",
          isOnCallPage: true,
          outcome: "failed",
          reason: "twilio:20003",
          count: 10,
        },
        {
          channel: "on_call_policy",
          config: "server",
          isOnCallPage: true,
          outcome: "not_started",
          reason: "",
          count: 1,
        },
      ]),
    );
    expect(hours[22]!.counts).toEqual([
      {
        channel: "email",
        config: "project",
        isOnCallPage: false,
        outcome: "failed",
        reason: "smtp:535",
        count: 4,
      },
    ]);
    expect(JSON.stringify(hours)).not.toMatch(/c1a10000/);
  });

  test("Admin Health's facts: the last hour's on-call pages, by channel and reason, in one round trip", async () => {
    await writeADay();
    valkey.execs = 0;

    const facts: NotificationDeliveryFacts | null =
      await NotificationDeliveryLedger.readFacts(NOW);

    expect(valkey.execs).toBe(1);
    expect(facts).toEqual({
      onCallPagesLastHour: {
        sent: 2,
        failed: 10,
        notSent: 0,
        delivered: 0,
        undelivered: 0,
        answered: 0,
        notAnswered: 0,
      },
      onCallFailuresLastHour: [
        { channel: "sms", reason: "twilio:20003", count: 10 },
      ],
      policyRunsNotStartedLastHour: 1,
      // A project's own mail server's emails are not the server's account's.
      emailReputation: { sent: 0, bounced: 0, complained: 0 },
    });
    expect(NotificationDeliveryLedgerUtil.isOnCallPagesFailing(facts)).toBe(
      true,
    );
  });

  test("an hour after the failures stop, the facts say none", async () => {
    await writeADay();

    const facts: NotificationDeliveryFacts | null =
      await NotificationDeliveryLedger.readFacts(
        new Date(at("2026-12-04T10:21:00.000Z").getTime() + HOUR_MS),
      );

    expect(facts!.onCallFailuresLastHour).toEqual([]);
    expect(NotificationDeliveryLedgerUtil.isOnCallPagesFailing(facts)).toBe(
      false,
    );
  });

  test("a field this version does not write, or a reason it does not keep, is left out", () => {
    expect(
      NotificationDeliveryLedger.toHourCounts(
        {
          "sms|server|1|failed|twilio:20003": "2",
          "sms|server|1|exploded|": "1",
          "pager|server|1|failed|": "1",
          "sms|server|1|failed|phone:15551234567": "1",
          "sms|server|1|sent|": "0",
          "sms|server|1|sent": "4",
        },
        0,
      ),
    ).toEqual([
      {
        channel: "sms",
        config: "server",
        isOnCallPage: true,
        outcome: "failed",
        reason: "twilio:20003",
        count: 2,
        hourMs: 0,
      },
    ]);
    expect(
      NotificationDeliveryLedger.toMinuteCounts({
        [`${MINUTE_MS}|email|project|0|failed|smtp:550`]: "3",
        "email|project|0|failed|smtp:550": "3",
        [`soon|email|project|0|failed|smtp:550`]: "3",
      }),
    ).toEqual([
      {
        channel: "email",
        config: "project",
        isOnCallPage: false,
        outcome: "failed",
        reason: "smtp:550",
        count: 3,
        minuteMs: MINUTE_MS,
      },
    ]);
  });
});

describe("every sender's record is counted, with no exporter", () => {
  test("ten on-call SMS Twilio refused: ten failures under SMS, with Twilio's code, and never the number", async () => {
    const projectId: ObjectID = new ObjectID(PROJECT_A);

    for (let index: number = 0; index < 10; index++) {
      await expect(
        NotificationDeliveryMetrics.measureDispatch(
          {
            channel: NotificationDeliveryChannel.SMS,
            isOnCallPage: true,
            projectId: projectId,
          },
          async (dispatch: NotificationDispatch): Promise<void> => {
            dispatch.setProvider(NotificationDeliveryProvider.Twilio);
            throw twilioRefusal(20003);
          },
        ),
      ).rejects.toThrow("Authenticate");
    }

    await flush();

    const answer: NotificationDeliveryAnswer =
      NotificationDeliveryLedgerUtil.summarize(
        (await NotificationDeliveryLedger.read(new Date()))!,
        new Date(),
      );

    expect(
      channelOf(answer, NotificationDeliveryLedgerChannel.SMS).lastHour.counts
        .failed,
    ).toBe(10);
    expect(answer.reasons).toEqual([
      expect.objectContaining({
        channel: "sms",
        config: "server",
        reason: "twilio:20003",
        label: "Twilio 20003",
        lastHour: 10,
      }),
    ]);
    expect(
      channelOf(answer, NotificationDeliveryLedgerChannel.SMS).projectsAffected
        .lastHour,
    ).toEqual({ server: 1, project: 0 });
    expect(valkey.getEveryKeyAndField().join("\n")).not.toContain("5551234567");
  });

  test("a project's own account is counted apart from the server's, and a reason the sender said wins over what it threw", async () => {
    await expect(
      NotificationDeliveryMetrics.measureDispatch(
        { channel: NotificationDeliveryChannel.Email, isOnCallPage: true },
        async (dispatch: NotificationDispatch): Promise<void> => {
          dispatch.setProvider(
            NotificationDeliveryProvider.SMTP,
            NotificationProviderConfig.Project,
          );
          dispatch.setFailureReason("smtp:535");
          throw Object.assign(new Error("Greeting never received"), {
            code: "ETIMEDOUT",
          });
        },
      ),
    ).rejects.toThrow();

    await flush();

    const facts: NotificationDeliveryFacts | null =
      await NotificationDeliveryLedger.readFacts(new Date());

    expect(facts!.onCallFailuresLastHour).toEqual([
      { channel: "email", reason: "smtp:535", count: 1 },
    ]);
    expect(
      Array.from(valkey.hashes.values())
        .flatMap((hash: Map<string, number>): Array<string> => {
          return Array.from(hash.keys());
        })
        .every((field: string): boolean => {
          return field.includes("email|project|1|failed|smtp:535");
        }),
    ).toBe(true);
  });

  test("a status a provider reported later, a message not sent on purpose, one that failed before it was sent", async () => {
    NotificationDeliveryMetrics.recordDelivery({
      channel: NotificationDeliveryChannel.WhatsApp,
      provider: NotificationDeliveryProvider.MetaWhatsApp,
      isOnCallPage: true,
      status: NotificationDeliveryStatus.Undelivered,
      reason: "meta:131026",
      projectId: PROJECT_B,
    });
    NotificationDeliveryMetrics.recordNotSent({
      channel: NotificationDeliveryChannel.SMS,
      isOnCallPage: true,
    });
    NotificationDeliveryMetrics.recordFailedBeforeSend(
      {
        channel: NotificationDeliveryChannel.Slack,
        isOnCallPage: false,
        projectId: PROJECT_C,
      },
      "slack:channel_not_found",
    );

    await flush();

    const answer: NotificationDeliveryAnswer =
      NotificationDeliveryLedgerUtil.summarize(
        (await NotificationDeliveryLedger.read(new Date()))!,
        new Date(),
      );

    expect(
      channelOf(answer, NotificationDeliveryLedgerChannel.WhatsApp).lastHour
        .counts.undelivered,
    ).toBe(1);
    expect(
      channelOf(answer, NotificationDeliveryLedgerChannel.SMS).lastHour.counts
        .notSent,
    ).toBe(1);
    expect(
      channelOf(answer, NotificationDeliveryLedgerChannel.Slack).lastHour.counts
        .failed,
    ).toBe(1);
    expect(
      answer.reasons.map(
        (reason: NotificationDeliveryReasonSummary): string => {
          return reason.reason;
        },
      ),
    ).toEqual(["meta:131026", "slack:channel_not_found"]);
    expect(
      channelOf(answer, NotificationDeliveryLedgerChannel.WhatsApp)
        .projectsAffected.lastHour.server,
    ).toBe(1);
  });

  test("an on-call policy run that never started is counted, apart from every channel", async () => {
    OnCallPolicyStartFailures.report({
      projectId: new ObjectID(PROJECT_A),
      record: { triggeredByIncidentId: ObjectID.generate() },
      policyId: ObjectID.generate(),
      error: new Error("The policy could not be read."),
    });

    await flush();

    const facts: NotificationDeliveryFacts | null =
      await NotificationDeliveryLedger.readFacts(new Date());

    expect(facts!.policyRunsNotStartedLastHour).toBe(1);
    expect(facts!.onCallFailuresLastHour).toEqual([]);
    expect(
      NotificationDeliveryLedgerUtil.getFailures(facts!.onCallPagesLastHour),
    ).toBe(0);
  });
});
