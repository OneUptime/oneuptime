import { readPage } from "./DocsContentSupport";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Metric from "Common/Models/AnalyticsModels/Metric";
import MetricBaselineHourly from "Common/Models/AnalyticsModels/MetricBaselineHourly";
import MetricItemAggMV1m from "Common/Models/AnalyticsModels/MetricItemAggMV1m";
import MetricItemAggMV1mByContainer from "Common/Models/AnalyticsModels/MetricItemAggMV1mByContainer";
import MetricItemAggMV1mByHostV2 from "Common/Models/AnalyticsModels/MetricItemAggMV1mByHostV2";
import MetricItemAggMV1mByK8sCluster from "Common/Models/AnalyticsModels/MetricItemAggMV1mByK8sCluster";
import MetricItemAggMV1mByService from "Common/Models/AnalyticsModels/MetricItemAggMV1mByService";
import MetricService from "Common/Server/Services/MetricService";
import AggregateBy from "Common/Server/Types/AnalyticsDatabase/AggregateBy";
import { METRIC_ROLLUP_ROWS_FROM_RAW_ROWS } from "Common/Server/Utils/AnalyticsDatabase/MetricRollupStates";
import CompareCriteria from "Common/Server/Utils/Monitor/Criteria/CompareCriteria";
import {
  METRIC_ROW_HAS_RECORDED_VALUE_SQL,
  getMetricRowHasRecordedValueSql,
} from "Common/Types/AnalyticsDatabase/MetricRecordedValue";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import {
  CheckOn,
  CriteriaFilter,
  EvaluateOverTimeType,
  FilterType,
} from "Common/Types/Monitor/CriteriaFilter";
import ObjectID from "Common/Types/ObjectID";
import PromQLEngine, {
  PROMQL_DEFAULT_LOOKBACK_DELTA_MS,
} from "Common/Utils/PromQL/PromQLEngine";
import {
  PromQLQueryResult,
  PromQLResultType,
  PromQLSeries,
  PromQLSeriesSource,
} from "Common/Utils/PromQL/PromQLEngineTypes";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT THE DOCS SAY OF A STALE MARKER IS WHAT THE PRODUCT DOES (#11647).
 *
 * Three pages say how a series a collector marked stale - its scrape
 * failed, or the series is gone - reads: monitor/metrics-monitor (a series
 * that ends is no data, never a value of 0), telemetry/promql (a series
 * ends where it is marked stale, its last value does not stand for the
 * five-minute lookback) and telemetry/metrics-explorer (a chart shows a gap
 * there, never a 0). Each statement is held here to the code that makes it
 * true. Every language's copy is held to the English page's shape by the
 * docs translation suites.
 */

const MONITOR: string = readPage("en", "monitor/metrics-monitor");
const PROMQL: string = readPage("en", "telemetry/promql");
const EXPLORER: string = readPage("en", "telemetry/metrics-explorer");

const PROJECT: ObjectID = ObjectID.generate();

// A chart's or a monitor's read of one pod's metric: the raw rows.
function podRead(aggregationType: AggregationType): string {
  const time: InBetween<Date> = new InBetween<Date>(
    new Date("2026-11-29T10:00:00.000Z"),
    new Date("2026-11-29T11:00:00.000Z"),
  );

  return MetricService.toAggregateStatement({
    query: {
      projectId: PROJECT,
      name: "k8s.pod.cpu.utilization",
      time: time,
      attributes: { "resource.k8s.pod.name": "checkout-1" },
    },
    aggregationType: aggregationType,
    aggregateColumnName: "value",
    aggregationTimestampColumnName: "time",
    startTimestamp: time.startValue,
    endTimestamp: time.endValue,
    limit: 1000,
    skip: 0,
    sort: { time: SortOrder.Ascending },
    props: { isRoot: true },
  } as unknown as AggregateBy<Metric>).statement.query;
}

describe("monitor/metrics-monitor: a series that ends is no data", () => {
  test("the page says it", () => {
    expect(MONITOR).toContain("- **A series that ends is no data.**");
    expect(MONITOR).toContain("A marker is never a value of 0");
  });

  test("a stale marker is a row with no value and no count, and every read of the raw rows leaves it out", () => {
    expect(METRIC_ROW_HAS_RECORDED_VALUE_SQL).toBe(
      "(isNotNull(value) OR isNotNull(count))",
    );

    for (const aggregationType of [
      AggregationType.Avg,
      AggregationType.Min,
      AggregationType.Count,
      AggregationType.P95,
    ]) {
      expect(podRead(aggregationType)).toContain(
        getMetricRowHasRecordedValueSql("MetricItemV3"),
      );
    }
  });

  test("and every rollup's view rolls up only the rows that hold a reading", () => {
    for (const modelType of [
      MetricItemAggMV1m,
      MetricItemAggMV1mByHostV2,
      MetricItemAggMV1mByK8sCluster,
      MetricItemAggMV1mByContainer,
      MetricItemAggMV1mByService,
      MetricBaselineHourly,
    ] as Array<{ new (): AnalyticsBaseModel }>) {
      expect(new modelType().materializedViews[0]!.query).toContain(
        METRIC_ROLLUP_ROWS_FROM_RAW_ROWS,
      );
    }
  });

  test("a rule that alerts below a threshold never fires on a value that is no reading", () => {
    const below: CriteriaFilter = {
      checkOn: CheckOn.MetricValue,
      filterType: FilterType.LessThan,
      value: 1,
      metricMonitorOptions: {
        metricAlias: "a",
        metricAggregationType: EvaluateOverTimeType.MunimumValue,
      },
    } as CriteriaFilter;

    expect(
      CompareCriteria.compareCriteriaNumbers({
        value: [null as unknown as number],
        threshold: 1,
        criteriaFilter: below,
      }),
    ).toBeNull();
    expect(
      CompareCriteria.compareCriteriaNumbers({
        value: [0],
        threshold: 1,
        criteriaFilter: below,
      }),
    ).not.toBeNull();
  });
});

describe("telemetry/promql: a series ends where it is marked stale", () => {
  test("the page says it, with the lookback the engine keeps", () => {
    expect(PROMQL).toContain("- **A series ends where it is marked stale**");
    expect(PROMQL).toContain("five-minute lookback");
    expect(PROMQL_DEFAULT_LOOKBACK_DELTA_MS).toBe(5 * 60 * 1000);
  });

  test("a selector finds nothing of a series from its marker to its next sample, and a range reads its samples", async () => {
    // A sample at 300 s and a marker at 330 s.
    const source: PromQLSeriesSource = {
      select: async (): Promise<Array<PromQLSeries>> => {
        return [
          {
            labels: { __name__: "up", pod: "a" },
            timestampsMs: [240000, 300000],
            values: [1, 1],
            staleTimestampsMs: [330000],
          },
        ];
      },
    };
    const engine: PromQLEngine = new PromQLEngine(source);

    const after: PromQLQueryResult = await engine.instantQuery("up", 360000);
    const before: PromQLQueryResult = await engine.instantQuery("up", 320000);
    const range: PromQLQueryResult = await engine.instantQuery(
      "count_over_time(up[5m])",
      360000,
    );

    expect(after).toEqual({ resultType: PromQLResultType.Vector, samples: [] });
    expect(
      before.resultType === PromQLResultType.Vector ? before.samples.length : 0,
    ).toBe(1);
    expect(
      range.resultType === PromQLResultType.Vector
        ? range.samples[0]?.value
        : undefined,
    ).toBe(2);
  });
});

describe("telemetry/metrics-explorer: a chart shows a gap, never a 0", () => {
  test("the page says it", () => {
    expect(EXPLORER).toContain("A chart shows a gap there, never a 0");
  });

  test("a chart's read leaves the marker out, so its bucket is not drawn", () => {
    expect(podRead(AggregationType.Avg)).toContain(
      getMetricRowHasRecordedValueSql("MetricItemV3"),
    );
  });
});
