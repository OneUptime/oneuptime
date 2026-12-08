import PageMap from "../PageMap";
import { BuildBreadcrumbLinksByTitles } from "./Helper";
import Dictionary from "Common/Types/Dictionary";
import Link from "Common/Types/Link";

export function getSettingsBreadcrumbs(path: string): Array<Link> | undefined {
  const breadcrumpLinksMap: Dictionary<Link[]> = {
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS, [
      "Project",
      "Project Settings",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_MOBILE_APPS, [
      "Project",
      "Settings",
      "Mobile Apps",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_TELEMETRY_INGESTION_KEYS, [
      "Project",
      "Settings",
      "Ingestion Keys",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.SETTINGS_TELEMETRY_INGESTION_KEY_VIEW,
      ["Project", "Settings", "Ingestion Keys", "View Key"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_TELEMETRY_SETTINGS, [
      "Project",
      "Settings",
      "Telemetry Settings",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_TELEMETRY_PRIVACY_RULES, [
      "Project",
      "Settings",
      "Privacy & Scrubbing",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_SCIM, [
      "Project",
      "Settings",
      "SCIM",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_LABELS, [
      "Project",
      "Settings",
      "Labels",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_PRODUCTS, [
      "Project",
      "Settings",
      "Products",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_CONNECT, [
      "Project",
      "Settings",
      "Connect Data Sources",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_MEMBER_ONBOARDING, [
      "Project",
      "Settings",
      "Member Onboarding",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_IMPORT_FROM_TOOL, [
      "Project",
      "Settings",
      "Import from another tool",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_SLACK_INTEGRATION, [
      "Project",
      "Settings",
      "Slack",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.SETTINGS_MICROSOFT_TEAMS_INTEGRATION,
      ["Project", "Settings", "Microsoft Teams"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_MATTERMOST_INTEGRATION, [
      "Project",
      "Settings",
      "Mattermost",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_MATRIX_INTEGRATION, [
      "Project",
      "Settings",
      "Matrix",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.SETTINGS_WORKSPACE_NOTIFICATION_RULES,
      ["Project", "Settings", "Notification Rules"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_VIDEO_CALLS, [
      "Project",
      "Settings",
      "Video Calls",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_NOTIFICATION_SETTINGS, [
      "Project",
      "Settings",
      "Notification Channels",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_NOTIFICATION_LOGS, [
      "Project",
      "Settings",
      "Notification Logs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_AI_LLM_PROVIDERS, [
      "Project",
      "Settings",
      "LLM Providers",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_AI_LLM_PROVIDER_VIEW, [
      "Project",
      "Settings",
      "LLM Providers",
      "View Provider",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_AI_EXTERNAL_MCP_SERVERS, [
      "Project",
      "Settings",
      "External MCP Servers",
    ]),
    ...BuildBreadcrumbLinksByTitles(
      PageMap.SETTINGS_AI_EXTERNAL_MCP_SERVER_VIEW,
      ["Project", "Settings", "External MCP Servers", "View MCP Server"],
    ),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_AI_FEATURES, [
      "Project",
      "Settings",
      "AI Features",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_AI_CREDITS, [
      "Project",
      "Settings",
      "AI Credits",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_AI_RESULTS, [
      "Project",
      "Settings",
      "AI Results",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_AI_LOGS, [
      "Project",
      "Settings",
      "AI Activity",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_MCP_SERVER, [
      "Project",
      "Settings",
      "MCP Server",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_DOMAINS, [
      "Project",
      "Settings",
      "Domains",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_APIKEYS, [
      "Project",
      "Settings",
      "API Keys",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_APIKEY_VIEW, [
      "Project",
      "Settings",
      "API Keys",
      "View API Key",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_BILLING, [
      "Project",
      "Settings",
      "Billing",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_USAGE_HISTORY, [
      "Project",
      "Settings",
      "Usage",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_BILLING_INVOICES, [
      "Project",
      "Settings",
      "Invoices",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_SSO, [
      "Project",
      "Settings",
      "SSO",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_DANGERZONE, [
      "Project",
      "Settings",
      "Delete Project",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_AUDIT_LOGS, [
      "Project",
      "Settings",
      "Audit Logs",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_AUDIT_LOGS_SETTINGS, [
      "Project",
      "Settings",
      "Audit Logs",
      "Settings",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.SETTINGS_AUDIT_LOGS_EXPORT, [
      "Project",
      "Settings",
      "Audit Logs",
      "Export",
    ]),
  };
  return breadcrumpLinksMap[path];
}
