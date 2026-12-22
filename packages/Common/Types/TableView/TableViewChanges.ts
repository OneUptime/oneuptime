import SortOrder from "../BaseDatabase/SortOrder";
import { JSONObject } from "../JSON";
import JSONFunctions from "../JSONFunctions";
import {
  TableViewSearchState,
  getTableViewFacetSelections,
  getTableViewSearchState,
  isValuelessFacetOperator,
} from "./TableViewState";

/*
 * A saved view beside the table on screen: what the view shows when it is
 * picked, and whether the table still shows exactly that (#12703).
 *
 * A view keeps a table's filters (the Filter dialog's, the chips' and the
 * search box's), its sort, its page size and its columns. Picking one puts
 * all of that on the table. From then on any of it can change - a chip
 * cleared, "Clear all" pressed, a column sorted - while the view stays
 * picked, so Update Current View can keep the change. The view's button
 * used to name the view as if nothing had moved, over a list that no
 * longer showed it.
 *
 * The rule here is the one Update Current View and Discard Changes keep:
 * the table has changes exactly when updating the view would change what
 * it shows, and discarding them puts back exactly what it shows. So two
 * states that filter, sort and lay out the list alike are the same state,
 * however they were written: a chip's values in another order, an operator
 * left at its default, a cleared chip's empty list.
 */

// What a table shows that a saved view keeps.
export interface TableViewShownState {
  // The Filter dialog's query (BaseModelTable's own filters).
  query?: unknown;
  // The chips' selections (useResourceOwners' snapshot).
  facets?: JSONObject | null | undefined;
  searchText?: string | null | undefined;
  searchLabelIds?: Array<string> | null | undefined;
  sortBy?: string | null | undefined;
  sortOrder?: SortOrder | null | undefined;
  itemsOnPage?: number | null | undefined;
  // The columns as drawn ({ order, hidden }); nothing for the table's own.
  columns?: JSONObject | null | undefined;
}

// What a saved view keeps, as the TableView model holds it.
export interface SavedTableViewFields {
  query?: unknown;
  sort?: unknown;
  itemsOnPage?: number | null | undefined;
  facets?: JSONObject | null | undefined;
  columns?: JSONObject | null | undefined;
}

// What differs between a saved view and the table, each named once.
export enum TableViewChange {
  Filters = "Filters",
  Search = "Search",
  Sort = "Sort",
  ItemsOnPage = "ItemsOnPage",
  Columns = "Columns",
}

// The page size a view applies when it keeps none (BaseModelTable).
export const DEFAULT_TABLE_VIEW_ITEMS_ON_PAGE: number = 10;

// The operator a chip filters by when it names none (useResourceOwners).
export const DEFAULT_FACET_OPERATOR: string = "is";

export interface TableViewSort {
  sortBy: string | null;
  sortOrder: SortOrder;
}

/*
 * The sort a view applies: its one field, in the order it keeps, or none.
 * A field kept with no order is sorted descending, as views always were.
 */
export function getTableViewSort(sort: unknown): TableViewSort {
  if (!sort || typeof sort !== "object" || Array.isArray(sort)) {
    return { sortBy: null, sortOrder: SortOrder.Descending };
  }

  const sortBy: string | undefined = Object.keys(sort)[0];

  if (!sortBy) {
    return { sortBy: null, sortOrder: SortOrder.Descending };
  }

  const sortOrder: unknown = (sort as Record<string, unknown>)[sortBy];

  return {
    sortBy: sortBy,
    sortOrder:
      sortOrder === SortOrder.Ascending
        ? SortOrder.Ascending
        : SortOrder.Descending,
  };
}

/*
 * What a saved view puts on a table once it is picked, as the view keeps
 * it. A table may show some of it its own way - the columns it draws for a
 * layout, a sort the reader may not order by - and says how through the
 * view's button (TableViewElement's resolveViewState).
 */
export function getSavedTableViewState(
  view: SavedTableViewFields,
): TableViewShownState {
  const search: TableViewSearchState = getTableViewSearchState(view.facets);
  const sort: TableViewSort = getTableViewSort(view.sort);

  return {
    query: view.query || {},
    facets: getTableViewFacetSelections(view.facets),
    searchText: search.text,
    searchLabelIds: search.labelIds,
    sortBy: sort.sortBy,
    sortOrder: sort.sortOrder,
    itemsOnPage: view.itemsOnPage || DEFAULT_TABLE_VIEW_ITEMS_ON_PAGE,
    columns:
      view.columns && typeof view.columns === "object" ? view.columns : null,
  };
}

const isPlainObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const isScalar: (value: unknown) => boolean = (value: unknown): boolean => {
  return (
    typeof value === "string" ||
    typeof value === "number" ||
    typeof value === "boolean"
  );
};

// A list of plain values as the set it is: once each, in one order.
const toSortedSet: (values: Array<unknown>) => Array<unknown> = (
  values: Array<unknown>,
): Array<unknown> => {
  const byKey: Map<string, unknown> = new Map<string, unknown>();

  for (const value of values) {
    byKey.set(`${typeof value}:${String(value)}`, value);
  }

  return Array.from(byKey.keys())
    .sort()
    .map((key: string): unknown => {
      return byKey.get(key);
    });
};

/*
 * A value as it filters, whatever way it was written: an object's keys in
 * one order, nothing kept that says nothing (undefined, null, {} and []),
 * and a list of plain values as the set it is ("b", "a" is "a", "b").
 * Undefined is "nothing at all".
 */
const canonicalize: (value: unknown) => unknown = (value: unknown): unknown => {
  if (value === null || value === undefined) {
    return undefined;
  }

  if (isScalar(value)) {
    return value;
  }

  if (Array.isArray(value)) {
    const items: Array<unknown> = value
      .map((item: unknown): unknown => {
        return canonicalize(item);
      })
      .filter((item: unknown): boolean => {
        return item !== undefined;
      });

    if (items.length === 0) {
      return undefined;
    }

    return items.every(isScalar) ? toSortedSet(items) : items;
  }

  if (isPlainObject(value)) {
    const result: Record<string, unknown> = {};

    for (const key of Object.keys(value).sort()) {
      const item: unknown = canonicalize(value[key]);

      if (item !== undefined) {
        result[key] = item;
      }
    }

    return Object.keys(result).length > 0 ? result : undefined;
  }

  return undefined;
};

const isSame: (first: unknown, second: unknown) => boolean = (
  first: unknown,
  second: unknown,
): boolean => {
  return (
    JSON.stringify(first === undefined ? null : first) ===
    JSON.stringify(second === undefined ? null : second)
  );
};

/*
 * The Filter dialog's query as it filters. Its values are typed (Search,
 * Includes, InBetween...) on screen and plain JSON in a stored view, so
 * both are written out the way the view stores them first.
 */
const getQueryFilters: (query: unknown) => unknown = (
  query: unknown,
): unknown => {
  if (!isPlainObject(query)) {
    return undefined;
  }

  let written: unknown = query;

  try {
    written = JSONFunctions.serialize(query as JSONObject);
  } catch {
    written = query;
  }

  return canonicalize(written);
};

// The keys of useResourceOwners' snapshot (FacetSelectionState).
const FACET_SNAPSHOT_KEYS: ReadonlyArray<string> = [
  "selectedOwnerKeys",
  "selectedLabelIds",
  "facetSelections",
  "ownerOperator",
  "labelOperator",
  "facetOperators",
];

/*
 * One chip as it filters, or nothing for a chip that does not: its
 * operator and the values it was given. "Is empty" and "is not empty"
 * filter with no value, so any values they still hold are not part of it.
 */
const getChipFilter: (
  operator: unknown,
  values: unknown,
) => JSONObject | undefined = (
  operator: unknown,
  values: unknown,
): JSONObject | undefined => {
  const resolvedOperator: string =
    typeof operator === "string" && operator.length > 0
      ? operator
      : DEFAULT_FACET_OPERATOR;

  if (isValuelessFacetOperator(resolvedOperator)) {
    return { operator: resolvedOperator };
  }

  const pickedValues: Array<unknown> = Array.isArray(values)
    ? values.filter((value: unknown): boolean => {
        return (
          (typeof value === "string" && value.length > 0) ||
          typeof value === "number"
        );
      })
    : [];

  if (pickedValues.length === 0) {
    return undefined;
  }

  return {
    operator: resolvedOperator,
    values: toSortedSet(pickedValues),
  } as JSONObject;
};

/*
 * What the chips filter the list by. A chip with nothing picked filters
 * nothing, whatever operator it was left on, so it is left out: a cleared
 * chip and one never touched are the same chip.
 */
export function getActiveFacetFilters(
  facets: JSONObject | null | undefined,
): JSONObject {
  const selections: JSONObject = getTableViewFacetSelections(facets) || {};
  const filters: JSONObject = {};

  const owner: JSONObject | undefined = getChipFilter(
    selections["ownerOperator"],
    selections["selectedOwnerKeys"],
  );

  if (owner) {
    filters["owner"] = owner;
  }

  const labels: JSONObject | undefined = getChipFilter(
    selections["labelOperator"],
    selections["selectedLabelIds"],
  );

  if (labels) {
    filters["labels"] = labels;
  }

  const facetSelections: Record<string, unknown> = isPlainObject(
    selections["facetSelections"],
  )
    ? selections["facetSelections"]
    : {};
  const facetOperators: Record<string, unknown> = isPlainObject(
    selections["facetOperators"],
  )
    ? selections["facetOperators"]
    : {};

  const facetKeys: Array<string> = Array.from(
    new Set<string>([
      ...Object.keys(facetSelections),
      ...Object.keys(facetOperators),
    ]),
  ).sort();

  for (const facetKey of facetKeys) {
    const filter: JSONObject | undefined = getChipFilter(
      facetOperators[facetKey],
      facetSelections[facetKey],
    );

    if (filter) {
      filters[`facet:${facetKey}`] = filter;
    }
  }

  // A snapshot of another shape is compared as it is written.
  for (const key of Object.keys(selections).sort()) {
    if (FACET_SNAPSHOT_KEYS.includes(key)) {
      continue;
    }

    const value: unknown = canonicalize(selections[key]);

    if (value !== undefined) {
      filters[`other:${key}`] = value as JSONObject;
    }
  }

  return filters;
}

const getSearch: (state: TableViewShownState) => JSONObject = (
  state: TableViewShownState,
): JSONObject => {
  const labelIds: Array<string> = (state.searchLabelIds || [])
    .map((id: string): string => {
      return typeof id === "string" ? id.trim() : "";
    })
    .filter((id: string): boolean => {
      return id.length > 0;
    });

  return {
    text: (state.searchText || "").trim(),
    labelIds: toSortedSet(labelIds) as Array<string>,
  };
};

const isSameSort: (
  saved: TableViewShownState,
  shown: TableViewShownState,
) => boolean = (
  saved: TableViewShownState,
  shown: TableViewShownState,
): boolean => {
  const savedSortBy: string | null = saved.sortBy || null;
  const shownSortBy: string | null = shown.sortBy || null;

  if (savedSortBy !== shownSortBy) {
    return false;
  }

  // No field sorted: the order has nothing to sort.
  if (!savedSortBy) {
    return true;
  }

  return (
    (saved.sortOrder || SortOrder.Descending) ===
    (shown.sortOrder || SortOrder.Descending)
  );
};

const getIds: (value: unknown) => Array<string> = (
  value: unknown,
): Array<string> => {
  if (!Array.isArray(value)) {
    return [];
  }

  return value.filter((id: unknown): id is string => {
    return typeof id === "string" && id.length > 0;
  });
};

/*
 * A column layout as drawn: its order as arranged, the columns switched
 * off as the set they are. No layout, or an empty one, is the table's own.
 */
const getColumnLayout: (columns: JSONObject | null | undefined) => unknown = (
  columns: JSONObject | null | undefined,
): unknown => {
  if (!isPlainObject(columns)) {
    return undefined;
  }

  const layout: Record<string, unknown> = {};

  for (const key of Object.keys(columns).sort()) {
    if (key === "order") {
      const order: Array<string> = getIds(columns[key]);

      if (order.length > 0) {
        layout[key] = order;
      }

      continue;
    }

    if (key === "hidden") {
      const hidden: Array<string> = getIds(columns[key]);

      if (hidden.length > 0) {
        layout[key] = toSortedSet(hidden);
      }

      continue;
    }

    const value: unknown = canonicalize(columns[key]);

    if (value !== undefined) {
      layout[key] = value;
    }
  }

  return Object.keys(layout).length > 0 ? layout : undefined;
};

/*
 * What the table shows that the saved view does not: nothing while the
 * table shows the view as it is kept.
 */
export function getTableViewChanges(
  saved: TableViewShownState,
  shown: TableViewShownState,
): Array<TableViewChange> {
  const changes: Array<TableViewChange> = [];

  if (
    !isSame(getQueryFilters(saved.query), getQueryFilters(shown.query)) ||
    !isSame(
      getActiveFacetFilters(saved.facets),
      getActiveFacetFilters(shown.facets),
    )
  ) {
    changes.push(TableViewChange.Filters);
  }

  if (!isSame(getSearch(saved), getSearch(shown))) {
    changes.push(TableViewChange.Search);
  }

  if (!isSameSort(saved, shown)) {
    changes.push(TableViewChange.Sort);
  }

  if (
    (saved.itemsOnPage || DEFAULT_TABLE_VIEW_ITEMS_ON_PAGE) !==
    (shown.itemsOnPage || DEFAULT_TABLE_VIEW_ITEMS_ON_PAGE)
  ) {
    changes.push(TableViewChange.ItemsOnPage);
  }

  if (!isSame(getColumnLayout(saved.columns), getColumnLayout(shown.columns))) {
    changes.push(TableViewChange.Columns);
  }

  return changes;
}
