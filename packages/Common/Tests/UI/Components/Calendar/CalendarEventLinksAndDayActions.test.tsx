/** @timezone UTC */

import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import {
  cleanup,
  fireEvent,
  render,
  RenderResult,
  screen,
  within,
} from "@testing-library/react";
import fs from "fs";
import path from "path";
import React, { ReactElement } from "react";
import { DateRange, Formats, Messages } from "react-big-calendar";
import CalendarElement, {
  DefaultCalendarView,
  getCalendarFormats,
  getCalendarMessages,
} from "../../../../UI/Components/Calendar/Calendar";
import { CALENDAR_VIEW_SWITCH_TEST_ID } from "../../../../UI/Components/Calendar/CalendarToolbar";
import CalendarEvent from "../../../../Types/Calendar/CalendarEvent";
import { createTranslator } from "../../../../UI/Utils/TranslateTemplate";

/*
 * What the scheduled maintenance calendar asks of the shared calendar,
 * beyond what the on-call schedules use: the views its toolbar offers, an
 * event's block that is a link a keyboard reaches (react-big-calendar draws
 * the block as a div), a click on a block, an action beside a day's number
 * (schedule maintenance on that day), and the toolbar's words in the
 * reader's language.
 */

const OCTOBER: number = 9;

function october(day: number, hour: number): Date {
  return new Date(Date.UTC(2026, OCTOBER, day, hour, 0, 0));
}

const EVENT: CalendarEvent = {
  id: 1,
  title: "Database upgrade",
  start: october(20, 22),
  end: october(20, 23),
};

afterEach(() => {
  cleanup();
});

function renderMonth(props: {
  onEventClick?: (event: CalendarEvent) => void;
  renderEventContent?: (event: CalendarEvent) => ReactElement;
  renderDayAction?: (date: Date) => ReactElement | null;
  views?: Array<DefaultCalendarView>;
}): void {
  render(
    <CalendarElement
      events={[EVENT]}
      defaultDate={october(15, 10)}
      defaultCalendarView={DefaultCalendarView.Month}
      onRangeChange={() => {}}
      {...props}
    />,
  );
}

describe("Calendar: the views the toolbar offers", () => {
  function viewSwitch(): HTMLElement {
    return screen.getByTestId(CALENDAR_VIEW_SWITCH_TEST_ID);
  }

  test("only the views asked for, in their order", () => {
    renderMonth({
      views: [
        DefaultCalendarView.Month,
        DefaultCalendarView.Week,
        DefaultCalendarView.Day,
      ],
    });

    const viewButtons: Array<string> = within(viewSwitch())
      .getAllByRole("button")
      .map((button: HTMLElement) => {
        return button.textContent || "";
      });

    expect(viewButtons).toEqual(["Month", "Week", "Day"]);
  });

  test("every view when none is asked for, as before", () => {
    renderMonth({});

    expect(within(viewSwitch()).getByText("Agenda")).toBeInTheDocument();
  });
});

describe("Calendar: an event's block", () => {
  test("shows what the caller renders - a link a keyboard reaches - instead of the bare title", () => {
    renderMonth({
      renderEventContent: (event: CalendarEvent) => {
        return (
          <a href={`/events/${event.id}`} data-testid="event-link">
            {event.title}
          </a>
        );
      },
    });

    const eventLink: HTMLElement = screen.getByTestId("event-link");

    expect(eventLink).toHaveAttribute("href", "/events/1");
    expect(eventLink).toHaveTextContent("Database upgrade");
    expect(eventLink.closest(".rbc-event")).not.toBeNull();
  });

  test("a click on the block reaches the caller with its event", () => {
    const onEventClick: Mock<(event: CalendarEvent) => void> =
      jest.fn<(event: CalendarEvent) => void>();

    renderMonth({ onEventClick });

    fireEvent.click(document.querySelector(".rbc-event") as HTMLElement);

    expect(onEventClick).toHaveBeenCalledTimes(1);
    expect(onEventClick.mock.calls[0]![0]!.title).toBe("Database upgrade");
  });

  /*
   * A page that draws its blocks with a new function on each render - the
   * maintenance calendar's, marking the event whose summary is open - has
   * each block drawn again where it is, never remounted: the summary is
   * anchored to the button it was opened from, and was left on a button
   * that had gone from the page, drawn but hidden (#12093).
   */
  test("drawn with a new function, a block is drawn again in place, not remounted", () => {
    const events: Array<CalendarEvent> = [EVENT];

    const drawnWith: (
      isExpanded: boolean,
    ) => (event: CalendarEvent) => ReactElement = (
      isExpanded: boolean,
    ): ((event: CalendarEvent) => ReactElement) => {
      const drawEvent: (event: CalendarEvent) => ReactElement = (
        event: CalendarEvent,
      ): ReactElement => {
        return (
          <button
            type="button"
            data-testid="event-button"
            aria-expanded={isExpanded}
          >
            {event.title}
          </button>
        );
      };

      return drawEvent;
    };

    const calendarDrawnWith: (isExpanded: boolean) => ReactElement = (
      isExpanded: boolean,
    ): ReactElement => {
      return (
        <CalendarElement
          events={events}
          defaultDate={october(15, 10)}
          defaultCalendarView={DefaultCalendarView.Month}
          onRangeChange={() => {}}
          renderEventContent={drawnWith(isExpanded)}
        />
      );
    };

    const view: RenderResult = render(calendarDrawnWith(false));
    const before: HTMLElement = screen.getByTestId("event-button");

    expect(before).toHaveAttribute("aria-expanded", "false");

    view.rerender(calendarDrawnWith(true));

    const after: HTMLElement = screen.getByTestId("event-button");

    expect(after).toBe(before);
    expect(before.isConnected).toBe(true);
    expect(after).toHaveAttribute("aria-expanded", "true");
  });
});

describe("Calendar: an action beside a day's number", () => {
  test("each day of the month gets the caller's action; days of the months around it do not", () => {
    const askedFor: Array<string> = [];

    renderMonth({
      renderDayAction: (date: Date) => {
        askedFor.push(date.toISOString().slice(0, 10));

        return (
          <button type="button" data-testid="day-action">
            +
          </button>
        );
      },
    });

    expect(screen.getAllByTestId("day-action")).toHaveLength(31);
    expect(askedFor[0]).toBe("2026-10-01");
    expect(askedFor[askedFor.length - 1]).toBe("2026-10-31");
  });

  test("the day's number still opens the day, beside the action", () => {
    renderMonth({
      renderDayAction: () => {
        return <span data-testid="day-action">+</span>;
      },
    });

    const header: HTMLElement = screen.getAllByTestId("day-action")[0]!
      .parentElement as HTMLElement;

    expect(header).toHaveClass("oneuptime-calendar-date-header");
    // The first of the month, as a calendar writes it: "1", not "01".
    expect(within(header).getByRole("button")).toHaveTextContent(/^1$/);
  });

  test("a day the caller gives no action to has its number alone", () => {
    renderMonth({
      renderDayAction: (date: Date) => {
        return date.getUTCDate() === 15 ? (
          <span data-testid="day-action">+</span>
        ) : null;
      },
    });

    expect(screen.getAllByTestId("day-action")).toHaveLength(1);
  });
});

describe("Calendar: the toolbar's words in the reader's language", () => {
  const german: Record<string, string> = JSON.parse(
    fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../../App/FeatureSet/Dashboard/src/Locales/de.json",
      ),
      "utf8",
    ),
  ) as Record<string, string>;

  const messages: Messages<CalendarEvent> = getCalendarMessages(
    createTranslator((key: string): string | undefined => {
      return german[key];
    }, "de"),
  );

  test("every word react-big-calendar would otherwise write in English", () => {
    expect(messages.today).toBe(german["Today"]);
    expect(messages.month).toBe(german["Month"]);
    expect(messages.week).toBe(german["Week"]);
    expect(messages.day).toBe(german["Day"]);
    expect(messages.allDay).toBe("Ganztägig");
    expect(messages.noEventsInRange).toBe(
      "In diesem Zeitraum gibt es keine Ereignisse.",
    );

    for (const word of [
      messages.today,
      messages.previous,
      messages.next,
      messages.month,
      messages.week,
      messages.day,
      messages.agenda,
      messages.allDay,
      messages.noEventsInRange,
    ]) {
      expect(typeof word).toBe("string");
      expect((word as string).length).toBeGreaterThan(0);
    }
  });

  test("+N more of a full day, in the form the count takes", () => {
    const showMore: (
      count: number,
      remaining: Array<CalendarEvent>,
      events: Array<CalendarEvent>,
    ) => string = messages.showMore as unknown as (
      count: number,
      remaining: Array<CalendarEvent>,
      events: Array<CalendarEvent>,
    ) => string;

    expect(showMore(3, [], [])).toBe("+3 weitere");
    expect(showMore(1, [], [])).toBe("+1 weiteres");
  });

  test("English without a translation", () => {
    const english: Messages<CalendarEvent> = getCalendarMessages(
      createTranslator(undefined),
    );

    expect(english.today).toBe("Today");
    expect(english.noEventsInRange).toBe("There are no events in this range.");
    expect((english.showMore as unknown as (count: number) => string)(2)).toBe(
      "+2 more",
    );
  });
});

describe("Calendar: the dates and times in the reader's language", () => {
  const THURSDAY: Date = new Date(2026, 9, 15, 10, 20);

  function format(formats: Formats, name: keyof Formats, date: Date): string {
    return (formats[name] as (date: Date) => string)(date);
  }

  function formatRange(
    formats: Formats,
    name: keyof Formats,
    range: DateRange,
  ): string {
    // A time is in one piece: the spaces inside it are no-break ones.
    return (formats[name] as (range: DateRange) => string)(range).replace(
      /\u00A0/g,
      " ",
    );
  }

  /*
   * English keeps react-big-calendar's own wording, but for the day's
   * number: "1", as every wall and phone calendar writes it, where the
   * library writes "01" - and so wrote Persian "۰۱" - and for its times,
   * on the reader's clock (#7651) where the library's "LT" was always a
   * 12-hour one. One set of formats per clock.
   */
  test("English keeps react-big-calendar's own wording, its day numbers without a leading zero", () => {
    const english: Formats = getCalendarFormats("en", true);

    expect(Object.keys(english)).toEqual([
      "dateFormat",
      "dayFormat",
      "timeGutterFormat",
      "agendaTimeFormat",
      "agendaTimeRangeFormat",
      "eventTimeRangeFormat",
      "selectRangeFormat",
      "eventTimeRangeStartFormat",
      "eventTimeRangeEndFormat",
    ]);
    // Moment's formats: the day of the month, and that day beside its name.
    expect(english.dateFormat).toBe("D");
    expect(english.dayFormat).toBe("D ddd");
    expect(getCalendarFormats(undefined, true)).toBe(english);
    expect(getCalendarFormats("en-GB", true)).toBe(english);
    expect(getCalendarFormats("en", false)).not.toBe(english);
    expect(getCalendarFormats("en", false)).toBe(
      getCalendarFormats("en-US", false),
    );
  });

  test("German: the month, the day names and the hours as a German reader writes them", () => {
    const german: Formats = getCalendarFormats("de", false);

    expect(format(german, "monthHeaderFormat", THURSDAY)).toBe("Oktober 2026");
    expect(format(german, "weekdayFormat", THURSDAY)).toBe("Do");
    expect(format(german, "timeGutterFormat", THURSDAY)).toBe("10:20");
    expect(
      formatRange(german, "eventTimeRangeFormat", {
        start: THURSDAY,
        end: new Date(2026, 9, 15, 13, 0),
      }),
    ).toBe("10:20 – 13:00");
    expect(
      formatRange(german, "dayRangeHeaderFormat", {
        start: new Date(2026, 9, 11),
        end: new Date(2026, 9, 17),
      }),
    ).toBe("11. Oktober – 17. Oktober");
  });

  test("a block that ends at the midnight closing its day still says so", () => {
    const german: Formats = getCalendarFormats("de", false);

    expect(
      formatRange(german, "eventTimeRangeStartFormat", {
        start: new Date(2026, 9, 15, 19, 26),
        end: new Date(2026, 9, 16, 0, 0),
      }),
    ).toBe("19:26 – 00:00");
    expect(
      formatRange(german, "eventTimeRangeStartFormat", {
        start: new Date(2026, 9, 15, 19, 26),
        end: new Date(2026, 9, 17, 3, 0),
      }),
    ).toBe("19:26 – ");
  });

  test("Persian names the Gregorian month the grid shows, in Persian digits as every date on the page", () => {
    const persian: Formats = getCalendarFormats("fa");
    const month: string = format(persian, "monthHeaderFormat", THURSDAY);

    // October, not the Solar Hijri month (Mehr) a Persian date names by default.
    expect(month).toContain("۲۰۲۶");
    expect(month).not.toContain("2026");
    expect(month).toContain("اکتبر");
    expect(month).not.toContain("مهر");

    // The grid's day numbers and its hours, in the same digits.
    expect(format(persian, "dateFormat", THURSDAY)).toBe("۱۵");
    expect(format(persian, "dateFormat", new Date(2026, 9, 1))).toBe("۱");
    // The day beside its name above a week's columns: no leading zero either.
    expect(format(persian, "dayFormat", new Date(2026, 9, 1))).toContain("۱");
    expect(format(persian, "dayFormat", new Date(2026, 9, 1))).not.toContain(
      "۰",
    );
    expect(format(persian, "timeGutterFormat", THURSDAY)).toContain("۱۰:۲۰");
  });

  test("German writes the grid's day numbers as the English grid does, without a leading zero", () => {
    expect(
      format(getCalendarFormats("de"), "dateFormat", new Date(2026, 9, 1)),
    ).toBe("1");
    expect(
      format(getCalendarFormats("de"), "dateFormat", new Date(2026, 9, 15)),
    ).toBe("15");
  });

  test("a language Intl does not know falls back to English words", () => {
    expect(
      format(
        getCalendarFormats("xx-not-a-language-tag-"),
        "monthHeaderFormat",
        THURSDAY,
      ),
    ).toBe("October 2026");
  });
});
