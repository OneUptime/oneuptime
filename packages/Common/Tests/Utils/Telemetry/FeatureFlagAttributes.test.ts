import { describe, expect, test } from "@jest/globals";
import {
  DEFAULT_FEATURE_FLAG_COHORT_THRESHOLDS,
  FeatureFlagCohortComparison,
  FeatureFlagComparisonVerdict,
  FeatureFlagEvaluation,
  FeatureFlagVariantMetrics,
  MAX_FEATURE_FLAGS_PER_RECORD,
  MAX_FEATURE_FLAG_KEY_LENGTH,
  compareFeatureFlagVariants,
  computeLatencyPercentileMs,
  extractFeatureFlagsFromAttributes,
  extractFeatureFlagsFromRumSession,
  extractFeatureFlagsFromSpan,
  extractFeatureFlagsFromSpanEvents,
  selectBaselineVariant,
} from "../../../Utils/Telemetry/FeatureFlagAttributes";

function makeVariant(
  overrides: Partial<FeatureFlagVariantMetrics> & { variant: string },
): FeatureFlagVariantMetrics {
  return {
    spanCount: 200,
    errorSpanCount: 1,
    p99LatencyMs: 120,
    exceptionCount: 0,
    ...overrides,
  };
}

describe("FeatureFlagAttributes — OTel semantic convention extraction", () => {
  test("extracts newer OTel semconv attributes (feature_flag.key, result.variant, provider.name, context.id, result.reason)", () => {
    const evals: Array<FeatureFlagEvaluation> =
      extractFeatureFlagsFromAttributes({
        "feature_flag.key": "checkout-v2",
        "feature_flag.result.variant": "enabled",
        "feature_flag.provider.name": "launchdarkly",
        "feature_flag.context.id": "org-42",
        "feature_flag.result.reason": "TARGETING_MATCH",
      });

    expect(evals).toEqual([
      {
        flagKey: "checkout-v2",
        variant: "enabled",
        providerName: "launchdarkly",
        contextId: "org-42",
        reason: "TARGETING_MATCH",
        source: "attribute",
      },
    ]);
  });

  test("extracts legacy OTel semconv attributes (feature_flag.variant, feature_flag.provider_name)", () => {
    const evals: Array<FeatureFlagEvaluation> =
      extractFeatureFlagsFromAttributes({
        "feature_flag.key": "pricing-experiment",
        "feature_flag.variant": "tier-b",
        "feature_flag.provider_name": "flagsmith",
      });

    expect(evals).toEqual([
      {
        flagKey: "pricing-experiment",
        variant: "tier-b",
        providerName: "flagsmith",
        source: "attribute",
      },
    ]);
  });

  test("falls back to feature_flag.result.value (boolean, number, string) when variant is omitted", () => {
    expect(
      extractFeatureFlagsFromAttributes({
        "feature_flag.key": "dark-mode",
        "feature_flag.result.value": true,
      }),
    ).toEqual([
      {
        flagKey: "dark-mode",
        variant: "true",
        source: "attribute",
      },
    ]);

    expect(
      extractFeatureFlagsFromAttributes({
        "feature_flag.key": "retry-budget",
        "feature_flag.result.value": 3,
      }),
    ).toEqual([
      {
        flagKey: "retry-budget",
        variant: "3",
        source: "attribute",
      },
    ]);
  });

  test("prefers result.variant over legacy variant and provider.name over legacy provider_name", () => {
    const evals: Array<FeatureFlagEvaluation> =
      extractFeatureFlagsFromAttributes({
        "feature_flag.key": "search-ranker",
        "feature_flag.result.variant": "neural-v2",
        "feature_flag.variant": "legacy-v1",
        "feature_flag.result.value": "fallback",
        "feature_flag.provider.name": "openfeature",
        "feature_flag.provider_name": "old-provider",
      });

    expect(evals).toEqual([
      {
        flagKey: "search-ranker",
        variant: "neural-v2",
        providerName: "openfeature",
        source: "attribute",
      },
    ]);
  });

  test("extracts nested JSON object attributes and OTLP KeyValue arrays", () => {
    const nested: Array<FeatureFlagEvaluation> =
      extractFeatureFlagsFromAttributes({
        feature_flag: {
          key: "nested-flag",
          result: {
            variant: "canary",
            reason: "SPLIT",
          },
          provider: {
            name: "splitio",
          },
          context: {
            id: "ctx-99",
          },
        },
      });

    expect(nested).toEqual([
      {
        flagKey: "nested-flag",
        variant: "canary",
        providerName: "splitio",
        contextId: "ctx-99",
        reason: "SPLIT",
        source: "attribute",
      },
    ]);

    const otlpArray: Array<FeatureFlagEvaluation> =
      extractFeatureFlagsFromAttributes([
        { key: "feature_flag.key", value: { stringValue: "otlp-flag" } },
        { key: "feature_flag.result.value", value: { boolValue: false } },
        {
          key: "feature_flag.provider.name",
          value: { stringValue: "statsig" },
        },
      ]);

    expect(otlpArray).toEqual([
      {
        flagKey: "otlp-flag",
        variant: "false",
        providerName: "statsig",
        source: "attribute",
      },
    ]);
  });

  test("extracts multi-flag feature_flags.<key> attributes and JSON-encoded feature_flags maps", () => {
    const evals: Array<FeatureFlagEvaluation> =
      extractFeatureFlagsFromAttributes({
        "feature_flags.fast_checkout": "true",
        "feature_flags.upsell_banner": "variant-b",
        feature_flags: JSON.stringify({
          "new-nav": "on",
          fast_checkout: "true", // duplicate of prefix attribute: deduplicated
        }),
        "feature_flag.provider.name": "unleash",
      });

    expect(evals).toEqual([
      {
        flagKey: "fast_checkout",
        variant: "true",
        providerName: "unleash",
        source: "attribute",
      },
      {
        flagKey: "upsell_banner",
        variant: "variant-b",
        providerName: "unleash",
        source: "attribute",
      },
      {
        flagKey: "new-nav",
        variant: "on",
        providerName: "unleash",
        source: "attribute",
      },
    ]);
  });

  test("ignores incomplete, empty, non-object, or malformed attributes and sanitizes control characters", () => {
    expect(extractFeatureFlagsFromAttributes(null)).toEqual([]);
    expect(extractFeatureFlagsFromAttributes(undefined)).toEqual([]);
    expect(extractFeatureFlagsFromAttributes("not-json")).toEqual([]);
    expect(
      extractFeatureFlagsFromAttributes({
        "feature_flag.key": "missing-variant",
      }),
    ).toEqual([]);
    expect(
      extractFeatureFlagsFromAttributes({
        "feature_flag.variant": "missing-key",
      }),
    ).toEqual([]);

    const sanitized: Array<FeatureFlagEvaluation> =
      extractFeatureFlagsFromAttributes({
        "feature_flag.key": `  flag\nwith\tcontrol\u0007chars  ${"x".repeat(200)}`,
        "feature_flag.variant": "  on\r\n ",
      });

    expect(sanitized).toHaveLength(1);
    expect(sanitized[0]!.flagKey.length).toBeLessThanOrEqual(
      MAX_FEATURE_FLAG_KEY_LENGTH,
    );
    expect(sanitized[0]!.flagKey).not.toMatch(/[\r\n\t]/);
    expect(sanitized[0]!.flagKey.includes("\u0007")).toBe(false);
    expect(sanitized[0]!.variant).toBe("on");
  });

  test("caps extracted evaluations per record at MAX_FEATURE_FLAGS_PER_RECORD", () => {
    const attrs: Record<string, string> = {};
    for (let i: number = 0; i < MAX_FEATURE_FLAGS_PER_RECORD + 15; i++) {
      attrs[`feature_flags.flag_${i}`] = "on";
    }

    const evals: Array<FeatureFlagEvaluation> =
      extractFeatureFlagsFromAttributes(attrs);
    expect(evals).toHaveLength(MAX_FEATURE_FLAGS_PER_RECORD);
  });

  test("extracts both feature_flag and feature_flag.evaluation span events from arrays and JSON strings", () => {
    const eventsArray: Array<Record<string, unknown>> = [
      {
        name: "exception",
        attributes: { "exception.type": "TypeError" },
      },
      {
        name: "feature_flag",
        attributes: {
          "feature_flag.key": "legacy-event-flag",
          "feature_flag.variant": "on",
          "feature_flag.provider_name": "launchdarkly",
        },
      },
      {
        name: "feature_flag.evaluation",
        attributes: {
          "feature_flag.key": "new-event-flag",
          "feature_flag.result.variant": "treatment-a",
          "feature_flag.provider.name": "openfeature",
          "feature_flag.result.reason": "TARGETING_MATCH",
        },
      },
      // Duplicate evaluation of same (flagKey, variant) on same span: deduplicated.
      {
        name: "FEATURE_FLAG.EVALUATION",
        attributes: {
          "feature_flag.key": "new-event-flag",
          "feature_flag.result.variant": "treatment-a",
          "feature_flag.context.id": "user-7",
        },
      },
    ];

    const fromArray: Array<FeatureFlagEvaluation> =
      extractFeatureFlagsFromSpanEvents(eventsArray);
    const fromJsonString: Array<FeatureFlagEvaluation> =
      extractFeatureFlagsFromSpanEvents(JSON.stringify(eventsArray));

    expect(fromArray).toEqual([
      {
        flagKey: "legacy-event-flag",
        variant: "on",
        providerName: "launchdarkly",
        source: "span_event",
      },
      {
        flagKey: "new-event-flag",
        variant: "treatment-a",
        providerName: "openfeature",
        reason: "TARGETING_MATCH",
        contextId: "user-7",
        source: "span_event",
      },
    ]);
    expect(fromJsonString).toEqual(fromArray);
  });

  test("extractFeatureFlagsFromSpan merges attributes and span events without double-counting and inherits span metadata", () => {
    const evals: Array<FeatureFlagEvaluation> = extractFeatureFlagsFromSpan({
      attributes: {
        "feature_flag.key": "checkout-v2",
        "feature_flag.variant": "true",
        "feature_flag.provider.name": "launchdarkly",
        "feature_flag.context.id": "tenant-1",
      },
      events: JSON.stringify([
        {
          name: "feature_flag.evaluation",
          attributes: {
            "feature_flag.key": "checkout-v2",
            "feature_flag.result.variant": "true",
            "feature_flag.result.reason": "TARGETING_MATCH",
          },
        },
        {
          name: "feature_flag.evaluation",
          attributes: {
            "feature_flag.key": "promo-banner",
            "feature_flag.result.variant": "holiday",
          },
        },
      ]),
    });

    expect(evals).toEqual([
      {
        flagKey: "checkout-v2",
        variant: "true",
        providerName: "launchdarkly",
        contextId: "tenant-1",
        reason: "TARGETING_MATCH",
        source: "attribute",
      },
      {
        flagKey: "promo-banner",
        variant: "holiday",
        providerName: "launchdarkly",
        contextId: "tenant-1",
        source: "span_event",
      },
    ]);
  });

  test("extractFeatureFlagsFromRumSession extracts RUM attributes tagged as rum_attribute", () => {
    const evals: Array<FeatureFlagEvaluation> =
      extractFeatureFlagsFromRumSession({
        attributes: {
          "feature_flag.key": "new-cart-ui",
          "feature_flag.result.variant": "beta",
          "feature_flags.fast_search": "on",
        },
      });

    expect(evals).toEqual([
      {
        flagKey: "new-cart-ui",
        variant: "beta",
        source: "rum_attribute",
      },
      {
        flagKey: "fast_search",
        variant: "on",
        source: "rum_attribute",
      },
    ]);
  });
});

describe("FeatureFlagAttributes — percentile & baseline selection", () => {
  test("computeLatencyPercentileMs returns exact deterministic nearest-rank percentiles", () => {
    expect(computeLatencyPercentileMs([], 0.99)).toBe(0);
    const values: Array<number> = Array.from(
      { length: 100 },
      (_v: unknown, idx: number): number => {
        return idx + 1;
      },
    );
    expect(computeLatencyPercentileMs(values, 0.5)).toBe(50);
    expect(computeLatencyPercentileMs(values, 0.95)).toBe(95);
    expect(computeLatencyPercentileMs(values, 0.99)).toBe(99);
  });

  test("selectBaselineVariant prioritizes control variant names (false, off, control, default)", () => {
    const baseline: FeatureFlagVariantMetrics | undefined =
      selectBaselineVariant([
        makeVariant({ variant: "true", spanCount: 1000 }),
        makeVariant({ variant: "false", spanCount: 200 }),
      ]);
    expect(baseline?.variant).toBe("false");

    const controlBaseline: FeatureFlagVariantMetrics | undefined =
      selectBaselineVariant([
        makeVariant({ variant: "treatment-a", spanCount: 900 }),
        makeVariant({ variant: "control", spanCount: 150 }),
      ]);
    expect(controlBaseline?.variant).toBe("control");
  });

  test("selectBaselineVariant picks highest-volume healthy variant when no control name exists", () => {
    // Even if broken-90pct gets 90% of traffic, a healthy 10% cohort wins as baseline.
    const baseline: FeatureFlagVariantMetrics | undefined =
      selectBaselineVariant([
        makeVariant({
          variant: "v2-broken",
          spanCount: 900,
          errorSpanCount: 270,
        }),
        makeVariant({
          variant: "v1-stable",
          spanCount: 100,
          errorSpanCount: 1,
        }),
      ]);

    expect(baseline?.variant).toBe("v1-stable");

    // When all variants are healthy, highest volume wins.
    const equalHealth: FeatureFlagVariantMetrics | undefined =
      selectBaselineVariant([
        makeVariant({ variant: "exp-a", spanCount: 300, errorSpanCount: 1 }),
        makeVariant({ variant: "exp-b", spanCount: 800, errorSpanCount: 3 }),
      ]);
    expect(equalHealth?.variant).toBe("exp-b");
  });
});

describe("FeatureFlagAttributes — compareFeatureFlagVariants cohort regression math", () => {
  test("detects span error rate spike with clear explanation sentence", () => {
    const comparison: FeatureFlagCohortComparison = compareFeatureFlagVariants({
      flagKey: "checkout-v2",
      providerName: "launchdarkly",
      serviceId: "svc-1",
      serviceName: "checkout-api",
      variants: [
        makeVariant({
          variant: "false",
          spanCount: 500,
          errorSpanCount: 2, // 0.4%
          p99LatencyMs: 140,
        }),
        makeVariant({
          variant: "true",
          spanCount: 500,
          errorSpanCount: 45, // 9.0%
          p99LatencyMs: 150,
          sampleTraceId: "trace-err-1",
        }),
      ],
    });

    expect(comparison.verdict).toBe(FeatureFlagComparisonVerdict.Regression);
    expect(comparison.baselineVariant).toBe("false");
    expect(comparison.regressions).toHaveLength(1);
    expect(comparison.regressions[0]!.suspectVariant).toBe("true");
    expect(comparison.regressions[0]!.signals).toEqual(["error_rate"]);
    expect(comparison.regressions[0]!.errorRateDeltaPoints).toBeCloseTo(8.6, 1);
    expect(comparison.regressions[0]!.errorRateRatio).toBeCloseTo(22.5, 1);
    expect(comparison.explanation).toContain("checkout-v2");
    expect(comparison.explanation).toContain("span error rate");
  });

  test("detects p99 latency spike when both ratio and absolute ms delta floors are exceeded", () => {
    const comparison: FeatureFlagCohortComparison = compareFeatureFlagVariants({
      flagKey: "new-query-planner",
      variants: [
        makeVariant({
          variant: "off",
          spanCount: 400,
          errorSpanCount: 1,
          p99LatencyMs: 180,
        }),
        makeVariant({
          variant: "on",
          spanCount: 400,
          errorSpanCount: 1,
          p99LatencyMs: 620, // 3.44x, +440ms
        }),
      ],
    });

    expect(comparison.verdict).toBe(FeatureFlagComparisonVerdict.Regression);
    expect(comparison.regressions[0]!.signals).toEqual(["p99_latency"]);
    expect(comparison.regressions[0]!.p99DeltaMs).toBe(440);
    expect(comparison.explanation).toContain("p99 latency");

    // Below absolute delta floor (+40ms even though 2x ratio): stays Healthy!
    const fastEndpoint: FeatureFlagCohortComparison =
      compareFeatureFlagVariants({
        flagKey: "cache-hint",
        variants: [
          makeVariant({ variant: "off", spanCount: 400, p99LatencyMs: 20 }),
          makeVariant({ variant: "on", spanCount: 400, p99LatencyMs: 60 }),
        ],
      });
    expect(fastEndpoint.verdict).toBe(FeatureFlagComparisonVerdict.Healthy);
  });

  test("detects exception rate spike across variants", () => {
    const comparison: FeatureFlagCohortComparison = compareFeatureFlagVariants({
      flagKey: "strict-parser",
      variants: [
        makeVariant({
          variant: "default",
          spanCount: 500,
          errorSpanCount: 0,
          p99LatencyMs: 90,
          exceptionCount: 1, // 0.2%
        }),
        makeVariant({
          variant: "strict",
          spanCount: 500,
          errorSpanCount: 0,
          p99LatencyMs: 95,
          exceptionCount: 25, // 5.0%
        }),
      ],
    });

    expect(comparison.verdict).toBe(FeatureFlagComparisonVerdict.Regression);
    expect(comparison.regressions[0]!.signals).toEqual(["exception_rate"]);
    expect(comparison.explanation).toContain("exception rate");
  });

  test("detects RUM session error rate regression when RUM cohorts meet floor", () => {
    const comparison: FeatureFlagCohortComparison = compareFeatureFlagVariants({
      flagKey: "new-cart-ui",
      variants: [
        {
          variant: "control",
          spanCount: 0,
          errorSpanCount: 0,
          p99LatencyMs: 0,
          exceptionCount: 0,
          rumSessionCount: 100,
          rumErrorSessionCount: 2, // 2%
        },
        {
          variant: "beta",
          spanCount: 0,
          errorSpanCount: 0,
          p99LatencyMs: 0,
          exceptionCount: 0,
          rumSessionCount: 100,
          rumErrorSessionCount: 18, // 18%
        },
      ],
    });

    expect(comparison.verdict).toBe(FeatureFlagComparisonVerdict.Regression);
    expect(comparison.regressions[0]!.signals).toEqual(["rum_error_rate"]);
    expect(comparison.explanation).toContain("RUM error session rate");
  });

  test("returns Healthy for equal cohorts or when enabled variant outperforms control", () => {
    const equal: FeatureFlagCohortComparison = compareFeatureFlagVariants({
      flagKey: "steady-flag",
      variants: [
        makeVariant({
          variant: "false",
          spanCount: 300,
          errorSpanCount: 6,
          p99LatencyMs: 200,
          exceptionCount: 3,
        }),
        makeVariant({
          variant: "true",
          spanCount: 300,
          errorSpanCount: 7,
          p99LatencyMs: 215,
          exceptionCount: 4,
        }),
      ],
    });
    expect(equal.verdict).toBe(FeatureFlagComparisonVerdict.Healthy);
    expect(equal.regressions).toEqual([]);

    const improved: FeatureFlagCohortComparison = compareFeatureFlagVariants({
      flagKey: "bugfix-flag",
      variants: [
        makeVariant({
          variant: "false",
          spanCount: 300,
          errorSpanCount: 60, // 20%
          p99LatencyMs: 900,
        }),
        makeVariant({
          variant: "true",
          spanCount: 300,
          errorSpanCount: 1, // 0.33%
          p99LatencyMs: 120,
        }),
      ],
    });
    expect(improved.verdict).toBe(FeatureFlagComparisonVerdict.Healthy);
  });

  test("returns InsufficientData when fewer than 2 variants meet minimum sample floors", () => {
    const small: FeatureFlagCohortComparison = compareFeatureFlagVariants({
      flagKey: "tiny-canary",
      variants: [
        makeVariant({ variant: "false", spanCount: 500, errorSpanCount: 1 }),
        makeVariant({
          variant: "true",
          spanCount:
            DEFAULT_FEATURE_FLAG_COHORT_THRESHOLDS.minSpansPerVariant - 1,
          errorSpanCount: 40,
        }),
      ],
    });
    expect(small.verdict).toBe(FeatureFlagComparisonVerdict.InsufficientData);
    expect(small.regressions).toEqual([]);

    const single: FeatureFlagCohortComparison = compareFeatureFlagVariants({
      flagKey: "always-on",
      variants: [
        makeVariant({ variant: "true", spanCount: 1000, errorSpanCount: 200 }),
      ],
    });
    expect(single.verdict).toBe(FeatureFlagComparisonVerdict.InsufficientData);
  });

  test("enforces minimum suspect error count floor and sensitivityMultiplier scaling", () => {
    // 5 errors out of 60 spans (8.3% vs 0% baseline) is below minErrorsInSuspect (10) -> Healthy.
    const fewErrors: FeatureFlagCohortComparison = compareFeatureFlagVariants({
      flagKey: "low-count",
      variants: [
        makeVariant({ variant: "false", spanCount: 100, errorSpanCount: 0 }),
        makeVariant({ variant: "true", spanCount: 60, errorSpanCount: 5 }),
      ],
    });
    expect(fewErrors.verdict).toBe(FeatureFlagComparisonVerdict.Healthy);

    // Moderate spike: 2% -> 5% (2.5x ratio) triggers at sensitivity 1.0, suppressed at 2.0.
    const baseInput: {
      flagKey: string;
      variants: Array<FeatureFlagVariantMetrics>;
    } = {
      flagKey: "marginal-flag",
      variants: [
        makeVariant({
          variant: "false",
          spanCount: 500,
          errorSpanCount: 10, // 2%
          p99LatencyMs: 200,
        }),
        makeVariant({
          variant: "true",
          spanCount: 500,
          errorSpanCount: 25, // 5% (2.5x)
          p99LatencyMs: 200,
        }),
      ],
    };

    expect(
      compareFeatureFlagVariants({ ...baseInput, sensitivityMultiplier: 1.0 })
        .verdict,
    ).toBe(FeatureFlagComparisonVerdict.Regression);
    expect(
      compareFeatureFlagVariants({ ...baseInput, sensitivityMultiplier: 2.0 })
        .verdict,
    ).toBe(FeatureFlagComparisonVerdict.Healthy);

    // Zero-baseline case also respects sensitivityMultiplier via scaled min delta.
    const zeroBase: {
      flagKey: string;
      variants: Array<FeatureFlagVariantMetrics>;
    } = {
      flagKey: "zero-base-flag",
      variants: [
        makeVariant({ variant: "false", spanCount: 500, errorSpanCount: 0 }),
        makeVariant({ variant: "true", spanCount: 500, errorSpanCount: 10 }), // 2% (+2pp)
      ],
    };
    expect(
      compareFeatureFlagVariants({ ...zeroBase, sensitivityMultiplier: 1.0 })
        .verdict,
    ).toBe(FeatureFlagComparisonVerdict.Regression);
    expect(
      compareFeatureFlagVariants({ ...zeroBase, sensitivityMultiplier: 3.0 })
        .verdict,
    ).toBe(FeatureFlagComparisonVerdict.Healthy);
  });

  test("handles multi-variant flags and ranks regressed variants deterministically regardless of input order", () => {
    const variants: Array<FeatureFlagVariantMetrics> = [
      makeVariant({
        variant: "control",
        spanCount: 600,
        errorSpanCount: 3, // 0.5%
        p99LatencyMs: 150,
      }),
      makeVariant({
        variant: "variant-a",
        spanCount: 600,
        errorSpanCount: 4, // 0.67% (healthy)
        p99LatencyMs: 160,
      }),
      makeVariant({
        variant: "variant-b",
        spanCount: 600,
        errorSpanCount: 30, // 5% (moderate regression)
        p99LatencyMs: 170,
      }),
      makeVariant({
        variant: "variant-c",
        spanCount: 600,
        errorSpanCount: 150, // 25% + p99 spike (severe regression)
        p99LatencyMs: 950,
        exceptionCount: 90,
      }),
    ];

    const forward: FeatureFlagCohortComparison = compareFeatureFlagVariants({
      flagKey: "ranking-algo",
      variants,
    });
    const reversed: FeatureFlagCohortComparison = compareFeatureFlagVariants({
      flagKey: "ranking-algo",
      variants: [...variants].reverse(),
    });

    expect(forward.verdict).toBe(FeatureFlagComparisonVerdict.Regression);
    expect(
      forward.regressions.map((r: { suspectVariant: string }) => {
        return r.suspectVariant;
      }),
    ).toEqual(["variant-c", "variant-b"]);
    expect(reversed.regressions).toEqual(forward.regressions);
    expect(forward.regressions[0]!.signals).toEqual([
      "error_rate",
      "p99_latency",
      "exception_rate",
    ]);
  });
});
