import DatabaseService from "./DatabaseService";
import ObjectID from "../../Types/ObjectID";
import BadDataException from "../../Types/Exception/BadDataException";
import Model from "../../Models/DatabaseModels/RunnerJob";
import RunnerJobStatus from "../../Types/Runbook/RunnerJobStatus";
import RunnerJobOrigin, {
  AI_COMMAND_JOB_ORIGINS,
} from "../../Types/Runbook/RunnerJobOrigin";
import RunbookStepType, {
  isPayloadCarryingStepType,
  isRunnerExecutedStepType,
} from "../../Types/Runbook/RunbookStepType";
import {
  AI_COMMAND_STEP_TYPES,
  DRY_RUN_COMMAND_STEP_ID_PREFIX,
} from "../../Types/AutoRemediation/AiRemediationCommandPlan";
import CommandPolicy from "../../Utils/AiRemediation/CommandPolicy";
import KubectlPolicy, {
  KubectlPolicyResult,
} from "../../Utils/AiRemediation/KubectlPolicy";
import KubectlOutputRedactor from "../../Utils/AiRemediation/KubectlOutputRedactor";
import KubectlWriteScope, {
  KubectlWriteScopeRefusal,
} from "../../Utils/AiRemediation/KubectlWriteScope";
import ToolResultSerializer from "../Utils/AI/Toolbox/Serializer";
import OwnChangeRecorder from "../Utils/Telemetry/ChangeDetection/OwnChangeRecorder";
import {
  KUBECTL_ALLOW_NODE_OPERATIONS_ENV,
  KUBECTL_WRITE_NAMESPACES_ENV,
  KubectlCommandTier,
  KubernetesAiRemediationMode,
  KubernetesRunnerPosture,
  isInClusterPostureForCluster,
  parseKubernetesAgentPosture,
  parseKubernetesRunnerPosture,
} from "../../Types/Kubernetes/KubernetesClusterAiAccess";
import AIRunType from "../../Types/AI/AIRunType";
import AIRun from "../../Models/DatabaseModels/AIRun";
import KubernetesAiAgent from "../../Models/DatabaseModels/KubernetesAiAgent";
import KubernetesCluster from "../../Models/DatabaseModels/KubernetesCluster";
import Runner from "../../Models/DatabaseModels/Runner";
import AIRunService from "./AIRunService";
import KubernetesClusterAiAccessService, {
  KubernetesAiAccessExecutorKind,
  LoadedKubernetesAiAccessTarget,
  getKubernetesAiAccessTargetId,
} from "./KubernetesClusterAiAccessService";
import KubernetesClusterService from "./KubernetesClusterService";
import RunnerService, { Service as RunnerServiceClass } from "./RunnerService";
import ResourceAiAccessService, {
  LoadedResourceAiAccessTarget,
  ResourceAiAccessRow,
  describeResourceNoun,
  getResourceAiAgentInstallNextStep,
  getResourceAiAgentPage,
} from "./ResourceAiAccessService";
import ResourceAiAgent from "../../Models/DatabaseModels/ResourceAiAgent";
import AiResourceType, {
  AI_RESOURCE_TYPE_INFO,
  AiResourceTypeInfo,
  isAiResourceType,
  isCloudAiResourceType,
} from "../../Types/ResourceAiAgent/AiResourceType";
import CloudAiTargets, {
  CloudChangeTargetCheck,
} from "../Utils/AI/ResourceAccess/CloudAiTargets";
import { readCloudDryRunChange } from "../../Utils/AiRemediation/CloudChangeDryRunPlan";
import {
  ResourceAiAgentPosture,
  ResourceAiRemediationMode,
  ResourceCommandJobPayload,
  ResourceCommandTier,
  parseResourceAiAgentPosture,
} from "../../Types/ResourceAiAgent/ResourceAiAccess";
import ResourceCommandPolicy from "../../Utils/AiRemediation/Resource/ResourceCommandPolicy";
import { ResourceCommandPolicyResult } from "../../Utils/AiRemediation/Resource/ResourceCommandPolicyCore";
import { redactResourceCommandOutput } from "../../Utils/AiRemediation/Resource/ResourceOutputRedactor";
import Query from "../Types/Database/Query";
import QueryHelper from "../Types/Database/QueryHelper";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import RunbookExecutionService from "./RunbookExecutionService";
import RunbookExecution from "../../Models/DatabaseModels/RunbookExecution";
import RunbookVariableResolver, {
  RunbookVariableResolution,
} from "../Utils/Runbook/RunbookVariableResolver";
import { getRunbookJobVariableReferences } from "../../Types/Runbook/RunbookJobVariableFields";
import {
  RunbookVariableReference,
  RunbookVariableScope,
} from "../../Types/Runbook/RunbookVariableReference";
import { redactSecretValues } from "../../Types/Runbook/SecretOutputRedaction";
import {
  GLOBAL_RUNNER_MAX_EXECUTION_TIMEOUT_IN_MS,
  GLOBAL_RUNNER_STEP_TYPES,
  MAX_GLOBAL_RUNNER_JOBS_PER_PROJECT,
  canGlobalRunnersRunStepType,
} from "../../Types/Runner/GlobalRunnerWork";
import ProjectLimitLock from "../Utils/Database/ProjectLimitLock";
import AiCommandKillSwitch, {
  AI_COMMANDS_OFF_ENQUEUE_MESSAGE,
  AI_COMMANDS_UNCONFIRMED_STOP_MESSAGE,
} from "../Utils/AI/AiCommandKillSwitch";
import {
  McpProxyRequest,
  ValidationResult,
  clampMcpProxyClaimTimeoutMs,
  clampMcpProxyTimeoutMs,
  validateMcpProxyRequest,
} from "../../Types/AI/ExternalMcpServer/McpRunnerProxy";
import { readExternalMcpServerHeaders } from "../../Types/AI/ExternalMcpServer/ExternalMcpServerSettingsCheck";
import ExternalMcpServer from "../../Models/DatabaseModels/ExternalMcpServer";
import ExternalMcpServerService from "./ExternalMcpServerService";
import { EntityManager } from "typeorm";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../Types/Date";
import { JSONObject } from "../../Types/JSON";
import PostgresAppInstance from "../Infrastructure/PostgresDatabase";
import Redis, { ClientType } from "../Infrastructure/Redis";
import ValkeySubscriptions, {
  ChannelHandler,
} from "../Infrastructure/ValkeySubscriptions";
import GracefulShutdown, { ShutdownPriority } from "../Utils/GracefulShutdown";
import logger from "../Utils/Logger";
import Sleep from "../../Types/Sleep";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import AutoRemediationSuggestion from "../../Models/DatabaseModels/AutoRemediationSuggestion";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import PositiveNumber from "../../Types/PositiveNumber";
import CountBy from "../Types/Database/CountBy";
import FindBy from "../Types/Database/FindBy";
import { OnCreate, OnFind } from "../Types/Database/Hooks";
import PrivateRecordReadFilter from "../Utils/Permission/PrivateRecordReadFilter";
import AIRunOutputReadFilter from "../Utils/AI/AIRunOutputReadFilter";

// The advisory lock every global Runner claim takes (claimNextGlobalJob).
export const GLOBAL_RUNNER_CLAIM_LOCK_KEY: string = "global-runner-claim";

/*
 * The cluster remediation modes in which a kubectl job for remediation may
 * be enqueued at all. Anything else — Disabled, or a value the dashboard
 * does not know — reads as "remediation is off".
 */
const ENABLED_REMEDIATION_MODES: Array<KubernetesAiRemediationMode> = [
  KubernetesAiRemediationMode.RequireApproval,
  KubernetesAiRemediationMode.Automatic,
  KubernetesAiRemediationMode.BypassApproval,
];

// AI runs whose cluster reads are governed by the remediation switch.
const REMEDIATION_RUN_TYPES: Array<AIRunType> = [
  AIRunType.RemediationExecution,
  AIRunType.RemediationPlan,
];

/*
 * Project-wide hourly ceiling on AI-composed command jobs, counted on the
 * RunnerJob rows themselves so every path (FullAuto inline execution,
 * approved plans, rollbacks) shares one brake.
 */
export const MAX_AI_COMMAND_JOBS_PER_PROJECT_PER_HOUR: number = 30;

/*
 * Separate, looser brake for READ-ONLY kubectl during investigations: a
 * busy hour of alerts on a large cluster legitimately runs many describe /
 * logs / events calls, and none of them can change anything. Still a
 * ceiling, because every call spends Runner time and LLM budget.
 */
export const MAX_AI_INVESTIGATION_COMMAND_JOBS_PER_PROJECT_PER_HOUR: number = 240;

/*
 * The same two brakes for commands on infrastructure resources (Docker,
 * Podman, Swarm, Proxmox, VMware, Ceph, database servers, hosts), counted
 * on their own ResourceCommand rows so a busy hour on one kind of
 * infrastructure never starves the cluster lane, or the other way round.
 */
export const MAX_AI_INVESTIGATION_RESOURCE_COMMAND_JOBS_PER_PROJECT_PER_HOUR: number = 240;
export const MAX_AI_RESOURCE_COMMAND_JOBS_PER_PROJECT_PER_HOUR: number = 30;

/*
 * The dry runs OneUptime asks for before a person approves a fix
 * (DRY_RUN_COMMAND_STEP_ID_PREFIX) have a brake of their own: they change
 * nothing, so they never spend the brake real fixes need, and an hour of
 * proposals and "Check again" clicks is still bounded.
 */
export const MAX_AI_DRY_RUN_RESOURCE_COMMAND_JOBS_PER_PROJECT_PER_HOUR: number = 60;

/*
 * Why enqueueAiResourceCommand refused a command, for callers that act on
 * the reason (the remediation tools tell "the agent is read-only" from "the
 * resource's fixes were turned off" from "this hour's budget is spent"):
 *
 * invalid_request:  the call itself is malformed (type, id, origin, run).
 * policy_denied:    the resource command policy denies the command.
 * not_read_only:    an investigation asked for a command that is not Read.
 * hourly_limit:     the project's hourly brake for resource commands.
 * resource_not_found: the resource is not this project's.
 * agent_not_online: the resource has no online AI agent right now.
 * agent_changed:    the agent the caller named is no longer the resource's.
 * switch_off:       the resource's investigation or fixes switch is off.
 * credential_refused: the command named a credential (agents never get one).
 * agent_posture_mismatch: the agent has not reported serving this resource.
 * write_scope:      the agent's own posture rules the write out.
 * target_not_in_inventory: a cloud change names a resource the account's
 *                   inventory does not list.
 * ai_disabled:      Enable AI is off for the project (AiCommandKillSwitch).
 */
export type ResourceCommandEnqueueRefusalCode =
  | "ai_disabled"
  | "invalid_request"
  | "policy_denied"
  | "not_read_only"
  | "hourly_limit"
  | "resource_not_found"
  | "agent_not_online"
  | "agent_changed"
  | "switch_off"
  | "credential_refused"
  | "agent_posture_mismatch"
  | "write_scope"
  | "target_not_in_inventory";

/*
 * A refusal of the resource command chokepoint. A BadDataException, so
 * every caller that already handles the kubectl chokepoint's refusals
 * handles this one the same way; `refusalCode` says which rule refused it.
 */
export class ResourceCommandEnqueueRefusedException extends BadDataException {
  public readonly refusalCode: ResourceCommandEnqueueRefusalCode;

  public constructor(
    refusalCode: ResourceCommandEnqueueRefusalCode,
    message: string,
  ) {
    super(message);
    this.refusalCode = refusalCode;
  }
}

// The resource modes in which a remediation command may be enqueued at all.
const ENABLED_RESOURCE_REMEDIATION_MODES: Array<ResourceAiRemediationMode> = [
  ResourceAiRemediationMode.RequireApproval,
  ResourceAiRemediationMode.Automatic,
  ResourceAiRemediationMode.BypassApproval,
];

/*
 * What a Runner job is read through: the runbook run it is a step of, and
 * the fix OneUptime AI proposed that it runs a command of. A job carries
 * what the step ran and printed - the run's or the fix's own output - so it
 * is read only by those who see every private incident or alert the run or
 * the fix is about (PrivateRecordReadFilter.applyToPartKeys).
 */
export const RUNNER_JOB_READ_THROUGH: Array<{
  column: string;
  partModelType: { new (): BaseModel };
}> = [
  { column: "runbookExecutionId", partModelType: RunbookExecution },
  {
    column: "autoRemediationSuggestionId",
    partModelType: AutoRemediationSuggestion,
  },
];

/*
 * The AI run a job ran a command for: a chat's, an investigation's, a fix's
 * or a CodeFix run's. The job holds what the run ran and printed, so it is
 * read only by those who may read the run, and the private incident or
 * alert it is about (AIRunOutputReadFilter, #9155).
 */
export const RUNNER_JOB_AI_RUN_KEY: string = "aiRunId";

/*
 * Lease the Worker grants on each successful claim. While the lease is fresh
 * the job belongs to that agent; once it elapses, another agent (or the
 * Worker's poll loop) can mark the job TimedOut.
 */
const DEFAULT_LEASE_MS: number = 30_000;
/*
 * If the agent's executor heartbeats faster than this, the Worker keeps
 * extending the lease. The agent should call the job heartbeat endpoint at
 * least once every (DEFAULT_LEASE_MS / 2) ms.
 */
const DEFAULT_CLAIM_TIMEOUT_MS: number = 2 * 60_000;

const POLL_INTERVAL_MS: number = 500;
const PUBSUB_FALLBACK_POLL_INTERVAL_MS: number = 5_000;
export const RUNNER_JOB_TERMINAL_CHANNEL: string = "runner-job:terminal";

/*
 * Published with a hint scope's name (getHintScopeName) whenever a job
 * becomes pending for that scope (notifyPendingJobHint), so a claim waiting
 * for work there (watchPendingJobs) looks again at once, on whichever
 * server holds it (#12448). It is heard with RUNNER_JOB_TERMINAL_CHANNEL
 * on the connection every channel of the process is heard on
 * (ValkeySubscriptions, #12177): one per process, however many claims wait.
 */
export const RUNNER_JOB_PENDING_CHANNEL: string = "runner-job:pending";

// What ensureTerminalSubscriber subscribes, together.
const RUNNER_JOB_CHANNELS: Array<string> = [
  RUNNER_JOB_TERMINAL_CHANNEL,
  RUNNER_JOB_PENDING_CHANNEL,
];

/*
 * Without Pub/Sub (Valkey down), a waiting claim looks again this often
 * instead: still fewer reads than the agents' old 3-second polling.
 */
export const PENDING_JOB_RECHECK_WITHOUT_PUBSUB_MS: number = 5_000;

/*
 * A claim's wait for work in one hint scope (watchPendingJobs). Created
 * before the claim's first look, so a job enqueued between that look and
 * the wait still wakes it.
 */
export interface PendingJobWatch {
  /*
   * Resolves true to look again: a job became pending for the scope since
   * the watch began or since the last wait (or, without Pub/Sub, the
   * recheck interval passed). False when the time is up, the signal aborts
   * or the server is shutting down.
   */
  wait(timeoutMs: number, signal?: AbortSignal | undefined): Promise<boolean>;
  // Stop watching. Always call it, once the claim is answered.
  close(): void;
}

/*
 * Redis fast-path idle hints for Runner and AI-agent claim loops.
 *
 * When a claim query finds zero pending jobs for a target scope (an agent id
 * or the global Runner pool), we stamp a short-TTL idle key — guarded by a
 * monotonic enqueue sequence token so a concurrent job creation can never be
 * shadowed. Subsequent polls see the idle key in Redis and return null without
 * touching Postgres or acquiring GLOBAL_RUNNER_CLAIM_LOCK_KEY. Enqueuing a
 * job bumps the sequence and deletes the idle key so the next poll hits
 * Postgres immediately. If Redis is disconnected, every poll falls through to
 * Postgres.
 */
export const PENDING_HINT_IDLE_TTL_SECONDS: number = 60;
export const GLOBAL_PENDING_HINT_IDLE_TTL_SECONDS: number = 30;
const PENDING_HINT_SEQ_TTL_SECONDS: number = 3600;

const SET_IDLE_IF_SEQ_UNCHANGED_LUA: string = `
if (redis.call('GET', KEYS[2]) or '0') == ARGV[1] then
  redis.call('SET', KEYS[1], '1', 'EX', ARGV[2])
  return 1
end
return 0
`;

export type PendingJobHintScope =
  | { kind: "runner"; agentId: string }
  | { kind: "k8s-agent"; agentId: string }
  | { kind: "resource-agent"; agentId: string }
  | { kind: "global" };

/*
 * A job in one of these states will never change again, so its row is a
 * durable record of what the step did. Everything else is still in flight and
 * can be waited on.
 */
const TERMINAL_STATUSES: Array<RunnerJobStatus> = [
  RunnerJobStatus.Succeeded,
  RunnerJobStatus.Failed,
  RunnerJobStatus.TimedOut,
  RunnerJobStatus.Cancelled,
];

export function isTerminalAgentJobStatus(
  status: RunnerJobStatus | undefined,
): boolean {
  return Boolean(status && TERMINAL_STATUSES.includes(status));
}

/*
 * When a wait on a Runner job gives up on it (pollUntilTerminal): its claim
 * window and its execution window from when the wait started, and 5 s more.
 */
export function getRunnerJobWaitDeadline(data: {
  waitStartedAt: Date;
  claimTimeoutInMs: number;
  executionTimeoutInMs: number;
}): Date {
  return OneUptimeDate.addRemoveSeconds(
    data.waitStartedAt,
    Math.ceil(
      (data.claimTimeoutInMs + data.executionTimeoutInMs + 5_000) / 1000,
    ),
  );
}

/*
 * A RUNBOOK STEP PARKED ON ITS RUNNER JOB LOOKS AGAIN (#12161).
 *
 * A run no longer holds its queue job while its step's job waits for a
 * Runner or runs on one: it parks, and the job's result queues it again
 * (submitResult). What no result says - that no Runner took the job in its
 * claim window, that the Runner holding it went quiet, that the step's whole
 * window ran out - the run finds when it looks again, at the soonest of:
 *
 *   - while no Runner has the job: its claim deadline, and five minutes
 *     from now at the latest;
 *   - while a Runner has it: its lease, which the Runner's heartbeat moves
 *     on every 15 s, so a minute from now at the soonest;
 *   - the step's whole window (getRunnerJobWaitDeadline).
 *
 * A second past each, so the look finds the deadline passed. The latest
 * look bounds what a result whose wake-up was lost costs: five minutes, or
 * a minute while a Runner has the job. Each look is one short queue job and
 * a few reads, where the run that waited held its job and read the Runner
 * job every 5 s.
 */
export const RUNNER_JOB_LOOK_WHILE_UNCLAIMED_AT_LATEST_MS: number = 5 * 60_000;
export const RUNNER_JOB_LOOK_WHILE_HELD_AT_SOONEST_MS: number = 60_000;
const RUNNER_JOB_LOOK_PAST_DEADLINE_MS: number = 1_000;

export function getRunnerJobNextLookAt(data: {
  job: {
    status?: RunnerJobStatus | undefined;
    claimDeadlineAt?: Date | undefined;
    leaseExpiresAt?: Date | undefined;
  };
  waitDeadline: Date;
  now: Date;
}): Date {
  const nowMs: number = data.now.getTime();
  let lookAtMs: number = data.waitDeadline.getTime();

  if (data.job.status === RunnerJobStatus.Pending) {
    lookAtMs = Math.min(
      lookAtMs,
      nowMs + RUNNER_JOB_LOOK_WHILE_UNCLAIMED_AT_LATEST_MS,
    );

    if (data.job.claimDeadlineAt) {
      lookAtMs = Math.min(lookAtMs, data.job.claimDeadlineAt.getTime());
    }
  } else {
    lookAtMs = Math.min(
      lookAtMs,
      Math.max(
        data.job.leaseExpiresAt ? data.job.leaseExpiresAt.getTime() : 0,
        nowMs + RUNNER_JOB_LOOK_WHILE_HELD_AT_SOONEST_MS,
      ),
    );
  }

  return new Date(Math.max(lookAtMs, nowMs) + RUNNER_JOB_LOOK_PAST_DEADLINE_MS);
}

/*
 * What a runbook step's job reaching its result wakes (#12161): the run of
 * its execution, parked while the job waited (RunnerJobService.submitResult).
 * The Runbook feature set, which owns the runbook queue, registers it.
 */
export type RunbookStepJobFinishedListener = (data: {
  runbookExecutionId: ObjectID;
}) => Promise<void>;

/*
 * TypeORM's dataSource.query returns `[rows, rowCount]` for UPDATE/DELETE
 * (even with RETURNING), and just `rows` for SELECT/INSERT. This helper
 * normalises the response so callers always see the rows array.
 */
function unwrapRows(result: unknown): Array<JSONObject> {
  if (Array.isArray(result)) {
    if (
      result.length === 2 &&
      Array.isArray(result[0]) &&
      typeof result[1] === "number"
    ) {
      return result[0] as Array<JSONObject>;
    }
    return result as Array<JSONObject>;
  }
  return [];
}

/*
 * What stands in for a character a Postgres text column cannot hold: the
 * Unicode replacement character, so a reader of the stored output can see
 * that something was there instead of the bytes silently closing up.
 */
export const RUNNER_JOB_UNSTORABLE_CHARACTER_REPLACEMENT: string = "\uFFFD";

/*
 * U+0000. Postgres rejects it anywhere in a text value (22021 "invalid byte
 * sequence for encoding UTF8: 0x00") — at bind time, so even a parameter
 * the statement's CASE would not pick fails the whole UPDATE.
 */
// eslint-disable-next-line no-control-regex
const NUL_CHARACTER_PATTERN: RegExp = /\u0000/g;

/*
 * A UTF-16 surrogate pair, or a surrogate half on its own. A lone half has
 * no UTF-8 encoding at all (a Runner that cut a string between the two
 * halves sends one); the driver would quietly turn it into U+FFFD on the
 * wire, so it is replaced here explicitly, before redaction, and the text
 * the redaction passes read is exactly the text that is stored. A whole
 * pair is matched first and kept.
 */
const SURROGATE_PATTERN: RegExp =
  /[\uD800-\uDBFF][\uDC00-\uDFFF]|[\uD800-\uDFFF]/g;

function keepSurrogatePairOnly(match: string): string {
  return match.length === 2
    ? match
    : RUNNER_JOB_UNSTORABLE_CHARACTER_REPLACEMENT;
}

/*
 * Why a timed-out job timed out, in words that fit what it was. A runbook
 * step is waited on by a runbook agent; an AI-composed kubectl command is
 * run by the cluster's Runner, and for it the difference between "nobody
 * picked it up" (nothing ran) and "it was picked up and then went silent"
 * (what it did is unknown) is what the access test, the AI page's command
 * history and a remediation run must each be told — so the row itself
 * carries it, and every reader shows the same text.
 */
export type RunnerJobTimeoutKind = "unclaimed" | "lease_expired" | "overall";

export function describeRunnerJobTimeout(data: {
  kind: RunnerJobTimeoutKind;
  /*
   * Whether any Runner claimed the job. A job still Pending when the
   * overall window ran out was never picked up, whatever its claim deadline
   * said, and a kubectl command is worded that way ("nothing was run").
   */
  wasClaimed?: boolean | undefined;
  origin: RunnerJobOrigin | undefined;
  stepType: RunbookStepType | undefined;
  claimTimeoutInMs: number;
  executionTimeoutInMs: number;
  /*
   * The job was for the cluster's Kubernetes AI agent
   * (targetKubernetesAiAgentId) rather than a Runner, so the text names it.
   */
  isForKubernetesAiAgent?: boolean | undefined;
  /*
   * For a ResourceCommand job: the type of the resource whose AI agent
   * (targetResourceAiAgentId) the command was for, so the text names that
   * agent ("the Docker AI agent").
   */
  resourceType?: AiResourceType | null | undefined;
  /*
   * The job waited for any global Runner (RunnerJob.runsOnGlobalRunner)
   * rather than one Runner of the project's own, so the text names them
   * and what the project can do about it.
   */
  runsOnGlobalRunner?: boolean | undefined;
}): string {
  if (data.runsOnGlobalRunner) {
    return describeGlobalRunnerJobTimeout(data);
  }

  if (data.stepType === RunbookStepType.McpProxy) {
    const kind: RunnerJobTimeoutKind =
      data.kind === "overall" && data.wasClaimed === false
        ? "unclaimed"
        : data.kind;

    switch (kind) {
      case "unclaimed":
        return `The project's Runner did not pick up this MCP proxy request within ${describeSeconds(
          data.claimTimeoutInMs,
        )} — it may be offline, restarting or busy with other work.`;
      case "lease_expired":
        return "The project's Runner stopped responding while proxying this MCP request — it may have restarted or lost its connection.";
      default:
        return `The project's Runner did not report a result for this MCP proxy request within ${describeSeconds(
          data.executionTimeoutInMs,
        )}.`;
    }
  }

  if (
    data.stepType === RunbookStepType.ResourceCommand &&
    AI_COMMAND_JOB_ORIGINS.includes(data.origin || RunnerJobOrigin.Runbook)
  ) {
    return describeResourceCommandTimeout(data);
  }

  const isAiKubectl: boolean =
    data.stepType === RunbookStepType.Kubectl &&
    AI_COMMAND_JOB_ORIGINS.includes(data.origin || RunnerJobOrigin.Runbook);

  if (!isAiKubectl) {
    switch (data.kind) {
      case "unclaimed":
        return "No runbook agent picked up this step before the wait window expired. The agent may be offline — check that it is running and reachable, then try again.";
      case "lease_expired":
        return "The runbook agent stopped responding while this step was running. The agent may have crashed or lost its network connection — check that it is still online, then try running the runbook again.";
      default:
        return "This step ran longer than the allowed execution window. Increase the timeout on the step or make the script complete faster.";
    }
  }

  /*
   * A change that may have been applied must not read as "try again": for
   * a remediation command, say to look first.
   */
  const checkFirst: string =
    data.origin === RunnerJobOrigin.AiRemediation
      ? " Check the cluster before running a change again."
      : "";

  const kind: RunnerJobTimeoutKind =
    data.kind === "overall" && data.wasClaimed === false
      ? "unclaimed"
      : data.kind;

  const executor: string = data.isForKubernetesAiAgent
    ? "The cluster's Kubernetes AI agent"
    : "The cluster's Runner";

  switch (kind) {
    case "unclaimed":
      return `${executor} did not pick up this kubectl command within ${describeSeconds(
        data.claimTimeoutInMs,
      )} — it may be offline, restarting or busy with other work. Nothing was run on the cluster.`;
    case "lease_expired":
      return `${executor} stopped responding while this kubectl command was running — it may have restarted or lost its connection. What the command did is unknown.${checkFirst}`;
    default:
      return `${executor} did not report a result for this kubectl command in time — kubectl may have outlived its ${describeSeconds(
        data.executionTimeoutInMs,
      )} timeout. What the command did is unknown.${checkFirst}`;
  }
}

function describeSeconds(milliseconds: number): string {
  return `${Math.max(1, Math.round(milliseconds / 1000))}s`;
}

/*
 * The same three reasons for a step that waited for the global Runners -
 * the ones OneUptime runs for every project - instead of one of the
 * project's own. A global Runner runs a JavaScript step in a sandbox that
 * is thrown away with it, so a step that was picked up and then went silent
 * changed nothing but what its own requests did.
 */
function describeGlobalRunnerJobTimeout(data: {
  kind: RunnerJobTimeoutKind;
  wasClaimed?: boolean | undefined;
  executionTimeoutInMs: number;
}): string {
  const kind: RunnerJobTimeoutKind =
    data.kind === "overall" && data.wasClaimed === false
      ? "unclaimed"
      : data.kind;

  switch (kind) {
    case "unclaimed":
      return `No global Runner picked up this step before the wait window expired. The global Runners may be busy with other steps or offline. Run the runbook again, raise the step's claim timeout, or pick one of your own Runners for the step.`;
    case "lease_expired":
      return `The global Runner running this step stopped responding. It may have restarted. Check what the step was doing before you run the runbook again, or pick one of your own Runners for the step.`;
    default:
      return `This step did not finish within its execution timeout (${describeSeconds(
        data.executionTimeoutInMs,
      )}) on a global Runner, which runs a step for ${Math.round(
        GLOBAL_RUNNER_MAX_EXECUTION_TIMEOUT_IN_MS / 60_000,
      )} minutes at most. Make the script finish sooner, raise the step's timeout, or pick one of your own Runners for the step.`;
  }
}

/*
 * The same three reasons for a command on an infrastructure resource, run
 * by that resource's AI agent: "nobody picked it up" (nothing ran) versus
 * "it was picked up and then went silent" (what it did is unknown), naming
 * the agent ("the Docker AI agent") and the resource ("the Docker host").
 */
function describeResourceCommandTimeout(data: {
  kind: RunnerJobTimeoutKind;
  wasClaimed?: boolean | undefined;
  origin: RunnerJobOrigin | undefined;
  claimTimeoutInMs: number;
  executionTimeoutInMs: number;
  resourceType?: AiResourceType | null | undefined;
}): string {
  const agentName: string = isAiResourceType(data.resourceType)
    ? AI_RESOURCE_TYPE_INFO[data.resourceType].agentDisplayName
    : "resource's AI agent";
  const noun: string = isAiResourceType(data.resourceType)
    ? describeResourceNoun(data.resourceType)
    : "resource";

  const checkFirst: string =
    data.origin === RunnerJobOrigin.AiRemediation
      ? ` Check the ${noun} before running a change again.`
      : "";

  const kind: RunnerJobTimeoutKind =
    data.kind === "overall" && data.wasClaimed === false
      ? "unclaimed"
      : data.kind;

  switch (kind) {
    case "unclaimed":
      return `The ${agentName} did not pick up the command in time (within ${describeSeconds(
        data.claimTimeoutInMs,
      )}) — it may be offline, restarting or busy with other work. Nothing was run on the ${noun}.`;
    case "lease_expired":
      return `The ${agentName} stopped responding while this command was running — it may have restarted or lost its connection. What the command did is unknown.${checkFirst}`;
    default:
      return `The ${agentName} did not report a result for this command in time — the command may have outlived its ${describeSeconds(
        data.executionTimeoutInMs,
      )} timeout. What the command did is unknown.${checkFirst}`;
  }
}

// Where a Runner's write scope is set, as a refusal words it.
interface RunnerWriteScopeSettings {
  // Who runs the command, as a refusal names it ("the cluster's Runner").
  executor: string;
  // The same, where it is the one living in the cluster.
  inClusterExecutor: string;
  // The same, short ("the Runner"), for "so ... would refuse it".
  executorShort: string;
  // Why the Runner refuses node operations (a clause).
  nodeOperationsOff: string;
  // How to let it change nodes (a clause, after "To let OneUptime AI change nodes, ").
  allowNodeOperations: string;
  // Where its write namespaces are set (after the listed namespaces).
  namespaces: string;
  // How to add a namespace to them (after 'To let OneUptime AI change "x", ').
  addNamespace: string;
}

export class Service extends DatabaseService<Model> {
  // countBy rewrites the query as onBeforeFind does: list and count run at once.
  public override supportsParallelListCount: boolean = true;

  // RUNNER_JOB_CHANNELS are subscribed (ValkeySubscriptions), up or not.
  private static terminalSubscribed: boolean = false;
  private static terminalSubscriberReady: Promise<boolean> | null = null;
  /*
   * Bumped by disconnectTerminalSubscriber: a subscription under way then
   * is not kept.
   */
  private static terminalSubscriptionEpoch: number = 0;
  private static readonly terminalWaiters: Map<string, Set<() => void>> =
    new Map<string, Set<() => void>>();
  private static shutdownRegistered: boolean = false;
  // Hint scope name -> the waiting claims' wake-ups (watchPendingJobs).
  private static readonly pendingJobWatchers: Map<string, Set<() => void>> =
    new Map<string, Set<() => void>>();
  // The server is shutting down: no claim waits any more.
  private static pendingJobWatchesReleased: boolean = false;
  private static pendingJobWatchShutdownRegistered: boolean = false;

  public constructor() {
    super(Model);
  }

  // The name a hint scope's keys and Pub/Sub messages carry.
  public static getHintScopeName(scope: PendingJobHintScope): string {
    return scope.kind === "global"
      ? "global"
      : `${scope.kind}:${scope.agentId}`;
  }

  public static getIdleHintKeys(scope: PendingJobHintScope): {
    idleKey: string;
    seqKey: string;
  } {
    const suffix: string = Service.getHintScopeName(scope);

    return {
      idleKey: `runner:idle:${suffix}`,
      seqKey: `runner:enq-seq:${suffix}`,
    };
  }

  public static async checkIdleHint(
    scope: PendingJobHintScope,
  ): Promise<{ isIdle: boolean; seqBefore: string | null }> {
    if (!Redis.isConnected()) {
      return { isIdle: false, seqBefore: null };
    }

    const client: ClientType | null = Redis.getClient();

    if (!client) {
      return { isIdle: false, seqBefore: null };
    }

    const { idleKey, seqKey } = Service.getIdleHintKeys(scope);

    try {
      const values: Array<string | null> = await client.mget(idleKey, seqKey);

      if (values[0] === "1") {
        return { isIdle: true, seqBefore: null };
      }

      return { isIdle: false, seqBefore: values[1] || "0" };
    } catch (err) {
      logger.debug(`RunnerJobService idle hint read skipped: ${String(err)}`);
      return { isIdle: false, seqBefore: null };
    }
  }

  public static async markIdleHintIfUnchanged(
    scope: PendingJobHintScope,
    seqBefore: string | null,
    ttlSeconds: number = scope.kind === "global"
      ? GLOBAL_PENDING_HINT_IDLE_TTL_SECONDS
      : PENDING_HINT_IDLE_TTL_SECONDS,
  ): Promise<void> {
    if (seqBefore === null || !Redis.isConnected()) {
      return;
    }

    const client: ClientType | null = Redis.getClient();

    if (!client) {
      return;
    }

    const { idleKey, seqKey } = Service.getIdleHintKeys(scope);

    try {
      await client.eval(
        SET_IDLE_IF_SEQ_UNCHANGED_LUA,
        2,
        idleKey,
        seqKey,
        seqBefore,
        String(ttlSeconds),
      );
    } catch (err) {
      logger.debug(`RunnerJobService idle hint write skipped: ${String(err)}`);
    }
  }

  public static async notifyPendingJobHint(
    scope: PendingJobHintScope,
  ): Promise<void> {
    if (!Redis.isConnected()) {
      return;
    }

    const client: ClientType | null = Redis.getClient();

    if (!client) {
      return;
    }

    const { idleKey, seqKey } = Service.getIdleHintKeys(scope);

    try {
      const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();
      pipeline.incr(seqKey);
      pipeline.expire(seqKey, PENDING_HINT_SEQ_TTL_SECONDS);
      pipeline.del(idleKey);
      await pipeline.exec();

      // After the idle key is gone: a woken claim must not read it.
      await client.publish(
        RUNNER_JOB_PENDING_CHANNEL,
        Service.getHintScopeName(scope),
      );
    } catch (err) {
      logger.debug(
        `RunnerJobService pending hint notify skipped: ${String(err)}`,
      );
    }
  }

  public static async notifyPendingJobForRow(row: Model): Promise<void> {
    if (row.runsOnGlobalRunner === true) {
      await Service.notifyPendingJobHint({ kind: "global" });
      return;
    }

    if (row.targetAgentId) {
      await Service.notifyPendingJobHint({
        kind: "runner",
        agentId: row.targetAgentId.toString(),
      });
    }

    if (row.targetKubernetesAiAgentId) {
      await Service.notifyPendingJobHint({
        kind: "k8s-agent",
        agentId: row.targetKubernetesAiAgentId.toString(),
      });
    }

    if (row.targetResourceAiAgentId) {
      await Service.notifyPendingJobHint({
        kind: "resource-agent",
        agentId: row.targetResourceAiAgentId.toString(),
      });
    }
  }

  private static runbookStepJobFinishedListener: RunbookStepJobFinishedListener | null =
    null;

  public static registerRunbookStepJobFinishedListener(
    listener: RunbookStepJobFinishedListener | null,
  ): void {
    Service.runbookStepJobFinishedListener = listener;
  }

  /*
   * Queues the next run of the execution whose step's job this was: it is
   * parked until then (#12161). Started and not awaited, as the terminal
   * signal is: the Runner's result never waits for it. A wake-up lost here
   * costs the run the wait until its next look (getRunnerJobNextLookAt).
   */
  public static wakeRunbookExecution(runbookExecutionId: unknown): void {
    const listener: RunbookStepJobFinishedListener | null =
      Service.runbookStepJobFinishedListener;

    if (!listener || !runbookExecutionId) {
      return;
    }

    listener({
      runbookExecutionId: new ObjectID(String(runbookExecutionId)),
    }).catch((err: unknown) => {
      logger.error(
        `Could not queue runbook execution ${String(runbookExecutionId)} after its step's job finished; it looks again at its next look.`,
      );
      logger.error(err);
    });
  }

  public static async publishTerminalSignal(jobId: string): Promise<void> {
    if (!Redis.isConnected()) {
      return;
    }

    const client: ClientType | null = Redis.getClient();

    if (!client) {
      return;
    }

    try {
      await client.publish(RUNNER_JOB_TERMINAL_CHANNEL, jobId);
    } catch (err) {
      logger.debug(
        `RunnerJobService terminal publish skipped for ${jobId}: ${String(err)}`,
      );
    }
  }

  public static async ensureTerminalSubscriber(): Promise<boolean> {
    if (!Redis.isConnected()) {
      return false;
    }

    const client: ClientType | null = Redis.getClient();

    if (!client) {
      return false;
    }

    if (
      Service.terminalSubscribed &&
      ValkeySubscriptions.isListening(RUNNER_JOB_CHANNELS)
    ) {
      return true;
    }

    if (Service.terminalSubscriberReady) {
      return await Service.terminalSubscriberReady;
    }

    /*
     * Subscribed, but the connection dropped: it is subscribed again when
     * it is back (ValkeySubscriptions), not replaced - every waiting claim
     * asks (#12448), and none opens a connection. Meanwhile the claims
     * poll.
     */
    const epoch: number = Service.terminalSubscriptionEpoch;

    Service.terminalSubscriberReady = (async (): Promise<boolean> => {
      try {
        await ValkeySubscriptions.subscribe(
          RUNNER_JOB_CHANNELS,
          Service.onSubscriptionMessage,
        );

        // Disconnected while subscribing: not kept.
        if (Service.terminalSubscriptionEpoch !== epoch) {
          await ValkeySubscriptions.unsubscribe(
            RUNNER_JOB_CHANNELS,
            Service.onSubscriptionMessage,
          );
          return false;
        }

        Service.terminalSubscribed = true;

        if (!Service.shutdownRegistered) {
          Service.shutdownRegistered = true;
          GracefulShutdown.registerHandler(
            "RunnerJobService.terminalSubscriber",
            ShutdownPriority.Workers,
            async (): Promise<void> => {
              await Service.disconnectTerminalSubscriber();
            },
          );
        }

        // Subscribed, but the connection is down: polled until it is back.
        return ValkeySubscriptions.isListening(RUNNER_JOB_CHANNELS);
      } catch (err) {
        logger.debug(
          `RunnerJobService terminal Pub/Sub unavailable, using poll fallback: ${String(err)}`,
        );
        Service.terminalSubscribed = false;
        return false;
      } finally {
        Service.terminalSubscriberReady = null;
      }
    })();

    return await Service.terminalSubscriberReady;
  }

  /*
   * A job's terminal signal wakes its waiters; a job pending for a scope,
   * the claims waiting there.
   */
  private static readonly onSubscriptionMessage: ChannelHandler = (
    channel: string,
    message: string,
  ): void => {
    if (channel === RUNNER_JOB_PENDING_CHANNEL) {
      Service.wakePendingJobWatchers(message);
      return;
    }

    if (channel !== RUNNER_JOB_TERMINAL_CHANNEL) {
      return;
    }

    const callbacks: Set<() => void> | undefined =
      Service.terminalWaiters.get(message);

    if (!callbacks) {
      return;
    }

    for (const wake of Array.from(callbacks)) {
      wake();
    }
  };

  /*
   * Wait for a job to become pending for an AI agent (or the Runner pool):
   * the long poll of an agent's claim (AgentClaimLongPoll, #12448). Woken
   * through RUNNER_JOB_PENDING_CHANNEL, on whichever server the job was
   * enqueued; without Pub/Sub, the watch says to look again every
   * PENDING_JOB_RECHECK_WITHOUT_PUBSUB_MS instead. When the server starts
   * shutting down, every wait ends at once (releasePendingJobWatches), so
   * the HTTP server is not held up by claims waiting for work.
   */
  public static async watchPendingJobs(
    scope: PendingJobHintScope,
  ): Promise<PendingJobWatch> {
    Service.registerPendingJobWatchShutdown();

    const isSubscribed: boolean =
      !Service.pendingJobWatchesReleased &&
      (await Service.ensureTerminalSubscriber());

    const scopeName: string = Service.getHintScopeName(scope);
    // A job became pending since the watch began, or since the last wait.
    let isSignalled: boolean = false;
    let wakeWaiting: (() => void) | null = null;

    const onSignal: () => void = (): void => {
      isSignalled = true;

      if (wakeWaiting) {
        wakeWaiting();
      }
    };

    const watchers: Set<() => void> =
      Service.pendingJobWatchers.get(scopeName) || new Set<() => void>();
    watchers.add(onSignal);
    Service.pendingJobWatchers.set(scopeName, watchers);

    return {
      wait: (
        timeoutMs: number,
        signal?: AbortSignal | undefined,
      ): Promise<boolean> => {
        return new Promise<boolean>((resolve: (value: boolean) => void) => {
          if (Service.pendingJobWatchesReleased || signal?.aborted) {
            resolve(false);
            return;
          }

          if (isSignalled) {
            isSignalled = false;
            resolve(true);
            return;
          }

          const waitMs: number = Math.max(0, timeoutMs);
          // Without Pub/Sub, look again at the recheck interval.
          const recheckMs: number | null =
            !isSubscribed && waitMs > PENDING_JOB_RECHECK_WITHOUT_PUBSUB_MS
              ? PENDING_JOB_RECHECK_WITHOUT_PUBSUB_MS
              : null;
          let isSettled: boolean = false;

          const finish: (lookAgain: boolean) => void = (
            lookAgain: boolean,
          ): void => {
            if (isSettled) {
              return;
            }

            isSettled = true;
            clearTimeout(timer);
            signal?.removeEventListener("abort", onAbort);
            wakeWaiting = null;

            if (isSignalled) {
              isSignalled = false;
            }

            resolve(lookAgain && !Service.pendingJobWatchesReleased);
          };

          const onAbort: () => void = (): void => {
            finish(false);
          };

          const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
            finish(recheckMs !== null);
          }, recheckMs ?? waitMs);

          signal?.addEventListener("abort", onAbort, { once: true });
          wakeWaiting = (): void => {
            finish(true);
          };
        });
      },
      close: (): void => {
        const current: Set<() => void> | undefined =
          Service.pendingJobWatchers.get(scopeName);

        if (!current) {
          return;
        }

        current.delete(onSignal);

        if (current.size === 0) {
          Service.pendingJobWatchers.delete(scopeName);
        }
      },
    };
  }

  // A job became pending for this scope: every claim waiting there looks again.
  public static wakePendingJobWatchers(scopeName: string): void {
    const watchers: Set<() => void> | undefined =
      Service.pendingJobWatchers.get(scopeName);

    if (!watchers) {
      return;
    }

    for (const wake of Array.from(watchers)) {
      wake();
    }
  }

  /*
   * The server is shutting down: every claim waiting for work is answered
   * now (with no job), and none waits from here on.
   */
  public static releasePendingJobWatches(): void {
    Service.pendingJobWatchesReleased = true;

    for (const watchers of Array.from(Service.pendingJobWatchers.values())) {
      for (const wake of Array.from(watchers)) {
        wake();
      }
    }
  }

  // The server is shutting down (releasePendingJobWatches): no claim waits.
  public static arePendingJobWatchesReleased(): boolean {
    return Service.pendingJobWatchesReleased;
  }

  // For tests: claims may wait again, as on a server that just started.
  public static resetPendingJobWatchesForTests(): void {
    Service.pendingJobWatchesReleased = false;
    Service.pendingJobWatchers.clear();
  }

  /*
   * With the HTTP server, the first tier of a shutdown: its close waits for
   * the requests in flight, and a claim would otherwise hold it for as long
   * as it waits for work.
   */
  private static registerPendingJobWatchShutdown(): void {
    if (Service.pendingJobWatchShutdownRegistered) {
      return;
    }

    Service.pendingJobWatchShutdownRegistered = true;
    GracefulShutdown.registerHandler(
      "RunnerJobService.pendingJobWatches",
      ShutdownPriority.HttpServer,
      async (): Promise<void> => {
        Service.releasePendingJobWatches();
      },
    );
  }

  public static async disconnectTerminalSubscriber(): Promise<void> {
    Service.terminalSubscribed = false;
    Service.terminalSubscriberReady = null;
    Service.terminalSubscriptionEpoch++;

    // Given up at once; only the UNSUBSCRIBE is waited for, below.
    const unsubscribed: Promise<void> = ValkeySubscriptions.unsubscribe(
      RUNNER_JOB_CHANNELS,
      Service.onSubscriptionMessage,
    );

    for (const callbacks of Service.terminalWaiters.values()) {
      for (const wake of Array.from(callbacks)) {
        wake();
      }
    }
    Service.terminalWaiters.clear();

    await unsubscribed;
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    await Service.notifyPendingJobForRow(createdItem);

    return await super.onCreateSuccess(onCreate, createdItem);
  }

  /*
   * A job of a runbook run or of a fix about a private incident or alert,
   * only for those who see that record (RUNNER_JOB_READ_THROUGH); a job of
   * an AI run only for those who may read the run, and the private
   * incident or alert it is about (RUNNER_JOB_AI_RUN_KEY): a chat's only
   * for the person who asked. Every read OneUptime makes itself - the
   * Runners' claims, the AI pages' summaries - is made as OneUptime and is
   * not narrowed.
   */
  public static applyPrivacyFilters<T>(
    query: T,
    props: DatabaseCommonInteractionProps,
  ): T {
    return AIRunOutputReadFilter.applyToRunKey({
      query: PrivateRecordReadFilter.applyToPartKeys(
        query,
        props,
        RUNNER_JOB_READ_THROUGH,
      ),
      props: props,
      modelType: Model,
      column: RUNNER_JOB_AI_RUN_KEY,
    });
  }

  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<Model>,
  ): Promise<OnFind<Model>> {
    findBy.query = Service.applyPrivacyFilters(findBy.query, findBy.props);

    return { findBy, carryForward: null };
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<Model>,
  ): Promise<PositiveNumber> {
    countBy.query = Service.applyPrivacyFilters(countBy.query, countBy.props);

    return super.countBy(countBy);
  }

  /*
   * How many of the jobs `query` matches the caller may not read
   * (applyPrivacyFilters): another person's chat's, those about a private
   * incident or alert they don't see, those of a run or a fix that is gone.
   * Counted as OneUptime and then as the caller, so only the number leaves,
   * never anything of those jobs: what a page says it leaves out (the AI
   * Logs pages' commands). Null when the caller may not read Runner jobs
   * at all, which a page says on its own (CommandJobsNoAccess).
   */
  @CaptureSpan()
  public async countJobsHiddenFrom(data: {
    query: Query<Model>;
    props: DatabaseCommonInteractionProps;
  }): Promise<number | null> {
    let readable: number;

    try {
      readable = (
        await this.countBy({ query: { ...data.query }, props: data.props })
      ).toNumber();
    } catch (error) {
      if (error instanceof NotAuthorizedException) {
        return null;
      }

      throw error;
    }

    const every: number = (
      await this.countBy({ query: { ...data.query }, props: { isRoot: true } })
    ).toNumber();

    return Math.max(0, every - readable);
  }

  /*
   * The read hooks narrow by the run, the fix and the AI run a job names.
   * See DatabaseService.
   */
  public override getColumnsReadHooksNarrowBy(): Array<string> {
    return [
      ...RUNNER_JOB_READ_THROUGH.map((key: { column: string }): string => {
        return key.column;
      }),
      RUNNER_JOB_AI_RUN_KEY,
    ];
  }

  /*
   * Why the target Runner, by its own reported posture, will refuse this
   * kubectl WRITE — or null when nothing it reported rules the write out.
   * The rule is the Runner's own (KubectlWriteScope.getRefusal, the one the
   * Runner asks before it spawns kubectl), asked here with what the Runner
   * reported instead of what it was started with. Refusing here means
   * nothing is approved, enqueued or counted by the cluster's circuit
   * breaker only to be refused on the Runner (or answered Forbidden by the
   * API server). Each refusal names the setting to change where the
   * executor is configured (getRunnerWriteScopeSettings): the Kubernetes
   * agent chart's values.
   *
   * - writeNamespaces (aiAgent.remediation.namespaces, or the previous
   *   in-cluster Runner's aiAccess.remediation.namespaces) and podNamespace
   *   are the executor's scope; one that did not report one has none.
   * - allowNodeOperations === false (aiAgent.remediation.nodeOperations, or
   *   aiAccess.remediation.nodeOperations): no node operation. One that
   *   never said (absent) is not second-guessed.
   * - A write that names no namespace lands in the pod's own namespace: the
   *   executor runs in the cluster, with its own ServiceAccount (a Runner
   *   outside the cluster reached it with a Kubernetes runbook credential,
   *   whose kubeconfig defaulted to "default", until runbook credentials
   *   were removed).
   *
   * Reads, and commands the policy denies outright, are never refused for
   * scope.
   */
  public static getRunnerWriteScopeRefusal(data: {
    policy: KubectlPolicyResult;
    posture: KubernetesRunnerPosture | undefined;
    /*
     * Who runs the command, for the wording only (the rule is the same):
     * the Kubernetes AI agent, or the previous in-cluster Runner (absent).
     */
    executorKind?: KubernetesAiAccessExecutorKind | undefined;
  }): string | null {
    const { policy, posture } = data;

    if (
      !posture ||
      policy.tier === KubectlCommandTier.Read ||
      policy.tier === KubectlCommandTier.Denied
    ) {
      return null;
    }

    const refusal: KubectlWriteScopeRefusal | null =
      KubectlWriteScope.getRefusal({
        command: policy,
        writeNamespaces: posture.writeNamespaces || [],
        podNamespace: posture.podNamespace || null,
        allowNodeOperations: posture.allowNodeOperations !== false,
        usesCredential: false,
      });

    return refusal
      ? Service.describeRunnerWriteScopeRefusal(
          refusal,
          Service.getRunnerWriteScopeSettings(
            data.executorKind || "legacy_runner",
          ),
        )
      : null;
  }

  /*
   * Where the target's write scope is set, in the words a refusal uses —
   * two ways, by who runs the command:
   *
   * - the Kubernetes AI agent: the chart's aiAgent.remediation.* values;
   * - the previous in-cluster Runner an older chart installed: its values
   *   are aiAccess.remediation.*, and the way to change them now is to
   *   upgrade the chart to the AI agent, which replaces the Runner.
   */
  private static getRunnerWriteScopeSettings(
    executorKind: KubernetesAiAccessExecutorKind,
  ): RunnerWriteScopeSettings {
    if (executorKind === "ai_agent") {
      return {
        executor: "the cluster's Kubernetes AI agent",
        inClusterExecutor: "the cluster's Kubernetes AI agent",
        executorShort: "the AI agent",
        nodeOperationsOff: `it was installed with aiAgent.remediation.nodeOperations=false (${KUBECTL_ALLOW_NODE_OPERATIONS_ENV})`,
        allowNodeOperations:
          "upgrade the Kubernetes agent chart with --set aiAgent.remediation.nodeOperations=true",
        namespaces: `aiAgent.remediation.namespaces on the Kubernetes agent chart, ${KUBECTL_WRITE_NAMESPACES_ENV}`,
        addNamespace:
          "add it to aiAgent.remediation.namespaces and upgrade the Kubernetes agent chart",
      };
    }

    return {
      executor: "the cluster's Runner",
      inClusterExecutor: "the cluster's in-cluster Runner",
      executorShort: "the Runner",
      nodeOperationsOff: `its Kubernetes agent was installed with aiAccess.remediation.nodeOperations=false (${KUBECTL_ALLOW_NODE_OPERATIONS_ENV})`,
      allowNodeOperations:
        "upgrade the Kubernetes agent chart to the Kubernetes AI agent (it replaces the in-cluster Runner) with --set aiAgent.remediation.nodeOperations=true",
      namespaces: `aiAccess.remediation.namespaces on the Kubernetes agent chart, ${KUBECTL_WRITE_NAMESPACES_ENV}`,
      addNamespace:
        "upgrade the Kubernetes agent chart to the Kubernetes AI agent (it replaces the in-cluster Runner) and add it to aiAgent.remediation.namespaces",
    };
  }

  // A write-scope refusal, worded for whoever enqueued the command.
  private static describeRunnerWriteScopeRefusal(
    refusal: KubectlWriteScopeRefusal,
    settings: RunnerWriteScopeSettings,
  ): string {
    const command: string = `"${refusal.displayCommand}"`;
    const wouldRefuse: string = `so ${settings.executorShort} would refuse it. It was not enqueued.`;
    const executor: string = settings.executor;
    const Executor: string = `${executor.charAt(0).toUpperCase()}${executor.slice(1)}`;
    const scopeList: string = `${refusal.writeNamespaces
      .map((allowed: string) => {
        return `"${allowed}"`;
      })
      .join(", ")}: ${settings.namespaces}`;
    const namespace: string = refusal.namespace || "";
    const fix: string = refusal.fix ? ` ${refusal.fix}` : "";

    switch (refusal.code) {
      case "node_operations":
        return `${
          refusal.uncertainty === null
            ? `${command} changes a node`
            : `${Executor} cannot tell for certain whether ${command} changes a node (${refusal.uncertainty})`
        }, and ${executor} does not allow node operations (cordon, uncordon, drain, taint, or labelling, annotating or patching a Node): ${settings.nodeOperationsOff}, ${wouldRefuse}${fix} To let OneUptime AI change nodes, ${settings.allowNodeOperations}.`;
      case "objects_uncertain":
      case "namespace_uncertain":
        return `${Executor} cannot tell for certain which ${
          refusal.code === "namespace_uncertain" ? "namespace" : "objects"
        } ${command} changes (${refusal.uncertainty}), ${wouldRefuse}${fix}`;
      case "verb_mismatch":
        return `${Executor} reads the verb of ${command} as "${refusal.readVerb}", but the kubectl policy read "${refusal.policyVerb}", so it cannot tell for certain what the command changes, ${wouldRefuse}`;
      case "unnamed_namespace_objects":
        return `${command} would change Namespace objects without naming them (a selector, --all or no name at all), so ${executor} cannot tell whether one of them is ${
          refusal.podNamespace
            ? `"${refusal.podNamespace}", the namespace it runs in`
            : "outside the namespaces it lets OneUptime AI change"
        }, ${wouldRefuse}${fix}`;
      case "cluster_scoped":
        return `${command} changes ${refusal.clusterScopedKinds.join(
          ", ",
        )} objects, which are cluster-scoped: they live outside every namespace, so outside the namespaces ${executor} lets OneUptime AI change (${scopeList}) whatever -n says, ${wouldRefuse}`;
      case "all_namespaces":
        return `${command} would change every namespace, including ones ${executor} may not change, ${wouldRefuse}${fix}`;
      case "no_namespace":
        return `${command} names no namespace, and ${executor} reported no namespace of its own for kubectl to use there, ${wouldRefuse}${fix}`;
      case "own_namespace":
        return refusal.namespaceSource === "namespace_object"
          ? `${command} would change the Namespace object "${namespace}", the namespace ${settings.inClusterExecutor} itself runs in. OneUptime AI never changes it — a change there could reconfigure the Kubernetes agent or ${settings.executorShort} — ${wouldRefuse}`
          : `${command} would change namespace "${namespace}"${
              refusal.namespaceSource === "default_namespace"
                ? " (the command names none, so kubectl would use that one)"
                : ""
            }, the namespace ${settings.inClusterExecutor} itself runs in. OneUptime AI never changes it — a change there could scale away the Kubernetes agent or ${settings.executorShort} — ${wouldRefuse} Name the namespace of the workload to fix with -n <namespace>.`;
      case "outside_scope":
        return `${command} would change ${
          refusal.namespaceSource === "namespace_object"
            ? `the Namespace object "${namespace}" (a Namespace object is judged by its name; -n does not apply to it)`
            : `namespace "${namespace}"${
                refusal.namespaceSource === "default_namespace"
                  ? " (the command names none, so kubectl would use that one)"
                  : ""
              }`
        }, which is outside the namespaces ${executor} lets OneUptime AI change (${scopeList}), ${wouldRefuse} To let OneUptime AI change "${namespace}", ${settings.addNamespace}.`;
      default: {
        const unhandled: never = refusal.code;
        return unhandled;
      }
    }
  }

  @CaptureSpan()
  public async enqueue(data: {
    projectId: ObjectID;
    runbookExecutionId: ObjectID;
    stepId: string;
    stepType: RunbookStepType;
    /*
     * The one Runner that may claim the job - or, with runsOnGlobalRunner,
     * none: any global Runner may (GlobalRunnerChoice decided which).
     */
    targetAgentId?: ObjectID | undefined;
    runsOnGlobalRunner?: boolean | undefined;
    script: string;
    timeoutInMs: number;
    claimTimeoutInMs?: number | undefined;
    payload?: JSONObject | undefined;
  }): Promise<Model> {
    if (data.runsOnGlobalRunner) {
      /*
       * A job waits for one Runner or for the global Runners, never both:
       * a global job names no Runner, so no Runner of any project's own can
       * be handed it, and the global Runners are never handed a job aimed at
       * one Runner.
       */
      if (data.targetAgentId) {
        throw new BadDataException(
          "A step runs on the Runner it picked or on a global Runner, not both.",
        );
      }

      /*
       * The second check of what a global Runner may run (GlobalRunnerWork):
       * whatever decided to send the step here, only what can be kept apart
       * project by project on a shared host is ever written for one.
       */
      if (!canGlobalRunnersRunStepType(data.stepType)) {
        throw new BadDataException(
          `Global Runners do not run ${String(data.stepType)} steps. They run ${GLOBAL_RUNNER_STEP_TYPES.join(
            ", ",
          )} steps only.`,
        );
      }
    } else if (!data.targetAgentId) {
      throw new BadDataException(
        "targetAgentId is required to dispatch a step to a Runner.",
      );
    }

    if (!isRunnerExecutedStepType(data.stepType)) {
      throw new BadDataException(
        `Runner does not execute step type "${data.stepType}".`,
      );
    }

    /*
     * Each runner-executed type carries its instruction in exactly one place:
     * a script, or a structured payload. Enforced here rather than as a
     * required column because it is per-type — the column check would reject
     * an SSH job's empty script, which is the shape SSH jobs are supposed to
     * have. A job dispatched with neither would reach a Runner that has
     * nothing to do and report success, which looks identical to a step that
     * actually ran.
     */
    if (isPayloadCarryingStepType(data.stepType)) {
      if (!data.payload) {
        throw new BadDataException(
          `A ${data.stepType} job needs structured instructions to send to the Runner.`,
        );
      }
    } else if (!data.script) {
      throw new BadDataException(
        `A ${data.stepType} job needs a script for the Runner to execute.`,
      );
    }

    const claimDeadlineAt: Date = OneUptimeDate.addRemoveSeconds(
      OneUptimeDate.getCurrentDate(),
      Math.ceil((data.claimTimeoutInMs ?? DEFAULT_CLAIM_TIMEOUT_MS) / 1000),
    );

    const row: Model = new Model();
    row.projectId = data.projectId;
    row.runbookExecutionId = data.runbookExecutionId;
    row.origin = RunnerJobOrigin.Runbook;
    row.stepId = data.stepId;
    row.stepType = data.stepType;
    if (data.runsOnGlobalRunner) {
      row.runsOnGlobalRunner = true;
    } else {
      row.targetAgentId = data.targetAgentId!;
    }
    // The column is NOT NULL, so a payload-carrying job stores "" rather than null.
    row.script = data.script || "";
    if (data.payload) {
      row.payload = data.payload;
    }
    /*
     * A global Runner shares its time between every project, so it runs a
     * step for GLOBAL_RUNNER_MAX_EXECUTION_TIMEOUT_IN_MS at most, whatever
     * the step asked for. Stored on the job, which is what the Runner reads.
     */
    row.timeoutInMs = data.runsOnGlobalRunner
      ? Math.min(data.timeoutInMs, GLOBAL_RUNNER_MAX_EXECUTION_TIMEOUT_IN_MS)
      : data.timeoutInMs;
    row.status = RunnerJobStatus.Pending;
    row.claimDeadlineAt = claimDeadlineAt;

    return this.create({ data: row, props: { isRoot: true } });
  }

  /*
   * Enqueue a framed external MCP proxy call targeted strictly at one of the
   * project's own Runners (issue #13206).
   *
   * Security invariants enforced at this chokepoint:
   *  - Never runs on a Global Runner (runsOnGlobalRunner is always false, and
   *    target Runner is verified to have isGlobalRunner !== true).
   *  - Strict tenant isolation: the target Runner MUST belong to the exact
   *    same projectId.
   *  - Never targets an in-cluster Kubernetes-agent Runner (whose identity is
   *    minted via the telemetry ingestion key and only runs kubectl).
   *  - Enforces Project.enableAi (AiCommandKillSwitch) unless isConnectionTest
   *    is explicitly true (matching Test connection / Test access).
   *  - Payload carries only the validated, secret-free McpProxyRequest; sign-in
   *    headers are resolved ephemerally at claim time by RunnerIngressAPI.
   */
  @CaptureSpan()
  public async enqueueMcpProxyJob(data: {
    projectId: ObjectID;
    targetAgentId: ObjectID;
    request: McpProxyRequest;
    timeoutInMs: number;
    claimTimeoutInMs?: number | undefined;
    aiRunId?: ObjectID | undefined;
    isConnectionTest?: boolean | undefined;
  }): Promise<Model> {
    if (!data.projectId) {
      throw new BadDataException(
        "An MCP proxy job needs the project it belongs to.",
      );
    }

    if (!data.targetAgentId) {
      throw new BadDataException(
        "An MCP proxy job needs the Runner to send its request through. Select one of your project's own Runners.",
      );
    }

    const requestCheck: ValidationResult<McpProxyRequest> =
      validateMcpProxyRequest(data.request);

    if (!requestCheck.ok) {
      throw new BadDataException(requestCheck.error);
    }

    if (
      !data.isConnectionTest &&
      (await AiCommandKillSwitch.isAiOff(data.projectId))
    ) {
      throw new BadDataException(AI_COMMANDS_OFF_ENQUEUE_MESSAGE);
    }

    const targetRunner: Runner | null = await RunnerService.findOneBy({
      query: {
        _id: data.targetAgentId.toString(),
      },
      select: {
        _id: true,
        projectId: true,
        isGlobalRunner: true,
        name: true,
        hostInfo: true,
        canRunRunbooks: true,
      },
      props: { isRoot: true },
    });

    if (!targetRunner) {
      throw new BadDataException(
        "The target Runner was not found or it does not belong to this project.",
      );
    }

    if (targetRunner.isGlobalRunner === true) {
      throw new BadDataException(
        "Global Runners cannot proxy private-network or stdio MCP servers. Select one of your project's own Runners.",
      );
    }

    if (
      !targetRunner.projectId ||
      targetRunner.projectId.toString() !== data.projectId.toString()
    ) {
      throw new BadDataException(
        "The target Runner does not belong to this project.",
      );
    }

    if (RunnerServiceClass.isKubernetesAgentRunnerRow(targetRunner)) {
      throw new BadDataException(
        `Runner "${targetRunner.name}" is an in-cluster Kubernetes agent Runner and cannot proxy MCP requests. Select a standard project Runner.`,
      );
    }

    if (targetRunner.canRunRunbooks === false) {
      throw new BadDataException(
        "The target Runner is disabled for job execution. Enable it or select another project Runner.",
      );
    }

    const boundedTimeoutMs: number = clampMcpProxyTimeoutMs(data.timeoutInMs);
    const boundedClaimTimeoutMs: number = clampMcpProxyClaimTimeoutMs(
      data.claimTimeoutInMs,
    );

    const claimDeadlineAt: Date = OneUptimeDate.addRemoveSeconds(
      OneUptimeDate.getCurrentDate(),
      Math.ceil(boundedClaimTimeoutMs / 1000),
    );

    const payload: McpProxyRequest = {
      ...requestCheck.value,
      timeoutMs: boundedTimeoutMs,
      ...(data.isConnectionTest === true ? { isConnectionTest: true } : {}),
    };

    const row: Model = new Model();
    row.projectId = data.projectId;
    row.origin = RunnerJobOrigin.Runbook;
    if (data.aiRunId) {
      row.aiRunId = data.aiRunId;
    }
    row.stepId = `mcp-proxy-${payload.operation.toLowerCase()}-${payload.requestId.slice(0, 32)}`;
    row.stepType = RunbookStepType.McpProxy;
    row.targetAgentId = data.targetAgentId;
    row.runsOnGlobalRunner = false;
    row.script = "";
    row.payload = payload as unknown as JSONObject;
    row.timeoutInMs = boundedTimeoutMs;
    row.status = RunnerJobStatus.Pending;
    row.claimDeadlineAt = claimDeadlineAt;

    return this.create({ data: row, props: { isRoot: true } });
  }

  /*
   * Enqueue an ad-hoc AI-composed command as an AiRemediation-origin job.
   * This is a server-side chokepoint on the path an LLM's output takes to a
   * shell, so it re-validates what the tool layer already checked: step
   * type and the hard command denylist. The claim path then only serves
   * these jobs to Runners whose canRunAiCommands capability is on.
   *
   * On a Runner, OneUptime AI runs Bash on the Runner's own host and
   * nothing else: SSH to another host, with a runbook credential assigned
   * to the Runner, went with runbook credentials (AI_COMMAND_STEP_TYPES
   * names no SSH).
   */
  @CaptureSpan()
  public async enqueueAiCommand(data: {
    projectId: ObjectID;
    aiRunId: ObjectID;
    autoRemediationSuggestionId: ObjectID;
    stepId: string;
    stepType: RunbookStepType;
    targetAgentId: ObjectID;
    command: string;
    timeoutInMs: number;
    claimTimeoutInMs?: number | undefined;
  }): Promise<Model> {
    if (!data.targetAgentId) {
      throw new BadDataException(
        "targetAgentId is required to dispatch a command to a Runner.",
      );
    }

    if (!AI_COMMAND_STEP_TYPES.includes(data.stepType)) {
      throw new BadDataException(
        `AI remediation does not execute step type "${data.stepType}".`,
      );
    }

    /*
     * kubectl has its own policy and its own payload shape (an argv and a
     * cluster) — enqueueAiKubectlCommand owns it.
     */
    if (data.stepType === RunbookStepType.Kubectl) {
      throw new BadDataException(
        "Kubectl commands are enqueued through enqueueAiKubectlCommand.",
      );
    }

    /*
     * A resource command runs on that resource's own AI agent, never on a
     * Runner: this lane would target a Runner (targetAgentId), which must
     * never be handed one.
     */
    if (data.stepType === RunbookStepType.ResourceCommand) {
      throw new BadDataException(
        "Resource commands run on the resource's AI agent, never on a Runner, and are enqueued through enqueueAiResourceCommand.",
      );
    }

    const command: string = (data.command || "").trim();
    if (!command) {
      throw new BadDataException("An AI command job needs a command.");
    }

    const denyReason: string | null = CommandPolicy.getDenyReason(command);
    if (denyReason) {
      throw new BadDataException(
        `Denied by the remediation command policy: ${denyReason}.`,
      );
    }

    /*
     * Enable AI, read now: a plan approved before the project turned AI
     * off, or its next command, never reaches a Runner (AiCommandKillSwitch).
     */
    if (await AiCommandKillSwitch.isAiOff(data.projectId)) {
      throw new BadDataException(AI_COMMANDS_OFF_ENQUEUE_MESSAGE);
    }

    /*
     * The target must be one of this project's Runners, and never a
     * kubernetes-agent Runner. That Runner exists to run policy-tiered
     * kubectl with its own ServiceAccount: the claim path serves it kubectl
     * only, so a Bash job aimed at it would sit unclaimed until its
     * deadline after a human approved it — and its identity is minted with
     * the project's telemetry ingestion key, so it must never be handed
     * AI-composed shell work. Checked here, at the enqueue chokepoint, so an
     * already-stored plan is refused too.
     */
    const targetRunner: Runner | null = await RunnerService.findOneBy({
      query: {
        _id: data.targetAgentId.toString(),
        projectId: data.projectId,
      },
      select: { _id: true, name: true, hostInfo: true },
      props: { isRoot: true },
    });

    if (!targetRunner) {
      throw new BadDataException(
        "The target Runner was not found or it does not belong to this project.",
      );
    }

    // The one "is an agent row" rule: the name marker or an agent posture.
    if (RunnerServiceClass.isKubernetesAgentRunnerRow(targetRunner)) {
      throw new BadDataException(
        `Runner "${targetRunner.name}" is a cluster's in-cluster Runner: it runs kubectl through its cluster only, never ${data.stepType} commands. Target the Kubernetes cluster instead, or pick a Runner you created under Runbooks → Runners.`,
      );
    }

    /*
     * Project-wide hourly storm brake for the whole AI-command lane. It
     * lives HERE, at the single enqueue chokepoint, so it also bounds the
     * approved-plan and rollback paths — not just the FullAuto inline tool
     * that has its own pre-check for a friendlier message to the model.
     * Check-then-act, so a burst of concurrent runs can overshoot slightly;
     * the cap is a storm brake, not a quota. Resource commands share the
     * table and the origin but have their own brake, so they never count
     * here (see MAX_AI_RESOURCE_COMMAND_JOBS_PER_PROJECT_PER_HOUR).
     */
    const jobsInLastHour: number = (
      await this.countBy({
        query: {
          projectId: data.projectId,
          origin: RunnerJobOrigin.AiRemediation,
          stepType: QueryHelper.notEquals(RunbookStepType.ResourceCommand),
          createdAt: QueryHelper.greaterThan(OneUptimeDate.getSomeHoursAgo(1)),
        },
        props: { isRoot: true },
      })
    ).toNumber();

    if (jobsInLastHour >= MAX_AI_COMMAND_JOBS_PER_PROJECT_PER_HOUR) {
      throw new BadDataException(
        `This project has run ${jobsInLastHour} AI remediation commands in the last hour, which is its limit (${MAX_AI_COMMAND_JOBS_PER_PROJECT_PER_HOUR}). No further AI commands can run this hour.`,
      );
    }

    const claimDeadlineAt: Date = OneUptimeDate.addRemoveSeconds(
      OneUptimeDate.getCurrentDate(),
      Math.ceil((data.claimTimeoutInMs ?? DEFAULT_CLAIM_TIMEOUT_MS) / 1000),
    );

    const row: Model = new Model();
    row.projectId = data.projectId;
    row.origin = RunnerJobOrigin.AiRemediation;
    row.aiRunId = data.aiRunId;
    row.autoRemediationSuggestionId = data.autoRemediationSuggestionId;
    row.stepId = data.stepId;
    row.stepType = data.stepType;
    row.targetAgentId = data.targetAgentId;
    // Same layout the runbook step executors use: Bash carries the command as the script.
    row.script = command;
    row.timeoutInMs = data.timeoutInMs;
    row.status = RunnerJobStatus.Pending;
    row.claimDeadlineAt = claimDeadlineAt;

    return this.create({ data: row, props: { isRoot: true } });
  }

  /*
   * Enqueue ONE kubectl command OneUptime AI composed against a cluster.
   *
   * This is the server-side chokepoint between an LLM's output and a
   * cluster's API server, so it re-runs the kubectl policy regardless of
   * what the tool layer checked: Denied never enqueues, and an
   * investigation-origin job must be Read tier — an investigation can never
   * write, no matter which prompt produced the call. The Runner re-checks
   * the same policy on the argv it receives.
   *
   * The command travels as an argv in the payload (never a shell line) plus
   * the cluster. It carries no credential: kubectl uses the pod's own
   * ServiceAccount — which reaches whatever cluster that pod lives in. So a
   * job is only ever enqueued for the cluster's Kubernetes AI agent or the
   * in-cluster Runner OF THIS CLUSTER (its posture names the cluster), and
   * the payload carries the cluster's identifier so the claim path and the
   * Runner can refuse a job that reaches the wrong pod. (A Runner outside
   * the cluster reached it with a Kubernetes runbook credential until
   * runbook credentials were removed.)
   *
   * The target may be the cluster's Kubernetes AI agent (a KubernetesAiAgent
   * row, never a Runner): targetAgentId then names the agent row, and the
   * job is written with targetKubernetesAiAgentId instead, so only that
   * agent can claim it and no Runner ever sees it.
   *
   * It also re-reads the cluster's CURRENT AI access configuration, because
   * every caller acts on a snapshot (an investigation reads the cluster's
   * status once when it starts, a remediation run when it composes): the
   * target must still be the cluster's access target as resolved now
   * (KubernetesClusterAiAccessService.loadAccessTarget), an investigation's
   * reads need "Investigate with kubectl" still on, and a remediation run's
   * commands
   * (its reads included) need the cluster's fixes still enabled. An
   * operator who revokes or re-points access — or an agent that takes over
   * from a Runner — therefore stops an in-flight run at its next command.
   */
  @CaptureSpan()
  public async enqueueAiKubectlCommand(data: {
    projectId: ObjectID;
    /*
     * The AI run the command belongs to. Required for an investigation job;
     * absent only for the dashboard's access test (isAccessTest), which
     * runs a read command with no AI run behind it.
     */
    aiRunId?: ObjectID | undefined;
    origin: RunnerJobOrigin.AiInvestigation | RunnerJobOrigin.AiRemediation;
    autoRemediationSuggestionId?: ObjectID | undefined;
    kubernetesClusterId: ObjectID;
    stepId: string;
    /*
     * The cluster's access target: a Runner id, or the id of the cluster's
     * Kubernetes AI agent row (the status's runner.id either way).
     */
    targetAgentId: ObjectID;
    command: string;
    timeoutInMs: number;
    claimTimeoutInMs?: number | undefined;
    /*
     * The cluster AI page's "Test access" check. It is how an operator
     * verifies access BEFORE turning AI on, so it is exempt from the
     * investigation switch — never from the binding, the policy or the
     * read-only rule — and it is kept out of the project-wide investigation
     * brake (the test route has its own per-cluster and per-user limits),
     * so testing can never starve real incident investigations.
     */
    isAccessTest?: boolean | undefined;
  }): Promise<Model> {
    if (!data.targetAgentId) {
      throw new BadDataException(
        "targetAgentId is required to dispatch a kubectl command to a Runner.",
      );
    }

    if (!data.kubernetesClusterId) {
      throw new BadDataException(
        "kubernetesClusterId is required for a kubectl command.",
      );
    }

    if (
      data.origin !== RunnerJobOrigin.AiInvestigation &&
      data.origin !== RunnerJobOrigin.AiRemediation
    ) {
      throw new BadDataException(
        `A kubectl command job cannot have origin "${String(data.origin)}".`,
      );
    }

    if (
      data.origin === RunnerJobOrigin.AiRemediation &&
      !data.autoRemediationSuggestionId
    ) {
      throw new BadDataException(
        "A kubectl remediation job needs its auto-remediation suggestion.",
      );
    }

    const isAccessTest: boolean = data.isAccessTest === true;

    /*
     * The access test is the only kubectl job without an AI run, and it is
     * a read: that is what lets the investigation brake below count real
     * investigations only (rows with an AI run) without the test slipping
     * work past it under another name.
     */
    if (
      isAccessTest &&
      (data.origin !== RunnerJobOrigin.AiInvestigation || data.aiRunId)
    ) {
      throw new BadDataException(
        "An access test is a read-only check with no AI run behind it.",
      );
    }

    if (
      data.origin === RunnerJobOrigin.AiInvestigation &&
      !isAccessTest &&
      !data.aiRunId
    ) {
      throw new BadDataException(
        "An investigation kubectl job needs the AI run it belongs to.",
      );
    }

    const policy: KubectlPolicyResult = KubectlPolicy.evaluateCommand(
      data.command,
    );

    if (policy.tier === KubectlCommandTier.Denied) {
      throw new BadDataException(
        `Denied by the kubectl command policy: ${policy.reason}.`,
      );
    }

    if (
      data.origin === RunnerJobOrigin.AiInvestigation &&
      policy.tier !== KubectlCommandTier.Read
    ) {
      throw new BadDataException(
        `An investigation may only run read-only kubectl commands; "${policy.displayCommand}" would change the cluster (${policy.tier}).`,
      );
    }

    /*
     * Enable AI, read now (AiCommandKillSwitch). Test access is exempt: a
     * person checks a cluster's access with it before turning AI on.
     */
    if (!isAccessTest && (await AiCommandKillSwitch.isAiOff(data.projectId))) {
      throw new BadDataException(AI_COMMANDS_OFF_ENQUEUE_MESSAGE);
    }

    /*
     * The access test is bounded by its own route limits instead, and an
     * investigation's brake counts only rows with an AI run, so tests never
     * spend the budget real investigations share. Resource commands have
     * their own brake and never count here, so a busy hour on the project's
     * other infrastructure never starves the cluster lane.
     */
    if (!isAccessTest) {
      const hourlyCap: number =
        data.origin === RunnerJobOrigin.AiInvestigation
          ? MAX_AI_INVESTIGATION_COMMAND_JOBS_PER_PROJECT_PER_HOUR
          : MAX_AI_COMMAND_JOBS_PER_PROJECT_PER_HOUR;

      const jobsInLastHour: number = (
        await this.countBy({
          query: {
            projectId: data.projectId,
            origin: data.origin,
            stepType: QueryHelper.notEquals(RunbookStepType.ResourceCommand),
            createdAt: QueryHelper.greaterThan(
              OneUptimeDate.getSomeHoursAgo(1),
            ),
            ...(data.origin === RunnerJobOrigin.AiInvestigation
              ? { aiRunId: QueryHelper.notNull() }
              : {}),
          },
          props: { isRoot: true },
        })
      ).toNumber();

      if (jobsInLastHour >= hourlyCap) {
        throw new BadDataException(
          data.origin === RunnerJobOrigin.AiInvestigation
            ? `This project has run ${jobsInLastHour} AI investigation commands in the last hour, which is its limit (${hourlyCap}). No further cluster commands can run this hour.`
            : `This project has run ${jobsInLastHour} AI remediation commands in the last hour, which is its limit (${hourlyCap}). No further AI commands can run this hour.`,
        );
      }
    }

    /*
     * The cluster and the target Runner must both be THIS project's. The
     * cluster's identifier travels in the payload, and the Runner must be
     * that cluster's own in-cluster Runner, because its ServiceAccount
     * reaches only the cluster its pod lives in.
     */
    const cluster: KubernetesCluster | null =
      await KubernetesClusterService.findOneBy({
        query: {
          _id: data.kubernetesClusterId.toString(),
          projectId: data.projectId,
        },
        select: {
          _id: true,
          projectId: true,
          name: true,
          clusterIdentifier: true,
          aiAccessRunnerId: true,
          isAiInvestigationEnabled: true,
          aiRemediationMode: true,
        },
        props: { isRoot: true },
      });

    if (!cluster) {
      throw new BadDataException(
        "Kubernetes cluster not found or it does not belong to this project.",
      );
    }

    const clusterIdentifier: string = (cluster.clusterIdentifier || "").trim();
    const clusterLabel: string =
      cluster.name || clusterIdentifier || data.kubernetesClusterId.toString();

    /*
     * The cluster's access target as it resolves NOW. A target that is not
     * it — a Runner the cluster was re-pointed away from, or a Runner after
     * the cluster's Kubernetes AI agent came online — is refused below.
     */
    const loaded: LoadedKubernetesAiAccessTarget =
      await KubernetesClusterAiAccessService.loadAccessTarget({ cluster });

    const bindingRefusal: string | null = Service.getClusterBindingRefusal({
      cluster,
      clusterLabel,
      resolvedTargetId: getKubernetesAiAccessTargetId(loaded.target),
      targetAgentId: data.targetAgentId,
      requiredSwitch: await this.getRequiredClusterSwitch({
        projectId: data.projectId,
        origin: data.origin,
        aiRunId: data.aiRunId,
        isAccessTest,
      }),
    });

    if (bindingRefusal) {
      throw new BadDataException(bindingRefusal);
    }

    let posture: KubernetesRunnerPosture | undefined = undefined;
    let executorKind: KubernetesAiAccessExecutorKind;
    let targetKubernetesAiAgentId: ObjectID | undefined = undefined;

    if (loaded.target.type === "ai_agent") {
      const agent: KubernetesAiAgent = loaded.target.agent;

      /*
       * The agent row was read by (project, cluster), so it is this
       * cluster's: checked again here so the rule reads in one place.
       */
      if (
        agent.projectId?.toString() !== data.projectId.toString() ||
        agent.kubernetesClusterId?.toString() !==
          data.kubernetesClusterId.toString()
      ) {
        throw new BadDataException(
          `The Kubernetes AI agent this kubectl command names is not cluster "${clusterLabel}"'s, so it was not enqueued.`,
        );
      }

      posture = parseKubernetesAgentPosture(agent.posture);
      executorKind = "ai_agent";
      targetKubernetesAiAgentId = agent.id!;

      if (!isInClusterPostureForCluster(posture, clusterIdentifier)) {
        throw new BadDataException(
          `The Kubernetes AI agent has not reported that it runs in cluster "${
            clusterIdentifier || cluster.name || cluster.id?.toString()
          }", so this kubectl command was not enqueued. Wait for its next report (within a minute), or reset the agent on the cluster's AI agent page (AI → Agent).`,
        );
      }
    } else {
      /*
       * A Runner target: the Runner row the resolution read, which is the
       * cluster's bound Runner and so belongs to this project.
       */
      const targetRunner: Runner | null =
        loaded.target.type === "none" ? null : loaded.target.runner;

      if (!targetRunner) {
        throw new BadDataException(
          "The target Runner was not found or it does not belong to this project.",
        );
      }

      executorKind = "legacy_runner";

      posture = parseKubernetesRunnerPosture(targetRunner.hostInfo);

      if (!isInClusterPostureForCluster(posture, clusterIdentifier)) {
        throw new BadDataException(
          `A kubectl command can only run on the in-cluster Runner of cluster "${
            clusterIdentifier || cluster.name || cluster.id?.toString()
          }", and Runner "${targetRunner.name}" ${
            posture?.inCluster
              ? `is the in-cluster Runner of ${
                  posture.clusterIdentifier?.trim()
                    ? `cluster "${posture.clusterIdentifier.trim()}"`
                    : "an unnamed cluster"
                }`
              : "has not reported that it runs in it"
          }. Install the Kubernetes AI agent on the cluster: the Kubernetes agent chart installs it, and it replaces the in-cluster Runner.`,
        );
      }
    }

    /*
     * A remediation write the target's own posture says it will refuse — a
     * namespace outside its write scope, its own namespace, or a node
     * operation its chart did not grant — is refused here, before it can be
     * approved, enqueued or counted by the cluster's circuit breaker, with
     * the setting that would allow it. Reads are never refused for scope.
     * A job lands in the pod's own namespace when it names none — for the
     * agent exactly as for the in-cluster Runner.
     */
    if (data.origin === RunnerJobOrigin.AiRemediation) {
      const scopeRefusal: string | null = Service.getRunnerWriteScopeRefusal({
        policy,
        posture,
        executorKind,
      });

      if (scopeRefusal) {
        throw new BadDataException(scopeRefusal);
      }
    }

    const claimDeadlineAt: Date = OneUptimeDate.addRemoveSeconds(
      OneUptimeDate.getCurrentDate(),
      Math.ceil((data.claimTimeoutInMs ?? DEFAULT_CLAIM_TIMEOUT_MS) / 1000),
    );

    const row: Model = new Model();
    row.projectId = data.projectId;
    row.origin = data.origin;
    if (data.aiRunId) {
      row.aiRunId = data.aiRunId;
    }
    if (data.autoRemediationSuggestionId) {
      row.autoRemediationSuggestionId = data.autoRemediationSuggestionId;
    }
    row.kubernetesClusterId = data.kubernetesClusterId;
    row.stepId = data.stepId;
    row.stepType = RunbookStepType.Kubectl;
    /*
     * Exactly one target: the agent's row, or the Runner. targetAgentId has
     * a foreign key to Runner, so it stays empty for the agent.
     */
    if (targetKubernetesAiAgentId) {
      row.targetKubernetesAiAgentId = targetKubernetesAiAgentId;
    } else {
      row.targetAgentId = data.targetAgentId;
    }
    row.script = "";
    row.payload = {
      args: policy.args,
      displayCommand: policy.displayCommand,
      tier: policy.tier,
      kubernetesClusterId: data.kubernetesClusterId.toString(),
      ...(clusterIdentifier ? { clusterIdentifier } : {}),
    };
    row.timeoutInMs = data.timeoutInMs;
    row.status = RunnerJobStatus.Pending;
    row.claimDeadlineAt = claimDeadlineAt;

    return this.create({ data: row, props: { isRoot: true } });
  }

  /*
   * Which of the cluster's AI switches must still be on for this kubectl
   * job, or null for none (the access test, which is how an operator checks
   * access before turning AI on).
   *
   * A remediation job needs remediation. A read-only (investigation-origin)
   * job follows the run it belongs to: a remediation run reads the cluster
   * it may fix through the same read-only lane — even when the operator
   * left investigation off — so its reads need remediation, and every
   * other run's reads need the investigation switch.
   */
  private async getRequiredClusterSwitch(data: {
    projectId: ObjectID;
    origin: RunnerJobOrigin;
    aiRunId?: ObjectID | undefined;
    isAccessTest: boolean;
  }): Promise<"investigation" | "remediation" | null> {
    if (data.origin === RunnerJobOrigin.AiRemediation) {
      return "remediation";
    }

    if (data.isAccessTest || !data.aiRunId) {
      return null;
    }

    const run: AIRun | null = await AIRunService.findOneBy({
      query: {
        _id: data.aiRunId.toString(),
        projectId: data.projectId,
      },
      select: { _id: true, runType: true },
      props: { isRoot: true },
    });

    return run?.runType && REMEDIATION_RUN_TYPES.includes(run.runType)
      ? "remediation"
      : "investigation";
  }

  /*
   * Why a kubectl job may NOT be enqueued for this cluster as it is
   * configured right now, or null when it may. Pure, so the rule reads in
   * one place: the job must go to the cluster's CURRENT access target
   * (resolvedTargetId, from resolveKubernetesAiAccessTarget), and the
   * capability it is for must still be switched on.
   */
  public static getClusterBindingRefusal(data: {
    cluster: KubernetesCluster;
    clusterLabel: string;
    // The cluster's access target as it resolves now; null when none.
    resolvedTargetId: string | null;
    targetAgentId: ObjectID;
    // The switch that must still be on; null for the access test.
    requiredSwitch: "investigation" | "remediation" | null;
  }): string | null {
    const { cluster, clusterLabel } = data;

    if (
      !data.resolvedTargetId ||
      data.resolvedTargetId !== data.targetAgentId.toString()
    ) {
      return `Cluster "${clusterLabel}" is no longer reached through this Runner or agent (its AI access changed on the cluster's AI agent page (AI → Agent), or its Kubernetes AI agent took over), so this kubectl command was not enqueued.`;
    }

    if (
      data.requiredSwitch === "investigation" &&
      cluster.isAiInvestigationEnabled !== true
    ) {
      return `"Investigate with kubectl" is turned off for cluster "${clusterLabel}", so this investigation command was not enqueued.`;
    }

    if (
      data.requiredSwitch === "remediation" &&
      !ENABLED_REMEDIATION_MODES.includes(
        cluster.aiRemediationMode as KubernetesAiRemediationMode,
      )
    ) {
      return `AI fixes are turned off for cluster "${clusterLabel}", so this kubectl command was not enqueued.`;
    }

    return null;
  }

  /*
   * Enqueue ONE command OneUptime AI composed for an infrastructure
   * resource — a Docker or Podman host, a Docker Swarm, Proxmox, VMware or
   * Ceph cluster, a database server or a host — for that resource's AI
   * agent (a ResourceAiAgent row, never a Runner).
   *
   * The server-side chokepoint between an LLM's output and a resource, in
   * the order enqueueAiKubectlCommand checks a cluster command:
   *
   *  1. the call itself: a resource type and id, an AI origin, the
   *     suggestion a remediation job belongs to, the run an investigation
   *     job belongs to (the access test alone has none, and is a read);
   *  2. the resource command policy, re-run whatever the tool layer
   *     checked: Denied never enqueues, and an investigation-origin job must
   *     be Read tier — an investigation can never write; then Enable AI,
   *     the project's kill switch, read now (AiCommandKillSwitch);
   *  3. the project's hourly brake for resource commands (investigations
   *     and remediation counted apart, on ResourceCommand rows only);
   *  4. the resource must be this project's;
   *  5. the target is re-resolved NOW: the resource's online agent
   *     (ResourceAiAgentService.findOnlineAgentForResource), and the agent
   *     the caller named, if any, must still be it;
   *  6. the switch the job needs must still be on: an investigation's reads
   *     need the resource's investigation switch (a remediation run's reads
   *     its fixes), and a remediation job needs its fixes (mode not
   *     Disabled) — so an operator who turns AI off stops an in-flight run
   *     at its next command;
   *  7. no credential: the agent uses only its own environment's;
   *  8. the agent's reported posture must be for this resource type and
   *     name the identity it registered with (the payload carries it, and
   *     the agent refuses a job for any other), and a write must fit it:
   *     ONEUPTIME_AI_ALLOW_WRITES on, ONEUPTIME_AI_WRITE_TARGETS and the
   *     agent's protected targets respected (ResourceCommandPolicy.
   *     getWriteScopeRefusal, the rule the agent itself applies).
   *
   * The command travels as an argv (never a shell line) in a
   * ResourceCommandJobPayload, and the row names the agent in
   * targetResourceAiAgentId, so only that agent can claim it. Every
   * refusal is a ResourceCommandEnqueueRefusedException saying which rule.
   */
  @CaptureSpan()
  public async enqueueAiResourceCommand(data: {
    projectId: ObjectID;
    /*
     * The AI run the command belongs to. Required for an investigation
     * job; absent only for the resource AI page's access test.
     */
    aiRunId?: ObjectID | undefined;
    origin: RunnerJobOrigin.AiInvestigation | RunnerJobOrigin.AiRemediation;
    autoRemediationSuggestionId?: ObjectID | undefined;
    resourceType: AiResourceType;
    resourceId: ObjectID;
    stepId: string;
    /*
     * The agent the caller expects to run the command (its status's
     * agent.agentId). Refused when the resource's online agent is another
     * one now. Absent: whichever agent is the resource's online one.
     */
    targetResourceAiAgentId?: ObjectID | undefined;
    command: string;
    timeoutInMs: number;
    claimTimeoutInMs?: number | undefined;
    /*
     * Never honoured: a resource's agent is never given a credential. Taken
     * only so a plan step that carries one is refused, never silently
     * dropped.
     */
    credentialId?: string | undefined;
    /*
     * The resource AI page's "Test connection" check: a read with no AI run
     * behind it, exempt from the investigation switch and the brake —
     * never from the policy, the binding or the read-only rule.
     */
    isAccessTest?: boolean | undefined;
  }): Promise<Model> {
    // 1. The call itself.
    if (!isAiResourceType(data.resourceType)) {
      throw new ResourceCommandEnqueueRefusedException(
        "invalid_request",
        `A resource command needs a resource type; "${String(
          data.resourceType,
        )}" is not one.`,
      );
    }

    const info: AiResourceTypeInfo = AI_RESOURCE_TYPE_INFO[data.resourceType];
    const noun: string = describeResourceNoun(data.resourceType);

    if (!data.resourceId) {
      throw new ResourceCommandEnqueueRefusedException(
        "invalid_request",
        `resourceId is required for a command on a ${noun}.`,
      );
    }

    if (
      data.origin !== RunnerJobOrigin.AiInvestigation &&
      data.origin !== RunnerJobOrigin.AiRemediation
    ) {
      throw new ResourceCommandEnqueueRefusedException(
        "invalid_request",
        `A resource command job cannot have origin "${String(data.origin)}".`,
      );
    }

    if (
      data.origin === RunnerJobOrigin.AiRemediation &&
      !data.autoRemediationSuggestionId
    ) {
      throw new ResourceCommandEnqueueRefusedException(
        "invalid_request",
        "A resource remediation job needs its auto-remediation suggestion.",
      );
    }

    const isAccessTest: boolean = data.isAccessTest === true;

    if (
      isAccessTest &&
      (data.origin !== RunnerJobOrigin.AiInvestigation || data.aiRunId)
    ) {
      throw new ResourceCommandEnqueueRefusedException(
        "invalid_request",
        "An access test is a read-only check with no AI run behind it.",
      );
    }

    if (
      data.origin === RunnerJobOrigin.AiInvestigation &&
      !isAccessTest &&
      !data.aiRunId
    ) {
      throw new ResourceCommandEnqueueRefusedException(
        "invalid_request",
        "An investigation resource command job needs the AI run it belongs to.",
      );
    }

    // 2. The policy, whatever the tool layer decided.
    const policy: ResourceCommandPolicyResult =
      ResourceCommandPolicy.evaluateCommand({
        resourceType: data.resourceType,
        command: data.command,
      });

    if (policy.tier === ResourceCommandTier.Denied) {
      throw new ResourceCommandEnqueueRefusedException(
        "policy_denied",
        `Denied by the ${noun} command policy: ${policy.reason}.`,
      );
    }

    if (
      data.origin === RunnerJobOrigin.AiInvestigation &&
      policy.tier !== ResourceCommandTier.Read
    ) {
      throw new ResourceCommandEnqueueRefusedException(
        "not_read_only",
        `An investigation may only run read-only commands; "${policy.displayCommand}" would change the ${noun} (${policy.tier}).`,
      );
    }

    /*
     * 2b. Enable AI, read now (AiCommandKillSwitch): a plan approved before
     * the project turned AI off, its next command or its rollback never
     * reaches the agent. Test connection is exempt: a person checks an
     * agent with it before turning AI on.
     */
    if (!isAccessTest && (await AiCommandKillSwitch.isAiOff(data.projectId))) {
      throw new ResourceCommandEnqueueRefusedException(
        "ai_disabled",
        AI_COMMANDS_OFF_ENQUEUE_MESSAGE,
      );
    }

    /*
     * 2c. A dry run OneUptime asks for before a fix is approved (its step id
     * says so) must be exactly that: a fix's job that reads, checking one
     * change. Its brake is its own, so the step id is never trusted alone.
     */
    const isPlanDryRun: boolean = data.stepId.startsWith(
      DRY_RUN_COMMAND_STEP_ID_PREFIX,
    );

    if (
      isPlanDryRun &&
      (data.origin !== RunnerJobOrigin.AiRemediation ||
        policy.tier !== ResourceCommandTier.Read ||
        !readCloudDryRunChange({
          resourceType: data.resourceType,
          command: policy.displayCommand,
        }))
    ) {
      throw new ResourceCommandEnqueueRefusedException(
        "invalid_request",
        `A fix's dry run checks one change and changes nothing; "${policy.displayCommand}" is not a dry run of a change.`,
      );
    }

    // 3. The hourly brake, on resource commands only.
    if (!isAccessTest) {
      const hourlyCap: number = isPlanDryRun
        ? MAX_AI_DRY_RUN_RESOURCE_COMMAND_JOBS_PER_PROJECT_PER_HOUR
        : data.origin === RunnerJobOrigin.AiInvestigation
          ? MAX_AI_INVESTIGATION_RESOURCE_COMMAND_JOBS_PER_PROJECT_PER_HOUR
          : MAX_AI_RESOURCE_COMMAND_JOBS_PER_PROJECT_PER_HOUR;

      const jobsInLastHour: number = (
        await this.countBy({
          query: {
            projectId: data.projectId,
            origin: data.origin,
            stepType: RunbookStepType.ResourceCommand,
            createdAt: QueryHelper.greaterThan(
              OneUptimeDate.getSomeHoursAgo(1),
            ),
            ...(data.origin === RunnerJobOrigin.AiInvestigation
              ? { aiRunId: QueryHelper.notNull() }
              : {}),
            /*
             * A fix's dry runs count apart from its changes: each against
             * its own brake.
             */
            ...(data.origin === RunnerJobOrigin.AiRemediation
              ? {
                  stepId: isPlanDryRun
                    ? QueryHelper.startsWith(DRY_RUN_COMMAND_STEP_ID_PREFIX)
                    : QueryHelper.notWildcard(
                        `${DRY_RUN_COMMAND_STEP_ID_PREFIX}*`,
                      ),
                }
              : {}),
          },
          props: { isRoot: true },
        })
      ).toNumber();

      if (jobsInLastHour >= hourlyCap) {
        throw new ResourceCommandEnqueueRefusedException(
          "hourly_limit",
          isPlanDryRun
            ? `This project has run ${jobsInLastHour} dry runs of proposed fixes on its infrastructure in the last hour, which is its limit (${hourlyCap}). No further dry runs can run this hour; the fixes themselves are not held back.`
            : data.origin === RunnerJobOrigin.AiInvestigation
              ? `This project has run ${jobsInLastHour} AI investigation commands on its infrastructure in the last hour, which is its limit (${hourlyCap}). No further infrastructure commands can run this hour.`
              : `This project has run ${jobsInLastHour} AI remediation commands on its infrastructure in the last hour, which is its limit (${hourlyCap}). No further AI commands can run on its infrastructure this hour.`,
        );
      }
    }

    // 4 + 5. The resource, and the agent it is reached through NOW.
    const loaded: LoadedResourceAiAccessTarget =
      await ResourceAiAccessService.loadAccessTarget({
        projectId: data.projectId,
        resourceType: data.resourceType,
        resourceId: data.resourceId,
      });

    if (!loaded.resource) {
      throw new ResourceCommandEnqueueRefusedException(
        "resource_not_found",
        `${info.displayName} not found or it does not belong to this project.`,
      );
    }

    const bindingRefusal: {
      code: ResourceCommandEnqueueRefusalCode;
      message: string;
    } | null = Service.getResourceBindingRefusal({
      resource: loaded.resource,
      agent: loaded.agent,
      targetResourceAiAgentId: data.targetResourceAiAgentId,
      credentialId: data.credentialId,
      // 6. The switch this job needs.
      requiredSwitch: await this.getRequiredClusterSwitch({
        projectId: data.projectId,
        origin: data.origin,
        aiRunId: data.aiRunId,
        isAccessTest,
      }),
    });

    if (bindingRefusal) {
      throw new ResourceCommandEnqueueRefusedException(
        bindingRefusal.code,
        bindingRefusal.message,
      );
    }

    const agent: ResourceAiAgent = loaded.agent!;
    const resourceLabel: string = loaded.resource.name;

    // 8. The agent's own posture: this resource, and room for the write.
    const posture: ResourceAiAgentPosture | null = parseResourceAiAgentPosture(
      agent.posture,
    );
    const resourceIdentifier: string = (
      agent.resourceIdentifier ||
      posture?.resourceIdentifier ||
      ""
    ).trim();

    if (
      !posture ||
      posture.resourceType !== data.resourceType ||
      !resourceIdentifier
    ) {
      throw new ResourceCommandEnqueueRefusedException(
        "agent_posture_mismatch",
        `The ${info.agentDisplayName} has not reported that it serves ${noun} "${resourceLabel}", so this command was not enqueued. Wait for its next report (within a minute), or reset the agent on ${getResourceAiAgentPage(
          data.resourceType,
        )}.`,
      );
    }

    if (policy.tier !== ResourceCommandTier.Read) {
      const scopeRefusal: string | null =
        ResourceCommandPolicy.getWriteScopeRefusal({
          result: policy,
          allowWrites: posture.allowWrites === true,
          writeTargets: posture.writeTargets,
          protectedTargets: posture.protectedTargets,
          resourceType: data.resourceType,
        });

      if (scopeRefusal) {
        throw new ResourceCommandEnqueueRefusedException(
          "write_scope",
          `${scopeRefusal} It was not enqueued.`,
        );
      }
    }

    /*
     * 9. A cloud change names a resource of the account's own inventory,
     * and so does the change a dry run checks (CloudAiTargets.checkChange
     * answers a plain read at once, without a lookup).
     */
    if (isCloudAiResourceType(data.resourceType)) {
      const inventory: CloudChangeTargetCheck =
        await CloudAiTargets.checkChange({
          projectId: data.projectId,
          resourceType: data.resourceType,
          cloudAccountId: loaded.resource.id,
          tier: policy.tier,
          command: policy.displayCommand,
        });

      if (inventory.refusal) {
        throw new ResourceCommandEnqueueRefusedException(
          "target_not_in_inventory",
          `${inventory.refusal} It was not enqueued.`,
        );
      }
    }

    const claimDeadlineAt: Date = OneUptimeDate.addRemoveSeconds(
      OneUptimeDate.getCurrentDate(),
      Math.ceil((data.claimTimeoutInMs ?? DEFAULT_CLAIM_TIMEOUT_MS) / 1000),
    );

    const payload: ResourceCommandJobPayload = {
      resourceType: data.resourceType,
      resourceId: loaded.resource.id.toString(),
      resourceIdentifier,
      program: policy.program,
      args: policy.args,
      displayCommand: policy.displayCommand,
      tier: policy.tier,
    };

    const row: Model = new Model();
    row.projectId = data.projectId;
    row.origin = data.origin;
    if (data.aiRunId) {
      row.aiRunId = data.aiRunId;
    }
    if (data.autoRemediationSuggestionId) {
      row.autoRemediationSuggestionId = data.autoRemediationSuggestionId;
    }
    row.stepId = data.stepId;
    row.stepType = RunbookStepType.ResourceCommand;
    /*
     * The one target: the resource's agent row. targetAgentId (a Runner)
     * and targetKubernetesAiAgentId stay empty, so no Runner and no
     * Kubernetes AI agent can ever claim it.
     */
    row.targetResourceAiAgentId = agent.id!;
    row.resourceType = data.resourceType;
    row.resourceId = loaded.resource.id;
    row.script = "";
    row.payload = payload as unknown as JSONObject;
    row.timeoutInMs = data.timeoutInMs;
    row.status = RunnerJobStatus.Pending;
    row.claimDeadlineAt = claimDeadlineAt;

    return this.create({ data: row, props: { isRoot: true } });
  }

  /*
   * Why a resource command may NOT be enqueued for this resource as it is
   * configured right now, or null when it may. Pure, so the rule reads in
   * one place: the resource must have an online agent (the one the caller
   * named, when it named one) that is this resource's, the switch the job
   * needs must still be on, and no credential may travel with it.
   */
  public static getResourceBindingRefusal(data: {
    resource: ResourceAiAccessRow;
    // The resource's ONLINE agent right now, or null.
    agent: ResourceAiAgent | null;
    targetResourceAiAgentId?: ObjectID | undefined;
    credentialId?: string | undefined;
    // The switch that must still be on; null for the access test.
    requiredSwitch: "investigation" | "remediation" | null;
  }): { code: ResourceCommandEnqueueRefusalCode; message: string } | null {
    const { resource, agent } = data;
    const info: AiResourceTypeInfo =
      AI_RESOURCE_TYPE_INFO[resource.resourceType];
    const noun: string = describeResourceNoun(resource.resourceType);
    const label: string = resource.name;

    if (!agent || !agent.id) {
      return {
        code: "agent_not_online",
        message: `${noun.charAt(0).toUpperCase()}${noun.slice(1)} "${label}" has no online ${info.agentDisplayName}, so this command was not enqueued. ${getResourceAiAgentInstallNextStep(
          {
            resourceType: resource.resourceType,
            resourceId: resource.id.toString(),
            identifier: resource.identifier,
          },
        )} Already installed? Check that its container is running and can reach your OneUptime URL.`,
      };
    }

    if (
      agent.projectId?.toString() !== resource.projectId.toString() ||
      agent.resourceType !== resource.resourceType ||
      agent.resourceId?.toString() !== resource.id.toString() ||
      (data.targetResourceAiAgentId &&
        data.targetResourceAiAgentId.toString() !== agent.id.toString())
    ) {
      return {
        code: "agent_changed",
        message: `${noun.charAt(0).toUpperCase()}${noun.slice(1)} "${label}" is no longer reached through this ${info.agentDisplayName} (the agent was reset or replaced), so this command was not enqueued.`,
      };
    }

    if (
      data.requiredSwitch === "investigation" &&
      resource.isAiInvestigationEnabled !== true
    ) {
      return {
        code: "switch_off",
        message: `AI investigation is turned off for ${noun} "${label}", so this investigation command was not enqueued.`,
      };
    }

    if (
      data.requiredSwitch === "remediation" &&
      !ENABLED_RESOURCE_REMEDIATION_MODES.includes(resource.aiRemediationMode)
    ) {
      return {
        code: "switch_off",
        message: `AI fixes are turned off for ${noun} "${label}", so this command was not enqueued.`,
      };
    }

    if (data.credentialId) {
      return {
        code: "credential_refused",
        message: `${noun.charAt(0).toUpperCase()}${noun.slice(1)} "${label}" is reached through its ${info.agentDisplayName}, which uses only the credentials in its own environment and is never given one by OneUptime, so a command that names a credential was not enqueued.`,
      };
    }

    return null;
  }

  /*
   * The job this (execution, step) pair already produced, if any.
   *
   * A runbook execution runs inside a single BullMQ job, so a Worker restart
   * mid-step means the execution is re-delivered and RunRunbook walks back to
   * the same step — which is still persisted as Running. Without this lookup
   * the step would be dispatched a second time and the agent would run the
   * script again. The dispatcher calls this first: a terminal row is the
   * step's result, a live row is something to re-attach to.
   *
   * A step is dispatched at most once per execution, so the newest row is the
   * only one there can be; ordering is belt-and-braces against a torn write
   * from a previous release.
   */
  @CaptureSpan()
  public async findLatestJobForStep(data: {
    runbookExecutionId: ObjectID;
    stepId: string;
  }): Promise<Model | null> {
    const jobs: Array<Model> = await this.findBy({
      query: {
        runbookExecutionId: data.runbookExecutionId,
        stepId: data.stepId,
      },
      select: {
        _id: true,
        status: true,
        output: true,
        exitCode: true,
        errorMessage: true,
        createdAt: true,
        // A re-attached global job keeps the global window (StepExecutors).
        runsOnGlobalRunner: true,
      },
      sort: { createdAt: SortOrder.Descending },
      limit: 1,
      skip: 0,
      props: { isRoot: true },
    });

    return jobs[0] || null;
  }

  /*
   * Atomically claim the oldest Pending job in the agent's project targeted
   * at this specific agent. Uses FOR UPDATE SKIP LOCKED so concurrent agents
   * don't fight over the same row.
   */
  @CaptureSpan()
  public async claimNextJob(data: {
    agentId: ObjectID;
    projectId: ObjectID;
    leaseMs?: number | undefined;
    /*
     * Which job origins this Runner's capabilities entitle it to claim.
     * Defaults to runbook jobs only — the AiRemediation origin must be
     * asked for explicitly by the ingress after checking canRunAiCommands.
     */
    allowedOrigins?: Array<RunnerJobOrigin> | undefined;
    /*
     * Which step types this Runner may be handed. Undefined means every
     * runner-executed type (the historical contract); an explicit empty
     * list means nothing at all and returns null without touching the
     * database. The ingress narrows this for the kubernetes-agent Runner
     * (kubectl only) and for a Runner that declares its own list on the
     * claim, so an AI-composed shell command can never be leased by a pod
     * that only exists to run kubectl.
     */
    allowedStepTypes?: Array<RunbookStepType> | undefined;
  }): Promise<Model | null> {
    if (data.allowedStepTypes && data.allowedStepTypes.length === 0) {
      return null;
    }

    const hintScope: PendingJobHintScope = {
      kind: "runner",
      agentId: data.agentId.toString(),
    };
    const { isIdle, seqBefore } = await Service.checkIdleHint(hintScope);

    if (isIdle) {
      return null;
    }

    const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
      PostgresAppInstance.getDataSource();

    if (!dataSource) {
      throw new BadDataException("Database is not connected");
    }

    const leaseMs: number = data.leaseMs ?? DEFAULT_LEASE_MS;

    const allowedOrigins: Array<RunnerJobOrigin> =
      data.allowedOrigins && data.allowedOrigins.length > 0
        ? data.allowedOrigins
        : [RunnerJobOrigin.Runbook];

    const allowedStepTypes: Array<RunbookStepType> | null =
      data.allowedStepTypes ?? null;

    const sql: string = `
      WITH claimed AS (
        SELECT "_id" FROM "RunnerJob"
        WHERE "projectId" = $1::uuid
          AND "status" = $2
          AND "targetAgentId" = $3::uuid
          AND "origin" = ANY($6::text[])
          AND ($7::text[] IS NULL OR "stepType" = ANY($7::text[]))
          AND "claimDeadlineAt" > NOW()
          AND "deletedAt" IS NULL
        ORDER BY "createdAt" ASC
        LIMIT 1
        FOR UPDATE SKIP LOCKED
      )
      UPDATE "RunnerJob" j
      SET "status" = $4,
          "assignedAgentId" = $3::uuid,
          "claimedAt" = NOW(),
          "leaseExpiresAt" = NOW() + ($5 || ' milliseconds')::interval,
          "updatedAt" = NOW(),
          "version" = j."version" + 1
      FROM claimed
      WHERE j."_id" = claimed."_id"
      RETURNING j."_id", j."projectId", j."runbookExecutionId", j."origin",
                j."aiRunId", j."autoRemediationSuggestionId",
                j."stepId", j."stepType", j."targetAgentId", j."script",
                j."payload", j."timeoutInMs", j."status", j."claimedAt",
                j."leaseExpiresAt";
    `;

    const rows: Array<JSONObject> = unwrapRows(
      await dataSource.query(sql, [
        data.projectId.toString(),
        RunnerJobStatus.Pending,
        data.agentId.toString(),
        RunnerJobStatus.Claimed,
        leaseMs.toString(),
        allowedOrigins,
        allowedStepTypes,
      ]),
    );

    if (!rows || rows.length === 0) {
      await Service.markIdleHintIfUnchanged(
        hintScope,
        seqBefore,
        PENDING_HINT_IDLE_TTL_SECONDS,
      );
      return null;
    }

    const r: JSONObject = rows[0]!;
    const job: Model = new Model();
    job._id = String(r["_id"]);
    job.projectId = new ObjectID(String(r["projectId"]));
    if (r["runbookExecutionId"]) {
      job.runbookExecutionId = new ObjectID(String(r["runbookExecutionId"]));
    }
    job.origin = (r["origin"] as RunnerJobOrigin) || RunnerJobOrigin.Runbook;
    if (r["aiRunId"]) {
      job.aiRunId = new ObjectID(String(r["aiRunId"]));
    }
    if (r["autoRemediationSuggestionId"]) {
      job.autoRemediationSuggestionId = new ObjectID(
        String(r["autoRemediationSuggestionId"]),
      );
    }
    job.stepId = String(r["stepId"]);
    job.stepType = r["stepType"] as RunbookStepType;
    job.targetAgentId = new ObjectID(String(r["targetAgentId"]));
    job.script = String(r["script"]);
    if (r["payload"] && typeof r["payload"] === "object") {
      job.payload = r["payload"] as JSONObject;
    }
    job.timeoutInMs = Number(r["timeoutInMs"]);
    job.status = r["status"] as RunnerJobStatus;
    if (r["claimedAt"]) {
      job.claimedAt = new Date(String(r["claimedAt"]));
    }
    if (r["leaseExpiresAt"]) {
      job.leaseExpiresAt = new Date(String(r["leaseExpiresAt"]));
    }
    job.assignedAgentId = data.agentId;
    return job;
  }

  /*
   * Atomically claim, for a global Runner, the oldest Pending job that waits
   * for any global Runner (runsOnGlobalRunner) - from whichever project.
   * FOR UPDATE SKIP LOCKED, so global Runners claiming at once never take
   * the same job.
   *
   * What keeps one project's steps apart from another's here:
   *
   *   - only a job written for the global Runners is ever served (never one
   *     aimed at a project's own Runner), only a runbook's own step, and
   *     only a type a global Runner runs (GlobalRunnerWork) - the request
   *     may narrow that list, never widen it;
   *   - never a job of a project that has turned global Runners off
   *     (Project.useGlobalRunners), read on this claim, so turning them off
   *     also holds the steps already waiting;
   *   - never more than MAX_GLOBAL_RUNNER_JOBS_PER_PROJECT of one project's
   *     jobs at once, so no project keeps the global Runners to itself;
   *   - the job comes back with its own project's id, which is the only
   *     project the ingress then reads secrets and inputs from.
   */
  @CaptureSpan()
  public async claimNextGlobalJob(data: {
    agentId: ObjectID;
    leaseMs?: number | undefined;
    allowedStepTypes?: Array<RunbookStepType> | undefined;
  }): Promise<Model | null> {
    const stepTypes: Array<RunbookStepType> = (
      data.allowedStepTypes ?? [...GLOBAL_RUNNER_STEP_TYPES]
    ).filter((stepType: RunbookStepType): boolean => {
      return canGlobalRunnersRunStepType(stepType);
    });

    if (stepTypes.length === 0) {
      return null;
    }

    const globalHintScope: PendingJobHintScope = { kind: "global" };
    const { isIdle, seqBefore } = await Service.checkIdleHint(globalHintScope);

    if (isIdle) {
      return null;
    }

    const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
      PostgresAppInstance.getDataSource();

    if (!dataSource) {
      throw new BadDataException("Database is not connected");
    }

    const leaseMs: number = data.leaseMs ?? DEFAULT_LEASE_MS;

    const sql: string = `
      WITH claimed AS (
        SELECT j."_id" FROM "RunnerJob" j
        WHERE j."runsOnGlobalRunner" = true
          AND j."targetAgentId" IS NULL
          AND j."status" = $1
          AND j."origin" = $2
          AND j."stepType" = ANY($3::text[])
          AND j."claimDeadlineAt" > NOW()
          AND j."deletedAt" IS NULL
          AND EXISTS (
            SELECT 1 FROM "Project" p
            WHERE p."_id" = j."projectId"
              AND p."useGlobalRunners" = true
              AND p."deletedAt" IS NULL
          )
          AND (
            SELECT COUNT(*) FROM "RunnerJob" r
            WHERE r."projectId" = j."projectId"
              AND r."runsOnGlobalRunner" = true
              AND r."status" IN ($4, $5)
              AND r."deletedAt" IS NULL
          ) < $6
        ORDER BY j."createdAt" ASC
        LIMIT 1
        FOR UPDATE OF j SKIP LOCKED
      )
      UPDATE "RunnerJob" j
      SET "status" = $4,
          "assignedAgentId" = $7::uuid,
          "claimedAt" = NOW(),
          "leaseExpiresAt" = NOW() + ($8 || ' milliseconds')::interval,
          "updatedAt" = NOW(),
          "version" = j."version" + 1
      FROM claimed
      WHERE j."_id" = claimed."_id"
      RETURNING j."_id", j."projectId", j."runbookExecutionId", j."origin",
                j."stepId", j."stepType", j."script", j."payload",
                j."timeoutInMs", j."status", j."claimedAt",
                j."leaseExpiresAt";
    `;

    /*
     * One global claim at a time. The statement counts a project's steps in
     * flight and takes one more only while there is room, but two claims
     * made at the same moment each read the count before the other's claim
     * commits, see room, and take one each: a project could hold as many
     * global Runner slots as there were Runners asking at once. A
     * transaction-scoped advisory lock (as ProjectLimitLock takes for a
     * project's limits) makes each claim read the count once every claim
     * before it has committed, so no project holds more than
     * MAX_GLOBAL_RUNNER_JOBS_PER_PROJECT. A claim is one indexed statement,
     * so the wait is short; the lock goes with the transaction.
     */
    const rows: Array<JSONObject> = await dataSource.transaction(
      async (manager: EntityManager): Promise<Array<JSONObject>> => {
        await manager.query(ProjectLimitLock.LOCK_STATEMENT, [
          GLOBAL_RUNNER_CLAIM_LOCK_KEY,
        ]);

        return unwrapRows(
          await manager.query(sql, [
            RunnerJobStatus.Pending,
            RunnerJobOrigin.Runbook,
            stepTypes,
            RunnerJobStatus.Claimed,
            RunnerJobStatus.Running,
            MAX_GLOBAL_RUNNER_JOBS_PER_PROJECT,
            data.agentId.toString(),
            leaseMs.toString(),
          ]),
        );
      },
    );

    if (!rows || rows.length === 0) {
      await Service.markIdleHintIfUnchanged(
        globalHintScope,
        seqBefore,
        GLOBAL_PENDING_HINT_IDLE_TTL_SECONDS,
      );
      return null;
    }

    const r: JSONObject = rows[0]!;
    const job: Model = new Model();
    job._id = String(r["_id"]);
    job.projectId = new ObjectID(String(r["projectId"]));
    if (r["runbookExecutionId"]) {
      job.runbookExecutionId = new ObjectID(String(r["runbookExecutionId"]));
    }
    job.origin = (r["origin"] as RunnerJobOrigin) || RunnerJobOrigin.Runbook;
    job.stepId = String(r["stepId"]);
    job.stepType = r["stepType"] as RunbookStepType;
    job.runsOnGlobalRunner = true;
    job.script = String(r["script"] ?? "");
    if (r["payload"] && typeof r["payload"] === "object") {
      job.payload = r["payload"] as JSONObject;
    }
    job.timeoutInMs = Number(r["timeoutInMs"]);
    job.status = r["status"] as RunnerJobStatus;
    if (r["claimedAt"]) {
      job.claimedAt = new Date(String(r["claimedAt"]));
    }
    if (r["leaseExpiresAt"]) {
      job.leaseExpiresAt = new Date(String(r["leaseExpiresAt"]));
    }
    job.assignedAgentId = data.agentId;
    return job;
  }

  @CaptureSpan()
  public async heartbeatJob(data: {
    jobId: ObjectID;
    agentId: ObjectID;
    leaseMs?: number | undefined;
  }): Promise<boolean> {
    const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
      PostgresAppInstance.getDataSource();
    if (!dataSource) {
      throw new BadDataException("Database is not connected");
    }

    const leaseMs: number = data.leaseMs ?? DEFAULT_LEASE_MS;

    /*
     * Only refresh the lease if this agent still owns the job and it hasn't
     * reached a terminal state. If another agent reclaimed it, the agent
     * should stop executing.
     */
    const sql: string = `
      UPDATE "RunnerJob"
      SET "status" = CASE WHEN "status" = $4 THEN $5 ELSE "status" END,
          "startedAt" = COALESCE("startedAt", NOW()),
          "leaseExpiresAt" = NOW() + ($1 || ' milliseconds')::interval,
          "updatedAt" = NOW(),
          "version" = "version" + 1
      WHERE "_id" = $2::uuid
        AND "assignedAgentId" = $3::uuid
        AND "status" IN ($4, $5)
      RETURNING "_id";
    `;
    const rows: Array<JSONObject> = unwrapRows(
      await dataSource.query(sql, [
        leaseMs.toString(),
        data.jobId.toString(),
        data.agentId.toString(),
        RunnerJobStatus.Claimed,
        RunnerJobStatus.Running,
      ]),
    );

    return rows.length > 0;
  }

  /*
   * Why the agent holding this job must stop it (AiCommandKillSwitch
   * .getStopReason: an AI command, not an access test, of a project whose
   * Enable AI is off now), or null while it may go on. Read on every job
   * heartbeat by each agent ingress - a Runner's, a Kubernetes AI agent's
   * and a resource AI agent's, a cloud account's Cloud AI agent among them
   * - after the lease was renewed, so a stopped agent still reports what it
   * did.
   *
   * projectId is the authenticated agent's, which every claim query holds
   * the job to. A global Runner has none: it holds only a runbook's own
   * JavaScript steps, which Enable AI never stops, so nothing is read for
   * it. A job the agent no longer holds says nothing here: the heartbeat
   * already refused it.
   */
  @CaptureSpan()
  public async getStopReasonOfHeldJob(data: {
    jobId: ObjectID;
    agentId: ObjectID;
    projectId: ObjectID | null | undefined;
  }): Promise<string | null> {
    if (!data.projectId) {
      return null;
    }

    const job: Model | null = await this.findOneBy({
      query: {
        _id: data.jobId.toString(),
        assignedAgentId: data.agentId,
      },
      select: {
        origin: true,
        aiRunId: true,
        autoRemediationSuggestionId: true,
      },
      props: { isRoot: true },
    });

    if (!job) {
      return null;
    }

    /*
     * Enable AI fails closed here as everywhere: a job known to be an AI
     * command (getStopReason reads the switch for no other) whose project's
     * switch could not be read is stopped, not left to run because the
     * heartbeat failed - the agent starts a command when its pre-spawn
     * heartbeat gets no answer. A runbook step or an access test reads
     * nothing, so it is never stopped by a read that fails. A read of the
     * job itself that fails still throws: without the job, whether it is AI's
     * at all is not known.
     */
    try {
      return await AiCommandKillSwitch.getStopReason({
        job,
        projectId: data.projectId,
      });
    } catch (error: unknown) {
      logger.error(
        `Could not read Enable AI for the AI command job ${data.jobId.toString()} its agent holds; telling the agent to stop it.`,
      );
      logger.error(error);

      return AI_COMMANDS_UNCONFIRMED_STOP_MESSAGE;
    }
  }

  /*
   * What an AI-origin job's output looks like on the row. The dashboard
   * renders RunnerJob.output verbatim on the cluster's AI page and the
   * remediation card, so a `kubectl get secret -o yaml` an investigation
   * ran must never land there with its data values intact: the same two
   * passes KubectlJobRunner applies before the model sees the output are
   * applied here before the row does. Both are pure text transforms (the
   * redactor is dependency-free by design; importing KubectlJobRunner into
   * this service would be an import cycle). A runbook step's output is the
   * operator's own script and is stored as it was.
   */
  public static redactAiJobText(text: string): string {
    return ToolResultSerializer.redact(KubectlOutputRedactor.redact(text).text)
      .text;
  }

  /*
   * A resource command's text through the resource command redactor (the
   * program's own rules, then the generic ones), or the text unchanged
   * when it is not one. Pure; redactAiJobText still runs after it.
   */
  public static redactResourceCommandText(
    text: string,
    resourceCommand?:
      | { resourceType: AiResourceType; program: string }
      | undefined,
  ): string {
    if (!resourceCommand) {
      return text;
    }

    return redactResourceCommandOutput({
      resourceType: resourceCommand.resourceType,
      program: resourceCommand.program,
      text,
    });
  }

  /*
   * A Runner's text as a Postgres text column can hold it. A NUL byte is
   * ordinary in what a Runner reports — `kubectl logs` of a log that was
   * rotated with copytruncate, a ConfigMap value `describe` prints
   * verbatim, a script that writes binary — and Postgres refuses the whole
   * UPDATE over one, so the result could never be stored: every submission
   * failed the same way, the Runner retried it as if the server were down,
   * and the job ended "result unknown" although the command had run. Each
   * such character becomes U+FFFD instead, for every origin, and before
   * anything else reads the text.
   */
  public static toStorableText(text: string): string {
    return text
      .replace(
        NUL_CHARACTER_PATTERN,
        RUNNER_JOB_UNSTORABLE_CHARACTER_REPLACEMENT,
      )
      .replace(SURROGATE_PATTERN, keepSurrogatePairOnly);
  }

  @CaptureSpan()
  public async submitResult(data: {
    jobId: ObjectID;
    agentId: ObjectID;
    success: boolean;
    output?: string | undefined;
    exitCode?: number | undefined;
    errorMessage?: string | undefined;
    /*
     * Set by the resource AI agent's ingress for its ResourceCommand jobs:
     * the job's resource type and program (payload.program). The output is
     * then also run through the resource command redactor (docker inspect
     * env values, Proxmox and govc secrets, database literals, Ceph keys)
     * before the AI-job redaction, so a stored row never depends on the
     * agent having redacted it first. Absent for every other job, whose
     * text is stored exactly as before.
     */
    resourceCommand?:
      | { resourceType: AiResourceType; program: string }
      | undefined;
    /*
     * The secret runbook variables the step was handed
     * (getSecretValuesGivenToJob), hidden in its output and error message
     * before anything stores them - whatever the Runner sent: a Runner hides
     * them too, but one older than runbook variables does not know to. Set
     * by the Runner's result route only; every other caller writes text the
     * server composed, which holds no secret.
     */
    secretValues?: Array<string> | undefined;
  }): Promise<boolean> {
    const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
      PostgresAppInstance.getDataSource();
    if (!dataSource) {
      throw new BadDataException("Database is not connected");
    }

    const status: RunnerJobStatus = data.success
      ? RunnerJobStatus.Succeeded
      : RunnerJobStatus.Failed;

    const secretValues: Array<string> = data.secretValues || [];

    /*
     * Made storable first: every text parameter below is bound whichever
     * branch of the CASE the row takes, so one unstorable character in any
     * of them would fail the write for every origin.
     */
    const rawOutput: string | null =
      typeof data.output === "string"
        ? redactSecretValues(Service.toStorableText(data.output), secretValues)
        : null;
    const rawErrorMessage: string | null =
      typeof data.errorMessage === "string"
        ? redactSecretValues(
            Service.toStorableText(data.errorMessage),
            secretValues,
          )
        : null;

    /*
     * The origin decides which text is stored, and it is read in the same
     * statement rather than looked up first so the lease check and the
     * write stay one atomic step (and one round trip): the CASE picks the
     * redacted text for an AI-origin row and the verbatim text otherwise.
     */
    const redactedOutput: string | null =
      rawOutput === null
        ? null
        : Service.redactAiJobText(
            Service.redactResourceCommandText(rawOutput, data.resourceCommand),
          );
    const redactedErrorMessage: string | null =
      rawErrorMessage === null
        ? null
        : Service.redactAiJobText(
            Service.redactResourceCommandText(
              rawErrorMessage,
              data.resourceCommand,
            ),
          );

    /*
     * Only the agent that holds the lease is allowed to write the terminal
     * result. If the lease has already moved on (Worker timed out and
     * reclaimed), this is a no-op.
     */
    const sql: string = `
      UPDATE "RunnerJob"
      SET "status" = $1,
          "output" = CASE
            WHEN "origin" = ANY($9::text[]) THEN $10::text
            ELSE $2::text
          END,
          "exitCode" = $3,
          "errorMessage" = CASE
            WHEN "origin" = ANY($9::text[]) THEN $11::text
            ELSE $4::text
          END,
          "completedAt" = NOW(),
          "updatedAt" = NOW(),
          "version" = "version" + 1
      WHERE "_id" = $5::uuid
        AND "assignedAgentId" = $6::uuid
        AND "status" IN ($7, $8)
      RETURNING "_id", "origin", "runsOnGlobalRunner", "runbookExecutionId";
    `;
    const rows: Array<JSONObject> = unwrapRows(
      await dataSource.query(sql, [
        status,
        rawOutput,
        data.exitCode ?? null,
        rawErrorMessage,
        data.jobId.toString(),
        data.agentId.toString(),
        RunnerJobStatus.Claimed,
        RunnerJobStatus.Running,
        AI_COMMAND_JOB_ORIGINS,
        redactedOutput,
        redactedErrorMessage,
      ]),
    );

    /*
     * A fix OneUptime AI ran is a change like a deploy: recorded, so the
     * investigations that follow it can see it (OwnChangeRecorder). Started
     * and not awaited - the agent's result never waits for it.
     */
    if (rows[0]?.["origin"] === RunnerJobOrigin.AiRemediation) {
      OwnChangeRecorder.recordAiCommandResult(data.jobId);
    }

    if (rows.length > 0) {
      void Service.publishTerminalSignal(data.jobId.toString());
      if (rows[0]?.["runsOnGlobalRunner"] === true) {
        void Service.notifyPendingJobHint({ kind: "global" });
      }
      // A runbook step's: its run is parked until now (#12161).
      Service.wakeRunbookExecution(rows[0]?.["runbookExecutionId"]);
    }

    return rows.length > 0;
  }

  /*
   * The secret runbook variables a runbook step's job names - and so was
   * handed when a Runner took it - read again for hiding them in what the
   * step printed (Types/Runbook/SecretOutputRedaction). Only for the Runner
   * that holds the job: a result for a job that is not its own is never
   * stored, so nothing is read for it. None for a job that names none, nor
   * for a command OneUptime AI composed, which is never filled in. A
   * runbook's own variables are read from the run's runbook.
   */
  public async getSecretValuesGivenToJob(data: {
    jobId: ObjectID;
    agentId: ObjectID;
  }): Promise<Array<string>> {
    const job: Model | null = await this.findOneBy({
      query: {
        _id: data.jobId,
        assignedAgentId: data.agentId,
      },
      select: {
        projectId: true,
        runbookExecutionId: true,
        origin: true,
        stepType: true,
        script: true,
        payload: true,
      },
      props: { isRoot: true },
    });

    if (
      !job ||
      !job.projectId ||
      AI_COMMAND_JOB_ORIGINS.includes(job.origin || RunnerJobOrigin.Runbook)
    ) {
      return [];
    }

    if (job.stepType === RunbookStepType.McpProxy) {
      const secrets: Array<string> = [];
      const payloadObj: JSONObject | undefined = job.payload as
        | JSONObject
        | undefined;
      const stdioRaw: unknown = payloadObj?.["stdio"];

      if (
        stdioRaw &&
        typeof stdioRaw === "object" &&
        !Array.isArray(stdioRaw) &&
        (stdioRaw as JSONObject)["env"] &&
        typeof (stdioRaw as JSONObject)["env"] === "object" &&
        !Array.isArray((stdioRaw as JSONObject)["env"])
      ) {
        for (const envVal of Object.values(
          (stdioRaw as JSONObject)["env"] as Record<string, unknown>,
        )) {
          if (typeof envVal === "string" && envVal.length >= 4) {
            secrets.push(envVal);
          }
        }
      }

      const serverIdRaw: unknown = payloadObj?.["serverId"];

      if (
        typeof serverIdRaw !== "string" ||
        !ObjectID.isValidUUID(serverIdRaw)
      ) {
        return secrets;
      }

      const server: ExternalMcpServer | null =
        await ExternalMcpServerService.findOneBy({
          query: {
            _id: serverIdRaw,
            projectId: job.projectId,
          },
          select: {
            _id: true,
            bearerToken: true,
            headers: true,
            oauthClientSecret: true,
          },
          props: { isRoot: true },
        });

      if (!server) {
        return secrets;
      }

      if (server.bearerToken) {
        secrets.push(server.bearerToken);
      }

      if (server.oauthClientSecret) {
        secrets.push(server.oauthClientSecret);
      }

      for (const value of Object.values(
        readExternalMcpServerHeaders(server.headers),
      )) {
        secrets.push(value);
        const trimmed: string = value.trim();

        if (trimmed.toLowerCase().startsWith("bearer ")) {
          const inner: string = trimmed.slice(7).trim();

          if (inner.length >= 4) {
            secrets.push(inner);
          }
        } else if (trimmed.toLowerCase().startsWith("basic ")) {
          const inner: string = trimmed.slice(6).trim();

          if (inner.length >= 4) {
            secrets.push(inner);
          }
        }
      }

      return secrets;
    }

    const references: Array<RunbookVariableReference> =
      getRunbookJobVariableReferences({
        stepType: job.stepType,
        script: job.script || "",
        payload: (job.payload as JSONObject | undefined) || {},
      });

    if (references.length === 0) {
      return [];
    }

    let runbookId: ObjectID | null = null;

    if (
      job.runbookExecutionId &&
      references.some((reference: RunbookVariableReference): boolean => {
        return reference.scope === RunbookVariableScope.Local;
      })
    ) {
      const execution: RunbookExecution | null =
        await RunbookExecutionService.findOneById({
          id: job.runbookExecutionId,
          select: { projectId: true, runbookId: true },
          props: { isRoot: true },
        });

      if (
        execution?.runbookId &&
        execution.projectId?.toString() === job.projectId.toString()
      ) {
        runbookId = execution.runbookId;
      }
    }

    const resolution: RunbookVariableResolution =
      await RunbookVariableResolver.resolve({
        projectId: job.projectId,
        runbookId,
        references,
        access: { kind: "server" },
        includeValues: true,
      });

    return resolution.secretValues;
  }

  /*
   * Called by the Worker after enqueueing. Waits for the job to reach a
   * terminal status via Redis Pub/Sub wakeups (with a 5s fallback poll, or
   * 500ms polling if Redis is disconnected), or until the combined claim +
   * execution window is exhausted (in which case we mark the job TimedOut
   * ourselves and return it).
   *
   * waitStartedAt anchors that window. It defaults to now — right for a job
   * this Worker just enqueued — but a Worker re-attaching to a job left behind
   * by a restart passes the job's createdAt, so the step keeps the single
   * window its author configured instead of earning a fresh one per redelivery.
   *
   * parkAfterMs is a runbook step's (#12161): it waits that long at most,
   * then returns the job still in flight - as last read, with its claim
   * deadline and lease, never timed out for it - and its run parks until
   * the job's result or its next look (getRunnerJobNextLookAt). 0 looks
   * once. The deadlines above are still enforced on each look.
   */
  @CaptureSpan()
  public async pollUntilTerminal(data: {
    jobId: ObjectID;
    claimTimeoutInMs: number;
    executionTimeoutInMs: number;
    waitStartedAt?: Date | undefined;
    parkAfterMs?: number | undefined;
  }): Promise<Model> {
    const overallDeadline: Date = getRunnerJobWaitDeadline({
      waitStartedAt: data.waitStartedAt || OneUptimeDate.getCurrentDate(),
      claimTimeoutInMs: data.claimTimeoutInMs,
      executionTimeoutInMs: data.executionTimeoutInMs,
    });
    const parkAtMs: number | null =
      data.parkAfterMs === undefined
        ? null
        : OneUptimeDate.getCurrentDate().getTime() +
          Math.max(0, data.parkAfterMs);
    const jobIdStr: string = data.jobId.toString();
    const pubSubEnabled: boolean = await Service.ensureTerminalSubscriber();

    while (true) {
      let wokeUp: boolean = false;
      let wakeResolve: (() => void) | null = null;
      const wakeCallback: () => void = (): void => {
        wokeUp = true;
        if (wakeResolve) {
          const resolve: () => void = wakeResolve;
          wakeResolve = null;
          resolve();
        }
      };

      if (pubSubEnabled) {
        let callbacks: Set<() => void> | undefined =
          Service.terminalWaiters.get(jobIdStr);
        if (!callbacks) {
          callbacks = new Set<() => void>();
          Service.terminalWaiters.set(jobIdStr, callbacks);
        }
        callbacks.add(wakeCallback);
      }

      const unregisterWaiter: () => void = (): void => {
        if (!pubSubEnabled) {
          return;
        }
        const callbacks: Set<() => void> | undefined =
          Service.terminalWaiters.get(jobIdStr);
        if (callbacks) {
          callbacks.delete(wakeCallback);
          if (callbacks.size === 0) {
            Service.terminalWaiters.delete(jobIdStr);
          }
        }
      };

      try {
        const job: Model | null = await this.findOneById({
          id: data.jobId,
          select: {
            _id: true,
            status: true,
            output: true,
            exitCode: true,
            errorMessage: true,
            claimDeadlineAt: true,
            leaseExpiresAt: true,
            claimedAt: true,
            startedAt: true,
            completedAt: true,
            assignedAgentId: true,
            // The timeout reason is worded for what the job is.
            origin: true,
            stepType: true,
            targetKubernetesAiAgentId: true,
            // A resource command names its resource's AI agent.
            targetResourceAiAgentId: true,
            resourceType: true,
            // A step that waited for the global Runners says so.
            runsOnGlobalRunner: true,
          },
          props: { isRoot: true },
        });

        if (!job) {
          throw new BadDataException(
            `RunnerJob ${jobIdStr} disappeared while waiting.`,
          );
        }

        if (isTerminalAgentJobStatus(job.status)) {
          return job;
        }

        const now: Date = OneUptimeDate.getCurrentDate();
        let timeoutKind: RunnerJobTimeoutKind | null = null;

        if (
          job.status === RunnerJobStatus.Pending &&
          job.claimDeadlineAt &&
          now > job.claimDeadlineAt
        ) {
          // Pending with claim deadline elapsed -> no agent picked it up.
          timeoutKind = "unclaimed";
        } else if (
          (job.status === RunnerJobStatus.Claimed ||
            job.status === RunnerJobStatus.Running) &&
          job.leaseExpiresAt &&
          now > job.leaseExpiresAt
        ) {
          // Claimed/Running with lease elapsed -> agent went silent.
          timeoutKind = "lease_expired";
        } else if (now > overallDeadline) {
          timeoutKind = "overall";
        }

        if (timeoutKind) {
          return this.timeoutJob({
            jobId: data.jobId,
            reason: describeRunnerJobTimeout({
              kind: timeoutKind,
              wasClaimed: job.status !== RunnerJobStatus.Pending,
              origin: job.origin,
              stepType: job.stepType,
              claimTimeoutInMs: data.claimTimeoutInMs,
              executionTimeoutInMs: data.executionTimeoutInMs,
              isForKubernetesAiAgent: Boolean(job.targetKubernetesAiAgentId),
              resourceType: job.resourceType,
              runsOnGlobalRunner: job.runsOnGlobalRunner === true,
            }),
          });
        }

        // The step's wait is over, not its job (#12161).
        if (parkAtMs !== null && now.getTime() >= parkAtMs) {
          return job;
        }

        if (pubSubEnabled) {
          if (wokeUp) {
            continue;
          }

          let nextDeadlineMs: number = overallDeadline.getTime();

          if (parkAtMs !== null) {
            nextDeadlineMs = Math.min(nextDeadlineMs, parkAtMs);
          }
          if (job.status === RunnerJobStatus.Pending && job.claimDeadlineAt) {
            nextDeadlineMs = Math.min(
              nextDeadlineMs,
              job.claimDeadlineAt.getTime(),
            );
          } else if (
            (job.status === RunnerJobStatus.Claimed ||
              job.status === RunnerJobStatus.Running) &&
            job.leaseExpiresAt
          ) {
            nextDeadlineMs = Math.min(
              nextDeadlineMs,
              job.leaseExpiresAt.getTime(),
            );
          }

          const remainingUntilDeadlineMs: number = Math.max(
            50,
            nextDeadlineMs - now.getTime(),
          );
          const waitMs: number = Math.min(
            PUBSUB_FALLBACK_POLL_INTERVAL_MS,
            remainingUntilDeadlineMs,
          );

          await new Promise<void>((resolve: () => void): void => {
            let timer: ReturnType<typeof setTimeout> | null = null;
            const done: () => void = (): void => {
              if (timer) {
                clearTimeout(timer);
                timer = null;
              }
              wakeResolve = null;
              resolve();
            };

            wakeResolve = done;
            if (wokeUp) {
              done();
              return;
            }
            timer = setTimeout(done, waitMs);
          });
        } else {
          await Sleep.sleep(
            parkAtMs === null
              ? POLL_INTERVAL_MS
              : Math.max(
                  1,
                  Math.min(POLL_INTERVAL_MS, parkAtMs - now.getTime()),
                ),
          );
        }
      } finally {
        unregisterWaiter();
      }
    }
  }

  @CaptureSpan()
  public async timeoutJob(data: {
    jobId: ObjectID;
    reason: string;
  }): Promise<Model> {
    const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
      PostgresAppInstance.getDataSource();
    if (!dataSource) {
      throw new BadDataException("Database is not connected");
    }

    /*
     * Move to TimedOut only if the job hasn't already reached a terminal
     * state. The same agent's late-arriving result must lose to this race.
     */
    const sql: string = `
      UPDATE "RunnerJob"
      SET "status" = $1,
          "errorMessage" = $2,
          "completedAt" = NOW(),
          "updatedAt" = NOW(),
          "version" = "version" + 1
      WHERE "_id" = $3::uuid
        AND "status" NOT IN ($4, $5, $6, $7)
      RETURNING "_id", "runsOnGlobalRunner";
    `;
    const timedOutRows: Array<JSONObject> = unwrapRows(
      await dataSource.query(sql, [
        RunnerJobStatus.TimedOut,
        data.reason,
        data.jobId.toString(),
        RunnerJobStatus.Succeeded,
        RunnerJobStatus.Failed,
        RunnerJobStatus.TimedOut,
        RunnerJobStatus.Cancelled,
      ]),
    );

    if (timedOutRows.length > 0) {
      void Service.publishTerminalSignal(data.jobId.toString());
      if (timedOutRows[0]?.["runsOnGlobalRunner"] === true) {
        void Service.notifyPendingJobHint({ kind: "global" });
      }
    }

    /*
     * The claim facts come back with the row, so a caller can tell whether
     * any Runner ever picked the job up (claimedAt / assignedAgentId) or
     * started it (startedAt) — "nothing ran" versus "unknown" — without a
     * second read.
     */
    const updated: Model | null = await this.findOneById({
      id: data.jobId,
      select: {
        _id: true,
        status: true,
        output: true,
        exitCode: true,
        errorMessage: true,
        completedAt: true,
        claimedAt: true,
        startedAt: true,
        assignedAgentId: true,
      },
      props: { isRoot: true },
    });

    if (!updated) {
      throw new BadDataException(
        `RunnerJob ${data.jobId.toString()} not found while timing out.`,
      );
    }

    return updated;
  }

  @CaptureSpan()
  public async cancelJobsForExecution(data: {
    runbookExecutionId: ObjectID;
  }): Promise<void> {
    const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
      PostgresAppInstance.getDataSource();
    if (!dataSource) {
      throw new BadDataException("Database is not connected");
    }
    try {
      const cancelledRows: Array<JSONObject> = unwrapRows(
        await dataSource.query(
          `UPDATE "RunnerJob"
           SET "status" = $1, "completedAt" = NOW(), "updatedAt" = NOW(), "version" = "version" + 1
           WHERE "runbookExecutionId" = $2::uuid
             AND "status" NOT IN ($3, $4, $5, $6)
           RETURNING "_id", "runsOnGlobalRunner"`,
          [
            RunnerJobStatus.Cancelled,
            data.runbookExecutionId.toString(),
            RunnerJobStatus.Succeeded,
            RunnerJobStatus.Failed,
            RunnerJobStatus.TimedOut,
            RunnerJobStatus.Cancelled,
          ],
        ),
      );

      let hadGlobalJob: boolean = false;
      for (const row of cancelledRows) {
        if (row["_id"]) {
          void Service.publishTerminalSignal(String(row["_id"]));
        }
        if (row["runsOnGlobalRunner"] === true) {
          hadGlobalJob = true;
        }
      }
      if (hadGlobalJob) {
        void Service.notifyPendingJobHint({ kind: "global" });
      }
    } catch (err) {
      logger.error("Failed to cancel RunnerJobs for execution");
      logger.error(err);
    }
  }
}

export default new Service();
