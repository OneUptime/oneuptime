import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import type { Mock } from "jest-mock";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";

/*
 * ONEUPTIME HEALTH > HISTORY (#12786), ON EVERY EDITION.
 *
 * The last 30 days of what needed attention, from the record the Workers
 * keep every 5 minutes: a timeline with a lane per kind of finding, red for
 * fix and amber for warn, and each day's score - the share of its checks
 * that found nothing to fix - then each period in words, newest first. A
 * stretch nobody checked is drawn grey, never as healthy, and a record the
 * Workers stopped writing says since when.
 *
 * Above the lanes, what changed on the server (#12800), and under a period
 * that began within 2 hours after an upgrade, a settings save or a
 * migration run, that change.
 *
 * Under the periods, downtime and lost telemetry in the last 7 days
 * (#13558), which ReceivingHistorySummary's own tests read: a stand-in here.
 */

jest.mock("../../../UI/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;

  const mocked: Record<string, unknown> = { ...actual };

  Object.defineProperty(mocked, "BILLING_ENABLED", {
    get: (): boolean => {
      return false;
    },
  });

  return mocked;
});

jest.mock("../../../UI/Components/Page/Page", () => {
  const react: typeof import("react") = jest.requireActual(
    "react",
  ) as typeof import("react");

  return {
    __esModule: true,
    default: (props: {
      title: string;
      children: ReactElement | Array<ReactElement>;
    }): ReactElement => {
      return react.createElement(
        "main",
        { "data-testid": "page", "data-title": props.title },
        props.children,
      );
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/ReceivingHistorySummary",
  () => {
    const react: typeof import("react") = jest.requireActual(
      "react",
    ) as typeof import("react");

    return {
      __esModule: true,
      default: (): ReactElement => {
        return react.createElement("section", {
          "data-testid": "receiving-history-card",
        });
      },
    };
  },
);

jest.mock("../../../UI/Utils/API/API", () => {
  // The server's answers, worded as every page words them.
  const actual: { getFriendlyMessage: (err: unknown) => string } = (
    jest.requireActual("../../../UI/Utils/API/API") as {
      default: { getFriendlyMessage: (err: unknown) => string };
    }
  ).default;

  return {
    __esModule: true,
    default: {
      get: jest.fn(),
      getFriendlyMessage: (err: unknown): string => {
        return actual.getFriendlyMessage(err);
      },
    },
  };
});

import HealthHistory, {
  HISTORY_PAGE_COPY,
  HISTORY_PERIODS_PAGE_SIZE,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/History";
import {
  FINDINGS_HISTORY_API_ROUTE,
  formatHistoryDuration,
  formatHistoryMoment,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/FindingsHistoryData";
import {
  CHANGE_MARK_STEP_PERCENT,
  FindingsDayTone,
  FindingsTimelineChangeMark,
  FindingsTimelineLayout,
  FindingsTimelineQuietReason,
  getFindingsDayTone,
  getFindingsTimelineChangeMarks,
  getFindingsTimelineLayout,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/FindingsTimelineLayout";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { InstallationHealthLevel } from "../../../Types/InstallationHealth/InstallationHealth";
import {
  InstallationHealthHistoryAnswer,
  parseInstallationHealthHistoryAnswer,
} from "../../../Types/InstallationHealth/InstallationHealthHistory";
import { InstanceChange } from "../../../Types/InstallationHealth/InstanceChanges";
import {
  ERROR_REFERENCE_FIELD,
  getUnexplainedServerErrorMessage,
} from "../../../Types/Exception/UnexplainedError";
import { JSONObject } from "../../../Types/JSON";
import API from "../../../UI/Utils/API/API";
import { writeReaderDay } from "../../../UI/Utils/ReaderMoments";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

type ApiGet = Mock<(...args: Array<unknown>) => Promise<unknown>>;

const apiGet: ApiGet = API.get as unknown as ApiGet;

const HOUR: number = 60 * 60 * 1000;
const DAY: number = 24 * HOUR;

// The window: 3 days, ending now.
const TO: number = Date.parse("2026-12-04T12:00:00.000Z");
const FROM: number = Date.parse("2026-12-02T00:00:00.000Z");

function at(ms: number): string {
  return new Date(ms).toISOString();
}

function periodOf(data: {
  findingKey: string;
  kind?: string;
  level?: "fix" | "warn";
  openedAt: number;
  lastSeenAt?: number;
  closedAt?: number | null;
  title?: string;
}): JSONObject {
  const finding: JSONObject = {
    id: data.findingKey,
    level: data.level || "fix",
    title: data.title || "Background jobs",
    words: "Jobs are waiting.",
    fix: null,
    values: {},
    adminPath: null,
    guidePath: null,
    sentence: "Jobs are waiting.",
    fixSentence: null,
  };

  return {
    findingKey: data.findingKey,
    kind: data.kind || data.findingKey,
    level: data.level || "fix",
    lastLevel: data.level || "fix",
    openedAt: at(data.openedAt),
    lastSeenAt: at(data.lastSeenAt ?? data.closedAt ?? TO),
    clearedAt: data.closedAt ? at(data.closedAt) : null,
    closedAt: data.closedAt ? at(data.closedAt) : null,
    checkCount: 4,
    finding: finding,
    worstFinding: finding,
  };
}

// A change to the server, as GET /findings-history answers it (#12800).
function changeOf(data: {
  id: string;
  kind: string;
  at: number;
  appVersion?: string;
  fromVersion?: string;
  role?: string;
  hostname?: string;
  fields?: Array<{ name: string; title: string }>;
  actorName?: string;
  migrations?: Array<string>;
}): JSONObject {
  return {
    id: data.id,
    kind: data.kind,
    at: at(data.at),
    appVersion: data.appVersion || "18.2.0",
    role: data.role || null,
    hostname: data.hostname || null,
    fromVersion: data.fromVersion || null,
    fields: data.fields || [],
    actorUserId: data.actorName ? "admin-1" : null,
    actorName: data.actorName || null,
    credential: null,
    migrations: data.migrations || [],
    migrationCount: (data.migrations || []).length,
    summary: "",
  };
}

function historyOf(
  periods: Array<JSONObject>,
  data: {
    firstCheckAt?: number | null;
    lastCheckAt?: number;
    isRecording?: boolean;
    gaps?: Array<{ from: number; to: number }>;
    changes?: Array<JSONObject>;
  } = {},
): JSONObject {
  return {
    from: at(FROM),
    to: at(TO),
    timezone: "UTC",
    firstCheckAt:
      data.firstCheckAt === null ? null : at(data.firstCheckAt ?? FROM - DAY),
    lastCheckAt: data.firstCheckAt === null ? null : at(data.lastCheckAt ?? TO),
    isRecording: data.isRecording ?? data.firstCheckAt !== null,
    periods: periods,
    days: [0, 1, 2].map((day: number): JSONObject => {
      return {
        startsAt: at(FROM + day * DAY),
        checkCount: 288,
        checksWithoutFix: [288, 280, 200][day]!,
        checksWithWarning: 0,
        scorePercent: [100, 97.2, 69.4][day]!,
      };
    }),
    gaps: (data.gaps || []).map(
      (gap: { from: number; to: number }): JSONObject => {
        return { from: at(gap.from), to: at(gap.to) };
      },
    ),
    changes: data.changes || [],
  };
}

function parsed(data: JSONObject): InstallationHealthHistoryAnswer {
  return parseInstallationHealthHistoryAnswer(
    data,
  ) as InstallationHealthHistoryAnswer;
}

function asRead(text: string): string {
  return withoutIsolateMarks(text).replace(/\u00a0/g, " ");
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

async function renderPage(): Promise<void> {
  render(
    <MemoryRouter>
      <HealthHistory />
    </MemoryRouter>,
  );

  await flush();
}

const answer: (data: JSONObject) => void = (data: JSONObject): void => {
  apiGet.mockResolvedValue(new HTTPResponse<JSONObject>(200, data, {}));
};

beforeEach(() => {
  apiGet.mockReset();
});

afterEach(() => {
  cleanup();
});

describe("where the History page draws each thing", () => {
  test("a lane per kind: every probe's 'behind' shares one, as does each finding of the same title", () => {
    const layout: FindingsTimelineLayout = getFindingsTimelineLayout(
      parsed(
        historyOf([
          periodOf({
            findingKey: "global-probe-behind-1",
            kind: "global-probe-behind",
            title: "Global probes",
            openedAt: FROM + 2 * HOUR,
            closedAt: FROM + 3 * HOUR,
          }),
          periodOf({
            findingKey: "global-probe-behind-2",
            kind: "global-probe-behind",
            title: "Global probes",
            level: "warn",
            openedAt: FROM + 5 * HOUR,
            closedAt: FROM + 6 * HOUR,
          }),
          periodOf({
            findingKey: "migrations-pending",
            title: "Database migrations",
            level: "warn",
            openedAt: FROM + DAY,
            closedAt: FROM + DAY + HOUR,
          }),
          periodOf({
            findingKey: "migration-failed",
            title: "Database migrations",
            openedAt: FROM + DAY + HOUR,
            closedAt: FROM + DAY + 2 * HOUR,
          }),
        ]),
      ),
    );

    expect(
      layout.lanes.map((lane: { title: string; segments: Array<unknown> }) => {
        return [lane.title, lane.segments.length];
      }),
    ).toEqual([
      // Both needed fixing: the more recent first.
      ["Database migrations", 2],
      ["Global probes", 2],
    ]);
    // Oldest first along the lane, each at its own level.
    expect(
      layout.lanes[1]!.segments.map((segment: { level: string }) => {
        return segment.level;
      }),
    ).toEqual([InstallationHealthLevel.Fix, InstallationHealthLevel.Warn]);
  });

  test("what is there now comes first, then what needed fixing, then the most recent", () => {
    const layout: FindingsTimelineLayout = getFindingsTimelineLayout(
      parsed(
        historyOf([
          periodOf({
            findingKey: "queue-backlog",
            title: "Background jobs",
            openedAt: FROM + 50 * HOUR,
            closedAt: FROM + 51 * HOUR,
          }),
          periodOf({
            findingKey: "valkey-memory",
            title: "Valkey memory",
            level: "warn",
            openedAt: FROM + 52 * HOUR,
            closedAt: FROM + 53 * HOUR,
          }),
          periodOf({
            findingKey: "clickhouse-disk",
            title: "ClickHouse disk",
            level: "warn",
            openedAt: FROM + 2 * HOUR,
          }),
        ]),
      ),
    );

    expect(
      layout.lanes.map((lane: { title: string; isOpen: boolean }) => {
        return [lane.title, lane.isOpen];
      }),
    ).toEqual([
      ["ClickHouse disk", true],
      ["Background jobs", false],
      ["Valkey memory", false],
    ]);
  });

  test("a period is cut to the window; an open one runs to now, or to its last check once the Workers stopped", () => {
    const window: number = TO - FROM;
    const before: JSONObject = periodOf({
      findingKey: "queue-backlog",
      openedAt: FROM - DAY,
      closedAt: FROM + window / 4,
    });
    const open: JSONObject = periodOf({
      findingKey: "clickhouse-disk",
      title: "ClickHouse disk",
      openedAt: FROM + window / 2,
      lastSeenAt: FROM + (3 * window) / 4,
    });

    const recording: FindingsTimelineLayout = getFindingsTimelineLayout(
      parsed(historyOf([before, open])),
    );
    const stopped: FindingsTimelineLayout = getFindingsTimelineLayout(
      parsed(
        historyOf([before, open], {
          isRecording: false,
          lastCheckAt: FROM + (3 * window) / 4,
        }),
      ),
    );

    const spanOf: (
      layout: FindingsTimelineLayout,
      key: string,
    ) => [number, number] = (
      layout: FindingsTimelineLayout,
      key: string,
    ): [number, number] => {
      const segment: { startPercent: number; widthPercent: number } =
        layout.lanes.find((lane: { key: string }) => {
          return lane.key === key;
        })!.segments[0]!;

      return [
        Math.round(segment.startPercent),
        Math.round(segment.widthPercent),
      ];
    };

    expect(spanOf(recording, "queue-backlog")).toEqual([0, 25]);
    expect(spanOf(recording, "clickhouse-disk")).toEqual([50, 50]);
    expect(spanOf(stopped, "clickhouse-disk")).toEqual([50, 25]);
  });

  test("what nobody knows is drawn as such: before the first check, and where no check ran", () => {
    const layout: FindingsTimelineLayout = getFindingsTimelineLayout(
      parsed(
        historyOf([], {
          firstCheckAt: FROM + DAY,
          gaps: [{ from: FROM + 36 * HOUR, to: FROM + 42 * HOUR }],
        }),
      ),
    );

    expect(
      layout.quiet.map(
        (quiet: {
          reason: FindingsTimelineQuietReason;
          startPercent: number;
          widthPercent: number;
        }) => {
          return [
            quiet.reason,
            Math.round(quiet.startPercent),
            Math.round(quiet.widthPercent),
          ];
        },
      ),
    ).toEqual([
      [FindingsTimelineQuietReason.NotRecorded, 0, 40],
      [FindingsTimelineQuietReason.NotChecked, 60, 10],
    ]);
  });

  test("each day's score is as wide as its day, today's up to now", () => {
    const layout: FindingsTimelineLayout = getFindingsTimelineLayout(
      parsed(historyOf([])),
    );

    expect(
      layout.days.map((day: { startPercent: number; widthPercent: number }) => {
        return [Math.round(day.startPercent), Math.round(day.widthPercent)];
      }),
    ).toEqual([
      [0, 40],
      [40, 40],
      [80, 20],
    ]);
  });

  test("a day's colour: green when no check found anything to fix, red past a twentieth of the day, grey unchecked", () => {
    expect(getFindingsDayTone(100)).toBe(FindingsDayTone.Good);
    expect(getFindingsDayTone(99.9)).toBe(FindingsDayTone.Some);
    expect(getFindingsDayTone(95)).toBe(FindingsDayTone.Some);
    expect(getFindingsDayTone(94.9)).toBe(FindingsDayTone.Bad);
    expect(getFindingsDayTone(null)).toBe(FindingsDayTone.None);
  });
});

describe("where the History page marks what changed on the server (#12800)", () => {
  test("each change at its time; changes close together share a mark, drawn as the one that matters most", () => {
    const layout: FindingsTimelineLayout = getFindingsTimelineLayout(
      parsed(
        historyOf([], {
          changes: [
            changeOf({
              id: "settings",
              kind: "settings-changed",
              at: FROM + 50 * HOUR,
              fields: [{ name: "smtpHost", title: "SMTP Host" }],
            }),
            changeOf({
              id: "started",
              kind: "process-started",
              at: FROM + 26 * HOUR + 60 * 1000,
            }),
            changeOf({
              id: "upgraded",
              kind: "version-changed",
              at: FROM + 26 * HOUR,
              fromVersion: "18.1.0",
            }),
            // Before the window: for the list under a period, not the timeline.
            changeOf({
              id: "migrated",
              kind: "migrations-ran",
              at: FROM - HOUR,
              migrations: ["AddInstanceChangeEvent1809210010000"],
            }),
          ],
        }),
      ),
    );

    expect(
      layout.changes.map(
        (mark: FindingsTimelineChangeMark): [string, Array<string>] => {
          return [
            mark.kind,
            mark.changes.map((change: InstanceChange): string => {
              return change.id;
            }),
          ];
        },
      ),
    ).toEqual([
      ["version-changed", ["started", "upgraded"]],
      ["settings-changed", ["settings"]],
    ]);
    // The window is 60 hours long.
    expect(layout.changes[1]!.atPercent).toBeCloseTo((50 / 60) * 100, 5);
  });

  test("changes further apart than a mark is wide have a mark each", () => {
    const step: number = ((CHANGE_MARK_STEP_PERCENT / 100) * 60 * HOUR) / 2;
    const marks: Array<FindingsTimelineChangeMark> =
      getFindingsTimelineChangeMarks({
        changes: parsed(
          historyOf([], {
            changes: [
              changeOf({ id: "a", kind: "process-started", at: FROM + HOUR }),
              changeOf({
                id: "b",
                kind: "process-started",
                at: FROM + HOUR + step * 3,
              }),
            ],
          }),
        ).changes,
        from: FROM,
        to: TO,
      });

    expect(marks).toHaveLength(2);
  });
});

describe("the History page", () => {
  test("ends with downtime and lost telemetry, under what needed attention (#13558)", async () => {
    apiGet.mockImplementation((): Promise<unknown> => {
      return new Promise<unknown>((): void => {});
    });

    await renderPage();

    const downtime: HTMLElement = screen.getByTestId("receiving-history-card");

    expect(
      screen
        .getByTestId("findings-history-periods")
        .compareDocumentPosition(downtime) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(screen.getByTestId("page").lastElementChild).toBe(downtime);
  });

  test("asks the record for 30 days, in the reader's zone, and draws a skeleton meanwhile", async () => {
    apiGet.mockImplementation((): Promise<unknown> => {
      return new Promise<unknown>((): void => {});
    });

    await renderPage();

    expect(screen.getByTestId("page")).toHaveAttribute("data-title", "History");
    expect(screen.getByTestId("chart-skeleton")).toBeInTheDocument();

    const url: globalThis.URL = new globalThis.URL(
      String((apiGet.mock.calls[0]![0] as { url: URL }).url),
    );

    expect(url.pathname.endsWith(FINDINGS_HISTORY_API_ROUTE)).toBe(true);
    expect(url.searchParams.get("days")).toBe("30");
    expect(url.searchParams.get("timezone")).toBeTruthy();
  });

  test("draws a lane per kind, red for fix and amber for warn, each day's score, and its first and last day", async () => {
    answer(
      historyOf([
        periodOf({
          findingKey: "queue-backlog",
          openedAt: FROM + 26 * HOUR,
          closedAt: FROM + 26 * HOUR + 20 * 60 * 1000,
        }),
        periodOf({
          findingKey: "clickhouse-disk",
          title: "ClickHouse disk",
          level: "warn",
          openedAt: FROM + 40 * HOUR,
        }),
      ]),
    );

    await renderPage();

    const timeline: HTMLElement = screen.getByTestId("findings-timeline");
    const lanes: Array<HTMLElement> = within(timeline).getAllByTestId(
      "findings-timeline-lane",
    );

    expect(
      lanes.map((lane: HTMLElement): [string, string | null] => {
        return [
          asRead(lane.textContent || ""),
          lane.getAttribute("data-level"),
        ];
      }),
    ).toEqual([
      ["ClickHouse disk", "warn"],
      ["Background jobs", "fix"],
    ]);
    expect(
      within(lanes[1]!).getByTestId("findings-timeline-segment"),
    ).toHaveClass("bg-red-500");
    expect(
      within(lanes[0]!).getByTestId("findings-timeline-segment"),
    ).toHaveClass("bg-amber-400");

    // Time runs from the left in every language.
    for (const track of timeline.querySelectorAll(".relative")) {
      expect(track).toHaveAttribute("dir", "ltr");
    }

    const days: Array<HTMLElement> = within(timeline).getAllByTestId(
      "findings-timeline-day",
    );

    expect(
      days.map((day: HTMLElement): string | null => {
        return day.getAttribute("data-score");
      }),
    ).toEqual(["100", "97.2", "69.4"]);
    expect(days[0]).toHaveClass("bg-green-500");
    expect(days[1]).toHaveClass("bg-amber-400");
    expect(days[2]).toHaveClass("bg-red-500");
    expect(asRead(days[1]!.getAttribute("aria-label") || "")).toBe(
      `${writeReaderDay(new Date(FROM + DAY))}: 97.2% of 288 checks found nothing to fix.`,
    );

    const axis: HTMLElement = within(timeline).getByTestId(
      "findings-timeline-axis",
    );

    expect(axis).toHaveAttribute("dir", "ltr");
    expect(asRead(axis.textContent || "")).toBe(
      `${writeReaderDay(new Date(FROM))}${writeReaderDay(new Date(TO))}`,
    );
  });

  test("marks what changed on the server above the lanes, in words to hover and to a screen reader, and keys only the kinds it marks (#12800)", async () => {
    answer(
      historyOf(
        [
          periodOf({
            findingKey: "queue-backlog",
            openedAt: FROM + 26 * HOUR + 30 * 60 * 1000,
            closedAt: FROM + 27 * HOUR,
          }),
        ],
        {
          changes: [
            changeOf({
              id: "saved",
              kind: "settings-changed",
              at: FROM + 50 * HOUR,
              fields: [{ name: "smtpHost", title: "SMTP Host" }],
              actorName: "Ada Admin",
            }),
            changeOf({
              id: "upgraded",
              kind: "version-changed",
              at: FROM + 26 * HOUR,
              fromVersion: "18.1.0",
            }),
          ],
        },
      ),
    );

    await renderPage();

    const timeline: HTMLElement = screen.getByTestId("findings-timeline");
    const lane: HTMLElement = within(timeline).getByTestId(
      "findings-timeline-changes",
    );
    const marks: Array<HTMLElement> = within(lane).getAllByTestId(
      "findings-timeline-change",
    );

    expect(
      marks.map((mark: HTMLElement): Array<string | null> => {
        return [
          mark.getAttribute("data-kind"),
          mark.getAttribute("data-count"),
        ];
      }),
    ).toEqual([
      ["version-changed", "1"],
      ["settings-changed", "1"],
    ]);
    expect(marks[0]).toHaveClass("bg-indigo-600");
    expect(marks[1]).toHaveClass("bg-sky-500");
    expect(asRead(marks[0]!.getAttribute("aria-label") || "")).toBe(
      asRead(
        `${formatHistoryMoment(at(FROM + 26 * HOUR))}: Version changed from 18.1.0 to 18.2.0.`,
      ),
    );
    expect(asRead(marks[1]!.getAttribute("aria-label") || "")).toBe(
      asRead(
        `${formatHistoryMoment(at(FROM + 50 * HOUR))}: Ada Admin changed server settings: SMTP Host.`,
      ),
    );

    // Above the findings' lanes, its time from the left in every language.
    expect(
      lane.compareDocumentPosition(
        within(timeline).getByTestId("findings-timeline-lane"),
      ) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(lane.querySelector(".relative")).toHaveAttribute("dir", "ltr");

    const key: Array<string> = within(
      within(timeline).getByTestId("findings-timeline-legend"),
    )
      .getAllByRole("listitem")
      .map((item: HTMLElement): string => {
        return asRead(item.textContent || "");
      });

    expect(key).toContain("Version changed");
    expect(key).toContain("Settings changed");
    expect(key).not.toContain("Migrations ran");
    expect(key).not.toContain("Process started");
  });

  test("with nothing changed on the server, there is no lane for it and no key", async () => {
    answer(historyOf([]));

    await renderPage();

    expect(screen.queryByTestId("findings-timeline-changes")).toBeNull();
    expect(
      screen.getByTestId("findings-timeline-legend"),
    ).not.toHaveTextContent("Version changed");
  });

  test("a period that began within 2 hours after an upgrade or a migration run says so under it, newest first; a process that started does not (#12800)", async () => {
    const openedAt: number = FROM + 30 * HOUR;

    answer(
      historyOf(
        // Newest first, as the server answers them.
        [
          periodOf({
            findingKey: "clickhouse-disk",
            title: "ClickHouse disk",
            level: "warn",
            openedAt: FROM + 50 * HOUR,
          }),
          periodOf({
            findingKey: "queue-backlog",
            openedAt,
            closedAt: openedAt + HOUR,
          }),
        ],
        {
          changes: [
            changeOf({
              id: "started",
              kind: "process-started",
              at: openedAt - 10 * 60 * 1000,
              role: "worker",
              hostname: "worker-1",
            }),
            changeOf({
              id: "migrated",
              kind: "migrations-ran",
              at: openedAt - 20 * 60 * 1000,
              migrations: ["AddInstanceChangeEvent1809210010000"],
            }),
            changeOf({
              id: "upgraded",
              kind: "version-changed",
              at: openedAt - 30 * 60 * 1000,
              fromVersion: "18.1.0",
            }),
            // More than 2 hours before it began: not said.
            changeOf({
              id: "saved",
              kind: "settings-changed",
              at: openedAt - 3 * HOUR,
              fields: [{ name: "smtpHost", title: "SMTP Host" }],
            }),
          ],
        },
      ),
    );

    await renderPage();

    const rows: Array<HTMLElement> = screen.getAllByTestId(
      "findings-history-period",
    );

    // Newest first: ClickHouse disk began long after any change.
    expect(within(rows[0]!).queryByTestId("changed-shortly-before")).toBeNull();

    const changed: HTMLElement = within(rows[1]!).getByTestId(
      "changed-shortly-before",
    );

    expect(changed).toHaveTextContent("Changed shortly before");
    expect(
      within(changed)
        .getAllByTestId("changed-shortly-before-change")
        .map((item: HTMLElement): string => {
          return asRead(item.textContent || "");
        }),
    ).toEqual([
      asRead(
        `${formatHistoryMoment(at(openedAt - 20 * 60 * 1000))}: A schema migration ran: AddInstanceChangeEvent1809210010000.`,
      ),
      asRead(
        `${formatHistoryMoment(at(openedAt - 30 * 60 * 1000))}: Version changed from 18.1.0 to 18.2.0.`,
      ),
    ]);
  });

  test("lists each period newest first: when it began, when it cleared and how long it lasted", async () => {
    const openedAt: number = FROM + 26 * HOUR;
    const closedAt: number = openedAt + 20 * 60 * 1000;

    answer(
      historyOf([
        periodOf({
          findingKey: "clickhouse-disk",
          title: "ClickHouse disk",
          level: "warn",
          openedAt: FROM + 40 * HOUR,
        }),
        periodOf({ findingKey: "queue-backlog", openedAt, closedAt }),
      ]),
    );

    await renderPage();

    const rows: Array<HTMLElement> = screen.getAllByTestId(
      "findings-history-period",
    );

    expect(rows).toHaveLength(2);
    expect(rows[0]).toHaveTextContent("ClickHouse disk");
    expect(
      asRead(
        within(rows[1]!).getByTestId("history-period-when").textContent || "",
      ),
    ).toBe(
      asRead(
        `Needed fixing from ${formatHistoryMoment(at(openedAt))} to ${formatHistoryMoment(
          at(closedAt),
        )} (${formatHistoryDuration(20 * 60)}).`,
      ),
    );
    expect(
      asRead(
        within(rows[0]!).getByTestId("history-period-when").textContent || "",
      ),
    ).toContain("A warning since ");
  });

  test(`shows ${HISTORY_PERIODS_PAGE_SIZE} periods at first, and more on asking`, async () => {
    const periods: Array<JSONObject> = [];

    for (
      let index: number = 0;
      index < HISTORY_PERIODS_PAGE_SIZE + 3;
      index++
    ) {
      periods.push(
        periodOf({
          findingKey: `setup-step-${index}`,
          openedAt: TO - (index + 2) * HOUR,
          closedAt: TO - (index + 1) * HOUR,
        }),
      );
    }

    answer(historyOf(periods));

    await renderPage();

    expect(screen.getAllByTestId("findings-history-period")).toHaveLength(
      HISTORY_PERIODS_PAGE_SIZE,
    );

    const more: HTMLElement = screen.getByTestId("findings-history-show-more");

    expect(asRead(more.textContent || "")).toBe("Show 3 more");

    await act(async () => {
      more.click();
    });

    expect(screen.getAllByTestId("findings-history-period")).toHaveLength(
      HISTORY_PERIODS_PAGE_SIZE + 3,
    );
    expect(screen.queryByTestId("findings-history-show-more")).toBeNull();
  });

  test("before the first check, it says when checks arrive, once", async () => {
    answer(historyOf([], { firstCheckAt: null }));

    await renderPage();

    expect(screen.getByText(HISTORY_PAGE_COPY.noChecksTitle)).toBeVisible();
    expect(screen.queryByTestId("findings-timeline")).toBeNull();
    expect(screen.queryByText(HISTORY_PAGE_COPY.noPeriodsTitle)).toBeNull();
  });

  test("a month with nothing to fix says so, under its timeline", async () => {
    answer(historyOf([]));

    await renderPage();

    expect(screen.getByTestId("findings-timeline")).toBeVisible();
    expect(screen.getByText(HISTORY_PAGE_COPY.noPeriodsTitle)).toBeVisible();
  });

  test("a record the Workers stopped writing says since when", async () => {
    const lastCheckAt: number = TO - 3 * HOUR;

    answer(historyOf([], { isRecording: false, lastCheckAt }));

    await renderPage();

    expect(
      asRead(
        screen.getByTestId("findings-history-not-recorded").textContent || "",
      ),
    ).toBe(
      asRead(
        `No check has been recorded since ${formatHistoryMoment(
          at(lastCheckAt),
        )}. The Workers may have stopped.`,
      ),
    );
  });

  test("a read that fails says so, and Try again reads it again", async () => {
    const reference: string = "5d0c7b2e";

    apiGet.mockResolvedValueOnce(
      new HTTPErrorResponse(
        500,
        {
          message: getUnexplainedServerErrorMessage(reference),
          [ERROR_REFERENCE_FIELD]: reference,
        },
        {},
      ),
    );

    await renderPage();

    const history: HTMLElement = screen.getByTestId("findings-history");

    expect(within(history).getByTestId("error-what-failed")).toHaveTextContent(
      HISTORY_PAGE_COPY.loadFailed,
    );
    expect(within(history).getByTestId("error-reference")).toHaveTextContent(
      reference,
    );
    // The list under it says nothing more: it was said once, above.
    expect(
      screen.getByTestId("findings-history-periods"),
    ).toBeEmptyDOMElement();

    answer(historyOf([]));

    await act(async () => {
      within(history).getByTestId("refresh-button").click();
    });
    await flush();

    expect(screen.getByTestId("findings-timeline")).toBeVisible();
    expect(apiGet).toHaveBeenCalledTimes(2);
  });
});
