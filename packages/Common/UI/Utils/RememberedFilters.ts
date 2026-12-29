import LocalStorage from "./LocalStorage";
import Navigation from "./Navigation";
import TableFilterUrlState from "./TableFilterUrlState";
import UserUtil from "./User";
import Dictionary from "../../Types/Dictionary";
import { VoidFunction } from "../../Types/FunctionTypes";

/*
 * THE FILTERS SOMEBODY LAST SET ON A LIST, SET AGAIN WHEN THEY COME BACK
 * (#16266).
 *
 * A list keeps its filters in its address (TableFilterUrlState), so a
 * reload, Back and a link bring them back. Opened from the menu it has a
 * bare address, and a responder picked the same team every time they came
 * back to it. A page that remembers its list (useRememberedFilters) keeps
 * what its address said of the filters after the last change made by hand,
 * and says it again when the page is opened with a bare address.
 *
 * Putting it back in the address, before the list is first read, is all it
 * does. The list takes it from there as it takes a link's, so what holds for
 * any filtered list holds for this one: its chips and Clear all say it is
 * filtered, one with nothing to show says the filters hide what there is, and
 * a value the list no longer offers is left out.
 *
 *   - An address that says anything of the list wins, and is not remembered:
 *     a link shows what its sender meant, that once.
 *   - Only a change made by hand is remembered. Clearing the filters
 *     forgets them.
 *   - The search, the sort and the page are not: a search is a question
 *     asked once.
 *
 * Kept in the browser, for each person, page and list. A page's path holds
 * its project, so every project has its own. How somebody reads a list is
 * where they work, as its column widths and page size are, and the browser
 * has it before the list is first read, with nothing asked of the server.
 * Signing out forgets it (KeptAfterSignOut.ts).
 */
export interface RememberedList {
  // The key the list keeps its state under in the address.
  listKey: string;
  // The page's own parameters that narrow the list too: ?view=.
  pageParams?: ReadonlyArray<string> | undefined;
}

/*
 * ?filters=none: a link to the whole list, which nothing remembered narrows.
 * For a number that promises what it opens - Home's 4 open incidents.
 */
const FILTERS_PARAM: string = "filters";
const NO_FILTERS: string = "none";

export const WHOLE_LIST_QUERY: Readonly<Dictionary<string>> = {
  [FILTERS_PARAM]: NO_FILTERS,
};

const STORAGE_KEY_PREFIX: string = "oneuptime.list.filters";

// The parameters that hold a list's filters.
const getFilterParams: (list: RememberedList) => Array<string> = (
  list: RememberedList,
): Array<string> => {
  return [
    TableFilterUrlState.getParamName(list.listKey, "filter"),
    TableFilterUrlState.getParamName(list.listKey, "facets"),
    ...(list.pageParams || []),
  ];
};

// Whether the address says anything of the list: its filters, search or page.
const isNamedInAddress: (list: RememberedList) => boolean = (
  list: RememberedList,
): boolean => {
  return (
    Navigation.getQueryStringByName(FILTERS_PARAM) === NO_FILTERS ||
    [
      ...TableFilterUrlState.getAllParamNames(list.listKey),
      ...(list.pageParams || []),
    ].some((param: string): boolean => {
      return Navigation.getQueryStringByName(param) !== null;
    })
  );
};

/*
 * Whose filters, on which page and list. Null with nobody signed in. A page
 * is the same with and without a slash at the end of its path: the menu
 * opens /home/, and another project picked in the header /home.
 */
const getStorageKey: (list: RememberedList) => string | null = (
  list: RememberedList,
): string | null => {
  const userId: string = UserUtil.getUserId().toString();

  return userId
    ? [
        STORAGE_KEY_PREFIX,
        userId,
        Navigation.getCurrentPath().toString().replace(/\/+$/, ""),
        list.listKey,
      ].join(":")
    : null;
};

/*
 * What is kept for the list. Where the browser lets nothing be read or kept,
 * or cannot say who is signed in, a list opens whole, as it always did.
 */
const read: (list: RememberedList) => unknown = (
  list: RememberedList,
): unknown => {
  try {
    const storageKey: string | null = getStorageKey(list);

    return storageKey ? LocalStorage.getItem(storageKey) : null;
  } catch {
    return null;
  }
};

const write: (list: RememberedList, params: Dictionary<string>) => void = (
  list: RememberedList,
  params: Dictionary<string>,
): void => {
  try {
    const storageKey: string | null = getStorageKey(list);

    if (storageKey && Object.keys(params).length > 0) {
      LocalStorage.setItem(storageKey, params);
    } else if (storageKey) {
      LocalStorage.removeItem(storageKey);
    }
  } catch {
    // Nothing is kept: the list opens whole next time.
  }
};

export default class RememberedFilters {
  // The lists on the page that remember their filters, by their keys.
  private static lists: Map<string, RememberedList> = new Map<
    string,
    RememberedList
  >();

  // Those of them that opened with what was remembered.
  private static restored: Set<string> = new Set<string>();

  /*
   * Remembers the list's filters from now on, until the function returned
   * is called. Until then `remember` leaves the list alone.
   */
  public static open(list: RememberedList): VoidFunction {
    this.lists.set(list.listKey, list);

    return (): void => {
      this.lists.delete(list.listKey);
      this.restored.delete(list.listKey);
    };
  }

  /*
   * Puts the filters remembered for the list in its address, unless the
   * address says something of the list already. For before the list is
   * first drawn: a list reads its address once, as it opens.
   */
  public static restore(list: RememberedList): void {
    const remembered: unknown = isNamedInAddress(list) ? null : read(list);

    if (!remembered || typeof remembered !== "object") {
      return;
    }

    const params: Dictionary<string> = {};

    // Only what the list still keeps its filters under.
    for (const param of getFilterParams(list)) {
      const value: unknown = (remembered as Dictionary<unknown>)[param];

      if (typeof value === "string" && value) {
        params[param] = value;
      }
    }

    if (Object.keys(params).length > 0) {
      Navigation.setQueryString(params);
      this.restored.add(list.listKey);
    }
  }

  /*
   * Whether the list opened with what was remembered, not with a link's. A
   * value that is gone since is then taken out: nobody asked for it today.
   */
  public static isRestored(listKey: string | undefined): boolean {
    return Boolean(listKey && this.restored.has(listKey));
  }

  /*
   * Remembers what the address now says of the list's filters. Called after
   * a change made by hand has reached the address; a list whose page does
   * not remember is left alone.
   */
  public static remember(listKey: string | undefined): void {
    const list: RememberedList | undefined = listKey
      ? this.lists.get(listKey)
      : undefined;

    if (!list) {
      return;
    }

    const params: Dictionary<string> = {};

    for (const param of getFilterParams(list)) {
      const value: string | null = Navigation.getQueryStringByName(param);

      if (value) {
        params[param] = value;
      }
    }

    write(list, params);
  }
}
