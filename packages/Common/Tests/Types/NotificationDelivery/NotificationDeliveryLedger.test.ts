import NotificationDeliveryLedgerUtil, {
  NOTIFICATION_DELIVERY_CHANNELS,
  NotificationDeliveryAnswer,
  NotificationDeliveryCounts,
  NotificationDeliveryFacts,
  NotificationDeliveryLedgerChannel,
  NotificationDeliveryLedgerConfig,
  NotificationDeliveryLedgerHourCount,
  NotificationDeliveryLedgerKey,
  NotificationDeliveryLedgerMinuteCount,
  NotificationDeliveryLedgerOutcome,
  ON_CALL_PAGES_FAILING_MIN_COUNT,
  ON_CALL_PAGES_FAILING_MIN_SHARE,
} from "../../../Types/NotificationDelivery/NotificationDeliveryLedger";
import { describe, expect, test } from "@jest/globals";

/*
 * HOW EVERY PROJECT'S NOTIFICATIONS WENT, AS READ BACK (#12948).
 *
 * What OneUptime Health > Delivery, the support bundle and Admin Health
 * make of the counts Valkey keeps: each count's field as it is kept and
 * read back, the success rate, the last hour's window, and when on-call
 * pages fail as Admin Health says it - at least 5 failed or never arrived
 * in the last hour, and at least 20% of those sent - with the reasons it
 * names.
 */

const NOW: Date = new Date("2026-12-04T10:30:00.000Z");

const MINUTE_MS: number = 60 * 1000;

function counts(
  overrides: Partial<NotificationDeliveryCounts> = {},
): NotificationDeliveryCounts {
  return {
    sent: 0,
    failed: 0,
    notSent: 0,
    delivered: 0,
    undelivered: 0,
    answered: 0,
    notAnswered: 0,
    ...overrides,
  };
}

function facts(
  pages: Partial<NotificationDeliveryCounts>,
  failures: NotificationDeliveryFacts["onCallFailuresLastHour"] = [],
): NotificationDeliveryFacts {
  return {
    onCallPagesLastHour: counts(pages),
    onCallFailuresLastHour: failures,
    policyRunsNotStartedLastHour: 0,
  };
}

function minute(
  iso: string,
  key: Partial<NotificationDeliveryLedgerKey> & { count?: number },
): NotificationDeliveryLedgerMinuteCount {
  return {
    channel: NotificationDeliveryLedgerChannel.SMS,
    config: NotificationDeliveryLedgerConfig.Server,
    isOnCallPage: true,
    outcome: NotificationDeliveryLedgerOutcome.Failed,
    reason: "",
    count: 1,
    ...key,
    minuteMs: new Date(iso).getTime(),
  };
}

describe("a count's field, as Valkey keeps it", () => {
  test("is read back as written", () => {
    const key: NotificationDeliveryLedgerKey = {
      channel: NotificationDeliveryLedgerChannel.MicrosoftTeams,
      config: NotificationDeliveryLedgerConfig.Project,
      isOnCallPage: true,
      outcome: NotificationDeliveryLedgerOutcome.Undelivered,
      reason: "http:403",
    };

    expect(NotificationDeliveryLedgerUtil.toField(key)).toBe(
      "microsoft_teams|project|1|undelivered|http:403",
    );
    expect(
      NotificationDeliveryLedgerUtil.parseField(
        NotificationDeliveryLedgerUtil.toField(key),
      ),
    ).toEqual(key);
    expect(
      NotificationDeliveryLedgerUtil.parseField("email|server|0|sent|"),
    ).toEqual({
      channel: NotificationDeliveryLedgerChannel.Email,
      config: NotificationDeliveryLedgerConfig.Server,
      isOnCallPage: false,
      outcome: NotificationDeliveryLedgerOutcome.Sent,
      reason: "",
    });
  });

  test("one this version does not write is not read", () => {
    for (const field of [
      "",
      "sms|server|1|failed",
      "sms|server|1|failed|twilio:20003|extra",
      "fax|server|1|failed|",
      "sms|tenant|1|failed|",
      "sms|server|yes|failed|",
      "sms|server|1|lost|",
      "sms|server|1|failed|Twilio refused +15551234567",
      "sms|server|1|failed|smtp:someone@example.com",
    ]) {
      expect(NotificationDeliveryLedgerUtil.parseField(field)).toBeNull();
    }
  });

  test("a reason is named as the page and the findings name it", () => {
    expect(NotificationDeliveryLedgerUtil.getReasonLabel("twilio:20003")).toBe(
      "Twilio 20003",
    );
    expect(NotificationDeliveryLedgerUtil.getReasonLabel("smtp:535")).toBe(
      "SMTP 535",
    );
    expect(NotificationDeliveryLedgerUtil.getReasonLabel("meta:131026")).toBe(
      "Meta 131026",
    );
    expect(
      NotificationDeliveryLedgerUtil.getReasonLabel("net:ECONNREFUSED"),
    ).toBe("ECONNREFUSED");
    expect(NotificationDeliveryLedgerUtil.getReasonLabel("")).toBe("");
    expect(
      NotificationDeliveryLedgerUtil.getReasonLabel("not a reason at all"),
    ).toBe("");
  });
});

describe("a success rate", () => {
  test("is of the messages handed to a provider, less those it refused or never delivered", () => {
    expect(
      NotificationDeliveryLedgerUtil.getSuccessPercent(
        counts({ sent: 8, failed: 2, undelivered: 2 }),
      ),
    ).toBe(60);
    expect(
      NotificationDeliveryLedgerUtil.getSuccessPercent(
        counts({ sent: 10, delivered: 10 }),
      ),
    ).toBe(100);
  });

  test("leaves out what was not sent on purpose, and is none when nothing was handed over", () => {
    expect(
      NotificationDeliveryLedgerUtil.getSuccessPercent(
        counts({ sent: 1, notSent: 99 }),
      ),
    ).toBe(100);
    expect(
      NotificationDeliveryLedgerUtil.getSuccessPercent(counts({ notSent: 3 })),
    ).toBeNull();
    expect(
      NotificationDeliveryLedgerUtil.getSuccessPercent(counts()),
    ).toBeNull();
  });
});

describe("the last hour", () => {
  test("starts at the minute an hour ago, and takes a minute a clock ahead already counted", () => {
    const read: Array<NotificationDeliveryLedgerMinuteCount> = [
      minute("2026-12-04T09:29:00.000Z", { count: 1 }),
      minute("2026-12-04T09:30:00.000Z", { count: 2 }),
      minute("2026-12-04T10:31:00.000Z", { count: 4 }),
      minute("2026-12-04T10:32:00.000Z", { count: 8 }),
    ];

    expect(
      NotificationDeliveryLedgerUtil.getLastHour(read, NOW.getTime()).map(
        (entry: { count: number }): number => {
          return entry.count;
        },
      ),
    ).toEqual([2, 4]);
  });

  test("the hours read: this one, the one before, and the one the day starts in; the day's 24, this one last", () => {
    const hourMs: number = Date.UTC(2026, 11, 4, 10);

    expect(
      NotificationDeliveryLedgerUtil.getMinuteHours(NOW.getTime()),
    ).toEqual([hourMs, hourMs - 60 * MINUTE_MS, Date.UTC(2026, 11, 3, 10)]);

    const day: Array<number> = NotificationDeliveryLedgerUtil.getDayHours(
      NOW.getTime(),
    );

    expect(day).toHaveLength(24);
    expect(day[0]).toBe(Date.UTC(2026, 11, 3, 11));
    expect(day[23]).toBe(hourMs);
  });
});

describe("the page's answer", () => {
  test("lists every channel in order, and leaves on-call policy runs out of the channels and the reasons", () => {
    const answer: NotificationDeliveryAnswer =
      NotificationDeliveryLedgerUtil.summarize(
        {
          minutes: [
            minute("2026-12-04T10:00:00.000Z", {
              channel: NotificationDeliveryLedgerChannel.OnCallPolicy,
              outcome: NotificationDeliveryLedgerOutcome.NotStarted,
              count: 2,
            }),
            minute("2026-12-04T10:01:00.000Z", {
              outcome: NotificationDeliveryLedgerOutcome.Sent,
              count: 7,
            }),
          ],
          hours: [],
          projects: [],
        },
        NOW,
      );

    expect(
      answer.channels.map((channel: { channel: string }): string => {
        return channel.channel;
      }),
    ).toEqual([...NOTIFICATION_DELIVERY_CHANNELS]);
    expect(answer.reasons).toEqual([]);
    expect(answer.onCallPages.lastHour).toEqual({
      counts: counts({ sent: 7 }),
      successPercent: 100,
    });
    expect(answer.policyRunsNotStarted.lastHour).toBe(2);
    expect(answer.isChecked).toBe(true);
    expect(answer.checkedAt).toBe(NOW.toISOString());
  });

  test("when Valkey could not be read, says nothing of delivery", () => {
    expect(NotificationDeliveryLedgerUtil.getUncheckedAnswer(NOW)).toEqual({
      isChecked: false,
      checkedAt: NOW.toISOString(),
      channels: [],
      reasons: [],
      onCallPages: {
        lastHour: { counts: counts(), successPercent: null },
        lastDay: { counts: counts(), successPercent: null },
      },
      policyRunsNotStarted: { lastHour: 0, lastDay: 0 },
      emailReputation: { sent: 0, bounced: 0, complained: 0 },
    });
  });
});

/*
 * The server's own emails of the last 24 hours, and those its mail service
 * said later bounced for good or were marked as spam (#12950): the rates
 * Settings > Emails shows and Admin Health warns of.
 */
describe("the server's email bounces and spam complaints", () => {
  function emailHour(
    iso: string,
    key: Partial<NotificationDeliveryLedgerKey> & { count?: number },
  ): NotificationDeliveryLedgerHourCount {
    return {
      channel: NotificationDeliveryLedgerChannel.Email,
      config: NotificationDeliveryLedgerConfig.Server,
      isOnCallPage: false,
      outcome: NotificationDeliveryLedgerOutcome.Sent,
      reason: "",
      count: 1,
      ...key,
      hourMs: new Date(iso).getTime(),
    };
  }

  test("are counted over the last 24 hours, of the server's own emails only", () => {
    expect(
      NotificationDeliveryLedgerUtil.getEmailReputation(
        {
          minutes: [],
          hours: [
            emailHour("2026-12-04T10:00:00.000Z", { count: 400 }),
            emailHour("2026-12-04T09:00:00.000Z", {
              outcome: NotificationDeliveryLedgerOutcome.Undelivered,
              reason: "smtp:550",
              count: 3,
            }),
            emailHour("2026-12-03T11:00:00.000Z", {
              outcome: NotificationDeliveryLedgerOutcome.Complained,
            }),
            // A project's own mail server is its own account.
            emailHour("2026-12-04T10:00:00.000Z", {
              config: NotificationDeliveryLedgerConfig.Project,
              outcome: NotificationDeliveryLedgerOutcome.Undelivered,
              count: 50,
            }),
            // Not an email.
            emailHour("2026-12-04T10:00:00.000Z", {
              channel: NotificationDeliveryLedgerChannel.SMS,
              outcome: NotificationDeliveryLedgerOutcome.Undelivered,
              count: 9,
            }),
            // The hour the day starts in is read by the minute.
            emailHour("2026-12-03T10:00:00.000Z", {
              outcome: NotificationDeliveryLedgerOutcome.Complained,
              count: 7,
            }),
          ],
        },
        NOW,
      ),
    ).toEqual({ sent: 400, bounced: 3, complained: 1 });
  });

  test("a complaint is neither a failure nor a delivery on the page, and its field reads back", () => {
    const complaint: NotificationDeliveryLedgerKey = {
      channel: NotificationDeliveryLedgerChannel.Email,
      config: NotificationDeliveryLedgerConfig.Server,
      isOnCallPage: false,
      outcome: NotificationDeliveryLedgerOutcome.Complained,
      reason: "",
    };

    expect(
      NotificationDeliveryLedgerUtil.parseField(
        NotificationDeliveryLedgerUtil.toField(complaint),
      ),
    ).toEqual(complaint);

    const answer: NotificationDeliveryAnswer =
      NotificationDeliveryLedgerUtil.summarize(
        {
          minutes: [
            minute("2026-12-04T10:01:00.000Z", { ...complaint, count: 4 }),
          ],
          hours: [emailHour("2026-12-04T10:00:00.000Z", { ...complaint })],
          projects: [],
        },
        NOW,
      );

    expect(answer.reasons).toEqual([]);
    expect(answer.emailReputation).toEqual({
      sent: 0,
      bounced: 0,
      complained: 1,
    });
  });
});

describe("on-call pages failing, as Admin Health says it", () => {
  test("at least 5 failed or never arrived, and at least 20% of those sent", () => {
    expect(ON_CALL_PAGES_FAILING_MIN_COUNT).toBe(5);
    expect(ON_CALL_PAGES_FAILING_MIN_SHARE).toBe(0.2);

    expect(
      NotificationDeliveryLedgerUtil.isOnCallPagesFailing(
        facts({ sent: 20, failed: 5 }),
      ),
    ).toBe(true);
    expect(
      NotificationDeliveryLedgerUtil.isOnCallPagesFailing(
        facts({ sent: 21, failed: 5 }),
      ),
    ).toBe(false);
    expect(
      NotificationDeliveryLedgerUtil.isOnCallPagesFailing(facts({ failed: 4 })),
    ).toBe(false);
    // A page the provider took and later said never arrived is one that failed.
    expect(
      NotificationDeliveryLedgerUtil.isOnCallPagesFailing(
        facts({ sent: 20, undelivered: 5 }),
      ),
    ).toBe(true);
    // Pages not sent on purpose are neither.
    expect(
      NotificationDeliveryLedgerUtil.isOnCallPagesFailing(
        facts({ notSent: 50 }),
      ),
    ).toBe(false);
  });

  test("never when nothing was read", () => {
    expect(NotificationDeliveryLedgerUtil.isOnCallPagesFailing(null)).toBe(
      false,
    );
    expect(NotificationDeliveryLedgerUtil.isOnCallPagesFailing(undefined)).toBe(
      false,
    );
  });

  test("names the top three reasons, by channel, and counts the rest together", () => {
    expect(
      NotificationDeliveryLedgerUtil.describeFailures(
        facts({ failed: 12 }, [
          {
            channel: NotificationDeliveryLedgerChannel.SMS,
            reason: "twilio:20003",
            count: 9,
          },
          {
            channel: NotificationDeliveryLedgerChannel.Email,
            reason: "smtp:535",
            count: 3,
          },
        ]),
      ),
    ).toBe("SMS: Twilio 20003 (9); Email: SMTP 535 (3)");

    expect(
      NotificationDeliveryLedgerUtil.describeFailures(
        facts({ failed: 10 }, [
          {
            channel: NotificationDeliveryLedgerChannel.Call,
            reason: "twilio:21215",
            count: 4,
          },
          {
            channel: NotificationDeliveryLedgerChannel.Push,
            reason: "",
            count: 3,
          },
          {
            channel: NotificationDeliveryLedgerChannel.Webhook,
            reason: "net:ECONNREFUSED",
            count: 1,
          },
          {
            channel: NotificationDeliveryLedgerChannel.Slack,
            reason: "slack:not_in_channel",
            count: 1,
          },
          {
            channel: NotificationDeliveryLedgerChannel.Telegram,
            reason: "telegram:403",
            count: 1,
          },
        ]),
      ),
    ).toBe(
      "Phone call: Twilio 21215 (4); Push notification: no error code (3); Webhook: ECONNREFUSED (1); other reasons (2)",
    );

    // Counts that name no failure say no code rather than nothing.
    expect(
      NotificationDeliveryLedgerUtil.describeFailures(facts({ failed: 5 })),
    ).toBe("no error code");
  });

  test("by the minute: the failures of more than an hour ago are not read", () => {
    const failures: Array<NotificationDeliveryLedgerMinuteCount> = [
      minute("2026-12-04T09:25:00.000Z", { reason: "twilio:20003", count: 9 }),
    ];

    expect(
      NotificationDeliveryLedgerUtil.isOnCallPagesFailing(
        NotificationDeliveryLedgerUtil.getFacts(
          failures,
          new Date("2026-12-04T10:25:00.000Z"),
        ),
      ),
    ).toBe(true);
    expect(
      NotificationDeliveryLedgerUtil.isOnCallPagesFailing(
        NotificationDeliveryLedgerUtil.getFacts(
          failures,
          new Date("2026-12-04T10:26:00.000Z"),
        ),
      ),
    ).toBe(false);
  });
});
