import MetricMonitorCriteria, {
  IsCriteriaInEffect,
  MetricSeriesEvaluationResult,
} from "../../../../../Server/Utils/Monitor/Criteria/MetricMonitorCriteria";
import MonitorCriteriaMessageBuilder from "../../../../../Server/Utils/Monitor/MonitorCriteriaMessageBuilder";
import DataToProcess from "../../../../../Server/Utils/Monitor/DataToProcess";
import Monitor from "../../../../../Models/DatabaseModels/Monitor";
import AggregateModel from "../../../../../Types/BaseDatabase/AggregatedModel";
import AggregatedResult from "../../../../../Types/BaseDatabase/AggregatedResult";
import InBetween from "../../../../../Types/BaseDatabase/InBetween";
import { JSONObject } from "../../../../../Types/JSON";
import MetricFormulaConfigData from "../../../../../Types/Metrics/MetricFormulaConfigData";
import MetricQueryConfigData from "../../../../../Types/Metrics/MetricQueryConfigData";
import MetricsViewConfig from "../../../../../Types/Metrics/MetricsViewConfig";
import {
  CheckOn,
  CriteriaFilter,
  EvaluateOverTimeType,
  FilterType,
  NoDataPolicy,
} from "../../../../../Types/Monitor/CriteriaFilter";
import {
  KubernetesAlertTemplate,
  getKubernetesAlertTemplateById,
} from "../../../../../Types/Monitor/KubernetesAlertTemplates";
import MetricMonitorResponse from "../../../../../Types/Monitor/MetricMonitor/MetricMonitorResponse";
import MetricSeriesResult from "../../../../../Types/Monitor/MetricMonitor/MetricSeriesResult";
import MonitorCriteriaInstance from "../../../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../../../Types/Monitor/MonitorStep";
import MonitorType from "../../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../../Types/ObjectID";
import RollingTime from "../../../../../Types/RollingTime/RollingTime";
import RollingTimeUtil from "../../../../../Types/RollingTime/RollingTimeUtil";
import MetricFormulaEvaluator from "../../../../../Utils/Metrics/MetricFormulaEvaluator";
import MetricSeriesFingerprint from "../../../../../Utils/Metrics/MetricSeriesFingerprint";
import { describe, expect, test } from "@jest/globals";

/*
 * Issue #4793. A Kubernetes "Deployment Replica Mismatch" monitor (Past 15
 * Minutes, All Values, replica_shortfall = desired - available > 0, grouped
 * by namespace and deployment) opened an alert 73 seconds after a brand-new
 * deployment fell short:
 *
 *   "Deployment Replica Shortfall was 1 in 1 reading, above the 0 threshold."
 *
 * "All Values over the past 15 minutes" says the condition held for the
 * whole 15 minutes. These are the customer's monitor - the shipped template
 * itself - and data shaped as the worker hands it over: one bucket a
 * minute per query, per deployment, and the formula worked out from them.
 * The window is the worker's own, ending at a fixed time; nothing here
 * reads the clock.
 */

const MINUTE: number = 60_000;

// The check that is evaluated: 12:15:30, so the window starts at 12:00:30.
const NOW: Date = new Date(Date.UTC(2026, 9, 16, 12, 15, 30));
const WINDOW: InBetween<Date> = RollingTimeUtil.convertToStartAndEndDate(
  RollingTime.Past15Minutes,
  NOW,
);

const NAMESPACE_KEY: string = "resource.k8s.namespace.name";
const DEPLOYMENT_KEY: string = "resource.k8s.deployment.name";

const template: KubernetesAlertTemplate = getKubernetesAlertTemplateById(
  "k8s-deployment-replica-mismatch",
)!;

const step: MonitorStep = template.getMonitorStep({
  clusterIdentifier: "prod",
  onlineMonitorStatusId: ObjectID.generate(),
  offlineMonitorStatusId: ObjectID.generate(),
  defaultIncidentSeverityId: ObjectID.generate(),
  defaultAlertSeverityId: ObjectID.generate(),
  monitorName: "Replica Mismatch",
});

const viewConfig: MetricsViewConfig = MonitorStep.getMetricsViewConfig(step)!;

const criteria: Array<MonitorCriteriaInstance> =
  step.data!.monitorCriteria.data!.monitorCriteriaInstanceArray;

// replica_shortfall > 0, All Values: the shipped firing filter.
const unhealthyFilter: CriteriaFilter = criteria[0]!.data!.filters[0]!;
// replica_shortfall <= 0, All Values: the shipped recovery filter.
const healthyFilter: CriteriaFilter = criteria[1]!.data!.filters[0]!;

// A copy, so a test can set what the shipped filter does not.
function filter(overrides: Partial<CriteriaFilter> = {}): CriteriaFilter {
  return {
    ...JSON.parse(JSON.stringify(unhealthyFilter)),
    ...overrides,
  } as CriteriaFilter;
}

function withAggregation(type: EvaluateOverTimeType): CriteriaFilter {
  const copy: CriteriaFilter = filter();
  copy.metricMonitorOptions = {
    ...copy.metricMonitorOptions,
    metricAggregationType: type,
  };
  return copy;
}

// The minute bucket starting `minute` minutes after 12:00.
function bucket(minute: number): Date {
  return new Date(Date.UTC(2026, 9, 16, 12, 0, 0) + minute * MINUTE);
}

interface Minute {
  minute: number;
  desired: number;
  available: number;
}

// Every minute from `from` to `to`, desired and available as given.
function minutes(
  from: number,
  to: number,
  desired: number,
  available: number,
): Array<Minute> {
  const result: Array<Minute> = [];
  for (let minute: number = from; minute <= to; minute++) {
    result.push({ minute, desired, available });
  }
  return result;
}

function labelsOf(deployment: string): JSONObject {
  return { [NAMESPACE_KEY]: "payments", [DEPLOYMENT_KEY]: deployment };
}

function fingerprintOf(deployment: string): string {
  return MetricSeriesFingerprint.computeFingerprint(labelsOf(deployment));
}

/*
 * One deployment's series as buildSeriesBreakdown hands it over: the two
 * queries' buckets, then the formula's, worked out by the same evaluator.
 */
function series(deployment: string, data: Array<Minute>): MetricSeriesResult {
  const rows: (pick: (minute: Minute) => number) => AggregatedResult = (
    pick: (minute: Minute) => number,
  ): AggregatedResult => {
    return {
      data: data.map((minute: Minute): AggregateModel => {
        return {
          timestamp: bucket(minute.minute),
          value: pick(minute),
          attributes: labelsOf(deployment),
        };
      }),
    };
  };

  const queryResults: Array<AggregatedResult> = [
    rows((minute: Minute) => {
      return minute.desired;
    }),
    rows((minute: Minute) => {
      return minute.available;
    }),
  ];

  const formula: MetricFormulaConfigData = viewConfig.formulaConfigs[0]!;

  return {
    fingerprint: fingerprintOf(deployment),
    labels: labelsOf(deployment),
    aggregatedResults: [
      ...queryResults,
      MetricFormulaEvaluator.evaluateFormula({
        formula: formula.metricFormulaData.metricFormula,
        queryConfigs: viewConfig.queryConfigs,
        formulaConfigs: [],
        results: queryResults,
      }),
    ],
  };
}

function response(input: {
  breakdown: Array<MetricSeriesResult>;
  // Left out: the 12:15:30 window. Given as undefined: no window at all.
  window?: InBetween<Date> | undefined;
  dataCompleteFrom?: Date | undefined;
}): MetricMonitorResponse {
  const window: InBetween<Date> | undefined =
    "window" in input ? input.window : WINDOW;

  return {
    projectId: ObjectID.generate(),
    monitorId: ObjectID.generate(),
    metricViewConfig: viewConfig,
    metricResult: [],
    seriesBreakdown: input.breakdown,
    ...(window ? { startAndEndDate: window } : {}),
    ...(input.dataCompleteFrom
      ? { dataCompleteFrom: input.dataCompleteFrom }
      : {}),
  };
}

async function evaluate(input: {
  breakdown: Array<MetricSeriesResult>;
  criteriaFilter?: CriteriaFilter | undefined;
  isInEffect?: IsCriteriaInEffect | undefined;
  window?: InBetween<Date> | undefined;
  dataCompleteFrom?: Date | undefined;
}): Promise<Array<MetricSeriesEvaluationResult>> {
  return MetricMonitorCriteria.evaluateAllSeries({
    dataToProcess: response(input) as DataToProcess,
    criteriaFilter: input.criteriaFilter || filter(),
    monitorStep: step,
    isInEffect: input.isInEffect,
  });
}

function fired(
  evaluations: Array<MetricSeriesEvaluationResult>,
): Array<string> {
  return evaluations
    .filter((evaluation: MetricSeriesEvaluationResult) => {
      return evaluation.rootCause !== null;
    })
    .map((evaluation: MetricSeriesEvaluationResult) => {
      return String(evaluation.labels[DEPLOYMENT_KEY]);
    });
}

// A deployment short one replica, every minute from `from` to 12:15.
function shortSince(deployment: string, from: number): MetricSeriesResult {
  return series(deployment, minutes(from, 15, 2, 1));
}

describe("All Values over a metric monitor's time range waits for a full window (#4793)", () => {
  test("the shipped template is the customer's: All Values over the past 15 minutes, grouped by namespace and deployment", () => {
    expect(step.data!.kubernetesMonitor!.rollingTime).toBe(
      RollingTime.Past15Minutes,
    );
    expect(unhealthyFilter.metricMonitorOptions?.metricAggregationType).toBe(
      EvaluateOverTimeType.AllValues,
    );
    expect(unhealthyFilter.filterType).toBe(FilterType.GreaterThan);
    expect(Number(unhealthyFilter.value)).toBe(0);
    expect(
      viewConfig.queryConfigs.map((query: MetricQueryConfigData) => {
        return query.metricQueryData.groupByAttributeKeys;
      }),
    ).toEqual([
      [NAMESPACE_KEY, DEPLOYMENT_KEY],
      [NAMESPACE_KEY, DEPLOYMENT_KEY],
    ]);
  });

  describe("a brand-new deployment", () => {
    test("one reading short: no match - it waits, and says how long", async () => {
      const [evaluation] = await evaluate({
        breakdown: [shortSince("api", 15)],
      });

      expect(evaluation!.rootCause).toBeNull();
      expect(evaluation!.context.windowWait).toEqual({
        message:
          "Deployment: api | Namespace: payments - Deployment Replica Shortfall was 1 in 1 reading, above the 0 threshold. Waiting for 15 minutes of data: less than a minute of 15 minutes so far.",
        waitingSeriesCount: 1,
        shortfall: "StartsLate",
        windowMs: 15 * MINUTE,
        coveredMs: 30_000,
      });
    });

    test("1, 5, 10 and 12.5 minutes short: still waiting", async () => {
      for (const from of [14, 10, 5, 3]) {
        const [evaluation] = await evaluate({
          breakdown: [shortSince("api", from)],
        });

        expect({ from, rootCause: evaluation!.rootCause }).toEqual({
          from,
          rootCause: null,
        });
        expect(evaluation!.context.windowWait?.shortfall).toBe("StartsLate");
      }
    });

    test("short for the whole 15 minutes: it fires, with the message it always had", async () => {
      const [evaluation] = await evaluate({
        breakdown: [shortSince("api", 0)],
      });

      expect(evaluation!.rootCause).toBe(
        "Deployment Replica Shortfall was 1 in all 16 readings, above the 0 threshold.",
      );
      expect(evaluation!.context.windowWait).toBeUndefined();
      expect(evaluation!.context.breachingSamples).toHaveLength(16);
    });

    /*
     * Judged at the resolution of the data, as every over-time window is
     * (WindowCoverage): data reaching back to within one and a half data
     * points - 90 seconds - of the window's start covers it. That is what
     * keeps a long-standing series from flipping to "waiting" when the
     * window starts mid-minute.
     */
    test("the boundary: data from 12:02 covers the window that starts at 12:00:30; from 12:03 it does not", async () => {
      expect(
        fired(await evaluate({ breakdown: [shortSince("api", 2)] })),
      ).toEqual(["api"]);
      expect(
        fired(await evaluate({ breakdown: [shortSince("api", 3)] })),
      ).toEqual([]);
    });

    /*
     * Minute by minute, as the worker evaluates it: a deployment short
     * from 12:00 is reported waiting on every check until its data covers
     * the window - reaching back to within 90 seconds of its start - then
     * fires: 13.5 minutes in, not 73 seconds.
     */
    test("evaluated every minute from its first reading, it fires once its data covers the window", async () => {
      const verdicts: Array<string> = [];

      for (let checkMinute: number = 1; checkMinute <= 20; checkMinute++) {
        const checkAt: Date = new Date(bucket(checkMinute).getTime() + 30_000);
        const window: InBetween<Date> =
          RollingTimeUtil.convertToStartAndEndDate(
            RollingTime.Past15Minutes,
            checkAt,
          );
        // Buckets from 12:00 up to the minute of the check.
        const [evaluation] = await evaluate({
          breakdown: [series("api", minutes(0, checkMinute, 2, 1))],
          window,
        });

        verdicts.push(
          `${checkMinute}: ${evaluation!.rootCause ? "fires" : evaluation!.context.windowWait!.message.split("Waiting for 15 minutes of data: ")[1]}`,
        );
      }

      expect(verdicts).toEqual([
        "1: 1 of 15 minutes so far.",
        "2: 2 of 15 minutes so far.",
        "3: 3 of 15 minutes so far.",
        "4: 4 of 15 minutes so far.",
        "5: 5 of 15 minutes so far.",
        "6: 6 of 15 minutes so far.",
        "7: 7 of 15 minutes so far.",
        "8: 8 of 15 minutes so far.",
        "9: 9 of 15 minutes so far.",
        "10: 10 of 15 minutes so far.",
        "11: 11 of 15 minutes so far.",
        "12: 12 of 15 minutes so far.",
        // 13.5 minutes in: the data reaches back to within 90 s of the start.
        "13: fires",
        "14: fires",
        "15: fires",
        "16: fires",
        "17: fires",
        "18: fires",
        "19: fires",
        "20: fires",
      ]);
    });
  });

  describe("a deployment whose data has a hole", () => {
    test("one missing minute is bridged: it fires", async () => {
      const data: Array<Minute> = minutes(0, 15, 2, 1).filter(
        (minute: Minute) => {
          return minute.minute !== 7;
        },
      );

      expect(
        fired(await evaluate({ breakdown: [series("api", data)] })),
      ).toEqual(["api"]);
    });

    test("three missing minutes in the middle: it waits, since the gap", async () => {
      const data: Array<Minute> = [
        ...minutes(0, 5, 2, 1),
        ...minutes(9, 15, 2, 1),
      ];

      const [evaluation] = await evaluate({ breakdown: [series("api", data)] });

      expect(evaluation!.rootCause).toBeNull();
      expect(evaluation!.context.windowWait?.shortfall).toBe("Hole");
      expect(evaluation!.context.windowWait?.message).toContain(
        "Waiting for 15 minutes of data: 6 of 15 minutes so far, since a 3-minute gap in its data.",
      );
    });

    test("once the hole has left the window, the data covers it again and it fires", async () => {
      const checkAt: Date = new Date(bucket(24).getTime() + 30_000);
      const window: InBetween<Date> = RollingTimeUtil.convertToStartAndEndDate(
        RollingTime.Past15Minutes,
        checkAt,
      );

      // What the worker reads at 12:24:30: from 12:09:30 on.
      expect(
        fired(
          await evaluate({
            breakdown: [series("api", minutes(9, 24, 2, 1))],
            window,
          }),
        ),
      ).toEqual(["api"]);
    });

    test("a deployment recreated under the same name after a gap is treated as new", async () => {
      // The old one was short until 12:05, gone 4 minutes, the new one short since.
      const data: Array<Minute> = [
        ...minutes(0, 5, 3, 1),
        ...minutes(10, 15, 1, 0),
      ];

      const [evaluation] = await evaluate({ breakdown: [series("api", data)] });

      expect(evaluation!.rootCause).toBeNull();
      expect(evaluation!.context.windowWait?.shortfall).toBe("Hole");
    });
  });

  test("stale data - the deployment stopped reporting 4 minutes ago - waits", async () => {
    const [evaluation] = await evaluate({
      breakdown: [series("api", minutes(0, 11, 2, 1))],
    });

    expect(evaluation!.rootCause).toBeNull();
    expect(evaluation!.context.windowWait?.shortfall).toBe("Stale");
    expect(evaluation!.context.windowWait?.message).toContain(
      "Waiting for 15 minutes of data: no new data point for the last 3 minutes.",
    );
  });

  describe("several deployments at once", () => {
    test("a deployment short all along fires while a new one beside it waits", async () => {
      const evaluations: Array<MetricSeriesEvaluationResult> = await evaluate({
        breakdown: [shortSince("checkout", 0), shortSince("api", 14)],
      });

      expect(fired(evaluations)).toEqual(["checkout"]);
      expect(evaluations[1]!.context.windowWait?.shortfall).toBe("StartsLate");
    });

    test("the criteria's verdict names the one that fired", async () => {
      const criteriaFilter: CriteriaFilter = filter();

      const rootCause: string | null =
        await MetricMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: response({
            breakdown: [shortSince("api", 14), shortSince("checkout", 0)],
          }) as DataToProcess,
          criteriaFilter,
          monitorStep: step,
        });

      expect(rootCause).toBe(
        "Deployment Replica Shortfall was 1 in all 16 readings, above the 0 threshold.",
      );
      expect(criteriaFilter.metricCriteriaContext?.seriesLabels).toEqual(
        labelsOf("checkout"),
      );
      expect(criteriaFilter.metricCriteriaContext?.windowWait).toBeUndefined();
    });

    test("when only waiting ones meet the condition, the log says how many wait and how far the closest has got", async () => {
      const criteriaFilter: CriteriaFilter = filter();

      const rootCause: string | null =
        await MetricMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
          dataToProcess: response({
            breakdown: [
              shortSince("api", 14),
              shortSince("checkout", 6),
              // Healthy: not waiting, nothing to wait for.
              series("search", minutes(0, 15, 2, 2)),
            ],
          }) as DataToProcess,
          criteriaFilter,
          monitorStep: step,
        });

      expect(rootCause).toBeNull();
      expect(criteriaFilter.metricCriteriaContext?.seriesLabels).toEqual(
        labelsOf("checkout"),
      );
      expect(criteriaFilter.metricCriteriaContext?.windowWait).toEqual({
        message:
          "2 series are waiting for a full window of data. Closest: Deployment: checkout | Namespace: payments - Deployment Replica Shortfall was 1 in all 10 readings, above the 0 threshold. Waiting for 15 minutes of data: 9 of 15 minutes so far.",
        waitingSeriesCount: 2,
        shortfall: "StartsLate",
        windowMs: 15 * MINUTE,
        coveredMs: 9.5 * MINUTE,
      });

      // And that is the filter's line in the evaluation log.
      expect(
        MonitorCriteriaMessageBuilder.buildCriteriaFilterMessage({
          monitor: kubernetesMonitor(),
          criteriaFilter,
          dataToProcess: response({ breakdown: [] }) as DataToProcess,
          monitorStep: step,
          didMeetCriteria: false,
          matchMessage: null,
        }),
      ).toBe(criteriaFilter.metricCriteriaContext?.windowWait?.message);
    });
  });

  describe("a criteria already in effect is judged on its readings, as before", () => {
    const gappy: Array<Minute> = [
      ...minutes(0, 5, 2, 1),
      ...minutes(10, 15, 2, 1),
    ];

    test("an open alert for the deployment: a gap in its data does not stop the match", async () => {
      const asked: Array<string | undefined> = [];

      const evaluations: Array<MetricSeriesEvaluationResult> = await evaluate({
        breakdown: [series("api", gappy)],
        isInEffect: async (fingerprint: string | undefined) => {
          asked.push(fingerprint);
          return fingerprint === fingerprintOf("api");
        },
      });

      expect(fired(evaluations)).toEqual(["api"]);
      expect(evaluations[0]!.context.windowWait).toBeUndefined();
      expect(asked).toEqual([fingerprintOf("api")]);
    });

    test("no open alert: the same data waits", async () => {
      const [evaluation] = await evaluate({
        breakdown: [series("api", gappy)],
        isInEffect: async () => {
          return false;
        },
      });

      expect(evaluation!.rootCause).toBeNull();
      expect(evaluation!.context.windowWait?.shortfall).toBe("Hole");
    });

    test("another deployment's open alert does not count for this one", async () => {
      expect(
        fired(
          await evaluate({
            breakdown: [series("api", gappy)],
            isInEffect: async (fingerprint: string | undefined) => {
              return fingerprint === fingerprintOf("checkout");
            },
          }),
        ),
      ).toEqual([]);
    });

    test("is asked only about a series that would match but for its window - never about a covered or a healthy one", async () => {
      const asked: Array<string | undefined> = [];

      await evaluate({
        breakdown: [
          shortSince("checkout", 0),
          series("search", minutes(0, 15, 2, 2)),
          series("cart", [...minutes(0, 5, 2, 1), ...minutes(10, 15, 2, 2)]),
          shortSince("api", 12),
        ],
        isInEffect: async (fingerprint: string | undefined) => {
          asked.push(fingerprint);
          return false;
        },
      });

      expect(asked).toEqual([fingerprintOf("api")]);
    });

    test("a reading that misses the condition still ends the match, open alert or not", async () => {
      // Recovered at 12:15: available caught up.
      const recovered: Array<Minute> = [
        ...minutes(0, 14, 2, 1),
        { minute: 15, desired: 2, available: 2 },
      ];

      const [evaluation] = await evaluate({
        breakdown: [series("api", recovered)],
        isInEffect: async () => {
          return true;
        },
      });

      expect(evaluation!.rootCause).toBeNull();
      expect(evaluation!.context.windowWait).toBeUndefined();
    });
  });

  describe("the recovery criteria follows the same rule", () => {
    test("a new healthy deployment waits before it can call the monitor healthy", async () => {
      const [evaluation] = await evaluate({
        breakdown: [series("api", minutes(12, 15, 2, 2))],
        criteriaFilter: JSON.parse(JSON.stringify(healthyFilter)),
      });

      expect(evaluation!.rootCause).toBeNull();
      expect(evaluation!.context.windowWait?.message).toContain(
        "Deployment: api | Namespace: payments - Deployment Replica Shortfall was 0 in all 4 readings, at or below the 0 threshold. Waiting for 15 minutes of data: 3 of 15 minutes so far.",
      );
    });

    test("unless the monitor is already healthy: then it is in effect and matches at once", async () => {
      expect(
        fired(
          await evaluate({
            breakdown: [series("api", minutes(12, 15, 2, 2))],
            criteriaFilter: JSON.parse(JSON.stringify(healthyFilter)),
            isInEffect: async () => {
              return true;
            },
          }),
        ),
      ).toEqual(["api"]);
    });

    test("a healthy deployment reporting all along matches", async () => {
      expect(
        fired(
          await evaluate({
            breakdown: [series("api", minutes(0, 15, 2, 2))],
            criteriaFilter: JSON.parse(JSON.stringify(healthyFilter)),
          }),
        ),
      ).toEqual(["api"]);
    });
  });

  describe("only All Values says something about the whole window", () => {
    test("Any Value fires on the first reading, as documented", async () => {
      expect(
        fired(
          await evaluate({
            breakdown: [shortSince("api", 15)],
            criteriaFilter: withAggregation(EvaluateOverTimeType.AnyValue),
          }),
        ),
      ).toEqual(["api"]);
    });

    /*
     * An aggregate describes the readings there are - the average of what
     * arrived - and never claimed the whole window. A sparse counter that
     * only reports when something happens would never cover a window, so
     * making an aggregate wait would silence it outright.
     */
    test.each([
      EvaluateOverTimeType.Average,
      EvaluateOverTimeType.Sum,
      EvaluateOverTimeType.MaximumValue,
      EvaluateOverTimeType.MunimumValue,
    ])(
      "%s compares the readings there are, without waiting",
      async (type: EvaluateOverTimeType) => {
        const [evaluation] = await evaluate({
          breakdown: [shortSince("api", 14)],
          criteriaFilter: withAggregation(type),
        });

        expect(evaluation!.rootCause).not.toBeNull();
        expect(evaluation!.context.windowWait).toBeUndefined();
      },
    );

    test("an anomaly criteria is not touched", async () => {
      const [evaluation] = await evaluate({
        breakdown: [shortSince("api", 14)],
        criteriaFilter: filter({ filterType: FilterType.AnomalouslyHigh }),
      });

      expect(evaluation!.rootCause).toBeNull();
      expect(evaluation!.context.windowWait).toBeUndefined();
    });
  });

  describe("If No Data keeps its meaning: a window with no data points at all", () => {
    test.each([
      NoDataPolicy.Trigger,
      NoDataPolicy.TreatAsZero,
      NoDataPolicy.Ignore,
    ])(
      "%s: a window with some data that does not cover it waits",
      async (policy: NoDataPolicy) => {
        const criteriaFilter: CriteriaFilter = filter();
        criteriaFilter.metricMonitorOptions = {
          ...criteriaFilter.metricMonitorOptions,
          onNoDataPolicy: policy,
        };

        const [evaluation] = await evaluate({
          breakdown: [shortSince("api", 14)],
          criteriaFilter,
        });

        expect(evaluation!.rootCause).toBeNull();
        expect(evaluation!.context.windowWait?.shortfall).toBe("StartsLate");
      },
    );

    test("Trigger still fires on an empty window", async () => {
      const criteriaFilter: CriteriaFilter = filter();
      criteriaFilter.metricMonitorOptions = {
        ...criteriaFilter.metricMonitorOptions,
        onNoDataPolicy: NoDataPolicy.Trigger,
      };

      const [evaluation] = await evaluate({
        breakdown: [series("api", [])],
        criteriaFilter,
      });

      expect(evaluation!.rootCause).toContain("No data received");
    });
  });

  test("a response that does not say what window it read is judged as before", async () => {
    expect(
      fired(
        await evaluate({
          breakdown: [shortSince("api", 15)],
          window: undefined,
        }),
      ),
    ).toEqual(["api"]);
  });

  describe("a read cut at its row limit", () => {
    // The newest rows the reads returned go back to 12:10:30.
    const completeFrom: Date = new Date(NOW.getTime() - 5 * MINUTE);

    test("judges a deployment from where the data is complete", async () => {
      // Its oldest rows were cut: it seems to begin at 12:10.
      expect(
        fired(
          await evaluate({
            breakdown: [shortSince("checkout", 10)],
            dataCompleteFrom: completeFrom,
          }),
        ),
      ).toEqual(["checkout"]);
    });

    test("and a deployment newer than that still waits, saying what could be read", async () => {
      const [evaluation] = await evaluate({
        breakdown: [shortSince("api", 14)],
        dataCompleteFrom: completeFrom,
      });

      expect(evaluation!.rootCause).toBeNull();
      expect(evaluation!.context.windowWait?.message).toContain(
        "Waiting for 5 minutes of data: 1 of 5 minutes so far. Only the newest 5 minutes of the 15-minute time range could be read",
      );
    });
  });

  /*
   * A series with fewer than three data points in the window cannot show
   * how often it reports - two of them may straddle a hole - so it goes by
   * how often the monitor's series report together.
   */
  describe("a series with too few data points to show how often it reports", () => {
    test("a deployment recreated under its old name, a reading of each in the window, waits beside deployments reporting every minute", async () => {
      // The old api's last reading at 12:01; the new api's first at 12:14.
      const recreated: MetricSeriesResult = series("api", [
        { minute: 1, desired: 2, available: 1 },
        { minute: 14, desired: 1, available: 0 },
      ]);

      const evaluations: Array<MetricSeriesEvaluationResult> = await evaluate({
        breakdown: [shortSince("checkout", 0), recreated],
      });

      expect(fired(evaluations)).toEqual(["checkout"]);
      expect(evaluations[1]!.context.windowWait?.shortfall).toBe("Hole");
    });

    test("every deployment just back - the agent was away longer than the window: none fires on its first reading", async () => {
      const evaluations: Array<MetricSeriesEvaluationResult> = await evaluate({
        breakdown: [shortSince("api", 15), shortSince("checkout", 15)],
      });

      expect(fired(evaluations)).toEqual([]);
      for (const evaluation of evaluations) {
        expect(evaluation.context.windowWait?.shortfall).toBe("StartsLate");
      }
    });

    test("every deployment's last reading about to leave the window - the agent stopped a window ago: none fires on it", async () => {
      // 12:01 is the window's first minute: it starts at 12:00:30.
      const evaluations: Array<MetricSeriesEvaluationResult> = await evaluate({
        breakdown: [
          series("api", minutes(1, 1, 2, 1)),
          series("checkout", minutes(1, 1, 3, 1)),
        ],
      });

      expect(fired(evaluations)).toEqual([]);
      for (const evaluation of evaluations) {
        expect(evaluation.context.windowWait?.shortfall).toBe("Stale");
      }
    });

    test("deployments reporting every 3 minutes, watched over 5: one with a single reading in the range goes by the others and fires", async () => {
      // 12:10:30 to 12:15:30.
      const evaluations: Array<MetricSeriesEvaluationResult> = await evaluate({
        breakdown: [
          series("api", [
            { minute: 11, desired: 2, available: 1 },
            { minute: 14, desired: 2, available: 1 },
          ]),
          series("checkout", minutes(12, 12, 2, 1)),
        ],
        window: RollingTimeUtil.convertToStartAndEndDate(
          RollingTime.Past5Minutes,
          NOW,
        ),
      });

      expect(fired(evaluations)).toEqual(["api", "checkout"]);
    });
  });

  /*
   * When no series has two data points in the window, its time range is no
   * longer than the metric's reporting interval - a VMware collector set to
   * read every 5 minutes, an IoT device waking every 10, watched over 5 -
   * and no data point can show whether its series is new, slow or gone.
   * Waiting for coverage would wait for ever, so a lone data point inside
   * the range is judged on its value, as before #4793; one only just in, or
   * about to leave, still waits.
   */
  describe("a time range no longer than the metric's reporting interval", () => {
    // 12:10:30 to 12:15:30, every deployment reporting once in it.
    const FIVE_MINUTES: InBetween<Date> =
      RollingTimeUtil.convertToStartAndEndDate(RollingTime.Past5Minutes, NOW);

    test("a lone reading inside the range is taken for it: the condition fires, as it did before", async () => {
      const evaluations: Array<MetricSeriesEvaluationResult> = await evaluate({
        breakdown: [
          series("api", minutes(12, 12, 2, 1)),
          series("checkout", minutes(13, 13, 2, 2)),
        ],
        window: FIVE_MINUTES,
      });

      expect(fired(evaluations)).toEqual(["api"]);
      expect(evaluations[0]!.rootCause).toBe(
        "Deployment Replica Shortfall was 1 in 1 reading, above the 0 threshold.",
      );
      expect(evaluations[0]!.context.windowWait).toBeUndefined();
    });

    test("one only just in waits: its series may be new", async () => {
      const [evaluation] = await evaluate({
        breakdown: [series("api", minutes(14, 14, 2, 1))],
        window: FIVE_MINUTES,
      });

      expect(evaluation!.rootCause).toBeNull();
      expect(evaluation!.context.windowWait?.shortfall).toBe("StartsLate");
    });

    test("one about to leave the range waits too: its series may have stopped", async () => {
      // 12:10 began before the range, 12:11 is in its first minute.
      for (const minute of [10, 11]) {
        const [evaluation] = await evaluate({
          breakdown: [series("api", minutes(minute, minute, 2, 1))],
          window: FIVE_MINUTES,
        });

        expect({
          minute,
          shortfall: evaluation!.context.windowWait?.shortfall,
        }).toEqual({ minute, shortfall: "Stale" });
      }
    });

    test("the recovery criteria takes a lone reading too, so the monitor can be called healthy again", async () => {
      expect(
        fired(
          await evaluate({
            breakdown: [series("api", minutes(12, 12, 2, 2))],
            criteriaFilter: JSON.parse(JSON.stringify(healthyFilter)),
            window: FIVE_MINUTES,
          }),
        ),
      ).toEqual(["api"]);
    });

    /*
     * desired reports every minute, available once in the range: the
     * formula the criteria compares has one data point a deployment - at
     * 12:07 - and that is what shows how often it reports, not the query
     * beside it.
     */
    test("how often a series reports is read from what the criteria compares", async () => {
      function formulaSeries(
        deployment: string,
        available: number,
      ): MetricSeriesResult {
        const desiredRows: AggregatedResult = {
          data: minutes(0, 15, 2, 0).map((minute: Minute): AggregateModel => {
            return {
              timestamp: bucket(minute.minute),
              value: minute.desired,
              attributes: labelsOf(deployment),
            };
          }),
        };
        const availableRows: AggregatedResult = {
          data: [
            {
              timestamp: bucket(7),
              value: available,
              attributes: labelsOf(deployment),
            },
          ],
        };

        return {
          fingerprint: fingerprintOf(deployment),
          labels: labelsOf(deployment),
          aggregatedResults: [
            desiredRows,
            availableRows,
            MetricFormulaEvaluator.evaluateFormula({
              formula:
                viewConfig.formulaConfigs[0]!.metricFormulaData.metricFormula,
              queryConfigs: viewConfig.queryConfigs,
              formulaConfigs: [],
              results: [desiredRows, availableRows],
            }),
          ],
        };
      }

      const api: MetricSeriesResult = formulaSeries("api", 1);
      expect(api.aggregatedResults[2]!.data).toHaveLength(1);

      expect(
        fired(
          await evaluate({
            breakdown: [api, formulaSeries("checkout", 2)],
          }),
        ),
      ).toEqual(["api"]);
    });
  });

  describe("an ungrouped monitor", () => {
    function ungrouped(data: Array<Minute>): MetricMonitorResponse {
      const whole: MetricSeriesResult = series("whole", data);
      return {
        ...response({ breakdown: [] }),
        seriesBreakdown: undefined,
        metricResult: whole.aggregatedResults,
      };
    }

    test("brand new, it waits on its very first reading too", async () => {
      const [evaluation] = await MetricMonitorCriteria.evaluateAllSeries({
        dataToProcess: ungrouped(minutes(15, 15, 2, 1)) as DataToProcess,
        criteriaFilter: filter(),
        monitorStep: step,
      });

      expect(evaluation!.rootCause).toBeNull();
      expect(evaluation!.context.windowWait?.message).toBe(
        "Deployment Replica Shortfall was 1 in 1 reading, above the 0 threshold. Waiting for 15 minutes of data: less than a minute of 15 minutes so far.",
      );
    });

    test("reporting less often than its time range, it is judged on a lone reading inside it", async () => {
      const [evaluation] = await MetricMonitorCriteria.evaluateAllSeries({
        dataToProcess: {
          ...ungrouped(minutes(12, 12, 2, 1)),
          startAndEndDate: RollingTimeUtil.convertToStartAndEndDate(
            RollingTime.Past5Minutes,
            NOW,
          ),
        } as DataToProcess,
        criteriaFilter: filter(),
        monitorStep: step,
      });

      expect(evaluation!.rootCause).toBe(
        "Deployment Replica Shortfall was 1 in 1 reading, above the 0 threshold.",
      );
    });

    test("judges the whole monitor by the same rule", async () => {
      const waiting: Array<MetricSeriesEvaluationResult> =
        await MetricMonitorCriteria.evaluateAllSeries({
          dataToProcess: ungrouped(minutes(14, 15, 2, 1)) as DataToProcess,
          criteriaFilter: filter(),
          monitorStep: step,
        });

      expect(waiting[0]!.rootCause).toBeNull();
      expect(waiting[0]!.context.windowWait?.message).toBe(
        "Deployment Replica Shortfall was 1 in all 2 readings, above the 0 threshold. Waiting for 15 minutes of data: 1 of 15 minutes so far.",
      );

      const covered: Array<MetricSeriesEvaluationResult> =
        await MetricMonitorCriteria.evaluateAllSeries({
          dataToProcess: ungrouped(minutes(0, 15, 2, 1)) as DataToProcess,
          criteriaFilter: filter(),
          monitorStep: step,
        });

      expect(covered[0]!.rootCause).not.toBeNull();
    });

    test("asks whether the criteria is in effect for the whole monitor", async () => {
      const asked: Array<string | undefined> = [];

      const evaluations: Array<MetricSeriesEvaluationResult> =
        await MetricMonitorCriteria.evaluateAllSeries({
          dataToProcess: ungrouped(minutes(14, 15, 2, 1)) as DataToProcess,
          criteriaFilter: filter(),
          monitorStep: step,
          isInEffect: async (fingerprint: string | undefined) => {
            asked.push(fingerprint);
            return true;
          },
        });

      expect(asked).toEqual([undefined]);
      expect(evaluations[0]!.rootCause).not.toBeNull();
    });
  });
});

function kubernetesMonitor(): Monitor {
  const monitor: Monitor = new Monitor();
  monitor.id = ObjectID.generate();
  monitor.monitorType = MonitorType.Kubernetes;
  return monitor;
}

// The firing filter really reads the formula, not a query.
test("the filter targets the replica_shortfall formula", () => {
  expect(unhealthyFilter.checkOn).toBe(CheckOn.MetricValue);
  expect(unhealthyFilter.metricMonitorOptions?.metricAlias).toBe(
    "replica_shortfall",
  );
});

describe("Average rejects stale series whose data stopped reporting", () => {
  const averageFilter: CriteriaFilter = withAggregation(
    EvaluateOverTimeType.Average,
  );

  test("a series that stopped reporting 14 minutes ago does not fire as healthy buckets age off", async () => {
    /*
     * Reproduces a deleted pod whose final sample 14 minutes ago had a bad
     * reading while the rest of the cluster kept reporting every minute.
     * Earlier healthy buckets have rolled off the left edge of the 15-minute
     * window, leaving only the single stale sample at 12:01.
     */
    const evaluations: Array<MetricSeriesEvaluationResult> = await evaluate({
      breakdown: [
        // Healthy sibling reporting every minute establishes the 1m cadence.
        series("checkout", minutes(0, 15, 2, 2)),
        // Deleted pod: last sample at 12:01 (14.5 minutes before 12:15:30).
        series("deleted-pod", minutes(1, 1, 2, 1)),
      ],
      criteriaFilter: averageFilter,
    });

    expect(fired(evaluations)).toEqual([]);
    expect(evaluations[1]!.rootCause).toBeNull();
    expect(evaluations[1]!.context.windowWait?.shortfall).toBe("Stale");
  });

  test("a series with healthy buckets rolling off minute by minute never fires after it stops reporting", async () => {
    /*
     * Pod ran healthy (shortfall = 0) from 12:00 to 12:19, hit shortfall = 1
     * at 12:20, and was deleted immediately after. Evaluated every minute from
     * 12:21 to 12:36 against a majority-of-window threshold (Average > 0.5):
     * while still fresh at 12:21-12:22 the average is ~0.07 (<= 0.5), and once
     * earlier healthy buckets roll off leaving only the single 1 (average 1.0)
     * the series is stale and must not fire.
     */
    const majorityAverageFilter: CriteriaFilter = {
      ...averageFilter,
      value: 0.5,
    };
    const podData: Array<Minute> = [
      ...minutes(0, 19, 2, 2),
      { minute: 20, desired: 2, available: 1 },
    ];

    for (let checkMinute: number = 21; checkMinute <= 36; checkMinute++) {
      const checkAt: Date = new Date(bucket(checkMinute).getTime() + 30_000);
      const window: InBetween<Date> = RollingTimeUtil.convertToStartAndEndDate(
        RollingTime.Past15Minutes,
        checkAt,
      );
      const startMs: number = (window.startValue as Date).getTime();
      const endMs: number = (window.endValue as Date).getTime();
      const inWindow: Array<Minute> = podData.filter((m: Minute): boolean => {
        const ms: number = bucket(m.minute).getTime();
        return ms >= startMs && ms <= endMs;
      });

      const evaluations: Array<MetricSeriesEvaluationResult> = await evaluate({
        breakdown: [
          series(
            "healthy-sibling",
            minutes(checkMinute - 15, checkMinute, 2, 2),
          ),
          series("deleted-pod", inWindow),
        ],
        criteriaFilter: majorityAverageFilter,
        window,
      });

      expect({
        checkMinute,
        fired: fired(evaluations),
      }).toEqual({ checkMinute, fired: [] });
    }
  });

  test("a brand-new series (StartsLate) or one with an earlier gap (Hole) still fires immediately on Average", async () => {
    const newPod: MetricSeriesResult = shortSince("new-pod", 14);
    const gappyPod: MetricSeriesResult = series("gappy-pod", [
      ...minutes(0, 5, 2, 1),
      ...minutes(10, 15, 2, 1),
    ]);

    const evaluations: Array<MetricSeriesEvaluationResult> = await evaluate({
      breakdown: [series("checkout", minutes(0, 15, 2, 2)), newPod, gappyPod],
      criteriaFilter: averageFilter,
    });

    expect(fired(evaluations)).toEqual(["new-pod", "gappy-pod"]);
  });

  test("an already-open alert (isInEffect) is not prematurely cleared by stale data", async () => {
    const evaluations: Array<MetricSeriesEvaluationResult> = await evaluate({
      breakdown: [
        series("checkout", minutes(0, 15, 2, 2)),
        series("api", minutes(0, 11, 2, 1)),
      ],
      criteriaFilter: averageFilter,
      isInEffect: async (fingerprint: string | undefined): Promise<boolean> => {
        return fingerprint === fingerprintOf("api");
      },
    });

    expect(fired(evaluations)).toEqual(["api"]);
  });
});
