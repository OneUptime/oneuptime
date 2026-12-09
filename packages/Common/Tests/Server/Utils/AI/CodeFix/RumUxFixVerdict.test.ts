import { describe, expect, test } from "@jest/globals";
import {
  FixProductionVerdict,
  MAX_PRODUCTION_SUMMARY_LENGTH,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerdict";
import {
  RUM_UX_FIX_THRESHOLDS,
  RumUxMeasure,
  decideRumUxBaseline,
  decideRumUxVerdict,
  describeRumUxSubject,
  formatRumUxConversionRate,
  formatRumUxFrustrationRate,
  formatRumUxVitalValue,
  getWebVitalPoorThreshold,
} from "../../../../../Server/Utils/AI/CodeFix/RumUxFixVerdict";
import { RumUxFixKind } from "../../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";

const DEPLOYED_AT: Date = new Date("2026-11-10T10:00:00.000Z");
const GRACE_MS: number = RUM_UX_FIX_THRESHOLDS.rolloutGraceMinutes * 60 * 1000;
const HOUR_MS: number = 60 * 60 * 1000;

function afterGrace(hours: number): Date {
  return new Date(DEPLOYED_AT.getTime() + GRACE_MS + hours * HOUR_MS);
}

describe("RumUxFixVerdict formatting & subject helpers", () => {
  test("getWebVitalPoorThreshold matches Core Web Vitals Poor limits", () => {
    expect(getWebVitalPoorThreshold("lcp")).toBe(4000);
    expect(getWebVitalPoorThreshold("inp")).toBe(500);
    expect(getWebVitalPoorThreshold("cls")).toBe(0.25);
  });

  test("formats frustration rates, Web Vital values, and conversion rates cleanly", () => {
    expect(formatRumUxFrustrationRate(0)).toBe("0/session");
    expect(formatRumUxFrustrationRate(-1)).toBe("0/session");
    expect(formatRumUxFrustrationRate(Number.NaN)).toBe("0/session");
    expect(formatRumUxFrustrationRate(0.004)).toBe("<0.01/session");
    expect(formatRumUxFrustrationRate(0.456)).toBe("0.46/session");

    expect(formatRumUxVitalValue("lcp", 4215.4)).toBe("4,215\u00A0ms");
    expect(formatRumUxVitalValue("inp", 520)).toBe("520\u00A0ms");
    expect(formatRumUxVitalValue("cls", 0.3126)).toBe("0.313");
    expect(formatRumUxVitalValue("cls", Number.NaN)).toBe("0.000");

    expect(formatRumUxConversionRate(0)).toBe("0%");
    expect(formatRumUxConversionRate(-5)).toBe("0%");
    expect(formatRumUxConversionRate(64.24)).toBe("64.2%");
    expect(formatRumUxConversionRate(100)).toBe("100%");
    expect(formatRumUxConversionRate(120)).toBe("100%");
  });

  test("describeRumUxSubject formats all three kinds and sanitizes untrusted names", () => {
    expect(
      describeRumUxSubject({
        kind: RumUxFixKind.Frustration,
        route: "/checkout",
        rumApplicationName: "storefront-web",
      }),
    ).toBe('user frustration on "/checkout" in "storefront-web"');

    expect(
      describeRumUxSubject({
        kind: RumUxFixKind.Frustration,
      }),
    ).toBe("user frustration");

    expect(
      describeRumUxSubject({
        kind: RumUxFixKind.WebVitals,
        vitalKey: "inp",
        route: "/products/:id",
        rumApplicationName: "storefront-web",
      }),
    ).toBe('p75 INP on "/products/:id" in "storefront-web"');

    expect(
      describeRumUxSubject({
        kind: RumUxFixKind.WebVitals,
        vitalName: "web_vital.lcp",
      }),
    ).toBe('p75 "web_vital.lcp"');

    expect(
      describeRumUxSubject({
        kind: RumUxFixKind.Funnel,
        fromStepName: "/cart",
        toStepName: "/checkout/confirm",
        rumApplicationName: "storefront-web",
      }),
    ).toBe(
      'funnel conversion "/cart -> /checkout/confirm" in "storefront-web"',
    );

    expect(
      describeRumUxSubject({
        kind: RumUxFixKind.Funnel,
        funnelName: "Checkout Funnel",
      }),
    ).toBe('funnel conversion for "Checkout Funnel"');
  });
});

describe("decideRumUxBaseline", () => {
  test("Frustration rejects thin sessions and zero/NaN baseline rate, accepts elevated baseline", () => {
    expect(
      decideRumUxBaseline({
        kind: RumUxFixKind.Frustration,
        baseline: {
          value: 0.4,
          sampleCount: RUM_UX_FIX_THRESHOLDS.minFrustrationSessions - 1,
        },
        subjectLabel: 'user frustration on "/checkout"',
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);

    expect(
      decideRumUxBaseline({
        kind: RumUxFixKind.Frustration,
        baseline: { value: 0, sampleCount: 100 },
        subjectLabel: 'user frustration on "/checkout"',
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);

    expect(
      decideRumUxBaseline({
        kind: RumUxFixKind.Frustration,
        baseline: { value: Number.NaN, sampleCount: 100 },
        subjectLabel: 'user frustration on "/checkout"',
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);

    expect(
      decideRumUxBaseline({
        kind: RumUxFixKind.Frustration,
        baseline: {
          value: 0.35,
          sampleCount: RUM_UX_FIX_THRESHOLDS.minFrustrationSessions,
        },
        subjectLabel: 'user frustration on "/checkout"',
      }),
    ).toBeNull();
  });

  test("WebVitals rejects thin samples or non-positive p75, accepts valid baseline", () => {
    expect(
      decideRumUxBaseline({
        kind: RumUxFixKind.WebVitals,
        baseline: {
          value: 4500,
          sampleCount: RUM_UX_FIX_THRESHOLDS.minWebVitalSamples - 1,
        },
        vitalKey: "lcp",
        subjectLabel: 'p75 LCP on "/home"',
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);

    expect(
      decideRumUxBaseline({
        kind: RumUxFixKind.WebVitals,
        baseline: { value: 0, sampleCount: 200 },
        vitalKey: "cls",
        subjectLabel: 'p75 CLS on "/home"',
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);

    expect(
      decideRumUxBaseline({
        kind: RumUxFixKind.WebVitals,
        baseline: {
          value: 0.32,
          sampleCount: RUM_UX_FIX_THRESHOLDS.minWebVitalSamples,
        },
        vitalKey: "cls",
        subjectLabel: 'p75 CLS on "/home"',
      }),
    ).toBeNull();
  });

  test("Funnel rejects thin sessions, missing prior target, or non-drop baseline", () => {
    expect(
      decideRumUxBaseline({
        kind: RumUxFixKind.Funnel,
        baseline: {
          value: 45,
          sampleCount: RUM_UX_FIX_THRESHOLDS.minFunnelSessions - 1,
        },
        targetValue: 70,
        subjectLabel: 'funnel conversion "/cart -> /checkout"',
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);

    expect(
      decideRumUxBaseline({
        kind: RumUxFixKind.Funnel,
        baseline: { value: 69.5, sampleCount: 150 },
        targetValue: 70,
        subjectLabel: 'funnel conversion "/cart -> /checkout"',
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);

    expect(
      decideRumUxBaseline({
        kind: RumUxFixKind.Funnel,
        baseline: { value: 50, sampleCount: 150 },
        targetValue: undefined,
        subjectLabel: 'funnel conversion "/cart -> /checkout"',
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);

    expect(
      decideRumUxBaseline({
        kind: RumUxFixKind.Funnel,
        baseline: {
          value: 50,
          sampleCount: RUM_UX_FIX_THRESHOLDS.minFunnelSessions,
        },
        targetValue: 70,
        subjectLabel: 'funnel conversion "/cart -> /checkout"',
      }),
    ).toBeNull();
  });
});

describe("decideRumUxVerdict: Frustration", () => {
  const subjectLabel: string =
    'user frustration on "/checkout" in "storefront-web"';
  const baseline: RumUxMeasure = { value: 0.5, sampleCount: 200 };

  test("stays Watching before minWatchHours with identical wording across checks", () => {
    const first: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Frustration,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(2),
      baseline,
      sinceDeploy: null,
      deployLabel: "version 2.1.0",
      subjectLabel,
    });
    const second: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Frustration,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(23.5),
      baseline,
      sinceDeploy: { value: 0.05, sampleCount: 500 },
      deployLabel: "version 2.1.0",
      subjectLabel,
    });

    expect(first.status).toBe(FixProductionStatus.Watching);
    expect(second).toEqual(first);
  });

  test("verifies when frustration rate drops by >=40% relative (including exact boundary and 0)", () => {
    const boundary: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Frustration,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline,
      sinceDeploy: { value: 0.3, sampleCount: 120 }, // exact 40% drop
      deployLabel: "version 2.1.0",
      subjectLabel,
    });
    const zero: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Frustration,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline,
      sinceDeploy: { value: 0, sampleCount: 120 },
      deployLabel: "version 2.1.0",
      subjectLabel,
    });

    expect(boundary.status).toBe(FixProductionStatus.Verified);
    expect(boundary.summary).toContain("0.50/session");
    expect(boundary.summary).toContain("0.30/session");
    expect(zero.status).toBe(FixProductionStatus.Verified);
    expect(zero.summary).toContain("0/session");
  });

  test("verifies when frustration rate drops from above floor to/below healthy floor even if <40% relative", () => {
    const verdict: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Frustration,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 0.03, sampleCount: 400 },
      sinceDeploy: {
        value: RUM_UX_FIX_THRESHOLDS.frustrationHealthyFloorRate,
        sampleCount: 400,
      }, // 33% relative drop, hits floor 0.02
      deployLabel: "version 2.1.0",
      subjectLabel,
    });

    expect(verdict.status).toBe(FixProductionStatus.Verified);
  });

  test("does NOT false-verify when baseline was already below healthy floor and stayed unchanged", () => {
    const verdict: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Frustration,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 0.015, sampleCount: 400 },
      sinceDeploy: { value: 0.015, sampleCount: 400 },
      deployLabel: "version 2.1.0",
      subjectLabel,
    });

    expect(verdict.status).toBe(FixProductionStatus.Regressed);
  });

  test("regresses when frustration stays at baseline or worsens", () => {
    const unchanged: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Frustration,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline,
      sinceDeploy: { value: 0.5, sampleCount: 120 },
      deployLabel: "version 2.1.0",
      subjectLabel,
    });
    const worsened: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Frustration,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline,
      sinceDeploy: { value: 0.72, sampleCount: 120 },
      deployLabel: "version 2.1.0",
      subjectLabel,
    });

    expect(unchanged.status).toBe(FixProductionStatus.Regressed);
    expect(worsened.status).toBe(FixProductionStatus.Regressed);
  });

  test("watches marginal drops until maxWatchDays, then settles Unverifiable", () => {
    const mid: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Frustration,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(48),
      baseline,
      sinceDeploy: { value: 0.4, sampleCount: 120 }, // 20% drop (< 40%)
      deployLabel: "version 2.1.0",
      subjectLabel,
    });
    const end: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Frustration,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(RUM_UX_FIX_THRESHOLDS.maxWatchDays * 24),
      baseline,
      sinceDeploy: { value: 0.4, sampleCount: 120 },
      deployLabel: "version 2.1.0",
      subjectLabel,
    });

    expect(mid.status).toBe(FixProductionStatus.Watching);
    expect(end.status).toBe(FixProductionStatus.Unverifiable);
    expect(end.summary).toContain("20% lower");
  });

  test("watches thin post-deploy sessions until maxWatchDays, then Unverifiable", () => {
    const mid: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Frustration,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(36),
      baseline,
      sinceDeploy: {
        value: 0.05,
        sampleCount: RUM_UX_FIX_THRESHOLDS.minFrustrationSessions - 1,
      },
      deployLabel: "version 2.1.0",
      subjectLabel,
    });
    const end: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Frustration,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(RUM_UX_FIX_THRESHOLDS.maxWatchDays * 24),
      baseline,
      sinceDeploy: {
        value: 0.05,
        sampleCount: RUM_UX_FIX_THRESHOLDS.minFrustrationSessions - 1,
      },
      deployLabel: "version 2.1.0",
      subjectLabel,
    });

    expect(mid.status).toBe(FixProductionStatus.Watching);
    expect(end.status).toBe(FixProductionStatus.Unverifiable);
  });
});

describe("decideRumUxVerdict: Web Vitals (LCP, INP, CLS)", () => {
  test("LCP verifies when dropping out of Poor (even <15%) or improving >=15%", () => {
    const outOfPoor: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.WebVitals,
      vitalKey: "lcp",
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 4200, sampleCount: 200 },
      sinceDeploy: { value: 3900, sampleCount: 150 }, // 7.1% improvement, <= 4000ms
      deployLabel: "version 3.0.0",
      subjectLabel: 'p75 LCP on "/home"',
    });
    const improved15: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.WebVitals,
      vitalKey: "lcp",
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 3400, sampleCount: 200 },
      sinceDeploy: { value: 2850, sampleCount: 150 }, // 16.2% improvement
      deployLabel: "version 3.0.0",
      subjectLabel: 'p75 LCP on "/home"',
    });
    const bigDropStillPoor: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.WebVitals,
      vitalKey: "lcp",
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 6000, sampleCount: 200 },
      sinceDeploy: { value: 4800, sampleCount: 150 }, // 20% improvement
      deployLabel: "version 3.0.0",
      subjectLabel: 'p75 LCP on "/home"',
    });

    expect(outOfPoor.status).toBe(FixProductionStatus.Verified);
    expect(outOfPoor.summary).toContain("out of Poor");
    expect(improved15.status).toBe(FixProductionStatus.Verified);
    expect(bigDropStillPoor.status).toBe(FixProductionStatus.Verified);
  });

  test("LCP regresses when staying Poor (<15% drop) or worsening", () => {
    const stayedPoor: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.WebVitals,
      vitalKey: "lcp",
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 4800, sampleCount: 200 },
      sinceDeploy: { value: 4550, sampleCount: 150 }, // 5.2% drop, still > 4000ms
      deployLabel: "version 3.0.0",
      subjectLabel: 'p75 LCP on "/home"',
    });
    const worsened: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.WebVitals,
      vitalKey: "lcp",
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 3200, sampleCount: 200 },
      sinceDeploy: { value: 3500, sampleCount: 150 },
      deployLabel: "version 3.0.0",
      subjectLabel: 'p75 LCP on "/home"',
    });

    expect(stayedPoor.status).toBe(FixProductionStatus.Regressed);
    expect(stayedPoor.summary).toContain("remained Poor");
    expect(worsened.status).toBe(FixProductionStatus.Regressed);
  });

  test("INP verifies out-of-Poor (<=500ms) and regresses when still Poor or worse", () => {
    const verified: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.WebVitals,
      vitalKey: "inp",
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 640, sampleCount: 100 },
      sinceDeploy: { value: 460, sampleCount: 100 },
      deployLabel: "version 3.1.0",
      subjectLabel: 'p75 INP on "/search"',
    });
    const regressed: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.WebVitals,
      vitalKey: "inp",
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 640, sampleCount: 100 },
      sinceDeploy: { value: 600, sampleCount: 100 }, // 6.25% drop, still > 500ms
      deployLabel: "version 3.1.0",
      subjectLabel: 'p75 INP on "/search"',
    });

    expect(verified.status).toBe(FixProductionStatus.Verified);
    expect(regressed.status).toBe(FixProductionStatus.Regressed);
  });

  test("CLS verifies out-of-Poor (<=0.25) or >=15% drop, regresses when still Poor, watches marginal outside Poor", () => {
    const verifiedOutOfPoor: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.WebVitals,
      vitalKey: "cls",
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 0.34, sampleCount: 100 },
      sinceDeploy: { value: 0.21, sampleCount: 100 },
      deployLabel: "version 3.2.0",
      subjectLabel: 'p75 CLS on "/feed"',
    });
    const verifiedRelative: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.WebVitals,
      vitalKey: "cls",
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 0.2, sampleCount: 100 },
      sinceDeploy: { value: 0.16, sampleCount: 100 }, // 20% improvement
      deployLabel: "version 3.2.0",
      subjectLabel: 'p75 CLS on "/feed"',
    });
    const regressedPoor: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.WebVitals,
      vitalKey: "cls",
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { value: 0.34, sampleCount: 100 },
      sinceDeploy: { value: 0.31, sampleCount: 100 }, // 8.8% drop, still > 0.25
      deployLabel: "version 3.2.0",
      subjectLabel: 'p75 CLS on "/feed"',
    });
    const marginalWatching: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.WebVitals,
      vitalKey: "cls",
      deployedAt: DEPLOYED_AT,
      now: afterGrace(48),
      baseline: { value: 0.2, sampleCount: 100 },
      sinceDeploy: { value: 0.185, sampleCount: 100 }, // 7.5% drop, not Poor
      deployLabel: "version 3.2.0",
      subjectLabel: 'p75 CLS on "/feed"',
    });
    const marginalExpired: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.WebVitals,
      vitalKey: "cls",
      deployedAt: DEPLOYED_AT,
      now: afterGrace(RUM_UX_FIX_THRESHOLDS.maxWatchDays * 24),
      baseline: { value: 0.2, sampleCount: 100 },
      sinceDeploy: { value: 0.185, sampleCount: 100 },
      deployLabel: "version 3.2.0",
      subjectLabel: 'p75 CLS on "/feed"',
    });

    expect(verifiedOutOfPoor.status).toBe(FixProductionStatus.Verified);
    expect(verifiedRelative.status).toBe(FixProductionStatus.Verified);
    expect(regressedPoor.status).toBe(FixProductionStatus.Regressed);
    expect(marginalWatching.status).toBe(FixProductionStatus.Watching);
    expect(marginalExpired.status).toBe(FixProductionStatus.Unverifiable);
  });

  test("Web Vitals watches thin samples until maxWatchDays, then settles Unverifiable", () => {
    const watching: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.WebVitals,
      vitalKey: "lcp",
      deployedAt: DEPLOYED_AT,
      now: afterGrace(30),
      baseline: { value: 4500, sampleCount: 100 },
      sinceDeploy: {
        value: 2000,
        sampleCount: RUM_UX_FIX_THRESHOLDS.minWebVitalSamples - 1,
      },
      deployLabel: "version 3.0.0",
      subjectLabel: 'p75 LCP on "/home"',
    });
    const unverifiable: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.WebVitals,
      vitalKey: "lcp",
      deployedAt: DEPLOYED_AT,
      now: afterGrace(RUM_UX_FIX_THRESHOLDS.maxWatchDays * 24),
      baseline: { value: 4500, sampleCount: 100 },
      sinceDeploy: {
        value: 2000,
        sampleCount: RUM_UX_FIX_THRESHOLDS.minWebVitalSamples - 1,
      },
      deployLabel: "version 3.0.0",
      subjectLabel: 'p75 LCP on "/home"',
    });

    expect(watching.status).toBe(FixProductionStatus.Watching);
    expect(unverifiable.status).toBe(FixProductionStatus.Unverifiable);
  });
});

describe("decideRumUxVerdict: Funnel", () => {
  const subjectLabel: string =
    'funnel conversion "/cart -> /checkout" in "storefront-web"';
  // Prior healthy 70%, dropped to 50% (20pp drop). 50% recovery => >= 60%.
  const baseline: RumUxMeasure = { value: 50, sampleCount: 250 };
  const targetValue: number = 70;

  test("verifies when >=50% of prior conversion drop is recovered (exact boundary and full recovery)", () => {
    const halfRecovered: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Funnel,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline,
      targetValue,
      sinceDeploy: { value: 60, sampleCount: 180 }, // +10pp / 20pp = 50%
      deployLabel: "version 4.0.0",
      subjectLabel,
    });
    const fullRecovered: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Funnel,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline,
      targetValue,
      sinceDeploy: { value: 72, sampleCount: 180 },
      deployLabel: "version 4.0.0",
      subjectLabel,
    });

    expect(halfRecovered.status).toBe(FixProductionStatus.Verified);
    expect(halfRecovered.summary).toContain("50.0%");
    expect(halfRecovered.summary).toContain("60.0%");
    expect(fullRecovered.status).toBe(FixProductionStatus.Verified);
  });

  test("regresses when conversion stays depressed or drops further", () => {
    const stayedFlat: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Funnel,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline,
      targetValue,
      sinceDeploy: { value: 50, sampleCount: 180 },
      deployLabel: "version 4.0.0",
      subjectLabel,
    });
    const droppedMore: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Funnel,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline,
      targetValue,
      sinceDeploy: { value: 41.5, sampleCount: 180 },
      deployLabel: "version 4.0.0",
      subjectLabel,
    });

    expect(stayedFlat.status).toBe(FixProductionStatus.Regressed);
    expect(droppedMore.status).toBe(FixProductionStatus.Regressed);
  });

  test("watches partial recovery (<50%) until maxWatchDays, then settles Unverifiable", () => {
    const watching: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Funnel,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(48),
      baseline,
      targetValue,
      sinceDeploy: { value: 56, sampleCount: 180 }, // 30% of 20pp drop
      deployLabel: "version 4.0.0",
      subjectLabel,
    });
    const expired: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Funnel,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(RUM_UX_FIX_THRESHOLDS.maxWatchDays * 24),
      baseline,
      targetValue,
      sinceDeploy: { value: 56, sampleCount: 180 },
      deployLabel: "version 4.0.0",
      subjectLabel,
    });

    expect(watching.status).toBe(FixProductionStatus.Watching);
    expect(expired.status).toBe(FixProductionStatus.Unverifiable);
    expect(expired.summary).toContain("30%");
  });

  test("watches thin funnel sessions until maxWatchDays, then Unverifiable", () => {
    const watching: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Funnel,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline,
      targetValue,
      sinceDeploy: {
        value: 70,
        sampleCount: RUM_UX_FIX_THRESHOLDS.minFunnelSessions - 1,
      },
      deployLabel: "version 4.0.0",
      subjectLabel,
    });
    const expired: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Funnel,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(RUM_UX_FIX_THRESHOLDS.maxWatchDays * 24),
      baseline,
      targetValue,
      sinceDeploy: {
        value: 70,
        sampleCount: RUM_UX_FIX_THRESHOLDS.minFunnelSessions - 1,
      },
      deployLabel: "version 4.0.0",
      subjectLabel,
    });

    expect(watching.status).toBe(FixProductionStatus.Watching);
    expect(expired.status).toBe(FixProductionStatus.Unverifiable);
  });

  test("caps verdict summaries to MAX_PRODUCTION_SUMMARY_LENGTH even for very long route/funnel names", () => {
    const longLabel: string = describeRumUxSubject({
      kind: RumUxFixKind.Funnel,
      fromStepName: "a".repeat(300),
      toStepName: "b".repeat(300),
      rumApplicationName: "c".repeat(300),
    });

    const verdict: FixProductionVerdict = decideRumUxVerdict({
      kind: RumUxFixKind.Funnel,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline,
      targetValue,
      sinceDeploy: { value: 65, sampleCount: 200 },
      deployLabel: "version " + "1.2.3-".repeat(40),
      subjectLabel: longLabel,
    });

    expect(verdict.summary.length).toBeLessThanOrEqual(
      MAX_PRODUCTION_SUMMARY_LENGTH,
    );
  });
});
