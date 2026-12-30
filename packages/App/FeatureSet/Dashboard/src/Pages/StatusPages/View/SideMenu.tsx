import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import SideMenu from "Common/UI/Components/SideMenu/SideMenu";
import SideMenuItem from "Common/UI/Components/SideMenu/SideMenuItem";
import SideMenuSection from "Common/UI/Components/SideMenu/SideMenuSection";
import ProjectUtil from "Common/UI/Utils/Project";
import Project from "Common/Models/DatabaseModels/Project";
import React, { FunctionComponent, ReactElement } from "react";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import { getDeveloperSideMenuSection } from "../../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import { DeveloperDocsScope } from "../../../Components/DeveloperDocs/DeveloperDocsPages";

export interface ComponentProps {
  modelId: ObjectID;
}

const DashboardSideMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const project: Project | null = ProjectUtil.getCurrentProject();

  return (
    <SideMenu>
      {/*
       * "Overview", as an incident's, an alert's, a maintenance event's and
       * a monitor's menus open (it said "Basic" until #9130).
       */}
      <SideMenuSection title="Overview">
        <SideMenuItem
          link={{
            title: "Overview",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STATUS_PAGE_VIEW] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Info}
        />

        <SideMenuItem
          link={{
            title: "Announcements",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STATUS_PAGE_VIEW_ANNOUNCEMENTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Announcement}
        />
        <SideMenuItem
          link={{
            title: "Owners",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STATUS_PAGE_VIEW_OWNERS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Team}
        />
      </SideMenuSection>

      {/*
       * Groups used to have a page of their own beside the resources one; the
       * hierarchy and the monitors inside it are now the same screen, so
       * splitting them in the menu would be sending people to two halves of
       * something that no longer has halves.
       */}
      <SideMenuSection title="Resources">
        <SideMenuItem
          link={{
            title: project?.isFeatureFlagMonitorGroupsEnabled
              ? "Resources"
              : "Monitors",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STATUS_PAGE_VIEW_RESOURCES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.AltGlobe}
        />
      </SideMenuSection>

      {/*
       * What the page shows (Overview, Resources) is what this menu is opened
       * for, so those two start open. Every section after them folds down to
       * its title until opened, and opens by itself on its own pages:
       *
       *  - Rules: the monitor rules that fill the page. A rule is written
       *    once and then runs by itself, putting every monitor that matches
       *    into its group as monitors are created or relabelled, and the Add
       *    Monitors dialog writes one when a group is filled from a label
       *    (#3418). So it is set up rather than visited, and has a section of
       *    its own, as an SLO's rules do, right below the resources it
       *    writes: not three sections down under Advanced, where the person
       *    who filed #3418 never found it.
       *  - Subscribers sign themselves up and are managed now and then.
       *  - Branding and security are set up once or checked when something
       *    needs checking, as the notification logs under Subscribers are.
       *
       * Subscribers says so itself; the others fold by their titles (see
       * SideMenuSectionState.ts).
       */}
      <SideMenuSection title="Rules">
        <SideMenuItem
          link={{
            title: "Monitor Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STATUS_PAGE_VIEW_MONITOR_RULES] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Filter}
        />

        {/*
         * Monitor group rules (#13167) add monitor groups the way monitor
         * rules add monitors, so they are listed only where the project
         * has monitor groups turned on, as every monitor group page is.
         */}
        {project?.isFeatureFlagMonitorGroupsEnabled ? (
          <SideMenuItem
            link={{
              title: "Monitor Group Rules",
              to: RouteUtil.populateRouteParams(
                RouteMap[PageMap.STATUS_PAGE_VIEW_MONITOR_GROUP_RULES] as Route,
                { modelId: props.modelId },
              ),
            }}
            icon={IconProp.Squares}
          />
        ) : (
          <></>
        )}
      </SideMenuSection>

      {/*
       * Subscribers are one page with a tab per channel (Email, SMS, Slack,
       * Microsoft Teams, Webhook): one kind of record is one page
       * (Docs/ux/README.md#side-menus). They were five entries, a page each,
       * until #9125, and their old addresses forward to the tabs. The
       * notifications sent to them are logged beside them, not in a
       * section of their own.
       */}
      <SideMenuSection title="Subscribers" defaultCollapsed={true}>
        <SideMenuItem
          link={{
            title: "Subscribers",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STATUS_PAGE_VIEW_SUBSCRIBERS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.UserGroup}
        />

        <SideMenuItem
          link={{
            title: "Subscriber Settings",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STATUS_PAGE_VIEW_SUBSCRIBER_SETTINGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.AdjustmentHorizontal}
        />

        <SideMenuItem
          link={{
            title: "Notification Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STATUS_PAGE_VIEW_NOTIFICATION_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Bell}
        />
      </SideMenuSection>

      {/*
       * Two entries: the unified Appearance page (visual branding + HTML, CSS
       * & JavaScript with a live split-screen preview) and Custom Domains.
       */}
      <SideMenuSection title="Branding">
        <SideMenuItem
          link={{
            title: "Appearance",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STATUS_PAGE_VIEW_BRANDING] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Image}
        />

        <SideMenuItem
          link={{
            title: "Custom Domains",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STATUS_PAGE_VIEW_DOMAINS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Globe}
        />
      </SideMenuSection>

      {getDeveloperSideMenuSection({
        modelType: StatusPage,
        scope: DeveloperDocsScope.View,
        modelId: props.modelId,
      })}

      <SideMenuSection title="Advanced">
        {/*
         * Access & Security consolidates Access (who can see the page),
         * Private Users, Single Sign-On (SAML & OIDC), and SCIM into one
         * tabbed page; every legacy route forwards to its tab.
         */}
        <SideMenuItem
          link={{
            title: "Access & Security",
            to: RouteUtil.populateRouteParams(
              RouteMap[
                PageMap.STATUS_PAGE_VIEW_AUTHENTICATION_SETTINGS
              ] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Lock}
        />

        {/*
         * Sharing & Reports consolidates Email Reports, Embedded Status
         * badge, and MCP server setup into one tabbed page.
         */}
        <SideMenuItem
          link={{
            title: "Sharing & Reports",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STATUS_PAGE_VIEW_REPORTS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.TextFile}
        />

        <SideMenuItem
          link={{
            title: "Custom Fields",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STATUS_PAGE_VIEW_CUSTOM_FIELDS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.TableCells}
        />

        {/* Settings, as other records' menus say (it was Advanced Settings until #9130). */}
        <SideMenuItem
          link={{
            title: "Settings",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STATUS_PAGE_VIEW_SETTINGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Settings}
        />

        <SideMenuItem
          link={{
            title: "Audit Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STATUS_PAGE_VIEW_AUDIT_LOGS] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.ClipboardDocumentList}
        />

        <SideMenuItem
          link={{
            title: "Delete Status Page",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.STATUS_PAGE_VIEW_DELETE] as Route,
              { modelId: props.modelId },
            ),
          }}
          icon={IconProp.Trash}
          className="danger-on-hover"
        />
      </SideMenuSection>
    </SideMenu>
  );
};

export default DashboardSideMenu;
