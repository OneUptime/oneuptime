/** @timezone UTC */

import "@testing-library/jest-dom";
import { afterEach, beforeAll, describe, expect, test } from "@jest/globals";
import { cleanup, render } from "@testing-library/react";
import fs from "fs";
import path from "path";
import { createInstance, i18n } from "i18next";
import React from "react";
import { I18nextProvider } from "react-i18next";
import CalendarElement, {
  DefaultCalendarView,
} from "../../../../UI/Components/Calendar/Calendar";
import CalendarEventTitle, {
  CALENDAR_EVENT_TITLE_CLASS_NAME,
} from "../../../../UI/Components/Calendar/CalendarEventTitle";
import CalendarEvent from "../../../../Types/Calendar/CalendarEvent";

/*
 * A CALENDAR BLOCK'S TITLE READS THE WAY IT IS WRITTEN.
 *
 * A month's day is narrow, and a block's title is cut short to it. On a
 * Persian page an English title - a maintenance event, a person on call -
 * was cut at its start ("...rade" for "Database upgrade"): the block's words
 * read right to left, as the page's do, and a line ends at the left. A title
 * that reads the other way from the page now has a dir of its own
 * (CalendarEventTitle), so it loses its end. And every block's words start
 * where the page's lines do: react-big-calendar's own text-align: left put a
 * Persian title at the left of its block.
 *
 * jsdom applies no styles: the dir is read here, and the rules from
 * Calendar.css; Chromium's half is the ReadingDirection browser suite ("a
 * narrow month's events").
 */

const ENGLISH_TITLE: string = "Database upgrade";
const PERSIAN_TITLE: string = "به‌روزرسانی سرور پایگاه داده";

// A run of white space: the stylesheet is read with each run as one space.
const WHITESPACE_RUN_REGEX: RegExp = /\s+/g;

// Calendar.css, as one line: Prettier breaks a long selector where it likes.
const CALENDAR_CSS: string = fs
  .readFileSync(
    path.resolve(__dirname, "../../../../UI/Components/Calendar/Calendar.css"),
    "utf8",
  )
  .replace(WHITESPACE_RUN_REGEX, " ");

const instances: Record<string, i18n> = {};

beforeAll(async () => {
  for (const language of ["en", "de", "fa"]) {
    const instance: i18n = createInstance();

    await instance.init({
      lng: language,
      fallbackLng: "en",
      resources: { en: { translation: {} }, fa: { translation: {} } },
      interpolation: { escapeValue: false },
      keySeparator: false,
      nsSeparator: false,
    });

    instances[language] = instance;
  }
});

afterEach(() => {
  cleanup();
});

function october(day: number, hour: number): Date {
  return new Date(Date.UTC(2026, 9, day, hour, 0, 0));
}

const EVENTS: Array<CalendarEvent> = [
  {
    id: 1,
    title: ENGLISH_TITLE,
    start: october(14, 9),
    end: october(14, 11),
  },
  {
    id: 2,
    title: PERSIAN_TITLE,
    start: october(15, 9),
    end: october(15, 11),
  },
];

function drawCalendar(
  language: string,
  view: DefaultCalendarView,
): HTMLElement {
  return render(
    <I18nextProvider i18n={instances[language]!}>
      <CalendarElement
        events={EVENTS}
        defaultDate={october(14, 12)}
        defaultCalendarView={view}
        views={[DefaultCalendarView.Month, DefaultCalendarView.Week]}
        onRangeChange={() => {}}
      />
    </I18nextProvider>,
  ).container;
}

// The title in the block that shows it, and nothing else of the block.
function titleIn(container: HTMLElement, title: string): HTMLElement {
  const found: Array<HTMLElement> = Array.from(
    container.querySelectorAll<HTMLElement>(
      `.rbc-event .${CALENDAR_EVENT_TITLE_CLASS_NAME}`,
    ),
  ).filter((element: HTMLElement): boolean => {
    return element.textContent === title;
  });

  expect({ title, drawn: found.length }).toEqual({ title, drawn: 1 });

  return found[0]!;
}

// The dir a title has on a page in `language`; null when it has none.
function directionOf(title: string, language: string): string | null {
  const { container } = render(
    <I18nextProvider i18n={instances[language]!}>
      <CalendarEventTitle title={title} />
    </I18nextProvider>,
  );
  const direction: string | null = container
    .querySelector(`.${CALENDAR_EVENT_TITLE_CLASS_NAME}`)!
    .getAttribute("dir");

  cleanup();

  return direction;
}

describe("CalendarEventTitle", () => {
  test("says the way a title reads only where that is not the page's", () => {
    expect(directionOf(ENGLISH_TITLE, "fa")).toBe("ltr");
    expect(directionOf(PERSIAN_TITLE, "en")).toBe("rtl");
    expect(directionOf(PERSIAN_TITLE, "fa")).toBeNull();
    expect(directionOf(ENGLISH_TITLE, "en")).toBeNull();
    expect(directionOf(ENGLISH_TITLE, "de")).toBeNull();
  });

  test("a title with no letters reads as the page does", () => {
    expect(directionOf("2026-10-14 09:00", "fa")).toBeNull();
    expect(directionOf("", "fa")).toBeNull();
  });
});

describe.each([DefaultCalendarView.Month, DefaultCalendarView.Week])(
  "a %s's blocks",
  (view: DefaultCalendarView) => {
    test("on a Persian page an English title reads left to right, a Persian one as the page does", () => {
      const container: HTMLElement = drawCalendar("fa", view);

      expect(titleIn(container, ENGLISH_TITLE)).toHaveAttribute("dir", "ltr");
      expect(titleIn(container, PERSIAN_TITLE)).not.toHaveAttribute("dir");
    });

    test("on an English page a Persian title reads right to left, an English one as the page does", () => {
      const container: HTMLElement = drawCalendar("en", view);

      expect(titleIn(container, ENGLISH_TITLE)).not.toHaveAttribute("dir");
      expect(titleIn(container, PERSIAN_TITLE)).toHaveAttribute("dir", "rtl");
    });
  },
);

describe("Calendar.css", () => {
  test("a title with a dir of its own is as wide as its words, so it starts where the page's lines do", () => {
    const rule: string =
      CALENDAR_CSS.split(
        `.${CALENDAR_EVENT_TITLE_CLASS_NAME}[dir] {`,
      )[1]?.split("}")[0] || "";

    expect(rule).toContain("inline-size: fit-content;");
    // ...and no wider than its block, where it is cut at its own end.
    expect(rule).toContain("max-inline-size: 100%;");
  });

  test("starts every block's words where the page's lines do", () => {
    const blockRule: string =
      CALENDAR_CSS.split(
        ".oneuptime-calendar .rbc-event, .oneuptime-calendar .rbc-day-slot .rbc-background-event {",
      )[1]?.split("}")[0] || "";
    const overlayRule: string =
      CALENDAR_CSS.split(".rbc-overlay .rbc-event {")[1]?.split("}")[0] || "";

    expect(blockRule).toContain("text-align: start;");
    expect(overlayRule).toContain("text-align: start;");
  });
});
