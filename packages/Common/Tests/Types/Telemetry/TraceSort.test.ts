import { describe, expect, test } from "@jest/globals";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  DEFAULT_TRACE_SORT,
  DEFAULT_TRACE_SORT_FIELD,
  DEFAULT_TRACE_SORT_ORDER,
  TRACE_SORT_BY_URL_PARAM,
  TRACE_SORT_ORDER_URL_PARAM,
  TraceSortField,
  TraceSortState,
  buildTraceSortUrlParams,
  getNextTraceSort,
  isDefaultTraceSort,
  parseTraceSortField,
  parseTraceSortOrder,
  readTraceSortFromSavedView,
  readTraceSortFromUrl,
  toSpanApiSort,
  toTraceSortSavedViewFields,
} from "../../../Types/Telemetry/TraceSort";

describe("TraceSort", () => {
  describe("parseTraceSortField", () => {
    test("recognizes startTime and its friendly aliases case-insensitively", () => {
      expect(parseTraceSortField("startTime")).toBe(TraceSortField.StartTime);
      expect(parseTraceSortField("STARTTIME")).toBe(TraceSortField.StartTime);
      expect(parseTraceSortField(" time ")).toBe(TraceSortField.StartTime);
      expect(parseTraceSortField("date")).toBe(TraceSortField.StartTime);
    });

    test("recognizes durationUnixNano and duration case-insensitively", () => {
      expect(parseTraceSortField("durationUnixNano")).toBe(
        TraceSortField.Duration,
      );
      expect(parseTraceSortField("duration")).toBe(TraceSortField.Duration);
      expect(parseTraceSortField(" DURATION ")).toBe(TraceSortField.Duration);
    });

    test("returns null for unknown, empty, or non-string inputs", () => {
      expect(parseTraceSortField("")).toBeNull();
      expect(parseTraceSortField("service")).toBeNull();
      expect(parseTraceSortField(null)).toBeNull();
      expect(parseTraceSortField(undefined)).toBeNull();
      expect(parseTraceSortField(42)).toBeNull();
    });
  });

  describe("parseTraceSortOrder", () => {
    test("parses ASC and DESC case-insensitively", () => {
      expect(parseTraceSortOrder("ASC")).toBe(SortOrder.Ascending);
      expect(parseTraceSortOrder("asc")).toBe(SortOrder.Ascending);
      expect(parseTraceSortOrder(" DESC ")).toBe(SortOrder.Descending);
      expect(parseTraceSortOrder("desc")).toBe(SortOrder.Descending);
    });

    test("returns null for invalid or non-string values", () => {
      expect(parseTraceSortOrder("ascending")).toBeNull();
      expect(parseTraceSortOrder("")).toBeNull();
      expect(parseTraceSortOrder(null)).toBeNull();
      expect(parseTraceSortOrder(undefined)).toBeNull();
      expect(parseTraceSortOrder(-1)).toBeNull();
    });
  });

  describe("getNextTraceSort", () => {
    test("clicking Duration from default Time DESC switches to Duration DESC (slowest first)", () => {
      const next: TraceSortState = getNextTraceSort(
        DEFAULT_TRACE_SORT,
        TraceSortField.Duration,
      );
      expect(next).toEqual({
        field: TraceSortField.Duration,
        order: SortOrder.Descending,
      });
    });

    test("clicking the active Duration column flips DESC -> ASC -> DESC", () => {
      const asc: TraceSortState = getNextTraceSort(
        { field: TraceSortField.Duration, order: SortOrder.Descending },
        TraceSortField.Duration,
      );
      expect(asc).toEqual({
        field: TraceSortField.Duration,
        order: SortOrder.Ascending,
      });

      const desc: TraceSortState = getNextTraceSort(
        asc,
        TraceSortField.Duration,
      );
      expect(desc).toEqual({
        field: TraceSortField.Duration,
        order: SortOrder.Descending,
      });
    });

    test("clicking the active Time column flips DESC -> ASC -> DESC", () => {
      const oldestFirst: TraceSortState = getNextTraceSort(
        DEFAULT_TRACE_SORT,
        TraceSortField.StartTime,
      );
      expect(oldestFirst).toEqual({
        field: TraceSortField.StartTime,
        order: SortOrder.Ascending,
      });

      const newestFirst: TraceSortState = getNextTraceSort(
        oldestFirst,
        TraceSortField.StartTime,
      );
      expect(newestFirst).toEqual({
        field: TraceSortField.StartTime,
        order: SortOrder.Descending,
      });
    });

    test("clicking Time while sorted by Duration ASC switches to Time DESC (newest first)", () => {
      const next: TraceSortState = getNextTraceSort(
        { field: TraceSortField.Duration, order: SortOrder.Ascending },
        TraceSortField.StartTime,
      );
      expect(next).toEqual({
        field: TraceSortField.StartTime,
        order: SortOrder.Descending,
      });
    });
  });

  describe("URL serialization and parsing", () => {
    test("omits both sort params for the default newest-first sort", () => {
      expect(buildTraceSortUrlParams(DEFAULT_TRACE_SORT)).toEqual({
        [TRACE_SORT_BY_URL_PARAM]: null,
        [TRACE_SORT_ORDER_URL_PARAM]: null,
      });
      expect(isDefaultTraceSort(DEFAULT_TRACE_SORT)).toBe(true);
    });

    test("writes readable params for Duration DESC, Duration ASC, and Time ASC and round-trips", () => {
      const cases: Array<{
        state: TraceSortState;
        expectedBy: string;
        expectedOrder: string;
      }> = [
        {
          state: {
            field: TraceSortField.Duration,
            order: SortOrder.Descending,
          },
          expectedBy: "duration",
          expectedOrder: "DESC",
        },
        {
          state: {
            field: TraceSortField.Duration,
            order: SortOrder.Ascending,
          },
          expectedBy: "duration",
          expectedOrder: "ASC",
        },
        {
          state: {
            field: TraceSortField.StartTime,
            order: SortOrder.Ascending,
          },
          expectedBy: "startTime",
          expectedOrder: "ASC",
        },
      ];

      for (const testCase of cases) {
        expect(isDefaultTraceSort(testCase.state)).toBe(false);
        const written: Record<string, string | null> = buildTraceSortUrlParams(
          testCase.state,
        );
        expect(written[TRACE_SORT_BY_URL_PARAM]).toBe(testCase.expectedBy);
        expect(written[TRACE_SORT_ORDER_URL_PARAM]).toBe(
          testCase.expectedOrder,
        );

        const parsed: TraceSortState = readTraceSortFromUrl(
          (name: string): string | null => {
            return written[name] ?? null;
          },
        );
        expect(parsed).toEqual(testCase.state);
      }
    });

    test("falls back cleanly to default for missing or malformed URL params", () => {
      expect(
        readTraceSortFromUrl((): null => {
          return null;
        }),
      ).toEqual(DEFAULT_TRACE_SORT);

      const bogus: URLSearchParams = new URLSearchParams(
        "sortBy=unknown&sortOrder=sideways",
      );
      expect(
        readTraceSortFromUrl((name: string): string | null => {
          return bogus.get(name);
        }),
      ).toEqual(DEFAULT_TRACE_SORT);

      const fieldOnly: URLSearchParams = new URLSearchParams("sortBy=duration");
      expect(
        readTraceSortFromUrl((name: string): string | null => {
          return fieldOnly.get(name);
        }),
      ).toEqual({
        field: TraceSortField.Duration,
        order: DEFAULT_TRACE_SORT_ORDER,
      });
    });
  });

  describe("saved-view serialization and parsing", () => {
    test("round-trips sortField and sortOrder through saved view fields", () => {
      const sort: TraceSortState = {
        field: TraceSortField.Duration,
        order: SortOrder.Descending,
      };
      const fields: { sortField: TraceSortField; sortOrder: SortOrder } =
        toTraceSortSavedViewFields(sort);
      expect(fields).toEqual({
        sortField: TraceSortField.Duration,
        sortOrder: SortOrder.Descending,
      });
      expect(readTraceSortFromSavedView(fields)).toEqual(sort);
    });

    test("defaults cleanly on empty, missing, or corrupt saved views", () => {
      expect(readTraceSortFromSavedView(undefined)).toEqual(DEFAULT_TRACE_SORT);
      expect(readTraceSortFromSavedView(null)).toEqual(DEFAULT_TRACE_SORT);
      expect(readTraceSortFromSavedView({})).toEqual({
        field: DEFAULT_TRACE_SORT_FIELD,
        order: DEFAULT_TRACE_SORT_ORDER,
      });
      expect(
        readTraceSortFromSavedView({ sortField: "nope", sortOrder: 123 }),
      ).toEqual(DEFAULT_TRACE_SORT);
    });
  });

  describe("toSpanApiSort", () => {
    test("maps TraceSortState directly to Span AnalyticsModelAPI sort payload", () => {
      expect(
        toSpanApiSort({
          field: TraceSortField.Duration,
          order: SortOrder.Descending,
        }),
      ).toEqual({ durationUnixNano: SortOrder.Descending });

      expect(
        toSpanApiSort({
          field: TraceSortField.StartTime,
          order: SortOrder.Ascending,
        }),
      ).toEqual({ startTime: SortOrder.Ascending });
    });
  });
});
