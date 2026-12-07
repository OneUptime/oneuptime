import ChangeEvent from "../../../../Models/AnalyticsModels/ChangeEvent";
import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIInsight from "../../../../Models/DatabaseModels/AIInsight";
import DataSecurityIssuePullRequest from "../../../../Models/DatabaseModels/DataSecurityIssuePullRequest";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Service from "../../../../Models/DatabaseModels/Service";
import TelemetryException from "../../../../Models/DatabaseModels/TelemetryException";
import {
  ExceptionStackTraceInsightEvidence,
  TraceInsightEvidence,
} from "../../../../Types/AI/AIInsightEvidence";
import AIInsightStatus from "../../../../Types/AI/AIInsightStatus";
import AIInsightType from "../../../../Types/AI/AIInsightType";
import FixProductionBaseline, {
  ExternalPullRequestWatchMetadata,
  ExternalPullRequestWatchMode,
  MissingStackTraceFixBaseline,
  OperationFailureFixBaseline,
} from "../../../../Types/AI/FixProductionBaseline";
import FixProductionCheck, {
  FixProductionCheckHelper,
} from "../../../../Types/AI/FixProductionCheck";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import InBetween from "../../../../Types/BaseDatabase/InBetween";
import Includes from "../../../../Types/BaseDatabase/Includes";
import IsNull from "../../../../Types/BaseDatabase/IsNull";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import LIMIT_MAX, {
  LIMIT_PER_PROJECT,
} from "../../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../../Types/Date";
import Dictionary from "../../../../Types/Dictionary";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";
import {
  CHANGE_EVENT_FIELD_KEYS,
  ChangeEventFields,
  ChangeEventSource,
  readChangeEventFields,
} from "../../../../Utils/Telemetry/ChangeEventFields";
import { getOccurrenceFingerprintQuery } from "../../../../Types/Telemetry/ExceptionGroupFingerprints";
import AIAgentTaskPullRequestService from "../../../Services/AIAgentTaskPullRequestService";
import AIInsightService from "../../../Services/AIInsightService";
import DataSecurityIssuePullRequestService from "../../../Services/DataSecurityIssuePullRequestService";
import AIRunService from "../../../Services/AIRunService";
import ChangeEventService from "../../../Services/ChangeEventService";
import ExceptionInstanceService from "../../../Services/ExceptionInstanceService";
import ServiceService from "../../../Services/ServiceService";
import TelemetryExceptionService from "../../../Services/TelemetryExceptionService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import GitHubUtil, {
  GitHubInstallationToken,
} from "../../CodeRepository/GitHub/GitHub";
import GitHubCommits, {
  GitHubCommitRange,
  GitHubRepositoryName,
} from "../../CodeRepository/GitHub/GitHubCommits";
import GitHubInstallationBinding from "../../CodeRepository/GitHub/GitHubInstallationBinding";
import CodeHostAccess, {
  CodeHostReader,
} from "../../CodeRepository/CodeHost/CodeHostAccess";
import {
  CodeHostHttpError,
  CodeHostHttpErrorKind,
} from "../../CodeRepository/CodeHost/CodeHostHttp";
import McpEventBroadcaster from "../../Mcp/McpEventBroadcaster";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import { CodeHost } from "../../../../Types/CodeRepository/CodeHost";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import DataSecurityLinkedFixLive from "../../DataSecurity/DataSecurityLinkedFixLive";
import FixProductionSideEffectGuard, {
  GuardedFixProductionVerdict,
} from "./FixProductionSideEffectGuard";
import { CHANGE_IMPACT_THRESHOLDS } from "../SRE/ChangeImpact";
import FixProductionTelemetry from "./FixProductionTelemetry";
import FixRegressionFollowUp from "./FixRegressionFollowUp";
import AutoMergeEligibilityGate from "./AutoMergeEligibilityGate";
import CodeRepositoryLessonStore from "./CodeRepositoryLessonStore";
import {
  CHECK_EVERY_MINUTES,
  FIX_PRODUCTION_THRESHOLDS,
  FixProductionVerdict,
  HOUR_IN_MS,
  MISSING_STACK_TRACE_FIX_THRESHOLDS,
  MissingStackTraceMeasure,
  OPERATION_FAILURE_FIX_THRESHOLDS,
  OperationFailureMeasure,
  capitalize,
  decideDeployWait,
  decideMissingStackTraceBaseline,
  decideMissingStackTraceVerdict,
  decideOperationFailureBaseline,
  decideOperationFailureVerdict,
  decideWatchVerdict,
  deployContainsFix,
  describeDeploy,
  describeDuration,
  fitVerdict,
  isMeasureDue,
  quoteName,
  watchedMilliseconds,
} from "./FixProductionVerdict";
import CostOptimizationFixWatch from "./CostOptimizationFixWatch";
import LlmQualityFixWatch from "./LlmQualityFixWatch";
import LogFixWatch from "./LogFixWatch";
import MetricFixWatch from "./MetricFixWatch";
import PerformanceFixWatch from "./PerformanceFixWatch";
import ProfileFixWatch from "./ProfileFixWatch";
import RecurrenceFixWatch from "./RecurrenceFixWatch";
import RumUxFixWatch from "./RumUxFixWatch";
import StoreConfigurationFixWatch from "./StoreConfigurationFixWatch";
import TelemetryFixWatch from "./TelemetryFixWatch";
import TelemetryLeakFixWatch from "./TelemetryLeakFixWatch";
import OldestKeyMap from "../../../../Utils/OldestKeyMap";

/*
 * Fix verified in production - the last step of an AI fix.
 *
 * A merged fix pull request has fixed nothing until it runs. Every merged
 * fix whose effect production shows is followed here until it is decided,
 * with the check its recipe calls for (FixProductionCheck):
 *
 *   1. AwaitingDeploy: the deploys recorded since the merge for the fix's
 *      service, or for the whole project (change events: telemetry,
 *      Kubernetes, `oneuptime deploy`), are searched for one that contains
 *      the fix's merge commit - the same commit, or a later one by GitHub's
 *      compare. None within maxDeployWaitDays is Unverifiable.
 *   2. Watching: what the fix was for is measured in the deployed fix
 *      against the time before the merge:
 *        - Exception: the exception's occurrences, those of the exceptions
 *          merged into it included - in the deploy's version when the
 *          service's telemetry names it, else after the rollout grace
 *          (FixProductionVerdict.decideWatchVerdict);
 *        - Performance: the p99 of the operation it names
 *          (PerformanceFixWatch);
 *        - Recurrence: the incidents or alerts its monitor raises
 *          (RecurrenceFixWatch);
 *        - Telemetry: the spans, attributes and log text it adds
 *          (TelemetryFixWatch);
 *        - TelemetryLeak: a Data Security leak the code writes, in the new
 *          version - its scrub rules' counter and its records
 *          (TelemetryLeakFixWatch, #10368);
 *        - StoreConfiguration: a store's configuration read again after a
 *          fix in its infrastructure code merged - no deploy to wait for,
 *          but an apply (StoreConfigurationFixWatch, #10368).
 *   3. Verified, Regressed or Unverifiable is final. A verified exception
 *      fix resolves the exception and a regressed one reopens it; each check
 *      does the same for what it watched (an insight, an incident).
 *
 * Runs on the Workers' schedule, as the system, every tenant's rows held to
 * their own project. Each fix is checked in isolation: one failing GitHub
 * call or query never stops the others, and a fix that could not be checked,
 * or that a run had no time left for, is checked again next time.
 */

/*
 * How long one run starts new checks for: inside the Workers' five-minute
 * job timeout. The fixes a run has no time left for are checked next run,
 * after the ones before them, which go faster by then: their compares are
 * known.
 */
export const RUN_TIME_BUDGET_MS: number = 4 * 60 * 1000;

/*
 * The most GitHub compares one check of one fix makes. Answers are
 * remembered, so the next check carries on past the deploys compared
 * before.
 */
export const MAX_GITHUB_COMPARES_PER_FIX: number = 10;

// The most compare answers remembered; past it, the oldest are forgotten.
export const MAX_KNOWN_COMPARES: number = 10000;

// The most change events read for one fix, from each scope it reads.
const MAX_CHANGES_READ: number = 200;

// AIAgentTaskPullRequest.deployedVersion is a short text column.
const MAX_DEPLOYED_VERSION_LENGTH: number = 100;

// Changes OneUptime made itself are not deploys of the fix.
const OWN_CHANGE_SOURCES: Array<string> = [
  ChangeEventSource.OneUptimeAi,
  ChangeEventSource.Runbook,
];

// How GitHub's compare relates two commits.
const COMPARE_STATUSES: Array<string> = [
  "ahead",
  "behind",
  "identical",
  "diverged",
];

/*
 * GitHub's answers about a fix's commit and a deploy's, by project,
 * repository and commits. Two commits' ancestry never changes, so an answer
 * holds for good: remembered across runs, a deploy is compared with a fix
 * once, not every run for two weeks. "" is GitHub knowing no such commit in
 * the repository, or no history the two share.
 */
const knownCompares: OldestKeyMap<string, string> = new OldestKeyMap<
  string,
  string
>();

// The checks run every CHECK_EVERY_MINUTES: the first of each hour.
export function isFirstCheckOfTheHour(now: Date): boolean {
  return now.getUTCMinutes() < CHECK_EVERY_MINUTES;
}

/*
 * What a fix's deploy is found by: its project, the commit it merged as and
 * its repository. A fix pull request OneUptime AI opened has them, and so
 * does one a person linked to a security case (SecurityCasePullRequest,
 * #10604), which is matched to its deploy the same way.
 */
export type FixCommitSource = Pick<
  AIAgentTaskPullRequest,
  | "projectId"
  | "mergeCommitSha"
  | "repoOrganizationName"
  | "repoName"
  | "codeRepository"
>;

/*
 * A merged fix the production checks follow: one OneUptime AI opened
 * (AIAgentTaskPullRequest), or one a person linked to a Data Security issue
 * as its fix (DataSecurityIssuePullRequest, #10831) - the same columns,
 * written by the same checks, each on its own table.
 */
export type FollowedFix = AIAgentTaskPullRequest | DataSecurityIssuePullRequest;

// Whether a followed fix is a person's own pull request, linked to an issue.
export function isLinkedFix(
  fix: FollowedFix,
): fix is DataSecurityIssuePullRequest {
  return Boolean((fix as DataSecurityIssuePullRequest).dataSecurityIssueId);
}

// A recorded deploy that contains the fix.
export interface FixDeploy {
  changeId: string;
  time: Date;
  version?: string | undefined;
  commitSha: string;
}

// The deploy that shipped a fix, as its row records it.
export interface ShippedFix {
  deployedAt: Date;
  deployedVersion?: string | undefined;
  deployedCommitSha?: string | undefined;
  // Found by this check: recorded with its verdict.
  isNew: boolean;
}

export interface VerifierRun {
  now: Date;
  // An installation's GitHub token, or null when it cannot be used.
  tokens: Map<string, string | null>;
  // Compares GitHub could not answer this run: asked again next run.
  failedCompares: Set<string>;
  /*
   * A GitLab, Forgejo or Gitea repository's reader, by repository id - or
   * null where it cannot be read (its token refused, its connection gone).
   */
  readers?: Map<string, CodeHostReader | null> | undefined;
}

export default class FixProductionVerifier {
  // Checks every merged fix that is not decided yet. Never throws.
  @CaptureSpan()
  public static async verifyAll(): Promise<void> {
    const run: VerifierRun = {
      now: OneUptimeDate.getCurrentDate(),
      tokens: new Map<string, string | null>(),
      failedCompares: new Set<string>(),
    };

    let fixes: Array<FollowedFix> = [];

    try {
      fixes = await AIAgentTaskPullRequestService.findBy({
        query: {
          pullRequestState: PullRequestState.Merged,
          productionStatus: QueryHelper.any([
            FixProductionStatus.AwaitingDeploy,
            FixProductionStatus.Watching,
          ]),
        } as never,
        select: FixProductionVerifier.fixSelect(),
        sort: { productionStatusAt: SortOrder.Ascending } as never,
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      });
    } catch (error) {
      logger.error(
        `Fix verification: could not read the merged fixes to check: ${error}`,
      );
      return;
    }

    /*
     * The pull requests people linked to Data Security issues as their
     * fixes (#10831), followed with the same checks.
     */
    try {
      fixes = [
        ...fixes,
        ...(await FixProductionVerifier.readLinkedFixesToVerify()),
      ];
    } catch (error) {
      logger.error(
        `Fix verification: could not read the linked fix pull requests to check: ${error}`,
      );
    }

    for (let index: number = 0; index < fixes.length; index++) {
      if (
        OneUptimeDate.getCurrentDate().getTime() - run.now.getTime() >=
        RUN_TIME_BUDGET_MS
      ) {
        logger.warn(
          `Fix verification: out of time with ${fixes.length - index} fix pull request(s) not checked; they are checked next time.`,
        );
        return;
      }

      const fix: FollowedFix = fixes[index]!;

      try {
        await FixProductionVerifier.verifyFix(fix, run);
      } catch (error) {
        logger.error(
          `Fix verification: could not check fix pull request ${fix.id?.toString()}; it is checked again next time: ${error}`,
        );
      }
    }

    /*
     * A verified fix of a telemetry leak is watched after, about hourly,
     * for the leak coming back (#10368): with the time this run has left.
     */
    if (isFirstCheckOfTheHour(run.now)) {
      await TelemetryLeakFixWatch.watchVerifiedFixes(run);
    }
  }

  /*
   * The merged pull requests people linked to Data Security issues whose
   * production check is not decided yet (#10831), the longest-waiting
   * first.
   */
  public static async readLinkedFixesToVerify(): Promise<
    Array<DataSecurityIssuePullRequest>
  > {
    return await DataSecurityIssuePullRequestService.findBy({
      query: {
        pullRequestState: PullRequestState.Merged,
        productionStatus: QueryHelper.any([
          FixProductionStatus.AwaitingDeploy,
          FixProductionStatus.Watching,
        ]),
      } as never,
      select: FixProductionVerifier.linkedFixSelect(),
      sort: { productionStatusAt: SortOrder.Ascending } as never,
      limit: LIMIT_MAX,
      skip: 0,
      props: { isRoot: true },
    });
  }

  // One fix's check, by what its recipe is watched for.
  public static async verifyFix(
    fix: FollowedFix,
    run: VerifierRun,
  ): Promise<void> {
    const check: FixProductionCheck | undefined =
      FixProductionCheckHelper.fromDatabaseValue(fix.productionCheck);

    // A person's own fix of an issue: a leak in code, or a store's configuration.
    if (isLinkedFix(fix)) {
      try {
        await FixProductionVerifier.verifyLinkedFix(fix, run, check);
      } finally {
        /*
         * What the check wrote - its deploy, its verdict - shows on the
         * issue's page now, the issue resolved first (#11290).
         */
        await DataSecurityLinkedFixLive.announceIfWritten(fix);
      }
      return;
    }

    if (
      fix.productionBaseline?.externalWatch?.mode ===
      ExternalPullRequestWatchMode.DeployGuardrail
    ) {
      return FixProductionVerifier.verifyExternalDeployGuardrail(fix, run);
    }

    switch (check) {
      case FixProductionCheck.Exception:
        return FixProductionVerifier.verifyExceptionFix(fix, run);
      case FixProductionCheck.Performance:
        return PerformanceFixWatch.verify(fix, run);
      case FixProductionCheck.Recurrence:
        return RecurrenceFixWatch.verify(fix, run);
      case FixProductionCheck.Telemetry:
        return TelemetryFixWatch.verify(fix, run);
      case FixProductionCheck.TelemetryLeak:
        return TelemetryLeakFixWatch.verify(fix, run);
      case FixProductionCheck.StoreConfiguration:
        return StoreConfigurationFixWatch.verify(fix, run);
      case FixProductionCheck.Profile:
        return ProfileFixWatch.verify(fix, run);
      case FixProductionCheck.LogPattern:
        return LogFixWatch.verify(fix, run);
      case FixProductionCheck.MetricHealth:
        return MetricFixWatch.verify(fix, run);
      case FixProductionCheck.RumUx:
        return RumUxFixWatch.verify(fix, run);
      case FixProductionCheck.CostOptimization:
        return CostOptimizationFixWatch.verify(fix, run);
      case FixProductionCheck.LlmQuality:
        return LlmQualityFixWatch.verify(fix, run);
      default:
        // A check a newer server wrote: left for that server.
        logger.debug(
          `Fix verification: fix pull request ${fix.id?.toString()} is watched with a check this server does not know (${String(fix.productionCheck)}).`,
        );
    }
  }

  // A linked fix's check, by its recipe: a leak in code, or a store's configuration.
  private static async verifyLinkedFix(
    fix: DataSecurityIssuePullRequest,
    run: VerifierRun,
    check: FixProductionCheck | undefined,
  ): Promise<void> {
    switch (check) {
      case FixProductionCheck.TelemetryLeak:
        return TelemetryLeakFixWatch.verify(fix, run);
      case FixProductionCheck.StoreConfiguration:
        return StoreConfigurationFixWatch.verify(fix, run);
      case FixProductionCheck.Profile:
        return ProfileFixWatch.verify(fix, run);
      case FixProductionCheck.LogPattern:
        return LogFixWatch.verify(fix, run);
      case FixProductionCheck.MetricHealth:
        return MetricFixWatch.verify(fix, run);
      case FixProductionCheck.RumUx:
        return RumUxFixWatch.verify(fix, run);
      default:
        logger.debug(
          `Fix verification: linked fix pull request ${fix.id?.toString()} has no check this server follows (${String(fix.productionCheck)}).`,
        );
        return;
    }
  }

  // An exception fix's check: find its deploy, then watch its exception (or failing operation / missing stack trace insight).
  public static async verifyExceptionFix(
    fix: AIAgentTaskPullRequest,
    run: VerifierRun,
  ): Promise<void> {
    if (fix.productionBaseline?.operationFailure) {
      return FixProductionVerifier.verifyOperationFailureFix(fix, run);
    }

    if (fix.productionBaseline?.missingStackTrace) {
      return FixProductionVerifier.verifyMissingStackTraceFix(fix, run);
    }

    const aiRun: AIRun | null = await FixProductionVerifier.readRun(fix);
    const externalWatch: ExternalPullRequestWatchMetadata | undefined =
      fix.productionBaseline?.externalWatch;

    const insightId: ObjectID | undefined =
      aiRun?.triggeredByAiInsightId ||
      (!aiRun &&
      externalWatch?.targetInsightId &&
      ObjectID.isValidUUID(externalWatch.targetInsightId)
        ? new ObjectID(externalWatch.targetInsightId)
        : undefined);

    let exceptionId: ObjectID | undefined =
      aiRun?.triggeredByTelemetryExceptionId ||
      (!aiRun &&
      externalWatch?.targetExceptionId &&
      ObjectID.isValidUUID(externalWatch.targetExceptionId)
        ? new ObjectID(externalWatch.targetExceptionId)
        : undefined);

    if (!exceptionId && insightId) {
      const insight: AIInsight | null = await AIInsightService.findOneBy({
        query: {
          _id: insightId.toString(),
          projectId: fix.projectId!,
        },
        select: {
          _id: true,
          insightType: true,
          telemetryServiceId: true,
          telemetryExceptionId: true,
          serviceName: true,
          evidence: true,
        },
        props: { isRoot: true },
      });

      if (insight?.insightType === AIInsightType.TraceFailingOperation) {
        return FixProductionVerifier.verifyOperationFailureFix(
          fix,
          run,
          insight,
        );
      }

      if (insight?.insightType === AIInsightType.ExceptionMissingStackTrace) {
        return FixProductionVerifier.verifyMissingStackTraceFix(
          fix,
          run,
          insight,
        );
      }

      if (insight?.telemetryExceptionId) {
        exceptionId = insight.telemetryExceptionId;
      }
    }

    const exception: TelemetryException | null = exceptionId
      ? await TelemetryExceptionService.findOneBy({
          query: {
            _id: exceptionId.toString(),
            projectId: fix.projectId!,
          },
          select: {
            _id: true,
            projectId: true,
            fingerprint: true,
            primaryEntityId: true,
            isResolved: true,
          },
          props: { isRoot: true },
        })
      : !aiRun && externalWatch?.targetExceptionFingerprint
        ? await TelemetryExceptionService.findOneBy({
            query: {
              fingerprint: externalWatch.targetExceptionFingerprint,
              projectId: fix.projectId!,
            },
            select: {
              _id: true,
              projectId: true,
              fingerprint: true,
              primaryEntityId: true,
              isResolved: true,
            },
            props: { isRoot: true },
          })
        : null;

    if (!exception || !exception.fingerprint) {
      await FixProductionVerifier.settle(fix, run, {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The exception this fix was opened for no longer exists, so it cannot be watched.",
      });
      return;
    }

    const watchServiceId: ObjectID | undefined =
      exception.primaryEntityId ||
      (!aiRun &&
      externalWatch?.targetServiceId &&
      ObjectID.isValidUUID(externalWatch.targetServiceId)
        ? new ObjectID(externalWatch.targetServiceId)
        : undefined);

    const mergedAt: Date = FixProductionVerifier.mergedAtOf(fix, run);

    const shipped: ShippedFix | null = await FixProductionVerifier.awaitDeploy({
      fix,
      run,
      serviceId: watchServiceId,
      mergedAt,
    });

    if (!shipped) {
      return;
    }

    /*
     * Its occurrences, and those of the exceptions merged into it, which
     * count on it (TelemetryExceptionService.getGroupFingerprints): a
     * duplicate merged in that the fix did not stop is not fixed.
     */
    const fingerprints: Array<string> =
      await TelemetryExceptionService.getGroupFingerprintsOf({
        projectId: exception.projectId!,
        exception: {
          id: exception.id?.toString() || exception._id?.toString() || "",
          fingerprint: exception.fingerprint,
        },
      });

    const [occurrencesSinceDeploy, baselineOccurrences]: [number, number] =
      await Promise.all([
        FixProductionVerifier.countOccurrencesSinceDeploy({
          exception,
          fingerprints,
          deployedAt: shipped.deployedAt,
          deployedVersion: shipped.deployedVersion,
          now: run.now,
          ...(watchServiceId && !exception.primaryEntityId
            ? { serviceId: watchServiceId }
            : {}),
        }),
        FixProductionVerifier.countOccurrences({
          exception,
          fingerprints,
          start: OneUptimeDate.addRemoveDurationInDays(
            mergedAt,
            -FIX_PRODUCTION_THRESHOLDS.baselineDays,
          ),
          end: mergedAt,
        }),
      ]);

    const targetVerdict: FixProductionVerdict = decideWatchVerdict({
      deployedAt: shipped.deployedAt,
      now: run.now,
      occurrencesSinceDeploy,
      baselineOccurrences,
      // The same words every check, so an unchanged watch writes nothing.
      deployLabel: FixProductionVerifier.deployLabelOf(shipped),
    });

    const verdict: FixProductionVerdict =
      await FixProductionSideEffectGuard.guardVerdict({
        verdict: targetVerdict,
        projectId: fix.projectId!,
        serviceId: watchServiceId,
        shipped,
        now: run.now,
        excludeExceptionFingerprints: fingerprints,
      });

    await FixProductionVerifier.settle(
      fix,
      run,
      verdict,
      shipped.isNew ? shipped : undefined,
    );

    if (verdict.status === FixProductionStatus.Verified) {
      await FixProductionVerifier.markException(exception, true, run.now);
      if (insightId) {
        await FixProductionVerifier.markInsight({
          fix,
          insightId,
          status: verdict.status,
        });
      }
    } else if (verdict.status === FixProductionStatus.Regressed) {
      await FixProductionVerifier.markException(exception, false, run.now);
      if (insightId) {
        await FixProductionVerifier.markInsight({
          fix,
          insightId,
          status: verdict.status,
        });
      }
    }
  }

  /*
   * General deploy-guardrail watch for externally registered pull requests
   * (Issue #13203): waits for a deploy containing the PR's merge commit, then
   * watches service-wide error rate, p99 latency, exception rate, new
   * exception types, and SLO error-budget burn rate via
   * FixProductionSideEffectGuard until either a regression is caught or the
   * watch window passes cleanly.
   */
  public static async verifyExternalDeployGuardrail(
    fix: AIAgentTaskPullRequest,
    run: VerifierRun,
  ): Promise<void> {
    const externalWatch: ExternalPullRequestWatchMetadata | undefined =
      fix.productionBaseline?.externalWatch;
    const serviceId: ObjectID | undefined =
      externalWatch?.targetServiceId &&
      ObjectID.isValidUUID(externalWatch.targetServiceId)
        ? new ObjectID(externalWatch.targetServiceId)
        : undefined;
    const monitorIds: Array<ObjectID> = (externalWatch?.targetMonitorIds || [])
      .filter((id: string): boolean => {
        return ObjectID.isValidUUID(id);
      })
      .map((id: string): ObjectID => {
        return new ObjectID(id);
      });

    if (!serviceId && monitorIds.length === 0) {
      await FixProductionVerifier.settle(fix, run, {
        status: FixProductionStatus.Unverifiable,
        summary:
          "This watched pull request names no service or monitor scope for deploy guardrail verification.",
      });
      return;
    }

    const mergedAt: Date = FixProductionVerifier.mergedAtOf(fix, run);
    const shipped: ShippedFix | null = await FixProductionVerifier.awaitDeploy({
      fix,
      run,
      serviceId,
      mergedAt,
    });

    if (!shipped) {
      return;
    }

    const deployLabel: string = FixProductionVerifier.deployLabelOf(shipped);
    const watchHours: number =
      typeof externalWatch?.guardrailWatchHours === "number" &&
      Number.isFinite(externalWatch.guardrailWatchHours)
        ? Math.max(
            1,
            Math.min(168, Math.round(externalWatch.guardrailWatchHours)),
          )
        : FIX_PRODUCTION_THRESHOLDS.minWatchHours;
    const watched: number = watchedMilliseconds({
      deployedAt: shipped.deployedAt,
      now: run.now,
      rolloutGraceMinutes: FIX_PRODUCTION_THRESHOLDS.rolloutGraceMinutes,
    });
    const minWatchMs: number = watchHours * HOUR_IN_MS;
    const minProbeMs: number =
      CHANGE_IMPACT_THRESHOLDS.minAfterWindowMinutes * 60 * 1000;

    let verdict: FixProductionVerdict;

    if (watched >= minWatchMs) {
      const candidate: FixProductionVerdict = {
        status: FixProductionStatus.Verified,
        summary: `No service-wide error, latency, exception, or SLO regression detected in the ${describeDuration(
          watched,
        )} since ${deployLabel} shipped this pull request.`,
      };

      verdict = await FixProductionSideEffectGuard.guardVerdict({
        verdict: candidate,
        projectId: fix.projectId!,
        serviceId,
        monitorIds: monitorIds.length > 0 ? monitorIds : undefined,
        shipped,
        now: run.now,
      });
    } else {
      let earlyRegression: GuardedFixProductionVerdict | null = null;

      if (watched >= minProbeMs) {
        const probe: GuardedFixProductionVerdict =
          await FixProductionSideEffectGuard.guardVerdict({
            verdict: {
              status: FixProductionStatus.Verified,
              summary: "",
            },
            projectId: fix.projectId!,
            serviceId,
            monitorIds: monitorIds.length > 0 ? monitorIds : undefined,
            shipped,
            now: run.now,
          });

        if (probe.status === FixProductionStatus.Regressed) {
          earlyRegression = probe;
        }
      }

      verdict = earlyRegression || {
        status: FixProductionStatus.Watching,
        summary: `${capitalize(
          deployLabel,
        )} shipped this pull request; watching service-wide error rate, latency, exceptions, and SLO burn for ${describeDuration(
          minWatchMs,
        )}.`,
      };
    }

    await FixProductionVerifier.settle(
      fix,
      run,
      verdict,
      shipped.isNew ? shipped : undefined,
    );
  }

  // Watches a TraceFailingOperation fix by comparing operation span failure rates before merge vs after deploy.
  private static async verifyOperationFailureFix(
    fix: AIAgentTaskPullRequest,
    run: VerifierRun,
    insight?: AIInsight,
  ): Promise<void> {
    const mergedAt: Date = FixProductionVerifier.mergedAtOf(fix, run);
    let baseline: OperationFailureFixBaseline | undefined =
      fix.productionBaseline?.operationFailure;

    if (!baseline) {
      const trace: TraceInsightEvidence | undefined = insight?.evidence?.trace;
      const serviceId: ObjectID | undefined =
        insight?.telemetryServiceId ||
        (trace?.serviceId && ObjectID.isValidUUID(trace.serviceId)
          ? new ObjectID(trace.serviceId)
          : undefined);
      const spanName: string | undefined = trace?.operationName || undefined;

      if (!insight?.id || !serviceId || !spanName) {
        await FixProductionVerifier.settle(fix, run, {
          status: FixProductionStatus.Unverifiable,
          summary:
            "The failing operation insight names no service or operation to watch in production.",
        });
        return;
      }

      const from: Date = OneUptimeDate.addRemoveDurationInDays(
        mergedAt,
        -OPERATION_FAILURE_FIX_THRESHOLDS.baselineDays,
      );
      const measure: OperationFailureMeasure | null =
        await FixProductionVerifier.readOrSettle({
          fix,
          run,
          isOver: Boolean(decideDeployWait({ mergedAt, now: run.now })),
          summary:
            "The operation's spans in the week before the merge could not be read in the 14 days after the fix merged, so whether failures fell cannot be told.",
          read: (): Promise<OperationFailureMeasure> => {
            return FixProductionTelemetry.measureOperationFailure({
              projectId: fix.projectId!,
              serviceId,
              spanName,
              from,
              to: mergedAt,
            });
          },
        });

      if (!measure) {
        return;
      }

      baseline = {
        serviceId: serviceId.toString(),
        spanName,
        insightId: insight.id.toString(),
        spanCount: measure.spanCount,
        failedSpanCount: measure.failedSpanCount,
        from: from.toISOString(),
        to: mergedAt.toISOString(),
      };

      await FixProductionVerifier.saveBaseline(fix, {
        operationFailure: baseline,
      });

      const thin: FixProductionVerdict | null = decideOperationFailureBaseline({
        baseline: measure,
        operationName: spanName,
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
      rolloutGraceMinutes: OPERATION_FAILURE_FIX_THRESHOLDS.rolloutGraceMinutes,
    });
    const hasRunADay: boolean =
      watched >= OPERATION_FAILURE_FIX_THRESHOLDS.minWatchHours * HOUR_IN_MS;

    if (
      hasRunADay &&
      !shipped.isNew &&
      !isMeasureDue({
        watchedMs: watched,
        minWatchHours: OPERATION_FAILURE_FIX_THRESHOLDS.minWatchHours,
        maxWatchDays: OPERATION_FAILURE_FIX_THRESHOLDS.maxWatchDays,
      })
    ) {
      return;
    }

    let sinceDeploy: OperationFailureMeasure | null = null;

    if (hasRunADay) {
      const measured: OperationFailureFixBaseline = baseline;

      sinceDeploy = await FixProductionVerifier.readOrSettle({
        fix,
        run,
        isOver:
          watched >=
          OPERATION_FAILURE_FIX_THRESHOLDS.maxWatchDays * 24 * HOUR_IN_MS,
        summary:
          "The operation's spans since the deploy could not be read before the watch ended, so whether failures fell cannot be told.",
        read: async (): Promise<OperationFailureMeasure> => {
          const version: string | undefined =
            await FixProductionVerifier.versionToRead({
              projectId: fix.projectId!,
              serviceId,
              shipped,
              now: run.now,
            });

          return FixProductionTelemetry.measureOperationFailure({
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

    const targetVerdict: FixProductionVerdict = decideOperationFailureVerdict({
      deployedAt: shipped.deployedAt,
      now: run.now,
      baseline: {
        spanCount: baseline.spanCount,
        failedSpanCount: baseline.failedSpanCount,
      },
      sinceDeploy,
      deployLabel: FixProductionVerifier.deployLabelOf(shipped),
      operationName: baseline.spanName,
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

  // Watches an ExceptionMissingStackTrace fix by checking whether the service's exceptions carry stack traces after deploy.
  private static async verifyMissingStackTraceFix(
    fix: AIAgentTaskPullRequest,
    run: VerifierRun,
    insight?: AIInsight,
  ): Promise<void> {
    const mergedAt: Date = FixProductionVerifier.mergedAtOf(fix, run);
    let baseline: MissingStackTraceFixBaseline | undefined =
      fix.productionBaseline?.missingStackTrace;

    if (!baseline) {
      const evidence: ExceptionStackTraceInsightEvidence | undefined =
        insight?.evidence?.exceptionStackTrace;
      const serviceId: ObjectID | undefined =
        insight?.telemetryServiceId ||
        (evidence?.serviceId && ObjectID.isValidUUID(evidence.serviceId)
          ? new ObjectID(evidence.serviceId)
          : undefined);

      if (!insight?.id || !serviceId) {
        await FixProductionVerifier.settle(fix, run, {
          status: FixProductionStatus.Unverifiable,
          summary:
            "The missing stack trace insight names no service to watch in production.",
        });
        return;
      }

      const from: Date = OneUptimeDate.addRemoveDurationInDays(
        mergedAt,
        -MISSING_STACK_TRACE_FIX_THRESHOLDS.baselineDays,
      );
      const measure: MissingStackTraceMeasure | null =
        await FixProductionVerifier.readOrSettle({
          fix,
          run,
          isOver: Boolean(decideDeployWait({ mergedAt, now: run.now })),
          summary:
            "The service's exceptions in the week before the merge could not be read in the 14 days after the fix merged, so stack trace coverage cannot be told.",
          read: (): Promise<MissingStackTraceMeasure> => {
            return FixProductionTelemetry.measureServiceStackTraces({
              projectId: fix.projectId!,
              serviceId,
              from,
              to: mergedAt,
            });
          },
        });

      if (!measure) {
        return;
      }

      baseline = {
        serviceId: serviceId.toString(),
        insightId: insight.id.toString(),
        totalCount: measure.totalCount,
        withStackTraceCount: measure.withStackTraceCount,
        from: from.toISOString(),
        to: mergedAt.toISOString(),
      };

      await FixProductionVerifier.saveBaseline(fix, {
        missingStackTrace: baseline,
      });

      const thin: FixProductionVerdict | null = decideMissingStackTraceBaseline(
        {
          baseline: measure,
          serviceLabel: insight.serviceName
            ? quoteName(insight.serviceName)
            : "the service",
        },
      );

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
      rolloutGraceMinutes:
        MISSING_STACK_TRACE_FIX_THRESHOLDS.rolloutGraceMinutes,
    });
    const hasRunADay: boolean =
      watched >= MISSING_STACK_TRACE_FIX_THRESHOLDS.minWatchHours * HOUR_IN_MS;

    if (
      hasRunADay &&
      !shipped.isNew &&
      !isMeasureDue({
        watchedMs: watched,
        minWatchHours: MISSING_STACK_TRACE_FIX_THRESHOLDS.minWatchHours,
        maxWatchDays: MISSING_STACK_TRACE_FIX_THRESHOLDS.maxWatchDays,
      })
    ) {
      return;
    }

    let sinceDeploy: MissingStackTraceMeasure | null = null;

    if (hasRunADay) {
      sinceDeploy = await FixProductionVerifier.readOrSettle({
        fix,
        run,
        isOver:
          watched >=
          MISSING_STACK_TRACE_FIX_THRESHOLDS.maxWatchDays * 24 * HOUR_IN_MS,
        summary:
          "The service's exceptions since the deploy could not be read before the watch ended, so whether stack traces now arrive cannot be told.",
        read: async (): Promise<MissingStackTraceMeasure> => {
          const version: string | undefined =
            await FixProductionVerifier.versionToRead({
              projectId: fix.projectId!,
              serviceId,
              shipped,
              now: run.now,
            });

          return FixProductionTelemetry.measureServiceStackTraces({
            projectId: fix.projectId!,
            serviceId,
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

    const service: Service | null = await ServiceService.findOneBy({
      query: {
        _id: baseline.serviceId,
        projectId: fix.projectId!,
      },
      select: { _id: true, name: true },
      props: { isRoot: true },
    });

    const targetVerdict: FixProductionVerdict = decideMissingStackTraceVerdict({
      deployedAt: shipped.deployedAt,
      now: run.now,
      baseline: {
        totalCount: baseline.totalCount,
        withStackTraceCount: baseline.withStackTraceCount,
      },
      sinceDeploy,
      deployLabel: FixProductionVerifier.deployLabelOf(shipped),
      serviceLabel: service?.name ? quoteName(service.name) : "the service",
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

  // When the fix merged: GitHub's time, else when its watch started.
  public static mergedAtOf(fix: FollowedFix, run: VerifierRun): Date {
    return fix.mergedAt
      ? new Date(fix.mergedAt)
      : fix.productionStatusAt
        ? new Date(fix.productionStatusAt)
        : new Date(fix.createdAt || run.now);
  }

  /*
   * The deploy that shipped the fix: the one its row records once it is
   * watched, else the first recorded deploy since the merge that contains
   * it. Null while there is none - and when none did in time, or GitHub
   * never said which commit the pull request merged as, the fix is settled
   * Unverifiable on the way.
   */
  public static async awaitDeploy(data: {
    fix: FollowedFix;
    run: VerifierRun;
    // The service whose deploys ship it; none reads every change of the project.
    serviceId?: ObjectID | undefined;
    mergedAt: Date;
  }): Promise<ShippedFix | null> {
    const fix: FollowedFix = data.fix;

    if (
      fix.productionStatus === FixProductionStatus.Watching &&
      fix.deployedAt
    ) {
      return {
        deployedAt: new Date(fix.deployedAt),
        deployedVersion: fix.deployedVersion || undefined,
        deployedCommitSha: fix.deployedCommitSha || undefined,
        isNew: false,
      };
    }

    if (!fix.mergeCommitSha) {
      await FixProductionVerifier.settle(fix, data.run, {
        status: FixProductionStatus.Unverifiable,
        summary:
          "GitHub did not say which commit the pull request merged as, so no deploy can be matched to the fix.",
      });
      return null;
    }

    const deploy: FixDeploy | null =
      await FixProductionVerifier.findDeployContainingFix({
        fix,
        serviceId: data.serviceId,
        mergedAt: data.mergedAt,
        run: data.run,
      });

    if (!deploy) {
      const waited: FixProductionVerdict | null = decideDeployWait({
        mergedAt: data.mergedAt,
        now: data.run.now,
      });

      if (waited) {
        await FixProductionVerifier.settle(fix, data.run, waited);
      }
      return null;
    }

    return {
      deployedAt: deploy.time,
      deployedVersion: deploy.version,
      deployedCommitSha: deploy.commitSha,
      isNew: true,
    };
  }

  // "version 2.3.2", "commit 1a2b3c4": the same words on every check.
  public static deployLabelOf(shipped: ShippedFix): string {
    return describeDeploy({
      version: shipped.deployedVersion,
      commitSha: shipped.deployedCommitSha,
    });
  }

  /*
   * The version to read a deployed fix's telemetry by: the deploy's, once
   * the service's own telemetry names it - else none, and the fix is read
   * from the rollout grace on (sinceDeployWindowStart).
   */
  public static async versionToRead(data: {
    projectId: ObjectID;
    serviceId?: ObjectID | undefined;
    shipped: ShippedFix;
    now: Date;
  }): Promise<string | undefined> {
    if (!data.shipped.deployedVersion || !data.serviceId) {
      return undefined;
    }

    return (await FixProductionTelemetry.reportsVersion({
      projectId: data.projectId,
      serviceId: data.serviceId,
      version: data.shipped.deployedVersion,
      from: data.shipped.deployedAt,
      to: data.now,
    }))
      ? data.shipped.deployedVersion
      : undefined;
  }

  /*
   * Where the deployed fix's telemetry starts: the deploy, when it is read
   * by its version; else the end of the rollout grace, so old pods still
   * draining do not count.
   */
  public static sinceDeployWindowStart(data: {
    shipped: ShippedFix;
    version?: string | undefined;
  }): Date {
    return data.version
      ? data.shipped.deployedAt
      : OneUptimeDate.addRemoveMinutes(
          data.shipped.deployedAt,
          FIX_PRODUCTION_THRESHOLDS.rolloutGraceMinutes,
        );
  }

  /*
   * The run that opened the fix, held to the fix's project: its recipe, what
   * started it, and its context. A reply turn without triggeredByAiInsightId
   * inherits the insight from its Code task's first turn in the same project.
   */
  public static async readRun(
    fix: AIAgentTaskPullRequest,
  ): Promise<AIRun | null> {
    if (!fix.aiRunId) {
      return null;
    }

    const aiRun: AIRun | null = await AIRunService.findOneById({
      id: fix.aiRunId,
      select: {
        _id: true,
        projectId: true,
        codeFixTaskType: true,
        codeTaskId: true,
        taskContext: true,
        triggeredByIncidentId: true,
        triggeredByAlertId: true,
        triggeredByAiInsightId: true,
        triggeredByTelemetryExceptionId: true,
      },
      props: { isRoot: true },
    });

    if (
      !aiRun ||
      (aiRun.projectId &&
        fix.projectId &&
        aiRun.projectId.toString() !== fix.projectId.toString())
    ) {
      return null;
    }

    const runId: string = aiRun.id?.toString() || String(aiRun._id || "");

    if (
      !aiRun.triggeredByAiInsightId &&
      aiRun.codeTaskId &&
      fix.projectId &&
      aiRun.codeTaskId.toString() !== runId
    ) {
      const firstTurn: AIRun | null = await AIRunService.findOneBy({
        query: {
          _id: aiRun.codeTaskId.toString(),
          projectId: fix.projectId,
        },
        select: {
          _id: true,
          triggeredByAiInsightId: true,
        },
        props: { isRoot: true },
      });

      if (firstTurn?.triggeredByAiInsightId) {
        aiRun.triggeredByAiInsightId = firstTurn.triggeredByAiInsightId;
      }
    }

    return aiRun;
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
    try {
      const insight: AIInsight | null = await AIInsightService.findOneBy({
        query: {
          _id: data.insightId.toString(),
          projectId: data.fix.projectId!,
        },
        select: { _id: true, status: true },
        props: { isRoot: true },
      });

      if (!insight?.id || insight.status === AIInsightStatus.Dismissed) {
        return;
      }

      const next: AIInsightStatus | null =
        data.status === FixProductionStatus.Verified
          ? insight.status === AIInsightStatus.Resolved
            ? null
            : AIInsightStatus.Resolved
          : insight.status === AIInsightStatus.ActionRequired
            ? null
            : AIInsightStatus.ActionRequired;

      if (!next) {
        return;
      }

      await AIInsightService.updateOneById({
        id: insight.id,
        data: { status: next },
        props: { isRoot: true },
      });
    } catch (error) {
      logger.error(
        `Fix verification: could not update insight ${data.insightId.toString()} after fix pull request ${data.fix.id?.toString()} was decided: ${error}`,
      );
    }
  }

  // What the check measured before the merge, kept for every later check.
  public static async saveBaseline(
    fix: FollowedFix,
    baseline: FixProductionBaseline,
  ): Promise<void> {
    const existing: FixProductionBaseline | undefined = fix.productionBaseline;
    const preserved: FixProductionBaseline = {};

    if (existing?.reproduction && !baseline.reproduction) {
      preserved.reproduction = existing.reproduction;
    }

    if (existing?.externalWatch && !baseline.externalWatch) {
      preserved.externalWatch = existing.externalWatch;
    }

    if (existing?.verdictComment && !baseline.verdictComment) {
      preserved.verdictComment = existing.verdictComment;
    }

    if (existing?.revert && !baseline.revert) {
      preserved.revert = existing.revert;
    }

    if (existing?.round2FollowUp && !baseline.round2FollowUp) {
      preserved.round2FollowUp = existing.round2FollowUp;
    }

    const mergedBaseline: FixProductionBaseline =
      Object.keys(preserved).length > 0
        ? {
            ...preserved,
            ...baseline,
          }
        : baseline;

    await FixProductionVerifier.writeFix(fix, {
      productionBaseline: mergedBaseline,
    });

    fix.productionBaseline = mergedBaseline;
  }

  /*
   * Writes a followed fix's production columns on its own table: OneUptime
   * AI's pull request, or the link a person made (written as OneUptime's,
   * without the hooks a person's change runs).
   */
  public static async writeFix(
    fix: FollowedFix,
    data: Record<string, unknown>,
  ): Promise<void> {
    if (isLinkedFix(fix)) {
      await DataSecurityIssuePullRequestService.updateColumnsByIdWithoutHooks({
        id: fix.id!,
        data: data as never,
      });

      // Shown on the issue's page once the check holding it is done (#11290).
      DataSecurityLinkedFixLive.noteProductionWrite({
        fix,
        columns: Object.keys(data),
      });
      return;
    }

    await AIAgentTaskPullRequestService.updateOneById({
      id: fix.id!,
      data: data as never,
      props: { isRoot: true },
    });
  }

  /*
   * A read a check depends on, that may fail - a telemetry query out of
   * time, say. While there is time left the failure is thrown, and the fix
   * is checked again next time; once the time to tell is over (isOver),
   * the fix is settled Unverifiable instead of being retried for good.
   */
  public static async readOrSettle<T>(data: {
    fix: FollowedFix;
    run: VerifierRun;
    isOver: boolean;
    // Why it cannot be told, when it is over.
    summary: string;
    read: () => Promise<T>;
  }): Promise<T | null> {
    try {
      return await data.read();
    } catch (error) {
      if (!data.isOver) {
        throw error;
      }

      logger.debug(
        `Fix verification: fix pull request ${data.fix.id?.toString()} could not be read in time, and is not verified: ${error}`,
      );
      await FixProductionVerifier.settle(data.fix, data.run, {
        status: FixProductionStatus.Unverifiable,
        summary: data.summary,
      });
      return null;
    }
  }

  /*
   * The first deploy of the fix's service (or a deploy of the whole
   * project) recorded since the merge that contains the fix's commit.
   */
  public static async findDeployContainingFix(data: {
    fix: FixCommitSource;
    // None reads every change of the project.
    serviceId?: ObjectID | undefined;
    mergedAt: Date;
    run: VerifierRun;
  }): Promise<FixDeploy | null> {
    const fixCommitSha: string = data.fix.mergeCommitSha!;
    const repository: GitHubRepositoryName | null =
      FixProductionVerifier.repositoryOf(data.fix);

    const rows: Array<ChangeEvent> =
      await FixProductionVerifier.readChangesSinceMerge({
        projectId: data.fix.projectId!,
        serviceId: data.serviceId,
        mergedAt: data.mergedAt,
        now: data.run.now,
      });

    let gitHubCompares: number = 0;

    for (const row of rows) {
      const fields: ChangeEventFields = readChangeEventFields(
        (row.attributes as Dictionary<unknown>) || {},
      );

      if (
        !fields.commitSha ||
        !GitHubCommits.isCommitSha(fields.commitSha) ||
        OWN_CHANGE_SOURCES.includes(fields.source || "") ||
        !FixProductionVerifier.isSameRepository(
          repository,
          fields.repositoryUrl,
        )
      ) {
        continue;
      }

      const deploy: FixDeploy = {
        changeId: row._id?.toString() || "",
        time: new Date(row.time!),
        // Held to its column's length.
        version: fields.version?.slice(0, MAX_DEPLOYED_VERSION_LENGTH),
        commitSha: fields.commitSha,
      };

      if (
        deployContainsFix({
          deployCommitSha: deploy.commitSha,
          fixCommitSha,
        })
      ) {
        return deploy;
      }

      if (!repository) {
        continue;
      }

      const key: string = FixProductionVerifier.compareKey({
        fix: data.fix,
        repository,
        fixCommitSha,
        deployCommitSha: deploy.commitSha,
      });
      let compareStatus: string | undefined =
        FixProductionVerifier.knownCompare(key);

      if (compareStatus === undefined) {
        if (
          gitHubCompares >= MAX_GITHUB_COMPARES_PER_FIX ||
          data.run.failedCompares.has(key)
        ) {
          continue;
        }

        gitHubCompares++;
        compareStatus = await FixProductionVerifier.compare({
          fix: data.fix,
          repository,
          fixCommitSha,
          deployCommitSha: deploy.commitSha,
          key,
          run: data.run,
        });
      }

      if (
        deployContainsFix({
          deployCommitSha: deploy.commitSha,
          fixCommitSha,
          compareStatus,
        })
      ) {
        return deploy;
      }
    }

    return null;
  }

  /*
   * Occurrences of the exception in the deployed fix: in its version when
   * the deploy reported one the service's telemetry names too - so old pods
   * still draining do not count - and otherwise from the rollout grace after
   * it on. A version the telemetry never names (a pipeline's "2.3.2" beside
   * an SDK's "v2.3.2", or none at all) would find no occurrence, and verify
   * a fix that never stopped the exception.
   */
  public static async countOccurrencesSinceDeploy(data: {
    exception: TelemetryException;
    // Its group's (getGroupFingerprints); left out, its own alone.
    fingerprints?: Array<string> | undefined;
    deployedAt: Date;
    deployedVersion?: string | undefined;
    now: Date;
    serviceId?: ObjectID | undefined;
  }): Promise<number> {
    const version: string | undefined =
      await FixProductionVerifier.versionToRead({
        projectId: data.exception.projectId!,
        serviceId: data.serviceId || data.exception.primaryEntityId,
        shipped: {
          deployedAt: data.deployedAt,
          deployedVersion: data.deployedVersion,
          isNew: false,
        },
        now: data.now,
      });

    if (version) {
      return FixProductionVerifier.countOccurrences({
        exception: data.exception,
        fingerprints: data.fingerprints,
        start: data.deployedAt,
        end: data.now,
        release: version,
      });
    }

    return FixProductionVerifier.countOccurrences({
      exception: data.exception,
      fingerprints: data.fingerprints,
      start: OneUptimeDate.addRemoveMinutes(
        data.deployedAt,
        FIX_PRODUCTION_THRESHOLDS.rolloutGraceMinutes,
      ),
      end: data.now,
    });
  }

  // A compare answer remembered from an earlier check, if any.
  public static knownCompare(key: string): string | undefined {
    return knownCompares.get(key);
  }

  // Remembers a compare answer for good, forgetting the oldest past the cap.
  public static rememberCompare(key: string, status: string): void {
    knownCompares.set(key, status);

    if (knownCompares.size > MAX_KNOWN_COMPARES) {
      const oldest: string | undefined = knownCompares.oldestKey();

      if (oldest !== undefined) {
        knownCompares.delete(oldest);
      }
    }
  }

  // Forgets every compare answer, as a restarted worker would.
  public static forgetCompares(): void {
    knownCompares.clear();
  }

  /*
   * The changes recorded since the merge, oldest first: the fix's service's
   * and the whole project's, read apart so that a busy project's other
   * services cannot crowd the fix's deploy out of the read. A fix with no
   * service reads every change of the project. Only changes that name a
   * commit are read - the only ones a deploy of the fix can be - so a
   * cloud account's activity, project-wide and many, crowds nothing out.
   */
  private static async readChangesSinceMerge(data: {
    projectId: ObjectID;
    serviceId?: ObjectID | undefined;
    mergedAt: Date;
    now: Date;
  }): Promise<Array<ChangeEvent>> {
    const scopes: Array<Dictionary<ObjectID | IsNull>> = data.serviceId
      ? [{ primaryEntityId: data.serviceId }, { primaryEntityId: new IsNull() }]
      : [{}];

    const reads: Array<Array<ChangeEvent>> = await Promise.all(
      scopes.map(
        (scope: Dictionary<ObjectID | IsNull>): Promise<Array<ChangeEvent>> => {
          return ChangeEventService.findBy({
            query: {
              projectId: data.projectId,
              time: new InBetween(data.mergedAt, data.now),
              attributeKeys: new Includes([
                ...CHANGE_EVENT_FIELD_KEYS.commitSha,
              ]),
              ...scope,
            } as never,
            select: {
              _id: true,
              time: true,
              primaryEntityId: true,
              attributes: true,
            } as never,
            sort: { time: SortOrder.Ascending } as never,
            limit: MAX_CHANGES_READ,
            skip: 0,
            props: { isRoot: true },
          });
        },
      ),
    );

    return reads
      .flat()
      .filter((row: ChangeEvent): boolean => {
        return Boolean(row.time);
      })
      .sort((a: ChangeEvent, b: ChangeEvent): number => {
        return new Date(a.time!).getTime() - new Date(b.time!).getTime();
      });
  }

  private static async countOccurrences(data: {
    exception: TelemetryException;
    // Its group's (getGroupFingerprints); left out, its own alone.
    fingerprints?: Array<string> | undefined;
    start: Date;
    end: Date;
    release?: string | undefined;
  }): Promise<number> {
    if (data.end.getTime() <= data.start.getTime()) {
      return 0;
    }

    const count: PositiveNumber = await ExceptionInstanceService.countBy({
      query: {
        projectId: data.exception.projectId,
        fingerprint: getOccurrenceFingerprintQuery(
          data.fingerprints && data.fingerprints.length > 0
            ? data.fingerprints
            : [data.exception.fingerprint!],
        ),
        time: new InBetween(data.start, data.end),
        ...(data.release ? { release: data.release } : {}),
      } as never,
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: { isRoot: true },
    });

    return count.toNumber();
  }

  public static repositoryOf(
    fix: FixCommitSource,
  ): GitHubRepositoryName | null {
    const owner: string | undefined =
      fix.repoOrganizationName || fix.codeRepository?.organizationName;
    const name: string | undefined =
      fix.repoName || fix.codeRepository?.repositoryName;

    return owner && name ? { owner, name } : null;
  }

  // A deploy that names another repository is not a deploy of this fix.
  private static isSameRepository(
    repository: GitHubRepositoryName | null,
    repositoryUrl: string | undefined,
  ): boolean {
    if (!repository || !repositoryUrl) {
      return true;
    }

    const named: GitHubRepositoryName | null =
      GitHubCommits.parseRepositoryName(repositoryUrl);

    if (!named) {
      return true;
    }

    return (
      named.owner.toLowerCase() === repository.owner.toLowerCase() &&
      named.name.toLowerCase() === repository.name.toLowerCase()
    );
  }

  // The fix's own project, repository and commits: never shared between projects.
  private static compareKey(data: {
    fix: FixCommitSource;
    repository: GitHubRepositoryName;
    fixCommitSha: string;
    deployCommitSha: string;
  }): string {
    return `${data.fix.projectId?.toString()}:${data.repository.owner}/${data.repository.name}:${data.fixCommitSha}...${data.deployCommitSha}`.toLowerCase();
  }

  /*
   * GitHub's compare of the fix's commit with a deploy's - or, for a
   * repository on GitLab, Forgejo or Gitea, its server's (compareOnCodeHost).
   * An answer is remembered for good; a failure (no token, a rate limit,
   * the server down) is asked again next run.
   */
  private static async compare(data: {
    fix: FixCommitSource;
    repository: GitHubRepositoryName;
    fixCommitSha: string;
    deployCommitSha: string;
    key: string;
    run: VerifierRun;
  }): Promise<string | undefined> {
    if (
      CodeHost.readType(data.fix.codeRepository?.repositoryHostedAt) !==
      CodeRepositoryType.GitHub
    ) {
      return await FixProductionVerifier.compareOnCodeHost(data);
    }

    const token: string | null = await FixProductionVerifier.tokenFor(
      data.fix,
      data.run,
    );

    if (token) {
      try {
        const range: GitHubCommitRange = await GitHubCommits.compare({
          token,
          owner: data.repository.owner,
          repository: data.repository.name,
          base: data.fixCommitSha,
          head: data.deployCommitSha,
        });

        if (COMPARE_STATUSES.includes(range.status)) {
          FixProductionVerifier.rememberCompare(data.key, range.status);
          return range.status;
        }
      } catch (error) {
        if (
          error instanceof HTTPErrorResponse &&
          (error.statusCode === 404 || error.statusCode === 422)
        ) {
          // No such commit in the repository, or no history the two share.
          FixProductionVerifier.rememberCompare(data.key, "");
          return undefined;
        }

        logger.debug(
          `Fix verification: could not compare ${data.fixCommitSha} with ${data.deployCommitSha}: ${error}`,
        );
      }
    }

    data.run.failedCompares.add(data.key);
    return undefined;
  }

  /*
   * Whether a deploy contains the fix, asked of the fix's repository's own
   * server - GitLab, Forgejo or Gitea - through its connection, as GitHub's
   * compare is asked: "ahead" when it does, "diverged" when it does not
   * (behind or diverged, the fix is not in it either way), "" for a commit
   * the repository does not have. A plain Git server has no API to ask:
   * only a deploy of the fix's own commit counts there (deployContainsFix).
   */
  private static async compareOnCodeHost(data: {
    fix: FixCommitSource;
    fixCommitSha: string;
    deployCommitSha: string;
    key: string;
    run: VerifierRun;
  }): Promise<string | undefined> {
    const reader: CodeHostReader | null = await FixProductionVerifier.readerFor(
      data.fix,
      data.run,
    );

    if (reader && reader.canCompareCommits) {
      try {
        const contains: boolean = await reader.containsCommit({
          commit: data.fixCommitSha,
          containing: data.deployCommitSha,
        });
        const status: string = contains ? "ahead" : "diverged";

        FixProductionVerifier.rememberCompare(data.key, status);
        return status;
      } catch (error) {
        if (
          error instanceof CodeHostHttpError &&
          error.kind === CodeHostHttpErrorKind.NotFound
        ) {
          // No such commit in the repository, or no history the two share.
          FixProductionVerifier.rememberCompare(data.key, "");
          return undefined;
        }

        logger.debug(
          `Fix verification: could not compare ${data.fixCommitSha} with ${data.deployCommitSha} on the repository's server: ${error}`,
        );
      }
    }

    data.run.failedCompares.add(data.key);
    return undefined;
  }

  // The fix's repository's reader, read once a run.
  private static async readerFor(
    fix: FixCommitSource,
    run: VerifierRun,
  ): Promise<CodeHostReader | null> {
    const repository: CodeRepository | undefined = fix.codeRepository;
    const repositoryId: string | undefined = repository?.id?.toString();

    if (!repository || !repositoryId) {
      return null;
    }

    if (!run.readers) {
      run.readers = new Map<string, CodeHostReader | null>();
    }

    if (run.readers.has(repositoryId)) {
      return run.readers.get(repositoryId) || null;
    }

    let reader: CodeHostReader | null = null;

    try {
      reader = await CodeHostAccess.getReaderForRepository(repository);
    } catch (error) {
      logger.debug(
        `Fix verification: no reader for repository ${repositoryId}: ${error}`,
      );
    }

    run.readers.set(repositoryId, reader);
    return reader;
  }

  /*
   * A read-only token of the installation the fix's repository is bound
   * through - never one of another project's installation. It reads
   * commits (compares) and pull requests (a fix's diff).
   */
  public static async tokenFor(
    fix: FixCommitSource,
    run: VerifierRun,
  ): Promise<string | null> {
    const installationId: string | undefined =
      fix.codeRepository?.gitHubAppInstallationId;

    if (!installationId) {
      return null;
    }

    if (run.tokens.has(installationId)) {
      return run.tokens.get(installationId) || null;
    }

    let token: string | null = null;

    try {
      if (
        await GitHubInstallationBinding.isRepositoryInstallationBound({
          projectId: fix.codeRepository?.projectId,
          gitHubAppInstallationId: installationId,
        })
      ) {
        const minted: GitHubInstallationToken =
          await GitHubUtil.getInstallationAccessToken(installationId, {
            permissions: {
              contents: "read",
              metadata: "read",
              pull_requests: "read",
            },
          });
        token = minted.token;
      }
    } catch (error) {
      logger.debug(
        `Fix verification: no token for GitHub App installation ${installationId}: ${error}`,
      );
    }

    run.tokens.set(installationId, token);
    return token;
  }

  // Records a verdict on the fix; the status time moves only when the status does.
  public static async settle(
    fix: FollowedFix,
    run: VerifierRun,
    unfitVerdict: FixProductionVerdict,
    deploy?: {
      deployedAt: Date;
      deployedVersion?: string | undefined;
      deployedCommitSha?: string | undefined;
    },
  ): Promise<void> {
    // Held to its column, so a long name never fails the write.
    const verdict: FixProductionVerdict = fitVerdict(unfitVerdict);
    const statusChanged: boolean = fix.productionStatus !== verdict.status;

    if (
      !statusChanged &&
      fix.productionSummary === verdict.summary &&
      !deploy
    ) {
      return;
    }

    await FixProductionVerifier.writeFix(fix, {
      productionStatus: verdict.status,
      productionSummary: verdict.summary,
      ...(statusChanged ? { productionStatusAt: run.now } : {}),
      ...(deploy
        ? {
            deployedAt: deploy.deployedAt,
            ...(deploy.deployedVersion
              ? { deployedVersion: deploy.deployedVersion }
              : {}),
            ...(deploy.deployedCommitSha
              ? { deployedCommitSha: deploy.deployedCommitSha }
              : {}),
          }
        : {}),
    });

    fix.productionStatus = verdict.status;
    fix.productionSummary = verdict.summary;

    if (deploy) {
      fix.deployedAt = deploy.deployedAt;
      if (deploy.deployedVersion) {
        fix.deployedVersion = deploy.deployedVersion;
      }
      if (deploy.deployedCommitSha) {
        fix.deployedCommitSha = deploy.deployedCommitSha;
      }
    }

    /*
     * Close the outer verification-to-action loop on terminal Verified or
     * Regressed transitions for OneUptime AI fix pull requests (Issue #13180):
     * post a concise verdict comment back on the merged PR and, when opted in,
     * queue a bounded Round-2 code fix on Regressed. Best-effort: never throws.
     */
    if (
      !isLinkedFix(fix) &&
      statusChanged &&
      (verdict.status === FixProductionStatus.Verified ||
        verdict.status === FixProductionStatus.Regressed)
    ) {
      try {
        await FixRegressionFollowUp.onVerdictSettled({
          fix,
          verdict,
          deploy,
          now: run.now,
        });
      } catch (error) {
        logger.error(
          `Fix verification: follow-up handling failed for fix pull request ${fix.id?.toString()}: ${error}`,
        );
      }
    }

    /*
     * Capture a ProductionRegression lesson into repository PR learning memory
     * (Issue #13190) when a merged AI fix PR transitions to Regressed so
     * future runs avoid repeating the same mistake. Best-effort: never throws.
     */
    if (
      !isLinkedFix(fix) &&
      statusChanged &&
      verdict.status === FixProductionStatus.Regressed
    ) {
      try {
        await CodeRepositoryLessonStore.captureFromProductionRegression({
          fix,
          productionSummary: verdict.summary || fix.productionSummary || "",
          deployedVersion: deploy?.deployedVersion || fix.deployedVersion,
          deployedCommitSha: deploy?.deployedCommitSha || fix.deployedCommitSha,
          now: run.now,
        });
      } catch (error) {
        logger.error(
          `Fix verification: production regression lesson capture failed for fix pull request ${fix.id?.toString()}: ${error}`,
        );
      }

      /*
       * Immediately demote earned autonomy back to Level 2 for this
       * (project, repository, taskType) tuple on any Regressed verdict
       * (Issue #13221). Best-effort: never throws.
       */
      try {
        await AutoMergeEligibilityGate.recordRegressionDemotionForFix({
          fix,
          productionSummary: verdict.summary || fix.productionSummary || "",
          now: run.now,
        });
      } catch (error) {
        logger.error(
          `Fix verification: autonomy regression demotion failed for fix pull request ${fix.id?.toString()}: ${error}`,
        );
      }
    }

    /*
     * Stream live fix.verified / fix.regressed events to subscribed MCP SSE
     * clients and outbound agent webhooks (Issue #13204). Best-effort: never throws.
     */
    if (
      !isLinkedFix(fix) &&
      statusChanged &&
      fix.projectId &&
      (verdict.status === FixProductionStatus.Verified ||
        verdict.status === FixProductionStatus.Regressed)
    ) {
      void McpEventBroadcaster.publishFixVerdict({
        projectId: fix.projectId,
        status: verdict.status,
        pullRequestRecordId: fix.id || undefined,
        pullRequestNumber: fix.pullRequestNumber,
        pullRequestUrl: fix.pullRequestUrl?.toString(),
        aiRunId: fix.aiRunId,
        codeRepositoryId: fix.codeRepositoryId,
        summary: verdict.summary || fix.productionSummary || "",
        details: {
          ...(deploy?.deployedVersion || fix.deployedVersion
            ? {
                deployedVersion: deploy?.deployedVersion || fix.deployedVersion,
              }
            : {}),
          ...(deploy?.deployedCommitSha || fix.deployedCommitSha
            ? {
                deployedCommitSha:
                  deploy?.deployedCommitSha || fix.deployedCommitSha,
              }
            : {}),
        },
      });
    }
  }

  /*
   * A fix shown working in production resolves its exception; one that did
   * not reopens it.
   */
  private static async markException(
    exception: TelemetryException,
    isResolved: boolean,
    now: Date,
  ): Promise<void> {
    if (Boolean(exception.isResolved) === isResolved) {
      return;
    }

    /*
     * A fix that did not hold in production is the exception coming back:
     * it reopens as Regressed, as an occurrence after a person's resolve
     * reopens it at ingest (ExceptionIssueState).
     */
    await TelemetryExceptionService.updateOneById({
      id: exception.id!,
      data: isResolved
        ? { isResolved: true, markedAsResolvedAt: now }
        : { isResolved: false, regressedAt: now },
      props: { isRoot: true },
    });
  }

  // What a linked fix is followed with: fixSelect's columns, its issue and who linked it.
  public static linkedFixSelect(): never {
    const select: Record<string, unknown> = {
      ...(FixProductionVerifier.fixSelect() as unknown as Record<
        string,
        unknown
      >),
      dataSecurityIssueId: true,
      createdByUserId: true,
    };

    delete select["aiRunId"];
    delete select["title"];
    delete select["headRefName"];
    delete select["baseRefName"];
    delete select["carriedIncidentIds"];
    delete select["carriedAlertIds"];
    delete select["securityCaseId"];

    return select as never;
  }

  private static fixSelect(): never {
    return {
      _id: true,
      projectId: true,
      aiRunId: true,
      codeRepositoryId: true,
      createdAt: true,
      title: true,
      headRefName: true,
      baseRefName: true,
      carriedIncidentIds: true,
      carriedAlertIds: true,
      securityCaseId: true,
      mergeCommitSha: true,
      mergedAt: true,
      productionStatus: true,
      productionStatusAt: true,
      productionSummary: true,
      productionCheck: true,
      productionBaseline: true,
      pullRequestNumber: true,
      pullRequestUrl: true,
      deployedAt: true,
      deployedVersion: true,
      deployedCommitSha: true,
      repoOrganizationName: true,
      repoName: true,
      // What CodeHostAccess reads a repository by, on any host.
      codeRepository: {
        _id: true,
        projectId: true,
        repositoryHostedAt: true,
        organizationName: true,
        repositoryName: true,
        mainBranchName: true,
        repositoryUrl: true,
        gitLabProjectId: true,
        gitHubAppInstallationId: true,
        codeRepositoryConnectionId: true,
        isProductionReviewEnabled: true,
        productionReviewPullRequestContent: true,
        maxOpenFixPullRequests: true,
      },
    } as never;
  }
}
