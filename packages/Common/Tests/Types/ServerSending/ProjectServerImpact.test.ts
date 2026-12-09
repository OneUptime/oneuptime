import {
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { InstallationHealthHistoryPeriod } from "../../../Types/InstallationHealth/InstallationHealthHistory";
import ProjectServerImpact, {
  NO_SERVER_IMPACT,
  PROJECT_SERVER_IMPACT_API_PATH,
  ServerImpactArea,
} from "../../../Types/ServerSending/ProjectServerImpact";
import ProjectServerImpactFindings, {
  ServerImpactLive,
} from "../../../Types/ServerSending/ProjectServerImpactFindings";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT A PROJECT'S MEMBERS ARE TOLD WHILE THIS SERVER IS BEHIND (#12798).
 *
 * Their logs and traces stopped arriving and they debugged their own
 * collector; an incident fired and nobody was paged yet; monitors were
 * checked late. Only master admins were told. Now three answers - telemetry
 * delayed, notifications delayed, monitors checked late - each since when,
 * from OneUptime Health's record and what the App sees now, and nothing
 * that names a datastore, a queue or a setting.
 */

const NOW: Date = new Date("2026-12-06T14:30:00.000Z");
const OPENED: string = "2026-12-06T14:05:00.000Z";

const finding: (
  id: string,
  times?: Record<string, string>,
) => InstallationHealthFinding = (
  id: string,
  times?: Record<string, string>,
): InstallationHealthFinding => {
  return {
    id: id,
    level: InstallationHealthLevel.Fix,
    title: id,
    words: id,
    fix: null,
    values: {},
    ...(times ? { times: times } : {}),
    adminPath: null,
    guidePath: null,
    sentence: id,
    fixSentence: null,
  };
};

const period: (
  findingKey: string,
  data?: Partial<InstallationHealthHistoryPeriod>,
) => InstallationHealthHistoryPeriod = (
  findingKey: string,
  data?: Partial<InstallationHealthHistoryPeriod>,
): InstallationHealthHistoryPeriod => {
  return {
    findingKey: findingKey,
    kind: findingKey,
    level: InstallationHealthLevel.Fix,
    lastLevel: InstallationHealthLevel.Fix,
    openedAt: OPENED,
    lastSeenAt: "2026-12-06T14:25:00.000Z",
    clearedAt: null,
    closedAt: null,
    checkCount: 5,
    finding: finding(findingKey),
    worstFinding: finding(findingKey),
    ...data,
  };
};

// The App cannot tell: the record says.
const NOT_KNOWN: ServerImpactLive = {
  clickhouseDownSince: undefined,
  insertBackpressureSince: undefined,
};

const answerOf: (
  periods: Array<InstallationHealthHistoryPeriod>,
  live?: Partial<ServerImpactLive>,
) => ReturnType<typeof ProjectServerImpactFindings.getAnswer> = (
  periods: Array<InstallationHealthHistoryPeriod>,
  live?: Partial<ServerImpactLive>,
): ReturnType<typeof ProjectServerImpactFindings.getAnswer> => {
  return ProjectServerImpactFindings.getAnswer({
    periods: periods,
    live: { ...NOT_KNOWN, ...live },
    now: NOW,
  });
};

describe("which findings a project's members are told of", () => {
  test.each([
    ["clickhouse", ServerImpactArea.Telemetry],
    ["clickhouse-insert-backpressure", ServerImpactArea.Telemetry],
    // A full disk, a read-only table: ClickHouse refuses the inserts.
    ["clickhouse-inserts-refused-243", ServerImpactArea.Telemetry],
    ["queue-backlog-Telemetry", ServerImpactArea.Telemetry],
    ["queue-backlog-WorkerCritical", ServerImpactArea.Notifications],
    ["queue-backlog-WorkerNotifications", ServerImpactArea.Notifications],
    [
      "global-probe-behind-6f1c3a52-0000-4000-8000-000000000001",
      ServerImpactArea.Monitors,
    ],
    ["queue-backlog-MonitorIngest", ServerImpactArea.Monitors],
  ])("%s", (findingKey: string, area: ServerImpactArea) => {
    expect(
      ProjectServerImpactFindings.getArea({
        findingKey: findingKey,
        finding: null,
        now: NOW,
      }),
    ).toBe(area);
  });

  test.each([
    // Filling, not full: telemetry is stored until ClickHouse refuses it.
    "clickhouse-disk",
    "clickhouse-disk-forecast",
    "clickhouse-too-many-parts",
    "clickhouse-schema-drift",
    "queue-backlog-Worker",
    "queue-backlog-AuditLogWrite",
    "global-probe-devices-behind-6f1c3a52",
    "global-probe-release",
    "valkey-memory",
    "postgres",
    "migration-failed",
  ])("not %s", (findingKey: string) => {
    expect(
      ProjectServerImpactFindings.getArea({
        findingKey: findingKey,
        finding: null,
        now: NOW,
      }),
    ).toBeNull();
  });

  test("telemetry lost is told for ten minutes after the loss ended", () => {
    const lostUntil: (to: string) => ServerImpactArea | null = (
      to: string,
    ): ServerImpactArea | null => {
      return ProjectServerImpactFindings.getArea({
        findingKey: "telemetry-lost-storage-refused",
        finding: finding("telemetry-lost-storage-refused", {
          from: "2026-12-06T13:00:00.000Z",
          to: to,
        }),
        now: NOW,
      });
    };

    expect(lostUntil("2026-12-06T14:28:00.000Z")).toBe(
      ServerImpactArea.Telemetry,
    );
    expect(lostUntil("2026-12-06T14:20:00.000Z")).toBe(
      ServerImpactArea.Telemetry,
    );
    expect(lostUntil("2026-12-06T14:19:59.000Z")).toBeNull();
    expect(
      ProjectServerImpactFindings.getArea({
        findingKey: "telemetry-lost",
        finding: finding("telemetry-lost"),
        now: NOW,
      }),
    ).toBeNull();
  });
});

describe("the answer", () => {
  test("nothing found: nothing to tell", () => {
    expect(answerOf([])).toEqual(NO_SERVER_IMPACT);
    expect(answerOf([period("valkey-memory")])).toEqual(NO_SERVER_IMPACT);
  });

  test("each answer since the earliest of its findings", () => {
    expect(
      answerOf([
        period("queue-backlog-Telemetry", {
          openedAt: "2026-12-06T14:15:00.000Z",
        }),
        period("clickhouse-insert-backpressure"),
        period("queue-backlog-WorkerCritical", {
          openedAt: "2026-12-06T13:50:00.000Z",
        }),
        period("global-probe-behind-1", {
          openedAt: "2026-12-06T14:20:00.000Z",
        }),
      ]),
    ).toEqual({
      telemetryDelayed: { since: OPENED },
      notificationsDelayed: { since: "2026-12-06T13:50:00.000Z" },
      monitorsCheckedLate: { since: "2026-12-06T14:20:00.000Z" },
    });
  });

  test("only while it lasts: a period that cleared, that closed, or that the record has not seen lately is over", () => {
    expect(
      answerOf([
        period("clickhouse-insert-backpressure", {
          clearedAt: "2026-12-06T14:25:00.000Z",
        }),
        period("queue-backlog-WorkerCritical", {
          closedAt: "2026-12-06T14:25:00.000Z",
          clearedAt: "2026-12-06T14:20:00.000Z",
        }),
        // The record stopped twenty minutes ago and more.
        period("global-probe-behind-1", {
          lastSeenAt: "2026-12-06T14:09:59.000Z",
        }),
      ]),
    ).toEqual(NO_SERVER_IMPACT);
  });

  test("ClickHouse not answering the App: told at once, before the record's next check", () => {
    expect(
      answerOf([], {
        clickhouseDownSince: new Date("2026-12-06T14:29:30.000Z"),
      }),
    ).toEqual({
      ...NO_SERVER_IMPACT,
      telemetryDelayed: { since: "2026-12-06T14:29:30.000Z" },
    });
  });

  test("since when the record says, when it saw it first", () => {
    expect(
      answerOf([period("clickhouse")], {
        clickhouseDownSince: new Date("2026-12-06T14:29:30.000Z"),
      }).telemetryDelayed,
    ).toEqual({ since: OPENED });
  });

  test("ClickHouse back as the App sees it: over at once, whatever the record still holds", () => {
    expect(
      answerOf(
        [period("clickhouse"), period("clickhouse-insert-backpressure")],
        {
          clickhouseDownSince: null,
          insertBackpressureSince: null,
        },
      ),
    ).toEqual(NO_SERVER_IMPACT);
  });

  test("what the App cannot tell, the record says", () => {
    expect(
      answerOf([period("clickhouse-insert-backpressure")], {
        clickhouseDownSince: null,
      }).telemetryDelayed,
    ).toEqual({ since: OPENED });
  });

  test("never a datastore, a queue or what a finding said: three times or nothing", () => {
    const answer: ReturnType<typeof ProjectServerImpactFindings.getAnswer> =
      answerOf([
        period("clickhouse-inserts-refused-243"),
        period("queue-backlog-WorkerNotifications"),
      ]);

    expect(Object.keys(answer).sort()).toEqual([
      "monitorsCheckedLate",
      "notificationsDelayed",
      "telemetryDelayed",
    ]);

    const text: string = JSON.stringify(answer);

    for (const word of ["clickhouse", "ClickHouse", "Worker", "queue", "243"]) {
      expect({ word: word, said: text.includes(word) }).toEqual({
        word: word,
        said: false,
      });
    }
  });
});

describe("as a page reads it", () => {
  test("is at /project-server-impact", () => {
    expect(PROJECT_SERVER_IMPACT_API_PATH).toBe("/project-server-impact");
  });

  test("a time is an answer", () => {
    expect(
      ProjectServerImpact.parse({
        telemetryDelayed: { since: "2026-12-06T14:05:00Z" },
        notificationsDelayed: null,
        monitorsCheckedLate: { since: "2026-12-06T13:00:00.000Z" },
      }),
    ).toEqual({
      telemetryDelayed: { since: "2026-12-06T14:05:00.000Z" },
      notificationsDelayed: null,
      monitorsCheckedLate: { since: "2026-12-06T13:00:00.000Z" },
    });
  });

  test("anything else - an older server's 404, a failed read - is nothing to tell", () => {
    for (const value of [
      undefined,
      null,
      "error",
      [],
      { error: "Not found" },
      {
        telemetryDelayed: true,
        notificationsDelayed: { since: "yesterday-ish" },
        monitorsCheckedLate: { since: 5 },
      },
    ]) {
      expect(ProjectServerImpact.parse(value)).toEqual(NO_SERVER_IMPACT);
    }
  });
});
