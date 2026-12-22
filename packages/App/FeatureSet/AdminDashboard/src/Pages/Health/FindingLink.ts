import { AdminDashboardEnterprisePluginKey } from "../../Enterprise/EnterprisePlugins";
import {
  ENTERPRISE_HEALTH_PAGES,
  EnterpriseHealthPage,
} from "Common/Types/InstallationHealth/InstallationHealthFindingLink";

/*
 * WHERE A FINDING'S TITLE TAKES THE ADMIN (#12785).
 *
 * Each finding names the page it is fixed on (adminPath), and its title
 * links there - unless the page draws only the Enterprise Edition's upsell
 * for it, where the title is no link. The rules are Common's
 * (Types/InstallationHealth/InstallationHealthFindingLink), so an alert
 * about a finding takes the admin where its title does (#12789, #12790);
 * the Admin Dashboard reads them with the plugins its build ships.
 */

export {
  ENTERPRISE_HEALTH_PAGES,
  getFindingLinkPath,
} from "Common/Types/InstallationHealth/InstallationHealthFindingLink";
export type {
  EnterpriseHealthPage,
  EnterpriseHealthPagePlugin,
} from "Common/Types/InstallationHealth/InstallationHealthFindingLink";

/*
 * Each page's plugin is one of the Admin Dashboard's: a plugin renamed
 * there fails to compile here.
 */
export const ENTERPRISE_HEALTH_PAGE_PLUGINS: ReadonlyArray<AdminDashboardEnterprisePluginKey> =
  ENTERPRISE_HEALTH_PAGES.map(
    (page: EnterpriseHealthPage): AdminDashboardEnterprisePluginKey => {
      return page.plugin;
    },
  );
