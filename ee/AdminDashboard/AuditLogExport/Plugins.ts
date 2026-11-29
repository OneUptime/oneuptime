import { AdminDashboardEnterprisePlugins } from "@oneuptime/admin-dashboard/Enterprise/EnterprisePlugins";
import IconProp from "Common/Types/Icon/IconProp";
import { lazy } from "react";
import { AUDIT_LOG_EXPORT_SETTINGS_PAGE_PATH } from "./AuditLogExportPaths";
import AuditLogExportSideMenuItem from "./AuditLogExportSideMenuItem";

/*
 * Audit log export for the whole instance: Settings > Server > Audit Log
 * Export, where master admins send the audit log of every project to storage
 * or a service of their choosing (ee/Server/AuditLogExport sends it).
 *
 * Placed under the Server section via SettingsServerSideMenuItems. Merged with
 * the other Enterprise settings pages in ../EnterpriseSettings.
 */
type AuditLogExportPluginKeys =
  | "SettingsPages"
  | "SettingsServerSideMenuItems";

const AuditLogExportPlugins: Pick<
  AdminDashboardEnterprisePlugins,
  AuditLogExportPluginKeys
> = {
  SettingsPages: [
    {
      path: AUDIT_LOG_EXPORT_SETTINGS_PAGE_PATH,
      title: "Audit Log Export",
      section: "Server",
      icon: IconProp.DocumentArrowUp,
      keywords: ["audit logs", "export", "siem", "s3", "syslog"],
      component: lazy(() => {
        return import("./AuditLogExportSettingsPage");
      }),
    },
  ],
  SettingsServerSideMenuItems: AuditLogExportSideMenuItem,
};

export default AuditLogExportPlugins;
