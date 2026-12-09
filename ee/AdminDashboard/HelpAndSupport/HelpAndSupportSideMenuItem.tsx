import { getEnterpriseSettingsPageRoute } from "@oneuptime/admin-dashboard/Enterprise/EnterprisePlugins";
import IconProp from "Common/Types/Icon/IconProp";
import SideMenuItem from "Common/UI/Components/SideMenu/SideMenuItem";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";
import { HELP_AND_SUPPORT_SETTINGS_PAGE_PATH } from "./HelpAndSupportPaths";

/*
 * Settings > Help and Support in the Admin Dashboard's side menu, under Basic
 * on every Enterprise installation: the page itself shows the license notice
 * and locks editing when the license has lapsed or leaves HelpAndSupport out.
 */
const HelpAndSupportSideMenuItem: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();

  return (
    <SideMenuItem
      link={{
        title: t("sideMenu.settingsHelpAndSupport"),
        isTitleTranslated: true,
        to: getEnterpriseSettingsPageRoute(HELP_AND_SUPPORT_SETTINGS_PAGE_PATH),
      }}
      icon={IconProp.Lifebuoy}
    />
  );
};

export default HelpAndSupportSideMenuItem;
