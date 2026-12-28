import { AdminDashboardEnterprisePlugins } from "@oneuptime/admin-dashboard/Enterprise/EnterprisePlugins";
import IconProp from "Common/Types/Icon/IconProp";
import { lazy } from "react";
import {
  HELP_AND_SUPPORT_SETTINGS_PAGE_PATH,
  HELP_AND_SUPPORT_SETTINGS_PAGE_TITLE,
} from "./HelpAndSupportPaths";
import HelpAndSupportSideMenuItem from "./HelpAndSupportSideMenuItem";

/*
 * Help and Support customisation (EnterpriseFeature.HelpAndSupport):
 * Settings > Basic > Help and Support, where master admins set custom support
 * links, chat, feedback, mobile app links and the sign-in invitation message.
 *
 * Placed under Basic via SettingsSideMenuItems. Merged with the other
 * Enterprise settings pages in ../EnterpriseSettings.
 */
type HelpAndSupportPluginKeys = "SettingsPages" | "SettingsSideMenuItems";

const HelpAndSupportPlugins: Pick<
  AdminDashboardEnterprisePlugins,
  HelpAndSupportPluginKeys
> = {
  SettingsPages: [
    {
      path: HELP_AND_SUPPORT_SETTINGS_PAGE_PATH,
      title: HELP_AND_SUPPORT_SETTINGS_PAGE_TITLE,
      section: "Basic",
      icon: IconProp.Lifebuoy,
      keywords: [
        "support email",
        "docs",
        "slack link",
        "feedback",
        "mobile app",
      ],
      component: lazy(() => {
        return import("./HelpAndSupportSettingsPage");
      }),
    },
  ],
  SettingsSideMenuItems: HelpAndSupportSideMenuItem,
};

export default HelpAndSupportPlugins;
