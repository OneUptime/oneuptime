/*
 * TWO-FACTOR AUTHENTICATION REQUIRED OF EVERY MASTER ADMIN (#13125).
 *
 * A master admin can change every setting of the server and manage every
 * project and user, so one stolen password is enough to take it over
 * (OneUptime Health's master-admin-without-2fa). Require Two-Factor
 * Authentication for Master Admins (GlobalConfig.
 * requireTwoFactorAuthForMasterAdmins, Admin Dashboard > Settings >
 * Authentication), off until a master admin turns it on, makes a second
 * step a condition of signing in as one, as a master admin's Require Two
 * Factor Auth does for one user (UserService.setTwoFactorAuthRequired): a
 * sign-in with a password or an emailed link asks for the account's second
 * step, and an account with none set up sets one up before it is let in
 * (Types/Accounts/SecondStepEnrolment), on the sign-in page or in the
 * mobile app. Once a second step has signed such an account in, its own
 * two-factor authentication is on, as if they had turned it on themselves.
 *
 * Worked out from the account as it is at each sign-in, never written onto
 * accounts when the switch is turned on, so it covers whoever is a master
 * admin when they sign in: one made master admin after it was turned on,
 * and the first admin of a new server. Accounts that single sign-on made,
 * with a password OneUptime generated and gave nobody
 * (User.isPasswordGenerated), are left out, as the Health finding leaves
 * them out: their identity provider asks for the second factor. Only a
 * sign-in with an emailed link, which no provider has a part in, asks them
 * for a second step too (#17810). Single sign-on, a passkey, and Sign in
 * with Google or Microsoft (which master admins cannot use) are not asked,
 * as they are not for one user.
 */

// What the rule reads of an account: the columns of User of these names.
export interface TwoFactorRequirementAccount {
  enableTwoFactorAuth?: boolean | undefined;
  isMasterAdmin?: boolean | undefined;
  isPasswordGenerated?: boolean | undefined;
}

/*
 * Whether the switch covers this account while it is on: a master admin
 * whose password is their own.
 */
export const isCoveredByMasterAdminTwoFactorRequirement: (
  account: TwoFactorRequirementAccount,
) => boolean = (account: TwoFactorRequirementAccount): boolean => {
  return account.isMasterAdmin === true && account.isPasswordGenerated !== true;
};

/*
 * Refused while the switch covers the account, when its person turns their
 * own two-factor authentication off: it would stay required at their next
 * sign-in all the same.
 */
export const MASTER_ADMIN_TWO_FACTOR_STAYS_ON_MESSAGE: string =
  "This server requires two-factor authentication of every master admin, so it stays on for your account. A master admin can stop requiring it in the Admin Dashboard, under Settings > Authentication.";

/*
 * Refused while the switch covers the account, when a master admin stops
 * requiring two-factor authentication of it (Admin Dashboard > Users).
 */
export const MASTER_ADMIN_TWO_FACTOR_STAYS_REQUIRED_MESSAGE: string =
  "This server requires two-factor authentication of every master admin, so it stays required of this account. Stop requiring it of every master admin in the Admin Dashboard, under Settings > Authentication, first.";

/*
 * The sign-up answer's miscData field, true when the account it made or
 * claimed is required to use two-factor authentication: it is not signed
 * in, and the sign-up page sends its person to sign in, where they set up
 * their second step (Types/Accounts/SecondStepEnrolment). The first admin
 * of a server that requires it of master admins, or an invited account
 * made a master admin, or required to use it, before it was claimed.
 */
export const SIGN_UP_TWO_FACTOR_REQUIRED_FIELD: string =
  "twoFactorAuthRequired";
