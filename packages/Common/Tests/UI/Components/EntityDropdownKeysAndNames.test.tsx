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
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A RECORD PICKER'S LIST: WHOLE NAMES, FOUND BY THEIR WORDS, AND THE OPTION
 * THE ARROW KEYS ARE ON IN SIGHT (#14304).
 *
 * The focus stays in the search box while the arrow keys move through the
 * list. The list did not follow them: after a few presses the option Enter
 * would pick was below its edge, and a screen reader was told of none.
 */

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
    },
  };
});

import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import { DropdownOption } from "../../../UI/Components/Dropdown/Dropdown";
import EntityDropdown from "../../../UI/Components/EntityDropdown/EntityDropdown";

const PRIMARY: string = "Alpha Service - Team X - Primary";
const SECONDARY: string = "Alpha Service - Team X - Secondary";
const BETA: string = "Beta Service - Team Y - Primary";

const OPTIONS: Array<DropdownOption> = [
  { value: "s1", label: PRIMARY },
  { value: "s2", label: SECONDARY },
  { value: "s3", label: BETA },
];

let scrolled: Array<string> = [];

beforeEach(() => {
  scrolled = [];

  // jsdom has no scrollIntoView: record what the list brings into view.
  (
    Element.prototype as unknown as { scrollIntoView: () => void }
  ).scrollIntoView = function (this: Element): void {
    scrolled.push(this.textContent || "");
  };
});

afterEach(() => {
  cleanup();
  getListMock.mockReset();
  delete (Element.prototype as unknown as { scrollIntoView?: unknown })
    .scrollIntoView;
});

function searchBox(): HTMLElement {
  return screen.getByRole("combobox", { name: "Schedule" });
}

function press(key: string): void {
  fireEvent.keyDown(searchBox(), { key });
}

function option(name: string): HTMLElement {
  return screen.getByRole("option", { name });
}

function names(): Array<string> {
  return screen.queryAllByRole("option").map((row: HTMLElement): string => {
    return row.textContent || "";
  });
}

describe("a list the picker holds", () => {
  const onChange: MockFunction = getJestMockFunction();

  beforeEach(() => {
    onChange.mockReset();
    render(
      <EntityDropdown
        ariaLabel="Schedule"
        options={OPTIONS}
        onChange={(value: unknown): void => {
          onChange(value);
        }}
      />,
    );
    fireEvent.focus(searchBox());
  });

  test("shows every name whole", () => {
    for (const name of [PRIMARY, SECONDARY, BETA]) {
      const words: HTMLElement = within(option(name)).getByText(name);

      expect(words).toHaveClass("whitespace-normal");
      expect(words).not.toHaveClass("truncate");
      expect(words.parentElement).not.toHaveClass("truncate");
    }
  });

  test.each([
    ["alpha primary", [PRIMARY]],
    ["primary", [PRIMARY, BETA]],
    ["team  ALPHA", [PRIMARY, SECONDARY]],
    ["alpha beta", []],
  ])("finds by '%s'", (typed: string, found: Array<string>) => {
    fireEvent.change(searchBox(), { target: { value: typed } });

    expect(names()).toEqual(found);
  });

  test("a key names the option it moves to, and brings it into sight", () => {
    expect(searchBox()).toHaveAttribute(
      "aria-controls",
      screen.getByRole("listbox").id,
    );
    expect(searchBox()).not.toHaveAttribute("aria-activedescendant");

    press("ArrowDown");
    press("ArrowDown");

    expect(searchBox()).toHaveAttribute(
      "aria-activedescendant",
      option(SECONDARY).id,
    );
    expect(scrolled).toEqual([PRIMARY, SECONDARY]);

    press("Enter");
    expect(onChange).toHaveBeenLastCalledWith("s2");
  });

  test("the keys go round: up from the first is the last, and back", () => {
    press("ArrowUp");
    expect(scrolled).toEqual([BETA]);

    press("ArrowDown");
    expect(scrolled).toEqual([BETA, PRIMARY]);
  });

  test("the pointer moves the active option and scrolls nothing", () => {
    fireEvent.mouseEnter(option(BETA));

    expect(searchBox()).toHaveAttribute(
      "aria-activedescendant",
      option(BETA).id,
    );
    expect(scrolled).toEqual([]);

    press("ArrowUp");
    expect(scrolled).toEqual([SECONDARY]);
  });

  test("a closed list names no option", () => {
    press("ArrowDown");
    press("Escape");

    expect(screen.queryByRole("listbox")).toBeNull();
    expect(searchBox()).not.toHaveAttribute("aria-activedescendant");
    expect(searchBox()).not.toHaveAttribute("aria-controls");
  });
});

describe("a list read from the server, with a tab of labels", () => {
  beforeEach(() => {
    getListMock.mockImplementation(
      async (request: { modelType: unknown }): Promise<unknown> => {
        const rows: Array<{ _id?: string; name?: string }> = (
          request.modelType === Label
            ? ["Production - Europe - Frankfurt", "Production - Europe - Paris"]
            : [PRIMARY, SECONDARY]
        ).map((name: string, index: number) => {
          const row: Label | Monitor =
            request.modelType === Label ? new Label() : new Monitor();
          row._id = `0000000${index}-0000-4000-8000-000000000000`;
          row.name = name;
          return row as { _id?: string; name?: string };
        });

        return { data: rows, count: rows.length, skip: 0, limit: 50 };
      },
    );
  });

  test("the keys move through the labels too, each named and in sight", async () => {
    render(
      <EntityDropdown
        ariaLabel="Schedule"
        modelType={Monitor}
        labelField="name"
        valueField="_id"
        isMultiSelect={true}
      />,
    );
    fireEvent.focus(searchBox());
    await screen.findByRole("option", { name: PRIMARY });

    fireEvent.click(screen.getByRole("tab", { name: "Labels" }));

    const frankfurt: HTMLElement = await screen.findByRole("option", {
      name: "Production - Europe - Frankfurt",
    });

    expect(
      within(frankfurt).getByText("Production - Europe - Frankfurt"),
    ).toHaveClass("whitespace-normal");
    // The option of the other list is not the active one of this one.
    expect(searchBox()).not.toHaveAttribute("aria-activedescendant");

    press("ArrowDown");

    await waitFor(() => {
      expect(searchBox()).toHaveAttribute(
        "aria-activedescendant",
        frankfurt.id,
      );
    });
    expect(scrolled).toEqual(["Production - Europe - Frankfurt"]);
  });
});
