/**
 * @timezone UTC
 */
import { describe, expect, test } from "@jest/globals";

/*
 * "Convert to per-second rate" on a chart (MetricCharts.buildQuerySeries). A
 * counter stands at a total, and its rate is how fast that grows. The Sum
 * and the Count of a histogram are what was measured in each step of the
 * chart (AggregatedResult.measuredPer), and their rate is that amount over
 * the length of the step - not how much more it is than in the step before.
 */

import { buildQuerySeries } from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/MetricCharts";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import AggregationInterval from "../../../Types/BaseDatabase/AggregationInterval";
import AggregationType from "../../../Types/BaseDatabase/AggregationType";
import MetricQueryConfigData from "../../../Types/Metrics/MetricQueryConfigData";

const COUNT_PER_SECOND: MetricQueryConfigData = {
  metricAliasData: {
    metricVariable: "a",
    title: "Requests",
    description: "Requests",
    legend: "Requests",
    legendUnit: "req/s",
  },
  metricQueryData: {
    filterData: {
      metricName: "http.server.request.duration",
      aggegationType: AggregationType.Count,
      aggregateBy: {},
    },
  },
  transformAsRate: true,
};

function rates(result: AggregatedResult): Array<number> {
  return buildQuerySeries(COUNT_PER_SECOND, result)[0]!.data.map(
    (point: { y: number }): number => {
      return point.y;
    },
  );
}

function answer(
  starts: Array<string>,
  values: Array<number>,
  measuredPer?: AggregationInterval,
): AggregatedResult {
  return {
    data: starts.map((start: string, index: number) => {
      return { timestamp: start, value: values[index]! };
    }),
    measuredPer,
  } as unknown as AggregatedResult;
}

const MINUTES: Array<string> = [
  "2026-12-04T12:00:00.000Z",
  "2026-12-04T12:01:00.000Z",
  "2026-12-04T12:02:00.000Z",
];

describe("the per-second rate of a chart", () => {
  test("of what was measured in each step is that amount over the step's length", () => {
    expect(
      rates(answer(MINUTES, [120, 60, 0], AggregationInterval.Minute)),
    ).toEqual([2, 1, 0]);
    expect(
      rates(
        answer(
          ["2026-12-04T12:00:00.000Z", "2026-12-04T12:05:00.000Z"],
          [600, 300],
          AggregationInterval.FiveMinutes,
        ),
      ),
    ).toEqual([2, 1]);
  });

  test("divides a month by the days it has", () => {
    expect(
      rates(
        answer(
          ["2026-02-01T00:00:00.000Z", "2026-03-01T00:00:00.000Z"],
          [28 * 86_400, 31 * 86_400],
          AggregationInterval.Month,
        ),
      ),
    ).toEqual([1, 1]);
  });

  test("of a counter is still how fast its total grows", () => {
    expect(rates(answer(MINUTES, [1_000, 1_060, 1_180]))).toEqual([1, 2]);
  });
});
