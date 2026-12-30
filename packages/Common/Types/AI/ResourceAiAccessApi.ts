import AiResourceType from "../ResourceAiAgent/AiResourceType";
import { ResourceAiAccessStatus } from "../ResourceAiAgent/ResourceAiAccess";
import { CloudWritePathProblem } from "../../Utils/AiRemediation/Resource/CloudOperationCatalog";

/*
 * The dashboard-facing calls behind an infrastructure resource's AI pages
 * (AI → Insights, AI → Logs and AI → AI agent) for every resource a resource
 * AI agent serves — Common/Server/API/ResourceAiAccessAPI.ts. Everything
 * else on those pages is ordinary CRUD on the resource model (the
 * investigation switch, the remediation mode, the command allowlist).
 *
 * Every route is POST under /api and takes a ResourceAiAccessRequest body,
 * but for the list of a project's AI agents (RESOURCE_AI_ACCESS_AGENTS_PATH).
 */
export const RESOURCE_AI_ACCESS_STATUS_PATH: string =
  "/resource-ai-access/status";
export const RESOURCE_AI_ACCESS_TEST_PATH: string = "/resource-ai-access/test";
export const RESOURCE_AI_ACCESS_RESET_AGENT_PATH: string =
  "/resource-ai-access/reset-agent";
export const RESOURCE_AI_ACCESS_LOGS_PATH: string = "/resource-ai-access/logs";
// Answers AiActivityInsights (Common/Types/AI/AiActivityInsights.ts).
export const RESOURCE_AI_ACCESS_INSIGHTS_PATH: string =
  "/resource-ai-access/insights";
/*
 * A cloud account only: a new key for its Cloud AI agent, shown once
 * (CloudAiAgentKeyResponse in Types/CloudConnection/CloudAiAgentKey).
 */
export const RESOURCE_AI_ACCESS_AGENT_KEY_PATH: string =
  "/resource-ai-access/agent-key";
/*
 * Every AI agent of the project whose resource the caller may read, for
 * Inventory > Fleet: takes a ProjectAiAgentsRequest.
 */
export const RESOURCE_AI_ACCESS_AGENTS_PATH: string =
  "/resource-ai-access/agents";

export interface ResourceAiAccessRequest {
  // An AiResourceType value (an agent alias such as "docker" is accepted too).
  resourceType: AiResourceType | string;
  resourceId: string;
}

export interface ProjectAiAgentsRequest {
  // The nextCursor of the answer to go on from; none for the first.
  cursor?: string | undefined;
}

// An AI agent, and the resource it gives OneUptime AI access to.
export interface ProjectAiAgent {
  agentId: string;
  // A Kubernetes cluster's AI agent is one of its own: no AiResourceType.
  resourceType: AiResourceType | "KubernetesCluster";
  resourceId: string;
  resourceName: string;
  // Connected, and heard of lately.
  isOnline: boolean;
  agentVersion: string | null;
  // An ISO date.
  lastAliveAt: string | null;
}

export interface ProjectAiAgentsResponse {
  agents: Array<ProjectAiAgent>;
  // Set while there may be more of them, which the next request asks for.
  nextCursor: string | null;
}

/*
 * POST /resource-ai-access/test runs the type's test commands
 * (AI_RESOURCE_TYPE_INFO[type].testCommands) through the resource's AI agent
 * and answers with one of these per command it ran — it stops at the first
 * that did not succeed.
 */
export interface ResourceAiAccessTestCommandResult {
  command: string;
  succeeded: boolean;
  exitCode: number | null;
  // Redacted and capped, the way every AI resource command's output is.
  output: string;
  errorMessage: string | null;
}

export interface ResourceAiAccessTestResponse {
  ok: boolean;
  message: string;
  results: Array<ResourceAiAccessTestCommandResult>;
  // The status after the test (it may have changed "Last verified").
  status: ResourceAiAccessStatus;
  /*
   * A cloud account's agent that reads, but whose every change would fail
   * as it is set up: its write role, identity or account cannot be used
   * (CloudWritePathProblem, from the first line of cloud whoami's output).
   * The commands worked, so ok is true, and message says what to fix; the
   * page says it in amber instead of "The connection works". Absent when
   * changes can run, and for an agent too old to say, whose test reads as
   * it always did.
   */
  writePathProblem?: CloudWritePathProblem | undefined;
}

// POST /resource-ai-access/reset-agent.
export interface ResourceAiAccessResetAgentResponse {
  ok: boolean;
  message: string;
  status?: ResourceAiAccessStatus | undefined;
}

/*
 * POST /resource-ai-access/logs: everything OneUptime AI did on one
 * resource, newest first, as summaries — what the resource's AI Logs page
 * renders. Nothing here carries command output, a prompt or a command plan:
 * the route is readable by everyone who may read the resource, a wider
 * audience than the AI runs, suggestions and jobs it summarises. So an
 * investigation whose incident or alert the caller cannot read is left out,
 * a TL;DR is there only with a readable subject (or, for a run with none,
 * for a caller who may read AIRun), and a fix's rationale only for a caller
 * who may read that suggestion.
 */

// How many investigations, and how many fixes, the route returns (newest).
export const RESOURCE_AI_LOGS_LIMIT: number = 25;

// The window commandCounts covers.
export const RESOURCE_AI_LOGS_COMMAND_WINDOW_IN_DAYS: number = 30;

// How much of a fix's rationale the route returns.
export const RESOURCE_AI_LOGS_RATIONALE_MAX_LENGTH: number = 300;

/*
 * One investigation that concerns the resource: it ran a command on it
 * through the resource's AI agent, or it investigated an incident or alert
 * linked to it.
 */
export interface ResourceAiLogInvestigation {
  aiRunId: string;
  // AIRunStatus.
  status?: string | undefined;
  analysisTldr?: string | undefined;
  /*
   * A completed run with no TL;DR: the Summary its posted report opens
   * with, as plain text (InvestigationReportSummary). Never both, and only
   * where the TL;DR itself would be shown.
   */
  reportSummary?: string | undefined;
  // ISO dates.
  createdAt?: string | undefined;
  completedAt?: string | undefined;
  incident?:
    | {
        id: string;
        title?: string | undefined;
        number?: number | undefined;
      }
    | undefined;
  alert?:
    | {
        id: string;
        title?: string | undefined;
      }
    | undefined;
}

/*
 * One fix AI proposed or ran on the resource: a round the resource's own
 * AI remediation setting produced (AutoRemediationSuggestion.resourceType /
 * resourceId), or any suggestion whose commands ran on the resource.
 */
export interface ResourceAiLogFix {
  id: string;
  // AutoRemediationSuggestionStatus.
  status?: string | undefined;
  // AutoRemediationExecutionMode.
  executionMode?: string | undefined;
  // AutoRemediationSuggestionType.
  suggestionType?: string | undefined;
  // The first RESOURCE_AI_LOGS_RATIONALE_MAX_LENGTH characters.
  rationale?: string | undefined;
  createdAt?: string | undefined;
  approvedAt?: string | undefined;
  /*
   * Who approved it - their name, or their email without one - the reason
   * a fix that waited for approval ran. Absent when nobody approved it.
   */
  approvedByName?: string | undefined;
  /*
   * A fix that waits for approval, and was approved once already: when the
   * first of the two approvals a riskier fix needs was given, so the page
   * says it waits for a second (Project.requireTwoApprovalsForRiskierFixes).
   * Absent on every other fix.
   */
  firstApprovedAt?: string | undefined;
  incidentId?: string | undefined;
  alertId?: string | undefined;
}

export interface ResourceAiLogs {
  resourceType: AiResourceType;
  resourceId: string;
  investigations: Array<ResourceAiLogInvestigation>;
  fixes: Array<ResourceAiLogFix>;
  /*
   * Commands AI ran on the resource through its AI agent in the last
   * RESOURCE_AI_LOGS_COMMAND_WINDOW_IN_DAYS days, by kind. The AI agent
   * page's "Test connection" checks are not counted.
   */
  commandCounts: {
    investigation: number;
    remediation: number;
  };
  /*
   * How many of the commands AI ran on the resource the caller may not
   * read, so the page's list of them says it leaves those out: another
   * person's AI chat's, or one about a private incident or alert they don't
   * see (RunnerJobService.countJobsHiddenFrom, #9155). Only the number.
   * Absent for a caller who may not read Runner jobs at all.
   */
  hiddenCommandCount?: number | undefined;
}
