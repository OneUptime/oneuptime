import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import { BadgeType } from "Common/UI/Components/Badge/Badge";
import SideMenu, {
  SideMenuSectionProps,
} from "Common/UI/Components/SideMenu/SideMenu";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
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
      slack: PageMap.INCIDENTS_WORKSPACE_CONNECTION_SLACK,
      microsoftTeams: PageMap.INCIDENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
      mattermost: PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATTERMOST,
      matrix: PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATRIX,
      connect: PageMap.INCIDENTS_WORKSPACE_CONNECTIONS,
    });

  /*
   * Active: in a state above the project's resolved state - a state placed
   * after it counts as resolved (Common/Utils/ResolvedState). The badge
   * counts once the states are read.
   */
  const { unresolvedStateIds } = useUnresolvedStateIds("incident");

  const sections: SideMenuSectionProps[] = [
    {
      title: "Overview",
      items: [
        {
          link: {
            title: "All Incidents",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS] as Route,
            ),
          },
          icon: IconProp.List,
        },
        {
          link: {
            title: "Active Incidents",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.UNRESOLVED_INCIDENTS] as Route,
            ),
          },
          icon: IconProp.Alert,
          badgeType: BadgeType.DANGER,
          modelType: Incident,
          countQuery: unresolvedStateIds
            ? ({
                projectId: props.project?._id,
                currentIncidentStateId: new Includes(
                  unresolvedStateIds.map((stateId: ObjectID) => {
                    return stateId.toString();
                  }),
                ),
              } as any)
            : undefined,
        },
        /*
         * Every incident's postmortem in one list: where each stands and
         * who owns it, filtered by owner, severity or status - which are
         * still owed, across every incident.
         */
        {
          link: {
            title: "Postmortems",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_POSTMORTEMS] as Route,
            ),
          },
          icon: IconProp.DocumentText,
        },
        /*
         * What the postmortems say the team will do, across every incident:
         * who owns each and when it is due - the open ones, to see done
         * (#6801).
         */
        {
          link: {
            title: "Action Items",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENT_ACTION_ITEMS] as Route,
            ),
          },
          icon: IconProp.CheckCircle,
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
              RouteMap[PageMap.INCIDENT_EPISODES] as Route,
            ),
          },
          icon: IconProp.SquareStack3D,
        },
        {
          link: {
            title: "Active Episodes",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.UNRESOLVED_INCIDENT_EPISODES] as Route,
            ),
          },
          icon: IconProp.BellAlert,
          badgeType: BadgeType.DANGER,
          modelType: IncidentEpisode,
          countQuery: {
            projectId: props.project?._id,
            resolvedAt: null,
          } as any,
        },
      ],
    },
    /*
     * Everything OneUptime AI does for incidents, in one place: what it
     * learned (Insights), what it did (Logs) and how it is set up
     * (Settings, whose More settings hold the rules for which incidents it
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
              RouteMap[PageMap.INCIDENTS_AI_INSIGHTS] as Route,
            ),
          },
          icon: IconProp.LightBulb,
        },
        {
          link: {
            title: "Activity",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_AI_LOGS] as Route,
            ),
          },
          icon: IconProp.Bolt,
        },
        {
          link: {
            title: "Settings",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_AI] as Route,
            ),
          },
          icon: IconProp.Settings,
        },
      ],
    },
    ...(workspaceSection ? [workspaceSection] : []),
    /*
     * Every "when an incident looks like X, do Y" page lives here. Collapsed by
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
              RouteMap[PageMap.INCIDENTS_SETTINGS_ALL_RULES] as Route,
            ),
          },
          icon: IconProp.Play,
        },
        {
          link: {
            title: "Grouping Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_GROUPING_RULES] as Route,
            ),
          },
          icon: IconProp.Filter,
        },
        {
          link: {
            title: "On-Call Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_ON_CALL_RULES] as Route,
            ),
          },
          icon: IconProp.Call,
        },
        {
          link: {
            title: "Owner Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_OWNER_RULES] as Route,
            ),
          },
          activeRoutes: [
            RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.INCIDENTS_SETTINGS_EPISODE_OWNER_RULE_VIEW
              ] as Route,
            ),
          ],
          icon: IconProp.User,
        },
        {
          link: {
            title: "Runbook Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_RUNBOOK_RULES] as Route,
            ),
          },
          icon: IconProp.BookOpen,
        },
        {
          link: {
            title: "Privacy Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_PRIVACY_RULES] as Route,
            ),
          },
          activeRoutes: [
            RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.INCIDENTS_SETTINGS_EPISODE_PRIVACY_RULE_VIEW
              ] as Route,
            ),
          ],
          icon: IconProp.Lock,
        },
        {
          link: {
            title: "Label Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_LABEL_RULES] as Route,
            ),
          },
          activeRoutes: [
            RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.INCIDENTS_SETTINGS_EPISODE_LABEL_RULE_VIEW
              ] as Route,
            ),
          ],
          icon: IconProp.Tag,
        },
        {
          link: {
            title: "SLA Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_SLA_RULES] as Route,
            ),
          },
          icon: IconProp.Clock,
        },
        {
          link: {
            title: "Reminder Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_REMINDER_RULES] as Route,
            ),
          },
          icon: IconProp.Bell,
        },
        /*
         * Who changed the rules above, what and when (#10462): most of them
         * have no page of their own to hold their history.
         */
        {
          link: {
            title: "Audit Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_RULES_AUDIT_LOGS] as Route,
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
              RouteMap[PageMap.INCIDENTS_SETTINGS_LIFECYCLE] as Route,
            ),
          },
          activeRoutes: [
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_STATE] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_SEVERITY] as Route,
            ),
          ],
          icon: IconProp.ArrowCircleRight,
        },
        {
          link: {
            title: "Templates & Notes",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_TEMPLATES_AND_NOTES] as Route,
            ),
          },
          activeRoutes: [
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_TEMPLATES] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_TEMPLATES_VIEW] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES_VIEW] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.INCIDENTS_SETTINGS_PUBLIC_NOTE_APPROVAL
              ] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.INCIDENTS_SETTINGS_SUBSCRIBER_NOTIFICATIONS
              ] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES
              ] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES_VIEW
              ] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_POSTMORTEM_STATUSES] as Route,
            ),
          ],
          icon: IconProp.Template,
        },
        {
          link: {
            title: "Fields & Workflow",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_FIELDS_AND_WORKFLOW] as Route,
            ),
          },
          activeRoutes: [
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_CUSTOM_FIELDS] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_ROLES] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_MEASUREMENTS] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_LINKED_ALERTS] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_EPISODE_MEMBERSHIP] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_ON_CALL_POLICY] as Route,
            ),
          ],
          icon: IconProp.TableCells,
        },
        /*
         * How incident and episode numbers look (the INC- in INC-42) and
         * which comes next: a page of its own, named for what it holds. It
         * was More Settings, then Number Prefix.
         */
        {
          link: {
            title: "Numbering",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_NUMBERING] as Route,
            ),
          },
          icon: IconProp.Hashtag,
        },
        /*
         * How long a resolved incident is kept before it is deleted (issue
         * #6903). Named as the telemetry page is, under Project Settings.
         */
        {
          link: {
            title: "Data Retention",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INCIDENTS_SETTINGS_RETENTION] as Route,
            ),
          },
          icon: IconProp.Archive,
        },
      ],
    },
  ];

  addDeveloperSideMenuSection(sections, {
    modelType: Incident,
    scope: DeveloperDocsScope.List,
  });

  return <SideMenu sections={sections} />;
};

export default DashboardSideMenu;
