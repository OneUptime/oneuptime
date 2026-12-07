import EnterpriseEdition from "../Enterprise/EnterpriseEdition";
import AccessTokenService from "../Services/AccessTokenService";
import GlobalConfigService from "../Services/GlobalConfigService";
import ProjectService from "../Services/ProjectService";
import TeamMemberService from "../Services/TeamMemberService";
import UserService from "../Services/UserService";
import UserSessionService from "../Services/UserSessionService";
import CookieUtil from "../Utils/Cookie";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  OneUptimeRequest,
} from "../Utils/Express";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import JSONWebToken from "../Utils/JsonWebToken";
import logger, { getLogAttributesFromRequest } from "../Utils/Logger";
import Response from "../Utils/Response";
import McpDelegationAuthorization from "./McpDelegationAuthorization";
import ProjectMiddleware from "./ProjectAuthorization";
import MultiTenantQuery from "../Utils/MultiTenantQuery";
import BadDataException from "../../Types/Exception/BadDataException";
import SpanUtil from "../Utils/Telemetry/SpanUtil";
import Dictionary from "../../Types/Dictionary";
import Exception from "../../Types/Exception/Exception";
import ExceptionMessages from "../../Types/Exception/ExceptionMessages";
import NotAuthenticatedException from "../../Types/Exception/NotAuthenticatedException";
import ProjectBlockedException from "../../Types/Exception/ProjectBlockedException";
import ProjectGoneException from "../../Types/Exception/ProjectGoneException";
import SsoAuthorizationException from "../../Types/Exception/SsoAuthorizationException";
import TenantNotFoundException from "../../Types/Exception/TenantNotFoundException";
import JSONWebTokenData from "../../Types/JsonWebTokenData";
import JsonWebTokenPurpose from "../../Types/JsonWebTokenPurpose";
import ObjectID from "../../Types/ObjectID";
import SsoProviderType from "../../Types/SSO/SsoProviderType";
import GlobalSsoService from "../Services/GlobalSsoService";
import { GlobalProviderTrust } from "../Utils/GlobalSsoAuthorization";
import GlobalOidcService from "../Services/GlobalOidcService";
import GlobalSsoProjectService from "../Services/GlobalSsoProjectService";
import GlobalOidcProjectService from "../Services/GlobalOidcProjectService";
import ProjectOidcService from "../Services/ProjectOidcService";
import ProjectSsoService from "../Services/ProjectSsoService";
import ProjectSsoProviderStanding, {
  ProjectSsoProviderStandingValue,
  isProjectSsoProviderType,
} from "../Utils/ProjectSsoProviderStanding";
import SsoSignInsEnded from "../Utils/SsoSignInsEnded";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import Permission, {
  UserGlobalAccessPermission,
  UserTenantAccessPermission,
} from "../../Types/Permission";
import UserType from "../../Types/UserType";
import UserPermissionUtil, {
  SerializedPermissionHash,
} from "../Utils/UserPermission/UserPermission";
import CallerPermission, {
  PermissionListModel,
} from "../Utils/Permission/CallerPermission";
import { PermissionOperation } from "../../Types/HeldPermissions";
import OneUptimeDate from "../../Types/Date";
import ArrayUtil from "../../Utils/Array";
import {
  getSessionEndReachedBy,
  SessionEndReason,
  SessionLengths,
} from "../../Types/UserSession/SessionLength";

/*
 * Why readRequestSession calls a session "invalid" when the server's
 * session lengths have ended it: an expired access token, as the API
 * answers it (a 401 the client renews on, and the renewal says why).
 */
export const SESSION_LENGTH_ENDED_TOKEN_MESSAGE: string =
  "The session this access token belongs to has reached the server's session length or idle timeout.";

/*
 * Why readRequestSession calls a session "invalid" when it has ended - signed
 * out, revoked, a new password, a block - while its access token has not
 * expired yet (#9534): an expired access token, as the API answers it. The
 * client renews, the renewal is refused, and the sign-in page says why.
 */
export const SESSION_ENDED_TOKEN_MESSAGE: string =
  "The session this access token belongs to has ended: it was signed out or revoked.";

/*
 * What a request's session is, as every route reads it (readRequestSession):
 * no session at all, a token that does not verify or has expired, a blocked
 * user's, or a user's - a master admin's only while they still are one.
 */
export type RequestSession =
  | { kind: "none" }
  | { kind: "invalid"; error: unknown }
  | { kind: "blocked"; session: JSONWebTokenData }
  | { kind: "user"; session: JSONWebTokenData };

/*
 * A project's own SSO sign-in on a request (a Project SSO/OIDC login): the
 * token it left, and when it was given (its `iat`, in milliseconds), or null
 * when the token does not say.
 */
export interface ProjectScopedSsoSignIn {
  tokenData: JSONWebTokenData;
  issuedAtMs: number | null;
}

/*
 * At most how many of the person's projects a request across their projects
 * asks its questions of at once (getUserTenantAccessPermissionForMultiTenant).
 * The rows those questions read are read beforehand, together, so they are
 * usually answered from this server's memory; what still reads the database
 * - a project's own SSO providers, and the projects a provider governs,
 * kept a minute each - must not take a connection per project. Someone in
 * 300 projects used to send 300 reads at once, more than the pool's
 * connections, each asking a connection while signing in and the
 * dashboards waited behind them.
 */
export const MULTI_TENANT_PROJECT_LOOKUPS_AT_ONCE: number = 4;

/*
 * Whether a request has met a project's SSO requirement
 * (UserMiddleware.getProjectSsoSignIn): the project does not require SSO,
 * the request signed in with the SSO it requires, it has not yet, or the
 * project no longer exists.
 */
export type ProjectSsoSignIn =
  | "notRequired"
  | "signedIn"
  | "awaited"
  | "unknownProject";

// What a request across projects does with one of them (see below).
type MultiTenantProjectAnswer =
  // Left out: blocked, gone, or one the person is not a member of.
  | { kind: "leftOut" }
  /*
   * Its SSO requirement is not met: the SSO marker alone, so it stays in the
   * project list and answers nothing else
   * (UserPermissionUtil.getSsoSignInAwaitedTenantAccessPermission).
   */
  | { kind: "notSignedInWithSso" }
  // Their permission set in it, read for every such project together.
  | { kind: "member" };

/*
 * An SSO sign-in a request carries, as JSONWebToken.decode answered it the
 * first time it was asked for while the request's SSO requirement was being
 * answered (UserMiddleware.decodeSsoSignIn): its claims, or why it was
 * refused.
 */
type SsoSignInDecode =
  | { kind: "decoded"; tokenData: JSONWebTokenData }
  | { kind: "refused"; error: unknown };

/*
 * A refusal decodeSsoSignIn has answered before for the same request. It is
 * thrown again, wrapped in this, so the reader that logs a refusal logs it
 * once.
 */
class SsoSignInRefusedAgain extends Error {
  public readonly refusal: unknown;

  public constructor(refusal: unknown) {
    super(
      refusal instanceof Error ? refusal.message : "SSO sign-in was refused",
    );
    this.refusal = refusal;
  }
}

export default class UserMiddleware {
  /*
   * DECODING THE SSO SIGN-INS OF A REQUEST ONCE (#12171).
   *
   * An SSO requirement is checked for each project a request reaches: one
   * project for a project's own routes, and every project at once for a
   * request across a person's projects (with the server-wide Require SSO
   * on, that is all of them). Each check (isSsoSatisfiedForProject)
   * decoded:
   *   - every SSO sign-in the request carries, every sso-* cookie and every
   *     x-sso-tokens entry, to learn which project it is for (getSsoTokens);
   *   - the project's own sign-in again;
   *   - and the Global one.
   * For 100 projects and 5 sign-ins that was 600 to 700 signature checks
   * for one request, and the dashboard's header sends five such requests on
   * every page.
   *
   * While those checks run (withSsoSignInsDecodedOnce), each token the
   * request carries is decoded the first time it is asked for. Every later
   * check gets the same claims, or the same refusal. No check is weakened:
   *   - a token's signature and purpose cannot change: the cache is keyed
   *     by the token itself;
   *   - its expiry is checked again at every check, against the expiry
   *     decode read from its signed claims (JSONWebToken.getExpiresAtMs). A
   *     token that has expired since is decoded again, and refused as
   *     decode refuses an expired one;
   *   - the project, the user and the provider are compared at every
   *     check, as before.
   *
   * The cache belongs to the request object, and lasts only until the
   * check that started it is answered. The next check, or a request whose
   * cookies have changed since, decodes afresh.
   */
  private static readonly ssoSignInDecodes: WeakMap<
    ExpressRequest,
    Map<string, SsoSignInDecode>
  > = new WeakMap<ExpressRequest, Map<string, SsoSignInDecode>>();

  /*
   * Answers `answer`, with each SSO sign-in `req` carries decoded at most
   * once (decodeSsoSignIn). If a check of the same request is already doing
   * that, it joins that check's cache.
   */
  private static async withSsoSignInsDecodedOnce<T>(
    req: ExpressRequest,
    answer: () => Promise<T>,
  ): Promise<T> {
    if (
      typeof req !== "object" ||
      req === null ||
      UserMiddleware.ssoSignInDecodes.has(req)
    ) {
      return await answer();
    }

    UserMiddleware.ssoSignInDecodes.set(
      req,
      new Map<string, SsoSignInDecode>(),
    );

    try {
      return await answer();
    } finally {
      UserMiddleware.ssoSignInDecodes.delete(req);
    }
  }

  /*
   * The claims of `token`, an SSO sign-in that `req` carries, as
   * JSONWebToken.decode reads them. Throws as decode throws.
   *
   * Inside withSsoSignInsDecodedOnce, a token is decoded once: a later call
   * gets the same claims, or the same refusal, wrapped in
   * SsoSignInRefusedAgain. A token that has expired since its claims were
   * kept is decoded again.
   */
  private static decodeSsoSignIn(
    req: ExpressRequest,
    token: string,
  ): JSONWebTokenData {
    const decodes: Map<string, SsoSignInDecode> | undefined =
      typeof req === "object" && req !== null
        ? UserMiddleware.ssoSignInDecodes.get(req)
        : undefined;
    const kept: SsoSignInDecode | undefined = decodes?.get(token);

    if (kept?.kind === "refused") {
      throw new SsoSignInRefusedAgain(kept.error);
    }

    if (kept?.kind === "decoded") {
      const expiresAtMs: number | undefined = JSONWebToken.getExpiresAtMs(
        kept.tokenData,
      );

      if (expiresAtMs === undefined || Date.now() < expiresAtMs) {
        return kept.tokenData;
      }
    }

    try {
      const tokenData: JSONWebTokenData = JSONWebToken.decode(
        token,
        JsonWebTokenPurpose.SsoSignIn,
      );

      decodes?.set(token, { kind: "decoded", tokenData: tokenData });

      return tokenData;
    } catch (error) {
      decodes?.set(token, { kind: "refused", error: error });

      throw error;
    }
  }

  /*
   * A refusal from decodeSsoSignIn, logged the first time only, and at
   * debug (#12175): an SSO sign-in that has expired or does not verify is
   * the client's, and JSONWebToken has said why it refused it.
   */
  private static logSsoSignInRefusal(
    req: ExpressRequest,
    error: unknown,
  ): void {
    if (error instanceof SsoSignInRefusedAgain) {
      return;
    }

    logger.debug(error, getLogAttributesFromRequest(req as OneUptimeRequest));
  }

  /*
   * Description: Checking if user is authorized to access the page and decode jwt to get user data.
   * Params:
   * Param 1: req.headers-> {token}
   * Returns: 401: User is unauthorized since unauthorized token was present.
   */

  @CaptureSpan()
  public static getAccessTokenFromCookie(
    req: ExpressRequest,
  ): string | undefined {
    let accessToken: string | undefined = undefined;

    if (
      CookieUtil.getCookieFromExpressRequest(req, CookieUtil.getUserTokenKey())
    ) {
      accessToken = CookieUtil.getCookieFromExpressRequest(
        req,
        CookieUtil.getUserTokenKey(),
      );
    }

    return accessToken;
  }

  @CaptureSpan()
  public static getAccessTokenFromExpressRequest(
    req: ExpressRequest,
  ): string | undefined {
    // 1. Try cookie (existing web dashboard flow)
    const cookieToken: string | undefined =
      CookieUtil.getCookieFromExpressRequest(req, CookieUtil.getUserTokenKey());

    if (cookieToken) {
      return cookieToken;
    }

    // 2. Fallback: Check Authorization: Bearer <token> header (mobile app flow)
    const authHeader: string | undefined = req.headers["authorization"] as
      | string
      | undefined;
    if (authHeader && authHeader.startsWith("Bearer ")) {
      return authHeader.substring(7);
    }

    return undefined;
  }

  /**
   * The session a request carries, read the one way every route reads it:
   * the access token (cookie or bearer), verified, of a user who is not
   * blocked, naming a session that is still live (not signed out or
   * revoked), and a master admin's only while their account still is one.
   * resolveRequestUser answers each kind for the API, the master-admin gates
   * (MasterAdminAuthorization, the Admin Dashboard's page) ask it too, and
   * routes that only need to know who is asking use getSessionUser. Throws
   * when whether the user is blocked, whether their session is live, or
   * whether they are still a master admin, cannot be looked up: a lookup
   * that fails is an error, not a pass.
   *
   * Only a session's own access token is a session
   * (JsonWebTokenPurpose.UserSession). Any other token OneUptime signed is
   * "invalid" here, as one that does not verify: an SSO sign-in, which is
   * read only next to a session (getSsoTokens, getGlobalSsoTokenData), or a
   * status page private user's session.
   */
  @CaptureSpan()
  public static async readRequestSession(
    req: ExpressRequest,
  ): Promise<RequestSession> {
    const accessToken: string | undefined =
      UserMiddleware.getAccessTokenFromExpressRequest(req);

    if (!accessToken) {
      return { kind: "none" };
    }

    let session: JSONWebTokenData;

    try {
      session = JSONWebToken.decode(
        accessToken,
        JsonWebTokenPurpose.UserSession,
      );
    } catch (error) {
      return { kind: "invalid", error: error };
    }

    /*
     * How long a sign-in lasts (Types/UserSession/SessionLength.ts), asked on
     * every request: an access token never outlives its session - it is
     * signed to expire when the session ends - but the server's session
     * lengths can be shortened while it lives, and then the session has
     * ended at once. Such a token is an expired one: the client renews, and
     * the renewal says why the session ended (POST /refresh-token).
     */
    if (await UserMiddleware.getSessionLengthEndReason(session)) {
      return {
        kind: "invalid",
        error: new NotAuthenticatedException(
          SESSION_LENGTH_ENDED_TOKEN_MESSAGE,
        ),
      };
    }

    /*
     * The access token is a stateless JWT that lives for 15 minutes, and
     * blocking a user revokes their sessions but cannot recall a token already
     * issued. Without this check a blocked user keeps full access until it
     * expires. The answer is cached per node (UserService.isUserBlocked), so
     * this is one primary-key lookup per user per minute, not per request.
     */
    if (await UserService.isUserBlocked(session.userId)) {
      return { kind: "blocked", session: session };
    }

    /*
     * The session the token names must still be live (#9534). Signing out,
     * revoking a session, a new password, a block and the session lengths
     * end it in the database, which stops its refresh token at once; its
     * access token is stateless and would otherwise work on until it
     * expires - after a sign-out whose answer was lost, for the next person
     * at the computer, and for anyone who copied it. Such a token is an
     * expired one: the client renews, the renewal is refused and says why.
     * Kept per server, and dropped on every server when a session ends
     * (UserSessionService.isSessionLive): one primary-key read per session
     * per server a minute, not one per request. Every session token names
     * its session (JSONWebToken.isFor refuses one that does not).
     */
    if (
      session.sessionId &&
      !(await UserSessionService.isSessionLive({
        sessionId: session.sessionId,
        userId: session.userId,
      }))
    ) {
      return {
        kind: "invalid",
        error: new NotAuthenticatedException(SESSION_ENDED_TOKEN_MESSAGE),
      };
    }

    /*
     * The token says whether its person was a master admin when it was
     * signed, up to 15 minutes ago. Another master admin may have removed
     * the access since (Admin Dashboard > Users > Master Admin Access), and
     * from then on the session is the member's they are: the master-admin
     * routes refuse it, so do the projects they are not a member of, the
     * server's Require SSO holds it - and it cannot give the access back.
     * Nobody is signed out. Read with whether they are blocked, by the same
     * row read and from the same cache (UserService.isUserMasterAdmin).
     *
     * Only ever taken away here: a token that does not say master admin is
     * never made one, so someone made a master admin is one from their next
     * sign-in, or from the session's next renewal.
     */
    if (
      session.isMasterAdmin &&
      !(await UserService.isUserMasterAdmin(session.userId))
    ) {
      return { kind: "user", session: { ...session, isMasterAdmin: false } };
    }

    return { kind: "user", session: session };
  }

  /*
   * Whether the server's session lengths, as they are now, have ended the
   * session an access token belongs to, and why, or null: from what the
   * token says of its session - when it signed in, when its person was last
   * active, and whether it is an SSO sign-in. A token an earlier release
   * signed says neither time: its own expiry, at most 15 minutes away, ends
   * it, and its session's renewal is asked. Nothing is set (the Community
   * Edition, or no lengths) is null at once. Throws when the lengths cannot
   * be read (EnterpriseEdition.getUserSessionLengths): an error, never a
   * pass.
   */
  public static async getSessionLengthEndReason(
    session: JSONWebTokenData,
  ): Promise<SessionEndReason | null> {
    if (session.signedInAtMs === undefined) {
      return null;
    }

    const lengths: SessionLengths | null =
      await EnterpriseEdition.getUserSessionLengths();

    if (!lengths) {
      return null;
    }

    return getSessionEndReachedBy(
      {
        signedInAt: new Date(session.signedInAtMs),
        lastActiveAt: new Date(session.lastActiveAtMs ?? session.signedInAtMs),
        isSsoSignIn: !session.isGlobalLogin,
      },
      lengths,
      OneUptimeDate.getCurrentDate(),
    );
  }

  /**
   * The signed-in user a request's session belongs to, decided exactly as
   * the API decides it (readRequestSession), or null: no session, one that
   * does not verify, has expired or has ended, or a blocked user's. For routes that
   * answer someone who is not signed in the same way as someone who may not
   * see what they asked for - the image routes (FileViewerAccess) - so an
   * expired session is no one, rather than a 401. Throws when the
   * blocked-user or the session lookup fails.
   */
  @CaptureSpan()
  public static async getSessionUser(
    req: ExpressRequest,
  ): Promise<JSONWebTokenData | null> {
    const requestSession: RequestSession =
      await UserMiddleware.readRequestSession(req);

    return requestSession.kind === "user" ? requestSession.session : null;
  }

  @CaptureSpan()
  public static getSsoTokens(req: ExpressRequest): Dictionary<string> {
    const ssoTokens: Dictionary<string> = {};

    // get sso tokens from cookies.

    const cookies: Dictionary<string> = CookieUtil.getAllCookies(req);

    for (const key of Object.keys(cookies)) {
      if (key.startsWith(CookieUtil.getSSOKey())) {
        const value: string | undefined | Array<string> = cookies[key];
        let projectId: string | undefined = undefined;

        try {
          projectId = UserMiddleware.decodeSsoSignIn(
            req,
            value as string,
          ).projectId?.toString();
        } catch (err) {
          UserMiddleware.logSsoSignInRefusal(req, err);
          continue;
        }

        if (
          projectId &&
          value &&
          typeof value === "string" &&
          typeof projectId === "string"
        ) {
          ssoTokens[projectId] = cookies[key] as string;
        }
      }
    }

    /*
     * Also check x-sso-tokens header (mobile app flow).
     * The header value is a JSON-encoded map of { projectId: ssoToken }.
     */
    const ssoTokensHeader: string | undefined = req.headers["x-sso-tokens"] as
      | string
      | undefined;

    if (ssoTokensHeader) {
      try {
        const headerTokens: Record<string, string> =
          JSON.parse(ssoTokensHeader);

        for (const projectId of Object.keys(headerTokens)) {
          const token: string | undefined = headerTokens[projectId];

          if (!token || typeof token !== "string") {
            continue;
          }

          try {
            const decoded: JSONWebTokenData = UserMiddleware.decodeSsoSignIn(
              req,
              token,
            );

            if (decoded.projectId?.toString() === projectId) {
              ssoTokens[projectId] = token;
            }
          } catch (err) {
            UserMiddleware.logSsoSignInRefusal(req, err);
            continue;
          }
        }
      } catch (err) {
        // A header that is not JSON is the client's, and holds no SSO sign-in (#12175).
        logger.debug(err, getLogAttributesFromRequest(req as OneUptimeRequest));
      }
    }

    return ssoTokens;
  }

  /*
   * Specific-IdP enforcement: when the project requires a specific SSO provider,
   * the token must carry a matching `ssoProviderId` discriminator. Tokens issued
   * before this field existed (no discriminator) do not satisfy a
   * specific-provider requirement. When no specific provider is required, any
   * trusted SSO token satisfies enforcement.
   */
  private static isSsoProviderSatisfied(
    decodedData: JSONWebTokenData,
    requiredSsoProviderId?: ObjectID | undefined,
  ): boolean {
    if (!requiredSsoProviderId) {
      return true;
    }

    const tokenProviderId: string | undefined = decodedData.ssoProviderId
      ? decodedData.ssoProviderId.toString()
      : undefined;

    return Boolean(
      tokenProviderId && tokenProviderId === requiredSsoProviderId.toString(),
    );
  }

  /*
   * Reads the single Global SSO token, if present. It is minted by a Global
   * SSO/OIDC login and is NOT bound to a project, so it satisfies SSO
   * enforcement for any project the user belongs to. Sourced from the
   * `global-sso-token` cookie (web) or the `x-global-sso-token` header (mobile).
   * Only tokens carrying a Global provider type are accepted here.
   */
  @CaptureSpan()
  public static getGlobalSsoTokenData(
    req: ExpressRequest,
  ): JSONWebTokenData | null {
    let rawToken: string | undefined = CookieUtil.getCookieFromExpressRequest(
      req,
      CookieUtil.getGlobalSSOKey(),
    );

    if (!rawToken) {
      const headerToken: string | undefined = req.headers[
        "x-global-sso-token"
      ] as string | undefined;
      if (headerToken && typeof headerToken === "string") {
        rawToken = headerToken;
      }
    }

    if (!rawToken) {
      return null;
    }

    try {
      const decodedData: JSONWebTokenData = UserMiddleware.decodeSsoSignIn(
        req,
        rawToken,
      );

      if (
        decodedData.ssoProviderType === SsoProviderType.GlobalSSO ||
        decodedData.ssoProviderType === SsoProviderType.GlobalOIDC
      ) {
        return decodedData;
      }

      return null;
    } catch (err) {
      UserMiddleware.logSsoSignInRefusal(req, err);
      return null;
    }
  }

  /**
   * The per-project SSO sign-in on this request (Project SSO/OIDC login), if
   * it is stateless-valid for this project and user, or null: signature,
   * expiry, project, user, a project provider type, and the optional
   * pinned-provider discriminator.
   *
   * "Stateless-valid" says nothing about whether the provider that gave it
   * still vouches for it - whether the provider is still there, still the
   * project's and still on, and whether the sign-in came after it was last
   * turned off. That needs the database, and lives in
   * `isProjectScopedSsoSignInAuthorizedForProject`.
   */
  @CaptureSpan()
  public static getStatelessValidProjectScopedSsoSignIn(
    req: ExpressRequest,
    projectId: ObjectID,
    userId: ObjectID,
    requiredSsoProviderId?: ObjectID | undefined,
  ): ProjectScopedSsoSignIn | null {
    const ssoTokens: Dictionary<string> = this.getSsoTokens(req);
    const rawToken: string | undefined = ssoTokens
      ? ssoTokens[projectId.toString()]
      : undefined;

    if (!rawToken) {
      return null;
    }

    try {
      const decodedData: JSONWebTokenData = UserMiddleware.decodeSsoSignIn(
        req,
        rawToken,
      );

      /*
       * A Global-typed credential is NEVER accepted here, whichever slot it
       * arrived in. Before the single-token redesign the Global SSO router
       * minted one per-project token per project, typed GlobalSSO, signed for
       * 30 days - and those are still sitting in browsers as `sso-<projectId>`
       * cookies and in the mobile app's AsyncStorage, replayed on every
       * request. Accepting them here would let a Global credential short-
       * circuit past the provider-trust check, so disabling a provider would
       * still not revoke them. Route every Global token through the stateful
       * path instead.
       */
      if (
        decodedData.ssoProviderType === SsoProviderType.GlobalSSO ||
        decodedData.ssoProviderType === SsoProviderType.GlobalOIDC
      ) {
        return null;
      }

      if (
        decodedData.projectId?.toString() !== projectId.toString() ||
        decodedData.userId.toString() !== userId.toString() ||
        !this.isSsoProviderSatisfied(decodedData, requiredSsoProviderId)
      ) {
        return null;
      }

      return {
        tokenData: decodedData,
        // When it was given, read by the signature check above.
        issuedAtMs: decodedData.issuedAtMs ?? null,
      };
    } catch {
      /*
       * A token that expires between `getSsoTokens` decoding it and this call
       * throws out of `decode`. Swallowing it here means the request falls
       * through to the Global SSO token instead of 500-ing, which is what a
       * user with both kinds would expect.
       */
      return null;
    }
  }

  /**
   * The stateless half of the per-project SSO check, as a yes or no: is
   * there a per-project SSO sign-in on this request that is stateless-valid
   * for this project and user (getStatelessValidProjectScopedSsoSignIn).
   *
   * NOTE: this is NOT the enforcement entry point - the provider that gave
   * the sign-in may have been turned off or deleted since. Enforcement calls
   * `isSsoSatisfiedForProject`.
   */
  @CaptureSpan()
  public static doesProjectScopedSsoTokenExist(
    req: ExpressRequest,
    projectId: ObjectID,
    userId: ObjectID,
    requiredSsoProviderId?: ObjectID | undefined,
  ): boolean {
    return Boolean(
      this.getStatelessValidProjectScopedSsoSignIn(
        req,
        projectId,
        userId,
        requiredSsoProviderId,
      ),
    );
  }

  /**
   * Whether the project's own SSO provider that gave a sign-in still vouches
   * for it: the provider the sign-in names, by kind and id, is still there,
   * is still this project's and is on, and the sign-in was given after the
   * provider was last turned off (ProjectSsoProviderStanding). So turning a
   * provider off, or deleting it, ends every sign-in it gave at the next
   * request - and turning it on again does not bring them back - while a
   * new certificate or client secret changes nothing for anyone signed in.
   *
   * A sign-in that does not name its provider cannot be checked, so it does
   * not count: every project SSO sign-in names it, and one that does not was
   * made by an old version and is answered like an expired one - signing in
   * again gives one that does.
   *
   * Answers are cached per server for a minute, and forgotten on every
   * server when a provider is turned off or on or deleted
   * (ProjectSsoProviderChanges).
   *
   * THROWS rather than refusing when the lookup itself fails, for the reason
   * isGlobalSsoTokenAuthorizedForProject does: "this provider no longer
   * vouches for you" and "we could not find out" are different answers.
   */
  @CaptureSpan()
  public static async isProjectScopedSsoSignInAuthorizedForProject(data: {
    ssoProviderType?: SsoProviderType | string | null | undefined;
    ssoProviderId?: ObjectID | string | null | undefined;
    issuedAtMs: number | null;
    projectId: ObjectID;
  }): Promise<boolean> {
    const providerIdValue: string | undefined = data.ssoProviderId
      ? data.ssoProviderId.toString()
      : undefined;

    if (!providerIdValue || !ObjectID.isValidUUID(providerIdValue)) {
      return false;
    }

    if (!isProjectSsoProviderType(data.ssoProviderType)) {
      return false;
    }

    const providerId: ObjectID = new ObjectID(providerIdValue);

    const standing: ProjectSsoProviderStandingValue =
      data.ssoProviderType === SsoProviderType.ProjectOIDC
        ? await ProjectOidcService.getSignInStanding({
            providerId: providerId,
            projectId: data.projectId,
          })
        : await ProjectSsoService.getSignInStanding({
            providerId: providerId,
            projectId: data.projectId,
          });

    return ProjectSsoProviderStanding.doesVouchFor(standing, data.issuedAtMs);
  }

  /**
   * The Global SSO token, if one is present and stateless-valid for this user.
   *
   * "Stateless-valid" means signature, expiry, Global provider type, matching
   * user, and the project's pinned-provider discriminator. It deliberately
   * says nothing about whether the provider still exists, is still enabled, or
   * governs the project in question - those need the database, and live in
   * `isGlobalSsoTokenAuthorizedForProject`.
   */
  @CaptureSpan()
  public static getStatelessValidGlobalSsoTokenData(
    req: ExpressRequest,
    userId: ObjectID,
    requiredSsoProviderId?: ObjectID | undefined,
  ): JSONWebTokenData | null {
    const globalSsoTokenData: JSONWebTokenData | null =
      this.getGlobalSsoTokenData(req);

    if (!globalSsoTokenData) {
      return null;
    }

    if (globalSsoTokenData.userId.toString() !== userId.toString()) {
      return null;
    }

    if (
      !this.isSsoProviderSatisfied(globalSsoTokenData, requiredSsoProviderId)
    ) {
      return null;
    }

    return globalSsoTokenData;
  }

  /**
   * The stateless half of the whole decision, kept as one call because it is
   * the part that can be reasoned about without a database.
   *
   * NOTE: this is NOT the enforcement entry point. A Global SSO token that
   * passes here can still be refused by `isSsoSatisfiedForProject`, which also
   * asks whether the provider is still trusted and whether it governs this
   * project. Enforcement must call that.
   */
  @CaptureSpan()
  public static doesSsoTokenForProjectExist(
    req: ExpressRequest,
    projectId: ObjectID,
    userId: ObjectID,
    requiredSsoProviderId?: ObjectID | undefined,
  ): boolean {
    if (
      this.doesProjectScopedSsoTokenExist(
        req,
        projectId,
        userId,
        requiredSsoProviderId,
      )
    ) {
      return true;
    }

    return Boolean(
      this.getStatelessValidGlobalSsoTokenData(
        req,
        userId,
        requiredSsoProviderId,
      ),
    );
  }

  /**
   * Whether a stateless-valid Global SSO token is STILL authorized for this
   * project right now.
   *
   * Two questions the token itself cannot answer:
   *
   *   1. IS THE PROVIDER STILL TRUSTED? Always checked. A Global SSO token
   *      lives for 30 days and carries no revocation, so without this an admin
   *      turning a provider off - or deleting it outright - changes nothing
   *      for anyone already signed in, for up to a month. Nor does a sign-in
   *      the provider gave before it was last turned off count once it is on
   *      again (signInsEndedAt, Utils/SsoSignInsEnded): the token's issue
   *      time comes from its verified `iat` (issuedAtMs), and a token that
   *      does not carry one only counts for a provider never turned off.
   *
   *   2. DOES THE PROVIDER GOVERN THIS PROJECT? Only checked when the admin
   *      turned on `restrictToAttachedProjects` for that provider. The
   *      attachment rows are the PROVISIONING allow-list by default, and the
   *      login routers grant a session on membership of ANY project - so
   *      treating attachments as an access boundary unasked would deny users
   *      projects they legitimately reach today, with nothing in the product
   *      to recover with.
   *
   * Answers are cached in-process for 60s and concurrent misses share one
   * query (Common/Server/Utils/GlobalSsoAuthorization.ts).
   *
   * THROWS rather than denying when the lookup itself fails. "This provider is
   * not allowed here" and "we could not find out" are different answers, and
   * conflating them lets a database blip look like a permission decision - on
   * the multi-tenant path that would silently hand back a 200 with no
   * permissions rather than an error anyone would notice.
   */
  @CaptureSpan()
  public static async isGlobalSsoTokenAuthorizedForProject(data: {
    globalSsoTokenData: JSONWebTokenData;
    projectId: ObjectID;
  }): Promise<boolean> {
    const { globalSsoTokenData, projectId } = data;

    const providerIdValue: string | undefined =
      globalSsoTokenData.ssoProviderId?.toString();

    if (!providerIdValue) {
      /*
       * A Global-typed token with no provider id cannot be checked against
       * either question, so it cannot be trusted for a project. This is a
       * decision, not a failure - do not throw.
       */
      return false;
    }

    const providerId: ObjectID = new ObjectID(providerIdValue);

    const isOidc: boolean =
      globalSsoTokenData.ssoProviderType === SsoProviderType.GlobalOIDC;

    const trust: GlobalProviderTrust = isOidc
      ? await GlobalOidcService.getProviderTrust(providerId)
      : await GlobalSsoService.getProviderTrust(providerId);

    if (!trust.isUsable) {
      return false;
    }

    // Given before the provider was last turned off: ended with it.
    if (
      !SsoSignInsEnded.doesProviderVouchFor(
        { isOn: true, signInsEndedAtMs: trust.signInsEndedAtMs },
        globalSsoTokenData.issuedAtMs ?? null,
      )
    ) {
      return false;
    }

    if (!trust.restrictToAttachedProjects) {
      /*
       * The default, and what every existing installation gets: a global login
       * satisfies enforcement for every project the user belongs to.
       */
      return true;
    }

    return isOidc
      ? GlobalOidcProjectService.doesProviderGovernProject({
          globalOidcId: providerId,
          projectId,
        })
      : GlobalSsoProjectService.doesProviderGovernProject({
          globalSsoId: providerId,
          projectId,
        });
  }

  /**
   * THE enforcement entry point: is this request's SSO requirement satisfied
   * for this project?
   *
   * A per-project sign-in has to be stateless-valid and still vouched for by
   * the provider that gave it (isProjectScopedSsoSignInAuthorizedForProject).
   * A Global SSO token has to survive the provider-trust and
   * project-governance checks above. Either one satisfies the requirement.
   *
   * The request's SSO sign-ins are decoded once for the whole answer, and
   * once for a whole request across projects that asks it of each
   * (withSsoSignInsDecodedOnce).
   */
  @CaptureSpan()
  public static async isSsoSatisfiedForProject(data: {
    req: ExpressRequest;
    projectId: ObjectID;
    userId: ObjectID;
    requiredSsoProviderId?: ObjectID | undefined;
  }): Promise<boolean> {
    return await UserMiddleware.withSsoSignInsDecodedOnce(
      data.req,
      async (): Promise<boolean> => {
        return await UserMiddleware.answerIsSsoSatisfiedForProject(data);
      },
    );
  }

  // isSsoSatisfiedForProject's answer.
  private static async answerIsSsoSatisfiedForProject(data: {
    req: ExpressRequest;
    projectId: ObjectID;
    userId: ObjectID;
    requiredSsoProviderId?: ObjectID | undefined;
  }): Promise<boolean> {
    const { req, projectId, userId, requiredSsoProviderId } = data;

    const projectSsoSignIn: ProjectScopedSsoSignIn | null =
      this.getStatelessValidProjectScopedSsoSignIn(
        req,
        projectId,
        userId,
        requiredSsoProviderId,
      );

    /*
     * A lookup of the project's provider that fails is an error, not a
     * refusal - unless a Global SSO sign-in, asked next, satisfies the
     * requirement on its own.
     */
    let projectSignInLookup: { error: unknown } | null = null;

    if (projectSsoSignIn) {
      try {
        if (
          await this.isProjectScopedSsoSignInAuthorizedForProject({
            ssoProviderType: projectSsoSignIn.tokenData.ssoProviderType,
            ssoProviderId: projectSsoSignIn.tokenData.ssoProviderId,
            issuedAtMs: projectSsoSignIn.issuedAtMs,
            projectId,
          })
        ) {
          return true;
        }
      } catch (err) {
        projectSignInLookup = { error: err };
      }
    }

    const globalSsoTokenData: JSONWebTokenData | null =
      this.getStatelessValidGlobalSsoTokenData(
        req,
        userId,
        requiredSsoProviderId,
      );

    if (
      globalSsoTokenData &&
      (await this.isGlobalSsoTokenAuthorizedForProject({
        globalSsoTokenData,
        projectId,
      }))
    ) {
      return true;
    }

    if (projectSignInLookup) {
      throw projectSignInLookup.error;
    }

    return false;
  }

  @CaptureSpan()
  public static async getUserMiddleware(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    return await UserMiddleware.resolveRequestUser(req, res, next, {
      treatInvalidAccessTokenAsAnonymous: false,
    });
  }

  /*
   * getUserMiddleware for the anonymous surfaces: the public dashboard and
   * public status page routes. Their handlers decide access themselves
   * (DashboardService / StatusPageService.hasReadAccess: public flag, IP
   * allowlist, master-password cookie, the page's own session cookie) and
   * never read the caller's user identity.
   *
   * The one difference: an access token that is present but cannot be decoded
   * makes the request anonymous (UserType.Public) instead of answering 401.
   * The host-wide dashboard access-token cookie reaches these routes whenever
   * the page is served from the dashboard's host (the preview routes), and it
   * can stay in the browser after it stops decoding - an encryption-secret
   * rotation, say. The public clients cannot refresh a dashboard session, so
   * that 401 only ever meant "sent back to the login route": a reload loop on
   * the preview route, and a password prompt for a master password the viewer
   * already entered.
   *
   * A token that does decode is still resolved exactly as getUserMiddleware
   * resolves it, and an API key is still validated. Never mount this on a
   * route that needs to know who the caller is.
   */
  @CaptureSpan()
  public static async getPublicRouteUserMiddleware(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    return await UserMiddleware.resolveRequestUser(req, res, next, {
      treatInvalidAccessTokenAsAnonymous: true,
    });
  }

  private static async resolveRequestUser(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
    options: { treatInvalidAccessTokenAsAnonymous: boolean },
  ): Promise<void> {
    /*
     * A request the MCP server makes for a member who connected a client with
     * OAuth. Claimed before anything else is read: its project comes from the
     * credential, so not even the tenant header below is to be trusted, and a
     * request that presents this credential must be answered as that - never
     * quietly authenticated some other way, or as nobody.
     */
    if (McpDelegationAuthorization.hasDelegationToken(req)) {
      return await McpDelegationAuthorization.authorize(req, res, next);
    }

    const tenantId: ObjectID | null = ProjectMiddleware.getProjectId(req);
    const oneuptimeRequest: OneUptimeRequest = req as OneUptimeRequest;

    /*
     * In the project the request names, or across the caller's projects -
     * never both (MultiTenantQuery). Refused before anything is read for
     * the project, whoever is asking.
     */
    if (tenantId && MultiTenantQuery.isRequested(req)) {
      return Response.sendErrorResponse(
        req,
        res,
        new BadDataException(MultiTenantQuery.WITH_PROJECT_MESSAGE),
      );
    }

    if (tenantId) {
      oneuptimeRequest.tenantId = tenantId;

      /*
       * Fire-and-forget: lastActive write is debounced inside the service
       * (60s in-process cache) and we don't need the result before
       * continuing.
       */
      void ProjectService.updateLastActive(tenantId);
    }

    if (ProjectMiddleware.hasApiKey(req)) {
      return await ProjectMiddleware.isValidProjectIdAndApiKeyMiddleware(
        req,
        res,
        next,
      );
    }

    // The session, read as every route reads it. A failed lookup is an error.
    let requestSession: RequestSession;

    try {
      requestSession = await UserMiddleware.readRequestSession(req);
    } catch (err) {
      return Response.sendErrorResponse(req, res, err as Exception);
    }

    if (requestSession.kind === "none") {
      oneuptimeRequest.userType = UserType.Public;
      return next();
    }

    if (requestSession.kind === "invalid") {
      if (options.treatInvalidAccessTokenAsAnonymous) {
        // decode() has already logged why the token was refused.
        oneuptimeRequest.userType = UserType.Public;
        return next();
      }

      /*
       * A token that does not verify or has expired, or whose session has
       * ended: a 401, so the client renews it. The answer is counted by
       * route (ClientRefusalLog), and a token's refusal is not logged
       * again here (#12175): JSONWebToken said why, once, at debug. A
       * session that has ended is said here, at debug too.
       */
      if (requestSession.error instanceof NotAuthenticatedException) {
        logger.debug(
          requestSession.error,
          getLogAttributesFromRequest(oneuptimeRequest),
        );
      }

      return Response.sendErrorResponse(
        req,
        res,
        new NotAuthenticatedException(
          "AccessToken is invalid or expired. Please refresh your token.",
        ),
      );
    }

    /*
     * A blocked user's token: a 401, like an expired token. The client asks
     * /refresh-token for a new one, which is refused for a blocked user, and
     * signs them out.
     */
    if (requestSession.kind === "blocked") {
      if (options.treatInvalidAccessTokenAsAnonymous) {
        // As for a token that does not decode: the public routes never read who is asking.
        oneuptimeRequest.userType = UserType.Public;
        return next();
      }

      return Response.sendErrorResponse(
        req,
        res,
        new NotAuthenticatedException(ExceptionMessages.UserBlocked),
      );
    }

    oneuptimeRequest.userAuthorization = requestSession.session;

    if (oneuptimeRequest.userAuthorization.isMasterAdmin) {
      oneuptimeRequest.userType = UserType.MasterAdmin;
    } else {
      oneuptimeRequest.userType = UserType.User;
    }

    const userId: string = oneuptimeRequest.userAuthorization.userId.toString();

    // Tag the current span with user and project context for observability
    SpanUtil.addAttributesToCurrentSpan({
      userId: userId,
      userType: oneuptimeRequest.userType,
      ...(tenantId ? { projectId: tenantId.toString() } : {}),
      ...(oneuptimeRequest.requestId
        ? { requestId: oneuptimeRequest.requestId }
        : {}),
    });

    /*
     * Fire-and-forget: lastActive write is debounced inside the service
     * (60s in-process cache) and we don't need the result before continuing.
     */
    void UserService.updateLastActive(new ObjectID(userId));

    /*
     * Resolve global permission, tenant permission, and team membership in
     * parallel. These were previously sequential awaits — each added an
     * extra round-trip latency to every authenticated request. The original
     * code wrapped only the tenant-side calls in try/catch (to convert
     * SsoAuthorizationException etc. into an HTTP error response); we
     * preserve that semantic by routing the rejection through the same
     * catch only when tenantId is present.
     */
    const userGlobalAccessPermissionPromise: Promise<UserGlobalAccessPermission | null> =
      AccessTokenService.getUserGlobalAccessPermission(
        oneuptimeRequest.userAuthorization.userId,
      );

    let userGlobalAccessPermission: UserGlobalAccessPermission | null = null;

    if (tenantId) {
      try {
        const [globalPermission, userTenantAccessPermission, userTeamIds]: [
          UserGlobalAccessPermission | null,
          UserTenantAccessPermission | null,
          Array<ObjectID>,
        ] = await Promise.all([
          userGlobalAccessPermissionPromise,
          UserMiddleware.getUserTenantAccessPermissionWithTenantId({
            req,
            tenantId,
            userId: new ObjectID(userId),
            userGlobalAccessPermission: userGlobalAccessPermissionPromise,
          }),
          TeamMemberService.getTeamIdsForUser(new ObjectID(userId), tenantId),
        ]);

        userGlobalAccessPermission = globalPermission;

        if (userGlobalAccessPermission) {
          oneuptimeRequest.userGlobalAccessPermission =
            userGlobalAccessPermission;
        }

        if (userTenantAccessPermission) {
          oneuptimeRequest.userTenantAccessPermission = {};
          oneuptimeRequest.userTenantAccessPermission[tenantId.toString()] =
            userTenantAccessPermission;
        }

        /*
         * The user's team membership for this tenant. Absent for non-user
         * callers (API keys, Probes). The `Owned` permission scope reads the
         * team each permission row is granted on instead
         * (UserPermission.teamId): a team's grant reaches what that team
         * owns, not what the user's other teams own.
         */
        oneuptimeRequest.userTeamIds = userTeamIds;
      } catch (error) {
        return Response.sendErrorResponse(req, res, error as Exception);
      }
    } else {
      userGlobalAccessPermission = await userGlobalAccessPermissionPromise;

      if (userGlobalAccessPermission) {
        oneuptimeRequest.userGlobalAccessPermission =
          userGlobalAccessPermission;
      }
    }

    if (MultiTenantQuery.isRequested(req)) {
      if (
        userGlobalAccessPermission &&
        userGlobalAccessPermission.projectIds &&
        userGlobalAccessPermission.projectIds.length > 0
      ) {
        /*
         * A lookup that fails here (whether a project is blocked, its
         * sign-in rules) answers as an error. Express 4 does not catch a
         * rejection from an async middleware: uncaught, the request would
         * hang until it timed out.
         */
        let userTenantAccessPermission: Dictionary<UserTenantAccessPermission> | null =
          null;

        try {
          userTenantAccessPermission =
            await UserMiddleware.getUserTenantAccessPermissionForMultiTenant(
              req,
              new ObjectID(userId),
              userGlobalAccessPermission.projectIds,
              userGlobalAccessPermission,
            );
        } catch (error) {
          return Response.sendErrorResponse(req, res, error as Exception);
        }

        if (userTenantAccessPermission) {
          oneuptimeRequest.userTenantAccessPermission =
            userTenantAccessPermission;
        }
      }
    }

    // set permission hash (reuses precomputed L1 native SHA-256 digest when cached).

    if (oneuptimeRequest.userGlobalAccessPermission) {
      const globalSerialized: SerializedPermissionHash =
        UserPermissionUtil.getSerializedGlobalPermission(
          userId,
          oneuptimeRequest.userGlobalAccessPermission,
        );
      const globalValue: string = globalSerialized.serializedJson;
      const globalPermissionsHash: string = globalSerialized.sha256Hex;

      if (
        !(
          req.headers &&
          req.headers["global-permissions-hash"] &&
          req.headers["global-permissions-hash"] === globalPermissionsHash
        )
      ) {
        res.set("global-permissions", globalValue);
        res.set("global-permissions-hash", globalPermissionsHash);
      }
    }

    // set project permissions hash.
    if (
      oneuptimeRequest.userTenantAccessPermission &&
      tenantId &&
      oneuptimeRequest.userTenantAccessPermission[tenantId.toString()]
    ) {
      const projectSerialized: SerializedPermissionHash =
        UserPermissionUtil.getSerializedTenantPermission(
          userId,
          tenantId,
          oneuptimeRequest.userTenantAccessPermission[tenantId.toString()]!,
        );
      const projectValue: string = projectSerialized.serializedJson;
      const projectPermissionsHash: string = projectSerialized.sha256Hex;

      if (
        !(
          req.headers &&
          req.headers["project-permissions-hash"] &&
          req.headers["project-permissions-hash"] === projectPermissionsHash
        )
      ) {
        res.set("project-permissions", projectValue);
        res.set("project-permissions-hash", projectPermissionsHash);
      }
    }

    return next();
  }

  @CaptureSpan()
  public static async requireUserAuthentication(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    const oneuptimeRequest: OneUptimeRequest = req as OneUptimeRequest;

    if (UserMiddleware.isAnonymousRequest(oneuptimeRequest)) {
      return Response.sendErrorResponse(
        req,
        res,
        new NotAuthenticatedException(
          UserMiddleware.AUTHENTICATION_REQUIRED_MESSAGE,
        ),
      );
    }

    return next();
  }

  // Same wording as CommonAPI.AUTHENTICATION_REQUIRED_MESSAGE.
  public static readonly AUTHENTICATION_REQUIRED_MESSAGE: string =
    "Authentication required. Please sign in to access this resource.";

  /*
   * The request-level twin of CommonAPI.isAnonymous: getUserMiddleware found
   * no access token and no API key. Usually an expired session, since the
   * access-token cookie expires with the JWT inside it.
   */
  public static isAnonymousRequest(req: OneUptimeRequest): boolean {
    return !req.userType || req.userType === UserType.Public;
  }

  /*
   * A route guard: the caller must hold one of `permissions` in the project
   * the request is for, by the rule every permission check follows
   * (CallerPermission): only an allow row grants, and a block with no labels
   * on any of them refuses. Pass `wildcard` when the list is an operational
   * resource's own list for the operation, as the model-backed API accepts
   * the *AllOperationalResources wildcard for it too.
   */
  public static requirePermission(data: {
    permissions: Array<Permission>;
    wildcard?: Permission | undefined;
  }): (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ) => Promise<void> {
    return UserMiddleware.requireCallerTo({
      holds: (request: OneUptimeRequest, projectId: ObjectID): boolean => {
        return CallerPermission.holdsAnyOf(request, data.permissions, {
          projectId: projectId,
          wildcard: data.wildcard,
        });
      },
      refusal: UserMiddleware.MISSING_PERMISSION_MESSAGE,
    });
  }

  public static readonly MISSING_PERMISSION_MESSAGE: string =
    "You do not have the required permission to perform this action.";

  /*
   * A route guard for a route that stands in for operations on models - a
   * custom route that reads or changes what a model's CRUD API would: the
   * caller must hold, for every one of `operations`, one of that model's own
   * permissions for it (its *AllOperationalResources wildcard included, for
   * an operational resource), with no block with no labels on any of them
   * (CallerPermission.holdsModelPermission). That is the table half of what
   * the CRUD path asks before the same operation, read from the model, so
   * the route takes exactly the model's roles and keeps them when they
   * change. Labels and owners are about records: the route weighs them when
   * it reads or writes the records, with the caller's props. A caller who
   * lacks one is told `refusal`.
   */
  public static requireModelPermission(data: {
    operations: ReadonlyArray<{
      model: PermissionListModel;
      operation: PermissionOperation;
    }>;
    refusal?: string | undefined;
  }): (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ) => Promise<void> {
    return UserMiddleware.requireCallerTo({
      holds: (request: OneUptimeRequest, projectId: ObjectID): boolean => {
        return (
          data.operations.length > 0 &&
          data.operations.every(
            (operation: {
              model: PermissionListModel;
              operation: PermissionOperation;
            }): boolean => {
              return CallerPermission.holdsModelPermission(
                request,
                {
                  model: operation.model,
                  operation: operation.operation,
                },
                {
                  projectId: projectId,
                },
              );
            },
          )
        );
      },
      refusal: data.refusal || UserMiddleware.MISSING_PERMISSION_MESSAGE,
    });
  }

  /*
   * What every permission route guard asks, in this order: someone signed
   * in (an anonymous caller is asked who it is, so that the browser client
   * can refresh an expired session), a master admin let through, a project
   * named, the caller authorized for it, and then `holds` - read from the
   * caller's rows by the one rule (CallerPermission).
   */
  private static requireCallerTo(data: {
    holds: (request: OneUptimeRequest, projectId: ObjectID) => boolean;
    refusal: string;
  }): (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ) => Promise<void> {
    return async (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ): Promise<void> => {
      const oneuptimeRequest: OneUptimeRequest = req as OneUptimeRequest;

      /*
       * An anonymous caller has no permissions to compare, and telling it so
       * with a 422 would stop the browser client from refreshing an expired
       * session. Ask who it is first.
       */
      if (UserMiddleware.isAnonymousRequest(oneuptimeRequest)) {
        return Response.sendErrorResponse(
          req,
          res,
          new NotAuthenticatedException(
            UserMiddleware.AUTHENTICATION_REQUIRED_MESSAGE,
          ),
        );
      }

      // Master admins bypass permission checks
      if (oneuptimeRequest.userType === UserType.MasterAdmin) {
        return next();
      }

      const tenantId: ObjectID | undefined = oneuptimeRequest.tenantId;

      if (!tenantId) {
        return Response.sendErrorResponse(
          req,
          res,
          new NotAuthorizedException(
            "Project ID is required to access this resource.",
          ),
        );
      }

      const userTenantPermission: UserTenantAccessPermission | undefined =
        oneuptimeRequest.userTenantAccessPermission?.[tenantId.toString()];

      if (!userTenantPermission) {
        return Response.sendErrorResponse(
          req,
          res,
          new NotAuthorizedException(
            "You do not have permission to access this project.",
          ),
        );
      }

      /*
       * Only allow rows grant: a block row names a permission in order to
       * deny it, so holding one never counts as holding the permission. A
       * block with no labels on any of these takes the route away, whatever
       * else the caller holds, as it takes away the tables these routes
       * stand in for.
       */
      if (!data.holds(oneuptimeRequest, tenantId)) {
        return Response.sendErrorResponse(
          req,
          res,
          new NotAuthorizedException(data.refusal),
        );
      }

      return next();
    };
  }

  /*
   * Whether the project is blocked for this caller: a master admin blocked it
   * (Admin Dashboard > Projects), and the caller is not a master admin, who
   * keeps full access to it - to look into it, clean it up, unblock or
   * delete it. Read through ProjectService.isProjectBlocked, cached per
   * server and forgotten on every server when a block changes
   * (RealtimeAccessChanges). Throws when the lookup fails: "blocked" and "we
   * could not find out" are different answers, as for a blocked user.
   */
  public static async isProjectBlockedFor(data: {
    projectId: ObjectID;
    isMasterAdmin: boolean;
  }): Promise<boolean> {
    if (data.isMasterAdmin) {
      return false;
    }

    return await ProjectService.isProjectBlocked(data.projectId);
  }

  /*
   * Whether reading a project's sign-in rules failed because the project
   * does not exist (ProjectService.getRequireSsoForLogin): an answer about
   * the project, where any other failure is a read that did not happen.
   * Told by the refusal's type, never its words (#11704): the lookup's
   * English was reworded once, and every such request was refused.
   */
  private static isUnknownProject(err: unknown): boolean {
    return err instanceof ProjectGoneException;
  }

  /*
   * THE SIGN-IN RULES OF A PROJECT ARE READ, OR THE REQUEST IS REFUSED.
   *
   * Whether a person must have signed in with SSO to open a project is read
   * from the project's own Require SSO to Sign In, the provider it pins, and
   * the server's Require SSO to Sign In (GlobalConfig). Each is kept for a
   * minute per server, and read from the database when that minute has run
   * out. A read that fails - the database restarting, the pool of
   * connections full, a statement out of time - answers nothing about the
   * person: it is never "SSO is not required", nor "any provider will do".
   * It throws, and the request is refused with it, as it is when whether
   * the project is blocked cannot be read. The next request reads again;
   * nothing about the failure is kept.
   */
  @CaptureSpan()
  public static async getUserTenantAccessPermissionWithTenantId(data: {
    req: ExpressRequest;
    tenantId: ObjectID;
    userId: ObjectID;
    /*
     * The user's global permission, when the caller is already resolving it.
     * AccessTokenService checks the project against it before serving a cached
     * permission set.
     */
    userGlobalAccessPermission?:
      | Promise<UserGlobalAccessPermission | null>
      | UserGlobalAccessPermission
      | null
      | undefined;
  }): Promise<UserTenantAccessPermission | null> {
    const { req, tenantId, userId, userGlobalAccessPermission } = data;

    const isMasterAdmin: boolean =
      (req as OneUptimeRequest).userAuthorization?.isMasterAdmin === true;

    /*
     * Resolve the SSO requirement, the tenant permission and whether the
     * project is blocked in parallel. `getRequireSsoForLogin` and
     * `isProjectBlocked` are cached in-process for 60s, so they are usually
     * free; the tenant permission lookup is the expensive call.
     */
    const [projectRequireSsoForLogin, tenantPermission, isProjectBlocked]: [
      boolean,
      UserTenantAccessPermission | null,
      boolean,
    ] = await Promise.all([
      ProjectService.getRequireSsoForLogin(tenantId).catch((err: Error) => {
        /*
         * Preserve the original behavior of throwing a TenantNotFoundException
         * for an unknown project. Any other error re-throws.
         */
        if (UserMiddleware.isUnknownProject(err)) {
          throw new TenantNotFoundException("Invalid tenantId");
        }
        throw err;
      }),
      AccessTokenService.getUserTenantAccessPermission(userId, tenantId, {
        userGlobalAccessPermission,
      }),
      UserMiddleware.isProjectBlockedFor({
        projectId: tenantId,
        isMasterAdmin,
      }),
    ]);

    /*
     * A blocked project refuses its members - everyone but a master admin
     * who may open it - before its sign-in rules are asked: signing in with
     * SSO would not let them in. Someone who is not a member is answered as
     * they always are, and is not told the project exists, let alone that it
     * is blocked.
     */
    if (isProjectBlocked && tenantPermission) {
      throw new ProjectBlockedException();
    }

    /*
     * The instance-wide "Require SSO to Sign In" flag (GlobalConfig) forces SSO
     * on every project. Master admins are exempt so a misconfigured global SSO
     * can't lock them out — a project's own requireSsoForLogin still applies to
     * them. Only checked when the project doesn't already enforce SSO. A read
     * of it that fails throws, and refuses the request: read as "not
     * required", it would let in every session that never signed in with SSO.
     */
    let requireSsoForLogin: boolean = projectRequireSsoForLogin;
    if (!requireSsoForLogin && !isMasterAdmin) {
      requireSsoForLogin = await GlobalConfigService.getRequireSsoForLogin();
    }

    if (requireSsoForLogin) {
      /*
       * Only resolve the specific-provider requirement when SSO is enforced:
       * read with the project's rule above, by the same query. A read that
       * fails throws - it is never "any provider will do".
       */
      const requiredSsoProviderId: ObjectID | null =
        await ProjectService.getRequireSsoWithSsoProviderId(tenantId);

      if (
        !(await UserMiddleware.isSsoSatisfiedForProject({
          req,
          projectId: tenantId,
          userId,
          requiredSsoProviderId: requiredSsoProviderId ?? undefined,
        }))
      ) {
        throw new SsoAuthorizationException();
      }
    }

    return tenantPermission;
  }

  @CaptureSpan()
  public static async getUserTenantAccessPermissionForMultiTenant(
    req: ExpressRequest,
    userId: ObjectID,
    projectIds: ObjectID[],
    // The global permission projectIds came from, so each project skips re-reading it.
    userGlobalAccessPermission?: UserGlobalAccessPermission | null | undefined,
  ): Promise<Dictionary<UserTenantAccessPermission> | null> {
    if (!projectIds.length) {
      return null;
    }

    const isMasterAdmin: boolean =
      (req as OneUptimeRequest).userAuthorization?.isMasterAdmin === true;

    /*
     * Instance-wide "Require SSO to Sign In" forces SSO on every project. Master
     * admins are exempt. Resolved once (cached) rather than per project. A
     * read that fails throws, and the whole request is refused with it
     * (getUserTenantAccessPermissionWithTenantId says why).
     */
    const globalRequireSsoForLogin: boolean = isMasterAdmin
      ? false
      : await GlobalConfigService.getRequireSsoForLogin();

    /*
     * A REQUEST ACROSS THE PERSON'S PROJECTS READS A BOUNDED NUMBER OF ROWS,
     * HOWEVER MANY PROJECTS THEY ARE IN.
     *
     * Every project's row this server does not keep is read first, in one
     * statement: whether it is blocked and its sign-in rules
     * (ProjectService.loadAccessRules). A read that fails throws, and the
     * whole request is refused with it. The questions below are then asked
     * of this server's memory, MULTI_TENANT_PROJECT_LOOKUPS_AT_ONCE projects
     * at a time - each still through its own getter, so a project forgotten
     * meanwhile is read again by itself, and a read that fails refuses the
     * request as before. Last, the person's permission set in every project
     * they may open is read at once (AccessTokenService
     * .getUserTenantAccessPermissions): one read of the cache, and two
     * statements for the sets it does not hold.
     *
     * This used to ask each project's questions at once, with nothing
     * shared: once the cached answers ran out, someone in 300 projects
     * sent 600 reads of the project table together for each such request
     * - and the dashboard's header sends five on every page.
     */
    await ProjectService.loadAccessRules(projectIds);

    // The request's SSO sign-ins are decoded once for all of them.
    const answers: Array<MultiTenantProjectAnswer> =
      await UserMiddleware.withSsoSignInsDecodedOnce(req, () => {
        return UserMiddleware.answerEachProjectOfMultiTenantRequest({
          req,
          userId,
          projectIds,
          isMasterAdmin,
          globalRequireSsoForLogin,
        });
      });

    const memberProjectIds: Array<ObjectID> = projectIds.filter(
      (_projectId: ObjectID, index: number): boolean => {
        return answers[index]?.kind === "member";
      },
    );

    const permissions: Map<string, UserTenantAccessPermission | null> =
      memberProjectIds.length > 0
        ? await AccessTokenService.getUserTenantAccessPermissions(
            userId,
            memberProjectIds,
            { userGlobalAccessPermission },
          )
        : new Map<string, UserTenantAccessPermission | null>();

    let result: Dictionary<UserTenantAccessPermission> | null = null;

    for (let index: number = 0; index < projectIds.length; index++) {
      const projectId: ObjectID = projectIds[index]!;
      const answer: MultiTenantProjectAnswer | undefined = answers[index];

      let permission: UserTenantAccessPermission | null = null;

      if (answer?.kind === "notSignedInWithSso") {
        /*
         * The project stays in the person's project list, so they can be
         * sent to sign in with its SSO, and answers nothing else: the SSO
         * marker alone, weighed alone (#11653). See the helper.
         */
        permission =
          UserPermissionUtil.getSsoSignInAwaitedTenantAccessPermission(
            projectId,
          );
      } else if (answer?.kind === "member") {
        permission =
          permissions.get(projectId.toString().toLowerCase()) || null;
      }

      if (permission) {
        if (!result) {
          result = {};
        }
        result[projectId.toString()] = permission;
      }
    }

    return result;
  }

  /*
   * What a request across projects does with each project
   * (getUserTenantAccessPermissionForMultiTenant), asked
   * MULTI_TENANT_PROJECT_LOOKUPS_AT_ONCE projects at a time.
   */
  private static async answerEachProjectOfMultiTenantRequest(data: {
    req: ExpressRequest;
    userId: ObjectID;
    projectIds: Array<ObjectID>;
    isMasterAdmin: boolean;
    globalRequireSsoForLogin: boolean;
  }): Promise<Array<MultiTenantProjectAnswer>> {
    const { req, userId, isMasterAdmin, globalRequireSsoForLogin } = data;

    return await ArrayUtil.mapWithConcurrency(
      data.projectIds,
      MULTI_TENANT_PROJECT_LOOKUPS_AT_ONCE,
      async (projectId: ObjectID): Promise<MultiTenantProjectAnswer> => {
        // Blocked: left out, as a project the person may not open is.
        if (
          await UserMiddleware.isProjectBlockedFor({
            projectId,
            isMasterAdmin,
          })
        ) {
          return { kind: "leftOut" };
        }

        /*
         * A project that no longer exists is left out, as one the person
         * may not open is: the list of their projects can be a minute
         * behind its deletion. Any other failure to read its rules throws,
         * and the whole request is refused with it, as it is when whether
         * a project is blocked cannot be read.
         */
        const ssoSignIn: ProjectSsoSignIn =
          await UserMiddleware.getProjectSsoSignIn({
            req,
            projectId,
            userId,
            globalRequireSsoForLogin,
          });

        if (ssoSignIn === "unknownProject") {
          return { kind: "leftOut" };
        }

        if (ssoSignIn === "awaited") {
          return { kind: "notSignedInWithSso" };
        }

        return { kind: "member" };
      },
    );
  }

  /*
   * WHETHER A REQUEST HAS MET A PROJECT'S SSO REQUIREMENT, ACROSS PROJECTS.
   *
   * The project requires SSO - itself, or because the whole server does
   * (globalRequireSsoForLogin, read once by the caller; master admins are
   * exempt from it) - and nothing the request carries satisfies it
   * (isSsoSatisfiedForProject): "awaited". The project no longer exists:
   * "unknownProject", which the caller answers - the list of a person's
   * projects can be a minute behind its deletion. A read of a rule that
   * fails otherwise throws, and the caller's request is refused with it
   * (getUserTenantAccessPermissionWithTenantId says why).
   */
  @CaptureSpan()
  public static async getProjectSsoSignIn(data: {
    req: ExpressRequest;
    projectId: ObjectID;
    userId: ObjectID;
    globalRequireSsoForLogin: boolean;
  }): Promise<ProjectSsoSignIn> {
    let projectRequireSsoForLogin: boolean;

    try {
      projectRequireSsoForLogin = await ProjectService.getRequireSsoForLogin(
        data.projectId,
      );
    } catch (err) {
      if (UserMiddleware.isUnknownProject(err)) {
        return "unknownProject";
      }

      throw err;
    }

    // The server's flag is OR'd in, as on the single-tenant path.
    if (!projectRequireSsoForLogin && !data.globalRequireSsoForLogin) {
      return "notRequired";
    }

    // Read with the project's rule; a read that fails throws.
    const requiredSsoProviderId: ObjectID | null =
      await ProjectService.getRequireSsoWithSsoProviderId(data.projectId);

    return (await UserMiddleware.isSsoSatisfiedForProject({
      req: data.req,
      projectId: data.projectId,
      userId: data.userId,
      requiredSsoProviderId: requiredSsoProviderId ?? undefined,
    }))
      ? "signedIn"
      : "awaited";
  }

  /*
   * Of `projectIds`, the ones whose SSO requirement this request has not
   * met (getProjectSsoSignIn), by id in lower case - blocked or not, and
   * with one that no longer exists counted among them. For a route that
   * reads projects as root and answers a person about them (ProjectAPI's
   * list-user-projects): it tells such a session nothing of those projects
   * but what prompts the sign-in (#11653). Their rows are read in one
   * statement first, as a request across projects reads them, and a rule
   * that cannot be read refuses the request.
   */
  @CaptureSpan()
  public static async getProjectsAwaitingSsoSignIn(data: {
    req: ExpressRequest;
    userId: ObjectID;
    projectIds: Array<ObjectID>;
  }): Promise<Set<string>> {
    if (data.projectIds.length === 0) {
      return new Set<string>();
    }

    const isMasterAdmin: boolean =
      (data.req as OneUptimeRequest).userAuthorization?.isMasterAdmin === true;

    // Master admins are exempt from the server's own requirement, as above.
    const globalRequireSsoForLogin: boolean = isMasterAdmin
      ? false
      : await GlobalConfigService.getRequireSsoForLogin();

    await ProjectService.loadAccessRules(data.projectIds);

    // The request's SSO sign-ins are decoded once for all of them.
    const signIns: Array<ProjectSsoSignIn> =
      await UserMiddleware.withSsoSignInsDecodedOnce(data.req, () => {
        return ArrayUtil.mapWithConcurrency(
          data.projectIds,
          MULTI_TENANT_PROJECT_LOOKUPS_AT_ONCE,
          async (projectId: ObjectID): Promise<ProjectSsoSignIn> => {
            return await UserMiddleware.getProjectSsoSignIn({
              req: data.req,
              projectId,
              userId: data.userId,
              globalRequireSsoForLogin,
            });
          },
        );
      });

    const awaited: Set<string> = new Set<string>();

    data.projectIds.forEach((projectId: ObjectID, index: number): void => {
      const signIn: ProjectSsoSignIn | undefined = signIns[index];

      if (signIn === "awaited" || signIn === "unknownProject") {
        awaited.add(projectId.toString().toLowerCase());
      }
    });

    return awaited;
  }
}
