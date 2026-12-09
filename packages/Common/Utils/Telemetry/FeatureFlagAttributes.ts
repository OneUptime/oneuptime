/*
 * Pure OpenTelemetry feature_flag.* semantic convention extraction and
 * deterministic variant cohort regression comparison (#13214).
 *
 * Zero server, database, or I/O dependencies so both server analyzers and
 * unit tests can exercise every extraction shape and statistical guard
 * deterministically.
 */

export const FEATURE_FLAG_KEY_ATTRIBUTE: string = "feature_flag.key";
export const FEATURE_FLAG_VARIANT_ATTRIBUTE: string = "feature_flag.variant";
export const FEATURE_FLAG_RESULT_VARIANT_ATTRIBUTE: string =
  "feature_flag.result.variant";
export const FEATURE_FLAG_RESULT_VALUE_ATTRIBUTE: string =
  "feature_flag.result.value";
export const FEATURE_FLAG_PROVIDER_NAME_ATTRIBUTE: string =
  "feature_flag.provider.name";
export const FEATURE_FLAG_LEGACY_PROVIDER_NAME_ATTRIBUTE: string =
  "feature_flag.provider_name";
export const FEATURE_FLAG_CONTEXT_ID_ATTRIBUTE: string =
  "feature_flag.context.id";
export const FEATURE_FLAG_RESULT_REASON_ATTRIBUTE: string =
  "feature_flag.result.reason";
export const FEATURE_FLAG_SET_ID_ATTRIBUTE: string = "feature_flag.set.id";
export const FEATURE_FLAGS_MAP_ATTRIBUTE: string = "feature_flags";
export const FEATURE_FLAGS_PREFIX: string = "feature_flags.";

/*
 * OTel span event names for feature flag evaluations:
 * - "feature_flag" (legacy OTel semantic conventions)
 * - "feature_flag.evaluation" (current OTel semantic conventions)
 */
export const FEATURE_FLAG_SPAN_EVENT_NAMES: ReadonlyArray<string> = [
  "feature_flag",
  "feature_flag.evaluation",
];

/*
 * Top-level ClickHouse attribute map keys used with indexHint(hasAny(attributeKeys, ...))
 * to skip granules that carry no feature flag attributes.
 */
export const FEATURE_FLAG_CLICKHOUSE_ATTRIBUTE_KEYS: ReadonlyArray<string> = [
  FEATURE_FLAG_KEY_ATTRIBUTE,
  FEATURE_FLAG_VARIANT_ATTRIBUTE,
  FEATURE_FLAG_RESULT_VARIANT_ATTRIBUTE,
  FEATURE_FLAG_RESULT_VALUE_ATTRIBUTE,
  FEATURE_FLAG_PROVIDER_NAME_ATTRIBUTE,
  FEATURE_FLAG_LEGACY_PROVIDER_NAME_ATTRIBUTE,
  FEATURE_FLAGS_MAP_ATTRIBUTE,
];

/*
 * Preferred baseline/control variant names (lowercased, ordered by preference).
 * When none of these is present among eligible cohorts, the highest-volume
 * healthy cohort is chosen as baseline.
 */
export const CONTROL_VARIANT_NAMES: ReadonlyArray<string> = [
  "false",
  "off",
  "control",
  "default",
  "disabled",
  "baseline",
  "0",
  "none",
  "original",
  "v0",
];

export const MAX_FEATURE_FLAG_KEY_LENGTH: number = 128;
export const MAX_FEATURE_FLAG_VARIANT_LENGTH: number = 128;
export const MAX_FEATURE_FLAG_METADATA_LENGTH: number = 128;
export const MAX_FEATURE_FLAGS_PER_RECORD: number = 32;

const MAX_NESTED_FLATTEN_DEPTH: number = 4;

export type FeatureFlagEvaluationSource =
  | "attribute"
  | "span_event"
  | "rum_attribute";

export interface FeatureFlagEvaluation {
  flagKey: string;
  variant: string;
  providerName?: string | undefined;
  contextId?: string | undefined;
  reason?: string | undefined;
  source: FeatureFlagEvaluationSource;
}

export interface FeatureFlagVariantMetrics {
  variant: string;
  spanCount: number;
  errorSpanCount: number;
  p99LatencyMs: number;
  p50LatencyMs?: number | undefined;
  avgLatencyMs?: number | undefined;
  exceptionCount: number;
  rumSessionCount?: number | undefined;
  rumErrorSessionCount?: number | undefined;
  sampleTraceId?: string | undefined;
  providerName?: string | undefined;
  serviceId?: string | undefined;
  serviceName?: string | undefined;
}

export interface FeatureFlagCohortThresholds {
  // Minimum spans required in BOTH baseline and suspect before evaluating span metrics.
  minSpansPerVariant: number;
  // Minimum failed spans in the suspect cohort before flagging an error-rate spike.
  minErrorsInSuspect: number;
  // Suspect error rate must be >= baseline * errorRateRatio (scaled by sensitivityMultiplier).
  errorRateRatio: number;
  // Suspect error rate must also exceed baseline by at least this many percentage points.
  errorRateMinDeltaPoints: number;
  // Suspect p99 latency must be >= baseline * p99LatencyRatio (scaled by sensitivityMultiplier).
  p99LatencyRatio: number;
  // Suspect p99 latency must also exceed baseline by at least this many ms.
  p99LatencyMinDeltaMs: number;
  // Minimum exceptions in the suspect cohort before flagging an exception-rate spike.
  minExceptionsInSuspect: number;
  // Suspect exceptions-per-span must be >= baseline * exceptionRateRatio (scaled by sensitivityMultiplier).
  exceptionRateRatio: number;
  // Suspect exceptions-per-span must also exceed baseline by at least this many percentage points.
  exceptionRateMinDeltaPoints: number;
  // Optional RUM error-session rate comparison floors.
  minRumSessionsPerVariant: number;
  minRumErrorSessionsInSuspect: number;
  rumErrorRateRatio: number;
  rumErrorRateMinDeltaPoints: number;
}

export const DEFAULT_FEATURE_FLAG_COHORT_THRESHOLDS: Readonly<FeatureFlagCohortThresholds> =
  Object.freeze({
    minSpansPerVariant: 50,
    minErrorsInSuspect: 10,
    errorRateRatio: 2.0,
    errorRateMinDeltaPoints: 1.0,
    p99LatencyRatio: 1.5,
    p99LatencyMinDeltaMs: 100,
    minExceptionsInSuspect: 10,
    exceptionRateRatio: 2.5,
    exceptionRateMinDeltaPoints: 1.0,
    minRumSessionsPerVariant: 20,
    minRumErrorSessionsInSuspect: 5,
    rumErrorRateRatio: 2.0,
    rumErrorRateMinDeltaPoints: 5.0,
  });

export enum FeatureFlagComparisonVerdict {
  Regression = "regression",
  Healthy = "healthy",
  InsufficientData = "insufficient_data",
}

export type FeatureFlagRegressionSignal =
  | "error_rate"
  | "p99_latency"
  | "exception_rate"
  | "rum_error_rate";

export interface FeatureFlagVariantRegression {
  suspectVariant: string;
  baselineVariant: string;
  signals: Array<FeatureFlagRegressionSignal>;
  reasons: Array<string>;
  summary: string;
  suspectMetrics: FeatureFlagVariantMetrics;
  baselineMetrics: FeatureFlagVariantMetrics;
  errorRateBaseline: number;
  errorRateSuspect: number;
  errorRateRatio: number | null;
  errorRateDeltaPoints: number;
  p99BaselineMs: number;
  p99SuspectMs: number;
  p99Ratio: number | null;
  p99DeltaMs: number;
  exceptionRateBaseline: number;
  exceptionRateSuspect: number;
  exceptionRateRatio: number | null;
  exceptionRateDeltaPoints: number;
  rumErrorRateBaseline?: number | undefined;
  rumErrorRateSuspect?: number | undefined;
  severityScore: number;
}

export interface FeatureFlagCohortComparison {
  flagKey: string;
  providerName?: string | undefined;
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  verdict: FeatureFlagComparisonVerdict;
  baselineVariant?: string | undefined;
  variants: Array<FeatureFlagVariantMetrics>;
  regressions: Array<FeatureFlagVariantRegression>;
  explanation: string;
}

export interface CompareFeatureFlagVariantsInput {
  flagKey: string;
  variants: ReadonlyArray<FeatureFlagVariantMetrics>;
  providerName?: string | undefined;
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  baselineVariant?: string | undefined;
  sensitivityMultiplier?: number | undefined;
  thresholds?: Partial<FeatureFlagCohortThresholds> | undefined;
}

function compareAscii(a: string, b: string): number {
  if (a < b) {
    return -1;
  }
  if (a > b) {
    return 1;
  }
  return 0;
}

function sanitizeText(raw: unknown, maxLength: number): string | undefined {
  if (raw === null || raw === undefined) {
    return undefined;
  }

  let text: string;
  if (typeof raw === "string") {
    text = raw;
  } else if (typeof raw === "boolean" || typeof raw === "number") {
    if (typeof raw === "number" && !Number.isFinite(raw)) {
      return undefined;
    }
    text = String(raw);
  } else {
    return undefined;
  }

  const cleaned: string = text
    .replace(/[\r\n\t]+/g, " ")
    // eslint-disable-next-line no-control-regex
    .replace(/[\u0000-\u001f\u007f]/g, "")
    .trim();

  if (!cleaned) {
    return undefined;
  }

  return cleaned.length > maxLength ? cleaned.slice(0, maxLength) : cleaned;
}

function unwrapOtlpAnyValue(value: unknown): unknown {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return value;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;

  if (typeof record["stringValue"] === "string") {
    return record["stringValue"];
  }
  if (typeof record["boolValue"] === "boolean") {
    return record["boolValue"];
  }
  if (
    typeof record["intValue"] === "number" ||
    typeof record["intValue"] === "string"
  ) {
    return record["intValue"];
  }
  if (typeof record["doubleValue"] === "number") {
    return record["doubleValue"];
  }

  return value;
}

function tryParseJson(raw: string): unknown {
  const trimmed: string = raw.trim();
  if (!trimmed) {
    return undefined;
  }
  if (
    !(trimmed.startsWith("{") && trimmed.endsWith("}")) &&
    !(trimmed.startsWith("[") && trimmed.endsWith("]"))
  ) {
    return undefined;
  }

  try {
    return JSON.parse(trimmed);
  } catch {
    return undefined;
  }
}

/*
 * Flattens attribute records from ClickHouse Map(String, String), nested
 * JSON objects, or OTLP KeyValue arrays into a plain key -> scalar map.
 */
function flattenAttributes(raw: unknown): Map<string, string> {
  const result: Map<string, string> = new Map<string, string>();

  if (raw === null || raw === undefined) {
    return result;
  }

  let source: unknown = raw;
  if (typeof source === "string") {
    source = tryParseJson(source);
    if (!source) {
      return result;
    }
  }

  if (Array.isArray(source)) {
    // Support OTLP KeyValue array shape: [{ key: "feature_flag.key", value: { stringValue: "..." } }]
    for (const item of source) {
      if (!item || typeof item !== "object" || Array.isArray(item)) {
        continue;
      }
      const entry: Record<string, unknown> = item as Record<string, unknown>;
      const key: string | undefined = sanitizeText(
        entry["key"],
        MAX_FEATURE_FLAG_KEY_LENGTH,
      );
      if (!key) {
        continue;
      }
      const unwrapped: unknown = unwrapOtlpAnyValue(entry["value"]);
      const scalar: string | undefined = sanitizeText(
        unwrapped,
        MAX_FEATURE_FLAG_VARIANT_LENGTH * 4,
      );
      if (scalar !== undefined) {
        result.set(key, scalar);
      }
    }
    return result;
  }

  if (typeof source !== "object") {
    return result;
  }

  const walk: (
    obj: Record<string, unknown>,
    prefix: string,
    depth: number,
  ) => void = (
    obj: Record<string, unknown>,
    prefix: string,
    depth: number,
  ): void => {
    if (depth > MAX_NESTED_FLATTEN_DEPTH) {
      return;
    }

    for (const [rawKey, rawVal] of Object.entries(obj)) {
      const key: string = prefix ? `${prefix}.${rawKey}` : rawKey;
      if (rawVal === null || rawVal === undefined) {
        continue;
      }

      if (typeof rawVal === "object" && !Array.isArray(rawVal)) {
        const unwrapped: unknown = unwrapOtlpAnyValue(rawVal);
        if (unwrapped !== rawVal) {
          const scalar: string | undefined = sanitizeText(
            unwrapped,
            MAX_FEATURE_FLAG_VARIANT_LENGTH * 4,
          );
          if (scalar !== undefined && !result.has(key)) {
            result.set(key, scalar);
          }
        } else {
          walk(rawVal as Record<string, unknown>, key, depth + 1);
        }
        continue;
      }

      const scalar: string | undefined = sanitizeText(
        rawVal,
        MAX_FEATURE_FLAG_VARIANT_LENGTH * 4,
      );
      if (scalar !== undefined && !result.has(key)) {
        result.set(key, scalar);
      }
    }
  };

  walk(source as Record<string, unknown>, "", 0);
  return result;
}

function getFirstAttribute(
  flat: Map<string, string>,
  keys: ReadonlyArray<string>,
  maxLength: number,
): string | undefined {
  for (const key of keys) {
    const val: string | undefined = flat.get(key);
    if (val !== undefined) {
      const cleaned: string | undefined = sanitizeText(val, maxLength);
      if (cleaned !== undefined) {
        return cleaned;
      }
    }
  }

  return undefined;
}

function extractSharedFlagMetadata(flat: Map<string, string>): {
  providerName?: string | undefined;
  contextId?: string | undefined;
  reason?: string | undefined;
} {
  const providerName: string | undefined = getFirstAttribute(
    flat,
    [
      FEATURE_FLAG_PROVIDER_NAME_ATTRIBUTE,
      FEATURE_FLAG_LEGACY_PROVIDER_NAME_ATTRIBUTE,
    ],
    MAX_FEATURE_FLAG_METADATA_LENGTH,
  );
  const contextId: string | undefined = getFirstAttribute(
    flat,
    [FEATURE_FLAG_CONTEXT_ID_ATTRIBUTE],
    MAX_FEATURE_FLAG_METADATA_LENGTH,
  );
  const reason: string | undefined = getFirstAttribute(
    flat,
    [FEATURE_FLAG_RESULT_REASON_ATTRIBUTE],
    MAX_FEATURE_FLAG_METADATA_LENGTH,
  );

  return {
    ...(providerName ? { providerName } : {}),
    ...(contextId ? { contextId } : {}),
    ...(reason ? { reason } : {}),
  };
}

function deduplicateEvaluations(
  evaluations: ReadonlyArray<FeatureFlagEvaluation>,
): Array<FeatureFlagEvaluation> {
  const byKeyAndVariant: Map<string, FeatureFlagEvaluation> = new Map<
    string,
    FeatureFlagEvaluation
  >();

  for (const evaluation of evaluations) {
    if (byKeyAndVariant.size >= MAX_FEATURE_FLAGS_PER_RECORD) {
      const composite: string = `${evaluation.flagKey}\u0000${evaluation.variant}`;
      if (!byKeyAndVariant.has(composite)) {
        continue;
      }
    }

    const composite: string = `${evaluation.flagKey}\u0000${evaluation.variant}`;
    const existing: FeatureFlagEvaluation | undefined =
      byKeyAndVariant.get(composite);

    if (!existing) {
      byKeyAndVariant.set(composite, { ...evaluation });
      continue;
    }

    // Merge optional metadata without double-counting the same (flagKey, variant).
    if (!existing.providerName && evaluation.providerName) {
      existing.providerName = evaluation.providerName;
    }
    if (!existing.contextId && evaluation.contextId) {
      existing.contextId = evaluation.contextId;
    }
    if (!existing.reason && evaluation.reason) {
      existing.reason = evaluation.reason;
    }
  }

  return Array.from(byKeyAndVariant.values());
}

/**
 * Extract OTel `feature_flag.*` evaluations from a flat or nested attribute
 * map (including legacy `feature_flag.variant` / `feature_flag.provider_name`,
 * newer `feature_flag.result.variant` / `feature_flag.result.value` /
 * `feature_flag.provider.name`, and multi-flag `feature_flags.<key>` /
 * JSON-encoded `feature_flags` maps).
 */
export function extractFeatureFlagsFromAttributes(
  attributes: unknown,
  source: FeatureFlagEvaluationSource = "attribute",
): Array<FeatureFlagEvaluation> {
  const flat: Map<string, string> = flattenAttributes(attributes);

  if (flat.size === 0) {
    return [];
  }

  const evaluations: Array<FeatureFlagEvaluation> = [];
  const metadata: {
    providerName?: string | undefined;
    contextId?: string | undefined;
    reason?: string | undefined;
  } = extractSharedFlagMetadata(flat);

  // 1. Standard OTel semantic convention single-flag attributes.
  const flagKey: string | undefined = getFirstAttribute(
    flat,
    [FEATURE_FLAG_KEY_ATTRIBUTE],
    MAX_FEATURE_FLAG_KEY_LENGTH,
  );
  const variant: string | undefined = getFirstAttribute(
    flat,
    [
      FEATURE_FLAG_RESULT_VARIANT_ATTRIBUTE,
      FEATURE_FLAG_VARIANT_ATTRIBUTE,
      FEATURE_FLAG_RESULT_VALUE_ATTRIBUTE,
    ],
    MAX_FEATURE_FLAG_VARIANT_LENGTH,
  );

  if (flagKey && variant) {
    evaluations.push({
      flagKey,
      variant,
      ...metadata,
      source,
    });
  }

  // 2. Multi-flag prefix attributes: `feature_flags.<flagKey> = <variant>`.
  for (const [attrKey, attrValue] of flat.entries()) {
    if (!attrKey.startsWith(FEATURE_FLAGS_PREFIX)) {
      continue;
    }

    const derivedFlagKey: string | undefined = sanitizeText(
      attrKey.slice(FEATURE_FLAGS_PREFIX.length),
      MAX_FEATURE_FLAG_KEY_LENGTH,
    );
    const derivedVariant: string | undefined = sanitizeText(
      attrValue,
      MAX_FEATURE_FLAG_VARIANT_LENGTH,
    );

    if (derivedFlagKey && derivedVariant) {
      evaluations.push({
        flagKey: derivedFlagKey,
        variant: derivedVariant,
        ...metadata,
        source,
      });
    }
  }

  // 3. JSON-encoded `feature_flags` map attribute: `{"new-checkout":"true"}`.
  const rawMapValue: string | undefined = flat.get(FEATURE_FLAGS_MAP_ATTRIBUTE);
  if (rawMapValue) {
    const parsed: unknown = tryParseJson(rawMapValue);
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      for (const [rawFlagKey, rawVariant] of Object.entries(
        parsed as Record<string, unknown>,
      )) {
        const parsedKey: string | undefined = sanitizeText(
          rawFlagKey,
          MAX_FEATURE_FLAG_KEY_LENGTH,
        );
        const parsedVariant: string | undefined = sanitizeText(
          rawVariant,
          MAX_FEATURE_FLAG_VARIANT_LENGTH,
        );
        if (parsedKey && parsedVariant) {
          evaluations.push({
            flagKey: parsedKey,
            variant: parsedVariant,
            ...metadata,
            source,
          });
        }
      }
    }
  }

  return deduplicateEvaluations(evaluations);
}

function isFeatureFlagSpanEventName(rawName: unknown): boolean {
  if (typeof rawName !== "string") {
    return false;
  }
  const normalized: string = rawName.trim().toLowerCase();
  return FEATURE_FLAG_SPAN_EVENT_NAMES.includes(normalized);
}

/**
 * Extract OTel `feature_flag` and `feature_flag.evaluation` span events.
 * Accepts either a parsed event array or a JSON-encoded string (as stored in
 * ClickHouse's `Span.events` String column).
 */
export function extractFeatureFlagsFromSpanEvents(
  events: unknown,
): Array<FeatureFlagEvaluation> {
  if (events === null || events === undefined) {
    return [];
  }

  let parsedEvents: unknown = events;
  if (typeof parsedEvents === "string") {
    parsedEvents = tryParseJson(parsedEvents);
  }

  if (!Array.isArray(parsedEvents) || parsedEvents.length === 0) {
    return [];
  }

  const extracted: Array<FeatureFlagEvaluation> = [];

  for (const rawEvent of parsedEvents) {
    let eventObj: unknown = rawEvent;
    if (typeof eventObj === "string") {
      eventObj = tryParseJson(eventObj);
    }

    if (!eventObj || typeof eventObj !== "object" || Array.isArray(eventObj)) {
      continue;
    }

    const record: Record<string, unknown> = eventObj as Record<string, unknown>;
    if (!isFeatureFlagSpanEventName(record["name"])) {
      continue;
    }

    const fromEvent: Array<FeatureFlagEvaluation> =
      extractFeatureFlagsFromAttributes(record["attributes"], "span_event");

    for (const item of fromEvent) {
      extracted.push(item);
    }
  }

  return deduplicateEvaluations(extracted);
}

/**
 * Extract all feature flag evaluations from a span (combining span attributes
 * and `feature_flag` / `feature_flag.evaluation` span events without double-
 * counting the same `(flagKey, variant)` pair). Span-level provider/context
 * attributes are inherited by span events that omit them.
 */
export function extractFeatureFlagsFromSpan(span: {
  attributes?: unknown;
  events?: unknown;
}): Array<FeatureFlagEvaluation> {
  const fromAttributes: Array<FeatureFlagEvaluation> =
    extractFeatureFlagsFromAttributes(span.attributes, "attribute");
  const fromEvents: Array<FeatureFlagEvaluation> =
    extractFeatureFlagsFromSpanEvents(span.events);

  if (fromEvents.length > 0 && span.attributes) {
    const spanFlat: Map<string, string> = flattenAttributes(span.attributes);
    const spanMeta: {
      providerName?: string | undefined;
      contextId?: string | undefined;
      reason?: string | undefined;
    } = extractSharedFlagMetadata(spanFlat);

    for (const ev of fromEvents) {
      if (!ev.providerName && spanMeta.providerName) {
        ev.providerName = spanMeta.providerName;
      }
      if (!ev.contextId && spanMeta.contextId) {
        ev.contextId = spanMeta.contextId;
      }
    }
  }

  return deduplicateEvaluations([...fromAttributes, ...fromEvents]);
}

/**
 * Extract feature flag evaluations from a RUM session's attributes.
 */
export function extractFeatureFlagsFromRumSession(session: {
  attributes?: unknown;
}): Array<FeatureFlagEvaluation> {
  return extractFeatureFlagsFromAttributes(session.attributes, "rum_attribute");
}

/**
 * Compute a deterministic percentile (0..1) from an already-sorted ascending
 * array of non-negative durations in ms. Uses nearest-rank indexing so results
 * are stable and match telemetry expectations.
 */
export function computeLatencyPercentileMs(
  sortedDurationsMs: ReadonlyArray<number>,
  percentile: number,
): number {
  if (sortedDurationsMs.length === 0) {
    return 0;
  }

  const clamped: number = Math.min(1, Math.max(0, percentile));
  const index: number = Math.min(
    sortedDurationsMs.length - 1,
    Math.max(0, Math.ceil(clamped * sortedDurationsMs.length) - 1),
  );

  return Math.round((sortedDurationsMs[index] || 0) * 100) / 100;
}

export function formatFlagRatePercent(rate: number): string {
  const percent: number = Math.max(0, rate) * 100;
  if (percent === 0) {
    return "0%";
  }
  if (percent < 1) {
    return `${percent.toFixed(2).replace(/0+$/, "").replace(/\.$/, "")}%`;
  }
  return `${percent.toFixed(1).replace(/\.0$/, "")}%`;
}

// A latency kept on one line with its unit: a no-break space between them.
export function formatFlagLatencyMs(ms: number): string {
  if (ms < 1000) {
    return `${Math.round(ms)}\u00A0ms`;
  }
  return `${(ms / 1000).toFixed(2).replace(/0+$/, "").replace(/\.$/, "")}\u00A0s`;
}

export function formatRatio(ratio: number): string {
  if (ratio >= 10) {
    return `${Math.round(ratio * 10) / 10}x`;
  }
  return `${ratio.toFixed(1).replace(/\.0$/, "")}x`;
}

function getErrorRate(variant: FeatureFlagVariantMetrics): number {
  if (variant.spanCount <= 0) {
    return 0;
  }
  return Math.max(0, variant.errorSpanCount) / variant.spanCount;
}

function getExceptionRate(variant: FeatureFlagVariantMetrics): number {
  if (variant.spanCount <= 0) {
    return 0;
  }
  return Math.max(0, variant.exceptionCount) / variant.spanCount;
}

function getRumErrorRate(
  variant: FeatureFlagVariantMetrics,
): number | undefined {
  if (!variant.rumSessionCount || variant.rumSessionCount <= 0) {
    return undefined;
  }
  return (
    Math.max(0, variant.rumErrorSessionCount || 0) / variant.rumSessionCount
  );
}

function isCohortEligible(
  variant: FeatureFlagVariantMetrics,
  thresholds: FeatureFlagCohortThresholds,
): boolean {
  return (
    variant.spanCount >= thresholds.minSpansPerVariant ||
    (variant.rumSessionCount !== undefined &&
      variant.rumSessionCount >= thresholds.minRumSessionsPerVariant)
  );
}

/**
 * Deterministically choose the baseline/control variant among eligible cohorts:
 *  1. Explicit `baselineVariant` override when present and eligible.
 *  2. Known control variant name (`"false"`, `"off"`, `"control"`, `"default"`,
 *     etc.), choosing earliest in `CONTROL_VARIANT_NAMES` (tie-broken by
 *     highest spanCount, then ASCII order).
 *  3. Highest-volume healthy cohort (within 2 percentage points of the lowest
 *     error rate across eligible cohorts, tie-broken by spanCount desc, error
 *     rate asc, p99 asc, variant ASCII asc).
 */
export function selectBaselineVariant(
  variants: ReadonlyArray<FeatureFlagVariantMetrics>,
  options?: {
    baselineVariant?: string | undefined;
    thresholds?: Partial<FeatureFlagCohortThresholds> | undefined;
  },
): FeatureFlagVariantMetrics | undefined {
  const thresholds: FeatureFlagCohortThresholds = {
    ...DEFAULT_FEATURE_FLAG_COHORT_THRESHOLDS,
    ...(options?.thresholds || {}),
  };

  const eligible: Array<FeatureFlagVariantMetrics> = variants.filter(
    (variant: FeatureFlagVariantMetrics): boolean => {
      return isCohortEligible(variant, thresholds);
    },
  );

  if (eligible.length === 0) {
    return undefined;
  }

  if (options?.baselineVariant) {
    const requestedLower: string = options.baselineVariant.trim().toLowerCase();
    const matched: FeatureFlagVariantMetrics | undefined = eligible.find(
      (variant: FeatureFlagVariantMetrics): boolean => {
        return variant.variant.trim().toLowerCase() === requestedLower;
      },
    );
    if (matched) {
      return matched;
    }
  }

  const controlMatches: Array<{
    variant: FeatureFlagVariantMetrics;
    priority: number;
  }> = [];

  for (const variant of eligible) {
    const priority: number = CONTROL_VARIANT_NAMES.indexOf(
      variant.variant.trim().toLowerCase(),
    );
    if (priority >= 0) {
      controlMatches.push({ variant, priority });
    }
  }

  if (controlMatches.length > 0) {
    controlMatches.sort(
      (
        a: { variant: FeatureFlagVariantMetrics; priority: number },
        b: { variant: FeatureFlagVariantMetrics; priority: number },
      ): number => {
        if (a.priority !== b.priority) {
          return a.priority - b.priority;
        }
        if (a.variant.spanCount !== b.variant.spanCount) {
          return b.variant.spanCount - a.variant.spanCount;
        }
        return compareAscii(a.variant.variant, b.variant.variant);
      },
    );

    return controlMatches[0]!.variant;
  }

  // No control name found: pick highest-volume healthy cohort.
  let minErrorRate: number = Number.POSITIVE_INFINITY;
  for (const variant of eligible) {
    const rate: number =
      variant.spanCount >= thresholds.minSpansPerVariant
        ? getErrorRate(variant)
        : getRumErrorRate(variant) ?? 0;
    if (rate < minErrorRate) {
      minErrorRate = rate;
    }
  }

  const healthyBand: Array<FeatureFlagVariantMetrics> = eligible.filter(
    (variant: FeatureFlagVariantMetrics): boolean => {
      const rate: number =
        variant.spanCount >= thresholds.minSpansPerVariant
          ? getErrorRate(variant)
          : getRumErrorRate(variant) ?? 0;
      return rate - minErrorRate <= 0.02;
    },
  );

  const pool: Array<FeatureFlagVariantMetrics> =
    healthyBand.length > 0 ? healthyBand : eligible;

  const sortedPool: Array<FeatureFlagVariantMetrics> = [...pool].sort(
    (a: FeatureFlagVariantMetrics, b: FeatureFlagVariantMetrics): number => {
      const volumeA: number = a.spanCount + (a.rumSessionCount || 0);
      const volumeB: number = b.spanCount + (b.rumSessionCount || 0);
      if (volumeA !== volumeB) {
        return volumeB - volumeA;
      }
      const errDelta: number = getErrorRate(a) - getErrorRate(b);
      if (Math.abs(errDelta) > 1e-9) {
        return errDelta;
      }
      if (a.p99LatencyMs !== b.p99LatencyMs) {
        return a.p99LatencyMs - b.p99LatencyMs;
      }
      return compareAscii(a.variant, b.variant);
    },
  );

  return sortedPool[0];
}

function roundTo(value: number, decimals: number): number {
  const factor: number = Math.pow(10, decimals);
  return Math.round(value * factor) / factor;
}

/**
 * Deterministic cohort comparison for a single feature flag across its observed
 * variants. Compares each non-baseline variant against the selected baseline
 * across span error rate, p99 latency, exception rate per span, and (when
 * available) RUM session error rate, enforcing minimum sample floors, ratio
 * multipliers (scaled by `sensitivityMultiplier`), and absolute effect-size
 * deltas.
 */
export function compareFeatureFlagVariants(
  input: CompareFeatureFlagVariantsInput,
): FeatureFlagCohortComparison {
  const thresholds: FeatureFlagCohortThresholds = {
    ...DEFAULT_FEATURE_FLAG_COHORT_THRESHOLDS,
    ...(input.thresholds || {}),
  };

  const sensitivity: number =
    input.sensitivityMultiplier !== undefined &&
    Number.isFinite(input.sensitivityMultiplier) &&
    input.sensitivityMultiplier > 1
      ? input.sensitivityMultiplier
      : 1;

  const safeFlagKey: string =
    sanitizeText(input.flagKey, MAX_FEATURE_FLAG_KEY_LENGTH) || "unknown-flag";

  // Sort variants deterministically: highest traffic first, then ASCII variant name.
  const variants: Array<FeatureFlagVariantMetrics> = [...input.variants].sort(
    (a: FeatureFlagVariantMetrics, b: FeatureFlagVariantMetrics): number => {
      const volumeA: number = a.spanCount + (a.rumSessionCount || 0);
      const volumeB: number = b.spanCount + (b.rumSessionCount || 0);
      if (volumeA !== volumeB) {
        return volumeB - volumeA;
      }
      return compareAscii(a.variant, b.variant);
    },
  );

  const eligibleVariants: Array<FeatureFlagVariantMetrics> = variants.filter(
    (variant: FeatureFlagVariantMetrics): boolean => {
      return isCohortEligible(variant, thresholds);
    },
  );

  const resolvedProvider: string | undefined =
    input.providerName ||
    variants.find((v: FeatureFlagVariantMetrics): boolean => {
      return Boolean(v.providerName);
    })?.providerName;

  if (eligibleVariants.length < 2) {
    const explanation: string =
      variants.length < 2
        ? `Feature flag "${safeFlagKey}" has only ${variants.length} observed variant${
            variants.length === 1 ? "" : "s"
          }; at least 2 variants with >= ${thresholds.minSpansPerVariant} spans (or >= ${thresholds.minRumSessionsPerVariant} RUM sessions) are required for cohort comparison.`
        : `Feature flag "${safeFlagKey}" has fewer than 2 variants meeting the minimum sample floor (>= ${thresholds.minSpansPerVariant} spans or >= ${thresholds.minRumSessionsPerVariant} RUM sessions per variant).`;

    return {
      flagKey: safeFlagKey,
      ...(resolvedProvider ? { providerName: resolvedProvider } : {}),
      ...(input.serviceId ? { serviceId: input.serviceId } : {}),
      ...(input.serviceName ? { serviceName: input.serviceName } : {}),
      verdict: FeatureFlagComparisonVerdict.InsufficientData,
      variants,
      regressions: [],
      explanation,
    };
  }

  const baseline: FeatureFlagVariantMetrics | undefined = selectBaselineVariant(
    eligibleVariants,
    {
      baselineVariant: input.baselineVariant,
      thresholds,
    },
  );

  if (!baseline) {
    return {
      flagKey: safeFlagKey,
      ...(resolvedProvider ? { providerName: resolvedProvider } : {}),
      ...(input.serviceId ? { serviceId: input.serviceId } : {}),
      ...(input.serviceName ? { serviceName: input.serviceName } : {}),
      verdict: FeatureFlagComparisonVerdict.InsufficientData,
      variants,
      regressions: [],
      explanation: `Feature flag "${safeFlagKey}" has no eligible baseline cohort.`,
    };
  }

  const effectiveErrorRatio: number = thresholds.errorRateRatio * sensitivity;
  const effectiveP99Ratio: number = thresholds.p99LatencyRatio * sensitivity;
  const effectiveExceptionRatio: number =
    thresholds.exceptionRateRatio * sensitivity;
  const effectiveRumErrorRatio: number =
    thresholds.rumErrorRateRatio * sensitivity;

  const baselineHasSpans: boolean =
    baseline.spanCount >= thresholds.minSpansPerVariant;
  const baselineHasRum: boolean =
    (baseline.rumSessionCount || 0) >= thresholds.minRumSessionsPerVariant;

  const errorRateBaseline: number = getErrorRate(baseline);
  const exceptionRateBaseline: number = getExceptionRate(baseline);
  const rumErrorRateBaseline: number | undefined = getRumErrorRate(baseline);

  const regressions: Array<FeatureFlagVariantRegression> = [];

  for (const candidate of eligibleVariants) {
    if (candidate.variant === baseline.variant) {
      continue;
    }

    const signals: Array<FeatureFlagRegressionSignal> = [];
    const reasons: Array<string> = [];
    let severityScore: number = 0;

    const candidateHasSpans: boolean =
      candidate.spanCount >= thresholds.minSpansPerVariant;
    const candidateHasRum: boolean =
      (candidate.rumSessionCount || 0) >= thresholds.minRumSessionsPerVariant;

    const errorRateSuspect: number = getErrorRate(candidate);
    const errorRateDeltaPoints: number = roundTo(
      (errorRateSuspect - errorRateBaseline) * 100,
      2,
    );
    const errorRateRatio: number | null =
      errorRateBaseline > 0
        ? roundTo(errorRateSuspect / errorRateBaseline, 2)
        : null;

    const p99BaselineMs: number = Math.max(0, baseline.p99LatencyMs);
    const p99SuspectMs: number = Math.max(0, candidate.p99LatencyMs);
    const p99DeltaMs: number = roundTo(p99SuspectMs - p99BaselineMs, 2);
    const p99Ratio: number | null =
      p99BaselineMs > 0 ? roundTo(p99SuspectMs / p99BaselineMs, 2) : null;

    const exceptionRateSuspect: number = getExceptionRate(candidate);
    const exceptionRateDeltaPoints: number = roundTo(
      (exceptionRateSuspect - exceptionRateBaseline) * 100,
      2,
    );
    const exceptionRateRatio: number | null =
      exceptionRateBaseline > 0
        ? roundTo(exceptionRateSuspect / exceptionRateBaseline, 2)
        : null;

    if (baselineHasSpans && candidateHasSpans) {
      // 1. Span error rate regression check.
      const requiredErrorDeltaPoints: number =
        errorRateBaseline === 0
          ? thresholds.errorRateMinDeltaPoints * sensitivity
          : thresholds.errorRateMinDeltaPoints;

      if (
        candidate.errorSpanCount >= thresholds.minErrorsInSuspect &&
        errorRateSuspect >= errorRateBaseline * effectiveErrorRatio &&
        errorRateDeltaPoints >= requiredErrorDeltaPoints
      ) {
        signals.push("error_rate");
        const ratioSuffix: string =
          errorRateRatio !== null ? `, ${formatRatio(errorRateRatio)}` : "";
        reasons.push(
          `span error rate ${formatFlagRatePercent(errorRateBaseline)} -> ${formatFlagRatePercent(errorRateSuspect)} (+${errorRateDeltaPoints} pp${ratioSuffix}, ${candidate.errorSpanCount}/${candidate.spanCount} spans)`,
        );
        severityScore += 50 + Math.min(50, errorRateDeltaPoints * 2);
      }

      // 2. Span p99 latency regression check.
      const meetsP99Threshold: boolean =
        p99BaselineMs > 0
          ? p99SuspectMs >= p99BaselineMs * effectiveP99Ratio &&
            p99DeltaMs >= thresholds.p99LatencyMinDeltaMs
          : p99SuspectMs >= thresholds.p99LatencyMinDeltaMs * sensitivity;

      if (meetsP99Threshold) {
        signals.push("p99_latency");
        const ratioSuffix: string =
          p99Ratio !== null ? `, ${formatRatio(p99Ratio)}` : "";
        reasons.push(
          `p99 latency ${formatFlagLatencyMs(p99BaselineMs)} -> ${formatFlagLatencyMs(p99SuspectMs)} (+${formatFlagLatencyMs(p99DeltaMs)}${ratioSuffix})`,
        );
        severityScore += 30 + Math.min(40, (p99Ratio || 2) * 10);
      }

      // 3. Exception rate per span regression check.
      const requiredExceptionDeltaPoints: number =
        exceptionRateBaseline === 0
          ? thresholds.exceptionRateMinDeltaPoints * sensitivity
          : thresholds.exceptionRateMinDeltaPoints;

      if (
        candidate.exceptionCount >= thresholds.minExceptionsInSuspect &&
        exceptionRateSuspect >=
          exceptionRateBaseline * effectiveExceptionRatio &&
        exceptionRateDeltaPoints >= requiredExceptionDeltaPoints
      ) {
        signals.push("exception_rate");
        const ratioSuffix: string =
          exceptionRateRatio !== null
            ? `, ${formatRatio(exceptionRateRatio)}`
            : "";
        reasons.push(
          `exception rate ${formatFlagRatePercent(exceptionRateBaseline)} -> ${formatFlagRatePercent(exceptionRateSuspect)} (+${exceptionRateDeltaPoints} pp${ratioSuffix}, ${candidate.exceptionCount} exceptions)`,
        );
        severityScore += 45 + Math.min(45, exceptionRateDeltaPoints * 2);
      }
    }

    // 4. Optional RUM session error-rate regression check.
    const rumErrorRateSuspect: number | undefined = getRumErrorRate(candidate);
    if (
      baselineHasRum &&
      candidateHasRum &&
      rumErrorRateBaseline !== undefined &&
      rumErrorRateSuspect !== undefined
    ) {
      const rumDeltaPoints: number = roundTo(
        (rumErrorRateSuspect - rumErrorRateBaseline) * 100,
        2,
      );
      const requiredRumDeltaPoints: number =
        rumErrorRateBaseline === 0
          ? thresholds.rumErrorRateMinDeltaPoints * sensitivity
          : thresholds.rumErrorRateMinDeltaPoints;

      if (
        (candidate.rumErrorSessionCount || 0) >=
          thresholds.minRumErrorSessionsInSuspect &&
        rumErrorRateSuspect >= rumErrorRateBaseline * effectiveRumErrorRatio &&
        rumDeltaPoints >= requiredRumDeltaPoints
      ) {
        signals.push("rum_error_rate");
        const rumRatio: number | null =
          rumErrorRateBaseline > 0
            ? roundTo(rumErrorRateSuspect / rumErrorRateBaseline, 2)
            : null;
        const ratioSuffix: string =
          rumRatio !== null ? `, ${formatRatio(rumRatio)}` : "";
        reasons.push(
          `RUM error session rate ${formatFlagRatePercent(rumErrorRateBaseline)} -> ${formatFlagRatePercent(rumErrorRateSuspect)} (+${rumDeltaPoints} pp${ratioSuffix}, ${candidate.rumErrorSessionCount || 0}/${candidate.rumSessionCount || 0} sessions)`,
        );
        severityScore += 35 + Math.min(35, rumDeltaPoints);
      }
    }

    if (signals.length > 0) {
      const safeSuspect: string =
        sanitizeText(candidate.variant, MAX_FEATURE_FLAG_VARIANT_LENGTH) ||
        candidate.variant;
      const safeBaseline: string =
        sanitizeText(baseline.variant, MAX_FEATURE_FLAG_VARIANT_LENGTH) ||
        baseline.variant;
      const summary: string = `Feature flag "${safeFlagKey}" variant "${safeSuspect}" regressed vs baseline "${safeBaseline}": ${reasons.join("; ")}.`;

      regressions.push({
        suspectVariant: candidate.variant,
        baselineVariant: baseline.variant,
        signals,
        reasons,
        summary,
        suspectMetrics: candidate,
        baselineMetrics: baseline,
        errorRateBaseline: roundTo(errorRateBaseline, 6),
        errorRateSuspect: roundTo(errorRateSuspect, 6),
        errorRateRatio,
        errorRateDeltaPoints,
        p99BaselineMs: roundTo(p99BaselineMs, 2),
        p99SuspectMs: roundTo(p99SuspectMs, 2),
        p99Ratio,
        p99DeltaMs,
        exceptionRateBaseline: roundTo(exceptionRateBaseline, 6),
        exceptionRateSuspect: roundTo(exceptionRateSuspect, 6),
        exceptionRateRatio,
        exceptionRateDeltaPoints,
        ...(rumErrorRateBaseline !== undefined
          ? { rumErrorRateBaseline: roundTo(rumErrorRateBaseline, 6) }
          : {}),
        ...(rumErrorRateSuspect !== undefined
          ? { rumErrorRateSuspect: roundTo(rumErrorRateSuspect, 6) }
          : {}),
        severityScore: roundTo(severityScore, 2),
      });
    }
  }

  regressions.sort(
    (
      a: FeatureFlagVariantRegression,
      b: FeatureFlagVariantRegression,
    ): number => {
      if (a.severityScore !== b.severityScore) {
        return b.severityScore - a.severityScore;
      }
      return compareAscii(a.suspectVariant, b.suspectVariant);
    },
  );

  if (regressions.length > 0) {
    const explanation: string = regressions
      .map((r: FeatureFlagVariantRegression): string => {
        return r.summary;
      })
      .join(" ");

    return {
      flagKey: safeFlagKey,
      ...(resolvedProvider ? { providerName: resolvedProvider } : {}),
      ...(input.serviceId ? { serviceId: input.serviceId } : {}),
      ...(input.serviceName ? { serviceName: input.serviceName } : {}),
      verdict: FeatureFlagComparisonVerdict.Regression,
      baselineVariant: baseline.variant,
      variants,
      regressions,
      explanation,
    };
  }

  const safeBaseline: string =
    sanitizeText(baseline.variant, MAX_FEATURE_FLAG_VARIANT_LENGTH) ||
    baseline.variant;

  return {
    flagKey: safeFlagKey,
    ...(resolvedProvider ? { providerName: resolvedProvider } : {}),
    ...(input.serviceId ? { serviceId: input.serviceId } : {}),
    ...(input.serviceName ? { serviceName: input.serviceName } : {}),
    verdict: FeatureFlagComparisonVerdict.Healthy,
    baselineVariant: baseline.variant,
    variants,
    regressions: [],
    explanation: `Feature flag "${safeFlagKey}" shows no statistically significant regression across ${eligibleVariants.length} eligible variants compared against baseline "${safeBaseline}".`,
  };
}
