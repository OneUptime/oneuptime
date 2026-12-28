import { AdminDashboardEnterprisePlugins } from "@oneuptime/admin-dashboard/Enterprise/EnterprisePlugins";
import IconProp from "Common/Types/Icon/IconProp";
import { lazy } from "react";
import { BACKUPS_SETTINGS_PAGE_PATH } from "./BackupsPaths";
import BackupsSideMenuItem from "./BackupsSideMenuItem";

/*
 * Backups of the instance: Settings > Server > Backups, where master admins set
 * where PostgreSQL and ClickHouse are backed up, how often and for how
 * long, follow each backup, and restore one (ee/Server/Backup does the
 * work).
 *
 * Placed under the Server section via SettingsServerSideMenuItems. Merged with
 * the other Enterprise settings pages in ../EnterpriseSettings.
 */
type BackupsPluginKeys = "SettingsPages" | "SettingsServerSideMenuItems";

const BackupsPlugins: Pick<AdminDashboardEnterprisePlugins, BackupsPluginKeys> =
  {
    SettingsPages: [
      {
        path: BACKUPS_SETTINGS_PAGE_PATH,
        title: "Backups",
        section: "Server",
        icon: IconProp.Database,
        keywords: [
          "backup",
          "restore",
          "postgres backup",
          "clickhouse backup",
        ],
        component: lazy(() => {
          return import("./BackupsSettingsPage");
        }),
      },
    ],
    SettingsServerSideMenuItems: BackupsSideMenuItem,
  };

export default BackupsPlugins;
