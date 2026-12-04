import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  HOLIDAYS_READ_BACK_IN_DAYS,
  HolidayCalendarChoice,
  HolidaysByCalendar,
  getFirstDayOfHolidaysRead,
  getHolidayCalendarName,
  getHolidaysOfLayer,
  groupHolidaysByCalendar,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/HolidayCalendar/UseHolidayCalendars";
import {
  NO_HOLIDAY_CALENDAR,
  getLayerHolidaysOptions,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/HolidayCalendar/LayerHolidaysField";
import {
  HOLIDAY_CALENDAR_API_PATH,
  HolidayCalendarLinkHealth,
  getHolidayCalendarLinkHealth,
  getHolidayCalendarLinkProblem,
  getHolidayCalendarReadNowPath,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/HolidayCalendar/HolidayCalendarStatus";
import { getHolidayDatesText } from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/HolidayCalendar/HolidayDatesText";
import { EXTERNAL_CALENDAR_READ_ERROR_TEXT } from "../../../../App/FeatureSet/Dashboard/src/Components/ScheduledMaintenance/ExternalCalendarStatus";
import {
  cloneScheduleLayer,
  hasLayerConfigChanged,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayersDraft";
import {
  LayerPreviewResult,
  getLayerPreviewEvents,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayerShiftPreview";
import englishLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import Holiday from "../../../Models/DatabaseModels/Holiday";
import HolidayCalendar from "../../../Models/DatabaseModels/HolidayCalendar";
import OnCallDutyPolicyScheduleLayer from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import User from "../../../Models/DatabaseModels/User";
import { Gray500, Green, Red, Yellow } from "../../../Types/BrandColors";
import CalendarEvent from "../../../Types/Calendar/CalendarEvent";
import OneUptimeDate from "../../../Types/Date";
import EventInterval from "../../../Types/Events/EventInterval";
import Recurring from "../../../Types/Events/Recurring";
import ObjectID from "../../../Types/ObjectID";
import HolidayCalendarUtil, {
  HolidayDates,
} from "../../../Types/OnCallDutyPolicy/HolidayCalendar";
import RestrictionTimes, {
  RestrictionType,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import { ExternalCalendarReadError } from "../../../Types/ScheduledMaintenance/ExternalCalendar";
import {
  Translator,
  createTranslator,
} from "../../../UI/Utils/TranslateTemplate";

/*
 * HOLIDAY CALENDARS ON THE DASHBOARD (#12639), worked out without React:
 *
 *   - the project's calendars and their holidays, as a schedule's Layers page
 *     reads them once and hands each layer its own calendar's holidays;
 *   - a layer's Holidays menu: none first, then the calendars by name, and
 *     the calendar a layer has kept even when the reader cannot see it;
 *   - a layer's preview, which leaves the holidays out as the server pages;
 *   - the draft of the Layers page, which saves a layer whose calendar
 *     changed, and no other;
 *   - a calendar's link as its pages show it, and Read now's route;
 *   - a holiday's days, as its calendar's page lists them.
 */

const DENMARK: string = "6a1e0000-0000-4000-8000-0000000000d1";
const SWEDEN: string = "6a1e0000-0000-4000-8000-0000000000d2";
const ALEX: string = "6a1e0000-0000-4000-8000-0000000000a1";

const CHRISTMAS: HolidayDates = {
  startsOn: "2026-12-25",
  endsOn: "2026-12-25",
};
const SECOND_CHRISTMAS_DAY: HolidayDates = {
  startsOn: "2026-12-26",
  endsOn: "2026-12-26",
};

type Locale = Record<string, unknown>;

const english: Translator = createTranslator((text: string) => {
  const found: unknown = (englishLocale as Locale)[text];
  return typeof found === "string" ? found : undefined;
}, "en");

function holiday(data: {
  calendarId?: string | undefined;
  startsOn?: string | undefined;
  endsOn?: string | undefined;
}): Holiday {
  const row: Holiday = new Holiday();

  if (data.calendarId) {
    row.holidayCalendarId = new ObjectID(data.calendarId);
  }

  if (data.startsOn) {
    row.startsOn = data.startsOn;
  }

  if (data.endsOn) {
    row.endsOn = data.endsOn;
  }

  return row;
}

describe("the project's calendars, for a schedule's layers", () => {
  const holidays: HolidaysByCalendar = new Map<string, Array<HolidayDates>>([
    [DENMARK, [CHRISTMAS, SECOND_CHRISTMAS_DAY]],
  ]);

  test("a layer off on a calendar is handed that calendar's holidays, its id read in any case", () => {
    expect(getHolidaysOfLayer(new ObjectID(DENMARK), holidays)).toEqual([
      CHRISTMAS,
      SECOND_CHRISTMAS_DAY,
    ]);
    expect(getHolidaysOfLayer(DENMARK.toUpperCase(), holidays)).toEqual([
      CHRISTMAS,
      SECOND_CHRISTMAS_DAY,
    ]);
  });

  test("a calendar with no holidays read - deleted, empty or past - leaves the layer on every day", () => {
    expect(getHolidaysOfLayer(SWEDEN, holidays)).toEqual([]);
  });

  test("a layer off on no calendar, or calendars not read yet: no holidays at all", () => {
    expect(getHolidaysOfLayer(null, holidays)).toBeUndefined();
    expect(getHolidaysOfLayer(undefined, holidays)).toBeUndefined();
    expect(getHolidaysOfLayer("  ", holidays)).toBeUndefined();
    expect(getHolidaysOfLayer(DENMARK, null)).toBeUndefined();
  });

  test("the calendar's name, for the layer's card, or none", () => {
    const choices: Array<HolidayCalendarChoice> = [
      { id: DENMARK, name: "Denmark" },
      { id: SWEDEN, name: "Sweden" },
    ];

    expect(getHolidayCalendarName(new ObjectID(SWEDEN), choices)).toBe(
      "Sweden",
    );
    expect(getHolidayCalendarName(DENMARK.toUpperCase(), choices)).toBe(
      "Denmark",
    );
    // A calendar the reader cannot see, or one deleted since.
    expect(getHolidayCalendarName(ALEX, choices)).toBeNull();
    expect(getHolidayCalendarName(null, choices)).toBeNull();
    // Not read yet.
    expect(getHolidayCalendarName(DENMARK, null)).toBeNull();
  });

  test("holidays are read from a year back: the previews draw the weeks around today", () => {
    expect(HOLIDAYS_READ_BACK_IN_DAYS).toBe(366);
    expect(
      getFirstDayOfHolidaysRead(new Date("2026-12-03T10:00:00.000Z")),
    ).toBe("2025-12-02");
    expect(
      getFirstDayOfHolidaysRead(new Date("2027-03-01T00:30:00.000Z")),
    ).toBe("2026-02-28");
  });

  test("the holidays read are grouped by calendar, a holiday with no last day being one day", () => {
    const grouped: HolidaysByCalendar = groupHolidaysByCalendar([
      holiday({
        calendarId: DENMARK,
        startsOn: "2026-12-24",
        endsOn: "2026-12-26",
      }),
      holiday({ calendarId: SWEDEN, startsOn: "2026-06-19" }),
      holiday({
        calendarId: DENMARK.toUpperCase(),
        startsOn: "2027-01-01",
        endsOn: "2027-01-01",
      }),
      // Read without the columns that place it: left out.
      holiday({ startsOn: "2026-12-31" }),
      holiday({ calendarId: SWEDEN }),
    ]);

    expect(Array.from(grouped.keys()).sort()).toEqual([DENMARK, SWEDEN].sort());
    expect(grouped.get(DENMARK)).toEqual([
      { startsOn: "2026-12-24", endsOn: "2026-12-26" },
      { startsOn: "2027-01-01", endsOn: "2027-01-01" },
    ]);
    expect(grouped.get(SWEDEN)).toEqual([
      { startsOn: "2026-06-19", endsOn: "2026-06-19" },
    ]);
  });
});

describe("a layer's Holidays menu", () => {
  const calendars: Array<HolidayCalendarChoice> = [
    { id: DENMARK.toUpperCase(), name: "Denmark" },
    { id: SWEDEN, name: "Sweden" },
  ];

  test("offers none first, then each calendar by its own name", () => {
    expect(
      getLayerHolidaysOptions({ calendars: calendars, value: "" }),
    ).toEqual([
      { value: NO_HOLIDAY_CALENDAR, label: "None: on call on holidays too" },
      { value: DENMARK, label: "Denmark", isUserContent: true },
      { value: SWEDEN, label: "Sweden", isUserContent: true },
    ]);
  });

  test("names the calendar a layer has once, when the reader can see it", () => {
    expect(
      getLayerHolidaysOptions({ calendars: calendars, value: DENMARK }),
    ).toHaveLength(3);
  });

  test("keeps a calendar the reader cannot see, so saving the layer does not take it away unseen", () => {
    expect(
      getLayerHolidaysOptions({ calendars: calendars, value: ALEX }).pop(),
    ).toEqual({ value: ALEX, label: "A holiday calendar" });
    // Calendars not read yet: the layer's calendar is still its choice.
    expect(getLayerHolidaysOptions({ calendars: [], value: DENMARK })).toEqual([
      { value: NO_HOLIDAY_CALENDAR, label: "None: on call on holidays too" },
      { value: DENMARK, label: "A holiday calendar" },
    ]);
  });

  test("every word it says is the Dashboard's, in every language it speaks", () => {
    for (const word of [
      "None: on call on holidays too",
      "A holiday calendar",
      "Holidays",
      "Nobody in this layer is on call on the holidays of the calendar you pick. Lower layers take over, and turns go on as usual.",
      "This project has no holiday calendars yet.",
      "Add a holiday calendar",
      "Off on holidays: {{calendar}}",
    ]) {
      expect((englishLocale as Locale)[word]).toBe(word);
    }
  });
});

/*
 * The moment the previews are drawn at: a Wednesday morning, hours away from
 * the layer's hand-off and from either midnight, so no check below lands on
 * the moment one turn ends and the next begins.
 */
const PREVIEW_NOW: Date = new Date("2026-12-02T10:30:00.000Z");

/*
 * A 24/7 layer that started a month before PREVIEW_NOW and hands over at
 * 06:00 UTC every day, with one person in it: someone is on call at every
 * moment - but on the layer's holidays. Its dates are fixed, so two copies
 * of it are the same layer.
 */
function aroundTheClockLayer(
  holidayCalendarId?: string,
): OnCallDutyPolicyScheduleLayer {
  const layer: OnCallDutyPolicyScheduleLayer =
    new OnCallDutyPolicyScheduleLayer();

  layer.id = new ObjectID("6a1e0000-0000-4000-8000-0000000000c1");
  layer.name = "Weekdays";
  layer.startsAt = new Date("2026-11-02T06:00:00.000Z");
  layer.handOffTime = new Date("2026-11-02T06:00:00.000Z");
  layer.rotation = Recurring.fromJSON({
    _type: "Recurring",
    value: {
      intervalType: EventInterval.Day,
      intervalCount: { _type: "PositiveNumber", value: 1 },
    },
  } as never) as Recurring;

  const restriction: RestrictionTimes = new RestrictionTimes();
  restriction.restictionType = RestrictionType.None;
  restriction.dayRestrictionTimes = null;
  layer.restrictionTimes = restriction as never;

  if (holidayCalendarId) {
    layer.holidayCalendarId = new ObjectID(holidayCalendarId);
  }

  return layer;
}

function alexInTheLayer(): Array<OnCallDutyPolicyScheduleLayerUser> {
  const user: User = new User();
  user.id = new ObjectID(ALEX);
  user.name = "Alex" as never;

  const layerUser: OnCallDutyPolicyScheduleLayerUser =
    new OnCallDutyPolicyScheduleLayerUser();
  layerUser.userId = new ObjectID(ALEX);
  layerUser.user = user;
  layerUser.order = 1;

  return [layerUser];
}

function covers(events: Array<CalendarEvent>, moment: Date): boolean {
  return events.some((event: CalendarEvent): boolean => {
    return (
      OneUptimeDate.fromString(event.start).getTime() <= moment.getTime() &&
      moment.getTime() < OneUptimeDate.fromString(event.end).getTime()
    );
  });
}

describe("a layer's preview, off on its calendar's holidays", () => {
  // The preview reads the clock itself: it is PREVIEW_NOW here.
  beforeEach(() => {
    jest.useFakeTimers({
      now: PREVIEW_NOW,
      doNotFake: ["nextTick", "setImmediate"],
    });
  });

  afterEach(() => {
    jest.useRealTimers();
  });

  test("nobody in it is on call on a holiday, from the start of the day to its end, and on the days around it as before", () => {
    const now: Date = OneUptimeDate.getCurrentDate();
    const today: string = HolidayCalendarUtil.getDateAt(now, "UTC");

    expect(now.toISOString()).toBe(PREVIEW_NOW.toISOString());
    const todayAsHoliday: HolidayDates = { startsOn: today, endsOn: today };

    const usual: LayerPreviewResult = getLayerPreviewEvents({
      layer: aroundTheClockLayer(),
      users: alexInTheLayer(),
      timezone: "UTC",
    });
    const offToday: LayerPreviewResult = getLayerPreviewEvents({
      layer: aroundTheClockLayer(DENMARK),
      users: alexInTheLayer(),
      timezone: "UTC",
      holidays: [todayAsHoliday],
    });

    expect(covers(usual.events, now)).toBe(true);
    expect(covers(offToday.events, now)).toBe(false);

    const startOfToday: Date = new Date(`${today}T00:00:00.000Z`);
    const startOfTomorrow: Date = new Date(
      `${HolidayCalendarUtil.addDays(today, 1)}T00:00:00.000Z`,
    );

    // The whole day is off, on the schedule's clock - and only the day.
    expect(covers(offToday.events, startOfToday)).toBe(false);
    expect(
      covers(offToday.events, new Date(startOfTomorrow.getTime() - 1000)),
    ).toBe(false);
    expect(
      covers(offToday.events, new Date(startOfToday.getTime() - 1000)),
    ).toBe(true);
    expect(covers(offToday.events, startOfTomorrow)).toBe(true);
  });

  test("a layer off on no holidays - none handed to it - is previewed as before", () => {
    const now: Date = OneUptimeDate.getCurrentDate();

    for (const holidays of [undefined, []]) {
      const preview: LayerPreviewResult = getLayerPreviewEvents({
        layer: aroundTheClockLayer(DENMARK),
        users: alexInTheLayer(),
        timezone: "UTC",
        holidays: holidays,
      });

      expect(covers(preview.events, now)).toBe(true);
    }
  });
});

describe("the Layers page's draft", () => {
  function savedLayer(
    holidayCalendarId?: string,
  ): OnCallDutyPolicyScheduleLayer {
    return aroundTheClockLayer(holidayCalendarId);
  }

  test("a copy keeps the layer's calendar", () => {
    const saved: OnCallDutyPolicyScheduleLayer = savedLayer(DENMARK);
    const copy: OnCallDutyPolicyScheduleLayer = cloneScheduleLayer(saved);

    expect(copy.holidayCalendarId?.toString()).toBe(DENMARK);
    expect(hasLayerConfigChanged(saved, copy)).toBe(false);
    expect(cloneScheduleLayer(savedLayer()).holidayCalendarId).toBeUndefined();
  });

  test("a calendar picked, changed or taken away is a change to save; the same one, in another case, is not", () => {
    const saved: OnCallDutyPolicyScheduleLayer = savedLayer(DENMARK);

    const changed: OnCallDutyPolicyScheduleLayer = cloneScheduleLayer(saved);
    changed.holidayCalendarId = new ObjectID(SWEDEN);
    expect(hasLayerConfigChanged(saved, changed)).toBe(true);

    const removed: OnCallDutyPolicyScheduleLayer = cloneScheduleLayer(saved);
    removed.holidayCalendarId = undefined as never;
    expect(hasLayerConfigChanged(saved, removed)).toBe(true);

    const picked: OnCallDutyPolicyScheduleLayer =
      cloneScheduleLayer(savedLayer());
    picked.holidayCalendarId = new ObjectID(DENMARK);
    expect(hasLayerConfigChanged(savedLayer(), picked)).toBe(true);

    const sameInCapitals: OnCallDutyPolicyScheduleLayer =
      cloneScheduleLayer(saved);
    sameInCapitals.holidayCalendarId = new ObjectID(DENMARK.toUpperCase());
    expect(hasLayerConfigChanged(saved, sameInCapitals)).toBe(false);
  });
});

describe("a calendar's link, as its pages show it", () => {
  function calendar(data: Partial<HolidayCalendar>): HolidayCalendar {
    const row: HolidayCalendar = new HolidayCalendar();
    Object.assign(row, data);
    return row;
  }

  test("no link: its holidays are the ones typed in", () => {
    const health: HolidayCalendarLinkHealth = getHolidayCalendarLinkHealth(
      calendar({}),
    );

    expect(health.key).toBe("none");
    expect(health.label).toBe("No link");
    expect(health.color).toBe(Gray500);
    expect(health.reason).toBe(
      "It follows no calendar link: its holidays are the ones typed in.",
    );
  });

  test("a link not read yet waits for its first read", () => {
    const health: HolidayCalendarLinkHealth = getHolidayCalendarLinkHealth(
      calendar({ calendarHost: "calendar.example.com" }),
    );

    expect(health.key).toBe("waiting");
    expect(health.color).toBe(Yellow);
  });

  test("a link read without a problem is working, and read again every day", () => {
    const health: HolidayCalendarLinkHealth = getHolidayCalendarLinkHealth(
      calendar({
        calendarHost: "calendar.example.com",
        lastReadAt: new Date("2026-12-03T09:00:00.000Z"),
      }),
    );

    expect(health.key).toBe("working");
    expect(health.color).toBe(Green);
    expect(health.reason).toBe(
      "Its last read finished without a problem. OneUptime reads it again every day.",
    );
  });

  test("a read that failed says why, in the words the maintenance calendar's links use, with the server's status", () => {
    const health: HolidayCalendarLinkHealth = getHolidayCalendarLinkHealth(
      calendar({
        calendarHost: "calendar.example.com",
        // A good read before it: the failure is what the page says.
        lastReadAt: new Date("2026-12-02T09:00:00.000Z"),
        lastReadError: ExternalCalendarReadError.ServerError,
        lastReadHttpStatus: 503,
      }),
    );

    expect(health.key).toBe("failing");
    expect(health.color).toBe(Red);
    expect(health.reason).toBe(
      EXTERNAL_CALENDAR_READ_ERROR_TEXT[ExternalCalendarReadError.ServerError],
    );
    expect(health.reasonValues).toEqual({ status: "503" });
  });

  test("the link field takes an https or webcal link, and an empty one where the link is optional", () => {
    expect(getHolidayCalendarLinkProblem("", { isRequired: false })).toBeNull();
    expect(
      getHolidayCalendarLinkProblem(
        "webcal://calendar.example.com/holidays/denmark.ics",
        { isRequired: true },
      ),
    ).toBeNull();
    expect(
      getHolidayCalendarLinkProblem(
        "https://calendar.example.com/holidays/denmark.ics",
        { isRequired: true },
      ),
    ).toBeNull();
    expect(
      getHolidayCalendarLinkProblem("", { isRequired: true }),
    ).not.toBeNull();
    expect(
      getHolidayCalendarLinkProblem("ftp://calendar.example.com/a.ics", {
        isRequired: false,
      }),
    ).not.toBeNull();
    expect(
      getHolidayCalendarLinkProblem("not a link", { isRequired: false }),
    ).not.toBeNull();
  });

  test("Read now posts to the calendar's own route, the one the server serves", () => {
    expect(HOLIDAY_CALENDAR_API_PATH).toBe(
      new HolidayCalendar().crudApiPath?.toString(),
    );
    expect(getHolidayCalendarReadNowPath(new ObjectID(DENMARK))).toBe(
      `/holiday-calendar/${DENMARK}/read-now`,
    );
  });
});

describe("a holiday's days, as its calendar's page lists them", () => {
  test("one day is that day, wherever the reader is", () => {
    const text: string = getHolidayDatesText({
      startsOn: "2026-12-25",
      endsOn: "2026-12-25",
      translator: english,
    });

    expect(text).toContain("25");
    expect(text).toContain("2026");
    // Neither the day before nor the day after: "2026" holds no day.
    expect(text).not.toMatch(/\b2[46]\b/);
  });

  test("several days are a range from the first to the last", () => {
    const text: string = getHolidayDatesText({
      startsOn: "2026-12-24",
      endsOn: "2026-12-26",
      translator: english,
    });

    expect(text).toContain("24");
    expect(text).toContain("26");
    expect(text).toContain("2026");
  });

  test("a last day that is not a date reads as one day; a first that is not, says so", () => {
    expect(
      getHolidayDatesText({
        startsOn: "2026-12-25",
        endsOn: "",
        translator: english,
      }),
    ).toBe(
      getHolidayDatesText({
        startsOn: "2026-12-25",
        endsOn: "2026-12-25",
        translator: english,
      }),
    );
    expect(
      getHolidayDatesText({
        startsOn: "Christmas",
        endsOn: "2026-12-25",
        translator: english,
      }),
    ).toBe("Not a date");
  });
});
