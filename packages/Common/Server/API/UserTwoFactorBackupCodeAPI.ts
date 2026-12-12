import ObjectID from "../../Types/ObjectID";
import Hostname from "../../Types/API/Hostname";
import Protocol from "../../Types/API/Protocol";
import Route from "../../Types/API/Route";
import URL from "../../Types/API/URL";
import OneUptimeDate from "../../Types/Date";
import EmailTemplateType from "../../Types/Email/EmailTemplateType";
import { DashboardRoute } from "../../ServiceRoute";
import DatabaseConfig from "../DatabaseConfig";
import MailService from "../Services/MailService";
import ProductBrandingText from "../Utils/ProductBrandingText";
import RequestOriginUtil, {
  DEFAULT_EMAIL_TIMEZONE,
} from "../Utils/RequestOrigin/RequestOriginUtil";
import SsoManagedSignIn from "../Utils/SsoManagedSignIn";
import RequestOrigin from "../../Types/RequestOrigin";
import UserService from "../Services/UserService";
import User from "../../Models/DatabaseModels/User";
import UserMiddleware from "../Middleware/UserAuthorization";
import UserTwoFactorBackupCodeService, {
  Service as UserTwoFactorBackupCodeServiceType,
  TwoFactorBackupCodeStatus,
} from "../Services/UserTwoFactorBackupCodeService";
import TwoFactorBackupCode from "../Utils/TwoFactorBackupCode";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  OneUptimeRequest,
} from "../Utils/Express";
import BaseAPI from "./BaseAPI";
import UserTwoFactorBackupCode from "../../Models/DatabaseModels/UserTwoFactorBackupCode";
import NotAuthenticatedException from "../../Types/Exception/NotAuthenticatedException";
import UserType from "../../Types/UserType";
import Response from "../Utils/Response";
import logger from "../Utils/Logger";
import Reauthentication from "../Utils/Reauthentication/Reauthentication";
import CommonAPI from "./CommonAPI";

/**
 * The two routes a signed-in user needs to manage their recovery codes.
 *
 * Both act on the CALLER's own codes and nobody else's. There is deliberately
 * no `:userId` parameter anywhere here: the owner is read from the validated
 * access token, so there is no id for a caller to substitute and no ownership
 * check to get wrong. `UserMiddleware.getUserMiddleware` is what puts it
 * there.
 */
export default class UserTwoFactorBackupCodeAPI extends BaseAPI<
  UserTwoFactorBackupCode,
  UserTwoFactorBackupCodeServiceType
> {
  public constructor() {
    super(UserTwoFactorBackupCode, UserTwoFactorBackupCodeService);

    const crudApiPath: string =
      new this.entityType().getCrudApiPath()?.toString() || "";

    /*
     * Mint a fresh set and return the plaintext codes.
     *
     * THIS RESPONSE IS THE ONLY COPY. Nothing is stored but keyed digests, so
     * if the user closes the tab the codes are gone -- not recoverable by
     * them, by an operator, or by anybody with the database. The UI is
     * expected to make that unmissable, and the count of a previous set is
     * returned alongside so the page can say what was just invalidated.
     *
     * It is a POST because it is destructive: calling it throws away every
     * code the user was previously holding. A GET that silently voided a
     * printed list -- on a browser prefetch, say -- would be a lockout with no
     * user action behind it.
     *
     * NOT gated on `enableTwoFactorAuth`. Generating codes before turning two
     * factor auth on is the sensible order to do it in, and refusing here
     * would push users into the exact sequence -- enable first, find recovery
     * later -- that produces the lost-device support ticket this whole feature
     * exists to prevent.
     */
    this.router.post(
      `${crudApiPath}/generate`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const userId: ObjectID =
            UserTwoFactorBackupCodeAPI.getCurrentUserId(req);

          /*
           * Backup codes stand in for a second step that guards a password
           * or an emailed link, and the server signs somebody whose sign-in
           * is managed by single sign-on in with neither (SsoManagedSignIn,
           * #9688): none are minted for them. Before the codes they hold are
           * thrown away.
           */
          await SsoManagedSignIn.assertMayChangeLocalSignIn(userId);

          const previousStatus: TwoFactorBackupCodeStatus =
            await UserTwoFactorBackupCodeService.getStatusForUser({
              userId: userId,
            });

          /*
           * A new set voids every code still unused, and is ten second steps
           * of its own - with the password, ten ways in. So a set in place of
           * codes still unused waits until the session has confirmed it's
           * its person's (#10155), the step "re-prompting for the password
           * here" below waited for. A first set, or one in place of codes all
           * spent, takes nothing from anyone, and is what the sign-in page
           * and the mobile app offer the moment a sign-in with a second step
           * finishes with none left: it asks nothing, and its owner is still
           * emailed.
           */
          if (previousStatus.unused > 0) {
            await Reauthentication.assertConfirmed(
              await CommonAPI.getDatabaseCommonInteractionProps(req),
            );
          }

          const codes: Array<string> =
            await UserTwoFactorBackupCodeService.regenerateForUser({
              userId: userId,
            });

          /*
           * The codes themselves are NEVER logged -- they are sign-in
           * credentials, and logger output reaches stdout, the recent-log
           * buffer and telemetry at once. The fact that a set was minted is
           * worth recording: it is how an operator later reconstructs "who
           * invalidated the codes this user says they had".
           */
          logger.info(
            `Two factor backup codes regenerated for user: ${userId.toString()}`,
          );

          /*
           * Tell the account holder, at their address rather than in this
           * browser.
           *
           * This route is the destructive one. It used to have a session
           * alone -- no password, no second factor -- in front of it, so a
           * stolen session could void every recovery code the user held and
           * leave no trace the owner would ever look at. Replacing unused
           * codes now waits for the session to confirm it's its person's
           * (#10155, above); a first set does not, and the mail is how its
           * owner hears of it.
           *
           * The mail makes either visible, which is the same bargain
           * `sendTwoFactorBackupCodeUsedEmail` strikes on the login path.
           *
           * Detached and never awaited: an unreachable mail server must not
           * fail a regeneration that has already replaced the user's codes,
           * because the response carries the only copy of the new ones.
           */
          UserTwoFactorBackupCodeAPI.notifyCodesRegenerated({
            userId: userId,
            newCodeCount: codes.length,
            origin: RequestOriginUtil.fromRequest(req),
          }).catch((err: Error) => {
            logger.error(err);
          });

          return Response.sendJsonObjectResponse(req, res, {
            /*
             * Hyphenated for the page to render as-is. The verify route
             * normalizes whatever comes back, so a user may type them with
             * the hyphen, without it, or with whatever spacing their password
             * manager pasted in.
             */
            codes: codes.map((code: string) => {
              return TwoFactorBackupCode.formatForDisplay(code);
            }),
            replacedCodeCount: previousStatus.total,
          });
        } catch (err) {
          return next(err);
        }
      },
    );

    /*
     * How many codes the caller has left.
     *
     * Carries no code material of any kind -- three numbers and a date -- so
     * it is safe for the profile page to poll and safe to render anywhere a
     * session already exists.
     */
    this.router.get(
      `${crudApiPath}/status`,
      UserMiddleware.getUserMiddleware,
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const userId: ObjectID =
            UserTwoFactorBackupCodeAPI.getCurrentUserId(req);

          const status: TwoFactorBackupCodeStatus =
            await UserTwoFactorBackupCodeService.getStatusForUser({
              userId: userId,
            });

          /*
           * A stale "you have 8 codes left" served out of a browser cache
           * after the user has just regenerated is a user who thinks the
           * button did nothing.
           */
          Response.setNoCacheHeaders(res);

          return Response.sendJsonObjectResponse(req, res, {
            total: status.total,
            unused: status.unused,
            generatedAt: status.generatedAt
              ? status.generatedAt.toISOString()
              : null,
          });
        } catch (err) {
          return next(err);
        }
      },
    );
  }

  /**
   * Mail the owner that their backup codes were replaced.
   *
   * Separate from the handler so the handler stays readable, and `private
   * static` because nothing outside this route should be announcing a
   * regeneration that did not happen here.
   *
   * Reads the address itself rather than taking it from the request: the only
   * thing the caller proved is which user they are, and the address this goes
   * to has to be the one on the account, not one they supplied.
   */
  private static async notifyCodesRegenerated(data: {
    userId: ObjectID;
    newCodeCount: number;
    // The request that replaced the codes: where it came from.
    origin?: RequestOrigin | undefined;
  }): Promise<void> {
    const user: User | null = await UserService.findOneById({
      id: data.userId,
      select: {
        email: true,
        timezone: true,
        clockFormat: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!user || !user.email) {
      return;
    }

    const host: Hostname = await DatabaseConfig.getHost();
    const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

    await MailService.sendMail({
      toEmail: user.email,
      subject: `Your ${ProductBrandingText.getProductName()} two factor backup codes were replaced`,
      isSubjectLiteral: true,
      templateType: EmailTemplateType.TwoFactorBackupCodesRegenerated,
      vars: {
        /*
         * In the account's own zone and on its own clock (#10304), as the
         * request's time beside it: the server's zone said another hour.
         */
        generatedAt: OneUptimeDate.getDateAsFormattedStringInTimezone({
          date: OneUptimeDate.getCurrentDate(),
          timezone: user.timezone || DEFAULT_EMAIL_TIMEZONE,
          use12HourFormat: OneUptimeDate.getPrefers12HourFormatFor(user),
        }),
        newCodeCount: data.newCodeCount.toString(),
        twoFactorAuthUrl: new URL(
          httpProtocol,
          host,
          new Route(DashboardRoute.toString()).addRoute(
            "/user-profile/two-factor-auth",
          ),
        ).toString(),
        homeUrl: new URL(httpProtocol, host).toString(),
        /*
         * Which address, place and device replaced the codes: a stolen
         * session can, and this is how the owner tells.
         */
        ...RequestOriginUtil.getEmailVars({
          origin: data.origin,
          timezone: user.timezone,
          clockFormat: user.clockFormat,
        }),
      },
    });
  }

  /**
   * The signed-in caller, from the token the middleware validated.
   *
   * Throws rather than returning null: every route in this file acts on the
   * caller's own credentials, so "no caller" is not a case any of them can
   * meaningfully proceed with. The middleware ahead of them should already
   * have refused, which makes this a second lock rather than the first.
   */
  private static getCurrentUserId(req: ExpressRequest): ObjectID {
    const oneUptimeReq: OneUptimeRequest = req as OneUptimeRequest;

    if (
      oneUptimeReq.apiKeyName ||
      oneUptimeReq.apiKeyId ||
      oneUptimeReq.userType === UserType.API ||
      Boolean(oneUptimeReq.mcpOAuth)
    ) {
      throw new NotAuthenticatedException(
        "API keys and delegated tokens cannot manage two-factor backup codes. Sign in to your session instead.",
      );
    }

    const userId: ObjectID | undefined = oneUptimeReq.userAuthorization?.userId;

    if (!userId) {
      throw new NotAuthenticatedException(
        "You are not authenticated. Please sign in.",
      );
    }

    return userId;
  }
}
