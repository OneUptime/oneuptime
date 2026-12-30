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
 * THE PEOPLE SEARCH LIST OPENS WHERE ITS BUTTON IS, AND SCROLLS NOTHING.
 *
 * Opened from a button low on a page - Add people on a record's channel card
 * - the list jumped the whole page down and opened off the screen: for its
 * first frame it was left in the page's flow, past the page's end (the
 * Dashboard's Tailwind writes the rule for "fixed" only once it sees the
 * class), and focusing its search box there, or scrolling its first row
 * into view, scrolled the page to it. The list is fixed from its first
 * frame, its search box takes focus without scrolling, and no row is
 * scrolled into view before the list is placed.
 *
 * In a phone's dialog it opens above its button: a dialog stands at the foot of
 * the screen there, and the list was one row high under its last field, over the
 * dialog's buttons (#22203). Above its button it gets no lower while somebody
 * types, so the search box stays where it is.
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

import TeamMember from "../../../../Models/DatabaseModels/TeamMember";
import User from "../../../../Models/DatabaseModels/User";
import Email from "../../../../Types/Email";
import Name from "../../../../Types/Name";
import PeoplePicker from "../../../../UI/Components/PeoplePicker/PeoplePicker";
import PeopleSearchPopup, {
  ComponentProps as PeopleSearchPopupProps,
} from "../../../../UI/Components/PeoplePicker/PeopleSearchPopup";
import {
  PeoplePickerKind,
  PeoplePickerValue,
} from "../../../../UI/Components/PeoplePicker/PeoplePickerTypes";
import {
  ANCHORED_POPUP_BOUNDARY_ATTRIBUTE,
  AnchoredFieldPopup,
  AnchoredFieldPopupPosition,
} from "../../../../UI/Types/UseAnchoredFieldPopup";

function makeUser(id: string, name: string): User {
  const user: User = new User();
  user._id = id;
  user.name = new Name(name);
  user.email = new Email(`${name.split(" ")[0]!.toLowerCase()}@example.com`);
  return user;
}

function Harness(): ReactElement {
  const [value, setValue] = useState<PeoplePickerValue>({});

  return (
    <PeoplePicker
      kinds={[PeoplePickerKind.User]}
      value={value}
      onChange={setValue}
      addButtonText="Add people"
    />
  );
}

// The same field in a dialog's body, as Modal marks it.
function InDialog(): ReactElement {
  return (
    <div {...{ [ANCHORED_POPUP_BOUNDARY_ATTRIBUTE]: "true" }}>
      <Harness />
    </div>
  );
}

interface FocusCall {
  testId: string | null;
  options: FocusOptions | undefined;
}

interface ScrollCall {
  dialogVisibility: string | null;
}

let focusCalls: Array<FocusCall> = [];
let scrollCalls: Array<ScrollCall> = [];

beforeEach(() => {
  focusCalls = [];
  scrollCalls = [];
  // The people are the project's: the list reads the project off the page.
  window.history.replaceState(
    {},
    "",
    "/dashboard/11111111-1111-4111-8111-111111111111/incidents",
  );

  getListMock.mockImplementation(async (request: any): Promise<any> => {
    if (request.modelType !== TeamMember) {
      return { data: [], count: 0, skip: 0, limit: 0 };
    }

    const members: Array<TeamMember> = [
      makeUser("0000000e-0000-4000-8000-000000000001", "Ada Lovelace"),
      makeUser("0000000e-0000-4000-8000-000000000002", "Bob Stone"),
    ].map((user: User): TeamMember => {
      const member: TeamMember = new TeamMember();
      member.user = user;
      return member;
    });

    return { data: members, count: members.length, skip: 0, limit: 2 };
  });

  const originalFocus: (options?: FocusOptions) => void =
    HTMLElement.prototype.focus;

  jest.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (
    this: HTMLElement,
    options?: FocusOptions,
  ): void {
    focusCalls.push({
      testId: this.getAttribute("data-testid"),
      options: options,
    });
    originalFocus.call(this, options);
  });

  // jsdom has no scrollIntoView: record when the list asks for one.
  (
    Element.prototype as unknown as { scrollIntoView: () => void }
  ).scrollIntoView = function (this: Element): void {
    const dialog: HTMLElement | null = this.closest("[role=dialog]");
    scrollCalls.push({
      dialogVisibility: dialog ? dialog.style.visibility : null,
    });
  };
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  getListMock.mockReset();
});

async function openList(): Promise<HTMLElement> {
  fireEvent.click(screen.getByRole("button", { name: /Add people/ }));

  const dialog: HTMLElement = await screen.findByRole("dialog");
  await within(dialog).findAllByRole("option");

  return dialog;
}

describe("the people search list's placement", () => {
  test("is fixed from its first frame, by its own style, not only by a class", async () => {
    render(<Harness />);

    const dialog: HTMLElement = await openList();

    expect(dialog.style.position).toBe("fixed");
    expect(dialog).toHaveClass("fixed");
  });

  test("its search box takes focus without scrolling the page", async () => {
    render(<Harness />);

    await openList();

    const searchFocus: Array<FocusCall> = focusCalls.filter(
      (call: FocusCall) => {
        return call.testId === "people-search-input";
      },
    );

    expect(searchFocus.length).toBeGreaterThan(0);

    for (const call of searchFocus) {
      expect(call.options).toEqual({ preventScroll: true });
    }

    expect(screen.getByTestId("people-search-input")).toHaveFocus();
  });

  test("its first row is kept in view once the list is placed", async () => {
    render(<Harness />);

    await openList();

    // The list is placed after its rows render; on a busy CI runner that can be a frame later.
    await waitFor(() => {
      expect(scrollCalls.length).toBeGreaterThan(0);
    });

    for (const call of scrollCalls) {
      expect(call.dialogVisibility).toBe("visible");
    }
  });

  /*
   * In a browser the rows can arrive before the list is placed at its
   * button (a quick answer, a button low on the page). Until it is placed,
   * nothing in it may scroll the page: no row into view, no focus.
   */
  test("scrolls no row into view and takes no focus while it waits to be placed", async () => {
    const openWithPosition: (
      position: AnchoredFieldPopupPosition | null,
    ) => AnchoredFieldPopup = (
      position: AnchoredFieldPopupPosition | null,
    ): AnchoredFieldPopup => {
      return {
        isPopupOpen: true,
        popupPosition: position,
        popupRef: { current: null },
        popupId: "people-search-placement",
        portalTarget: document.body,
      } as unknown as AnchoredFieldPopup;
    };

    const props: Omit<PeopleSearchPopupProps, "popup"> = {
      kinds: [PeoplePickerKind.User],
      selectedKeys: new Set<string>(),
      selectionMode: "add",
      onPick: (): void => {},
      ariaLabel: "Add people",
    };

    const { rerender } = render(
      <PeopleSearchPopup popup={openWithPosition(null)} {...props} />,
    );

    // Hidden until placed: found among what is hidden.
    const dialog: HTMLElement = await screen.findByRole("dialog", {
      hidden: true,
    });
    await within(dialog).findAllByRole("option", { hidden: true });

    expect(dialog.style.visibility).toBe("hidden");
    expect(scrollCalls).toEqual([]);
    expect(
      focusCalls.filter((call: FocusCall) => {
        return call.testId === "people-search-input";
      }),
    ).toEqual([]);

    rerender(
      <PeopleSearchPopup
        popup={openWithPosition({
          top: 120,
          bottom: undefined,
          left: 40,
          maxHeight: 380,
          width: 320,
        })}
        {...props}
      />,
    );

    await waitFor(() => {
      expect(scrollCalls.length).toBeGreaterThan(0);
    });

    for (const call of scrollCalls) {
      expect(call.dialogVisibility).toBe("visible");
    }

    expect(screen.getByTestId("people-search-input")).toHaveFocus();
  });
});

/*
 * jsdom lays nothing out: here a list is as high as its rows, within what its
 * style asks for.
 */
describe("the list of a form's field", () => {
  const PHONE: [number, number] = [390, 844];
  const LAPTOP: [number, number] = [1280, 720];
  const BUTTON_PX: number = 30;
  const SEARCH_BOX_PX: number = 60;
  const ROW_PX: number = 52;

  const windowSize: [number, number] = [window.innerWidth, window.innerHeight];
  const offsetHeight: PropertyDescriptor | undefined =
    Object.getOwnPropertyDescriptor(HTMLElement.prototype, "offsetHeight");

  const useWindowOf: (size: [number, number]) => void = ([width, height]: [
    number,
    number,
  ]): void => {
    window.innerWidth = width;
    window.innerHeight = height;
  };

  // Where the button is, and the end of the dialog's body around it.
  const placeButtonAt: (top: number, dialogBodyBottom?: number) => void = (
    top: number,
    dialogBodyBottom: number = window.innerHeight,
  ): void => {
    jest
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockImplementation(function (this: HTMLElement): DOMRect {
        const bottom: number = this.hasAttribute(
          ANCHORED_POPUP_BOUNDARY_ATTRIBUTE,
        )
          ? dialogBodyBottom
          : top + BUTTON_PX;

        return {
          x: 24,
          y: top,
          top: top,
          bottom: bottom,
          left: 24,
          right: 184,
          width: 160,
          height: bottom - top,
        } as DOMRect;
      });
  };

  const offer: (names: Array<string>) => void = (
    names: Array<string>,
  ): void => {
    getListMock.mockImplementation(async (): Promise<any> => {
      const members: Array<TeamMember> = names.map(
        (name: string, index: number): TeamMember => {
          const member: TeamMember = new TeamMember();
          member.user = makeUser(
            `0000000e-0000-4000-8000-00000000000${index + 1}`,
            name,
          );
          return member;
        },
      );

      return { data: members, count: members.length, skip: 0, limit: 20 };
    });
  };

  const typeAndFind: (
    text: string,
    names: Array<string>,
  ) => Promise<void> = async (
    text: string,
    names: Array<string>,
  ): Promise<void> => {
    offer(names);
    fireEvent.change(screen.getByTestId("people-search-input"), {
      target: { value: text },
    });
    await waitFor(() => {
      expect(screen.queryAllByRole("option")).toHaveLength(names.length);
    });
  };

  beforeEach(() => {
    useWindowOf(PHONE);
    Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
      configurable: true,
      get(this: HTMLElement): number {
        const rows: number = this.querySelectorAll('[role="option"]').length;

        return Math.max(
          parseFloat(this.style.minHeight || "0"),
          Math.min(
            parseFloat(this.style.maxHeight || "Infinity"),
            SEARCH_BOX_PX + rows * ROW_PX,
          ),
        );
      },
    });
    offer(["Ada Lovelace", "Bob Stone", "Cleo Diaz", "Dana Kim"]);
  });

  afterEach(() => {
    useWindowOf(windowSize);

    if (offsetHeight) {
      Object.defineProperty(
        HTMLElement.prototype,
        "offsetHeight",
        offsetHeight,
      );
    }
  });

  test("in a phone's dialog it opens above its button, off the picks and the dialog's buttons", async () => {
    // All of it has room under the button too, over what is there.
    placeButtonAt(410, 714);
    render(<InDialog />);

    const dialog: HTMLElement = await openList();

    expect(dialog.style.top).toBe("");
    expect(dialog.style.bottom).toBe(`${844 - 410 + 4}px`);
    expect(dialog.style.maxHeight).toBe("380px");
  });

  test("on a page of a phone it opens under its button", async () => {
    placeButtonAt(410);
    render(<Harness />);

    const dialog: HTMLElement = await openList();

    expect(dialog.style.top).toBe(`${410 + BUTTON_PX + 4}px`);
    expect(dialog.style.bottom).toBe("");
  });

  test("in a laptop's dialog it opens under its button, over the dialog's end", async () => {
    useWindowOf(LAPTOP);
    placeButtonAt(379, 500);
    render(<InDialog />);

    const dialog: HTMLElement = await openList();

    expect(dialog.style.top).toBe("413px");
    expect(dialog.style.bottom).toBe("");
    expect(dialog.style.maxHeight).toBe("299px");
  });

  test.each([
    ["a phone", PHONE, 630],
    // 78px under the button: too low to be useful, whatever the window.
    ["a laptop", LAPTOP, 600],
  ] as Array<[string, [number, number], number]>)(
    "above its button on %s it gets no lower while somebody types, so the search box stays where it is",
    async (
      _name: string,
      size: [number, number],
      buttonTop: number,
    ): Promise<void> => {
      useWindowOf(size);
      placeButtonAt(buttonTop);
      render(<InDialog />);

      const dialog: HTMLElement = await openList();
      const height: number = SEARCH_BOX_PX + 4 * ROW_PX;
      expect(dialog.offsetHeight).toBe(height);

      await typeAndFind("ada", ["Ada Lovelace"]);
      expect(dialog.offsetHeight).toBe(height);

      await typeAndFind("nobody", []);
      expect(dialog.offsetHeight).toBe(height);
      expect(dialog.style.bottom).toBe(`${size[1] - buttonTop + 4}px`);

      // More rows than it had: as high as they need, and no lower after them.
      await typeAndFind("", ["Ada", "Bob", "Cleo", "Dana", "Edda"]);
      expect(dialog.offsetHeight).toBe(height + ROW_PX);
      await typeAndFind("ada", ["Ada"]);
      expect(dialog.offsetHeight).toBe(height + ROW_PX);
    },
  );

  test("above its button it is never higher than the room there", async () => {
    placeButtonAt(630, 714);
    render(<InDialog />);

    const dialog: HTMLElement = await openList();
    await typeAndFind("ada", ["Ada Lovelace"]);

    // The dialog grew upwards.
    placeButtonAt(212, 714);
    fireEvent(window, new Event("resize"));

    await waitFor(() => {
      expect(dialog.style.maxHeight).toBe("200px");
    });
    expect(dialog.offsetHeight).toBe(200);
  });

  test("under its button it is as high as its rows", async () => {
    placeButtonAt(300);
    render(<Harness />);

    const dialog: HTMLElement = await openList();
    await typeAndFind("ada", ["Ada Lovelace"]);

    expect(dialog.style.minHeight).toBe("");
    expect(dialog.offsetHeight).toBe(SEARCH_BOX_PX + ROW_PX);
  });

  test("the next time it opens it is as high as its rows again", async () => {
    placeButtonAt(630, 714);
    render(<InDialog />);
    await openList();
    await typeAndFind("nobody", []);
    fireEvent.click(screen.getByRole("button", { name: /Add people/ }));
    expect(screen.queryByRole("dialog")).toBeNull();

    offer(["Ada Lovelace"]);
    const dialog: HTMLElement = await openList();
    await waitFor(() => {
      expect(screen.getAllByRole("option")).toHaveLength(1);
    });

    expect(dialog.offsetHeight).toBe(SEARCH_BOX_PX + ROW_PX);
  });
});
