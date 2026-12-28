import EnterpriseSettingLicenseNotice from "../../Dashboard/EnterpriseSettings/EnterpriseSettingLicenseNotice";
import {
  EnterpriseLicenseMode,
  LicensedFeature,
  isEnterpriseConfigurationReadOnly,
} from "../../Dashboard/Identity/License/EnterpriseLicenseMode";
import useEnterpriseLicenseMode from "../../Dashboard/Identity/License/UseEnterpriseLicenseMode";
import { HELP_AND_SUPPORT_SETTINGS_PAGE_PATH } from "./HelpAndSupportPaths";
import HelpAndSupportSettings from "./HelpAndSupportSettings";
import { getEnterpriseSettingsPageRoute } from "@oneuptime/admin-dashboard/Enterprise/EnterprisePlugins";
import DashboardSideMenu from "@oneuptime/admin-dashboard/Pages/Settings/SideMenu";
import PageMap from "@oneuptime/admin-dashboard/Utils/PageMap";
import RouteMap, { RouteUtil } from "@oneuptime/admin-dashboard/Utils/RouteMap";
import Route from "Common/Types/API/Route";
import Page from "Common/UI/Components/Page/Page";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";

/*
 * Settings > Help and Support (Enterprise Edition, #10864-#10866): where this
 * server sends its people for help - its own support address, chat, help page,
 * feedback, mobile app page and sign-in message, or OneUptime's
 * (HelpAndSupportSettings).
 *
 * Without a valid Enterprise license that includes HelpAndSupport, the page
 * shows EnterpriseSettingLicenseNotice, disables editing while keeping saved
 * settings visible, and every touchpoint uses OneUptime's defaults until a
 * license is activated.
 */
const HelpAndSupportSettingsPage: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const licenseMode: EnterpriseLicenseMode = useEnterpriseLicenseMode(
    LicensedFeature.HelpAndSupport,
  );
  const isReadOnly: boolean = isEnterpriseConfigurationReadOnly(licenseMode);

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
          title: t("breadcrumbs.helpAndSupport"),
          isTitleTranslated: true,
          to: getEnterpriseSettingsPageRoute(
            HELP_AND_SUPPORT_SETTINGS_PAGE_PATH,
          ),
        },
      ]}
      sideMenu={<DashboardSideMenu />}
    >
      <EnterpriseSettingLicenseNotice
        mode={licenseMode}
        feature={LicensedFeature.HelpAndSupport}
      />
      <HelpAndSupportSettings isReadOnly={isReadOnly} />
    </Page>
  );
};

export default HelpAndSupportSettingsPage;
