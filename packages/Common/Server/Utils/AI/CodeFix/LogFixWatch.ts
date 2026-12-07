import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIInsight from "../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Service from "../../../../Models/DatabaseModels/Service";
import { LogInsightEvidence } from "../../../../Types/AI/AIInsightEvidence";
import AIInsightType from "../../../../Types/AI/AIInsightType";
import {
  ExternalPullRequestWatchMetadata,
  LogPatternFixBaseline,
  LogPatternFixKind,
} from "../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";
import { LogLoggingGap } from "../../../../Utils/Logs/LogInsight";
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
  LOG_FIX_THRESHOLDS,
  LogMeasure,
  decideLogBaseline,
  decideLogVerdict,
  describeLogSubject,
} from "./LogFixVerdict";

/*
 * A merged log fix (LogErrorPattern, LogNoisyPattern, LogMissingLogging,
 * ErrorLogSpike), watched in production: the LogPattern check of
 * FixProductionVerifier (#13177).
 *
 * Reads the originating insight once on the first check, captures the
 * pre-merge baseline in LogPatternFixBaseline, waits for the deploy, then
 * compares post-deploy telemetry (version-scoped when reported, else after
 * rollout grace) once it has run a day and hourly thereafter. Resolves the
 * insight on Verified and reopens it on Regressed.
 */

interface LogTarget {
  kind: LogPatternFixKind;
  serviceId?: ObjectID | undefined;
  serviceName?: string | undefined;
  pattern?: string | undefined;
  searchText?: string | undefined;
  operationName?: string | undefined;
  insightId?: ObjectID | undefined;
}

export default class LogFixWatch {
  public static async verify(
    fix: AIAgentTaskPullRequest,
    run: VerifierRun,
  ): Promise<void> {
    const mergedAt: Date = FixProductionVerifier.mergedAtOf(fix, run);
    let baseline: LogPatternFixBaseline | undefined =
      fix.productionBaseline?.logPattern;

    if (!baseline) {
      const target: LogTarget | FixProductionVerdict =
        await LogFixWatch.readTarget(fix);

      if ("status" in target) {
        await FixProductionVerifier.settle(fix, run, target);
        return;
      }

      const from: Date = OneUptimeDate.addRemoveDurationInDays(
        mergedAt,
        -LOG_FIX_THRESHOLDS.baselineDays,
      );
      const measure: LogMeasure | null =
        await FixProductionVerifier.readOrSettle({
          fix,
          run,
          isOver: Boolean(decideDeployWait({ mergedAt, now: run.now })),
          summary:
            "The logs of the week before the merge could not be read in the 14 days after the fix merged, so whether the log issue improved cannot be told.",
          read: (): Promise<LogMeasure> => {
            return LogFixWatch.measureWindow({
              projectId: fix.projectId!,
              kind: target.kind,
              serviceId: target.serviceId,
              pattern: target.pattern,
              searchText: target.searchText,
              operationName: target.operationName,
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
        ...(target.serviceId ? { serviceId: target.serviceId.toString() } : {}),
        ...(target.insightId ? { insightId: target.insightId.toString() } : {}),
        ...(target.pattern ? { pattern: target.pattern } : {}),
        ...(target.searchText ? { searchText: target.searchText } : {}),
        ...(target.operationName
          ? { operationName: target.operationName }
          : {}),
        matchedCount: measure.matchedCount,
        totalCount: measure.totalCount,
        from: from.toISOString(),
        to: mergedAt.toISOString(),
      };

      await FixProductionVerifier.saveBaseline(fix, { logPattern: baseline });

      const thin: FixProductionVerdict | null = decideLogBaseline({
        kind: baseline.kind,
        baseline: measure,
        subjectLabel: describeLogSubject({
          kind: baseline.kind,
          pattern: baseline.pattern,
          operationName: baseline.operationName,
          serviceName: target.serviceName,
        }),
      });

      if (thin) {
        await FixProductionVerifier.settle(fix, run, thin);
        return;
      }
    }

    const serviceId: ObjectID | undefined = baseline.serviceId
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
      rolloutGraceMinutes: LOG_FIX_THRESHOLDS.rolloutGraceMinutes,
    });
    const hasRunADay: boolean =
      watched >= LOG_FIX_THRESHOLDS.minWatchHours * HOUR_IN_MS;

    if (
      hasRunADay &&
      !shipped.isNew &&
      !isMeasureDue({
        watchedMs: watched,
        minWatchHours: LOG_FIX_THRESHOLDS.minWatchHours,
        maxWatchDays: LOG_FIX_THRESHOLDS.maxWatchDays,
      })
    ) {
      return;
    }

    let sinceDeploy: LogMeasure | null = null;

    if (hasRunADay) {
      const measured: LogPatternFixBaseline = baseline;

      sinceDeploy = await FixProductionVerifier.readOrSettle({
        fix,
        run,
        isOver: watched >= LOG_FIX_THRESHOLDS.maxWatchDays * 24 * HOUR_IN_MS,
        summary:
          "The logs since the deploy could not be read before the watch ended, so whether the log issue improved cannot be told.",
        read: async (): Promise<LogMeasure> => {
          const version: string | undefined =
            await FixProductionVerifier.versionToRead({
              projectId: fix.projectId!,
              serviceId,
              shipped,
              now: run.now,
            });

          return LogFixWatch.measureWindow({
            projectId: fix.projectId!,
            kind: measured.kind,
            serviceId,
            pattern: measured.pattern,
            searchText: measured.searchText,
            operationName: measured.operationName,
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

    const baselineFrom: number = new Date(baseline.from).getTime();
    const baselineTo: number = new Date(baseline.to).getTime();
    const baselineHours: number | undefined =
      Number.isFinite(baselineFrom) &&
      Number.isFinite(baselineTo) &&
      baselineTo > baselineFrom
        ? (baselineTo - baselineFrom) / HOUR_IN_MS
        : undefined;

    const targetVerdict: FixProductionVerdict = decideLogVerdict({
      kind: baseline.kind,
      deployedAt: shipped.deployedAt,
      now: run.now,
      baseline: {
        matchedCount: baseline.matchedCount,
        totalCount: baseline.totalCount,
      },
      baselineHours,
      sinceDeploy,
      deployLabel: FixProductionVerifier.deployLabelOf(shipped),
      subjectLabel: describeLogSubject({
        kind: baseline.kind,
        pattern: baseline.pattern,
        operationName: baseline.operationName,
        serviceName: await LogFixWatch.serviceNameOf(fix, baseline),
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

    if (
      baseline.insightId &&
      (verdict.status === FixProductionStatus.Verified ||
        verdict.status === FixProductionStatus.Regressed)
    ) {
      await FixProductionVerifier.markInsight({
        fix,
        insightId: new ObjectID(baseline.insightId),
        status: verdict.status,
      });
    }
  }

  public static async measureWindow(data: {
    projectId: ObjectID;
    kind: LogPatternFixKind;
    serviceId?: ObjectID | undefined;
    pattern?: string | undefined;
    searchText?: string | undefined;
    operationName?: string | undefined;
    from: Date;
    to: Date;
    version?: string | undefined;
  }): Promise<LogMeasure> {
    if (data.to.getTime() <= data.from.getTime()) {
      return { matchedCount: 0, totalCount: 0 };
    }

    switch (data.kind) {
      case LogPatternFixKind.ErrorPattern:
        return FixProductionTelemetry.measureErrorLogs({
          projectId: data.projectId,
          serviceId: data.serviceId,
          from: data.from,
          to: data.to,
          version: data.version,
          searchText: data.searchText,
          pattern: data.pattern,
        });

      case LogPatternFixKind.ErrorLogSpike:
        return FixProductionTelemetry.measureErrorLogs({
          projectId: data.projectId,
          serviceId: data.serviceId,
          from: data.from,
          to: data.to,
          version: data.version,
        });

      case LogPatternFixKind.NoisyPattern:
        if (!data.serviceId) {
          return { matchedCount: 0, totalCount: 0 };
        }
        return FixProductionTelemetry.measureNoisyLog({
          projectId: data.projectId,
          serviceId: data.serviceId,
          from: data.from,
          to: data.to,
          version: data.version,
          searchText: data.searchText,
          pattern: data.pattern,
        });

      case LogPatternFixKind.NoTraceContext:
        if (!data.serviceId) {
          return { matchedCount: 0, totalCount: 0 };
        }
        return FixProductionTelemetry.measureLogTraceContext({
          projectId: data.projectId,
          serviceId: data.serviceId,
          from: data.from,
          to: data.to,
          version: data.version,
        });

      case LogPatternFixKind.SilentFailures:
        if (!data.serviceId || !data.operationName) {
          return { matchedCount: 0, totalCount: 0 };
        }
        return FixProductionTelemetry.measureSilentFailures({
          projectId: data.projectId,
          serviceId: data.serviceId,
          operationName: data.operationName,
          from: data.from,
          to: data.to,
          version: data.version,
        });
    }
  }

  public static async readTarget(
    fix: AIAgentTaskPullRequest,
  ): Promise<LogTarget | FixProductionVerdict> {
    const aiRun: AIRun | null = await FixProductionVerifier.readRun(fix);
    const externalWatch: ExternalPullRequestWatchMetadata | undefined =
      fix.productionBaseline?.externalWatch;

    if (!aiRun && externalWatch && !externalWatch.targetInsightId) {
      const kind: LogPatternFixKind =
        externalWatch.targetLogKind ||
        (externalWatch.targetLogPattern || externalWatch.targetLogSearchText
          ? LogPatternFixKind.ErrorPattern
          : externalWatch.targetSpanName
            ? LogPatternFixKind.SilentFailures
            : LogPatternFixKind.ErrorLogSpike);
      const serviceId: ObjectID | undefined =
        externalWatch.targetServiceId &&
        ObjectID.isValidUUID(externalWatch.targetServiceId)
          ? new ObjectID(externalWatch.targetServiceId)
          : undefined;
      const service: Service | null = serviceId
        ? await ServiceService.findOneBy({
            query: { _id: serviceId.toString(), projectId: fix.projectId! },
            select: { _id: true, name: true },
            props: { isRoot: true },
          })
        : null;

      if (
        (kind === LogPatternFixKind.NoisyPattern ||
          kind === LogPatternFixKind.NoTraceContext ||
          kind === LogPatternFixKind.SilentFailures) &&
        !serviceId
      ) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "This watched pull request names no service for the requested log check.",
        };
      }

      if (
        (kind === LogPatternFixKind.ErrorPattern ||
          kind === LogPatternFixKind.NoisyPattern) &&
        !externalWatch.targetLogPattern &&
        !externalWatch.targetLogSearchText
      ) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "This watched pull request names no log pattern or search text to watch in production.",
        };
      }

      if (
        kind === LogPatternFixKind.SilentFailures &&
        !externalWatch.targetSpanName
      ) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "This watched pull request names no operation for silent-failure log verification.",
        };
      }

      return {
        kind,
        ...(serviceId ? { serviceId } : {}),
        ...(service?.name ? { serviceName: service.name } : {}),
        ...(externalWatch.targetLogPattern
          ? { pattern: externalWatch.targetLogPattern }
          : {}),
        ...(externalWatch.targetLogSearchText
          ? { searchText: externalWatch.targetLogSearchText }
          : {}),
        ...(externalWatch.targetSpanName
          ? { operationName: externalWatch.targetSpanName }
          : {}),
      };
    }

    if (!aiRun && !externalWatch) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The task that opened this fix no longer exists, so the log issue it fixed cannot be measured.",
      };
    }

    const insightId: ObjectID | undefined =
      aiRun?.triggeredByAiInsightId ||
      (externalWatch?.targetInsightId &&
      ObjectID.isValidUUID(externalWatch.targetInsightId)
        ? new ObjectID(externalWatch.targetInsightId)
        : undefined);

    if (!insightId) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The task that opened this fix names no log insight, so it cannot be verified.",
      };
    }

    const insight: AIInsight | null = await AIInsightService.findOneBy({
      query: {
        _id: insightId.toString(),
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

    if (!insight?.id) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The log insight this fix was opened for no longer exists, so it cannot be verified.",
      };
    }

    if (insight.insightType === AIInsightType.ErrorLogSpike) {
      return {
        kind: LogPatternFixKind.ErrorLogSpike,
        serviceId: insight.telemetryServiceId || undefined,
        serviceName: insight.serviceName || undefined,
        insightId: insight.id,
      };
    }

    const evidence: LogInsightEvidence | undefined = insight.evidence?.log;
    const serviceId: ObjectID | undefined =
      insight.telemetryServiceId ||
      (evidence?.serviceId && ObjectID.isValidUUID(evidence.serviceId)
        ? new ObjectID(evidence.serviceId)
        : undefined);

    if (!serviceId || !evidence) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The log insight this fix was opened for names no service or evidence, so it cannot be verified.",
      };
    }

    if (insight.insightType === AIInsightType.LogErrorPattern) {
      if (!evidence.pattern && !evidence.searchText) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "The error log insight names no log pattern to watch in production.",
        };
      }

      return {
        kind: LogPatternFixKind.ErrorPattern,
        serviceId,
        serviceName: insight.serviceName || undefined,
        pattern: evidence.pattern,
        searchText: evidence.searchText,
        insightId: insight.id,
      };
    }

    if (insight.insightType === AIInsightType.LogNoisyPattern) {
      if (!evidence.pattern && !evidence.searchText) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "The noisy log insight names no log pattern to watch in production.",
        };
      }

      return {
        kind: LogPatternFixKind.NoisyPattern,
        serviceId,
        serviceName: insight.serviceName || undefined,
        pattern: evidence.pattern,
        searchText: evidence.searchText,
        insightId: insight.id,
      };
    }

    if (insight.insightType === AIInsightType.LogMissingLogging) {
      if (evidence.gap === LogLoggingGap.SilentFailures) {
        if (!evidence.operationName) {
          return {
            status: FixProductionStatus.Unverifiable,
            summary:
              "The missing-logging insight names no failing operation to watch in production.",
          };
        }

        return {
          kind: LogPatternFixKind.SilentFailures,
          serviceId,
          serviceName: insight.serviceName || undefined,
          operationName: evidence.operationName,
          insightId: insight.id,
        };
      }

      return {
        kind: LogPatternFixKind.NoTraceContext,
        serviceId,
        serviceName: insight.serviceName || undefined,
        insightId: insight.id,
      };
    }

    return {
      status: FixProductionStatus.Unverifiable,
      summary:
        "The insight this fix was opened for is not a log problem that can be verified.",
    };
  }

  private static async serviceNameOf(
    fix: AIAgentTaskPullRequest,
    baseline: LogPatternFixBaseline,
  ): Promise<string | undefined> {
    if (!baseline.serviceId || baseline.pattern || baseline.operationName) {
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
