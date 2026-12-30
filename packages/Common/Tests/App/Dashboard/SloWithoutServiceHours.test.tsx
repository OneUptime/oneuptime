/**
 * @timezone UTC
 */
import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import {
  RenderResult,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import wordsShown from "../../Helpers/WordsShown";

type DownloadFileMock = (...args: Array<unknown>) => unknown;

const mockDownloadFile: Mock<DownloadFileMock> = jest.fn<DownloadFileMock>();

jest.mock("../../../UI/Utils/DownloadFile", () => {
  return {
    __esModule: true,
    default: (...args: Array<unknown>): unknown => {
      return mockDownloadFile(...args);
    },
  };
});

import DashboardSloListComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardSloListComponent";
import { DashboardWidgetRoomProvider } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardWidgetRoom";
import SloKpiStrip from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloKpiStrip";
import SloMonthlyReportElement from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloMonthlyReport";
import { SLO_MONTHLY_REPORT_TOTAL_ROW_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloMonthlyReportTable";
import SloOverviewHero from "../../../../App/FeatureSet/Dashboard/src/Components/Slo/SloOverviewHero";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import SliType from "../../../Types/ServiceLevelObjective/SliType";
import SloMultiMonitorMode from "../../../Types/ServiceLevelObjective/SloMultiMonitorMode";
import SloStatus from "../../../Types/ServiceLevelObjective/SloStatus";
import SloWindowType from "../../../Types/ServiceLevelObjective/SloWindowType";
import TimeRange from "../../../Types/Time/TimeRange";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import {
  SloMonthlyFigures,
  SloMonthlyReport,
  SloMonthlyReportPeriod,
  SloMonthlyReportPeriodKind,
  buildSloMonthlyReport,
  getSloReportMonths,
  sloMonthlyReportToJSON,
} from "../../../Utils/Slo/SloMonthlyReport";
import { PROJECT_ID } from "./SideMenuHarness";

/*
 * AN SLO THAT NEVER HAD SERVICE HOURS (#1599) SHOWS NOT ONE WORD MORE.
 *
 * Service hours came to the overview, the monthly report, its file and the
 * widgets. Whoever does not want them must not notice: these are all the words
 * of those places as they were on the day before, and this test passed on that
 * day's sources too.
 */

const NOW: Date = new Date("2026-09-15T12:00:00.000Z");
const SLO_ID: ObjectID = new ObjectID("15990000-0000-4000-8000-0000000000a1");

const DAY: number = 86400;

/*
 * The columns of an SLO without service hours: not asked for, as by a page
 * that was opened before the upgrade, or read back empty.
 */
const NEVER_SET: Array<[string, JSONObject]> = [
  ["not read", {}],
  [
    "read back empty",
    {
      serviceHours: null,
      serviceHoursTimezone: null,
      serviceHoursHolidayCalendarId: null,
      serviceHoursHolidayCalendar: null,
    },
  ],
];

function buildSlo(columns: JSONObject): ServiceLevelObjective {
  return Object.assign(new ServiceLevelObjective(), {
    _id: SLO_ID.toString(),
    name: "Checkout availability",
    description: "Customers can pay for their basket.",
    isEnabled: true,
    isArchived: false,
    sliType: SliType.MonitorUptime,
    targetPercentage: 99.9,
    windowType: SloWindowType.Rolling,
    windowDays: 30,
    timezone: "UTC",
    multiMonitorMode: SloMultiMonitorMode.AnyDown,
    atRiskThresholdPercentage: 20,
    sloStatus: SloStatus.Healthy,
    currentSliPercentage: 99.95,
    errorBudgetRemainingPercentage: 62.5,
    errorBudgetRemainingSeconds: 1620,
    errorBudgetTotalSeconds: 2592,
    currentBurnRate: 0.5,
    lastEvaluatedAt: NOW,
    ...columns,
  });
}

function figures(total: number, bad: number): SloMonthlyFigures {
  return {
    total: total,
    bad: bad,
    sliPercentage: ((total - bad) / total) * 100,
  };
}

const LAST_3_MONTHS: SloMonthlyReportPeriod = {
  kind: SloMonthlyReportPeriodKind.LastMonths,
  months: 3,
};

// Two monitors, of which one was down for an hour in August.
const REPORT: SloMonthlyReport = buildSloMonthlyReport({
  sloId: SLO_ID,
  sloName: "Checkout availability",
  sliType: SliType.MonitorUptime,
  targetPercentage: 99.9,
  timezone: "UTC",
  period: LAST_3_MONTHS,
  months: getSloReportMonths({ period: LAST_3_MONTHS, now: NOW }),
  figures: [
    figures(31 * DAY, 0),
    figures(31 * DAY, 3600),
    figures(14.5 * DAY, 0),
  ],
  monitors: [
    {
      monitorId: "15990000-0000-4000-8000-0000000000b1",
      name: "Search",
      months: [
        figures(31 * DAY, 0),
        figures(31 * DAY, 0),
        figures(14.5 * DAY, 0),
      ],
    },
    {
      monitorId: "15990000-0000-4000-8000-0000000000b2",
      name: "Payments",
      months: [
        figures(31 * DAY, 0),
        figures(31 * DAY, 3600),
        figures(14.5 * DAY, 0),
      ],
    },
  ],
  now: NOW,
});

// The words of each place, a few to a line: "Target | 99.9%".
const OVERVIEW: Array<string> = [
  "SLO summary | Healthy | Within error budget | Customers can pay for their basket.",
  "Refresh | Evaluated | Sep 15, 2026, 12:00 UTC | a few seconds ago | Runs every 5 minutes",
  "SLO at a glance | Target | 99.9% | Compliance window | Rolling 30 days | Monitors | 3 monitors | Owners | No owners",
  "Error budget",
  "SLI | 99.95% | 0.05 pp above the 99.9% target",
  "Error budget left | 62.5% | Error budget remaining | 62.5% of the error budget remaining; at risk at 20% or less | At risk at 20% or less | 27m left of 43m 12s",
  "Burn rate | 0.5× | Over the last 1h · 1× spends the budget exactly over the window",
  "Budget runway | Sustainable | Outlasts the 30-day window, at the burn rate of the last 1h",
];

const MONTHLY_REPORT: Array<string> = [
  "Monthly Report | How this SLO did each calendar month against its target of 99.9%. Months run in UTC.",
  "Period | 3 months | 6 months | 9 months | 12 months | 2026 | 2025 | Download CSV",
  "SLI over the period so far | 99.945% | Target 99.9% | Months that met the target | 1 of 2 | Complete months with data | Lowest month",
  "August 2026 | 99.865%",
  "Month | Month | Resize the Month column | Drag to resize. Double-click to fit.",
  "SLI | SLI | About SLI | Resize the SLI column | Drag to resize. Double-click to fit.",
  "Downtime | Downtime | Resize the Downtime column | Drag to resize. Double-click to fit.",
  "Error Budget Used | Error Budget Used | About Error Budget Used | Resize the Error Budget Used column | Drag to resize. Double-click to fit.",
  "Result | Result | Resize the Result column | Drag to resize. Double-click to fit.",
  "July 2026 | 100% | 0s | 0% | Met",
  "August 2026 | 99.865% | 1h | 134.4% | Missed",
  "September 2026 | So far | 100% | 0s | 0% | On track",
  "Total | 99.945% | 1h | 45.3% | On track",
  "By Monitor | Each monitor's own SLI in every month, counting the same statuses as downtime. The monitor that cost the SLO most is first.",
  "Monitor | Monitor | Resize the Monitor column | Drag to resize. Double-click to fit.",
  "Jul 2026 | Jul 2026 | Resize the Jul 2026 column | Drag to resize. Double-click to fit.",
  "Aug 2026 | Aug 2026 | Resize the Aug 2026 column | Drag to resize. Double-click to fit.",
  "Sep 2026 | Sep 2026 | Resize the Sep 2026 column | Drag to resize. Double-click to fit.",
  "Total | Total | Resize the Total column | Drag to resize. Double-click to fit.",
  "Payments | Met | 100% | Missed | 99.865% | On track | 100% | On track | 99.945%",
  "Search | Met | 100% | Met | 100% | On track | 100% | On track | 100%",
];

const MONTHLY_REPORT_FILE: Array<string> = [
  "Month,Month to date,SLI (%),Target (%),Measured (seconds),Downtime (seconds),Error budget used (%),Result,Payments SLI (%),Search SLI (%)",
  "2026-07,No,100.0000,99.9000,2678400,0,0.00,Met,100.0000,100.0000",
  "2026-08,No,99.8656,99.9000,2678400,3600,134.41,Missed,99.8656,100.0000",
  "2026-09,Yes,100.0000,99.9000,1252800,0,0.00,On track,100.0000,100.0000",
  "Total,Yes,99.9455,99.9000,6609600,3600,45.29,On track,99.9455,100.0000",
];

const LIST: Array<string> = [
  "Service Level Objectives | 1 SLO | 1 | Healthy",
  "SLO | Sort: A to Z",
  "SLO | Resize the SLO column | Drag to resize. Double-click to fit.",
  "Status | Sort: Worst first",
  "Status | Resize the Status column | Drag to resize. Double-click to fit.",
  "SLI | Sort: Lowest first",
  "SLI | Resize the SLI column | Drag to resize. Double-click to fit.",
  "Error Budget | Sorted: Lowest first",
  "Error Budget | Resize the Error Budget column | Drag to resize. Double-click to fit.",
  "Burn Rate | Sort: Highest first",
  "Burn Rate | Resize the Burn Rate column | Drag to resize. Double-click to fit.",
  "Checkout availability | Healthy | 99.95% | target 99.9% | Error budget remaining for Checkout availability | 62.5% | 27 min remaining | 0.5×",
];

function allWords(lines: Array<string>): Array<string> {
  return lines.flatMap((line: string): Array<string> => {
    return line.split(" | ");
  });
}

async function openReport(columns: JSONObject): Promise<HTMLElement> {
  (
    jest.spyOn(API, "get") as unknown as SpyInstance<typeof API.get>
  ).mockResolvedValue(
    new HTTPResponse<JSONObject>(
      200,
      {
        ...(JSON.parse(
          JSON.stringify(sloMonthlyReportToJSON(REPORT)),
        ) as JSONObject),
        ...columns,
      },
      {},
    ) as never,
  );

  const { container }: RenderResult = render(
    <MemoryRouter>
      <SloMonthlyReportElement sloId={SLO_ID} />
    </MemoryRouter>,
  );

  await screen.findByTestId(SLO_MONTHLY_REPORT_TOTAL_ROW_TEST_ID);

  return container;
}

beforeEach(() => {
  // Only the date stands still: the page's own timers run.
  jest.useFakeTimers({
    now: NOW,
    doNotFake: [
      "hrtime",
      "nextTick",
      "performance",
      "queueMicrotask",
      "requestAnimationFrame",
      "cancelAnimationFrame",
      "requestIdleCallback",
      "cancelIdleCallback",
      "setImmediate",
      "clearImmediate",
      "setInterval",
      "clearInterval",
      "setTimeout",
      "clearTimeout",
    ],
  });
  jest
    .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
    .mockReturnValue(false);
  mockDownloadFile.mockReset();
  Object.defineProperty(window, "innerWidth", {
    configurable: true,
    writable: true,
    value: 1600,
  });
  window.history.replaceState({}, "", `/dashboard/${PROJECT_ID}/slos`);
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe.each(NEVER_SET)(
  "an SLO without service hours, %s",
  (_name: string, columns: JSONObject) => {
    test("the overview", () => {
      const { container }: RenderResult = render(
        <MemoryRouter>
          <SloOverviewHero
            sloId={SLO_ID}
            slo={buildSlo(columns)}
            monitorCount={3}
            owners={[]}
            isLoadingOwners={false}
            isRefreshing={false}
            refreshError=""
            onRefresh={() => {}}
          />
          <SloKpiStrip
            slo={buildSlo(columns)}
            lowestEnabledBurnRateThreshold={2}
            now={NOW}
          />
        </MemoryRouter>,
      );

      expect(wordsShown(container)).toEqual(allWords(OVERVIEW));
    });

    test("the monthly report", async () => {
      const page: HTMLElement = await openReport(columns);

      expect(wordsShown(page)).toEqual(allWords(MONTHLY_REPORT));
    });

    test("the file of the monthly report", async () => {
      await openReport(columns);
      fireEvent.click(screen.getByRole("button", { name: "Download CSV" }));

      const file: string = (
        mockDownloadFile.mock.calls[0]![0] as { content: string }
      ).content;
      expect(file.split("\r\n")).toEqual(MONTHLY_REPORT_FILE);
    });

    test("the list of SLOs on a dashboard", async () => {
      jest.spyOn(ModelAPI, "getList").mockResolvedValue({
        data: [buildSlo(columns)],
        count: 1,
        skip: 0,
        limit: 10,
      } as never);

      const { container }: RenderResult = render(
        <MemoryRouter>
          <DashboardWidgetRoomProvider widthInPx={1200} heightInPx={450}>
            <DashboardSloListComponentElement
              componentId={SLO_ID}
              isEditMode={false}
              isSelected={false}
              key="slo-list"
              onComponentUpdate={() => {}}
              totalCurrentDashboardWidthInPx={1200}
              dashboardCanvasTopInPx={0}
              dashboardCanvasLeftInPx={0}
              dashboardCanvasWidthInPx={1200}
              dashboardCanvasHeightInPx={800}
              dashboardComponentHeightInPx={450}
              dashboardComponentWidthInPx={1200}
              dashboardViewConfig={{
                _type: ObjectType.DashboardViewConfig,
                components: [],
                heightInDashboardUnits: 60,
              }}
              dashboardStartAndEndDate={{
                range: TimeRange.CUSTOM,
                startAndEndDate: new InBetween<Date>(
                  new Date("2026-08-10T00:00:00.000Z"),
                  NOW,
                ),
              }}
              metricTypes={[]}
              refreshTick={0}
              variables={undefined}
              component={{
                _type: ObjectType.DashboardComponent,
                componentId: SLO_ID,
                componentType: DashboardComponentType.SloList,
                topInDashboardUnits: 0,
                leftInDashboardUnits: 0,
                widthInDashboardUnits: 12,
                heightInDashboardUnits: 5,
                minWidthInDashboardUnits: 6,
                minHeightInDashboardUnits: 3,
                arguments: { title: "Service Level Objectives", maxRows: 10 },
              }}
            />
          </DashboardWidgetRoomProvider>
        </MemoryRouter>,
      );

      await screen.findByText("Checkout availability");

      expect(wordsShown(container)).toEqual(allWords(LIST));
    });
  },
);
