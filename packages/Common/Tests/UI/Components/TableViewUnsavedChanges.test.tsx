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
import * as React from "react";
import { ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import Search from "../../../Types/BaseDatabase/Search";
import { JSONObject } from "../../../Types/JSON";
import { TABLE_VIEW_SEARCH_KEY } from "../../../Types/TableView/TableViewState";
import { TableViewShownState } from "../../../Types/TableView/TableViewChanges";
import TableView from "../../../Models/DatabaseModels/TableView";
import Monitor from "../../../Models/DatabaseModels/Monitor";

/*
 * A SAVED VIEW'S BUTTON, ONCE THE TABLE HAS MOVED ON FROM THE VIEW (#12703).
 *
 * A view keeps a table's filters, search, sort, page size and columns.
 * Picked, it stays picked while any of that changes - Clear all over the
 * chips, a chip taken out, a filter edited, a column sorted - so Update
 * Current View can keep the change. The button went on naming the view as
 * if nothing had moved: after Clear all it still said "View: Open
 * incidents" over a list of every incident.
 *
 * The button now says so: a dot after the view's name, "(unsaved changes)"
 * in its tooltip and "Unsaved changes" for a screen reader, and the menu
 * offers Discard Changes, which puts the view back, beside Update Current
 * View, which keeps the changes. The × still leaves the view.
 *
 * These drive the real control. The table around it is a stand-in that
 * holds what the table shows, and puts a view on it when one is picked,
 * as BaseModelTable does (BaseModelTableSavedViewChanges covers the real
 * table).
 */

const CALLER_USER_ID: string = "c1d2e3f4-a5b6-4c7d-8e9f-0a1b2c3d4e5f";
const PROJECT_ID: string = "e6c4b9a0-1a2b-4c3d-8e5f-6a7b8c9d0e1f";
const VIEW_ID: string = "a1b2c3d4-0001-4000-8000-000000000001";
const OTHER_VIEW_ID: string = "a1b2c3d4-0002-4000-8000-000000000002";
const GONE_VIEW_ID: string = "a1b2c3d4-0003-4000-8000-000000000003";
const TEAM_KEY: string = "team:40000000-0000-4000-8000-000000000001";

const getListMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();
const toastSuccessMock: MockFunction = getJestMockFunction();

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

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      updateById: (...args: Array<unknown>) => {
        return updateByIdMock(...args);
      },
      deleteItem: () => {
        return Promise.resolve();
      },
    },
  };
});

jest.mock("../../../UI/Utils/Toast", () => {
  return {
    __esModule: true,
    default: {
      success: (...args: Array<unknown>) => {
        return toastSuccessMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return new ObjectID(PROJECT_ID);
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      getUserId: () => {
        return new ObjectID(CALLER_USER_ID);
      },
      isMasterAdmin: (): boolean => {
        return false;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Permission", () => {
  const permissions: Array<Permission> = [
    Permission.Public,
    Permission.User,
    Permission.CurrentUser,
    Permission.ProjectMember,
  ];

  return {
    __esModule: true,
    default: {
      getAllPermissions: () => {
        return permissions;
      },
      getProjectPermissions: () => {
        return {
          permissions: permissions.map((permission: Permission) => {
            return {
              permission,
              labelIds: [],
              _type: "UserPermission",
            } as UserPermission;
          }),
        };
      },
      getGlobalPermissions: () => {
        return null;
      },
    },
  };
});

import TableViewElement from "../../../UI/Components/ModelTable/TableView";

// What the table shows that a view keeps.
type TableState = {
  query: JSONObject;
  facets: JSONObject;
  searchText: string;
  searchLabelIds: Array<string>;
  sortBy: string | null;
  sortOrder: SortOrder | null;
  itemsOnPage: number;
  columns: JSONObject | undefined;
};

// The chips' state as useResourceOwners hands it to the table.
const CHIPS: JSONObject = {
  selectedOwnerKeys: [TEAM_KEY],
  selectedLabelIds: [],
  facetSelections: { status: ["open", "acknowledged"] },
  ownerOperator: "is",
  labelOperator: "is",
  facetOperators: {},
};

// Every chip cleared: what Clear all leaves.
const CLEARED_CHIPS: JSONObject = {
  selectedOwnerKeys: [],
  selectedLabelIds: [],
  facetSelections: { status: [] },
  ownerOperator: "is",
  labelOperator: "is",
  facetOperators: {},
};

const COLUMNS: JSONObject = {
  order: ["name", "description", "labels"],
  hidden: ["labels"],
};

type MakeViewFunction = (data?: {
  id?: string | undefined;
  name?: string | undefined;
  columns?: JSONObject | undefined;
}) => TableView;

// "Open incidents", as the API hands a saved view back.
const makeView: MakeViewFunction = (
  data: {
    id?: string | undefined;
    name?: string | undefined;
    columns?: JSONObject | undefined;
  } = {},
): TableView => {
  const view: TableView = new TableView();
  view._id = data.id || VIEW_ID;
  view.name = data.name || "Open incidents";
  view.tableId = "incidents-table";
  view.createdByUserId = new ObjectID(CALLER_USER_ID);
  // A stored query holds its filters as plain JSON.
  view.query = { name: { _type: "Search", value: "api" } } as never;
  view.sort = { createdAt: SortOrder.Descending } as never;
  view.itemsOnPage = 25;
  view.facets = {
    ...CHIPS,
    [TABLE_VIEW_SEARCH_KEY]: { text: "checkout", labelIds: ["label-1"] },
  };
  // `columns: undefined` is a view that keeps no columns.
  if (!("columns" in data)) {
    view.columns = COLUMNS;
  } else if (data.columns) {
    view.columns = data.columns;
  }
  return view;
};

/*
 * The table as BaseModelTable leaves it once "Open incidents" is picked:
 * the filter as the Filter dialog types it, the chips' values in the order
 * the chips keep them.
 */
const SHOWING_VIEW: TableState = {
  query: { name: new Search("api") } as unknown as JSONObject,
  facets: {
    ...CHIPS,
    facetSelections: { status: ["acknowledged", "open"] },
  },
  searchText: "checkout",
  searchLabelIds: ["label-1"],
  sortBy: "createdAt",
  sortOrder: SortOrder.Descending,
  itemsOnPage: 25,
  columns: COLUMNS,
};

// The table as it is before any view: nothing filtered.
const SHOWING_NOTHING: TableState = {
  query: {},
  facets: CLEARED_CHIPS,
  searchText: "",
  searchLabelIds: [],
  sortBy: null,
  sortOrder: null,
  itemsOnPage: 10,
  columns: undefined,
};

type HarnessProps = {
  initialState: TableState;
  tableView: TableView | null;
  initialViewId?: string | undefined;
  resolveViewState?:
    | ((state: TableViewShownState) => TableViewShownState)
    | undefined;
  onViewChange?: ((view: TableView | null) => void) | undefined;
  onViewRestored?: ((view: TableView | null) => void) | undefined;
};

let changeTable: (update: Partial<TableState>) => void = (): void => {
  // set by the harness
};

/*
 * The table around the control: it holds what the table shows, and a view
 * picked (or put back) goes on it whole. The × leaves the table as it is
 * here; what the real table clears then is BaseModelTable's business.
 */
const Harness: (props: HarnessProps) => ReactElement = (
  props: HarnessProps,
): ReactElement => {
  const [state, setState] = React.useState<TableState>(props.initialState);
  const [tableView, setTableView] = React.useState<TableView | null>(
    props.tableView,
  );

  changeTable = (update: Partial<TableState>): void => {
    setState((current: TableState): TableState => {
      return { ...current, ...update };
    });
  };

  return (
    <TableViewElement<Monitor>
      tableId="incidents-table"
      tableView={tableView}
      currentQuery={state.query as never}
      currentSortBy={state.sortBy as never}
      currentSortOrder={state.sortOrder}
      currentItemsOnPage={state.itemsOnPage}
      currentSearchText={state.searchText}
      currentSearchLabelIds={state.searchLabelIds}
      currentFacetState={state.facets}
      currentColumns={state.columns}
      resolveViewState={props.resolveViewState}
      initialViewId={props.initialViewId}
      onViewRestored={props.onViewRestored}
      onViewChange={(view: TableView | null) => {
        props.onViewChange?.(view);
        setTableView(view);

        if (view) {
          setState(SHOWING_VIEW);
        }
      }}
    />
  );
};

type ViewsLoadedFunction = () => Promise<void>;

// The views' load has answered, and the control has drawn what it read.
const viewsLoaded: ViewsLoadedFunction = async (): Promise<void> => {
  await waitFor(() => {
    expect(getListMock).toHaveBeenCalled();
  });

  for (let task: number = 0; task < 2; task++) {
    await act(async (): Promise<void> => {
      await new Promise((resolve: (value: unknown) => void) => {
        setTimeout(resolve, 0);
      });
    });
  }
};

type RenderControlFunction = (props: HarnessProps) => Promise<void>;

const renderControl: RenderControlFunction = async (
  props: HarnessProps,
): Promise<void> => {
  render(<Harness {...props} />);
  await viewsLoaded();
};

type GetButtonFunction = () => HTMLElement;

const getViewButton: GetButtonFunction = (): HTMLElement => {
  return screen.getByRole("button", { name: "Saved view: Open incidents" });
};

type GetActionsFunction = () => Array<string>;

// The menu's actions under the views, in the order they are drawn.
const openMenuActions: GetActionsFunction = (): Array<string> => {
  fireEvent.click(getViewButton());

  const menu: HTMLElement = screen.getByRole("menu");
  const actions: Array<string> = [
    "Discard Changes",
    "Update Current View",
    "Save as New View",
  ];

  return within(menu)
    .getAllByRole("menuitem")
    .map((item: HTMLElement): string => {
      return (item.textContent || "").trim();
    })
    .filter((text: string): boolean => {
      return actions.includes(text);
    });
};

type ExpectFunction = () => void;

const expectNoUnsavedChanges: ExpectFunction = (): void => {
  const button: HTMLElement = getViewButton();

  expect(screen.queryByTestId("table-view-unsaved-changes")).toBeNull();
  expect(button).toHaveAttribute("title", "Saved view: Open incidents");
  expect(button).toHaveAttribute("data-unsaved-changes", "false");
  expect(button).not.toHaveAttribute("aria-describedby");
};

const expectUnsavedChanges: ExpectFunction = (): void => {
  const button: HTMLElement = getViewButton();

  expect(screen.getByTestId("table-view-unsaved-changes")).toBeInTheDocument();
  expect(button).toHaveAttribute(
    "title",
    "Saved view: Open incidents (unsaved changes)",
  );
  expect(button).toHaveAttribute("data-unsaved-changes", "true");
  expect(button).toHaveAccessibleDescription("Unsaved changes");
};

describe("A saved view's button once the table has moved on from the view (#12703)", () => {
  beforeEach(() => {
    getListMock.mockReset();
    updateByIdMock.mockReset();
    toastSuccessMock.mockReset();

    getListMock.mockResolvedValue({
      data: [makeView(), makeView({ id: OTHER_VIEW_ID, name: "Mine" })],
      count: 2,
      skip: 0,
      limit: 100,
    } as never);
    updateByIdMock.mockResolvedValue({} as never);
  });

  afterEach(() => {
    cleanup();
  });

  test("names the view, with nothing more to say, while the table shows it as kept", async () => {
    await renderControl({ initialState: SHOWING_VIEW, tableView: makeView() });

    expectNoUnsavedChanges();

    // Nothing to put back: the menu offers what it always has.
    expect(openMenuActions()).toEqual([
      "Update Current View",
      "Save as New View",
    ]);
  });

  test("Clear all over the chips: the view stays picked, and the button says the table has unsaved changes", async () => {
    await renderControl({ initialState: SHOWING_VIEW, tableView: makeView() });

    act(() => {
      changeTable({ facets: CLEARED_CHIPS });
    });

    expectUnsavedChanges();
    // The dot is the words' picture, not a second thing to read out.
    expect(screen.getByTestId("table-view-unsaved-changes")).toHaveAttribute(
      "aria-hidden",
      "true",
    );
    // The × to leave the view is still beside it.
    expect(
      screen.getByRole("button", { name: "Clear saved view" }),
    ).toBeInTheDocument();
    // The way back first, then the ways to keep the changes.
    expect(openMenuActions()).toEqual([
      "Discard Changes",
      "Update Current View",
      "Save as New View",
    ]);
  });

  test.each<[string, Partial<TableState>]>([
    [
      "one value taken out of a chip",
      { facets: { ...CHIPS, facetSelections: { status: ["open"] } } },
    ],
    ["the owner chip cleared", { facets: { ...CHIPS, selectedOwnerKeys: [] } }],
    ["a chip added", { facets: { ...CHIPS, selectedLabelIds: ["label-9"] } }],
    [
      "a chip's operator changed",
      { facets: { ...CHIPS, facetOperators: { status: "is_not" } } },
    ],
    [
      "a filter edited in the Filter dialog",
      { query: { name: new Search("web") } as unknown as JSONObject },
    ],
    ["the Filter dialog's Clear Filters", { query: {} }],
    ["another search", { searchText: "payments" }],
    ["a search label taken out", { searchLabelIds: [] }],
    ["another column sorted", { sortBy: "name" }],
    ["the sort turned round", { sortOrder: SortOrder.Ascending }],
    ["another page size", { itemsOnPage: 50 }],
    [
      "a column switched off",
      { columns: { ...COLUMNS, hidden: ["labels", "description"] } },
    ],
    [
      "the columns moved",
      { columns: { ...COLUMNS, order: ["description", "name", "labels"] } },
    ],
    ["the table's own columns put back", { columns: undefined }],
  ])(
    "%s: unsaved changes",
    async (_change: string, update: Partial<TableState>) => {
      await renderControl({
        initialState: SHOWING_VIEW,
        tableView: makeView(),
      });

      act(() => {
        changeTable(update);
      });

      expectUnsavedChanges();
      expect(openMenuActions()[0]).toBe("Discard Changes");
    },
  );

  test.each<[string, Partial<TableState>]>([
    [
      "a chip's values picked in another order",
      {
        facets: {
          ...CHIPS,
          facetSelections: { status: ["open", "acknowledged"] },
        },
      },
    ],
    [
      "a chip the view never had, picked and emptied again",
      {
        facets: {
          ...CHIPS,
          facetSelections: { status: ["open", "acknowledged"], severity: [] },
        },
      },
    ],
    [
      "an operator left on a chip with nothing picked",
      {
        facets: {
          ...CHIPS,
          facetOperators: { severity: "is_not" },
        },
      },
    ],
    ["the search with spaces around it", { searchText: "  checkout  " }],
    [
      "the Filter dialog's filter as the view stores it",
      { query: { name: { _type: "Search", value: "api" } } },
    ],
  ])(
    "%s: still the view, nothing unsaved",
    async (_change: string, update: Partial<TableState>) => {
      await renderControl({
        initialState: SHOWING_VIEW,
        tableView: makeView(),
      });

      act(() => {
        changeTable(update);
      });

      expectNoUnsavedChanges();
    },
  );

  test("taking the chips out one by one ends where Clear all does, and putting them back ends the changes", async () => {
    await renderControl({ initialState: SHOWING_VIEW, tableView: makeView() });

    act(() => {
      changeTable({ facets: { ...CHIPS, selectedOwnerKeys: [] } });
    });
    expectUnsavedChanges();

    act(() => {
      changeTable({
        facets: {
          ...CHIPS,
          selectedOwnerKeys: [],
          facetSelections: { status: ["open"] },
        },
      });
    });
    expectUnsavedChanges();

    act(() => {
      changeTable({
        facets: {
          ...CHIPS,
          selectedOwnerKeys: [],
          facetSelections: { status: [] },
        },
      });
    });
    expectUnsavedChanges();

    // Picked back as the view has them: the table shows the view again.
    act(() => {
      changeTable({
        facets: {
          ...CHIPS,
          facetSelections: { status: ["acknowledged", "open"] },
        },
      });
    });
    expectNoUnsavedChanges();
  });

  test("Discard Changes puts the view back on the table", async () => {
    const onViewChange: MockFunction = getJestMockFunction();

    await renderControl({
      initialState: SHOWING_VIEW,
      tableView: makeView(),
      onViewChange: (view: TableView | null) => {
        onViewChange(view);
      },
    });

    act(() => {
      changeTable({ facets: CLEARED_CHIPS, sortBy: "name" });
    });
    expectUnsavedChanges();

    fireEvent.click(getViewButton());
    fireEvent.click(screen.getByRole("menuitem", { name: "Discard Changes" }));

    // The view is applied again, as when it was picked from the menu.
    expect(onViewChange).toHaveBeenCalledTimes(1);
    expect((onViewChange.mock.calls[0]![0] as TableView).id?.toString()).toBe(
      VIEW_ID,
    );

    await waitFor(() => {
      expectNoUnsavedChanges();
    });
    expect(openMenuActions()).toEqual([
      "Update Current View",
      "Save as New View",
    ]);
  });

  test("Update Current View keeps the changes, and the button stops saying unsaved changes as they are saved", async () => {
    await renderControl({ initialState: SHOWING_VIEW, tableView: makeView() });

    act(() => {
      changeTable({ facets: CLEARED_CHIPS, itemsOnPage: 50 });
    });
    expectUnsavedChanges();

    // The list is read again after the save; it has not answered yet.
    getListMock.mockReturnValueOnce(
      new Promise(() => {
        // never answers
      }) as never,
    );

    fireEvent.click(getViewButton());
    fireEvent.click(
      screen.getByRole("menuitem", { name: "Update Current View" }),
    );

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    });

    const update: { id: ObjectID; data: JSONObject } = updateByIdMock.mock
      .calls[0]![0] as { id: ObjectID; data: JSONObject };

    expect(update.id.toString()).toBe(VIEW_ID);
    expect(update.data["itemsOnPage"]).toBe(50);
    expect(update.data["facets"]).toEqual({
      ...CLEARED_CHIPS,
      [TABLE_VIEW_SEARCH_KEY]: { text: "checkout", labelIds: ["label-1"] },
    });

    await waitFor(() => {
      expectNoUnsavedChanges();
    });
  });

  test("the × still leaves the view", async () => {
    const onViewChange: MockFunction = getJestMockFunction();

    await renderControl({
      initialState: SHOWING_VIEW,
      tableView: makeView(),
      onViewChange: (view: TableView | null) => {
        onViewChange(view);
      },
    });

    act(() => {
      changeTable({ facets: CLEARED_CHIPS });
    });

    fireEvent.click(screen.getByRole("button", { name: "Clear saved view" }));

    expect(onViewChange).toHaveBeenCalledWith(null);
    expect(screen.queryByTestId("table-view-unsaved-changes")).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Saved view: Open incidents" }),
    ).toBeNull();
  });

  describe("a view as the table shows it, where it shows some of it its own way", () => {
    const PROJECT_DEFAULT: JSONObject = {
      order: ["description", "name", "labels"],
      hidden: [],
    };

    // The table's rule: a view that keeps no columns draws the project's.
    const withProjectColumns: (
      state: TableViewShownState,
    ) => TableViewShownState = (
      state: TableViewShownState,
    ): TableViewShownState => {
      return { ...state, columns: state.columns || PROJECT_DEFAULT };
    };

    test("a view that keeps no columns is the project's default columns, not a change", async () => {
      getListMock.mockResolvedValue({
        data: [makeView({ columns: undefined })],
        count: 1,
        skip: 0,
        limit: 100,
      } as never);

      await renderControl({
        initialState: { ...SHOWING_VIEW, columns: PROJECT_DEFAULT },
        tableView: makeView({ columns: undefined }),
        resolveViewState: withProjectColumns,
      });

      expectNoUnsavedChanges();

      act(() => {
        changeTable({
          columns: { ...PROJECT_DEFAULT, hidden: ["labels"] },
        });
      });

      expectUnsavedChanges();
    });

    test("a column the view keeps is compared as the table draws it", async () => {
      await renderControl({
        initialState: { ...SHOWING_VIEW, columns: { order: ["name"] } },
        tableView: makeView(),
        // The table no longer has two of the view's columns.
        resolveViewState: (state: TableViewShownState): TableViewShownState => {
          return { ...state, columns: { order: ["name"] } };
        },
      });

      expectNoUnsavedChanges();
    });

    /*
     * A sort the reader may not order the list by gives way to the list's
     * own (#11437). Discard Changes could never put the view's back, so
     * the button must not call it a change.
     */
    test("a sort the reader may not order by is the list's own sort, not a change", async () => {
      await renderControl({
        initialState: {
          ...SHOWING_VIEW,
          sortBy: "name",
          sortOrder: SortOrder.Ascending,
        },
        tableView: makeView(),
        resolveViewState: (state: TableViewShownState): TableViewShownState => {
          return { ...state, sortBy: "name", sortOrder: SortOrder.Ascending };
        },
      });

      expectNoUnsavedChanges();
    });
  });

  describe("the view the address names - Back from a row, a reload, a link", () => {
    test("is named again once the views are read, without being applied", async () => {
      const onViewChange: MockFunction = getJestMockFunction();
      const onViewRestored: MockFunction = getJestMockFunction();

      await renderControl({
        initialState: SHOWING_VIEW,
        tableView: null,
        initialViewId: VIEW_ID,
        onViewChange: (view: TableView | null) => {
          onViewChange(view);
        },
        onViewRestored: (view: TableView | null) => {
          onViewRestored(view);
        },
      });

      expectNoUnsavedChanges();
      expect(onViewRestored).toHaveBeenCalledTimes(1);
      expect(
        (onViewRestored.mock.calls[0]![0] as TableView).id?.toString(),
      ).toBe(VIEW_ID);
      // The address's own filters stay on the table.
      expect(onViewChange).not.toHaveBeenCalled();
    });

    test("named again over filters changed since it was picked, it says the table has unsaved changes", async () => {
      await renderControl({
        initialState: { ...SHOWING_VIEW, facets: CLEARED_CHIPS },
        tableView: null,
        initialViewId: VIEW_ID,
      });

      expectUnsavedChanges();
    });

    test("a view that is gone is let go", async () => {
      const onViewRestored: MockFunction = getJestMockFunction();

      await renderControl({
        initialState: SHOWING_NOTHING,
        tableView: null,
        initialViewId: GONE_VIEW_ID,
        onViewRestored: (view: TableView | null) => {
          onViewRestored(view);
        },
      });

      expect(onViewRestored).toHaveBeenCalledWith(null);
      expect(
        screen.getByRole("button", { name: "Saved Views" }),
      ).toBeInTheDocument();
    });

    test("a view picked meanwhile is kept", async () => {
      const onViewRestored: MockFunction = getJestMockFunction();

      await renderControl({
        initialState: SHOWING_NOTHING,
        tableView: makeView({ id: OTHER_VIEW_ID, name: "Mine" }),
        initialViewId: VIEW_ID,
        onViewRestored: (view: TableView | null) => {
          onViewRestored(view);
        },
      });

      expect(onViewRestored).toHaveBeenCalledWith(null);
      expect(
        screen.getByRole("button", { name: "Saved view: Mine" }),
      ).toBeInTheDocument();
    });

    test("while the views cannot be read, it is still looked for", async () => {
      const onViewRestored: MockFunction = getJestMockFunction();

      getListMock.mockRejectedValue(new Error("Network Error") as never);

      await renderControl({
        initialState: SHOWING_VIEW,
        tableView: null,
        initialViewId: VIEW_ID,
        onViewRestored: (view: TableView | null) => {
          onViewRestored(view);
        },
      });

      expect(onViewRestored).not.toHaveBeenCalled();
    });
  });
});
