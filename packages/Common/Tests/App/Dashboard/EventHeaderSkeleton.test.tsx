import EventHeaderSkeleton, {
  EVENT_HEADER_SKELETON_BUTTON_LABELS,
  EVENT_HEADER_SKELETON_QUIET_LABELS,
  EVENT_HEADER_SKELETON_STATES,
  getEventHeaderSkeletonBesideWidth,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderSkeleton";
import {
  EVENT_HEADER_USUAL_DURATION,
  getEventHeaderActionsBesideWidth,
  getEventHeaderTopRowClassNames,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderLayout";
import EventOverviewSkeleton from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventOverviewSkeleton";
import {
  getEventStateTrackAcrossWidth,
  getEventStateTrackClassNames,
  getEventStateTrackColumns,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStateTrack";
import { formatEventDurationParts } from "../../../../App/FeatureSet/Dashboard/src/Utils/EventDuration";
import { Translator } from "../../../UI/Utils/TranslateTemplate";
import { createTranslator } from "../../../Types/Translator";
import "@testing-library/jest-dom";
import { cleanup, render, screen } from "@testing-library/react";
import React from "react";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * The header's placeholder while its states and timeline load: drawn as the
 * loaded header is - the severity and how long with the buttons beside them,
 * the strip of states and the facts, on the same card, laid out by the same
 * width - so neither the swap from the page's skeleton nor the swap to the
 * real header moves the page. Every header's own placeholder (incident,
 * alert, episode, scheduled maintenance) and the overview's skeleton draw it.
 */

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          if (key === "Loading incident status") {
            return "Vorfallsstatus wird geladen";
          }

          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

afterEach(() => {
  cleanup();
});

describe("EventHeaderSkeleton", () => {
  test("is the header's own card: a size container with the header's border and shadow", () => {
    render(<EventHeaderSkeleton testId="incident-state-placeholder" />);

    expect(screen.getByTestId("incident-state-placeholder")).toHaveClass(
      "relative",
      "rounded-xl",
      "border",
      "border-gray-200",
      "bg-white",
      "shadow-sm",
      "[container-type:inline-size]",
    );
  });

  test("says what loads, in the reader's language, as a polite status", () => {
    render(
      <EventHeaderSkeleton
        testId="incident-state-placeholder"
        loadingText="Loading incident status"
      />,
    );

    const status: HTMLElement = screen.getByRole("status");

    expect(status).toBe(screen.getByTestId("incident-state-placeholder"));
    expect(status).toHaveAttribute("aria-live", "polite");
    expect(status).toHaveTextContent("Vorfallsstatus wird geladen");
    // Only the sentence is read: every block is decoration.
    expect(status.textContent).toBe("Vorfallsstatus wird geladen");
  });

  test("says nothing of its own where the page around it already says it loads", () => {
    render(<EventHeaderSkeleton testId="event-overview-skeleton-hero" />);

    const placeholder: HTMLElement = screen.getByTestId(
      "event-overview-skeleton-hero",
    );

    expect(screen.queryByRole("status")).toBeNull();
    expect(placeholder).not.toHaveAttribute("aria-live");
    expect(placeholder.textContent).toBe("");
  });

  test("holds room for as many buttons, quiet actions and facts as the loaded header will have", () => {
    render(
      <EventHeaderSkeleton
        testId="alert-state-placeholder"
        buttonCount={2}
        quietActionCount={3}
        factCount={4}
      />,
    );

    const placeholder: HTMLElement = screen.getByTestId(
      "alert-state-placeholder",
    );
    const buttons: Array<Element> = Array.from(
      placeholder.querySelectorAll(".h-9.rounded-md"),
    );

    expect(buttons).toHaveLength(2);
    expect(buttons[0]).toHaveClass("w-32");
    expect(buttons[1]).toHaveClass("w-24");

    /*
     * What moves no state is words, not a box: as tall as a button, the
     * space of its padding around it, in the row the loaded ones stand in.
     */
    const quietActions: Element = buttons[1]!.nextElementSibling!;

    expect(quietActions).toHaveClass(
      "grow",
      "basis-full",
      "[@container(min-width:36rem)]:flex-none",
    );
    expect(quietActions.children).toHaveLength(3);
    for (const quietAction of Array.from(quietActions.children)) {
      expect(quietAction).toHaveClass("h-9", "px-2.5");
      expect(quietAction).not.toHaveClass("rounded-md");
      expect(quietAction.firstElementChild).toHaveClass("h-4", "rounded");
    }

    const facts: Element = placeholder.querySelector(".grid.border-t")!;

    expect(facts.children).toHaveLength(4);
    // The loaded facts' grid: four facts in two rows of two, then one row of four.
    expect(facts).toHaveClass(
      "[@container(min-width:18rem)]:grid-cols-2",
      "[@container(min-width:50rem)]:grid-cols-4",
    );
    expect(facts.className).not.toContain("grid-cols-3");
    expect(facts.className).not.toContain("grid-cols-5");
  });

  test("defaults to two buttons, one quiet action and two facts", () => {
    render(<EventHeaderSkeleton testId="placeholder" />);

    const placeholder: HTMLElement = screen.getByTestId("placeholder");

    expect(placeholder.querySelectorAll(".h-9.rounded-md")).toHaveLength(2);
    expect(placeholder.querySelectorAll(".h-9.px-2\\.5")).toHaveLength(1);
    expect(placeholder.querySelector(".grid.border-t")!.children).toHaveLength(
      2,
    );
  });

  test("holds no room for actions in a header that has none", () => {
    render(
      <EventHeaderSkeleton
        testId="placeholder"
        buttonCount={0}
        quietActionCount={0}
      />,
    );

    expect(
      screen.getByTestId("placeholder").querySelectorAll(".h-9"),
    ).toHaveLength(0);
  });

  test("draws no facts row for a header without facts", () => {
    render(<EventHeaderSkeleton testId="placeholder" factCount={0} />);

    expect(
      screen.getByTestId("placeholder").querySelector(".border-t"),
    ).toBeNull();
  });

  /*
   * A new record's strip: the state it is in with when and by whom it was
   * opened under it, and the names of the ones ahead. Side by side from the
   * very width the loaded strip is, a list before that.
   */
  test("draws the strip of states as a new record's is drawn", () => {
    render(<EventHeaderSkeleton testId="placeholder" />);

    const track: HTMLElement = screen.getByTestId(
      "event-header-skeleton-track",
    );
    const names: Array<string> = [...EVENT_HEADER_SKELETON_STATES];

    expect(names).toEqual(["Created", "Acknowledged", "Resolved"]);
    expect(track).toHaveClass(
      ...getEventStateTrackClassNames(
        getEventStateTrackAcrossWidth(names),
      ).track.split(" "),
    );
    expect(track.getAttribute("style")).toContain(
      `grid-template-columns: ${getEventStateTrackColumns(names)}`,
    );
    expect(track.children).toHaveLength(3);
    // A name each; under the first, a line for when and one for who.
    expect(
      Array.from(track.children).map((step: Element): number => {
        return step.querySelectorAll(".rounded:not(.rounded-full)").length;
      }),
    ).toEqual([3, 1, 1]);
  });

  test("a monitor's and an SLO's header has a headline there, and no states", () => {
    render(<EventHeaderSkeleton testId="placeholder" hasHeadline={true} />);

    expect(screen.queryByTestId("event-header-skeleton-track")).toBeNull();
    expect(
      screen.getByTestId("event-header-skeleton-headline").children,
    ).toHaveLength(2);
  });

  /*
   * The top row is the loaded header's: the severity and how long, then the
   * buttons - beside them from the width that many of the usual buttons
   * need, under them below it, growing to share their row on a phone - so
   * the swap to the loaded header moves nothing.
   */
  test("lays its pills and buttons out as the loaded header lays out an incident's", () => {
    render(
      <EventHeaderSkeleton
        testId="placeholder"
        buttonCount={2}
        quietActionCount={1}
      />,
    );

    const translator: Translator = createTranslator(undefined, "en");
    const placeholder: HTMLElement = screen.getByTestId("placeholder");
    const besideWidth: number | null = getEventHeaderSkeletonBesideWidth(
      { buttonCount: 2, quietActionCount: 1 },
      translator,
    );

    // An incident's Acknowledge, Resolve and one quiet action beside its SEV-2 and how long.
    expect(besideWidth).toBe(
      getEventHeaderActionsBesideWidth({
        pills: ["SEV-2"],
        duration: {
          label: "Ongoing for",
          value: formatEventDurationParts(EVENT_HEADER_USUAL_DURATION, "en"),
        },
        actions: [
          { label: "Acknowledge", hasIcon: true },
          { label: "Resolve", hasIcon: true },
          { label: "Add Note", hasIcon: true, isQuiet: true },
        ],
        hasMore: false,
      }),
    );
    expect(besideWidth).not.toBeNull();

    const row: string = getEventHeaderTopRowClassNames({
      besideWidthRem: besideWidth,
      hasMore: false,
    }).row;
    const top: Element = placeholder.querySelector('[class~="gap-x-4"]')!;

    expect(top.className).toBe(row);
    // The pills, then the buttons, in the loaded header's order.
    expect(top.children).toHaveLength(2);
    expect(top.children[1]!.querySelectorAll(".h-9.rounded-md")).toHaveLength(
      2,
    );
    // On a phone each button grows to share the row; wider, each keeps its width.
    for (const button of Array.from(
      top.children[1]!.querySelectorAll(".h-9.rounded-md"),
    )) {
      expect(button).toHaveClass(
        "flex-auto",
        "[@container(min-width:36rem)]:flex-none",
      );
      // No fixed minimum a phone could not fit (EventOverviewSkeleton's rule).
      expect(button.className).not.toContain("min-w-[");
    }
  });

  test("works out the width for more actions from the usual ones, in the reader's words", () => {
    const looked: Array<string> = [];
    const english: Translator = createTranslator(undefined, "en");
    const wordy: Translator = createTranslator(
      (key: string, options?: { defaultValue?: string }): string => {
        looked.push(key);
        const text: string = options?.defaultValue ?? key;
        return text + text;
      },
      "en",
    );
    const count: { buttonCount: number; quietActionCount: number } = {
      buttonCount: 2,
      quietActionCount: 3,
    };
    const wide: number | null = getEventHeaderSkeletonBesideWidth(count, wordy);

    for (const label of [
      "Ongoing for",
      ...EVENT_HEADER_SKELETON_BUTTON_LABELS,
      ...EVENT_HEADER_SKELETON_QUIET_LABELS,
    ]) {
      expect(looked).toContain(label);
    }

    // Longer words need a wider header, or never fit beside the pills.
    expect(
      wide === null ||
        wide > (getEventHeaderSkeletonBesideWidth(count, english) || 0),
    ).toBe(true);
    // And so does one more action.
    expect(
      getEventHeaderSkeletonBesideWidth(
        { buttonCount: 2, quietActionCount: 0 },
        english,
      )!,
    ).toBeLessThan(
      getEventHeaderSkeletonBesideWidth(
        { buttonCount: 2, quietActionCount: 1 },
        english,
      )!,
    );
  });

  test("pulses only for a reader who has not asked for less motion, and offers nothing to press", () => {
    const { container } = render(
      <EventHeaderSkeleton testId="placeholder" loadingText="Loading" />,
    );

    expect(
      container.querySelector('[class~="motion-safe:animate-pulse"]'),
    ).not.toBeNull();
    expect(container.querySelector('[class~="animate-pulse"]')).toBeNull();
    expect(screen.queryAllByRole("button")).toHaveLength(0);
    expect(screen.queryAllByRole("link")).toHaveLength(0);
  });
});

describe("the overview's skeleton draws the same header", () => {
  test("its hero is the header's placeholder, inside the page's one status", () => {
    render(<EventOverviewSkeleton loadingText="Loading incident" />);

    const hero: HTMLElement = screen.getByTestId(
      "event-overview-skeleton-hero",
    );

    expect(screen.getAllByRole("status")).toHaveLength(1);
    expect(hero).toHaveClass("[container-type:inline-size]");
    expect(hero.querySelectorAll(".h-9.rounded-md")).toHaveLength(2);
  });
});
