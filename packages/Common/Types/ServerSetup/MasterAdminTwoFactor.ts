import { translationKey } from "../Translator";

/*
 * TWO-FACTOR AUTHENTICATION FOR MASTER ADMINS (#12782).
 *
 * A master admin can change every setting of the server - SMTP, single
 * sign-on, sign-ups, probes - and manage every project and user, and a
 * server that serves status pages and takes telemetry is often open to the
 * internet: a master admin who signs in with a password alone is its
 * weakest point. The setup checklist's MasterAdminTwoFactor check is done
 * once every master admin who signs in with a password has two-factor
 * authentication on (User.enableTwoFactorAuth, what sign-in asks for), and
 * names the others by email; the Health page and npm run doctor name them
 * too (InstallationHealth's MasterAdminWithoutTwoFactor).
 *
 * Left out: an account whose password OneUptime generated when a provider
 * or SCIM made it (User.isPasswordGenerated), which signs in through
 * single sign-on, where the identity provider asks for the second factor,
 * and a blocked account, which does not sign in. Master admins never sign
 * in with Google or Microsoft, and the server's own SSO requirement exempts
 * them, so every other master admin signs in with a password.
 */

// Where each of them turns it on: their own profile, in the Dashboard.
export const MASTER_ADMIN_TWO_FACTOR_PROFILE_PATH: string =
  "/dashboard/user-profile/two-factor-auth";

// How many of them the check names at most: master admins are few.
export const MASTER_ADMINS_NAMED_LIMIT: number = 50;

// An email is at most this long (User.email).
const EMAIL_LIMIT: number = 100;

// The setup checklist's row: who has it off, by email.
export const SERVER_SETUP_MASTER_ADMINS_WITHOUT_TWO_FACTOR_WORDS: string =
  translationKey("Without it: {{emails}}.");

// How many master admins, in the reader's language.
export const INSTALLATION_HEALTH_MASTER_ADMINS: Readonly<{
  one: string;
  other: string;
}> = {
  one: translationKey("{{count}} master admin"),
  other: translationKey("{{count}} master admins"),
};

/*
 * The emails of the master admins without it, as a check row carries them:
 * strings, trimmed, each once, at most MASTER_ADMINS_NAMED_LIMIT. None
 * where the row carries none.
 */
export function readMasterAdminEmails(value: unknown): Array<string> {
  if (!Array.isArray(value)) {
    return [];
  }

  const emails: Array<string> = [];

  for (const item of value) {
    const email: string = typeof item === "string" ? item.trim() : "";

    if (
      email &&
      email.length <= EMAIL_LIMIT &&
      !emails.includes(email) &&
      emails.length < MASTER_ADMINS_NAMED_LIMIT
    ) {
      emails.push(email);
    }
  }

  return emails;
}
