/** @timezone UTC */

import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { cleanup, render } from "@testing-library/react";
import fs from "fs";
import path from "path";
import React, { ReactElement } from "react";
import CalendarElement, {
  DefaultCalendarView,
} from "../../../../UI/Components/Calendar/Calendar";
import CalendarEventTitle, {
  CALENDAR_EVENT_MARKER_CLASS_NAME,
  CALENDAR_EVENT_NAME_CLASS_NAME,
  CALENDAR_EVENT_SUBTITLE_CLASS_NAME,
  CALENDAR_EVENT_TITLE_CLASS_NAME,
  CALENDAR_EVENT_TITLE_WITH_SUBTITLE_CLASS_NAME,
} from "../../../../UI/Components/Calendar/CalendarEventTitle";
import CalendarEvent from "../../../../Types/Calendar/CalendarEvent";

/*
 * WHAT A CALENDAR'S BLOCK SAYS, AND HOW MUCH OF IT (#16338).
 *
 * "Alexandra Papadop..." stood over a block that was empty to the end of her
 * shift: a block's words had one line, whatever its height. In a week and a
 * day they now run on for as many lines as the block has room for, and are
 * cut only where it is full. A block about two people says so in two lines:
 * its title, and under it a subtitle ("for Alice Archer").
 *
 * jsdom lays nothing out: what is drawn is read here, and the rules from
 * Calendar.css. How the lines fall in Chromium is the OnCallPersonColors
 * browser suite's (OnCallCalendarNames.spec.ts).
 */

const LONG_NAME: string = "Alexandra Papadopoulos-Whitfield";
const PERSIAN_NAME: string = "شیرین محمدی‌نژاد";

function october(day: number, hour: number): Date {
  return new Date(Date.UTC(2026, 9, day, hour, 0, 0));
}

afterEach(() => {
  cleanup();
});

describe("CalendarEventTitle", () => {
  test("a title alone is its words and nothing else", () => {
    const { container } = render(<CalendarEventTitle title={LONG_NAME} />);

    expect(container.children).toHaveLength(1);

    const title: Element = container.children[0]!;

    expect(title).toHaveClass(CALENDAR_EVENT_TITLE_CLASS_NAME);
    expect(title).not.toHaveClass(
      CALENDAR_EVENT_TITLE_WITH_SUBTITLE_CLASS_NAME,
    );
    // The words in a piece of their own, which the current time's line passes behind.
    expect(title.innerHTML).toBe(`<span>${LONG_NAME}</span>`);
  });

  test("with a subtitle it is one line of text, a space between its pieces: read, copied and found as a sentence", () => {
    const { container } = render(
      <CalendarEventTitle
        title="Bobby Banks"
        marker="⇄"
        subtitle={<span>for Alice Archer</span>}
      />,
    );

    expect(container.textContent).toBe("⇄ Bobby Banks for Alice Archer");
    expect(container.children[0]).toHaveClass(
      CALENDAR_EVENT_TITLE_CLASS_NAME,
      CALENDAR_EVENT_TITLE_WITH_SUBTITLE_CLASS_NAME,
    );
  });

  test("the title comes before its subtitle, and the marker before both", () => {
    const { container } = render(
      <CalendarEventTitle
        title="Bobby Banks"
        marker="⇄"
        subtitle={<span>for Alice Archer</span>}
      />,
    );
    const pieces: Array<string> = Array.from(
      container.children[0]!.children,
    ).map((piece: Element): string => {
      return piece.className;
    });

    expect(pieces).toEqual([
      CALENDAR_EVENT_NAME_CLASS_NAME,
      CALENDAR_EVENT_SUBTITLE_CLASS_NAME,
    ]);
    expect(
      container.querySelector(`.${CALENDAR_EVENT_NAME_CLASS_NAME}`)!
        .firstElementChild,
    ).toHaveClass(CALENDAR_EVENT_MARKER_CLASS_NAME);
  });

  test("the marker is for the eye alone: the subtitle says the same in words", () => {
    const { container } = render(
      <CalendarEventTitle
        title="Bobby Banks"
        marker="⇄"
        subtitle={<span>for Alice Archer</span>}
      />,
    );

    expect(
      container.querySelector(`.${CALENDAR_EVENT_MARKER_CLASS_NAME}`),
    ).toHaveAttribute("aria-hidden", "true");
  });

  test("a subtitle with no marker has no empty one", () => {
    const { container } = render(
      <CalendarEventTitle
        title="Bobby Banks"
        subtitle={<span>for Alice Archer</span>}
      />,
    );

    expect(container.textContent).toBe("Bobby Banks for Alice Archer");
    expect(
      container.querySelector(`.${CALENDAR_EVENT_MARKER_CLASS_NAME}`),
    ).toBeNull();
  });

  test("over a subtitle, the title is set apart and reads its own way", () => {
    const { container } = render(
      <CalendarEventTitle
        title={PERSIAN_NAME}
        marker="⇄"
        subtitle={<span>for Alice Archer</span>}
      />,
    );
    const name: HTMLElement | null = container.querySelector<HTMLElement>(
      `.${CALENDAR_EVENT_NAME_CLASS_NAME} > bdi`,
    );

    expect(name).toHaveTextContent(PERSIAN_NAME);
    expect(name).toHaveAttribute("dir", "rtl");
    // The two lines are the page's: they read as it does.
    expect(container.children[0]).not.toHaveAttribute("dir");
  });
});

describe("the calendar draws its blocks' titles with it", () => {
  const EVENTS: Array<CalendarEvent> = [
    {
      id: 1,
      title: LONG_NAME,
      start: october(14, 9),
      end: october(14, 17),
    },
    {
      id: 2,
      title: "Company holiday",
      start: october(14, 0),
      end: october(15, 0),
      allDay: true,
    },
  ];

  function draw(props: {
    view: DefaultCalendarView;
    renderEventContent?: (event: CalendarEvent) => ReactElement;
  }): HTMLElement {
    return render(
      <CalendarElement
        events={EVENTS}
        defaultDate={october(14, 12)}
        defaultCalendarView={props.view}
        onRangeChange={() => {}}
        renderEventContent={props.renderEventContent}
      />,
    ).container;
  }

  // Every title drawn, in the order the page has them.
  function titlesIn(container: HTMLElement): Array<string> {
    return Array.from(
      container.querySelectorAll(`.${CALENDAR_EVENT_TITLE_CLASS_NAME}`),
    ).map((title: Element): string => {
      return title.textContent || "";
    });
  }

  test.each([
    DefaultCalendarView.Month,
    DefaultCalendarView.Week,
    DefaultCalendarView.Day,
    DefaultCalendarView.Agenda,
  ])(
    "in a %s, the strip of all-day events included",
    (view: DefaultCalendarView) => {
      const container: HTMLElement = draw({ view });

      expect(titlesIn(container).sort()).toEqual(
        [LONG_NAME, "Company holiday"].sort(),
      );
    },
  );

  test("a page that draws its blocks itself puts it where it likes, and there is one title a block", () => {
    const container: HTMLElement = draw({
      view: DefaultCalendarView.Week,
      renderEventContent: (event: CalendarEvent): ReactElement => {
        return (
          <button type="button">
            <CalendarEventTitle title={event.title} />
          </button>
        );
      },
    });

    expect(titlesIn(container).sort()).toEqual(
      [LONG_NAME, "Company holiday"].sort(),
    );
    expect(
      container.querySelectorAll(`button .${CALENDAR_EVENT_TITLE_CLASS_NAME}`),
    ).toHaveLength(2);
  });

  /*
   * Each row used to be drawn as a block of its own (display: block, among
   * the event's styles): no cell stood under its column's heading, and a
   * day's second event started where the first one's date did.
   */
  test("the agenda's rows are rows of one table: a day's date stands beside all its events", () => {
    const rows: Array<HTMLElement> = Array.from(
      draw({ view: DefaultCalendarView.Agenda }).querySelectorAll<HTMLElement>(
        ".rbc-agenda-content tbody > tr",
      ),
    );

    expect(rows).toHaveLength(2);

    for (const row of rows) {
      expect(row.style.display).toBe("");
      // In its event's colour, as a block is.
      expect(row.style.backgroundColor).not.toBe("");
    }

    const dates: Array<HTMLTableCellElement> = rows.flatMap(
      (row: HTMLElement): Array<HTMLTableCellElement> => {
        return Array.from(
          row.querySelectorAll<HTMLTableCellElement>(".rbc-agenda-date-cell"),
        );
      },
    );

    expect(
      dates.map((date: HTMLTableCellElement): number => {
        return date.rowSpan;
      }),
    ).toEqual([2]);
  });

  /*
   * In a week and a day react-big-calendar's block is a button in the tab
   * order. Around a page's own button it was a stop before it, with nothing
   * to press: Tab went twice through every shift, and Enter on the first did
   * nothing.
   */
  describe.each([DefaultCalendarView.Week, DefaultCalendarView.Day])(
    "a keyboard in a %s",
    (view: DefaultCalendarView) => {
      function blockOf(container: HTMLElement, title: string): HTMLElement {
        const found: HTMLElement | undefined = Array.from(
          container.querySelectorAll<HTMLElement>(".rbc-day-slot .rbc-event"),
        ).find((block: HTMLElement): boolean => {
          return Boolean(block.textContent?.includes(title));
        });

        expect({ title, found: Boolean(found) }).toEqual({
          title,
          found: true,
        });

        return found!;
      }

      test("stops once on a block with a control of its own: on that control", () => {
        const container: HTMLElement = draw({
          view,
          renderEventContent: (event: CalendarEvent): ReactElement => {
            return (
              <button type="button">
                <CalendarEventTitle title={event.title} />
              </button>
            );
          },
        });
        const block: HTMLElement = blockOf(container, LONG_NAME);

        expect(block).toHaveAttribute("tabindex", "-1");
        // A button in a button is neither to a screen reader.
        expect(block).not.toHaveAttribute("role");
        expect(block.querySelectorAll("button")).toHaveLength(1);
      });

      test("stops on a block with none, as before", () => {
        const block: HTMLElement = blockOf(draw({ view }), LONG_NAME);

        expect(block).toHaveAttribute("tabindex", "0");
        expect(block).toHaveAttribute("role", "button");
      });
    },
  );
});

/*
 * How many lines a block's words have is said by its height, in steps: line
 * clamping takes a number, and CSS has no way to work one out from a length.
 * So the steps are checked as sums here. A step missing leaves lines of a
 * block empty under words that are cut short; one too many shows half a line.
 */
describe("Calendar.css: a block's lines", () => {
  const CALENDAR_CSS: string = fs.readFileSync(
    path.resolve(__dirname, "../../../../UI/Components/Calendar/Calendar.css"),
    "utf8",
  );

  // Its rules alone, on one line: Prettier breaks a selector where it likes.
  const CSS_ON_ONE_LINE: string = CALENDAR_CSS.replace(
    /\/\*[^]*?\*\//g,
    "",
  ).replace(/\s+/g, " ");

  // The rules written for a selector, outside of any query.
  function ruleOf(selector: string): string {
    return CSS_ON_ONE_LINE.split(`} ${selector} {`)[1]?.split("}")[0] || "";
  }

  function remOf(rule: string, property: string): number {
    const value: string | undefined = rule.match(
      new RegExp(`(?:^|[ ;])${property}: ([\\d.]+)rem;`),
    )?.[1];

    expect({ property, rule, found: value !== undefined }).toEqual({
      property,
      rule,
      found: true,
    });

    return Number(value);
  }

  interface Step {
    fromHeightInRem: number;
    lines: number;
  }

  const STEPS: Array<Step> = Array.from(
    CSS_ON_ONE_LINE.matchAll(
      /@container oneuptime-calendar-words \(height >= ([\d.]+)rem\)[^{]*\{ \.rbc-day-slot \.oneuptime-calendar-event-title \{[^}]*?-webkit-line-clamp: (\d+);/g,
    ),
  ).map((match: RegExpMatchArray): Step => {
    return { fromHeightInRem: Number(match[1]), lines: Number(match[2]) };
  });

  test("its time and its words have the line heights the steps are worked out from", () => {
    expect(
      remOf(
        ruleOf(".oneuptime-calendar .rbc-day-slot .rbc-event-label"),
        "line-height",
      ),
    ).toBe(0.875);
    expect(
      remOf(
        ruleOf(".oneuptime-calendar .rbc-day-slot .rbc-event-content"),
        "line-height",
      ),
    ).toBe(1);
    // The words measure what the time above them leaves them of their block.
    expect(ruleOf(".oneuptime-calendar .rbc-day-slot .rbc-event")).toContain(
      "flex-flow: column nowrap;",
    );
    expect(
      ruleOf(".oneuptime-calendar .rbc-day-slot .rbc-event-content"),
    ).toContain("container: oneuptime-calendar-words / size;");
  });

  test("from two lines to sixteen, every number of lines has its step, in order", () => {
    expect(
      STEPS.map((step: Step): number => {
        return step.lines;
      }),
    ).toEqual(
      Array.from({ length: 15 }, (_value: unknown, index: number): number => {
        return index + 2;
      }),
    );
  });

  test("a step begins where that many lines fit, to the pixel", () => {
    for (const step of STEPS) {
      expect({
        lines: step.lines,
        fits: step.fromHeightInRem >= step.lines - 1 / 16,
        early: step.fromHeightInRem <= step.lines,
      }).toEqual({ lines: step.lines, fits: true, early: true });
    }
  });

  /*
   * "9:00 AM – 5:00 PM" is wider than a narrow day's column, which cut it to
   * "9:00 AM – 5…": until when only the details said (#22204).
   */
  describe("the block's time", () => {
    const LABEL: string = ".oneuptime-calendar .rbc-day-slot .rbc-event-label";
    // The step at which the time has two lines and the words still have four.
    const TWO_LINES_FROM: number =
      2 * 0.875 +
      STEPS.find((step: Step): boolean => {
        return step.lines === 4;
      })!.fromHeightInRem;

    // The rule written for a selector in one container query on the block.
    function ruleWhere(query: string, selector: string): string {
      return (
        CSS_ON_ONE_LINE.split(
          `@container oneuptime-calendar-block ${query} { ${selector} {`,
        )[1]?.split("}")[0] || ""
      );
    }

    test("takes a second line where that leaves the words four", () => {
      const rule: string = ruleWhere(
        `(height >= ${TWO_LINES_FROM}rem) and (width >= 2.5rem)`,
        LABEL,
      );

      expect(remOf(rule, "max-block-size")).toBe(2 * 0.875);
      expect(rule).toContain("white-space: normal;");
      // Japanese writes a time without a space: "午前9:00".
      expect(rule).toContain("word-break: keep-all;");
    });

    test("has one in a lower block, for from when it is: not for a block of the day before, which says until when", () => {
      const rule: string = ruleWhere(
        `(height >= 1.875rem) and (height < ${TWO_LINES_FROM}rem) and (width >= 2.5rem)`,
        ".oneuptime-calendar .rbc-day-slot .rbc-event:not(.rbc-event-continues-earlier) .rbc-event-label",
      );

      expect(remOf(rule, "max-block-size")).toBe(0.875);
      expect(rule).toContain("white-space: normal;");
      expect(rule).toContain("word-break: keep-all;");
    });

    test("read out alone, is on one line: broken in the pixel it has there its words run together", () => {
      expect(ruleOf(LABEL)).not.toBe("");
      expect(ruleOf(LABEL)).not.toContain("white-space");
    });
  });

  test("one line of words, where a block has no more room, ends in an ellipsis", () => {
    const rule: string = ruleOf(`.${CALENDAR_EVENT_TITLE_CLASS_NAME}`);

    expect(rule).toContain("overflow: hidden;");
    expect(rule).toContain("text-overflow: ellipsis;");
    expect(rule).toContain("white-space: nowrap;");
    // A word longer than a line is broken in it, not cut by its edge.
    expect(rule).toContain("overflow-wrap: anywhere;");
  });

  test("the agenda and the +N more list show every word", () => {
    for (const place of [".rbc-agenda-view", ".rbc-overlay"]) {
      const rule: string =
        CSS_ON_ONE_LINE.split(
          `${place} .${CALENDAR_EVENT_TITLE_CLASS_NAME}`,
        )[1]?.split("}")[0] || "";

      expect({ place, rule }).toEqual({
        place,
        rule: expect.stringContaining("white-space: normal;"),
      });
      expect(rule).toContain("max-block-size: none;");
    }
  });
});
