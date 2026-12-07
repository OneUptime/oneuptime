import { describe, expect, test } from "@jest/globals";
import { FixProductionVerdict } from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerdict";
import {
  METRIC_FIX_THRESHOLDS,
  decideMetricBaseline,
  decideMetricVerdict,
  describeMetricSubject,
  measureHistogramShape,
} from "../../../../../Server/Utils/AI/CodeFix/MetricFixVerdict";
import { MetricHealthFixKind } from "../../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";
import { MetricShapeReading } from "../../../../../Utils/Metrics/MetricInsight";

const DEPLOYED_AT: Date = new Date("2026-11-01T10:00:00.000Z");
const GRACE_MS: number = METRIC_FIX_THRESHOLDS.rolloutGraceMinutes * 60 * 1000;
const HOUR_MS: number = 60 * 60 * 1000;

function afterGrace(hours: number): Date {
  return new Date(DEPLOYED_AT.getTime() + GRACE_MS + hours * HOUR_MS);
}

function histogramShape(
  overrides: Partial<MetricShapeReading> = {},
): MetricShapeReading {
  return {
    pointType: "Histogram",
    temporality: "Delta",
    bounds: [0.01, 0.05, 0.1, 0.5, 1],
    bucketCounts: [100, 300, 300, 200, 80, 20],
    countSum: 1000,
    countMax: 100,
    minValue: 0.002,
    maxValue: 2.1,
    dataPointCount: 50,
    overflowDataPointCount: 0,
    ...overrides,
  };
}

describe("measureHistogramShape", () => {
  test("returns 0/0 for non-histogram or invalid bounds", () => {
    expect(
      measureHistogramShape(histogramShape({ pointType: "Gauge" })),
    ).toEqual({ value: 0, sampleCount: 0 });
    expect(measureHistogramShape(histogramShape({ bounds: [10, 5] }))).toEqual({
      value: 0,
      sampleCount: 0,
    });
    expect(measureHistogramShape(null)).toEqual({ value: 0, sampleCount: 0 });
  });

  test("marks empty bounds as hasNoBuckets = true with value = 100", () => {
    expect(
      measureHistogramShape(histogramShape({ bounds: [], bucketCounts: [] })),
    ).toEqual({ value: 100, sampleCount: 1000, hasNoBuckets: true });
  });

  test("computes worst extreme bucket share (catching both smallest and largest bucket pile-ups)", () => {
    // 95% in smallest bucket (> 0)
    expect(
      measureHistogramShape(
        histogramShape({
          bounds: [0, 5, 10, 100],
          bucketCounts: [0, 950, 30, 15, 5],
        }),
      ),
    ).toEqual({ value: 95, sampleCount: 1000, hasNoBuckets: false });

    // 92% in largest (+Inf) bucket — catches overcorrection!
    expect(
      measureHistogramShape(
        histogramShape({
          bounds: [0.001, 0.005, 0.01],
          bucketCounts: [10, 20, 50, 920],
        }),
      ),
    ).toEqual({ value: 92, sampleCount: 1000, hasNoBuckets: false });

    // Healthy distribution: max(10%, 2%) = 10%
    expect(measureHistogramShape(histogramShape())).toEqual({
      value: 10,
      sampleCount: 1000,
      hasNoBuckets: false,
    });
  });
});

describe("describeMetricSubject", () => {
  test("formats subjects for all 6 MetricHealthFixKind variants", () => {
    expect(
      describeMetricSubject({
        kind: MetricHealthFixKind.HighCardinalityAttribute,
        metricName: "http.server.duration",
        attributeKey: "user.id",
      }),
    ).toBe('attribute "user.id" on metric "http.server.duration"');
    expect(
      describeMetricSubject({
        kind: MetricHealthFixKind.HighCardinalityName,
        namePattern: "job.{id}.duration",
      }),
    ).toBe('metric names matching "job.{id}.duration"');
    expect(
      describeMetricSubject({
        kind: MetricHealthFixKind.HistogramBuckets,
        metricName: "db.query.duration",
      }),
    ).toBe('histogram "db.query.duration"');
    expect(
      describeMetricSubject({
        kind: MetricHealthFixKind.MissingMetrics,
        serviceName: "checkout",
      }),
    ).toBe('metrics from "checkout"');
    expect(
      describeMetricSubject({
        kind: MetricHealthFixKind.MissingRequestMetrics,
        serviceName: "checkout",
      }),
    ).toBe('request metrics from "checkout"');
    expect(
      describeMetricSubject({
        kind: MetricHealthFixKind.MetricDrift,
        metricName: "jvm.memory.used",
      }),
    ).toBe('metric "jvm.memory.used"');
  });
});

describe("MetricFixVerdict: HighCardinalityAttribute & HighCardinalityName", () => {
  test("baseline rejects insufficient data points or trivial cardinality", () => {
    expect(
      decideMetricBaseline({
        kind: MetricHealthFixKind.HighCardinalityAttribute,
        baseline: { value: 2000, sampleCount: 50 },
        subjectLabel: 'attribute "user.id"',
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);
    expect(
      decideMetricBaseline({
        kind: MetricHealthFixKind.HighCardinalityName,
        baseline: { value: 1, sampleCount: 500 },
        subjectLabel: 'metric names matching "job.{id}.duration"',
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);
  });

  test("verifies >= 50% cardinality drop (including 0 when attribute removed), regresses if unchanged, watches marginal", () => {
    const kind: MetricHealthFixKind =
      MetricHealthFixKind.HighCardinalityAttribute;
    const subjectLabel: string = 'attribute "user.id" on metric "orders.count"';

    const watchingEarly: FixProductionVerdict = decideMetricVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(10),
      baseline: { value: 5000, sampleCount: 10000 },
      sinceDeploy: null,
      deployLabel: "version 3.0.0",
      subjectLabel,
    });
    const verifiedRemoved: FixProductionVerdict = decideMetricVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 5000, sampleCount: 10000 },
      sinceDeploy: { value: 0, sampleCount: 8000 },
      deployLabel: "version 3.0.0",
      subjectLabel,
    });
    const verifiedReduced: FixProductionVerdict = decideMetricVerdict({
      kind: MetricHealthFixKind.HighCardinalityName,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 100, sampleCount: 5000 },
      sinceDeploy: { value: 10, sampleCount: 4000 },
      deployLabel: "version 3.0.0",
      subjectLabel: 'metric names matching "job.{id}.duration"',
    });
    const regressed: FixProductionVerdict = decideMetricVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 5000, sampleCount: 10000 },
      sinceDeploy: { value: 5200, sampleCount: 9000 },
      deployLabel: "version 3.0.0",
      subjectLabel,
    });
    const marginalOver: FixProductionVerdict = decideMetricVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(METRIC_FIX_THRESHOLDS.maxWatchDays * 24),
      baseline: { value: 5000, sampleCount: 10000 },
      sinceDeploy: { value: 4000, sampleCount: 9000 },
      deployLabel: "version 3.0.0",
      subjectLabel,
    });

    expect(watchingEarly.status).toBe(FixProductionStatus.Watching);
    expect(verifiedRemoved.status).toBe(FixProductionStatus.Verified);
    expect(verifiedReduced.status).toBe(FixProductionStatus.Verified);
    expect(regressed.status).toBe(FixProductionStatus.Regressed);
    expect(marginalOver.status).toBe(FixProductionStatus.Unverifiable);
  });
});

describe("MetricFixVerdict: HistogramBuckets", () => {
  const kind: MetricHealthFixKind = MetricHealthFixKind.HistogramBuckets;
  const subjectLabel: string = 'histogram "http.server.request.duration"';

  test("verifies NoBuckets -> healthy explicit buckets and BelowSmallestBucket -> healthy", () => {
    const fixedNoBuckets: FixProductionVerdict = decideMetricVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 100, sampleCount: 2000, hasNoBuckets: true },
      sinceDeploy: { value: 25, sampleCount: 1500, hasNoBuckets: false },
      deployLabel: "version 3.1.0",
      subjectLabel,
    });
    const fixedSkew: FixProductionVerdict = decideMetricVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 96, sampleCount: 2000, hasNoBuckets: false },
      sinceDeploy: { value: 22, sampleCount: 1500, hasNoBuckets: false },
      deployLabel: "version 3.1.0",
      subjectLabel,
    });

    expect(fixedNoBuckets.status).toBe(FixProductionStatus.Verified);
    expect(fixedSkew.status).toBe(FixProductionStatus.Verified);
  });

  test("regresses if still NoBuckets or extreme bucket share stayed at/above baseline", () => {
    const stillNoBuckets: FixProductionVerdict = decideMetricVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 100, sampleCount: 2000, hasNoBuckets: true },
      sinceDeploy: { value: 100, sampleCount: 1500, hasNoBuckets: true },
      deployLabel: "version 3.1.0",
      subjectLabel,
    });
    const stillSkewed: FixProductionVerdict = decideMetricVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 95, sampleCount: 2000, hasNoBuckets: false },
      sinceDeploy: { value: 96, sampleCount: 1500, hasNoBuckets: false },
      deployLabel: "version 3.1.0",
      subjectLabel,
    });

    expect(stillNoBuckets.status).toBe(FixProductionStatus.Regressed);
    expect(stillSkewed.status).toBe(FixProductionStatus.Regressed);
  });

  test("rejects already-healthy baseline", () => {
    expect(
      decideMetricBaseline({
        kind,
        baseline: { value: 30, sampleCount: 2000, hasNoBuckets: false },
        subjectLabel,
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);
  });
});

describe("MetricFixVerdict: MissingMetrics & MissingRequestMetrics", () => {
  test("verifies when metrics arrive, regresses when traffic arrives with 0 metrics, unverifiable if no traffic", () => {
    const kind: MetricHealthFixKind = MetricHealthFixKind.MissingRequestMetrics;
    const subjectLabel: string = 'request metrics from "api"';

    expect(
      decideMetricBaseline({
        kind,
        baseline: { value: 0, sampleCount: 50 },
        subjectLabel,
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);

    const verified: FixProductionVerdict = decideMetricVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 0, sampleCount: 5000 },
      sinceDeploy: { value: 420, sampleCount: 1200 },
      deployLabel: "version 4.0.0",
      subjectLabel,
    });
    const regressed: FixProductionVerdict = decideMetricVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 0, sampleCount: 5000 },
      sinceDeploy: { value: 0, sampleCount: 500 },
      deployLabel: "version 4.0.0",
      subjectLabel,
    });
    const unverifiable: FixProductionVerdict = decideMetricVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(METRIC_FIX_THRESHOLDS.maxWatchDays * 24),
      baseline: { value: 0, sampleCount: 5000 },
      sinceDeploy: { value: 0, sampleCount: 10 },
      deployLabel: "version 4.0.0",
      subjectLabel,
    });

    expect(verified.status).toBe(FixProductionStatus.Verified);
    expect(regressed.status).toBe(FixProductionStatus.Regressed);
    expect(unverifiable.status).toBe(FixProductionStatus.Unverifiable);
  });
});

describe("MetricFixVerdict: MetricDrift", () => {
  const kind: MetricHealthFixKind = MetricHealthFixKind.MetricDrift;
  const subjectLabel: string = 'metric "process.cpu.utilization"';

  test("verifies >= 50% recovery toward prior mean (both upward and downward drift)", () => {
    // Upward drift: prior 20 -> drifted 60; recovered to 35 (62.5% recovery)
    const upwardVerified: FixProductionVerdict = decideMetricVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 60, sampleCount: 500 },
      targetValue: 20,
      sinceDeploy: { value: 35, sampleCount: 200 },
      deployLabel: "version 5.0.0",
      subjectLabel,
    });
    // Downward drift: prior 100 -> drifted 40; recovered to 75 (58.3% recovery)
    const downwardVerified: FixProductionVerdict = decideMetricVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 40, sampleCount: 500 },
      targetValue: 100,
      sinceDeploy: { value: 75, sampleCount: 200 },
      deployLabel: "version 5.0.0",
      subjectLabel,
    });

    expect(upwardVerified.status).toBe(FixProductionStatus.Verified);
    expect(downwardVerified.status).toBe(FixProductionStatus.Verified);
  });

  test("regresses when mean stays at or drifts further from prior mean", () => {
    const regressed: FixProductionVerdict = decideMetricVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 60, sampleCount: 500 },
      targetValue: 20,
      sinceDeploy: { value: 65, sampleCount: 200 },
      deployLabel: "version 5.0.0",
      subjectLabel,
    });

    expect(regressed.status).toBe(FixProductionStatus.Regressed);
  });

  test("settles Unverifiable on partial recovery at maxWatchDays", () => {
    const partial: FixProductionVerdict = decideMetricVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(METRIC_FIX_THRESHOLDS.maxWatchDays * 24),
      baseline: { value: 60, sampleCount: 500 },
      targetValue: 20,
      sinceDeploy: { value: 50, sampleCount: 200 }, // 25% recovery < 50%
      deployLabel: "version 5.0.0",
      subjectLabel,
    });

    expect(partial.status).toBe(FixProductionStatus.Unverifiable);
  });
});
