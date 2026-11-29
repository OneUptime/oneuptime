/*
 * The evaluator's import chain pulls the native isolated-vm addon
 * (MonitorCriteriaEvaluator → VMAPI → VMRunner). Nothing here touches the
 * sandbox, so the module is stubbed before anything imports it.
 */
jest.mock("isolated-vm", () => {
  return {};
});

import MetricMonitorCriteria from "../../../../../Server/Utils/Monitor/Criteria/MetricMonitorCriteria";
import AggregateModel from "../../../../../Types/BaseDatabase/AggregatedModel";
import InBetween from "../../../../../Types/BaseDatabase/InBetween";
import MetricQueryConfigData from "../../../../../Types/Metrics/MetricQueryConfigData";
import MetricsViewConfig from "../../../../../Types/Metrics/MetricsViewConfig";
import {
  CheckOn,
  CriteriaFilter,
  EvaluateOverTimeType,
  FilterType,
  NoDataPolicy,
} from "../../../../../Types/Monitor/CriteriaFilter";
import MetricMonitorResponse from "../../../../../Types/Monitor/MetricMonitor/MetricMonitorResponse";
import MonitorCriteria from "../../../../../Types/Monitor/MonitorCriteria";
import MonitorStep from "../../../../../Types/Monitor/MonitorStep";
import ObjectID from "../../../../../Types/ObjectID";
import RollingTime from "../../../../../Types/RollingTime/RollingTime";
import RollingTimeUtil from "../../../../../Types/RollingTime/RollingTimeUtil";
import { describe, expect, jest, test } from "@jest/globals";

/*
 * A BUCKET WITH NO VALUE IS NO DATA POINT OF A METRICS MONITOR'S WINDOW
 * (#11647).
 *
 * A metric read hands the monitor one value a bucket, and a bucket's value
 * can be none: a Min or Max of points with nothing to take it from, and -
 * before reads left them out - a bucket that held only stale markers. The
 * comparison read it as 0, so "Min < 1" (a template's "host offline") fired
 * on a window whose only bucket had no value. Now such buckets are no data
 * points: a window of nothing else is no data, and the criteria's no-data
 * policy decides - ignored, triggered, or read as 0 as it asks.
 */

const MINUTE: number = 60_000;

const NOW: Date = new Date(Date.UTC(2026, 10, 29, 12, 5, 0));
const WINDOW: InBetween<Date> = RollingTimeUtil.convertToStartAndEndDate(
  RollingTime.Past5Minutes,
  NOW,
);

const query: MetricQueryConfigData = {
  metricAliasData: {
    metricVariable: "running",
    title: "running",
    description: undefined,
    legend: undefined,
    legendUnit: undefined,
  },
  metricQueryData: {
    filterData: {
      metricName: "xcp_ng.host.running",
      attributes: { "resource.xcp_ng.pool.id": "p1" },
    },
  },
} as MetricQueryConfigData;

const viewConfig: MetricsViewConfig = {
  queryConfigs: [query],
  formulaConfigs: [],
};

// One bucket a minute from the window's start; null is a bucket with no value.
function buckets(values: Array<number | null>): Array<AggregateModel> {
  return values.map((value: number | null, index: number): AggregateModel => {
    return {
      timestamp: new Date(WINDOW.startValue.getTime() + index * MINUTE),
      value: value,
    } as unknown as AggregateModel;
  });
}

function stepOf(): MonitorStep {
  const step: MonitorStep = new MonitorStep();
  const monitorCriteria: MonitorCriteria = new MonitorCriteria();
  monitorCriteria.data = { monitorCriteriaInstanceArray: [] };
  step.data!.metricMonitor = {
    metricViewConfig: viewConfig,
    rollingTime: RollingTime.Past5Minutes,
  };
  step.data!.monitorCriteria = monitorCriteria;
  return step;
}

function responseOf(values: Array<number | null>): MetricMonitorResponse {
  return {
    projectId: ObjectID.generate(),
    monitorId: ObjectID.generate(),
    metricViewConfig: viewConfig,
    startAndEndDate: WINDOW,
    metricResult: [{ data: buckets(values) }],
  } as MetricMonitorResponse;
}

function lessThanOne(data: {
  evaluation: EvaluateOverTimeType;
  onNoDataPolicy?: NoDataPolicy | undefined;
}): CriteriaFilter {
  return {
    checkOn: CheckOn.MetricValue,
    filterType: FilterType.LessThan,
    value: 1,
    metricMonitorOptions: {
      metricAlias: "running",
      metricAggregationType: data.evaluation,
      ...(data.onNoDataPolicy ? { onNoDataPolicy: data.onNoDataPolicy } : {}),
    },
  };
}

async function judge(
  filter: CriteriaFilter,
  values: Array<number | null>,
): Promise<string | null> {
  return MetricMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
    dataToProcess: responseOf(values),
    monitorStep: stepOf(),
    criteriaFilter: filter,
  });
}

const EVALUATIONS: Array<EvaluateOverTimeType> = [
  EvaluateOverTimeType.MunimumValue,
  EvaluateOverTimeType.MaximumValue,
  EvaluateOverTimeType.Average,
  EvaluateOverTimeType.Sum,
  EvaluateOverTimeType.AnyValue,
];

describe("A Metrics monitor and buckets with no value", () => {
  test.each(EVALUATIONS)(
    "%s < 1 over a window of only valueless buckets does not fire: it read them as 0",
    async (evaluation: EvaluateOverTimeType) => {
      expect(await judge(lessThanOne({ evaluation }), [null, null])).toBeNull();
    },
  );

  test("a window of only valueless buckets is no data: the Trigger policy fires, as on an empty window", async () => {
    const rootCause: string | null = await judge(
      lessThanOne({
        evaluation: EvaluateOverTimeType.MunimumValue,
        onNoDataPolicy: NoDataPolicy.Trigger,
      }),
      [null, null],
    );

    expect(rootCause).toContain("No data received");
    expect(rootCause).toContain("triggering per no-data policy");
  });

  test("and the Treat As Zero policy reads it as 0, as it asks", async () => {
    expect(
      await judge(
        lessThanOne({
          evaluation: EvaluateOverTimeType.MunimumValue,
          onNoDataPolicy: NoDataPolicy.TreatAsZero,
        }),
        [null],
      ),
    ).not.toBeNull();
  });

  test("Min < 1 over a running host's buckets, one of them valueless, reads 1: no alert", async () => {
    expect(
      await judge(
        lessThanOne({ evaluation: EvaluateOverTimeType.MunimumValue }),
        [1, null, 1],
      ),
    ).toBeNull();
  });

  test("a host that reads 0 still fires, valueless buckets beside it or not", async () => {
    const rootCause: string | null = await judge(
      lessThanOne({ evaluation: EvaluateOverTimeType.MunimumValue }),
      [0, null],
    );

    expect(rootCause).not.toBeNull();
    expect(rootCause).toContain("0");
  });

  test("an anomaly criteria finds no data point in valueless buckets either: it waits, as on an empty window", async () => {
    const rootCause: string | null = await judge(
      {
        checkOn: CheckOn.MetricValue,
        filterType: FilterType.Anomalous,
        metricMonitorOptions: {
          metricAlias: "running",
          metricAggregationType: EvaluateOverTimeType.MunimumValue,
        },
      } as CriteriaFilter,
      [null, null],
    );

    expect(rootCause).toBeNull();
  });
});
