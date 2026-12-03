import Monitor from "../../../../Models/DatabaseModels/Monitor";
import StatusPageResource from "../../../../Models/DatabaseModels/StatusPageResource";
import ResourceList from "../../../../UI/Components/StatusPage/ResourceList";
import { getLoadedDragAndDrop } from "../../../../UI/Components/DragAndDrop/DragAndDropLoader";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React, { ReactElement } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A status page group's resource list loads react-beautiful-dnd itself, the
 * first time a list whose rows can be reordered is drawn (DragAndDropLoader,
 * #12416). It imported the library, so every page that draws the list
 * downloaded it before it could draw, a filtered list included, which
 * cannot be reordered.
 *
 * What is pinned, in this order (a test file loads the library once, so the
 * order is part of the test):
 *
 *   - a list that cannot be reordered never loads it;
 *   - one that can draws every row at once, its grip included, exactly as
 *     it will look once the library is there;
 *   - its grips drag once it has arrived: a row moved up from the keyboard
 *     is reported by its positions;
 *   - a list drawn after that drags from its first frame.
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

const makeResource: (id: string, monitorName: string) => StatusPageResource = (
  id: string,
  monitorName: string,
): StatusPageResource => {
  const resource: StatusPageResource = new StatusPageResource();
  resource._id = id;

  const monitor: Monitor = new Monitor();
  monitor._id = `monitor-${id}`;
  monitor.name = monitorName;
  resource.monitor = monitor;

  return resource;
};

const RESOURCES: Array<StatusPageResource> = [
  makeResource("resource-api", "API"),
  makeResource("resource-database", "Database"),
  makeResource("resource-cache", "Cache"),
];

let onReorder: ReturnType<typeof jest.fn>;

const renderList: (isReorderable: boolean) => void = (
  isReorderable: boolean,
): void => {
  render(
    <ResourceList
      statusPageResources={RESOURCES}
      listKey="test"
      getResourceElement={(
        statusPageResource: StatusPageResource,
      ): ReactElement => {
        return <span>{statusPageResource.monitor?.name || "Unknown"}</span>;
      }}
      isEditable={true}
      isDeleteable={true}
      isReorderable={isReorderable}
      isSelectable={false}
      selectedResourceIds={new Set<string>()}
      isAllSelected={false}
      isSelectionIndeterminate={false}
      onToggleResourceSelected={() => {}}
      onToggleAllSelected={() => {}}
      onEdit={() => {}}
      onDelete={() => {}}
      onShowId={() => {}}
      onReorder={onReorder as never}
      visibleCount={100}
      onShowMore={() => {}}
      emptyState={<div data-testid="empty-state">Nothing here</div>}
    />,
  );
};

const grips: () => Array<HTMLElement> = (): Array<HTMLElement> => {
  return screen.queryAllByTestId("status-page-resource-row-drag-handle");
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

// The rows as drawn, without that wiring: what the page shows.
const drawnRows: () => string = (): string => {
  const rows: HTMLElement = screen
    .getByTestId("status-page-resource-rows")
    .cloneNode(true) as HTMLElement;

  for (const element of [rows, ...Array.from(rows.querySelectorAll("*"))]) {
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

  return rows.outerHTML;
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
  onReorder = jest.fn();
});

afterEach(() => {
  cleanup();
});

describe("a resource list that cannot be reordered", () => {
  test("never loads the drag-and-drop library", async () => {
    renderList(false);

    expect(screen.getAllByTestId("status-page-resource-row")).toHaveLength(
      RESOURCES.length,
    );
    expect(grips()).toHaveLength(0);

    await wait(10);

    expect(mockLibrary.requires).toBe(0);
    expect(getLoadedDragAndDrop()).toBeNull();
  });
});

describe("a resource list that can be reordered", () => {
  test("draws every row and grip at once, as they will look, and they drag once the library is there", async () => {
    renderList(true);

    // The first frame: every row, every grip, named.
    expect(getLoadedDragAndDrop()).toBeNull();
    expect(grips()).toHaveLength(RESOURCES.length);
    expect(grips()[1]).toHaveAccessibleName("Reorder Database");
    expect(grips()[0]).not.toHaveAttribute("data-rbd-drag-handle-draggable-id");

    const firstFrame: string = drawnRows();

    await waitFor(() => {
      expect(grips()[0]).toHaveAttribute(
        "data-rbd-drag-handle-draggable-id",
        "resource-api",
      );
    });

    // Nothing the page shows moved or changed as the library arrived.
    expect(drawnRows()).toBe(firstFrame);
    expect(mockLibrary.requires).toBe(1);

    // And the grips drag: Cache moves up one place.
    const grip: HTMLElement = grips()[2]!;
    grip.focus();
    await press(grip, SPACE);
    await press(grip, ARROW_UP);
    await press(grip, SPACE);
    // The drop animation has to finish before onDragEnd is called.
    await wait(400);

    expect(onReorder.mock.calls).toEqual([[2, 1]]);
  });

  test("drags from its first frame once a list has loaded the library", () => {
    renderList(true);

    expect(
      grips().map((grip: HTMLElement): string | null => {
        return grip.getAttribute("data-rbd-drag-handle-draggable-id");
      }),
    ).toEqual(["resource-api", "resource-database", "resource-cache"]);
    // Loaded once, for every list after the first.
    expect(mockLibrary.requires).toBe(1);
  });
});
