import {
  DEFAULT_FLEET_SORT,
  FleetFilters,
  FleetKind,
  FleetShow,
  FleetSort,
  FleetSortColumn,
} from "./FleetTypes";
import Dictionary from "Common/Types/Dictionary";

/*
 * What Fleet is showing - which rows, of which type, searched for what, in
 * which order and on which page - kept in the address, as other lists keep
 * theirs: a link opens the same view, and going to an agent's page and back
 * finds the list as it was.
 *
 *   ?show=needs-attention&type=docker-agent&search=edge&page=3
 *
 * The query string is untrusted: what cannot be read is as if it was not
 * there. Plain logic, free of React.
 */

export interface FleetView extends FleetFilters {
  sort: FleetSort;
  // From 1.
  page: number;
}

const FLEET_SHOW_PARAM: string = "show";
const FLEET_KIND_PARAM: string = "type";
const FLEET_SEARCH_PARAM: string = "search";
const FLEET_SORT_PARAM: string = "sort";
const FLEET_ORDER_PARAM: string = "order";
const FLEET_PAGE_PARAM: string = "page";

const DESCENDING: string = "desc";

// Long enough for any name, short enough to keep an address usable.
const MAX_SEARCH_LENGTH: number = 200;
const PAGE_NUMBER: RegExp = /^[1-9]\d{0,5}$/;

// A column as the address calls it: by the words of its header.
const SORT_NAMES: Readonly<Record<FleetSortColumn, string>> = {
  name: "name",
  kind: "type",
  status: "status",
  version: "version",
  lastSeenAt: "last-seen",
};

// What a link that promises the old agents opens Fleet with.
export const FLEET_UPDATE_AVAILABLE_QUERY: Dictionary<string> = {
  [FLEET_SHOW_PARAM]: FleetShow.UpdateAvailable,
};

export function getDefaultFleetView(): FleetView {
  return {
    show: FleetShow.All,
    kind: null,
    search: "",
    sort: DEFAULT_FLEET_SORT,
    page: 1,
  };
}

function readOneOf<T extends string>(
  value: string | null,
  known: ReadonlyArray<T>,
): T | null {
  return known.includes(value as T) ? (value as T) : null;
}

function readSort(read: (name: string) => string | null): FleetSort {
  const name: string | null = read(FLEET_SORT_PARAM);
  const column: FleetSortColumn | undefined = (
    Object.keys(SORT_NAMES) as Array<FleetSortColumn>
  ).find((candidate: FleetSortColumn): boolean => {
    return SORT_NAMES[candidate] === name;
  });

  return column
    ? {
        column: column,
        isDescending: read(FLEET_ORDER_PARAM) === DESCENDING,
      }
    : DEFAULT_FLEET_SORT;
}

export function readFleetView(
  read: (name: string) => string | null,
): FleetView {
  const page: string = read(FLEET_PAGE_PARAM) || "";

  return {
    show:
      readOneOf<FleetShow>(read(FLEET_SHOW_PARAM), Object.values(FleetShow)) ||
      FleetShow.All,
    kind: readOneOf<FleetKind>(
      read(FLEET_KIND_PARAM),
      Object.values(FleetKind),
    ),
    search: (read(FLEET_SEARCH_PARAM) || "").slice(0, MAX_SEARCH_LENGTH),
    sort: readSort(read),
    page: PAGE_NUMBER.test(page) ? Number(page) : 1,
  };
}

/*
 * The view as the address's parameters. Every one of them is named, and null
 * - which takes it out of the address - where the view is as Fleet opens.
 */
export function toFleetUrlParams(view: FleetView): Dictionary<string | null> {
  const isDefaultSort: boolean =
    view.sort.column === DEFAULT_FLEET_SORT.column &&
    view.sort.isDescending === DEFAULT_FLEET_SORT.isDescending;

  return {
    [FLEET_SHOW_PARAM]: view.show === FleetShow.All ? null : view.show,
    [FLEET_KIND_PARAM]: view.kind,
    [FLEET_SEARCH_PARAM]: view.search.trim() || null,
    [FLEET_SORT_PARAM]: isDefaultSort ? null : SORT_NAMES[view.sort.column],
    [FLEET_ORDER_PARAM]:
      !isDefaultSort && view.sort.isDescending ? DESCENDING : null,
    [FLEET_PAGE_PARAM]: view.page > 1 ? view.page.toString() : null,
  };
}
