import ExceptionAggregationService, {
  FacetValue,
  ResourceFacetsRequest,
} from "../../../Server/Services/ExceptionAggregationService";
import ExceptionInstanceService from "../../../Server/Services/ExceptionInstanceService";
import { Results } from "../../../Server/Services/AnalyticsDatabaseService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import {
  RESOURCE_FACET_CATALOG,
  RESOURCE_FACET_CATALOG_KEYS,
  ResourceFacetDefinition,
} from "../../../Types/Telemetry/ResourceFacetCatalog";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * The Exceptions explorer's resource facets - Services and every resource
 * type that listed rows - counted by ONE read (issue #12274). Each type's
 * own read (getFacetValues) read the window again: the table is sorted by
 * time, so a type with exceptions all day lies in nearly every granule.
 * These tests pin the shared read's SQL against the per-facet read's, and
 * how its rows are split back into facets. It groups by a number for each
 * type (ResourceFacetsRead, #12698). Whether the two find the same values
 * in a real ClickHouse is ExceptionResourceFacetsClickhouseIntegration.
 */

const projectId: ObjectID = ObjectID.generate();
const startTime: Date = new Date("2026-09-01T00:00:00.000Z");
const endTime: Date = new Date("2026-09-01T01:00:00.000Z");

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
const RUM_APPS: string = keyOf(ServiceType.RealUserMonitor);
const CLUSTERS: string = keyOf(ServiceType.KubernetesCluster);

// Answers every read with `rows`, and keeps the statements it was sent.
function stubReads(rows: Array<JSONObject> = []): Array<Statement> {
  const captured: Array<Statement> = [];

  jest.spyOn(ExceptionInstanceService, "executeQuery").mockImplementation(((
    statement: Statement,
  ): Promise<Results> => {
    captured.push(statement);

    return Promise.resolve({
      json: (): Promise<unknown> => {
        return Promise.resolve({ data: rows });
      },
    } as unknown as Results);
  }) as never);

  return captured;
}

async function sharedRead(
  request: Partial<ResourceFacetsRequest> & { facetKeys: Array<string> },
  rows: Array<JSONObject> = [],
): Promise<{
  facets: Record<string, Array<FacetValue>>;
  statements: Array<Statement>;
}> {
  const statements: Array<Statement> = stubReads(rows);
  const facets: Record<
    string,
    Array<FacetValue>
  > = await ExceptionAggregationService.getResourceFacetValues({
    projectId,
    startTime,
    endTime,
    ...request,
  });

  return { facets, statements };
}

// A facet's own read, as the endpoint sent it before #12274.
async function perFacetStatement(
  request: JSONObject & { facetKey: string },
): Promise<Statement> {
  const statements: Array<Statement> = stubReads();

  await ExceptionAggregationService.getFacetValues({
    projectId,
    startTime,
    endTime,
    ...request,
  });
  jest.restoreAllMocks();

  return statements[0]!;
}

/*
 * A statement's SQL with each parameter written in, so two statements that
 * number their parameters differently can be compared.
 */
function inlined(statement: Statement): string {
  return statement.query.replace(
    /\{(p\d+):[^}]+\}/g,
    (_match: string, name: string): string => {
      return JSON.stringify(statement.query_params[name]);
    },
  );
}

// The filters a read applies after its owner type: everything but the type.
function filtersOf(statement: Statement): string {
  const sql: string = inlined(statement);
  const start: number = sql.indexOf(" AND retentionDate >= now()");
  const end: number = sql.indexOf(" GROUP BY ");

  expect(start).toBeGreaterThan(0);
  expect(end).toBeGreaterThan(start);

  return sql.substring(start, end);
}

function settingsOf(statement: Statement): string {
  const sql: string = inlined(statement);

  return sql.substring(sql.indexOf(" SETTINGS "));
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ExceptionAggregationService.getResourceFacetValues: one read (#12274)", () => {
  test("Services and three resource types are one read", async () => {
    const { statements } = await sharedRead({
      facetKeys: ["primaryEntityId", HOSTS, RUM_APPS, CLUSTERS],
    });

    expect(statements).toHaveLength(1);
  });

  test("every resource type of the catalog, and Services, are still one read", async () => {
    const { facets, statements } = await sharedRead({
      facetKeys: ["primaryEntityId", ...RESOURCE_FACET_CATALOG_KEYS],
    });

    expect(statements).toHaveLength(1);
    expect(Object.keys(facets)).toEqual([
      "primaryEntityId",
      ...RESOURCE_FACET_CATALOG_KEYS,
    ]);

    // Each catalog type is read, under its own name.
    const params: Array<unknown> = Object.values(statements[0]!.query_params);

    for (const definition of RESOURCE_FACET_CATALOG) {
      expect(params).toContain(definition.serviceType);
    }
  });

  test("reads the ids of each owner type, a Service's rows as one type, the busiest first", async () => {
    const { statements } = await sharedRead({
      facetKeys: ["primaryEntityId", HOSTS],
      limit: 25,
    });
    const statement: Statement = statements[0]!;

    expect(statement.query).toMatch(
      /^SELECT transform\(assumeNotNull\(primaryEntityType\), \{p0:Array\(String\)\}, \[0, 0, 1\], 255\) AS ownerCode, toString\(primaryEntityId\) AS val, count\(\) AS cnt FROM \{p1:Identifier\} WHERE projectId = \{p2:String\} AND time >= \{p3:DateTime\} AND time <= \{p4:DateTime\} AND \(assumeNotNull\(primaryEntityType\) IN \('', \{p5:String\}, \{p6:String\}\) AND isNotNull\(primaryEntityType\)\) AND retentionDate >= now\(\)/,
    );
    // A Service's two types are number 0, the Host's 1.
    expect(statement.query_params["p0"]).toEqual(["", "OpenTelemetry", "Host"]);
    expect(statement.query_params["p1"]).toBe("ExceptionItemV3");
    expect(statement.query_params["p2"]).toBe(projectId.toString());
    expect(statement.query_params["p5"]).toBe("OpenTelemetry");
    expect(statement.query_params["p6"]).toBe("Host");
    expect(statement.query).toMatch(
      / GROUP BY ownerCode, val ORDER BY cnt DESC LIMIT \{p\d+:Int32\} BY ownerCode SETTINGS /,
    );
    expect(Object.values(statement.query_params)).toContain(25);
  });

  test("keeps 500 ids of each type without a limit, as each facet's own read did", async () => {
    const { statements } = await sharedRead({ facetKeys: [HOSTS] });
    const own: Statement = await perFacetStatement({ facetKey: HOSTS });

    expect(inlined(statements[0]!)).toContain(" LIMIT 500 BY ownerCode");
    expect(inlined(own)).toContain(" LIMIT 500");
  });

  test("resource types alone read no Service's rows", async () => {
    const { statements } = await sharedRead({
      facetKeys: [HOSTS, CLUSTERS],
    });
    const statement: Statement = statements[0]!;

    expect(statement.query).toContain(
      " AND (assumeNotNull(primaryEntityType) IN ({p5:String}, {p6:String}) AND isNotNull(primaryEntityType))",
    );
    expect(statement.query).not.toContain("IN (''");
    expect(statement.query_params["p5"]).toBe("Host");
    expect(statement.query_params["p6"]).toBe("KubernetesCluster");
    // Numbered from 1: number 0 is the Services facet's, not asked for.
    expect(statement.query_params["p0"]).toEqual(["Host", "KubernetesCluster"]);
    expect(statement.query).toContain(
      "transform(assumeNotNull(primaryEntityType), {p0:Array(String)}, [1, 2], 255) AS ownerCode",
    );
  });

  test("never compares the column itself, so idx_service_type skips (#12641)", async () => {
    const { statements } = await sharedRead({
      facetKeys: ["primaryEntityId", ...RESOURCE_FACET_CATALOG_KEYS],
    });

    expect(statements[0]!.query).not.toMatch(
      /(?<![\w.(])primaryEntityType(?![\w])\s*(?:=|IN\b)/,
    );
  });

  test("applies every filter the per-facet read applies, in the same words", async () => {
    const filters: JSONObject = {
      serviceIds: [ObjectID.generate(), ObjectID.generate()],
      excludedServiceIds: [ObjectID.generate()],
      exceptionTypes: ["TypeError", "RangeError"],
      environments: ["production"],
      excludedExceptionTypes: ["ANR"],
      excludedEnvironments: ["staging"],
      fingerprints: ["f1", "f2"],
      traceIds: ["4bf92f3577b34da6a3ce929d0e0e4736"],
      escaped: true,
      messageSearchText: "timed out",
      limit: 40,
    };

    const { statements } = await sharedRead({
      ...(filters as Partial<ResourceFacetsRequest>),
      facetKeys: ["primaryEntityId", HOSTS],
    });
    const own: Statement = await perFacetStatement({
      ...filters,
      facetKey: HOSTS,
    });

    expect(filtersOf(statements[0]!)).toBe(filtersOf(own));
    // The originals only: one crash counted once (#9923).
    expect(filtersOf(statements[0]!)).toContain(" AND duplicateOf = ''");
    expect(filtersOf(statements[0]!)).toContain("TypeError");
    expect(filtersOf(statements[0]!)).toContain("timed out");
  });

  test("stops at the time limit as each facet's own read did", async () => {
    const { statements } = await sharedRead({
      facetKeys: ["primaryEntityId", HOSTS],
    });
    const own: Statement = await perFacetStatement({ facetKey: HOSTS });

    expect(settingsOf(statements[0]!)).toBe(settingsOf(own));
    expect(settingsOf(statements[0]!)).toContain("timeout_overflow_mode");
  });

  test("splits the rows back into their facets, keeping the read's order", async () => {
    const checkout: string = ObjectID.generate().toString();
    const billing: string = ObjectID.generate().toString();
    const web01: string = ObjectID.generate().toString();
    const web02: string = ObjectID.generate().toString();
    const storefront: string = ObjectID.generate().toString();

    // Numbered in request order: Services 0, Hosts 1, RUM apps 2, clusters 3.
    const { facets } = await sharedRead(
      { facetKeys: ["primaryEntityId", HOSTS, RUM_APPS, CLUSTERS] },
      [
        { ownerCode: 0, val: checkout, cnt: "90" },
        { ownerCode: 1, val: web01, cnt: "41" },
        { ownerCode: 2, val: storefront, cnt: "17" },
        { ownerCode: 0, val: billing, cnt: "12" },
        { ownerCode: 1, val: web02, cnt: "3" },
        // An empty id is no value, as in a facet's own read.
        { ownerCode: 1, val: "", cnt: "2" },
      ],
    );

    expect(facets).toEqual({
      primaryEntityId: [
        { value: checkout, count: 90 },
        { value: billing, count: 12 },
      ],
      [HOSTS]: [
        { value: web01, count: 41 },
        { value: web02, count: 3 },
      ],
      [RUM_APPS]: [{ value: storefront, count: 17 }],
      // Listed, and no exceptions in the window.
      [CLUSTERS]: [],
    });
  });

  test("a type's rows go to that type's facet alone, never another's", async () => {
    const web01: string = ObjectID.generate().toString();

    const { facets } = await sharedRead(
      { facetKeys: ["primaryEntityId", HOSTS, CLUSTERS] },
      [
        { ownerCode: 1, val: web01, cnt: 5 },
        // Numbers no facet has (the read never returns one): dropped.
        { ownerCode: 3, val: web01, cnt: 9 },
        { ownerCode: 255, val: web01, cnt: 11 },
      ],
    );

    expect(facets["primaryEntityId"]).toEqual([]);
    expect(facets[HOSTS]).toEqual([{ value: web01, count: 5 }]);
    expect(facets[CLUSTERS]).toEqual([]);
  });

  test("serviceId, the Services facet's old name, reads a Service's rows", async () => {
    const checkout: string = ObjectID.generate().toString();

    const { facets, statements } = await sharedRead(
      { facetKeys: ["serviceId", "primaryEntityId"] },
      [{ ownerCode: 0, val: checkout, cnt: 7 }],
    );

    expect(facets).toEqual({
      serviceId: [{ value: checkout, count: 7 }],
      primaryEntityId: [{ value: checkout, count: 7 }],
    });
    // The Service's types are asked for once.
    expect(statements[0]!.query).toContain(
      " AND (assumeNotNull(primaryEntityType) IN ('', {p5:String}) AND isNotNull(primaryEntityType))",
    );
  });

  test("a key asked for twice is answered once", async () => {
    const { facets, statements } = await sharedRead({
      facetKeys: [HOSTS, HOSTS],
    });

    expect(Object.keys(facets)).toEqual([HOSTS]);
    expect(
      Object.values(statements[0]!.query_params).filter((value: unknown) => {
        return value === "Host";
      }),
    ).toHaveLength(1);
    expect(statements[0]!.query_params["p0"]).toEqual(["Host"]);
  });

  test("no key: no read", async () => {
    const { facets, statements } = await sharedRead({ facetKeys: [] });

    expect(facets).toEqual({});
    expect(statements).toHaveLength(0);
  });

  test("a key that is no resource facet is refused, and nothing is read", async () => {
    const statements: Array<Statement> = stubReads();

    await expect(
      ExceptionAggregationService.getResourceFacetValues({
        projectId,
        startTime,
        endTime,
        facetKeys: [HOSTS, "exceptionType"],
      }),
    ).rejects.toThrow(
      new BadDataException(
        "The Exceptions explorer has no resource facet named exceptionType. Ask for Services or one of the resource types it lists.",
      ),
    );
    expect(statements).toHaveLength(0);
  });

  test("a read that fails rejects, so the endpoint can name the facets it leaves uncounted", async () => {
    jest
      .spyOn(ExceptionInstanceService, "executeQuery")
      .mockRejectedValue(new Error("stopped") as never);

    await expect(
      ExceptionAggregationService.getResourceFacetValues({
        projectId,
        startTime,
        endTime,
        facetKeys: ["primaryEntityId", HOSTS],
      }),
    ).rejects.toThrow("stopped");
  });
});
