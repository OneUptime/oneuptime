import DatabaseConfig from "../../DatabaseConfig";
import { IsBillingEnabled } from "../../EnvironmentConfig";
import UserService from "../../Services/UserService";
import logger from "../Logger";
import FirstAdminSetupToken, {
  SETUP_TOKEN_SETTING,
} from "./FirstAdminSetupToken";
import User from "../../../Models/DatabaseModels/User";
import URL from "../../../Types/API/URL";
import Email from "../../../Types/Email";
import HashedString from "../../../Types/HashedString";
import Name from "../../../Types/Name";
import { getPasswordValidationError } from "../../../Types/Password";

/*
 * THE FIRST ADMIN ACCOUNT, FROM THE SERVER'S CONFIGURATION (#1358, #12837).
 *
 * A self-hosted server waiting for its first account, its admin, gets it in
 * one of two ways (Common/Types/Accounts/FirstAdminSetup):
 *
 *   - from its configuration, with no browser: ONEUPTIME_FIRST_ADMIN_EMAIL
 *     and ONEUPTIME_FIRST_ADMIN_PASSWORD (ONEUPTIME_FIRST_ADMIN_NAME too, if
 *     you like) in config.env, or firstAdmin in the Helm chart, whose password
 *     comes from a Secret of your own. The server creates the account as it
 *     starts (the CreateFirstAdminFromConfiguration startup migration, which
 *     the migrate Job runs on Kubernetes and every app and worker runs as it
 *     starts), through the same election a sign-up runs
 *     (UserService.createFirstAdmin);
 *   - otherwise with the server's setup link, which this writes to the
 *     server's log at every start while the server waits: the line starts
 *     with "Create the admin account at".
 *
 * Once the server has an account, this does nothing, whatever is set: the
 * settings are read only to create the first account, and a password changed
 * in OneUptime is never set back. OneUptime Cloud never has a first account.
 */

export const FIRST_ADMIN_EMAIL_SETTING: string = "ONEUPTIME_FIRST_ADMIN_EMAIL";
export const FIRST_ADMIN_PASSWORD_SETTING: string =
  "ONEUPTIME_FIRST_ADMIN_PASSWORD";
export const FIRST_ADMIN_NAME_SETTING: string = "ONEUPTIME_FIRST_ADMIN_NAME";

// The admin's name when ONEUPTIME_FIRST_ADMIN_NAME is not set.
export const DEFAULT_FIRST_ADMIN_NAME: string = "Admin";

// What one start did about the first account.
export enum FirstAdminOutcome {
  // OneUptime Cloud: there is no first account.
  NotSelfHosted = "NotSelfHosted",
  // The server has an account already: nothing to do.
  HasAccount = "HasAccount",
  // The account was created from the configuration.
  Created = "Created",
  // Nothing is configured: the setup link was written to the log.
  NotConfigured = "NotConfigured",
  // The configuration cannot create it: what is wrong, and the setup link.
  NotCreated = "NotCreated",
}

export interface FirstAdminConfiguration {
  email: string;
  password: string;
  name: string;
}

// What the configuration says, or why it cannot create the account.
export type FirstAdminConfigurationRead =
  | { isSet: false }
  | { isSet: true; configuration: FirstAdminConfiguration }
  | { isSet: true; problem: string };

// A setting's value without the whitespace around it, or "" when unset.
const readSetting: (name: string) => string = (name: string): string => {
  const value: string | undefined = process.env[name];

  return typeof value === "string" ? value.trim() : "";
};

export default class FirstAdminFromConfiguration {
  /*
   * The first admin's email, password and name from the server's
   * configuration, read per call. Never names the password in a problem.
   */
  public static readConfiguration(): FirstAdminConfigurationRead {
    const email: string = readSetting(FIRST_ADMIN_EMAIL_SETTING).toLowerCase();
    // A password is taken as it was set: its spaces may be part of it.
    const password: string = process.env[FIRST_ADMIN_PASSWORD_SETTING] || "";
    const name: string =
      readSetting(FIRST_ADMIN_NAME_SETTING) || DEFAULT_FIRST_ADMIN_NAME;

    if (!email && !password) {
      return { isSet: false };
    }

    if (!email) {
      return {
        isSet: true,
        problem: `${FIRST_ADMIN_PASSWORD_SETTING} is set, but ${FIRST_ADMIN_EMAIL_SETTING} is not, so OneUptime did not create the admin account. Set ${FIRST_ADMIN_EMAIL_SETTING} to the admin's email address too, and restart OneUptime.`,
      };
    }

    if (!Email.isValid(email)) {
      return {
        isSet: true,
        problem: `${FIRST_ADMIN_EMAIL_SETTING} is not an email address, so OneUptime did not create the admin account. Set it to the admin's email address, and restart OneUptime.`,
      };
    }

    if (!password) {
      return {
        isSet: true,
        problem: `${FIRST_ADMIN_EMAIL_SETTING} is set, but ${FIRST_ADMIN_PASSWORD_SETTING} is not, so OneUptime did not create the admin account. Set ${FIRST_ADMIN_PASSWORD_SETTING} to the admin's password too, and restart OneUptime.`,
      };
    }

    const passwordProblem: string | null = getPasswordValidationError(password);

    if (passwordProblem) {
      return {
        isSet: true,
        problem: `${FIRST_ADMIN_PASSWORD_SETTING} does not meet OneUptime's password rule, so OneUptime did not create the admin account: ${passwordProblem} Change it, and restart OneUptime.`,
      };
    }

    return {
      isSet: true,
      configuration: { email: email, password: password, name: name },
    };
  }

  /*
   * What a start does about the first account (see above). Throws only when
   * the database cannot be read; a configuration that cannot create the
   * account is said in the log, with the setup link.
   */
  public static async run(): Promise<FirstAdminOutcome> {
    if (IsBillingEnabled) {
      return FirstAdminOutcome.NotSelfHosted;
    }

    if (!(await UserService.isAwaitingFirstAccount())) {
      return FirstAdminOutcome.HasAccount;
    }

    const read: FirstAdminConfigurationRead =
      FirstAdminFromConfiguration.readConfiguration();

    if (!read.isSet) {
      await FirstAdminFromConfiguration.logSetupLink();
      return FirstAdminOutcome.NotConfigured;
    }

    if ("problem" in read) {
      logger.error(read.problem);
      await FirstAdminFromConfiguration.logSetupLink();
      return FirstAdminOutcome.NotCreated;
    }

    const user: User = new User();
    user.email = new Email(read.configuration.email);
    user.name = new Name(read.configuration.name);
    user.password = new HashedString(read.configuration.password);

    let created: User | null;

    try {
      created = await UserService.createFirstAdmin({ user: user });
    } catch (err) {
      logger.error(
        `OneUptime could not create the admin account ${read.configuration.email} from ${FIRST_ADMIN_EMAIL_SETTING}. It tries again at its next start.`,
      );
      logger.error(err);
      await FirstAdminFromConfiguration.logSetupLink();
      return FirstAdminOutcome.NotCreated;
    }

    // Another start created the first account meanwhile.
    if (!created) {
      return FirstAdminOutcome.HasAccount;
    }

    const accountsUrl: URL = await DatabaseConfig.getAccountsUrl();

    logger.info(
      `Created the admin account ${read.configuration.email} from ${FIRST_ADMIN_EMAIL_SETTING}. Sign in at ${accountsUrl.toString()} with the password in ${FIRST_ADMIN_PASSWORD_SETTING}.`,
    );

    return FirstAdminOutcome.Created;
  }

  /*
   * Writes the setup link to the log, for the person installing the server,
   * who can read it there. Not in a process that does not know the setup
   * token (FirstAdminSetupToken.isKnown): the app and workers write it.
   */
  public static async logSetupLink(): Promise<void> {
    const link: URL | null = await FirstAdminSetupToken.getSetupLink();

    if (!link) {
      logger.debug(
        `This process does not know the server's setup token (${SETUP_TOKEN_SETTING} is not set), so the app writes the setup link to its log instead.`,
      );
      return;
    }

    logger.info(
      `Create the admin account at ${link.toString()} - this OneUptime server has no accounts yet, and only a link that holds its setup token can create the first one, which becomes its admin.`,
    );
  }
}
