import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIInsight from "../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Service from "../../../../Models/DatabaseModels/Service";
import { TraceInsightEvidence } from "../../../../Types/AI/AIInsightEvidence";
import AIInsightType from "../../../../Types/AI/AIInsightType";
import { PerformanceFinding } from "../../../../Types/AI/CodeFixTaskContext";
import {
  ExternalPullRequestWatchMetadata,
  PerformanceFixBaseline,
} from "../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";
import AIInsightService from "../../../Services/AIInsightService";
import ServiceService from "../../../Services/ServiceService";
import FixProductionSideEffectGuard from "./FixProductionSideEffectGuard";
import FixProductionTelemetry from "./FixProductionTelemetry";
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
} from "./FixProductionVerifier";
import {
  PERFORMANCE_FIX_THRESHOLDS,
  PerformanceMeasure,
  decidePerformanceBaseline,
  decidePerformanceVerdict,
  describeOperation,
  operationOfFinding,
} from "./PerformanceFixVerdict";

/*
 * A merged performance fix (FixPerformance), watched in production: the
 * Performance check of FixProductionVerifier.
 *
 * What it measures is decided once, on the fix's first check, and kept
 * with its p99 in the week before the merge (PerformanceFixBaseline):
 *
 *   - a fix a trace-latency insight opened measures what the insight
 *     measured - its operation's p99 in its service, or every span of the
 *     service when it named no operation;
 *   - a fix of a slow trace measures the operation its first finding slows
 *     (operationOfFinding) in the service the trace came from.
 *
 * Then the deploy that ships it is found like any fix's, the operation's
 * p99 in the deployed fix is measured once it has run a day and about
 * hourly after, and PerformanceFixVerdict decides. A fix an insight opened
 * resolves the insight when it is Verified and reopens it when it is
 * Regressed.
 */

// What a performance fix measures, before its baseline is read.
interface PerformanceTarget {
  serviceId: ObjectID;
  serviceName?: string | undefined;
  spanName?: string | undefined;
  insightId?: ObjectID | undefined;
}

export default class PerformanceFixWatch {
  public static async verify(
    fix: AIAgentTaskPullRequest,
    run: VerifierRun,
  ): Promise<void> {
    const mergedAt: Date = FixProductionVerifier.mergedAtOf(fix, run);
    let baseline: PerformanceFixBaseline | undefined =
      fix.productionBaseline?.performance;

    if (!baseline) {
      const target: PerformanceTarget | FixProductionVerdict =
        await PerformanceFixWatch.readTarget(fix);

      if ("status" in target) {
        await FixProductionVerifier.settle(fix, run, target);
        return;
      }

      const from: Date = OneUptimeDate.addRemoveDurationInDays(
        mergedAt,
        -PERFORMANCE_FIX_THRESHOLDS.baselineDays,
      );
      const measure: PerformanceMeasure | null =
        await FixProductionVerifier.readOrSettle({
          fix,
          run,
          // A deploy is waited for as long: the baseline as well.
          isOver: Boolean(decideDeployWait({ mergedAt, now: run.now })),
          summary:
            "The operation's spans in the week before the merge could not be read in the 14 days after the fix merged, so whether it made the operation faster cannot be told.",
          read: (): Promise<PerformanceMeasure> => {
            return FixProductionTelemetry.measureLatency({
              projectId: fix.projectId!,
              serviceId: target.serviceId,
              spanName: target.spanName,
              from,
              to: mergedAt,
            });
          },
        });

      if (!measure) {
        return;
      }

      baseline = {
        serviceId: target.serviceId.toString(),
        ...(target.spanName ? { spanName: target.spanName } : {}),
        ...(target.insightId ? { insightId: target.insightId.toString() } : {}),
        spanCount: measure.spanCount,
        p99Ms: measure.p99Ms,
        from: from.toISOString(),
        to: mergedAt.toISOString(),
      };

      await FixProductionVerifier.saveBaseline(fix, { performance: baseline });

      const thin: FixProductionVerdict | null = decidePerformanceBaseline({
        baseline: measure,
        operationLabel: PerformanceFixWatch.operationLabelOf(
          baseline,
          target.serviceName,
        ),
      });

      if (thin) {
        await FixProductionVerifier.settle(fix, run, thin);
        return;
      }
    }

    const serviceId: ObjectID = new ObjectID(baseline.serviceId);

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
      rolloutGraceMinutes: PERFORMANCE_FIX_THRESHOLDS.rolloutGraceMinutes,
    });
    const hasRunADay: boolean =
      watched >= PERFORMANCE_FIX_THRESHOLDS.minWatchHours * HOUR_IN_MS;

    // Past the first day, measured about hourly: in between there is nothing new.
    if (
      hasRunADay &&
      !shipped.isNew &&
      !isMeasureDue({
        watchedMs: watched,
        minWatchHours: PERFORMANCE_FIX_THRESHOLDS.minWatchHours,
        maxWatchDays: PERFORMANCE_FIX_THRESHOLDS.maxWatchDays,
      })
    ) {
      return;
    }

    let sinceDeploy: PerformanceMeasure | null = null;

    if (hasRunADay) {
      const measured: PerformanceFixBaseline = baseline;

      sinceDeploy = await FixProductionVerifier.readOrSettle({
        fix,
        run,
        isOver:
          watched >= PERFORMANCE_FIX_THRESHOLDS.maxWatchDays * 24 * HOUR_IN_MS,
        summary:
          "The operation's spans since the deploy could not be read before the watch ended, so whether the fix made it faster cannot be told.",
        read: async (): Promise<PerformanceMeasure> => {
          const version: string | undefined =
            await FixProductionVerifier.versionToRead({
              projectId: fix.projectId!,
              serviceId,
              shipped,
              now: run.now,
            });

          return FixProductionTelemetry.measureLatency({
            projectId: fix.projectId!,
            serviceId,
            spanName: measured.spanName,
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
    }

    const targetVerdict: FixProductionVerdict = decidePerformanceVerdict({
      deployedAt: shipped.deployedAt,
      now: run.now,
      baseline: { spanCount: baseline.spanCount, p99Ms: baseline.p99Ms },
      sinceDeploy,
      deployLabel: FixProductionVerifier.deployLabelOf(shipped),
      operationLabel: PerformanceFixWatch.operationLabelOf(
        baseline,
        await PerformanceFixWatch.serviceNameOf(fix, baseline),
      ),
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

    if (
      baseline.insightId &&
      (verdict.status === FixProductionStatus.Verified ||
        verdict.status === FixProductionStatus.Regressed)
    ) {
      await PerformanceFixWatch.markInsight({
        fix,
        insightId: new ObjectID(baseline.insightId),
        status: verdict.status,
      });
    }
  }

  /*
   * What the fix measures (see the module comment), or the verdict that it
   * cannot be measured.
   */
  public static async readTarget(
    fix: AIAgentTaskPullRequest,
  ): Promise<PerformanceTarget | FixProductionVerdict> {
    const aiRun: AIRun | null = await FixProductionVerifier.readRun(fix);
    const externalWatch: ExternalPullRequestWatchMetadata | undefined =
      fix.productionBaseline?.externalWatch;

    if (!aiRun && externalWatch) {
      if (
        externalWatch.targetServiceId &&
        ObjectID.isValidUUID(externalWatch.targetServiceId)
      ) {
        const serviceId: ObjectID = new ObjectID(externalWatch.targetServiceId);
        const service: Service | null = await ServiceService.findOneBy({
          query: { _id: serviceId.toString(), projectId: fix.projectId! },
          select: { _id: true, name: true },
          props: { isRoot: true },
        });

        return {
          serviceId,
          serviceName: service?.name || undefined,
          ...(externalWatch.targetSpanName
            ? { spanName: externalWatch.targetSpanName }
            : {}),
          ...(externalWatch.targetInsightId &&
          ObjectID.isValidUUID(externalWatch.targetInsightId)
            ? { insightId: new ObjectID(externalWatch.targetInsightId) }
            : {}),
        };
      }

      if (
        externalWatch.targetInsightId &&
        ObjectID.isValidUUID(externalWatch.targetInsightId)
      ) {
        const insight: AIInsight | null = await AIInsightService.findOneBy({
          query: {
            _id: externalWatch.targetInsightId,
            projectId: fix.projectId!,
          },
          select: {
            _id: true,
            insightType: true,
            telemetryServiceId: true,
            serviceName: true,
            evidence: true,
          },
          props: { isRoot: true },
        });

        if (
          insight?.insightType === AIInsightType.TraceLatencyRegression &&
          insight.telemetryServiceId
        ) {
          return {
            serviceId: insight.telemetryServiceId,
            serviceName: insight.serviceName || undefined,
            spanName: insight.evidence?.latency?.operationName || undefined,
            insightId: insight.id!,
          };
        }

        if (insight?.insightType === AIInsightType.TraceSlowOperation) {
          const trace: TraceInsightEvidence | undefined =
            insight.evidence?.trace;
          const insightServiceId: ObjectID | undefined =
            insight.telemetryServiceId ||
            (trace?.serviceId && ObjectID.isValidUUID(trace.serviceId)
              ? new ObjectID(trace.serviceId)
              : undefined);

          if (insightServiceId) {
            return {
              serviceId: insightServiceId,
              serviceName: insight.serviceName || undefined,
              spanName:
                trace?.operationName ||
                operationOfFinding(trace?.performanceFindings?.[0]) ||
                undefined,
              insightId: insight.id!,
            };
          }
        }
      }

      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "This watched pull request names no service to measure for performance in production.",
      };
    }

    if (!aiRun) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The task that opened this fix no longer exists, so the operation it fixed cannot be measured.",
      };
    }

    if (aiRun.triggeredByAiInsightId) {
      const insight: AIInsight | null = await AIInsightService.findOneBy({
        query: {
          _id: aiRun.triggeredByAiInsightId.toString(),
          projectId: fix.projectId!,
        },
        select: {
          _id: true,
          insightType: true,
          telemetryServiceId: true,
          serviceName: true,
          evidence: true,
        },
        props: { isRoot: true },
      });

      if (
        insight?.insightType === AIInsightType.TraceLatencyRegression &&
        insight.telemetryServiceId
      ) {
        return {
          serviceId: insight.telemetryServiceId,
          serviceName: insight.serviceName || undefined,
          spanName: insight.evidence?.latency?.operationName || undefined,
          insightId: insight.id!,
        };
      }

      if (insight?.insightType === AIInsightType.TraceSlowOperation) {
        const trace: TraceInsightEvidence | undefined = insight.evidence?.trace;
        const serviceId: ObjectID | undefined =
          insight.telemetryServiceId ||
          (trace?.serviceId && ObjectID.isValidUUID(trace.serviceId)
            ? new ObjectID(trace.serviceId)
            : undefined);

        if (serviceId) {
          return {
            serviceId,
            serviceName: insight.serviceName || undefined,
            spanName:
              trace?.operationName ||
              operationOfFinding(trace?.performanceFindings?.[0]) ||
              undefined,
            insightId: insight.id!,
          };
        }
      }
    }

    const finding: PerformanceFinding | undefined =
      aiRun.taskContext?.performanceFindings?.[0];
    const spanName: string | undefined = operationOfFinding(finding);

    if (!spanName) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The trace this fix came from names no operation to measure, so whether the fix made it faster cannot be told.",
      };
    }

    const serviceName: string | undefined =
      aiRun.taskContext?.serviceName || undefined;
    const service: Service | null = serviceName
      ? await ServiceService.findOneBy({
          query: { projectId: fix.projectId!, name: serviceName },
          select: { _id: true, name: true },
          props: { isRoot: true },
        })
      : null;

    if (!service?.id) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The trace this fix came from names no service OneUptime knows, so the operation it fixed cannot be measured.",
      };
    }

    return {
      serviceId: service.id,
      serviceName: service.name || serviceName,
      spanName,
    };
  }

  /*
   * A verified fix resolves the insight that asked for it; a regressed one
   * puts it back in front of people. An insight someone dismissed stays
   * dismissed, and one already where the verdict would put it is left as
   * it is. A failure is logged: the verdict stands either way.
   */
  public static async markInsight(data: {
    fix: AIAgentTaskPullRequest;
    insightId: ObjectID;
    status: FixProductionStatus;
  }): Promise<void> {
    await FixProductionVerifier.markInsight(data);
  }

  private static operationLabelOf(
    baseline: PerformanceFixBaseline,
    serviceName: string | undefined,
  ): string {
    return describeOperation({ spanName: baseline.spanName, serviceName });
  }

  // The service's name, only needed when the whole service is measured.
  private static async serviceNameOf(
    fix: AIAgentTaskPullRequest,
    baseline: PerformanceFixBaseline,
  ): Promise<string | undefined> {
    if (baseline.spanName) {
      return undefined;
    }

    const service: Service | null = await ServiceService.findOneBy({
      query: {
        _id: baseline.serviceId,
        projectId: fix.projectId!,
      },
      select: { _id: true, name: true },
      props: { isRoot: true },
    });

    return service?.name || undefined;
  }
}
