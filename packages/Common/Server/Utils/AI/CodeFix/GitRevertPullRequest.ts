import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import AIRunStatus, {
  AIRunStatusHelper,
} from "../../../../Types/AI/AIRunStatus";
import CarriedRecords, {
  CarriedRecordIds,
} from "../../../../Types/AI/CarriedRecords";
import { GitRevertTaskContext } from "../../../../Types/AI/CodeFixTaskContext";
import {
  CODE_TASK_LIMITS,
  CodeTaskBranchName,
  CodeTaskContextItem,
  CodeTaskContextType,
} from "../../../../Types/AI/CodeTask";
import FixProductionBaseline, {
  FixProductionRevertEvidence,
} from "../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import {
  CodeHost,
  CodeHostCapability,
  PullRequestTerm,
} from "../../../../Types/CodeRepository/CodeHost";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import {
  ProductionReviewPosting,
  ProductionReviewUtil,
} from "../../../../Types/CodeRepository/ProductionReview";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import OneUptimeDate from "../../../../Types/Date";
import BadDataException from "../../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../../../Types/Exception/NotFoundException";
import ObjectID from "../../../../Types/ObjectID";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../../Utils/Markdown/FeedMarkdown";
import { shortCommitSha } from "../../../../Utils/Telemetry/ChangeEventFields";
import { DashboardClientUrl } from "../../../EnvironmentConfig";
import GlobalCache from "../../../Infrastructure/GlobalCache";
import AIAgentTaskPullRequestService from "../../../Services/AIAgentTaskPullRequestService";
import AIRunService from "../../../Services/AIRunService";
import CodeRepositoryService from "../../../Services/CodeRepositoryService";
import CodeHostAccess, {
  CODE_HOST_REPOSITORY_SELECT,
  CodeHostReader,
} from "../../CodeRepository/CodeHost/CodeHostAccess";
import CodeHostCommits, {
  CodeHostCommitReader,
} from "../../CodeRepository/CodeHost/CodeHostCommits";
import {
  CodeHostBranch,
  CodeHostCommitFile,
  CodeHostCommitMade,
  CodeHostCommitSummary,
  CodeHostFileBlob,
  CodeHostFileContent,
  CodeHostFileExpected,
  CodeHostFileWrite,
  CodeHostOpenedPullRequest,
} from "../../CodeRepository/CodeHost/CodeHostTypes";
import CodeHostWriters, {
  CodeHostWriter,
  CodeHostWriterResult,
} from "../../CodeRepository/CodeHost/CodeHostWriter";
import GitHubCommits from "../../CodeRepository/GitHub/GitHubCommits";
import GitHubInstallationBinding from "../../CodeRepository/GitHub/GitHubInstallationBinding";
import { githubSafeText } from "../../CodeRepository/ProductionReview/ProductionReviewComposer";
import ProductionReviewHosts, {
  ProductionReviewHost,
} from "../../CodeRepository/ProductionReview/ProductionReviewHost";
import logger from "../../Logger";
import ProductBrandingText from "../../ProductBrandingText";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import CodeTaskAccess, {
  CODE_TASK_ASK_REFUSED_MESSAGE,
} from "../CodeTask/CodeTaskAccess";
import CodeTaskGate from "../CodeTask/CodeTaskGate";
import CodeTaskRuns from "../CodeTask/CodeTaskRuns";
import { untrustedLine } from "../SRE/UntrustedText";
import CiFailureLogSanitizer from "./CiFailureLogSanitizer";

/*
 * DETERMINISTIC GIT REVERT PULL REQUESTS FOR REGRESSED FIXES (Issue #13180).
 *
 * When a merged AI fix pull request is marked FixProductionStatus.Regressed by
 * FixProductionVerifier, operators can open a Git revert pull request in one
 * click without an LLM in the decision loop:
 *
 *   Tier 1 (Direct deterministic revert via CodeHostWriter):
 *     When the regressed merge commit only modified or removed <= 15 text
 *     files, AND every one of those files on the target base branch still
 *     matches the exact content/blob of the merge commit (proving zero later
 *     commits touched them, so restoring each file to its parent commit is a
 *     lossless, conflict-free revert), OneUptime creates a fresh revert branch
 *     (`oneuptime-revert-pr-...`), commits the pre-merge file contents with
 *     expected-blob concurrency guards, and opens the revert pull (or merge)
 *     request directly via CodeHostWriter (GitHub / GitLab / Forgejo).
 *
 *   Tier 2 (Safe Runner fallback via CodeTaskRuns):
 *     When direct API revert is ineligible (e.g. the commit added or renamed
 *     files requiring deletion, later commits modified the same files on the
 *     base branch, binary/truncated files, or a plain Git host without write
 *     APIs), OneUptime queues a deterministic CodeRequest revert task with the
 *     exact merge commit SHA, target branch, and carried private-record
 *     boundaries preserved so a Runner runs `git revert` safely.
 */

export const MAX_DIRECT_REVERT_FILES: number = 15;
export const MAX_REVERT_BRANCH_ATTEMPTS: number = 3;
export const REVERT_PR_LOCK_NAMESPACE: string = "fix-production-revert-pr";
export const REVERT_PR_LOCK_TTL_SECONDS: number = 120;

export const REVERT_PULL_REQUEST_NOT_FOUND_MESSAGE: string =
  "Pull request not found, or you do not have access to it.";

export interface DirectRevertEligibility {
  eligible: boolean;
  reason?: string | undefined;
}

export interface GitRevertPullRequestResult {
  mode: "Opened" | "Queued";
  alreadyExisted: boolean;
  branchName?: string | undefined;
  pullRequestUrl?: string | undefined;
  pullRequestNumber?: number | undefined;
  commitSha?: string | undefined;
  aiRunId?: ObjectID | undefined;
}

export interface BuildRevertPullRequestBodyInput {
  pullRequestNumber?: number | undefined;
  pullRequestUrl?: string | undefined;
  originalTitle?: string | undefined;
  mergeCommitSha: string;
  productionSummary?: string | undefined;
  deployedVersion?: string | undefined;
  deployedCommitSha?: string | undefined;
  taskUrl?: string | undefined;
  productName: string;
  posting: ProductionReviewPosting.Review | ProductionReviewPosting.Link;
  isPublicRepository: boolean | null;
  pullRequestTerm?: PullRequestTerm | undefined;
  omitTelemetrySummary?: boolean | undefined;
}

interface DirectRevertAttemptResult {
  opened: boolean;
  reason?: string | undefined;
  branchName?: string | undefined;
  pullRequestUrl?: string | undefined;
  pullRequestNumber?: number | undefined;
  commitSha?: string | undefined;
}

// Pure deterministic revert branch name (always starts with `oneuptime-`).
export function buildRevertBranchName(data: {
  pullRequestNumber?: number | undefined;
  mergeCommitSha: string;
  suffix?: number | undefined;
}): string {
  const shortSha: string = shortCommitSha(data.mergeCommitSha)
    .toLowerCase()
    .replace(/[^a-f0-9]/g, "")
    .slice(0, 12);
  const prPart: string =
    typeof data.pullRequestNumber === "number" &&
    Number.isSafeInteger(data.pullRequestNumber) &&
    data.pullRequestNumber > 0
      ? `pr-${data.pullRequestNumber}-`
      : "";
  const suffixPart: string =
    typeof data.suffix === "number" && data.suffix > 1 ? `-${data.suffix}` : "";

  const candidate: string =
    `oneuptime-revert-${prPart}${shortSha || "fix"}${suffixPart}`.slice(0, 100);

  return CodeTaskBranchName.isValid(candidate)
    ? candidate
    : `oneuptime-revert-fix${suffixPart}`;
}

export function buildRevertPullRequestTitle(data: {
  pullRequestNumber?: number | undefined;
  originalTitle?: string | undefined;
  mergeCommitSha: string;
  pullRequestTerm?: PullRequestTerm | undefined;
}): string {
  const prMark: string = data.pullRequestTerm === "merge request" ? "!" : "#";
  const prSuffix: string =
    typeof data.pullRequestNumber === "number" && data.pullRequestNumber > 0
      ? ` (${prMark}${data.pullRequestNumber})`
      : "";
  const cleanTitle: string = untrustedLine(data.originalTitle || "", 80)
    .replace(/"/g, "'")
    .trim();

  if (cleanTitle) {
    return `Revert "${cleanTitle}"${prSuffix}`.slice(0, 120);
  }

  return `Revert ${shortCommitSha(data.mergeCommitSha)}${prSuffix}`.slice(
    0,
    120,
  );
}

export function buildRevertCommitMessage(data: {
  pullRequestNumber?: number | undefined;
  originalTitle?: string | undefined;
  mergeCommitSha: string;
  pullRequestTerm?: PullRequestTerm | undefined;
}): string {
  const subject: string = buildRevertPullRequestTitle(data);

  return `${subject}\n\nThis reverts commit ${data.mergeCommitSha}.`;
}

export function buildRevertPullRequestBody(
  input: BuildRevertPullRequestBodyInput,
): string {
  const term: PullRequestTerm = input.pullRequestTerm || "pull request";
  const prMark: string = term === "merge request" ? "!" : "#";
  const productName: string = githubSafeText(
    input.productName || "OneUptime",
    80,
  );
  const shortSha: string = shortCommitSha(input.mergeCommitSha);
  // The number mid-line, where its "#" or "!" stays the code host's link to it.
  const heading: MarkdownText =
    typeof input.pullRequestNumber === "number" && input.pullRequestNumber > 0
      ? mdText`### ${productName}: Revert regressed ${term} ${prMark}${input.pullRequestNumber}`
      : mdText`### ${productName}: Revert regressed ${term} commit ${FeedMarkdown.code(shortSha)}`;

  const taskLink: MarkdownText | null = input.taskUrl
    ? FeedMarkdown.link(`View in ${productName}`, input.taskUrl)
    : null;

  const shouldHideTelemetry: boolean =
    input.posting === ProductionReviewPosting.Link ||
    Boolean(input.omitTelemetrySummary);

  const lines: Array<string> = [
    heading.toString(),
    mdText`Reverts commit ${FeedMarkdown.code(githubSafeText(input.mergeCommitSha, 64))} after production verification marked the merged fix as regressed.`.toString(),
  ];

  if (input.pullRequestUrl && input.pullRequestNumber) {
    lines.push(
      mdText`Original ${term}: ${FeedMarkdown.link(`${prMark}${input.pullRequestNumber}`, input.pullRequestUrl)}`.toString(),
    );
  }

  if (!shouldHideTelemetry) {
    const details: Array<MarkdownText> = [];

    if (input.deployedVersion) {
      details.push(
        mdText`**Deployed version:** ${FeedMarkdown.code(githubSafeText(input.deployedVersion, 80))}`,
      );
    } else if (input.deployedCommitSha) {
      details.push(
        mdText`**Deployed commit:** ${FeedMarkdown.code(githubSafeText(shortCommitSha(input.deployedCommitSha), 40))}`,
      );
    }

    if (input.productionSummary) {
      const redacted: string = CiFailureLogSanitizer.redactText(
        input.productionSummary,
      );
      details.push(
        mdText`**Production verdict:** ${githubSafeText(redacted, 400)}`,
      );
    }

    if (details.length > 0) {
      lines.push(
        mdText`**Why this revert was opened**\n${FeedMarkdown.bulletList(details)}`.toString(),
      );
    }
  }

  const footerBits: Array<string> = [];

  if (taskLink) {
    footerBits.push(taskLink.toString());
  }

  if (input.posting === ProductionReviewPosting.Link) {
    footerBits.push(
      input.isPublicRepository !== false
        ? "Production telemetry is omitted on public repositories by default."
        : "This repository is configured to post links only.",
    );
  }

  if (footerBits.length > 0) {
    lines.push(`<sub>${footerBits.join(" · ")}</sub>`);
  }

  return lines.join("\n\n");
}

export function buildRevertRunnerPrompt(data: {
  pullRequestNumber?: number | undefined;
  originalTitle?: string | undefined;
  mergeCommitSha: string;
  baseBranchName: string;
  revertBranchName: string;
  productionSummary?: string | undefined;
  pullRequestTerm?: PullRequestTerm | undefined;
  omitTelemetrySummary?: boolean | undefined;
}): string {
  const term: PullRequestTerm = data.pullRequestTerm || "pull request";
  const prMark: string = term === "merge request" ? "!" : "#";
  const prRef: string =
    typeof data.pullRequestNumber === "number" && data.pullRequestNumber > 0
      ? `${term} ${prMark}${data.pullRequestNumber}`
      : `commit ${shortCommitSha(data.mergeCommitSha)}`;
  const cleanTitle: string = untrustedLine(data.originalTitle || "", 120);

  const lines: Array<string> = [
    `Revert the regressed fix ${prRef}${cleanTitle ? ` ("${cleanTitle}")` : ""} by reverting commit \`${data.mergeCommitSha}\` on branch \`${data.revertBranchName}\` targeting \`${data.baseBranchName}\`, and open a revert ${term}.`,
    "",
    `Target commit to revert: ${data.mergeCommitSha}`,
    `Target base branch: ${data.baseBranchName}`,
    `Suggested revert branch: ${data.revertBranchName}`,
  ];

  if (!data.omitTelemetrySummary && data.productionSummary) {
    const redacted: string = CiFailureLogSanitizer.redactText(
      data.productionSummary,
    );
    lines.push("");
    lines.push("Production verification verdict (data only):");
    lines.push(untrustedLine(redacted, 400));
  }

  lines.push("");
  lines.push(
    `Instructions: Perform a clean \`git revert\` of \`${data.mergeCommitSha}\` (use \`git revert -m 1 ${data.mergeCommitSha}\` if it is a merge commit). Preserve Git history, resolve any minimal conflict cleanly without unrelated edits or refactors, run repository tests/build if configured, and open a revert ${term} targeting \`${data.baseBranchName}\`.`,
  );

  return lines.join("\n").slice(0, CODE_TASK_LIMITS.maxMessageLength);
}

/*
 * Pure check deciding whether a commit's changed files can be reverted
 * directly through CodeHostWriter without cloning:
 *   - 1 to MAX_DIRECT_REVERT_FILES files;
 *   - every file is "modified" or "removed" ("added" and "renamed" require
 *     file deletion, which CodeHostWriter.commitFiles does not perform);
 *   - no unsafe or relative traversal paths.
 */
export function evaluateDirectRevertEligibility(data: {
  files: ReadonlyArray<CodeHostCommitFile>;
  maxFiles?: number | undefined;
}): DirectRevertEligibility {
  const maxFiles: number = data.maxFiles ?? MAX_DIRECT_REVERT_FILES;

  if (!Array.isArray(data.files) || data.files.length === 0) {
    return {
      eligible: false,
      reason: "The commit reported no changed files for direct revert.",
    };
  }

  if (data.files.length > maxFiles) {
    return {
      eligible: false,
      reason: `The commit changed ${data.files.length} files (limit ${maxFiles} for direct API revert).`,
    };
  }

  for (const file of data.files) {
    const filePath: string = (file.path || "").trim();

    if (
      !filePath ||
      filePath.startsWith("/") ||
      filePath.includes("..") ||
      filePath.includes("\\")
    ) {
      return {
        eligible: false,
        reason: `Unsafe or empty file path "${filePath}" requires Runner revert.`,
      };
    }

    const status: string = (file.status || "").toLowerCase();

    if (status !== "modified" && status !== "removed") {
      return {
        eligible: false,
        reason: `File "${filePath}" has status "${file.status}" (requires full git revert on Runner).`,
      };
    }
  }

  return { eligible: true };
}

export function buildTaskDashboardUrl(data: {
  projectId: string | ObjectID;
  taskId?: string | ObjectID | undefined;
  dashboardUrl?: string | undefined;
}): string | undefined {
  if (!data.taskId) {
    return undefined;
  }

  const base: string = (
    data.dashboardUrl || DashboardClientUrl.toString()
  ).replace(/\/+$/, "");

  return `${base}/${data.projectId.toString()}/code/tasks/${data.taskId.toString()}`;
}

export default class GitRevertPullRequest {
  /*
   * Create (or idempotently return an existing) Git revert pull request for a
   * regressed merged AI fix pull request.
   *
   * Enforces:
   *   1. Pull request read access + private incident/alert read-audience rules
   *      through AIAgentTaskPullRequestService under the caller's props;
   *   2. Repository read & edit/ask permissions via CodeTaskAccess;
   *   3. Merged + Regressed state + valid mergeCommitSha;
   *   4. Idempotent dedupe against productionBaseline.revert + short Valkey
   *      concurrency fence;
   *   5. Tier 1 lossless direct revert via CodeHostWriter (zero conflicts,
   *      zero LLM tokens), cleanly falling back to Tier 2 Runner CodeRequest
   *      guarded by CodeTaskGate when direct revert is ineligible.
   */
  @CaptureSpan()
  public static async createRevertPullRequest(data: {
    projectId: ObjectID;
    pullRequestId: ObjectID;
    userId: ObjectID;
    props: DatabaseCommonInteractionProps;
    forceRunner?: boolean | undefined;
  }): Promise<GitRevertPullRequestResult> {
    // 1. Access check under caller's props (enforces tenant + AIRunOutputReadFilter).
    const accessible: AIAgentTaskPullRequest | null =
      await AIAgentTaskPullRequestService.findOneBy({
        query: {
          _id: data.pullRequestId.toString(),
          projectId: data.projectId,
        },
        select: {
          _id: true,
        },
        props: data.props,
      });

    if (!accessible || !accessible.id) {
      throw new NotFoundException(REVERT_PULL_REQUEST_NOT_FOUND_MESSAGE);
    }

    // 2. Read full server-only fields (including productionBaseline & mergeCommitSha).
    const pullRequest: AIAgentTaskPullRequest | null =
      await AIAgentTaskPullRequestService.findOneBy({
        query: {
          _id: data.pullRequestId.toString(),
          projectId: data.projectId,
        },
        select: {
          _id: true,
          projectId: true,
          aiRunId: true,
          codeRepositoryId: true,
          title: true,
          pullRequestNumber: true,
          pullRequestUrl: true,
          pullRequestState: true,
          mergeCommitSha: true,
          baseRefName: true,
          headRefName: true,
          productionStatus: true,
          productionCheck: true,
          productionSummary: true,
          productionBaseline: true,
          deployedVersion: true,
          deployedCommitSha: true,
          carriedIncidentIds: true,
          carriedAlertIds: true,
        },
        props: { isRoot: true },
      });

    if (!pullRequest || !pullRequest.id) {
      throw new NotFoundException(REVERT_PULL_REQUEST_NOT_FOUND_MESSAGE);
    }

    if (pullRequest.pullRequestState !== PullRequestState.Merged) {
      throw new BadDataException(
        "Only merged pull requests can be reverted with a Git revert pull request.",
      );
    }

    if (pullRequest.productionStatus !== FixProductionStatus.Regressed) {
      throw new BadDataException(
        "A Git revert pull request can only be opened for a fix marked as regressed in production.",
      );
    }

    const mergeCommitSha: string = (pullRequest.mergeCommitSha || "").trim();

    if (!GitHubCommits.isCommitSha(mergeCommitSha)) {
      throw new BadDataException(
        "This pull request did not record a valid merge commit SHA, so it cannot be reverted automatically.",
      );
    }

    if (!pullRequest.codeRepositoryId) {
      throw new BadDataException(
        "This pull request is not linked to a connected code repository.",
      );
    }

    // 3. Enforce repository read + edit/ask access under caller's props.
    const readableRepo: CodeRepository =
      await CodeTaskAccess.getReadableRepository({
        props: data.props,
        projectId: data.projectId,
        repositoryId: pullRequest.codeRepositoryId,
      });

    const canAsk: boolean = await CodeTaskAccess.canAskInRepository({
      props: data.props,
      projectId: data.projectId,
      repositoryId: pullRequest.codeRepositoryId,
    });

    if (!canAsk) {
      throw new NotAuthorizedException(CODE_TASK_ASK_REFUSED_MESSAGE);
    }

    // 4. Idempotent dedupe against an already-opened PR or active/completed revert task.
    const existingResult: GitRevertPullRequestResult | null =
      await GitRevertPullRequest.checkExistingRevert({
        projectId: data.projectId,
        revert: pullRequest.productionBaseline?.revert,
      });

    if (existingResult) {
      return existingResult;
    }

    // 5. Short distributed lock to prevent duplicate PRs from simultaneous clicks.
    const lockKey: string = `${data.projectId.toString()}:${pullRequest.id.toString()}`;
    const acquired: boolean = await GitRevertPullRequest.acquireLock(lockKey);

    if (!acquired) {
      const rechecked: GitRevertPullRequestResult | null =
        await GitRevertPullRequest.recheckExistingRevertFromDb({
          projectId: data.projectId,
          pullRequestId: pullRequest.id,
        });

      if (rechecked) {
        return rechecked;
      }

      throw new BadDataException(
        "A Git revert pull request is already being created for this fix. Please wait a moment and try again.",
      );
    }

    try {
      // Load full repository credentials/settings as root for host operations.
      const repository: CodeRepository | null =
        await CodeRepositoryService.findOneBy({
          query: {
            _id: pullRequest.codeRepositoryId.toString(),
            projectId: data.projectId,
          },
          select: {
            ...CODE_HOST_REPOSITORY_SELECT,
            name: true,
            isProductionReviewEnabled: true,
            productionReviewPullRequestContent: true,
          },
          props: { isRoot: true },
        });

      if (!repository || !repository.id) {
        throw new NotFoundException(
          "The repository linked to this pull request could not be found.",
        );
      }

      const originalRun: AIRun | null = pullRequest.aiRunId
        ? await GitRevertPullRequest.readOriginalRun({
            projectId: data.projectId,
            aiRunId: pullRequest.aiRunId,
          })
        : null;

      const carries: CarriedRecordIds =
        GitRevertPullRequest.collectCarriedRecords({
          pullRequest,
          originalRun,
        });
      const hasPrivateCarriedRecords: boolean = !CarriedRecords.isNone(carries);

      const rootTaskId: ObjectID | undefined =
        originalRun?.codeTaskId || pullRequest.aiRunId || undefined;
      const taskUrl: string | undefined = buildTaskDashboardUrl({
        projectId: data.projectId,
        taskId: rootTaskId,
      });

      // 6. Tier 1: try direct conflict-free revert via CodeHostWriter.
      if (!data.forceRunner) {
        const direct: DirectRevertAttemptResult =
          await GitRevertPullRequest.tryDirectCodeHostRevert({
            projectId: data.projectId,
            repository,
            pullRequest,
            mergeCommitSha,
            taskUrl,
            omitTelemetrySummary: hasPrivateCarriedRecords,
          });

        if (direct.opened && direct.pullRequestUrl) {
          const evidence: FixProductionRevertEvidence = {
            mode: "Opened",
            ...(direct.branchName ? { branchName: direct.branchName } : {}),
            pullRequestUrl: direct.pullRequestUrl,
            ...(direct.pullRequestNumber
              ? { pullRequestNumber: direct.pullRequestNumber }
              : {}),
            ...(direct.commitSha ? { commitSha: direct.commitSha } : {}),
            triggeredByUserId: data.userId.toString(),
            createdAt: OneUptimeDate.getCurrentDate().toISOString(),
          };

          await GitRevertPullRequest.persistRevertEvidence({
            pullRequest,
            evidence,
          });

          return {
            mode: "Opened",
            alreadyExisted: false,
            ...(direct.branchName ? { branchName: direct.branchName } : {}),
            pullRequestUrl: direct.pullRequestUrl,
            ...(direct.pullRequestNumber
              ? { pullRequestNumber: direct.pullRequestNumber }
              : {}),
            ...(direct.commitSha ? { commitSha: direct.commitSha } : {}),
          };
        }

        if (direct.reason) {
          logger.debug(
            `GitRevertPullRequest: falling back to Runner revert for PR ${pullRequest.id.toString()}: ${direct.reason}`,
          );
        }
      }

      // 7. Tier 2: queue deterministic Runner CodeRequest guarded by CodeTaskGate.
      await CodeTaskGate.assertCanStart({
        props: data.props,
        projectId: data.projectId,
        repository: readableRepo,
        canAsk: true,
      });

      const provider: CodeRepositoryType = CodeHost.readType(
        repository.repositoryHostedAt,
      );
      const pullRequestTerm: PullRequestTerm =
        provider === CodeRepositoryType.GitLab
          ? "merge request"
          : "pull request";
      const baseBranchName: string =
        (pullRequest.baseRefName || "").trim() ||
        (repository.mainBranchName || "").trim() ||
        "main";
      const revertBranchName: string = buildRevertBranchName({
        pullRequestNumber: pullRequest.pullRequestNumber,
        mergeCommitSha,
      });

      const message: string = buildRevertRunnerPrompt({
        pullRequestNumber: pullRequest.pullRequestNumber,
        originalTitle: pullRequest.title,
        mergeCommitSha,
        baseBranchName,
        revertBranchName,
        productionSummary: pullRequest.productionSummary,
        pullRequestTerm,
        omitTelemetrySummary: hasPrivateCarriedRecords,
      });

      const noteLines: Array<string> = [
        `Original pull request ID: ${pullRequest.id.toString()}`,
        ...(pullRequest.pullRequestNumber
          ? [`Original pull request number: ${pullRequest.pullRequestNumber}`]
          : []),
        ...(pullRequest.pullRequestUrl
          ? [
              `Original pull request URL: ${pullRequest.pullRequestUrl.toString()}`,
            ]
          : []),
        `Merge commit SHA to revert: ${mergeCommitSha}`,
        `Target base branch: ${baseBranchName}`,
        `Suggested revert branch: ${revertBranchName}`,
      ];

      const context: Array<CodeTaskContextItem> = [
        {
          type: CodeTaskContextType.Note,
          label: "Regressed fix revert details",
          text: noteLines.join("\n").slice(0, CODE_TASK_LIMITS.maxNoteLength),
        },
      ];

      const gitRevertContext: GitRevertTaskContext = {
        originalPullRequestId: pullRequest.id.toString(),
        ...(pullRequest.pullRequestNumber
          ? { originalPullRequestNumber: pullRequest.pullRequestNumber }
          : {}),
        originalMergeCommitSha: mergeCommitSha,
        revertBranchName,
        baseBranchName,
      };

      const createdRun: AIRun = await CodeTaskRuns.start({
        projectId: data.projectId,
        userId: data.userId,
        repository: readableRepo,
        message,
        context,
        baseBranch: baseBranchName,
        ...(originalRun?.triggeredByAiInsightId
          ? { triggeredByAiInsightId: originalRun.triggeredByAiInsightId }
          : {}),
        ...(originalRun?.triggeredByDataSecurityIssueId
          ? {
              triggeredByDataSecurityIssueId:
                originalRun.triggeredByDataSecurityIssueId,
            }
          : {}),
        ...(!CarriedRecords.isNone(carries) ? { carries } : {}),
        gitRevert: gitRevertContext,
      });

      if (!createdRun.id) {
        throw new BadDataException(
          "The Git revert pull request task could not be created.",
        );
      }

      const evidence: FixProductionRevertEvidence = {
        mode: "Queued",
        branchName: revertBranchName,
        aiRunId: createdRun.id.toString(),
        triggeredByUserId: data.userId.toString(),
        createdAt: OneUptimeDate.getCurrentDate().toISOString(),
      };

      await GitRevertPullRequest.persistRevertEvidence({
        pullRequest,
        evidence,
      });

      return {
        mode: "Queued",
        alreadyExisted: false,
        branchName: revertBranchName,
        aiRunId: createdRun.id,
      };
    } finally {
      await GitRevertPullRequest.releaseLock(lockKey);
    }
  }

  /*
   * Tier 1: Deterministic conflict-free revert directly via CodeHostWriter.
   * Never throws: returns { opened: false, reason } on any ineligibility or
   * host issue so caller can cleanly fall back to Tier 2 Runner.
   */
  public static async tryDirectCodeHostRevert(data: {
    projectId: ObjectID;
    repository: CodeRepository;
    pullRequest: AIAgentTaskPullRequest;
    mergeCommitSha: string;
    taskUrl?: string | undefined;
    omitTelemetrySummary?: boolean | undefined;
  }): Promise<DirectRevertAttemptResult> {
    try {
      const provider: CodeRepositoryType = CodeHost.readType(
        data.repository.repositoryHostedAt,
      );

      if (
        provider !== CodeRepositoryType.GitHub &&
        provider !== CodeRepositoryType.GitLab &&
        provider !== CodeRepositoryType.Forgejo
      ) {
        return {
          opened: false,
          reason: `Provider ${provider} does not support direct API revert.`,
        };
      }

      const writerResult: CodeHostWriterResult = await CodeHostWriters.open(
        data.repository,
      );

      if (!writerResult.writer) {
        return {
          opened: false,
          reason: `Code host writer unavailable (${writerResult.gap}).`,
        };
      }

      const writer: CodeHostWriter = writerResult.writer;
      const commitReader: CodeHostCommitReader | null =
        await GitRevertPullRequest.openCommitReader({
          projectId: data.projectId,
          repository: data.repository,
          provider,
        });

      if (!commitReader) {
        return {
          opened: false,
          reason: "Code host commit reader unavailable or not bound.",
        };
      }

      const reader: CodeHostReader | null =
        await CodeHostAccess.getReaderForRepository(data.repository);

      if (!reader) {
        return {
          opened: false,
          reason: "Code host file reader unavailable.",
        };
      }

      const commitData: {
        commit: CodeHostCommitSummary;
        files: Array<CodeHostCommitFile>;
      } = await commitReader.getCommit(data.mergeCommitSha);

      const eligibility: DirectRevertEligibility =
        evaluateDirectRevertEligibility({
          files: commitData.files,
        });

      if (!eligibility.eligible) {
        return { opened: false, reason: eligibility.reason };
      }

      const defaultBranch: string = await writer.getDefaultBranchName();
      const baseBranchName: string =
        (data.pullRequest.baseRefName || "").trim() ||
        defaultBranch ||
        (data.repository.mainBranchName || "").trim();

      if (!baseBranchName) {
        return {
          opened: false,
          reason: "Could not determine target base branch for revert.",
        };
      }

      const baseBranch: CodeHostBranch | null =
        await writer.getBranch(baseBranchName);

      if (!baseBranch) {
        return {
          opened: false,
          reason: `Base branch "${baseBranchName}" does not exist on host.`,
        };
      }

      // Verify zero drift on every file and load exact parent content.
      const parentRef: string = `${data.mergeCommitSha}~1`;
      const filesToWrite: Array<CodeHostFileWrite> = [];

      for (const file of commitData.files) {
        const status: string = file.status.toLowerCase();
        const filePath: string = file.path;

        const [onBase, atMerge, beforeMerge]: [
          CodeHostFileContent | null,
          CodeHostFileContent | null,
          CodeHostFileContent | null,
        ] = await Promise.all([
          reader.getFileContent({ branchName: baseBranchName, filePath }),
          reader.getFileContent({ branchName: data.mergeCommitSha, filePath }),
          reader.getFileContent({ branchName: parentRef, filePath }),
        ]);

        if (!beforeMerge) {
          return {
            opened: false,
            reason: `Could not read pre-merge content of "${filePath}" at ${parentRef}.`,
          };
        }

        if (status === "modified") {
          if (!onBase || !atMerge) {
            return {
              opened: false,
              reason: `File "${filePath}" could not be verified on ${baseBranchName} and ${data.mergeCommitSha}.`,
            };
          }

          if (onBase.content !== atMerge.content) {
            return {
              opened: false,
              reason: `File "${filePath}" was modified after commit ${shortCommitSha(data.mergeCommitSha)}.`,
            };
          }

          if (
            onBase.blobSha &&
            atMerge.blobSha &&
            onBase.blobSha !== atMerge.blobSha
          ) {
            return {
              opened: false,
              reason: `File "${filePath}" blob diverged after commit ${shortCommitSha(data.mergeCommitSha)}.`,
            };
          }
        } else if (status === "removed") {
          if (onBase !== null) {
            return {
              opened: false,
              reason: `Removed file "${filePath}" was re-created after commit ${shortCommitSha(data.mergeCommitSha)}.`,
            };
          }
        }

        filesToWrite.push({
          filePath,
          content: beforeMerge.content,
        });
      }

      // Determine public-repo privacy posting before composing PR body (fail-closed).
      const { posting, isPublic } =
        await GitRevertPullRequest.resolvePrivacyPosting({
          projectId: data.projectId,
          repository: data.repository,
          provider,
        });

      // Create a fresh revert branch without overwriting any existing branch.
      let revertBranchName: string | null = null;

      for (
        let attempt: number = 1;
        attempt <= MAX_REVERT_BRANCH_ATTEMPTS;
        attempt++
      ) {
        const candidate: string = buildRevertBranchName({
          pullRequestNumber: data.pullRequest.pullRequestNumber,
          mergeCommitSha: data.mergeCommitSha,
          suffix: attempt > 1 ? attempt : undefined,
        });

        if (candidate === baseBranchName || candidate === defaultBranch) {
          continue;
        }

        const created: boolean = await writer.createBranch({
          branchName: candidate,
          fromBranchName: baseBranchName,
        });

        if (created) {
          revertBranchName = candidate;
          break;
        }
      }

      if (!revertBranchName) {
        return {
          opened: false,
          reason: "Could not allocate a unique revert branch name on the host.",
        };
      }

      const filePaths: Array<string> = filesToWrite.map(
        (file: CodeHostFileWrite): string => {
          return file.filePath;
        },
      );
      const blobs: Array<CodeHostFileBlob> = await writer.getFileBlobShas({
        branchName: revertBranchName,
        filePaths,
      });

      const expected: Array<CodeHostFileExpected> = [];

      for (const blob of blobs) {
        if ("failure" in blob) {
          return {
            opened: false,
            reason: `Could not read expected blob for "${blob.filePath}" on revert branch: ${blob.failure}`,
          };
        }

        expected.push({
          filePath: blob.filePath,
          blobSha: blob.blobSha,
          ...(blob.lastCommitId ? { lastCommitId: blob.lastCommitId } : {}),
        });
      }

      const commitMessage: string = buildRevertCommitMessage({
        pullRequestNumber: data.pullRequest.pullRequestNumber,
        originalTitle: data.pullRequest.title,
        mergeCommitSha: data.mergeCommitSha,
        pullRequestTerm: writer.pullRequestTerm,
      });

      const commitMade: CodeHostCommitMade = await writer.commitFiles({
        branchName: revertBranchName,
        commitMessage,
        files: filesToWrite,
        expected,
      });

      const title: string = buildRevertPullRequestTitle({
        pullRequestNumber: data.pullRequest.pullRequestNumber,
        originalTitle: data.pullRequest.title,
        mergeCommitSha: data.mergeCommitSha,
        pullRequestTerm: writer.pullRequestTerm,
      });

      const body: string = buildRevertPullRequestBody({
        pullRequestNumber: data.pullRequest.pullRequestNumber,
        pullRequestUrl: data.pullRequest.pullRequestUrl?.toString(),
        originalTitle: data.pullRequest.title,
        mergeCommitSha: data.mergeCommitSha,
        productionSummary: data.pullRequest.productionSummary,
        deployedVersion: data.pullRequest.deployedVersion,
        deployedCommitSha: data.pullRequest.deployedCommitSha,
        taskUrl: data.taskUrl,
        productName: ProductBrandingText.getProductName(),
        posting,
        isPublicRepository: isPublic,
        pullRequestTerm: writer.pullRequestTerm,
        omitTelemetrySummary: data.omitTelemetrySummary,
      });

      const opened: CodeHostOpenedPullRequest = await writer.openPullRequest({
        baseBranchName,
        headBranchName: revertBranchName,
        title,
        body,
      });

      return {
        opened: true,
        branchName: revertBranchName,
        pullRequestUrl: opened.htmlUrl,
        pullRequestNumber: opened.number,
        commitSha: commitMade.commitSha,
      };
    } catch (error) {
      return {
        opened: false,
        reason: error instanceof Error ? error.message : String(error),
      };
    }
  }

  private static async openCommitReader(data: {
    projectId: ObjectID;
    repository: CodeRepository;
    provider: CodeRepositoryType;
  }): Promise<CodeHostCommitReader | null> {
    if (data.provider === CodeRepositoryType.GitHub) {
      if (
        !data.repository.gitHubAppInstallationId ||
        !data.repository.organizationName ||
        !data.repository.repositoryName
      ) {
        return null;
      }

      const isBound: boolean =
        await GitHubInstallationBinding.isInstallationBoundToProject({
          projectId: data.projectId,
          installationId: data.repository.gitHubAppInstallationId,
        });

      if (!isBound) {
        return null;
      }

      return CodeHostCommits.gitHub({
        installationId: data.repository.gitHubAppInstallationId,
        organizationName: data.repository.organizationName,
        repositoryName: data.repository.repositoryName,
      });
    }

    if (
      (data.provider === CodeRepositoryType.GitLab ||
        data.provider === CodeRepositoryType.Forgejo) &&
      data.repository.id
    ) {
      return await CodeHostCommits.openForRepository({
        projectId: data.projectId,
        repositoryId: data.repository.id,
      });
    }

    return null;
  }

  private static async resolvePrivacyPosting(data: {
    projectId: ObjectID;
    repository: CodeRepository;
    provider: CodeRepositoryType;
  }): Promise<{
    posting: ProductionReviewPosting.Review | ProductionReviewPosting.Link;
    isPublic: boolean | null;
  }> {
    let isPublic: boolean | null = null;

    if (CodeHost.can(data.provider, CodeHostCapability.ProductionReview)) {
      try {
        let host: ProductionReviewHost | null = null;

        if (data.provider === CodeRepositoryType.GitHub) {
          if (
            data.repository.gitHubAppInstallationId &&
            data.repository.organizationName &&
            data.repository.repositoryName &&
            (await GitHubInstallationBinding.isInstallationBoundToProject({
              projectId: data.projectId,
              installationId: data.repository.gitHubAppInstallationId,
            }))
          ) {
            host = ProductionReviewHosts.gitHub({
              installationId: data.repository.gitHubAppInstallationId,
              organizationName: data.repository.organizationName,
              repositoryName: data.repository.repositoryName,
            });
          }
        } else {
          host = await ProductionReviewHosts.openPolled(data.repository);
        }

        if (host) {
          isPublic = await host.isRepositoryPublic();
        }
      } catch (error) {
        logger.debug(
          `GitRevertPullRequest: could not determine visibility of repository ${data.repository.id?.toString()} (treating as public): ${error}`,
        );
        isPublic = null;
      }
    }

    const posting:
      | ProductionReviewPosting.Review
      | ProductionReviewPosting.Link = ProductionReviewUtil.getPosting({
      content: data.repository.productionReviewPullRequestContent,
      isPublic,
    });

    return { posting, isPublic };
  }

  private static async checkExistingRevert(data: {
    projectId: ObjectID;
    revert?: FixProductionRevertEvidence | undefined;
  }): Promise<GitRevertPullRequestResult | null> {
    const revert: FixProductionRevertEvidence | undefined = data.revert;

    if (!revert) {
      return null;
    }

    if (revert.mode === "Opened" && revert.pullRequestUrl) {
      return {
        mode: "Opened",
        alreadyExisted: true,
        ...(revert.branchName ? { branchName: revert.branchName } : {}),
        pullRequestUrl: revert.pullRequestUrl,
        ...(revert.pullRequestNumber
          ? { pullRequestNumber: revert.pullRequestNumber }
          : {}),
        ...(revert.commitSha ? { commitSha: revert.commitSha } : {}),
      };
    }

    if (
      revert.mode === "Queued" &&
      revert.aiRunId &&
      ObjectID.isValidUUID(revert.aiRunId)
    ) {
      const existingRun: AIRun | null = await AIRunService.findOneBy({
        query: {
          _id: revert.aiRunId,
          projectId: data.projectId,
        },
        select: {
          _id: true,
          status: true,
        },
        props: { isRoot: true },
      });

      if (
        existingRun?.id &&
        (!existingRun.status ||
          !AIRunStatusHelper.isTerminalStatus(existingRun.status) ||
          existingRun.status === AIRunStatus.Completed)
      ) {
        return {
          mode: "Queued",
          alreadyExisted: true,
          ...(revert.branchName ? { branchName: revert.branchName } : {}),
          aiRunId: existingRun.id,
        };
      }
    }

    return null;
  }

  private static async recheckExistingRevertFromDb(data: {
    projectId: ObjectID;
    pullRequestId: ObjectID;
  }): Promise<GitRevertPullRequestResult | null> {
    const fresh: AIAgentTaskPullRequest | null =
      await AIAgentTaskPullRequestService.findOneBy({
        query: {
          _id: data.pullRequestId.toString(),
          projectId: data.projectId,
        },
        select: {
          _id: true,
          productionBaseline: true,
        },
        props: { isRoot: true },
      });

    return await GitRevertPullRequest.checkExistingRevert({
      projectId: data.projectId,
      revert: fresh?.productionBaseline?.revert,
    });
  }

  private static async readOriginalRun(data: {
    projectId: ObjectID;
    aiRunId: ObjectID;
  }): Promise<AIRun | null> {
    const run: AIRun | null = await AIRunService.findOneBy({
      query: {
        _id: data.aiRunId.toString(),
        projectId: data.projectId,
      },
      select: {
        _id: true,
        projectId: true,
        codeTaskId: true,
        codeFixTaskType: true,
        taskContext: true,
        triggeredByIncidentId: true,
        triggeredByAlertId: true,
        triggeredByAiInsightId: true,
        triggeredByTelemetryExceptionId: true,
        triggeredByDataSecurityIssueId: true,
        carriedIncidentIds: true,
        carriedAlertIds: true,
      },
      props: { isRoot: true },
    });

    if (!run) {
      return null;
    }

    const runId: string = run.id?.toString() || String(run._id || "");

    if (run.codeTaskId && run.codeTaskId.toString() !== runId) {
      const firstTurn: AIRun | null = await AIRunService.findOneBy({
        query: {
          _id: run.codeTaskId.toString(),
          projectId: data.projectId,
        },
        select: {
          _id: true,
          triggeredByIncidentId: true,
          triggeredByAlertId: true,
          triggeredByAiInsightId: true,
          triggeredByDataSecurityIssueId: true,
          carriedIncidentIds: true,
          carriedAlertIds: true,
          taskContext: true,
        },
        props: { isRoot: true },
      });

      if (firstTurn) {
        if (!run.triggeredByAiInsightId && firstTurn.triggeredByAiInsightId) {
          run.triggeredByAiInsightId = firstTurn.triggeredByAiInsightId;
        }
        if (
          !run.triggeredByDataSecurityIssueId &&
          firstTurn.triggeredByDataSecurityIssueId
        ) {
          run.triggeredByDataSecurityIssueId =
            firstTurn.triggeredByDataSecurityIssueId;
        }
        const merged: CarriedRecordIds = CarriedRecords.merge(
          CarriedRecords.ofRow(run),
          CarriedRecords.ofRow(firstTurn),
          CarriedRecords.ofTaskContext(firstTurn.taskContext),
          CarriedRecords.of({
            incidentIds: [firstTurn.triggeredByIncidentId],
            alertIds: [firstTurn.triggeredByAlertId],
          }),
        );
        CarriedRecords.writeTo(run, merged);
      }
    }

    return run;
  }

  public static collectCarriedRecords(data: {
    pullRequest: Pick<
      AIAgentTaskPullRequest,
      "carriedIncidentIds" | "carriedAlertIds"
    >;
    originalRun?: Pick<
      AIRun,
      | "carriedIncidentIds"
      | "carriedAlertIds"
      | "triggeredByIncidentId"
      | "triggeredByAlertId"
      | "taskContext"
    > | null;
  }): CarriedRecordIds {
    return CarriedRecords.merge(
      CarriedRecords.ofRow(data.pullRequest),
      data.originalRun ? CarriedRecords.ofRow(data.originalRun) : null,
      data.originalRun
        ? CarriedRecords.ofTaskContext(data.originalRun.taskContext)
        : null,
      data.originalRun
        ? CarriedRecords.of({
            incidentIds: [data.originalRun.triggeredByIncidentId],
            alertIds: [data.originalRun.triggeredByAlertId],
          })
        : null,
    );
  }

  private static async persistRevertEvidence(data: {
    pullRequest: AIAgentTaskPullRequest;
    evidence: FixProductionRevertEvidence;
  }): Promise<void> {
    if (!data.pullRequest.id) {
      return;
    }

    const updatedBaseline: FixProductionBaseline = {
      ...(data.pullRequest.productionBaseline || {}),
      revert: data.evidence,
    };

    try {
      await AIAgentTaskPullRequestService.updateOneById({
        id: data.pullRequest.id,
        data: {
          productionBaseline: updatedBaseline,
        } as never,
        props: { isRoot: true },
      });
      data.pullRequest.productionBaseline = updatedBaseline;
    } catch (error) {
      logger.error(
        `GitRevertPullRequest: failed to persist revert evidence on PR ${data.pullRequest.id.toString()}: ${error}`,
      );
    }
  }

  private static async acquireLock(key: string): Promise<boolean> {
    try {
      return await GlobalCache.setStringIfNotExists(
        REVERT_PR_LOCK_NAMESPACE,
        key,
        "1",
        {
          expiresInSeconds: REVERT_PR_LOCK_TTL_SECONDS,
        },
      );
    } catch (error) {
      logger.debug(
        `GitRevertPullRequest: dedupe lock unavailable for ${key} (proceeding with DB dedupe): ${error}`,
      );
      return true;
    }
  }

  private static async releaseLock(key: string): Promise<void> {
    try {
      await GlobalCache.deleteKey(REVERT_PR_LOCK_NAMESPACE, key);
    } catch (error) {
      logger.debug(
        `GitRevertPullRequest: could not release lock for ${key}: ${error}`,
      );
    }
  }
}
