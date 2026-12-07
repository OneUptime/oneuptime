import { describe, expect, test } from "@jest/globals";
import {
  FixProductionVerdict,
  MAX_PRODUCTION_SUMMARY_LENGTH,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerdict";
import {
  PROFILE_FIX_THRESHOLDS,
  ProfileMeasure,
  decideProfileBaseline,
  decideProfileVerdict,
  describeProfileCategory,
  describeProfileFunction,
} from "../../../../../Server/Utils/AI/CodeFix/ProfileFixVerdict";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";

const DEPLOYED_AT: Date = new Date("2026-11-01T10:00:00.000Z");
const GRACE_MS: number = PROFILE_FIX_THRESHOLDS.rolloutGraceMinutes * 60 * 1000;
const HOUR_MS: number = 60 * 60 * 1000;

function afterGrace(hours: number): Date {
  return new Date(DEPLOYED_AT.getTime() + GRACE_MS + hours * HOUR_MS);
}

function measure(
  ownShare: number,
  windowSampleCount: number = 1000,
  functionSampleCount: number = 250,
): ProfileMeasure {
  return { ownShare, windowSampleCount, functionSampleCount };
}

describe("ProfileFixVerdict helpers", () => {
  test("describeProfileFunction quotes and collapses whitespace", () => {
    expect(
      describeProfileFunction({
        functionName: "computeInvoiceTotal",
        fileName: "src/billing/invoice.ts",
      }),
    ).toBe('"computeInvoiceTotal"');
  });

  test("describeProfileCategory returns human-readable nouns and falls back cleanly", () => {
    expect(describeProfileCategory("cpu")).toBe("CPU time");
    expect(describeProfileCategory("wall")).toBe("wall time");
    expect(describeProfileCategory("memory")).toBe("memory in use");
    expect(describeProfileCategory("unknown-custom")).toBe("profile time");
    expect(describeProfileCategory(undefined)).toBe("profile time");
  });
});

describe("decideProfileBaseline", () => {
  test("returns null when baseline has enough samples and positive share", () => {
    expect(
      decideProfileBaseline({
        baseline: measure(32, PROFILE_FIX_THRESHOLDS.minWindowSamples),
        functionLabel: '"parsePayload"',
        categoryNoun: "CPU time",
      }),
    ).toBeNull();
  });

  test("returns Unverifiable immediately when window samples are below threshold", () => {
    const verdict: FixProductionVerdict | null = decideProfileBaseline({
      baseline: measure(32, PROFILE_FIX_THRESHOLDS.minWindowSamples - 1),
      functionLabel: '"parsePayload"',
      categoryNoun: "CPU time",
    });

    expect(verdict?.status).toBe(FixProductionStatus.Unverifiable);
    expect(verdict?.summary).toContain("199 profile samples");
  });

  test("returns Unverifiable immediately when baseline ownShare is 0 or NaN", () => {
    const zero: FixProductionVerdict | null = decideProfileBaseline({
      baseline: measure(0, 1000, 0),
      functionLabel: '"parsePayload"',
      categoryNoun: "CPU time",
    });
    const nan: FixProductionVerdict | null = decideProfileBaseline({
      baseline: measure(Number.NaN, 1000, 0),
      functionLabel: '"parsePayload"',
      categoryNoun: "CPU time",
    });

    expect(zero?.status).toBe(FixProductionStatus.Unverifiable);
    expect(zero?.summary).toContain("0%");
    expect(nan?.status).toBe(FixProductionStatus.Unverifiable);
  });
});

describe("decideProfileVerdict", () => {
  const baseArgs: {
    deployedAt: Date;
    baseline: ProfileMeasure;
    deployLabel: string;
    functionLabel: string;
    categoryNoun: string;
  } = {
    deployedAt: DEPLOYED_AT,
    baseline: measure(40, 2000, 800),
    deployLabel: "version 2.3.2",
    functionLabel: '"parsePayload"',
    categoryNoun: "CPU time",
  };

  test("stays Watching before minWatchHours with stable wording across ticks", () => {
    const first: FixProductionVerdict = decideProfileVerdict({
      ...baseArgs,
      now: afterGrace(2),
      sinceDeploy: null,
    });
    const second: FixProductionVerdict = decideProfileVerdict({
      ...baseArgs,
      now: afterGrace(23.9),
      sinceDeploy: measure(5, 5000, 250),
    });

    expect(first.status).toBe(FixProductionStatus.Watching);
    expect(second).toEqual(first);
  });

  test("stays Watching when post-deploy sample count is below floor before maxWatchDays", () => {
    const verdict: FixProductionVerdict = decideProfileVerdict({
      ...baseArgs,
      now: afterGrace(30),
      sinceDeploy: measure(10, PROFILE_FIX_THRESHOLDS.minWindowSamples - 1, 20),
    });

    expect(verdict.status).toBe(FixProductionStatus.Watching);
    expect(verdict.summary).toContain("not enough profile samples");
  });

  test("settles Unverifiable at maxWatchDays if post-deploy sample count is still too low", () => {
    const verdict: FixProductionVerdict = decideProfileVerdict({
      ...baseArgs,
      now: afterGrace(PROFILE_FIX_THRESHOLDS.maxWatchDays * 24),
      sinceDeploy: measure(10, 50, 5),
    });

    expect(verdict.status).toBe(FixProductionStatus.Unverifiable);
    expect(verdict.summary).toContain("50 profile samples");
  });

  test("verifies when ownShare drops by at least minImprovement (25% exact boundary)", () => {
    const verdict: FixProductionVerdict = decideProfileVerdict({
      ...baseArgs,
      now: afterGrace(24),
      // 40 -> 30 is exactly 25% reduction (ratio = 0.75 <= 0.75)
      sinceDeploy: measure(30, 1000, 300),
    });

    expect(verdict.status).toBe(FixProductionStatus.Verified);
    expect(verdict.summary).toContain("fell from 40% to 30%");
  });

  test("verifies when function is completely optimized away (0% share with healthy service samples)", () => {
    const verdict: FixProductionVerdict = decideProfileVerdict({
      ...baseArgs,
      now: afterGrace(24),
      sinceDeploy: measure(0, 1500, 0),
    });

    expect(verdict.status).toBe(FixProductionStatus.Verified);
    expect(verdict.summary).toContain("fell from 40% to 0%");
  });

  test("regresses when ownShare is equal or higher after deploy", () => {
    const equal: FixProductionVerdict = decideProfileVerdict({
      ...baseArgs,
      now: afterGrace(24),
      sinceDeploy: measure(40, 1000, 400),
    });
    const worse: FixProductionVerdict = decideProfileVerdict({
      ...baseArgs,
      now: afterGrace(24),
      sinceDeploy: measure(52, 1000, 520),
    });

    expect(equal.status).toBe(FixProductionStatus.Regressed);
    expect(worse.status).toBe(FixProductionStatus.Regressed);
    expect(worse.summary).toContain("52%");
    expect(worse.summary).toContain("against 40%");
  });

  test("watches marginal drop (< 25%) until maxWatchDays, then settles Unverifiable", () => {
    const midWatch: FixProductionVerdict = decideProfileVerdict({
      ...baseArgs,
      now: afterGrace(48),
      // 40 -> 35 is 12.5% reduction
      sinceDeploy: measure(35, 1000, 350),
    });
    const endWatch: FixProductionVerdict = decideProfileVerdict({
      ...baseArgs,
      now: afterGrace(PROFILE_FIX_THRESHOLDS.maxWatchDays * 24),
      sinceDeploy: measure(35, 1000, 350),
    });

    expect(midWatch.status).toBe(FixProductionStatus.Watching);
    expect(midWatch.summary).toContain("not yet by 25%");
    expect(endWatch.status).toBe(FixProductionStatus.Unverifiable);
    expect(endWatch.summary).toContain("13% lower");
  });

  test("clamps very long function names to MAX_PRODUCTION_SUMMARY_LENGTH", () => {
    const verdict: FixProductionVerdict = decideProfileVerdict({
      ...baseArgs,
      functionLabel: describeProfileFunction({
        functionName: "veryLongFunctionName".repeat(40),
      }),
      now: afterGrace(24),
      sinceDeploy: measure(10, 1000, 100),
    });

    expect(verdict.summary.length).toBeLessThanOrEqual(
      MAX_PRODUCTION_SUMMARY_LENGTH,
    );
  });
});
