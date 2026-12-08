import { ModelSwitchConfirmation } from "Common/UI/Components/ModelSwitch/ModelSwitchRow";

/*
 * What Settings > Authentication's switches are called, kept free of React
 * so App/Tests can read them (see Index.tsx for the switches themselves).
 *
 * The Sign Up, Sign-In Links, Two-Factor Authentication for Master Admins,
 * Project Creation and Invite Suggestions cards read the page's own locale
 * keys, pages.settings.authentication.*. Require
 * SSO to Sign In lives on Settings > Single Sign-On now, beside the
 * providers it depends on (../SSO/SsoSettingsCopy).
 */

// The switches' data-testids.
export const SIGN_UP_SWITCH_TEST_ID: string = "admin-sign-up-switch";
export const PROJECT_CREATION_SWITCH_TEST_ID: string =
  "admin-project-creation-switch";
export const MAGIC_LINK_SWITCH_TEST_ID: string = "admin-magic-link-switch";
// The line under Sign Up while the server requires SSO.
export const SIGN_UP_SSO_REQUIRED_TEST_ID: string =
  "admin-sign-up-sso-required";
// The line under Sign-In Links while the server requires SSO.
export const MAGIC_LINK_SSO_REQUIRED_TEST_ID: string =
  "admin-magic-link-sso-required";
export const INVITE_SUGGESTIONS_SWITCH_TEST_ID: string =
  "admin-invite-suggestions-switch";
export const MASTER_ADMIN_TWO_FACTOR_SWITCH_TEST_ID: string =
  "admin-master-admin-two-factor-switch";

/*
 * Asked before Suggest Every Account When Inviting is turned on (#9744,
 * GlobalConfig.suggestServerAccountsWhenInviting): what it shows, and to
 * whom, is the whole of the decision, so it is said once more, with who it
 * suits. Turning it off asks nothing.
 */
export const TURN_ON_INVITE_SUGGESTIONS_CONFIRMATION: ModelSwitchConfirmation =
  {
    title: "Suggest every account on this server?",
    description:
      "Anyone who may invite people sees every account's name and email as they type. Turn this on only if every account here belongs to one organization.",
    submitButtonText: "Suggest Every Account",
  };

// The confirmation for a move of the switch: only when it turns on.
export const getInviteSuggestionsSwitchConfirmation: (
  isTurningOn: boolean,
) => ModelSwitchConfirmation | undefined = (
  isTurningOn: boolean,
): ModelSwitchConfirmation | undefined => {
  return isTurningOn ? TURN_ON_INVITE_SUGGESTIONS_CONFIRMATION : undefined;
};

/*
 * Asked before Require Two-Factor Authentication for Master Admins is
 * turned on (#13125, GlobalConfig.requireTwoFactorAuthForMasterAdmins):
 * the server then signs out every master admin it covers who has none,
 * but in the session that turned it on, which cannot be undone, so it says
 * so, and what they do next. Turning it off asks nothing here: the server
 * asks Confirm It's You, and the Admin Dashboard's prompt asks for it.
 */
export const TURN_ON_MASTER_ADMIN_TWO_FACTOR_CONFIRMATION: ModelSwitchConfirmation =
  {
    title: "Require two-factor authentication of every master admin?",
    description:
      "Every master admin without it is signed out, and sets up an authenticator app or a security key at their next sign-in. You stay signed in here.",
    submitButtonText: "Require Two-Factor Authentication",
  };

// The confirmation for a move of the switch: only when it turns on.
export const getMasterAdminTwoFactorSwitchConfirmation: (
  isTurningOn: boolean,
) => ModelSwitchConfirmation | undefined = (
  isTurningOn: boolean,
): ModelSwitchConfirmation | undefined => {
  return isTurningOn ? TURN_ON_MASTER_ADMIN_TWO_FACTOR_CONFIRMATION : undefined;
};
