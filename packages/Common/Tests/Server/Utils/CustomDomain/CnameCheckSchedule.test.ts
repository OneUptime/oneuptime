import CnameCheckSchedule, {
  CNAME_CHECK_RUN_INTERVAL_IN_MINUTES,
} from "../../../../Server/Utils/CustomDomain/CnameCheckSchedule";
import { describe, expect, test } from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * HOW OFTEN THE SWEEP LOOKS FOR A DOMAIN'S CNAME RECORD (#12165).
 *
 * The sweeps ran every 15 minutes and checked every unverified domain on
 * every run: 96 checks a day, forever, for a domain someone typed and never
 * pointed at OneUptime. These run the schedule over a fake clock - one run
 * every 15 minutes, as the crons fire - and count the checks.
 */

const MINUTE_MS: number = 60 * 1000;
const HOUR_MS: number = 60 * MINUTE_MS;
const DAY_MS: number = 24 * HOUR_MS;
const RUN_MS: number = CNAME_CHECK_RUN_INTERVAL_IN_MINUTES * MINUTE_MS;

// A domain added mid-run-slot, at 09:37:12 UTC on a Tuesday.
const ADDED: Date = new Date("2026-12-01T09:37:12.000Z");

// The runs the crons make: every 15 minutes, on the quarter hour, a few seconds in.
function runsBetween(from: Date, to: Date): Array<Date> {
  const runs: Array<Date> = [];
  let at: number = Math.ceil(from.getTime() / RUN_MS) * RUN_MS + 3_000;

  while (at < to.getTime()) {
    runs.push(new Date(at));
    at += RUN_MS;
  }

  return runs;
}

function checksBetween(since: Date, from: Date, to: Date): Array<Date> {
  return runsBetween(from, to).filter((runAt: Date): boolean => {
    return CnameCheckSchedule.isDue({ since, runAt });
  });
}

function after(date: Date, ms: number): Date {
  return new Date(date.getTime() + ms);
}

describe("CnameCheckSchedule", () => {
  test("in its first hour a domain is checked on every run", () => {
    const checks: Array<Date> = checksBetween(
      ADDED,
      ADDED,
      after(ADDED, HOUR_MS),
    );

    expect(checks).toHaveLength(4);
    expect(checks).toEqual(runsBetween(ADDED, after(ADDED, HOUR_MS)));
  });

  test("in its first day, on the first run of each hour after the first", () => {
    const checks: Array<Date> = checksBetween(
      ADDED,
      after(ADDED, HOUR_MS),
      after(ADDED, DAY_MS),
    );

    // 10:45 is past the first hour; the hours from 11:00 to 09:00 the next day.
    expect(checks).toHaveLength(23);
    for (const check of checks) {
      expect(check.getUTCMinutes()).toBe(0);
    }
  });

  test("unverified for a day to 30 days, it is checked once a day, at the hour it was added", () => {
    for (let day: number = 1; day < 30; day++) {
      const checks: Array<Date> = checksBetween(
        ADDED,
        after(ADDED, day * DAY_MS),
        after(ADDED, (day + 1) * DAY_MS),
      );

      expect(checks).toHaveLength(1);
      expect(checks[0]!.getUTCHours()).toBe(ADDED.getUTCHours());
      expect(checks[0]!.getUTCMinutes()).toBe(0);
    }
  });

  test("unverified for 30 days or more, at most once a day: once a week, on the weekday and at the hour it was added", () => {
    const from: Date = after(ADDED, 30 * DAY_MS);
    const to: Date = after(ADDED, 100 * DAY_MS);
    const checks: Array<Date> = checksBetween(ADDED, from, to);

    expect(checks).toHaveLength(10);
    for (const check of checks) {
      expect(check.getUTCDay()).toBe(ADDED.getUTCDay());
      expect(check.getUTCHours()).toBe(ADDED.getUTCHours());
    }

    // No day has two.
    const days: Set<string> = new Set(
      checks.map((check: Date): string => {
        return check.toISOString().slice(0, 10);
      }),
    );
    expect(days.size).toBe(checks.length);
  });

  test("a year of runs checks a domain that never verifies about 100 times, where it was 35,040", () => {
    const runs: number = runsBetween(ADDED, after(ADDED, 365 * DAY_MS)).length;
    const checks: number = checksBetween(
      ADDED,
      ADDED,
      after(ADDED, 365 * DAY_MS),
    ).length;

    expect(runs).toBe(35_040);
    // 4 in the first hour, 23 in the first day, 29 daily, and weekly after.
    expect(checks).toBe(4 + 23 + 29 + 48);
  });

  test("a failed Verify starts the schedule again: the next run checks, and every run for an hour", () => {
    // Unverified for 45 days: weekly.
    const verifyAt: Date = after(
      ADDED,
      45 * DAY_MS + 5 * HOUR_MS + 7 * MINUTE_MS,
    );
    const nextRuns: Array<Date> = runsBetween(
      verifyAt,
      after(verifyAt, HOUR_MS),
    );

    expect(
      nextRuns.filter((runAt: Date): boolean => {
        return CnameCheckSchedule.isDue({ since: ADDED, runAt });
      }),
    ).toEqual([]);

    // The check Verify makes writes the row, so its updatedAt is then.
    expect(
      nextRuns.filter((runAt: Date): boolean => {
        return CnameCheckSchedule.isDue({ since: verifyAt, runAt });
      }),
    ).toEqual(nextRuns);
  });

  test("a since in the future, a clock a little ahead, is checked on every run", () => {
    const runAt: Date = new Date("2026-12-01T10:15:03.000Z");

    expect(
      CnameCheckSchedule.isDue({ since: after(runAt, 30_000), runAt }),
    ).toBe(true);
  });

  test("dueOn is a condition on the column: one bound on runs past the first of the hour", () => {
    const condition: FindOperator<unknown> = CnameCheckSchedule.dueOn(
      new Date("2026-12-01T10:15:03.000Z"),
    ) as unknown as FindOperator<unknown>;

    expect(condition.type).toBe("raw");
    expect(condition.getSql!('"updatedAt"')).toMatch(
      /^\("updatedAt" > :\w+\)$/,
    );
    expect(Object.values(condition.objectLiteralParameters!)).toEqual([
      new Date("2026-12-01T09:15:03.000Z"),
    ]);
  });

  test("on the first run of the hour, dueOn adds the hourly, daily and weekly checks, in UTC", () => {
    const runAt: Date = new Date("2026-12-01T10:00:04.000Z");
    const condition: FindOperator<unknown> = CnameCheckSchedule.dueOn(
      runAt,
    ) as unknown as FindOperator<unknown>;
    const sql: string = condition.getSql!('"updatedAt"');

    expect(sql).toContain(
      `EXTRACT(HOUR FROM ("updatedAt" AT TIME ZONE 'UTC'))`,
    );
    expect(sql).toContain(`EXTRACT(DOW FROM ("updatedAt" AT TIME ZONE 'UTC'))`);
    expect(Object.values(condition.objectLiteralParameters!)).toEqual([
      new Date("2026-11-30T10:00:04.000Z"),
      new Date("2026-11-01T10:00:04.000Z"),
      10,
      2,
    ]);
  });
});
