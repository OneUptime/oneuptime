/**
 * @timezone UTC
 */
import { describe, expect, jest, test } from "@jest/globals";
import MetricAggregateFixture, {
  AggregateRequestShape,
  RawMetricPoint,
} from "./MetricAggregateFixture";

/*
 * #12713, PART 2: A KUBERNETES CLUSTER'S CONTROL PLANE AND SERVICE MESH
 * CHARTS DRAW WHAT THEIR WORDS SAY (KubernetesClusterMetricRead).
 *
 * Each chart read its metric over the cluster grouped by each series' whole
 * map, with no getSeries: every series was one zig-zag line, and a
 * counter's line was its running total. Now:
 *   - a gauge is a line each scrape target, named for it;
 *   - a counter is one exact line of the cluster's per-second rate, each
 *     series' rate taken on its own and then added up;
 *   - a histogram's `_sum` reads the histogram's base name (the receiver
 *     keeps no `_sum` metric), its count-weighted average.
 */

const mockFixture: MetricAggregateFixture = new MetricAggregateFixture();

jest.mock("../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      aggregate: (call: { aggregateBy: AggregateRequestShape }) => {
        return Promise.resolve(mockFixture.answer(call.aggregateBy));
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        const { default: ObjectIDType } = jest.requireActual(
          "../../../Types/ObjectID",
        ) as { default: new (id: string) => unknown };
        return new ObjectIDType("10000000-0000-4000-8000-000000012713");
      },
    },
  };
});

import { buildQuerySeries } from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/MetricCharts";
import MetricUtil from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/Metrics";
import {
  ClusterMetricRead,
  getClusterMetricKind,
  getClusterMetricRead,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/KubernetesClusterMetricRead";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import AggregationType from "../../../Types/BaseDatabase/AggregationType";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import MetricQueryConfigData from "../../../Types/Metrics/MetricQueryConfigData";

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");
const START: Date = new Date(NOW.getTime() - 30 * 60_000);
const CLUSTER: string = "prod-eu";

function target(instance: string): Record<string, string> {
  return {
    "resource.k8s.cluster.name": CLUSTER,
    "resource.service.name": "kube-apiserver",
    "resource.service.instance.id": instance,
    "resource.server.address": instance.split(":")[0]!,
    "resource.server.port": "6443",
    "resource.url.scheme": "https",
    "resource.oneuptime.agent.version": "0.165.4",
  };
}

// Two API servers, a sample every 30 seconds.
function datapoints(): Array<RawMetricPoint> {
  const points: Array<RawMetricPoint> = [];

  for (let step: number = 0; step < 60; step++) {
    const time: Date = new Date(START.getTime() + step * 30_000);

    for (const [instance, inFlight, perSecond] of [
      ["10.0.0.1:6443", 12, 10],
      ["10.0.0.2:6443", 30, 5],
    ] as Array<[string, number, number]>) {
      points.push({
        name: "apiserver_current_inflight_requests",
        time,
        value: inFlight,
        attributes: target(instance),
      });
      // A cumulative counter, per verb: its rate is `perSecond` in all.
      for (const [verb, share] of [
        ["GET", 0.6],
        ["LIST", 0.4],
      ] as Array<[string, number]>) {
        points.push({
          name: "apiserver_request_total",
          time,
          value: step * 30 * perSecond * share,
          attributes: { ...target(instance), verb, code: "200" },
        });
      }
    }
  }

  return points;
}

let nonce: number = 0;

async function drawn(
  config: MetricQueryConfigData,
): Promise<Record<string, Array<number>>> {
  const results: Array<AggregatedResult> = await MetricUtil.fetchResults({
    metricViewData: {
      queryConfigs: [config],
      formulaConfigs: [],
      startAndEndDate: new InBetween<Date>(START, NOW),
    },
    metricTypes: [],
    refreshNonce: ++nonce,
  });

  const lines: Record<string, Array<number>> = {};

  for (const series of buildQuerySeries(config, results[0]!)) {
    lines[series.seriesName] = series.data.map(
      (point: { x: Date; y: number }): number => {
        return Math.round(point.y * 1000) / 1000;
      },
    );
  }

  return lines;
}

function chart(
  metricName: string,
  aggregation: AggregationType,
  legend: string,
): MetricQueryConfigData {
  const read: ClusterMetricRead = getClusterMetricRead({
    metricName,
    aggregation,
    legend,
  });

  return {
    metricAliasData: {
      metricVariable: metricName,
      title: metricName,
      description: metricName,
      legend,
      legendUnit: "",
    },
    metricQueryData: {
      filterData: {
        metricName: read.metricName,
        attributes: { "resource.k8s.cluster.name": CLUSTER },
        aggegationType: read.aggregation,
        aggregateBy: {},
      },
      ...read.grouping,
    },
    ...read.drawing,
  };
}

describe("a cluster chart reads by the kind of metric it is", () => {
  test("the kind, from the metric's name", () => {
    expect(getClusterMetricKind("apiserver_request_total")).toBe("counter");
    expect(
      getClusterMetricKind("etcd_disk_wal_fsync_duration_seconds_sum"),
    ).toBe("histogram");
    expect(getClusterMetricKind("workqueue_depth")).toBe("gauge");
    expect(
      getClusterMetricRead({
        metricName: "apiserver_request_duration_seconds_sum",
        aggregation: AggregationType.Avg,
        legend: "Latency",
      }).metricName,
    ).toBe("apiserver_request_duration_seconds");
  });

  test("a gauge: a line each scrape target, named for it", async () => {
    mockFixture.points = datapoints();

    const lines: Record<string, Array<number>> = await drawn(
      chart(
        "apiserver_current_inflight_requests",
        AggregationType.Avg,
        "In flight",
      ),
    );

    expect(Object.keys(lines).sort()).toEqual([
      "10.0.0.1:6443",
      "10.0.0.2:6443",
    ]);
    expect(new Set(lines["10.0.0.1:6443"])).toEqual(new Set([12]));
    expect(new Set(lines["10.0.0.2:6443"])).toEqual(new Set([30]));
  });

  test("a counter: one exact line of the cluster's rate, not its running totals", async () => {
    mockFixture.points = datapoints();

    const lines: Record<string, Array<number>> = await drawn(
      chart("apiserver_request_total", AggregationType.Sum, "Requests"),
    );

    expect(Object.keys(lines)).toEqual(["Requests"]);
    // 10/s from one server and 5/s from the other, every minute.
    expect(new Set(lines["Requests"])).toEqual(new Set([15]));
  });
});
