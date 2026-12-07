import crypto from "crypto";
import DatabaseConfig from "../../DatabaseConfig";
import { isShippedSecretValue } from "../../EnvironmentConfig";
import TokenSigningKey from "../TokenSigningKey";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import BadDataException from "../../../Types/Exception/BadDataException";
import {
  FIRST_ADMIN_SETUP_MESSAGES,
  SETUP_TOKEN_MAX_LENGTH,
  SETUP_TOKEN_QUERY_PARAM,
} from "../../../Types/Accounts/FirstAdminSetup";

/*
 * THE SETUP TOKEN OF A SELF-HOSTED SERVER (#12837,
 * Common/Types/Accounts/FirstAdminSetup).
 *
 * The sign-up that creates a self-hosted server's first account, its admin,
 * has to carry this token (UserService.createUserOnSignup). Only the person
 * installing the server sees it:
 *
 *   - ONEUPTIME_SETUP_TOKEN, when it is set to a value of the server's own:
 *     npm start gives config.env one (Scripts/Install/ReplacePlaceholderSecrets)
 *     and prints the link that holds it (Tests/Scripts/status-check.sh), and
 *     the Helm chart keeps one in `<release>-secrets` (setup-token). A value
 *     this repository ships ("please-change-this-...") is never one: it is
 *     public;
 *   - otherwise a token of the installation's own, derived from the key it
 *     signs its tokens with (TokenSigningKey.deriveKey): the same in every
 *     app and worker process, and across restarts, with nothing stored. The
 *     server's log has its link (FirstAdminFromConfiguration).
 *
 * The token is only ever asked for while the server waits for its first
 * account. Once an account exists it opens nothing, so there is nothing to
 * delete: a link that holds it creates an ordinary account, like any other
 * sign-up.
 */

export const SETUP_TOKEN_SETTING: string = "ONEUPTIME_SETUP_TOKEN";

// What the installation's own token is derived for, and nothing else.
const DERIVED_SETUP_TOKEN_LABEL: string = "oneuptime-first-admin-setup-token";

// 128 bits, written as 32 lowercase hex characters.
const DERIVED_SETUP_TOKEN_BYTES: number = 16;

export default class FirstAdminSetupToken {
  /*
   * ONEUPTIME_SETUP_TOKEN without the whitespace around it, or null when it
   * is unset, blank, a value this repository ships, or longer than any
   * sign-up could send. Read per call, as the tests set it.
   */
  public static getConfiguredToken(): string | null {
    const value: string | undefined = process.env[SETUP_TOKEN_SETTING];

    if (typeof value !== "string" || isShippedSecretValue(value)) {
      return null;
    }

    const token: string = value.trim();

    if (token.length > SETUP_TOKEN_MAX_LENGTH) {
      return null;
    }

    return token;
  }

  /*
   * Whether this process knows the token the server takes. Every app and
   * worker process does: it loads the installation's key before it serves
   * a request (App/Index.ts). A process that has not (the migrate Job, a
   * script) knows it only when ONEUPTIME_SETUP_TOKEN is set, and must not
   * print a link that would not work.
   */
  public static isKnown(): boolean {
    return (
      FirstAdminSetupToken.getConfiguredToken() !== null ||
      TokenSigningKey.isEncryptionSecretUsed() ||
      TokenSigningKey.isInstallationKeyLoaded()
    );
  }

  // The token the server takes now.
  public static getToken(): string {
    return (
      FirstAdminSetupToken.getConfiguredToken() ||
      TokenSigningKey.deriveKey(DERIVED_SETUP_TOKEN_LABEL)
        .subarray(0, DERIVED_SETUP_TOKEN_BYTES)
        .toString("hex")
    );
  }

  /*
   * Whether `candidate` is the server's setup token. Compared in constant
   * time, as digests of equal length, so the answer's timing says nothing of
   * how much of a guess was right.
   */
  public static matches(candidate: string | null | undefined): boolean {
    if (typeof candidate !== "string") {
      return false;
    }

    const given: string = candidate.trim();

    if (!given || given.length > SETUP_TOKEN_MAX_LENGTH) {
      return false;
    }

    return crypto.timingSafeEqual(
      crypto.createHash("sha256").update(given).digest(),
      crypto
        .createHash("sha256")
        .update(FirstAdminSetupToken.getToken())
        .digest(),
    );
  }

  /*
   * Refuses a sign-up that would create the first account without the
   * server's setup token: one without a token, and one with a wrong one,
   * each told what to do.
   */
  public static assertMatches(candidate: string | null | undefined): void {
    if (typeof candidate !== "string" || !candidate.trim()) {
      throw new BadDataException(FIRST_ADMIN_SETUP_MESSAGES.setupTokenMissing);
    }

    if (!FirstAdminSetupToken.matches(candidate)) {
      throw new BadDataException(FIRST_ADMIN_SETUP_MESSAGES.setupTokenWrong);
    }
  }

  /*
   * The link that creates the first account: the register page at the
   * server's own address, with the token. Null in a process that does not
   * know the token (isKnown).
   */
  public static async getSetupLink(): Promise<URL | null> {
    if (!FirstAdminSetupToken.isKnown()) {
      return null;
    }

    const accountsUrl: URL = await DatabaseConfig.getAccountsUrl();

    return URL.fromURL(accountsUrl)
      .addRoute(new Route("/register"))
      .addQueryParam(
        SETUP_TOKEN_QUERY_PARAM,
        FirstAdminSetupToken.getToken(),
        true,
      );
  }
}
