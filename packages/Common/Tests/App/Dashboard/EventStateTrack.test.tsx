// UX rule: Docs/ux/README.md#a-records-overview
import {
  EVENT_HEADER_QUIET_ACTION_CLASS_NAME,
  estimateTextWidthEm,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventHeaderLayout";
import EventStateTrack, {
  EVENT_STATE_TRACK_WIDTHS_REM,
  EventStateProgress,
  EventStateTrackClassNames,
  EventStateTrackState,
  getEventStateTrackAcrossWidth,
  getEventStateTrackClassNames,
  getEventStateTrackColumnWidths,
  getEventStateTrackColumns,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventView/EventStateTrack";
import {
  EventStateEntry,
  EventStateMover,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/EventStateSteps";
import "@testing-library/jest-dom";
import { cleanup, render, screen, within } from "@testing-library/react";
import React from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Color from "../../../Types/Color";
import RecordActorType from "../../../Types/Database/RecordActor";
import OneUptimeDate from "../../../Types/Date";
import Timezone from "../../../Types/Timezone";
import { StateListType } from "../../../Utils/StateOrder";

/*
 * The strip in an event's header (#22021): every state of the record's list
 * in order, each a dot on one line, and under each state the record came
 * into when that was, who or what moved it there and how long after the
 * start.
 *
 * Only the state the record is in is loud: its dot in its colour, its name
 * and time in bold. Before, every segment up to it was filled in its colour,
 * so an alert that went from Created straight to Resolved showed
 * Acknowledged as done; and the times stood in a card of their own.
 *
 * A state's name reads as its badge reads it (Common/Utils/DefaultRecordNames):
 * OneUptime's default names in the reader's language, a state the project
 * named itself as written - even where the reader's language has a word
 * for it, as German has "Erstellt" for "Created" (#7780).
 */

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          const german: Record<string, string> = {
            Created: "Erstellt",
            Acknowledged: "Bestätigt",
            "State progress": "Statusverlauf",
            Skipped: "Übersprungen",
            Automatically: "Automatisch",
            "API key": "API-Schlüssel",
            "Deleted user": "Gelöschter Benutzer",
          };

          return german[key] ?? options?.defaultValue ?? key;
        },
      };
    },
  };
});

const RED: Color = new Color("#ef4444");
const AMBER: Color = new Color("#f59e0b");
const GREEN: Color = new Color("#10b981");

const STATES: Array<EventStateTrackState> = [
  { id: "created", name: "Created", color: RED },
  { id: "acknowledged", name: "Acknowledged", color: AMBER },
  { id: "resolved", name: "Resolved", color: GREEN },
];

// Seven of a project's own, one of them long.
const SEVEN: Array<string> = [
  "Created",
  "Acknowledged",
  "Identified",
  "Stable",
  "Waiting for customer confirmation",
  "Resolved",
  "Closed",
];

const START: Date = new Date("2026-09-14T18:01:00.000Z");

const at: (minutes: number) => Date = (minutes: number): Date => {
  return new Date(START.getTime() + minutes * 60 * 1000);
};

const SAM: EventStateMover = {
  by: { type: RecordActorType.User, personName: "Sam Rivera" },
  userId: "6f5e4d3c-2b1a-4f0e-9d8c-7b6a5f4e3d2c",
  hasProfilePicture: false,
};

const entry: (
  stateId: string,
  minutes: number,
  mover?: EventStateMover,
) => EventStateEntry = (
  stateId: string,
  minutes: number,
  mover?: EventStateMover,
): EventStateEntry => {
  return { stateId: stateId, startsAt: at(minutes), mover: mover };
};

const drawn: (
  currentStateId: string | undefined,
  progress?: Partial<EventStateProgress>,
  states?: Array<EventStateTrackState>,
) => void = (
  currentStateId: string | undefined,
  progress?: Partial<EventStateProgress>,
  states: Array<EventStateTrackState> = STATES,
): void => {
  render(
    <EventStateTrack
      stateList={StateListType.IncidentState}
      states={states}
      currentStateId={currentStateId}
      progress={
        progress && {
          entries: [],
          startedAt: START,
          startWords: "declared",
          answeredStateIds: ["acknowledged", "resolved"],
          resolvedStateIds: ["resolved"],
          ...progress,
        }
      }
    />,
  );
};

const steps: () => Array<HTMLElement> = (): Array<HTMLElement> => {
  return within(screen.getByTestId("event-state-track")).getAllByRole(
    "listitem",
  );
};

const step: (index: number) => HTMLElement = (index: number): HTMLElement => {
  return steps()[index] as HTMLElement;
};

const dots: () => Array<HTMLElement> = (): Array<HTMLElement> => {
  return screen.getAllByTestId("event-state-track-dot");
};

// The line from a state's dot to the next one's.
const lineAfter: (index: number) => HTMLElement | null = (
  index: number,
): HTMLElement | null => {
  return dots()[index]!.nextElementSibling as HTMLElement | null;
};

const linesOf: (index: number) => Array<string> = (
  index: number,
): Array<string> => {
  return within(step(index))
    .queryAllByTestId("event-state-track-note")
    .map((note: HTMLElement): string => {
      return (note.textContent || "").split("\u00a0").join(" ");
    });
};

const timeOf: (index: number) => HTMLTimeElement | null = (
  index: number,
): HTMLTimeElement | null => {
  return step(index).querySelector("time");
};

const timeText: (index: number) => string | undefined = (
  index: number,
): string | undefined => {
  return timeOf(index)?.textContent?.split("\u00a0").join(" ");
};

beforeEach(() => {
  OneUptimeDate.setUserTimezone("UTC" as Timezone);
  jest.spyOn(OneUptimeDate, "getUserPrefers12HourFormat").mockReturnValue(true);
  jest
    .spyOn(OneUptimeDate, "getCurrentDate")
    .mockReturnValue(new Date("2026-09-14T18:20:00.000Z"));
});

afterEach(() => {
  cleanup();
  OneUptimeDate.setUserTimezone(null);
  jest.restoreAllMocks();
});

describe("the states", () => {
  test("are a list named for what it shows, one item per state, in order", () => {
    drawn("acknowledged");

    const track: HTMLElement = screen.getByRole("list", {
      name: "Statusverlauf",
    });

    expect(track.tagName).toBe("OL");
    expect(
      steps().map((item: HTMLElement): string => {
        return item.textContent || "";
      }),
    ).toEqual(["Created", "Bestätigt", "Resolved"]);
  });

  test("the current one is the step a screen reader hears", () => {
    drawn("acknowledged");

    expect(
      steps().map((item: HTMLElement): string | null => {
        return item.getAttribute("aria-current");
      }),
    ).toEqual([null, "step", null]);
  });

  test("only the one it is in has its colour", () => {
    drawn("acknowledged", {
      entries: [entry("created", 0), entry("acknowledged", 3)],
    });

    // The ones it left are gray, the ones ahead of it hollow.
    expect(dots()[0]).toHaveClass("bg-gray-400");
    expect(dots()[0]!.style.backgroundColor).toBe("");
    expect(dots()[1]).toHaveStyle({ backgroundColor: "#f59e0b" });
    expect(dots()[1]).not.toHaveClass("bg-gray-400");
    expect(dots()[2]).toHaveClass("border-2", "border-gray-300", "bg-white");
    expect(dots()[2]!.style.backgroundColor).toBe("");
  });

  test("a resolved record is quiet but for its last state", () => {
    drawn("resolved", {
      entries: [
        entry("created", 0),
        entry("acknowledged", 3),
        entry("resolved", 42),
      ],
    });

    expect(dots()[0]).toHaveClass("bg-gray-400");
    expect(dots()[1]).toHaveClass("bg-gray-400");
    expect(dots()[2]).toHaveStyle({ backgroundColor: "#10b981" });
  });

  test("the line is walked as far as the record came", () => {
    drawn("acknowledged", {
      entries: [entry("created", 0), entry("acknowledged", 3)],
    });

    expect(lineAfter(0)).toHaveClass("bg-gray-400");
    expect(lineAfter(1)).toHaveClass("bg-gray-200");
    // Nothing comes after the last.
    expect(lineAfter(2)).toBeNull();
  });

  test("the current one's name is the strongest, each of the others readable", () => {
    drawn("acknowledged", {
      entries: [entry("created", 0), entry("acknowledged", 3)],
    });

    const names: Array<HTMLElement> = ["Created", "Bestätigt", "Resolved"].map(
      (name: string): HTMLElement => {
        return screen.getByText(name);
      },
    );

    expect(names[0]).toHaveClass("font-medium", "text-gray-600");
    expect(names[1]).toHaveClass("font-semibold", "text-gray-900");
    // gray-500 on white is 4.8:1; the gray-400 of an older strip was 2.5:1.
    expect(names[2]).toHaveClass("text-gray-500");

    for (const name of names) {
      // Whole, on as many lines as it takes: a cut one told nobody its state.
      expect(name).toHaveClass("break-words");
      expect(name).not.toHaveClass("truncate");
    }
  });

  test("its dots and lines are decoration: the words say it", () => {
    drawn("acknowledged");

    for (const dot of dots()) {
      expect(dot.parentElement).toHaveAttribute("aria-hidden", "true");
      expect(dot.parentElement).toHaveTextContent("");
    }
  });

  test("a state with no colour is drawn in black rather than not at all", () => {
    drawn("a", undefined, [
      { id: "a", name: "Open", color: undefined as unknown as Color },
      { id: "b", name: "Closed", color: GREEN },
    ]);

    expect(dots()[0]).toHaveStyle({ backgroundColor: "#000000" });
  });

  test("a record in none of them has no step that is current", () => {
    drawn(undefined);

    for (const item of steps()) {
      expect(item).toHaveAttribute("data-standing", "upcoming");
      expect(item).not.toHaveAttribute("aria-current");
    }
  });
});

describe("a state the record was moved past", () => {
  beforeEach(() => {
    // Created, and straight to Resolved.
    drawn("resolved", {
      entries: [entry("created", 0), entry("resolved", 9, SAM)],
    });
  });

  test("does not look reached: a hollow dot, its name, and no time", () => {
    expect(step(1)).toHaveAttribute("data-standing", "skipped");
    expect(dots()[1]).toHaveClass("border-2", "border-gray-300", "bg-white");
    expect(dots()[1]).not.toHaveClass("bg-gray-400");
    expect(timeOf(1)).toBeNull();
    expect(linesOf(1)).toEqual([]);
    expect(within(step(1)).queryByTestId("event-state-track-mover")).toBeNull();
    expect(screen.getByText("Bestätigt")).toHaveClass("text-gray-500");
  });

  test("is said to be skipped, to a reader who cannot see the dot", () => {
    const word: HTMLElement = within(step(1)).getByText("Übersprungen");

    expect(word).toHaveClass("sr-only");
    // Of no other state.
    expect(screen.getAllByText("Übersprungen")).toHaveLength(1);
  });

  test("the line passes it by", () => {
    expect(lineAfter(0)).toHaveClass("bg-gray-400");
    expect(lineAfter(1)).toHaveClass("bg-gray-400");
  });
});

describe("under each state it came into", () => {
  test("when: the day and the zone once, then the time alone, the whole of it under the pointer", () => {
    drawn("resolved", {
      entries: [
        entry("created", 0),
        entry("acknowledged", 3, SAM),
        entry("resolved", 42, SAM),
      ],
    });

    expect([timeText(0), timeText(1), timeText(2)]).toEqual([
      "Sep 14, 6:01 PM UTC",
      "6:04 PM",
      "6:43 PM",
    ]);
    expect(timeOf(1)).toHaveAttribute("datetime", at(3).toISOString());
    expect(timeOf(1)).toHaveAttribute(
      "title",
      OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(at(3)),
    );
  });

  test("the time it came into the present one is the loudest", () => {
    drawn("acknowledged", {
      entries: [entry("created", 0), entry("acknowledged", 3)],
    });

    expect(timeOf(0)).toHaveClass("text-gray-600");
    expect(timeOf(0)).not.toHaveClass("font-medium");
    expect(timeOf(1)).toHaveClass("font-medium", "text-gray-900");
  });

  test("who: a person by name, beside their picture", () => {
    drawn("acknowledged", {
      entries: [entry("created", 0), entry("acknowledged", 3, SAM)],
    });

    const mover: HTMLElement = within(step(1)).getByTestId(
      "event-state-track-mover",
    );

    expect(mover).toHaveTextContent("SRSam Rivera");
    // The initials are decoration beside the name.
    expect(within(mover).getByText("SR").closest("[aria-hidden]")).toBeTruthy();
  });

  test("the probe that raised it, by name", () => {
    drawn("created", {
      entries: [entry("created", 0)],
      openedBy: {
        probe: { name: "eu-west-1 probe" },
        isCreatedAutomatically: true,
      },
    });

    expect(
      within(step(0)).getByTestId("event-state-track-mover"),
    ).toHaveTextContent("eu-west-1 probe");
  });

  test("what is no person says what it is, and never a person's name", () => {
    drawn("resolved", {
      entries: [
        entry("created", 0),
        entry("acknowledged", 3, {
          by: { type: RecordActorType.ApiKey },
          hasProfilePicture: false,
        }),
        entry("resolved", 9, {
          by: { type: RecordActorType.System },
          hasProfilePicture: false,
        }),
      ],
      openedBy: { isCreatedAutomatically: true },
    });

    expect(
      screen
        .getAllByTestId("event-state-track-mover")
        .map((mover: HTMLElement): string | null => {
          return mover.textContent;
        }),
    ).toEqual(["Automatisch", "API-Schlüssel", "Automatisch"]);
  });

  test("somebody whose account is gone is still somebody", () => {
    drawn("acknowledged", {
      entries: [
        entry("created", 0),
        entry("acknowledged", 3, {
          by: { type: RecordActorType.User },
          hasProfilePicture: false,
        }),
      ],
    });

    expect(
      within(step(1)).getByTestId("event-state-track-mover"),
    ).toHaveTextContent("Gelöschter Benutzer");
  });

  test("nothing, where it is not on record who did", () => {
    drawn("acknowledged", {
      entries: [entry("created", 0), entry("acknowledged", 3)],
    });

    expect(screen.queryByTestId("event-state-track-mover")).toBeNull();
  });

  test("how long after the start, after paging and after impact began, a line each", () => {
    drawn("acknowledged", {
      entries: [entry("created", 0), entry("acknowledged", 3, SAM)],
      impactStartedAt: at(-3),
      firstPagedAt: at(1),
    });

    expect(linesOf(0)).toEqual(["3 minutes after impact began"]);
    expect(linesOf(1)).toEqual([
      "3 minutes after it was declared",
      "2 minutes after paging",
    ]);
    expect(linesOf(2)).toEqual([]);
  });

  test("a record opened again: when, and how long its first answer took", () => {
    drawn("created", {
      entries: [
        entry("created", 0),
        entry("acknowledged", 3, SAM),
        entry("resolved", 9, SAM),
        entry("created", 12),
      ],
    });

    expect(linesOf(0)).toEqual(["Reopened 6:13 PM"]);
    expect(linesOf(1)).toEqual([
      "First reached 3 minutes after it was declared",
    ]);
    expect(linesOf(2)).toEqual([
      "First reached 9 minutes after it was declared",
    ]);
    // They are ahead of it again: no time, and nobody has skipped them.
    expect(timeOf(1)).toBeNull();
    expect(step(1)).toHaveAttribute("data-standing", "upcoming");
    expect(screen.queryByText("Übersprungen")).toBeNull();
  });

  test("a state it had been in before, and was moved past this time, is not called skipped", () => {
    drawn("resolved", {
      entries: [
        entry("created", 0),
        entry("acknowledged", 3, SAM),
        entry("resolved", 9, SAM),
        entry("created", 12),
        entry("resolved", 20, SAM),
      ],
    });

    expect(dots()[1]).toHaveClass("border-2", "border-gray-300", "bg-white");
    expect(linesOf(1)).toEqual([
      "First reached 3 minutes after it was declared",
    ]);
    expect(screen.queryByText("Übersprungen")).toBeNull();
  });
});

/*
 * Side by side where the header has room for the longest word of each name,
 * and a list, one under the other, where it has not: a name is broken
 * between its words, and never cut or broken inside one.
 */
describe("side by side, or one under the other", () => {
  const namesOf: (states: Array<EventStateTrackState>) => Array<string> = (
    states: Array<EventStateTrackState>,
  ): Array<string> => {
    return states.map((state: EventStateTrackState): string => {
      return state.name;
    });
  };

  test("three states go side by side on a tablet's header, never on a phone's", () => {
    const width: number = getEventStateTrackAcrossWidth(
      namesOf(STATES),
    ) as number;

    // A phone's header is about 330px wide, a 768px window's about 420.
    expect(width * 16).toBeGreaterThan(343);
    expect(width * 16).toBeLessThanOrEqual(420);
  });

  test("seven do beside the side menu of a 1280px window", () => {
    const width: number = getEventStateTrackAcrossWidth(SEVEN) as number;

    expect(width * 16).toBeGreaterThan(620);
    expect(width * 16).toBeLessThanOrEqual(874);
  });

  test("more than any header holds are a list at every width", () => {
    const many: Array<string> = Array.from(
      { length: 12 },
      (_value: unknown, index: number): string => {
        return `State ${index}`;
      },
    );

    expect(getEventStateTrackAcrossWidth(many)).toBeNull();

    const classNames: EventStateTrackClassNames =
      getEventStateTrackClassNames(null);

    for (const className of Object.values(classNames)) {
      expect(className).not.toContain("@container");
    }
  });

  test("a state's column holds the longest word of its name", () => {
    const [short, long, hyphenated]: Array<number> =
      getEventStateTrackColumnWidths([
        "Open",
        "Kundenrückmeldung ausstehend",
        "Kunden-Rückmeldung",
      ]);

    // As wide as a time with its day, at the least.
    expect(short).toBe(112);
    expect(long).toBeGreaterThanOrEqual(
      Math.ceil(estimateTextWidthEm("Kundenrückmeldung") * 14),
    );
    // A hyphen is a place to break at.
    expect(hyphenated).toBeLessThan(long!);
  });

  test("the columns are shares of the width, none narrower than its word", () => {
    expect(getEventStateTrackColumns(["Open", "Closed"])).toBe(
      "minmax(7rem, 1fr) minmax(7rem, 1fr)",
    );

    drawn("acknowledged");
    expect(
      screen.getByTestId("event-state-track").getAttribute("style"),
    ).toContain("grid-template-columns: minmax(7rem, 1fr)");
  });

  test("the strip is laid out by the header's own width, from the width its names need", () => {
    drawn("acknowledged");

    const width: number = getEventStateTrackAcrossWidth([
      "Created",
      "Bestätigt",
      "Resolved",
    ]) as number;
    const track: HTMLElement = screen.getByTestId("event-state-track");

    expect(track).toHaveClass(
      "flex-col",
      `[@container(min-width:${width}rem)]:grid`,
    );
    expect(track.className).toBe(getEventStateTrackClassNames(width).track);
  });

  test("every width it can change at is one the stylesheet has a rule for", () => {
    expect(EVENT_STATE_TRACK_WIDTHS_REM[0]).toBe(20);
    expect(
      EVENT_STATE_TRACK_WIDTHS_REM[EVENT_STATE_TRACK_WIDTHS_REM.length - 1],
    ).toBe(80);

    for (const states of [namesOf(STATES), SEVEN]) {
      expect(EVENT_STATE_TRACK_WIDTHS_REM).toContain(
        getEventStateTrackAcrossWidth(states),
      );
    }
  });

  test("a long name in German is whole, in a column as wide as its longest word", () => {
    drawn("wait", undefined, [
      ...STATES.slice(0, 2),
      {
        id: "wait",
        name: "Wartet auf Rückmeldung der Datenbankadministration",
        color: AMBER,
      },
      STATES[2]!,
    ]);

    const name: HTMLElement = screen.getByText(
      "Wartet auf Rückmeldung der Datenbankadministration",
    );

    expect(name).not.toHaveClass("truncate");
    expect(name.className).not.toContain("line-clamp");
  });
});

// Nothing in the strip is pressed: moves are the buttons above it.
test("the strip holds nothing to press", () => {
  drawn("acknowledged", {
    entries: [entry("created", 0), entry("acknowledged", 3, SAM)],
  });

  const track: HTMLElement = screen.getByTestId("event-state-track");

  expect(track.querySelector("a, button, [tabindex]")).toBeNull();
  expect(track.innerHTML).not.toContain(EVENT_HEADER_QUIET_ACTION_CLASS_NAME);
});
