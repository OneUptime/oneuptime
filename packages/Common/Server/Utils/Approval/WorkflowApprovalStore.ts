import {
  UnifiedApprovalDecisionAction,
  UnifiedApprovalEligibilityResult,
  UnifiedApprovalRiskLevel,
  UnifiedApprovalStatus,
  UNIFIED_APPROVAL_MAX_REASON_LENGTH,
  computeApprovalFingerprint,
  evaluateApprovalEligibility,
  isSameApprovalUser,
  isUnifiedApprovalActionableStatus,
  isUnifiedApprovalExpired,
} from "../../../Types/Approval/UnifiedApproval";
import OneUptimeDate from "../../../Types/Date";
import BadDataException from "../../../Types/Exception/BadDataException";
import DatabaseNotConnectedException from "../../../Types/Exception/DatabaseNotConnectedException";
import NotFoundException from "../../../Types/Exception/NotFoundException";
import ObjectID from "../../../Types/ObjectID";
import {
  DEFAULT_WORKFLOW_APPROVAL_REQUIRED_APPROVALS,
  DEFAULT_WORKFLOW_APPROVAL_TIMEOUT_MINUTES,
  MAX_WORKFLOW_APPROVAL_REQUIRED_APPROVALS,
  MAX_WORKFLOW_APPROVAL_TIMEOUT_MINUTES,
  MIN_WORKFLOW_APPROVAL_REQUIRED_APPROVALS,
  MIN_WORKFLOW_APPROVAL_TIMEOUT_MINUTES,
} from "../../../Types/Workflow/Components/Approval";
import GlobalCache from "../../Infrastructure/GlobalCache";
import Redis, { ClientType } from "../../Infrastructure/Redis";
import logger from "../Logger";

/*
 * PERSISTENT STORE FOR WORKFLOW HUMAN-IN-THE-LOOP APPROVALS (Issue #13220).
 *
 * Persists pending and decided workflow approvals in Redis / GlobalCache with
 * strict single-project key scoping, bounded retention TTL, and atomic
 * compare-and-swap (CAS) decision transitions so concurrent approvers can
 * never double-count or race across Approve, Dismiss, and Timeout.
 *
 * Zero Postgres schema changes: WorkflowLog.resumeData parks the workflow
 * execution state while this store tracks the approval lifecycle and feeds
 * the Unified Approval Inbox (UnifiedApprovalEngine.Workflow).
 */

export const WORKFLOW_APPROVAL_CACHE_NAMESPACE: string = "workflow-approval";
export const WORKFLOW_APPROVAL_INDEX_NAMESPACE: string =
  "workflow-approval-index";
// Keep terminal approval records readable for 24h after timeout so late resume jobs see the final verdict.
export const WORKFLOW_APPROVAL_RETENTION_GRACE_SECONDS: number = 24 * 60 * 60;
export const WORKFLOW_APPROVAL_INDEX_TTL_SECONDS: number = 31 * 24 * 60 * 60;
export const MAX_PENDING_WORKFLOW_APPROVALS_PER_PROJECT: number = 500;
const MAX_CAS_ATTEMPTS: number = 5;

const CAS_SET_IF_EQUAL_LUA: string =
  "if redis.call('GET', KEYS[1]) == ARGV[1] then " +
  "redis.call('SET', KEYS[1], ARGV[2], 'EX', ARGV[3]) return 1 " +
  "else return 0 end";

export interface WorkflowApprovalRecord {
  approvalId: string;
  projectId: string;
  workflowId: string;
  workflowName?: string | undefined;
  workflowLogId: string;
  nodeId: string;
  title: string;
  summary: string;
  riskLevel: UnifiedApprovalRiskLevel;
  status: UnifiedApprovalStatus;
  requiredApprovals: number;
  receivedApprovals: number;
  approverUserIds: Array<string>;
  requestedByUserId?: string | undefined;
  enforceSeparationOfDuties: boolean;
  planFingerprint: string;
  actionPreview?: string | undefined;
  deepLinkPath?: string | undefined;
  createdAt: string;
  expiresAt: string;
  decidedAt?: string | undefined;
  decidedByUserId?: string | undefined;
  decisionReason?: string | undefined;
  notifiedChannels?: Array<string> | undefined;
  revision: number;
}

export interface StoredWorkflowApprovalEntry {
  record: WorkflowApprovalRecord;
  rawJson: string;
}

export interface WorkflowApprovalStorageBackend {
  getEntry(
    projectId: string,
    approvalId: string,
  ): Promise<StoredWorkflowApprovalEntry | null>;
  getEntriesBatch(
    projectId: string,
    approvalIds: Array<string>,
  ): Promise<Array<StoredWorkflowApprovalEntry | null>>;
  putRecord(record: WorkflowApprovalRecord, ttlSeconds: number): Promise<void>;
  compareAndSwap(data: {
    projectId: string;
    approvalId: string;
    expectedRawJson: string;
    nextRecord: WorkflowApprovalRecord;
    ttlSeconds: number;
  }): Promise<boolean>;
  getPendingIds(projectId: string): Promise<Array<string>>;
  setPendingIds(
    projectId: string,
    approvalIds: Array<string>,
    ttlSeconds: number,
  ): Promise<void>;
}

export type WorkflowApprovalResumer = (data: {
  projectId: ObjectID;
  workflowId: ObjectID;
  workflowLogId: ObjectID;
  approvalId: string;
  status: UnifiedApprovalStatus;
}) => Promise<void>;

export interface CreateWorkflowApprovalInput {
  approvalId?: string | undefined;
  projectId: ObjectID;
  workflowId: ObjectID;
  workflowName?: string | undefined;
  workflowLogId: ObjectID;
  nodeId: string;
  title: string;
  summary: string;
  riskLevel: UnifiedApprovalRiskLevel;
  timeoutMinutes?: number | undefined;
  requiredApprovals?: number | undefined;
  requestedByUserId?: string | undefined;
  enforceSeparationOfDuties?: boolean | undefined;
  actionPreview?: string | undefined;
  notifiedChannels?: Array<string> | undefined;
  now?: Date | undefined;
}

export interface RecordWorkflowApprovalDecisionInput {
  projectId: ObjectID;
  approvalId: string;
  actorUserId: ObjectID;
  action: UnifiedApprovalDecisionAction;
  reason?: string | undefined;
  planFingerprint?: string | undefined;
  now?: Date | undefined;
}

export interface RecordWorkflowApprovalDecisionResult {
  record: WorkflowApprovalRecord;
  isTerminal: boolean;
}

function normalizeProjectKey(projectId: string): string {
  return projectId.trim().toLowerCase();
}

function buildScopedRecordKey(projectId: string, approvalId: string): string {
  return `${normalizeProjectKey(projectId)}:${approvalId.trim()}`;
}

function parseApprovalRecord(
  rawJson: string | null,
): StoredWorkflowApprovalEntry | null {
  if (!rawJson) {
    return null;
  }

  try {
    const parsed: unknown = JSON.parse(rawJson);

    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return null;
    }

    const record: WorkflowApprovalRecord = parsed as WorkflowApprovalRecord;

    if (
      typeof record.approvalId !== "string" ||
      typeof record.projectId !== "string" ||
      typeof record.workflowId !== "string" ||
      typeof record.workflowLogId !== "string" ||
      typeof record.status !== "string"
    ) {
      return null;
    }

    return { record, rawJson };
  } catch {
    return null;
  }
}

function computeRemainingTtlSeconds(expiresAtIso: string, now: Date): number {
  const expiresMs: number = Date.parse(expiresAtIso);
  const remainingSeconds: number = Number.isFinite(expiresMs)
    ? Math.max(0, Math.ceil((expiresMs - now.getTime()) / 1000))
    : 0;

  return Math.max(
    60,
    remainingSeconds + WORKFLOW_APPROVAL_RETENTION_GRACE_SECONDS,
  );
}

export class RedisWorkflowApprovalStorageBackend
  implements WorkflowApprovalStorageBackend
{
  public async getEntry(
    projectId: string,
    approvalId: string,
  ): Promise<StoredWorkflowApprovalEntry | null> {
    const raw: string | null = await GlobalCache.getString(
      WORKFLOW_APPROVAL_CACHE_NAMESPACE,
      buildScopedRecordKey(projectId, approvalId),
    );

    return parseApprovalRecord(raw);
  }

  public async getEntriesBatch(
    projectId: string,
    approvalIds: Array<string>,
  ): Promise<Array<StoredWorkflowApprovalEntry | null>> {
    if (approvalIds.length === 0) {
      return [];
    }

    const keys: Array<string> = approvalIds.map((id: string): string => {
      return buildScopedRecordKey(projectId, id);
    });
    const values: Array<string | null> = await GlobalCache.getStrings(
      WORKFLOW_APPROVAL_CACHE_NAMESPACE,
      keys,
    );

    return values.map(parseApprovalRecord);
  }

  public async putRecord(
    record: WorkflowApprovalRecord,
    ttlSeconds: number,
  ): Promise<void> {
    await GlobalCache.setString(
      WORKFLOW_APPROVAL_CACHE_NAMESPACE,
      buildScopedRecordKey(record.projectId, record.approvalId),
      JSON.stringify(record),
      { expiresInSeconds: Math.max(1, Math.ceil(ttlSeconds)) },
    );
  }

  public async compareAndSwap(data: {
    projectId: string;
    approvalId: string;
    expectedRawJson: string;
    nextRecord: WorkflowApprovalRecord;
    ttlSeconds: number;
  }): Promise<boolean> {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      throw new DatabaseNotConnectedException(
        "Workflow approvals cannot be saved right now: OneUptime's cache is not connected. Try again in a minute.",
      );
    }

    const fullKey: string = `${WORKFLOW_APPROVAL_CACHE_NAMESPACE}-${buildScopedRecordKey(
      data.projectId,
      data.approvalId,
    )}`;
    const nextRawJson: string = JSON.stringify(data.nextRecord);
    const result: unknown = await client.eval(
      CAS_SET_IF_EQUAL_LUA,
      1,
      fullKey,
      data.expectedRawJson,
      nextRawJson,
      String(Math.max(1, Math.ceil(data.ttlSeconds))),
    );

    return result === 1;
  }

  public async getPendingIds(projectId: string): Promise<Array<string>> {
    const ids: Array<string> | null = await GlobalCache.getStringArray(
      WORKFLOW_APPROVAL_INDEX_NAMESPACE,
      normalizeProjectKey(projectId),
    );

    return ids || [];
  }

  public async setPendingIds(
    projectId: string,
    approvalIds: Array<string>,
    ttlSeconds: number,
  ): Promise<void> {
    await GlobalCache.setStringArray(
      WORKFLOW_APPROVAL_INDEX_NAMESPACE,
      normalizeProjectKey(projectId),
      approvalIds,
      { expiresInSeconds: Math.max(1, Math.ceil(ttlSeconds)) },
    );
  }
}

/*
 * Deterministic in-memory storage backend with real TTL expiry and atomic
 * compare-and-swap semantics for unit tests and local testing without Redis.
 */
export class InMemoryWorkflowApprovalStorageBackend
  implements WorkflowApprovalStorageBackend
{
  private readonly records: Map<
    string,
    { rawJson: string; expiresAtMs: number }
  > = new Map();
  private readonly indexes: Map<
    string,
    { ids: Array<string>; expiresAtMs: number }
  > = new Map();
  private readonly nowProvider: () => Date;

  public constructor(
    nowProvider: () => Date = () => {
      return new Date();
    },
  ) {
    this.nowProvider = nowProvider;
  }

  private isExpired(expiresAtMs: number): boolean {
    return this.nowProvider().getTime() >= expiresAtMs;
  }

  public async getEntry(
    projectId: string,
    approvalId: string,
  ): Promise<StoredWorkflowApprovalEntry | null> {
    const key: string = buildScopedRecordKey(projectId, approvalId);
    const item: { rawJson: string; expiresAtMs: number } | undefined =
      this.records.get(key);

    if (!item || this.isExpired(item.expiresAtMs)) {
      if (item) {
        this.records.delete(key);
      }

      return null;
    }

    return parseApprovalRecord(item.rawJson);
  }

  public async getEntriesBatch(
    projectId: string,
    approvalIds: Array<string>,
  ): Promise<Array<StoredWorkflowApprovalEntry | null>> {
    const results: Array<StoredWorkflowApprovalEntry | null> = [];

    for (const approvalId of approvalIds) {
      results.push(await this.getEntry(projectId, approvalId));
    }

    return results;
  }

  public async putRecord(
    record: WorkflowApprovalRecord,
    ttlSeconds: number,
  ): Promise<void> {
    const key: string = buildScopedRecordKey(
      record.projectId,
      record.approvalId,
    );
    const expiresAtMs: number =
      this.nowProvider().getTime() + Math.max(1, Math.ceil(ttlSeconds)) * 1000;

    this.records.set(key, {
      rawJson: JSON.stringify(record),
      expiresAtMs,
    });
  }

  public async compareAndSwap(data: {
    projectId: string;
    approvalId: string;
    expectedRawJson: string;
    nextRecord: WorkflowApprovalRecord;
    ttlSeconds: number;
  }): Promise<boolean> {
    const key: string = buildScopedRecordKey(data.projectId, data.approvalId);
    const current: { rawJson: string; expiresAtMs: number } | undefined =
      this.records.get(key);

    if (!current || this.isExpired(current.expiresAtMs)) {
      return false;
    }

    if (current.rawJson !== data.expectedRawJson) {
      return false;
    }

    const expiresAtMs: number =
      this.nowProvider().getTime() +
      Math.max(1, Math.ceil(data.ttlSeconds)) * 1000;

    this.records.set(key, {
      rawJson: JSON.stringify(data.nextRecord),
      expiresAtMs,
    });

    return true;
  }

  public async getPendingIds(projectId: string): Promise<Array<string>> {
    const key: string = normalizeProjectKey(projectId);
    const entry: { ids: Array<string>; expiresAtMs: number } | undefined =
      this.indexes.get(key);

    if (!entry || this.isExpired(entry.expiresAtMs)) {
      if (entry) {
        this.indexes.delete(key);
      }

      return [];
    }

    return [...entry.ids];
  }

  public async setPendingIds(
    projectId: string,
    approvalIds: Array<string>,
    ttlSeconds: number,
  ): Promise<void> {
    const key: string = normalizeProjectKey(projectId);
    const expiresAtMs: number =
      this.nowProvider().getTime() + Math.max(1, Math.ceil(ttlSeconds)) * 1000;

    this.indexes.set(key, {
      ids: [...approvalIds],
      expiresAtMs,
    });
  }

  public clear(): void {
    this.records.clear();
    this.indexes.clear();
  }
}

export class WorkflowApprovalStoreClass {
  private backend: WorkflowApprovalStorageBackend;
  private resumer: WorkflowApprovalResumer | null = null;

  public constructor(
    backend: WorkflowApprovalStorageBackend = new RedisWorkflowApprovalStorageBackend(),
  ) {
    this.backend = backend;
  }

  public setBackend(backend: WorkflowApprovalStorageBackend): void {
    this.backend = backend;
  }

  public getBackend(): WorkflowApprovalStorageBackend {
    return this.backend;
  }

  public registerResumer(resumer: WorkflowApprovalResumer | null): void {
    this.resumer = resumer;
  }

  public hasResumer(): boolean {
    return this.resumer !== null;
  }

  public static buildApprovalId(
    workflowLogId: ObjectID | string,
    nodeId: string = "request-approval",
  ): string {
    const sanitizedNodeId: string =
      nodeId.trim().replace(/[^a-zA-Z0-9._-]/g, "_") || "request-approval";

    return `${workflowLogId.toString().trim()}:${sanitizedNodeId}`;
  }

  public static computePlanFingerprint(data: {
    projectId: string;
    workflowId: string;
    workflowLogId: string;
    nodeId: string;
    title: string;
    summary: string;
    riskLevel: UnifiedApprovalRiskLevel;
    requiredApprovals: number;
    actionPreview?: string | undefined;
  }): string {
    return computeApprovalFingerprint({
      engine: "Workflow",
      projectId: data.projectId.toLowerCase(),
      workflowId: data.workflowId.toLowerCase(),
      workflowLogId: data.workflowLogId.toLowerCase(),
      nodeId: data.nodeId,
      title: data.title,
      summary: data.summary,
      riskLevel: data.riskLevel,
      requiredApprovals: data.requiredApprovals,
      actionPreview: data.actionPreview || null,
    });
  }

  public async createApproval(
    input: CreateWorkflowApprovalInput,
  ): Promise<WorkflowApprovalRecord> {
    const now: Date = input.now || OneUptimeDate.getCurrentDate();
    const projectIdStr: string = input.projectId.toString().trim();
    const workflowIdStr: string = input.workflowId.toString().trim();
    const workflowLogIdStr: string = input.workflowLogId.toString().trim();
    const nodeId: string = (input.nodeId || "request-approval").trim();
    const title: string = input.title.trim();
    const summary: string = input.summary.trim();

    if (!title) {
      throw new BadDataException("Approval title is required.");
    }

    if (!summary) {
      throw new BadDataException("Approval summary is required.");
    }

    const timeoutMinutes: number =
      input.timeoutMinutes ?? DEFAULT_WORKFLOW_APPROVAL_TIMEOUT_MINUTES;

    if (
      !Number.isFinite(timeoutMinutes) ||
      timeoutMinutes < MIN_WORKFLOW_APPROVAL_TIMEOUT_MINUTES ||
      timeoutMinutes > MAX_WORKFLOW_APPROVAL_TIMEOUT_MINUTES
    ) {
      throw new BadDataException(
        `Timeout (Minutes) must be between ${MIN_WORKFLOW_APPROVAL_TIMEOUT_MINUTES} and ${MAX_WORKFLOW_APPROVAL_TIMEOUT_MINUTES}.`,
      );
    }

    const requiredApprovals: number =
      input.requiredApprovals ?? DEFAULT_WORKFLOW_APPROVAL_REQUIRED_APPROVALS;

    if (
      !Number.isInteger(requiredApprovals) ||
      requiredApprovals < MIN_WORKFLOW_APPROVAL_REQUIRED_APPROVALS ||
      requiredApprovals > MAX_WORKFLOW_APPROVAL_REQUIRED_APPROVALS
    ) {
      throw new BadDataException(
        `Required Approvals must be a whole number between ${MIN_WORKFLOW_APPROVAL_REQUIRED_APPROVALS} and ${MAX_WORKFLOW_APPROVAL_REQUIRED_APPROVALS}.`,
      );
    }

    const approvalId: string =
      (input.approvalId || "").trim() ||
      WorkflowApprovalStoreClass.buildApprovalId(workflowLogIdStr, nodeId);

    const requestedByUserId: string | undefined = input.requestedByUserId
      ? input.requestedByUserId.trim() || undefined
      : undefined;

    const enforceSeparationOfDuties: boolean =
      input.enforceSeparationOfDuties !== undefined
        ? input.enforceSeparationOfDuties
        : Boolean(requestedByUserId);

    const actionPreview: string | undefined = input.actionPreview
      ? input.actionPreview.trim() || undefined
      : undefined;

    const planFingerprint: string =
      WorkflowApprovalStoreClass.computePlanFingerprint({
        projectId: projectIdStr,
        workflowId: workflowIdStr,
        workflowLogId: workflowLogIdStr,
        nodeId,
        title,
        summary,
        riskLevel: input.riskLevel,
        requiredApprovals,
        actionPreview,
      });

    const expiresAt: Date = new Date(
      now.getTime() + Math.round(timeoutMinutes * 60 * 1000),
    );
    const ttlSeconds: number = computeRemainingTtlSeconds(
      expiresAt.toISOString(),
      now,
    );

    const record: WorkflowApprovalRecord = {
      approvalId,
      projectId: projectIdStr,
      workflowId: workflowIdStr,
      ...(input.workflowName ? { workflowName: input.workflowName } : {}),
      workflowLogId: workflowLogIdStr,
      nodeId,
      title,
      summary,
      riskLevel: input.riskLevel,
      status: UnifiedApprovalStatus.Pending,
      requiredApprovals,
      receivedApprovals: 0,
      approverUserIds: [],
      ...(requestedByUserId ? { requestedByUserId } : {}),
      enforceSeparationOfDuties,
      planFingerprint,
      ...(actionPreview ? { actionPreview } : {}),
      deepLinkPath: `/dashboard/${projectIdStr}/workflows/${workflowIdStr}/logs`,
      createdAt: now.toISOString(),
      expiresAt: expiresAt.toISOString(),
      ...(input.notifiedChannels && input.notifiedChannels.length > 0
        ? { notifiedChannels: [...input.notifiedChannels] }
        : {}),
      revision: 1,
    };

    await this.backend.putRecord(record, ttlSeconds);
    await this.addIdToPendingIndex(projectIdStr, approvalId);

    return record;
  }

  public async updateNotifiedChannels(data: {
    projectId: ObjectID | string;
    approvalId: string;
    notifiedChannels: Array<string>;
    now?: Date | undefined;
  }): Promise<WorkflowApprovalRecord | null> {
    const projectIdStr: string = data.projectId.toString();
    const now: Date = data.now || OneUptimeDate.getCurrentDate();

    for (let attempt: number = 0; attempt < MAX_CAS_ATTEMPTS; attempt++) {
      const entry: StoredWorkflowApprovalEntry | null =
        await this.backend.getEntry(projectIdStr, data.approvalId);

      if (
        !entry ||
        entry.record.projectId.toLowerCase() !== projectIdStr.toLowerCase()
      ) {
        return null;
      }

      const nextRecord: WorkflowApprovalRecord = {
        ...entry.record,
        notifiedChannels: [...data.notifiedChannels],
        revision: entry.record.revision + 1,
      };
      const swapped: boolean = await this.backend.compareAndSwap({
        projectId: projectIdStr,
        approvalId: data.approvalId,
        expectedRawJson: entry.rawJson,
        nextRecord,
        ttlSeconds: computeRemainingTtlSeconds(entry.record.expiresAt, now),
      });

      if (swapped) {
        return nextRecord;
      }
    }

    return await this.getApproval(projectIdStr, data.approvalId);
  }

  public async getApproval(
    projectId: ObjectID | string,
    approvalId: string,
  ): Promise<WorkflowApprovalRecord | null> {
    const projectIdStr: string = projectId.toString().trim();
    const trimmedId: string = approvalId.trim();

    if (!projectIdStr || !trimmedId) {
      return null;
    }

    const entry: StoredWorkflowApprovalEntry | null =
      await this.backend.getEntry(projectIdStr, trimmedId);

    if (!entry) {
      return null;
    }

    // Defense-in-depth tenant isolation check.
    if (entry.record.projectId.toLowerCase() !== projectIdStr.toLowerCase()) {
      return null;
    }

    return entry.record;
  }

  public async listPendingApprovals(data: {
    projectId: ObjectID | string;
    now?: Date | undefined;
    limit?: number | undefined;
  }): Promise<Array<WorkflowApprovalRecord>> {
    const projectIdStr: string = data.projectId.toString().trim();
    const now: Date = data.now || OneUptimeDate.getCurrentDate();
    const limit: number = Math.max(
      1,
      Math.min(data.limit ?? 100, MAX_PENDING_WORKFLOW_APPROVALS_PER_PROJECT),
    );

    const indexedIds: Array<string> =
      await this.backend.getPendingIds(projectIdStr);

    if (indexedIds.length === 0) {
      return [];
    }

    const entries: Array<StoredWorkflowApprovalEntry | null> =
      await this.backend.getEntriesBatch(projectIdStr, indexedIds);

    const activeRecords: Array<WorkflowApprovalRecord> = [];
    const stillActiveIds: Array<string> = [];

    for (let index: number = 0; index < indexedIds.length; index++) {
      const entry: StoredWorkflowApprovalEntry | null = entries[index] || null;

      if (!entry) {
        continue;
      }

      const record: WorkflowApprovalRecord = entry.record;

      // Strict tenant isolation.
      if (record.projectId.toLowerCase() !== projectIdStr.toLowerCase()) {
        continue;
      }

      if (!isUnifiedApprovalActionableStatus(record.status)) {
        continue;
      }

      if (isUnifiedApprovalExpired(record, now)) {
        continue;
      }

      stillActiveIds.push(record.approvalId);
      activeRecords.push(record);
    }

    // Lazily prune missing, terminal, or expired entries from the project index.
    if (stillActiveIds.length !== indexedIds.length) {
      await this.backend.setPendingIds(
        projectIdStr,
        stillActiveIds,
        WORKFLOW_APPROVAL_INDEX_TTL_SECONDS,
      );
    }

    return activeRecords.slice(0, limit);
  }

  public async recordDecision(
    input: RecordWorkflowApprovalDecisionInput,
  ): Promise<RecordWorkflowApprovalDecisionResult> {
    const projectIdStr: string = input.projectId.toString().trim();
    const approvalId: string = input.approvalId.trim();
    const actorUserIdStr: string = input.actorUserId.toString().trim();
    const now: Date = input.now || OneUptimeDate.getCurrentDate();
    const cleanedReason: string | undefined =
      typeof input.reason === "string"
        ? input.reason.trim().slice(0, UNIFIED_APPROVAL_MAX_REASON_LENGTH) ||
          undefined
        : undefined;

    for (let attempt: number = 0; attempt < MAX_CAS_ATTEMPTS; attempt++) {
      const entry: StoredWorkflowApprovalEntry | null =
        await this.backend.getEntry(projectIdStr, approvalId);

      if (
        !entry ||
        entry.record.projectId.toLowerCase() !== projectIdStr.toLowerCase()
      ) {
        throw new NotFoundException(
          "Workflow approval request not found in this project.",
        );
      }

      const current: WorkflowApprovalRecord = entry.record;

      const eligibility: UnifiedApprovalEligibilityResult =
        evaluateApprovalEligibility({
          item: {
            status: current.status,
            requiredApprovals: current.requiredApprovals,
            receivedApprovals: current.receivedApprovals,
            approverUserIds: current.approverUserIds,
            requestedByUserId: current.requestedByUserId,
            planFingerprint: current.planFingerprint,
            expiresAt: current.expiresAt,
            enforceSeparationOfDuties: current.enforceSeparationOfDuties,
            separationOfDutiesAppliesToDismiss: false,
            requiresPlanFingerprint: false,
            requiresDismissReason: false,
          },
          actorUserId: actorUserIdStr,
          action: input.action,
          providedPlanFingerprint: input.planFingerprint,
          providedReason: cleanedReason,
          now,
        });

      if (!eligibility.eligible) {
        throw new BadDataException(
          eligibility.reason ||
            "This workflow approval cannot be decided right now.",
        );
      }

      let nextRecord: WorkflowApprovalRecord;
      let isTerminal: boolean;

      if (input.action === UnifiedApprovalDecisionAction.Dismiss) {
        isTerminal = true;
        nextRecord = {
          ...current,
          status: UnifiedApprovalStatus.Dismissed,
          decidedAt: now.toISOString(),
          decidedByUserId: actorUserIdStr,
          ...(cleanedReason ? { decisionReason: cleanedReason } : {}),
          revision: current.revision + 1,
        };
      } else {
        const alreadyIncluded: boolean = current.approverUserIds.some(
          (existingId: string): boolean => {
            return isSameApprovalUser(existingId, actorUserIdStr);
          },
        );

        if (alreadyIncluded) {
          throw new BadDataException(
            "You have already approved this workflow request. A different approver must cast the remaining approval.",
          );
        }

        const nextApproverIds: Array<string> = [
          ...current.approverUserIds,
          actorUserIdStr,
        ];
        const nextReceived: number = nextApproverIds.length;
        isTerminal = nextReceived >= current.requiredApprovals;

        nextRecord = {
          ...current,
          approverUserIds: nextApproverIds,
          receivedApprovals: nextReceived,
          status: isTerminal
            ? UnifiedApprovalStatus.Approved
            : UnifiedApprovalStatus.AwaitingSecondApproval,
          ...(isTerminal
            ? {
                decidedAt: now.toISOString(),
                decidedByUserId: actorUserIdStr,
              }
            : {}),
          ...(cleanedReason ? { decisionReason: cleanedReason } : {}),
          revision: current.revision + 1,
        };
      }

      const swapped: boolean = await this.backend.compareAndSwap({
        projectId: projectIdStr,
        approvalId,
        expectedRawJson: entry.rawJson,
        nextRecord,
        ttlSeconds: computeRemainingTtlSeconds(current.expiresAt, now),
      });

      if (!swapped) {
        continue;
      }

      if (isTerminal) {
        await this.removeIdFromPendingIndex(projectIdStr, approvalId);
        await this.notifyResumerSafe(nextRecord);
      }

      return {
        record: nextRecord,
        isTerminal,
      };
    }

    throw new BadDataException(
      "Could not record workflow approval decision due to concurrent updates. Please try again.",
    );
  }

  public async markExpiredIfPending(data: {
    projectId: ObjectID | string;
    approvalId: string;
    now?: Date | undefined;
  }): Promise<WorkflowApprovalRecord | null> {
    const projectIdStr: string = data.projectId.toString().trim();
    const approvalId: string = data.approvalId.trim();
    const now: Date = data.now || OneUptimeDate.getCurrentDate();

    for (let attempt: number = 0; attempt < MAX_CAS_ATTEMPTS; attempt++) {
      const entry: StoredWorkflowApprovalEntry | null =
        await this.backend.getEntry(projectIdStr, approvalId);

      if (
        !entry ||
        entry.record.projectId.toLowerCase() !== projectIdStr.toLowerCase()
      ) {
        return null;
      }

      const current: WorkflowApprovalRecord = entry.record;

      if (!isUnifiedApprovalActionableStatus(current.status)) {
        return current;
      }

      if (!isUnifiedApprovalExpired(current, now)) {
        return current;
      }

      const nextRecord: WorkflowApprovalRecord = {
        ...current,
        status: UnifiedApprovalStatus.Expired,
        decidedAt: now.toISOString(),
        decisionReason:
          current.decisionReason ||
          "Approval request timed out before enough approvals were received.",
        revision: current.revision + 1,
      };

      const swapped: boolean = await this.backend.compareAndSwap({
        projectId: projectIdStr,
        approvalId,
        expectedRawJson: entry.rawJson,
        nextRecord,
        ttlSeconds: WORKFLOW_APPROVAL_RETENTION_GRACE_SECONDS,
      });

      if (swapped) {
        await this.removeIdFromPendingIndex(projectIdStr, approvalId);
        return nextRecord;
      }
    }

    return await this.getApproval(projectIdStr, approvalId);
  }

  private async addIdToPendingIndex(
    projectId: string,
    approvalId: string,
  ): Promise<void> {
    const existing: Array<string> = await this.backend.getPendingIds(projectId);
    const deduped: Array<string> = existing.filter((id: string): boolean => {
      return id !== approvalId;
    });

    deduped.unshift(approvalId);

    const bounded: Array<string> = deduped.slice(
      0,
      MAX_PENDING_WORKFLOW_APPROVALS_PER_PROJECT,
    );

    await this.backend.setPendingIds(
      projectId,
      bounded,
      WORKFLOW_APPROVAL_INDEX_TTL_SECONDS,
    );
  }

  private async removeIdFromPendingIndex(
    projectId: string,
    approvalId: string,
  ): Promise<void> {
    try {
      const existing: Array<string> =
        await this.backend.getPendingIds(projectId);

      if (!existing.includes(approvalId)) {
        return;
      }

      const remaining: Array<string> = existing.filter(
        (id: string): boolean => {
          return id !== approvalId;
        },
      );

      await this.backend.setPendingIds(
        projectId,
        remaining,
        WORKFLOW_APPROVAL_INDEX_TTL_SECONDS,
      );
    } catch (error) {
      logger.warn(
        `WorkflowApprovalStore: failed to prune approval ${approvalId} from pending index: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
    }
  }

  private async notifyResumerSafe(
    record: WorkflowApprovalRecord,
  ): Promise<void> {
    if (!this.resumer) {
      return;
    }

    try {
      await this.resumer({
        projectId: new ObjectID(record.projectId),
        workflowId: new ObjectID(record.workflowId),
        workflowLogId: new ObjectID(record.workflowLogId),
        approvalId: record.approvalId,
        status: record.status,
      });
    } catch (error) {
      logger.error(
        `WorkflowApprovalStore: failed to enqueue resume for workflow log ${record.workflowLogId}: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
    }
  }
}

const WorkflowApprovalStore: WorkflowApprovalStoreClass =
  new WorkflowApprovalStoreClass();

export default WorkflowApprovalStore;
