import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import { BadgeType } from "Common/UI/Components/Badge/Badge";
import SideMenu, {
  SideMenuSectionProps,
} from "Common/UI/Components/SideMenu/SideMenu";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Project from "Common/Models/DatabaseModels/Project";
import NotOperationalMonitorQuery from "Common/Utils/Monitor/NotOperationalMonitorQuery";
import React, { FunctionComponent, ReactElement } from "react";
import { addDeveloperSideMenuSection } from "../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import { DeveloperDocsScope } from "../../Components/DeveloperDocs/DeveloperDocsPages";
import { useWorkspaceSideMenuSection } from "../../Components/Workspace/WorkspaceSideMenuSection";

export interface ComponentProps {
  project?: Project | undefined;
}

/*
 * How close together each of the menu's four counts may come while monitors
 * change (#12671). In an outage monitors change every few seconds, and at
 * the live rows' pace (LIVE_ROWS_MIN_INTERVAL_IN_MS, 5 s) the four counts
 * asked 48 times a minute on every open Monitors page; at the status strip's
 * pace over the list (MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS), 8. A
 * change made from a list still counts them at once (SideMenuCountRefresh).
 *
 * They stay four counts rather than one grouped count (countByGroup): each
 * reads only an index that holds what it counts - Disabled, Probes
 * Disconnected and No Probe Enabled their partial indexes, Not Operational
 * the monitors in the project's statuses that are not operational
 * (Models/DatabaseModels/Monitor, NotOperationalMonitorQuery). A count
 * grouped by all four columns would read every unarchived monitor of the
 * project instead, every time.
 */
export const MONITORS_MENU_COUNT_MIN_INTERVAL_IN_MS: number = 30 * 1000;

const DashboardSideMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  /*
   * Only the chat workspaces this project has connected, or one entry to
   * connect one when it has none (WorkspaceSideMenuSection.ts).
   */
  const workspaceSection: SideMenuSectionProps | null =
    useWorkspaceSideMenuSection({
      slack: PageMap.MONITORS_WORKSPACE_CONNECTION_SLACK,
      microsoftTeams: PageMap.MONITORS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
      mattermost: PageMap.MONITORS_WORKSPACE_CONNECTION_MATTERMOST,
      matrix: PageMap.MONITORS_WORKSPACE_CONNECTION_MATRIX,
      connect: PageMap.MONITORS_WORKSPACE_CONNECTIONS,
    });

  const sections: SideMenuSectionProps[] = [
    {
      title: "Monitors",
      items: [
        {
          link: {
            title: "All Monitors",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS] as Route,
            ),
          },
          icon: IconProp.List,
        },
        ...(props.project?.isFeatureFlagMonitorGroupsEnabled
          ? [
              {
                link: {
                  title: "Monitor Groups",
                  to: RouteUtil.populateRouteParams(
                    RouteMap[PageMap.MONITOR_GROUPS] as Route,
                  ),
                },
                icon: IconProp.Squares,
              },
            ]
          : []),
        /*
         * Monitors someone disabled on purpose. A choice, not a fault, so it
         * sits with the monitors rather than under Attention Required, and
         * its count is grey with the pause icon the monitor's own banner
         * shows (DisabledWarning). A red count that never goes away taught
         * people to ignore red (#9126).
         */
        {
          link: {
            title: "Disabled",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS_DISABLED] as Route,
            ),
          },
          icon: IconProp.Pause,
          badgeType: BadgeType.PAUSED,
          modelType: Monitor,
          countMinIntervalInMs: MONITORS_MENU_COUNT_MIN_INTERVAL_IN_MS,
          countQuery: {
            projectId: props.project?._id,
            isArchived: false,
            disableActiveMonitoring: true,
          },
        },
      ],
    },
    {
      title: "Attention Required",
      items: [
        {
          link: {
            title: "Not Operational",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS_INOPERATIONAL] as Route,
            ),
          },
          icon: IconProp.Alert,
          badgeType: BadgeType.DANGER,
          modelType: Monitor,
          countMinIntervalInMs: MONITORS_MENU_COUNT_MIN_INTERVAL_IN_MS,
          // What the list shows: monitors with monitoring off are Disabled.
          countQuery: {
            projectId: props.project?._id,
            ...NotOperationalMonitorQuery.getQuery(props.project?._id),
          },
        },
        {
          link: {
            title: "Probes Disconnected",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS_PROBE_DISCONNECTED] as Route,
            ),
          },
          icon: IconProp.NoSignal,
          badgeType: BadgeType.DANGER,
          modelType: Monitor,
          countMinIntervalInMs: MONITORS_MENU_COUNT_MIN_INTERVAL_IN_MS,
          countQuery: {
            projectId: props.project?._id,
            isArchived: false,
            isAllProbesDisconnectedFromThisMonitor: true,
          },
        },
        /*
         * Monitors no enabled probe checks: every probe of theirs is
         * disabled, or they have none. It was "Probe Disabled", which read
         * as one probe being switched off (#9126). The same words as the
         * monitor's own badge (MonitorRowStatus).
         */
        {
          link: {
            title: "No Probe Enabled",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS_PROBE_DISABLED] as Route,
            ),
          },
          icon: IconProp.EyeSlash,
          badgeType: BadgeType.DANGER,
          modelType: Monitor,
          countMinIntervalInMs: MONITORS_MENU_COUNT_MIN_INTERVAL_IN_MS,
          countQuery: {
            projectId: props.project?._id,
            isArchived: false,
            isNoProbeEnabledOnThisMonitor: true,
          },
        },
      ],
    },
    ...(workspaceSection ? [workspaceSection] : []),
    /*
     * Rules run by themselves once written, so they fold away under a
     * section of their own, as Incidents, Alerts and Maintenance file
     * theirs. Their addresses did not move (settings/owner-rules), as
     * Incidents' did not, so bookmarks keep working.
     */
    {
      title: "Rules",
      defaultCollapsed: true,
      items: [
        {
          link: {
            title: "Owner Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS_SETTINGS_OWNER_RULES] as Route,
            ),
          },
          icon: IconProp.User,
        },
        {
          link: {
            title: "Label Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS_SETTINGS_LABEL_RULES] as Route,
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
            title: "Audit Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS_SETTINGS_RULES_AUDIT_LOGS] as Route,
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
        {
          link: {
            title: "Monitor Status",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS_SETTINGS] as Route,
            ),
          },
          icon: IconProp.AltGlobe,
        },
        {
          link: {
            title: "Custom Fields",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS_SETTINGS_CUSTOM_FIELDS] as Route,
            ),
          },
          icon: IconProp.TableCells,
        },
        {
          link: {
            title: "Outbound Monitor Secrets",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS_SETTINGS_SECRETS] as Route,
            ),
          },
          icon: IconProp.Lock,
        },
        {
          link: {
            title: "Inbound Webhook Secrets",
            to: RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.MONITORS_SETTINGS_INCOMING_REQUEST_SECRETS
              ] as Route,
            ),
          },
          icon: IconProp.Key,
        },
        {
          link: {
            title: "Templates",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS_SETTINGS_TEMPLATES] as Route,
            ),
          },
          icon: IconProp.Template,
        },
        {
          link: {
            title: "Probes",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS_SETTINGS_PROBES] as Route,
            ),
          },
          icon: IconProp.Signal,
        },
      ],
    },
    /*
     * The way back to archived monitors, which the list leaves out. Few visits
     * need it, so it waits in Advanced: folded away until opened, and open by
     * itself on the Archived page.
     */
    {
      title: "Advanced",
      items: [
        {
          link: {
            title: "Archived",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.MONITORS_ARCHIVED] as Route,
            ),
          },
          icon: IconProp.Archive,
        },
      ],
    },
  ];

  addDeveloperSideMenuSection(sections, {
    modelType: Monitor,
    scope: DeveloperDocsScope.List,
  });

  return <SideMenu sections={sections} />;
};

export default DashboardSideMenu;
