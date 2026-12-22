import {
  KEEP_EVERY_LOG,
  LOG_RETENTION_KINDS_ON_EVERY_INSTALLATION,
  LOG_RETENTION_POLICIES,
  LogRetentionKind,
  LogRetentionPolicy,
  getLogRetentionProblem,
  readLogRetentionInDays,
  toLogRetentionServerValue,
} from "../../../Types/Retention/LogRetention";
import {
  LONGEST_SLO_WINDOW_IN_DAYS,
  MONITOR_STATUS_HISTORY_RETENTION,
} from "../../../Types/Retention/MonitorStatusHistoryRetention";
import { KEPT_STATUS_HISTORY_DAYS } from "../../../Types/StateTimeline/RowsKeptOnDelete";
import { describe, expect, test } from "@jest/globals";
import path from "path";
import { readRustModuleSource } from "../../Helpers/RustSource";

/*
 * HOW LONG A SERVER KEEPS ITS MONITORS' STATUS HISTORY (issue #12211):
 * Types/Retention/MonitorStatusHistoryRetention. Every server keeps all of
 * it until its admin picks a length; every length is longer than any SLO
 * looks back, and than the 90 days every delete by query keeps; and the
 * length applies on OneUptime Cloud too, unlike the log lengths.
 */

const COMMON: string = path.resolve(__dirname, "..", "..", "..");

describe("the monitor status history's length", () => {
  test("is kept in its own column, for the status changes and the feed, by a kind of its own", () => {
    expect(MONITOR_STATUS_HISTORY_RETENTION.column).toBe(
      "monitorStatusHistoryRetentionInDays",
    );
    expect(MONITOR_STATUS_HISTORY_RETENTION.kind).toBe(
      LogRetentionKind.MonitorStatusHistory,
    );
    expect(MONITOR_STATUS_HISTORY_RETENTION.tables).toEqual([
      "MonitorStatusTimeline",
      "MonitorFeed",
    ]);
    expect(MONITOR_STATUS_HISTORY_RETENTION.noun).toBe(
      "monitor status changes",
    );
  });

  test("keeps every status change on every server until an admin picks a length", () => {
    expect(MONITOR_STATUS_HISTORY_RETENTION.defaultInDays).toBe(KEEP_EVERY_LOG);
  });

  test("offers 400 days and 2, 3 and 5 years, shortest first", () => {
    expect(MONITOR_STATUS_HISTORY_RETENTION.choicesInDays).toEqual([
      400, 730, 1095, 1825,
    ]);
  });

  /*
   * An SLO measures its monitors' status changes over a rolling window of
   * up to 366 days: a shorter length would take rows from the start of its
   * window, and spend or spare budget it should not.
   */
  test("every length is longer than any SLO looks back, and than the history every delete keeps", () => {
    for (const days of MONITOR_STATUS_HISTORY_RETENTION.choicesInDays) {
      expect(days).toBeGreaterThan(LONGEST_SLO_WINDOW_IN_DAYS);
      expect(days).toBeGreaterThan(KEPT_STATUS_HISTORY_DAYS);
    }
  });

  test("the longest SLO window is the one the server accepts, a full leap year", () => {
    const repoRoot: string = path.resolve(COMMON, "../..");
    const hooks: string = readRustModuleSource(
      path.join(repoRoot, "rust/crates/ou-model-hooks/src/resource_defaults"),
    );

    expect(LONGEST_SLO_WINDOW_IN_DAYS).toBe(366);
    expect(hooks).toContain(
      `if !(1..=${LONGEST_SLO_WINDOW_IN_DAYS}).contains(&days) {`,
    );
    expect(hooks).toContain(
      `SLO window must be a whole number of days between 1 and ${LONGEST_SLO_WINDOW_IN_DAYS}.`,
    );
  });

  test("applies on every installation, OneUptime Cloud included; the log lengths only where billing is off", () => {
    expect(LOG_RETENTION_KINDS_ON_EVERY_INSTALLATION).toEqual([
      LogRetentionKind.MonitorStatusHistory,
    ]);

    for (const policy of LOG_RETENTION_POLICIES) {
      expect(LOG_RETENTION_KINDS_ON_EVERY_INSTALLATION).not.toContain(
        policy.kind,
      );
    }

    // A kind of its own, not one of the log policies a self-hosted server starts with.
    expect(
      LOG_RETENTION_POLICIES.map((policy: LogRetentionPolicy): string => {
        return policy.kind;
      }),
    ).not.toContain(LogRetentionKind.MonitorStatusHistory);
  });

  test("no table of it is of a log kind too", () => {
    const logTables: Array<string> = LOG_RETENTION_POLICIES.flatMap(
      (policy: LogRetentionPolicy): Array<string> => {
        return [...policy.tables];
      },
    );

    for (const table of MONITOR_STATUS_HISTORY_RETENTION.tables) {
      expect(logTables).not.toContain(table);
    }
  });
});

describe("what a write may store", () => {
  test("each pick, stored as its days", () => {
    for (const days of MONITOR_STATUS_HISTORY_RETENTION.choicesInDays) {
      expect(
        getLogRetentionProblem(MONITOR_STATUS_HISTORY_RETENTION, days),
      ).toBeNull();
      expect(toLogRetentionServerValue(days)).toBe(days);
    }
  });

  test("empty keeps every status change, stored as null", () => {
    for (const empty of [null, undefined, "", 0, "0"]) {
      expect(
        getLogRetentionProblem(MONITOR_STATUS_HISTORY_RETENTION, empty),
      ).toBeNull();
      expect(toLogRetentionServerValue(empty)).toBeNull();
    }
  });

  test.each([365, 366, 367, 90, 30, 1, 1000])(
    "%p days is no pick: refused, with the picks",
    (days: number) => {
      expect(
        getLogRetentionProblem(MONITOR_STATUS_HISTORY_RETENTION, days),
      ).toBe(
        "Pick how long monitor status changes are kept: 400, 730, 1095 or 1825 days, or leave it empty to keep every one.",
      );
    },
  );
});

describe("what the purge reads", () => {
  test("each pick is read as itself", () => {
    for (const days of MONITOR_STATUS_HISTORY_RETENTION.choicesInDays) {
      expect(
        readLogRetentionInDays(MONITOR_STATUS_HISTORY_RETENTION, days),
      ).toBe(days);
    }
  });

  test("empty, and anything that is no number of days, keeps every status change", () => {
    for (const value of [null, undefined, "", 0, -400, "a year", Number.NaN]) {
      expect(
        readLogRetentionInDays(MONITOR_STATUS_HISTORY_RETENTION, value),
      ).toBe(KEEP_EVERY_LOG);
    }
  });

  /*
   * A length written straight to the database, around GlobalConfigService:
   * never read as shorter than an SLO looks back.
   */
  test("a length shorter than the shortest pick deletes no more than it", () => {
    for (const days of [1, 30, 90, 365, 366, 399]) {
      expect(
        readLogRetentionInDays(MONITOR_STATUS_HISTORY_RETENTION, days),
      ).toBe(400);
    }
  });
});
