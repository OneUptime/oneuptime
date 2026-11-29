import AuthenticationEmail from "../Utils/AuthenticationEmail";
import IdentityProviderSignOut from "../Utils/IdentityProviderSignOut";
import {
  SsoInviteScreen,
  SsoInviteScreenKind,
  getSsoInviteScreen,
  toSsoInviteViewVariables,
} from "../Utils/SsoInviteScreen";
import {
  SSO_INVITE_SCREEN_TITLE,
  SSO_NO_PROJECT_SCREEN_TITLE,
} from "Common/Types/HelpAndSupport/HelpAndSupport";
import SignInAgain from "../Utils/SignInAgain";
import OIDCUtil, { OidcCallbackResult } from "../Utils/OIDC";
import OidcEmailVerificationGate from "../Utils/OidcEmailVerificationGate";
import {
  clearMobileSsoIntentCookie,
  isMobileSsoRequest,
  readMobileSsoFlowId,
  respondToMobileSsoFailure,
  respondToMobileSsoSuccess,
  startMobileSsoHandOff,
} from "../Utils/MobileSso";
import SsoTeamMembership, {
  SsoTeamMembershipOutcome,
} from "../Utils/SsoTeamMembership";
import { DashboardRoute } from "Common/ServiceRoute";
import Hostname from "Common/Types/API/Hostname";
import Protocol from "Common/Types/API/Protocol";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import BadRequestException from "Common/Types/Exception/BadRequestException";
import Exception from "Common/Types/Exception/Exception";
import ExceptionMessages from "Common/Types/Exception/ExceptionMessages";
import ServerException from "Common/Types/Exception/ServerException";
import ObjectID from "Common/Types/ObjectID";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import PositiveNumber from "Common/Types/PositiveNumber";
import SsoProviderType from "Common/Types/SSO/SsoProviderType";
import {
  SessionSignInAgain,
  SignInMethod,
} from "Common/Types/UserSession/SessionSignIn";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import { SignInFailureReason } from "Common/Types/AuditLog/AuditLogSignInFailure";
import FailedSignInAuditLog from "Common/Server/Utils/AuditLog/FailedSignInAuditLog";
import RequestOriginUtil from "Common/Server/Utils/RequestOrigin/RequestOriginUtil";
import DatabaseConfig from "Common/Server/DatabaseConfig";
import { Host, HttpProtocol } from "Common/Server/EnvironmentConfig";
import AccessTokenService from "Common/Server/Services/AccessTokenService";
import GlobalOIDCService from "Common/Server/Services/GlobalOidcService";
import GlobalOIDCProjectService from "Common/Server/Services/GlobalOidcProjectService";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import UserService from "Common/Server/Services/UserService";
import UserSessionService, {
  SessionMetadata,
} from "Common/Server/Services/UserSessionService";
import CookieUtil from "Common/Server/Utils/Cookie";
import { getSessionCookieFields } from "Common/Server/Utils/SessionCookieFields";
import JSONWebToken from "Common/Server/Utils/JsonWebToken";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
  extractDeviceInfo,
  getClientIp,
  headerValueToString,
} from "Common/Server/Utils/Express";
import logger, {
  getLogAttributesFromRequest,
  type RequestLike,
} from "Common/Server/Utils/Logger";
import Response from "Common/Server/Utils/Response";
import GlobalOIDC from "Common/Models/DatabaseModels/GlobalOidc";
import GlobalOIDCProject from "Common/Models/DatabaseModels/GlobalOidcProject";
import User from "Common/Models/DatabaseModels/User";
import { Client } from "openid-client";

const router: ExpressRouter = Express.getRouter();

const OIDC_STATE_COOKIE_TTL_SECONDS: number = 10 * 60;

const MESSAGE_VIEW: string =
  "/usr/src/app/FeatureSet/Identity/Views/Message.ejs";

const getGlobalOidcStateCookieName: (globalOidcId: ObjectID) => string = (
  globalOidcId: ObjectID,
): string => {
  return `global-oidc-state-${globalOidcId.toString()}`;
};

/*
 * Instance-wide OIDC sign-in (Global OIDC), served by core in every edition.
 * The redirect URI (/identity/global-oidc-callback/:globalOidcId) is pasted
 * into the identity provider, so no path below may ever change:
 * Tests/FeatureSet/Identity/SsoRoutePathsUnchanged.test.ts pins them.
 */

/*
 * Service-provider initiated discovery: returns enabled Global OIDC providers
 * for the Accounts login page.
 */
router.get(
  "/global-oidc/service-provider-login",
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const globalOidcList: Array<GlobalOIDC> = await GlobalOIDCService.findBy({
        query: { isEnabled: true },
        select: { _id: true, name: true, description: true },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: { isRoot: true },
      });

      return Response.sendEntityArrayResponse(
        req,
        res,
        globalOidcList,
        new PositiveNumber(globalOidcList.length),
        GlobalOIDC,
      );
    } catch (err) {
      logger.error(err, getLogAttributesFromRequest(req as RequestLike));
      if (err instanceof Exception) {
        return next(err);
      }
      return next(new ServerException());
    }
  },
);

router.get(
  "/global-oidc/:globalOidcId",
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      if (!req.params["globalOidcId"]) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadRequestException("Global OIDC ID not found"),
        );
      }

      const globalOidc: GlobalOIDC | null = await GlobalOIDCService.findOneBy({
        query: {
          _id: req.params["globalOidcId"],
          isEnabled: true,
        },
        select: {
          _id: true,
          discoveryURL: true,
          clientId: true,
          clientSecret: true,
          scopes: true,
        },
        props: { isRoot: true },
      });

      if (!globalOidc) {
        if (!SignInAgain.isRequested(req)) {
          return Response.sendErrorResponse(
            req,
            res,
            new BadRequestException("Global OIDC Config not found"),
          );
        }

        // A Sign In Again through a provider since gone: the sign-in page.
        return await SignInAgain.sendToSignInPage(req, res);
      }

      if (!globalOidc.discoveryURL) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadRequestException("Discovery URL not configured"),
        );
      }

      if (!globalOidc.clientId || !globalOidc.clientSecret) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadRequestException("OIDC client credentials not configured"),
        );
      }

      const isMobileRequest: boolean = isMobileSsoRequest({
        req,
        providerId: globalOidc.id!,
      });

      /*
       * The mobile flag normally travels inside the signed state cookie. That
       * cookie is also the thing most likely to be MISSING when the callback
       * fails (expired login, cookie dropped by the browser), and in exactly
       * that case the error would be rendered as a web page the app cannot
       * read. A separate intent cookie survives independently and keeps the
       * failure routable back to the app.
       */
      let mobileFlowId: string | null = null;

      if (isMobileRequest) {
        /*
         * The app's state and PKCE challenge, kept for the round trip
         * (#9989): its flow rides in the signed state cookie below, and in
         * the intent cookie.
         */
        const handOff: { flowId: string | null } | null =
          await startMobileSsoHandOff({
            req,
            res,
            providerId: globalOidc.id!,
            rememberInCookie: true,
          });

        if (!handOff) {
          return;
        }

        mobileFlowId = handOff.flowId;
      }

      const redirectUri: URL = URL.fromString(
        `${HttpProtocol}${Host}/identity/global-oidc-callback/${globalOidc.id?.toString()}`,
      );

      const client: Client = await OIDCUtil.createClient({
        discoveryURL: globalOidc.discoveryURL,
        clientId: globalOidc.clientId,
        clientSecret: globalOidc.clientSecret,
        redirectUri: redirectUri,
        scopes: globalOidc.scopes || "openid email profile",
      });

      const state: string = OIDCUtil.generateState();
      const nonce: string = OIDCUtil.generateNonce();
      const codeVerifier: string = OIDCUtil.generateCodeVerifier();
      const codeChallenge: string =
        OIDCUtil.generateCodeChallenge(codeVerifier);

      /*
       * Sign In Again (#10217): the provider is asked to authenticate the
       * person again, and the signed state keeps when they were sent, for
       * the callback to hold the ID token's auth_time to (Utils/SignInAgain).
       * Never for the mobile app, which has no prompt.
       */
      const isSignInAgain: boolean =
        SignInAgain.isRequested(req) && !isMobileRequest;

      const stateCookieToken: string = JSONWebToken.signJsonPayload(
        {
          state,
          nonce,
          codeVerifier,
          isMobile: isMobileRequest,
          // The mobile app's hand-off (#9989): null for any other sign-in.
          mobileFlowId: mobileFlowId,
          // When Sign In Again sent the person (SIGN_IN_AGAIN_STATE_FIELD), or null.
          signInAgainRequestedAt: isSignInAgain
            ? OneUptimeDate.getCurrentDate().getTime()
            : null,
        },
        OIDC_STATE_COOKIE_TTL_SECONDS,
      );

      CookieUtil.setCookie(
        res,
        getGlobalOidcStateCookieName(globalOidc.id!),
        stateCookieToken,
        {
          maxAge: OIDC_STATE_COOKIE_TTL_SECONDS * 1000,
          httpOnly: true,
        },
      );

      const authorizationUrl: URL = OIDCUtil.generateAuthorizationUrl({
        client,
        scopes: globalOidc.scopes || "openid email profile",
        state,
        nonce,
        codeChallenge,
        isSignInAgain: isSignInAgain,
      });

      return Response.redirect(req, res, authorizationUrl);
    } catch (err) {
      logger.error(err, getLogAttributesFromRequest(req as RequestLike));
      if (err instanceof Exception) {
        return next(err);
      }
      return next(new ServerException());
    }
  },
);

router.get(
  "/global-oidc-callback/:globalOidcId",
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      await handleGlobalOidcCallback(req, res);
    } catch (err) {
      return next(err);
    }
  },
);

type HandleGlobalOidcCallbackFunction = (
  req: ExpressRequest,
  res: ExpressResponse,
) => Promise<void>;

const handleGlobalOidcCallback: HandleGlobalOidcCallbackFunction = async (
  req: ExpressRequest,
  res: ExpressResponse,
): Promise<void> => {
  try {
    if (!req.params["globalOidcId"]) {
      if (
        respondToMobileSsoFailure({
          res,
          isMobileRequest: isMobileSsoRequest({ req }),
          error: "sso_failed",
          errorDescription: "This sign-in link is missing its provider.",
        })
      ) {
        return;
      }

      return Response.sendErrorResponse(
        req,
        res,
        new BadRequestException("Global OIDC ID not found"),
      );
    }

    const globalOidcId: ObjectID = new ObjectID(req.params["globalOidcId"]);

    /*
     * The authoritative mobile flag lives in the signed state cookie below.
     * This one is the fallback for the case where that cookie is gone - which
     * is precisely when the login is failing and the app most needs to be
     * told why, rather than being shown a web page it cannot parse.
     */
    let isMobileRequest: boolean = isMobileSsoRequest({
      req,
      providerId: globalOidcId,
    });

    const stateCookieName: string = getGlobalOidcStateCookieName(globalOidcId);
    const stateCookieValue: string | undefined =
      CookieUtil.getCookieFromExpressRequest(req, stateCookieName);

    if (!stateCookieValue) {
      if (
        respondToMobileSsoFailure({
          res,
          isMobileRequest,
          error: "login_session_expired",
          errorDescription:
            "Your sign-in session expired. Please try signing in again.",
        })
      ) {
        return;
      }

      return Response.sendErrorResponse(
        req,
        res,
        new BadRequestException(
          "OIDC login session expired. Please try signing in again.",
        ),
      );
    }

    let storedState: string;
    let storedNonce: string;
    let storedCodeVerifier: string;
    // The mobile app's hand-off (#9989): the signed cookie's, or the intent's.
    let mobileFlowId: string | null = null;
    // When Sign In Again sent the person to the provider (#10217), or null.
    let signInAgainRequestedAt: Date | null = null;

    try {
      const decoded: Record<string, unknown> = JSONWebToken.decodeJsonPayload(
        stateCookieValue,
      ) as unknown as Record<string, unknown>;

      signInAgainRequestedAt = SignInAgain.readStateRequestedAt(
        decoded as JSONObject,
        OneUptimeDate.getCurrentDate(),
      );

      storedState = decoded["state"] as string;
      storedNonce = decoded["nonce"] as string;
      storedCodeVerifier = decoded["codeVerifier"] as string;
      isMobileRequest = isMobileRequest || Boolean(decoded["isMobile"]);
      mobileFlowId = isMobileRequest
        ? readMobileSsoFlowId({
            req,
            providerId: globalOidcId,
            carried: decoded["mobileFlowId"],
          })
        : null;
    } catch {
      if (
        respondToMobileSsoFailure({
          res,
          isMobileRequest,
          error: "login_session_invalid",
          errorDescription:
            "Your sign-in session is no longer valid. Please try signing in again.",
        })
      ) {
        return;
      }

      return Response.sendErrorResponse(
        req,
        res,
        new BadRequestException(
          "OIDC login session is invalid. Please try signing in again.",
        ),
      );
    }

    CookieUtil.removeCookie(res, stateCookieName);
    clearMobileSsoIntentCookie(res, globalOidcId);

    /*
     * An identity provider reports a refusal (consent denied, account
     * disabled) by redirecting back with `error` rather than `code`. Handling
     * it here means the user sees what their IdP actually said, instead of it
     * being fed into the token exchange and re-emerging as a generic failure.
     */
    const oidcError: unknown = req.query["error"];

    if (typeof oidcError === "string" && oidcError) {
      const oidcErrorDescription: unknown = req.query["error_description"];

      if (
        respondToMobileSsoFailure({
          res,
          isMobileRequest,
          error: oidcError,
          errorDescription:
            typeof oidcErrorDescription === "string" && oidcErrorDescription
              ? oidcErrorDescription
              : "Your identity provider declined the sign-in request.",
        })
      ) {
        return;
      }

      return Response.render(req, res, MESSAGE_VIEW, {
        title: "Sign in was declined.",
        message:
          typeof oidcErrorDescription === "string" && oidcErrorDescription
            ? oidcErrorDescription
            : "Your identity provider declined the sign-in request. Please try again or contact your administrator.",
      });
    }

    const globalOidc: GlobalOIDC | null = await GlobalOIDCService.findOneBy({
      query: {
        _id: globalOidcId.toString(),
        isEnabled: true,
      },
      select: {
        // The audit log's sign-in entry names the provider (SessionSignIn).
        name: true,
        discoveryURL: true,
        issuerURL: true,
        clientId: true,
        clientSecret: true,
        scopes: true,
        emailClaimName: true,
        nameClaimName: true,
        disableSignUpWithSso: true,
        restrictToAttachedProjects: true,
        // Whether the session keeps what a sign-out at the provider needs.
        signOutOfIdentityProvider: true,
      },
      props: { isRoot: true },
    });

    if (!globalOidc) {
      if (
        respondToMobileSsoFailure({
          res,
          isMobileRequest,
          error: "provider_unavailable",
          errorDescription:
            "This SSO provider is no longer available. Please contact your administrator.",
        })
      ) {
        return;
      }

      return Response.sendErrorResponse(
        req,
        res,
        new BadRequestException("Global OIDC Config not found"),
      );
    }

    if (
      !globalOidc.discoveryURL ||
      !globalOidc.issuerURL ||
      !globalOidc.clientId ||
      !globalOidc.clientSecret
    ) {
      if (
        respondToMobileSsoFailure({
          res,
          isMobileRequest,
          error: "provider_misconfigured",
          errorDescription:
            "This SSO provider is not fully configured. Please contact your administrator.",
        })
      ) {
        return;
      }

      return Response.sendErrorResponse(
        req,
        res,
        new BadRequestException("Global OIDC Config is incomplete"),
      );
    }

    const redirectUri: URL = URL.fromString(
      `${HttpProtocol}${Host}/identity/global-oidc-callback/${globalOidcId.toString()}`,
    );

    const client: Client = await OIDCUtil.createClient({
      discoveryURL: globalOidc.discoveryURL,
      clientId: globalOidc.clientId,
      clientSecret: globalOidc.clientSecret,
      redirectUri: redirectUri,
      scopes: globalOidc.scopes || "openid email profile",
    });

    const callbackParams: Record<string, string> = {};
    for (const [key, value] of Object.entries(req.query)) {
      if (typeof value === "string") {
        callbackParams[key] = value;
      }
    }

    let result: OidcCallbackResult;
    try {
      result = await OIDCUtil.exchangeCodeAndValidate({
        client,
        redirectUri,
        expectedIssuer: globalOidc.issuerURL,
        expectedNonce: storedNonce,
        expectedState: storedState,
        codeVerifier: storedCodeVerifier,
        callbackParams,
        emailClaimName: globalOidc.emailClaimName || "email",
        nameClaimName: globalOidc.nameClaimName || "name",
      });
    } catch (err: unknown) {
      logger.error(err, getLogAttributesFromRequest(req as RequestLike));

      if (
        respondToMobileSsoFailure({
          res,
          isMobileRequest,
          error: "token_exchange_failed",
          errorDescription:
            "We could not complete the exchange with your identity provider. Please try again.",
        })
      ) {
        return;
      }

      if (err instanceof Exception) {
        return Response.sendErrorResponse(req, res, err);
      }
      return Response.sendErrorResponse(
        req,
        res,
        new BadRequestException(
          "OIDC token exchange or validation failed. Please contact your administrator.",
        ),
      );
    }

    /*
     * An address the provider says it has not verified signs nobody in -
     * not the account that has it, a master admin's included, and not a new
     * one - before any account is read, made, provisioned or emailed
     * (GHSA-8gwc-w386-fh6w, ../Utils/OidcEmailVerification).
     */
    if (
      await OidcEmailVerificationGate.refuseUnverifiedAddress({
        req,
        res,
        isMobileRequest,
        identity: result,
        provider: `Global OIDC provider ${globalOidcId.toString()}`,
        signIn: {
          method: SignInMethod.OpenIdConnect,
          ssoProviderName: globalOidc.name,
        },
      })
    ) {
      return;
    }

    // Resolve attached projects. No attachment => "default-all" mode.
    const attachments: Array<GlobalOIDCProject> =
      await GlobalOIDCProjectService.findBy({
        query: { globalOidcId: globalOidcId, isEnabled: true },
        select: { projectId: true, teams: { _id: true } },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: { isRoot: true },
      });

    const isDefaultAllMode: boolean = attachments.length === 0;
    const isSignUpDisabled: boolean =
      Boolean(globalOidc.disableSignUpWithSso) || isDefaultAllMode;

    let alreadySavedUser: User | null = await UserService.findOneBy({
      query: { email: result.email },
      select: {
        _id: true,
        name: true,
        email: true,
        isMasterAdmin: true,
        isEmailVerified: true,
        isBlocked: true,
        profilePictureId: true,
        timezone: true,
        clockFormat: true,
      },
      props: { isRoot: true },
    });

    let isNewUser: boolean = false;

    if (!alreadySavedUser) {
      if (isSignUpDisabled) {
        /*
         * Whom to ask for an invitation: the server's own words, where a
         * master admin wrote them (Settings > Help and Support), or the
         * sentence it always said.
         */
        const inviteScreen: SsoInviteScreen = await getSsoInviteScreen(
          SsoInviteScreenKind.InvitationRequired,
        );

        if (
          respondToMobileSsoFailure({
            res,
            isMobileRequest,
            error: "invitation_required",
            errorDescription: inviteScreen.message,
          })
        ) {
          return;
        }

        return Response.render(
          req,
          res,
          MESSAGE_VIEW,
          toSsoInviteViewVariables(
            SSO_INVITE_SCREEN_TITLE,
            inviteScreen,
          ) as unknown as JSONObject,
        );
      }

      alreadySavedUser = await UserService.createByEmail({
        email: result.email,
        name: result.name || undefined,
        isEmailVerified: true,
        generateRandomPassword: true,
        props: { isRoot: true },
      });
      isNewUser = true;
    }

    const account: User = alreadySavedUser;

    /*
     * A sign-in the provider vouched for that OneUptime refuses, for the
     * audit log of every project the account's person is a member of
     * (issue #6788), after the answer (FailedSignInAuditLog). The server's
     * own provider: every project's entry names it.
     */
    const recordRefusedSignIn: (reason: SignInFailureReason) => void = (
      reason: SignInFailureReason,
    ): void => {
      FailedSignInAuditLog.record({
        req: req,
        userId: account.id!,
        reason: reason,
        signIn: {
          method: SignInMethod.OpenIdConnect,
          ssoProviderName: globalOidc.name,
        },
      });
    };

    /*
     * Blocked by a master admin. The identity provider vouching for the user
     * does not lift that, so nothing is provisioned and no session is issued.
     */
    if (alreadySavedUser.isBlocked) {
      recordRefusedSignIn(SignInFailureReason.AccountBlocked);

      if (
        respondToMobileSsoFailure({
          res,
          isMobileRequest,
          error: "account_blocked",
          errorDescription: ExceptionMessages.UserBlocked,
        })
      ) {
        return;
      }

      return Response.render(req, res, MESSAGE_VIEW, {
        title: "Account blocked.",
        message: ExceptionMessages.UserBlocked,
      });
    }

    if (!alreadySavedUser.isEmailVerified && !isNewUser) {
      recordRefusedSignIn(SignInFailureReason.EmailNotVerified);

      await AuthenticationEmail.sendVerificationEmail(alreadySavedUser!);

      if (
        respondToMobileSsoFailure({
          res,
          isMobileRequest,
          error: "email_not_verified",
          errorDescription:
            "Your email is not verified. We have sent you a verification link - please check your inbox, and your spam folder.",
        })
      ) {
        return;
      }

      return Response.render(req, res, MESSAGE_VIEW, {
        title: "Email not verified.",
        message:
          "Email is not verified. We have sent you an email with the verification link. Please do not forget to check spam.",
      });
    }

    if (!isDefaultAllMode) {
      for (const attachment of attachments) {
        if (!attachment.projectId) {
          continue;
        }

        if (!attachment.teams || attachment.teams.length === 0) {
          continue;
        }

        const teamMemberCount: PositiveNumber = await TeamMemberService.countBy(
          {
            query: {
              projectId: attachment.projectId,
              userId: alreadySavedUser!.id!,
            },
            props: { isRoot: true },
          },
        );

        if (teamMemberCount.toNumber() > 0) {
          continue;
        }

        /*
         * They take a seat in each project like anyone invited. A project
         * with no room for one more person adds them nowhere, and is left
         * out: they still sign in to every other project, and join this one
         * on a later sign-in once it has room.
         */
        if (
          (await SsoTeamMembership.addToTeams({
            projectId: attachment.projectId,
            userId: alreadySavedUser!.id!,
            teams: attachment.teams,
          })) === SsoTeamMembershipOutcome.NoRoom
        ) {
          logger.info(
            `Global OIDC did not add ${result.email.toString()} to project ${attachment.projectId.toString()}: it has no room for another person.`,
            getLogAttributesFromRequest(req as RequestLike),
          );
        }
      }
    }

    alreadySavedUser.email = result.email;

    await AccessTokenService.refreshUserAllPermissions(alreadySavedUser.id!);

    /*
     * A Global OIDC session is only useful if the user belongs to at least one
     * project (access is still gated per-project by team membership). In
     * default-all mode there is no JIT provisioning, so a brand-new member of
     * nothing is sent back with a clear message instead of an empty session.
     */
    const memberProjectCount: PositiveNumber = await TeamMemberService.countBy({
      query: { userId: alreadySavedUser.id! },
      props: { isRoot: true },
    });

    /*
     * When the admin has restricted this provider to its attached projects,
     * the session it is about to mint only authorizes those projects. Check
     * the user actually belongs to one of them BEFORE minting, otherwise the
     * login reports success and then every request is refused, with
     * re-authenticating producing an identical token - a dead end with no way
     * out from inside the product.
     */
    if (globalOidc.restrictToAttachedProjects && !isDefaultAllMode) {
      const governedProjectIds: Array<ObjectID> = attachments
        .filter((attachment: GlobalOIDCProject) => {
          return Boolean(attachment.projectId);
        })
        .map((attachment: GlobalOIDCProject) => {
          return attachment.projectId!;
        });

      const governedMembershipCount: PositiveNumber =
        governedProjectIds.length === 0
          ? new PositiveNumber(0)
          : await TeamMemberService.countBy({
              query: {
                userId: alreadySavedUser.id!,
                projectId: QueryHelper.any(governedProjectIds),
              },
              props: { isRoot: true },
            });

      if (governedMembershipCount.toNumber() === 0) {
        if (
          respondToMobileSsoFailure({
            res,
            isMobileRequest,
            error: "no_project_access",
            errorDescription:
              "This SSO provider does not grant access to any project you are a member of. Please contact your administrator.",
          })
        ) {
          return;
        }

        return Response.render(req, res, MESSAGE_VIEW, {
          title: "No project access.",
          message:
            "This SSO provider does not grant access to any project you are a member of. Please contact your administrator.",
        });
      }
    }

    if (memberProjectCount.toNumber() === 0) {
      // A member of no project needs an invitation too: the same words.
      const noProjectScreen: SsoInviteScreen = await getSsoInviteScreen(
        SsoInviteScreenKind.NoProject,
      );

      if (
        respondToMobileSsoFailure({
          res,
          isMobileRequest,
          error: "no_project_access",
          errorDescription: noProjectScreen.message,
        })
      ) {
        return;
      }

      return Response.render(
        req,
        res,
        MESSAGE_VIEW,
        toSsoInviteViewVariables(
          SSO_NO_PROJECT_SCREEN_TITLE,
          noProjectScreen,
        ) as unknown as JSONObject,
      );
    }

    /*
     * A sign-in Sign In Again started (#10217): it confirms the session only
     * when the ID token says the person authenticated at or after the moment
     * they were sent to the provider (Utils/SignInAgain).
     */
    const signInAgain: SessionSignInAgain | undefined = SignInAgain.judge({
      requestedAt: signInAgainRequestedAt,
      authenticatedAt: SignInAgain.readAuthTime(result.rawClaims),
      now: OneUptimeDate.getCurrentDate(),
    });

    SignInAgain.logOutcome({
      outcome: signInAgain,
      providerKind: "Global OpenID Connect provider",
      providerId: globalOidcId,
    });

    const sessionMetadata: SessionMetadata =
      await UserSessionService.createSession({
        userId: alreadySavedUser.id!,
        isGlobalLogin: false,
        ipAddress: getClientIp(req),
        userAgent: headerValueToString(req.headers["user-agent"]),
        ...extractDeviceInfo(req),
        additionalInfo: { globalOidcId: globalOidcId.toString() },
        requestOrigin: RequestOriginUtil.fromRequest(req),
        // The server's own provider: every project's audit log names it.
        signIn: {
          method: SignInMethod.OpenIdConnect,
          ssoProviderName: globalOidc.name,
          ssoProviderId: globalOidcId,
          signInAgain: signInAgain,
        },
        /*
         * With "Sign out of the identity provider too" on, a browser's
         * sign-out ends the provider's session as well: what that takes is
         * kept with this session, server-side, its ID token encrypted.
         */
        identityProviderSignOut: IdentityProviderSignOut.forSignIn({
          signOutOfIdentityProvider: globalOidc.signOutOfIdentityProvider,
          isMobileRequest: isMobileRequest,
          providerType: SsoProviderType.GlobalOIDC,
          providerId: globalOidcId,
          getEndSessionEndpoint: (): string | null => {
            return OIDCUtil.getEndSessionEndpoint(client);
          },
          idToken: result.idToken,
        }),
      });

    /*
     * One Global OIDC token (not bound to a project) satisfies SSO enforcement
     * for every project this user belongs to, now and in the future. This
     * replaces the previous per-project cookie fan-out (and its header-size
     * cap), and means projects created after login no longer require re-login.
     */
    const globalSsoToken: string = CookieUtil.getGlobalSSOToken({
      user: alreadySavedUser,
      ssoProviderId: globalOidcId,
      ssoProviderType: SsoProviderType.GlobalOIDC,
      expiresInSeconds: sessionMetadata.ssoSignInExpiresInSeconds,
    });

    if (isMobileRequest) {
      const accessToken: string = JSONWebToken.signUserLoginToken({
        tokenData: {
          userId: alreadySavedUser.id!,
          email: alreadySavedUser.email!,
          name: alreadySavedUser.name!,
          timezone: alreadySavedUser.timezone || null,
          isMasterAdmin: alreadySavedUser.isMasterAdmin!,
          isGlobalLogin: false,
          sessionId: sessionMetadata.session.id!,
          signedInAt: sessionMetadata.signedInAt,
          lastActiveAt: sessionMetadata.lastActiveAt,
        },
        expiresInSeconds: sessionMetadata.accessTokenExpiresInSeconds,
      });

      logger.info(
        "User logged in with Global OIDC (mobile): " + result.email.toString(),
        getLogAttributesFromRequest(req as RequestLike),
      );

      /*
       * Handed back through the shared helper so the SAML and OIDC routers
       * cannot drift apart on what the mobile app reads: a one-time code it
       * redeems with its PKCE verifier, or - for an app from before #9989 -
       * the deep link that carries the session. The single global SSO token
       * is handed back as `globalSsoToken`; the app replays it on every
       * request as the `x-global-sso-token` header.
       */
      return respondToMobileSsoSuccess({
        res,
        flowId: mobileFlowId,
        signIn: {
          accessToken,
          refreshToken: sessionMetadata.refreshToken,
          refreshTokenExpiresAt: sessionMetadata.refreshTokenExpiresAt,
          userId: alreadySavedUser.id!.toString(),
          email: alreadySavedUser.email!.toString(),
          name: alreadySavedUser.name?.toString() || "",
          isMasterAdmin: Boolean(alreadySavedUser.isMasterAdmin),
          globalSsoToken,
        },
      });
    }

    // Web: mint the standard user cookie + the single global SSO cookie.
    CookieUtil.setGlobalSSOCookie({
      user: alreadySavedUser,
      expressResponse: res,
      ssoProviderId: globalOidcId,
      ssoProviderType: SsoProviderType.GlobalOIDC,
      expiresInSeconds: sessionMetadata.ssoSignInExpiresInSeconds,
    });

    CookieUtil.setUserCookie({
      expressResponse: res,
      user: alreadySavedUser,
      isGlobalLogin: false,
      ...getSessionCookieFields(sessionMetadata),
    });

    const host: Hostname = await DatabaseConfig.getHost();
    const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

    logger.info(
      "User logged in with Global OIDC: " + result.email.toString(),
      getLogAttributesFromRequest(req as RequestLike),
    );

    return Response.redirect(
      req,
      res,
      new URL(httpProtocol, host, new Route(DashboardRoute.toString())),
    );
  } catch (err) {
    logger.error(err, getLogAttributesFromRequest(req as RequestLike));

    /*
     * Last resort. An unexpected server error must still leave the mobile
     * browser on the deep link, otherwise the app waits out the auth session
     * and reports a cancellation the user cannot act on.
     */
    if (
      respondToMobileSsoFailure({
        res,
        isMobileRequest: isMobileSsoRequest({ req }),
        error: "sso_failed",
        errorDescription:
          "Something went wrong while signing you in. Please try again.",
      })
    ) {
      return;
    }

    Response.sendErrorResponse(req, res, err as Exception);
  }
};

export default router;
