import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React, { ReactElement, useState } from "react";
import getJestMockFunction, { MockFunction } from "../../../MockType";

/*
 * WHOM THE LIST OFFERS CAN BE TOLD APART (#14304).
 *
 * "Add responder" listed two schedules as "Alpha Service - Team X..." and
 * "Alpha Service - Team X...", their Primary and Secondary cut off, each over
 * a line saying "Schedule" under a heading saying "On-call schedules". Names
 * are whole now, no row repeats its section's heading, and the heading stays
 * in sight while its rows scroll under it.
 */

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
    },
  };
});

import OnCallDutyPolicy from "../../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicySchedule from "../../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import Team from "../../../../Models/DatabaseModels/Team";
import TeamMember from "../../../../Models/DatabaseModels/TeamMember";
import User from "../../../../Models/DatabaseModels/User";
import Email from "../../../../Types/Email";
import Name from "../../../../Types/Name";
import PeoplePicker from "../../../../UI/Components/PeoplePicker/PeoplePicker";
import {
  PEOPLE_SEARCH_POPUP_IN_FORM_WIDTH_PX,
  PEOPLE_SEARCH_POPUP_MAX_WIDTH_PX,
  PEOPLE_SEARCH_POPUP_WIDTH_PX,
} from "../../../../UI/Components/PeoplePicker/PeopleSearchPopup";
import {
  PeoplePickerKind,
  PeoplePickerValue,
} from "../../../../UI/Components/PeoplePicker/PeoplePickerTypes";

const PRIMARY: string = "Alpha Service - Team X - Primary";
const SECONDARY: string = "Alpha Service - Team X - Secondary";
const PLATFORM: string = "Platform and Reliability Engineering, Europe";
const POLICY: string = "Alpha Service - Customer facing incidents";

const ALL_KINDS: Array<PeoplePickerKind> = [
  PeoplePickerKind.OnCallSchedule,
  PeoplePickerKind.OnCallScheduleNextInRotation,
  PeoplePickerKind.User,
  PeoplePickerKind.Team,
  PeoplePickerKind.OnCallPolicy,
];

const ROWS: Record<string, Array<unknown>> = {};

function serveRows(): void {
  const named: <TRow extends { _id?: string | undefined; name?: unknown }>(
    row: TRow,
    id: string,
    name: string,
  ) => TRow = <TRow extends { _id?: string | undefined; name?: unknown }>(
    row: TRow,
    id: string,
    name: string,
  ): TRow => {
    row._id = id;
    row.name = name;
    return row;
  };

  const memberFor: (id: string, email: string, name?: string) => TeamMember = (
    id: string,
    email: string,
    name?: string,
  ): TeamMember => {
    const user: User = new User();
    user._id = id;
    user.email = new Email(email);

    if (name) {
      user.name = new Name(name);
    }

    const member: TeamMember = new TeamMember();
    member.user = user;
    return member;
  };

  ROWS[OnCallDutyPolicySchedule.name] = [
    named(new OnCallDutyPolicySchedule(), "s1", PRIMARY),
    named(new OnCallDutyPolicySchedule(), "s2", SECONDARY),
  ];
  ROWS[TeamMember.name] = [
    memberFor("u1", "ada@example.com", "Ada Lovelace"),
    memberFor("u2", "new.starter@example.com"),
  ];
  ROWS[Team.name] = [named(new Team(), "t1", PLATFORM)];
  ROWS[OnCallDutyPolicy.name] = [named(new OnCallDutyPolicy(), "p1", POLICY)];

  getListMock.mockImplementation(
    async (request: { modelType: { name: string } }): Promise<unknown> => {
      const rows: Array<unknown> = ROWS[request.modelType.name] || [];

      return { data: rows, count: rows.length, skip: 0, limit: 25 };
    },
  );
}

function Harness(props: { kinds?: Array<PeoplePickerKind> }): ReactElement {
  const [value, setValue] = useState<PeoplePickerValue>({});

  return (
    <PeoplePicker
      kinds={props.kinds || ALL_KINDS}
      value={value}
      onChange={setValue}
      addButtonText="Add responder"
    />
  );
}

async function openList(): Promise<HTMLElement> {
  fireEvent.click(screen.getByRole("button", { name: "Add responder" }));

  const dialog: HTMLElement = await screen.findByRole("dialog");
  await within(dialog).findAllByRole("option");

  return dialog;
}

function section(kind: PeoplePickerKind): HTMLElement {
  return screen
    .getAllByRole("option")
    .find((option: HTMLElement): boolean => {
      return option.getAttribute("data-kind") === kind;
    })!
    .closest("[role='group']") as HTMLElement;
}

function rowsOf(kind: PeoplePickerKind): Array<HTMLElement> {
  return within(section(kind)).getAllByRole("option");
}

// What the eye reads: without what is there for a screen reader alone.
function seenText(element: HTMLElement): string {
  const copy: HTMLElement = element.cloneNode(true) as HTMLElement;

  copy
    .querySelectorAll(".sr-only, [aria-hidden='true']")
    .forEach((hidden: Element): void => {
      hidden.remove();
    });

  return copy.textContent || "";
}

interface Scroll {
  row: string;
  scrollMarginTop: string;
}

let scrolls: Array<Scroll> = [];

beforeEach(() => {
  scrolls = [];
  window.history.replaceState(
    {},
    "",
    "/dashboard/11111111-1111-4111-8111-111111111111/on-call-duty",
  );
  serveRows();

  // jsdom has no scrollIntoView: record which row the list asks for.
  (
    Element.prototype as unknown as { scrollIntoView: () => void }
  ).scrollIntoView = function (this: Element): void {
    scrolls.push({
      row: seenText(this as HTMLElement),
      scrollMarginTop: (this as HTMLElement).style.scrollMarginTop,
    });
  };
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  getListMock.mockReset();
  delete (Element.prototype as unknown as { scrollIntoView?: unknown })
    .scrollIntoView;
});

describe("the list's rows", () => {
  test("names are whole, on as many lines as they need, for every kind", async () => {
    render(<Harness />);
    await openList();

    const names: Array<[PeoplePickerKind, string]> = [
      [PeoplePickerKind.OnCallSchedule, PRIMARY],
      [PeoplePickerKind.OnCallSchedule, SECONDARY],
      [PeoplePickerKind.OnCallScheduleNextInRotation, SECONDARY],
      [PeoplePickerKind.User, "Ada Lovelace"],
      [PeoplePickerKind.Team, PLATFORM],
      [PeoplePickerKind.OnCallPolicy, POLICY],
    ];

    for (const [kind, name] of names) {
      const element: HTMLElement = within(section(kind)).getByText(name);

      expect(element).toHaveClass("whitespace-normal");

      // Nor is anything around it on the way to the row cut short.
      for (
        let box: HTMLElement | null = element;
        box && box.getAttribute("role") !== "option";
        box = box.parentElement
      ) {
        expect(box).not.toHaveClass("truncate");
      }
    }
  });

  test("no row repeats what its section's heading says", async () => {
    render(<Harness />);
    await openList();

    expect(rowsOf(PeoplePickerKind.OnCallSchedule).map(seenText)).toEqual([
      PRIMARY,
      SECONDARY,
    ]);
    expect(
      rowsOf(PeoplePickerKind.OnCallScheduleNextInRotation).map(seenText),
    ).toEqual([PRIMARY, SECONDARY]);
    expect(rowsOf(PeoplePickerKind.Team).map(seenText)).toEqual([PLATFORM]);
    expect(rowsOf(PeoplePickerKind.OnCallPolicy).map(seenText)).toEqual([
      POLICY,
    ]);
  });

  test("a person's email stays under their name, and is not said twice of somebody without one", async () => {
    render(<Harness />);
    await openList();

    expect(rowsOf(PeoplePickerKind.User).map(seenText)).toEqual([
      "Ada Lovelaceada@example.com",
      "new.starter@example.com",
    ]);
  });

  test("a schedule of two sections says which it is to a screen reader, and only there", async () => {
    render(<Harness />);
    await openList();

    expect(
      screen.getAllByRole("option", { name: `${PRIMARY} (Next in rotation)` }),
    ).toEqual([rowsOf(PeoplePickerKind.OnCallScheduleNextInRotation)[0]]);
    expect(screen.getAllByRole("option", { name: PRIMARY })).toEqual([
      rowsOf(PeoplePickerKind.OnCallSchedule)[0],
    ]);
    // A team is in one section only: its name is enough.
    expect(screen.getByRole("option", { name: PLATFORM })).toBeInTheDocument();
  });
});

describe("the list's headings", () => {
  test("stay at the top while their rows scroll under them, on the list's own surface", async () => {
    render(<Harness />);
    await openList();

    const headings: Array<HTMLElement> = screen.getAllByTestId(
      "people-search-group-heading",
    );

    expect(headings).toHaveLength(ALL_KINDS.length);

    for (const heading of headings) {
      expect(heading).toHaveClass("sticky", "top-0", "bg-white");
      expect(heading).toHaveAttribute("data-list-heading");
    }
  });

  test("what picking the next in rotation does is said once, by its heading", async () => {
    render(<Harness />);
    const dialog: HTMLElement = await openList();

    const note: HTMLElement = within(dialog).getByText(
      "After whoever is on call",
    );
    const group: HTMLElement = section(
      PeoplePickerKind.OnCallScheduleNextInRotation,
    );

    expect(note.closest("[data-list-heading]")).toBe(
      within(group).getByTestId("people-search-group-heading"),
    );
    // Its name is the heading, and the note describes it.
    expect(group).toHaveAccessibleName("Next in rotation");
    expect(group).toHaveAccessibleDescription("After whoever is on call");
    expect(
      section(PeoplePickerKind.OnCallSchedule),
    ).not.toHaveAccessibleDescription();
  });
});

describe("moving through the list", () => {
  test("a key brings its row into view, below its section's heading", async () => {
    Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
      configurable: true,
      get(this: HTMLElement): number {
        return this.hasAttribute("data-list-heading") ? 28 : 0;
      },
    });

    try {
      render(<Harness />);
      await openList();
      await waitFor(() => {
        expect(scrolls).toHaveLength(1);
      });
      scrolls = [];

      fireEvent.keyDown(screen.getByRole("combobox"), { key: "ArrowDown" });

      expect(scrolls).toEqual([{ row: SECONDARY, scrollMarginTop: "28px" }]);
    } finally {
      delete (HTMLElement.prototype as unknown as { offsetHeight?: unknown })
        .offsetHeight;
    }
  });

  test("the pointer moves the active row and scrolls nothing under itself", async () => {
    render(<Harness />);
    await openList();
    await waitFor(() => {
      expect(scrolls).toHaveLength(1);
    });
    scrolls = [];

    const row: HTMLElement = rowsOf(PeoplePickerKind.Team)[0]!;

    fireEvent.mouseEnter(row);

    expect(screen.getByRole("combobox")).toHaveAttribute(
      "aria-activedescendant",
      row.id,
    );
    expect(scrolls).toEqual([]);

    // From there, the keys go on, and scroll.
    fireEvent.keyDown(screen.getByRole("combobox"), { key: "ArrowDown" });

    expect(
      scrolls.map((scroll: Scroll): string => {
        return scroll.row;
      }),
    ).toEqual([POLICY]);
  });
});

/*
 * A LIST OPENED FROM A FIELD IS NARROW, AND WIDE ONLY FOR A NAME THAT NEEDS
 * IT.
 *
 * It stays open after a pick. As wide as its field, it lay over the whole
 * foot of a small dialog: whoever had picked a responder had to close the
 * list before "Create On-Call Policy" could be pressed.
 */
describe("the list's width", () => {
  const LINE_HEIGHT_PX: number = 20;
  // What a letter takes, and what a row keeps for its picture and its icon.
  const LETTER_WIDTH_PX: number = 7.5;
  const BESIDE_THE_NAME_PX: number = 112;
  // Two lines in the narrow list, and as many in the wide one.
  const TWO_LINES: string = "Alpha Service - Team X - Business Hours - Primary";
  // 100 characters, the most a schedule's name can have.
  const LONGEST: string =
    "Customer payments platform (EMEA, APAC) - Follow the sun, weekends and bank holidays - Escalation 02";
  const FIELD_IN_A_DIALOG_PX: number = 462;

  const offsetHeight: PropertyDescriptor | undefined =
    Object.getOwnPropertyDescriptor(HTMLElement.prototype, "offsetHeight");
  let observers: Array<() => void> = [];
  let styles: HTMLStyleElement | null = null;

  const giveNamesTheirStyles: () => void = (): void => {
    styles = document.createElement("style");
    styles.textContent = `[data-testid="people-search-name"] { line-height: ${LINE_HEIGHT_PX}px; }`;
    document.head.appendChild(styles);
  };

  const nameSchedules: (names: Array<string>) => void = (
    names: Array<string>,
  ): void => {
    ROWS[OnCallDutyPolicySchedule.name] = names.map(
      (name: string, index: number): OnCallDutyPolicySchedule => {
        const schedule: OnCallDutyPolicySchedule =
          new OnCallDutyPolicySchedule();
        schedule._id = `s${index + 1}`;
        schedule.name = name;
        return schedule;
      },
    );
  };

  /*
   * jsdom lays nothing out: the field is as wide as the test says, and a
   * name goes on to as many lines as its letters need in the list it is in.
   */
  const layOutFieldOf: (fieldWidth: number) => void = (
    fieldWidth: number,
  ): void => {
    jest
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockImplementation(function (this: HTMLElement): DOMRect {
        const width: number =
          this.getAttribute("data-testid") === "people-picker"
            ? fieldWidth
            : 140;

        return {
          top: 100,
          bottom: 132,
          left: 100,
          right: 100 + width,
          width,
          height: 32,
          x: 100,
          y: 100,
          toJSON: (): unknown => {
            return {};
          },
        } as DOMRect;
      });

    Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
      configurable: true,
      get(this: HTMLElement): number {
        const list: HTMLElement | null = this.closest('[role="dialog"]');

        if (!list) {
          return 0;
        }

        const room: number = parseFloat(list.style.width) - BESIDE_THE_NAME_PX;
        const letters: number = (this.textContent || "").length;

        return Math.ceil((letters * LETTER_WIDTH_PX) / room) * LINE_HEIGHT_PX;
      },
    });
  };

  // The browser has drawn the rows, and says that their size changed.
  const drawRows: () => void = (): void => {
    act(() => {
      for (const observer of [...observers]) {
        observer();
      }
    });
  };

  // The list's width once its rows are drawn.
  const openIn: (fieldWidth: number) => Promise<HTMLElement> = async (
    fieldWidth: number,
  ): Promise<HTMLElement> => {
    layOutFieldOf(fieldWidth);
    render(<Harness />);

    const list: HTMLElement = await openList();
    drawRows();

    return list;
  };

  const narrow: string = `${PEOPLE_SEARCH_POPUP_IN_FORM_WIDTH_PX}px`;

  beforeEach(() => {
    observers = [];
    giveNamesTheirStyles();

    // jsdom has no ResizeObserver; a browser has.
    (window as unknown as Record<string, unknown>)["ResizeObserver"] = class {
      private readonly callback: () => void;

      public constructor(callback: () => void) {
        this.callback = callback;
      }

      public observe(): void {
        observers.push(this.callback);
      }

      public unobserve(): void {}

      public disconnect(): void {
        observers = observers.filter((observer: () => void): boolean => {
          return observer !== this.callback;
        });
      }
    };
  });

  afterEach(() => {
    styles?.remove();
    delete (window as unknown as Record<string, unknown>)["ResizeObserver"];

    if (offsetHeight) {
      Object.defineProperty(
        HTMLElement.prototype,
        "offsetHeight",
        offsetHeight,
      );
    } else {
      delete (HTMLElement.prototype as unknown as Record<string, unknown>)[
        "offsetHeight"
      ];
    }
  });

  test("leaves room beside it in a dialog's field, while names fit on two lines", async () => {
    nameSchedules([PRIMARY, SECONDARY, TWO_LINES]);

    expect((await openIn(FIELD_IN_A_DIALOG_PX)).style.width).toBe(narrow);
    // The dialog's own button is as far to the end as the field goes.
    expect(PEOPLE_SEARCH_POPUP_IN_FORM_WIDTH_PX).toBeLessThan(
      FIELD_IN_A_DIALOG_PX * 0.75,
    );
  });

  test("is the field's once a name needs a third line", async () => {
    nameSchedules([PRIMARY, LONGEST]);

    expect((await openIn(FIELD_IN_A_DIALOG_PX)).style.width).toBe(
      `${FIELD_IN_A_DIALOG_PX}px`,
    );
  });

  test("stops at a line that still reads well, in a field as wide as the page", async () => {
    nameSchedules([PRIMARY, LONGEST]);

    expect((await openIn(900)).style.width).toBe(
      `${PEOPLE_SEARCH_POPUP_MAX_WIDTH_PX}px`,
    );
  });

  test("gives a long name the list's own width in a smaller field, on a phone say", async () => {
    nameSchedules([PRIMARY, LONGEST]);

    expect((await openIn(200)).style.width).toBe(
      `${PEOPLE_SEARCH_POPUP_WIDTH_PX}px`,
    );
  });

  test("grows when a search brings a long name, and stays as wide until the list closes", async () => {
    const wide: string = `${FIELD_IN_A_DIALOG_PX}px`;

    nameSchedules([PRIMARY, SECONDARY]);
    const list: HTMLElement = await openIn(FIELD_IN_A_DIALOG_PX);
    expect(list.style.width).toBe(narrow);

    const search: (text: string, finds: string) => Promise<void> = async (
      text: string,
      finds: string,
    ): Promise<void> => {
      nameSchedules([finds]);
      fireEvent.change(screen.getByRole("combobox"), {
        target: { value: text },
      });
      await waitFor(() => {
        expect(rowsOf(PeoplePickerKind.OnCallSchedule).map(seenText)).toEqual([
          finds,
        ]);
      });
      drawRows();
    };

    await search("customer", LONGEST);
    expect(list.style.width).toBe(wide);

    // Nothing in it needs the room any more: it does not jump back.
    await search("alpha", PRIMARY);
    expect(list.style.width).toBe(wide);

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });

    const again: HTMLElement = await openList();
    drawRows();
    expect(again.style.width).toBe(narrow);
  });

  test("counts a name's lines once the name has its styles, a moment after it is on the page", async () => {
    styles?.remove();
    nameSchedules([LONGEST]);

    const list: HTMLElement = await openIn(FIELD_IN_A_DIALOG_PX);
    expect(list.style.width).toBe(narrow);

    giveNamesTheirStyles();
    drawRows();
    expect(list.style.width).toBe(`${FIELD_IN_A_DIALOG_PX}px`);
  });

  test("watches nothing once the list is closed", async () => {
    nameSchedules([PRIMARY]);
    await openIn(FIELD_IN_A_DIALOG_PX);
    expect(observers).toHaveLength(1);

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => {
      expect(observers).toHaveLength(0);
    });
  });
});

describe("a pick's chip", () => {
  test("says the whole name, so two picks can be told apart", async () => {
    render(<Harness kinds={[PeoplePickerKind.OnCallSchedule]} />);
    await openList();

    fireEvent.click(screen.getByRole("option", { name: PRIMARY }));
    fireEvent.click(screen.getByRole("option", { name: SECONDARY }));

    const chips: Array<HTMLElement> =
      await screen.findAllByTestId("people-chip");

    expect(chips).toHaveLength(2);

    for (const [index, name] of [PRIMARY, SECONDARY].entries()) {
      const words: HTMLElement = within(chips[index]!).getByText(name);

      expect(words).toHaveClass("whitespace-normal");
      expect(words).not.toHaveClass("truncate");
      expect(words.className).not.toContain("line-clamp");
    }
  });
});
