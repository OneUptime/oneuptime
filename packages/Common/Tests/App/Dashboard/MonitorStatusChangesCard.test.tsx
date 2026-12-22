/** @timezone UTC */

import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen, within } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import React from "react";
import { I18nextProvider } from "react-i18next";
import { MemoryRouter } from "react-router-dom";
import { MONITOR_OVERVIEW_STATUS_ROW_LIMIT } from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/Overview/MonitorOverviewSelect";
import MonitorStatusChangesCard from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/Overview/MonitorStatusChangesCard";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap, {
  RouteUtil,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import {
  failSection,
  forbidSection,
  getLoadingSection,
  OverviewSection,
  resolveSection,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/OverviewSection";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import MonitorStatusTimeline from "../../../Models/DatabaseModels/MonitorStatusTimeline";
import Route from "../../../Types/API/Route";
import Color from "../../../Types/Color";
import ObjectID from "../../../Types/ObjectID";
import {
  DASHBOARD_LANGUAGES,
  isWordedInDashboardLocale,
  placeholdersOf,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";

/*
 * The last few status changes, in the side column. The newest open row is
 * marked Currently Active, with a live duration; closed rows say how long
 * they lasted; and an older row that was never closed is capped at the start
 * of the row after it, never shown as still running.
 */

const MONITOR_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SUBJECT: string = MONITOR_ID.toString();
const NOW: Date = new Date("2026-09-21T12:00:00.000Z");

const hoursAgo: (hours: number) => Date = (hours: number): Date => {
  return new Date(NOW.getTime() - hours * 3600 * 1000);
};

const row: (data: {
  id: string;
  name: string;
  color: string;
  startsAt: Date;
  endsAt?: Date | undefined;
  isMonitoringOff?: boolean | undefined;
}) => MonitorStatusTimeline = (data: {
  id: string;
  name: string;
  color: string;
  startsAt: Date;
  endsAt?: Date | undefined;
  isMonitoringOff?: boolean | undefined;
}): MonitorStatusTimeline => {
  const status: MonitorStatus = new MonitorStatus();
  status.name = data.name;
  status.color = new Color(data.color);

  const timeline: MonitorStatusTimeline = new MonitorStatusTimeline();
  timeline._id = data.id;
  timeline.startsAt = data.startsAt;

  if (data.isMonitoringOff !== undefined) {
    timeline.isMonitoringOff = data.isMonitoringOff;
  }

  if (data.endsAt) {
    timeline.endsAt = data.endsAt;
  }

  timeline.monitorStatus = status;
  return timeline;
};

// Newest first, as the overview reads them.
const ROWS: Array<MonitorStatusTimeline> = [
  row({
    id: "aaaaaaaa-0000-4000-8000-000000000001",
    name: "Operational",
    color: "#10B981",
    startsAt: hoursAgo(2),
  }),
  row({
    id: "aaaaaaaa-0000-4000-8000-000000000002",
    name: "Offline",
    color: "#EF4444",
    startsAt: hoursAgo(5),
    endsAt: hoursAgo(2),
  }),
  // Never closed, but superseded: must read as 1 hour, not "ongoing".
  row({
    id: "aaaaaaaa-0000-4000-8000-000000000003",
    name: "Degraded",
    color: "#F59E0B",
    startsAt: hoursAgo(6),
  }),
];

const renderCard: (
  statusRows: OverviewSection<Array<MonitorStatusTimeline>>,
) => void = (
  statusRows: OverviewSection<Array<MonitorStatusTimeline>>,
): void => {
  render(
    <MemoryRouter>
      <MonitorStatusChangesCard
        monitorId={MONITOR_ID}
        statusRows={statusRows}
      />
    </MemoryRouter>,
  );
};

const loaded: (
  rows: Array<MonitorStatusTimeline>,
) => OverviewSection<Array<MonitorStatusTimeline>> = (
  rows: Array<MonitorStatusTimeline>,
): OverviewSection<Array<MonitorStatusTimeline>> => {
  return resolveSection<Array<MonitorStatusTimeline>>({
    value: rows,
    subjectId: SUBJECT,
  });
};

// The Dashboard's German, as a reader who chose it reads the card.
let german: i18n;

beforeAll(async () => {
  german = createInstance();

  await german.init({
    lng: "de",
    fallbackLng: "en",
    resources: {
      en: { translation: readDashboardLocale("en") },
      de: { translation: readDashboardLocale("de") },
    },
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(NOW);
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
});

describe("MonitorStatusChangesCard", () => {
  test("rows show a status dot, the name, and how long each lasted", () => {
    renderCard(loaded(ROWS));

    const rows: Array<HTMLElement> = screen.getAllByTestId(
      "monitor-status-change-row",
    );
    expect(rows).toHaveLength(3);

    expect(rows[0]).toHaveTextContent("Operational");
    expect(rows[0]).toHaveTextContent("Currently Active");
    expect(rows[0]).toHaveTextContent("for 2 hours · started 2 hours ago");

    expect(rows[1]).toHaveTextContent("Offline");
    expect(rows[1]).toHaveTextContent("for 3 hours · started 5 hours ago");

    // The orphan is capped at its successor's start.
    expect(rows[2]).toHaveTextContent("Degraded");
    expect(rows[2]).toHaveTextContent("for 1 hour · started 6 hours ago");
    expect(rows[2]).not.toHaveTextContent("Currently Active");

    const dot: HTMLElement = rows[1]!.querySelector(
      "[aria-hidden='true']",
    ) as HTMLElement;
    expect(dot.style.backgroundColor).toBe("rgb(239, 68, 68)");
    expect(dot.className).not.toMatch(/(^|\s)bg-/);

    expect(within(rows[0]!).getByText("Operational")).toHaveClass(
      "text-sm",
      "font-medium",
      "text-gray-900",
    );
    expect(rows[0]!.querySelector("time")).toHaveAttribute(
      "dateTime",
      hoursAgo(2).toISOString(),
    );
  });

  /*
   * The ongoing row used to say "ongoing, 2 hours" in the same small grey as
   * every other row. It now carries the Currently Active marker the full
   * status timeline uses, beside the status it belongs to.
   */
  test("marks the ongoing row, and only it, Currently Active", () => {
    renderCard(loaded(ROWS));

    const rows: Array<HTMLElement> = screen.getAllByTestId(
      "monitor-status-change-row",
    );

    expect(screen.getAllByTestId("currently-active-indicator")).toHaveLength(1);
    expect(
      within(rows[0]!).getByTestId("currently-active-indicator"),
    ).toHaveTextContent(/^Currently Active$/);
    expect(
      within(rows[1]!).queryByTestId("currently-active-indicator"),
    ).toBeNull();
    // Never closed, but superseded: not the current status.
    expect(
      within(rows[2]!).queryByTestId("currently-active-indicator"),
    ).toBeNull();

    expect(rows[0]).not.toHaveTextContent("ongoing");
  });

  test("the marker sits beside the status it belongs to, and pulses only where motion is welcome", () => {
    renderCard(loaded(ROWS));

    const row: HTMLElement = screen.getAllByTestId(
      "monitor-status-change-row",
    )[0]!;
    const indicator: HTMLElement = within(row).getByTestId(
      "currently-active-indicator",
    );

    expect(indicator.parentElement).toBe(
      within(row).getByText("Operational").parentElement,
    );
    // The header line wraps on a narrow column rather than overflowing it.
    expect(indicator.parentElement).toHaveClass("flex-wrap");
    expect(within(indicator).getByTestId("pill-dot-pulse")).toHaveClass(
      "motion-safe:animate-ping",
    );
  });

  /*
   * Turning monitoring off or on starts a row of the same status (issue
   * #6480). Without a mark the card read "Operational, Operational" with
   * nothing to tell the two apart.
   */
  test("a status held with monitoring off is marked Monitoring Off, beside its name", () => {
    renderCard(
      loaded([
        row({
          id: "bbbbbbbb-0000-4000-8000-000000000001",
          name: "Operational",
          color: "#10B981",
          startsAt: hoursAgo(2),
          isMonitoringOff: true,
        }),
        row({
          id: "bbbbbbbb-0000-4000-8000-000000000002",
          name: "Operational",
          color: "#10B981",
          startsAt: hoursAgo(5),
          endsAt: hoursAgo(2),
          isMonitoringOff: false,
        }),
      ]),
    );

    const rows: Array<HTMLElement> = screen.getAllByTestId(
      "monitor-status-change-row",
    );

    expect(screen.getAllByTestId("monitoring-off-indicator")).toHaveLength(1);

    const indicator: HTMLElement = within(rows[0]!).getByTestId(
      "monitoring-off-indicator",
    );
    expect(indicator).toHaveTextContent(/^Monitoring Off$/);
    // On the status's line, before Currently Active.
    expect(indicator.parentElement).toBe(
      within(rows[0]!).getByText("Operational").parentElement,
    );
    expect(
      indicator.compareDocumentPosition(
        within(rows[0]!).getByTestId("currently-active-indicator"),
      ) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    expect(
      within(rows[1]!).queryByTestId("monitoring-off-indicator"),
    ).toBeNull();
  });

  test("the ongoing row's duration keeps counting while the page is open", () => {
    renderCard(loaded(ROWS));

    const row: () => HTMLElement = (): HTMLElement => {
      return screen.getAllByTestId("monitor-status-change-row")[0]!;
    };

    expect(row()).toHaveTextContent("for 2 hours · started 2 hours ago");

    act(() => {
      jest.advanceTimersByTime(61 * 1000);
    });

    expect(row()).toHaveTextContent("for 2 hours, 1 minute");
  });

  test("the footer links to the full status timeline", () => {
    renderCard(loaded(ROWS));

    expect(
      screen.getByRole("link", { name: "Full status timeline" }),
    ).toHaveAttribute(
      "href",
      RouteUtil.populateRouteParams(
        RouteMap[PageMap.MONITOR_VIEW_STATUS_TIMELINE] as Route,
        { modelId: MONITOR_ID },
      ).toString(),
    );
  });

  test("no rows says no status has been recorded", () => {
    renderCard(loaded([]));

    expect(screen.getByText("No status recorded yet.")).toBeInTheDocument();
    expect(screen.queryAllByTestId("monitor-status-change-row")).toHaveLength(
      0,
    );
  });

  test("forbidden history says why, with no link to a page that would refuse too", () => {
    renderCard(
      forbidSection<Array<MonitorStatusTimeline>>({
        reason: "No access",
        subjectId: SUBJECT,
      }),
    );

    expect(
      screen.getByText(
        "Status history is hidden: you need permission to read the status timeline.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText("No status recorded yet.")).toBeNull();
    expect(
      screen.queryByRole("link", { name: "Full status timeline" }),
    ).toBeNull();
  });

  test("a failed read says what went wrong, not that nothing happened", () => {
    renderCard(
      failSection<Array<MonitorStatusTimeline>>({
        previous: getLoadingSection<Array<MonitorStatusTimeline>>(),
        message: "Server error.",
        subjectId: SUBJECT,
      }),
    );

    expect(
      screen.getByText("Couldn't load status history. Server error."),
    ).toBeInTheDocument();
    expect(screen.queryByText("No status recorded yet.")).toBeNull();
  });

  test("while loading it shows placeholders, not 'No status recorded yet.'", () => {
    renderCard(getLoadingSection<Array<MonitorStatusTimeline>>());

    expect(
      screen.getByRole("status", { name: "Loading status changes" }),
    ).toBeInTheDocument();
    expect(screen.queryByText("No status recorded yet.")).toBeNull();
  });

  test("uses the stacked header with no right element", () => {
    renderCard(loaded(ROWS));

    expect(
      screen.getByRole("heading", { name: "Recent status changes" }),
    ).toBeInTheDocument();
    expect(screen.getByTestId("card-header")).toHaveAttribute(
      "data-header-layout",
      "stacked",
    );
    expect(screen.queryByTestId("card-header-actions")).toBeNull();
    expect(screen.getByTestId("card-description")).toHaveTextContent(
      "The last five times this monitor changed status.",
    );
  });

  test("shows a flapping notice and link to grouping rules when status oscillates rapidly, while keeping at most five visible rows (#13248)", () => {
    const minutesAgo: (minutes: number) => Date = (minutes: number): Date => {
      return new Date(NOW.getTime() - minutes * 60 * 1000);
    };

    const flappingRows: Array<MonitorStatusTimeline> = [
      row({
        id: "bbbbbbbb-0000-4000-8000-000000000001",
        name: "Operational",
        color: "#10B981",
        startsAt: minutesAgo(2),
      }),
      row({
        id: "bbbbbbbb-0000-4000-8000-000000000002",
        name: "Offline",
        color: "#EF4444",
        startsAt: minutesAgo(5),
        endsAt: minutesAgo(2),
      }),
      row({
        id: "bbbbbbbb-0000-4000-8000-000000000003",
        name: "Operational",
        color: "#10B981",
        startsAt: minutesAgo(9),
        endsAt: minutesAgo(5),
      }),
      row({
        id: "bbbbbbbb-0000-4000-8000-000000000004",
        name: "Offline",
        color: "#EF4444",
        startsAt: minutesAgo(14),
        endsAt: minutesAgo(9),
      }),
      row({
        id: "bbbbbbbb-0000-4000-8000-000000000005",
        name: "Operational",
        color: "#10B981",
        startsAt: minutesAgo(18),
        endsAt: minutesAgo(14),
      }),
      row({
        id: "bbbbbbbb-0000-4000-8000-000000000006",
        name: "Offline",
        color: "#EF4444",
        startsAt: minutesAgo(22),
        endsAt: minutesAgo(18),
      }),
      row({
        id: "bbbbbbbb-0000-4000-8000-000000000007",
        name: "Operational",
        color: "#10B981",
        startsAt: hoursAgo(2),
        endsAt: minutesAgo(22),
      }),
    ];

    renderCard(loaded(flappingRows));

    const notice: HTMLElement = screen.getByTestId("monitor-flapping-notice");
    expect(notice).toHaveTextContent("Flapping");
    expect(notice).toHaveTextContent("6 status changes in the last 30 minutes");

    const link: HTMLElement = within(notice).getByRole("link", {
      name: "Configure flapping protection",
    });
    expect(link).toHaveAttribute(
      "href",
      RouteUtil.populateRouteParams(
        RouteMap[PageMap.ALERTS_SETTINGS_GROUPING_RULES] as Route,
      ).toString(),
    );

    // Still caps the displayed timeline list at 5 rows
    expect(screen.getAllByTestId("monitor-status-change-row")).toHaveLength(5);
  });

  test("does not show a flapping notice when status history is stable", () => {
    renderCard(loaded(ROWS));
    expect(screen.queryByTestId("monitor-flapping-notice")).toBeNull();
  });

  /*
   * The overview reads the newest MONITOR_OVERVIEW_STATUS_ROW_LIMIT (20)
   * rows, and counting n changes takes n + 1 rows: a monitor that changed
   * status 50 times in 30 minutes was said to have changed 19 times
   * (#13529). The notice says what it can tell instead.
   */
  describe("a monitor flapping faster than the rows read can count (#13529)", () => {
    const OR_MORE: string =
      "{{count}} or more status changes in the last {{minutes}} minutes";

    const minutesAgo: (minutes: number) => Date = (minutes: number): Date => {
      return new Date(NOW.getTime() - minutes * 60 * 1000);
    };

    // `count` rows, newest first: Offline and back every `everyMinutes`.
    const flappingRows: (data: {
      count: number;
      everyMinutes: number;
    }) => Array<MonitorStatusTimeline> = (data: {
      count: number;
      everyMinutes: number;
    }): Array<MonitorStatusTimeline> => {
      const rows: Array<MonitorStatusTimeline> = [];

      for (let index: number = 0; index < data.count; index++) {
        const isOffline: boolean = index % 2 === 0;

        rows.push(
          row({
            id: `cccccccc-0000-4000-8000-${(index + 1).toString().padStart(12, "0")}`,
            name: isOffline ? "Offline" : "Operational",
            color: isOffline ? "#EF4444" : "#10B981",
            startsAt: minutesAgo(1 + index * data.everyMinutes),
            ...(index > 0
              ? { endsAt: minutesAgo(1 + (index - 1) * data.everyMinutes) }
              : {}),
          }),
        );
      }

      return rows;
    };

    test("rows that fill the read from inside the window say how many changes they saw at least: 19 or more, never 19", () => {
      // The newest 20 of a status that changed every minute for an hour.
      renderCard(
        loaded(
          flappingRows({
            count: MONITOR_OVERVIEW_STATUS_ROW_LIMIT,
            everyMinutes: 1,
          }),
        ),
      );

      const notice: HTMLElement = screen.getByTestId("monitor-flapping-notice");
      expect(notice).toHaveTextContent(
        `${MONITOR_OVERVIEW_STATUS_ROW_LIMIT - 1} or more status changes in the last 30 minutes`,
      );
      expect(notice).not.toHaveTextContent(
        `${MONITOR_OVERVIEW_STATUS_ROW_LIMIT - 1} status changes`,
      );
      expect(
        within(notice).getByRole("link", {
          name: "Configure flapping protection",
        }),
      ).toBeInTheDocument();
      expect(screen.getAllByTestId("monitor-status-change-row")).toHaveLength(
        5,
      );
    });

    test("rows that fill the read and reach back past the window count its changes exactly", () => {
      // Every 2 minutes: the status 31 minutes ago was read.
      renderCard(
        loaded(
          flappingRows({
            count: MONITOR_OVERVIEW_STATUS_ROW_LIMIT,
            everyMinutes: 2,
          }),
        ),
      );

      const notice: HTMLElement = screen.getByTestId("monitor-flapping-notice");
      expect(notice).toHaveTextContent(
        "15 status changes in the last 30 minutes",
      );
      expect(notice).not.toHaveTextContent("or more");
    });

    test("fewer rows than the read asks for are the whole history: the count is exact", () => {
      renderCard(
        loaded(
          flappingRows({
            count: MONITOR_OVERVIEW_STATUS_ROW_LIMIT - 1,
            everyMinutes: 1,
          }),
        ),
      );

      const notice: HTMLElement = screen.getByTestId("monitor-flapping-notice");
      expect(notice).toHaveTextContent(
        `${MONITOR_OVERVIEW_STATUS_ROW_LIMIT - 2} status changes in the last 30 minutes`,
      );
      expect(notice).not.toHaveTextContent("or more");
    });

    test('"or more" is worded in every language the Dashboard ships, and reads so in German', () => {
      for (const language of DASHBOARD_LANGUAGES) {
        const wording: string = readDashboardLocale(language)[OR_MORE] || "";

        expect({
          language,
          worded: isWordedInDashboardLocale(OR_MORE, language),
          placeholders: placeholdersOf(wording),
        }).toEqual({
          language,
          worded: true,
          placeholders: ["{{count}}", "{{minutes}}"],
        });
      }

      render(
        <I18nextProvider i18n={german}>
          <MemoryRouter>
            <MonitorStatusChangesCard
              monitorId={MONITOR_ID}
              statusRows={loaded(
                flappingRows({
                  count: MONITOR_OVERVIEW_STATUS_ROW_LIMIT,
                  everyMinutes: 1,
                }),
              )}
            />
          </MemoryRouter>
        </I18nextProvider>,
      );

      expect(screen.getByTestId("monitor-flapping-notice")).toHaveTextContent(
        `${MONITOR_OVERVIEW_STATUS_ROW_LIMIT - 1} oder mehr Statusänderungen in den letzten 30 Minuten`,
      );
    });
  });
});
