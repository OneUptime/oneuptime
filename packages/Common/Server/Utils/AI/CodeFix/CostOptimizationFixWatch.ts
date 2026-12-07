import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Service from "../../../../Models/DatabaseModels/Service";
import {
  CostOptimizationFixTaskContext,
  CostOptimizationTargetKind,
  getCostOptimizationFixTaskContext,
} from "../../../../Types/AI/CodeFixTaskContext";
import {
  CostOptimizationBaselineKind,
  CostOptimizationFixBaseline,
} from "../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import { HOURS_IN_MONTH } from "../../../../Types/Kubernetes/KubernetesRightSizing";
import ObjectID from "../../../../Types/ObjectID";
import {
  DbJSONResponse,
  Results,
} from "../../../Services/AnalyticsDatabaseService";
import CloudCostService from "../../../Services/CloudCostService";
import KubernetesCostAllocationService from "../../../Services/KubernetesCostAllocationService";
import LogService from "../../../Services/LogService";
import MetricService from "../../../Services/MetricService";
import ServiceService from "../../../Services/ServiceService";
import { getQuerySettings } from "../../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../../AnalyticsDatabase/Statement";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import {
  COST_OPTIMIZATION_FIX_THRESHOLDS,
  CostOptimizationMeasure,
  decideCostOptimizationBaseline,
  decideCostOptimizationVerdict,
  describeCostTarget,
} from "./CostOptimizationFixVerdict";
import FixProductionSideEffectGuard from "./FixProductionSideEffectGuard";
import FixProductionTelemetry, {
  FIX_TELEMETRY_READ_SECONDS,
} from "./FixProductionTelemetry";
import {
  FixProductionVerdict,
  HOUR_IN_MS,
  decideDeployWait,
  isMeasureDue,
  watchedMilliseconds,
} from "./FixProductionVerdict";
import FixProductionVerifier, {
  ShippedFix,
  VerifierRun,
  isFirstCheckOfTheHour,
} from "./FixProductionVerifier";
import { PerformanceMeasure } from "./PerformanceFixVerdict";

/*
 * A merged FinOps-to-Code right-sizing pull request (FixCostOptimization,
 * #13211), watched in production: the CostOptimization check of
 * FixProductionVerifier.
 *
 * Captures the pre-merge baseline once on the first check (cost / CPU &
 * memory request allocation, OOMKill count, CPU throttling %, and p99
 * latency), waits for the deploy that ships the PR, and then compares
 * post-deploy readings against BOTH realized savings AND reliability
 * guardrails (zero OOMKills, no CPU throttling spike, no p99 latency
 * regression). Also passes through FixProductionSideEffectGuard when a
 * service is linked so collateral error/SLO regressions are caught too.
 */

export interface CostOptimizationTarget {
  kind: CostOptimizationBaselineKind;
  targetName: string;
  kubernetesClusterId?: ObjectID | undefined;
  clusterName?: string | undefined;
  namespace?: string | undefined;
  controllerKind?: string | undefined;
  controllerName?: string | undefined;
  containerName?: string | undefined;
  cloudAccountId?: ObjectID | undefined;
  cloudResourceId?: ObjectID | undefined;
  resourceId?: string | undefined;
  serviceId?: ObjectID | undefined;
  serviceName?: string | undefined;
  expectedSavingsPercent: number;
}

export interface CostAllocationReading {
  monthlyCostUsd?: number | undefined;
  cpuRequestCores?: number | undefined;
  memoryRequestBytes?: number | undefined;
  costSampleCount: number;
}

export interface CpuThrottlingReading {
  percent: number;
  sampleCount: number;
}

/*
 * The settings of every read here, made when a read is built: the time
 * limit is FixProductionTelemetry's, a module of this one's import cycle, so
 * it is read on first use rather than as this module loads (#11566).
 */
function getReadSettings(): string {
  return getQuerySettings({
    maxExecutionTimeInSeconds: FIX_TELEMETRY_READ_SECONDS,
    timeoutOverflowMode: "throw",
  });
}

function readFiniteNumber(value: unknown): number {
  const parsed: number = typeof value === "number" ? value : Number(value);

  return Number.isFinite(parsed) ? parsed : 0;
}

function estimateExpectedSavingsPercent(
  fix: CostOptimizationFixTaskContext,
): number {
  if (
    typeof fix.expectedSavingsPercent === "number" &&
    Number.isFinite(fix.expectedSavingsPercent) &&
    fix.expectedSavingsPercent > 0
  ) {
    return Math.min(100, fix.expectedSavingsPercent);
  }

  if (
    typeof fix.baselineMonthlyCostUsd === "number" &&
    fix.baselineMonthlyCostUsd > 0 &&
    typeof fix.estimatedMonthlySavingsUsd === "number" &&
    fix.estimatedMonthlySavingsUsd > 0
  ) {
    return Math.min(
      100,
      (fix.estimatedMonthlySavingsUsd / fix.baselineMonthlyCostUsd) * 100,
    );
  }

  const ratios: Array<number> = [];

  if (
    typeof fix.sizing.currentCpuCores === "number" &&
    fix.sizing.currentCpuCores > 0 &&
    typeof fix.sizing.recommendedCpuCores === "number" &&
    fix.sizing.recommendedCpuCores >= 0 &&
    fix.sizing.recommendedCpuCores < fix.sizing.currentCpuCores
  ) {
    ratios.push(
      ((fix.sizing.currentCpuCores - fix.sizing.recommendedCpuCores) /
        fix.sizing.currentCpuCores) *
        100,
    );
  }

  if (
    typeof fix.sizing.currentMemoryBytes === "number" &&
    fix.sizing.currentMemoryBytes > 0 &&
    typeof fix.sizing.recommendedMemoryBytes === "number" &&
    fix.sizing.recommendedMemoryBytes >= 0 &&
    fix.sizing.recommendedMemoryBytes < fix.sizing.currentMemoryBytes
  ) {
    ratios.push(
      ((fix.sizing.currentMemoryBytes - fix.sizing.recommendedMemoryBytes) /
        fix.sizing.currentMemoryBytes) *
        100,
    );
  }

  if (ratios.length === 0) {
    return 0;
  }

  const sum: number = ratios.reduce((acc: number, v: number): number => {
    return acc + v;
  }, 0);

  return Math.min(100, sum / ratios.length);
}

export default class CostOptimizationFixWatch {
  @CaptureSpan()
  public static async verify(
    fix: AIAgentTaskPullRequest,
    run: VerifierRun,
  ): Promise<void> {
    const mergedAt: Date = FixProductionVerifier.mergedAtOf(fix, run);
    let baseline: CostOptimizationFixBaseline | undefined =
      fix.productionBaseline?.costOptimization;

    if (!baseline) {
      const target: CostOptimizationTarget | FixProductionVerdict =
        await CostOptimizationFixWatch.readTarget(fix);

      if ("status" in target) {
        await FixProductionVerifier.settle(fix, run, target);
        return;
      }

      const from: Date = OneUptimeDate.addRemoveDurationInDays(
        mergedAt,
        -COST_OPTIMIZATION_FIX_THRESHOLDS.baselineDays,
      );
      const measure: CostOptimizationMeasure | null =
        await FixProductionVerifier.readOrSettle({
          fix,
          run,
          isOver: Boolean(decideDeployWait({ mergedAt, now: run.now })),
          summary:
            "The pre-merge cost allocation baseline could not be read in the 14 days after the right-sizing PR merged, so realized savings cannot be verified.",
          read: (): Promise<CostOptimizationMeasure> => {
            return CostOptimizationFixWatch.measureWindow({
              projectId: fix.projectId!,
              target,
              from,
              to: mergedAt,
            });
          },
        });

      if (!measure) {
        return;
      }

      baseline = {
        kind: target.kind,
        targetName: target.targetName,
        ...(target.kubernetesClusterId
          ? { kubernetesClusterId: target.kubernetesClusterId.toString() }
          : {}),
        ...(target.clusterName ? { clusterName: target.clusterName } : {}),
        ...(target.namespace ? { namespace: target.namespace } : {}),
        ...(target.controllerKind
          ? { controllerKind: target.controllerKind }
          : {}),
        ...(target.controllerName
          ? { controllerName: target.controllerName }
          : {}),
        ...(target.containerName
          ? { containerName: target.containerName }
          : {}),
        ...(target.cloudAccountId
          ? { cloudAccountId: target.cloudAccountId.toString() }
          : {}),
        ...(target.cloudResourceId
          ? { cloudResourceId: target.cloudResourceId.toString() }
          : {}),
        ...(target.resourceId ? { resourceId: target.resourceId } : {}),
        ...(target.serviceId ? { serviceId: target.serviceId.toString() } : {}),
        ...(target.serviceName ? { serviceName: target.serviceName } : {}),
        expectedSavingsPercent: target.expectedSavingsPercent,
        ...(measure.cpuRequestCores !== undefined
          ? { baselineCpuRequestCores: measure.cpuRequestCores }
          : {}),
        ...(measure.memoryRequestBytes !== undefined
          ? { baselineMemoryRequestBytes: measure.memoryRequestBytes }
          : {}),
        ...(measure.monthlyCostUsd !== undefined
          ? { baselineMonthlyCostUsd: measure.monthlyCostUsd }
          : {}),
        costSampleCount: measure.costSampleCount,
        baselineOomKillCount: measure.oomKillCount,
        ...(measure.cpuThrottlingPercent !== undefined
          ? { baselineCpuThrottlingPercent: measure.cpuThrottlingPercent }
          : {}),
        ...(measure.cpuThrottlingSamples !== undefined
          ? { baselineCpuThrottlingSamples: measure.cpuThrottlingSamples }
          : {}),
        ...(measure.p99LatencyMs !== undefined
          ? { baselineP99LatencyMs: measure.p99LatencyMs }
          : {}),
        ...(measure.latencySpanCount !== undefined
          ? { baselineLatencySpanCount: measure.latencySpanCount }
          : {}),
        from: from.toISOString(),
        to: mergedAt.toISOString(),
      };

      await FixProductionVerifier.saveBaseline(fix, {
        costOptimization: baseline,
      });

      const thin: FixProductionVerdict | null = decideCostOptimizationBaseline({
        kind: baseline.kind,
        baseline: measure,
        targetLabel: describeCostTarget({
          targetName: baseline.targetName,
          namespace: baseline.namespace,
          containerName: baseline.containerName,
        }),
      });

      if (thin) {
        await FixProductionVerifier.settle(fix, run, thin);
        return;
      }
    }

    const serviceId: ObjectID | undefined =
      baseline.serviceId && ObjectID.isValidUUID(baseline.serviceId)
        ? new ObjectID(baseline.serviceId)
        : undefined;

    const shipped: ShippedFix | null = await FixProductionVerifier.awaitDeploy({
      fix,
      run,
      serviceId,
      mergedAt,
    });

    if (!shipped) {
      return;
    }

    const watched: number = watchedMilliseconds({
      deployedAt: shipped.deployedAt,
      now: run.now,
      rolloutGraceMinutes: COST_OPTIMIZATION_FIX_THRESHOLDS.rolloutGraceMinutes,
    });
    const hasRunADay: boolean =
      watched >= COST_OPTIMIZATION_FIX_THRESHOLDS.minWatchHours * HOUR_IN_MS;

    // Past the first day, measured about hourly: in between there is nothing new.
    if (
      hasRunADay &&
      !shipped.isNew &&
      !isMeasureDue({
        watchedMs: watched,
        minWatchHours: COST_OPTIMIZATION_FIX_THRESHOLDS.minWatchHours,
        maxWatchDays: COST_OPTIMIZATION_FIX_THRESHOLDS.maxWatchDays,
      })
    ) {
      return;
    }

    let sinceDeploy: CostOptimizationMeasure | null = null;

    if (hasRunADay) {
      const measured: CostOptimizationFixBaseline = baseline;
      const target: CostOptimizationTarget =
        CostOptimizationFixWatch.targetFromBaseline(measured);

      sinceDeploy = await FixProductionVerifier.readOrSettle({
        fix,
        run,
        isOver:
          watched >=
          COST_OPTIMIZATION_FIX_THRESHOLDS.maxWatchDays * 24 * HOUR_IN_MS,
        summary:
          "Post-deploy cost and reliability metrics could not be read before the watch ended, so realized savings cannot be verified.",
        read: async (): Promise<CostOptimizationMeasure> => {
          const version: string | undefined =
            await FixProductionVerifier.versionToRead({
              projectId: fix.projectId!,
              serviceId,
              shipped,
              now: run.now,
            });

          return CostOptimizationFixWatch.measureWindow({
            projectId: fix.projectId!,
            target,
            from: FixProductionVerifier.sinceDeployWindowStart({
              shipped,
              version,
            }),
            to: run.now,
            version,
          });
        },
      });

      if (!sinceDeploy) {
        return;
      }
    } else if (watched > 0 && isFirstCheckOfTheHour(run.now)) {
      /*
       * Fail-fast OOMKill guardrail during the first 24h watch window: check
       * OOMKills hourly once rollout grace has elapsed so an overly tight
       * memory cut regresses immediately rather than waiting a full day.
       */
      const target: CostOptimizationTarget =
        CostOptimizationFixWatch.targetFromBaseline(baseline);
      const earlyOomKills: number =
        await CostOptimizationFixWatch.measureOomKillCountSafe({
          projectId: fix.projectId!,
          target,
          from: FixProductionVerifier.sinceDeployWindowStart({ shipped }),
          to: run.now,
        });

      if (earlyOomKills > 0) {
        sinceDeploy = {
          costSampleCount: 0,
          oomKillCount: earlyOomKills,
        };
      }
    }

    const targetVerdict: FixProductionVerdict = decideCostOptimizationVerdict({
      kind: baseline.kind,
      deployedAt: shipped.deployedAt,
      now: run.now,
      baseline: {
        monthlyCostUsd: baseline.baselineMonthlyCostUsd,
        cpuRequestCores: baseline.baselineCpuRequestCores,
        memoryRequestBytes: baseline.baselineMemoryRequestBytes,
        costSampleCount: baseline.costSampleCount,
        oomKillCount: baseline.baselineOomKillCount,
        cpuThrottlingPercent: baseline.baselineCpuThrottlingPercent,
        cpuThrottlingSamples: baseline.baselineCpuThrottlingSamples,
        p99LatencyMs: baseline.baselineP99LatencyMs,
        latencySpanCount: baseline.baselineLatencySpanCount,
      },
      sinceDeploy,
      expectedSavingsPercent: baseline.expectedSavingsPercent,
      deployLabel: FixProductionVerifier.deployLabelOf(shipped),
      targetLabel: describeCostTarget({
        targetName: baseline.targetName,
        namespace: baseline.namespace,
        containerName: baseline.containerName,
      }),
    });

    const verdict: FixProductionVerdict =
      await FixProductionSideEffectGuard.guardVerdict({
        verdict: targetVerdict,
        projectId: fix.projectId!,
        serviceId,
        shipped,
        now: run.now,
      });

    await FixProductionVerifier.settle(
      fix,
      run,
      verdict,
      shipped.isNew ? shipped : undefined,
    );
  }

  // Reconstructs the watch target from the persisted baseline JSONB.
  public static targetFromBaseline(
    baseline: CostOptimizationFixBaseline,
  ): CostOptimizationTarget {
    return {
      kind: baseline.kind,
      targetName: baseline.targetName,
      ...(baseline.kubernetesClusterId &&
      ObjectID.isValidUUID(baseline.kubernetesClusterId)
        ? { kubernetesClusterId: new ObjectID(baseline.kubernetesClusterId) }
        : {}),
      ...(baseline.clusterName ? { clusterName: baseline.clusterName } : {}),
      ...(baseline.namespace ? { namespace: baseline.namespace } : {}),
      ...(baseline.controllerKind
        ? { controllerKind: baseline.controllerKind }
        : {}),
      ...(baseline.controllerName
        ? { controllerName: baseline.controllerName }
        : {}),
      ...(baseline.containerName
        ? { containerName: baseline.containerName }
        : {}),
      ...(baseline.cloudAccountId &&
      ObjectID.isValidUUID(baseline.cloudAccountId)
        ? { cloudAccountId: new ObjectID(baseline.cloudAccountId) }
        : {}),
      ...(baseline.cloudResourceId &&
      ObjectID.isValidUUID(baseline.cloudResourceId)
        ? { cloudResourceId: new ObjectID(baseline.cloudResourceId) }
        : {}),
      ...(baseline.resourceId ? { resourceId: baseline.resourceId } : {}),
      ...(baseline.serviceId && ObjectID.isValidUUID(baseline.serviceId)
        ? { serviceId: new ObjectID(baseline.serviceId) }
        : {}),
      ...(baseline.serviceName ? { serviceName: baseline.serviceName } : {}),
      expectedSavingsPercent: baseline.expectedSavingsPercent,
    };
  }

  // Resolves the target workload/resource from the originating AIRun context.
  public static async readTarget(
    fix: AIAgentTaskPullRequest,
  ): Promise<CostOptimizationTarget | FixProductionVerdict> {
    const aiRun: AIRun | null = await FixProductionVerifier.readRun(fix);

    if (!aiRun) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The task that opened this right-sizing PR no longer exists, so its target resource cannot be verified.",
      };
    }

    const context: CostOptimizationFixTaskContext | null =
      getCostOptimizationFixTaskContext(aiRun.taskContext?.costOptimizationFix);

    if (!context) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The task that opened this right-sizing PR carries no cost optimization target context, so realized savings cannot be verified.",
      };
    }

    const kind: CostOptimizationBaselineKind =
      context.targetKind === CostOptimizationTargetKind.CloudResource
        ? CostOptimizationBaselineKind.CloudResource
        : CostOptimizationBaselineKind.KubernetesWorkload;

    let serviceId: ObjectID | undefined =
      context.serviceId && ObjectID.isValidUUID(context.serviceId)
        ? new ObjectID(context.serviceId)
        : undefined;
    let serviceName: string | undefined = context.serviceName;

    if (!serviceId && serviceName && fix.projectId) {
      const service: Service | null = await ServiceService.findOneBy({
        query: { projectId: fix.projectId, name: serviceName },
        select: { _id: true, name: true },
        props: { isRoot: true },
      });

      if (service?.id) {
        serviceId = service.id;
        serviceName = service.name || serviceName;
      }
    }

    if (
      kind === CostOptimizationBaselineKind.KubernetesWorkload &&
      !context.controllerName &&
      !context.namespace &&
      !context.resourceName
    ) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The Kubernetes right-sizing task names no workload or namespace to verify in production.",
      };
    }

    if (
      kind === CostOptimizationBaselineKind.CloudResource &&
      !context.resourceId &&
      !context.cloudAccountId
    ) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The cloud right-sizing task names no cloud resource or account to verify in production.",
      };
    }

    return {
      kind,
      targetName: context.controllerName || context.resourceName,
      ...(context.kubernetesClusterId &&
      ObjectID.isValidUUID(context.kubernetesClusterId)
        ? { kubernetesClusterId: new ObjectID(context.kubernetesClusterId) }
        : {}),
      ...(context.clusterName ? { clusterName: context.clusterName } : {}),
      ...(context.namespace ? { namespace: context.namespace } : {}),
      ...(context.controllerKind
        ? { controllerKind: context.controllerKind }
        : {}),
      ...(context.controllerName
        ? { controllerName: context.controllerName }
        : {}),
      ...(context.containerName
        ? { containerName: context.containerName }
        : {}),
      ...(context.cloudAccountId && ObjectID.isValidUUID(context.cloudAccountId)
        ? { cloudAccountId: new ObjectID(context.cloudAccountId) }
        : {}),
      ...(context.cloudResourceId &&
      ObjectID.isValidUUID(context.cloudResourceId)
        ? { cloudResourceId: new ObjectID(context.cloudResourceId) }
        : {}),
      ...(context.resourceId ? { resourceId: context.resourceId } : {}),
      ...(serviceId ? { serviceId } : {}),
      ...(serviceName ? { serviceName } : {}),
      expectedSavingsPercent: estimateExpectedSavingsPercent(context),
    };
  }

  /*
   * Measures cost/allocation (required) alongside reliability guardrails
   * (OOMKills, CPU throttling, p99 latency) over one [from, to] window.
   * Optional guardrail telemetry fails open with a warning so missing
   * cAdvisor metrics or transient log timeouts never block cost verification.
   */
  public static async measureWindow(data: {
    projectId: ObjectID;
    target: CostOptimizationTarget;
    from: Date;
    to: Date;
    version?: string | undefined;
  }): Promise<CostOptimizationMeasure> {
    if (data.to.getTime() <= data.from.getTime()) {
      return { costSampleCount: 0, oomKillCount: 0 };
    }

    const [allocation, oomKillCount, cpuThrottling, latency]: [
      CostAllocationReading,
      number,
      CpuThrottlingReading | null,
      PerformanceMeasure | null,
    ] = await Promise.all([
      CostOptimizationFixWatch.measureAllocationAndCost(data),
      CostOptimizationFixWatch.measureOomKillCountSafe(data),
      CostOptimizationFixWatch.measureCpuThrottlingSafe(data),
      CostOptimizationFixWatch.measureP99LatencySafe(data),
    ]);

    return {
      ...(allocation.monthlyCostUsd !== undefined
        ? { monthlyCostUsd: allocation.monthlyCostUsd }
        : {}),
      ...(allocation.cpuRequestCores !== undefined
        ? { cpuRequestCores: allocation.cpuRequestCores }
        : {}),
      ...(allocation.memoryRequestBytes !== undefined
        ? { memoryRequestBytes: allocation.memoryRequestBytes }
        : {}),
      costSampleCount: allocation.costSampleCount,
      oomKillCount,
      ...(cpuThrottling
        ? {
            cpuThrottlingPercent: cpuThrottling.percent,
            cpuThrottlingSamples: cpuThrottling.sampleCount,
          }
        : {}),
      ...(latency && latency.spanCount > 0
        ? {
            p99LatencyMs: latency.p99Ms,
            latencySpanCount: latency.spanCount,
          }
        : {}),
    };
  }

  public static async measureAllocationAndCost(data: {
    projectId: ObjectID;
    target: CostOptimizationTarget;
    from: Date;
    to: Date;
  }): Promise<CostAllocationReading> {
    if (data.target.kind === CostOptimizationBaselineKind.CloudResource) {
      return CostOptimizationFixWatch.measureCloudResourceCost(data);
    }

    return CostOptimizationFixWatch.measureKubernetesAllocation(data);
  }

  public static buildKubernetesAllocationStatement(data: {
    projectId: ObjectID;
    target: CostOptimizationTarget;
    from: Date;
    to: Date;
  }): Statement {
    const statement: Statement = SQL`SELECT countIf(NOT isCostAdjustment) AS sampleCnt, avgIf(cpuCoreRequestAverage, NOT isCostAdjustment) AS avgCpuReq, avgIf(ramBytesRequestAverage, NOT isCostAdjustment) AS avgRamReq, sum(cpuCost + ramCost) AS computeCost, sum(totalCost) AS sumTotalCost FROM ${AnalyticsTableName.KubernetesCostAllocation} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND windowStart >= ${{
      type: TableColumnType.Date,
      value: data.from,
    }} AND windowStart <= ${{
      type: TableColumnType.Date,
      value: data.to,
    }} AND retentionDate >= now()`;

    if (data.target.kubernetesClusterId) {
      statement.append(
        SQL` AND kubernetesClusterId = ${{
          type: TableColumnType.ObjectID,
          value: data.target.kubernetesClusterId,
        }}`,
      );
    } else if (data.target.clusterName) {
      statement.append(
        SQL` AND clusterName = ${{
          type: TableColumnType.Text,
          value: data.target.clusterName,
        }}`,
      );
    }

    if (data.target.namespace) {
      statement.append(
        SQL` AND namespace = ${{
          type: TableColumnType.Text,
          value: data.target.namespace,
        }}`,
      );
    }

    if (data.target.controllerName) {
      statement.append(
        SQL` AND controllerName = ${{
          type: TableColumnType.Text,
          value: data.target.controllerName,
        }}`,
      );
    }

    if (data.target.containerName) {
      statement.append(
        SQL` AND containerName = ${{
          type: TableColumnType.Text,
          value: data.target.containerName,
        }}`,
      );
    }

    statement.append(getReadSettings());

    return statement;
  }

  private static async measureKubernetesAllocation(data: {
    projectId: ObjectID;
    target: CostOptimizationTarget;
    from: Date;
    to: Date;
  }): Promise<CostAllocationReading> {
    const result: Results = await KubernetesCostAllocationService.executeQuery(
      CostOptimizationFixWatch.buildKubernetesAllocationStatement(data),
    );
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();
    const row: JSONObject | undefined = response.data?.[0];

    const sampleCount: number = Math.max(
      0,
      Math.round(readFiniteNumber(row?.["sampleCnt"])),
    );

    if (sampleCount === 0) {
      return { costSampleCount: 0 };
    }

    const avgCpuReq: number = readFiniteNumber(row?.["avgCpuReq"]);
    const avgRamReq: number = readFiniteNumber(row?.["avgRamReq"]);
    const computeCost: number = readFiniteNumber(row?.["computeCost"]);
    const sumTotalCost: number = readFiniteNumber(row?.["sumTotalCost"]);
    const rawCost: number = computeCost > 0 ? computeCost : sumTotalCost;
    const windowHours: number = Math.max(
      1,
      (data.to.getTime() - data.from.getTime()) / HOUR_IN_MS,
    );
    const monthlyCostUsd: number | undefined =
      rawCost > 0 ? (rawCost * HOURS_IN_MONTH) / windowHours : undefined;

    return {
      costSampleCount: sampleCount,
      ...(avgCpuReq > 0 ? { cpuRequestCores: avgCpuReq } : {}),
      ...(avgRamReq > 0 ? { memoryRequestBytes: avgRamReq } : {}),
      ...(monthlyCostUsd !== undefined ? { monthlyCostUsd } : {}),
    };
  }

  public static buildCloudCostStatement(data: {
    projectId: ObjectID;
    target: CostOptimizationTarget;
    from: Date;
    to: Date;
  }): Statement {
    const statement: Statement = SQL`SELECT uniqExact(day) AS dayCnt, sum(if(costInUsd > 0, costInUsd, cost)) AS sumCost FROM ${AnalyticsTableName.CloudCost} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND day >= ${{
      type: TableColumnType.Date,
      value: data.from,
    }} AND day <= ${{
      type: TableColumnType.Date,
      value: data.to,
    }}`;

    if (data.target.cloudAccountId) {
      statement.append(
        SQL` AND cloudAccountId = ${{
          type: TableColumnType.ObjectID,
          value: data.target.cloudAccountId,
        }}`,
      );
    }

    if (data.target.resourceId) {
      statement.append(
        SQL` AND resourceId = ${{
          type: TableColumnType.Text,
          value: data.target.resourceId,
        }}`,
      );
    }

    statement.append(getReadSettings());

    return statement;
  }

  private static async measureCloudResourceCost(data: {
    projectId: ObjectID;
    target: CostOptimizationTarget;
    from: Date;
    to: Date;
  }): Promise<CostAllocationReading> {
    const result: Results = await CloudCostService.executeQuery(
      CostOptimizationFixWatch.buildCloudCostStatement(data),
    );
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();
    const row: JSONObject | undefined = response.data?.[0];

    const dayCount: number = Math.max(
      0,
      Math.round(readFiniteNumber(row?.["dayCnt"])),
    );
    const sumCost: number = readFiniteNumber(row?.["sumCost"]);

    if (dayCount === 0) {
      return { costSampleCount: 0 };
    }

    const monthlyCostUsd: number | undefined =
      sumCost > 0 ? (sumCost / dayCount) * (HOURS_IN_MONTH / 24) : undefined;

    return {
      costSampleCount: dayCount,
      ...(monthlyCostUsd !== undefined ? { monthlyCostUsd } : {}),
    };
  }

  public static buildOomMetricStatement(data: {
    projectId: ObjectID;
    target: CostOptimizationTarget;
    from: Date;
    to: Date;
  }): Statement {
    const statement: Statement = SQL`SELECT sum(if(value > 0, value, 0)) AS oomTotal, count() AS cnt FROM ${AnalyticsTableName.Metric} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND time >= ${{
      type: TableColumnType.Date,
      value: data.from,
    }} AND time <= ${{
      type: TableColumnType.Date,
      value: data.to,
    }} AND retentionDate >= now() AND name IN ('container_oom_events_total', 'k8s.container.oom_kills')`;

    CostOptimizationFixWatch.appendKubernetesMetricFilters(
      statement,
      data.target,
    );
    statement.append(getReadSettings());

    return statement;
  }

  public static buildOomLogStatement(data: {
    projectId: ObjectID;
    target: CostOptimizationTarget;
    from: Date;
    to: Date;
  }): Statement {
    const statement: Statement = SQL`SELECT count() AS oomLogs FROM ${AnalyticsTableName.Log} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND time >= ${{
      type: TableColumnType.Date,
      value: data.from,
    }} AND time <= ${{
      type: TableColumnType.Date,
      value: data.to,
    }} AND retentionDate >= now() AND position(ifNull(body, ''), 'OOMKilled') > 0`;

    if (data.target.serviceId) {
      statement.append(
        SQL` AND primaryEntityId = ${{
          type: TableColumnType.ObjectID,
          value: data.target.serviceId,
        }}`,
      );
    }

    if (data.target.namespace) {
      statement.append(
        SQL` AND attributes['resource.k8s.namespace.name'] = ${{
          type: TableColumnType.Text,
          value: data.target.namespace,
        }}`,
      );
    }

    if (data.target.containerName) {
      statement.append(
        SQL` AND attributes['resource.k8s.container.name'] = ${{
          type: TableColumnType.Text,
          value: data.target.containerName,
        }}`,
      );
    } else if (data.target.controllerName) {
      statement.append(
        SQL` AND position(ifNull(body, ''), ${{
          type: TableColumnType.Text,
          value: data.target.controllerName,
        }}) > 0`,
      );
    }

    statement.append(getReadSettings());

    return statement;
  }

  public static async measureOomKillCount(data: {
    projectId: ObjectID;
    target: CostOptimizationTarget;
    from: Date;
    to: Date;
  }): Promise<number> {
    if (
      data.target.kind !== CostOptimizationBaselineKind.KubernetesWorkload &&
      !data.target.serviceId
    ) {
      return 0;
    }

    let metricOoms: number = 0;

    if (data.target.kind === CostOptimizationBaselineKind.KubernetesWorkload) {
      const metricResult: Results = await MetricService.executeQuery(
        CostOptimizationFixWatch.buildOomMetricStatement(data),
      );
      const metricJson: DbJSONResponse = await metricResult.json<{
        data?: Array<JSONObject>;
      }>();
      const metricRow: JSONObject | undefined = metricJson.data?.[0];
      metricOoms = Math.max(
        0,
        Math.round(readFiniteNumber(metricRow?.["oomTotal"])),
      );
    }

    const logResult: Results = await LogService.executeQuery(
      CostOptimizationFixWatch.buildOomLogStatement(data),
    );
    const logJson: DbJSONResponse = await logResult.json<{
      data?: Array<JSONObject>;
    }>();
    const logRow: JSONObject | undefined = logJson.data?.[0];
    const logOoms: number = Math.max(
      0,
      Math.round(readFiniteNumber(logRow?.["oomLogs"])),
    );

    return Math.max(metricOoms, logOoms);
  }

  public static buildCpuThrottlingStatement(data: {
    projectId: ObjectID;
    target: CostOptimizationTarget;
    from: Date;
    to: Date;
  }): Statement {
    const statement: Statement = SQL`SELECT sumIf(if(value > 0, value, 0), name = 'container_cpu_cfs_throttled_periods_total') AS throttledPeriods, sumIf(if(value > 0, value, 0), name = 'container_cpu_cfs_periods_total') AS totalPeriods, countIf(name = 'container_cpu_cfs_periods_total') AS periodSamples, avgIf(value, name = 'k8s.container.cpu.throttled_ratio') AS avgRatio, countIf(name = 'k8s.container.cpu.throttled_ratio') AS ratioSamples FROM ${AnalyticsTableName.Metric} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND time >= ${{
      type: TableColumnType.Date,
      value: data.from,
    }} AND time <= ${{
      type: TableColumnType.Date,
      value: data.to,
    }} AND retentionDate >= now() AND name IN ('container_cpu_cfs_throttled_periods_total', 'container_cpu_cfs_periods_total', 'k8s.container.cpu.throttled_ratio')`;

    CostOptimizationFixWatch.appendKubernetesMetricFilters(
      statement,
      data.target,
    );
    statement.append(getReadSettings());

    return statement;
  }

  public static async measureCpuThrottling(data: {
    projectId: ObjectID;
    target: CostOptimizationTarget;
    from: Date;
    to: Date;
  }): Promise<CpuThrottlingReading | null> {
    if (data.target.kind !== CostOptimizationBaselineKind.KubernetesWorkload) {
      return null;
    }

    const result: Results = await MetricService.executeQuery(
      CostOptimizationFixWatch.buildCpuThrottlingStatement(data),
    );
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();
    const row: JSONObject | undefined = response.data?.[0];

    const ratioSamples: number = Math.round(
      readFiniteNumber(row?.["ratioSamples"]),
    );

    if (ratioSamples > 0) {
      const avgRatio: number = readFiniteNumber(row?.["avgRatio"]);
      const percent: number = avgRatio <= 1 ? avgRatio * 100 : avgRatio;

      return {
        percent: Math.min(100, Math.max(0, percent)),
        sampleCount: ratioSamples,
      };
    }

    const periodSamples: number = Math.round(
      readFiniteNumber(row?.["periodSamples"]),
    );
    const totalPeriods: number = readFiniteNumber(row?.["totalPeriods"]);
    const throttledPeriods: number = readFiniteNumber(
      row?.["throttledPeriods"],
    );

    if (periodSamples > 0 && totalPeriods > 0) {
      return {
        percent: Math.min(
          100,
          Math.max(0, (throttledPeriods / totalPeriods) * 100),
        ),
        sampleCount: periodSamples,
      };
    }

    return null;
  }

  private static appendKubernetesMetricFilters(
    statement: Statement,
    target: CostOptimizationTarget,
  ): void {
    if (target.clusterName) {
      statement.append(
        SQL` AND attributes['resource.k8s.cluster.name'] = ${{
          type: TableColumnType.Text,
          value: target.clusterName,
        }}`,
      );
    }

    if (target.namespace) {
      statement.append(
        SQL` AND attributes['resource.k8s.namespace.name'] = ${{
          type: TableColumnType.Text,
          value: target.namespace,
        }}`,
      );
    }

    if (target.containerName) {
      statement.append(
        SQL` AND attributes['resource.k8s.container.name'] = ${{
          type: TableColumnType.Text,
          value: target.containerName,
        }}`,
      );
    }

    if (target.controllerName) {
      statement.append(
        SQL` AND (attributes['resource.k8s.deployment.name'] = ${{
          type: TableColumnType.Text,
          value: target.controllerName,
        }} OR attributes['resource.k8s.statefulset.name'] = ${{
          type: TableColumnType.Text,
          value: target.controllerName,
        }} OR attributes['resource.k8s.daemonset.name'] = ${{
          type: TableColumnType.Text,
          value: target.controllerName,
        }} OR startsWith(attributes['resource.k8s.pod.name'], ${{
          type: TableColumnType.Text,
          value: target.controllerName,
        }}))`,
      );
    }
  }

  private static async measureOomKillCountSafe(data: {
    projectId: ObjectID;
    target: CostOptimizationTarget;
    from: Date;
    to: Date;
  }): Promise<number> {
    try {
      return await CostOptimizationFixWatch.measureOomKillCount(data);
    } catch (error) {
      logger.warn(
        `CostOptimizationFixWatch: could not read OOMKill telemetry for ${data.target.targetName}: ${error}`,
      );
      return 0;
    }
  }

  private static async measureCpuThrottlingSafe(data: {
    projectId: ObjectID;
    target: CostOptimizationTarget;
    from: Date;
    to: Date;
  }): Promise<CpuThrottlingReading | null> {
    try {
      return await CostOptimizationFixWatch.measureCpuThrottling(data);
    } catch (error) {
      logger.warn(
        `CostOptimizationFixWatch: could not read CPU throttling telemetry for ${data.target.targetName}: ${error}`,
      );
      return null;
    }
  }

  private static async measureP99LatencySafe(data: {
    projectId: ObjectID;
    target: CostOptimizationTarget;
    from: Date;
    to: Date;
    version?: string | undefined;
  }): Promise<PerformanceMeasure | null> {
    if (!data.target.serviceId) {
      return null;
    }

    try {
      return await FixProductionTelemetry.measureLatency({
        projectId: data.projectId,
        serviceId: data.target.serviceId,
        from: data.from,
        to: data.to,
        version: data.version,
      });
    } catch (error) {
      logger.warn(
        `CostOptimizationFixWatch: could not read p99 latency for service ${data.target.serviceId.toString()}: ${error}`,
      );
      return null;
    }
  }
}
