import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  NotificationDeliveryCounts,
  NotificationDeliveryFacts,
  NotificationDeliveryLedgerChannel,
} from "../../../Types/NotificationDelivery/NotificationDeliveryLedger";
import { describe, expect, test } from "@jest/globals";

/*
 * ON-CALL PAGES THAT FAIL TO DELIVER, ON ONEUPTIME HEALTH (#12948).
 *
 * Every project's on-call pages are counted in Valkey, exporter or not, and
 * Admin Health judges the last hour's:
 *
 *   - something to fix once at least 5 failed or never arrived, and at
 *     least 20% of those sent - a few pages to numbers that do not exist on
 *     a busy server are not the server failing - with the top reasons, by
 *     channel and code, never a number or an address;
 *   - worth a look when an on-call policy's run never started, so it paged
 *     nobody;
 *   - looked into on OneUptime Health > Delivery;
 *   - gone an hour after the failures stop: the reader reads the last hour
 *     by the minute (NotificationDeliveryLedger.test.ts);
 *   - never said when the counts were not read, and then the check is not
 *     listed among those that ran.
 */

const CHECKED_AT: string = "2026-12-04T10:30:00.000Z";

function pages(
  overrides: Partial<NotificationDeliveryCounts>,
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

function delivery(
  data: Partial<NotificationDeliveryFacts> = {},
): NotificationDeliveryFacts {
  return {
    onCallPagesLastHour: pages({}),
    onCallFailuresLastHour: [],
    policyRunsNotStartedLastHour: 0,
    ...data,
  };
}

function facts(
  notificationDelivery: NotificationDeliveryFacts | null | undefined,
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    notificationDelivery: notificationDelivery,
    version: {
      current: "18.1.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
  };
}

const TWELVE_FAILED: NotificationDeliveryFacts = delivery({
  onCallPagesLastHour: pages({ sent: 30, failed: 9, undelivered: 3 }),
  onCallFailuresLastHour: [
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
  ],
});

describe("on-call pages that fail to deliver", () => {
  test("12 of 39 in the last hour: something to fix, with the top reasons, looked into on the Delivery page", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(facts(TWELVE_FAILED));

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: InstallationHealthFindingId.OnCallPagesFailing,
      level: InstallationHealthLevel.Fix,
      title: "On-call pages",
      values: { reasons: "SMS: Twilio 20003 (9); Email: SMTP 535 (3)" },
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.delivery,
      sentence:
        "12 on-call pages failed to deliver in the last hour: SMS: Twilio 20003 (9); Email: SMTP 535 (3).",
      fixSentence:
        "Open Delivery under OneUptime Health to see what each code means and how many projects it affects, then fix the settings or the provider account it names: the server's under Settings, a project's own in that project.",
    });
    expect(INSTALLATION_HEALTH_ADMIN_PATHS.delivery).toBe(
      "/admin/health/delivery",
    );
  });

  test("never a number or an address in what it says", () => {
    const finding: InstallationHealthFinding = InstallationHealthUtil.evaluate(
      facts(TWELVE_FAILED),
    )[0]!;

    expect(JSON.stringify(finding)).not.toMatch(/@|\+\d|\d{8,}/);
  });

  test("not said below 5 failed, nor below 20% of those sent", () => {
    for (const notFailing of [
      delivery({ onCallPagesLastHour: pages({ sent: 0, failed: 4 }) }),
      delivery({ onCallPagesLastHour: pages({ sent: 100, failed: 19 }) }),
      delivery({ onCallPagesLastHour: pages({ notSent: 40 }) }),
      delivery(),
    ]) {
      expect(InstallationHealthUtil.evaluate(facts(notFailing))).toEqual([]);
    }

    expect(
      InstallationHealthUtil.evaluate(
        facts(
          delivery({
            onCallPagesLastHour: pages({ sent: 20, failed: 5 }),
            onCallFailuresLastHour: [
              {
                channel: NotificationDeliveryLedgerChannel.Call,
                reason: "twilio:21215",
                count: 5,
              },
            ],
          }),
        ),
      ).map((finding: InstallationHealthFinding): string => {
        return finding.sentence;
      }),
    ).toEqual([
      "5 on-call pages failed to deliver in the last hour: Phone call: Twilio 21215 (5).",
    ]);
  });

  test("one that failed with no code says so", () => {
    expect(
      InstallationHealthUtil.evaluate(
        facts(
          delivery({
            onCallPagesLastHour: pages({ failed: 6 }),
            onCallFailuresLastHour: [
              {
                channel: NotificationDeliveryLedgerChannel.Push,
                reason: "",
                count: 6,
              },
            ],
          }),
        ),
      )[0]!.sentence,
    ).toBe(
      "6 on-call pages failed to deliver in the last hour: Push notification: no error code (6).",
    );
  });
});

describe("on-call policy runs that never started", () => {
  test("worth a look, in words for one and for many", () => {
    const one: InstallationHealthFinding = InstallationHealthUtil.evaluate(
      facts(delivery({ policyRunsNotStartedLastHour: 1 })),
    )[0]!;

    expect(one).toMatchObject({
      id: InstallationHealthFindingId.OnCallPolicyRunsNotStarted,
      level: InstallationHealthLevel.Warn,
      title: "On-call policies",
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.delivery,
      sentence:
        "1 on-call policy run did not start in the last hour, and paged nobody.",
    });
    expect(
      InstallationHealthUtil.evaluate(
        facts(delivery({ policyRunsNotStartedLastHour: 3 })),
      )[0]!.sentence,
    ).toBe(
      "3 on-call policy runs did not start in the last hour, and paged nobody.",
    );
  });

  test("said beside the pages that failed, the pages first", () => {
    expect(
      InstallationHealthUtil.evaluate(
        facts({ ...TWELVE_FAILED, policyRunsNotStartedLastHour: 2 }),
      ).map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([
      InstallationHealthFindingId.OnCallPagesFailing,
      InstallationHealthFindingId.OnCallPolicyRunsNotStarted,
    ]);
  });
});

describe("whether delivery was checked", () => {
  test("the answer lists it once read, and reads back whole", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts(TWELVE_FAILED),
      addressProof: null,
      checkedAt: CHECKED_AT,
    });

    expect(answer.checked).toContain(
      InstallationHealthCheck.NotificationDelivery,
    );
    expect(
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer))),
    ).toEqual(answer);
  });

  test("counts that could not be read are not said to have been checked, and nothing is found in them", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts(null),
      addressProof: null,
      checkedAt: CHECKED_AT,
    });

    expect(answer.checked).not.toContain(
      InstallationHealthCheck.NotificationDelivery,
    );
    expect(answer.findings).toEqual([]);
  });
});
