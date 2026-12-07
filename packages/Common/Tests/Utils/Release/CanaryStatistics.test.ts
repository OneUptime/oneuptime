import { describe, expect, test } from "@jest/globals";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import {
  MannWhitneyUResult,
  SampleSummaryStats,
  StatisticalAlternative,
  TwoProportionZTestResult,
  WelchTTestResult,
  WilsonInterval,
  computeQuantile,
  computeSummaryStats,
  erfc,
  filterOutliersIqr,
  filterOutliersMad,
  logGamma,
  mannWhitneyUTest,
  normalCdf,
  normalSurvival,
  regularizedIncompleteBeta,
  sanitizeSamples,
  studentTCdf,
  studentTTwoSidedPValue,
  twoProportionZTest,
  welchTTest,
  wilsonConfidenceInterval,
  winsorizeSamples,
} from "../../../Utils/Release/CanaryStatistics";

function sampleStandardNormal(random: SeededRandom): number {
  // Box-Muller transform using the shared deterministic seeded generator.
  const u1: number = Math.max(1e-12, random());
  const u2: number = random();

  return Math.sqrt(-2 * Math.log(u1)) * Math.cos(2 * Math.PI * u2);
}

function sampleNormalArray(
  random: SeededRandom,
  count: number,
  mean: number,
  stdDev: number,
): Array<number> {
  const result: Array<number> = new Array<number>(count);

  for (let i: number = 0; i < count; i++) {
    result[i] = mean + stdDev * sampleStandardNormal(random);
  }

  return result;
}

function sampleLogNormalArray(
  random: SeededRandom,
  count: number,
  mu: number,
  sigma: number,
): Array<number> {
  const result: Array<number> = new Array<number>(count);

  for (let i: number = 0; i < count; i++) {
    result[i] = Math.exp(mu + sigma * sampleStandardNormal(random));
  }

  return result;
}

describe("CanaryStatistics - sanitization and descriptive statistics", () => {
  test("sanitizeSamples strips NaN and infinities without mutating input", () => {
    const input: Array<number> = [
      10,
      Number.NaN,
      20,
      Number.POSITIVE_INFINITY,
      Number.NEGATIVE_INFINITY,
      30,
    ];
    const clean: Array<number> = sanitizeSamples(input);

    expect(clean).toEqual([10, 20, 30]);
    expect(input).toHaveLength(6);
  });

  test("computeSummaryStats computes exact stats, quantiles, IQR, and MAD", () => {
    const stats: SampleSummaryStats = computeSummaryStats([
      10,
      20,
      30,
      40,
      50,
      Number.NaN,
      Number.POSITIVE_INFINITY,
    ]);

    expect(stats.count).toBe(5);
    expect(stats.droppedCount).toBe(2);
    expect(stats.mean).toBeCloseTo(30, 12);
    expect(stats.variance).toBeCloseTo(250, 12);
    expect(stats.stdDev).toBeCloseTo(Math.sqrt(250), 12);
    expect(stats.min).toBe(10);
    expect(stats.max).toBe(50);
    expect(stats.p25).toBeCloseTo(20, 12);
    expect(stats.p50).toBeCloseTo(30, 12);
    expect(stats.p75).toBeCloseTo(40, 12);
    expect(stats.p95).toBeCloseTo(48, 12);
    expect(stats.p99).toBeCloseTo(49.6, 12);
    expect(stats.iqr).toBeCloseTo(20, 12);
    expect(stats.mad).toBeCloseTo(10, 12);
    expect(stats.robustStdDev).toBeCloseTo(14.826, 6);
  });

  test("Welford variance avoids catastrophic cancellation on huge offsets", () => {
    const offset: number = 1e9;
    const stats: SampleSummaryStats = computeSummaryStats([
      offset + 1,
      offset + 2,
      offset + 3,
      offset + 4,
      offset + 5,
    ]);

    expect(stats.mean).toBeCloseTo(offset + 3, 6);
    expect(stats.variance).toBeCloseTo(2.5, 10);
    expect(stats.stdDev).toBeCloseTo(Math.sqrt(2.5), 10);
  });

  test("handles empty, all-NaN, single-element, and constant arrays cleanly", () => {
    const empty: SampleSummaryStats = computeSummaryStats([
      Number.NaN,
      Number.POSITIVE_INFINITY,
    ]);
    expect(empty.count).toBe(0);
    expect(empty.droppedCount).toBe(2);
    expect(Number.isNaN(empty.mean)).toBe(true);
    expect(Number.isNaN(empty.p50)).toBe(true);

    const single: SampleSummaryStats = computeSummaryStats([42]);
    expect(single.count).toBe(1);
    expect(single.mean).toBe(42);
    expect(single.variance).toBe(0);
    expect(single.p50).toBe(42);
    expect(single.p99).toBe(42);
    expect(single.mad).toBe(0);

    const constant: SampleSummaryStats = computeSummaryStats([7, 7, 7, 7, 7]);
    expect(constant.variance).toBe(0);
    expect(constant.iqr).toBe(0);
    expect(constant.mad).toBe(0);
  });

  test("computeQuantile clamps bounds and ignores non-finite values", () => {
    expect(computeQuantile([100, 10, Number.NaN, 50], 0)).toBe(10);
    expect(computeQuantile([100, 10, Number.NaN, 50], 1)).toBe(100);
    expect(computeQuantile([100, 10, Number.NaN, 50], 0.5)).toBe(50);
    expect(Number.isNaN(computeQuantile([], 0.5))).toBe(true);
  });

  test("outlier filtering removes extreme glitches while preserving constant arrays", () => {
    const withSpike: Array<number> = [
      10, 11, 12, 10, 11, 13, 12, 11, 10, 12, 9999,
    ];

    expect(filterOutliersIqr(withSpike)).not.toContain(9999);
    expect(filterOutliersIqr(withSpike).length).toBe(10);

    expect(filterOutliersMad(withSpike)).not.toContain(9999);
    expect(filterOutliersMad(withSpike).length).toBe(10);

    const winsorized: Array<number> = winsorizeSamples(withSpike, 0.05, 0.9);
    expect(winsorized).toHaveLength(withSpike.length);
    expect(Math.max(...winsorized)).toBeLessThan(100);

    // Constant series must never be emptied when IQR=0 or MAD=0.
    const constant: Array<number> = [5, 5, 5, 5, 5, 5];
    expect(filterOutliersIqr(constant)).toEqual(constant);
    expect(filterOutliersMad(constant)).toEqual(constant);
  });
});

describe("CanaryStatistics - special functions accuracy", () => {
  test("logGamma matches exact identities", () => {
    expect(logGamma(1)).toBeCloseTo(0, 12);
    expect(logGamma(2)).toBeCloseTo(0, 12);
    expect(logGamma(0.5)).toBeCloseTo(0.5 * Math.log(Math.PI), 12);
    expect(logGamma(6)).toBeCloseTo(Math.log(120), 12);
    expect(logGamma(10)).toBeCloseTo(Math.log(362880), 11);
    expect(logGamma(0.25)).toBeCloseTo(Math.log(3.625609908221908), 11);
  });

  test("erfc, normalCdf, and normalSurvival match high-precision reference values", () => {
    expect(erfc(0)).toBeCloseTo(1, 14);
    expect(erfc(1)).toBeCloseTo(0.15729920705028513, 12);
    expect(erfc(-1)).toBeCloseTo(2 - 0.15729920705028513, 12);

    expect(normalCdf(0)).toBeCloseTo(0.5, 14);
    expect(normalCdf(1.959963984540054)).toBeCloseTo(0.975, 11);
    expect(normalCdf(-1.959963984540054)).toBeCloseTo(0.025, 11);
    expect(normalCdf(3)).toBeCloseTo(0.9986501019683699, 12);

    // Verify no right-tail catastrophic cancellation at z = 6.
    const tail6: number = normalSurvival(6);
    expect(
      Math.abs(tail6 - 9.86587645037698e-10) / 9.86587645037698e-10,
    ).toBeLessThan(1e-8);

    expect(normalCdf(Number.POSITIVE_INFINITY)).toBe(1);
    expect(normalCdf(Number.NEGATIVE_INFINITY)).toBe(0);
    expect(Number.isNaN(normalCdf(Number.NaN))).toBe(true);
  });

  test("regularizedIncompleteBeta and Student-t p-values match R/SciPy critical values", () => {
    // Symmetric Beta(2, 2) at x = 0.5 is 0.5
    expect(regularizedIncompleteBeta(0.5, 2, 2)).toBeCloseTo(0.5, 12);
    // Uniform Beta(1, 1) at x = 0.3 is 0.3
    expect(regularizedIncompleteBeta(0.3, 1, 1)).toBeCloseTo(0.3, 12);

    // Student-t two-sided 5% critical values
    expect(studentTTwoSidedPValue(1, 1)).toBeCloseTo(0.5, 12);
    expect(studentTTwoSidedPValue(12.706204736432095, 1)).toBeCloseTo(0.05, 9);
    expect(studentTTwoSidedPValue(4.302652729911275, 2)).toBeCloseTo(0.05, 9);
    expect(studentTTwoSidedPValue(2.2281388519649385, 10)).toBeCloseTo(0.05, 9);
    expect(studentTTwoSidedPValue(2.0422724563012373, 30)).toBeCloseTo(0.05, 9);
    expect(studentTTwoSidedPValue(1.9839715184496334, 100)).toBeCloseTo(
      0.05,
      9,
    );

    // Symmetry and extremes
    expect(studentTCdf(0, 10)).toBe(0.5);
    expect(studentTCdf(2.2281388519649385, 10)).toBeCloseTo(0.975, 9);
    expect(studentTCdf(-2.2281388519649385, 10)).toBeCloseTo(0.025, 9);
    expect(studentTTwoSidedPValue(1.959963984540054, 1e9)).toBeCloseTo(0.05, 6);
    expect(studentTTwoSidedPValue(1e12, 50)).toBe(0);
    expect(studentTTwoSidedPValue(1e200, 50)).toBe(0);
  });
});

describe("CanaryStatistics - Mann-Whitney U test", () => {
  test("computes exact p-values matching closed-form combinatorics on small untied samples", () => {
    const small: MannWhitneyUResult = mannWhitneyUTest([1, 2], [3, 4], {
      alternative: StatisticalAlternative.TwoSided,
    });
    expect(small.valid).toBe(true);
    expect(small.method).toBe("exact");
    expect(small.uCanary).toBe(4);
    expect(small.uBaseline).toBe(0);
    expect(small.uStatistic).toBe(0);
    expect(small.rankBiserialCorrelation).toBeCloseTo(1, 12);
    expect(small.commonLanguageEffectSize).toBeCloseTo(1, 12);
    expect(small.pValue).toBeCloseTo(1 / 3, 12);

    // 4 vs 4 completely separated: C(8, 4) = 70 arrangements -> one-sided 1/70, two-sided 2/70.
    const separated: MannWhitneyUResult = mannWhitneyUTest(
      [1, 2, 3, 4],
      [5, 6, 7, 8],
      { alternative: StatisticalAlternative.TwoSided },
    );
    expect(separated.method).toBe("exact");
    expect(separated.uCanary).toBe(16);
    expect(separated.pValue).toBeCloseTo(2 / 70, 12);

    const separatedGreater: MannWhitneyUResult = mannWhitneyUTest(
      [1, 2, 3, 4],
      [5, 6, 7, 8],
      { alternative: StatisticalAlternative.Greater },
    );
    expect(separatedGreater.pValue).toBeCloseTo(1 / 70, 12);

    const separatedLess: MannWhitneyUResult = mannWhitneyUTest(
      [1, 2, 3, 4],
      [5, 6, 7, 8],
      { alternative: StatisticalAlternative.Less },
    );
    expect(separatedLess.pValue).toBeCloseTo(1, 12);

    // Reversed cohorts produce negative rank-biserial correlation.
    const lower: MannWhitneyUResult = mannWhitneyUTest(
      [5, 6, 7, 8],
      [1, 2, 3, 4],
      { alternative: StatisticalAlternative.Less },
    );
    expect(lower.uCanary).toBe(0);
    expect(lower.rankBiserialCorrelation).toBeCloseTo(-1, 12);
    expect(lower.pValue).toBeCloseTo(1 / 70, 12);
  });

  test("handles ties, all-identical constant arrays, empty arrays, and NaN/Infinity", () => {
    const allTied: MannWhitneyUResult = mannWhitneyUTest(
      [10, 10, 10, 10, 10],
      [10, 10, 10, 10, 10],
    );
    expect(allTied.valid).toBe(true);
    expect(allTied.method).toBe("degenerate");
    expect(allTied.pValue).toBe(1);
    expect(allTied.zScore).toBe(0);
    expect(allTied.rankBiserialCorrelation).toBe(0);

    const heavyTies: MannWhitneyUResult = mannWhitneyUTest(
      [10, 10, 10, 10, 10, 20, 20, 20, 20, 20],
      [20, 20, 20, 30, 30, 30, 30, 30, 30, 30],
      { alternative: StatisticalAlternative.Greater },
    );
    expect(heavyTies.valid).toBe(true);
    expect(heavyTies.method).toBe("asymptotic");
    expect(heavyTies.tieCorrectionTerm).toBeGreaterThan(0);
    expect(heavyTies.pValue).toBeLessThan(0.01);
    expect(heavyTies.rankBiserialCorrelation).toBeGreaterThan(0.5);

    const withBadValues: MannWhitneyUResult = mannWhitneyUTest(
      [1, 2, Number.NaN, 3, 4],
      [5, Number.POSITIVE_INFINITY, 6, 7, 8],
    );
    expect(withBadValues.baselineCount).toBe(4);
    expect(withBadValues.canaryCount).toBe(4);
    expect(withBadValues.pValue).toBeCloseTo(2 / 70, 12);

    const empty: MannWhitneyUResult = mannWhitneyUTest([], [1, 2, 3]);
    expect(empty.valid).toBe(false);
    expect(empty.method).toBe("insufficient");
    expect(empty.pValue).toBe(1);
  });

  test("is well-calibrated on identical LogNormal cohorts across 100 seeded trials and detects true shifts", () => {
    const random: SeededRandom = seededRandom(1321501);
    let falsePositives: number = 0;
    const trials: number = 100;

    for (let t: number = 0; t < trials; t++) {
      const baseline: Array<number> = sampleLogNormalArray(
        random,
        60,
        3.5,
        0.5,
      );
      const canary: Array<number> = sampleLogNormalArray(random, 60, 3.5, 0.5);
      const res: MannWhitneyUResult = mannWhitneyUTest(baseline, canary, {
        alternative: StatisticalAlternative.TwoSided,
      });

      if (res.pValue < 0.05) {
        falsePositives++;
      }
    }

    // Nominal alpha is 0.05 (expected ~5 out of 100); guard against systematic inflation.
    expect(falsePositives).toBeLessThanOrEqual(12);

    // True shift: +40% latency across skewed LogNormal samples.
    const baseShifted: Array<number> = sampleLogNormalArray(
      random,
      80,
      3.5,
      0.4,
    );
    const canaryShifted: Array<number> = sampleLogNormalArray(
      random,
      80,
      3.5 + Math.log(1.4),
      0.4,
    );
    const detected: MannWhitneyUResult = mannWhitneyUTest(
      baseShifted,
      canaryShifted,
      { alternative: StatisticalAlternative.Greater },
    );

    expect(detected.pValue).toBeLessThan(0.001);
    expect(detected.rankBiserialCorrelation).toBeGreaterThan(0.3);
  });
});

describe("CanaryStatistics - Welch's t-test", () => {
  test("computes exact Welch-Satterthwaite df, t-statistic, p-value, and Cohen's d", () => {
    const baseline: Array<number> = [10, 12, 11, 13, 14, 12, 11, 13];
    const canary: Array<number> = [20, 25, 22, 28, 30, 19, 24, 26, 27, 23];

    const res: WelchTTestResult = welchTTest(baseline, canary, {
      alternative: StatisticalAlternative.TwoSided,
    });

    expect(res.valid).toBe(true);
    expect(res.baselineMean).toBeCloseTo(12, 12);
    expect(res.canaryMean).toBeCloseTo(24.4, 12);
    expect(res.meanDifference).toBeCloseTo(12.4, 12);
    expect(res.relativeShift).toBeCloseTo(12.4 / 12, 12);

    // Hand-checked Welch formula: var1 = 12/7 = 1.7142857, var2 = 110.4/9 = 12.2666667
    const v1: number = 12 / 7 / 8;
    const v2: number = 110.4 / 9 / 10;
    const expectedSe: number = Math.sqrt(v1 + v2);
    const expectedT: number = 12.4 / expectedSe;
    const expectedDf: number =
      ((v1 + v2) * (v1 + v2)) / ((v1 * v1) / 7 + (v2 * v2) / 9);

    expect(res.standardError).toBeCloseTo(expectedSe, 10);
    expect(res.tStatistic).toBeCloseTo(expectedT, 10);
    expect(res.degreesOfFreedom).toBeCloseTo(expectedDf, 10);
    expect(res.pValue).toBeLessThan(1e-6);
    expect(res.cohensD).toBeGreaterThan(3);

    const pGreater: number = welchTTest(baseline, canary, {
      alternative: StatisticalAlternative.Greater,
    }).pValue;
    const pLess: number = welchTTest(baseline, canary, {
      alternative: StatisticalAlternative.Less,
    }).pValue;

    expect(pGreater + pLess).toBeCloseTo(1, 12);
    expect(pGreater).toBeCloseTo(res.pValue / 2, 12);
  });

  test("handles constant arrays, zero baseline, small samples, and NaN/Infinity without NaN", () => {
    const identicalConst: WelchTTestResult = welchTTest(
      [50, 50, 50, 50],
      [50, 50, 50, 50],
    );
    expect(identicalConst.valid).toBe(true);
    expect(identicalConst.tStatistic).toBe(0);
    expect(identicalConst.pValue).toBe(1);
    expect(identicalConst.cohensD).toBe(0);
    expect(identicalConst.relativeShift).toBe(0);

    const shiftedConst: WelchTTestResult = welchTTest(
      [50, 50, 50, 50],
      [75, 75, 75, 75],
      { alternative: StatisticalAlternative.Greater },
    );
    expect(shiftedConst.valid).toBe(true);
    expect(shiftedConst.pValue).toBe(0);
    expect(shiftedConst.relativeShift).toBeCloseTo(0.5, 12);

    const shiftedConstOpposite: WelchTTestResult = welchTTest(
      [50, 50, 50, 50],
      [75, 75, 75, 75],
      { alternative: StatisticalAlternative.Less },
    );
    expect(shiftedConstOpposite.pValue).toBe(1);

    const zeroBaseline: WelchTTestResult = welchTTest(
      [0, 0, 0, 0],
      [5, 6, 4, 5],
    );
    expect(zeroBaseline.valid).toBe(true);
    expect(zeroBaseline.relativeShift).toBeNull();
    // Exact df = 3, t = 12.2474 -> two-sided p = 0.0011722
    expect(zeroBaseline.degreesOfFreedom).toBeCloseTo(3, 12);
    expect(zeroBaseline.pValue).toBeCloseTo(0.0011722, 6);

    const tooSmall: WelchTTestResult = welchTTest([10], [20, 30]);
    expect(tooSmall.valid).toBe(false);
    expect(tooSmall.pValue).toBe(1);
  });

  test("is well-calibrated on identical Normal distributions across 100 seeded trials", () => {
    const random: SeededRandom = seededRandom(1321502);
    let falsePositives: number = 0;

    for (let t: number = 0; t < 100; t++) {
      const baseline: Array<number> = sampleNormalArray(random, 50, 100, 15);
      const canary: Array<number> = sampleNormalArray(random, 50, 100, 15);
      const res: WelchTTestResult = welchTTest(baseline, canary);

      if (res.pValue < 0.05) {
        falsePositives++;
      }
    }

    expect(falsePositives).toBeLessThanOrEqual(12);
  });
});

describe("CanaryStatistics - two-proportion rate Z-test & Wilson CI", () => {
  test("wilsonConfidenceInterval behaves accurately including 0% and 100% boundaries", () => {
    const zeroCi: WilsonInterval = wilsonConfidenceInterval(0, 100);
    expect(zeroCi.lower).toBe(0);
    expect(zeroCi.upper).toBeGreaterThan(0.03);
    expect(zeroCi.upper).toBeLessThan(0.045);

    const fullCi: WilsonInterval = wilsonConfidenceInterval(100, 100);
    expect(fullCi.upper).toBe(1);
    expect(fullCi.lower).toBeGreaterThan(0.955);
    expect(fullCi.lower).toBeLessThan(0.97);

    const halfCi: WilsonInterval = wilsonConfidenceInterval(50, 100);
    expect(halfCi.lower + halfCi.upper).toBeCloseTo(1, 12);
    expect(halfCi.lower).toBeCloseTo(0.4038, 3);
    expect(halfCi.upper).toBeCloseTo(0.5962, 3);
  });

  test("detects true error-rate spikes and handles identical/zero/extreme-scale cohorts", () => {
    const spike: TwoProportionZTestResult = twoProportionZTest(
      { events: 10, total: 1000 },
      { events: 40, total: 1000 },
      { alternative: StatisticalAlternative.Greater },
    );
    expect(spike.valid).toBe(true);
    expect(spike.method).toBe("two_proportion_z");
    expect(spike.baselineRate).toBeCloseTo(0.01, 12);
    expect(spike.canaryRate).toBeCloseTo(0.04, 12);
    expect(spike.absoluteLift).toBeCloseTo(0.03, 12);
    expect(spike.relativeLift).toBeCloseTo(3, 12);
    expect(spike.pValue).toBeLessThan(0.0001);
    expect(spike.cohensH).toBeGreaterThan(0.18);
    expect(spike.baselineWilsonCI).not.toBeNull();
    expect(spike.canaryWilsonCI).not.toBeNull();

    const identical: TwoProportionZTestResult = twoProportionZTest(
      { events: 15, total: 1000 },
      { events: 15, total: 1000 },
    );
    expect(identical.zScore).toBe(0);
    expect(identical.pValue).toBe(1);
    expect(identical.cohensH).toBeCloseTo(0, 12);

    const allZero: TwoProportionZTestResult = twoProportionZTest(
      { events: 0, total: 500 },
      { events: 0, total: 500 },
    );
    expect(allZero.valid).toBe(true);
    expect(allZero.method).toBe("degenerate");
    expect(allZero.pValue).toBe(1);
    expect(allZero.relativeLift).toBe(0);

    const allOne: TwoProportionZTestResult = twoProportionZTest(
      { events: 100, total: 100 },
      { events: 100, total: 100 },
    );
    expect(allOne.method).toBe("degenerate");
    expect(allOne.pValue).toBe(1);

    // High-volume cohort (10M requests each, 0 vs 50 errors) must NOT underflow to degenerate.
    const hugeScale: TwoProportionZTestResult = twoProportionZTest(
      { events: 0, total: 10_000_000 },
      { events: 50, total: 10_000_000 },
      { alternative: StatisticalAlternative.Greater },
    );
    expect(hugeScale.valid).toBe(true);
    expect(hugeScale.method).toBe("two_proportion_z");
    expect(hugeScale.zScore).toBeGreaterThan(7);
    expect(hugeScale.pValue).toBeLessThan(1e-10);
    expect(hugeScale.relativeLift).toBeNull();
  });

  test("falls back cleanly to Poisson-rate Z-test when events exceed total (e.g. >1 exception per span)", () => {
    const multiException: TwoProportionZTestResult = twoProportionZTest(
      { events: 150, total: 100 },
      { events: 300, total: 100 },
      { alternative: StatisticalAlternative.Greater },
    );
    expect(multiException.valid).toBe(true);
    expect(multiException.method).toBe("poisson_rate_z");
    expect(multiException.baselineRate).toBeCloseTo(1.5, 12);
    expect(multiException.canaryRate).toBeCloseTo(3.0, 12);
    expect(multiException.cohensH).toBeNull();
    expect(multiException.baselineWilsonCI).toBeNull();
    expect(Number.isFinite(multiException.zScore)).toBe(true);
    expect(multiException.pValue).toBeLessThan(1e-9);
  });

  test("handles invalid rate cohort inputs gracefully", () => {
    expect(
      twoProportionZTest({ events: 0, total: 0 }, { events: 1, total: 100 })
        .valid,
    ).toBe(false);
    expect(
      twoProportionZTest({ events: -1, total: 100 }, { events: 1, total: 100 })
        .valid,
    ).toBe(false);
    expect(
      twoProportionZTest(
        { events: Number.NaN, total: 100 },
        { events: 1, total: 100 },
      ).valid,
    ).toBe(false);
  });
});
