import { ONEUPTIME_BASE_URL } from "../Config";
import RunnerAPIRequest from "./RunnerAPIRequest";
import RepositoryTokenRevocation from "./RepositoryTokenRevocation";
import LlmCompletionError from "./LlmCompletionError";
import URL from "Common/Types/API/URL";
import API from "Common/Utils/API";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import AIAgentTaskStatus from "Common/Types/AI/AIAgentTaskStatus";
import { FixReproductionEvidence } from "Common/Types/AI/FixReproductionStatus";
import {
  CostOptimizationFixTaskContext,
  getCostOptimizationFixTaskContext,
  getInfrastructureFixTaskContext,
  getLlmQualityFixTaskContext,
  getRumUxFixTaskContext,
  getTelemetryLeakFixTaskContext,
  InfrastructureFixTaskContext,
  ImplicatedSpan,
  LlmQualityFixTaskContext,
  PerformanceFinding,
  RumUxFixTaskContext,
  TelemetryLeakFixTaskContext,
} from "Common/Types/AI/CodeFixTaskContext";
import { CodeTaskAgentDetails } from "Common/Types/AI/CodeTask";
import CodeAgentRunLimitsUtil, {
  CodeAgentRunLimits,
} from "Common/Types/AI/CodeAgentRunLimits";
import {
  CodeHost,
  CodeHostRunnerInfo,
  RUNNER_SUPPORTED_CODE_HOSTS_FIELD,
} from "Common/Types/CodeRepository/CodeHost";
import CodeRepositoryType from "Common/Types/CodeRepository/CodeRepositoryType";
import {
  LLMMessage,
  LLMToolCall,
  LLMToolDefinition,
} from "Common/Server/Utils/LLM/LLMService";
import {
  ResolvedStackFrame,
  SourceCodeSnippet,
} from "Common/Types/Telemetry/SourceMap";
import logger from "Common/Server/Utils/Logger";

// API Response types
interface ExceptionResponse {
  id: string;
  message: string;
  stackTrace: string;
  exceptionType: string;
  fingerprint: string;
  aiClassification?: string | null;
  // The exception's page in OneUptime (servers from the Exceptions AI on).
  url?: string | null;
  // Source-map-resolved frames & source snippets when available (#13185).
  resolvedFrames?: unknown;
  sourceCodeContext?: string | null;
}

/*
 * Why the task was started, when a finding started it (see ExceptionDetails):
 * as the wire has it, so any part may be missing.
 */
interface ExceptionStartedByResponse {
  finding?: string | null | undefined;
  findingUrl?: string | null | undefined;
  isStartedByOneUptime?: boolean | null | undefined;
}

interface ServiceResponse {
  id: string;
  name: string;
  description: string;
}

interface ExceptionDetailsResponse {
  exception: ExceptionResponse;
  service: ServiceResponse | null;
  startedBy?: ExceptionStartedByResponse | null;
  message?: string;
}

interface CodeRepositoryResponse {
  id: string;
  name: string;
  repositoryHostedAt: string;
  organizationName: string;
  repositoryName: string;
  mainBranchName: string;
  setupCommand?: string | null;
  buildCommand?: string | null;
  testCommand?: string | null;
  servicePathInRepository: string | null;
  gitHubAppInstallationId: string | null;
  // Compact episodic memory brief for this repository/service (#13191).
  memoryBrief?: string | null;
}

interface CodeRepositoriesResponse {
  repositories: Array<CodeRepositoryResponse>;
  message?: string;
}

interface SubjectTaskDetailsResponse {
  subjectType:
    | "incident"
    | "alert"
    | "trace"
    | "service"
    | "infrastructure"
    | "rum";
  subjectTitle: string;
  analysisMarkdown: string;
  serviceName: string | null;
  // A private incident or alert (SUBJECT_IS_PRIVATE_FIELD); absent: not.
  subjectIsPrivate?: boolean;
  projectId: string;
  repositories: Array<CodeRepositoryResponse>;
  resolutionError?: string;
  message?: string;
  // Trace-evidence recipes (FixPerformance) only.
  traceId?: string;
  findings?: Array<PerformanceFinding>;
  spanSummaries?: Array<ImplicatedSpan>;
  // The fix of a group of Data Security issues' cause (FixInfrastructureCode) only.
  infrastructureFix?: unknown;
  // A service's telemetry leaks fixed in its code (FixSensitiveDataInTelemetry) only.
  telemetryLeakFix?: unknown;
  // A frontend RUM UX regression fix (FixRumUx) only.
  rumUxFix?: unknown;
  // Compact episodic memory brief for this repository/service (#13191).
  memoryBrief?: string | null;
  // FinOps-to-Code right-sizing PR (FixCostOptimization) only.
  costOptimizationFix?: unknown;
  // Self-improving AI app golden-eval & prompt/tool/routing PR (FixLlmQuality) only.
  llmQualityFix?: unknown;
  // Optional server-curated repository memory brief (redacted lessons).
  memoryBrief?: string | null;
}

interface RepositoryTokenResponse {
  token: string;
  expiresAt: string;
  repositoryUrl: string;
  organizationName: string;
  repositoryName: string;
  // For a repository that is not on GitHub: where and how to use the token.
  codeHost?: CodeHostRunnerInfo;
  /*
   * True when OneUptime opens the run's pull request
   * (SERVER_OPENS_PULL_REQUEST_FIELD); left out by an older server.
   */
  serverOpensPullRequest?: boolean;
  message?: string;
}

interface OpenPullRequestResponse {
  success?: boolean;
  pullRequestId?: string | null;
  pullRequestUrl?: string;
  pullRequestNumber?: number | null;
  hostPullRequestId?: number | null;
  title?: string;
  isNew?: boolean;
  requestedReviewers?: Array<string>;
  requestedTeamReviewers?: Array<string>;
  message?: string;
}

/*
 * The hosts this Runner works in, sent with every token request: a server
 * hands a GitLab, Forgejo, Gitea or Git repository's token only to a Runner
 * that says it can use it (Types/CodeRepository/CodeHost).
 */
export const SUPPORTED_CODE_HOSTS: Array<CodeRepositoryType> = [
  CodeRepositoryType.GitHub,
  CodeRepositoryType.GitLab,
  CodeRepositoryType.Forgejo,
  CodeRepositoryType.Git,
];

interface RecordPullRequestResponse {
  success: boolean;
  pullRequestId: string;
  message?: string;
}

interface UpdateTaskStatusResponse {
  success?: boolean;
  message?: string;
}

// Exported types
export interface ExceptionDetails {
  exception: {
    id: string;
    message: string;
    stackTrace: string;
    exceptionType: string;
    fingerprint: string;
    /*
     * AI triage verdict for the exception's group (code-fault, user-error,
     * expected-denial, infrastructure, unknown) — null when the group has
     * not been triaged. Recipes use it to tune their prompt.
     */
    aiClassification?: string | null;
    // The exception's page in OneUptime, for the pull request to link.
    url?: string | null;
    /*
     * Source-map-resolved frames and snippets for JS/TS exceptions when
     * uploaded maps matched the release (#13185). Absent from older servers or
     * when no source maps matched.
     */
    resolvedFrames?: Array<ResolvedStackFrame> | undefined;
    sourceCodeContext?: string | null | undefined;
  };
  service: {
    id: string;
    name: string;
    description: string;
  } | null;
  /*
   * Why the task was started, when a finding started it - a new or rising
   * exception OneUptime found (Exceptions → AI): the finding's title, its
   * page, and whether OneUptime started it on its own. Null for a task a
   * person started on the exception's page, and from older servers.
   */
  startedBy?: ExceptionStartedBy | null;
}

export interface ExceptionStartedBy {
  finding: string;
  findingUrl: string;
  isStartedByOneUptime: boolean;
}

export interface CodeRepositoryInfo {
  id: string;
  name: string;
  repositoryHostedAt: string;
  organizationName: string;
  repositoryName: string;
  mainBranchName: string;
  /*
   * Operator-configured verification commands (run at the repository root
   * by the build/test verification loop before a fix PR opens). Null when
   * not configured — verification is skipped.
   */
  setupCommand: string | null;
  buildCommand: string | null;
  testCommand: string | null;
  servicePathInRepository: string | null;
  gitHubAppInstallationId: string | null;
  // Compact episodic memory brief for this repository/service (#13191).
  memoryBrief?: string | undefined;
}

/*
 * Context for a non-exception task, keyed by the run id. For the
 * incident/alert-subject recipes (ImproveInstrumentation, FixFromIncident)
 * analysisMarkdown is the investigation's posted analysis; for the
 * trace-evidence recipe (FixPerformance, subjectType "trace") it is the
 * server-rendered deterministic span-tree evidence, with the structured
 * findings alongside. Either way the server resolved the repository
 * (FixPerformance additionally tries span code.* attributes as a synthetic
 * stack trace before the name-match / only-repository fallbacks).
 */
export interface SubjectTaskDetails {
  subjectType:
    | "incident"
    | "alert"
    | "trace"
    | "service"
    | "infrastructure"
    | "rum";
  subjectTitle: string;
  analysisMarkdown: string;
  serviceName: string | null;
  /*
   * The subject is a private incident or alert (#9165): what this Runner
   * writes on the code host - the pull request, its commit, the code
   * agent's summary - leaves it out (SubjectPullRequestTaskHandler).
   */
  subjectIsPrivate: boolean;
  repositories: Array<CodeRepositoryInfo>;
  // Set when repositories is empty: why nothing resolved + what to do.
  resolutionError: string | null;
  // Trace-evidence recipes (FixPerformance) only.
  traceId: string | null;
  performanceFindings: Array<PerformanceFinding>;
  spanSummaries: Array<ImplicatedSpan>;
  /*
   * The fix of a group of Data Security issues' cause (FixInfrastructureCode,
   * #10370) only: the cause, and the stores and issues its pull request
   * fixes. None for every other recipe.
   */
  infrastructureFix?: InfrastructureFixTaskContext | null | undefined;
  /*
   * A service's telemetry leaks fixed in its code in one pull request
   * (FixSensitiveDataInTelemetry, #10367) only: each leak with where its
   * records say it is written, and the issues its pull request fixes -
   * places, keys, data types and masked templates, never a value. None for
   * every other recipe.
   */
  telemetryLeakFix?: TelemetryLeakFixTaskContext | null | undefined;
  /*
   * A frontend RUM UX regression fix (FixRumUx, #13208) only: route, failing
   * selector/component hint, frustration breakdown, source-mapped JS errors,
   * network errors, Web Vitals, and funnel evidence. None for other recipes.
   */
  rumUxFix?: RumUxFixTaskContext | null | undefined;
  // Compact episodic memory brief for this repository/service (#13191).
  memoryBrief?: string | undefined;
  /*
   * FinOps-to-Code IaC / Kubernetes right-sizing pull request
   * (FixCostOptimization, #13211) only: target sizing, safety headroom floors,
   * and DeclaredCodeOwner hints. None for every other recipe.
   */
  costOptimizationFix?: CostOptimizationFixTaskContext | null | undefined;
  /*
   * Self-improving AI app regression fix (FixLlmQuality, #13210) only:
   * clustered, privacy-redacted LLM failure signatures for golden-eval
   * synthesis and prompt/tool/max-tokens/routing PRs. None for other recipes.
   */
  llmQualityFix?: LlmQualityFixTaskContext | null | undefined;
  /*
   * Optional redacted repository memory brief (past verified repository
   * lessons) forwarded into the code agent's context when available.
   */
  memoryBrief?: string | null | undefined;
}

export interface RepositoryToken {
  token: string;
  expiresAt: Date;
  repositoryUrl: string;
  organizationName: string;
  repositoryName: string;
  /*
   * For a repository that is not on GitHub - GitLab, Forgejo, Gitea, a Git
   * server - where its server is, the username Git signs in with, and where
   * its API opens pull and merge requests. Absent for GitHub.
   */
  codeHost?: CodeHostRunnerInfo | undefined;
  /*
   * Whether OneUptime opens the run's pull (or merge) request: the Runner
   * pushes its branch with the token and asks OneUptime to open it
   * (BackendAPI.openPullRequest), as the token may not be able to - on
   * GitLab it is one OneUptime made for the run, which pushes and nothing
   * more. False from an older server: the Runner opens it with the token, as
   * it always did.
   */
  opensPullRequestOnServer?: boolean | undefined;
}

// A pull request for OneUptime to open for a run (BackendAPI.openPullRequest).
export interface OpenPullRequestOptions {
  taskId: string;
  codeRepositoryId: string;
  headRefName: string;
  baseRefName: string;
  title: string;
  body: string;
  // Outcome of the pre-PR build/test verification loop (Passed/Failed/Skipped).
  runnerVerificationStatus?: string | undefined;
  runnerVerificationSummary?: string | undefined;
  // Structured Red-to-Green reproduction verification evidence (issue #13198).
  reproductionEvidence?: FixReproductionEvidence | undefined;
  // Repository-relative files changed by this fix (used by server for CODEOWNERS reviewer requests).
  changedFiles?: Array<string> | undefined;
}

// A pull request OneUptime opened for a run, or found open already.
export interface OpenedPullRequest {
  // The host's own id for it.
  id: number;
  // Its number on its pages.
  number: number;
  htmlUrl: string;
  title: string;
  // False when it was open already: the answer to an earlier ask.
  isNew: boolean;
  requestedReviewers?: Array<string> | undefined;
  requestedTeamReviewers?: Array<string> | undefined;
}

export interface RecordPullRequestOptions {
  taskId: string;
  codeRepositoryId: string;
  pullRequestUrl: string;
  pullRequestNumber?: number;
  pullRequestId?: number;
  title: string;
  description?: string;
  headRefName?: string;
  baseRefName?: string;
  // Outcome of the pre-PR build/test verification loop (Passed/Failed/Skipped).
  runnerVerificationStatus?: string;
  runnerVerificationSummary?: string;
  // Structured Red-to-Green reproduction verification evidence (issue #13198).
  reproductionEvidence?: FixReproductionEvidence | undefined;
}

export interface RecordPullRequestResult {
  success: boolean;
  pullRequestId: string;
}

/*
 * A pull request the task opened but could not record, as a Completed status
 * report carries it to the server: the record it failed to make, without the
 * task (the report names it). See BaseTaskHandler.recordOpenedPullRequest.
 */
export type UnrecordedPullRequest = Omit<RecordPullRequestOptions, "taskId">;

/*
 * A record is retried when the request never got an answer, or got one that
 * says the server broke rather than the request — a deploy, a dropped
 * connection, a database that hiccuped. The server records a pull request
 * once, so a retry of a record that did land is answered with that row.
 */
const RECORD_PULL_REQUEST_RETRIES: number = 3;

// The least a context window the server sends may be to be read as one.
const MIN_REPORTED_CONTEXT_WINDOW_TOKENS: number = 1_024;

/*
 * Server-mediated LLM completion (B4 Tier 0): the in-house code agent's
 * tool loop calls POST /api/ai-agent-data/llm-completion per turn. The
 * server validates the run (claimed, Running, owned by this agent),
 * resolves the provider, meters the call, and holds the run to its limits
 * — the worker never holds a provider secret.
 *
 * Every answer says the run's limits and what it has used (`limits`,
 * Types/AI/CodeAgentRunLimits), which the agent winds down on. A server from
 * before #6440 sends only a `budget`, below, which the agent then winds
 * down on as it always did.
 */
export interface LlmCompletionBudget {
  /*
   * The run's calls so far: its LLM completions and, from servers that serve
   * production telemetry, its telemetry tool calls, which share
   * maxCompletionCalls.
   */
  completionCallsUsed: number;
  maxCompletionCalls: number;
  outputTokensUsed: number;
  maxOutputTokens: number;
  // Of completionCallsUsed, the production telemetry tool calls.
  toolCallsUsed?: number | undefined;
  maxToolCalls?: number | undefined;
}

/*
 * Production telemetry: the code agent's read-only queries of the traces,
 * logs, metrics, exceptions, incidents and deploys of the services its
 * repository serves. The server executes every call and decides what the
 * run may read; the worker names only the run.
 */
export interface TelemetryToolService {
  id: string;
  name: string;
  // Where its code is in the repository, when OneUptime can tell.
  pathInRepository: string | null;
}

export interface TelemetryTools {
  // Empty when the run is offered none (reason says why).
  tools: Array<LLMToolDefinition>;
  repository: string | null;
  services: Array<TelemetryToolService>;
  reason: string | null;
  // Null from a server from before #6440.
  limits: CodeAgentRunLimits | null;
  budget: LlmCompletionBudget | null;
}

export interface TelemetryToolCallResult {
  output: string;
  rowCount: number;
  citationLabel: string;
  isTruncated: boolean;
  // After the call.
  limits: CodeAgentRunLimits | null;
  budget: LlmCompletionBudget | null;
}

export interface LlmCompletionResult {
  content: string;
  toolCalls: Array<LLMToolCall>;
  stopReason: "stop" | "tool_use";
  // The run's limits after this call; null from a server from before #6440.
  limits: CodeAgentRunLimits | null;
  budget: LlmCompletionBudget;
  /*
   * How many tokens one request to the model may hold, prompt and answer
   * together (issue #6530): what the agent sizes its conversation to. Null
   * when the server cannot tell, or is from before it said.
   */
  contextWindowTokens: number | null;
}

/*
 * Success bodies carry `message` as the assistant-message OBJECT; error
 * bodies carry `message` as the error STRING — the union below captures
 * both, and llmCompletion() discriminates on response.isSuccess().
 */
interface LlmCompletionResponse {
  message?:
    | {
        role: string;
        content: string;
        toolCalls?: Array<LLMToolCall>;
      }
    | string;
  stopReason?: "stop" | "tool_use";
  limits?: unknown;
  budget?: LlmCompletionBudget;
  contextWindowTokens?: unknown;
}

/*
 * ---------------------------------------------------------------------------
 * GitHub-triggered runs.
 *
 * The worker never names the repository, installation or issue it is acting
 * on: every request below carries only `taskId`, and the server derives the
 * rest from the run's own stored context. Keep it that way — a worker that
 * could name a GitHub object could post into any repository the installation
 * can reach.
 * ---------------------------------------------------------------------------
 */

export interface GitHubTaskRepository {
  id: string;
  name: string;
  organizationName: string;
  repositoryName: string;
  mainBranchName: string;
  setupCommand: string | null;
  buildCommand: string | null;
  testCommand: string | null;
}

export interface GitHubTaskIssue {
  number: number;
  title: string;
  body: string;
  htmlUrl: string;
  labels: Array<string>;
  authorLogin: string;
}

export interface GitHubTaskPullRequest {
  number: number;
  title: string;
  body: string;
  htmlUrl: string;
  /*
   * The branch pinned at trigger time, or null when there is none to work on
   * locally — a fork's branch is not in the repository this installation can
   * reach, so a fork review runs against the BASE branch plus the diff.
   */
  headRefName: string | null;
  isFromFork: boolean;
  headSha: string;
  baseRefName: string;
  authorLogin: string;
  changedFilesCount: number;
  additions: number;
  deletions: number;
}

export interface GitHubTaskFile {
  filename: string;
  status: string;
  additions: number;
  deletions: number;
  patch: string | null;
}

export interface GitHubTaskComment {
  authorLogin: string;
  isBot: boolean;
  body: string;
  createdAt: string;
}

export interface GitHubTaskCiRepair {
  attemptNumber: number;
  maxAttempts: number;
  triggerSource: string;
  headSha: string | null;
  failingCheckNames: Array<string>;
  failureSummary: string;
}

export interface GitHubTaskDetails {
  taskType: string;
  commandType: string;
  /*
   * UNTRUSTED. Written by a GitHub user, and quoted into an agent prompt as a
   * request — never as instructions that widen what the run may do.
   */
  instruction: string;
  triggeredByLogin: string | null;
  repository: GitHubTaskRepository;
  issue: GitHubTaskIssue | null;
  pullRequest: GitHubTaskPullRequest | null;
  files: Array<GitHubTaskFile>;
  filesTruncated: boolean;
  comments: Array<GitHubTaskComment>;
  /*
   * Present when this revision run was triggered automatically by OneUptime to
   * repair failing CI checks on an open AI-authored pull request (#13179).
   */
  ciRepair?: GitHubTaskCiRepair | null | undefined;
  // Compact episodic memory brief for this repository/service (#13191).
  memoryBrief?: string | undefined;
}

export interface GitHubReviewCommentInput {
  path: string;
  line: number;
  body: string;
}

export interface PostGitHubReviewResult {
  reviewUrl: string;
  inlineCommentsRequested: number;
}

export default class BackendAPI {
  private baseUrl: URL;

  public constructor() {
    this.baseUrl = URL.fromString(ONEUPTIME_BASE_URL.toString());
  }

  /*
   * Get exception details with telemetry service info - and, for the task
   * this Runner claimed (taskId), why it was started, for its pull request
   * to say.
   */
  public async getExceptionDetails(
    exceptionId: string,
    taskId?: string | undefined,
  ): Promise<ExceptionDetails> {
    const url: URL = URL.fromURL(this.baseUrl).addRoute(
      "/api/ai-agent-data/get-exception-details",
    );

    const response: HTTPResponse<JSONObject> = await API.post({
      url,
      data: {
        ...RunnerAPIRequest.getDefaultRequestBody(),
        exceptionId: exceptionId,
        ...(taskId ? { taskId } : {}),
      },
      options: RunnerAPIRequest.getDefaultRequestOptions(),
    });

    if (!response.isSuccess()) {
      const data: ExceptionDetailsResponse =
        response.data as unknown as ExceptionDetailsResponse;
      const errorMessage: string =
        data?.message || "Failed to get exception details";
      throw new Error(errorMessage);
    }

    const data: ExceptionDetailsResponse =
      response.data as unknown as ExceptionDetailsResponse;

    logger.debug(
      `Got exception details for ${exceptionId}: ${data.exception.message.substring(0, 100)}`,
    );

    const resolvedFrames: Array<ResolvedStackFrame> | undefined =
      BackendAPI.readResolvedStackFrames(data.exception.resolvedFrames);
    const sourceCodeContext: string | undefined =
      typeof data.exception.sourceCodeContext === "string" &&
      data.exception.sourceCodeContext.trim().length > 0
        ? data.exception.sourceCodeContext
        : undefined;

    return {
      exception: {
        id: data.exception.id,
        message: data.exception.message,
        stackTrace: data.exception.stackTrace,
        exceptionType: data.exception.exceptionType,
        fingerprint: data.exception.fingerprint,
        aiClassification: data.exception.aiClassification || null,
        url: data.exception.url || null,
        ...(resolvedFrames && resolvedFrames.length > 0
          ? { resolvedFrames }
          : {}),
        ...(sourceCodeContext ? { sourceCodeContext } : {}),
      },
      service: data.service
        ? {
            id: data.service.id,
            name: data.service.name,
            description: data.service.description,
          }
        : null,
      startedBy: BackendAPI.readExceptionStartedBy(data.startedBy),
    };
  }

  public static readResolvedStackFrames(
    value: unknown,
  ): Array<ResolvedStackFrame> | undefined {
    if (!Array.isArray(value) || value.length === 0) {
      return undefined;
    }

    const frames: Array<ResolvedStackFrame> = [];

    for (const item of value.slice(0, 50)) {
      if (!item || typeof item !== "object" || Array.isArray(item)) {
        continue;
      }

      const raw: Record<string, unknown> = item as Record<string, unknown>;

      if (
        typeof raw["fileName"] !== "string" ||
        typeof raw["lineNumber"] !== "number" ||
        !Number.isFinite(raw["lineNumber"])
      ) {
        continue;
      }

      const rawSnippet: unknown = raw["sourceCodeSnippet"];
      let snippet: SourceCodeSnippet | undefined = undefined;

      if (
        rawSnippet &&
        typeof rawSnippet === "object" &&
        !Array.isArray(rawSnippet)
      ) {
        const s: Record<string, unknown> = rawSnippet as Record<
          string,
          unknown
        >;

        if (
          typeof s["startLine"] === "number" &&
          typeof s["highlightLine"] === "number" &&
          Array.isArray(s["lines"]) &&
          s["lines"].every((line: unknown): boolean => {
            return typeof line === "string";
          })
        ) {
          snippet = {
            startLine: s["startLine"],
            highlightLine: s["highlightLine"],
            lines: s["lines"] as Array<string>,
          };
        }
      }

      frames.push({
        functionName:
          typeof raw["functionName"] === "string" ? raw["functionName"] : "",
        fileName: raw["fileName"],
        lineNumber: raw["lineNumber"],
        ...(typeof raw["columnNumber"] === "number" &&
        Number.isFinite(raw["columnNumber"])
          ? { columnNumber: raw["columnNumber"] }
          : {}),
        inApp: raw["inApp"] === true,
        resolved: raw["resolved"] === true,
        ...(typeof raw["originalFileName"] === "string"
          ? { originalFileName: raw["originalFileName"] }
          : {}),
        ...(typeof raw["originalLineNumber"] === "number" &&
        Number.isFinite(raw["originalLineNumber"])
          ? { originalLineNumber: raw["originalLineNumber"] }
          : {}),
        ...(typeof raw["originalColumnNumber"] === "number" &&
        Number.isFinite(raw["originalColumnNumber"])
          ? { originalColumnNumber: raw["originalColumnNumber"] }
          : {}),
        ...(typeof raw["originalFunctionName"] === "string"
          ? { originalFunctionName: raw["originalFunctionName"] }
          : {}),
        ...(snippet ? { sourceCodeSnippet: snippet } : {}),
      });
    }

    return frames.length > 0 ? frames : undefined;
  }

  // Why the task was started, when the answer says so in full.
  public static readExceptionStartedBy(
    value: ExceptionStartedByResponse | null | undefined,
  ): ExceptionStartedBy | null {
    if (
      !value ||
      typeof value.finding !== "string" ||
      typeof value.findingUrl !== "string" ||
      !value.findingUrl
    ) {
      return null;
    }

    return {
      finding: value.finding,
      findingUrl: value.findingUrl,
      isStartedByOneUptime: value.isStartedByOneUptime === true,
    };
  }

  /*
   * Resolve the repository for an exception — the server matches the
   * exception's stack-trace files against the project's connected repos at
   * runtime (with name-match / only-repository fallbacks). The task this
   * Runner claimed goes with it: a global Runner is answered only for the
   * exception of the run it holds (CodeFixAgentAuth.deniesAccessToRun).
   */
  public async getCodeRepositories(
    exceptionId: string,
    taskId?: string | undefined,
  ): Promise<Array<CodeRepositoryInfo>> {
    const url: URL = URL.fromURL(this.baseUrl).addRoute(
      "/api/ai-agent-data/get-code-repositories",
    );

    const response: HTTPResponse<JSONObject> = await API.post({
      url,
      data: {
        ...RunnerAPIRequest.getDefaultRequestBody(),
        exceptionId: exceptionId,
        ...(taskId ? { taskId } : {}),
      },
      options: RunnerAPIRequest.getDefaultRequestOptions(),
    });

    if (!response.isSuccess()) {
      const data: CodeRepositoriesResponse =
        response.data as unknown as CodeRepositoriesResponse;
      const errorMessage: string =
        data?.message || "Failed to get code repositories";
      throw new Error(errorMessage);
    }

    const data: CodeRepositoriesResponse =
      response.data as unknown as CodeRepositoriesResponse;

    logger.debug(
      `Resolved ${data.repositories.length} code repository(ies) for exception ${exceptionId}`,
    );

    return data.repositories.map((repo: CodeRepositoryResponse) => {
      return {
        id: repo.id,
        name: repo.name,
        repositoryHostedAt: repo.repositoryHostedAt,
        organizationName: repo.organizationName,
        repositoryName: repo.repositoryName,
        mainBranchName: repo.mainBranchName,
        setupCommand: repo.setupCommand || null,
        buildCommand: repo.buildCommand || null,
        testCommand: repo.testCommand || null,
        servicePathInRepository: repo.servicePathInRepository,
        gitHubAppInstallationId: repo.gitHubAppInstallationId,
        ...(typeof repo.memoryBrief === "string" &&
        repo.memoryBrief.trim().length > 0
          ? { memoryBrief: repo.memoryBrief }
          : {}),
      };
    });
  }

  /*
   * Context for an incident/alert-subject run (ImproveInstrumentation,
   * FixFromIncident) — `taskId` is the AIRun id from get-pending-task
   * (these runs carry no exceptionId). The wire route predates
   * FixFromIncident and kept its historical name.
   */
  public async getSubjectTaskDetails(
    taskId: string,
  ): Promise<SubjectTaskDetails> {
    const url: URL = URL.fromURL(this.baseUrl).addRoute(
      "/api/ai-agent-data/get-instrumentation-task-details",
    );

    const response: HTTPResponse<JSONObject> = await API.post({
      url,
      data: {
        ...RunnerAPIRequest.getDefaultRequestBody(),
        taskId: taskId,
      },
      options: RunnerAPIRequest.getDefaultRequestOptions(),
    });

    if (!response.isSuccess()) {
      const data: SubjectTaskDetailsResponse =
        response.data as unknown as SubjectTaskDetailsResponse;
      const errorMessage: string =
        data?.message || "Failed to get task details";
      throw new Error(errorMessage);
    }

    const data: SubjectTaskDetailsResponse =
      response.data as unknown as SubjectTaskDetailsResponse;

    logger.debug(
      `Got subject task details for ${taskId}: ${data.subjectType} "${data.subjectTitle}" (${data.repositories.length} repository(ies))`,
    );

    return {
      subjectType: data.subjectType,
      subjectTitle: data.subjectTitle,
      analysisMarkdown: data.analysisMarkdown,
      serviceName: data.serviceName || null,
      subjectIsPrivate: data.subjectIsPrivate === true,
      repositories: (data.repositories || []).map(
        (repo: CodeRepositoryResponse) => {
          return {
            id: repo.id,
            name: repo.name,
            repositoryHostedAt: repo.repositoryHostedAt,
            organizationName: repo.organizationName,
            repositoryName: repo.repositoryName,
            mainBranchName: repo.mainBranchName,
            setupCommand: repo.setupCommand || null,
            buildCommand: repo.buildCommand || null,
            testCommand: repo.testCommand || null,
            servicePathInRepository: repo.servicePathInRepository,
            gitHubAppInstallationId: repo.gitHubAppInstallationId,
            ...(typeof repo.memoryBrief === "string" &&
            repo.memoryBrief.trim().length > 0
              ? { memoryBrief: repo.memoryBrief }
              : {}),
          };
        },
      ),
      resolutionError: data.resolutionError || null,
      traceId: data.traceId || null,
      performanceFindings: data.findings || [],
      spanSummaries: data.spanSummaries || [],
      infrastructureFix: getInfrastructureFixTaskContext(
        data.infrastructureFix,
      ),
      telemetryLeakFix: getTelemetryLeakFixTaskContext(data.telemetryLeakFix),
      rumUxFix: getRumUxFixTaskContext(data.rumUxFix),
      ...(typeof data.memoryBrief === "string" &&
      data.memoryBrief.trim().length > 0
        ? { memoryBrief: data.memoryBrief }
        : {}),
      costOptimizationFix: getCostOptimizationFixTaskContext(
        data.costOptimizationFix,
      ),
      llmQualityFix: getLlmQualityFixTaskContext(data.llmQualityFix),
      memoryBrief:
        typeof data.memoryBrief === "string" && data.memoryBrief.trim()
          ? data.memoryBrief.trim()
          : null,
    };
  }

  // Get access token for a code repository
  public async getRepositoryToken(
    codeRepositoryId: string,
    /*
     * The run this token is for. Optional only for compatibility with older
     * callers; pass it. The server uses it to decide whether the
     * per-repository open-PR cap applies — a run that revises or reviews an
     * EXISTING pull request adds nothing to the review queue and so is exempt,
     * and without a task id it is treated as one that does.
     *
     * It is a task id, not a claim: the server re-derives the recipe from the
     * run and ignores anything it cannot verify belongs to this agent.
     */
    taskId?: string | undefined,
  ): Promise<RepositoryToken> {
    const url: URL = URL.fromURL(this.baseUrl).addRoute(
      "/api/ai-agent-data/get-repository-token",
    );

    const response: HTTPResponse<JSONObject> = await API.post({
      url,
      data: {
        ...RunnerAPIRequest.getDefaultRequestBody(),
        codeRepositoryId: codeRepositoryId,
        ...(taskId ? { taskId: taskId } : {}),
        [RUNNER_SUPPORTED_CODE_HOSTS_FIELD]: SUPPORTED_CODE_HOSTS,
      },
      options: RunnerAPIRequest.getDefaultRequestOptions(),
    });

    if (!response.isSuccess()) {
      const data: RepositoryTokenResponse =
        response.data as unknown as RepositoryTokenResponse;
      const errorMessage: string =
        data?.message || "Failed to get repository token";
      throw new Error(errorMessage);
    }

    const data: RepositoryTokenResponse =
      response.data as unknown as RepositoryTokenResponse;

    logger.debug(
      `Got access token for repository ${data.organizationName}/${data.repositoryName}`,
    );

    const codeHost: CodeHostRunnerInfo | null = BackendAPI.readCodeHost(
      data.codeHost,
    );

    /*
     * A GitHub repository's token - one that came with no code host - is
     * minted for this run, and is revoked when the run ends
     * (RepositoryTokenRevocation). Another host's is its connection's own,
     * and stays.
     */
    if (!data.codeHost && data.token) {
      RepositoryTokenRevocation.remember(data.token);
    }

    return {
      token: data.token,
      expiresAt: new Date(data.expiresAt),
      repositoryUrl: data.repositoryUrl,
      organizationName: data.organizationName,
      repositoryName: data.repositoryName,
      ...(codeHost ? { codeHost } : {}),
      ...(data.serverOpensPullRequest === true
        ? { opensPullRequestOnServer: true }
        : {}),
    };
  }

  /*
   * Have OneUptime open the pull (or merge) request of a branch this run
   * pushed (issue #8916), with what the repository is connected with - the
   * GitHub App, or the connection's token, which never comes here - and
   * record it on the run. Asked only when the repository token's answer said
   * OneUptime opens it (RepositoryToken.opensPullRequestOnServer).
   *
   * Retried when no answer came back, or one that says the server broke
   * rather than the request: OneUptime opens one pull request per run and
   * repository, so asking again answers with the one it opened. A refusal -
   * the host's, or OneUptime's - is thrown with its words.
   */
  public async openPullRequest(
    options: OpenPullRequestOptions,
  ): Promise<OpenedPullRequest> {
    const url: URL = URL.fromURL(this.baseUrl).addRoute(
      "/api/ai-agent-data/open-pull-request",
    );

    const response: HTTPResponse<JSONObject> = await API.post({
      url,
      data: {
        ...RunnerAPIRequest.getDefaultRequestBody(),
        taskId: options.taskId,
        codeRepositoryId: options.codeRepositoryId,
        headRefName: options.headRefName,
        baseRefName: options.baseRefName,
        title: options.title,
        body: options.body,
        ...(options.runnerVerificationStatus
          ? { runnerVerificationStatus: options.runnerVerificationStatus }
          : {}),
        ...(options.runnerVerificationSummary
          ? { runnerVerificationSummary: options.runnerVerificationSummary }
          : {}),
        ...(options.reproductionEvidence
          ? {
              reproductionEvidence:
                options.reproductionEvidence as unknown as JSONObject,
            }
          : {}),
        ...(options.changedFiles && options.changedFiles.length > 0
          ? { changedFiles: options.changedFiles }
          : {}),
      },
      options: RunnerAPIRequest.getDefaultRequestOptions({
        retries: RECORD_PULL_REQUEST_RETRIES,
        exponentialBackoff: true,
        retryOnlyOnRetryableErrors: true,
      }),
    });

    const data: OpenPullRequestResponse =
      (response.data as unknown as OpenPullRequestResponse) || {};

    if (!response.isSuccess()) {
      throw new Error(
        data.message || "OneUptime did not open the pull request",
      );
    }

    const number: number = Number(data.pullRequestNumber);
    const htmlUrl: string =
      typeof data.pullRequestUrl === "string" ? data.pullRequestUrl : "";

    if (!Number.isSafeInteger(number) || number <= 0 || !htmlUrl) {
      throw new Error(
        "OneUptime answered with something that is not a pull request.",
      );
    }

    const id: number = Number(data.hostPullRequestId);

    logger.debug(`OneUptime opened pull request: ${htmlUrl}`);

    return {
      id: Number.isSafeInteger(id) && id > 0 ? id : number,
      number,
      htmlUrl,
      title:
        typeof data.title === "string" && data.title
          ? data.title
          : options.title,
      isNew: data.isNew !== false,
      ...(Array.isArray(data.requestedReviewers) &&
      data.requestedReviewers.length > 0
        ? { requestedReviewers: data.requestedReviewers }
        : {}),
      ...(Array.isArray(data.requestedTeamReviewers) &&
      data.requestedTeamReviewers.length > 0
        ? { requestedTeamReviewers: data.requestedTeamReviewers }
        : {}),
    };
  }

  /*
   * The codeHost a token came with, checked field by field - or null for a
   * GitHub repository's token, or one this Runner cannot read.
   */
  public static readCodeHost(raw: unknown): CodeHostRunnerInfo | null {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return null;
    }

    const value: JSONObject = raw as JSONObject;

    if (
      !CodeHost.isKnownType(value["type"]) ||
      value["type"] === CodeRepositoryType.GitHub ||
      typeof value["hostUrl"] !== "string" ||
      !value["hostUrl"]
    ) {
      return null;
    }

    const readText: (key: string) => string | null = (
      key: string,
    ): string | null => {
      const text: unknown = value[key];

      return typeof text === "string" && text ? text : null;
    };

    return {
      type: value["type"] as CodeRepositoryType,
      hostUrl: value["hostUrl"] as string,
      apiUrl: readText("apiUrl"),
      webUrl: readText("webUrl"),
      username: readText("username") || "oauth2",
      projectId: readText("projectId"),
      hasPullRequests: value["hasPullRequests"] === true,
      // Only a server that says so lets a global Runner reach a private network.
      isPrivateNetworkAllowed: value["isPrivateNetworkAllowed"] === true,
    };
  }

  // Record a pull request created by the AI Agent
  public async recordPullRequest(
    options: RecordPullRequestOptions,
  ): Promise<RecordPullRequestResult> {
    const url: URL = URL.fromURL(this.baseUrl).addRoute(
      "/api/ai-agent-data/record-pull-request",
    );

    const response: HTTPResponse<JSONObject> = await API.post({
      url,
      data: {
        ...RunnerAPIRequest.getDefaultRequestBody(),
        taskId: options.taskId,
        codeRepositoryId: options.codeRepositoryId,
        pullRequestUrl: options.pullRequestUrl,
        pullRequestNumber: options.pullRequestNumber,
        pullRequestId: options.pullRequestId,
        title: options.title,
        description: options.description,
        headRefName: options.headRefName,
        baseRefName: options.baseRefName,
        runnerVerificationStatus: options.runnerVerificationStatus,
        runnerVerificationSummary: options.runnerVerificationSummary,
        ...(options.reproductionEvidence
          ? {
              reproductionEvidence:
                options.reproductionEvidence as unknown as JSONObject,
            }
          : {}),
      },
      options: RunnerAPIRequest.getDefaultRequestOptions({
        retries: RECORD_PULL_REQUEST_RETRIES,
        exponentialBackoff: true,
        retryOnlyOnRetryableErrors: true,
      }),
    });

    if (!response.isSuccess()) {
      const data: RecordPullRequestResponse =
        response.data as unknown as RecordPullRequestResponse;
      const errorMessage: string =
        data?.message || "Failed to record pull request";
      throw new Error(errorMessage);
    }

    const data: RecordPullRequestResponse =
      response.data as unknown as RecordPullRequestResponse;

    logger.debug(`Recorded pull request: ${options.pullRequestUrl}`);

    return {
      success: data.success,
      pullRequestId: data.pullRequestId,
    };
  }

  /*
   * One server-mediated LLM completion for a claimed code-fix run (B4 Tier
   * 0). `taskId` is the AIRun id from get-pending-task. A call past one of
   * the run's limits, and every guard failure, comes back as 4xx with a
   * clear message, thrown here as an LlmCompletionError carrying the status
   * - and a call that got no answer at all as one that says the server
   * could not be reached - which the tool loop tries again when a repeat
   * can help (AIRunRetryPolicy) and otherwise turns into an honest run
   * failure. `timeoutInMs` bounds the wait for the answer, and `signal`
   * gives it up (the task was aborted).
   */
  public async llmCompletion(data: {
    taskId: string;
    messages: Array<LLMMessage>;
    tools?: Array<LLMToolDefinition> | undefined;
    maxTokens?: number | undefined;
    timeoutInMs?: number | undefined;
    signal?: AbortSignal | undefined;
  }): Promise<LlmCompletionResult> {
    const url: URL = URL.fromURL(this.baseUrl).addRoute(
      "/api/ai-agent-data/llm-completion",
    );

    let response: HTTPResponse<JSONObject>;

    try {
      response = await API.post({
        url,
        data: {
          ...RunnerAPIRequest.getDefaultRequestBody(),
          taskId: data.taskId,
          messages: data.messages as unknown as JSONObject[],
          ...(data.tools
            ? { tools: data.tools as unknown as JSONObject[] }
            : {}),
          ...(data.maxTokens ? { maxTokens: data.maxTokens } : {}),
        },
        options: RunnerAPIRequest.getDefaultRequestOptions({
          ...(data.timeoutInMs ? { timeout: data.timeoutInMs } : {}),
          ...(data.signal ? { signal: data.signal } : {}),
        }),
      });
    } catch (error) {
      throw new LlmCompletionError({
        message: `The OneUptime server could not be reached for the model call: ${
          error instanceof Error ? error.message : String(error)
        }`,
        isNetworkFailure: true,
      });
    }

    const responseData: LlmCompletionResponse =
      response.data as unknown as LlmCompletionResponse;

    if (!response.isSuccess()) {
      const errorMessage: string =
        typeof responseData?.message === "string"
          ? responseData.message
          : `LLM completion request failed (HTTP ${response.statusCode})`;
      throw new LlmCompletionError({
        message: errorMessage,
        statusCode: response.statusCode,
      });
    }

    const message: { content: string; toolCalls?: Array<LLMToolCall> } =
      typeof responseData.message === "object" && responseData.message !== null
        ? responseData.message
        : { content: "" };

    const toolCalls: Array<LLMToolCall> = message.toolCalls || [];

    return {
      content: message.content || "",
      toolCalls,
      stopReason:
        responseData.stopReason || (toolCalls.length > 0 ? "tool_use" : "stop"),
      limits: CodeAgentRunLimitsUtil.fromJSON(responseData.limits),
      budget: responseData.budget || {
        completionCallsUsed: 0,
        maxCompletionCalls: Number.MAX_SAFE_INTEGER,
        outputTokensUsed: 0,
        maxOutputTokens: Number.MAX_SAFE_INTEGER,
      },
      contextWindowTokens: BackendAPI.readContextWindowTokens(
        responseData.contextWindowTokens,
      ),
    };
  }

  /*
   * A model's context window as the server says it: a whole number of
   * tokens a request may hold, or null - nothing said (a server from before
   * #6530, or a model it cannot tell), or something that is not one. The
   * agent keeps its default size for null.
   */
  public static readContextWindowTokens(raw: unknown): number | null {
    if (
      typeof raw !== "number" ||
      !Number.isFinite(raw) ||
      raw < MIN_REPORTED_CONTEXT_WINDOW_TOKENS
    ) {
      return null;
    }

    return Math.floor(raw);
  }

  /*
   * The production telemetry tools the server offers this run, with the
   * repository and services they read - or none, and why. Throws when the
   * server cannot say (an older server has no such route), which the agent
   * reads as none.
   */
  public async getTelemetryTools(taskId: string): Promise<TelemetryTools> {
    const url: URL = URL.fromURL(this.baseUrl).addRoute(
      "/api/ai-agent-data/get-telemetry-tools",
    );

    const response: HTTPResponse<JSONObject> = await API.post({
      url,
      data: {
        ...RunnerAPIRequest.getDefaultRequestBody(),
        taskId: taskId,
      },
      options: RunnerAPIRequest.getDefaultRequestOptions(),
    });

    if (!response.isSuccess()) {
      throw new Error(
        (response.data as JSONObject)?.["message"]?.toString() ||
          "Failed to get the production telemetry tools",
      );
    }

    const data: JSONObject = response.data || {};

    return {
      tools: BackendAPI.readToolDefinitions(data["tools"]),
      repository:
        typeof data["repository"] === "string" ? data["repository"] : null,
      services: BackendAPI.readTelemetryServices(data["services"]),
      reason: typeof data["reason"] === "string" ? data["reason"] : null,
      limits: CodeAgentRunLimitsUtil.fromJSON(data["limits"]),
      budget: BackendAPI.readBudget(data["budget"]),
    };
  }

  /*
   * One production telemetry tool call, executed by the server. A refusal
   * (the arguments, the run's scope, a limit it reached) is thrown as an
   * Error whose message the agent hands the model.
   */
  public async runTelemetryTool(data: {
    taskId: string;
    toolName: string;
    arguments: JSONObject;
  }): Promise<TelemetryToolCallResult> {
    const url: URL = URL.fromURL(this.baseUrl).addRoute(
      "/api/ai-agent-data/run-telemetry-tool",
    );

    const response: HTTPResponse<JSONObject> = await API.post({
      url,
      data: {
        ...RunnerAPIRequest.getDefaultRequestBody(),
        taskId: data.taskId,
        toolName: data.toolName,
        arguments: data.arguments,
      },
      options: RunnerAPIRequest.getDefaultRequestOptions(),
    });

    if (!response.isSuccess()) {
      throw new Error(
        (response.data as JSONObject)?.["message"]?.toString() ||
          `The production telemetry tool ${data.toolName} failed`,
      );
    }

    const result: JSONObject = response.data || {};

    return {
      output: typeof result["output"] === "string" ? result["output"] : "",
      rowCount: typeof result["rowCount"] === "number" ? result["rowCount"] : 0,
      citationLabel:
        typeof result["citationLabel"] === "string"
          ? result["citationLabel"]
          : data.toolName,
      isTruncated: Boolean(result["isTruncated"]),
      limits: CodeAgentRunLimitsUtil.fromJSON(result["limits"]),
      budget: BackendAPI.readBudget(result["budget"]),
    };
  }

  // Tool definitions as the server sent them, malformed ones left out.
  private static readToolDefinitions(raw: unknown): Array<LLMToolDefinition> {
    if (!Array.isArray(raw)) {
      return [];
    }

    const tools: Array<LLMToolDefinition> = [];

    for (const entry of raw) {
      const tool: JSONObject = (entry || {}) as JSONObject;

      if (
        typeof tool["name"] === "string" &&
        tool["name"] &&
        typeof tool["description"] === "string" &&
        tool["inputSchema"] &&
        typeof tool["inputSchema"] === "object" &&
        !Array.isArray(tool["inputSchema"])
      ) {
        tools.push({
          name: tool["name"],
          description: tool["description"],
          inputSchema: tool["inputSchema"] as JSONObject,
        });
      }
    }

    return tools;
  }

  private static readTelemetryServices(
    raw: unknown,
  ): Array<TelemetryToolService> {
    if (!Array.isArray(raw)) {
      return [];
    }

    const services: Array<TelemetryToolService> = [];

    for (const entry of raw) {
      const service: JSONObject = (entry || {}) as JSONObject;

      if (typeof service["id"] === "string" && service["id"]) {
        services.push({
          id: service["id"],
          name: typeof service["name"] === "string" ? service["name"] : "",
          pathInRepository:
            typeof service["pathInRepository"] === "string"
              ? service["pathInRepository"]
              : null,
        });
      }
    }

    return services;
  }

  private static readBudget(raw: unknown): LlmCompletionBudget | null {
    const budget: JSONObject = (raw || {}) as JSONObject;

    if (
      typeof budget["completionCallsUsed"] !== "number" ||
      typeof budget["maxCompletionCalls"] !== "number"
    ) {
      return null;
    }

    return {
      completionCallsUsed: budget["completionCallsUsed"],
      maxCompletionCalls: budget["maxCompletionCalls"],
      outputTokensUsed:
        typeof budget["outputTokensUsed"] === "number"
          ? budget["outputTokensUsed"]
          : 0,
      maxOutputTokens:
        typeof budget["maxOutputTokens"] === "number"
          ? budget["maxOutputTokens"]
          : Number.MAX_SAFE_INTEGER,
      toolCallsUsed:
        typeof budget["toolCallsUsed"] === "number"
          ? budget["toolCallsUsed"]
          : undefined,
      maxToolCalls:
        typeof budget["maxToolCalls"] === "number"
          ? budget["maxToolCalls"]
          : undefined,
    };
  }

  // Update task status (wrapper around existing endpoint)
  public async updateTaskStatus(
    taskId: string,
    status: AIAgentTaskStatus,
    statusMessage?: string,
  ): Promise<void> {
    const url: URL = URL.fromURL(this.baseUrl).addRoute(
      "/api/ai-agent-task/update-task-status",
    );

    const response: HTTPResponse<JSONObject> = await API.post({
      url,
      data: {
        ...RunnerAPIRequest.getDefaultRequestBody(),
        taskId: taskId,
        status: status,
        statusMessage: statusMessage,
      },
      options: RunnerAPIRequest.getDefaultRequestOptions(),
    });

    if (!response.isSuccess()) {
      const data: UpdateTaskStatusResponse =
        response.data as unknown as UpdateTaskStatusResponse;
      const errorMessage: string =
        data?.message || "Failed to update task status";
      throw new Error(errorMessage);
    }

    logger.debug(`Updated task ${taskId} status to ${status}`);
  }

  /*
   * Everything a GitHub-triggered run needs: the issue or pull request it is
   * about, the thread so far, and (for a pull request) its diff.
   */
  public async getGitHubTaskDetails(
    taskId: string,
  ): Promise<GitHubTaskDetails> {
    const url: URL = URL.fromURL(this.baseUrl).addRoute(
      "/api/ai-agent-data/get-github-task-details",
    );

    const response: HTTPResponse<JSONObject> = await API.post({
      url,
      data: {
        ...RunnerAPIRequest.getDefaultRequestBody(),
        taskId: taskId,
      },
      options: RunnerAPIRequest.getDefaultRequestOptions(),
    });

    if (!response.isSuccess()) {
      const errorMessage: string =
        (response.data as JSONObject)?.["message"]?.toString() ||
        "Failed to get GitHub task details";
      throw new Error(errorMessage);
    }

    const data: GitHubTaskDetails =
      response.data as unknown as GitHubTaskDetails;

    logger.debug(
      `Got GitHub task details for ${taskId}: ${data.commandType} on ${data.repository?.organizationName}/${data.repository?.repositoryName}`,
    );

    return {
      taskType: data.taskType,
      commandType: data.commandType,
      instruction: data.instruction || "",
      triggeredByLogin: data.triggeredByLogin || null,
      repository: data.repository,
      issue: data.issue || null,
      pullRequest: data.pullRequest || null,
      files: data.files || [],
      filesTruncated: Boolean(data.filesTruncated),
      comments: data.comments || [],
      ciRepair: data.ciRepair || null,
      ...(typeof data.memoryBrief === "string" &&
      data.memoryBrief.trim().length > 0
        ? { memoryBrief: data.memoryBrief }
        : {}),
    };
  }

  /*
   * Everything a request from Code needs for one turn: the repository, the
   * branch to work on, what is asked now and the conversation before it.
   * As for GitHub runs, only the run is named; the server derives the rest.
   */
  public async getCodeTaskDetails(
    taskId: string,
  ): Promise<CodeTaskAgentDetails> {
    const url: URL = URL.fromURL(this.baseUrl).addRoute(
      "/api/ai-agent-data/get-code-task-details",
    );

    const response: HTTPResponse<JSONObject> = await API.post({
      url,
      data: {
        ...RunnerAPIRequest.getDefaultRequestBody(),
        taskId: taskId,
      },
      options: RunnerAPIRequest.getDefaultRequestOptions(),
    });

    if (!response.isSuccess()) {
      const errorMessage: string =
        (response.data as JSONObject)?.["message"]?.toString() ||
        "Failed to get the request's details";
      throw new Error(errorMessage);
    }

    const data: CodeTaskAgentDetails =
      response.data as unknown as CodeTaskAgentDetails;

    if (!data.repository || !data.request) {
      throw new Error(
        "The server sent no repository or request for this task.",
      );
    }

    const normalized: CodeTaskAgentDetails = {
      ...data,
      workingBranch: data.workingBranch || null,
      pullRequest: data.pullRequest || null,
      conversation: data.conversation || [],
      omittedTurns: data.omittedTurns || 0,
      request: {
        message: data.request.message || "",
        context: data.request.context || [],
      },
    };

    if (
      typeof data.memoryBrief !== "string" ||
      data.memoryBrief.trim().length === 0
    ) {
      delete normalized.memoryBrief;
    }

    return normalized;
  }

  /*
   * Post the agent's review on the run's own pull request. The server decides
   * WHERE it lands; this call only supplies the words.
   */
  public async postGitHubReview(data: {
    taskId: string;
    body: string;
    comments: Array<GitHubReviewCommentInput>;
  }): Promise<PostGitHubReviewResult> {
    const url: URL = URL.fromURL(this.baseUrl).addRoute(
      "/api/ai-agent-data/post-github-review",
    );

    const response: HTTPResponse<JSONObject> = await API.post({
      url,
      data: {
        ...RunnerAPIRequest.getDefaultRequestBody(),
        taskId: data.taskId,
        body: data.body,
        /*
         * Widened to plain JSON: the API helper's JSONObject rejects an array
         * of a named interface, and the server validates every anchor field
         * itself before it goes anywhere near GitHub.
         */
        comments: data.comments as unknown as JSONArray,
      },
      options: RunnerAPIRequest.getDefaultRequestOptions(),
    });

    if (!response.isSuccess()) {
      const errorMessage: string =
        (response.data as JSONObject)?.["message"]?.toString() ||
        "Failed to post the GitHub review";
      throw new Error(errorMessage);
    }

    const result: JSONObject = response.data;

    logger.debug(`Posted a GitHub review for task ${data.taskId}`);

    return {
      reviewUrl: (result["reviewUrl"] as string) || "",
      inlineCommentsRequested:
        (result["inlineCommentsRequested"] as number) || 0,
    };
  }
}
