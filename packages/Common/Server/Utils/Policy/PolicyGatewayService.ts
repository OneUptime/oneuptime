import crypto from "crypto";
import Incident from "../../../Models/DatabaseModels/Incident";
import Project from "../../../Models/DatabaseModels/Project";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import Includes from "../../../Types/BaseDatabase/Includes";
import OneUptimeDate from "../../../Types/Date";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  GENESIS_POLICY_DIGEST,
  PolicyActiveIncident,
  PolicyAuditRecord,
  PolicyChangeFreezeWindow,
  PolicyDecisionEffect,
  PolicyDecisionReason,
  PolicyDecisionReasonCode,
  PolicyErrorBudgetFreezeStatus,
  PolicyEvaluationContext,
  PolicyEvaluationDecision,
  PolicyEvaluationRequest,
  PolicyGatewayEvaluationResult,
  PolicyRiskTier,
  PolicyRule,
  PolicyTarget,
} from "../../../Types/Policy/PolicyGateway";
import OldestKeyMap from "../../../Utils/OldestKeyMap";
import PolicyGatewayEvaluator from "../../../Utils/Policy/PolicyGatewayEvaluator";
import PostgresAppInstance from "../../Infrastructure/PostgresDatabase";
import IncidentService from "../../Services/IncidentService";
import IncidentStateService from "../../Services/IncidentStateService";
import ProjectService from "../../Services/ProjectService";
import ScheduledMaintenanceService from "../../Services/ScheduledMaintenanceService";
import ScheduledMaintenanceStateService from "../../Services/ScheduledMaintenanceStateService";
import QueryHelper from "../../Types/Database/QueryHelper";
import logger, { LogAttributes } from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import SloBudgetPolicyCheck from "./SloBudgetPolicyCheck";

const MAX_RETAINED_AUDIT_RECORDS_PER_PROJECT: number = 500;
const MAX_TRACKED_PROJECTS: number = 1000;
const MAX_LIVE_MAINTENANCE_WINDOWS: number = 50;
const MAX_LIVE_ACTIVE_INCIDENTS: number = 50;
const MAX_AUDIT_FILE_PATHS: number = 25;

export type PolicyContextLoader = (
  request: PolicyEvaluationRequest,
) => Promise<PolicyEvaluationContext>;

export type PolicyRulesProvider = (data: {
  projectId: string;
  request: PolicyEvaluationRequest;
}) => Promise<Array<PolicyRule>>;

/*
 * Extensible hook for SLO error-budget change/deployment freeze enforcement
 * (P4.6). Returning `{ isFrozen: true, ... }` blocks non-exempted changes
 * through the unified PolicyGateway without modifying gateway internals.
 */
export type PolicyErrorBudgetFreezeProvider = (data: {
  projectId: string;
  request: PolicyEvaluationRequest;
}) => Promise<PolicyErrorBudgetFreezeStatus | undefined>;

export type PolicyAuditSink = (
  record: PolicyAuditRecord,
) => Promise<void> | void;

export interface PolicyGatewayEvaluateOptions {
  context?: PolicyEvaluationContext | undefined;
  /*
   * When true, always reads live project context from Postgres even if
   * PostgresAppInstance.isConnected() is false (useful for testing fail-closed
   * database reads).
   */
  requireLiveContext?: boolean | undefined;
}

export interface PolicyAuditChainVerification {
  valid: boolean;
  verifiedCount: number;
  brokenAtIndex?: number | undefined;
  reason?: string | undefined;
}

interface ProjectAuditChainState {
  sequence: number;
  lastDigest: string;
  records: Array<PolicyAuditRecord>;
}

function canonicalizeForHash(value: unknown): unknown {
  if (value === null || value === undefined) {
    return null;
  }

  if (Array.isArray(value)) {
    return value.map((item: unknown): unknown => {
      return canonicalizeForHash(item);
    });
  }

  if (typeof value === "object") {
    const obj: Record<string, unknown> = value as Record<string, unknown>;
    const sortedKeys: Array<string> = Object.keys(obj).sort();
    const out: Record<string, unknown> = {};

    for (const key of sortedKeys) {
      if (obj[key] !== undefined) {
        out[key] = canonicalizeForHash(obj[key]);
      }
    }

    return out;
  }

  return value;
}

function summarizeTarget(
  target: PolicyTarget | undefined,
): JSONObject | undefined {
  if (!target) {
    return undefined;
  }

  const summary: JSONObject = {};

  if (target.repository) {
    summary["repository"] = target.repository;
  }
  if (target.repositoryId) {
    summary["repositoryId"] = target.repositoryId;
  }
  if (target.branchName) {
    summary["branchName"] = target.branchName;
  }
  if (target.defaultBranchName) {
    summary["defaultBranchName"] = target.defaultBranchName;
  }
  if (target.isBranchProtected !== undefined) {
    summary["isBranchProtected"] = target.isBranchProtected;
  }
  if (Array.isArray(target.filePaths) && target.filePaths.length > 0) {
    summary["filePaths"] = target.filePaths.slice(0, MAX_AUDIT_FILE_PATHS);
    summary["filePathCount"] = target.filePaths.length;
  }
  if (target.namespace) {
    summary["namespace"] = target.namespace;
  }
  if (target.environment) {
    summary["environment"] = target.environment;
  }
  if (target.resourceType) {
    summary["resourceType"] = target.resourceType;
  }
  if (target.resourceId) {
    summary["resourceId"] = target.resourceId;
  }
  if (target.resourceName) {
    summary["resourceName"] = target.resourceName;
  }
  if (target.mcpServerId) {
    summary["mcpServerId"] = target.mcpServerId;
  }
  if (target.mcpServerName) {
    summary["mcpServerName"] = target.mcpServerName;
  }
  if (target.mcpToolName) {
    summary["mcpToolName"] = target.mcpToolName;
  }
  if (target.runbookId) {
    summary["runbookId"] = target.runbookId;
  }
  if (target.workflowId) {
    summary["workflowId"] = target.workflowId;
  }
  if (target.serviceId) {
    summary["serviceId"] = target.serviceId;
  }
  if (Array.isArray(target.serviceIds) && target.serviceIds.length > 0) {
    summary["serviceIds"] = target.serviceIds.slice(0, MAX_AUDIT_FILE_PATHS);
  }
  if (target.codeRepositoryId) {
    summary["codeRepositoryId"] = target.codeRepositoryId;
  }

  return Object.keys(summary).length > 0 ? summary : undefined;
}

function isCriticalIncidentSeverity(severity: {
  name?: string | undefined;
  slug?: string | undefined;
  order?: number | undefined;
}): boolean {
  if (severity.order === 1) {
    return true;
  }

  const text: string = `${severity.name || ""} ${severity.slug || ""}`
    .trim()
    .toLowerCase();

  return (
    text.includes("critical") ||
    text.includes("sev0") ||
    text.includes("sev-0") ||
    text.includes("sev1") ||
    text.includes("sev-1") ||
    text.includes("p0") ||
    text.includes("p1")
  );
}

function buildServiceFailClosedDecision(data: {
  code: PolicyDecisionReasonCode;
  message: string;
  evaluatedAt: string;
  request: PolicyEvaluationRequest;
}): PolicyEvaluationDecision {
  const requesterUserId: string | undefined =
    typeof data.request?.actorUserId === "string" &&
    data.request.actorUserId.trim().length > 0
      ? data.request.actorUserId.trim().toLowerCase()
      : undefined;

  return {
    effect: PolicyDecisionEffect.Deny,
    allowed: false,
    denied: true,
    requiresApproval: false,
    requiredApprovals: 0,
    effectiveRiskTier: PolicyRiskTier.Denied,
    matchedRuleIds: [],
    reasons: [
      {
        code: data.code,
        effect: PolicyDecisionEffect.Deny,
        message: data.message,
      },
    ],
    summary: data.message,
    separationOfDuties: {
      requiredApprovals: 0,
      requireDistinctApprovers: false,
      disallowRequesterSelfApproval: false,
      ...(requesterUserId ? { requesterUserId } : {}),
      approvedByUserIds: [],
      eligibleApproverUserIds: [],
      satisfiedApprovals: 0,
      isSatisfied: false,
    },
    evaluatedAt: data.evaluatedAt,
    failClosed: true,
  };
}

export default class PolicyGatewayService {
  private static auditChains: OldestKeyMap<string, ProjectAuditChainState> =
    new OldestKeyMap<string, ProjectAuditChainState>();
  private static projectRules: Map<string, Array<PolicyRule>> = new Map();
  private static projectFreezeWindows: Map<
    string,
    Array<PolicyChangeFreezeWindow>
  > = new Map();
  private static contextLoader: PolicyContextLoader | null = null;
  private static rulesProvider: PolicyRulesProvider | null = null;
  private static errorBudgetFreezeProvider: PolicyErrorBudgetFreezeProvider | null =
    null;
  private static auditSinks: Array<PolicyAuditSink> = [];

  public static registerContextLoader(
    loader: PolicyContextLoader | null,
  ): void {
    this.contextLoader = loader;
  }

  public static registerRulesProvider(
    provider: PolicyRulesProvider | null,
  ): void {
    this.rulesProvider = provider;
  }

  public static registerErrorBudgetFreezeProvider(
    provider: PolicyErrorBudgetFreezeProvider | null,
  ): void {
    this.errorBudgetFreezeProvider = provider;
  }

  public static registerAuditSink(sink: PolicyAuditSink): void {
    this.auditSinks.push(sink);
  }

  public static clearAuditSinks(): void {
    this.auditSinks = [];
  }

  public static setProjectRules(
    projectId: ObjectID | string,
    rules: Array<PolicyRule>,
  ): void {
    this.projectRules.set(projectId.toString().toLowerCase(), rules.slice());
  }

  public static getProjectRules(
    projectId: ObjectID | string,
  ): Array<PolicyRule> {
    const rules: Array<PolicyRule> | undefined = this.projectRules.get(
      projectId.toString().toLowerCase(),
    );

    return rules ? rules.slice() : [];
  }

  public static clearProjectRules(projectId: ObjectID | string): void {
    this.projectRules.delete(projectId.toString().toLowerCase());
  }

  public static setProjectFreezeWindows(
    projectId: ObjectID | string,
    windows: Array<PolicyChangeFreezeWindow>,
  ): void {
    this.projectFreezeWindows.set(
      projectId.toString().toLowerCase(),
      windows.slice(),
    );
  }

  public static clearProjectFreezeWindows(projectId: ObjectID | string): void {
    this.projectFreezeWindows.delete(projectId.toString().toLowerCase());
  }

  public static getRecentAuditRecords(
    projectId: ObjectID | string,
  ): Array<PolicyAuditRecord> {
    const chain: ProjectAuditChainState | undefined = this.auditChains.get(
      projectId.toString().toLowerCase(),
    );
    return chain ? chain.records.slice() : [];
  }

  public static resetForTests(): void {
    this.auditChains.clear();
    this.projectRules.clear();
    this.projectFreezeWindows.clear();
    this.contextLoader = null;
    this.rulesProvider = null;
    this.errorBudgetFreezeProvider = null;
    this.auditSinks = [];
  }

  /*
   * Deterministic SHA-256 digest of a policy audit record payload (excluding
   * `digest`). Canonicalizes object keys recursively so identical decisions
   * always produce the exact same 64-character hex digest.
   */
  public static computeDecisionDigest(
    payload: Omit<PolicyAuditRecord, "digest">,
  ): string {
    const canonicalJson: string = JSON.stringify(canonicalizeForHash(payload));
    return crypto
      .createHash("sha256")
      .update(canonicalJson, "utf8")
      .digest("hex");
  }

  /*
   * Verify integrity and continuity of a sequence of PolicyAuditRecords.
   * Detects any post-hoc modification to decision effect, rules, target,
   * approvers, timestamps, sequence numbers, or chain links.
   */
  public static verifyAuditChain(
    records: ReadonlyArray<PolicyAuditRecord>,
  ): PolicyAuditChainVerification {
    let expectedPreviousDigest: string | null = null;
    let expectedSequence: number | null = null;

    for (let i: number = 0; i < records.length; i++) {
      const record: PolicyAuditRecord = records[i]!;
      const { digest, ...payload } = record;
      const recomputed: string = this.computeDecisionDigest(payload);

      if (digest !== recomputed) {
        return {
          valid: false,
          verifiedCount: i,
          brokenAtIndex: i,
          reason: `Digest mismatch at record index ${i} (${record.recordId}).`,
        };
      }

      if (i === 0 && record.sequence === 1) {
        if (record.previousDigest !== GENESIS_POLICY_DIGEST) {
          return {
            valid: false,
            verifiedCount: i,
            brokenAtIndex: i,
            reason: `Genesis record at index 0 must reference genesis digest.`,
          };
        }
      } else if (expectedPreviousDigest !== null) {
        if (record.previousDigest !== expectedPreviousDigest) {
          return {
            valid: false,
            verifiedCount: i,
            brokenAtIndex: i,
            reason: `Previous digest link broken at record index ${i} (${record.recordId}).`,
          };
        }
      }

      if (expectedSequence !== null && record.sequence !== expectedSequence) {
        return {
          valid: false,
          verifiedCount: i,
          brokenAtIndex: i,
          reason: `Sequence gap at record index ${i}: expected ${expectedSequence}, got ${record.sequence}.`,
        };
      }

      expectedPreviousDigest = record.digest;
      expectedSequence = record.sequence + 1;
    }

    return {
      valid: true,
      verifiedCount: records.length,
    };
  }

  /*
   * Central evaluation entry point invoked before any mutating AI, code,
   * infra, runbook, workflow, progressive delivery, or external MCP action.
   * Always fails closed on errors and always records a tamper-evident audit
   * entry.
   */
  @CaptureSpan()
  public static async evaluate(
    request: PolicyEvaluationRequest,
    options: PolicyGatewayEvaluateOptions = {},
  ): Promise<PolicyGatewayEvaluationResult> {
    const evaluatedAt: string =
      request?.evaluatedAt && Number.isFinite(Date.parse(request.evaluatedAt))
        ? new Date(Date.parse(request.evaluatedAt)).toISOString()
        : OneUptimeDate.getCurrentDate().toISOString();

    const normalizedRequest: PolicyEvaluationRequest =
      request && typeof request === "object"
        ? { ...request, evaluatedAt }
        : request;

    let decision: PolicyEvaluationDecision;

    try {
      const mergedContext: PolicyEvaluationContext = await this.assembleContext(
        normalizedRequest,
        options,
      );

      decision = PolicyGatewayEvaluator.evaluate(
        normalizedRequest,
        mergedContext,
      );
    } catch (error) {
      const errorText: string =
        error instanceof Error ? error.message : String(error);

      logger.error(
        `PolicyGatewayService: policy context or evaluation failed; failing closed: ${errorText}`,
        {
          projectId: normalizedRequest?.projectId,
          plane: normalizedRequest?.plane,
          action: normalizedRequest?.action,
        } as LogAttributes,
      );

      decision = buildServiceFailClosedDecision({
        code: PolicyDecisionReasonCode.PolicyContextUnavailable,
        message: `Policy gateway could not verify project policy state and failed closed: ${errorText}.`,
        evaluatedAt,
        request: normalizedRequest,
      });
    }

    const auditRecord: PolicyAuditRecord = await this.recordAudit(
      normalizedRequest,
      decision,
    );

    return { decision, auditRecord };
  }

  /*
   * Evaluate and throw NotAuthorizedException when execution is not permitted.
   */
  @CaptureSpan()
  public static async assertAllowed(
    request: PolicyEvaluationRequest,
    options: PolicyGatewayEvaluateOptions = {},
  ): Promise<PolicyGatewayEvaluationResult> {
    const result: PolicyGatewayEvaluationResult = await this.evaluate(
      request,
      options,
    );

    if (!result.decision.allowed) {
      throw new NotAuthorizedException(result.decision.summary);
    }

    return result;
  }

  private static async assembleContext(
    request: PolicyEvaluationRequest,
    options: PolicyGatewayEvaluateOptions,
  ): Promise<PolicyEvaluationContext> {
    if (!request || typeof request !== "object" || !request.projectId) {
      return options.context || {};
    }

    const projectKey: string = request.projectId.trim().toLowerCase();
    const callerContext: PolicyEvaluationContext = options.context || {};
    let loadedContext: PolicyEvaluationContext = {};

    if (this.contextLoader) {
      loadedContext = await this.contextLoader(request);
    } else if (
      options.requireLiveContext === true ||
      PostgresAppInstance.isConnected()
    ) {
      loadedContext = await this.loadLiveDatabaseContext({
        projectId: request.projectId,
        evaluatedAt:
          request.evaluatedAt || OneUptimeDate.getCurrentDate().toISOString(),
        skipTwoApprovalsLookup:
          callerContext.requireTwoApprovalsForRiskierFixes !== undefined,
      });
    }

    const providerRules: Array<PolicyRule> = this.rulesProvider
      ? await this.rulesProvider({
          projectId: request.projectId,
          request,
        })
      : [];

    const registeredProjectRules: Array<PolicyRule> =
      this.projectRules.get(projectKey) || [];

    const registeredFreezeWindows: Array<PolicyChangeFreezeWindow> =
      this.projectFreezeWindows.get(projectKey) || [];

    const shouldUseDefaultSloProvider: boolean =
      !this.errorBudgetFreezeProvider &&
      !this.contextLoader &&
      callerContext.errorBudgetFreeze === undefined &&
      (options.requireLiveContext === true ||
        PostgresAppInstance.isConnected()) &&
      SloBudgetPolicyCheck.hasPolicyRequestTarget(request);

    const providerErrorBudgetFreeze: PolicyErrorBudgetFreezeStatus | undefined =
      this.errorBudgetFreezeProvider
        ? await this.errorBudgetFreezeProvider({
            projectId: request.projectId,
            request,
          })
        : shouldUseDefaultSloProvider
          ? await SloBudgetPolicyCheck.checkForPolicyRequest({
              projectId: request.projectId,
              request,
              options: {
                skipConnectionCheck: options.requireLiveContext === true,
              },
            })
          : undefined;

    const mergedRules: Array<PolicyRule> = [
      ...(loadedContext.rules || []),
      ...providerRules,
      ...registeredProjectRules,
      ...(callerContext.rules || []),
    ];

    const mergedFreezeWindows: Array<PolicyChangeFreezeWindow> = [
      ...(loadedContext.changeFreezeWindows || []),
      ...registeredFreezeWindows,
      ...(callerContext.changeFreezeWindows || []),
    ];

    const mergedActiveIncidents: Array<PolicyActiveIncident> = [
      ...(loadedContext.activeIncidents || []),
      ...(callerContext.activeIncidents || []),
    ];

    const requireTwoApprovalsForRiskierFixes: boolean | undefined =
      callerContext.requireTwoApprovalsForRiskierFixes ??
      loadedContext.requireTwoApprovalsForRiskierFixes;

    const errorBudgetFreeze: PolicyErrorBudgetFreezeStatus | undefined =
      callerContext.errorBudgetFreeze ??
      providerErrorBudgetFreeze ??
      loadedContext.errorBudgetFreeze;

    return {
      rules: mergedRules,
      changeFreezeWindows: mergedFreezeWindows,
      activeIncidents: mergedActiveIncidents,
      ...(requireTwoApprovalsForRiskierFixes !== undefined
        ? { requireTwoApprovalsForRiskierFixes }
        : {}),
      ...(errorBudgetFreeze ? { errorBudgetFreeze } : {}),
      safety: {
        ...(loadedContext.safety || {}),
        ...(callerContext.safety || {}),
      },
    };
  }

  private static async loadLiveDatabaseContext(data: {
    projectId: string;
    evaluatedAt: string;
    skipTwoApprovalsLookup: boolean;
  }): Promise<PolicyEvaluationContext> {
    if (!ObjectID.isValidUUID(data.projectId)) {
      return {};
    }

    const projectId: ObjectID = new ObjectID(data.projectId);
    const now: Date = new Date(Date.parse(data.evaluatedAt));

    const [project, maintenanceEvents, unresolvedStateIds, overStateIds]: [
      Project | null,
      Array<ScheduledMaintenance>,
      Array<ObjectID>,
      Array<ObjectID>,
    ] = await Promise.all([
      data.skipTwoApprovalsLookup
        ? Promise.resolve(null)
        : ProjectService.findOneById({
            id: projectId,
            select: {
              _id: true,
              requireTwoApprovalsForRiskierFixes: true,
            },
            props: { isRoot: true },
          }),
      ScheduledMaintenanceService.findBy({
        query: {
          projectId,
          startsAt: QueryHelper.lessThanEqualTo(now),
          endsAt: QueryHelper.greaterThanOrNull(now),
        },
        select: {
          _id: true,
          title: true,
          startsAt: true,
          endsAt: true,
          currentScheduledMaintenanceStateId: true,
        },
        limit: MAX_LIVE_MAINTENANCE_WINDOWS,
        skip: 0,
        props: { isRoot: true },
      }),
      IncidentStateService.getUnresolvedIncidentStateIds(projectId),
      ScheduledMaintenanceStateService.getOverScheduledMaintenanceStateIds(
        projectId,
      ),
    ]);

    /*
     * An event that is over - ended, completed, or in a state of the
     * project's own after Ended, such as "Reviewing" - freezes nothing, even
     * before its window closes. The project's states say which those are
     * (ScheduledMaintenanceStartUtil.hasEnded), never the ended or the
     * completed flag read on its own.
     */
    const overStateIdSet: Set<string> = new Set<string>(
      overStateIds.map((stateId: ObjectID): string => {
        return stateId.toString();
      }),
    );

    const changeFreezeWindows: Array<PolicyChangeFreezeWindow> = [];
    for (const event of maintenanceEvents) {
      if (
        event.currentScheduledMaintenanceStateId &&
        overStateIdSet.has(event.currentScheduledMaintenanceStateId.toString())
      ) {
        continue;
      }

      if (!event.id || !event.startsAt) {
        continue;
      }

      const endsAt: Date =
        event.endsAt || OneUptimeDate.addRemoveHours(event.startsAt, 24);

      changeFreezeWindows.push({
        id: event.id.toString(),
        name: event.title || "Scheduled Maintenance",
        startsAt: event.startsAt.toISOString(),
        endsAt: endsAt.toISOString(),
        source: "ScheduledMaintenance",
        exemptReliabilityFixes: true,
        effect: PolicyDecisionEffect.Deny,
      });
    }

    const activeIncidents: Array<PolicyActiveIncident> = [];
    if (unresolvedStateIds.length > 0) {
      const openIncidents: Array<Incident> = await IncidentService.findBy({
        query: {
          projectId,
          currentIncidentStateId: new Includes(unresolvedStateIds),
        },
        select: {
          _id: true,
          title: true,
          incidentSeverity: {
            name: true,
            slug: true,
            order: true,
          },
          services: {
            _id: true,
          },
          monitors: {
            _id: true,
          },
        },
        limit: MAX_LIVE_ACTIVE_INCIDENTS,
        skip: 0,
        props: { isRoot: true },
      });

      for (const incident of openIncidents) {
        if (!incident.id || !incident.incidentSeverity) {
          continue;
        }

        if (!isCriticalIncidentSeverity(incident.incidentSeverity)) {
          continue;
        }

        const serviceIds: Array<string> = (incident.services || [])
          .map((s: { id?: ObjectID | null | undefined }): string => {
            return s.id?.toString() || "";
          })
          .filter(Boolean);

        const monitorIds: Array<string> = (incident.monitors || [])
          .map((m: { id?: ObjectID | null | undefined }): string => {
            return m.id?.toString() || "";
          })
          .filter(Boolean);

        activeIncidents.push({
          id: incident.id.toString(),
          title: incident.title,
          severityName: incident.incidentSeverity.name,
          isCritical: true,
          ...(serviceIds.length > 0 ? { serviceIds } : {}),
          ...(monitorIds.length > 0 ? { monitorIds } : {}),
        });
      }
    }

    return {
      changeFreezeWindows,
      activeIncidents,
      ...(project
        ? {
            requireTwoApprovalsForRiskierFixes:
              project.requireTwoApprovalsForRiskierFixes === true,
          }
        : {}),
    };
  }

  private static async recordAudit(
    request: PolicyEvaluationRequest,
    decision: PolicyEvaluationDecision,
  ): Promise<PolicyAuditRecord> {
    const projectIdStr: string =
      typeof request?.projectId === "string" && request.projectId.trim()
        ? request.projectId.trim()
        : "unknown";
    const projectKey: string = projectIdStr.toLowerCase();

    let chain: ProjectAuditChainState | undefined =
      this.auditChains.get(projectKey);

    if (!chain) {
      if (this.auditChains.size >= MAX_TRACKED_PROJECTS) {
        const oldestKey: string | undefined = this.auditChains.oldestKey();
        if (oldestKey !== undefined) {
          this.auditChains.delete(oldestKey);
        }
      }
      chain = {
        sequence: 0,
        lastDigest: GENESIS_POLICY_DIGEST,
        records: [],
      };
      this.auditChains.set(projectKey, chain);
    }

    const sequence: number = chain.sequence + 1;
    const previousDigest: string = chain.lastDigest;
    const recordId: string = ObjectID.generate().toString();
    const targetSummary: JSONObject | undefined = summarizeTarget(
      request?.target,
    );
    const reasonCodes: Array<PolicyDecisionReasonCode> = decision.reasons.map(
      (r: PolicyDecisionReason): PolicyDecisionReasonCode => {
        return r.code;
      },
    );

    const payloadWithoutDigest: Omit<PolicyAuditRecord, "digest"> = {
      recordId,
      sequence,
      projectId: projectIdStr,
      evaluatedAt: decision.evaluatedAt,
      plane: request?.plane,
      action: request?.action || "unknown",
      riskTier: request?.riskTier || PolicyRiskTier.Denied,
      effectiveRiskTier: decision.effectiveRiskTier,
      effect: decision.effect,
      allowed: decision.allowed,
      requiredApprovals: decision.requiredApprovals,
      matchedRuleIds: decision.matchedRuleIds.slice(),
      reasonCodes,
      summary: decision.summary,
      failClosed: decision.failClosed,
      ...(request?.actorUserId ? { actorUserId: request.actorUserId } : {}),
      ...(decision.separationOfDuties.approvedByUserIds.length > 0
        ? {
            approvedByUserIds:
              decision.separationOfDuties.approvedByUserIds.slice(),
          }
        : {}),
      ...(targetSummary ? { targetSummary } : {}),
      ...(request?.correlationId
        ? { correlationId: request.correlationId }
        : {}),
      previousDigest,
    };

    const digest: string = this.computeDecisionDigest(payloadWithoutDigest);
    const record: PolicyAuditRecord = {
      ...payloadWithoutDigest,
      digest,
    };

    chain.sequence = sequence;
    chain.lastDigest = digest;
    chain.records.push(record);
    if (chain.records.length > MAX_RETAINED_AUDIT_RECORDS_PER_PROJECT) {
      chain.records.shift();
    }

    const logAttributes: LogAttributes = {
      policyGatewayAudit: true,
      recordId: record.recordId,
      sequence: record.sequence,
      projectId: record.projectId,
      plane: record.plane,
      action: record.action,
      riskTier: record.riskTier,
      effectiveRiskTier: record.effectiveRiskTier,
      effect: record.effect,
      allowed: record.allowed,
      requiredApprovals: record.requiredApprovals,
      matchedRuleIds: record.matchedRuleIds.join(","),
      reasonCodes: record.reasonCodes.join(","),
      failClosed: record.failClosed,
      previousDigest: record.previousDigest,
      digest: record.digest,
    };

    const logMessage: string = `PolicyGateway [${record.plane}/${record.action}] => ${record.effect} (allowed=${record.allowed}, seq=${record.sequence}, digest=${record.digest.slice(0, 12)}): ${record.summary}`;

    if (record.allowed) {
      logger.info(logMessage, logAttributes);
    } else {
      logger.warn(logMessage, logAttributes);
    }

    for (const sink of this.auditSinks) {
      try {
        await sink(record);
      } catch (error) {
        logger.warn(
          `PolicyGatewayService: audit sink failed for record ${record.recordId}: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
      }
    }

    return record;
  }
}
