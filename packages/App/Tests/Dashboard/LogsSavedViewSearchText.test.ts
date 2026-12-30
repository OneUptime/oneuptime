import { beforeAll, describe, expect, test } from "@jest/globals";
import GreaterThan from "Common/Types/BaseDatabase/GreaterThan";
import Query from "Common/Types/BaseDatabase/Query";
import Wildcard from "Common/Types/BaseDatabase/Wildcard";
import Log from "Common/Models/AnalyticsModels/Log";
import JSONFunctions from "Common/Types/JSONFunctions";
import { JSONObject } from "Common/Types/JSON";
import { queryStringToFilter } from "Common/Types/Log/LogQueryToFilter";

/*
 * WHAT A SAVED LOG VIEW ASKS IS SAID ON THE PAGE IT IS APPLIED ON.
 *
 * A view keeps the query its list ran, not the text that was typed for it.
 * Applied, the chips and the search bar's text say what that query filters
 * by: compiled again, as the next change of a chip compiles them, they give
 * the same query. A filter that is in neither would narrow a list that says
 * nothing about it, until a click on a chip took it away.
 */

type FacetFiltersModule =
  typeof import("../../FeatureSet/Dashboard/src/Components/Logs/LogsFacetFilters");
type PivotModule =
  typeof import("../../FeatureSet/Dashboard/src/Utils/LogsCrossSignalPivot");

let FacetFilters: FacetFiltersModule;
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

  FacetFilters = await import(
    "../../FeatureSet/Dashboard/src/Components/Logs/LogsFacetFilters"
  );
  Pivot = await import(
    "../../FeatureSet/Dashboard/src/Utils/LogsCrossSignalPivot"
  );
});

const NO_PAGE: Query<Log> = {} as Query<Log>;

// A view's query as the viewer reads it back: what the column gave, revived.
function storedAndRead(query: unknown): Query<Log> {
  return JSONFunctions.deserialize(
    JSON.parse(JSON.stringify(JSONFunctions.serialize(query as JSONObject))),
  ) as unknown as Query<Log>;
}

function asSent(query: unknown): unknown {
  return JSON.parse(JSON.stringify(query));
}

describe("a saved view's filters are chips and text of the search bar", () => {
  // What was typed before the view was saved, its chips, and its text.
  const VIEWS: Array<[string, Array<[string, Array<string>]>, string]> = [
    // What a chip says is a chip, and the bar stays empty.
    ["timeout", [["body", ["timeout"]]], ""],
    ["-message:~healthcheck", [["!body", ["healthcheck"]]], ""],
    ["severity:error", [["severityText", ["Error"]]], ""],
    ["severity:(error OR warn)", [["severityText", ["Error", "Warning"]]], ""],
    ["-severity:debug", [["!severityText", ["Debug"]]], ""],
    ["trace:4bf92f35", [["traceId", ["4bf92f35"]]], ""],
    [
      "@http.status_code:>=500",
      [["attributes.http.status_code", [">=500"]]],
      "",
    ],
    // What an attribute's filter leaves out is a chip that leaves it out.
    ["-@http.route:/health", [["!attributes.http.route", ["/health"]]], ""],
    [
      "-@http.route:(/health OR /ready)",
      [["!attributes.http.route", ["/health", "/ready"]]],
      "",
    ],
    [
      "-@http.route:/internal/*",
      [["!attributes.http.route", ["/internal/*"]]],
      "",
    ],
    ["-@http.route:~debug", [["!attributes.http.route", ["~debug"]]], ""],
    ["-@http.route:*", [["!attributes.http.route", ["*"]]], ""],
    [
      "@http.route:/api/* -@http.route:/api/health -@http.route:*.js",
      [
        ["attributes.http.route", ["/api/*"]],
        ["!attributes.http.route", ["/api/health", "*.js"]],
      ],
      "",
    ],
    // What no chip says is the bar's text.
    ["severity:err*", [], "severity:err*"],
    ["-severity:x*", [], "-severity:x*"],
    ["trace:4bf*", [], "trace:4bf*"],
    ["-trace:4bf*", [], "-trace:4bf*"],
    ["trace:4bf* trace:*736", [], "trace:4bf* trace:*736"],
    ["span:*", [], "span:*"],
    ["-span:*", [], "-span:*"],
    ["service:0195*", [], "service:0195*"],
    // A level that contains a text is not that level.
    ["severity:~err", [], "severity:~Error"],
    // A message that is exactly a text does not only contain it.
    ["message:timeout", [], "message:timeout"],
    ["-message:timeout", [], "message:!timeout"],
    ["message:(timeout OR reset)", [], "message:(timeout OR reset)"],
    // Two texts are two conditions on the message, and a chip holds one.
    [
      "timeout severity:error checkout",
      [["severityText", ["Error"]]],
      "message:~timeout message:~checkout",
    ],
    [
      '"out of memory" severity:fatal "pod evicted"',
      [["severityText", ["Fatal"]]],
      'message:~"out of memory" message:~"pod evicted"',
    ],
    [
      "timeout severity:err* @http.route:/pay",
      [
        ["body", ["timeout"]],
        ["attributes.http.route", ["/pay"]],
      ],
      "severity:err*",
    ],
  ];

  test.each(VIEWS)(
    "%s",
    (
      typed: string,
      chips: Array<[string, Array<string>]>,
      searchText: string,
    ) => {
      const stored: Query<Log> = storedAndRead(queryStringToFilter(typed));

      const facetFilters: Map<
        string,
        Set<string>
      > = FacetFilters.buildLogsFacetFiltersFromQuery(stored, NO_PAGE);
      const text: string = FacetFilters.buildLogsSearchTextFromQuery(
        stored,
        NO_PAGE,
      );

      expect(
        Array.from(facetFilters.entries()).map(
          ([key, values]: [string, Set<string>]): [string, Array<string>] => {
            return [key, Array.from(values)];
          },
        ),
      ).toEqual(chips);
      expect(text).toBe(searchText);

      expect(
        asSent(
          Pivot.applyLogsFacetFiltersToQuery(
            queryStringToFilter(text) as unknown as Query<Log>,
            facetFilters,
          ),
        ),
      ).toEqual(asSent(stored));
    },
  );

  test("a column the page pins is the page's: neither chip nor text", () => {
    const page: Query<Log> = {
      primaryEntityId: "0195d6c1-0000-7000-8000-0000000000e1",
    } as unknown as Query<Log>;

    expect(
      FacetFilters.buildLogsSearchTextFromQuery(
        {
          ...page,
          severityText: new Wildcard(["err*"]),
        } as unknown as Query<Log>,
        page,
      ),
    ).toBe("severity:err*");
  });

  test.each([
    ["a comparison the bar cannot spell", { traceId: new GreaterThan('a"b') }],
    ["a plain list of values", { severityText: ["Error", "Warning"] }],
    ["a column the bar has no name for", { sessionId: new Wildcard(["a*"]) }],
    ["no filter at all", {}],
  ])(
    "%s gives no text that means something else",
    (_label: string, query: Record<string, unknown>) => {
      expect(
        FacetFilters.buildLogsSearchTextFromQuery(
          query as unknown as Query<Log>,
          NO_PAGE,
        ),
      ).toBe("");
    },
  );
});
