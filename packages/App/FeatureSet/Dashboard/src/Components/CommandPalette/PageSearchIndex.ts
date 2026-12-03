import PageMap from "../../Utils/PageMap";
import {
  DEVELOPER_DOCS_PAGES,
  DEVELOPER_DOCS_PARENT_PAGES,
  DEVELOPER_DOCS_SECTION_TITLE,
  DeveloperDocsPageDefinition,
  DeveloperDocsPageType,
  DeveloperDocsParentPage,
  DeveloperDocsScope,
  getDeveloperDocsPageKey,
} from "../DeveloperDocs/DeveloperDocsPages";
import { buildInventoryScopeQueryString } from "../Inventory/InventoryScope";
import {
  getToolImportQueryString,
  ToolImportEntryPoint,
} from "../ToolImport/ToolImportLinks";
import IconProp from "Common/Types/Icon/IconProp";
import EntitySource from "Common/Types/Telemetry/EntitySource";
import { getToolImportSourceDefinition } from "Common/Types/ToolImport/ToolImportCatalog";
import ToolImportSource, {
  AllToolImportSources,
} from "Common/Types/ToolImport/ToolImportSource";

/*
 * Every page Search (Cmd/Ctrl+K) can open, as the menus show them.
 *
 * "If I search for API keys or if I search for Delete Project, we do not have
 * that in search. Can you please index more pages that are part of project
 * settings or other pages, for example, on call schedules, on-call policy,
 * and all that stuff?" (the maintainer)
 *
 * Search used to find the products only. It now finds every page a menu
 * links to: each product's lists, rules and settings, Project Settings, your
 * own User Settings and profile, and the tabs of the telemetry products.
 * An area here is one menu, and its sections and page titles are the menu's
 * own, so a result reads the way the menu does ("API Keys", under "Project
 * Settings > Advanced") and opens where the menu would.
 *
 * The menus are React components that load data as they draw, so Search
 * cannot read them while it opens; this list is what it reads instead. Two
 * tests keep the two in step: PageSearchIndexCoversMenus draws every side
 * menu and fails when one of its pages cannot be found by its menu title,
 * and PageSearchIndexCoversRoutes fails when a page in RouteMap is neither
 * here nor listed there as one that must not be offered (with the reason).
 * The Developer pages are not written out: they are added to every area
 * from DeveloperDocsPages.ts, the list their menus are drawn from. The
 * pages of one record (a status page's Single Sign-On, a monitor's
 * Criteria) are in RecordPageSearchIndex.ts (#9204).
 *
 * Titles and section names are English, as the menus write them; Search
 * translates them when it shows them. Keywords are other words people type
 * for a page ("pager", "rota", "2fa"): lowercase English, never shown.
 *
 * A settings page also lists its settings: the names its cards and switches
 * show ("Require SSO to Sign In", "Monitor Groups", "Cancel Plan"). Each is a
 * result of its own, found by that name in English or in the reader's
 * language, which says the page it is on ("Project Settings > Security >
 * SSO") and opens it - at the setting's card where it waits folded under
 * the page's More settings. So a setting is found by the name it goes by,
 * not only by the menu entry of the page that holds it, and the result says
 * what was found (SettingsFoundByName in App's tests holds every settings
 * page to it).
 *
 * Kept free of React and of Common/UI so the App tests can read it.
 */

// When a page is offered: some exist only on SaaS or behind a project flag.
export enum PageSearchGate {
  // Billing, invoices and AI credits exist only where billing is turned on.
  Billing = "billing",
  // Monitor groups are behind a per-project feature flag.
  MonitorGroups = "monitor-groups",
  /*
   * The switches that turn off recording of the setup pages (#6834) are
   * shown only where OneUptime Cloud records them.
   */
  DashboardRecording = "dashboard-recording",
  /*
   * The Mobile Apps page, where the server offers the mobile app: not where
   * its admins took it away (Admin Dashboard > Settings > Help and Support,
   * #10866), as the settings menu lists no such page there.
   */
  MobileApp = "mobile-app",
}

// What someone must be allowed to do for an action to be offered.
export enum PageSearchPermission {
  DeleteProject = "delete-project",
}

/*
 * Something people search for by what they want to do rather than by the
 * page it is done on: "Delete Project" is done on the Danger Zone page.
 * Selecting it opens that page.
 */
export interface PageSearchAction {
  // Stable, and unique in the index: recents remember it.
  id: string;
  title: string;
  keywords?: Array<string> | undefined;
  icon?: IconProp | undefined;
  // Offered only to people who may do it.
  permission?: PageSearchPermission | undefined;
  /*
   * The place on the page it is done at (its "#" name, a card's place): a
   * card folded under the page's More settings opens there, so a result
   * never lands on a page with what it was for hidden.
   */
  anchor?: string | undefined;
  /*
   * A query string the page reads to open on the action, with its "?", in
   * place of the page's own: "Import from PagerDuty" opens the importer on
   * PagerDuty's connect step.
   */
  queryString?: string | undefined;
  /*
   * Names put into the title's {{placeholders}} once it is translated -
   * brands, never translated themselves: "Import from {{tool}}" with
   * { tool: "PagerDuty" }.
   */
  titleValues?: Record<string, string> | undefined;
  /*
   * Named for another product (a tool OneUptime imports from): it gives way
   * in Search to OneUptime's own pages that hold the word typed, so "pager"
   * opens On-Call Policies before "Import from PagerDuty"
   * (PALETTE_SEARCH_PENALTY).
   */
  isNamedForAnotherProduct?: boolean | undefined;
  /*
   * Found only by a query that holds one of these names whole: a tool whose
   * name starts with a word OneUptime's own pages go by ("incident.io",
   * Incidents) is offered for "incident.io" or "incidentio", never for
   * "incident" (PaletteCommand.foundOnlyByWholeName, #7034).
   */
  foundOnlyByWholeName?: Array<string> | undefined;
}

/*
 * A setting a page holds, by the name its card or switch shows, in English as
 * the page writes it. Gated like a page where the setting is: Customer
 * Support Access is on OneUptime Cloud only.
 */
export interface PageSearchSetting {
  name: string;
  gate?: PageSearchGate | undefined;
  /*
   * Its card's place on the page, for a card folded under the page's More
   * settings: the result opens the fold there (as PageSearchAction.anchor),
   * so it never lands on a page with the setting it was for hidden.
   */
  anchor?: string | undefined;
}

export interface PageSearchPage {
  // The page's key in RouteMap: a PageMap key, or a generated Developer page.
  page: PageMap | string;
  title: string;
  // Former menu titles kept for Search so renamed pages are still found (#11669).
  formerTitles?: Array<string> | undefined;
  icon?: IconProp | undefined;
  keywords?: Array<string> | undefined;
  /*
   * The settings the page holds, by the names their cards and switches show:
   * each is a result of its own that opens the page (see the note at the
   * top).
   */
  settings?: Array<string | PageSearchSetting> | undefined;
  // A query string the menu's link carries, with its "?".
  queryString?: string | undefined;
  gate?: PageSearchGate | undefined;
  actions?: Array<PageSearchAction> | undefined;
}

export interface PageSearchSection {
  // The menu section the pages sit in. Left out for a product's tabs.
  title?: string | undefined;
  gate?: PageSearchGate | undefined;
  pages: Array<PageSearchPage>;
}

export interface PageSearchArea {
  // Stable id, used in tests and to tell areas apart.
  id: string;
  /*
   * The area's name. A result's breadcrumb starts with the products menu's
   * name for `productPage` when there is one, so the two always agree; this
   * is the name when the products menu has none.
   */
  title: string;
  // Former product titles kept for Search so renamed products are still found (#11669).
  formerTitles?: Array<string> | undefined;
  productPage?: PageMap | undefined;
  icon: IconProp;
  iconColor: string;
  sections: Array<PageSearchSection>;
}

/*
 * Sections and pages several areas share, written once. Each title is the
 * one the menus show.
 */
type PageFunction = (page: PageMap) => PageSearchPage;

const ownerRules: PageFunction = (page: PageMap): PageSearchPage => {
  return {
    page,
    title: "Owner Rules",
    icon: IconProp.User,
    keywords: ["assign owners automatically", "default owners"],
  };
};

const labelRules: PageFunction = (page: PageMap): PageSearchPage => {
  return {
    page,
    title: "Label Rules",
    icon: IconProp.Tag,
    keywords: ["add labels automatically", "auto label"],
  };
};

/*
 * Who changed a product's rules, what and when (#10462): "Audit Logs" in a
 * Rules section, as Alerts' is, and "Rule Audit Logs" in a Settings section
 * that holds the product's rules.
 */
const rulesAuditLogs: (page: PageMap, title: string) => PageSearchPage = (
  page: PageMap,
  title: string,
): PageSearchPage => {
  return {
    page,
    title,
    icon: IconProp.List,
    keywords: ["history", "who changed", "rule changes"],
  };
};

/*
 * A Custom Fields page. Its card names whose fields they are ("Team Member
 * Custom Fields"): where the menu does not say it, that name finds the page
 * too.
 */
const customFields: (page: PageMap, cardTitle?: string) => PageSearchPage = (
  page: PageMap,
  cardTitle?: string,
): PageSearchPage => {
  return {
    page,
    title: "Custom Fields",
    icon: IconProp.TableCells,
    ...(cardTitle ? { settings: [cardTitle] } : {}),
  };
};

/*
 * "Import from PagerDuty": one action per tool on the importer's page, so
 * typing the name of the tool a team is leaving finds the way to bring it
 * over, and opens the importer on that tool's connect step (#6809). A
 * tool's other names find it too.
 *
 * A tool whose name starts like the words of another product's pages
 * ("incident.io", Incidents) is found only by its whole name: "incident.io",
 * "incidentio" or "import from incident io" offer the import, and
 * "incident", "incidents" or "incident settings" never do, so they still
 * open Incidents and its pages first (#7034; ToolImportWiring holds each one
 * listed here to that). Left out of Search altogether, as it was until then,
 * typing "incident.io" found nothing to import it.
 */
export const TOOL_IMPORT_FOUND_ONLY_BY_WHOLE_NAME: ReadonlyArray<ToolImportSource> =
  [ToolImportSource.IncidentIo];

const TOOL_IMPORT_SEARCH_KEYWORDS: Partial<
  Record<ToolImportSource, Array<string>>
> = {
  [ToolImportSource.SplunkOnCall]: ["victorops"],
  [ToolImportSource.GrafanaOnCall]: ["grafana irm"],
  [ToolImportSource.UptimeRobot]: ["uptime robot"],
  [ToolImportSource.BetterStack]: ["betterstack", "better uptime"],
  [ToolImportSource.AtlassianStatuspage]: ["statuspage.io"],
};

export const getToolImportSearchActions: () => Array<PageSearchAction> =
  (): Array<PageSearchAction> => {
    return AllToolImportSources.map(
      (source: ToolImportSource): PageSearchAction => {
        const tool: string = getToolImportSourceDefinition(source).title;
        const otherNames: Array<string> =
          TOOL_IMPORT_SEARCH_KEYWORDS[source] || [];
        const isFoundOnlyByWholeName: boolean =
          TOOL_IMPORT_FOUND_ONLY_BY_WHOLE_NAME.includes(source);

        return {
          id: `import-from-${source.toLowerCase()}`,
          title: "Import from {{tool}}",
          titleValues: { tool: tool },
          icon: IconProp.InboxArrowDown,
          /*
           * A tool found only by its whole name goes by it as one word too:
           * "incidentio" is "incident.io" typed without its dot.
           */
          keywords: isFoundOnlyByWholeName ? [tool, ...otherNames] : otherNames,
          isNamedForAnotherProduct: true,
          ...(isFoundOnlyByWholeName
            ? { foundOnlyByWholeName: [tool, ...otherNames] }
            : {}),
          queryString: getToolImportQueryString({
            from: ToolImportEntryPoint.Search,
            tool: source,
          }),
        };
      },
    );
  };

const archived: PageFunction = (page: PageMap): PageSearchPage => {
  return { page, title: "Archived", icon: IconProp.Archive };
};

const documentation: PageFunction = (page: PageMap): PageSearchPage => {
  return {
    page,
    title: "Documentation",
    icon: IconProp.Book,
    keywords: ["setup guide", "install", "how to connect"],
  };
};

const setupGuide: PageFunction = (page: PageMap): PageSearchPage => {
  return {
    page,
    title: "Setup Guide",
    icon: IconProp.Book,
    keywords: ["documentation", "install", "how to send data"],
  };
};

/*
 * A product's Slack, Microsoft Teams and Mattermost pages: which of its
 * events are sent to which channel. The menu lists only the workspaces the
 * project has connected; Search offers them all, because each page says how
 * to connect its workspace when it is not.
 */
const workspaceSection: (pages: {
  slack: PageMap;
  microsoftTeams: PageMap;
  mattermost: PageMap;
}) => PageSearchSection = (pages: {
  slack: PageMap;
  microsoftTeams: PageMap;
  mattermost: PageMap;
}): PageSearchSection => {
  return {
    title: "Workspace",
    pages: [
      {
        page: pages.slack,
        title: "Slack",
        icon: IconProp.Slack,
        keywords: ["slack channel", "slack notifications"],
      },
      {
        page: pages.microsoftTeams,
        title: "Microsoft Teams",
        icon: IconProp.MicrosoftTeams,
        keywords: ["ms teams", "teams channel", "teams notifications"],
      },
      {
        page: pages.mattermost,
        title: "Mattermost",
        icon: IconProp.Mattermost,
        keywords: ["mattermost channel", "mattermost notifications"],
      },
    ],
  };
};

/*
 * The AI section of a telemetry product's menu - the Profiler's first
 * (Common/Types/AI/TelemetryAi): what OneUptime found in its data
 * (Insights), what OneUptime AI did with it (Logs - Activity in the Logs
 * product, where "Logs" would read as log lines), and what it may do on its
 * own (Settings, with its AI rules).
 */
const telemetryAiSection: (pages: {
  insights: PageMap;
  logs: PageMap;
  // What the menu calls the logs page, when not "Logs".
  logsTitle?: string | undefined;
  settings: PageMap;
  keywords: {
    insights: Array<string>;
    logs: Array<string>;
    settings: Array<string>;
  };
}) => PageSearchSection = (pages: {
  insights: PageMap;
  logs: PageMap;
  logsTitle?: string | undefined;
  settings: PageMap;
  keywords: {
    insights: Array<string>;
    logs: Array<string>;
    settings: Array<string>;
  };
}): PageSearchSection => {
  return {
    title: "AI",
    pages: [
      {
        page: pages.insights,
        title: "Insights",
        icon: IconProp.LightBulb,
        keywords: ["ai insights", "what ai found", ...pages.keywords.insights],
      },
      {
        page: pages.logs,
        title: pages.logsTitle || "Activity",
        formerTitles: ["Logs"],
        icon: IconProp.QueueList,
        keywords: pages.keywords.logs,
      },
      {
        page: pages.settings,
        title: "Settings",
        icon: IconProp.Settings,
        keywords: pages.keywords.settings,
      },
    ],
  };
};

/*
 * The AI section of the Incidents and Alerts menus: what OneUptime AI
 * learned (Insights), what it did (Logs), what it may do on its own
 * (Settings) and the rules for its fixes.
 *
 * Each area lists it after its Settings section, though the menu shows it
 * before Workspace: between equally good matches the palette keeps this
 * order, and "incident settings" should open the pages of Incidents >
 * Settings before the AI section's own Settings page.
 */
const incidentAlertAiSection: (pages: {
  insights: PageMap;
  logs: PageMap;
  settings: PageMap;
}) => PageSearchSection = (pages: {
  insights: PageMap;
  logs: PageMap;
  settings: PageMap;
}): PageSearchSection => {
  return {
    title: "AI",
    pages: [
      {
        page: pages.insights,
        title: "Insights",
        icon: IconProp.LightBulb,
        keywords: [
          "ai insights",
          "recurring problems",
          "root causes",
          "what ai found",
        ],
      },
      {
        page: pages.logs,
        title: "Activity",
        formerTitles: ["Logs"],
        icon: IconProp.QueueList,
        keywords: [
          "ai logs",
          "ai activity",
          "ai investigations",
          "ai fixes",
          "ai commands",
        ],
      },
      {
        page: pages.settings,
        title: "Settings",
        icon: IconProp.Settings,
        /*
         * The AI rules - which incidents (or alerts) are investigated and
         * fixed - are under this page's More settings. They were two kinds
         * of rule, one with a page of its own (Auto Remediation Rules), and
         * people still search for them by those names.
         */
        keywords: [
          "ai settings",
          "ai rules",
          "ai investigation",
          "root cause",
          "ai limits",
          "auto remediation rules",
          "investigation rules",
          "self healing",
          "auto fix",
        ],
      },
    ],
  };
};

// A resource product's own Settings and Advanced sections.
const resourceSettingsSections: (pages: {
  ownerRules: PageMap;
  labelRules: PageMap;
  // The rules' history, last in the section (#10462).
  rulesAuditLogs?: PageMap | undefined;
  archived: PageMap;
  more?: Array<PageSearchPage> | undefined;
}) => Array<PageSearchSection> = (pages: {
  ownerRules: PageMap;
  labelRules: PageMap;
  rulesAuditLogs?: PageMap | undefined;
  archived: PageMap;
  more?: Array<PageSearchPage> | undefined;
}): Array<PageSearchSection> => {
  return [
    {
      title: "Settings",
      pages: [
        ownerRules(pages.ownerRules),
        labelRules(pages.labelRules),
        ...(pages.rulesAuditLogs
          ? [rulesAuditLogs(pages.rulesAuditLogs, "Rule Audit Logs")]
          : []),
        ...(pages.more || []),
      ],
    },
    { title: "Advanced", pages: [archived(pages.archived)] },
  ];
};

const allListPage: (page: PageMap, title: string) => PageSearchPage = (
  page: PageMap,
  title: string,
): PageSearchPage => {
  return { page, title, icon: IconProp.List };
};

/*
 * In the order ties are broken in: when several pages match equally well
 * ("slack", "custom fields"), Project Settings comes first, then the
 * products in the products menu's order, then the people and your own
 * pages.
 */
export const PAGE_SEARCH_AREAS: ReadonlyArray<PageSearchArea> = [
  {
    id: "project-settings",
    title: "Project Settings",
    productPage: PageMap.SETTINGS,
    icon: IconProp.Settings,
    iconColor: "slate",
    sections: [
      {
        title: "Basic",
        pages: [
          {
            page: PageMap.SETTINGS,
            title: "Project",
            icon: IconProp.Folder,
            keywords: [
              "project name",
              "rename project",
              "project id",
              "data residency",
              // Require Unique Names (#10761), by what people ask for.
              "duplicate names",
              "same name",
            ],
            settings: [
              "Project Details",
              "Unique Names",
              "Require Unique Names",
              {
                name: "Customer Support Access",
                gate: PageSearchGate.Billing,
              },
              {
                name: "Recordings of Setup Pages",
                gate: PageSearchGate.DashboardRecording,
              },
              {
                name: "Record setup pages in this project",
                gate: PageSearchGate.DashboardRecording,
              },
            ],
          },
          /*
           * The products this project shows (#6814): found by what people
           * call what it does - hiding what they do not use, choosing what
           * the menu lists.
           */
          {
            page: PageMap.SETTINGS_PRODUCTS,
            title: "Products",
            icon: IconProp.Squares,
            keywords: [
              "hide products",
              "show products",
              "hidden products",
              "choose products",
              "products menu",
              "more products",
              "customize menu",
              "show every product",
              /*
               * Feature Flags' one switch, Monitor Groups, is here now, under
               * Monitors (#7324): the page's old name still finds it.
               */
              "feature flags",
            ],
            settings: ["Monitor Groups"],
          },
          {
            page: PageMap.SETTINGS_LABELS,
            title: "Labels",
            icon: IconProp.Label,
            keywords: ["tags", "create label"],
          },
          {
            page: PageMap.SETTINGS_CONNECT,
            title: "Connect Data Sources",
            icon: IconProp.Link,
            keywords: [
              "connect",
              "data sources",
              "integrations",
              "add data source",
              "install agent",
              "setup guide",
            ],
          },
          {
            page: PageMap.SETTINGS_MEMBER_ONBOARDING,
            title: "Member Onboarding",
            icon: IconProp.UserPlus,
            keywords: [
              "guided onboarding",
              "new member",
              "onboarding flow",
              "welcome instructions",
            ],
            settings: [
              "Automatic Member Onboarding",
              "Onboarding Steps",
              "Team Welcome Instructions",
            ],
          },
        ],
      },
      {
        title: "Workspace",
        pages: [
          {
            page: PageMap.SETTINGS_SLACK_INTEGRATION,
            title: "Slack",
            icon: IconProp.Slack,
            keywords: ["connect slack", "slack integration", "chat"],
          },
          {
            page: PageMap.SETTINGS_MICROSOFT_TEAMS_INTEGRATION,
            title: "Microsoft Teams",
            icon: IconProp.MicrosoftTeams,
            keywords: [
              "connect microsoft teams",
              "ms teams",
              "teams integration",
              "chat",
            ],
          },
          {
            page: PageMap.SETTINGS_MATTERMOST_INTEGRATION,
            title: "Mattermost",
            icon: IconProp.Mattermost,
            keywords: ["connect mattermost", "mattermost integration", "chat"],
          },
          {
            page: PageMap.SETTINGS_WORKSPACE_NOTIFICATION_RULES,
            title: "Notification Rules",
            icon: IconProp.Bell,
            keywords: [
              "workspace notification rules",
              "slack rules",
              "teams rules",
              "mattermost rules",
              "chat notification rules",
              "channel rules",
            ],
          },
          {
            page: PageMap.SETTINGS_VIDEO_CALLS,
            title: "Video Calls",
            icon: IconProp.VideoCamera,
            keywords: [
              "zoom",
              "google meet",
              "teams meeting",
              "slack huddle",
              "meeting link",
              "conference bridge",
              "war room",
            ],
            settings: ["Call transcripts"],
          },
        ],
      },
      {
        title: "Telemetry & APM",
        pages: [
          {
            page: PageMap.SETTINGS_TELEMETRY_INGESTION_KEYS,
            title: "Ingestion Keys",
            icon: IconProp.Terminal,
            keywords: [
              // Its name before it became Ingestion Keys (#6817).
              "telemetry ingestion keys",
              "opentelemetry",
              "otel",
              "otlp",
              "send telemetry",
            ],
          },
          {
            page: PageMap.SETTINGS_TELEMETRY_SETTINGS,
            title: "Data Retention",
            icon: IconProp.Settings,
            keywords: [
              "retention",
              "telemetry settings",
              "how long data is kept",
            ],
            settings: [
              "Telemetry Data Retention",
              /*
               * Folded under the page's More settings: the result opens the
               * fold at its card (TelemetryRetentionFold's place for it).
               */
              {
                name: "Retention by Telemetry Type",
                anchor: "retention-by-telemetry-type",
              },
            ],
          },
          {
            page: PageMap.SETTINGS_TELEMETRY_PRIVACY_RULES,
            title: "Privacy & Scrubbing",
            icon: IconProp.ShieldCheck,
            keywords: [
              "scrub rules",
              "scrubbing rules",
              "privacy",
              "pii",
              "redact",
              "mask sensitive data",
              "drop rules",
              "telemetry privacy",
            ],
          },
          /*
           * On every install, billing on or off. It was Billing and Invoices
           * > Usage History: still found by that name.
           */
          {
            page: PageMap.SETTINGS_USAGE_HISTORY,
            title: "Usage",
            icon: IconProp.ChartBar,
            keywords: [
              "usage history",
              "telemetry usage",
              "data ingested",
              "how much data",
              "gb per day",
            ],
            settings: ["Telemetry Usage History", "Signal Budgets"],
          },
        ],
      },
      {
        title: "Notifications",
        pages: [
          {
            page: PageMap.SETTINGS_NOTIFICATION_SETTINGS,
            /*
             * Named for what it holds (#6817): the project's channel
             * switches, the balance they are paid from and its own mail
             * servers and Twilio accounts. Its old name, which User Settings'
             * page keeps, still finds it.
             */
            title: "Notification Channels",
            icon: IconProp.Settings,
            keywords: [
              "sms",
              "phone call",
              "whatsapp",
              "server notification defaults",
              "telegram",
              "custom smtp",
              "email server",
              "twilio",
              "balance",
              "auto recharge",
              "notification settings",
            ],
            settings: [
              { name: "Current Balance", gate: PageSearchGate.Billing },
              { name: "Auto Recharge", gate: PageSearchGate.Billing },
            ],
            /*
             * How members are paged by default (#7449), whether on-call calls
             * tell voicemail from a person (#6594), what they say after the
             * keys (#12547), and the project's own mail servers and Twilio
             * accounts, folded under the page's More settings
             * (ProjectPagingDefaultsWords, VoicemailDetectionWords,
             * CallMessageWords, OwnSendersFold): each result opens the fold at
             * its card.
             */
            actions: [
              {
                id: "default-ladder-for-new-members",
                title: "Default Ladder for New Members",
                icon: IconProp.List,
                keywords: [
                  "default ladder",
                  "default paging ladder",
                  "default notification rules",
                  "default on-call rules",
                  "new member notification",
                  "how to reach me default",
                ],
                anchor: "default-ladder-for-new-members",
              },
              {
                id: "phone-for-people-on-call",
                title: "Phone for People on Call",
                icon: IconProp.DevicePhoneMobile,
                keywords: [
                  "require phone",
                  "phone method",
                  "require sms",
                  "on-call phone",
                ],
                anchor: "phone-for-people-on-call",
              },
              {
                id: "voicemail-on-on-call-calls",
                title: "Voicemail on On-Call Calls",
                icon: IconProp.Call,
                keywords: [
                  "voicemail",
                  "detect voicemail",
                  "answering machine",
                  "answering machine detection",
                  "missed call",
                ],
                anchor: "voicemail-on-on-call-calls",
              },
              // What on-call calls say after the keys (#12547, CallMessageWords).
              {
                id: "call-message",
                title: "Call Message",
                icon: IconProp.Call,
                keywords: [
                  "call script",
                  "what calls say",
                  "phone call message",
                  "voice message",
                  "spoken message",
                  "call template",
                ],
                anchor: "call-message",
              },
              {
                id: "custom-smtp-configs",
                title: "Custom SMTP Configs",
                icon: IconProp.Email,
                keywords: [
                  "smtp",
                  "custom smtp",
                  "mail server",
                  "email server",
                  "own email server",
                  "microsoft graph",
                ],
                anchor: "custom-smtp-configs",
              },
              {
                id: "twilio-config",
                title: "Twilio Config",
                icon: IconProp.Call,
                keywords: [
                  "twilio",
                  "own twilio account",
                  "sms provider",
                  "phone numbers",
                ],
                anchor: "twilio-config",
              },
            ],
          },
          {
            page: PageMap.SETTINGS_NOTIFICATION_LOGS,
            title: "Notification Logs",
            icon: IconProp.Bell,
            keywords: ["sms logs", "email logs", "call logs", "delivery"],
            settings: [
              "Email Logs",
              "SMS Logs",
              "WhatsApp Logs",
              "Telegram Logs",
              "Webhook Logs",
              "Call Logs",
              "Push Logs",
              "Workspace Logs",
            ],
          },
          {
            page: PageMap.SETTINGS_MOBILE_APPS,
            title: "Mobile Apps",
            icon: IconProp.DevicePhoneMobile,
            keywords: ["ios", "android", "push notifications", "phone app"],
            gate: PageSearchGate.MobileApp,
          },
        ],
      },
      {
        title: "AI",
        pages: [
          {
            page: PageMap.SETTINGS_AI_FEATURES,
            title: "AI Features",
            icon: IconProp.Sparkles,
            keywords: [
              "enable ai",
              "turn on ai",
              "artificial intelligence",
              "two-person approval",
              "second approval",
            ],
            settings: [
              "Enable AI",
              "AI context",
              /*
               * Folded under the page's More settings: each opens the fold
               * at the Daily limits card (PROJECT_AI_DAILY_LIMITS_CARD_KEY).
               */
              { name: "Daily limits", anchor: "DailyLimits" },
              { name: "Daily AI Token Limit", anchor: "DailyLimits" },
              { name: "Daily AI Spend Limit (USD)", anchor: "DailyLimits" },
              /*
               * How far one AI run may go (issue #6440), under the same
               * More settings (PROJECT_AI_RUN_LIMITS_CARD_KEY).
               */
              { name: "Limits per run", anchor: "LimitsPerRun" },
              { name: "Model Calls per Run", anchor: "LimitsPerRun" },
              { name: "Tool Calls per Run", anchor: "LimitsPerRun" },
              { name: "Tokens per Run", anchor: "LimitsPerRun" },
              { name: "Time Limit per Run (Minutes)", anchor: "LimitsPerRun" },
              /*
               * Two people approve a riskier fix: the card under the same
               * More settings (FIX_APPROVALS_CARD_KEY), and its switch.
               */
              { name: "Fix approvals", anchor: "FixApprovals" },
              {
                name: "Two people approve riskier fixes",
                anchor: "FixApprovals",
              },
            ],
          },
          {
            page: PageMap.SETTINGS_AI_LLM_PROVIDERS,
            title: "LLM Providers",
            icon: IconProp.Brain,
            keywords: [
              "openai",
              "anthropic",
              "claude",
              "gpt",
              "model provider",
              "ai provider",
              "server ai default",
            ],
            settings: ["Global LLM Providers"],
          },
          {
            page: PageMap.SETTINGS_AI_CREDITS,
            title: "AI Credits",
            icon: IconProp.Billing,
            gate: PageSearchGate.Billing,
            keywords: ["buy ai credits", "ai usage"],
            settings: ["Current Balance", "Auto Recharge"],
          },
          {
            page: PageMap.SETTINGS_MCP_SERVER,
            title: "MCP Server",
            icon: IconProp.Terminal,
            keywords: [
              "model context protocol",
              "inbound mcp",
              "cursor",
              "ai assistant",
            ],
            settings: ["Connected MCP Clients", "What agents can do"],
          },
          {
            page: PageMap.SETTINGS_AI_EXTERNAL_MCP_SERVERS,
            title: "External MCP Servers",
            icon: IconProp.PuzzlePiece,
            keywords: [
              "mcp tools",
              "outbound mcp",
              "model context protocol",
              "aws",
              "azure",
              "github",
              "ai tools",
            ],
          },
          {
            page: PageMap.SETTINGS_AI_RESULTS,
            title: "AI Results",
            icon: IconProp.ArrowTrendingUp,
            keywords: [
              "pages avoided",
              "fixes verified",
              "root causes confirmed",
              "ai quality",
              "ai outcomes",
            ],
          },
          {
            page: PageMap.SETTINGS_AI_LOGS,
            title: "AI Activity",
            formerTitles: ["AI Logs"],
            icon: IconProp.QueueList,
            keywords: ["ai logs", "llm logs", "ai usage"],
          },
        ],
      },
      {
        title: "Advanced",
        pages: [
          {
            page: PageMap.SETTINGS_DOMAINS,
            title: "Domains",
            icon: IconProp.Globe,
            keywords: ["custom domain", "verify domain", "dns", "txt record"],
          },
          {
            page: PageMap.SETTINGS_APIKEYS,
            title: "API Keys",
            icon: IconProp.Terminal,
            keywords: [
              "api token",
              "access token",
              "create api key",
              "new api key",
            ],
          },
          // Last in Advanced, as the side menu lists it.
          {
            page: PageMap.SETTINGS_IMPORT_FROM_TOOL,
            title: "Import from another tool",
            icon: IconProp.InboxArrowDown,
            /*
             * The tools' names are their "Import from <tool>" actions' own
             * (getToolImportSearchActions), which open the page on that
             * tool: a name typed finds that, not the page beside it.
             */
            keywords: [
              "import",
              "migrate",
              "migration",
              "move to oneuptime",
              "switch to oneuptime",
            ],
            settings: ["Start a new import", "Earlier imports"],
            actions: getToolImportSearchActions(),
          },
        ],
      },
      {
        title: "Billing and Invoices",
        gate: PageSearchGate.Billing,
        pages: [
          {
            page: PageMap.SETTINGS_BILLING,
            title: "Billing",
            icon: IconProp.Billing,
            keywords: [
              "plan",
              "subscription",
              "upgrade",
              "change plan",
              "payment method",
              "credit card",
            ],
            settings: [
              "Current Plan",
              "Payment Methods",
              "Business Details / Billing Address",
              "Customer Balance",
              "Cancel Plan",
            ],
          },
          {
            page: PageMap.SETTINGS_BILLING_INVOICES,
            title: "Invoices",
            icon: IconProp.TextFile,
            keywords: ["receipts", "payments"],
          },
        ],
      },
      {
        title: "Security",
        pages: [
          {
            page: PageMap.SETTINGS_SSO,
            title: "SSO",
            icon: IconProp.Lock,
            /*
             * The SAML and the OpenID Connect providers are on one page:
             * searching for either finds it.
             */
            keywords: [
              "single sign-on",
              "saml",
              "okta",
              "azure ad",
              "entra id",
              "identity provider",
              "oidc",
              "openid connect",
              "oauth",
              /*
               * Require SSO to Sign In's old names (#9278), still typed by
               * people who learned them.
               */
              "require sso for login",
              "force sso for login",
              /*
               * The verified domains each provider serves, by which Sign in
               * with SSO finds it (#9824).
               */
              "sso domains",
              "email domains",
              // The SSO Sign-in Link card's old name, and what it is for (#9918).
              "test single sign on",
              "sso link",
            ],
            settings: [
              "SAML",
              "OpenID Connect (OIDC)",
              /*
               * The project's SSO sign-in link, to share and to test with
               * (#9918). It was the Test Single Sign On (SSO) card: its
               * old name is a keyword above.
               */
              "SSO Sign-in Link",
              "SSO Settings",
              "Require SSO to Sign In",
              // Under Require SSO to Sign In while it is on (#9763).
              "Manage Sign-In with SSO",
            ],
          },
          {
            page: PageMap.SETTINGS_SCIM,
            title: "SCIM",
            icon: IconProp.Refresh,
            keywords: ["user provisioning", "directory sync", "sync users"],
            settings: [
              "SCIM (System for Cross-domain Identity Management)",
              "SCIM User Provisioning",
            ],
          },
          {
            page: PageMap.SETTINGS_AUDIT_LOGS,
            title: "Audit Logs",
            icon: IconProp.List,
            keywords: ["activity log", "audit trail", "who changed"],
          },
          {
            page: PageMap.SETTINGS_AUDIT_LOGS_SETTINGS,
            title: "Audit Logs Settings",
            icon: IconProp.Settings,
            keywords: ["audit log settings", "audit log retention"],
          },
          {
            page: PageMap.SETTINGS_AUDIT_LOGS_EXPORT,
            title: "Audit Log Export",
            icon: IconProp.DocumentArrowUp,
            keywords: ["export audit logs", "s3", "siem", "syslog"],
            settings: ["Export Audit Logs"],
          },
        ],
      },
      {
        title: "Danger Zone",
        pages: [
          {
            page: PageMap.SETTINGS_DANGERZONE,
            title: "Delete Project",
            icon: IconProp.Trash,
            // The menu called it "Danger Zone" until #9134.
            keywords: ["danger zone", "remove project"],
            actions: [
              {
                id: "delete-project",
                title: "Delete Project",
                icon: IconProp.Trash,
                keywords: ["remove project", "close project"],
                permission: PageSearchPermission.DeleteProject,
              },
            ],
          },
        ],
      },
    ],
  },
  {
    /*
     * The pages under Home: Setup health, what is misconfigured in the
     * project (#6812), which no menu links to - Home's "Needs attention"
     * does - so Search finds it by name and by what people ask.
     */
    id: "home",
    title: "Home",
    productPage: PageMap.HOME,
    icon: IconProp.Home,
    iconColor: "slate",
    sections: [
      {
        pages: [
          {
            page: PageMap.HOME_SETUP_HEALTH,
            title: "Setup Health",
            icon: IconProp.Wrench,
            keywords: [
              "misconfigured",
              "is my setup ok",
              "setup check",
              "health check",
              "nobody is paged",
              "what is broken",
              "configuration problems",
            ],
          },
          {
            page: PageMap.HOME_CONNECT,
            title: "Connect / Data Sources",
            icon: IconProp.Link,
            keywords: [
              "connect",
              "data sources",
              "add source",
              "servers",
              "kubernetes",
              "aws",
              "azure",
              "gcp",
              "docker",
              "vmware",
              "proxmox",
              "databases",
              "opentelemetry",
            ],
          },
          {
            page: PageMap.INFRASTRUCTURE_GUIDED_SETUP,
            title: "Connect your servers, Kubernetes or cloud",
            icon: IconProp.RocketLaunch,
            keywords: [
              "infrastructure guided setup",
              "infrastructure setup",
              "connect server",
              "connect host",
              "connect kubernetes",
              "connect cloud",
              "connect docker",
              "guided setup",
            ],
          },
        ],
      },
    ],
  },
  {
    id: "monitors",
    title: "Monitors",
    productPage: PageMap.MONITORS,
    icon: IconProp.AltGlobe,
    iconColor: "blue",
    sections: [
      {
        title: "Monitors",
        pages: [
          {
            ...allListPage(PageMap.MONITORS, "All Monitors"),
            /*
             * A monitor's Criteria were its "Monitor Criteria" (#6817): a
             * page of each monitor, one click from the list.
             */
            keywords: ["monitor criteria", "monitoring criteria"],
          },
          /*
           * The guided setup (#6804): an address, who is told and a test
           * page on one page. Found by what people come to do.
           */
          {
            page: PageMap.MONITOR_GUIDED_SETUP,
            title: "Know when my website or API is down",
            icon: IconProp.AltGlobe,
            keywords: [
              "guided setup",
              "get started",
              "website down",
              "api down",
              "uptime",
              "monitor my website",
            ],
          },
          {
            page: PageMap.MONITOR_GROUPS,
            title: "Monitor Groups",
            icon: IconProp.Squares,
            gate: PageSearchGate.MonitorGroups,
          },
          // A choice, not a fault: beside the monitors, not under Attention Required (#9126).
          {
            page: PageMap.MONITORS_DISABLED,
            title: "Disabled",
            icon: IconProp.Pause,
            keywords: ["disabled monitors", "paused monitors"],
          },
        ],
      },
      {
        title: "Attention Required",
        pages: [
          {
            page: PageMap.MONITORS_INOPERATIONAL,
            title: "Not Operational",
            icon: IconProp.Alert,
            keywords: ["down monitors", "offline monitors", "failing"],
          },
          /*
           * Named as the monitor's own badge names them (#9126), and still
           * found by the menu's old names.
           */
          {
            page: PageMap.MONITORS_PROBE_DISCONNECTED,
            title: "Probes Disconnected",
            icon: IconProp.NoSignal,
            keywords: ["probe disconnected", "offline probes"],
          },
          {
            page: PageMap.MONITORS_PROBE_DISABLED,
            title: "No Probe Enabled",
            icon: IconProp.EyeSlash,
            keywords: [
              "probe disabled",
              "probes not enabled",
              "not checked by any probe",
              "unmonitored monitors",
            ],
          },
        ],
      },
      workspaceSection({
        slack: PageMap.MONITORS_WORKSPACE_CONNECTION_SLACK,
        microsoftTeams: PageMap.MONITORS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
        mattermost: PageMap.MONITORS_WORKSPACE_CONNECTION_MATTERMOST,
      }),
      {
        title: "Rules",
        pages: [
          ownerRules(PageMap.MONITORS_SETTINGS_OWNER_RULES),
          labelRules(PageMap.MONITORS_SETTINGS_LABEL_RULES),
          rulesAuditLogs(
            PageMap.MONITORS_SETTINGS_RULES_AUDIT_LOGS,
            "Audit Logs",
          ),
        ],
      },
      {
        title: "Settings",
        pages: [
          {
            page: PageMap.MONITORS_SETTINGS,
            title: "Monitor Status",
            icon: IconProp.AltGlobe,
            keywords: ["monitor statuses", "operational", "degraded"],
          },
          customFields(PageMap.MONITORS_SETTINGS_CUSTOM_FIELDS),
          {
            page: PageMap.MONITORS_SETTINGS_SECRETS,
            title: "Outbound Monitor Secrets",
            icon: IconProp.Lock,
            keywords: [
              "secrets",
              "monitor secrets",
              "outbound secrets",
              "credentials",
              "passwords",
            ],
          },
          {
            page: PageMap.MONITORS_SETTINGS_INCOMING_REQUEST_SECRETS,
            title: "Inbound Webhook Secrets",
            icon: IconProp.Key,
            keywords: [
              "incoming request secrets",
              "inbound secrets",
              "webhook secret",
              "heartbeat secret",
              "x-oneuptime-secret",
              "incoming request security",
            ],
            settings: [
              "Require a Secret",
              "Require a secret on every request",
              "Requests Without a Secret",
            ],
          },
          {
            page: PageMap.MONITORS_SETTINGS_TEMPLATES,
            title: "Templates",
            icon: IconProp.Template,
            keywords: ["monitor templates"],
          },
          {
            page: PageMap.MONITORS_SETTINGS_PROBES,
            title: "Probes",
            icon: IconProp.Signal,
            keywords: ["custom probe", "private probe", "probe locations"],
          },
        ],
      },
      { title: "Advanced", pages: [archived(PageMap.MONITORS_ARCHIVED)] },
    ],
  },
  {
    id: "incidents",
    title: "Incidents",
    productPage: PageMap.INCIDENTS,
    icon: IconProp.Alert,
    iconColor: "rose",
    sections: [
      {
        title: "Overview",
        pages: [
          allListPage(PageMap.INCIDENTS, "All Incidents"),
          {
            page: PageMap.UNRESOLVED_INCIDENTS,
            title: "Active Incidents",
            icon: IconProp.Alert,
            keywords: ["open incidents", "ongoing incidents", "unresolved"],
          },
          {
            page: PageMap.INCIDENT_POSTMORTEMS,
            title: "Postmortems",
            icon: IconProp.DocumentText,
            keywords: [
              "post mortem",
              "post-incident review",
              "retrospective",
              "rca",
              "postmortem reports",
              "postmortems owed",
            ],
          },
          {
            page: PageMap.INCIDENT_ACTION_ITEMS,
            title: "Action Items",
            icon: IconProp.CheckCircle,
            keywords: [
              "postmortem action items",
              "follow-ups",
              "follow ups",
              "corrective actions",
              "remediation items",
              "overdue action items",
            ],
          },
        ],
      },
      {
        title: "Episodes",
        pages: [
          {
            page: PageMap.INCIDENT_EPISODES,
            title: "All Episodes",
            icon: IconProp.SquareStack3D,
            keywords: ["incident episodes", "grouped incidents"],
          },
          {
            page: PageMap.UNRESOLVED_INCIDENT_EPISODES,
            title: "Active Episodes",
            icon: IconProp.Alert,
          },
        ],
      },
      workspaceSection({
        slack: PageMap.INCIDENTS_WORKSPACE_CONNECTION_SLACK,
        microsoftTeams: PageMap.INCIDENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
        mattermost: PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATTERMOST,
      }),
      {
        title: "Rules",
        pages: [
          {
            page: PageMap.INCIDENTS_SETTINGS_ALL_RULES,
            title: "All Rules",
            icon: IconProp.Play,
            keywords: [
              "rule simulator",
              "test rules",
              "execution order",
              "routing rules",
              "automation rules",
              "dry run",
            ],
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_GROUPING_RULES,
            title: "Grouping Rules",
            icon: IconProp.Filter,
            keywords: ["episode rules", "group incidents", "deduplicate"],
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_ON_CALL_RULES,
            title: "On-Call Rules",
            icon: IconProp.Call,
            keywords: ["who gets paged", "paging", "page on-call"],
          },
          ownerRules(PageMap.INCIDENTS_SETTINGS_OWNER_RULES),
          {
            page: PageMap.INCIDENTS_SETTINGS_RUNBOOK_RULES,
            title: "Runbook Rules",
            icon: IconProp.BookOpen,
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_PRIVACY_RULES,
            title: "Privacy Rules",
            icon: IconProp.Lock,
            keywords: ["private incidents", "visibility"],
          },
          labelRules(PageMap.INCIDENTS_SETTINGS_LABEL_RULES),
          {
            page: PageMap.INCIDENTS_SETTINGS_SLA_RULES,
            title: "SLA Rules",
            icon: IconProp.Clock,
            keywords: ["service level agreement", "response time"],
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_REMINDER_RULES,
            title: "Reminder Rules",
            icon: IconProp.Bell,
            keywords: ["reminders"],
          },
          rulesAuditLogs(
            PageMap.INCIDENTS_SETTINGS_RULES_AUDIT_LOGS,
            "Audit Logs",
          ),
        ],
      },
      {
        title: "Settings",
        pages: [
          {
            page: PageMap.INCIDENTS_SETTINGS_STATE,
            title: "Incident State",
            icon: IconProp.ArrowCircleRight,
            keywords: [
              "acknowledged",
              "resolved",
              "incident status",
              // Where a new incident starts, and the card that says so.
              "initial state",
              "starting state",
              "incidents declared by hand",
              "manually declared incidents",
              "auto acknowledge",
            ],
            settings: ["Start incidents declared by hand acknowledged"],
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_SEVERITY,
            title: "Incident Severity",
            icon: IconProp.Alert,
            keywords: ["priority", "sev1", "p1"],
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_TEMPLATES,
            title: "Incident Templates",
            icon: IconProp.Template,
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES,
            title: "Note Templates",
            icon: IconProp.Pencil,
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES,
            title: "Postmortem Templates",
            icon: IconProp.Book,
            keywords: ["post mortem", "retrospective", "rca"],
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_POSTMORTEM_STATUSES,
            title: "Postmortem Statuses",
            icon: IconProp.ClipboardDocumentCheck,
            keywords: [
              "post mortem status",
              "custom postmortem statuses",
              "in review",
              "not needed",
            ],
          },
          customFields(PageMap.INCIDENTS_SETTINGS_CUSTOM_FIELDS),
          {
            page: PageMap.INCIDENTS_SETTINGS_ROLES,
            title: "Incident Roles",
            icon: IconProp.User,
            keywords: ["incident commander"],
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_MEASUREMENTS,
            title: "Measurements",
            icon: IconProp.Clock,
            keywords: ["mttr", "mtta", "time to resolve", "time to mitigate"],
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_LINKED_ALERTS,
            title: "Linked Alerts",
            icon: IconProp.Link,
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_LIFECYCLE,
            title: "States & Severities",
            icon: IconProp.ArrowCircleRight,
            keywords: ["incident lifecycle"],
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_TEMPLATES_AND_NOTES,
            title: "Templates & Notes",
            icon: IconProp.Template,
            keywords: ["templates and notes"],
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_FIELDS_AND_WORKFLOW,
            title: "Fields & Workflow",
            icon: IconProp.TableCells,
            keywords: ["fields and workflow"],
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_PUBLIC_NOTE_APPROVAL,
            title: "Public Note Approval",
            icon: IconProp.ShieldCheck,
            keywords: [
              "approve public notes",
              "review status page updates",
              "approval steps",
              "approvers",
            ],
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_SUBSCRIBER_NOTIFICATIONS,
            title: "Subscriber Notifications",
            icon: IconProp.Megaphone,
            keywords: [
              "notify subscribers",
              "notify status page subscribers",
              "status page subscribers",
              "subscriber emails",
            ],
            settings: ["Notify status page subscribers by default"],
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_EPISODE_MEMBERSHIP,
            title: "Episode Membership",
            icon: IconProp.SquareStack3D,
            keywords: [
              "episode settings",
              "one episode",
              "only one episode",
              "several episodes",
            ],
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_ON_CALL_POLICY,
            title: "Incident On-Call Policy",
            icon: IconProp.Call,
            keywords: [
              "mandatory on-call policy",
              "on-call policy required",
              "declare incident",
              "incidents declared by hand",
            ],
            settings: ["Require an On-Call Policy"],
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_NUMBERING,
            title: "Numbering",
            icon: IconProp.Hashtag,
            keywords: [
              "incident number",
              "number prefix",
              "next incident number",
              "starting number",
            ],
          },
          {
            page: PageMap.INCIDENTS_SETTINGS_RETENTION,
            title: "Data Retention",
            icon: IconProp.Archive,
            keywords: [
              "incident retention",
              "delete old incidents",
              "delete resolved incidents",
              "how long incidents are kept",
              "database size",
            ],
            settings: ["Resolved Incidents"],
          },
        ],
      },
      incidentAlertAiSection({
        insights: PageMap.INCIDENTS_AI_INSIGHTS,
        logs: PageMap.INCIDENTS_AI_LOGS,
        settings: PageMap.INCIDENTS_SETTINGS_AI,
      }),
    ],
  },
  {
    id: "alerts",
    title: "Alerts",
    productPage: PageMap.ALERTS,
    icon: IconProp.ExclaimationCircle,
    iconColor: "amber",
    sections: [
      {
        title: "Alerts",
        pages: [
          allListPage(PageMap.ALERTS, "All Alerts"),
          {
            page: PageMap.UNRESOLVED_ALERTS,
            title: "Active Alerts",
            icon: IconProp.ExclaimationCircle,
            keywords: ["open alerts", "unresolved"],
          },
        ],
      },
      {
        title: "Episodes",
        pages: [
          {
            page: PageMap.ALERT_EPISODES,
            title: "All Episodes",
            icon: IconProp.SquareStack,
            keywords: ["alert episodes", "grouped alerts"],
          },
          {
            page: PageMap.UNRESOLVED_ALERT_EPISODES,
            title: "Active Episodes",
            icon: IconProp.ExclaimationCircle,
          },
        ],
      },
      workspaceSection({
        slack: PageMap.ALERTS_WORKSPACE_CONNECTION_SLACK,
        microsoftTeams: PageMap.ALERTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
        mattermost: PageMap.ALERTS_WORKSPACE_CONNECTION_MATTERMOST,
      }),
      {
        title: "Rules",
        pages: [
          {
            page: PageMap.ALERTS_SETTINGS_ALL_RULES,
            title: "All Rules",
            icon: IconProp.Play,
            keywords: [
              "rule simulator",
              "test rules",
              "execution order",
              "routing rules",
              "automation rules",
              "alert suppression",
              "silencing",
              "dry run",
            ],
          },
          {
            page: PageMap.ALERTS_SETTINGS_GROUPING_RULES,
            title: "Grouping Rules",
            icon: IconProp.Filter,
            keywords: ["episode rules", "group alerts", "deduplicate"],
          },
          {
            page: PageMap.ALERTS_SETTINGS_ON_CALL_RULES,
            title: "On-Call Rules",
            icon: IconProp.Call,
            keywords: ["who gets paged", "paging", "page on-call"],
          },
          {
            page: PageMap.ALERTS_SETTINGS_INCIDENT_RULES,
            title: "Incident Rules",
            icon: IconProp.ArrowTrendingUp,
            keywords: [
              "escalate to incident",
              "declare incident automatically",
              "alert to incident",
            ],
          },
          ownerRules(PageMap.ALERTS_SETTINGS_OWNER_RULES),
          {
            page: PageMap.ALERTS_SETTINGS_RUNBOOK_RULES,
            title: "Runbook Rules",
            icon: IconProp.BookOpen,
          },
          {
            page: PageMap.ALERTS_SETTINGS_PRIVACY_RULES,
            title: "Privacy Rules",
            icon: IconProp.Lock,
            keywords: ["private alerts", "visibility"],
          },
          labelRules(PageMap.ALERTS_SETTINGS_LABEL_RULES),
          {
            page: PageMap.ALERTS_SETTINGS_REMINDER_RULES,
            title: "Reminder Rules",
            icon: IconProp.Bell,
            keywords: ["reminders"],
          },
          {
            page: PageMap.ALERTS_SETTINGS_RULES_AUDIT_LOGS,
            title: "Audit Logs",
            icon: IconProp.List,
            keywords: ["history", "who changed", "rule changes"],
          },
        ],
      },
      {
        title: "Settings",
        pages: [
          {
            page: PageMap.ALERTS_SETTINGS_LIFECYCLE,
            title: "States & Severities",
            icon: IconProp.ArrowCircleRight,
            keywords: ["alert lifecycle"],
          },
          {
            page: PageMap.ALERTS_SETTINGS_TEMPLATES_AND_FIELDS,
            title: "Templates & Fields",
            icon: IconProp.TableCells,
            keywords: ["templates and fields"],
          },
          {
            page: PageMap.ALERTS_SETTINGS_STATE,
            title: "Alert State",
            icon: IconProp.ArrowCircleRight,
            keywords: ["acknowledged", "resolved", "alert status"],
          },
          {
            page: PageMap.ALERTS_SETTINGS_SEVERITY,
            title: "Alert Severity",
            icon: IconProp.Alert,
            keywords: ["priority"],
          },
          {
            page: PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES,
            title: "Note Templates",
            icon: IconProp.Pencil,
          },
          customFields(PageMap.ALERTS_SETTINGS_CUSTOM_FIELDS),
          {
            page: PageMap.ALERTS_SETTINGS_MEASUREMENTS,
            title: "Measurements",
            icon: IconProp.Clock,
            keywords: ["mtta", "time to resolve"],
          },
          {
            page: PageMap.ALERTS_SETTINGS_EPISODE_MEMBERSHIP,
            title: "Episode Membership",
            icon: IconProp.SquareStack,
            keywords: [
              "episode settings",
              "one episode",
              "only one episode",
              "several episodes",
            ],
          },
          {
            page: PageMap.ALERTS_SETTINGS_NUMBERING,
            title: "Numbering",
            icon: IconProp.Hashtag,
            keywords: [
              "alert number",
              "number prefix",
              "next alert number",
              "starting number",
            ],
          },
          {
            page: PageMap.ALERTS_SETTINGS_RETENTION,
            title: "Data Retention",
            icon: IconProp.Archive,
            keywords: [
              "alert retention",
              "delete old alerts",
              "delete resolved alerts",
              "how long alerts are kept",
              "database size",
            ],
            settings: ["Resolved Alerts"],
          },
        ],
      },
      incidentAlertAiSection({
        insights: PageMap.ALERTS_AI_INSIGHTS,
        logs: PageMap.ALERTS_AI_LOGS,
        settings: PageMap.ALERTS_SETTINGS_AI,
      }),
    ],
  },
  {
    id: "on-call-duty",
    title: "On-Call",
    productPage: PageMap.ON_CALL_DUTY,
    icon: IconProp.Call,
    iconColor: "stone",
    sections: [
      {
        title: "Policies",
        pages: [
          {
            page: PageMap.ON_CALL_DUTY_POLICIES,
            title: "On-Call Policies",
            icon: IconProp.Call,
            keywords: [
              "escalation",
              "escalation policies",
              "escalation rules",
              "paging policy",
              "pager",
              /*
               * One policy, by its name: "on-call policy" also starts the
               * schedules' old name below, and finds the policies first.
               */
              "on-call policy",
              "create on-call policy",
              // Its name before On-Call Duty became On-Call (#6817).
              "on-call duty policies",
            ],
          },
          /*
           * The guided setup (#6805): how you are reached, who else is on
           * call, what if nobody answers and a test page, on one page.
           * Found by what people come to do.
           */
          {
            page: PageMap.ON_CALL_DUTY_GUIDED_SETUP,
            title: "Page the right person when something breaks",
            icon: IconProp.Call,
            keywords: [
              "guided setup",
              "get paged",
              "page me by phone",
              "sms",
              "phone call",
              "escalate",
              "set up on-call",
            ],
          },
          {
            page: PageMap.ON_CALL_DUTY_READINESS,
            title: "Readiness",
            icon: IconProp.ShieldCheck,
            keywords: ["can be paged", "coverage", "unreachable responders"],
          },
          {
            page: PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICIES,
            title: "Incoming Call Policies",
            icon: IconProp.IncomingCall,
            // Its section until #9216.
            keywords: [
              "hotline",
              "phone number",
              "call routing",
              "incoming calls",
            ],
          },
        ],
      },
      {
        title: "Schedules",
        pages: [
          {
            page: PageMap.ON_CALL_DUTY_SCHEDULES,
            title: "On-Call Schedules",
            icon: IconProp.Calendar,
            keywords: [
              "rota",
              "rotation",
              "roster",
              "shifts",
              "who is on call",
              "create on-call schedule",
              // Its names before On-Call Duty became On-Call (#6817).
              "on-call duty schedules",
              "on-call policy schedules",
            ],
          },
          {
            page: PageMap.ON_CALL_DUTY_SCHEDULE_TIMELINE,
            title: "Schedule Timeline",
            icon: IconProp.Timeline,
            keywords: ["rota", "who is on call", "calendar"],
          },
          // Under Schedules since #9701; under Advanced before.
          {
            page: PageMap.ON_CALL_DUTY_POLICY_USER_OVERRIDES,
            title: "User Overrides",
            icon: IconProp.User,
            keywords: ["vacation", "time off", "cover", "swap shift"],
          },
          {
            page: PageMap.ON_CALL_DUTY_HOLIDAY_CALENDARS,
            title: "Holiday Calendars",
            icon: IconProp.Sun,
            keywords: [
              "holidays",
              "public holidays",
              "bank holidays",
              "christmas",
              "days off",
              "ics",
            ],
          },
          {
            page: PageMap.ON_CALL_DUTY_CALENDAR_FEEDS,
            title: "Calendar Feeds",
            icon: IconProp.Link,
            keywords: ["ical", "ics", "google calendar", "outlook"],
          },
        ],
      },
      {
        title: "Advanced",
        pages: [
          {
            page: PageMap.ON_CALL_DUTY_EXECUTION_LOGS,
            title: "Execution Logs",
            icon: IconProp.Logs,
            /*
             * Its card says "On-Call Policy Logs": "policy logs" finds it with
             * "on-call" from where it lives, while "on-call policy" still
             * opens the policies first.
             */
            keywords: ["paging logs", "escalation logs", "policy logs"],
          },
          {
            page: PageMap.ON_CALL_DUTY_POLICIES_ARCHIVED,
            title: "Archived Policies",
            icon: IconProp.Archive,
          },
        ],
      },
      {
        title: "Reports",
        pages: [
          {
            page: PageMap.ON_CALLDUTY_USER_TIME_LOGS,
            title: "User On-Call Time",
            icon: IconProp.Clock,
            keywords: ["on-call hours", "time report"],
          },
        ],
      },
      workspaceSection({
        slack: PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_SLACK,
        microsoftTeams:
          PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
        mattermost: PageMap.ON_CALL_DUTY_WORKSPACE_CONNECTION_MATTERMOST,
      }),
      {
        title: "Settings",
        pages: [
          customFields(PageMap.ON_CALL_DUTY_SETTINGS_CUSTOM_FIELDS),
          labelRules(PageMap.ON_CALL_DUTY_SETTINGS_LABEL_RULES),
          ownerRules(PageMap.ON_CALL_DUTY_SETTINGS_OWNER_RULES),
        ],
      },
    ],
  },
  {
    id: "status-pages",
    title: "Status Pages",
    productPage: PageMap.STATUS_PAGES,
    icon: IconProp.CheckCircle,
    iconColor: "emerald",
    sections: [
      {
        title: "Status Pages",
        pages: [
          {
            page: PageMap.STATUS_PAGES,
            title: "All Status Pages",
            icon: IconProp.CheckCircle,
            keywords: ["create status page", "public status page"],
          },
          /*
           * The guided setup (#6806): a name, the monitors it shows and what
           * customers see, on one page. Found by what people come to do.
           */
          {
            page: PageMap.STATUS_PAGES_GUIDED_SETUP,
            title: "Publish a status page",
            icon: IconProp.CheckCircle,
            keywords: [
              "guided setup",
              "get started",
              "status page setup",
              "show uptime to customers",
              "public status",
            ],
          },
          {
            page: PageMap.STATUS_PAGE_ANNOUNCEMENTS,
            title: "Announcements",
            icon: IconProp.Announcement,
            keywords: ["status page notice", "post an update"],
          },
        ],
      },
      {
        title: "Rules",
        pages: [
          ownerRules(PageMap.STATUS_PAGES_SETTINGS_OWNER_RULES),
          labelRules(PageMap.STATUS_PAGES_SETTINGS_LABEL_RULES),
          rulesAuditLogs(
            PageMap.STATUS_PAGES_SETTINGS_RULES_AUDIT_LOGS,
            "Audit Logs",
          ),
        ],
      },
      {
        title: "Settings",
        pages: [
          {
            page: PageMap.STATUS_PAGES_SETTINGS_ANNOUNCEMENT_TEMPLATES,
            title: "Announcement Templates",
            icon: IconProp.Announcement,
          },
          {
            page: PageMap.STATUS_PAGES_SETTINGS_SUBSCRIBER_NOTIFICATION_TEMPLATES,
            title: "Subscriber Templates",
            icon: IconProp.Email,
            keywords: ["subscriber emails", "subscriber notification"],
          },
          customFields(PageMap.STATUS_PAGES_SETTINGS_CUSTOM_FIELDS),
        ],
      },
      { title: "Advanced", pages: [archived(PageMap.STATUS_PAGES_ARCHIVED)] },
    ],
  },
  {
    id: "scheduled-maintenance",
    title: "Scheduled Maintenance",
    productPage: PageMap.SCHEDULED_MAINTENANCE_EVENTS,
    icon: IconProp.Clock,
    iconColor: "cyan",
    sections: [
      {
        title: "Overview",
        pages: [
          {
            ...allListPage(
              PageMap.SCHEDULED_MAINTENANCE_EVENTS,
              "All Maintenance Events",
            ),
            // Its names before a record became a maintenance event (#6817).
            keywords: [
              "all events",
              "scheduled maintenance events",
              "scheduled events",
            ],
          },
          {
            page: PageMap.ONGOING_SCHEDULED_MAINTENANCE_EVENTS,
            title: "Ongoing Maintenance Events",
            icon: IconProp.Clock,
            // "ongoing events" was its name (#6817).
            keywords: ["maintenance in progress", "ongoing events"],
          },
          {
            page: PageMap.SCHEDULED_MAINTENANCE_EVENTS_CALENDAR,
            title: "Maintenance Calendar",
            icon: IconProp.Calendar,
            keywords: [
              "calendar view",
              "maintenance schedule",
              "subscribe to calendar",
              "ical feed",
            ],
          },
        ],
      },
      workspaceSection({
        slack: PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_SLACK,
        microsoftTeams:
          PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
        mattermost:
          PageMap.SCHEDULED_MAINTENANCE_EVENTS_WORKSPACE_CONNECTION_MATTERMOST,
      }),
      {
        title: "Rules",
        pages: [
          ownerRules(PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_OWNER_RULES),
          {
            page: PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_RUNBOOK_RULES,
            title: "Runbook Rules",
            icon: IconProp.BookOpen,
          },
          labelRules(PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_LABEL_RULES),
          {
            page: PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_REMINDER_RULES,
            title: "Reminder Rules",
            icon: IconProp.Bell,
            keywords: ["reminders"],
          },
          rulesAuditLogs(
            PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_RULES_AUDIT_LOGS,
            "Audit Logs",
          ),
        ],
      },
      {
        title: "Settings",
        pages: [
          {
            page: PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_STATE,
            title: "Maintenance State",
            icon: IconProp.ArrowCircleRight,
            // "event state" was its name (#6817).
            keywords: ["maintenance states", "event state"],
          },
          {
            page: PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_TEMPLATES,
            title: "Maintenance Templates",
            icon: IconProp.Template,
            // "event templates" was its name (#6817).
            keywords: ["event templates"],
          },
          {
            page: PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NOTE_TEMPLATES,
            title: "Note Templates",
            icon: IconProp.Pencil,
          },
          customFields(
            PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_CUSTOM_FIELDS,
          ),
          {
            page: PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_MEASUREMENTS,
            title: "Measurements",
            icon: IconProp.Clock,
          },
          {
            page: PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_PUBLIC_NOTE_APPROVAL,
            title: "Public Note Approval",
            icon: IconProp.ShieldCheck,
            keywords: [
              "approve public notes",
              "review status page updates",
              "approval steps",
              "approvers",
            ],
          },
          {
            page: PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_CALENDAR,
            title: "Calendar Settings",
            icon: IconProp.Calendar,
            keywords: [
              "external calendars",
              "add external calendar",
              "ics feed",
              "public holidays",
              "change freeze",
            ],
          },
          {
            page: PageMap.SCHEDULED_MAINTENANCE_EVENTS_SETTINGS_NUMBERING,
            title: "Numbering",
            icon: IconProp.Hashtag,
            keywords: [
              "maintenance number",
              "number prefix",
              "next maintenance number",
              "starting number",
            ],
          },
        ],
      },
    ],
  },
  {
    id: "slos",
    title: "SLOs",
    productPage: PageMap.SLOS,
    icon: IconProp.Gauge,
    iconColor: "violet",
    sections: [
      {
        title: "Service Level Objectives",
        pages: [{ page: PageMap.SLOS, title: "SLOs", icon: IconProp.Gauge }],
      },
      // The rules that post SLOs' error budget policy changes to chat.
      workspaceSection({
        slack: PageMap.SLOS_WORKSPACE_CONNECTION_SLACK,
        microsoftTeams: PageMap.SLOS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
        mattermost: PageMap.SLOS_WORKSPACE_CONNECTION_MATTERMOST,
      }),
      ...resourceSettingsSections({
        ownerRules: PageMap.SLOS_SETTINGS_OWNER_RULES,
        labelRules: PageMap.SLOS_SETTINGS_LABEL_RULES,
        archived: PageMap.SLOS_ARCHIVED,
      }),
    ],
  },
  {
    id: "logs",
    title: "Logs",
    productPage: PageMap.LOGS,
    icon: IconProp.Logs,
    iconColor: "amber",
    sections: [
      {
        pages: [
          {
            page: PageMap.LOGS,
            title: "Viewer",
            icon: IconProp.List,
            keywords: ["log search", "log explorer", "search logs"],
          },
          {
            page: PageMap.LOGS_INSIGHTS,
            title: "Insights (explorer analytics)",
            icon: IconProp.ChartBar,
            keywords: ["log patterns", "top errors"],
          },
          setupGuide(PageMap.LOGS_DOCUMENTATION),
        ],
      },
      {
        title: "Log Settings",
        pages: [
          {
            page: PageMap.LOGS_SETTINGS_PIPELINES,
            title: "Pipelines",
            icon: IconProp.Logs,
            keywords: ["log pipelines", "parse logs", "processors"],
          },
          {
            page: PageMap.LOGS_SETTINGS_DROP_FILTERS,
            title: "Drop Filters",
            icon: IconProp.Filter,
            keywords: [
              "drop logs",
              "reduce log volume",
              "drop & sampling",
              "sampling",
            ],
          },
          {
            page: PageMap.LOGS_SETTINGS_SCRUB_RULES,
            title: "Scrub Rules",
            icon: IconProp.ShieldCheck,
            keywords: [
              "pii",
              "redact",
              "mask sensitive data",
              "scrubbing rules",
              "privacy",
            ],
          },
          {
            page: PageMap.LOGS_SETTINGS_RECORDING_RULES,
            title: "Recording Rules",
            icon: IconProp.Calculator,
            keywords: ["log metrics", "logs to metrics", "derived metrics"],
          },
        ],
      },
      telemetryAiSection({
        insights: PageMap.LOGS_AI_INSIGHTS,
        logs: PageMap.LOGS_AI_ACTIVITY,
        logsTitle: "Activity",
        settings: PageMap.LOGS_AI_SETTINGS,
        keywords: {
          insights: [
            "error logs",
            "missing logging",
            "noisy logs",
            "unlogged failures",
            "logs without trace id",
          ],
          logs: ["ai logs", "ai activity", "fix pull requests"],
          settings: [
            "ai settings",
            "ai rules",
            "find and fix error, missing and noisy logs",
            "log remediation",
            "auto fix",
          ],
        },
      }),
    ],
  },
  {
    id: "metrics",
    title: "Metrics",
    productPage: PageMap.METRICS,
    icon: IconProp.Heartbeat,
    iconColor: "purple",
    sections: [
      {
        pages: [
          {
            page: PageMap.METRICS,
            title: "Viewer",
            icon: IconProp.List,
            keywords: ["metric explorer", "search metrics"],
          },
          {
            page: PageMap.METRICS_PROMQL,
            title: "PromQL",
            icon: IconProp.Code,
            keywords: [
              "prometheus",
              "query metrics",
              "metrics query language",
              "grafana",
              "prometheus data source",
            ],
          },
          {
            page: PageMap.METRICS_INSIGHTS,
            title: "Insights (explorer analytics)",
            icon: IconProp.ChartBar,
          },
          setupGuide(PageMap.METRICS_DOCUMENTATION),
        ],
      },
      {
        title: "Metric Settings",
        pages: [
          {
            page: PageMap.METRICS_SETTINGS_PIPELINE_RULES,
            title: "Pipeline Rules",
            icon: IconProp.Filter,
            keywords: [
              "metric pipelines",
              "drop metrics",
              "drop & sampling",
              "scrubbing rules",
              "privacy",
              "pii",
            ],
          },
          {
            page: PageMap.METRICS_SETTINGS_RECORDING_RULES,
            title: "Recording Rules",
            icon: IconProp.Calculator,
            keywords: ["derived metrics", "prometheus recording rules"],
          },
        ],
      },
      telemetryAiSection({
        insights: PageMap.METRICS_AI_INSIGHTS,
        logs: PageMap.METRICS_AI_LOGS,
        settings: PageMap.METRICS_AI_SETTINGS,
        keywords: {
          insights: [
            "high cardinality",
            "too many series",
            "histogram buckets",
            "missing metrics",
            "metric naming",
          ],
          logs: ["ai logs", "ai activity", "fix pull requests"],
          settings: [
            "ai settings",
            "ai rules",
            "improve metrics and add missing ones",
            "metrics remediation",
            "auto fix",
          ],
        },
      }),
    ],
  },
  {
    id: "traces",
    title: "Traces",
    productPage: PageMap.TRACES,
    icon: IconProp.Waterfall,
    iconColor: "yellow",
    sections: [
      {
        pages: [
          {
            page: PageMap.TRACES,
            title: "Viewer",
            icon: IconProp.List,
            keywords: ["trace search", "spans", "search traces"],
          },
          {
            page: PageMap.TRACES_INSIGHTS,
            title: "Insights (explorer analytics)",
            icon: IconProp.ChartBar,
          },
          setupGuide(PageMap.TRACES_DOCUMENTATION),
        ],
      },
      {
        title: "Trace Settings",
        pages: [
          {
            page: PageMap.TRACES_SETTINGS_PIPELINES,
            title: "Pipelines",
            icon: IconProp.Activity,
            keywords: ["trace pipelines", "span processors"],
          },
          {
            page: PageMap.TRACES_SETTINGS_DROP_FILTERS,
            title: "Drop Filters",
            icon: IconProp.Filter,
            keywords: ["drop spans", "sampling", "drop & sampling"],
          },
          {
            page: PageMap.TRACES_SETTINGS_SCRUB_RULES,
            title: "Scrub Rules",
            icon: IconProp.ShieldCheck,
            keywords: [
              "pii",
              "redact",
              "mask sensitive data",
              "scrubbing rules",
              "privacy",
            ],
          },
          {
            page: PageMap.TRACES_SETTINGS_RECORDING_RULES,
            title: "Recording Rules",
            icon: IconProp.Calculator,
            keywords: ["span metrics"],
          },
        ],
      },
      telemetryAiSection({
        insights: PageMap.TRACES_AI_INSIGHTS,
        logs: PageMap.TRACES_AI_LOGS,
        settings: PageMap.TRACES_AI_SETTINGS,
        keywords: {
          insights: [
            "slow operations",
            "failing operations",
            "slow endpoints",
            "missing tracing",
            "n+1 queries",
          ],
          logs: ["ai logs", "ai activity", "fix pull requests"],
          settings: [
            "ai settings",
            "ai rules",
            "find and fix slow and failing operations",
            "performance remediation",
            "auto fix",
          ],
        },
      }),
    ],
  },
  {
    id: "profiles",
    title: "Profiles",
    productPage: PageMap.PROFILES,
    icon: IconProp.Fire,
    iconColor: "red",
    sections: [
      {
        title: "Profiles",
        pages: [
          {
            page: PageMap.PROFILES,
            title: "Overview",
            icon: IconProp.Bolt,
            keywords: [
              "flame graph",
              "cpu profiling",
              // Its names before they became Profiles (#6817).
              "performance profiles",
              "profiler",
              "continuous profiling",
            ],
          },
          {
            page: PageMap.PROFILES_INSIGHTS,
            title: "All profiles",
            icon: IconProp.List,
          },
        ],
      },
      telemetryAiSection({
        insights: PageMap.PROFILES_AI_INSIGHTS,
        logs: PageMap.PROFILES_AI_LOGS,
        settings: PageMap.PROFILES_AI_SETTINGS,
        keywords: {
          insights: [
            "slow code",
            "slow functions",
            "performance problems",
            "hot functions",
          ],
          logs: ["ai logs", "ai activity", "fix pull requests"],
          settings: [
            "ai settings",
            "ai rules",
            "find and fix slow code",
            "performance remediation",
            "auto fix",
          ],
        },
      }),
      {
        title: "Help",
        pages: [
          {
            page: PageMap.PROFILES_DOCUMENTATION,
            title: "Setup guide",
            icon: IconProp.Book,
            keywords: ["documentation", "install"],
          },
        ],
      },
    ],
  },
  {
    id: "exceptions",
    title: "Exceptions",
    productPage: PageMap.EXCEPTIONS,
    icon: IconProp.Bug,
    iconColor: "orange",
    sections: [
      {
        pages: [
          {
            page: PageMap.EXCEPTIONS,
            title: "Exceptions",
            icon: IconProp.Alert,
            // Its name in the docs before it became Exceptions (#6817).
            keywords: ["exception tracking"],
          },
          {
            page: PageMap.EXCEPTIONS_OVERVIEW,
            title: "Insights (explorer analytics)",
            icon: IconProp.ChartBar,
            keywords: ["error trends", "top errors"],
          },
          {
            page: PageMap.EXCEPTIONS_SETTINGS_SOURCE_MAPS,
            title: "Source Maps",
            icon: IconProp.Code,
            keywords: [
              "sourcemaps",
              "unminify",
              "stack trace",
              "minified",
              "settings",
            ],
          },
          setupGuide(PageMap.EXCEPTIONS_DOCUMENTATION),
        ],
      },
      telemetryAiSection({
        insights: PageMap.EXCEPTIONS_AI_INSIGHTS,
        logs: PageMap.EXCEPTIONS_AI_LOGS,
        settings: PageMap.EXCEPTIONS_AI_SETTINGS,
        keywords: {
          insights: [
            "new exceptions",
            "rising exceptions",
            "exception spikes",
            "missing stack traces",
          ],
          logs: ["ai logs", "ai activity", "fix pull requests"],
          settings: [
            "ai settings",
            "ai rules",
            "find and fix new and rising exceptions",
            "exception remediation",
            "auto fix",
          ],
        },
      }),
    ],
  },
  {
    id: "llm",
    title: "LLM Observability",
    formerTitles: ["AI / LLM", "AI/LLM"],
    productPage: PageMap.LLM,
    icon: IconProp.CPUChip,
    iconColor: "teal",
    sections: [
      {
        pages: [
          {
            page: PageMap.LLM_CONVERSATIONS,
            title: "Conversations",
            icon: IconProp.ChatBubbleLeftRight,
            keywords: [
              "chats",
              "sessions",
              "replay",
              "prompts",
              "answers",
              "transcript",
            ],
          },
          {
            page: PageMap.LLM_CALLS,
            title: "Calls",
            icon: IconProp.List,
            keywords: ["llm calls", "prompts", "completions"],
          },
          {
            page: PageMap.LLM_USAGE,
            title: "Usage",
            icon: IconProp.ChartBar,
            keywords: ["tokens", "llm cost"],
          },
          {
            page: PageMap.LLM_ALERTS,
            title: "Alerts",
            icon: IconProp.Bell,
            keywords: [
              "ai alerts",
              "bad answers",
              "refusals",
              "hallucination",
              "ai monitor",
            ],
          },
          {
            page: PageMap.LLM_BUDGETS,
            title: "Budgets",
            icon: IconProp.Billing,
            keywords: ["llm spend limit"],
          },
          {
            page: PageMap.LLM_PRICING,
            title: "Pricing",
            icon: IconProp.Billing,
            keywords: ["model prices", "token prices"],
          },
          {
            page: PageMap.LLM_CONNECT,
            title: "Connect",
            icon: IconProp.Link,
            keywords: [
              "setup guide",
              "documentation",
              "openai",
              "anthropic",
              "azure openai",
              "foundry",
              "bedrock",
              "vertex ai",
              "claude enterprise",
              "copilot",
              "employee chats",
            ],
          },
        ],
      },
    ],
  },
  {
    id: "security-events",
    title: "Security Events",
    productPage: PageMap.SECURITY_EVENTS_OVERVIEW,
    icon: IconProp.ShieldExclamation,
    iconColor: "rose",
    /*
     * The menu's sections and their pages, as SecurityEventsNavigation.ts
     * lists them: each page of the case queue and of the runs a page of its
     * own, and the Workspace section's Slack and Microsoft Teams pages,
     * where security cases are posted to channels.
     */
    sections: [
      {
        title: "Overview",
        pages: [
          {
            page: PageMap.SECURITY_EVENTS_OVERVIEW,
            title: "Overview",
            icon: IconProp.ChartBar,
            keywords: [
              "soc",
              "security operations",
              "mttr",
              "mean time",
              "get started",
              "set up security",
            ],
          },
        ],
      },
      {
        title: "Security Cases",
        pages: [
          {
            page: PageMap.SECURITY_CASES,
            title: "Open Cases",
            icon: IconProp.ShieldExclamation,
            keywords: [
              "security cases",
              "case queue",
              "security incidents",
              "triage",
              "investigations",
              "alerts queue",
            ],
          },
          {
            page: PageMap.SECURITY_CASES_ASSIGNED_TO_ME,
            title: "Assigned to Me",
            icon: IconProp.User,
            keywords: ["my cases", "my security cases", "mine"],
          },
          {
            page: PageMap.SECURITY_CASES_UNASSIGNED,
            title: "Unassigned",
            icon: IconProp.Inbox,
            keywords: ["unassigned cases", "nobody assigned", "pick up"],
          },
          {
            page: PageMap.SECURITY_CASES_CLOSED,
            title: "Closed Cases",
            icon: IconProp.CheckCircle,
            keywords: ["verdicts", "false positives", "resolved cases"],
          },
          {
            page: PageMap.SECURITY_CASES_ALL,
            title: "All Cases",
            icon: IconProp.RectangleStack,
            keywords: ["every case", "case history"],
          },
        ],
      },
      {
        title: "Events",
        pages: [
          {
            page: PageMap.SECURITY_EVENTS,
            title: "Events",
            icon: IconProp.List,
            keywords: ["siem", "security logs"],
          },
          {
            page: PageMap.SECURITY_EVENTS_HUNTS,
            title: "Hunts",
            icon: IconProp.ViewfinderCircle,
            keywords: [
              "threat hunting",
              "saved searches",
              "scheduled searches",
              "hunting queries",
              "bookmarks",
            ],
          },
          {
            page: PageMap.SECURITY_EVENTS_HUNT_LIBRARY,
            title: "Hunt Library",
            icon: IconProp.SquareStack,
            keywords: [
              "starter hunts",
              "hunt templates",
              "ready-made searches",
              "hunting queries",
              "threat hunting",
            ],
          },
          {
            page: PageMap.SECURITY_EVENTS_CAMPAIGNS,
            title: "Campaigns",
            icon: IconProp.Flag,
            keywords: [
              "attackers",
              "scanners",
              "web attacks",
              "sql injection",
              "path traversal",
            ],
          },
          {
            page: PageMap.SECURITY_EVENTS_ENTITY_RISK,
            title: "Entity Risk",
            icon: IconProp.Fire,
            // Entities folded into it: its words find it too.
            keywords: [
              "risk score",
              "risk based alerting",
              "rba",
              "user risk",
              "host risk",
              "riskiest entities",
              "risky users",
              "risky hosts",
              "ueba",
              "entities",
              "entity lookup",
            ],
          },
          {
            page: PageMap.SECURITY_EVENTS_CORRELATE,
            title: "Correlate",
            icon: IconProp.Share,
          },
        ],
      },
      {
        title: "Detections",
        pages: [
          {
            page: PageMap.SECURITY_EVENTS_DETECTION_RULES,
            title: "Detection Rules",
            icon: IconProp.ShieldCheck,
            keywords: [
              "sigma rules",
              "threat detection",
              "retrohunt",
              "run on past events",
              "backtest",
            ],
          },
          {
            page: PageMap.SECURITY_EVENTS_RULE_EXCEPTIONS,
            title: "Rule Exceptions",
            icon: IconProp.EyeSlash,
            keywords: [
              "detection exceptions",
              "allow list",
              "suppressions",
              "false positives",
              "tuning",
            ],
          },
          {
            page: PageMap.SECURITY_EVENTS_WATCHLISTS,
            title: "Watchlists",
            icon: IconProp.QueueList,
            keywords: [
              "reference lists",
              "value lists",
              "lookups",
              "vip users",
              "critical hosts",
              "known-bad hashes",
            ],
          },
          {
            page: PageMap.SECURITY_EVENTS_RULE_LIBRARY,
            title: "Rule Library",
            icon: IconProp.SquareStack3D,
            keywords: ["detection library", "curated detections", "sigma"],
          },
          {
            page: PageMap.SECURITY_EVENTS_THREAT_INTEL,
            title: "Threat Intel",
            icon: IconProp.Bug,
            keywords: [
              "threat intelligence",
              "indicators of compromise",
              "ioc",
            ],
          },
          {
            page: PageMap.SECURITY_EVENTS_ATTACK_COVERAGE,
            title: "ATT&CK Coverage",
            icon: IconProp.TableCells,
            keywords: ["mitre", "attack matrix", "tactics", "techniques"],
          },
        ],
      },
      {
        title: "Playbooks",
        pages: [
          {
            page: PageMap.SECURITY_PLAYBOOKS,
            title: "Playbooks",
            icon: IconProp.Bolt,
            keywords: ["soar", "automated response", "response automation"],
          },
          {
            page: PageMap.SECURITY_PLAYBOOK_RUNS_WAITING_FOR_APPROVAL,
            title: "Approvals",
            icon: IconProp.PauseCircle,
            keywords: [
              "waiting for approval",
              "pending approvals",
              "approve a step",
            ],
          },
          {
            page: PageMap.SECURITY_PLAYBOOK_RUNS,
            title: "Playbook Runs",
            icon: IconProp.Play,
            keywords: ["run history", "soar runs"],
          },
          {
            page: PageMap.SECURITY_AUTOMATIC_RESPONSE,
            title: "Automatic Response",
            icon: IconProp.HandRaised,
            keywords: [
              "auto block",
              "block scanners",
              "block brute force",
              "fail2ban",
              "challenge bots",
            ],
            settings: [
              /*
               * Folded under the page's More settings (#10746): the result
               * opens the fold at its card (HOURLY_LIMIT_CARD_KEY).
               */
              { name: "Hourly Limit", anchor: "hourly-limit" },
            ],
          },
          {
            page: PageMap.SECURITY_BLOCKLIST,
            title: "Blocklist",
            icon: IconProp.NoSymbol,
            keywords: [
              "block an ip address",
              "blocked addresses",
              "ip blocklist",
              "deny list",
              "lift a block",
            ],
          },
          {
            page: PageMap.SECURITY_BLOCKLIST_FEEDS,
            title: "Blocklist Feeds",
            icon: IconProp.CloudArrowDown,
            keywords: [
              "blocklist feed",
              "external dynamic list",
              "threat feed",
              "firewall feed url",
              "palo alto edl",
              "fortigate threat feed",
              "nftables blocklist",
              "nginx deny list",
            ],
          },
          {
            page: PageMap.SECURITY_PROTECTED_ENTITIES,
            title: "Protected Entities",
            icon: IconProp.Lock,
            keywords: [
              "protected users",
              "protected hosts",
              "protected addresses",
              "containment exclusions",
              "break-glass accounts",
            ],
          },
        ],
      },
      {
        title: "AI",
        pages: [
          {
            page: PageMap.SECURITY_EVENTS_SETTINGS_AI,
            title: "Settings",
            icon: IconProp.Settings,
            keywords: [
              "ai triage",
              "triage new cases",
              "oneuptime ai security",
              "automatic triage",
              "automatic response",
              "ai response",
              "block on its own",
              // The card under the switches: What OneUptime AI may do on a case.
              "what oneuptime ai may do",
              // OneUptime AI responding first to new cases (#10353).
              "respond first",
              "hold new cases",
              "wait before paging",
              "page now",
            ],
            settings: [
              "Work cases end to end",
              "Let OneUptime AI respond first",
            ],
          },
        ],
      },
      workspaceSection({
        slack: PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_SLACK,
        microsoftTeams:
          PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
        mattermost: PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATTERMOST,
      }),
      {
        title: "Connections",
        pages: [
          {
            page: PageMap.SECURITY_EVENTS_CONNECTIONS,
            title: "Connections",
            icon: IconProp.Link,
            keywords: [
              "security sources",
              "connect a source",
              "your logs",
              "send to siem",
              "google secops",
            ],
          },
          setupGuide(PageMap.SECURITY_EVENTS_DOCUMENTATION),
        ],
      },
      {
        title: "Settings",
        pages: [
          {
            page: PageMap.SECURITY_EVENTS_SETTINGS_CASE_PRIORITIES,
            title: "Case Priorities",
            icon: IconProp.Signal,
            keywords: [
              "security case priority",
              "case severity",
              "p1",
              "rename priorities",
            ],
          },
          {
            page: PageMap.SECURITY_EVENTS_SETTINGS_RESPONSE_TARGETS,
            title: "Response Targets",
            icon: IconProp.Clock,
            keywords: [
              "sla",
              "case sla",
              "time to acknowledge",
              "time to contain",
              "breach",
            ],
          },
          {
            page: PageMap.SECURITY_EVENTS_SETTINGS_CASE_STATUSES,
            title: "Case Statuses",
            icon: IconProp.ArrowCircleRight,
            keywords: [
              "security case status",
              "case states",
              "custom case status",
              "case workflow",
              "auto contain",
              "verified containment",
            ],
            settings: ["Mark Cases Contained When Verified"],
          },
          {
            page: PageMap.SECURITY_EVENTS_SETTINGS_CUSTOM_FIELDS,
            title: "Custom Fields",
            icon: IconProp.ViewColumns,
            keywords: [
              "security case custom fields",
              "case fields",
              "case custom field",
              "business unit",
            ],
          },
          {
            page: PageMap.SECURITY_EVENTS_SETTINGS_NOTE_TEMPLATES,
            title: "Note Templates",
            icon: IconProp.Pencil,
            keywords: [
              "security case note templates",
              "case note template",
              "triage template",
              "containment checklist",
            ],
          },
          {
            page: PageMap.SECURITY_EVENTS_SETTINGS_NUMBERING,
            title: "Numbering",
            icon: IconProp.Hashtag,
            keywords: [
              "case number prefix",
              "case-",
              "next case number",
              "case numbers",
            ],
          },
          {
            page: PageMap.SECURITY_EVENTS_SETTINGS_RISK_SCORING,
            title: "Risk Scoring",
            icon: IconProp.Gauge,
            keywords: [
              "risk threshold",
              "entity criticality",
              "asset criticality",
              "risk cases",
            ],
          },
          {
            page: PageMap.SECURITY_EVENTS_SETTINGS_ERASURE_REQUESTS,
            title: "Erasure Requests",
            icon: IconProp.UserMinus,
            keywords: [
              "erase person",
              "right to erasure",
              "gdpr",
              "forget user",
              "user vault",
              "data subject request",
            ],
          },
        ],
      },
    ],
  },
  {
    id: "data-security",
    title: "Data Security",
    productPage: PageMap.DATA_SECURITY_OVERVIEW,
    icon: IconProp.ShieldCheck,
    iconColor: "violet",
    /*
     * The menu's sections and their pages, as DataSecurityNavigation.ts
     * lists them. A store's pages and an issue's need the record, so they
     * are not here.
     */
    sections: [
      {
        title: "Data Security",
        pages: [
          {
            page: PageMap.DATA_SECURITY_OVERVIEW,
            title: "Overview",
            icon: IconProp.ChartBar,
            keywords: [
              "dspm",
              "data security posture",
              "what to fix first",
              "scan coverage",
            ],
          },
          {
            page: PageMap.DATA_SECURITY_STORES,
            title: "Data Stores",
            icon: IconProp.Database,
            keywords: [
              "buckets",
              "s3 buckets",
              "storage accounts",
              "data inventory",
              "add database",
            ],
          },
          {
            page: PageMap.DATA_SECURITY_ISSUES,
            title: "Issues",
            icon: IconProp.ShieldExclamation,
            keywords: [
              "data security issues",
              "public buckets",
              "unencrypted",
              "misconfigurations",
            ],
          },
          {
            page: PageMap.DATA_SECURITY_AI,
            title: "AI",
            icon: IconProp.Sparkles,
            keywords: [
              "data security ai",
              "ai proposals",
              "waiting for you",
              "done by ai",
              "approve ai changes",
              "oneuptime ai data security",
              "data security ai rules",
              "what ai may do without asking",
            ],
            settings: ["Work on new issues"],
          },
          {
            page: PageMap.DATA_SECURITY_SENSITIVE_DATA,
            title: "Sensitive Data",
            icon: IconProp.Fingerprint,
            keywords: [
              "pii",
              "personal data",
              "credit card numbers",
              "data classification",
            ],
          },
          {
            page: PageMap.DATA_SECURITY_TELEMETRY,
            title: "In Your Telemetry",
            icon: IconProp.Logs,
            keywords: [
              "pii in logs",
              "secrets in logs",
              "sensitive data in traces",
              "scrub",
            ],
          },
          {
            page: PageMap.DATA_SECURITY_FLOWS,
            title: "Data Flows",
            icon: IconProp.Share,
            keywords: ["data lineage", "where data goes", "ai providers"],
          },
          {
            page: PageMap.DATA_SECURITY_ACCESS,
            title: "Access",
            icon: IconProp.Key,
            keywords: [
              "who can reach",
              "external access",
              "public access",
              "permissions",
            ],
          },
          {
            page: PageMap.DATA_SECURITY_COMPLIANCE,
            title: "Compliance",
            icon: IconProp.ClipboardDocumentCheck,
            keywords: [
              "gdpr",
              "pci dss",
              "hipaa",
              "soc 2",
              "record of processing",
            ],
          },
          /*
           * Under Compliance, not in the menu (#10375): the record of
           * processing's drafts, a store at a time, and a framework's audit
           * evidence.
           */
          {
            page: PageMap.DATA_SECURITY_REVIEW_DRAFTS,
            title: "Review Drafts",
            icon: IconProp.Sparkles,
            keywords: [
              "record of processing",
              "legal basis",
              "retention",
              "ropa",
            ],
          },
          {
            page: PageMap.DATA_SECURITY_AUDIT_EVIDENCE,
            title: "Audit Evidence",
            icon: IconProp.DocumentText,
            keywords: ["auditor", "soc 2 evidence", "gdpr evidence"],
          },
        ],
      },
      {
        title: "Settings",
        pages: [
          {
            page: PageMap.DATA_SECURITY_SETTINGS_DATA_TYPES,
            title: "Data Types",
            icon: IconProp.TableCells,
            keywords: ["custom data types", "classifiers", "detectors"],
          },
          {
            page: PageMap.DATA_SECURITY_SETTINGS_CHECKS,
            title: "Checks",
            icon: IconProp.CheckCircle,
            keywords: ["data security checks", "turn off a check", "severity"],
          },
          {
            page: PageMap.DATA_SECURITY_SETTINGS_RESIDENCY,
            title: "Residency Rules",
            icon: IconProp.Globe,
            keywords: ["data residency", "allowed regions", "data location"],
          },
          {
            page: PageMap.DATA_SECURITY_SETTINGS_SCANNING,
            title: "Scan Settings",
            icon: IconProp.Clock,
            keywords: [
              "scan schedule",
              "scanning",
              "sampling",
              "names and street addresses",
            ],
          },
          {
            page: PageMap.DATA_SECURITY_SETTINGS_AI,
            title: "OneUptime AI",
            icon: IconProp.Sparkles,
            keywords: [
              "what ai sees",
              "what is sent to ai",
              "ai privacy",
              "llm",
              "model",
            ],
          },
        ],
      },
      {
        title: "Rules",
        pages: [
          ownerRules(PageMap.DATA_SECURITY_SETTINGS_OWNER_RULES),
          labelRules(PageMap.DATA_SECURITY_SETTINGS_LABEL_RULES),
        ],
      },
      {
        title: "Help",
        pages: [documentation(PageMap.DATA_SECURITY_DOCUMENTATION)],
      },
      {
        title: "Advanced",
        pages: [
          {
            page: PageMap.DATA_SECURITY_SCANS,
            title: "Scans",
            icon: IconProp.MagnifyingGlass,
            keywords: ["scan history", "content scans", "what was read"],
          },
          {
            page: PageMap.DATA_SECURITY_STORES_ARCHIVED,
            title: "Archived Stores",
            icon: IconProp.Archive,
            keywords: ["deleted stores", "gone stores"],
          },
        ],
      },
    ],
  },
  {
    id: "data-observability",
    title: "Data Observability",
    productPage: PageMap.DATA_OBSERVABILITY_OVERVIEW,
    icon: IconProp.TableCells,
    iconColor: "cyan",
    /*
     * The menu's sections and their pages, as DataObservabilityNavigation.ts
     * lists them. A table's pages need the record, so they are not here.
     */
    sections: [
      {
        title: "Data Observability",
        pages: [
          {
            page: PageMap.DATA_OBSERVABILITY_OVERVIEW,
            title: "Overview",
            icon: IconProp.Home,
            keywords: [
              "data health",
              "needs attention",
              "late tables",
              "failing checks",
              "stale data",
            ],
          },
          {
            page: PageMap.DATA_OBSERVABILITY_ISSUES,
            title: "Issues",
            icon: IconProp.Alert,
            keywords: [
              "data incidents",
              "data issues",
              "failed runs",
              "failing checks",
              "late tables",
              "no owner",
            ],
          },
          {
            page: PageMap.DATA_OBSERVABILITY_TABLES,
            title: "Tables",
            icon: IconProp.TableCells,
            keywords: [
              "data catalog",
              "row counts",
              "table sizes",
              "freshness",
            ],
          },
          {
            page: PageMap.DATA_OBSERVABILITY_PIPELINES,
            title: "Pipelines",
            icon: IconProp.Workflow,
            keywords: ["openlineage", "airflow", "etl jobs"],
          },
          {
            page: PageMap.DATA_OBSERVABILITY_SCHEMA_CHANGES,
            title: "Schema Changes",
            icon: IconProp.List,
            keywords: ["columns added", "columns removed", "schema drift"],
          },
          {
            page: PageMap.DATA_OBSERVABILITY_STORES,
            title: "Databases",
            icon: IconProp.Database,
            keywords: [
              "connect a database",
              "collect now",
              "recommended alerts",
            ],
          },
          {
            page: PageMap.DATA_OBSERVABILITY_STORAGE_PATHS,
            title: "Storage Paths",
            icon: IconProp.Folder,
            keywords: ["s3", "gcs", "azure blob", "bucket", "partition"],
          },
        ],
      },
      {
        title: "Quality",
        pages: [
          {
            page: PageMap.DATA_OBSERVABILITY_CHECKS,
            title: "Checks",
            icon: IconProp.CheckCircle,
            keywords: ["data quality", "data tests", "dbt tests"],
          },
          {
            page: PageMap.DATA_OBSERVABILITY_RECONCILIATIONS,
            title: "Reconciliations",
            icon: IconProp.Scale,
            keywords: ["compare two tables", "data parity", "source and copy"],
          },
        ],
      },
      {
        title: "Usage",
        pages: [
          {
            page: PageMap.DATA_OBSERVABILITY_LINEAGE_MAP,
            title: "Lineage Map",
            icon: IconProp.FlowDiagram,
            keywords: ["data lineage", "data flow", "who reads this table"],
          },
          {
            page: PageMap.DATA_OBSERVABILITY_DATA_PRODUCTS,
            title: "Data Products",
            icon: IconProp.Layers,
            keywords: ["freshness sla", "data consumers", "data as of badge"],
          },
          {
            page: PageMap.DATA_OBSERVABILITY_BI_DASHBOARDS,
            title: "BI Dashboards",
            icon: IconProp.ChartBar,
            keywords: ["metabase", "tableau", "looker", "power bi", "superset"],
          },
          {
            page: PageMap.DATA_OBSERVABILITY_SPEND,
            title: "Warehouse Spend",
            icon: IconProp.Billing,
            keywords: [
              "snowflake credits",
              "bigquery bytes billed",
              "query costs",
            ],
          },
          {
            page: PageMap.DATA_OBSERVABILITY_TABLES_UNUSED,
            title: "Unused Tables",
            icon: IconProp.Moon,
            keywords: ["unread tables", "never read", "wasted storage"],
          },
        ],
      },
      {
        title: "Rules",
        pages: [
          ownerRules(PageMap.DATA_OBSERVABILITY_SETTINGS_OWNER_RULES),
          labelRules(PageMap.DATA_OBSERVABILITY_SETTINGS_LABEL_RULES),
        ],
      },
      {
        title: "Help",
        pages: [
          {
            page: PageMap.DATA_OBSERVABILITY_DOCUMENTATION,
            title: "Documentation",
            icon: IconProp.Book,
            keywords: ["read-only login", "probe", "metrics"],
          },
        ],
      },
      {
        title: "Advanced",
        pages: [
          {
            page: PageMap.DATA_OBSERVABILITY_SETTINGS,
            title: "Settings",
            icon: IconProp.Settings,
            keywords: [
              "keep failing rows",
              "most a check may read",
              "wait when a database is busy",
            ],
          },
          {
            page: PageMap.DATA_OBSERVABILITY_TABLES_DROPPED,
            title: "Dropped Tables",
            icon: IconProp.Archive,
            keywords: ["deleted tables", "gone tables"],
          },
        ],
      },
    ],
  },
  {
    id: "ai-insights",
    title: "Insights",
    productPage: PageMap.AI_INSIGHTS,
    icon: IconProp.LightBulb,
    iconColor: "violet",
    sections: [
      {
        title: "Overview",
        pages: [
          {
            page: PageMap.AI_INSIGHTS,
            title: "Insights",
            icon: IconProp.LightBulb,
          },
          {
            page: PageMap.AI_INSIGHTS_SETTINGS,
            title: "Settings",
            icon: IconProp.Settings,
            keywords: ["insight settings"],
          },
        ],
      },
    ],
  },
  {
    id: "code",
    title: "Code",
    productPage: PageMap.CODE,
    icon: IconProp.Code,
    iconColor: "violet",
    sections: [
      {
        title: "Code",
        pages: [
          {
            page: PageMap.CODE,
            title: "Tasks",
            icon: IconProp.Sparkles,
            keywords: [
              "ask ai",
              "what should ai do",
              "code tasks",
              "ai agent tasks",
              "pull requests",
              "fixes",
            ],
          },
          {
            page: PageMap.CODE_REPOSITORIES,
            title: "Repositories",
            icon: IconProp.Code,
            keywords: [
              "code repositories",
              "repository",
              "connect repository",
              "github",
            ],
          },
        ],
      },
    ],
  },
  {
    id: "inventory",
    title: "Inventory",
    productPage: PageMap.INVENTORY,
    icon: IconProp.Cube,
    iconColor: "indigo",
    sections: [
      {
        title: "Inventory",
        pages: [
          {
            page: PageMap.INVENTORY,
            title: "Overview",
            icon: IconProp.ChartBar,
          },
          allListPage(PageMap.INVENTORY_ITEMS, "All Items"),
          {
            page: PageMap.INVENTORY_FLEET,
            title: "Fleet",
            icon: IconProp.Signal,
            keywords: [
              "agents",
              "collectors",
              "probes",
              "runners",
              "connections",
              "fleet console",
              "opamp",
              "outdated agents",
              "disconnected agents",
              "heartbeat",
              "upgrade agent",
            ],
          },
          {
            page: PageMap.INVENTORY_MANAGED_DEVICES,
            title: "Managed Devices",
            icon: IconProp.DevicePhoneMobile,
            keywords: [
              "esper",
              "mdm",
              "device management",
              "android devices",
              "kiosks",
              "connect esper",
            ],
          },
          {
            page: PageMap.TOPOLOGY,
            title: "Topology",
            icon: IconProp.FlowDiagram,
            // "Topology Map", the Inventory menu's old name for it, still finds it (#7474).
            keywords: ["topology map", "dependency map", "service map"],
          },
          {
            page: PageMap.INVENTORY_ITEMS,
            title: "Gone Quiet",
            icon: IconProp.ExclaimationCircle,
            queryString: buildInventoryScopeQueryString({ staleOnly: true }),
            keywords: ["stale", "no recent telemetry", "offline devices"],
          },
        ],
      },
      {
        title: "By Source",
        pages: [
          {
            page: PageMap.INVENTORY_ITEMS,
            title: "Discovered",
            icon: IconProp.Sparkles,
            queryString: buildInventoryScopeQueryString({
              source: EntitySource.Discovered,
            }),
          },
          {
            page: PageMap.INVENTORY_ITEMS,
            title: "Mirrored",
            icon: IconProp.Copy,
            queryString: buildInventoryScopeQueryString({
              source: EntitySource.Inventory,
            }),
          },
          {
            page: PageMap.INVENTORY_ITEMS,
            title: "Added by You",
            icon: IconProp.User,
            queryString: buildInventoryScopeQueryString({
              source: EntitySource.Manual,
            }),
            keywords: ["manual items"],
          },
        ],
      },
      {
        title: "Settings",
        pages: [customFields(PageMap.INVENTORY_SETTINGS_CUSTOM_FIELDS)],
      },
      {
        title: "Help",
        pages: [documentation(PageMap.INVENTORY_DOCUMENTATION)],
      },
      { title: "Advanced", pages: [archived(PageMap.INVENTORY_ARCHIVED)] },
    ],
  },
  {
    id: "services",
    title: "Services",
    productPage: PageMap.SERVICES,
    icon: IconProp.SquareStack,
    iconColor: "indigo",
    sections: [
      {
        title: "Services",
        pages: [
          {
            ...allListPage(PageMap.SERVICES, "All Services"),
            // Its names before it became Services (#6817).
            keywords: ["service catalog", "telemetry services"],
          },
          /*
           * The guided setup (#6806): the OpenTelemetry guide, the first
           * data, and recommended alerts on it, on one page.
           */
          {
            page: PageMap.SERVICES_GUIDED_SETUP,
            title: "Send logs, metrics and traces, then get alerted",
            icon: IconProp.Logs,
            keywords: [
              "guided setup",
              "get started",
              "opentelemetry",
              "send telemetry",
              "send logs",
              "send traces",
              "send metrics",
              "telemetry alert",
            ],
          },
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.SERVICE_SETTINGS_OWNER_RULES,
        labelRules: PageMap.SERVICE_SETTINGS_LABEL_RULES,
        rulesAuditLogs: PageMap.SERVICE_SETTINGS_RULES_AUDIT_LOGS,
        archived: PageMap.SERVICE_ARCHIVED,
        more: [customFields(PageMap.SERVICE_SETTINGS_CUSTOM_FIELDS)],
      }),
    ],
  },
  {
    id: "databases",
    title: "Databases",
    productPage: PageMap.DATABASE_SERVERS,
    icon: IconProp.Database,
    iconColor: "indigo",
    sections: [
      {
        title: "Databases",
        pages: [
          allListPage(PageMap.DATABASE_SERVERS, "All Databases"),
          documentation(PageMap.DATABASE_DOCUMENTATION),
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.DATABASE_SETTINGS_OWNER_RULES,
        labelRules: PageMap.DATABASE_SETTINGS_LABEL_RULES,
        archived: PageMap.DATABASE_ARCHIVED,
      }),
    ],
  },
  {
    id: "queues",
    title: "Queues",
    productPage: PageMap.MESSAGE_QUEUES,
    icon: IconProp.QueueList,
    iconColor: "indigo",
    sections: [
      {
        title: "Queues",
        pages: [
          allListPage(PageMap.MESSAGE_QUEUES, "All Queues"),
          {
            page: PageMap.MESSAGE_QUEUES_TOPOLOGY,
            title: "Topology",
            icon: IconProp.FlowDiagram,
            keywords: [
              "message flow",
              "producers",
              "consumers",
              "publishers",
              "subscribers",
              "queue map",
              "data flow",
            ],
          },
          documentation(PageMap.MESSAGE_QUEUES_DOCUMENTATION),
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.MESSAGE_QUEUES_SETTINGS_OWNER_RULES,
        labelRules: PageMap.MESSAGE_QUEUES_SETTINGS_LABEL_RULES,
        archived: PageMap.MESSAGE_QUEUES_ARCHIVED,
      }),
    ],
  },
  {
    id: "rum",
    title: "Real User Monitoring",
    productPage: PageMap.RUM_APPLICATIONS,
    icon: IconProp.Globe,
    iconColor: "blue",
    sections: [
      {
        title: "Real User Monitoring",
        pages: [allListPage(PageMap.RUM_APPLICATIONS, "All Applications")],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.RUM_SETTINGS_OWNER_RULES,
        labelRules: PageMap.RUM_SETTINGS_LABEL_RULES,
        archived: PageMap.RUM_ARCHIVED,
        more: [
          {
            page: PageMap.RUM_SETTINGS_SESSION_REPLAY,
            title: "Session Replay",
            icon: IconProp.Film,
            keywords: ["session recording", "replay retention"],
          },
        ],
      }),
    ],
  },
  {
    id: "hosts",
    title: "Hosts",
    productPage: PageMap.HOSTS,
    icon: IconProp.Server,
    iconColor: "slate",
    sections: [
      {
        title: "Hosts",
        pages: [
          allListPage(PageMap.HOSTS, "All Hosts"),
          documentation(PageMap.HOST_DOCUMENTATION),
        ],
      },
      // The side menu's own section: what OneUptime sends the hosts it manages.
      {
        title: "Configuration",
        pages: [
          {
            page: PageMap.HOST_COLLECTOR_CONFIGS,
            title: "Collector Configs",
            icon: IconProp.Code,
            keywords: [
              "config.yaml",
              "opentelemetry collector config",
              "fleet config",
              "opamp",
              "default config",
            ],
          },
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.HOST_SETTINGS_OWNER_RULES,
        labelRules: PageMap.HOST_SETTINGS_LABEL_RULES,
        rulesAuditLogs: PageMap.HOST_SETTINGS_RULES_AUDIT_LOGS,
        archived: PageMap.HOST_ARCHIVED,
      }),
    ],
  },
  {
    id: "kubernetes",
    title: "Kubernetes",
    productPage: PageMap.KUBERNETES_CLUSTERS,
    icon: IconProp.Kubernetes,
    iconColor: "blue",
    sections: [
      {
        title: "Kubernetes",
        pages: [
          allListPage(PageMap.KUBERNETES_CLUSTERS, "All Clusters"),
          {
            page: PageMap.KUBERNETES_COMPLIANCE,
            title: "Compliance",
            icon: IconProp.ClipboardDocumentCheck,
            keywords: [
              "cluster hardening",
              "pod security standards",
              "cis kubernetes benchmark",
              "kubernetes compliance",
            ],
          },
          {
            page: PageMap.KUBERNETES_COSTS,
            title: "Costs",
            icon: IconProp.Billing,
            keywords: ["kubernetes cost", "spend"],
          },
          documentation(PageMap.KUBERNETES_DOCUMENTATION),
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.KUBERNETES_SETTINGS_OWNER_RULES,
        labelRules: PageMap.KUBERNETES_SETTINGS_LABEL_RULES,
        rulesAuditLogs: PageMap.KUBERNETES_SETTINGS_RULES_AUDIT_LOGS,
        archived: PageMap.KUBERNETES_ARCHIVED,
      }),
    ],
  },
  {
    id: "docker",
    title: "Docker",
    productPage: PageMap.DOCKER_HOSTS,
    icon: IconProp.Docker,
    iconColor: "blue",
    sections: [
      {
        title: "Docker",
        pages: [
          allListPage(PageMap.DOCKER_HOSTS, "All Hosts"),
          documentation(PageMap.DOCKER_DOCUMENTATION),
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.DOCKER_SETTINGS_OWNER_RULES,
        labelRules: PageMap.DOCKER_SETTINGS_LABEL_RULES,
        rulesAuditLogs: PageMap.DOCKER_SETTINGS_RULES_AUDIT_LOGS,
        archived: PageMap.DOCKER_ARCHIVED,
      }),
    ],
  },
  {
    id: "docker-swarm",
    title: "Docker Swarm",
    productPage: PageMap.DOCKER_SWARM_CLUSTERS,
    icon: IconProp.DockerSwarm,
    iconColor: "blue",
    sections: [
      {
        title: "Docker Swarm",
        pages: [
          allListPage(PageMap.DOCKER_SWARM_CLUSTERS, "All Clusters"),
          documentation(PageMap.DOCKER_SWARM_DOCUMENTATION),
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.DOCKER_SWARM_SETTINGS_OWNER_RULES,
        labelRules: PageMap.DOCKER_SWARM_SETTINGS_LABEL_RULES,
        rulesAuditLogs: PageMap.DOCKER_SWARM_SETTINGS_RULES_AUDIT_LOGS,
        archived: PageMap.DOCKER_SWARM_ARCHIVED,
      }),
    ],
  },
  {
    id: "podman",
    title: "Podman",
    productPage: PageMap.PODMAN_HOSTS,
    icon: IconProp.Podman,
    iconColor: "blue",
    sections: [
      {
        title: "Podman",
        pages: [
          allListPage(PageMap.PODMAN_HOSTS, "All Hosts"),
          documentation(PageMap.PODMAN_DOCUMENTATION),
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.PODMAN_SETTINGS_OWNER_RULES,
        labelRules: PageMap.PODMAN_SETTINGS_LABEL_RULES,
        rulesAuditLogs: PageMap.PODMAN_SETTINGS_RULES_AUDIT_LOGS,
        archived: PageMap.PODMAN_ARCHIVED,
      }),
    ],
  },
  {
    id: "serverless",
    title: "Serverless",
    productPage: PageMap.SERVERLESS_FUNCTIONS,
    icon: IconProp.Bolt,
    iconColor: "blue",
    sections: [
      {
        title: "Serverless",
        pages: [allListPage(PageMap.SERVERLESS_FUNCTIONS, "All Functions")],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.SERVERLESS_SETTINGS_OWNER_RULES,
        labelRules: PageMap.SERVERLESS_SETTINGS_LABEL_RULES,
        archived: PageMap.SERVERLESS_ARCHIVED,
      }),
    ],
  },
  /*
   * The apps on managed app and container platforms: what Cloud's "All
   * Environments" was before the two became products of their own. The
   * platforms' names find it.
   */
  {
    id: "app-platforms",
    title: "App Platforms",
    productPage: PageMap.APP_PLATFORMS_OVERVIEW,
    icon: IconProp.RocketLaunch,
    iconColor: "blue",
    sections: [
      {
        title: "App Platforms",
        pages: [
          {
            page: PageMap.APP_PLATFORMS_OVERVIEW,
            title: "Overview",
            icon: IconProp.ChartBar,
            keywords: ["paas", "platform as a service", "app platforms"],
          },
          /*
           * Every app on every platform: the services people deploy, as
           * each platform's console names them.
           */
          {
            ...allListPage(PageMap.APP_PLATFORMS_APPS, "All Apps"),
            icon: IconProp.Squares,
            keywords: [
              "apps",
              "services",
              "ecs services",
              "cloud run services",
              "container apps",
              "web apps",
              "deploys",
              "deployments",
              "revisions",
              "releases",
            ],
          },
          {
            ...allListPage(
              PageMap.APP_PLATFORMS_ENVIRONMENTS,
              "All Environments",
            ),
            keywords: [
              "cloud environments",
              "ecs",
              "fargate",
              "elastic beanstalk",
              "cloud run",
              "app engine",
              "container apps",
              "container instances",
              "app service",
            ],
          },
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.APP_PLATFORMS_SETTINGS_OWNER_RULES,
        labelRules: PageMap.APP_PLATFORMS_SETTINGS_LABEL_RULES,
        archived: PageMap.APP_PLATFORMS_ARCHIVED,
      }),
    ],
  },
  /*
   * The cloud accounts connected to OneUptime and every resource in them.
   * It opens on its accounts.
   */
  {
    id: "cloud",
    title: "Cloud",
    productPage: PageMap.CLOUD_OVERVIEW,
    icon: IconProp.Cloud,
    iconColor: "blue",
    sections: [
      {
        title: "Cloud",
        pages: [
          {
            page: PageMap.CLOUD_OVERVIEW,
            title: "Overview",
            icon: IconProp.Home,
            keywords: [
              "cloud overview",
              "cloud health",
              "needs attention",
              "unhealthy resources",
              "cloud spend",
            ],
          },
          {
            page: PageMap.CLOUD_ACCOUNTS,
            title: "Accounts",
            icon: IconProp.Cloud,
            keywords: [
              "cloud accounts",
              "aws accounts",
              "azure subscriptions",
              "google cloud projects",
              "gcp projects",
              "cloud inventory",
              "cloudtrail",
              "activity log",
            ],
          },
          {
            ...allListPage(PageMap.CLOUD_MONITORED_RESOURCES, "All Resources"),
            keywords: [
              "iaas",
              "virtual machines",
              "load balancers",
              "buckets",
              "managed databases",
              "azure monitor",
              "cloudwatch",
              "cloud monitoring",
            ],
          },
          {
            page: PageMap.CLOUD_CONNECT,
            title: "Connect",
            icon: IconProp.Link,
            keywords: [
              "connect aws",
              "connect azure",
              "connect google cloud",
              "gcp",
              "cloud account",
              "cloudwatch",
              "azure monitor",
              "cloud monitoring",
            ],
          },
        ],
      },
      {
        title: "Spend",
        pages: [
          {
            page: PageMap.CLOUD_COSTS,
            title: "Costs",
            icon: IconProp.Billing,
            keywords: [
              "cloud costs",
              "cloud spend",
              "cloud bill",
              "billing",
              "aws cost explorer",
              "azure cost management",
              "gcp billing export",
              "finops",
            ],
          },
          {
            page: PageMap.CLOUD_COST_GROUPS,
            title: "Cost Groups",
            icon: IconProp.RectangleStack,
            keywords: [
              "cost allocation",
              "chargeback",
              "showback",
              "cost views",
              "cost centers",
              "unallocated",
              "shared costs",
              "perspectives",
              "cost categories",
              "custom line items",
            ],
          },
          {
            page: PageMap.CLOUD_SAVINGS,
            title: "Savings",
            icon: IconProp.ArrowTrendingDown,
            keywords: [
              "right-sizing",
              "rightsizing",
              "cost optimization",
              "idle resources",
              "savings plans",
              "reserved instances",
              "azure advisor",
              "cost optimization hub",
              "recommender",
              "apply savings",
              "stop idle instances",
              "delete unattached volumes",
              "gp3",
            ],
          },
          {
            page: PageMap.CLOUD_REPORTS,
            title: "Reports",
            icon: IconProp.Report,
            keywords: [
              "cost reports",
              "cloud cost reports",
              "scheduled reports",
              "weekly cost report",
              "monthly cost report",
              "showback",
              "chargeback",
              "finops review",
              "cost email",
              "focus export",
            ],
          },
          {
            page: PageMap.CLOUD_SCHEDULES,
            title: "Schedules",
            icon: IconProp.Moon,
            keywords: [
              "off-hours schedules",
              "off hours",
              "instance scheduler",
              "stop instances at night",
              "start stop schedule",
              "non-production",
              "dev environments",
              "parking",
            ],
          },
          {
            page: PageMap.CLOUD_COMMITMENTS,
            title: "Commitments",
            icon: IconProp.Calendar,
            keywords: [
              "savings plans",
              "reserved instances",
              "reservations",
              "committed use discounts",
              "expiring commitments",
              "commitment renewal",
              "commitment utilization",
              "commitment coverage",
            ],
          },
          {
            page: PageMap.CLOUD_BUDGETS,
            title: "Budgets",
            icon: IconProp.Wallet,
            keywords: [
              "cloud budgets",
              "spend alerts",
              "budget alerts",
              "spend controls",
              "cost alerts",
              "quarterly budget",
              "yearly budget",
              "fiscal year budget",
              "cost group budget",
              "budget plan",
            ],
          },
          {
            page: PageMap.CLOUD_FORECAST,
            title: "Forecast",
            icon: IconProp.ChartBar,
            keywords: [
              "cost forecast",
              "spend forecast",
              "cloud forecast",
              "forecasting",
              "projected spend",
              "what if",
              "growth what-if",
            ],
          },
          // Required tags and how much of the spend carries them (#11012).
          {
            page: PageMap.CLOUD_TAGS,
            title: "Tags",
            icon: IconProp.Tag,
            keywords: [
              "required tags",
              "tag coverage",
              "tag compliance",
              "tag policy",
              "untagged resources",
              "cost allocation tags",
              "labels",
            ],
          },
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.CLOUD_SETTINGS_OWNER_RULES,
        labelRules: PageMap.CLOUD_SETTINGS_LABEL_RULES,
        archived: PageMap.CLOUD_ARCHIVED,
        more: [
          {
            page: PageMap.CLOUD_SETTINGS_COSTS,
            title: "Cost Settings",
            icon: IconProp.Settings,
            keywords: [
              "cost basis",
              "amortized costs",
              "net costs",
              "billed costs",
              "commitment alerts",
            ],
          },
          {
            page: PageMap.CLOUD_SETTINGS_SAVINGS_AI_RULES,
            title: "Savings AI Rules",
            icon: IconProp.Sparkles,
            keywords: [
              "ai rules for savings",
              "automatic savings",
              "act without asking",
              "savings limit",
              "auto remediation",
            ],
          },
        ],
      }),
    ],
  },
  {
    id: "proxmox",
    title: "Proxmox",
    productPage: PageMap.PROXMOX_CLUSTERS,
    icon: IconProp.Proxmox,
    iconColor: "blue",
    sections: [
      {
        title: "Proxmox",
        pages: [
          allListPage(PageMap.PROXMOX_CLUSTERS, "All Clusters"),
          documentation(PageMap.PROXMOX_DOCUMENTATION),
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.PROXMOX_SETTINGS_OWNER_RULES,
        labelRules: PageMap.PROXMOX_SETTINGS_LABEL_RULES,
        rulesAuditLogs: PageMap.PROXMOX_SETTINGS_RULES_AUDIT_LOGS,
        archived: PageMap.PROXMOX_ARCHIVED,
      }),
    ],
  },
  {
    id: "openstack",
    title: "OpenStack",
    productPage: PageMap.OPENSTACK_CLOUDS,
    icon: IconProp.ServerStack,
    iconColor: "blue",
    sections: [
      {
        title: "OpenStack",
        pages: [
          allListPage(PageMap.OPENSTACK_CLOUDS, "All Clouds"),
          documentation(PageMap.OPENSTACK_DOCUMENTATION),
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.OPENSTACK_SETTINGS_OWNER_RULES,
        labelRules: PageMap.OPENSTACK_SETTINGS_LABEL_RULES,
        rulesAuditLogs: PageMap.OPENSTACK_SETTINGS_RULES_AUDIT_LOGS,
        archived: PageMap.OPENSTACK_ARCHIVED,
      }),
    ],
  },
  {
    id: "vmware",
    title: "VMware",
    productPage: PageMap.VMWARE_VCENTERS,
    icon: IconProp.VMware,
    iconColor: "blue",
    sections: [
      {
        title: "VMware",
        pages: [
          allListPage(PageMap.VMWARE_VCENTERS, "All vCenters"),
          documentation(PageMap.VMWARE_DOCUMENTATION),
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.VMWARE_SETTINGS_OWNER_RULES,
        labelRules: PageMap.VMWARE_SETTINGS_LABEL_RULES,
        rulesAuditLogs: PageMap.VMWARE_SETTINGS_RULES_AUDIT_LOGS,
        archived: PageMap.VMWARE_ARCHIVED,
        more: [
          {
            /*
             * Where every vCenter's Needs attention turns amber and red
             * (#11157), how long a reading must hold first, and the rules of
             * their own one vCenter, cluster, host or VM has (#11469).
             */
            page: PageMap.VMWARE_SETTINGS_HEALTH_RULES,
            title: "Health Rules",
            icon: IconProp.Heart,
            keywords: [
              "vmware thresholds",
              "health thresholds",
              "swapped memory",
              "memory swapping",
              "cpu ready",
              "ballooning",
              "health rule overrides",
              "cluster thresholds",
              "host thresholds",
              "evaluation period",
            ],
            settings: [
              "Busy ESXi Hosts",
              "Full Datastores",
              "VM Swapping",
              "VM Ballooning and CPU Ready",
              "Resource Pool Swapping",
              "Overrides",
            ],
          },
        ],
      }),
    ],
  },
  {
    id: "xcp-ng",
    title: "XCP-ng",
    productPage: PageMap.XCP_NG_POOLS,
    icon: IconProp.XcpNg,
    iconColor: "blue",
    sections: [
      {
        title: "XCP-ng",
        pages: [
          allListPage(PageMap.XCP_NG_POOLS, "All Pools"),
          {
            page: PageMap.XCP_NG_CONNECTIONS,
            title: "Connections",
            icon: IconProp.Link,
            keywords: [
              "xen orchestra",
              "xapi",
              "pool master",
              "probe",
              "without an agent",
              "agentless",
              "connect xen orchestra",
            ],
          },
          documentation(PageMap.XCP_NG_DOCUMENTATION),
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.XCP_NG_SETTINGS_OWNER_RULES,
        labelRules: PageMap.XCP_NG_SETTINGS_LABEL_RULES,
        rulesAuditLogs: PageMap.XCP_NG_SETTINGS_RULES_AUDIT_LOGS,
        archived: PageMap.XCP_NG_POOLS_ARCHIVED,
      }),
    ],
  },
  {
    id: "ceph",
    title: "Ceph",
    productPage: PageMap.CEPH_CLUSTERS,
    icon: IconProp.Ceph,
    iconColor: "blue",
    sections: [
      {
        title: "Ceph",
        pages: [
          allListPage(PageMap.CEPH_CLUSTERS, "All Clusters"),
          documentation(PageMap.CEPH_DOCUMENTATION),
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.CEPH_SETTINGS_OWNER_RULES,
        labelRules: PageMap.CEPH_SETTINGS_LABEL_RULES,
        rulesAuditLogs: PageMap.CEPH_SETTINGS_RULES_AUDIT_LOGS,
        archived: PageMap.CEPH_ARCHIVED,
      }),
    ],
  },
  {
    id: "storage-arrays",
    title: "Storage Arrays",
    productPage: PageMap.STORAGE_ARRAYS,
    icon: IconProp.StorageArray,
    iconColor: "blue",
    sections: [
      {
        title: "Storage Arrays",
        pages: [
          allListPage(PageMap.STORAGE_ARRAYS, "All Storage Arrays"),
          // The Unisphere servers a probe reads arrays from (#11004).
          {
            page: PageMap.STORAGE_ARRAYS_CONNECTIONS,
            title: "Connections",
            icon: IconProp.Link,
            keywords: [
              "unisphere",
              "powermax",
              "dell",
              "connect unisphere",
              "hpe",
              "3par",
              "primera",
              "alletra",
              "alletra 6000",
              "alletra 5000",
              "nimble",
              "nimble storage",
              "wsapi",
              "connect hpe array",
              "connect hpe nimble",
              "storage connections",
            ],
          },
          documentation(PageMap.STORAGE_ARRAYS_DOCUMENTATION),
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.STORAGE_ARRAYS_SETTINGS_OWNER_RULES,
        labelRules: PageMap.STORAGE_ARRAYS_SETTINGS_LABEL_RULES,
        rulesAuditLogs: PageMap.STORAGE_ARRAYS_SETTINGS_RULES_AUDIT_LOGS,
        archived: PageMap.STORAGE_ARRAYS_ARCHIVED,
      }),
    ],
  },
  {
    id: "network",
    title: "Network",
    productPage: PageMap.NETWORK_OVERVIEW,
    icon: IconProp.Signal,
    iconColor: "indigo",
    sections: [
      {
        title: "Network",
        pages: [
          {
            page: PageMap.NETWORK_OVERVIEW,
            title: "Overview",
            icon: IconProp.Window,
            keywords: ["network health", "network status"],
          },
          {
            page: PageMap.NETWORK_DEVICES,
            title: "Devices",
            icon: IconProp.Signal,
            keywords: [
              "network devices",
              "routers",
              "switches",
              "firewalls",
              "snmp",
              "add device",
            ],
          },
          {
            page: PageMap.NETWORK_SITES,
            title: "Sites",
            icon: IconProp.BuildingOffice,
            keywords: ["network sites", "locations", "offices"],
          },
          {
            page: PageMap.NETWORK_SITE_MAP,
            title: "Map",
            icon: IconProp.Map,
            /*
             * The top of the map, as the menu opens it: an empty site
             * resets a map that is drilled into a site
             * (getNetworkMapRootRoute).
             */
            queryString: "?site=",
            keywords: ["network map", "site map", "geo map"],
          },
          {
            page: PageMap.NETWORK_TRAFFIC,
            title: "Traffic",
            icon: IconProp.ArrowUpDown,
            keywords: [
              "netflow",
              "ipfix",
              "sflow",
              "flows",
              "top talkers",
              "bandwidth",
              "network traffic",
            ],
          },
          {
            page: PageMap.NETWORK_EVENTS,
            title: "Events",
            icon: IconProp.Activity,
            keywords: [
              "syslog",
              "network events",
              "snmp traps",
              "link down",
              "interface down",
              "vpn tunnel",
              "failover",
              "device logs",
            ],
          },
          {
            page: PageMap.NETWORK_DEVICE_DISCOVERY,
            title: "Discovery",
            icon: IconProp.Search,
            keywords: [
              "discovery scans",
              "scan network",
              "find devices",
              "discover devices",
              "subnet scan",
            ],
          },
        ],
      },
      {
        title: "Topology",
        pages: [
          {
            page: PageMap.NETWORK_DEVICE_TOPOLOGY,
            title: "Device Topology",
            icon: IconProp.Graph,
            keywords: ["lldp", "cdp", "neighbors"],
          },
          {
            page: PageMap.NETWORK_DEVICE_ENDPOINTS,
            title: "Discovered Devices",
            icon: IconProp.Squares,
            keywords: [
              "endpoints",
              "arp",
              "mac addresses",
              "ip addresses",
              "hostnames",
              "connected devices",
              "add to monitoring",
              "hide from map",
              "stale devices",
              "remove old devices",
            ],
            /*
             * How long a device nothing sees stays (issue #6389), folded
             * under the page's More settings: the result opens the fold at
             * its card (DiscoveredDeviceRetentionCopy's place for it).
             */
            settings: [{ name: "Unseen Devices", anchor: "unseen-devices" }],
          },
          {
            page: PageMap.NETWORK_DEVICE_LATENCY_MATRIX,
            title: "Latency Matrix",
            icon: IconProp.TableCells,
          },
          {
            page: PageMap.NETWORK_SITE_LINKS,
            title: "Site Links",
            icon: IconProp.Link,
            keywords: ["wan links"],
          },
          {
            page: PageMap.NETWORK_DEVICE_LINKS,
            title: "Device Links",
            icon: IconProp.Link,
            keywords: ["cables"],
          },
        ],
      },
      {
        title: "Rules",
        pages: [
          {
            page: PageMap.NETWORK_DEVICE_SETTINGS_AUTO_IMPORT_RULES,
            title: "Auto Import Rules",
            icon: IconProp.Download,
          },
          {
            page: PageMap.NETWORK_SITE_ASSIGNMENT_RULES,
            title: "Site Assignment Rules",
            icon: IconProp.Filter,
          },
          {
            page: PageMap.NETWORK_DEVICE_SETTINGS_NAMING_RULES,
            title: "Naming Rules",
            icon: IconProp.Pencil,
            keywords: [
              "naming convention",
              "device names",
              "rename devices",
              "hostname",
            ],
          },
          ownerRules(PageMap.NETWORK_DEVICE_SETTINGS_OWNER_RULES),
          labelRules(PageMap.NETWORK_DEVICE_SETTINGS_LABEL_RULES),
          {
            page: PageMap.NETWORK_DEVICE_SETTINGS_LINK_RULES,
            title: "Link Rules",
            icon: IconProp.Link,
          },
          rulesAuditLogs(
            PageMap.NETWORK_DEVICE_SETTINGS_RULES_AUDIT_LOGS,
            "Audit Logs",
          ),
        ],
      },
      {
        title: "Settings",
        pages: [
          {
            page: PageMap.NETWORK_DEVICE_SETTINGS_ALERT_POLICIES,
            title: "Alert Policies",
            icon: IconProp.Alert,
            keywords: ["network alerts", "device alerts"],
          },
          {
            page: PageMap.NETWORK_DEVICE_SETTINGS_SNMP_CREDENTIAL_PROFILES,
            title: "SNMP Credentials",
            icon: IconProp.Key,
            keywords: ["community string", "snmp v3"],
          },
          {
            page: PageMap.NETWORK_DEVICE_SETTINGS_DEVICE_ROLES,
            title: "Device Roles",
            icon: IconProp.Identification,
          },
          {
            page: PageMap.NETWORK_SITE_SETTINGS_SITE_TYPES,
            title: "Site Types",
            icon: IconProp.Layers,
          },
          {
            page: PageMap.NETWORK_DEVICE_SETTINGS_ADDRESS_NAMES,
            title: "Address Names",
            icon: IconProp.Label,
            keywords: [
              "ip names",
              "subnet names",
              "hostnames",
              "traffic names",
            ],
          },
          {
            page: PageMap.NETWORK_DEVICE_SETTINGS_OID_TEMPLATES,
            title: "OID Collection Templates",
            icon: IconProp.List,
            keywords: ["snmp oids"],
          },
        ],
      },
      {
        title: "Advanced",
        pages: [
          {
            page: PageMap.NETWORK_SNMP_WALK,
            title: "SNMP Walk",
            icon: IconProp.Search,
            keywords: [
              "snmpwalk",
              "walk many devices",
              "oid",
              "compare devices",
              "collect oid",
            ],
          },
          {
            page: PageMap.NETWORK_DEVICE_ARCHIVED,
            title: "Archived Devices",
            icon: IconProp.Archive,
          },
        ],
      },
    ],
  },
  {
    id: "iot",
    title: "IoT",
    productPage: PageMap.IOT_FLEETS,
    icon: IconProp.IoT,
    iconColor: "blue",
    sections: [
      {
        title: "IoT",
        pages: [
          allListPage(PageMap.IOT_FLEETS, "All Fleets"),
          documentation(PageMap.IOT_DOCUMENTATION),
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.IOT_SETTINGS_OWNER_RULES,
        labelRules: PageMap.IOT_SETTINGS_LABEL_RULES,
        rulesAuditLogs: PageMap.IOT_SETTINGS_RULES_AUDIT_LOGS,
        archived: PageMap.IOT_ARCHIVED,
      }),
    ],
  },
  {
    id: "dashboards",
    title: "Dashboards",
    productPage: PageMap.DASHBOARDS,
    icon: IconProp.ChartPie,
    iconColor: "indigo",
    sections: [
      {
        title: "Dashboards",
        pages: [
          {
            page: PageMap.DASHBOARDS,
            title: "Dashboards",
            icon: IconProp.Window,
          },
          {
            page: PageMap.DASHBOARD_PLAYLISTS,
            title: "Playlists",
            icon: IconProp.QueueList,
            // Dashboards one after another on a screen (issue #5235).
            keywords: [
              "noc",
              "wallboard",
              "tv",
              "rotate",
              "slideshow",
              "kiosk",
            ],
          },
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.DASHBOARDS_SETTINGS_OWNER_RULES,
        labelRules: PageMap.DASHBOARDS_SETTINGS_LABEL_RULES,
        archived: PageMap.DASHBOARDS_ARCHIVED,
        more: [
          {
            page: PageMap.DASHBOARDS_SETTINGS_DATA_SOURCES,
            title: "Data Sources",
            icon: IconProp.Database,
            keywords: ["prometheus", "external data"],
          },
        ],
      }),
    ],
  },
  {
    id: "workflows",
    title: "Workflows",
    productPage: PageMap.WORKFLOWS,
    icon: IconProp.Workflow,
    iconColor: "sky",
    sections: [
      {
        title: "Workflows",
        pages: [
          {
            page: PageMap.WORKFLOWS,
            title: "Workflows",
            icon: IconProp.Workflow,
            // Huntress is set up with a workflow (the Huntress trigger).
            keywords: ["integrations", "huntress"],
          },
          {
            page: PageMap.WORKFLOWS_VARIABLES,
            title: "Global Variables",
            icon: IconProp.Variable,
            keywords: ["workflow variables", "secrets"],
          },
          {
            page: PageMap.WORKFLOWS_LOGS,
            title: "Runs",
            icon: IconProp.Logs,
            keywords: ["workflow runs", "workflow logs", "executions"],
          },
        ],
      },
      ...resourceSettingsSections({
        ownerRules: PageMap.WORKFLOWS_SETTINGS_OWNER_RULES,
        labelRules: PageMap.WORKFLOWS_SETTINGS_LABEL_RULES,
        archived: PageMap.WORKFLOWS_ARCHIVED,
      }),
    ],
  },
  {
    id: "runbooks",
    title: "Runbooks",
    productPage: PageMap.RUNBOOKS,
    icon: IconProp.BookOpen,
    iconColor: "teal",
    sections: [
      {
        title: "Runbooks",
        pages: [
          {
            page: PageMap.RUNBOOKS,
            title: "Runbooks",
            icon: IconProp.BookOpen,
          },
          {
            page: PageMap.RUNBOOKS_EXECUTIONS,
            title: "Executions",
            icon: IconProp.Play,
            keywords: ["runbook runs"],
          },
          {
            page: PageMap.RUNBOOKS_RUNNERS,
            title: "Runners",
            icon: IconProp.Terminal,
            keywords: ["runbook runners", "agents"],
          },
        ],
      },
      {
        title: "Settings",
        pages: [
          {
            page: PageMap.RUNBOOKS_VARIABLES,
            title: "Global Variables",
            icon: IconProp.Variable,
            keywords: [
              "runbook variables",
              "runbook secrets",
              "ssh keys",
              "kubeconfig",
            ],
          },
          ownerRules(PageMap.RUNBOOKS_SETTINGS_OWNER_RULES),
          labelRules(PageMap.RUNBOOKS_SETTINGS_LABEL_RULES),
          rulesAuditLogs(
            PageMap.RUNBOOKS_SETTINGS_RULES_AUDIT_LOGS,
            "Rule Audit Logs",
          ),
        ],
      },
    ],
  },
  {
    id: "forms",
    title: "Forms",
    productPage: PageMap.FORMS,
    icon: IconProp.ClipboardDocumentList,
    iconColor: "teal",
    sections: [
      {
        title: "Forms",
        pages: [
          {
            page: PageMap.FORMS,
            title: "Forms",
            icon: IconProp.ClipboardDocumentList,
          },
          {
            page: PageMap.FORMS_SUBMISSIONS,
            title: "Submissions",
            icon: IconProp.InboxStack,
            keywords: ["form submissions", "responses"],
          },
        ],
      },
    ],
  },
  {
    id: "users",
    title: "Users",
    productPage: PageMap.USERS,
    icon: IconProp.User,
    iconColor: "blue",
    sections: [
      {
        title: "Users",
        pages: [
          {
            page: PageMap.USERS,
            title: "All Users",
            icon: IconProp.User,
            keywords: ["invite user", "members", "team members", "people"],
          },
        ],
      },
      {
        title: "Settings",
        pages: [
          customFields(PageMap.USER_CUSTOM_FIELDS, "Team Member Custom Fields"),
        ],
      },
    ],
  },
  {
    id: "teams",
    title: "Teams",
    productPage: PageMap.TEAMS,
    icon: IconProp.Team,
    iconColor: "emerald",
    sections: [
      {
        title: "Teams",
        pages: [
          {
            page: PageMap.TEAMS,
            title: "All Teams",
            icon: IconProp.Team,
            keywords: ["create team", "groups", "permissions", "roles"],
          },
        ],
      },
      // Roles sits first in the Teams menu's Settings, as the menu draws it.
      {
        title: "Settings",
        pages: [
          {
            page: PageMap.TEAM_ROLES,
            title: "Roles",
            icon: IconProp.Identification,
            /*
             * A role is a named set of permissions, and it now waits in a
             * folded section: a search for permissions finds it too.
             */
            keywords: [
              "custom roles",
              "custom role",
              "create role",
              "built-in roles",
              "rbac",
              "permission sets",
              "permissions",
            ],
            settings: ["Custom Roles", "Built-in Roles"],
          },
          customFields(PageMap.TEAM_CUSTOM_FIELDS, "Team Custom Fields"),
        ],
      },
    ],
  },
  {
    id: "user-settings",
    title: "User Settings",
    productPage: PageMap.USER_SETTINGS,
    icon: IconProp.User,
    iconColor: "slate",
    sections: [
      {
        title: "Get Started",
        pages: [
          {
            page: PageMap.USER_SETTINGS_ONBOARDING,
            title: "Guided Onboarding",
            icon: IconProp.RocketLaunch,
            keywords: ["get started", "member onboarding", "new member setup"],
          },
          {
            page: PageMap.USER_SETTINGS_SETUP,
            title: "Setup Checklist",
            icon: IconProp.ClipboardDocumentCheck,
            keywords: ["get started", "onboarding"],
            settings: ["Your setup checklist"],
          },
        ],
      },
      {
        title: "Alerts & Notifications",
        pages: [
          {
            page: PageMap.USER_SETTINGS_NOTIFICATION_METHODS,
            title: "Notification Methods",
            icon: IconProp.Bell,
            keywords: [
              "add phone number",
              "sms",
              "email",
              "push",
              "contact methods",
            ],
            settings: [
              "Test your pages",
              "Emails for Notifications",
              "Phone Numbers for SMS Notifications",
              "Phone Numbers for Call Notifications",
              "WhatsApp Numbers for Notifications",
              "Telegram Accounts for Notifications",
              "Push Notifications",
              "Webhooks",
            ],
            // A test page through the person's own rules (OnCallTestPage).
            actions: [
              {
                id: "send-me-a-test-page",
                title: "Send me a test page",
                icon: IconProp.Beaker,
                keywords: [
                  "test page",
                  "test notification",
                  "test my phone",
                  "fire drill",
                  "will it wake me",
                ],
              },
            ],
          },
          {
            page: PageMap.USER_SETTINGS_ON_CALL_RULES,
            title: "How to Reach Me",
            icon: IconProp.BellRinging,
            // Its old names find it still (#6817).
            keywords: [
              "on-call rules",
              "personal on-call rules",
              "how i get paged",
              "my notification rules",
              "paging ladder",
              "escalation order",
              "call after minutes",
            ],
          },
          {
            page: PageMap.USER_SETTINGS_NOTIFICATION_SETTINGS,
            title: "Notification Settings",
            icon: IconProp.Settings,
            keywords: ["my notifications", "notification preferences"],
          },
          {
            page: PageMap.USER_SETTINGS_EMAIL_PREFERENCES,
            title: "Email Preferences",
            icon: IconProp.Envelope,
            keywords: ["unsubscribe", "email digest"],
            settings: ["Fewer routine emails", "Email Rollup"],
          },
        ],
      },
      {
        title: "Paging & Calls",
        pages: [
          {
            page: PageMap.USER_SETTINGS_ON_CALL_LOGS,
            title: "On-Call Logs",
            icon: IconProp.Logs,
            keywords: ["my pages", "paging history"],
          },
          {
            page: PageMap.USER_SETTINGS_INCOMING_CALL_PHONE_NUMBERS,
            title: "Incoming Phone Numbers",
            icon: IconProp.Call,
            // The section it sat in alone until #9134.
            keywords: ["incoming call policy"],
            settings: ["Phone Numbers for Incoming Call Routing"],
          },
        ],
      },
      {
        title: "Profile & Calendar",
        pages: [
          {
            page: PageMap.USER_SETTINGS_ON_CALL_CALENDAR_FEED,
            title: "Calendar Feed",
            icon: IconProp.Calendar,
            keywords: ["ical", "ics", "my on-call calendar"],
            settings: [
              "Subscribe to your on-call shifts",
              "Upcoming shifts",
              "Remind me before shifts",
            ],
          },
          customFields(PageMap.USER_SETTINGS_CUSTOM_FIELDS, "My Custom Fields"),
        ],
      },
      {
        title: "Workspace",
        pages: [
          {
            page: PageMap.USER_SETTINGS_SLACK_INTEGRATION,
            title: "Slack",
            icon: IconProp.Slack,
            keywords: ["link my slack account"],
          },
          {
            page: PageMap.USER_SETTINGS_MICROSOFT_TEAMS_INTEGRATION,
            title: "Microsoft Teams",
            icon: IconProp.MicrosoftTeams,
            keywords: ["link my microsoft teams account"],
          },
          {
            page: PageMap.USER_SETTINGS_MATTERMOST_INTEGRATION,
            title: "Mattermost",
            icon: IconProp.Mattermost,
            keywords: ["link my mattermost account"],
          },
        ],
      },
    ],
  },
  {
    id: "user-profile",
    title: "User Profile",
    icon: IconProp.User,
    iconColor: "slate",
    sections: [
      {
        title: "Basic",
        pages: [
          {
            page: PageMap.USER_PROFILE_OVERVIEW,
            title: "Overview",
            icon: IconProp.Info,
            keywords: [
              "my profile",
              "profile",
              "my name",
              "my email",
              "feedback",
              "survey",
              "stop asking",
              "12-hour clock",
              "24-hour clock",
              "theme",
              "dark mode",
              "light mode",
              "appearance",
              "my notifications & on-call",
            ],
            settings: [
              "Basic Info",
              "Full Name",
              "Timezone",
              "Time Format",
              "Appearance",
              "Feedback Questions",
              "Ask me how things went",
              {
                name: "Recordings of Setup Pages",
                gate: PageSearchGate.DashboardRecording,
              },
              {
                name: "Record how I use setup pages",
                gate: PageSearchGate.DashboardRecording,
              },
            ],
          },
          {
            page: PageMap.USER_PROFILE_PICTURE,
            title: "Profile Picture",
            icon: IconProp.Image,
            keywords: ["avatar", "photo"],
          },
        ],
      },
      {
        title: "Security",
        pages: [
          {
            page: PageMap.USER_PROFILE_PASSWORD,
            title: "Password Management",
            icon: IconProp.Lock,
            keywords: ["change password", "reset password", "update password"],
            settings: ["Update Password"],
          },
          {
            page: PageMap.USER_PASSKEYS,
            title: "Passkeys",
            icon: IconProp.Fingerprint,
            keywords: ["security key", "webauthn", "touch id", "face id"],
          },
          {
            page: PageMap.USER_TWO_FACTOR_AUTH,
            title: "Two-factor authentication",
            icon: IconProp.ShieldCheck,
            keywords: ["2fa", "mfa", "authenticator app", "otp"],
            settings: ["Security keys", "Authenticator apps", "Backup codes"],
          },
          {
            page: PageMap.USER_ACTIVE_SESSIONS,
            title: "Active Sessions",
            icon: IconProp.ComputerDesktop,
            keywords: [
              "sessions",
              "devices",
              "signed in",
              "sign out other devices",
              "revoke session",
            ],
          },
        ],
      },
      {
        title: "Danger Zone",
        pages: [
          {
            page: PageMap.USER_PROFILE_DELETE,
            title: "Delete Account",
            icon: IconProp.Trash,
            keywords: ["close my account", "remove my account"],
          },
        ],
      },
    ],
  },
];

// Other words for the Developer pages, which share their titles everywhere.
export const DEVELOPER_PAGE_KEYWORDS: Readonly<
  Record<DeveloperDocsPageType, Array<string>>
> = {
  [DeveloperDocsPageType.Terraform]: [
    "terraform provider",
    "infrastructure as code",
    "iac",
  ],
  [DeveloperDocsPageType.Crossplane]: [
    "crossplane provider",
    "gitops",
    "kubernetes manifest",
  ],
  [DeveloperDocsPageType.Api]: ["rest api", "api reference", "curl"],
  [DeveloperDocsPageType.Cli]: ["command line", "terminal", "bash", "script"],
  [DeveloperDocsPageType.AiAssistants]: ["mcp", "claude", "cursor"],
};

/*
 * The Developer pages (Terraform, Crossplane, API, CLI, AI Assistants) of the resources an
 * area lists, from the same list the menus draw their Developer section
 * from, so a resource that gets them is searchable without a line here.
 */
const getDeveloperSection: (
  area: PageSearchArea,
) => PageSearchSection | null = (
  area: PageSearchArea,
): PageSearchSection | null => {
  const pageKeys: Set<string> = new Set<string>();

  for (const section of area.sections) {
    for (const page of section.pages) {
      pageKeys.add(page.page);
    }
  }

  const parents: Array<DeveloperDocsParentPage> =
    DEVELOPER_DOCS_PARENT_PAGES.filter(
      (parent: DeveloperDocsParentPage): boolean => {
        return (
          parent.scope === DeveloperDocsScope.List &&
          pageKeys.has(parent.pageKey)
        );
      },
    );

  if (parents.length === 0) {
    return null;
  }

  return {
    title: DEVELOPER_DOCS_SECTION_TITLE,
    pages: parents.flatMap(
      (parent: DeveloperDocsParentPage): Array<PageSearchPage> => {
        return DEVELOPER_DOCS_PAGES.map(
          (definition: DeveloperDocsPageDefinition): PageSearchPage => {
            return {
              page: getDeveloperDocsPageKey(parent.pageKey, definition.type),
              title: definition.title,
              icon: definition.icon,
              keywords: DEVELOPER_PAGE_KEYWORDS[definition.type],
            };
          },
        );
      },
    ),
  };
};

/**
 * Every area with its generated Developer section, in tie-break order. What
 * Search reads.
 */
export const getPageSearchAreas: () => Array<PageSearchArea> =
  (): Array<PageSearchArea> => {
    return PAGE_SEARCH_AREAS.map((area: PageSearchArea): PageSearchArea => {
      const developerSection: PageSearchSection | null =
        getDeveloperSection(area);

      if (!developerSection) {
        return area;
      }

      return { ...area, sections: [...area.sections, developerSection] };
    });
  };
