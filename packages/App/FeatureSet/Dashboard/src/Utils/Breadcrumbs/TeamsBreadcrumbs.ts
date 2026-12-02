import PageMap from "../PageMap";
import { BuildBreadcrumbLinksByTitles } from "./Helper";
import Dictionary from "Common/Types/Dictionary";
import Link from "Common/Types/Link";

export function getTeamsBreadcrumbs(path: string): Array<Link> | undefined {
  const breadcrumpLinksMap: Dictionary<Link[]> = {
    ...BuildBreadcrumbLinksByTitles(PageMap.TEAMS, ["Project", "Teams"]),
    ...BuildBreadcrumbLinksByTitles(PageMap.TEAM_CUSTOM_FIELDS, [
      "Project",
      "Teams",
      "Custom Fields",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.TEAM_ROLES, [
      "Project",
      "Teams",
      "Roles",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.TEAM_ROLE_VIEW, [
      "Project",
      "Teams",
      "Roles",
      "View Role",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.TEAM_ROLE_VIEW_AUDIT_LOGS, [
      "Project",
      "Teams",
      "Roles",
      "View Role",
      "Audit Logs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.TEAM_VIEW, [
      "Project",
      "Teams",
      "View Team",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.TEAM_VIEW_MEMBERS, [
      "Project",
      "Teams",
      "View Team",
      "Members",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.TEAM_VIEW_PERMISSIONS, [
      "Project",
      "Teams",
      "View Team",
      "Permissions",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.TEAM_VIEW_EFFECTIVE_PERMISSIONS, [
      "Project",
      "Teams",
      "View Team",
      "Effective Permissions",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.TEAM_VIEW_COMPLIANCE, [
      "Project",
      "Teams",
      "View Team",
      "Compliance",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.TEAM_VIEW_ON_CALL_SCHEDULES, [
      "Project",
      "Teams",
      "View Team",
      "On-Call Schedules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.TEAM_VIEW_CUSTOM_FIELDS, [
      "Project",
      "Teams",
      "View Team",
      "Custom Fields",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.TEAM_VIEW_AUDIT_LOGS, [
      "Project",
      "Teams",
      "View Team",
      "Audit Logs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.TEAM_VIEW_DELETE, [
      "Project",
      "Teams",
      "View Team",
      "Delete",
    ]),
  };
  return breadcrumpLinksMap[path];
}
