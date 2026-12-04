import { describe, expect, test } from "@jest/globals";
import Includes from "../../../Types/BaseDatabase/Includes";
import Search from "../../../Types/BaseDatabase/Search";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import {
  DEFAULT_TABLE_VIEW_ITEMS_ON_PAGE,
  SavedTableViewFields,
  TableViewChange,
  TableViewShownState,
  getActiveFacetFilters,
  getSavedTableViewState,
  getTableViewChanges,
  getTableViewSort,
} from "../../../Types/TableView/TableViewChanges";
import {
  TABLE_VIEW_SEARCH_KEY,
  TABLE_VIEW_SHARED_KEY,
} from "../../../Types/TableView/TableViewState";

/*
 * Whether the table still shows the saved view it was given (#12703). The
 * view's button marks "unsaved changes" from this answer, and Discard
 * Changes and Update Current View are offered by it, so it has to be right
 * both ways: every change to what the list shows is one, and nothing else
 * is - not a chip's values in another order, an operator left at its
 * default, or a view written before the chips kept their operators.
 */

// What useResourceOwners hands a table as its chips' state.
const chips: (changes: JSONObject) => JSONObject = (
  changes: JSONObject,
): JSONObject => {
  return {
    selectedOwnerKeys: [],
    selectedLabelIds: [],
    facetSelections: {},
    ownerOperator: "is",
    labelOperator: "is",
    facetOperators: {},
    ...changes,
  };
};

const OPEN_STATE: string = "a1000000-0000-4000-8000-000000000001";
const ACKNOWLEDGED_STATE: string = "a1000000-0000-4000-8000-000000000002";
const OWNER: string = "user:b2000000-0000-4000-8000-000000000001";
const TEAM: string = "team:b2000000-0000-4000-8000-000000000002";

// "My open incidents": open or acknowledged, owned by me, worst first.
const view: () => SavedTableViewFields = (): SavedTableViewFields => {
  return {
    query: JSONFunctions.serialize({ title: new Search("database") }),
    sort: { severity: SortOrder.Descending },
    itemsOnPage: 25,
    facets: {
      ...chips({
        selectedOwnerKeys: [OWNER],
        facetSelections: {
          currentIncidentStateId: [OPEN_STATE, ACKNOWLEDGED_STATE],
        },
      }),
      [TABLE_VIEW_SEARCH_KEY]: { text: "checkout", labelIds: ["label-1"] },
    },
    columns: { order: ["title", "severity", "state"], hidden: ["labels"] },
  };
};

// The table right after the view above was picked.
const shownAsPicked: () => TableViewShownState = (): TableViewShownState => {
  return {
    query: { title: new Search("database") },
    facets: chips({
      selectedOwnerKeys: [OWNER],
      facetSelections: {
        currentIncidentStateId: [OPEN_STATE, ACKNOWLEDGED_STATE],
      },
    }),
    searchText: "checkout",
    searchLabelIds: ["label-1"],
    sortBy: "severity",
    sortOrder: SortOrder.Descending,
    itemsOnPage: 25,
    columns: { order: ["title", "severity", "state"], hidden: ["labels"] },
  };
};

const changesFrom: (
  shown: Partial<TableViewShownState>,
) => Array<TableViewChange> = (
  shown: Partial<TableViewShownState>,
): Array<TableViewChange> => {
  return getTableViewChanges(getSavedTableViewState(view()), {
    ...shownAsPicked(),
    ...shown,
  });
};

describe("getTableViewChanges", () => {
  test("a view the table shows as it is kept has no changes", () => {
    expect(changesFrom({})).toEqual([]);
  });

  describe("the chips", () => {
    test("Clear all, which empties every chip, is a change to the filters", () => {
      expect(changesFrom({ facets: chips({}) })).toEqual([
        TableViewChange.Filters,
      ]);
    });

    test("taking one value out of a chip is a change", () => {
      expect(
        changesFrom({
          facets: chips({
            selectedOwnerKeys: [OWNER],
            facetSelections: { currentIncidentStateId: [OPEN_STATE] },
          }),
        }),
      ).toEqual([TableViewChange.Filters]);
    });

    test("taking the last value out of every chip, one by one, is the same change as Clear all", () => {
      expect(
        changesFrom({
          facets: chips({
            selectedOwnerKeys: [],
            facetSelections: { currentIncidentStateId: [] },
          }),
        }),
      ).toEqual(changesFrom({ facets: chips({}) }));
    });

    test("a chip added is a change", () => {
      expect(
        changesFrom({
          facets: chips({
            selectedOwnerKeys: [OWNER, TEAM],
            facetSelections: {
              currentIncidentStateId: [OPEN_STATE, ACKNOWLEDGED_STATE],
            },
          }),
        }),
      ).toEqual([TableViewChange.Filters]);
    });

    test("a chip's operator changed is a change", () => {
      expect(
        changesFrom({
          facets: chips({
            selectedOwnerKeys: [OWNER],
            ownerOperator: "is_not",
            facetSelections: {
              currentIncidentStateId: [OPEN_STATE, ACKNOWLEDGED_STATE],
            },
          }),
        }),
      ).toEqual([TableViewChange.Filters]);
    });

    test("a chip's values picked again in another order are no change", () => {
      expect(
        changesFrom({
          facets: chips({
            selectedOwnerKeys: [OWNER],
            facetSelections: {
              currentIncidentStateId: [ACKNOWLEDGED_STATE, OPEN_STATE],
            },
          }),
        }),
      ).toEqual([]);
    });

    test("a view written before the chips kept their operators matches the same chips", () => {
      const olderView: SavedTableViewFields = {
        ...view(),
        facets: {
          selectedOwnerKeys: [OWNER],
          facetSelections: {
            currentIncidentStateId: [OPEN_STATE, ACKNOWLEDGED_STATE],
          },
          [TABLE_VIEW_SEARCH_KEY]: { text: "checkout", labelIds: ["label-1"] },
        },
      };

      expect(
        getTableViewChanges(getSavedTableViewState(olderView), shownAsPicked()),
      ).toEqual([]);
    });

    test("a chip emptied but left on another operator filters nothing, as a chip never touched", () => {
      expect(
        changesFrom({
          facets: chips({
            selectedOwnerKeys: [OWNER],
            labelOperator: "is_not",
            facetSelections: {
              currentIncidentStateId: [OPEN_STATE, ACKNOWLEDGED_STATE],
              severity: [],
            },
            facetOperators: { severity: "is_not" },
          }),
        }),
      ).toEqual([]);
    });

    test("is empty filters with no value: values it still holds are not part of it", () => {
      const ownerless: SavedTableViewFields = {
        ...view(),
        facets: {
          ...chips({ ownerOperator: "is_empty" }),
          [TABLE_VIEW_SEARCH_KEY]: { text: "checkout", labelIds: ["label-1"] },
        },
      };

      expect(
        getTableViewChanges(getSavedTableViewState(ownerless), {
          ...shownAsPicked(),
          facets: chips({
            ownerOperator: "is_empty",
            selectedOwnerKeys: [OWNER],
          }),
        }),
      ).toEqual([]);

      // Back on "is", with nobody picked, the chip filters nothing.
      expect(
        getTableViewChanges(getSavedTableViewState(ownerless), {
          ...shownAsPicked(),
          facets: chips({ ownerOperator: "is" }),
        }),
      ).toEqual([TableViewChange.Filters]);
    });

    test("the view's own keys - shared with the project, its search - are not chips", () => {
      const sharedView: SavedTableViewFields = {
        ...view(),
        facets: {
          ...(view().facets as JSONObject),
          [TABLE_VIEW_SHARED_KEY]: true,
        },
      };

      expect(
        getTableViewChanges(
          getSavedTableViewState(sharedView),
          shownAsPicked(),
        ),
      ).toEqual([]);
    });

    test("a snapshot of another shape is compared as it is written", () => {
      const otherShape: SavedTableViewFields = {
        ...view(),
        facets: {
          owner: ["user-1", "user-2"],
          [TABLE_VIEW_SEARCH_KEY]: { text: "checkout", labelIds: ["label-1"] },
        },
      };

      expect(
        getTableViewChanges(getSavedTableViewState(otherShape), {
          ...shownAsPicked(),
          facets: { owner: ["user-2", "user-1"] },
        }),
      ).toEqual([]);

      expect(
        getTableViewChanges(getSavedTableViewState(otherShape), {
          ...shownAsPicked(),
          facets: { owner: ["user-1"] },
        }),
      ).toEqual([TableViewChange.Filters]);
    });
  });

  describe("the Filter dialog's filters", () => {
    test("a typed value on screen matches the same value as the view stores it", () => {
      expect(changesFrom({ query: { title: new Search("database") } })).toEqual(
        [],
      );
    });

    test("another value, a filter added and a filter cleared are each a change", () => {
      expect(changesFrom({ query: { title: new Search("cache") } })).toEqual([
        TableViewChange.Filters,
      ]);
      expect(
        changesFrom({
          query: {
            title: new Search("database"),
            description: new Search("eu-west"),
          },
        }),
      ).toEqual([TableViewChange.Filters]);
      expect(changesFrom({ query: {} })).toEqual([TableViewChange.Filters]);
    });

    test("a list of values in another order is no change", () => {
      const listView: SavedTableViewFields = {
        ...view(),
        query: JSONFunctions.serialize({
          incidentNumber: new Includes(["1", "2", "3"]),
        }),
      };

      expect(
        getTableViewChanges(getSavedTableViewState(listView), {
          ...shownAsPicked(),
          query: { incidentNumber: new Includes(["3", "1", "2"]) },
        }),
      ).toEqual([]);
    });

    test("a view that keeps no filters matches a table with none", () => {
      const unfiltered: SavedTableViewFields = { ...view(), query: undefined };

      expect(
        getTableViewChanges(getSavedTableViewState(unfiltered), {
          ...shownAsPicked(),
          query: {},
        }),
      ).toEqual([]);
    });
  });

  describe("the search box", () => {
    test("the same words with spaces around them are no change", () => {
      expect(changesFrom({ searchText: "  checkout " })).toEqual([]);
    });

    test("other words, or none, are a change", () => {
      expect(changesFrom({ searchText: "payments" })).toEqual([
        TableViewChange.Search,
      ]);
      expect(changesFrom({ searchText: "" })).toEqual([TableViewChange.Search]);
    });

    test("its label chips are a set", () => {
      const twoLabels: SavedTableViewFields = {
        ...view(),
        facets: {
          ...(view().facets as JSONObject),
          [TABLE_VIEW_SEARCH_KEY]: {
            text: "checkout",
            labelIds: ["label-1", "label-2"],
          },
        },
      };

      expect(
        getTableViewChanges(getSavedTableViewState(twoLabels), {
          ...shownAsPicked(),
          searchLabelIds: ["label-2", "label-1"],
        }),
      ).toEqual([]);
      expect(changesFrom({ searchLabelIds: [] })).toEqual([
        TableViewChange.Search,
      ]);
    });
  });

  describe("the sort", () => {
    test("another column, or the other way, is a change", () => {
      expect(changesFrom({ sortBy: "createdAt" })).toEqual([
        TableViewChange.Sort,
      ]);
      expect(changesFrom({ sortOrder: SortOrder.Ascending })).toEqual([
        TableViewChange.Sort,
      ]);
    });

    test("a view that keeps no sort matches a table sorted by nothing, whichever way", () => {
      const unsorted: SavedTableViewFields = { ...view(), sort: {} };

      expect(
        getTableViewChanges(getSavedTableViewState(unsorted), {
          ...shownAsPicked(),
          sortBy: null,
          sortOrder: SortOrder.Ascending,
        }),
      ).toEqual([]);
      expect(
        getTableViewChanges(getSavedTableViewState(unsorted), {
          ...shownAsPicked(),
          sortBy: "title",
          sortOrder: SortOrder.Descending,
        }),
      ).toEqual([TableViewChange.Sort]);
    });
  });

  describe("the page size", () => {
    test("another page size is a change", () => {
      expect(changesFrom({ itemsOnPage: 50 })).toEqual([
        TableViewChange.ItemsOnPage,
      ]);
    });

    test("a view that keeps none shows the default", () => {
      const noPageSize: SavedTableViewFields = {
        ...view(),
        itemsOnPage: undefined,
      };

      expect(
        getTableViewChanges(getSavedTableViewState(noPageSize), {
          ...shownAsPicked(),
          itemsOnPage: DEFAULT_TABLE_VIEW_ITEMS_ON_PAGE,
        }),
      ).toEqual([]);
    });
  });

  describe("the columns", () => {
    test("columns switched off in another order are no change", () => {
      const twoHidden: SavedTableViewFields = {
        ...view(),
        columns: { order: ["title", "state"], hidden: ["labels", "owners"] },
      };

      expect(
        getTableViewChanges(getSavedTableViewState(twoHidden), {
          ...shownAsPicked(),
          columns: { order: ["title", "state"], hidden: ["owners", "labels"] },
        }),
      ).toEqual([]);
    });

    test("columns arranged in another order, or one more switched off, are a change", () => {
      expect(
        changesFrom({
          columns: {
            order: ["severity", "title", "state"],
            hidden: ["labels"],
          },
        }),
      ).toEqual([TableViewChange.Columns]);
      expect(
        changesFrom({
          columns: {
            order: ["title", "severity", "state"],
            hidden: ["labels", "state"],
          },
        }),
      ).toEqual([TableViewChange.Columns]);
    });

    test("a view that keeps no columns matches the table's own, and not a layout of the viewer's", () => {
      const noColumns: SavedTableViewFields = { ...view(), columns: undefined };

      expect(
        getTableViewChanges(getSavedTableViewState(noColumns), {
          ...shownAsPicked(),
          columns: null,
        }),
      ).toEqual([]);
      expect(
        getTableViewChanges(getSavedTableViewState(noColumns), {
          ...shownAsPicked(),
          columns: { order: [], hidden: [] },
        }),
      ).toEqual([]);
      expect(
        getTableViewChanges(getSavedTableViewState(noColumns), {
          ...shownAsPicked(),
          columns: { order: ["state", "title"], hidden: [] },
        }),
      ).toEqual([TableViewChange.Columns]);
    });

    test("the columns are compared as the table draws them", () => {
      const projectDefault: JSONObject = {
        order: ["state", "title"],
        hidden: ["labels"],
      };
      const noColumns: SavedTableViewFields = { ...view(), columns: undefined };
      const kept: TableViewShownState = getSavedTableViewState(noColumns);

      // As kept: no columns, which is not the project's default layout.
      expect(
        getTableViewChanges(kept, {
          ...shownAsPicked(),
          columns: projectDefault,
        }),
      ).toEqual([TableViewChange.Columns]);

      // As the table draws it: a view that keeps none draws the project's.
      expect(
        getTableViewChanges(
          { ...kept, columns: kept.columns || projectDefault },
          { ...shownAsPicked(), columns: projectDefault },
        ),
      ).toEqual([]);
    });
  });

  test("every change is named once, in one order", () => {
    expect(
      changesFrom({
        facets: chips({}),
        query: {},
        searchText: "",
        sortBy: "title",
        itemsOnPage: 10,
        columns: null,
      }),
    ).toEqual([
      TableViewChange.Filters,
      TableViewChange.Search,
      TableViewChange.Sort,
      TableViewChange.ItemsOnPage,
      TableViewChange.Columns,
    ]);
  });
});

describe("getSavedTableViewState", () => {
  test("reads what a view keeps as the table shows it", () => {
    const state: TableViewShownState = getSavedTableViewState(view());

    expect(state.searchText).toBe("checkout");
    expect(state.searchLabelIds).toEqual(["label-1"]);
    expect(state.sortBy).toBe("severity");
    expect(state.sortOrder).toBe(SortOrder.Descending);
    expect(state.itemsOnPage).toBe(25);
    expect(state.facets?.[TABLE_VIEW_SEARCH_KEY]).toBeUndefined();
    expect(state.columns).toEqual({
      order: ["title", "severity", "state"],
      hidden: ["labels"],
    });
  });

  test("a view that keeps nothing shows the table's defaults", () => {
    const state: TableViewShownState = getSavedTableViewState({});

    expect(state.query).toEqual({});
    expect(state.facets).toBeNull();
    expect(state.searchText).toBe("");
    expect(state.searchLabelIds).toEqual([]);
    expect(state.sortBy).toBeNull();
    expect(state.itemsOnPage).toBe(DEFAULT_TABLE_VIEW_ITEMS_ON_PAGE);
    expect(state.columns).toBeNull();
  });
});

describe("getTableViewSort", () => {
  test("a view's one sorted field, in the order it keeps", () => {
    expect(getTableViewSort({ name: SortOrder.Ascending })).toEqual({
      sortBy: "name",
      sortOrder: SortOrder.Ascending,
    });
    expect(getTableViewSort({ name: SortOrder.Descending })).toEqual({
      sortBy: "name",
      sortOrder: SortOrder.Descending,
    });
  });

  test("a field with no readable order sorts descending, as views always did", () => {
    expect(getTableViewSort({ name: "sideways" })).toEqual({
      sortBy: "name",
      sortOrder: SortOrder.Descending,
    });
  });

  test("no sort, or a sort that is not one, is none", () => {
    for (const sort of [undefined, null, {}, [], "name"]) {
      expect(getTableViewSort(sort)).toEqual({
        sortBy: null,
        sortOrder: SortOrder.Descending,
      });
    }
  });
});

describe("getActiveFacetFilters", () => {
  test("nothing picked filters nothing", () => {
    expect(getActiveFacetFilters(chips({}))).toEqual({});
    expect(getActiveFacetFilters(null)).toEqual({});
    expect(getActiveFacetFilters(undefined)).toEqual({});
  });

  test("each chip that filters, by its operator and its values", () => {
    expect(
      getActiveFacetFilters(
        chips({
          selectedOwnerKeys: [TEAM, OWNER],
          labelOperator: "is_not_empty",
          facetSelections: { severity: ["sev-2", "sev-1"], state: [] },
          facetOperators: { severity: "is_not", state: "is_not" },
        }),
      ),
    ).toEqual({
      owner: { operator: "is", values: [TEAM, OWNER].sort() },
      labels: { operator: "is_not_empty" },
      "facet:severity": { operator: "is_not", values: ["sev-1", "sev-2"] },
    });
  });

  test("a chip whose operator alone filters counts with nothing picked", () => {
    expect(
      getActiveFacetFilters(chips({ facetOperators: { owner: "is_empty" } })),
    ).toEqual({ "facet:owner": { operator: "is_empty" } });
  });

  test("blank values filter nothing", () => {
    expect(
      getActiveFacetFilters(chips({ facetSelections: { title: [""] } })),
    ).toEqual({});
  });
});
