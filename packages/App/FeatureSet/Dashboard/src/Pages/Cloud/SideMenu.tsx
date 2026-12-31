import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import Query from "Common/Types/BaseDatabase/Query";
import { CloudSavingsActionStatus } from "Common/Types/Cloud/CloudSavingsAction";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import { BadgeType } from "Common/UI/Components/Badge/Badge";
import SideMenu, {
  SideMenuItemProps,
  SideMenuSectionProps,
} from "Common/UI/Components/SideMenu/SideMenu";
import ProjectUtil from "Common/UI/Utils/Project";
import React, { FunctionComponent, ReactElement } from "react";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import CloudSavingsAction from "Common/Models/DatabaseModels/CloudSavingsAction";
import { addDeveloperSideMenuSection } from "../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import { DeveloperDocsScope } from "../../Components/DeveloperDocs/DeveloperDocsPages";

/*
 * Beside Savings, how many changes for a saving wait for an owner's approval
 * (#12553), in amber, as Data Security's AI counts its proposals: nothing
 * broke, someone is asked. A person's Apply on a resource they don't own
 * waits there, and so does every saving OneUptime AI proposes, while the
 * Savings page is the only place that lists them.
 */
export function getSavingsWaitingCount():
  | Pick<SideMenuItemProps, "modelType" | "countQuery" | "badgeType">
  | undefined {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  if (!projectId) {
    return undefined;
  }

  return {
    modelType: CloudSavingsAction,
    countQuery: {
      projectId: projectId,
      status: CloudSavingsActionStatus.Proposed,
    } as Query<CloudSavingsAction>,
    badgeType: BadgeType.WARNING,
  };
}

/*
 * Cloud: the AWS accounts, Azure subscriptions and Google Cloud projects
 * connected to OneUptime, every resource in them, and what they cost. The
 * apps that managed app and container platforms run (ECS, Cloud Run, App
 * Service, ...) are App Platforms' (Pages/AppPlatforms/SideMenu).
 */
const CloudSideMenu: FunctionComponent = (): ReactElement => {
  const sections: SideMenuSectionProps[] = [
    {
      title: "Cloud",
      items: [
        /*
         * Where Cloud opens: every account at a glance - what needs
         * attention now, what the month costs, what could be saved. While
         * there is no account, what Cloud gives and the way to connect one.
         */
        {
          link: {
            title: "Overview",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_OVERVIEW] as Route,
            ),
          },
          icon: IconProp.Home,
        },
        /*
         * The AWS accounts, Azure subscriptions and Google Cloud projects
         * the connections read, each with its resources, costs, changes
         * and map.
         */
        {
          link: {
            title: "Accounts",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_ACCOUNTS] as Route,
            ),
          },
          icon: IconProp.Cloud,
        },
        /*
         * Every resource in the accounts - virtual machines, load balancers,
         * buckets, managed databases, queues - read by a connection, or from
         * the provider's own monitoring (Azure Monitor, CloudWatch, Cloud
         * Monitoring) by a collector.
         */
        {
          link: {
            title: "All Resources",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_MONITORED_RESOURCES] as Route,
            ),
          },
          icon: IconProp.List,
        },
        /*
         * Connecting another account: AWS, Azure and Google Cloud, in a few
         * clicks, read on a schedule with read-only access.
         */
        {
          link: {
            title: "Connect",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_CONNECT] as Route,
            ),
          },
          icon: IconProp.Link,
        },
      ],
    },
    /*
     * What the accounts cost, from each cloud's own billing, and who spent
     * it (cost groups); the ways to spend less, from each cloud's own
     * recommender; and the budgets that alert before a month costs more
     * than it should.
     */
    {
      title: "Spend",
      items: [
        {
          link: {
            title: "Costs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_COSTS] as Route,
            ),
          },
          icon: IconProp.Billing,
        },
        /*
         * Who spent it: the spend sorted into teams, products and cost
         * centers by cost views and their groups, and the custom line items
         * added to it for chargeback.
         */
        {
          link: {
            title: "Cost Groups",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_COST_GROUPS] as Route,
            ),
          },
          activeRoutes: [
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_COST_GROUP_VIEW] as Route,
            ),
          ],
          icon: IconProp.RectangleStack,
        },
        {
          link: {
            title: "Savings",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_SAVINGS] as Route,
            ),
          },
          icon: IconProp.ArrowTrendingDown,
          ...(getSavingsWaitingCount() || {}),
        },
        /*
         * The Savings Plans, reservations and committed use discounts:
         * when each ends, what it covers, and what to renew or buy.
         */
        {
          link: {
            title: "Commitments",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_COMMITMENTS] as Route,
            ),
          },
          icon: IconProp.Calendar,
        },
        /*
         * Off-hours schedules (#11010): non-production resources stopped
         * outside working hours, and started again.
         */
        {
          link: {
            title: "Schedules (off-hours schedules)",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_SCHEDULES] as Route,
            ),
          },
          icon: IconProp.Moon,
        },
        {
          link: {
            title: "Budgets",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_BUDGETS] as Route,
            ),
          },
          icon: IconProp.Wallet,
        },
        /*
         * What the spend is on course to cost in the months ahead, for
         * everything, an account, a cost group or a service - from the
         * history's trend and season - with a what-if, and saved as a
         * yearly budget's plan (#11008).
         */
        {
          link: {
            title: "Forecast",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_FORECAST] as Route,
            ),
          },
          icon: IconProp.ArrowTrendingUp,
        },
        /*
         * The tags every resource must carry, how much of the spend carries
         * them, and the new resources created without them (#11012).
         */
        {
          link: {
            title: "Tags",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_TAGS] as Route,
            ),
          },
          icon: IconProp.Hashtag,
        },
        /*
         * Scheduled cost reports (#11009): what the clouds cost, emailed
         * weekly or monthly to each team, and posted to Slack and
         * Microsoft Teams.
         */
        {
          link: {
            title: "Reports",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_REPORTS] as Route,
            ),
          },
          icon: IconProp.DocumentChartBar,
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
              RouteMap[PageMap.CLOUD_SETTINGS_OWNER_RULES] as Route,
            ),
          },
          icon: IconProp.User,
        },
        {
          link: {
            title: "Label Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_SETTINGS_LABEL_RULES] as Route,
            ),
          },
          icon: IconProp.Tag,
        },
        // The cost basis the pages open on, and when commitments alert.
        {
          link: {
            title: "Cost Settings",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_SETTINGS_COSTS] as Route,
            ),
          },
          icon: IconProp.Settings,
        },
        // What OneUptime AI may do with a saving on its own (#11010).
        {
          link: {
            title: "Savings AI Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_SETTINGS_SAVINGS_AI_RULES] as Route,
            ),
          },
          icon: IconProp.Brain,
        },
      ],
    },
    /*
     * The way back to archived cloud resources, which the list leaves out.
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
              RouteMap[PageMap.CLOUD_ARCHIVED] as Route,
            ),
          },
          icon: IconProp.Archive,
        },
      ],
    },
  ];

  addDeveloperSideMenuSection(sections, {
    modelType: CloudResource,
    scope: DeveloperDocsScope.List,
    parentPageKey: PageMap.CLOUD_MONITORED_RESOURCES,
  });

  return <SideMenu sections={sections} />;
};

export default CloudSideMenu;
