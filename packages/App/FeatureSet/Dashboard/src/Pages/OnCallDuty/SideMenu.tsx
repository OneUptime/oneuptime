import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import Link from "Common/Types/Link";
import SideMenu, {
  SideMenuSectionProps,
} from "Common/UI/Components/SideMenu/SideMenu";
import Navigation from "Common/UI/Utils/Navigation";
import React, { ReactElement } from "react";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import { addDeveloperSideMenuSection } from "../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import { DeveloperDocsScope } from "../../Components/DeveloperDocs/DeveloperDocsPages";
import { useWorkspaceSideMenuSection } from "../../Components/Workspace/WorkspaceSideMenuSection";

const DashboardSideMenu: () => JSX.Element = (): ReactElement => {
  let subItemMenuLink: Link | undefined = undefined;

  if (
    Navigation.isOnThisPage(
      RouteMap[PageMap.ON_CALL_DUTY_EXECUTION_LOGS_TIMELINE]!,
    )
  ) {
    subItemMenuLink = {
      title: "Timeline",
      to: Navigation.getCurrentRoute(),
    };
  }

  /*
   * Only the chat workspaces this project has connected, or one entry to
   * connect one when it has none (WorkspaceSideMenuSection.ts).
   */
  const workspaceSection: SideMenuSectionProps | null =
    useWorkspaceSideMenuSection({
      slack: PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_SLACK,
      microsoftTeams: PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
      mattermost: PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATTERMOST,
      matrix: PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATRIX,
      connect: PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTIONS,
    });

  const sections: SideMenuSectionProps[] = [
    {
      title: "Policies",
      items: [
        {
          link: {
            title: "On-Call Policies",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALL_DUTY_POLICIES] as Route,
            ),
          },
          activeRoutes: [
            new Route(
              RouteUtil.populateRouteParams(
                RouteMap[PageMap.ON_CALL_DUTY_ROOT] as Route,
              )
                .toString()
                .replace(/\/\*$/, ""),
            ),
          ],
          icon: IconProp.Call,
        },
        /*
         * Readiness sits directly under Policies rather than in "Advanced"
         * because the whole point of the page is that an unreachable responder
         * must be impossible to miss. The compliance report it replaces was
         * buried two products away, under Teams, and off by default — which is
         * precisely why nobody found out they could not be paged.
         */
        {
          link: {
            title: "Readiness",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALL_DUTY_READINESS] as Route,
            ),
          },
          icon: IconProp.ShieldCheck,
        },
        /*
         * The policies that answer a phone number, beside the policies that
         * page. It was a section of its own, "Incoming Calls" (#9216).
         */
        {
          link: {
            title: "Incoming Call Policies",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICIES] as Route,
            ),
          },
          icon: IconProp.IncomingCall,
        },
      ],
    },
    {
      title: "Schedules",
      items: [
        {
          link: {
            title: "On-Call Schedules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALL_DUTY_SCHEDULES] as Route,
            ),
          },
          icon: IconProp.Calendar,
        },
        /*
         * Every schedule on one week / month grid. Directly under the list
         * it visualises, since "who is on call across all of these" is the
         * question the list cannot answer.
         */
        {
          link: {
            title: "Schedule Timeline",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALL_DUTY_SCHEDULE_TIMELINE] as Route,
            ),
          },
          icon: IconProp.Timeline,
        },
        /*
         * Who covers for whom while someone is away, for every policy at
         * once. It changes who the schedules page, so it sits with them,
         * beside the timeline that draws the cover (#9701); it was the first
         * entry of the folded Advanced section, a click away from where
         * people look for it. Its address is the same, so links to it work.
         */
        {
          link: {
            title: "User Overrides",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALL_DUTY_POLICY_USER_OVERRIDES] as Route,
            ),
          },
          // Two arrows: one person takes the other's place.
          icon: IconProp.Condition,
        },
        /*
         * The days a team does not work, kept once (#12639): a layer can be
         * off on them, and a rule can leave them out of its working hours.
         * Beside User Overrides, the other way a schedule leaves someone off.
         */
        {
          link: {
            title: "Holiday Calendars",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALL_DUTY_HOLIDAY_CALENDARS] as Route,
            ),
          },
          icon: IconProp.Sun,
        },
        /*
         * Next to the schedules it exports: the project-wide feed and the
         * pointers to the personal and per-schedule links live here.
         */
        {
          link: {
            title: "Calendar Feeds",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALL_DUTY_CALENDAR_FEEDS] as Route,
            ),
          },
          icon: IconProp.Link,
        },
      ],
    },
    {
      title: "Advanced",
      items: [
        {
          link: {
            title: "Execution Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALL_DUTY_EXECUTION_LOGS] as Route,
            ),
          },
          icon: IconProp.Logs,
          subItemIcon: IconProp.Clock,
          subItemLink: subItemMenuLink,
        },
        /*
         * The way back to archived on-call policies, which the policy list
         * leaves out. Named for what it holds: out of the Policies section,
         * a bare "Archived" would not say which of this menu's things it
         * lists.
         */
        {
          link: {
            title: "Archived Policies",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALL_DUTY_POLICIES_ARCHIVED] as Route,
            ),
          },
          icon: IconProp.Archive,
        },
      ],
    },
    {
      title: "Reports",
      items: [
        {
          link: {
            title: "User On-Call Time",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALLDUTY_USER_TIME_LOGS] as Route,
            ),
          },
          icon: IconProp.Clock,
        },
      ],
    },
    ...(workspaceSection ? [workspaceSection] : []),
    {
      title: "Settings",
      defaultCollapsed: true,
      items: [
        {
          link: {
            title: "Custom Fields",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALL_DUTY_SETTINGS_CUSTOM_FIELDS] as Route,
            ),
          },
          icon: IconProp.TableCells,
        },
        {
          link: {
            title: "Label Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALL_DUTY_SETTINGS_LABEL_RULES] as Route,
            ),
          },
          activeRoutes: [
            RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.ON_CALL_DUTY_SETTINGS_SCHEDULE_LABEL_RULE_VIEW
              ] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[
                PageMap
                  .ON_CALL_DUTY_SETTINGS_INCOMING_CALL_POLICY_LABEL_RULE_VIEW
              ] as Route,
            ),
          ],
          icon: IconProp.Tag,
        },
        {
          link: {
            title: "Owner Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALL_DUTY_SETTINGS_OWNER_RULES] as Route,
            ),
          },
          activeRoutes: [
            RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.ON_CALL_DUTY_SETTINGS_SCHEDULE_OWNER_RULE_VIEW
              ] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[
                PageMap
                  .ON_CALL_DUTY_SETTINGS_INCOMING_CALL_POLICY_OWNER_RULE_VIEW
              ] as Route,
            ),
          ],
          icon: IconProp.User,
        },
        {
          link: {
            title: "SMS & Call Limits",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALL_DUTY_SETTINGS_MESSAGE_LIMITS] as Route,
            ),
          },
          icon: IconProp.Gauge,
        },
      ],
    },
  ];

  addDeveloperSideMenuSection(sections, {
    modelType: OnCallDutyPolicy,
    scope: DeveloperDocsScope.List,
  });

  return <SideMenu sections={sections} />;
};

export default DashboardSideMenu;
