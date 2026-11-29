import "../TestingUtils/Init";
import { MetricService } from "../../../Server/Services/MetricService";
import LogService from "../../../Server/Services/LogService";
import AggregateBy from "../../../Server/Types/AnalyticsDatabase/AggregateBy";
import Query from "../../../Server/Types/AnalyticsDatabase/Query";
import { METRIC_ROLLUP_ROWS_FROM_RAW_ROWS } from "../../../Server/Utils/AnalyticsDatabase/MetricRollupStates";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import Log from "../../../Models/AnalyticsModels/Log";
import Metric from "../../../Models/AnalyticsModels/Metric";
import { getMetricRowHasRecordedValueSql } from "../../../Types/AnalyticsDatabase/MetricRecordedValue";
import AggregationInterval from "../../../Types/BaseDatabase/AggregationInterval";
import AggregationType from "../../../Types/BaseDatabase/AggregationType";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import TelemetryCheckWindow from "../../../Types/Monitor/TelemetryCheckWindow";
import ObjectID from "../../../Types/ObjectID";
import { beforeEach, describe, expect, test } from "@jest/globals";

/*
 * EVERY READ OF THE RAW METRIC ROWS LEAVES A STALE MARKER OUT (#11647).
 *
 * A stale marker - OTLP NO_RECORDED_VALUE, stored as a row with no value and
 * no count - ends its series. Read as a row, a bucket holding only markers
 * read 0 for Avg, Sum and Count and NULL for Min and Max, and a monitor
 * compared NULL as 0. These pin that every statement MetricService builds
 * over the raw table holds its rows to the condition (MetricRecordedValue),
 * through one hook (getReadFilter): the aggregates of every kind, the
 * Top-K ranking, the percentile fanouts, a split rollup read's raw edges,
 * readSeriesArrivals, and the base class's finds and counts. A read of a
 * rollup keeps the retention filter alone - a rollup has no value column,
 * and its view left the markers out - and other models' reads are as they
 * were. MetricServiceStaleMarkersClickhouse runs them against a real
 * ClickHouse.
 */

const projectId: ObjectID = ObjectID.generate();
const serviceId: ObjectID = ObjectID.generate();

// The condition, named through the table: what every raw read appends.
const QUALIFIED: string = getMetricRowHasRecordedValueSql("MetricItemV3");

function countOf(text: string, part: string): number {
  return text.split(part).length - 1;
}

// The statement with its spaces collapsed.
function flat(statement: Statement): string {
  return statement.query.split(/\s+/).join(" ").trim();
}

describe("MetricService's reads of the raw rows and stale markers", () => {
  let service: MetricService;

  beforeEach(() => {
    service = new MetricService();
  });

  // A chart's range: both ends held, a rollup may serve it whole.
  const chartRange: InBetween<Date> = new InBetween<Date>(
    new Date("2026-11-29T10:00:00.000Z"),
    new Date("2026-11-29T11:00:00.000Z"),
  );

  function aggregateBy(data: {
    aggregationType?: AggregationType;
    aggregateColumnName?: string;
    time?: InBetween<Date>;
    attributes?: Record<string, string>;
    groupByAttributeKeys?: Array<string>;
    topK?: AggregateBy<Metric>["topK"];
    aggregationInterval?: AggregationInterval;
    name?: string;
  }): AggregateBy<Metric> {
    const time: InBetween<Date> = data.time || chartRange;

    return {
      query: {
        projectId: projectId,
        name: data.name || "system.cpu.utilization",
        time: time,
        ...(data.attributes ? { attributes: data.attributes } : {}),
      } as AggregateBy<Metric>["query"],
      aggregationType: data.aggregationType || AggregationType.Avg,
      aggregateColumnName: (data.aggregateColumnName ||
        "value") as AggregateBy<Metric>["aggregateColumnName"],
      aggregationTimestampColumnName: "time",
      startTimestamp: new Date(time.startValue),
      endTimestamp: new Date(time.endValue),
      limit: 10000,
      skip: 0,
      sort: { time: SortOrder.Ascending } as AggregateBy<Metric>["sort"],
      props: { isRoot: true },
      ...(data.groupByAttributeKeys
        ? { groupByAttributeKeys: data.groupByAttributeKeys }
        : {}),
      ...(data.topK ? { topK: data.topK } : {}),
      ...(data.aggregationInterval
        ? { aggregationInterval: data.aggregationInterval }
        : {}),
    };
  }

  function aggregateSql(data: Parameters<typeof aggregateBy>[0]): string {
    return flat(service.toAggregateStatement(aggregateBy(data)).statement);
  }

  test("the condition is a value or a count, named through the table", () => {
    expect(QUALIFIED).toBe(
      "(isNotNull(MetricItemV3.value) OR isNotNull(MetricItemV3.count))",
    );
  });

  describe("a monitor's or a chart's aggregate over the raw rows", () => {
    test.each([
      AggregationType.Avg,
      AggregationType.Sum,
      AggregationType.Count,
      AggregationType.Min,
      AggregationType.Max,
    ])(
      "%s over a metric filtered by an attribute holds its rows to the condition, after the retention filter",
      (aggregationType: AggregationType) => {
        const sql: string = aggregateSql({
          aggregationType,
          attributes: { "resource.k8s.pod.name": "checkout-1" },
        });

        expect(sql).toContain(`FROM oneuptime.MetricItemV3 WHERE TRUE `);
        expect(sql).toContain(` AND retentionDate >= now() AND ${QUALIFIED}`);
        expect(countOf(sql, QUALIFIED)).toBe(1);
        expect(sql).not.toContain("AggMV");
      },
    );

    test("the SELECT names its aggregate `value`, so the condition's columns are named through the table", () => {
      const sql: string = aggregateSql({
        attributes: { "resource.k8s.pod.name": "checkout-1" },
      });

      expect(sql).toContain(" as value, ");
      // A bare `value` in this WHERE would be the aggregate, which a WHERE cannot hold.
      expect(sql).not.toContain("(isNotNull(value) OR isNotNull(count))");
      expect(sql).toContain(QUALIFIED);
    });

    test("grouped by attribute keys, the rows are held to it one level down, where the keys are taken", () => {
      const sql: string = aggregateSql({
        groupByAttributeKeys: ["resource.k8s.pod.name"],
      });

      expect(sql).toContain(
        "AS __attr_grp_0 FROM oneuptime.MetricItemV3 WHERE TRUE",
      );
      expect(countOf(sql, QUALIFIED)).toBe(1);
    });

    test("Top-K ranks the groups, and counts them, in a single pass over the same rows", () => {
      const sql: string = aggregateSql({
        groupByAttributeKeys: ["resource.k8s.pod.name"],
        topK: { count: 5, rankBy: "max" },
      });

      // Single-pass window ranking: one scan of MetricItemV3 instead of three.
      expect(sql).not.toContain("GLOBAL IN (SELECT");
      expect(sql).toContain("dense_rank() OVER");
      expect(sql).toContain("AS __total_groups");
      expect(countOf(sql, QUALIFIED)).toBe(1);
    });

    test.each([AggregationType.P50, AggregationType.P95, AggregationType.P99])(
      "%s fans only rows with a reading out: a marker was a sample of 0, weighted 1",
      (aggregationType: AggregationType) => {
        const sql: string = aggregateSql({
          aggregationType,
          attributes: { "resource.k8s.pod.name": "checkout-1" },
        });

        expect(sql).toContain("quantileExactWeighted");
        expect(sql).toContain(
          "[tuple(toFloat64(coalesce(value, sum, 0)), 1.0)]",
        );
        expect(sql).toContain(` AND retentionDate >= now() AND ${QUALIFIED}`);
      },
    );

    test("a Total over the raw rows holds them to it too", () => {
      const sql: string = aggregateSql({
        aggregationType: AggregationType.Count,
        attributes: { "resource.k8s.pod.name": "checkout-1" },
        aggregationInterval: AggregationInterval.Total,
      });

      expect(sql).toContain(QUALIFIED);
      expect(sql).toContain("HAVING count() > 0");
    });

    test("an aggregate of another column, through the base builder, holds its rows to it, named through the table", () => {
      const sql: string = aggregateSql({
        aggregationType: AggregationType.Sum,
        aggregateColumnName: "count",
        attributes: { "resource.k8s.pod.name": "checkout-1" },
      });

      expect(sql).toContain("as count");
      expect(sql).toContain(` AND retentionDate >= now() AND ${QUALIFIED}`);
    });
  });

  describe("a read a rollup serves", () => {
    test("an ungrouped chart's read of the minute rollup keeps the retention filter alone: the rollup has no value", () => {
      const sql: string = aggregateSql({});

      expect(sql).toMatch(/FROM \S+\.MetricItemAggMV1m WHERE bucketTime/);
      expect(sql).toContain("AND retentionDate >= now()");
      expect(sql).not.toContain("isNotNull(");
    });

    test("a host's chart, read from the host's rollup, too", () => {
      const sql: string = aggregateSql({
        attributes: { "resource.host.name": "web-1" },
      });

      expect(sql).toContain("MetricItemAggMV1mByHostV2");
      expect(sql).not.toContain("isNotNull(");
    });

    test("a long check's window: its whole minutes from the rollup, its raw edges held to the rows the views roll up", () => {
      const sql: string = aggregateSql({
        time: TelemetryCheckWindow.ofSeconds(
          3600,
          new Date("2026-11-29T11:00:07.123Z"),
        ),
      });

      const [rollupPart, ...edges] = sql.split(" UNION ALL ");

      // Both edges, and never the rollup's own rows.
      expect(edges).toHaveLength(2);
      for (const edge of edges) {
        expect(edge).toMatch(/FROM \S+\.MetricItemV3 WHERE TRUE /);
        expect(edge).toContain(
          ` AND retentionDate >= now() AND ${METRIC_ROLLUP_ROWS_FROM_RAW_ROWS}`,
        );
      }
      expect(rollupPart).toMatch(
        /FROM \S+\.MetricItemAggMV1m WHERE bucketTime >= .* AND retentionDate >= now\(\)/,
      );
      expect(rollupPart).not.toContain("isNotNull(");
    });
  });

  test("readSeriesArrivals counts only rows with a reading as arrivals", () => {
    const sql: string = flat(
      service.toSeriesArrivalsStatement({
        query: {
          projectId: projectId,
          name: "xcp_pool_connected",
          time: chartRange,
        } as Query<Metric>,
        attributeGroupKeys: ["pool_id"],
        limit: 100,
      }),
    );

    expect(sql).toContain(`FROM oneuptime.MetricItemV3 WHERE TRUE `);
    expect(sql).toContain(` AND retentionDate >= now() AND ${QUALIFIED}`);
    expect(countOf(sql, QUALIFIED)).toBe(1);
  });

  describe("the base class's reads of the raw rows", () => {
    const query: Query<Metric> = {
      projectId: projectId,
      primaryEntityId: serviceId,
      name: "k8s.deployment.available",
      time: chartRange,
    } as Query<Metric>;

    test("a find - an export, an API list, the worker's scans - leaves markers out", () => {
      const sql: string = flat(
        service.toFindStatement({
          query,
          select: { value: true, time: true, attributes: true },
          sort: { time: SortOrder.Descending },
          limit: 100,
          skip: 0,
          props: { isRoot: true },
        } as never).statement,
      );

      expect(sql).toContain(` AND retentionDate >= now() AND ${QUALIFIED}`);
    });

    test("a count names its result `count`: the condition's columns are named through the table", () => {
      const sql: string = flat(
        service.toCountStatement({
          query,
          props: { isRoot: true },
        } as never),
      );

      expect(sql).toContain(") as count");
      expect(sql).toContain(` AND retentionDate >= now() AND ${QUALIFIED}`);
    });

    test("an exists - whether a resource still reports - leaves markers out", () => {
      const sql: string = flat(
        service.toExistsStatement({
          query,
          props: { isRoot: true },
        } as never),
      );

      expect(sql).toContain(` AND retentionDate >= now() AND ${QUALIFIED}`);
    });

    test("a distinct count of non-empty values names its result `count` too", () => {
      const sql: string = flat(
        service.toCountDistinctNonEmptyStatement({
          query,
          expression: "attributes['resource.k8s.pod.name']",
        } as never),
      );

      expect(sql).toContain("AS count");
      expect(sql).toContain(QUALIFIED);
    });
  });

  test("another model's reads are as they were: the retention filter alone", () => {
    const sql: string = flat(
      LogService.toFindStatement({
        query: { projectId: projectId } as Query<Log>,
        select: { body: true, time: true },
        sort: { time: SortOrder.Descending },
        limit: 10,
        skip: 0,
        props: { isRoot: true },
      } as never).statement,
    );

    expect(sql).toContain("AND retentionDate >= now()");
    expect(sql).not.toContain("isNotNull(");
  });
});
