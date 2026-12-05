import ResourceFacetsRead, {
  ResourceFacetCount,
  ResourceFacetsReadPlan,
} from "../../../../Server/Utils/Telemetry/ResourceFacetsRead";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import BadDataException from "../../../../Types/Exception/BadDataException";
import ObjectID from "../../../../Types/ObjectID";
import ServiceType from "../../../../Types/Telemetry/ServiceType";
import {
  RESOURCE_FACET_CATALOG,
  RESOURCE_FACET_CATALOG_KEYS,
  ResourceFacetDefinition,
} from "../../../../Types/Telemetry/ResourceFacetCatalog";
import { describe, expect, test } from "@jest/globals";

/*
 * ONE READ FOR SEVERAL RESOURCE FACETS (#12274, #12698): the plan that
 * numbers each facet's owner type, the read built from it, and its rows
 * split back into facets. The Logs and Exceptions services build their
 * shared reads with it (LogResourceFacetCounts, ExceptionResourceFacetCounts);
 * whether a real ClickHouse answers each facet as its own read does is
 * their ClickhouseIntegration suites.
 */

function keyOf(type: ServiceType): string {
  const definition: ResourceFacetDefinition | undefined =
    RESOURCE_FACET_CATALOG.find((each: ResourceFacetDefinition): boolean => {
      return each.serviceType === type;
    });

  if (!definition) {
    throw new Error(`No catalog key for ${type}`);
  }

  return definition.facetKey;
}

const HOSTS: string = keyOf(ServiceType.Host);
const CLUSTERS: string = keyOf(ServiceType.KubernetesCluster);
const RUM_APPS: string = keyOf(ServiceType.RealUserMonitor);

function planOf(facetKeys: Array<string>): ResourceFacetsReadPlan {
  return ResourceFacetsRead.plan({ facetKeys, explorer: "Logs" });
}

function statementOf(
  plan: ResourceFacetsReadPlan,
  overrides: {
    limit?: number;
    appendFilters?: (statement: Statement) => void;
    settings?: string;
  } = {},
): Statement {
  return ResourceFacetsRead.buildStatement({
    plan,
    table: "LogItemV3",
    projectId: new ObjectID("0192f1a0-0000-7000-8000-000000012698"),
    startTime: new Date("2026-12-03T06:00:00.000Z"),
    endTime: new Date("2026-12-04T06:00:00.000Z"),
    limit: overrides.limit ?? 500,
    appendFilters:
      overrides.appendFilters ||
      ((statement: Statement): void => {
        statement.append(" AND retentionDate >= now()");
      }),
    settings: overrides.settings ?? " SETTINGS max_threads = 4",
  });
}

describe("ResourceFacetsRead.plan", () => {
  test("Services is number 0; the types are numbered from 1, in the order asked", () => {
    const plan: ResourceFacetsReadPlan = planOf([
      CLUSTERS,
      "primaryEntityId",
      HOSTS,
    ]);

    expect(Array.from(plan.codes.entries())).toEqual([
      [CLUSTERS, 1],
      ["primaryEntityId", 0],
      [HOSTS, 2],
    ]);
    expect(plan.services).toBe(true);
    expect(plan.types).toEqual([
      ServiceType.KubernetesCluster,
      ServiceType.Host,
    ]);
  });

  test("serviceId, the Services facet's old name, shares Services' number", () => {
    const plan: ResourceFacetsReadPlan = planOf([
      "serviceId",
      "primaryEntityId",
    ]);

    expect(Array.from(plan.codes.entries())).toEqual([
      ["serviceId", 0],
      ["primaryEntityId", 0],
    ]);
    expect(plan.types).toEqual([]);
  });

  test("a key asked for twice has one entry and one number", () => {
    const plan: ResourceFacetsReadPlan = planOf([HOSTS, HOSTS, CLUSTERS]);

    expect(Array.from(plan.codes.entries())).toEqual([
      [HOSTS, 1],
      [CLUSTERS, 2],
    ]);
    expect(plan.services).toBe(false);
  });

  test("every catalog type has a number of its own, all below transform's answer for none", () => {
    const plan: ResourceFacetsReadPlan = planOf([
      "primaryEntityId",
      ...RESOURCE_FACET_CATALOG_KEYS,
    ]);
    const numbers: Array<number> = Array.from(plan.codes.values());

    expect(new Set(numbers).size).toBe(RESOURCE_FACET_CATALOG_KEYS.length + 1);
    expect(Math.max(...numbers)).toBeLessThan(255);
  });

  test("no key: an empty plan", () => {
    const plan: ResourceFacetsReadPlan = planOf([]);

    expect(plan.codes.size).toBe(0);
    expect(plan.services).toBe(false);
    expect(plan.types).toEqual([]);
  });

  test("a key that is no resource facet is refused, naming the explorer", () => {
    expect(() => {
      ResourceFacetsRead.plan({
        facetKeys: [HOSTS, "exceptionType"],
        explorer: "Exceptions",
      });
    }).toThrow(
      new BadDataException(
        "The Exceptions explorer has no resource facet named exceptionType. Ask for Services or one of the resource types it lists.",
      ),
    );
  });
});

describe("ResourceFacetsRead.buildStatement", () => {
  test("numbers a Service's two types 0, and each type as the plan does", () => {
    const statement: Statement = statementOf(
      planOf([HOSTS, "primaryEntityId", RUM_APPS]),
    );

    expect(statement.query).toMatch(
      /^SELECT transform\(assumeNotNull\(primaryEntityType\), \{p0:Array\(String\)\}, \[0, 0, 1, 2\], 255\) AS ownerCode, toString\(primaryEntityId\) AS val, count\(\) AS cnt FROM \{p1:Identifier\} WHERE projectId = \{p2:String\} AND time >= \{p3:DateTime\} AND time <= \{p4:DateTime\} AND \(assumeNotNull\(primaryEntityType\) IN \('', \{p5:String\}, \{p6:String\}, \{p7:String\}\) AND isNotNull\(primaryEntityType\)\)/,
    );
    expect(statement.query_params["p0"]).toEqual([
      "",
      "OpenTelemetry",
      "Host",
      "RealUserMonitor",
    ]);
    expect(statement.query_params["p1"]).toBe("LogItemV3");
    expect(statement.query_params["p2"]).toBe(
      "0192f1a0-0000-7000-8000-000000012698",
    );
    expect(statement.query_params["p3"]).toBe("2026-12-03 06:00:00");
    expect(statement.query_params["p4"]).toBe("2026-12-04 06:00:00");
    expect([
      statement.query_params["p5"],
      statement.query_params["p6"],
      statement.query_params["p7"],
    ]).toEqual(["OpenTelemetry", "Host", "RealUserMonitor"]);
  });

  test("the caller's filters go after the owner types, then the grouping, then the settings", () => {
    const statement: Statement = statementOf(planOf(["primaryEntityId"]), {
      limit: 25,
      appendFilters: (filtered: Statement): void => {
        filtered.append(
          " AND retentionDate >= now() AND severityText = 'Error'",
        );
      },
      settings: " SETTINGS max_execution_time = 45",
    });

    expect(statement.query).toMatch(
      /AND isNotNull\(primaryEntityType\)\) AND retentionDate >= now\(\) AND severityText = 'Error' GROUP BY ownerCode, val ORDER BY cnt DESC LIMIT \{p\d+:Int32\} BY ownerCode SETTINGS max_execution_time = 45$/,
    );
    expect(Object.values(statement.query_params)).toContain(25);
  });

  test("types alone: no Service's rows, numbered from 1", () => {
    const statement: Statement = statementOf(planOf([HOSTS, CLUSTERS]));

    expect(statement.query).toContain(
      "transform(assumeNotNull(primaryEntityType), {p0:Array(String)}, [1, 2], 255) AS ownerCode",
    );
    expect(statement.query_params["p0"]).toEqual(["Host", "KubernetesCluster"]);
    expect(statement.query).not.toContain("IN (''");
  });

  test("never compares the column itself, so idx_service_type skips (#12641)", () => {
    const statement: Statement = statementOf(
      planOf(["primaryEntityId", ...RESOURCE_FACET_CATALOG_KEYS]),
    );

    expect(statement.query).not.toMatch(
      /(?<![\w.(])primaryEntityType(?![\w])\s*(?:=|IN\b)/,
    );
  });
});

describe("ResourceFacetsRead.toFacetValues", () => {
  const plan: ResourceFacetsReadPlan = planOf([
    "primaryEntityId",
    HOSTS,
    "serviceId",
    CLUSTERS,
  ]);

  test("gives each facet the rows of its number, in the read's order", () => {
    expect(
      ResourceFacetsRead.toFacetValues(plan, [
        { ownerCode: 0, val: "s1", cnt: "90" },
        { ownerCode: 1, val: "h1", cnt: "41" },
        { ownerCode: 0, val: "s2", cnt: "12" },
        // ClickHouse may write a number as text.
        { ownerCode: "1", val: "h2", cnt: 3 },
      ]),
    ).toEqual({
      primaryEntityId: [
        { value: "s1", count: 90 },
        { value: "s2", count: 12 },
      ],
      [HOSTS]: [
        { value: "h1", count: 41 },
        { value: "h2", count: 3 },
      ],
      serviceId: [
        { value: "s1", count: 90 },
        { value: "s2", count: 12 },
      ],
      // Asked for, no rows.
      [CLUSTERS]: [],
    });
  });

  test("drops an empty id, and a number no facet has", () => {
    expect(
      ResourceFacetsRead.toFacetValues(plan, [
        { ownerCode: 1, val: "", cnt: "2" },
        { ownerCode: 1, val: null, cnt: "2" },
        { ownerCode: 7, val: "x1", cnt: "5" },
        { ownerCode: 255, val: "x2", cnt: "5" },
      ]),
    ).toEqual({
      primaryEntityId: [],
      [HOSTS]: [],
      serviceId: [],
      [CLUSTERS]: [],
    });
  });

  test("two facets of one number get lists of their own", () => {
    const facets: Record<
      string,
      Array<ResourceFacetCount>
    > = ResourceFacetsRead.toFacetValues(plan, [
      { ownerCode: 0, val: "s1", cnt: "1" },
    ]);

    facets["serviceId"]!.push({ value: "added", count: 1 });

    expect(facets["primaryEntityId"]).toEqual([{ value: "s1", count: 1 }]);
  });

  test("no rows: every facet of the plan answers []", () => {
    expect(ResourceFacetsRead.toFacetValues(plan, [])).toEqual({
      primaryEntityId: [],
      [HOSTS]: [],
      serviceId: [],
      [CLUSTERS]: [],
    });
  });
});
