import OneUptimeDate from "../../../../Types/Date";
import BadDataException from "../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../Types/JSON";
import { KubectlCommandTier } from "../../../../Types/Kubernetes/KubernetesClusterAiAccess";
import ObjectID from "../../../../Types/ObjectID";
import {
  DEFAULT_CONTROL_PLANE_NAMESPACES,
  PolicyActionCategory,
  PolicyExecutionPlane,
  PolicyGatewayEvaluationResult,
  PolicyRiskTier,
} from "../../../../Types/Policy/PolicyGateway";
import {
  ArgoRolloutsWebMetricResponse,
  CanaryGateInsufficientDataPolicy,
  CanaryGateMarginalPolicy,
  CanaryGateResponse,
  FlaggerWebhookResponse,
  KubectlCommandSpec,
  ProgressiveDeliveryAction,
  ProgressiveDeliveryActionRequest,
  ProgressiveDeliveryActionResult,
  ProgressiveDeliveryAdapter,
  ProgressiveDeliveryExecutionOptions,
  ProgressiveDeliveryProvider,
  formatCanaryGateResponse,
} from "../../../../Types/Release/ProgressiveDelivery";
import KubectlPolicy, {
  KubectlPolicyResult,
} from "../../../../Utils/AiRemediation/KubectlPolicy";
import { redactLogString } from "../../LogRedaction";
import PolicyGatewayService from "../../Policy/PolicyGatewayService";
import CanaryEvaluationService, {
  CanaryEvaluationReport,
  CanaryEvaluationRequest,
  CanaryTelemetryReader,
} from "../CanaryEvaluationService";

/*
 * ARGO ROLLOUTS & FLAGGER PROGRESSIVE DELIVERY ADAPTER (#13216).
 *
 * Bidirectional control plane for progressive delivery:
 *   1. Outbound control (Argo Rollouts): builds strictly validated `kubectl
 *      patch rollouts.argoproj.io/<name>` commands for promote, promote --full,
 *      pause, and abort. Every command passes:
 *        - strict RFC-1123 Kubernetes DNS label validation (rejecting shell
 *          metacharacters, whitespace, path traversal, and flag injection);
 *        - KubectlPolicy argv & JSON patch body inspection;
 *        - PolicyGatewayService enforcement (plane: ProgressiveDelivery),
 *          denying control-plane namespaces (kube-system, kube-public,
 *          kube-node-lease) and enforcing protected-namespace approvals,
 *          change freezes, active incident freezes, and SLO error-budget hooks.
 *   2. Inbound / Pull canary gate evaluation: runs CanaryEvaluationService and
 *      formats verdicts into Argo Rollouts Web MetricProvider JSON and Flagger
 *      webhook HTTP status contracts.
 */

export const ARGO_ROLLOUTS_RESOURCE_KIND: string = "rollouts.argoproj.io";
export const KUBERNETES_RFC1123_LABEL_REGEX: RegExp =
  /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;

export type ArgoRolloutsCommandExecutor = (
  command: KubectlCommandSpec,
  request: ProgressiveDeliveryActionRequest,
) => Promise<void>;

export interface ArgoRolloutsAdapterConfig {
  commandExecutor?: ArgoRolloutsCommandExecutor | undefined;
}

export interface ArgoRolloutsPatchCommandInput {
  rolloutName: string;
  namespace: string;
  action:
    | ProgressiveDeliveryAction.Promote
    | ProgressiveDeliveryAction.Pause
    | ProgressiveDeliveryAction.Abort;
  promoteFull?: boolean | undefined;
}

export interface CanaryGateEvaluateInput {
  evaluationRequest: CanaryEvaluationRequest;
  insufficientDataPolicy?: CanaryGateInsufficientDataPolicy | undefined;
  marginalPolicy?: CanaryGateMarginalPolicy | undefined;
  failHttpStatusCode?: number | undefined;
  holdHttpStatusCode?: number | undefined;
  rolloutName?: string | undefined;
  namespace?: string | undefined;
  phase?: string | undefined;
  evaluatedAt?: Date | undefined;
}

export interface CanaryGateEvaluateOptions {
  telemetryReader?: CanaryTelemetryReader | undefined;
}

function isControlPlaneNamespace(namespace: string): boolean {
  const lowered: string = namespace.toLowerCase();
  return DEFAULT_CONTROL_PLANE_NAMESPACES.includes(lowered);
}

function resolveArgoPolicyActionName(
  action: ProgressiveDeliveryAction,
  promoteFull: boolean,
): string {
  switch (action) {
    case ProgressiveDeliveryAction.Promote:
      return promoteFull
        ? "argo_rollouts_promote_full"
        : "argo_rollouts_promote";
    case ProgressiveDeliveryAction.Pause:
      return "argo_rollouts_pause";
    case ProgressiveDeliveryAction.Abort:
      return "argo_rollouts_abort";
    default:
      return `argo_rollouts_${String(action).toLowerCase()}`;
  }
}

function resolveArgoRiskTier(data: {
  action: ProgressiveDeliveryAction;
  promoteFull: boolean;
  namespace: string;
}): PolicyRiskTier {
  if (isControlPlaneNamespace(data.namespace)) {
    return PolicyRiskTier.Denied;
  }

  if (data.action === ProgressiveDeliveryAction.Promote) {
    return data.promoteFull
      ? PolicyRiskTier.HighRiskWrite
      : PolicyRiskTier.StandardWrite;
  }

  return PolicyRiskTier.LowRiskWrite;
}

export default class ArgoRolloutsAdapter implements ProgressiveDeliveryAdapter {
  public readonly provider: ProgressiveDeliveryProvider =
    ProgressiveDeliveryProvider.ArgoRollouts;

  private readonly commandExecutor: ArgoRolloutsCommandExecutor | undefined;

  public constructor(config: ArgoRolloutsAdapterConfig = {}) {
    this.commandExecutor = config.commandExecutor;
  }

  /**
   * Validates that a Kubernetes resource name or namespace is a strict
   * RFC-1123 DNS label (lowercase alphanumeric and hyphens, 1-63 chars).
   * Rejects shell metacharacters, path traversal, whitespace, control bytes,
   * and CLI flag prefixes (`-`).
   */
  public static validateKubernetesName(
    rawValue: unknown,
    label: string,
  ): string {
    if (typeof rawValue !== "string" || rawValue.length === 0) {
      throw new BadDataException(`${label} is required.`);
    }

    if (rawValue.includes("\0") || rawValue.includes("..")) {
      throw new BadDataException(
        `Invalid ${label}: contains disallowed path traversal or null byte.`,
      );
    }

    if (!KUBERNETES_RFC1123_LABEL_REGEX.test(rawValue)) {
      throw new BadDataException(
        `Invalid ${label} "${rawValue.slice(0, 80)}": must be a valid RFC-1123 DNS label (lowercase alphanumeric and '-', 1-63 characters, starting and ending with an alphanumeric character).`,
      );
    }

    return rawValue;
  }

  /**
   * Builds a strictly validated Argo Rollouts CRD `kubectl patch` command plan
   * and verifies it against `KubectlPolicy.evaluateArgs`.
   */
  public static buildRolloutPatchCommand(
    input: ArgoRolloutsPatchCommandInput,
  ): KubectlCommandSpec {
    const rolloutName: string = ArgoRolloutsAdapter.validateKubernetesName(
      input.rolloutName,
      "rolloutName",
    );
    const namespace: string = ArgoRolloutsAdapter.validateKubernetesName(
      input.namespace,
      "namespace",
    );

    let patchBody: JSONObject;

    switch (input.action) {
      case ProgressiveDeliveryAction.Promote:
        patchBody = input.promoteFull
          ? {
              spec: { paused: false },
              status: {
                pauseConditions: null,
                controllerPause: false,
                promoteFull: true,
              },
            }
          : {
              spec: { paused: false },
              status: {
                pauseConditions: null,
                controllerPause: false,
              },
            };
        break;
      case ProgressiveDeliveryAction.Pause:
        patchBody = {
          spec: { paused: true },
        };
        break;
      case ProgressiveDeliveryAction.Abort:
        patchBody = {
          status: {
            abort: true,
            pauseConditions: null,
          },
        };
        break;
      default:
        throw new BadDataException(
          `Unsupported Argo Rollouts action "${String(input.action)}". Expected Promote, Pause, or Abort.`,
        );
    }

    const patchJson: string = JSON.stringify(patchBody);
    const args: Array<string> = [
      "patch",
      `${ARGO_ROLLOUTS_RESOURCE_KIND}/${rolloutName}`,
      "-n",
      namespace,
      "--type=merge",
      "-p",
      patchJson,
    ];

    const kubectlVerdict: KubectlPolicyResult =
      KubectlPolicy.evaluateArgs(args);

    if (kubectlVerdict.tier === KubectlCommandTier.Denied) {
      throw new BadDataException(
        `OneUptime's kubectl command policy refused the command built to change the Argo Rollouts rollout "${rolloutName}" (${kubectlVerdict.reason}), so nothing was changed. Check the rollout's name and namespace.`,
      );
    }

    return {
      binary: "kubectl",
      args: kubectlVerdict.args,
      displayCommand: kubectlVerdict.displayCommand,
      resourceKind: ARGO_ROLLOUTS_RESOURCE_KIND,
      resourceName: rolloutName,
      namespace,
      patchType: "merge",
      patchBody,
      kubectlPolicyTier: kubectlVerdict.tier,
      kubectlPolicyReason: kubectlVerdict.reason,
      requiresHuman: Boolean(
        kubectlVerdict.requiresHuman || kubectlVerdict.protectedNamespace,
      ),
      ...(kubectlVerdict.protectedNamespace
        ? { protectedNamespace: kubectlVerdict.protectedNamespace }
        : {}),
    };
  }

  public async executeAction(
    request: ProgressiveDeliveryActionRequest,
    options: ProgressiveDeliveryExecutionOptions = {},
  ): Promise<ProgressiveDeliveryActionResult> {
    const executedAt: string =
      request.evaluatedAt && Number.isFinite(Date.parse(request.evaluatedAt))
        ? new Date(Date.parse(request.evaluatedAt)).toISOString()
        : OneUptimeDate.getCurrentDate().toISOString();

    if (request.provider !== ProgressiveDeliveryProvider.ArgoRollouts) {
      throw new BadDataException(
        `ArgoRolloutsAdapter cannot execute actions for provider "${String(request.provider)}".`,
      );
    }

    if (!request.projectId || !request.projectId.trim()) {
      throw new BadDataException(
        "The rollout action names no project. Send the ID of the project the rollout belongs to.",
      );
    }

    if (
      request.action !== ProgressiveDeliveryAction.Promote &&
      request.action !== ProgressiveDeliveryAction.Pause &&
      request.action !== ProgressiveDeliveryAction.Abort
    ) {
      throw new BadDataException(
        `ArgoRolloutsAdapter only supports Promote, Pause, and Abort actions (received "${String(request.action)}").`,
      );
    }

    const promoteFull: boolean =
      request.action === ProgressiveDeliveryAction.Promote &&
      request.promoteFull === true;

    const commandPlan: KubectlCommandSpec =
      ArgoRolloutsAdapter.buildRolloutPatchCommand({
        rolloutName: request.target?.resourceName ?? "",
        namespace: request.target?.namespace ?? "",
        action: request.action,
        promoteFull,
      });

    const isMitigation: boolean =
      request.action === ProgressiveDeliveryAction.Abort ||
      request.action === ProgressiveDeliveryAction.Pause;

    const riskTier: PolicyRiskTier = resolveArgoRiskTier({
      action: request.action,
      promoteFull,
      namespace: commandPlan.namespace,
    });

    const policyResult: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate(
        {
          projectId: request.projectId.trim(),
          plane: PolicyExecutionPlane.ProgressiveDelivery,
          action: resolveArgoPolicyActionName(request.action, promoteFull),
          riskTier,
          category: isMitigation
            ? PolicyActionCategory.ReliabilityFix
            : PolicyActionCategory.Deployment,
          isReliabilityFix: request.isReliabilityFix ?? isMitigation,
          isAutomated: !request.actorUserId,
          ...(request.actorUserId ? { actorUserId: request.actorUserId } : {}),
          ...(request.approvedByUserIds
            ? { approvedByUserIds: request.approvedByUserIds }
            : {}),
          target: {
            namespace: commandPlan.namespace,
            ...(request.target?.environment
              ? { environment: request.target.environment }
              : {}),
            resourceType: ARGO_ROLLOUTS_RESOURCE_KIND,
            resourceId: commandPlan.resourceName,
            resourceName: commandPlan.resourceName,
            ...(request.target?.serviceId
              ? { serviceId: request.target.serviceId }
              : {}),
          },
          evaluatedAt: executedAt,
          ...(request.correlationId
            ? { correlationId: request.correlationId }
            : {}),
          metadata: {
            ...(request.metadata || {}),
            provider: this.provider,
            kubectlPolicyTier: commandPlan.kubectlPolicyTier,
            displayCommand: commandPlan.displayCommand,
            dryRun: request.dryRun === true,
            promoteFull,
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
        summary: policyResult.decision.summary,
        policyDecision: policyResult.decision,
        policyAuditRecordId: policyResult.auditRecord.recordId,
        commandPlan,
        executedAt,
      };
    }

    if (request.dryRun === true) {
      return {
        success: true,
        executed: false,
        dryRun: true,
        provider: this.provider,
        action: request.action,
        status: "dry_run",
        summary: `Dry run validated Argo Rollouts ${request.action}${promoteFull ? " (--full)" : ""} for ${commandPlan.resourceName} in namespace ${commandPlan.namespace}.`,
        policyDecision: policyResult.decision,
        policyAuditRecordId: policyResult.auditRecord.recordId,
        commandPlan,
        executedAt,
      };
    }

    if (!this.commandExecutor) {
      return {
        success: false,
        executed: false,
        dryRun: false,
        provider: this.provider,
        action: request.action,
        status: "failed",
        summary: `Argo Rollouts ${request.action} could not execute because no Kubernetes command executor is configured.`,
        policyDecision: policyResult.decision,
        policyAuditRecordId: policyResult.auditRecord.recordId,
        commandPlan,
        executedAt,
        error:
          "No Kubernetes command executor is configured for ArgoRolloutsAdapter.",
      };
    }

    try {
      await this.commandExecutor(commandPlan, request);
    } catch (error) {
      const sanitizedError: string = redactLogString(
        error instanceof Error ? error.message : String(error),
      );

      return {
        success: false,
        executed: false,
        dryRun: false,
        provider: this.provider,
        action: request.action,
        status: "failed",
        summary: `Failed to execute Argo Rollouts ${request.action} for ${commandPlan.resourceName}: ${sanitizedError}`,
        policyDecision: policyResult.decision,
        policyAuditRecordId: policyResult.auditRecord.recordId,
        commandPlan,
        executedAt,
        error: sanitizedError,
      };
    }

    return {
      success: true,
      executed: true,
      dryRun: false,
      provider: this.provider,
      action: request.action,
      status: "executed",
      summary: `Executed Argo Rollouts ${request.action}${promoteFull ? " (--full)" : ""} for ${commandPlan.resourceName} in namespace ${commandPlan.namespace}.`,
      policyDecision: policyResult.decision,
      policyAuditRecordId: policyResult.auditRecord.recordId,
      commandPlan,
      executedAt,
    };
  }

  /**
   * Evaluates live baseline vs canary cohort telemetry via CanaryEvaluationService
   * and returns the unified CanaryGateResponse (including both Argo Rollouts Web
   * MetricProvider and Flagger webhook response contracts).
   */
  public static async evaluateCanaryGate(
    input: CanaryGateEvaluateInput,
    options: CanaryGateEvaluateOptions = {},
  ): Promise<{
    report: CanaryEvaluationReport;
    gate: CanaryGateResponse;
  }> {
    const report: CanaryEvaluationReport =
      await CanaryEvaluationService.evaluate(
        input.evaluationRequest,
        options.telemetryReader,
      );

    const gate: CanaryGateResponse = formatCanaryGateResponse({
      report,
      evaluatedAt: input.evaluatedAt ?? OneUptimeDate.getCurrentDate(),
      insufficientDataPolicy: input.insufficientDataPolicy,
      marginalPolicy: input.marginalPolicy,
      failHttpStatusCode: input.failHttpStatusCode,
      holdHttpStatusCode: input.holdHttpStatusCode,
      rolloutName: input.rolloutName,
      namespace: input.namespace,
      phase: input.phase,
    });

    return { report, gate };
  }

  public static async evaluateArgoRolloutsWebMetric(
    input: CanaryGateEvaluateInput,
    options: CanaryGateEvaluateOptions = {},
  ): Promise<{
    report: CanaryEvaluationReport;
    gate: CanaryGateResponse;
    webMetric: ArgoRolloutsWebMetricResponse;
  }> {
    const { report, gate } = await ArgoRolloutsAdapter.evaluateCanaryGate(
      input,
      options,
    );

    return {
      report,
      gate,
      webMetric: gate.argoRollouts,
    };
  }

  public static async evaluateFlaggerWebhookGate(
    input: CanaryGateEvaluateInput,
    options: CanaryGateEvaluateOptions = {},
  ): Promise<{
    report: CanaryEvaluationReport;
    gate: CanaryGateResponse;
    flagger: FlaggerWebhookResponse;
  }> {
    const { report, gate } = await ArgoRolloutsAdapter.evaluateCanaryGate(
      input,
      options,
    );

    return {
      report,
      gate,
      flagger: gate.flagger,
    };
  }

  /**
   * Helper for constructing a CanaryEvaluationRequest from string IDs and dates.
   */
  public static buildEvaluationRequest(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    baselineVersion: string;
    canaryVersion: string;
    startTime: Date;
    endTime: Date;
    versionAttributeKey?: string | undefined;
    bucketSizeInSeconds?: number | undefined;
    includeDefaultSaturationMetrics?: boolean | undefined;
    analyzerConfig?: CanaryEvaluationRequest["analyzerConfig"];
  }): CanaryEvaluationRequest {
    return {
      projectId: data.projectId,
      serviceId: data.serviceId,
      baselineVersion: data.baselineVersion,
      canaryVersion: data.canaryVersion,
      startTime: data.startTime,
      endTime: data.endTime,
      ...(data.versionAttributeKey
        ? { versionAttributeKey: data.versionAttributeKey }
        : {}),
      ...(data.bucketSizeInSeconds !== undefined
        ? { bucketSizeInSeconds: data.bucketSizeInSeconds }
        : {}),
      ...(data.includeDefaultSaturationMetrics !== undefined
        ? {
            includeDefaultSaturationMetrics:
              data.includeDefaultSaturationMetrics,
          }
        : {}),
      ...(data.analyzerConfig ? { analyzerConfig: data.analyzerConfig } : {}),
    };
  }
}
