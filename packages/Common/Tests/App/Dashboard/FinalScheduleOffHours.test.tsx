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
 * THE FINAL SCHEDULE OF AN OFFICE-HOURS SCHEDULE (#12654).
 *
 * The customer's layers were on call Monday to Friday, 08:00 to 16:00. The
 * Final Schedule said, every evening and weekend, "No one is currently on
 * call in this schedule. Add a 24/7 fallback layer, or widen a layer's
 * active hours, to close this gap", "23% covered over the next 3 months",
 * and listed each evening as a coverage gap.
 *
 * A schedule that covers only its layers' active hours is read against
 * them: outside them it is calmly in its off hours - until when, and what a
 * page does meanwhile - and only a gap inside them is a gap, of a share of
 * those hours. A schedule around the clock reads exactly as before, and
 * where its gaps are outside its layers' active hours, the card says once
 * how to cover only those hours.
 *
 * FinalScheduleSummary is driven with coverage worked out by the one
 * function every surface reads (ScheduleShiftUtil.getCoverageState), at a
 * fixed moment. LayersPreview is driven for real, with only ModelAPI and
 * the calendar grid stubbed, at the moment the test runs.
 */

const getListMock: MockFunction = getJestMockFunction();
const calendarProps: Array<Record<string, unknown>> = [];

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return {
          toString: (): string => {
            return PROJECT_ID;
          },
        };
      },
    },
  };
});

jest.mock("../../../UI/Components/Calendar/Calendar", () => {
  return {
    __esModule: true,
    default: (props: any) => {
      calendarProps.push(props);
      return (
        <ul data-testid="calendar-events">
          {(props.events || []).map((event: any, index: number) => {
            return (
              <li key={index} data-testid="calendar-event">
                {event.title}
              </li>
            );
          })}
        </ul>
      );
    },
    DefaultCalendarView: {
      Month: "month",
      Week: "week",
      Day: "day",
      Agenda: "agenda",
    },
  };
});

import FinalScheduleSummary, {
  OFF_HOURS_NOW_SENTENCE,
  OFF_HOURS_NOW_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/FinalScheduleSummary";
import LayersPreview, {
  hasGapsOutsideActiveHours,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayersPreview";
import {
  SCHEDULE_ON_CALL_HOURS_SUGGESTION_TEST_ID,
  ScheduleOnCallHoursCopy,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/ScheduleOnCallHoursCopy";
import OnCallDutyPolicyScheduleLayer from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import User from "../../../Models/DatabaseModels/User";
import Dictionary from "../../../Types/Dictionary";
import OneUptimeDate from "../../../Types/Date";
import EventInterval from "../../../Types/Events/EventInterval";
import Recurring from "../../../Types/Events/Recurring";
import ObjectID from "../../../Types/ObjectID";
import { OnCallHoursWindow } from "../../../Types/OnCallDutyPolicy/ScheduleOnCallHours";
import ScheduleShiftUtil, {
  OnCallShift,
  ScheduleCoverageState,
  ScheduleCoverageStatus,
} from "../../../Types/OnCallDutyPolicy/ScheduleShiftUtil";
import { dailyRestriction } from "../../Types/OnCallDutyPolicy/CalendarFeedTestFixtures";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const SCHEDULE_ID: string = "22222222-2222-4222-8222-222222222222";
const LAYER_ID: string = "33333333-3333-4333-8333-333333333333";

const ALICE: string = "aaaaaaaa-1111-4111-8111-111111111111";
const BOB: string = "bbbbbbbb-2222-4222-8222-222222222222";

const PEOPLE: Record<string, { name: string; email: string }> = {
  [ALICE]: { name: "Alice Andersson", email: "alice@example.com" },
  [BOB]: { name: "Bob Rivera", email: "bob@example.com" },
};

beforeEach(() => {
  getListMock.mockReset();
  getListMock.mockImplementation(() => {
    return Promise.resolve({ data: [], count: 0, skip: 0, limit: 0 });
  });
  calendarProps.length = 0;
});

afterEach(() => {
  cleanup();
});

/*
 * Thursday 17 September 2026, 22:00 in Copenhagen: the office has gone
 * home. The week ahead: Monday to Friday, 08:00 to 16:00 (06:00 to 14:00
 * UTC), Alice on call through all of it.
 */
const THURSDAY_EVENING: Date = new Date("2026-09-17T20:00:00.000Z");
const A_WEEK_LATER: Date = new Date("2026-09-24T20:00:00.000Z");
const FRIDAY_MORNING: Date = new Date("2026-09-18T06:00:00.000Z");

const OFFICE_DAYS: Array<string> = [
  "2026-09-17",
  "2026-09-18",
  "2026-09-21",
  "2026-09-22",
  "2026-09-23",
  "2026-09-24",
  "2026-09-25",
];

function officeHours(day: string): OnCallHoursWindow {
  return {
    start: new Date(`${day}T06:00:00.000Z`),
    end: new Date(`${day}T14:00:00.000Z`),
  };
}

const ON_CALL_HOURS: Array<OnCallHoursWindow> = OFFICE_DAYS.map(officeHours);

function officeShifts(skipDay?: string): Array<OnCallShift> {
  return OFFICE_DAYS.filter((day: string): boolean => {
    return day !== skipDay && day > "2026-09-17" && day < "2026-09-25";
  }).map((day: string): OnCallShift => {
    const hours: OnCallHoursWindow = officeHours(day);

    return {
      userId: day < "2026-09-22" ? ALICE : BOB,
      start: hours.start,
      end: hours.end,
      coverageSeconds: 8 * 3600,
      override: null,
    } as OnCallShift;
  });
}

function coverageOf(data: {
  shifts: Array<OnCallShift>;
  againstOnCallHours: boolean;
}): ScheduleCoverageState {
  return ScheduleShiftUtil.getCoverageState({
    layerCount: 1,
    assignedUserCount: 2,
    shifts: data.shifts,
    now: THURSDAY_EVENING,
    windowEnd: A_WEEK_LATER,
    onCallHours: data.againstOnCallHours ? ON_CALL_HOURS : null,
  });
}

function renderSummary(data: {
  shifts: Array<OnCallShift>;
  coverage: ScheduleCoverageState;
  suggestion?: React.ReactElement | undefined;
}): void {
  render(
    <FinalScheduleSummary
      shifts={data.shifts}
      now={THURSDAY_EVENING}
      windowEnd={A_WEEK_LATER}
      timezone="Europe/Copenhagen"
      userById={PEOPLE}
      coverage={data.coverage}
      onCallHoursSuggestion={data.suggestion}
    />,
  );
}

function strip(): HTMLElement {
  return screen.getByTestId("final-schedule-coverage-strip");
}

describe("the Final Schedule of a schedule that covers only its layers' active hours", () => {
  test("REGRESSION (#12654): on a Thursday evening it is in its off hours - calm, with no gap and no remedy", () => {
    const shifts: Array<OnCallShift> = officeShifts();
    const coverage: ScheduleCoverageState = coverageOf({
      shifts,
      againstOnCallHours: true,
    });

    expect(coverage.status).toBe(ScheduleCoverageStatus.OffHours);

    renderSummary({ shifts, coverage });

    const card: HTMLElement = screen.getByTestId(OFF_HOURS_NOW_TEST_ID);

    expect(card).toHaveTextContent("On call right now");
    expect(card).toHaveTextContent("Off hours");
    expect(card).toHaveTextContent(OFF_HOURS_NOW_SENTENCE);
    // Gray, as a fact is: not the amber of a schedule with nobody on call.
    expect(card.className).toContain("bg-gray-50");
    expect(card.className).not.toContain("amber");

    expect(document.body).not.toHaveTextContent(
      "No one is currently on call in this schedule.",
    );
    expect(document.body).not.toHaveTextContent("Add a 24/7 fallback layer");
    expect(document.body).not.toHaveTextContent("Coverage gap:");
  });

  test("says when the on-call hours begin, and how long until then", () => {
    const shifts: Array<OnCallShift> = officeShifts();

    renderSummary({
      shifts,
      coverage: coverageOf({ shifts, againstOnCallHours: true }),
    });

    const card: HTMLElement = screen.getByTestId(OFF_HOURS_NOW_TEST_ID);

    // Friday 08:00 in Copenhagen.
    expect(card).toHaveTextContent("Until Fri, Sep 18, 8:00 AM");
    expect(within(card).getByTestId("off-hours-ends-in")).toHaveTextContent(
      /10 hours/,
    );
  });

  test("its strip says the on-call hours are fully covered, in green", () => {
    const shifts: Array<OnCallShift> = officeShifts();

    renderSummary({
      shifts,
      coverage: coverageOf({ shifts, againstOnCallHours: true }),
    });

    expect(strip()).toHaveTextContent("Fully covered in on-call hours");
    expect(strip().className).toContain("bg-green-50");
  });

  test("whoever is on call when the hours begin is up next", () => {
    const shifts: Array<OnCallShift> = officeShifts();

    renderSummary({
      shifts,
      coverage: coverageOf({ shifts, againstOnCallHours: true }),
    });

    expect(screen.getByText("Up next")).toBeInTheDocument();
    expect(document.body).toHaveTextContent("Alice Andersson");
  });

  test("a gap inside the hours is still a gap: its share of the on-call hours, in amber, and the gap itself", () => {
    // Nobody on Tuesday.
    const shifts: Array<OnCallShift> = officeShifts("2026-09-22");
    const coverage: ScheduleCoverageState = coverageOf({
      shifts,
      againstOnCallHours: true,
    });

    renderSummary({ shifts, coverage });

    // Five office days in the week, one of them uncovered: 80%.
    expect(strip()).toHaveTextContent(
      "80% of on-call hours covered over the next",
    );
    expect(strip().className).toContain("bg-amber-50");
    expect(document.body).toHaveTextContent("Coverage gap:");
    expect(coverage.gaps).toHaveLength(1);
    expect(coverage.gaps[0]!.start).toEqual(
      new Date("2026-09-22T06:00:00.000Z"),
    );
    expect(coverage.gaps[0]!.end).toEqual(new Date("2026-09-22T14:00:00.000Z"));

    // Now is still off hours: the gap is on Tuesday, not now.
    expect(screen.getByTestId(OFF_HOURS_NOW_TEST_ID)).toBeInTheDocument();
  });

  test("inside its hours with nobody on call it warns, exactly as before", () => {
    const shifts: Array<OnCallShift> = officeShifts("2026-09-18");
    const coverage: ScheduleCoverageState = ScheduleShiftUtil.getCoverageState({
      layerCount: 1,
      assignedUserCount: 2,
      shifts,
      now: new Date("2026-09-18T08:00:00.000Z"),
      windowEnd: new Date("2026-09-25T08:00:00.000Z"),
      onCallHours: ON_CALL_HOURS,
    });

    expect(coverage.status).toBe(ScheduleCoverageStatus.UncoveredNow);

    render(
      <FinalScheduleSummary
        shifts={shifts}
        now={new Date("2026-09-18T08:00:00.000Z")}
        windowEnd={new Date("2026-09-25T08:00:00.000Z")}
        timezone="Europe/Copenhagen"
        userById={PEOPLE}
        coverage={coverage}
      />,
    );

    expect(screen.queryByTestId(OFF_HOURS_NOW_TEST_ID)).toBeNull();
    expect(document.body).toHaveTextContent(
      "No one is currently on call in this schedule.",
    );
  });
});

describe("the same schedule, left to cover around the clock", () => {
  test("reads exactly as before: nobody on call now is a gap, and every evening is one", () => {
    const shifts: Array<OnCallShift> = officeShifts();
    const coverage: ScheduleCoverageState = coverageOf({
      shifts,
      againstOnCallHours: false,
    });

    expect(coverage.status).toBe(ScheduleCoverageStatus.UncoveredNow);

    renderSummary({ shifts, coverage });

    expect(screen.queryByTestId(OFF_HOURS_NOW_TEST_ID)).toBeNull();
    expect(document.body).toHaveTextContent(
      "No one is currently on call in this schedule.",
    );
    expect(strip()).toHaveTextContent("% covered over the next");
    expect(strip()).not.toHaveTextContent("on-call hours");
    expect(document.body).toHaveTextContent("Coverage gap:");
  });

  test("says how to cover only the layers' active hours, once, under its gaps", () => {
    const shifts: Array<OnCallShift> = officeShifts();

    renderSummary({
      shifts,
      coverage: coverageOf({ shifts, againstOnCallHours: false }),
      suggestion: <p data-testid="the-suggestion">Cover only those hours.</p>,
    });

    expect(screen.getAllByTestId("the-suggestion")).toHaveLength(1);
  });

  test("with no gaps there is nothing to suggest", () => {
    const shifts: Array<OnCallShift> = officeShifts();

    renderSummary({
      shifts,
      coverage: coverageOf({ shifts, againstOnCallHours: true }),
      suggestion: <p data-testid="the-suggestion">Cover only those hours.</p>,
    });

    expect(screen.queryByTestId("the-suggestion")).toBeNull();
  });
});

describe("hasGapsOutsideActiveHours", () => {
  test("REGRESSION (#12654): an office-hours schedule around the clock has gaps outside its layers' active hours", () => {
    const shifts: Array<OnCallShift> = officeShifts();

    expect(
      hasGapsOutsideActiveHours({
        coverage: coverageOf({ shifts, againstOnCallHours: false }),
        againstActiveHours: coverageOf({ shifts, againstOnCallHours: true }),
      }),
    ).toBe(true);
  });

  test("a schedule already read against them has nothing to suggest", () => {
    const shifts: Array<OnCallShift> = officeShifts("2026-09-22");
    const against: ScheduleCoverageState = coverageOf({
      shifts,
      againstOnCallHours: true,
    });

    expect(
      hasGapsOutsideActiveHours({
        coverage: against,
        againstActiveHours: against,
      }),
    ).toBe(false);
  });

  test("gaps all inside the active hours: covering only them would change nothing", () => {
    // Around the clock, layers active around the clock: the same gaps.
    const shifts: Array<OnCallShift> = officeShifts();
    const aroundTheClock: ScheduleCoverageState = coverageOf({
      shifts,
      againstOnCallHours: false,
    });

    expect(
      hasGapsOutsideActiveHours({
        coverage: aroundTheClock,
        againstActiveHours: aroundTheClock,
      }),
    ).toBe(false);
  });

  test("no gaps, no layers or nobody in them: nothing to suggest", () => {
    const shifts: Array<OnCallShift> = officeShifts();
    const against: ScheduleCoverageState = coverageOf({
      shifts,
      againstOnCallHours: true,
    });

    for (const coverage of [
      { ...coverageOf({ shifts, againstOnCallHours: false }), gaps: [] },
      {
        ...coverageOf({ shifts, againstOnCallHours: false }),
        status: ScheduleCoverageStatus.NoUsers,
      },
      {
        ...coverageOf({ shifts, againstOnCallHours: false }),
        status: ScheduleCoverageStatus.NoLayers,
      },
    ]) {
      expect(
        hasGapsOutsideActiveHours({
          coverage: coverage,
          againstActiveHours: against,
        }),
      ).toBe(false);
    }
  });
});

/*
 * LayersPreview for real, at the moment the test runs: one layer active an
 * hour a day, starting two or three hours from now (in UTC, which has no
 * changing clocks), with two people taking turns.
 */
describe("LayersPreview reads the schedule as it says it is meant to be covered", () => {
  function activeHourStartingSoon(): { start: string; end: string } {
    const hour: number = OneUptimeDate.getCurrentDate().getUTCHours();
    let startHour: number = (hour + 2) % 24;

    // An hour that would run past midnight starts at midnight instead.
    if (startHour === 23) {
      startHour = 0;
    }

    const pad: (value: number) => string = (value: number): string => {
      return String(value).padStart(2, "0");
    };

    return { start: `${pad(startHour)}:00`, end: `${pad(startHour + 1)}:00` };
  }

  function makeUser(id: string): User {
    const user: User = new User();
    user.id = new ObjectID(id);
    user.name = PEOPLE[id]!.name as any;
    user.email = PEOPLE[id]!.email as any;
    return user;
  }

  function makeLayer(): OnCallDutyPolicyScheduleLayer {
    const now: Date = OneUptimeDate.getCurrentDate();
    const hours: { start: string; end: string } = activeHourStartingSoon();
    const layer: OnCallDutyPolicyScheduleLayer =
      new OnCallDutyPolicyScheduleLayer();

    layer.id = new ObjectID(LAYER_ID);
    layer.projectId = new ObjectID(PROJECT_ID);
    layer.onCallDutyPolicyScheduleId = new ObjectID(SCHEDULE_ID);
    layer.order = 1;
    layer.name = "Office" as any;
    layer.startsAt = OneUptimeDate.addRemoveDays(now, -28);
    layer.handOffTime = OneUptimeDate.addRemoveDays(now, -28);
    layer.rotation = Recurring.fromJSON({
      _type: "Recurring",
      value: {
        intervalType: EventInterval.Week,
        intervalCount: { _type: "PositiveNumber", value: 1 },
      },
    } as any) as any;
    layer.restrictionTimes = dailyRestriction(
      hours.start,
      hours.end,
      "UTC",
    ) as any;

    return layer;
  }

  function makeLayerUsers(): Dictionary<
    Array<OnCallDutyPolicyScheduleLayerUser>
  > {
    return {
      [LAYER_ID]: [ALICE, BOB].map(
        (id: string, index: number): OnCallDutyPolicyScheduleLayerUser => {
          const layerUser: OnCallDutyPolicyScheduleLayerUser =
            new OnCallDutyPolicyScheduleLayerUser();
          layerUser.id = new ObjectID(
            `6666666${index}-6666-4666-8666-666666666666`,
          );
          layerUser.onCallDutyPolicyScheduleLayerId = new ObjectID(LAYER_ID);
          layerUser.onCallDutyPolicyScheduleId = new ObjectID(SCHEDULE_ID);
          layerUser.projectId = new ObjectID(PROJECT_ID);
          layerUser.order = index + 1;
          layerUser.userId = new ObjectID(id);
          layerUser.user = makeUser(id);
          return layerUser;
        },
      ),
    };
  }

  function renderPreview(data: {
    coversOnlyActiveHours?: boolean;
    withSuggestion?: boolean;
  }): void {
    render(
      <MemoryRouter>
        <LayersPreview
          layers={[makeLayer()]}
          allLayerUsers={makeLayerUsers()}
          timezone="UTC"
          onCallDutyPolicyScheduleId={new ObjectID(SCHEDULE_ID)}
          coversOnlyActiveHours={data.coversOnlyActiveHours}
          onCallHoursSuggestion={
            data.withSuggestion
              ? { scheduleId: new ObjectID(SCHEDULE_ID) }
              : undefined
          }
        />
      </MemoryRouter>,
    );
  }

  async function waitForPreview(): Promise<void> {
    await screen.findByText("On call right now", {}, { timeout: 10000 });
    await waitFor(
      () => {
        expect(screen.getAllByTestId("calendar-event").length).toBeGreaterThan(
          0,
        );
      },
      { timeout: 10000 },
    );
  }

  // The gaps the grid was last told to shade.
  function shadedGaps(): Array<unknown> {
    return (calendarProps[calendarProps.length - 1]?.["backgroundEvents"] ||
      []) as Array<unknown>;
  }

  test("REGRESSION (#12654): covering only its layers' active hours, it is calmly in its off hours, and the grid shades no gap", async () => {
    renderPreview({ coversOnlyActiveHours: true, withSuggestion: true });
    await waitForPreview();

    await waitFor(() => {
      expect(screen.getByTestId(OFF_HOURS_NOW_TEST_ID)).toBeInTheDocument();
    });
    expect(strip()).toHaveTextContent("Fully covered in on-call hours");
    expect(document.body).not.toHaveTextContent(
      "No one is currently on call in this schedule.",
    );
    expect(shadedGaps()).toHaveLength(0);
    expect(
      screen.queryByTestId(SCHEDULE_ON_CALL_HOURS_SUGGESTION_TEST_ID),
    ).toBeNull();
  });

  test("around the clock, nobody on call is a gap, the grid shades the gaps, and the card says how to cover only those hours", async () => {
    renderPreview({ coversOnlyActiveHours: false, withSuggestion: true });
    await waitForPreview();

    await waitFor(() => {
      expect(document.body).toHaveTextContent(
        "No one is currently on call in this schedule.",
      );
    });
    expect(screen.queryByTestId(OFF_HOURS_NOW_TEST_ID)).toBeNull();
    await waitFor(() => {
      expect(shadedGaps().length).toBeGreaterThan(0);
    });

    const suggestion: HTMLElement = screen.getByTestId(
      SCHEDULE_ON_CALL_HOURS_SUGGESTION_TEST_ID,
    );

    expect(
      within(suggestion).getByRole("link", {
        name: ScheduleOnCallHoursCopy.suggestionLink,
      }),
    ).toBeInTheDocument();
  });

  test("where there is no switch to send anybody to - a layer's own form - nothing is suggested", async () => {
    renderPreview({ coversOnlyActiveHours: false });
    await waitForPreview();

    await waitFor(() => {
      expect(document.body).toHaveTextContent(
        "No one is currently on call in this schedule.",
      );
    });
    expect(
      screen.queryByTestId(SCHEDULE_ON_CALL_HOURS_SUGGESTION_TEST_ID),
    ).toBeNull();
  });

  test("left out, a schedule covers around the clock, as every schedule did before", async () => {
    renderPreview({});
    await waitForPreview();

    await waitFor(() => {
      expect(document.body).toHaveTextContent(
        "No one is currently on call in this schedule.",
      );
    });
    expect(screen.queryByTestId(OFF_HOURS_NOW_TEST_ID)).toBeNull();
  });
});

// Friday 08:00 in Copenhagen is when the hours begin on a Thursday evening.
test("the fixture's hours begin on Friday morning", () => {
  expect(
    coverageOf({ shifts: officeShifts(), againstOnCallHours: true })
      .onCallHoursBeginAt,
  ).toEqual(FRIDAY_MORNING);
});
