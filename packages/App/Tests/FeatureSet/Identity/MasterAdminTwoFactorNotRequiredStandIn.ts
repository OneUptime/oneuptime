/*
 * MasterAdminTwoFactorRequirement (Common/Server/Utils/
 * MasterAdminTwoFactorRequirement) as a server that does not require
 * two-factor authentication of every master admin (#13125): a sign-in asks
 * for a second step exactly when the account's own two-factor
 * authentication is on, as before the switch existed.
 *
 * A sign-in with a password or a sign-in link, and a sign-up that would sign
 * its new account in, ask it whether a second step is required, and for a
 * master admin whose own is off the real one reads GlobalConfig, which the
 * suites about something else have no database for. They stand it in with
 * this:
 *
 *   jest.mock("Common/Server/Utils/MasterAdminTwoFactorRequirement", () => {
 *     return (
 *       jest.requireActual(
 *         "./MasterAdminTwoFactorNotRequiredStandIn",
 *       ) as typeof import("./MasterAdminTwoFactorNotRequiredStandIn")
 *     ).masterAdminTwoFactorNotRequired();
 *   });
 *
 * SignInMatrixSsoAndTwoFactor.test.ts, MagicLinkLogin.test.ts and
 * TotpLoginVerification.test.ts drive the real one, with the server
 * requiring it and not.
 */

// What the rule reads of an account.
interface Account {
  enableTwoFactorAuth?: boolean | undefined;
}

export interface MasterAdminTwoFactorRequirementModule {
  __esModule: true;
  default: {
    isRequiredAsMasterAdmin: () => Promise<boolean>;
    isRequiredOf: (account: Account) => Promise<boolean>;
    turnOnForAccountSignedInWithIt: () => Promise<void>;
    endSessionsOfMasterAdminsWithoutIt: () => Promise<number>;
    endSessionsOfNewMasterAdminsWithoutIt: () => Promise<void>;
  };
}

export const masterAdminTwoFactorNotRequired: () => MasterAdminTwoFactorRequirementModule =
  (): MasterAdminTwoFactorRequirementModule => {
    return {
      __esModule: true,
      default: {
        isRequiredAsMasterAdmin: (): Promise<boolean> => {
          return Promise.resolve(false);
        },
        isRequiredOf: (account: Account): Promise<boolean> => {
          return Promise.resolve(account.enableTwoFactorAuth === true);
        },
        turnOnForAccountSignedInWithIt: (): Promise<void> => {
          return Promise.resolve();
        },
        endSessionsOfMasterAdminsWithoutIt: (): Promise<number> => {
          return Promise.resolve(0);
        },
        endSessionsOfNewMasterAdminsWithoutIt: (): Promise<void> => {
          return Promise.resolve();
        },
      },
    };
  };
