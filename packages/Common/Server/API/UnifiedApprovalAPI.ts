import {
  UnifiedApprovalDecisionAction,
  UnifiedApprovalDecisionRequest,
  UnifiedApprovalDecisionResult,
  UnifiedApprovalEngine,
  UnifiedApprovalListOptions,
  UnifiedApprovalListResult,
  UnifiedApprovalRiskLevel,
  UnifiedApprovalToolDecision,
  clampUnifiedApprovalLimit,
  isUnifiedApprovalDecisionAction,
  isUnifiedApprovalEngine,
  isUnifiedApprovalRiskLevel,
} from "../../Types/Approval/UnifiedApproval";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import WorkspaceType from "../../Types/Workspace/WorkspaceType";
import UserMiddleware from "../Middleware/UserAuthorization";
import UnifiedApprovalService from "../Utils/Approval/UnifiedApprovalService";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import CommonAPI from "./CommonAPI";

/*
 * UNIFIED APPROVAL INBOX API (Issue #13219).
 *
 * Exposes a single, tenant-scoped, RBAC-enforced HTTP surface for listing and
 * deciding pending approvals across Auto-Remediation, Runbook Steps, Security
 * Playbooks, Public Notes, Ask AI, and future engines (e.g., Workflow).
 *
 *   GET  /unified-approval/pending
 *   POST /unified-approval/list
 *   POST /unified-approval/decide
 *
 * Every endpoint requires an authenticated signed-in member of the project
 * (never an anonymous caller or an API key without a person, because
 * separation-of-duties and 2-person approvals track distinct human approvers).
 * Product-switched-off enforcement for writes runs inside each engine adapter
 * in UnifiedApprovalService once the target approval engine and record are
 * resolved.
 */

export const UNIFIED_APPROVAL_PENDING_PATH: string =
  "/unified-approval/pending";
export const UNIFIED_APPROVAL_LIST_PATH: string = "/unified-approval/list";
export const UNIFIED_APPROVAL_DECIDE_PATH: string = "/unified-approval/decide";

const router: ExpressRouter = Express.getRouter();

function readObjectBody(req: ExpressRequest): JSONObject {
  return req.body && typeof req.body === "object" && !Array.isArray(req.body)
    ? (req.body as JSONObject)
    : {};
}

function readStringList(value: unknown): Array<string> {
  if (Array.isArray(value)) {
    const out: Array<string> = [];

    for (const item of value) {
      if (typeof item === "string") {
        for (const piece of item.split(",")) {
          const trimmed: string = piece.trim();

          if (trimmed) {
            out.push(trimmed);
          }
        }
      }
    }

    return out;
  }

  if (typeof value === "string") {
    return value
      .split(",")
      .map((piece: string): string => {
        return piece.trim();
      })
      .filter((piece: string): boolean => {
        return Boolean(piece);
      });
  }

  return [];
}

function readBooleanFlag(value: unknown): boolean | undefined {
  if (typeof value === "boolean") {
    return value;
  }

  if (typeof value === "string") {
    const lower: string = value.trim().toLowerCase();

    if (lower === "true" || lower === "1") {
      return true;
    }

    if (lower === "false" || lower === "0") {
      return false;
    }
  }

  return undefined;
}

export function parseUnifiedApprovalListOptions(
  source: Record<string, unknown>,
): UnifiedApprovalListOptions {
  const options: UnifiedApprovalListOptions = {};

  if (source["engines"] !== undefined && source["engines"] !== null) {
    const rawEngines: Array<string> = readStringList(source["engines"]);
    const validEngines: Array<UnifiedApprovalEngine> = [];

    for (const candidate of rawEngines) {
      if (!isUnifiedApprovalEngine(candidate)) {
        throw new BadDataException(`Unknown approval engine "${candidate}".`);
      }

      if (!validEngines.includes(candidate)) {
        validEngines.push(candidate);
      }
    }

    if (validEngines.length > 0) {
      options.engines = validEngines;
    }
  }

  if (source["riskLevels"] !== undefined && source["riskLevels"] !== null) {
    const rawRiskLevels: Array<string> = readStringList(source["riskLevels"]);
    const validRiskLevels: Array<UnifiedApprovalRiskLevel> = [];

    for (const candidate of rawRiskLevels) {
      if (!isUnifiedApprovalRiskLevel(candidate)) {
        throw new BadDataException(`Unknown risk level "${candidate}".`);
      }

      if (!validRiskLevels.includes(candidate)) {
        validRiskLevels.push(candidate);
      }
    }

    if (validRiskLevels.length > 0) {
      options.riskLevels = validRiskLevels;
    }
  }

  const onlyActionable: boolean | undefined = readBooleanFlag(
    source["onlyActionableByCurrentUser"],
  );

  if (onlyActionable !== undefined) {
    options.onlyActionableByCurrentUser = onlyActionable;
  }

  if (source["limit"] !== undefined && source["limit"] !== null) {
    options.limit = clampUnifiedApprovalLimit(source["limit"]);
  }

  return options;
}

export interface ParsedUnifiedApprovalDecisionInput {
  engine: UnifiedApprovalEngine;
  sourceRecordId: string;
  request: UnifiedApprovalDecisionRequest;
}

export function parseUnifiedApprovalDecisionBody(
  body: JSONObject,
): ParsedUnifiedApprovalDecisionInput {
  const engineRaw: unknown = body["engine"];

  if (!isUnifiedApprovalEngine(engineRaw)) {
    throw new BadDataException(
      "A valid approval engine is required (AutoRemediation, RunbookStep, SecurityPlaybook, PublicNote, AskAi, or Workflow).",
    );
  }

  const sourceRecordIdRaw: unknown = body["sourceRecordId"];
  const sourceRecordId: string =
    typeof sourceRecordIdRaw === "string" ? sourceRecordIdRaw.trim() : "";

  if (!sourceRecordId) {
    throw new BadDataException(
      "Send the ID of the record to approve or dismiss, as sourceRecordId.",
    );
  }

  const actionRaw: unknown = body["action"];

  if (!isUnifiedApprovalDecisionAction(actionRaw)) {
    throw new BadDataException(
      `Send action as "${UnifiedApprovalDecisionAction.Approve}" or "${UnifiedApprovalDecisionAction.Dismiss}".`,
    );
  }

  const request: UnifiedApprovalDecisionRequest = {
    action: actionRaw,
  };

  if (
    body["planFingerprint"] !== undefined &&
    body["planFingerprint"] !== null
  ) {
    if (typeof body["planFingerprint"] !== "string") {
      throw new BadDataException("Send planFingerprint as a string.");
    }

    request.planFingerprint = body["planFingerprint"].trim();
  }

  if (body["reason"] !== undefined && body["reason"] !== null) {
    if (typeof body["reason"] !== "string") {
      throw new BadDataException("Send reason as a string.");
    }

    request.reason = body["reason"];
  }

  if (
    body["expectedApprovalStep"] !== undefined &&
    body["expectedApprovalStep"] !== null
  ) {
    if (typeof body["expectedApprovalStep"] !== "string") {
      throw new BadDataException("Send expectedApprovalStep as a string.");
    }

    request.expectedApprovalStep = body["expectedApprovalStep"];
  }

  if (body["targets"] !== undefined && body["targets"] !== null) {
    const rawTargets: unknown = body["targets"];

    if (
      !Array.isArray(rawTargets) ||
      rawTargets.some((item: unknown): boolean => {
        return typeof item !== "string";
      })
    ) {
      throw new BadDataException("Send targets as an array of strings.");
    }

    request.targets = rawTargets as Array<string>;
  }

  if (body["toolDecisions"] !== undefined && body["toolDecisions"] !== null) {
    const rawToolDecisions: unknown = body["toolDecisions"];

    if (!Array.isArray(rawToolDecisions)) {
      throw new BadDataException(
        "Send toolDecisions as an array of { toolCallId, approved } objects.",
      );
    }

    const parsedDecisions: Array<UnifiedApprovalToolDecision> = [];

    for (const entry of rawToolDecisions) {
      if (
        !entry ||
        typeof entry !== "object" ||
        Array.isArray(entry) ||
        typeof (entry as JSONObject)["toolCallId"] !== "string" ||
        !(entry as JSONObject)["toolCallId"] ||
        typeof (entry as JSONObject)["approved"] !== "boolean"
      ) {
        throw new BadDataException(
          "Each entry in toolDecisions must have string toolCallId and boolean approved.",
        );
      }

      parsedDecisions.push({
        toolCallId: ((entry as JSONObject)["toolCallId"] as string).trim(),
        approved: (entry as JSONObject)["approved"] === true,
      });
    }

    request.toolDecisions = parsedDecisions;
  }

  if (body["from"] !== undefined && body["from"] !== null) {
    const fromRaw: unknown = body["from"];
    const validWorkspaces: ReadonlyArray<string> = Object.values(WorkspaceType);

    if (typeof fromRaw !== "string" || !validWorkspaces.includes(fromRaw)) {
      throw new BadDataException(
        `Invalid workspace source "${String(fromRaw)}".`,
      );
    }

    request.from = fromRaw as WorkspaceType;
  }

  return {
    engine: engineRaw,
    sourceRecordId,
    request,
  };
}

async function getAuthenticatedMember(req: ExpressRequest): Promise<{
  props: DatabaseCommonInteractionProps;
  projectId: ObjectID;
  userId: ObjectID;
}> {
  const props: DatabaseCommonInteractionProps =
    await CommonAPI.getDatabaseCommonInteractionProps(req);
  const userId: ObjectID = CommonAPI.assertAuthenticatedUser(
    props,
    "Only a signed-in person can access or act on the unified approval inbox.",
  );
  const projectId: ObjectID = CommonAPI.assertAuthenticatedProjectMember(props);

  return {
    props: {
      ...props,
      tenantId: projectId,
      userId,
      isMultiTenantRequest: false,
    },
    projectId,
    userId,
  };
}

router.get(
  UNIFIED_APPROVAL_PENDING_PATH,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const { props, projectId, userId } = await getAuthenticatedMember(req);
      const options: UnifiedApprovalListOptions =
        parseUnifiedApprovalListOptions(
          (req.query || {}) as Record<string, unknown>,
        );

      const result: UnifiedApprovalListResult =
        await UnifiedApprovalService.listPendingApprovals({
          projectId,
          userId,
          props,
          options,
        });

      Response.sendJsonObjectResponse(
        req,
        res,
        result as unknown as JSONObject,
      );
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

router.post(
  UNIFIED_APPROVAL_LIST_PATH,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const { props, projectId, userId } = await getAuthenticatedMember(req);
      const options: UnifiedApprovalListOptions =
        parseUnifiedApprovalListOptions(
          readObjectBody(req) as Record<string, unknown>,
        );

      const result: UnifiedApprovalListResult =
        await UnifiedApprovalService.listPendingApprovals({
          projectId,
          userId,
          props,
          options,
        });

      Response.sendJsonObjectResponse(
        req,
        res,
        result as unknown as JSONObject,
      );
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

router.post(
  UNIFIED_APPROVAL_DECIDE_PATH,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const { props, projectId, userId } = await getAuthenticatedMember(req);
      const parsed: ParsedUnifiedApprovalDecisionInput =
        parseUnifiedApprovalDecisionBody(readObjectBody(req));

      const result: UnifiedApprovalDecisionResult =
        await UnifiedApprovalService.decideApproval({
          projectId,
          engine: parsed.engine,
          sourceRecordId: parsed.sourceRecordId,
          userId,
          props,
          request: parsed.request,
        });

      Response.sendJsonObjectResponse(
        req,
        res,
        result as unknown as JSONObject,
      );
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

export default router;
