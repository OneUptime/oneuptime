import {
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  InstallationHealthDayScore,
  InstallationHealthHistoryPeriod,
} from "../../../Types/InstallationHealth/InstallationHealthHistory";
import WeeklyHealthDigestUtil, {
  formatWeeklyHealthDigestDuration,
  isWeeklyHealthDigestOn,
  isWeeklyHealthDigestOnByDefault,
  WEEKLY_HEALTH_DIGEST_TOP_EVENTS,
  WeeklyHealthDigest,
  WeeklyHealthDigestEvent,
  WeeklyHealthDigestFacts,
  WeeklyHealthDigestForecast,
} from "../../../Types/InstallationHealth/WeeklyHealthDigest";
import {
  InstanceCapacityCheck,
  InstanceCapacityResult,
  InstanceCapacitySetting,
  InstanceCapacityState,
  InstanceCapacityValkey,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import { InstanceCapacityForecastBasis } from "../../../Types/InstanceCapacity/InstanceCapacityForecast";
import { describe, expect, test } from "@jest/globals";

/*
 * THE WEEK OF ONEUPTIME HEALTH (#12801).
 *
 * On Monday mornings the master admins are emailed the week: each day's
 * score, what was open and what opened and cleared - five of them, with
 * where each is fixed - what runs out within 30 days, and a newer release.
 * Only when there is something to say: a quiet week sends nothing, so an
 * email from it always means something.
 */

// A Monday, 08:00 UTC: the week is 30 November to 6 December.
const NOW: Date = new Date("2026-12-07T08:00:00.000Z");

const getFinding: (data: {
  id: string;
  title: string;
  level: InstallationHealthLevel;
  adminPath?: string | null | undefined;
  values?: Record<string, string> | undefined;
}) => InstallationHealthFinding = (data: {
  id: string;
  title: string;
  level: InstallationHealthLevel;
  adminPath?: string | null | undefined;
  values?: Record<string, string> | undefined;
}): InstallationHealthFinding => {
  return {
    id: data.id,
    level: data.level,
    title: data.title,
    words: data.title,
    fix: null,
    values: data.values || {},
    adminPath: data.adminPath ?? null,
    guidePath: null,
    sentence: data.title,
    fixSentence: null,
  };
};

const getPeriod: (data: {
  key: string;
  id?: string | undefined;
  title: string;
  level?: InstallationHealthLevel | undefined;
  openedAt: string;
  clearedAt?: string | null | undefined;
  adminPath?: string | null | undefined;
  values?: Record<string, string> | undefined;
}) => InstallationHealthHistoryPeriod = (data: {
  key: string;
  id?: string | undefined;
  title: string;
  level?: InstallationHealthLevel | undefined;
  openedAt: string;
  clearedAt?: string | null | undefined;
  adminPath?: string | null | undefined;
  values?: Record<string, string> | undefined;
}): InstallationHealthHistoryPeriod => {
  const level: InstallationHealthLevel =
    data.level || InstallationHealthLevel.Fix;
  const finding: InstallationHealthFinding = getFinding({
    id: data.id || data.key,
    title: data.title,
    level: level,
    adminPath: data.adminPath,
    values: data.values,
  });

  return {
    findingKey: data.key,
    kind: data.id || data.key,
    level: level,
    lastLevel: level,
    openedAt: data.openedAt,
    lastSeenAt: data.clearedAt || NOW.toISOString(),
    clearedAt: data.clearedAt ?? null,
    closedAt: data.clearedAt ?? null,
    checkCount: 12,
    finding: finding,
    worstFinding: finding,
  };
};

// The record's days, 30 November to today, 7 December, under way.
const getDays: (
  scores?: Array<number | null> | undefined,
) => Array<InstallationHealthDayScore> = (
  scores?: Array<number | null> | undefined,
): Array<InstallationHealthDayScore> => {
  const days: Array<InstallationHealthDayScore> = [];

  for (let index: number = 0; index < 8; index++) {
    const score: number | null = scores ? scores[index] ?? null : 100;

    days.push({
      startsAt: new Date(
        Date.UTC(2026, 10, 30) + index * 24 * 60 * 60 * 1000,
      ).toISOString(),
      checkCount: score === null ? 0 : 288,
      checksWithoutFix: score === null ? 0 : Math.round((288 * score) / 100),
      checksWithWarning: 0,
      scorePercent: score,
    });
  }

  return days;
};

const getFacts: (
  data: Partial<WeeklyHealthDigestFacts>,
) => WeeklyHealthDigestFacts = (
  data: Partial<WeeklyHealthDigestFacts>,
): WeeklyHealthDigestFacts => {
  return {
    periods: [],
    days: getDays(),
    forecasts: [],
    now: NOW,
    ...data,
  };
};

const getDigest: (
  data: Partial<WeeklyHealthDigestFacts>,
) => WeeklyHealthDigest = (
  data: Partial<WeeklyHealthDigestFacts>,
): WeeklyHealthDigest => {
  const digest: WeeklyHealthDigest | null = WeeklyHealthDigestUtil.getDigest(
    getFacts(data),
  );

  expect(digest).not.toBeNull();

  return digest as WeeklyHealthDigest;
};

const getTitles: (digest: WeeklyHealthDigest) => Array<string> = (
  digest: WeeklyHealthDigest,
): Array<string> => {
  return digest.events.map((event: WeeklyHealthDigestEvent): string => {
    return event.title;
  });
};

const getText: (digest: WeeklyHealthDigest) => {
  title: string;
  body: string;
} = (digest: WeeklyHealthDigest): { title: string; body: string } => {
  return WeeklyHealthDigestUtil.getText(digest, {
    serverName: "oneuptime.example.com",
    healthUrl: "https://oneuptime.example.com/admin/health",
    getEventUrl: (event: WeeklyHealthDigestEvent): string => {
      return `https://oneuptime.example.com/admin/health/finding/${event.findingKey}`;
    },
    now: NOW,
  });
};

// Open since Sunday evening: 12 hours.
const CLICKHOUSE_DOWN: InstallationHealthHistoryPeriod = getPeriod({
  key: "clickhouse",
  title: "ClickHouse is not answering",
  openedAt: "2026-12-06T20:00:00.000Z",
  adminPath: "/admin/health",
});

// Open for twelve days, from before the week.
const CERTIFICATE_DUE: InstallationHealthHistoryPeriod = getPeriod({
  key: "served-certificate-expiring",
  title: "The certificate expires soon",
  level: InstallationHealthLevel.Warn,
  openedAt: "2026-11-25T08:00:00.000Z",
  adminPath: "/admin/settings/certificates",
});

// Came and went on Wednesday: 2 h 30 min.
const QUEUE_BACKLOG: InstallationHealthHistoryPeriod = getPeriod({
  key: "queue-backlog-Telemetry",
  id: "queue-backlog",
  title: "Background jobs are backing up",
  openedAt: "2026-12-02T10:00:00.000Z",
  clearedAt: "2026-12-02T12:30:00.000Z",
});

// A day, from Thursday to Friday.
const PROBE_BEHIND: InstallationHealthHistoryPeriod = getPeriod({
  key: "global-probe-behind-probe-1",
  id: "global-probe-behind",
  title: "A global probe is behind",
  level: InstallationHealthLevel.Warn,
  openedAt: "2026-12-03T09:00:00.000Z",
  clearedAt: "2026-12-04T09:00:00.000Z",
});

describe("whether the digest is sent at all", () => {
  test("until a master admin chooses: on a self-hosted server, and not on OneUptime Cloud", () => {
    expect(isWeeklyHealthDigestOnByDefault(false)).toBe(true);
    expect(isWeeklyHealthDigestOnByDefault(true)).toBe(false);
    expect(isWeeklyHealthDigestOn(undefined, false)).toBe(true);
    expect(isWeeklyHealthDigestOn(null, false)).toBe(true);
    expect(isWeeklyHealthDigestOn(null, true)).toBe(false);
  });

  test("once a master admin chooses, as chosen", () => {
    expect(isWeeklyHealthDigestOn(false, false)).toBe(false);
    expect(isWeeklyHealthDigestOn(true, true)).toBe(true);
  });
});

describe("a quiet week", () => {
  test("sends nothing: no finding, nothing running out within 30 days, no newer release", () => {
    expect(
      WeeklyHealthDigestUtil.getDigest(
        getFacts({
          // Cleared before the week began.
          periods: [
            getPeriod({
              key: "clickhouse",
              title: "ClickHouse is not answering",
              openedAt: "2026-11-20T10:00:00.000Z",
              clearedAt: "2026-11-25T10:00:00.000Z",
            }),
          ],
          forecasts: [
            { name: "ClickHouse disk default on ch-0", days: 45 },
            { name: "Valkey memory", days: Number.NaN },
          ],
        }),
      ),
    ).toBeNull();
  });

  test("a finding that cleared in the week is something to say", () => {
    expect(getTitles(getDigest({ periods: [QUEUE_BACKLOG] }))).toEqual([
      "Background jobs are backing up",
    ]);
  });
});

describe("what needed attention", () => {
  test("open first, to fix first, then the longest", () => {
    const digest: WeeklyHealthDigest = getDigest({
      periods: [PROBE_BEHIND, QUEUE_BACKLOG, CERTIFICATE_DUE, CLICKHOUSE_DOWN],
    });

    expect(getTitles(digest)).toEqual([
      "ClickHouse is not answering",
      "The certificate expires soon",
      "Background jobs are backing up",
      "A global probe is behind",
    ]);
    expect(digest.eventCount).toBe(4);
    expect(digest.openFixCount).toBe(1);
    expect(digest.openWarnCount).toBe(1);
    expect(digest.events[2]).toEqual({
      findingKey: "queue-backlog-Telemetry",
      findingId: "queue-backlog",
      title: "Background jobs are backing up",
      level: InstallationHealthLevel.Fix,
      openedAt: "2026-12-02T10:00:00.000Z",
      clearedAt: "2026-12-02T12:30:00.000Z",
      adminPath: null,
    });
  });

  test("among cleared ones of one level, the longest first", () => {
    const short: InstallationHealthHistoryPeriod = getPeriod({
      key: "redis",
      title: "Valkey is not answering",
      openedAt: "2026-12-01T10:00:00.000Z",
      clearedAt: "2026-12-01T10:10:00.000Z",
    });

    expect(getTitles(getDigest({ periods: [short, QUEUE_BACKLOG] }))).toEqual([
      "Background jobs are backing up",
      "Valkey is not answering",
    ]);
  });

  test(`${WEEKLY_HEALTH_DIGEST_TOP_EVENTS} are listed, and the rest counted for OneUptime Health`, () => {
    const periods: Array<InstallationHealthHistoryPeriod> = [];

    for (let index: number = 0; index < 7; index++) {
      periods.push(
        getPeriod({
          key: `finding-${index}`,
          title: `Finding ${index}`,
          openedAt: `2026-12-0${index + 1}T09:00:00.000Z`,
          clearedAt: `2026-12-0${index + 1}T10:00:00.000Z`,
        }),
      );
    }

    const digest: WeeklyHealthDigest = getDigest({ periods: periods });

    expect(digest.events).toHaveLength(WEEKLY_HEALTH_DIGEST_TOP_EVENTS);
    expect(digest.eventCount).toBe(7);
    expect(getText(digest).body).toContain(
      "And 2 more on OneUptime Health: https://oneuptime.example.com/admin/health",
    );
  });

  test("a finding that opened twice in the week is listed once, by its newest period", () => {
    const digest: WeeklyHealthDigest = getDigest({
      periods: [
        getPeriod({
          key: "clickhouse",
          title: "ClickHouse is not answering",
          openedAt: "2026-12-01T10:00:00.000Z",
          clearedAt: "2026-12-01T11:00:00.000Z",
        }),
        CLICKHOUSE_DOWN,
      ],
    });

    expect(digest.eventCount).toBe(1);
    expect(digest.events[0]?.clearedAt).toBeNull();
    expect(digest.events[0]?.openedAt).toBe("2026-12-06T20:00:00.000Z");
  });
});

describe("a newer release", () => {
  const UPDATE_AVAILABLE: InstallationHealthHistoryPeriod = getPeriod({
    key: InstallationHealthFindingId.UpdateAvailable,
    title: "A newer version of OneUptime is available",
    level: InstallationHealthLevel.Warn,
    openedAt: "2026-11-10T08:00:00.000Z",
    values: { current: "10.0.1", latest: "10.0.5" },
  });

  test("is something to say, and said once: with both versions, never also as a finding", () => {
    const digest: WeeklyHealthDigest = getDigest({
      periods: [UPDATE_AVAILABLE],
    });

    expect(digest.events).toEqual([]);
    expect(digest.openWarnCount).toBe(0);
    expect(digest.version).toEqual({ current: "10.0.1", latest: "10.0.5" });
    expect(getText(digest).body).toContain(
      "OneUptime 10.0.5 is out; this server runs 10.0.1.",
    );
  });

  test("one installed in the week is what opened and cleared", () => {
    const digest: WeeklyHealthDigest = getDigest({
      periods: [
        getPeriod({
          key: InstallationHealthFindingId.UpdateAvailable,
          title: "A newer version of OneUptime is available",
          level: InstallationHealthLevel.Warn,
          openedAt: "2026-11-10T08:00:00.000Z",
          clearedAt: "2026-12-03T08:00:00.000Z",
          values: { current: "10.0.1", latest: "10.0.5" },
        }),
      ],
    });

    expect(digest.version).toBeNull();
    expect(getTitles(digest)).toEqual([
      "A newer version of OneUptime is available",
    ]);
  });
});

describe("what runs out", () => {
  test("within 30 days, soonest first; later, never or not known is left out", () => {
    const forecasts: Array<WeeklyHealthDigestForecast> = [
      { name: "PostgreSQL connections", days: 20 },
      { name: "Valkey memory", days: 3 },
      { name: "ClickHouse disk default on ch-1", days: 30 },
      { name: "ClickHouse disk default on ch-0", days: 0 },
      { name: "Queue Valkey memory", days: Number.NaN },
    ];

    const digest: WeeklyHealthDigest = getDigest({ forecasts: forecasts });

    expect(digest.forecasts).toEqual([
      { name: "ClickHouse disk default on ch-0", days: 0 },
      { name: "Valkey memory", days: 3 },
      { name: "PostgreSQL connections", days: 20 },
    ]);

    const body: string = getText(digest).body;

    expect(body).toContain("Running out within 30\u00A0days at its rate:");
    expect(body).toContain("- ClickHouse disk default on ch-0: full now.");
    expect(body).toContain("- Valkey memory: in about 3\u00A0days.");
    expect(body).toContain("- PostgreSQL connections: in about 20\u00A0days.");
  });

  test("of OneUptime Health > Capacity's results, each named for what it is of", () => {
    const results: Array<InstanceCapacityResult> = [
      {
        check: InstanceCapacityCheck.ClickhouseDisk,
        state: InstanceCapacityState.NearLimit,
        setting: InstanceCapacitySetting.ClickhouseDisk,
        clickhouseDisk: {
          host: "ch-0",
          diskName: "default",
          usedBytes: 80,
          totalBytes: 100,
          percent: 80,
          forecast: {
            state: "days",
            days: 12,
            perDay: 1,
            basis: InstanceCapacityForecastBasis.Partitions,
          },
        },
      },
      {
        check: InstanceCapacityCheck.ValkeyMemory,
        state: InstanceCapacityState.NearLimit,
        setting: InstanceCapacitySetting.ValkeyMemory,
        valkey: {
          instance: InstanceCapacityValkey.QueueValkey,
          usedBytes: 100,
          maxBytes: 100,
          percent: 100,
        },
        forecast: {
          state: "full",
          perDay: 1,
          basis: InstanceCapacityForecastBasis.Samples,
        },
      },
      {
        check: InstanceCapacityCheck.QueueBacklog,
        state: InstanceCapacityState.Healthy,
        setting: InstanceCapacitySetting.Workers,
        queue: { queue: "Telemetry", oldestWaitingMs: 1000 },
        forecast: {
          state: "days",
          days: 9,
          perDay: 1,
          basis: InstanceCapacityForecastBasis.Samples,
        },
      },
      {
        check: InstanceCapacityCheck.PostgresConnections,
        state: InstanceCapacityState.Healthy,
        setting: InstanceCapacitySetting.PgBouncer,
        postgres: { inUse: 10, max: 100, percent: 10 },
        forecast: {
          state: "not-growing",
          perDay: null,
          basis: InstanceCapacityForecastBasis.Samples,
        },
      },
      {
        check: InstanceCapacityCheck.ProbeBacklog,
        state: InstanceCapacityState.Unknown,
        setting: InstanceCapacitySetting.ProbeCapacity,
      },
    ];

    expect(WeeklyHealthDigestUtil.getForecasts(results)).toEqual([
      { name: "ClickHouse disk default on ch-0", days: 12 },
      { name: "Queue Valkey memory", days: 0 },
      { name: "Background jobs: the Telemetry queue", days: 9 },
    ]);
  });
});

describe("the days", () => {
  test("the seven whole days before it is sent: today, under way, is left out", () => {
    const digest: WeeklyHealthDigest = getDigest({
      periods: [CLICKHOUSE_DOWN],
      days: getDays([100, 100, 75.5, null, 100, 100, 96, 40]),
    });

    expect(
      digest.days.map((day: InstallationHealthDayScore): string => {
        return day.startsAt;
      }),
    ).toEqual([
      "2026-11-30T00:00:00.000Z",
      "2026-12-01T00:00:00.000Z",
      "2026-12-02T00:00:00.000Z",
      "2026-12-03T00:00:00.000Z",
      "2026-12-04T00:00:00.000Z",
      "2026-12-05T00:00:00.000Z",
      "2026-12-06T00:00:00.000Z",
    ]);

    const body: string = getText(digest).body;

    expect(body).toContain("Mon 2026-11-30: 100%");
    // Never rounded up to a day with nothing to fix.
    expect(body).toContain("Wed 2026-12-02: 75%");
    expect(body).toContain("Thu 2026-12-03: no checks");
    expect(body).toContain("Sun 2026-12-06: 96%");
    expect(body).not.toContain("2026-12-07: ");
  });
});

describe("the email", () => {
  test("names the server and what is open in its subject", () => {
    const digest: WeeklyHealthDigest = getDigest({
      periods: [CLICKHOUSE_DOWN, CERTIFICATE_DUE, QUEUE_BACKLOG],
    });

    expect(getText(digest).title).toBe(
      "OneUptime Health of oneuptime.example.com this week: 1 to fix, 1 to watch",
    );
    expect(getText(getDigest({ periods: [QUEUE_BACKLOG] })).title).toBe(
      "OneUptime Health of oneuptime.example.com this week",
    );
  });

  test("lists each with when it opened or how long it lasted, and the page it is fixed on", () => {
    const body: string = getText(
      getDigest({ periods: [CLICKHOUSE_DOWN, QUEUE_BACKLOG] }),
    ).body;

    expect(body.split("\n")).toEqual(
      expect.arrayContaining([
        "OneUptime Health of oneuptime.example.com, the week to 2026-12-07 08:00 UTC.",
        "What needed attention:",
        "- To fix: ClickHouse is not answering - open since 2026-12-06 20:00 UTC. https://oneuptime.example.com/admin/health/finding/clickhouse",
        "- To fix: Background jobs are backing up - cleared 2026-12-02 12:30 UTC, after 2\u00A0h 30\u00A0min. https://oneuptime.example.com/admin/health/finding/queue-backlog-Telemetry",
        "OneUptime Health: https://oneuptime.example.com/admin/health",
      ]),
    );
    expect(body).toContain(
      "only when there is something to say. Master admins turn it off under Outage Notifications",
    );
  });
});

describe("how long", () => {
  test("in minutes, hours and days", () => {
    expect(formatWeeklyHealthDigestDuration(10 * 1000)).toBe("1\u00A0min");
    expect(formatWeeklyHealthDigestDuration(45 * 60 * 1000)).toBe(
      "45\u00A0min",
    );
    expect(formatWeeklyHealthDigestDuration(150 * 60 * 1000)).toBe(
      "2\u00A0h 30\u00A0min",
    );
    expect(formatWeeklyHealthDigestDuration(3 * 60 * 60 * 1000)).toBe(
      "3\u00A0h",
    );
    expect(formatWeeklyHealthDigestDuration(28 * 60 * 60 * 1000)).toBe(
      "1\u00A0day 4\u00A0h",
    );
    expect(formatWeeklyHealthDigestDuration(3 * 24 * 60 * 60 * 1000)).toBe(
      "3\u00A0days",
    );
  });
});
