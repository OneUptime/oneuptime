import PageMap from "../PageMap";
import { BuildBreadcrumbLinksByTitles } from "./Helper";
import Dictionary from "Common/Types/Dictionary";
import Link from "Common/Types/Link";

export function getProfilesBreadcrumbs(path: string): Array<Link> | undefined {
  const breadcrumpLinksMap: Dictionary<Link[]> = {
    ...BuildBreadcrumbLinksByTitles(PageMap.PROFILES, [
      "Project",
      "Profiles",
      "Overview",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.PROFILES_INSIGHTS, [
      "Project",
      "Profiles",
      "All profiles",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.PROFILE_VIEW, [
      "Project",
      "Profiles",
      "Profile",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.PROFILES_DOCUMENTATION, [
      "Project",
      "Profiles",
      "Setup guide",
    ]),
    /*
     * The AI section's pages name the side-menu section they live in, as
     * the Incidents' AI pages do.
     */
    ...BuildBreadcrumbLinksByTitles(PageMap.PROFILES_AI_INSIGHTS, [
      "Project",
      "Profiles",
      "AI",
      "Insights",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.PROFILES_AI_INSIGHT_VIEW, [
      "Project",
      "Profiles",
      "AI",
      "Insights",
      "Insight",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.PROFILES_AI_LOGS, [
      "Project",
      "Profiles",
      "AI",
      "Activity",
    ]),
    ...BuildBreadcrumbLinksByTitles(PageMap.PROFILES_AI_SETTINGS, [
      "Project",
      "Profiles",
      "AI",
      "Settings",
    ]),
  };
  return breadcrumpLinksMap[path];
}
