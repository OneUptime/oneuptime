import { AdminDashboardEnterprisePlugins } from "@oneuptime/admin-dashboard/Enterprise/EnterprisePlugins";
import IconProp from "Common/Types/Icon/IconProp";
import { lazy } from "react";
import { SESSION_LENGTH_SETTINGS_PAGE_PATH } from "./SessionLengthPaths";
import SessionLengthSideMenuItem from "./SessionLengthSideMenuItem";

/*
 * How long a sign-in lasts, for the whole instance: Settings > Session
 * Length, where master admins choose when people are signed out - after a
 * session length, after a while without use, and for SSO sign-ins on their
 * own (ee/Server/SessionLength holds every sign-in to it).
 *
 * Placed right beside Authentication and Single Sign-On via
 * SettingsAuthSideMenuItems. Merged with the other Enterprise settings pages
 * in ../EnterpriseSettings.
 */
type SessionLengthPluginKeys = "SettingsPages" | "SettingsAuthSideMenuItems";

const SessionLengthPlugins: Pick<
  AdminDashboardEnterprisePlugins,
  SessionLengthPluginKeys
> = {
  SettingsPages: [
    {
      path: SESSION_LENGTH_SETTINGS_PAGE_PATH,
      title: "Session Length",
      section: "Basic",
      icon: IconProp.Clock,
      keywords: [
        "session timeout",
        "idle timeout",
        "sign out",
        "authentication",
      ],
      component: lazy(() => {
        return import("./SessionLengthSettingsPage");
      }),
    },
  ],
  SettingsAuthSideMenuItems: SessionLengthSideMenuItem,
};

export default SessionLengthPlugins;
