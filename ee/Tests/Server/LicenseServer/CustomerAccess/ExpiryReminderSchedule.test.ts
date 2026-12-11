import { describe, expect, test } from "@jest/globals";
import { ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS } from "Common/Types/EnterpriseLicense/EnterpriseLicensePeriods";
import EnterpriseLicenseReminderStage from "Common/Types/EnterpriseLicense/EnterpriseLicenseReminderStage";
import {
  DueReminder,
  getDueReminder,
  getReminderDedupKey,
  getReminderStages,
  STAGE_CATCH_UP_HOURS,
} from "../../../../Server/LicenseServer/CustomerAccess/ExpiryReminderSchedule";

/*
 * WHEN A LICENSE'S CUSTOMER IS REMINDED OF ITS EXPIRY (#13779).
 *
 * A few reminders, each once, each when there is something new to say -
 * not one a day for two months. The daily job sends the latest stage due,
 * within a day and a half of it falling due, and claims it by its key.
 */

const HOUR_IN_MS: number = 60 * 60 * 1000;
const DAY_IN_MS: number = 24 * HOUR_IN_MS;
const EXPIRES_AT: Date = new Date("2027-03-01T00:00:00.000Z");
const GRACE_ENDS_AT: Date = new Date(
  EXPIRES_AT.getTime() + ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS * DAY_IN_MS,
);

const at: (base: Date, days: number, hours?: number) => Date = (
  base: Date,
  days: number,
  hours: number = 0,
): Date => {
  return new Date(base.getTime() + days * DAY_IN_MS + hours * HOUR_IN_MS);
};

const stageAt: (
  now: Date,
  reminderDays?: number,
) => EnterpriseLicenseReminderStage | null = (
  now: Date,
  reminderDays: number = 45,
): EnterpriseLicenseReminderStage | null => {
  const due: DueReminder | null = getDueReminder({
    expiresAt: EXPIRES_AT,
    reminderDays,
    now,
  });

  return due ? due.stage : null;
};

describe("the expiry reminder stages", () => {
  test("seven, in order: the first notice, two weeks, a week and a day before, on the day, and the grace period's last week and end", () => {
    const stages: Array<DueReminder> = getReminderStages({
      expiresAt: EXPIRES_AT,
      reminderDays: 45,
    });

    expect(
      stages.map((reminder: DueReminder): [string, string] => {
        return [reminder.stage, reminder.dueAt.toISOString()];
      }),
    ).toEqual([
      [
        EnterpriseLicenseReminderStage.FirstNotice,
        at(EXPIRES_AT, -45).toISOString(),
      ],
      [
        EnterpriseLicenseReminderStage.TwoWeeks,
        at(EXPIRES_AT, -14).toISOString(),
      ],
      [
        EnterpriseLicenseReminderStage.OneWeek,
        at(EXPIRES_AT, -7).toISOString(),
      ],
      [EnterpriseLicenseReminderStage.OneDay, at(EXPIRES_AT, -1).toISOString()],
      [EnterpriseLicenseReminderStage.Expired, EXPIRES_AT.toISOString()],
      [
        EnterpriseLicenseReminderStage.GraceEnding,
        at(GRACE_ENDS_AT, -7).toISOString(),
      ],
      [EnterpriseLicenseReminderStage.GraceEnded, GRACE_ENDS_AT.toISOString()],
    ]);
  });

  test("Settings' reminder days move the first notice", () => {
    expect(
      getReminderStages({ expiresAt: EXPIRES_AT, reminderDays: 30 })[0],
    ).toEqual({
      stage: EnterpriseLicenseReminderStage.FirstNotice,
      dueAt: at(EXPIRES_AT, -30),
    });
  });

  test("a reminder period shorter than a stage leaves that stage out", () => {
    expect(
      getReminderStages({ expiresAt: EXPIRES_AT, reminderDays: 10 }).map(
        (reminder: DueReminder): string => {
          return reminder.stage;
        },
      ),
    ).toEqual([
      EnterpriseLicenseReminderStage.FirstNotice,
      EnterpriseLicenseReminderStage.OneWeek,
      EnterpriseLicenseReminderStage.OneDay,
      EnterpriseLicenseReminderStage.Expired,
      EnterpriseLicenseReminderStage.GraceEnding,
      EnterpriseLicenseReminderStage.GraceEnded,
    ]);
  });

  test("a first notice on another stage's day is that stage, never two emails the same day", () => {
    for (const days of [14, 7, 1]) {
      const stages: Array<string> = getReminderStages({
        expiresAt: EXPIRES_AT,
        reminderDays: days,
      }).map((reminder: DueReminder): string => {
        return reminder.stage;
      });

      expect({ days, firstNotice: stages.includes("FirstNotice") }).toEqual({
        days,
        firstNotice: false,
      });
    }
  });

  test("no reminder period: only the reminders on and after the expiry", () => {
    expect(
      getReminderStages({ expiresAt: EXPIRES_AT, reminderDays: 0 }).map(
        (reminder: DueReminder): string => {
          return reminder.stage;
        },
      ),
    ).toEqual([
      EnterpriseLicenseReminderStage.Expired,
      EnterpriseLicenseReminderStage.GraceEnding,
      EnterpriseLicenseReminderStage.GraceEnded,
    ]);
  });
});

describe("the reminder due now", () => {
  test("each stage is due from the moment it falls due", () => {
    expect(stageAt(at(EXPIRES_AT, -45))).toBe("FirstNotice");
    expect(stageAt(at(EXPIRES_AT, -14))).toBe("TwoWeeks");
    expect(stageAt(at(EXPIRES_AT, -7))).toBe("OneWeek");
    expect(stageAt(at(EXPIRES_AT, -1))).toBe("OneDay");
    expect(stageAt(EXPIRES_AT)).toBe("Expired");
    expect(stageAt(at(GRACE_ENDS_AT, -7))).toBe("GraceEnding");
    expect(stageAt(at(GRACE_ENDS_AT, 0, 1))).toBe("GraceEnded");
  });

  test("and for a day and a half after: the next daily run still sends a stage one run missed", () => {
    expect(stageAt(at(EXPIRES_AT, -14, 35))).toBe("TwoWeeks");
    expect(stageAt(at(EXPIRES_AT, -14, STAGE_CATCH_UP_HOURS))).toBeNull();
  });

  test("between stages, nothing is due: no email every day", () => {
    expect(stageAt(at(EXPIRES_AT, -60))).toBeNull();
    expect(stageAt(at(EXPIRES_AT, -30))).toBeNull();
    expect(stageAt(at(EXPIRES_AT, -10))).toBeNull();
    expect(stageAt(at(EXPIRES_AT, 10))).toBeNull();
  });

  test("a license issued with less time left than a stage is not sent that stage late", () => {
    // Issued 20 days before it expires: the first notice fell due 25 days ago.
    expect(stageAt(at(EXPIRES_AT, -20))).toBeNull();
  });

  test("a day the job missed never sends two reminders at once: only the latest stage due", () => {
    // The two-week reminder fell due 6 days ago, the one-week one an hour ago.
    expect(stageAt(at(EXPIRES_AT, -7, 1))).toBe("OneWeek");
  });

  test("an abandoned license goes quiet after the grace period ends", () => {
    expect(stageAt(at(GRACE_ENDS_AT, 2))).toBeNull();
    expect(stageAt(at(GRACE_ENDS_AT, 30))).toBeNull();
    expect(stageAt(at(GRACE_ENDS_AT, 365))).toBeNull();
  });

  test("a daily run anywhere in the day sends every stage exactly once in a license's life", () => {
    for (const runHour of [0, 3, 9, 17, 23]) {
      const sent: Array<string> = [];
      let day: Date = at(EXPIRES_AT, -60, runHour);

      while (day.getTime() < at(GRACE_ENDS_AT, 10).getTime()) {
        const stage: EnterpriseLicenseReminderStage | null = stageAt(day);

        // The job claims each stage by its key: a second run sends nothing.
        if (stage && !sent.includes(stage)) {
          sent.push(stage);
        }

        day = at(day, 1);
      }

      expect({ runHour, sent }).toEqual({
        runHour,
        sent: [
          "FirstNotice",
          "TwoWeeks",
          "OneWeek",
          "OneDay",
          "Expired",
          "GraceEnding",
          "GraceEnded",
        ],
      });
    }
  });
});

describe("the key a reminder is claimed with", () => {
  test("names the stage and the expiry it is for", () => {
    expect(
      getReminderDedupKey({
        stage: EnterpriseLicenseReminderStage.OneWeek,
        expiresAt: EXPIRES_AT,
      }),
    ).toBe("ExpiryReminder:OneWeek:2027-03-01T00:00:00.000Z");
  });

  test("a renewal - a new expiry - gets keys of its own, so its stages start over", () => {
    const renewedTo: Date = at(EXPIRES_AT, 365);

    expect(
      getReminderDedupKey({
        stage: EnterpriseLicenseReminderStage.OneWeek,
        expiresAt: renewedTo,
      }),
    ).not.toBe(
      getReminderDedupKey({
        stage: EnterpriseLicenseReminderStage.OneWeek,
        expiresAt: EXPIRES_AT,
      }),
    );
  });
});
