import UserMiddleware from "../Middleware/UserAuthorization";
import MemberOnboardingService, {
  MemberOnboardingCaller,
} from "../Services/MemberOnboardingService";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import CommonAPI from "./CommonAPI";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { JSONObject } from "../../Types/JSON";
import {
  MEMBER_ONBOARDING_COMPLETE_ROUTE,
  MEMBER_ONBOARDING_CONFIG_ROUTE,
  MEMBER_ONBOARDING_DEFER_ROUTE,
  MEMBER_ONBOARDING_EDIT_PERMISSIONS,
  MEMBER_ONBOARDING_ROUTE,
  MemberOnboardingAnswer,
  toMemberOnboardingAnswerJSON,
} from "../../Types/MemberOnboarding/MemberOnboarding";
import ObjectID from "../../Types/ObjectID";

/*
 * GUIDED MEMBER ONBOARDING OVER HTTP (issue #11797).
 *
 * A bare router, as WelcomeChecklistAPI and ProjectProductsAPI are:
 *
 *   - every route needs a signed-in member of the project in the `tenantid`
 *     header (CommonAPI.assertAuthenticatedProjectMember);
 *   - updating project config requires ProjectOwner, ProjectAdmin or
 *     EditProject (or master admin);
 *   - complete and defer touch only the caller's own preference row.
 *
 * Every route answers with the caller's MemberOnboardingAnswer as it stands.
 */
const router: ExpressRouter = Express.getRouter();

async function readCaller(
  req: ExpressRequest,
): Promise<MemberOnboardingCaller> {
  const props: DatabaseCommonInteractionProps =
    await CommonAPI.getDatabaseCommonInteractionProps(req);

  const projectId: ObjectID = CommonAPI.assertAuthenticatedProjectMember(props);

  return {
    projectId: projectId,
    userId: props.userId as ObjectID,
    props: props,
  };
}

async function sendAnswer(
  req: ExpressRequest,
  res: ExpressResponse,
  caller: MemberOnboardingCaller,
): Promise<void> {
  const answer: MemberOnboardingAnswer =
    await MemberOnboardingService.getAnswer(caller);

  return Response.sendJsonObjectResponse(
    req,
    res,
    toMemberOnboardingAnswerJSON(answer),
  );
}

function readBody(req: ExpressRequest): JSONObject {
  const body: unknown = req.body;

  if (!body || typeof body !== "object" || Array.isArray(body)) {
    return {};
  }

  return body as JSONObject;
}

router.get(
  MEMBER_ONBOARDING_ROUTE,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      return await sendAnswer(req, res, await readCaller(req));
    } catch (err) {
      next(err);
    }
  },
);

router.post(
  MEMBER_ONBOARDING_CONFIG_ROUTE,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const caller: MemberOnboardingCaller = await readCaller(req);

      CommonAPI.assertPermittedInProject({
        databaseProps: caller.props,
        allowedPermissions: [...MEMBER_ONBOARDING_EDIT_PERMISSIONS],
        errorMessage:
          "Only a Project Owner, Project Admin, or someone with Edit Project permission can change member onboarding settings.",
      });

      await MemberOnboardingService.updateConfig(caller, readBody(req));

      return await sendAnswer(req, res, caller);
    } catch (err) {
      next(err);
    }
  },
);

router.post(
  MEMBER_ONBOARDING_COMPLETE_ROUTE,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const caller: MemberOnboardingCaller = await readCaller(req);

      await MemberOnboardingService.markCompleted(caller);

      return await sendAnswer(req, res, caller);
    } catch (err) {
      next(err);
    }
  },
);

router.post(
  MEMBER_ONBOARDING_DEFER_ROUTE,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const caller: MemberOnboardingCaller = await readCaller(req);

      await MemberOnboardingService.markDeferred(caller);

      return await sendAnswer(req, res, caller);
    } catch (err) {
      next(err);
    }
  },
);

export default router;
