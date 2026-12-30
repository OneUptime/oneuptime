import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import { BadgeType } from "Common/UI/Components/Badge/Badge";
import SideMenu, {
  SideMenuSectionProps,
} from "Common/UI/Components/SideMenu/SideMenu";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertEpisode from "Common/Models/DatabaseModels/AlertEpisode";
import Project from "Common/Models/DatabaseModels/Project";
import React, { FunctionComponent, ReactElement } from "react";
import { addDeveloperSideMenuSection } from "../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import { DeveloperDocsScope } from "../../Components/DeveloperDocs/DeveloperDocsPages";
import { useWorkspaceSideMenuSection } from "../../Components/Workspace/WorkspaceSideMenuSection";
import useUnresolvedStateIds from "../../Components/EventView/useUnresolvedStateIds";
import Includes from "Common/Types/BaseDatabase/Includes";
import ObjectID from "Common/Types/ObjectID";

export interface ComponentProps {
  project?: Project | undefined;
}

const DashboardSideMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  /*
   * Only the chat workspaces this project has connected, or one entry to
   * connect one when it has none (WorkspaceSideMenuSection.ts).
   */
  const workspaceSection: SideMenuSectionProps | null =
    useWorkspaceSideMenuSection({
      slack: PageMap.ALERTS_WORKSPACE_CONNECTION_SLACK,
      microsoftTeams: PageMap.ALERTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
      mattermost: PageMap.ALERTS_WORKSPACE_CONNECTION_MATTERMOST,
      matrix: PageMap.ALERTS_WORKSPACE_CONNECTION_MATRIX,
      connect: PageMap.ALERTS_WORKSPACE_CONNECTIONS,
    });

  /*
   * Active: in a state above the project's resolved state - a state placed
   * after it counts as resolved (Common/Utils/ResolvedState). The badge
   * counts once the states are read.
   */
  const { unresolvedStateIds } = useUnresolvedStateIds("alert");

  const sections: SideMenuSectionProps[] = [
    {
      title: "Alerts",
      items: [
        {
          link: {
            title: "All Alerts",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS] as Route,
            ),
          },
          icon: IconProp.List,
        },
        {
          link: {
            title: "Active Alerts",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.UNRESOLVED_ALERTS] as Route,
            ),
          },
          icon: IconProp.ExclaimationCircle,
          badgeType: BadgeType.DANGER,
          modelType: Alert,
          countQuery: unresolvedStateIds
            ? ({
                projectId: props.project?._id,
                currentAlertStateId: new Includes(
                  unresolvedStateIds.map((stateId: ObjectID) => {
                    return stateId.toString();
                  }),
                ),
              } as any)
            : undefined,
        },
      ],
    },
    {
      title: "Episodes",
      items: [
        {
          link: {
            title: "All Episodes",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERT_EPISODES] as Route,
            ),
          },
          icon: IconProp.SquareStack,
        },
        {
          link: {
            title: "Active Episodes",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.UNRESOLVED_ALERT_EPISODES] as Route,
            ),
          },
          icon: IconProp.BellAlert,
          badgeType: BadgeType.WARNING,
          modelType: AlertEpisode,
          countQuery: {
            projectId: props.project?._id,
            resolvedAt: null,
          } as any,
        },
      ],
    },
    /*
     * Everything OneUptime AI does for alerts, in one place: what it
     * learned (Insights), what it did (Logs) and how it is set up
     * (Settings, whose More settings hold the rules for which alerts it
     * investigates and fixes - they had a page of their own). Folded down
     * to its title until opened, like the AI section of every menu
     * (SideMenuSectionState.ts), and open by itself on its pages.
     */
    {
      title: "AI",
      items: [
        {
          link: {
            title: "Insights",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_AI_INSIGHTS] as Route,
            ),
          },
          icon: IconProp.LightBulb,
        },
        {
          link: {
            title: "Activity",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_AI_LOGS] as Route,
            ),
          },
          icon: IconProp.Bolt,
        },
        {
          link: {
            title: "Settings",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_AI] as Route,
            ),
          },
          icon: IconProp.Settings,
        },
      ],
    },
    ...(workspaceSection ? [workspaceSection] : []),
    /*
     * Every "when an alert looks like X, do Y" page lives here. Collapsed by
     * default because these are set up once and rarely revisited, and left
     * expanded they pushed Settings off the bottom of the menu card.
     */
    {
      title: "Rules",
      defaultCollapsed: true,
      items: [
        {
          link: {
            title: "All Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_ALL_RULES] as Route,
            ),
          },
          icon: IconProp.Play,
        },
        {
          link: {
            title: "Grouping Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_GROUPING_RULES] as Route,
            ),
          },
          icon: IconProp.Filter,
        },
        {
          link: {
            title: "On-Call Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_ON_CALL_RULES] as Route,
            ),
          },
          icon: IconProp.Call,
        },
        // Which alerts have an incident declared from them.
        {
          link: {
            title: "Incident Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_INCIDENT_RULES] as Route,
            ),
          },
          icon: IconProp.ArrowTrendingUp,
        },
        {
          link: {
            title: "Owner Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_OWNER_RULES] as Route,
            ),
          },
          activeRoutes: [
            RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.ALERTS_SETTINGS_EPISODE_OWNER_RULE_VIEW
              ] as Route,
            ),
          ],
          icon: IconProp.User,
        },
        {
          link: {
            title: "Runbook Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_RUNBOOK_RULES] as Route,
            ),
          },
          icon: IconProp.BookOpen,
        },
        {
          link: {
            title: "Privacy Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_PRIVACY_RULES] as Route,
            ),
          },
          activeRoutes: [
            RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.ALERTS_SETTINGS_EPISODE_PRIVACY_RULE_VIEW
              ] as Route,
            ),
          ],
          icon: IconProp.Lock,
        },
        {
          link: {
            title: "Label Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_LABEL_RULES] as Route,
            ),
          },
          activeRoutes: [
            RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.ALERTS_SETTINGS_EPISODE_LABEL_RULE_VIEW
              ] as Route,
            ),
          ],
          icon: IconProp.Tag,
        },
        {
          link: {
            title: "Reminder Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_REMINDER_RULES] as Route,
            ),
          },
          icon: IconProp.Bell,
        },
        // Who changed the rules above, what and when (#10290).
        {
          link: {
            title: "Audit Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_RULES_AUDIT_LOGS] as Route,
            ),
          },
          icon: IconProp.ClipboardDocumentList,
        },
      ],
    },
    {
      title: "Settings",
      defaultCollapsed: true,
      items: [
        /*
         * Consolidated tabbed Settings pages (#11674): every legacy route
         * remains live as a tab deep link via activeRoutes below.
         */
        {
          link: {
            title: "States & Severities",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_LIFECYCLE] as Route,
            ),
          },
          activeRoutes: [
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_STATE] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_SEVERITY] as Route,
            ),
          ],
          icon: IconProp.ArrowCircleRight,
        },
        {
          link: {
            title: "Templates & Fields",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_TEMPLATES_AND_FIELDS] as Route,
            ),
          },
          activeRoutes: [
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES_VIEW] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_CUSTOM_FIELDS] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_MEASUREMENTS] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_EPISODE_MEMBERSHIP] as Route,
            ),
          ],
          icon: IconProp.TableCells,
        },
        // How alert and episode numbers look (ALT-42) and which comes next.
        {
          link: {
            title: "Numbering",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_NUMBERING] as Route,
            ),
          },
          icon: IconProp.Hashtag,
        },
        // How long a resolved alert is kept before it is deleted (issue #6903).
        {
          link: {
            title: "Data Retention",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ALERTS_SETTINGS_RETENTION] as Route,
            ),
          },
          icon: IconProp.Archive,
        },
      ],
    },
  ];

  addDeveloperSideMenuSection(sections, {
    modelType: Alert,
    scope: DeveloperDocsScope.List,
  });

  return <SideMenu sections={sections} />;
};

export default DashboardSideMenu;
