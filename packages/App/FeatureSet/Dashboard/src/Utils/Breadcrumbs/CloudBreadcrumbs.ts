import PageMap from "../PageMap";
import { BuildBreadcrumbLinksByTitles } from "./Helper";
import Dictionary from "Common/Types/Dictionary";
import Link from "Common/Types/Link";

/*
 * Every routed CLOUD_* page needs a trail here: a page without one renders
 * with no breadcrumbs at all, silently. App/Tests/Dashboard/
 * CloudResourcePages.test.ts enumerates the routed keys and fails by name
 * when one is missing. The environments that used to be Cloud's have their
 * trails in App Platforms (AppPlatformsBreadcrumbs).
 */
export function getCloudBreadcrumbs(path: string): Array<Link> | undefined {
  const breadcrumpLinksMap: Dictionary<Link[]> = {
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_HOME, ["Project", "Cloud"]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_OVERVIEW, [
      "Project",
      "Cloud",
      "Overview",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_COSTS, [
      "Project",
      "Cloud",
      "Costs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_SAVINGS, [
      "Project",
      "Cloud",
      "Savings",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_COMMITMENTS, [
      "Project",
      "Cloud",
      "Commitments",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_SCHEDULES, [
      "Project",
      "Cloud",
      "Schedules (off-hours schedules)",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_BUDGETS, [
      "Project",
      "Cloud",
      "Budgets",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_BUDGET_VIEW, [
      "Project",
      "Cloud",
      "Budgets",
      "Budget",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_FORECAST, [
      "Project",
      "Cloud",
      "Forecast",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_TAGS, [
      "Project",
      "Cloud",
      "Tags",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_REPORTS, [
      "Project",
      "Cloud",
      "Reports",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_SETTINGS_COSTS, [
      "Project",
      "Cloud",
      "Cost Settings",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_COST_GROUPS, [
      "Project",
      "Cloud",
      "Cost Groups",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_COST_VIEW, [
      "Project",
      "Cloud",
      "Cost Groups",
      "Cost View",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_COST_GROUP_VIEW, [
      "Project",
      "Cloud",
      "Cost Groups",
      "Cost View",
      "Cost Group",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_MONITORED_RESOURCES, [
      "Project",
      "Cloud",
      "Resources",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_CONNECT, [
      "Project",
      "Cloud",
      "Connect",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_ARCHIVED, [
      "Project",
      "Cloud",
      "Archived",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_SETTINGS_LABEL_RULES, [
      "Project",
      "Cloud",
      "Label Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_SETTINGS_LABEL_RULE_VIEW, [
      "Project",
      "Cloud",
      "Label Rules",
      "View Rule",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_SETTINGS_OWNER_RULES, [
      "Project",
      "Cloud",
      "Owner Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_SETTINGS_SAVINGS_AI_RULES, [
      "Project",
      "Cloud",
      "Savings AI Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_SETTINGS_OWNER_RULE_VIEW, [
      "Project",
      "Cloud",
      "Owner Rules",
      "View Rule",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_RESOURCE_VIEW, [
      "Project",
      "Cloud",
      "View Resource",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_RESOURCE_VIEW_SETTINGS, [
      "Project",
      "Cloud",
      "View Resource",
      "Settings",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_RESOURCE_VIEW_METRICS, [
      "Project",
      "Cloud",
      "View Resource",
      "Metrics",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_RESOURCE_VIEW_LOGS, [
      "Project",
      "Cloud",
      "View Resource",
      "Logs",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.CLOUD_RESOURCE_VIEW_SECURITY_EVENTS,
      ["Project", "Cloud", "View Resource", "Security Events"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_RESOURCE_VIEW_FEED, [
      "Project",
      "Cloud",
      "View Resource",
      "Feed",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_RESOURCE_VIEW_OWNERS, [
      "Project",
      "Cloud",
      "View Resource",
      "Owners",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_RESOURCE_VIEW_DOCUMENTATION, [
      "Project",
      "Cloud",
      "View Resource",
      "Documentation",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_RESOURCE_VIEW_AUDIT_LOGS, [
      "Project",
      "Cloud",
      "View Resource",
      "Audit Logs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_RESOURCE_VIEW_DELETE, [
      "Project",
      "Cloud",
      "View Resource",
      "Delete Resource",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_RESOURCE_VIEW_INCIDENTS, [
      "Project",
      "Cloud",
      "View Resource",
      "Incidents",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_RESOURCE_VIEW_ALERTS, [
      "Project",
      "Cloud",
      "View Resource",
      "Alerts",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_RESOURCE_VIEW_CHANGES, [
      "Project",
      "Cloud",
      "View Resource",
      "Changes",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.CLOUD_RESOURCE_VIEW_RECOMMENDATIONS,
      ["Project", "Cloud", "View Resource", "Recommendations"],
    ),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.CLOUD_RESOURCE_VIEW_SCHEDULED_MAINTENANCE,
      ["Project", "Cloud", "View Resource", "Scheduled Maintenance"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_RESOURCE_VIEW_DATA_SECURITY, [
      "Project",
      "Cloud",
      "View Resource",
      "Data Security",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_RESOURCE_VIEW_COMPLIANCE, [
      "Project",
      "Cloud",
      "View Resource",
      "Compliance",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_ACCOUNTS, [
      "Project",
      "Cloud",
      "Accounts",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_ACCOUNT_VIEW, [
      "Project",
      "Cloud",
      "Accounts",
      "View Account",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_ACCOUNT_VIEW_RESOURCES, [
      "Project",
      "Cloud",
      "Accounts",
      "View Account",
      "Resources",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_ACCOUNT_VIEW_CHANGES, [
      "Project",
      "Cloud",
      "Accounts",
      "View Account",
      "Changes",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_ACCOUNT_VIEW_TOPOLOGY, [
      "Project",
      "Cloud",
      "Accounts",
      "View Account",
      "Topology",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_ACCOUNT_VIEW_AI_AGENT, [
      "Project",
      "Cloud",
      "Accounts",
      "View Account",
      "AI",
      "AI agent",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_ACCOUNT_VIEW_AI_LOGS, [
      "Project",
      "Cloud",
      "Accounts",
      "View Account",
      "AI",
      "Activity",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_ACCOUNT_VIEW_FEED, [
      "Project",
      "Cloud",
      "Accounts",
      "View Account",
      "Feed",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_ACCOUNT_VIEW_COSTS, [
      "Project",
      "Cloud",
      "Accounts",
      "View Account",
      "Costs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_ACCOUNT_VIEW_TAGS, [
      "Project",
      "Cloud",
      "Accounts",
      "View Account",
      "Tags",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.CLOUD_ACCOUNT_VIEW_RECOMMENDATIONS,
      ["Project", "Cloud", "Accounts", "View Account", "Recommendations"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_ACCOUNT_VIEW_SETTINGS, [
      "Project",
      "Cloud",
      "Accounts",
      "View Account",
      "Settings",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_ACCOUNT_VIEW_AUDIT_LOGS, [
      "Project",
      "Cloud",
      "Accounts",
      "View Account",
      "Audit Logs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.CLOUD_ACCOUNT_VIEW_DELETE, [
      "Project",
      "Cloud",
      "Accounts",
      "View Account",
      "Delete Account",
    ]),
  };
  return breadcrumpLinksMap[path];
}
