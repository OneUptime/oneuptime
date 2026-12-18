import crypto from "crypto";
import AuthenticationEmail from "../Utils/AuthenticationEmail";
import CredentialGuard from "../Utils/CredentialGuard";
import SignupUser from "../Utils/SignupUser";
import EmailProvedSignUp from "../Utils/EmailProvedSignUp";
import { isFirstAdminSignUp } from "../Utils/FirstAccount";
import { readSetupToken } from "Common/Types/Accounts/FirstAdminSetup";
import SignUpAttempt, {
  SignUpAttemptKind,
  SignUpAttemptRecord,
} from "../Utils/SignUpAttempt";
import SignUpInvitationUtil from "../Utils/SignUpInvitation";
import InvitationSsoSignIn from "../Utils/InvitationSsoSignIn";
import { INVITATION_SSO_SIGN_IN_ROUTE } from "Common/Types/Accounts/InvitationSsoSignIn";
import UserResponse from "../Utils/UserResponse";
import {
  SIGN_UP_INVITATION_PROJECT_KEY,
  SIGN_UP_INVITATION_ROUTE,
  SIGN_UP_INVITATION_SSO_ROUTE,
  SignUpInvitation,
  toSignUpInvitationAnswerJSON,
} from "Common/Types/Accounts/SignUpInvitation";
import VerificationEmailResendPolicy, {
  VERIFICATION_EMAIL_RESEND_COOLDOWN_IN_SECONDS,
  VERIFICATION_EMAIL_RESEND_INVALID_MESSAGE,
  VERIFICATION_EMAIL_RESEND_MAX_LINK_AGE_IN_DAYS,
  VERIFICATION_EMAIL_RESEND_WINDOW_IN_SECONDS,
  VerificationEmailResendDecision,
  VerificationEmailResendDecisionType,
} from "../Utils/VerificationEmailResendPolicy";
import VerificationEmailResendToken, {
  SignUpEmailResendTokenClaims,
  VERIFICATION_EMAIL_RESEND_TOKEN_EXPIRY_IN_SECONDS,
  VerificationEmailResendTokenClaims,
} from "../Utils/VerificationEmailResendToken";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import {
  AccountsRoute,
  AdminDashboardRoute,
  DashboardRoute,
} from "Common/ServiceRoute";
import Hostname from "Common/Types/API/Hostname";
import Protocol from "Common/Types/API/Protocol";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import Email from "Common/Types/Email";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import BadDataException from "Common/Types/Exception/BadDataException";
import BadRequestException from "Common/Types/Exception/BadRequestException";
import DatabaseNotConnectedException from "Common/Types/Exception/DatabaseNotConnectedException";
import ExceptionMessages from "Common/Types/Exception/ExceptionMessages";
import ServiceUnavailableException from "Common/Types/Exception/ServiceUnavailableException";
import TooManyRequestsException from "Common/Types/Exception/TooManyRequestsException";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { JSONObject, ObjectType } from "Common/Types/JSON";
import HashedString from "Common/Types/HashedString";
import NewPasswordRule from "Common/Server/Utils/NewPasswordRule";
import RequestOrigin from "Common/Types/RequestOrigin";
import ObjectID from "Common/Types/ObjectID";
import { getPasswordValidationError } from "Common/Types/Password";
import {
  getAccountAlreadyExistsMessage,
  INCOMPLETE_RESET_LINK_MESSAGE,
  SIGN_UP_TURNED_OFF_MESSAGE,
  INCOMPLETE_VERIFICATION_LINK_MESSAGE,
  RESET_LINK_MESSAGES,
  TWO_FACTOR_MESSAGES,
} from "Common/Types/Accounts/SignInMessages";
import MagicLink, {
  MAGIC_LINK_EXPIRY_MINUTES,
  MAGIC_LINK_INVALID_MESSAGE,
  MAGIC_LINK_LOGIN_ROUTE,
  MAGIC_LINK_TURNED_OFF_MESSAGE,
} from "Common/Types/Accounts/MagicLink";
import DatabaseConfig from "Common/Server/DatabaseConfig";
import EnterpriseEdition from "Common/Server/Enterprise/EnterpriseEdition";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import Select from "Common/Server/Types/Database/Select";
import {
  AppVersion,
  DisableInstanceCheckIn,
  EncryptionSecret,
  Host,
  HttpProtocol,
  IsBillingEnabled,
} from "Common/Server/EnvironmentConfig";
import { parseBooleanEnvVar } from "Common/Server/Utils/EnvParse";
import API from "Common/Utils/API";
import AccessTokenService from "Common/Server/Services/AccessTokenService";
import EmailVerificationTokenService from "Common/Server/Services/EmailVerificationTokenService";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import MailService from "Common/Server/Services/MailService";
import ServerSendingStatus from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import {
  PASSWORD_RESET_CANNOT_BE_EMAILED_MESSAGE,
  REGISTRATION_LINK_CANNOT_BE_EMAILED_MESSAGE,
  SIGN_IN_LINK_CANNOT_BE_EMAILED_MESSAGE,
} from "Common/Types/ServerSending/ServerSendingWords";
import ProductBrandingText from "Common/Server/Utils/ProductBrandingText";
import RequestOriginUtil from "Common/Server/Utils/RequestOrigin/RequestOriginUtil";
import {
  EMAIL_ADDRESS_CHANGED_BY_KEY,
  EmailAddressChangedBy,
} from "Common/Types/Accounts/EmailAddressChangedEmail";
import SsoRequiredSignIn from "Common/Server/Utils/SsoRequiredSignIn";
import EmailDomainBlocklist from "Common/Server/Utils/EmailDomainBlocklist";
import SsoManagedSignIn from "Common/Server/Utils/SsoManagedSignIn";
import MasterAdminTwoFactorRequirement from "Common/Server/Utils/MasterAdminTwoFactorRequirement";
import { SIGN_UP_TWO_FACTOR_REQUIRED_FIELD } from "Common/Types/Accounts/MasterAdminTwoFactorRequirement";
import UserService from "Common/Server/Services/UserService";
import UserTotpAuthService from "Common/Server/Services/UserTotpAuthService";
import UserTwoFactorBackupCodeService from "Common/Server/Services/UserTwoFactorBackupCodeService";
import TwoFactorBackupCode from "Common/Server/Utils/TwoFactorBackupCode";
import TwoFactorBackupCodeNotification from "Common/Server/Utils/TwoFactorBackupCodeNotification";
import UserSessionService, {
  RevokeSessionOptions,
  SessionIdentityProviderSignOut,
  SessionMetadata,
  SessionRenewalDecision,
} from "Common/Server/Services/UserSessionService";
import IdentityProviderSignOut from "../Utils/IdentityProviderSignOut";
import { IDENTITY_PROVIDER_SIGN_OUT_URL_FIELD } from "Common/Types/SSO/IdentityProviderSignOut";
import UserMiddleware from "Common/Server/Middleware/UserAuthorization";
import JSONWebTokenData from "Common/Types/JsonWebTokenData";
import JsonWebTokenPurpose from "Common/Types/JsonWebTokenPurpose";
import SessionEndedException from "Common/Types/Exception/SessionEndedException";
import { SignInFailureReason } from "Common/Types/AuditLog/AuditLogSignInFailure";
import { SSO_REQUIRED_SIGN_IN_MESSAGE } from "Common/Types/SSO/SignInMethods";
import { SSO_MANAGED_SIGN_IN_MESSAGE } from "Common/Types/SSO/SsoManagedSignIn";
import {
  MOBILE_HAND_OFF_FIELD,
  MOBILE_PASSKEY_ENROLMENT_FIELD,
  MOBILE_PASSKEY_ENROLMENT_OPTIONS_ROUTE,
  SECURITY_KEY_ENROLMENT_OPTIONS_ROUTE,
  SIGN_IN_AUTHENTICATOR_APP_NAME,
  SIGN_IN_PASSKEY_NAME,
  SIGN_IN_SECURITY_KEY_NAME,
  VERIFY_SECURITY_KEY_ENROLMENT_ROUTE,
} from "Common/Types/Accounts/SecondStepEnrolment";
import MobilePasskeyEnrolmentService from "Common/Server/Services/MobilePasskeyEnrolmentService";
import { SECURITY_KEY_SIGN_IN_OPTIONS_ROUTE } from "Common/Types/Accounts/SecurityKeySignIn";
import FailedSignInAuditLog from "Common/Server/Utils/AuditLog/FailedSignInAuditLog";
import { SessionEndCause } from "Common/Types/UserSession/SessionEndCause";
import {
  SecondFactor,
  SessionSignIn,
  SignInMethod,
} from "Common/Types/UserSession/SessionSignIn";
import {
  INACTIVE_FOR_IN_SECONDS_FIELD,
  LONGEST_INACTIVITY_FIELD,
  readReportedInactivityInSeconds,
  readReportedLongestInactivity,
  readReportsActivityWhileInUse,
  REPORTS_ACTIVITY_WHILE_IN_USE_FIELD,
  SessionEndReason,
} from "Common/Types/UserSession/SessionLength";
import CookieUtil from "Common/Server/Utils/Cookie";
import { getSessionCookieFields } from "Common/Server/Utils/SessionCookieFields";
import JSONWebToken, {
  SessionToSignOut,
} from "Common/Server/Utils/JsonWebToken";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
  extractDeviceInfo,
  getClientIp,
  headerValueToString,
} from "Common/Server/Utils/Express";
import CaptchaUtil from "Common/Server/Utils/Captcha";
import logger, {
  getLogAttributesFromRequest,
  type RequestLike,
} from "Common/Server/Utils/Logger";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import Response from "Common/Server/Utils/Response";
import TotpAuth from "Common/Server/Utils/TotpAuth";
import TwoFactorWrongCodes, {
  TwoFactorCodeCheck,
  TwoFactorCodeCheckOutcome,
  TwoFactorCodeKind,
} from "Common/Server/Utils/TwoFactorWrongCodes";
import UserRegistrationToken from "Common/Server/Utils/UserRegistrationToken";
import EmailVerificationToken from "Common/Models/DatabaseModels/EmailVerificationToken";
import User from "Common/Models/DatabaseModels/User";
import UserSession from "Common/Models/DatabaseModels/UserSession";
import UserTotpAuth from "Common/Models/DatabaseModels/UserTotpAuth";
import UserWebAuthn from "Common/Models/DatabaseModels/UserWebAuthn";
import UserWebAuthnService from "Common/Server/Services/UserWebAuthnService";
import MobilePasskeyLoginService, {
  MobilePasskeyContext,
} from "Common/Server/Services/MobilePasskeyLoginService";
import NotAuthenticatedException from "Common/Types/Exception/NotAuthenticatedException";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import IdentityRateLimit, {
  IDENTITY_COUNTER_UNAVAILABLE_MESSAGE,
  IdentityRateLimitBucket,
  VERIFICATION_EMAIL_RESEND_UNAVAILABLE_MESSAGE,
} from "Common/Server/Middleware/IdentityRateLimit";
import PublicMessageRateLimit, {
  PublicMessageKind,
  PublicMessageSendPermit,
} from "Common/Server/Utils/RateLimit/PublicMessageRateLimit";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import PasswordHash from "Common/Server/Utils/PasswordHash";
import { URL as NodeURL } from "url";

const router: ExpressRouter = Express.getRouter();

type AuthMetricMethod =
  | "password"
  | "passkey"
  | "magic_link"
  | "signup"
  | "refresh_token";

function trackAuthAttempt(
  res: ExpressResponse,
  method: AuthMetricMethod,
): void {
  if (
    typeof Telemetry.isMetricsEnabled !== "function" ||
    !Telemetry.isMetricsEnabled() ||
    typeof AppMetrics.getAuthAttemptCounter !== "function"
  ) {
    return;
  }

  let recorded: boolean = false;
  const record: () => void = (): void => {
    if (recorded) {
      return;
    }

    recorded = true;

    try {
      const outcome: "success" | "failure" =
        res.statusCode >= 200 && res.statusCode < 400 ? "success" : "failure";

      AppMetrics.getAuthAttemptCounter().add(1, {
        "auth.method": method,
        outcome,
      });
    } catch {
      // Never fail an authentication response because of metrics emission.
    }
  };

  if (typeof res.once === "function") {
    res.once("finish", record);
  } else if (typeof res.on === "function") {
    res.on("finish", record);
  }
}

/*
 * The two requests of a security key set up at sign-in (#9764, login()'s
 * `securityKeyEnrolment`, Types/Accounts/SecondStepEnrolment).
 */
enum SecurityKeyEnrolmentStage {
  // The options for the browser's prompt: nobody is signed in.
  Options = "Options",
  // The key's answer: the key is saved and the sign-in finishes.
  Verify = "Verify",
}

/*
 * The credential routes below are anonymous by definition -- they are how a
 * session is obtained -- so nothing upstream of them counts attempts. Both
 * limiters are registered as the FIRST handler on their routes, ahead of the
 * user lookup and the bcrypt verify, so a flood is refused before it costs us
 * anything. See Common/Server/Middleware/IdentityRateLimit.ts for the budgets
 * and for why these fail closed when Redis is unreachable.
 */
const loginRateLimit: (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> = IdentityRateLimit.getMiddleware(
  IdentityRateLimitBucket.Login,
);

/*
 * The second step gets its own bucket, shared by every route that reaches
 * `login()` with verifyTotpAuth, verifyWebAuthn, verifyTotpEnrolment or
 * securityKeyEnrolment set - the last two setting up a first second step
 * (#9764), and each a password oracle like the others.
 *
 * For /verify-totp-auth it is the sharper of the two limiters: the password
 * has already been accepted by the time it is reached, so all that stands
 * between the caller and the account is a six digit code, and TotpAuth accepts
 * fourteen of the 10^6 of them at any instant.
 *
 * /verify-webauthn-auth and /verify-totp-enrolment are here for a second
 * reason that applies whatever their own factor is worth. All three re-submit
 * the email and password and run the same `verifyHashedColumnValue` before
 * they reach their factor, so each one is a password oracle in its own right
 * -- and an unlimited one is a hole in the fence, not merely an unguarded
 * route: an attacker refused at /login simply points the same guesses here.
 * Whatever bounds /login has to bound these too.
 *
 * It counts per client. The ACCOUNT is held by the handler, which counts the
 * account's wrong codes itself once the password is right
 * (TwoFactorWrongCodes in `login()` below), wherever the codes come from.
 */
const twoFactorRateLimit: (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> = IdentityRateLimit.getMiddleware(
  IdentityRateLimitBucket.TwoFactor,
);

/*
 * /verify-backup-code gets a counter of its own rather than sharing the one
 * above, and the reason is who arrives at it.
 *
 * Every single caller of this route has already failed at the factor the other
 * three routes serve -- that is what the route is FOR. On a shared counter the
 * user whose authenticator app is showing codes from a drifted clock would
 * spend the whole budget proving that, and then be told "too many attempts" by
 * the one route that could still have let them in. The recovery path must not
 * be spendable by failures on the path it recovers from.
 *
 * It is still bounded, because it re-verifies the email and password ahead of
 * the code exactly as its siblings do and is therefore a password oracle in
 * its own right. What it is NOT bounded for is the codes: ten characters over
 * a 32 symbol alphabet is 2^50, so the limiter is a backstop there rather than
 * the control.
 */
const backupCodeRateLimit: (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> = IdentityRateLimit.getMiddleware(
  IdentityRateLimitBucket.BackupCode,
);

/*
 * /resend-verification-email is on this list for a different reason from the
 * routes above. It is not a guessing oracle -- the credentials it takes are a
 * signed token the server minted, or a random link token from an email -- but
 * every request that gets past its checks sends an email, and it is anonymous.
 * Its own bucket, sized on the client address alone because the body carries no
 * email address; the per-account bounds on how much mail one inbox receives
 * live in the route itself (VerificationEmailResendPolicy). See
 * VERIFICATION_EMAIL_RESEND_BUCKET in IdentityRateLimit.ts.
 */
const verificationEmailResendRateLimit: (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> = IdentityRateLimit.getMiddleware(
  IdentityRateLimitBucket.VerificationEmailResend,
);

interface FinalizeUserLoginResult {
  sessionMetadata: SessionMetadata;
  accessToken: string;
}

type FinalizeUserLoginInput = {
  req: ExpressRequest;
  res: ExpressResponse;
  user: User;
  isGlobalLogin: boolean;
  // How they signed in, for the audit log's sign-in entry (SessionSignIn).
  signIn: SessionSignIn;
  setCookie?: boolean;
};

const finalizeUserLogin: (
  data: FinalizeUserLoginInput,
) => Promise<FinalizeUserLoginResult> = async (
  data: FinalizeUserLoginInput,
): Promise<FinalizeUserLoginResult> => {
  const { req, res, user, isGlobalLogin } = data;

  const sessionMetadata: SessionMetadata =
    await UserSessionService.createSession({
      userId: user.id!,
      isGlobalLogin,
      ipAddress: getClientIp(req),
      userAgent: headerValueToString(req.headers["user-agent"]),
      ...extractDeviceInfo(req),
      signIn: data.signIn,
      requestOrigin: RequestOriginUtil.fromRequest(req),
    });

  if (data.setCookie !== false) {
    CookieUtil.setUserCookie({
      expressResponse: res,
      user,
      isGlobalLogin,
      ...getSessionCookieFields(sessionMetadata),
    });
  }

  // Generate access token for response body (used by mobile clients)
  const accessToken: string = JSONWebToken.signUserLoginToken({
    tokenData: {
      userId: user.id!,
      email: user.email!,
      name: user.name!,
      timezone: user.timezone || null,
      isMasterAdmin: user.isMasterAdmin!,
      isGlobalLogin: isGlobalLogin,
      sessionId: sessionMetadata.session.id!,
      signedInAt: sessionMetadata.signedInAt,
      lastActiveAt: sessionMetadata.lastActiveAt,
    },
    expiresInSeconds: sessionMetadata.accessTokenExpiresInSeconds,
  });

  return { sessionMetadata, accessToken };
};

const PASSKEY_LOGIN_COOKIE: string = "oneuptime-passkey-login";
const passkeyRateLimit: (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> = IdentityRateLimit.getMiddleware(
  IdentityRateLimitBucket.Passkey,
);
const PASSKEY_LOGIN_ERROR: string =
  "Unable to sign in with this passkey. Please try again or use your password.";

/*
 * Bind the anonymous challenge to the browser that started this sign-in.
 * A challenge ID supplied in the request body must never replace this cookie.
 */
const assertPasskeyOrigin: (req: ExpressRequest) => void = (
  req: ExpressRequest,
): void => {
  if (
    req.headers.origin !==
    new NodeURL(`${HttpProtocol}${Host.toString()}`).origin
  ) {
    throw new BadDataException(PASSKEY_LOGIN_ERROR);
  }
};

router.post(
  "/passkey-login-options",
  passkeyRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      assertPasskeyOrigin(req);
      const mobileContext: MobilePasskeyContext | null =
        req.body?.mobileAuth === undefined
          ? null
          : MobilePasskeyLoginService.validateRequest(req.body.mobileAuth);
      const result: Awaited<
        ReturnType<
          typeof UserWebAuthnService.generatePasskeyAuthenticationOptions
        >
      > = await UserWebAuthnService.generatePasskeyAuthenticationOptions();

      if (mobileContext) {
        await MobilePasskeyLoginService.storeChallengeContext(
          result.challengeId,
          mobileContext,
        );
      }

      CookieUtil.setCookie(
        res,
        PASSKEY_LOGIN_COOKIE,
        mobileContext ? `mobile.${result.challengeId}` : result.challengeId,
        {
          httpOnly: true,
          sameSite: "strict",
          path: "/",
          maxAge: 5 * 60 * 1000,
        },
      );

      /*
       * Discoverable credentials let the authenticator select the account.
       * Options do not disclose whether any particular email has an account.
       */
      return Response.sendJsonObjectResponse(req, res, {
        options: result.options as unknown as JSONObject,
      });
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/passkey-login",
  passkeyRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    trackAuthAttempt(res, "passkey");
    try {
      assertPasskeyOrigin(req);
      const challengeCookie: unknown = req.cookies?.[PASSKEY_LOGIN_COOKIE];
      const isMobileLogin: boolean =
        typeof challengeCookie === "string" &&
        challengeCookie.startsWith("mobile.");
      const challengeId: unknown = isMobileLogin
        ? (challengeCookie as string).slice("mobile.".length)
        : challengeCookie;
      CookieUtil.removeCookie(res, PASSKEY_LOGIN_COOKIE, {
        httpOnly: true,
        sameSite: "strict",
        path: "/",
      });

      if (
        typeof challengeId !== "string" ||
        !challengeId.match(/^[A-Za-z0-9_-]{32,128}$/)
      ) {
        throw new BadDataException(PASSKEY_LOGIN_ERROR);
      }

      let verifiedUser: User;
      try {
        verifiedUser = await UserWebAuthnService.verifyPasskeyAuthentication({
          challengeId,
          credential: req.body?.credential,
        });
      } catch {
        // Do not expose credential ownership or verification internals.
        throw new BadDataException(PASSKEY_LOGIN_ERROR);
      }

      if (!verifiedUser.id) {
        throw new BadDataException(PASSKEY_LOGIN_ERROR);
      }

      const mobileContext: MobilePasskeyContext | null =
        await MobilePasskeyLoginService.consumeChallengeContext(challengeId);
      if (isMobileLogin !== Boolean(mobileContext)) {
        throw new BadDataException(PASSKEY_LOGIN_ERROR);
      }

      const user: User | null = await UserService.findOneById({
        id: verifiedUser.id,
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

      if (!user?.id || !user.email || !user.isEmailVerified || user.isBlocked) {
        throw new BadDataException(PASSKEY_LOGIN_ERROR);
      }

      /*
       * A passkey is not single sign-on: while the whole server requires
       * SSO, only a master admin signs in with one (SsoRequiredSignIn).
       * After the passkey is verified, so only its holder is told why, and
       * before a mobile sign-in is handed its code.
       */
      await SsoRequiredSignIn.assertNonSsoSignInAllowed(user);

      if (mobileContext) {
        const callbackUrl: string =
          await MobilePasskeyLoginService.createAuthorizationCode({
            userId: user.id,
            context: mobileContext,
          });
        Response.setNoCacheHeaders(res);
        return Response.sendJsonObjectResponse(req, res, {
          mobileAuth: { callbackUrl },
        });
      }

      /*
       * Verified passkeys prove possession and device PIN/biometrics together.
       * Project and global SSO requirements still apply to this ordinary login
       * through UserAuthorization, just as they do after a password login.
       */
      await AccessTokenService.refreshUserAllPermissions(user.id);
      const loginResult: FinalizeUserLoginResult = await finalizeUserLogin({
        req,
        res,
        user,
        isGlobalLogin: true,
        signIn: { method: SignInMethod.Passkey },
      });

      logger.info(
        "User logged in with a passkey: " + user.email.toString(),
        getLogAttributesFromRequest(req as RequestLike),
      );

      return Response.sendEntityResponse(
        req,
        res,
        UserResponse.toResponseUser(user),
        User,
        {
          miscData: {
            accessToken: loginResult.accessToken,
            refreshToken: loginResult.sessionMetadata.refreshToken,
            refreshTokenExpiresAt:
              loginResult.sessionMetadata.refreshTokenExpiresAt.toISOString(),
          },
        },
      );
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/mobile-passkey-exchange",
  passkeyRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    Response.setNoCacheHeaders(res);
    try {
      // Native clients have no Origin header. A browser must remain same-origin.
      if (req.headers.origin !== undefined) {
        assertPasskeyOrigin(req);
      }
      const userId: ObjectID =
        await MobilePasskeyLoginService.exchangeAuthorizationCode(req.body);
      const user: User | null = await UserService.findOneById({
        id: userId,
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

      // The account may have been removed or disabled after the browser step.
      if (!user?.id || !user.email || !user.isEmailVerified || user.isBlocked) {
        throw new BadDataException(PASSKEY_LOGIN_ERROR);
      }

      // Or the server may have come to require SSO since (SsoRequiredSignIn).
      await SsoRequiredSignIn.assertNonSsoSignInAllowed(user);
      await AccessTokenService.refreshUserAllPermissions(user.id);
      const loginResult: FinalizeUserLoginResult = await finalizeUserLogin({
        req,
        res,
        user,
        isGlobalLogin: true,
        signIn: { method: SignInMethod.Passkey },
        setCookie: false,
      });
      logger.info(
        "User logged in to the mobile app with a passkey: " +
          user.email.toString(),
        getLogAttributesFromRequest(req as RequestLike),
      );
      return Response.sendEntityResponse(
        req,
        res,
        UserResponse.toResponseUser(user),
        User,
        {
          miscData: {
            accessToken: loginResult.accessToken,
            refreshToken: loginResult.sessionMetadata.refreshToken,
            refreshTokenExpiresAt:
              loginResult.sessionMetadata.refreshTokenExpiresAt.toISOString(),
          },
        },
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * POST /sign-up-invitation: the invitation a sign-up link is for (#7471,
 * Common/Types/Accounts/SignUpInvitation) - which project, who invited
 * them and the name the inviter typed - for the sign-up page an invitation
 * opens, asked with the invited address and its registration token. Nobody
 * is signed in to ask: the token is the proof of the invited mailbox, read
 * and never spent (Utils/SignUpInvitation). Every answer but the invited
 * address's own is { invitation: null }, so asking tells nobody else
 * anything, not even whether the address has an account.
 *
 * The token is a server-minted random UUID - 122 bits - so there is
 * nothing to guess, but the route is anonymous and every ask looks its
 * token up, and a live one reads the user, their memberships and who
 * invited them. The limiter in front of it, on a bucket of its own, bounds
 * that work, as it does for a sign-in link's token (IdentityRateLimit's
 * SIGN_UP_INVITATION_BUCKET). Its refusal - and its 503 while Redis is
 * unreachable - is an answer the page takes as no invitation, so the page
 * is the plain sign-up page. Beside /signup, whose page asks it; nothing is
 * cached.
 */
const signUpInvitationRateLimit: (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> = IdentityRateLimit.getMiddleware(
  IdentityRateLimitBucket.SignUpInvitation,
);

router.post(
  SIGN_UP_INVITATION_ROUTE,
  signUpInvitationRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      Response.setNoCacheHeaders(res);

      const invitation: SignUpInvitation | null =
        await SignUpInvitationUtil.read({
          email: req.body?.["email"],
          token: req.body?.["token"],
        });

      return Response.sendJsonObjectResponse(
        req,
        res,
        toSignUpInvitationAnswerJSON(invitation),
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * POST /sign-up-invitation/sso: the sign-up page an invitation opens, as
 * its person picks one of the project's single sign-on providers (#9898,
 * Common/Types/Accounts/SignUpInvitation), with the invited address, its
 * registration token and the project the page showed. On OneUptime Cloud
 * the token is taken as the mailbox's confirmation of that project's
 * single sign-on (SignUpInvitationUtil.confirmSsoSignIn), so the provider
 * signs them in the first time, with no second email; on a self-hosted
 * server, which asks no mailbox, nothing is written. Nobody is signed in to
 * ask: the token is the proof of the invited mailbox.
 *
 * Every request is answered alike - the same empty success, with no
 * caching - whatever came of it: a token that is wrong, spent, expired or
 * another address's, an account that has signed up, is blocked or is an
 * administrator's, a project with nothing waiting, and a confirmation are
 * one answer, so asking tells nobody anything, not even whether the
 * address has an account. The page goes on to the provider either way.
 * Behind the invitation answer's limiter, on its bucket: the same page asks
 * both, with the same token, and a live token is all either reads more
 * for.
 */
router.post(
  SIGN_UP_INVITATION_SSO_ROUTE,
  signUpInvitationRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      Response.setNoCacheHeaders(res);

      await SignUpInvitationUtil.confirmSsoSignIn({
        email: req.body?.["email"],
        token: req.body?.["token"],
        projectId: req.body?.["projectId"],
      });

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * POST /invitation-sso-sign-in: the project's SSO page an invitation opens
 * for someone who has signed up already, as its person picks one of the
 * project's providers (#10178, Common/Types/Accounts/InvitationSsoSignIn),
 * with the invitation's single-use link - its token and signature - and the
 * project. On OneUptime Cloud the link is taken as the mailbox's
 * confirmation of that project's single sign-on (InvitationSsoSignIn), with
 * the checks the sign-up page's link is held to, so the provider signs them
 * in the first time, with no second email; on a self-hosted server nothing
 * is written. Nobody is signed in to ask: the link is the proof of the
 * invited mailbox, and its signature is checked before anything is read.
 *
 * Every request is answered alike - the same empty success, with no
 * caching - whatever came of it, as /sign-up-invitation/sso is, and behind
 * the same limiter, on its bucket. The page goes on to the provider either
 * way.
 */
router.post(
  INVITATION_SSO_SIGN_IN_ROUTE,
  signUpInvitationRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      Response.setNoCacheHeaders(res);

      await InvitationSsoSignIn.confirm({
        token: req.body?.["token"],
        signature: req.body?.["signature"],
        projectId: req.body?.["projectId"],
      });

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * POST /signup -- an account made with an email address and a password.
 *
 * WHAT IT ANSWERS SAYS NOTHING ABOUT THE ADDRESS (#9816)
 *
 * It used to: "An account with ... already exists" for an address that had
 * signed up, a "check your email" of its own for an unclaimed invitation,
 * and while sign-up was turned off, a refusal for everyone but an address
 * with a pending invitation - and a new account took a password hash's time
 * longer than a refusal. Now, wherever the server can prove an address by
 * email (Utils/EmailProvedSignUp: OneUptime Cloud, and a self-hosted server
 * that can send email, after its first account), every address is answered
 * alike - "check your email to finish signing up" - before anything that
 * depends on the address is done, and what happened is said only in the
 * email: a new account's welcome, an account holder's "you already have an
 * account", an invitation's link.
 *
 * In order:
 *
 *   - the limiter (IdentityRateLimit's sign-up bucket), on every request;
 *   - single sign-on required by the server, the captcha, the address and
 *     the password's rules: the same for every address;
 *   - an invitation's registration token, when one is sent: the token proves
 *     the mailbox, so its account is claimed and signed in (the invited
 *     person, who learns nothing they did not know). Spent with one lookup
 *     by the token, whoever the address belongs to;
 *   - sign-up turned off: one refusal for everybody, and an address with an
 *     invitation waiting is emailed its link (#9816) - after the answer;
 *   - a server that cannot email the address (self-hosted with no email set
 *     up, or its first account): as before, a new account signs in at once,
 *     and a taken address is refused as taken - there is no other way to
 *     tell its owner. Documented in the hardening guide; the limiter bounds
 *     the asking;
 *   - everywhere else: the answer every address gets, then the address.
 */
const signUpRateLimit: (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> = IdentityRateLimit.getMiddleware(
  IdentityRateLimitBucket.SignUp,
);

router.post(
  "/signup",
  signUpRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    trackAuthAttempt(res, "signup");
    try {
      /*
       * While the whole server requires single sign-on, an account is made
       * by signing in with SSO, or by an invitation - never with a password
       * it could not sign in with (SsoRequiredSignIn). Claiming an invited
       * account included: the invited person signs in with SSO instead.
       */
      await SsoRequiredSignIn.assertSignUpAllowed();

      const miscDataProps: JSONObject =
        (req.body?.["miscDataProps"] as JSONObject) || {};

      await CaptchaUtil.verifyCaptcha({
        token:
          (miscDataProps["captchaToken"] as string | undefined) ||
          (req.body?.["captchaToken"] as string | undefined),
        remoteIp: getClientIp(req) || null,
      });

      const data: JSONObject = req.body?.["data"];

      /*
       * The registration token an invitation's link carries: the only proof
       * of the invited mailbox (GHSA-qg84-6hrg-mr5g). Anything derived from
       * the request body -- the address itself included -- is
       * attacker-supplied and proves nothing.
       */
      const suppliedRegistrationToken: string | undefined = (
        miscDataProps["registrationToken"] as string | undefined
      )
        ?.toString()
        .trim();

      const hasRegistrationToken: boolean =
        Boolean(suppliedRegistrationToken) &&
        ObjectID.isValidUUID(suppliedRegistrationToken!);

      /*
       * The setup token a self-hosted server's setup link carries
       * (Common/Types/Accounts/FirstAdminSetup, #12837): only with it does a
       * sign-up create the server's first account, its admin.
       * UserService.createUserOnSignup asks for it, and ignores it once the
       * server has an account.
       */
      const setupToken: string | undefined = readSetupToken(miscDataProps);

      const isSignUpTurnedOff: boolean =
        await DatabaseConfig.shouldDisableSignup();

      /*
       * The person who installed the server, creating its admin with the
       * setup link: sign-up being turned off from the first start
       * (DISABLE_SIGNUP) does not stop them, or nobody could ever create it.
       * Asked only while sign-up is off.
       */
      const isCreatingFirstAdmin: boolean =
        isSignUpTurnedOff && setupToken
          ? await isFirstAdminSignUp(setupToken)
          : false;

      /*
       * Sign-up turned off: one refusal for every address, before anything
       * else is asked of the form. It used to go on for an address with an
       * invitation waiting, which said which addresses had one; that invited
       * person is emailed their link instead, after the answer. Somebody
       * following their invitation's link carries its token, and is let on
       * to claim their account below.
       */
      if (isSignUpTurnedOff && !hasRegistrationToken && !isCreatingFirstAdmin) {
        return await refuseWhileSignUpIsOff({ req, res, data });
      }

      const suppliedPassword: unknown = data?.["password"];

      /*
       * Model forms send a HashedString envelope; direct clients may send text.
       * Validate the raw value before deserialization or spending an invitation.
       */
      const password: unknown =
        suppliedPassword &&
        typeof suppliedPassword === "object" &&
        !Array.isArray(suppliedPassword) &&
        (suppliedPassword as JSONObject)["_type"] === ObjectType.HashedString
          ? (suppliedPassword as JSONObject)["value"]
          : suppliedPassword;
      const passwordValidationError: string | null =
        getPasswordValidationError(password);

      if (passwordValidationError) {
        throw new BadDataException(passwordValidationError);
      }

      /*
       * Only the columns a signup may set. The create below runs as root,
       * which skips column create permissions, so anything else in the body --
       * an `_id` naming somebody else's account above all -- would be written
       * verbatim. See SignupUser.
       */
      const partialUser: User = SignupUser.fromRequestData(data);
      partialUser.password = new HashedString(password as string);

      /*
       * A missing or non-scalar email would drop the predicate below (or turn
       * it into a range/operator query) and resolve the account to somebody
       * else's row. If that user has no password yet (invited but not signed
       * up), a claim would hand the caller a real session for that account.
       */
      CredentialGuard.assertEmailPresent(partialUser.email, "Email");

      const email: Email = partialUser.email as Email;

      /*
       * OneUptime Cloud makes no account at a disposable email service
       * (DisposableEmailDomain), and no server makes one at a domain its
       * master admin blocked (EmailDomainBlocklist), an invitation's
       * included: refused alike for every address at the domain, before the
       * account the address has is looked up or an invitation's token is
       * spent.
       */
      await EmailDomainBlocklist.assertAllowedForAccount(email);

      /*
       * ALERT: an isMasterAdmin smuggled into the request body must never
       * survive — signup writes with isRoot, which bypasses the column's empty
       * `create: []` access control. Whether this user is the instance's first
       * Master Admin is not decided here: UserService.createUserOnSignup owns
       * that call and makes it under a lock, because the check ("is the User
       * table empty?") and the insert have to be atomic with respect to another
       * signup arriving at the same moment.
       */
      partialUser.isMasterAdmin = false;

      /*
       * The account the address has, if any: one indexed read, whatever the
       * answer. `password` tells an account that has signed up from one
       * nobody has claimed yet; it is never logged or returned.
       */
      const alreadySavedUser: User | null = await UserService.findOneBy({
        query: { email: email },
        select: {
          _id: true,
          email: true,
          password: true,
          timezone: true,
          clockFormat: true,
          isBlocked: true,
          // Whether SSO manages their sign-in is not asked of a master admin.
          isMasterAdmin: true,
        },
        props: {
          isRoot: true,
        },
      });

      /*
       * An invitation's link: the token is spent - one lookup by the token,
       * whoever the address belongs to - and, when it was this address's
       * and the account has no password yet, it is claimed. A token that
       * is not one, belongs to another address or has expired claims
       * nothing, and the sign-up goes on as any other: the invited person's
       * link is emailed to them below, never handed to the caller.
       */
      if (hasRegistrationToken) {
        const hasProvenMailboxOwnership: boolean =
          await UserRegistrationToken.consumeRegistrationToken({
            token: new ObjectID(suppliedRegistrationToken!),
            email: email,
          });

        if (
          hasProvenMailboxOwnership &&
          alreadySavedUser &&
          !alreadySavedUser.password
        ) {
          return await claimInvitedAccount({
            req,
            res,
            account: alreadySavedUser,
            partialUser,
            miscDataProps,
          });
        }
      }

      // A token that claimed nothing, while sign-up is turned off.
      if (isSignUpTurnedOff && !isCreatingFirstAdmin) {
        return await refuseWhileSignUpIsOff({ req, res, data });
      }

      if (!(await EmailProvedSignUp.isProvedByEmail())) {
        return await signUpWithoutProvingTheAddress({
          req,
          res,
          account: alreadySavedUser,
          partialUser,
          miscDataProps,
          setupToken,
        });
      }

      /*
       * The server's seat limit (Enterprise): a fact about the server, so it
       * is asked of every sign-up here, before the answer, rather than only
       * of one that would make an account - which would say which addresses
       * have one. A no-op on OneUptime Cloud and the Community Edition.
       */
      await EnterpriseEdition.assertSeatAvailableForNewUser();

      /*
       * What a create would refuse the form for - a name or a company longer
       * than its column - refused here, before the answer, for every
       * address alike: the account is made only after the answer, when its
       * refusal could no longer reach the person who typed it.
       */
      EmailProvedSignUp.assertFitsAnAccount(partialUser);

      /*
       * Every sign-up here emails its address once, whichever email it is,
       * so it is counted, per caller and per address (PublicMessageRateLimit),
       * before the answer and alike for every address.
       */
      const permit: PublicMessageSendPermit =
        await PublicMessageRateLimit.assertMaySend({
          req: req,
          kind: PublicMessageKind.SignUpEmail,
          contacts: [PublicMessageRateLimit.forEmail(email)],
        });

      const attemptId: string = SignUpAttempt.newAttemptId();

      /*
       * The welcome's verification token, for an address with no account:
       * minted now so that the test-only seam below can hand it out. It is
       * stored only with the account it verifies.
       */
      const welcomeToken: ObjectID = ObjectID.generate();

      /*
       * What lets the "check your email" page offer a resend button without
       * a session: a signed claim that this request signed up this address,
       * naming the attempt, never an account (VerificationEmailResendToken,
       * SignUpAttempt). Null -- no button; signing in or signing up again
       * still sends what is needed -- if it cannot be minted.
       */
      const resendToken: string | null =
        VerificationEmailResendToken.generateForSignUp({
          email: email,
          attemptId: attemptId,
        });

      /*
       * TEST-ONLY seam, OFF unless explicitly switched on -- the same flag,
       * and the same reasoning, as the one in UserEmailService. The CI
       * end-to-end stack has no mailbox to read the welcome email from, so
       * it is handed the token here and follows the link the way a user
       * would. With it on, the address is acted on before the answer, so the
       * token is stored before the test follows it: timing is not what the
       * end-to-end stack tests. The flag is unset in every shipped config.
       */
      const isTestSeamOn: boolean = parseBooleanEnvVar(
        "EXPOSE_VERIFICATION_CODE_IN_API_RESPONSE_FOR_E2E",
        false,
        { isExact: true },
      );

      const actOnAddress: () => Promise<void> = async (): Promise<void> => {
        await EmailProvedSignUp.actOnAddress({
          attemptId: attemptId,
          newUser: partialUser,
          existingAccount: alreadySavedUser,
          welcomeToken: welcomeToken,
          origin: RequestOriginUtil.fromRequest(req),
          permit: permit,
          setupToken: setupToken,
          onAccountCreated: async (account: User): Promise<void> => {
            registerSelfHostedDeploymentIfAsked({
              req,
              account,
              miscDataProps,
            });
          },
        });
      };

      if (isTestSeamOn) {
        await actOnAddress();
      }

      /*
       * The answer every address gets. No entity in the body: nobody is
       * signed in, so there is nobody to describe, and the page already
       * knows the address it just typed.
       */
      Response.sendEntityResponse(req, res, null, User, {
        miscData: {
          emailVerificationRequired: true,

          ...(resendToken
            ? {
                verificationEmailResendToken: resendToken,
                verificationEmailResendAvailableInSeconds:
                  VERIFICATION_EMAIL_RESEND_COOLDOWN_IN_SECONDS,
              }
            : {}),

          ...(isTestSeamOn && !alreadySavedUser
            ? {
                emailVerificationToken: welcomeToken.toString(),
              }
            : {}),
        },
      });

      /*
       * Then the address, once the answer has gone: what it costs - a
       * password hash and two writes for a new account, an email for one
       * that exists - is not in how long the answer took. Never throws
       * (EmailProvedSignUp.actOnAddress).
       */
      if (!isTestSeamOn) {
        await actOnAddress();
      }
    } catch (err) {
      // A sign-up refused for its rate limits says when to come back.
      PublicMessageRateLimit.setRetryAfterFor(res, err);
      return next(err);
    }
  },
);

/*
 * An invitation's account claimed with its registration token: the token
 * arrived by email and was spent, so the caller holds the invited mailbox.
 * The account gets its first password and a session, and joins the project
 * the page named.
 */
type ClaimInvitedAccountFunction = (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  account: User;
  partialUser: User;
  miscDataProps: JSONObject;
}) => Promise<void>;

const claimInvitedAccount: ClaimInvitedAccountFunction = async (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  account: User;
  partialUser: User;
  miscDataProps: JSONObject;
}): Promise<void> => {
  const { req, res, account, partialUser, miscDataProps } = data;

  /*
   * An invited account can be blocked before anybody claims it, and a
   * claim ends in a session like any other sign-in. Refused only after
   * the token has proved the mailbox, so the block is not disclosed to
   * whoever typed the address.
   */
  if (account.isBlocked) {
    return Response.sendErrorResponse(
      req,
      res,
      new BadDataException(ExceptionMessages.UserBlocked),
    );
  }

  /*
   * Claiming an invited account gives it its first password: refused
   * while single sign-on manages the person's sign-in - every project
   * they are invited to requires SSO and manages sign-in with it
   * (SsoManagedSignIn, #9763). They sign in with SSO instead, which
   * the message says. While the whole server requires SSO no sign-up
   * gets this far (assertSignUpAllowed, above). Asked only after the
   * token has proved the mailbox, like the block above, so whoever
   * typed the address learns nothing about the account.
   */
  await SsoManagedSignIn.assertMayChangeLocalSignInFor({
    userId: account.id!,
    isMasterAdmin: account.isMasterAdmin === true,
  });

  /*
   * The account's first password: UserService ends any session and
   * link it had, as for every new password, but sends no "Password
   * Changed." email - nothing was changed (#7472).
   */
  const savedUser: User | null = await UserService.updateOneByIdAndFetch({
    id: account.id!,
    data: {
      password: partialUser.password!,
      name: partialUser.name!,
      companyPhoneNumber: partialUser.companyPhoneNumber!,
      companyName: partialUser.companyName!,
      /*
       * The token arrived by email and was spent to get here, which is
       * the same thing /verify-email checks for. Leaving this false would
       * mail them a second link to prove the same fact.
       */
      isEmailVerified: true,
    },
    select: {
      email: true,
      _id: true,
      name: true,
      isMasterAdmin: true,
      timezone: true,
      clockFormat: true,
      // Whether it signs in with a second step (signInNewAccount, #13125).
      enableTwoFactorAuth: true,
      isPasswordGenerated: true,
    },
    props: {
      isRoot: true,
    },
  });

  /*
   * The sign-up page said which project invited them, and that
   * creating the account joins it (#7471, SignUpInvitation): the
   * token this request spent proves it is the invited person, so the
   * invitation is accepted now rather than asked about again on the
   * next screen. Before the permissions below are refreshed, so the
   * session opens with the project. A page that named no project -
   * an older page, or one whose ask failed - accepts nothing, and the
   * invitation waits in the Dashboard as before.
   */
  await SignUpInvitationUtil.acceptForClaimedAccount({
    userId: account.id!,
    projectId: miscDataProps[SIGN_UP_INVITATION_PROJECT_KEY],
  });

  return await signInNewAccount({ req, res, savedUser, miscDataProps });
};

/*
 * While sign-up is turned off: the refusal every address gets, and then,
 * after it, an address with an invitation waiting - an account nobody has
 * claimed, with a membership not yet accepted - is emailed its link to
 * finish signing up (#9816). The answer neither says nor waits on which.
 * Counted with the other emails a sign-up sends to the address
 * (PublicMessageRateLimit), and sent only while the server can send email.
 * What comes after the answer never throws: the answer has gone.
 */
type RefuseWhileSignUpIsOffFunction = (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  data: JSONObject | undefined;
}) => Promise<void>;

const refuseWhileSignUpIsOff: RefuseWhileSignUpIsOffFunction = async (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  data: JSONObject | undefined;
}): Promise<void> => {
  Response.sendErrorResponse(
    data.req,
    data.res,
    new BadRequestException(SIGN_UP_TURNED_OFF_MESSAGE),
  );

  try {
    const email: Email | undefined = SignupUser.fromRequestData(
      data.data,
    ).email;

    if (!email || !CredentialGuard.isEmailValue(email)) {
      return;
    }

    const account: User | null = await UserService.findOneBy({
      query: { email: email },
      select: {
        _id: true,
        password: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!account?.id || account.password) {
      return;
    }

    const pendingInvitation: TeamMember | null =
      await TeamMemberService.findOneBy({
        query: {
          userId: account.id,
          hasAcceptedInvitation: false,
        },
        select: { _id: true },
        props: { isRoot: true },
      });

    if (!pendingInvitation) {
      return;
    }

    if (await ServerSendingStatus.isEmailKnownNotSetUp()) {
      return;
    }

    await PublicMessageRateLimit.assertMaySend({
      req: data.req,
      kind: PublicMessageKind.SignUpEmail,
      contacts: [PublicMessageRateLimit.forEmail(email)],
    });

    await AuthenticationEmail.sendCompleteRegistrationEmail({
      userId: account.id,
      email: email,
    });
  } catch (err) {
    // A form with no address, over the address's count, or a failed send: nothing more goes.
    logger.debug(err, getLogAttributesFromRequest(data.req as RequestLike));
  }
};

/*
 * A sign-up on a server that cannot prove the address by email: a
 * self-hosted server with no email that works, or its first account, which
 * becomes its admin. As before #9816: a new account is verified at once and
 * signed in, an address that has signed up is refused as taken, and an
 * invitation nobody has claimed is emailed its link where email is set up.
 * Each of these says what it is, because there is no email to say it in
 * instead; the hardening guide says so, and the sign-up limiter bounds the
 * asking.
 */
type SignUpWithoutProvingTheAddressFunction = (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  account: User | null;
  partialUser: User;
  miscDataProps: JSONObject;
  // The server's setup token, which only its first account needs (#12837).
  setupToken: string | undefined;
}) => Promise<void>;

const signUpWithoutProvingTheAddress: SignUpWithoutProvingTheAddressFunction =
  async (data: {
    req: ExpressRequest;
    res: ExpressResponse;
    account: User | null;
    partialUser: User;
    miscDataProps: JSONObject;
    setupToken: string | undefined;
  }): Promise<void> => {
    const { req, res, account, partialUser, miscDataProps, setupToken } = data;

    if (account && account.password) {
      return Response.sendErrorResponse(
        req,
        res,
        new BadDataException(
          getAccountAlreadyExistsMessage(
            partialUser.email?.toString() || "this email address",
          ),
        ),
      );
    }

    if (account) {
      /*
       * An invitation nobody has claimed, and no token to prove the mailbox:
       * nothing is written and no session is issued. The mailbox owner gets
       * a fresh link instead - an invitation sent before invitations carried
       * tokens, or a token that has since expired - and never the requester.
       * A server with no email set up cannot send it: the person is told to
       * ask whoever invited them for theirs, which a master admin can copy
       * (TeamMemberAPI's invitation-link).
       */
      if (await ServerSendingStatus.isEmailKnownNotSetUp()) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(REGISTRATION_LINK_CANNOT_BE_EMAILED_MESSAGE),
        );
      }

      await PublicMessageRateLimit.assertMaySend({
        req: req,
        kind: PublicMessageKind.SignUpEmail,
        contacts: [PublicMessageRateLimit.forEmail(partialUser.email!)],
      });

      await AuthenticationEmail.sendCompleteRegistrationEmail({
        userId: account.id!,
        email: partialUser.email as Email,
      });

      return Response.sendEntityResponse(req, res, null, User, {
        miscData: {
          registrationEmailSent: true,
        },
      });
    }

    /*
     * A new account is sent its welcome email below. Counted first, per
     * caller and per address (PublicMessageRateLimit), so nothing is
     * created for a sign-up that is refused.
     */
    const permit: PublicMessageSendPermit =
      await PublicMessageRateLimit.assertMaySend({
        req: req,
        kind: PublicMessageKind.SignUpEmail,
        contacts: [PublicMessageRateLimit.forEmail(partialUser.email!)],
      });

    // There is nothing to prove the address with, so it is not asked.
    partialUser.isEmailVerified = true;

    let savedUser: User;

    try {
      savedUser = await UserService.createUserOnSignup({
        user: partialUser,
        props: {
          isRoot: true,
        },
        setupToken: setupToken,
      });
    } catch (err) {
      /*
       * No account, so no welcome email: the address gets its count
       * back, and only emails sent count against it. The caller's own
       * count stays spent.
       */
      await permit.giveBack();
      throw err;
    }

    const host: Hostname = await DatabaseConfig.getHost();
    const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

    /*
     * The account is ready now, and the person goes straight in: it is
     * welcomed with what is true for it - a button to open it, and help
     * from the server's own admin, not OneUptime's support (#7988).
     */
    MailService.sendMail({
      toEmail: partialUser.email as Email,
      subject: `Welcome to ${ProductBrandingText.getProductName()}. Your account is ready.`,
      isSubjectLiteral: true,
      templateType: EmailTemplateType.SignupAccountReadyEmail,
      vars: {
        dashboardLink: new URL(
          httpProtocol,
          host,
          new Route(DashboardRoute.toString()),
        ).toString(),
        homeUrl: new URL(httpProtocol, host).toString(),
        // The first account on a server is its master admin.
        ...(savedUser.isMasterAdmin
          ? {
              isMasterAdmin: "true",
              adminDashboardLink: new URL(
                httpProtocol,
                host,
                new Route(AdminDashboardRoute.toString()),
              ).toString(),
            }
          : {}),
      },
    }).catch((err: Error) => {
      logger.error(err, getLogAttributesFromRequest(req as RequestLike));
    });

    return await signInNewAccount({ req, res, savedUser, miscDataProps });
  };

/*
 * An account a sign-up has just made or claimed, signed in: its
 * permissions, a session and the answer the sign-up page signs in with -
 * unless it is required to use two-factor authentication (#13125), which a
 * sign-up asks for none of: the first admin of a server that requires it of
 * master admins, or an invited account made a master admin, or required to
 * use it, before it was claimed. That account gets no session. The answer
 * says so (SIGN_UP_TWO_FACTOR_REQUIRED_FIELD), and the sign-up page sends
 * its person to sign in with their new password, which asks for their
 * second step or has them set one up (Types/Accounts/SecondStepEnrolment),
 * exactly as any later sign-in would. A requirement that cannot be read
 * counts as one: the account is made, and nobody is signed in without the
 * second step it may need.
 */
type SignInNewAccountFunction = (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  savedUser: User | null;
  miscDataProps: JSONObject;
}) => Promise<void>;

const signInNewAccount: SignInNewAccountFunction = async (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  savedUser: User | null;
  miscDataProps: JSONObject;
}): Promise<void> => {
  const { req, res, savedUser, miscDataProps } = data;

  if (!savedUser) {
    return Response.sendErrorResponse(
      req,
      res,
      new BadRequestException(
        "Your account was not created. Try again in a moment.",
      ),
    );
  }

  let isTwoFactorAuthRequired: boolean = true;

  try {
    isTwoFactorAuthRequired =
      await MasterAdminTwoFactorRequirement.isRequiredOf(savedUser);
  } catch (err) {
    logger.error(err, getLogAttributesFromRequest(req as RequestLike));
  }

  if (isTwoFactorAuthRequired) {
    logger.info(
      "User signed up, and signs in with two-factor authentication: " +
        savedUser.email?.toString(),
      getLogAttributesFromRequest(req as RequestLike),
    );

    registerSelfHostedDeploymentIfAsked({
      req,
      account: savedUser,
      miscDataProps,
    });

    return Response.sendEntityResponse(
      req,
      res,
      UserResponse.toResponseUser(savedUser),
      User,
      {
        miscData: {
          [SIGN_UP_TWO_FACTOR_REQUIRED_FIELD]: true,
        },
      },
    );
  }

  // Refresh Permissions for this user here.
  await AccessTokenService.refreshUserAllPermissions(savedUser.id!);
  await finalizeUserLogin({
    req,
    res,
    user: savedUser,
    isGlobalLogin: true,
    signIn: { method: SignInMethod.Password },
  });

  logger.info(
    "User signed up: " + savedUser.email?.toString(),
    getLogAttributesFromRequest(req as RequestLike),
  );

  registerSelfHostedDeploymentIfAsked({
    req,
    account: savedUser,
    miscDataProps,
  });

  /*
   * Never `savedUser` itself. On a fresh account it is the very model
   * `create` hashed the password into and minted the salt onto, and it
   * carries every other column the request body set. See UserResponse.
   */
  return Response.sendEntityResponse(
    req,
    res,
    UserResponse.toResponseUser(savedUser),
    User,
  );
};

/*
 * Release emails tell oneuptime.com about this install and the person
 * signing up. An operator who turned off the daily check-in has said
 * this install does not report to oneuptime.com, so the form no longer
 * offers the box (Register.tsx) and nothing is sent, whatever a
 * request carries. Only for an account a sign-up has just made or
 * claimed: never for an address that already had one.
 */
type RegisterSelfHostedDeploymentIfAskedFunction = (data: {
  req: ExpressRequest;
  account: User;
  miscDataProps: JSONObject;
}) => void;

const registerSelfHostedDeploymentIfAsked: RegisterSelfHostedDeploymentIfAskedFunction =
  (data: {
    req: ExpressRequest;
    account: User;
    miscDataProps: JSONObject;
  }): void => {
    if (
      !IsBillingEnabled &&
      !DisableInstanceCheckIn &&
      data.miscDataProps["notifySelfHosted"] === true
    ) {
      void (async (): Promise<void> => {
        const host: Hostname = await DatabaseConfig.getHost();
        const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();
        const instanceUrl: string = new URL(httpProtocol, host).toString();

        await API.post({
          url: URL.fromString(
            "https://oneuptime.com/api/open-source-deployment/register",
          ),
          data: {
            email: data.account.email?.toString() || "",
            name: data.account.name?.toString() || "",
            companyName:
              (data.miscDataProps["selfHostedCompanyName"] as string) ||
              undefined,
            companyPhoneNumber:
              (data.miscDataProps["selfHostedPhoneNumber"] as string) ||
              undefined,
            oneuptimeVersion: AppVersion,
            instanceUrl: instanceUrl,
          },
        });
      })().catch((err: Error) => {
        logger.error(err, getLogAttributesFromRequest(data.req as RequestLike));
      });
    }
  };

/*
 * POST /forgot-password -- email an account a link to choose its password.
 *
 * The answer is the same for every address: success, whether the address
 * has an account with a password, an account with none yet, or no account
 * at all, so asking says nothing about who has one (#9260). It used to
 * answer an address with no password "No user is registered with ...",
 * which was untrue for an account a master admin had created or an
 * invitation nobody had claimed, and told anyone which addresses had a
 * finished account. For the same reason the request is counted per caller
 * and per address (PublicMessageRateLimit) before the address is looked
 * up, so the sixth request in an hour is refused for every address alike.
 *
 * What is mailed depends on the account, never on the caller:
 *  - an account with a password gets a reset link, for a day;
 *  - one with no password yet gets the link to set its first one, for
 *    SET_PASSWORD_LINK_EXPIRY_DAYS - the same email Admin > Users > Create
 *    User sends (UserService.sendPasswordResetLink), saying who asked;
 *  - an address with no account gets nothing.
 * Neither email is awaited, so the answer does not wait on the mail server
 * either way.
 */
router.post(
  "/forgot-password",
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const data: JSONObject = req.body["data"];

      const user: User = BaseModel.fromJSON(data as JSONObject, User) as User;

      /*
       * A missing or non-scalar email would drop the predicate (or turn it
       * into a range/operator query) and select an unrelated user in the
       * instance, writing a fresh reset token onto somebody else's account.
       */
      CredentialGuard.assertEmailPresent(user.email, "Email");

      /*
       * A server with no email set up cannot send the link, so nobody is
       * told it was sent: they are told who can let them in instead. Asked
       * before the address is looked up, so every address gets the same
       * answer - a fact about the server, never about an account. The
       * Forgot password page says the same before anyone types
       * (GET /global-config/vars' canSendEmail).
       */
      if (await ServerSendingStatus.isEmailKnownNotSetUp()) {
        throw new BadDataException(PASSWORD_RESET_CANNOT_BE_EMAILED_MESSAGE);
      }

      /*
       * Each request may email the address a link, so it is counted first,
       * per caller and per address (PublicMessageRateLimit), and refused
       * when either has had enough - before the token is replaced, so the
       * link in the latest email still works. Counted before the address is
       * looked up, whether or not it has an account, so a refusal says
       * nothing about one either.
       */
      await PublicMessageRateLimit.assertMaySend({
        req: req,
        kind: PublicMessageKind.PasswordReset,
        contacts: [PublicMessageRateLimit.forEmail(user.email!)],
      });

      const alreadySavedUser: User | null = await UserService.findOneBy({
        query: { email: user.email! },
        select: {
          _id: true,
          password: true,
          name: true,
          email: true,
          isMasterAdmin: true,
          timezone: true,
          clockFormat: true,
        },
        props: {
          isRoot: true,
        },
      });

      /*
       * Somebody whose sign-in is managed by single sign-on - everyone but a
       * master admin, while the server requires SSO, or whose every project
       * requires SSO and manages sign-in with it (SsoManagedSignIn, #9688,
       * #9763) - is mailed no link: a password they set would open none of
       * their projects, and would lie there until the requirement was
       * turned off. The answer is the one every address gets.
       *
       * A rule that cannot be read mails them nothing either: it is logged,
       * never told to the caller, whose answer must not differ by account.
       * A master admin is never asked about the rule, so their way back in
       * when the identity provider is down stays open.
       */
      if (alreadySavedUser?.id) {
        let isManagedBySso: boolean = true;

        try {
          isManagedBySso = await SsoManagedSignIn.isManagedBySsoFor({
            userId: alreadySavedUser.id,
            isMasterAdmin: alreadySavedUser.isMasterAdmin === true,
          });
        } catch (err) {
          logger.error(err, getLogAttributesFromRequest(req as RequestLike));
        }

        if (isManagedBySso) {
          logger.debug(
            "Forgot password asked for an account whose sign-in is managed by SSO; no link sent.",
            getLogAttributesFromRequest(req as RequestLike),
          );

          return Response.sendEmptySuccessResponse(req, res);
        }
      }

      if (alreadySavedUser?.id && !alreadySavedUser.password) {
        /*
         * An account with no password yet - created by a master admin, or
         * an invitation nobody has claimed - is sent the link to set its
         * first one, the same email and the same token Create User sends.
         * Not awaited: a failed send is logged, and the answer stays the
         * one every other address gets.
         */
        UserService.sendPasswordResetLink({
          userId: alreadySavedUser.id,
          requestOrigin: RequestOriginUtil.getEmailVars({
            origin: RequestOriginUtil.fromRequest(req),
            timezone: alreadySavedUser.timezone,
            clockFormat: alreadySavedUser.clockFormat,
          }),
        }).catch((err: Error) => {
          logger.error(err, getLogAttributesFromRequest(req as RequestLike));
        });
      }

      if (
        alreadySavedUser &&
        alreadySavedUser.password &&
        alreadySavedUser.email
      ) {
        // A bearer secret: from the CSPRNG, never ObjectID's non-crypto fallback.
        const token: string = crypto.randomUUID();
        const hashedToken: string = await HashedString.hashValue(
          token,
          EncryptionSecret,
        );
        await UserService.updateOneBy({
          query: {
            _id: alreadySavedUser._id!,
          },
          data: {
            resetPasswordToken: hashedToken,
            resetPasswordExpires: OneUptimeDate.getOneDayAfter(),
          },
          props: {
            isRoot: true,
          },
        });

        const host: Hostname = await DatabaseConfig.getHost();
        const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

        const tokenVerifyUrl: string = new URL(
          httpProtocol,
          host,
          new Route(AccountsRoute.toString()).addRoute(
            "/reset-password/" + token,
          ),
        ).toString();

        /*
         * The reset URL embeds the single-use reset token, which is a
         * password-equivalent credential until it is spent -- so it is not
         * logged, only mailed. Always deliver to the stored account's email
         * address (`alreadySavedUser.email`), never the caller-supplied input.
         */
        logger.debug(
          "User forgot password: " + alreadySavedUser.email.toString(),
          getLogAttributesFromRequest(req as RequestLike),
        );

        MailService.sendMail({
          toEmail: alreadySavedUser.email,
          subject: `Password Reset Request for ${ProductBrandingText.getProductName()}`,
          isSubjectLiteral: true,
          templateType: EmailTemplateType.ForgotPassword,
          vars: {
            homeURL: new URL(httpProtocol, host).toString(),
            tokenVerifyUrl: tokenVerifyUrl,
            /*
             * When, from where and on which device the reset was asked for,
             * in the owner's own time zone. Anybody who knows the address can
             * ask, so this is how its owner tells their own request from a
             * stranger's (RequestOriginUtil).
             */
            ...RequestOriginUtil.getEmailVars({
              origin: RequestOriginUtil.fromRequest(req),
              timezone: alreadySavedUser.timezone,
              clockFormat: alreadySavedUser.clockFormat,
            }),
          },
        }).catch((err: Error) => {
          logger.error(err, getLogAttributesFromRequest(req as RequestLike));
        });
      }

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      // A reset refused for its rate limits says when to come back.
      PublicMessageRateLimit.setRetryAfterFor(res, err);
      return next(err);
    }
  },
);

/*
 * POST /send-magic-link -- email an account a sign-in link (Types/Accounts/
 * MagicLink), so its owner can sign in without typing their password.
 *
 * The answer is the same whether or not the address has an account a link
 * could sign in, so asking says nothing about who has one. For the same
 * reason the request is counted per caller and per address
 * (PublicMessageRateLimit) before the address is looked up, whether or not
 * it matches, and the link's token is minted and hashed before the lookup
 * too.
 *
 * A link goes only to an account a link could sign in now: one that has
 * finished signing up (an invitation nobody has claimed has no password for
 * a link to stand in for - it signs up through its invitation), that is not
 * blocked, and that may sign in without single sign-on (SsoRequiredSignIn:
 * while the server requires SSO, only a master admin may). Each is asked
 * again when the link is used - any can change in the minutes it works -
 * but nobody is mailed a link for a sign-in that cannot happen. An address
 * nobody has verified is sent one: following it proves the mailbox, which
 * verifies the address.
 *
 * The captcha, where it is on, is asked first, as on /login: this route
 * mails an address its caller names. While a master admin has turned
 * sign-in links off, it says so to anyone - that is a setting of the
 * server, which the sign-in page already reads, not of an account.
 */
router.post(
  "/send-magic-link",
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const miscDataProps: JSONObject =
        (req.body?.["miscDataProps"] as JSONObject) || {};

      await CaptchaUtil.verifyCaptcha({
        token:
          (miscDataProps["captchaToken"] as string | undefined) ||
          (req.body?.["captchaToken"] as string | undefined),
        remoteIp: getClientIp(req) || null,
      });

      const data: JSONObject = (req.body?.["data"] as JSONObject) || {};

      const user: User = BaseModel.fromJSON(data, User) as User;

      /*
       * A missing or non-scalar email would drop the predicate below (or turn
       * it into a range/operator query) and select an unrelated user.
       */
      CredentialGuard.assertEmailPresent(user.email, "Email");

      if (await GlobalConfigService.getMagicLinkLoginTurnedOff()) {
        throw new BadDataException(MAGIC_LINK_TURNED_OFF_MESSAGE);
      }

      /*
       * No email set up: no link can go, so nobody is told to check their
       * inbox. The same for every address, asked before any is looked up.
       */
      if (await ServerSendingStatus.isEmailKnownNotSetUp()) {
        throw new BadDataException(SIGN_IN_LINK_CANNOT_BE_EMAILED_MESSAGE);
      }

      await PublicMessageRateLimit.assertMaySend({
        req: req,
        kind: PublicMessageKind.MagicLink,
        contacts: [PublicMessageRateLimit.forEmail(user.email!)],
      });

      // A bearer secret: from the CSPRNG, never ObjectID's non-crypto fallback.
      const token: string = crypto.randomUUID();
      const hashedToken: string = await HashedString.hashValue(
        token,
        EncryptionSecret,
      );

      const account: User | null = await UserService.findOneBy({
        query: { email: user.email! },
        select: {
          _id: true,
          email: true,
          password: true,
          isBlocked: true,
          isMasterAdmin: true,
          timezone: true,
          clockFormat: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (
        account?.id &&
        account.email &&
        account.password &&
        !account.isBlocked &&
        !(await SsoRequiredSignIn.isNonSsoSignInRefused(account))
      ) {
        // Replaces the last link this account was sent: only the newest works.
        await UserService.updateOneBy({
          query: {
            _id: account._id!,
          },
          data: {
            magicLinkToken: hashedToken,
            magicLinkExpires: OneUptimeDate.getSomeMinutesAfter(
              MAGIC_LINK_EXPIRY_MINUTES,
            ),
          },
          props: {
            isRoot: true,
          },
        });

        const host: Hostname = await DatabaseConfig.getHost();
        const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

        /*
         * The link embeds the token, which signs the account in until it is
         * spent -- so it is not logged, only mailed.
         */
        logger.debug(
          "Sign-in link sent: " + account.email.toString(),
          getLogAttributesFromRequest(req as RequestLike),
        );

        MailService.sendMail({
          toEmail: account.email,
          subject: `Sign in to ${ProductBrandingText.getProductName()}`,
          isSubjectLiteral: true,
          templateType: EmailTemplateType.MagicLink,
          vars: {
            homeURL: new URL(httpProtocol, host).toString(),
            tokenVerifyUrl: new URL(
              httpProtocol,
              host,
              new Route(AccountsRoute.toString()).addRoute(
                `/${MAGIC_LINK_LOGIN_ROUTE}/${token}`,
              ),
            ).toString(),
            expiresInMinutes: MAGIC_LINK_EXPIRY_MINUTES.toString(),
            /*
             * When, from where and on which device the link was asked for, in
             * the owner's own time zone. Anybody who knows the address can
             * ask, so this is how its owner tells their own request from a
             * stranger's (RequestOriginUtil).
             */
            ...RequestOriginUtil.getEmailVars({
              origin: RequestOriginUtil.fromRequest(req),
              timezone: account.timezone,
              clockFormat: account.clockFormat,
            }),
          },
        }).catch((err: Error) => {
          logger.error(err, getLogAttributesFromRequest(req as RequestLike));
        });
      }

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      // A link refused for its rate limits says when to come back.
      PublicMessageRateLimit.setRetryAfterFor(res, err);
      return next(err);
    }
  },
);

/*
 * What a link that confirms a new address answers once the address is
 * another account's (#9821). Only its mailbox's owner holds the link.
 */
const EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE: string =
  "This email address now belongs to another account, so your email address was not changed. Change it again to a different address.";

/*
 * A link that confirms a new address (#9821): the account it was minted
 * for is waiting for exactly this address (`newUnverifiedTemporaryEmail`),
 * so it moves to it - verified, as the link proves the mailbox - and the
 * link is spent. True once it has answered: the account moved, or another
 * account took the address meanwhile. False for a link that is not one, or
 * whose change was cancelled or replaced by a newer one, which the caller
 * refuses as any link that does not work. The new address's write ends the
 * reset and sign-in links sent to the old one
 * (UserService.expirePasswordResetTokensForEmailChange).
 */
type ConfirmEmailChangeFunction = (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  token: EmailVerificationToken;
}) => Promise<boolean>;

const confirmEmailChange: ConfirmEmailChangeFunction = async (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  token: EmailVerificationToken;
}): Promise<boolean> => {
  const { req, res, token } = data;

  if (!CredentialGuard.isPresent(token.userId) || !token.email) {
    return false;
  }

  const account: User | null = await UserService.findOneById({
    id: token.userId!,
    select: {
      _id: true,
      newUnverifiedTemporaryEmail: true,
    },
    props: {
      isRoot: true,
    },
  });

  const pendingAddress: string = account?.newUnverifiedTemporaryEmail
    ? account.newUnverifiedTemporaryEmail.toString().toLowerCase()
    : "";

  if (
    !account?.id ||
    !pendingAddress ||
    pendingAddress !== token.email.toString().toLowerCase()
  ) {
    return false;
  }

  try {
    await UserService.updateOneById({
      id: account.id,
      data: {
        email: token.email,
        isEmailVerified: true,
        newUnverifiedTemporaryEmail: null!,
      },
      /*
       * The account's own change, made by opening its link: the address it
       * leaves is told so, with where the link was opened (#9907,
       * UserService.tellPreviousAddressesOfChange).
       */
      miscDataProps: {
        [EMAIL_ADDRESS_CHANGED_BY_KEY]: EmailAddressChangedBy.AccountOwner,
      },
      props: {
        isRoot: true,
        requestOrigin: RequestOriginUtil.fromRequest(req),
      },
    });
  } catch (err) {
    /*
     * Another account took the address between the read above and this
     * write (the address's unique index refused it): said as it is said
     * when it was taken before, to the one person who holds the link.
     */
    const holder: User | null = await UserService.findOneBy({
      query: { email: token.email },
      select: { _id: true },
      props: { isRoot: true },
    });

    if (!holder) {
      throw err;
    }

    Response.sendErrorResponse(
      req,
      res,
      new BadDataException(EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE),
    );

    return true;
  }

  // Spent: the same link changes nothing a second time.
  await EmailVerificationTokenService.deleteOneBy({
    query: { _id: token._id! },
    props: {
      isRoot: true,
    },
  });

  logger.info("Email address changed", {
    ...getLogAttributesFromRequest(req as RequestLike),
    userId: account.id.toString(),
  });

  /*
   * In the misc data the verify page's request already reads (ModelAPI keeps
   * `_miscData` beside the token it parses), so the page can say the address
   * changed rather than that it was verified, and prefill Sign in with it.
   */
  Response.sendEntityResponse(req, res, null, EmailVerificationToken, {
    miscData: {
      emailChanged: true,
      email: token.email?.toString(),
    },
  });

  return true;
};

router.post(
  "/verify-email",
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const data: JSONObject = req.body["data"];

      const token: EmailVerificationToken = BaseModel.fromJSON(
        data as JSONObject,
        EmailVerificationToken,
      ) as EmailVerificationToken;

      /*
       * Without this an empty body or operator/object payload yields an invalid
       * predicate and could match the newest verification token in the instance --
       * verifying an address the caller never proved they control.
       */
      CredentialGuard.assertObjectIdPresent(
        token.token,
        "Verification token",
        INCOMPLETE_VERIFICATION_LINK_MESSAGE,
      );

      const alreadySavedToken: EmailVerificationToken | null =
        await EmailVerificationTokenService.findOneBy({
          query: { token: token.token! },
          select: {
            _id: true,
            userId: true,
            email: true,
            expires: true,
          },
          props: {
            isRoot: true,
          },
        });

      if (!alreadySavedToken) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "Invalid link. Please sign in and we will send you a new link to verify your email.",
          ),
        );
      }

      if (OneUptimeDate.hasExpired(alreadySavedToken.expires!)) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "Link expired. Please sign in and we will send you a new link to verify your email.",
          ),
        );
      }

      const user: User | null = await UserService.findOneBy({
        query: {
          email: alreadySavedToken.email!,
        },
        props: {
          isRoot: true,
        },
        select: {
          _id: true,
          email: true,
        },
      });

      /*
       * No account has the address yet: a link that confirms a new address
       * its own account is waiting for (#9821, EmailChangeConfirmation)
       * moves the account to it.
       */
      if (!user) {
        if (await confirmEmailChange({ req, res, token: alreadySavedToken })) {
          return;
        }

        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "Invalid link. Please sign in and we will send you a new link to verify your email.",
          ),
        );
      }

      /*
       * The address belongs to another account than the link's: a change of
       * address whose address another account has taken since its link was
       * sent. That account is not verified on this link's strength, and
       * nothing changes.
       */
      if (
        alreadySavedToken.userId &&
        user.id &&
        user.id.toString().toLowerCase() !==
          alreadySavedToken.userId.toString().toLowerCase()
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE),
        );
      }

      await UserService.updateOneBy({
        query: {
          _id: user._id!,
        },
        data: {
          isEmailVerified: true,
        },
        props: {
          isRoot: true,
        },
      });

      const host: Hostname = await DatabaseConfig.getHost();
      const httpProtocol: Protocol = await DatabaseConfig.getHttpProtocol();

      MailService.sendMail({
        toEmail: user.email!,
        subject: "Email Verified.",
        isSubjectLiteral: true,
        templateType: EmailTemplateType.EmailVerified,
        vars: {
          homeURL: new URL(httpProtocol, host).toString(),
        },
      }).catch((err: Error) => {
        logger.error(err, getLogAttributesFromRequest(req as RequestLike));
      });

      logger.info(
        "User email verified: " + user.email?.toString(),
        getLogAttributesFromRequest(req as RequestLike),
      );

      /*
       * Return the verified address in miscData (still no session) so the
       * Verify Email page can link to Sign in with ?email= prefilled.
       */
      return Response.sendEntityResponse(
        req,
        res,
        null,
        EmailVerificationToken,
        {
          miscData: {
            email: user.email?.toString(),
          },
        },
      );
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * POST /resend-verification-email -- mail an unverified account a fresh
 * verification link, without signing in.
 *
 * WHY IT DEMANDS A CREDENTIAL INSTEAD OF AN ADDRESS
 *
 * "Type your email and we will send the link again" is the button login()
 * deliberately stopped being (see the comment above its isEmailVerified check):
 * anyone who knew an address could press it to fill the owner's inbox, and the
 * reply told them the account existed and was unverified. So this route never
 * takes an address. It takes exactly one of two credentials, each of which
 * only somebody already entitled to the mail can hold:
 *
 *  - `resendToken`: the signed VerificationEmailResendToken that /signup hands
 *    to the request that created the account. It proves the holder is the
 *    browser that made the account (and solved the signup captcha to do it),
 *    and names the address they typed. It proves nothing about the mailbox,
 *    and does not need to: it can only cause mail to that mailbox.
 *
 *  - `verificationToken`: the token from a verification link that was emailed
 *    to the account -- typically one that has expired by the time it is
 *    clicked. It proves the holder was sent (or shown) that email. Rows of
 *    EVERY purpose in that table are accepted -- the welcome mail, a sign-in
 *    resend, an email change, an invitation, an SSO confirmation -- and so are
 *    expired ones, up to VERIFICATION_EMAIL_RESEND_MAX_LINK_AGE_IN_DAYS. That
 *    is safe because of where the mail goes: only ever to the address STORED
 *    on the account, and only when that address still equals the one the
 *    token was minted for. A token for somebody else's address, or for an
 *    address the account has since moved away from, sends nothing.
 *
 * Neither credential signs anybody in or verifies anything. The only thing
 * either can do is cause AuthenticationEmail.sendVerificationEmail(user) to run
 * for the account it names, and the link in that mail is what proves the
 * mailbox, exactly as it does for a sign-in attempt.
 *
 * HOW MUCH MAIL A CREDENTIAL BUYS
 *
 * VerificationEmailResendPolicy caps it three ways, over EVERY
 * verification-table row for the account whichever flow wrote it: a cooldown
 * between sends, a cap per hour, and a cap per credential -- at most
 * VERIFICATION_EMAIL_RESENDS_PER_CREDENTIAL_LIMIT sends after the credential
 * was issued, after which it stops working. For the signup credential that
 * bounds one solved captcha to 1 + 3 mails in total: the welcome mail and
 * three resends. A verification link from one of those mails is itself a
 * credential, but only the mailbox owner can hold it, and the cooldown and
 * hourly cap still apply to everything they do with it.
 *
 * A Redis fence (VERIFICATION_EMAIL_RESEND_FENCE_NAMESPACE, keyed by user id)
 * claims the send atomically, so two concurrent requests cannot both pass the
 * policy's read and both mail. It is read FIRST, before the policy's query, so
 * a caller who keeps pressing during a cooldown costs a Redis GET rather than a
 * Postgres scan. Like the limiter in front of it, it fails closed: with Redis
 * unreachable this answers 503 rather than sending without a fence.
 *
 * ONE REFUSAL FOR EVERYTHING
 *
 * A missing or doubled credential, a forged, expired or spent resend token, a
 * malformed or unknown link token, a link older than the age cap, a user who
 * does not exist, has no password yet (an unclaimed invitation) or whose
 * address no longer matches -- all get
 * VERIFICATION_EMAIL_RESEND_INVALID_MESSAGE, which points at signing in. A
 * route that named the reason would be an oracle for which tokens and
 * accounts exist. The two answers that do differ -- blocked, and already
 * verified -- are only reachable with a credential that matches the account.
 *
 * NEVER A TOKEN IN THE REPLY
 *
 * The reply says whether mail was sent and when another may be asked for,
 * nothing else. In particular it never carries the new verification token,
 * even with EXPOSE_VERIFICATION_CODE_IN_API_RESPONSE_FOR_E2E=true: /signup's
 * test-only seam exists because the end-to-end stack has no other way to
 * finish a signup, and nothing here needs one. Handing the link to whoever
 * asked for it would let them verify an address by reading the response.
 *
 * KNOWN LIMITATIONS
 *
 *  - /login (and the SSO paths) still send verification mail without this
 *    policy. They are bounded by their own limiter and by needing the
 *    password (or an identity provider's assertion) first -- and /login's by
 *    the limit on the emails a sign-up sends to one address
 *    (PublicMessageRateLimit) -- but mail they send is not refused by the
 *    cooldown here -- it only counts toward it.
 *
 *  - Rows created by other flows (invitations, SSO confirmations, email
 *    changes) count toward the cooldown and the hourly cap, so a user who has
 *    just been sent one of those may be asked to wait before a resend. That
 *    is the conservative direction.
 *
 *  - EmailVerificationToken.userId is not indexed. The fence read keeps
 *    repeated requests during a cooldown off Postgres, and the per-address
 *    limiter bounds how many requests reach the query at all.
 */
const VERIFICATION_EMAIL_RESEND_FENCE_NAMESPACE: string =
  "identity-verification-email-resend";

// The claimed-at half of a fence value, "<claimedAtEpochMs>:<uuid>".
const VERIFICATION_EMAIL_RESEND_FENCE_CLAIMED_AT_PATTERN: RegExp = /^\d{1,16}$/;

/*
 * How many send times the policy is shown. Far more than any cap it applies
 * (three per credential, five per hour), and newest first, so the rows it is
 * not shown can never change its answer.
 */
const VERIFICATION_EMAIL_RESEND_HISTORY_LIMIT: number = 100;

const MILLISECONDS_IN_DAY: number = 24 * 60 * 60 * 1000;

interface VerificationEmailResendReply {
  emailSent: boolean;
  alreadyVerified: boolean;
  retryAfterSeconds: number;
}

const sendVerificationEmailResendReply: (
  req: ExpressRequest,
  res: ExpressResponse,
  reply: VerificationEmailResendReply,
) => void = (
  req: ExpressRequest,
  res: ExpressResponse,
  reply: VerificationEmailResendReply,
): void => {
  return Response.sendJsonObjectResponse(req, res, {
    emailSent: reply.emailSent,
    alreadyVerified: reply.alreadyVerified,
    retryAfterSeconds: reply.retryAfterSeconds,
  });
};

const invalidVerificationEmailResendRequest: () => BadDataException =
  (): BadDataException => {
    return new BadDataException(VERIFICATION_EMAIL_RESEND_INVALID_MESSAGE);
  };

const toValidDateOrNull: (value: unknown) => Date | null = (
  value: unknown,
): Date | null => {
  if (value instanceof Date) {
    return Number.isNaN(value.getTime()) ? null : value;
  }

  if (typeof value === "string" || typeof value === "number") {
    const parsedDate: Date = new Date(value);

    return Number.isNaN(parsedDate.getTime()) ? null : parsedDate;
  }

  return null;
};

/*
 * The claimed-at time of a fence value, or null if there is no fence or it
 * cannot be read. An unreadable fence is not treated as absent by the caller:
 * the atomic claim further down still fails on it.
 */
const readVerificationEmailResendFenceClaimedAtMs: (
  fenceValue: string | null,
) => number | null = (fenceValue: string | null): number | null => {
  if (!fenceValue) {
    return null;
  }

  const claimedAtText: string = fenceValue.split(":")[0] || "";

  if (!VERIFICATION_EMAIL_RESEND_FENCE_CLAIMED_AT_PATTERN.test(claimedAtText)) {
    return null;
  }

  const claimedAtMs: number = parseInt(claimedAtText, 10);

  return Number.isSafeInteger(claimedAtMs) ? claimedAtMs : null;
};

/*
 * Runs a fence operation, turning "Redis is down" into the same 503 the
 * limiter answers with. Fails closed: the fence is what makes the policy's
 * read-then-send atomic, so without it this route would be sending on a
 * check that a concurrent request can race.
 */
const runVerificationEmailResendFenceOperation: <T>(
  operation: () => Promise<T>,
) => Promise<T> = async <T>(operation: () => Promise<T>): Promise<T> => {
  try {
    return await operation();
  } catch (err) {
    if (err instanceof DatabaseNotConnectedException) {
      throw new ServiceUnavailableException(
        VERIFICATION_EMAIL_RESEND_UNAVAILABLE_MESSAGE,
      );
    }

    throw err;
  }
};

router.post(
  "/resend-verification-email",
  verificationEmailResendRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const now: Date = OneUptimeDate.getCurrentDate();

      const body: unknown = req.body;
      const data: unknown =
        body && typeof body === "object" && !Array.isArray(body)
          ? (body as JSONObject)["data"]
          : undefined;

      if (!data || typeof data !== "object" || Array.isArray(data)) {
        throw invalidVerificationEmailResendRequest();
      }

      const suppliedResendToken: unknown = (data as JSONObject)["resendToken"];
      const suppliedVerificationToken: unknown = (data as JSONObject)[
        "verificationToken"
      ];

      const hasResendToken: boolean =
        typeof suppliedResendToken === "string" &&
        suppliedResendToken.length > 0;
      const hasVerificationToken: boolean =
        typeof suppliedVerificationToken === "string" &&
        suppliedVerificationToken.length > 0;

      // Exactly one. Neither, or both, is not a request this route serves.
      if (hasResendToken === hasVerificationToken) {
        throw invalidVerificationEmailResendRequest();
      }

      let credentialUserId: ObjectID;
      let credentialEmail: Email;
      let credentialIssuedAt: Date;

      if (hasResendToken) {
        /*
         * A sign-up's credential (v2, #9816), which names an attempt rather
         * than an account: what to send again is the attempt's, kept on the
         * server (resendSignUpEmail).
         */
        const signUpClaims: SignUpEmailResendTokenClaims | null =
          VerificationEmailResendToken.verifySignUp(suppliedResendToken, now);

        if (signUpClaims) {
          return await resendSignUpEmail({
            req,
            res,
            claims: signUpClaims,
            now,
          });
        }

        // Signature, shape and expiry. Never throws; anything wrong is null.
        const claims: VerificationEmailResendTokenClaims | null =
          VerificationEmailResendToken.verify(suppliedResendToken, now);

        if (!claims) {
          throw invalidVerificationEmailResendRequest();
        }

        credentialUserId = claims.userId;
        credentialEmail = claims.email;
        credentialIssuedAt = claims.issuedAt;
      } else {
        const verificationToken: string = suppliedVerificationToken as string;

        // Checked before any query, so a malformed token costs nothing.
        if (!ObjectID.isValidUUID(verificationToken)) {
          throw invalidVerificationEmailResendRequest();
        }

        const tokenRow: EmailVerificationToken | null =
          await EmailVerificationTokenService.findOneBy({
            query: { token: new ObjectID(verificationToken) },
            select: {
              _id: true,
              userId: true,
              email: true,
              createdAt: true,
            },
            props: {
              isRoot: true,
            },
          });

        if (!tokenRow) {
          throw invalidVerificationEmailResendRequest();
        }

        /*
         * The same defence as CredentialGuard: a row with no userId would
         * turn the user lookup below into a query with its predicate dropped,
         * which TypeORM answers with somebody else's account.
         */
        if (
          !CredentialGuard.isPresent(tokenRow.userId) ||
          !CredentialGuard.isPresent(tokenRow.email)
        ) {
          throw invalidVerificationEmailResendRequest();
        }

        const tokenCreatedAt: Date | null = toValidDateOrNull(
          tokenRow.createdAt,
        );

        /*
         * Expired links are the whole point of this path, but not forever: a
         * link older than the age cap is refused, so a mail that sat in an
         * archive for months is not a standing way to generate more mail.
         */
        if (
          !tokenCreatedAt ||
          now.getTime() - tokenCreatedAt.getTime() >
            VERIFICATION_EMAIL_RESEND_MAX_LINK_AGE_IN_DAYS * MILLISECONDS_IN_DAY
        ) {
          throw invalidVerificationEmailResendRequest();
        }

        credentialUserId = tokenRow.userId!;
        credentialEmail = tokenRow.email!;
        credentialIssuedAt = tokenCreatedAt;
      }

      /*
       * `password` is selected only to tell a registered account from an
       * unclaimed invitation. It is never logged or returned.
       */
      const user: User | null = await UserService.findOneBy({
        query: { _id: credentialUserId },
        select: {
          _id: true,
          email: true,
          name: true,
          isEmailVerified: true,
          isBlocked: true,
          password: true,
        },
        props: {
          isRoot: true,
        },
      });

      /*
       * No password means an invitation nobody has claimed: that account's
       * way in is the registration link, not a verification mail. A stored
       * address that differs from the credential's means the credential was
       * minted for an address this account no longer uses, and mailing the
       * current one on its strength would be mailing somebody it never named.
       */
      if (
        !user ||
        !user.id ||
        !CredentialGuard.isPresent(user.password) ||
        !user.email ||
        user.email.toString() !== credentialEmail.toString()
      ) {
        throw invalidVerificationEmailResendRequest();
      }

      if (user.isBlocked) {
        throw new BadDataException(ExceptionMessages.UserBlocked);
      }

      if (user.isEmailVerified) {
        return sendVerificationEmailResendReply(req, res, {
          emailSent: false,
          alreadyVerified: true,
          retryAfterSeconds: 0,
        });
      }

      const userId: ObjectID = user.id;
      const fenceKey: string = userId.toString();

      // Cheap first: during a cooldown this is the only store touched.
      const existingFence: string | null =
        await runVerificationEmailResendFenceOperation<string | null>(
          (): Promise<string | null> => {
            return GlobalCache.getString(
              VERIFICATION_EMAIL_RESEND_FENCE_NAMESPACE,
              fenceKey,
            );
          },
        );

      const fenceClaimedAtMs: number | null =
        readVerificationEmailResendFenceClaimedAtMs(existingFence);

      if (fenceClaimedAtMs !== null) {
        /*
         * A claim stamped in the future is another pod's clock running
         * ahead; it is treated as "just now" so the wait never exceeds the
         * cooldown itself.
         */
        const elapsedSeconds: number = Math.max(
          0,
          (now.getTime() - fenceClaimedAtMs) / 1000,
        );

        return sendVerificationEmailResendReply(req, res, {
          emailSent: false,
          alreadyVerified: false,
          retryAfterSeconds: Math.max(
            1,
            Math.ceil(
              VERIFICATION_EMAIL_RESEND_COOLDOWN_IN_SECONDS - elapsedSeconds,
            ),
          ),
        });
      }

      /*
       * The history the policy needs: everything inside the hourly window,
       * and everything since the credential was issued, whichever reaches
       * further back.
       */
      const windowStartMs: number =
        now.getTime() - VERIFICATION_EMAIL_RESEND_WINDOW_IN_SECONDS * 1000;
      const historyStart: Date = new Date(
        Math.min(credentialIssuedAt.getTime(), windowStartMs),
      );

      const sentTokenRows: Array<EmailVerificationToken> =
        await EmailVerificationTokenService.findBy({
          query: {
            userId: user.id!,
            createdAt: QueryHelper.greaterThanEqualTo(historyStart),
          },
          select: {
            createdAt: true,
          },
          sort: {
            createdAt: SortOrder.Descending,
          },
          limit: VERIFICATION_EMAIL_RESEND_HISTORY_LIMIT,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

      const sendTimes: Array<Date> = (sentTokenRows || [])
        .map((row: EmailVerificationToken) => {
          return toValidDateOrNull(row.createdAt);
        })
        .filter((sendTime: Date | null): sendTime is Date => {
          return sendTime !== null;
        });

      const decision: VerificationEmailResendDecision =
        VerificationEmailResendPolicy.evaluate({
          sendTimes,
          credentialIssuedAt,
          now,
        });

      if (
        decision.type ===
        VerificationEmailResendDecisionType.CredentialExhausted
      ) {
        throw invalidVerificationEmailResendRequest();
      }

      if (decision.type === VerificationEmailResendDecisionType.CoolingDown) {
        return sendVerificationEmailResendReply(req, res, {
          emailSent: false,
          alreadyVerified: false,
          retryAfterSeconds: decision.retryAfterSeconds,
        });
      }

      /*
       * The atomic claim. The random half makes the value ours alone, so the
       * release below can only ever remove the fence this request set, never
       * one a later request set after ours expired.
       */
      const fenceValue: string = `${now.getTime()}:${crypto.randomUUID()}`;

      const didClaimFence: boolean =
        await runVerificationEmailResendFenceOperation<boolean>(
          (): Promise<boolean> => {
            return GlobalCache.setStringIfNotExists(
              VERIFICATION_EMAIL_RESEND_FENCE_NAMESPACE,
              fenceKey,
              fenceValue,
              {
                expiresInSeconds: VERIFICATION_EMAIL_RESEND_COOLDOWN_IN_SECONDS,
              },
            );
          },
        );

      if (!didClaimFence) {
        // A concurrent request won the claim and is sending right now.
        return sendVerificationEmailResendReply(req, res, {
          emailSent: false,
          alreadyVerified: false,
          retryAfterSeconds: VERIFICATION_EMAIL_RESEND_COOLDOWN_IN_SECONDS,
        });
      }

      /*
       * Mails the address STORED on the account, never one from the request.
       * Awaited all the way to the mail service, unlike the sign-in path:
       * this reply says a mail went out, and a send that fails removes its
       * own token row (see AuthenticationEmail) so it spends no cap.
       */
      try {
        await AuthenticationEmail.sendVerificationEmail(user, {
          awaitDelivery: true,
        });
      } catch (err) {
        /*
         * Nothing was sent, so the user should not be made to wait out a
         * cooldown for it. Releasing is best effort: if it fails too, the
         * fence simply expires on its own.
         */
        try {
          await GlobalCache.deleteKeyIfValue(
            VERIFICATION_EMAIL_RESEND_FENCE_NAMESPACE,
            fenceKey,
            fenceValue,
          );
        } catch (releaseErr) {
          logger.error(
            releaseErr,
            getLogAttributesFromRequest(req as RequestLike),
          );
        }

        return next(err);
      }

      // The user id only: never the address, and never a token.
      logger.info("Verification email resent", {
        ...getLogAttributesFromRequest(req as RequestLike),
        userId: userId.toString(),
      });

      return sendVerificationEmailResendReply(req, res, {
        emailSent: true,
        alreadyVerified: false,
        retryAfterSeconds: VERIFICATION_EMAIL_RESEND_COOLDOWN_IN_SECONDS,
      });
    } catch (err) {
      // A sign-up's email refused for the address's count says when to come back.
      PublicMessageRateLimit.setRetryAfterFor(res, err);
      return next(err);
    }
  },
);

/*
 * A SIGN-UP'S EMAIL, SENT AGAIN (#9816)
 *
 * The "check your email" page's resend button, for a sign-up that answered
 * every address alike: its credential names the attempt
 * (VerificationEmailResendToken.generateForSignUp), and the attempt, kept on
 * the server, says what the sign-up sent (SignUpAttempt) - so this sends
 * that again, whichever it was, and answers alike:
 *
 *   - a new account, still unverified: its verification link. Verified
 *     since - which only the address's owner can have done - it is told so,
 *     as a v1 credential is;
 *   - an account that had signed up: "you already have an account" again;
 *   - an invitation nobody has claimed: its link again (or, claimed since,
 *     "you already have an account").
 *
 * Held to the credential's own caps, read from the attempt rather than the
 * account's emails, so they are the same whoever owns the address: a
 * cooldown, so many an hour, and three resends a credential
 * (VerificationEmailResendPolicy). Counted with every other email a sign-up
 * sends to the address, per caller and per address (PublicMessageRateLimit),
 * so solving more captchas buys no more mail to one inbox. The fence of the
 * route above makes the send atomic, keyed as there by the account.
 */
type ResendSignUpEmailFunction = (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  claims: SignUpEmailResendTokenClaims;
  now: Date;
}) => Promise<void>;

const resendSignUpEmail: ResendSignUpEmailFunction = async (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  claims: SignUpEmailResendTokenClaims;
  now: Date;
}): Promise<void> => {
  const { req, res, claims, now } = data;

  const attempt: SignUpAttemptRecord | null =
    await runVerificationEmailResendFenceOperation<SignUpAttemptRecord | null>(
      (): Promise<SignUpAttemptRecord | null> => {
        return SignUpAttempt.read(claims.attemptId);
      },
    );

  // Nothing kept for it: a day gone by, or a cache that lost it.
  if (!attempt) {
    throw invalidVerificationEmailResendRequest();
  }

  const user: User | null = await UserService.findOneBy({
    query: { _id: attempt.userId },
    select: {
      _id: true,
      email: true,
      name: true,
      isEmailVerified: true,
      password: true,
      timezone: true,
      clockFormat: true,
    },
    props: {
      isRoot: true,
    },
  });

  /*
   * Mailed only to the address the sign-up typed, and only while the
   * account still has it: a credential for an address the account has
   * moved away from sends nothing.
   */
  if (
    !user ||
    !user.id ||
    !user.email ||
    user.email.toString() !== claims.email.toString()
  ) {
    throw invalidVerificationEmailResendRequest();
  }

  if (attempt.kind === SignUpAttemptKind.NewAccount && user.isEmailVerified) {
    return sendVerificationEmailResendReply(req, res, {
      emailSent: false,
      alreadyVerified: true,
      retryAfterSeconds: 0,
    });
  }

  const fenceKey: string = user.id.toString();

  const existingFence: string | null =
    await runVerificationEmailResendFenceOperation<string | null>(
      (): Promise<string | null> => {
        return GlobalCache.getString(
          VERIFICATION_EMAIL_RESEND_FENCE_NAMESPACE,
          fenceKey,
        );
      },
    );

  const fenceClaimedAtMs: number | null =
    readVerificationEmailResendFenceClaimedAtMs(existingFence);

  if (fenceClaimedAtMs !== null) {
    return sendVerificationEmailResendReply(req, res, {
      emailSent: false,
      alreadyVerified: false,
      retryAfterSeconds: Math.max(
        1,
        Math.ceil(
          VERIFICATION_EMAIL_RESEND_COOLDOWN_IN_SECONDS -
            Math.max(0, (now.getTime() - fenceClaimedAtMs) / 1000),
        ),
      ),
    });
  }

  /*
   * The sign-up's own email, then each resend of it: the attempt's
   * history, the same for every address.
   */
  const decision: VerificationEmailResendDecision =
    VerificationEmailResendPolicy.evaluate({
      sendTimes: [claims.issuedAt, ...attempt.resentAt],
      credentialIssuedAt: claims.issuedAt,
      now,
    });

  if (
    decision.type === VerificationEmailResendDecisionType.CredentialExhausted
  ) {
    throw invalidVerificationEmailResendRequest();
  }

  if (decision.type === VerificationEmailResendDecisionType.CoolingDown) {
    return sendVerificationEmailResendReply(req, res, {
      emailSent: false,
      alreadyVerified: false,
      retryAfterSeconds: decision.retryAfterSeconds,
    });
  }

  await PublicMessageRateLimit.assertMaySend({
    req: req,
    kind: PublicMessageKind.SignUpEmail,
    contacts: [PublicMessageRateLimit.forEmail(claims.email)],
  });

  const fenceValue: string = `${now.getTime()}:${crypto.randomUUID()}`;

  const didClaimFence: boolean =
    await runVerificationEmailResendFenceOperation<boolean>(
      (): Promise<boolean> => {
        return GlobalCache.setStringIfNotExists(
          VERIFICATION_EMAIL_RESEND_FENCE_NAMESPACE,
          fenceKey,
          fenceValue,
          {
            expiresInSeconds: VERIFICATION_EMAIL_RESEND_COOLDOWN_IN_SECONDS,
          },
        );
      },
    );

  if (!didClaimFence) {
    return sendVerificationEmailResendReply(req, res, {
      emailSent: false,
      alreadyVerified: false,
      retryAfterSeconds: VERIFICATION_EMAIL_RESEND_COOLDOWN_IN_SECONDS,
    });
  }

  try {
    if (attempt.kind === SignUpAttemptKind.NewAccount) {
      await AuthenticationEmail.sendVerificationEmail(user, {
        awaitDelivery: true,
      });
    } else if (user.password) {
      await AuthenticationEmail.sendAccountAlreadyExistsEmail({
        user: user,
        origin: RequestOriginUtil.fromRequest(req),
        awaitDelivery: true,
      });
    } else {
      await AuthenticationEmail.sendCompleteRegistrationEmail({
        userId: user.id,
        email: user.email,
        awaitDelivery: true,
      });
    }
  } catch (err) {
    // Nothing was sent: no cooldown is owed for it.
    try {
      await GlobalCache.deleteKeyIfValue(
        VERIFICATION_EMAIL_RESEND_FENCE_NAMESPACE,
        fenceKey,
        fenceValue,
      );
    } catch (releaseErr) {
      logger.error(releaseErr, getLogAttributesFromRequest(req as RequestLike));
    }

    throw err;
  }

  /*
   * Counted toward the credential's caps. A cache that fails here has sent
   * the email already: the fence still holds the cooldown, and the address
   * its count.
   */
  try {
    await SignUpAttempt.noteResend({
      attemptId: claims.attemptId,
      record: attempt,
      at: now,
      expiresAt: new Date(
        claims.issuedAt.getTime() +
          VERIFICATION_EMAIL_RESEND_TOKEN_EXPIRY_IN_SECONDS * 1000,
      ),
    });
  } catch (err) {
    logger.error(err, getLogAttributesFromRequest(req as RequestLike));
  }

  // The account's id only: never the address, and never a token.
  logger.info("Sign-up email resent", {
    ...getLogAttributesFromRequest(req as RequestLike),
    userId: user.id.toString(),
  });

  return sendVerificationEmailResendReply(req, res, {
    emailSent: true,
    alreadyVerified: false,
    retryAfterSeconds: VERIFICATION_EMAIL_RESEND_COOLDOWN_IN_SECONDS,
  });
};

router.post(
  "/reset-password",
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const data: JSONObject = req.body["data"];

      const user: User = BaseModel.fromJSON(data as JSONObject, User) as User;

      /*
       * The `|| ""` below already stops the token predicate from being dropped, but an absent
       * or non-scalar password would silently reset the matched account's password to `undefined`
       * or an unexpected object.
       */
      CredentialGuard.assertTextPresent(
        user.resetPasswordToken,
        "Reset password token",
        INCOMPLETE_RESET_LINK_MESSAGE,
      );
      CredentialGuard.assertPasswordPresent(user.password, "Password");

      /*
       * The new password is handed to the update below unhashed on purpose:
       * the write path mints this user a fresh salt and hashes with it. Only
       * the reset token — a high-entropy value the server generated, which
       * has to be searchable by hash — is hashed here, unsalted.
       */
      const hashedToken: string = await HashedString.hashValue(
        (user.resetPasswordToken as string) || "",
        EncryptionSecret,
      );

      const alreadySavedUser: User | null = await UserService.findOneBy({
        query: {
          resetPasswordToken: hashedToken,
        },
        select: {
          _id: true,
          password: true,
          name: true,
          email: true,
          isMasterAdmin: true,
          resetPasswordExpires: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (!alreadySavedUser) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(RESET_LINK_MESSAGES.invalid),
        );
      }

      if (
        alreadySavedUser &&
        OneUptimeDate.hasExpired(alreadySavedUser.resetPasswordExpires!)
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(RESET_LINK_MESSAGES.expired),
        );
      }

      /*
       * The one password rule, as sign-up asks it (Types/Password). Asked
       * after the link, so a person with a dead link is told to get a new one
       * rather than to fix a password they cannot use yet. UserService asks
       * again on the write, as it does for every new password; a reset used
       * to store any password at all, undoing the rule sign-up set (#9123).
       */
      const passwordRefusal: string | null = NewPasswordRule.getRefusal(
        user.password,
      );

      if (passwordRefusal) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(passwordRefusal),
        );
      }

      /*
       * The write's own hook ends a sign-in link sent before the reset, in
       * this same statement, as it does for every new password: somebody
       * resetting their password may be locking out whoever read their mail
       * (UserService.onUpdatePermitted, Types/Accounts/MagicLink).
       */
      await UserService.updateOneById({
        id: alreadySavedUser.id!,
        data: {
          password: user.password!,
          resetPasswordToken: null!,
          resetPasswordExpires: null!,
          /*
           * The reset token only ever travelled inside an email to this
           * account's current address -- changing the address clears it (see
           * UserService.onBeforeUpdate) -- so spending it proves the mailbox,
           * exactly as /verify-email does. Without this, somebody who never
           * found their welcome email would reset their password only to be
           * told at the next sign-in to go and verify the address they have
           * just proved they own.
           */
          isEmailVerified: true,
        },
        props: {
          isRoot: true,
          /*
           * The write's own hook mails the owner "Your password was changed"
           * (UserService.onUpdateSuccess), as it does for every change of a
           * password, and says from where with this. This route used to mail
           * it as well, so every reset sent the owner the same email twice.
           */
          requestOrigin: RequestOriginUtil.fromRequest(req),
        },
      });

      // Revoke all active sessions for this user on password reset
      await UserSessionService.revokeAllSessionsByUserId(alreadySavedUser.id!, {
        cause: SessionEndCause.PasswordReset,
      });

      logger.info(
        "User password reset: " + alreadySavedUser.email?.toString(),
        getLogAttributesFromRequest(req as RequestLike),
      );

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * What the session a sign-out is about to end kept to sign its person out of
 * their identity provider too (Types/SSO/IdentityProviderSignOut, #9535), or
 * null. Never fails the sign-out: one that cannot read it signs out of
 * OneUptime alone, as every sign-out did before.
 */
const findIdentityProviderSignOutBeforeSignOut: (
  data: { refreshToken: string } | { sessionId: ObjectID; userId: ObjectID },
) => Promise<SessionIdentityProviderSignOut | null> = async (
  data: { refreshToken: string } | { sessionId: ObjectID; userId: ObjectID },
): Promise<SessionIdentityProviderSignOut | null> => {
  try {
    return await UserSessionService.findIdentityProviderSignOut(data);
  } catch (err) {
    logger.warn(
      "Could not read whether this session signs out of its identity provider too; it signs out of OneUptime alone.",
    );
    logger.warn(err);
    return null;
  }
};

/*
 * A refresh of a session that is no longer live. A session the server's session
 * lengths ended already - a master admin shortened them, and every session past
 * them was ended at once (UserSessionService.endSessionsPastLengths) - says why,
 * as it would have had this refresh been the one to end it.
 */
const refuseEndedSession: (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  refreshToken: string;
}) => Promise<void> = async (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  refreshToken: string;
}): Promise<void> => {
  const endReason: SessionEndReason | null =
    await UserSessionService.getSessionLengthEndReason(data.refreshToken);

  CookieUtil.removeAllCookies(data.req, data.res);

  return Response.sendErrorResponse(
    data.req,
    data.res,
    endReason
      ? new SessionEndedException(endReason)
      : new NotAuthenticatedException("Session expired. Please sign in again."),
  );
};

const refreshTokenRateLimitMiddleware: (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> = IdentityRateLimit.getMiddleware(
  IdentityRateLimitBucket.RefreshToken,
);

router.post(
  "/refresh-token",
  refreshTokenRateLimitMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    trackAuthAttempt(res, "refresh_token");
    try {
      // Try cookie first, then fallback to request body (for mobile clients)
      const refreshToken: string | undefined =
        CookieUtil.getRefreshTokenFromExpressRequest(req) ||
        (req.body.refreshToken as string | undefined);

      if (!refreshToken) {
        CookieUtil.removeAllCookies(req, res);
        return Response.sendErrorResponse(
          req,
          res,
          new NotAuthenticatedException(
            "You are signed out. Please sign in again.",
          ),
        );
      }

      const session: UserSession | null =
        await UserSessionService.findActiveSessionByRefreshToken(refreshToken);

      if (!session || !session.id) {
        return await refuseEndedSession({ req, res, refreshToken });
      }

      if (
        session.refreshTokenExpiresAt &&
        OneUptimeDate.hasExpired(session.refreshTokenExpiresAt)
      ) {
        await UserSessionService.revokeSessionById(session.id, {
          cause: SessionEndCause.Expired,
        });
        CookieUtil.removeAllCookies(req, res);
        return Response.sendErrorResponse(
          req,
          res,
          new NotAuthenticatedException(
            "Session expired. Please sign in again.",
          ),
        );
      }

      if (!session.userId) {
        await UserSessionService.revokeSessionById(session.id, {
          reason: "Session missing user",
        });
        CookieUtil.removeAllCookies(req, res);
        return Response.sendErrorResponse(
          req,
          res,
          new NotAuthenticatedException(
            "Session expired. Please sign in again.",
          ),
        );
      }

      const user: User | null = await UserService.findOneById({
        id: session.userId,
        props: {
          isRoot: true,
        },
        select: {
          _id: true,
          email: true,
          name: true,
          isMasterAdmin: true,
          profilePictureId: true,
          timezone: true,
          clockFormat: true,
          enableTwoFactorAuth: true,
          isBlocked: true,
        },
      });

      if (!user) {
        await UserSessionService.revokeSessionById(session.id, {
          reason: "User not found",
        });
        CookieUtil.removeAllCookies(req, res);
        return Response.sendErrorResponse(
          req,
          res,
          new NotAuthenticatedException("Account no longer exists."),
        );
      }

      /*
       * Blocking revokes every session (UserService.onUpdateSuccess), so this
       * is normally reached only by a session that escaped that -- a block
       * written with ignoreHooks, or a race with the revocation. Read from
       * the row, not the per-node cache, so it applies at once.
       */
      if (user.isBlocked) {
        await UserSessionService.revokeSessionById(session.id, {
          cause: SessionEndCause.AccountBlocked,
        });
        CookieUtil.removeAllCookies(req, res);
        return Response.sendErrorResponse(
          req,
          res,
          new NotAuthenticatedException(ExceptionMessages.UserBlocked),
        );
      }

      const additionalInfo: JSONObject = (session.additionalInfo ||
        {}) as JSONObject;
      const isGlobalLogin: boolean =
        typeof additionalInfo["isGlobalLogin"] === "boolean"
          ? (additionalInfo["isGlobalLogin"] as boolean)
          : true;

      /*
       * How long a sign-in lasts (Common/Types/UserSession/SessionLength.ts):
       * the session ends once the server's session length has passed since
       * it signed in, or its person has not used OneUptime for the idle
       * timeout - by what the session knows, and while an idle timeout is
       * set, by what the Dashboard says of how long its person has not
       * clicked, typed or scrolled (inactiveForInSeconds), and of the
       * longest time they went without since the last renewal
       * (longestInactivity): a browser closed or a computer asleep past the
       * idle timeout does not come back as a session (issue #6789). Decided
       * here, never left to the browser.
       */
      const renewalBody: JSONObject | undefined = req.body as
        | JSONObject
        | undefined;

      const decision: SessionRenewalDecision =
        await UserSessionService.decideRenewal({
          session,
          reportedInactivityInSeconds: readReportedInactivityInSeconds(
            renewalBody?.[INACTIVE_FOR_IN_SECONDS_FIELD],
          ),
          reportedLongestInactivity: readReportedLongestInactivity(
            renewalBody?.[LONGEST_INACTIVITY_FIELD],
          ),
        });

      if (decision.hasEnded) {
        // Recorded with when its person was last active before it ended.
        await UserSessionService.endSessionByLength(
          session.id,
          decision.reason,
          { lastActiveAt: decision.lastActiveAt },
        );
        CookieUtil.removeAllCookies(req, res);
        return Response.sendErrorResponse(
          req,
          res,
          new SessionEndedException(decision.reason),
        );
      }

      /*
       * Whether this browser renews while its person uses OneUptime, as
       * this renewal says (issue #8188): kept with the session, so the
       * sweep may record its idle timeout soon after it ran out - and never
       * of a session whose last renewal did not say so (the mobile app, a
       * tab of an earlier release), which is decided at its next renewal.
       */
      const renewedSession: SessionMetadata | null =
        await UserSessionService.renewSessionWithNewRefreshToken({
          session,
          lastActiveAt: decision.lastActiveAt,
          lengths: decision.lengths,
          ipAddress: getClientIp(req),
          userAgent: headerValueToString(req.headers["user-agent"]),
          ...extractDeviceInfo(req),
          additionalInfo: {
            [REPORTS_ACTIVITY_WHILE_IN_USE_FIELD]:
              readReportsActivityWhileInUse(
                renewalBody?.[REPORTS_ACTIVITY_WHILE_IN_USE_FIELD],
              ),
          },
        });

      // Ended while this request was on its way: it stays ended.
      if (!renewedSession) {
        return await refuseEndedSession({ req, res, refreshToken });
      }

      CookieUtil.setUserCookie({
        expressResponse: res,
        user,
        isGlobalLogin,
        ...getSessionCookieFields(renewedSession),
      });

      // Generate access token for response body (used by mobile clients)
      const newAccessToken: string = JSONWebToken.signUserLoginToken({
        tokenData: {
          userId: user.id!,
          email: user.email!,
          name: user.name!,
          timezone: user.timezone || null,
          isMasterAdmin: user.isMasterAdmin!,
          isGlobalLogin: isGlobalLogin,
          sessionId: renewedSession.session.id!,
          signedInAt: renewedSession.signedInAt,
          lastActiveAt: renewedSession.lastActiveAt,
        },
        expiresInSeconds: renewedSession.accessTokenExpiresInSeconds,
      });

      return Response.sendJsonObjectResponse(req, res, {
        accessToken: newAccessToken,
        refreshToken: renewedSession.refreshToken,
        refreshTokenExpiresAt:
          renewedSession.refreshTokenExpiresAt.toISOString(),
      });
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/logout",
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      // Try cookie first, then fallback to request body (for mobile clients)
      const refreshToken: string | undefined =
        CookieUtil.getRefreshTokenFromExpressRequest(req) ||
        (req.body.refreshToken as string | undefined);

      const revokeOptions: RevokeSessionOptions = {
        cause: SessionEndCause.SignedOut,
        // Where they signed out from, for the audit log's entry.
        requestOrigin: RequestOriginUtil.fromRequest(req),
      };

      /*
       * What the session this sign-out ends kept to sign its person out of
       * their identity provider too (#9535), read from it just before it
       * ends, by whichever of its credentials ends it below - so it is the
       * very session that ended.
       */
      let endedSessionProviderSignOut: SessionIdentityProviderSignOut | null =
        null;

      let providerSignOutBeforeEnd: SessionIdentityProviderSignOut | null =
        refreshToken
          ? await findIdentityProviderSignOutBeforeSignOut({ refreshToken })
          : null;

      let hasEndedSession: boolean = refreshToken
        ? await UserSessionService.revokeSessionByRefreshToken(
            refreshToken,
            revokeOptions,
          )
        : false;

      if (hasEndedSession) {
        endedSessionProviderSignOut = providerSignOutBeforeEnd;
      }

      /*
       * The refresh token matched no live session: the session it named
       * may have been renewed by a request whose answer never reached the
       * client - the server rotates the refresh token at every renewal and
       * keeps only the new one - and would stay signed in on the server
       * though its person signed out (issue #8592). The access token the
       * client still holds names that session: its own signature says so,
       * expired or not (DecodeOptions.acceptExpired, for this and nothing
       * else), and only its user's live session is ended.
       */
      if (!hasEndedSession) {
        const accessToken: string | undefined =
          UserMiddleware.getAccessTokenFromExpressRequest(req);
        let sessionOfAccessToken: SessionToSignOut | null = null;

        if (accessToken) {
          try {
            /*
             * Whose session it is and which, and nothing else: no claim of
             * the token grants anything here - whether its person is a
             * master admin is answered by readRequestSession alone
             * (MasterAdminSessionClaimGuard).
             */
            const { userId, sessionId }: JSONWebTokenData = JSONWebToken.decode(
              accessToken,
              JsonWebTokenPurpose.UserSession,
              { acceptExpired: true },
            );

            sessionOfAccessToken = sessionId ? { userId, sessionId } : null;
          } catch {
            // Not a session's token OneUptime signed: nothing to end.
            sessionOfAccessToken = null;
          }
        }

        if (sessionOfAccessToken) {
          providerSignOutBeforeEnd =
            await findIdentityProviderSignOutBeforeSignOut({
              sessionId: sessionOfAccessToken.sessionId,
              userId: sessionOfAccessToken.userId,
            });

          hasEndedSession = await UserSessionService.revokeLiveSessionOfUser(
            {
              userId: sessionOfAccessToken.userId,
              sessionId: sessionOfAccessToken.sessionId,
            },
            revokeOptions,
          );

          if (hasEndedSession) {
            endedSessionProviderSignOut = providerSignOutBeforeEnd;
          }
        }
      }

      /*
       * Still nothing ended: a browser whose renewal's answer was lost, and
       * whose access-token cookie has gone since - it lives fifteen
       * minutes - sends no token that names its session (issue #8638). Its
       * sign-out cookie still does (CookieUtil.setUserCookie): signed for
       * that and nothing else, sent only to this route, and read from the
       * cookie only. As above, only that live session of its own user is
       * ended.
       */
      if (!hasEndedSession) {
        const sessionSignOutToken: string | undefined =
          CookieUtil.getSessionSignOutTokenFromExpressRequest(req);
        let sessionToSignOut: SessionToSignOut | null = null;

        if (sessionSignOutToken) {
          try {
            sessionToSignOut =
              JSONWebToken.decodeSessionToSignOut(sessionSignOutToken);
          } catch {
            // Not a sign-out cookie OneUptime signed, or one that ran out.
            sessionToSignOut = null;
          }
        }

        if (sessionToSignOut) {
          providerSignOutBeforeEnd =
            await findIdentityProviderSignOutBeforeSignOut({
              sessionId: sessionToSignOut.sessionId,
              userId: sessionToSignOut.userId,
            });

          hasEndedSession = await UserSessionService.revokeLiveSessionOfUser(
            {
              userId: sessionToSignOut.userId,
              sessionId: sessionToSignOut.sessionId,
            },
            revokeOptions,
          );

          if (hasEndedSession) {
            endedSessionProviderSignOut = providerSignOutBeforeEnd;
          }
        }
      }

      CookieUtil.removeAllCookies(req, res);

      /*
       * The OneUptime session has ended, so the browser may now be sent on
       * to the identity provider, to end its session there too: only for a
       * session that kept what that takes, and while its provider is still
       * on and still asks for it (IdentityProviderSignOut.getSignOutUrl).
       * The sign-out page goes there instead of the sign-in page, and the
       * provider sends the browser back to the sign-in page.
       */
      const identityProviderSignOutUrl: string | null =
        endedSessionProviderSignOut
          ? await IdentityProviderSignOut.getSignOutUrl(
              endedSessionProviderSignOut,
            )
          : null;

      if (identityProviderSignOutUrl) {
        return Response.sendJsonObjectResponse(req, res, {
          [IDENTITY_PROVIDER_SIGN_OUT_URL_FIELD]: identityProviderSignOutUrl,
        });
      }

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      /*
       * Ending the session failed - the database could not be reached, say.
       * The browser is still left with none of the session's cookies, so it
       * holds no token of the session any more and the next person on it is
       * not signed in (issue #9508); the failure is still answered, and
       * logged, as one.
       */
      if (!res.headersSent) {
        CookieUtil.removeAllCookies(req, res);
      }

      return next(err);
    }
  },
);

router.post(
  "/verify-totp-auth",
  twoFactorRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    return login({
      req: req,
      res: res,
      next: next,
      verifyTotpAuth: true,
      verifyWebAuthn: false,
      verifyTotpEnrolment: false,
      verifyBackupCode: false,
    });
  },
);

router.post(
  "/verify-webauthn-auth",
  twoFactorRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    return login({
      req: req,
      res: res,
      next: next,
      verifyTotpAuth: false,
      verifyWebAuthn: true,
      verifyTotpEnrolment: false,
      verifyBackupCode: false,
    });
  },
);

/*
 * The options for a security key's prompt at sign-in: the step before
 * /verify-webauthn-auth (#9822, Types/Accounts/SecurityKeySignIn).
 *
 * A sign-in route like the second steps around it, and for the same
 * reasons. Nobody is signed in, so the request carries the email and
 * password again (or the sign-in link's token) and passes every check
 * /login makes: an address with no account, an account with no password yet
 * and a wrong password are refused alike, in the time a password check
 * takes, so the options say nothing about an address to anyone who has not
 * proved it. They name the keys of the account the password proved, and its
 * challenge is kept for that account only. On the second step's limiter, as
 * a password oracle in its own right, and nobody is signed in by it: the
 * key's answer goes to /verify-webauthn-auth.
 */
router.post(
  SECURITY_KEY_SIGN_IN_OPTIONS_ROUTE,
  twoFactorRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    return login({
      req: req,
      res: res,
      next: next,
      verifyTotpAuth: false,
      verifyWebAuthn: false,
      verifyTotpEnrolment: false,
      verifyBackupCode: false,
      securityKeySignInOptions: true,
    });
  },
);

/*
 * The way back in when the second factor itself is unreachable: the phone with
 * the authenticator app is gone, or the security key is in a taxi.
 *
 * Without this route the account is simply lost. Every other second step here
 * demands the very device that has stopped existing, and the only remedy left
 * is a master admin running `resetTwoFactorAuth` -- which is fine for a
 * company with an admin on hand at 2am and useless for everybody else,
 * including the master admin themselves.
 *
 * WHY IT IS NOT A WEAKER DOOR
 *
 * It sits on a sign-in limiter bucket of its own (backupCodeRateLimit), and
 * its wrong codes are counted for the account on a count of their own
 * (TwoFactorWrongCodes), but the code space is what actually guards it: ten
 * characters over a 32 symbol alphabet is 2^50, so a caller holding the
 * password guesses one of the user's ten remaining codes with probability
 * ~10/2^50 per attempt. That is roughly ten orders of magnitude further out
 * of reach than the six digit TOTP space the limiter was sized for -- the
 * limits are a backstop here, not the control.
 *
 * Codes are single use and consumed by one conditional UPDATE inside Postgres
 * (UserTwoFactorBackupCodeService.consumeCode), so two requests carrying the
 * same code cannot both succeed.
 */
router.post(
  "/verify-backup-code",
  backupCodeRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    return login({
      req: req,
      res: res,
      next: next,
      verifyTotpAuth: false,
      verifyWebAuthn: false,
      verifyTotpEnrolment: false,
      verifyBackupCode: true,
    });
  },
);

/*
 * Finishes a two factor auth setup that an admin made mandatory, and signs the
 * user in in the same breath.
 *
 * This is a LOGIN route rather than something inside the product, and that is
 * the whole security design. The user reaching it has proved their password
 * but holds no session, no cookie and no token -- /login handed them a QR code
 * and nothing else. The alternative ("sign them in, then refuse to let them do
 * anything until they enrol") does not work here: CookieUtil.setUserCookie
 * writes a full-privilege JWT at path "/", and UserAuthorization validates it
 * statelessly without ever consulting the session table or
 * `enableTwoFactorAuth`. A gate drawn in the dashboard would be decoration --
 * the same cookie answers curl.
 *
 * So the credential is minted in exactly one place, `finalizeUserLogin`, and
 * an account under a mandate with nothing set up reaches it only through this
 * handler, only after a code has verified against the secret it was issued.
 *
 * The cost of being session-less is that the browser re-submits email and
 * password with this request. That is what /verify-totp-auth already does, and
 * it means there is no ambient authority for a cross-site request to ride and
 * no half-authenticated intermediate credential to steal.
 */
router.post(
  "/verify-totp-enrolment",
  twoFactorRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    return login({
      req: req,
      res: res,
      next: next,
      verifyTotpAuth: false,
      verifyWebAuthn: false,
      verifyTotpEnrolment: true,
      verifyBackupCode: false,
    });
  },
);

/*
 * The other way to finish that setup (issue #9764,
 * Types/Accounts/SecondStepEnrolment): a security key - a USB or NFC key,
 * or the device's own fingerprint, face or screen lock - in place of an
 * authenticator app, for somebody who has a key but no app.
 *
 * Two requests, as the profile's Add Security Key makes: the options for
 * the browser's prompt, then the key's answer to them. Both are sign-in
 * routes like /verify-totp-enrolment, and for the same reasons: there is no
 * session until the key works, each request carries the email and password
 * again (or the sign-in link's token) and passes every check /login makes,
 * and both sit on the second step's limiter, since each is a password
 * oracle in its own right. The options are for the account the password
 * proves and the challenge is kept for it on the server, so a key answers
 * for that account and for no other. Only the second request signs anybody
 * in, and only once the key's answer has verified and the key is saved.
 */
router.post(
  SECURITY_KEY_ENROLMENT_OPTIONS_ROUTE,
  twoFactorRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    return login({
      req: req,
      res: res,
      next: next,
      verifyTotpAuth: false,
      verifyWebAuthn: false,
      verifyTotpEnrolment: false,
      verifyBackupCode: false,
      securityKeyEnrolment: SecurityKeyEnrolmentStage.Options,
    });
  },
);

/*
 * POST /mobile-passkey-enrolment-options - the browser page a mobile app
 * opened (Accounts' /accounts/mobile-passkey-enrolment, #9817) reading the
 * options for the phone's prompt, by the id the app was answered above
 * (Server/Services/MobilePasskeyEnrolmentService). Nobody is signed in to
 * ask: the id, random and read once within minutes, is all it takes, and
 * all it gives is the options - the challenge and the name the prompt
 * shows. No key is saved and nobody is signed in here: the passkey's answer
 * goes back to the app, which sends it to /verify-security-key-enrolment
 * with the password. Same-origin only, as the passkey sign-in page's
 * requests are, on the passkeys' limiter; never cached.
 */
router.post(
  MOBILE_PASSKEY_ENROLMENT_OPTIONS_ROUTE,
  passkeyRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    Response.setNoCacheHeaders(res);

    try {
      assertPasskeyOrigin(req);

      const options: JSONObject =
        await MobilePasskeyEnrolmentService.takeOptions(
          req.body?.["handOffId"],
        );

      return Response.sendJsonObjectResponse(req, res, {
        options: options,
      });
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  VERIFY_SECURITY_KEY_ENROLMENT_ROUTE,
  twoFactorRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    return login({
      req: req,
      res: res,
      next: next,
      verifyTotpAuth: false,
      verifyWebAuthn: false,
      verifyTotpEnrolment: false,
      verifyBackupCode: false,
      securityKeyEnrolment: SecurityKeyEnrolmentStage.Verify,
    });
  },
);

router.post(
  "/login",
  loginRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    trackAuthAttempt(res, "password");
    return login({
      req: req,
      res: res,
      next: next,
      verifyTotpAuth: false,
      verifyWebAuthn: false,
      verifyTotpEnrolment: false,
      verifyBackupCode: false,
    });
  },
);

/*
 * POST /login-with-magic-link -- the first step of a sign-in begun with a
 * sign-in link (Types/Accounts/MagicLink): the page the link opens posts its
 * token here once its reader presses Sign In. It is `login()`, with the link
 * standing in for the email and password, so everything after the password
 * holds as it does for a password: a blocked account is refused, the
 * server's SSO requirement applies, and an account with two factor
 * authentication is sent to its second step - which carries the token
 * again, as a password sign-in's carries the password - before the link is
 * spent and a session made.
 *
 * The token is a server-minted random UUID - 122 bits - that works once and
 * for minutes, so there is nothing to guess. The limiter in front of it, on
 * a bucket of its own, bounds work instead: every request hashes its token
 * and looks it up (IdentityRateLimit's MAGIC_LINK_BUCKET). No captcha: the
 * request for the link carried one, where it is on. The second steps keep
 * their own limiters.
 */
const magicLinkRateLimit: (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> = IdentityRateLimit.getMiddleware(
  IdentityRateLimitBucket.MagicLink,
);

router.post(
  "/login-with-magic-link",
  magicLinkRateLimit,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    trackAuthAttempt(res, "magic_link");
    Response.setNoCacheHeaders(res);

    return login({
      req: req,
      res: res,
      next: next,
      verifyTotpAuth: false,
      verifyWebAuthn: false,
      verifyTotpEnrolment: false,
      verifyBackupCode: false,
      isMagicLinkFirstStep: true,
    });
  },
);

type FetchTotpAuthListFunction = (userId: ObjectID) => Promise<{
  totpAuthList: Array<UserTotpAuth>;
  webAuthnList: Array<UserWebAuthn>;
}>;

const fetchTotpAuthList: FetchTotpAuthListFunction = async (
  userId: ObjectID,
): Promise<{
  totpAuthList: Array<UserTotpAuth>;
  webAuthnList: Array<UserWebAuthn>;
}> => {
  const totpAuthList: Array<UserTotpAuth> = await UserTotpAuthService.findBy({
    query: {
      userId: userId,
      isVerified: true,
    },
    select: {
      _id: true,
      userId: true,
      name: true,
    },
    limit: LIMIT_PER_PROJECT,
    skip: 0,
    props: {
      isRoot: true,
    },
  });

  const webAuthnList: Array<UserWebAuthn> = await UserWebAuthnService.findBy({
    query: {
      userId: userId,
      isVerified: true,
    },
    select: {
      _id: true,
      userId: true,
      name: true,
      /*
       * Which of them are passkeys: the mobile app, which cannot answer a
       * security key's challenge, offers its own passkey sign-in for one
       * instead (#9817). Said only to whoever proved the password.
       */
      isPasskey: true,
    },
    limit: LIMIT_PER_PROJECT,
    skip: 0,
    props: {
      isRoot: true,
    },
  });

  return {
    totpAuthList: totpAuthList || [],
    webAuthnList: webAuthnList || [],
  };
};

/*
 * The name a forced enrolment is filed under.
 *
 * `UserTotpAuth.name` is NOT NULL and the user never gets to type one here --
 * they are being marched through setup, not browsing a settings page -- so the
 * server has to supply something. It shows up in their profile afterwards, and
 * they can rename it there. A security key set up at sign-in is filed the
 * same way (Types/Accounts/SecondStepEnrolment).
 */
const FORCED_TOTP_ENROLMENT_NAME: string = SIGN_IN_AUTHENTICATOR_APP_NAME;

/**
 * The pending TOTP enrolment to draw a QR code from, reusing one if it exists.
 *
 * Reuse rather than always-create, for two reasons that pull the same way:
 * refreshing the login page must not invalidate a QR code the user has already
 * scanned into their phone, and a user who opens the login page five times
 * should not leave five orphaned secrets behind them.
 *
 * The row is created unverified, which is what keeps it invisible to the rest
 * of the system: `fetchTotpAuthList` selects `isVerified: true`, so a pending
 * enrolment lying around never satisfies the two factor gate and never appears
 * as a method the user could choose at the challenge screen.
 *
 * The secret and the otpauth URL are minted server-side by
 * UserTotpAuthService.onBeforeCreate -- which is also why the props carry
 * `userId` alongside `isRoot`: the hook reads the owner from the props, not
 * from the data, and refuses the create without it.
 */
type GetOrCreatePendingTotpEnrolmentFunction = (
  userId: ObjectID,
) => Promise<UserTotpAuth>;

const getOrCreatePendingTotpEnrolment: GetOrCreatePendingTotpEnrolmentFunction =
  async (userId: ObjectID): Promise<UserTotpAuth> => {
    const existingPendingEnrolment: UserTotpAuth | null =
      await UserTotpAuthService.findOneBy({
        query: {
          userId: userId,
          isVerified: false,
        },
        select: {
          _id: true,
          twoFactorOtpUrl: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (
      existingPendingEnrolment &&
      existingPendingEnrolment.twoFactorOtpUrl &&
      existingPendingEnrolment.id
    ) {
      return existingPendingEnrolment;
    }

    const newEnrolment: UserTotpAuth = new UserTotpAuth();
    newEnrolment.name = FORCED_TOTP_ENROLMENT_NAME;

    return UserTotpAuthService.create({
      data: newEnrolment,
      props: {
        isRoot: true,
        userId: userId,
      },
    });
  };

/*
 * The answer to a code that was not checked, because the account is waiting
 * after too many wrong codes in a row (TwoFactorWrongCodes), or because the
 * count could not be read. Reached only after the password or a sign-in link
 * was accepted, so the waiting message may say what is going on; the
 * unavailable one is the sign-in limiter's, word for word.
 *
 * onWaiting runs when the account is waiting, before the answer: the sign-in
 * handler records the refused sign-in in the audit log there, so the refusal
 * itself stays the first thing its branch does (TwoFactorWrongCodesGuard).
 */
type SendCodeNotCheckedFunction = (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  kind: TwoFactorCodeKind;
  check: TwoFactorCodeCheck;
  onWaiting?: (() => void) | undefined;
}) => void;

const sendCodeNotChecked: SendCodeNotCheckedFunction = (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  kind: TwoFactorCodeKind;
  check: TwoFactorCodeCheck;
  onWaiting?: (() => void) | undefined;
}): void => {
  if (data.check.outcome === TwoFactorCodeCheckOutcome.Waiting) {
    data.onWaiting?.();

    const setHeader: unknown = (data.res as unknown as Record<string, unknown>)[
      "setHeader"
    ];

    if (typeof setHeader === "function") {
      (setHeader as (name: string, value: string) => void).call(
        data.res,
        "Retry-After",
        String(data.check.waitSeconds),
      );
    }

    return Response.sendErrorResponse(
      data.req,
      data.res,
      new TooManyRequestsException(
        TwoFactorWrongCodes.getWaitingMessage(
          data.kind,
          data.check.waitSeconds,
        ),
      ),
    );
  }

  return Response.sendErrorResponse(
    data.req,
    data.res,
    new ServiceUnavailableException(IDENTITY_COUNTER_UNAVAILABLE_MESSAGE),
  );
};

/*
 * After a counted attempt that did not sign in - a wrong code, an app that
 * is not the account's, or a request that failed before its code could be
 * checked: once the waits have begun, the owner is emailed, at most once a
 * day (TwoFactorWrongCodes.shouldTellOwner), at the address on the account
 * rather than in the browser that entered the codes. The mail is told whether
 * this attempt's sign-in began with a link, since what the owner should do
 * next depends on it.
 *
 * Called from a `finally`, so it never throws: the mail is never awaited,
 * and nothing here may change the answer the caller gets, whatever the mail
 * server or Valkey says.
 */
type TellOwnerAboutWrongCodeFunction = (data: {
  req: ExpressRequest;
  user: User;
  check: TwoFactorCodeCheck;
  isMagicLinkSignIn: boolean;
}) => Promise<void>;

const tellOwnerAboutWrongCode: TellOwnerAboutWrongCodeFunction = async (data: {
  req: ExpressRequest;
  user: User;
  check: TwoFactorCodeCheck;
  isMagicLinkSignIn: boolean;
}): Promise<void> => {
  try {
    // Read while the request is open: the count below is awaited first.
    const origin: RequestOrigin = RequestOriginUtil.fromRequest(data.req);

    const shouldTellOwner: boolean = await TwoFactorWrongCodes.shouldTellOwner({
      userId: data.user.id!,
      wrongCodesInARow: data.check.wrongCodesInARow,
    });

    if (!shouldTellOwner) {
      return;
    }

    logger.warn(
      `Wrong two factor codes in a row for user ${data.user.id!.toString()}: ${data.check.wrongCodesInARow}. Each next code now waits.`,
      getLogAttributesFromRequest(data.req as RequestLike),
    );

    AuthenticationEmail.sendTwoFactorWrongCodesEmail({
      user: data.user,
      wrongCodesInARow: data.check.wrongCodesInARow,
      isMagicLinkSignIn: data.isMagicLinkSignIn,
      origin: origin,
    }).catch((err: Error) => {
      logger.error(err, getLogAttributesFromRequest(data.req as RequestLike));
    });
  } catch (err) {
    logger.error(err, getLogAttributesFromRequest(data.req as RequestLike));
  }
};

/*
 * The three second-step modes this handler serves, on top of a plain password
 * login when all of them are false.
 *
 * `verifyTotpEnrolment` is the one an ADMIN creates. The other two prove a
 * factor the account already has; this one sets a factor up, for an account
 * that is required to use two factor auth and has nothing behind that
 * requirement yet. It is a login stage rather than a page inside the product
 * because the session must not exist until the factor does -- see the
 * enrolment branch below.
 *
 * `securityKeyEnrolment` is the other way to set that factor up (#9764,
 * Types/Accounts/SecondStepEnrolment): a security key, in two requests - the
 * options for the browser's prompt (Options), which signs nobody in, then the
 * key's answer to them (Verify), which saves the key and signs in. Both are
 * enrolments, held to everything `verifyTotpEnrolment` is held to.
 *
 * `isMagicLinkFirstStep` is POST /login-with-magic-link: a first step that
 * proves the account with a sign-in link instead of its email and password
 * (Types/Accounts/MagicLink). A second step needs no flag of its own for
 * that: it finishes whichever first step began it, by what its request
 * carries -- the password again, or the link's token again.
 */

/*
 * The second factor a login proved, for the audit log's sign-in entry
 * (SessionSignIn): the step it is finishing, or none for an account
 * without one. An enrolment proves the second step it sets up.
 */
const getSecondFactorOfLogin: (stage: {
  verifyTotpAuth: boolean;
  verifyWebAuthn: boolean;
  verifyTotpEnrolment: boolean;
  verifyBackupCode: boolean;
  securityKeyEnrolment?: SecurityKeyEnrolmentStage | undefined;
}) => SecondFactor | undefined = (stage: {
  verifyTotpAuth: boolean;
  verifyWebAuthn: boolean;
  verifyTotpEnrolment: boolean;
  verifyBackupCode: boolean;
  securityKeyEnrolment?: SecurityKeyEnrolmentStage | undefined;
}): SecondFactor | undefined => {
  if (stage.verifyTotpAuth || stage.verifyTotpEnrolment) {
    return SecondFactor.AuthenticatorApp;
  }

  if (stage.verifyWebAuthn || stage.securityKeyEnrolment) {
    return SecondFactor.SecurityKey;
  }

  if (stage.verifyBackupCode) {
    return SecondFactor.BackupCode;
  }

  return undefined;
};

type LoginFunction = (options: {
  req: ExpressRequest;
  res: ExpressResponse;
  next: NextFunction;
  verifyTotpAuth: boolean;
  verifyWebAuthn: boolean;
  verifyTotpEnrolment: boolean;
  verifyBackupCode: boolean;
  securityKeyEnrolment?: SecurityKeyEnrolmentStage | undefined;
  // The options for a security key's prompt, before /verify-webauthn-auth (#9822).
  securityKeySignInOptions?: boolean | undefined;
  isMagicLinkFirstStep?: boolean | undefined;
}) => Promise<void>;

const login: LoginFunction = async (options: {
  req: ExpressRequest;
  res: ExpressResponse;
  next: NextFunction;
  verifyTotpAuth: boolean;
  verifyWebAuthn: boolean;
  verifyTotpEnrolment: boolean;
  verifyBackupCode: boolean;
  securityKeyEnrolment?: SecurityKeyEnrolmentStage | undefined;
  securityKeySignInOptions?: boolean | undefined;
  isMagicLinkFirstStep?: boolean | undefined;
}): Promise<void> => {
  const req: ExpressRequest = options.req;
  const res: ExpressResponse = options.res;
  const next: NextFunction = options.next;
  const verifyTotpAuth: boolean = options.verifyTotpAuth;
  const verifyWebAuthn: boolean = options.verifyWebAuthn;
  const verifyTotpEnrolment: boolean = options.verifyTotpEnrolment;
  const verifyBackupCode: boolean = options.verifyBackupCode;
  const securityKeyEnrolment: SecurityKeyEnrolmentStage | undefined =
    options.securityKeyEnrolment;
  const securityKeySignInOptions: boolean =
    options.securityKeySignInOptions === true;
  const isMagicLinkFirstStep: boolean = options.isMagicLinkFirstStep === true;

  /*
   * True for every request that is finishing a two factor login rather than
   * starting one. Named once because it appears in three places -- the captcha
   * skip, the "show the challenge" gate, and the factor dispatch below -- and
   * a new mode added to two of the three is exactly the bug that would let a
   * second step fall through to the challenge screen it was answering.
   */
  const isSecondStep: boolean =
    verifyTotpAuth ||
    verifyWebAuthn ||
    verifyTotpEnrolment ||
    verifyBackupCode ||
    Boolean(securityKeyEnrolment) ||
    securityKeySignInOptions;

  /*
   * Recovery codes minted during a forced enrolment, carried out to the
   * response so the sign-in page can show them once before it redirects.
   *
   * Declared out here rather than inside the enrolment branch because the
   * successful-login response is built in one place at the bottom for every
   * path through this handler. Empty for every other path, and the response
   * omits the key entirely when it is empty -- a login that minted nothing
   * must not look to the page like a login that did.
   */
  let enrolmentBackupCodes: Array<string> = [];

  /*
   * True when an enrolment found recovery codes already on the account and so
   * minted none. Distinguishes "nothing to show you" from "nothing to show you
   * because you have nothing", which the sign-in page acts on differently.
   */
  let enrolmentAccountAlreadyHadCodes: boolean = false;

  try {
    const miscDataProps: JSONObject =
      (req.body["miscDataProps"] as JSONObject) || {};

    /*
     * Only the first step of a login carries a captcha. hCaptcha tokens are
     * single use, so the second step cannot replay the one the password step
     * already spent, and demanding a fresh one would mean rendering a second
     * challenge in the middle of an authentication the user has already
     * mostly completed.
     *
     * Nor does a first step made with a sign-in link: the captcha guards
     * against guessing, and the link is a server-minted random token, sent
     * by a request that carried a captcha of its own (/send-magic-link).
     */
    if (!isSecondStep && !isMagicLinkFirstStep) {
      await CaptchaUtil.verifyCaptcha({
        token:
          (miscDataProps["captchaToken"] as string | undefined) ||
          (req.body["captchaToken"] as string | undefined),
        remoteIp: getClientIp(req) || null,
      });
    }

    const data: JSONObject = req.body["data"];

    /*
     * The sign-in link this request proves the account with, in place of its
     * password (Types/Accounts/MagicLink), or null when the password proves
     * it. POST /login-with-magic-link always signs in with a link; a second
     * step does when it carries the link's token again; /login never does.
     * A token that is present but not one ("" from readToken) is a link that
     * does not work - never a password sign-in.
     */
    const magicLinkToken: string | null =
      isMagicLinkFirstStep || isSecondStep ? MagicLink.readToken(data) : null;

    const isMagicLinkSignIn: boolean =
      isMagicLinkFirstStep || magicLinkToken !== null;

    /*
     * The request body is NOT logged here. This handler is shared by password
     * login, TOTP verification and WebAuthn verification, so the body carries a
     * plaintext password, a TOTP code, or a WebAuthn assertion on every call --
     * and DEBUG output goes to stdout, the recent-log buffer and telemetry at
     * once. Log the stage instead; the user is identified by the request
     * attributes. (A sign-in link's token is a credential like the others.)
     */
    logger.debug(
      "Login request received. stage: " +
        (verifyTotpAuth
          ? "totp"
          : verifyWebAuthn
            ? "webauthn"
            : verifyTotpEnrolment
              ? "totp-enrolment"
              : securityKeyEnrolment
                ? "security-key-enrolment"
                : securityKeySignInOptions
                  ? "security-key-sign-in-options"
                  : verifyBackupCode
                    ? "backup-code"
                    : isMagicLinkFirstStep
                      ? "magic-link"
                      : "password"),
      getLogAttributesFromRequest(req as RequestLike),
    );

    const user: User = BaseModel.fromJSON(data as JSONObject, User) as User;

    if (
      !isMagicLinkSignIn &&
      (!CredentialGuard.isEmailValue(user.email) ||
        !CredentialGuard.isPasswordValue(user.password))
    ) {
      return Response.sendErrorResponse(
        req,
        res,
        new BadDataException("Email and password are required."),
      );
    }

    /*
     * While a master admin has turned sign-in links off, none signs anybody
     * in - one sent before they were turned off included, at every stage, so
     * a second step begun with a link finishes nowhere either.
     */
    if (
      isMagicLinkSignIn &&
      (await GlobalConfigService.getMagicLinkLoginTurnedOff())
    ) {
      return Response.sendErrorResponse(
        req,
        res,
        new BadDataException(MAGIC_LINK_TURNED_OFF_MESSAGE),
      );
    }

    /*
     * The submitted password stays plaintext until the account is on hand:
     * its hash cannot be computed without that account's own salt, so there
     * is nothing to pre-hash and nothing to query by. Empty for a sign-in
     * with a link, which never reaches the password check.
     */
    const submittedPassword: string = isMagicLinkSignIn
      ? ""
      : user.password!.toString();

    const signInSelect: Select<User> = {
      _id: true,
      password: true,
      passwordSalt: true,
      name: true,
      email: true,
      isMasterAdmin: true,
      isEmailVerified: true,
      isBlocked: true,
      profilePictureId: true,
      timezone: true,
      clockFormat: true,
      enableTwoFactorAuth: true,
      // Whether single sign-on made the account (#13125).
      isPasswordGenerated: true,
    };

    /*
     * The account: by the address typed, for a password; by the token, for
     * a sign-in link - the account whose latest link it is, while that link
     * still works. The link is only read here; it is spent once the whole
     * sign-in has succeeded (spendMagicLink, below), so it still stands in
     * for the password at the second step.
     */
    const alreadySavedUser: User | null = isMagicLinkSignIn
      ? await UserService.findByMagicLinkToken({
          token: magicLinkToken || "",
          select: signInSelect,
        })
      : await UserService.findOneBy({
          query: { email: user.email! },
          select: signInSelect,
          props: {
            isRoot: true,
          },
        });

    /*
     * A link that is not one, has been used, has expired or was replaced by
     * a newer one: answered alike, so the answer says nothing about which -
     * and not as a wrong password, which it is not.
     */
    if (isMagicLinkSignIn && !alreadySavedUser) {
      return Response.sendErrorResponse(
        req,
        res,
        new BadDataException(MAGIC_LINK_INVALID_MESSAGE),
      );
    }

    /*
     * Spends the sign-in link this request proved the account with, once:
     * true when it is spent - by this call, or by an earlier one in this
     * request - and false when there was nothing left to spend, because
     * another request spent it first or it stopped working. Nothing is
     * signed in then.
     *
     * Called where the sign-in is decided, and nowhere sooner: once the
     * second factor has passed, or straight away for an account without
     * one. A step that spends something scarce or shows something once
     * calls it first - before a backup code is spent, and before an
     * enrolment is saved and its recovery codes minted - so that losing a
     * race for the link, a credential a fresh email replaces, never costs a
     * credential that nothing replaces.
     *
     * Spending a link proves the mailbox it was sent to, so the address is
     * verified with it, as a password reset verifies it. Never fatal: the
     * link is spent and the sign-in is going ahead, so a failed write leaves
     * the address unverified, to be proved another time, rather than
     * refusing a sign-in that has already cost the link.
     */
    let isMagicLinkSpent: boolean = false;

    const spendMagicLink: (account: User) => Promise<boolean> = async (
      account: User,
    ): Promise<boolean> => {
      if (isMagicLinkSpent) {
        return true;
      }

      isMagicLinkSpent = await UserService.consumeMagicLinkToken({
        userId: account.id!,
        token: magicLinkToken || "",
      });

      if (isMagicLinkSpent && !account.isEmailVerified) {
        try {
          await UserService.updateOneById({
            id: account.id!,
            data: {
              isEmailVerified: true,
            },
            props: {
              isRoot: true,
            },
          });

          account.isEmailVerified = true;
        } catch (err) {
          logger.error(err, getLogAttributesFromRequest(req as RequestLike));
        }
      }

      return isMagicLinkSpent;
    };

    if (alreadySavedUser) {
      /*
       * No password yet: an invitation nobody has claimed, or an account a
       * master admin made without one. Answered as a wrong password is, and
       * after as long as a password check takes: "You have not signed up so
       * far" told anyone who typed an address that it had an account (#9745).
       * Its person signs up through their invitation, or asks Forgot password
       * for the link to set their first password (#9260).
       */
      if (!alreadySavedUser.password) {
        await PasswordHash.spendVerificationTime(submittedPassword);

        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Email or password does not match."),
        );
      }

      /*
       * A failed attempt on this account, for the audit log of every project
       * its person is a member of (issue #6788). Recorded once this request
       * has been answered, and nothing about it reaches the answer: an
       * address nobody has is never recorded, so an answer that waited for
       * the audit log would say the account exists (FailedSignInAuditLog).
       */
      const recordFailedSignIn: (reason: SignInFailureReason) => void = (
        reason: SignInFailureReason,
      ): void => {
        FailedSignInAuditLog.record({
          req: req,
          userId: alreadySavedUser.id!,
          reason: reason,
          signIn: {
            method: isMagicLinkSignIn
              ? SignInMethod.SignInLink
              : SignInMethod.Password,
          },
        });
      };

      /*
       * Verified once, against this user's own salt, and reused for the
       * final gate below. Re-verifying there would repeat the legacy-hash
       * upgrade write on every login of an un-upgraded account.
       *
       * A sign-in link stands in for the password (Types/Accounts/MagicLink):
       * the account was found by the link's token, still working, so there
       * is no password to check, and every check after this one holds for a
       * link as it does for a password.
       */
      const isPasswordValid: boolean =
        isMagicLinkSignIn ||
        (await UserService.verifyHashedColumnValue({
          item: alreadySavedUser,
          columnName: "password",
          plainValue: submittedPassword,
        }));

      if (!isPasswordValid) {
        recordFailedSignIn(SignInFailureReason.WrongPassword);

        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException("Email or password does not match."),
        );
      }

      /*
       * Blocked by a master admin. Checked on every stage -- password, TOTP,
       * WebAuthn, backup code, forced enrolment -- because each one of them
       * ends in finalizeUserLogin, and checked ahead of the second factor so
       * that a blocked account neither spends a backup code nor has an
       * enrolment created for it.
       *
       * After the password, not before it: the reason for the refusal is only
       * told to somebody who has already proved they own the account.
       */
      if (alreadySavedUser.isBlocked) {
        recordFailedSignIn(SignInFailureReason.AccountBlocked);

        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ExceptionMessages.UserBlocked),
        );
      }

      /*
       * While the whole server requires single sign-on, only a master admin
       * signs in with a password (SsoRequiredSignIn) - at every stage, so a
       * second step started before it was turned on finishes nowhere either.
       * After the password, like the checks around it, so only the account's
       * holder is told why; ahead of the address check, so nobody is mailed a
       * verification link for a sign-in that cannot happen.
       */
      try {
        await SsoRequiredSignIn.assertNonSsoSignInAllowed(alreadySavedUser);
      } catch (err) {
        // The rule refused it - not a rule that could not be read.
        if (
          err instanceof BadDataException &&
          err.message === SSO_REQUIRED_SIGN_IN_MESSAGE
        ) {
          recordFailedSignIn(SignInFailureReason.SingleSignOnRequired);
        }

        throw err;
      }

      /*
       * Whether this sign-in asks for a second step, at every stage: the
       * account's own two-factor authentication is on, or the server
       * requires it of the master admin it is (#13125,
       * Utils/MasterAdminTwoFactorRequirement) - as a master admin's
       * Require Two Factor Auth does of one person, with the same challenge,
       * and the same setup at sign-in for an account with nothing set up.
       * The server's switch is read only for a master admin it would cover
       * whose own is off, and a read that fails throws: the sign-in is
       * refused, never taken as one that needs no second step.
       */
      const isSecondStepRequired: boolean =
        await MasterAdminTwoFactorRequirement.isRequiredOf(alreadySavedUser);

      /*
       * Whether this account may set up its first second step here, at
       * sign-in - an authenticator app or a security key (#9764): not while
       * single sign-on manages its person's sign-in (SsoManagedSignIn,
       * #9763). Every project they are in requires SSO and manages sign-in
       * with it, so a second step would be a local credential they set
       * none of: they sign in with SSO instead, as the message says. While
       * the whole server requires SSO no such sign-in gets this far
       * (above). A refusal is a failed sign-in, filed as SSO required; a
       * rule that cannot be read refuses as well, as it does everywhere,
       * and is not filed - nothing was decided about the account.
       */
      const assertMayEnrolASecondStep: () => Promise<void> =
        async (): Promise<void> => {
          try {
            await SsoManagedSignIn.assertMayChangeLocalSignInFor({
              userId: alreadySavedUser.id!,
              isMasterAdmin: alreadySavedUser.isMasterAdmin === true,
            });
          } catch (err) {
            if (
              err instanceof BadDataException &&
              err.message === SSO_MANAGED_SIGN_IN_MESSAGE
            ) {
              recordFailedSignIn(SignInFailureReason.SingleSignOnRequired);
            }

            throw err;
          }
        };

      /*
       * Why this account may not finish setting up its first second step
       * now, or null when it may: the two refusals every enrolment - an
       * authenticator app or a security key - makes before it looks at what
       * it was sent, and neither is bookkeeping:
       *
       *  - if the account is NOT required to use two factor auth, an
       *    enrolment would let anybody holding the password bolt a factor of
       *    their own choosing onto somebody else's account -- turning a
       *    stolen password into a lockout of the real owner. Enrolment is
       *    only ever the completion of a requirement the server itself
       *    imposed;
       *  - if the account ALREADY has a verified factor, the correct route
       *    is that factor's challenge. Allowing enrolment here would mean a
       *    password alone could add a second factor and then satisfy the
       *    challenge with it, stepping around the first.
       */
      const getEnrolmentRefusal: () => Promise<BadDataException | null> =
        async (): Promise<BadDataException | null> => {
          if (!isSecondStepRequired) {
            return new BadDataException(
              "Two factor authentication is not required for this account.",
            );
          }

          const existingFactors: {
            totpAuthList: Array<UserTotpAuth>;
            webAuthnList: Array<UserWebAuthn>;
          } = await fetchTotpAuthList(alreadySavedUser.id!);

          if (
            existingFactors.totpAuthList.length > 0 ||
            existingFactors.webAuthnList.length > 0
          ) {
            return new BadDataException(
              "Two factor authentication is already set up for this account.",
            );
          }

          return null;
        };

      /*
       * What every enrolment does once its second step is saved - an
       * authenticator app verified, or a security key registered - before
       * the sign-in finishes.
       */
      const finishSecondStepEnrolment: () => Promise<void> =
        async (): Promise<void> => {
          /*
           * Any half-finished authenticator app for this account is now dead
           * weight -- an abandoned scan from a previous attempt, or the QR
           * code /login drew for somebody who chose a security key instead,
           * still holding a secret nobody uses.
           *
           * Sweeping them matters because `getOrCreatePendingTotpEnrolment`
           * REUSES the first unverified row it finds. Leave one behind and the
           * next time this account is sent through enrolment -- after an admin
           * resets it, say -- it would be offered that stale secret rather than
           * a fresh one.
           */
          await UserTotpAuthService.deleteBy({
            query: {
              userId: alreadySavedUser.id!,
              isVerified: false,
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            props: {
              isRoot: true,
            },
          });

          /*
           * This is the single most important place in the product to mint
           * recovery codes, and the one where it was most obviously missing.
           *
           * An account arrives here in exactly two situations: an admin has
           * just mandated two factor auth on somebody who had none, or an
           * admin has just RESET two factor auth for somebody who was locked
           * out -- and `UserService.resetTwoFactorAuth` deletes the backup
           * codes along with the factors, by design. Both of those used to end
           * with the user signed in, a fresh authenticator app, and no
           * recovery route whatsoever: the same lockout, one device away, with
           * nothing learned. The user who had just been rescued was the user
           * most certain to need rescuing again. A security key, which can be
           * left in a taxi, needs them as much as an app does.
           *
           * The codes go out in the login response and the sign-in page shows
           * them before it redirects, which is what keeps the show-once
           * guarantee: nothing is written on a path that has no screen to
           * display it.
           *
           * Never fatal. The enrolment itself is complete and the password was
           * correct, so refusing the login over a failed mint would lock out
           * the user this whole feature exists to let in.
           */
          try {
            const mintedCodes: Array<string> | null =
              await UserTwoFactorBackupCodeService.generateForUserIfNone({
                userId: alreadySavedUser.id!,
              });

            enrolmentBackupCodes = mintedCodes || [];

            /*
             * A null return means the account ALREADY had codes, and the
             * sign-in page has to be told so.
             *
             * That account is rarer than it sounds but it is reachable: the
             * profile card deliberately lets a user generate codes before
             * turning two factor auth on, so somebody can be holding a printed
             * set and still have no verified factor when an admin mandates
             * one. Without this flag the page would fall through to its "you
             * have no backup codes" offer -- telling that user something false
             * and, if they took it up, replacing the very set they had
             * printed. Nothing else on this response can distinguish the two
             * cases: no codes are minted in either.
             */
            enrolmentAccountAlreadyHadCodes = mintedCodes === null;

            /*
             * Same out-of-band notice the profile routes send. Forced
             * enrolment is reached with a correct password and no session, so
             * a stolen password alone can put a second factor -- and its ten
             * recovery codes -- onto somebody else's mandated account. The
             * mail is how the real owner learns that happened.
             */
            if (mintedCodes && mintedCodes.length > 0) {
              TwoFactorBackupCodeNotification.notifyCodesCreated({
                userId: alreadySavedUser.id!,
                codeCount: mintedCodes.length,
                origin: RequestOriginUtil.fromRequest(req),
              });
            }
          } catch (backupCodeError) {
            logger.error(backupCodeError);
          }
        };

      /*
       * An unverified address gets no session, on any stage. This is the gate
       * a hosted signup is held at until its welcome link is followed, and
       * the way back for somebody who lost that email: signing in mails them a
       * fresh link.
       *
       * After the password, not before it. Ahead of the password this was a
       * button anyone who knew an address could press -- every press sent the
       * owner another email, and the reply told the presser the account
       * existed and had not been verified. Only the password holder learns
       * that now, and only their attempts send mail. Somebody who does not
       * have the password recovers through forgot-password instead, whose
       * reset link proves the mailbox and so verifies the address on the way.
       *
       * Not for a sign-in link, which proves the mailbox itself: it only ever
       * travelled inside an email to this address. Mailing it a verification
       * link would ask for a proof it has just been given, so the address is
       * verified when the link is spent instead (spendMagicLink).
       */
      if (!alreadySavedUser.isEmailVerified && !isMagicLinkSignIn) {
        recordFailedSignIn(SignInFailureReason.EmailNotVerified);

        /*
         * The link is the same "please verify" email a sign-up sends, so it
         * is counted with them, per caller and per address
         * (PublicMessageRateLimit): an address is sent so many of them in
         * an hour, from sign-ups and sign-ins together, however many
         * callers ask.
         */
        await PublicMessageRateLimit.assertMaySend({
          req: req,
          kind: PublicMessageKind.SignUpEmail,
          contacts: [PublicMessageRateLimit.forEmail(alreadySavedUser.email!)],
        });

        await AuthenticationEmail.sendVerificationEmail(alreadySavedUser);

        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "Email is not verified. We have sent you an email with the verification link. Please do not forget to check spam.",
          ),
        );
      }

      if (isSecondStepRequired && !isSecondStep) {
        // If two factor auth is required then we will send the user to the two factor auth page.

        const { totpAuthList, webAuthnList } = await fetchTotpAuthList(
          alreadySavedUser.id!,
        );

        if (
          (!totpAuthList || totpAuthList.length === 0) &&
          (!webAuthnList || webAuthnList.length === 0)
        ) {
          /*
           * The account is required to use two factor auth and has nothing set
           * up behind that requirement -- an admin turned it on for somebody
           * who has never enrolled, or reset a lost device. This used to be a
           * dead end ("please contact your server admin"), which made the
           * requirement unusable for exactly the people it was meant for: an
           * admin could only mandate two factor auth from users who had
           * already volunteered for it.
           *
           * Now it is an enrolment. The response carries the otpauth:// URL
           * the login page draws a QR code from, and the id of the pending
           * enrolment to quote back with the first working code.
           *
           * NOTHING IS AUTHORIZED HERE. No session is created, no cookie is
           * set, and no token is returned -- the only path to finalizeUserLogin
           * for such an account runs through /verify-totp-enrolment below,
           * which will not reach it without a code that verifies. Reaching
           * this branch already required the correct password and a verified
           * email, so the QR code is shown to somebody who could enrol anyway;
           * it is not a credential.
           *
           * Not while single sign-on manages the person's sign-in (#9763):
           * a second step is a local credential they set none of, so they
           * are told to sign in with SSO, before anything is created.
           */
          await assertMayEnrolASecondStep();

          const pendingEnrolment: UserTotpAuth =
            await getOrCreatePendingTotpEnrolment(alreadySavedUser.id!);

          // See the note on the successful-login response below.
          return Response.sendEntityResponse(
            req,
            res,
            UserResponse.toResponseUser(alreadySavedUser),
            User,
            {
              miscData: {
                twoFactorEnrolmentRequired: true,
                twoFactorAuthId: pendingEnrolment.id!.toString(),
                /*
                 * The URL, never `twoFactorSecret`. They encode the same bytes,
                 * but the URL is what a QR code has to contain, and selecting
                 * the raw column would put a bare secret in a page's network tab
                 * for no additional capability.
                 */
                twoFactorOtpUrl: pendingEnrolment.twoFactorOtpUrl!,
                /*
                 * Whether the mobile app may offer a passkey here (#9817,
                 * Types/Accounts/SecondStepEnrolment): only a server reached
                 * over HTTPS can run the phone's prompt. Left out otherwise,
                 * as an older server leaves it out, and the app offers the
                 * authenticator app alone. The web page ignores it.
                 */
                ...(MobilePasskeyEnrolmentService.isAvailable()
                  ? { [MOBILE_PASSKEY_ENROLMENT_FIELD]: true }
                  : {}),
              },
            },
          );
        }

        /*
         * How many single-use recovery codes are left, so the challenge screen
         * knows whether to offer "use a backup code" at all. Offering it to
         * somebody with none would send them to a route that can only refuse
         * them, at the moment they are already locked out and panicking.
         *
         * A COUNT, never the codes. The caller has proved a password and
         * nothing else at this point, so anything shipped here is shipped to
         * whoever is holding that password -- and the whole point of a backup
         * code is that holding the password is not enough. The number itself
         * tells an attacker only that a recovery route exists, which they can
         * infer from the button either way.
         */
        /*
         * A count that cannot be read must not take the sign-in down with it.
         * Unguarded, a failure on the backup code table -- one bad index, one
         * exhausted connection pool -- turned every two factor login on the
         * instance into a 500, because this await sits between the accepted
         * password and the response that lists the user's factors. The
         * recovery route is the LEAST important thing on that response;
         * degrading it to "no codes reported" costs a locked-out user one
         * sentence of guidance, and throwing costs every user the ability to
         * sign in at all.
         */
        let backupCodeCount: number | null = null;

        try {
          backupCodeCount =
            await UserTwoFactorBackupCodeService.countUnusedForUser({
              userId: alreadySavedUser.id!,
            });
        } catch (backupCodeCountError) {
          logger.error(backupCodeCountError);
        }

        // See the note on the successful-login response below.
        return Response.sendEntityResponse(
          req,
          res,
          UserResponse.toResponseUser(alreadySavedUser),
          User,
          {
            miscData: {
              totpAuthList: UserTotpAuth.toJSONArray(
                totpAuthList,
                UserTotpAuth,
              ),
              webAuthnList: UserWebAuthn.toJSONArray(
                webAuthnList,
                UserWebAuthn,
              ),

              /*
               * OMITTED, not zeroed, when the count could not be read. Zero is a
               * claim -- the sign-in page now says "you have no backup codes,
               * ask an administrator to reset two factor auth" on the strength
               * of it -- and that claim is false for a user who has ten codes in
               * their hand and is hitting a database that briefly cannot count
               * them. Sending nothing means "unknown", which the page renders as
               * the code form: a user with codes can still use them, and a user
               * without gets the same refusal they would have got anyway.
               */
              ...(backupCodeCount === null
                ? {}
                : { backupCodeCount: backupCodeCount }),
            },
          },
        );
      }

      if (isSecondStep) {
        if (verifyTotpAuth) {
          /*
           * Counted for the account before the code is looked at, wherever
           * the request came from (TwoFactorWrongCodes): after five wrong
           * codes in a row, each next code waits, and while it waits no code
           * is checked, right or wrong. The password or sign-in link has been
           * checked above, so only somebody who holds one moves this count.
           */
          const codeCheck: TwoFactorCodeCheck =
            await TwoFactorWrongCodes.startCheck({
              userId: alreadySavedUser.id!,
              kind: TwoFactorCodeKind.AuthenticatorCode,
            });

          if (codeCheck.outcome !== TwoFactorCodeCheckOutcome.Allowed) {
            return sendCodeNotChecked({
              req,
              res,
              kind: TwoFactorCodeKind.AuthenticatorCode,
              check: codeCheck,
              onWaiting: (): void => {
                recordFailedSignIn(SignInFailureReason.TooManyWrongCodes);
              },
            });
          }

          // code from req
          const code: string = data["code"] as string;
          const twoFactorAuthId: string = data["twoFactorAuthId"] as string;

          let totpAuth: UserTotpAuth | null = null;
          let isVerified: boolean = false;

          /*
           * Whatever ends this counted attempt short of the right code - an
           * app that is not the account's, a wrong code, or an id that is not
           * one, which the query refuses by throwing - tells the owner once
           * the waits have begun, as the count already holds it against them.
           */
          try {
            totpAuth = await UserTotpAuthService.findOneBy({
              query: {
                _id: twoFactorAuthId,
                userId: alreadySavedUser.id!,
                isVerified: true,
              },
              select: {
                _id: true,
                twoFactorSecret: true,
              },
              props: {
                isRoot: true,
              },
            });

            if (totpAuth) {
              isVerified = TotpAuth.verifyToken({
                token: code,
                secret: totpAuth.twoFactorSecret!,
                email: alreadySavedUser.email!,
              });
            }
          } finally {
            if (!isVerified) {
              // Counted as a wrong code, whichever way it went wrong.
              recordFailedSignIn(SignInFailureReason.WrongAuthenticatorCode);

              await tellOwnerAboutWrongCode({
                req,
                user: alreadySavedUser,
                check: codeCheck,
                isMagicLinkSignIn: isMagicLinkSignIn,
              });
            }
          }

          if (!totpAuth) {
            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException(TWO_FACTOR_MESSAGES.authenticatorGone),
            );
          }

          if (!isVerified) {
            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException(TWO_FACTOR_MESSAGES.wrongCode),
            );
          }
        } else if (securityKeySignInOptions) {
          /*
           * The options for the browser's prompt, for the account the
           * password (or the sign-in link) has just proved - its own keys,
           * under a challenge kept for it alone (#9822). Only its holder
           * reaches this, so only they are told the account has no key, or
           * no second step to answer. Nothing more happens here: no session,
           * no wrong code counted, and a sign-in link is not spent - the
           * key's answer, at /verify-webauthn-auth, finishes the sign-in.
           */
          if (!isSecondStepRequired) {
            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException(
                "Two factor authentication is not enabled for this account.",
              ),
            );
          }

          const authentication: { options: any; challenge: string } =
            await UserWebAuthnService.generateAuthenticationOptions({
              userId: alreadySavedUser.id!,
            });

          return Response.sendJsonObjectResponse(req, res, {
            options: authentication.options,
          });
        } else if (verifyWebAuthn) {
          const credential: any = data["credential"];

          try {
            await UserWebAuthnService.verifyAuthentication({
              userId: alreadySavedUser.id!.toString(),
              credential: credential,
            });
          } catch (err) {
            // The key's answer was refused - not a database that failed.
            if (err instanceof BadDataException) {
              recordFailedSignIn(SignInFailureReason.SecurityKeyNotAccepted);
            }

            throw err;
          }
        } else if (verifyBackupCode) {
          /*
           * A single-use recovery code, standing in for an authenticator the
           * user cannot reach. Getting here proves the password and the
           * verified email, exactly as the other second steps do.
           *
           * TWO REFUSALS SIT IN FRONT OF THE CODE CHECK, and neither is
           * bookkeeping:
           *
           *  - if the account is NOT required to use two factor auth, there is
           *    no second step to recover from. /login would already have signed
           *    this caller straight in, so accepting a code here would spend
           *    one of the user's ten recovery codes to buy them nothing --
           *    quietly eroding the reserve they were saving for the day they
           *    do need it;
           *  - if the account has NO verified factor, it is not at the
           *    challenge screen at all: /login sends it through enrolment,
           *    which needs only the password. Accepting a code here would be a
           *    second, weaker-looking door onto a state that already has an
           *    open one -- and would let a user burn a code per sign-in
           *    forever without ever being prompted to enrol a replacement.
           *
           * Neither refusal is what stops a stolen password: the codes
           * themselves are. Both exist so that a code is only ever spent when
           * spending it is the thing the user actually needs.
           */
          if (!isSecondStepRequired) {
            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException(
                "Two factor authentication is not enabled for this account.",
              ),
            );
          }

          const existingFactors: {
            totpAuthList: Array<UserTotpAuth>;
            webAuthnList: Array<UserWebAuthn>;
          } = await fetchTotpAuthList(alreadySavedUser.id!);

          if (
            existingFactors.totpAuthList.length === 0 &&
            existingFactors.webAuthnList.length === 0
          ) {
            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException(
                "Two factor authentication is not set up for this account.",
              ),
            );
          }

          const backupCode: string = data["backupCode"] as string;

          /*
           * Proven present BEFORE it is used. An absent code would normalize
           * to the empty string, and while `consumeCode` refuses that on its
           * own, saying "Backup code is required" is the difference between a
           * user fixing a typo and a user concluding their printed codes have
           * stopped working.
           */
          CredentialGuard.assertPresent(backupCode, "Backup code");

          /*
           * Counted for the account like an authenticator code, on a count of
           * its own: somebody whose authenticator codes have stopped working
           * comes here next, and must not find this way back in waiting
           * because of them.
           */
          const backupCodeCheck: TwoFactorCodeCheck =
            await TwoFactorWrongCodes.startCheck({
              userId: alreadySavedUser.id!,
              kind: TwoFactorCodeKind.BackupCode,
            });

          if (backupCodeCheck.outcome !== TwoFactorCodeCheckOutcome.Allowed) {
            return sendCodeNotChecked({
              req,
              res,
              kind: TwoFactorCodeKind.BackupCode,
              check: backupCodeCheck,
              onWaiting: (): void => {
                recordFailedSignIn(SignInFailureReason.TooManyWrongCodes);
              },
            });
          }

          /*
           * A sign-in begun with a link spends the link before the code, not
           * after: a backup code is gone for good the moment it is spent (see
           * below), and losing a race for the link after spending one would
           * have it buy no session. A wrong code costs the link instead, which
           * a fresh email replaces.
           */
          if (isMagicLinkSignIn && !(await spendMagicLink(alreadySavedUser))) {
            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException(MAGIC_LINK_INVALID_MESSAGE),
            );
          }

          let isBackupCodeConsumed: boolean = false;

          /*
           * A counted attempt that spends no code - a wrong one, or a look-up
           * that failed - tells the owner once the waits have begun, as a
           * wrong authenticator code does.
           */
          try {
            isBackupCodeConsumed =
              await UserTwoFactorBackupCodeService.consumeCode({
                userId: alreadySavedUser.id!,
                code: backupCode,
              });
          } finally {
            if (!isBackupCodeConsumed) {
              recordFailedSignIn(SignInFailureReason.WrongBackupCode);

              await tellOwnerAboutWrongCode({
                req,
                user: alreadySavedUser,
                check: backupCodeCheck,
                isMagicLinkSignIn: isMagicLinkSignIn,
              });
            }
          }

          if (!isBackupCodeConsumed) {
            /*
             * One message for "no such code", "already used" and "belongs to
             * somebody else". Telling the caller which would turn this route
             * into an oracle for enumerating which codes off a photographed
             * list are still live.
             */
            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException(TWO_FACTOR_MESSAGES.wrongBackupCode),
            );
          }

          /*
           * THE CODE IS NOW SPENT. Everything below this line is notification
           * and bookkeeping, and NOTHING below this line may fail the login.
           *
           * That is not tidiness, it is the difference between an inconvenience
           * and a lockout. A backup code is single use and gone the instant the
           * UPDATE above commits, so an exception raised after it -- a database
           * hiccup on the count, an unreachable mail server -- would answer a
           * successful authentication with a 500 while the credential that
           * bought it no longer exists. The user's only recourse would be to
           * try again with the next code off the list, and burn that one the
           * same way, all the way down to none.
           *
           * So the whole tail runs detached: the count, the mail and the log
           * line are one promise chain that is never awaited and whose failure
           * is logged rather than thrown. The session is issued below either
           * way.
           *
           * The mail matters even though the user is about to see the count on
           * their own profile page, because the point is the sign-in that was
           * NOT theirs: it goes to the address on the account rather than to
           * the browser holding the code, so a stolen list produces an email
           * the real owner receives.
           *
           * Where the code was spent from is read now, while the request is
           * still open: the chain below may run after its connection closes.
           */
          const backupCodeRequestOrigin: RequestOrigin =
            RequestOriginUtil.fromRequest(req);

          UserTwoFactorBackupCodeService.countUnusedForUser({
            userId: alreadySavedUser.id!,
          })
            .then(async (remainingBackupCodeCount: number): Promise<void> => {
              logger.info(
                "Two factor backup code used to sign in: " +
                  alreadySavedUser.id!.toString() +
                  ", remaining: " +
                  remainingBackupCodeCount.toString(),
                getLogAttributesFromRequest(req as RequestLike),
              );

              await AuthenticationEmail.sendTwoFactorBackupCodeUsedEmail({
                user: alreadySavedUser,
                remainingCodeCount: remainingBackupCodeCount,
                origin: backupCodeRequestOrigin,
              });
            })
            .catch((err: Error) => {
              logger.error(
                err,
                getLogAttributesFromRequest(req as RequestLike),
              );
            });
        } else if (verifyTotpEnrolment) {
          /*
           * The second half of the enrolment branch above: the user has
           * scanned the QR code and is quoting back the first code their
           * authenticator produced. Getting here proves the password and the
           * verified email, exactly as the other two second steps do.
           *
           * The two refusals every enrolment makes sit in front of the code
           * check (getEnrolmentRefusal: two factor auth is required, and
           * nothing is set up yet), and so does single sign-on: an
           * enrolment begun before SSO came to manage the person's sign-in
           * finishes nowhere (assertMayEnrolASecondStep, #9763).
           */
          const enrolmentRefusal: BadDataException | null =
            await getEnrolmentRefusal();

          if (enrolmentRefusal) {
            return Response.sendErrorResponse(req, res, enrolmentRefusal);
          }

          await assertMayEnrolASecondStep();

          const code: string = data["code"] as string;
          const twoFactorAuthId: string = data["twoFactorAuthId"] as string;

          /*
           * Both are proven present BEFORE they are used as query predicates.
           * TypeORM drops an `undefined` predicate rather than matching
           * nothing, and `_findBy` falls back to "newest row first", so an
           * omitted id would stop meaning "this enrolment" and start meaning
           * "whichever pending enrolment this account happens to have" -- see
           * Identity/Utils/CredentialGuard.ts.
           */
          CredentialGuard.assertAllPresent([
            { value: twoFactorAuthId, label: "Two factor auth id" },
            { value: code, label: "Code" },
          ]);

          const pendingTotpAuth: UserTotpAuth | null =
            await UserTotpAuthService.findOneBy({
              query: {
                _id: twoFactorAuthId,
                userId: alreadySavedUser.id!,
                isVerified: false,
              },
              select: {
                _id: true,
                twoFactorSecret: true,
              },
              props: {
                isRoot: true,
              },
            });

          if (!pendingTotpAuth) {
            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException(TWO_FACTOR_MESSAGES.authenticatorGone),
            );
          }

          const isEnrolmentCodeVerified: boolean = TotpAuth.verifyToken({
            token: code,
            secret: pendingTotpAuth.twoFactorSecret!,
            email: alreadySavedUser.email!,
          });

          if (!isEnrolmentCodeVerified) {
            recordFailedSignIn(SignInFailureReason.WrongAuthenticatorCode);

            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException(TWO_FACTOR_MESSAGES.wrongCode),
            );
          }

          /*
           * A sign-in begun with a link spends it now, once the code is right
           * and before anything is saved: the recovery codes minted below are
           * shown once, in this response, and a sign-in that lost a race for
           * its link afterwards would have no response to show them in.
           */
          if (isMagicLinkSignIn && !(await spendMagicLink(alreadySavedUser))) {
            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException(MAGIC_LINK_INVALID_MESSAGE),
            );
          }

          await UserTotpAuthService.updateOneById({
            id: pendingTotpAuth.id!,
            data: {
              isVerified: true,
            },
            props: {
              isRoot: true,
            },
          });

          await finishSecondStepEnrolment();
        } else if (securityKeyEnrolment) {
          /*
           * A security key in place of an authenticator app, to finish the
           * setup the account is required to make (#9764). Held to the
           * same refusals as the app, in the same order, at both of its
           * steps: the options are as much a part of an enrolment as the
           * answer to them.
           */
          const enrolmentRefusal: BadDataException | null =
            await getEnrolmentRefusal();

          if (enrolmentRefusal) {
            return Response.sendErrorResponse(req, res, enrolmentRefusal);
          }

          await assertMayEnrolASecondStep();

          if (securityKeyEnrolment === SecurityKeyEnrolmentStage.Options) {
            /*
             * The options for the browser's prompt, for the account the
             * password proved. Its challenge is kept on the server for that
             * account (UserWebAuthnService), so only a registration for it
             * can answer them. A security key rather than a passkey: a
             * second step after the password, which a USB or NFC key with
             * no PIN can be - as the profile's Add Security Key registers
             * one - and which a phone's or a computer's own fingerprint,
             * face or screen lock answers just as well. Nothing more
             * happens here: no session, and nothing saved but the
             * challenge.
             *
             * The mobile app asks for a passkey, to run in the phone's own
             * browser (#9817, Server/Services/
             * MobilePasskeyEnrolmentService): discoverable and checked for
             * who holds it, so the app's Sign in with a passkey can use it
             * afterwards. Its options are kept for that browser's page,
             * under an id that is all the app is answered; the key's
             * answer still comes back here, with the password, to the
             * request below. Refused where no browser could run it.
             */
            const isMobileHandOff: boolean =
              req.body?.[MOBILE_HAND_OFF_FIELD] === true;

            if (
              isMobileHandOff &&
              !MobilePasskeyEnrolmentService.isAvailable()
            ) {
              return Response.sendErrorResponse(
                req,
                res,
                new BadDataException(
                  "This server is not reached over HTTPS, so a passkey cannot be set up for it. Set up an authenticator app instead.",
                ),
              );
            }

            const registration: { options: any; challenge: string } =
              await UserWebAuthnService.generateRegistrationOptions({
                userId: alreadySavedUser.id!,
                isPasskey: isMobileHandOff,
              });

            if (isMobileHandOff) {
              Response.setNoCacheHeaders(res);

              return Response.sendJsonObjectResponse(req, res, {
                handOffId: await MobilePasskeyEnrolmentService.storeOptions(
                  registration.options as JSONObject,
                ),
              });
            }

            return Response.sendJsonObjectResponse(req, res, {
              options: registration.options,
            });
          }

          const credential: unknown = data["credential"];

          // Proven present before anything is spent for it.
          CredentialGuard.assertPresent(credential, "Security key");

          /*
           * A sign-in begun with a link spends the link before the key is
           * saved, as a backup code is spent: the recovery codes minted
           * below are shown once, in this response, and a sign-in that
           * lost a race for its link afterwards would have no response to
           * show them in. A key whose answer is refused costs the link,
           * which a fresh email replaces.
           */
          if (isMagicLinkSignIn && !(await spendMagicLink(alreadySavedUser))) {
            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException(MAGIC_LINK_INVALID_MESSAGE),
            );
          }

          /*
           * The key's answer, checked against the challenge made for this
           * account above - spent whether it verifies or not - and saved
           * as this account's key, under the name the profile then lists
           * it by. A refused answer is a failed sign-in, as a refused key
           * at the challenge is.
           */
          try {
            await UserWebAuthnService.verifyRegistration({
              credential: credential,
              name: SIGN_IN_SECURITY_KEY_NAME,
              // A passkey from the mobile app is filed as one (#9817).
              passkeyName: SIGN_IN_PASSKEY_NAME,
              props: {
                userId: alreadySavedUser.id!,
                isRoot: true,
              },
            });
          } catch (err) {
            if (err instanceof BadDataException) {
              recordFailedSignIn(SignInFailureReason.SecurityKeyNotAccepted);
            }

            throw err;
          }

          await finishSecondStepEnrolment();
        }

        /*
         * The second step passed - a code, a backup code, a security key or
         * a first enrolment - so the account's wrong codes are forgotten,
         * the one counted with this request included. Never fails the
         * sign-in (TwoFactorWrongCodes.forget does not throw).
         */
        await TwoFactorWrongCodes.forget(alreadySavedUser.id!);
      }

      /*
       * The sign-in is decided - the second factor passed, or the account has
       * none - so a sign-in begun with a link spends it here, if a step above
       * has not already. Of two requests carrying one link only one spends
       * it, and only that one is signed in: the other is answered as a link
       * that has been used.
       */
      if (isMagicLinkSignIn && !(await spendMagicLink(alreadySavedUser))) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(MAGIC_LINK_INVALID_MESSAGE),
        );
      }

      /*
       * A second step the server alone required of this master admin
       * (#13125) has signed them in: their own two-factor authentication is
       * on from now on, as if they had turned it on themselves. Once the
       * sign-in is decided, so a link another request spent turns nothing
       * on. Never fails the sign-in.
       */
      if (
        isSecondStep &&
        isSecondStepRequired &&
        !alreadySavedUser.enableTwoFactorAuth
      ) {
        await MasterAdminTwoFactorRequirement.turnOnForAccountSignedInWithIt(
          alreadySavedUser.id!,
        );
      }

      // Refresh Permissions for this user here.
      await AccessTokenService.refreshUserAllPermissions(alreadySavedUser.id!);

      if (isPasswordValid) {
        logger.info(
          (isMagicLinkSignIn
            ? "User logged in with a sign-in link: "
            : "User logged in: ") + alreadySavedUser.email?.toString(),
          getLogAttributesFromRequest(req as RequestLike),
        );

        const loginResult: FinalizeUserLoginResult = await finalizeUserLogin({
          req,
          res,
          user: alreadySavedUser,
          isGlobalLogin: true,
          signIn: {
            method: isMagicLinkSignIn
              ? SignInMethod.SignInLink
              : SignInMethod.Password,
            secondFactor: getSecondFactorOfLogin({
              verifyTotpAuth,
              verifyWebAuthn,
              verifyTotpEnrolment,
              verifyBackupCode,
              securityKeyEnrolment,
            }),
          },
        });

        /*
         * sendEntityResponse serializes whatever is set on the model, with no
         * regard for read permissions, so the credential columns selected for
         * verification would otherwise be echoed back in the login response.
         * UserResponse copies out only the columns the sign-in pages read.
         */
        return Response.sendEntityResponse(
          req,
          res,
          UserResponse.toResponseUser(alreadySavedUser),
          User,
          {
            miscData: {
              accessToken: loginResult.accessToken,
              refreshToken: loginResult.sessionMetadata.refreshToken,
              refreshTokenExpiresAt:
                loginResult.sessionMetadata.refreshTokenExpiresAt.toISOString(),

              /*
               * Present only on a login that just enrolled a first factor and
               * minted a set behind it. Hyphenated for the page to render as-is,
               * exactly as the regenerate route does; the verify route
               * normalizes whatever the user types back.
               */
              ...(enrolmentBackupCodes.length > 0
                ? {
                    backupCodes: enrolmentBackupCodes.map((code: string) => {
                      return TwoFactorBackupCode.formatForDisplay(code);
                    }),
                  }
                : {}),

              /*
               * Sent only when it is true, and only by the enrolment path, so
               * that the sign-in page does not offer to generate a set for
               * somebody who is already holding one. See the note at the mint.
               */
              ...(enrolmentAccountAlreadyHadCodes
                ? { hasBackupCodes: true }
                : {}),
            },
          },
        );
      }
    }

    /*
     * No account has this address. Answered as a wrong password is, and
     * after as long as checking one takes: answered at once, it told anyone
     * timing the answer which addresses have accounts (#9745).
     */
    if (!alreadySavedUser) {
      await PasswordHash.spendVerificationTime(submittedPassword);
    }

    return Response.sendErrorResponse(
      req,
      res,
      new BadDataException("Email or password does not match."),
    );
  } catch (err) {
    // A verification link refused for its rate limits says when to come back.
    PublicMessageRateLimit.setRetryAfterFor(res, err);
    return next(err);
  }
};

export default router;
