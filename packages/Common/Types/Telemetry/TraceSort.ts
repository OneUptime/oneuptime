import SortOrder from "../BaseDatabase/SortOrder";
import type Dictionary from "../Dictionary";

/*
 * How the traces explorer orders its spans list.
 *
 *   - StartTime (the default): when the span began (`startTime`). Descending
 *     shows the newest spans first; ascending shows the oldest first.
 *   - Duration: how long the span ran (`durationUnixNano`). Descending puts
 *     the slowest spans at the top — the #1 latency-debugging view — and
 *     ascending puts the fastest first.
 *
 * Pure, so URL parsing, saved-view round-tripping, toggle transitions and
 * ClickHouse API sort payloads are unit-tested on their own.
 */
export enum TraceSortField {
  StartTime = "startTime",
  Duration = "durationUnixNano",
}

export interface TraceSortState {
  field: TraceSortField;
  order: SortOrder;
}

export const DEFAULT_TRACE_SORT_FIELD: TraceSortField =
  TraceSortField.StartTime;
export const DEFAULT_TRACE_SORT_ORDER: SortOrder = SortOrder.Descending;

export const DEFAULT_TRACE_SORT: TraceSortState = {
  field: DEFAULT_TRACE_SORT_FIELD,
  order: DEFAULT_TRACE_SORT_ORDER,
};

export const TRACE_SORT_BY_URL_PARAM: string = "sortBy";
export const TRACE_SORT_ORDER_URL_PARAM: string = "sortOrder";

// Human-friendly URL tokens kept short and readable in shared links.
const TRACE_SORT_FIELD_URL_VALUES: Record<TraceSortField, string> = {
  [TraceSortField.StartTime]: "startTime",
  [TraceSortField.Duration]: "duration",
};

// Reads one query param, as URLSearchParams.get does.
export type ReadTraceSortUrlParamFunction = (
  name: string,
) => string | null | undefined;

export function parseTraceSortField(value: unknown): TraceSortField | null {
  if (typeof value !== "string") {
    return null;
  }

  const normalized: string = value.trim().toLowerCase();

  if (
    normalized === "starttime" ||
    normalized === "time" ||
    normalized === "date"
  ) {
    return TraceSortField.StartTime;
  }

  if (normalized === "durationunixnano" || normalized === "duration") {
    return TraceSortField.Duration;
  }

  return null;
}

export function parseTraceSortOrder(value: unknown): SortOrder | null {
  if (typeof value !== "string") {
    return null;
  }

  const normalized: string = value.trim().toUpperCase();

  if (normalized === SortOrder.Ascending) {
    return SortOrder.Ascending;
  }

  if (normalized === SortOrder.Descending) {
    return SortOrder.Descending;
  }

  return null;
}

export function isDefaultTraceSort(sort: TraceSortState): boolean {
  return (
    sort.field === DEFAULT_TRACE_SORT_FIELD &&
    sort.order === DEFAULT_TRACE_SORT_ORDER
  );
}

/*
 * What clicking a sortable column header does:
 *   - Clicking the already-active column flips Descending <-> Ascending.
 *   - Clicking a different column starts Descending — slowest spans first for
 *     Duration, newest spans first for Time.
 */
export function getNextTraceSort(
  current: TraceSortState,
  clickedField: TraceSortField,
): TraceSortState {
  if (current.field === clickedField) {
    return {
      field: clickedField,
      order:
        current.order === SortOrder.Descending
          ? SortOrder.Ascending
          : SortOrder.Descending,
    };
  }

  return {
    field: clickedField,
    order: SortOrder.Descending,
  };
}

export function readTraceSortFromUrl(
  read: ReadTraceSortUrlParamFunction,
): TraceSortState {
  const parsedField: TraceSortField | null = parseTraceSortField(
    read(TRACE_SORT_BY_URL_PARAM),
  );
  const parsedOrder: SortOrder | null = parseTraceSortOrder(
    read(TRACE_SORT_ORDER_URL_PARAM),
  );

  return {
    field: parsedField ?? DEFAULT_TRACE_SORT_FIELD,
    order: parsedOrder ?? DEFAULT_TRACE_SORT_ORDER,
  };
}

/*
 * Params to write into the explorer's URL. Omitted (null) when matching the
 * default (`startTime DESC`) so plain links stay uncluttered.
 */
export function buildTraceSortUrlParams(
  sort: TraceSortState,
): Dictionary<string | null> {
  if (isDefaultTraceSort(sort)) {
    return {
      [TRACE_SORT_BY_URL_PARAM]: null,
      [TRACE_SORT_ORDER_URL_PARAM]: null,
    };
  }

  return {
    [TRACE_SORT_BY_URL_PARAM]: TRACE_SORT_FIELD_URL_VALUES[sort.field],
    [TRACE_SORT_ORDER_URL_PARAM]: sort.order,
  };
}

export interface TraceSortSavedViewFields {
  sortField?: unknown;
  sortOrder?: unknown;
}

/*
 * Defensive reader for TelemetrySavedViewState: views saved before sort
 * existed — and the empty `{}` applied when a saved view is cleared — fall
 * back cleanly to newest-first (`startTime DESC`).
 */
export function readTraceSortFromSavedView(
  state: TraceSortSavedViewFields | null | undefined,
): TraceSortState {
  const parsedField: TraceSortField | null = parseTraceSortField(
    state?.sortField,
  );
  const parsedOrder: SortOrder | null = parseTraceSortOrder(state?.sortOrder);

  return {
    field: parsedField ?? DEFAULT_TRACE_SORT_FIELD,
    order: parsedOrder ?? DEFAULT_TRACE_SORT_ORDER,
  };
}

export function toTraceSortSavedViewFields(sort: TraceSortState): {
  sortField: TraceSortField;
  sortOrder: SortOrder;
} {
  return {
    sortField: sort.field,
    sortOrder: sort.order,
  };
}

// ClickHouse AnalyticsModelAPI.getList `sort` payload for Span.
export function toSpanApiSort(sort: TraceSortState): Record<string, SortOrder> {
  return {
    [sort.field]: sort.order,
  };
}
