import {
  UnifiedApprovalRiskLevel,
  UnifiedApprovalStatus,
  isUnifiedApprovalExpired,
} from "../../../../../Types/Approval/UnifiedApproval";
import OneUptimeDate from "../../../../../Types/Date";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import { JSONArray, JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import ComponentMetadata, {
  Port,
} from "../../../../../Types/Workflow/Component";
import ComponentID from "../../../../../Types/Workflow/ComponentID";
import ApprovalComponents, {
  DEFAULT_WORKFLOW_APPROVAL_REQUIRED_APPROVALS,
  DEFAULT_WORKFLOW_APPROVAL_TIMEOUT_MINUTES,
  MAX_WORKFLOW_APPROVAL_REQUIRED_APPROVALS,
  MAX_WORKFLOW_APPROVAL_TIMEOUT_MINUTES,
  MIN_WORKFLOW_APPROVAL_REQUIRED_APPROVALS,
  MIN_WORKFLOW_APPROVAL_TIMEOUT_MINUTES,
} from "../../../../../Types/Workflow/Components/Approval";
import WorkflowApprovalNotifier, {
  WorkflowApprovalNotificationResult,
  WorkflowApprovalNotificationTransport,
} from "../../../../Utils/Approval/WorkflowApprovalNotifier";
import WorkflowApprovalStore, {
  WorkflowApprovalRecord,
  WorkflowApprovalStoreClass,
} from "../../../../Utils/Approval/WorkflowApprovalStore";
import CaptureSpan from "../../../../Utils/Telemetry/CaptureSpan";
import ComponentCode, { RunOptions, RunReturnType } from "../../ComponentCode";

export const MAX_WORKFLOW_APPROVAL_TITLE_LENGTH: number = 300;
export const MAX_WORKFLOW_APPROVAL_SUMMARY_LENGTH: number = 4_000;
export const MAX_WORKFLOW_APPROVAL_PREVIEW_LENGTH: number = 2_000;

export interface RequestApprovalDependencies {
  store?: WorkflowApprovalStoreClass | undefined;
  notificationTransport?: WorkflowApprovalNotificationTransport | undefined;
  nowProvider?: (() => Date) | undefined;
}

export default class RequestApproval extends ComponentCode {
  private readonly store: WorkflowApprovalStoreClass;
  private readonly notificationTransport:
    | WorkflowApprovalNotificationTransport
    | undefined;
  private readonly nowProvider: () => Date;

  public constructor(deps?: RequestApprovalDependencies) {
    super();

    const component: ComponentMetadata | undefined = ApprovalComponents.find(
      (item: ComponentMetadata): boolean => {
        return item.id === ComponentID.RequestApproval;
      },
    );

    if (!component) {
      throw new BadDataException("Request Approval component not found.");
    }

    this.setMetadata(component);
    this.store = deps?.store || WorkflowApprovalStore;
    this.notificationTransport = deps?.notificationTransport;
    this.nowProvider =
      deps?.nowProvider ||
      ((): Date => {
        return OneUptimeDate.getCurrentDate();
      });
  }

  private getPort(
    id: "approved" | "rejected" | "timed-out",
    options: RunOptions,
  ): Port {
    const port: Port | undefined = this.getMetadata().outPorts.find(
      (item: Port): boolean => {
        return item.id === id;
      },
    );

    if (!port) {
      throw options.onError(
        new BadDataException(
          `This step's definition has no "${id}" output port, so the workflow could not go on past it. This is a fault in OneUptime, not in your workflow.`,
        ),
      );
    }

    return port;
  }

  private readOptionalText(
    args: JSONObject,
    id: string,
    label: string,
    maxLength: number,
  ): string {
    const value: unknown = args[id];

    if (value === undefined || value === null || value === "") {
      return "";
    }

    if (typeof value !== "string") {
      throw new BadDataException(`${label} must be text.`);
    }

    const trimmed: string = value.trim();

    if (trimmed.length > maxLength) {
      throw new BadDataException(
        `${label} cannot exceed ${maxLength} characters.`,
      );
    }

    return trimmed;
  }

  private readRiskLevel(args: JSONObject): UnifiedApprovalRiskLevel {
    const value: unknown = args["risk-level"];

    if (value === undefined || value === null || value === "") {
      return UnifiedApprovalRiskLevel.Medium;
    }

    if (typeof value !== "string") {
      throw new BadDataException(
        "Risk Level must be one of Low, Medium, High, or Critical.",
      );
    }

    switch (value.trim().toLowerCase()) {
      case "low":
        return UnifiedApprovalRiskLevel.Low;
      case "medium":
        return UnifiedApprovalRiskLevel.Medium;
      case "high":
        return UnifiedApprovalRiskLevel.High;
      case "critical":
        return UnifiedApprovalRiskLevel.Critical;
      default:
        throw new BadDataException(
          `Unknown Risk Level "${value.trim()}". Use Low, Medium, High, or Critical.`,
        );
    }
  }

  private readBoundedNumber(data: {
    value: unknown;
    name: string;
    defaultValue: number;
    min: number;
    max: number;
    integer: boolean;
  }): number {
    if (data.value === undefined || data.value === null || data.value === "") {
      return data.defaultValue;
    }

    if (typeof data.value !== "number" && typeof data.value !== "string") {
      throw new BadDataException(`${data.name} must be a number.`);
    }

    if (typeof data.value === "string" && !data.value.trim()) {
      return data.defaultValue;
    }

    const numeric: number =
      typeof data.value === "number" ? data.value : Number(data.value.trim());

    if (!Number.isFinite(numeric)) {
      throw new BadDataException(`${data.name} must be a valid number.`);
    }

    if (data.integer && !Number.isInteger(numeric)) {
      throw new BadDataException(`${data.name} must be a whole number.`);
    }

    if (numeric < data.min || numeric > data.max) {
      throw new BadDataException(
        `${data.name} must be between ${data.min} and ${data.max}.`,
      );
    }

    return numeric;
  }

  private readOptionalBoolean(
    args: JSONObject,
    id: string,
    label: string,
    defaultValue: boolean,
  ): boolean {
    const value: unknown = args[id];

    if (value === undefined || value === null || value === "") {
      return defaultValue;
    }

    if (value === true || value === "true") {
      return true;
    }

    if (value === false || value === "false") {
      return false;
    }

    throw new BadDataException(`${label} must be true or false.`);
  }

  private buildReturnValues(data: {
    record: WorkflowApprovalRecord;
    statusOverride?: string | undefined;
    reasonOverride?: string | undefined;
    decidedAtOverride?: string | undefined;
  }): JSONObject {
    const { record } = data;
    const statusLabel: string =
      data.statusOverride ||
      (record.status === UnifiedApprovalStatus.Dismissed
        ? "Rejected"
        : record.status === UnifiedApprovalStatus.Expired
          ? "TimedOut"
          : record.status);

    return {
      "approval-id": record.approvalId,
      status: statusLabel,
      "approved-by-user-id": record.decidedByUserId || "",
      "approver-user-ids": [...record.approverUserIds] as unknown as JSONArray,
      "decision-reason": data.reasonOverride ?? record.decisionReason ?? "",
      "decided-at": data.decidedAtOverride ?? record.decidedAt ?? "",
      "plan-fingerprint": record.planFingerprint,
      "notified-channels": [
        ...(record.notifiedChannels || []),
      ] as unknown as JSONArray,
    };
  }

  private routeForRecord(data: {
    record: WorkflowApprovalRecord;
    now: Date;
    options: RunOptions;
    approvedPort: Port;
    rejectedPort: Port;
    timedOutPort: Port;
  }): RunReturnType {
    const { record, now, options, approvedPort, rejectedPort, timedOutPort } =
      data;

    if (record.status === UnifiedApprovalStatus.Approved) {
      const reason: string = record.decisionReason
        ? `Approved by ${record.decidedByUserId || "approver"}: ${record.decisionReason}`
        : `Approved by ${record.decidedByUserId || "approver"} (${record.receivedApprovals}/${record.requiredApprovals} approvals).`;

      options.log(reason);

      return {
        returnValues: this.buildReturnValues({ record }),
        executePort: approvedPort,
        executePortReason: reason,
      };
    }

    if (record.status === UnifiedApprovalStatus.Dismissed) {
      const reason: string = record.decisionReason
        ? `Rejected by ${record.decidedByUserId || "approver"}: ${record.decisionReason}`
        : `Rejected by ${record.decidedByUserId || "approver"}.`;

      options.log(reason);

      return {
        returnValues: this.buildReturnValues({ record }),
        executePort: rejectedPort,
        executePortReason: reason,
      };
    }

    if (record.status === UnifiedApprovalStatus.Expired) {
      const reason: string =
        record.decisionReason ||
        "Approval request timed out before enough approvals were received.";

      options.log(reason);

      return {
        returnValues: this.buildReturnValues({ record }),
        executePort: timedOutPort,
        executePortReason: reason,
      };
    }

    // Still Pending or AwaitingSecondApproval — remain suspended until remaining time elapses.
    const expiresMs: number = Date.parse(record.expiresAt);
    const remainingMs: number = Number.isFinite(expiresMs)
      ? Math.max(1_000, expiresMs - now.getTime())
      : 1_000;

    options.log(
      `Approval ${record.approvalId} is ${record.status} (${record.receivedApprovals}/${record.requiredApprovals} approvals). Waiting up to ${Math.ceil(remainingMs / 1000)}s.`,
    );

    return {
      returnValues: this.buildReturnValues({ record }),
      executePort: undefined,
      suspendForMs: remainingMs,
      reenterCurrentComponentOnResume: true,
    };
  }

  @CaptureSpan()
  public override async run(
    args: JSONObject,
    options: RunOptions,
  ): Promise<RunReturnType> {
    const approvedPort: Port = this.getPort("approved", options);
    const rejectedPort: Port = this.getPort("rejected", options);
    const timedOutPort: Port = this.getPort("timed-out", options);
    const now: Date = this.nowProvider();

    try {
      const nodeId: string = (options.nodeId || "request-approval").trim();
      const approvalId: string = WorkflowApprovalStoreClass.buildApprovalId(
        options.workflowLogId,
        nodeId,
      );

      // Check if an approval record already exists for this run + step (resume path).
      const existing: WorkflowApprovalRecord | null =
        await this.store.getApproval(options.projectId, approvalId);

      if (existing) {
        if (
          (existing.status === UnifiedApprovalStatus.Pending ||
            existing.status === UnifiedApprovalStatus.AwaitingSecondApproval) &&
          isUnifiedApprovalExpired(existing, now)
        ) {
          const expiredOrResolved: WorkflowApprovalRecord | null =
            await this.store.markExpiredIfPending({
              projectId: options.projectId,
              approvalId,
              now,
            });

          if (expiredOrResolved) {
            return this.routeForRecord({
              record: expiredOrResolved,
              now,
              options,
              approvedPort,
              rejectedPort,
              timedOutPort,
            });
          }
        }

        return this.routeForRecord({
          record: existing,
          now,
          options,
          approvedPort,
          rejectedPort,
          timedOutPort,
        });
      }

      // On resume, if the approval key vanished (TTL expired in cache), fail closed to Timed Out.
      if (options.isResume === true) {
        const timeoutReason: string =
          "Approval request timed out and expired before a decision was recorded.";
        options.log(timeoutReason);

        return {
          returnValues: {
            "approval-id": approvalId,
            status: "TimedOut",
            "approved-by-user-id": "",
            "approver-user-ids": [],
            "decision-reason": timeoutReason,
            "decided-at": now.toISOString(),
            "plan-fingerprint": "",
            "notified-channels": [],
          },
          executePort: timedOutPort,
          executePortReason: timeoutReason,
        };
      }

      // First invocation: validate arguments, persist approval item, notify channels, and suspend cleanly.
      const title: string = this.readOptionalText(
        args,
        "title",
        "Title",
        MAX_WORKFLOW_APPROVAL_TITLE_LENGTH,
      );

      if (!title) {
        throw new BadDataException("Title is required.");
      }

      const summary: string = this.readOptionalText(
        args,
        "summary",
        "Summary",
        MAX_WORKFLOW_APPROVAL_SUMMARY_LENGTH,
      );

      if (!summary) {
        throw new BadDataException("Summary is required.");
      }

      const riskLevel: UnifiedApprovalRiskLevel = this.readRiskLevel(args);
      const timeoutMinutes: number = this.readBoundedNumber({
        value: args["timeout-minutes"],
        name: "Timeout (Minutes)",
        defaultValue: DEFAULT_WORKFLOW_APPROVAL_TIMEOUT_MINUTES,
        min: MIN_WORKFLOW_APPROVAL_TIMEOUT_MINUTES,
        max: MAX_WORKFLOW_APPROVAL_TIMEOUT_MINUTES,
        integer: false,
      });
      const requiredApprovals: number = this.readBoundedNumber({
        value: args["required-approvals"],
        name: "Required Approvals",
        defaultValue: DEFAULT_WORKFLOW_APPROVAL_REQUIRED_APPROVALS,
        min: MIN_WORKFLOW_APPROVAL_REQUIRED_APPROVALS,
        max: MAX_WORKFLOW_APPROVAL_REQUIRED_APPROVALS,
        integer: true,
      });
      const actionPreview: string = this.readOptionalText(
        args,
        "action-preview",
        "Action Preview",
        MAX_WORKFLOW_APPROVAL_PREVIEW_LENGTH,
      );
      const requestedByRaw: string = this.readOptionalText(
        args,
        "requested-by-user-id",
        "Requested By User ID",
        100,
      );

      if (requestedByRaw && !ObjectID.isValidUUID(requestedByRaw)) {
        throw new BadDataException(
          `Requested By User ID must be a valid user ID: "${requestedByRaw}".`,
        );
      }

      const allowSelfApproval: boolean = this.readOptionalBoolean(
        args,
        "allow-self-approval",
        "Allow Self-Approval",
        false,
      );
      const explicitSeparationFlag: boolean | undefined =
        args["enforce-separation-of-duties"] !== undefined &&
        args["enforce-separation-of-duties"] !== null &&
        args["enforce-separation-of-duties"] !== ""
          ? this.readOptionalBoolean(
              args,
              "enforce-separation-of-duties",
              "Enforce Separation of Duties",
              true,
            )
          : undefined;
      const enforceSeparationOfDuties: boolean =
        explicitSeparationFlag !== undefined
          ? explicitSeparationFlag
          : !allowSelfApproval && Boolean(requestedByRaw);

      let record: WorkflowApprovalRecord = await this.store.createApproval({
        approvalId,
        projectId: options.projectId,
        workflowId: options.workflowId,
        workflowName: options.workflowName,
        workflowLogId: options.workflowLogId,
        nodeId,
        title,
        summary,
        riskLevel,
        timeoutMinutes,
        requiredApprovals,
        ...(requestedByRaw ? { requestedByUserId: requestedByRaw } : {}),
        enforceSeparationOfDuties,
        ...(actionPreview ? { actionPreview } : {}),
        now,
      });

      if (args["notify-channels"]) {
        const notifyResult: WorkflowApprovalNotificationResult =
          await WorkflowApprovalNotifier.notifyChannels({
            record,
            notifyChannelsRaw: args["notify-channels"],
            transport: this.notificationTransport,
          });

        if (notifyResult.delivered.length > 0) {
          const updated: WorkflowApprovalRecord | null =
            await this.store.updateNotifiedChannels({
              projectId: options.projectId,
              approvalId: record.approvalId,
              notifiedChannels: notifyResult.delivered,
              now,
            });

          if (updated) {
            record = updated;
          }
        }

        if (notifyResult.failed.length > 0) {
          options.log(
            `Approval notifications: ${notifyResult.delivered.length} delivered, ${notifyResult.failed.length} failed (${notifyResult.failed
              .map((entry: { target: string; error: string }): string => {
                return `${entry.target}: ${entry.error}`;
              })
              .join("; ")}).`,
          );
        } else if (notifyResult.delivered.length > 0) {
          options.log(
            `Approval notification cards delivered to: ${notifyResult.delivered.join(", ")}.`,
          );
        }
      }

      const suspendForMs: number = Math.max(
        1_000,
        Math.round(timeoutMinutes * 60 * 1000),
      );

      options.log(
        `Created workflow approval ${record.approvalId} (risk: ${riskLevel}, required approvals: ${requiredApprovals}, timeout: ${timeoutMinutes}m, fingerprint: ${record.planFingerprint}). Pausing workflow until decision or timeout.`,
      );

      return {
        returnValues: this.buildReturnValues({ record }),
        executePort: undefined,
        suspendForMs,
        reenterCurrentComponentOnResume: true,
      };
    } catch (error) {
      const message: string = (
        error instanceof Error ? error.message : String(error)
      ).slice(0, 2_000);

      options.log(`Request Approval failed: ${message}`);

      return {
        returnValues: {
          "approval-id": "",
          status: "Rejected",
          "approved-by-user-id": "",
          "approver-user-ids": [],
          "decision-reason": message,
          "decided-at": now.toISOString(),
          "plan-fingerprint": "",
          "notified-channels": [],
        },
        executePort: rejectedPort,
        executePortReason: message,
      };
    }
  }
}
