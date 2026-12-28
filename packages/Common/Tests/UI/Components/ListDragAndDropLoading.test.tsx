import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import List, { ComponentProps } from "../../../UI/Components/List/List";
import { getLoadedDragAndDrop } from "../../../UI/Components/DragAndDrop/DragAndDropLoader";
import { DRAG_HANDLE_USAGE_INSTRUCTIONS } from "../../../UI/Components/Table/Table";
import FieldType from "../../../UI/Components/Types/FieldType";

/*
 * A list of cards that reorders them loads react-beautiful-dnd itself, the
 * first time one is drawn (DragAndDropLoader, #12416). The list imported
 * the library, and every model table imports the list for its cards view:
 * every table page of the Dashboard and the Admin Dashboard downloaded the
 * library before it could draw, though few lists drag a card.
 *
 * What is pinned, in this order (a test file loads the library once, so the
 * order is part of the test):
 *
 *   - a list whose cards stay where they are never loads it;
 *   - one that reorders draws every card at once, its grip included,
 *     exactly as it will look once the library is there;
 *   - its grips drag once it has arrived;
 *   - a list drawn after that drags from its first frame.
 */

const mockLibrary: { requires: number } = { requires: 0 };

jest.mock("react-beautiful-dnd", () => {
  mockLibrary.requires++;
  return jest.requireActual("react-beautiful-dnd");
});

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, opts?: { defaultValue?: string }): string => {
          return opts?.defaultValue ?? key;
        },
      };
    },
  };
});

interface Rule {
  _id: string;
  name: string;
  order: number;
}

const RULES: Array<Rule> = [
  { _id: "first", name: "Primary on-call", order: 1 },
  { _id: "second", name: "Secondary on-call", order: 2 },
  { _id: "third", name: "Engineering manager", order: 3 },
];

const SPACE: { keyCode: number; key: string } = { keyCode: 32, key: " " };
const ARROW_UP: { keyCode: number; key: string } = {
  keyCode: 38,
  key: "ArrowUp",
};

let onDragDrop: ReturnType<typeof jest.fn>;

const renderList: (props?: Partial<ComponentProps<Rule>>) => void = (
  props?: Partial<ComponentProps<Rule>>,
): void => {
  render(
    <List<Rule>
      data={RULES}
      id="escalation-rules"
      fields={[{ title: "Name", key: "name", fieldType: FieldType.Text }]}
      onNavigateToPage={() => {}}
      currentPageNumber={1}
      totalItemsCount={RULES.length}
      itemsOnPage={50}
      error=""
      isLoading={false}
      singularLabel="Rule"
      pluralLabel="Rules"
      enableDragAndDrop={true}
      dragDropIdField="_id"
      dragDropIndexField="order"
      onDragDrop={onDragDrop as never}
      itemToString={(rule: Rule): string => {
        return `Rule: ${rule.name}`;
      }}
      {...(props || {})}
    />,
  );
};

const grips: () => Array<HTMLElement> = (): Array<HTMLElement> => {
  return screen.getAllByTestId("drag-handle");
};

// What react-beautiful-dnd adds to wire a card and its grip up.
const isWiringAttribute: (name: string) => boolean = (
  name: string,
): boolean => {
  return (
    name.startsWith("data-rbd-") ||
    name === "aria-describedby" ||
    name === "draggable" ||
    name === "style"
  );
};

// The cards as drawn, without that wiring: what the page shows.
const drawnCards: () => string = (): string => {
  const cards: HTMLElement = screen
    .getByTestId("list-content")
    .cloneNode(true) as HTMLElement;

  for (const element of [cards, ...Array.from(cards.querySelectorAll("*"))]) {
    for (const name of element.getAttributeNames()) {
      if (isWiringAttribute(name)) {
        element.removeAttribute(name);
      }
    }
  }

  return cards.outerHTML;
};

const wait: (ms: number) => Promise<void> = async (
  ms: number,
): Promise<void> => {
  await act(async () => {
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, ms);
    });
  });
};

const press: (
  element: HTMLElement,
  key: { keyCode: number; key: string },
) => Promise<void> = async (
  element: HTMLElement,
  key: { keyCode: number; key: string },
): Promise<void> => {
  await act(async () => {
    fireEvent.keyDown(element, key);
  });
  await wait(30);
};

beforeEach(() => {
  onDragDrop = jest.fn();
});

afterEach(() => {
  cleanup();
});

describe("a list whose cards stay where they are", () => {
  test("never loads the drag-and-drop library", async () => {
    renderList({ enableDragAndDrop: false });

    expect(screen.getAllByText(/on-call|manager/)).toHaveLength(RULES.length);
    expect(screen.queryAllByTestId("drag-handle")).toHaveLength(0);

    await wait(10);

    expect(mockLibrary.requires).toBe(0);
    expect(getLoadedDragAndDrop()).toBeNull();
  });
});

describe("a list that reorders its cards", () => {
  test("draws every card and grip at once, as they will look, and they drag once the library is there", async () => {
    renderList();

    // The first frame: every card, every grip, named and focusable.
    expect(getLoadedDragAndDrop()).toBeNull();
    expect(grips()).toHaveLength(RULES.length);
    expect(grips()[1]).toHaveAccessibleName(
      "Drag to reorder Rule: Secondary on-call",
    );
    expect(grips()[1]).toHaveAttribute("tabindex", "0");
    // Not wired up yet: Space picks nothing up, and nothing breaks.
    expect(grips()[0]).not.toHaveAttribute("data-rbd-drag-handle-draggable-id");

    const firstFrame: string = drawnCards();

    fireEvent.keyDown(grips()[0]!, SPACE);

    await waitFor(() => {
      expect(grips()[0]).toHaveAttribute(
        "data-rbd-drag-handle-draggable-id",
        "first",
      );
    });

    // Nothing the page shows moved or changed as the library arrived.
    expect(drawnCards()).toBe(firstFrame);
    expect(document.body.textContent).toContain(DRAG_HANDLE_USAGE_INSTRUCTIONS);
    expect(mockLibrary.requires).toBe(1);

    // And the grips drag: the third card moves up one place.
    const grip: HTMLElement = grips()[2]!;
    grip.focus();
    await press(grip, SPACE);
    await press(grip, ARROW_UP);
    await press(grip, SPACE);
    // The drop animation has to finish before onDragEnd is called.
    await wait(400);

    expect(onDragDrop.mock.calls).toEqual([["third", 1, 2]]);
  });

  test("drags from its first frame once a list has loaded the library", () => {
    renderList();

    expect(
      grips().map((grip: HTMLElement): string | null => {
        return grip.getAttribute("data-rbd-drag-handle-draggable-id");
      }),
    ).toEqual(["first", "second", "third"]);
    // Loaded once, for every list after the first.
    expect(mockLibrary.requires).toBe(1);
  });
});
