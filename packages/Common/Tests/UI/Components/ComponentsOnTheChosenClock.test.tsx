/** @timezone UTC */

import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import * as React from "react";
import moment from "moment-timezone";
import { Formats, momentLocalizer } from "react-big-calendar";
import TableDate, {
  TABLE_DATE_TEST_ID,
} from "../../../UI/Components/Table/TableDate";
import TimePicker from "../../../UI/Components/TimePicker/TimePicker";
import { getCalendarFormats } from "../../../UI/Components/Calendar/Calendar";
import XAxisUtil from "../../../UI/Components/Charts/Utils/XAxis";
import {
  formatFeedTime,
  getFeedClock,
} from "../../../UI/Components/Feed/FeedTime";
import { formatNextRun } from "../../../UI/Components/Workflow/CronScheduleField";
import {
  DashboardDateTime,
  getDashboardDateTime,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Utils/DashboardDateTime";
import { describeReplayUserSession } from "../../../../App/FeatureSet/Dashboard/src/Components/SessionReplay/ReplayUserSessions";
import OneUptimeDate from "../../../Types/Date";
import {
  forgetRememberedDateTexts,
  setDateDisplayLanguage,
} from "../../../Types/DateLanguage";
import Timezone from "../../../Types/Timezone";
import { ClockFormat } from "../../../Types/UserClock";

/*
 * REAL COMPONENTS ON THE CLOCK THE READER CHOSE (#10304).
 *
 * A person's 12- or 24-hour clock (User Settings > Time Format) is handed
 * to OneUptimeDate once (setUserClock), and each component that draws a
 * time draws it on that clock: a table's date and its tooltip, a time
 * picker's AM and PM, a chart's time axis, a calendar's hours and a feed's
 * times. On Automatic each draws what it always drew: the browser's clock
 * (this runtime's en-US: 12-hour), and the chart axis its compact 24-hour
 * one.
 */

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, opts?: { defaultValue?: string }): string => {
          return opts?.defaultValue ?? key;
        },
        i18n: { language: "en" },
      };
    },
  };
});

// 7 October 2026, 13:05 UTC: 14:05 in London (BST).
const AFTERNOON_ISO: string = "2026-10-07T13:05:00.000Z";
const AFTERNOON: Date = new Date(AFTERNOON_ISO);

const ANY_SPACE: RegExp = /\s/g;

const spaced: (text: string) => string = (text: string): string => {
  return text.replace(ANY_SPACE, " ");
};

const localizer: ReturnType<typeof momentLocalizer> = momentLocalizer(moment);

// A calendar's time gutter, as react-big-calendar writes it.
const gutterOf: (formats: Formats, date: Date) => string = (
  formats: Formats,
  date: Date,
): string => {
  const shape: unknown = formats.timeGutterFormat;

  if (typeof shape === "string") {
    return spaced(localizer.format(date, shape, "en"));
  }

  return spaced(
    (
      shape as (
        date: Date,
        culture?: string,
        local?: typeof localizer,
      ) => string
    )(date, "en", localizer),
  );
};

beforeEach(() => {
  OneUptimeDate.setUserTimezone(Timezone.EuropeLondon);
  // "This year" is 2026 here, whenever the suite runs.
  jest
    .spyOn(OneUptimeDate, "getCurrentDate")
    .mockReturnValue(new Date("2026-10-22T06:25:00Z"));
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  OneUptimeDate.setUserClock(null);
  OneUptimeDate.setUserTimezone(null);
  setDateDisplayLanguage(null);
  forgetRememberedDateTexts();
});

interface Setting {
  name: string;
  clock: ClockFormat | null;
  // A table's cell and its tooltip.
  cell: string;
  tooltip: string;
  // The time picker shows AM and PM.
  hasDayPeriods: boolean;
  // A chart's time axis: an hour's window, then a week's.
  minuteTick: string;
  hourTick: string;
  // The hours down a calendar's side, at 8 in the morning.
  calendarHour: string;
  // A workflow schedule's next run, at 9 in the morning UTC.
  nextRun: string;
  // A dashboard widget's timestamp, and its hover title.
  widgetLabel: string;
  widgetTitle: string;
  // When a session replay started, under its age.
  replayStart: string;
}

const SETTINGS: ReadonlyArray<Setting> = [
  {
    name: "Automatic, on this 12-hour browser",
    clock: null,
    cell: "Oct 7, 2:05 PM",
    tooltip: "Oct 7, 2026, 2:05 PM BST",
    hasDayPeriods: true,
    minuteTick: "14:05",
    hourTick: "07 Oct, 14:00",
    calendarHour: "8:00 AM",
    nextRun: "Mon, Oct 26, 2026, 09:00 UTC",
    widgetLabel: "Oct 7, 2026 14:05",
    widgetTitle: "Oct 7, 2026, 14:05:00 BST",
    replayStart: "Oct 7, 2026, 14:05:00 BST",
  },
  {
    name: "12-hour",
    clock: ClockFormat.TwelveHour,
    cell: "Oct 7, 2:05 PM",
    tooltip: "Oct 7, 2026, 2:05 PM BST",
    hasDayPeriods: true,
    minuteTick: "2:05 PM",
    hourTick: "07 Oct, 2:00 PM",
    calendarHour: "8:00 AM",
    nextRun: "Mon, Oct 26, 2026, 9:00 AM UTC",
    widgetLabel: "Oct 7, 2026 2:05 PM",
    widgetTitle: "Oct 7, 2026, 2:05:00 PM BST",
    replayStart: "Oct 7, 2026, 2:05:00 PM BST",
  },
  {
    name: "24-hour",
    clock: ClockFormat.TwentyFourHour,
    cell: "Oct 7, 14:05",
    tooltip: "Oct 7, 2026, 14:05 BST",
    hasDayPeriods: false,
    minuteTick: "14:05",
    hourTick: "07 Oct, 14:00",
    calendarHour: "08:00",
    nextRun: "Mon, Oct 26, 2026, 09:00 UTC",
    widgetLabel: "Oct 7, 2026 14:05",
    widgetTitle: "Oct 7, 2026, 14:05:00 BST",
    replayStart: "Oct 7, 2026, 14:05:00 BST",
  },
];

describe.each(SETTINGS)("on $name", (setting: Setting) => {
  beforeEach(() => {
    OneUptimeDate.setUserClock(setting.clock);
  });

  test("a table's date reads on it, in the cell and under the pointer", () => {
    render(<TableDate value={AFTERNOON_ISO} />);

    const time: HTMLElement = screen.getByTestId(TABLE_DATE_TEST_ID);

    expect(spaced(time.textContent || "")).toBe(setting.cell);
    expect(spaced(time.getAttribute("title") || "")).toBe(setting.tooltip);
  });

  test("a time picker offers AM and PM only on a 12-hour clock", () => {
    render(<TimePicker value={AFTERNOON_ISO} dataTestId="time-picker" />);

    expect(screen.getByLabelText("Hours")).toHaveValue(
      setting.hasDayPeriods ? "02" : "14",
    );

    if (setting.hasDayPeriods) {
      expect(screen.getByRole("group", { name: "AM or PM" })).toBeVisible();
      expect(screen.getByText("PM")).toBeInTheDocument();
    } else {
      expect(screen.queryByRole("group", { name: "AM or PM" })).toBeNull();
      expect(screen.queryByText("PM")).toBeNull();
    }
  });

  test("a chart's time axis labels its ticks on it", () => {
    const minuteTicks: (value: Date) => string = XAxisUtil.getFormatter({
      xAxisMin: new Date("2026-10-07T12:30:00.000Z"),
      xAxisMax: new Date("2026-10-07T13:30:00.000Z"),
    });
    const hourTicks: (value: Date) => string = XAxisUtil.getFormatter({
      xAxisMin: new Date("2026-10-02T13:00:00.000Z"),
      xAxisMax: new Date("2026-10-08T13:00:00.000Z"),
    });

    expect(spaced(minuteTicks(AFTERNOON))).toBe(setting.minuteTick);
    expect(spaced(hourTicks(AFTERNOON))).toBe(setting.hourTick);
  });

  test("a calendar writes its hours on it", () => {
    expect(
      gutterOf(getCalendarFormats("en"), new Date(2026, 9, 15, 8, 0)),
    ).toBe(setting.calendarHour);
  });

  test("a workflow schedule's next run reads on it", () => {
    expect(
      spaced(formatNextRun(new Date("2026-10-26T09:00:00.000Z"), "en")),
    ).toBe(setting.nextRun);
  });

  test("a dashboard widget's timestamp and its hover title read on it, alike", () => {
    const written: DashboardDateTime = getDashboardDateTime(AFTERNOON);

    expect(spaced(written.label)).toBe(setting.widgetLabel);
    expect(spaced(written.title)).toBe(setting.widgetTitle);
  });

  test("a session replay's start reads on it", () => {
    expect(
      spaced(
        describeReplayUserSession(
          {
            sessionId: "session-1",
            startTimeUnixMs: AFTERNOON.getTime(),
            durationMs: 60_000,
            entryUrl: "https://example.com/checkout",
            browserName: "Firefox",
            deviceType: "desktop",
            hasError: false,
            errorCount: 0,
            isFinalized: true,
            identifiedUserKey: "",
            visitorId: "visitor-1",
            identifiedUserLabel: null,
          },
          AFTERNOON.getTime() + 60 * 60 * 1000,
        ).absolute,
      ),
    ).toBe(setting.replayStart);
  });

  test("a feed writes its times on it", () => {
    const time: string = spaced(
      formatFeedTime(AFTERNOON, getFeedClock({ language: "en" })),
    );

    expect(time).toBe(setting.hasDayPeriods ? "2:05 PM" : "14:05");
  });
});

describe("in another language", () => {
  test("German: a table's date reads 2:05 PM once 12-hour is chosen, 14:05 once 24-hour is", () => {
    setDateDisplayLanguage("de");

    OneUptimeDate.setUserClock(ClockFormat.TwelveHour);
    render(<TableDate value={AFTERNOON_ISO} />);
    expect(
      spaced(screen.getByTestId(TABLE_DATE_TEST_ID).textContent || ""),
    ).toBe("7. Okt., 2:05 PM");
    cleanup();

    OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);
    render(<TableDate value={AFTERNOON_ISO} />);
    expect(
      spaced(screen.getByTestId(TABLE_DATE_TEST_ID).textContent || ""),
    ).toBe("7. Okt., 14:05");
  });

  test("a German calendar on a 12-hour clock writes 8:00 AM, on a 24-hour one 08:00", () => {
    OneUptimeDate.setUserClock(ClockFormat.TwelveHour);
    expect(
      gutterOf(getCalendarFormats("de"), new Date(2026, 9, 15, 8, 0)),
    ).toBe("8:00 AM");

    OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);
    expect(
      gutterOf(getCalendarFormats("de"), new Date(2026, 9, 15, 8, 0)),
    ).toBe("08:00");
  });

  test("Arabic, right to left: a feed's time takes its afternoon word on 12-hour, none on 24-hour", () => {
    OneUptimeDate.setUserClock(ClockFormat.TwelveHour);
    expect(
      spaced(formatFeedTime(AFTERNOON, getFeedClock({ language: "ar" }))),
    ).toBe("2:05 م");

    OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);
    expect(
      spaced(formatFeedTime(AFTERNOON, getFeedClock({ language: "ar" }))),
    ).toBe("14:05");
  });

  test("Persian, right to left: its own digits and its afternoon word on a 12-hour clock", () => {
    OneUptimeDate.setUserClock(ClockFormat.TwelveHour);
    expect(
      spaced(formatFeedTime(AFTERNOON, getFeedClock({ language: "fa" }))),
    ).toBe("۲:۰۵ ب.ظ.");

    OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);
    expect(
      spaced(formatFeedTime(AFTERNOON, getFeedClock({ language: "fa" }))),
    ).toBe("۱۴:۰۵");
  });
});
