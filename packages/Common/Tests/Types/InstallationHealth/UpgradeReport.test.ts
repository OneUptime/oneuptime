import {
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { InstallationHealthHistoryPeriod } from "../../../Types/InstallationHealth/InstallationHealthHistory";
import {
  InstanceChange,
  InstanceChangeKind,
} from "../../../Types/InstallationHealth/InstanceChanges";
import {
  getFindingsSeenAt,
  getUpgradeReport,
  getUpgradeReportMessage,
  getUpgradeReportSubject,
  hasUpgradeReportNewFix,
  isUpgradeReportDue,
  readUpgradeReport,
  UPGRADE_REPORT_SETTLE_MINUTES,
  UpgradeReport,
  UpgradeReportDirection,
  UpgradeReportStart,
  UpgradeReportStartedBy,
} from "../../../Types/InstallationHealth/UpgradeReport";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT AN UPGRADE CHANGED, IN ONEUPTIME HEALTH'S LOG (#12894): from what the
 * server keeps anyway - the version change, the backup taken before it and
 * the runs of its migrations, the migrations that ran, and the record of
 * findings - the releases, how long it took, the migrations it applied, and
 * the findings that came and went.
 */

const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;
// The new release's first process started.
const CHANGED_AT: number = Date.parse("2026-12-04T12:00:00.000Z");

const iso: (time: number) => string = (time: number): string => {
  return new Date(time).toISOString();
};

const change: (data: Partial<InstanceChange>) => InstanceChange = (
  data: Partial<InstanceChange>,
): InstanceChange => {
  return {
    id: "change-1",
    kind: InstanceChangeKind.VersionChanged,
    at: iso(CHANGED_AT),
    appVersion: "18.4.0",
    role: null,
    hostname: null,
    fromVersion: "18.3.0",
    fields: [],
    actorUserId: null,
    actorName: null,
    credential: null,
    migrations: [],
    migrationCount: 0,
    summary: "",
    ...data,
  };
};

const finding: (
  id: string,
  title: string,
  level: InstallationHealthLevel,
) => InstallationHealthFinding = (
  id: string,
  title: string,
  level: InstallationHealthLevel,
): InstallationHealthFinding => {
  return {
    id: id,
    level: level,
    title: title,
    words: title,
    fix: null,
    values: {},
    adminPath: null,
    guidePath: null,
    sentence: title,
    fixSentence: null,
  };
};

const period: (data: {
  key: string;
  title: string;
  level?: InstallationHealthLevel;
  openedAt: number;
  clearedAt?: number | null;
}) => InstallationHealthHistoryPeriod = (data: {
  key: string;
  title: string;
  level?: InstallationHealthLevel;
  openedAt: number;
  clearedAt?: number | null;
}): InstallationHealthHistoryPeriod => {
  const level: InstallationHealthLevel =
    data.level || InstallationHealthLevel.Warn;
  const seen: InstallationHealthFinding = finding(data.key, data.title, level);

  return {
    findingKey: data.key,
    kind: data.key,
    level: level,
    lastLevel: level,
    openedAt: iso(data.openedAt),
    lastSeenAt: iso(data.openedAt),
    clearedAt:
      data.clearedAt === undefined || data.clearedAt === null
        ? null
        : iso(data.clearedAt),
    closedAt:
      data.clearedAt === undefined || data.clearedAt === null
        ? null
        : iso(data.clearedAt),
    checkCount: 1,
    finding: seen,
    worstFinding: seen,
  };
};

const NOW: Date = new Date(CHANGED_AT + 20 * MINUTE);

describe("when an upgrade's report is written", () => {
  test("once the new release has run for the settle time, and not before", () => {
    expect(UPGRADE_REPORT_SETTLE_MINUTES).toBe(15);
    expect(
      isUpgradeReportDue({
        change: change({}),
        now: new Date(CHANGED_AT + 14 * MINUTE),
      }),
    ).toBe(false);
    expect(
      isUpgradeReportDue({
        change: change({}),
        now: new Date(CHANGED_AT + 15 * MINUTE),
      }),
    ).toBe(true);
  });

  test("for a version change only, of a known version, within a week", () => {
    expect(
      isUpgradeReportDue({
        change: change({ kind: InstanceChangeKind.MigrationsRan }),
        now: NOW,
      }),
    ).toBe(false);
    expect(
      isUpgradeReportDue({
        change: change({ appVersion: "unknown" }),
        now: NOW,
      }),
    ).toBe(false);
    expect(
      isUpgradeReportDue({
        change: change({}),
        now: new Date(CHANGED_AT + 8 * 24 * HOUR),
      }),
    ).toBe(false);
  });
});

describe("an upgrade's report", () => {
  const starts: Array<UpgradeReportStart> = [
    {
      toVersion: "18.4.0",
      at: iso(CHANGED_AT - 20 * MINUTE),
      startedBy: UpgradeReportStartedBy.Backup,
    },
    {
      toVersion: "18.4.0",
      at: iso(CHANGED_AT - 8 * MINUTE),
      startedBy: UpgradeReportStartedBy.Migrations,
    },
    // Another release's, and one too long before.
    {
      toVersion: "18.5.0",
      at: iso(CHANGED_AT - 30 * MINUTE),
      startedBy: UpgradeReportStartedBy.Migrations,
    },
    {
      toVersion: "18.4.0",
      at: iso(CHANGED_AT - 25 * HOUR),
      startedBy: UpgradeReportStartedBy.Migrations,
    },
  ];
  const changes: Array<InstanceChange> = [
    change({}),
    change({
      id: "migrations",
      kind: InstanceChangeKind.MigrationsRan,
      at: iso(CHANGED_AT - 2 * MINUTE),
      fromVersion: null,
      migrations: ["AddUpgradeReports1809273000000", "AddColumn1809273010000"],
      migrationCount: 2,
    }),
    // The release before's own, which this upgrade did not apply.
    change({
      id: "older-migrations",
      kind: InstanceChangeKind.MigrationsRan,
      at: iso(CHANGED_AT - 3 * HOUR),
      appVersion: "18.3.0",
      fromVersion: null,
      migrations: ["Older1700000000000"],
      migrationCount: 1,
    }),
  ];
  const periods: Array<InstallationHealthHistoryPeriod> = [
    // Before and after: unchanged.
    period({
      key: "setup-email",
      title: "Email is not set up",
      openedAt: CHANGED_AT - 5 * HOUR,
    }),
    // Before only: cleared by the upgrade.
    period({
      key: "valkey-memory-queue",
      title: "Valkey is short of memory",
      level: InstallationHealthLevel.Fix,
      openedAt: CHANGED_AT - 2 * HOUR,
      clearedAt: CHANGED_AT + 5 * MINUTE,
    }),
    // During the upgrade only: neither.
    period({
      key: "migrations-running",
      title: "An upgrade is being applied",
      openedAt: CHANGED_AT - 10 * MINUTE,
      clearedAt: CHANGED_AT + MINUTE,
    }),
    // After only: came with it.
    period({
      key: "global-probe-behind-1",
      title: "A global probe is behind",
      level: InstallationHealthLevel.Fix,
      openedAt: CHANGED_AT + 6 * MINUTE,
    }),
  ];

  const report: UpgradeReport = getUpgradeReport({
    change: change({}),
    changes: changes,
    starts: starts,
    periods: periods,
    now: NOW,
  });

  test("names the releases, and counts its time from its first step: the backup taken before it", () => {
    expect(report.fromVersion).toBe("18.3.0");
    expect(report.toVersion).toBe("18.4.0");
    expect(report.direction).toBe(UpgradeReportDirection.Up);
    expect(report.startedBy).toBe(UpgradeReportStartedBy.Backup);
    expect(report.startedAt).toBe(iso(CHANGED_AT - 20 * MINUTE));
    expect(report.finishedAt).toBe(iso(CHANGED_AT));
    expect(report.durationMs).toBe(20 * MINUTE);
    expect(report.versionChangeId).toBe("change-1");
  });

  test("lists the migrations the new release applied, and no other release's", () => {
    expect(report.migrations).toEqual([
      "AddUpgradeReports1809273000000",
      "AddColumn1809273010000",
    ]);
    expect(report.migrationCount).toBe(2);
  });

  test("compares the findings the last check before it saw with those seen now", () => {
    expect(
      report.findingsBefore.map((found: { key: string }): string => {
        return found.key;
      }),
    ).toEqual(["valkey-memory-queue", "setup-email"]);
    expect(
      report.findingsAfter.map((found: { key: string }): string => {
        return found.key;
      }),
    ).toEqual(["global-probe-behind-1", "setup-email"]);
    expect(report.findingsAppeared).toEqual([
      {
        key: "global-probe-behind-1",
        level: InstallationHealthLevel.Fix,
        title: "A global probe is behind",
      },
    ]);
    expect(report.findingsCleared).toEqual([
      {
        key: "valkey-memory-queue",
        level: InstallationHealthLevel.Fix,
        title: "Valkey is short of memory",
      },
    ]);
    expect(report.findingsAppearedCount).toBe(1);
    expect(report.findingsClearedCount).toBe(1);
    expect(hasUpgradeReportNewFix(report)).toBe(true);
  });

  test("says it all in English for the log and the email", () => {
    expect(getUpgradeReportSubject(report)).toBe(
      "OneUptime upgraded from 18.3.0 to 18.4.0",
    );
    expect(getUpgradeReportMessage(report)).toBe(
      "OneUptime upgraded from 18.3.0 to 18.4.0. It took 20 minutes, from the backup taken before it to 18.4.0 starting. It applied 2 schema migrations. New in OneUptime Health since the upgrade: A global probe is behind. Cleared since the upgrade: Valkey is short of memory.",
    );
  });

  test("is read back from the entry's metadata as it was written", () => {
    expect(readUpgradeReport(JSON.parse(JSON.stringify(report)))).toEqual(
      report,
    );
    expect(readUpgradeReport({ toVersion: "" })).toBeNull();
    expect(readUpgradeReport("18.4.0")).toBeNull();
  });
});

describe("an upgrade that did not start with a backup or migrations", () => {
  test("counts from its migrations when no backup was taken", () => {
    const report: UpgradeReport = getUpgradeReport({
      change: change({}),
      changes: [change({})],
      starts: [
        {
          toVersion: "18.4.0",
          at: iso(CHANGED_AT - 3 * MINUTE),
          startedBy: UpgradeReportStartedBy.Migrations,
        },
      ],
      periods: [],
      now: NOW,
    });

    expect(report.startedBy).toBe(UpgradeReportStartedBy.Migrations);
    expect(report.durationMs).toBe(3 * MINUTE);
    expect(getUpgradeReportMessage(report)).toContain(
      "It took 3 minutes, from the start of its migrations to 18.4.0 starting.",
    );
  });

  test("says nothing of a time it cannot know, with no migration to run", () => {
    const report: UpgradeReport = getUpgradeReport({
      change: change({}),
      changes: [change({})],
      starts: [],
      periods: [],
      now: NOW,
    });

    expect(report.startedAt).toBeNull();
    expect(report.durationMs).toBeNull();
    expect(report.migrationCount).toBe(0);
    expect(hasUpgradeReportNewFix(report)).toBe(false);
    expect(getUpgradeReportMessage(report)).toBe(
      "OneUptime upgraded from 18.3.0 to 18.4.0. It applied no schema migration. Nothing needed attention in OneUptime Health before it or after it.",
    );
  });

  test("counts no start from before the release it upgraded from began", () => {
    const report: UpgradeReport = getUpgradeReport({
      change: change({}),
      changes: [
        change({}),
        change({ id: "before", at: iso(CHANGED_AT - 2 * HOUR) }),
      ],
      starts: [
        {
          toVersion: "18.4.0",
          at: iso(CHANGED_AT - 3 * HOUR),
          startedBy: UpgradeReportStartedBy.Migrations,
        },
      ],
      periods: [],
      now: NOW,
    });

    expect(report.durationMs).toBeNull();
  });
});

describe("going back", () => {
  test("is said as going back", () => {
    const report: UpgradeReport = getUpgradeReport({
      change: change({ appVersion: "18.3.0", fromVersion: "18.4.0" }),
      changes: [],
      starts: [],
      periods: [],
      now: NOW,
    });

    expect(report.direction).toBe(UpgradeReportDirection.Down);
    expect(getUpgradeReportSubject(report)).toBe(
      "OneUptime went back from 18.4.0 to 18.3.0",
    );
  });

  test("judges the findings after it before the next version change", () => {
    const next: number = CHANGED_AT + 10 * MINUTE;
    const report: UpgradeReport = getUpgradeReport({
      change: change({}),
      changes: [
        change({}),
        change({
          id: "next",
          at: iso(next),
          appVersion: "18.3.0",
          fromVersion: "18.4.0",
        }),
      ],
      starts: [],
      periods: [
        period({
          key: "after-the-next",
          title: "Something after the next change",
          openedAt: next + MINUTE,
        }),
      ],
      now: new Date(CHANGED_AT + 2 * HOUR),
    });

    expect(report.judgedAt).toBe(iso(next));
    expect(report.findingsAfterCount).toBe(0);
  });
});

describe("the findings seen at a time", () => {
  test("are those the last check at or before it saw: each once, worst first", () => {
    const time: number = CHANGED_AT;

    expect(
      getFindingsSeenAt({
        periods: [
          period({ key: "b", title: "B", openedAt: time - HOUR }),
          period({
            key: "a",
            title: "A",
            level: InstallationHealthLevel.Fix,
            openedAt: time,
          }),
          period({
            key: "gone",
            title: "Gone",
            openedAt: time - HOUR,
            clearedAt: time,
          }),
          period({ key: "later", title: "Later", openedAt: time + 1 }),
        ],
        time: time,
      }).map((found: { key: string }): string => {
        return found.key;
      }),
    ).toEqual(["a", "b"]);
  });

  test("leave out a finding that needs no attention: worth knowing, nothing to do", () => {
    const time: number = CHANGED_AT;

    expect(
      getFindingsSeenAt({
        periods: [
          period({ key: "b", title: "B", openedAt: time - HOUR }),
          period({
            key: "note",
            title: "Note",
            level: "info" as InstallationHealthLevel,
            openedAt: time - HOUR,
          }),
        ],
        time: time,
      }).map((found: { key: string }): string => {
        return found.key;
      }),
    ).toEqual(["b"]);
  });
});
