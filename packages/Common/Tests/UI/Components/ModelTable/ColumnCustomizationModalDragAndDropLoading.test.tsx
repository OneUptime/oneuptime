import ColumnCustomizationModal from "../../../../UI/Components/ModelTable/ColumnCustomizationModal";
import {
  CustomizableColumn,
  ModelTableColumn,
} from "../../../../UI/Components/ModelTable/ColumnPreference";
import { getLoadedDragAndDrop } from "../../../../UI/Components/DragAndDrop/DragAndDropLoader";
import FieldType from "../../../../UI/Components/Types/FieldType";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import getJestMockFunction, { MockFunction } from "../../../MockType";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  RenderResult,
  waitFor,
} from "@testing-library/react";
import React from "react";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * The "Customize columns" picker loads react-beautiful-dnd as it opens
 * (DragAndDropLoader, #12416). It imported the library itself, and every
 * model table imports the picker: every table page of the Dashboard and
 * the Admin Dashboard downloaded the library, some 31 KB gzipped with the
 * react-redux it runs on, before it could draw - though few readers ever
 * open the picker.
 *
 * What is pinned, in this order (a test file loads the library once, so the
 * order is part of the test):
 *
 *   - importing the picker does not load the library;
 *   - the picker opens with every column drawn at once, grips included,
 *     exactly as they will look once the library is there, and its arrows
 *     move a column before the library has arrived;
 *   - its grips drag once it has: Status moves to the top from the
 *     keyboard, and Save keeps the order;
 *   - a picker opened after that drags from its first frame.
 */

const mockLibrary: { requires: number } = { requires: 0 };

jest.mock("react-beautiful-dnd", () => {
  mockLibrary.requires++;
  return jest.requireActual("react-beautiful-dnd");
});

const SPACE: { keyCode: number; key: string } = { keyCode: 32, key: " " };
const ARROW_UP: { keyCode: number; key: string } = {
  keyCode: 38,
  key: "ArrowUp",
};

const makeEntry: (data: {
  id: string;
  title: string;
}) => CustomizableColumn<Monitor> = (data: {
  id: string;
  title: string;
}): CustomizableColumn<Monitor> => {
  const column: ModelTableColumn<Monitor> = {
    field: { name: true },
    title: data.title,
    type: FieldType.Text,
  };

  return { id: data.id, column: column, isVisible: true, isPinned: false };
};

const COLUMNS: Array<CustomizableColumn<Monitor>> = [
  makeEntry({ id: "name", title: "Monitor Name" }),
  makeEntry({ id: "currentMonitorStatus", title: "Status" }),
  makeEntry({ id: "description", title: "Description" }),
];

const renderPicker: () => { view: RenderResult; onSave: MockFunction } = (): {
  view: RenderResult;
  onSave: MockFunction;
} => {
  const onSave: MockFunction = getJestMockFunction();

  const view: RenderResult = render(
    <ColumnCustomizationModal<Monitor>
      columns={COLUMNS}
      onSave={onSave}
      onClose={getJestMockFunction()}
      onReset={getJestMockFunction()}
    />,
  );

  return { view, onSave };
};

const grips: (view: RenderResult) => Array<HTMLElement> = (
  view: RenderResult,
): Array<HTMLElement> => {
  return view.getAllByTitle("Drag to reorder");
};

// What react-beautiful-dnd adds to wire a row and its grip up.
const isWiringAttribute: (name: string) => boolean = (
  name: string,
): boolean => {
  return (
    name.startsWith("data-rbd-") ||
    name === "aria-describedby" ||
    name === "draggable" ||
    name === "tabindex" ||
    name === "role" ||
    name === "style"
  );
};

/*
 * React's useId values (":r3:"): the rows are drawn anew inside the library's
 * wrappers once it arrives, and their controls take new ones - a label still
 * names its own box, and nothing the reader sees changes.
 */
const withoutReactIds: (value: string) => string = (value: string): string => {
  return value.replace(/:r[0-9a-z]+:/g, ":id:");
};

// The columns' list as drawn, without that wiring: what the reader sees.
const drawnList: (view: RenderResult) => string = (
  view: RenderResult,
): string => {
  const list: HTMLElement = view
    .getByLabelText("Columns")
    .cloneNode(true) as HTMLElement;

  for (const element of [list, ...Array.from(list.querySelectorAll("*"))]) {
    for (const name of element.getAttributeNames()) {
      if (isWiringAttribute(name)) {
        element.removeAttribute(name);
      } else {
        element.setAttribute(
          name,
          withoutReactIds(element.getAttribute(name) || ""),
        );
      }
    }
  }

  return list.outerHTML;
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

const rowTitles: (view: RenderResult) => Array<string> = (
  view: RenderResult,
): Array<string> => {
  return grips(view).map((grip: HTMLElement): string => {
    return (grip.getAttribute("aria-label") || "").replace(
      "Drag to reorder ",
      "",
    );
  });
};

afterEach(() => {
  cleanup();
  window.localStorage.clear();
});

describe("the column picker and the drag-and-drop library (#12416)", () => {
  test("importing the picker does not load the library", () => {
    expect(mockLibrary.requires).toBe(0);
    expect(getLoadedDragAndDrop()).toBeNull();
  });

  test("opens with every column and grip drawn at once, its arrows move a column before the library is there, and its grips drag once it is", async () => {
    const { view, onSave } = renderPicker();

    // The first frame: every column, every grip, before the library.
    expect(getLoadedDragAndDrop()).toBeNull();
    expect(rowTitles(view)).toEqual(["Monitor Name", "Status", "Description"]);
    expect(grips(view)[0]).not.toHaveAttribute(
      "data-rbd-drag-handle-draggable-id",
    );

    const firstFrame: string = drawnList(view);

    // The arrows need no library: Description moves up one place.
    fireEvent.click(view.getByTestId("column-move-up-description"));
    expect(rowTitles(view)).toEqual(["Monitor Name", "Description", "Status"]);

    await waitFor(() => {
      expect(grips(view)[0]).toHaveAttribute(
        "data-rbd-drag-handle-draggable-id",
        "name",
      );
    });

    expect(mockLibrary.requires).toBe(1);

    // Put back, the list is drawn as it was in the first frame: nothing moved as the library arrived.
    fireEvent.click(view.getByTestId("column-move-down-description"));
    expect(drawnList(view)).toBe(firstFrame);

    // And the grips drag: Status moves to the top from the keyboard.
    const grip: HTMLElement = grips(view)[1]!;
    grip.focus();
    await press(grip, SPACE);
    await press(grip, ARROW_UP);
    await press(grip, SPACE);
    // The drop animation has to finish before onDragEnd is called.
    await wait(400);

    expect(rowTitles(view)).toEqual(["Status", "Monitor Name", "Description"]);

    fireEvent.click(view.getByTestId("modal-footer-submit-button"));

    expect(
      (onSave.mock.calls[0]![0] as Array<CustomizableColumn<Monitor>>).map(
        (entry: CustomizableColumn<Monitor>): string => {
          return entry.id;
        },
      ),
    ).toEqual(["currentMonitorStatus", "name", "description"]);
  });

  test("a picker opened once the library is there drags from its first frame", () => {
    const { view } = renderPicker();

    expect(
      grips(view).map((grip: HTMLElement): string | null => {
        return grip.getAttribute("data-rbd-drag-handle-draggable-id");
      }),
    ).toEqual(["name", "currentMonitorStatus", "description"]);
    // Loaded once, for every picker after the first.
    expect(mockLibrary.requires).toBe(1);
  });
});
