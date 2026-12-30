import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import SideMenu, {
  SideMenuSectionProps,
} from "Common/UI/Components/SideMenu/SideMenu";
import React, { FunctionComponent, ReactElement } from "react";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import { addDeveloperSideMenuSection } from "../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import { DeveloperDocsScope } from "../../Components/DeveloperDocs/DeveloperDocsPages";

const KubernetesSideMenu: FunctionComponent = (): ReactElement => {
  const sections: SideMenuSectionProps[] = [
    {
      title: "Kubernetes",
      items: [
        {
          link: {
            title: "All Clusters",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_CLUSTERS] as Route,
            ),
          },
          icon: IconProp.List,
        },
        {
          link: {
            title: "Compliance",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_COMPLIANCE] as Route,
            ),
          },
          icon: IconProp.ClipboardDocumentCheck,
        },
        {
          link: {
            title: "Costs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_COSTS] as Route,
            ),
          },
          icon: IconProp.Billing,
        },
        {
          link: {
            title: "Documentation",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_DOCUMENTATION] as Route,
            ),
          },
          icon: IconProp.Book,
        },
      ],
    },
    {
      title: "Settings",
      defaultCollapsed: true,
      items: [
        {
          link: {
            title: "Owner Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_SETTINGS_OWNER_RULES] as Route,
            ),
          },
          icon: IconProp.User,
        },
        {
          link: {
            title: "Label Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_SETTINGS_LABEL_RULES] as Route,
            ),
          },
          icon: IconProp.Tag,
        },
        /*
         * Who changed the rules above, what and when (#10462): most of them
         * have no page of their own to hold their history.
         */
        {
          link: {
            title: "Rule Audit Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_SETTINGS_RULES_AUDIT_LOGS] as Route,
            ),
          },
          icon: IconProp.ClipboardDocumentList,
        },
      ],
    },
    /*
     * The way back to archived Kubernetes clusters, which the list leaves out.
     * Few visits need it, so it waits in Advanced: folded away until opened,
     * and open by itself on the Archived page.
     */
    {
      title: "Advanced",
      items: [
        {
          link: {
            title: "Archived",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.KUBERNETES_ARCHIVED] as Route,
            ),
          },
          icon: IconProp.Archive,
        },
      ],
    },
  ];

  addDeveloperSideMenuSection(sections, {
    modelType: KubernetesCluster,
    scope: DeveloperDocsScope.List,
  });

  return <SideMenu sections={sections} />;
};

export default KubernetesSideMenu;
