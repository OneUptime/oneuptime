import TableViewUrlState, {
  MaxItemsOnPage,
  TableViewUrlStateData,
} from "../../../UI/Utils/TableViewUrlState";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

/*
 * The `view` slice carries the parts of a table's state that aren't column
 * filters: the search box, its label chips, the active sort and where the user
 * is in the pagination.
 *
 * Two properties matter and are pinned here:
 *
 *  1. Defaults are never written. A table nobody has touched must contribute
 *     no query params at all, otherwise every page in the app grows a tail of
 *     noise the first time it renders.
 *  2. Every field is validated independently on the way back in. The param is
 *     user-editable, so `?...-view={"page":"drop table"}` has to degrade to
 *     "no page", not to a broken table or a hostile value in the API call.
 */

describe("TableViewUrlState.toJSON", () => {
  test("returns null when nothing differs from the defaults", () => {
    expect(TableViewUrlState.toJSON({})).toBeNull();
    expect(
      TableViewUrlState.toJSON({
        search: "",
        labels: [],
        page: 1,
      }),
    ).toBeNull();
  });

  test("treats a whitespace-only search as empty", () => {
    expect(TableViewUrlState.toJSON({ search: "   " })).toBeNull();
  });

  test("includes a search term", () => {
    expect(TableViewUrlState.toJSON({ search: "api" })).toEqual({
      search: "api",
    });
  });

  test("includes selected labels and drops empty ids", () => {
    expect(TableViewUrlState.toJSON({ labels: ["a", "", "b"] })).toEqual({
      labels: ["a", "b"],
    });
  });

  test("omits the page when it is the first one", () => {
    expect(TableViewUrlState.toJSON({ page: 1 })).toBeNull();
    expect(TableViewUrlState.toJSON({ page: 3 })).toEqual({ page: 3 });
  });

  test("omits a sort that matches the table's own default", () => {
    expect(
      TableViewUrlState.toJSON(
        { sortBy: "createdAt", sortOrder: SortOrder.Descending },
        { sortBy: "createdAt", sortOrder: SortOrder.Descending },
      ),
    ).toBeNull();
  });

  test("includes a sort that differs from the default field", () => {
    expect(
      TableViewUrlState.toJSON(
        { sortBy: "name", sortOrder: SortOrder.Ascending },
        { sortBy: "createdAt", sortOrder: SortOrder.Descending },
      ),
    ).toEqual({ sortBy: "name", sortOrder: SortOrder.Ascending });
  });

  test("includes a sort that only differs by direction", () => {
    expect(
      TableViewUrlState.toJSON(
        { sortBy: "createdAt", sortOrder: SortOrder.Ascending },
        { sortBy: "createdAt", sortOrder: SortOrder.Descending },
      ),
    ).toEqual({ sortBy: "createdAt", sortOrder: SortOrder.Ascending });
  });

  test("includes a sort when the table had no default", () => {
    expect(
      TableViewUrlState.toJSON({
        sortBy: "name",
        sortOrder: SortOrder.Ascending,
      }),
    ).toEqual({ sortBy: "name", sortOrder: SortOrder.Ascending });
  });

  test("includes the page size only when one was supplied", () => {
    expect(TableViewUrlState.toJSON({ itemsOnPage: 50 })).toEqual({
      itemsOnPage: 50,
    });
    expect(TableViewUrlState.toJSON({ itemsOnPage: undefined })).toBeNull();
  });

  test("carries every field at once", () => {
    expect(
      TableViewUrlState.toJSON({
        search: "api",
        labels: ["label-1"],
        sortBy: "name",
        sortOrder: SortOrder.Descending,
        page: 4,
        itemsOnPage: 25,
      }),
    ).toEqual({
      search: "api",
      labels: ["label-1"],
      sortBy: "name",
      sortOrder: SortOrder.Descending,
      page: 4,
      itemsOnPage: 25,
    });
  });
});

describe("TableViewUrlState.fromJSON", () => {
  test("returns an empty state for null / undefined / a non-object", () => {
    expect(TableViewUrlState.fromJSON(null)).toEqual({});
    expect(TableViewUrlState.fromJSON(undefined)).toEqual({});
    expect(TableViewUrlState.fromJSON("nope" as unknown as JSONObject)).toEqual(
      {},
    );
  });

  test("reads a well-formed snapshot", () => {
    expect(
      TableViewUrlState.fromJSON({
        search: "api",
        labels: ["a", "b"],
        sortBy: "name",
        sortOrder: SortOrder.Descending,
        page: 3,
        itemsOnPage: 25,
      }),
    ).toEqual({
      search: "api",
      labels: ["a", "b"],
      sortBy: "name",
      sortOrder: SortOrder.Descending,
      page: 3,
      itemsOnPage: 25,
    });
  });

  describe("hand-edited values are rejected field by field", () => {
    test("a non-string search is dropped", () => {
      expect(
        TableViewUrlState.fromJSON({ search: 5 as unknown as string }).search,
      ).toBeUndefined();
    });

    test("an empty search is dropped", () => {
      expect(
        TableViewUrlState.fromJSON({ search: "  " }).search,
      ).toBeUndefined();
    });

    test("labels that aren't an array are dropped", () => {
      expect(
        TableViewUrlState.fromJSON({ labels: "a" as unknown as Array<string> })
          .labels,
      ).toBeUndefined();
    });

    test("non-string entries inside labels are dropped", () => {
      expect(
        TableViewUrlState.fromJSON({
          labels: ["a", 5, null, "b"] as unknown as Array<string>,
        }).labels,
      ).toEqual(["a", "b"]);
    });

    test("an unrecognised sortOrder falls back to ascending", () => {
      expect(
        TableViewUrlState.fromJSON({
          sortBy: "name",
          sortOrder: "sideways" as unknown as SortOrder,
        }),
      ).toEqual({ sortBy: "name", sortOrder: SortOrder.Ascending });
    });

    test("a sortOrder without a sortBy is ignored", () => {
      expect(
        TableViewUrlState.fromJSON({ sortOrder: SortOrder.Descending }),
      ).toEqual({});
    });

    test("a non-numeric page is dropped", () => {
      expect(
        TableViewUrlState.fromJSON({ page: "2" as unknown as number }).page,
      ).toBeUndefined();
    });

    test("a zero or negative page is dropped", () => {
      expect(TableViewUrlState.fromJSON({ page: 0 }).page).toBeUndefined();
      expect(TableViewUrlState.fromJSON({ page: -4 }).page).toBeUndefined();
    });

    test("a fractional page is floored", () => {
      expect(TableViewUrlState.fromJSON({ page: 3.9 }).page).toBe(3);
    });

    test("NaN and Infinity are dropped", () => {
      expect(TableViewUrlState.fromJSON({ page: NaN }).page).toBeUndefined();
      expect(
        TableViewUrlState.fromJSON({ page: Infinity }).page,
      ).toBeUndefined();
    });

    test("a page size above the cap is dropped rather than sent to the API", () => {
      expect(
        TableViewUrlState.fromJSON({ itemsOnPage: MaxItemsOnPage }).itemsOnPage,
      ).toBe(MaxItemsOnPage);
      expect(
        TableViewUrlState.fromJSON({ itemsOnPage: MaxItemsOnPage + 1 })
          .itemsOnPage,
      ).toBeUndefined();
      expect(
        TableViewUrlState.fromJSON({ itemsOnPage: 10_000_000 }).itemsOnPage,
      ).toBeUndefined();
    });

    test("one bad field does not discard the good ones", () => {
      expect(
        TableViewUrlState.fromJSON({
          search: "api",
          page: "not a page" as unknown as number,
          itemsOnPage: -1,
          sortBy: "name",
          sortOrder: SortOrder.Descending,
        }),
      ).toEqual({
        search: "api",
        sortBy: "name",
        sortOrder: SortOrder.Descending,
      });
    });

    test("unknown keys are ignored entirely", () => {
      expect(
        TableViewUrlState.fromJSON({
          search: "api",
          somethingElse: "ignored",
        } as unknown as JSONObject),
      ).toEqual({ search: "api" });
    });
  });
});

/*
 * The saved view the table is showing, by its id (#12703): Back from a row,
 * a reload or a link still names the view the rest of the address was built
 * from, instead of a table that has silently left it.
 */
describe("TableViewUrlState saved view", () => {
  const VIEW_ID: string = "a1b2c3d4-0001-4000-8000-000000000001";

  test("a saved view's id goes on the address", () => {
    expect(TableViewUrlState.toJSON({ savedViewId: VIEW_ID })).toEqual({
      savedViewId: VIEW_ID,
    });
  });

  test("goes alongside the rest of the view", () => {
    expect(
      TableViewUrlState.toJSON({
        search: "api",
        page: 2,
        savedViewId: VIEW_ID,
      }),
    ).toEqual({ search: "api", page: 2, savedViewId: VIEW_ID });
  });

  test("no saved view, nothing on the address for it", () => {
    expect(TableViewUrlState.toJSON({ savedViewId: undefined })).toBeNull();
    expect(TableViewUrlState.toJSON({ savedViewId: "" })).toBeNull();
  });

  test("what is not an id is never written", () => {
    expect(TableViewUrlState.toJSON({ savedViewId: "not-a-view" })).toBeNull();
  });

  test("is read back", () => {
    expect(TableViewUrlState.fromJSON({ savedViewId: VIEW_ID })).toEqual({
      savedViewId: VIEW_ID,
    });
  });

  test.each<[string, unknown]>([
    ["a word", "open-incidents"],
    ["a number", 42],
    ["an object", { id: VIEW_ID }],
    ["a list", [VIEW_ID]],
    ["an id with more after it", `${VIEW_ID}"><script>`],
  ])("%s, hand-edited in, is dropped", (_kind: string, value: unknown) => {
    expect(
      TableViewUrlState.fromJSON({
        search: "api",
        savedViewId: value,
      } as unknown as JSONObject),
    ).toEqual({ search: "api" });
  });
});

/*
 * A table with a sort of its own, with that sort taken off - a saved view
 * that keeps no sort, or Clear saved view (#12703). Left off the address,
 * Back put the table's own sort back on, and a view that keeps no sort read
 * as changed.
 */
describe("TableViewUrlState with the table's own sort taken off", () => {
  test("is said outright", () => {
    expect(
      TableViewUrlState.toJSON(
        { sortBy: null, sortOrder: SortOrder.Descending },
        { sortBy: "createdAt", sortOrder: SortOrder.Descending },
      ),
    ).toEqual({ sortBy: null });
  });

  test("a table with no sort of its own has nothing to say", () => {
    expect(
      TableViewUrlState.toJSON({
        sortBy: null,
        sortOrder: SortOrder.Descending,
      }),
    ).toBeNull();
  });

  test("a sort not given at all is not a sort taken off", () => {
    expect(
      TableViewUrlState.toJSON(
        { sortBy: undefined },
        { sortBy: "createdAt", sortOrder: SortOrder.Descending },
      ),
    ).toBeNull();
  });

  test("is read back", () => {
    expect(TableViewUrlState.fromJSON({ sortBy: null })).toEqual({
      sortBy: null,
    });
  });

  test("survives the round trip", () => {
    const json: JSONObject | null = TableViewUrlState.toJSON(
      { sortBy: null, page: 2 },
      { sortBy: "createdAt" },
    );

    expect(
      TableViewUrlState.fromJSON(JSON.parse(JSON.stringify(json))),
    ).toEqual({ sortBy: null, page: 2 });
  });
});

describe("TableViewUrlState round trip", () => {
  test("survives toJSON -> JSON -> fromJSON unchanged", () => {
    const state: TableViewUrlStateData = {
      search: "api gateway",
      labels: ["label-1", "label-2"],
      sortBy: "name",
      sortOrder: SortOrder.Descending,
      page: 7,
      itemsOnPage: 50,
      savedViewId: "a1b2c3d4-0001-4000-8000-000000000001",
    };

    const json: JSONObject | null = TableViewUrlState.toJSON(state);

    expect(
      TableViewUrlState.fromJSON(JSON.parse(JSON.stringify(json))),
    ).toEqual(state);
  });
});
