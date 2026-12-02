import PageMap from "../PageMap";
import { BuildBreadcrumbLinksByTitles } from "./Helper";
import Dictionary from "Common/Types/Dictionary";
import Link from "Common/Types/Link";

export function getLlmBreadcrumbs(path: string): Array<Link> | undefined {
  const breadcrumpLinksMap: Dictionary<Link[]> = {
    ...BuildBreadcrumbLinksByTitles(PageMap.LLM, [
      "Project",
      "LLM Observability",
      "Conversations",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.LLM_CONVERSATIONS, [
      "Project",
      "LLM Observability",
      "Conversations",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.LLM_CONVERSATION_VIEW, [
      "Project",
      "LLM Observability",
      "Conversations",
      "Conversation",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.LLM_ALERTS, [
      "Project",
      "LLM Observability",
      "Alerts",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.LLM_USAGE, [
      "Project",
      "LLM Observability",
      "Usage",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.LLM_CALLS, [
      "Project",
      "LLM Observability",
      "Calls",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.LLM_BUDGETS, [
      "Project",
      "LLM Observability",
      "Budgets",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.LLM_PRICING, [
      "Project",
      "LLM Observability",
      "Pricing",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.LLM_CONNECT, [
      "Project",
      "LLM Observability",
      "Connect",
    ]),
  };
  return breadcrumpLinksMap[path];
}
