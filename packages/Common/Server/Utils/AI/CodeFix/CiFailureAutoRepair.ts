import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import Project from "../../../../Models/DatabaseModels/Project";
import AIRunEventType from "../../../../Types/AI/AIRunEventType";
import AIRunStatus, {
  AIRunStatusHelper,
} from "../../../../Types/AI/AIRunStatus";
import AIRunType from "../../../../Types/AI/AIRunType";
import CarriedRecords, {
  CarriedRecordIds,
} from "../../../../Types/AI/CarriedRecords";
import CodeFixTaskContext, {
  CiFailureAutoRepairTaskContext,
  CiFailureRepairTriggerSource,
  CodeHostPullRequestTaskContext,
  getCiFailureAutoRepairTaskContext,
  getCodeHostPullRequestTaskContext,
  getGitHubTaskContext,
  GitHubTaskContext,
} from "../../../../Types/AI/CodeFixTaskContext";
import CodeFixTaskType, {
  CodeFixTaskTypeHelper,
} from "../../../../Types/AI/CodeFixTaskType";
import { CodeHost } from "../../../../Types/CodeRepository/CodeHost";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import GitHubCommandType from "../../../../Types/CodeRepository/GitHubCommand";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import { LIMIT_PER_PROJECT } from "../../../../Types/Database/LimitMax";
import { JSONObject } from "../../../../Types/JSON";
import LogSeverity from "../../../../Types/Log/LogSeverity";
import ObjectID from "../../../../Types/ObjectID";
import GlobalCache from "../../../Infrastructure/GlobalCache";
import AIAgentTaskPullRequestService from "../../../Services/AIAgentTaskPullRequestService";
import AIRunEventService from "../../../Services/AIRunEventService";
import AIRunService from "../../../Services/AIRunService";
import AIService, {
  ProjectAiDailyLimitStatus,
} from "../../../Services/AIService";
import CodeRepositoryService from "../../../Services/CodeRepositoryService";
import ProjectService from "../../../Services/ProjectService";
import CodeHostAccess, {
  CodeHostConnectionApi,
} from "../../CodeRepository/CodeHost/CodeHostAccess";
import { ForgejoFailingStatusReport } from "../../CodeRepository/CodeHost/ForgejoApi";
import { GitLabFailingPipelineReport } from "../../CodeRepository/CodeHost/GitLabApi";
import GitHubUtil, {
  GitHubFailingChecksReport,
} from "../../CodeRepository/GitHub/GitHub";
import GitHubConversation from "../../CodeRepository/GitHub/GitHubConversation";
import GitHubInstallationBinding from "../../CodeRepository/GitHub/GitHubInstallationBinding";
import GitHubWebhookEvents, {
  GitHubWebhookCheckFailure,
  GitHubWebhookEvent,
  GitHubWebhookRepository,
} from "../../CodeRepository/GitHub/GitHubWebhookEvents";
import logger from "../../Logger";
import McpEventBroadcaster from "../../Mcp/McpEventBroadcaster";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import CiFailureLogSanitizer, {
  CiFailureSection,
  DEFAULT_CI_FAILURE_SUMMARY_MAX_CHARS,
} from "./CiFailureLogSanitizer";
import FixRunBudget, {
  FixRunBudgetDecision,
  FixRunBudgetSubject,
} from "./FixRunBudget";

/*
 * AUTOMATIC CI FAILURE REPAIR FOR ONEUPTIME AI PULL REQUESTS (Issue #13179).
 *
 * Closes the inner verification loop for open OneUptime-authored pull requests
 * — especially those opened on Global Runners where local build/test commands
 * cannot run — by detecting failing CI checks (via GitHub `check_run` /
 * `workflow_run` webhooks or the `SyncPullRequestStates` polling backstop for
 * GitLab/Forgejo and missed GitHub webhooks), fetching bounded, redacted
 * failing check annotations and job log tails, and enqueueing a bounded
 * revision run on the existing PR branch (never force-pushing, never opening a
 * second PR).
 *
 * Every guardrail is enforced deterministically in `evaluateGate`:
 *   - Project.enableAi master kill switch
 *   - Repository opt-out (isGitHubCommandsEnabled === false on GitHub, or
 *     maxOpenFixPullRequests <= 0) and project/repo opt-in
 *   - Pull request is open, OneUptime-authored, with a valid non-base head branch
 *   - WriteRegressionTest is skipped (red CI is the desired signal there)
 *   - Hard cap of MAX_CI_REPAIR_ATTEMPTS = 2 per pull request
 *   - Deduplication against active revision/repair runs and repeated attempts
 *     on the same unmoved failing commit SHA
 *   - Daily fix-task and project AI token/spend budgets
 */

export const MAX_CI_REPAIR_ATTEMPTS: number = 2;
export const CI_REPAIR_LOCK_NAMESPACE: string = "ci-failure-auto-repair";
export const CI_REPAIR_LOCK_TTL_SECONDS: number = 120;
const MAX_CONNECTED_REPOSITORIES_PER_WEBHOOK: number = 10;
const MAX_OPEN_PRS_PER_LOOKUP: number = 10;

export enum CiFailureAutoRepairOutcome {
  Enqueued = "ci-repair-enqueued",
  NotFailing = "ci-repair-not-failing",
  SelfCheckIgnored = "ci-repair-self-check-ignored",
  NoMatchingPullRequest = "ci-repair-no-matching-pr",
  ProjectAiDisabled = "ci-repair-project-ai-disabled",
  RepositoryDisabled = "ci-repair-repository-disabled",
  NotOptedIn = "ci-repair-not-opted-in",
  PullRequestNotOpen = "ci-repair-pr-not-open",
  NotOneUptimeAuthored = "ci-repair-not-oneuptime-authored",
  MissingHeadBranch = "ci-repair-missing-head-branch",
  ExpectedFailureTaskType = "ci-repair-expected-failure-task-type",
  MaxAttemptsReached = "ci-repair-max-attempts-reached",
  ActiveRepairExists = "ci-repair-active-run-exists",
  AlreadyAttemptedCommit = "ci-repair-already-attempted-commit",
  DailyBudgetExceeded = "ci-repair-daily-budget-exceeded",
  Error = "ci-repair-error",
}

export interface CiFailureAutoRepairGateInput {
  projectEnableAi: boolean | null | undefined;
  projectHasAutoFixOptIn: boolean;
  repositoryHostedAt: CodeRepositoryType;
  isGitHubCommandsEnabled: boolean | null | undefined;
  maxOpenFixPullRequests: number | null | undefined;
  pullRequestState: PullRequestState | null | undefined;
  isOneUptimeAuthored: boolean;
  headRefName: string | null | undefined;
  baseRefName?: string | null | undefined;
  originatingTaskType: CodeFixTaskType | null | undefined;
  priorRepairAttempts: number;
  hasActiveRepairRun: boolean;
  alreadyAttemptedHeadSha?: boolean | undefined;
  dailyBudgetAllowed: boolean;
  projectDailyAiLimitReached: boolean;
}

export interface CiFailureAutoRepairGateDecision {
  allowed: boolean;
  outcome: CiFailureAutoRepairOutcome;
  reason: string;
  nextAttemptNumber?: number | undefined;
}

export interface CiFailureAutoRepairExistingRunsSummary {
  priorRepairAttempts: number;
  hasActiveRepairRun: boolean;
  alreadyAttemptedHeadSha: boolean;
}

export interface CiFailureAutoRepairResult {
  enqueued: boolean;
  outcome: CiFailureAutoRepairOutcome;
  reason?: string | undefined;
  aiRunId?: ObjectID | undefined;
  attemptNumber?: number | undefined;
}

interface FailureEvidence {
  headSha?: string | undefined;
  failingCheckNames: Array<string>;
  failureSummary: string;
}

const PROJECT_REPAIR_SELECT: {
  _id: true;
  enableAi: true;
  enableInsightFixTasks: true;
  enableAutomaticExceptionRemediation: true;
  enableAutomaticTraceRemediation: true;
  enableAutomaticLogRemediation: true;
  enableAutomaticMetricRemediation: true;
  enableAutomaticProfileRemediation: true;
  enableAutomaticIncidentRemediation: true;
  enableAutomaticAlertRemediation: true;
  enableAutomaticDataSecurityAi: true;
  aiDailyTokenLimit: true;
  aiDailySpendLimitInUSD: true;
  aiDailyTokenLimitReachedAt: true;
  aiDailySpendLimitReachedAt: true;
} = {
  _id: true,
  enableAi: true,
  enableInsightFixTasks: true,
  enableAutomaticExceptionRemediation: true,
  enableAutomaticTraceRemediation: true,
  enableAutomaticLogRemediation: true,
  enableAutomaticMetricRemediation: true,
  enableAutomaticProfileRemediation: true,
  enableAutomaticIncidentRemediation: true,
  enableAutomaticAlertRemediation: true,
  enableAutomaticDataSecurityAi: true,
  aiDailyTokenLimit: true,
  aiDailySpendLimitInUSD: true,
  aiDailyTokenLimitReachedAt: true,
  aiDailySpendLimitReachedAt: true,
};

const CODE_REPOSITORY_REPAIR_SELECT: {
  _id: true;
  projectId: true;
  organizationName: true;
  repositoryName: true;
  repositoryHostedAt: true;
  repositoryUrl: true;
  mainBranchName: true;
  gitHubAppInstallationId: true;
  codeRepositoryConnectionId: true;
  gitLabProjectId: true;
  isGitHubCommandsEnabled: true;
  maxOpenFixPullRequests: true;
} = {
  _id: true,
  projectId: true,
  organizationName: true,
  repositoryName: true,
  repositoryHostedAt: true,
  repositoryUrl: true,
  mainBranchName: true,
  gitHubAppInstallationId: true,
  codeRepositoryConnectionId: true,
  gitLabProjectId: true,
  isGitHubCommandsEnabled: true,
  maxOpenFixPullRequests: true,
};

export default class CiFailureAutoRepair {
  /*
   * Whether a project has opted into autonomous AI pull request / remediation
   * work on any lane (all default to false on Project).
   */
  public static hasProjectAutoFixOptIn(
    project: Partial<Project> | null | undefined,
  ): boolean {
    if (!project) {
      return false;
    }

    return Boolean(
      project.enableInsightFixTasks === true ||
        project.enableAutomaticExceptionRemediation === true ||
        project.enableAutomaticTraceRemediation === true ||
        project.enableAutomaticLogRemediation === true ||
        project.enableAutomaticMetricRemediation === true ||
        project.enableAutomaticProfileRemediation === true ||
        project.enableAutomaticIncidentRemediation === true ||
        project.enableAutomaticAlertRemediation === true ||
        project.enableAutomaticDataSecurityAi === true,
    );
  }

  /*
   * Pure gate deciding whether a failing CI check on a pull request may
   * enqueue an automated repair revision. No DB or network IO.
   */
  public static evaluateGate(
    input: CiFailureAutoRepairGateInput,
  ): CiFailureAutoRepairGateDecision {
    // Master AI kill switch (strictly === false; missing project passes false).
    if (input.projectEnableAi === false) {
      return {
        allowed: false,
        outcome: CiFailureAutoRepairOutcome.ProjectAiDisabled,
        reason: "AI is disabled for this project.",
      };
    }

    // Repository-level fix cap of 0 disables automated PR work on this repo.
    if (
      input.maxOpenFixPullRequests !== null &&
      input.maxOpenFixPullRequests !== undefined &&
      input.maxOpenFixPullRequests <= 0
    ) {
      return {
        allowed: false,
        outcome: CiFailureAutoRepairOutcome.RepositoryDisabled,
        reason:
          "AI fix pull requests are disabled for this repository (maxOpenFixPullRequests is 0).",
      };
    }

    // Explicit GitHub automation switch on the repository.
    if (
      input.repositoryHostedAt === CodeRepositoryType.GitHub &&
      input.isGitHubCommandsEnabled === false
    ) {
      return {
        allowed: false,
        outcome: CiFailureAutoRepairOutcome.RepositoryDisabled,
        reason:
          "GitHub App commands and automation are disabled for this repository.",
      };
    }

    /*
     * Repo/project opt-in: require either a project-level autonomous fix/
     * remediation switch OR a GitHub-command-originated PR on a GitHub repo
     * whose GitHub commands are enabled.
     */
    const isEnabledGitHubCommandOrigin: boolean =
      input.repositoryHostedAt === CodeRepositoryType.GitHub &&
      input.isGitHubCommandsEnabled !== false &&
      (input.originatingTaskType === CodeFixTaskType.GitHubIssueFix ||
        input.originatingTaskType ===
          CodeFixTaskType.GitHubPullRequestRevision);

    if (!input.projectHasAutoFixOptIn && !isEnabledGitHubCommandOrigin) {
      return {
        allowed: false,
        outcome: CiFailureAutoRepairOutcome.NotOptedIn,
        reason:
          "Project has not opted into automatic AI pull request fixes or remediation.",
      };
    }

    if (input.pullRequestState !== PullRequestState.Open) {
      return {
        allowed: false,
        outcome: CiFailureAutoRepairOutcome.PullRequestNotOpen,
        reason: "Pull request is not open.",
      };
    }

    if (!input.isOneUptimeAuthored) {
      return {
        allowed: false,
        outcome: CiFailureAutoRepairOutcome.NotOneUptimeAuthored,
        reason: "Pull request is not tracked as OneUptime-authored.",
      };
    }

    const headRefName: string = (input.headRefName || "").trim();
    const baseRefName: string = (input.baseRefName || "").trim();

    if (!headRefName || (baseRefName && headRefName === baseRefName)) {
      return {
        allowed: false,
        outcome: CiFailureAutoRepairOutcome.MissingHeadBranch,
        reason:
          "Pull request has no distinct head branch in this repository to push a repair commit to.",
      };
    }

    /*
     * WriteRegressionTest pull requests intentionally assert the unfixed bug
     * and are expected to fail CI (ExpectedFailureObserved).
     */
    if (input.originatingTaskType === CodeFixTaskType.WriteRegressionTest) {
      return {
        allowed: false,
        outcome: CiFailureAutoRepairOutcome.ExpectedFailureTaskType,
        reason:
          "WriteRegressionTest pull requests are expected to fail CI until the underlying bug is fixed.",
      };
    }

    if (input.priorRepairAttempts >= MAX_CI_REPAIR_ATTEMPTS) {
      return {
        allowed: false,
        outcome: CiFailureAutoRepairOutcome.MaxAttemptsReached,
        reason: `Maximum CI repair attempts (${MAX_CI_REPAIR_ATTEMPTS}) already reached for this pull request.`,
      };
    }

    if (input.hasActiveRepairRun) {
      return {
        allowed: false,
        outcome: CiFailureAutoRepairOutcome.ActiveRepairExists,
        reason:
          "A revision or CI repair run is already active for this pull request.",
      };
    }

    if (input.alreadyAttemptedHeadSha) {
      return {
        allowed: false,
        outcome: CiFailureAutoRepairOutcome.AlreadyAttemptedCommit,
        reason:
          "A CI repair attempt has already been queued for this failing commit SHA.",
      };
    }

    if (!input.dailyBudgetAllowed || input.projectDailyAiLimitReached) {
      return {
        allowed: false,
        outcome: CiFailureAutoRepairOutcome.DailyBudgetExceeded,
        reason: "The project's daily AI or fix-task budget has been reached.",
      };
    }

    return {
      allowed: true,
      outcome: CiFailureAutoRepairOutcome.Enqueued,
      reason: "Eligible for automated CI failure repair.",
      nextAttemptNumber: input.priorRepairAttempts + 1,
    };
  }

  /*
   * Summarizes existing revision/repair runs for one pull request:
   *  - `priorRepairAttempts`: total CI auto-repair runs ever queued for this PR
   *  - `hasActiveRepairRun`: whether ANY non-terminal revision or repair run is
   *    already queued/running for this PR (including human `@oneuptime revise`)
   *  - `alreadyAttemptedHeadSha`: whether a prior CI repair run already
   *    targeted the same failing commit SHA
   */
  public static summarizeExistingRunsForPullRequest(
    runs: ReadonlyArray<AIRun>,
    target: {
      codeRepositoryId: string;
      pullRequestNumber: number;
      pullRequestRecordId?: string | undefined;
      headSha?: string | undefined;
    },
  ): CiFailureAutoRepairExistingRunsSummary {
    const terminalStatuses: Array<AIRunStatus> =
      AIRunStatusHelper.terminalStatuses();
    const targetHeadSha: string = (target.headSha || "").trim().toLowerCase();

    let priorRepairAttempts: number = 0;
    let hasActiveRepairRun: boolean = false;
    let alreadyAttemptedHeadSha: boolean = false;

    for (const run of runs) {
      const repair: CiFailureAutoRepairTaskContext | null =
        getCiFailureAutoRepairTaskContext(run.taskContext);
      const github: GitHubTaskContext | null = getGitHubTaskContext(
        run.taskContext,
      );
      const codeHostPullRequest: CodeHostPullRequestTaskContext | null =
        getCodeHostPullRequestTaskContext(run.taskContext);

      const matchesRepair: boolean = Boolean(
        repair &&
          ((target.pullRequestRecordId &&
            repair.pullRequestRecordId === target.pullRequestRecordId) ||
            (repair.codeRepositoryId === target.codeRepositoryId &&
              repair.pullRequestNumber === target.pullRequestNumber)),
      );

      const matchesGitHubPr: boolean = Boolean(
        github &&
          github.codeRepositoryId === target.codeRepositoryId &&
          github.pullRequestNumber === target.pullRequestNumber,
      );

      const matchesCodeHostPr: boolean = Boolean(
        codeHostPullRequest &&
          codeHostPullRequest.codeRepositoryId === target.codeRepositoryId &&
          codeHostPullRequest.pullRequestNumber === target.pullRequestNumber,
      );

      if (!matchesRepair && !matchesGitHubPr && !matchesCodeHostPr) {
        continue;
      }

      if (run.status && !terminalStatuses.includes(run.status)) {
        hasActiveRepairRun = true;
      }

      if (matchesRepair) {
        priorRepairAttempts++;

        if (
          targetHeadSha &&
          repair?.headSha &&
          repair.headSha.trim().toLowerCase() === targetHeadSha
        ) {
          alreadyAttemptedHeadSha = true;
        }
      }
    }

    return {
      priorRepairAttempts,
      hasActiveRepairRun,
      alreadyAttemptedHeadSha,
    };
  }

  /*
   * Builds the concise system-authored instruction text stored on
   * taskContext.github.instruction for GitHub CI-repair runs.
   */
  public static buildRepairInstruction(data: {
    attemptNumber: number;
    maxAttempts: number;
    failingCheckNames: ReadonlyArray<string>;
  }): string {
    const checks: string =
      data.failingCheckNames.length > 0
        ? data.failingCheckNames.slice(0, 5).join(", ")
        : "CI checks";

    return CiFailureLogSanitizer.redactText(
      `Automated CI repair (attempt ${data.attemptNumber} of ${data.maxAttempts}): fix the failing CI check(s): ${checks}.`,
    ).trim();
  }

  /*
   * Builds a bounded, redacted failure summary directly from a webhook payload
   * (used as a fallback when Check Annotations / Actions job logs cannot be
   * fetched, e.g. missing `actions: read` permission).
   */
  public static buildWebhookFallbackSummary(
    failure: GitHubWebhookCheckFailure,
  ): string {
    const lines: Array<string> = [`Conclusion: ${failure.conclusion}`];

    if (failure.outputTitle) {
      lines.push(`Title: ${failure.outputTitle}`);
    }

    if (failure.outputSummary) {
      lines.push(`Summary:\n${failure.outputSummary}`);
    }

    if (failure.outputText) {
      lines.push(`Output:\n${failure.outputText}`);
    }

    const sections: Array<CiFailureSection> = [
      {
        title: `Check: ${failure.name}`,
        body: lines.join("\n"),
      },
    ];

    return CiFailureLogSanitizer.formatFailureSummary(
      sections,
      DEFAULT_CI_FAILURE_SUMMARY_MAX_CHARS,
    );
  }

  /*
   * Handles a verified GitHub `check_run` webhook delivery.
   * Only acts on `action === "completed"` with `conclusion === "failure"` for
   * an open OneUptime-authored pull request on a bound repository.
   */
  @CaptureSpan()
  public static async onGitHubCheckRunEvent(data: {
    payload: JSONObject;
    deliveryId?: string | undefined;
  }): Promise<CiFailureAutoRepairResult> {
    const failure: GitHubWebhookCheckFailure | null =
      GitHubWebhookEvents.getCheckRunFailure(data.payload);

    if (!failure) {
      return {
        enqueued: false,
        outcome: CiFailureAutoRepairOutcome.NotFailing,
      };
    }

    // Never attempt to CI-repair OneUptime's own check run (e.g. Production Review).
    if (failure.appSlug) {
      const ownAppSlug: string | null = await GitHubConversation.getAppSlug();

      if (
        ownAppSlug &&
        failure.appSlug.toLowerCase() === ownAppSlug.toLowerCase()
      ) {
        return {
          enqueued: false,
          outcome: CiFailureAutoRepairOutcome.SelfCheckIgnored,
        };
      }
    }

    return await CiFailureAutoRepair.handleGitHubFailureWebhook({
      payload: data.payload,
      failure,
      triggerSource: CiFailureRepairTriggerSource.GitHubCheckRun,
      deliveryId: data.deliveryId,
    });
  }

  /*
   * Handles a verified GitHub `workflow_run` webhook delivery.
   * Only acts on `action === "completed"` with `conclusion === "failure"` for
   * an open OneUptime-authored pull request on a bound repository.
   */
  @CaptureSpan()
  public static async onGitHubWorkflowRunEvent(data: {
    payload: JSONObject;
    deliveryId?: string | undefined;
  }): Promise<CiFailureAutoRepairResult> {
    const failure: GitHubWebhookCheckFailure | null =
      GitHubWebhookEvents.getWorkflowRunFailure(data.payload);

    if (!failure) {
      return {
        enqueued: false,
        outcome: CiFailureAutoRepairOutcome.NotFailing,
      };
    }

    return await CiFailureAutoRepair.handleGitHubFailureWebhook({
      payload: data.payload,
      failure,
      triggerSource: CiFailureRepairTriggerSource.GitHubWorkflowRun,
      deliveryId: data.deliveryId,
    });
  }

  /*
   * Polling backstop called from AIAgent:SyncPullRequestStates whenever an
   * open OneUptime-authored pull request is observed with ciStatus === Red.
   * Covers GitLab pipelines, Forgejo commit statuses, and missed GitHub
   * webhooks. Never throws into the sync loop.
   */
  @CaptureSpan()
  public static async tryEnqueueFromPolling(data: {
    pullRequest: AIAgentTaskPullRequest;
    installationId?: string | undefined;
    organizationName?: string | undefined;
    repositoryName?: string | undefined;
    taskTypeByRunId?: Map<string, CodeFixTaskType> | undefined;
  }): Promise<CiFailureAutoRepairResult> {
    try {
      const pullRequest: AIAgentTaskPullRequest = data.pullRequest;

      if (
        !pullRequest.id ||
        !pullRequest.projectId ||
        !pullRequest.pullRequestNumber
      ) {
        return {
          enqueued: false,
          outcome: CiFailureAutoRepairOutcome.NoMatchingPullRequest,
        };
      }

      const codeRepositoryId: ObjectID | undefined =
        pullRequest.codeRepositoryId ||
        pullRequest.codeRepository?.id ||
        (pullRequest.codeRepository?._id
          ? new ObjectID(pullRequest.codeRepository._id.toString())
          : undefined);

      if (!codeRepositoryId) {
        return {
          enqueued: false,
          outcome: CiFailureAutoRepairOutcome.NoMatchingPullRequest,
        };
      }

      const codeRepository: CodeRepository | null =
        await CodeRepositoryService.findOneById({
          id: codeRepositoryId,
          select: CODE_REPOSITORY_REPAIR_SELECT,
          props: { isRoot: true },
        });

      if (
        !codeRepository ||
        !codeRepository.id ||
        !codeRepository.projectId ||
        codeRepository.projectId.toString() !== pullRequest.projectId.toString()
      ) {
        return {
          enqueued: false,
          outcome: CiFailureAutoRepairOutcome.NoMatchingPullRequest,
        };
      }

      const hostType: CodeRepositoryType = CodeHost.readType(
        codeRepository.repositoryHostedAt,
      );

      if (hostType === CodeRepositoryType.GitHub) {
        const installationId: string | undefined =
          data.installationId || codeRepository.gitHubAppInstallationId;

        if (
          !installationId ||
          !(await GitHubInstallationBinding.isRepositoryInstallationBound({
            projectId: codeRepository.projectId,
            gitHubAppInstallationId: installationId,
          }))
        ) {
          return {
            enqueued: false,
            outcome: CiFailureAutoRepairOutcome.NoMatchingPullRequest,
          };
        }
      }

      return await CiFailureAutoRepair.evaluateAndEnqueueForPullRequest({
        pullRequest,
        codeRepository,
        triggerSource: CiFailureRepairTriggerSource.Polling,
        installationId:
          data.installationId || codeRepository.gitHubAppInstallationId,
        organizationName:
          data.organizationName ||
          pullRequest.repoOrganizationName ||
          codeRepository.organizationName,
        repositoryName:
          data.repositoryName ||
          pullRequest.repoName ||
          codeRepository.repositoryName,
        taskTypeByRunId: data.taskTypeByRunId,
      });
    } catch (error) {
      logger.warn(
        `CI failure auto-repair backstop failed for pull request ${data.pullRequest.id?.toString()}: ${error}`,
      );
      return {
        enqueued: false,
        outcome: CiFailureAutoRepairOutcome.Error,
        reason: error instanceof Error ? error.message : String(error),
      };
    }
  }

  private static async handleGitHubFailureWebhook(data: {
    payload: JSONObject;
    failure: GitHubWebhookCheckFailure;
    triggerSource:
      | CiFailureRepairTriggerSource.GitHubCheckRun
      | CiFailureRepairTriggerSource.GitHubWorkflowRun;
    deliveryId?: string | undefined;
  }): Promise<CiFailureAutoRepairResult> {
    const repository: GitHubWebhookRepository | null =
      GitHubWebhookEvents.getRepository(data.payload);
    const installationId: string | null = GitHubWebhookEvents.getInstallationId(
      data.payload,
    );

    if (!repository || !installationId) {
      return {
        enqueued: false,
        outcome: CiFailureAutoRepairOutcome.NoMatchingPullRequest,
      };
    }

    const candidates: Array<{
      codeRepository: CodeRepository;
      pullRequest: AIAgentTaskPullRequest;
    }> = await CiFailureAutoRepair.findOpenGitHubPullRequests({
      repository,
      installationId,
      pullRequestNumbers: data.failure.pullRequestNumbers,
      headBranch: data.failure.headBranch,
    });

    if (candidates.length === 0) {
      return {
        enqueued: false,
        outcome: CiFailureAutoRepairOutcome.NoMatchingPullRequest,
      };
    }

    let lastResult: CiFailureAutoRepairResult = {
      enqueued: false,
      outcome: CiFailureAutoRepairOutcome.NoMatchingPullRequest,
    };

    for (const candidate of candidates) {
      const result: CiFailureAutoRepairResult =
        await CiFailureAutoRepair.evaluateAndEnqueueForPullRequest({
          pullRequest: candidate.pullRequest,
          codeRepository: candidate.codeRepository,
          triggerSource: data.triggerSource,
          installationId,
          organizationName: repository.organizationName,
          repositoryName: repository.repositoryName,
          headSha: data.failure.headSha,
          webhookFailure: data.failure,
          deliveryId: data.deliveryId,
        });

      if (result.enqueued) {
        return result;
      }

      lastResult = result;
    }

    return lastResult;
  }

  /*
   * Finds open OneUptime-authored pull requests in bound repositories for this
   * GitHub installation, matching by pull request number(s) when present on
   * the webhook or falling back to headRefName (GitHub often omits
   * pull_requests on `workflow_run` webhooks for push-triggered workflows).
   */
  private static async findOpenGitHubPullRequests(data: {
    repository: GitHubWebhookRepository;
    installationId: string;
    pullRequestNumbers: Array<number>;
    headBranch?: string | undefined;
  }): Promise<
    Array<{
      codeRepository: CodeRepository;
      pullRequest: AIAgentTaskPullRequest;
    }>
  > {
    if (data.pullRequestNumbers.length === 0 && !data.headBranch) {
      return [];
    }

    const repositories: Array<CodeRepository> =
      await CodeRepositoryService.findBy({
        query: {
          organizationName: data.repository.organizationName,
          repositoryName: data.repository.repositoryName,
          repositoryHostedAt: CodeRepositoryType.GitHub,
          gitHubAppInstallationId: data.installationId,
        },
        select: CODE_REPOSITORY_REPAIR_SELECT,
        limit: MAX_CONNECTED_REPOSITORIES_PER_WEBHOOK,
        skip: 0,
        props: { isRoot: true },
      });

    const matches: Array<{
      codeRepository: CodeRepository;
      pullRequest: AIAgentTaskPullRequest;
    }> = [];

    for (const codeRepository of repositories) {
      if (
        !codeRepository.id ||
        !codeRepository.projectId ||
        !(await GitHubInstallationBinding.isRepositoryInstallationBound({
          projectId: codeRepository.projectId,
          gitHubAppInstallationId: codeRepository.gitHubAppInstallationId,
        }))
      ) {
        continue;
      }

      if (data.pullRequestNumbers.length > 0) {
        for (const pullRequestNumber of data.pullRequestNumbers) {
          const rows: Array<AIAgentTaskPullRequest> =
            await AIAgentTaskPullRequestService.findBy({
              query: {
                codeRepositoryId: codeRepository.id,
                pullRequestNumber,
                pullRequestState: PullRequestState.Open,
              },
              select: {
                _id: true,
                projectId: true,
                aiRunId: true,
                codeRepositoryId: true,
                pullRequestNumber: true,
                pullRequestState: true,
                pullRequestUrl: true,
                headRefName: true,
                baseRefName: true,
                repoOrganizationName: true,
                repoName: true,
                ciStatus: true,
              },
              limit: MAX_OPEN_PRS_PER_LOOKUP,
              skip: 0,
              props: { isRoot: true },
            });

          for (const pullRequest of rows) {
            matches.push({ codeRepository, pullRequest });
          }
        }
      } else if (data.headBranch) {
        const rows: Array<AIAgentTaskPullRequest> =
          await AIAgentTaskPullRequestService.findBy({
            query: {
              codeRepositoryId: codeRepository.id,
              headRefName: data.headBranch,
              pullRequestState: PullRequestState.Open,
            },
            select: {
              _id: true,
              projectId: true,
              aiRunId: true,
              codeRepositoryId: true,
              pullRequestNumber: true,
              pullRequestState: true,
              pullRequestUrl: true,
              headRefName: true,
              baseRefName: true,
              repoOrganizationName: true,
              repoName: true,
              ciStatus: true,
            },
            limit: MAX_OPEN_PRS_PER_LOOKUP,
            skip: 0,
            props: { isRoot: true },
          });

        for (const pullRequest of rows) {
          matches.push({ codeRepository, pullRequest });
        }
      }
    }

    return matches;
  }

  private static async evaluateAndEnqueueForPullRequest(data: {
    pullRequest: AIAgentTaskPullRequest;
    codeRepository: CodeRepository;
    triggerSource: CiFailureRepairTriggerSource;
    installationId?: string | undefined;
    organizationName?: string | undefined;
    repositoryName?: string | undefined;
    headSha?: string | undefined;
    webhookFailure?: GitHubWebhookCheckFailure | undefined;
    deliveryId?: string | undefined;
    taskTypeByRunId?: Map<string, CodeFixTaskType> | undefined;
  }): Promise<CiFailureAutoRepairResult> {
    const pullRequest: AIAgentTaskPullRequest = data.pullRequest;
    const codeRepository: CodeRepository = data.codeRepository;
    const projectId: ObjectID | undefined =
      pullRequest.projectId || codeRepository.projectId;

    if (
      !pullRequest.id ||
      !codeRepository.id ||
      !projectId ||
      !pullRequest.pullRequestNumber
    ) {
      return {
        enqueued: false,
        outcome: CiFailureAutoRepairOutcome.NoMatchingPullRequest,
      };
    }

    const hostType: CodeRepositoryType = CodeHost.readType(
      codeRepository.repositoryHostedAt,
    );

    if (
      hostType !== CodeRepositoryType.GitHub &&
      hostType !== CodeRepositoryType.GitLab &&
      hostType !== CodeRepositoryType.Forgejo
    ) {
      return {
        enqueued: false,
        outcome: CiFailureAutoRepairOutcome.NoMatchingPullRequest,
      };
    }

    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: PROJECT_REPAIR_SELECT,
      props: { isRoot: true },
    });

    const originatingRun: AIRun | null = pullRequest.aiRunId
      ? await AIRunService.findOneById({
          id: pullRequest.aiRunId,
          select: {
            _id: true,
            codeFixTaskType: true,
            codeTaskId: true,
            triggeredByIncidentId: true,
            triggeredByAlertId: true,
            carriedIncidentIds: true,
            carriedAlertIds: true,
            llmProviderId: true,
          },
          props: { isRoot: true },
        })
      : null;

    const originatingTaskType: CodeFixTaskType | null = originatingRun
      ? CodeFixTaskTypeHelper.fromDatabaseValue(originatingRun.codeFixTaskType)
      : pullRequest.aiRunId
        ? data.taskTypeByRunId?.get(pullRequest.aiRunId.toString()) || null
        : null;

    if (originatingTaskType && pullRequest.aiRunId && data.taskTypeByRunId) {
      data.taskTypeByRunId.set(
        pullRequest.aiRunId.toString(),
        originatingTaskType,
      );
    }

    const existingRuns: Array<AIRun> = await AIRunService.findBy({
      query: {
        projectId,
        runType: AIRunType.CodeFix,
        codeFixTaskType: CodeFixTaskType.GitHubPullRequestRevision,
        codeRepositoryId: codeRepository.id,
      },
      select: {
        _id: true,
        status: true,
        taskContext: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: { isRoot: true },
    });

    const existingSummary: CiFailureAutoRepairExistingRunsSummary =
      CiFailureAutoRepair.summarizeExistingRunsForPullRequest(existingRuns, {
        codeRepositoryId: codeRepository.id.toString(),
        pullRequestNumber: pullRequest.pullRequestNumber,
        pullRequestRecordId: pullRequest.id.toString(),
        headSha: data.headSha,
      });

    const budgetSubject: FixRunBudgetSubject = {};

    if (originatingRun?.triggeredByIncidentId) {
      budgetSubject.incidentId = originatingRun.triggeredByIncidentId;
    } else if (originatingRun?.triggeredByAlertId) {
      budgetSubject.alertId = originatingRun.triggeredByAlertId;
    }

    const [budgetDecision, reachedDailyLimit]: [
      FixRunBudgetDecision,
      ProjectAiDailyLimitStatus | null,
    ] = await Promise.all([
      FixRunBudget.getBudgetStatus(projectId, budgetSubject),
      project
        ? AIService.getReachedProjectDailyLimit({ projectId, project })
        : Promise.resolve(null),
    ]);

    const headRefName: string = (
      pullRequest.headRefName ||
      data.webhookFailure?.headBranch ||
      ""
    ).trim();

    const gateDecision: CiFailureAutoRepairGateDecision =
      CiFailureAutoRepair.evaluateGate({
        projectEnableAi: project ? project.enableAi : false,
        projectHasAutoFixOptIn:
          CiFailureAutoRepair.hasProjectAutoFixOptIn(project),
        repositoryHostedAt: hostType,
        isGitHubCommandsEnabled: codeRepository.isGitHubCommandsEnabled,
        maxOpenFixPullRequests: codeRepository.maxOpenFixPullRequests,
        pullRequestState: pullRequest.pullRequestState || PullRequestState.Open,
        isOneUptimeAuthored: true,
        headRefName,
        baseRefName: pullRequest.baseRefName || codeRepository.mainBranchName,
        originatingTaskType,
        priorRepairAttempts: existingSummary.priorRepairAttempts,
        hasActiveRepairRun: existingSummary.hasActiveRepairRun,
        alreadyAttemptedHeadSha: existingSummary.alreadyAttemptedHeadSha,
        dailyBudgetAllowed: budgetDecision.allowed,
        projectDailyAiLimitReached: Boolean(reachedDailyLimit),
      });

    if (!gateDecision.allowed || !gateDecision.nextAttemptNumber) {
      logger.debug(
        `Skipping CI failure auto-repair for PR #${pullRequest.pullRequestNumber} (${gateDecision.outcome}): ${gateDecision.reason}`,
      );

      if (
        gateDecision.outcome === CiFailureAutoRepairOutcome.MaxAttemptsReached
      ) {
        const repoFullName: string | undefined =
          codeRepository.organizationName && codeRepository.repositoryName
            ? `${codeRepository.organizationName}/${codeRepository.repositoryName}`
            : undefined;

        void McpEventBroadcaster.publishCiFailure({
          projectId,
          pullRequestNumber: pullRequest.pullRequestNumber,
          ...(pullRequest.pullRequestUrl
            ? { pullRequestUrl: pullRequest.pullRequestUrl.toString() }
            : {}),
          pullRequestRecordId: pullRequest.id,
          codeRepositoryId: codeRepository.id,
          ...(repoFullName ? { repositoryFullName: repoFullName } : {}),
          ...(data.headSha ? { headSha: data.headSha } : {}),
          ...(data.webhookFailure?.name
            ? { failingCheckNames: [data.webhookFailure.name] }
            : {}),
          attemptNumber: existingSummary.priorRepairAttempts,
          maxAttempts: MAX_CI_REPAIR_ATTEMPTS,
        });
      }

      return {
        enqueued: false,
        outcome: gateDecision.outcome,
        reason: gateDecision.reason,
      };
    }

    /*
     * Acquire a short atomic lock before fetching remote CI logs and inserting
     * the AIRun so concurrent matrix-job `check_run` + `workflow_run` webhooks
     * collapse into a single repair run.
     */
    const lockKey: string = `${codeRepository.id.toString()}:${pullRequest.pullRequestNumber}:${(
      data.headSha || headRefName
    ).toLowerCase()}`;

    const lockClaimed: boolean = await CiFailureAutoRepair.claimLock(lockKey);

    if (!lockClaimed) {
      return {
        enqueued: false,
        outcome: CiFailureAutoRepairOutcome.ActiveRepairExists,
        reason: "Another CI failure auto-repair attempt is already in flight.",
      };
    }

    try {
      const evidence: FailureEvidence =
        await CiFailureAutoRepair.collectFailureEvidence({
          hostType,
          codeRepository,
          pullRequest,
          headRefName,
          installationId: data.installationId,
          organizationName: data.organizationName,
          repositoryName: data.repositoryName,
          headSha: data.headSha,
          webhookFailure: data.webhookFailure,
        });

      const resolvedHeadSha: string | undefined =
        data.headSha || evidence.headSha;

      /*
       * Re-check commit SHA dedupe if polling just discovered the failing head
       * SHA from GitHub/GitLab/Forgejo.
       */
      if (!data.headSha && resolvedHeadSha) {
        const rechecked: CiFailureAutoRepairExistingRunsSummary =
          CiFailureAutoRepair.summarizeExistingRunsForPullRequest(
            existingRuns,
            {
              codeRepositoryId: codeRepository.id.toString(),
              pullRequestNumber: pullRequest.pullRequestNumber,
              pullRequestRecordId: pullRequest.id.toString(),
              headSha: resolvedHeadSha,
            },
          );

        if (rechecked.alreadyAttemptedHeadSha) {
          await CiFailureAutoRepair.releaseLock(lockKey);
          return {
            enqueued: false,
            outcome: CiFailureAutoRepairOutcome.AlreadyAttemptedCommit,
            reason:
              "A CI repair attempt has already been queued for this failing commit SHA.",
          };
        }
      }

      const attemptNumber: number = gateDecision.nextAttemptNumber;
      const failingCheckNames: Array<string> =
        evidence.failingCheckNames.length > 0
          ? evidence.failingCheckNames
          : [data.webhookFailure?.name || "CI check"];
      const failureSummary: string =
        evidence.failureSummary ||
        `Failing CI check(s): ${failingCheckNames.join(", ")}.`;

      const ciFailureAutoRepair: CiFailureAutoRepairTaskContext = {
        pullRequestRecordId: pullRequest.id.toString(),
        ...(pullRequest.aiRunId
          ? { originatingAiRunId: pullRequest.aiRunId.toString() }
          : {}),
        codeRepositoryId: codeRepository.id.toString(),
        pullRequestNumber: pullRequest.pullRequestNumber,
        headRefName,
        ...(resolvedHeadSha ? { headSha: resolvedHeadSha } : {}),
        attemptNumber,
        maxAttempts: MAX_CI_REPAIR_ATTEMPTS,
        triggerSource: data.triggerSource,
        failingCheckNames,
        failureSummary,
      };

      const taskContext: CodeFixTaskContext = {
        ciFailureAutoRepair,
      };

      if (hostType === CodeRepositoryType.GitHub) {
        const installationId: string =
          data.installationId || codeRepository.gitHubAppInstallationId || "";
        const organizationName: string =
          data.organizationName ||
          pullRequest.repoOrganizationName ||
          codeRepository.organizationName ||
          "";
        const repositoryName: string =
          data.repositoryName ||
          pullRequest.repoName ||
          codeRepository.repositoryName ||
          "";

        if (!installationId || !organizationName || !repositoryName) {
          await CiFailureAutoRepair.releaseLock(lockKey);
          return {
            enqueued: false,
            outcome: CiFailureAutoRepairOutcome.NoMatchingPullRequest,
            reason: "Missing GitHub installation or repository metadata.",
          };
        }

        taskContext.github = {
          codeRepositoryId: codeRepository.id.toString(),
          installationId,
          organizationName,
          repositoryName,
          commandType: GitHubCommandType.Revise,
          instruction: CiFailureAutoRepair.buildRepairInstruction({
            attemptNumber,
            maxAttempts: MAX_CI_REPAIR_ATTEMPTS,
            failingCheckNames,
          }),
          pullRequestNumber: pullRequest.pullRequestNumber,
          pullRequestHeadRefName: headRefName,
          isPullRequestFromFork: false,
          ...(data.deliveryId ? { webhookDeliveryId: data.deliveryId } : {}),
        };
      } else {
        taskContext.codeHostPullRequest = {
          codeRepositoryId: codeRepository.id.toString(),
          provider: hostType,
          pullRequestNumber: pullRequest.pullRequestNumber,
          ...(pullRequest.pullRequestUrl
            ? { pullRequestUrl: pullRequest.pullRequestUrl.toString() }
            : {}),
          isPullRequestFromFork: false,
        };
      }

      const run: AIRun = new AIRun();
      run.projectId = projectId;
      run.runType = AIRunType.CodeFix;
      run.codeFixTaskType = CodeFixTaskType.GitHubPullRequestRevision;
      run.status = AIRunStatus.Queued;
      run.codeRepositoryId = codeRepository.id;
      run.taskContext = taskContext;

      if (originatingRun?.triggeredByIncidentId) {
        run.triggeredByIncidentId = originatingRun.triggeredByIncidentId;
      } else if (originatingRun?.triggeredByAlertId) {
        run.triggeredByAlertId = originatingRun.triggeredByAlertId;
      }

      /*
       * And every record the pull request it revises carries (#9186), so
       * the repair is read by no one that pull request is hidden from.
       */
      const carried: CarriedRecordIds =
        await CiFailureAutoRepair.readWhatThePullRequestCarries({
          pullRequest,
          originatingRun,
        });

      CarriedRecords.writeTo(run, carried);

      if (originatingRun?.llmProviderId) {
        run.llmProviderId = originatingRun.llmProviderId;
      }

      const createdRun: AIRun = await AIRunService.create({
        data: run,
        props: { isRoot: true },
      });

      logger.info(
        `Queued CI failure auto-repair run ${createdRun.id?.toString()} (attempt ${attemptNumber}/${MAX_CI_REPAIR_ATTEMPTS}) for PR #${pullRequest.pullRequestNumber} on ${codeRepository.organizationName}/${codeRepository.repositoryName}.`,
      );

      // Best-effort trail annotation on the originating run.
      if (pullRequest.aiRunId) {
        try {
          await AIRunEventService.appendEventToRun({
            projectId,
            aiRunId: pullRequest.aiRunId,
            eventType: AIRunEventType.ProgressLog,
            resultSummary: {
              message: `CI check(s) failed (${failingCheckNames.join(", ")}). Queued automatic CI repair attempt ${attemptNumber} of ${MAX_CI_REPAIR_ATTEMPTS}.`,
              severity: LogSeverity.Warning,
            },
          });
        } catch (eventError) {
          logger.debug(
            `Could not append CI repair progress event to run ${pullRequest.aiRunId.toString()}: ${eventError}`,
          );
        }
      }

      // Best-effort closed-loop MCP event wakeup for external coding agents.
      const repoFullName: string | undefined =
        codeRepository.organizationName && codeRepository.repositoryName
          ? `${codeRepository.organizationName}/${codeRepository.repositoryName}`
          : undefined;

      void McpEventBroadcaster.publishCiFailure({
        projectId,
        pullRequestNumber: pullRequest.pullRequestNumber,
        ...(pullRequest.pullRequestUrl
          ? { pullRequestUrl: pullRequest.pullRequestUrl.toString() }
          : {}),
        pullRequestRecordId: pullRequest.id,
        ...(createdRun.id ? { aiRunId: createdRun.id } : {}),
        codeRepositoryId: codeRepository.id,
        ...(repoFullName ? { repositoryFullName: repoFullName } : {}),
        failingCheckNames,
        ...(resolvedHeadSha ? { headSha: resolvedHeadSha } : {}),
        attemptNumber,
        maxAttempts: MAX_CI_REPAIR_ATTEMPTS,
        failureSummary,
      });

      return {
        enqueued: true,
        outcome: CiFailureAutoRepairOutcome.Enqueued,
        aiRunId: createdRun.id || undefined,
        attemptNumber,
      };
    } catch (error) {
      await CiFailureAutoRepair.releaseLock(lockKey);
      throw error;
    }
  }

  /*
   * Every incident and alert a OneUptime pull request is read by (#9186):
   * what its own record carries - one a chat opened, which names no run -
   * and what the run that opened it carries. A run that was a reply in a
   * Code task is read as its task is (AIRunOutputReadFilter), so what the
   * task carries is too, the record its fix is of included. Read as
   * OneUptime, for the repair run alone.
   */
  private static async readWhatThePullRequestCarries(data: {
    pullRequest: AIAgentTaskPullRequest;
    originatingRun: AIRun | null;
  }): Promise<CarriedRecordIds> {
    const record: AIAgentTaskPullRequest | null = data.pullRequest.id
      ? await AIAgentTaskPullRequestService.findOneById({
          id: data.pullRequest.id,
          select: {
            _id: true,
            carriedIncidentIds: true,
            carriedAlertIds: true,
          },
          props: { isRoot: true },
        })
      : null;

    const task: AIRun | null = data.originatingRun?.codeTaskId
      ? await AIRunService.findOneById({
          id: data.originatingRun.codeTaskId,
          select: {
            _id: true,
            triggeredByIncidentId: true,
            triggeredByAlertId: true,
            carriedIncidentIds: true,
            carriedAlertIds: true,
          },
          props: { isRoot: true },
        })
      : null;

    return CarriedRecords.merge(
      CarriedRecords.ofRow(record),
      CarriedRecords.ofRow(data.originatingRun),
      CarriedRecords.ofRow(task),
      CarriedRecords.of({
        incidentIds: [task?.triggeredByIncidentId],
        alertIds: [task?.triggeredByAlertId],
      }),
    );
  }

  private static async collectFailureEvidence(data: {
    hostType: CodeRepositoryType;
    codeRepository: CodeRepository;
    pullRequest: AIAgentTaskPullRequest;
    headRefName: string;
    installationId?: string | undefined;
    organizationName?: string | undefined;
    repositoryName?: string | undefined;
    headSha?: string | undefined;
    webhookFailure?: GitHubWebhookCheckFailure | undefined;
  }): Promise<FailureEvidence> {
    if (data.hostType === CodeRepositoryType.GitHub) {
      const installationId: string =
        data.installationId ||
        data.codeRepository.gitHubAppInstallationId ||
        "";
      const organizationName: string =
        data.organizationName ||
        data.pullRequest.repoOrganizationName ||
        data.codeRepository.organizationName ||
        "";
      const repositoryName: string =
        data.repositoryName ||
        data.pullRequest.repoName ||
        data.codeRepository.repositoryName ||
        "";

      let report: GitHubFailingChecksReport | null = null;

      if (installationId && organizationName && repositoryName) {
        try {
          const ownAppSlug: string | null =
            await GitHubConversation.getAppSlug();
          report = await GitHubUtil.getFailingCheckDetails({
            installationId,
            organizationName,
            repositoryName,
            headRefName: data.headSha || data.headRefName,
            workflowRunId:
              data.webhookFailure?.event === GitHubWebhookEvent.WorkflowRun
                ? data.webhookFailure.runId
                : undefined,
            excludeAppSlug: ownAppSlug,
          });
        } catch (error) {
          logger.warn(
            `Could not fetch detailed GitHub CI failure logs for ${organizationName}/${repositoryName}#${data.pullRequest.pullRequestNumber}: ${error}`,
          );
        }
      }

      const webhookFallback: string = data.webhookFailure
        ? CiFailureAutoRepair.buildWebhookFallbackSummary(data.webhookFailure)
        : "";

      const failingCheckNames: Array<string> = Array.from(
        new Set(
          [
            ...(report?.failingCheckNames || []),
            ...(data.webhookFailure?.name ? [data.webhookFailure.name] : []),
          ].filter(Boolean),
        ),
      );

      return {
        headSha: data.headSha || report?.headSha,
        failingCheckNames,
        failureSummary: report?.summaryText || webhookFallback,
      };
    }

    const connectionApi: CodeHostConnectionApi | null =
      await CodeHostAccess.getConnectionApi(data.codeRepository);

    if (!connectionApi) {
      return {
        failingCheckNames: [],
        failureSummary: "",
      };
    }

    if (data.hostType === CodeRepositoryType.GitLab && connectionApi.gitLab) {
      try {
        const report: GitLabFailingPipelineReport = await connectionApi.call(
          async () => {
            return await connectionApi.gitLab!.getFailingPipelineReport({
              project: connectionApi.gitLabProject,
              iid: data.pullRequest.pullRequestNumber!,
            });
          },
        );

        return {
          headSha: report.headSha,
          failingCheckNames: report.failingJobNames,
          failureSummary: report.summaryText,
        };
      } catch (error) {
        logger.warn(
          `Could not fetch GitLab failing pipeline logs for MR !${data.pullRequest.pullRequestNumber}: ${error}`,
        );
      }
    }

    if (data.hostType === CodeRepositoryType.Forgejo && connectionApi.forgejo) {
      try {
        const report: ForgejoFailingStatusReport = await connectionApi.call(
          async () => {
            return await connectionApi.forgejo!.getFailingStatuses({
              owner: connectionApi.owner,
              name: connectionApi.name,
              ref: data.headRefName,
            });
          },
        );

        return {
          headSha: report.headSha,
          failingCheckNames: report.failingCheckNames,
          failureSummary: report.summaryText,
        };
      } catch (error) {
        logger.warn(
          `Could not fetch Forgejo failing commit statuses for PR #${data.pullRequest.pullRequestNumber}: ${error}`,
        );
      }
    }

    return {
      failingCheckNames: [],
      failureSummary: "",
    };
  }

  private static async claimLock(key: string): Promise<boolean> {
    try {
      return await GlobalCache.setStringIfNotExists(
        CI_REPAIR_LOCK_NAMESPACE,
        key,
        "1",
        { expiresInSeconds: CI_REPAIR_LOCK_TTL_SECONDS },
      );
    } catch (error) {
      logger.debug(
        `Could not check CI failure auto-repair lock (${key}), continuing: ${error}`,
      );
      return true;
    }
  }

  private static async releaseLock(key: string): Promise<void> {
    try {
      await GlobalCache.deleteKey(CI_REPAIR_LOCK_NAMESPACE, key);
    } catch (error) {
      logger.debug(
        `Could not release CI failure auto-repair lock (${key}): ${error}`,
      );
    }
  }
}
