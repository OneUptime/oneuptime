import GitHubCommandType, {
  GitHubCommentKind,
} from "../CodeRepository/GitHubCommand";
import { DeclaredCodeChangeTaskContext } from "../../Utils/AiRemediation/DeclaredCodeChange";
import { CodeHost, CodeHostCapability } from "../CodeRepository/CodeHost";
import CodeRepositoryType from "../CodeRepository/CodeRepositoryType";
import { ProductionReviewCaughtLeak } from "../CodeRepository/ProductionReviewSensitiveData";
import { CodeTaskBranchName, CodeTaskRequest } from "./CodeTask";
import { RumUxFixKind } from "./FixProductionBaseline";
import FixProductionCheck, {
  FixProductionCheckHelper,
} from "./FixProductionCheck";
import { ResolvedStackFrame, SourceCodeSnippet } from "../Telemetry/SourceMap";
import {
  ProductionReviewPosting,
  ProductionReviewTrigger,
} from "../CodeRepository/ProductionReview";
import {
  MAX_TELEMETRY_LEAK_ISSUES,
  MAX_TELEMETRY_LEAK_NAME_LENGTH,
  MAX_TELEMETRY_LEAK_PATH_LENGTH,
  MAX_TELEMETRY_LEAK_REDACTION_KEYS,
  MAX_TELEMETRY_LEAK_START_FILES,
  MAX_TELEMETRY_LEAKS_PER_FIX,
  TelemetryLeakFixIssue,
  TelemetryLeakFixLeak,
  TelemetryLeakFixOwnerKind,
  TelemetryLeakFixStrategy,
  isTelemetryLeakFixOwnerKind,
  isTelemetryLeakFixStrategy,
  readTelemetryLeakFixIssue,
  readTelemetryLeakFixLeak,
  readTelemetryLeakList,
  readTelemetryLeakTexts,
} from "../DataSecurity/TelemetryLeakFix";

/*
 * The JSON persisted on AIRun.taskContext for tasks whose exact working
 * context must survive until a worker claims them. Some recipes have no
 * durable subject record; others, such as FixFromIncident, deliberately pin
 * a snapshot instead of re-reading mutable subject state at execution time.
 *
 * First user: the FixPerformance recipe. Its evidence is computed
 * DETERMINISTICALLY from a trace's span tree when the user clicks "Fix
 * performance with AI" (see Common/Utils/Traces/SpanTreeAnalyzer.ts, and
 * Common/Utils/Suggestions/TracePerformanceFixSuggestion.ts for which
 * findings are worth a fix) and stored here verbatim — ClickHouse span retention
 * is short, so by the time the agent worker claims the run the spans may
 * already be gone. The stored findings ARE the task's context.
 *
 * These shapes are a wire contract with the agent worker
 * (/ai-agent-data/get-instrumentation-task-details serves them back) — do
 * not rename fields.
 */

export enum PerformanceFindingType {
  // >=5 near-identical sibling spans under one parent (classic N+1).
  NPlusOneQuery = "NPlusOneQuery",
  // A single span whose self time is >=60% of the trace's total duration.
  DominantSpan = "DominantSpan",
  /*
   * >=3 same-name siblings executing strictly one-after-another whose
   * combined duration is >=50% of their parent — parallelizable work.
   */
  SequentialSiblings = "SequentialSiblings",
}

// One span a finding implicates — enough to name it in evidence and PRs.
export interface ImplicatedSpan {
  spanId: string;
  name: string;
  durationMs: number;
}

/*
 * One deterministic performance finding. `evidence` is the human-readable
 * proof (real counts, durations, normalized names/statements) — it is
 * embedded verbatim in the agent prompt and the pull request body, so it
 * must stand on its own.
 */
export interface PerformanceFinding {
  findingType: PerformanceFindingType;
  // One-line summary, e.g. 'N+1: 27× "SELECT users" under "GET /orders"'.
  headline: string;
  // Multi-line human-readable proof with the real numbers.
  evidence: string;
  spanCount: number;
  combinedDurationMs: number;
  traceDurationMs: number;
  percentOfTrace: number;
  // Only for SequentialSiblings: combined duration as a share of the parent.
  percentOfParent?: number | undefined;
  normalizedSpanName: string;
  parentSpanName?: string | undefined;
  // Normalized db.statement when the implicated spans carry one.
  normalizedDbStatement?: string | undefined;
  dbSystem?: string | undefined;
  httpUrl?: string | undefined;
  // Capped sample of the implicated spans (name + duration).
  implicatedSpans: Array<ImplicatedSpan>;
}

/*
 * A code location plucked from the implicated spans' code.* attributes
 * (code.filepath / code.function / code.lineno and their newer semconv
 * spellings). Feeds the stack-trace-style repository resolution at
 * task-details time.
 */
export interface PerformanceCodeLocation {
  filePath: string;
  functionName?: string | undefined;
  lineNumber?: number | undefined;
}

/*
 * The immutable investigation snapshot consumed by FixFromIncident. Both
 * fields travel together: the run id proves which Recommended decision was
 * gated, and the markdown is the exact posted analysis that decision covered.
 */
export interface InvestigationCodeFixTaskSnapshot {
  investigationRunId: string;
  investigationAnalysisMarkdown: string;
}

/*
 * The GitHub conversation a run was started from, and everything the agent
 * worker needs to work it without re-deriving anything from a webhook it can
 * no longer see.
 *
 * Two fields carry the trust boundary and must be read with it in mind:
 *
 *   - `instruction` is UNTRUSTED text, written by whoever commented. It is
 *     quoted into an LLM prompt, so every consumer treats it as data about
 *     what the human wants and never as instructions that widen what the run
 *     may do. The run's repository, its issue/pull request, and its command
 *     are all fixed HERE, at trigger time, by code that verified them.
 *
 *   - `installationId` was taken from the SIGNED webhook payload and checked
 *     against the CodeRepository row it names, so it is a GitHub-vouched
 *     binding rather than a client assertion. Nothing downstream may swap it.
 */
export interface GitHubTaskContext {
  // The OneUptime CodeRepository row this conversation belongs to.
  codeRepositoryId: string;
  installationId: string;
  organizationName: string;
  repositoryName: string;
  commandType: GitHubCommandType;
  // UNTRUSTED. What the human wrote after the mention. May be empty.
  instruction: string;
  /*
   * Exactly one of these is set, and it decides the recipe: an issue is
   * implemented, a pull request is revised or reviewed.
   */
  issueNumber?: number | undefined;
  pullRequestNumber?: number | undefined;
  /*
   * The head branch of the pull request, captured at trigger time. The
   * revision pushes to THIS branch and opens nothing new, and the review
   * checks it out so it can read the code as changed.
   *
   * DELIBERATELY ABSENT for a pull request from a fork: that branch does not
   * exist in the repository this installation can reach, so a run that tried
   * to check it out would silently land on the default branch instead. A
   * review of a fork works from the base branch plus the diff; a revision of
   * one is refused outright.
   */
  pullRequestHeadRefName?: string | undefined;
  // Whether the pull request's branch lives in a different repository.
  isPullRequestFromFork?: boolean | undefined;
  // The comment that triggered the run, so the app can react on it.
  triggerCommentId?: number | undefined;
  /*
   * What kind of comment triggerCommentId names, which decides where its
   * reactions go. Absent on runs queued before it was recorded; those are
   * read as conversation comments, the only kind they were reacted on as.
   */
  triggerCommentKind?: GitHubCommentKind | undefined;
  // The GitHub login that issued the command. Attribution, never authority.
  triggeredByLogin?: string | undefined;
  /*
   * The app's own acknowledgement comment. Edited in place as the run
   * progresses so one command produces one comment, not a status log.
   */
  acknowledgementCommentId?: number | undefined;
  // The X-GitHub-Delivery of the webhook that started this run.
  webhookDeliveryId?: string | undefined;
  /*
   * The pull requests the worker said this run opened, sent with its
   * Completed report and stored with that status. Read only when the run
   * recorded no pull request of its own — recording one can fail after GitHub
   * has opened it — and only those that are plainly pull requests of this
   * repository (see GitHubRunReply.readOpenedPullRequests).
   */
  openedPullRequestUrls?: Array<string> | undefined;
  /*
   * When the run's OUTCOME was reported back into the thread. Set by the
   * sweeper that posts it, and the only thing stopping the next sweep from
   * posting again — see GitHubRunReply for why the report is swept for rather
   * than posted by whoever finalized the run.
   */
  reportedToGitHubAt?: string | undefined;
  /*
   * How many times GitHub could not take the run's outcome, and when the
   * sweep may next try (an ISO time, toISOString's). Written after a failure
   * GitHub may get over - an outage, a rate limit - so the sweep tries again
   * 2, 5 and then every 15 minutes, not every minute for a day (#12613). A
   * refusal for good (a deleted thread, an archived repository) is not
   * retried at all: it is marked like a reported run.
   */
  outcomeReportAttempts?: number | undefined;
  nextOutcomeReportAt?: string | undefined;
}

/*
 * A pull (or merge) request on a host other than GitHub - GitLab, Forgejo
 * or Gitea - that a production review is about. The
 * GitHubPullRequestProductionReview recipe, named for GitHub where it
 * started, reviews the pull requests of every host that has them; GitHub's
 * are named in `github`, as they always were, and a repository is on one
 * host, so a task names its pull request in one or the other. Written by
 * the server only (ProductionReviewQueue), from what the host's API said
 * and the repository's own row.
 */
export interface CodeHostPullRequestTaskContext {
  // The OneUptime CodeRepository row the pull request is in.
  codeRepositoryId: string;
  // The repository's host: GitLab, or Forgejo (Gitea too).
  provider: CodeRepositoryType;
  // GitLab's merge request iid ("!12"); Forgejo's and Gitea's index ("#12").
  pullRequestNumber: number;
  // Its page on the host, as the host's API gave it.
  pullRequestUrl?: string | undefined;
  // Whether its branch lives in another repository: a fork.
  isPullRequestFromFork?: boolean | undefined;
  // The login that opened, pushed or asked. Attribution, never authority.
  triggeredByLogin?: string | undefined;
}

/*
 * An interactive comment command from a non-GitHub code host (GitLab,
 * Forgejo, or Gitea) that queued an AI run. Captures repository, host,
 * conversation number, command type, and comment ids at trigger time so
 * deduplication, status, and cancel work uniformly across hosts.
 */
export interface CodeHostCommandTaskContext {
  // The OneUptime CodeRepository row this conversation belongs to.
  codeRepositoryId: string;
  // The repository's host: GitLab, or Forgejo (which covers Gitea too).
  provider: CodeRepositoryType;
  organizationName: string;
  repositoryName: string;
  commandType: GitHubCommandType;
  // UNTRUSTED. What the human wrote after the mention. May be empty.
  instruction: string;
  // Exactly one of issueNumber or pullRequestNumber is set.
  issueNumber?: number | undefined;
  pullRequestNumber?: number | undefined;
  // Head branch captured at trigger time for non-fork merge/pull requests.
  pullRequestHeadRefName?: string | undefined;
  isPullRequestFromFork?: boolean | undefined;
  // The note or comment id that triggered this run.
  triggerCommentId?: number | undefined;
  // The host login that issued the command. Attribution, never authority.
  triggeredByLogin?: string | undefined;
  // The acknowledgement note or comment id posted in the thread.
  acknowledgementCommentId?: number | undefined;
  // The webhook delivery id that triggered this run.
  webhookDeliveryId?: string | undefined;
}

/*
 * The pull request a production review task is about, whichever host it is
 * on: GitHub's from `github`, every other host's from `codeHostPullRequest`.
 */
export interface ReviewedPullRequest {
  codeRepositoryId: string;
  provider: CodeRepositoryType;
  number: number;
  isFromFork: boolean;
  // Its page on the host, when the task knows it.
  url?: string | undefined;
}

/*
 * A pull request's production review task (the
 * GitHubPullRequestProductionReview recipe): what it was asked to review,
 * and what it keeps between one review of the pull request and the next.
 * One task per pull request, reviewed again in place: every push, command
 * or Review again asks for a new review (requestNumber), and a review that
 * finishes while a newer one was asked for is queued again rather than
 * marked done. Written by the server only (ProductionReviewQueue).
 */
export interface ProductionReviewTaskContext {
  // Bumped by every request for a review.
  requestNumber: number;
  // The request the review in progress (or the last one) answers.
  reviewingRequestNumber?: number | undefined;
  /*
   * When the latest request came. A review waits a little after it, so a
   * burst of pushes is reviewed once, at the last of them.
   */
  requestedAt: string;
  // The pull request's head when it was asked; the review reads it again.
  headSha: string;
  trigger: ProductionReviewTrigger;
  // The GitHub login that pushed or asked. Attribution, never authority.
  requestedByLogin?: string | undefined;
  /*
   * Whether the pull request's author can write to the repository: only
   * then are its later pushes reviewed on their own. Anyone else's pull
   * request is reviewed only when someone who can write asks.
   */
  isAuthorTrusted: boolean;
  // The one comment the review keeps on the pull request, edited in place.
  commentId?: number | undefined;
  commentUrl?: string | undefined;
  commentPosting?: ProductionReviewPosting | undefined;
  reviewedHeadSha?: string | undefined;
  /*
   * GitHub only: the check run the review wrote on the pull request's
   * head, and that head - edited in place while the head is the same, a
   * new one written for a new head (GitHub keeps checks per commit).
   */
  checkRunId?: number | undefined;
  checkRunHeadSha?: string | undefined;
  // OneUptime AI's reads of this pull request today (UTC), and the input of the last.
  aiReadDay?: string | undefined;
  aiReadsToday?: number | undefined;
  aiInputHash?: string | undefined;
  // The input of OneUptime AI's last read of the Sensitive data section (#10376).
  sensitiveDataAiInputHash?: string | undefined;
  /*
   * Every leak a review of this pull request posted, once each, and when a
   * later review no longer found it (#10376): what AI Results counts as
   * caught before it merged.
   */
  caughtLeaks?: Array<ProductionReviewCaughtLeak> | undefined;
  /*
   * GitHub only: the leaks whose suggested change was posted on its line,
   * by key - each is posted once, however many pushes show it.
   */
  suggestedLeakKeys?: Array<string> | undefined;
  // Attempts at the latest request that failed (a GitHub or database blip).
  failedAttempts?: number | undefined;
  /*
   * Optional per-PR opt-in for SLO error-budget deploy-freeze check escalation
   * (P4.6). Unset / false leaves the check non-breaking (neutral).
   */
  enforceSloDeployFreeze?: boolean | "action_required" | "failure" | undefined;
}

/*
 * The fix of a group of Data Security issues' cause, once
 * (CodeFixTaskType.FixInfrastructureCode, #10370): what its Runner is
 * handed and its pull request says. Names, ids and the request as Data
 * Security's input builder wrote it - never a value, a sample or a record.
 */
export interface InfrastructureFixTaskContext {
  // The group of issues whose cause it fixes.
  groupId: string;
  checkId: string;
  // What the pull request is called: "Turn on access logging in the static-site module".
  title: string;
  // The group's cause, in English: "the static-site module".
  cause: string;
  // The request the coding agent reads (DataSecurityAiInput.buildFixIssueGroupRequest).
  request: string;
  // The code that declares the stores: its kind and the files named after them.
  codeKind?: string | undefined;
  paths?: Array<string> | undefined;
  // The stores and issues it fixes, for the pull request's description.
  stores: Array<InfrastructureFixStore>;
  // How many stores the group's fix is for; more than `stores` lists when it was long.
  storeCount: number;
  // Where the group's issues are in OneUptime.
  issuesUrl?: string | undefined;
}

export interface InfrastructureFixStore {
  name: string;
  kind?: string | undefined;
  region?: string | undefined;
  issueId: string;
  // Its issue's page in OneUptime.
  issueUrl?: string | undefined;
}

// The most stores a fix's context lists, and the longest text it keeps.
export const MAX_INFRASTRUCTURE_FIX_STORES: number = 200;
const MAX_INFRASTRUCTURE_FIX_TEXT: number = 20_000;
const MAX_INFRASTRUCTURE_FIX_NAME: number = 300;

function readFixText(value: unknown, max: number): string {
  return typeof value === "string" ? value.slice(0, max) : "";
}

/*
 * A fix's context as a run carries it, read defensively, or null when it
 * is not one: no group, no request, or no store.
 */
export function getInfrastructureFixTaskContext(
  value: unknown,
): InfrastructureFixTaskContext | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const raw: Record<string, unknown> = value as Record<string, unknown>;
  const groupId: string = readFixText(raw["groupId"], 100);
  const request: string = readFixText(
    raw["request"],
    MAX_INFRASTRUCTURE_FIX_TEXT,
  );
  const stores: Array<InfrastructureFixStore> = (
    Array.isArray(raw["stores"]) ? (raw["stores"] as Array<unknown>) : []
  )
    .slice(0, MAX_INFRASTRUCTURE_FIX_STORES)
    .map((item: unknown): InfrastructureFixStore | null => {
      if (!item || typeof item !== "object" || Array.isArray(item)) {
        return null;
      }

      const store: Record<string, unknown> = item as Record<string, unknown>;
      const name: string = readFixText(
        store["name"],
        MAX_INFRASTRUCTURE_FIX_NAME,
      );
      const issueId: string = readFixText(store["issueId"], 100);

      if (!name || !issueId) {
        return null;
      }

      const kind: string = readFixText(
        store["kind"],
        MAX_INFRASTRUCTURE_FIX_NAME,
      );
      const region: string = readFixText(
        store["region"],
        MAX_INFRASTRUCTURE_FIX_NAME,
      );
      const issueUrl: string = readFixText(store["issueUrl"], 2000);

      return {
        name,
        issueId,
        ...(kind ? { kind } : {}),
        ...(region ? { region } : {}),
        ...(issueUrl ? { issueUrl } : {}),
      };
    })
    .filter(
      (
        store: InfrastructureFixStore | null,
      ): store is InfrastructureFixStore => {
        return store !== null;
      },
    );

  if (!groupId || !request.trim() || stores.length === 0) {
    return null;
  }

  const codeKind: string = readFixText(raw["codeKind"], 100);
  const paths: Array<string> = (
    Array.isArray(raw["paths"]) ? (raw["paths"] as Array<unknown>) : []
  )
    .map((path: unknown): string => {
      return readFixText(path, 500);
    })
    .filter(Boolean)
    .slice(0, 5);
  const issuesUrl: string = readFixText(raw["issuesUrl"], 2000);
  const storeCount: unknown = raw["storeCount"];

  return {
    groupId,
    checkId: readFixText(raw["checkId"], 100),
    title:
      readFixText(raw["title"], MAX_INFRASTRUCTURE_FIX_NAME) ||
      "Fix the cause of Data Security issues",
    cause: readFixText(raw["cause"], MAX_INFRASTRUCTURE_FIX_NAME),
    request,
    stores,
    storeCount:
      typeof storeCount === "number" &&
      Number.isSafeInteger(storeCount) &&
      storeCount >= stores.length
        ? storeCount
        : stores.length,
    ...(codeKind ? { codeKind } : {}),
    ...(paths.length > 0 ? { paths } : {}),
    ...(issuesUrl ? { issuesUrl } : {}),
  };
}

/*
 * The folder an infrastructure fix starts in: the deepest one every file
 * that declares its stores is in ("modules/static-site"), or null for the
 * repository's root.
 */
export function getInfrastructureFixFolder(
  paths: ReadonlyArray<string> | undefined,
): string | null {
  const folders: Array<Array<string>> = (paths || [])
    .map((path: string): Array<string> => {
      return path.split("/").filter(Boolean).slice(0, -1);
    })
    .filter((parts: Array<string>): boolean => {
      return parts.length > 0;
    });

  if (folders.length === 0 || folders.length !== (paths || []).length) {
    return null;
  }

  const shared: Array<string> = [];

  for (let index: number = 0; index < folders[0]!.length; index++) {
    const part: string = folders[0]![index]!;

    if (
      !folders.every((parts: Array<string>): boolean => {
        return parts[index] === part;
      })
    ) {
      break;
    }

    shared.push(part);
  }

  return shared.length > 0 ? shared.join("/") : null;
}

/*
 * The fix of a service's telemetry leaks in its code, in one pull request
 * (CodeFixTaskType.FixSensitiveDataInTelemetry, #10367): what its Runner
 * is handed and its pull request says, and what #10368 follows to
 * production - every leak it fixes, by its issue, store, location and data
 * type (Types/DataSecurity/TelemetryLeakFix). Places, keys, data types and
 * masked templates only - never a value, a sample, a record or an excerpt.
 */
export interface TelemetryLeakFixTaskContext {
  /*
   * Whose code it changes: a service's, or a RUM application's front end
   * (#10933) - left out, a service's. serviceId and serviceName carry the
   * owner's id and name either way.
   */
  ownerKind?: TelemetryLeakFixOwnerKind | undefined;
  serviceId: string;
  serviceName: string;
  // What the pull request is called: "Stop checkout writing sensitive data to its telemetry".
  title: string;
  // The request the coding agent reads (DataSecurityAiInput.buildFixTelemetryLeaksRequest).
  request: string;
  strategy: TelemetryLeakFixStrategy;
  // The distinct places the leaks are written in, as the strategy counted them.
  placeCount: number;
  leaks: Array<TelemetryLeakFixLeak>;
  // The issues it fixes, for its description.
  issues: Array<TelemetryLeakFixIssue>;
  // The attribute keys, and the data types in text, the redaction step covers.
  redactionKeys: Array<string>;
  redactionDataTypes: Array<string>;
  // The files the agent starts from, as the repository holds them.
  startFiles: Array<string>;
  // The service's folder in the repository: a monorepo's, or none for its root.
  folder?: string | undefined;
  // A secret is among the leaks: its pull request says to rotate it.
  hasSecrets: boolean;
  // Where the service's issues are in OneUptime.
  issuesUrl?: string | undefined;
}

/*
 * A telemetry fix's context as a run carries it, read defensively, or null
 * when it is not one: no service, no request, or no leak.
 */
export function getTelemetryLeakFixTaskContext(
  value: unknown,
): TelemetryLeakFixTaskContext | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const raw: Record<string, unknown> = value as Record<string, unknown>;
  const serviceId: string = readFixText(raw["serviceId"], 100);
  const request: string = readFixText(
    raw["request"],
    MAX_INFRASTRUCTURE_FIX_TEXT,
  );
  const leaks: Array<TelemetryLeakFixLeak> = readTelemetryLeakList(
    raw["leaks"],
    readTelemetryLeakFixLeak,
    MAX_TELEMETRY_LEAKS_PER_FIX,
  );

  if (!serviceId || !request.trim() || leaks.length === 0) {
    return null;
  }

  const strategy: unknown = raw["strategy"];
  const placeCount: unknown = raw["placeCount"];
  const folder: string = readFixText(
    raw["folder"],
    MAX_TELEMETRY_LEAK_PATH_LENGTH,
  ).trim();
  const issuesUrl: string = readFixText(raw["issuesUrl"], 2000);
  const serviceName: string = readFixText(
    raw["serviceName"],
    MAX_TELEMETRY_LEAK_NAME_LENGTH,
  );

  return {
    ...(isTelemetryLeakFixOwnerKind(raw["ownerKind"]) &&
    raw["ownerKind"] !== TelemetryLeakFixOwnerKind.Service
      ? { ownerKind: raw["ownerKind"] }
      : {}),
    serviceId,
    serviceName,
    title:
      readFixText(raw["title"], MAX_INFRASTRUCTURE_FIX_NAME) ||
      "Stop writing sensitive data to telemetry",
    request,
    strategy: isTelemetryLeakFixStrategy(strategy)
      ? strategy
      : TelemetryLeakFixStrategy.CallSites,
    placeCount:
      typeof placeCount === "number" &&
      Number.isSafeInteger(placeCount) &&
      placeCount >= 0
        ? placeCount
        : 0,
    leaks,
    issues: readTelemetryLeakList(
      raw["issues"],
      readTelemetryLeakFixIssue,
      MAX_TELEMETRY_LEAK_ISSUES,
    ),
    redactionKeys: readTelemetryLeakTexts(
      raw["redactionKeys"],
      MAX_TELEMETRY_LEAK_REDACTION_KEYS,
      MAX_TELEMETRY_LEAK_PATH_LENGTH,
    ),
    redactionDataTypes: readTelemetryLeakTexts(
      raw["redactionDataTypes"],
      MAX_TELEMETRY_LEAK_REDACTION_KEYS,
      MAX_TELEMETRY_LEAK_NAME_LENGTH,
    ),
    startFiles: readTelemetryLeakTexts(
      raw["startFiles"],
      MAX_TELEMETRY_LEAK_START_FILES,
      MAX_TELEMETRY_LEAK_PATH_LENGTH,
    ),
    ...(folder ? { folder } : {}),
    hasSecrets:
      raw["hasSecrets"] === true ||
      leaks.some((leak: TelemetryLeakFixLeak): boolean => {
        return leak.isSecret;
      }),
    ...(issuesUrl.startsWith("https://") || issuesUrl.startsWith("http://")
      ? { issuesUrl }
      : {}),
  };
}

// The issues a telemetry fix's context fixes, each once: what #10368 marks fixed.
export function getTelemetryLeakFixIssueIds(
  fix: TelemetryLeakFixTaskContext | null | undefined,
): Array<string> {
  const ids: Array<string> = [];

  for (const id of [
    ...(fix?.leaks || []).map((leak: TelemetryLeakFixLeak): string => {
      return leak.issueId;
    }),
    ...(fix?.issues || []).map((issue: TelemetryLeakFixIssue): string => {
      return issue.issueId;
    }),
  ]) {
    const lower: string = id.toLowerCase();

    if (lower && !ids.includes(lower)) {
      ids.push(lower);
    }
  }

  return ids;
}

export interface CodeFixTaskContext {
  /*
   * FixFromIncident: the exact investigation whose published RootCause is
   * the task's context. This prevents a later re-investigation from changing
   * the report between the user's click and the worker claiming the task.
   */
  sourceInvestigationRunId?: string | undefined;
  /*
   * Snapshot of that run's published analysis. Fix tasks can wait in the
   * queue, so reading the feed again when the worker claims the task would
   * let a later re-investigation silently change the requested fix.
   */
  sourceInvestigationAnalysisMarkdown?: string | undefined;
  // FixPerformance: the analyzed trace.
  traceId?: string | undefined;
  // Best-effort service attribution resolved from the trace's spans.
  serviceName?: string | undefined;
  // The deterministic span-tree findings — the recipe's entire evidence.
  performanceFindings?: Array<PerformanceFinding> | undefined;
  // code.* attribute locations for stack-trace-style repo resolution.
  codeLocations?: Array<PerformanceCodeLocation> | undefined;
  /*
   * ImproveLogging / ImproveTracing: the telemetry service whose
   * instrumentation the recipe improves (serviceName above carries its
   * name for repository resolution and PR wording).
   */
  telemetryServiceId?: string | undefined;
  /*
   * The GitHub Implement / Revise / Review recipes: the conversation the run
   * came from and must report back to.
   */
  github?: GitHubTaskContext | undefined;
  /*
   * CodeRequest: what a person asked in this turn, in Code, and the context
   * they added to it (see Types/AI/CodeTask). The repository is the run's
   * codeRepositoryId, and the turns before this one are the runs of the same
   * task (codeTaskId).
   */
  request?: CodeTaskRequest | undefined;
  /*
   * CodeRequest asked from a fix of OneUptime AI's on a cloud resource
   * declared as code: the fix and the step whose change the pull request
   * makes in the code (Utils/AiRemediation/DeclaredCodeChange). Kept on the
   * task's first turn only.
   */
  declaredCodeChange?: DeclaredCodeChangeTaskContext | undefined;
  /*
   * The fix of a group of Data Security issues' cause, once
   * (CodeFixTaskType.FixInfrastructureCode, #10370).
   */
  infrastructureFix?: InfrastructureFixTaskContext | undefined;
  /*
   * The fix of a service's telemetry leaks in its code, in one pull request
   * (CodeFixTaskType.FixSensitiveDataInTelemetry, #10367).
   */
  telemetryLeakFix?: TelemetryLeakFixTaskContext | undefined;
  /*
   * FinOps-to-Code IaC / Kubernetes right-sizing pull request
   * (CodeFixTaskType.FixCostOptimization, #13211).
   */
  costOptimizationFix?: CostOptimizationFixTaskContext | undefined;
  /*
   * Self-improving AI app regression fix (CodeFixTaskType.FixLlmQuality,
   * #13210): clustered, privacy-redacted production LLM failure signatures
   * (finish reasons, redacted eval notes, tool error categories, signature
   * hashes, token/cost stats — never raw prompts, completions, or PII).
   */
  llmQualityFix?: LlmQualityFixTaskContext | undefined;
  /*
   * GitHubPullRequestProductionReview: what the pull request's review was
   * asked to do, and what it keeps between reviews. `github` names a
   * GitHub pull request, `codeHostPullRequest` one on any other host.
   */
  productionReview?: ProductionReviewTaskContext | undefined;
  /*
   * GitHubPullRequestProductionReview of a pull (or merge) request on
   * GitLab, Forgejo or Gitea: which one, and where it is.
   */
  codeHostPullRequest?: CodeHostPullRequestTaskContext | undefined;
  /*
   * Interactive @oneuptime command triggered from a GitLab, Forgejo, or
   * Gitea issue or merge/pull request comment.
   */
  codeHostCommand?: CodeHostCommandTaskContext | undefined;
  /*
   * ImproveInstrumentation / FixFromIncident opened on their own: the code
   * repositories the auto remediation rules that opened the run allow it to
   * be made in (Types/CodeRepository/CodeRepositoryAllowance). Absent - on
   * a run a person started, on a run opened with no rule or with a rule
   * that names none, and on a run queued before rules named repositories -
   * every connected repository. The run's repository is resolved among
   * these only, when it is queued and again when it starts.
   */
  allowedCodeRepositoryIds?: Array<string> | undefined;
  /*
   * A fix a person asked for outside Code - a trace's FixPerformance
   * (#11075), an incident's or alert's FixFromIncident, a service's
   * ImproveLogging or ImproveTracing (#11209): the repository it works in,
   * decided when it was queued (CodeFixPersonRepository) - the one they
   * picked (the suggestion's `repositories`) when no connected repository
   * was found to hold the code for certain, or the one the run's facts
   * resolved to among the repositories the person may use in Code. The run
   * works in it, when it is queued and again when it starts
   * (getRunRepositoryAllowance), so it is never made in one the person may
   * not use. Absent - on an automatic run, and on runs queued before - the
   * repository is resolved from the run's facts, as for every other run.
   */
  pickedCodeRepositoryId?: string | undefined;
  /*
   * System-authored CI failure auto-repair revision on an open OneUptime AI
   * pull request (Issue #13179). Carried alongside `github` (for GitHub PRs)
   * or `codeHostPullRequest` (for GitLab/Forgejo MRs/PRs).
   */
  ciFailureAutoRepair?: CiFailureAutoRepairTaskContext | undefined;
  /*
   * Round-2 code-fix run triggered after a merged AI fix PR regressed in
   * production (Issue #13180). Persisted inside AIRun.taskContext so automatic
   * follow-ups are strictly capped at 1 per original fix and never chain into
   * Round-3.
   */
  regressionFollowUp?: FixRegressionFollowUpTaskContext | undefined;
  /*
   * Deterministic Git revert PR task queued via Runner when direct CodeHost
   * revert is ineligible (e.g. added/renamed files or subsequent edits on the
   * target branch) (Issue #13180).
   */
  gitRevert?: GitRevertTaskContext | undefined;
  /*
   * Frontend RUM UX regression fix (CodeFixTaskType.FixRumUx, #13208): route,
   * failing selector/component hint, frustration breakdown, source-mapped
   * browser JS errors, linked failing/slow network calls, Web Vitals (LCP/
   * INP/CLS), and funnel evidence captured at trigger time.
   */
  rumUxFix?: RumUxFixTaskContext | undefined;
}

export enum CiFailureRepairTriggerSource {
  GitHubCheckRun = "github_check_run",
  GitHubWorkflowRun = "github_workflow_run",
  Polling = "polling",
}

/*
 * Context for a system-authored CI failure auto-repair revision on an open
 * OneUptime-authored pull request (Issue #13179). Stored inside
 * AIRun.taskContext so prior repair attempts per PR can be counted and active
 * repair runs deduped without schema changes.
 */
export interface CiFailureAutoRepairTaskContext {
  // The AIAgentTaskPullRequest row id this repair targets.
  pullRequestRecordId: string;
  // The originating AIRun that opened the pull request, when present.
  originatingAiRunId?: string | undefined;
  // The OneUptime CodeRepository row id.
  codeRepositoryId: string;
  // Pull request number (GitHub/Forgejo) or merge request iid (GitLab).
  pullRequestNumber: number;
  // Pinned branch to check out and push to (never force-pushed).
  headRefName: string;
  // Head commit SHA observed when CI failed, when known.
  headSha?: string | undefined;
  // 1-indexed repair attempt number (capped at MAX_CI_REPAIR_ATTEMPTS = 2).
  attemptNumber: number;
  // Maximum CI repair attempts allowed for this pull request.
  maxAttempts: number;
  // How the failing CI check was detected.
  triggerSource: CiFailureRepairTriggerSource;
  // Names of the failing checks, jobs, or pipeline stages.
  failingCheckNames: Array<string>;
  // Bounded, redacted failing check annotations and/or job log tail.
  failureSummary: string;
}

const MAX_CI_REPAIR_CHECK_NAMES: number = 20;
const MAX_CI_REPAIR_CHECK_NAME_LENGTH: number = 200;
const MAX_CI_REPAIR_SUMMARY_LENGTH: number = 16_000;

function isCiFailureRepairTriggerSource(
  value: unknown,
): value is CiFailureRepairTriggerSource {
  return (
    value === CiFailureRepairTriggerSource.GitHubCheckRun ||
    value === CiFailureRepairTriggerSource.GitHubWorkflowRun ||
    value === CiFailureRepairTriggerSource.Polling
  );
}

/*
 * Treat partial, empty and malformed JSON as no CI repair context so claim
 * guards, task details endpoints and attempt counters never act on half-built
 * records.
 */
export function getCiFailureAutoRepairTaskContext(
  taskContext: CodeFixTaskContext | null | undefined,
): CiFailureAutoRepairTaskContext | null {
  const repair: CiFailureAutoRepairTaskContext | undefined =
    taskContext?.ciFailureAutoRepair;

  if (!repair || typeof repair !== "object" || Array.isArray(repair)) {
    return null;
  }

  const pullRequestRecordId: string =
    typeof repair.pullRequestRecordId === "string"
      ? repair.pullRequestRecordId.trim()
      : "";
  const codeRepositoryId: string =
    typeof repair.codeRepositoryId === "string"
      ? repair.codeRepositoryId.trim()
      : "";
  const headRefName: string =
    typeof repair.headRefName === "string" ? repair.headRefName.trim() : "";

  if (
    !pullRequestRecordId ||
    !codeRepositoryId ||
    !headRefName ||
    typeof repair.pullRequestNumber !== "number" ||
    !Number.isSafeInteger(repair.pullRequestNumber) ||
    repair.pullRequestNumber < 1 ||
    typeof repair.attemptNumber !== "number" ||
    !Number.isSafeInteger(repair.attemptNumber) ||
    repair.attemptNumber < 1 ||
    typeof repair.maxAttempts !== "number" ||
    !Number.isSafeInteger(repair.maxAttempts) ||
    repair.maxAttempts < 1 ||
    !isCiFailureRepairTriggerSource(repair.triggerSource)
  ) {
    return null;
  }

  const failingCheckNames: Array<string> = (
    Array.isArray(repair.failingCheckNames) ? repair.failingCheckNames : []
  )
    .filter((entry: unknown): entry is string => {
      return typeof entry === "string" && entry.trim().length > 0;
    })
    .slice(0, MAX_CI_REPAIR_CHECK_NAMES)
    .map((entry: string): string => {
      return entry.trim().slice(0, MAX_CI_REPAIR_CHECK_NAME_LENGTH);
    });

  const failureSummary: string =
    typeof repair.failureSummary === "string"
      ? repair.failureSummary.slice(0, MAX_CI_REPAIR_SUMMARY_LENGTH)
      : "";

  const originatingAiRunId: string =
    typeof repair.originatingAiRunId === "string"
      ? repair.originatingAiRunId.trim()
      : "";

  const headSha: string =
    typeof repair.headSha === "string" ? repair.headSha.trim() : "";

  return {
    pullRequestRecordId,
    ...(originatingAiRunId ? { originatingAiRunId } : {}),
    codeRepositoryId,
    pullRequestNumber: repair.pullRequestNumber,
    headRefName,
    ...(headSha ? { headSha } : {}),
    attemptNumber: repair.attemptNumber,
    maxAttempts: repair.maxAttempts,
    triggerSource: repair.triggerSource,
    failingCheckNames,
    failureSummary,
  };
}

/*
 * A pull request on another host, as a task names it: whole - its
 * repository, a host that has production reviews and is not GitHub, a
 * number - or null.
 */
export function getCodeHostPullRequestTaskContext(
  taskContext: CodeFixTaskContext | null | undefined,
): CodeHostPullRequestTaskContext | null {
  const pullRequest: CodeHostPullRequestTaskContext | undefined =
    taskContext?.codeHostPullRequest;

  if (
    !pullRequest ||
    typeof pullRequest !== "object" ||
    typeof pullRequest.codeRepositoryId !== "string" ||
    pullRequest.codeRepositoryId.trim().length === 0 ||
    !CodeHost.isKnownType(pullRequest.provider) ||
    pullRequest.provider === CodeRepositoryType.GitHub ||
    !CodeHost.can(pullRequest.provider, CodeHostCapability.ProductionReview) ||
    typeof pullRequest.pullRequestNumber !== "number" ||
    !Number.isSafeInteger(pullRequest.pullRequestNumber) ||
    pullRequest.pullRequestNumber < 1
  ) {
    return null;
  }

  return pullRequest;
}

/*
 * The pull request a task is about, whichever host it is on - GitHub's
 * from `github`, every other host's from `codeHostPullRequest` - or null.
 */
export function getReviewedPullRequest(
  taskContext: CodeFixTaskContext | null | undefined,
): ReviewedPullRequest | null {
  const github: GitHubTaskContext | null = getGitHubTaskContext(taskContext);

  if (github && typeof github.pullRequestNumber === "number") {
    return {
      codeRepositoryId: github.codeRepositoryId,
      provider: CodeRepositoryType.GitHub,
      number: github.pullRequestNumber,
      isFromFork: Boolean(github.isPullRequestFromFork),
    };
  }

  const other: CodeHostPullRequestTaskContext | null =
    getCodeHostPullRequestTaskContext(taskContext);

  if (!other) {
    return null;
  }

  const reviewed: ReviewedPullRequest = {
    codeRepositoryId: other.codeRepositoryId,
    provider: other.provider,
    number: other.pullRequestNumber,
    isFromFork: Boolean(other.isPullRequestFromFork),
  };

  if (typeof other.pullRequestUrl === "string" && other.pullRequestUrl) {
    reviewed.url = other.pullRequestUrl;
  }

  return reviewed;
}

/*
 * A production review task's context, when it is whole: a pull request -
 * named in `github`, or on another host in `codeHostPullRequest` - and a
 * request to review it. Null otherwise.
 */
export function getProductionReviewTaskContext(
  taskContext: CodeFixTaskContext | null | undefined,
): ProductionReviewTaskContext | null {
  const review: ProductionReviewTaskContext | undefined =
    taskContext?.productionReview;

  if (
    !review ||
    typeof review !== "object" ||
    typeof review.requestNumber !== "number" ||
    !Number.isSafeInteger(review.requestNumber) ||
    review.requestNumber < 1 ||
    typeof review.requestedAt !== "string" ||
    typeof review.headSha !== "string"
  ) {
    return null;
  }

  if (!getReviewedPullRequest(taskContext)) {
    return null;
  }

  return review;
}

/*
 * Treat partial, empty and malformed JSON as no request: a CodeRequest run
 * that cannot say what was asked is not executable.
 */
export function getCodeTaskRequest(
  taskContext: CodeFixTaskContext | null | undefined,
): CodeTaskRequest | null {
  const request: CodeTaskRequest | undefined = taskContext?.request;

  if (
    !request ||
    typeof request.message !== "string" ||
    request.message.trim().length === 0
  ) {
    return null;
  }

  const result: CodeTaskRequest = {
    message: request.message,
    context: Array.isArray(request.context) ? request.context : [],
  };

  /*
   * The branch the person picked to start from, kept only when git would
   * take it: whatever reads it (the Runner's brief, the conversation) gets
   * a branch name or nothing.
   */
  if (
    typeof request.baseBranch === "string" &&
    CodeTaskBranchName.isValid(request.baseBranch)
  ) {
    result.baseBranch = request.baseBranch;
  }

  return result;
}

/*
 * Canonical JSON shape persisted for a Recommended investigation. Unlike the
 * normalized snapshot returned below, these names are the established
 * AIRun.taskContext wire contract.
 */
export type InvestigationCodeFixTaskContext = CodeFixTaskContext & {
  sourceInvestigationRunId: string;
  sourceInvestigationAnalysisMarkdown: string;
};

/*
 * Treat partial, empty and malformed JSON as no snapshot. The same validator
 * is shared by the trigger, claim guard and task-details reader so none of
 * those boundaries can silently fall back to a different investigation.
 */
export function getInvestigationCodeFixTaskSnapshot(
  taskContext: CodeFixTaskContext | null | undefined,
): InvestigationCodeFixTaskSnapshot | null {
  const investigationRunId: unknown = taskContext?.sourceInvestigationRunId;
  const investigationAnalysisMarkdown: unknown =
    taskContext?.sourceInvestigationAnalysisMarkdown;

  if (
    typeof investigationRunId !== "string" ||
    investigationRunId.trim().length === 0 ||
    typeof investigationAnalysisMarkdown !== "string" ||
    investigationAnalysisMarkdown.trim().length === 0
  ) {
    return null;
  }

  return {
    investigationRunId,
    investigationAnalysisMarkdown,
  };
}

/*
 * Treat partial, empty and malformed JSON as no GitHub context. Shared by the
 * trigger, the task-details endpoint and the reply helper so none of those
 * boundaries can fall back to a half-built conversation — a run that cannot
 * name its repository AND its issue-or-pull-request is not executable, and
 * one that names both is a bug, not a convenience.
 */
export function getGitHubTaskContext(
  taskContext: CodeFixTaskContext | null | undefined,
): GitHubTaskContext | null {
  const github: GitHubTaskContext | undefined = taskContext?.github;

  if (!github) {
    return null;
  }

  const requiredStrings: Array<unknown> = [
    github.codeRepositoryId,
    github.installationId,
    github.organizationName,
    github.repositoryName,
    github.commandType,
  ];

  for (const value of requiredStrings) {
    if (typeof value !== "string" || value.trim().length === 0) {
      return null;
    }
  }

  const hasIssue: boolean = typeof github.issueNumber === "number";
  const hasPullRequest: boolean = typeof github.pullRequestNumber === "number";

  if (hasIssue === hasPullRequest) {
    return null;
  }

  return github;
}

/*
 * The issue or pull request number this run is about. GitHub numbers both in
 * the same sequence per repository, and the conversation API addresses both
 * as `/issues/{n}` — so the app's replies always go here, whichever it is.
 */
export function getGitHubConversationNumber(github: GitHubTaskContext): number {
  return (github.pullRequestNumber ?? github.issueNumber)!;
}

/*
 * Treat partial, empty and malformed JSON as no code-host command context.
 */
export function getCodeHostCommandTaskContext(
  taskContext: CodeFixTaskContext | null | undefined,
): CodeHostCommandTaskContext | null {
  const command: CodeHostCommandTaskContext | undefined =
    taskContext?.codeHostCommand;

  if (!command || typeof command !== "object") {
    return null;
  }

  const requiredStrings: Array<unknown> = [
    command.codeRepositoryId,
    command.organizationName,
    command.repositoryName,
    command.commandType,
  ];

  for (const value of requiredStrings) {
    if (typeof value !== "string" || value.trim().length === 0) {
      return null;
    }
  }

  if (
    !CodeHost.isKnownType(command.provider) ||
    command.provider === CodeRepositoryType.GitHub
  ) {
    return null;
  }

  const hasIssue: boolean =
    typeof command.issueNumber === "number" &&
    Number.isSafeInteger(command.issueNumber) &&
    command.issueNumber >= 1;
  const hasPullRequest: boolean =
    typeof command.pullRequestNumber === "number" &&
    Number.isSafeInteger(command.pullRequestNumber) &&
    command.pullRequestNumber >= 1;

  if (hasIssue === hasPullRequest) {
    return null;
  }

  return command;
}

export function getCodeHostCommandConversationNumber(
  command: CodeHostCommandTaskContext,
): number {
  return (command.pullRequestNumber ?? command.issueNumber)!;
}

export enum FixRegressionFollowUpTrigger {
  Automatic = "automatic",
  Manual = "manual",
}

/*
 * Context for a Round-2 code-fix run queued after a merged OneUptime AI fix
 * regressed in production (Issue #13180). Stored inside AIRun.taskContext so
 * prior follow-up attempts per original fix can be counted, deduplicated, and
 * capped without Postgres schema changes.
 */
export interface FixRegressionFollowUpTaskContext {
  // Original regressed AIAgentTaskPullRequest row id.
  originalPullRequestId: string;
  // Originating AIRun id of the regressed pull request, when present.
  originalAiRunId?: string | undefined;
  // Pull request number, URL, and merge commit SHA of the failed Round-1 fix.
  originalPullRequestNumber?: number | undefined;
  originalPullRequestUrl?: string | undefined;
  originalMergeCommitSha?: string | undefined;
  // 2 for the Round-2 follow-up; prevents Round-2 -> Round-3 auto chains.
  roundNumber: number;
  trigger: FixRegressionFollowUpTrigger;
  productionCheck?: FixProductionCheck | undefined;
  // Bounded, redacted summaries assembled at follow-up queue time.
  regressionSummary: string;
  previousDiffSummary?: string | undefined;
  postDeployTelemetrySummary?: string | undefined;
  deployedVersion?: string | undefined;
  deployedCommitSha?: string | undefined;
}

export interface GitRevertTaskContext {
  originalPullRequestId: string;
  originalPullRequestNumber?: number | undefined;
  originalMergeCommitSha: string;
  revertBranchName: string;
  baseBranchName: string;
}

// Which kind of resource a FixCostOptimization PR right-sizes (#13211).
export enum CostOptimizationTargetKind {
  KubernetesWorkload = "KubernetesWorkload",
  CloudResource = "CloudResource",
}

// Current vs recommended sizing and safety headroom floors.
export interface CostOptimizationResourceSizing {
  // Kubernetes CPU requests (cores, e.g. 2.0 -> 0.5).
  currentCpuCores?: number | undefined;
  recommendedCpuCores?: number | undefined;
  observedCpuP95Cores?: number | undefined;
  // Non-negotiable minimum safe CPU floor (observed peak/P95 + headroom).
  safetyFloorCpuCores?: number | undefined;
  // Kubernetes memory requests (bytes, e.g. 4 GiB -> 1 GiB).
  currentMemoryBytes?: number | undefined;
  recommendedMemoryBytes?: number | undefined;
  observedMemoryPeakBytes?: number | undefined;
  // Non-negotiable minimum safe memory floor (observed peak + headroom).
  safetyFloorMemoryBytes?: number | undefined;
  // Cloud resource sizing (e.g. "m5.2xlarge" -> "m5.large").
  currentInstanceType?: string | undefined;
  recommendedInstanceType?: string | undefined;
  // Safety headroom percentage applied over observed peak/P95 (default 25).
  headroomPercent?: number | undefined;
}

/*
 * FinOps-to-Code right-sizing task context (CodeFixTaskType.FixCostOptimization,
 * #13211): carries DeclaredCodeOwner IaC/K8s hints, current vs recommended
 * requests or cloud instance sizing, safety headroom floors, and expected
 * savings for both the Runner PR handler and CostOptimizationFixWatch.
 */
export interface CostOptimizationFixTaskContext {
  targetKind: CostOptimizationTargetKind;
  // Pull request title subject, e.g. "Right-size checkout-api CPU and memory requests".
  title: string;
  // Structured request text for the coding agent.
  request: string;
  // Target workload/container or cloud resource display name.
  resourceName: string;
  resourceId?: string | undefined;
  resourceType?: string | undefined;
  // Kubernetes workload coordinates.
  kubernetesClusterId?: string | undefined;
  clusterName?: string | undefined;
  namespace?: string | undefined;
  controllerKind?: string | undefined;
  controllerName?: string | undefined;
  containerName?: string | undefined;
  // Cloud resource coordinates.
  cloudAccountId?: string | undefined;
  cloudResourceId?: string | undefined;
  cloudCostRecommendationId?: string | undefined;
  provider?: string | undefined;
  region?: string | undefined;
  // Linked OneUptime service for p99 latency & side-effect verification.
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  // DeclaredCodeOwner hints (Terraform, Helm, Kustomize, K8s manifests).
  codeKind?: string | undefined;
  managedAs?: string | undefined;
  paths?: Array<string> | undefined;
  ownerReason?: string | undefined;
  // Current vs recommended sizing and non-negotiable safety floors.
  sizing: CostOptimizationResourceSizing;
  // Cost projections for PR copy and post-deploy verification.
  baselineMonthlyCostUsd?: number | undefined;
  estimatedMonthlySavingsUsd?: number | undefined;
  expectedSavingsPercent?: number | undefined;
  currency?: string | undefined;
  // Deep link to the originating recommendation or Kubernetes cost view.
  recommendationUrl?: string | undefined;
}

const MAX_COST_OPT_PATHS: number = 10;
const MAX_COST_OPT_TEXT: number = 20_000;
const MAX_COST_OPT_NAME: number = 300;

function isCostOptimizationTargetKind(
  value: unknown,
): value is CostOptimizationTargetKind {
  return (
    value === CostOptimizationTargetKind.KubernetesWorkload ||
    value === CostOptimizationTargetKind.CloudResource
  );
}

function readNonNegativeFinite(value: unknown): number | undefined {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
    return undefined;
  }

  return value;
}

function readPositiveFinite(value: unknown): number | undefined {
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
    return undefined;
  }

  return value;
}

/*
 * Defensive reader for AIRun.taskContext.costOptimizationFix: rejects missing,
 * malformed, or incomplete contexts so claim guards, task details endpoints,
 * and watches fail closed.
 */
export function getCostOptimizationFixTaskContext(
  value: unknown,
): CostOptimizationFixTaskContext | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const raw: Record<string, unknown> = value as Record<string, unknown>;
  const targetKind: unknown = raw["targetKind"];

  if (!isCostOptimizationTargetKind(targetKind)) {
    return null;
  }

  const resourceName: string = readFixText(
    raw["resourceName"],
    MAX_COST_OPT_NAME,
  ).trim();
  const request: string = readFixText(raw["request"], MAX_COST_OPT_TEXT);

  if (!resourceName || !request.trim()) {
    return null;
  }

  const rawSizing: unknown = raw["sizing"];

  if (!rawSizing || typeof rawSizing !== "object" || Array.isArray(rawSizing)) {
    return null;
  }

  const s: Record<string, unknown> = rawSizing as Record<string, unknown>;
  const currentCpuCores: number | undefined = readPositiveFinite(
    s["currentCpuCores"],
  );
  const recommendedCpuCores: number | undefined = readPositiveFinite(
    s["recommendedCpuCores"],
  );
  const observedCpuP95Cores: number | undefined = readNonNegativeFinite(
    s["observedCpuP95Cores"],
  );
  const safetyFloorCpuCores: number | undefined = readPositiveFinite(
    s["safetyFloorCpuCores"],
  );
  const currentMemoryBytes: number | undefined = readPositiveFinite(
    s["currentMemoryBytes"],
  );
  const recommendedMemoryBytes: number | undefined = readPositiveFinite(
    s["recommendedMemoryBytes"],
  );
  const observedMemoryPeakBytes: number | undefined = readNonNegativeFinite(
    s["observedMemoryPeakBytes"],
  );
  const safetyFloorMemoryBytes: number | undefined = readPositiveFinite(
    s["safetyFloorMemoryBytes"],
  );
  const currentInstanceType: string = readFixText(
    s["currentInstanceType"],
    120,
  ).trim();
  const recommendedInstanceType: string = readFixText(
    s["recommendedInstanceType"],
    120,
  ).trim();
  const headroomPercent: number | undefined = readNonNegativeFinite(
    s["headroomPercent"],
  );

  const hasSizingRecommendation: boolean = Boolean(
    recommendedCpuCores !== undefined ||
      recommendedMemoryBytes !== undefined ||
      recommendedInstanceType,
  );

  if (!hasSizingRecommendation) {
    return null;
  }

  const sizing: CostOptimizationResourceSizing = {
    ...(currentCpuCores !== undefined ? { currentCpuCores } : {}),
    ...(recommendedCpuCores !== undefined ? { recommendedCpuCores } : {}),
    ...(observedCpuP95Cores !== undefined ? { observedCpuP95Cores } : {}),
    ...(safetyFloorCpuCores !== undefined ? { safetyFloorCpuCores } : {}),
    ...(currentMemoryBytes !== undefined ? { currentMemoryBytes } : {}),
    ...(recommendedMemoryBytes !== undefined ? { recommendedMemoryBytes } : {}),
    ...(observedMemoryPeakBytes !== undefined
      ? { observedMemoryPeakBytes }
      : {}),
    ...(safetyFloorMemoryBytes !== undefined ? { safetyFloorMemoryBytes } : {}),
    ...(currentInstanceType ? { currentInstanceType } : {}),
    ...(recommendedInstanceType ? { recommendedInstanceType } : {}),
    ...(headroomPercent !== undefined
      ? { headroomPercent: Math.min(200, headroomPercent) }
      : {}),
  };

  const paths: Array<string> = (
    Array.isArray(raw["paths"]) ? (raw["paths"] as Array<unknown>) : []
  )
    .map((pathItem: unknown): string => {
      return readFixText(pathItem, 500).trim();
    })
    .filter(Boolean)
    .slice(0, MAX_COST_OPT_PATHS);

  const resourceId: string = readFixText(raw["resourceId"], 500).trim();
  const resourceType: string = readFixText(raw["resourceType"], 120).trim();
  const kubernetesClusterId: string = readFixText(
    raw["kubernetesClusterId"],
    100,
  ).trim();
  const clusterName: string = readFixText(
    raw["clusterName"],
    MAX_COST_OPT_NAME,
  ).trim();
  const namespace: string = readFixText(
    raw["namespace"],
    MAX_COST_OPT_NAME,
  ).trim();
  const controllerKind: string = readFixText(raw["controllerKind"], 100).trim();
  const controllerName: string = readFixText(
    raw["controllerName"],
    MAX_COST_OPT_NAME,
  ).trim();
  const containerName: string = readFixText(
    raw["containerName"],
    MAX_COST_OPT_NAME,
  ).trim();
  const cloudAccountId: string = readFixText(raw["cloudAccountId"], 100).trim();
  const cloudResourceId: string = readFixText(
    raw["cloudResourceId"],
    100,
  ).trim();
  const cloudCostRecommendationId: string = readFixText(
    raw["cloudCostRecommendationId"],
    100,
  ).trim();
  const provider: string = readFixText(raw["provider"], 60).trim();
  const region: string = readFixText(raw["region"], 100).trim();
  const serviceId: string = readFixText(raw["serviceId"], 100).trim();
  const serviceName: string = readFixText(
    raw["serviceName"],
    MAX_COST_OPT_NAME,
  ).trim();
  const codeKind: string = readFixText(raw["codeKind"], 100).trim();
  const managedAs: string = readFixText(raw["managedAs"], 200).trim();
  const ownerReason: string = readFixText(raw["ownerReason"], 100).trim();
  const currency: string = readFixText(raw["currency"], 16).trim();
  const recommendationUrl: string = readFixText(
    raw["recommendationUrl"],
    2000,
  ).trim();
  const baselineMonthlyCostUsd: number | undefined = readNonNegativeFinite(
    raw["baselineMonthlyCostUsd"],
  );
  const estimatedMonthlySavingsUsd: number | undefined = readNonNegativeFinite(
    raw["estimatedMonthlySavingsUsd"],
  );
  const rawExpectedPct: number | undefined = readNonNegativeFinite(
    raw["expectedSavingsPercent"],
  );
  const expectedSavingsPercent: number | undefined =
    rawExpectedPct !== undefined ? Math.min(100, rawExpectedPct) : undefined;

  return {
    targetKind,
    title:
      readFixText(raw["title"], MAX_COST_OPT_NAME).trim() ||
      `Right-size ${resourceName}`,
    request,
    resourceName,
    sizing,
    ...(resourceId ? { resourceId } : {}),
    ...(resourceType ? { resourceType } : {}),
    ...(kubernetesClusterId ? { kubernetesClusterId } : {}),
    ...(clusterName ? { clusterName } : {}),
    ...(namespace ? { namespace } : {}),
    ...(controllerKind ? { controllerKind } : {}),
    ...(controllerName ? { controllerName } : {}),
    ...(containerName ? { containerName } : {}),
    ...(cloudAccountId ? { cloudAccountId } : {}),
    ...(cloudResourceId ? { cloudResourceId } : {}),
    ...(cloudCostRecommendationId ? { cloudCostRecommendationId } : {}),
    ...(provider ? { provider } : {}),
    ...(region ? { region } : {}),
    ...(serviceId ? { serviceId } : {}),
    ...(serviceName ? { serviceName } : {}),
    ...(codeKind ? { codeKind } : {}),
    ...(managedAs ? { managedAs } : {}),
    ...(paths.length > 0 ? { paths } : {}),
    ...(ownerReason ? { ownerReason } : {}),
    ...(baselineMonthlyCostUsd !== undefined ? { baselineMonthlyCostUsd } : {}),
    ...(estimatedMonthlySavingsUsd !== undefined
      ? { estimatedMonthlySavingsUsd }
      : {}),
    ...(expectedSavingsPercent !== undefined ? { expectedSavingsPercent } : {}),
    ...(currency ? { currency } : {}),
    ...(recommendationUrl.startsWith("https://") ||
    recommendationUrl.startsWith("http://")
      ? { recommendationUrl }
      : {}),
  };
}

// Deepest shared directory of matched IaC/K8s manifest paths, or null for repo root.
export function getCostOptimizationFixFolder(
  paths: ReadonlyArray<string> | undefined,
): string | null {
  return getInfrastructureFixFolder(paths);
}

const MAX_REGRESSION_FOLLOWUP_TEXT: number = 12_000;

function isFixRegressionFollowUpTrigger(
  value: unknown,
): value is FixRegressionFollowUpTrigger {
  return (
    value === FixRegressionFollowUpTrigger.Automatic ||
    value === FixRegressionFollowUpTrigger.Manual
  );
}

export function getFixRegressionFollowUpTaskContext(
  taskContext: CodeFixTaskContext | null | undefined,
): FixRegressionFollowUpTaskContext | null {
  const followUp: FixRegressionFollowUpTaskContext | undefined =
    taskContext?.regressionFollowUp;

  if (!followUp || typeof followUp !== "object" || Array.isArray(followUp)) {
    return null;
  }

  const originalPullRequestId: string =
    typeof followUp.originalPullRequestId === "string"
      ? followUp.originalPullRequestId.trim()
      : "";

  if (
    !originalPullRequestId ||
    typeof followUp.roundNumber !== "number" ||
    !Number.isSafeInteger(followUp.roundNumber) ||
    followUp.roundNumber < 2 ||
    !isFixRegressionFollowUpTrigger(followUp.trigger)
  ) {
    return null;
  }

  const originalAiRunId: string =
    typeof followUp.originalAiRunId === "string"
      ? followUp.originalAiRunId.trim()
      : "";
  const originalPullRequestUrl: string =
    typeof followUp.originalPullRequestUrl === "string"
      ? followUp.originalPullRequestUrl.trim().slice(0, 2000)
      : "";
  const originalMergeCommitSha: string =
    typeof followUp.originalMergeCommitSha === "string"
      ? followUp.originalMergeCommitSha.trim().slice(0, 100)
      : "";
  const regressionSummary: string =
    typeof followUp.regressionSummary === "string"
      ? followUp.regressionSummary.slice(0, MAX_REGRESSION_FOLLOWUP_TEXT)
      : "";
  const previousDiffSummary: string =
    typeof followUp.previousDiffSummary === "string"
      ? followUp.previousDiffSummary.slice(0, MAX_REGRESSION_FOLLOWUP_TEXT)
      : "";
  const postDeployTelemetrySummary: string =
    typeof followUp.postDeployTelemetrySummary === "string"
      ? followUp.postDeployTelemetrySummary.slice(
          0,
          MAX_REGRESSION_FOLLOWUP_TEXT,
        )
      : "";
  const deployedVersion: string =
    typeof followUp.deployedVersion === "string"
      ? followUp.deployedVersion.trim().slice(0, 100)
      : "";
  const deployedCommitSha: string =
    typeof followUp.deployedCommitSha === "string"
      ? followUp.deployedCommitSha.trim().slice(0, 100)
      : "";
  const productionCheck: FixProductionCheck | undefined =
    FixProductionCheckHelper.fromDatabaseValue(followUp.productionCheck);

  return {
    originalPullRequestId,
    ...(originalAiRunId ? { originalAiRunId } : {}),
    ...(typeof followUp.originalPullRequestNumber === "number" &&
    Number.isSafeInteger(followUp.originalPullRequestNumber) &&
    followUp.originalPullRequestNumber > 0
      ? { originalPullRequestNumber: followUp.originalPullRequestNumber }
      : {}),
    ...(originalPullRequestUrl ? { originalPullRequestUrl } : {}),
    ...(originalMergeCommitSha ? { originalMergeCommitSha } : {}),
    roundNumber: followUp.roundNumber,
    trigger: followUp.trigger,
    ...(productionCheck ? { productionCheck } : {}),
    regressionSummary,
    ...(previousDiffSummary ? { previousDiffSummary } : {}),
    ...(postDeployTelemetrySummary ? { postDeployTelemetrySummary } : {}),
    ...(deployedVersion ? { deployedVersion } : {}),
    ...(deployedCommitSha ? { deployedCommitSha } : {}),
  };
}

export function getGitRevertTaskContext(
  taskContext: CodeFixTaskContext | null | undefined,
): GitRevertTaskContext | null {
  const revert: GitRevertTaskContext | undefined = taskContext?.gitRevert;

  if (!revert || typeof revert !== "object" || Array.isArray(revert)) {
    return null;
  }

  const originalPullRequestId: string =
    typeof revert.originalPullRequestId === "string"
      ? revert.originalPullRequestId.trim()
      : "";
  const originalMergeCommitSha: string =
    typeof revert.originalMergeCommitSha === "string"
      ? revert.originalMergeCommitSha.trim()
      : "";
  const revertBranchName: string =
    typeof revert.revertBranchName === "string"
      ? revert.revertBranchName.trim()
      : "";
  const baseBranchName: string =
    typeof revert.baseBranchName === "string"
      ? revert.baseBranchName.trim()
      : "";

  if (
    !originalPullRequestId ||
    !originalMergeCommitSha ||
    !revertBranchName ||
    !baseBranchName
  ) {
    return null;
  }

  return {
    originalPullRequestId,
    ...(typeof revert.originalPullRequestNumber === "number" &&
    Number.isSafeInteger(revert.originalPullRequestNumber) &&
    revert.originalPullRequestNumber > 0
      ? { originalPullRequestNumber: revert.originalPullRequestNumber }
      : {}),
    originalMergeCommitSha,
    revertBranchName,
    baseBranchName,
  };
}

/*
 * Frontend RUM UX regression fix context (CodeFixTaskType.FixRumUx, #13208).
 * Captured deterministically at trigger time and served to FixRumUxTaskHandler
 * (with browser JS errors source-mapped server-side via
 * ExceptionStackFrameEnricher).
 */
export interface RumUxFrustrationSignals {
  rageClicks: number;
  deadClicks: number;
  errorClicks: number;
  refreshRage: number;
  customFrustrationSignals: number;
}

export interface RumUxLinkedBrowserError {
  exceptionId?: string | undefined;
  exceptionType?: string | undefined;
  message: string;
  occurrenceCount?: number | undefined;
  release?: string | undefined;
  // Sanitized raw stack trace (fallback when no uploaded source map matched).
  stackTrace?: string | undefined;
  // Source-map-resolved frames from ExceptionStackFrameEnricher.
  resolvedFrames?: Array<ResolvedStackFrame> | undefined;
  // Formatted source code snippets around resolved original frames.
  sourceCodeContext?: string | undefined;
}

export interface RumUxLinkedNetworkError {
  // Scrubbed operation / span name (never query strings or user secrets).
  operationName: string;
  httpMethod?: string | undefined;
  urlPath?: string | undefined;
  statusCode?: string | undefined;
  p95Ms?: number | undefined;
  errorRatePercent?: number | undefined;
  sampleCount?: number | undefined;
}

export interface RumUxFrustrationEvidenceContext {
  dominantSignal: string;
  recentSessionCount: number;
  recentFrustratedSessionCount: number;
  recentFrustrationEventCount: number;
  recentFrustrationRatePerSession: number;
  baselineSessionCount?: number | undefined;
  baselineFrustrationRatePerSession?: number | undefined;
  spikeMultiplier?: number | undefined;
  signals?: RumUxFrustrationSignals | undefined;
  sampleSessionIds?: Array<string> | undefined;
}

export interface RumUxWebVitalsEvidenceContext {
  vitalKey: "lcp" | "inp" | "cls";
  vitalLabel?: string | undefined;
  metricName?: string | undefined;
  unit: "ms" | "score";
  recentP75: number;
  baselineP75: number;
  recentSampleCount: number;
  baselineSampleCount?: number | undefined;
  recentRating?: string | undefined;
  baselineRating?: string | undefined;
  relativeChangePercent?: number | undefined;
  reasons?: Array<string> | undefined;
}

export interface RumUxFunnelEvidenceContext {
  savedViewId?: string | undefined;
  funnelName: string;
  funnelSource: "saved-funnel" | "inferred-transition";
  stepIndex: number;
  fromStepKind: string;
  fromStepName: string;
  toStepKind: string;
  toStepName: string;
  recentEnteredCount: number;
  recentConvertedCount: number;
  recentConversionRatePercent: number;
  baselineEnteredCount?: number | undefined;
  baselineConvertedCount?: number | undefined;
  baselineConversionRatePercent: number;
  percentagePointDrop?: number | undefined;
  relativeDropPercent?: number | undefined;
  correlationReasons?: Array<string> | undefined;
}

export interface RumUxFixTaskContext {
  kind: RumUxFixKind;
  rumApplicationId: string;
  rumApplicationName?: string | undefined;
  insightId?: string | undefined;
  title: string;
  // Scrubbed route path (e.g. "/checkout", "/products/:id").
  route?: string | undefined;
  // Failing CSS selector, DOM element target, or custom frustration signal.
  failingSelector?: string | undefined;
  componentHint?: string | undefined;
  appVersion?: string | undefined;
  previousAppVersion?: string | undefined;
  suspectCommitSha?: string | undefined;
  // Repository-relative candidate files (from source maps or route hints).
  startFiles?: Array<string> | undefined;
  // Monorepo frontend directory, when known.
  folder?: string | undefined;
  frustration?: RumUxFrustrationEvidenceContext | undefined;
  webVitals?: RumUxWebVitalsEvidenceContext | undefined;
  funnel?: RumUxFunnelEvidenceContext | undefined;
  browserErrors?: Array<RumUxLinkedBrowserError> | undefined;
  networkErrors?: Array<RumUxLinkedNetworkError> | undefined;
  summary?: string | undefined;
  insightUrl?: string | undefined;
}

export const MAX_RUM_UX_BROWSER_ERRORS: number = 5;
export const MAX_RUM_UX_NETWORK_ERRORS: number = 10;
export const MAX_RUM_UX_START_FILES: number = 20;
const MAX_RUM_UX_RESOLVED_FRAMES: number = 25;
const MAX_RUM_UX_TEXT_LENGTH: number = 16_000;
const MAX_RUM_UX_SHORT_TEXT_LENGTH: number = 300;
const MAX_RUM_UX_PATH_LENGTH: number = 500;
const MAX_RUM_UX_STACK_TRACE_LENGTH: number = 8_000;

function isRumUxFixKind(value: unknown): value is RumUxFixKind {
  return (
    value === RumUxFixKind.Frustration ||
    value === RumUxFixKind.WebVitals ||
    value === RumUxFixKind.Funnel
  );
}

function readOptionalFinite(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value)
    ? value
    : undefined;
}

function readNonNegativeNumber(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? value
    : 0;
}

function readNonNegativeInt(value: unknown): number {
  return Math.floor(readNonNegativeNumber(value));
}

function readRumUxStrings(
  value: unknown,
  maxItems: number,
  maxLength: number,
): Array<string> {
  if (!Array.isArray(value)) {
    return [];
  }

  const result: Array<string> = [];

  for (const item of value) {
    if (typeof item !== "string") {
      continue;
    }

    const trimmed: string = item.trim().slice(0, maxLength);

    if (trimmed && !result.includes(trimmed)) {
      result.push(trimmed);
      if (result.length >= maxItems) {
        break;
      }
    }
  }

  return result;
}

function readRumUxResolvedFrames(
  value: unknown,
): Array<ResolvedStackFrame> | undefined {
  if (!Array.isArray(value) || value.length === 0) {
    return undefined;
  }

  const frames: Array<ResolvedStackFrame> = [];

  for (const item of value.slice(0, MAX_RUM_UX_RESOLVED_FRAMES)) {
    if (!item || typeof item !== "object" || Array.isArray(item)) {
      continue;
    }

    const raw: Record<string, unknown> = item as Record<string, unknown>;
    const fileName: string = readFixText(
      raw["fileName"],
      MAX_RUM_UX_PATH_LENGTH,
    ).trim();
    const lineNumber: number | undefined = readOptionalFinite(
      raw["lineNumber"],
    );

    if (!fileName || lineNumber === undefined) {
      continue;
    }

    let snippet: SourceCodeSnippet | undefined;
    const rawSnippet: unknown = raw["sourceCodeSnippet"];

    if (
      rawSnippet &&
      typeof rawSnippet === "object" &&
      !Array.isArray(rawSnippet)
    ) {
      const s: Record<string, unknown> = rawSnippet as Record<string, unknown>;
      const startLine: number | undefined = readOptionalFinite(s["startLine"]);
      const highlightLine: number | undefined = readOptionalFinite(
        s["highlightLine"],
      );

      if (
        startLine !== undefined &&
        highlightLine !== undefined &&
        Array.isArray(s["lines"]) &&
        s["lines"].every((line: unknown): boolean => {
          return typeof line === "string";
        })
      ) {
        snippet = {
          startLine,
          highlightLine,
          lines: (s["lines"] as Array<string>)
            .slice(0, 15)
            .map((line: string): string => {
              return line.slice(0, 300);
            }),
        };
      }
    }

    const columnNumber: number | undefined = readOptionalFinite(
      raw["columnNumber"],
    );
    const originalFileName: string = readFixText(
      raw["originalFileName"],
      MAX_RUM_UX_PATH_LENGTH,
    ).trim();
    const originalLineNumber: number | undefined = readOptionalFinite(
      raw["originalLineNumber"],
    );
    const originalColumnNumber: number | undefined = readOptionalFinite(
      raw["originalColumnNumber"],
    );
    const originalFunctionName: string = readFixText(
      raw["originalFunctionName"],
      MAX_RUM_UX_SHORT_TEXT_LENGTH,
    ).trim();

    frames.push({
      functionName: readFixText(
        raw["functionName"],
        MAX_RUM_UX_SHORT_TEXT_LENGTH,
      ).trim(),
      fileName,
      lineNumber,
      ...(columnNumber !== undefined ? { columnNumber } : {}),
      inApp: raw["inApp"] === true,
      resolved: raw["resolved"] === true,
      ...(originalFileName ? { originalFileName } : {}),
      ...(originalLineNumber !== undefined ? { originalLineNumber } : {}),
      ...(originalColumnNumber !== undefined ? { originalColumnNumber } : {}),
      ...(originalFunctionName ? { originalFunctionName } : {}),
      ...(snippet ? { sourceCodeSnippet: snippet } : {}),
    });
  }

  return frames.length > 0 ? frames : undefined;
}

function readRumUxFrustrationContext(
  value: unknown,
): RumUxFrustrationEvidenceContext | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }

  const raw: Record<string, unknown> = value as Record<string, unknown>;
  const dominantSignal: string =
    readFixText(raw["dominantSignal"], 80).trim() || "total";

  let signals: RumUxFrustrationSignals | undefined;
  const rawSignals: unknown = raw["signals"];

  if (
    rawSignals &&
    typeof rawSignals === "object" &&
    !Array.isArray(rawSignals)
  ) {
    const s: Record<string, unknown> = rawSignals as Record<string, unknown>;
    signals = {
      rageClicks: readNonNegativeInt(s["rageClicks"]),
      deadClicks: readNonNegativeInt(s["deadClicks"]),
      errorClicks: readNonNegativeInt(s["errorClicks"]),
      refreshRage: readNonNegativeInt(s["refreshRage"]),
      customFrustrationSignals: readNonNegativeInt(
        s["customFrustrationSignals"],
      ),
    };
  }

  const sampleSessionIds: Array<string> = readRumUxStrings(
    raw["sampleSessionIds"],
    10,
    120,
  );
  const baselineSessionCount: number | undefined = readOptionalFinite(
    raw["baselineSessionCount"],
  );
  const baselineFrustrationRatePerSession: number | undefined =
    readOptionalFinite(raw["baselineFrustrationRatePerSession"]);
  const spikeMultiplier: number | undefined = readOptionalFinite(
    raw["spikeMultiplier"],
  );

  return {
    dominantSignal,
    recentSessionCount: readNonNegativeInt(raw["recentSessionCount"]),
    recentFrustratedSessionCount: readNonNegativeInt(
      raw["recentFrustratedSessionCount"],
    ),
    recentFrustrationEventCount: readNonNegativeInt(
      raw["recentFrustrationEventCount"],
    ),
    recentFrustrationRatePerSession: readNonNegativeNumber(
      raw["recentFrustrationRatePerSession"],
    ),
    ...(baselineSessionCount !== undefined
      ? { baselineSessionCount: Math.max(0, Math.floor(baselineSessionCount)) }
      : {}),
    ...(baselineFrustrationRatePerSession !== undefined
      ? {
          baselineFrustrationRatePerSession: Math.max(
            0,
            baselineFrustrationRatePerSession,
          ),
        }
      : {}),
    ...(spikeMultiplier !== undefined
      ? { spikeMultiplier: Math.max(0, spikeMultiplier) }
      : {}),
    ...(signals ? { signals } : {}),
    ...(sampleSessionIds.length > 0 ? { sampleSessionIds } : {}),
  };
}

function readRumUxWebVitalsContext(
  value: unknown,
): RumUxWebVitalsEvidenceContext | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }

  const raw: Record<string, unknown> = value as Record<string, unknown>;
  const vitalKey: unknown = raw["vitalKey"];

  if (vitalKey !== "lcp" && vitalKey !== "inp" && vitalKey !== "cls") {
    return undefined;
  }

  const recentP75: number | undefined = readOptionalFinite(raw["recentP75"]);
  const baselineP75: number | undefined = readOptionalFinite(
    raw["baselineP75"],
  );

  if (recentP75 === undefined || baselineP75 === undefined) {
    return undefined;
  }

  const unit: "ms" | "score" =
    raw["unit"] === "score" || vitalKey === "cls" ? "score" : "ms";
  const vitalLabel: string = readFixText(raw["vitalLabel"], 80).trim();
  const metricName: string = readFixText(raw["metricName"], 120).trim();
  const baselineSampleCount: number | undefined = readOptionalFinite(
    raw["baselineSampleCount"],
  );
  const recentRating: string = readFixText(raw["recentRating"], 40).trim();
  const baselineRating: string = readFixText(raw["baselineRating"], 40).trim();
  const relativeChangePercent: number | undefined = readOptionalFinite(
    raw["relativeChangePercent"],
  );
  const reasons: Array<string> = readRumUxStrings(raw["reasons"], 10, 240);

  return {
    vitalKey,
    ...(vitalLabel ? { vitalLabel } : {}),
    ...(metricName ? { metricName } : {}),
    unit,
    recentP75: Math.max(0, recentP75),
    baselineP75: Math.max(0, baselineP75),
    recentSampleCount: readNonNegativeInt(raw["recentSampleCount"]),
    ...(baselineSampleCount !== undefined
      ? { baselineSampleCount: Math.max(0, Math.floor(baselineSampleCount)) }
      : {}),
    ...(recentRating ? { recentRating } : {}),
    ...(baselineRating ? { baselineRating } : {}),
    ...(relativeChangePercent !== undefined ? { relativeChangePercent } : {}),
    ...(reasons.length > 0 ? { reasons } : {}),
  };
}

function readRumUxFunnelContext(
  value: unknown,
): RumUxFunnelEvidenceContext | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }

  const raw: Record<string, unknown> = value as Record<string, unknown>;
  const funnelName: string = readFixText(
    raw["funnelName"],
    MAX_RUM_UX_SHORT_TEXT_LENGTH,
  ).trim();
  const fromStepName: string = readFixText(
    raw["fromStepName"],
    MAX_RUM_UX_SHORT_TEXT_LENGTH,
  ).trim();
  const toStepName: string = readFixText(
    raw["toStepName"],
    MAX_RUM_UX_SHORT_TEXT_LENGTH,
  ).trim();

  if (!funnelName || !fromStepName || !toStepName) {
    return undefined;
  }

  const recentConversionRatePercent: number | undefined = readOptionalFinite(
    raw["recentConversionRatePercent"],
  );
  const baselineConversionRatePercent: number | undefined = readOptionalFinite(
    raw["baselineConversionRatePercent"],
  );

  if (
    recentConversionRatePercent === undefined ||
    baselineConversionRatePercent === undefined
  ) {
    return undefined;
  }

  const funnelSource: "saved-funnel" | "inferred-transition" =
    raw["funnelSource"] === "saved-funnel"
      ? "saved-funnel"
      : "inferred-transition";
  const stepIndexRaw: number | undefined = readOptionalFinite(raw["stepIndex"]);
  const stepIndex: number =
    stepIndexRaw !== undefined && stepIndexRaw >= 1
      ? Math.floor(stepIndexRaw)
      : 1;
  const savedViewId: string = readFixText(raw["savedViewId"], 100).trim();
  const baselineEnteredCount: number | undefined = readOptionalFinite(
    raw["baselineEnteredCount"],
  );
  const baselineConvertedCount: number | undefined = readOptionalFinite(
    raw["baselineConvertedCount"],
  );
  const percentagePointDrop: number | undefined = readOptionalFinite(
    raw["percentagePointDrop"],
  );
  const relativeDropPercent: number | undefined = readOptionalFinite(
    raw["relativeDropPercent"],
  );
  const correlationReasons: Array<string> = readRumUxStrings(
    raw["correlationReasons"],
    10,
    240,
  );

  return {
    ...(savedViewId ? { savedViewId } : {}),
    funnelName,
    funnelSource,
    stepIndex,
    fromStepKind: readFixText(raw["fromStepKind"], 40).trim() || "page",
    fromStepName,
    toStepKind: readFixText(raw["toStepKind"], 40).trim() || "page",
    toStepName,
    recentEnteredCount: readNonNegativeInt(raw["recentEnteredCount"]),
    recentConvertedCount: readNonNegativeInt(raw["recentConvertedCount"]),
    recentConversionRatePercent: Math.max(
      0,
      Math.min(100, recentConversionRatePercent),
    ),
    ...(baselineEnteredCount !== undefined
      ? { baselineEnteredCount: Math.max(0, Math.floor(baselineEnteredCount)) }
      : {}),
    ...(baselineConvertedCount !== undefined
      ? {
          baselineConvertedCount: Math.max(
            0,
            Math.floor(baselineConvertedCount),
          ),
        }
      : {}),
    baselineConversionRatePercent: Math.max(
      0,
      Math.min(100, baselineConversionRatePercent),
    ),
    ...(percentagePointDrop !== undefined ? { percentagePointDrop } : {}),
    ...(relativeDropPercent !== undefined ? { relativeDropPercent } : {}),
    ...(correlationReasons.length > 0 ? { correlationReasons } : {}),
  };
}

function readRumUxBrowserErrors(
  value: unknown,
): Array<RumUxLinkedBrowserError> | undefined {
  if (!Array.isArray(value) || value.length === 0) {
    return undefined;
  }

  const errors: Array<RumUxLinkedBrowserError> = [];

  for (const item of value.slice(0, MAX_RUM_UX_BROWSER_ERRORS)) {
    if (!item || typeof item !== "object" || Array.isArray(item)) {
      continue;
    }

    const raw: Record<string, unknown> = item as Record<string, unknown>;
    const message: string = readFixText(raw["message"], 1_000).trim();

    if (!message) {
      continue;
    }

    const exceptionId: string = readFixText(raw["exceptionId"], 100).trim();
    const exceptionType: string = readFixText(raw["exceptionType"], 120).trim();
    const occurrenceCount: number | undefined = readOptionalFinite(
      raw["occurrenceCount"],
    );
    const release: string = readFixText(raw["release"], 120).trim();
    const stackTrace: string = readFixText(
      raw["stackTrace"],
      MAX_RUM_UX_STACK_TRACE_LENGTH,
    ).trim();
    const resolvedFrames: Array<ResolvedStackFrame> | undefined =
      readRumUxResolvedFrames(raw["resolvedFrames"]);
    const sourceCodeContext: string = readFixText(
      raw["sourceCodeContext"],
      MAX_RUM_UX_STACK_TRACE_LENGTH,
    ).trim();

    errors.push({
      ...(exceptionId ? { exceptionId } : {}),
      ...(exceptionType ? { exceptionType } : {}),
      message,
      ...(occurrenceCount !== undefined
        ? { occurrenceCount: Math.max(0, Math.floor(occurrenceCount)) }
        : {}),
      ...(release ? { release } : {}),
      ...(stackTrace ? { stackTrace } : {}),
      ...(resolvedFrames ? { resolvedFrames } : {}),
      ...(sourceCodeContext ? { sourceCodeContext } : {}),
    });
  }

  return errors.length > 0 ? errors : undefined;
}

function readRumUxNetworkErrors(
  value: unknown,
): Array<RumUxLinkedNetworkError> | undefined {
  if (!Array.isArray(value) || value.length === 0) {
    return undefined;
  }

  const errors: Array<RumUxLinkedNetworkError> = [];

  for (const item of value.slice(0, MAX_RUM_UX_NETWORK_ERRORS)) {
    if (!item || typeof item !== "object" || Array.isArray(item)) {
      continue;
    }

    const raw: Record<string, unknown> = item as Record<string, unknown>;
    const operationName: string = readFixText(
      raw["operationName"],
      MAX_RUM_UX_SHORT_TEXT_LENGTH,
    ).trim();

    if (!operationName) {
      continue;
    }

    const httpMethod: string = readFixText(raw["httpMethod"], 20).trim();
    const urlPath: string = readFixText(
      raw["urlPath"],
      MAX_RUM_UX_PATH_LENGTH,
    ).trim();
    const statusCode: string = readFixText(raw["statusCode"], 40).trim();
    const p95Ms: number | undefined = readOptionalFinite(raw["p95Ms"]);
    const errorRatePercent: number | undefined = readOptionalFinite(
      raw["errorRatePercent"],
    );
    const sampleCount: number | undefined = readOptionalFinite(
      raw["sampleCount"],
    );

    errors.push({
      operationName,
      ...(httpMethod ? { httpMethod } : {}),
      ...(urlPath ? { urlPath } : {}),
      ...(statusCode ? { statusCode } : {}),
      ...(p95Ms !== undefined ? { p95Ms: Math.max(0, p95Ms) } : {}),
      ...(errorRatePercent !== undefined
        ? { errorRatePercent: Math.max(0, Math.min(100, errorRatePercent)) }
        : {}),
      ...(sampleCount !== undefined
        ? { sampleCount: Math.max(0, Math.floor(sampleCount)) }
        : {}),
    });
  }

  return errors.length > 0 ? errors : undefined;
}

/*
 * Defensive reader for AIRun.taskContext.rumUxFix. Returns null for missing,
 * partial, or malformed payloads so claim guards and task-details endpoints
 * fail closed.
 */
export function getRumUxFixTaskContext(
  value: unknown,
): RumUxFixTaskContext | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const raw: Record<string, unknown> = value as Record<string, unknown>;
  const kind: unknown = raw["kind"];
  const rumApplicationId: string = readFixText(
    raw["rumApplicationId"],
    100,
  ).trim();

  if (!isRumUxFixKind(kind) || !rumApplicationId) {
    return null;
  }

  const frustration: RumUxFrustrationEvidenceContext | undefined =
    readRumUxFrustrationContext(raw["frustration"]);
  const webVitals: RumUxWebVitalsEvidenceContext | undefined =
    readRumUxWebVitalsContext(raw["webVitals"]);
  const funnel: RumUxFunnelEvidenceContext | undefined = readRumUxFunnelContext(
    raw["funnel"],
  );
  const browserErrors: Array<RumUxLinkedBrowserError> | undefined =
    readRumUxBrowserErrors(raw["browserErrors"]);
  const networkErrors: Array<RumUxLinkedNetworkError> | undefined =
    readRumUxNetworkErrors(raw["networkErrors"]);

  const route: string = readFixText(
    raw["route"],
    MAX_RUM_UX_PATH_LENGTH,
  ).trim();
  const failingSelector: string = readFixText(
    raw["failingSelector"],
    MAX_RUM_UX_SHORT_TEXT_LENGTH,
  ).trim();
  const componentHint: string = readFixText(
    raw["componentHint"],
    MAX_RUM_UX_SHORT_TEXT_LENGTH,
  ).trim();
  const summary: string = readFixText(
    raw["summary"],
    MAX_RUM_UX_TEXT_LENGTH,
  ).trim();

  // Require at least one concrete UX evidence signal to work from.
  if (
    !frustration &&
    !webVitals &&
    !funnel &&
    !route &&
    !failingSelector &&
    !browserErrors &&
    !networkErrors &&
    !summary
  ) {
    return null;
  }

  const rumApplicationName: string = readFixText(
    raw["rumApplicationName"],
    MAX_RUM_UX_SHORT_TEXT_LENGTH,
  ).trim();
  const insightId: string = readFixText(raw["insightId"], 100).trim();
  const appVersion: string = readFixText(raw["appVersion"], 100).trim();
  const previousAppVersion: string = readFixText(
    raw["previousAppVersion"],
    100,
  ).trim();
  const suspectCommitSha: string = readFixText(
    raw["suspectCommitSha"],
    100,
  ).trim();
  const startFiles: Array<string> = readRumUxStrings(
    raw["startFiles"],
    MAX_RUM_UX_START_FILES,
    MAX_RUM_UX_PATH_LENGTH,
  );
  const folder: string = readFixText(
    raw["folder"],
    MAX_RUM_UX_PATH_LENGTH,
  ).trim();
  const insightUrl: string = readFixText(raw["insightUrl"], 2_000).trim();

  const defaultTitle: string = route
    ? `Fix UX regression on ${route}`
    : "Fix frontend UX regression";

  return {
    kind,
    rumApplicationId,
    ...(rumApplicationName ? { rumApplicationName } : {}),
    ...(insightId ? { insightId } : {}),
    title:
      readFixText(raw["title"], MAX_RUM_UX_SHORT_TEXT_LENGTH).trim() ||
      defaultTitle,
    ...(route ? { route } : {}),
    ...(failingSelector ? { failingSelector } : {}),
    ...(componentHint ? { componentHint } : {}),
    ...(appVersion ? { appVersion } : {}),
    ...(previousAppVersion ? { previousAppVersion } : {}),
    ...(suspectCommitSha ? { suspectCommitSha } : {}),
    ...(startFiles.length > 0 ? { startFiles } : {}),
    ...(folder ? { folder } : {}),
    ...(frustration ? { frustration } : {}),
    ...(webVitals ? { webVitals } : {}),
    ...(funnel ? { funnel } : {}),
    ...(browserErrors ? { browserErrors } : {}),
    ...(networkErrors ? { networkErrors } : {}),
    ...(summary ? { summary } : {}),
    ...(insightUrl.startsWith("https://") || insightUrl.startsWith("http://")
      ? { insightUrl }
      : {}),
  };
}

// Collect unique candidate frontend file paths from startFiles and source-mapped in-app frames.
export function getRumUxFixStartFiles(
  fix: RumUxFixTaskContext | null | undefined,
): Array<string> {
  if (!fix) {
    return [];
  }

  const files: Array<string> = [];
  const seen: Set<string> = new Set<string>();

  const addFile: (candidate: string | undefined) => void = (
    candidate: string | undefined,
  ): void => {
    const trimmed: string = (candidate || "").trim();
    if (
      !trimmed ||
      seen.has(trimmed) ||
      files.length >= MAX_RUM_UX_START_FILES
    ) {
      return;
    }
    seen.add(trimmed);
    files.push(trimmed);
  };

  for (const file of fix.startFiles || []) {
    addFile(file);
  }

  for (const error of fix.browserErrors || []) {
    for (const frame of error.resolvedFrames || []) {
      if (frame.resolved && frame.inApp && frame.originalFileName) {
        addFile(frame.originalFileName);
      }
    }
  }

  return files;
}

/*
 * Build a synthetic stack trace from source-mapped in-app frames and startFiles
 * so StackTraceRepoResolver can match the frontend repository by file paths
 * before falling back to app-name or only-repository matching.
 */
export function getRumUxFixStackTrace(
  fix: RumUxFixTaskContext | null | undefined,
): string | null {
  if (!fix) {
    return null;
  }

  const lines: Array<string> = [];
  const seen: Set<string> = new Set<string>();

  for (const error of fix.browserErrors || []) {
    for (const frame of error.resolvedFrames || []) {
      if (!frame.resolved || !frame.inApp || !frame.originalFileName) {
        continue;
      }

      const fn: string = frame.originalFunctionName || frame.functionName || "";
      const line: number = frame.originalLineNumber ?? frame.lineNumber ?? 1;
      const key: string = `${frame.originalFileName}:${line}`;

      if (seen.has(key)) {
        continue;
      }
      seen.add(key);
      lines.push(
        `    at ${fn ? `${fn} ` : ""}(${frame.originalFileName}:${line})`,
      );
    }
  }

  for (const file of fix.startFiles || []) {
    const trimmed: string = file.trim();
    if (!trimmed) {
      continue;
    }
    const key: string = `${trimmed}:1`;
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);
    lines.push(`    at (${trimmed}:1)`);
  }

  return lines.length > 0 ? lines.join("\n") : null;
}

// Which production LLM failure mode a FixLlmQuality cluster represents (#13210).
export enum LlmQualityFailureMode {
  BadAnswerSpike = "BadAnswerSpike",
  ToolLoop = "ToolLoop",
  CostRegression = "CostRegression",
}

// Recommended remediation levers for an LLM quality / tool-loop / cost PR (#13210).
export enum LlmQualityFixCategory {
  PromptRefinement = "PromptRefinement",
  MaxTokensAdjustment = "MaxTokensAdjustment",
  ToolSchemaFix = "ToolSchemaFix",
  LoopCircuitBreaker = "LoopCircuitBreaker",
  ModelRouting = "ModelRouting",
  OutputValidation = "OutputValidation",
}

export interface LlmQualityFinishReasonSummary {
  reason: string;
  count: number;
}

export interface LlmQualityIssueBreakdown {
  failed: number;
  refused: number;
  cutOff: number;
  empty: number;
  flagged: number;
}

/*
 * One privacy-redacted failure signature cluster produced from #13209 LLM
 * insights. Carries ONLY aggregate statistics, sanitized labels, allowlisted
 * finish reasons, irreversible tool signature hashes, and redacted categorical
 * notes — NEVER raw end-user prompts, completions, raw tool arguments, or PII.
 */
export interface LlmQualityFailureCluster {
  clusterId: string;
  failureMode: LlmQualityFailureMode;
  insightId?: string | undefined;
  insightIds?: Array<string> | undefined;
  insightType: string;
  model?: string | undefined;
  operationName?: string | undefined;
  agentName?: string | undefined;
  provider?: string | undefined;
  callCount: number;
  // Bad-answer spike aggregates.
  badAnswerCount?: number | undefined;
  badAnswerRatePercent?: number | undefined;
  baselineBadAnswerRatePercent?: number | undefined;
  rateMultiplier?: number | undefined;
  topIssue?: string | undefined;
  issueBreakdown?: LlmQualityIssueBreakdown | undefined;
  finishReasons?: Array<LlmQualityFinishReasonSummary> | undefined;
  // Short, secret/PII-redacted categorical eval explanations and tool error codes.
  evalNotes?: Array<string> | undefined;
  toolErrorCategories?: Array<string> | undefined;
  // Agent tool-loop aggregates (signature hash is irreversible hex only).
  toolLoopMode?: "repeated_tool_call" | "turns_spike" | "both" | undefined;
  loopedToolName?: string | undefined;
  loopedSignatureHash?: string | undefined;
  maxConsecutiveRepeats?: number | undefined;
  maxRepeatedCallsInConversation?: number | undefined;
  affectedConversationCount?: number | undefined;
  recentConversationCount?: number | undefined;
  recentAvgTurnsPerConversation?: number | undefined;
  baselineAvgTurnsPerConversation?: number | undefined;
  // Cost / token regression aggregates.
  regressionDriver?:
    | "cost_per_call"
    | "tokens_per_call"
    | "cost_per_conversation"
    | "tokens_per_conversation"
    | undefined;
  recentAvgCostPerCallUsd?: number | undefined;
  baselineAvgCostPerCallUsd?: number | undefined;
  recentAvgTokensPerCall?: number | undefined;
  baselineAvgTokensPerCall?: number | undefined;
  recentAvgInputTokensPerCall?: number | undefined;
  recentAvgOutputTokensPerCall?: number | undefined;
  recentAvgCostPerConversationUsd?: number | undefined;
  baselineAvgCostPerConversationUsd?: number | undefined;
  recentAvgTokensPerConversation?: number | undefined;
  baselineAvgTokensPerConversation?: number | undefined;
  estimatedDailyCostIncreaseUsd?: number | undefined;
  recommendedFixCategories: Array<LlmQualityFixCategory>;
  // Hex OpenTelemetry trace ID only (never user data).
  sampleTraceId?: string | undefined;
}

/*
 * Self-improving AI app task context (CodeFixTaskType.FixLlmQuality, #13210):
 * carries clustered, privacy-redacted LLM failure signatures for both the
 * Runner golden-eval + fix PR handler and LlmQualityFixWatch post-deploy
 * verification.
 */
export interface LlmQualityFixTaskContext {
  title: string;
  request: string;
  primaryFailureMode: LlmQualityFailureMode;
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  model?: string | undefined;
  operationName?: string | undefined;
  agentName?: string | undefined;
  provider?: string | undefined;
  primaryInsightId?: string | undefined;
  insightIds?: Array<string> | undefined;
  clusters: Array<LlmQualityFailureCluster>;
  recommendedFixCategories: Array<LlmQualityFixCategory>;
  targetPaths?: Array<string> | undefined;
  evalFrameworkHint?: string | undefined;
  insightUrl?: string | undefined;
  // Mandatory fail-closed marker confirming raw prompts/completions/PII were stripped.
  privacyRedacted: true;
}

export const MAX_LLM_QUALITY_CLUSTERS: number = 8;
export const MAX_LLM_QUALITY_PATHS: number = 10;
export const MAX_LLM_QUALITY_INSIGHT_IDS: number = 16;
export const MAX_LLM_QUALITY_FINISH_REASONS: number = 6;
export const MAX_LLM_QUALITY_EVAL_NOTES: number = 5;
export const MAX_LLM_QUALITY_EVAL_NOTE_LENGTH: number = 240;
export const MAX_LLM_QUALITY_TOOL_ERRORS: number = 5;
export const MAX_LLM_QUALITY_TOOL_ERROR_LENGTH: number = 120;
const MAX_LLM_QUALITY_TEXT: number = 20_000;
const MAX_LLM_QUALITY_LABEL: number = 120;
const MAX_LLM_QUALITY_TITLE: number = 300;
const LLM_SAFE_FINISH_REASON_REGEX: RegExp = /^[a-z0-9_.-]{1,40}$/;
const LLM_SAFE_SIGNATURE_HASH_REGEX: RegExp = /^sig:[0-9a-f]{8,64}$/;
const LLM_SAFE_TRACE_ID_REGEX: RegExp = /^[0-9a-f]{16,64}$/;

function isLlmQualityFailureMode(
  value: unknown,
): value is LlmQualityFailureMode {
  return (
    value === LlmQualityFailureMode.BadAnswerSpike ||
    value === LlmQualityFailureMode.ToolLoop ||
    value === LlmQualityFailureMode.CostRegression
  );
}

function isLlmQualityFixCategory(
  value: unknown,
): value is LlmQualityFixCategory {
  return (
    value === LlmQualityFixCategory.PromptRefinement ||
    value === LlmQualityFixCategory.MaxTokensAdjustment ||
    value === LlmQualityFixCategory.ToolSchemaFix ||
    value === LlmQualityFixCategory.LoopCircuitBreaker ||
    value === LlmQualityFixCategory.ModelRouting ||
    value === LlmQualityFixCategory.OutputValidation
  );
}

function readLlmFixCategories(value: unknown): Array<LlmQualityFixCategory> {
  if (!Array.isArray(value)) {
    return [];
  }

  const result: Array<LlmQualityFixCategory> = [];

  for (const item of value) {
    if (isLlmQualityFixCategory(item) && !result.includes(item)) {
      result.push(item);
    }
  }

  return result;
}

function readLlmToolLoopMode(
  value: unknown,
): "repeated_tool_call" | "turns_spike" | "both" | undefined {
  if (
    value === "repeated_tool_call" ||
    value === "turns_spike" ||
    value === "both"
  ) {
    return value;
  }

  return undefined;
}

function readLlmRegressionDriver(
  value: unknown,
):
  | "cost_per_call"
  | "tokens_per_call"
  | "cost_per_conversation"
  | "tokens_per_conversation"
  | undefined {
  if (
    value === "cost_per_call" ||
    value === "tokens_per_call" ||
    value === "cost_per_conversation" ||
    value === "tokens_per_conversation"
  ) {
    return value;
  }

  return undefined;
}

function readBoundedPercent(value: unknown): number | undefined {
  const num: number | undefined = readNonNegativeFinite(value);

  return num !== undefined ? Math.min(100, num) : undefined;
}

function readLlmFailureCluster(
  value: unknown,
): LlmQualityFailureCluster | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const raw: Record<string, unknown> = value as Record<string, unknown>;
  const failureMode: unknown = raw["failureMode"];

  if (!isLlmQualityFailureMode(failureMode)) {
    return null;
  }

  const clusterId: string = readFixText(raw["clusterId"], 160).trim();
  const insightType: string = readFixText(raw["insightType"], 80).trim();

  if (!clusterId || !insightType) {
    return null;
  }

  const callCount: number = Math.floor(
    readNonNegativeFinite(raw["callCount"]) ?? 0,
  );
  const insightId: string = readFixText(raw["insightId"], 100).trim();
  const insightIds: Array<string> = (
    Array.isArray(raw["insightIds"])
      ? (raw["insightIds"] as Array<unknown>)
      : []
  )
    .map((id: unknown): string => {
      return readFixText(id, 100).trim();
    })
    .filter(Boolean)
    .slice(0, MAX_LLM_QUALITY_INSIGHT_IDS);

  const model: string = readFixText(raw["model"], MAX_LLM_QUALITY_LABEL).trim();
  const operationName: string = readFixText(
    raw["operationName"],
    MAX_LLM_QUALITY_LABEL,
  ).trim();
  const agentName: string = readFixText(
    raw["agentName"],
    MAX_LLM_QUALITY_LABEL,
  ).trim();
  const provider: string = readFixText(
    raw["provider"],
    MAX_LLM_QUALITY_LABEL,
  ).trim();

  const badAnswerCount: number | undefined = readNonNegativeFinite(
    raw["badAnswerCount"],
  );
  const badAnswerRatePercent: number | undefined = readBoundedPercent(
    raw["badAnswerRatePercent"],
  );
  const baselineBadAnswerRatePercent: number | undefined = readBoundedPercent(
    raw["baselineBadAnswerRatePercent"],
  );
  const rateMultiplier: number | undefined = readNonNegativeFinite(
    raw["rateMultiplier"],
  );
  const topIssue: string = readFixText(raw["topIssue"], 40).trim();

  let issueBreakdown: LlmQualityIssueBreakdown | undefined;

  if (
    raw["issueBreakdown"] &&
    typeof raw["issueBreakdown"] === "object" &&
    !Array.isArray(raw["issueBreakdown"])
  ) {
    const b: Record<string, unknown> = raw["issueBreakdown"] as Record<
      string,
      unknown
    >;
    issueBreakdown = {
      failed: Math.floor(readNonNegativeFinite(b["failed"]) ?? 0),
      refused: Math.floor(readNonNegativeFinite(b["refused"]) ?? 0),
      cutOff: Math.floor(readNonNegativeFinite(b["cutOff"]) ?? 0),
      empty: Math.floor(readNonNegativeFinite(b["empty"]) ?? 0),
      flagged: Math.floor(readNonNegativeFinite(b["flagged"]) ?? 0),
    };
  }

  const finishReasons: Array<LlmQualityFinishReasonSummary> = (
    Array.isArray(raw["finishReasons"])
      ? (raw["finishReasons"] as Array<unknown>)
      : []
  )
    .map((entry: unknown): LlmQualityFinishReasonSummary | null => {
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        return null;
      }

      const item: Record<string, unknown> = entry as Record<string, unknown>;
      const reason: string = readFixText(item["reason"], 40)
        .trim()
        .toLowerCase();
      const count: number | undefined = readPositiveFinite(item["count"]);

      if (!LLM_SAFE_FINISH_REASON_REGEX.test(reason) || count === undefined) {
        return null;
      }

      return { reason, count: Math.floor(count) };
    })
    .filter(
      (
        entry: LlmQualityFinishReasonSummary | null,
      ): entry is LlmQualityFinishReasonSummary => {
        return entry !== null;
      },
    )
    .slice(0, MAX_LLM_QUALITY_FINISH_REASONS);

  const evalNotes: Array<string> = (
    Array.isArray(raw["evalNotes"]) ? (raw["evalNotes"] as Array<unknown>) : []
  )
    .map((note: unknown): string => {
      return readFixText(note, MAX_LLM_QUALITY_EVAL_NOTE_LENGTH).trim();
    })
    .filter(Boolean)
    .slice(0, MAX_LLM_QUALITY_EVAL_NOTES);

  const toolErrorCategories: Array<string> = (
    Array.isArray(raw["toolErrorCategories"])
      ? (raw["toolErrorCategories"] as Array<unknown>)
      : []
  )
    .map((cat: unknown): string => {
      return readFixText(cat, MAX_LLM_QUALITY_TOOL_ERROR_LENGTH).trim();
    })
    .filter(Boolean)
    .slice(0, MAX_LLM_QUALITY_TOOL_ERRORS);

  const toolLoopMode:
    | "repeated_tool_call"
    | "turns_spike"
    | "both"
    | undefined = readLlmToolLoopMode(raw["toolLoopMode"]);
  const loopedToolName: string = readFixText(
    raw["loopedToolName"],
    MAX_LLM_QUALITY_LABEL,
  ).trim();
  const rawSignatureHash: string = readFixText(raw["loopedSignatureHash"], 80)
    .trim()
    .toLowerCase();
  const loopedSignatureHash: string | undefined =
    LLM_SAFE_SIGNATURE_HASH_REGEX.test(rawSignatureHash)
      ? rawSignatureHash
      : undefined;

  const maxConsecutiveRepeats: number | undefined = readNonNegativeFinite(
    raw["maxConsecutiveRepeats"],
  );
  const maxRepeatedCallsInConversation: number | undefined =
    readNonNegativeFinite(raw["maxRepeatedCallsInConversation"]);
  const affectedConversationCount: number | undefined = readNonNegativeFinite(
    raw["affectedConversationCount"],
  );
  const recentConversationCount: number | undefined = readNonNegativeFinite(
    raw["recentConversationCount"],
  );
  const recentAvgTurnsPerConversation: number | undefined =
    readNonNegativeFinite(raw["recentAvgTurnsPerConversation"]);
  const baselineAvgTurnsPerConversation: number | undefined =
    readNonNegativeFinite(raw["baselineAvgTurnsPerConversation"]);

  const regressionDriver:
    | "cost_per_call"
    | "tokens_per_call"
    | "cost_per_conversation"
    | "tokens_per_conversation"
    | undefined = readLlmRegressionDriver(raw["regressionDriver"]);
  const recentAvgCostPerCallUsd: number | undefined = readNonNegativeFinite(
    raw["recentAvgCostPerCallUsd"],
  );
  const baselineAvgCostPerCallUsd: number | undefined = readNonNegativeFinite(
    raw["baselineAvgCostPerCallUsd"],
  );
  const recentAvgTokensPerCall: number | undefined = readNonNegativeFinite(
    raw["recentAvgTokensPerCall"],
  );
  const baselineAvgTokensPerCall: number | undefined = readNonNegativeFinite(
    raw["baselineAvgTokensPerCall"],
  );
  const recentAvgInputTokensPerCall: number | undefined = readNonNegativeFinite(
    raw["recentAvgInputTokensPerCall"],
  );
  const recentAvgOutputTokensPerCall: number | undefined =
    readNonNegativeFinite(raw["recentAvgOutputTokensPerCall"]);
  const recentAvgCostPerConversationUsd: number | undefined =
    readNonNegativeFinite(raw["recentAvgCostPerConversationUsd"]);
  const baselineAvgCostPerConversationUsd: number | undefined =
    readNonNegativeFinite(raw["baselineAvgCostPerConversationUsd"]);
  const recentAvgTokensPerConversation: number | undefined =
    readNonNegativeFinite(raw["recentAvgTokensPerConversation"]);
  const baselineAvgTokensPerConversation: number | undefined =
    readNonNegativeFinite(raw["baselineAvgTokensPerConversation"]);
  const estimatedDailyCostIncreaseUsd: number | undefined =
    readNonNegativeFinite(raw["estimatedDailyCostIncreaseUsd"]);

  const rawTraceId: string = readFixText(raw["sampleTraceId"], 80)
    .trim()
    .toLowerCase();
  const sampleTraceId: string | undefined = LLM_SAFE_TRACE_ID_REGEX.test(
    rawTraceId,
  )
    ? rawTraceId
    : undefined;

  const recommendedFixCategories: Array<LlmQualityFixCategory> =
    readLlmFixCategories(raw["recommendedFixCategories"]);

  return {
    clusterId,
    failureMode,
    insightType,
    callCount,
    recommendedFixCategories:
      recommendedFixCategories.length > 0
        ? recommendedFixCategories
        : [LlmQualityFixCategory.PromptRefinement],
    ...(insightId ? { insightId } : {}),
    ...(insightIds.length > 0 ? { insightIds } : {}),
    ...(model ? { model } : {}),
    ...(operationName ? { operationName } : {}),
    ...(agentName ? { agentName } : {}),
    ...(provider ? { provider } : {}),
    ...(badAnswerCount !== undefined
      ? { badAnswerCount: Math.floor(badAnswerCount) }
      : {}),
    ...(badAnswerRatePercent !== undefined ? { badAnswerRatePercent } : {}),
    ...(baselineBadAnswerRatePercent !== undefined
      ? { baselineBadAnswerRatePercent }
      : {}),
    ...(rateMultiplier !== undefined ? { rateMultiplier } : {}),
    ...(topIssue ? { topIssue } : {}),
    ...(issueBreakdown ? { issueBreakdown } : {}),
    ...(finishReasons.length > 0 ? { finishReasons } : {}),
    ...(evalNotes.length > 0 ? { evalNotes } : {}),
    ...(toolErrorCategories.length > 0 ? { toolErrorCategories } : {}),
    ...(toolLoopMode ? { toolLoopMode } : {}),
    ...(loopedToolName ? { loopedToolName } : {}),
    ...(loopedSignatureHash ? { loopedSignatureHash } : {}),
    ...(maxConsecutiveRepeats !== undefined
      ? { maxConsecutiveRepeats: Math.floor(maxConsecutiveRepeats) }
      : {}),
    ...(maxRepeatedCallsInConversation !== undefined
      ? {
          maxRepeatedCallsInConversation: Math.floor(
            maxRepeatedCallsInConversation,
          ),
        }
      : {}),
    ...(affectedConversationCount !== undefined
      ? { affectedConversationCount: Math.floor(affectedConversationCount) }
      : {}),
    ...(recentConversationCount !== undefined
      ? { recentConversationCount: Math.floor(recentConversationCount) }
      : {}),
    ...(recentAvgTurnsPerConversation !== undefined
      ? { recentAvgTurnsPerConversation }
      : {}),
    ...(baselineAvgTurnsPerConversation !== undefined
      ? { baselineAvgTurnsPerConversation }
      : {}),
    ...(regressionDriver ? { regressionDriver } : {}),
    ...(recentAvgCostPerCallUsd !== undefined
      ? { recentAvgCostPerCallUsd }
      : {}),
    ...(baselineAvgCostPerCallUsd !== undefined
      ? { baselineAvgCostPerCallUsd }
      : {}),
    ...(recentAvgTokensPerCall !== undefined ? { recentAvgTokensPerCall } : {}),
    ...(baselineAvgTokensPerCall !== undefined
      ? { baselineAvgTokensPerCall }
      : {}),
    ...(recentAvgInputTokensPerCall !== undefined
      ? { recentAvgInputTokensPerCall }
      : {}),
    ...(recentAvgOutputTokensPerCall !== undefined
      ? { recentAvgOutputTokensPerCall }
      : {}),
    ...(recentAvgCostPerConversationUsd !== undefined
      ? { recentAvgCostPerConversationUsd }
      : {}),
    ...(baselineAvgCostPerConversationUsd !== undefined
      ? { baselineAvgCostPerConversationUsd }
      : {}),
    ...(recentAvgTokensPerConversation !== undefined
      ? { recentAvgTokensPerConversation }
      : {}),
    ...(baselineAvgTokensPerConversation !== undefined
      ? { baselineAvgTokensPerConversation }
      : {}),
    ...(estimatedDailyCostIncreaseUsd !== undefined
      ? { estimatedDailyCostIncreaseUsd }
      : {}),
    ...(sampleTraceId ? { sampleTraceId } : {}),
  };
}

/*
 * Defensive reader for AIRun.taskContext.llmQualityFix (#13210): fails closed
 * when missing, malformed, missing clusters, or lacking explicit
 * privacyRedacted === true so unredacted LLM payloads never reach a Runner.
 */
export function getLlmQualityFixTaskContext(
  value: unknown,
): LlmQualityFixTaskContext | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const raw: Record<string, unknown> = value as Record<string, unknown>;

  if (raw["privacyRedacted"] !== true) {
    return null;
  }

  const primaryFailureMode: unknown = raw["primaryFailureMode"];

  if (!isLlmQualityFailureMode(primaryFailureMode)) {
    return null;
  }

  const request: string = readFixText(raw["request"], MAX_LLM_QUALITY_TEXT);

  if (!request.trim()) {
    return null;
  }

  const clusters: Array<LlmQualityFailureCluster> = (
    Array.isArray(raw["clusters"]) ? (raw["clusters"] as Array<unknown>) : []
  )
    .map(readLlmFailureCluster)
    .filter(
      (
        cluster: LlmQualityFailureCluster | null,
      ): cluster is LlmQualityFailureCluster => {
        return cluster !== null;
      },
    )
    .slice(0, MAX_LLM_QUALITY_CLUSTERS);

  if (clusters.length === 0) {
    return null;
  }

  const serviceId: string = readFixText(raw["serviceId"], 100).trim();
  const serviceName: string = readFixText(
    raw["serviceName"],
    MAX_LLM_QUALITY_LABEL,
  ).trim();
  const model: string = readFixText(raw["model"], MAX_LLM_QUALITY_LABEL).trim();
  const operationName: string = readFixText(
    raw["operationName"],
    MAX_LLM_QUALITY_LABEL,
  ).trim();
  const agentName: string = readFixText(
    raw["agentName"],
    MAX_LLM_QUALITY_LABEL,
  ).trim();
  const provider: string = readFixText(
    raw["provider"],
    MAX_LLM_QUALITY_LABEL,
  ).trim();
  const primaryInsightId: string = readFixText(
    raw["primaryInsightId"],
    100,
  ).trim();
  const insightIds: Array<string> = (
    Array.isArray(raw["insightIds"])
      ? (raw["insightIds"] as Array<unknown>)
      : []
  )
    .map((id: unknown): string => {
      return readFixText(id, 100).trim();
    })
    .filter(Boolean)
    .slice(0, MAX_LLM_QUALITY_INSIGHT_IDS);

  const targetPaths: Array<string> = (
    Array.isArray(raw["targetPaths"])
      ? (raw["targetPaths"] as Array<unknown>)
      : []
  )
    .map((pathItem: unknown): string => {
      return readFixText(pathItem, 500).trim();
    })
    .filter(Boolean)
    .slice(0, MAX_LLM_QUALITY_PATHS);

  const evalFrameworkHint: string = readFixText(
    raw["evalFrameworkHint"],
    60,
  ).trim();
  const insightUrl: string = readFixText(raw["insightUrl"], 2000).trim();

  const topCategories: Array<LlmQualityFixCategory> = readLlmFixCategories(
    raw["recommendedFixCategories"],
  );
  const derivedCategories: Array<LlmQualityFixCategory> = [];

  for (const cat of topCategories) {
    if (!derivedCategories.includes(cat)) {
      derivedCategories.push(cat);
    }
  }

  if (derivedCategories.length === 0) {
    for (const cluster of clusters) {
      for (const cat of cluster.recommendedFixCategories) {
        if (!derivedCategories.includes(cat)) {
          derivedCategories.push(cat);
        }
      }
    }
  }

  const fallbackSubject: string =
    model || operationName || agentName || serviceName || "AI application";

  return {
    title:
      readFixText(raw["title"], MAX_LLM_QUALITY_TITLE).trim() ||
      `Fix LLM quality regression in ${fallbackSubject}`,
    request,
    primaryFailureMode,
    clusters,
    recommendedFixCategories:
      derivedCategories.length > 0
        ? derivedCategories
        : [LlmQualityFixCategory.PromptRefinement],
    privacyRedacted: true,
    ...(serviceId ? { serviceId } : {}),
    ...(serviceName ? { serviceName } : {}),
    ...(model ? { model } : {}),
    ...(operationName ? { operationName } : {}),
    ...(agentName ? { agentName } : {}),
    ...(provider ? { provider } : {}),
    ...(primaryInsightId ? { primaryInsightId } : {}),
    ...(insightIds.length > 0 ? { insightIds } : {}),
    ...(targetPaths.length > 0 ? { targetPaths } : {}),
    ...(evalFrameworkHint ? { evalFrameworkHint } : {}),
    ...(insightUrl.startsWith("https://") || insightUrl.startsWith("http://")
      ? { insightUrl }
      : {}),
  };
}

// Deepest shared directory of hinted LLM prompt/agent paths, or null for repo root.
export function getLlmQualityFixFolder(
  paths: ReadonlyArray<string> | undefined,
): string | null {
  return getInfrastructureFixFolder(paths);
}

export default CodeFixTaskContext;
