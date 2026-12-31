import React, { createContext } from "react";
import type { LoginResponse, TwoFactorMethod } from "../api/auth";
import type { SessionEndReason } from "../auth/sessionEnded";
import type { PasskeySignInOptions } from "../passkeys/signIn";
import type {
  PasskeyEnrolmentOptions,
  PasskeyEnrolmentOutcome,
} from "../passkeys/enrol";

/**
 * A password step that succeeded and is waiting on a second factor.
 *
 * IT HOLDS THE PASSWORD, and that is why it lives here rather than in
 * navigation params. Every identity verify route re-submits the email and
 * password -- there is no session until the second step completes, so there is
 * nothing else to authenticate them with -- and React Navigation params are
 * serialized into navigation state, which is persisted, restored and logged by
 * developer tooling. This object is in memory, is never written to storage,
 * and is dropped the moment the login finishes or is abandoned.
 */
export interface PendingTwoFactor {
  email: string;
  password: string;

  /* The factors the challenge screen can offer. */
  totpAuthList: Array<TwoFactorMethod>;
  webAuthnList: Array<TwoFactorMethod>;

  /*
   * Unused recovery codes, or null for "the server did not say". Null is not
   * zero: zero is what makes the app tell the user they have no way in.
   */
  backupCodeCount: number | null;

  /* Set instead of the lists when the account is being forced to enrol. */
  enrolment?: {
    twoFactorAuthId: string;
    twoFactorOtpUrl: string;
    /*
     * Whether a passkey is offered beside the authenticator app (#9817):
     * the server offers one, it is reached over HTTPS, and this phone's
     * browser makes passkeys (passkeys/enrolment). Decided once, at the
     * password step, where the server's address is at hand.
     */
    canEnrolPasskey: boolean;
  };
}

export interface AuthContextValue {
  isAuthenticated: boolean;
  isLoading: boolean;
  needsServerUrl: boolean;
  user: LoginResponse["user"] | null;
  login: (email: string, password: string) => Promise<LoginResponse>;
  /*
   * Sign in with a passkey, in the phone's browser. `keepsPendingSignIn`:
   * started from a password's second step (#9817), whose challenge stays
   * until the passkey has signed the person in - so a canceled passkey
   * leaves them on the challenge they were on.
   */
  loginWithPasskey: (
    options: PasskeySignInOptions & { keepsPendingSignIn?: boolean },
  ) => Promise<LoginResponse | null>;
  logout: () => Promise<void>;
  setNeedsServerUrl: (value: boolean) => void;
  setIsAuthenticated: (value: boolean) => void;

  /*
   * Why the server ended the last session, when it said why: its length or
   * its idle timeout (auth/sessionEnded, issue #8381). The sign-in screen
   * says it above the form. Null after any other end - a sign-out, a
   * session signed out elsewhere - and from the next sign-in on.
   */
  sessionEndReason: SessionEndReason | null;

  /*
   * How many changes made offline still waited when the server ended the last
   * session, and were lost with it. The sign-in screen says that too, until
   * the next sign-in.
   */
  unsentChanges: number;

  /* The challenge in flight, or null when there is not one. */
  pendingTwoFactor: PendingTwoFactor | null;

  /*
   * Recovery codes waiting to be shown exactly once, in plaintext.
   *
   * Here rather than in navigation params for the same reason the password is:
   * these are sign-in credentials, and navigation params are serialized into
   * navigation state that tooling reads and persists. In memory, dropped the
   * moment the user acknowledges them.
   */
  pendingBackupCodes: Array<string> | null;

  /* Hand a freshly minted set to the screen that will display it. */
  showBackupCodes: (codes: Array<string>) => void;

  /*
   * The id of a user whose sign-in is finished but held for one more screen.
   * `user` is deliberately still null at that point -- publishing it is what
   * swaps the navigator -- so the held screens read the id from here.
   */
  pendingLoginUserId: string | null;

  /* Abandon it -- "sign in as a different user" from a challenge screen. */
  cancelTwoFactor: () => void;

  verifyTotpAuth: (data: {
    twoFactorAuthId: string;
    code: string;
  }) => Promise<LoginResponse>;
  verifyBackupCode: (data: { backupCode: string }) => Promise<LoginResponse>;
  verifyTotpEnrolment: (data: { code: string }) => Promise<LoginResponse>;

  /*
   * Finish that setup with a passkey instead (#9817, passkeys/enrol): in the
   * phone's browser, then saved with the password the challenge holds. On
   * "enrolled" the session is stored and the second step settled as the
   * authenticator app's is; "unsupported" means this browser cannot make
   * one, and the authenticator app is the way.
   */
  enrolPasskey: (
    options: PasskeyEnrolmentOptions,
  ) => Promise<PasskeyEnrolmentOutcome>;

  /*
   * Finish a login that was held back for one more screen -- the codes the
   * enrolment minted, or the offer to mint some. Kept separate from the verify
   * calls because the SESSION already exists by then: the tokens are stored
   * and the server considers the user signed in. All this does is let the app
   * navigate, which is what must not happen while a set of show-once codes is
   * still on screen.
   */
  completePendingLogin: () => void;
}

export const AuthContext: React.Context<AuthContextValue | undefined> =
  createContext<AuthContextValue | undefined>(undefined);
