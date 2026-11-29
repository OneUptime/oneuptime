import PageMap from "../PageMap";
import { BuildBreadcrumbLinksByTitles } from "./Helper";
import Dictionary from "Common/Types/Dictionary";
import Link from "Common/Types/Link";

export function getServiceBreadcrumbs(path: string): Array<Link> | undefined {
  const breadcrumpLinksMap: Dictionary<Link[]> = {
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICES, ["Project", "Services"]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW, [
      "Project",
      "Services",
      "View Service",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_RECOMMENDATIONS, [
      "Project",
      "Services",
      "View Service",
      "Recommendations",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_MONITORS, [
      "Project",
      "Services",
      "View Service",
      "Monitors",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_DEPENDENCIES, [
      "Project",
      "Services",
      "View Service",
      "Dependencies",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_CUSTOM_FIELDS, [
      "Project",
      "Services",
      "View Service",
      "Custom Fields",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_OWNERS, [
      "Project",
      "Services",
      "View Service",
      "Owners",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_DELETE, [
      "Project",
      "Services",
      "View Service",
      "Delete Service",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_SETTINGS, [
      "Project",
      "Services",
      "View Service",
      "Settings",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_LOGS, [
      "Project",
      "Services",
      "View Service",
      "Logs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_SECURITY_EVENTS, [
      "Project",
      "Services",
      "View Service",
      "Security Events",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_TRACES, [
      "Project",
      "Services",
      "View Service",
      "Traces",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_METRICS, [
      "Project",
      "Services",
      "View Service",
      "Metrics",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_INCIDENTS, [
      "Project",
      "Services",
      "View Service",
      "Incidents",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_ALERTS, [
      "Project",
      "Services",
      "View Service",
      "Alerts",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_SLOS, [
      "Project",
      "Services",
      "View Service",
      "SLOs",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.SERVICE_VIEW_SCHEDULED_MAINTENANCE,
      ["Project", "Services", "View Service", "Scheduled Maintenance"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_DATA_SECURITY, [
      "Project",
      "Services",
      "View Service",
      "Data Security",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_COMPLIANCE, [
      "Project",
      "Services",
      "View Service",
      "Compliance",
    ]),

    // Service Settings (Product-level)
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_SETTINGS_OWNER_RULES, [
      "Project",
      "Services",
      "Settings",
      "Owner Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_SETTINGS_OWNER_RULE_VIEW, [
      "Project",
      "Services",
      "Settings",
      "Owner Rules",
      "View Rule",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_SETTINGS_LABEL_RULES, [
      "Project",
      "Services",
      "Settings",
      "Label Rules",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_SETTINGS_RULES_AUDIT_LOGS, [
      "Project",
      "Services",
      "Settings",
      "Rule Audit Logs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_SETTINGS_LABEL_RULE_VIEW, [
      "Project",
      "Services",
      "Settings",
      "Label Rules",
      "View Rule",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_SETTINGS_CUSTOM_FIELDS, [
      "Project",
      "Services",
      "Settings",
      "Custom Fields",
    ]),
    /*
     * Pages that had no trail. Every page this product routes has one:
     * Common/Tests/App/Dashboard/EveryPageHasATrail fails by name for a
     * page left out.
     */
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_FEED, [
      "Project",
      "Services",
      "View Service",
      "Feed",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_PROFILES, [
      "Project",
      "Services",
      "View Service",
      "Profiles",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_EXCEPTIONS, [
      "Project",
      "Services",
      "View Service",
      "Exceptions",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_SOURCE_MAPS, [
      "Project",
      "Services",
      "View Service",
      "Source Maps",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_VIEW_AUDIT_LOGS, [
      "Project",
      "Services",
      "View Service",
      "Audit Logs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICE_ARCHIVED, [
      "Project",
      "Services",
      "Archived",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SERVICES_GUIDED_SETUP, [
      "Project",
      "Services",
      "Guided setup",
    ]),
  };
  return breadcrumpLinksMap[path];
}
