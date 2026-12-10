import {
  CLOSED_LOOP_OVERVIEW_AUTONOMY_PATH,
  CLOSED_LOOP_OVERVIEW_MAX_WINDOW_DAYS,
  CLOSED_LOOP_OVERVIEW_MIN_WINDOW_DAYS,
  CLOSED_LOOP_OVERVIEW_SUMMARY_PATH,
  ClosedLoopAutonomyAdjustmentRequest,
  ClosedLoopAutonomyAdjustmentResponse,
  ClosedLoopOverviewData,
  isValidAutonomyTrustLevel,
} from "../../Types/AI/ClosedLoopOverview";
import { CodeFixTaskTypeHelper } from "../../Types/AI/CodeFixTaskType";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import ProductKey from "../../Types/Product/ProductKey";
import UserMiddleware from "../Middleware/UserAuthorization";
import ClosedLoopOverviewReader from "../Utils/AI/Outcomes/ClosedLoopOverviewReader";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import ServerProductRoutes from "../Utils/ServerProducts/ServerProductRoutes";
import CommonAPI from "./CommonAPI";

/*
 * CLOSED-LOOP OVERVIEW & AUTONOMY API (Issue #13223).
 *
 * Exposes tenant-scoped, RBAC-enforced endpoints backing the self-improving
 * software command center:
 *
 *   POST /closed-loop-overview/summary
 *     Read-only aggregation of pending unified approvals, closed-loop funnel
 *     (Detected -> Fixed -> Verified in Production -> Lessons Learned),
 *     per-lane earned autonomy badges, and folded safety-guard status. The
 *     project's AI switch is null when it could not be read - unknown,
 *     never on (#13481) - as are the rule counts when its AI rules could
 *     not be counted, and the sandbox when its Runners could not be read -
 *     unknown, never no rules or Not configured (#13507). A read that
 *     failed is named in degradedSources.
 *
 *   POST /closed-loop-overview/autonomy
 *     Tightens or loosens autonomy for a single code-fix lane strictly within
 *     its quantitatively earned bounds. Refused while AI Insights or Code is
 *     switched off on the server, and requires Project Owner, Project Admin,
 *     Edit Project, or (for repository-scoped updates) repository edit access.
 */

const router: ExpressRouter = Express.getRouter();

function readObjectBody(req: ExpressRequest): JSONObject {
  return req.body && typeof req.body === "object" && !Array.isArray(req.body)
    ? (req.body as JSONObject)
    : {};
}

function readOptionalWindowDays(value: unknown): number | undefined {
  if (value === undefined || value === null || value === "") {
    return undefined;
  }

  const parsed: number =
    typeof value === "number"
      ? value
      : typeof value === "string"
        ? Number(value.trim())
        : Number.NaN;

  if (!Number.isInteger(parsed)) {
    throw new BadDataException("Window days must be a whole number.");
  }

  if (
    parsed < CLOSED_LOOP_OVERVIEW_MIN_WINDOW_DAYS ||
    parsed > CLOSED_LOOP_OVERVIEW_MAX_WINDOW_DAYS
  ) {
    throw new BadDataException(
      `Window days must be between ${CLOSED_LOOP_OVERVIEW_MIN_WINDOW_DAYS} and ${CLOSED_LOOP_OVERVIEW_MAX_WINDOW_DAYS}.`,
    );
  }

  return parsed;
}

function readOptionalRepositoryId(value: unknown): ObjectID | undefined {
  if (value === undefined || value === null || value === "") {
    return undefined;
  }

  if (typeof value !== "string") {
    throw new BadDataException("Repository ID must be a valid UUID.");
  }

  const trimmed: string = value.trim();

  if (!ObjectID.isValidUUID(trimmed)) {
    throw new BadDataException("Repository ID must be a valid UUID.");
  }

  return new ObjectID(trimmed);
}

function assertBodyProjectMatchesTenant(
  body: JSONObject,
  projectId: ObjectID,
): void {
  const rawProjectId: unknown = body["projectId"];

  if (
    rawProjectId === undefined ||
    rawProjectId === null ||
    rawProjectId === ""
  ) {
    return;
  }

  if (
    typeof rawProjectId !== "string" ||
    rawProjectId.trim().toLowerCase() !== projectId.toString().toLowerCase()
  ) {
    throw new NotAuthorizedException(
      "You are not authorized to access closed-loop data for another project.",
    );
  }
}

export interface ParsedClosedLoopSummaryBody {
  windowDays?: number | undefined;
  codeRepositoryId?: ObjectID | undefined;
}

export function parseClosedLoopSummaryBody(
  body: JSONObject,
): ParsedClosedLoopSummaryBody {
  const windowDays: number | undefined = readOptionalWindowDays(
    body["windowDays"],
  );
  const codeRepositoryId: ObjectID | undefined = readOptionalRepositoryId(
    body["codeRepositoryId"],
  );

  return {
    ...(windowDays !== undefined ? { windowDays } : {}),
    ...(codeRepositoryId ? { codeRepositoryId } : {}),
  };
}

export interface ParsedClosedLoopAutonomyBody {
  request: ClosedLoopAutonomyAdjustmentRequest;
  windowDays?: number | undefined;
}

export function parseClosedLoopAutonomyBody(
  body: JSONObject,
): ParsedClosedLoopAutonomyBody {
  const taskTypeRaw: unknown = body["taskType"];

  if (
    typeof taskTypeRaw !== "string" ||
    !CodeFixTaskTypeHelper.isValidTaskType(taskTypeRaw)
  ) {
    throw new BadDataException(
      "A valid code-fix task type is required to adjust autonomy.",
    );
  }

  const targetLevelRaw: unknown = body["targetLevel"];

  if (!isValidAutonomyTrustLevel(targetLevelRaw)) {
    throw new BadDataException(
      "Target autonomy level must be an integer between 0 and 3.",
    );
  }

  const codeRepositoryId: ObjectID | undefined = readOptionalRepositoryId(
    body["codeRepositoryId"],
  );
  const windowDays: number | undefined = readOptionalWindowDays(
    body["windowDays"],
  );

  return {
    request: {
      taskType: taskTypeRaw,
      targetLevel: targetLevelRaw,
      ...(codeRepositoryId
        ? { codeRepositoryId: codeRepositoryId.toString() }
        : {}),
    },
    ...(windowDays !== undefined ? { windowDays } : {}),
  };
}

async function authenticateProjectCaller(req: ExpressRequest): Promise<{
  props: DatabaseCommonInteractionProps;
  projectId: ObjectID;
}> {
  const props: DatabaseCommonInteractionProps =
    await CommonAPI.getDatabaseCommonInteractionProps(req);

  CommonAPI.assertTenantScoped(props);
  const projectId: ObjectID =
    CommonAPI.assertAuthenticatedProjectPrincipal(props);

  return {
    props: {
      ...props,
      tenantId: projectId,
      isMultiTenantRequest: false,
    },
    projectId,
  };
}

router.post(
  CLOSED_LOOP_OVERVIEW_SUMMARY_PATH,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const { props, projectId } = await authenticateProjectCaller(req);
      const body: JSONObject = readObjectBody(req);

      assertBodyProjectMatchesTenant(body, projectId);
      const parsed: ParsedClosedLoopSummaryBody =
        parseClosedLoopSummaryBody(body);

      const summary: ClosedLoopOverviewData =
        await ClosedLoopOverviewReader.readSummary({
          projectId,
          props,
          windowDays: parsed.windowDays,
          codeRepositoryId: parsed.codeRepositoryId,
        });

      Response.sendJsonObjectResponse(
        req,
        res,
        summary as unknown as JSONObject,
      );
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

router.post(
  CLOSED_LOOP_OVERVIEW_AUTONOMY_PATH,
  UserMiddleware.getUserMiddleware,
  ServerProductRoutes.refuseWhileOff(ProductKey.AIInsights, ProductKey.Code),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const { props, projectId } = await authenticateProjectCaller(req);
      const body: JSONObject = readObjectBody(req);

      assertBodyProjectMatchesTenant(body, projectId);
      const parsed: ParsedClosedLoopAutonomyBody =
        parseClosedLoopAutonomyBody(body);

      const result: ClosedLoopAutonomyAdjustmentResponse =
        await ClosedLoopOverviewReader.updateAutonomyPreference({
          projectId,
          props,
          request: parsed.request,
          windowDays: parsed.windowDays,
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
