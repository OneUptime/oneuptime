import AIRun from "../../Models/DatabaseModels/AIRun";
import Alert from "../../Models/DatabaseModels/Alert";
import AutoRemediationRule from "../../Models/DatabaseModels/AutoRemediationRule";
import AutoRemediationSuggestion from "../../Models/DatabaseModels/AutoRemediationSuggestion";
import Incident from "../../Models/DatabaseModels/Incident";
import Monitor from "../../Models/DatabaseModels/Monitor";
import Project from "../../Models/DatabaseModels/Project";
import Runbook from "../../Models/DatabaseModels/Runbook";
import RuleRecordScope from "../Utils/Rules/RuleRecordScope";
import RunbookExecution from "../../Models/DatabaseModels/RunbookExecution";
import RunnerJob from "../../Models/DatabaseModels/RunnerJob";
import { AlertFeedEventType } from "../../Models/DatabaseModels/AlertFeed";
import { IncidentFeedEventType } from "../../Models/DatabaseModels/IncidentFeed";
import AIRunType from "../../Types/AI/AIRunType";
import AutoRemediationExecutionMode from "../../Types/AutoRemediation/AutoRemediationExecutionMode";
import AutoRemediationSuggestionStatus from "../../Types/AutoRemediation/AutoRemediationSuggestionStatus";
import AutoRemediationSuggestionType from "../../Types/AutoRemediation/AutoRemediationSuggestionType";
import AutoRemediationVerificationStatus from "../../Types/AutoRemediation/AutoRemediationVerificationStatus";
import AutoRemediationTriggerEntity from "../../Types/AutoRemediation/AutoRemediationTriggerEntity";
import AutoRemediationAction from "../../Types/AutoRemediation/AutoRemediationAction";
import {
  DEFAULT_RUNBOOK_PICK_NAME,
  getRuleRunbookIds,
  getRuleRunnerId,
  isOneUptimeAiFixRule,
  mayAiPickedRunbookStartWithoutAsking,
} from "../../Types/AutoRemediation/AutoRemediationFix";
import {
  AGENT_NOT_CONNECTED_GAP_CODES,
  AutoRemediationDecisionEntry,
  AutoRemediationDecisionHelper,
  AutoRemediationDecisionLane,
  AutoRemediationDecisionReason,
  AutoRemediationDecisionStage,
} from "../../Types/AutoRemediation/AutoRemediationDecision";
import AutoRemediationDecision from "../../Models/DatabaseModels/AutoRemediationDecision";
import AutoRemediationDecisionService from "./AutoRemediationDecisionService";
import {
  APPROVED_COMMAND_STEP_ID_PREFIX,
  INLINE_COMMAND_STEP_ID_PREFIX,
  KUBECTL_ALWAYS_ASKS_SUMMARY,
  KUBECTL_SAFE_CHANGES_SUMMARY,
  RESOURCE_ALWAYS_ASKS_SUMMARY,
  RESOURCE_SAFE_CHANGES_SUMMARY,
} from "../../Types/AutoRemediation/AiRemediationCommandPlan";
import {
  isUnattendedRemediationMode,
  KubernetesAiRemediationMode,
  KubernetesClusterAiAccessStatus,
} from "../../Types/Kubernetes/KubernetesClusterAiAccess";
import AiResourceType, {
  AI_RESOURCE_TYPE_INFO,
  ALL_AI_RESOURCE_TYPES,
  isAiResourceType,
} from "../../Types/ResourceAiAgent/AiResourceType";
import {
  ResourceAiAccessStatus,
  ResourceAiRemediationMode,
} from "../../Types/ResourceAiAgent/ResourceAiAccess";
import RunnerJobOrigin from "../../Types/Runbook/RunnerJobOrigin";
import { Indigo500 } from "../../Types/BrandColors";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import ObjectID from "../../Types/ObjectID";
import QueryHelper from "../Types/Database/QueryHelper";
import AlertService from "./AlertService";
import IncidentService from "./IncidentService";
import AlertFeedService from "./AlertFeedService";
import AutoRemediationRuleService from "./AutoRemediationRuleService";
import AutoRemediationSuggestionService from "./AutoRemediationSuggestionService";
import IncidentFeedService from "./IncidentFeedService";
import KubernetesClusterAiAccessService from "./KubernetesClusterAiAccessService";
import LlmProviderService from "./LlmProviderService";
import LlmProviderChoice from "../Utils/AI/LlmProviderChoice";
import {
  getRuleLlmProviderId,
  getRulesLlmProviderId,
} from "../../Types/AI/LlmProviderChoice";
import ResourceAiAccessService, {
  describeResourceNoun,
  ResourceAiAccessRow,
} from "./ResourceAiAccessService";
import {
  getClusterRoundNameSnapshot,
  getResourceRoundNameSnapshot,
  parseClusterRoundNameSnapshot,
  parseResourceRoundNumber,
} from "../../Types/AutoRemediation/RemediationRoundName";
import KubernetesClusterService from "./KubernetesClusterService";
import KubernetesCluster from "../../Models/DatabaseModels/KubernetesCluster";
import { JSONObject } from "../../Types/JSON";
import ProjectService from "./ProjectService";
import AIRunService from "./AIRunService";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import RunbookRuleEngineService from "./RunbookRuleEngineService";
import RunbookService from "./RunbookService";
import RunbookTriggerType from "../../Types/Runbook/RunbookTriggerType";
import RunnerJobService from "./RunnerJobService";
import AIInvestigationQueue from "../Utils/AI/SRE/InvestigationQueue";
import ExternalMcpServerService, {
  ExternalMcpToolReadOnlyMarkRecord,
} from "./ExternalMcpServerService";
import ExternalMcpToolReadOnlyMarkService from "./ExternalMcpToolReadOnlyMarkService";
import {
  EVERY_EXTERNAL_MCP_SERVER,
  ExternalMcpServerAllowance,
  readExternalMcpServerIds,
} from "../../Types/AI/ExternalMcpServer/ExternalMcpServerAllowance";
import Semaphore, { SemaphoreMutex } from "../Infrastructure/Semaphore";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger, { LogAttributes } from "../Utils/Logger";
import IncidentAlertRuleMatcher from "../Utils/Rules/IncidentAlertRuleMatcher";
import AutoRemediationDecisionRecorder from "../Utils/AutoRemediation/AutoRemediationDecisionRecorder";
import logIfRuleReadWasTruncated from "../Utils/Rules/RuleEngineRuleRead";
import RuleSetCache from "../Utils/Rules/RuleSetCache";
import Select from "../Types/Database/Select";
import { mdText } from "../../Utils/Markdown/FeedMarkdown";
import { RuleEvaluation } from "../Utils/PatternWorkScope";
import { getFixingAiRules } from "../../Types/AI/AiRule";
import {
  AI_AFFECTED_RESOURCE_KINDS,
  AiAffectedResourceKindInfo,
} from "../../Types/AI/AiAffectedResources";
import {
  REMEDIATION_TRY_AGAIN_COOLDOWN_SECONDS,
  RemediationTryAgainRefusal,
  RemediationTryAgainResult,
} from "../../Types/AutoRemediation/RemediationTryAgain";
import ServerProducts from "../Utils/ServerProducts/ServerProducts";
import ProductKey from "../../Types/Product/ProductKey";
import {
  ServerProductOffReason,
  getProductOffMessage,
} from "../../Types/Product/ServerProducts";
import {
  PolicyActionCategory,
  PolicyExecutionPlane,
  PolicyGatewayEvaluationResult,
  PolicyRiskTier,
} from "../../Types/Policy/PolicyGateway";
import PolicyGatewayService from "../Utils/Policy/PolicyGatewayService";

/*
 * Deciding again about one incident or alert - after a link of what it is
 * about (onSubjectLinksChanged) or a person's Try again (tryAgain) - is
 * serialized per record under this one lock, so a link and a Try again made
 * together decide once.
 */
export const REMEDIATION_RETRY_LOCK_NAMESPACE: string =
  "AutoRemediationRuleEngine";

export function getRemediationRetryLockKey(subjectId: ObjectID): string {
  return `auto-remediation-relinked-${subjectId.toString()}`;
}

/*
 * The fixes still on their way for a record: being worked out (Planning) or
 * waiting for a person's approval (Suggested). While one is, deciding again
 * would only find it.
 */
export const IN_FLIGHT_SUGGESTION_STATUSES: ReadonlyArray<AutoRemediationSuggestionStatus> =
  [
    AutoRemediationSuggestionStatus.Planning,
    AutoRemediationSuggestionStatus.Suggested,
  ];

/*
 * Guardrails (minimal G1 for auto-remediation Phase 1):
 * - At most this many suggestions per incident/alert, ever. Stops rule
 *   fan-out and repeated matching from flooding a subject with proposals.
 */
export const MAX_SUGGESTIONS_PER_SUBJECT: number = 3;

/*
 * - A FullAuto rule that has auto-executed this many times in the last hour
 *   is downgraded to Suggest for the next match (remediation-storm circuit
 *   breaker). A human gets pulled back into the loop instead of a runbook
 *   being started in a tight flap loop.
 */
export const MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR: number = 3;

/*
 * How long the subject's monitors get to recover after a remediation
 * runbook starts, when the rule does not set its own window. The verifier
 * fails the remediation past this deadline — escalation continues as
 * normal either way.
 */
export const DEFAULT_VERIFICATION_WINDOW_MINUTES: number = 15;

/*
 * - Cluster-level remediation (a cluster's AI page, no rule) may try at most
 *   this many rounds per subject per cluster: the first plan, then one
 *   follow-up when verification fails ("ask again for a new set of
 *   commands"). Beyond that a human takes over.
 */
export const MAX_CLUSTER_REMEDIATION_ROUNDS_PER_SUBJECT: number = 2;

/*
 * - Resource-level remediation (the AI page of a Docker or Podman host, a
 *   Docker Swarm, Proxmox, VMware or Ceph cluster, a database server or a
 *   host — no rule) gets the same two rounds per subject per resource: the
 *   first plan, then one follow-up when verification fails.
 */
export const MAX_RESOURCE_REMEDIATION_ROUNDS_PER_SUBJECT: number = 2;

/*
 * - External MCP remediation gets at most two rounds per subject: the first
 *   MCP fix, then one Suggest-mode follow-up round after verification fails
 *   and compensating rollback settles.
 */
export const MAX_MCP_REMEDIATION_ROUNDS_PER_SUBJECT: number = 2;

/*
 * How a matched rule fixes the signal. A rule saved without the column (an
 * older API client) reads as OneUptime AI, the column's default.
 */
export function getAutoRemediationAction(
  rule: Pick<AutoRemediationRule, "remediationAction">,
): AutoRemediationAction {
  return rule.remediationAction === AutoRemediationAction.Runbooks
    ? AutoRemediationAction.Runbooks
    : AutoRemediationAction.OneUptimeAI;
}

/*
 * Whether a rule has OneUptime AI fix the signal the way every new rule does
 * (AutoRemediationFix): on the clusters and resources it is linked to - the
 * cluster and resource rounds - with one of the project's runbooks (only
 * the rule's when it names some), and with commands on the rule's Runner
 * when it picks one. A rule saved before rules were simplified, that has AI
 * compose commands on Runners or pick one of the project's runbooks, is
 * marked OneUptime AI too, but keeps doing only that: it neither turns
 * those rounds on nor makes them ask.
 */
export function isAiFixRule(
  rule: Pick<
    AutoRemediationRule,
    "remediationAction" | "aiComposesCommands" | "aiSelectsRunbook"
  >,
): boolean {
  return isOneUptimeAiFixRule(rule);
}

/*
 * A matching rule that asks before fixing: the cluster and resource rounds
 * it scopes ask first too, and say which rule made them.
 */
export interface RuleAskFirst {
  // Completes "this round asks first because ..." on the feed.
  reason: string;
  ruleName: string;
}

/*
 * Upper bound on the rows the per-cluster circuit breaker and the in-flight
 * round check read for one cluster. The project-wide hourly AI-command cap
 * keeps the real numbers far below this; the bound only stops a runaway
 * read.
 */
const MAX_CLUSTER_ROUND_ROWS: number = 100;

/*
 * How long a Planning unattended round is taken to still be running. A run
 * lasts at most ten minutes; the rest is queue slack. A round stuck in
 * Planning longer than this is the stranded-suggestion sweeper's business,
 * not a reason to keep every other round on the cluster asking.
 */
const IN_FLIGHT_ROUND_WINDOW_HOURS: number = 1;

/*
 * A fix whose verification is still Pending holds its cluster until the
 * verifier settles it. The verifier sweeps every minute, so a deadline this
 * far in the past means the verifier is not running — stop holding.
 */
const PENDING_VERIFICATION_HOLD_GRACE_MINUTES: number = 10;

/*
 * Approved plans can be verified long after their round was created (a
 * human approves hours later), so the in-flight round read looks back this
 * far and lets the verification deadline decide.
 */
const HELD_ROUND_LOOKBACK_HOURS: number = 24;

/*
 * The canonical every-mode clause (UNATTENDED_ROUND_BECOMES_PROPOSAL_SUMMARY)
 * in the feed's words: what "holds the cluster" means to the human reading
 * the announcement of an unattended round.
 */
const UNATTENDED_ROUND_PROPOSAL_FEED_SENTENCE: string =
  "If the hourly circuit breaker for this cluster trips, or another unattended OneUptime AI round already holds the cluster (it is still changing it, or its fix is still being verified), this round becomes a proposal for your approval instead.";

/*
 * The same clause for a resource round, in the words of
 * RESOURCE_UNATTENDED_ROUND_BECOMES_PROPOSAL_SUMMARY.
 */
function getResourceRoundProposalFeedSentence(noun: string): string {
  return `If the hourly circuit breaker for this ${noun} trips, or another unattended OneUptime AI round already holds the ${noun} (it is still changing it, or its fix is still being verified), this round becomes a proposal for your approval instead.`;
}

/*
 * The per-resource breaker lock: the rule engine's breaker is read under it
 * by the command toolkit before a run's first inline change on a resource
 * (RemediationCommandToolkit.reserveResourceSlot), in its own namespace so
 * a resource's key can never collide with a cluster's.
 */
export const RESOURCE_BREAKER_LOCK_NAMESPACE: string =
  "AutoRemediationResourceBreaker";

export function getResourceBreakerLockKey(
  resourceType: AiResourceType,
  resourceId: string,
): string {
  return `${resourceType}:${resourceId.toLowerCase()}`;
}

// "a write ..." -> "A write ..." for copy that starts a sentence.
function capitalizeFirst(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

type SubjectLinkage = {
  incidentId?: ObjectID | undefined;
  alertId?: ObjectID | undefined;
};

export interface ClusterBreakerState {
  autoExecutedInWindow: number;
  hasHeadroom: boolean;
}

/*
 * The round (or rule-driven run) a breaker or in-flight check is made for.
 * Its own row never counts against it, and among unattended rounds still
 * running only the ones created BEFORE it do: when several rounds are
 * announced at once, the earliest ones keep their unattended slot and the
 * later ones ask — instead of every round counting every other one and all
 * of them asking.
 */
export interface ClusterRoundReference {
  suggestionId: ObjectID;
  createdAt?: Date | undefined;
}

/*
 * Another cluster-level round that currently holds a cluster: it is still
 * running unattended, or its fix is still inside its verification window.
 * Two unattended agents changing one cluster at once — each with its own
 * verification and rollback — undo each other's fixes, so a second
 * unattended round on a held cluster asks instead.
 */
export interface ClusterRoundHold {
  suggestionId: string;
  ruleNameSnapshot?: string | undefined;
  // Completes "another OneUptime AI round on this cluster ...".
  description: string;
  isSameSubject: boolean;
}

/*
 * The names a cluster's and a resource's rounds carry, and their readers
 * back, are Types/AutoRemediation/RemediationRoundName's: the Remediation
 * step reads the same names to word a round in the reader's language. A
 * cluster delete nulls the round's kubernetesClusterId (ON DELETE SET
 * NULL), and the name is then the only thing left that says the round
 * belonged to a cluster rather than a rule.
 */
export {
  getClusterRoundNameSnapshot,
  getResourceRoundNameSnapshot,
  parseClusterRoundNameSnapshot,
  parseResourceRoundNumber,
};

/*
 * The resource-level siblings of the cluster breaker and hold types: the
 * same shapes, keyed by (resourceType, resourceId) instead of a cluster.
 */
export type ResourceBreakerState = ClusterBreakerState;
export type ResourceRoundReference = ClusterRoundReference;
export type ResourceRoundHold = ClusterRoundHold;

/*
 * Does a resource on this mode run this round of a signal unattended?
 * Bypass approval runs every round unattended; Automatic runs only the
 * signal's FIRST round unattended and asks for its follow-ups; every other
 * mode asks. The rule engine announces a round by it, and the execution
 * runner and the toolkit re-check it against the LIVE mode — a follow-up
 * announced under Bypass approval asks once the resource is on Automatic.
 */
export function doesResourceModeRunRoundUnattended(
  mode: ResourceAiRemediationMode | undefined | null,
  round: number,
): boolean {
  return (
    mode === ResourceAiRemediationMode.BypassApproval ||
    (round <= 1 && mode === ResourceAiRemediationMode.Automatic)
  );
}

/*
 * 'Docker host "web-1"' — how a resource round names its resource in a feed
 * item. Plain text: the resource's name is what its agent reported, and the
 * feed item places it as text (mdText), so it reads as written in the feed
 * and in Slack and Teams.
 */
function describeResourceForFeed(status: ResourceAiAccessStatus): string {
  return `${describeResourceNoun(status.resourceType)} "${status.resourceName}"`;
}

// Is `row` ordered before the reference (createdAt, then id as tie-break)?
function isRoundOrderedBefore(
  row: AutoRemediationSuggestion,
  reference: ClusterRoundReference | undefined,
): boolean {
  if (!reference?.createdAt || !row.createdAt) {
    // Order unknown: count it — the breaker's fail direction.
    return true;
  }

  const rowTime: number = new Date(row.createdAt).getTime();
  const referenceTime: number = new Date(reference.createdAt).getTime();

  if (rowTime !== referenceTime) {
    return rowTime < referenceTime;
  }

  return (row.id?.toString() || "") < (reference.suggestionId.toString() || "");
}

/*
 * Is this the project's default runbook pick (no rule set up)? The one
 * suggestion that names no rule, no cluster and no resource and is neither a
 * command plan nor a fix through MCP servers: a cluster or resource round
 * names what it is for, and a rule's pick names its rule.
 */
export function isDefaultRunbookPick(suggestion: {
  autoRemediationRuleId?: ObjectID | undefined | null;
  kubernetesClusterId?: ObjectID | undefined | null;
  resourceId?: ObjectID | undefined | null;
  suggestionType?: AutoRemediationSuggestionType | string | undefined | null;
}): boolean {
  return (
    !suggestion.autoRemediationRuleId &&
    !suggestion.kubernetesClusterId &&
    !suggestion.resourceId &&
    suggestion.suggestionType !== AutoRemediationSuggestionType.CommandPlan &&
    suggestion.suggestionType !== AutoRemediationSuggestionType.McpToolCalls
  );
}

/*
 * Whether a fix through the project's external MCP servers was started for
 * the signal already: one is all a signal gets for the servers a rule that
 * names none allows - every server - or for the project's default.
 */
interface SuggestionOfType {
  suggestionType?: AutoRemediationSuggestionType | string | undefined | null;
}

export function hasMcpFix(suggestions: Array<SuggestionOfType>): boolean {
  return suggestions.some((suggestion: SuggestionOfType): boolean => {
    return (
      suggestion.suggestionType === AutoRemediationSuggestionType.McpToolCalls
    );
  });
}

/*
 * Whether a rule's fix through MCP servers may make its changes without
 * asking: the rule fixes without asking AND names its MCP servers (with
 * none named a change is always proposed, as a runbook picked from all of
 * the project's is), no other matching rule asks first, and no other fix
 * of the signal runs on its own - an AI agent round on a cluster or host,
 * or a runbook the rule's pick starts: two unattended fixes of one signal
 * verify on top of each other. Every other change waits for approval.
 */
export function mayMcpFixChangeWithoutAsking(data: {
  executionMode?: AutoRemediationExecutionMode | string | null | undefined;
  namesMcpServers: boolean;
  anotherRuleAsksFirst: boolean;
  agentRoundStarted: boolean;
  unattendedPickStarted: boolean;
}): boolean {
  return (
    data.executionMode === AutoRemediationExecutionMode.FullAuto &&
    data.namesMcpServers &&
    !data.anotherRuleAsksFirst &&
    !data.agentRoundStarted &&
    !data.unattendedPickStarted
  );
}

/*
 * What an update of an incident or alert writes when it links it to
 * something a fix can act on: its lists of Kubernetes clusters and of
 * resources with an AI agent, and its monitors (a fix finds the cluster or
 * resource a monitor watches through its configuration when the incident
 * is linked to none). Writing one may make OneUptime AI try again
 * (onSubjectLinksChanged).
 */
export const REMEDIATION_LINK_COLUMNS: ReadonlyArray<string> = [
  ...AI_AFFECTED_RESOURCE_KINDS.filter(
    (info: AiAffectedResourceKindInfo): boolean => {
      return info.isFixedByOneUptimeAi;
    },
  ).map((info: AiAffectedResourceKindInfo): string => {
    return info.relation;
  }),
  "monitors",
  "monitor",
  "monitorId",
];

// Whether an update's data writes one of REMEDIATION_LINK_COLUMNS.
export function doesWriteRemediationLinks(data: unknown): boolean {
  if (!data || typeof data !== "object") {
    return false;
  }

  return REMEDIATION_LINK_COLUMNS.some((column: string): boolean => {
    return (
      Object.prototype.hasOwnProperty.call(data, column) &&
      (data as Record<string, unknown>)[column] !== undefined
    );
  });
}

/*
 * Whether an evaluation found its subject linked to nothing a fix can act
 * on: no Kubernetes cluster and no resource with an AI agent - the line the
 * Remediation card folds into one (RemediationDecisionLines).
 */
export function isLinkedToNothing(entries: unknown): boolean {
  const parsed: Array<AutoRemediationDecisionEntry> =
    AutoRemediationDecisionHelper.parseEntries(entries);

  const has: (reason: AutoRemediationDecisionReason) => boolean = (
    reason: AutoRemediationDecisionReason,
  ): boolean => {
    return parsed.some((entry: AutoRemediationDecisionEntry): boolean => {
      return entry.reason === reason;
    });
  };

  return (
    has(AutoRemediationDecisionReason.ClusterNoneLinked) &&
    has(AutoRemediationDecisionReason.ResourceNoneLinked)
  );
}

/*
 * What a write of a cluster's or a resource's AI settings may turn on: its
 * Fixes (aiRemediationMode), on the AI agent page, through the API or
 * Terraform, or by the AI agent's own configuration. A Kubernetes cluster
 * and a resource with an AI agent share the modes' values.
 */
export const REMEDIATION_FIXES_COLUMN: string = "aiRemediationMode";

// Every mode that lets OneUptime AI fix, from asking first to on its own.
export const FIXES_ON_MODES: ReadonlyArray<string> = [
  KubernetesAiRemediationMode.RequireApproval,
  KubernetesAiRemediationMode.Automatic,
  KubernetesAiRemediationMode.BypassApproval,
];

// Whether a fix mode, as stored, lets OneUptime AI fix.
export function isFixesOnMode(mode: unknown): boolean {
  return typeof mode === "string" && FIXES_ON_MODES.includes(mode);
}

/*
 * Whether an update's data turns Fixes on: it writes a fix mode that is
 * not Off. Whether they were off before does not matter here - only a
 * record OneUptime AI found them off for is tried again
 * (onFixesTurnedOn) - so a form that posts every field again tries nothing
 * twice.
 */
export function doesTurnFixesOn(data: unknown): boolean {
  if (!data || typeof data !== "object") {
    return false;
  }

  return isFixesOnMode(
    (data as Record<string, unknown>)[REMEDIATION_FIXES_COLUMN],
  );
}

/*
 * The cluster or resource whose Fixes were turned on: a Kubernetes cluster
 * (its id), or a resource with an AI agent (its id: a host's, a database
 * server's, a cloud account's...). Every resource's id is its own, so the
 * id alone names it among the decisions' entries.
 */
export interface RemediationFixesTarget {
  lane:
    | AutoRemediationDecisionLane.KubernetesCluster
    | AutoRemediationDecisionLane.Resource;
  id: string;
}

/*
 * The entry an evaluation wrote when the target's Fixes were off, as the
 * decisions store it (AutoRemediationDecisionHelper.toJSON): what the
 * decisions are found by.
 */
export function getFixesOffEntryMatch(
  target: RemediationFixesTarget,
): JSONObject {
  return target.lane === AutoRemediationDecisionLane.KubernetesCluster
    ? {
        lane: AutoRemediationDecisionLane.KubernetesCluster,
        reason: AutoRemediationDecisionReason.ClusterFixesOff,
        kubernetesClusterId: target.id.toLowerCase(),
      }
    : {
        lane: AutoRemediationDecisionLane.Resource,
        reason: AutoRemediationDecisionReason.ResourceFixesOff,
        resourceId: target.id.toLowerCase(),
      };
}

/*
 * The entry of these that says the target's Fixes were off, if one does:
 * its resourceType says which kind of resource the target is.
 */
export function getFixesOffEntry(
  entries: unknown,
  target: RemediationFixesTarget,
): AutoRemediationDecisionEntry | undefined {
  const id: string = target.id.toLowerCase();

  return AutoRemediationDecisionHelper.parseEntries(entries).find(
    (entry: AutoRemediationDecisionEntry): boolean => {
      return target.lane === AutoRemediationDecisionLane.KubernetesCluster
        ? entry.reason === AutoRemediationDecisionReason.ClusterFixesOff &&
            (entry.kubernetesClusterId || "").toLowerCase() === id
        : entry.reason === AutoRemediationDecisionReason.ResourceFixesOff &&
            (entry.resourceId || "").toLowerCase() === id;
    },
  );
}

/*
 * The most open incidents and alerts one turn of Fixes on decides again:
 * the most recently decided first. Each may start an AI fix, so turning a
 * cluster's Fixes on never starts hundreds at once; the rest keep their
 * Try again.
 */
export const MAX_SUBJECTS_TRIED_AGAIN_WHEN_FIXES_TURN_ON: number = 25;

// The most decisions read to find them (a record can have several).
export const MAX_DECISIONS_READ_WHEN_FIXES_TURN_ON: number = 200;

/*
 * The gaps that say a cluster's or a resource's AI agent was not there when
 * OneUptime AI decided (AutoRemediationDecision's
 * AGENT_NOT_CONNECTED_GAP_CODES, which the record's Remediation step reads
 * too): the agent connecting is what that decision waited for
 * (onAgentConnected).
 */
export { AGENT_NOT_CONNECTED_GAP_CODES };

/*
 * What a decision that found the target not ready is found by, as the
 * decisions store it: its NotReady entry naming the target. Its gaps say
 * why (getAgentNotConnectedEntry).
 */
export function getNotReadyEntryMatch(
  target: RemediationFixesTarget,
): JSONObject {
  return target.lane === AutoRemediationDecisionLane.KubernetesCluster
    ? {
        lane: AutoRemediationDecisionLane.KubernetesCluster,
        reason: AutoRemediationDecisionReason.ClusterNotReady,
        kubernetesClusterId: target.id.toLowerCase(),
      }
    : {
        lane: AutoRemediationDecisionLane.Resource,
        reason: AutoRemediationDecisionReason.ResourceNotReady,
        resourceId: target.id.toLowerCase(),
      };
}

/*
 * The entry of these that says the target's fixes waited for its AI agent,
 * if one does: NotReady for this target, with a gap saying its agent was
 * not connected or had stopped reporting. A target that was not ready for
 * another reason only (its agent may not change anything, say) is not
 * waiting for its agent, and its agent connecting changes nothing for it.
 */
export function getAgentNotConnectedEntry(
  entries: unknown,
  target: RemediationFixesTarget,
): AutoRemediationDecisionEntry | undefined {
  const id: string = target.id.toLowerCase();

  return AutoRemediationDecisionHelper.parseEntries(entries).find(
    (entry: AutoRemediationDecisionEntry): boolean => {
      const isTarget: boolean =
        target.lane === AutoRemediationDecisionLane.KubernetesCluster
          ? entry.reason === AutoRemediationDecisionReason.ClusterNotReady &&
            (entry.kubernetesClusterId || "").toLowerCase() === id
          : entry.reason === AutoRemediationDecisionReason.ResourceNotReady &&
            (entry.resourceId || "").toLowerCase() === id;

      return (
        isTarget &&
        (entry.gaps || []).some((gap: { code: string }): boolean => {
          return AGENT_NOT_CONNECTED_GAP_CODES.includes(gap.code);
        })
      );
    },
  );
}

/*
 * Does any of these suggestions belong to a resource-level round? A signal
 * with one is in the resource lane, so the cluster lane must not start a
 * round on it (one AI fix lane per signal).
 */
function hasResourceRound(
  suggestions: Array<AutoRemediationSuggestion>,
): boolean {
  return suggestions.some((suggestion: AutoRemediationSuggestion): boolean => {
    return Boolean(suggestion.resourceId);
  });
}

function isSameSubject(
  row: AutoRemediationSuggestion,
  subject: SubjectLinkage,
): boolean {
  if (subject.incidentId && row.incidentId) {
    return row.incidentId.toString() === subject.incidentId.toString();
  }
  if (subject.alertId && row.alertId) {
    return row.alertId.toString() === subject.alertId.toString();
  }
  return false;
}

/*
 * What deciding a signal's remediation needs of each of the project's AI
 * rules. A runbook's name is read with it: RuleSetCache reads the rules
 * again when one is renamed (RELATED_COLUMNS_READ).
 */
const AUTO_REMEDIATION_RULE_SELECT: Select<AutoRemediationRule> = {
  _id: true,
  name: true,
  executionMode: true,
  remediationAction: true,
  aiSelectsRunbook: true,
  aiComposesCommands: true,
  verificationWindowMinutes: true,
  autoResolveOnVerifiedRecovery: true,
  criteria: true,
  titlePattern: true,
  descriptionPattern: true,
  monitors: { _id: true },
  incidentSeverities: { _id: true },
  alertSeverities: { _id: true },
  labels: { _id: true },
  monitorLabels: { _id: true },
  runbooks: { _id: true, name: true },
  runnerId: true,
  externalMcpServers: { _id: true },
  // The LLM provider the rule picks: none when empty.
  llmProviderId: true,
  // Whether the rule fixes what it matches, or only investigates it.
  fixes: true,
};

class AutoRemediationRuleEngineServiceClass {
  /*
   * The per-cluster hourly circuit breaker. It counts distinct unattended
   * AI fixes on the cluster in the last hour, three ways, the larger total
   * winning:
   *   - cluster-level rounds already settled AutoExecuted (their suggestion
   *     carries the cluster id);
   *   - distinct AI runs — cluster-level OR rule-driven — that executed at
   *     least one inline `ai-command-*` kubectl job on the cluster (a
   *     rule-driven run's suggestion carries no cluster id; its jobs do);
   *   - unattended cluster rounds still IN FLIGHT: Planning with a FullAuto
   *     snapshot, created before the asking round. A round that is still
   *     diagnosing has written nothing yet, so without this term every
   *     round announced in the same storm would read the same stale count
   *     and all of them would run unattended.
   * The in-flight rounds and the runs with inline jobs are unioned by
   * suggestion id (a running round that already executed shows up in both).
   *
   * The in-flight rows are read FIRST: a round that settles between the
   * reads moves from Planning to AutoExecuted and is caught by the settled
   * read that follows, never missed by both.
   *
   * Throws on a failed read: every caller fails safe to "no headroom".
   */
  @CaptureSpan()
  public async getClusterBreakerState(data: {
    clusterId: string;
    projectId?: ObjectID | undefined;
    forRound?: ClusterRoundReference | undefined;
  }): Promise<ClusterBreakerState> {
    const since: Date = OneUptimeDate.getSomeHoursAgo(1);
    const clusterId: ObjectID = new ObjectID(data.clusterId);
    const selfId: string | undefined = data.forRound?.suggestionId.toString();

    const inFlightRounds: Array<AutoRemediationSuggestion> =
      await AutoRemediationSuggestionService.findBy({
        query: {
          ...(data.projectId ? { projectId: data.projectId } : {}),
          kubernetesClusterId: clusterId,
          suggestionType: AutoRemediationSuggestionType.CommandPlan,
          status: AutoRemediationSuggestionStatus.Planning,
          executionMode: AutoRemediationExecutionMode.FullAuto,
          createdAt: QueryHelper.greaterThan(since),
        },
        select: {
          _id: true,
          createdAt: true,
        },
        limit: MAX_CLUSTER_ROUND_ROWS,
        skip: 0,
        props: { isRoot: true },
      });

    const settledClusterRounds: number = (
      await AutoRemediationSuggestionService.countBy({
        query: {
          kubernetesClusterId: clusterId,
          suggestionType: AutoRemediationSuggestionType.CommandPlan,
          status: AutoRemediationSuggestionStatus.AutoExecuted,
          createdAt: QueryHelper.greaterThan(since),
        },
        props: { isRoot: true },
      })
    ).toNumber();

    const inlineKubectlJobs: Array<RunnerJob> = await RunnerJobService.findBy({
      query: {
        ...(data.projectId ? { projectId: data.projectId } : {}),
        kubernetesClusterId: clusterId,
        origin: RunnerJobOrigin.AiRemediation,
        stepId: QueryHelper.startsWith(INLINE_COMMAND_STEP_ID_PREFIX),
        createdAt: QueryHelper.greaterThan(since),
      },
      select: {
        _id: true,
        autoRemediationSuggestionId: true,
      },
      limit: MAX_CLUSTER_ROUND_ROWS,
      skip: 0,
      props: { isRoot: true },
    });

    const unattendedRuns: Set<string> = new Set<string>();

    for (const job of inlineKubectlJobs) {
      unattendedRuns.add(
        job.autoRemediationSuggestionId?.toString() || job.id?.toString() || "",
      );
    }

    for (const round of inFlightRounds) {
      if (isRoundOrderedBefore(round, data.forRound)) {
        unattendedRuns.add(round.id?.toString() || "");
      }
    }

    // The asking round never counts against itself.
    if (selfId) {
      unattendedRuns.delete(selfId);
    }

    const autoExecutedInWindow: number = Math.max(
      settledClusterRounds,
      unattendedRuns.size,
    );

    return {
      autoExecutedInWindow,
      hasHeadroom: autoExecutedInWindow < MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR,
    };
  }

  /*
   * Another AI run that holds this cluster right now, or null.
   *
   * A cluster-level round holds its cluster while it is still running
   * unattended (Planning with a FullAuto snapshot — only rounds created
   * before the asking one, unless `anyOrder`) and while its executed fix is
   * still being verified (AutoExecuted or Approved, verification Pending) —
   * whatever subject it is for: an alert and an incident of one monitor
   * each get their own round on the same cluster. With `subject`, any
   * round of that same signal still composing (Planning, asking or not)
   * holds it too: a rule-driven run must not change a cluster whose own
   * round is working on the very same signal.
   *
   * A rule-driven run carries no cluster id — its kubectl JOBS do. One that
   * already changed the cluster (an inline or approved kubectl job there)
   * holds it the same way: while it is still running (whatever the order:
   * it has already written), and while its fix is still being verified. So
   * "one unattended round per cluster at a time" holds in both directions,
   * not only for a rule run yielding to a cluster round.
   *
   * Throws on a failed read: callers fail safe to "held".
   */
  @CaptureSpan()
  public async findRoundHoldingCluster(data: {
    projectId: ObjectID;
    clusterId: string;
    forRound?: ClusterRoundReference | undefined;
    anyOrder?: boolean | undefined;
    subject?: SubjectLinkage | undefined;
  }): Promise<ClusterRoundHold | null> {
    const rows: Array<AutoRemediationSuggestion> =
      await AutoRemediationSuggestionService.findBy({
        query: {
          projectId: data.projectId,
          kubernetesClusterId: new ObjectID(data.clusterId),
          suggestionType: AutoRemediationSuggestionType.CommandPlan,
          status: QueryHelper.any([
            AutoRemediationSuggestionStatus.Planning,
            AutoRemediationSuggestionStatus.AutoExecuted,
            AutoRemediationSuggestionStatus.Approved,
          ]),
          createdAt: QueryHelper.greaterThan(
            OneUptimeDate.getSomeHoursAgo(HELD_ROUND_LOOKBACK_HOURS),
          ),
        },
        select: {
          _id: true,
          status: true,
          executionMode: true,
          verificationStatus: true,
          verificationDeadlineAt: true,
          incidentId: true,
          alertId: true,
          ruleNameSnapshot: true,
          createdAt: true,
        },
        limit: MAX_CLUSTER_ROUND_ROWS,
        skip: 0,
        props: { isRoot: true },
      });

    const selfId: string | undefined = data.forRound?.suggestionId.toString();

    for (const row of rows) {
      const rowId: string = row.id?.toString() || "";

      if (!rowId || rowId === selfId) {
        continue;
      }

      const hold: ClusterRoundHold | null = this.getHold({
        row,
        rowId,
        hasChangedCluster: false,
        anyOrder: data.anyOrder === true,
        forRound: data.forRound,
        subject: data.subject,
      });

      if (hold) {
        return hold;
      }
    }

    /*
     * Rule-driven runs that changed this cluster: found through their
     * kubectl jobs on it (inline while the run planned, or an approved
     * plan's), never through a cluster id they do not carry.
     */
    const seen: Set<string> = new Set<string>(
      rows.map((row: AutoRemediationSuggestion) => {
        return row.id?.toString() || "";
      }),
    );

    if (selfId) {
      seen.add(selfId);
    }

    const kubectlJobs: Array<RunnerJob> = await RunnerJobService.findBy({
      query: {
        projectId: data.projectId,
        kubernetesClusterId: new ObjectID(data.clusterId),
        origin: RunnerJobOrigin.AiRemediation,
        createdAt: QueryHelper.greaterThan(
          OneUptimeDate.getSomeHoursAgo(HELD_ROUND_LOOKBACK_HOURS),
        ),
      },
      select: {
        _id: true,
        autoRemediationSuggestionId: true,
        stepId: true,
      },
      limit: MAX_CLUSTER_ROUND_ROWS,
      skip: 0,
      props: { isRoot: true },
    });

    const changedBy: Set<string> = new Set<string>();

    for (const job of kubectlJobs) {
      const suggestionId: string =
        job.autoRemediationSuggestionId?.toString() || "";
      const stepId: string = job.stepId || "";

      // A rollback job belongs to a fix whose verification already failed.
      const isForwardChange: boolean =
        stepId.startsWith(INLINE_COMMAND_STEP_ID_PREFIX) ||
        stepId.startsWith(APPROVED_COMMAND_STEP_ID_PREFIX);

      if (suggestionId && isForwardChange && !seen.has(suggestionId)) {
        changedBy.add(suggestionId);
      }
    }

    if (changedBy.size === 0) {
      return null;
    }

    const runs: Array<AutoRemediationSuggestion> =
      await AutoRemediationSuggestionService.findBy({
        query: {
          projectId: data.projectId,
          _id: QueryHelper.any(Array.from(changedBy)),
          suggestionType: AutoRemediationSuggestionType.CommandPlan,
          status: QueryHelper.any([
            AutoRemediationSuggestionStatus.Planning,
            AutoRemediationSuggestionStatus.AutoExecuted,
            AutoRemediationSuggestionStatus.Approved,
          ]),
        },
        select: {
          _id: true,
          status: true,
          executionMode: true,
          verificationStatus: true,
          verificationDeadlineAt: true,
          incidentId: true,
          alertId: true,
          ruleNameSnapshot: true,
          createdAt: true,
        },
        limit: MAX_CLUSTER_ROUND_ROWS,
        skip: 0,
        props: { isRoot: true },
      });

    for (const run of runs) {
      const runId: string = run.id?.toString() || "";

      if (!changedBy.has(runId)) {
        continue;
      }

      const hold: ClusterRoundHold | null = this.getHold({
        row: run,
        rowId: runId,
        hasChangedCluster: true,
        anyOrder: data.anyOrder === true,
        forRound: data.forRound,
        subject: data.subject,
      });

      if (hold) {
        return hold;
      }
    }

    return null;
  }

  /*
   * The per-resource hourly circuit breaker — getClusterBreakerState for an
   * infrastructure resource reached through its resource AI agent, with the
   * same limit (MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR) and the same three
   * counts, the larger winning:
   *   - resource-level rounds already settled AutoExecuted (their suggestion
   *     carries the resource's type and id);
   *   - distinct AI runs that executed at least one inline `ai-command-*`
   *     job on the resource (RunnerJob.resourceType/resourceId);
   *   - unattended resource rounds still IN FLIGHT: Planning with a
   *     FullAuto snapshot, created before the asking round.
   * In-flight rows are read first, for the same reason as the cluster's.
   *
   * Throws on a failed read: every caller fails safe to "no headroom".
   */
  @CaptureSpan()
  public async getResourceBreakerState(data: {
    resourceType: AiResourceType;
    resourceId: string;
    projectId?: ObjectID | undefined;
    forRound?: ResourceRoundReference | undefined;
  }): Promise<ResourceBreakerState> {
    const since: Date = OneUptimeDate.getSomeHoursAgo(1);
    const resourceId: ObjectID = new ObjectID(data.resourceId);
    const selfId: string | undefined = data.forRound?.suggestionId.toString();

    const inFlightRounds: Array<AutoRemediationSuggestion> =
      await AutoRemediationSuggestionService.findBy({
        query: {
          ...(data.projectId ? { projectId: data.projectId } : {}),
          resourceType: data.resourceType,
          resourceId,
          suggestionType: AutoRemediationSuggestionType.CommandPlan,
          status: AutoRemediationSuggestionStatus.Planning,
          executionMode: AutoRemediationExecutionMode.FullAuto,
          createdAt: QueryHelper.greaterThan(since),
        },
        select: {
          _id: true,
          createdAt: true,
        },
        limit: MAX_CLUSTER_ROUND_ROWS,
        skip: 0,
        props: { isRoot: true },
      });

    const settledResourceRounds: number = (
      await AutoRemediationSuggestionService.countBy({
        query: {
          ...(data.projectId ? { projectId: data.projectId } : {}),
          resourceType: data.resourceType,
          resourceId,
          suggestionType: AutoRemediationSuggestionType.CommandPlan,
          status: AutoRemediationSuggestionStatus.AutoExecuted,
          createdAt: QueryHelper.greaterThan(since),
        },
        props: { isRoot: true },
      })
    ).toNumber();

    const inlineResourceJobs: Array<RunnerJob> = await RunnerJobService.findBy({
      query: {
        ...(data.projectId ? { projectId: data.projectId } : {}),
        resourceType: data.resourceType,
        resourceId,
        origin: RunnerJobOrigin.AiRemediation,
        stepId: QueryHelper.startsWith(INLINE_COMMAND_STEP_ID_PREFIX),
        createdAt: QueryHelper.greaterThan(since),
      },
      select: {
        _id: true,
        autoRemediationSuggestionId: true,
      },
      limit: MAX_CLUSTER_ROUND_ROWS,
      skip: 0,
      props: { isRoot: true },
    });

    const unattendedRuns: Set<string> = new Set<string>();

    for (const job of inlineResourceJobs) {
      unattendedRuns.add(
        job.autoRemediationSuggestionId?.toString() || job.id?.toString() || "",
      );
    }

    for (const round of inFlightRounds) {
      if (isRoundOrderedBefore(round, data.forRound)) {
        unattendedRuns.add(round.id?.toString() || "");
      }
    }

    // The asking round never counts against itself.
    if (selfId) {
      unattendedRuns.delete(selfId);
    }

    const autoExecutedInWindow: number = Math.max(
      settledResourceRounds,
      unattendedRuns.size,
    );

    return {
      autoExecutedInWindow,
      hasHeadroom: autoExecutedInWindow < MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR,
    };
  }

  /*
   * Another AI run that holds this resource right now, or null — the
   * resource sibling of findRoundHoldingCluster, with the same rules: a
   * resource-level round holds its resource while it is still running
   * unattended (only rounds created before the asking one, unless
   * `anyOrder`) and while its executed fix is still being verified,
   * whatever subject it is for; with `subject`, any round of that same
   * signal still composing holds it too. A run that already changed the
   * resource (an inline or approved job there, found through
   * RunnerJob.resourceType/resourceId) holds it while it is still running
   * and while its fix is being verified, whatever its order or mode.
   *
   * Throws on a failed read: callers fail safe to "held".
   */
  @CaptureSpan()
  public async findRoundHoldingResource(data: {
    projectId: ObjectID;
    resourceType: AiResourceType;
    resourceId: string;
    forRound?: ResourceRoundReference | undefined;
    anyOrder?: boolean | undefined;
    subject?: SubjectLinkage | undefined;
  }): Promise<ResourceRoundHold | null> {
    const resourceId: ObjectID = new ObjectID(data.resourceId);

    const rows: Array<AutoRemediationSuggestion> =
      await AutoRemediationSuggestionService.findBy({
        query: {
          projectId: data.projectId,
          resourceType: data.resourceType,
          resourceId,
          suggestionType: AutoRemediationSuggestionType.CommandPlan,
          status: QueryHelper.any([
            AutoRemediationSuggestionStatus.Planning,
            AutoRemediationSuggestionStatus.AutoExecuted,
            AutoRemediationSuggestionStatus.Approved,
          ]),
          createdAt: QueryHelper.greaterThan(
            OneUptimeDate.getSomeHoursAgo(HELD_ROUND_LOOKBACK_HOURS),
          ),
        },
        select: {
          _id: true,
          status: true,
          executionMode: true,
          verificationStatus: true,
          verificationDeadlineAt: true,
          incidentId: true,
          alertId: true,
          ruleNameSnapshot: true,
          createdAt: true,
        },
        limit: MAX_CLUSTER_ROUND_ROWS,
        skip: 0,
        props: { isRoot: true },
      });

    const selfId: string | undefined = data.forRound?.suggestionId.toString();

    for (const row of rows) {
      const rowId: string = row.id?.toString() || "";

      if (!rowId || rowId === selfId) {
        continue;
      }

      const hold: ResourceRoundHold | null = this.getHold({
        row,
        rowId,
        hasChangedCluster: false,
        anyOrder: data.anyOrder === true,
        forRound: data.forRound,
        subject: data.subject,
      });

      if (hold) {
        return hold;
      }
    }

    // Runs that changed this resource, found through their jobs on it.
    const seen: Set<string> = new Set<string>(
      rows.map((row: AutoRemediationSuggestion): string => {
        return row.id?.toString() || "";
      }),
    );

    if (selfId) {
      seen.add(selfId);
    }

    const resourceJobs: Array<RunnerJob> = await RunnerJobService.findBy({
      query: {
        projectId: data.projectId,
        resourceType: data.resourceType,
        resourceId,
        origin: RunnerJobOrigin.AiRemediation,
        createdAt: QueryHelper.greaterThan(
          OneUptimeDate.getSomeHoursAgo(HELD_ROUND_LOOKBACK_HOURS),
        ),
      },
      select: {
        _id: true,
        autoRemediationSuggestionId: true,
        stepId: true,
      },
      limit: MAX_CLUSTER_ROUND_ROWS,
      skip: 0,
      props: { isRoot: true },
    });

    const changedBy: Set<string> = new Set<string>();

    for (const job of resourceJobs) {
      const suggestionId: string =
        job.autoRemediationSuggestionId?.toString() || "";
      const stepId: string = job.stepId || "";

      // A rollback job belongs to a fix whose verification already failed.
      const isForwardChange: boolean =
        stepId.startsWith(INLINE_COMMAND_STEP_ID_PREFIX) ||
        stepId.startsWith(APPROVED_COMMAND_STEP_ID_PREFIX);

      if (suggestionId && isForwardChange && !seen.has(suggestionId)) {
        changedBy.add(suggestionId);
      }
    }

    if (changedBy.size === 0) {
      return null;
    }

    const runs: Array<AutoRemediationSuggestion> =
      await AutoRemediationSuggestionService.findBy({
        query: {
          projectId: data.projectId,
          _id: QueryHelper.any(Array.from(changedBy)),
          suggestionType: AutoRemediationSuggestionType.CommandPlan,
          status: QueryHelper.any([
            AutoRemediationSuggestionStatus.Planning,
            AutoRemediationSuggestionStatus.AutoExecuted,
            AutoRemediationSuggestionStatus.Approved,
          ]),
        },
        select: {
          _id: true,
          status: true,
          executionMode: true,
          verificationStatus: true,
          verificationDeadlineAt: true,
          incidentId: true,
          alertId: true,
          ruleNameSnapshot: true,
          createdAt: true,
        },
        limit: MAX_CLUSTER_ROUND_ROWS,
        skip: 0,
        props: { isRoot: true },
      });

    for (const run of runs) {
      const runId: string = run.id?.toString() || "";

      if (!changedBy.has(runId)) {
        continue;
      }

      const hold: ResourceRoundHold | null = this.getHold({
        row: run,
        rowId: runId,
        hasChangedCluster: true,
        anyOrder: data.anyOrder === true,
        forRound: data.forRound,
        subject: data.subject,
      });

      if (hold) {
        return hold;
      }
    }

    return null;
  }

  /*
   * Whether one other run holds the cluster — see findRoundHoldingCluster.
   * `hasChangedCluster`: the run already has a kubectl job on the cluster,
   * so while it is still running it holds whatever its order or mode.
   */
  private getHold(data: {
    row: AutoRemediationSuggestion;
    rowId: string;
    hasChangedCluster: boolean;
    anyOrder: boolean;
    forRound?: ClusterRoundReference | undefined;
    subject?: SubjectLinkage | undefined;
  }): ClusterRoundHold | null {
    const { row, rowId } = data;
    const now: number = OneUptimeDate.getCurrentDate().getTime();
    const inFlightSince: number = OneUptimeDate.getSomeHoursAgo(
      IN_FLIGHT_ROUND_WINDOW_HOURS,
    ).getTime();

    const sameSubject: boolean = data.subject
      ? isSameSubject(row, data.subject)
      : false;

    if (
      (row.status === AutoRemediationSuggestionStatus.AutoExecuted ||
        row.status === AutoRemediationSuggestionStatus.Approved) &&
      row.verificationStatus === AutoRemediationVerificationStatus.Pending
    ) {
      const deadline: number | null = row.verificationDeadlineAt
        ? new Date(row.verificationDeadlineAt).getTime()
        : null;

      if (
        deadline === null ||
        deadline > now - PENDING_VERIFICATION_HOLD_GRACE_MINUTES * 60 * 1000
      ) {
        return {
          suggestionId: rowId,
          ruleNameSnapshot: row.ruleNameSnapshot,
          description: "applied a fix that is still being verified",
          isSameSubject: sameSubject,
        };
      }
      return null;
    }

    if (row.status !== AutoRemediationSuggestionStatus.Planning) {
      return null;
    }

    const isRecent: boolean = row.createdAt
      ? new Date(row.createdAt).getTime() > inFlightSince
      : true;

    if (!isRecent) {
      return null;
    }

    if (data.hasChangedCluster) {
      return {
        suggestionId: rowId,
        ruleNameSnapshot: row.ruleNameSnapshot,
        description: "is still changing it",
        isSameSubject: sameSubject,
      };
    }

    if (
      row.executionMode === AutoRemediationExecutionMode.FullAuto &&
      (data.anyOrder || isRoundOrderedBefore(row, data.forRound))
    ) {
      return {
        suggestionId: rowId,
        ruleNameSnapshot: row.ruleNameSnapshot,
        description: "is still running unattended",
        isSameSubject: sameSubject,
      };
    }

    if (sameSubject) {
      return {
        suggestionId: rowId,
        ruleNameSnapshot: row.ruleNameSnapshot,
        description: "is still working on this same signal",
        isSameSubject: true,
      };
    }

    return null;
  }

  /*
   * Reload an incident and run the rules against it. Used by the
   * post-investigation remediation hand-off (RemediationHandoff), which
   * holds only the subject id: the create-hook's in-memory model is long
   * gone by the time the investigation settles, and the reload also picks
   * up edits made while the investigation ran. The select mirrors exactly
   * what doesIncidentMatchRule reads — keep the two in sync.
   */
  @CaptureSpan()
  public async applyRulesToIncidentById(data: {
    incidentId: ObjectID;
    projectId: ObjectID;
  }): Promise<void> {
    const incident: Incident | null = await IncidentService.findOneById({
      id: data.incidentId,
      select: {
        _id: true,
        projectId: true,
        title: true,
        description: true,
        incidentSeverityId: true,
        monitors: { _id: true },
        labels: { _id: true },
      },
      props: { isRoot: true },
    });

    if (!incident) {
      return;
    }

    await this.applyRulesToIncident(incident);
  }

  // The alert twin of applyRulesToIncidentById — mirrors doesAlertMatchRule.
  @CaptureSpan()
  public async applyRulesToAlertById(data: {
    alertId: ObjectID;
    projectId: ObjectID;
  }): Promise<void> {
    const alert: Alert | null = await AlertService.findOneById({
      id: data.alertId,
      select: {
        _id: true,
        projectId: true,
        title: true,
        description: true,
        alertSeverityId: true,
        monitorId: true,
        labels: { _id: true },
      },
      props: { isRoot: true },
    });

    if (!alert) {
      return;
    }

    await this.applyRulesToAlert(alert);
  }

  @CaptureSpan()
  public async applyRulesToIncident(incident: Incident): Promise<void> {
    if (!incident.id || !incident.projectId) {
      return;
    }

    // Nothing is decided for a record of a product switched off (see the helper).
    if (await this.isSubjectProductOff(ProductKey.Incidents)) {
      return;
    }

    /*
     * Whatever the evaluation does - acts, finds nothing to do, or stops on
     * an error - the incident's Remediation card says so afterwards.
     */
    const recorder: AutoRemediationDecisionRecorder =
      new AutoRemediationDecisionRecorder({
        projectId: incident.projectId,
        incidentId: incident.id,
        // Model instances or bare {_id} rows, as the create hook holds them.
        monitorIds: (incident.monitors || [])
          .map((monitor: Monitor): ObjectID | undefined => {
            const id: string | undefined =
              monitor?.id?.toString() || monitor?._id?.toString();
            return id ? new ObjectID(id) : undefined;
          })
          .filter((id: ObjectID | undefined): id is ObjectID => {
            return Boolean(id);
          }),
      });

    try {
      await this.applyRules({
        projectId: incident.projectId,
        triggerEntityType: AutoRemediationTriggerEntity.Incident,
        incident,
        recorder,
      });
    } catch (error) {
      recorder.add({
        lane: AutoRemediationDecisionLane.Project,
        reason: AutoRemediationDecisionReason.EvaluationFailed,
      });
      logger.error(`Error applying AI rules: ${error}`, {
        projectId: incident.projectId?.toString(),
        incidentId: incident.id?.toString(),
      } as LogAttributes);
    } finally {
      await recorder.save();
    }
  }

  @CaptureSpan()
  public async applyRulesToAlert(alert: Alert): Promise<void> {
    if (!alert.id || !alert.projectId) {
      return;
    }

    if (await this.isSubjectProductOff(ProductKey.Alerts)) {
      return;
    }

    // As for an incident: the alert's Remediation card says what happened.
    const recorder: AutoRemediationDecisionRecorder =
      new AutoRemediationDecisionRecorder({
        projectId: alert.projectId,
        alertId: alert.id,
        monitorIds: alert.monitorId ? [alert.monitorId] : [],
      });

    try {
      await this.applyRules({
        projectId: alert.projectId,
        triggerEntityType: AutoRemediationTriggerEntity.Alert,
        alert,
        recorder,
      });
    } catch (error) {
      recorder.add({
        lane: AutoRemediationDecisionLane.Project,
        reason: AutoRemediationDecisionReason.EvaluationFailed,
      });
      logger.error(`Error applying AI rules: ${error}`, {
        projectId: alert.projectId?.toString(),
        alertId: alert.id?.toString(),
      } as LogAttributes);
    } finally {
      await recorder.save();
    }
  }

  /*
   * OneUptime AI decides no fix for a record of a product the server has
   * switched off (#9489): it would write to the record - its feed, its
   * Remediation step - and could start a runbook or a command for it. So a
   * new incident or alert of a product that is off, one decided again, or
   * one its investigation hands over, is left as it is, and nothing is
   * written; a fix already proposed waits for the product to be on again.
   */
  private async isSubjectProductOff(product: ProductKey): Promise<boolean> {
    return Boolean(await ServerProducts.getOffReasonOfServerWork(product));
  }

  /*
   * What a new incident's create hook does with auto-remediation. Without
   * a queued AI investigation the rules are applied now. With one, they wait
   * for it to settle (RCA-first: RemediationHandoff applies them then, with
   * the root cause analysis in hand), and the incident's Remediation card
   * says it waits instead of saying nothing. Never throws.
   */
  @CaptureSpan()
  public async onIncidentCreated(data: {
    incident: Incident;
    isInvestigationQueued: boolean;
  }): Promise<void> {
    if (!data.isInvestigationQueued) {
      await this.applyRulesToIncident(data.incident);
      return;
    }

    if (
      data.incident.projectId &&
      data.incident.id &&
      (await this.mayFixNewSignals({
        projectId: data.incident.projectId,
        triggerEntityType: AutoRemediationTriggerEntity.Incident,
      }))
    ) {
      await this.recordWaitingForInvestigation({
        projectId: data.incident.projectId,
        incidentId: data.incident.id,
      });
    }
  }

  // The alert twin of onIncidentCreated.
  @CaptureSpan()
  public async onAlertCreated(data: {
    alert: Alert;
    isInvestigationQueued: boolean;
  }): Promise<void> {
    if (!data.isInvestigationQueued) {
      await this.applyRulesToAlert(data.alert);
      return;
    }

    if (
      data.alert.projectId &&
      data.alert.id &&
      (await this.mayFixNewSignals({
        projectId: data.alert.projectId,
        triggerEntityType: AutoRemediationTriggerEntity.Alert,
      }))
    ) {
      await this.recordWaitingForInvestigation({
        projectId: data.alert.projectId,
        alertId: data.alert.id,
      });
    }
  }

  /*
   * Whether "remediation waits for the investigation" is true of a new
   * signal: not while Enable AI or the signal kind's fixing switch is off,
   * when the evaluation that follows the investigation can only say so -
   * and does. A project that cannot be read says nothing different from
   * before: the card says it waits.
   */
  private async mayFixNewSignals(data: {
    projectId: ObjectID;
    triggerEntityType: AutoRemediationTriggerEntity;
  }): Promise<boolean> {
    try {
      const project: Project | null = await ProjectService.findOneById({
        id: data.projectId,
        select: {
          enableAi: true,
          enableAutomaticIncidentRemediation: true,
          enableAutomaticAlertRemediation: true,
        },
        props: { isRoot: true },
      });

      if (!project) {
        return false;
      }

      if (project.enableAi === false) {
        return false;
      }

      return data.triggerEntityType === AutoRemediationTriggerEntity.Alert
        ? project.enableAutomaticAlertRemediation === true
        : project.enableAutomaticIncidentRemediation === true;
    } catch (error) {
      logger.error(
        `AutoRemediationRuleEngine: could not read the project's fixing switches: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      return true;
    }
  }

  /*
   * The create hook queued an AI investigation for this incident or alert,
   * so remediation waits for it (RCA-first, see RemediationHandoff). Says so
   * on the signal's Remediation card until the evaluation that follows the
   * investigation replaces it. Never throws.
   */
  @CaptureSpan()
  public async recordWaitingForInvestigation(data: {
    projectId: ObjectID;
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
  }): Promise<void> {
    await AutoRemediationDecisionRecorder.recordWaitingForInvestigation({
      projectId: data.projectId,
      incidentId: data.incidentId,
      alertId: data.alertId,
    });
  }

  /*
   * An update of an incident or alert, as its service's onUpdateSuccess
   * hands it over: when the update writes what links it to something a fix
   * acts on (REMEDIATION_LINK_COLUMNS), OneUptime AI may try again
   * (onSubjectLinksChanged). Resolves whether it did; never throws.
   */
  public async onSubjectUpdated(data: {
    projectId: ObjectID;
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
    // The update's data.
    written: unknown;
  }): Promise<boolean> {
    if (!doesWriteRemediationLinks(data.written)) {
      return false;
    }

    return await this.onSubjectLinksChanged({
      projectId: data.projectId,
      incidentId: data.incidentId,
      alertId: data.alertId,
    });
  }

  /*
   * Someone linked an incident or alert to what it is about - its Affected
   * Resources Edit, add_incident_affected_resources in Ask AI, the API -
   * after auto-remediation found nothing it could fix on it because it was
   * linked to nothing (#5293). Its Remediation card asked them to add the
   * cluster or host it is about; once they have, OneUptime AI tries again,
   * as it would for a new incident: Enable AI, the fixing switch, the AI
   * rules, each cluster's and resource's own fix mode and the per-subject
   * cap all decide as they do then. Only:
   *
   *   - when its latest evaluation found it linked to nothing (one waiting
   *     for its investigation reads the new links when the investigation
   *     hands it over, and one that found something says why it did what
   *     it did - turning a cluster's fixes on, say, is not a link);
   *   - while it is open;
   *   - and when it is now linked to a cluster or resource remediation can
   *     reach.
   *
   * Serialized per subject and decided again inside the lock, so two edits
   * made together evaluate it once; without the lock (Valkey unreachable)
   * it does not try again rather than risk two fixes at once. Never throws.
   */
  @CaptureSpan()
  public async onSubjectLinksChanged(data: {
    projectId: ObjectID;
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
  }): Promise<boolean> {
    return await this.decideAgainUnderRetryLock({
      ...data,
      what: "a newly linked subject",
      mayDecideAgain: (): Promise<boolean> => {
        return this.mayTryAgainAfterLinking(data);
      },
    });
  }

  /*
   * Decides again about one record, as for a new one, when mayDecideAgain
   * says it may: asked first, then again once the record's retry lock is
   * held (getRemediationRetryLockKey, shared with Try again), so two causes
   * arriving together - a link and Fixes turned on, two edits - decide once.
   * Without the lock (Valkey unreachable) it does not decide, rather than
   * risk two fixes at once. Resolves whether it decided; never throws.
   */
  private async decideAgainUnderRetryLock(data: {
    projectId: ObjectID;
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
    // For the log lines: "a newly linked subject".
    what: string;
    mayDecideAgain: () => Promise<boolean>;
  }): Promise<boolean> {
    const subjectId: ObjectID | undefined = data.incidentId || data.alertId;

    if (!subjectId) {
      return false;
    }

    try {
      if (!(await data.mayDecideAgain())) {
        return false;
      }

      let mutex: SemaphoreMutex;

      try {
        mutex = await Semaphore.lock({
          key: getRemediationRetryLockKey(subjectId),
          namespace: REMEDIATION_RETRY_LOCK_NAMESPACE,
          lockTimeout: 2 * 60 * 1000,
          acquireTimeout: 30 * 1000,
        });
      } catch (error) {
        logger.warn(
          `AutoRemediationRuleEngine: could not take the lock to try again on ${data.what}; not trying again: ${error}`,
          { projectId: data.projectId.toString() } as LogAttributes,
        );
        return false;
      }

      try {
        // Another cause may have made it decide again while this one waited.
        if (!(await data.mayDecideAgain())) {
          return false;
        }

        if (data.incidentId) {
          await this.applyRulesToIncidentById({
            incidentId: data.incidentId,
            projectId: data.projectId,
          });
        } else if (data.alertId) {
          await this.applyRulesToAlertById({
            alertId: data.alertId,
            projectId: data.projectId,
          });
        }

        return true;
      } finally {
        try {
          await Semaphore.release(mutex);
        } catch (error) {
          logger.error(
            `AutoRemediationRuleEngine: failed to release the lock of ${data.what}: ${error}`,
            { projectId: data.projectId.toString() } as LogAttributes,
          );
        }
      }
    } catch (error) {
      logger.error(
        `AutoRemediationRuleEngine: could not try again on ${data.what}: ${error}`,
        {
          projectId: data.projectId.toString(),
          incidentId: data.incidentId?.toString(),
          alertId: data.alertId?.toString(),
        } as LogAttributes,
      );
      return false;
    }
  }

  /*
   * A write of clusters' or resources' AI settings, as their service's
   * onUpdateSuccess hands it over - an operator's, the API's or Terraform's,
   * or one the server makes for an AI agent's configuration: when it turns
   * their Fixes on (doesTurnFixesOn), the records OneUptime AI found them
   * off for are decided again (onFixesTurnedOn), one target after another.
   * The project of each is read as OneUptime (readProjectId), so a write
   * that reached several projects' rows - a master admin's - decides each in
   * its own. Not awaited by the hooks: a save does not wait for a fix.
   * Resolves how many records it decided again; never throws.
   */
  @CaptureSpan()
  public async onFixesSettingWritten(data: {
    lane: RemediationFixesTarget["lane"];
    // The update's data.
    written: unknown;
    // The rows the update wrote.
    updatedIds: Array<ObjectID>;
    readProjectId: (id: ObjectID) => Promise<ObjectID | null | undefined>;
  }): Promise<number> {
    if (!doesTurnFixesOn(data.written)) {
      return 0;
    }

    let decided: number = 0;

    for (const id of data.updatedIds) {
      try {
        const projectId: ObjectID | null | undefined =
          await data.readProjectId(id);

        if (!projectId) {
          continue;
        }

        decided += await this.onFixesTurnedOn({
          projectId,
          target: { lane: data.lane, id: id.toString() },
        });
      } catch (error) {
        logger.error(
          `AutoRemediationRuleEngine: could not find the records whose fixes were turned on: ${error}`,
        );
      }
    }

    return decided;
  }

  /*
   * Fixes were turned on for a Kubernetes cluster or a resource with an AI
   * agent - on its AI agent page, through the API or Terraform, or by its
   * agent's configuration - after OneUptime AI found them off there for an
   * open incident or alert: its Remediation step said "Fixes are off for
   * cluster ..., so OneUptime AI only investigates there". Turning them on is
   * not a link, so nothing used to decide again (#5303's follow-up). Now the
   * records whose latest decision said so are decided again, as a new one
   * would be - Enable AI, the record kind's fixing switch, the AI rules, each
   * cluster's and resource's fix mode and the per-record cap all decide:
   *
   *   - only a record whose latest evaluation found this target's Fixes off
   *     (ClusterFixesOff / ResourceFixesOff naming it), the most recently
   *     decided first, at most MAX_SUBJECTS_TRIED_AGAIN_WHEN_FIXES_TURN_ON;
   *   - only while it is open;
   *   - only while the target's Fixes are still on;
   *   - one at a time, each under its record's retry lock, asked again
   *     inside it, as the linking retry is.
   *
   * Resolves how many it decided again; never throws.
   */
  @CaptureSpan()
  public async onFixesTurnedOn(data: {
    projectId: ObjectID;
    target: RemediationFixesTarget;
  }): Promise<number> {
    try {
      if (!ObjectID.isValidUUID(data.target.id)) {
        return 0;
      }

      const decisions: Array<AutoRemediationDecision> =
        await AutoRemediationDecisionService.findBy({
          query: {
            projectId: data.projectId,
            stage: AutoRemediationDecisionStage.Evaluated,
            entries: QueryHelper.jsonContains([
              getFixesOffEntryMatch(data.target),
            ]),
          },
          select: { _id: true, incidentId: true, alertId: true },
          sort: { createdAt: SortOrder.Descending },
          limit: MAX_DECISIONS_READ_WHEN_FIXES_TURN_ON,
          skip: 0,
          props: { isRoot: true },
        });

      // Each record once, the most recently decided first.
      const subjects: Array<{ incidentId?: ObjectID; alertId?: ObjectID }> = [];
      const seen: Set<string> = new Set<string>();

      for (const decision of decisions) {
        const key: string = decision.incidentId
          ? `incident:${decision.incidentId.toString()}`
          : decision.alertId
            ? `alert:${decision.alertId.toString()}`
            : "";

        if (!key || seen.has(key)) {
          continue;
        }

        seen.add(key);
        subjects.push(
          decision.incidentId
            ? { incidentId: decision.incidentId }
            : { alertId: decision.alertId! },
        );

        if (subjects.length >= MAX_SUBJECTS_TRIED_AGAIN_WHEN_FIXES_TURN_ON) {
          break;
        }
      }

      let decided: number = 0;

      for (const subject of subjects) {
        const subjectData: {
          projectId: ObjectID;
          incidentId?: ObjectID | undefined;
          alertId?: ObjectID | undefined;
        } = { projectId: data.projectId, ...subject };

        const hasDecided: boolean = await this.decideAgainUnderRetryLock({
          ...subjectData,
          what: "a record whose fixes were turned on",
          mayDecideAgain: (): Promise<boolean> => {
            return this.mayTryAgainAfterFixesTurnedOn({
              ...subjectData,
              target: data.target,
            });
          },
        });

        if (hasDecided) {
          decided++;
        }
      }

      return decided;
    } catch (error) {
      logger.error(
        `AutoRemediationRuleEngine: could not try again on the records whose fixes were turned on: ${error}`,
        {
          projectId: data.projectId.toString(),
        } as LogAttributes,
      );
      return 0;
    }
  }

  /*
   * Whether Fixes turned on for the target may make OneUptime AI decide again
   * about this record (onFixesTurnedOn): its latest evaluation found the
   * target's Fixes off, it is open, and the target's Fixes are on now.
   */
  private async mayTryAgainAfterFixesTurnedOn(data: {
    projectId: ObjectID;
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
    target: RemediationFixesTarget;
  }): Promise<boolean> {
    const latest: AutoRemediationDecision | null =
      await AutoRemediationDecisionService.findOneBy({
        query: {
          projectId: data.projectId,
          stage: AutoRemediationDecisionStage.Evaluated,
          ...(data.incidentId
            ? { incidentId: data.incidentId }
            : { alertId: data.alertId! }),
        },
        select: { _id: true, entries: true },
        sort: { createdAt: SortOrder.Descending },
        props: { isRoot: true },
      });

    const entry: AutoRemediationDecisionEntry | undefined = latest
      ? getFixesOffEntry(latest.entries, data.target)
      : undefined;

    if (!entry) {
      return false;
    }

    const isResolved: boolean = data.incidentId
      ? await IncidentService.isIncidentResolved({
          incidentId: data.incidentId,
        })
      : await AlertService.isAlertResolved({ alertId: data.alertId! });

    if (isResolved) {
      return false;
    }

    return await this.areFixesOnNow({
      projectId: data.projectId,
      target: data.target,
      resourceType: entry.resourceType,
    });
  }

  /*
   * Whether the target's Fixes are on now, read afresh: a cluster's from
   * the cluster, a resource's from its own table (the entry's resourceType
   * names which). Off, gone or unreadable is not on.
   */
  private async areFixesOnNow(data: {
    projectId: ObjectID;
    target: RemediationFixesTarget;
    resourceType?: string | undefined;
  }): Promise<boolean> {
    if (data.target.lane === AutoRemediationDecisionLane.KubernetesCluster) {
      const cluster: KubernetesCluster | null =
        await KubernetesClusterService.findOneBy({
          query: {
            _id: data.target.id,
            projectId: data.projectId,
          },
          select: { _id: true, aiRemediationMode: true },
          props: { isRoot: true },
        });

      return isFixesOnMode(cluster?.aiRemediationMode);
    }

    if (!isAiResourceType(data.resourceType)) {
      return false;
    }

    const resource: ResourceAiAccessRow | null =
      await ResourceAiAccessService.loadResource({
        projectId: data.projectId,
        resourceType: data.resourceType,
        resourceId: new ObjectID(data.target.id),
      });

    return Boolean(
      resource &&
        !resource.isArchived &&
        isFixesOnMode(resource.aiRemediationMode),
    );
  }

  /*
   * A Kubernetes cluster's or a resource's AI agent connected - it
   * registered, or it reported again after it had stopped - after OneUptime
   * AI found it missing for an open incident or alert: the record's
   * Remediation step said the target's Fixes are on, but its AI agent is
   * not connected, and nothing decided again once it was (#5367's
   * follow-up). The records whose latest decision said so are decided
   * again now, as a new one would be - Enable AI, the record kind's fixing
   * switch, the AI rules, each cluster's and resource's fix mode and the
   * per-record cap all decide - with the limits of Fixes turned on
   * (onFixesTurnedOn):
   *
   *   - only a record whose latest evaluation found this target's agent
   *     missing (a NotReady entry naming the target, with an
   *     ai_agent_not_connected or ai_agent_offline gap), the most recently
   *     decided first, at most MAX_SUBJECTS_TRIED_AGAIN_WHEN_FIXES_TURN_ON;
   *   - only while it is open;
   *   - once for that decision: inside the record's retry lock it is
   *     decided again only while the decision that found the agent missing
   *     is still its latest. Two connections handled at once - a
   *     registration and a heartbeat reaching two servers - decide it once,
   *     and a record decided again since, by a link, Fixes turned on or a
   *     person's Try again, is never decided twice for the same cause.
   *
   * The project's own switches ("Fix new incidents automatically") are
   * about new records, so turning one on stays a person's Try again.
   * Not awaited by the agent's request. Resolves how many records it
   * decided again; never throws.
   */
  @CaptureSpan()
  public async onAgentConnected(data: {
    projectId: ObjectID;
    target: RemediationFixesTarget;
  }): Promise<number> {
    try {
      if (!ObjectID.isValidUUID(data.target.id)) {
        return 0;
      }

      const decisions: Array<AutoRemediationDecision> =
        await AutoRemediationDecisionService.findBy({
          query: {
            projectId: data.projectId,
            stage: AutoRemediationDecisionStage.Evaluated,
            entries: QueryHelper.jsonContains([
              getNotReadyEntryMatch(data.target),
            ]),
          },
          select: { _id: true, incidentId: true, alertId: true, entries: true },
          sort: { createdAt: SortOrder.Descending },
          limit: MAX_DECISIONS_READ_WHEN_FIXES_TURN_ON,
          skip: 0,
          props: { isRoot: true },
        });

      /*
       * Each record once, by the newest of these decisions about it, and
       * only when that one found the agent missing.
       */
      const subjects: Array<{
        incidentId?: ObjectID;
        alertId?: ObjectID;
        decisionId: ObjectID;
      }> = [];
      const seen: Set<string> = new Set<string>();

      for (const decision of decisions) {
        const key: string = decision.incidentId
          ? `incident:${decision.incidentId.toString()}`
          : decision.alertId
            ? `alert:${decision.alertId.toString()}`
            : "";

        if (!key || seen.has(key) || !decision.id) {
          continue;
        }

        seen.add(key);

        if (!getAgentNotConnectedEntry(decision.entries, data.target)) {
          continue;
        }

        subjects.push({
          ...(decision.incidentId
            ? { incidentId: decision.incidentId }
            : { alertId: decision.alertId! }),
          decisionId: decision.id,
        });

        if (subjects.length >= MAX_SUBJECTS_TRIED_AGAIN_WHEN_FIXES_TURN_ON) {
          break;
        }
      }

      let decided: number = 0;

      for (const subject of subjects) {
        const subjectData: {
          projectId: ObjectID;
          incidentId?: ObjectID | undefined;
          alertId?: ObjectID | undefined;
        } = {
          projectId: data.projectId,
          incidentId: subject.incidentId,
          alertId: subject.alertId,
        };

        const hasDecided: boolean = await this.decideAgainUnderRetryLock({
          ...subjectData,
          what: "a record whose AI agent connected",
          mayDecideAgain: (): Promise<boolean> => {
            return this.mayTryAgainAfterAgentConnected({
              ...subjectData,
              target: data.target,
              decisionId: subject.decisionId,
            });
          },
        });

        if (hasDecided) {
          decided++;
        }
      }

      return decided;
    } catch (error) {
      logger.error(
        `AutoRemediationRuleEngine: could not try again on the records whose AI agent connected: ${error}`,
        {
          projectId: data.projectId.toString(),
        } as LogAttributes,
      );
      return 0;
    }
  }

  /*
   * Whether an AI agent connecting may make OneUptime AI decide again about
   * this record (onAgentConnected): the decision that found the target's
   * agent missing is still its latest - a decision made since spent this
   * cause - and the record is open.
   */
  private async mayTryAgainAfterAgentConnected(data: {
    projectId: ObjectID;
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
    target: RemediationFixesTarget;
    decisionId: ObjectID;
  }): Promise<boolean> {
    const latest: AutoRemediationDecision | null =
      await AutoRemediationDecisionService.findOneBy({
        query: {
          projectId: data.projectId,
          stage: AutoRemediationDecisionStage.Evaluated,
          ...(data.incidentId
            ? { incidentId: data.incidentId }
            : { alertId: data.alertId! }),
        },
        select: { _id: true, entries: true },
        sort: { createdAt: SortOrder.Descending },
        props: { isRoot: true },
      });

    if (
      !latest?.id ||
      latest.id.toString() !== data.decisionId.toString() ||
      !getAgentNotConnectedEntry(latest.entries, data.target)
    ) {
      return false;
    }

    const isResolved: boolean = data.incidentId
      ? await IncidentService.isIncidentResolved({
          incidentId: data.incidentId,
        })
      : await AlertService.isAlertResolved({ alertId: data.alertId! });

    return !isResolved;
  }

  /*
   * Whether linking may make OneUptime AI try again (onSubjectLinksChanged):
   * the latest evaluation found the subject linked to nothing, it is open,
   * and it is now linked to a cluster or resource remediation can reach.
   */
  private async mayTryAgainAfterLinking(data: {
    projectId: ObjectID;
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
  }): Promise<boolean> {
    const latest: AutoRemediationDecision | null =
      await AutoRemediationDecisionService.findOneBy({
        query: {
          projectId: data.projectId,
          stage: AutoRemediationDecisionStage.Evaluated,
          ...(data.incidentId
            ? { incidentId: data.incidentId }
            : { alertId: data.alertId! }),
        },
        select: { _id: true, entries: true },
        sort: { createdAt: SortOrder.Descending },
        props: { isRoot: true },
      });

    if (!latest || !isLinkedToNothing(latest.entries)) {
      return false;
    }

    const isResolved: boolean = data.incidentId
      ? await IncidentService.isIncidentResolved({
          incidentId: data.incidentId,
        })
      : await AlertService.isAlertResolved({ alertId: data.alertId! });

    if (isResolved) {
      return false;
    }

    const subject: {
      projectId: ObjectID;
      incidentId?: ObjectID | undefined;
      alertId?: ObjectID | undefined;
    } = {
      projectId: data.projectId,
      incidentId: data.incidentId,
      alertId: data.alertId,
    };

    const clusters: Array<unknown> =
      await KubernetesClusterAiAccessService.getClustersForSubject(subject);

    if (clusters.length > 0) {
      return true;
    }

    const resources: Array<unknown> =
      await ResourceAiAccessService.getResourcesForSubject(subject);

    return resources.length > 0;
  }

  /*
   * A person's Try again on the record's Remediation step
   * (Types/AutoRemediation/RemediationTryAgain): OneUptime AI decides again,
   * now, with the project's settings of now, as it decides for a new
   * incident - Enable AI, the fixing switch, the AI rules, each cluster's
   * and resource's fix mode and the per-record cap all decide, and a new
   * decision is written down. Only for an open record whose latest decision
   * is made (not still waiting for its investigation), at least
   * REMEDIATION_TRY_AGAIN_COOLDOWN_SECONDS old, and with no fix being worked
   * out or waiting for approval. Serialized per record with the linking
   * retry (getRemediationRetryLockKey) and decided again inside the lock:
   * without the lock it does not try, rather than risk two decisions - and
   * two fixes - at once. The caller checks who may ask.
   */
  @CaptureSpan()
  public async tryAgain(data: {
    projectId: ObjectID;
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
  }): Promise<RemediationTryAgainResult> {
    const subjectId: ObjectID | undefined = data.incidentId || data.alertId;

    if (!subjectId || (data.incidentId && data.alertId)) {
      throw new BadDataException(
        "Exactly one incident or alert is required to try fixing it again.",
      );
    }

    const refusal: RemediationTryAgainRefusal | null =
      await this.getTryAgainRefusal(data);

    if (refusal) {
      return refusal;
    }

    let mutex: SemaphoreMutex;

    try {
      mutex = await Semaphore.lock({
        key: getRemediationRetryLockKey(subjectId),
        namespace: REMEDIATION_RETRY_LOCK_NAMESPACE,
        lockTimeout: 2 * 60 * 1000,
        acquireTimeout: 5 * 1000,
      });
    } catch (error) {
      logger.warn(
        `AutoRemediationRuleEngine: could not take the lock to try again on a subject; not trying again: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      return RemediationTryAgainResult.Busy;
    }

    try {
      // Another try, or a link, may have decided again while this one waited.
      const refusalInLock: RemediationTryAgainRefusal | null =
        await this.getTryAgainRefusal(data);

      if (refusalInLock) {
        return refusalInLock;
      }

      if (data.incidentId) {
        await this.applyRulesToIncidentById({
          incidentId: data.incidentId,
          projectId: data.projectId,
        });
      } else if (data.alertId) {
        await this.applyRulesToAlertById({
          alertId: data.alertId,
          projectId: data.projectId,
        });
      }

      return RemediationTryAgainResult.Evaluated;
    } finally {
      try {
        await Semaphore.release(mutex);
      } catch (error) {
        logger.error(
          `AutoRemediationRuleEngine: failed to release the lock of a subject tried again: ${error}`,
          { projectId: data.projectId.toString() } as LogAttributes,
        );
      }
    }
  }

  /*
   * Why Try again does not decide again about this record now, or null when
   * it may: resolved, still waiting for its investigation, decided moments
   * ago, or a fix on its way.
   */
  private async getTryAgainRefusal(data: {
    projectId: ObjectID;
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
  }): Promise<RemediationTryAgainRefusal | null> {
    const isResolved: boolean = data.incidentId
      ? await IncidentService.isIncidentResolved({
          incidentId: data.incidentId,
        })
      : await AlertService.isAlertResolved({ alertId: data.alertId! });

    if (isResolved) {
      return RemediationTryAgainResult.Resolved;
    }

    const subjectQuery: { incidentId: ObjectID } | { alertId: ObjectID } =
      data.incidentId
        ? { incidentId: data.incidentId }
        : { alertId: data.alertId! };

    const latestEvaluated: AutoRemediationDecision | null =
      await AutoRemediationDecisionService.findOneBy({
        query: {
          projectId: data.projectId,
          stage: AutoRemediationDecisionStage.Evaluated,
          ...subjectQuery,
        },
        select: { _id: true, createdAt: true },
        sort: { createdAt: SortOrder.Descending },
        props: { isRoot: true },
      });

    if (!latestEvaluated) {
      /*
       * Never decided: while its investigation runs, remediation waits for
       * it and decides then. A record nobody decided about at all - one
       * from before decisions were written down - may be decided now.
       */
      const waiting: AutoRemediationDecision | null =
        await AutoRemediationDecisionService.findOneBy({
          query: {
            projectId: data.projectId,
            stage: AutoRemediationDecisionStage.WaitingForInvestigation,
            ...subjectQuery,
          },
          select: { _id: true },
          props: { isRoot: true },
        });

      if (waiting) {
        return RemediationTryAgainResult.WaitingForInvestigation;
      }
    } else if (
      latestEvaluated.createdAt &&
      OneUptimeDate.getSecondsBetweenTwoDates(
        latestEvaluated.createdAt,
        OneUptimeDate.getCurrentDate(),
      ) < REMEDIATION_TRY_AGAIN_COOLDOWN_SECONDS
    ) {
      return RemediationTryAgainResult.TooSoon;
    }

    const fixInFlight: number = (
      await AutoRemediationSuggestionService.countBy({
        query: {
          projectId: data.projectId,
          status: QueryHelper.any([...IN_FLIGHT_SUGGESTION_STATUSES]),
          ...subjectQuery,
        },
        props: { isRoot: true },
      })
    ).toNumber();

    if (fixInFlight > 0) {
      return RemediationTryAgainResult.FixInProgress;
    }

    return null;
  }

  @CaptureSpan()
  @RuleEvaluation()
  private async applyRules(data: {
    projectId: ObjectID;
    triggerEntityType: AutoRemediationTriggerEntity;
    incident?: Incident | undefined;
    alert?: Alert | undefined;
    recorder: AutoRemediationDecisionRecorder;
  }): Promise<void> {
    const recorder: AutoRemediationDecisionRecorder = data.recorder;

    /*
     * Project-level kill switch: Enable AI, the project's AI master switch,
     * stops every lane below — cluster and resource rounds, AI rules and
     * deterministic runbook rules alike. === false because the column is
     * NOT NULL DEFAULT true: undefined means "not selected", never "off".
     */
    const project: Project | null = await ProjectService.findOneById({
      id: data.projectId,
      select: {
        enableAi: true,
        enableAutomaticIncidentRemediation: true,
        enableAutomaticAlertRemediation: true,
      },
      props: { isRoot: true },
    });

    if (!project) {
      // The project is gone: there is no card left to explain anything on.
      recorder.discard();
      return;
    }

    if (project.enableAi === false) {
      recorder.add({
        lane: AutoRemediationDecisionLane.Project,
        reason: AutoRemediationDecisionReason.EnableAiOff,
      });
      return;
    }

    /*
     * The signal kind's own master switch: "Fix new incidents automatically"
     * (or alerts), off by default. With it off nothing is fixed - no cluster
     * or resource round, no rule. !== true: the column is NOT NULL DEFAULT
     * false, so a value that was not read is never taken for "on".
     */
    const isRemediationOn: boolean =
      data.triggerEntityType === AutoRemediationTriggerEntity.Alert
        ? project.enableAutomaticAlertRemediation === true
        : project.enableAutomaticIncidentRemediation === true;

    if (!isRemediationOn) {
      recorder.add({
        lane: AutoRemediationDecisionLane.Project,
        reason: AutoRemediationDecisionReason.RemediationOff,
      });
      return;
    }

    const linkage: SubjectLinkage = {
      incidentId: data.incident?.id || undefined,
      alertId: data.alert?.id || undefined,
    };

    /*
     * Per-subject cap + per-rule dedupe. A rule that already produced a
     * suggestion on this subject never produces another (a dismissal is a
     * human "no" — do not re-ask).
     */
    const existingSuggestions: Array<AutoRemediationSuggestion> =
      await AutoRemediationSuggestionService.findBy({
        query: linkage.incidentId
          ? { incidentId: linkage.incidentId }
          : { alertId: linkage.alertId! },
        props: { isRoot: true },
        select: {
          _id: true,
          autoRemediationRuleId: true,
          kubernetesClusterId: true,
          resourceType: true,
          resourceId: true,
          suggestionType: true,
        },
        limit: MAX_SUGGESTIONS_PER_SUBJECT * 10,
        skip: 0,
      });

    let remainingBudget: number =
      MAX_SUGGESTIONS_PER_SUBJECT - existingSuggestions.length;

    if (remainingBudget <= 0) {
      recorder.add({
        lane: AutoRemediationDecisionLane.Project,
        reason: AutoRemediationDecisionReason.SuggestionLimitReached,
      });
      logger.debug(
        `AutoRemediationRuleEngine: suggestion cap reached for subject; skipping.`,
        {
          projectId: data.projectId.toString(),
          incidentId: linkage.incidentId?.toString(),
          alertId: linkage.alertId?.toString(),
        } as LogAttributes,
      );
      return;
    }

    /*
     * The AI rules decide which signals are fixed, and how (Types/AI/AiRule).
     * With none, every signal is: OneUptime AI fixes it on the
     * infrastructure it is linked to, and may pick one of the project's
     * runbooks. With some, only the signals that match at least one rule
     * that fixes are, each the way its matching rules say - OneUptime AI
     * (with the runbooks and the Runner a rule names), or a rule's runbooks
     * every time. A rule that only investigates fixes nothing it matches.
     */
    // Kept until any of the project's rules changes (RuleSetCache).
    const rules: Array<AutoRemediationRule> =
      await RuleSetCache.findEnabledRules<AutoRemediationRule>({
        service: AutoRemediationRuleService,
        projectId: data.projectId,
        query: {
          triggerEntityType: data.triggerEntityType,
        },
        select: AUTO_REMEDIATION_RULE_SELECT,
      });

    logIfRuleReadWasTruncated({
      ruleKind: "AutoRemediationRule",
      projectId: data.projectId,
      rulesRead: rules.length,
    });

    // Every enabled rule the signal matches, whether it fixes or not.
    const matchingRules: Array<AutoRemediationRule> = [];

    for (const rule of rules) {
      const isMatch: boolean = data.incident
        ? await this.doesIncidentMatchRule(data.incident, rule)
        : data.alert
          ? await this.doesAlertMatchRule(data.alert, rule)
          : false;

      if (isMatch) {
        matchingRules.push(rule);
      }
    }

    // The matching rules that fix: the ones that act on the signal below.
    const matchedRules: Array<AutoRemediationRule> =
      getFixingAiRules(matchingRules);

    if (rules.length > 0 && matchedRules.length === 0) {
      /*
       * With rules, a signal is fixed only when a rule that fixes matches
       * it: one that matches only rules that investigate is not, and its
       * Remediation card names the rule that matched.
       */
      if (matchingRules.length > 0) {
        recorder.add({
          lane: AutoRemediationDecisionLane.Rule,
          reason: AutoRemediationDecisionReason.MatchedRulesDoNotFix,
          ruleId: matchingRules[0]!.id?.toString(),
          ruleName: matchingRules[0]!.name || "",
          rulesChecked: matchingRules.length,
        });
        return;
      }

      recorder.add({
        lane: AutoRemediationDecisionLane.Rule,
        reason: AutoRemediationDecisionReason.NotMatchedByAnyRule,
        rulesChecked: rules.length,
      });
      return;
    }

    /*
     * OneUptime AI fixes the signal on its linked clusters and resources when
     * no rule is set up, or when a matching rule says so. A matching rule
     * that asks before fixing makes those fixes ask too, whatever the
     * cluster's or resource's own mode would let run on its own: of several
     * matching rules, the one that asks wins.
     */
    const aiFixRules: Array<AutoRemediationRule> =
      matchedRules.filter(isAiFixRule);
    const isAiFixOn: boolean = rules.length === 0 || aiFixRules.length > 0;
    const askingRule: AutoRemediationRule | undefined = aiFixRules.find(
      (rule: AutoRemediationRule): boolean => {
        return rule.executionMode !== AutoRemediationExecutionMode.FullAuto;
      },
    );
    const askFirst: RuleAskFirst | undefined = askingRule
      ? {
          reason: `AI rule "${askingRule.name || ""}" asks before fixing`,
          ruleName: askingRule.name || "",
        }
      : undefined;

    if (!isAiFixOn) {
      recorder.add({
        lane: AutoRemediationDecisionLane.Rule,
        reason: AutoRemediationDecisionReason.NoAiFixRuleMatched,
      });
    }

    /*
     * The LLM provider the cluster and resource rounds use: the pick of the
     * first matching AI fix rule by name that picks one; with none, the
     * project's default, else the global one (Types/AI/LlmProviderChoice).
     */
    const roundsLlmProviderId: string = getRulesLlmProviderId(aiFixRules);

    /*
     * Whether the AI agent on a cluster or host fixes this signal - a round
     * started now, or by an earlier pass. A runbook OneUptime AI picks then
     * waits for approval instead of starting on its own: two fixes running
     * unattended for one signal verify and roll back on top of each other.
     */
    let agentRoundsStarted: number = existingSuggestions.filter(
      (suggestion: AutoRemediationSuggestion): boolean => {
        return (
          Boolean(suggestion.kubernetesClusterId) ||
          Boolean(suggestion.resourceId)
        );
      },
    ).length;

    if (isAiFixOn) {
      /*
       * Cluster-level remediation first: an operator who set a mode on the
       * cluster's AI page said how fixes run there. It starts nothing on a
       * signal an earlier pass already gave a resource round (one lane per
       * signal).
       */
      const clusterRoundsStarted: number =
        await this.applyClusterLevelRemediation({
          projectId: data.projectId,
          linkage,
          existingSuggestions,
          budget: remainingBudget,
          recorder,
          askFirst,
          llmProviderId: roundsLlmProviderId,
        });

      remainingBudget -= clusterRoundsStarted;
      agentRoundsStarted += clusterRoundsStarted;

      if (remainingBudget <= 0) {
        recorder.add({
          lane: AutoRemediationDecisionLane.Resource,
          reason: AutoRemediationDecisionReason.ResourceSkippedLimit,
        });
        if (matchedRules.length > 0) {
          recorder.add({
            lane: AutoRemediationDecisionLane.Rule,
            reason: AutoRemediationDecisionReason.RulesSkippedLimit,
          });
        }
        return;
      }

      /*
       * Resource-level remediation next, and only when the signal has no
       * cluster round: a resource's AI page expresses the same specific
       * intent a cluster's does, but one signal gets one AI fix lane — two
       * agents changing a cluster and a host for the same signal would each
       * verify and roll back on top of the other's change.
       */
      const resourceRoundsStarted: number =
        await this.applyResourceLevelRemediation({
          projectId: data.projectId,
          linkage,
          existingSuggestions,
          budget: remainingBudget,
          clusterRoundStarted: clusterRoundsStarted > 0,
          recorder,
          askFirst,
          llmProviderId: roundsLlmProviderId,
        });

      remainingBudget -= resourceRoundsStarted;
      agentRoundsStarted += resourceRoundsStarted;

      if (remainingBudget <= 0) {
        if (matchedRules.length > 0) {
          recorder.add({
            lane: AutoRemediationDecisionLane.Rule,
            reason: AutoRemediationDecisionReason.RulesSkippedLimit,
          });
        }
        return;
      }
    }

    /*
     * Lazily evaluated, once for each LLM provider a rule picks ("" for
     * none): AI runs need a provider - the pick, or what it falls back to,
     * the project's default, else the global one (LlmProviderChoice). AI
     * itself is on — the kill switch above already returned otherwise.
     */
    const aiAvailableByPick: Map<string, boolean> = new Map<string, boolean>();

    const isAiAvailableFor: (
      pickedProviderId: string,
    ) => Promise<boolean> = async (
      pickedProviderId: string,
    ): Promise<boolean> => {
      const known: boolean | undefined =
        aiAvailableByPick.get(pickedProviderId);

      if (known !== undefined) {
        return known;
      }

      const isAvailable: boolean = pickedProviderId
        ? (
            await LlmProviderChoice.decide({
              projectId: data.projectId,
              pickedProviderId,
            })
          ).provider !== null
        : (await LlmProviderService.getLLMProviderForProject(
            data.projectId,
          )) !== null;

      aiAvailableByPick.set(pickedProviderId, isAvailable);

      return isAvailable;
    };

    // With no rule: the project's default, else the global provider.
    const isAiAvailable: () => Promise<boolean> =
      async (): Promise<boolean> => {
        return await isAiAvailableFor("");
      };

    /*
     * One "any runbook" pick per signal: a second rule that names no
     * runbooks would only ask the same question of the same runbooks.
     */
    let isAnyRunbookPickStarted: boolean = existingSuggestions.some(
      (suggestion: AutoRemediationSuggestion): boolean => {
        return isDefaultRunbookPick(suggestion);
      },
    );

    /*
     * One fix through every one of the project's external MCP servers per
     * signal, as one "any runbook" pick: a second would only ask the same
     * servers the same question.
     */
    let isEveryServerMcpFixStarted: boolean = hasMcpFix(existingSuggestions);

    if (matchedRules.length === 0) {
      /*
       * No rule is set up: OneUptime AI fixes every signal, and may pick
       * any of the project's runbooks for it. With no runbooks named, its
       * pick is proposed for approval, never started on its own.
       */
      if (!isAnyRunbookPickStarted) {
        await this.startDefaultRunbookPick({
          projectId: data.projectId,
          linkage,
          recorder,
          isAiAvailable,
        });
      }

      /*
       * And it may fix through any of the project's external MCP servers:
       * every change proposed for approval, never made on its own.
       */
      if (!isEveryServerMcpFixStarted) {
        await this.startDefaultMcpFix({
          projectId: data.projectId,
          linkage,
          recorder,
          isAiAvailable,
        });
      }

      return;
    }

    const ruleIdsWithExistingSuggestion: Set<string> = new Set<string>(
      existingSuggestions
        .map((s: AutoRemediationSuggestion) => {
          return s.autoRemediationRuleId?.toString() || "";
        })
        .filter((id: string) => {
          return id !== "";
        }),
    );

    for (const rule of matchedRules) {
      /*
       * Whether AI can run for this rule: a provider to run on - the one the
       * rule picks, or what it falls back to (LlmProviderChoice).
       */
      const isRuleAiAvailable: () => Promise<boolean> =
        async (): Promise<boolean> => {
          return await isAiAvailableFor(getRuleLlmProviderId(rule));
        };

      const ruleNames: { ruleId?: string | undefined; ruleName?: string } = {
        ruleId: rule.id?.toString(),
        ruleName: rule.name || "",
      };

      if (remainingBudget <= 0) {
        recorder.add({
          lane: AutoRemediationDecisionLane.Rule,
          reason: AutoRemediationDecisionReason.RuleSkippedLimit,
          ...ruleNames,
        });
        continue;
      }

      if (rule.id && ruleIdsWithExistingSuggestion.has(rule.id.toString())) {
        recorder.add({
          lane: AutoRemediationDecisionLane.Rule,
          reason: AutoRemediationDecisionReason.RuleAlreadyProposed,
          ...ruleNames,
        });
        continue;
      }

      const action: AutoRemediationAction = getAutoRemediationAction(rule);

      /*
       * A rule that lets OneUptime AI fix the signal: the cluster and
       * resource rounds above are part of that fix. OneUptime AI also picks
       * the runbook that fits - one the rule names, or any of the project's
       * when it names none - and, when the rule picks a Runner, composes
       * commands of its own there. A rule saved before rules were
       * simplified, that let AI compose commands on Runners or pick one of
       * the project's runbooks, keeps doing only that instead (below).
       */
      if (isAiFixRule(rule)) {
        recorder.add({
          lane: AutoRemediationDecisionLane.Rule,
          reason:
            rule.executionMode === AutoRemediationExecutionMode.FullAuto
              ? AutoRemediationDecisionReason.RuleMatchedAiFix
              : AutoRemediationDecisionReason.RuleMatchedAiFixAsks,
          ...ruleNames,
        });

        const namesRunbooks: boolean = getRuleRunbookIds(rule).length > 0;
        // Whether the rule's runbook pick starts on its own (FullAuto).
        let isUnattendedPickStarted: boolean = false;

        if (
          (namesRunbooks || !isAnyRunbookPickStarted) &&
          (await this.hasRunbooksToPick({
            projectId: data.projectId,
            runbookIds: getRuleRunbookIds(rule),
          }))
        ) {
          if (!(await isRuleAiAvailable())) {
            recorder.add({
              lane: AutoRemediationDecisionLane.Rule,
              reason: AutoRemediationDecisionReason.RuleSkippedNoLlmProvider,
              ...ruleNames,
            });
            continue;
          }

          const pickMode: AutoRemediationExecutionMode =
            mayAiPickedRunbookStartWithoutAsking({
              executionMode: rule.executionMode,
              namesRunbooks,
              anotherRuleAsksFirst: askFirst !== undefined,
              agentRoundStarted: agentRoundsStarted > 0,
            })
              ? AutoRemediationExecutionMode.FullAuto
              : AutoRemediationExecutionMode.Suggest;

          const isPickStarted: boolean = await this.startAiPlanning({
            projectId: data.projectId,
            rule,
            linkage,
            executionMode: pickMode,
            isAnnounced: false,
          });

          recorder.add({
            lane: AutoRemediationDecisionLane.Rule,
            reason: isPickStarted
              ? AutoRemediationDecisionReason.RuleAiPickingRunbook
              : AutoRemediationDecisionReason.RuleAiRunNotStarted,
            ...ruleNames,
          });

          remainingBudget -= 1;

          if (!namesRunbooks) {
            isAnyRunbookPickStarted = true;
          }

          isUnattendedPickStarted =
            isPickStarted && pickMode === AutoRemediationExecutionMode.FullAuto;
        }

        /*
         * The rule's external MCP servers (all of the project's when it
         * names none): OneUptime AI works out a fix through them too, the
         * way the rule's Approval says.
         */
        if (remainingBudget > 0) {
          const mcpFix: { isStarted: boolean; isEveryServer: boolean } =
            await this.startRuleMcpFix({
              projectId: data.projectId,
              rule,
              linkage,
              recorder,
              ruleNames,
              isAiAvailable: isRuleAiAvailable,
              isEveryServerFixStarted: isEveryServerMcpFixStarted,
              anotherRuleAsksFirst: askFirst !== undefined,
              agentRoundStarted: agentRoundsStarted > 0,
              unattendedPickStarted: isUnattendedPickStarted,
            });

          if (mcpFix.isStarted) {
            remainingBudget -= 1;

            if (mcpFix.isEveryServer) {
              isEveryServerMcpFixStarted = true;
            }
          }
        }

        if (!getRuleRunnerId(rule)) {
          continue;
        }

        if (remainingBudget <= 0) {
          recorder.add({
            lane: AutoRemediationDecisionLane.Rule,
            reason: AutoRemediationDecisionReason.RuleSkippedLimit,
            ...ruleNames,
          });
          continue;
        }

        if (!(await isRuleAiAvailable())) {
          recorder.add({
            lane: AutoRemediationDecisionLane.Rule,
            reason: AutoRemediationDecisionReason.RuleSkippedNoLlmProvider,
            ...ruleNames,
          });
          continue;
        }

        // The rule picks a Runner: OneUptime AI composes commands there too.
        const isRunnerRunStarted: boolean = await this.startAiCommandRun({
          projectId: data.projectId,
          rule,
          linkage,
        });

        recorder.add({
          lane: AutoRemediationDecisionLane.Rule,
          reason: isRunnerRunStarted
            ? AutoRemediationDecisionReason.RuleAiComposingCommands
            : AutoRemediationDecisionReason.RuleAiRunNotStarted,
          ...ruleNames,
        });

        remainingBudget -= 1;
        continue;
      }

      /*
       * Command composition wins over runbook selection when a rule has
       * both flags — one run per rule, never two.
       */
      if (
        action === AutoRemediationAction.OneUptimeAI &&
        rule.aiComposesCommands
      ) {
        if (!(await isRuleAiAvailable())) {
          recorder.add({
            lane: AutoRemediationDecisionLane.Rule,
            reason: AutoRemediationDecisionReason.RuleSkippedNoLlmProvider,
            ...ruleNames,
          });
          logger.debug(
            `AutoRemediationRuleEngine: skipping AI command rule ${rule.id?.toString()} — no LLM provider configured.`,
            { projectId: data.projectId.toString() } as LogAttributes,
          );
          continue;
        }

        const isCommandRunStarted: boolean = await this.startAiCommandRun({
          projectId: data.projectId,
          rule,
          linkage,
        });
        recorder.add({
          lane: AutoRemediationDecisionLane.Rule,
          reason: isCommandRunStarted
            ? AutoRemediationDecisionReason.RuleAiComposingCommands
            : AutoRemediationDecisionReason.RuleAiRunNotStarted,
          ...ruleNames,
        });
        remainingBudget -= 1;
        continue;
      }

      if (
        action === AutoRemediationAction.OneUptimeAI &&
        rule.aiSelectsRunbook
      ) {
        if (!(await isRuleAiAvailable())) {
          recorder.add({
            lane: AutoRemediationDecisionLane.Rule,
            reason: AutoRemediationDecisionReason.RuleSkippedNoLlmProvider,
            ...ruleNames,
          });
          logger.debug(
            `AutoRemediationRuleEngine: skipping AI rule ${rule.id?.toString()} — no LLM provider configured.`,
            { projectId: data.projectId.toString() } as LogAttributes,
          );
          continue;
        }

        // Saved before rules were simplified: its pick is always proposed.
        const isPlanningStarted: boolean = await this.startAiPlanning({
          projectId: data.projectId,
          rule,
          linkage,
          executionMode: AutoRemediationExecutionMode.Suggest,
          isAnnounced: true,
        });
        recorder.add({
          lane: AutoRemediationDecisionLane.Rule,
          reason: isPlanningStarted
            ? AutoRemediationDecisionReason.RuleAiPickingRunbook
            : AutoRemediationDecisionReason.RuleAiRunNotStarted,
          ...ruleNames,
        });
        remainingBudget -= 1;
        continue;
      }

      /*
       * Deterministic rule: propose or start every attached runbook - the
       * project's own only. A rule saved before its lists were checked can
       * still name another project's runbook, whose name would otherwise
       * land in this project's suggestion and feed.
       */
      const runbooks: Array<Runbook> =
        await RuleRecordScope.keepRecordsInProject({
          projectId: data.projectId,
          records: rule.runbooks,
          modelType: Runbook,
          description: `runbooks of AI rule ${rule.id?.toString() || ""}`,
          logAttributes: {
            projectId: data.projectId.toString(),
          } as LogAttributes,
        });

      if (runbooks.length === 0) {
        recorder.add({
          lane: AutoRemediationDecisionLane.Rule,
          reason: AutoRemediationDecisionReason.RuleHasNoRunbooks,
          ...ruleNames,
        });
        logger.warn(
          `AutoRemediationRuleEngine: rule ${rule.id?.toString()} matched but has no runbooks attached and does not use AI selection; skipping.`,
          { projectId: data.projectId.toString() } as LogAttributes,
        );
        continue;
      }

      if (rule.executionMode === AutoRemediationExecutionMode.FullAuto) {
        remainingBudget -= await this.applyFullAutoRule({
          projectId: data.projectId,
          rule,
          runbooks,
          linkage,
          budget: remainingBudget,
          recorder,
        });
        continue;
      }

      for (const runbook of runbooks) {
        if (remainingBudget <= 0) {
          recorder.add({
            lane: AutoRemediationDecisionLane.Rule,
            reason: AutoRemediationDecisionReason.RuleSkippedLimit,
            ...ruleNames,
          });
          break;
        }
        if (!runbook.id) {
          continue;
        }

        await this.suggestRunbook({
          projectId: data.projectId,
          rule,
          runbook,
          linkage,
          downgradedByCircuitBreaker: false,
        });
        recorder.add({
          lane: AutoRemediationDecisionLane.Rule,
          reason: AutoRemediationDecisionReason.RuleRunbookProposed,
          ...ruleNames,
          runbookId: runbook.id.toString(),
          runbookName: runbook.name || "",
        });
        remainingBudget -= 1;
      }
    }
  }

  /*
   * FullAuto with the hourly circuit breaker. The whole
   * count-decide-execute-record section is serialized per rule through a
   * distributed mutex: concurrent incident creations (flap storm, multiple
   * App pods) would otherwise all read a stale count and blow past the cap
   * together. The AutoExecuted suggestion rows are written inside the lock,
   * so the next holder's count sees them. If the lock cannot be acquired
   * (e.g. Redis unavailable) the engine degrades to the unserialized check
   * rather than dropping remediation entirely — the breaker is
   * defense-in-depth, not a correctness invariant.
   *
   * Returns how many suggestions were consumed from the per-subject budget.
   */
  private async applyFullAutoRule(data: {
    projectId: ObjectID;
    rule: AutoRemediationRule;
    runbooks: Array<Runbook>;
    linkage: SubjectLinkage;
    budget: number;
    recorder?: AutoRemediationDecisionRecorder | undefined;
  }): Promise<number> {
    let mutex: SemaphoreMutex | null = null;
    try {
      mutex = await Semaphore.lock({
        key: `auto-remediation-rule-${data.rule.id?.toString()}`,
        namespace: "AutoRemediationRuleEngine",
        lockTimeout: 60 * 1000,
        acquireTimeout: 20 * 1000,
      });
    } catch (error) {
      logger.warn(
        `AutoRemediationRuleEngine: could not acquire circuit-breaker lock for rule ${data.rule.id?.toString()} — continuing without cross-pod serialization: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
    }

    let consumed: number = 0;

    try {
      /*
       * Count inside the lock, and keep counting in-memory as this
       * invocation executes — a rule with several attached runbooks must
       * not execute all of them off one stale pre-loop count.
       */
      let executedInWindow: number = (
        await AutoRemediationSuggestionService.countBy({
          query: {
            autoRemediationRuleId: data.rule.id!,
            status: AutoRemediationSuggestionStatus.AutoExecuted,
            createdAt: QueryHelper.greaterThan(
              OneUptimeDate.getSomeHoursAgo(1),
            ),
          },
          props: { isRoot: true },
        })
      ).toNumber();

      for (const runbook of data.runbooks) {
        if (consumed >= data.budget) {
          data.recorder?.add({
            lane: AutoRemediationDecisionLane.Rule,
            reason: AutoRemediationDecisionReason.RuleSkippedLimit,
            ruleId: data.rule.id?.toString(),
            ruleName: data.rule.name || "",
          });
          break;
        }
        if (!runbook.id) {
          continue;
        }

        const runbookNames: {
          ruleId?: string | undefined;
          ruleName: string;
          runbookId: string;
          runbookName: string;
        } = {
          ruleId: data.rule.id?.toString(),
          ruleName: data.rule.name || "",
          runbookId: runbook.id.toString(),
          runbookName: runbook.name || "",
        };

        if (executedInWindow >= MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR) {
          logger.warn(
            `AutoRemediationRuleEngine: circuit breaker tripped for rule ${data.rule.id?.toString()} (${executedInWindow} auto-executions in the last hour); downgrading to Suggest.`,
            { projectId: data.projectId.toString() } as LogAttributes,
          );
          await this.suggestRunbook({
            projectId: data.projectId,
            rule: data.rule,
            runbook,
            linkage: data.linkage,
            downgradedByCircuitBreaker: true,
          });
          data.recorder?.add({
            lane: AutoRemediationDecisionLane.Rule,
            reason:
              AutoRemediationDecisionReason.RuleRunbookProposedByCircuitBreaker,
            ...runbookNames,
          });
        } else {
          const isRunbookStarted: boolean = await this.autoExecuteRunbook({
            projectId: data.projectId,
            rule: data.rule,
            runbook,
            linkage: data.linkage,
          });
          data.recorder?.add({
            lane: AutoRemediationDecisionLane.Rule,
            reason: isRunbookStarted
              ? AutoRemediationDecisionReason.RuleRunbookStarted
              : AutoRemediationDecisionReason.RuleRunbookNotStarted,
            ...runbookNames,
          });
          /*
           * Counted even when the start failed (no row written): within
           * this invocation the fail direction of a breaker is to close
           * early, never to keep firing.
           */
          executedInWindow += 1;
        }
        consumed += 1;
      }
    } finally {
      if (mutex) {
        try {
          await Semaphore.release(mutex);
        } catch (error) {
          logger.error(
            `AutoRemediationRuleEngine: failed to release circuit-breaker lock: ${error}`,
            { projectId: data.projectId.toString() } as LogAttributes,
          );
        }
      }
    }

    return consumed;
  }

  /*
   * Cluster-level remediation: for every cluster this signal is about whose
   * AI page enables remediation (and whose access is ready), start one AI
   * command run with the cluster as its only target. Automatic clusters run
   * FullAuto (safe kubectl without a human; a riskier change never runs on
   * its own — a round that could only find riskier fixes ends by proposing
   * exactly those for one-click approval, and after safe fixes a riskier
   * one is proposed only if verification shows they did not recover the
   * signal, by the follow-up round, which asks);
   * BypassApproval clusters run FullAuto for every change the policy
   * allows (a protected-namespace write, a node drain, a node taint or a
   * patch of a Node still asks); clusters on "ask for approval" run
   * Suggest. One
   * suggestion per cluster per subject from this hook; and at most one
   * UNATTENDED AI run per cluster at a time, whatever the subject — a round
   * that finds another round, or a rule-driven run, still changing the
   * cluster or being verified on it asks instead (see
   * startClusterCommandRun and findRoundHoldingCluster). Returns how much
   * of the per-subject budget it used.
   *
   * One AI fix lane per signal holds both ways: a signal that already has
   * a resource round (started by an earlier pass, while no linked cluster
   * was ready) gets no cluster round now — the two would each verify and
   * roll back on top of the other's change. A signal with no resource
   * round is unaffected.
   */
  private async applyClusterLevelRemediation(data: {
    projectId: ObjectID;
    linkage: SubjectLinkage;
    existingSuggestions: Array<AutoRemediationSuggestion>;
    budget: number;
    recorder?: AutoRemediationDecisionRecorder | undefined;
    // A matching rule that asks before fixing: every round asks first.
    askFirst?: RuleAskFirst | undefined;
    // The LLM provider the matching AI fix rules pick ("" for none).
    llmProviderId?: string | undefined;
  }): Promise<number> {
    let consumed: number = 0;
    const recorder: AutoRemediationDecisionRecorder | undefined = data.recorder;

    if (hasResourceRound(data.existingSuggestions)) {
      recorder?.add({
        lane: AutoRemediationDecisionLane.KubernetesCluster,
        reason: AutoRemediationDecisionReason.ClusterSkippedForResourceRound,
      });
      return 0;
    }

    let statuses: Array<KubernetesClusterAiAccessStatus> = [];

    try {
      statuses = await KubernetesClusterAiAccessService.getStatusesForSubject({
        projectId: data.projectId,
        incidentId: data.linkage.incidentId,
        alertId: data.linkage.alertId,
      });
    } catch (error) {
      recorder?.add({
        lane: AutoRemediationDecisionLane.KubernetesCluster,
        reason: AutoRemediationDecisionReason.ClusterLookupFailed,
      });
      logger.error(
        `AutoRemediationRuleEngine: could not resolve cluster access for the subject; skipping cluster-level remediation: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      return 0;
    }

    if (statuses.length === 0 && recorder) {
      recorder.add({
        lane: AutoRemediationDecisionLane.KubernetesCluster,
        reason: AutoRemediationDecisionReason.ClusterNoneLinked,
        monitors: await recorder.getSubjectMonitors(),
      });
    }

    for (const status of statuses) {
      const clusterNames: {
        kubernetesClusterId: string;
        kubernetesClusterName: string;
        remediationMode: string;
      } = {
        kubernetesClusterId: status.clusterId,
        kubernetesClusterName: status.clusterName,
        remediationMode: status.remediationMode,
      };

      if (consumed >= data.budget) {
        recorder?.add({
          lane: AutoRemediationDecisionLane.KubernetesCluster,
          reason: AutoRemediationDecisionReason.ClusterSkippedLimit,
          ...clusterNames,
        });
        continue;
      }

      if (!status.isRemediationReady) {
        recorder?.add(
          status.remediationMode === KubernetesAiRemediationMode.Disabled
            ? {
                lane: AutoRemediationDecisionLane.KubernetesCluster,
                reason: AutoRemediationDecisionReason.ClusterFixesOff,
                ...clusterNames,
              }
            : {
                lane: AutoRemediationDecisionLane.KubernetesCluster,
                reason: AutoRemediationDecisionReason.ClusterNotReady,
                ...clusterNames,
                gaps: AutoRemediationDecisionRecorder.getClusterRemediationGaps(
                  status,
                ),
              },
        );
        continue;
      }

      // One round per cluster per subject from the create hook.
      const alreadyHasRound: boolean = data.existingSuggestions.some(
        (suggestion: AutoRemediationSuggestion) => {
          return (
            suggestion.kubernetesClusterId?.toString() === status.clusterId
          );
        },
      );

      if (alreadyHasRound) {
        recorder?.add({
          lane: AutoRemediationDecisionLane.KubernetesCluster,
          reason: AutoRemediationDecisionReason.ClusterAlreadyHasRound,
          ...clusterNames,
        });
        continue;
      }

      const started: boolean = await this.startClusterCommandRun({
        projectId: data.projectId,
        cluster: status,
        linkage: data.linkage,
        round: 1,
        askFirstReason: data.askFirst?.reason,
        llmProviderId: data.llmProviderId,
      });

      /*
       * A round a rule made ask is recorded in the mode it really runs in,
       * with the rule that made it ask.
       */
      const isAskedByRule: boolean = Boolean(
        data.askFirst && isUnattendedRemediationMode(status.remediationMode),
      );

      recorder?.add({
        lane: AutoRemediationDecisionLane.KubernetesCluster,
        reason: started
          ? AutoRemediationDecisionReason.ClusterRoundStarted
          : AutoRemediationDecisionReason.ClusterRoundNotStarted,
        ...clusterNames,
        ...(isAskedByRule
          ? {
              remediationMode: KubernetesAiRemediationMode.RequireApproval,
              ruleName: data.askFirst?.ruleName,
            }
          : {}),
      });

      if (started) {
        consumed += 1;
      }
    }

    return consumed;
  }

  /*
   * A follow-up round after a cluster plan ran and verification failed: the
   * operator asked to be asked again for a NEW set of commands. Suggest for
   * RequireApproval and Automatic clusters (a human approves the second
   * attempt), unattended again for BypassApproval clusters, and capped by
   * MAX_CLUSTER_REMEDIATION_ROUNDS_PER_SUBJECT. `forceSuggest` makes even a
   * BypassApproval follow-up ask first — the verifier sets it when the
   * failed round's rollback did not complete, so round 1's change may still
   * be applied and a human was just told to undo it by hand; an unattended
   * round on top of that state is exactly what must not happen. Called by
   * the verifier; never throws.
   */
  @CaptureSpan()
  public async startFollowUpClusterRemediation(data: {
    projectId: ObjectID;
    kubernetesClusterId: ObjectID;
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
    forceSuggest?: boolean | undefined;
    // Completes "this round asks first because ..." on the feed.
    forceSuggestReason?: string | undefined;
  }): Promise<boolean> {
    try {
      const project: Project | null = await ProjectService.findOneById({
        id: data.projectId,
        select: { enableAi: true },
        props: { isRoot: true },
      });

      if (!project || project.enableAi === false) {
        return false;
      }

      const linkage: SubjectLinkage = {
        incidentId: data.incidentId,
        alertId: data.alertId,
      };

      if (!linkage.incidentId && !linkage.alertId) {
        return false;
      }

      const priorRounds: number = (
        await AutoRemediationSuggestionService.countBy({
          query: {
            ...(linkage.incidentId
              ? { incidentId: linkage.incidentId }
              : { alertId: linkage.alertId! }),
            kubernetesClusterId: data.kubernetesClusterId,
          },
          props: { isRoot: true },
        })
      ).toNumber();

      if (priorRounds >= MAX_CLUSTER_REMEDIATION_ROUNDS_PER_SUBJECT) {
        logger.debug(
          `AutoRemediationRuleEngine: cluster ${data.kubernetesClusterId.toString()} already used ${priorRounds} remediation round(s) on this subject; not asking again.`,
          { projectId: data.projectId.toString() } as LogAttributes,
        );
        return false;
      }

      /*
       * One AI fix lane per signal: a signal whose resource lane holds it
       * (see applyClusterLevelRemediation) never gets another cluster
       * round from here either. A signal with no resource round is
       * unaffected.
       */
      const resourceRounds: Array<AutoRemediationSuggestion> =
        await AutoRemediationSuggestionService.findBy({
          query: {
            ...(linkage.incidentId
              ? { incidentId: linkage.incidentId }
              : { alertId: linkage.alertId! }),
            resourceId: QueryHelper.notNull(),
          },
          props: { isRoot: true },
          select: { _id: true, resourceId: true },
          limit: 1,
          skip: 0,
        });

      if (hasResourceRound(resourceRounds)) {
        logger.debug(
          `AutoRemediationRuleEngine: this subject already has a resource AI round; not starting another round on cluster ${data.kubernetesClusterId.toString()}.`,
          { projectId: data.projectId.toString() } as LogAttributes,
        );
        return false;
      }

      const status: KubernetesClusterAiAccessStatus | null =
        await KubernetesClusterAiAccessService.getStatusForCluster({
          clusterId: data.kubernetesClusterId,
          projectId: data.projectId,
        });

      if (!status || !status.isRemediationReady) {
        return false;
      }

      return await this.startClusterCommandRun({
        projectId: data.projectId,
        cluster: status,
        linkage,
        round: priorRounds + 1,
        // The provider the round before it used: the same fix, again.
        llmProviderId: await this.getLatestRoundLlmProviderId({
          linkage,
          kubernetesClusterId: data.kubernetesClusterId,
        }),
        askFirstReason:
          data.forceSuggest === true
            ? data.forceSuggestReason ||
              "the previous fix's rollback did not complete, so its change may still be applied"
            : undefined,
      });
    } catch (error) {
      logger.error(
        `AutoRemediationRuleEngine: follow-up cluster remediation failed: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      return false;
    }
  }

  private async startClusterCommandRun(data: {
    projectId: ObjectID;
    cluster: KubernetesClusterAiAccessStatus;
    linkage: SubjectLinkage;
    round: number;
    /*
     * Set when a round that would run unattended must ask first anyway;
     * completes "this round asks first because ...".
     */
    askFirstReason?: string | undefined;
    // The LLM provider a rule picks for the round ("" or none for none).
    llmProviderId?: string | undefined;
  }): Promise<boolean> {
    const { cluster } = data;

    /*
     * Automatic clusters run their first round unattended and ask a human
     * for the follow-up; a BypassApproval cluster runs every round
     * unattended, follow-ups included — that is what its operator chose.
     * (What needs a human in every mode — a protected-namespace write, a
     * node drain, a node taint, a patch of a Node — is still proposed,
     * never run, inside the round.)
     */
    const isBypass: boolean =
      cluster.remediationMode === KubernetesAiRemediationMode.BypassApproval;
    const wantsUnattended: boolean =
      isBypass ||
      (data.round === 1 &&
        cluster.remediationMode === KubernetesAiRemediationMode.Automatic);

    let askFirstReason: string | null = data.askFirstReason || null;

    const clusterPolicy: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: data.projectId.toString(),
        plane: PolicyExecutionPlane.InfraAgent,
        action: "start_cluster_remediation",
        riskTier: PolicyRiskTier.StandardWrite,
        category: PolicyActionCategory.ReliabilityFix,
        isReliabilityFix: true,
        isAutomated: wantsUnattended && !askFirstReason,
        target: {
          resourceType: "KubernetesCluster",
          resourceId: cluster.clusterId,
          resourceName: cluster.clusterName,
        },
        ...(data.linkage.incidentId
          ? { correlationId: data.linkage.incidentId.toString() }
          : data.linkage.alertId
            ? { correlationId: data.linkage.alertId.toString() }
            : {}),
      });

    if (clusterPolicy.decision.denied) {
      await this.postFeedItem({
        projectId: data.projectId,
        linkage: data.linkage,
        markdown:
          mdText`⚡ **Policy gateway blocked AI remediation for cluster "${cluster.clusterName}".** ${clusterPolicy.decision.summary}`.toString(),
        pingWorkspace: false,
      });
      return false;
    }

    if (
      wantsUnattended &&
      !askFirstReason &&
      clusterPolicy.decision.requiresApproval
    ) {
      askFirstReason = clusterPolicy.decision.summary;
    }

    /*
     * One unattended round per cluster at a time. An alert and an incident
     * of the same monitor each reach this point with their own subject, so
     * the per-subject dedupe above never sees the other one; two unattended
     * agents on one cluster would each verify and roll back on top of the
     * other's change. The execution runner re-checks this when the round
     * starts (rounds announced at the same moment cannot see each other
     * here); this check only keeps the announcement honest.
     */
    if (wantsUnattended && !askFirstReason) {
      try {
        const hold: ClusterRoundHold | null =
          await this.findRoundHoldingCluster({
            projectId: data.projectId,
            clusterId: cluster.clusterId,
            anyOrder: true,
          });

        if (hold) {
          askFirstReason = `another OneUptime AI round on this cluster ${hold.description}`;
        }
      } catch (error) {
        logger.error(
          `AutoRemediationRuleEngine: could not check cluster ${cluster.clusterId} for another AI round in flight; this round asks first: ${error}`,
          { projectId: data.projectId.toString() } as LogAttributes,
        );
        askFirstReason =
          "OneUptime AI could not confirm that no other AI round is changing this cluster";
      }
    }

    const isAutomatic: boolean = wantsUnattended && !askFirstReason;

    const suggestion: AutoRemediationSuggestion =
      new AutoRemediationSuggestion();
    suggestion.projectId = data.projectId;
    suggestion.kubernetesClusterId = new ObjectID(cluster.clusterId);
    suggestion.ruleNameSnapshot = getClusterRoundNameSnapshot(
      cluster.clusterName,
      data.round,
    );
    suggestion.status = AutoRemediationSuggestionStatus.Planning;
    suggestion.suggestionType = AutoRemediationSuggestionType.CommandPlan;
    suggestion.executionMode = isAutomatic
      ? AutoRemediationExecutionMode.FullAuto
      : AutoRemediationExecutionMode.Suggest;
    suggestion.verificationWindowMinutes = DEFAULT_VERIFICATION_WINDOW_MINUTES;
    /*
     * An Automatic cluster's operator asked for the loop to be closed:
     * once the monitors recover the signal resolves itself. With a human
     * approving, the human resolves.
     */
    suggestion.autoResolveOnRecovery = isAutomatic;
    if (data.linkage.incidentId) {
      suggestion.incidentId = data.linkage.incidentId;
    }
    if (data.linkage.alertId) {
      suggestion.alertId = data.linkage.alertId;
    }

    const created: AutoRemediationSuggestion =
      await AutoRemediationSuggestionService.create({
        data: suggestion,
        props: { isRoot: true },
      });

    const aiRunId: ObjectID | null = await AIInvestigationQueue.enqueue({
      projectId: data.projectId,
      subjectIncidentId: data.linkage.incidentId,
      subjectAlertId: data.linkage.alertId,
      subjectAutoRemediationSuggestionId: created.id!,
      remediationRunType: AIRunType.RemediationExecution,
      ...this.getRunLlmProviderInput(data.llmProviderId),
    });

    if (!aiRunId) {
      await AutoRemediationSuggestionService.updateOneById({
        id: created.id!,
        data: {
          status: AutoRemediationSuggestionStatus.NoneApplicable,
          rationaleMarkdown:
            "The AI remediation run could not be started — the daily autonomous AI budget is exhausted or no run could be queued. Re-enable by raising the budget or waiting for the daily reset.",
        },
        props: { isRoot: true },
      });
      return false;
    }

    await AutoRemediationSuggestionService.updateOneById({
      id: created.id!,
      data: { aiRunId },
      props: { isRoot: true },
    });

    /*
     * The feed states exactly what this round does, in the terms of the
     * canonical KubernetesAiRemediationMode comment. An Automatic round
     * runs safe (and allowlisted) changes on its own; a riskier change
     * never runs without a human — when the round finds only riskier
     * fixes it ends by proposing exactly those as a one-click approval
     * card, and when it also ran safe fixes a riskier one is proposed only
     * if verification shows they did not recover the service (the
     * follow-up round, which asks). A Bypass-approval round asks for
     * nothing but what always needs a human. In both, a protected-
     * namespace write, a node drain and a node taint always need a human,
     * and the round becomes a proposal if the hourly circuit breaker trips
     * or another unattended round holds the cluster — said here up front;
     * the execution runner posts its own explanation when that happens.
     */
    let markdown: string;

    // The cluster's name, as its agent reported it, is text in the feed.
    const clusterName: string = cluster.clusterName;

    if (wantsUnattended && askFirstReason) {
      markdown = mdText`⚡ **OneUptime AI is composing ${
        data.round > 1 ? "another" : "a"
      } kubectl fix for cluster "${clusterName}"**${
        data.round > 1
          ? mdText` (round ${data.round}) — the previous fix did not recover the service`
          : ""
      }. This round asks first because ${askFirstReason}: nothing runs until you approve the plan, which will appear here shortly.`.toString();
    } else if (isBypass) {
      markdown =
        data.round > 1
          ? mdText`⚡ **OneUptime AI is applying another kubectl fix on cluster "${clusterName}"** (round ${data.round}) — the previous fix did not recover the service. Approvals are bypassed for this cluster, so the new fix runs on its own: every kubectl change the policy allows, safe or riskier — except that ${KUBECTL_ALWAYS_ASKS_SUMMARY}, so AI proposes such a change for your approval; destructive commands never run. ${UNATTENDED_ROUND_PROPOSAL_FEED_SENTENCE} Progress appears here.`.toString()
          : mdText`⚡ **OneUptime AI is fixing cluster "${clusterName}".** Approvals are bypassed for this cluster: AI is diagnosing with kubectl and will apply whatever fix the policy allows — safe or riskier — on its own, without asking, except that ${KUBECTL_ALWAYS_ASKS_SUMMARY}, so AI proposes such a change for your approval; destructive commands never run. ${UNATTENDED_ROUND_PROPOSAL_FEED_SENTENCE} Progress appears here.`.toString();
    } else if (isAutomatic) {
      markdown =
        mdText`⚡ **OneUptime AI is fixing cluster "${clusterName}".** Automatic remediation is on for this cluster: AI is diagnosing with kubectl and will apply safe changes (${KUBECTL_SAFE_CHANGES_SUMMARY}), plus riskier changes whose shape the cluster's kubectl allowlist names, on its own. A riskier change never runs on its own otherwise: if the round finds only riskier fixes, AI proposes exactly those for your one-click approval; if it also applied safe changes, a riskier fix is proposed only if verification shows the service did not recover. ${capitalizeFirst(
          KUBECTL_ALWAYS_ASKS_SUMMARY,
        )}, and destructive commands never run. ${UNATTENDED_ROUND_PROPOSAL_FEED_SENTENCE} Progress appears here.`.toString();
    } else {
      markdown =
        data.round > 1
          ? mdText`⚡ **OneUptime AI is composing another kubectl fix for cluster "${clusterName}"** (round ${data.round}) — the previous fix did not recover the service. This round asks first: nothing runs until you approve the new plan, which will appear here shortly.`.toString()
          : mdText`⚡ **OneUptime AI is composing a kubectl fix for cluster "${clusterName}".** Nothing runs until you approve the plan — it will appear here shortly.`.toString();
    }

    await this.postFeedItem({
      projectId: data.projectId,
      linkage: data.linkage,
      markdown,
      pingWorkspace: false,
    });

    return true;
  }

  /*
   * Resource-level remediation: the signal is linked to infrastructure
   * resources (Docker and Podman hosts, Docker Swarm, Proxmox, VMware and
   * Ceph clusters, database servers, hosts) and a resource's AI page lets AI
   * fix it. The first eligible resource — in ALL_AI_RESOURCE_TYPES order,
   * with fixes on (mode not Disabled) and remediation ready — gets ONE AI
   * command run with that resource as its only target, exactly as a
   * cluster's round does: Automatic runs its first round FullAuto (safe
   * changes, and allowlisted riskier ones, without a human; a riskier fix is
   * proposed), BypassApproval runs every round FullAuto (what the policy
   * says always needs a human still asks), RequireApproval runs Suggest.
   *
   * One resource lane per signal, and only when the signal has no cluster
   * round (started now or earlier): a cluster round is the more established
   * lane, and two AI rounds fixing different parts of one signal would each
   * verify and roll back on top of the other. Returns how much of the
   * per-subject budget it used (0 or 1). Never throws.
   */
  private async applyResourceLevelRemediation(data: {
    projectId: ObjectID;
    linkage: SubjectLinkage;
    existingSuggestions: Array<AutoRemediationSuggestion>;
    budget: number;
    clusterRoundStarted: boolean;
    recorder?: AutoRemediationDecisionRecorder | undefined;
    // A matching rule that asks before fixing: the round asks first.
    askFirst?: RuleAskFirst | undefined;
    // The LLM provider the matching AI fix rules pick ("" for none).
    llmProviderId?: string | undefined;
  }): Promise<number> {
    const recorder: AutoRemediationDecisionRecorder | undefined = data.recorder;

    if (data.budget <= 0) {
      recorder?.add({
        lane: AutoRemediationDecisionLane.Resource,
        reason: AutoRemediationDecisionReason.ResourceSkippedLimit,
      });
      return 0;
    }

    if (data.clusterRoundStarted) {
      recorder?.add({
        lane: AutoRemediationDecisionLane.Resource,
        reason: AutoRemediationDecisionReason.ResourceSkippedForClusterRound,
      });
      return 0;
    }

    const hasOtherAiRound: boolean = data.existingSuggestions.some(
      (suggestion: AutoRemediationSuggestion): boolean => {
        return Boolean(suggestion.kubernetesClusterId || suggestion.resourceId);
      },
    );

    if (hasOtherAiRound) {
      recorder?.add({
        lane: AutoRemediationDecisionLane.Resource,
        reason: AutoRemediationDecisionReason.ResourceSkippedForOtherRound,
      });
      return 0;
    }

    let statuses: Array<ResourceAiAccessStatus> = [];

    try {
      statuses = await ResourceAiAccessService.getStatusesForSubject({
        projectId: data.projectId,
        incidentId: data.linkage.incidentId,
        alertId: data.linkage.alertId,
      });
    } catch (error) {
      recorder?.add({
        lane: AutoRemediationDecisionLane.Resource,
        reason: AutoRemediationDecisionReason.ResourceLookupFailed,
      });
      logger.error(
        `AutoRemediationRuleEngine: could not resolve infrastructure access for the subject; skipping resource-level remediation: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      return 0;
    }

    const aiStatuses: Array<ResourceAiAccessStatus> = statuses.filter(
      (status: ResourceAiAccessStatus): boolean => {
        return isAiResourceType(status.resourceType);
      },
    );

    if (aiStatuses.length === 0 && recorder) {
      recorder.add({
        lane: AutoRemediationDecisionLane.Resource,
        reason: AutoRemediationDecisionReason.ResourceNoneLinked,
        monitors: await recorder.getSubjectMonitors(),
      });
    }

    const eligible: ResourceAiAccessStatus | undefined = statuses
      .filter((status: ResourceAiAccessStatus): boolean => {
        return (
          isAiResourceType(status.resourceType) &&
          status.aiRemediationMode !== ResourceAiRemediationMode.Disabled &&
          status.isRemediationReady
        );
      })
      .sort((a: ResourceAiAccessStatus, b: ResourceAiAccessStatus): number => {
        return (
          ALL_AI_RESOURCE_TYPES.indexOf(a.resourceType) -
          ALL_AI_RESOURCE_TYPES.indexOf(b.resourceType)
        );
      })[0];

    // Every linked resource that did not get the round says why.
    for (const status of aiStatuses) {
      if (status === eligible) {
        continue;
      }

      const resourceNames: {
        resourceType: string;
        resourceId: string;
        resourceName: string;
        remediationMode: string;
      } = {
        resourceType: status.resourceType,
        resourceId: status.resourceId,
        resourceName: status.resourceName,
        remediationMode: status.aiRemediationMode,
      };

      if (status.aiRemediationMode === ResourceAiRemediationMode.Disabled) {
        recorder?.add({
          lane: AutoRemediationDecisionLane.Resource,
          reason: AutoRemediationDecisionReason.ResourceFixesOff,
          ...resourceNames,
        });
      } else if (!status.isRemediationReady) {
        recorder?.add({
          lane: AutoRemediationDecisionLane.Resource,
          reason: AutoRemediationDecisionReason.ResourceNotReady,
          ...resourceNames,
          gaps: AutoRemediationDecisionRecorder.getResourceRemediationGaps(
            status,
          ),
        });
      } else {
        recorder?.add({
          lane: AutoRemediationDecisionLane.Resource,
          reason: AutoRemediationDecisionReason.ResourceNotChosen,
          ...resourceNames,
        });
      }
    }

    if (!eligible) {
      return 0;
    }

    const eligibleNames: {
      resourceType: string;
      resourceId: string;
      resourceName: string;
      remediationMode: string;
    } = {
      resourceType: eligible.resourceType,
      resourceId: eligible.resourceId,
      resourceName: eligible.resourceName,
      remediationMode: eligible.aiRemediationMode,
    };

    try {
      const started: boolean = await this.startResourceCommandRun({
        projectId: data.projectId,
        resource: eligible,
        linkage: data.linkage,
        round: 1,
        askFirstReason: data.askFirst?.reason,
        llmProviderId: data.llmProviderId,
      });

      const isAskedByRule: boolean = Boolean(
        data.askFirst &&
          doesResourceModeRunRoundUnattended(eligible.aiRemediationMode, 1),
      );

      recorder?.add({
        lane: AutoRemediationDecisionLane.Resource,
        reason: started
          ? AutoRemediationDecisionReason.ResourceRoundStarted
          : AutoRemediationDecisionReason.ResourceRoundNotStarted,
        ...eligibleNames,
        ...(isAskedByRule
          ? {
              remediationMode: ResourceAiRemediationMode.RequireApproval,
              ruleName: data.askFirst?.ruleName,
            }
          : {}),
      });

      return started ? 1 : 0;
    } catch (error) {
      recorder?.add({
        lane: AutoRemediationDecisionLane.Resource,
        reason: AutoRemediationDecisionReason.ResourceRoundNotStarted,
        ...eligibleNames,
      });
      logger.error(
        `AutoRemediationRuleEngine: could not start resource-level remediation for ${eligible.resourceType} ${eligible.resourceId}: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      return 0;
    }
  }

  /*
   * A follow-up round after a resource plan ran and verification failed —
   * startFollowUpClusterRemediation for a resource: Suggest for
   * RequireApproval and Automatic resources, unattended again for
   * BypassApproval ones, capped by MAX_RESOURCE_REMEDIATION_ROUNDS_PER_SUBJECT,
   * and asking first whatever the mode when `forceSuggest` is set (the
   * failed round's rollback did not complete). Called by the verifier;
   * never throws.
   */
  @CaptureSpan()
  public async startFollowUpResourceRemediation(data: {
    projectId: ObjectID;
    resourceType: AiResourceType;
    resourceId: ObjectID;
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
    forceSuggest?: boolean | undefined;
    // Completes "this round asks first because ..." on the feed.
    forceSuggestReason?: string | undefined;
  }): Promise<boolean> {
    try {
      if (!isAiResourceType(data.resourceType)) {
        return false;
      }

      const project: Project | null = await ProjectService.findOneById({
        id: data.projectId,
        select: { enableAi: true },
        props: { isRoot: true },
      });

      if (!project || project.enableAi === false) {
        return false;
      }

      const linkage: SubjectLinkage = {
        incidentId: data.incidentId,
        alertId: data.alertId,
      };

      if (!linkage.incidentId && !linkage.alertId) {
        return false;
      }

      const priorRounds: number = (
        await AutoRemediationSuggestionService.countBy({
          query: {
            ...(linkage.incidentId
              ? { incidentId: linkage.incidentId }
              : { alertId: linkage.alertId! }),
            resourceType: data.resourceType,
            resourceId: data.resourceId,
          },
          props: { isRoot: true },
        })
      ).toNumber();

      if (priorRounds >= MAX_RESOURCE_REMEDIATION_ROUNDS_PER_SUBJECT) {
        logger.debug(
          `AutoRemediationRuleEngine: ${data.resourceType} ${data.resourceId.toString()} already used ${priorRounds} remediation round(s) on this subject; not asking again.`,
          { projectId: data.projectId.toString() } as LogAttributes,
        );
        return false;
      }

      const status: ResourceAiAccessStatus | null =
        await ResourceAiAccessService.getStatusForResource({
          projectId: data.projectId,
          resourceType: data.resourceType,
          resourceId: data.resourceId,
        });

      if (
        !status ||
        !status.isRemediationReady ||
        status.aiRemediationMode === ResourceAiRemediationMode.Disabled
      ) {
        return false;
      }

      return await this.startResourceCommandRun({
        projectId: data.projectId,
        resource: status,
        linkage,
        round: priorRounds + 1,
        // The provider the round before it used: the same fix, again.
        llmProviderId: await this.getLatestRoundLlmProviderId({
          linkage,
          resourceType: data.resourceType,
          resourceId: data.resourceId,
        }),
        askFirstReason:
          data.forceSuggest === true
            ? data.forceSuggestReason ||
              "the previous fix's rollback did not complete, so its change may still be applied"
            : undefined,
      });
    } catch (error) {
      logger.error(
        `AutoRemediationRuleEngine: follow-up resource remediation failed: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      return false;
    }
  }

  /*
   * A follow-up round after an External MCP remediation ran and verification
   * failed: starts a Round-2 McpToolCalls proposal (always Suggest mode so a
   * human approves before any second-round external tool writes run), capped
   * by MAX_MCP_REMEDIATION_ROUNDS_PER_SUBJECT. Called by RemediationVerifier
   * once compensating rollback settles; never throws.
   */
  @CaptureSpan()
  public async startFollowUpMcpRemediation(data: {
    projectId: ObjectID;
    autoRemediationRuleId?: ObjectID | undefined;
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
    forceSuggest?: boolean | undefined;
    forceSuggestReason?: string | undefined;
  }): Promise<boolean> {
    try {
      const project: Project | null = await ProjectService.findOneById({
        id: data.projectId,
        select: { enableAi: true },
        props: { isRoot: true },
      });

      if (!project || project.enableAi === false) {
        return false;
      }

      const linkage: SubjectLinkage = {
        incidentId: data.incidentId,
        alertId: data.alertId,
      };

      if (!linkage.incidentId && !linkage.alertId) {
        return false;
      }

      const priorRounds: number = (
        await AutoRemediationSuggestionService.countBy({
          query: {
            ...(linkage.incidentId
              ? { incidentId: linkage.incidentId }
              : { alertId: linkage.alertId! }),
            suggestionType: AutoRemediationSuggestionType.McpToolCalls,
          },
          props: { isRoot: true },
        })
      ).toNumber();

      if (priorRounds >= MAX_MCP_REMEDIATION_ROUNDS_PER_SUBJECT) {
        logger.debug(
          `AutoRemediationRuleEngine: MCP remediation already used ${priorRounds} round(s) on this subject; not starting another follow-up.`,
          { projectId: data.projectId.toString() } as LogAttributes,
        );
        return false;
      }

      let rule: AutoRemediationRule | null = null;
      let allowance: ExternalMcpServerAllowance = EVERY_EXTERNAL_MCP_SERVER;

      if (data.autoRemediationRuleId) {
        rule = await AutoRemediationRuleService.findOneById({
          id: data.autoRemediationRuleId,
          select: {
            _id: true,
            projectId: true,
            name: true,
            isEnabled: true,
            fixes: true,
            executionMode: true,
            verificationWindowMinutes: true,
            autoResolveOnVerifiedRecovery: true,
            llmProviderId: true,
            externalMcpServers: { _id: true },
          },
          props: { isRoot: true },
        });

        if (
          !rule ||
          rule.projectId?.toString() !== data.projectId.toString() ||
          rule.isEnabled === false ||
          rule.fixes === false
        ) {
          return false;
        }

        const serverIds: Array<string> = readExternalMcpServerIds(
          rule.externalMcpServers,
        );
        allowance =
          serverIds.length === 0
            ? EVERY_EXTERNAL_MCP_SERVER
            : { isEveryServer: false, serverIds };
      }

      if (
        !(await this.mayFixThroughMcpServers({
          projectId: data.projectId,
          allowance,
        }))
      ) {
        return false;
      }

      return await this.startMcpFix({
        projectId: data.projectId,
        rule,
        linkage,
        // Round-2 MCP follow-up always proposes for human approval.
        executionMode: AutoRemediationExecutionMode.Suggest,
      });
    } catch (error) {
      logger.error(
        `AutoRemediationRuleEngine: follow-up MCP remediation failed: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      return false;
    }
  }

  /*
   * startClusterCommandRun for a resource: the suggestion carries the
   * resource's type and id, its snapshot mode follows the same rules
   * (unattended for BypassApproval, and for Automatic on round 1 only;
   * asking first when another round holds the resource or that cannot be
   * checked), and the feed says exactly what the round does.
   */
  private async startResourceCommandRun(data: {
    projectId: ObjectID;
    resource: ResourceAiAccessStatus;
    linkage: SubjectLinkage;
    round: number;
    // Set when a round that would run unattended must ask first anyway.
    askFirstReason?: string | undefined;
    // The LLM provider a rule picks for the round ("" or none for none).
    llmProviderId?: string | undefined;
  }): Promise<boolean> {
    const { resource } = data;
    const noun: string = describeResourceNoun(resource.resourceType);
    const label: string = describeResourceForFeed(resource);
    const agentName: string =
      AI_RESOURCE_TYPE_INFO[resource.resourceType].agentDisplayName;

    const isBypass: boolean =
      resource.aiRemediationMode === ResourceAiRemediationMode.BypassApproval;
    const wantsUnattended: boolean = doesResourceModeRunRoundUnattended(
      resource.aiRemediationMode,
      data.round,
    );

    let askFirstReason: string | null = data.askFirstReason || null;

    const resourcePolicy: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: data.projectId.toString(),
        plane: PolicyExecutionPlane.InfraAgent,
        action: "start_resource_remediation",
        riskTier: PolicyRiskTier.StandardWrite,
        category: PolicyActionCategory.ReliabilityFix,
        isReliabilityFix: true,
        isAutomated: wantsUnattended && !askFirstReason,
        target: {
          resourceType: resource.resourceType,
          resourceId: resource.resourceId,
          resourceName: resource.resourceName,
        },
        ...(data.linkage.incidentId
          ? { correlationId: data.linkage.incidentId.toString() }
          : data.linkage.alertId
            ? { correlationId: data.linkage.alertId.toString() }
            : {}),
      });

    if (resourcePolicy.decision.denied) {
      await this.postFeedItem({
        projectId: data.projectId,
        linkage: data.linkage,
        markdown:
          mdText`⚡ **Policy gateway blocked AI remediation for ${label}.** ${resourcePolicy.decision.summary}`.toString(),
        pingWorkspace: false,
      });
      return false;
    }

    if (
      wantsUnattended &&
      !askFirstReason &&
      resourcePolicy.decision.requiresApproval
    ) {
      askFirstReason = resourcePolicy.decision.summary;
    }

    // One unattended round per resource at a time (see startClusterCommandRun).
    if (wantsUnattended && !askFirstReason) {
      try {
        const hold: ResourceRoundHold | null =
          await this.findRoundHoldingResource({
            projectId: data.projectId,
            resourceType: resource.resourceType,
            resourceId: resource.resourceId,
            anyOrder: true,
          });

        if (hold) {
          askFirstReason = `another OneUptime AI round on this ${noun} ${hold.description}`;
        }
      } catch (error) {
        logger.error(
          `AutoRemediationRuleEngine: could not check ${resource.resourceType} ${resource.resourceId} for another AI round in flight; this round asks first: ${error}`,
          { projectId: data.projectId.toString() } as LogAttributes,
        );
        askFirstReason = `OneUptime AI could not confirm that no other AI round is changing this ${noun}`;
      }
    }

    const isAutomatic: boolean = wantsUnattended && !askFirstReason;

    const suggestion: AutoRemediationSuggestion =
      new AutoRemediationSuggestion();
    suggestion.projectId = data.projectId;
    suggestion.resourceType = resource.resourceType;
    suggestion.resourceId = new ObjectID(resource.resourceId);
    suggestion.ruleNameSnapshot = getResourceRoundNameSnapshot(
      resource.resourceType,
      resource.resourceName,
      data.round,
    );
    suggestion.status = AutoRemediationSuggestionStatus.Planning;
    suggestion.suggestionType = AutoRemediationSuggestionType.CommandPlan;
    suggestion.executionMode = isAutomatic
      ? AutoRemediationExecutionMode.FullAuto
      : AutoRemediationExecutionMode.Suggest;
    suggestion.verificationWindowMinutes = DEFAULT_VERIFICATION_WINDOW_MINUTES;
    // Closed loop only when nobody approves: the human resolves otherwise.
    suggestion.autoResolveOnRecovery = isAutomatic;
    if (data.linkage.incidentId) {
      suggestion.incidentId = data.linkage.incidentId;
    }
    if (data.linkage.alertId) {
      suggestion.alertId = data.linkage.alertId;
    }

    const created: AutoRemediationSuggestion =
      await AutoRemediationSuggestionService.create({
        data: suggestion,
        props: { isRoot: true },
      });

    const aiRunId: ObjectID | null = await AIInvestigationQueue.enqueue({
      projectId: data.projectId,
      subjectIncidentId: data.linkage.incidentId,
      subjectAlertId: data.linkage.alertId,
      subjectAutoRemediationSuggestionId: created.id!,
      remediationRunType: AIRunType.RemediationExecution,
      ...this.getRunLlmProviderInput(data.llmProviderId),
    });

    if (!aiRunId) {
      await AutoRemediationSuggestionService.updateOneById({
        id: created.id!,
        data: {
          status: AutoRemediationSuggestionStatus.NoneApplicable,
          rationaleMarkdown:
            "The AI remediation run could not be started — the daily autonomous AI budget is exhausted or no run could be queued. Re-enable by raising the budget or waiting for the daily reset.",
        },
        props: { isRoot: true },
      });
      return false;
    }

    await AutoRemediationSuggestionService.updateOneById({
      id: created.id!,
      data: { aiRunId },
      props: { isRoot: true },
    });

    /*
     * The feed states exactly what this round does, in the terms of the
     * canonical ResourceAiRemediationMode comment — the resource wording of
     * startClusterCommandRun's announcement.
     */
    const proposalSentence: string = getResourceRoundProposalFeedSentence(noun);
    let markdown: string;

    if (wantsUnattended && askFirstReason) {
      markdown = mdText`⚡ **OneUptime AI is composing ${
        data.round > 1 ? "another" : "a"
      } fix for ${label}**${
        data.round > 1
          ? mdText` (round ${data.round}) — the previous fix did not recover the service`
          : ""
      }. This round asks first because ${askFirstReason}: nothing runs until you approve the plan, which will appear here shortly.`.toString();
    } else if (isBypass) {
      markdown =
        data.round > 1
          ? mdText`⚡ **OneUptime AI is applying another fix on ${label}** (round ${data.round}) — the previous fix did not recover the service. Approvals are bypassed for this ${noun}, so the new fix runs on its own through its ${agentName}: every change the command policy allows, safe or riskier — except that ${RESOURCE_ALWAYS_ASKS_SUMMARY}, so AI proposes such a change for your approval; destructive commands never run. ${proposalSentence} Progress appears here.`.toString()
          : mdText`⚡ **OneUptime AI is fixing ${label}.** Approvals are bypassed for this ${noun}: AI is diagnosing through its ${agentName} and will apply whatever fix the command policy allows — safe or riskier — on its own, without asking, except that ${RESOURCE_ALWAYS_ASKS_SUMMARY}, so AI proposes such a change for your approval; destructive commands never run. ${proposalSentence} Progress appears here.`.toString();
    } else if (isAutomatic) {
      markdown =
        mdText`⚡ **OneUptime AI is fixing ${label}.** Automatic remediation is on for this ${noun}: AI is diagnosing through its ${agentName} and will apply safe changes (${RESOURCE_SAFE_CHANGES_SUMMARY}), plus riskier changes whose shape the ${noun}'s command allowlist names, on its own. A riskier change never runs on its own otherwise: if the round finds only riskier fixes, AI proposes exactly those for your one-click approval; if it also applied safe changes, a riskier fix is proposed only if verification shows the service did not recover. ${capitalizeFirst(
          RESOURCE_ALWAYS_ASKS_SUMMARY,
        )}, and destructive commands never run. ${proposalSentence} Progress appears here.`.toString();
    } else {
      markdown =
        data.round > 1
          ? mdText`⚡ **OneUptime AI is composing another fix for ${label}** (round ${data.round}) — the previous fix did not recover the service. This round asks first: nothing runs until you approve the new plan, which will appear here shortly.`.toString()
          : mdText`⚡ **OneUptime AI is composing a fix for ${label}.** Nothing runs until you approve the plan — it will appear here shortly.`.toString();
    }

    await this.postFeedItem({
      projectId: data.projectId,
      linkage: data.linkage,
      markdown,
      pingWorkspace: false,
    });

    return true;
  }

  /*
   * AI path: create a Planning suggestion and enqueue a RemediationPlan run
   * on the durable AI queue. The planning runner fills in the picked runbook
   * and rationale (or NoneApplicable), from the rule's runbooks or - with
   * none named, or no rule - every enabled runbook of the project. A pick is
   * proposed for one-click approval, unless the suggestion was made FullAuto
   * here (a rule that fixes without asking and names its runbooks), when the
   * planning run starts it once the rule and its breaker still allow it.
   */
  // Whether the AI planning run was queued.
  private async startAiPlanning(data: {
    projectId: ObjectID;
    // The rule the pick is for; none for the project's default (no rule set up).
    rule: AutoRemediationRule | null;
    linkage: SubjectLinkage;
    /*
     * FullAuto: the runbook picked starts right away, once the planning run
     * re-reads the rule and its hourly breaker
     * (AutoRemediationFix.mayAiPickedRunbookStartWithoutAsking). Suggest: it
     * is proposed for one-click approval.
     */
    executionMode: AutoRemediationExecutionMode;
    /*
     * Whether the feed says the rule matched and AI is picking: a rule saved
     * before rules were simplified says so, as it always has. Every other
     * pick says nothing until it has something to say - the runbook it
     * proposes or starts - and the incident's Remediation card says it is
     * picking.
     */
    isAnnounced: boolean;
  }): Promise<boolean> {
    const suggestion: AutoRemediationSuggestion =
      new AutoRemediationSuggestion();
    suggestion.projectId = data.projectId;
    if (data.rule?.id) {
      suggestion.autoRemediationRuleId = data.rule.id;
    }
    suggestion.ruleNameSnapshot = data.rule
      ? data.rule.name || "AI rule"
      : DEFAULT_RUNBOOK_PICK_NAME;
    suggestion.status = AutoRemediationSuggestionStatus.Planning;
    suggestion.executionMode = data.executionMode;
    suggestion.verificationWindowMinutes =
      data.rule?.verificationWindowMinutes ||
      DEFAULT_VERIFICATION_WINDOW_MINUTES;
    suggestion.autoResolveOnRecovery =
      data.rule?.autoResolveOnVerifiedRecovery === true;
    if (data.linkage.incidentId) {
      suggestion.incidentId = data.linkage.incidentId;
    }
    if (data.linkage.alertId) {
      suggestion.alertId = data.linkage.alertId;
    }

    const created: AutoRemediationSuggestion =
      await AutoRemediationSuggestionService.create({
        data: suggestion,
        props: { isRoot: true },
      });

    const aiRunId: ObjectID | null = await AIInvestigationQueue.enqueue({
      projectId: data.projectId,
      subjectIncidentId: data.linkage.incidentId,
      subjectAlertId: data.linkage.alertId,
      subjectAutoRemediationSuggestionId: created.id!,
      // The LLM provider the rule picks; none for the project's default pick.
      ...this.getRunLlmProviderInput(
        data.rule ? getRuleLlmProviderId(data.rule) : "",
      ),
    });

    if (!aiRunId) {
      /*
       * Budget exhausted or run creation failed — do not leave the
       * suggestion stuck in Planning forever.
       */
      await AutoRemediationSuggestionService.updateOneById({
        id: created.id!,
        data: {
          status: AutoRemediationSuggestionStatus.NoneApplicable,
          rationaleMarkdown:
            "AI planning could not be started — the daily autonomous AI budget is exhausted or no run could be queued. Re-enable by raising the budget or waiting for the daily reset.",
        },
        props: { isRoot: true },
      });
      return false;
    }

    await AutoRemediationSuggestionService.updateOneById({
      id: created.id!,
      data: {
        aiRunId,
      },
      props: { isRoot: true },
    });

    if (data.isAnnounced && data.rule) {
      await this.postFeedItem({
        projectId: data.projectId,
        linkage: data.linkage,
        markdown:
          mdText`⚡ **AI rule "${data.rule.name}" matched.** AI is picking the most applicable runbook — a suggestion will appear here shortly.`.toString(),
        pingWorkspace: false,
      });
    }

    return true;
  }

  /*
   * The project's default when no rule is set up: OneUptime AI fixes every
   * new signal, and may pick any of the project's runbooks for it. With no
   * runbook named, its pick is always proposed for approval. Nothing is
   * started, and nothing said, when the project has no enabled runbook or
   * no LLM provider: the card's other lines say what was fixed.
   */
  private async startDefaultRunbookPick(data: {
    projectId: ObjectID;
    linkage: SubjectLinkage;
    recorder: AutoRemediationDecisionRecorder;
    isAiAvailable: () => Promise<boolean>;
  }): Promise<void> {
    if (
      !(await this.hasRunbooksToPick({
        projectId: data.projectId,
        runbookIds: [],
      }))
    ) {
      return;
    }

    if (!(await data.isAiAvailable())) {
      return;
    }

    const isPickStarted: boolean = await this.startAiPlanning({
      projectId: data.projectId,
      rule: null,
      linkage: data.linkage,
      executionMode: AutoRemediationExecutionMode.Suggest,
      isAnnounced: false,
    });

    data.recorder.add({
      lane: AutoRemediationDecisionLane.Project,
      reason: isPickStarted
        ? AutoRemediationDecisionReason.AiPickingRunbook
        : AutoRemediationDecisionReason.AiRunbookPickNotStarted,
    });
  }

  /*
   * The project's default when no rule is set up, for its external MCP
   * servers: OneUptime AI works out a fix through any of them and proposes
   * every change for approval. Nothing is started, and nothing said, when
   * no server is on, none offers a tool that may change something, or the
   * project has no LLM provider.
   */
  private async startDefaultMcpFix(data: {
    projectId: ObjectID;
    linkage: SubjectLinkage;
    recorder: AutoRemediationDecisionRecorder;
    isAiAvailable: () => Promise<boolean>;
  }): Promise<void> {
    if (
      !(await this.mayFixThroughMcpServers({
        projectId: data.projectId,
        allowance: EVERY_EXTERNAL_MCP_SERVER,
      }))
    ) {
      return;
    }

    if (!(await data.isAiAvailable())) {
      return;
    }

    const isStarted: boolean = await this.startMcpFix({
      projectId: data.projectId,
      rule: null,
      linkage: data.linkage,
      executionMode: AutoRemediationExecutionMode.Suggest,
    });

    data.recorder.add({
      lane: AutoRemediationDecisionLane.Project,
      reason: isStarted
        ? AutoRemediationDecisionReason.AiFixingThroughMcpServers
        : AutoRemediationDecisionReason.AiMcpFixNotStarted,
    });
  }

  /*
   * A matching OneUptime AI rule's fix through the external MCP servers it
   * allows (all of the project's when it names none - once a signal). Says
   * nothing when none of those servers is on or offers a tool that may
   * change something.
   */
  private async startRuleMcpFix(data: {
    projectId: ObjectID;
    rule: AutoRemediationRule;
    linkage: SubjectLinkage;
    recorder: AutoRemediationDecisionRecorder;
    ruleNames: { ruleId?: string | undefined; ruleName?: string };
    isAiAvailable: () => Promise<boolean>;
    isEveryServerFixStarted: boolean;
    anotherRuleAsksFirst: boolean;
    agentRoundStarted: boolean;
    unattendedPickStarted: boolean;
  }): Promise<{ isStarted: boolean; isEveryServer: boolean }> {
    const serverIds: Array<string> = readExternalMcpServerIds(
      data.rule.externalMcpServers,
    );
    const isEveryServer: boolean = serverIds.length === 0;

    if (isEveryServer && data.isEveryServerFixStarted) {
      return { isStarted: false, isEveryServer };
    }

    const allowance: ExternalMcpServerAllowance = isEveryServer
      ? EVERY_EXTERNAL_MCP_SERVER
      : { isEveryServer: false, serverIds };

    if (
      !(await this.mayFixThroughMcpServers({
        projectId: data.projectId,
        allowance,
      }))
    ) {
      return { isStarted: false, isEveryServer };
    }

    if (!(await data.isAiAvailable())) {
      data.recorder.add({
        lane: AutoRemediationDecisionLane.Rule,
        reason: AutoRemediationDecisionReason.RuleSkippedNoLlmProvider,
        ...data.ruleNames,
      });
      return { isStarted: false, isEveryServer };
    }

    const isStarted: boolean = await this.startMcpFix({
      projectId: data.projectId,
      rule: data.rule,
      linkage: data.linkage,
      executionMode: mayMcpFixChangeWithoutAsking({
        executionMode: data.rule.executionMode,
        namesMcpServers: !isEveryServer,
        anotherRuleAsksFirst: data.anotherRuleAsksFirst,
        agentRoundStarted: data.agentRoundStarted,
        unattendedPickStarted: data.unattendedPickStarted,
      })
        ? AutoRemediationExecutionMode.FullAuto
        : AutoRemediationExecutionMode.Suggest,
    });

    data.recorder.add({
      lane: AutoRemediationDecisionLane.Rule,
      reason: isStarted
        ? AutoRemediationDecisionReason.RuleAiFixingThroughMcpServers
        : AutoRemediationDecisionReason.RuleAiRunNotStarted,
      ...data.ruleNames,
    });

    return { isStarted, isEveryServer };
  }

  /*
   * Whether any MCP server this fix may use could make it. A failed read
   * starts no fix through them and stops nothing else: every other fix of
   * the signal goes on as if the project had no MCP server.
   */
  private async mayFixThroughMcpServers(data: {
    projectId: ObjectID;
    allowance: ExternalMcpServerAllowance;
  }): Promise<boolean> {
    try {
      return await ExternalMcpServerService.hasServersThatMayFix({
        ...data,
        readMarks: async (
          externalMcpServerId: ObjectID,
        ): Promise<Array<ExternalMcpToolReadOnlyMarkRecord>> => {
          return await ExternalMcpToolReadOnlyMarkService.findMarksOfServer({
            projectId: data.projectId,
            externalMcpServerId,
          });
        },
      });
    } catch (error) {
      logger.error(
        `AutoRemediationRuleEngine: could not read the external MCP servers; fixing without them: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      return false;
    }
  }

  /*
   * A fix through MCP servers: a Planning McpToolCalls suggestion and a
   * RemediationExecution run (McpRemediationRunner works it). The
   * suggestion's executionMode says whether it may make its changes itself;
   * the run reads the rule again before it does. It says nothing in the
   * feed until it has something to say - the fix it proposes or made - and
   * the Remediation card says it is working.
   */
  // Whether the run was queued.
  private async startMcpFix(data: {
    projectId: ObjectID;
    // The rule the fix is for; none for the project's default.
    rule: AutoRemediationRule | null;
    linkage: SubjectLinkage;
    executionMode: AutoRemediationExecutionMode;
  }): Promise<boolean> {
    const mcpStartPolicy: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: data.projectId.toString(),
        plane: PolicyExecutionPlane.ExternalMcp,
        action: "start_mcp_remediation",
        riskTier: PolicyRiskTier.StandardWrite,
        category: PolicyActionCategory.ReliabilityFix,
        isReliabilityFix: true,
        isAutomated:
          data.executionMode === AutoRemediationExecutionMode.FullAuto,
        target: {
          resourceType: "AutoRemediationRule",
          ...(data.rule?.id ? { resourceId: data.rule.id.toString() } : {}),
          ...(data.rule?.name ? { resourceName: data.rule.name } : {}),
        },
        ...(data.linkage.incidentId
          ? { correlationId: data.linkage.incidentId.toString() }
          : data.linkage.alertId
            ? { correlationId: data.linkage.alertId.toString() }
            : {}),
      });

    if (mcpStartPolicy.decision.denied) {
      logger.warn(
        `AutoRemediationRuleEngine: policy gateway blocked MCP remediation start: ${mcpStartPolicy.decision.summary}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      return false;
    }

    const effectiveExecutionMode: AutoRemediationExecutionMode =
      data.executionMode === AutoRemediationExecutionMode.FullAuto &&
      mcpStartPolicy.decision.requiresApproval
        ? AutoRemediationExecutionMode.Suggest
        : data.executionMode;

    const suggestion: AutoRemediationSuggestion =
      new AutoRemediationSuggestion();
    suggestion.projectId = data.projectId;
    if (data.rule?.id) {
      suggestion.autoRemediationRuleId = data.rule.id;
    }
    suggestion.ruleNameSnapshot = data.rule
      ? data.rule.name || "AI rule"
      : DEFAULT_RUNBOOK_PICK_NAME;
    suggestion.status = AutoRemediationSuggestionStatus.Planning;
    suggestion.suggestionType = AutoRemediationSuggestionType.McpToolCalls;
    // The LLM provider the rule picks; none for the project's default fix.
    const llmProviderId: string = data.rule
      ? getRuleLlmProviderId(data.rule)
      : "";
    suggestion.executionMode = effectiveExecutionMode;
    suggestion.verificationWindowMinutes =
      data.rule?.verificationWindowMinutes ||
      DEFAULT_VERIFICATION_WINDOW_MINUTES;
    suggestion.autoResolveOnRecovery =
      data.rule?.autoResolveOnVerifiedRecovery === true;
    if (data.linkage.incidentId) {
      suggestion.incidentId = data.linkage.incidentId;
    }
    if (data.linkage.alertId) {
      suggestion.alertId = data.linkage.alertId;
    }

    const created: AutoRemediationSuggestion =
      await AutoRemediationSuggestionService.create({
        data: suggestion,
        props: { isRoot: true },
      });

    const aiRunId: ObjectID | null = await AIInvestigationQueue.enqueue({
      projectId: data.projectId,
      subjectIncidentId: data.linkage.incidentId,
      subjectAlertId: data.linkage.alertId,
      subjectAutoRemediationSuggestionId: created.id!,
      remediationRunType: AIRunType.RemediationExecution,
      ...this.getRunLlmProviderInput(llmProviderId),
    });

    if (!aiRunId) {
      await AutoRemediationSuggestionService.updateOneById({
        id: created.id!,
        data: {
          status: AutoRemediationSuggestionStatus.NoneApplicable,
          rationaleMarkdown:
            "The fix through MCP servers could not be started — the daily autonomous AI budget is exhausted or no run could be queued. Re-enable by raising the budget or waiting for the daily reset.",
        },
        props: { isRoot: true },
      });
      return false;
    }

    await AutoRemediationSuggestionService.updateOneById({
      id: created.id!,
      data: {
        aiRunId,
      },
      props: { isRoot: true },
    });

    return true;
  }

  /*
   * Whether OneUptime AI has a runbook to pick from: one of `runbookIds`
   * (a rule's runbooks) that is enabled in the project, or - with none
   * named - any enabled runbook of the project.
   */
  private async hasRunbooksToPick(data: {
    projectId: ObjectID;
    runbookIds: Array<string>;
  }): Promise<boolean> {
    /*
     * None while the server has Runbooks switched off (#9489): OneUptime
     * AI picks no runbook then, and says nothing, as for a project with
     * none (RunbookStarter would refuse to start the one it picked).
     */
    if (await ServerProducts.getOffReasonOfServerWork(ProductKey.Runbooks)) {
      return false;
    }

    const count: number = (
      await RunbookService.countBy({
        query: {
          projectId: data.projectId,
          isEnabled: true,
          ...(data.runbookIds.length > 0
            ? {
                _id: QueryHelper.any(
                  data.runbookIds.map((id: string): ObjectID => {
                    return new ObjectID(id);
                  }),
                ),
              }
            : {}),
        },
        props: { isRoot: true },
      })
    ).toNumber();

    return count > 0;
  }

  /*
   * AI command path (rules with aiComposesCommands): create a Planning
   * CommandPlan suggestion and enqueue a RemediationExecution run. The
   * execution runner decides Suggest vs FullAuto from the rule's execution
   * mode + allowlist + circuit breaker at run time; the suggestion's
   * executionMode snapshots the rule's intent for display.
   */
  // Whether the AI command run was queued.
  private async startAiCommandRun(data: {
    projectId: ObjectID;
    rule: AutoRemediationRule;
    linkage: SubjectLinkage;
  }): Promise<boolean> {
    const requestedExecutionMode: AutoRemediationExecutionMode =
      data.rule.executionMode === AutoRemediationExecutionMode.FullAuto
        ? AutoRemediationExecutionMode.FullAuto
        : AutoRemediationExecutionMode.Suggest;

    const commandPolicy: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: data.projectId.toString(),
        plane: PolicyExecutionPlane.AutoRemediation,
        action: "start_ai_command_remediation",
        riskTier: PolicyRiskTier.StandardWrite,
        category: PolicyActionCategory.ReliabilityFix,
        isReliabilityFix: true,
        isAutomated:
          requestedExecutionMode === AutoRemediationExecutionMode.FullAuto,
        target: {
          resourceType: "AutoRemediationRule",
          ...(data.rule.id ? { resourceId: data.rule.id.toString() } : {}),
          ...(data.rule.name ? { resourceName: data.rule.name } : {}),
        },
        ...(data.linkage.incidentId
          ? { correlationId: data.linkage.incidentId.toString() }
          : data.linkage.alertId
            ? { correlationId: data.linkage.alertId.toString() }
            : {}),
      });

    if (commandPolicy.decision.denied) {
      await this.postFeedItem({
        projectId: data.projectId,
        linkage: data.linkage,
        markdown:
          mdText`⚡ **AI rule "${data.rule.name}" matched, but policy gateway blocked starting remediation.** ${commandPolicy.decision.summary}`.toString(),
        pingWorkspace: false,
      });
      return false;
    }

    const suggestion: AutoRemediationSuggestion =
      new AutoRemediationSuggestion();
    suggestion.projectId = data.projectId;
    suggestion.autoRemediationRuleId = data.rule.id!;
    suggestion.ruleNameSnapshot = data.rule.name || "AI rule";
    suggestion.status = AutoRemediationSuggestionStatus.Planning;
    suggestion.suggestionType = AutoRemediationSuggestionType.CommandPlan;
    // The LLM provider the rule picks.
    const llmProviderId: string = getRuleLlmProviderId(data.rule);
    suggestion.executionMode =
      requestedExecutionMode === AutoRemediationExecutionMode.FullAuto &&
      !commandPolicy.decision.requiresApproval
        ? AutoRemediationExecutionMode.FullAuto
        : AutoRemediationExecutionMode.Suggest;
    suggestion.verificationWindowMinutes =
      data.rule.verificationWindowMinutes ||
      DEFAULT_VERIFICATION_WINDOW_MINUTES;
    suggestion.autoResolveOnRecovery =
      data.rule.autoResolveOnVerifiedRecovery === true;
    if (data.linkage.incidentId) {
      suggestion.incidentId = data.linkage.incidentId;
    }
    if (data.linkage.alertId) {
      suggestion.alertId = data.linkage.alertId;
    }

    const created: AutoRemediationSuggestion =
      await AutoRemediationSuggestionService.create({
        data: suggestion,
        props: { isRoot: true },
      });

    const aiRunId: ObjectID | null = await AIInvestigationQueue.enqueue({
      projectId: data.projectId,
      subjectIncidentId: data.linkage.incidentId,
      subjectAlertId: data.linkage.alertId,
      subjectAutoRemediationSuggestionId: created.id!,
      remediationRunType: AIRunType.RemediationExecution,
      ...this.getRunLlmProviderInput(llmProviderId),
    });

    if (!aiRunId) {
      await AutoRemediationSuggestionService.updateOneById({
        id: created.id!,
        data: {
          status: AutoRemediationSuggestionStatus.NoneApplicable,
          rationaleMarkdown:
            "The AI command run could not be started — the daily autonomous AI budget is exhausted or no run could be queued. Re-enable by raising the budget or waiting for the daily reset.",
        },
        props: { isRoot: true },
      });
      return false;
    }

    await AutoRemediationSuggestionService.updateOneById({
      id: created.id!,
      data: {
        aiRunId,
      },
      props: { isRoot: true },
    });

    await this.postFeedItem({
      projectId: data.projectId,
      linkage: data.linkage,
      markdown:
        mdText`⚡ **AI rule "${data.rule.name}" matched.** AI is diagnosing the signal and composing remediation commands — a suggestion will appear here shortly.`.toString(),
      pingWorkspace: false,
    });

    return true;
  }

  /*
   * What an enqueued run records of the LLM provider a rule picks for it
   * (AIRun.llmProviderId): nothing for none - the run then uses the
   * project's default, else the global provider.
   */
  private getRunLlmProviderInput(pickedProviderId: string | undefined): {
    llmProviderId?: ObjectID;
  } {
    return pickedProviderId && ObjectID.isValidUUID(pickedProviderId)
      ? { llmProviderId: new ObjectID(pickedProviderId) }
      : {};
  }

  /*
   * The LLM provider a follow-up round uses: the one the subject's latest
   * round on the same cluster or resource was started with
   * (AIRun.llmProviderId) - the same fix, tried again. "" when it had none,
   * or it cannot be read.
   */
  private async getLatestRoundLlmProviderId(data: {
    linkage: SubjectLinkage;
    kubernetesClusterId?: ObjectID | undefined;
    resourceType?: AiResourceType | undefined;
    resourceId?: ObjectID | undefined;
  }): Promise<string> {
    try {
      const round: AutoRemediationSuggestion | null =
        await AutoRemediationSuggestionService.findOneBy({
          query: {
            ...(data.linkage.incidentId
              ? { incidentId: data.linkage.incidentId }
              : { alertId: data.linkage.alertId! }),
            ...(data.kubernetesClusterId
              ? { kubernetesClusterId: data.kubernetesClusterId }
              : {
                  resourceType: data.resourceType!,
                  resourceId: data.resourceId!,
                }),
            aiRunId: QueryHelper.notNull(),
          },
          select: { _id: true, aiRunId: true },
          sort: { createdAt: SortOrder.Descending },
          props: { isRoot: true },
        });

      if (!round?.aiRunId) {
        return "";
      }

      const run: AIRun | null = await AIRunService.findOneById({
        id: round.aiRunId,
        select: { llmProviderId: true },
        props: { isRoot: true },
      });

      return run?.llmProviderId?.toString() || "";
    } catch (error) {
      logger.error(
        `AutoRemediationRuleEngine: could not read the LLM provider of the round before; the follow-up uses the project's provider: ${error}`,
      );
      return "";
    }
  }

  // Deterministic Suggest path: propose the runbook for one-click approval.
  private async suggestRunbook(data: {
    projectId: ObjectID;
    rule: AutoRemediationRule;
    runbook: Runbook;
    linkage: SubjectLinkage;
    downgradedByCircuitBreaker: boolean;
  }): Promise<void> {
    const suggestion: AutoRemediationSuggestion =
      new AutoRemediationSuggestion();
    suggestion.projectId = data.projectId;
    suggestion.autoRemediationRuleId = data.rule.id!;
    suggestion.ruleNameSnapshot = data.rule.name || "AI rule";
    suggestion.runbookId = data.runbook.id!;
    suggestion.runbookNameSnapshot = data.runbook.name || "Runbook";
    suggestion.status = AutoRemediationSuggestionStatus.Suggested;
    suggestion.executionMode = AutoRemediationExecutionMode.Suggest;
    suggestion.verificationWindowMinutes =
      data.rule.verificationWindowMinutes ||
      DEFAULT_VERIFICATION_WINDOW_MINUTES;
    suggestion.autoResolveOnRecovery =
      data.rule.autoResolveOnVerifiedRecovery === true;
    suggestion.rationaleMarkdown = data.downgradedByCircuitBreaker
      ? "Proposed by a FullAuto rule that was downgraded to suggest-only by the hourly circuit breaker (too many recent auto-executions). Approve to start the runbook."
      : "Proposed by a matching AI rule. Approve to start the runbook.";
    if (data.linkage.incidentId) {
      suggestion.incidentId = data.linkage.incidentId;
    }
    if (data.linkage.alertId) {
      suggestion.alertId = data.linkage.alertId;
    }

    await AutoRemediationSuggestionService.create({
      data: suggestion,
      props: { isRoot: true },
    });

    await this.postFeedItem({
      projectId: data.projectId,
      linkage: data.linkage,
      markdown:
        mdText`⚡ **AI rule "${data.rule.name}" proposed runbook "${data.runbook.name}".** Review and approve it with one click to start remediation.`.toString(),
      pingWorkspace: true,
    });
  }

  /*
   * FullAuto path: start the runbook immediately. startRunbookFor re-checks
   * project ownership, isEnabled and non-empty steps, so a stale or
   * cross-project runbook reference can never execute.
   */
  // Whether the runbook was started.
  private async autoExecuteRunbook(data: {
    projectId: ObjectID;
    rule: AutoRemediationRule;
    runbook: Runbook;
    linkage: SubjectLinkage;
  }): Promise<boolean> {
    const runbookLinkage: { incidentId?: ObjectID; alertId?: ObjectID } = {};
    if (data.linkage.incidentId) {
      runbookLinkage.incidentId = data.linkage.incidentId;
    }
    if (data.linkage.alertId) {
      runbookLinkage.alertId = data.linkage.alertId;
    }

    /*
     * Auto-remediation starts no runbook while the server has Runbooks
     * switched off (RunbookStarter, #9489): the record's feed says so, in
     * the words every refusal of a switched-off product has.
     */
    if (await ServerProducts.getOffReasonOfServerWork(ProductKey.Runbooks)) {
      await this.postFeedItem({
        projectId: data.projectId,
        linkage: data.linkage,
        markdown:
          mdText`⚡ **AI rule "${data.rule.name}" matched, but runbook "${data.runbook.name}" was not started.** ${getProductOffMessage(
            {
              product: ProductKey.Runbooks,
              reason: ServerProductOffReason.SwitchedOff,
            },
          )}`.toString(),
        pingWorkspace: false,
      });
      return false;
    }

    const runbookPolicy: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate({
        projectId: data.projectId.toString(),
        plane: PolicyExecutionPlane.Runbook,
        action: "auto_execute_runbook",
        riskTier: PolicyRiskTier.StandardWrite,
        category: PolicyActionCategory.ReliabilityFix,
        isReliabilityFix: true,
        isAutomated: true,
        target: {
          ...(data.runbook.id ? { runbookId: data.runbook.id.toString() } : {}),
          resourceType: "Runbook",
          ...(data.runbook.id
            ? { resourceId: data.runbook.id.toString() }
            : {}),
          ...(data.runbook.name ? { resourceName: data.runbook.name } : {}),
        },
        ...(data.linkage.incidentId
          ? { correlationId: data.linkage.incidentId.toString() }
          : data.linkage.alertId
            ? { correlationId: data.linkage.alertId.toString() }
            : {}),
      });

    if (runbookPolicy.decision.denied) {
      await this.postFeedItem({
        projectId: data.projectId,
        linkage: data.linkage,
        markdown:
          mdText`⚡ **AI rule "${data.rule.name}" matched, but policy gateway blocked runbook "${data.runbook.name}".** ${runbookPolicy.decision.summary}`.toString(),
        pingWorkspace: false,
      });
      return false;
    }

    if (runbookPolicy.decision.requiresApproval) {
      await this.suggestRunbook({
        projectId: data.projectId,
        rule: data.rule,
        runbook: data.runbook,
        linkage: data.linkage,
        downgradedByCircuitBreaker: false,
      });
      return false;
    }

    const execution: RunbookExecution | null =
      await RunbookRuleEngineService.startRunbookFor({
        projectId: data.projectId,
        runbookId: data.runbook.id!,
        linkage: runbookLinkage,
        trigger: RunbookTriggerType.AutoRemediation,
      });

    if (!execution) {
      logger.warn(
        `AutoRemediationRuleEngine: FullAuto rule ${data.rule.id?.toString()} could not start runbook ${data.runbook.id?.toString()} (missing, disabled, cross-project or empty).`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
      await this.postFeedItem({
        projectId: data.projectId,
        linkage: data.linkage,
        markdown:
          mdText`⚡ **AI rule "${data.rule.name}" matched, but runbook "${data.runbook.name}" could not be started** (it may be disabled or have no steps).`.toString(),
        pingWorkspace: false,
      });
      return false;
    }

    const suggestion: AutoRemediationSuggestion =
      new AutoRemediationSuggestion();
    suggestion.projectId = data.projectId;
    suggestion.autoRemediationRuleId = data.rule.id!;
    suggestion.ruleNameSnapshot = data.rule.name || "AI rule";
    suggestion.runbookId = data.runbook.id!;
    suggestion.runbookNameSnapshot = data.runbook.name || "Runbook";
    suggestion.status = AutoRemediationSuggestionStatus.AutoExecuted;
    suggestion.executionMode = AutoRemediationExecutionMode.FullAuto;
    suggestion.runbookExecutionId = execution.id!;
    suggestion.verificationWindowMinutes =
      data.rule.verificationWindowMinutes ||
      DEFAULT_VERIFICATION_WINDOW_MINUTES;
    suggestion.autoResolveOnRecovery =
      data.rule.autoResolveOnVerifiedRecovery === true;
    // The runbook is already running — verification starts now.
    suggestion.verificationStatus = AutoRemediationVerificationStatus.Pending;
    suggestion.verificationDeadlineAt = OneUptimeDate.addRemoveMinutes(
      OneUptimeDate.getCurrentDate(),
      data.rule.verificationWindowMinutes ||
        DEFAULT_VERIFICATION_WINDOW_MINUTES,
    );
    suggestion.rationaleMarkdown =
      "Automatically executed by an AI rule that fixes without asking.";
    if (data.linkage.incidentId) {
      suggestion.incidentId = data.linkage.incidentId;
    }
    if (data.linkage.alertId) {
      suggestion.alertId = data.linkage.alertId;
    }

    await AutoRemediationSuggestionService.create({
      data: suggestion,
      props: { isRoot: true },
    });

    await this.postFeedItem({
      projectId: data.projectId,
      linkage: data.linkage,
      markdown:
        mdText`⚡ **AI rule "${data.rule.name}" automatically started runbook "${data.runbook.name}".** Follow its progress on the runbook execution page.`.toString(),
      pingWorkspace: true,
    });

    return true;
  }

  // Feed posting is best-effort observability — the feed services never throw.
  private async postFeedItem(data: {
    projectId: ObjectID;
    linkage: SubjectLinkage;
    markdown: string;
    pingWorkspace: boolean;
  }): Promise<void> {
    try {
      if (data.linkage.incidentId) {
        await IncidentFeedService.createIncidentFeedItem({
          incidentId: data.linkage.incidentId,
          projectId: data.projectId,
          incidentFeedEventType: IncidentFeedEventType.AutoRemediation,
          displayColor: Indigo500,
          feedInfoInMarkdown: data.markdown,
          workspaceNotification: {
            sendWorkspaceNotification: data.pingWorkspace,
          },
        });
      } else if (data.linkage.alertId) {
        await AlertFeedService.createAlertFeedItem({
          alertId: data.linkage.alertId,
          projectId: data.projectId,
          alertFeedEventType: AlertFeedEventType.AutoRemediation,
          displayColor: Indigo500,
          feedInfoInMarkdown: data.markdown,
          workspaceNotification: {
            sendWorkspaceNotification: data.pingWorkspace,
          },
        });
      }
    } catch (error) {
      logger.error(
        `AutoRemediationRuleEngine: failed to create feed item: ${error}`,
        {
          projectId: data.projectId.toString(),
          incidentId: data.linkage.incidentId?.toString(),
          alertId: data.linkage.alertId?.toString(),
        } as LogAttributes,
      );
    }
  }

  /*
   * Matching: the shared incident and alert rule matcher, which investigation
   * rules read conditions with too (IncidentAlertRuleMatcher).
   */
  public async doesIncidentMatchRule(
    incident: Incident,
    rule: AutoRemediationRule,
  ): Promise<boolean> {
    return await IncidentAlertRuleMatcher.doesIncidentMatch(
      incident,
      rule,
      "AI rule",
    );
  }

  public async doesAlertMatchRule(
    alert: Alert,
    rule: AutoRemediationRule,
  ): Promise<boolean> {
    return await IncidentAlertRuleMatcher.doesAlertMatch(
      alert,
      rule,
      "AI rule",
    );
  }
}

const AutoRemediationRuleEngineService: AutoRemediationRuleEngineServiceClass =
  new AutoRemediationRuleEngineServiceClass();

export default AutoRemediationRuleEngineService;
