import ChangeEvent from "../../../../../Models/AnalyticsModels/ChangeEvent";
import AIInsight from "../../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../../Models/DatabaseModels/AIRun";
import CodeRepository from "../../../../../Models/DatabaseModels/CodeRepository";
import Project from "../../../../../Models/DatabaseModels/Project";
import AIInsightEvidence, {
  DeployRegressionInsightEvidence,
  DeployRegressionOffendingPullRequest,
  DeployRegressionPostedComment,
  DeployRegressionResponseEvidence,
  DeployRegressionRevertProposalEvidence,
  DeployRegressionRollbackProposalEvidence,
} from "../../../../../Types/AI/AIInsightEvidence";
import AIInsightStatus from "../../../../../Types/AI/AIInsightStatus";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import {
  CODE_TASK_LIMITS,
  CodeTaskContextItem,
  CodeTaskContextType,
} from "../../../../../Types/AI/CodeTask";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import InBetween from "../../../../../Types/BaseDatabase/InBetween";
import LessThan from "../../../../../Types/BaseDatabase/LessThan";
import SortOrder from "../../../../../Types/BaseDatabase/SortOrder";
import {
  CodeHost,
  CodeHostCapability,
  PullRequestTerm,
} from "../../../../../Types/CodeRepository/CodeHost";
import CodeRepositoryType from "../../../../../Types/CodeRepository/CodeRepositoryType";
import {
  ProductionReviewPosting,
  ProductionReviewUtil,
} from "../../../../../Types/CodeRepository/ProductionReview";
import LIMIT_MAX from "../../../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../../../Types/Date";
import Dictionary from "../../../../../Types/Dictionary";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import ObjectID from "../../../../../Types/ObjectID";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../../../Utils/Markdown/FeedMarkdown";
import {
  ChangeEventFields,
  readChangeEventFields,
  shortCommitSha,
} from "../../../../../Utils/Telemetry/ChangeEventFields";
import { DashboardClientUrl } from "../../../../EnvironmentConfig";
import GlobalCache from "../../../../Infrastructure/GlobalCache";
import AIInsightService from "../../../../Services/AIInsightService";
import ChangeEventService from "../../../../Services/ChangeEventService";
import CodeRepositoryService from "../../../../Services/CodeRepositoryService";
import { CODE_HOST_REPOSITORY_SELECT } from "../../../CodeRepository/CodeHost/CodeHostAccess";
import CodeHostCommits, {
  CodeHostCommitReader,
  RepositoryAddress,
} from "../../../CodeRepository/CodeHost/CodeHostCommits";
import {
  CodeHostComment,
  CodeHostCommitRange,
  CodeHostCommitSummary,
  CodeHostPullRequestSummary,
} from "../../../CodeRepository/CodeHost/CodeHostTypes";
import GitHubInstallationBinding from "../../../CodeRepository/GitHub/GitHubInstallationBinding";
import {
  MAX_LISTED_IN_COMMENT,
  formatCount,
  formatDuration,
  formatPercent,
  githubSafeCell,
  githubSafeText,
} from "../../../CodeRepository/ProductionReview/ProductionReviewComposer";
import ProductionReviewHosts, {
  ProductionReviewHost,
} from "../../../CodeRepository/ProductionReview/ProductionReviewHost";
import logger from "../../../Logger";
import McpEventBroadcaster from "../../../Mcp/McpEventBroadcaster";
import ProductBrandingText from "../../../ProductBrandingText";
import CaptureSpan from "../../../Telemetry/CaptureSpan";
import FixRunBudget, { FixRunBudgetDecision } from "../../CodeFix/FixRunBudget";
import OpenPullRequestCap, {
  OpenPullRequestCapDecision,
} from "../../CodeFix/OpenPullRequestCap";
import CodeTaskAccess from "../../CodeTask/CodeTaskAccess";
import CodeTaskGate from "../../CodeTask/CodeTaskGate";
import CodeTaskRuns from "../../CodeTask/CodeTaskRuns";
import CodeTaskThread from "../../CodeTask/CodeTaskThread";
import ChangeRollback, {
  KubernetesRollbackProposalResult,
} from "../../Remediation/ChangeRollback";
import TelemetryAiFix from "../../TelemetryAi/TelemetryAiFix";
import { isPreviousDeployOf } from "../../Toolbox/ChangeTools";
import {
  CHANGE_GROUP_WINDOW_MINUTES,
  RecordedChange,
  toRecordedChange,
} from "../RecentChangesContext";
import { untrustedLine } from "../UntrustedText";

/*
 * DEPLOY REGRESSION RESPONDER.
 *
 * Connects deterministic DeployRegressionDetector findings to immediate
 * remediation options without an LLM in the decision loop:
 *
 *   1. Resolve the offending pull (or merge) request(s) from the deploy's
 *      commitSha and the service's previous deploy commitSha via
 *      CodeHostCommits.
 *   2. When the deploy corresponds to a Kubernetes rollout, propose a
 *      deterministic human-approved `kubectl rollout undo` action via
 *      ChangeRollback.proposeKubernetesRollback (Suggest mode, never
 *      auto-executed). Otherwise build a deterministic Git revert PR proposal
 *      for one-click creation, and when the project has opted into automatic
 *      insight fix tasks (`Project.enableInsightFixTasks === true`), queue
 *      the revert PR CodeRequest run automatically under the standard budget,
 *      open-PR cap, readiness gate, and dedupe checks.
 *   3. When the repository has opted in (`CodeRepository.isProductionReviewEnabled === true`),
 *      post a structured production-regression alert comment on each offending
 *      PR, obeying the exact same public-repository privacy rules as
 *      ProductionReview (`ProductionReviewUtil.getPosting`: link-only on
 *      public or unknown-visibility repositories unless explicitly configured
 *      to `ReviewEvenIfPublic`, and strictly aggregate telemetry — never raw
 *      exception messages, log lines, or secrets).
 *
 * Quiet-inbox rule: insights never page, never open incidents, and never post
 * to Slack/Teams incident channels.
 */

export const DEPLOY_REGRESSION_COMMENT_MARKER_PREFIX: string =
  "<!-- oneuptime-deploy-regression:";

// Caps to keep host API calls, PR comments, and revert prompts bounded.
export const MAX_RESOLVED_OFFENDING_PRS: number = 10;
export const MAX_PR_COMMENTS_PER_DEPLOY: number = 5;
export const MAX_COMMIT_PR_LOOKUPS: number = 10;
export const MAX_REVERT_COMMITS: number = 20;

// How many earlier ChangeEvents of the same service to inspect for the previous deploy commit.
const PREVIOUS_DEPLOYS_SEARCHED: number = 20;

// Valkey dedupe TTL for PR alert comments and auto revert PRs (7 days).
const DEDUPE_TTL_SECONDS: number = 7 * 24 * 60 * 60;
const PR_COMMENT_DEDUPE_NAMESPACE: string = "deploy-regression-pr-comment";
const REVERT_PR_DEDUPE_NAMESPACE: string = "deploy-regression-revert-pr";

export interface DeployRegressionCommentInput {
  evidence: DeployRegressionInsightEvidence;
  serviceName?: string | undefined;
  insightUrl: string;
  productName: string;
  posting: ProductionReviewPosting.Review | ProductionReviewPosting.Link;
  pullRequestTerm?: PullRequestTerm | undefined;
  commitSha?: string | undefined;
  previousCommitSha?: string | undefined;
  rollbackProposal?: DeployRegressionRollbackProposalEvidence | undefined;
  revertProposal?: DeployRegressionRevertProposalEvidence | undefined;
  isPublicRepository: boolean | null;
}

export interface DeployRegressionResponseResult {
  response?: DeployRegressionResponseEvidence | undefined;
  fixAiRunId?: ObjectID | undefined;
  rollbackSuggestionId?: ObjectID | undefined;
}

export interface DeployRegressionRevertTriggerResult {
  aiRunId: ObjectID;
  alreadyExisted: boolean;
}

interface ResolvedDeployContext {
  changeTime: Date | null;
  serviceId?: ObjectID | undefined;
  fields: ChangeEventFields;
  commitSha?: string | undefined;
  previousCommitSha?: string | undefined;
}

interface ExtractedOffendingPullRequests {
  pullRequests: Array<DeployRegressionOffendingPullRequest>;
  revertCommitShas: Array<string>;
  isRollbackOrNoop: boolean;
}

/*
 * Parse a PR or MR number from a change event's `pullRequest` attribute
 * ("42", "#42", "!42", or a GitHub/GitLab/Forgejo pull/merge request URL).
 */
export function parsePullRequestNumberFromField(
  value: string | null | undefined,
): number | null {
  const text: string = (value || "").trim();

  if (!text || text.length > 500) {
    return null;
  }

  const direct: RegExpMatchArray | null = text.match(/^[#!]?([1-9]\d{0,8})$/);

  if (direct && direct[1]) {
    const parsed: number = Number.parseInt(direct[1], 10);
    return Number.isSafeInteger(parsed) && parsed > 0 ? parsed : null;
  }

  const fromUrl: RegExpMatchArray | null = text.match(
    /\/(?:pull|pulls|merge_requests)\/([1-9]\d{0,8})(?:\/|$|[?#])/i,
  );

  if (fromUrl && fromUrl[1]) {
    const parsed: number = Number.parseInt(fromUrl[1], 10);
    return Number.isSafeInteger(parsed) && parsed > 0 ? parsed : null;
  }

  return null;
}

export function buildDeployRegressionCommentMarker(changeId: string): string {
  const safeId: string = (changeId || "")
    .replace(/[^a-zA-Z0-9_-]/g, "")
    .replace(/-{2,}/g, "-");
  return `${DEPLOY_REGRESSION_COMMENT_MARKER_PREFIX}${safeId} -->`;
}

export function buildDeployRegressionInsightUrl(data: {
  projectId: string | ObjectID;
  insightId: string | ObjectID;
  dashboardUrl?: string | undefined;
}): string {
  const base: string = (
    data.dashboardUrl || DashboardClientUrl.toString()
  ).replace(/\/+$/, "");

  return `${base}/${data.projectId.toString()}/ai/insights/${data.insightId.toString()}`;
}

/*
 * Deterministically resolve the offending pull/merge requests and commit SHAs
 * from a host compare range (or single commit fallback), deduped and capped.
 * A deploy whose compare status is "behind" or "identical" is already a
 * rollback or no-op and yields no offending PRs or revert commits.
 */
export function extractOffendingPullRequests(data: {
  range?: CodeHostCommitRange | undefined;
  singleCommit?: CodeHostCommitSummary | undefined;
  pullRequestsByCommit?:
    | ReadonlyMap<string, ReadonlyArray<CodeHostPullRequestSummary>>
    | undefined;
  explicitPullRequestNumber?: number | null | undefined;
  fallbackCommitSha?: string | undefined;
  maxPullRequests?: number | undefined;
  maxRevertCommits?: number | undefined;
}): ExtractedOffendingPullRequests {
  const maxPullRequests: number =
    data.maxPullRequests ?? MAX_RESOLVED_OFFENDING_PRS;
  const maxRevertCommits: number = data.maxRevertCommits ?? MAX_REVERT_COMMITS;

  if (
    data.range &&
    (data.range.status === "behind" || data.range.status === "identical")
  ) {
    return {
      pullRequests: [],
      revertCommitShas: [],
      isRollbackOrNoop: true,
    };
  }

  const commits: Array<CodeHostCommitSummary> = data.range
    ? data.range.commits
    : data.singleCommit
      ? [data.singleCommit]
      : [];

  const revertCommitShas: Array<string> = [];
  const seenShas: Set<string> = new Set<string>();

  for (const commit of commits) {
    const sha: string = (commit.sha || "").trim();

    if (!sha || seenShas.has(sha.toLowerCase())) {
      continue;
    }

    seenShas.add(sha.toLowerCase());

    if (revertCommitShas.length < maxRevertCommits) {
      revertCommitShas.push(sha);
    }
  }

  if (revertCommitShas.length === 0 && data.fallbackCommitSha) {
    const sha: string = data.fallbackCommitSha.trim();

    if (sha) {
      revertCommitShas.push(sha);
    }
  }

  const byNumber: Map<number, DeployRegressionOffendingPullRequest> = new Map();

  const recordPr: (entry: {
    number: number;
    title?: string | undefined;
    url?: string | undefined;
    authorLogin?: string | undefined;
    mergedAt?: string | undefined;
    commitSha?: string | undefined;
  }) => void = (entry: {
    number: number;
    title?: string | undefined;
    url?: string | undefined;
    authorLogin?: string | undefined;
    mergedAt?: string | undefined;
    commitSha?: string | undefined;
  }): void => {
    if (!Number.isSafeInteger(entry.number) || entry.number <= 0) {
      return;
    }

    const existing: DeployRegressionOffendingPullRequest | undefined =
      byNumber.get(entry.number);

    if (existing) {
      if (!existing.title && entry.title) {
        existing.title = entry.title;
      }

      if (!existing.url && entry.url) {
        existing.url = entry.url;
      }

      if (!existing.authorLogin && entry.authorLogin) {
        existing.authorLogin = entry.authorLogin;
      }

      if (!existing.mergedAt && entry.mergedAt) {
        existing.mergedAt = entry.mergedAt;
      }

      if (entry.commitSha && !existing.commitShas.includes(entry.commitSha)) {
        existing.commitShas.push(entry.commitSha);
      }

      return;
    }

    if (byNumber.size >= maxPullRequests) {
      return;
    }

    byNumber.set(entry.number, {
      number: entry.number,
      ...(entry.title ? { title: entry.title } : {}),
      ...(entry.url ? { url: entry.url } : {}),
      ...(entry.authorLogin ? { authorLogin: entry.authorLogin } : {}),
      ...(entry.mergedAt ? { mergedAt: entry.mergedAt } : {}),
      commitShas: entry.commitSha ? [entry.commitSha] : [],
    });
  };

  for (const commit of commits) {
    const sha: string = (commit.sha || "").trim();
    const summaries: ReadonlyArray<CodeHostPullRequestSummary> =
      data.pullRequestsByCommit?.get(sha) || [];

    for (const summary of summaries) {
      recordPr({
        number: summary.number,
        title: summary.title,
        url: summary.url,
        authorLogin: summary.authorLogin,
        mergedAt: summary.mergedAt,
        commitSha: sha,
      });
    }

    for (const prNumber of commit.pullRequestNumbers || []) {
      recordPr({
        number: prNumber,
        commitSha: sha,
      });
    }
  }

  // Also include PR summaries keyed by fallbackCommitSha when commit list was empty.
  if (commits.length === 0 && data.fallbackCommitSha) {
    const fallbackSha: string = data.fallbackCommitSha.trim();
    const summaries: ReadonlyArray<CodeHostPullRequestSummary> =
      data.pullRequestsByCommit?.get(fallbackSha) || [];

    for (const summary of summaries) {
      recordPr({
        number: summary.number,
        title: summary.title,
        url: summary.url,
        authorLogin: summary.authorLogin,
        mergedAt: summary.mergedAt,
        commitSha: fallbackSha,
      });
    }
  }

  if (data.explicitPullRequestNumber && data.explicitPullRequestNumber > 0) {
    recordPr({
      number: data.explicitPullRequestNumber,
      commitSha: revertCommitShas[0],
    });
  }

  return {
    pullRequests: Array.from(byNumber.values()),
    revertCommitShas,
    isRollbackOrNoop: false,
  };
}

function errorRatePercent(errorSpanCount: number, spanCount: number): number {
  if (!Number.isFinite(spanCount) || spanCount <= 0) {
    return 0;
  }

  return (Math.max(0, errorSpanCount) / spanCount) * 100;
}

/*
 * Compose the production-regression alert comment posted on an offending PR.
 *
 * Privacy contract (matching ProductionReviewComposer):
 *   - `ProductionReviewPosting.Link` (default on public or unknown-visibility
 *     repositories, or when the repo picked `Link`): posts ONLY a neutral
 *     notice and a link into OneUptime — zero service names, zero telemetry
 *     numbers, zero exception types, zero cluster/deployment details.
 *   - `ProductionReviewPosting.Review` (private repositories by default, or
 *     `ReviewEvenIfPublic`): posts aggregate metrics (error rate, p99 latency,
 *     exception counts, new exception type names only), reasons, and the
 *     remediation status (Kubernetes rollback proposal or Git revert PR).
 *     Every untrusted value is escaped via githubSafeText/githubSafeCell +
 *     FeedMarkdown so `@` mentions, injected links, and table pipes are safe.
 */
export function composeDeployRegressionComment(
  input: DeployRegressionCommentInput,
): string {
  const term: PullRequestTerm = input.pullRequestTerm || "pull request";
  const productName: string = githubSafeText(
    input.productName || "OneUptime",
    80,
  );
  const marker: string = buildDeployRegressionCommentMarker(
    input.evidence.changeId,
  );
  const insightLink: MarkdownText = FeedMarkdown.link(
    `View insight in ${productName}`,
    input.insightUrl,
  );

  if (input.posting === ProductionReviewPosting.Link) {
    const privacyNote: string =
      input.isPublicRepository !== false
        ? "Production telemetry is not posted on public repositories by default."
        : "This repository is configured to post links only.";

    const parts: Array<string> = [
      marker,
      mdText`### ${productName}: Production regression detected`.toString(),
      mdText`A post-deploy regression was detected in production after this ${term} shipped. ${insightLink}.`.toString(),
      `<sub>${privacyNote}</sub>`,
    ];

    return parts.join("\n\n");
  }

  const { evidence } = input;
  const serviceLabel: string = input.serviceName
    ? githubSafeText(input.serviceName, 120)
    : "Service";
  const changeTitle: string = githubSafeText(
    evidence.changeTitle || "deploy",
    160,
  );
  const commitSha: string | undefined = input.commitSha || evidence.commitSha;
  const shortSha: string | undefined = commitSha
    ? shortCommitSha(commitSha)
    : undefined;

  const summaryBits: Array<MarkdownText> = [
    mdText`**${serviceLabel}** regressed after deploy **${changeTitle}**`,
  ];

  if (evidence.previousVersion && evidence.version) {
    summaryBits.push(
      mdText`(${FeedMarkdown.code(githubSafeText(evidence.previousVersion, 60))} → ${FeedMarkdown.code(githubSafeText(evidence.version, 60))})`,
    );
  } else if (evidence.version) {
    summaryBits.push(
      mdText`(${FeedMarkdown.code(githubSafeText(evidence.version, 60))})`,
    );
  }

  if (shortSha) {
    summaryBits.push(
      mdText`at commit ${FeedMarkdown.code(githubSafeText(shortSha, 40))}`,
    );
  }

  if (evidence.environment) {
    summaryBits.push(
      mdText`in ${FeedMarkdown.code(githubSafeText(evidence.environment, 60))}`,
    );
  }

  const blocks: Array<string> = [
    marker,
    mdText`### ${productName}: Production regression detected after deploy`.toString(),
    `${FeedMarkdown.join(summaryBits, " ").toString()}. This ${term} was included in the regressed deploy.`,
  ];

  if (evidence.reasons.length > 0) {
    const reasons: Array<string> = evidence.reasons
      .slice(0, MAX_LISTED_IN_COMMENT)
      .map((reason: string): string => {
        return githubSafeText(reason, 220);
      });

    blocks.push(
      mdText`**What moved**\n${FeedMarkdown.bulletList(reasons)}`.toString(),
    );
  }

  const beforeRate: string = formatPercent(
    errorRatePercent(evidence.before.errorSpanCount, evidence.before.spanCount),
  );
  const afterRate: string = formatPercent(
    errorRatePercent(evidence.after.errorSpanCount, evidence.after.spanCount),
  );

  const metricsRows: Array<string> = [
    "| Signal | Before deploy | After deploy |",
    "| --- | --- | --- |",
    `| Error rate | ${githubSafeCell(beforeRate, 40)} (${formatCount(evidence.before.errorSpanCount)} / ${formatCount(evidence.before.spanCount)}) | ${githubSafeCell(afterRate, 40)} (${formatCount(evidence.after.errorSpanCount)} / ${formatCount(evidence.after.spanCount)}) |`,
    `| p99 latency | ${githubSafeCell(formatDuration(evidence.before.p99Ms), 40)} | ${githubSafeCell(formatDuration(evidence.after.p99Ms), 40)} |`,
    `| Exceptions | ${formatCount(evidence.before.exceptionCount)} | ${formatCount(evidence.after.exceptionCount)} |`,
    `| Window | ${formatCount(evidence.before.durationMinutes)} min | ${formatCount(evidence.after.durationMinutes)} min |`,
  ];

  blocks.push(metricsRows.join("\n"));

  if (evidence.newExceptionTypes.length > 0) {
    const exceptionLines: Array<MarkdownText> = evidence.newExceptionTypes
      .slice(0, MAX_LISTED_IN_COMMENT)
      .map(
        (entry: {
          exceptionType: string;
          occurrenceCount: number;
        }): MarkdownText => {
          return mdText`${FeedMarkdown.code(githubSafeText(entry.exceptionType, 120))} (${formatCount(entry.occurrenceCount)})`;
        },
      );

    blocks.push(
      mdText`**New exception types**\n${FeedMarkdown.bulletList(exceptionLines)}`.toString(),
    );
  }

  const remediationLines: Array<MarkdownText> = [];

  if (
    input.rollbackProposal &&
    (input.rollbackProposal.status === "Proposed" ||
      input.rollbackProposal.status === "AlreadyProposed")
  ) {
    const targetLabel: string =
      input.rollbackProposal.namespace && input.rollbackProposal.deploymentName
        ? `${input.rollbackProposal.namespace}/${input.rollbackProposal.deploymentName}`
        : "the Kubernetes Deployment";

    remediationLines.push(
      mdText`A Kubernetes rollback (${FeedMarkdown.code(githubSafeText(input.rollbackProposal.command || "kubectl rollout undo", 160))}) for ${FeedMarkdown.code(githubSafeText(targetLabel, 160))} is waiting for approval in ${productName}.`,
    );

    if (input.rollbackProposal.gitOpsWarning) {
      remediationLines.push(
        mdText`GitOps note: ${githubSafeText(input.rollbackProposal.gitOpsWarning, 240)}`,
      );
    }
  } else if (
    input.revertProposal &&
    (input.revertProposal.status === "Queued" ||
      input.revertProposal.status === "AlreadyQueued")
  ) {
    remediationLines.push(
      mdText`${productName} queued a Git revert ${term} task to revert the regressed deploy.`,
    );
  } else if (
    input.revertProposal &&
    input.revertProposal.status === "Available"
  ) {
    const shortRevertShas: string = input.revertProposal.revertCommitShas
      .slice(0, 3)
      .map((sha: string): string => {
        return shortCommitSha(sha);
      })
      .join(" ");

    remediationLines.push(
      shortRevertShas
        ? mdText`A one-click Git revert ${term} is ready in ${productName} (commits: ${FeedMarkdown.code(githubSafeText(shortRevertShas, 80))}).`
        : mdText`A one-click Git revert ${term} is ready in ${productName}.`,
    );
  }

  if (remediationLines.length > 0) {
    blocks.push(
      mdText`**Remediation**\n${FeedMarkdown.bulletList(remediationLines)}`.toString(),
    );
  }

  blocks.push(
    `<sub>${insightLink.toString()} · Aggregate metrics only — raw exception messages, logs, and attributes stay in ${productName}.</sub>`,
  );

  return blocks.join("\n\n");
}

/*
 * Build a deterministic Git revert PR proposal (including the CodeRequest
 * prompt) for a non-Kubernetes regressed deploy.
 */
export function buildGitRevertProposal(input: {
  serviceName?: string | undefined;
  evidence: DeployRegressionInsightEvidence;
  repository: {
    id: string;
    fullName: string;
    mainBranchName?: string | undefined;
    provider: CodeRepositoryType;
  };
  commitSha: string;
  previousCommitSha?: string | undefined;
  revertCommitShas: Array<string>;
  offendingPullRequests: Array<DeployRegressionOffendingPullRequest>;
}): DeployRegressionRevertProposalEvidence {
  const shas: Array<string> =
    input.revertCommitShas.length > 0
      ? input.revertCommitShas.slice(0, MAX_REVERT_COMMITS)
      : [input.commitSha];
  const pullRequestNumbers: Array<number> = input.offendingPullRequests.map(
    (pr: DeployRegressionOffendingPullRequest): number => {
      return pr.number;
    },
  );
  const prPrefix: string =
    input.repository.provider === CodeRepositoryType.GitLab ? "!" : "#";
  const prTerm: PullRequestTerm =
    input.repository.provider === CodeRepositoryType.GitLab
      ? "merge request"
      : "pull request";
  const targetBranch: string = input.repository.mainBranchName || "main";
  const serviceLabel: string = untrustedLine(
    input.serviceName || "the service",
    120,
  );
  const deployTitle: string = untrustedLine(
    input.evidence.changeTitle || "regressed deploy",
    160,
  );

  const lines: Array<string> = [
    `Revert the regressed deploy of ${serviceLabel} ("${deployTitle}") and open a revert ${prTerm} targeting \`${targetBranch}\`.`,
    "",
    "Target commits to revert (newest first):",
    ...shas.map((sha: string): string => {
      return `- ${sha}`;
    }),
  ];

  if (input.previousCommitSha) {
    lines.push(`Previous healthy deploy commit: ${input.previousCommitSha}`);
  }

  if (pullRequestNumbers.length > 0) {
    lines.push(
      `Associated ${prTerm}(s): ${pullRequestNumbers
        .map((num: number): string => {
          return `${prPrefix}${num}`;
        })
        .join(", ")}`,
    );
  }

  if (input.evidence.reasons.length > 0) {
    lines.push("");
    lines.push("Measured post-deploy regression:");
    for (const reason of input.evidence.reasons.slice(0, 5)) {
      lines.push(`- ${untrustedLine(reason, 220)}`);
    }
  }

  lines.push("");
  lines.push(
    `Instructions: Perform a clean \`git revert\` of the target commit(s) (preserving history, no unrelated edits or refactors), verify tests/build if available, and open a ${prTerm} explaining which deploy regressed and the measured telemetry impact.`,
  );

  const requestMessage: string = lines
    .join("\n")
    .slice(0, CODE_TASK_LIMITS.maxMessageLength);

  return {
    status: "Available",
    codeRepositoryId: input.repository.id,
    repositoryFullName: input.repository.fullName,
    revertCommitShas: shas,
    ...(input.previousCommitSha
      ? { previousCommitSha: input.previousCommitSha }
      : {}),
    pullRequestNumbers,
    requestMessage,
  };
}

export default class DeployRegressionResponder {
  /*
   * Respond to a DeployRegression insight. NEVER throws: runs inside the
   * scanner's per-insight routing loop so any unexpected failure is logged
   * and swallowed, leaving the insight intact in the inbox.
   */
  @CaptureSpan()
  public static async respond(data: {
    insight: AIInsight;
    project: Project;
  }): Promise<DeployRegressionResponseResult> {
    const { insight, project } = data;

    try {
      if (!insight.id || !insight.projectId) {
        return {};
      }

      if (project.enableAi === false) {
        logger.debug(
          `DeployRegressionResponder: skipping insight ${insight.id.toString()} — AI is disabled for the project.`,
        );
        return {};
      }

      const evidence: DeployRegressionInsightEvidence | undefined =
        insight.evidence?.deployRegression;

      if (!evidence || !evidence.changeId) {
        return {};
      }

      const projectId: ObjectID = insight.projectId;
      const existingResponse: DeployRegressionResponseEvidence | undefined =
        evidence.response;

      const deployContext: ResolvedDeployContext =
        await DeployRegressionResponder.resolveDeployContext({
          projectId,
          insight,
          evidence,
        });

      const repository: CodeRepository | null =
        await DeployRegressionResponder.resolveRepository({
          projectId,
          fields: deployContext.fields,
          serviceName: insight.serviceName,
        });

      const repositoryFullName: string | undefined = repository
        ? DeployRegressionResponder.formatRepositoryFullName(repository)
        : undefined;

      // 1. Resolve offending PR(s) via CodeHostCommits.
      const prResolution: {
        offendingPullRequests: Array<DeployRegressionOffendingPullRequest>;
        revertCommitShas: Array<string>;
        isRollbackOrNoop: boolean;
        compareStatus?: string | undefined;
      } = await DeployRegressionResponder.resolveOffendingPullRequests({
        projectId,
        repository,
        deployContext,
      });

      /*
       * 2. Propose K8s rollback when the deploy corresponds to a K8s rollout;
       *    otherwise offer one-click (or opt-in auto) Git revert PR creation.
       */
      const rollbackReason: string =
        evidence.reasons.length > 0
          ? `Deploy regression detected: ${evidence.reasons.slice(0, 3).join("; ")}.`
          : "Deploy regression detected after this rollout.";

      const rollbackResult: KubernetesRollbackProposalResult =
        await ChangeRollback.proposeKubernetesRollback({
          projectId,
          changeId: evidence.changeId,
          aiInsightId: insight.id,
          reason: rollbackReason,
          ruleNameSnapshot: "Deploy regression rollback",
        });

      const kubernetesRollback: DeployRegressionRollbackProposalEvidence =
        DeployRegressionResponder.toRollbackEvidence(rollbackResult);

      const rollbackSuggestionId: ObjectID | undefined =
        rollbackResult.status === "Proposed" ||
        rollbackResult.status === "AlreadyProposed"
          ? rollbackResult.suggestionId
          : undefined;

      let gitRevert: DeployRegressionRevertProposalEvidence | undefined =
        undefined;
      let fixAiRunId: ObjectID | undefined = undefined;

      if (rollbackResult.status === "NotKubernetesRollout") {
        const revertOutcome: {
          proposal: DeployRegressionRevertProposalEvidence;
          fixAiRunId?: ObjectID | undefined;
        } = await DeployRegressionResponder.handleNonKubernetesRevert({
          projectId,
          project,
          insight,
          evidence,
          existingResponse,
          repository,
          repositoryFullName,
          deployContext,
          prResolution,
        });

        gitRevert = revertOutcome.proposal;
        fixAiRunId = revertOutcome.fixAiRunId;
      }

      /*
       * 3. Post production-regression alert comment(s) on offending PR(s),
       *    respecting repo opt-in, public-repo privacy rules, dedupe, and caps.
       */
      const commentOutcome: {
        commentedPullRequests: Array<DeployRegressionPostedComment>;
        commentSkipReason?: string | undefined;
      } = await DeployRegressionResponder.postOffendingPullRequestComments({
        projectId,
        insight,
        evidence,
        existingResponse,
        repository,
        commitSha: deployContext.commitSha,
        previousCommitSha: deployContext.previousCommitSha,
        offendingPullRequests: prResolution.offendingPullRequests,
        rollbackProposal: kubernetesRollback,
        revertProposal: gitRevert,
      });

      const response: DeployRegressionResponseEvidence = {
        respondedAt: OneUptimeDate.getCurrentDate().toISOString(),
        ...(deployContext.commitSha
          ? { commitSha: deployContext.commitSha }
          : {}),
        ...(deployContext.previousCommitSha
          ? { previousCommitSha: deployContext.previousCommitSha }
          : {}),
        ...(prResolution.compareStatus
          ? { compareStatus: prResolution.compareStatus }
          : {}),
        ...(repository?.id
          ? { codeRepositoryId: repository.id.toString() }
          : {}),
        ...(repositoryFullName ? { repositoryFullName } : {}),
        offendingPullRequests: prResolution.offendingPullRequests,
        commentedPullRequests: commentOutcome.commentedPullRequests,
        ...(commentOutcome.commentSkipReason
          ? { commentSkipReason: commentOutcome.commentSkipReason }
          : {}),
        kubernetesRollback,
        ...(gitRevert ? { gitRevert } : {}),
      };

      await DeployRegressionResponder.persistResponseEvidence({
        insight,
        evidence,
        response,
      });

      const primaryOffendingPr:
        | DeployRegressionOffendingPullRequest
        | undefined = prResolution.offendingPullRequests[0];

      void McpEventBroadcaster.publishDeployRegression({
        projectId,
        insightId: insight.id,
        changeId: evidence.changeId,
        ...(insight.telemetryServiceId
          ? { serviceId: insight.telemetryServiceId }
          : {}),
        ...(insight.serviceName ? { serviceName: insight.serviceName } : {}),
        ...(repository?.id ? { codeRepositoryId: repository.id } : {}),
        ...(repositoryFullName ? { repositoryFullName } : {}),
        ...(primaryOffendingPr
          ? {
              pullRequestNumber: primaryOffendingPr.number,
              ...(primaryOffendingPr.url
                ? { pullRequestUrl: primaryOffendingPr.url }
                : {}),
            }
          : {}),
        ...(insight.severity ? { severity: insight.severity } : {}),
        ...(insight.title ? { title: insight.title } : {}),
        reasons: evidence.reasons,
        ...(deployContext.commitSha
          ? { commitSha: deployContext.commitSha }
          : {}),
        ...(evidence.version ? { version: evidence.version } : {}),
        ...(evidence.previousVersion
          ? { previousVersion: evidence.previousVersion }
          : {}),
        ...(evidence.environment ? { environment: evidence.environment } : {}),
        deepLinkUrl: buildDeployRegressionInsightUrl({
          projectId,
          insightId: insight.id,
        }),
      });

      return {
        response,
        ...(fixAiRunId ? { fixAiRunId } : {}),
        ...(rollbackSuggestionId ? { rollbackSuggestionId } : {}),
      };
    } catch (error) {
      logger.error(
        `DeployRegressionResponder: failed for insight ${insight.id?.toString()}: ${error}`,
      );
      return {};
    }
  }

  /*
   * One-click Git revert PR creation triggered by a human from a
   * DeployRegression insight. Enforces repository read/edit access,
   * CodeTaskGate (plan, AI switch, connection, LLM credits, Runner), and
   * idempotent dedupe against an already-queued revert task.
   */
  @CaptureSpan()
  public static async createRevertPullRequestForInsight(data: {
    projectId: ObjectID;
    insightId: ObjectID;
    userId: ObjectID;
    props: DatabaseCommonInteractionProps;
    codeRepositoryId?: ObjectID | string | undefined;
  }): Promise<DeployRegressionRevertTriggerResult> {
    let explicitRepositoryId: ObjectID | undefined = undefined;

    if (data.codeRepositoryId !== undefined) {
      const rawId: string =
        typeof data.codeRepositoryId === "string"
          ? data.codeRepositoryId.trim()
          : data.codeRepositoryId.toString();

      if (rawId) {
        if (!ObjectID.isValidUUID(rawId)) {
          throw new BadDataException(
            "The codeRepositoryId must be a valid repository identifier.",
          );
        }

        explicitRepositoryId = new ObjectID(rawId);
      }
    }

    const insight: AIInsight | null = await AIInsightService.findOneBy({
      query: {
        _id: data.insightId.toString(),
        projectId: data.projectId,
      },
      select: {
        _id: true,
        projectId: true,
        insightType: true,
        status: true,
        serviceName: true,
        telemetryServiceId: true,
        evidence: true,
        fixAiRunId: true,
      },
      props: { isRoot: true },
    });

    if (!insight || !insight.id) {
      throw new BadDataException(
        "The deploy regression insight could not be found in this project.",
      );
    }

    if (
      insight.insightType !== AIInsightType.DeployRegression ||
      !insight.evidence?.deployRegression
    ) {
      throw new BadDataException(
        "A Git revert pull request can only be started from a deploy regression insight.",
      );
    }

    const evidence: DeployRegressionInsightEvidence =
      insight.evidence.deployRegression;
    const existingResponse: DeployRegressionResponseEvidence | undefined =
      evidence.response;

    /*
     * Idempotent dedupe: the revert task already asked for this insight, or
     * one on its way - read as its task's own page reads it, for the
     * person. One a reply carried a private incident or alert into, which
     * they do not see, is there - so no second one is asked - and nothing
     * of it is answered, not even its id.
     */
    const existingTaskId: string | null = insight.fixAiRunId
      ? insight.fixAiRunId.toString()
      : await TelemetryAiFix.findActiveTaskIdForInsight({
          projectId: data.projectId,
          insightId: insight.id,
        });

    if (existingTaskId && ObjectID.isValidUUID(existingTaskId)) {
      const hiddenTaskIds: Set<string> =
        await CodeTaskThread.findTasksHiddenFrom({
          projectId: data.projectId,
          taskIds: [existingTaskId],
          reader: data.props,
        });

      if (hiddenTaskIds.size > 0) {
        throw new BadDataException(
          "A Git revert pull request was already asked for this deploy regression.",
        );
      }

      return { aiRunId: new ObjectID(existingTaskId), alreadyExisted: true };
    }

    const storedRepoId: string | undefined =
      existingResponse?.gitRevert?.codeRepositoryId ||
      existingResponse?.codeRepositoryId;

    let repositoryId: ObjectID | undefined = explicitRepositoryId;

    if (!repositoryId && storedRepoId && ObjectID.isValidUUID(storedRepoId)) {
      repositoryId = new ObjectID(storedRepoId);
    }

    let deployContext: ResolvedDeployContext | null = null;

    if (!repositoryId) {
      deployContext = await DeployRegressionResponder.resolveDeployContext({
        projectId: data.projectId,
        insight,
        evidence,
      });

      const resolved: CodeRepository | null =
        await DeployRegressionResponder.resolveRepository({
          projectId: data.projectId,
          fields: deployContext.fields,
          serviceName: insight.serviceName,
        });

      repositoryId = resolved?.id || undefined;
    }

    if (!repositoryId) {
      throw new BadDataException(
        "No connected code repository could be matched to this deploy regression.",
      );
    }

    const repository: CodeRepository =
      await CodeTaskAccess.getReadableRepository({
        props: data.props,
        projectId: data.projectId,
        repositoryId,
      });

    const canAsk: boolean = await CodeTaskAccess.canAskInRepository({
      props: data.props,
      projectId: data.projectId,
      repositoryId,
    });

    await CodeTaskGate.assertCanStart({
      props: data.props,
      projectId: data.projectId,
      repository,
      canAsk,
    });

    let proposal: DeployRegressionRevertProposalEvidence | undefined =
      existingResponse?.gitRevert?.requestMessage
        ? existingResponse.gitRevert
        : undefined;

    if (!proposal || !proposal.requestMessage) {
      const commitSha: string | undefined =
        existingResponse?.commitSha ||
        deployContext?.commitSha ||
        evidence.commitSha;

      if (!commitSha) {
        throw new BadDataException(
          "This deploy recorded no commit SHA, so a Git revert pull request cannot be built.",
        );
      }

      proposal = buildGitRevertProposal({
        serviceName: insight.serviceName,
        evidence,
        repository: {
          id: repository.id!.toString(),
          fullName:
            DeployRegressionResponder.formatRepositoryFullName(repository),
          mainBranchName: repository.mainBranchName,
          provider: CodeHost.readType(repository.repositoryHostedAt),
        },
        commitSha,
        previousCommitSha:
          existingResponse?.previousCommitSha ||
          deployContext?.previousCommitSha,
        revertCommitShas: existingResponse?.gitRevert?.revertCommitShas || [
          commitSha,
        ],
        offendingPullRequests: existingResponse?.offendingPullRequests || [],
      });
    }

    const context: Array<CodeTaskContextItem> =
      DeployRegressionResponder.buildRevertTaskContext({
        insight,
        evidence,
        proposal,
      });

    const createdRun: AIRun = await CodeTaskRuns.start({
      projectId: data.projectId,
      userId: data.userId,
      repository,
      message: proposal.requestMessage!,
      context,
      baseBranch: repository.mainBranchName,
      triggeredByAiInsightId: insight.id,
    });

    if (!createdRun.id) {
      throw new BadDataException(
        "The Git revert pull request task could not be created.",
      );
    }

    const updatedRevert: DeployRegressionRevertProposalEvidence = {
      ...proposal,
      status: "Queued",
      codeRepositoryId: repository.id!.toString(),
      repositoryFullName:
        DeployRegressionResponder.formatRepositoryFullName(repository),
      aiRunId: createdRun.id.toString(),
    };

    const updatedResponse: DeployRegressionResponseEvidence = {
      respondedAt:
        existingResponse?.respondedAt ||
        OneUptimeDate.getCurrentDate().toISOString(),
      ...(existingResponse?.commitSha
        ? { commitSha: existingResponse.commitSha }
        : {}),
      ...(existingResponse?.previousCommitSha
        ? { previousCommitSha: existingResponse.previousCommitSha }
        : {}),
      ...(existingResponse?.compareStatus
        ? { compareStatus: existingResponse.compareStatus }
        : {}),
      codeRepositoryId: repository.id!.toString(),
      repositoryFullName:
        DeployRegressionResponder.formatRepositoryFullName(repository),
      offendingPullRequests: existingResponse?.offendingPullRequests || [],
      commentedPullRequests: existingResponse?.commentedPullRequests || [],
      ...(existingResponse?.commentSkipReason
        ? { commentSkipReason: existingResponse.commentSkipReason }
        : {}),
      ...(existingResponse?.kubernetesRollback
        ? { kubernetesRollback: existingResponse.kubernetesRollback }
        : {}),
      gitRevert: updatedRevert,
    };

    await DeployRegressionResponder.persistResponseEvidence({
      insight,
      evidence,
      response: updatedResponse,
    });

    try {
      await AIInsightService.updateOneBy({
        query: {
          _id: insight.id.toString(),
          status: AIInsightStatus.ActionRequired,
        },
        data: {
          status: AIInsightStatus.FixOpened,
          fixAiRunId: createdRun.id,
        },
        props: { isRoot: true },
      });
    } catch (error) {
      logger.error(
        `DeployRegressionResponder: failed to link revert run ${createdRun.id.toString()} onto insight ${insight.id.toString()}: ${error}`,
      );
    }

    return { aiRunId: createdRun.id, alreadyExisted: false };
  }

  private static toRollbackEvidence(
    result: KubernetesRollbackProposalResult,
  ): DeployRegressionRollbackProposalEvidence {
    return {
      status: result.status,
      ...(result.suggestionId
        ? { suggestionId: result.suggestionId.toString() }
        : {}),
      ...(result.aiRunId ? { aiRunId: result.aiRunId.toString() } : {}),
      ...(result.target
        ? {
            kubernetesClusterId: result.target.kubernetesClusterId,
            namespace: result.target.namespace,
            deploymentName: result.target.deploymentName,
          }
        : {}),
      ...(result.clusterName
        ? { kubernetesClusterName: result.clusterName }
        : {}),
      ...(result.command ? { command: result.command } : {}),
      ...(result.gitOpsWarning ? { gitOpsWarning: result.gitOpsWarning } : {}),
      ...(result.refusal ? { reason: result.refusal } : {}),
    };
  }

  private static async resolveDeployContext(data: {
    projectId: ObjectID;
    insight: AIInsight;
    evidence: DeployRegressionInsightEvidence;
  }): Promise<ResolvedDeployContext> {
    const { projectId, insight, evidence } = data;
    let primary: RecordedChange | null = null;

    if (ObjectID.isValidUUID(evidence.changeId)) {
      try {
        const rows: Array<ChangeEvent> = await ChangeEventService.findBy({
          query: {
            projectId,
            _id: new ObjectID(evidence.changeId),
          } as never,
          select: {
            _id: true,
            time: true,
            eventType: true,
            title: true,
            primaryEntityId: true,
            attributes: true,
          } as never,
          limit: 1,
          skip: 0,
          props: { isRoot: true },
        });

        primary = rows[0] ? toRecordedChange(rows[0]) : null;
      } catch (error) {
        logger.debug(
          `DeployRegressionResponder: could not read ChangeEvent ${evidence.changeId}: ${error}`,
        );
      }
    }

    const serviceId: ObjectID | undefined = primary?.serviceId
      ? new ObjectID(primary.serviceId)
      : insight.telemetryServiceId || undefined;

    const changeTime: Date | null =
      primary?.time ||
      (evidence.changeTime
        ? OneUptimeDate.fromString(evidence.changeTime)
        : null);

    let mergedFields: ChangeEventFields = {
      ...(primary?.fields || {}),
    };

    /*
     * A deploy often arrives as paired ChangeEvents within the grouping window
     * (e.g. OTel service.version + CI/CD commit/repo metadata). Supplement any
     * missing commitSha, repositoryUrl, pullRequest, or environment from the
     * nearest sibling event of the same service.
     */
    if (
      serviceId &&
      changeTime &&
      (!mergedFields.commitSha ||
        !mergedFields.repositoryUrl ||
        !mergedFields.pullRequest)
    ) {
      try {
        const siblings: Array<ChangeEvent> = await ChangeEventService.findBy({
          query: {
            projectId,
            primaryEntityId: serviceId,
            time: new InBetween(
              OneUptimeDate.addRemoveMinutes(
                changeTime,
                -CHANGE_GROUP_WINDOW_MINUTES,
              ),
              OneUptimeDate.addRemoveMinutes(
                changeTime,
                CHANGE_GROUP_WINDOW_MINUTES,
              ),
            ),
          } as never,
          select: {
            _id: true,
            time: true,
            eventType: true,
            title: true,
            primaryEntityId: true,
            attributes: true,
          } as never,
          sort: { time: SortOrder.Ascending } as never,
          limit: 50,
          skip: 0,
          props: { isRoot: true },
        });

        const parsedSiblings: Array<RecordedChange> = siblings
          .map(toRecordedChange)
          .filter((row: RecordedChange | null): row is RecordedChange => {
            return Boolean(row && row.id !== primary?.id);
          })
          .sort((a: RecordedChange, b: RecordedChange): number => {
            return (
              Math.abs(a.time.getTime() - changeTime.getTime()) -
              Math.abs(b.time.getTime() - changeTime.getTime())
            );
          });

        for (const sibling of parsedSiblings) {
          if (!mergedFields.commitSha && sibling.fields.commitSha) {
            mergedFields = {
              ...mergedFields,
              commitSha: sibling.fields.commitSha,
            };
          }

          if (!mergedFields.repositoryUrl && sibling.fields.repositoryUrl) {
            mergedFields = {
              ...mergedFields,
              repositoryUrl: sibling.fields.repositoryUrl,
            };
          }

          if (!mergedFields.pullRequest && sibling.fields.pullRequest) {
            mergedFields = {
              ...mergedFields,
              pullRequest: sibling.fields.pullRequest,
            };
          }

          if (!mergedFields.environment && sibling.fields.environment) {
            mergedFields = {
              ...mergedFields,
              environment: sibling.fields.environment,
            };
          }
        }
      } catch (error) {
        logger.debug(
          `DeployRegressionResponder: could not read sibling ChangeEvents for ${evidence.changeId}: ${error}`,
        );
      }
    }

    if (!mergedFields.commitSha && evidence.commitSha) {
      mergedFields = { ...mergedFields, commitSha: evidence.commitSha };
    }

    if (!mergedFields.environment && evidence.environment) {
      mergedFields = { ...mergedFields, environment: evidence.environment };
    }

    let previousCommitSha: string | undefined = undefined;

    if (serviceId && changeTime && mergedFields.commitSha) {
      previousCommitSha = await DeployRegressionResponder.findPreviousCommit({
        projectId,
        serviceId,
        before: changeTime,
        currentFields: mergedFields,
      });
    }

    return {
      changeTime,
      serviceId,
      fields: mergedFields,
      commitSha: mergedFields.commitSha,
      previousCommitSha,
    };
  }

  private static async findPreviousCommit(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    before: Date;
    currentFields: ChangeEventFields;
  }): Promise<string | undefined> {
    try {
      const earlier: Array<ChangeEvent> = await ChangeEventService.findBy({
        query: {
          projectId: data.projectId,
          primaryEntityId: data.serviceId,
          time: new LessThan(data.before),
        } as never,
        select: { _id: true, time: true, attributes: true } as never,
        sort: { time: SortOrder.Descending } as never,
        limit: PREVIOUS_DEPLOYS_SEARCHED,
        skip: 0,
        props: { isRoot: true },
      });

      for (const row of earlier) {
        const fields: ChangeEventFields = readChangeEventFields(
          (row.attributes as Dictionary<unknown>) || {},
        );

        if (isPreviousDeployOf(data.currentFields, fields)) {
          return fields.commitSha;
        }
      }
    } catch (error) {
      logger.debug(
        `DeployRegressionResponder: previous commit lookup failed: ${error}`,
      );
    }

    return undefined;
  }

  private static async resolveRepository(data: {
    projectId: ObjectID;
    fields: ChangeEventFields;
    serviceName?: string | undefined;
  }): Promise<CodeRepository | null> {
    const repositories: Array<CodeRepository> =
      await CodeRepositoryService.findBy({
        query: { projectId: data.projectId },
        select: {
          ...CODE_HOST_REPOSITORY_SELECT,
          name: true,
          mainBranchName: true,
          isProductionReviewEnabled: true,
          productionReviewPullRequestContent: true,
          maxOpenFixPullRequests: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      });

    if (repositories.length === 0) {
      return null;
    }

    const named: RepositoryAddress | null =
      CodeHostCommits.parseRepositoryAddress(data.fields.repositoryUrl);

    if (named) {
      return (
        repositories.find((repository: CodeRepository): boolean => {
          return CodeHostCommits.isRepositoryAt(repository, named);
        }) || null
      );
    }

    if (!data.serviceName) {
      return null;
    }

    const resolution: { codeRepositoryId: string } | null =
      await CodeRepositoryService.resolveRepositoryForException({
        projectId: data.projectId,
        stackTrace: null,
        serviceName: data.serviceName,
      });

    if (!resolution) {
      return null;
    }

    return (
      repositories.find((repository: CodeRepository): boolean => {
        return repository.id?.toString() === resolution.codeRepositoryId;
      }) || null
    );
  }

  private static async openCommitReader(data: {
    projectId: ObjectID;
    repository: CodeRepository;
  }): Promise<CodeHostCommitReader | null> {
    const { projectId, repository } = data;
    const provider: CodeRepositoryType = CodeHost.readType(
      repository.repositoryHostedAt,
    );

    if (provider === CodeRepositoryType.GitHub) {
      if (
        !repository.gitHubAppInstallationId ||
        !repository.organizationName ||
        !repository.repositoryName
      ) {
        return null;
      }

      /*
       * Tenant boundary check: never trust gitHubAppInstallationId on the row
       * without confirming the installation is still bound to this project.
       */
      const isBound: boolean =
        await GitHubInstallationBinding.isInstallationBoundToProject({
          projectId,
          installationId: repository.gitHubAppInstallationId,
        });

      if (!isBound) {
        logger.debug(
          `DeployRegressionResponder: refusing GitHub commit read for repository ${repository.id?.toString()} — installation is not bound to project ${projectId.toString()}.`,
        );
        return null;
      }

      return CodeHostCommits.gitHub({
        installationId: repository.gitHubAppInstallationId,
        organizationName: repository.organizationName,
        repositoryName: repository.repositoryName,
      });
    }

    if (
      provider === CodeRepositoryType.GitLab ||
      provider === CodeRepositoryType.Forgejo
    ) {
      if (!repository.id) {
        return null;
      }

      return await CodeHostCommits.openForRepository({
        projectId,
        repositoryId: repository.id,
      });
    }

    return null;
  }

  private static async resolveOffendingPullRequests(data: {
    projectId: ObjectID;
    repository: CodeRepository | null;
    deployContext: ResolvedDeployContext;
  }): Promise<{
    offendingPullRequests: Array<DeployRegressionOffendingPullRequest>;
    revertCommitShas: Array<string>;
    isRollbackOrNoop: boolean;
    compareStatus?: string | undefined;
  }> {
    const explicitPullRequestNumber: number | null =
      parsePullRequestNumberFromField(data.deployContext.fields.pullRequest);
    const commitSha: string | undefined = data.deployContext.commitSha;

    if (!commitSha || !data.repository) {
      const extracted: ExtractedOffendingPullRequests =
        extractOffendingPullRequests({
          explicitPullRequestNumber,
          fallbackCommitSha: commitSha,
        });

      return {
        offendingPullRequests: extracted.pullRequests,
        revertCommitShas: extracted.revertCommitShas,
        isRollbackOrNoop: extracted.isRollbackOrNoop,
      };
    }

    const reader: CodeHostCommitReader | null =
      await DeployRegressionResponder.openCommitReader({
        projectId: data.projectId,
        repository: data.repository,
      });

    if (!reader) {
      const extracted: ExtractedOffendingPullRequests =
        extractOffendingPullRequests({
          explicitPullRequestNumber,
          fallbackCommitSha: commitSha,
        });

      return {
        offendingPullRequests: extracted.pullRequests,
        revertCommitShas: extracted.revertCommitShas,
        isRollbackOrNoop: extracted.isRollbackOrNoop,
      };
    }

    let range: CodeHostCommitRange | undefined = undefined;
    let singleCommit: CodeHostCommitSummary | undefined = undefined;

    if (data.deployContext.previousCommitSha) {
      try {
        range = await reader.compare({
          base: data.deployContext.previousCommitSha,
          head: commitSha,
        });
      } catch (error) {
        logger.debug(
          `DeployRegressionResponder: compare(${data.deployContext.previousCommitSha}, ${commitSha}) failed, falling back to single commit: ${error}`,
        );
      }
    }

    if (range && (range.status === "behind" || range.status === "identical")) {
      return {
        offendingPullRequests: [],
        revertCommitShas: [],
        isRollbackOrNoop: true,
        compareStatus: range.status,
      };
    }

    if (!range) {
      try {
        const read: { commit: CodeHostCommitSummary } =
          await reader.getCommit(commitSha);
        singleCommit = read.commit;
      } catch (error) {
        logger.debug(
          `DeployRegressionResponder: getCommit(${commitSha}) failed: ${error}`,
        );
      }
    }

    const pullRequestsByCommit: Map<
      string,
      Array<CodeHostPullRequestSummary>
    > = new Map();
    const shasToLookup: Array<string> = [];

    if (range && range.commits.length > 0) {
      for (const commit of range.commits.slice(0, MAX_COMMIT_PR_LOOKUPS)) {
        if (commit.sha) {
          shasToLookup.push(commit.sha);
        }
      }
    } else {
      shasToLookup.push(singleCommit?.sha || commitSha);
    }

    for (const sha of shasToLookup) {
      try {
        const pullRequests: Array<CodeHostPullRequestSummary> =
          await reader.listPullRequestsForCommit(sha);

        if (pullRequests.length > 0) {
          pullRequestsByCommit.set(sha, pullRequests);
        }
      } catch (error) {
        logger.debug(
          `DeployRegressionResponder: listPullRequestsForCommit(${sha}) failed: ${error}`,
        );
      }
    }

    const extracted: ExtractedOffendingPullRequests =
      extractOffendingPullRequests({
        range,
        singleCommit,
        pullRequestsByCommit,
        explicitPullRequestNumber,
        fallbackCommitSha: commitSha,
      });

    return {
      offendingPullRequests: extracted.pullRequests,
      revertCommitShas: extracted.revertCommitShas,
      isRollbackOrNoop: extracted.isRollbackOrNoop,
      ...(range ? { compareStatus: range.status } : {}),
    };
  }

  private static async handleNonKubernetesRevert(data: {
    projectId: ObjectID;
    project: Project;
    insight: AIInsight;
    evidence: DeployRegressionInsightEvidence;
    existingResponse?: DeployRegressionResponseEvidence | undefined;
    repository: CodeRepository | null;
    repositoryFullName?: string | undefined;
    deployContext: ResolvedDeployContext;
    prResolution: {
      offendingPullRequests: Array<DeployRegressionOffendingPullRequest>;
      revertCommitShas: Array<string>;
      isRollbackOrNoop: boolean;
    };
  }): Promise<{
    proposal: DeployRegressionRevertProposalEvidence;
    fixAiRunId?: ObjectID | undefined;
  }> {
    if (data.prResolution.isRollbackOrNoop) {
      return {
        proposal: {
          status: "NotApplicable",
          revertCommitShas: [],
          pullRequestNumbers: [],
          reason:
            "This deploy's commit is behind or identical to the previous deploy, so no Git revert pull request is proposed.",
        },
      };
    }

    if (!data.deployContext.commitSha) {
      return {
        proposal: {
          status: "NotApplicable",
          revertCommitShas: [],
          pullRequestNumbers: [],
          reason:
            "This deploy recorded no commit SHA, so a Git revert pull request cannot be prepared.",
        },
      };
    }

    if (!data.repository || !data.repository.id) {
      return {
        proposal: {
          status: "NotApplicable",
          revertCommitShas: [data.deployContext.commitSha],
          pullRequestNumbers: data.prResolution.offendingPullRequests.map(
            (pr: DeployRegressionOffendingPullRequest): number => {
              return pr.number;
            },
          ),
          reason:
            "No connected code repository matched this deploy, so a Git revert pull request cannot be prepared.",
        },
      };
    }

    const proposal: DeployRegressionRevertProposalEvidence =
      buildGitRevertProposal({
        serviceName: data.insight.serviceName,
        evidence: data.evidence,
        repository: {
          id: data.repository.id.toString(),
          fullName:
            data.repositoryFullName ||
            DeployRegressionResponder.formatRepositoryFullName(data.repository),
          mainBranchName: data.repository.mainBranchName,
          provider: CodeHost.readType(data.repository.repositoryHostedAt),
        },
        commitSha: data.deployContext.commitSha,
        previousCommitSha: data.deployContext.previousCommitSha,
        revertCommitShas: data.prResolution.revertCommitShas,
        offendingPullRequests: data.prResolution.offendingPullRequests,
      });

    // Strict project opt-in for automatic Git revert PR creation.
    if (data.project.enableInsightFixTasks !== true) {
      return { proposal };
    }

    // Dedupe 1: already linked on insight or response evidence.
    const existingRunId: string | undefined =
      data.insight.fixAiRunId?.toString() ||
      data.existingResponse?.gitRevert?.aiRunId;

    if (existingRunId && ObjectID.isValidUUID(existingRunId)) {
      return {
        proposal: {
          ...proposal,
          status: "AlreadyQueued",
          aiRunId: existingRunId,
        },
        fixAiRunId: new ObjectID(existingRunId),
      };
    }

    // Dedupe 2: active Code task already queued/running for this insight.
    const activeTaskId: string | null =
      await TelemetryAiFix.findActiveTaskIdForInsight({
        projectId: data.projectId,
        insightId: data.insight.id!,
      });

    if (activeTaskId && ObjectID.isValidUUID(activeTaskId)) {
      return {
        proposal: {
          ...proposal,
          status: "AlreadyQueued",
          aiRunId: activeTaskId,
        },
        fixAiRunId: new ObjectID(activeTaskId),
      };
    }

    // Guardrail 1: per-project daily fix-run budget.
    const budget: FixRunBudgetDecision = await FixRunBudget.getBudgetStatus(
      data.projectId,
    );

    if (!budget.allowed) {
      return {
        proposal: {
          ...proposal,
          reason: FixRunBudget.describeRejection(budget),
        },
      };
    }

    // Guardrail 2: per-repository open AI PR cap.
    const cap: OpenPullRequestCapDecision =
      await OpenPullRequestCap.checkForRepository({
        codeRepositoryId: data.repository.id,
        configuredLimit: data.repository.maxOpenFixPullRequests,
      });

    if (!cap.allowed) {
      return {
        proposal: {
          ...proposal,
          reason: OpenPullRequestCap.describeRejection({
            decision: cap,
            repositoryName: proposal.repositoryFullName || "repository",
          }),
        },
      };
    }

    // Guardrail 3: repository reachability, LLM credits/provider, Runner online.
    const blocker: { message: string } | null = await CodeTaskGate.getBlocker({
      props: { isRoot: true },
      projectId: data.projectId,
      repository: data.repository,
      canAsk: true,
    });

    if (blocker) {
      return {
        proposal: {
          ...proposal,
          reason: blocker.message,
        },
      };
    }

    // Dedupe 3: distributed atomic fence per (project, repository, changeId).
    const dedupeKey: string = `${data.projectId.toString()}:${data.repository.id.toString()}:${data.evidence.changeId}`;
    const acquired: boolean = await DeployRegressionResponder.acquireDedupeKey(
      REVERT_PR_DEDUPE_NAMESPACE,
      dedupeKey,
    );

    if (!acquired) {
      return {
        proposal: {
          ...proposal,
          status: "AlreadyQueued",
        },
      };
    }

    try {
      const context: Array<CodeTaskContextItem> =
        DeployRegressionResponder.buildRevertTaskContext({
          insight: data.insight,
          evidence: data.evidence,
          proposal,
        });

      const createdRun: AIRun = await CodeTaskRuns.startForOneUptime({
        projectId: data.projectId,
        repository: data.repository,
        message: proposal.requestMessage!,
        context,
        triggeredByAiInsightId: data.insight.id!,
      });

      if (!createdRun.id) {
        await DeployRegressionResponder.releaseDedupeKey(
          REVERT_PR_DEDUPE_NAMESPACE,
          dedupeKey,
        );
        return { proposal };
      }

      return {
        proposal: {
          ...proposal,
          status: "Queued",
          aiRunId: createdRun.id.toString(),
        },
        fixAiRunId: createdRun.id,
      };
    } catch (error) {
      await DeployRegressionResponder.releaseDedupeKey(
        REVERT_PR_DEDUPE_NAMESPACE,
        dedupeKey,
      );
      logger.debug(
        `DeployRegressionResponder: auto Git revert PR creation skipped for insight ${data.insight.id?.toString()}: ${error}`,
      );
      return {
        proposal: {
          ...proposal,
          reason: error instanceof Error ? error.message : String(error),
        },
      };
    }
  }

  private static async postOffendingPullRequestComments(data: {
    projectId: ObjectID;
    insight: AIInsight;
    evidence: DeployRegressionInsightEvidence;
    existingResponse?: DeployRegressionResponseEvidence | undefined;
    repository: CodeRepository | null;
    commitSha?: string | undefined;
    previousCommitSha?: string | undefined;
    offendingPullRequests: Array<DeployRegressionOffendingPullRequest>;
    rollbackProposal?: DeployRegressionRollbackProposalEvidence | undefined;
    revertProposal?: DeployRegressionRevertProposalEvidence | undefined;
  }): Promise<{
    commentedPullRequests: Array<DeployRegressionPostedComment>;
    commentSkipReason?: string | undefined;
  }> {
    const existingComments: Array<DeployRegressionPostedComment> = [
      ...(data.existingResponse?.commentedPullRequests || []),
    ];

    if (data.offendingPullRequests.length === 0) {
      return {
        commentedPullRequests: existingComments,
        commentSkipReason:
          "No offending pull requests were resolved for this deploy.",
      };
    }

    if (!data.repository || !data.repository.id) {
      return {
        commentedPullRequests: existingComments,
        commentSkipReason: "No connected code repository matched this deploy.",
      };
    }

    // Strict repo-level opt-in, reusing the ProductionReview switch.
    if (data.repository.isProductionReviewEnabled !== true) {
      return {
        commentedPullRequests: existingComments,
        commentSkipReason:
          "Repository has not opted in to OneUptime pull request comments (Production Review is off).",
      };
    }

    const provider: CodeRepositoryType = CodeHost.readType(
      data.repository.repositoryHostedAt,
    );

    if (!CodeHost.can(provider, CodeHostCapability.ProductionReview)) {
      return {
        commentedPullRequests: existingComments,
        commentSkipReason: `Code host ${provider} does not support pull request comments.`,
      };
    }

    const host: ProductionReviewHost | null =
      await DeployRegressionResponder.openCommentHost({
        projectId: data.projectId,
        repository: data.repository,
        provider,
      });

    if (!host) {
      return {
        commentedPullRequests: existingComments,
        commentSkipReason:
          "Code host connection is unavailable or not bound to this project.",
      };
    }

    /*
     * Public-repository privacy rule (exact match with ProductionReviewRunner):
     * unknown visibility (`null`) is treated as public -> Link-only (fail closed).
     */
    let isPublic: boolean | null = null;

    try {
      isPublic = await host.isRepositoryPublic();
    } catch (error) {
      logger.debug(
        `DeployRegressionResponder: could not determine visibility of repository ${data.repository.id.toString()} (treating as public): ${error}`,
      );
      isPublic = null;
    }

    const posting:
      | ProductionReviewPosting.Review
      | ProductionReviewPosting.Link = ProductionReviewUtil.getPosting({
      content: data.repository.productionReviewPullRequestContent,
      isPublic,
    });

    const insightUrl: string = buildDeployRegressionInsightUrl({
      projectId: data.projectId,
      insightId: data.insight.id!,
    });

    const body: string = composeDeployRegressionComment({
      evidence: data.evidence,
      serviceName: data.insight.serviceName,
      insightUrl,
      productName: ProductBrandingText.getProductName(),
      posting,
      pullRequestTerm: host.pullRequestTerm,
      commitSha: data.commitSha,
      previousCommitSha: data.previousCommitSha,
      rollbackProposal: data.rollbackProposal,
      revertProposal: data.revertProposal,
      isPublicRepository: isPublic,
    });

    const alreadyCommented: Set<number> = new Set<number>(
      existingComments.map((item: DeployRegressionPostedComment): number => {
        return item.pullRequestNumber;
      }),
    );

    const posted: Array<DeployRegressionPostedComment> = [...existingComments];

    for (const pr of data.offendingPullRequests) {
      if (posted.length >= MAX_PR_COMMENTS_PER_DEPLOY) {
        break;
      }

      if (alreadyCommented.has(pr.number)) {
        continue;
      }

      const dedupeKey: string = `${data.projectId.toString()}:${data.repository.id.toString()}:${data.evidence.changeId}:${pr.number}`;
      const acquired: boolean =
        await DeployRegressionResponder.acquireDedupeKey(
          PR_COMMENT_DEDUPE_NAMESPACE,
          dedupeKey,
        );

      if (!acquired) {
        alreadyCommented.add(pr.number);
        continue;
      }

      try {
        const written: CodeHostComment = await host.writeComment({
          pullRequest: {
            number: pr.number,
            htmlUrl: pr.url || "",
          },
          commentId: undefined,
          body,
        });

        alreadyCommented.add(pr.number);
        posted.push({
          pullRequestNumber: pr.number,
          commentId: written.commentId,
          commentUrl: written.htmlUrl,
          posting: posting === ProductionReviewPosting.Link ? "Link" : "Review",
          postedAt: OneUptimeDate.getCurrentDate().toISOString(),
        });
      } catch (error) {
        await DeployRegressionResponder.releaseDedupeKey(
          PR_COMMENT_DEDUPE_NAMESPACE,
          dedupeKey,
        );
        logger.error(
          `DeployRegressionResponder: failed to post regression comment on PR #${pr.number} in repository ${data.repository.id.toString()}: ${error}`,
        );
      }
    }

    return {
      commentedPullRequests: posted,
    };
  }

  private static async openCommentHost(data: {
    projectId: ObjectID;
    repository: CodeRepository;
    provider: CodeRepositoryType;
  }): Promise<ProductionReviewHost | null> {
    const { projectId, repository, provider } = data;

    if (provider === CodeRepositoryType.GitHub) {
      if (
        !repository.gitHubAppInstallationId ||
        !repository.organizationName ||
        !repository.repositoryName
      ) {
        return null;
      }

      const isBound: boolean =
        await GitHubInstallationBinding.isInstallationBoundToProject({
          projectId,
          installationId: repository.gitHubAppInstallationId,
        });

      if (!isBound) {
        logger.debug(
          `DeployRegressionResponder: refusing GitHub PR comment for repository ${repository.id?.toString()} — installation is not bound to project ${projectId.toString()}.`,
        );
        return null;
      }

      return ProductionReviewHosts.gitHub({
        installationId: repository.gitHubAppInstallationId,
        organizationName: repository.organizationName,
        repositoryName: repository.repositoryName,
      });
    }

    return await ProductionReviewHosts.openPolled(repository);
  }

  private static buildRevertTaskContext(data: {
    insight: AIInsight;
    evidence: DeployRegressionInsightEvidence;
    proposal: DeployRegressionRevertProposalEvidence;
  }): Array<CodeTaskContextItem> {
    const noteLines: Array<string> = [
      `Change ID: ${data.evidence.changeId}`,
      `Change time: ${data.evidence.changeTime}`,
      `Change title: ${untrustedLine(data.evidence.changeTitle, 160)}`,
      ...(data.insight.serviceName
        ? [`Service: ${untrustedLine(data.insight.serviceName, 120)}`]
        : []),
      ...(data.evidence.environment
        ? [`Environment: ${untrustedLine(data.evidence.environment, 60)}`]
        : []),
      ...(data.proposal.revertCommitShas.length > 0
        ? [`Commits to revert: ${data.proposal.revertCommitShas.join(", ")}`]
        : []),
      ...(data.proposal.previousCommitSha
        ? [`Previous deploy commit: ${data.proposal.previousCommitSha}`]
        : []),
      `Before deploy: ${data.evidence.before.errorSpanCount}/${data.evidence.before.spanCount} error spans, p99 ${formatDuration(data.evidence.before.p99Ms)}, ${data.evidence.before.exceptionCount} exceptions (${data.evidence.before.durationMinutes} min)`,
      `After deploy: ${data.evidence.after.errorSpanCount}/${data.evidence.after.spanCount} error spans, p99 ${formatDuration(data.evidence.after.p99Ms)}, ${data.evidence.after.exceptionCount} exceptions (${data.evidence.after.durationMinutes} min)`,
    ];

    return [
      {
        type: CodeTaskContextType.Note,
        label: "Deploy regression evidence",
        text: noteLines.join("\n").slice(0, CODE_TASK_LIMITS.maxNoteLength),
      },
    ];
  }

  private static formatRepositoryFullName(repository: CodeRepository): string {
    if (repository.organizationName && repository.repositoryName) {
      return `${repository.organizationName}/${repository.repositoryName}`;
    }

    return repository.name || repository.repositoryName || "repository";
  }

  private static async acquireDedupeKey(
    namespace: string,
    key: string,
  ): Promise<boolean> {
    try {
      return await GlobalCache.setStringIfNotExists(namespace, key, "1", {
        expiresInSeconds: DEDUPE_TTL_SECONDS,
      });
    } catch (error) {
      logger.debug(
        `DeployRegressionResponder: dedupe cache unavailable for ${namespace}:${key} (falling back to DB dedupe): ${error}`,
      );
      return true;
    }
  }

  private static async releaseDedupeKey(
    namespace: string,
    key: string,
  ): Promise<void> {
    try {
      await GlobalCache.deleteKey(namespace, key);
    } catch (error) {
      logger.debug(
        `DeployRegressionResponder: could not release dedupe key ${namespace}:${key}: ${error}`,
      );
    }
  }

  private static async persistResponseEvidence(data: {
    insight: AIInsight;
    evidence: DeployRegressionInsightEvidence;
    response: DeployRegressionResponseEvidence;
  }): Promise<void> {
    if (!data.insight.id) {
      return;
    }

    const updatedEvidence: AIInsightEvidence = {
      ...(data.insight.evidence || {}),
      deployRegression: {
        ...data.evidence,
        response: data.response,
      },
    };

    try {
      await AIInsightService.updateOneById({
        id: data.insight.id,
        data: {
          evidence: updatedEvidence,
        },
        props: { isRoot: true },
      });
      data.insight.evidence = updatedEvidence;
    } catch (error) {
      logger.error(
        `DeployRegressionResponder: failed to persist response evidence on insight ${data.insight.id.toString()}: ${error}`,
      );
    }
  }
}
