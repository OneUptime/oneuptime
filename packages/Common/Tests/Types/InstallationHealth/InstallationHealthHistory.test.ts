import {
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  countInstallationHealthEarlierPeriods,
  getInstallationHealthCheckGaps,
  getInstallationHealthClearedRecently,
  getInstallationHealthDayScores,
  getInstallationHealthFindingKind,
  getInstallationHealthHistoryDays,
  getInstallationHealthHistoryTimezone,
  getInstallationHealthHistoryWindow,
  getInstallationHealthOpenPeriod,
  getInstallationHealthPeriodEnd,
  getInstallationHealthPeriodSeconds,
  InstallationHealthCheckSample,
  InstallationHealthHistoryAnswer,
  InstallationHealthHistoryPeriod,
  InstallationHealthOpenPeriod,
  InstallationHealthPeriodChanges,
  INSTALLATION_HEALTH_HISTORY_DEFAULT_DAYS,
  INSTALLATION_HEALTH_HISTORY_MAX_DAYS,
  isInstallationHealthCheckComplete,
  isInstallationHealthHistoryRecording,
  parseInstallationHealthHistoryAnswer,
  planInstallationHealthPeriodChanges,
} from "../../../Types/InstallationHealth/InstallationHealthHistory";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT NEEDED ATTENTION, AND WHEN (#12786).
 *
 * The Workers check every 5 minutes and keep each finding's periods: from
 * the first check that saw it to the first that no longer did. These are
 * the rules the recorder, the API and the Admin Dashboard share:
 *
 *   - a finding is recorded by its id, whoever adds it, and drawn in the
 *     lane of the longest finding id it starts with;
 *   - a period closes after 2 clear checks in a row, at the first, so a
 *     finding that flaps does not make a row each time, and a check that
 *     could not run everything closes nothing;
 *   - a day's score is the share of its checks with nothing to fix, counted
 *     in the reader's zone; a day with no check has none, and a stretch with
 *     no check is a gap, never healthy;
 *   - the card says since when each finding has been there, how often it
 *     was there in the last 7 days, and what cleared in the last 24 hours.
 */

const MINUTE: number = 60 * 1000;

function finding(
  id: string,
  level: InstallationHealthLevel = InstallationHealthLevel.Fix,
): InstallationHealthFinding {
  return {
    id: id,
    level: level,
    title: "ClickHouse",
    words: "ClickHouse does not answer.",
    fix: null,
    values: {},
    adminPath: null,
    guidePath: null,
    sentence: "ClickHouse does not answer.",
    fixSentence: null,
  };
}

function answer(
  findings: Array<InstallationHealthFinding>,
  data: { checked?: Array<InstallationHealthCheck> } = {},
): InstallationHealthAnswer {
  return {
    findings: findings,
    checked: data.checked || Object.values(InstallationHealthCheck),
    version: {
      current: "18.1.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    products: null,
    addressProof: null,
    checkedAt: "2026-12-04T03:00:00.000Z",
  };
}

function openPeriod(
  data: Partial<InstallationHealthOpenPeriod> & { findingKey: string },
): InstallationHealthOpenPeriod {
  return {
    id: `period-${data.findingKey}`,
    level: InstallationHealthLevel.Fix,
    checkCount: 1,
    clearCheckCount: 0,
    clearedAt: null,
    openedAt: new Date("2026-12-04T02:10:00.000Z"),
    ...data,
  };
}

function period(
  data: Partial<InstallationHealthHistoryPeriod> & {
    findingKey: string;
    openedAt: string;
  },
): InstallationHealthHistoryPeriod {
  return {
    kind: getInstallationHealthFindingKind(data.findingKey),
    level: InstallationHealthLevel.Fix,
    lastLevel: InstallationHealthLevel.Fix,
    lastSeenAt: data.openedAt,
    clearedAt: null,
    closedAt: null,
    checkCount: 1,
    finding: finding(data.findingKey),
    worstFinding: finding(data.findingKey),
    ...data,
  };
}

function history(
  periods: Array<InstallationHealthHistoryPeriod>,
): InstallationHealthHistoryAnswer {
  return {
    from: "2026-11-28T00:00:00.000Z",
    to: "2026-12-04T09:00:00.000Z",
    timezone: "UTC",
    firstCheckAt: "2026-11-01T00:00:00.000Z",
    lastCheckAt: "2026-12-04T09:00:00.000Z",
    isRecording: true,
    periods: periods,
    days: [],
    gaps: [],
    changes: [],
  };
}

function sample(
  checkedAt: string,
  data: Partial<InstallationHealthCheckSample> = {},
): InstallationHealthCheckSample {
  return {
    checkedAt: new Date(checkedAt),
    fixCount: 0,
    warnCount: 0,
    isComplete: true,
    ...data,
  };
}

describe("a finding's kind: the lane it is drawn in", () => {
  test.each([
    ["clickhouse", "clickhouse"],
    // A queue Valkey's finding is its Valkey finding's kind, not "valkey".
    ["valkey-memory-queue", "valkey-memory"],
    ["valkey-memory", "valkey-memory"],
    ["queue-valkey", "queue-valkey"],
    ["postgres-connections", "postgres-connections"],
    // Every probe's "behind" shares a lane.
    [
      "global-probe-behind-11111111-1111-4111-8111-111111111111",
      "global-probe-behind",
    ],
    [
      "global-probe-devices-behind-11111111-1111-4111-8111-111111111111",
      "global-probe-devices-behind",
    ],
    // A checklist step, and a finding this version does not know, are their own.
    ["setup-email", "setup-email"],
    ["worker-liveness", "worker-liveness"],
    // A key that only looks like the start of an id is not that id.
    ["clickhousey", "clickhousey"],
  ])("%s is a %s", (key: string, kind: string) => {
    expect(getInstallationHealthFindingKind(key)).toBe(kind);
  });

  test("every finding id is a kind of its own", () => {
    for (const id of Object.values(InstallationHealthFindingId)) {
      expect(getInstallationHealthFindingKind(id)).toBe(id);
    }
  });
});

describe("a check that could not run everything", () => {
  test("is complete when every check ran and no datastore went unanswered", () => {
    expect(isInstallationHealthCheckComplete(answer([]))).toBe(true);
    expect(
      isInstallationHealthCheckComplete(
        answer([finding(InstallationHealthFindingId.ClickhouseDisk)]),
      ),
    ).toBe(true);
  });

  test.each([
    InstallationHealthFindingId.Postgres,
    InstallationHealthFindingId.Clickhouse,
    InstallationHealthFindingId.Valkey,
    InstallationHealthFindingId.QueueValkey,
  ])("is not complete while %s does not answer", (id: string) => {
    expect(isInstallationHealthCheckComplete(answer([finding(id)]))).toBe(
      false,
    );
  });

  test("is not complete when a check is not listed as checked", () => {
    expect(
      isInstallationHealthCheckComplete(
        answer([], {
          checked: [InstallationHealthCheck.Postgres],
        }),
      ),
    ).toBe(false);
  });

  test("is not complete when the answer names checks it could not run (#12759)", () => {
    expect(
      isInstallationHealthCheckComplete({
        ...answer([]),
        unchecked: [{ check: "queues", reason: "timed out" }],
      } as unknown as InstallationHealthAnswer),
    ).toBe(false);
    expect(
      isInstallationHealthCheckComplete({
        ...answer([]),
        unchecked: [],
      } as unknown as InstallationHealthAnswer),
    ).toBe(true);
  });
});

describe("what one check changes in the record", () => {
  const checkedAt: Date = new Date("2026-12-04T03:00:00.000Z");

  test("a finding with no open period opens one, under its kind", () => {
    const changes: InstallationHealthPeriodChanges =
      planInstallationHealthPeriodChanges({
        openPeriods: [],
        answer: answer([finding("valkey-memory-queue")]),
        checkedAt: checkedAt,
      });

    expect(changes.toOpen).toEqual([
      {
        findingKey: "valkey-memory-queue",
        kind: "valkey-memory",
        finding: finding("valkey-memory-queue"),
      },
    ]);
    expect(changes.seen).toEqual([]);
    expect(changes.notSeen).toEqual([]);
  });

  test("an open period seen again counts the check, and starts its clear checks over", () => {
    const changes: InstallationHealthPeriodChanges =
      planInstallationHealthPeriodChanges({
        openPeriods: [
          openPeriod({
            findingKey: "clickhouse-disk",
            level: InstallationHealthLevel.Warn,
            checkCount: 3,
            clearCheckCount: 1,
            clearedAt: new Date("2026-12-04T02:55:00.000Z"),
          }),
        ],
        answer: answer([
          finding("clickhouse-disk", InstallationHealthLevel.Warn),
        ]),
        checkedAt: checkedAt,
      });

    expect(changes.toOpen).toEqual([]);
    expect(changes.seen).toEqual([
      {
        id: "period-clickhouse-disk",
        findingKey: "clickhouse-disk",
        finding: finding("clickhouse-disk", InstallationHealthLevel.Warn),
        level: InstallationHealthLevel.Warn,
        isWorse: false,
        checkCount: 4,
      },
    ]);
  });

  test("a warning that turns into a fix is a worse period, and stays a fix after", () => {
    const worse: InstallationHealthPeriodChanges =
      planInstallationHealthPeriodChanges({
        openPeriods: [
          openPeriod({
            findingKey: "clickhouse-disk",
            level: InstallationHealthLevel.Warn,
          }),
        ],
        answer: answer([finding("clickhouse-disk")]),
        checkedAt: checkedAt,
      });

    expect(worse.seen[0]?.level).toBe(InstallationHealthLevel.Fix);
    expect(worse.seen[0]?.isWorse).toBe(true);

    const better: InstallationHealthPeriodChanges =
      planInstallationHealthPeriodChanges({
        openPeriods: [openPeriod({ findingKey: "clickhouse-disk" })],
        answer: answer([
          finding("clickhouse-disk", InstallationHealthLevel.Warn),
        ]),
        checkedAt: checkedAt,
      });

    expect(better.seen[0]?.level).toBe(InstallationHealthLevel.Fix);
    expect(better.seen[0]?.isWorse).toBe(false);
  });

  test("a period closes after 2 clear checks in a row, at the first of them", () => {
    const firstClear: InstallationHealthPeriodChanges =
      planInstallationHealthPeriodChanges({
        openPeriods: [openPeriod({ findingKey: "queue-backlog" })],
        answer: answer([]),
        checkedAt: checkedAt,
      });

    expect(firstClear.notSeen).toEqual([
      {
        id: "period-queue-backlog",
        findingKey: "queue-backlog",
        clearCheckCount: 1,
        clearedAt: checkedAt,
        isClosed: false,
      },
    ]);

    const secondCheck: Date = new Date(checkedAt.getTime() + 5 * MINUTE);
    const secondClear: InstallationHealthPeriodChanges =
      planInstallationHealthPeriodChanges({
        openPeriods: [
          openPeriod({
            findingKey: "queue-backlog",
            clearCheckCount: 1,
            clearedAt: checkedAt,
          }),
        ],
        answer: answer([]),
        checkedAt: secondCheck,
      });

    expect(secondClear.notSeen).toEqual([
      {
        id: "period-queue-backlog",
        findingKey: "queue-backlog",
        clearCheckCount: 2,
        clearedAt: checkedAt,
        isClosed: true,
      },
    ]);
  });

  test("a check that could not run everything marks when it was missed, and closes nothing", () => {
    const changes: InstallationHealthPeriodChanges =
      planInstallationHealthPeriodChanges({
        openPeriods: [
          openPeriod({
            findingKey: "clickhouse-too-many-parts",
            clearCheckCount: 1,
            clearedAt: new Date("2026-12-04T02:55:00.000Z"),
          }),
        ],
        // ClickHouse does not answer: its parts could not be counted.
        answer: answer([finding(InstallationHealthFindingId.Clickhouse)]),
        checkedAt: checkedAt,
      });

    expect(changes.isComplete).toBe(false);
    expect(
      changes.toOpen.map((open: { findingKey: string }) => {
        return open.findingKey;
      }),
    ).toEqual(["clickhouse"]);
    expect(changes.notSeen).toEqual([
      {
        id: "period-clickhouse-too-many-parts",
        findingKey: "clickhouse-too-many-parts",
        clearCheckCount: 1,
        clearedAt: new Date("2026-12-04T02:55:00.000Z"),
        isClosed: false,
      },
    ]);
  });

  test("a finding listed twice is one finding, the worse of them", () => {
    const changes: InstallationHealthPeriodChanges =
      planInstallationHealthPeriodChanges({
        openPeriods: [],
        answer: answer([
          finding("setup-email", InstallationHealthLevel.Warn),
          finding("setup-email", InstallationHealthLevel.Fix),
          finding("setup-email", InstallationHealthLevel.Warn),
        ]),
        checkedAt: checkedAt,
      });

    expect(changes.toOpen).toHaveLength(1);
    expect(changes.toOpen[0]?.finding.level).toBe(InstallationHealthLevel.Fix);
  });

  test("a finding id this version has never seen is recorded all the same", () => {
    const changes: InstallationHealthPeriodChanges =
      planInstallationHealthPeriodChanges({
        openPeriods: [],
        answer: answer([finding("tls-certificate-expiry-status.example.com")]),
        checkedAt: checkedAt,
      });

    expect(changes.toOpen[0]).toMatchObject({
      findingKey: "tls-certificate-expiry-status.example.com",
      kind: "tls-certificate-expiry",
    });
  });

  // Worth knowing, nothing to fix (#12885): never a period, never a warning.
  test("an info finding opens no period, and one that turns info is as if it cleared", () => {
    const opened: InstallationHealthPeriodChanges =
      planInstallationHealthPeriodChanges({
        openPeriods: [],
        answer: answer([
          finding(
            InstallationHealthFindingId.UpdateAvailable,
            InstallationHealthLevel.Info,
          ),
        ]),
        checkedAt: checkedAt,
      });

    expect(opened.toOpen).toEqual([]);
    expect(opened.seen).toEqual([]);

    // A newer release with breaking changes was a warning; it is info now.
    const turnedInfo: InstallationHealthPeriodChanges =
      planInstallationHealthPeriodChanges({
        openPeriods: [
          openPeriod({
            findingKey: InstallationHealthFindingId.UpdateAvailable,
            level: InstallationHealthLevel.Warn,
          }),
        ],
        answer: answer([
          finding(
            InstallationHealthFindingId.UpdateAvailable,
            InstallationHealthLevel.Info,
          ),
        ]),
        checkedAt: checkedAt,
      });

    expect(turnedInfo.seen).toEqual([]);
    expect(turnedInfo.notSeen).toEqual([
      {
        id: `period-${InstallationHealthFindingId.UpdateAvailable}`,
        findingKey: InstallationHealthFindingId.UpdateAvailable,
        clearCheckCount: 1,
        clearedAt: checkedAt,
        isClosed: false,
      },
    ]);
  });
});

describe("a Fix that came and went overnight is there in the morning", () => {
  test("20 minutes from 02:10, listed at 09:00 as resolved with its start and end", () => {
    // The checks at 02:10, 02:15, ... 02:25 saw it; 02:30 and 02:35 did not.
    let open: Array<InstallationHealthOpenPeriod> = [];
    let closedAt: Date | null = null;
    let openedAt: Date | null = null;
    let checkCount: number = 0;
    let clearCheckCount: number = 0;
    let clearedAt: Date | null = null;

    for (let minute: number = 10; minute <= 35; minute += 5) {
      const checkedAt: Date = new Date(
        `2026-12-04T02:${String(minute).padStart(2, "0")}:00.000Z`,
      );
      const isThere: boolean = minute < 30;
      const changes: InstallationHealthPeriodChanges =
        planInstallationHealthPeriodChanges({
          openPeriods: open,
          answer: answer(
            isThere ? [finding(InstallationHealthFindingId.QueueBacklog)] : [],
          ),
          checkedAt: checkedAt,
        });

      for (const toOpen of changes.toOpen) {
        openedAt = checkedAt;
        checkCount = 1;
        open = [
          openPeriod({ findingKey: toOpen.findingKey, openedAt: checkedAt }),
        ];
      }

      for (const seen of changes.seen) {
        checkCount = seen.checkCount;
        clearCheckCount = 0;
        clearedAt = null;
        open = [
          openPeriod({
            findingKey: seen.findingKey,
            openedAt: openedAt as Date,
            checkCount: checkCount,
          }),
        ];
      }

      for (const notSeen of changes.notSeen) {
        clearCheckCount = notSeen.clearCheckCount;
        clearedAt = notSeen.clearedAt;

        if (notSeen.isClosed) {
          closedAt = notSeen.clearedAt;
          open = [];
        } else {
          open = [
            openPeriod({
              findingKey: notSeen.findingKey,
              openedAt: openedAt as Date,
              checkCount: checkCount,
              clearCheckCount: clearCheckCount,
              clearedAt: clearedAt,
            }),
          ];
        }
      }
    }

    expect(openedAt).toEqual(new Date("2026-12-04T02:10:00.000Z"));
    expect(closedAt).toEqual(new Date("2026-12-04T02:30:00.000Z"));
    expect(checkCount).toBe(4);
    expect(open).toEqual([]);

    const morning: Date = new Date("2026-12-04T09:00:00.000Z");
    const resolved: InstallationHealthHistoryPeriod = period({
      findingKey: InstallationHealthFindingId.QueueBacklog,
      openedAt: "2026-12-04T02:10:00.000Z",
      lastSeenAt: "2026-12-04T02:25:00.000Z",
      clearedAt: "2026-12-04T02:30:00.000Z",
      closedAt: "2026-12-04T02:30:00.000Z",
      checkCount: 4,
    });

    expect(
      getInstallationHealthClearedRecently({
        history: history([resolved]),
        listedKeys: [],
        now: morning,
      }),
    ).toEqual([resolved]);
    expect(getInstallationHealthPeriodEnd(resolved)).toBe(
      "2026-12-04T02:30:00.000Z",
    );
    expect(
      getInstallationHealthPeriodSeconds({ period: resolved, now: morning }),
    ).toBe(20 * 60);
  });
});

describe("the window and its days", () => {
  test("the zone is the reader's when it is one, else UTC", () => {
    expect(getInstallationHealthHistoryTimezone("Europe/Berlin")).toBe(
      "Europe/Berlin",
    );
    expect(getInstallationHealthHistoryTimezone("Mars/Olympus")).toBe("UTC");
    expect(getInstallationHealthHistoryTimezone(undefined)).toBe("UTC");
    expect(getInstallationHealthHistoryTimezone(["UTC"])).toBe("UTC");
  });

  test("the days asked for are 30 unless said, and never more than 90", () => {
    expect(getInstallationHealthHistoryDays(undefined)).toBe(
      INSTALLATION_HEALTH_HISTORY_DEFAULT_DAYS,
    );
    expect(getInstallationHealthHistoryDays("7")).toBe(7);
    expect(getInstallationHealthHistoryDays("0")).toBe(
      INSTALLATION_HEALTH_HISTORY_DEFAULT_DAYS,
    );
    expect(getInstallationHealthHistoryDays("a week")).toBe(
      INSTALLATION_HEALTH_HISTORY_DEFAULT_DAYS,
    );
    expect(getInstallationHealthHistoryDays("365")).toBe(
      INSTALLATION_HEALTH_HISTORY_MAX_DAYS,
    );
    expect(getInstallationHealthHistoryDays(2.7)).toBe(2);
  });

  test("the window is today and the days before it, from the start of the first, in the reader's zone", () => {
    const now: Date = new Date("2026-12-04T09:30:00.000Z");

    expect(
      getInstallationHealthHistoryWindow({
        now: now,
        days: 1,
        timezone: "UTC",
      }),
    ).toEqual({ from: new Date("2026-12-04T00:00:00.000Z"), to: now });
    // Berlin is an hour ahead in December: its day began at 23:00 UTC.
    expect(
      getInstallationHealthHistoryWindow({
        now: now,
        days: 3,
        timezone: "Europe/Berlin",
      }),
    ).toEqual({ from: new Date("2026-12-01T23:00:00.000Z"), to: now });
  });

  test("a day's score is the share of its checks with nothing to fix; a day with no check has none", () => {
    const days: ReturnType<typeof getInstallationHealthDayScores> =
      getInstallationHealthDayScores({
        samples: [
          sample("2026-12-02T10:00:00.000Z"),
          sample("2026-12-02T10:05:00.000Z", { fixCount: 1 }),
          sample("2026-12-02T10:10:00.000Z", { warnCount: 2 }),
          sample("2026-12-04T08:00:00.000Z"),
          // Outside the window: not counted.
          sample("2026-11-30T23:59:00.000Z", { fixCount: 1 }),
        ],
        from: new Date("2026-12-02T00:00:00.000Z"),
        to: new Date("2026-12-04T09:00:00.000Z"),
        timezone: "UTC",
      });

    expect(days).toEqual([
      {
        startsAt: "2026-12-02T00:00:00.000Z",
        checkCount: 3,
        checksWithoutFix: 2,
        checksWithWarning: 1,
        scorePercent: 66.6,
      },
      {
        startsAt: "2026-12-03T00:00:00.000Z",
        checkCount: 0,
        checksWithoutFix: 0,
        checksWithWarning: 0,
        scorePercent: null,
      },
      {
        startsAt: "2026-12-04T00:00:00.000Z",
        checkCount: 1,
        checksWithoutFix: 1,
        checksWithWarning: 0,
        scorePercent: 100,
      },
    ]);
  });

  test("days are cut in the reader's zone, across a change of the clocks", () => {
    // New York left summer time on 1 November 2026: that day had 25 hours.
    const days: ReturnType<typeof getInstallationHealthDayScores> =
      getInstallationHealthDayScores({
        samples: [
          // 23:30 on 1 November in New York (EST, UTC-5).
          sample("2026-11-02T04:30:00.000Z", { fixCount: 1 }),
          // 00:30 on 2 November in New York.
          sample("2026-11-02T05:30:00.000Z"),
        ],
        from: new Date("2026-11-01T04:00:00.000Z"),
        to: new Date("2026-11-02T12:00:00.000Z"),
        timezone: "America/New_York",
      });

    expect(
      days.map((day: { startsAt: string; scorePercent: number | null }) => {
        return [day.startsAt, day.scorePercent];
      }),
    ).toEqual([
      ["2026-11-01T04:00:00.000Z", 0],
      ["2026-11-02T05:00:00.000Z", 100],
    ]);
  });

  test("a stretch with no check for more than 15 minutes is a gap, up to now; before the record began is not", () => {
    const from: Date = new Date("2026-12-04T00:00:00.000Z");
    const to: Date = new Date("2026-12-04T03:00:00.000Z");

    expect(
      getInstallationHealthCheckGaps({
        samples: [
          sample("2026-12-04T01:00:00.000Z"),
          sample("2026-12-04T01:05:00.000Z"),
          sample("2026-12-04T01:10:00.000Z"),
          // 50 minutes with no check.
          sample("2026-12-04T02:00:00.000Z"),
          sample("2026-12-04T02:05:00.000Z"),
        ],
        from: from,
        to: to,
        firstCheckAt: new Date("2026-12-04T01:00:00.000Z"),
      }),
    ).toEqual([
      { from: "2026-12-04T01:10:00.000Z", to: "2026-12-04T02:00:00.000Z" },
      // The Workers stopped: the time since is a gap too.
      { from: "2026-12-04T02:05:00.000Z", to: "2026-12-04T03:00:00.000Z" },
    ]);

    expect(
      getInstallationHealthCheckGaps({
        samples: [],
        from: from,
        to: to,
        firstCheckAt: null,
      }),
    ).toEqual([]);
  });

  test("the Workers are recording while the newest check is at most 15 minutes old", () => {
    const now: Date = new Date("2026-12-04T03:00:00.000Z");

    expect(
      isInstallationHealthHistoryRecording({
        lastCheckAt: new Date(now.getTime() - 5 * MINUTE),
        now: now,
      }),
    ).toBe(true);
    expect(
      isInstallationHealthHistoryRecording({
        lastCheckAt: new Date(now.getTime() - 16 * MINUTE),
        now: now,
      }),
    ).toBe(false);
    expect(
      isInstallationHealthHistoryRecording({ lastCheckAt: null, now: now }),
    ).toBe(false);
  });
});

describe("what the card says from the record", () => {
  const now: Date = new Date("2026-12-04T09:00:00.000Z");
  const open: InstallationHealthHistoryPeriod = period({
    findingKey: "clickhouse-disk",
    openedAt: "2026-12-04T06:20:00.000Z",
    lastSeenAt: "2026-12-04T09:00:00.000Z",
  });
  const earlier: Array<InstallationHealthHistoryPeriod> = [
    period({
      findingKey: "clickhouse-disk",
      openedAt: "2026-12-03T01:00:00.000Z",
      clearedAt: "2026-12-03T01:30:00.000Z",
      closedAt: "2026-12-03T01:30:00.000Z",
    }),
    period({
      findingKey: "clickhouse-disk",
      openedAt: "2026-11-30T01:00:00.000Z",
      clearedAt: "2026-11-30T01:30:00.000Z",
      closedAt: "2026-11-30T01:30:00.000Z",
    }),
    // More than 7 days ago: not counted.
    period({
      findingKey: "clickhouse-disk",
      openedAt: "2026-11-26T01:00:00.000Z",
      clearedAt: "2026-11-26T01:30:00.000Z",
      closedAt: "2026-11-26T01:30:00.000Z",
    }),
  ];

  test("since when a listed finding has been there, and for how long", () => {
    const record: InstallationHealthHistoryAnswer = history([open, ...earlier]);

    expect(
      getInstallationHealthOpenPeriod({
        history: record,
        findingKey: "clickhouse-disk",
      }),
    ).toBe(open);
    expect(getInstallationHealthPeriodSeconds({ period: open, now: now })).toBe(
      2 * 60 * 60 + 40 * 60,
    );
    expect(
      getInstallationHealthOpenPeriod({
        history: record,
        findingKey: "queue-backlog",
      }),
    ).toBeNull();
  });

  test("how many other times it was there in the last 7 days", () => {
    expect(
      countInstallationHealthEarlierPeriods({
        history: history([open, ...earlier]),
        findingKey: "clickhouse-disk",
        now: now,
      }),
    ).toBe(2);
  });

  test("what cleared in the last 24 hours and is not listed now, newest end first", () => {
    const cleared: InstallationHealthHistoryPeriod = period({
      findingKey: "postgres-connections",
      openedAt: "2026-12-04T01:00:00.000Z",
      clearedAt: "2026-12-04T01:20:00.000Z",
      closedAt: "2026-12-04T01:20:00.000Z",
    });
    // Not seen by the last check, but not closed yet: it counts.
    const clearing: InstallationHealthHistoryPeriod = period({
      findingKey: "valkey-memory",
      level: InstallationHealthLevel.Warn,
      openedAt: "2026-12-04T07:00:00.000Z",
      clearedAt: "2026-12-04T08:55:00.000Z",
    });
    // Cleared, then back: listed now, so not here.
    const back: InstallationHealthHistoryPeriod = period({
      findingKey: "clickhouse-disk",
      openedAt: "2026-12-04T02:00:00.000Z",
      clearedAt: "2026-12-04T02:30:00.000Z",
      closedAt: "2026-12-04T02:30:00.000Z",
    });
    const old: InstallationHealthHistoryPeriod = period({
      findingKey: "queue-backlog",
      openedAt: "2026-12-02T01:00:00.000Z",
      clearedAt: "2026-12-02T01:20:00.000Z",
      closedAt: "2026-12-02T01:20:00.000Z",
    });

    expect(
      getInstallationHealthClearedRecently({
        history: history([cleared, open, clearing, back, old]),
        listedKeys: ["clickhouse-disk"],
        now: now,
      }),
    ).toEqual([clearing, cleared]);
  });
});

describe("the API's answer, read back in the Admin Dashboard", () => {
  test("is read part by part, leaving out what it cannot read", () => {
    const parsed: InstallationHealthHistoryAnswer | null =
      parseInstallationHealthHistoryAnswer({
        from: "2026-11-05T00:00:00.000Z",
        to: "2026-12-04T09:00:00.000Z",
        timezone: "Europe/Berlin",
        firstCheckAt: "2026-11-01T00:00:00.000Z",
        lastCheckAt: "2026-12-04T08:55:00.000Z",
        isRecording: true,
        periods: [
          {
            findingKey: "global-probe-behind-1",
            level: "fix",
            openedAt: "2026-12-04T02:10:00.000Z",
            lastSeenAt: "2026-12-04T02:25:00.000Z",
            clearedAt: "2026-12-04T02:30:00.000Z",
            closedAt: "2026-12-04T02:30:00.000Z",
            checkCount: 4,
            finding: finding("global-probe-behind-1"),
          },
          { findingKey: "no-finding", level: "fix" },
          "not a period",
        ],
        days: [
          {
            startsAt: "2026-12-04T00:00:00.000Z",
            checkCount: 100,
            checksWithoutFix: 96,
            checksWithWarning: 0,
            scorePercent: 96,
          },
          { startsAt: "not a time" },
        ],
        gaps: [
          { from: "2026-12-01T00:00:00.000Z", to: "2026-12-01T01:00:00.000Z" },
          { from: "2026-12-01T00:00:00.000Z" },
        ],
        // What changed on the server (#12800).
        changes: [
          {
            id: "change-1",
            kind: "version-changed",
            at: "2026-12-04T02:00:00.000Z",
            appVersion: "18.2.0",
            fromVersion: "18.1.0",
            summary: "The version changed from 18.1.0 to 18.2.0.",
          },
          { id: "change-2", kind: "something-new", at: "2026-12-04T02:00:00Z" },
        ],
      });

    expect(parsed).not.toBeNull();
    expect(parsed?.timezone).toBe("Europe/Berlin");
    expect(parsed?.periods).toHaveLength(1);
    expect(parsed?.periods[0]).toMatchObject({
      findingKey: "global-probe-behind-1",
      kind: "global-probe-behind",
      level: InstallationHealthLevel.Fix,
      lastLevel: InstallationHealthLevel.Fix,
      closedAt: "2026-12-04T02:30:00.000Z",
      checkCount: 4,
    });
    // Its worst finding is its last when the answer has no other.
    expect(parsed?.periods[0]?.worstFinding.id).toBe("global-probe-behind-1");
    expect(parsed?.days).toHaveLength(1);
    expect(parsed?.gaps).toHaveLength(1);
    expect(parsed?.changes).toHaveLength(1);
    expect(parsed?.changes[0]).toMatchObject({
      id: "change-1",
      appVersion: "18.2.0",
      fromVersion: "18.1.0",
    });
  });

  test("a page that is not its answer (a proxy's, say) is no answer", () => {
    expect(parseInstallationHealthHistoryAnswer(null)).toBeNull();
    expect(parseInstallationHealthHistoryAnswer("<html>")).toBeNull();
    expect(
      parseInstallationHealthHistoryAnswer({ from: "2026-12-04T00:00:00Z" }),
    ).toBeNull();
  });

  test("a check's time is kept apart from its age: before the first, no times", () => {
    const parsed: InstallationHealthHistoryAnswer | null =
      parseInstallationHealthHistoryAnswer({
        from: "2026-11-05T00:00:00.000Z",
        to: "2026-12-04T09:00:00.000Z",
        periods: [],
        isRecording: "yes",
      });

    expect(parsed).toMatchObject({
      timezone: "UTC",
      firstCheckAt: null,
      lastCheckAt: null,
      isRecording: false,
      days: [],
      gaps: [],
      // A server older than #12800 says nothing of what changed.
      changes: [],
    });
  });
});
