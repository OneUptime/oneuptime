import Protocol from "Common/Types/API/Protocol";
import URL from "Common/Types/API/URL";
import { getPasswordValidationError } from "Common/Types/Password";

type GetEnvFunction = (key: string) => string;

export const env: GetEnvFunction = (key: string): string => {
  return (process.env[key] as string) || "";
};

export const HOST: string = env("HOST") || "localhost";

export const HTTP_PROTOCOL: Protocol =
  env("HTTP_PROTOCOL") === "https" ? Protocol.HTTPS : Protocol.HTTP;

export const BASE_URL: URL = URL.fromString(`${HTTP_PROTOCOL}${HOST}`);

export const IS_USER_REGISTERED: boolean =
  env("E2E_TEST_IS_USER_REGISTERED") === "true";
export const REGISTERED_USER_EMAIL: string =
  env("E2E_TEST_REGISTERED_USER_EMAIL") || "";
export const REGISTERED_USER_PASSWORD: string =
  env("E2E_TEST_REGISTERED_USER_PASSWORD") || "";

/*
 * Every spec that signs a brand new account up shares this passphrase, so a
 * change to the signup password policy has one place to land instead of one
 * per spec.
 */
export const E2E_SIGNUP_PASSWORD: string = "violet river lantern";

/*
 * Checked here against the very function the register form validates with,
 * because a password the policy rejects does not fail visibly: the form blocks
 * submission, no request reaches /identity/signup, the SPA never navigates, and
 * every spec that calls registerAndCreateProject sits on waitForURL until its
 * timeout. Refusing to load is the difference between one readable message and
 * a suite that burns its whole budget on hangs. The message never contains the
 * password itself.
 */
const signupPasswordError: string | null =
  getPasswordValidationError(E2E_SIGNUP_PASSWORD);

if (signupPasswordError) {
  throw new Error(
    `E2E_SIGNUP_PASSWORD does not satisfy the signup password policy: ${signupPasswordError}`,
  );
}

export const IS_BILLING_ENABLED: boolean = env("BILLING_ENABLED") === "true";

export const STATUS_PAGE_URL: URL | null = env("E2E_TEST_STATUS_PAGE_URL")
  ? URL.fromString(env("E2E_TEST_STATUS_PAGE_URL"))
  : null;

/*
 * The setup token of the stack under test (ONEUPTIME_SETUP_TOKEN, #12837).
 * Only a sign-up that holds it creates a new self-hosted server's first
 * account, its admin, and such a server's register page draws its form only
 * when opened with it (?setup=). Every sign-up these suites make carries it,
 * so on a fresh stack whichever spec signs up first creates that account, as
 * the first sign-up always did; a server that has an account ignores it.
 * Empty when the stack has no token of its own, or only config.example.env's
 * placeholder, which a server never takes as its token.
 */
export const SETUP_TOKEN: string = ((): string => {
  const token: string = env("ONEUPTIME_SETUP_TOKEN").trim();

  if (!token || token === "secret" || token.includes("please-change-this")) {
    return "";
  }

  return token;
})();

// The register page of the stack under test, with its setup token.
export const registerUrl: () => URL = (): URL => {
  const url: URL = URL.fromString(BASE_URL.toString()).addRoute(
    "/accounts/register",
  );

  return SETUP_TOKEN ? url.addQueryParam("setup", SETUP_TOKEN, true) : url;
};

// What a sign-up sends beside the account: the stack's setup token.
export const setupTokenMiscData: () => { setupToken?: string } = (): {
  setupToken?: string;
} => {
  return SETUP_TOKEN ? { setupToken: SETUP_TOKEN } : {};
};
