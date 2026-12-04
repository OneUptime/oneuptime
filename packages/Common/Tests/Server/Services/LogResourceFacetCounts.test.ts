import LogAggregationService, {
  FacetValue,
  ResourceFacetsRequest,
} from "../../../Server/Services/LogAggregationService";
import LogDatabaseService from "../../../Server/Services/LogService";
import { Results } from "../../../Server/Services/AnalyticsDatabaseService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import {
  AGGREGATION_SCAN_MAX_BLOCK_SIZE,
  AGGREGATION_SCAN_MAX_THREADS,
} from "../../../Server/Utils/AnalyticsDatabase/QuerySettingsHelper";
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
 * The Logs explorer's resource facets - Services and every resource type
 * that listed rows - counted by ONE read (issue #12698), as the Exceptions
 * explorer's are (#12274). The log table is sorted by time, so a type that
 * logs all day lies in nearly every granule, and each type's own read
 * (getFacetValues) read the window again. These tests pin the shared read's
 * SQL against the per-facet read's, and how its rows are split back into
 * facets. Whether the two find the same values in a real ClickHouse is
 * LogResourceFacetsClickhouseIntegration.
 */

const projectId: ObjectID = ObjectID.generate();
const startTime: Date = new Date("2026-09-01T00:00:00.000Z");
const endTime: Date = new Date("2026-09-08T00:00:00.000Z");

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
const DOCKER_HOSTS: string = keyOf(ServiceType.DockerHost);

// Answers every read with `rows`, and keeps the statements it was sent.
function stubReads(rows: Array<JSONObject> = []): Array<Statement> {
  const captured: Array<Statement> = [];

  jest.spyOn(LogDatabaseService, "executeQuery").mockImplementation(((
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
  > = await LogAggregationService.getResourceFacetValues({
    projectId,
    startTime,
    endTime,
    ...request,
  });

  return { facets, statements };
}

// A facet's own read, as the endpoint sends it for a facet alone.
async function perFacetStatement(
  request: JSONObject & { facetKey: string },
): Promise<Statement> {
  const statements: Array<Statement> = stubReads();

  await LogAggregationService.getFacetValues({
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

describe("LogAggregationService.getResourceFacetValues: one read (#12698)", () => {
  test("Services and every resource type of the catalog are one read", async () => {
    const { facets, statements } = await sharedRead({
      facetKeys: ["primaryEntityId", ...RESOURCE_FACET_CATALOG_KEYS],
    });

    expect(statements).toHaveLength(1);
    expect(Object.keys(facets)).toEqual([
      "primaryEntityId",
      ...RESOURCE_FACET_CATALOG_KEYS,
    ]);

    // Each catalog type is read, and numbered in the catalog's order.
    expect(statements[0]!.query_params["p0"]).toEqual([
      "",
      ServiceType.OpenTelemetry,
      ...RESOURCE_FACET_CATALOG.map(
        (definition: ResourceFacetDefinition): string => {
          return definition.serviceType;
        },
      ),
    ]);
    expect(statements[0]!.query).toContain(
      `[0, 0, ${RESOURCE_FACET_CATALOG.map(
        (_definition: ResourceFacetDefinition, index: number): number => {
          return index + 1;
        },
      ).join(", ")}], 255) AS ownerCode`,
    );
  });

  test("reads the ids of each owner type from the log table, a Service's rows as one type", async () => {
    const { statements } = await sharedRead({
      facetKeys: ["primaryEntityId", HOSTS],
      limit: 25,
    });
    const statement: Statement = statements[0]!;

    expect(statement.query).toMatch(
      /^SELECT transform\(assumeNotNull\(primaryEntityType\), \{p0:Array\(String\)\}, \[0, 0, 1\], 255\) AS ownerCode, toString\(primaryEntityId\) AS val, count\(\) AS cnt FROM \{p1:Identifier\} WHERE projectId = \{p2:String\} AND time >= \{p3:DateTime\} AND time <= \{p4:DateTime\} AND \(assumeNotNull\(primaryEntityType\) IN \('', \{p5:String\}, \{p6:String\}\) AND isNotNull\(primaryEntityType\)\) AND retentionDate >= now\(\)/,
    );
    expect(statement.query_params["p0"]).toEqual(["", "OpenTelemetry", "Host"]);
    expect(statement.query_params["p1"]).toBe("LogItemV3");
    expect(statement.query_params["p2"]).toBe(projectId.toString());
    expect(statement.query_params["p5"]).toBe("OpenTelemetry");
    expect(statement.query_params["p6"]).toBe("Host");
    expect(statement.query).toMatch(
      / GROUP BY ownerCode, val ORDER BY cnt DESC LIMIT \{p\d+:Int32\} BY ownerCode SETTINGS /,
    );
    expect(Object.values(statement.query_params)).toContain(25);
  });

  test("reads the window each facet's own read reads", async () => {
    const { statements } = await sharedRead({
      facetKeys: ["primaryEntityId", HOSTS],
    });
    const own: Statement = await perFacetStatement({ facetKey: HOSTS });
    const shared: string = inlined(statements[0]!);
    const ownSql: string = inlined(own);
    const window: (sql: string) => string = (sql: string): string => {
      return sql.substring(
        sql.indexOf(" WHERE projectId = "),
        sql.indexOf(" AND (assumeNotNull") >= 0
          ? sql.indexOf(" AND (assumeNotNull")
          : sql.indexOf(" AND assumeNotNull"),
      );
    };

    expect(window(shared)).toBe(window(ownSql));
    expect(window(shared)).toContain("2026-09-01 00:00:00");
    expect(window(shared)).toContain("2026-09-08 00:00:00");
  });

  test("keeps 500 ids of each type without a limit, as each facet's own read did", async () => {
    const { statements } = await sharedRead({
      facetKeys: ["primaryEntityId", HOSTS],
    });
    const own: Statement = await perFacetStatement({ facetKey: HOSTS });

    expect(inlined(statements[0]!)).toContain(" LIMIT 500 BY ownerCode");
    expect(inlined(own)).toContain(" LIMIT 500 ");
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
    expect(statement.query_params["p0"]).toEqual(["Host", "KubernetesCluster"]);
    expect(statement.query).toContain("[1, 2], 255) AS ownerCode");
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
      entityKeys: ["k8s:cluster:prod"],
      resourceScopes: [
        { entityIds: [ObjectID.generate().toString()], entityKeys: [] },
      ],
      severityTexts: ["Error", "Warning"],
      excludedSeverityTexts: ["Debug"],
      bodySearchText: "timed out",
      traceIds: ["4bf92f3577b34da6a3ce929d0e0e4736"],
      spanIds: ["00f067aa0ba902b7"],
      sessionIds: ["session-1"],
      attributes: { "http.method": "GET", "http.route": ["/a", "/b"] },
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
    expect(filtersOf(statements[0]!)).toContain("Warning");
    expect(filtersOf(statements[0]!)).toContain("timed out");
    expect(filtersOf(statements[0]!)).toContain("http.method");
  });

  test("bounds its scan and stops at the time limit as each facet's own read does", async () => {
    const { statements } = await sharedRead({
      facetKeys: ["primaryEntityId", HOSTS],
    });
    const own: Statement = await perFacetStatement({ facetKey: HOSTS });

    expect(settingsOf(statements[0]!)).toBe(settingsOf(own));
    expect(settingsOf(statements[0]!)).toContain("timeout_overflow_mode");
    expect(settingsOf(statements[0]!)).toContain(
      `max_block_size = ${AGGREGATION_SCAN_MAX_BLOCK_SIZE}`,
    );
    expect(settingsOf(statements[0]!)).toContain(
      `max_threads = ${AGGREGATION_SCAN_MAX_THREADS}`,
    );
  });

  test("splits the rows back into their facets, keeping the read's order", async () => {
    const checkout: string = ObjectID.generate().toString();
    const billing: string = ObjectID.generate().toString();
    const web01: string = ObjectID.generate().toString();
    const web02: string = ObjectID.generate().toString();

    // Numbered in request order: Services 0, Hosts 1, clusters 2, Docker 3.
    const { facets } = await sharedRead(
      { facetKeys: ["primaryEntityId", HOSTS, CLUSTERS, DOCKER_HOSTS] },
      [
        { ownerCode: 0, val: checkout, cnt: "9000" },
        { ownerCode: 1, val: web01, cnt: "4100" },
        { ownerCode: 0, val: billing, cnt: "1200" },
        { ownerCode: 1, val: web02, cnt: "3" },
        // An empty id is no value, as in a facet's own read.
        { ownerCode: 1, val: "", cnt: "2" },
      ],
    );

    expect(facets).toEqual({
      primaryEntityId: [
        { value: checkout, count: 9000 },
        { value: billing, count: 1200 },
      ],
      [HOSTS]: [
        { value: web01, count: 4100 },
        { value: web02, count: 3 },
      ],
      // Listed, and no lines in the window.
      [CLUSTERS]: [],
      [DOCKER_HOSTS]: [],
    });
  });

  test("serviceId, the Services facet's old name, reads a Service's rows", async () => {
    const checkout: string = ObjectID.generate().toString();

    const { facets, statements } = await sharedRead(
      { facetKeys: ["serviceId", HOSTS] },
      [{ ownerCode: 0, val: checkout, cnt: 7 }],
    );

    expect(facets).toEqual({
      serviceId: [{ value: checkout, count: 7 }],
      [HOSTS]: [],
    });
    expect(statements[0]!.query).toContain(
      " AND (assumeNotNull(primaryEntityType) IN ('', {p5:String}, {p6:String}) AND isNotNull(primaryEntityType))",
    );
  });

  test("no key: no read", async () => {
    const { facets, statements } = await sharedRead({ facetKeys: [] });

    expect(facets).toEqual({});
    expect(statements).toHaveLength(0);
  });

  test("a key that is no resource facet is refused, naming the Logs explorer, and nothing is read", async () => {
    const statements: Array<Statement> = stubReads();

    await expect(
      LogAggregationService.getResourceFacetValues({
        projectId,
        startTime,
        endTime,
        facetKeys: [HOSTS, "severityText"],
      }),
    ).rejects.toThrow(
      new BadDataException(
        "The Logs explorer has no resource facet named severityText. Ask for Services or one of the resource types it lists.",
      ),
    );
    expect(statements).toHaveLength(0);
  });

  test("a read that fails rejects, so the endpoint can name the facets it leaves uncounted", async () => {
    jest
      .spyOn(LogDatabaseService, "executeQuery")
      .mockRejectedValue(new Error("stopped") as never);

    await expect(
      LogAggregationService.getResourceFacetValues({
        projectId,
        startTime,
        endTime,
        facetKeys: ["primaryEntityId", HOSTS],
      }),
    ).rejects.toThrow("stopped");
  });
});
