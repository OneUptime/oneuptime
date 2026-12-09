import { IsBillingEnabled } from "Common/Server/EnvironmentConfig";
import UserService from "Common/Server/Services/UserService";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import FirstAdminSetupToken from "Common/Server/Utils/FirstAdmin/FirstAdminSetupToken";
import logger from "Common/Server/Utils/Logger";
import { JSONObject } from "Common/Types/JSON";

/*
 * A SELF-HOSTED SERVER WAITING FOR ITS FIRST ACCOUNT.
 *
 * A new install has no account, and its sign-in page asked for an email and
 * a password nobody had: the first visitor had to find "Register" themselves
 * (#5229's follow-ups). While a self-hosted server has no user and no
 * project - the state in which the next signup becomes its admin
 * (UserService.isAwaitingFirstAccount):
 *
 *   - opening the sign-in page (/accounts, /accounts/login) sends the browser
 *     to /accounts/register (sendToRegisterBeforeFirstAccount), before any of
 *     the sign-in page is drawn;
 *   - POST /identity/first-account answers { isAwaitingFirstAccount: true },
 *     and the register page says the account it creates becomes the admin
 *     when it was opened with the server's setup link, and where that link
 *     is when it was not (Common/Types/Accounts/FirstAdminSetup, #12837).
 *
 * Only the setup link creates that account, so a server whose sign-up is
 * turned off (DISABLE_SIGNUP, the Admin Dashboard's switch) waits for it
 * too: the person who installed it creates the admin with the link, and
 * nobody else can sign up (isFirstAdminSignUp).
 *
 * OneUptime Cloud (billing on) is never waiting: there every visitor gets the
 * usual pages, and the database is never asked.
 *
 * Once the server has an account it never waits again (an account is not
 * deleted while it belongs to a project, and a server whose users were taken
 * out of the database by hand has projects), so this process stops asking.
 * While it waits, it asks on each sign-in page load: two counts of empty
 * tables.
 */

export interface FirstAccountSources {
  isBillingEnabled: boolean;
  isAwaitingFirstAccount: () => Promise<boolean>;
}

export const FIRST_ACCOUNT_SOURCES: FirstAccountSources = {
  isBillingEnabled: IsBillingEnabled,
  isAwaitingFirstAccount: (): Promise<boolean> => {
    return UserService.isAwaitingFirstAccount();
  },
};

// Where the sign-in page sends a visitor while the server has no account.
export const REGISTER_PAGE_PATH: string = "/accounts/register";

// The paths the Accounts app draws its sign-in page at (Accounts/src/App.tsx).
export const SIGN_IN_PAGE_PATHS: ReadonlyArray<string> = [
  "/accounts",
  "/accounts/login",
];

let hasHadAnAccount: boolean = false;

// For tests: forget that this process has seen an account.
export const forgetFirstAccountForTests: () => void = (): void => {
  hasHadAnAccount = false;
};

/*
 * Whether this server waits for its first account, which its setup link
 * creates. Never throws: a read that fails says no, and the usual pages are
 * drawn.
 */
export const isWaitingForFirstAccount: (
  sources?: FirstAccountSources,
) => Promise<boolean> = async (
  sources: FirstAccountSources = FIRST_ACCOUNT_SOURCES,
): Promise<boolean> => {
  if (sources.isBillingEnabled || hasHadAnAccount) {
    return false;
  }

  try {
    if (!(await sources.isAwaitingFirstAccount())) {
      hasHadAnAccount = true;
      return false;
    }

    return true;
  } catch (err) {
    logger.warn(
      "Could not tell whether this server has an account yet; showing the usual sign-in page.",
    );
    logger.warn(err);
    return false;
  }
};

/*
 * Whether a sign-up that carries `setupToken` is the person who installed
 * this self-hosted server creating its first account, its admin: the
 * server waits for that account, and the token is its setup token. Sign-up
 * being turned off stops every sign-up but this one. Asked of the database
 * each time, never of this process's memory, since it lets a sign-up go on;
 * UserService.createUserOnSignup checks the token again under the
 * election's mutex, and decides.
 */
export const isFirstAdminSignUp: (
  setupToken: string | undefined,
  sources?: FirstAccountSources,
) => Promise<boolean> = async (
  setupToken: string | undefined,
  sources: FirstAccountSources = FIRST_ACCOUNT_SOURCES,
): Promise<boolean> => {
  if (
    sources.isBillingEnabled ||
    !setupToken ||
    !FirstAdminSetupToken.matches(setupToken)
  ) {
    return false;
  }

  return await sources.isAwaitingFirstAccount();
};

/*
 * Whether signing in with Google or Microsoft may create a new account
 * (ProviderSignIn): not while a self-hosted server waits for its first
 * account. That sign-in carries no setup token, and an ordinary account
 * would end the wait for good, so nobody could become the admin. Unlike
 * isWaitingForFirstAccount, a read that fails is not taken as no: it
 * throws, and no account is made.
 */
export const mayProviderSignInCreateAccount: (
  sources?: FirstAccountSources,
) => Promise<boolean> = async (
  sources: FirstAccountSources = FIRST_ACCOUNT_SOURCES,
): Promise<boolean> => {
  if (sources.isBillingEnabled) {
    return true;
  }

  return !(await sources.isAwaitingFirstAccount());
};

// A path without its trailing slashes ("/accounts/login/" is "/accounts/login").
const withoutTrailingSlashes: (path: string) => string = (
  path: string,
): string => {
  let end: number = path.length;

  while (end > 1 && path[end - 1] === "/") {
    end--;
  }

  return path.slice(0, end);
};

export const isSignInPagePath: (path: string) => boolean = (
  path: string,
): boolean => {
  return SIGN_IN_PAGE_PATHS.includes(withoutTrailingSlashes(path));
};

/*
 * The Accounts app's index page hook (Frontend/Index.ts): on the sign-in
 * page of a server waiting for its first account, a redirect to the register
 * page, with the query the visitor came with. Never stored, so the sign-in
 * page comes back once the account exists.
 */
export const sendToRegisterBeforeFirstAccount: (
  req: ExpressRequest,
  res: ExpressResponse,
  sources?: FirstAccountSources,
) => Promise<JSONObject> = async (
  req: ExpressRequest,
  res: ExpressResponse,
  sources: FirstAccountSources = FIRST_ACCOUNT_SOURCES,
): Promise<JSONObject> => {
  if (
    !isSignInPagePath(req.path) ||
    !(await isWaitingForFirstAccount(sources))
  ) {
    return {};
  }

  const queryAt: number = req.originalUrl.indexOf("?");
  const query: string = queryAt === -1 ? "" : req.originalUrl.slice(queryAt);

  res.setHeader("Cache-Control", "no-store");
  res.redirect(302, `${REGISTER_PAGE_PATH}${query}`);

  return {};
};
