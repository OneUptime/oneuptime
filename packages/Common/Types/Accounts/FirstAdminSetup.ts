import { JSONObject } from "../JSON";

/*
 * THE FIRST ADMIN ACCOUNT OF A SELF-HOSTED SERVER (#12837, #1358).
 *
 * A new self-hosted server makes its master admin out of its first account
 * (UserService.createUserOnSignup). It used to make it out of whoever signed
 * up first, and the server is public from its first start: whoever reached
 * it before the person installing it could become its admin, and own it.
 * Now only the person installing it can create that account:
 *
 *   - with the server's setup token, which only the install shows. npm start
 *     prints the sign-up link that holds it, helm install says how to read
 *     it from the chart's Secret, and the server's log has the link too
 *     (Common/Server/Utils/FirstAdmin). The register page reads the token
 *     from the link (/accounts/register?setup=...) and sends it with the
 *     sign-up, in its miscDataProps;
 *   - or from the server's own configuration, with no browser at all:
 *     ONEUPTIME_FIRST_ADMIN_EMAIL and ONEUPTIME_FIRST_ADMIN_PASSWORD
 *     (firstAdmin in the Helm chart).
 *
 * While the server waits for its first account, a sign-up without the
 * token, or with a wrong one, is refused and creates no account at all: an
 * ordinary account would end the wait for good, and nobody could become the
 * admin. Signing up with Google or Microsoft creates none then either. Once
 * the server has an account the token is not asked for, and a sign-up that
 * carries it is an ordinary one. OneUptime Cloud never asks for it.
 *
 * This module is what the Identity service and the Accounts page share.
 * React-free and server-free.
 */

// The register page's query parameter that holds the setup token.
export const SETUP_TOKEN_QUERY_PARAM: string = "setup";

// Where the sign-up sends the setup token, in its miscDataProps.
export const SETUP_TOKEN_MISC_DATA_KEY: string = "setupToken";

/*
 * Longer than any token OneUptime makes or a person would set: a value past
 * it is no token, and is not compared.
 */
export const SETUP_TOKEN_MAX_LENGTH: number = 512;

/*
 * What a sign-up is told when it cannot create the first account. Neither
 * says what the token is, nor how close a guess came.
 */
export const FIRST_ADMIN_SETUP_MESSAGES: {
  setupTokenMissing: string;
  setupTokenWrong: string;
} = {
  setupTokenMissing:
    "This OneUptime server has no accounts yet, and only the person who installed it can create the first one, which becomes its admin. Open the sign-up link the install printed: it holds the server's setup token.",
  setupTokenWrong:
    "This sign-up link does not hold this server's setup token, so no account was created. Open the link the install printed, or print it again on the server: npm run status-check on Docker Compose, helm status on Kubernetes.",
};

/*
 * Google's or Microsoft's sign-in, on a server that has no account yet: it
 * carries no setup token, so it creates no account until the admin's
 * exists.
 */
export const getFirstAdminProviderSignInMessage: (
  providerName: string,
) => string = (providerName: string): string => {
  return `This OneUptime server has no accounts yet, and only the person who installed it can create the first one, which becomes its admin, with the sign-up link the install printed. Once that account exists, you can sign up with ${providerName}.`;
};

/*
 * The setup token a sign-up's miscDataProps carry, without the whitespace
 * around it, or undefined when there is none that could be one.
 */
export const readSetupToken: (
  miscDataProps: JSONObject | null | undefined,
) => string | undefined = (
  miscDataProps: JSONObject | null | undefined,
): string | undefined => {
  const value: unknown = miscDataProps?.[SETUP_TOKEN_MISC_DATA_KEY];

  if (typeof value !== "string") {
    return undefined;
  }

  const token: string = value.trim();

  if (!token || token.length > SETUP_TOKEN_MAX_LENGTH) {
    return undefined;
  }

  return token;
};
