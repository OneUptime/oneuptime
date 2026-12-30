import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import SideMenu, {
  SideMenuSectionProps,
} from "Common/UI/Components/SideMenu/SideMenu";
import {
  IDENTITY_REQUIRED_PLAN,
  isEnterpriseFeatureEligible,
} from "../../../Enterprise/EnterpriseEligibility";
import React, { FunctionComponent, ReactElement, useMemo } from "react";
import TeamModel from "Common/Models/DatabaseModels/Team";
import { addDeveloperSideMenuSection } from "../../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import { DeveloperDocsScope } from "../../../Components/DeveloperDocs/DeveloperDocsPages";

export interface ComponentProps {
  modelId: ObjectID;
}

/*
 * Whether the team's Compliance item is shown: exactly when the Compliance
 * page (Pages/Teams/View/Compliance) would show the feature rather than its
 * upsell - the same check, at the same tier. On the Cloud that is the
 * project's plan (Scale and above: TeamComplianceSetting is sold at Scale),
 * self-hosted it is the Enterprise Edition. The item is hidden rather than
 * pointed at an upsell, as it always was.
 */
export const isTeamComplianceMenuItemVisible: () => boolean = (): boolean => {
  return isEnterpriseFeatureEligible(IDENTITY_REQUIRED_PLAN);
};

const TeamViewSideMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const isComplianceEnterpriseEligible: boolean = useMemo(() => {
    return isTeamComplianceMenuItemVisible();
  }, []);

  const sections: SideMenuSectionProps[] = [
    {
      title: "Overview",
      items: [
        {
          link: {
            title: "Team Details",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.TEAM_VIEW] as Route,
              { modelId: props.modelId },
            ),
          },
          icon: IconProp.Info,
        },
        /*
         * The schedules this team is on, with its details. They had an On-Call
         * section of their own, for this one entry (#9216).
         */
        {
          link: {
            title: "On-Call Schedules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.TEAM_VIEW_ON_CALL_SCHEDULES] as Route,
              { modelId: props.modelId },
            ),
          },
          icon: IconProp.Calendar,
        },
      ],
    },
    {
      title: "Members & Access",
      items: [
        {
          link: {
            title: "Members",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.TEAM_VIEW_MEMBERS] as Route,
              { modelId: props.modelId },
            ),
          },
          icon: IconProp.Team,
        },
        {
          /*
           * What the team can do, and - folded under Advanced at the bottom
           * of the page - what it can never do (block permissions).
           */
          link: {
            title: "Permissions",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.TEAM_VIEW_PERMISSIONS] as Route,
              { modelId: props.modelId },
            ),
          },
          icon: IconProp.Lock,
        },
        {
          link: {
            title: "Effective Permissions",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.TEAM_VIEW_EFFECTIVE_PERMISSIONS] as Route,
              { modelId: props.modelId },
            ),
          },
          icon: IconProp.ShieldCheck,
        },
        /*
         * Which rules the members must meet, and who does. It was a
         * section of its own, under a heading of its own name (#9134).
         */
        ...(isComplianceEnterpriseEligible
          ? [
              {
                link: {
                  title: "Compliance",
                  to: RouteUtil.populateRouteParams(
                    RouteMap[PageMap.TEAM_VIEW_COMPLIANCE] as Route,
                    { modelId: props.modelId },
                  ),
                },
                icon: IconProp.ClipboardDocumentCheck,
              },
            ]
          : []),
      ],
    },
  ];

  sections.push({
    title: "Settings",
    items: [
      {
        link: {
          title: "Custom Fields",
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.TEAM_VIEW_CUSTOM_FIELDS] as Route,
            { modelId: props.modelId },
          ),
        },
        icon: IconProp.TableCells,
      },
      {
        // Who joined or left the team, and what it may do, and who changed it.
        link: {
          title: "Audit Logs",
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.TEAM_VIEW_AUDIT_LOGS] as Route,
            { modelId: props.modelId },
          ),
        },
        icon: IconProp.ClipboardDocumentList,
      },
      {
        link: {
          title: "Delete Team",
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.TEAM_VIEW_DELETE] as Route,
            { modelId: props.modelId },
          ),
        },
        icon: IconProp.Trash,
        className: "danger-on-hover",
      },
    ],
  });

  addDeveloperSideMenuSection(sections, {
    modelType: TeamModel,
    scope: DeveloperDocsScope.View,
    modelId: props.modelId,
  });

  return <SideMenu sections={sections} />;
};

export default TeamViewSideMenu;
