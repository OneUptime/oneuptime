/**
 * Closed-Loop AI SRE & Automation Tools
 *
 * Exposes curated MCP tools for OneUptime's closed-loop AI SRE and automation
 * lifecycle:
 *
 * Read tools (`readOnlyHint: true`, `McpToolAccess.Read`):
 * - `list_ai_insights`: list or inspect proactive AI Insights findings
 * - `list_code_tasks`: list Code Task threads across readable repositories
 * - `list_auto_remediation_suggestions`: list Auto-Remediation suggestions & plans
 * - `get_ai_outcomes`: read AI Results metrics and optional outcome drill-down records
 * - `get_pull_request_production_verdict`: poll live production verification status & verdict for a tracked PR
 * (Note: `get_ai_investigation` is already registered by `SreIntelligenceTools`
 * and is shared into the `closed-loop` / `ai` toolset without duplication.)
 *
 * Write tools (`readOnlyHint: false`, `McpToolAccess.Write`, strictly gated by
 * `MCP_READ_ONLY`, OAuth write scope, `RequestGate`, and full RBAC):
 * - `record_deployment`: record a deployment or change marker via `ChangeEventService`
 * - `trigger_runbook`: trigger a Runbook execution with RBAC & private-record checks
 * - `trigger_workflow`: trigger a Workflow execution with `WorkflowRunAccess` checks
 * - `confirm_or_dismiss_insight`: record a Confirmed/Dismissed human verdict on an `AIInsight`
 * - `start_code_task`: start an AI Code Task via `CodeTaskRuns` with `CodeTaskAccess` & `CodeTaskGate` (`Project.enableAi`)
 * - `watch_pull_request_in_production`: register any human or external-agent PR for automated production verification
 *
 * Security invariants:
 * - Strictly single-tenant: `projectId` is ALWAYS derived from the authenticated
 *   MCP credential (OAuth grant or project API key), never from tool arguments.
 *   `isRoot`, `isMasterAdmin`, and `isMultiTenantRequest` are never granted.
 * - Defense-in-depth write protection: mutating tools are stripped when
 *   `MCP_READ_ONLY=true`, refused by `RequestGate` / `ToolHandler` for read-only
 *   OAuth tokens, AND checked again inside `executeClosedLoopTool`.
 * - Strict privacy boundaries: `AIRunOutputReadFilter` and private incident/alert
 *   visibility filters (`IncidentPrivacyFilter`, `AlertPrivacyFilter`,
 *   `RunbookPrivateRecordAccess`, `CodeTaskAccess`, `AiOutcomesReader`) are
 *   enforced on every read and linked write.
 * - Defense-in-depth secret & PII redaction via `ToolResultSerializer`.
 */

import ChangeEvent from "Common/Models/AnalyticsModels/ChangeEvent";
import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import AIRun from "Common/Models/DatabaseModels/AIRun";
import Alert from "Common/Models/DatabaseModels/Alert";
import AutoRemediationSuggestion from "Common/Models/DatabaseModels/AutoRemediationSuggestion";
import CodeRepository from "Common/Models/DatabaseModels/CodeRepository";
import Incident from "Common/Models/DatabaseModels/Incident";
import Runbook from "Common/Models/DatabaseModels/Runbook";
import RunbookExecution from "Common/Models/DatabaseModels/RunbookExecution";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import Service from "Common/Models/DatabaseModels/Service";
import { DashboardClientUrl } from "Common/Server/EnvironmentConfig";
import AccessTokenService from "Common/Server/Services/AccessTokenService";
import AIInsightService from "Common/Server/Services/AIInsightService";
import AIRunService from "Common/Server/Services/AIRunService";
import AlertService from "Common/Server/Services/AlertService";
import ApiKeyService, {
  ResolvedApiKey,
} from "Common/Server/Services/ApiKeyService";
import AutoRemediationSuggestionService from "Common/Server/Services/AutoRemediationSuggestionService";
import ChangeEventService from "Common/Server/Services/ChangeEventService";
import IncidentService from "Common/Server/Services/IncidentService";
import ProjectService from "Common/Server/Services/ProjectService";
import RunbookExecutionService from "Common/Server/Services/RunbookExecutionService";
import RunbookService from "Common/Server/Services/RunbookService";
import ScheduledMaintenanceService from "Common/Server/Services/ScheduledMaintenanceService";
import ServiceService from "Common/Server/Services/ServiceService";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import UserService from "Common/Server/Services/UserService";
import Query from "Common/Server/Types/Database/Query";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import AIRunOutputReadFilter from "Common/Server/Utils/AI/AIRunOutputReadFilter";
import ExternalPullRequestWatch, {
  PullRequestProductionVerdictResult,
  WatchPullRequestResult,
} from "Common/Server/Utils/AI/CodeFix/ExternalPullRequestWatch";
import CodeTaskAccess from "Common/Server/Utils/AI/CodeTask/CodeTaskAccess";
import CodeTaskContextBuilder from "Common/Server/Utils/AI/CodeTask/CodeTaskContextBuilder";
import CodeTaskGate from "Common/Server/Utils/AI/CodeTask/CodeTaskGate";
import CodeTaskListQuery, {
  CodeTaskListScopeFacts,
} from "Common/Server/Utils/AI/CodeTask/CodeTaskListQuery";
import CodeTaskPresenter from "Common/Server/Utils/AI/CodeTask/CodeTaskPresenter";
import CodeTaskRuns from "Common/Server/Utils/AI/CodeTask/CodeTaskRuns";
import { CODE_TASK_TURN_SELECT } from "Common/Server/Utils/AI/CodeTask/CodeTaskThread";
import AiOutcomesReader from "Common/Server/Utils/AI/Outcomes/AiOutcomesReader";
import ToolResultSerializer from "Common/Server/Utils/AI/Toolbox/Serializer";
import APIKeyAccessPermission from "Common/Server/Utils/APIKey/AccessPermission";
import OnBehalfOfProps from "Common/Server/Utils/AuditLog/OnBehalfOfProps";
import CallerPlan from "Common/Server/Utils/Billing/CallerPlan";
import PlanCutoffCredentialAccess from "Common/Server/Utils/Billing/PlanCutoffCredentialAccess";
import { assertCanExecuteRunbooks } from "Common/Server/Utils/Runbook/RunbookExecutePermission";
import RunbookPrivateRecordAccess from "Common/Server/Utils/Runbook/RunbookPrivateRecordAccess";
import RunbookRunAccess from "Common/Server/Utils/Runbook/RunbookRunAccess";
import {
  RUNBOOK_RUN_NOT_QUEUED_REASON,
  RUNBOOK_START_SELECT,
  RunbookStarterClass,
} from "Common/Server/Utils/Runbook/RunbookStarter";
import ServerProducts from "Common/Server/Utils/ServerProducts/ServerProducts";
import {
  MAX_CHANGE_EVENT_AGE_IN_DAYS,
  MAX_CHANGE_EVENT_FUTURE_SKEW_IN_MINUTES,
  ParsedChangeEventEntry,
  parseChangeEventIngestEntry,
} from "Common/Server/Utils/Telemetry/ChangeEventRow";
import AIInsightHumanVerdict from "Common/Types/AI/AIInsightHumanVerdict";
import AIInsightSeverity from "Common/Types/AI/AIInsightSeverity";
import AIInsightStatus from "Common/Types/AI/AIInsightStatus";
import AIInsightType from "Common/Types/AI/AIInsightType";
import {
  AI_OUTCOMES_PARTS,
  AiOutcomes,
  AiOutcomesPart,
  AiOutcomesRecord,
  AiOutcomesRecords,
  isAiOutcomesPartOutcome,
} from "Common/Types/AI/AiOutcomes";
import AIRunType from "Common/Types/AI/AIRunType";
import { CarriedRecordIds } from "Common/Types/AI/CarriedRecords";
import CodeFixTaskType, {
  CodeFixTaskTypeHelper,
} from "Common/Types/AI/CodeFixTaskType";
import {
  CodeTaskBranchName,
  CodeTaskContextInput,
  CodeTaskContextItem,
  CodeTaskContextType,
  CodeTaskListFilter,
  CodeTaskSummaryJSON,
} from "Common/Types/AI/CodeTask";
import {
  ExternalPullRequestCheckType,
  LogPatternFixKind,
  MetricHealthFixKind,
  TelemetryFixSignal,
} from "Common/Types/AI/FixProductionBaseline";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import AutoRemediationSuggestionStatus from "Common/Types/AutoRemediation/AutoRemediationSuggestionStatus";
import AutoRemediationVerificationStatus from "Common/Types/AutoRemediation/AutoRemediationVerificationStatus";
import DatabaseCommonInteractionProps from "Common/Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { PlanCutoffCredential } from "Common/Types/Billing/PlanCutoffCredentials";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import AiRunRefusalException from "Common/Types/Exception/AiRunRefusalException";
import BadDataException from "Common/Types/Exception/BadDataException";
import BadRequestException from "Common/Types/Exception/BadRequestException";
import Exception from "Common/Types/Exception/Exception";
import NotAuthorizedException from "Common/Types/Exception/NotAuthorizedException";
import NotFoundException from "Common/Types/Exception/NotFoundException";
import PayloadTooLargeException from "Common/Types/Exception/PayloadTooLargeException";
import PaymentRequiredException from "Common/Types/Exception/PaymentRequiredException";
import ProductSwitchedOffException from "Common/Types/Exception/ProductSwitchedOffException";
import ProjectBlockedException from "Common/Types/Exception/ProjectBlockedException";
import { JSONArray, JSONObject, JSONValue } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  UserGlobalAccessPermission,
  UserTenantAccessPermission,
} from "Common/Types/Permission";
import PositiveNumber from "Common/Types/PositiveNumber";
import ProductKey from "Common/Types/Product/ProductKey";
import RunbookExecutionStatus from "Common/Types/Runbook/RunbookExecutionStatus";
import {
  hasRunbookInputs,
  readRunbookInputs,
  RunbookInputsReadResult,
  RunbookInputsRefusal,
} from "Common/Types/Runbook/RunbookInputs";
import { RunbookStepExecutionState } from "Common/Types/Runbook/RunbookStepExecution";
import RunbookTriggerType from "Common/Types/Runbook/RunbookTriggerType";
import { RunbookWebhookMessages } from "Common/Types/Runbook/RunbookWebhook";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import UserType from "Common/Types/UserType";
import { assignOwnValues } from "Common/Utils/LookupTable";
import {
  ChangeEventAttribute,
  ChangeEventSource,
  ChangeEventType,
} from "Common/Utils/Telemetry/ChangeEventFields";
import QueueRunbook from "../../Runbook/Services/QueueRunbook";
import QueueWorkflow from "../../Workflow/Services/QueueWorkflow";
import { resolveRunRecordValues } from "../../Workflow/Utils/RunRecordValues";
import WorkflowRunAccess from "../../Workflow/Utils/WorkflowRunAccess";
import { OneUptimeApiError } from "../Services/OneUptimeApiService";
import McpCredentialUtil, {
  McpCredential,
  McpCredentialInput,
  McpCredentialType,
} from "../Types/McpCredential";
import { JSONSchema, McpToolInfo } from "../Types/McpTypes";
import ModelType from "../Types/ModelType";
import OneUptimeOperation from "../Types/OneUptimeOperation";
import {
  readOnlyToolAnnotations,
  writeToolAnnotations,
} from "./ToolAnnotations";

function isServerReadOnlyEnvActive(): boolean {
  const raw: string | undefined = process.env["MCP_READ_ONLY"];
  if (raw === undefined) {
    return false;
  }
  const normalized: string = raw.trim().toLowerCase();
  return normalized === "true" || normalized === "1" || normalized === "yes";
}

const READ_ONLY_SERVER_REFUSAL: string =
  "This OneUptime server's MCP tools only read (its operator set MCP_READ_ONLY), and this tool makes changes, so it is turned off here. Make the change in OneUptime itself, or ask whoever runs this server.";

export type ClosedLoopAccessMode = "read" | "write";

export interface ClosedLoopToolContext {
  projectId: ObjectID;
  props: DatabaseCommonInteractionProps;
}

export interface ExecuteClosedLoopToolOptions {
  /** Optional pre-resolved context (for unit testing pure execution boundaries). */
  ctx?: ClosedLoopToolContext | undefined;
  /** Optional override for the OneUptime dashboard base URL when formatting citations. */
  dashboardBaseUrl?: string | undefined;
}

export interface ClosedLoopToolSpec {
  name: string;
  title: string;
  description: string;
  readOnly: boolean;
  /** Mutating tools that trigger code/runbook/workflow execution outside OneUptime. */
  openWorld?: boolean | undefined;
  idempotent?: boolean | undefined;
  operation: OneUptimeOperation;
  domainToolsets: ReadonlyArray<string>;
  inputSchema: JSONSchema;
}

const DEFAULT_LIST_LIMIT: number = 20;
const MAX_LIST_LIMIT: number = 50;
const MAX_LIST_SKIP: number = 1000;
const MAX_MARKDOWN_FIELD_LENGTH: number = 8000;
const MAX_SUMMARY_SNIPPET_LENGTH: number = 600;
const MAX_PLAN_JSON_LENGTH: number = 8000;

const ALLOWED_RECORD_CHANGE_EVENT_TYPES: ReadonlyArray<string> = [
  ChangeEventType.Deployment,
  ChangeEventType.ConfigChange,
  ChangeEventType.Scaling,
  ChangeEventType.Rollback,
  ChangeEventType.FeatureFlag,
  ChangeEventType.Custom,
];

/**
 * Tools registered by `SreIntelligenceTools` that are also part of the
 * `closed-loop` (alias `ai`) toolset. Kept in `SreIntelligenceTools` so
 * `generateAllTools()` never emits duplicate tool names.
 */
export const SHARED_CLOSED_LOOP_READ_TOOL_NAMES: ReadonlyArray<string> = [
  "get_ai_investigation",
];

export const CLOSED_LOOP_TOOL_SPECS: ReadonlyArray<ClosedLoopToolSpec> = [
  // Read tools
  {
    name: "list_ai_insights",
    title: "List AI Insights",
    description:
      "List proactive AI Insights findings (deploy regressions, exceptions, latency, drift) or fetch one insight by insightId with evidence and triage summary.",
    readOnly: true,
    idempotent: true,
    operation: OneUptimeOperation.Read,
    domainToolsets: ["closed-loop", "sre", "telemetry"],
    inputSchema: {
      type: "object",
      properties: {
        insightId: {
          type: "string",
          description: "Insight UUID for full detail.",
        },
        status: {
          type: "string",
          enum: Object.values(AIInsightStatus),
        },
        severity: {
          type: "string",
          enum: Object.values(AIInsightSeverity),
        },
        insightType: {
          type: "string",
          enum: Object.values(AIInsightType),
        },
        humanVerdict: {
          type: "string",
          enum: Object.values(AIInsightHumanVerdict),
        },
        serviceId: { type: "string", description: "Service UUID." },
        lookbackDays: {
          type: "number",
          minimum: 1,
          maximum: 90,
          description: "Lookback days (default 30).",
        },
        limit: {
          type: "number",
          minimum: 1,
          maximum: MAX_LIST_LIMIT,
          description: "Max results (default 20).",
        },
        skip: {
          type: "number",
          minimum: 0,
          maximum: MAX_LIST_SKIP,
          description: "Pagination offset.",
        },
      },
      additionalProperties: false,
    },
  },
  {
    name: "list_code_tasks",
    title: "List Code Tasks",
    description:
      "List AI Code Task threads across readable repositories (or one repositoryId) with state, PR links, and diff stats.",
    readOnly: true,
    idempotent: true,
    operation: OneUptimeOperation.Read,
    domainToolsets: ["closed-loop", "sre"],
    inputSchema: {
      type: "object",
      properties: {
        repositoryId: { type: "string", description: "CodeRepository UUID." },
        filter: {
          type: "string",
          enum: Object.values(CodeTaskListFilter),
        },
        search: {
          type: "string",
          maxLength: 200,
          description: "Title or #number search.",
        },
        includeProductionReviews: {
          type: "boolean",
          description: "List PR production reviews.",
        },
        limit: {
          type: "number",
          minimum: 1,
          maximum: MAX_LIST_LIMIT,
          description: "Max results (default 20).",
        },
        skip: {
          type: "number",
          minimum: 0,
          maximum: MAX_LIST_SKIP,
          description: "Pagination offset.",
        },
      },
      additionalProperties: false,
    },
  },
  {
    name: "list_auto_remediation_suggestions",
    title: "List Auto-Remediation Suggestions",
    description:
      "List AI Auto-Remediation suggestions, proposed runbooks, command plans, and verification outcomes for visible incidents and alerts.",
    readOnly: true,
    idempotent: true,
    operation: OneUptimeOperation.Read,
    domainToolsets: ["closed-loop", "sre", "incidents", "alerts"],
    inputSchema: {
      type: "object",
      properties: {
        incidentId: { type: "string", description: "Incident UUID." },
        alertId: { type: "string", description: "Alert UUID." },
        status: {
          type: "string",
          enum: Object.values(AutoRemediationSuggestionStatus),
        },
        verificationStatus: {
          type: "string",
          enum: Object.values(AutoRemediationVerificationStatus),
        },
        limit: {
          type: "number",
          minimum: 1,
          maximum: MAX_LIST_LIMIT,
          description: "Max results (default 20).",
        },
        skip: {
          type: "number",
          minimum: 0,
          maximum: MAX_LIST_SKIP,
          description: "Pagination offset.",
        },
      },
      additionalProperties: false,
    },
  },
  {
    name: "get_ai_outcomes",
    title: "Get AI Outcomes",
    description:
      "Read 12-week AI Results metrics (pages avoided, verified fixes, confirmed root causes, PR verdicts), or drill into one part and outcome.",
    readOnly: true,
    idempotent: true,
    operation: OneUptimeOperation.Read,
    domainToolsets: ["closed-loop", "sre"],
    inputSchema: {
      type: "object",
      properties: {
        part: {
          type: "string",
          enum: [...AI_OUTCOMES_PARTS],
          description: "Drill-down category.",
        },
        outcome: {
          type: "string",
          description: "Outcome key within part.",
        },
        limit: {
          type: "number",
          minimum: 1,
          maximum: MAX_LIST_LIMIT,
          description: "Max drill-down records.",
        },
        skip: {
          type: "number",
          minimum: 0,
          maximum: MAX_LIST_SKIP,
          description: "Pagination offset.",
        },
      },
      additionalProperties: false,
    },
  },
  {
    name: "get_pull_request_production_verdict",
    title: "Get Pull Request Production Verdict",
    description:
      "Poll live production verification status (NotStarted, WaitingForDeploy, Watching, Verified, Regressed, Unverifiable), deploy details, and verdict summary for a tracked pull request.",
    readOnly: true,
    idempotent: true,
    operation: OneUptimeOperation.Read,
    domainToolsets: ["closed-loop", "sre"],
    inputSchema: {
      type: "object",
      properties: {
        pullRequestId: { type: "string", description: "Tracked PR UUID." },
        pullRequestUrl: {
          type: "string",
          description: "GitHub/GitLab/Forgejo PR URL.",
        },
        codeRepositoryId: {
          type: "string",
          description: "CodeRepository UUID.",
        },
        pullRequestNumber: {
          type: "number",
          minimum: 1,
          description: "PR number.",
        },
      },
      additionalProperties: false,
    },
  },

  // Write tools
  {
    name: "record_deployment",
    title: "Record Deployment",
    description:
      "Record a deployment or change event marker in OneUptime for deploy regression and incident correlation.",
    readOnly: false,
    openWorld: false,
    operation: OneUptimeOperation.Create,
    domainToolsets: ["closed-loop", "telemetry"],
    inputSchema: {
      type: "object",
      properties: {
        title: {
          type: "string",
          maxLength: 500,
          description: "Change title (defaults from version).",
        },
        eventType: {
          type: "string",
          enum: [...ALLOWED_RECORD_CHANGE_EVENT_TYPES],
        },
        serviceId: { type: "string", description: "Service UUID." },
        serviceName: { type: "string", description: "Service name." },
        version: { type: "string", description: "Deployed version." },
        previousVersion: { type: "string", description: "Previous version." },
        commitSha: { type: "string", description: "Git commit SHA." },
        branch: { type: "string", description: "Git branch." },
        repositoryUrl: { type: "string", description: "Repository URL." },
        pullRequest: { type: "string", description: "PR number or URL." },
        environment: { type: "string", description: "Target environment." },
        description: {
          type: "string",
          maxLength: 5000,
          description: "Release notes or summary.",
        },
        time: { type: "string", description: "ISO 8601 time (default now)." },
        attributes: {
          type: "object",
          description: "Extra tags (oneuptime.* ignored).",
          additionalProperties: {
            anyOf: [
              { type: "string" },
              { type: "number" },
              { type: "boolean" },
            ],
          },
        },
      },
      additionalProperties: false,
    },
  },
  {
    name: "trigger_runbook",
    title: "Trigger Runbook",
    description:
      "Start a Runbook execution in this project, optionally linked to an incident, alert, or maintenance event, with optional JSON inputs.",
    readOnly: false,
    openWorld: true,
    operation: OneUptimeOperation.Create,
    domainToolsets: ["closed-loop", "workflows"],
    inputSchema: {
      type: "object",
      properties: {
        runbookId: { type: "string", description: "Runbook UUID." },
        incidentId: { type: "string", description: "Incident UUID." },
        alertId: { type: "string", description: "Alert UUID." },
        scheduledMaintenanceId: {
          type: "string",
          description: "Maintenance UUID.",
        },
        inputs: {
          type: "object",
          description: "JSON inputs for runbook steps.",
          additionalProperties: true,
        },
      },
      required: ["runbookId"],
      additionalProperties: false,
    },
  },
  {
    name: "trigger_workflow",
    title: "Trigger Workflow",
    description:
      "Schedule an immediate Workflow execution in this project with optional trigger data and dry-run mode.",
    readOnly: false,
    openWorld: true,
    operation: OneUptimeOperation.Create,
    domainToolsets: ["closed-loop", "workflows"],
    inputSchema: {
      type: "object",
      properties: {
        workflowId: { type: "string", description: "Workflow UUID." },
        data: {
          type: "object",
          description: "Trigger payload values.",
          additionalProperties: true,
        },
        isDryRun: { type: "boolean", description: "Dry run without writes." },
        failOnUnresolvedReferences: {
          type: "boolean",
          description: "Fail on unresolved refs.",
        },
      },
      required: ["workflowId"],
      additionalProperties: false,
    },
  },
  {
    name: "confirm_or_dismiss_insight",
    title: "Confirm or Dismiss AI Insight",
    description:
      "Record a Confirmed or Dismissed verdict on an AI Insight. Dismissing closes the insight; confirming a dismissed insight reopens it.",
    readOnly: false,
    openWorld: false,
    idempotent: true,
    operation: OneUptimeOperation.Update,
    domainToolsets: ["closed-loop"],
    inputSchema: {
      type: "object",
      properties: {
        insightId: { type: "string", description: "AIInsight UUID." },
        verdict: {
          type: "string",
          enum: Object.values(AIInsightHumanVerdict),
        },
      },
      required: ["insightId", "verdict"],
      additionalProperties: false,
    },
  },
  {
    name: "start_code_task",
    title: "Start Code Task",
    description:
      "Start an AI Code Task in a connected repository to investigate or fix code and open a pull request. Checks CodeTaskAccess and Project.enableAi.",
    readOnly: false,
    openWorld: true,
    operation: OneUptimeOperation.Create,
    domainToolsets: ["closed-loop"],
    inputSchema: {
      type: "object",
      properties: {
        repositoryId: { type: "string", description: "CodeRepository UUID." },
        message: {
          type: "string",
          minLength: 1,
          description: "Instructions for the AI agent.",
        },
        baseBranch: {
          type: "string",
          description: "Optional base branch name.",
        },
        incidentId: {
          type: "string",
          description: "Incident UUID context.",
        },
        alertId: { type: "string", description: "Alert UUID context." },
        aiInsightId: {
          type: "string",
          description: "AIInsight UUID context.",
        },
      },
      required: ["repositoryId", "message"],
      additionalProperties: false,
    },
  },
  {
    name: "watch_pull_request_in_production",
    title: "Watch Pull Request in Production",
    description:
      "Register any GitHub/GitLab/Forgejo pull request for automated post-deploy production verification (exception, p99 latency, recurrence, telemetry, profile, log, metric, or deploy guardrails) and optional PR verdict comments.",
    readOnly: false,
    openWorld: true,
    idempotent: true,
    operation: OneUptimeOperation.Create,
    domainToolsets: ["closed-loop"],
    inputSchema: {
      type: "object",
      properties: {
        pullRequestUrl: {
          type: "string",
          description: "GitHub/GitLab/Forgejo PR URL.",
        },
        codeRepositoryId: {
          type: "string",
          description: "CodeRepository UUID.",
        },
        pullRequestNumber: {
          type: "number",
          minimum: 1,
          description: "PR number.",
        },
        checkType: {
          type: "string",
          enum: Object.values(ExternalPullRequestCheckType),
        },
        exceptionId: {
          type: "string",
          description: "TelemetryException UUID.",
        },
        exceptionFingerprint: { type: "string" },
        serviceId: { type: "string", description: "Service UUID." },
        spanName: { type: "string", description: "Span/operation name." },
        incidentId: { type: "string", description: "Incident UUID." },
        alertId: { type: "string", description: "Alert UUID." },
        monitorIds: {
          type: "array",
          items: { type: "string" },
          description: "Monitor UUIDs.",
        },
        insightId: { type: "string", description: "AIInsight UUID." },
        profileFunction: { type: "string" },
        profileFileName: { type: "string" },
        profileType: { type: "string" },
        logKind: {
          type: "string",
          enum: Object.values(LogPatternFixKind),
        },
        logPattern: { type: "string" },
        logSearchText: { type: "string" },
        metricKind: {
          type: "string",
          enum: Object.values(MetricHealthFixKind),
        },
        metricName: { type: "string" },
        attributeKey: { type: "string" },
        namePattern: { type: "string" },
        telemetrySignals: {
          type: "array",
          items: {
            type: "string",
            enum: Object.values(TelemetryFixSignal),
          },
        },
        telemetryCandidates: {
          type: "array",
          items: { type: "string" },
        },
        title: { type: "string", maxLength: 100 },
        mergeCommitSha: { type: "string" },
        postVerdictComment: { type: "boolean" },
        guardrailWatchHours: { type: "number", minimum: 1, maximum: 168 },
        source: { type: "string", maxLength: 100 },
      },
      additionalProperties: false,
    },
  },
];

const CLOSED_LOOP_SPEC_BY_NAME: ReadonlyMap<string, ClosedLoopToolSpec> =
  new Map<string, ClosedLoopToolSpec>(
    CLOSED_LOOP_TOOL_SPECS.map(
      (spec: ClosedLoopToolSpec): [string, ClosedLoopToolSpec] => {
        return [spec.name, spec];
      },
    ),
  );

export const CLOSED_LOOP_READ_TOOL_NAMES: ReadonlyArray<string> =
  CLOSED_LOOP_TOOL_SPECS.filter((spec: ClosedLoopToolSpec): boolean => {
    return spec.readOnly;
  }).map((spec: ClosedLoopToolSpec): string => {
    return spec.name;
  });

export const CLOSED_LOOP_WRITE_TOOL_NAMES: ReadonlyArray<string> =
  CLOSED_LOOP_TOOL_SPECS.filter((spec: ClosedLoopToolSpec): boolean => {
    return !spec.readOnly;
  }).map((spec: ClosedLoopToolSpec): string => {
    return spec.name;
  });

/**
 * Every tool name belonging to the `closed-loop` (alias `ai`) toolset,
 * including `get_ai_investigation` (owned by `SreIntelligenceTools`).
 */
export const CLOSED_LOOP_TOOLSET_TOOL_NAMES: ReadonlyArray<string> = [
  ...SHARED_CLOSED_LOOP_READ_TOOL_NAMES,
  ...CLOSED_LOOP_TOOL_SPECS.map((spec: ClosedLoopToolSpec): string => {
    return spec.name;
  }),
];

export function isClosedLoopTool(toolName: string): boolean {
  return CLOSED_LOOP_SPEC_BY_NAME.has(toolName);
}

export function isReadOnlyClosedLoopTool(toolName: string): boolean {
  return CLOSED_LOOP_SPEC_BY_NAME.get(toolName)?.readOnly === true;
}

export function isWriteClosedLoopTool(toolName: string): boolean {
  const spec: ClosedLoopToolSpec | undefined =
    CLOSED_LOOP_SPEC_BY_NAME.get(toolName);
  return Boolean(spec && !spec.readOnly);
}

export function getClosedLoopToolsForDomainToolset(
  toolsetName: string,
): ReadonlyArray<string> {
  const own: Array<string> = CLOSED_LOOP_TOOL_SPECS.filter(
    (spec: ClosedLoopToolSpec): boolean => {
      return spec.domainToolsets.includes(toolsetName);
    },
  ).map((spec: ClosedLoopToolSpec): string => {
    return spec.name;
  });

  if (toolsetName === "closed-loop") {
    return [...SHARED_CLOSED_LOOP_READ_TOOL_NAMES, ...own];
  }

  return own;
}

let cachedClosedLoopTools: Array<McpToolInfo> | null = null;

/**
 * Generate MCP tool definitions for all Closed-Loop AI SRE & Automation tools.
 * Uses `tableName: "ClosedLoop"` and `apiPath: ""` so CRUD model generators
 * and AlwaysAsk table checks never confuse these curated tools with raw table
 * CRUD endpoints.
 */
export function generateClosedLoopTools(): McpToolInfo[] {
  if (cachedClosedLoopTools) {
    return cachedClosedLoopTools;
  }

  cachedClosedLoopTools = CLOSED_LOOP_TOOL_SPECS.map(
    (spec: ClosedLoopToolSpec): McpToolInfo => {
      return {
        name: spec.name,
        title: spec.title,
        description: spec.description,
        inputSchema: spec.inputSchema,
        annotations: spec.readOnly
          ? readOnlyToolAnnotations({ idempotent: spec.idempotent })
          : writeToolAnnotations({
              idempotent: spec.idempotent,
              openWorld: spec.openWorld,
            }),
        modelName: "ClosedLoop",
        operation: spec.operation,
        modelType: ModelType.Database,
        singularName: spec.title,
        pluralName: spec.title,
        tableName: "ClosedLoop",
        apiPath: "",
      };
    },
  );

  return cachedClosedLoopTools;
}

function resolveDashboardBaseUrl(override?: string | undefined): string | null {
  const candidate: string = (
    override !== undefined ? override : DashboardClientUrl?.toString() || ""
  )
    .trim()
    .replace(/\/+$/, "");

  return candidate || null;
}

function buildDashboardUrl(data: {
  projectId: ObjectID;
  subPath: string;
  dashboardBaseUrl?: string | undefined;
}): string | undefined {
  const base: string | null = resolveDashboardBaseUrl(data.dashboardBaseUrl);
  if (!base) {
    return undefined;
  }
  const pid: string = encodeURIComponent(data.projectId.toString());
  const cleanSubPath: string = data.subPath.replace(/^\/+/, "");
  return `${base}/${pid}/${cleanSubPath}`;
}

function redactText(
  raw: string | undefined | null,
  maxLength?: number | undefined,
): { text: string; count: number; truncated: boolean } {
  if (!raw) {
    return { text: "", count: 0, truncated: false };
  }

  const redacted: { text: string; count: number } =
    ToolResultSerializer.redactAndOmitEmbeddedData(raw);

  if (maxLength && redacted.text.length > maxLength) {
    return {
      text: `${redacted.text.slice(0, maxLength - 1).trimEnd()}…`,
      count: redacted.count,
      truncated: true,
    };
  }

  return { text: redacted.text, count: redacted.count, truncated: false };
}

function redactOptionalJson(
  value: JSONObject | undefined | null,
  maxLength: number = MAX_PLAN_JSON_LENGTH,
): { value: JSONValue | undefined; count: number; truncated: boolean } {
  if (!value || typeof value !== "object") {
    return { value: undefined, count: 0, truncated: false };
  }

  let serialized: string;
  try {
    serialized = JSON.stringify(value);
  } catch {
    return { value: undefined, count: 0, truncated: false };
  }

  const pass: { text: string; count: number } =
    ToolResultSerializer.redactAndOmitEmbeddedData(serialized);

  if (pass.text.length > maxLength) {
    return {
      value: `${pass.text.slice(0, maxLength - 1).trimEnd()}…`,
      count: pass.count,
      truncated: true,
    };
  }

  try {
    return {
      value: JSON.parse(pass.text) as JSONValue,
      count: pass.count,
      truncated: false,
    };
  } catch {
    return { value: pass.text, count: pass.count, truncated: false };
  }
}

function toIsoString(date: Date | string | undefined | null): string | null {
  if (!date) {
    return null;
  }
  const parsed: Date = date instanceof Date ? date : new Date(date);
  return Number.isNaN(parsed.getTime()) ? null : parsed.toISOString();
}

function readOptionalUuid(
  args: Record<string, unknown>,
  key: string,
): ObjectID | undefined {
  const raw: unknown = args[key];
  if (raw === undefined || raw === null || raw === "") {
    return undefined;
  }
  if (typeof raw !== "string" || !ObjectID.isValidUUID(raw.trim())) {
    throw new OneUptimeApiError(
      `'${key}' must be a valid UUID like "550e8400-e29b-41d4-a716-446655440000".`,
      400,
    );
  }
  return new ObjectID(raw.trim());
}

function readRequiredUuid(
  args: Record<string, unknown>,
  key: string,
): ObjectID {
  const parsed: ObjectID | undefined = readOptionalUuid(args, key);
  if (!parsed) {
    throw new OneUptimeApiError(`'${key}' is required.`, 400);
  }
  return parsed;
}

function readBoundedInt(
  raw: unknown,
  options: { defaultValue: number; min: number; max: number },
): number {
  if (raw === undefined || raw === null) {
    return options.defaultValue;
  }
  if (typeof raw !== "number" || !Number.isFinite(raw)) {
    throw new OneUptimeApiError(
      "Numeric pagination parameter is invalid.",
      400,
    );
  }
  return Math.max(options.min, Math.min(options.max, Math.floor(raw)));
}

function readOptionalEnum<T extends string>(
  args: Record<string, unknown>,
  key: string,
  allowed: ReadonlyArray<T>,
): T | undefined {
  const raw: unknown = args[key];
  if (raw === undefined || raw === null || raw === "") {
    return undefined;
  }
  if (typeof raw !== "string") {
    throw new OneUptimeApiError(
      `'${key}' must be one of: ${allowed.join(", ")}.`,
      400,
    );
  }
  const match: T | undefined = allowed.find((candidate: T): boolean => {
    return candidate.toLowerCase() === raw.trim().toLowerCase();
  });
  if (!match) {
    throw new OneUptimeApiError(
      `Invalid '${key}': "${raw}". Expected one of: ${allowed.join(", ")}.`,
      400,
    );
  }
  return match;
}

function readOptionalString(
  args: Record<string, unknown>,
  key: string,
): string | undefined {
  const raw: unknown = args[key];
  if (raw === undefined || raw === null) {
    return undefined;
  }
  if (typeof raw !== "string") {
    throw new OneUptimeApiError(`'${key}' must be a string.`, 400);
  }
  const trimmed: string = raw.trim();
  return trimmed.length > 0 ? trimmed : undefined;
}

function assertAllowedKeys(
  spec: ClosedLoopToolSpec,
  args: Record<string, unknown>,
): void {
  const allowed: Set<string> = new Set<string>(
    Object.keys(spec.inputSchema.properties || {}),
  );
  const unknown: Array<string> = Object.keys(args).filter(
    (key: string): boolean => {
      return !allowed.has(key);
    },
  );
  if (unknown.length > 0) {
    throw new OneUptimeApiError(
      `Unexpected argument(s) for '${spec.name}': ${unknown.join(", ")}.`,
      400,
    );
  }
}

function mapErrorToApiError(error: unknown): OneUptimeApiError {
  if (error instanceof OneUptimeApiError) {
    return error;
  }

  const rawMessage: string =
    error instanceof Error && error.message
      ? error.message
      : "Closed-loop tool execution failed.";
  const safeMessage: string =
    ToolResultSerializer.redactAndOmitEmbeddedData(rawMessage).text;

  if (error instanceof NotAuthorizedException) {
    return new OneUptimeApiError(safeMessage, 403);
  }
  if (error instanceof NotFoundException) {
    return new OneUptimeApiError(safeMessage, 404);
  }
  if (error instanceof PaymentRequiredException) {
    return new OneUptimeApiError(safeMessage, 402);
  }
  if (error instanceof PayloadTooLargeException) {
    return new OneUptimeApiError(safeMessage, 413);
  }
  if (
    error instanceof ProjectBlockedException ||
    error instanceof ProductSwitchedOffException
  ) {
    return new OneUptimeApiError(safeMessage, 403);
  }
  if (
    error instanceof BadDataException ||
    error instanceof BadRequestException ||
    error instanceof AiRunRefusalException
  ) {
    const code: number =
      error instanceof Exception && typeof error.code === "number"
        ? error.code
        : 400;
    return new OneUptimeApiError(safeMessage, code);
  }
  if (error instanceof Exception && typeof error.code === "number") {
    return new OneUptimeApiError(safeMessage, error.code);
  }

  return new OneUptimeApiError(safeMessage, 500);
}

/**
 * Verify that an execution context is strictly single-tenant, non-root, and
 * non-master-admin, and for read mode enforces `isReadOnlyCredential`.
 */
export function assertScopedClosedLoopContext(
  ctx: ClosedLoopToolContext,
  mode: ClosedLoopAccessMode,
): void {
  if (ctx.props.isRoot || ctx.props.isMasterAdmin) {
    throw new OneUptimeApiError(
      "Closed-loop MCP tools cannot execute with root or master-admin privileges.",
      403,
    );
  }

  if (ctx.props.isMultiTenantRequest) {
    throw new OneUptimeApiError(
      "Closed-loop MCP tools must be scoped to a single project.",
      403,
    );
  }

  if (
    !ctx.projectId ||
    !ctx.props.tenantId ||
    ctx.props.tenantId.toString() !== ctx.projectId.toString()
  ) {
    throw new OneUptimeApiError(
      "Closed-loop MCP tools require a valid single-project tenant scope.",
      403,
    );
  }

  if (mode === "read" && ctx.props.isReadOnlyCredential !== true) {
    throw new OneUptimeApiError(
      "Read-only closed-loop MCP tools require a read-only credential context.",
      403,
    );
  }

  if (mode === "write" && ctx.props.isReadOnlyCredential === true) {
    throw new OneUptimeApiError(
      "This connection was authorized as read-only, and this tool makes changes.",
      403,
    );
  }
}

/**
 * Resolve an authenticated MCP credential (OAuth principal or project API key)
 * into a strictly single-project, non-root `ClosedLoopToolContext` carrying
 * fresh RBAC permissions and team memberships.
 */
export async function resolveClosedLoopContext(
  credentialInput: McpCredentialInput,
  mode: ClosedLoopAccessMode,
): Promise<ClosedLoopToolContext> {
  const credential: McpCredential = McpCredentialUtil.from(credentialInput);

  if (credential.type === McpCredentialType.None) {
    throw new OneUptimeApiError(
      "API key or OAuth sign-in is required to run closed-loop MCP tools.",
      401,
    );
  }

  if (mode === "write" && !McpCredentialUtil.canWrite(credential)) {
    throw new OneUptimeApiError(
      "This connection was authorized as read-only, and this tool makes changes. The user must authorize read and write access to use it.",
      403,
    );
  }

  if (credential.type === McpCredentialType.OAuth) {
    const projectId: ObjectID | undefined =
      credential.principal.grant.projectId;
    const userId: ObjectID | undefined = credential.principal.user.id;

    if (!projectId || !userId) {
      throw new OneUptimeApiError(
        "The OAuth sign-in is missing project or user context.",
        401,
      );
    }

    if (await UserService.isUserBlocked(userId)) {
      throw new OneUptimeApiError("Your user account has been blocked.", 401);
    }

    if (await ProjectService.isProjectBlocked(projectId)) {
      throw new OneUptimeApiError("This project has been blocked.", 403);
    }

    const userGlobalAccessPermissionPromise: Promise<UserGlobalAccessPermission | null> =
      AccessTokenService.getUserGlobalAccessPermission(userId);

    const [
      userGlobalAccessPermission,
      userTenantAccessPermission,
      userTeamIds,
    ]: [
      UserGlobalAccessPermission | null,
      UserTenantAccessPermission | null,
      Array<ObjectID>,
    ] = await Promise.all([
      userGlobalAccessPermissionPromise,
      AccessTokenService.getUserTenantAccessPermission(userId, projectId, {
        userGlobalAccessPermission: userGlobalAccessPermissionPromise,
      }),
      TeamMemberService.getTeamIdsForUser(userId, projectId),
    ]);

    if (!userTenantAccessPermission) {
      throw new OneUptimeApiError(
        "You are no longer a member of the project this MCP client is connected to.",
        401,
      );
    }

    const rawProps: DatabaseCommonInteractionProps = {
      tenantId: projectId,
      userId,
      userType: UserType.User,
      isMasterAdmin: false,
      isReadOnlyCredential: mode === "read",
      userTeamIds,
      ...(userGlobalAccessPermission
        ? {
            userGlobalAccessPermission: {
              ...userGlobalAccessPermission,
              projectIds: [projectId],
            },
          }
        : {}),
      userTenantAccessPermission: {
        [projectId.toString()]: userTenantAccessPermission,
      },
      ...(credential.principal.grant.id
        ? { mcpOAuthGrantId: credential.principal.grant.id }
        : {}),
      ...(credential.principal.grant.name
        ? { mcpClientName: credential.principal.grant.name }
        : {}),
    };

    const props: DatabaseCommonInteractionProps =
      await CallerPlan.withPlan(rawProps);

    return {
      projectId,
      props,
    };
  }

  // Project API key credential
  const rawKey: string = credential.apiKey.trim();
  if (!ObjectID.isValidUUID(rawKey)) {
    throw new OneUptimeApiError("Invalid API Key.", 401);
  }

  const apiKeyRow: ResolvedApiKey | null = await ApiKeyService.findApiKey(
    new ObjectID(rawKey),
  );

  if (!apiKeyRow || !apiKeyRow.projectId) {
    throw new OneUptimeApiError("Invalid API Key.", 401);
  }

  if (await ProjectService.isProjectBlocked(apiKeyRow.projectId)) {
    throw new OneUptimeApiError("This project has been blocked.", 403);
  }

  const planRefusal: PaymentRequiredException | null =
    await PlanCutoffCredentialAccess.getRefusal({
      projectId: apiKeyRow.projectId,
      credential: PlanCutoffCredential.ApiKey,
    });

  if (planRefusal) {
    throw new OneUptimeApiError(planRefusal.message, 402);
  }

  const projectId: ObjectID = apiKeyRow.projectId;
  const [userGlobalAccessPermission, userTenantAccessPermission]: [
    UserGlobalAccessPermission,
    UserTenantAccessPermission | null,
  ] = await Promise.all([
    APIKeyAccessPermission.getDefaultApiGlobalPermission(projectId),
    APIKeyAccessPermission.getApiTenantAccessPermission(
      projectId,
      apiKeyRow.id,
    ),
  ]);

  if (!userTenantAccessPermission) {
    throw new OneUptimeApiError(
      "This API key has no permissions in its project.",
      403,
    );
  }

  void ApiKeyService.markUsed(apiKeyRow.id);

  const rawProps: DatabaseCommonInteractionProps = {
    tenantId: projectId,
    userType: UserType.API,
    apiKeyId: apiKeyRow.id,
    ...(apiKeyRow.name ? { apiKeyName: apiKeyRow.name } : {}),
    isMasterAdmin: false,
    isReadOnlyCredential: mode === "read",
    userGlobalAccessPermission,
    userTenantAccessPermission: {
      [projectId.toString()]: userTenantAccessPermission,
    },
  };

  const props: DatabaseCommonInteractionProps =
    await CallerPlan.withPlan(rawProps);

  return {
    projectId,
    props,
  };
}

/*
 * ---------------------------------------------------------------------------
 * Read Tool Handlers
 * ---------------------------------------------------------------------------
 */

async function handleListAiInsights(
  args: Record<string, unknown>,
  ctx: ClosedLoopToolContext,
  dashboardBaseUrl?: string | undefined,
): Promise<JSONObject> {
  const insightId: ObjectID | undefined = readOptionalUuid(args, "insightId");
  const status: AIInsightStatus | undefined = readOptionalEnum(
    args,
    "status",
    Object.values(AIInsightStatus),
  );
  const severity: AIInsightSeverity | undefined = readOptionalEnum(
    args,
    "severity",
    Object.values(AIInsightSeverity),
  );
  const insightType: AIInsightType | undefined = readOptionalEnum(
    args,
    "insightType",
    Object.values(AIInsightType),
  );
  const humanVerdict: AIInsightHumanVerdict | undefined = readOptionalEnum(
    args,
    "humanVerdict",
    Object.values(AIInsightHumanVerdict),
  );
  const serviceId: ObjectID | undefined = readOptionalUuid(args, "serviceId");
  const lookbackDays: number = readBoundedInt(args["lookbackDays"], {
    defaultValue: 30,
    min: 1,
    max: 90,
  });
  const limit: number = readBoundedInt(args["limit"], {
    defaultValue: DEFAULT_LIST_LIMIT,
    min: 1,
    max: MAX_LIST_LIMIT,
  });
  const skip: number = readBoundedInt(args["skip"], {
    defaultValue: 0,
    min: 0,
    max: MAX_LIST_SKIP,
  });

  const endTime: Date = OneUptimeDate.getCurrentDate();
  const startTime: Date = OneUptimeDate.getSomeDaysAgo(lookbackDays);

  let query: Query<AIInsight> = insightId
    ? {
        projectId: ctx.projectId,
        _id: insightId.toString(),
      }
    : {
        projectId: ctx.projectId,
        lastSeenAt: QueryHelper.inBetween(startTime, endTime),
      };

  if (status) {
    query.status = status;
  }
  if (severity) {
    query.severity = severity;
  }
  if (insightType) {
    query.insightType = insightType;
  }
  if (humanVerdict) {
    query.humanVerdict = humanVerdict;
  }
  if (serviceId) {
    query.telemetryServiceId = serviceId;
  }

  /*
   * Enforce AIRunOutputReadFilter on linked triage/fix AI runs in addition to
   * AIInsight's own RBAC and OwnedThrough(telemetryServiceId, Service) filter.
   */
  query = AIRunOutputReadFilter.applyToRunKey({
    query,
    props: ctx.props,
    modelType: AIInsight,
    column: "triageAiRunId",
  });
  query = AIRunOutputReadFilter.applyToRunKey({
    query,
    props: ctx.props,
    modelType: AIInsight,
    column: "fixAiRunId",
  });

  const [rows, count]: [Array<AIInsight>, PositiveNumber] = await Promise.all([
    AIInsightService.findBy({
      query,
      select: {
        _id: true,
        insightType: true,
        status: true,
        severity: true,
        classification: true,
        title: true,
        serviceName: true,
        telemetryServiceId: true,
        telemetryExceptionId: true,
        traceId: true,
        metricName: true,
        occurrenceCount: true,
        firstSeenAt: true,
        lastSeenAt: true,
        triageAiRunId: true,
        fixAiRunId: true,
        triageSummaryMarkdown: true,
        triageCompletedAt: true,
        humanVerdict: true,
        humanVerdictAt: true,
        ...(insightId ? { detailMarkdown: true, evidence: true } : {}),
      },
      sort: { lastSeenAt: SortOrder.Descending },
      limit: insightId ? 1 : limit,
      skip: insightId ? 0 : skip,
      props: ctx.props,
    }),
    AIInsightService.countBy({
      query,
      props: ctx.props,
    }),
  ]);

  let redactionCount: number = 0;
  let isTruncated: boolean = false;

  const insights: Array<JSONObject> = rows.map((row: AIInsight): JSONObject => {
    const id: string = row.id?.toString() || row._id?.toString() || "";
    const titleRedacted: { text: string; count: number; truncated: boolean } =
      redactText(row.title);
    const serviceRedacted: {
      text: string;
      count: number;
      truncated: boolean;
    } = redactText(row.serviceName);
    const metricRedacted: { text: string; count: number; truncated: boolean } =
      redactText(row.metricName);
    const triageRedacted: { text: string; count: number; truncated: boolean } =
      redactText(
        row.triageSummaryMarkdown,
        insightId ? MAX_MARKDOWN_FIELD_LENGTH : MAX_SUMMARY_SNIPPET_LENGTH,
      );

    redactionCount +=
      titleRedacted.count +
      serviceRedacted.count +
      metricRedacted.count +
      triageRedacted.count;
    if (triageRedacted.truncated) {
      isTruncated = true;
    }

    const item: JSONObject = {
      id,
      title: titleRedacted.text,
      insightType: row.insightType || null,
      status: row.status || null,
      severity: row.severity || null,
      classification: row.classification || null,
      humanVerdict: row.humanVerdict || null,
      humanVerdictAt: toIsoString(row.humanVerdictAt),
      serviceId: row.telemetryServiceId?.toString() || null,
      serviceName: serviceRedacted.text || null,
      telemetryExceptionId: row.telemetryExceptionId?.toString() || null,
      traceId: row.traceId || null,
      metricName: metricRedacted.text || null,
      occurrenceCount: row.occurrenceCount ?? 1,
      firstSeenAt: toIsoString(row.firstSeenAt),
      lastSeenAt: toIsoString(row.lastSeenAt),
      triageAiRunId: row.triageAiRunId?.toString() || null,
      fixAiRunId: row.fixAiRunId?.toString() || null,
      triageCompletedAt: toIsoString(row.triageCompletedAt),
      ...(triageRedacted.text ? { triageSummary: triageRedacted.text } : {}),
    };

    if (insightId) {
      const detailRedacted: {
        text: string;
        count: number;
        truncated: boolean;
      } = redactText(row.detailMarkdown, MAX_MARKDOWN_FIELD_LENGTH);
      redactionCount += detailRedacted.count;
      if (detailRedacted.truncated) {
        isTruncated = true;
      }
      if (detailRedacted.text) {
        item["detailMarkdown"] = detailRedacted.text;
      }

      const evidenceRedacted: {
        value: JSONValue | undefined;
        count: number;
        truncated: boolean;
      } = redactOptionalJson(row.evidence as unknown as JSONObject);
      redactionCount += evidenceRedacted.count;
      if (evidenceRedacted.truncated) {
        isTruncated = true;
      }
      if (evidenceRedacted.value !== undefined) {
        item["evidence"] = evidenceRedacted.value;
      }
    }

    const insightUrl: string | undefined = id
      ? buildDashboardUrl({
          projectId: ctx.projectId,
          subPath: `ai/insights/${encodeURIComponent(id)}`,
          dashboardBaseUrl,
        })
      : undefined;
    if (insightUrl) {
      item["url"] = insightUrl;
    }

    return item;
  });

  const totalCount: number = count.toNumber();
  const effectiveSkip: number = insightId ? 0 : skip;
  const effectiveLimit: number = insightId ? 1 : limit;
  const citationUrl: string | undefined = buildDashboardUrl({
    projectId: ctx.projectId,
    subPath: insightId
      ? `ai/insights/${encodeURIComponent(insightId.toString())}`
      : "ai/insights",
    dashboardBaseUrl,
  });

  return {
    success: true,
    tool: "list_ai_insights",
    returnedCount: insights.length,
    totalCount,
    skip: effectiveSkip,
    limit: effectiveLimit,
    hasMore: effectiveSkip + insights.length < totalCount,
    isTruncated,
    redactionCount,
    insights,
    citation: {
      label: insightId
        ? `AI Insight ${insightId.toString()}`
        : `AI Insights (${insights.length} of ${totalCount})`,
      ...(citationUrl ? { url: citationUrl } : {}),
    },
  };
}

async function handleListCodeTasks(
  args: Record<string, unknown>,
  ctx: ClosedLoopToolContext,
  dashboardBaseUrl?: string | undefined,
): Promise<JSONObject> {
  const repositoryId: ObjectID | undefined = readOptionalUuid(
    args,
    "repositoryId",
  );
  const filter: CodeTaskListFilter =
    readOptionalEnum(args, "filter", Object.values(CodeTaskListFilter)) ||
    CodeTaskListFilter.All;
  const search: string = CodeTaskListQuery.readSearch(args["search"]);
  const isProductionReviews: boolean =
    args["includeProductionReviews"] === true;
  const limit: number = readBoundedInt(args["limit"], {
    defaultValue: DEFAULT_LIST_LIMIT,
    min: 1,
    max: MAX_LIST_LIMIT,
  });
  const skip: number = readBoundedInt(args["skip"], {
    defaultValue: 0,
    min: 0,
    max: MAX_LIST_SKIP,
  });

  let codeRepositoryQuery: unknown = QueryHelper.isNull();
  let scopeRepositoryIds: Array<ObjectID> = [];
  let scopeIncludesNoRepository: boolean = true;

  if (repositoryId) {
    // Enforces CodeRepository read RBAC, labels, owned scope, and single-tenant projectId.
    await CodeTaskAccess.getReadableRepository({
      props: ctx.props,
      projectId: ctx.projectId,
      repositoryId,
    });
    codeRepositoryQuery = repositoryId;
    scopeRepositoryIds = [repositoryId];
    scopeIncludesNoRepository = false;
  } else {
    const readableRepoIds: Array<ObjectID> =
      await CodeTaskAccess.readReadableRepositoryIds({
        props: ctx.props,
        projectId: ctx.projectId,
      });

    scopeRepositoryIds = readableRepoIds;

    if (CodeTaskAccess.mayReadTasksWithoutRepository(ctx.props)) {
      codeRepositoryQuery = QueryHelper.anyOfIds(readableRepoIds, {
        orNull: true,
      });
    } else if (readableRepoIds.length > 0) {
      codeRepositoryQuery = QueryHelper.anyOfIds(readableRepoIds);
      scopeIncludesNoRepository = false;
    } else {
      const citationUrl: string | undefined = buildDashboardUrl({
        projectId: ctx.projectId,
        subPath: "code",
        dashboardBaseUrl,
      });
      return {
        success: true,
        tool: "list_code_tasks",
        returnedCount: 0,
        totalCount: 0,
        skip,
        limit,
        hasMore: false,
        redactionCount: 0,
        tasks: [],
        citation: {
          label: "Code Tasks (0)",
          ...(citationUrl ? { url: citationUrl } : {}),
        },
      };
    }
  }

  const baseQuery: JSONObject = AIRunOutputReadFilter.applyToRunRow(
    {
      projectId: ctx.projectId,
      runType: AIRunType.CodeFix,
      codeTaskId: QueryHelper.isNull(),
      codeRepositoryId: codeRepositoryQuery,
      codeFixTaskType: isProductionReviews
        ? CodeFixTaskType.GitHubPullRequestProductionReview
        : QueryHelper.notInOrNull(
            CodeFixTaskTypeHelper.getServerRunTaskTypes(),
          ),
    } as unknown as JSONObject,
    ctx.props,
  );

  const scope: CodeTaskListScopeFacts = {
    projectId: ctx.projectId,
    reader: ctx.props,
    repositoryIds: scopeRepositoryIds,
    includeWithoutRepository: scopeIncludesNoRepository,
    isProductionReviews,
    search,
  };

  const isFiltered: boolean =
    filter !== CodeTaskListFilter.All || Boolean(search);

  let tasks: Array<AIRun> = [];
  let totalCount: number = 0;

  if (isFiltered) {
    const [ids, counts]: [Array<string>, Record<CodeTaskListFilter, number>] =
      await Promise.all([
        CodeTaskListQuery.readPage({
          ...scope,
          filter,
          limit,
          skip,
        }),
        CodeTaskListQuery.readCounts(scope),
      ]);

    totalCount = counts[filter] ?? ids.length;

    if (ids.length > 0) {
      // Re-apply AIRunOutputReadFilter on the ID fetch for defense in depth.
      const rows: Array<AIRun> = await AIRunService.findBy({
        query: AIRunOutputReadFilter.applyToRunRow(
          {
            _id: QueryHelper.any(
              ids.map((id: string): ObjectID => {
                return new ObjectID(id);
              }),
            ),
            projectId: ctx.projectId,
            runType: AIRunType.CodeFix,
          },
          ctx.props,
        ) as never,
        select: CODE_TASK_TURN_SELECT,
        limit: ids.length,
        skip: 0,
        props: { isRoot: true },
      });

      const byId: Map<string, AIRun> = new Map<string, AIRun>();
      for (const row of rows) {
        if (row.id) {
          byId.set(row.id.toString().toLowerCase(), row);
        }
      }

      tasks = ids
        .map((id: string): AIRun | undefined => {
          return byId.get(id.toLowerCase());
        })
        .filter((row: AIRun | undefined): row is AIRun => {
          return Boolean(row);
        });
    }
  } else {
    const [page, count]: [Array<AIRun>, PositiveNumber] = await Promise.all([
      AIRunService.findBy({
        query: baseQuery as never,
        select: CODE_TASK_TURN_SELECT,
        sort: { createdAt: SortOrder.Descending },
        limit,
        skip,
        props: { isRoot: true },
      }),
      AIRunService.countBy({
        query: baseQuery as never,
        props: { isRoot: true },
      }),
    ]);
    tasks = page;
    totalCount = count.toNumber();
  }

  const summaries: Array<CodeTaskSummaryJSON> =
    await CodeTaskPresenter.summarize({
      projectId: ctx.projectId,
      tasks,
      props: ctx.props,
    });

  let redactionCount: number = 0;
  const serializedTasks: Array<JSONObject> = summaries.map(
    (summary: CodeTaskSummaryJSON): JSONObject => {
      const titlePass: { text: string; count: number; truncated: boolean } =
        redactText(summary.title);
      const replyPass: { text: string; count: number; truncated: boolean } =
        redactText(summary.latestReply, MAX_SUMMARY_SNIPPET_LENGTH);
      const prTitlePass: { text: string; count: number; truncated: boolean } =
        redactText(summary.pullRequest?.title);
      const originLabelPass: {
        text: string;
        count: number;
        truncated: boolean;
      } = redactText(summary.origin?.label);
      const errorPass: { text: string; count: number; truncated: boolean } =
        redactText(summary.errorMessage, MAX_SUMMARY_SNIPPET_LENGTH);

      redactionCount +=
        titlePass.count +
        replyPass.count +
        prTitlePass.count +
        originLabelPass.count +
        errorPass.count;

      const taskUrl: string | undefined = buildDashboardUrl({
        projectId: ctx.projectId,
        subPath: `code/task/${encodeURIComponent(summary.id)}`,
        dashboardBaseUrl,
      });

      return {
        id: summary.id,
        ...(summary.taskNumber !== undefined
          ? { taskNumber: summary.taskNumber }
          : {}),
        title: titlePass.text,
        recipe: summary.recipe,
        state: summary.state,
        isQueued: summary.isQueued,
        codeRepositoryId: summary.codeRepositoryId || null,
        turnCount: summary.turnCount,
        createdAt: summary.createdAt,
        lastActivityAt: summary.lastActivityAt,
        ...(replyPass.text ? { latestReply: replyPass.text } : {}),
        ...(errorPass.text ? { errorMessage: errorPass.text } : {}),
        ...(summary.pullRequest
          ? {
              pullRequest: {
                ...(summary.pullRequest.number !== undefined
                  ? { number: summary.pullRequest.number }
                  : {}),
                ...(prTitlePass.text ? { title: prTitlePass.text } : {}),
                ...(summary.pullRequest.url
                  ? { url: summary.pullRequest.url }
                  : {}),
                ...(summary.pullRequest.branch
                  ? { branch: summary.pullRequest.branch }
                  : {}),
                state: summary.pullRequest.state,
                ...(summary.pullRequest.production
                  ? {
                      production: summary.pullRequest
                        .production as unknown as JSONObject,
                    }
                  : {}),
              },
            }
          : {}),
        ...(summary.changes
          ? { changes: summary.changes as unknown as JSONObject }
          : {}),
        ...(summary.origin
          ? {
              origin: {
                type: summary.origin.type,
                ...(summary.origin.recordId
                  ? { recordId: summary.origin.recordId }
                  : {}),
                ...(originLabelPass.text
                  ? { label: originLabelPass.text }
                  : {}),
                ...(summary.origin.url ? { url: summary.origin.url } : {}),
                ...(summary.origin.insightType
                  ? { insightType: summary.origin.insightType }
                  : {}),
              },
            }
          : {}),
        ...(taskUrl ? { url: taskUrl } : {}),
      };
    },
  );

  const citationUrl: string | undefined = buildDashboardUrl({
    projectId: ctx.projectId,
    subPath: repositoryId
      ? `code/repository/${encodeURIComponent(repositoryId.toString())}`
      : "code",
    dashboardBaseUrl,
  });

  return {
    success: true,
    tool: "list_code_tasks",
    returnedCount: serializedTasks.length,
    totalCount,
    skip,
    limit,
    hasMore: skip + serializedTasks.length < totalCount,
    redactionCount,
    tasks: serializedTasks,
    citation: {
      label: `Code Tasks (${serializedTasks.length} of ${totalCount})`,
      ...(citationUrl ? { url: citationUrl } : {}),
    },
  };
}

async function handleListAutoRemediationSuggestions(
  args: Record<string, unknown>,
  ctx: ClosedLoopToolContext,
  dashboardBaseUrl?: string | undefined,
): Promise<JSONObject> {
  const incidentId: ObjectID | undefined = readOptionalUuid(args, "incidentId");
  const alertId: ObjectID | undefined = readOptionalUuid(args, "alertId");
  const status: AutoRemediationSuggestionStatus | undefined = readOptionalEnum(
    args,
    "status",
    Object.values(AutoRemediationSuggestionStatus),
  );
  const verificationStatus: AutoRemediationVerificationStatus | undefined =
    readOptionalEnum(
      args,
      "verificationStatus",
      Object.values(AutoRemediationVerificationStatus),
    );
  const limit: number = readBoundedInt(args["limit"], {
    defaultValue: DEFAULT_LIST_LIMIT,
    min: 1,
    max: MAX_LIST_LIMIT,
  });
  const skip: number = readBoundedInt(args["skip"], {
    defaultValue: 0,
    min: 0,
    max: MAX_LIST_SKIP,
  });

  // Explicit subject visibility checks under the caller's own RBAC + privacy filters.
  if (incidentId) {
    const incident: Incident | null = await IncidentService.findOneBy({
      query: {
        _id: incidentId.toString(),
        projectId: ctx.projectId,
      },
      select: { _id: true },
      props: ctx.props,
    });
    if (!incident) {
      return {
        success: true,
        tool: "list_auto_remediation_suggestions",
        returnedCount: 0,
        totalCount: 0,
        skip,
        limit,
        hasMore: false,
        isTruncated: false,
        redactionCount: 0,
        suggestions: [],
        citation: {
          label: "Auto-Remediation Suggestions (0)",
        },
      };
    }
  }

  if (alertId) {
    const alert: Alert | null = await AlertService.findOneBy({
      query: {
        _id: alertId.toString(),
        projectId: ctx.projectId,
      },
      select: { _id: true },
      props: ctx.props,
    });
    if (!alert) {
      return {
        success: true,
        tool: "list_auto_remediation_suggestions",
        returnedCount: 0,
        totalCount: 0,
        skip,
        limit,
        hasMore: false,
        isTruncated: false,
        redactionCount: 0,
        suggestions: [],
        citation: {
          label: "Auto-Remediation Suggestions (0)",
        },
      };
    }
  }

  let query: Query<AutoRemediationSuggestion> = {
    projectId: ctx.projectId,
  };

  if (incidentId) {
    query.incidentId = incidentId;
  }
  if (alertId) {
    query.alertId = alertId;
  }
  if (status) {
    query.status = status;
  }
  if (verificationStatus) {
    query.verificationStatus = verificationStatus;
  }

  /*
   * AutoRemediationSuggestionService enforces private incident/alert filters
   * on findBy/countBy under ctx.props; also apply AIRunOutputReadFilter on
   * aiRunId for defense in depth.
   */
  query = AIRunOutputReadFilter.applyToRunKey({
    query,
    props: ctx.props,
    modelType: AutoRemediationSuggestion,
    column: "aiRunId",
  });

  const [rows, count]: [Array<AutoRemediationSuggestion>, PositiveNumber] =
    await Promise.all([
      AutoRemediationSuggestionService.findBy({
        query,
        select: {
          _id: true,
          status: true,
          executionMode: true,
          suggestionType: true,
          verificationStatus: true,
          verificationCompletedAt: true,
          verificationNote: true,
          incidentId: true,
          alertId: true,
          runbookId: true,
          runbookNameSnapshot: true,
          savedAsRunbookId: true,
          ruleNameSnapshot: true,
          kubernetesClusterId: true,
          resourceType: true,
          resourceId: true,
          aiRunId: true,
          runbookExecutionId: true,
          rationaleMarkdown: true,
          commandPlan: true,
          mcpToolCallPlan: true,
          approvedAt: true,
          dismissedAt: true,
          createdAt: true,
        },
        sort: { createdAt: SortOrder.Descending },
        limit,
        skip,
        props: ctx.props,
      }),
      AutoRemediationSuggestionService.countBy({
        query,
        props: ctx.props,
      }),
    ]);

  let redactionCount: number = 0;
  let isTruncated: boolean = false;

  const suggestions: Array<JSONObject> = rows.map(
    (row: AutoRemediationSuggestion): JSONObject => {
      const id: string = row.id?.toString() || row._id?.toString() || "";
      const rationalePass: { text: string; count: number; truncated: boolean } =
        redactText(row.rationaleMarkdown, MAX_MARKDOWN_FIELD_LENGTH);
      const notePass: { text: string; count: number; truncated: boolean } =
        redactText(row.verificationNote, MAX_SUMMARY_SNIPPET_LENGTH);
      const ruleNamePass: { text: string; count: number; truncated: boolean } =
        redactText(row.ruleNameSnapshot);
      const runbookNamePass: {
        text: string;
        count: number;
        truncated: boolean;
      } = redactText(row.runbookNameSnapshot);
      const commandPlanPass: {
        value: JSONValue | undefined;
        count: number;
        truncated: boolean;
      } = redactOptionalJson(row.commandPlan);
      const mcpPlanPass: {
        value: JSONValue | undefined;
        count: number;
        truncated: boolean;
      } = redactOptionalJson(row.mcpToolCallPlan);

      redactionCount +=
        rationalePass.count +
        notePass.count +
        ruleNamePass.count +
        runbookNamePass.count +
        commandPlanPass.count +
        mcpPlanPass.count;
      if (
        rationalePass.truncated ||
        notePass.truncated ||
        commandPlanPass.truncated ||
        mcpPlanPass.truncated
      ) {
        isTruncated = true;
      }

      const subjectUrl: string | undefined = row.incidentId
        ? buildDashboardUrl({
            projectId: ctx.projectId,
            subPath: `incidents/${encodeURIComponent(row.incidentId.toString())}`,
            dashboardBaseUrl,
          })
        : row.alertId
          ? buildDashboardUrl({
              projectId: ctx.projectId,
              subPath: `alerts/${encodeURIComponent(row.alertId.toString())}`,
              dashboardBaseUrl,
            })
          : undefined;

      return {
        id,
        status: row.status || null,
        executionMode: row.executionMode || null,
        suggestionType: row.suggestionType || null,
        verificationStatus: row.verificationStatus || null,
        verificationCompletedAt: toIsoString(row.verificationCompletedAt),
        ...(notePass.text ? { verificationNote: notePass.text } : {}),
        incidentId: row.incidentId?.toString() || null,
        alertId: row.alertId?.toString() || null,
        runbookId: row.runbookId?.toString() || null,
        runbookName: runbookNamePass.text || null,
        savedAsRunbookId: row.savedAsRunbookId?.toString() || null,
        ruleName: ruleNamePass.text || null,
        kubernetesClusterId: row.kubernetesClusterId?.toString() || null,
        resourceType: row.resourceType || null,
        resourceId: row.resourceId?.toString() || null,
        aiRunId: row.aiRunId?.toString() || null,
        runbookExecutionId: row.runbookExecutionId?.toString() || null,
        ...(rationalePass.text
          ? { rationaleMarkdown: rationalePass.text }
          : {}),
        ...(commandPlanPass.value !== undefined
          ? { commandPlan: commandPlanPass.value }
          : {}),
        ...(mcpPlanPass.value !== undefined
          ? { mcpToolCallPlan: mcpPlanPass.value }
          : {}),
        approvedAt: toIsoString(row.approvedAt),
        dismissedAt: toIsoString(row.dismissedAt),
        createdAt: toIsoString(row.createdAt),
        ...(subjectUrl ? { url: subjectUrl } : {}),
      };
    },
  );

  const totalCount: number = count.toNumber();
  const citationUrl: string | undefined = incidentId
    ? buildDashboardUrl({
        projectId: ctx.projectId,
        subPath: `incidents/${encodeURIComponent(incidentId.toString())}`,
        dashboardBaseUrl,
      })
    : alertId
      ? buildDashboardUrl({
          projectId: ctx.projectId,
          subPath: `alerts/${encodeURIComponent(alertId.toString())}`,
          dashboardBaseUrl,
        })
      : buildDashboardUrl({
          projectId: ctx.projectId,
          subPath: "ai",
          dashboardBaseUrl,
        });

  return {
    success: true,
    tool: "list_auto_remediation_suggestions",
    returnedCount: suggestions.length,
    totalCount,
    skip,
    limit,
    hasMore: skip + suggestions.length < totalCount,
    isTruncated,
    redactionCount,
    suggestions,
    citation: {
      label: `Auto-Remediation Suggestions (${suggestions.length} of ${totalCount})`,
      ...(citationUrl ? { url: citationUrl } : {}),
    },
  };
}

async function handleGetAiOutcomes(
  args: Record<string, unknown>,
  ctx: ClosedLoopToolContext,
  dashboardBaseUrl?: string | undefined,
): Promise<JSONObject> {
  const part: AiOutcomesPart | undefined = readOptionalEnum(
    args,
    "part",
    AI_OUTCOMES_PARTS,
  );
  const outcome: string | undefined = readOptionalString(args, "outcome");
  const citationUrl: string | undefined = buildDashboardUrl({
    projectId: ctx.projectId,
    subPath: "ai/results",
    dashboardBaseUrl,
  });

  if (part || outcome) {
    if (!part || !outcome) {
      throw new OneUptimeApiError(
        "Pass both 'part' and 'outcome' to drill into AI outcome records, or omit both for the 12-week summary.",
        400,
      );
    }

    if (!isAiOutcomesPartOutcome(part, outcome)) {
      throw new OneUptimeApiError(
        `Invalid outcome '${outcome}' for part '${part}'.`,
        400,
      );
    }

    const limit: number = readBoundedInt(args["limit"], {
      defaultValue: DEFAULT_LIST_LIMIT,
      min: 1,
      max: MAX_LIST_LIMIT,
    });
    const skip: number = readBoundedInt(args["skip"], {
      defaultValue: 0,
      min: 0,
      max: MAX_LIST_SKIP,
    });

    const recordsResult: AiOutcomesRecords = await AiOutcomesReader.readRecords(
      {
        projectId: ctx.projectId,
        props: ctx.props,
        part,
        outcome,
        skip,
        pageSize: limit,
      },
    );

    let redactionCount: number = 0;
    const safeRecords: Array<JSONObject> = recordsResult.records.map(
      (rec: AiOutcomesRecord): JSONObject => {
        const summaryPass: { text: string; count: number; truncated: boolean } =
          redactText(rec.summary);
        const subjectTitlePass: {
          text: string;
          count: number;
          truncated: boolean;
        } = redactText(rec.subject?.title);
        const prTitlePass: { text: string; count: number; truncated: boolean } =
          redactText(rec.pullRequestTitle);
        const runbookPass: { text: string; count: number; truncated: boolean } =
          redactText(rec.runbookName);
        const proposalPass: {
          text: string;
          count: number;
          truncated: boolean;
        } = redactText(rec.proposalTitle);
        const dsTitlePass: { text: string; count: number; truncated: boolean } =
          redactText(rec.dataSecurityIssue?.title);

        redactionCount +=
          summaryPass.count +
          subjectTitlePass.count +
          prTitlePass.count +
          runbookPass.count +
          proposalPass.count +
          dsTitlePass.count;

        return {
          ...rec,
          ...(rec.summary ? { summary: summaryPass.text } : {}),
          ...(rec.subject
            ? {
                subject: {
                  ...rec.subject,
                  ...(rec.subject.title
                    ? { title: subjectTitlePass.text }
                    : {}),
                },
              }
            : {}),
          ...(rec.pullRequestTitle
            ? { pullRequestTitle: prTitlePass.text }
            : {}),
          ...(rec.runbookName ? { runbookName: runbookPass.text } : {}),
          ...(rec.proposalTitle ? { proposalTitle: proposalPass.text } : {}),
          ...(rec.dataSecurityIssue
            ? {
                dataSecurityIssue: {
                  ...rec.dataSecurityIssue,
                  ...(rec.dataSecurityIssue.title
                    ? { title: dsTitlePass.text }
                    : {}),
                },
              }
            : {}),
        } as unknown as JSONObject;
      },
    );

    return {
      success: true,
      tool: "get_ai_outcomes",
      part: recordsResult.part,
      outcome: recordsResult.outcome,
      returnedCount: safeRecords.length,
      totalCount: recordsResult.total,
      nextSkip: recordsResult.nextSkip,
      redactionCount,
      records: safeRecords,
      citation: {
        label: `AI Outcomes: ${recordsResult.part}/${recordsResult.outcome} (${recordsResult.total})`,
        ...(citationUrl ? { url: citationUrl } : {}),
      },
    };
  }

  const outcomes: AiOutcomes = await AiOutcomesReader.read({
    projectId: ctx.projectId,
    props: ctx.props,
  });

  return {
    success: true,
    tool: "get_ai_outcomes",
    redactionCount: 0,
    outcomes: outcomes as unknown as JSONObject,
    citation: {
      label: "AI Outcomes (12-week summary)",
      ...(citationUrl ? { url: citationUrl } : {}),
    },
  };
}

/*
 * ---------------------------------------------------------------------------
 * Write Tool Handlers
 * ---------------------------------------------------------------------------
 */

async function handleRecordDeployment(
  args: Record<string, unknown>,
  ctx: ClosedLoopToolContext,
  dashboardBaseUrl?: string | undefined,
): Promise<JSONObject> {
  await ServerProducts.assertRecordTableIsOn(AnalyticsTableName.ChangeEvent);

  const eventType: string =
    readOptionalEnum(args, "eventType", ALLOWED_RECORD_CHANGE_EVENT_TYPES) ||
    ChangeEventType.Deployment;
  const serviceId: ObjectID | undefined = readOptionalUuid(args, "serviceId");
  const serviceNameArg: string | undefined = readOptionalString(
    args,
    "serviceName",
  );

  const entryInput: JSONObject = {
    eventType,
    ...(args["title"] !== undefined
      ? { title: args["title"] as JSONValue }
      : {}),
    ...(args["description"] !== undefined
      ? { description: args["description"] as JSONValue }
      : {}),
    ...(args["version"] !== undefined
      ? { version: args["version"] as JSONValue }
      : {}),
    ...(args["previousVersion"] !== undefined
      ? { previousVersion: args["previousVersion"] as JSONValue }
      : {}),
    ...(args["commitSha"] !== undefined
      ? { commitSha: args["commitSha"] as JSONValue }
      : {}),
    ...(args["branch"] !== undefined
      ? { branch: args["branch"] as JSONValue }
      : {}),
    ...(args["repositoryUrl"] !== undefined
      ? { repositoryUrl: args["repositoryUrl"] as JSONValue }
      : {}),
    ...(args["pullRequest"] !== undefined
      ? { pullRequest: args["pullRequest"] as JSONValue }
      : {}),
    ...(args["environment"] !== undefined
      ? { environment: args["environment"] as JSONValue }
      : {}),
    ...(args["time"] !== undefined ? { time: args["time"] as JSONValue } : {}),
    ...(args["attributes"] !== undefined
      ? { attributes: args["attributes"] as JSONValue }
      : {}),
  };

  const parsed: ParsedChangeEventEntry | null =
    parseChangeEventIngestEntry(entryInput);

  if (!parsed) {
    throw new OneUptimeApiError(
      "Provide a non-empty 'title' (or 'version' for a deployment event).",
      400,
    );
  }

  let resolvedService: Service | null = null;
  if (serviceId) {
    resolvedService = await ServiceService.findOneBy({
      query: {
        _id: serviceId.toString(),
        projectId: ctx.projectId,
      },
      select: { _id: true, name: true },
      props: ctx.props,
    });
    if (!resolvedService) {
      throw new NotFoundException(
        "Service not found (or you do not have access to it).",
      );
    }
  } else if (serviceNameArg) {
    resolvedService = await ServiceService.findOneBy({
      query: {
        name: serviceNameArg,
        projectId: ctx.projectId,
      },
      select: { _id: true, name: true },
      props: ctx.props,
    });
  }

  const now: Date = OneUptimeDate.getCurrentDate();
  let eventTime: Date = parsed.time || now;
  const attributes: Dictionary<string> = assignOwnValues<string>(
    {},
    parsed.attributes,
    {
      [ChangeEventAttribute.Source]: ChangeEventSource.Api,
    },
  );

  if (!resolvedService && serviceNameArg && !attributes["service.name"]) {
    attributes["service.name"] = serviceNameArg;
  }

  const ageInDays: number = OneUptimeDate.getWholeDaysOfTimeBetween(
    eventTime,
    now,
  );
  const futureSkewInMinutes: number =
    (eventTime.getTime() - now.getTime()) / (60 * 1000);

  if (
    Number.isNaN(eventTime.getTime()) ||
    ageInDays > MAX_CHANGE_EVENT_AGE_IN_DAYS ||
    futureSkewInMinutes > MAX_CHANGE_EVENT_FUTURE_SKEW_IN_MINUTES
  ) {
    attributes["oneuptime.original_time"] = String(parsed.time);
    eventTime = now;
  }

  const changeEvent: ChangeEvent = new ChangeEvent();
  changeEvent.id = ObjectID.generateTimeOrdered();
  changeEvent.projectId = ctx.projectId;
  if (resolvedService?.id) {
    changeEvent.primaryEntityId = resolvedService.id;
    changeEvent.primaryEntityType = ServiceType.OpenTelemetry;
  }
  changeEvent.time = eventTime;
  changeEvent.eventType = parsed.eventType;
  changeEvent.title = parsed.title;
  changeEvent.description = parsed.description;
  changeEvent.attributes = attributes as unknown as JSONObject;
  changeEvent.attributeKeys = Object.keys(attributes).sort();

  const created: ChangeEvent = await ChangeEventService.create({
    data: changeEvent,
    props: ctx.props,
  });

  const changeEventId: string =
    created.id?.toString() || changeEvent.id.toString();
  const titlePass: { text: string; count: number; truncated: boolean } =
    redactText(parsed.title);
  const citationUrl: string | undefined = resolvedService?.id
    ? buildDashboardUrl({
        projectId: ctx.projectId,
        subPath: `service/${encodeURIComponent(resolvedService.id.toString())}`,
        dashboardBaseUrl,
      })
    : buildDashboardUrl({
        projectId: ctx.projectId,
        subPath: "metrics",
        dashboardBaseUrl,
      });

  return {
    success: true,
    tool: "record_deployment",
    changeEventId,
    eventType: parsed.eventType,
    title: titlePass.text,
    time: eventTime.toISOString(),
    serviceId: resolvedService?.id?.toString() || null,
    serviceName: resolvedService?.name || serviceNameArg || null,
    serviceMatched: Boolean(resolvedService?.id),
    attributes: attributes as unknown as JSONObject,
    redactionCount: titlePass.count,
    citation: {
      label: `Recorded ${parsed.eventType}: ${titlePass.text}`,
      ...(citationUrl ? { url: citationUrl } : {}),
    },
  };
}

async function handleTriggerRunbook(
  args: Record<string, unknown>,
  ctx: ClosedLoopToolContext,
  dashboardBaseUrl?: string | undefined,
): Promise<JSONObject> {
  await ServerProducts.assertProductIsOn(ProductKey.Runbooks);

  const runbookId: ObjectID = readRequiredUuid(args, "runbookId");
  const incidentId: ObjectID | undefined = readOptionalUuid(args, "incidentId");
  const alertId: ObjectID | undefined = readOptionalUuid(args, "alertId");
  const scheduledMaintenanceId: ObjectID | undefined = readOptionalUuid(
    args,
    "scheduledMaintenanceId",
  );

  // Enforce Runbook execute RBAC before reading any project record.
  assertCanExecuteRunbooks(ctx.props, ctx.projectId);

  const runbook: Runbook | null = await RunbookService.findOneById({
    id: runbookId,
    select: RUNBOOK_START_SELECT,
    props: { isRoot: true },
  });

  if (
    !runbook ||
    !runbook._id ||
    runbook.projectId?.toString() !== ctx.projectId.toString()
  ) {
    throw new NotFoundException("Runbook not found.");
  }

  // Enforce label/owned scope and team blocks on runbook roles.
  await RunbookRunAccess.assertMayStart({
    databaseProps: ctx.props,
    projectId: ctx.projectId,
    runbookId,
  });

  if (runbook.isEnabled === false) {
    throw new BadDataException("Runbook is disabled.");
  }

  const stepExecutions: Array<RunbookStepExecutionState> =
    RunbookStarterClass.getStepExecutions(runbook.steps);

  if (stepExecutions.length === 0) {
    throw new BadDataException("Runbook has no steps to run.");
  }

  let validatedInputs: JSONObject | undefined = undefined;
  const rawInputs: unknown = args["inputs"];
  if (rawInputs !== undefined && rawInputs !== null) {
    const readInputs: RunbookInputsReadResult = readRunbookInputs(rawInputs);
    if (readInputs.isRefused) {
      if (readInputs.refusal === RunbookInputsRefusal.TooLarge) {
        throw new PayloadTooLargeException(RunbookWebhookMessages.bodyTooLarge);
      }
      if (readInputs.refusal === RunbookInputsRefusal.TooDeep) {
        throw new BadDataException(RunbookWebhookMessages.bodyTooDeep);
      }
      if (readInputs.refusal === RunbookInputsRefusal.NulCharacter) {
        throw new BadDataException(RunbookWebhookMessages.nulCharacter);
      }
      throw new BadDataException(RunbookWebhookMessages.bodyNotAnObject);
    }
    if (hasRunbookInputs(readInputs.inputs)) {
      validatedInputs = readInputs.inputs;
    }
  }

  /*
   * Verify any linked incident, alert, or maintenance event exists in this
   * project AND is readable under the caller's own RBAC + privacy boundaries.
   */
  let linkedIncident: Incident | null = null;
  let linkedAlert: Alert | null = null;

  if (incidentId) {
    linkedIncident = await IncidentService.findOneBy({
      query: {
        _id: incidentId.toString(),
        projectId: ctx.projectId,
      },
      select: { _id: true, projectId: true, isPrivate: true },
      props: ctx.props,
    });
    if (!linkedIncident) {
      throw new NotFoundException(
        "Incident not found (or you do not have access to it).",
      );
    }
  }

  if (alertId) {
    linkedAlert = await AlertService.findOneBy({
      query: {
        _id: alertId.toString(),
        projectId: ctx.projectId,
      },
      select: { _id: true, projectId: true, isPrivate: true },
      props: ctx.props,
    });
    if (!linkedAlert) {
      throw new NotFoundException(
        "Alert not found (or you do not have access to it).",
      );
    }
  }

  if (scheduledMaintenanceId) {
    const maintenance: ScheduledMaintenance | null =
      await ScheduledMaintenanceService.findOneBy({
        query: {
          _id: scheduledMaintenanceId.toString(),
          projectId: ctx.projectId,
        },
        select: { _id: true, projectId: true },
        props: ctx.props,
      });
    if (!maintenance) {
      throw new NotFoundException(
        "Scheduled Maintenance not found (or you do not have access to it).",
      );
    }
  }

  // Enforce private incident/alert owner/team runbook execution rules (#8913).
  await RunbookPrivateRecordAccess.assertMayStartFor({
    props: ctx.props,
    incidentId,
    alertId,
    readIncident: linkedIncident,
    readAlert: linkedAlert,
  });

  const execution: RunbookExecution = new RunbookExecution();
  execution.projectId = ctx.projectId;
  execution.runbookId = new ObjectID(runbook._id.toString());
  execution.runbookNameSnapshot = runbook.name || "Runbook";
  execution.status = RunbookExecutionStatus.Scheduled;
  execution.stepExecutions = stepExecutions as unknown as JSONArray;
  execution.triggerType = RunbookTriggerType.Manual;
  if (ctx.props.userId) {
    execution.triggeredByUserId = ctx.props.userId;
  }
  if (incidentId) {
    execution.incidentId = incidentId;
  }
  if (alertId) {
    execution.alertId = alertId;
  }
  if (scheduledMaintenanceId) {
    execution.scheduledMaintenanceId = scheduledMaintenanceId;
  }
  if (validatedInputs) {
    execution.inputs = validatedInputs;
  }

  const created: RunbookExecution = await RunbookExecutionService.create({
    data: execution,
    props: OnBehalfOfProps.get(ctx.props),
  });

  const executionId: ObjectID = new ObjectID(
    (created._id || created.id)!.toString(),
  );

  try {
    await QueueRunbook.addExecutionToQueue({
      runbookExecutionId: executionId,
    });
  } catch (enqueueError) {
    try {
      await RunbookExecutionService.updateOneById({
        id: executionId,
        data: {
          status: RunbookExecutionStatus.Failed,
          completedAt: OneUptimeDate.getCurrentDate(),
          failureReason: RUNBOOK_RUN_NOT_QUEUED_REASON,
        } as unknown as JSONObject,
        props: { isRoot: true },
      });
    } catch {
      // Best effort cleanup; surface original enqueue error.
    }
    throw enqueueError;
  }

  const citationUrl: string | undefined = buildDashboardUrl({
    projectId: ctx.projectId,
    subPath: `runbooks/${encodeURIComponent(runbookId.toString())}`,
    dashboardBaseUrl,
  });

  return {
    success: true,
    tool: "trigger_runbook",
    runbookId: runbookId.toString(),
    runbookName: runbook.name || "Runbook",
    runbookExecutionId: executionId.toString(),
    status: created.status || RunbookExecutionStatus.Scheduled,
    ...(incidentId ? { incidentId: incidentId.toString() } : {}),
    ...(alertId ? { alertId: alertId.toString() } : {}),
    ...(scheduledMaintenanceId
      ? { scheduledMaintenanceId: scheduledMaintenanceId.toString() }
      : {}),
    citation: {
      label: `Runbook started: ${runbook.name || runbookId.toString()}`,
      ...(citationUrl ? { url: citationUrl } : {}),
    },
  };
}

async function handleTriggerWorkflow(
  args: Record<string, unknown>,
  ctx: ClosedLoopToolContext,
  dashboardBaseUrl?: string | undefined,
): Promise<JSONObject> {
  await ServerProducts.assertProductIsOn(ProductKey.Workflows);

  const workflowId: ObjectID = readRequiredUuid(args, "workflowId");
  const rawData: unknown = args["data"];

  if (
    rawData !== undefined &&
    (rawData === null || typeof rawData !== "object" || Array.isArray(rawData))
  ) {
    throw new OneUptimeApiError("'data' must be a JSON object.", 400);
  }

  const isDryRun: boolean = args["isDryRun"] === true;
  const failOnUnresolvedReferences: boolean =
    args["failOnUnresolvedReferences"] === true;

  // Enforces WORKFLOW_RUN_PERMISSIONS, single-tenant match, RunAs authority, and label/owned scope.
  await WorkflowRunAccess.assertMayRunWorkflow({
    databaseProps: ctx.props,
    projectId: ctx.projectId,
    workflowId,
  });

  // Resolves record trigger references (e.g. INC-8) under caller's own permissions.
  const runValues: JSONObject = await resolveRunRecordValues({
    workflowId,
    projectId: ctx.projectId,
    props: ctx.props,
    values: (rawData as JSONObject | undefined) || {},
  });

  await QueueWorkflow.addWorkflowToQueue({
    workflowId,
    returnValues: runValues,
    ...(ctx.props.userId ? { startedByUserId: ctx.props.userId } : {}),
    ...(isDryRun ? { isDryRun: true } : {}),
    ...(failOnUnresolvedReferences ? { failOnUnresolvedReferences: true } : {}),
  });

  const citationUrl: string | undefined = buildDashboardUrl({
    projectId: ctx.projectId,
    subPath: `workflows/${encodeURIComponent(workflowId.toString())}`,
    dashboardBaseUrl,
  });

  return {
    success: true,
    tool: "trigger_workflow",
    workflowId: workflowId.toString(),
    status: "Scheduled",
    isDryRun,
    citation: {
      label: `Workflow scheduled: ${workflowId.toString()}`,
      ...(citationUrl ? { url: citationUrl } : {}),
    },
  };
}

async function handleConfirmOrDismissInsight(
  args: Record<string, unknown>,
  ctx: ClosedLoopToolContext,
  dashboardBaseUrl?: string | undefined,
): Promise<JSONObject> {
  await ServerProducts.assertProductIsOn(ProductKey.AIInsights);

  const insightId: ObjectID = readRequiredUuid(args, "insightId");
  const verdict: AIInsightHumanVerdict | undefined = readOptionalEnum(
    args,
    "verdict",
    Object.values(AIInsightHumanVerdict),
  );

  if (!verdict) {
    throw new OneUptimeApiError(
      'verdict is required and must be "Confirmed" or "Dismissed".',
      400,
    );
  }

  /*
   * Access-check the insight under the caller's own RBAC (AIInsight read ACL
   * requires ProjectOwner/ProjectAdmin/ProjectMember + OwnedThrough service
   * visibility) and pin to ctx.projectId + AIRunOutputReadFilter so
   * cross-tenant or restricted-run IDs never leak.
   */
  let insightQuery: Query<AIInsight> = {
    _id: insightId.toString(),
    projectId: ctx.projectId,
  };
  insightQuery = AIRunOutputReadFilter.applyToRunKey({
    query: insightQuery,
    props: ctx.props,
    modelType: AIInsight,
    column: "triageAiRunId",
  });
  insightQuery = AIRunOutputReadFilter.applyToRunKey({
    query: insightQuery,
    props: ctx.props,
    modelType: AIInsight,
    column: "fixAiRunId",
  });

  const insight: AIInsight | null = await AIInsightService.findOneBy({
    query: insightQuery,
    select: {
      _id: true,
      projectId: true,
      title: true,
      status: true,
    },
    props: ctx.props,
  });

  if (
    !insight ||
    !insight.id ||
    (insight.projectId &&
      insight.projectId.toString() !== ctx.projectId.toString())
  ) {
    throw new NotFoundException(
      "AI Insight not found (or you do not have access to it).",
    );
  }

  const updated: {
    insightId: ObjectID;
    verdict: AIInsightHumanVerdict;
    status: AIInsightStatus | null;
  } = await AIInsightService.applyHumanVerdict({
    insightId: insight.id,
    verdict,
    byUserId: ctx.props.userId as ObjectID,
  });

  const citationUrl: string | undefined = buildDashboardUrl({
    projectId: ctx.projectId,
    subPath: `ai/insights/${encodeURIComponent(updated.insightId.toString())}`,
    dashboardBaseUrl,
  });

  return {
    success: true,
    tool: "confirm_or_dismiss_insight",
    insightId: updated.insightId.toString(),
    verdict: updated.verdict,
    status: updated.status,
    citation: {
      label: `AI Insight ${updated.verdict}: ${updated.insightId.toString()}`,
      ...(citationUrl ? { url: citationUrl } : {}),
    },
  };
}

async function handleStartCodeTask(
  args: Record<string, unknown>,
  ctx: ClosedLoopToolContext,
  dashboardBaseUrl?: string | undefined,
): Promise<JSONObject> {
  await ServerProducts.assertProductIsOn(ProductKey.Code);

  const repositoryId: ObjectID = readRequiredUuid(args, "repositoryId");
  const message: string = CodeTaskRuns.readMessage(args["message"]);
  const pickedBranch: string | null = CodeTaskBranchName.read(
    args["baseBranch"],
  );
  const incidentId: ObjectID | undefined = readOptionalUuid(args, "incidentId");
  const alertId: ObjectID | undefined = readOptionalUuid(args, "alertId");
  const aiInsightId: ObjectID | undefined = readOptionalUuid(
    args,
    "aiInsightId",
  );

  // Enforce CodeRepository read RBAC, label scope, and single-tenant projectId.
  const repository: CodeRepository = await CodeTaskAccess.getReadableRepository(
    {
      props: ctx.props,
      projectId: ctx.projectId,
      repositoryId,
    },
  );

  // Enforce edit permission on the repository.
  const canAsk: boolean = await CodeTaskAccess.canAskInRepository({
    props: ctx.props,
    projectId: ctx.projectId,
    repositoryId,
  });

  // Enforce plan, billing, canAsk, Project.enableAi, repo connection, LLM provider, daily limits, and Runner.
  await CodeTaskGate.assertCanStart({
    props: ctx.props,
    projectId: ctx.projectId,
    repository,
    canAsk,
  });

  // Build validated, redacted, permission-checked context snapshots under ctx.props.
  const contextInputs: Array<CodeTaskContextInput> = [];
  const carries: CarriedRecordIds = {
    incidentIds: [],
    alertIds: [],
  };

  if (incidentId) {
    contextInputs.push({
      type: CodeTaskContextType.Incident,
      id: incidentId.toString(),
    });
    carries.incidentIds.push(incidentId.toString());
  }

  if (alertId) {
    contextInputs.push({
      type: CodeTaskContextType.Alert,
      id: alertId.toString(),
    });
    carries.alertIds.push(alertId.toString());
  }

  const context: Array<CodeTaskContextItem> =
    contextInputs.length > 0
      ? await CodeTaskContextBuilder.build({
          projectId: ctx.projectId,
          props: ctx.props,
          inputs: contextInputs,
        })
      : [];

  let validatedInsightId: ObjectID | undefined = undefined;
  if (aiInsightId) {
    let insightQuery: Query<AIInsight> = {
      _id: aiInsightId.toString(),
      projectId: ctx.projectId,
    };
    insightQuery = AIRunOutputReadFilter.applyToRunKey({
      query: insightQuery,
      props: ctx.props,
      modelType: AIInsight,
      column: "triageAiRunId",
    });
    insightQuery = AIRunOutputReadFilter.applyToRunKey({
      query: insightQuery,
      props: ctx.props,
      modelType: AIInsight,
      column: "fixAiRunId",
    });

    const insight: AIInsight | null = await AIInsightService.findOneBy({
      query: insightQuery,
      select: { _id: true },
      props: ctx.props,
    });
    if (!insight || !insight.id) {
      throw new NotFoundException(
        "AI Insight not found (or you do not have access to it).",
      );
    }
    validatedInsightId = insight.id;
  }

  const baseBranch: string | null =
    pickedBranch && pickedBranch !== repository.mainBranchName
      ? pickedBranch
      : null;

  const hasCarried: boolean = Boolean(
    (carries.incidentIds && carries.incidentIds.length > 0) ||
      (carries.alertIds && carries.alertIds.length > 0),
  );

  const run: AIRun = await CodeTaskRuns.start({
    projectId: ctx.projectId,
    userId: ctx.props.userId as ObjectID,
    repository,
    message,
    context,
    baseBranch,
    ...(validatedInsightId
      ? { triggeredByAiInsightId: validatedInsightId }
      : {}),
    ...(hasCarried ? { carries } : {}),
  });

  const taskId: string = (run.id || run._id)!.toString();
  const titlePass: { text: string; count: number; truncated: boolean } =
    redactText(run.title);
  const citationUrl: string | undefined = buildDashboardUrl({
    projectId: ctx.projectId,
    subPath: `code/task/${encodeURIComponent(taskId)}`,
    dashboardBaseUrl,
  });

  return {
    success: true,
    tool: "start_code_task",
    taskId,
    repositoryId: repository.id!.toString(),
    repositoryName: repository.name || null,
    status: run.status || null,
    title: titlePass.text || null,
    ...(baseBranch ? { baseBranch } : {}),
    ...(validatedInsightId
      ? { aiInsightId: validatedInsightId.toString() }
      : {}),
    redactionCount: titlePass.count,
    citation: {
      label: `Code Task started: ${titlePass.text || taskId}`,
      ...(citationUrl ? { url: citationUrl } : {}),
    },
  };
}

async function handleWatchPullRequestInProduction(
  args: Record<string, unknown>,
  ctx: ClosedLoopToolContext,
  dashboardBaseUrl?: string | undefined,
): Promise<JSONObject> {
  await ServerProducts.assertProductIsOn(ProductKey.Code);

  const result: WatchPullRequestResult =
    await ExternalPullRequestWatch.watchPullRequest({
      projectId: ctx.projectId,
      props: ctx.props,
      input: args,
    });

  const summaryPass: { text: string; count: number; truncated: boolean } =
    redactText(result.productionSummary, MAX_SUMMARY_SNIPPET_LENGTH);
  const citationUrl: string | undefined = buildDashboardUrl({
    projectId: ctx.projectId,
    subPath: `code/repository/${encodeURIComponent(result.codeRepositoryId)}`,
    dashboardBaseUrl,
  });

  return {
    success: true,
    tool: "watch_pull_request_in_production",
    pullRequestId: result.pullRequestId,
    codeRepositoryId: result.codeRepositoryId,
    pullRequestNumber: result.pullRequestNumber,
    ...(result.pullRequestUrl ? { pullRequestUrl: result.pullRequestUrl } : {}),
    pullRequestState: result.pullRequestState,
    status: result.status,
    ...(result.productionStatus
      ? { productionStatus: result.productionStatus }
      : {}),
    productionCheck: result.productionCheck,
    watchMode: result.watchMode,
    postVerdictComment: result.postVerdictComment,
    alreadyRegistered: result.alreadyRegistered,
    ...(summaryPass.text ? { productionSummary: summaryPass.text } : {}),
    ...(result.mergedAt ? { mergedAt: result.mergedAt } : {}),
    ...(result.mergeCommitSha ? { mergeCommitSha: result.mergeCommitSha } : {}),
    redactionCount: summaryPass.count,
    citation: {
      label: `Watching PR #${result.pullRequestNumber} (${result.productionCheck})`,
      ...(citationUrl ? { url: citationUrl } : {}),
    },
  };
}

async function handleGetPullRequestProductionVerdict(
  args: Record<string, unknown>,
  ctx: ClosedLoopToolContext,
  dashboardBaseUrl?: string | undefined,
): Promise<JSONObject> {
  const result: PullRequestProductionVerdictResult =
    await ExternalPullRequestWatch.getPullRequestVerdict({
      projectId: ctx.projectId,
      props: ctx.props,
      input: args,
    });

  const summaryPass: { text: string; count: number; truncated: boolean } =
    redactText(result.productionSummary, MAX_SUMMARY_SNIPPET_LENGTH);
  const citationUrl: string | undefined = buildDashboardUrl({
    projectId: ctx.projectId,
    subPath: result.codeRepositoryId
      ? `code/repository/${encodeURIComponent(result.codeRepositoryId)}`
      : "code",
    dashboardBaseUrl,
  });

  return {
    success: true,
    tool: "get_pull_request_production_verdict",
    pullRequestId: result.pullRequestId,
    ...(result.codeRepositoryId
      ? { codeRepositoryId: result.codeRepositoryId }
      : {}),
    ...(result.pullRequestNumber !== undefined
      ? { pullRequestNumber: result.pullRequestNumber }
      : {}),
    ...(result.pullRequestUrl ? { pullRequestUrl: result.pullRequestUrl } : {}),
    pullRequestState: result.pullRequestState,
    status: result.status,
    ...(result.productionStatus
      ? { productionStatus: result.productionStatus }
      : {}),
    ...(result.productionCheck
      ? { productionCheck: result.productionCheck }
      : {}),
    ...(result.watchMode ? { watchMode: result.watchMode } : {}),
    ...(summaryPass.text ? { productionSummary: summaryPass.text } : {}),
    ...(result.mergedAt ? { mergedAt: result.mergedAt } : {}),
    ...(result.mergeCommitSha ? { mergeCommitSha: result.mergeCommitSha } : {}),
    ...(result.deployedAt ? { deployedAt: result.deployedAt } : {}),
    ...(result.deployedVersion
      ? { deployedVersion: result.deployedVersion }
      : {}),
    ...(result.deployedCommitSha
      ? { deployedCommitSha: result.deployedCommitSha }
      : {}),
    ...(result.productionCheckedAt
      ? { productionCheckedAt: result.productionCheckedAt }
      : {}),
    ...(result.verdictCommentUrl
      ? { verdictCommentUrl: result.verdictCommentUrl }
      : {}),
    isFinal: result.isFinal,
    redactionCount: summaryPass.count,
    citation: {
      label: `PR #${result.pullRequestNumber ?? result.pullRequestId} verdict: ${result.status}`,
      ...(citationUrl ? { url: citationUrl } : {}),
    },
  };
}

/*
 * ---------------------------------------------------------------------------
 * Public Dispatcher
 * ---------------------------------------------------------------------------
 */

/**
 * Execute one curated Closed-Loop AI SRE / Automation MCP tool under the
 * caller's authenticated MCP credential.
 */
export async function executeClosedLoopTool(
  toolName: string,
  args: Record<string, unknown>,
  credential: McpCredentialInput,
  options?: ExecuteClosedLoopToolOptions | undefined,
): Promise<JSONObject> {
  const spec: ClosedLoopToolSpec | undefined =
    CLOSED_LOOP_SPEC_BY_NAME.get(toolName);

  if (!spec) {
    throw new OneUptimeApiError(
      `Tool '${toolName}' is not a curated closed-loop MCP tool.`,
      403,
    );
  }

  const mode: ClosedLoopAccessMode = spec.readOnly ? "read" : "write";

  // Defense in depth: refuse any mutating closed-loop tool when MCP_READ_ONLY is active.
  if (mode === "write" && isServerReadOnlyEnvActive()) {
    throw new OneUptimeApiError(READ_ONLY_SERVER_REFUSAL, 403);
  }

  if (
    args !== undefined &&
    (args === null || typeof args !== "object" || Array.isArray(args))
  ) {
    throw new OneUptimeApiError(
      `Arguments for '${toolName}' must be a JSON object.`,
      400,
    );
  }

  const safeArgs: Record<string, unknown> = args || {};
  assertAllowedKeys(spec, safeArgs);

  let ctx: ClosedLoopToolContext;
  if (options?.ctx) {
    ctx =
      mode === "read"
        ? {
            ...options.ctx,
            props: {
              ...options.ctx.props,
              isReadOnlyCredential: true,
            },
          }
        : options.ctx;
  } else {
    ctx = await resolveClosedLoopContext(credential, mode);
  }

  assertScopedClosedLoopContext(ctx, mode);

  try {
    switch (toolName) {
      case "list_ai_insights":
        return await handleListAiInsights(
          safeArgs,
          ctx,
          options?.dashboardBaseUrl,
        );
      case "list_code_tasks":
        return await handleListCodeTasks(
          safeArgs,
          ctx,
          options?.dashboardBaseUrl,
        );
      case "list_auto_remediation_suggestions":
        return await handleListAutoRemediationSuggestions(
          safeArgs,
          ctx,
          options?.dashboardBaseUrl,
        );
      case "get_ai_outcomes":
        return await handleGetAiOutcomes(
          safeArgs,
          ctx,
          options?.dashboardBaseUrl,
        );
      case "get_pull_request_production_verdict":
        return await handleGetPullRequestProductionVerdict(
          safeArgs,
          ctx,
          options?.dashboardBaseUrl,
        );
      case "record_deployment":
        return await handleRecordDeployment(
          safeArgs,
          ctx,
          options?.dashboardBaseUrl,
        );
      case "trigger_runbook":
        return await handleTriggerRunbook(
          safeArgs,
          ctx,
          options?.dashboardBaseUrl,
        );
      case "trigger_workflow":
        return await handleTriggerWorkflow(
          safeArgs,
          ctx,
          options?.dashboardBaseUrl,
        );
      case "confirm_or_dismiss_insight":
        return await handleConfirmOrDismissInsight(
          safeArgs,
          ctx,
          options?.dashboardBaseUrl,
        );
      case "start_code_task":
        return await handleStartCodeTask(
          safeArgs,
          ctx,
          options?.dashboardBaseUrl,
        );
      case "watch_pull_request_in_production":
        return await handleWatchPullRequestInProduction(
          safeArgs,
          ctx,
          options?.dashboardBaseUrl,
        );
      default:
        throw new OneUptimeApiError(
          `Tool '${toolName}' is not a curated closed-loop MCP tool.`,
          403,
        );
    }
  } catch (error) {
    throw mapErrorToApiError(error);
  }
}

export const handleClosedLoopTool: typeof executeClosedLoopTool =
  executeClosedLoopTool;

export default class ClosedLoopTools {
  public static generateTools(): McpToolInfo[] {
    return generateClosedLoopTools();
  }

  public static isClosedLoopTool(toolName: string): boolean {
    return isClosedLoopTool(toolName);
  }

  public static isReadOnlyClosedLoopTool(toolName: string): boolean {
    return isReadOnlyClosedLoopTool(toolName);
  }

  public static async executeTool(
    toolName: string,
    args: Record<string, unknown>,
    credential: McpCredentialInput,
    options?: ExecuteClosedLoopToolOptions | undefined,
  ): Promise<JSONObject> {
    return await executeClosedLoopTool(toolName, args, credential, options);
  }
}
