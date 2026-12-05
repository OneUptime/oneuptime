import {
  KEEP_EVERY_LOG,
  getLogRetentionProblem,
  isLogRetentionOn,
  readLogRetentionInDays,
  toLogRetentionServerValue,
} from "../../../Types/Retention/LogRetention";
import {
  CLOUD_FULL_CHECK_RETENTION_IN_DAYS,
  DEFAULT_FULL_CHECK_RETENTION_IN_DAYS,
  FULL_CHECK_RETENTION,
  KEEP_EVERY_CHECK_IN_FULL,
} from "../../../Types/Retention/StoredCheckRetention";
import { describe, expect, test } from "@jest/globals";

/*
 * HOW LONG AN INCIDENT, AN ALERT AND A MONITOR STATUS CHANGE KEEP THEIR
 * CHECK IN FULL (issue #12203): a length a self-hosted server's master
 * admin picks from a list, read as the notification and run log lengths
 * are (#12202) - empty keeps every check in full, a typo is refused rather
 * than stored, and a value written around the service trims no more than
 * the shortest pick does.
 */

describe("the length", () => {
  test("kept in GlobalConfig.fullCheckRetentionInDays: 90 days unless changed, picked from a month to two years", () => {
    expect(FULL_CHECK_RETENTION.column).toBe("fullCheckRetentionInDays");
    expect(DEFAULT_FULL_CHECK_RETENTION_IN_DAYS).toBe(90);
    expect(FULL_CHECK_RETENTION.defaultInDays).toBe(90);
    expect(FULL_CHECK_RETENTION.choicesInDays).toEqual([30, 90, 180, 365, 730]);
  });

  test("its picks are shortest first, and its default is one of them", () => {
    const choices: Array<number> = [...FULL_CHECK_RETENTION.choicesInDays];

    expect(choices).toEqual(
      [...choices].sort((a: number, b: number): number => {
        return a - b;
      }),
    );
    expect(choices).toContain(FULL_CHECK_RETENTION.defaultInDays);
  });

  test("OneUptime Cloud keeps a check in full for 90 days, which a self-hosted server may pick too", () => {
    expect(CLOUD_FULL_CHECK_RETENTION_IN_DAYS).toBe(90);
    expect(FULL_CHECK_RETENTION.choicesInDays).toContain(
      CLOUD_FULL_CHECK_RETENTION_IN_DAYS,
    );
  });

  test("Forever is the logs' Forever: stored as empty, and trims nothing", () => {
    expect(KEEP_EVERY_CHECK_IN_FULL).toBe(KEEP_EVERY_LOG);
    expect(isLogRetentionOn(KEEP_EVERY_CHECK_IN_FULL)).toBe(false);
    expect(toLogRetentionServerValue(KEEP_EVERY_CHECK_IN_FULL)).toBeNull();
  });
});

describe("as the trim reads it", () => {
  test.each([
    [90, 90],
    [730, 730],
    ["180", 180],
    [365.7, 365],
  ])("%p is %p days", (value: unknown, days: number) => {
    expect(readLogRetentionInDays(FULL_CHECK_RETENTION, value)).toBe(days);
  });

  test.each([null, undefined, "", " ", 0, "0", -30, "a year", true, NaN])(
    "%p keeps every check in full",
    (value: unknown) => {
      expect(readLogRetentionInDays(FULL_CHECK_RETENTION, value)).toBe(
        KEEP_EVERY_CHECK_IN_FULL,
      );
    },
  );

  test("a length shorter than the shortest pick, written around the service, trims no more than 30 days do", () => {
    expect(readLogRetentionInDays(FULL_CHECK_RETENTION, 1)).toBe(30);
    expect(readLogRetentionInDays(FULL_CHECK_RETENTION, "7")).toBe(30);
  });
});

describe("as a write is judged", () => {
  test("every pick, and empty, are taken", () => {
    for (const days of FULL_CHECK_RETENTION.choicesInDays) {
      expect(getLogRetentionProblem(FULL_CHECK_RETENTION, days)).toBeNull();
      expect(
        getLogRetentionProblem(FULL_CHECK_RETENTION, String(days)),
      ).toBeNull();
    }

    for (const empty of [null, "", 0, "0"]) {
      expect(getLogRetentionProblem(FULL_CHECK_RETENTION, empty)).toBeNull();
    }
  });

  test.each([1, 7, 45, 60, 1095, -90, 90.5, "a quarter", true])(
    "%p is refused, with the picks",
    (value: unknown) => {
      expect(getLogRetentionProblem(FULL_CHECK_RETENTION, value)).toBe(
        "Pick how long full checks are kept: 30, 90, 180, 365 or 730\u00A0days, or leave it empty to keep every one.",
      );
    },
  );
});
