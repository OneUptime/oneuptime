import { describe, expect, test } from "@jest/globals";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import CanaryAnalyzer, {
  CanaryAnalysisResult,
  CanaryMetricDirection,
  CanaryMetricEvaluation,
  CanaryMetricInput,
  CanaryMetricKind,
  CanaryMetricStatus,
  CanaryOutlierFilter,
  CanaryStatisticalTest,
  CanaryVerdict,
} from "../../../Utils/Release/CanaryAnalyzer";

function drawStandardNormal(random: SeededRandom): number {
  const u1: number = Math.max(1e-12, random());
  const u2: number = random();

  return Math.sqrt(-2 * Math.log(u1)) * Math.cos(2 * Math.PI * u2);
}

function drawNormalSeries(
  random: SeededRandom,
  count: number,
  mean: number,
  stdDev: number,
): Array<number> {
  const out: Array<number> = new Array<number>(count);

  for (let i: number = 0; i < count; i++) {
    out[i] = mean + stdDev * drawStandardNormal(random);
  }

  return out;
}

function drawLogNormalSeries(
  random: SeededRandom,
  count: number,
  mu: number,
  sigma: number,
): Array<number> {
  const out: Array<number> = new Array<number>(count);

  for (let i: number = 0; i < count; i++) {
    out[i] = Math.exp(mu + sigma * drawStandardNormal(random));
  }

  return out;
}

function drawBinomialCount(
  random: SeededRandom,
  trials: number,
  probability: number,
): number {
  let events: number = 0;

  for (let i: number = 0; i < trials; i++) {
    if (random() < probability) {
      events++;
    }
  }

  return events;
}

function buildHealthyScorecard(random: SeededRandom): Array<CanaryMetricInput> {
  return [
    {
      id: "error_rate",
      name: "Error Rate",
      kind: CanaryMetricKind.Rate,
      direction: CanaryMetricDirection.HigherIsWorse,
      weight: 30,
      critical: true,
      baseline: {
        events: drawBinomialCount(random, 1000, 0.005),
        total: 1000,
      },
      canary: {
        events: drawBinomialCount(random, 1000, 0.005),
        total: 1000,
      },
    },
    {
      id: "exception_rate",
      name: "Exception Rate",
      kind: CanaryMetricKind.Rate,
      direction: CanaryMetricDirection.HigherIsWorse,
      weight: 20,
      critical: true,
      baseline: {
        events: drawBinomialCount(random, 1000, 0.002),
        total: 1000,
      },
      canary: {
        events: drawBinomialCount(random, 1000, 0.002),
        total: 1000,
      },
    },
    {
      id: "latency_p50",
      name: "Latency p50",
      kind: CanaryMetricKind.SampleSeries,
      direction: CanaryMetricDirection.HigherIsWorse,
      weight: 10,
      unit: "ms",
      baseline: drawLogNormalSeries(random, 40, Math.log(25), 0.15),
      canary: drawLogNormalSeries(random, 40, Math.log(25), 0.15),
    },
    {
      id: "latency_p95",
      name: "Latency p95",
      kind: CanaryMetricKind.SampleSeries,
      direction: CanaryMetricDirection.HigherIsWorse,
      weight: 15,
      unit: "ms",
      baseline: drawLogNormalSeries(random, 40, Math.log(80), 0.15),
      canary: drawLogNormalSeries(random, 40, Math.log(80), 0.15),
    },
    {
      id: "latency_p99",
      name: "Latency p99",
      kind: CanaryMetricKind.SampleSeries,
      direction: CanaryMetricDirection.HigherIsWorse,
      weight: 25,
      unit: "ms",
      baseline: drawLogNormalSeries(random, 40, Math.log(150), 0.15),
      canary: drawLogNormalSeries(random, 40, Math.log(150), 0.15),
    },
  ];
}

describe("CanaryAnalyzer - identical distributions & false-positive calibration", () => {
  test("passes reliably across 60 seeded full-scorecard trials of identical cohorts", () => {
    const random: SeededRandom = seededRandom(1321510);
    const totalTrials: number = 60;
    let passCount: number = 0;
    let criticalFailCount: number = 0;

    for (let trial: number = 0; trial < totalTrials; trial++) {
      const result: CanaryAnalysisResult = CanaryAnalyzer.evaluate(
        buildHealthyScorecard(random),
      );

      if (result.verdict === CanaryVerdict.Pass) {
        passCount++;
      }

      if (result.criticalFailures.length > 0) {
        criticalFailCount++;
      }
    }

    // With practical effect-size floors + alpha=0.05, almost all identical cohorts pass.
    expect(passCount).toBeGreaterThanOrEqual(52);
    expect(criticalFailCount).toBeLessThanOrEqual(3);
  });

  test("keeps single-metric false-positive rate low across Mann-Whitney, Welch, and Combined", () => {
    const tests: Array<
      | CanaryStatisticalTest.MannWhitneyU
      | CanaryStatisticalTest.WelchTTest
      | CanaryStatisticalTest.Combined
    > = [
      CanaryStatisticalTest.MannWhitneyU,
      CanaryStatisticalTest.WelchTTest,
      CanaryStatisticalTest.Combined,
    ];

    for (const statisticalTest of tests) {
      const random: SeededRandom = seededRandom(1321511);
      let degradedCount: number = 0;

      for (let trial: number = 0; trial < 80; trial++) {
        const result: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
          {
            id: "latency",
            name: "Latency",
            kind: CanaryMetricKind.SampleSeries,
            direction: CanaryMetricDirection.HigherIsWorse,
            statisticalTest,
            baseline: drawLogNormalSeries(random, 50, 4.0, 0.25),
            canary: drawLogNormalSeries(random, 50, 4.0, 0.25),
          },
        ]);

        if (result.metrics[0]!.status === CanaryMetricStatus.Degraded) {
          degradedCount++;
        }
      }

      expect(degradedCount).toBeLessThanOrEqual(6);
    }
  });
});

describe("CanaryAnalyzer - true regressions & directions", () => {
  test("detects true error rate and exception rate spikes", () => {
    const result: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "error_rate",
        name: "Error Rate",
        kind: CanaryMetricKind.Rate,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 50,
        critical: true,
        baseline: { events: 5, total: 1000 },
        canary: { events: 35, total: 1000 },
      },
      {
        id: "exception_rate",
        name: "Exception Rate",
        kind: CanaryMetricKind.Rate,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 50,
        critical: true,
        baseline: { events: 2, total: 1000 },
        canary: { events: 25, total: 1000 },
      },
    ]);

    expect(result.verdict).toBe(CanaryVerdict.Fail);
    expect(result.score).toBe(0);
    expect(result.criticalFailures).toEqual(["error_rate", "exception_rate"]);
    expect(result.counts.degraded).toBe(2);
    expect(result.metrics[0]!.status).toBe(CanaryMetricStatus.Degraded);
    expect(result.metrics[0]!.pValue).toBeLessThan(0.0001);
    expect(result.metrics[0]!.explanation).toContain("Error Rate degraded");
    expect(result.metrics[1]!.status).toBe(CanaryMetricStatus.Degraded);
  });

  test("detects true latency shift and heavy-tail-only spike", () => {
    const random: SeededRandom = seededRandom(1321512);

    // Clear median/mean latency regression (+60% shift)
    const medianShift: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "latency_p99",
        name: "Latency p99",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        unit: "ms",
        baseline: drawNormalSeries(random, 40, 120, 12),
        canary: drawNormalSeries(random, 40, 192, 15),
      },
    ]);

    expect(medianShift.verdict).toBe(CanaryVerdict.Fail);
    expect(medianShift.score).toBe(0);
    expect(medianShift.metrics[0]!.status).toBe(CanaryMetricStatus.Degraded);
    expect(medianShift.metrics[0]!.explanation).toContain(
      "Latency p99 degraded",
    );
    expect(medianShift.metrics[0]!.explanation).toContain("ms");

    // Heavy-tail spike: 85% unchanged around 40ms, 15% of canary requests jump to 350ms
    const baseTail: Array<number> = drawNormalSeries(random, 200, 40, 3);
    const canaryTail: Array<number> = [
      ...drawNormalSeries(random, 170, 40, 3),
      ...drawNormalSeries(random, 30, 350, 20),
    ];
    const tailResult: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "request_latency",
        name: "Request Latency",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        statisticalTest: CanaryStatisticalTest.Combined,
        baseline: baseTail,
        canary: canaryTail,
      },
    ]);

    expect(tailResult.verdict).toBe(CanaryVerdict.Fail);
    expect(tailResult.metrics[0]!.status).toBe(CanaryMetricStatus.Degraded);
  });

  test("handles LowerIsWorse (degradation vs improvement) and TwoSided shifts accurately", () => {
    const random: SeededRandom = seededRandom(1321513);
    const baseHitRate: Array<number> = drawNormalSeries(random, 50, 0.92, 0.02);
    const degradedHitRate: Array<number> = drawNormalSeries(
      random,
      50,
      0.75,
      0.02,
    );
    const improvedHitRate: Array<number> = drawNormalSeries(
      random,
      50,
      0.98,
      0.01,
    );

    const dropRes: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "cache_hit_ratio",
        name: "Cache Hit Ratio",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.LowerIsWorse,
        baseline: baseHitRate,
        canary: degradedHitRate,
      },
    ]);
    expect(dropRes.verdict).toBe(CanaryVerdict.Fail);
    expect(dropRes.metrics[0]!.status).toBe(CanaryMetricStatus.Degraded);

    const improvedRes: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "cache_hit_ratio",
        name: "Cache Hit Ratio",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.LowerIsWorse,
        baseline: baseHitRate,
        canary: improvedHitRate,
      },
    ]);
    expect(improvedRes.verdict).toBe(CanaryVerdict.Pass);
    expect(improvedRes.score).toBe(100);
    expect(improvedRes.counts.improved).toBe(1);
    expect(improvedRes.metrics[0]!.status).toBe(CanaryMetricStatus.Improved);

    // TwoSided degrades on BOTH upward and downward shifts.
    const twoSidedUp: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "payload_bytes",
        name: "Payload Size",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.TwoSided,
        baseline: drawNormalSeries(random, 50, 1000, 30),
        canary: drawNormalSeries(random, 50, 1400, 30),
      },
    ]);
    expect(twoSidedUp.metrics[0]!.status).toBe(CanaryMetricStatus.Degraded);

    const twoSidedDown: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "payload_bytes",
        name: "Payload Size",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.TwoSided,
        baseline: drawNormalSeries(random, 50, 1000, 30),
        canary: drawNormalSeries(random, 50, 600, 30),
      },
    ]);
    expect(twoSidedDown.metrics[0]!.status).toBe(CanaryMetricStatus.Degraded);
  });
});

describe("CanaryAnalyzer - effect-size floor prevents trivial false fails", () => {
  test("passes tiny statistically significant latency shift on large cohorts when below effect-size floor", () => {
    const random: SeededRandom = seededRandom(1321514);
    // n = 2000 each, mean shifts only 0.6ms on 100ms (+0.6%) with sd = 5ms -> p < 0.001, yet trivial.
    const baseline: Array<number> = drawNormalSeries(random, 2000, 100.0, 5.0);
    const canary: Array<number> = drawNormalSeries(random, 2000, 100.6, 5.0);

    const result: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "latency_ms",
        name: "Latency",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        unit: "ms",
        baseline,
        canary,
      },
    ]);

    const metric: CanaryMetricEvaluation = result.metrics[0]!;
    expect(metric.pValue).toBeLessThan(0.01);
    expect(metric.status).toBe(CanaryMetricStatus.Pass);
    expect(metric.explanation).toContain("below practical effect-size floor");
    expect(result.verdict).toBe(CanaryVerdict.Pass);
    expect(result.score).toBe(100);
  });

  test("passes tiny statistically significant error-rate nudge on huge traffic when below practical floor", () => {
    // 100k requests each: 1.00% -> 1.09% is statistically significant (p ~ 0.048) yet < 0.2pp / < 10% floor.
    const result: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "error_rate",
        name: "Error Rate",
        kind: CanaryMetricKind.Rate,
        direction: CanaryMetricDirection.HigherIsWorse,
        critical: true,
        baseline: { events: 1000, total: 100_000 },
        canary: { events: 1090, total: 100_000 },
      },
    ]);

    expect(result.verdict).toBe(CanaryVerdict.Pass);
    expect(result.metrics[0]!.status).toBe(CanaryMetricStatus.Pass);
  });

  test("respects minAbsoluteShift floor (e.g. 1.0ms -> 1.5ms +50% ignored when minAbsoluteShift=5ms)", () => {
    const random: SeededRandom = seededRandom(1321515);
    const result: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "fast_op_latency",
        name: "Fast Op Latency",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        minAbsoluteShift: 5,
        unit: "ms",
        baseline: drawNormalSeries(random, 50, 1.0, 0.1),
        canary: drawNormalSeries(random, 50, 1.5, 0.1),
      },
    ]);

    expect(result.verdict).toBe(CanaryVerdict.Pass);
    expect(result.metrics[0]!.status).toBe(CanaryMetricStatus.Pass);
  });
});

describe("CanaryAnalyzer - minimum sample floors and InsufficientData", () => {
  test("marks small sample series and low-traffic rate cohorts as InsufficientData", () => {
    const result: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "error_rate",
        name: "Error Rate",
        kind: CanaryMetricKind.Rate,
        direction: CanaryMetricDirection.HigherIsWorse,
        critical: true,
        minSampleSize: 30,
        baseline: { events: 1, total: 500 },
        canary: { events: 0, total: 12 },
      },
      {
        id: "latency_p99",
        name: "Latency p99",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        minSampleSize: 10,
        baseline: [100, 105, 110, 98, 102, 101, 99, 104, 103, 106],
        canary: [100, 105, 110],
      },
    ]);

    expect(result.verdict).toBe(CanaryVerdict.InsufficientData);
    expect(result.score).toBe(0);
    expect(result.counts.insufficientData).toBe(2);
    expect(result.insufficientCriticalMetrics).toEqual(["error_rate"]);
  });

  test("refuses to auto-pass when a critical guardrail lacks data unless requireCriticalMetricsData=false", () => {
    const random: SeededRandom = seededRandom(1321516);
    const metrics: Array<CanaryMetricInput> = [
      {
        id: "error_rate",
        name: "Error Rate",
        kind: CanaryMetricKind.Rate,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 20,
        critical: true,
        baseline: { events: 0, total: 1000 },
        canary: { events: 0, total: 5 }, // below minSampleSize=30
      },
      {
        id: "latency_p95",
        name: "Latency p95",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 80,
        baseline: drawNormalSeries(random, 40, 50, 5),
        canary: drawNormalSeries(random, 40, 50, 5),
      },
    ];

    const strictResult: CanaryAnalysisResult = CanaryAnalyzer.evaluate(metrics);
    expect(strictResult.verdict).toBe(CanaryVerdict.InsufficientData);
    expect(strictResult.insufficientCriticalMetrics).toEqual(["error_rate"]);

    const relaxedResult: CanaryAnalysisResult = CanaryAnalyzer.evaluate(
      metrics,
      { requireCriticalMetricsData: false },
    );
    expect(relaxedResult.verdict).toBe(CanaryVerdict.Pass);
    expect(relaxedResult.score).toBe(100);
  });

  test("scores remaining metrics when a small non-critical metric lacks data, and returns InsufficientData on empty input", () => {
    const result: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "error_rate",
        name: "Error Rate",
        kind: CanaryMetricKind.Rate,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 80,
        critical: true,
        baseline: { events: 5, total: 1000 },
        canary: { events: 5, total: 1000 },
      },
      {
        id: "optional_saturation",
        name: "Optional Saturation",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 20,
        critical: false,
        baseline: [],
        canary: [],
      },
    ]);

    expect(result.verdict).toBe(CanaryVerdict.Pass);
    expect(result.score).toBe(100);
    expect(result.counts.insufficientData).toBe(1);

    const empty: CanaryAnalysisResult = CanaryAnalyzer.evaluate([]);
    expect(empty.verdict).toBe(CanaryVerdict.InsufficientData);
    expect(empty.score).toBe(0);
  });
});

describe("CanaryAnalyzer - critical fail-fast, weighted scoring, and Marginal zone", () => {
  test("critical metric degradation immediately fails canary with score 0 even when 90% weight passes", () => {
    const random: SeededRandom = seededRandom(1321518);
    const result: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "critical_errors",
        name: "Critical Error Rate",
        kind: CanaryMetricKind.Rate,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 10,
        critical: true,
        baseline: { events: 2, total: 1000 },
        canary: { events: 45, total: 1000 },
      },
      {
        id: "latency_p50",
        name: "Latency p50",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 30,
        baseline: drawNormalSeries(random, 40, 20, 2),
        canary: drawNormalSeries(random, 40, 20, 2),
      },
      {
        id: "latency_p95",
        name: "Latency p95",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 30,
        baseline: drawNormalSeries(random, 40, 60, 5),
        canary: drawNormalSeries(random, 40, 60, 5),
      },
      {
        id: "cpu",
        name: "CPU",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 30,
        baseline: drawNormalSeries(random, 40, 0.4, 0.03),
        canary: drawNormalSeries(random, 40, 0.4, 0.03),
      },
    ]);

    expect(result.verdict).toBe(CanaryVerdict.Fail);
    expect(result.score).toBe(0);
    expect(result.rawScore).toBe(90);
    expect(result.criticalFailures).toEqual(["critical_errors"]);
    expect(result.summary).toContain("Critical Error Rate");
  });

  test("critical metric degradation still fails immediately even when other metrics are InsufficientData", () => {
    const result: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "critical_errors",
        name: "Error Rate",
        kind: CanaryMetricKind.Rate,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 10,
        critical: true,
        baseline: { events: 0, total: 500 },
        canary: { events: 30, total: 500 },
      },
      {
        id: "missing_sli",
        name: "Missing SLI",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 90,
        baseline: [],
        canary: [],
      },
    ]);

    expect(result.verdict).toBe(CanaryVerdict.Fail);
    expect(result.score).toBe(0);
    expect(result.criticalFailures).toEqual(["critical_errors"]);
  });

  test("weighted scorecard distinguishes Pass (>=75), Marginal (50-75), and Fail (<50)", () => {
    const random: SeededRandom = seededRandom(1321519);
    const same: () => { baseline: Array<number>; canary: Array<number> } = (): {
      baseline: Array<number>;
      canary: Array<number>;
    } => {
      return {
        baseline: drawNormalSeries(random, 40, 100, 5),
        canary: drawNormalSeries(random, 40, 100, 5),
      };
    };
    const degraded: () => {
      baseline: Array<number>;
      canary: Array<number>;
    } = (): { baseline: Array<number>; canary: Array<number> } => {
      return {
        baseline: drawNormalSeries(random, 40, 100, 5),
        canary: drawNormalSeries(random, 40, 180, 5),
      };
    };

    // Pass: weight 15 degrades -> 85/100 -> Pass
    const passRes: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "m1",
        name: "M1",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 40,
        ...same(),
      },
      {
        id: "m2",
        name: "M2",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 25,
        ...same(),
      },
      {
        id: "m3",
        name: "M3",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 20,
        ...same(),
      },
      {
        id: "m4",
        name: "M4",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 15,
        ...degraded(),
      },
    ]);
    expect(passRes.score).toBe(85);
    expect(passRes.verdict).toBe(CanaryVerdict.Pass);

    // Marginal: weight 40 degrades -> 60/100 -> Marginal
    const marginalRes: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "m1",
        name: "M1",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 40,
        ...degraded(),
      },
      {
        id: "m2",
        name: "M2",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 25,
        ...same(),
      },
      {
        id: "m3",
        name: "M3",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 20,
        ...same(),
      },
      {
        id: "m4",
        name: "M4",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 15,
        ...same(),
      },
    ]);
    expect(marginalRes.score).toBe(60);
    expect(marginalRes.verdict).toBe(CanaryVerdict.Marginal);
    expect(marginalRes.summary).toContain("marginal");

    // Fail: weight 40 + 25 degrade -> 35/100 -> Fail
    const failRes: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "m1",
        name: "M1",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 40,
        ...degraded(),
      },
      {
        id: "m2",
        name: "M2",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 25,
        ...degraded(),
      },
      {
        id: "m3",
        name: "M3",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 20,
        ...same(),
      },
      {
        id: "m4",
        name: "M4",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        weight: 15,
        ...same(),
      },
    ]);
    expect(failRes.score).toBe(35);
    expect(failRes.verdict).toBe(CanaryVerdict.Fail);
  });
});

describe("CanaryAnalyzer - numerical stability, edge cases, and determinism", () => {
  test("handles constant arrays, all-zero baselines, NaN/Infinity contamination, and outlier filters cleanly", () => {
    // Constant identical arrays -> Pass
    const constSame: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "const_same",
        name: "Constant Same",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        baseline: new Array<number>(20).fill(42),
        canary: new Array<number>(20).fill(42),
      },
    ]);
    expect(constSame.verdict).toBe(CanaryVerdict.Pass);
    expect(constSame.metrics[0]!.pValue).toBe(1);

    // Constant shifted arrays -> Degraded with finite JSON-safe effectSize
    const constShifted: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "const_shifted",
        name: "Constant Shifted",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        baseline: new Array<number>(20).fill(10),
        canary: new Array<number>(20).fill(20),
      },
    ]);
    expect(constShifted.verdict).toBe(CanaryVerdict.Fail);
    expect(constShifted.metrics[0]!.status).toBe(CanaryMetricStatus.Degraded);
    expect(Number.isFinite(constShifted.metrics[0]!.effectSize)).toBe(true);

    // Zero baseline shifting to non-zero canary -> Degraded (not suppressed by 0 baseline)
    const zeroToPositive: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "queue_depth",
        name: "Queue Depth",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        baseline: new Array<number>(20).fill(0),
        canary: [5, 6, 7, 5, 8, 6, 7, 5, 6, 7, 5, 6, 8, 7, 6, 5, 6, 7, 8, 6],
      },
    ]);
    expect(zeroToPositive.verdict).toBe(CanaryVerdict.Fail);
    expect(zeroToPositive.metrics[0]!.status).toBe(CanaryMetricStatus.Degraded);
    expect(zeroToPositive.metrics[0]!.relativeShift).toBeNull();

    // NaN/Infinity contamination drops sample count below floor -> InsufficientData
    const contaminated: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "dirty_series",
        name: "Dirty Series",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        minSampleSize: 10,
        baseline: [
          10,
          11,
          12,
          Number.NaN,
          Number.POSITIVE_INFINITY,
          Number.NEGATIVE_INFINITY,
          13,
          14,
          Number.NaN,
          Number.NaN,
          Number.NaN,
          Number.NaN,
        ],
        canary: new Array<number>(20).fill(50),
      },
    ]);
    expect(contaminated.verdict).toBe(CanaryVerdict.InsufficientData);

    // MAD outlier filter removes single extreme instrumentation glitch
    const random: SeededRandom = seededRandom(1321520);
    const baseClean: Array<number> = drawNormalSeries(random, 30, 50, 2);
    const canaryWithGlitches: Array<number> = [
      ...drawNormalSeries(random, 28, 50, 2),
      50_000,
      60_000,
    ];
    const filtered: CanaryAnalysisResult = CanaryAnalyzer.evaluate([
      {
        id: "filtered_metric",
        name: "Filtered Metric",
        kind: CanaryMetricKind.SampleSeries,
        direction: CanaryMetricDirection.HigherIsWorse,
        outlierFilter: CanaryOutlierFilter.MAD,
        statisticalTest: CanaryStatisticalTest.WelchTTest,
        baseline: baseClean,
        canary: canaryWithGlitches,
      },
    ]);
    expect(filtered.verdict).toBe(CanaryVerdict.Pass);
    expect(filtered.metrics[0]!.status).toBe(CanaryMetricStatus.Pass);
  });

  test("is strictly deterministic across repeated runs", () => {
    const random: SeededRandom = seededRandom(1321521);
    const scorecard: Array<CanaryMetricInput> = buildHealthyScorecard(random);

    const first: CanaryAnalysisResult = CanaryAnalyzer.evaluate(scorecard);
    const second: CanaryAnalysisResult = CanaryAnalyzer.evaluate(scorecard);

    expect(first).toEqual(second);
  });
});
