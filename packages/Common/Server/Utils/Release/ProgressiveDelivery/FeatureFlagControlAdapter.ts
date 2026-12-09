import crypto from "crypto";
import OneUptimeDate from "../../../../Types/Date";
import Dictionary from "../../../../Types/Dictionary";
import BadDataException from "../../../../Types/Exception/BadDataException";
import EgressGuardException, {
  EgressFailureReason,
} from "../../../../Types/Exception/EgressGuardException";
import { JSONObject } from "../../../../Types/JSON";
import {
  PolicyActionCategory,
  PolicyExecutionPlane,
  PolicyGatewayEvaluationResult,
  PolicyRiskTier,
} from "../../../../Types/Policy/PolicyGateway";
import {
  FeatureFlagControlAdapterInterface,
  FeatureFlagStateSnapshot,
  FeatureFlagUndoMetadata,
  ProgressiveDeliveryAction,
  ProgressiveDeliveryActionRequest,
  ProgressiveDeliveryActionResult,
  ProgressiveDeliveryExecutionOptions,
  ProgressiveDeliveryProvider,
  ProgressiveDeliveryTarget,
} from "../../../../Types/Release/ProgressiveDelivery";
import DataSourceEgressGuard, {
  EgressGuardOptions,
} from "../../DataSource/EgressGuard";
import DataSourceHttpFetch, {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "../../DataSource/HttpFetch";
import { REDACTED, redactLogString, redactLogValue } from "../../LogRedaction";
import PolicyGatewayService from "../../Policy/PolicyGatewayService";

/*
 * FEATURE FLAG CONTROL PLANE ADAPTERS (#13216).
 *
 * Concrete bidirectional adapters for killing, toggling, reading, and cleanly
 * restoring feature flags across:
 *   - LaunchDarkly (REST API v2 JSON Patch)
 *   - Unleash (Admin API environment toggle on/off)
 *   - Generic OpenFeature Webhook (HMAC-SHA256 signed JSON webhook)
 *
 * Security & safety invariants enforced by EVERY adapter:
 *   1. DataSourceEgressGuard SSRF validation on every outbound URL before any
 *      network transport call (even in dry-run or test-injected transports).
 *   2. PolicyGatewayService gating on `PolicyExecutionPlane.ProgressiveDelivery`
 *      with tamper-evident audit records.
 *   3. Secret redaction across error messages, summaries, provider metadata,
 *      and undo payloads — raw API keys/tokens/signing secrets are never
 *      stored in undo metadata or surfaced in results.
 *   4. Deterministic reversible undo metadata capturing prior flag state and
 *      the exact reverse call, executable via `adapter.undo(...)`.
 */

export const DEFAULT_LAUNCHDARKLY_BASE_URL: string =
  "https://app.launchdarkly.com";
export const DEFAULT_OPENFEATURE_SIGNATURE_HEADER: string =
  "X-OneUptime-Signature-256";
export const DEFAULT_OPENFEATURE_TIMESTAMP_HEADER: string =
  "X-OneUptime-Timestamp";
export const OPENFEATURE_CONTROL_WEBHOOK_SCHEMA: string =
  "oneuptime.openfeature.control.v1";

const DEFAULT_HTTP_TIMEOUT_IN_MS: number = 15_000;
const MAX_IDENTIFIER_LENGTH: number = 200;
const SAFE_FLAG_IDENTIFIER_REGEX: RegExp = /^[A-Za-z0-9._:@-]+$/;

export type FeatureFlagHttpTransport = (
  request: DataSourceHttpRequest,
) => Promise<DataSourceHttpResponse>;

export interface BaseFeatureFlagAdapterConfig {
  timeoutInMs?: number | undefined;
  egressOptions?: EgressGuardOptions | undefined;
  httpTransport?: FeatureFlagHttpTransport | undefined;
}

export interface LaunchDarklyFlagAdapterConfig
  extends BaseFeatureFlagAdapterConfig {
  apiKey: string;
  baseUrl?: string | undefined;
  projectKey?: string | undefined;
  environment?: string | undefined;
}

export interface UnleashFlagAdapterConfig extends BaseFeatureFlagAdapterConfig {
  apiToken: string;
  baseUrl: string;
  projectId?: string | undefined;
  environment?: string | undefined;
}

export interface OpenFeatureWebhookFlagAdapterConfig
  extends BaseFeatureFlagAdapterConfig {
  webhookUrl: string;
  signingSecret: string;
  readUrl?: string | undefined;
  authToken?: string | undefined;
  environment?: string | undefined;
  signatureHeaderName?: string | undefined;
  timestampHeaderName?: string | undefined;
}

export type FeatureFlagAdapterFactoryConfig =
  | ({
      provider: ProgressiveDeliveryProvider.LaunchDarkly;
    } & LaunchDarklyFlagAdapterConfig)
  | ({
      provider: ProgressiveDeliveryProvider.Unleash;
    } & UnleashFlagAdapterConfig)
  | ({
      provider: ProgressiveDeliveryProvider.OpenFeatureWebhook;
    } & OpenFeatureWebhookFlagAdapterConfig);

function escapeJsonPointerSegment(segment: string): string {
  return segment.replace(/~/g, "~0").replace(/\//g, "~1");
}

function validateSafeIdentifier(rawValue: unknown, label: string): string {
  if (typeof rawValue !== "string" || rawValue.length === 0) {
    throw new BadDataException(`${label} is required.`);
  }

  if (
    rawValue.length > MAX_IDENTIFIER_LENGTH ||
    rawValue.includes("..") ||
    rawValue.includes("\0") ||
    !SAFE_FLAG_IDENTIFIER_REGEX.test(rawValue)
  ) {
    throw new BadDataException(
      `Invalid ${label}: must contain only alphanumeric characters and '.', '_', ':', '@', or '-' (1-${MAX_IDENTIFIER_LENGTH} characters).`,
    );
  }

  return rawValue;
}

function stripTrailingSlashes(url: string): string {
  return url.replace(/\/+$/, "");
}

function assertNoEmbeddedCredentials(rawUrl: string, label: string): URL {
  let parsed: URL;
  try {
    parsed = new URL(rawUrl);
  } catch {
    throw new EgressGuardException(
      `Invalid ${label} URL.`,
      EgressFailureReason.InvalidTarget,
    );
  }

  if (parsed.username || parsed.password) {
    throw new EgressGuardException(
      `${label} URL must not embed credentials in the URL.`,
      EgressFailureReason.InvalidTarget,
    );
  }

  return parsed;
}

export function redactFeatureFlagSecrets(
  text: string,
  knownSecrets: ReadonlyArray<string | undefined>,
): string {
  let output: string = text || "";

  for (const secret of knownSecrets) {
    if (!secret || secret.length < 4) {
      continue;
    }

    output = output.split(secret).join(REDACTED);

    const encoded: string = encodeURIComponent(secret);
    if (encoded !== secret) {
      output = output.split(encoded).join(REDACTED);
    }
  }

  return redactLogString(output);
}

function scrubDeepStringSecrets(
  value: unknown,
  knownSecrets: ReadonlyArray<string | undefined>,
  depth: number = 0,
): unknown {
  if (depth > 8 || value === null || value === undefined) {
    return value;
  }

  if (typeof value === "string") {
    return redactFeatureFlagSecrets(value, knownSecrets);
  }

  if (Array.isArray(value)) {
    return value.map((item: unknown): unknown => {
      return scrubDeepStringSecrets(item, knownSecrets, depth + 1);
    });
  }

  if (typeof value === "object") {
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(value as Record<string, unknown>)) {
      out[k] = scrubDeepStringSecrets(v, knownSecrets, depth + 1);
    }
    return out;
  }

  return value;
}

function sanitizeProviderSummary(
  value: unknown,
  knownSecrets: ReadonlyArray<string | undefined>,
): JSONObject | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }

  const structurallyRedacted: unknown = redactLogValue(value);
  const scrubbed: unknown = scrubDeepStringSecrets(
    structurallyRedacted,
    knownSecrets,
  );

  return scrubbed && typeof scrubbed === "object" && !Array.isArray(scrubbed)
    ? (scrubbed as JSONObject)
    : undefined;
}

function isFeatureFlagAction(action: ProgressiveDeliveryAction): boolean {
  return (
    action === ProgressiveDeliveryAction.KillFlag ||
    action === ProgressiveDeliveryAction.ToggleFlag ||
    action === ProgressiveDeliveryAction.RestoreFlag
  );
}

function resolveFlagPolicyActionName(
  action: ProgressiveDeliveryAction,
): string {
  switch (action) {
    case ProgressiveDeliveryAction.KillFlag:
      return "kill_feature_flag";
    case ProgressiveDeliveryAction.RestoreFlag:
      return "restore_feature_flag";
    case ProgressiveDeliveryAction.ToggleFlag:
    default:
      return "toggle_feature_flag";
  }
}

export function computeOpenFeatureWebhookSignature(data: {
  rawBody: string;
  timestamp: string;
  signingSecret: string;
}): string {
  const digest: string = crypto
    .createHmac("sha256", data.signingSecret)
    .update(`${data.timestamp}.${data.rawBody}`, "utf8")
    .digest("hex");

  return `sha256=${digest}`;
}

export function verifyOpenFeatureWebhookSignature(data: {
  rawBody: string;
  timestamp: string;
  signature: string;
  signingSecret: string;
}): boolean {
  if (
    !data.signature ||
    !data.signingSecret ||
    !data.timestamp ||
    !data.signature.startsWith("sha256=")
  ) {
    return false;
  }

  const expected: string = computeOpenFeatureWebhookSignature({
    rawBody: data.rawBody,
    timestamp: data.timestamp,
    signingSecret: data.signingSecret,
  });

  const expectedBuf: Buffer = Buffer.from(expected, "utf8");
  const actualBuf: Buffer = Buffer.from(data.signature, "utf8");

  if (expectedBuf.length !== actualBuf.length) {
    return false;
  }

  return crypto.timingSafeEqual(expectedBuf, actualBuf);
}

interface ResolvedFlagMutationPlan {
  flagKey: string;
  environment: string;
  projectKey?: string | undefined;
  desiredEnabled: boolean;
  desiredVariant?: string | undefined;
  priorState: FeatureFlagStateSnapshot;
  undoMetadata: FeatureFlagUndoMetadata;
  httpRequest: {
    method: "PATCH" | "POST" | "PUT";
    url: string;
    headers: Dictionary<string>;
    body?: string | undefined;
  };
}

abstract class BaseFeatureFlagControlAdapter
  implements FeatureFlagControlAdapterInterface
{
  public abstract readonly provider: ProgressiveDeliveryProvider;

  protected readonly timeoutInMs: number;
  protected readonly egressOptions: EgressGuardOptions | undefined;
  protected readonly httpTransport: FeatureFlagHttpTransport;

  protected constructor(config: BaseFeatureFlagAdapterConfig) {
    this.timeoutInMs = config.timeoutInMs ?? DEFAULT_HTTP_TIMEOUT_IN_MS;
    this.egressOptions = config.egressOptions;
    this.httpTransport =
      config.httpTransport ??
      ((req: DataSourceHttpRequest): Promise<DataSourceHttpResponse> => {
        return DataSourceHttpFetch.fetch(req);
      });
  }

  protected abstract getSecretsForRedaction(): ReadonlyArray<
    string | undefined
  >;

  protected abstract getTargetLabel(): string;

  protected abstract resolveTargetIdentifiers(
    target: ProgressiveDeliveryTarget,
  ): {
    flagKey: string;
    environment: string;
    projectKey?: string | undefined;
  };

  protected abstract getMutationUrlsForEgressCheck(identifiers: {
    flagKey: string;
    environment: string;
    projectKey?: string | undefined;
  }): Array<string>;

  protected abstract buildMutationPlan(data: {
    request: ProgressiveDeliveryActionRequest;
    identifiers: {
      flagKey: string;
      environment: string;
      projectKey?: string | undefined;
    };
    desiredEnabled: boolean;
    desiredVariant?: string | undefined;
    priorState: FeatureFlagStateSnapshot;
    executedAt: string;
  }): ResolvedFlagMutationPlan;

  protected abstract resolvePriorStateForAction(data: {
    request: ProgressiveDeliveryActionRequest;
    identifiers: {
      flagKey: string;
      environment: string;
      projectKey?: string | undefined;
    };
    desiredEnabledHint: boolean | undefined;
    executedAt: string;
  }): Promise<FeatureFlagStateSnapshot>;

  public abstract readFlagState(
    target: ProgressiveDeliveryTarget,
  ): Promise<FeatureFlagStateSnapshot>;

  protected async sendGuardedRequest(
    request: Omit<DataSourceHttpRequest, "egressOptions" | "acceptAnyStatus">,
  ): Promise<DataSourceHttpResponse> {
    const label: string = this.getTargetLabel();
    assertNoEmbeddedCredentials(request.url, label);

    const egressOpts: EgressGuardOptions = {
      targetLabel: label,
      ...(this.egressOptions || {}),
    };

    /*
     * Enforce SSRF egress validation unconditionally before invoking ANY
     * transport (production DataSourceHttpFetch or test double).
     */
    await DataSourceEgressGuard.assertUrlAllowed(request.url, egressOpts);

    return await this.httpTransport({
      ...request,
      timeoutInMs: request.timeoutInMs ?? this.timeoutInMs,
      egressOptions: egressOpts,
      acceptAnyStatus: true,
    });
  }

  protected sanitizeText(text: string): string {
    return redactFeatureFlagSecrets(text, this.getSecretsForRedaction());
  }

  protected sanitizeSummary(value: unknown): JSONObject | undefined {
    return sanitizeProviderSummary(value, this.getSecretsForRedaction());
  }

  public async executeAction(
    request: ProgressiveDeliveryActionRequest,
    options: ProgressiveDeliveryExecutionOptions = {},
  ): Promise<ProgressiveDeliveryActionResult> {
    const executedAt: string =
      request.evaluatedAt && Number.isFinite(Date.parse(request.evaluatedAt))
        ? new Date(Date.parse(request.evaluatedAt)).toISOString()
        : OneUptimeDate.getCurrentDate().toISOString();

    if (request.provider !== this.provider) {
      throw new BadDataException(
        `Adapter for ${this.provider} cannot execute actions for provider "${String(request.provider)}".`,
      );
    }

    if (!request.projectId || !request.projectId.trim()) {
      throw new BadDataException(
        "The feature flag action names no project. Send the ID of the project the flag belongs to.",
      );
    }

    if (!isFeatureFlagAction(request.action)) {
      throw new BadDataException(
        `Feature flag adapter ${this.provider} only supports KillFlag, ToggleFlag, and RestoreFlag (received "${String(request.action)}").`,
      );
    }

    if (
      request.action === ProgressiveDeliveryAction.KillFlag &&
      request.desiredFlagState === true
    ) {
      throw new BadDataException(
        "KillFlag cannot set desiredFlagState to true; use ToggleFlag or RestoreFlag to enable a flag.",
      );
    }

    if (
      request.action === ProgressiveDeliveryAction.RestoreFlag &&
      typeof request.desiredFlagState !== "boolean"
    ) {
      throw new BadDataException(
        "RestoreFlag requires an explicit boolean desiredFlagState.",
      );
    }

    const identifiers: {
      flagKey: string;
      environment: string;
      projectKey?: string | undefined;
    } = this.resolveTargetIdentifiers(request.target || {});

    // Always enforce SSRF egress validation up front before policy/dry-run/execution.
    const egressOpts: EgressGuardOptions = {
      targetLabel: this.getTargetLabel(),
      ...(this.egressOptions || {}),
    };
    for (const urlToCheck of this.getMutationUrlsForEgressCheck(identifiers)) {
      assertNoEmbeddedCredentials(urlToCheck, this.getTargetLabel());
      await DataSourceEgressGuard.assertUrlAllowed(urlToCheck, egressOpts);
    }

    const isKillOrRestore: boolean =
      request.action === ProgressiveDeliveryAction.KillFlag ||
      request.action === ProgressiveDeliveryAction.RestoreFlag;
    const isDisablingToggle: boolean =
      request.action === ProgressiveDeliveryAction.ToggleFlag &&
      request.desiredFlagState === false;
    const isReliabilityMitigation: boolean =
      isKillOrRestore || isDisablingToggle;

    const riskTier: PolicyRiskTier =
      request.action === ProgressiveDeliveryAction.KillFlag
        ? PolicyRiskTier.LowRiskWrite
        : PolicyRiskTier.StandardWrite;

    const policyResult: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate(
        {
          projectId: request.projectId.trim(),
          plane: PolicyExecutionPlane.ProgressiveDelivery,
          action: resolveFlagPolicyActionName(request.action),
          riskTier,
          category: isReliabilityMitigation
            ? PolicyActionCategory.ReliabilityFix
            : PolicyActionCategory.ConfigurationChange,
          isReliabilityFix: request.isReliabilityFix ?? isReliabilityMitigation,
          isAutomated: !request.actorUserId,
          ...(request.actorUserId ? { actorUserId: request.actorUserId } : {}),
          ...(request.approvedByUserIds
            ? { approvedByUserIds: request.approvedByUserIds }
            : {}),
          target: {
            environment: identifiers.environment,
            resourceType: "feature_flag",
            resourceId: identifiers.flagKey,
            resourceName: identifiers.flagKey,
            ...(request.target?.serviceId
              ? { serviceId: request.target.serviceId }
              : {}),
          },
          evaluatedAt: executedAt,
          ...(request.correlationId
            ? { correlationId: request.correlationId }
            : {}),
          metadata: {
            provider: this.provider,
            flagKey: identifiers.flagKey,
            environment: identifiers.environment,
            ...(identifiers.projectKey
              ? { projectKey: identifiers.projectKey }
              : {}),
            dryRun: request.dryRun === true,
          },
        },
        {
          context: options.policyContext,
        },
      );

    if (!policyResult.decision.allowed) {
      return {
        success: false,
        executed: false,
        dryRun: request.dryRun === true,
        provider: this.provider,
        action: request.action,
        status: policyResult.decision.denied ? "denied" : "requires_approval",
        summary: this.sanitizeText(policyResult.decision.summary),
        policyDecision: policyResult.decision,
        policyAuditRecordId: policyResult.auditRecord.recordId,
        executedAt,
      };
    }

    const desiredEnabledHint: boolean | undefined =
      request.action === ProgressiveDeliveryAction.KillFlag
        ? false
        : request.desiredFlagState;

    let priorState: FeatureFlagStateSnapshot;
    try {
      priorState = await this.resolvePriorStateForAction({
        request,
        identifiers,
        desiredEnabledHint,
        executedAt,
      });
    } catch (error) {
      if (error instanceof EgressGuardException) {
        throw error;
      }

      const sanitizedError: string = this.sanitizeText(
        error instanceof Error ? error.message : String(error),
      );

      return {
        success: false,
        executed: false,
        dryRun: request.dryRun === true,
        provider: this.provider,
        action: request.action,
        status: "failed",
        summary: `Failed to read prior state for flag "${identifiers.flagKey}" on ${this.provider}: ${sanitizedError}`,
        policyDecision: policyResult.decision,
        policyAuditRecordId: policyResult.auditRecord.recordId,
        executedAt,
        error: sanitizedError,
      };
    }

    const desiredEnabled: boolean =
      desiredEnabledHint !== undefined
        ? desiredEnabledHint
        : !priorState.enabled;

    const plan: ResolvedFlagMutationPlan = this.buildMutationPlan({
      request,
      identifiers,
      desiredEnabled,
      desiredVariant: request.desiredVariant,
      priorState,
      executedAt,
    });

    if (request.dryRun === true) {
      return {
        success: true,
        executed: false,
        dryRun: true,
        provider: this.provider,
        action: request.action,
        status: "dry_run",
        summary: `Dry run validated ${this.provider} ${request.action} for flag "${identifiers.flagKey}" in environment "${identifiers.environment}" (${String(priorState.enabled)} -> ${String(desiredEnabled)}).`,
        policyDecision: policyResult.decision,
        policyAuditRecordId: policyResult.auditRecord.recordId,
        priorFlagState: priorState,
        undoMetadata: plan.undoMetadata,
        executedAt,
      };
    }

    let response: DataSourceHttpResponse;
    try {
      response = await this.sendGuardedRequest({
        method: plan.httpRequest.method,
        url: plan.httpRequest.url,
        headers: plan.httpRequest.headers,
        ...(plan.httpRequest.body !== undefined
          ? { body: plan.httpRequest.body }
          : {}),
      });
    } catch (error) {
      if (error instanceof EgressGuardException) {
        throw error;
      }

      const sanitizedError: string = this.sanitizeText(
        error instanceof Error ? error.message : String(error),
      );

      return {
        success: false,
        executed: false,
        dryRun: false,
        provider: this.provider,
        action: request.action,
        status: "failed",
        summary: `Failed to execute ${this.provider} ${request.action} for flag "${identifiers.flagKey}": ${sanitizedError}`,
        policyDecision: policyResult.decision,
        policyAuditRecordId: policyResult.auditRecord.recordId,
        priorFlagState: priorState,
        undoMetadata: plan.undoMetadata,
        executedAt,
        error: sanitizedError,
      };
    }

    if (response.statusCode < 200 || response.statusCode >= 300) {
      const sanitizedBody: string = this.sanitizeText(
        (response.bodyText || "").slice(0, 500),
      );
      const errorMessage: string = `${this.provider} responded with HTTP ${response.statusCode}${
        sanitizedBody ? `: ${sanitizedBody}` : ""
      }`;

      return {
        success: false,
        executed: false,
        dryRun: false,
        provider: this.provider,
        action: request.action,
        status: "failed",
        summary: `Failed to execute ${this.provider} ${request.action} for flag "${identifiers.flagKey}": ${errorMessage}`,
        policyDecision: policyResult.decision,
        policyAuditRecordId: policyResult.auditRecord.recordId,
        priorFlagState: priorState,
        undoMetadata: plan.undoMetadata,
        httpStatusCode: response.statusCode,
        executedAt,
        error: errorMessage,
      };
    }

    const newFlagState: FeatureFlagStateSnapshot = {
      provider: this.provider,
      flagKey: identifiers.flagKey,
      environment: identifiers.environment,
      ...(identifiers.projectKey ? { projectKey: identifiers.projectKey } : {}),
      enabled: desiredEnabled,
      ...(request.desiredVariant ? { variant: request.desiredVariant } : {}),
      capturedAt: executedAt,
      ...(this.sanitizeSummary(response.bodyJson)
        ? { rawSummary: this.sanitizeSummary(response.bodyJson) }
        : {}),
    };

    return {
      success: true,
      executed: true,
      dryRun: false,
      provider: this.provider,
      action: request.action,
      status: "executed",
      summary: `Executed ${this.provider} ${request.action} for flag "${identifiers.flagKey}" in environment "${identifiers.environment}" (${String(priorState.enabled)} -> ${String(desiredEnabled)}).`,
      policyDecision: policyResult.decision,
      policyAuditRecordId: policyResult.auditRecord.recordId,
      priorFlagState: priorState,
      newFlagState,
      undoMetadata: plan.undoMetadata,
      httpStatusCode: response.statusCode,
      executedAt,
    };
  }

  public async undo(
    undoMetadata: FeatureFlagUndoMetadata,
    request: Omit<ProgressiveDeliveryActionRequest, "action">,
    options: ProgressiveDeliveryExecutionOptions = {},
  ): Promise<ProgressiveDeliveryActionResult> {
    if (!undoMetadata || typeof undoMetadata !== "object") {
      throw new BadDataException(
        "The undo has no record of the flag's state before the change, so it cannot be undone. Set the flag back by hand in its provider.",
      );
    }

    if (undoMetadata.provider !== this.provider) {
      throw new BadDataException(
        `Undo metadata provider "${String(undoMetadata.provider)}" does not match adapter provider "${this.provider}".`,
      );
    }

    const flagKey: string = validateSafeIdentifier(
      undoMetadata.flagKey,
      "undoMetadata.flagKey",
    );
    const environment: string = validateSafeIdentifier(
      undoMetadata.environment,
      "undoMetadata.environment",
    );

    if (request.target?.flagKey && request.target.flagKey !== flagKey) {
      throw new BadDataException(
        `Undo target flagKey "${request.target.flagKey}" does not match undoMetadata flagKey "${flagKey}".`,
      );
    }

    if (
      request.target?.environment &&
      request.target.environment !== environment
    ) {
      throw new BadDataException(
        `Undo target environment "${request.target.environment}" does not match undoMetadata environment "${environment}".`,
      );
    }

    return await this.executeAction(
      {
        ...request,
        provider: this.provider,
        action: ProgressiveDeliveryAction.RestoreFlag,
        target: {
          ...(request.target || {}),
          flagKey,
          environment,
          ...(undoMetadata.projectKey
            ? { projectKey: undoMetadata.projectKey }
            : {}),
        },
        desiredFlagState: undoMetadata.priorEnabled,
        ...(undoMetadata.priorVariant !== undefined
          ? { desiredVariant: undoMetadata.priorVariant }
          : {}),
        reason:
          request.reason ||
          `Undo previous feature flag mutation and restore "${flagKey}" in "${environment}" to enabled=${String(undoMetadata.priorEnabled)}.`,
      },
      options,
    );
  }
}

export class LaunchDarklyFlagAdapter extends BaseFeatureFlagControlAdapter {
  public readonly provider: ProgressiveDeliveryProvider =
    ProgressiveDeliveryProvider.LaunchDarkly;

  private readonly apiKey: string;
  private readonly baseUrl: string;
  private readonly defaultProjectKey: string | undefined;
  private readonly defaultEnvironment: string | undefined;

  public constructor(config: LaunchDarklyFlagAdapterConfig) {
    super(config);

    if (!config.apiKey || !config.apiKey.trim()) {
      throw new BadDataException("LaunchDarkly apiKey is required.");
    }

    this.apiKey = config.apiKey.trim();
    this.baseUrl = stripTrailingSlashes(
      (config.baseUrl || DEFAULT_LAUNCHDARKLY_BASE_URL).trim(),
    );
    this.defaultProjectKey = config.projectKey?.trim() || undefined;
    this.defaultEnvironment = config.environment?.trim() || undefined;
  }

  protected getSecretsForRedaction(): ReadonlyArray<string | undefined> {
    return [this.apiKey];
  }

  protected getTargetLabel(): string {
    return "LaunchDarkly API";
  }

  protected resolveTargetIdentifiers(target: ProgressiveDeliveryTarget): {
    flagKey: string;
    environment: string;
    projectKey: string;
  } {
    const projectKey: string = validateSafeIdentifier(
      target.projectKey ?? this.defaultProjectKey,
      "LaunchDarkly projectKey",
    );
    const flagKey: string = validateSafeIdentifier(
      target.flagKey ?? target.resourceName,
      "LaunchDarkly flagKey",
    );
    const environment: string = validateSafeIdentifier(
      target.environment ?? this.defaultEnvironment,
      "LaunchDarkly environment",
    );

    return { flagKey, environment, projectKey };
  }

  private buildFlagUrl(projectKey: string, flagKey: string): string {
    return `${this.baseUrl}/api/v2/flags/${encodeURIComponent(projectKey)}/${encodeURIComponent(flagKey)}`;
  }

  protected getMutationUrlsForEgressCheck(identifiers: {
    flagKey: string;
    environment: string;
    projectKey?: string | undefined;
  }): Array<string> {
    return [
      this.buildFlagUrl(identifiers.projectKey || "", identifiers.flagKey),
    ];
  }

  public async readFlagState(
    target: ProgressiveDeliveryTarget,
  ): Promise<FeatureFlagStateSnapshot> {
    const identifiers: {
      flagKey: string;
      environment: string;
      projectKey: string;
    } = this.resolveTargetIdentifiers(target);
    const url: string = `${this.buildFlagUrl(identifiers.projectKey, identifiers.flagKey)}?env=${encodeURIComponent(identifiers.environment)}`;

    const response: DataSourceHttpResponse = await this.sendGuardedRequest({
      method: "GET",
      url,
      headers: {
        Authorization: this.apiKey,
        Accept: "application/json",
      },
    });

    if (response.statusCode < 200 || response.statusCode >= 300) {
      const sanitizedBody: string = this.sanitizeText(
        (response.bodyText || "").slice(0, 500),
      );
      throw new BadDataException(
        `LaunchDarkly answered HTTP ${response.statusCode}${
          sanitizedBody ? ` (${sanitizedBody})` : ""
        } when OneUptime read the flag's state. Check the LaunchDarkly API key, and the flag's project key, environment and key.`,
      );
    }

    const body: Record<string, unknown> =
      response.bodyJson && typeof response.bodyJson === "object"
        ? (response.bodyJson as Record<string, unknown>)
        : {};
    const environments: Record<string, unknown> =
      body["environments"] && typeof body["environments"] === "object"
        ? (body["environments"] as Record<string, unknown>)
        : {};
    const envState: Record<string, unknown> | undefined =
      environments[identifiers.environment] &&
      typeof environments[identifiers.environment] === "object"
        ? (environments[identifiers.environment] as Record<string, unknown>)
        : undefined;

    if (!envState || typeof envState["on"] !== "boolean") {
      throw new BadDataException(
        `LaunchDarkly response for flag "${identifiers.flagKey}" did not include boolean state for environment "${identifiers.environment}".`,
      );
    }

    const versionRaw: unknown = envState["_version"] ?? body["_version"];
    const version: string | number | undefined =
      typeof versionRaw === "number" || typeof versionRaw === "string"
        ? versionRaw
        : undefined;

    return {
      provider: this.provider,
      flagKey: identifiers.flagKey,
      environment: identifiers.environment,
      projectKey: identifiers.projectKey,
      enabled: envState["on"],
      ...(version !== undefined ? { version } : {}),
      capturedAt: OneUptimeDate.getCurrentDate().toISOString(),
      ...(this.sanitizeSummary({
        key: body["key"],
        name: body["name"],
        kind: body["kind"],
        environmentOn: envState["on"],
        ...(version !== undefined ? { version } : {}),
      })
        ? {
            rawSummary: this.sanitizeSummary({
              key: body["key"],
              name: body["name"],
              kind: body["kind"],
              environmentOn: envState["on"],
              ...(version !== undefined ? { version } : {}),
            }),
          }
        : {}),
    };
  }

  protected async resolvePriorStateForAction(data: {
    request: ProgressiveDeliveryActionRequest;
    identifiers: {
      flagKey: string;
      environment: string;
      projectKey?: string | undefined;
    };
    desiredEnabledHint: boolean | undefined;
    executedAt: string;
  }): Promise<FeatureFlagStateSnapshot> {
    return await this.readFlagState({
      flagKey: data.identifiers.flagKey,
      environment: data.identifiers.environment,
      projectKey: data.identifiers.projectKey,
    });
  }

  protected buildMutationPlan(data: {
    request: ProgressiveDeliveryActionRequest;
    identifiers: {
      flagKey: string;
      environment: string;
      projectKey?: string | undefined;
    };
    desiredEnabled: boolean;
    desiredVariant?: string | undefined;
    priorState: FeatureFlagStateSnapshot;
    executedAt: string;
  }): ResolvedFlagMutationPlan {
    const projectKey: string = data.identifiers.projectKey || "";
    const url: string = this.buildFlagUrl(projectKey, data.identifiers.flagKey);
    const patchPath: string = `/environments/${escapeJsonPointerSegment(data.identifiers.environment)}/on`;

    const patchOps: Array<JSONObject> = [
      {
        op: "replace",
        path: patchPath,
        value: data.desiredEnabled,
      },
    ];

    const reversePatchOps: Array<JSONObject> = [
      {
        op: "replace",
        path: patchPath,
        value: data.priorState.enabled,
      },
    ];

    return {
      flagKey: data.identifiers.flagKey,
      environment: data.identifiers.environment,
      projectKey,
      desiredEnabled: data.desiredEnabled,
      priorState: data.priorState,
      undoMetadata: {
        provider: this.provider,
        flagKey: data.identifiers.flagKey,
        environment: data.identifiers.environment,
        projectKey,
        priorEnabled: data.priorState.enabled,
        capturedAt: data.priorState.capturedAt,
        reverseAction: ProgressiveDeliveryAction.RestoreFlag,
        reverseRequest: {
          method: "PATCH",
          url,
          contentType: "application/json",
          body: reversePatchOps,
        },
      },
      httpRequest: {
        method: "PATCH",
        url,
        headers: {
          Authorization: this.apiKey,
          "Content-Type": "application/json",
          Accept: "application/json",
        },
        body: JSON.stringify(patchOps),
      },
    };
  }
}

export class UnleashFlagAdapter extends BaseFeatureFlagControlAdapter {
  public readonly provider: ProgressiveDeliveryProvider =
    ProgressiveDeliveryProvider.Unleash;

  private readonly apiToken: string;
  private readonly baseUrl: string;
  private readonly defaultProjectId: string;
  private readonly defaultEnvironment: string | undefined;

  public constructor(config: UnleashFlagAdapterConfig) {
    super(config);

    if (!config.apiToken || !config.apiToken.trim()) {
      throw new BadDataException("Unleash apiToken is required.");
    }

    if (!config.baseUrl || !config.baseUrl.trim()) {
      throw new BadDataException("Unleash baseUrl is required.");
    }

    this.apiToken = config.apiToken.trim();
    this.baseUrl = stripTrailingSlashes(config.baseUrl.trim());
    this.defaultProjectId = (config.projectId || "default").trim();
    this.defaultEnvironment = config.environment?.trim() || undefined;
  }

  protected getSecretsForRedaction(): ReadonlyArray<string | undefined> {
    return [this.apiToken];
  }

  protected getTargetLabel(): string {
    return "Unleash Admin API";
  }

  protected resolveTargetIdentifiers(target: ProgressiveDeliveryTarget): {
    flagKey: string;
    environment: string;
    projectKey: string;
  } {
    const projectKey: string = validateSafeIdentifier(
      target.projectKey ?? this.defaultProjectId,
      "Unleash projectId",
    );
    const flagKey: string = validateSafeIdentifier(
      target.flagKey ?? target.resourceName,
      "Unleash featureName",
    );
    const environment: string = validateSafeIdentifier(
      target.environment ?? this.defaultEnvironment,
      "Unleash environment",
    );

    return { flagKey, environment, projectKey };
  }

  private buildFeatureUrl(projectId: string, featureName: string): string {
    return `${this.baseUrl}/api/admin/projects/${encodeURIComponent(projectId)}/features/${encodeURIComponent(featureName)}`;
  }

  private buildToggleUrl(
    projectId: string,
    featureName: string,
    environment: string,
    enabled: boolean,
  ): string {
    return `${this.buildFeatureUrl(projectId, featureName)}/environments/${encodeURIComponent(environment)}/${enabled ? "on" : "off"}`;
  }

  protected getMutationUrlsForEgressCheck(identifiers: {
    flagKey: string;
    environment: string;
    projectKey?: string | undefined;
  }): Array<string> {
    const projectId: string = identifiers.projectKey || this.defaultProjectId;
    return [
      this.buildFeatureUrl(projectId, identifiers.flagKey),
      this.buildToggleUrl(
        projectId,
        identifiers.flagKey,
        identifiers.environment,
        false,
      ),
    ];
  }

  public async readFlagState(
    target: ProgressiveDeliveryTarget,
  ): Promise<FeatureFlagStateSnapshot> {
    const identifiers: {
      flagKey: string;
      environment: string;
      projectKey: string;
    } = this.resolveTargetIdentifiers(target);
    const url: string = this.buildFeatureUrl(
      identifiers.projectKey,
      identifiers.flagKey,
    );

    const response: DataSourceHttpResponse = await this.sendGuardedRequest({
      method: "GET",
      url,
      headers: {
        Authorization: this.apiToken,
        Accept: "application/json",
      },
    });

    if (response.statusCode < 200 || response.statusCode >= 300) {
      const sanitizedBody: string = this.sanitizeText(
        (response.bodyText || "").slice(0, 500),
      );
      throw new BadDataException(
        `Unleash answered HTTP ${response.statusCode}${
          sanitizedBody ? ` (${sanitizedBody})` : ""
        } when OneUptime read the feature's state. Check the Unleash API token, and the feature's project, environment and name.`,
      );
    }

    const body: Record<string, unknown> =
      response.bodyJson && typeof response.bodyJson === "object"
        ? (response.bodyJson as Record<string, unknown>)
        : {};

    let enabled: boolean | undefined = undefined;
    const environments: unknown = body["environments"];

    if (Array.isArray(environments)) {
      for (const entry of environments) {
        if (
          entry &&
          typeof entry === "object" &&
          (entry as Record<string, unknown>)["name"] === identifiers.environment
        ) {
          const rawEnabled: unknown = (entry as Record<string, unknown>)[
            "enabled"
          ];
          if (typeof rawEnabled === "boolean") {
            enabled = rawEnabled;
          }
          break;
        }
      }
    }

    if (enabled === undefined && typeof body["enabled"] === "boolean") {
      enabled = body["enabled"];
    }

    if (enabled === undefined) {
      throw new BadDataException(
        `Unleash response for feature "${identifiers.flagKey}" did not include boolean state for environment "${identifiers.environment}".`,
      );
    }

    return {
      provider: this.provider,
      flagKey: identifiers.flagKey,
      environment: identifiers.environment,
      projectKey: identifiers.projectKey,
      enabled,
      capturedAt: OneUptimeDate.getCurrentDate().toISOString(),
      ...(this.sanitizeSummary({
        name: body["name"],
        project: body["project"],
        type: body["type"],
        enabled,
      })
        ? {
            rawSummary: this.sanitizeSummary({
              name: body["name"],
              project: body["project"],
              type: body["type"],
              enabled,
            }),
          }
        : {}),
    };
  }

  protected async resolvePriorStateForAction(data: {
    request: ProgressiveDeliveryActionRequest;
    identifiers: {
      flagKey: string;
      environment: string;
      projectKey?: string | undefined;
    };
    desiredEnabledHint: boolean | undefined;
    executedAt: string;
  }): Promise<FeatureFlagStateSnapshot> {
    return await this.readFlagState({
      flagKey: data.identifiers.flagKey,
      environment: data.identifiers.environment,
      projectKey: data.identifiers.projectKey,
    });
  }

  protected buildMutationPlan(data: {
    request: ProgressiveDeliveryActionRequest;
    identifiers: {
      flagKey: string;
      environment: string;
      projectKey?: string | undefined;
    };
    desiredEnabled: boolean;
    desiredVariant?: string | undefined;
    priorState: FeatureFlagStateSnapshot;
    executedAt: string;
  }): ResolvedFlagMutationPlan {
    const projectId: string =
      data.identifiers.projectKey || this.defaultProjectId;
    const mutationUrl: string = this.buildToggleUrl(
      projectId,
      data.identifiers.flagKey,
      data.identifiers.environment,
      data.desiredEnabled,
    );
    const reverseUrl: string = this.buildToggleUrl(
      projectId,
      data.identifiers.flagKey,
      data.identifiers.environment,
      data.priorState.enabled,
    );

    return {
      flagKey: data.identifiers.flagKey,
      environment: data.identifiers.environment,
      projectKey: projectId,
      desiredEnabled: data.desiredEnabled,
      priorState: data.priorState,
      undoMetadata: {
        provider: this.provider,
        flagKey: data.identifiers.flagKey,
        environment: data.identifiers.environment,
        projectKey: projectId,
        priorEnabled: data.priorState.enabled,
        capturedAt: data.priorState.capturedAt,
        reverseAction: ProgressiveDeliveryAction.RestoreFlag,
        reverseRequest: {
          method: "POST",
          url: reverseUrl,
        },
      },
      httpRequest: {
        method: "POST",
        url: mutationUrl,
        headers: {
          Authorization: this.apiToken,
          Accept: "application/json",
        },
      },
    };
  }
}

export class OpenFeatureWebhookFlagAdapter extends BaseFeatureFlagControlAdapter {
  public readonly provider: ProgressiveDeliveryProvider =
    ProgressiveDeliveryProvider.OpenFeatureWebhook;

  private readonly webhookUrl: string;
  private readonly readUrl: string | undefined;
  private readonly signingSecret: string;
  private readonly authToken: string | undefined;
  private readonly defaultEnvironment: string | undefined;
  private readonly signatureHeaderName: string;
  private readonly timestampHeaderName: string;

  public constructor(config: OpenFeatureWebhookFlagAdapterConfig) {
    super(config);

    if (!config.webhookUrl || !config.webhookUrl.trim()) {
      throw new BadDataException("OpenFeature webhookUrl is required.");
    }

    if (!config.signingSecret || !config.signingSecret.trim()) {
      throw new BadDataException("OpenFeature signingSecret is required.");
    }

    this.webhookUrl = config.webhookUrl.trim();
    this.readUrl = config.readUrl?.trim() || undefined;
    this.signingSecret = config.signingSecret.trim();
    this.authToken = config.authToken?.trim() || undefined;
    this.defaultEnvironment = config.environment?.trim() || undefined;
    this.signatureHeaderName =
      config.signatureHeaderName?.trim() ||
      DEFAULT_OPENFEATURE_SIGNATURE_HEADER;
    this.timestampHeaderName =
      config.timestampHeaderName?.trim() ||
      DEFAULT_OPENFEATURE_TIMESTAMP_HEADER;
  }

  public static verifyWebhookSignature(data: {
    rawBody: string;
    timestamp: string;
    signature: string;
    signingSecret: string;
  }): boolean {
    return verifyOpenFeatureWebhookSignature(data);
  }

  protected getSecretsForRedaction(): ReadonlyArray<string | undefined> {
    return [this.signingSecret, this.authToken];
  }

  protected getTargetLabel(): string {
    return "OpenFeature webhook";
  }

  protected resolveTargetIdentifiers(target: ProgressiveDeliveryTarget): {
    flagKey: string;
    environment: string;
    projectKey?: string | undefined;
  } {
    const flagKey: string = validateSafeIdentifier(
      target.flagKey ?? target.resourceName,
      "OpenFeature flagKey",
    );
    const environment: string = validateSafeIdentifier(
      target.environment ?? this.defaultEnvironment,
      "OpenFeature environment",
    );
    const projectKey: string | undefined = target.projectKey
      ? validateSafeIdentifier(target.projectKey, "OpenFeature projectKey")
      : undefined;

    return {
      flagKey,
      environment,
      ...(projectKey ? { projectKey } : {}),
    };
  }

  protected getMutationUrlsForEgressCheck(): Array<string> {
    return this.readUrl ? [this.webhookUrl, this.readUrl] : [this.webhookUrl];
  }

  private buildReadUrlWithQuery(
    flagKey: string,
    environment: string,
    projectKey?: string,
  ): string {
    const parsed: URL = assertNoEmbeddedCredentials(
      this.readUrl || this.webhookUrl,
      this.getTargetLabel(),
    );
    parsed.searchParams.set("flagKey", flagKey);
    parsed.searchParams.set("environment", environment);
    if (projectKey) {
      parsed.searchParams.set("projectKey", projectKey);
    }
    return parsed.toString();
  }

  public async readFlagState(
    target: ProgressiveDeliveryTarget,
  ): Promise<FeatureFlagStateSnapshot> {
    const identifiers: {
      flagKey: string;
      environment: string;
      projectKey?: string | undefined;
    } = this.resolveTargetIdentifiers(target);

    const url: string = this.buildReadUrlWithQuery(
      identifiers.flagKey,
      identifiers.environment,
      identifiers.projectKey,
    );
    const timestamp: string = OneUptimeDate.getCurrentDate().toISOString();
    const signature: string = computeOpenFeatureWebhookSignature({
      rawBody: "",
      timestamp,
      signingSecret: this.signingSecret,
    });

    const headers: Dictionary<string> = {
      Accept: "application/json",
      [this.timestampHeaderName]: timestamp,
      [this.signatureHeaderName]: signature,
    };

    if (this.authToken) {
      headers["Authorization"] = `Bearer ${this.authToken}`;
    }

    const response: DataSourceHttpResponse = await this.sendGuardedRequest({
      method: "GET",
      url,
      headers,
    });

    if (response.statusCode < 200 || response.statusCode >= 300) {
      const sanitizedBody: string = this.sanitizeText(
        (response.bodyText || "").slice(0, 500),
      );
      throw new BadDataException(
        `The OpenFeature webhook answered HTTP ${response.statusCode}${
          sanitizedBody ? ` (${sanitizedBody})` : ""
        } when OneUptime read the flag's state. Check the webhook's read URL, its signing secret and its token.`,
      );
    }

    const body: Record<string, unknown> =
      response.bodyJson && typeof response.bodyJson === "object"
        ? (response.bodyJson as Record<string, unknown>)
        : {};
    const enabledRaw: unknown = body["enabled"] ?? body["value"] ?? body["on"];

    if (typeof enabledRaw !== "boolean") {
      throw new BadDataException(
        `OpenFeature webhook response for flag "${identifiers.flagKey}" did not include a boolean enabled state.`,
      );
    }

    const variant: string | undefined =
      typeof body["variant"] === "string" && body["variant"].trim()
        ? body["variant"].trim()
        : undefined;

    return {
      provider: this.provider,
      flagKey: identifiers.flagKey,
      environment: identifiers.environment,
      ...(identifiers.projectKey ? { projectKey: identifiers.projectKey } : {}),
      enabled: enabledRaw,
      ...(variant ? { variant } : {}),
      capturedAt: OneUptimeDate.getCurrentDate().toISOString(),
      ...(this.sanitizeSummary(body)
        ? { rawSummary: this.sanitizeSummary(body) }
        : {}),
    };
  }

  protected async resolvePriorStateForAction(data: {
    request: ProgressiveDeliveryActionRequest;
    identifiers: {
      flagKey: string;
      environment: string;
      projectKey?: string | undefined;
    };
    desiredEnabledHint: boolean | undefined;
    executedAt: string;
  }): Promise<FeatureFlagStateSnapshot> {
    if (this.readUrl) {
      return await this.readFlagState({
        flagKey: data.identifiers.flagKey,
        environment: data.identifiers.environment,
        projectKey: data.identifiers.projectKey,
      });
    }

    const explicitPriorEnabled: unknown =
      data.request.metadata?.["priorEnabled"];
    const explicitPriorVariant: unknown =
      data.request.metadata?.["priorVariant"];

    if (typeof explicitPriorEnabled === "boolean") {
      return {
        provider: this.provider,
        flagKey: data.identifiers.flagKey,
        environment: data.identifiers.environment,
        ...(data.identifiers.projectKey
          ? { projectKey: data.identifiers.projectKey }
          : {}),
        enabled: explicitPriorEnabled,
        ...(typeof explicitPriorVariant === "string" &&
        explicitPriorVariant.trim()
          ? { variant: explicitPriorVariant.trim() }
          : {}),
        capturedAt: data.executedAt,
      };
    }

    if (data.desiredEnabledHint === undefined) {
      return await this.readFlagState({
        flagKey: data.identifiers.flagKey,
        environment: data.identifiers.environment,
        projectKey: data.identifiers.projectKey,
      });
    }

    return {
      provider: this.provider,
      flagKey: data.identifiers.flagKey,
      environment: data.identifiers.environment,
      ...(data.identifiers.projectKey
        ? { projectKey: data.identifiers.projectKey }
        : {}),
      enabled: !data.desiredEnabledHint,
      capturedAt: data.executedAt,
    };
  }

  protected buildMutationPlan(data: {
    request: ProgressiveDeliveryActionRequest;
    identifiers: {
      flagKey: string;
      environment: string;
      projectKey?: string | undefined;
    };
    desiredEnabled: boolean;
    desiredVariant?: string | undefined;
    priorState: FeatureFlagStateSnapshot;
    executedAt: string;
  }): ResolvedFlagMutationPlan {
    const payload: JSONObject = {
      schema: OPENFEATURE_CONTROL_WEBHOOK_SCHEMA,
      action: data.request.action,
      projectId: data.request.projectId.trim(),
      flagKey: data.identifiers.flagKey,
      environment: data.identifiers.environment,
      ...(data.identifiers.projectKey
        ? { projectKey: data.identifiers.projectKey }
        : {}),
      enabled: data.desiredEnabled,
      ...(data.desiredVariant ? { variant: data.desiredVariant } : {}),
      ...(data.request.reason ? { reason: data.request.reason } : {}),
      ...(data.request.correlationId
        ? { correlationId: data.request.correlationId }
        : {}),
      timestamp: data.executedAt,
    };

    const reversePayload: JSONObject = {
      schema: OPENFEATURE_CONTROL_WEBHOOK_SCHEMA,
      action: ProgressiveDeliveryAction.RestoreFlag,
      projectId: data.request.projectId.trim(),
      flagKey: data.identifiers.flagKey,
      environment: data.identifiers.environment,
      ...(data.identifiers.projectKey
        ? { projectKey: data.identifiers.projectKey }
        : {}),
      enabled: data.priorState.enabled,
      ...(data.priorState.variant ? { variant: data.priorState.variant } : {}),
    };

    const rawBody: string = JSON.stringify(payload);
    const signature: string = computeOpenFeatureWebhookSignature({
      rawBody,
      timestamp: data.executedAt,
      signingSecret: this.signingSecret,
    });

    const headers: Dictionary<string> = {
      "Content-Type": "application/json",
      Accept: "application/json",
      [this.timestampHeaderName]: data.executedAt,
      [this.signatureHeaderName]: signature,
    };

    if (this.authToken) {
      headers["Authorization"] = `Bearer ${this.authToken}`;
    }

    return {
      flagKey: data.identifiers.flagKey,
      environment: data.identifiers.environment,
      projectKey: data.identifiers.projectKey,
      desiredEnabled: data.desiredEnabled,
      desiredVariant: data.desiredVariant,
      priorState: data.priorState,
      undoMetadata: {
        provider: this.provider,
        flagKey: data.identifiers.flagKey,
        environment: data.identifiers.environment,
        ...(data.identifiers.projectKey
          ? { projectKey: data.identifiers.projectKey }
          : {}),
        priorEnabled: data.priorState.enabled,
        ...(data.priorState.variant
          ? { priorVariant: data.priorState.variant }
          : {}),
        capturedAt: data.priorState.capturedAt,
        reverseAction: ProgressiveDeliveryAction.RestoreFlag,
        reverseRequest: {
          method: "POST",
          url: this.webhookUrl,
          contentType: "application/json",
          body: reversePayload,
        },
      },
      httpRequest: {
        method: "POST",
        url: this.webhookUrl,
        headers,
        body: rawBody,
      },
    };
  }
}

export default class FeatureFlagControlAdapterFactory {
  public static create(
    config: FeatureFlagAdapterFactoryConfig,
  ): FeatureFlagControlAdapterInterface {
    switch (config.provider) {
      case ProgressiveDeliveryProvider.LaunchDarkly:
        return new LaunchDarklyFlagAdapter(config);
      case ProgressiveDeliveryProvider.Unleash:
        return new UnleashFlagAdapter(config);
      case ProgressiveDeliveryProvider.OpenFeatureWebhook:
        return new OpenFeatureWebhookFlagAdapter(config);
    }
  }
}
