import BadRequestException from "Common/Types/Exception/BadRequestException";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import { MOBILE_SSO_HAND_OFF_SUPPORTED_FIELD } from "Common/Types/SSO/MobileSsoHandOff";
import {
  ProjectSignInMethods,
  SignInMethods,
  SsoSignInProvider,
} from "Common/Types/SSO/SignInMethods";
import {
  GoogleSignInClientId,
  GoogleSignInClientSecret,
  MicrosoftSignInClientId,
  MicrosoftSignInClientSecret,
} from "Common/Server/EnvironmentConfig";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import SsoSignInMethods from "Common/Server/Utils/SsoSignInMethods";

/*
 * How this server signs people in, for its sign-in pages - asked before
 * anyone is signed in, so served to anyone (Common/Types/SSO/SignInMethods):
 *
 *   GET /identity/sign-in-methods
 *       Whether the whole server requires single sign-on, its instance-wide
 *       providers that are on, and - while it requires SSO - whether any
 *       project has a provider of its own. The Accounts pages offer only SSO
 *       while it is required. And whether the sign-in page offers sign-in
 *       links emailed to the account (Types/Accounts/MagicLink).
 *
 *   GET /identity/project-sign-in-methods/:projectId
 *       The providers that sign people in to one project: its own, and the
 *       instance-wide ones that reach it, or only the one it requires. The
 *       page a project that requires SSO sends people to lists them.
 *
 * Neither says more than the sign-in pages draw: kinds, ids, names and
 * descriptions of providers, never their settings. Never cached by the
 * browser or a proxy: turning a requirement or a provider on or off shows on
 * the next visit.
 */

const router: ExpressRouter = Express.getRouter();

// What a sign-in page is told of a provider, and nothing else.
const toJson: (provider: SsoSignInProvider) => JSONObject = (
  provider: SsoSignInProvider,
): JSONObject => {
  return {
    type: provider.type,
    id: provider.id,
    name: provider.name,
    description: provider.description,
  };
};

router.get(
  "/sign-in-methods",
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      Response.setNoCacheHeaders(res);

      const methods: SignInMethods = await SsoSignInMethods.getSignInMethods();

      return Response.sendJsonObjectResponse(req, res, {
        isSsoRequired: methods.isSsoRequired,
        ssoProviders: methods.ssoProviders.map(toJson),
        hasProjectSsoProviders: methods.hasProjectSsoProviders,
        isMagicLinkLoginEnabled: methods.isMagicLinkLoginEnabled,
        isGoogleSignInEnabled: Boolean(
          GoogleSignInClientId && GoogleSignInClientSecret,
        ),
        isMicrosoftSignInEnabled: Boolean(
          MicrosoftSignInClientId && MicrosoftSignInClientSecret,
        ),
        /*
         * An SSO sign-in the mobile app starts with a state and a PKCE
         * challenge is handed back as a one-time code, never as tokens
         * (#9989, Types/SSO/MobileSsoHandOff). The app reads this before it
         * takes a deep link that carries tokens: from this server, such a
         * link is not the server's.
         */
        [MOBILE_SSO_HAND_OFF_SUPPORTED_FIELD]: true,
      });
    } catch (err) {
      return next(err);
    }
  },
);

router.get(
  "/project-sign-in-methods/:projectId",
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      Response.setNoCacheHeaders(res);

      const projectIdValue: unknown = req.params["projectId"];

      /*
       * The route turns a malformed id away on its own terms, as the SSO
       * routes beside it do: { message } with a 400. Express's error handler
       * would answer { error } instead, the shape of a failure, not of a
       * refusal.
       */
      if (
        typeof projectIdValue !== "string" ||
        !ObjectID.isValidUUID(projectIdValue)
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadRequestException("Invalid project id."),
        );
      }

      const methods: ProjectSignInMethods =
        await SsoSignInMethods.getProjectSignInMethods(
          new ObjectID(projectIdValue),
        );

      return Response.sendJsonObjectResponse(req, res, {
        ssoProviders: methods.ssoProviders.map(toJson),
      });
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
