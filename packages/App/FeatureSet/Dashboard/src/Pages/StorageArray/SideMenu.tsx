import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import SideMenu, {
  SideMenuSectionProps,
} from "Common/UI/Components/SideMenu/SideMenu";
import React, { FunctionComponent, ReactElement } from "react";
import StorageArray from "Common/Models/DatabaseModels/StorageArray";
import { addDeveloperSideMenuSection } from "../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import { DeveloperDocsScope } from "../../Components/DeveloperDocs/DeveloperDocsPages";

const StorageArraySideMenu: FunctionComponent = (): ReactElement => {
  const sections: SideMenuSectionProps[] = [
    {
      title: "Storage Arrays",
      items: [
        {
          link: {
            title: "All Storage Arrays",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STORAGE_ARRAYS] as Route,
            ),
          },
          icon: IconProp.List,
        },
        /*
         * The management servers a probe reads arrays from - a Unisphere
         * for PowerMax adds every array it manages (#11004).
         */
        {
          link: {
            title: "Connections",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STORAGE_ARRAYS_CONNECTIONS] as Route,
            ),
          },
          icon: IconProp.Link,
        },
        {
          link: {
            title: "Documentation",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STORAGE_ARRAYS_DOCUMENTATION] as Route,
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
              RouteMap[PageMap.STORAGE_ARRAYS_SETTINGS_OWNER_RULES] as Route,
            ),
          },
          icon: IconProp.User,
        },
        {
          link: {
            title: "Label Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STORAGE_ARRAYS_SETTINGS_LABEL_RULES] as Route,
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
              RouteMap[
                PageMap.STORAGE_ARRAYS_SETTINGS_RULES_AUDIT_LOGS
              ] as Route,
            ),
          },
          icon: IconProp.ClipboardDocumentList,
        },
      ],
    },
    /*
     * The way back to archived storage arrays, which the list leaves out.
     * Few visits need it, so it waits in Advanced: folded away until
     * opened, and open by itself on the Archived page.
     */
    {
      title: "Advanced",
      items: [
        {
          link: {
            title: "Archived",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STORAGE_ARRAYS_ARCHIVED] as Route,
            ),
          },
          icon: IconProp.Archive,
        },
      ],
    },
  ];

  addDeveloperSideMenuSection(sections, {
    modelType: StorageArray,
    scope: DeveloperDocsScope.List,
  });

  return <SideMenu sections={sections} />;
};

export default StorageArraySideMenu;
