import { describe, expect, test } from "@jest/globals";
import { JSONObject } from "Common/Types/JSON";
import { DashboardVariableType } from "Common/Types/Dashboard/DashboardVariable";
import {
  RESOURCE_FACET_CATALOG,
  ResourceFacetDefinition,
} from "Common/Types/Telemetry/ResourceFacetCatalog";
import {
  DashboardWidgetSortChoice,
  DashboardWidgetSortDirection,
} from "Common/Types/Dashboard/DashboardWidgetSort";
import {
  TraceTableArguments,
  buildTraceTableRequest,
  dimensionLabel,
  displayGroupValue,
  isTraceTableGroupSortable,
} from "../../FeatureSet/Dashboard/src/Components/Dashboard/Components/TraceTableData";
import { formatTraceSeriesLabel } from "../../FeatureSet/Dashboard/src/Components/Dashboard/Components/TraceChartData";

/*
 * Validates the data path a trace-table widget walks: stored arguments ->
 * POST /telemetry/traces/analytics body (chartType="table"), plus the small
 * label helpers the table header/cells use. The backend's consumption of
 * these fields is covered by TraceAggregationService.test.ts; the shared
 * filter/format helpers are covered by TraceChartData.test.ts.
 */

const START: Date = new Date("2026-06-01T00:00:00.000Z");
// 60 minutes later -> bucket size 1 (the smallest tier).
const END_1H: Date = new Date("2026-06-01T01:00:00.000Z");

type BuildArgs = (overrides?: Partial<TraceTableArguments>) => JSONObject;

const buildRequest: BuildArgs = (
  overrides: Partial<TraceTableArguments> = {},
): JSONObject => {
  return buildTraceTableRequest({
    arguments: { groupByAttribute: "name", topLimit: 10, ...overrides },
    startTime: START,
    endTime: END_1H,
  });
};

describe("TraceTableData.buildTraceTableRequest", () => {
  test("defaults: table chartType, limit 10, rootOnly true, no metric", () => {
    const request: JSONObject = buildRequest();

    expect(request["chartType"]).toBe("table");
    expect(request["limit"]).toBe(10);
    expect(request["rootOnly"]).toBe(true);
    expect(request["startTime"]).toBe("2026-06-01T00:00:00.000Z");
    expect(request["endTime"]).toBe("2026-06-01T01:00:00.000Z");
    // The table returns a fixed stat set, so no metric is sent.
    expect(request["metric"]).toBeUndefined();
    // Optional filters must be absent, not empty objects/arrays.
    expect(request["attributes"]).toBeUndefined();
    expect(request["spanNameSearches"]).toBeUndefined();
  });

  test("group-by dimension becomes request.groupBy", () => {
    expect(buildRequest({ groupByAttribute: "url.host" })["groupBy"]).toEqual([
      "url.host",
    ]);
  });

  test("special dimensions pass the column name through", () => {
    for (const dimension of ["name", "statusCode", "kind"]) {
      expect(buildRequest({ groupByAttribute: dimension })["groupBy"]).toEqual([
        dimension,
      ]);
    }
  });

  test("blank group-by is omitted (caller guards before querying)", () => {
    expect(
      buildRequest({ groupByAttribute: "   " })["groupBy"],
    ).toBeUndefined();
  });

  test("max rows sets request.limit; missing/zero fall back to 10", () => {
    expect(buildRequest({ topLimit: 3 })["limit"]).toBe(3);
    expect(buildRequest({ topLimit: 0 })["limit"]).toBe(10);
    expect(
      buildTraceTableRequest({
        arguments: { groupByAttribute: "name" },
        startTime: START,
        endTime: END_1H,
      })["limit"],
    ).toBe(10);
  });

  test("string max rows is coerced to a number", () => {
    expect(buildRequest({ topLimit: "5" as unknown as number })["limit"]).toBe(
      5,
    );
  });

  test("include child spans flips rootOnly off", () => {
    expect(buildRequest({ includeChildSpans: true })["rootOnly"]).toBe(false);
    expect(buildRequest({ includeChildSpans: false })["rootOnly"]).toBe(true);
  });

  test("span name contains becomes request.spanNameSearches", () => {
    expect(
      buildRequest({ spanNameContains: "/Shipment/ShipShipment" })[
        "spanNameSearches"
      ],
    ).toEqual(["/Shipment/ShipShipment"]);
    expect(
      buildRequest({ spanNameContains: "   " })["spanNameSearches"],
    ).toBeUndefined();
  });

  test("structured and legacy attribute filters become request.attributes", () => {
    expect(
      buildRequest({ attributeFilters: { "url.host": "x" } })["attributes"],
    ).toEqual({ "url.host": "x" });
    expect(
      buildRequest({ attributeFilters: "url.host=x; http.method=POST" })[
        "attributes"
      ],
    ).toEqual({ "url.host": "x", "http.method": "POST" });
  });

  /*
   * The table has to narrow with the toolbar pickers alongside the metric
   * widgets on the same dashboard — see TraceChartData.test.ts for the full
   * interpolation matrix; this pins that the table request carries it too.
   */
  test("dashboard variable selections reach request.attributes", () => {
    const request: JSONObject = buildTraceTableRequest({
      arguments: { groupByAttribute: "name", attributeFilters: { a: "b" } },
      startTime: START,
      endTime: END_1H,
      variables: [
        {
          id: "v1",
          name: "cluster",
          type: DashboardVariableType.TelemetryAttribute,
          attributeKey: "k8s.cluster.name",
          isMultiSelect: true,
          selectedValues: ["prod-eu", "prod-us"],
        },
      ],
    });

    expect(request["attributes"]).toEqual({
      a: "b",
      "k8s.cluster.name": ["prod-eu", "prod-us"],
    });
  });

  test("all options together compose into one coherent table request", () => {
    const request: JSONObject = buildRequest({
      attributeFilters: { "url.host": "x" },
      groupByAttribute: "url.host",
      topLimit: 5,
      includeChildSpans: true,
      spanNameContains: "Ship",
    });
    expect(request["chartType"]).toBe("table");
    expect(request["attributes"]).toEqual({ "url.host": "x" });
    expect(request["groupBy"]).toEqual(["url.host"]);
    expect(request["limit"]).toBe(5);
    expect(request["rootOnly"]).toBe(false);
    expect(request["spanNameSearches"]).toEqual(["Ship"]);
  });
});

describe("TraceTableData.dimensionLabel", () => {
  test("built-in dimensions get friendly labels", () => {
    expect(dimensionLabel("name")).toBe("Span Name");
    expect(dimensionLabel("statusCode")).toBe("Status Code");
    expect(dimensionLabel("kind")).toBe("Span Kind");
    expect(dimensionLabel("primaryEntityId")).toBe("Service");
  });

  test("arbitrary attribute keys are shown verbatim", () => {
    expect(dimensionLabel("url.host")).toBe("url.host");
  });

  test("resource dimensions get their resource type's name", () => {
    expect(dimensionLabel("hostId")).toBe("Host");
    expect(dimensionLabel("dockerHostId")).toBe("Docker Host");
    expect(dimensionLabel("podmanHostId")).toBe("Podman Host");
    expect(dimensionLabel("kubernetesClusterId")).toBe("Kubernetes Cluster");
    expect(dimensionLabel("proxmoxClusterId")).toBe("Proxmox Cluster");
    expect(dimensionLabel("cephClusterId")).toBe("Ceph Cluster");
    expect(dimensionLabel("serverlessFunctionId")).toBe("Serverless Function");
    expect(dimensionLabel("cloudResourceId")).toBe("Cloud Resource");
    // Kept as the shorter header dashboards already show.
    expect(dimensionLabel("rumApplicationId")).toBe("Application");
  });

  test("REGRESSION: vCenter, Docker Swarm and IoT fleet dimensions are no longer raw keys", () => {
    expect(dimensionLabel("vmwareVCenterId")).toBe("vCenter");
    expect(dimensionLabel("dockerSwarmClusterId")).toBe("Docker Swarm Cluster");
    expect(dimensionLabel("iotFleetId")).toBe("IoT Fleet");
  });

  test("a Database dimension reads Database", () => {
    expect(dimensionLabel("databaseServerId")).toBe("Database");
  });

  test("every catalog resource type has a header that is not its raw key", () => {
    for (const definition of RESOURCE_FACET_CATALOG) {
      const label: string = dimensionLabel(definition.facetKey);

      expect(label).not.toBe(definition.facetKey);
      if (definition.facetKey !== "rumApplicationId") {
        expect(label).toBe(definition.label);
      }
    }
  });

  test("the resource labels do not shadow the built-in dimensions", () => {
    const resourceKeys: Array<string> = RESOURCE_FACET_CATALOG.map(
      (definition: ResourceFacetDefinition): string => {
        return definition.facetKey;
      },
    );
    for (const builtIn of ["name", "statusCode", "kind", "primaryEntityId"]) {
      expect(resourceKeys).not.toContain(builtIn);
    }
  });
});

describe("TraceTableData.displayGroupValue", () => {
  test("empty value renders as (empty)", () => {
    expect(displayGroupValue("name", "")).toBe("(empty)");
  });

  test("status code enum is mapped to a readable name", () => {
    expect(displayGroupValue("statusCode", "2")).toBe("Error");
    expect(displayGroupValue("statusCode", "1")).toBe("Ok");
    // Unknown codes fall back to the raw value.
    expect(displayGroupValue("statusCode", "9")).toBe("9");
  });

  test("span kind enum is mapped to a readable name", () => {
    expect(displayGroupValue("kind", "2")).toBe("Server");
    expect(displayGroupValue("kind", "3")).toBe("Client");
  });

  test("other dimensions are shown verbatim", () => {
    expect(displayGroupValue("name", "/checkout")).toBe("/checkout");
    expect(displayGroupValue("url.host", "api.example.com")).toBe(
      "api.example.com",
    );
  });
});

/*
 * Unset is OpenTelemetry's default for a span that finished without an
 * error, so a table split by status says so, like the chart widget's legend
 * and the Traces explorer (#4118).
 */
describe("TraceTableData.displayGroupValue for a status split", () => {
  test("REGRESSION: Unset reads as no error, not a bare Unset (#4118)", () => {
    expect(displayGroupValue("statusCode", "0")).toBe("Unset (no error)");
  });

  test("Ok and Error keep their names", () => {
    expect(displayGroupValue("statusCode", "1")).toBe("Ok");
    expect(displayGroupValue("statusCode", "2")).toBe("Error");
  });

  test("an unknown code is shown verbatim and an empty one as (empty)", () => {
    expect(displayGroupValue("statusCode", "9")).toBe("9");
    expect(displayGroupValue("statusCode", "")).toBe("(empty)");
  });

  test("only the statusCode dimension gets status names", () => {
    expect(displayGroupValue("kind", "0")).toBe("Unspecified");
    expect(displayGroupValue("kind", "1")).toBe("Internal");
    expect(displayGroupValue("url.host", "0")).toBe("0");
  });

  test("the table names each status the way the chart widget's legend does", () => {
    for (const code of ["0", "1", "2"]) {
      expect(displayGroupValue("statusCode", code)).toBe(
        formatTraceSeriesLabel(code, "statusCode"),
      );
    }
  });
});

/*
 * The table's order (issue #5082): the server ranks the groups by the
 * column a viewer or an editor picked, before its top limit, so the request
 * carries it as `tableSort` - except the group column of a resource
 * dimension, whose ids the server names only after ranking.
 */
describe("TraceTableData: the table's order", () => {
  const ASC: DashboardWidgetSortDirection =
    DashboardWidgetSortDirection.Ascending;
  const DESC: DashboardWidgetSortDirection =
    DashboardWidgetSortDirection.Descending;

  const requestWithSort: (
    sort: DashboardWidgetSortChoice | null,
    groupByAttribute?: string,
  ) => JSONObject = (
    sort: DashboardWidgetSortChoice | null,
    groupByAttribute: string = "name",
  ): JSONObject => {
    return buildTraceTableRequest({
      arguments: { groupByAttribute, topLimit: 10 },
      startTime: START,
      endTime: END_1H,
      sort,
    });
  };

  test("without an order the request leaves it to the server: the busiest groups first", () => {
    expect(requestWithSort(null)["tableSort"]).toBeUndefined();
    expect(buildRequest()["tableSort"]).toBeUndefined();
  });

  test("a metric column goes as the column and its direction", () => {
    expect(
      requestWithSort({ column: "errorCount", direction: DESC })["tableSort"],
    ).toEqual({ column: "errorCount", direction: "desc" });
    expect(
      requestWithSort({ column: "p99", direction: ASC })["tableSort"],
    ).toEqual({ column: "p99", direction: "asc" });
  });

  test("the group column sorts by an attribute or a span field", () => {
    expect(
      requestWithSort({ column: "group", direction: ASC }, "url.host")[
        "tableSort"
      ],
    ).toEqual({ column: "group", direction: "asc" });
    expect(
      requestWithSort({ column: "group", direction: DESC }, "name")[
        "tableSort"
      ],
    ).toEqual({ column: "group", direction: "desc" });
  });

  test("a resource dimension's group column is never sent", () => {
    for (const facet of RESOURCE_FACET_CATALOG) {
      expect(isTraceTableGroupSortable(facet.facetKey)).toBe(false);
      expect(
        requestWithSort({ column: "group", direction: ASC }, facet.facetKey)[
          "tableSort"
        ],
      ).toBeUndefined();
      // Its metric columns still sort.
      expect(
        requestWithSort({ column: "count", direction: ASC }, facet.facetKey)[
          "tableSort"
        ],
      ).toEqual({ column: "count", direction: "asc" });
    }
  });

  // The widget names the services; the server knows them by ID only (#18126).
  test("a service's group column is never sent", () => {
    for (const key of ["primaryEntityId", "serviceId", " primaryEntityId "]) {
      expect(isTraceTableGroupSortable(key)).toBe(false);
      expect(
        requestWithSort({ column: "group", direction: ASC }, key)["tableSort"],
      ).toBeUndefined();
    }
  });

  test("a table with no dimension has no group column to sort", () => {
    expect(isTraceTableGroupSortable(undefined)).toBe(false);
    expect(isTraceTableGroupSortable("   ")).toBe(false);
    expect(isTraceTableGroupSortable("name")).toBe(true);
    expect(isTraceTableGroupSortable(" url.host ")).toBe(true);
  });
});
