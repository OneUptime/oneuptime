import Log from "../../../Models/AnalyticsModels/Log";
import Span from "../../../Models/AnalyticsModels/Span";
import { ExceptionAggregationService } from "../../../Server/Services/ExceptionAggregationService";
import LogService from "../../../Server/Services/LogService";
import { MetricAggregationService } from "../../../Server/Services/MetricAggregationService";
import { ProfileAggregationService } from "../../../Server/Services/ProfileAggregationService";
import ProfileService from "../../../Server/Services/ProfileService";
import RumProductAnalyticsSessionService from "../../../Server/Services/RumProductAnalyticsSessionService";
import SpanService from "../../../Server/Services/SpanService";
import { TraceAggregationService } from "../../../Server/Services/TraceAggregationService";
import { Results } from "../../../Server/Services/AnalyticsDatabaseService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import RumProductAnalyticsReadService from "../../../Server/Utils/RumProductAnalytics/RumProductAnalyticsReadService";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import Includes from "../../../Types/BaseDatabase/Includes";
import Search from "../../../Types/BaseDatabase/Search";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, describe, expect, test } from "@jest/globals";

const projectId: ObjectID = ObjectID.generate();
const serviceId: ObjectID = ObjectID.generate();
const startTime: Date = new Date("2026-10-01T10:00:00.000Z");
const endTime: Date = new Date("2026-10-01T11:00:00.000Z");

// An attribute's granules by the bloom filter alone (#12510).
const ATTRIBUTE_KEYS_HINT: string = "indexHint(hasAny(attributeKeys,";

function normalize(sql: string): string {
  return sql.replace(/\s+/g, " ").trim();
}

function captureStatements(
  service: { executeQuery: (statement: Statement) => Promise<Results> },
  rows: Array<JSONObject> = [],
): Array<Statement> {
  const captured: Array<Statement> = [];

  jest.spyOn(service as never, "executeQuery").mockImplementation(((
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

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Trace and Log projection definitions and count routing", () => {
  test("Span model defines proj_hist_by_minute_v2 with isEntrySpan and hasException", () => {
    const span: Span = new Span();
    const proj: Span["projections"][number] | undefined = span.projections.find(
      (p: Span["projections"][number]): boolean => {
        return p.name === "proj_hist_by_minute_v2";
      },
    );

    expect(proj).toBeDefined();
    expect(proj!.query).toContain("isEntrySpan");
    expect(proj!.query).toContain("hasException");
  });

  test("Log model defines proj_severity_histogram_v2 with primaryEntityId", () => {
    const log: Log = new Log();
    const proj: Log["projections"][number] | undefined = log.projections.find(
      (p: Log["projections"][number]): boolean => {
        return p.name === "proj_severity_histogram_v2";
      },
    );

    expect(proj).toBeDefined();
    expect(proj!.query).toContain("primaryEntityId");
    expect(proj!.query).toContain(
      "GROUP BY projectId, minute, primaryEntityId, severityText",
    );
  });

  test("SpanService non-exact count routes isEntrySpan and hasException filters through projection", () => {
    const statement: Statement = SpanService.toCountStatement({
      query: {
        projectId: projectId,
        startTime: new InBetween<Date>(startTime, endTime),
        isEntrySpan: true,
        hasException: true,
        primaryEntityId: new Includes([serviceId]),
      },
      props: { isRoot: true },
    });

    const sql: string = normalize(statement.query);
    expect(sql).toContain("optimize_use_projections = 1");
    expect(sql).toContain("toStartOfMinute(startTime)");
    expect(sql).toContain("isEntrySpan =");
    expect(sql).toContain("hasException =");
    expect(sql).not.toContain("retentionDate");
  });

  test("SpanService exact count or non-projection filters bypass projection", () => {
    const exactStatement: Statement = SpanService.toCountStatement({
      query: {
        projectId: projectId,
        startTime: new InBetween<Date>(startTime, endTime),
        isEntrySpan: true,
      },
      exact: true,
      props: { isRoot: true },
    });

    expect(exactStatement.query).not.toContain("optimize_use_projections");

    const filteredStatement: Statement = SpanService.toCountStatement({
      query: {
        projectId: projectId,
        startTime: new InBetween<Date>(startTime, endTime),
        name: new Search("checkout"),
      },
      props: { isRoot: true },
    });

    expect(filteredStatement.query).not.toContain("optimize_use_projections");
  });

  test("LogService non-exact count routes projectId + time + service + severity through proj_severity_histogram_v2", () => {
    const statement: Statement = LogService.toCountStatement({
      query: {
        projectId: projectId,
        time: new InBetween<Date>(startTime, endTime),
        primaryEntityId: new Includes([serviceId]),
        severityText: new Includes(["Error", "Fatal"]),
      },
      props: { isRoot: true },
    });

    const sql: string = normalize(statement.query);
    expect(sql).toContain("optimize_use_projections = 1");
    expect(sql).toContain("toStartOfInterval(time, INTERVAL 1 MINUTE)");
    expect(sql).toContain("primaryEntityId IN (");
    expect(sql).toContain("severityText IN (");
    expect(sql).not.toContain("retentionDate");
  });

  test("LogService exact count or body search bypasses projection", () => {
    const exactStatement: Statement = LogService.toCountStatement({
      query: {
        projectId: projectId,
        time: new InBetween<Date>(startTime, endTime),
      },
      exact: true,
      props: { isRoot: true },
    });

    expect(exactStatement.query).not.toContain("optimize_use_projections");

    const filteredStatement: Statement = LogService.toCountStatement({
      query: {
        projectId: projectId,
        time: new InBetween<Date>(startTime, endTime),
        body: new Search("timeout"),
      },
      props: { isRoot: true },
    });

    expect(filteredStatement.query).not.toContain("optimize_use_projections");
  });
});

describe("Skip-index predicates, timeseries caps, MV facets, approximate uniq, and RUM pre-filter", () => {
  test("TraceAggregationService getHasExceptionCounts and getEntrySpanCounts use projections without retention filter", async () => {
    const captured: Array<Statement> = captureStatements(SpanService, []);

    await TraceAggregationService.getHasExceptionCounts({
      projectId,
      startTime,
      endTime,
      facetKeys: [],
      entryOnly: true,
    });
    await TraceAggregationService.getEntrySpanCounts({
      projectId,
      startTime,
      endTime,
      facetKeys: [],
    });

    expect(captured).toHaveLength(2);
    for (const stmt of captured) {
      const sql: string = normalize(stmt.query);
      expect(sql).toContain("optimize_use_projections = 1");
      expect(sql).toContain("toStartOfMinute(startTime)");
      expect(sql).not.toContain("retentionDate");
    }
  });

  test("TraceAggregationService emits direct kind predicates (preserving idx_kind) and the attributeKeys index hint + timeseries cap", () => {
    const facetStmt: Statement = (
      TraceAggregationService as any
    ).buildFacetStatement({
      projectId,
      startTime,
      endTime,
      facetKey: "http.method",
      spanKinds: ["SPAN_KIND_SERVER"],
      excludedSpanKinds: ["SPAN_KIND_CLIENT"],
    });

    const facetSql: string = normalize(facetStmt.query);
    expect(facetSql).not.toContain("toString(kind)");
    expect(facetSql).toContain("AND kind IN (");
    expect(facetSql).toContain("AND kind NOT IN (");
    // The key's granules by the index alone, never every row's key array (#12510).
    expect(facetSql).not.toContain("has(attributeKeys,");
    expect(facetSql).toContain(ATTRIBUTE_KEYS_HINT);
    expect(facetSql.indexOf(ATTRIBUTE_KEYS_HINT)).toBeLessThan(
      facetSql.indexOf("mapContains(attributes,"),
    );

    const tsStmt: Statement = (
      TraceAggregationService as any
    ).buildAnalyticsTimeseriesStatement({
      projectId,
      startTime,
      endTime,
      bucketSizeInMinutes: 5,
      metric: "count",
      groupBy: ["name"],
    });

    expect(normalize(tsStmt.query)).toContain(
      "ORDER BY bucket ASC LIMIT 50000",
    );
  });

  test("MetricAggregationService routes simple name facets to MetricItemAggMV1m and prepends the attributeKeys index hint on attribute facets", () => {
    const nameStmt: Statement = (
      MetricAggregationService as any
    ).buildFacetStatement({
      projectId,
      startTime,
      endTime,
      facetKey: "name",
      serviceIds: [serviceId],
    });

    const nameSql: string = normalize(nameStmt.query);
    expect(nameSql).toContain("countMerge(valueCountState) AS cnt");
    expect(Object.values(nameStmt.query_params)).toContain(
      AnalyticsTableName.MetricItemAggMV1m,
    );

    const attrStmt: Statement = (
      MetricAggregationService as any
    ).buildFacetStatement({
      projectId,
      startTime,
      endTime,
      facetKey: "http.method",
    });

    const attrSql: string = normalize(attrStmt.query);
    expect(attrSql).not.toContain("has(attributeKeys,");
    expect(attrSql).toContain(ATTRIBUTE_KEYS_HINT);
    expect(attrSql.indexOf(ATTRIBUTE_KEYS_HINT)).toBeLessThan(
      attrSql.indexOf("mapContains(attributes,"),
    );
  });

  test("ExceptionAggregationService prepends the attributeKeys index hint before mapContains on attribute facets", () => {
    const stmt: Statement = (
      ExceptionAggregationService as any
    ).buildFacetStatement({
      projectId,
      startTime,
      endTime,
      facetKey: "http.route",
    });

    const sql: string = normalize(stmt.query);
    expect(sql).not.toContain("has(attributeKeys,");
    expect(sql).toContain(ATTRIBUTE_KEYS_HINT);
    expect(sql.indexOf(ATTRIBUTE_KEYS_HINT)).toBeLessThan(
      sql.indexOf("mapContains(attributes,"),
    );
  });

  test("ProfileAggregationService uses approximate uniq(profileId) instead of uniqExact", async () => {
    const captured: Array<Statement> = captureStatements(ProfileService, []);

    await ProfileAggregationService.getBreakdown({
      projectId,
      startTime,
      endTime,
      breakdownBy: "service",
      limit: 10,
    });

    expect(captured.length).toBeGreaterThan(0);
    expect(captured[0]!.query).toContain("uniq(profileId) AS profileCount");
    expect(captured[0]!.query).not.toContain("uniqExact(profileId)");
  });

  test("RumProductAnalyticsReadService peopleOfRange pre-filters knownBefore with in-range personKey GLOBAL IN", async () => {
    const captured: Array<Statement> = captureStatements(
      RumProductAnalyticsSessionService,
      [],
    );

    await RumProductAnalyticsReadService.getSummary({
      projectId,
      rumApplicationId: ObjectID.generate(),
      startTime,
      endTime,
      now: endTime,
      dormantAfterDays: 14,
    });

    const rangeSql: string = captured
      .map((s: Statement): string => {
        return normalize(s.query);
      })
      .find((sql: string): boolean => {
        return sql.includes("personKey GLOBAL IN");
      })!;

    expect(rangeSql).toBeDefined();
    expect(rangeSql).toContain("AND personKey GLOBAL IN (");
  });
});
