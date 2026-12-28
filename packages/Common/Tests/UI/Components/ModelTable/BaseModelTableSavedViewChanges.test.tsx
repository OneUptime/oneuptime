import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  configure,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React from "react";

/*
 * A real BaseModelTable mounts a card, a header, a table and a menu. That
 * outruns the 1s default when the whole Common suite shares the box; a
 * regression still fails, just later.
 */
configure({ asyncUtilTimeout: 15000 });

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../../MockType";

/*
 * A SAVED VIEW ON A REAL TABLE, ONCE THE TABLE MOVES ON FROM IT (#12703).
 *
 * Picking a view puts its filters, sort, page size and columns on the
 * table, and the view stays picked while any of them change. The view's
 * button now says when the table no longer shows the view - and never
 * right after the view is picked, which is the half of this that only the
 * real table can show: the view has to go on the table whole before its
 * button reads it.
 *
 * The table also keeps the view on its address, so Back from a row or a
 * reload names the view again over the filters the address carries,
 * instead of a table that silently left it. And the empty state's Clear
 * Filters keeps the view, as every other way of clearing filters does.
 *
 * Permissions, the user and the i18n provider are stubbed to their
 * permissive form. The saved views come from a stand-in API, the rows from
 * the table's own callbacks.
 */
jest.mock("../../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: () => {
        return [];
      },
      getProjectPermissions: () => {
        return [];
      },
      getGlobalPermissions: () => {
        return [];
      },
    },
  };
});

jest.mock("../../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: () => {
        return true;
      },
      getUserId: () => {
        return null;
      },
    },
  };
});

jest.mock("../../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined) => {
          return value;
        },
        translateValue: (value: unknown) => {
          return value;
        },
      };
    },
  };
});

const getViewsMock: MockFunction = getJestMockFunction();

jest.mock("../../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getViewsMock(...args);
      },
      updateById: () => {
        return Promise.resolve({});
      },
      deleteItem: () => {
        return Promise.resolve();
      },
    },
  };
});

import BaseModelTable, {
  BaseTableCallbacks,
  ComponentProps as BaseModelTableProps,
} from "../../../../UI/Components/ModelTable/BaseModelTable";
import Columns from "../../../../UI/Components/ModelTable/Columns";
import { TABLE_EMPTY_STATE_TEST_ID } from "../../../../UI/Components/Table/TableEmptyState";
import TableFilterUrlState from "../../../../UI/Utils/TableFilterUrlState";
import Filter from "../../../../UI/Components/ModelFilter/Filter";
import FieldType from "../../../../UI/Components/Types/FieldType";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import TableView from "../../../../Models/DatabaseModels/TableView";
import ObjectID from "../../../../Types/ObjectID";
import Query from "../../../../Types/BaseDatabase/Query";
import ListResult from "../../../../Types/BaseDatabase/ListResult";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { JSONObject } from "../../../../Types/JSON";

const TABLE_ID: string = "monitors-table";
const SORTED_VIEW_ID: string = "a1b2c3d4-0001-4000-8000-000000000001";
const NO_MATCHES_VIEW_ID: string = "a1b2c3d4-0002-4000-8000-000000000002";
const UNSORTED_VIEW_ID: string = "a1b2c3d4-0003-4000-8000-000000000003";

type ListCall = {
  query: JSONObject;
  sort: JSONObject;
};

const FILTERS: Array<Filter<Monitor>> = [
  { title: "Name", type: FieldType.Text, field: { name: true } },
] as unknown as Array<Filter<Monitor>>;

const COLUMNS: Columns<Monitor> = [
  { field: { name: true }, title: "Name", type: FieldType.Text },
  { field: { description: true }, title: "Description", type: FieldType.Text },
] as unknown as Columns<Monitor>;

const ROWS: Array<JSONObject> = [
  { _id: "monitor-1", name: "api-gateway", description: "The API gateway" },
  { _id: "monitor-2", name: "billing", description: "Payments" },
];

type MakeViewFunction = (data: {
  id: string;
  name: string;
  query?: JSONObject | undefined;
  sort?: JSONObject | undefined;
}) => TableView;

// A saved view as the API hands it back.
const makeView: MakeViewFunction = (data: {
  id: string;
  name: string;
  query?: JSONObject | undefined;
  sort?: JSONObject | undefined;
}): TableView => {
  const view: TableView = new TableView();
  view.id = new ObjectID(data.id);
  view.name = data.name;
  view.tableId = TABLE_ID;
  view.query = (data.query || {}) as never;
  view.sort = (data.sort || { name: SortOrder.Ascending }) as never;
  view.itemsOnPage = 10;
  return view;
};

const VIEWS: Array<TableView> = [
  makeView({ id: SORTED_VIEW_ID, name: "Sorted by name" }),
  makeView({
    id: NO_MATCHES_VIEW_ID,
    name: "No matches",
    // As the API stores a Filter dialog's text filter.
    query: { name: { _type: "Search", value: "zzz" } },
  }),
  // Saved while the list was sorted by nothing at all.
  makeView({ id: UNSORTED_VIEW_ID, name: "Unsorted", sort: {} }),
];

const setUrl: (url: string) => void = (url: string): void => {
  window.history.replaceState(window.history.state, "", url);
};

describe("A saved view on a real table, once the table moves on from it (#12703)", () => {
  let calls: Array<ListCall> = [];

  const makeCallbacks: () => BaseTableCallbacks<Monitor> =
    (): BaseTableCallbacks<Monitor> => {
      return {
        deleteItem: async () => {
          return undefined;
        },
        getModelFromJSON: (item: JSONObject) => {
          return item as unknown as Monitor;
        },
        getJSONFromModel: (item: Monitor) => {
          return item as unknown as JSONObject;
        },
        addSlugToSelect: (select: unknown) => {
          return select;
        },
        getList: async (data: {
          query: Query<Monitor>;
          limit: number;
          sort: JSONObject;
        }): Promise<ListResult<Monitor>> => {
          const query: JSONObject = (data.query || {}) as unknown as JSONObject;

          calls.push({
            query: query,
            sort: (data.sort || {}) as unknown as JSONObject,
          });

          // A name filter matches nothing here.
          const rows: Array<JSONObject> = query["name"] ? [] : ROWS;

          return {
            data: rows as unknown as Array<Monitor>,
            count: rows.length,
            skip: 0,
            limit: data.limit,
          };
        },
        toJSONArray: () => {
          return [];
        },
        updateById: async () => {
          return undefined;
        },
        showCreateEditModal: () => {
          return <></>;
        },
      } as unknown as BaseTableCallbacks<Monitor>;
    };

  // The list's own sort, when it has one: Monitors by description, Z to A.
  let ownSort: boolean = false;

  const renderTable: () => ReturnType<typeof render> = (): ReturnType<
    typeof render
  > => {
    const props: BaseModelTableProps<Monitor> = {
      modelType: Monitor,
      id: TABLE_ID,
      name: "Monitors",
      userPreferencesKey: TABLE_ID,
      // The header, where Saved Views sits, is drawn only in a card.
      cardProps: { title: "Monitors" },
      saveFilterProps: { tableId: TABLE_ID },
      columns: COLUMNS,
      filters: FILTERS,
      isDeleteable: false,
      isCreateable: false,
      isViewable: false,
      isEditable: false,
      callbacks: makeCallbacks(),
      ...(ownSort
        ? { sortBy: "description", sortOrder: SortOrder.Descending }
        : {}),
    } as unknown as BaseModelTableProps<Monitor>;

    return render(<BaseModelTable<Monitor> {...props} />);
  };

  type StepFunction = () => Promise<void>;

  const click: (element: HTMLElement) => Promise<void> = async (
    element: HTMLElement,
  ): Promise<void> => {
    await act(async () => {
      fireEvent.click(element);
    });
  };

  const pickView: (name: string) => Promise<void> = async (
    name: string,
  ): Promise<void> => {
    await click(await screen.findByRole("button", { name: "Saved Views" }));
    await click(await screen.findByRole("menuitem", { name: name }));
    await screen.findByRole("button", { name: `Saved view: ${name}` });
  };

  const sortByDescription: StepFunction = async (): Promise<void> => {
    await click(await screen.findByRole("button", { name: "Description" }));
  };

  const lastCall: () => ListCall = (): ListCall => {
    return calls[calls.length - 1]!;
  };

  const unsavedChangesDot: () => HTMLElement | null =
    (): HTMLElement | null => {
      return screen.queryByTestId("table-view-unsaved-changes");
    };

  const addressedViewId: () => unknown = (): unknown => {
    return TableFilterUrlState.read(TABLE_ID, "view")?.["savedViewId"];
  };

  // Away to a row and Back: the table is drawn again from its address.
  const backToTheList: StepFunction = async (): Promise<void> => {
    cleanup();
    TableFilterUrlState.resetClaimedKeys();
    calls = [];
    renderTable();

    await waitFor(() => {
      expect(calls.length).toBeGreaterThan(0);
    });
  };

  beforeEach(() => {
    calls = [];
    ownSort = false;
    setUrl("/dashboard/monitors");
    TableFilterUrlState.resetClaimedKeys();
    window.localStorage.clear();
    getViewsMock.mockReset();
    getViewsMock.mockResolvedValue({
      data: VIEWS,
      count: VIEWS.length,
      skip: 0,
      limit: 100,
    } as never);
  });

  afterEach(() => {
    cleanup();
  });

  test("a view picked goes on the table whole: its button has nothing more to say", async () => {
    renderTable();
    await pickView("Sorted by name");

    await waitFor(() => {
      expect(lastCall().sort).toEqual({ name: SortOrder.Ascending });
    });
    expect(unsavedChangesDot()).toBeNull();
  });

  test("another column sorted: unsaved changes, and Discard Changes puts the view's sort back", async () => {
    renderTable();
    await pickView("Sorted by name");
    await sortByDescription();

    await waitFor(() => {
      expect(lastCall().sort).toEqual({ description: SortOrder.Descending });
    });
    expect(unsavedChangesDot()).not.toBeNull();
    expect(
      screen.getByRole("button", { name: "Saved view: Sorted by name" }),
    ).toHaveAccessibleDescription("Unsaved changes");

    await click(
      screen.getByRole("button", { name: "Saved view: Sorted by name" }),
    );
    await click(screen.getByRole("menuitem", { name: "Discard Changes" }));

    await waitFor(() => {
      expect(lastCall().sort).toEqual({ name: SortOrder.Ascending });
    });
    expect(unsavedChangesDot()).toBeNull();
  });

  test("the empty state's Clear Filters keeps the view, and says the table has unsaved changes", async () => {
    renderTable();
    await pickView("No matches");

    const emptyState: HTMLElement = await screen.findByTestId(
      TABLE_EMPTY_STATE_TEST_ID,
    );

    expect(unsavedChangesDot()).toBeNull();

    await click(
      within(emptyState).getByRole("button", { name: "Clear Filters" }),
    );

    await waitFor(() => {
      expect(lastCall().query["name"]).toBeUndefined();
    });
    // The view is still picked - Update Current View can keep the change.
    expect(
      screen.getByRole("button", { name: "Saved view: No matches" }),
    ).toBeInTheDocument();
    expect(unsavedChangesDot()).not.toBeNull();
    expect(addressedViewId()).toBe(NO_MATCHES_VIEW_ID);
  });

  test("Clear Filters over the table keeps the view too, and says the table has unsaved changes", async () => {
    renderTable();
    await pickView("No matches");

    const emptyState: HTMLElement = await screen.findByTestId(
      TABLE_EMPTY_STATE_TEST_ID,
    );
    const overTheTable: HTMLElement | undefined = screen
      .getAllByRole("button", { name: "Clear Filters" })
      .find((button: HTMLElement): boolean => {
        return !emptyState.contains(button);
      });

    expect(overTheTable).toBeDefined();

    await click(overTheTable!);

    await waitFor(() => {
      expect(lastCall().query["name"]).toBeUndefined();
    });
    expect(
      screen.getByRole("button", { name: "Saved view: No matches" }),
    ).toBeInTheDocument();
    expect(unsavedChangesDot()).not.toBeNull();
  });

  test("the address keeps the view: Back names it again, as the table showed it", async () => {
    renderTable();
    await pickView("Sorted by name");

    expect(addressedViewId()).toBe(SORTED_VIEW_ID);

    await backToTheList();

    await screen.findByRole("button", { name: "Saved view: Sorted by name" });
    expect(unsavedChangesDot()).toBeNull();
    // Read from the address, before the views were: one read, as before.
    expect(calls[0]!.sort).toEqual({ name: SortOrder.Ascending });
  });

  test("Back to a view with a Filter dialog filter: the filter read from the address is the view's", async () => {
    renderTable();
    await pickView("No matches");

    await backToTheList();

    await screen.findByRole("button", { name: "Saved view: No matches" });
    expect(calls[0]!.query["name"]).toBeDefined();
    expect(unsavedChangesDot()).toBeNull();
  });

  test("Back to a view that keeps no sort, on a list with a sort of its own: still unsorted, nothing changed", async () => {
    ownSort = true;
    renderTable();
    await pickView("Unsorted");

    await waitFor(() => {
      expect(lastCall().sort).toEqual({});
    });
    expect(unsavedChangesDot()).toBeNull();

    await backToTheList();

    await screen.findByRole("button", { name: "Saved view: Unsorted" });
    // The list's own sort stays off, as the view left it.
    expect(calls[0]!.sort).toEqual({});
    expect(unsavedChangesDot()).toBeNull();
  });

  test("Back over changes made since the view was picked: the changes stay, and the button says so", async () => {
    renderTable();
    await pickView("Sorted by name");
    await sortByDescription();

    await waitFor(() => {
      expect(lastCall().sort).toEqual({ description: SortOrder.Descending });
    });

    await backToTheList();

    await screen.findByRole("button", { name: "Saved view: Sorted by name" });
    expect(unsavedChangesDot()).not.toBeNull();
    // Named again, not applied again: the table still sorts as it was left.
    expect(lastCall().sort).toEqual({ description: SortOrder.Descending });
    expect(addressedViewId()).toBe(SORTED_VIEW_ID);
  });

  test("a view the address names that is gone is let go, and leaves the address", async () => {
    renderTable();
    await pickView("Sorted by name");

    // Deleted elsewhere before the reader came back.
    getViewsMock.mockResolvedValue({
      data: [VIEWS[1]],
      count: 1,
      skip: 0,
      limit: 100,
    } as never);

    await backToTheList();

    await screen.findByRole("button", { name: "Saved Views" });
    await waitFor(() => {
      expect(addressedViewId()).toBeUndefined();
    });
  });

  test("the × leaves the view, and takes it off the address", async () => {
    renderTable();
    await pickView("Sorted by name");

    await click(screen.getByRole("button", { name: "Clear saved view" }));

    await screen.findByRole("button", { name: "Saved Views" });
    await waitFor(() => {
      expect(addressedViewId()).toBeUndefined();
    });
  });
});
