import TraceAggregationService, {
  FacetRequest,
  HistogramRequest,
  TraceAnalyticsRequest,
} from "../../../Server/Services/TraceAggregationService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import ObjectID from "../../../Types/ObjectID";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import { describe, expect, test } from "@jest/globals";

describe("TraceAggregationService", () => {
  const defaultRequest: HistogramRequest = {
    projectId: ObjectID.generate(),
    startTime: new Date("2026-06-01T00:00:00.000Z"),
    endTime: new Date("2026-06-02T00:00:00.000Z"),
    bucketSizeInMinutes: 5,
  };

  const buildHistogramStatement: (
    overrides?: Partial<HistogramRequest>,
  ) => Statement = (overrides: Partial<HistogramRequest> = {}): Statement => {
    return (TraceAggregationService as any).buildHistogramStatement({
      ...defaultRequest,
      ...overrides,
    });
  };

  const paramValues: (statement: Statement) => Array<unknown> = (
    statement: Statement,
  ): Array<unknown> => {
    return Object.values(statement.query_params);
  };

  /*
   * The query getter dedents the rendered SQL, so appended predicates can
   * land at line start with no leading space — normalize all whitespace
   * before asserting on SQL fragments.
   */
  const normalizedQuery: (statement: Statement) => string = (
    statement: Statement,
  ): string => {
    return statement.query.replace(/\s+/g, " ");
  };

  /*
   * The span list compiles a single `name` filter to `name ILIKE '%v%'`
   * (Search). The histogram/facets must use the same semantics for the same
   * filter or the chart disagrees with the list — a partial name like
   * "ShipShipment" against spans named "POST /Shipment/ShipShipment/" would
   * fill the list but empty the chart.
   */
  test("spanNameSearches compiles to substring ILIKE, matching list semantics", () => {
    const statement: Statement = buildHistogramStatement({
      spanNameSearches: ["ShipShipment"],
    });

    expect(normalizedQuery(statement)).toContain(" AND name ILIKE ");
    expect(normalizedQuery(statement)).not.toContain(" AND name IN ");
    expect(paramValues(statement)).toContain("%ShipShipment%");
  });

  test("whitespace-only spanNameSearches entries are skipped", () => {
    const statement: Statement = buildHistogramStatement({
      spanNameSearches: ["  ", "checkout"],
    });

    const ilikeMatches: Array<string> =
      normalizedQuery(statement).match(/ AND name ILIKE /g) || [];
    expect(ilikeMatches).toHaveLength(1);
    expect(paramValues(statement)).toContain("%checkout%");
  });

  test("multiple spanNameSearches entries AND together", () => {
    const statement: Statement = buildHistogramStatement({
      spanNameSearches: ["Shipment", "POST"],
    });

    const ilikeMatches: Array<string> =
      normalizedQuery(statement).match(/ AND name ILIKE /g) || [];
    expect(ilikeMatches).toHaveLength(2);
    expect(paramValues(statement)).toContain("%Shipment%");
    expect(paramValues(statement)).toContain("%POST%");
  });

  test("search values are kept verbatim — list-side Search does not trim", () => {
    const statement: Statement = buildHistogramStatement({
      spanNameSearches: [" GET /api "],
      statusMessageSearchText: " connection reset ",
    });

    expect(paramValues(statement)).toContain("% GET /api %");
    expect(paramValues(statement)).toContain("% connection reset %");
  });

  test("statusMessages compiles to exact statusMessage IN", () => {
    const statement: Statement = buildHistogramStatement({
      statusMessages: ["timeout", "connection reset"],
    });

    expect(normalizedQuery(statement)).toContain(" AND statusMessage IN (");
    expect(paramValues(statement)).toContainEqual([
      "timeout",
      "connection reset",
    ]);
  });

  test("spanNames stays exact-match (multi-value list filters use Includes)", () => {
    const statement: Statement = buildHistogramStatement({
      spanNames: ["POST /Shipment/ShipShipment/"],
    });

    expect(normalizedQuery(statement)).toContain(" AND name IN (");
    expect(normalizedQuery(statement)).not.toContain(" AND name ILIKE ");
    expect(paramValues(statement)).toContainEqual([
      "POST /Shipment/ShipShipment/",
    ]);
  });

  test("spanIds compiles to spanId IN", () => {
    const statement: Statement = buildHistogramStatement({
      spanIds: ["abc123", "def456"],
    });

    expect(normalizedQuery(statement)).toContain(" AND spanId IN (");
    expect(paramValues(statement)).toContainEqual(["abc123", "def456"]);
  });

  test("hasException compiles to a boolean predicate only when set", () => {
    expect(
      normalizedQuery(buildHistogramStatement({ hasException: true })),
    ).toContain(" AND hasException = 1");
    expect(
      normalizedQuery(buildHistogramStatement({ hasException: false })),
    ).toContain(" AND hasException = 0");
    expect(normalizedQuery(buildHistogramStatement())).not.toContain(
      "hasException",
    );
  });

  test("statusMessageSearchText compiles to substring ILIKE", () => {
    const statement: Statement = buildHistogramStatement({
      statusMessageSearchText: "timeout",
    });

    expect(normalizedQuery(statement)).toContain(" AND statusMessage ILIKE ");
    expect(paramValues(statement)).toContain("%timeout%");
  });

  test("duration bounds compile to strict Int128 comparisons", () => {
    /*
     * Strict `>` / `<` mirror the list's GreaterThan/LessThan compilation.
     * Int128 (LongNumber) is required: an Int32 param overflows for spans
     * longer than ~2.1 seconds (durations are in nanoseconds).
     */
    const statement: Statement = buildHistogramStatement({
      minDurationNano: 5_000_000_000,
      maxDurationNano: 90_000_000_000,
    });

    expect(normalizedQuery(statement)).toMatch(
      / AND durationUnixNano > \{p\d+:Int128\}/,
    );
    expect(normalizedQuery(statement)).toMatch(
      / AND durationUnixNano < \{p\d+:Int128\}/,
    );
    expect(paramValues(statement)).toContain(5_000_000_000);
    expect(paramValues(statement)).toContain(90_000_000_000);
  });

  test("a zero duration bound still compiles (duration:>0)", () => {
    const statement: Statement = buildHistogramStatement({
      minDurationNano: 0,
    });

    expect(normalizedQuery(statement)).toMatch(
      / AND durationUnixNano > \{p\d+:Int128\}/,
    );
    expect(paramValues(statement)).toContain(0);
  });

  test("exactDurationNano compiles to equality (duration:N without operator)", () => {
    const statement: Statement = buildHistogramStatement({
      exactDurationNano: 500_000_000,
    });

    expect(normalizedQuery(statement)).toMatch(
      / AND durationUnixNano = \{p\d+:Int128\}/,
    );
    expect(paramValues(statement)).toContain(500_000_000);
  });

  /*
   * A Traces monitor's "Takes at least (ms)" counts the spans of exactly
   * its floor too (GreaterThanOrEqual), and so must the chart its alert
   * opens: a strict bound would leave out a span of exactly 5 s (#9714).
   */
  test("atLeastDurationNano compiles to an inclusive floor (duration:>=N)", () => {
    const statement: Statement = buildHistogramStatement({
      atLeastDurationNano: 5_000_000_000,
    });

    expect(normalizedQuery(statement)).toMatch(
      / AND durationUnixNano >= \{p\d+:Int128\}/,
    );
    expect(normalizedQuery(statement)).not.toMatch(
      / AND durationUnixNano > \{p\d+:Int128\}/,
    );
    expect(paramValues(statement)).toContain(5_000_000_000);
  });

  test("atMostDurationNano compiles to an inclusive ceiling (duration:<=N)", () => {
    const statement: Statement = buildHistogramStatement({
      atMostDurationNano: 200_000_000,
    });

    expect(normalizedQuery(statement)).toMatch(
      / AND durationUnixNano <= \{p\d+:Int128\}/,
    );
    expect(paramValues(statement)).toContain(200_000_000);
  });

  test("an inclusive floor and ceiling together bound both ends", () => {
    const statement: Statement = buildHistogramStatement({
      atLeastDurationNano: 5_000_000_000,
      atMostDurationNano: 90_000_000_000,
    });

    expect(normalizedQuery(statement)).toMatch(
      / AND durationUnixNano >= \{p\d+:Int128\}/,
    );
    expect(normalizedQuery(statement)).toMatch(
      / AND durationUnixNano <= \{p\d+:Int128\}/,
    );
  });

  test("a NaN inclusive bound compiles to nothing rather than matching nothing", () => {
    const statement: Statement = buildHistogramStatement({
      atLeastDurationNano: NaN,
      atMostDurationNano: NaN,
    });

    expect(normalizedQuery(statement)).not.toMatch(/durationUnixNano/);
  });

  test("the session count takes the same inclusive floor", () => {
    const statement: Statement =
      TraceAggregationService.buildSessionCountStatement({
        projectId: defaultRequest.projectId,
        startTime: defaultRequest.startTime,
        endTime: defaultRequest.endTime,
        atLeastDurationNano: 5_000_000_000,
      });

    expect(normalizedQuery(statement)).toMatch(
      / AND durationUnixNano >= \{p\d+:Int128\}/,
    );
  });

  test("facet queries share the same filter compilation", () => {
    const facetRequest: FacetRequest = {
      projectId: defaultRequest.projectId,
      startTime: defaultRequest.startTime,
      endTime: defaultRequest.endTime,
      facetKey: "kind",
      spanNameSearches: ["ShipShipment"],
      hasException: true,
    };

    const statement: Statement = (
      TraceAggregationService as any
    ).buildFacetStatement(facetRequest);

    expect(statement.query).toContain(" AND name ILIKE ");
    expect(statement.query).toContain(" AND hasException = 1");
    expect(paramValues(statement)).toContain("%ShipShipment%");
  });

  test("attributeSearches compiles to case-insensitive-key contains match", () => {
    const statement: Statement = buildHistogramStatement({
      attributeSearches: { "url.host": "starship.online" },
    });

    expect(statement.query).toContain(
      "arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8(",
    );
    expect(statement.query).toContain(") AND v ILIKE ");
    expect(paramValues(statement)).toContain("url.host");
    expect(paramValues(statement)).toContain("%starship.online%");
  });

  test("a single-value attribute filter compiles to an equality match", () => {
    const statement: Statement = buildHistogramStatement({
      attributes: { "k8s.cluster.name": "prod-eu" },
    });

    expect(normalizedQuery(statement)).toContain(") AND v = ");
    expect(normalizedQuery(statement)).not.toContain(") AND v IN (");
    expect(paramValues(statement)).toContain("prod-eu");
  });

  /*
   * A multi-select dashboard variable resolves to a list of values. Without
   * the IN branch these arrived as a single stringified value and matched
   * nothing, so the widget silently emptied instead of widening.
   */
  test("a multi-value attribute filter compiles to an IN match", () => {
    const statement: Statement = buildHistogramStatement({
      attributes: { "k8s.cluster.name": ["prod-eu", "prod-us"] },
    });

    const query: string = normalizedQuery(statement);
    expect(query).toContain("arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8(");
    expect(query).toContain(") AND v IN (");
    expect(paramValues(statement)).toContain("k8s.cluster.name");
    expect(paramValues(statement)).toContainEqual(["prod-eu", "prod-us"]);
  });

  /*
   * An empty list is "nothing selected", which must widen to everything —
   * emitting `IN ()` would narrow the widget to zero rows instead.
   */
  test("an empty multi-value attribute filter adds no predicate", () => {
    const statement: Statement = buildHistogramStatement({
      attributes: { "k8s.cluster.name": [] },
    });

    expect(normalizedQuery(statement)).not.toContain(") AND v IN (");
    expect(normalizedQuery(statement)).not.toContain(") AND v = ");
  });

  test("multi-value attribute keys are validated like single-value ones", () => {
    expect(() => {
      buildHistogramStatement({
        attributes: { "x') OR 1=1 --": ["v"] },
      });
    }).toThrow("Invalid facetKey");
  });

  test("attributeSearches rejects malicious keys and skips blank values", () => {
    expect(() => {
      buildHistogramStatement({
        attributeSearches: { "x') OR 1=1 --": "v" },
      });
    }).toThrow("Invalid facetKey");

    const statement: Statement = buildHistogramStatement({
      attributeSearches: { "url.host": "   " },
    });
    expect(statement.query).not.toContain("ILIKE");
  });

  describe("analytics builders", () => {
    const analyticsRequest: TraceAnalyticsRequest = {
      projectId: defaultRequest.projectId,
      startTime: defaultRequest.startTime,
      endTime: defaultRequest.endTime,
      bucketSizeInMinutes: 5,
      chartType: "timeseries",
      metric: "p50Duration",
    };

    test("timeseries groups by an attribute dimension with sanitized alias", () => {
      const statement: Statement = (
        TraceAggregationService as any
      ).buildAnalyticsTimeseriesStatement({
        ...analyticsRequest,
        groupBy: ["url.host"],
      });

      const query: string = normalizedQuery(statement);
      expect(query).toContain(
        "quantile(0.5)(durationUnixNano) / 1000000 AS val",
      );
      /*
       * The key is bound; the alias is written as text (as the logs builder
       * writes it): ClickHouse 24.8 refuses one bound as a parameter (#12724).
       */
      expect(query).toMatch(/attributes\[\{p\d+:String\}\] AS dim_0_url_host/);
      expect(query).toContain("mapContains(attributes, ");
      expect(query).toContain(" GROUP BY bucket, dim_0_url_host");
      expect(paramValues(statement)).toContain("url.host");
      expect(paramValues(statement)).not.toContain("dim_0_url_host");
    });

    test("timeseries caps series to pre-resolved top dimension values", () => {
      const statement: Statement = (
        TraceAggregationService as any
      ).buildAnalyticsTimeseriesStatement(
        {
          ...analyticsRequest,
          groupBy: ["url.host"],
        },
        ["torginol.starship.online", "daymotorsports.starship.online"],
      );

      const query: string = normalizedQuery(statement);
      expect(query).toMatch(/attributes\[\{p\d+:String\}\] IN \(/);
      expect(paramValues(statement)).toContainEqual([
        "torginol.starship.online",
        "daymotorsports.starship.online",
      ]);
    });

    test("timeseries groups by a top-level column without parameterization", () => {
      const statement: Statement = (
        TraceAggregationService as any
      ).buildAnalyticsTimeseriesStatement({
        ...analyticsRequest,
        metric: "count",
        groupBy: ["name"],
      });

      const query: string = normalizedQuery(statement);
      expect(query).toContain("count() AS val");
      // Under an alias of its own, never the column's name (#12543).
      expect(query).toContain(", toString(name) AS dim_0_name");
      expect(query).toContain(" GROUP BY bucket, dim_0_name");
    });

    test("top list ranks by the selected metric and returns counts", () => {
      const statement: Statement = (
        TraceAggregationService as any
      ).buildAnalyticsTopListStatement({
        ...analyticsRequest,
        metric: "errorCount",
        groupBy: ["url.host"],
        limit: 25,
      });

      const query: string = normalizedQuery(statement);
      expect(query).toContain("countIf(statusCode = 2) AS val");
      expect(query).toContain("count() AS cnt");
      expect(query).toContain(" GROUP BY dim ORDER BY val DESC LIMIT ");
      expect(paramValues(statement)).toContain(25);
    });

    test("table returns the full duration stat set per dimension", () => {
      const statement: Statement = (
        TraceAggregationService as any
      ).buildAnalyticsTableStatement({
        ...analyticsRequest,
        chartType: "table",
        groupBy: ["url.host"],
        spanNames: ["/Shipment/ShipShipment"],
      });

      const query: string = normalizedQuery(statement);
      expect(query).toContain("count() AS cnt");
      expect(query).toContain("countIf(statusCode = 2) AS err_cnt");
      expect(query).toContain("avg(durationUnixNano) / 1000000 AS avg_ms");
      expect(query).toContain(
        "quantile(0.5)(durationUnixNano) / 1000000 AS p50_ms",
      );
      expect(query).toContain(
        "quantile(0.9)(durationUnixNano) / 1000000 AS p90_ms",
      );
      expect(query).toContain(
        "quantile(0.95)(durationUnixNano) / 1000000 AS p95_ms",
      );
      expect(query).toContain(
        "quantile(0.99)(durationUnixNano) / 1000000 AS p99_ms",
      );
      expect(query).toContain("min(durationUnixNano) / 1000000 AS min_ms");
      expect(query).toContain("max(durationUnixNano) / 1000000 AS max_ms");
      expect(query).toContain(" AND name IN (");
      expect(query).toContain(" GROUP BY dim_0_url_host ORDER BY cnt DESC");
    });

    test("group-by rejects malicious dimension keys and >2 dimensions", () => {
      expect(() => {
        (TraceAggregationService as any).buildAnalyticsTimeseriesStatement({
          ...analyticsRequest,
          groupBy: ["x') AS v FROM system.tables --"],
        });
      }).toThrow("Invalid facetKey");

      expect(() => {
        (TraceAggregationService as any).buildAnalyticsTimeseriesStatement({
          ...analyticsRequest,
          groupBy: ["name", "kind", "statusCode"],
        });
      }).toThrow("groupBy supports at most 2 dimensions");
    });

    test("colliding attribute keys get distinct index-based aliases", () => {
      const statement: Statement = (
        TraceAggregationService as any
      ).buildAnalyticsTimeseriesStatement({
        ...analyticsRequest,
        groupBy: ["url.host", "url:host"],
      });

      const query: string = normalizedQuery(statement);
      expect(query).toContain(
        " GROUP BY bucket, dim_0_url_host, dim_1_url_host",
      );
      // Written as text, never bound (#12724).
      expect(query).toContain(" AS dim_0_url_host");
      expect(query).toContain(" AS dim_1_url_host");
      expect(paramValues(statement)).not.toContain("dim_0_url_host");
      expect(paramValues(statement)).not.toContain("dim_1_url_host");
    });

    test("Service dimension is restricted to telemetry-service spans", () => {
      const statement: Statement = (
        TraceAggregationService as any
      ).buildAnalyticsTableStatement({
        ...analyticsRequest,
        chartType: "table",
        groupBy: ["primaryEntityId"],
      });

      const query: string = normalizedQuery(statement);
      // Written so idx_service_type can skip (#12641).
      expect(query).toContain(
        " AND (assumeNotNull(primaryEntityType) IN ('', {p",
      );
      expect(query).toContain(" AND isNotNull(primaryEntityType))");
      expect(paramValues(statement)).toContain(ServiceType.OpenTelemetry);
    });

    test("a resource dimension is restricted to that resource type's spans", () => {
      const statement: Statement = (
        TraceAggregationService as any
      ).buildAnalyticsTableStatement({
        ...analyticsRequest,
        chartType: "table",
        groupBy: ["hostId"],
      });

      const query: string = normalizedQuery(statement);
      // Written so idx_service_type can skip (#12641).
      expect(query).toMatch(
        / AND assumeNotNull\(primaryEntityType\) = \{p\d+:String\}/,
      );
      expect(query).not.toMatch(/(?<!\()primaryEntityType = /);
      expect(paramValues(statement)).toContain(ServiceType.Host);
    });

    test("metric validation", () => {
      expect(TraceAggregationService.isValidAnalyticsMetric("count")).toBe(
        true,
      );
      expect(
        TraceAggregationService.isValidAnalyticsMetric("p95Duration"),
      ).toBe(true);
      expect(TraceAggregationService.isValidAnalyticsMetric("drop table")).toBe(
        false,
      );
      expect(TraceAggregationService.isValidAnalyticsMetric("__proto__")).toBe(
        false,
      );
    });
  });
});

/*
 * The traces volume chart zooms the same way the log one does (issue
 * #3914): a click on one bar asks for a window like 10:15 - 10:16, which
 * must draw one bar, not the 10:16 bar as well over a list that holds none
 * of its spans. The edges stay on the projection's toStartOfMinute key.
 */
describe("TraceAggregationService histogram window edges", () => {
  const buildHistogramStatement: (
    overrides?: Partial<HistogramRequest>,
  ) => Statement = (overrides: Partial<HistogramRequest> = {}): Statement => {
    return (TraceAggregationService as any).buildHistogramStatement({
      projectId: ObjectID.generate(),
      startTime: new Date("2026-09-17T10:15:00.000Z"),
      endTime: new Date("2026-09-17T10:16:00.000Z"),
      bucketSizeInMinutes: 1,
      ...overrides,
    });
  };

  const normalizedQuery: (statement: Statement) => string = (
    statement: Statement,
  ): string => {
    return statement.query.replace(/\s+/g, " ");
  };

  const END_PREDICATE: RegExp =
    /toStartOfMinute\(startTime\) < \{(p\d+):DateTime64\(9\)\}/;

  test("keeps only the minutes that start before the window ends", () => {
    const query: string = normalizedQuery(buildHistogramStatement());

    expect(query).toMatch(END_PREDICATE);
    expect(query).not.toMatch(
      /toStartOfMinute\(startTime\) <= toStartOfMinute\(/,
    );
  });

  test("binds the end with sub-second precision", () => {
    const statement: Statement = buildHistogramStatement({
      endTime: new Date("2026-09-17T10:16:00.500Z"),
    });
    const match: RegExpMatchArray | null =
      normalizedQuery(statement).match(END_PREDICATE);

    expect(match).not.toBeNull();
    expect(
      (statement.query_params as Record<string, unknown>)[match![1]!],
    ).toBe("2026-09-17 10:16:00.500000000");
  });

  test("still counts the whole minute the window starts in", () => {
    expect(normalizedQuery(buildHistogramStatement())).toMatch(
      /toStartOfMinute\(startTime\) >= toStartOfMinute\(\{p\d+:DateTime\}\)/,
    );
  });

  test("never filters the window on the raw startTime column", () => {
    const query: string = normalizedQuery(buildHistogramStatement());

    expect(query).not.toMatch(/[^(]\bstartTime\s*(<|>|<=|>=)\s/);
    expect(query).toContain("optimize_use_projections = 1");
  });
});
