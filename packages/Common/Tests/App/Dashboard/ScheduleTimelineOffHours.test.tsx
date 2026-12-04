import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * THE SCHEDULE TIMELINE ON A THURSDAY EVENING, FOR A TEAM ON CALL ONLY IN
 * OFFICE HOURS (#12654).
 *
 * The page drew the customer's office-hours schedule with an amber "No one
 * on call now" and an amber gap over every evening and the weekend, and
 * counted it among the schedules "with coverage gaps". Set to cover only its
 * layers' active hours, it now says "Off hours" calmly, draws no gap outside
 * its hours, and is counted "in off hours" - while the same schedule left to
 * cover around the clock reads exactly as before.
 *
 * Driven through the real ScheduleTimeline page with only API.get stubbed,
 * as ScheduleTimeline.test.tsx does.
 */

const getMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<any>) => {
        return getMock(...args);
      },
      getFriendlyMessage: (): string => {
        return "Something went wrong";
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/TimezoneSelectButton",
  () => {
    return {
      __esModule: true,
      default: () => {
        return <span data-testid="timezone-picker" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/UserOverrides/UserOverrideFormModal",
  () => {
    return {
      __esModule: true,
      default: () => {
        return <div data-testid="mock-user-override-modal" />;
      },
    };
  },
);

import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import {
  ScheduleTimelineResponse,
  ScheduleTimelineScheduleJson,
  ScheduleTimelineShiftJson,
} from "../../../Types/OnCallDutyPolicy/ScheduleTimeline";
import ScheduleTimeline from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/ScheduleTimeline/ScheduleTimeline";

// Thursday 17 September 2026, 22:00 in Copenhagen: the office has gone home.
const NOW: Date = new Date("2026-09-17T20:00:00.000Z");
const WEEK_FROM: string = "2026-09-14T00:00:00.000Z";
const WEEK_TO: string = "2026-09-21T00:00:00.000Z";

const WEEKDAYS: Array<string> = [
  "2026-09-14",
  "2026-09-15",
  "2026-09-16",
  "2026-09-17",
  "2026-09-18",
];

// Monday to Friday, 08:00 to 16:00 in Copenhagen: 06:00 to 14:00 UTC.
const OFFICE_HOURS: Array<{ start: string; end: string }> = WEEKDAYS.map(
  (day: string) => {
    return { start: `${day}T06:00:00.000Z`, end: `${day}T14:00:00.000Z` };
  },
);

const OFFICE_SHIFTS: Array<ScheduleTimelineShiftJson> = OFFICE_HOURS.map(
  (hours: { start: string; end: string }, index: number) => {
    return {
      shiftKey: `office-${index}`,
      userId: index < 3 ? "u-alice" : "u-bob",
      userName: index < 3 ? "Alice Andersson" : "Bob Berg",
      start: hours.start,
      end: hours.end,
      layerId: "l-office",
      layerName: "Office",
      override: null,
    };
  },
);

// Set to cover only its layers' active hours.
const OFFICE: ScheduleTimelineScheduleJson = {
  scheduleId: "s-office",
  scheduleName: "Support office hours",
  scheduleTimezone: "Europe/Copenhagen",
  ownerTeamIds: [],
  isCurrentUserOnRoster: false,
  truncated: false,
  shifts: OFFICE_SHIFTS,
  onCallHours: OFFICE_HOURS,
};

// The same layers, left to cover around the clock.
const AROUND_THE_CLOCK: ScheduleTimelineScheduleJson = {
  ...OFFICE,
  scheduleId: "s-around",
  scheduleName: "Support around the clock",
  onCallHours: undefined,
};

function answer(): void {
  const body: ScheduleTimelineResponse = {
    from: WEEK_FROM,
    to: WEEK_TO,
    generatedAt: NOW.toISOString(),
    truncated: false,
    totalScheduleCount: 2,
    schedulesTruncated: false,
    schedules: [AROUND_THE_CLOCK, OFFICE],
    teams: [],
  };

  getMock.mockImplementation(async (options: { url: URL }) => {
    const parsed: globalThis.URL = new globalThis.URL(options.url.toString());

    return new HTTPResponse<JSONObject>(
      200,
      JSON.parse(
        JSON.stringify({
          ...body,
          from: parsed.searchParams.get("from") || body.from,
          to: parsed.searchParams.get("to") || body.to,
        }),
      ) as JSONObject,
      {},
    );
  });
}

function row(scheduleId: string): HTMLElement {
  const found: HTMLElement | undefined = screen
    .queryAllByTestId("timeline-schedule-row")
    .find((element: HTMLElement) => {
      return element.getAttribute("data-schedule-id") === scheduleId;
    });

  if (!found) {
    throw new Error(`No row for ${scheduleId}`);
  }

  return found;
}

async function renderTimeline(): Promise<void> {
  render(
    <MemoryRouter>
      <ScheduleTimeline />
    </MemoryRouter>,
  );

  await waitFor(() => {
    expect(screen.queryAllByTestId("timeline-schedule-row").length).toBe(2);
  });
}

beforeEach(() => {
  getMock.mockReset();
  window.localStorage.clear();

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
  jest
    .spyOn(OneUptimeDate, "getCurrentTimezone")
    .mockReturnValue(
      "UTC" as ReturnType<typeof OneUptimeDate.getCurrentTimezone>,
    );
  jest
    .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
    .mockReturnValue(false);

  answer();
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a schedule that covers only its layers' active hours, in its off hours", () => {
  test("REGRESSION (#12654): its row says Off hours, calmly - not No one on call now", async () => {
    await renderTimeline();

    const office: HTMLElement = row("s-office");

    expect(
      within(office).getByTestId("timeline-off-hours-now"),
    ).toHaveTextContent("Off hours");
    expect(
      within(office).queryByTestId("timeline-uncovered-now"),
    ).not.toBeInTheDocument();
  });

  test("REGRESSION (#12654): no evening or weekend of its week is drawn as a gap", async () => {
    await renderTimeline();

    expect(
      within(row("s-office")).queryAllByTestId("timeline-gap"),
    ).toHaveLength(0);
  });

  test("the same schedule around the clock reads as before: nobody on call now, and its nights are gaps", async () => {
    await renderTimeline();

    const around: HTMLElement = row("s-around");

    expect(
      within(around).getByTestId("timeline-uncovered-now"),
    ).toHaveTextContent("No one on call now");
    expect(
      within(around).queryAllByTestId("timeline-gap").length,
    ).toBeGreaterThan(0);
  });

  test("the summary counts it in off hours - not among those with nobody on call or with gaps", async () => {
    await renderTimeline();

    expect(
      screen.getByTestId("timeline-summary-off-hours-now"),
    ).toHaveTextContent("1 in off hours");
    expect(
      screen.getByTestId("timeline-summary-uncovered-now"),
    ).toHaveTextContent("1 with no one on call now");
    expect(screen.getByTestId("timeline-summary-gaps")).toHaveTextContent(
      "1 with coverage gaps this week",
    );
  });
});
