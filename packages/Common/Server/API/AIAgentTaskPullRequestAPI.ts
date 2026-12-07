import AIAgentTaskPullRequestService, {
  AIFixOutcomeStats,
  Service as AIAgentTaskPullRequestServiceType,
} from "../Services/AIAgentTaskPullRequestService";
import BaseAPI from "./BaseAPI";
import CommonAPI from "./CommonAPI";
import UserMiddleware from "../Middleware/UserAuthorization";
import Response from "../Utils/Response";
import ServerProductRoutes from "../Utils/ServerProducts/ServerProductRoutes";
import FixRegressionFollowUp, {
  ManualRound2Result,
} from "../Utils/AI/CodeFix/FixRegressionFollowUp";
import ExternalPullRequestWatch, {
  PullRequestProductionVerdictResult,
  WatchPullRequestResult,
} from "../Utils/AI/CodeFix/ExternalPullRequestWatch";
import GitRevertPullRequest, {
  GitRevertPullRequestResult,
} from "../Utils/AI/CodeFix/GitRevertPullRequest";
import AIAgentTaskPullRequest from "../../Models/DatabaseModels/AIAgentTaskPullRequest";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import ProductKey from "../../Types/Product/ProductKey";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../Utils/Express";

export default class AIAgentTaskPullRequestAPI extends BaseAPI<
  AIAgentTaskPullRequest,
  AIAgentTaskPullRequestServiceType
> {
  private static readBodyObject(req: ExpressRequest): Record<string, unknown> {
    const body: unknown = req.body;

    if (body === undefined || body === null) {
      return {};
    }

    if (typeof body !== "object" || Array.isArray(body)) {
      throw new BadDataException("Request body must be a JSON object.");
    }

    return body as Record<string, unknown>;
  }

  private static readPullRequestId(req: ExpressRequest): ObjectID {
    const raw: unknown = req.body?.["pullRequestId"];
    const value: string = typeof raw === "string" ? raw.trim() : "";

    if (!value || !ObjectID.isValidUUID(value)) {
      throw new BadDataException("A valid pullRequestId is required.");
    }

    return new ObjectID(value);
  }

  public constructor() {
    super(AIAgentTaskPullRequest, AIAgentTaskPullRequestService);

    /*
     * Outcome counts for the project's AI-authored fix PRs (merged /
     * closed-unmerged / open + acceptance rate + CI-verified-green rate +
     * what production showed, in all and for each kind of fix) — the G11
     * baseline surface.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/outcome-stats`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const stats: AIFixOutcomeStats =
            await this.service.getOutcomeStats(props);

          return Response.sendJsonObjectResponse(req, res, {
            total: stats.total,
            open: stats.open,
            merged: stats.merged,
            closedUnmerged: stats.closedUnmerged,
            acceptanceRatePercent: stats.acceptanceRatePercent,
            verifiedGreen: stats.verifiedGreen,
            verifiedGreenRatePercent: stats.verifiedGreenRatePercent,
            verifiedInProduction: stats.verifiedInProduction,
            regressedInProduction: stats.regressedInProduction,
            productionByCheck: stats.productionByCheck as unknown as JSONObject,
          });
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * One-click Git revert pull request creation for a regressed merged AI
     * fix pull request (Issue #13180): enforces user session, tenant scope,
     * private incident/alert read boundaries (AIAgentTaskPullRequestService),
     * repository edit/ask permissions, and idempotent dedupe.
     * Body: { pullRequestId }.
     * Response: { mode, alreadyExisted, pullRequestUrl?, pullRequestNumber?, branchName?, commitSha?, runId? }.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/revert-pull-request`,
      UserMiddleware.getUserMiddleware,
      ServerProductRoutes.refuseWhileOff(ProductKey.Code),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          CommonAPI.assertAuthenticatedUser(props);
          const projectId: ObjectID = CommonAPI.assertTenantScoped(props);
          const pullRequestId: ObjectID =
            AIAgentTaskPullRequestAPI.readPullRequestId(req);

          const result: GitRevertPullRequestResult =
            await GitRevertPullRequest.createRevertPullRequest({
              projectId,
              pullRequestId,
              userId: props.userId!,
              props,
            });

          return Response.sendJsonObjectResponse(req, res, {
            mode: result.mode,
            alreadyExisted: result.alreadyExisted,
            ...(result.pullRequestUrl
              ? { pullRequestUrl: result.pullRequestUrl }
              : {}),
            ...(result.pullRequestNumber
              ? { pullRequestNumber: result.pullRequestNumber }
              : {}),
            ...(result.branchName ? { branchName: result.branchName } : {}),
            ...(result.commitSha ? { commitSha: result.commitSha } : {}),
            ...(result.aiRunId ? { runId: result.aiRunId.toString() } : {}),
          });
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * One-click Round-2 code fix for a regressed merged AI fix pull request
     * (Issue #13180): queues a Round-2 CodeRequest armed with the failed PR's
     * redacted diff and post-deploy regression telemetry/stack traces while
     * enforcing private incident/alert read-audience boundaries and dedupe.
     * Body: { pullRequestId }.
     * Response: { runId, alreadyExisted }.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/retry-regressed-fix`,
      UserMiddleware.getUserMiddleware,
      ServerProductRoutes.refuseWhileOff(ProductKey.Code),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          CommonAPI.assertAuthenticatedUser(props);
          const projectId: ObjectID = CommonAPI.assertTenantScoped(props);
          const pullRequestId: ObjectID =
            AIAgentTaskPullRequestAPI.readPullRequestId(req);

          const result: ManualRound2Result =
            await FixRegressionFollowUp.triggerManualRound2Fix({
              projectId,
              pullRequestId,
              userId: props.userId!,
              props,
            });

          return Response.sendJsonObjectResponse(req, res, {
            runId: result.aiRunId.toString(),
            alreadyExisted: result.alreadyExisted,
          });
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * Register any human-authored or external-agent pull/merge request
     * (GitHub, GitLab, Forgejo, Gitea) to enter OneUptime's automated
     * merge -> deploy -> production-verification loop (Issue #13203).
     * Accessible to both signed-in project members and project API keys with
     * repository edit permissions.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/watch-pull-request`,
      UserMiddleware.getUserMiddleware,
      ServerProductRoutes.refuseWhileOff(ProductKey.Code),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const projectId: ObjectID = CommonAPI.assertTenantScoped(props);
          const input: Record<string, unknown> =
            AIAgentTaskPullRequestAPI.readBodyObject(req);

          const result: WatchPullRequestResult =
            await ExternalPullRequestWatch.watchPullRequest({
              projectId,
              props,
              input,
            });

          return Response.sendJsonObjectResponse(
            req,
            res,
            result as unknown as JSONObject,
          );
        } catch (err) {
          next(err);
        }
      },
    );

    /*
     * Poll the live production verification status and verdict for any tracked
     * pull request (internal Runner PR or externally registered PR) strictly
     * under caller RBAC, tenant isolation, and private-record rules
     * (Issue #13203).
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/get-production-verdict`,
      UserMiddleware.getUserMiddleware,
      ServerProductRoutes.refuseWhileOff(ProductKey.Code),
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const projectId: ObjectID = CommonAPI.assertTenantScoped(props);
          const input: Record<string, unknown> =
            AIAgentTaskPullRequestAPI.readBodyObject(req);

          const result: PullRequestProductionVerdictResult =
            await ExternalPullRequestWatch.getPullRequestVerdict({
              projectId,
              props,
              input,
            });

          return Response.sendJsonObjectResponse(
            req,
            res,
            result as unknown as JSONObject,
          );
        } catch (err) {
          next(err);
        }
      },
    );
  }
}
