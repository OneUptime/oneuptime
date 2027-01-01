import axios, { AxiosResponse } from "axios";
import apiClient, {
  closeSessionRenewals,
  waitForSessionRenewal,
} from "./client";
import {
  getServerUrl,
  isConnectedTo,
  SERVER_CHANGED_MESSAGE,
} from "../storage/serverUrl";
import {
  storeTokens,
  getTokens,
  clearTokens,
  type StoredTokens,
} from "../storage/keychain";

/**
 * One factor the account can be challenged on.
 *
 * The id is what /verify-totp-auth is quoted back -- the server refuses a
 * request that does not name which enrolment the code belongs to, because
 * without it "the newest row" is what would be checked.
 */
export interface TwoFactorMethod {
  _id: string;
  name: string;
  /*
   * A passkey rather than a security key: this app signs in with a passkey
   * through the phone's browser (Sign in with a passkey), which it cannot do
   * for a security key's challenge. Left out by servers before #9817.
   */
  isPasskey?: boolean;
}

export interface LoginResponse {
  accessToken: string;
  refreshToken: string;
  refreshTokenExpiresAt: string;
  user: {
    _id: string;
    email: string;
    name: string;
    isMasterAdmin: boolean;
    timezone?: string;
  };
  twoFactorRequired?: boolean;

  /*
   * The server is demanding two factor auth SETUP, not a code: an admin turned
   * the requirement on for an account that has nothing enrolled yet, so
   * /login answered with an otpauth:// URL instead of a session. Distinct from
   * `twoFactorRequired` because the remedy is different -- there is no code to
   * type until the user has added the secret to an authenticator app.
   */
  twoFactorEnrolmentRequired?: boolean;

  /* The authenticator apps this account can be challenged on. */
  totpAuthList?: Array<TwoFactorMethod>;

  /*
   * Security keys used as a password's second factor. That challenge flow is
   * separate from the saved-passkey browser sign-in on the main login screen.
   * List these keys so the challenge screen can explain the available routes
   * instead of making an existing enrollment look as though it was deleted.
   */
  webAuthnList?: Array<TwoFactorMethod>;

  /*
   * Unused recovery codes, or null when the server did not report one.
   *
   * NULL IS NOT ZERO. The server omits the count when it could not read it,
   * and zero is a claim the UI acts on -- it is what makes the app say "you
   * have no backup codes, ask an administrator". Making that claim on a
   * transient database fault would send a user holding ten printed codes to
   * find an administrator instead of typing one in.
   */
  backupCodeCount?: number | null;

  /* The pending enrolment to quote back with the first working code. */
  twoFactorAuthId?: string;
  twoFactorOtpUrl?: string;

  /*
   * The server offers a passkey for that setup, beside the authenticator app
   * (#9817): only a server reached over HTTPS does, and only one with this
   * release. Whether this phone can make one is the app's to decide.
   */
  passkeyEnrolmentOffered?: boolean;

  /*
   * Recovery codes the server minted behind an enrolment, in PLAINTEXT.
   *
   * This response is the only copy that will ever exist anywhere -- the server
   * stores keyed digests -- so a caller that drops it leaves the account
   * holding ten codes nobody has seen, which reads everywhere else as "you are
   * covered".
   */
  backupCodes?: Array<string>;

  /*
   * Sent only by the enrolment response, and only when the account already had
   * codes and so none were minted. Distinguishes "nothing to show you" from
   * "nothing to show you because you have nothing", which the app acts on
   * differently.
   */
  hasBackupCodes?: boolean;
}

export async function validateServerUrl(url: string): Promise<boolean> {
  try {
    const response: AxiosResponse = await axios.get(`${url}/api/status`, {
      timeout: 10000,
    });
    return response.status === 200;
  } catch {
    return false;
  }
}

/** Exchange a one-time, PKCE-bound code without forwarding another session's headers. */
export async function exchangePasskeyCode(data: {
  serverOrigin: string;
  code: string;
  codeVerifier: string;
  state: string;
  signal: AbortSignal;
}): Promise<LoginResponse> {
  const response: AxiosResponse = await axios.post(
    `${data.serverOrigin}/identity/mobile-passkey-exchange`,
    { code: data.code, codeVerifier: data.codeVerifier, state: data.state },
    {
      timeout: 30000,
      signal: data.signal,
      headers: { "Content-Type": "application/json" },
    },
  );
  const body: Record<string, unknown> = (response.data || {}) as Record<
    string,
    unknown
  >;
  const misc: Record<string, unknown> = (body["_miscData"] || {}) as Record<
    string,
    unknown
  >;
  const accessToken: unknown = misc["accessToken"];
  const refreshToken: unknown = misc["refreshToken"];
  const refreshTokenExpiresAt: unknown = misc["refreshTokenExpiresAt"];
  // sendEntityResponse serializes User fields at the response root.
  const userId: string = serializedString(body["_id"]);

  if (
    typeof accessToken !== "string" ||
    !accessToken ||
    typeof refreshToken !== "string" ||
    !refreshToken ||
    typeof refreshTokenExpiresAt !== "string" ||
    !Number.isFinite(Date.parse(refreshTokenExpiresAt)) ||
    !userId
  ) {
    throw new Error(
      "The server did not complete passkey sign-in. Please try again.",
    );
  }

  return {
    accessToken,
    refreshToken,
    refreshTokenExpiresAt,
    user: {
      _id: userId,
      email: serializedString(body["email"]),
      name: serializedString(body["name"]),
      isMasterAdmin: body["isMasterAdmin"] === true,
    },
  };
}

function serializedString(value: unknown): string {
  if (typeof value === "string") {
    return value;
  }
  if (
    value &&
    typeof value === "object" &&
    "value" in value &&
    typeof value.value === "string"
  ) {
    return value.value;
  }
  return "";
}

function userOf(responseData: Record<string, unknown>): LoginResponse["user"] {
  /*
   * sendEntityResponse serializes the user at the response root. Also accept
   * a nested data envelope for compatibility.
   */
  const user: Record<string, unknown> = responseData["_id"]
    ? responseData
    : ((responseData["data"] || {}) as Record<string, unknown>);
  return {
    _id: serializedString(user["_id"]),
    email: serializedString(user["email"]),
    name: serializedString(user["name"]),
    isMasterAdmin: user["isMasterAdmin"] === true,
  };
}

/*
 * The serialized shape every identity route expects. The web client gets this
 * for free from `User.toJSON`; here it is written out, and it has to match --
 * a bare string lands as a string on a HashedString column and the server
 * refuses the login with "Email and password are required."
 */
function credentialPayload(
  email: string,
  password: string,
): Record<string, unknown> {
  return {
    email: {
      _type: "Email",
      value: email,
    },
    password: {
      _type: "HashedString",
      value: password,
    },
  };
}

// An identity route's answer, and the server that gave it: the session's own.
interface IdentityAnswer {
  serverUrl: string;
  data: Record<string, unknown>;
}

/*
 * Every second step re-submits the email and password, because there is no
 * session yet: /login answered the password step with a list of factors and
 * nothing else. The server re-checks both before it looks at the factor.
 */
async function postIdentity(
  route: string,
  data: Record<string, unknown>,
  /*
   * Beside `data`, at the top of the body: what the request asks for rather
   * than who it is for (`mobileHandOff`, #9817).
   */
  extra?: Record<string, unknown>,
): Promise<IdentityAnswer> {
  const serverUrl: string = await getServerUrl();

  const response: AxiosResponse = await apiClient.post(
    `${serverUrl}/identity/${route}`,
    { ...(extra || {}), data },
    {
      /*
       * The URL above is already absolute, so no base is needed. Unauthenticated
       * identity requests must never trigger a 401 token refresh or endSession().
       */
      baseURL: "",
      skipAuthRefresh: true,
    } as Record<string, unknown>,
  );

  /*
   * The app was connected to another server while this one was answering. A
   * session of this one is of no use there; and a second step it asks for
   * would be answered there, with the password this one was given.
   */
  if (!(await isConnectedTo(serverUrl))) {
    throw new Error(SERVER_CHANGED_MESSAGE);
  }

  return { serverUrl, data: response.data as Record<string, unknown> };
}

type MiscData = Record<string, unknown>;

function miscDataOf(responseData: Record<string, unknown>): MiscData {
  return (responseData["_miscData"] as MiscData) || {};
}

function methodList(value: unknown): Array<TwoFactorMethod> {
  if (!Array.isArray(value)) {
    return [];
  }

  return value.map((item: unknown): TwoFactorMethod => {
    const row: Record<string, unknown> = (item || {}) as Record<
      string,
      unknown
    >;

    return {
      _id: String(row["_id"] ?? ""),
      name: String(row["name"] ?? ""),
      ...(row["isPasskey"] === true ? { isPasskey: true } : {}),
    };
  });
}

function codeList(value: unknown): Array<string> {
  if (!Array.isArray(value)) {
    return [];
  }

  return value.map((code: unknown) => {
    return String(code);
  });
}

/*
 * Persist the session a completed second step returned, and shape it for the
 * caller.
 *
 * Shared by all three verify routes so there is exactly one place that decides
 * a login is finished. A route that stored tokens itself and forgot one of
 * them would sign the user in until the first refresh and then drop them.
 */
async function completeSession({
  serverUrl,
  data: responseData,
}: IdentityAnswer): Promise<LoginResponse> {
  const misc: MiscData = miscDataOf(responseData);

  const accessToken: string = String(misc["accessToken"] || "");
  const refreshToken: string = String(misc["refreshToken"] || "");
  const refreshTokenExpiresAt: string = String(
    misc["refreshTokenExpiresAt"] || "",
  );

  if (accessToken && refreshToken) {
    await storeTokens({
      accessToken,
      refreshToken,
      refreshTokenExpiresAt,
      serverUrl,
    });
  }

  const backupCodes: Array<string> = codeList(misc["backupCodes"]);

  return {
    accessToken,
    refreshToken,
    refreshTokenExpiresAt,
    user: userOf(responseData),
    ...(backupCodes.length > 0 ? { backupCodes } : {}),
    ...(misc["hasBackupCodes"] === true ? { hasBackupCodes: true } : {}),
  };
}

export async function login(
  email: string,
  password: string,
): Promise<LoginResponse> {
  const answer: IdentityAnswer = await postIdentity(
    "login",
    credentialPayload(email, password),
  );
  const responseData: Record<string, unknown> = answer.data;

  const misc: MiscData = miscDataOf(responseData);

  /*
   * Checked BEFORE the challenge lists below, and the order matters: a user
   * being forced to enrol has NO factors set up, so those lists are empty for
   * them. Without this branch the response would fall through to the success
   * path with an undefined access token, and the sign-in button would simply
   * do nothing.
   */
  if (misc["twoFactorEnrolmentRequired"]) {
    return {
      accessToken: "",
      refreshToken: "",
      refreshTokenExpiresAt: "",
      user: userOf(responseData),
      twoFactorRequired: true,
      twoFactorEnrolmentRequired: true,
      twoFactorAuthId: String(misc["twoFactorAuthId"] || ""),
      twoFactorOtpUrl: String(misc["twoFactorOtpUrl"] || ""),
      ...(misc["mobilePasskeyEnrolment"] === true
        ? { passkeyEnrolmentOffered: true }
        : {}),
    };
  }

  const totpAuthList: Array<TwoFactorMethod> = methodList(misc["totpAuthList"]);
  const webAuthnList: Array<TwoFactorMethod> = methodList(misc["webAuthnList"]);

  if (totpAuthList.length > 0 || webAuthnList.length > 0) {
    const reportedCount: unknown = misc["backupCodeCount"];

    return {
      accessToken: "",
      refreshToken: "",
      refreshTokenExpiresAt: "",
      user: userOf(responseData),
      twoFactorRequired: true,
      totpAuthList,
      webAuthnList,
      backupCodeCount: typeof reportedCount === "number" ? reportedCount : null,
    };
  }

  return await completeSession(answer);
}

/**
 * Answer the challenge with a code from an authenticator app.
 *
 * `twoFactorAuthId` names WHICH enrolment the code belongs to and is not
 * optional: the server drops an undefined predicate rather than matching
 * nothing, so an omitted id stops meaning "this enrolment" and starts meaning
 * "whichever one this account happens to have".
 */
export async function verifyTotpAuth(data: {
  email: string;
  password: string;
  twoFactorAuthId: string;
  code: string;
}): Promise<LoginResponse> {
  const answer: IdentityAnswer = await postIdentity("verify-totp-auth", {
    ...credentialPayload(data.email, data.password),
    code: data.code,
    twoFactorAuthId: data.twoFactorAuthId,
  });

  return await completeSession(answer);
}

/**
 * Sign in with one of the single-use recovery codes, for the day the
 * authenticator app is not available.
 *
 * The code is sent as typed. Hyphens, spacing and case are normalized on the
 * server, so nothing here has to guess at the formatting a password manager
 * pasted in.
 */
export async function verifyBackupCode(data: {
  email: string;
  password: string;
  backupCode: string;
}): Promise<LoginResponse> {
  const answer: IdentityAnswer = await postIdentity("verify-backup-code", {
    ...credentialPayload(data.email, data.password),
    backupCode: data.backupCode,
  });

  return await completeSession(answer);
}

/**
 * Finish a two factor setup an administrator made mandatory, and sign in.
 *
 * The response carries the recovery codes the server minted behind the
 * enrolment -- see `backupCodes` on LoginResponse for why dropping them is the
 * worst thing a caller of this can do.
 */
export async function verifyTotpEnrolment(data: {
  email: string;
  password: string;
  twoFactorAuthId: string;
  code: string;
}): Promise<LoginResponse> {
  const answer: IdentityAnswer = await postIdentity("verify-totp-enrolment", {
    ...credentialPayload(data.email, data.password),
    code: data.code,
    twoFactorAuthId: data.twoFactorAuthId,
  });

  return await completeSession(answer);
}

/**
 * Start setting up a passkey for a setup an administrator made mandatory
 * (#9817, passkeys/enrolment): the server checks the email and password as
 * /login does, keeps a passkey's options for the phone's browser, and
 * answers only the id that page reads them with. Nobody is signed in.
 */
export async function requestPasskeyEnrolment(data: {
  email: string;
  password: string;
}): Promise<string> {
  const answer: IdentityAnswer = await postIdentity(
    "security-key-enrolment-options",
    credentialPayload(data.email, data.password),
    { mobileHandOff: true },
  );

  const handOffId: unknown = (answer.data || {})["handOffId"];

  if (typeof handOffId !== "string" || !handOffId) {
    throw new Error(
      "The server did not start the passkey setup. Please try again.",
    );
  }

  return handOffId;
}

/**
 * Finish that setup with the passkey the phone's browser made, and sign in:
 * the request the web sign-in page sends, the email and password with it.
 * The server saves the passkey for the account the password proves, and the
 * response carries the recovery codes minted behind it - see `backupCodes`
 * on LoginResponse.
 */
export async function verifySecurityKeyEnrolment(data: {
  email: string;
  password: string;
  credential: Record<string, unknown>;
}): Promise<LoginResponse> {
  const answer: IdentityAnswer = await postIdentity(
    "verify-security-key-enrolment",
    {
      ...credentialPayload(data.email, data.password),
      credential: data.credential,
    },
  );

  return await completeSession(answer);
}

/**
 * Mint a fresh set of recovery codes for the user who is ALREADY signed in.
 *
 * An app-API route rather than an identity one, authenticated by the session
 * the login just stored -- which is why it can only be offered after the
 * second step has completed. Offering it during the challenge would mean
 * handing recovery codes to whoever is holding the password, which is exactly
 * what a second factor exists to stop.
 *
 * The returned array is the only copy. It is never persisted here.
 */
export async function generateBackupCodes(): Promise<Array<string>> {
  const serverUrl: string = await getServerUrl();

  const response: AxiosResponse = await apiClient.post(
    `${serverUrl}/api/user-two-factor-backup-code/generate`,
    {},
    { baseURL: "" },
  );

  /*
   * Guarded rather than indexed straight through. An empty body -- a 204, a
   * proxy that dropped it, an adapter that leaves `data` unset -- would
   * otherwise throw a TypeError on the property read, before `codeList` gets
   * to answer "no codes" the way this function's contract says it does. The
   * screen turns an empty array into an error the user can act on; a
   * TypeError it turns into "An unexpected error occurred".
   */
  const body: Record<string, unknown> =
    (response.data as Record<string, unknown> | null | undefined) || {};

  return codeList(body["codes"]);
}

/**
 * Ask the server to email a password reset link.
 *
 * ALWAYS RESOLVES for a well-formed address, whether or not an account exists.
 * That is the server's behaviour and it is deliberate -- an endpoint that
 * answered "no such user" differently would let anybody test whether an
 * address has an account on the instance -- so the screen has to say "if that
 * address has an account, we have sent it a link" rather than "sent" or "not
 * found".
 *
 * The reset itself is finished in a browser, from the link in the mail. This
 * app deliberately does not implement that half: the token in that URL is a
 * credential, and routing it through a deep link into a handset app is a
 * larger surface than the one screen it would save.
 */
export async function requestPasswordReset(email: string): Promise<void> {
  await postIdentity("forgot-password", {
    email: {
      _type: "Email",
      value: email,
    },
  });
}

/**
 * End the session: revoke it at the server, then sign out locally.
 *
 * The two halves are deliberately independent. The revoke is best effort - the
 * handset doing this has very often just lost the network, which is half of why
 * anybody reaches for Sign Out on a phone - while the local sign-out is the
 * part the user pressing the button is actually entitled to, so nothing the
 * server does or fails to do is allowed to stop it.
 *
 * getTokens is read off the static import above. It used to be pulled in with
 * `await import("../storage/keychain")` - the only dynamic import in the app,
 * of the module this file already imports - which throws under Jest
 * (ERR_VM_DYNAMIC_IMPORT_CALLBACK_MISSING_FLAG) and landed straight in the
 * catch, so under test the revoke below was never even built and could not be
 * covered by anything.
 *
 * A renewal in flight is waited for first. It rotates the refresh token, and
 * the tap on Sign out is itself a use of the app that can renew a session
 * about to run out (renewSessionAheadOfExpiry): a revoke that sent the token
 * the renewal replaced would find no session, and leave the renewed one
 * signed in on the server.
 *
 * And no renewal starts after that (issue #8382): renewals are closed before
 * anything is awaited, until the next sign-in stores tokens
 * (closeSessionRenewals). A request that meets a 401 while the revoke is on
 * its way is refused with it rather than renewing the session the revoke
 * names, and nothing is renewed ahead; so the revoke always carries the
 * refresh token the server holds, and nothing a renewal brings back is
 * written after the tokens are cleared.
 *
 * The revoke goes to the server that issued the session, whatever the app
 * is connected to by then: no other can end it, or is to see its token.
 */
export async function logout(): Promise<void> {
  closeSessionRenewals();

  try {
    await waitForSessionRenewal();

    const tokens: StoredTokens | null = await getTokens();

    if (tokens?.refreshToken) {
      await apiClient.post(
        `${tokens.serverUrl}/identity/logout`,
        { refreshToken: tokens.refreshToken },
        { baseURL: "" },
      );
    }
  } catch {
    /*
     * Best effort, as above: a server that could not be told is not a reason
     * to leave the user signed in on the handset.
     */
  }

  /*
   * In a try of its own rather than the `finally` of the one above, because
   * `finally` only guarantees that this RUNS - a rejection out of it still
   * rejects out of logout(). AuthProvider.logout awaits this call before it
   * drops the SSO tokens, the SSO denial set and the authenticated flag, so a
   * storage failure here used to skip all of that and leave the user on the
   * signed-in navigator with no feedback at all. clearTokens drops the
   * in-memory access token before it touches storage, so even the failing case
   * has stopped signing requests as the person who just left.
   */
  try {
    await clearTokens();
  } catch {
    /* There is nothing further to try; the caller finishes the sign-out. */
  }
}
