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
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import fs from "fs";
import i18next from "i18next";
import path from "path";
import React, { ReactElement, useState } from "react";
import { initReactI18next } from "react-i18next";
import type { Mock } from "jest-mock";
import OneUptimeDate from "../../../Types/Date";
import DayOfWeek from "../../../Types/Day/DayOfWeek";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import { JSONObject } from "../../../Types/JSON";
import { CheckOn, FilterType } from "../../../Types/Monitor/CriteriaFilter";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import ObjectID from "../../../Types/ObjectID";
import OnCallRuleWhenToPage from "../../../Types/OnCallDutyPolicy/OnCallRuleWhenToPage";
import RestrictionTimes, {
  RestrictionType,
  WeeklyResctriction,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import WeeklyWindowDays from "../../../Types/OnCallDutyPolicy/WeeklyWindowDays";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import WorkingHoursPicker, {
  WORKING_HOURS_PICKER_TEST_ID,
  WORKING_HOURS_WINDOW_TO_CHECK_NOTE,
  WORKING_HOURS_WINDOW_TO_CHECK_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallRule/WorkingHoursPicker";
import {
  OnCallRuleNameCell,
  WORKING_HOURS_TO_CHECK_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallRule/WorkingHoursSummary";
import { hasWorkingHoursToCheck } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallRule/WorkingHoursText";
import { LAYER_WINDOW_TO_CHECK_NOTE } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/RestrictionTimesFieldElement";
import MonitorCriteriaInstanceView, {
  ACTIVE_HOURS_TO_CHECK_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorSteps/MonitorCriteriaInstance";
import moment from "moment-timezone";

/*
 * THE FORMS SHOW THE DAYS A WINDOW IS ON, AND SAY SO OF ONE TO CHECK (#11522).
 *
 * An on-call rule's working hours and a monitor criteria's active hours are
 * edited in one picker (WorkingHoursPicker) and listed in a few words. A
 * window is on the days it names - every write holds it to them - so:
 *
 *   - hours written through the API or Terraform, on their days, show the
 *     days they name, in the simple picker and in the fallback editor;
 *   - a window the upgrade left as it pages - saved as Monday, its times on
 *     a Sunday in the rule's zone - shows the day it is on, with a note that
 *     names the days it was saved as, the zone, and what to do, in the
 *     reader's language; picking days saves every window on its days, and
 *     the note goes;
 *   - the fallback editor says the same in the working hours' words, not a
 *     layer's;
 *   - the rules table marks a rule that waits for such hours, and the
 *     monitor's criteria list marks such active hours.
 */

const DASHBOARD_SRC: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src",
);

const readLocale: (language: string) => Record<string, unknown> = (
  language: string,
): Record<string, unknown> => {
  return JSON.parse(
    fs.readFileSync(
      path.join(DASHBOARD_SRC, "Locales", `${language}.json`),
      "utf8",
    ),
  ) as Record<string, unknown>;
};

const NEW_YORK: string = "America/New_York";
const WARSAW: string = "Europe/Warsaw";

function dateTime(iso: string): JSONObject {
  return { _type: "DateTime", value: iso };
}

function at(local: string, zone: string): Date {
  return moment.tz(local, zone).toDate();
}

function weeklyJSON(windows: Array<JSONObject>): JSONObject {
  return {
    _type: "RestrictionTimes",
    value: {
      restrictionType: "Weekly",
      dayRestrictionTimes: null,
      weeklyRestrictionTimes: windows,
    },
  };
}

// Monday to Friday, 09:00 to 17:00 in New York, as Terraform writes them.
function terraformWeek(): JSONObject {
  return weeklyJSON(
    ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday"].map(
      (day: string, index: number): JSONObject => {
        const date: string = `2026-01-${String(12 + index).padStart(2, "0")}`;
        return {
          startDay: day,
          endDay: day,
          startTime: dateTime(`${date}T09:00:00-05:00`),
          endTime: dateTime(`${date}T17:00:00-05:00`),
        };
      },
    ),
  );
}

// Left as it pages: Monday 01:00 to 09:00 in Warsaw, Sunday 19:00 to Monday 03:00 in New York.
const TO_CHECK: JSONObject = weeklyJSON([
  {
    startDay: "Monday",
    endDay: "Monday",
    startTime: dateTime(at("2026-01-12 01:00", WARSAW).toISOString()),
    endTime: dateTime(at("2026-01-12 09:00", WARSAW).toISOString()),
  },
]);

const NOTE_IN_ENGLISH: string =
  "Saved as Monday to Monday, but on the days shown, which its times fall on in America/New_York. Pick the days you mean, then save.";

type OnChange = Mock<(value: RestrictionTimes) => void>;

function lastHours(onChange: OnChange): RestrictionTimes | undefined {
  const calls: Array<[value: RestrictionTimes]> = onChange.mock.calls;
  return calls[calls.length - 1]?.[0];
}

function day(index: number): HTMLElement {
  return screen.getByTestId(`${WORKING_HOURS_PICKER_TEST_ID}-day-${index}`);
}

function pressedDays(): Array<number> {
  return [0, 1, 2, 3, 4, 5, 6].filter((index: number): boolean => {
    return day(index).getAttribute("aria-pressed") === "true";
  });
}

function notes(): Array<string> {
  return screen
    .queryAllByTestId(WORKING_HOURS_WINDOW_TO_CHECK_TEST_ID)
    .map((note: HTMLElement): string => {
      return withoutIsolateMarks(note.textContent || "");
    });
}

// The picker as a form holds it: the value it hands back is shown again.
function Held(props: {
  initial: RestrictionTimes | JSONObject;
  onChange: (value: RestrictionTimes) => void;
}): ReactElement {
  const [value, setValue] = useState<RestrictionTimes | JSONObject>(
    props.initial,
  );

  return (
    <WorkingHoursPicker
      value={value}
      timezone={NEW_YORK}
      onChange={(next: RestrictionTimes) => {
        setValue(next);
        props.onChange(next);
      }}
    />
  );
}

let clock: { mockRestore: () => void } | null = null;

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: { translation: readLocale("en") },
      de: { translation: readLocale("de") },
    },
    interpolation: { escapeValue: false },
  });
});

beforeEach(async () => {
  clock = jest
    .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
    .mockReturnValue(false);
  await act(async () => {
    await i18next.changeLanguage("en");
  });
});

afterEach(() => {
  clock?.mockRestore();
  cleanup();
});

describe("the working hours picker shows the days a window names", () => {
  test("hours Terraform wrote on their days show those days, and no note", () => {
    render(<Held initial={terraformWeek()} onChange={jest.fn()} />);

    expect(pressedDays()).toEqual([0, 1, 2, 3, 4]);
    expect(screen.getByLabelText("Start Time")).toHaveValue("09:00");
    expect(screen.getByLabelText("End Time")).toHaveValue("17:00");
    expect(notes()).toEqual([]);
  });

  test("a window to check shows the day it is on, and a note that names the days it was saved as and the zone", () => {
    render(<Held initial={TO_CHECK} onChange={jest.fn()} />);

    // On from Sunday 19:00 to Monday 03:00 in New York.
    expect(pressedDays()).toEqual([6]);
    expect(screen.getByLabelText("Start Time")).toHaveValue("19:00");
    expect(screen.getByLabelText("End Time")).toHaveValue("03:00");
    expect(notes()).toEqual([NOTE_IN_ENGLISH]);
  });

  test("the note is in the reader's language", async () => {
    await act(async () => {
      await i18next.changeLanguage("de");
    });

    render(<Held initial={TO_CHECK} onChange={jest.fn()} />);

    expect(notes()).toHaveLength(1);
    expect(notes()[0]).toContain("America/New_York");
    expect(notes()[0]).toContain("Montag");
    expect(notes()[0]).not.toBe(NOTE_IN_ENGLISH);
  });

  test("picking the days meant saves every window on them, and the note goes", () => {
    const onChange: OnChange = jest.fn<(value: RestrictionTimes) => void>();
    render(<Held initial={TO_CHECK} onChange={onChange} />);

    fireEvent.click(day(0));

    const saved: RestrictionTimes = lastHours(onChange)!;

    expect(
      saved.weeklyRestrictionTimes.every(
        (window: WeeklyResctriction): boolean => {
          return (
            WeeklyWindowDays.readTimeOnClock(window.startTime, NEW_YORK)
              ?.day === window.startDay &&
            WeeklyWindowDays.readTimeOnClock(window.endTime, NEW_YORK)?.day ===
              window.endDay
          );
        },
      ),
    ).toBe(true);
    expect(pressedDays()).toEqual([0, 6]);
    expect(notes()).toEqual([]);
  });

  test("hours the simple picker cannot show open in the fallback editor, which marks the window to check in the working hours' words", () => {
    const hours: JSONObject = weeklyJSON([
      (
        (TO_CHECK["value"] as JSONObject)[
          "weeklyRestrictionTimes"
        ] as Array<JSONObject>
      )[0]!,
      {
        startDay: "Wednesday",
        endDay: "Wednesday",
        startTime: dateTime(at("2026-01-14 10:00", NEW_YORK).toISOString()),
        endTime: dateTime(at("2026-01-14 12:00", NEW_YORK).toISOString()),
      },
    ]);

    render(<Held initial={hours} onChange={jest.fn()} />);

    expect(
      screen.queryByTestId(WORKING_HOURS_PICKER_TEST_ID),
    ).not.toBeInTheDocument();

    const marked: Array<string> = screen
      .getAllByTestId("restriction-window-to-check")
      .map((note: HTMLElement): string => {
        return withoutIsolateMarks(note.textContent || "");
      });

    expect(marked).toEqual([NOTE_IN_ENGLISH]);
    expect(WORKING_HOURS_WINDOW_TO_CHECK_NOTE).not.toBe(
      LAYER_WINDOW_TO_CHECK_NOTE,
    );
  });
});

describe("the rules table marks a rule that waits for working hours to check", () => {
  function renderRule(rule: {
    whenToPage: OnCallRuleWhenToPage;
    workingHours: JSONObject;
  }): void {
    render(
      <OnCallRuleNameCell
        name="Low alerts after hours"
        rule={{ ...rule, workingHoursTimezone: NEW_YORK }}
      />,
    );
  }

  test("a working-hours rule with a window to check is marked under its name", () => {
    renderRule({
      whenToPage: OnCallRuleWhenToPage.WorkingHours,
      workingHours: TO_CHECK,
    });

    expect(
      screen.getByTestId(WORKING_HOURS_TO_CHECK_TEST_ID),
    ).toHaveTextContent("Working hours to check");
  });

  test.each([
    ["hours on their days", OnCallRuleWhenToPage.WorkingHours, terraformWeek()],
    [
      "a rule that pages right away, whatever its hours",
      OnCallRuleWhenToPage.RightAway,
      TO_CHECK,
    ],
  ])(
    "%s: no mark",
    (_name: string, whenToPage: OnCallRuleWhenToPage, hours: JSONObject) => {
      renderRule({ whenToPage: whenToPage, workingHours: hours });

      expect(
        screen.queryByTestId(WORKING_HOURS_TO_CHECK_TEST_ID),
      ).not.toBeInTheDocument();
    },
  );

  test("hours in no zone OneUptime knows are on no clock: nothing to check", () => {
    expect(
      hasWorkingHoursToCheck({
        whenToPage: OnCallRuleWhenToPage.WorkingHours,
        workingHours: TO_CHECK,
        workingHoursTimezone: "Nowhere/Nothing",
      }),
    ).toBe(false);
  });
});

describe("the criteria list marks active hours to check", () => {
  function renderCriteria(activeHours: JSONObject): void {
    const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
    instance.data = {
      id: ObjectID.generate().toString(),
      monitorStatusId: undefined,
      filterCondition: FilterCondition.All,
      filters: [
        {
          checkOn: CheckOn.IsOnline,
          filterType: FilterType.False,
          value: undefined,
        },
      ],
      incidents: [],
      alerts: [],
      changeMonitorStatus: false,
      createIncidents: false,
      createAlerts: false,
      isEnabled: true,
      name: "Early Mondays",
      description: "",
      activeHours: activeHours,
      activeHoursTimezone: NEW_YORK,
    };

    render(
      <MonitorCriteriaInstanceView
        monitorStatusOptions={[]}
        incidentSeverityOptions={[]}
        alertSeverityOptions={[]}
        isLastCriteria={true}
        monitorCriteriaInstance={instance}
        onCallPolicyOptions={[]}
        labelOptions={[]}
        teamOptions={[]}
        userOptions={[]}
        incidentRoleOptions={[]}
      />,
    );
  }

  test("a window to check: the hours it is judged in, marked", () => {
    renderCriteria(TO_CHECK);

    expect(
      screen.getByTestId("monitor-criteria-active-hours-line"),
    ).toHaveTextContent("Sun");
    expect(screen.getByTestId(ACTIVE_HOURS_TO_CHECK_TEST_ID)).toHaveTextContent(
      "Active hours to check",
    );
  });

  test("hours on their days: the days they name, unmarked", () => {
    renderCriteria(terraformWeek());

    expect(
      withoutIsolateMarks(
        screen.getByTestId("monitor-criteria-active-hours-line").textContent ||
          "",
      ),
    ).toContain("Mon");
    expect(
      screen.queryByTestId(ACTIVE_HOURS_TO_CHECK_TEST_ID),
    ).not.toBeInTheDocument();
  });
});

describe("a window's shown day, by the one reader", () => {
  test("the day each end of a stored window is on, read as the engine reads it", () => {
    const window: WeeklyResctriction =
      RestrictionTimes.fromJSON(TO_CHECK).weeklyRestrictionTimes[0]!;

    expect(
      WeeklyWindowDays.readTimeOnClock(window.startTime, NEW_YORK)?.day,
    ).toBe(DayOfWeek.Sunday);
    expect(
      WorkingHours.getWindowsToCheck({ hours: TO_CHECK, timezone: NEW_YORK }),
    ).toEqual([
      {
        index: 0,
        startDay: DayOfWeek.Monday,
        endDay: DayOfWeek.Monday,
        startsOn: DayOfWeek.Sunday,
        endsOn: DayOfWeek.Monday,
      },
    ]);
    expect(RestrictionTimes.fromJSON(terraformWeek()).restrictionType).toBe(
      RestrictionType.Weekly,
    );
  });
});
