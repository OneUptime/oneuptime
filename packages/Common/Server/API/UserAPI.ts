import Team from "../../Models/DatabaseModels/Team";
import TeamMember from "../../Models/DatabaseModels/TeamMember";
import User from "../../Models/DatabaseModels/User";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Query from "../../Types/BaseDatabase/Query";
import LIMIT_MAX, { DEFAULT_LIMIT } from "../../Types/Database/LimitMax";
import BadDataException from "../../Types/Exception/BadDataException";
import NotFoundException from "../../Types/Exception/NotFoundException";
import { JSONArray, JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import TeamMembersByProject, {
  UserProjectMembership,
} from "../../Utils/TeamMembersByProject";
import Email from "../../Types/Email";
import MasterAdminAuthorization from "../Middleware/MasterAdminAuthorization";
import TeamMemberService from "../Services/TeamMemberService";
import UserAuthenticationStatus from "../../Types/UserAuthenticationStatus";
import UserService, {
  BulkUserProfileImportResult,
  Service as UserServiceType,
} from "../Services/UserService";
import CommonAPI from "./CommonAPI";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  OneUptimeRequest,
} from "../Utils/Express";
import logger, { getLogAttributesFromRequest } from "../Utils/Logger";
import Response from "../Utils/Response";
import FileOwnership from "../Utils/File/FileOwnership";
import BaseAPI from "./BaseAPI";
import UserMiddleware, {
  RequestSession,
} from "../Middleware/UserAuthorization";
import SsoManagedSignIn from "../Utils/SsoManagedSignIn";
import LocalSignInClearing from "../Utils/LocalSignInClearing";
import PendingInviteeProfiles from "../Utils/TeamMember/PendingInviteeProfiles";
import JSONWebTokenData from "../../Types/JsonWebTokenData";
import {
  CLEAR_LOCAL_SIGN_IN_ACTION,
  ClearLocalSignInAnswer,
} from "../../Types/SSO/LocalSignInClearing";
import NotAuthenticatedException from "../../Types/Exception/NotAuthenticatedException";
import { SignInManagement } from "../../Types/SSO/SsoManagedSignIn";
import { TwoFactorAuthSetup } from "../../Types/TwoFactorAuthSetup";
import Reauthentication, {
  ReauthenticationSession,
} from "../Utils/Reauthentication/Reauthentication";
import {
  REAUTHENTICATION_FIELDS,
  ReauthenticationStatus,
  ReauthenticationWebAuthnKind,
  reauthenticationStatusToJSON,
} from "../../Types/Accounts/Reauthentication";
import IdentityRateLimit from "../Middleware/IdentityRateLimit";

const BLANK_PROFILE_PICTURE_PATH: string =
  "/usr/src/Common/UI/Images/users/blank-profile.svg";

export default class UserAPI extends BaseAPI<User, UserServiceType> {
  public constructor() {
    super(User, UserService);

    /*
     * Whether the signed-in person's organization manages how they sign in
     * (Types/SSO/SsoManagedSignIn, #9688, #9763), for User Profile: while it
     * does, the profile has no Security section and names the SSO providers
     * instead; while only some of their projects do, it names the others,
     * which keep their settings theirs. The caller's own answer only - there
     * is no user id to name, so there is none to substitute - and nothing
     * secret in it: the providers' names are what the sign-in pages show
     * anyone, and the projects are the caller's own.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/sign-in-management`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const userId: ObjectID = UserAPI.getCurrentUserId(req);

          const answer: SignInManagement =
            await SsoManagedSignIn.getSignInManagement(userId);

          // It changes the moment a master admin flips the requirement.
          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(req, res, {
            isManagedBySso: answer.isManagedBySso,
            ssoProviderNames: answer.ssoProviderNames,
            localSignInProjectNames: answer.localSignInProjectNames,
          });
        } catch (err) {
          return next(err);
        }
      },
    );

    /*
     * Where the signed-in person stands on two factor authentication
     * (Types/TwoFactorAuthSetup, #9666): whether it is on, and how many
     * second steps are set up behind it, counted as the checks that refuse
     * turning it on with none, or removing the last one, count them. The
     * profile reads it to offer what those checks allow, and to say "Setup
     * needed" rather than "Enabled" over nothing. The caller's own answer
     * only, as above.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/two-factor-auth-status`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const userId: ObjectID = UserAPI.getCurrentUserId(req);

          const setup: TwoFactorAuthSetup =
            await UserService.getTwoFactorAuthSetup(userId);

          // A stale "Not enabled" after turning it on reads as a button that did nothing.
          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(req, res, {
            status: setup.status,
            verifiedMethodCount: setup.verifiedMethodCount,
          });
        } catch (err) {
          return next(err);
        }
      },
    );

    /*
     * CONFIRM IT'S YOU (#10155, Types/Accounts/Reauthentication).
     *
     * A change to how its person signs in - a new password or address, a
     * passkey, a key or an authenticator app added or removed, unused
     * backup codes replaced, two-factor authentication turned off - waits
     * until the session asking for it has confirmed it's its person's
     * (Utils/Reauthentication). These three routes are how it does:
     *
     *   - GET: where the session stands - confirmed until when, and what the
     *     account confirms with - for the Dashboard's prompt. Nothing secret
     *     in it: what the account has set up, which its own pages list;
     *   - POST: a confirmation - the password, with the second step while
     *     two-factor authentication is on, or a passkey - checked as a
     *     sign-in checks it, rate limited, and counted for the session: too
     *     many wrong ones sign that session out, never anybody else;
     *   - POST webauthn-options: the options for a key's prompt, for the
     *     session's account and kept for the session.
     *
     * The caller's own session only, from its access token: there is no
     * user id or session id to name, so there is none to substitute. An API
     * key, an MCP client and a workflow have no session, and are refused.
     * The body - a password, a code - is never logged.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/reauthentication`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const session: ReauthenticationSession =
            Reauthentication.getSessionOf(
              await CommonAPI.getDatabaseCommonInteractionProps(req),
            );

          const status: ReauthenticationStatus =
            await Reauthentication.getStatus(session);

          // A confirmation runs out: a stale "confirmed" would ask nothing and fail.
          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(
            req,
            res,
            reauthenticationStatusToJSON(status) as unknown as JSONObject,
          );
        } catch (err) {
          return next(err);
        }
      },
    );

    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/reauthentication`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const session: ReauthenticationSession =
            Reauthentication.getSessionOf(props);

          const body: JSONObject = UserAPI.getBodyObject(req);

          const answer: { confirmedUntil: Date } =
            await Reauthentication.confirm({
              session: session,
              proof: {
                password: UserAPI.getBodyText(
                  body,
                  REAUTHENTICATION_FIELDS.password,
                ),
                code: UserAPI.getBodyText(body, REAUTHENTICATION_FIELDS.code),
                backupCode: UserAPI.getBodyText(
                  body,
                  REAUTHENTICATION_FIELDS.backupCode,
                ),
                securityKeyCredential:
                  body[REAUTHENTICATION_FIELDS.securityKeyCredential] ||
                  undefined,
                passkeyCredential:
                  body[REAUTHENTICATION_FIELDS.passkeyCredential] || undefined,
              },
              clientIp: IdentityRateLimit.resolveClientIp(req),
              requestOrigin: props.requestOrigin,
            });

          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(req, res, {
            confirmedUntil: answer.confirmedUntil.toISOString(),
          });
        } catch (err) {
          return next(err);
        }
      },
    );

    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/reauthentication/webauthn-options`,
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const session: ReauthenticationSession =
            Reauthentication.getSessionOf(
              await CommonAPI.getDatabaseCommonInteractionProps(req),
            );

          const answer: { options: unknown } =
            await Reauthentication.getWebAuthnOptions({
              session: session,
              kind: UserAPI.getBodyObject(req)[
                REAUTHENTICATION_FIELDS.webAuthnKind
              ] as ReauthenticationWebAuthnKind,
              clientIp: IdentityRateLimit.resolveClientIp(req),
            });

          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(req, res, {
            options: answer.options as JSONObject,
          });
        } catch (err) {
          return next(err);
        }
      },
    );

    /*
     * Bulk-updates (and optionally creates) user profiles from a CSV uploaded
     * in Admin Dashboard > Users. Master-admin session only: every modified
     * existing user is emailed with the fields changed, and phone numbers
     * entered here are tracked as admin-added and never marked verified.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/bulk-update-profiles`,
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const body: JSONObject = UserAPI.getBodyObject(req);
          const csvText: string | undefined = UserAPI.getBodyText(
            body,
            "csvText",
          );

          if (!csvText || !csvText.trim()) {
            throw new BadDataException("CSV content is required.");
          }

          const createMissingUsers: boolean =
            body["createMissingUsers"] === true;

          const actorUserId: ObjectID =
            await UserAPI.getMasterAdminSessionUserId(req);

          const result: BulkUserProfileImportResult =
            await UserService.bulkUpdateOrCreateProfiles({
              csvText: csvText,
              createMissingUsers: createMissingUsers,
              actorUserId: actorUserId,
            });

          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(
            req,
            res,
            result as unknown as JSONObject,
          );
        } catch (err) {
          return next(err);
        }
      },
    );

    /*
     * Every project one user belongs to, one row per project, for the Admin
     * Dashboard's User > Projects page.
     *
     * There is no CRUD list that answers this. `GET /team-member` scoped to a
     * user returns MEMBERSHIPS - a (user, team) pair - so a user on three teams
     * of one project comes back as three rows and reads as three projects. This
     * endpoint folds those into one row per project carrying every team the
     * user is on there, which is both what the page renders and what any
     * caller asking "which projects is this person in?" actually wants.
     *
     * Master-admin only: it deliberately reads across every tenant, which is
     * exactly what no project-scoped caller is allowed to do. The middleware is
     * the gate; the read below runs as root because a master admin is not a
     * member of the projects being listed and so has no tenant permissions to
     * read them with.
     *
     * The gate accepts the instance-wide master API key as well as a
     * master-admin session, because the caller asking "which projects is this
     * person in?" is typically a script rather than somebody with a browser
     * open. That is a widening, so it is worth being explicit about why it is
     * the right one HERE and not on the routes below: this endpoint only reads,
     * and it reads nothing the key does not already reach through
     * POST /team-member/get-list, which any master-key caller can call today
     * (untenanted, so cross-project) to assemble the same answer one membership
     * at a time. The key buys convenience and correct paging, not new reach.
     *
     * The writes below stay on the session-only middleware. A leaked static key
     * that can list memberships is a disclosure of what it could already
     * disclose; one that can remove a user from a project, set their password or
     * mail them a reset link is a headless account takeover.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/:userId/projects`,
      MasterAdminAuthorization.isAuthorizedMasterAdminOrMasterApiKeyMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const userId: ObjectID = UserAPI.getUserIdFromParams(req);

          const memberships: Array<TeamMember> = await TeamMemberService.findBy(
            {
              query: {
                userId: userId,
              },
              select: {
                _id: true,
                projectId: true,
                teamId: true,
                hasAcceptedInvitation: true,
                createdAt: true,
                project: {
                  _id: true,
                  name: true,
                  slug: true,
                },
                team: {
                  _id: true,
                  name: true,
                },
              },
              limit: LIMIT_MAX,
              skip: 0,
              sort: {},
              props: {
                isRoot: true,
              },
            },
          );

          const rows: Array<UserProjectMembership> =
            TeamMembersByProject.sortByProjectName(
              TeamMembersByProject.groupByProject(memberships),
            );

          const skip: number = UserAPI.getPositiveIntegerParam(
            req.query["skip"],
            0,
          );
          const limit: number = UserAPI.getPositiveIntegerParam(
            req.query["limit"],
            DEFAULT_LIMIT,
          );

          const page: Array<UserProjectMembership> = rows.slice(
            skip,
            skip + limit,
          );

          return Response.sendJsonArrayResponse(
            req,
            res,
            page.map((row: UserProjectMembership) => {
              return UserAPI.serializeUserProjectMembership(userId, row);
            }),
            new PositiveNumber(rows.length),
          );
        } catch (err) {
          return next(err);
        }
      },
    );

    /*
     * Removes one user from one project - every team they belong to in it - in
     * a single call.
     *
     * A row on the User > Projects page is a project, so "remove" there means
     * "remove from the project". Doing that as N separate DELETEs from the
     * browser is not equivalent: TeamMemberService.onBeforeDelete refuses to
     * remove the last accepted member of a team that shouldHaveAtLeastOneMember
     * (the Owners team), and it refuses per request - so a client-side loop
     * deletes every other membership first and only then reports the failure,
     * leaving the user stripped of the teams the admin was just told they had
     * not lost. One deleteBy over the whole set runs that guard against all of
     * the user's memberships in the project before anything is deleted.
     *
     * This is the master-admin twin of
     * POST /team-member/remove-user-from-project, which takes its project from
     * the request's tenant. A master admin is not a member of the project and
     * sends no tenant, so the project is named in the body here - the
     * master-admin middleware, not a tenant, is what authorizes the call.
     *
     * The delete runs with the CALLER'S props rather than as root, so the
     * Owners-team and SCIM Push Groups guards still apply: a master admin can
     * remove people, but not leave a project ownerless or fight the customer's
     * identity provider behind its back.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/:userId/remove-from-project`,
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const userId: ObjectID = UserAPI.getUserIdFromParams(req);

          const projectIdParam: string = (
            (req.body?.["projectId"] as string) || ""
          ).trim();

          if (!projectIdParam) {
            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException("Project ID is required"),
            );
          }

          ObjectID.validateUUID(projectIdParam);

          const props: DatabaseCommonInteractionProps =
            await CommonAPI.getDatabaseCommonInteractionProps(req);

          const numberOfMembershipsDeleted: number =
            await TeamMemberService.deleteBy({
              query: {
                userId: userId,
                projectId: new ObjectID(projectIdParam),
              } as Query<TeamMember>,
              limit: LIMIT_MAX,
              skip: 0,
              props: props,
            });

          return Response.sendJsonObjectResponse(req, res, {
            numberOfMembershipsDeleted: numberOfMembershipsDeleted,
          });
        } catch (err) {
          return next(err);
        }
      },
    );

    /*
     * How one user can sign in, for Admin Dashboard > User > Authentication.
     *
     * A dedicated endpoint rather than extra columns on the CRUD read, because
     * the interesting fact -- "does this account have a password at all?" --
     * cannot be answered from the CRUD API without shipping the password
     * column itself. A master admin bypasses column read permissions, so
     * selecting `password` in the browser would put every user's scrypt digest
     * in a page's network tab. The booleans below are derived server-side and
     * nothing secret crosses the wire.
     */
    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/:userId/authentication-status`,
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const userId: ObjectID = UserAPI.getUserIdFromParams(req);

          const status: UserAuthenticationStatus =
            await UserService.getAuthenticationStatus(userId);

          /*
           * Whether an account has a password is exactly the sort of answer a
           * shared cache must not keep -- and it changes the moment either
           * action below is used.
           */
          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(
            req,
            res,
            status as unknown as JSONObject,
          );
        } catch (err) {
          return next(err);
        }
      },
    );

    /*
     * Set a user's password on their behalf.
     *
     * Master-admin only, and deliberately its own route rather than a PUT to
     * /user/:id with a password in it. That generic write would work -- a
     * master admin bypasses the password column's `update: [CurrentUser]` ACL
     * -- but nothing about the URL would say so, the password policy could not
     * be enforced, and the payload would have to be a hand-serialized
     * HashedString. Here the gate is a middleware anyone can grep for, and the
     * body is a plain string.
     *
     * Session revocation and the "Password Changed." email happen in
     * UserService's update hook, not here, so they cannot be forgotten by a
     * caller and cannot fire twice.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/:userId/set-password`,
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const userId: ObjectID = UserAPI.getUserIdFromParams(req);

          const password: unknown = req.body?.["password"];

          /*
           * Type-checked rather than cast. `as string` on a JSON body is a
           * lie the moment somebody posts {"password": {...}} or a number, and
           * the value flows into the hasher.
           */
          if (typeof password !== "string") {
            throw new BadDataException("Password is required");
          }

          await UserAPI.assertMasterAdminConfirmed(req);

          await UserService.setPassword({
            userId: userId,
            password: password,
          });

          return Response.sendEmptySuccessResponse(req, res);
        } catch (err) {
          return next(err);
        }
      },
    );

    /*
     * Email the user a link that lets them choose their own password.
     *
     * The counterpart to setting one for them: it never puts the operator in
     * possession of the user's credentials, which is the better default when
     * the point is simply to get somebody back into a locked-out account. The
     * link is the same one /forgot-password sends, redeemed by the same page.
     * A user with no password yet - one a master admin has just created
     * (Users > Create User, #9139) - is sent a link to set their first one
     * instead (Types/Accounts/SetPasswordLink).
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/:userId/send-password-reset-link`,
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const userId: ObjectID = UserAPI.getUserIdFromParams(req);

          const email: Email = await UserService.sendPasswordResetLink({
            userId: userId,
          });

          /*
           * Echoed back so the page can say where the link went. The caller is
           * a master admin who can already read this user's email through the
           * CRUD API, so this discloses nothing new.
           */
          return Response.sendJsonObjectResponse(req, res, {
            email: email.toString(),
          });
        } catch (err) {
          return next(err);
        }
      },
    );

    /*
     * A link to set their first password, for the master admin to send the
     * user themselves: Create User's way out when the email with it could
     * not be sent (#9139). Session-only, like every write here, and refused
     * for an account that has a password (UserService.getSetPasswordLink).
     * The link is a bearer credential until it is spent, so it goes in the
     * response body only, and is never logged.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/:userId/set-password-link`,
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const userId: ObjectID = UserAPI.getUserIdFromParams(req);

          // The link signs its holder in to the account: theirs to confirm.
          await UserAPI.assertMasterAdminConfirmed(req);

          const setPasswordLink: { link: string; email: Email } =
            await UserService.getSetPasswordLink({
              userId: userId,
            });

          return Response.sendJsonObjectResponse(req, res, {
            link: setPasswordLink.link,
            email: setPasswordLink.email.toString(),
          });
        } catch (err) {
          return next(err);
        }
      },
    );

    /*
     * Require -- or stop requiring -- two factor auth for one user.
     *
     * Master-admin only, and its own route rather than a PUT to /user/:id
     * carrying `enableTwoFactorAuth` for a reason that is not cosmetic: the
     * generic write would succeed (a master admin bypasses the column's ACL)
     * but it would NOT revoke the user's sessions, so "two factor auth is now
     * required" would be a promise the product silently failed to keep for
     * everybody already signed in. That revocation lives in
     * UserService.setTwoFactorAuthRequired, where a caller cannot forget it.
     *
     * Session-only middleware, deliberately. This route WRITES, and the
     * instance-wide master API key is scoped to reads for exactly this class
     * of reason: a leaked static key that can read discloses, but one that can
     * turn two factor auth off across every account on the instance is an
     * account takeover with the safety catch removed.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/:userId/set-two-factor-auth-required`,
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const userId: ObjectID = UserAPI.getUserIdFromParams(req);

          const isRequired: unknown = req.body?.["isRequired"];

          /*
           * Type-checked rather than cast, and the check has to be `typeof`
           * rather than truthiness. `Boolean(req.body["isRequired"])` would
           * read a missing field, a null, or the string "false" as a request
           * to turn the requirement OFF -- silently weakening an account's
           * security in response to a malformed call.
           */
          if (typeof isRequired !== "boolean") {
            throw new BadDataException(
              "isRequired is required and must be a boolean.",
            );
          }

          /*
           * Stopping the requirement takes a step out of someone's sign-in,
           * and waits for a confirmation (#10216); requiring it only adds
           * one, and asks nothing.
           */
          if (!isRequired) {
            await UserAPI.assertMasterAdminConfirmed(req);
          }

          await UserService.setTwoFactorAuthRequired({
            userId: userId,
            isRequired: isRequired,
          });

          return Response.sendEmptySuccessResponse(req, res);
        } catch (err) {
          return next(err);
        }
      },
    );

    /*
     * Clear everything one user has set up for two factor auth.
     *
     * This is the lost-device escape hatch. Two factor auth is self-service
     * everywhere else in the product, which works right up until the phone
     * holding the authenticator is gone: the user cannot produce a code, so
     * they cannot sign in, so they cannot reach the page that would let them
     * enrol a new one. Somebody outside the account has to be able to cut the
     * knot.
     *
     * It does NOT turn the requirement off -- see
     * UserService.resetTwoFactorAuth. Reset means "start again from a fresh QR
     * code", not "you may now sign in with a password alone", and an operator
     * helping with a lost phone should not have to notice that they had just
     * downgraded the account.
     *
     * Takes no body: there is nothing to configure, and a route that ignores
     * its body cannot be steered by one.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/:userId/reset-two-factor-auth`,
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const userId: ObjectID = UserAPI.getUserIdFromParams(req);

          await UserAPI.assertMasterAdminConfirmed(req);

          await UserService.resetTwoFactorAuth({
            userId: userId,
          });

          return Response.sendEmptySuccessResponse(req, res);
        } catch (err) {
          return next(err);
        }
      },
    );

    /*
     * Clear one person's sign-in settings (#9762, Types/SSO/
     * LocalSignInClearing): their password and its links, passkeys and
     * security keys, authenticator apps, backup codes and two-factor
     * authentication, with their sessions not signed in with SSO. It cannot
     * be undone, and the Authentication page asks first.
     *
     * Session-only middleware, like every write here: a leaked static key
     * that could strip people's sign-in would be a lockout of everyone. The
     * master admin is the session's own person, never one named in the
     * body; their own account is refused (LocalSignInClearing says why), and
     * another master admin's only with `isMasterAdminConfirmed: true` - the
     * dialog sends it only after naming them as one. Type-checked, so a
     * string "true" confirms nothing.
     */
    this.router.post(
      `${new this.entityType().getCrudApiPath()?.toString()}/:userId/${CLEAR_LOCAL_SIGN_IN_ACTION}`,
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const userId: ObjectID = UserAPI.getUserIdFromParams(req);
          const clearedByUserId: ObjectID =
            await UserAPI.getMasterAdminSessionUserId(req);

          const isMasterAdminConfirmed: unknown =
            req.body?.["isMasterAdminConfirmed"];

          if (
            isMasterAdminConfirmed !== undefined &&
            typeof isMasterAdminConfirmed !== "boolean"
          ) {
            throw new BadDataException(
              "Say whether you confirm clearing a master admin's sign-in settings with true or false (isMasterAdminConfirmed).",
            );
          }

          await UserAPI.assertMasterAdminConfirmed(req);

          const answer: ClearLocalSignInAnswer =
            await LocalSignInClearing.clearForPerson({
              userId: userId,
              clearedByUserId: clearedByUserId,
              isMasterAdminConfirmed: isMasterAdminConfirmed === true,
            });

          return Response.sendJsonObjectResponse(
            req,
            res,
            answer as unknown as JSONObject,
          );
        } catch (err) {
          return next(err);
        }
      },
    );

    this.router.get(
      `${new this.entityType().getCrudApiPath()?.toString()}/profile-picture/:userId`,
      async (req: ExpressRequest, res: ExpressResponse) => {
        const userIdParam: string | undefined = req.params["userId"];

        if (!userIdParam) {
          return this.sendBlankProfile(req, res);
        }

        let userId: ObjectID;

        try {
          userId = new ObjectID(userIdParam);
        } catch {
          return this.sendBlankProfile(req, res);
        }

        try {
          /*
           * A person's picture is shown to those who know them: themselves,
           * a master admin, and the people of a project they have joined -
           * never to a project that has only invited them, nor to anyone
           * holding their id (#9823, PendingInviteeProfiles.maySeePicture).
           * Everyone else gets the blank picture a person with none has.
           */
          const reader: JSONWebTokenData | null =
            await UserMiddleware.getSessionUser(req);

          if (
            !(await PendingInviteeProfiles.maySeePicture({
              personUserId: userId,
              reader: reader
                ? {
                    userId: reader.userId,
                    isMasterAdmin: reader.isMasterAdmin === true,
                  }
                : null,
            }))
          ) {
            return this.sendBlankProfile(req, res);
          }

          const profilePictureSelect: {
            profilePictureFile: {
              _id: boolean;
              file: boolean;
              fileType: boolean;
              name: boolean;
              createdByUserId: boolean;
            };
          } = {
            profilePictureFile: {
              _id: true,
              file: true,
              fileType: true,
              name: true,
              // Only a picture the user uploaded is served. See below.
              createdByUserId: true,
            },
          };

          const userById: User | null = await UserService.findOneBy({
            query: {
              _id: userId,
            },
            select: profilePictureSelect,
            props: {
              isRoot: true,
            },
          });

          /*
           * Anyone may ask for a person's picture, so it is served only
           * when it is a file that person uploaded (FileOwnership): no
           * other file can be read here by its id. Anything else reads as
           * no picture at all.
           */
          if (
            userById &&
            userById.profilePictureFile &&
            FileOwnership.isFileOfUser(userById.profilePictureFile, userId)
          ) {
            Response.setNoCacheHeaders(res);
            return Response.sendFileResponse(
              req,
              res,
              userById.profilePictureFile,
            );
          }

          return this.sendBlankProfile(req, res);
        } catch (error) {
          logger.error(error, getLogAttributesFromRequest(req as any));
          return this.sendBlankProfile(req, res);
        }
      },
    );
  }

  /**
   * The `:userId` in the path, rejected loudly if it is not a uuid.
   *
   * Validating rather than trusting matters even behind the master-admin gate:
   * the value flows into a query, and a malformed id should fail as bad input
   * rather than reach the database layer.
   */
  /*
   * The signed-in person, as the validated access token names them
   * (UserMiddleware.getUserMiddleware): never an id from the request.
   */
  private static getCurrentUserId(req: ExpressRequest): ObjectID {
    const userId: ObjectID | undefined = (req as OneUptimeRequest)
      .userAuthorization?.userId;

    if (!userId) {
      throw new NotAuthenticatedException(
        "Sign in to see how you sign in to OneUptime.",
      );
    }

    return userId;
  }

  // A request's JSON body, or an empty one: whatever the caller sent.
  private static getBodyObject(req: ExpressRequest): JSONObject {
    const body: unknown = req.body;

    return body && typeof body === "object" && !Array.isArray(body)
      ? (body as JSONObject)
      : {};
  }

  // A text field of a body, or undefined when it is not one.
  private static getBodyText(
    body: JSONObject,
    field: string,
  ): string | undefined {
    const value: unknown = body[field];

    return typeof value === "string" ? value : undefined;
  }

  /*
   * A MASTER ADMIN'S CHANGE TO HOW SOMEONE SIGNS IN WAITS UNTIL THEIR
   * SESSION CONFIRMS IT'S THEM (#10216, Utils/Reauthentication).
   *
   * Set Password, a link to set a first password, resetting two-factor
   * authentication, no longer requiring it and clearing someone's sign-in
   * settings each hand an account to whoever asks, or take a step out of
   * its sign-in. Whoever held a master admin's session - a laptop left
   * unlocked, a stolen cookie - could do any of them to anyone on the
   * server without their password. Now each is refused until the master
   * admin's own session has confirmed it's theirs, with their own password
   * and second step or their passkey, and goes through once it has: the
   * Admin Dashboard asks, and sends it again (Common/UI/Utils/
   * Reauthentication). Asked once the request is known to be well formed,
   * before anything is read, written or sent.
   *
   * These routes take a master admin's session only, never the master API
   * key (MasterAdminAuthorization), and the check refuses a request with no
   * session in any case.
   */
  private static async assertMasterAdminConfirmed(
    req: ExpressRequest,
  ): Promise<void> {
    await MasterAdminAuthorization.assertSessionConfirmed(req);
  }

  /*
   * The master admin a master-admin route was asked by, as their session
   * names them (UserMiddleware.readRequestSession, as MasterAdminAuthorization
   * read it before the handler, which sets no userAuthorization for the
   * handler to read): never an id from the request.
   */
  private static async getMasterAdminSessionUserId(
    req: ExpressRequest,
  ): Promise<ObjectID> {
    const session: RequestSession =
      await UserMiddleware.readRequestSession(req);

    if (session.kind !== "user" || !session.session.userId) {
      throw new NotAuthenticatedException(
        "Sign in as a master admin to clear someone's sign-in settings.",
      );
    }

    return new ObjectID(session.session.userId.toString());
  }

  private static getUserIdFromParams(req: ExpressRequest): ObjectID {
    const userIdParam: string = ((req.params["userId"] as string) || "").trim();

    if (!userIdParam) {
      throw new BadDataException("User ID is required");
    }

    ObjectID.validateUUID(userIdParam);

    return new ObjectID(userIdParam);
  }

  /**
   * A non-negative integer from a query string, or the fallback.
   *
   * Anything unparseable (missing, "abc", "-5", "1e9999") falls back rather
   * than becoming NaN - a NaN skip/limit turns Array.slice into "return
   * everything from 0", which would silently ignore paging instead of failing.
   */
  private static getPositiveIntegerParam(
    value: unknown,
    fallback: number,
  ): number {
    if (value === undefined || value === null || value === "") {
      return fallback;
    }

    const parsed: number = Number(value.toString());

    if (!Number.isFinite(parsed) || !Number.isInteger(parsed) || parsed < 0) {
      return fallback;
    }

    return parsed;
  }

  /**
   * One grouped row as JSON.
   *
   * The row is sent as a TeamMember - the model the row is built from, and the
   * one the Admin Dashboard's table is typed against - carrying the project it
   * stands for. The aggregate fields (`teams`, the counts) are not columns of
   * TeamMember, so they are attached after serialization; the client reads them
   * off the raw JSON before hydrating the model.
   */
  private static serializeUserProjectMembership(
    userId: ObjectID,
    row: UserProjectMembership,
  ): JSONObject {
    const teamMember: TeamMember = new TeamMember();

    if (row.id) {
      teamMember._id = row.id;
    }

    teamMember.userId = userId;
    teamMember.hasAcceptedInvitation = row.hasAcceptedInvitation;

    if (row.projectId) {
      teamMember.projectId = row.projectId;
    }

    if (row.project) {
      teamMember.project = row.project;
    }

    if (row.joinedAt) {
      teamMember.createdAt = row.joinedAt;
    }

    const json: JSONObject = BaseModel.toJSON(teamMember, TeamMember);

    json["teams"] = BaseModel.toJSONArray(row.teams, Team) as JSONArray;
    json["teamCount"] = row.teams.length;
    json["pendingTeamCount"] = row.pendingTeamCount;
    json["teamMemberIds"] = [...row.teamMemberIds];

    return json;
  }

  private sendBlankProfile(req: ExpressRequest, res: ExpressResponse): void {
    Response.setNoCacheHeaders(res);

    try {
      Response.sendFileByPath(req, res, BLANK_PROFILE_PICTURE_PATH);
    } catch (error) {
      logger.error(error, getLogAttributesFromRequest(req as any));
      Response.sendErrorResponse(
        req,
        res,
        new NotFoundException("User profile picture not found"),
      );
    }
  }
}
