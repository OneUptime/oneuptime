import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import SideMenu, {
  SideMenuSectionProps,
} from "Common/UI/Components/SideMenu/SideMenu";
import { BILLING_ENABLED } from "Common/UI/Config";
import { getMobileAppOffer } from "Common/Types/HelpAndSupport/HelpAndSupport";
import { translationKey } from "Common/Types/Translator";
import { useHelpAndSupport } from "Common/UI/Utils/HelpAndSupport";
import React, { ReactElement } from "react";

const DashboardSideMenu: () => JSX.Element = (): ReactElement => {
  const isMobileAppOffered: boolean =
    getMobileAppOffer(useHelpAndSupport()) !== null;

  /*
   * Every page here is set up once and revisited rarely, so only Basic (the
   * project itself, its products and its labels) starts open. The other
   * sections fold down to their titles, which read as an index of what can
   * be configured, and each opens by itself on its own pages. Most of them
   * fold by their title (Workspace, Notifications, AI, Advanced, Security,
   * Audit Logs, Danger Zone: see SideMenuSectionState.ts); Telemetry & APM
   * and Billing say so here.
   */
  const sections: SideMenuSectionProps[] = [
    {
      title: "Basic",
      items: [
        {
          link: {
            title: "Project",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS] as Route,
            ),
          },
          icon: IconProp.Folder,
        },
        /*
         * The products this project shows (#6814): a choice about the
         * whole project, made once and revisited when the team takes up
         * something new, so it sits with the project itself.
         */
        {
          link: {
            title: "Products",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_PRODUCTS] as Route,
            ),
          },
          icon: IconProp.Squares,
        },
        {
          link: {
            title: "Labels",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_LABELS] as Route,
            ),
          },
          icon: IconProp.Label,
        },
        /*
         * Unified Connect / Data Sources hub (#11670): one entry point to
         * connect any infrastructure, telemetry, cloud, or chat integration.
         */
        {
          link: {
            title: "Connect Data Sources",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_CONNECT] as Route,
            ),
          },
          icon: IconProp.Link,
        },
        /*
         * Guided member onboarding (#11797): automatic onboarding switch,
         * per-step modes (Required / Optional / Off), and team instructions.
         */
        {
          link: {
            title: "Member Onboarding",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_MEMBER_ONBOARDING] as Route,
            ),
          },
          icon: IconProp.UserPlus,
        },
      ],
    },
    {
      title: "Workspace",
      items: [
        {
          link: {
            title: "Slack",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_SLACK_INTEGRATION] as Route,
            ),
          },
          icon: IconProp.Slack,
        },
        {
          link: {
            title: "Microsoft Teams",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_MICROSOFT_TEAMS_INTEGRATION] as Route,
            ),
          },
          icon: IconProp.MicrosoftTeams,
        },
        {
          link: {
            title: "Mattermost",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_MATTERMOST_INTEGRATION] as Route,
            ),
          },
          icon: IconProp.Mattermost,
        },
        {
          link: {
            title: "Matrix",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_MATRIX_INTEGRATION] as Route,
            ),
          },
          icon: IconProp.Matrix,
        },
        {
          link: {
            title: "Notification Rules",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_WORKSPACE_NOTIFICATION_RULES] as Route,
            ),
          },
          icon: IconProp.Filter,
        },
        {
          link: {
            title: "Video Calls",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_VIDEO_CALLS] as Route,
            ),
          },
          icon: IconProp.VideoCamera,
        },
      ],
    },
    {
      title: "Telemetry & APM",
      defaultCollapsed: true,
      items: [
        {
          link: {
            title: "Ingestion Keys",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_TELEMETRY_INGESTION_KEYS] as Route,
            ),
          },
          icon: IconProp.CloudArrowUp,
        },
        {
          link: {
            title: "Data Retention",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_TELEMETRY_SETTINGS] as Route,
            ),
          },
          icon: IconProp.Archive,
        },
        {
          link: {
            title: "Privacy & Scrubbing",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_TELEMETRY_PRIVACY_RULES] as Route,
            ),
          },
          icon: IconProp.ShieldCheck,
        },
        /*
         * How much telemetry the project sends, with billing on or off: it
         * was Billing and Invoices > Usage History, shown only with billing,
         * and is the same page at the same address.
         */
        {
          link: {
            title: "Usage",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_USAGE_HISTORY] as Route,
            ),
          },
          icon: IconProp.ChartBar,
        },
      ],
    },
    {
      title: "Notifications",
      items: [
        {
          link: {
            title: "Notification Channels",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_NOTIFICATION_SETTINGS] as Route,
            ),
          },
          icon: IconProp.AdjustmentHorizontal,
        },
        {
          link: {
            title: "Notification Logs",
            to: RouteUtil.populateRouteParams(
              // Unified Notification Logs route renders tabs
              RouteMap[PageMap.SETTINGS_NOTIFICATION_LOGS] as Route,
            ),
          },
          icon: IconProp.Bell,
        },
        /*
         * Where to get the mobile app - unless the server's admins took it
         * away (Admin Dashboard > Settings > Help and Support, #10866).
         */
        ...(isMobileAppOffered
          ? [
              {
                link: {
                  title: "Mobile Apps",
                  to: RouteUtil.populateRouteParams(
                    RouteMap[PageMap.SETTINGS_MOBILE_APPS] as Route,
                  ),
                },
                icon: IconProp.DevicePhoneMobile,
              },
            ]
          : []),
      ],
    },
    {
      title: "AI",
      items: [
        /*
         * General & Guardrails: the project's AI switches and limits, always
         * reachable on every install.
         */
        {
          groupLabel: translationKey("General & Guardrails"),
          link: {
            title: "AI Features",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_AI_FEATURES] as Route,
            ),
          },
          icon: IconProp.Sparkles,
        },
        /*
         * Models & Credits: the LLM providers powering OneUptime AI and, when
         * billing is on, the project's AI credits balance.
         */
        {
          groupLabel: translationKey("Models & Credits"),
          link: {
            title: "LLM Providers",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_AI_LLM_PROVIDERS] as Route,
            ),
          },
          subtitle: "Models powering OneUptime AI",
          icon: IconProp.Brain,
        },
        ...(BILLING_ENABLED
          ? [
              {
                link: {
                  title: "AI Credits",
                  to: RouteUtil.populateRouteParams(
                    RouteMap[PageMap.SETTINGS_AI_CREDITS] as Route,
                  ),
                },
                icon: IconProp.Wallet,
              },
            ]
          : []),
        /*
         * MCP: Inbound vs Outbound — clearly separating OneUptime's own MCP
         * Server (inbound: external AI clients connect here) from External MCP
         * Servers (outbound: tools OneUptime AI calls).
         */
        {
          groupLabel: translationKey("MCP: Inbound & Outbound"),
          link: {
            title: "MCP Server",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_MCP_SERVER] as Route,
            ),
          },
          subtitle: "Inbound — connect external AI clients",
          icon: IconProp.Terminal,
        },
        {
          link: {
            title: "External MCP Servers",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_AI_EXTERNAL_MCP_SERVERS] as Route,
            ),
          },
          subtitle: "Outbound — tools for OneUptime AI",
          icon: IconProp.PuzzlePiece,
        },
        /*
         * Outcomes & Activity: measured AI results first, then the full record
         * of every OneUptime AI call behind them.
         */
        {
          groupLabel: translationKey("Outcomes & Activity"),
          link: {
            title: "AI Results",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_AI_RESULTS] as Route,
            ),
          },
          icon: IconProp.ArrowTrendingUp,
        },
        {
          link: {
            title: "AI Activity",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_AI_LOGS] as Route,
            ),
          },
          icon: IconProp.Bolt,
        },
      ],
    },
    {
      title: "Advanced",
      items: [
        {
          link: {
            title: "Domains",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_DOMAINS] as Route,
            ),
          },
          icon: IconProp.Globe,
        },
        {
          link: {
            title: "API Keys",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_APIKEYS] as Route,
            ),
          },
          icon: IconProp.Key,
        },
        /*
         * "This should be in the advanced section in the side menu." (the
         * maintainer): a project brings its team over from another tool
         * once, when it starts, so the import waits here, last, after the
         * settings people come back to. Search (Cmd+K) finds it by "import"
         * and by each tool's name, and Advanced opens by itself on its page.
         */
        {
          link: {
            title: "Import from another tool",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_IMPORT_FROM_TOOL] as Route,
            ),
          },
          icon: IconProp.InboxArrowDown,
        },
      ],
    },
    {
      title: "Security",
      items: [
        {
          link: {
            title: "SSO",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_SSO] as Route,
            ),
          },
          icon: IconProp.Lock,
        },
        {
          link: {
            title: "SCIM",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_SCIM] as Route,
            ),
          },
          icon: IconProp.Refresh,
        },
        /*
         * Audit Logs, its retention settings, and its export streams share one
         * tabbed page under Security while keeping all three URLs as tab deep
         * links.
         */
        {
          link: {
            title: "Audit Logs",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_AUDIT_LOGS] as Route,
            ),
          },
          activeRoutes: [
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_AUDIT_LOGS_SETTINGS] as Route,
            ),
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_AUDIT_LOGS_EXPORT] as Route,
            ),
          ],
          icon: IconProp.ClipboardDocumentList,
        },
      ],
    },
    /*
     * The page holds one thing, deleting the project, so its entry says so,
     * as Delete Account does under your profile's Danger Zone. It said
     * "Danger Zone" under a heading of the same name (#9134); Search still
     * finds it by that name.
     */
    {
      title: "Danger Zone",
      items: [
        {
          link: {
            title: "Delete Project",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_DANGERZONE] as Route,
            ),
          },
          icon: IconProp.Trash,
          className: "danger-on-hover",
        },
      ],
    },
  ];

  // Conditionally add Billing section directly before Security.
  if (BILLING_ENABLED) {
    const securityIndex: number = sections.findIndex(
      (section: SideMenuSectionProps): boolean => {
        return section.title === "Security";
      },
    );
    const insertIndex: number =
      securityIndex >= 0 ? securityIndex : Math.max(sections.length - 1, 0);

    sections.splice(insertIndex, 0, {
      title: "Billing and Invoices",
      defaultCollapsed: true,
      items: [
        {
          link: {
            title: "Billing",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_BILLING] as Route,
            ),
          },
          icon: IconProp.Billing,
        },
        {
          link: {
            title: "Invoices",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.SETTINGS_BILLING_INVOICES] as Route,
            ),
          },
          icon: IconProp.TextFile,
        },
      ],
    });
  }

  return <SideMenu sections={sections} filterPlaceholder="Filter settings…" />;
};

export default DashboardSideMenu;
