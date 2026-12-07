import Redis, { ClientType } from "../Infrastructure/Redis";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../Utils/Express";
import logger from "../Utils/Logger";
import { parseIntEnvVar } from "../EnvironmentConfig";
import resolveTrustedClientIp, { ClientIpRequestLike } from "../Utils/ClientIp";
import ClientRateLimitCounter, {
  ClientRateLimitRefusal,
} from "../Utils/RateLimit/ClientRateLimitCounter";
import Response from "../Utils/Response";
import ServiceUnavailableException from "../../Types/Exception/ServiceUnavailableException";
import TooManyRequestsException from "../../Types/Exception/TooManyRequestsException";
import { REAUTHENTICATION_MESSAGES } from "../../Types/Accounts/Reauthentication";

/*
 * Attempt limiting for the anonymous identity routes that accept a
 * credential: POST /login, POST /verify-totp-auth, POST /verify-webauthn-auth
 * and POST /verify-totp-enrolment
 * (App/FeatureSet/Identity/API/Authentication.ts), and the status page
 * private user POST /login
 * (App/FeatureSet/Identity/API/StatusPageAuthentication.ts). And POST
 * /login-with-magic-link, whose credential is a sign-in link's token: not
 * guessable, but bounded all the same (MAGIC_LINK_BUCKET). And POST
 * /sign-up-invitation, whose credential is an invited address's registration
 * token, bounded the same way (SIGN_UP_INVITATION_BUCKET). And POST /signup,
 * which takes an address and a new password: on a server that cannot email
 * the address, a taken one is still refused as taken (SIGN_UP_BUCKET).
 *
 * WHY THESE ROUTES NEED IT
 *
 * All three are unauthenticated by definition -- they are how a session is
 * obtained -- so nothing upstream of them counts anything. Until this
 * middleware existed a caller could submit credentials to them as fast as the
 * process would answer.
 *
 * /verify-totp-auth is the sharpest case. It is reached with a valid password
 * already in hand, and the only thing left to produce is a six digit code, so
 * unthrottled it is an online guessing oracle against a 10^6 space. The space
 * is not even 10^6 wide at any given instant: Common/Server/Utils/TotpAuth.ts
 * accepts TotpValidationWindow = 3 steps either side of now (seven 30 second
 * steps, +/- 90 seconds) across both entries in SupportedTotpAlgorithms, so
 * fourteen distinct six digit strings are live at once and a single guess
 * lands with probability ~1.4e-5. At a few thousand requests a second that is
 * a bypassed second factor in minutes. The budgets below bound each client;
 * the account itself is held by its own count of wrong codes, kept by the
 * handler once the password is right (Utils/TwoFactorWrongCodes): after five
 * wrong codes in a row each next code waits, wherever it comes from, and the
 * account's owner is emailed.
 *
 * /login is the same shape one step earlier, against a password rather than a
 * code.
 *
 * /verify-webauthn-auth and /verify-totp-enrolment are covered for a reason
 * that holds whatever their own factor is worth. All four routes share one
 * `login()` function and all of them run the same `verifyHashedColumnValue`
 * before they reach their factor, so each is a password oracle in its own
 * right. Leaving any one of them unlimited would not be an unguarded route so
 * much as a hole in the fence: an attacker refused at /login points the same
 * guesses at whichever sibling still answers. The enrolment route makes that
 * concrete -- guessing its CODE is pointless, because /login hands the user
 * the secret it is derived from, but guessing the PASSWORD it demands first is
 * exactly as useful there as anywhere else.
 *
 * CAPTCHA IS NOT THIS
 *
 * /login already calls CaptchaUtil.verifyCaptcha, but that is not a
 * substitute on either axis. CAPTCHA_ENABLED is off by default, so a
 * self-hosted instance has nothing there at all; and an hCaptcha token is
 * single use, which is exactly why the second step of a login cannot demand
 * one -- /verify-totp-auth deliberately does not, and could not.
 *
 * THIS FAILS CLOSED
 *
 * With Redis unreachable these routes answer 503 rather than running
 * unthrottled. That is the choice PublicDashboardRateLimit makes for
 * /master-password and the opposite of the one VerificationCodeRateLimit
 * makes, and the deciding question is the same in all three: is there another
 * control still standing? Here there is not. Nothing in Postgres counts login
 * attempts, so serving the route without the counter means serving the
 * unlimited guessing oracle this middleware exists to close.
 *
 * It also costs nothing in availability that was not already lost. A
 * successful login goes through AccessTokenService.refreshUserAllPermissions,
 * which writes the user's permissions to GlobalCache, which throws
 * DatabaseNotConnectedException when Redis is down. Logging in is already
 * impossible in that state; the difference this makes is a 503 that says to
 * come back shortly instead of a 500.
 *
 * ONE ROUTE HERE SENDS MAIL RATHER THAN CHECKING A CREDENTIAL
 *
 * POST /resend-verification-email (Authentication.ts) is limited by this
 * middleware too, on a bucket of its own. It is not a guessing oracle against
 * a stored credential -- the credential it takes is server-minted and signed,
 * or a random UUID from an emailed link -- but every request that gets past its
 * checks makes the server send an email, and an anonymous route that sends
 * mail needs a ceiling in front of its database reads and its caps. It shares
 * the fail-closed choice for the same reason: its own cooldown fence lives in
 * Redis, so with Redis down it could not bound anything either.
 */

/*
 * Every request consumes TWO counters, and either one can reject it:
 *
 *  - the account counter, keyed on the submitted email address AND the client
 *    address. This is the budget one person gets for one account.
 *
 *  - the address counter, keyed on the client address alone. Without it the
 *    account counter is trivially bypassed: the email address is a field in
 *    the request body, so a caller who changes it on every request lands in a
 *    fresh bucket every time. Against /verify-totp-auth that matters
 *    enormously -- a code guessed against ANY account is a bypassed second
 *    factor, the attacker does not care whose. The address counter is the
 *    ceiling that survives email rotation.
 *
 * Deliberately NOT keyed on the email address alone. A bare per-account
 * counter is a lockout weapon: anyone who knows a victim's email address
 * could burn that account's whole budget from anywhere and keep the real
 * owner out for as long as they cared to keep sending. Pairing the address
 * in means an attacker can only spend their own bucket.
 *
 * The cost of that pairing, stated plainly: an attacker with many source
 * addresses gets a fresh per-account budget from each one, so a distributed
 * attack on a single account is bounded only by how many addresses they have.
 * That is the standard trade and it is the right way round -- the alternative
 * hands every user a remote lockout button, and the distributed case is what
 * the account owner's own failed-login visibility and the network layer are
 * for.
 *
 * The second step is the exception, because there the trade comes out the
 * other way: its attempts are made with the password already accepted, so a
 * count on the account alone can be moved only by somebody who holds that
 * password. The handler keeps one (Utils/TwoFactorWrongCodes), on top of the
 * counters here.
 *
 * AN IPV6 /64 IS COUNTED TOO. One IPv6 host is commonly given a whole /64 and
 * can send every attempt from another address of it, so for an IPv6 client
 * both counters are kept twice (ClientRateLimitCounter): per address, at the
 * limits below, and per /64, with room for ten addresses -- a /64 is as often
 * an office's network, where many people sign in, as one host's. The
 * per-account /64 counter is still keyed on the /64 and the account
 * together, never on the account alone, so attempts from one /64 never lock
 * the account's owner out from anywhere else; and an address over its own
 * limit is not counted against its /64, so one noisy neighbour cannot spend
 * the allowance of everybody else in it.
 *
 * Both counters are incremented on every request including a rejected one.
 * That is standard fixed-window behaviour and it is deliberate: a caller who
 * keeps hammering keeps their window pinned rather than being handed a fresh
 * allowance for free. (The /64 counters are the exception described above:
 * they count the requests the address counters let through, and a /64
 * already over its limit is refused before anything is counted.)
 */
export enum IdentityRateLimitBucket {
  /* POST /login. Password guessing. */
  Login = "login",

  /*
   * POST /status-page/login -- a status page private user's password. The
   * same guessing as /login against a different set of accounts, so its own
   * counter: attempts against a status page login must not refuse dashboard
   * sign-ins from the same address, or the other way round.
   */
  StatusPageLogin = "status-page-login",

  /*
   * POST /public-dashboard-api/private-user/login/:dashboardId -- a
   * dashboard private user's password (#10250). The same guessing again,
   * against yet another set of accounts, so a counter of its own: attempts
   * on a dashboard's link must not refuse sign-ins to OneUptime or to a
   * status page from the same address, or the other way round.
   */
  DashboardPrivateUserLogin = "dashboard-private-user-login",

  /*
   * POST /api/form/private-user/login/:formId -- a
   * form private user's password (#10249). The same guessing again,
   * against yet another set of accounts, so a counter of its own: attempts
   * on a form's link must not refuse sign-ins to OneUptime or to a
   * status page from the same address, or the other way round.
   */
  FormPrivateUserLogin = "form-private-user-login",

  /*
   * POST /verify-totp-auth, POST /verify-webauthn-auth,
   * POST /verify-totp-enrolment, the security key's sign-in options
   * (POST /security-key-sign-in-options, #9822) and its enrolment -- the
   * second step, each re-proving the password before anything else.
   */
  TwoFactor = "two-factor",

  /*
   * POST /verify-backup-code -- the recovery step. Its own counter, because
   * every caller of it has just failed at the factor above and must not find
   * the recovery route already spent. See BACKUP_CODE_BUCKET.
   */
  BackupCode = "backup-code",

  // Discoverable passkey requests have no account identifier until verified.
  Passkey = "passkey",

  /*
   * POST /resend-verification-email -- an unverified account asking for its
   * verification link again. Mail, not guessing: see
   * VERIFICATION_EMAIL_RESEND_BUCKET. Its own counter so that a user mashing
   * "resend" cannot spend the sign-in attempts they are about to need, and so
   * that sign-in noise cannot refuse the resend.
   */
  VerificationEmailResend = "verification-email-resend",

  /*
   * POST /login-with-magic-link -- the first step of a sign-in begun with a
   * link emailed to the account (Types/Accounts/MagicLink). Not a guessing
   * oracle -- its credential is a server-minted random token -- but
   * anonymous, and every request looks its token up. See MAGIC_LINK_BUCKET.
   */
  MagicLink = "magic-link",

  /*
   * POST /sign-up-invitation -- the sign-up page an invitation opens, asking
   * what the invitation knows with the invited address and its registration
   * token (Types/Accounts/SignUpInvitation). Not a guessing oracle either --
   * the token is a server-minted random UUID -- but anonymous, and every
   * request looks its token up. See SIGN_UP_INVITATION_BUCKET.
   */
  SignUpInvitation = "sign-up-invitation",

  /*
   * POST /signup -- a sign-up with an email address and a password. Not a
   * guessing oracle any more where the server can email the address: every
   * address gets the same answer (#9816). But where it cannot - a
   * self-hosted server with no email set up signs a new account in at once -
   * a taken address is still refused, and this is what bounds asking. See
   * SIGN_UP_BUCKET.
   */
  SignUp = "sign-up",

  /*
   * POST /identity/mobile-sso-exchange -- the mobile app redeeming the
   * one-time code an SSO sign-in handed back to it with its PKCE verifier
   * (#9989, Services/MobileSsoHandOffService). Not a guessing oracle -- the
   * code is a server-minted random value and works once -- but anonymous.
   * See MOBILE_SSO_EXCHANGE_BUCKET.
   */
  MobileSsoExchange = "mobile-sso-exchange",

  /*
   * POST /api/user/reauthentication and its WebAuthn options - a signed-in
   * person confirming it's them before a change to how they sign in
   * (#10155, Utils/Reauthentication). A password oracle like /login's, for
   * whoever holds the session, so bounded the same way. See
   * REAUTHENTICATION_BUCKET.
   */
  Reauthentication = "reauthentication",

  /*
   * POST /identity/refresh-token -- exchanging a refresh token for a new
   * access token and rotated refresh token. The request carries no email
   * address, so both counters use the per-IP budget (300 per 15 minutes,
   * matching Passkey and MobileSsoExchange). Bounds flood work against
   * UserSession lookups in Postgres without impeding shared corporate NATs.
   */
  RefreshToken = "refresh-token",
}

export enum IdentityRateLimitScope {
  /* One email address, from one client address. */
  Account = "account",

  /* One client address, across every account. Survives email rotation. */
  Ip = "ip",
}

export enum IdentityRateLimitOutcome {
  Allowed = "allowed",
  RateLimited = "rate-limited",

  /* Redis is unreachable, so no limit can be honoured either way. */
  CounterUnavailable = "counter-unavailable",
}

export interface IdentityRateLimitDecision {
  outcome: IdentityRateLimitOutcome;
  retryAfterSeconds?: number | undefined;

  /* Which counter rejected, for logs. Unset unless rejected. */
  scope?: IdentityRateLimitScope | undefined;

  /*
   * The client's IPv6 /64 when the addresses of that /64 together went over
   * the counter's limit, rather than the client's own address. For logs.
   */
  ipv6Network64?: string | undefined;

  /*
   * True only on the request that first crossed the line in this window.
   *
   * The point of a limiter is that the caller keeps knocking, so logging
   * every refusal turns a flood into a second flood in the log pipeline --
   * the tool an operator needs to see the first one. Logging only the
   * crossing gives exactly one line per key per window.
   */
  isFirstRejectionInWindow?: boolean | undefined;
}

/*
 * A whole number of at least 1, or the default: said in the log and on the
 * Health page when it is not one, rather than read as parseInt reads 15m,
 * as 15 (#12876).
 */
const parsePositiveIntFromEnv: (envKey: string, fallback: number) => number = (
  envKey: string,
  fallback: number,
): number => {
  return parseIntEnvVar(envKey, fallback);
};

interface BucketConfig {
  windowSeconds: number;
  perAccountLimit: number;
  perIpLimit: number;
}

/*
 * Password budget.
 *
 * Ten attempts per quarter hour for one account from one address. A person
 * who has forgotten which of their passwords this is tries three or four and
 * then uses the reset link; ten is comfortably past that and still turns
 * "as fast as the process answers" into forty an hour.
 *
 * The per-address ceiling is set for the honest worst case rather than the
 * typical one, because a corporate NAT puts a whole office behind a single
 * address and a morning sign-in surge must not be refused. 150 a quarter hour
 * covers that while still bounding a caller who rotates email addresses to
 * fifteen accounts' worth of attempts -- and it is the number an operator
 * most likely wants to lower, which is what the environment variable is for.
 * A limiter that fires on real users gets switched off, and a switched-off
 * limiter bounds nothing.
 */
const LOGIN_BUCKET: BucketConfig = {
  windowSeconds: parsePositiveIntFromEnv(
    "IDENTITY_LOGIN_RATE_LIMIT_WINDOW_SECONDS",
    15 * 60,
  ),
  perAccountLimit: parsePositiveIntFromEnv(
    "IDENTITY_LOGIN_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW",
    10,
  ),
  perIpLimit: parsePositiveIntFromEnv(
    "IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW",
    150,
  ),
};

/*
 * Status page private user password budget. The same numbers as the dashboard
 * login for the same reasons, with its own settings.
 */
const STATUS_PAGE_LOGIN_BUCKET: BucketConfig = {
  windowSeconds: parsePositiveIntFromEnv(
    "IDENTITY_STATUS_PAGE_LOGIN_RATE_LIMIT_WINDOW_SECONDS",
    15 * 60,
  ),
  perAccountLimit: parsePositiveIntFromEnv(
    "IDENTITY_STATUS_PAGE_LOGIN_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW",
    10,
  ),
  perIpLimit: parsePositiveIntFromEnv(
    "IDENTITY_STATUS_PAGE_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW",
    150,
  ),
};

/*
 * Dashboard private user password budget (#10250). The same numbers as the
 * status page's for the same reasons, with its own settings.
 */
const DASHBOARD_PRIVATE_USER_LOGIN_BUCKET: BucketConfig = {
  windowSeconds: parsePositiveIntFromEnv(
    "IDENTITY_DASHBOARD_PRIVATE_USER_LOGIN_RATE_LIMIT_WINDOW_SECONDS",
    15 * 60,
  ),
  perAccountLimit: parsePositiveIntFromEnv(
    "IDENTITY_DASHBOARD_PRIVATE_USER_LOGIN_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW",
    10,
  ),
  perIpLimit: parsePositiveIntFromEnv(
    "IDENTITY_DASHBOARD_PRIVATE_USER_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW",
    150,
  ),
};

/*
 * Form private user password budget (#10249). The same numbers as the
 * status page's for the same reasons, with its own settings.
 */
const FORM_PRIVATE_USER_LOGIN_BUCKET: BucketConfig = {
  windowSeconds: parsePositiveIntFromEnv(
    "IDENTITY_FORM_PRIVATE_USER_LOGIN_RATE_LIMIT_WINDOW_SECONDS",
    15 * 60,
  ),
  perAccountLimit: parsePositiveIntFromEnv(
    "IDENTITY_FORM_PRIVATE_USER_LOGIN_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW",
    10,
  ),
  perIpLimit: parsePositiveIntFromEnv(
    "IDENTITY_FORM_PRIVATE_USER_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW",
    150,
  ),
};

/*
 * Second step budget.
 *
 * Same shape as the password bucket, and the same numbers, for a different
 * reason: the code is read off a screen rather than recalled, so ten wrong
 * ones in a quarter hour is already well past anything a real user does --
 * a phone whose clock has drifted past the +/- 90 second window fails every
 * time, and no number of retries fixes that.
 *
 * Kept as a SEPARATE bucket from the password one rather than a shared pool,
 * which does mean a caller gets both budgets in a window. That is the price of
 * the property that matters more: a burst of /login noise must not be able to
 * refuse a user who is midway through finishing a two factor login, and a user
 * being marched through a mandated enrolment must not be locked out of it by
 * the /login attempt that sent them there.
 *
 * What ten buys against guessing: fourteen of the 10^6 codes are live at any
 * instant, so forty guesses an hour is a ~0.06% chance of landing one in a
 * day and about a year to reach even odds -- against an attacker who holds
 * the account's password for that entire year and generates a visible failed
 * attempt every ninety seconds throughout.
 */
const TWO_FACTOR_BUCKET: BucketConfig = {
  windowSeconds: parsePositiveIntFromEnv(
    "IDENTITY_TWO_FACTOR_RATE_LIMIT_WINDOW_SECONDS",
    15 * 60,
  ),
  perAccountLimit: parsePositiveIntFromEnv(
    "IDENTITY_TWO_FACTOR_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW",
    10,
  ),
  perIpLimit: parsePositiveIntFromEnv(
    "IDENTITY_TWO_FACTOR_RATE_LIMIT_PER_IP_PER_WINDOW",
    150,
  ),
};

/*
 * Recovery budget.
 *
 * The same numbers again, and a SEPARATE counter again -- and this one is the
 * separation that matters most, because of who is standing in front of it.
 *
 * Everybody who reaches /verify-backup-code has already failed at the factor
 * they normally use. That is the entire premise of the route. Sharing the
 * second-step counter therefore inverted its purpose exactly: a user whose
 * authenticator app was showing codes from a drifted clock would burn all ten
 * attempts on it, and the recovery route -- the one thing that could still let
 * them in -- would answer "too many attempts" before it ever looked at the
 * code they were holding. The recovery path cannot be spent by failures on the
 * path it exists to recover from.
 *
 * The limit is not what stops guessing here; the code is. Ten characters over
 * a 32 symbol alphabet is 2^50, so a caller holding the password guesses one
 * of a user's ten live codes with probability around 1e-14 per attempt. Ten
 * per quarter hour is a backstop against the route being used as a password
 * oracle -- it re-verifies email and password like its siblings -- rather than
 * a defence of the codes themselves.
 */
const BACKUP_CODE_BUCKET: BucketConfig = {
  windowSeconds: parsePositiveIntFromEnv(
    "IDENTITY_BACKUP_CODE_RATE_LIMIT_WINDOW_SECONDS",
    15 * 60,
  ),
  perAccountLimit: parsePositiveIntFromEnv(
    "IDENTITY_BACKUP_CODE_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW",
    10,
  ),
  perIpLimit: parsePositiveIntFromEnv(
    "IDENTITY_BACKUP_CODE_RATE_LIMIT_PER_IP_PER_WINDOW",
    150,
  ),
};

/*
 * Both counters use the IP budget because passkeys do not submit an email.
 * Keep this independent of password attempts so a canceled passkey prompt
 * cannot consume the user's password fallback allowance.
 */
const PASSKEY_RATE_LIMIT: number = parsePositiveIntFromEnv(
  "IDENTITY_PASSKEY_RATE_LIMIT_PER_IP_PER_WINDOW",
  300,
);
const PASSKEY_BUCKET: BucketConfig = {
  windowSeconds: parsePositiveIntFromEnv(
    "IDENTITY_PASSKEY_RATE_LIMIT_WINDOW_SECONDS",
    15 * 60,
  ),
  perAccountLimit: PASSKEY_RATE_LIMIT,
  perIpLimit: PASSKEY_RATE_LIMIT,
};

/*
 * Mobile SSO code budget (POST /identity/mobile-sso-exchange, #9989).
 *
 * Shaped like the passkey bucket: the request names no account - a code, a
 * verifier and a state - so both counters use the address budget. Nothing
 * is guessed: a code is 32 random bytes, works once, for two minutes, and
 * only with its verifier. What this bounds is work. Each SSO sign-in in the
 * app redeems one code, so an office of phones behind one NAT signing in
 * the same morning stays far inside it. Its own counter, so that redeeming
 * codes cannot spend anybody's password attempts, nor sign-in noise refuse
 * a code the app holds.
 */
const MOBILE_SSO_EXCHANGE_RATE_LIMIT: number = parsePositiveIntFromEnv(
  "IDENTITY_MOBILE_SSO_EXCHANGE_RATE_LIMIT_PER_IP_PER_WINDOW",
  300,
);
const MOBILE_SSO_EXCHANGE_BUCKET: BucketConfig = {
  windowSeconds: parsePositiveIntFromEnv(
    "IDENTITY_MOBILE_SSO_EXCHANGE_RATE_LIMIT_WINDOW_SECONDS",
    15 * 60,
  ),
  perAccountLimit: MOBILE_SSO_EXCHANGE_RATE_LIMIT,
  perIpLimit: MOBILE_SSO_EXCHANGE_RATE_LIMIT,
};

/*
 * Verification email resend budget.
 *
 * Shaped like the passkey bucket, and for the same reason: the request carries
 * no email address (it carries a signed resend token or a verification link
 * token instead), so resolveAccountKey answers "none" and the account counter
 * is keyed on the client address alone. Both counters are therefore the same
 * per-address budget and are given the same number; a caller who adds an
 * `email` field to rotate the account key still meets the address ceiling.
 *
 * This is NOT what bounds mail to any one inbox. The route's own caps do that
 * per account -- a cooldown between sends, a per-hour cap, and a small fixed
 * number of sends per credential (VerificationEmailResendPolicy) -- and those
 * hold however many addresses a caller has. What this bounds is how much work
 * one address can make the route do before those caps are even consulted:
 * token verification, a verification-token lookup, a user lookup and a Redis
 * read per request.
 *
 * Twenty a quarter hour is far past an honest user, who presses the button a
 * handful of times at most because the page itself counts the cooldown down,
 * and still generous to an office behind one NAT where several people are
 * finishing signup at once.
 */
const VERIFICATION_EMAIL_RESEND_RATE_LIMIT: number = parsePositiveIntFromEnv(
  "IDENTITY_VERIFICATION_EMAIL_RESEND_RATE_LIMIT_PER_IP_PER_WINDOW",
  20,
);
const VERIFICATION_EMAIL_RESEND_BUCKET: BucketConfig = {
  windowSeconds: parsePositiveIntFromEnv(
    "IDENTITY_VERIFICATION_EMAIL_RESEND_RATE_LIMIT_WINDOW_SECONDS",
    15 * 60,
  ),
  perAccountLimit: VERIFICATION_EMAIL_RESEND_RATE_LIMIT,
  perIpLimit: VERIFICATION_EMAIL_RESEND_RATE_LIMIT,
};

/*
 * Sign-in link budget (POST /login-with-magic-link).
 *
 * Shaped like the passkey bucket, and for the same reason: the request
 * carries no email address -- it carries the link's token -- so the account
 * counter is keyed on the client address alone and both counters are the
 * same per-address budget.
 *
 * Nothing is guessed here: a link's token is a random UUID the server
 * minted, which works once and for fifteen minutes. What this bounds is
 * work. Every request hashes its token and looks it up, and an anonymous
 * route that reads the user table on every request needs a ceiling in front
 * of it. An honest reader presses Sign In once or twice; a hundred and fifty
 * a quarter hour is the per-address ceiling of /login, sized for an office
 * behind one NAT signing in together in the morning.
 *
 * The second steps that finish such a sign-in are limited on their own
 * buckets, as they are for a password.
 */
const MAGIC_LINK_RATE_LIMIT: number = parsePositiveIntFromEnv(
  "IDENTITY_MAGIC_LINK_RATE_LIMIT_PER_IP_PER_WINDOW",
  150,
);
const MAGIC_LINK_BUCKET: BucketConfig = {
  windowSeconds: parsePositiveIntFromEnv(
    "IDENTITY_MAGIC_LINK_RATE_LIMIT_WINDOW_SECONDS",
    15 * 60,
  ),
  perAccountLimit: MAGIC_LINK_RATE_LIMIT,
  perIpLimit: MAGIC_LINK_RATE_LIMIT,
};

/*
 * Sign-up invitation budget (POST /sign-up-invitation).
 *
 * Nothing is guessed here either: the registration token is a random UUID
 * the server minted and mailed to the invited address, and every answer but
 * that address's own is the same none. What this bounds is work, as the
 * sign-in link bucket does. Every request with a well-formed address and
 * token looks the token up, and a live one goes on to read the user, their
 * memberships and who invited them; an anonymous route that reads the
 * database on every request needs a ceiling in front of it.
 *
 * The request does name an account -- the invited address -- so the account
 * counter is keyed on that address and the client address together. It gets
 * the address counter's number rather than a tighter one: with nothing to
 * guess, a per-account count has nothing to hold back. The sign-up page asks
 * once each time an invitation opens it; a hundred and fifty a quarter hour
 * is the per-address ceiling of /login, sized for an office behind one NAT,
 * invited together, opening its links the same morning.
 *
 * A counter of its own, so that people opening their invitations cannot
 * spend the sign-in attempts of everybody else behind their address, nor
 * sign-in noise refuse the page. Refused with the sign-in pair
 * (getRefusalMessages), which no reader sees: the page takes any failure as
 * no invitation and is the plain sign-up page
 * (Accounts/src/Utils/SignUpInvitation.ts).
 */
const SIGN_UP_INVITATION_RATE_LIMIT: number = parsePositiveIntFromEnv(
  "IDENTITY_SIGN_UP_INVITATION_RATE_LIMIT_PER_IP_PER_WINDOW",
  150,
);
const SIGN_UP_INVITATION_BUCKET: BucketConfig = {
  windowSeconds: parsePositiveIntFromEnv(
    "IDENTITY_SIGN_UP_INVITATION_RATE_LIMIT_WINDOW_SECONDS",
    15 * 60,
  ),
  perAccountLimit: SIGN_UP_INVITATION_RATE_LIMIT,
  perIpLimit: SIGN_UP_INVITATION_RATE_LIMIT,
};

/*
 * Sign-up budget (POST /signup, #9816).
 *
 * Counted on every request, refused ones included, before anything else the
 * route does - the captcha, the password's rules, the address. Where the
 * server can email the address, a sign-up answers every address alike and
 * says what happened only in the email, so this bounds mail and work. Where
 * it cannot - a self-hosted server with no email set up, whose new accounts
 * sign in at once - a taken address is refused as one, and this bounds how
 * many addresses a caller can ask about: ten a quarter hour for one address
 * from one client, a hundred and fifty for the client, the numbers of
 * /login, which a person retrying a password the rules refused never meets,
 * and an office or a class behind one NAT signing up together does not
 * either. The emails a sign-up sends are counted on their own as well, per
 * caller and per address (PublicMessageRateLimit).
 */
const SIGN_UP_BUCKET: BucketConfig = {
  windowSeconds: parsePositiveIntFromEnv(
    "IDENTITY_SIGN_UP_RATE_LIMIT_WINDOW_SECONDS",
    15 * 60,
  ),
  perAccountLimit: parsePositiveIntFromEnv(
    "IDENTITY_SIGN_UP_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW",
    10,
  ),
  perIpLimit: parsePositiveIntFromEnv(
    "IDENTITY_SIGN_UP_RATE_LIMIT_PER_IP_PER_WINDOW",
    150,
  ),
};

/*
 * Re-authentication budget (#10155).
 *
 * Counted on every confirmation and every request for a key's options,
 * before anything is checked. The account counter is keyed on the signed-in
 * person and the client address together, never on the person alone - as
 * every counter here is - so attempts from one network cannot keep the
 * account's owner from confirming anywhere else. It is a backstop: what
 * bounds guessing is the session's own count
 * (REAUTHENTICATION_FAILURES_BEFORE_SIGN_OUT wrong attempts end the session
 * they came from, Utils/Reauthentication), and somebody confirming tries
 * once or twice. The numbers of /login, for an office behind one NAT.
 */
const REAUTHENTICATION_BUCKET: BucketConfig = {
  windowSeconds: parsePositiveIntFromEnv(
    "IDENTITY_REAUTHENTICATION_RATE_LIMIT_WINDOW_SECONDS",
    15 * 60,
  ),
  perAccountLimit: parsePositiveIntFromEnv(
    "IDENTITY_REAUTHENTICATION_RATE_LIMIT_PER_ACCOUNT_PER_WINDOW",
    10,
  ),
  perIpLimit: parsePositiveIntFromEnv(
    "IDENTITY_REAUTHENTICATION_RATE_LIMIT_PER_IP_PER_WINDOW",
    150,
  ),
};

/*
 * Refresh-token budget (POST /identity/refresh-token).
 *
 * Shaped like the passkey and mobile-sso-exchange buckets: the request carries
 * only a refresh token cookie or body field (no email address), so both
 * counters use the per-IP budget. 300 per 15 minutes covers a busy office
 * behind one NAT renewing 15-minute access tokens while bounding floods
 * against Postgres UserSession lookups.
 */
const REFRESH_TOKEN_RATE_LIMIT: number = parsePositiveIntFromEnv(
  "IDENTITY_REFRESH_TOKEN_RATE_LIMIT_PER_IP_PER_WINDOW",
  300,
);
const REFRESH_TOKEN_BUCKET: BucketConfig = {
  windowSeconds: parsePositiveIntFromEnv(
    "IDENTITY_REFRESH_TOKEN_RATE_LIMIT_WINDOW_SECONDS",
    15 * 60,
  ),
  perAccountLimit: REFRESH_TOKEN_RATE_LIMIT,
  perIpLimit: REFRESH_TOKEN_RATE_LIMIT,
};

/*
 * What a refused caller is told. See getRefusalMessages for why the sign-in
 * routes all share one pair and the resend route has its own.
 */
export const IDENTITY_RATE_LIMITED_MESSAGE: string =
  "Too many sign-in attempts. Please try again later.";
export const IDENTITY_COUNTER_UNAVAILABLE_MESSAGE: string =
  "Unable to sign you in right now. Please try again shortly.";
export const VERIFICATION_EMAIL_RESEND_RATE_LIMITED_MESSAGE: string =
  "Too many requests for a new verification email. Please try again later.";
export const VERIFICATION_EMAIL_RESEND_UNAVAILABLE_MESSAGE: string =
  "Unable to send a verification email right now. Please try again shortly.";
export const SIGN_UP_RATE_LIMITED_MESSAGE: string =
  "Too many sign-up attempts. Please try again later.";
export const SIGN_UP_UNAVAILABLE_MESSAGE: string =
  "Unable to sign you up right now. Please try again shortly.";
export const REFRESH_TOKEN_RATE_LIMITED_MESSAGE: string =
  "Too many session refresh requests. Please try again later.";
export const REFRESH_TOKEN_UNAVAILABLE_MESSAGE: string =
  "Unable to refresh your session right now. Please try again shortly.";

const KEY_PREFIX: string = "identity:rl:";

/*
 * Counter keys outlive their window by one full window, so a request landing
 * on a boundary cannot read a key that was reclaimed mid-window.
 */
const TTL_MULTIPLIER: number = 2;

/* Bounds a Redis key built from caller-supplied values. */
const MAX_KEY_SEGMENT_LENGTH: number = 64;

/* How often the "counter unavailable" condition may be logged, per bucket. */
const COUNTER_UNAVAILABLE_LOG_INTERVAL_MS: number = 60 * 1000;

export default class IdentityRateLimit {
  /*
   * The client address to bill this request to.
   *
   * Delegates to the shared ClientIp helper, which reads X-Forwarded-For from
   * the trusted (right-hand) end under the instance-wide TRUSTED_PROXY_HOPS
   * setting. Deliberately NOT Express.getClientIp: that one takes the LEFTMOST
   * entry, which any caller can set by sending its own X-Forwarded-For header,
   * and for a rate limiter that is fatal -- a fresh spoofed value per request
   * is a fresh bucket per request and therefore no limit at all.
   *
   * The helper also normalizes ports, brackets and IPv4-mapped IPv6, so one
   * caller cannot land in two different buckets depending on the form their
   * address arrives in.
   */
  public static resolveClientIp(req: ExpressRequest): string {
    const clientIp: string | undefined = resolveTrustedClientIp(
      req as unknown as ClientIpRequestLike,
    );

    if (clientIp) {
      return IdentityRateLimit.sanitizeKeySegment(clientIp);
    }

    /*
     * Everything with no resolvable address shares one bucket. That is the
     * conservative direction: an unidentifiable caller should not be handed a
     * private allowance.
     */
    return "unknown";
  }

  /*
   * The account this request is trying to authenticate as, as a key segment.
   *
   * The login page posts everything nested under `data` (see
   * App/FeatureSet/Accounts/src/Pages/Login.tsx), which is where all four
   * routes read the credentials from; the top level is checked too so that a
   * caller posting the flatter shape is still counted rather than silently
   * sharing the "none" bucket with everybody else.
   *
   * `email` ARRIVES IN TWO SHAPES, AND BOTH ARE FIRST-PARTY
   *
   * A bare string, and the serialized SerializableObject envelope
   * `{ _type: "Email", value: "..." }` that Email.toJSON produces. Which one
   * turns up depends on how the caller was written, and the shipped clients
   * disagree with each other on the very routes limited here:
   *
   *   - POST /login from the dashboard goes through ModelForm, which hands the
   *     model to ModelAPI.createOrUpdate, which sends
   *     JSONFunctions.serialize(BaseModel.toJSON(...)) -- the ENVELOPE.
   *   - POST /login from the mobile app hand-builds the same envelope
   *     (MobileApp/src/api/auth.ts).
   *   - POST /verify-totp-auth, /verify-totp-enrolment and
   *     /verify-webauthn-auth from the dashboard spread the raw form values
   *     (`...initialValues`), so there `email` is a bare STRING.
   *
   * The handler does not care, because BaseModel.fromJSON resolves both to the
   * same address -- so this must not care either. Reading only the string form
   * would put every /login from every shipped client into the shared "none"
   * bucket, which is not a small mistake in either direction: the per-account
   * counter would degenerate into a SECOND per-address counter at the much
   * tighter per-account limit, refusing a whole office (or a carrier NAT) after
   * ten sign-ins rather than the hundred and fifty the per-address ceiling is
   * deliberately sized for; and, because the two shapes would key differently,
   * an attacker could take the per-account budget twice by alternating them.
   *
   * The unwrap is deliberately not gated on `_type` being exactly Email. Any
   * object carrying a string `value` is keyed by that value, which is the safe
   * direction: the worst case is counting a request the handler will reject
   * anyway against the bucket it names, whereas gating narrowly leaves another
   * shape sitting in "none" for someone to spend.
   *
   * Lower-cased, because otherwise Bob@example.com and bob@example.com are
   * two buckets for one account and case alone buys a fresh allowance. No
   * attempt is made to validate the address: a well-formed one that belongs
   * to nobody is worth exactly as much to an attacker as a malformed one, so
   * there is nothing for a format check to separate. Normalizing is the part
   * that matters.
   */
  public static resolveAccountKey(req: ExpressRequest): string {
    const body: Record<string, unknown> | undefined = req.body as
      | Record<string, unknown>
      | undefined;

    const data: Record<string, unknown> | undefined =
      body && typeof body["data"] === "object" && body["data"] !== null
        ? (body["data"] as Record<string, unknown>)
        : undefined;

    const field: unknown = data?.["email"] ?? body?.["email"];

    /*
     * Arrays are typeof "object" too, and indexing one by "value" is
     * undefined rather than a throw -- but excluding them keeps the intent
     * legible and stops a caller smuggling anything odd through.
     */
    const raw: unknown =
      field && typeof field === "object" && !Array.isArray(field)
        ? (field as Record<string, unknown>)["value"]
        : field;

    /*
     * `email` is whatever JSON the caller sent, so it is only a string
     * because they chose to make it one. A number, a nested object or a
     * missing field must land in a bucket rather than throw.
     */
    if (typeof raw !== "string" || raw.trim().length === 0) {
      return "none";
    }

    return IdentityRateLimit.sanitizeKeySegment(raw.trim().toLowerCase());
  }

  private static sanitizeKeySegment(value: string): string {
    return (
      value
        .slice(0, MAX_KEY_SEGMENT_LENGTH)
        /*
         * Redis keys are binary safe, but a predictable charset keeps
         * operational tooling (SCAN patterns, dashboards) sane.
         */
        .replace(/[^a-zA-Z0-9._:%\-[\]@]/g, "_")
    );
  }

  public static getBucketConfig(bucket: IdentityRateLimitBucket): BucketConfig {
    if (bucket === IdentityRateLimitBucket.Passkey) {
      return PASSKEY_BUCKET;
    }

    if (bucket === IdentityRateLimitBucket.TwoFactor) {
      return TWO_FACTOR_BUCKET;
    }

    if (bucket === IdentityRateLimitBucket.BackupCode) {
      return BACKUP_CODE_BUCKET;
    }

    if (bucket === IdentityRateLimitBucket.StatusPageLogin) {
      return STATUS_PAGE_LOGIN_BUCKET;
    }

    if (bucket === IdentityRateLimitBucket.DashboardPrivateUserLogin) {
      return DASHBOARD_PRIVATE_USER_LOGIN_BUCKET;
    }

    if (bucket === IdentityRateLimitBucket.FormPrivateUserLogin) {
      return FORM_PRIVATE_USER_LOGIN_BUCKET;
    }

    if (bucket === IdentityRateLimitBucket.VerificationEmailResend) {
      return VERIFICATION_EMAIL_RESEND_BUCKET;
    }

    if (bucket === IdentityRateLimitBucket.MagicLink) {
      return MAGIC_LINK_BUCKET;
    }

    if (bucket === IdentityRateLimitBucket.SignUpInvitation) {
      return SIGN_UP_INVITATION_BUCKET;
    }

    if (bucket === IdentityRateLimitBucket.SignUp) {
      return SIGN_UP_BUCKET;
    }

    if (bucket === IdentityRateLimitBucket.MobileSsoExchange) {
      return MOBILE_SSO_EXCHANGE_BUCKET;
    }

    if (bucket === IdentityRateLimitBucket.Reauthentication) {
      return REAUTHENTICATION_BUCKET;
    }

    if (bucket === IdentityRateLimitBucket.RefreshToken) {
      return REFRESH_TOKEN_BUCKET;
    }

    return LOGIN_BUCKET;
  }

  /*
   * What a refused request is told, for the 429 and for the fail-closed 503.
   *
   * Every sign-in bucket gets the same pair, byte for byte, whichever counter
   * fired and whichever route was hit -- see the note in getMiddleware on why
   * a sign-in limiter must not answer differently for different accounts. So
   * does the sign-up invitation bucket, whose one caller, the sign-up page,
   * shows no refusal (SIGN_UP_INVITATION_BUCKET).
   *
   * The resend route gets its own pair because the sign-in wording is simply
   * wrong there: somebody who pressed "resend verification email" has made no
   * sign-in attempt, and telling them they made too many would send them
   * looking for a problem they do not have. The pair is still uniform WITHIN
   * the route: the same text for every caller, token and account, so it
   * discloses nothing the sign-in pair does not.
   */
  public static getRefusalMessages(bucket: IdentityRateLimitBucket): {
    rateLimited: string;
    unavailable: string;
  } {
    if (bucket === IdentityRateLimitBucket.VerificationEmailResend) {
      return {
        rateLimited: VERIFICATION_EMAIL_RESEND_RATE_LIMITED_MESSAGE,
        unavailable: VERIFICATION_EMAIL_RESEND_UNAVAILABLE_MESSAGE,
      };
    }

    /*
     * Somebody signing up has made no sign-in attempt either. The same text
     * for every caller and every address.
     */
    if (bucket === IdentityRateLimitBucket.SignUp) {
      return {
        rateLimited: SIGN_UP_RATE_LIMITED_MESSAGE,
        unavailable: SIGN_UP_UNAVAILABLE_MESSAGE,
      };
    }

    /*
     * Somebody confirming it's them is signed in already: "sign-in
     * attempts" would send them looking for a problem they do not have.
     */
    if (bucket === IdentityRateLimitBucket.Reauthentication) {
      return {
        rateLimited: REAUTHENTICATION_MESSAGES.tooManyAttempts,
        unavailable: REAUTHENTICATION_MESSAGES.unavailable,
      };
    }

    if (bucket === IdentityRateLimitBucket.RefreshToken) {
      return {
        rateLimited: REFRESH_TOKEN_RATE_LIMITED_MESSAGE,
        unavailable: REFRESH_TOKEN_UNAVAILABLE_MESSAGE,
      };
    }

    return {
      rateLimited: IDENTITY_RATE_LIMITED_MESSAGE,
      unavailable: IDENTITY_COUNTER_UNAVAILABLE_MESSAGE,
    };
  }

  /*
   * Increment both counters for this request and decide.
   *
   * Both INCRs go out in one pipeline so the common path costs a single round
   * trip; the EXPIRE follow-ups only happen on the request that created a key.
   */
  public static async consume(data: {
    accountKey: string;
    clientIp: string;
    bucket: IdentityRateLimitBucket;
  }): Promise<IdentityRateLimitDecision> {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return { outcome: IdentityRateLimitOutcome.CounterUnavailable };
    }

    const config: BucketConfig = IdentityRateLimit.getBucketConfig(data.bucket);

    const windowMs: number = config.windowSeconds * 1000;
    const windowIndex: number = Math.floor(Date.now() / windowMs);

    try {
      /*
       * Counted by ClientRateLimitCounter: under the client's address, and
       * for an IPv6 client under its /64 as well, so a host cannot take a
       * fresh allowance from each address of its /64. Each counter's key
       * expires only from the request that created it: re-issuing EXPIRE on
       * every increment would slide the window forward for as long as the
       * attempts continue, and on a login route that is a permanent
       * lockout, not a slowdown.
       *
       * The account counter is reported first when both are over, because
       * it is the more specific of the two and the more useful thing to see
       * in a log line.
       */
      const refusal: ClientRateLimitRefusal<IdentityRateLimitScope> | null =
        await ClientRateLimitCounter.count<IdentityRateLimitScope>({
          redis: client,
          clientIp: data.clientIp,
          ttlSeconds: config.windowSeconds * TTL_MULTIPLIER,
          counters: [
            {
              scope: IdentityRateLimitScope.Account,
              keyFor: (clientKey: string): string => {
                return `${KEY_PREFIX}${data.bucket}:a:${data.accountKey}:${clientKey}:${windowIndex}`;
              },
              limit: config.perAccountLimit,
            },
            {
              scope: IdentityRateLimitScope.Ip,
              keyFor: (clientKey: string): string => {
                return `${KEY_PREFIX}${data.bucket}:i:${clientKey}:${windowIndex}`;
              },
              limit: config.perIpLimit,
            },
          ],
        });

      if (!refusal) {
        return { outcome: IdentityRateLimitOutcome.Allowed };
      }

      return {
        outcome: IdentityRateLimitOutcome.RateLimited,
        retryAfterSeconds: IdentityRateLimit.getSecondsUntilWindowEnd(
          config.windowSeconds,
        ),
        scope: refusal.scope,
        ipv6Network64: refusal.ipv6Network64,
        isFirstRejectionInWindow: refusal.isFirstRefusalInWindow,
      };
    } catch (err) {
      /*
       * Throttled: whatever broke Redis is unlikely to have broken it for one
       * request only, and a per-request log line buries the incident it is
       * reporting.
       */
      if (IdentityRateLimit.shouldLogCounterUnavailable(data.bucket)) {
        logger.warn(
          `IdentityRateLimit: counter failed for ${data.bucket} request from ${data.clientIp}`,
        );
        logger.warn(err);
      }

      return { outcome: IdentityRateLimitOutcome.CounterUnavailable };
    }
  }

  /*
   * Remaining seconds in the current fixed window, so every rejected caller
   * is told to come back when the window actually rolls rather than all
   * backing off by the same constant and re-colliding.
   */
  private static getSecondsUntilWindowEnd(windowSeconds: number): number {
    const windowMs: number = windowSeconds * 1000;
    const msIntoWindow: number = Date.now() % windowMs;

    return Math.max(1, Math.ceil((windowMs - msIntoWindow) / 1000));
  }

  /*
   * Express middleware. Registered as the first handler on each credential
   * route, so a flood is refused before it costs a user lookup -- and, on the
   * password routes, before it costs the bcrypt verify that makes each guess
   * expensive for us as well as for the attacker.
   */
  public static getMiddleware(
    bucket: IdentityRateLimitBucket,
  ): (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ) => Promise<void> {
    return async (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ): Promise<void> => {
      const accountKey: string = IdentityRateLimit.resolveAccountKey(req);
      const clientIp: string = IdentityRateLimit.resolveClientIp(req);

      const decision: IdentityRateLimitDecision =
        await IdentityRateLimit.consume({
          accountKey,
          clientIp,
          bucket,
        });

      if (decision.outcome === IdentityRateLimitOutcome.RateLimited) {
        if (decision.retryAfterSeconds) {
          IdentityRateLimit.setRetryAfterHeader(
            res,
            decision.retryAfterSeconds,
          );
        }

        if (decision.isFirstRejectionInWindow) {
          logger.warn(
            `IdentityRateLimit: rejected ${bucket} attempt for ${accountKey} from ${clientIp} (${ClientRateLimitCounter.describeLimit(
              String(decision.scope),
              decision.ipv6Network64,
            )})`,
          );
        }

        /*
         * The same message whichever counter fired, and whether or not the
         * account exists. These routes are careful not to say which half of a
         * credential was wrong; a limiter that answered differently for a real
         * address than for an invented one would hand back the account
         * enumeration the handlers withhold. (The resend route has wording of
         * its own, but it is just as uniform; see getRefusalMessages.)
         */
        return Response.sendErrorResponse(
          req,
          res,
          new TooManyRequestsException(
            IdentityRateLimit.getRefusalMessages(bucket).rateLimited,
          ),
        );
      }

      if (decision.outcome === IdentityRateLimitOutcome.CounterUnavailable) {
        /*
         * Fails closed. See the note at the top of this file: the counter is
         * the only thing bounding guesses on these routes, and a login cannot
         * complete without Redis anyway.
         */
        if (IdentityRateLimit.shouldLogCounterUnavailable(bucket)) {
          logger.error(
            `IdentityRateLimit: rate limit counter unavailable, refusing ${bucket} attempts`,
          );
        }

        return Response.sendErrorResponse(
          req,
          res,
          new ServiceUnavailableException(
            IdentityRateLimit.getRefusalMessages(bucket).unavailable,
          ),
        );
      }

      return next();
    };
  }

  /*
   * A Redis outage means EVERY request takes the unavailable path, so an
   * unguarded log line there is one per request for as long as the outage
   * lasts -- the same log-flooding problem the crossing-only rejection log
   * avoids, but continuous. One line per bucket per interval is enough to
   * make the condition visible without burying everything else.
   */
  private static shouldLogCounterUnavailable(
    bucket: IdentityRateLimitBucket,
  ): boolean {
    const now: number = Date.now();
    const lastLoggedAt: number =
      IdentityRateLimit.counterUnavailableLastLoggedAt.get(bucket) || 0;

    if (now - lastLoggedAt < COUNTER_UNAVAILABLE_LOG_INTERVAL_MS) {
      return false;
    }

    IdentityRateLimit.counterUnavailableLastLoggedAt.set(bucket, now);

    return true;
  }

  private static counterUnavailableLastLoggedAt: Map<
    IdentityRateLimitBucket,
    number
  > = new Map();

  private static setRetryAfterHeader(
    res: ExpressResponse,
    retryAfterSeconds: number,
  ): void {
    const setHeader: unknown = (res as unknown as Record<string, unknown>)[
      "setHeader"
    ];

    if (typeof setHeader === "function") {
      (setHeader as (name: string, value: string) => void).call(
        res,
        "Retry-After",
        String(retryAfterSeconds),
      );
    }
  }
}
