/**
 * @timezone UTC
 */
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import React from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import DayUptimeGraph, {
  DayReading,
  MONITORING_OFF_BAR_CLASS_NAME,
  MONITORING_OFF_BAR_COLOR,
  NO_DATA_BAR_CLASS_NAME,
  NO_DATA_BAR_COLOR,
  OUTSIDE_SERVICE_HOURS_BAR_CLASS_NAME,
  OUTSIDE_SERVICE_HOURS_BAR_COLOR,
  UptimeBarDaySummary,
} from "../../../../UI/Components/Graphs/DayUptimeGraph";
import UptimeBarDayModal from "../../../../UI/Components/MonitorGraphs/UptimeBarDayModal";
import { Green, Red } from "../../../../Types/BrandColors";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import UptimeBarTooltipIncident from "../../../../Types/Monitor/UptimeBarTooltipIncident";
import { UptimeDayBucket } from "../../../../Types/StatusPage/UptimeDailyAggregate";
import {
  RECOMMENDED_HISTORY_CHART_BAR_COLOR_RULES,
  HistoryChartBarColorRuleValues,
} from "../../../../Utils/StatusPage/HistoryChartBarColors";
import UptimeDailyAggregateUtil from "../../../../Utils/StatusPage/UptimeDailyAggregateUtil";

/*
 * Contract under test - a day with no service hours in it (issue #1599), on a
 * status page whose uptime is measured during them:
 *
 *   - It is closed: drawn plain and pale, never in the colour of a good day
 *     or a bad one, and never with the no-data hatch, for nothing is missing.
 *     Its name, tooltip and dialog say "outside service hours".
 *   - Its incidents are still counted and listed: service hours measure, they
 *     do not silence.
 *   - A day that was measured keeps its colour and uptime, whatever part of
 *     it counts. Before the first record a day has no data, and a day that
 *     monitoring was off for says so.
 *   - A page measured around the clock hands over no service hours, and draws
 *     what it always did.
 *
 * A UTC strip of ten days ending at a pinned "now", so bar indexes mean
 * days: bar 0 is Oct 17, a Saturday; bar 9 is today, Monday Oct 26.
 */

const NOW: Date = new Date("2026-10-26T07:30:00.000Z");
const START: Date = new Date("2026-10-17T07:30:00.000Z");
const HOUR: number = 3600;
const DAY: number = 24 * HOUR;

const SUNDAY: string = "2026-10-18";
const TUESDAY: string = "2026-10-20";

function barOn(date: string): HTMLElement {
  const index: number = Math.round(
    (new Date(`${date}T00:00:00.000Z`).getTime() -
      new Date("2026-10-17T00:00:00.000Z").getTime()) /
      (DAY * 1000),
  );

  return screen.getAllByTestId("uptime-bar")[index] as HTMLElement;
}

function reading(data: Partial<DayReading> & { date: string }): DayReading {
  const { date, ...rest } = data;

  return {
    dayStart: new Date(`${date}T00:00:00.000Z`),
    daySeconds: DAY,
    coveredSeconds: 0,
    statusDurations: [],
    ...rest,
  };
}

// Down for one of the eight hours an office is open.
const MEASURED_TUESDAY: DayReading = reading({
  date: TUESDAY,
  coveredSeconds: 8 * HOUR,
  serviceSeconds: 8 * HOUR,
  statusDurations: [
    {
      label: "Operational",
      seconds: 7 * HOUR,
      color: Green,
      isDowntime: false,
      priority: 1,
    },
    {
      label: "Offline",
      seconds: HOUR,
      color: Red,
      isDowntime: true,
      priority: 3,
    },
  ],
});

const CLOSED_SUNDAY: DayReading = reading({ date: SUNDAY, serviceSeconds: 0 });

const INCIDENT: UptimeBarTooltipIncident = {
  id: "15990000-0000-4000-8000-000000000001",
  title: "The till is offline",
  declaredAt: new Date(`${SUNDAY}T09:00:00.000Z`),
  incidentSeverity: { name: "Major", color: Red },
} as unknown as UptimeBarTooltipIncident;

type OnBarClick = (
  date: Date,
  incidents: Array<UptimeBarTooltipIncident>,
  summary: UptimeBarDaySummary,
) => void;

function renderStrip(
  props: Partial<React.ComponentProps<typeof DayUptimeGraph>>,
): ReturnType<typeof jest.fn<OnBarClick>> {
  const onBarClick: ReturnType<typeof jest.fn<OnBarClick>> =
    jest.fn<OnBarClick>();

  render(
    <DayUptimeGraph
      startDate={START}
      endDate={NOW}
      timezone="UTC"
      events={[]}
      defaultBarColor={Green}
      height={10}
      onBarClick={onBarClick}
      {...props}
    />,
  );

  return onBarClick;
}

async function hover(bar: HTMLElement): Promise<HTMLElement> {
  fireEvent.mouseEnter(bar);

  await act(async () => {
    jest.advanceTimersByTime(200);
  });

  return screen.getByRole("tooltip");
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(NOW);
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
});

describe("a day with no service hours in it", () => {
  test("is drawn closed: plain and pale, not as a day without data, a good one or a bad one", () => {
    renderStrip({
      dayReadings: [CLOSED_SUNDAY],
      // The rule that paints 0 % red leaves it alone too.
      barColorRules: RECOMMENDED_HISTORY_CHART_BAR_COLOR_RULES.map(
        (rule: HistoryChartBarColorRuleValues) => {
          return {
            uptimePercentGreaterThanOrEqualTo:
              rule.uptimePercentGreaterThanOrEqualTo,
            barColor: rule.barColor,
          };
        },
      ),
    });

    const bar: HTMLElement = barOn(SUNDAY);
    expect(bar).toHaveClass(OUTSIDE_SERVICE_HOURS_BAR_CLASS_NAME);
    expect(bar).toHaveStyle({
      backgroundColor: OUTSIDE_SERVICE_HOURS_BAR_COLOR.toString(),
    });
    expect(bar).toHaveAttribute("data-outside-service-hours", "true");
    expect(bar).not.toHaveClass(NO_DATA_BAR_CLASS_NAME);
    expect(bar).not.toHaveClass(MONITORING_OFF_BAR_CLASS_NAME);
  });

  test("its grey is no colour that means something else", () => {
    const closed: string =
      OUTSIDE_SERVICE_HOURS_BAR_COLOR.toString().toLowerCase();
    const taken: Array<string> = [
      NO_DATA_BAR_COLOR.toString(),
      MONITORING_OFF_BAR_COLOR.toString(),
      Green.toString(),
      Red.toString(),
      ...RECOMMENDED_HISTORY_CHART_BAR_COLOR_RULES.map(
        (rule: HistoryChartBarColorRuleValues): string => {
          return rule.barColor.toString();
        },
      ),
    ].map((color: string): string => {
      return color.toLowerCase();
    });

    expect(taken).not.toContain(closed);
  });

  test("its name and its tooltip say so, and name no uptime", async () => {
    renderStrip({ dayReadings: [CLOSED_SUNDAY] });

    expect(barOn(SUNDAY)).toHaveAttribute(
      "aria-label",
      "Oct 18, 2026: outside service hours",
    );

    const tooltip: HTMLElement = await hover(barOn(SUNDAY));
    expect(tooltip).toHaveTextContent("Outside service hours");
    expect(tooltip).not.toHaveTextContent("No monitoring data for this day");
    expect(tooltip).not.toHaveTextContent("Uptime");
    expect(tooltip).not.toHaveTextContent("%");
  });

  test("its incidents are counted, listed and handed on all the same", async () => {
    const onBarClick: ReturnType<typeof renderStrip> = renderStrip({
      dayReadings: [CLOSED_SUNDAY],
      incidents: [
        INCIDENT,
        { ...INCIDENT, id: "15990000-0000-4000-8000-000000000002" },
      ],
    });

    expect(barOn(SUNDAY)).toHaveAttribute(
      "aria-label",
      "Oct 18, 2026: outside service hours, 2 incidents",
    );
    expect(await hover(barOn(SUNDAY))).toHaveTextContent("The till is offline");

    fireEvent.click(barOn(SUNDAY));
    const [, incidents, summary] = onBarClick.mock.calls[0]!;
    expect(incidents).toHaveLength(2);
    expect(summary).toMatchObject({
      hasEvents: false,
      isOutsideServiceHours: true,
    });
  });

  test("today is one until the service opens", () => {
    renderStrip({
      dayReadings: [reading({ date: "2026-10-26", serviceSeconds: 0 })],
    });

    expect(barOn("2026-10-26")).toHaveAttribute(
      "aria-label",
      "Oct 26, 2026: outside service hours",
    );
  });
});

describe("every other day", () => {
  test("a day that was measured keeps the colour and the uptime of its service hours", () => {
    const onBarClick: ReturnType<typeof renderStrip> = renderStrip({
      dayReadings: [MEASURED_TUESDAY],
    });

    const bar: HTMLElement = barOn(TUESDAY);
    expect(bar).not.toHaveClass(OUTSIDE_SERVICE_HOURS_BAR_CLASS_NAME);
    expect(bar).toHaveAttribute("data-outside-service-hours", "false");
    expect(bar).toHaveStyle({ backgroundColor: Red.toString() });
    expect(bar.getAttribute("aria-label")).toBe("Oct 20, 2026: 87.5% uptime");

    fireEvent.click(bar);
    expect(onBarClick.mock.calls[0]![2]).toMatchObject({
      uptimePercent: 87.5,
      isOutsideServiceHours: false,
    });
  });

  test("a day before anything was recorded, or with nothing recorded in its service hours, has no data", () => {
    renderStrip({
      dayReadings: [
        reading({ date: "2026-10-19" }),
        reading({ date: "2026-10-21", serviceSeconds: 8 * HOUR }),
      ],
    });

    for (const date of ["2026-10-19", "2026-10-21"]) {
      expect(barOn(date)).toHaveClass(NO_DATA_BAR_CLASS_NAME);
      expect(barOn(date)).not.toHaveClass(OUTSIDE_SERVICE_HOURS_BAR_CLASS_NAME);
      expect(barOn(date).getAttribute("aria-label")).toMatch(/: no data$/);
    }
  });

  test("a day monitoring was off for in its service hours says that", () => {
    renderStrip({
      dayReadings: [
        reading({
          date: "2026-10-21",
          serviceSeconds: 8 * HOUR,
          monitoringOffSeconds: 8 * HOUR,
        }),
      ],
    });

    expect(barOn("2026-10-21")).toHaveClass(MONITORING_OFF_BAR_CLASS_NAME);
    expect(barOn("2026-10-21")).toHaveAttribute(
      "aria-label",
      "Oct 21, 2026: monitoring off",
    );
  });
});

describe("the day dialog says what the tooltip says", () => {
  test("of a closed day, with its incidents under it", () => {
    render(
      <UptimeBarDayModal
        date={new Date(`${SUNDAY}T12:00:00.000Z`)}
        timezone="UTC"
        incidents={[INCIDENT]}
        onClose={() => {}}
        uptimePercent={0}
        hasEvents={false}
        statusDurations={[]}
        isOutsideServiceHours={true}
      />,
    );

    expect(
      screen.getByTestId("uptime-day-outside-service-hours"),
    ).toHaveTextContent(/^Outside service hours$/);
    expect(screen.queryByTestId("uptime-day-no-data")).toBeNull();
    expect(screen.getByText("The till is offline")).toBeInTheDocument();
  });

  test("of a day monitoring was off for, that, also on a page with service hours", () => {
    render(
      <UptimeBarDayModal
        date={new Date(`${SUNDAY}T12:00:00.000Z`)}
        timezone="UTC"
        incidents={[]}
        onClose={() => {}}
        uptimePercent={0}
        hasEvents={false}
        statusDurations={[]}
        monitoringOffSeconds={DAY}
        isOutsideServiceHours={true}
      />,
    );

    expect(screen.getByTestId("uptime-day-monitoring-off")).toBeInTheDocument();
    expect(screen.queryByTestId("uptime-day-outside-service-hours")).toBeNull();
  });
});

describe("the service hours of a day, from the server to the bar", () => {
  const day: (serviceSeconds?: number) => UptimeDayBucket = (
    serviceSeconds?: number,
  ): UptimeDayBucket => {
    return {
      bucketStart: new Date(`${SUNDAY}T00:00:00.000Z`),
      bucketEnd: new Date("2026-10-19T00:00:00.000Z"),
      daySeconds: DAY,
      coveredSeconds: 0,
      statusDurations: [],
      serviceSeconds: serviceSeconds,
    };
  };

  test("none is kept apart from not told", () => {
    const days: Array<UptimeDayBucket> = [day(0), day(8 * HOUR), day()];
    const json: JSONArray = UptimeDailyAggregateUtil.bucketsToJSON(days);

    expect(json[2]).not.toHaveProperty("serviceSeconds");
    expect(
      UptimeDailyAggregateUtil.bucketsFromJSON(json).map(
        (read: UptimeDayBucket): number | undefined => {
          return read.serviceSeconds;
        },
      ),
    ).toEqual([0, 8 * HOUR, undefined]);
  });

  test("what is no number of seconds is not told", () => {
    const [closed] = UptimeDailyAggregateUtil.bucketsToJSON([day(0)]);
    const wrong: Array<unknown> = [-1, "0", null].map(
      (serviceSeconds: unknown): unknown => {
        return { ...(closed as JSONObject), serviceSeconds };
      },
    );

    for (const read of UptimeDailyAggregateUtil.bucketsFromJSON(wrong)) {
      expect(read).not.toHaveProperty("serviceSeconds");
    }
  });
});
