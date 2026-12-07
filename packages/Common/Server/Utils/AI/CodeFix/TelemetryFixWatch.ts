import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIInsight from "../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import { TraceInsightEvidence } from "../../../../Types/AI/AIInsightEvidence";
import AIInsightType from "../../../../Types/AI/AIInsightType";
import CodeFixTaskType, {
  CodeFixTaskTypeHelper,
} from "../../../../Types/AI/CodeFixTaskType";
import {
  ExternalPullRequestWatchMetadata,
  TelemetryFixBaseline,
  TelemetryFixSignal,
} from "../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import { Green500, Red500 } from "../../../../Types/BrandColors";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";
import { mdText } from "../../../../Utils/Markdown/FeedMarkdown";
import AIInsightService from "../../../Services/AIInsightService";
import GitHubCommits, {
  GitHubPullRequestFilePatch,
  GitHubRepositoryName,
} from "../../CodeRepository/GitHub/GitHubCommits";
import logger from "../../Logger";
import FixProductionFeed from "./FixProductionFeed";
import FixProductionSideEffectGuard, {
  GuardedFixProductionVerdict,
} from "./FixProductionSideEffectGuard";
import FixProductionTelemetry, {
  ARRIVAL_KINDS_BY_SIGNAL,
  FixTelemetryWindow,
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
} from "./FixProductionVerifier";
import {
  TELEMETRY_FIX_THRESHOLDS,
  TelemetryArrival,
  TelemetryArrivalKind,
  TelemetrySignalCounts,
  decideTelemetryBaseline,
  decideTelemetryVerdict,
  readAddedQuotedText,
} from "./TelemetryFixVerdict";

/*
 * A merged telemetry improvement, watched in production: the Telemetry
 * check of FixProductionVerifier, for ImproveTracing (spans), ImproveLogging
 * (logs) and ImproveInstrumentation (both).
 *
 * On the fix's first check its pull request's diff is read from GitHub,
 * and the text quoted on the lines it adds (TelemetryFixVerdict
 * .readAddedQuotedText) is looked for in the week before the merge - in the
 * service the improvement was asked for, or the whole project for an
 * instrumentation fix of an incident, which names no service. What was not
 * there is what the fix adds, and it is kept with how many spans and logs
 * the service sent (TelemetryFixBaseline).
 *
 * Then the deploy that ships it is found like any fix's, and once the fix
 * has run a day - about hourly after - the deployed fix's telemetry is
 * searched for what it adds, and the service's spans and logs are counted,
 * for TelemetryFixVerdict to decide. An instrumentation fix of an incident
 * or alert says how it went on that incident's (or alert's) feed.
 */

// What a telemetry improvement is watched in.
interface TelemetryTarget {
  serviceId?: ObjectID | undefined;
  signals: Array<TelemetryFixSignal>;
  insightId?: ObjectID | undefined;
}

export default class TelemetryFixWatch {
  public static async verify(
    fix: AIAgentTaskPullRequest,
    run: VerifierRun,
  ): Promise<void> {
    const mergedAt: Date = FixProductionVerifier.mergedAtOf(fix, run);
    let baseline: TelemetryFixBaseline | undefined =
      fix.productionBaseline?.telemetry;

    if (!baseline) {
      // The run says where the improvement shows; it is read once, here.
      const aiRun: AIRun | null = await FixProductionVerifier.readRun(fix);
      const externalWatch: ExternalPullRequestWatchMetadata | undefined =
        fix.productionBaseline?.externalWatch;

      if (!aiRun && !externalWatch) {
        await FixProductionVerifier.settle(fix, run, {
          status: FixProductionStatus.Unverifiable,
          summary:
            "The task that opened this fix no longer exists, so what it adds cannot be looked for in production.",
        });
        return;
      }

      const texts: Array<string> | null =
        !aiRun &&
        externalWatch?.targetTelemetryCandidates &&
        externalWatch.targetTelemetryCandidates.length > 0
          ? externalWatch.targetTelemetryCandidates
          : await TelemetryFixWatch.readAddedTexts(fix, run);

      if (!texts) {
        // GitHub could not be read: asked again next time, while a deploy is waited for.
        if (decideDeployWait({ mergedAt, now: run.now })) {
          await FixProductionVerifier.settle(fix, run, {
            status: FixProductionStatus.Unverifiable,
            summary:
              "The fix's changes could not be read from GitHub in the 14 days after it merged, so what it adds cannot be looked for in production.",
          });
        }
        return;
      }

      const target: TelemetryTarget = aiRun
        ? await TelemetryFixWatch.resolveTarget(fix, aiRun)
        : {
            ...(externalWatch?.targetServiceId &&
            ObjectID.isValidUUID(externalWatch.targetServiceId)
              ? { serviceId: new ObjectID(externalWatch.targetServiceId) }
              : {}),
            signals:
              externalWatch?.targetTelemetrySignals &&
              externalWatch.targetTelemetrySignals.length > 0
                ? externalWatch.targetTelemetrySignals
                : [TelemetryFixSignal.Spans, TelemetryFixSignal.Logs],
            ...(externalWatch?.targetInsightId &&
            ObjectID.isValidUUID(externalWatch.targetInsightId)
              ? { insightId: new ObjectID(externalWatch.targetInsightId) }
              : {}),
          };
      const read: TelemetryFixBaseline | null =
        await FixProductionVerifier.readOrSettle({
          fix,
          run,
          // A deploy is waited for as long: the baseline as well.
          isOver: Boolean(decideDeployWait({ mergedAt, now: run.now })),
          summary:
            "The telemetry of the week before the merge could not be read in the 14 days after the fix merged, so what the fix adds cannot be told apart.",
          read: (): Promise<TelemetryFixBaseline> => {
            return TelemetryFixWatch.readBaseline({
              fix,
              target,
              texts,
              mergedAt,
            });
          },
        });

      if (!read) {
        return;
      }

      baseline = read;

      await FixProductionVerifier.saveBaseline(fix, { telemetry: baseline });

      const nothing: FixProductionVerdict | null = decideTelemetryBaseline({
        candidateCount: baseline.candidates.length,
        isServiceScoped: Boolean(baseline.serviceId),
      });

      if (nothing) {
        await FixProductionVerifier.settle(fix, run, nothing);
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
      rolloutGraceMinutes: TELEMETRY_FIX_THRESHOLDS.rolloutGraceMinutes,
    });
    const hasRunADay: boolean =
      watched >= TELEMETRY_FIX_THRESHOLDS.minWatchHours * HOUR_IN_MS;

    // Past the first day, read about hourly: in between there is nothing new.
    if (
      hasRunADay &&
      !shipped.isNew &&
      !isMeasureDue({
        watchedMs: watched,
        minWatchHours: TELEMETRY_FIX_THRESHOLDS.minWatchHours,
        maxWatchDays: TELEMETRY_FIX_THRESHOLDS.maxWatchDays,
      })
    ) {
      return;
    }

    let arrivals: Array<TelemetryArrival> = [];
    let sinceCounts: TelemetrySignalCounts | null = null;

    if (hasRunADay) {
      const watchedFor: TelemetryFixBaseline = baseline;
      const measured:
        | [Array<TelemetryArrival>, TelemetrySignalCounts | null]
        | null = await FixProductionVerifier.readOrSettle({
        fix,
        run,
        isOver:
          watched >= TELEMETRY_FIX_THRESHOLDS.maxWatchDays * 24 * HOUR_IN_MS,
        summary:
          "The deployed fix's telemetry could not be read before the watch ended, so whether what it adds arrives cannot be told.",
        read: (): Promise<
          [Array<TelemetryArrival>, TelemetrySignalCounts | null]
        > => {
          return TelemetryFixWatch.readSinceDeploy({
            fix,
            baseline: watchedFor,
            serviceId,
            shipped,
            now: run.now,
          });
        },
      });

      if (!measured) {
        return;
      }

      [arrivals, sinceCounts] = measured;
    }

    const targetVerdict: FixProductionVerdict = decideTelemetryVerdict({
      deployedAt: shipped.deployedAt,
      now: run.now,
      signals: baseline.signals,
      candidateCount: baseline.candidates.length,
      arrivals,
      baselineCounts: serviceId
        ? { spans: baseline.spanCount, logs: baseline.logCount }
        : null,
      sinceCounts,
      deployLabel: FixProductionVerifier.deployLabelOf(shipped),
    });

    const verdict: GuardedFixProductionVerdict =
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
      verdict.status === FixProductionStatus.Verified ||
      verdict.status === FixProductionStatus.Regressed
    ) {
      await TelemetryFixWatch.postVerdict({ fix, verdict });

      if (baseline.insightId) {
        await FixProductionVerifier.markInsight({
          fix,
          insightId: new ObjectID(baseline.insightId),
          status: verdict.status,
        });
      }
    }
  }

  /*
   * Resolves the telemetry target, consulting the originating AIInsight when
   * the task is a CodeRequest opened for a TraceMissingTracing insight.
   */
  public static async resolveTarget(
    fix: AIAgentTaskPullRequest,
    aiRun: AIRun,
  ): Promise<TelemetryTarget> {
    const taskType: CodeFixTaskType = CodeFixTaskTypeHelper.fromDatabaseValue(
      aiRun.codeFixTaskType,
    );

    if (
      taskType === CodeFixTaskType.CodeRequest &&
      aiRun.triggeredByAiInsightId &&
      fix.projectId
    ) {
      const insight: AIInsight | null = await AIInsightService.findOneBy({
        query: {
          _id: aiRun.triggeredByAiInsightId.toString(),
          projectId: fix.projectId,
        },
        select: {
          _id: true,
          insightType: true,
          telemetryServiceId: true,
          evidence: true,
        },
        props: { isRoot: true },
      });

      if (
        insight?.id &&
        insight.insightType === AIInsightType.TraceMissingTracing
      ) {
        const trace: TraceInsightEvidence | undefined = insight.evidence?.trace;
        const serviceId: ObjectID | undefined =
          insight.telemetryServiceId ||
          (trace?.serviceId && ObjectID.isValidUUID(trace.serviceId)
            ? new ObjectID(trace.serviceId)
            : undefined);

        return {
          serviceId,
          signals: [TelemetryFixSignal.Spans],
          insightId: insight.id,
        };
      }
    }

    return TelemetryFixWatch.targetOf(aiRun);
  }

  /*
   * Where the improvement shows: the service a logging or tracing
   * improvement was asked for; for an instrumentation fix, which names no
   * service, the whole project.
   */
  public static targetOf(aiRun: AIRun): TelemetryTarget {
    const taskType: CodeFixTaskType = CodeFixTaskTypeHelper.fromDatabaseValue(
      aiRun.codeFixTaskType,
    );
    const telemetryServiceId: string | undefined =
      aiRun.taskContext?.telemetryServiceId;
    const serviceId: ObjectID | undefined =
      telemetryServiceId && ObjectID.isValidUUID(telemetryServiceId)
        ? new ObjectID(telemetryServiceId)
        : undefined;

    switch (taskType) {
      case CodeFixTaskType.ImproveTracing:
        return { serviceId, signals: [TelemetryFixSignal.Spans] };
      case CodeFixTaskType.ImproveLogging:
        return { serviceId, signals: [TelemetryFixSignal.Logs] };
      default:
        return {
          signals: [TelemetryFixSignal.Spans, TelemetryFixSignal.Logs],
        };
    }
  }

  /*
   * The text quoted on the lines the fix's pull request adds, or null when
   * GitHub could not be asked (no token, a rate limit, GitHub down) - asked
   * again next time. A pull request GitHub no longer knows adds nothing.
   */
  public static async readAddedTexts(
    fix: AIAgentTaskPullRequest,
    run: VerifierRun,
  ): Promise<Array<string> | null> {
    const repository: GitHubRepositoryName | null =
      FixProductionVerifier.repositoryOf(fix);

    if (!repository || !fix.pullRequestNumber) {
      return [];
    }

    const token: string | null = await FixProductionVerifier.tokenFor(fix, run);

    if (!token) {
      return null;
    }

    try {
      const read: { files: Array<GitHubPullRequestFilePatch> } =
        await GitHubCommits.listPullRequestFilePatches({
          token,
          owner: repository.owner,
          repository: repository.name,
          pullRequestNumber: fix.pullRequestNumber,
        });

      return readAddedQuotedText(
        read.files.map((file: GitHubPullRequestFilePatch): string => {
          return file.patch || "";
        }),
      ).texts;
    } catch (error) {
      if (error instanceof HTTPErrorResponse && error.statusCode === 404) {
        return [];
      }

      logger.debug(
        `Fix verification: could not read the diff of fix pull request ${fix.id?.toString()}: ${error}`,
      );
      return null;
    }
  }

  /*
   * The deployed fix's telemetry: which of the texts it adds arrived - in
   * the deploy's version when the service's telemetry names it, else from
   * the rollout grace on - and how many spans and logs the service sent
   * since the rollout grace, whatever version sent them: a broken exporter
   * sends none.
   */
  private static async readSinceDeploy(data: {
    fix: AIAgentTaskPullRequest;
    baseline: TelemetryFixBaseline;
    serviceId: ObjectID | undefined;
    shipped: ShippedFix;
    now: Date;
  }): Promise<[Array<TelemetryArrival>, TelemetrySignalCounts | null]> {
    const version: string | undefined =
      await FixProductionVerifier.versionToRead({
        projectId: data.fix.projectId!,
        serviceId: data.serviceId,
        shipped: data.shipped,
        now: data.now,
      });

    return await Promise.all([
      FixProductionTelemetry.findTexts(
        {
          projectId: data.fix.projectId!,
          serviceId: data.serviceId,
          from: FixProductionVerifier.sinceDeployWindowStart({
            shipped: data.shipped,
            version,
          }),
          to: data.now,
          version,
        },
        TelemetryFixWatch.kindsOf(data.baseline.signals),
        data.baseline.candidates,
      ),
      data.serviceId
        ? FixProductionTelemetry.countSignals(
            {
              projectId: data.fix.projectId!,
              serviceId: data.serviceId,
              from: FixProductionVerifier.sinceDeployWindowStart({
                shipped: data.shipped,
              }),
              to: data.now,
            },
            data.baseline.signals,
          )
        : Promise.resolve(null),
    ]);
  }

  /*
   * What the fix adds that the week before the merge did not carry, and how
   * many spans and logs the service sent then.
   */
  private static async readBaseline(data: {
    fix: AIAgentTaskPullRequest;
    target: TelemetryTarget;
    texts: Array<string>;
    mergedAt: Date;
  }): Promise<TelemetryFixBaseline> {
    const from: Date = OneUptimeDate.addRemoveDurationInDays(
      data.mergedAt,
      -TELEMETRY_FIX_THRESHOLDS.baselineDays,
    );
    const window: FixTelemetryWindow = {
      projectId: data.fix.projectId!,
      serviceId: data.target.serviceId,
      from,
      to: data.mergedAt,
    };

    const [seenBefore, counts]: [
      Array<TelemetryArrival>,
      TelemetrySignalCounts,
    ] = await Promise.all([
      FixProductionTelemetry.findTexts(
        window,
        TelemetryFixWatch.kindsOf(data.target.signals),
        data.texts,
      ),
      data.target.serviceId
        ? FixProductionTelemetry.countSignals(window, data.target.signals)
        : Promise.resolve({ spans: 0, logs: 0 }),
    ]);

    const seen: Set<string> = new Set<string>(
      seenBefore.map((arrival: TelemetryArrival): string => {
        return arrival.text;
      }),
    );

    return {
      ...(data.target.serviceId
        ? { serviceId: data.target.serviceId.toString() }
        : {}),
      signals: data.target.signals,
      candidates: data.texts.filter((text: string): boolean => {
        return !seen.has(text);
      }),
      spanCount: counts.spans,
      logCount: counts.logs,
      ...(data.target.insightId
        ? { insightId: data.target.insightId.toString() }
        : {}),
      from: from.toISOString(),
      to: data.mergedAt.toISOString(),
    };
  }

  private static kindsOf(
    signals: Array<TelemetryFixSignal>,
  ): Array<TelemetryArrivalKind> {
    return signals.flatMap(
      (signal: TelemetryFixSignal): Array<TelemetryArrivalKind> => {
        return ARRIVAL_KINDS_BY_SIGNAL[signal] || [];
      },
    );
  }

  /*
   * An instrumentation fix was asked for by an inconclusive investigation of
   * an incident or alert: its feed says whether the telemetry the
   * investigation was missing now arrives.
   */
  private static async postVerdict(data: {
    fix: AIAgentTaskPullRequest;
    verdict: GuardedFixProductionVerdict;
  }): Promise<void> {
    const aiRun: AIRun | null = await FixProductionVerifier.readRun(data.fix);
    const subjectId: ObjectID | undefined =
      aiRun?.triggeredByIncidentId || aiRun?.triggeredByAlertId;

    if (!aiRun || !subjectId) {
      return;
    }

    const isVerified: boolean =
      data.verdict.status === FixProductionStatus.Verified;

    await FixProductionFeed.postNote({
      fix: data.fix,
      kind: aiRun.triggeredByIncidentId ? "incident" : "alert",
      subjectId,
      color: isVerified ? Green500 : Red500,
      markdown: isVerified
        ? mdText`✅ **The telemetry OneUptime AI added is arriving:** ${data.verdict.summary} ${FixProductionFeed.pullRequestLink(data.fix)}`
        : data.verdict.sideEffectRegressed
          ? mdText`⚠️ **OneUptime AI's telemetry fix caused collateral regressions in production:** ${data.verdict.summary} ${FixProductionFeed.pullRequestLink(data.fix)}`
          : mdText`⚠️ **OneUptime AI's telemetry fix stopped the service's telemetry:** ${data.verdict.summary} ${FixProductionFeed.pullRequestLink(data.fix)}`,
    });
  }
}
