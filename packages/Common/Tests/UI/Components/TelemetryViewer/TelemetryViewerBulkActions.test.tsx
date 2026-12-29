import { afterEach, describe, expect, test } from "@jest/globals";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  RenderResult,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import TelemetryViewer, {
  TELEMETRY_VIEWER_BULK_ROW_CLASS_NAME,
  TELEMETRY_VIEWER_LIST_TEST_ID,
  TELEMETRY_VIEWER_ROW_BOX_CLASS_NAME,
  TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID,
  TELEMETRY_VIEWER_SELECT_PAGE_WORDS_TEST_ID,
  TELEMETRY_VIEWER_SELECT_ROW_TEST_ID,
} from "../../../../UI/Components/TelemetryViewer/TelemetryViewer";
import { EveryMatch } from "../../../../UI/Components/BulkUpdate/BulkSelectAll";
import { LIST_PAGE_BOX_SLOT_CLASS_NAME } from "../../../../UI/Components/BulkUpdate/ListBulkHeader";
import {
  ListBulkActions,
  ListSelectAllMatching,
} from "../../../../UI/Components/BulkUpdate/useListSelection";
import { TABLE_SELECTED_ROW_CLASS_NAME } from "../../../../UI/Components/Table/TableLayout";
import {
  BULK_ROW_ACTIONS_TEST_ID,
  BULK_ROW_CLEAR_TEST_ID,
  BULK_ROW_COUNT_TEST_ID,
  BULK_ROW_SELECT_ALL_TEST_ID,
  BULK_ROW_TEST_ID,
  BulkActionButtonSchema,
  BulkActionOnClickProps,
} from "../../../../UI/Components/BulkUpdate/BulkUpdateForm";
import { runBulkAction } from "../../../../UI/Components/BulkUpdate/BulkActionRunner";
import { ButtonStyleType } from "../../../../UI/Components/Button/Button";
import IconProp from "../../../../Types/Icon/IconProp";
import TimeRange from "../../../../Types/Time/TimeRange";

/*
 * BULK ACTIONS ON A TELEMETRY LIST (TelemetryViewer's `bulk`).
 *
 * The exceptions list gave each exception a ⋯ with Resolve, Reopen,
 * Archive and Unarchive, and no way to act on several at once (#5248's
 * follow-up). The shared telemetry list now takes Bulk Actions as a table
 * does: a box beside each row, one in the list's header line for the page,
 * and, while some are ticked, the rest of that line - how many, in a chip
 * whose × clears them, and the actions' menu at its end - with a table's
 * progress and result dialog. One line either way, so ticking the first row
 * moves nothing. A list pages, so a selection is the page's ticked rows.
 * Left out, the list is drawn exactly as before.
 */

interface Row {
  id: string;
  name: string;
  isResolved: boolean;
}

const ROWS: Array<Row> = [
  { id: "1", name: "TypeError: x is undefined", isResolved: false },
  { id: "2", name: "RangeError: too deep", isResolved: false },
  { id: "3", name: "Error: socket hang up", isResolved: true },
];

function viewer(data: {
  items: Array<Row>;
  bulk?: ListBulkActions<Row> | undefined;
}): React.ReactElement {
  return (
    <TelemetryViewer<Row>
      items={data.items}
      isLoading={false}
      renderRow={(item: Row): React.ReactElement => {
        return <span data-testid={`row-${item.id}`}>{item.name}</span>;
      }}
      getRowKey={(item: Row): string => {
        return item.id;
      }}
      searchValue=""
      onSearchChange={(): void => {}}
      onSearchSubmit={(): void => {}}
      timeRange={{ range: TimeRange.PAST_ONE_HOUR }}
      onTimeRangeChange={(): void => {}}
      page={1}
      pageSize={50}
      totalCount={data.items.length}
      onPageChange={(): void => {}}
      onPageSizeChange={(): void => {}}
      itemLabel="exceptions"
      bulk={data.bulk}
    />
  );
}

const resolved: Array<string> = [];
let actionEnds: number = 0;

const resolveAction: BulkActionButtonSchema<Row> = {
  title: "Resolve",
  icon: IconProp.Check,
  buttonStyleType: ButtonStyleType.NORMAL,
  onClick: async (actionProps: BulkActionOnClickProps<Row>): Promise<void> => {
    await runBulkAction<Row>({
      actionProps: actionProps,
      step: async (row: Row): Promise<void> => {
        resolved.push(row.id);
      },
    });
  },
};

const BULK: ListBulkActions<Row> = {
  buttons: [resolveAction],
  singularLabel: "Exception",
  pluralLabel: "Exceptions",
  getItemId: (row: Row): string => {
    return row.id;
  },
  itemToString: (row: Row): string => {
    return row.name;
  },
  onActionEnd: (): void => {
    actionEnds++;
  },
};

function rowBoxes(): Array<HTMLInputElement> {
  return screen.getAllByTestId(
    TELEMETRY_VIEWER_SELECT_ROW_TEST_ID,
  ) as Array<HTMLInputElement>;
}

function pageBox(): HTMLInputElement {
  return screen.getByTestId(
    TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID,
  ) as HTMLInputElement;
}

// How many the header line says are selected, or null with none ticked.
function selectedCount(): string | null {
  const chip: HTMLElement | null = screen.queryByTestId(BULK_ROW_COUNT_TEST_ID);

  return chip ? chip.textContent : null;
}

function clearSelectionButton(): HTMLElement | null {
  return screen.queryByRole("button", { name: "Clear Selection" });
}

afterEach(() => {
  cleanup();
  resolved.length = 0;
  actionEnds = 0;
});

describe("a telemetry list without Bulk Actions", () => {
  test("is drawn as before: no boxes, no bar, each row as the list draws it", () => {
    render(viewer({ items: ROWS }));

    expect(
      screen.queryByTestId(TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID),
    ).toBeNull();
    expect(
      screen.queryByTestId(TELEMETRY_VIEWER_SELECT_ROW_TEST_ID),
    ).toBeNull();
    expect(screen.getByTestId("row-1").parentElement?.tagName).toBe("LI");
  });
});

describe("a telemetry list with Bulk Actions", () => {
  test("puts a box beside each row, named by the row, and one for the page", () => {
    render(viewer({ items: ROWS, bulk: BULK }));

    expect(rowBoxes()).toHaveLength(3);
    expect(rowBoxes()[0]).toHaveAttribute(
      "aria-label",
      "Select TypeError: x is undefined",
    );
    expect(pageBox()).toHaveAttribute(
      "aria-label",
      "Select all exceptions on this page",
    );
    // The row is still the list's own, beside its box.
    const row: HTMLElement = screen.getByTestId("row-1");
    expect(row.closest("li")).toContainElement(rowBoxes()[0]!);
    expect(row.closest("li")).toHaveAttribute("data-selected", "false");
  });

  test("says nothing of a selection until a row is ticked, then how many, a × to clear them and the actions", () => {
    render(viewer({ items: ROWS, bulk: BULK }));

    expect(selectedCount()).toBeNull();
    expect(clearSelectionButton()).toBeNull();

    fireEvent.click(rowBoxes()[0]!);
    fireEvent.click(rowBoxes()[1]!);

    expect(selectedCount()).toBe("2 selected");
    expect(clearSelectionButton()).toBeVisible();
    expect(screen.getByRole("button", { name: "Bulk Actions" })).toBeVisible();
    // A list pages: the page's box is its Select All, so the bar has none.
    expect(screen.queryByText("Select All Exceptions")).toBeNull();

    expect(screen.getByTestId("row-1").closest("li")).toHaveAttribute(
      "data-selected",
      "true",
    );
    expect(screen.getByTestId("row-1").closest("li")).toHaveClass(
      "bg-indigo-50",
    );

    // Two of three: the page's box is part-ticked.
    expect(pageBox().indeterminate).toBe(true);
    expect(pageBox().checked).toBe(false);

    fireEvent.click(clearSelectionButton()!);

    expect(clearSelectionButton()).toBeNull();
    expect(selectedCount()).toBeNull();
    for (const box of rowBoxes()) {
      expect(box.checked).toBe(false);
    }
  });

  test("is one line of the list's header: the page's box, then the count and Bulk Actions - no bar of its own, and no height of its own", () => {
    const { container } = render(viewer({ items: ROWS, bulk: BULK }));

    const header: HTMLElement = screen.getByTestId("telemetry-viewer-bulk");

    expect(header.className).toBe(TELEMETRY_VIEWER_BULK_ROW_CLASS_NAME);
    // As tall as Bulk Actions needs, ticked or not: the rows never move.
    expect(TELEMETRY_VIEWER_BULK_ROW_CLASS_NAME).toContain("min-h-[2.75rem]");
    expect(TELEMETRY_VIEWER_BULK_ROW_CLASS_NAME).toContain("items-center");

    fireEvent.click(rowBoxes()[0]!);

    // The count, its × and the menu sit in the header line, after the box.
    const line: HTMLElement = screen.getByTestId(BULK_ROW_TEST_ID);
    expect(header).toContainElement(line);
    expect(header).toContainElement(pageBox());
    expect(
      pageBox().compareDocumentPosition(line) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(line).toContainElement(screen.getByTestId(BULK_ROW_COUNT_TEST_ID));
    expect(screen.getByTestId(BULK_ROW_COUNT_TEST_ID)).toContainElement(
      screen.getByTestId(BULK_ROW_CLEAR_TEST_ID),
    );
    expect(line).toContainElement(screen.getByTestId(BULK_ROW_ACTIONS_TEST_ID));

    // A table's bar is a grey card of its own over the rows: not here.
    expect(container.querySelector(".rounded-xl.bg-gray-50")).toBeNull();
    expect(screen.queryByText("1 Exception Selected")).toBeNull();
  });

  test("the page's box says what it does beside it, and a press on those words ticks it", () => {
    render(viewer({ items: ROWS, bulk: BULK }));

    const words: HTMLElement = screen.getByTestId(
      TELEMETRY_VIEWER_SELECT_PAGE_WORDS_TEST_ID,
    );
    expect(words).toHaveTextContent("Select all exceptions on this page");
    expect(words).toBeVisible();
    // The words are the box's own label, so they name it and tick it.
    expect(words.closest("label")).toHaveAttribute("for", pageBox().id);
    expect(
      screen.getByRole("checkbox", {
        name: "Select all exceptions on this page",
      }),
    ).toBe(pageBox());

    fireEvent.click(words);

    for (const box of rowBoxes()) {
      expect(box.checked).toBe(true);
    }
    expect(selectedCount()).toBe("3 selected");

    /*
     * Ticked, the count takes the words' place on the line, and the box
     * keeps its name for a screen reader.
     */
    expect(
      screen.queryByTestId(TELEMETRY_VIEWER_SELECT_PAGE_WORDS_TEST_ID),
    ).toBeNull();
    expect(
      screen.getByRole("checkbox", {
        name: "Select all exceptions on this page",
      }),
    ).toBe(pageBox());

    // The box clears them again, and its words come back.
    fireEvent.click(pageBox());

    for (const box of rowBoxes()) {
      expect(box.checked).toBe(false);
    }
    expect(
      screen.getByTestId(TELEMETRY_VIEWER_SELECT_PAGE_WORDS_TEST_ID),
    ).toBeVisible();
  });

  test("the page's box ticks every row on the page, and clears them again", () => {
    render(viewer({ items: ROWS, bulk: BULK }));

    fireEvent.click(pageBox());

    for (const box of rowBoxes()) {
      expect(box.checked).toBe(true);
    }
    expect(pageBox().checked).toBe(true);
    expect(pageBox().indeterminate).toBe(false);
    expect(selectedCount()).toBe("3 selected");

    fireEvent.click(pageBox());

    for (const box of rowBoxes()) {
      expect(box.checked).toBe(false);
    }
    expect(clearSelectionButton()).toBeNull();
  });

  test("a row read again keeps its tick; a row that left the page leaves the selection", () => {
    const view: RenderResult = render(viewer({ items: ROWS, bulk: BULK }));

    fireEvent.click(rowBoxes()[0]!);
    fireEvent.click(rowBoxes()[2]!);
    expect(selectedCount()).toBe("2 selected");

    // The list read again: row 1 resolved, row 3 gone from the page.
    view.rerender(
      viewer({
        items: [{ ...ROWS[0]!, isResolved: true }, ROWS[1]!],
        bulk: BULK,
      }),
    );

    expect(selectedCount()).toBe("1 selected");
    expect(rowBoxes()[0]!.checked).toBe(true);
    expect(rowBoxes()[1]!.checked).toBe(false);
  });

  test("an action runs on the ticked rows, then the selection clears and the list is told to read again", async () => {
    render(viewer({ items: ROWS, bulk: BULK }));

    fireEvent.click(rowBoxes()[0]!);
    fireEvent.click(rowBoxes()[1]!);

    fireEvent.click(screen.getByRole("button", { name: "Bulk Actions" }));
    await act(async () => {
      fireEvent.click(screen.getByRole("menuitem", { name: "Resolve" }));
    });

    await waitFor(() => {
      expect(resolved.sort()).toEqual(["1", "2"]);
    });

    // The result says how it went; closing it ends the action.
    const dialog: HTMLElement = await screen.findByRole("dialog");
    await waitFor(() => {
      expect(within(dialog).getByText("2 Exceptions succeeded")).toBeVisible();
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));

    await waitFor(() => {
      expect(actionEnds).toBe(1);
    });
    expect(clearSelectionButton()).toBeNull();
    for (const box of rowBoxes()) {
      expect(box.checked).toBe(false);
    }
  });

  test("an empty list has no page box, and a failed read none either", () => {
    const view: RenderResult = render(viewer({ items: [], bulk: BULK }));

    expect(
      screen.queryByTestId(TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID),
    ).toBeNull();

    view.rerender(
      <TelemetryViewer<Row>
        items={ROWS}
        isLoading={false}
        error="The search took too long."
        renderRow={(item: Row): React.ReactElement => {
          return <span>{item.name}</span>;
        }}
        getRowKey={(item: Row): string => {
          return item.id;
        }}
        searchValue=""
        onSearchChange={(): void => {}}
        onSearchSubmit={(): void => {}}
        timeRange={{ range: TimeRange.PAST_ONE_HOUR }}
        onTimeRangeChange={(): void => {}}
        page={1}
        pageSize={50}
        totalCount={3}
        onPageChange={(): void => {}}
        onPageSizeChange={(): void => {}}
        bulk={BULK}
      />,
    );

    expect(
      within(screen.getByTestId(TELEMETRY_VIEWER_LIST_TEST_ID)).queryByTestId(
        TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID,
      ),
    ).toBeNull();
  });

  test("a ticked row wears a table's ticked row's wash, and its box sits at its start, level with its first line", () => {
    render(viewer({ items: ROWS, bulk: BULK }));

    fireEvent.click(rowBoxes()[1]!);

    const ticked: HTMLElement = screen.getByTestId("row-2").closest("li")!;
    const plain: HTMLElement = screen.getByTestId("row-1").closest("li")!;

    for (const name of TABLE_SELECTED_ROW_CLASS_NAME.split(" ")) {
      expect(ticked).toHaveClass(name);
    }
    expect(plain).not.toHaveClass("bg-indigo-50");

    // The box comes first in the row, in its own slot, then the row itself.
    const slot: HTMLElement = rowBoxes()[1]!.closest(
      `.${TELEMETRY_VIEWER_ROW_BOX_CLASS_NAME.split(" ")[0]}`,
    ) as HTMLElement;
    expect(slot.className).toBe(TELEMETRY_VIEWER_ROW_BOX_CLASS_NAME);
    expect(ticked.firstElementChild).toBe(slot);
    expect(TELEMETRY_VIEWER_ROW_BOX_CLASS_NAME).toBe("flex-none pl-4 pt-3");
  });

  test("the menu offers what the ticked rows can take as the list read them last", () => {
    const seen: Array<Array<boolean>> = [];
    const watching: ListBulkActions<Row> = {
      ...BULK,
      buttons: [
        {
          ...resolveAction,
          isVisible: (rows: Array<Row>): boolean => {
            seen.push(
              rows.map((row: Row): boolean => {
                return row.isResolved;
              }),
            );
            return rows.some((row: Row): boolean => {
              return !row.isResolved;
            });
          },
        },
      ],
    };

    const view: RenderResult = render(viewer({ items: ROWS, bulk: watching }));

    fireEvent.click(rowBoxes()[0]!);
    fireEvent.click(screen.getByRole("button", { name: "Bulk Actions" }));
    expect(screen.getByRole("menuitem", { name: "Resolve" })).toBeVisible();
    expect(seen[seen.length - 1]).toEqual([false]);

    // Read again: row 1 is resolved now, and the menu has nothing for it.
    view.rerender(
      viewer({
        items: [{ ...ROWS[0]!, isResolved: true }, ROWS[1]!, ROWS[2]!],
        bulk: watching,
      }),
    );

    expect(seen[seen.length - 1]).toEqual([true]);
    expect(screen.queryByRole("menuitem", { name: "Resolve" })).toBeNull();
  });

  test("while an action runs the selection stands still, whatever the list reads meanwhile", async () => {
    let finish: () => void = (): void => {};
    const held: Promise<void> = new Promise<void>((resolve: () => void) => {
      finish = resolve;
    });

    const slowResolve: BulkActionButtonSchema<Row> = {
      ...resolveAction,
      onClick: async (
        actionProps: BulkActionOnClickProps<Row>,
      ): Promise<void> => {
        await runBulkAction<Row>({
          actionProps: actionProps,
          step: async (row: Row): Promise<void> => {
            await held;
            resolved.push(row.id);
          },
        });
      },
    };
    const slow: ListBulkActions<Row> = { ...BULK, buttons: [slowResolve] };

    const view: RenderResult = render(viewer({ items: ROWS, bulk: slow }));

    fireEvent.click(rowBoxes()[0]!);
    fireEvent.click(rowBoxes()[1]!);
    fireEvent.click(screen.getByRole("button", { name: "Bulk Actions" }));
    await act(async () => {
      fireEvent.click(screen.getByRole("menuitem", { name: "Resolve" }));
    });

    const dialog: HTMLElement = await screen.findByRole("dialog");

    // The list is read again mid-run, and both ticked rows have left it.
    view.rerender(viewer({ items: [ROWS[2]!], bulk: slow }));

    // The run and its dialog keep the two rows they started with.
    expect(screen.getByRole("dialog")).toBe(dialog);
    expect(selectedCount()).toBe("2 selected");

    await act(async () => {
      finish();
      await held;
    });

    await waitFor(() => {
      expect(within(dialog).getByText("2 Exceptions succeeded")).toBeVisible();
    });
    expect(resolved.sort()).toEqual(["1", "2"]);

    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));

    await waitFor(() => {
      expect(actionEnds).toBe(1);
    });
    // Closed, the selection clears, and the list as read now is all there is.
    expect(clearSelectionButton()).toBeNull();
    expect(rowBoxes()).toHaveLength(1);
    expect(rowBoxes()[0]!.checked).toBe(false);
  });

  test("a row that left the page is never counted, not even before the selection is kept to the page", () => {
    const view: RenderResult = render(viewer({ items: ROWS, bulk: BULK }));

    fireEvent.click(rowBoxes()[0]!);
    fireEvent.click(rowBoxes()[1]!);

    // Page 2: none of the ticked rows are on it.
    view.rerender(
      viewer({
        items: [{ id: "4", name: "Error: page two", isResolved: false }],
        bulk: BULK,
      }),
    );

    expect(clearSelectionButton()).toBeNull();
    expect(selectedCount()).toBeNull();
    expect(rowBoxes()[0]!.checked).toBe(false);

    // Back on page 1, the rows ticked before are no longer ticked.
    view.rerender(viewer({ items: ROWS, bulk: BULK }));

    for (const box of rowBoxes()) {
      expect(box.checked).toBe(false);
    }
  });
});

/*
 * EVERY EXCEPTION THAT MATCHES, NOT ONLY THE PAGE'S (bulk.selectAllMatching).
 *
 * "Select every matching exception across pages, not just the page shown:
 * the list has no read-all path yet" - the maintainer's follow-up to #5344.
 * Once every row on the page is ticked and the list's exact total says more
 * match, the header line offers them all, by number. Taken, the selection is
 * every match: kept from page to page, let go when the search changes or a
 * row is unticked, and a quick move over it asks first.
 */
describe("a telemetry list offering every row that matches", () => {
  const ALL: Array<Row> = [
    ...ROWS,
    { id: "4", name: "Error: page two", isResolved: false },
    { id: "5", name: "TimeoutError: upstream", isResolved: false },
    { id: "6", name: "Error: page three", isResolved: false },
  ];

  interface Reads {
    count: number;
    isSuperseded: Array<() => boolean>;
  }

  function everyMatch(
    reads: Reads,
    answer: () => Promise<EveryMatch<Row> | null> = async (): Promise<
      EveryMatch<Row>
    > => {
      return { items: ALL, totalCount: ALL.length, isTruncated: false };
    },
    matchKey: string = "unresolved",
  ): ListSelectAllMatching<Row> {
    return {
      matchKey: matchKey,
      read: async (options: {
        isSuperseded: () => boolean;
      }): Promise<EveryMatch<Row> | null> => {
        reads.count++;
        reads.isSuperseded.push(options.isSuperseded);
        return await answer();
      },
    };
  }

  function listOf(data: {
    items: Array<Row>;
    total: number;
    bulk: ListBulkActions<Row>;
    hasMore?: boolean | undefined;
  }): React.ReactElement {
    return (
      <TelemetryViewer<Row>
        items={data.items}
        isLoading={false}
        renderRow={(item: Row): React.ReactElement => {
          return <span data-testid={`row-${item.id}`}>{item.name}</span>;
        }}
        getRowKey={(item: Row): string => {
          return item.id;
        }}
        searchValue=""
        onSearchChange={(): void => {}}
        onSearchSubmit={(): void => {}}
        timeRange={{ range: TimeRange.PAST_ONE_HOUR }}
        onTimeRangeChange={(): void => {}}
        page={1}
        pageSize={3}
        totalCount={data.total}
        hasMore={data.hasMore}
        onPageChange={(): void => {}}
        onPageSizeChange={(): void => {}}
        itemLabel="exceptions"
        bulk={data.bulk}
      />
    );
  }

  function offer(): HTMLElement | null {
    return screen.queryByTestId(BULK_ROW_SELECT_ALL_TEST_ID);
  }

  test("offers every exception that matches once the page is all ticked, naming how many, and selects them all", async () => {
    const reads: Reads = { count: 0, isSuperseded: [] };
    const bulk: ListBulkActions<Row> = {
      ...BULK,
      selectAllMatching: everyMatch(reads),
    };

    render(listOf({ items: ROWS, total: ALL.length, bulk: bulk }));

    // Only some of the page: no offer yet.
    fireEvent.click(rowBoxes()[0]!);
    expect(offer()).toBeNull();

    fireEvent.click(pageBox());
    expect(selectedCount()).toBe("3 selected");
    expect(offer()).toHaveTextContent("Select all 6 exceptions");

    await act(async () => {
      fireEvent.click(offer()!);
    });

    expect(reads.count).toBe(1);
    expect(selectedCount()).toBe("All 6 selected");
    expect(offer()).toBeNull();
    for (const box of rowBoxes()) {
      expect(box.checked).toBe(true);
    }
    expect(pageBox().checked).toBe(true);
  });

  test("offers nothing without a read of every match, or without an exact total", () => {
    render(listOf({ items: ROWS, total: ALL.length, bulk: BULK }));

    fireEvent.click(pageBox());
    expect(selectedCount()).toBe("3 selected");
    expect(offer()).toBeNull();
    cleanup();

    const reads: Reads = { count: 0, isSuperseded: [] };

    // An analytics list that only knows more rows follow.
    render(
      listOf({
        items: ROWS,
        total: 4,
        hasMore: true,
        bulk: { ...BULK, selectAllMatching: everyMatch(reads) },
      }),
    );

    fireEvent.click(pageBox());
    expect(offer()).toBeNull();
  });

  test("every match stays selected from page to page, each row as the page reads it now", async () => {
    const reads: Reads = { count: 0, isSuperseded: [] };
    const bulk: ListBulkActions<Row> = {
      ...BULK,
      selectAllMatching: everyMatch(reads),
    };

    const view: RenderResult = render(
      listOf({ items: ROWS, total: ALL.length, bulk: bulk }),
    );

    fireEvent.click(pageBox());
    await act(async () => {
      fireEvent.click(offer()!);
    });

    // Page two: none of its rows were on page one, all are ticked.
    view.rerender(
      listOf({ items: ALL.slice(3), total: ALL.length, bulk: bulk }),
    );

    expect(selectedCount()).toBe("All 6 selected");
    for (const box of rowBoxes()) {
      expect(box.checked).toBe(true);
    }
    expect(pageBox().checked).toBe(true);

    // Back on page one, every row is still ticked.
    view.rerender(listOf({ items: ROWS, total: ALL.length, bulk: bulk }));

    expect(selectedCount()).toBe("All 6 selected");
    for (const box of rowBoxes()) {
      expect(box.checked).toBe(true);
    }
  });

  test("a changed search lets every match go: what is left is the page's ticked rows", async () => {
    const reads: Reads = { count: 0, isSuperseded: [] };
    const before: ListBulkActions<Row> = {
      ...BULK,
      selectAllMatching: everyMatch(reads),
    };

    const view: RenderResult = render(
      listOf({ items: ROWS, total: ALL.length, bulk: before }),
    );

    fireEvent.click(pageBox());
    await act(async () => {
      fireEvent.click(offer()!);
    });
    expect(selectedCount()).toBe("All 6 selected");

    const after: ListBulkActions<Row> = {
      ...BULK,
      selectAllMatching: everyMatch(reads, undefined, "resolved"),
    };

    // The search changed; its first page holds two of the rows.
    view.rerender(
      listOf({ items: [ROWS[0]!, ALL[4]!], total: 2, bulk: after }),
    );

    expect(selectedCount()).toBe("2 selected");
    expect(offer()).toBeNull();
  });

  test("unticking a row of every match leaves the page's other ticked rows", async () => {
    const reads: Reads = { count: 0, isSuperseded: [] };

    render(
      listOf({
        items: ROWS,
        total: ALL.length,
        bulk: { ...BULK, selectAllMatching: everyMatch(reads) },
      }),
    );

    fireEvent.click(pageBox());
    await act(async () => {
      fireEvent.click(offer()!);
    });
    expect(selectedCount()).toBe("All 6 selected");

    fireEvent.click(rowBoxes()[1]!);

    expect(selectedCount()).toBe("2 selected");
    expect(rowBoxes()[0]!.checked).toBe(true);
    expect(rowBoxes()[1]!.checked).toBe(false);
    expect(rowBoxes()[2]!.checked).toBe(true);
  });

  test("the page's box, unticked, lets every match go", async () => {
    const reads: Reads = { count: 0, isSuperseded: [] };

    render(
      listOf({
        items: ROWS,
        total: ALL.length,
        bulk: { ...BULK, selectAllMatching: everyMatch(reads) },
      }),
    );

    fireEvent.click(pageBox());
    await act(async () => {
      fireEvent.click(offer()!);
    });

    fireEvent.click(pageBox());

    expect(selectedCount()).toBeNull();
    for (const box of rowBoxes()) {
      expect(box.checked).toBe(false);
    }
  });

  test("Clear Selection while the read goes on wins: nothing is selected when it lands", async () => {
    const reads: Reads = { count: 0, isSuperseded: [] };
    let land: (match: EveryMatch<Row>) => void = (): void => {};
    const landing: Promise<EveryMatch<Row>> = new Promise<EveryMatch<Row>>(
      (resolve: (match: EveryMatch<Row>) => void) => {
        land = resolve;
      },
    );

    render(
      listOf({
        items: ROWS,
        total: ALL.length,
        bulk: {
          ...BULK,
          selectAllMatching: everyMatch(reads, async () => {
            return await landing;
          }),
        },
      }),
    );

    fireEvent.click(pageBox());
    await act(async () => {
      fireEvent.click(offer()!);
    });

    // Busy while it reads, saying so, and not to be pressed twice.
    expect(offer()).toHaveAttribute("aria-disabled", "true");
    expect(offer()).toHaveAttribute("aria-busy", "true");
    expect(offer()).toHaveTextContent(/^Selecting 6 exceptions…$/);

    fireEvent.click(clearSelectionButton()!);
    expect(reads.isSuperseded[0]!()).toBe(true);

    await act(async () => {
      land({ items: ALL, totalCount: ALL.length, isTruncated: false });
      await landing;
    });

    expect(selectedCount()).toBeNull();
    for (const box of rowBoxes()) {
      expect(box.checked).toBe(false);
    }
  });

  test("a changed search tells a read still going on that it is out of date", async () => {
    const reads: Reads = { count: 0, isSuperseded: [] };
    const landing: Promise<EveryMatch<Row>> = new Promise<EveryMatch<Row>>(
      (): void => {},
    );

    const view: RenderResult = render(
      listOf({
        items: ROWS,
        total: ALL.length,
        bulk: {
          ...BULK,
          selectAllMatching: everyMatch(reads, async () => {
            return await landing;
          }),
        },
      }),
    );

    fireEvent.click(pageBox());
    await act(async () => {
      fireEvent.click(offer()!);
    });

    expect(reads.isSuperseded[0]!()).toBe(false);

    view.rerender(
      listOf({
        items: ROWS,
        total: ALL.length,
        bulk: {
          ...BULK,
          selectAllMatching: everyMatch(
            reads,
            async () => {
              return await landing;
            },
            "archived",
          ),
        },
      }),
    );

    expect(reads.isSuperseded[0]!()).toBe(true);
    // Not busy any more: the offer is there to read the new search.
    expect(offer()).not.toHaveAttribute("aria-disabled");
  });

  test("a read that fails says why under the line, keeps the page's selection, and can be tried again", async () => {
    const reads: Reads = { count: 0, isSuperseded: [] };
    let fails: boolean = true;

    render(
      listOf({
        items: ROWS,
        total: ALL.length,
        bulk: {
          ...BULK,
          selectAllMatching: everyMatch(
            reads,
            async (): Promise<EveryMatch<Row>> => {
              if (fails) {
                throw new Error("The search took too long.");
              }
              return { items: ALL, totalCount: ALL.length, isTruncated: false };
            },
          ),
        },
      }),
    );

    fireEvent.click(pageBox());
    await act(async () => {
      fireEvent.click(offer()!);
    });

    expect(screen.getByRole("alert")).toHaveTextContent(
      "The search took too long.",
    );
    expect(selectedCount()).toBe("3 selected");
    expect(offer()).not.toHaveAttribute("aria-disabled");

    fails = false;
    await act(async () => {
      fireEvent.click(offer()!);
    });

    expect(screen.queryByRole("alert")).toBeNull();
    expect(selectedCount()).toBe("All 6 selected");
    expect(reads.count).toBe(2);
  });

  test("stopped at the most one selection holds: says so under the line", async () => {
    const reads: Reads = { count: 0, isSuperseded: [] };

    render(
      listOf({
        items: ROWS,
        total: 12345,
        bulk: {
          ...BULK,
          selectAllMatching: everyMatch(
            reads,
            async (): Promise<EveryMatch<Row>> => {
              return { items: ALL, totalCount: 12345, isTruncated: true };
            },
          ),
        },
      }),
    );

    fireEvent.click(pageBox());
    // Said before anything is read: the first of them, and how many that is.
    expect(offer()).toHaveTextContent(
      "Select the first 10,000 of 12,345 exceptions",
    );

    await act(async () => {
      fireEvent.click(offer()!);
    });

    // How many of how many: what Bulk Actions acts on.
    expect(selectedCount()).toBe("6 of 12,345 selected");
    /*
     * Every row on the page is still ticked and 12,345 still match, but the
     * first of them are taken: nothing to offer, where the same offer stayed
     * beside the count to read the same rows again.
     */
    expect(offer()).toBeNull();
    expect(reads.count).toBe(1);
    // It holds from page to page, as every match does.
    expect(pageBox().checked).toBe(true);
  });

  test("a quick move over every match asks first, naming how many, and changes every one of them", async () => {
    const reads: Reads = { count: 0, isSuperseded: [] };

    render(
      listOf({
        items: ROWS,
        total: ALL.length,
        bulk: { ...BULK, selectAllMatching: everyMatch(reads) },
      }),
    );

    fireEvent.click(pageBox());
    await act(async () => {
      fireEvent.click(offer()!);
    });

    fireEvent.click(screen.getByRole("button", { name: "Bulk Actions" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Resolve" }));

    const question: HTMLElement = await screen.findByRole("dialog");

    expect(question).toHaveTextContent(
      "This changes all 6 selected exceptions, including those on other pages.",
    );
    // Nothing runs until the person says so.
    expect(resolved).toEqual([]);

    await act(async () => {
      fireEvent.click(
        within(question).getByTestId("modal-footer-submit-button"),
      );
    });

    await waitFor(() => {
      expect(resolved.sort()).toEqual(["1", "2", "3", "4", "5", "6"]);
    });

    const result: HTMLElement = await screen.findByRole("dialog");
    await waitFor(() => {
      expect(within(result).getByText("6 Exceptions succeeded")).toBeVisible();
    });
    fireEvent.click(within(result).getByRole("button", { name: "Close" }));

    await waitFor(() => {
      expect(actionEnds).toBe(1);
    });
    expect(selectedCount()).toBeNull();
  });

  test("the page's own selection runs a quick move at once, as before", async () => {
    const reads: Reads = { count: 0, isSuperseded: [] };

    render(
      listOf({
        items: ROWS,
        total: ALL.length,
        bulk: { ...BULK, selectAllMatching: everyMatch(reads) },
      }),
    );

    fireEvent.click(pageBox());
    fireEvent.click(screen.getByRole("button", { name: "Bulk Actions" }));
    await act(async () => {
      fireEvent.click(screen.getByRole("menuitem", { name: "Resolve" }));
    });

    await waitFor(() => {
      expect(resolved.sort()).toEqual(["1", "2", "3"]);
    });
    expect(
      screen.queryByText(
        "This changes all 3 selected exceptions, including those on other pages.",
      ),
    ).toBeNull();
  });

  test("an action that opens a dialog of its own is asked nothing more over every match", async () => {
    const reads: Reads = { count: 0, isSuperseded: [] };
    const opened: Array<number> = [];
    const assign: BulkActionButtonSchema<Row> = {
      title: "Assign to…",
      icon: IconProp.User,
      buttonStyleType: ButtonStyleType.NORMAL,
      opensItsOwnDialog: true,
      onClick: async (
        actionProps: BulkActionOnClickProps<Row>,
      ): Promise<void> => {
        opened.push(actionProps.items.length);
      },
    };

    render(
      listOf({
        items: ROWS,
        total: ALL.length,
        bulk: {
          ...BULK,
          buttons: [resolveAction, assign],
          selectAllMatching: everyMatch(reads),
        },
      }),
    );

    fireEvent.click(pageBox());
    await act(async () => {
      fireEvent.click(offer()!);
    });

    fireEvent.click(screen.getByRole("button", { name: "Bulk Actions" }));
    await act(async () => {
      fireEvent.click(screen.getByRole("menuitem", { name: "Assign to…" }));
    });

    expect(opened).toEqual([6]);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  test("the page's box sits level with the line's first line, so a second line leaves it beside the count", () => {
    render(listOf({ items: ROWS, total: ALL.length, bulk: BULK }));

    // The line's first part: the slot the page's box sits in.
    const slot: HTMLElement = screen.getByTestId("telemetry-viewer-bulk")
      .firstElementChild as HTMLElement;

    expect(slot.className).toBe(LIST_PAGE_BOX_SLOT_CLASS_NAME);
    expect(slot).toContainElement(pageBox());
    // As tall as Bulk Actions, at the line's top: level with its first line.
    expect(LIST_PAGE_BOX_SLOT_CLASS_NAME.split(" ")).toEqual(
      expect.arrayContaining([
        "self-start",
        "min-h-[1.875rem]",
        "items-center",
      ]),
    );
  });
});
