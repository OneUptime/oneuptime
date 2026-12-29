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
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import i18next from "i18next";
import React, { ReactElement } from "react";
import { I18nextProvider } from "react-i18next";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * THE "UP NEXT" CARD SAYS THE WHOLE SHIFT (#16658).
 *
 * The card beside "On call right now" said when the next shift starts and
 * nothing else, so a reader who wanted to know until when that person has it,
 * or for how long, had to find it on the calendar. It now says all three, in
 * the words of the card beside it: "Starts Mon, Nov 9, 9:00 AM GMT (in 5
 * days)", then "Until Mon, Nov 16, 9:00 AM (lasts 7d)". What the first line
 * said - the day, the year, the zone - the second does not say again.
 *
 * The schedule is worked out as far as a window's end, three months on, and a
 * shift still running there is cut short at it. That moment is no hand-off,
 * so nothing on the card says a shift ends then: a schedule with one person
 * on it read "Until Thu, Feb 4, 10:00 AM GMT (90d left)", when nobody was to
 * take over on that day or any other.
 *
 * And a shift ends when the next one starts, on the minute: the engine ends
 * the shift under a layer's active hours one second before them, and the
 * card read "Until 8:59 AM" of a shift the timeline, the emails and the
 * phone say ends at 9:00.
 *
 * FinalScheduleSummary is driven at fixed moments with coverage worked out by
 * the one function every surface reads. LayersPreview is driven for real, at
 * a pinned clock, with only ModelAPI and the calendar grid stubbed.
 */

const getListMock: MockFunction = getJestMockFunction();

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
    default: () => {
      return <div data-testid="calendar" />;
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
  HEADLINE_PERSON_CLASS_NAME,
  HEADLINE_PERSON_WORDS_CLASS_NAME,
  HEADLINE_RELATIVE_TIME_CLASS_NAME,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/FinalScheduleSummary";
import LayersPreview from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayersPreview";
import { formatHandOffEnd } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayerSummary";
import OnCallDutyPolicyScheduleLayer from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import OnCallDutyPolicyUserOverride from "../../../Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import User from "../../../Models/DatabaseModels/User";
import OneUptimeDate, { Moment } from "../../../Types/Date";
import {
  ENGLISH_DATE_LANGUAGE,
  setDateDisplayLanguage,
} from "../../../Types/DateLanguage";
import Dictionary from "../../../Types/Dictionary";
import EventInterval from "../../../Types/Events/EventInterval";
import Recurring from "../../../Types/Events/Recurring";
import ObjectID from "../../../Types/ObjectID";
import RestrictionTimes, {
  RestrictionType,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import ScheduleShiftUtil, {
  OnCallShift,
  ScheduleCoverageState,
} from "../../../Types/OnCallDutyPolicy/ScheduleShiftUtil";
import Timezone from "../../../Types/Timezone";
import {
  DASHBOARD_LANGUAGES,
  isWordedInDashboardLocale,
  placeholdersOf,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const SCHEDULE_ID: string = "22222222-2222-4222-8222-222222222222";

const ALEX: string = "aaaaaaaa-1111-4111-8111-111111111111";
const PRIYA: string = "bbbbbbbb-2222-4222-8222-222222222222";
const SAM: string = "cccccccc-3333-4333-8333-333333333333";

const PEOPLE: Dictionary<{ name: string; email: string }> = {
  [ALEX]: { name: "Alex Kim", email: "alex@example.com" },
  [PRIYA]: { name: "Priya Shah", email: "priya@example.com" },
  [SAM]: { name: "Sam Ortiz", email: "sam@example.com" },
};

const LONDON: string = "Europe/London";
const NEW_YORK: string = "America/New_York";
const SINGAPORE: string = "Asia/Singapore";

const LASTS: string = "(lasts {{duration}})";
const NO_FURTHER_HAND_OFFS: string =
  "No further hand-offs scheduled in the coming weeks.";

const DAY_MS: number = 24 * 3600 * 1000;
const TIMEOUT_MS: number = 10000;

// A moment given as the wall clock of a zone reads: "2026-11-09 09:00".
function at(wallClock: string, timezone: string = LONDON): Date {
  return Moment.tz(wallClock, "YYYY-MM-DD HH:mm", timezone).toDate();
}

function shift(userId: string, start: Date, end: Date): OnCallShift {
  return {
    userId,
    start,
    end,
    coverageSeconds: Math.round((end.getTime() - start.getTime()) / 1000),
  };
}

// The text as a reader reads it: a no-break space is a space.
function read(element: Element | null | undefined): string {
  return (element?.textContent || "").replace(/\s+/g, " ").trim();
}

interface SummaryOptions {
  shifts: Array<OnCallShift>;
  now: Date;
  windowEnd?: Date | undefined;
  timezone?: string | undefined;
}

function summary(options: SummaryOptions): ReactElement {
  const windowEnd: Date =
    options.windowEnd || OneUptimeDate.addRemoveMonths(options.now, 3);
  const coverage: ScheduleCoverageState = ScheduleShiftUtil.getCoverageState({
    layerCount: 1,
    assignedUserCount: 3,
    shifts: options.shifts,
    now: options.now,
    windowEnd,
  });

  return (
    <FinalScheduleSummary
      shifts={options.shifts}
      now={options.now}
      windowEnd={windowEnd}
      timezone={options.timezone}
      userById={PEOPLE}
      coverage={coverage}
    />
  );
}

// The card a label heads: "On call right now", "Up next".
function cardOf(label: string): HTMLElement {
  return screen.getByText(label).closest(".rounded-xl") as HTMLElement;
}

// The line a card's small print sits on.
function lineOf(testId: string): HTMLElement {
  return screen.getByTestId(testId).parentElement as HTMLElement;
}

beforeEach(() => {
  jest.spyOn(OneUptimeDate, "getUserPrefers12HourFormat").mockReturnValue(true);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  OneUptimeDate.setUserTimezone(null);
  setDateDisplayLanguage(ENGLISH_DATE_LANGUAGE);
});

interface UpNextCase {
  what: string;
  now: Date;
  start: Date;
  end: Date;
  timezone: string;
  starts: string;
  until: string;
}

const UP_NEXT_CASES: Array<UpNextCase> = [
  {
    what: "a week",
    now: at("2026-11-04 10:00"),
    start: at("2026-11-09 09:00"),
    end: at("2026-11-16 09:00"),
    timezone: LONDON,
    starts: "Starts Mon, Nov 9, 9:00 AM GMT (in 5 days)",
    until: "Until Mon, Nov 16, 9:00 AM (lasts 7d)",
  },
  {
    // Its day and its zone are the first line's: only the time is news.
    what: "an office day",
    now: at("2026-11-09 07:00"),
    start: at("2026-11-09 09:00"),
    end: at("2026-11-09 17:30"),
    timezone: LONDON,
    starts: "Starts Mon, Nov 9, 9:00 AM GMT (in 2 hours)",
    until: "Until 5:30 PM (lasts 8h 30m)",
  },
  {
    what: "a night, into the next day",
    now: at("2026-11-09 15:00"),
    start: at("2026-11-09 17:00"),
    end: at("2026-11-10 07:00"),
    timezone: LONDON,
    starts: "Starts Mon, Nov 9, 5:00 PM GMT (in 2 hours)",
    until: "Until Tue, Nov 10, 7:00 AM (lasts 14h)",
  },
  {
    // Midnight belongs to the day it begins.
    what: "an evening, to midnight",
    now: at("2026-11-09 15:00"),
    start: at("2026-11-09 16:00"),
    end: at("2026-11-10 00:00"),
    timezone: LONDON,
    starts: "Starts Mon, Nov 9, 4:00 PM GMT (in 1 hour)",
    until: "Until Tue, Nov 10, 12:00 AM (lasts 8h)",
  },
  {
    // The report's own example: the year is said where it is another one.
    what: "a week into the next year",
    now: at("2026-12-23 09:00", SINGAPORE),
    start: at("2026-12-28 09:00", SINGAPORE),
    end: at("2027-01-04 09:00", SINGAPORE),
    timezone: SINGAPORE,
    starts: "Starts Mon, Dec 28, 9:00 AM GMT+08 (in 5 days)",
    until: "Until Mon, Jan 4, 2027, 9:00 AM (lasts 7d)",
  },
  {
    // The first line has just said the year.
    what: "a week of the next year",
    now: at("2026-12-30 09:00"),
    start: at("2027-01-04 09:00"),
    end: at("2027-01-11 09:00"),
    timezone: LONDON,
    starts: "Starts Mon, Jan 4, 2027, 9:00 AM GMT (in 5 days)",
    until: "Until Mon, Jan 11, 9:00 AM (lasts 7d)",
  },
  {
    // The zone's other name is why this week is an hour longer than 7 days.
    what: "a week the clocks change in",
    now: at("2026-10-23 09:00", NEW_YORK),
    start: at("2026-10-26 09:00", NEW_YORK),
    end: at("2026-11-02 09:00", NEW_YORK),
    timezone: NEW_YORK,
    starts: "Starts Mon, Oct 26, 9:00 AM EDT (in 3 days)",
    until: "Until Mon, Nov 2, 9:00 AM EST (lasts 7d 1h)",
  },
  {
    what: "a day the clocks change in",
    now: at("2026-10-31 22:00", NEW_YORK),
    start: at("2026-11-01 00:00", NEW_YORK),
    end: at("2026-11-01 08:00", NEW_YORK),
    timezone: NEW_YORK,
    starts: "Starts Sun, Nov 1, 12:00 AM EDT (in 2 hours)",
    until: "Until Sun, Nov 1, 8:00 AM EST (lasts 9h)",
  },
  {
    // One day in Singapore, two in London, where the reader sits.
    what: "a day in the schedule's zone that is two in the reader's",
    now: at("2026-11-09 06:00", SINGAPORE),
    start: at("2026-11-09 07:00", SINGAPORE),
    end: at("2026-11-09 15:00", SINGAPORE),
    timezone: SINGAPORE,
    starts: "Starts Mon, Nov 9, 7:00 AM GMT+08 (in 1 hour)",
    until: "Until 3:00 PM (lasts 8h)",
  },
];

describe("the Up next card says when the shift starts, when it ends and how long it lasts", () => {
  test.each(
    UP_NEXT_CASES.map((each: UpNextCase): [string, UpNextCase] => {
      return [each.what, each];
    }),
  )("%s", (_what: string, each: UpNextCase) => {
    OneUptimeDate.setUserTimezone(Timezone.EuropeLondon);

    render(
      summary({
        now: each.now,
        timezone: each.timezone,
        shifts: [
          shift(ALEX, new Date(each.now.getTime() - DAY_MS), each.start),
          shift(PRIYA, each.start, each.end),
          shift(SAM, each.end, new Date(each.end.getTime() + DAY_MS)),
        ],
      }),
    );

    expect(cardOf("Up next")).toHaveTextContent("Priya Shah");
    expect(read(lineOf("up-next-starts-in"))).toBe(each.starts);
    expect(read(lineOf("up-next-lasts"))).toBe(each.until);
  });

  test("the end is a line of its own under the start, set as the lines beside it, and its small print stays whole", () => {
    render(
      summary({
        now: at("2026-11-04 10:00"),
        timezone: LONDON,
        shifts: [
          shift(ALEX, at("2026-11-02 09:00"), at("2026-11-09 09:00")),
          shift(PRIYA, at("2026-11-09 09:00"), at("2026-11-16 09:00")),
        ],
      }),
    );

    const starts: HTMLElement = lineOf("up-next-starts-in");
    const until: HTMLElement = lineOf("up-next-lasts");

    expect(starts.nextElementSibling).toBe(until);
    expect(until.className).toBe(starts.className);
    expect(until.className).toBe(lineOf("on-call-now-time-left").className);

    // A narrow card breaks before "(lasts 7d)", never inside it.
    const lasts: HTMLElement = screen.getByTestId("up-next-lasts");
    expect(lasts.className).toBe(HEADLINE_RELATIVE_TIME_CLASS_NAME);
    expect(lasts.previousSibling?.textContent).toBe(" ");
  });

  test("the two cards line up: each picture is level with its name, with one line under it or two", () => {
    render(
      summary({
        now: at("2026-11-04 10:00"),
        timezone: LONDON,
        shifts: [
          shift(ALEX, at("2026-11-02 09:00"), at("2026-11-09 09:00")),
          shift(PRIYA, at("2026-11-09 09:00"), at("2026-11-16 09:00")),
        ],
      }),
    );

    for (const name of ["Alex Kim", "Priya Shah"]) {
      const words: HTMLElement = screen.getByText(name)
        .parentElement as HTMLElement;

      expect([name, words.className]).toEqual([
        name,
        HEADLINE_PERSON_WORDS_CLASS_NAME,
      ]);
      expect([name, words.parentElement?.className]).toEqual([
        name,
        HEADLINE_PERSON_CLASS_NAME,
      ]);
    }

    expect(HEADLINE_PERSON_CLASS_NAME).toContain("items-start");
    // The words are never shorter than the picture beside them (h-10).
    expect(HEADLINE_PERSON_WORDS_CLASS_NAME).toContain("min-h-[2.5rem]");
  });

  test("a shift somebody covers says its own end, and the override's strip stays under it", () => {
    const now: Date = at("2026-11-04 10:00");
    const covered: OnCallShift = {
      ...shift(SAM, at("2026-11-09 09:00"), at("2026-11-11 09:00")),
      override: {
        isOverride: true,
        originalUserId: PRIYA,
        overrideUserId: SAM,
        overrideStartsAt: at("2026-11-08 00:00"),
        overrideEndsAt: at("2026-11-11 09:00"),
        onCallDutyPolicyId: null,
      },
    };

    render(
      summary({
        now,
        timezone: LONDON,
        shifts: [
          shift(ALEX, at("2026-11-02 09:00"), at("2026-11-09 09:00")),
          covered,
          shift(PRIYA, at("2026-11-11 09:00"), at("2026-11-16 09:00")),
        ],
      }),
    );

    expect(read(lineOf("up-next-lasts"))).toBe(
      "Until Wed, Nov 11, 9:00 AM (lasts 2d)",
    );
    expect(screen.getByTestId("up-next-override")).toHaveTextContent(
      "Covering for Priya Shah",
    );
  });
});

describe("a shift the window cuts short has no end to say", () => {
  const now: Date = at("2026-11-04 10:00");
  const windowEnd: Date = OneUptimeDate.addRemoveMonths(now, 3);
  // The day the window ends on, in every form the card writes a day.
  const WINDOW_END_DAY: RegExp = /Feb 4/;

  test("on call right now, with nobody to hand off to: no 'Until', and Up next says so", () => {
    render(
      summary({
        now,
        windowEnd,
        timezone: LONDON,
        shifts: [shift(ALEX, now, windowEnd)],
      }),
    );

    const nowCard: HTMLElement = cardOf("On call right now");

    expect(nowCard).toHaveTextContent("Alex Kim");
    expect(nowCard).not.toHaveTextContent("Until");
    expect(screen.queryByTestId("on-call-now-time-left")).toBeNull();
    expect(cardOf("Up next")).toHaveTextContent(NO_FURTHER_HAND_OFFS);
    expect(document.body.textContent).not.toMatch(WINDOW_END_DAY);
  });

  test("Up next, the last hand-off there is: when it starts, and that nothing follows", () => {
    render(
      summary({
        now,
        windowEnd,
        timezone: LONDON,
        shifts: [
          shift(SAM, now, at("2026-11-06 09:00")),
          shift(ALEX, at("2026-11-06 09:00"), windowEnd),
        ],
      }),
    );

    const nextCard: HTMLElement = cardOf("Up next");

    expect(read(lineOf("up-next-starts-in"))).toBe(
      "Starts Fri, Nov 6, 9:00 AM GMT (in 2 days)",
    );
    expect(lineOf("up-next-starts-in").nextElementSibling).toHaveTextContent(
      NO_FURTHER_HAND_OFFS,
    );
    expect(nextCard).not.toHaveTextContent("Until");
    expect(screen.queryByTestId("up-next-lasts")).toBeNull();
    expect(document.body.textContent).not.toMatch(WINDOW_END_DAY);
    // The hand-off to come is still a hand-off.
    expect(read(lineOf("on-call-now-time-left"))).toBe(
      "Until Fri, Nov 6, 9:00 AM GMT (1d 23h left)",
    );
  });

  test("the last upcoming hand-off: only when it starts, with no length", () => {
    render(
      summary({
        now,
        windowEnd,
        timezone: LONDON,
        shifts: [
          shift(ALEX, now, at("2026-12-01 09:00")),
          shift(PRIYA, at("2026-12-01 09:00"), at("2027-01-01 09:00")),
          shift(SAM, at("2027-01-01 09:00"), at("2027-02-01 09:00")),
          shift(ALEX, at("2027-02-01 09:00"), windowEnd),
        ],
      }),
    );

    const rows: Array<HTMLElement> = within(
      screen.getByTestId("upcoming-hand-offs"),
    ).getAllByRole("listitem");

    expect(rows).toHaveLength(2);

    // A shift the window holds: both its moments and its length.
    expect(within(rows[0]!).getAllByTestId("hand-off-moment")).toHaveLength(2);
    expect(rows[0]).toHaveTextContent("31d");

    // The one it cuts: when it starts and how far off that is.
    expect(within(rows[1]!).queryByTestId("hand-off-times")).toBeNull();
    expect(read(rows[1])).toBe(
      "AKAlex KimStarts Mon, Feb 1, 2027, 9:00 AMin 3 months",
    );
    expect(document.body.textContent).not.toMatch(WINDOW_END_DAY);
  });

  test("a shift that ends before the window does keeps its end, however late", () => {
    render(
      summary({
        now,
        windowEnd,
        timezone: LONDON,
        shifts: [
          shift(ALEX, now, at("2026-12-01 09:00")),
          shift(PRIYA, at("2026-12-01 09:00"), at("2027-02-04 09:59")),
        ],
      }),
    );

    expect(read(lineOf("up-next-lasts"))).toBe(
      "Until Thu, Feb 4, 2027, 9:59 AM (lasts 65d)",
    );
  });
});

describe("the end, as it is written after the start", () => {
  test("in the viewer's zone when the schedule has none", () => {
    OneUptimeDate.setUserTimezone(Timezone.AmericaNew_York);

    expect(
      formatHandOffEnd({
        start: at("2026-11-09 09:00", NEW_YORK),
        end: at("2026-11-09 17:00", NEW_YORK),
        timezone: undefined,
      }),
    ).toBe("5:00 PM");
    expect(
      formatHandOffEnd({
        start: at("2026-11-09 17:00", NEW_YORK),
        end: at("2026-11-10 09:00", NEW_YORK),
        timezone: undefined,
      }),
    ).toBe("Tue, Nov 10, 9:00 AM");
  });

  test("on the clock the reader chose", () => {
    jest
      .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
      .mockReturnValue(false);

    expect(
      formatHandOffEnd({
        start: at("2026-11-09 09:00"),
        end: at("2026-11-09 17:00"),
        timezone: LONDON,
      }),
    ).toBe("17:00");
    expect(
      formatHandOffEnd({
        start: at("2026-11-09 09:00"),
        end: at("2026-11-16 09:00"),
        timezone: LONDON,
      }),
    ).toBe("Mon, Nov 16, 09:00");
  });
});

describe("in the reader's language", () => {
  // The durations are worded by the app's own instance, as on the page.
  beforeAll(async () => {
    await i18next.init({
      lng: "en",
      fallbackLng: "en",
      resources: Object.fromEntries(
        ["en", "de", "fa"].map(
          (
            language: string,
          ): [string, { translation: Record<string, string> }] => {
            return [language, { translation: readDashboardLocale(language) }];
          },
        ),
      ),
      interpolation: { escapeValue: false },
      keySeparator: false,
      nsSeparator: false,
    });
  });

  afterEach(async () => {
    cleanup();
    await i18next.changeLanguage("en");
  });

  async function renderIn(
    language: string,
    element: ReactElement,
  ): Promise<void> {
    await i18next.changeLanguage(language);
    setDateDisplayLanguage(language);

    render(<I18nextProvider i18n={i18next}>{element}</I18nextProvider>);
  }

  function weekly(): ReactElement {
    return summary({
      now: at("2026-11-04 10:00"),
      timezone: LONDON,
      shifts: [
        shift(ALEX, at("2026-11-02 09:00"), at("2026-11-09 09:00")),
        shift(PRIYA, at("2026-11-09 09:00"), at("2026-11-16 09:00")),
        shift(SAM, at("2026-11-16 09:00"), at("2026-11-23 09:00")),
      ],
    });
  }

  test.each(
    DASHBOARD_LANGUAGES.map((language: string): [string] => {
      return [language];
    }),
  )("%s words how long the shift lasts", (language: string) => {
    expect(isWordedInDashboardLocale(LASTS, language)).toBe(true);
    expect(placeholdersOf(readDashboardLocale(language)[LASTS]!)).toEqual([
      "{{duration}}",
    ]);
  });

  test("German reads the whole line in German", async () => {
    jest
      .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
      .mockReturnValue(false);

    await renderIn("de", weekly());

    expect(read(lineOf("up-next-starts-in"))).toBe(
      "Beginnt Mo., 9. Nov., 09:00 GMT (in 5 Tagen)",
    );
    expect(read(lineOf("up-next-lasts"))).toBe(
      "Bis Mo., 16. Nov., 09:00 (dauert 7 Tg.)",
    );
  });

  test("Persian reads it in Persian, in its own digits", async () => {
    await renderIn("fa", weekly());

    const until: string = read(lineOf("up-next-lasts"));

    expect(until).toMatch(/[\u{06F0}-\u{06F9}]/u);
    expect(until).not.toMatch(/[0-9A-Za-z]/);
    expect(until).toContain("به مدت");
  });
});

describe("worked out from a schedule's layers", () => {
  // A Monday morning, inside the office layer's hours.
  const NOW: Date = at("2026-11-09 10:00");

  function makeUser(id: string): User {
    const user: User = new User();
    user.id = new ObjectID(id);
    user.name = PEOPLE[id]!.name as any;
    user.email = PEOPLE[id]!.email as any;
    return user;
  }

  function layer(data: {
    id: string;
    order: number;
    restrictionTimes: RestrictionTimes;
  }): OnCallDutyPolicyScheduleLayer {
    const model: OnCallDutyPolicyScheduleLayer =
      new OnCallDutyPolicyScheduleLayer();
    model.id = new ObjectID(data.id);
    model.projectId = new ObjectID(PROJECT_ID);
    model.onCallDutyPolicyScheduleId = new ObjectID(SCHEDULE_ID);
    model.order = data.order;
    model.name = `Layer ${data.order}` as any;
    model.startsAt = at("2026-10-05 09:00");
    model.handOffTime = at("2026-10-05 09:00");
    model.rotation = Recurring.fromJSON({
      _type: "Recurring",
      value: {
        intervalType: EventInterval.Week,
        intervalCount: { _type: "PositiveNumber", value: 1 },
      },
    } as any) as any;
    model.restrictionTimes = data.restrictionTimes as any;
    return model;
  }

  function aroundTheClock(): RestrictionTimes {
    const times: RestrictionTimes = new RestrictionTimes();
    times.restictionType = RestrictionType.None;
    times.dayRestrictionTimes = null;
    return times;
  }

  function officeHours(): RestrictionTimes {
    const times: RestrictionTimes = new RestrictionTimes();
    times.restictionType = RestrictionType.Daily;
    times.dayRestrictionTimes = {
      startTime: at("2026-10-05 09:00"),
      endTime: at("2026-10-05 17:00"),
    };
    times.weeklyRestrictionTimes = [];
    return times;
  }

  const FIRST_LAYER: string = "33333333-3333-4333-8333-333333333331";
  const SECOND_LAYER: string = "33333333-3333-4333-8333-333333333332";

  function usersOf(
    layerId: string,
    userIds: Array<string>,
  ): Array<OnCallDutyPolicyScheduleLayerUser> {
    return userIds.map(
      (userId: string, index: number): OnCallDutyPolicyScheduleLayerUser => {
        const layerUser: OnCallDutyPolicyScheduleLayerUser =
          new OnCallDutyPolicyScheduleLayerUser();
        layerUser.id = ObjectID.generate();
        layerUser.onCallDutyPolicyScheduleLayerId = new ObjectID(layerId);
        layerUser.onCallDutyPolicyScheduleId = new ObjectID(SCHEDULE_ID);
        layerUser.projectId = new ObjectID(PROJECT_ID);
        layerUser.order = index + 1;
        layerUser.userId = new ObjectID(userId);
        layerUser.user = makeUser(userId);
        return layerUser;
      },
    );
  }

  function answerReads(overrides: Array<OnCallDutyPolicyUserOverride>): void {
    getListMock.mockImplementation((args: any) => {
      const data: Array<OnCallDutyPolicyUserOverride> =
        args?.modelType?.name === "OnCallDutyPolicyUserOverride"
          ? overrides
          : [];

      return Promise.resolve({
        data: data,
        count: data.length,
        skip: 0,
        limit: data.length,
      });
    });
  }

  async function renderPreview(data: {
    layers: Array<OnCallDutyPolicyScheduleLayer>;
    users: Dictionary<Array<OnCallDutyPolicyScheduleLayerUser>>;
  }): Promise<void> {
    render(
      <LayersPreview
        layers={data.layers}
        allLayerUsers={data.users}
        timezone={LONDON}
        onCallDutyPolicyScheduleId={new ObjectID(SCHEDULE_ID)}
      />,
    );

    await waitFor(
      () => {
        expect(screen.getByTestId("layers-preview")).toHaveAttribute(
          "data-overrides",
          "resolved",
        );
      },
      { timeout: TIMEOUT_MS },
    );
  }

  beforeEach(() => {
    // Only Date is pinned: timers and waitFor's polling stay real.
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
    getListMock.mockReset();
  });

  afterEach(() => {
    cleanup();
    jest.useRealTimers();
  });

  test("office hours over a fallback: each shift ends when the next begins, never a minute before", async () => {
    answerReads([]);
    await renderPreview({
      layers: [
        layer({ id: FIRST_LAYER, order: 1, restrictionTimes: officeHours() }),
        layer({
          id: SECOND_LAYER,
          order: 2,
          restrictionTimes: aroundTheClock(),
        }),
      ],
      users: {
        [FIRST_LAYER]: usersOf(FIRST_LAYER, [ALEX]),
        [SECOND_LAYER]: usersOf(SECOND_LAYER, [PRIYA]),
      },
    });

    expect(read(lineOf("on-call-now-time-left"))).toBe(
      "Until Mon, Nov 9, 5:00 PM GMT (7h left)",
    );
    expect(read(lineOf("up-next-starts-in"))).toBe(
      "Starts Mon, Nov 9, 5:00 PM GMT (in 7 hours)",
    );
    // The engine ends the fallback's night at 08:59:59.
    expect(read(lineOf("up-next-lasts"))).toBe(
      "Until Tue, Nov 10, 9:00 AM (lasts 16h)",
    );

    const list: HTMLElement = screen.getByTestId("upcoming-hand-offs");
    expect(read(list)).toContain("Tue, Nov 10, 5:00 PM→ Wed, Nov 11, 9:00 AM");
    expect(read(list)).not.toContain(":59");
    expect(
      screen.getByTestId("final-schedule-coverage-strip"),
    ).toHaveTextContent("Fully covered for the next 3 months");
  });

  test("one person alone: on call, with no day it ends on", async () => {
    answerReads([]);
    await renderPreview({
      layers: [
        layer({
          id: FIRST_LAYER,
          order: 1,
          restrictionTimes: aroundTheClock(),
        }),
      ],
      users: { [FIRST_LAYER]: usersOf(FIRST_LAYER, [ALEX]) },
    });

    expect(cardOf("On call right now")).toHaveTextContent("Alex Kim");
    expect(cardOf("On call right now")).not.toHaveTextContent("Until");
    expect(cardOf("Up next")).toHaveTextContent(NO_FURTHER_HAND_OFFS);
    expect(screen.queryByTestId("upcoming-hand-offs")).toBeNull();
  });

  test("one person alone, away until Wednesday: the cover's end is a hand-off, theirs is not", async () => {
    const override: OnCallDutyPolicyUserOverride =
      new OnCallDutyPolicyUserOverride();
    override.id = new ObjectID("77777777-7777-4777-8777-777777777777");
    override.projectId = new ObjectID(PROJECT_ID);
    override.overrideUserId = new ObjectID(ALEX);
    override.routeAlertsToUserId = new ObjectID(PRIYA);
    override.startsAt = at("2026-11-08 09:00");
    override.endsAt = at("2026-11-11 09:00");
    override.onCallDutyPolicyId = null as any;
    override.overrideUser = makeUser(ALEX);
    override.routeAlertsToUser = makeUser(PRIYA);

    answerReads([override]);
    await renderPreview({
      layers: [
        layer({
          id: FIRST_LAYER,
          order: 1,
          restrictionTimes: aroundTheClock(),
        }),
      ],
      users: { [FIRST_LAYER]: usersOf(FIRST_LAYER, [ALEX]) },
    });

    expect(cardOf("On call right now")).toHaveTextContent("Priya Shah");
    expect(read(lineOf("on-call-now-time-left"))).toBe(
      "Until Wed, Nov 11, 9:00 AM GMT (1d 23h left)",
    );
    expect(cardOf("Up next")).toHaveTextContent("Alex Kim");
    expect(read(lineOf("up-next-starts-in"))).toBe(
      "Starts Wed, Nov 11, 9:00 AM GMT (in 2 days)",
    );
    expect(cardOf("Up next")).toHaveTextContent(NO_FURTHER_HAND_OFFS);
    expect(cardOf("Up next")).not.toHaveTextContent("Until");
  });
});
