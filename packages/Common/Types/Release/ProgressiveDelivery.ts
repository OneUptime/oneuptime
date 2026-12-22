import {
  CanaryAnalysisResult,
  CanaryAnalyzerConfig,
  CanaryMetricCounts,
  CanaryMetricEvaluation,
  CanaryMetricStatus,
  CanaryVerdict,
} from "../../Utils/Release/CanaryAnalyzer";
import { JSONObject } from "../JSON";
import {
  PolicyEvaluationContext,
  PolicyEvaluationDecision,
} from "../Policy/PolicyGateway";

/*
 * BIDIRECTIONAL PROGRESSIVE DELIVERY & FEATURE FLAG CONTROL CONTRACTS (#13216).
 *
 * Pure, client-safe types and deterministic payload parsers/formatters shared
 * across:
 *   - Argo Rollouts (CRD patch command plans + Web MetricProvider responses)
 *   - Flagger (pre-rollout / rollout / confirm-rollout webhook gates)
 *   - Feature Flag control planes (LaunchDarkly, Unleash, Generic OpenFeature
 *     Webhook) with reversible undo metadata
 *   - CanaryGateAPI HTTP endpoints
 */

export enum ProgressiveDeliveryProvider {
  ArgoRollouts = "ArgoRollouts",
  Flagger = "Flagger",
  LaunchDarkly = "LaunchDarkly",
  Unleash = "Unleash",
  OpenFeatureWebhook = "OpenFeatureWebhook",
}

export enum ProgressiveDeliveryAction {
  Promote = "Promote",
  Pause = "Pause",
  Abort = "Abort",
  ToggleFlag = "ToggleFlag",
  KillFlag = "KillFlag",
  RestoreFlag = "RestoreFlag",
}

export enum CanaryGateDecision {
  Promote = "promote",
  Abort = "abort",
  Hold = "hold",
}

export enum CanaryGateInsufficientDataPolicy {
  Hold = "hold",
  Abort = "abort",
  Promote = "promote",
}

export enum CanaryGateMarginalPolicy {
  Hold = "hold",
  Abort = "abort",
  Promote = "promote",
}

export const DEFAULT_CANARY_GATE_WINDOW_MINUTES: number = 15;
export const MIN_CANARY_GATE_WINDOW_MINUTES: number = 1;
export const MAX_CANARY_GATE_WINDOW_MINUTES: number = 24 * 60;
export const DEFAULT_FLAGGER_FAIL_HTTP_STATUS_CODE: number = 500;
export const ALLOWED_GATE_FAILURE_HTTP_STATUS_CODES: ReadonlySet<number> =
  new Set<number>([409, 412, 422, 500, 503]);

export interface ProgressiveDeliveryTarget {
  /**
   * Workload or rollout name (e.g., Argo Rollout or Flagger Canary name).
   */
  resourceName?: string | undefined;
  /**
   * Kubernetes namespace for rollout controllers.
   */
  namespace?: string | undefined;
  /**
   * Deployment / flag environment (e.g., "production", "staging").
   */
  environment?: string | undefined;
  /**
   * External provider project key (LaunchDarkly projectKey / Unleash projectId).
   */
  projectKey?: string | undefined;
  /**
   * Feature flag key / feature toggle name.
   */
  flagKey?: string | undefined;
  /**
   * Optional OneUptime Service ID associated with this rollout or flag.
   */
  serviceId?: string | undefined;
  /**
   * Optional Kubernetes Cluster ID for cluster-scoped execution.
   */
  clusterId?: string | undefined;
}

export interface ProgressiveDeliveryActionRequest {
  projectId: string;
  provider: ProgressiveDeliveryProvider;
  action: ProgressiveDeliveryAction;
  target: ProgressiveDeliveryTarget;
  /**
   * When true, validates inputs, builds command/HTTP plans, evaluates
   * PolicyGatewayService, and captures undo metadata without executing
   * external mutations.
   */
  dryRun?: boolean | undefined;
  reason?: string | undefined;
  /**
   * For Argo Rollouts Promote: promotes directly to full traffic (equivalent
   * to `kubectl argo rollouts promote --full`).
   */
  promoteFull?: boolean | undefined;
  /**
   * Desired boolean enabled state for ToggleFlag / RestoreFlag.
   */
  desiredFlagState?: boolean | undefined;
  /**
   * Optional desired variant / variation key for OpenFeature / flag adapters.
   */
  desiredVariant?: string | undefined;
  /**
   * Whether this action is a reliability mitigation (defaults to true for
   * Abort, Pause, KillFlag, and RestoreFlag; false for Promote and ToggleFlag
   * enabling a feature).
   */
  isReliabilityFix?: boolean | undefined;
  actorUserId?: string | undefined;
  approvedByUserIds?: Array<string> | undefined;
  correlationId?: string | undefined;
  evaluatedAt?: string | undefined;
  metadata?: JSONObject | undefined;
}

export interface FeatureFlagStateSnapshot {
  provider: ProgressiveDeliveryProvider;
  flagKey: string;
  environment: string;
  projectKey?: string | undefined;
  enabled: boolean;
  variant?: string | undefined;
  version?: string | number | undefined;
  capturedAt: string;
  /**
   * Secret-redacted summary of relevant provider metadata.
   */
  rawSummary?: JSONObject | undefined;
}

export interface FeatureFlagReverseRequestSpec {
  method: "PATCH" | "POST" | "PUT";
  url: string;
  contentType?: string | undefined;
  body?: JSONObject | Array<JSONObject> | undefined;
}

/**
 * Deterministic, secret-free metadata captured before a feature flag mutation
 * so any kill-switch or toggle can be cleanly reversed.
 */
export interface FeatureFlagUndoMetadata {
  provider: ProgressiveDeliveryProvider;
  flagKey: string;
  environment: string;
  projectKey?: string | undefined;
  priorEnabled: boolean;
  priorVariant?: string | undefined;
  capturedAt: string;
  reverseAction: ProgressiveDeliveryAction;
  reverseRequest: FeatureFlagReverseRequestSpec;
}

export interface KubectlCommandSpec {
  binary: "kubectl";
  args: Array<string>;
  displayCommand: string;
  resourceKind: string;
  resourceName: string;
  namespace: string;
  patchType: "merge";
  patchBody: JSONObject;
  kubectlPolicyTier: string;
  kubectlPolicyReason: string;
  requiresHuman: boolean;
  protectedNamespace?: string | undefined;
}

export type ProgressiveDeliveryActionStatus =
  | "executed"
  | "dry_run"
  | "requires_approval"
  | "denied"
  | "failed";

export interface ProgressiveDeliveryActionResult {
  success: boolean;
  executed: boolean;
  dryRun: boolean;
  provider: ProgressiveDeliveryProvider;
  action: ProgressiveDeliveryAction;
  status: ProgressiveDeliveryActionStatus;
  summary: string;
  policyDecision?: PolicyEvaluationDecision | undefined;
  policyAuditRecordId?: string | undefined;
  commandPlan?: KubectlCommandSpec | undefined;
  priorFlagState?: FeatureFlagStateSnapshot | undefined;
  newFlagState?: FeatureFlagStateSnapshot | undefined;
  undoMetadata?: FeatureFlagUndoMetadata | undefined;
  httpStatusCode?: number | undefined;
  executedAt: string;
  error?: string | undefined;
}

export interface ProgressiveDeliveryExecutionOptions {
  policyContext?: PolicyEvaluationContext | undefined;
}

export interface ProgressiveDeliveryAdapter {
  readonly provider: ProgressiveDeliveryProvider;
  executeAction(
    request: ProgressiveDeliveryActionRequest,
    options?: ProgressiveDeliveryExecutionOptions,
  ): Promise<ProgressiveDeliveryActionResult>;
  undo?(
    undoMetadata: FeatureFlagUndoMetadata,
    request: Omit<ProgressiveDeliveryActionRequest, "action">,
    options?: ProgressiveDeliveryExecutionOptions,
  ): Promise<ProgressiveDeliveryActionResult>;
}

export interface FeatureFlagControlAdapterInterface
  extends ProgressiveDeliveryAdapter {
  readFlagState(
    target: ProgressiveDeliveryTarget,
  ): Promise<FeatureFlagStateSnapshot>;
  undo(
    undoMetadata: FeatureFlagUndoMetadata,
    request: Omit<ProgressiveDeliveryActionRequest, "action">,
    options?: ProgressiveDeliveryExecutionOptions,
  ): Promise<ProgressiveDeliveryActionResult>;
}

export interface CanaryGateRequest {
  serviceId: string;
  baselineVersion: string;
  canaryVersion: string;
  startTime?: string | undefined;
  endTime?: string | undefined;
  windowMinutes?: number | undefined;
  versionAttributeKey?: string | undefined;
  bucketSizeInSeconds?: number | undefined;
  includeDefaultSaturationMetrics?: boolean | undefined;
  analyzerConfig?: CanaryAnalyzerConfig | undefined;
  insufficientDataPolicy?: CanaryGateInsufficientDataPolicy | undefined;
  marginalPolicy?: CanaryGateMarginalPolicy | undefined;
  failWithStatusCode?: boolean | undefined;
  failHttpStatusCode?: number | undefined;
  holdHttpStatusCode?: number | undefined;
  provider?: ProgressiveDeliveryProvider | undefined;
  rolloutName?: string | undefined;
  namespace?: string | undefined;
  phase?: string | undefined;
}

export interface CanaryGateMetricSummary {
  id: string;
  name: string;
  status: CanaryMetricStatus;
  score: number | null;
  weight: number;
  critical: boolean;
  pValue: number | null;
  effectSize: number | null;
  relativeShift: number | null;
  explanation: string;
}

/**
 * Argo Rollouts AnalysisTemplate `web` metric provider response contract.
 * Exposes flat top-level fields compatible with JSONPath expressions like
 * `result.pass == true`, `result.decision == "promote"`, and `result.score >= 75`.
 */
export interface ArgoRolloutsWebMetricResponse {
  ok: boolean;
  pass: boolean;
  promote: boolean;
  abort: boolean;
  hold: boolean;
  decision: CanaryGateDecision;
  score: number;
  verdict: CanaryVerdict;
  summary: string;
}

/**
 * Standard Flagger webhook request body (`pre-rollout`, `rollout`,
 * `confirm-rollout`, `confirm-promotion`).
 */
export interface FlaggerWebhookPayload {
  name?: string | undefined;
  namespace?: string | undefined;
  phase?: string | undefined;
  checksum?: string | undefined;
  metadata?: Record<string, string> | undefined;
}

/**
 * Flagger webhook gate response contract. Flagger interprets HTTP 200 as
 * pass and non-2xx (default HTTP 500, or 409 when configured) as failure.
 */
export interface FlaggerWebhookResponse {
  status: "ok" | "fail" | "hold";
  httpStatusCode: number;
  pass: boolean;
  decision: CanaryGateDecision;
  score: number;
  verdict: CanaryVerdict;
  message: string;
  name?: string | undefined;
  namespace?: string | undefined;
  phase?: string | undefined;
}

export interface CanaryGateResponse {
  decision: CanaryGateDecision;
  pass: boolean;
  score: number;
  rawScore: number;
  verdict: CanaryVerdict;
  summary: string;
  serviceId: string;
  baselineVersion: string;
  canaryVersion: string;
  evaluatedAt: string;
  window: {
    startTime: string;
    endTime: string;
    bucketSizeInSeconds: number;
  };
  criticalFailures: Array<string>;
  insufficientCriticalMetrics: Array<string>;
  counts: CanaryMetricCounts;
  metrics: Array<CanaryGateMetricSummary>;
  argoRollouts: ArgoRolloutsWebMetricResponse;
  flagger: FlaggerWebhookResponse;
}

/**
 * Structural subset of CanaryEvaluationReport so pure formatters in Common/Types
 * stay completely independent of Common/Server.
 */
export interface CanaryGateEvaluationInput {
  projectId: string;
  serviceId: string;
  baselineVersion: string;
  canaryVersion: string;
  startTime: Date;
  endTime: Date;
  bucketSizeInSeconds: number;
  analysis: CanaryAnalysisResult;
}

const VALID_PROVIDERS: ReadonlySet<string> = new Set<string>(
  Object.values(ProgressiveDeliveryProvider),
);
const VALID_ACTIONS: ReadonlySet<string> = new Set<string>(
  Object.values(ProgressiveDeliveryAction),
);
const VALID_GATE_DECISIONS: ReadonlySet<string> = new Set<string>(
  Object.values(CanaryGateDecision),
);
const VALID_INSUFFICIENT_DATA_POLICIES: ReadonlySet<string> = new Set<string>(
  Object.values(CanaryGateInsufficientDataPolicy),
);
const VALID_MARGINAL_POLICIES: ReadonlySet<string> = new Set<string>(
  Object.values(CanaryGateMarginalPolicy),
);

export function isProgressiveDeliveryProvider(
  value: unknown,
): value is ProgressiveDeliveryProvider {
  return typeof value === "string" && VALID_PROVIDERS.has(value);
}

export function isProgressiveDeliveryAction(
  value: unknown,
): value is ProgressiveDeliveryAction {
  return typeof value === "string" && VALID_ACTIONS.has(value);
}

export function isCanaryGateDecision(
  value: unknown,
): value is CanaryGateDecision {
  return typeof value === "string" && VALID_GATE_DECISIONS.has(value);
}

export function isCanaryGateInsufficientDataPolicy(
  value: unknown,
): value is CanaryGateInsufficientDataPolicy {
  return (
    typeof value === "string" && VALID_INSUFFICIENT_DATA_POLICIES.has(value)
  );
}

export function isCanaryGateMarginalPolicy(
  value: unknown,
): value is CanaryGateMarginalPolicy {
  return typeof value === "string" && VALID_MARGINAL_POLICIES.has(value);
}

/**
 * Maps a statistical CanaryVerdict to a progressive delivery gate decision.
 * Defaults are strictly fail-closed: InsufficientData and Marginal map to
 * `hold` (`pass: false`) unless the caller explicitly configures another policy.
 */
export function mapCanaryVerdictToGateDecision(data: {
  verdict: CanaryVerdict;
  insufficientDataPolicy?: CanaryGateInsufficientDataPolicy | undefined;
  marginalPolicy?: CanaryGateMarginalPolicy | undefined;
}): {
  decision: CanaryGateDecision;
  pass: boolean;
} {
  switch (data.verdict) {
    case CanaryVerdict.Pass:
      return {
        decision: CanaryGateDecision.Promote,
        pass: true,
      };
    case CanaryVerdict.Fail:
      return {
        decision: CanaryGateDecision.Abort,
        pass: false,
      };
    case CanaryVerdict.InsufficientData: {
      const policy: CanaryGateInsufficientDataPolicy =
        data.insufficientDataPolicy ?? CanaryGateInsufficientDataPolicy.Hold;

      if (policy === CanaryGateInsufficientDataPolicy.Promote) {
        return { decision: CanaryGateDecision.Promote, pass: true };
      }

      if (policy === CanaryGateInsufficientDataPolicy.Abort) {
        return { decision: CanaryGateDecision.Abort, pass: false };
      }

      return { decision: CanaryGateDecision.Hold, pass: false };
    }
    case CanaryVerdict.Marginal: {
      const policy: CanaryGateMarginalPolicy =
        data.marginalPolicy ?? CanaryGateMarginalPolicy.Hold;

      if (policy === CanaryGateMarginalPolicy.Promote) {
        return { decision: CanaryGateDecision.Promote, pass: true };
      }

      if (policy === CanaryGateMarginalPolicy.Abort) {
        return { decision: CanaryGateDecision.Abort, pass: false };
      }

      return { decision: CanaryGateDecision.Hold, pass: false };
    }
  }
}

export function normalizeGateFailureHttpStatusCode(
  requested: number | undefined,
  fallback: number = DEFAULT_FLAGGER_FAIL_HTTP_STATUS_CODE,
): number {
  if (
    typeof requested === "number" &&
    Number.isInteger(requested) &&
    ALLOWED_GATE_FAILURE_HTTP_STATUS_CODES.has(requested)
  ) {
    return requested;
  }

  return fallback;
}

export function resolveFlaggerHttpStatusCode(data: {
  decision: CanaryGateDecision;
  failHttpStatusCode?: number | undefined;
  holdHttpStatusCode?: number | undefined;
}): number {
  if (data.decision === CanaryGateDecision.Promote) {
    return 200;
  }

  if (data.decision === CanaryGateDecision.Hold) {
    return normalizeGateFailureHttpStatusCode(
      data.holdHttpStatusCode ?? data.failHttpStatusCode,
      DEFAULT_FLAGGER_FAIL_HTTP_STATUS_CODE,
    );
  }

  return normalizeGateFailureHttpStatusCode(
    data.failHttpStatusCode,
    DEFAULT_FLAGGER_FAIL_HTTP_STATUS_CODE,
  );
}

export function formatArgoRolloutsWebMetricResponse(data: {
  decision: CanaryGateDecision;
  pass: boolean;
  score: number;
  verdict: CanaryVerdict;
  summary: string;
}): ArgoRolloutsWebMetricResponse {
  return {
    ok: data.pass,
    pass: data.pass,
    promote: data.decision === CanaryGateDecision.Promote,
    abort: data.decision === CanaryGateDecision.Abort,
    hold: data.decision === CanaryGateDecision.Hold,
    decision: data.decision,
    score: data.score,
    verdict: data.verdict,
    summary: data.summary,
  };
}

export function formatFlaggerWebhookResponse(data: {
  decision: CanaryGateDecision;
  pass: boolean;
  score: number;
  verdict: CanaryVerdict;
  summary: string;
  name?: string | undefined;
  namespace?: string | undefined;
  phase?: string | undefined;
  failHttpStatusCode?: number | undefined;
  holdHttpStatusCode?: number | undefined;
}): FlaggerWebhookResponse {
  const httpStatusCode: number = resolveFlaggerHttpStatusCode({
    decision: data.decision,
    failHttpStatusCode: data.failHttpStatusCode,
    holdHttpStatusCode: data.holdHttpStatusCode,
  });

  const status: "ok" | "fail" | "hold" =
    data.decision === CanaryGateDecision.Promote
      ? "ok"
      : data.decision === CanaryGateDecision.Hold
        ? "hold"
        : "fail";

  return {
    status,
    httpStatusCode,
    pass: data.pass,
    decision: data.decision,
    score: data.score,
    verdict: data.verdict,
    message: data.summary,
    ...(data.name ? { name: data.name } : {}),
    ...(data.namespace ? { namespace: data.namespace } : {}),
    ...(data.phase ? { phase: data.phase } : {}),
  };
}

export function formatCanaryGateResponse(data: {
  report: CanaryGateEvaluationInput;
  evaluatedAt?: Date | undefined;
  insufficientDataPolicy?: CanaryGateInsufficientDataPolicy | undefined;
  marginalPolicy?: CanaryGateMarginalPolicy | undefined;
  failHttpStatusCode?: number | undefined;
  holdHttpStatusCode?: number | undefined;
  rolloutName?: string | undefined;
  namespace?: string | undefined;
  phase?: string | undefined;
}): CanaryGateResponse {
  const analysis: CanaryAnalysisResult = data.report.analysis;
  const { decision, pass } = mapCanaryVerdictToGateDecision({
    verdict: analysis.verdict,
    insufficientDataPolicy: data.insufficientDataPolicy,
    marginalPolicy: data.marginalPolicy,
  });

  const metrics: Array<CanaryGateMetricSummary> = analysis.metrics.map(
    (metric: CanaryMetricEvaluation): CanaryGateMetricSummary => {
      return {
        id: metric.id,
        name: metric.name,
        status: metric.status,
        score: metric.score,
        weight: metric.weight,
        critical: metric.critical,
        pValue: metric.pValue,
        effectSize: metric.effectSize,
        relativeShift: metric.relativeShift,
        explanation: metric.explanation,
      };
    },
  );

  const argoRollouts: ArgoRolloutsWebMetricResponse =
    formatArgoRolloutsWebMetricResponse({
      decision,
      pass,
      score: analysis.score,
      verdict: analysis.verdict,
      summary: analysis.summary,
    });

  const flagger: FlaggerWebhookResponse = formatFlaggerWebhookResponse({
    decision,
    pass,
    score: analysis.score,
    verdict: analysis.verdict,
    summary: analysis.summary,
    name: data.rolloutName,
    namespace: data.namespace,
    phase: data.phase,
    failHttpStatusCode: data.failHttpStatusCode,
    holdHttpStatusCode: data.holdHttpStatusCode,
  });

  return {
    decision,
    pass,
    score: analysis.score,
    rawScore: analysis.rawScore,
    verdict: analysis.verdict,
    summary: analysis.summary,
    serviceId: data.report.serviceId,
    baselineVersion: data.report.baselineVersion,
    canaryVersion: data.report.canaryVersion,
    evaluatedAt: (data.evaluatedAt ?? data.report.endTime).toISOString(),
    window: {
      startTime: data.report.startTime.toISOString(),
      endTime: data.report.endTime.toISOString(),
      bucketSizeInSeconds: data.report.bucketSizeInSeconds,
    },
    criticalFailures: analysis.criticalFailures.slice(),
    insufficientCriticalMetrics: analysis.insufficientCriticalMetrics.slice(),
    counts: { ...analysis.counts },
    metrics,
    argoRollouts,
    flagger,
  };
}

function readOptionalTrimmedString(value: unknown): string | undefined {
  if (typeof value !== "string") {
    return undefined;
  }

  const trimmed: string = value.trim();
  return trimmed.length > 0 ? trimmed : undefined;
}

function readStringMap(value: unknown): Record<string, string> | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }

  const out: Record<string, string> = {};
  for (const [key, rawVal] of Object.entries(
    value as Record<string, unknown>,
  )) {
    if (
      typeof rawVal === "string" ||
      typeof rawVal === "number" ||
      typeof rawVal === "boolean"
    ) {
      out[key] = String(rawVal);
    }
  }

  return Object.keys(out).length > 0 ? out : undefined;
}

/**
 * Parses a Flagger webhook JSON body (`{ name, namespace, phase, checksum, metadata }`)
 * combined with optional query parameters into a normalized FlaggerWebhookPayload
 * and flattened gate input object.
 */
export function parseFlaggerWebhookPayload(
  body: JSONObject,
  query: Record<string, unknown> = {},
): {
  flagger: FlaggerWebhookPayload;
  gateInput: JSONObject;
} {
  const safeBody: JSONObject =
    body && typeof body === "object" && !Array.isArray(body) ? body : {};
  const metadata: Record<string, string> | undefined = readStringMap(
    safeBody["metadata"],
  );

  const name: string | undefined =
    readOptionalTrimmedString(safeBody["name"]) ??
    readOptionalTrimmedString(query["name"]) ??
    readOptionalTrimmedString(query["rolloutName"]);
  const namespace: string | undefined =
    readOptionalTrimmedString(safeBody["namespace"]) ??
    readOptionalTrimmedString(query["namespace"]);
  const phase: string | undefined =
    readOptionalTrimmedString(safeBody["phase"]) ??
    readOptionalTrimmedString(query["phase"]);
  const checksum: string | undefined = readOptionalTrimmedString(
    safeBody["checksum"],
  );

  const flagger: FlaggerWebhookPayload = {
    ...(name ? { name } : {}),
    ...(namespace ? { namespace } : {}),
    ...(phase ? { phase } : {}),
    ...(checksum ? { checksum } : {}),
    ...(metadata ? { metadata } : {}),
  };

  /*
   * Precedence: query params < Flagger metadata < explicit top-level body keys
   * (excluding Flagger wrapper fields `metadata` and `checksum`).
   */
  const gateInput: JSONObject = {
    ...(query as JSONObject),
    ...(metadata || {}),
    ...safeBody,
  };

  if (name && !gateInput["rolloutName"]) {
    gateInput["rolloutName"] = name;
  }

  if (namespace && !gateInput["namespace"]) {
    gateInput["namespace"] = namespace;
  }

  if (phase && !gateInput["phase"]) {
    gateInput["phase"] = phase;
  }

  gateInput["provider"] = ProgressiveDeliveryProvider.Flagger;

  return {
    flagger,
    gateInput,
  };
}

/**
 * Parses an Argo Rollouts AnalysisTemplate web metric request payload
 * (supporting standard aliases such as `stableVersion`/`stableHash` and
 * `canaryHash`/`rolloutName`/`name`).
 */
export function parseArgoRolloutsWebhookPayload(
  body: JSONObject,
  query: Record<string, unknown> = {},
): {
  rolloutName?: string | undefined;
  namespace?: string | undefined;
  gateInput: JSONObject;
} {
  const safeBody: JSONObject =
    body && typeof body === "object" && !Array.isArray(body) ? body : {};

  const merged: JSONObject = {
    ...(query as JSONObject),
    ...safeBody,
  };

  const rolloutName: string | undefined =
    readOptionalTrimmedString(merged["rolloutName"]) ??
    readOptionalTrimmedString(merged["name"]);
  const namespace: string | undefined = readOptionalTrimmedString(
    merged["namespace"],
  );

  if (!merged["baselineVersion"]) {
    const alias: string | undefined =
      readOptionalTrimmedString(merged["stableVersion"]) ??
      readOptionalTrimmedString(merged["stableHash"]);
    if (alias) {
      merged["baselineVersion"] = alias;
    }
  }

  if (!merged["canaryVersion"]) {
    const alias: string | undefined = readOptionalTrimmedString(
      merged["canaryHash"],
    );
    if (alias) {
      merged["canaryVersion"] = alias;
    }
  }

  if (rolloutName) {
    merged["rolloutName"] = rolloutName;
  }

  if (namespace) {
    merged["namespace"] = namespace;
  }

  if (!merged["provider"]) {
    merged["provider"] = ProgressiveDeliveryProvider.ArgoRollouts;
  }

  return {
    ...(rolloutName ? { rolloutName } : {}),
    ...(namespace ? { namespace } : {}),
    gateInput: merged,
  };
}
