import { beforeAll, describe, expect, jest, test } from "@jest/globals";

// The left-out chips of Traces reach modules that read the browser's config.
jest.mock("Common/UI/Utils/ModelAPI/ModelAPI", () => {
  return { __esModule: true, default: { getList: jest.fn() } };
});

import EqualTo from "Common/Types/BaseDatabase/EqualTo";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import NotEqual from "Common/Types/BaseDatabase/NotEqual";
import Query from "Common/Types/BaseDatabase/Query";
import Wildcard from "Common/Types/BaseDatabase/Wildcard";
import Log from "Common/Models/AnalyticsModels/Log";
import { JSONObject } from "Common/Types/JSON";
import { queryStringToFilter } from "Common/Types/Log/LogQueryToFilter";
import ObjectID from "Common/Types/ObjectID";
import { preserveBaseAttributesInTypedFilter } from "../../FeatureSet/Dashboard/src/Components/Logs/LogsHistogramRequest";
import {
  mergeMetricsAttributeFilters,
  parseMetricsSearch,
} from "../../FeatureSet/Dashboard/src/Components/Metrics/MetricsSearchQuery";
import {
  compileTraceAttributeFilters,
  parseTraceSearch,
  readTraceExclusions,
  toSpanKind,
} from "../../FeatureSet/Dashboard/src/Components/Traces/TracesSearchCompile";
import {
  parseExceptionSearch,
  splitExceptionFieldPredicates,
} from "../../FeatureSet/Dashboard/src/Utils/ExceptionsSearchQuery";
import {
  buildExceptionInstanceScopeQuery,
  getExceptionAttributeSelections,
  mergeExceptionInstanceScopes,
} from "../../FeatureSet/Dashboard/src/Utils/ExceptionsAttributeScope";
import { readExceptionExclusions } from "../../FeatureSet/Dashboard/src/Components/Exceptions/ExceptionsFacetExclusions";

/*
 * AN ATTRIBUTE IS NAMED WHATEVER ITS SENDER NAMED IT.
 *
 * Every explorer gathers the filters of one attribute under its name, in a
 * plain object - and every object already answers to "constructor",
 * "toString" and "valueOf". Read without asking whether the name is the
 * object's own, the first filter on such an attribute came beside a second
 * one that nobody asked for and no row meets, or broke the page. These hold
 * the names to what every other name does, on each explorer.
 */

type PivotModule =
  typeof import("../../FeatureSet/Dashboard/src/Utils/LogsCrossSignalPivot");

let Pivot: PivotModule;

// Common/UI/Config reads `window` as it loads (via LogsCrossSignalPivot).
beforeAll(async () => {
  (globalThis as Record<string, unknown>)["window"] = {
    location: { pathname: "/", search: "", hash: "" },
    history: {
      state: null,
      replaceState: (): void => {
        // no-op; these tests never navigate.
      },
    },
  };

  for (const storageName of ["sessionStorage", "localStorage"]) {
    Object.defineProperty(globalThis, storageName, {
      value: {
        getItem: (): null => {
          return null;
        },
        setItem: (): void => {
          // no-op
        },
        removeItem: (): void => {
          // no-op
        },
      },
      configurable: true,
      writable: true,
    });
  }

  Pivot = await import(
    "../../FeatureSet/Dashboard/src/Utils/LogsCrossSignalPivot"
  );
});

// Names every object has a member of, one that sets its prototype, a plain one.
const NAMES: Array<string> = [
  "constructor",
  "toString",
  "hasOwnProperty",
  "__proto__",
  "http.route",
];

// The filters of a map, read as they are sent: "__proto__" is a name too.
function filtersOf(map: unknown): Array<[string, unknown]> {
  return Object.entries(map as Record<string, unknown>);
}

describe.each(NAMES)("an attribute named %s", (name: string) => {
  const RANGE: Array<unknown> = [
    new EqualTo("Checkout"),
    new Wildcard(["Check*"]),
  ];

  test("Logs: typed, as a chip, and left out by one", () => {
    expect(
      filtersOf(queryStringToFilter(`@${name}:Checkout`).attributes),
    ).toEqual([[name, "Checkout"]]);

    const query: Query<Log> = Pivot.applyLogsFacetFiltersToQuery(
      {} as Query<Log>,
      new Map([[`attributes.${name}`, new Set(["Checkout"])]]),
    );
    expect(filtersOf(query.attributes)).toEqual([[name, "Checkout"]]);

    const leftOut: Query<Log> = Pivot.applyLogsFacetFiltersToQuery(
      {} as Query<Log>,
      new Map([[`!attributes.${name}`, new Set(["Checkout"])]]),
    );
    expect(filtersOf(leftOut.attributes)).toEqual([
      [name, new NotEqual("Checkout")],
    ]);
  });

  test("Logs: a chip beside what is typed for it", () => {
    const query: Query<Log> = Pivot.applyLogsFacetFiltersToQuery(
      queryStringToFilter(`@${name}:Checkout`) as unknown as Query<Log>,
      new Map([[`attributes.${name}`, new Set(["Check*"])]]),
    );

    expect(filtersOf(query.attributes)).toEqual([[name, RANGE]]);
  });

  test("Logs: on a page that is about it, alone and beside what is typed for it", () => {
    const pinned: Record<string, string> = JSON.parse(
      `{ "${name}": "Checkout" }`,
    );
    const underPage: (typed: string) => Array<[string, unknown]> = (
      typed: string,
    ): Array<[string, unknown]> => {
      return filtersOf(
        preserveBaseAttributesInTypedFilter(
          queryStringToFilter(typed) as unknown as Query<Log>,
          pinned,
        ).attributes,
      );
    };

    expect(underPage("timeout")).toEqual([[name, "Checkout"]]);
    expect(underPage(`@${name}:Check*`)).toEqual([[name, RANGE]]);
  });

  test("Metrics: typed, as chips, and both", () => {
    const typed: ReturnType<typeof parseMetricsSearch> = parseMetricsSearch(
      `@${name}:Checkout`,
    );
    expect(filtersOf(typed.attributes)).toEqual([[name, "Checkout"]]);

    expect(
      filtersOf(
        mergeMetricsAttributeFilters({
          parsed: {},
          chips: [{ facetKey: `attributes.${name}`, value: "Checkout" }],
        }),
      ),
    ).toEqual([[name, "Checkout"]]);

    expect(
      filtersOf(
        mergeMetricsAttributeFilters({
          parsed: typed.attributes,
          chips: [{ facetKey: `attributes.${name}`, value: "Check*" }],
        }),
      ),
    ).toEqual([[name, RANGE]]);
  });

  test("Traces: typed with and without the @, and left out by a chip", () => {
    const typed: ReturnType<typeof parseTraceSearch> = parseTraceSearch(
      `@${name}:Checkout`,
    );
    const compiled: ReturnType<typeof compileTraceAttributeFilters> =
      compileTraceAttributeFilters({
        scope: {},
        chipValues: {},
        parsed: typed.attributeFilters,
        legacyContainsChips: {},
      });
    expect(filtersOf(compiled.queryAttributes)).toEqual([[name, "Checkout"]]);
    expect(filtersOf(compiled.payloadAttributes)).toEqual([[name, "Checkout"]]);

    expect(
      filtersOf(parseTraceSearch(`${name}:Checkout`).fieldFilters),
    ).toEqual([[name, ["Checkout"]]]);

    expect(
      filtersOf(
        readTraceExclusions({
          chips: [
            { facetKey: `!attributes.${name}`, value: "Checkout" },
            { facetKey: `!attributes.${name}`, value: "Billing" },
            { facetKey: `!attributes.${name}`, value: "Billing" },
          ],
          attributeFacetKeys: new Set<string>(),
        }).attributeChipValues,
      ),
    ).toEqual([[name, ["Checkout", "Billing"]]]);
  });

  test("Traces: a span kind of that name is the name, as any unknown kind", () => {
    expect(toSpanKind(name)).toBe(name);
  });

  test("Traces: the filter of a stored scope", () => {
    const listOnlyScope: JSONObject = JSON.parse(`{ "${name}": "Checkout" }`);

    expect(
      filtersOf(
        compileTraceAttributeFilters({
          scope: {},
          chipValues: {},
          parsed: [],
          legacyContainsChips: {},
          listOnlyScope,
        }).queryAttributes,
      ),
    ).toEqual([[name, "Checkout"]]);
  });

  test("Exceptions: typed, as a chip, both, and left out by one", () => {
    const typed: ReturnType<typeof parseExceptionSearch> = parseExceptionSearch(
      `@${name}:Checkout`,
    );
    expect(filtersOf(typed.attributePredicates)).toHaveLength(1);
    expect(filtersOf(typed.attributePredicates)[0]![0]).toBe(name);
    expect(splitExceptionFieldPredicates(typed.fieldPredicates)).toEqual({
      literals: {},
      operators: {},
    });

    const query: ReturnType<typeof buildExceptionInstanceScopeQuery> =
      buildExceptionInstanceScopeQuery({
        projectId: new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"),
        window: new InBetween<Date>(
          new Date("2026-09-20T08:00:00.000Z"),
          new Date("2026-09-20T09:00:00.000Z"),
        ),
        scope: mergeExceptionInstanceScopes(
          {
            attributeSelections: getExceptionAttributeSelections({
              facetGroups: { [`attributes.${name}`]: ["Checkout"] },
            }),
            attributePredicates: {},
            columnPredicates: {},
          },
          {
            attributeSelections: {},
            attributePredicates: JSON.parse(`{ "${name}": ["Billing"] }`),
            columnPredicates: {},
          },
        ),
      });
    expect(filtersOf(query.attributes)).toEqual([
      [name, [new EqualTo("Checkout"), new EqualTo("Billing")]],
    ]);

    expect(
      filtersOf(
        readExceptionExclusions({
          chips: [
            { facetKey: `!attributes.${name}`, value: "Checkout" },
            { facetKey: `!attributes.${name}`, value: "Checkout" },
          ],
        }).attributes,
      ),
    ).toEqual([[name, ["Checkout"]]]);
  });
});
