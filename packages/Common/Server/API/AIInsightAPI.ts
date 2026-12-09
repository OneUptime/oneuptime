import UserMiddleware from "../Middleware/UserAuthorization";
import CommonAPI from "./CommonAPI";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../Types/ObjectID";
import BadDataException from "../../Types/Exception/BadDataException";
import AiRunRefusalException from "../../Types/Exception/AiRunRefusalException";
import { AiRunRefusalCode } from "../../Types/AI/AiRunRefusal";
import { JSONArray, JSONObject } from "../../Types/JSON";
import AIInsightStatus from "../../Types/AI/AIInsightStatus";
import AIInsightHumanVerdict from "../../Types/AI/AIInsightHumanVerdict";
import AIInsight from "../../Models/DatabaseModels/AIInsight";
import AIRun from "../../Models/DatabaseModels/AIRun";
import AIRunEvent from "../../Models/DatabaseModels/AIRunEvent";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AIInsightService, {
  TriageRunWithEvents,
} from "../Services/AIInsightService";
import InsightHighlights from "../Utils/AI/SRE/Insights/InsightHighlights";
import InsightTriage from "../Utils/AI/SRE/Insights/Triage";
import DeployRegressionResponder, {
  DeployRegressionRevertTriggerResult,
} from "../Utils/AI/SRE/Insights/DeployRegressionResponder";
import { AIRunStatusHelper } from "../../Types/AI/AIRunStatus";
import {
  AI_INSIGHT_HIGHLIGHTS_PATH,
  AIInsightHighlights,
} from "../../Types/AI/AIInsightHighlights";
import ServerProductRoutes from "../Utils/ServerProducts/ServerProductRoutes";
import ProductKey from "../../Types/Product/ProductKey";

const router: ExpressRouter = Express.getRouter();

/*
 * Human-action endpoints for the AI insights inbox. Insight rows are
 * server-authored (empty create/update table permissions) — humans act on
 * them only through these routes: a one-click Confirm / Dismiss verdict
 * (the G11 precision measurement), Resolve, Reopen (the undo for both
 * terminal states), and the live triage panel read. Every human action an
 * insight can reach must be reversible from here, or a misclick is
 * permanent — a dismissal in particular also suppresses the fingerprint
 * for the InsightStore cooldown.
 * Each route access-checks the insight under the USER's permissions
 * first (project membership + the AIInsight read ACL), then the
 * service performs the root read/write — the AIInvestigationAPI idiom.
 */

async function getLoggedInProps(
  req: ExpressRequest,
): Promise<DatabaseCommonInteractionProps> {
  const props: DatabaseCommonInteractionProps =
    await CommonAPI.getDatabaseCommonInteractionProps(req);

  CommonAPI.assertAuthenticatedUser(props);

  return props;
}

/*
 * Access check under the USER's permissions: the user props enforce project
 * membership and the model's read ACL, so a null result means "does not
 * exist or is not yours" — reported identically so the route never leaks
 * whether an insight id exists in another project. It is refused with its
 * code (#8052), so the insight's page says it in the reader's language
 * under Confirm, Dismiss, Resolve, Reopen and a triage's Try again. A
 * request that names no insight is malformed: the page never sends one.
 */
async function findAccessibleInsight(
  req: ExpressRequest,
  props: DatabaseCommonInteractionProps,
): Promise<AIInsight> {
  const insightIdString: string | undefined = req.body["insightId"] as
    | string
    | undefined;

  if (!insightIdString) {
    throw new BadDataException("insightId is required.");
  }

  const insight: AIInsight | null = await AIInsightService.findOneById({
    id: new ObjectID(insightIdString),
    select: { _id: true },
    props,
  });

  if (!insight || !insight.id) {
    throw new AiRunRefusalException(AiRunRefusalCode.InsightNotFoundOrNoAccess);
  }

  return insight;
}

/*
 * One-click human verdict (the G11 precision measurement — confirm/dismiss
 * rates per insight type gate future automation). Overwriting an existing
 * verdict is allowed: the latest verdict wins. Dismissed also closes the
 * insight; Confirmed leaves its status untouched unless the insight was
 * closed AS Dismissed, in which case it is reopened — see the service.
 * Body: { insightId, verdict: "Confirmed" | "Dismissed" }.
 * Response: { insightId, verdict, status }.
 */
router.post(
  "/ai-insight/verdict",
  UserMiddleware.getUserMiddleware,
  ServerProductRoutes.refuseWhileOff(ProductKey.AIInsights),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps = await getLoggedInProps(req);

      const verdict: string | undefined = req.body["verdict"] as
        | string
        | undefined;

      if (
        verdict !== AIInsightHumanVerdict.Confirmed &&
        verdict !== AIInsightHumanVerdict.Dismissed
      ) {
        throw new BadDataException(
          'verdict must be "Confirmed" or "Dismissed".',
        );
      }

      const insight: AIInsight = await findAccessibleInsight(req, props);

      const result: {
        insightId: ObjectID;
        verdict: AIInsightHumanVerdict;
        status: AIInsightStatus | null;
      } = await AIInsightService.applyHumanVerdict({
        insightId: insight.id!,
        verdict: verdict as AIInsightHumanVerdict,
        byUserId: props.userId!,
      });

      Response.sendJsonObjectResponse(req, res, {
        insightId: result.insightId.toString(),
        verdict: result.verdict,
        status: result.status,
      });
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

/*
 * Marks the insight handled. Resolving implies the finding was real: when
 * no verdict was recorded yet, the service also stamps Confirmed.
 * Body: { insightId }. Response: { insightId, status }.
 */
router.post(
  "/ai-insight/resolve",
  UserMiddleware.getUserMiddleware,
  ServerProductRoutes.refuseWhileOff(ProductKey.AIInsights),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps = await getLoggedInProps(req);

      const insight: AIInsight = await findAccessibleInsight(req, props);

      const result: { insightId: ObjectID; status: AIInsightStatus } =
        await AIInsightService.resolveInsight({
          insightId: insight.id!,
          byUserId: props.userId!,
        });

      Response.sendJsonObjectResponse(req, res, {
        insightId: result.insightId.toString(),
        status: result.status,
      });
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

/*
 * What the AI Insights inbox leads with: the open finding to look at first
 * (with what triage concluded), the service behind the most open findings,
 * and what is new this week (InsightHighlights). Read under the caller's
 * own props, pinned to the project they are in: they hear only about the
 * findings they may read.
 * Body: {}. Response: AIInsightHighlights.
 */
router.post(
  AI_INSIGHT_HIGHLIGHTS_PATH,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps = await getLoggedInProps(req);
      const projectId: ObjectID = CommonAPI.assertTenantScoped(props);

      const highlights: AIInsightHighlights = await InsightHighlights.read({
        projectId,
        props,
      });

      Response.sendJsonObjectResponse(
        req,
        res,
        highlights as unknown as JSONObject,
      );
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

/*
 * Undo a terminal action: puts a Resolved or Dismissed insight back in the
 * open queue and clears the human verdict that closed it. Reopening an
 * already-open insight is a no-op that reports the current status.
 * Body: { insightId }. Response: { insightId, status }.
 */
router.post(
  "/ai-insight/reopen",
  UserMiddleware.getUserMiddleware,
  ServerProductRoutes.refuseWhileOff(ProductKey.AIInsights),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps = await getLoggedInProps(req);

      const insight: AIInsight = await findAccessibleInsight(req, props);

      const result: { insightId: ObjectID; status: AIInsightStatus } =
        await AIInsightService.reopenInsight({
          insightId: insight.id!,
        });

      Response.sendJsonObjectResponse(req, res, {
        insightId: result.insightId.toString(),
        status: result.status,
      });
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

/*
 * Live triage panel data: the insight's triage AIRun + its ordered event
 * trail (capped — see MAX_TRIAGE_RUN_EVENTS on the service). Triage runs
 * are system-authored and hidden by the per-user pin on the generic AIRun
 * CRUD, so after the access check the service reads them as root — the
 * sendLatestInvestigation idiom. An insight without a triage run responds
 * { run: null, events: [] }, not an error.
 * Body: { insightId }. Response: { run, events, hasEarlierEvents }.
 */
router.post(
  "/ai-insight/triage-run",
  UserMiddleware.getUserMiddleware,
  ServerProductRoutes.refuseWhileOff(ProductKey.AIInsights),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps = await getLoggedInProps(req);

      const insight: AIInsight = await findAccessibleInsight(req, props);

      const result: TriageRunWithEvents =
        await AIInsightService.getLatestTriageRunWithEvents({
          insightId: insight.id!,
        });

      const runJson: JSONObject | undefined = result.run
        ? BaseModel.toJSONArray([result.run], AIRun)[0]
        : undefined;

      const eventsJson: JSONArray = BaseModel.toJSONArray(
        result.events,
        AIRunEvent,
      );

      Response.sendJsonObjectResponse(req, res, {
        run: runJson || null,
        events: eventsJson,
        // Whether its first steps were left out (issue #6489).
        hasEarlierEvents: result.hasEarlierEvents,
        /*
         * Try again is offered for a triage that did not finish, to whoever
         * may act on the insight - this route's reader (issue #6438).
         */
        mayTryAgain: Boolean(
          result.run && AIRunStatusHelper.didNotFinish(result.run.status),
        ),
      });
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

/*
 * Try again (issue #6438): triage the insight again after its last triage
 * did not finish (InsightTriage.tryAgain). Who may: whoever may act on the
 * insight - Confirm, Dismiss and Resolve's rule, the insight's read access
 * (Project Owner, Admin and Member). The new run goes through the
 * scanner's gates: the AI switches, an LLM provider, the AI budget, one
 * triage at a time.
 * Body: { insightId }. Response: { runId }, or 400 with what stopped it.
 */
router.post(
  "/ai-insight/triage-try-again",
  UserMiddleware.getUserMiddleware,
  ServerProductRoutes.refuseWhileOff(ProductKey.AIInsights),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps = await getLoggedInProps(req);

      const insight: AIInsight = await findAccessibleInsight(req, props);

      const runId: ObjectID = await InsightTriage.tryAgain({
        insightId: insight.id!,
      });

      Response.sendJsonObjectResponse(req, res, {
        runId: runId.toString(),
      });
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

/*
 * One-click Git revert pull request creation for a non-Kubernetes
 * DeployRegression insight: enforces user read access on the insight and
 * edit/ask permissions + CodeTaskGate on the target repository, and
 * idempotently returns an already-queued revert task if one exists.
 * Body: { insightId, codeRepositoryId? }.
 * Response: { runId, alreadyExisted }.
 */
router.post(
  "/ai-insight/deploy-regression-revert",
  UserMiddleware.getUserMiddleware,
  ServerProductRoutes.refuseWhileOff(ProductKey.AIInsights),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps = await getLoggedInProps(req);
      const projectId: ObjectID = CommonAPI.assertTenantScoped(props);

      const insight: AIInsight = await findAccessibleInsight(req, props);

      const codeRepositoryId: string | undefined = req.body[
        "codeRepositoryId"
      ] as string | undefined;

      const result: DeployRegressionRevertTriggerResult =
        await DeployRegressionResponder.createRevertPullRequestForInsight({
          projectId,
          insightId: insight.id!,
          userId: props.userId!,
          props,
          codeRepositoryId,
        });

      Response.sendJsonObjectResponse(req, res, {
        runId: result.aiRunId.toString(),
        alreadyExisted: result.alreadyExisted,
      });
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

export default router;
