import AdminModelAPI from "../../../Utils/ModelAPI";
import {
  MAGIC_LINK_SSO_REQUIRED_TEST_ID,
  MAGIC_LINK_SWITCH_TEST_ID,
  PROJECT_CREATION_SWITCH_TEST_ID,
  SIGN_UP_SSO_REQUIRED_TEST_ID,
  SIGN_UP_SWITCH_TEST_ID,
} from "./AuthenticationSwitchesCopy";
import BlockedEmailDomainsCard from "./BlockedEmailDomainsCard";
import InviteSuggestionsCard from "./InviteSuggestionsCard";
import JoinWithoutInvitationCard from "./JoinWithoutInvitationCard";
import MasterAdminTwoFactorCard from "./MasterAdminTwoFactorCard";
import { SIGN_UP_WHILE_SSO_REQUIRED } from "../SSO/SsoSettingsCopy";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import DashboardSideMenu from "../SideMenu";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import ModelSwitchCard from "Common/UI/Components/ModelSwitch/ModelSwitchCard";
import Page from "Common/UI/Components/Page/Page";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import React, { FunctionComponent, ReactElement, ReactNode } from "react";
import { useTranslation } from "react-i18next";

/*
 * Settings > Authentication: six instance-wide switches, each saving the
 * moment it is flipped (the shared ModelSwitchCard, through AdminModelAPI),
 * and the email domains nobody signs up with. Each switch used to be a card
 * whose Edit dialog held the one switch.
 *
 *   - Sign Up: "Let people sign up", on while GlobalConfig.disableSignup is
 *     false. People invited to a project can create their account either
 *     way (the /signup route lets them in), so it locks nobody out. While
 *     the server requires SSO nobody signs up, whatever it says
 *     (SsoRequiredSignIn), and a line under it says so.
 *   - Blocked Email Domains: the email domains nobody signs up with
 *     (GlobalConfig.blockedEmailDomains), one a line, edited in a dialog.
 *     A card of its own (BlockedEmailDomainsCard).
 *   - Sign-In Links: "Let people sign in with an emailed link", on while
 *     GlobalConfig.disableMagicLinkLogin is false (Common/Types/Accounts/
 *     MagicLink). Turned off, the sign-in page stops offering them and links
 *     already sent stop working. While the server requires SSO the sign-in
 *     page offers SSO alone, whatever it says, and a line under it says so.
 *   - Two-Factor Authentication for Master Admins: "Require two-factor
 *     authentication of every master admin", on while GlobalConfig.
 *     requireTwoFactorAuthForMasterAdmins is true (#13125). Off until
 *     turned on, and turning it on asks first: master admins without it
 *     are signed out, and set it up at their next sign-in. A card of its
 *     own (MasterAdminTwoFactorCard).
 *   - Project Creation: "Let users create projects", on while
 *     GlobalConfig.disableUserProjectCreation is false. Master admins can
 *     always create projects.
 *   - Invite Suggestions: "Suggest every account on this server", on while
 *     GlobalConfig.suggestServerAccountsWhenInviting is true (#9744): the
 *     invite forms' email box then suggests every account on the server to
 *     anyone who may invite people to a project, not to master admins
 *     alone. Off until turned on, and turning it on asks first, saying who
 *     it shows what to. A card of its own (InviteSuggestionsCard), drawn
 *     only off OneUptime Cloud, where the server never applies it.
 *   - Adding People to Teams: "Add people to teams without an invitation",
 *     on while GlobalConfig.addTeamMembersWithoutInvitation is true
 *     (#14611): whoever is added to a team joins at once and is told so by
 *     email. Off until turned on, and turning it on asks first, saying what
 *     it allows. A card of its own (JoinWithoutInvitationCard), drawn only
 *     off OneUptime Cloud, where the server refuses it.
 *
 * Require SSO to Sign In, which was the card between them, is on Settings >
 * Single Sign-On now, under the providers it depends on (../SSO).
 *
 * GlobalConfig is one row, with the zero id.
 */

const Settings: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const translator: Translator = useTranslator();

  const globalConfigId: ObjectID = ObjectID.getZeroObjectID();

  return (
    <Page
      title={t("pages.settings.title")}
      isTitleTranslated={true}
      breadcrumbLinks={[
        {
          title: t("breadcrumbs.adminDashboard"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
        },
        {
          title: t("breadcrumbs.settings"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.SETTINGS] as Route,
          ),
        },
        {
          title: t("breadcrumbs.authentication"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.SETTINGS_AUTHENTICATION] as Route,
          ),
        },
      ]}
      sideMenu={<DashboardSideMenu />}
    >
      <ModelSwitchCard<GlobalConfig>
        modelType={GlobalConfig}
        modelId={globalConfigId}
        column="disableSignup"
        isInverted={true}
        modelAPI={AdminModelAPI}
        cardTitle={t("pages.settings.authentication.signUpCardTitle")}
        cardDescription={t(
          "pages.settings.authentication.signUpCardDescription",
        )}
        title={t("pages.settings.authentication.signUpSwitchTitle")}
        getDescription={(isOn: boolean): string => {
          return isOn
            ? t("pages.settings.authentication.signUpSwitchOnDescription")
            : t("pages.settings.authentication.signUpSwitchOffDescription");
        }}
        // Whether the server requires SSO, read with the switch.
        select={{ requireSsoForLogin: true }}
        getDetails={(item: GlobalConfig): ReactNode => {
          if (!item.requireSsoForLogin) {
            return null;
          }

          return (
            <p
              className="text-sm text-gray-600"
              data-testid={SIGN_UP_SSO_REQUIRED_TEST_ID}
            >
              {translator.translateText(SIGN_UP_WHILE_SSO_REQUIRED)}
            </p>
          );
        }}
        dataTestId={SIGN_UP_SWITCH_TEST_ID}
      />

      <BlockedEmailDomainsCard />

      <ModelSwitchCard<GlobalConfig>
        modelType={GlobalConfig}
        modelId={globalConfigId}
        column="disableMagicLinkLogin"
        isInverted={true}
        modelAPI={AdminModelAPI}
        cardTitle={t("pages.settings.authentication.magicLinkCardTitle")}
        cardDescription={t(
          "pages.settings.authentication.magicLinkCardDescription",
        )}
        title={t("pages.settings.authentication.magicLinkSwitchTitle")}
        getDescription={(isOn: boolean): string => {
          return isOn
            ? t("pages.settings.authentication.magicLinkSwitchOnDescription")
            : t("pages.settings.authentication.magicLinkSwitchOffDescription");
        }}
        // Whether the server requires SSO, read with the switch.
        select={{ requireSsoForLogin: true }}
        getDetails={(item: GlobalConfig): ReactNode => {
          if (!item.requireSsoForLogin) {
            return null;
          }

          return (
            <p
              className="text-sm text-gray-600"
              data-testid={MAGIC_LINK_SSO_REQUIRED_TEST_ID}
            >
              {t("pages.settings.authentication.magicLinkWhileSsoRequired")}
            </p>
          );
        }}
        dataTestId={MAGIC_LINK_SWITCH_TEST_ID}
      />

      <MasterAdminTwoFactorCard />

      <ModelSwitchCard<GlobalConfig>
        modelType={GlobalConfig}
        modelId={globalConfigId}
        column="disableUserProjectCreation"
        isInverted={true}
        modelAPI={AdminModelAPI}
        cardTitle={t("pages.settings.authentication.projectCreationCardTitle")}
        cardDescription={t(
          "pages.settings.authentication.projectCreationCardDescription",
        )}
        title={t("pages.settings.authentication.projectCreationSwitchTitle")}
        getDescription={(isOn: boolean): string => {
          return isOn
            ? t(
                "pages.settings.authentication.projectCreationSwitchOnDescription",
              )
            : t(
                "pages.settings.authentication.projectCreationSwitchOffDescription",
              );
        }}
        dataTestId={PROJECT_CREATION_SWITCH_TEST_ID}
      />

      <InviteSuggestionsCard />

      <JoinWithoutInvitationCard />
    </Page>
  );
};

export default Settings;
