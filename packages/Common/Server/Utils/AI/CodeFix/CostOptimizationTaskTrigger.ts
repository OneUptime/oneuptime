import AIRun from "../../../../Models/DatabaseModels/AIRun";
import {
  CostOptimizationFixTaskContext,
  CostOptimizationResourceSizing,
  CostOptimizationTargetKind,
  getCostOptimizationFixTaskContext,
} from "../../../../Types/AI/CodeFixTaskContext";
import CodeFixTaskType from "../../../../Types/AI/CodeFixTaskType";
import {
  AiRemediationCommandGitOps,
  AiRemediationRevertWatch,
} from "../../../../Types/AutoRemediation/AiRemediationGitOps";
import OneUptimeDate from "../../../../Types/Date";
import Dictionary from "../../../../Types/Dictionary";
import BadDataException from "../../../../Types/Exception/BadDataException";
import {
  CPU_HEADROOM_RATIO,
  MEMORY_HEADROOM_RATIO,
  MIN_RECOMMENDED_CPU_CORES,
  MIN_RECOMMENDED_MEMORY_BYTES,
  RightSizingRecommendation,
  RightSizingVerdict,
  formatCpuCores,
  formatMemoryBytes,
} from "../../../../Types/Kubernetes/KubernetesRightSizing";
import ObjectID from "../../../../Types/ObjectID";
import {
  DeclaredCode,
  DeclaredCodeKind,
  DeclaredCodeOwnerReason,
  readDeclaredCode,
} from "../../../../Utils/AiRemediation/DeclaredCodeChange";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import DeclaredCodeOwner, {
  DeclaredCodeOwnerCandidate,
  GitOpsOwnerResolution,
} from "../Remediation/DeclaredCodeOwner";
import SubjectCodeFixRun from "../SRE/SubjectCodeFixRun";

/*
 * FINOPS-TO-CODE CLOSED LOOP TRIGGER (Issue #13211).
 *
 * Locates the owning IaC / Kubernetes GitOps repository and manifest paths via
 * DeclaredCodeOwner, computes hard observed-peak + safety-headroom sizing
 * floors so right-sizing PRs never cut below safe capacity, and queues a
 * CodeFixTaskType.FixCostOptimization AIRun pinned to the confirmed repository.
 */

const CPU_ROUNDING_STEP_CORES: number = 0.01; // 10m
const MEMORY_ROUNDING_STEP_BYTES: number = 16 * 1024 * 1024; // 16Mi

export interface SafetyHeadroomFloorInput {
  currentCpuCores?: number | undefined;
  recommendedCpuCores?: number | undefined;
  observedCpuP95Cores?: number | undefined;
  currentMemoryBytes?: number | undefined;
  recommendedMemoryBytes?: number | undefined;
  observedMemoryPeakBytes?: number | undefined;
  cpuHeadroomRatio?: number | undefined;
  memoryHeadroomRatio?: number | undefined;
}

export interface SafetyHeadroomFloorResult {
  recommendedCpuCores?: number | undefined;
  safetyFloorCpuCores?: number | undefined;
  recommendedMemoryBytes?: number | undefined;
  safetyFloorMemoryBytes?: number | undefined;
  headroomPercent: number;
  cpuClampedToFloor: boolean;
  memoryClampedToFloor: boolean;
  hasActionableCpuReduction: boolean;
  hasActionableMemoryReduction: boolean;
}

export type CostOptimizationOwnerResolution =
  | {
      matched: true;
      candidate: DeclaredCodeOwnerCandidate;
      declaredCode?: DeclaredCode | undefined;
    }
  | {
      matched: false;
      reason:
        | "no-repositories"
        | "no-matching-repository"
        | "ambiguous-repository"
        | "repository-not-accessible";
    };

export type CostOptimizationTriggerResult =
  | {
      queued: true;
      aiRun: AIRun;
      codeRepositoryId: ObjectID;
      matchedPaths: Array<string>;
      ownerReason: DeclaredCodeOwnerReason;
      taskContext: CostOptimizationFixTaskContext;
    }
  | {
      queued: false;
      reason:
        | "no-repositories"
        | "no-matching-repository"
        | "ambiguous-repository"
        | "repository-not-accessible"
        | "no-actionable-reduction";
    };

function roundUpTo(value: number, step: number): number {
  return Math.ceil(value / step) * step;
}

function clampHeadroomRatio(
  value: number | undefined,
  fallback: number,
): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
    return fallback;
  }

  return Math.min(2, value);
}

/*
 * Computes safe lower bounds for CPU and memory requests from observed peak
 * demand plus safety headroom, clamping recommended requests upward so a
 * FinOps PR never cuts below observed peak + safety margin. Pure.
 */
export function computeSafetyHeadroomFloors(
  input: SafetyHeadroomFloorInput,
): SafetyHeadroomFloorResult {
  const cpuRatio: number = clampHeadroomRatio(
    input.cpuHeadroomRatio,
    CPU_HEADROOM_RATIO,
  );
  const memoryRatio: number = clampHeadroomRatio(
    input.memoryHeadroomRatio,
    MEMORY_HEADROOM_RATIO,
  );
  const headroomPercent: number = Math.round(
    Math.max(cpuRatio, memoryRatio) * 100,
  );

  let safetyFloorCpuCores: number | undefined = undefined;
  let recommendedCpuCores: number | undefined =
    typeof input.recommendedCpuCores === "number" &&
    Number.isFinite(input.recommendedCpuCores) &&
    input.recommendedCpuCores > 0
      ? input.recommendedCpuCores
      : undefined;
  let cpuClampedToFloor: boolean = false;

  if (
    typeof input.observedCpuP95Cores === "number" &&
    Number.isFinite(input.observedCpuP95Cores) &&
    input.observedCpuP95Cores >= 0
  ) {
    safetyFloorCpuCores = Math.max(
      MIN_RECOMMENDED_CPU_CORES,
      roundUpTo(
        input.observedCpuP95Cores * (1 + cpuRatio),
        CPU_ROUNDING_STEP_CORES,
      ),
    );
  }

  if (recommendedCpuCores !== undefined) {
    const floor: number = Math.max(
      MIN_RECOMMENDED_CPU_CORES,
      safetyFloorCpuCores ?? MIN_RECOMMENDED_CPU_CORES,
    );

    if (recommendedCpuCores < floor) {
      recommendedCpuCores = floor;
      cpuClampedToFloor = true;
    }
  }

  let safetyFloorMemoryBytes: number | undefined = undefined;
  let recommendedMemoryBytes: number | undefined =
    typeof input.recommendedMemoryBytes === "number" &&
    Number.isFinite(input.recommendedMemoryBytes) &&
    input.recommendedMemoryBytes > 0
      ? input.recommendedMemoryBytes
      : undefined;
  let memoryClampedToFloor: boolean = false;

  if (
    typeof input.observedMemoryPeakBytes === "number" &&
    Number.isFinite(input.observedMemoryPeakBytes) &&
    input.observedMemoryPeakBytes > 0
  ) {
    safetyFloorMemoryBytes = Math.max(
      MIN_RECOMMENDED_MEMORY_BYTES,
      roundUpTo(
        input.observedMemoryPeakBytes * (1 + memoryRatio),
        MEMORY_ROUNDING_STEP_BYTES,
      ),
    );
  }

  if (recommendedMemoryBytes !== undefined) {
    const floor: number = Math.max(
      MIN_RECOMMENDED_MEMORY_BYTES,
      safetyFloorMemoryBytes ?? MIN_RECOMMENDED_MEMORY_BYTES,
    );

    if (recommendedMemoryBytes < floor) {
      recommendedMemoryBytes = floor;
      memoryClampedToFloor = true;
    }
  }

  const hasActionableCpuReduction: boolean =
    recommendedCpuCores !== undefined &&
    typeof input.currentCpuCores === "number" &&
    Number.isFinite(input.currentCpuCores) &&
    input.currentCpuCores > 0 &&
    recommendedCpuCores < input.currentCpuCores;

  const hasActionableMemoryReduction: boolean =
    recommendedMemoryBytes !== undefined &&
    typeof input.currentMemoryBytes === "number" &&
    Number.isFinite(input.currentMemoryBytes) &&
    input.currentMemoryBytes > 0 &&
    recommendedMemoryBytes < input.currentMemoryBytes;

  return {
    recommendedCpuCores,
    safetyFloorCpuCores,
    recommendedMemoryBytes,
    safetyFloorMemoryBytes,
    headroomPercent,
    cpuClampedToFloor,
    memoryClampedToFloor,
    hasActionableCpuReduction,
    hasActionableMemoryReduction,
  };
}

/*
 * Fail-closed repository owner selector for Cloud IaC resources. Mirrors
 * DeclaredCodeOwner.selectAutomaticGitOpsOwner so automatic triggers never
 * open PRs against unrelated or ambiguous repositories. Pure.
 */
export function selectCloudIaCOwner(data: {
  candidates: Array<DeclaredCodeOwnerCandidate>;
  allowSingleUnmatchedRepository?: boolean | undefined;
}): CostOptimizationOwnerResolution {
  if (data.candidates.length === 0) {
    return { matched: false, reason: "no-repositories" };
  }

  const acceptedReasons: ReadonlySet<DeclaredCodeOwnerReason> = new Set([
    DeclaredCodeOwnerReason.NamedByTag,
    DeclaredCodeOwnerReason.HasNamedFile,
    DeclaredCodeOwnerReason.HasCodeOfKind,
    ...(data.allowSingleUnmatchedRepository
      ? [DeclaredCodeOwnerReason.OnlyRepository]
      : []),
  ]);

  const evidenced: Array<DeclaredCodeOwnerCandidate> = data.candidates.filter(
    (candidate: DeclaredCodeOwnerCandidate): boolean => {
      return acceptedReasons.has(candidate.reason);
    },
  );

  if (evidenced.length === 0) {
    return { matched: false, reason: "no-matching-repository" };
  }

  const top: DeclaredCodeOwnerCandidate = evidenced[0]!;
  const second: DeclaredCodeOwnerCandidate | undefined = evidenced[1];

  if (second && second.reason === top.reason && second.score === top.score) {
    return { matched: false, reason: "ambiguous-repository" };
  }

  return { matched: true, candidate: top };
}

export interface KubernetesTaskContextInput {
  recommendation: RightSizingRecommendation;
  kubernetesClusterId?: string | undefined;
  clusterName?: string | undefined;
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  baselineMonthlyCostUsd?: number | undefined;
  expectedSavingsPercent?: number | undefined;
  currency?: string | undefined;
  recommendationUrl?: string | undefined;
  codeKind?: string | undefined;
  managedAs?: string | undefined;
  matchedPaths?: Array<string> | undefined;
  ownerReason?: DeclaredCodeOwnerReason | undefined;
  cpuHeadroomRatio?: number | undefined;
  memoryHeadroomRatio?: number | undefined;
}

/*
 * Builds a validated CostOptimizationFixTaskContext from a Kubernetes
 * RightSizingRecommendation and DeclaredCodeOwner evidence. Applies hard
 * observed-peak + headroom floors and returns null if no safe reduction
 * remains after applying floors. Pure.
 */
export function buildKubernetesTaskContext(
  input: KubernetesTaskContextInput,
): CostOptimizationFixTaskContext | null {
  const rec: RightSizingRecommendation = input.recommendation;

  const cpuOverprovisioned: boolean =
    rec.cpu.verdict === RightSizingVerdict.Overprovisioned &&
    rec.cpu.current !== null &&
    rec.cpu.recommended !== null;
  const memoryOverprovisioned: boolean =
    rec.memory.verdict === RightSizingVerdict.Overprovisioned &&
    rec.memory.current !== null &&
    rec.memory.recommended !== null;

  const floors: SafetyHeadroomFloorResult = computeSafetyHeadroomFloors({
    currentCpuCores: rec.cpu.current ?? undefined,
    recommendedCpuCores: cpuOverprovisioned
      ? rec.cpu.recommended ?? undefined
      : undefined,
    observedCpuP95Cores: rec.cpu.observedDemand ?? undefined,
    currentMemoryBytes: rec.memory.current ?? undefined,
    recommendedMemoryBytes: memoryOverprovisioned
      ? rec.memory.recommended ?? undefined
      : undefined,
    observedMemoryPeakBytes: rec.memory.observedDemand ?? undefined,
    cpuHeadroomRatio: input.cpuHeadroomRatio,
    memoryHeadroomRatio: input.memoryHeadroomRatio,
  });

  if (
    !floors.hasActionableCpuReduction &&
    !floors.hasActionableMemoryReduction
  ) {
    return null;
  }

  const workloadLabel: string = [
    rec.namespace ? `${rec.namespace}/` : "",
    rec.controllerKind ? `${rec.controllerKind}/` : "",
    rec.controllerName,
  ]
    .join("")
    .trim();
  const targetLabel: string = rec.containerName
    ? `${workloadLabel} (container ${rec.containerName})`
    : workloadLabel;

  const sizing: CostOptimizationResourceSizing = {
    ...(rec.cpu.current !== null && rec.cpu.current > 0
      ? { currentCpuCores: rec.cpu.current }
      : {}),
    ...(floors.hasActionableCpuReduction &&
    floors.recommendedCpuCores !== undefined
      ? { recommendedCpuCores: floors.recommendedCpuCores }
      : {}),
    ...(rec.cpu.observedDemand !== null && rec.cpu.observedDemand >= 0
      ? { observedCpuP95Cores: rec.cpu.observedDemand }
      : {}),
    ...(floors.safetyFloorCpuCores !== undefined
      ? { safetyFloorCpuCores: floors.safetyFloorCpuCores }
      : {}),
    ...(rec.memory.current !== null && rec.memory.current > 0
      ? { currentMemoryBytes: rec.memory.current }
      : {}),
    ...(floors.hasActionableMemoryReduction &&
    floors.recommendedMemoryBytes !== undefined
      ? { recommendedMemoryBytes: floors.recommendedMemoryBytes }
      : {}),
    ...(rec.memory.observedDemand !== null && rec.memory.observedDemand > 0
      ? { observedMemoryPeakBytes: rec.memory.observedDemand }
      : {}),
    ...(floors.safetyFloorMemoryBytes !== undefined
      ? { safetyFloorMemoryBytes: floors.safetyFloorMemoryBytes }
      : {}),
    headroomPercent: floors.headroomPercent,
  };

  const changeLines: Array<string> = [];

  if (
    floors.hasActionableCpuReduction &&
    sizing.currentCpuCores !== undefined &&
    sizing.recommendedCpuCores !== undefined
  ) {
    changeLines.push(
      `- CPU request: ${formatCpuCores(sizing.currentCpuCores)} -> ${formatCpuCores(sizing.recommendedCpuCores)}` +
        (sizing.observedCpuP95Cores !== undefined
          ? ` (observed P95: ${formatCpuCores(sizing.observedCpuP95Cores)}, safety floor with ${floors.headroomPercent}% headroom: ${formatCpuCores(sizing.safetyFloorCpuCores ?? sizing.recommendedCpuCores)})`
          : ""),
    );
  }

  if (
    floors.hasActionableMemoryReduction &&
    sizing.currentMemoryBytes !== undefined &&
    sizing.recommendedMemoryBytes !== undefined
  ) {
    changeLines.push(
      `- Memory request: ${formatMemoryBytes(sizing.currentMemoryBytes)} -> ${formatMemoryBytes(sizing.recommendedMemoryBytes)}` +
        (sizing.observedMemoryPeakBytes !== undefined
          ? ` (observed peak: ${formatMemoryBytes(sizing.observedMemoryPeakBytes)}, safety floor with ${floors.headroomPercent}% headroom: ${formatMemoryBytes(sizing.safetyFloorMemoryBytes ?? sizing.recommendedMemoryBytes)})`
          : ""),
    );
  }

  const expectedSavingsPercent: number | undefined =
    input.expectedSavingsPercent !== undefined
      ? input.expectedSavingsPercent
      : input.baselineMonthlyCostUsd &&
          input.baselineMonthlyCostUsd > 0 &&
          rec.estimatedMonthlySavings > 0
        ? Math.min(
            100,
            Math.round(
              (rec.estimatedMonthlySavings / input.baselineMonthlyCostUsd) *
                1000,
            ) / 10,
          )
        : undefined;

  const requestLines: Array<string> = [
    `Right-size over-provisioned Kubernetes resource requests for ${targetLabel}${input.clusterName ? ` in cluster "${input.clusterName}"` : ""}.`,
    "",
    "Recommended request adjustments:",
    ...changeLines,
    "",
    `Safety floor rule: NEVER reduce CPU or memory requests below the safety floor (observed peak/P95 + ${floors.headroomPercent}% headroom). Keep memory limits at or above the new memory request and observed peak + headroom so the workload cannot OOMKill. Do not introduce restrictive CPU limits if none exist.`,
  ];

  if (rec.estimatedMonthlySavings > 0) {
    requestLines.push(
      "",
      `Projected monthly savings: ~$${rec.estimatedMonthlySavings.toFixed(2)} ${(input.currency || "USD").toUpperCase()}.`,
    );
  }

  return getCostOptimizationFixTaskContext({
    targetKind: CostOptimizationTargetKind.KubernetesWorkload,
    title: `Right-size ${rec.controllerName}${rec.containerName ? ` (${rec.containerName})` : ""} requests in ${rec.namespace || "Kubernetes"}`,
    request: requestLines.join("\n"),
    resourceName: rec.controllerName,
    resourceType: rec.controllerKind || "Deployment",
    kubernetesClusterId: input.kubernetesClusterId,
    clusterName: input.clusterName,
    namespace: rec.namespace,
    controllerKind: rec.controllerKind,
    controllerName: rec.controllerName,
    containerName: rec.containerName,
    serviceId: input.serviceId,
    serviceName: input.serviceName,
    codeKind: input.codeKind || DeclaredCodeKind.GitOps,
    managedAs: input.managedAs || "Kubernetes / GitOps manifests",
    paths: input.matchedPaths,
    ownerReason: input.ownerReason,
    sizing,
    baselineMonthlyCostUsd: input.baselineMonthlyCostUsd,
    estimatedMonthlySavingsUsd:
      rec.estimatedMonthlySavings > 0
        ? Math.round(rec.estimatedMonthlySavings * 100) / 100
        : undefined,
    expectedSavingsPercent,
    currency: input.currency || "USD",
    recommendationUrl: input.recommendationUrl,
  });
}

export interface CloudResourceTaskContextInput {
  resourceName: string;
  resourceId: string;
  resourceType?: string | undefined;
  provider?: string | undefined;
  region?: string | undefined;
  cloudAccountId?: string | undefined;
  cloudResourceId?: string | undefined;
  cloudCostRecommendationId?: string | undefined;
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  currentInstanceType?: string | undefined;
  recommendedInstanceType: string;
  observedCpuP95Cores?: number | undefined;
  observedMemoryPeakBytes?: number | undefined;
  currentCpuCores?: number | undefined;
  recommendedCpuCores?: number | undefined;
  currentMemoryBytes?: number | undefined;
  recommendedMemoryBytes?: number | undefined;
  headroomPercent?: number | undefined;
  baselineMonthlyCostUsd?: number | undefined;
  estimatedMonthlySavingsUsd?: number | undefined;
  expectedSavingsPercent?: number | undefined;
  currency?: string | undefined;
  recommendationUrl?: string | undefined;
  declaredCode?: DeclaredCode | undefined;
  managedAs?: string | undefined;
  matchedPaths?: Array<string> | undefined;
  ownerReason?: DeclaredCodeOwnerReason | undefined;
  requestOverride?: string | undefined;
}

/*
 * Builds a validated CostOptimizationFixTaskContext for a cloud resource
 * right-sizing recommendation declared in Terraform / CloudFormation / Bicep /
 * Pulumi / Crossplane. Pure.
 */
export function buildCloudResourceTaskContext(
  input: CloudResourceTaskContextInput,
): CostOptimizationFixTaskContext | null {
  const recommendedInstanceType: string = input.recommendedInstanceType.trim();

  if (!input.resourceName.trim() || !recommendedInstanceType) {
    return null;
  }

  const headroomRatio: number =
    typeof input.headroomPercent === "number" &&
    Number.isFinite(input.headroomPercent) &&
    input.headroomPercent >= 0
      ? input.headroomPercent / 100
      : CPU_HEADROOM_RATIO;

  const floors: SafetyHeadroomFloorResult = computeSafetyHeadroomFloors({
    currentCpuCores: input.currentCpuCores,
    recommendedCpuCores: input.recommendedCpuCores,
    observedCpuP95Cores: input.observedCpuP95Cores,
    currentMemoryBytes: input.currentMemoryBytes,
    recommendedMemoryBytes: input.recommendedMemoryBytes,
    observedMemoryPeakBytes: input.observedMemoryPeakBytes,
    cpuHeadroomRatio: headroomRatio,
    memoryHeadroomRatio: headroomRatio,
  });

  const managedAs: string =
    input.managedAs || input.declaredCode?.name || "Infrastructure as Code";
  const currency: string = (input.currency || "USD").toUpperCase();
  const expectedSavingsPercent: number | undefined =
    input.expectedSavingsPercent !== undefined
      ? input.expectedSavingsPercent
      : input.baselineMonthlyCostUsd &&
          input.baselineMonthlyCostUsd > 0 &&
          input.estimatedMonthlySavingsUsd &&
          input.estimatedMonthlySavingsUsd > 0
        ? Math.min(
            100,
            Math.round(
              (input.estimatedMonthlySavingsUsd /
                input.baselineMonthlyCostUsd) *
                1000,
            ) / 10,
          )
        : undefined;

  const request: string =
    input.requestOverride?.trim() ||
    [
      `Right-size the over-provisioned cloud resource ${input.resourceName} (${input.resourceId}) in ${managedAs}${input.region ? ` (${input.region})` : ""}: change ${input.currentInstanceType || "the current instance size"} to ${recommendedInstanceType}.`,
      input.estimatedMonthlySavingsUsd && input.estimatedMonthlySavingsUsd > 0
        ? `Projected monthly savings: ~$${input.estimatedMonthlySavingsUsd.toFixed(2)} ${currency}${expectedSavingsPercent ? ` (~${expectedSavingsPercent}%)` : ""}.`
        : "",
      `Safety floor rule: verify that ${recommendedInstanceType} keeps at least ${floors.headroomPercent}% headroom above observed peak CPU and memory demand, and preserve resource identifiers, tags, networking, and storage unchanged.`,
    ]
      .filter(Boolean)
      .join("\n\n");

  const sizing: CostOptimizationResourceSizing = {
    ...(input.currentInstanceType
      ? { currentInstanceType: input.currentInstanceType }
      : {}),
    recommendedInstanceType,
    ...(input.currentCpuCores !== undefined
      ? { currentCpuCores: input.currentCpuCores }
      : {}),
    ...(floors.recommendedCpuCores !== undefined
      ? { recommendedCpuCores: floors.recommendedCpuCores }
      : {}),
    ...(input.observedCpuP95Cores !== undefined
      ? { observedCpuP95Cores: input.observedCpuP95Cores }
      : {}),
    ...(floors.safetyFloorCpuCores !== undefined
      ? { safetyFloorCpuCores: floors.safetyFloorCpuCores }
      : {}),
    ...(input.currentMemoryBytes !== undefined
      ? { currentMemoryBytes: input.currentMemoryBytes }
      : {}),
    ...(floors.recommendedMemoryBytes !== undefined
      ? { recommendedMemoryBytes: floors.recommendedMemoryBytes }
      : {}),
    ...(input.observedMemoryPeakBytes !== undefined
      ? { observedMemoryPeakBytes: input.observedMemoryPeakBytes }
      : {}),
    ...(floors.safetyFloorMemoryBytes !== undefined
      ? { safetyFloorMemoryBytes: floors.safetyFloorMemoryBytes }
      : {}),
    headroomPercent: floors.headroomPercent,
  };

  return getCostOptimizationFixTaskContext({
    targetKind: CostOptimizationTargetKind.CloudResource,
    title: `Right-size ${input.resourceName} from ${input.currentInstanceType || "current size"} to ${recommendedInstanceType}`,
    request,
    resourceName: input.resourceName,
    resourceId: input.resourceId,
    resourceType: input.resourceType,
    cloudAccountId: input.cloudAccountId,
    cloudResourceId: input.cloudResourceId,
    cloudCostRecommendationId: input.cloudCostRecommendationId,
    provider: input.provider,
    region: input.region,
    serviceId: input.serviceId,
    serviceName: input.serviceName,
    codeKind: input.declaredCode?.kind || DeclaredCodeKind.Terraform,
    managedAs,
    paths: input.matchedPaths,
    ownerReason: input.ownerReason,
    sizing,
    baselineMonthlyCostUsd: input.baselineMonthlyCostUsd,
    estimatedMonthlySavingsUsd: input.estimatedMonthlySavingsUsd,
    expectedSavingsPercent,
    currency,
    recommendationUrl: input.recommendationUrl,
  });
}

export default class CostOptimizationTaskTrigger {
  /*
   * Resolves the owning GitOps / IaC repository for a Kubernetes workload via
   * DeclaredCodeOwner. Supports an explicit user-picked repository (verified
   * against the project's resolvable repositories) or fail-closed automatic
   * resolution.
   */
  @CaptureSpan()
  public static async resolveKubernetesOwner(data: {
    projectId: ObjectID;
    controllerKind: string;
    controllerName: string;
    namespace?: string | undefined;
    gitOps?: AiRemediationCommandGitOps | undefined;
    tags?: Dictionary<string> | undefined;
    explicitCodeRepositoryId?: ObjectID | undefined;
    allowedRepositoryIds?: ReadonlySet<string> | null | undefined;
  }): Promise<CostOptimizationOwnerResolution> {
    const watch: AiRemediationRevertWatch = {
      kind: data.controllerKind || "Deployment",
      name: data.controllerName,
      namespace: data.namespace || "default",
      fields: [],
      capturedAt: OneUptimeDate.getCurrentDate().toISOString(),
    };

    const candidates: Array<DeclaredCodeOwnerCandidate> =
      await DeclaredCodeOwner.findGitOpsCandidates({
        projectId: data.projectId,
        gitOps: data.gitOps,
        watch,
        tags: data.tags,
        allowedRepositoryIds: data.allowedRepositoryIds,
      });

    if (data.explicitCodeRepositoryId) {
      const targetId: string = data.explicitCodeRepositoryId
        .toString()
        .toLowerCase();
      const matched: DeclaredCodeOwnerCandidate | undefined = candidates.find(
        (candidate: DeclaredCodeOwnerCandidate): boolean => {
          return candidate.repository.id.toLowerCase() === targetId;
        },
      );

      if (!matched) {
        return { matched: false, reason: "repository-not-accessible" };
      }

      return {
        matched: true,
        candidate: matched,
        declaredCode: DeclaredCodeOwner.toGitOpsDeclaredCode(data.gitOps),
      };
    }

    const selection: GitOpsOwnerResolution =
      DeclaredCodeOwner.selectAutomaticGitOpsOwner({
        candidates,
        hasKnownGitOpsController: Boolean(data.gitOps),
      });

    if (!selection.matched) {
      return selection;
    }

    return {
      matched: true,
      candidate: selection.candidate,
      declaredCode: DeclaredCodeOwner.toGitOpsDeclaredCode(data.gitOps),
    };
  }

  /*
   * Resolves the owning IaC repository for a cloud resource (Terraform,
   * CloudFormation, Bicep, Pulumi, Crossplane) via DeclaredCodeOwner.
   */
  @CaptureSpan()
  public static async resolveCloudResourceOwner(data: {
    projectId: ObjectID;
    resourceName: string;
    tags: Dictionary<string>;
    additionalNames?: Array<string> | undefined;
    managedAsCode?: string | undefined;
    declaredCode?: DeclaredCode | undefined;
    explicitCodeRepositoryId?: ObjectID | undefined;
    allowedRepositoryIds?: ReadonlySet<string> | null | undefined;
    allowSingleUnmatchedRepository?: boolean | undefined;
  }): Promise<CostOptimizationOwnerResolution> {
    const declaredCode: DeclaredCode = data.declaredCode ||
      readDeclaredCode(data.managedAsCode) || {
        kind: DeclaredCodeKind.Terraform,
        name: data.managedAsCode?.trim() || "Terraform",
        stackName: null,
      };

    const candidates: Array<DeclaredCodeOwnerCandidate> =
      await DeclaredCodeOwner.findCandidates({
        projectId: data.projectId,
        declaredCode,
        resource: {
          name: data.resourceName,
          tags: data.tags,
          additionalNames: data.additionalNames,
        },
      });

    const filteredCandidates: Array<DeclaredCodeOwnerCandidate> =
      data.allowedRepositoryIds
        ? candidates.filter(
            (candidate: DeclaredCodeOwnerCandidate): boolean => {
              return data.allowedRepositoryIds!.has(
                candidate.repository.id.toLowerCase(),
              );
            },
          )
        : candidates;

    if (data.explicitCodeRepositoryId) {
      const targetId: string = data.explicitCodeRepositoryId
        .toString()
        .toLowerCase();
      const matched: DeclaredCodeOwnerCandidate | undefined =
        filteredCandidates.find(
          (candidate: DeclaredCodeOwnerCandidate): boolean => {
            return candidate.repository.id.toLowerCase() === targetId;
          },
        );

      if (!matched) {
        return { matched: false, reason: "repository-not-accessible" };
      }

      return { matched: true, candidate: matched, declaredCode };
    }

    const selection: CostOptimizationOwnerResolution = selectCloudIaCOwner({
      candidates: filteredCandidates,
      allowSingleUnmatchedRepository: data.allowSingleUnmatchedRepository,
    });

    if (!selection.matched) {
      return selection;
    }

    return {
      matched: true,
      candidate: selection.candidate,
      declaredCode,
    };
  }

  /*
   * Queues a FixCostOptimization AIRun pinned to the resolved/confirmed
   * repository. Validates taskContext defensively before creating the run.
   */
  @CaptureSpan()
  public static async queueFixRun(data: {
    projectId: ObjectID;
    codeRepositoryId: ObjectID;
    taskContext: CostOptimizationFixTaskContext;
    userId?: ObjectID | undefined;
    llmProviderId?: ObjectID | undefined;
  }): Promise<AIRun> {
    const validated: CostOptimizationFixTaskContext | null =
      getCostOptimizationFixTaskContext(data.taskContext);

    if (!validated) {
      throw new BadDataException(
        "A valid cost optimization task context with recommended sizing is required.",
      );
    }

    return await SubjectCodeFixRun.enqueueSubjectCodeFixRun({
      projectId: data.projectId,
      taskType: CodeFixTaskType.FixCostOptimization,
      userId: data.userId,
      codeRepositoryId: data.codeRepositoryId,
      llmProviderId: data.llmProviderId,
      taskContext: {
        costOptimizationFix: validated,
      },
    });
  }

  /*
   * End-to-end trigger for Kubernetes workload right-sizing PRs: locates the
   * owning GitOps repo via DeclaredCodeOwner, builds a headroom-floored task
   * context, and queues the FixCostOptimization AIRun.
   */
  @CaptureSpan()
  public static async triggerKubernetesRightSizingFix(data: {
    projectId: ObjectID;
    recommendation: RightSizingRecommendation;
    kubernetesClusterId?: string | undefined;
    clusterName?: string | undefined;
    serviceId?: string | undefined;
    serviceName?: string | undefined;
    baselineMonthlyCostUsd?: number | undefined;
    expectedSavingsPercent?: number | undefined;
    currency?: string | undefined;
    recommendationUrl?: string | undefined;
    gitOps?: AiRemediationCommandGitOps | undefined;
    tags?: Dictionary<string> | undefined;
    explicitCodeRepositoryId?: ObjectID | undefined;
    allowedRepositoryIds?: ReadonlySet<string> | null | undefined;
    userId?: ObjectID | undefined;
    llmProviderId?: ObjectID | undefined;
    cpuHeadroomRatio?: number | undefined;
    memoryHeadroomRatio?: number | undefined;
  }): Promise<CostOptimizationTriggerResult> {
    const owner: CostOptimizationOwnerResolution =
      await CostOptimizationTaskTrigger.resolveKubernetesOwner({
        projectId: data.projectId,
        controllerKind: data.recommendation.controllerKind,
        controllerName: data.recommendation.controllerName,
        namespace: data.recommendation.namespace,
        gitOps: data.gitOps,
        tags: data.tags,
        explicitCodeRepositoryId: data.explicitCodeRepositoryId,
        allowedRepositoryIds: data.allowedRepositoryIds,
      });

    if (!owner.matched) {
      return { queued: false, reason: owner.reason };
    }

    const taskContext: CostOptimizationFixTaskContext | null =
      buildKubernetesTaskContext({
        recommendation: data.recommendation,
        kubernetesClusterId: data.kubernetesClusterId,
        clusterName: data.clusterName,
        serviceId: data.serviceId,
        serviceName: data.serviceName,
        baselineMonthlyCostUsd: data.baselineMonthlyCostUsd,
        expectedSavingsPercent: data.expectedSavingsPercent,
        currency: data.currency,
        recommendationUrl: data.recommendationUrl,
        codeKind: owner.declaredCode?.kind || DeclaredCodeKind.GitOps,
        managedAs: owner.declaredCode?.name || "Kubernetes / GitOps manifests",
        matchedPaths: owner.candidate.matchedPaths,
        ownerReason: owner.candidate.reason,
        cpuHeadroomRatio: data.cpuHeadroomRatio,
        memoryHeadroomRatio: data.memoryHeadroomRatio,
      });

    if (!taskContext) {
      return { queued: false, reason: "no-actionable-reduction" };
    }

    const codeRepositoryId: ObjectID = new ObjectID(
      owner.candidate.repository.id,
    );
    const aiRun: AIRun = await CostOptimizationTaskTrigger.queueFixRun({
      projectId: data.projectId,
      codeRepositoryId,
      taskContext,
      userId: data.userId,
      llmProviderId: data.llmProviderId,
    });

    return {
      queued: true,
      aiRun,
      codeRepositoryId,
      matchedPaths: owner.candidate.matchedPaths,
      ownerReason: owner.candidate.reason,
      taskContext,
    };
  }

  /*
   * End-to-end trigger for cloud IaC right-sizing PRs: locates the owning
   * Terraform / CloudFormation / Bicep / Pulumi / Crossplane repo via
   * DeclaredCodeOwner, builds the task context, and queues FixCostOptimization.
   */
  @CaptureSpan()
  public static async triggerCloudResourceRightSizingFix(data: {
    projectId: ObjectID;
    resourceName: string;
    resourceId: string;
    resourceType?: string | undefined;
    provider?: string | undefined;
    region?: string | undefined;
    cloudAccountId?: string | undefined;
    cloudResourceId?: string | undefined;
    cloudCostRecommendationId?: string | undefined;
    serviceId?: string | undefined;
    serviceName?: string | undefined;
    currentInstanceType?: string | undefined;
    recommendedInstanceType: string;
    observedCpuP95Cores?: number | undefined;
    observedMemoryPeakBytes?: number | undefined;
    currentCpuCores?: number | undefined;
    recommendedCpuCores?: number | undefined;
    currentMemoryBytes?: number | undefined;
    recommendedMemoryBytes?: number | undefined;
    headroomPercent?: number | undefined;
    baselineMonthlyCostUsd?: number | undefined;
    estimatedMonthlySavingsUsd?: number | undefined;
    expectedSavingsPercent?: number | undefined;
    currency?: string | undefined;
    recommendationUrl?: string | undefined;
    tags: Dictionary<string>;
    additionalNames?: Array<string> | undefined;
    managedAsCode?: string | undefined;
    declaredCode?: DeclaredCode | undefined;
    explicitCodeRepositoryId?: ObjectID | undefined;
    allowedRepositoryIds?: ReadonlySet<string> | null | undefined;
    allowSingleUnmatchedRepository?: boolean | undefined;
    userId?: ObjectID | undefined;
    llmProviderId?: ObjectID | undefined;
  }): Promise<CostOptimizationTriggerResult> {
    const owner: CostOptimizationOwnerResolution =
      await CostOptimizationTaskTrigger.resolveCloudResourceOwner({
        projectId: data.projectId,
        resourceName: data.resourceName,
        tags: data.tags,
        additionalNames: data.additionalNames,
        managedAsCode: data.managedAsCode,
        declaredCode: data.declaredCode,
        explicitCodeRepositoryId: data.explicitCodeRepositoryId,
        allowedRepositoryIds: data.allowedRepositoryIds,
        allowSingleUnmatchedRepository: data.allowSingleUnmatchedRepository,
      });

    if (!owner.matched) {
      return { queued: false, reason: owner.reason };
    }

    const taskContext: CostOptimizationFixTaskContext | null =
      buildCloudResourceTaskContext({
        resourceName: data.resourceName,
        resourceId: data.resourceId,
        resourceType: data.resourceType,
        provider: data.provider,
        region: data.region,
        cloudAccountId: data.cloudAccountId,
        cloudResourceId: data.cloudResourceId,
        cloudCostRecommendationId: data.cloudCostRecommendationId,
        serviceId: data.serviceId,
        serviceName: data.serviceName,
        currentInstanceType: data.currentInstanceType,
        recommendedInstanceType: data.recommendedInstanceType,
        observedCpuP95Cores: data.observedCpuP95Cores,
        observedMemoryPeakBytes: data.observedMemoryPeakBytes,
        currentCpuCores: data.currentCpuCores,
        recommendedCpuCores: data.recommendedCpuCores,
        currentMemoryBytes: data.currentMemoryBytes,
        recommendedMemoryBytes: data.recommendedMemoryBytes,
        headroomPercent: data.headroomPercent,
        baselineMonthlyCostUsd: data.baselineMonthlyCostUsd,
        estimatedMonthlySavingsUsd: data.estimatedMonthlySavingsUsd,
        expectedSavingsPercent: data.expectedSavingsPercent,
        currency: data.currency,
        recommendationUrl: data.recommendationUrl,
        declaredCode: owner.declaredCode,
        managedAs: owner.declaredCode?.name || data.managedAsCode,
        matchedPaths: owner.candidate.matchedPaths,
        ownerReason: owner.candidate.reason,
      });

    if (!taskContext) {
      return { queued: false, reason: "no-actionable-reduction" };
    }

    const codeRepositoryId: ObjectID = new ObjectID(
      owner.candidate.repository.id,
    );
    const aiRun: AIRun = await CostOptimizationTaskTrigger.queueFixRun({
      projectId: data.projectId,
      codeRepositoryId,
      taskContext,
      userId: data.userId,
      llmProviderId: data.llmProviderId,
    });

    return {
      queued: true,
      aiRun,
      codeRepositoryId,
      matchedPaths: owner.candidate.matchedPaths,
      ownerReason: owner.candidate.reason,
      taskContext,
    };
  }
}
