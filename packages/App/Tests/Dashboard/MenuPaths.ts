import {
  MenuSection,
  developerSection,
  menuSections,
  readDashboardSource,
  startsCollapsed,
  workspaceSection,
} from "../FeatureSet/Docs/DocsDashboardMenus";
import {
  FoundText,
  PACKAGES_ROOT,
  REPO_ROOT,
  codeTexts,
  filesUnder,
  templateTexts,
} from "./ProductTextScan";
import { replaceHtmlMarkup } from "Common/Types/HtmlMarkup";
import { escapeRegExp } from "Common/Utils/RegExpEscape";
import fs from "fs";
import path from "path";

/*
 * ONEUPTIME MENU PATHS IN COPY, HELD TO THE MENUS AS DRAWN (#20955).
 *
 * Every sentence that tells somebody where a setting or page lives writes a
 * path like "Alerts → Settings → States & Severities → Alert Severity" or
 * "Project Settings > Workspace > Slack". Nothing compiles a sentence, so
 * when a page moves, folds into a tabbed settings page, or changes its name,
 * sentences in the Rust server, Common, the Dashboards and the docs keep
 * pointing at pages the menu no longer shows.
 *
 * This module reads the real menus from the Dashboard and Admin Dashboard
 * sources - including the shared Workspace and Developer sections and the
 * tabs of every consolidated settings page - and walks every menu path found
 * in:
 *
 *   1. the Rust server (`rust/crates`, and `ee/Rust` when checked out);
 *   2. `packages/Common` (`Types`, `Utils`, `UI`, `Models`);
 *   3. the Dashboard (`packages/App/FeatureSet/Dashboard/src`);
 *   4. the Admin Dashboard (`packages/App/FeatureSet/AdminDashboard/src`);
 *   5. the English docs (`packages/App/FeatureSet/Docs/Content/en`) and
 *      email templates (`rust/crates/ou-notifications/templates`).
 *
 * Paths belonging to other products' consoles (such as Google Cloud's
 * "APIs & Services > Library") are separated by EXTERNAL_PRODUCT_MENUS with
 * a reason for each entry.
 */

export interface MenuPage {
  title: string;
  tabs: Array<string>;
}

export interface ProductMenuSection {
  title: string;
  folded: boolean;
  items: Array<MenuPage>;
}

export interface ProductMenu {
  name: string;
  sections: Array<ProductMenuSection>;
  /*
   * Whether a page inside a folded section must name its section in a path
   * (Project Settings, User Settings, product menus). OneUptime Health docs
   * and messages routinely name its pages directly ("OneUptime Health >
   * Health log", "OneUptime Health > Capacity"), so both with and without
   * Diagnostics / Maintenance walk there.
   */
  requireFoldedSection: boolean;
}

export interface MenuCatalog {
  menus: Map<string, ProductMenu>;
  // Menus sorted longest name first so "Scheduled Maintenance" beats shorter prefixes.
  namesByLength: Array<string>;
}

export interface PathProblem {
  file: string;
  line: number;
  path: string;
  reason: string;
}

export interface ExternalProductMenuRule {
  // Prefix of the normalized path (with " > " separators).
  prefix: string;
  // Which external product or console owns this menu.
  reason: string;
}

/*
 * Menus belonging to external products mentioned in integration guides,
 * setup hints and error messages, so a path through Google Cloud, AWS,
 * Microsoft Entra, Slack, GitHub, etc. is not mistaken for a OneUptime menu.
 */
export const EXTERNAL_PRODUCT_MENUS: ReadonlyArray<ExternalProductMenuRule> = [
  {
    prefix: "APIs & Services > Library",
    reason: "Google Cloud Console API enablement menu.",
  },
  {
    prefix: "APIs & Services > Credentials",
    reason: "Google Cloud Console OAuth / API credentials menu.",
  },
  {
    prefix: "Security > Access and data control",
    reason: "Google Workspace Admin Console security menu.",
  },
  {
    prefix: "Security > Overview",
    reason: "External security console overview (Microsoft / GitHub / Google).",
  },
  {
    prefix: "Security > Authentication",
    reason: "Google Workspace / Entra / Okta security console menu.",
  },
  {
    prefix: "Security > API controls",
    reason: "Google Workspace Admin Console API controls menu.",
  },
  {
    prefix: "Users > Active users",
    reason: "Microsoft 365 / Entra Admin Center users menu.",
  },
  {
    prefix: "Users > All users",
    reason: "Microsoft Entra ID users menu.",
  },
  {
    prefix: "Users > Create user",
    reason: "AWS IAM Console user creation menu.",
  },
  {
    prefix: "Users > User roles",
    reason: "Zabbix Administration users menu.",
  },
  {
    prefix: "Users > User groups",
    reason: "Zabbix Administration users menu.",
  },
  {
    prefix: "Users > API tokens",
    reason: "Zabbix Administration API tokens menu.",
  },
  {
    prefix: "Users > Users",
    reason: "VMware ESXi Host Client Security & Users menu.",
  },
  {
    prefix: "Users > Permissions",
    reason: "VMware ESXi Host Client Security & Users permissions menu.",
  },
  {
    prefix: "Users > Roles",
    reason: "External IAM / database console users menu.",
  },
  {
    prefix: "Alerts > Alert rules",
    reason: "Grafana / Azure Monitor alerting console menu.",
  },
  {
    prefix: "Alerts > Contact points",
    reason: "Grafana Alerting console menu.",
  },
  {
    prefix: "Alerts > Notification policies",
    reason: "Grafana Alerting console menu.",
  },
  {
    prefix: "Alerts > Notification channels",
    reason: "Legacy Grafana / external alerting console menu.",
  },
  {
    prefix: "Alerts > Destinations",
    reason: "New Relic Alerts webhook destination menu.",
  },
  {
    prefix: "Alerts > Workflows",
    reason: "New Relic Alerts workflows menu.",
  },
  {
    prefix: "Alerts > Media types",
    reason: "Zabbix Alerts media types menu.",
  },
  {
    prefix: "Alerts > Actions",
    reason: "Zabbix Alerts actions menu.",
  },
  {
    prefix: "Alerts > Read",
    reason: "CrowdStrike Falcon OAuth2 API client scope.",
  },
  {
    prefix: "Teams > Apps",
    reason: "Microsoft Teams desktop/web app sidebar.",
  },
  {
    prefix: "Teams > Show Email Address",
    reason: "Mattermost System Console privacy setting.",
  },
  {
    prefix: "Logs > Application",
    reason: "Windows Event Viewer Windows Logs > Application channel.",
  },
  {
    prefix: "Profiles > AP Groups",
    reason: "Network controller / wireless AP management menu.",
  },
  {
    prefix: "Profiles > NetFlow",
    reason: "Network switch / router NetFlow configuration menu.",
  },
  {
    prefix: "On-Call > Battery",
    reason: "Android phone app settings for the OneUptime On-Call mobile app.",
  },
  {
    prefix: "On-Call > Notifications",
    reason: "Android phone app settings for the OneUptime On-Call mobile app.",
  },
  {
    prefix: "On-Call > Add shifts to my calendar",
    reason: "OneUptime On-Call mobile app calendar export action.",
  },
];

/*
 * Historical migration notes in docs that explicitly explain where a moved
 * feature USED to live before an upgrade, so the guard does not ask authors
 * to rewrite release history.
 */
export const HISTORICAL_UPGRADE_PATHS: ReadonlyArray<{
  file: string;
  contains: string;
  reason: string;
}> = [
  {
    file: "packages/App/FeatureSet/Docs/Content/en/forms/index.md",
    contains: "Incidents → Settings → Forms",
    reason:
      "Explains where legacy Incident Forms lived before moving to Forms.",
  },
  {
    file: "packages/App/FeatureSet/Docs/Content/en/integrations/huntress.md",
    contains: "Incidents → Integrations → Huntress",
    reason:
      "Explains where legacy Huntress connections lived before migrating to Workflows.",
  },
  {
    file: "packages/App/FeatureSet/Docs/Content/en/installation/upgrading.md",
    contains: "Runbooks → Settings →",
    reason: "Upgrade table documenting pre-v14 Runner menu locations.",
  },
];

/*
 * Real list-page create buttons and single-record overview tabs that copy
 * legitimately links to as `<Product> > <Action/Tab>`.
 */
const PRODUCT_EXTRA_ITEMS: Readonly<Record<string, ReadonlyArray<string>>> = {
  Monitors: ["Create Monitor"],
  Incidents: ["Declare Incident"],
  Workflows: ["Create Workflow"],
  Services: ["Traces"],
};

// Retired or wrong product/root names that should be rewritten to the real menu name.
const RETIRED_PRODUCT_PREFIXES: ReadonlyArray<{
  wrong: string;
  right: string;
}> = [
  { wrong: "Data & BI", right: "Data Observability" },
  { wrong: "On-Call Duty", right: "On-Call" },
  {
    wrong: "Admin > OneUptime Health",
    right: "Admin Dashboard > OneUptime Health",
  },
];

const ADMIN_DASHBOARD_SRC: string = path.join(
  PACKAGES_ROOT,
  "App/FeatureSet/AdminDashboard/src",
);
const DOCS_EN_DIR: string = path.join(
  PACKAGES_ROOT,
  "App/FeatureSet/Docs/Content/en",
);
const RUST_CRATES_DIR: string = path.join(REPO_ROOT, "rust/crates");
const EE_RUST_DIR: string = path.join(REPO_ROOT, "ee/Rust");
const EE_ADMIN_DASHBOARD_DIR: string = path.join(
  REPO_ROOT,
  "ee/AdminDashboard",
);

const CONNECT_ENTRY_TITLE: RegExp =
  /\[WorkspaceMenuEntry\.Connect\]:\s*"([^"]+)"/;
const TAB_NAME_LITERAL: RegExp = /\bname:\s*"([^"]+)"/g;
const TRANSLATION_KEY_LITERAL: RegExp = /translationKey\(\s*"([^"]+)"\s*\)/g;
const DATA_NAV_SECTION_START: RegExp =
  /\{\s*title:\s*"([^"]+)",\s*items:\s*\[/g;
const DATA_NAV_ITEM_TITLE: RegExp = /\btitle:\s*"([^"]+)"/g;
const ADMIN_T_TITLE: RegExp =
  /(link\s*[:=]\s*\{\{?\s*)?\btitle\s*[:=]\s*\{?\s*t\(\s*"([^"]+)"\s*\)\s*\}?/g;

const SEPARATOR_SOURCE: string = String.raw`\s*(?:->|→|›|&gt;|>)\s*`;
const SEPARATOR_AHEAD: RegExp = new RegExp(`^${SEPARATOR_SOURCE}`);
const SEPARATOR_BEHIND: RegExp = new RegExp(`${SEPARATOR_SOURCE}$`);
const PLACEHOLDER_AHEAD: RegExp = /^\{\{?[A-Za-z0-9_. -]*\}\}?/;
const LETTER_OR_DIGIT: RegExp = /[\p{L}\p{N}]/u;
const UPPER_OR_BRACE: RegExp = /[A-Z{]/;
const UPPER_LETTER: RegExp = /[A-Z]/;
const RUST_IDENT_CHAR: RegExp = /[A-Za-z0-9_]/;
const AMPERSAND_JOINED_BEFORE: RegExp =
  /([A-Z][A-Za-z0-9]*(?:\s+[A-Z][A-Za-z0-9]*)*\s*&\s*)$/;
const CAPITAL_AHEAD: RegExp = /^\s+\p{Lu}/u;
const NAME_CONTINUES: RegExp = /^[-_]/;
const FENCE_LINE: RegExp = /^\s*(```|~~~)/;
const INLINE_CODE_SPAN: RegExp = /`[^`]*`/g;
const MARKDOWN_LINK: RegExp = /\[([^\]]+)\]\([^)]+\)/g;
const RUST_TEST_ATTR: RegExp = /^\s*#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]/;

function readAdminSource(relativePath: string): string {
  return fs.readFileSync(path.join(ADMIN_DASHBOARD_SRC, relativePath), "utf8");
}

function readTabsFromSource(relativeDashboardPath: string): Array<string> {
  const source: string = readDashboardSource(relativeDashboardPath);
  const direct: Array<string> = Array.from(
    source.matchAll(TAB_NAME_LITERAL),
  ).map((match: RegExpMatchArray): string => {
    return match[1] as string;
  });

  if (direct.length > 0) {
    return direct;
  }

  // Pages like AuditLogs.tsx declare tab names inside TAB_NAME_BY_ID via translationKey("...").
  const tabMapStart: number = source.indexOf("TAB_NAME_BY_ID");

  if (tabMapStart >= 0) {
    const tabMapEnd: number = source.indexOf("};", tabMapStart);
    const block: string = source.slice(tabMapStart, tabMapEnd);

    return Array.from(block.matchAll(TRANSLATION_KEY_LITERAL)).map(
      (match: RegExpMatchArray): string => {
        return match[1] as string;
      },
    );
  }

  return [];
}

function readDataDrivenMenuSections(
  relativeDashboardPath: string,
  arrayConstantName: string,
): Array<MenuSection> {
  const source: string = readDashboardSource(relativeDashboardPath);
  const start: number = source.indexOf(`export const ${arrayConstantName}`);

  if (start < 0) {
    throw new Error(
      `${relativeDashboardPath} has no exported ${arrayConstantName}`,
    );
  }

  const slice: string = source.slice(start);
  const matches: Array<RegExpMatchArray> = Array.from(
    slice.matchAll(DATA_NAV_SECTION_START),
  );
  const sections: Array<MenuSection> = [];

  for (let i: number = 0; i < matches.length; i++) {
    const match: RegExpMatchArray = matches[i]!;
    const sectionTitle: string = match[1] as string;
    const blockStart: number = (match.index || 0) + match[0].length;
    const blockEnd: number =
      i + 1 < matches.length
        ? matches[i + 1]!.index || slice.length
        : slice.length;
    const block: string = slice.slice(blockStart, blockEnd);
    const items: Array<string> = Array.from(
      block.matchAll(DATA_NAV_ITEM_TITLE),
    ).map((itemMatch: RegExpMatchArray): string => {
      return itemMatch[1] as string;
    });

    sections.push({ title: sectionTitle, items });
  }

  return sections;
}

function attachTabs(
  source: string,
  sections: Array<MenuSection>,
  tabsByPageTitle: Record<string, Array<string>> = {},
): Array<ProductMenuSection> {
  return sections.map((section: MenuSection): ProductMenuSection => {
    return {
      title: section.title,
      folded: startsCollapsed(source, section.title),
      items: section.items.map((itemTitle: string): MenuPage => {
        return {
          title: itemTitle,
          tabs: tabsByPageTitle[itemTitle]
            ? [...tabsByPageTitle[itemTitle]!]
            : [],
        };
      }),
    };
  });
}

function readStandardDashboardMenu(data: {
  name: string;
  sideMenuPath: string;
  hasWorkspace?: boolean | undefined;
  workspaceWithoutConnect?: boolean | undefined;
  hasDeveloper?: boolean | undefined;
  tabsByPageTitle?: Record<string, Array<string>> | undefined;
  requireFoldedSection?: boolean | undefined;
  sliceFromSections?: boolean | undefined;
}): ProductMenu {
  const raw: string = readDashboardSource(data.sideMenuPath);
  const source: string =
    data.sliceFromSections &&
    raw.includes("const sections: SideMenuSectionProps[]")
      ? raw.slice(raw.indexOf("const sections: SideMenuSectionProps[]"))
      : raw;

  const extra: Record<string, MenuSection> = {};

  if (data.hasWorkspace) {
    const ws: MenuSection = workspaceSection();

    if (data.workspaceWithoutConnect) {
      const connect: string =
        CONNECT_ENTRY_TITLE.exec(
          readDashboardSource(
            "Components/Workspace/WorkspaceSideMenuSection.ts",
          ),
        )?.[1] || "";
      extra["...(workspaceSection ?"] = {
        title: ws.title,
        items: ws.items.filter((item: string): boolean => {
          return item !== connect;
        }),
      };
    } else {
      extra["...(workspaceSection ?"] = ws;
    }
  }

  if (data.hasDeveloper) {
    extra["addDeveloperSideMenuSection(sections"] = developerSection();
  }

  return {
    name: data.name,
    sections: attachTabs(
      source,
      menuSections(source, extra),
      data.tabsByPageTitle,
    ),
    requireFoldedSection: data.requireFoldedSection ?? true,
  };
}

function readAdminHealthMenu(): ProductMenu {
  const source: string = readAdminSource("Pages/Health/SideMenu.tsx");

  return {
    name: "OneUptime Health",
    sections: attachTabs(source, menuSections(source)),
    requireFoldedSection: false,
  };
}

function lookupNestedLocale(
  locale: Record<string, unknown>,
  dottedKey: string,
): string {
  let current: unknown = locale;

  for (const part of dottedKey.split(".")) {
    if (!current || typeof current !== "object") {
      return dottedKey;
    }

    current = (current as Record<string, unknown>)[part];
  }

  return typeof current === "string" ? current : dottedKey;
}

function readAdminSettingsMenu(): ProductMenu {
  const source: string = readAdminSource("Pages/Settings/SideMenu.tsx");
  const enLocale: Record<string, unknown> = JSON.parse(
    fs.readFileSync(path.join(ADMIN_DASHBOARD_SRC, "Locales/en.json"), "utf8"),
  ) as Record<string, unknown>;

  const sections: Array<MenuSection> = [];

  for (const match of Array.from(source.matchAll(ADMIN_T_TITLE))) {
    const title: string = lookupNestedLocale(enLocale, match[2] as string);

    if (match[1]) {
      const current: MenuSection | undefined = sections[sections.length - 1];

      if (current) {
        current.items.push(title);
      }
    } else {
      sections.push({ title, items: [] });
    }
  }

  // Enterprise plugins mounted into Admin Dashboard Settings when ee/ is checked out.
  if (fs.existsSync(EE_ADMIN_DASHBOARD_DIR)) {
    const basic: MenuSection | undefined = sections.find(
      (section: MenuSection): boolean => {
        return section.title === "Basic";
      },
    );
    const notifications: MenuSection | undefined = sections.find(
      (section: MenuSection): boolean => {
        return section.title === "Notifications";
      },
    );
    const server: MenuSection | undefined = sections.find(
      (section: MenuSection): boolean => {
        return section.title === "Server";
      },
    );

    if (basic) {
      basic.items.push(
        "Session Length",
        "License",
        "White Label",
        "Help and Support",
      );
    }

    if (notifications) {
      notifications.items.push("Custom Channels");
    }

    if (server) {
      server.items.push("Backups", "Audit Log Export");
    }
  }

  return {
    name: "Admin Dashboard > Settings",
    sections: sections.map((section: MenuSection): ProductMenuSection => {
      return {
        title: section.title,
        folded: section.title !== "Basic",
        items: section.items.map((itemTitle: string): MenuPage => {
          return { title: itemTitle, tabs: [] };
        }),
      };
    }),
    requireFoldedSection: false,
  };
}

function mergeMenus(name: string, menus: Array<ProductMenu>): ProductMenu {
  const sections: Array<ProductMenuSection> = [];

  for (const menu of menus) {
    sections.push(...menu.sections);
  }

  return {
    name,
    sections,
    requireFoldedSection: false,
  };
}

/*
 * Builds the full catalog of Dashboard and Admin Dashboard menus directly from
 * their source files, including Workspace sections and consolidated page tabs.
 */
export function buildMenuCatalog(): MenuCatalog {
  const list: Array<ProductMenu> = [
    readStandardDashboardMenu({
      name: "Incidents",
      sideMenuPath: "Pages/Incidents/SideMenu.tsx",
      hasWorkspace: true,
      hasDeveloper: true,
      tabsByPageTitle: {
        "States & Severities": readTabsFromSource(
          "Pages/Incidents/Settings/IncidentLifecycleSettings.tsx",
        ),
        "Templates & Notes": readTabsFromSource(
          "Pages/Incidents/Settings/IncidentTemplatesAndNotesSettings.tsx",
        ),
        "Fields & Workflow": readTabsFromSource(
          "Pages/Incidents/Settings/IncidentFieldsAndWorkflowSettings.tsx",
        ),
      },
    }),
    readStandardDashboardMenu({
      name: "Alerts",
      sideMenuPath: "Pages/Alerts/SideMenu.tsx",
      hasWorkspace: true,
      hasDeveloper: true,
      tabsByPageTitle: {
        "States & Severities": readTabsFromSource(
          "Pages/Alerts/Settings/AlertLifecycleSettings.tsx",
        ),
        "Templates & Fields": readTabsFromSource(
          "Pages/Alerts/Settings/AlertTemplatesAndFieldsSettings.tsx",
        ),
      },
    }),
    readStandardDashboardMenu({
      name: "Monitors",
      sideMenuPath: "Pages/Monitor/SideMenu.tsx",
      hasWorkspace: true,
      hasDeveloper: true,
    }),
    readStandardDashboardMenu({
      name: "Status Pages",
      sideMenuPath: "Pages/StatusPages/SideMenu.tsx",
      hasDeveloper: true,
    }),
    readStandardDashboardMenu({
      name: "Scheduled Maintenance",
      sideMenuPath: "Pages/ScheduledMaintenanceEvents/SideMenu.tsx",
      hasWorkspace: true,
      hasDeveloper: true,
    }),
    readStandardDashboardMenu({
      name: "On-Call",
      sideMenuPath: "Pages/OnCallDuty/SideMenu.tsx",
      hasWorkspace: true,
      hasDeveloper: true,
      sliceFromSections: true,
    }),
    readStandardDashboardMenu({
      name: "Project Settings",
      sideMenuPath: "Pages/Settings/SideMenu.tsx",
      tabsByPageTitle: {
        "Audit Logs": readTabsFromSource("Pages/Settings/AuditLogs.tsx"),
      },
    }),
    readStandardDashboardMenu({
      name: "User Settings",
      sideMenuPath: "Pages/UserSettings/SideMenu.tsx",
      hasWorkspace: true,
      workspaceWithoutConnect: true,
      sliceFromSections: true,
    }),
    readStandardDashboardMenu({
      name: "Users",
      sideMenuPath: "Pages/Users/SideMenu.tsx",
    }),
    readStandardDashboardMenu({
      name: "Teams",
      sideMenuPath: "Pages/Teams/SideMenu.tsx",
    }),
    readStandardDashboardMenu({
      name: "Workflows",
      sideMenuPath: "Pages/Workflow/SideMenu.tsx",
    }),
    readStandardDashboardMenu({
      name: "Runbooks",
      sideMenuPath: "Pages/Runbook/SideMenu.tsx",
    }),
    readStandardDashboardMenu({
      name: "Dashboards",
      sideMenuPath: "Pages/Dashboards/SideMenu.tsx",
    }),
    readStandardDashboardMenu({
      name: "Services",
      sideMenuPath: "Pages/Service/SideMenu.tsx",
    }),
    readStandardDashboardMenu({
      name: "SLOs",
      sideMenuPath: "Pages/Slo/SideMenu.tsx",
      hasWorkspace: true,
      hasDeveloper: true,
    }),
    readStandardDashboardMenu({
      name: "Cloud",
      sideMenuPath: "Pages/Cloud/SideMenu.tsx",
    }),
    readStandardDashboardMenu({
      name: "Inventory",
      sideMenuPath: "Pages/Inventory/SideMenu.tsx",
    }),
    readStandardDashboardMenu({
      name: "Forms",
      sideMenuPath: "Pages/Forms/SideMenu.tsx",
    }),
    readStandardDashboardMenu({
      name: "Profiles",
      sideMenuPath: "Pages/Profiles/SideMenu.tsx",
    }),
    {
      name: "Data Observability",
      sections: attachTabs(
        readDashboardSource("Utils/DataObservabilityNavigation.ts"),
        readDataDrivenMenuSections(
          "Utils/DataObservabilityNavigation.ts",
          "DATA_OBSERVABILITY_MENU",
        ),
      ),
      requireFoldedSection: false,
    },
    {
      name: "Security Events",
      sections: attachTabs(
        readDashboardSource("Utils/SecurityEventsNavigation.ts"),
        readDataDrivenMenuSections(
          "Utils/SecurityEventsNavigation.ts",
          "SECURITY_EVENTS_MENU",
        ),
      ),
      requireFoldedSection: false,
    },
    {
      name: "Data Security",
      sections: attachTabs(
        readDashboardSource("Utils/DataSecurityNavigation.ts"),
        readDataDrivenMenuSections(
          "Utils/DataSecurityNavigation.ts",
          "DATA_SECURITY_MENU",
        ),
      ),
      requireFoldedSection: false,
    },
    mergeMenus("Logs", [
      readStandardDashboardMenu({
        name: "Logs",
        sideMenuPath: "Pages/Logs/Settings/SideMenu.tsx",
        requireFoldedSection: false,
      }),
      readStandardDashboardMenu({
        name: "Logs",
        sideMenuPath: "Pages/Logs/AI/SideMenu.tsx",
        requireFoldedSection: false,
      }),
    ]),
    mergeMenus("Metrics", [
      readStandardDashboardMenu({
        name: "Metrics",
        sideMenuPath: "Pages/Metrics/Settings/SideMenu.tsx",
        requireFoldedSection: false,
      }),
      readStandardDashboardMenu({
        name: "Metrics",
        sideMenuPath: "Pages/Metrics/AI/SideMenu.tsx",
        requireFoldedSection: false,
      }),
    ]),
    mergeMenus("Traces", [
      readStandardDashboardMenu({
        name: "Traces",
        sideMenuPath: "Pages/Traces/Settings/SideMenu.tsx",
        requireFoldedSection: false,
      }),
      readStandardDashboardMenu({
        name: "Traces",
        sideMenuPath: "Pages/Traces/AI/SideMenu.tsx",
        requireFoldedSection: false,
      }),
    ]),
    readStandardDashboardMenu({
      name: "Exceptions",
      sideMenuPath: "Pages/Exceptions/AI/SideMenu.tsx",
      requireFoldedSection: false,
    }),
    readAdminHealthMenu(),
    readAdminSettingsMenu(),
  ];

  // Also allow "Admin Dashboard > OneUptime Health" as an alias of "OneUptime Health".
  const health: ProductMenu = list.find((menu: ProductMenu): boolean => {
    return menu.name === "OneUptime Health";
  })!;

  list.push({
    ...health,
    name: "Admin Dashboard > OneUptime Health",
  });

  const menus: Map<string, ProductMenu> = new Map<string, ProductMenu>();

  for (const menu of list) {
    const extras: ReadonlyArray<string> | undefined =
      PRODUCT_EXTRA_ITEMS[menu.name];

    if (extras && extras.length > 0) {
      menus.set(menu.name, {
        ...menu,
        sections: [
          ...menu.sections,
          {
            title: "__actions__",
            folded: false,
            items: extras.map((title: string): MenuPage => {
              return { title, tabs: [] };
            }),
          },
        ],
      });
    } else {
      menus.set(menu.name, menu);
    }
  }

  const namesByLength: Array<string> = Array.from(menus.keys()).sort(
    (a: string, b: string): number => {
      return b.length - a.length;
    },
  );

  return { menus, namesByLength };
}

export function readableText(text: string): string {
  return replaceHtmlMarkup(
    text,
    (): string => {
      return "";
    },
    { lessThanAsText: true },
  )
    .replace(MARKDOWN_LINK, "$1")
    .split("&gt;")
    .join(">")
    .split("&rsaquo;")
    .join("›")
    .split("&amp;")
    .join("&")
    .split("**")
    .join("");
}

function endsName(after: string): boolean {
  if (!after) {
    return true;
  }

  if (LETTER_OR_DIGIT.test(after.charAt(0)) || NAME_CONTINUES.test(after)) {
    return false;
  }

  return !CAPITAL_AHEAD.test(after);
}

interface MatchedStep {
  title?: string | undefined;
  placeholder?: string | undefined;
}

function matchStepAt(text: string, titles: ReadonlyArray<string>): MatchedStep {
  const placeholder: RegExpExecArray | null = PLACEHOLDER_AHEAD.exec(text);

  if (placeholder) {
    return { placeholder: placeholder[0] };
  }

  let found: string | undefined = undefined;

  for (const title of titles) {
    if (!text.startsWith(title) || !endsName(text.slice(title.length))) {
      continue;
    }

    if (!found || title.length > found.length) {
      found = title;
    }
  }

  return { title: found };
}

function previewSegment(text: string): string {
  return text.slice(0, 60).split("\n")[0]!.trim();
}

function isExternalMenuPath(normalizedStartingAtRoot: string): boolean {
  const canonical: string = normalizedStartingAtRoot
    .replace(/\s*(?:->|→|›|>)\s*/g, " > ")
    .trim();

  return EXTERNAL_PRODUCT_MENUS.some(
    (rule: ExternalProductMenuRule): boolean => {
      return canonical.startsWith(rule.prefix);
    },
  );
}

function findTabOwnerInSection(
  section: ProductMenuSection,
  rest: string,
): { page: MenuPage; tab: string } | null {
  for (const item of section.items) {
    if (item.tabs.length === 0) {
      continue;
    }

    const matched: MatchedStep = matchStepAt(rest, item.tabs);

    if (matched.title) {
      return { page: item, tab: matched.title };
    }
  }

  return null;
}

function findTabOwnerInMenu(
  menu: ProductMenu,
  rest: string,
): { section: ProductMenuSection; page: MenuPage; tab: string } | null {
  for (const section of menu.sections) {
    const owned: { page: MenuPage; tab: string } | null = findTabOwnerInSection(
      section,
      rest,
    );

    if (owned) {
      return { section, ...owned };
    }
  }

  return null;
}

/*
 * Walks one path starting right after `<menu.name> <separator>` in `rest`.
 * Returns null if the path walks cleanly, or a human-readable problem string.
 */
function walkMenuPath(
  menu: ProductMenu,
  rest: string,
  fullPrefix: string,
): string | null {
  if (isExternalMenuPath(`${menu.name} > ${rest}`)) {
    return null;
  }

  // Only inspect paths whose next step starts like a UI title or placeholder.
  const firstChar: string = rest.charAt(0);

  if (
    !firstChar ||
    (!UPPER_OR_BRACE.test(firstChar) && !rest.startsWith("the "))
  ) {
    return null;
  }

  if (rest.startsWith("the ")) {
    // Prose description like "Incidents > the chat workspace's page".
    return null;
  }

  const sectionTitles: Array<string> = menu.sections.map(
    (section: ProductMenuSection): string => {
      return section.title;
    },
  );
  const allItemTitles: Array<string> = menu.sections.flatMap(
    (section: ProductMenuSection): Array<string> => {
      return section.items.map((item: MenuPage): string => {
        return item.title;
      });
    },
  );

  // Try matching a section title first, then an item title directly.
  const matchedSectionTitle: MatchedStep = matchStepAt(rest, sectionTitles);
  const matchedDirectItem: MatchedStep = matchStepAt(rest, allItemTitles);

  if (matchedSectionTitle.placeholder) {
    return null;
  }

  /*
   * When both a section and a direct item match (for instance "Alerts >
   * Settings" where Settings is both a top-level section and an item under AI,
   * or "Security Events > Connections"), prefer the section: naming
   * "<Product> > <Section>" alone or walking into "<Product> > <Section> >
   * <Page>" both address that section.
   */
  const preferSection: boolean = Boolean(
    matchedSectionTitle.title &&
      (!matchedDirectItem.title ||
        matchedSectionTitle.title.length >= matchedDirectItem.title.length),
  );

  if (preferSection && matchedSectionTitle.title) {
    const section: ProductMenuSection = menu.sections.find(
      (candidate: ProductMenuSection): boolean => {
        return candidate.title === matchedSectionTitle.title;
      },
    )!;
    const afterSection: string = rest.slice(section.title.length);
    const sepAfterSection: RegExpExecArray | null =
      SEPARATOR_AHEAD.exec(afterSection);

    if (!sepAfterSection) {
      // Naming just "<Menu> > <Section>" (e.g. "Incidents > Settings") is valid.
      return null;
    }

    const afterSecSep: string = afterSection.slice(sepAfterSection[0].length);

    if (!afterSecSep || !UPPER_OR_BRACE.test(afterSecSep.charAt(0))) {
      return null;
    }

    const itemTitles: Array<string> = section.items.map(
      (item: MenuPage): string => {
        return item.title;
      },
    );
    const matchedItem: MatchedStep = matchStepAt(afterSecSep, itemTitles);

    if (matchedItem.placeholder) {
      return null;
    }

    if (!matchedItem.title) {
      const tabOwner: { page: MenuPage; tab: string } | null =
        findTabOwnerInSection(section, afterSecSep);

      if (tabOwner) {
        return `"${fullPrefix}${section.title} > ${tabOwner.tab}": "${tabOwner.tab}" is a tab of "${tabOwner.page.title}", not a menu entry under ${section.title} (write "${menu.name} > ${section.title} > ${tabOwner.page.title} > ${tabOwner.tab}")`;
      }

      /*
       * If the section also holds an entry with the same name as the section
       * itself (e.g., "Security Events > Connections > More settings"), the
       * following segment is a sub-section on that page rather than a missing
       * menu entry.
       */
      const selfItem: MenuPage | undefined = section.items.find(
        (item: MenuPage): boolean => {
          return item.title === section.title;
        },
      );

      if (selfItem && selfItem.tabs.length === 0) {
        return null;
      }

      return `"${fullPrefix}${section.title} > ${previewSegment(afterSecSep)}": ${menu.name} > ${section.title} has no such page`;
    }

    const page: MenuPage = section.items.find((item: MenuPage): boolean => {
      return item.title === matchedItem.title;
    })!;
    const afterItem: string = afterSecSep.slice(page.title.length);
    const sepAfterItem: RegExpExecArray | null =
      SEPARATOR_AHEAD.exec(afterItem);

    if (sepAfterItem && page.tabs.length > 0) {
      const afterItemSep: string = afterItem.slice(sepAfterItem[0].length);

      if (afterItemSep && UPPER_OR_BRACE.test(afterItemSep.charAt(0))) {
        const matchedTab: MatchedStep = matchStepAt(afterItemSep, page.tabs);

        if (!matchedTab.title && !matchedTab.placeholder) {
          return `"${fullPrefix}${section.title} > ${page.title} > ${previewSegment(afterItemSep)}": "${page.title}" has no such tab (tabs: ${page.tabs.join(", ")})`;
        }
      }
    }

    return null;
  }

  if (matchedDirectItem.title) {
    const ownerSection: ProductMenuSection = menu.sections.find(
      (section: ProductMenuSection): boolean => {
        return section.items.some((item: MenuPage): boolean => {
          return item.title === matchedDirectItem.title;
        });
      },
    )!;
    const page: MenuPage = ownerSection.items.find(
      (item: MenuPage): boolean => {
        return item.title === matchedDirectItem.title;
      },
    )!;

    if (
      menu.requireFoldedSection &&
      ownerSection.folded &&
      ownerSection.title !== page.title
    ) {
      return `"${fullPrefix}${page.title}": "${page.title}" is inside the folded "${ownerSection.title}" section (write "${menu.name} > ${ownerSection.title} > ${page.title}")`;
    }

    const afterItem: string = rest.slice(page.title.length);
    const sepAfterItem: RegExpExecArray | null =
      SEPARATOR_AHEAD.exec(afterItem);

    if (sepAfterItem && page.tabs.length > 0) {
      const afterItemSep: string = afterItem.slice(sepAfterItem[0].length);

      if (afterItemSep && UPPER_OR_BRACE.test(afterItemSep.charAt(0))) {
        const matchedTab: MatchedStep = matchStepAt(afterItemSep, page.tabs);

        if (!matchedTab.title && !matchedTab.placeholder) {
          return `"${fullPrefix}${page.title} > ${previewSegment(afterItemSep)}": "${page.title}" has no such tab (tabs: ${page.tabs.join(", ")})`;
        }
      }
    }

    return null;
  }

  const tabOwner: {
    section: ProductMenuSection;
    page: MenuPage;
    tab: string;
  } | null = findTabOwnerInMenu(menu, rest);

  if (tabOwner) {
    return `"${fullPrefix}${tabOwner.tab}": "${tabOwner.tab}" is a tab of "${tabOwner.page.title}" (write "${menu.name} > ${tabOwner.section.title} > ${tabOwner.page.title} > ${tabOwner.tab}")`;
  }

  return `"${fullPrefix}${previewSegment(rest)}": ${menu.name} has no such section or page`;
}

function isPrecededByMenuName(before: string): boolean {
  if (SEPARATOR_BEHIND.test(before)) {
    return true;
  }

  const prev: string = before.slice(-1);

  return Boolean(
    prev && (LETTER_OR_DIGIT.test(prev) || NAME_CONTINUES.test(prev)),
  );
}

/*
 * Checks one extracted text string against the menu catalog and returns every
 * broken menu path found in it.
 */
export function findMenuPathProblemsInText(
  text: string,
  catalog: MenuCatalog,
): Array<{ path: string; reason: string }> {
  const readable: string = readableText(text);
  const problems: Array<{ path: string; reason: string }> = [];

  // 1. Check retired / renamed product roots ("Data & BI > ...", etc.).
  for (const retired of RETIRED_PRODUCT_PREFIXES) {
    const pattern: RegExp = new RegExp(
      `(?<![A-Za-z0-9/])${escapeRegExp(retired.wrong)}${SEPARATOR_SOURCE}`,
      "g",
    );

    for (const match of Array.from(readable.matchAll(pattern))) {
      const idx: number = match.index || 0;

      if (isPrecededByMenuName(readable.slice(0, idx))) {
        continue;
      }

      const rest: string = readable.slice(idx + match[0].length);

      if (!rest || !UPPER_LETTER.test(rest.charAt(0))) {
        continue;
      }

      problems.push({
        path: `${retired.wrong} > ${previewSegment(rest)}`,
        reason: `uses retired menu name "${retired.wrong}" instead of "${retired.right}"`,
      });
    }
  }

  // 2. Check every known OneUptime menu name (longest first; track claimed spans).
  const claimedRanges: Array<[number, number]> = [];

  for (const menuName of catalog.namesByLength) {
    const menu: ProductMenu = catalog.menus.get(menuName)!;
    const escaped: string = escapeRegExp(menuName).replace(
      /\\ >\\ /g,
      SEPARATOR_SOURCE,
    );
    const pattern: RegExp = new RegExp(
      `(?<![A-Za-z0-9/])${escaped}${SEPARATOR_SOURCE}`,
      "g",
    );

    for (const match of Array.from(readable.matchAll(pattern))) {
      const start: number = match.index || 0;
      const end: number = start + match[0].length;

      if (
        claimedRanges.some(([cStart, cEnd]: [number, number]): boolean => {
          return start >= cStart && start < cEnd;
        })
      ) {
        continue;
      }

      const before: string = readable.slice(0, start);

      // Skip when this menu name is a later step of another path (e.g. "Project Settings > Security > Audit Logs").
      if (isPrecededByMenuName(before)) {
        continue;
      }

      /*
       * If the preceding words join this name with "&" (e.g., Google Cloud's
       * "APIs & Services > Library"), check EXTERNAL_PRODUCT_MENUS against the
       * full joined phrase rather than treating "Services" as OneUptime's menu.
       */
      const rest: string = readable.slice(end);
      const joinedBefore: RegExpExecArray | null =
        AMPERSAND_JOINED_BEFORE.exec(before);

      if (
        joinedBefore &&
        isExternalMenuPath(`${joinedBefore[1]}${menu.name} > ${rest}`)
      ) {
        claimedRanges.push([start, end]);
        continue;
      }

      const problem: string | null = walkMenuPath(
        menu,
        rest,
        `${menu.name} > `,
      );

      claimedRanges.push([start, end]);

      if (problem) {
        problems.push({
          path: `${menu.name} > ${previewSegment(rest)}`,
          reason: problem,
        });
      }
    }
  }

  return problems;
}

/*
 * Extracts Rust string literals from non-test Rust source code, preserving
 * line numbers and skipping line comments, block comments and
 * `#[cfg(test)]` modules.
 */
export function rustSourceTexts(
  filePath: string,
  source: string,
): Array<FoundText> {
  const rel: string = path.relative(REPO_ROOT, filePath);
  const texts: Array<FoundText> = [];
  const lines: Array<string> = source.split("\n");

  // Truncate at a top-level `#[cfg(test)]` module block.
  let effectiveLineCount: number = lines.length;

  for (let i: number = 0; i < lines.length; i++) {
    if (RUST_TEST_ATTR.test(lines[i]!)) {
      const next: string = lines[i + 1] || "";

      if (next.includes("mod tests") || next.includes("mod test")) {
        effectiveLineCount = i;
        break;
      }
    }
  }

  const body: string = lines.slice(0, effectiveLineCount).join("\n");
  let i: number = 0;
  let line: number = 1;
  let inBlockCommentDepth: number = 0;

  while (i < body.length) {
    const ch: string = body.charAt(i);
    const next: string = body.charAt(i + 1);

    if (ch === "\n") {
      line++;
      i++;
      continue;
    }

    if (inBlockCommentDepth > 0) {
      if (ch === "/" && next === "*") {
        inBlockCommentDepth++;
        i += 2;
      } else if (ch === "*" && next === "/") {
        inBlockCommentDepth--;
        i += 2;
      } else {
        i++;
      }
      continue;
    }

    if (ch === "/" && next === "/") {
      while (i < body.length && body.charAt(i) !== "\n") {
        i++;
      }
      continue;
    }

    if (ch === "/" && next === "*") {
      inBlockCommentDepth = 1;
      i += 2;
      continue;
    }

    // Raw string: r"...", r#"..."#
    if (
      ch === "r" &&
      (next === '"' || next === "#") &&
      (i === 0 || !RUST_IDENT_CHAR.test(body.charAt(i - 1)))
    ) {
      let hashes: number = 0;
      let j: number = i + 1;

      while (body.charAt(j) === "#") {
        hashes++;
        j++;
      }

      if (body.charAt(j) === '"') {
        const startLine: number = line;
        j++;
        let value: string = "";
        const closing: string = '"' + "#".repeat(hashes);

        while (j < body.length) {
          if (body.startsWith(closing, j)) {
            j += closing.length;
            break;
          }

          if (body.charAt(j) === "\n") {
            line++;
          }

          value += body.charAt(j);
          j++;
        }

        texts.push({ file: rel, line: startLine, text: value });
        i = j;
        continue;
      }
    }

    // Regular double-quoted string literal.
    if (ch === '"') {
      const startLine: number = line;
      i++;
      let value: string = "";

      while (i < body.length) {
        const c: string = body.charAt(i);

        if (c === "\\") {
          const escaped: string = body.charAt(i + 1);

          if (escaped === "\n") {
            line++;
            i += 2;
            while (
              i < body.length &&
              (body.charAt(i) === " " || body.charAt(i) === "\t")
            ) {
              i++;
            }
            continue;
          }

          if (escaped === "n") {
            value += "\n";
          } else if (escaped === "t") {
            value += "\t";
          } else {
            value += escaped;
          }

          i += 2;
          continue;
        }

        if (c === '"') {
          i++;
          break;
        }

        if (c === "\n") {
          line++;
        }

        value += c;
        i++;
      }

      texts.push({ file: rel, line: startLine, text: value });
      continue;
    }

    i++;
  }

  return texts;
}

function walkFiles(
  root: string,
  matchFile: (fileName: string, fullPath: string) => boolean,
  skipDirs: ReadonlyArray<string>,
): Array<string> {
  if (!fs.existsSync(root)) {
    return [];
  }

  const found: Array<string> = [];

  for (const entry of fs.readdirSync(root, { withFileTypes: true })) {
    const full: string = path.join(root, entry.name);

    if (entry.isDirectory()) {
      if (!skipDirs.includes(entry.name)) {
        found.push(...walkFiles(full, matchFile, skipDirs));
      }
      continue;
    }

    if (matchFile(entry.name, full)) {
      found.push(full);
    }
  }

  return found;
}

function hasPathSeparator(text: string): boolean {
  return (
    text.includes(">") ||
    text.includes("→") ||
    text.includes("›") ||
    text.includes("&gt;")
  );
}

export function scanRustServerTexts(): Array<FoundText> {
  const roots: Array<string> = [RUST_CRATES_DIR, EE_RUST_DIR];
  const texts: Array<FoundText> = [];

  for (const root of roots) {
    const files: Array<string> = walkFiles(
      root,
      (name: string, full: string): boolean => {
        if (!name.endsWith(".rs")) {
          return false;
        }

        if (
          name === "tests.rs" ||
          name.endsWith("_tests.rs") ||
          name.endsWith("_test.rs")
        ) {
          return false;
        }

        // Only scan crate `src/` directories (not integration `tests/` or `benches/`).
        const normalized: string = full.split(path.sep).join("/");

        return (
          normalized.includes("/src/") &&
          !normalized.includes("/src/tests/") &&
          !normalized.includes("/data_migration_domain/")
        );
      },
      ["target", "tests", "benches", "examples", "node_modules"],
    );

    for (const file of files) {
      const source: string = fs.readFileSync(file, "utf8");

      if (!hasPathSeparator(source)) {
        continue;
      }

      for (const found of rustSourceTexts(file, source)) {
        if (hasPathSeparator(found.text)) {
          texts.push(found);
        }
      }
    }
  }

  // Also scan server Handlebars email templates.
  const templatesDir: string = path.join(
    RUST_CRATES_DIR,
    "ou-notifications/templates",
  );

  for (const file of filesUnder(templatesDir)) {
    const source: string = fs.readFileSync(file, "utf8");

    if (!hasPathSeparator(source)) {
      continue;
    }

    for (const found of templateTexts(file, source)) {
      if (hasPathSeparator(found.text)) {
        texts.push({
          ...found,
          file: path.relative(REPO_ROOT, file),
        });
      }
    }
  }

  return texts;
}

export function scanTypeScriptRoot(rootDir: string): Array<FoundText> {
  const texts: Array<FoundText> = [];

  for (const file of filesUnder(rootDir)) {
    if (
      file.includes(`${path.sep}Locales${path.sep}`) ||
      file.includes(`${path.sep}DocumentationTranslations${path.sep}`)
    ) {
      continue;
    }

    const source: string = fs.readFileSync(file, "utf8");

    if (!hasPathSeparator(source)) {
      continue;
    }

    for (const found of codeTexts(file, source)) {
      if (hasPathSeparator(found.text)) {
        texts.push({
          ...found,
          file: path.relative(REPO_ROOT, file),
        });
      }
    }
  }

  return texts;
}

export function scanEnglishDocsTexts(): Array<FoundText> {
  const files: Array<string> = walkFiles(
    DOCS_EN_DIR,
    (name: string): boolean => {
      return name.endsWith(".md");
    },
    ["node_modules"],
  );
  const texts: Array<FoundText> = [];

  for (const file of files) {
    const source: string = fs.readFileSync(file, "utf8");

    if (!hasPathSeparator(source)) {
      continue;
    }

    const rel: string = path.relative(REPO_ROOT, file);
    let inFence: boolean = false;
    const lines: Array<string> = source.split("\n");

    for (let i: number = 0; i < lines.length; i++) {
      const rawLine: string = lines[i]!;

      if (FENCE_LINE.test(rawLine)) {
        inFence = !inFence;
        continue;
      }

      if (inFence) {
        continue;
      }

      // Strip leading blockquote markers (`> `) and inline code spans before scanning prose.
      const cleaned: string = rawLine
        .replace(/^\s*(?:>\s*)+/, "")
        .replace(INLINE_CODE_SPAN, "");

      if (hasPathSeparator(cleaned)) {
        texts.push({ file: rel, line: i + 1, text: cleaned });
      }
    }
  }

  return texts;
}

export function collectPathProblems(
  texts: ReadonlyArray<FoundText>,
  catalog: MenuCatalog,
): Array<PathProblem> {
  const problems: Array<PathProblem> = [];

  for (const item of texts) {
    const isHistoricalNote: boolean = HISTORICAL_UPGRADE_PATHS.some(
      (rule: { file: string; contains: string; reason: string }): boolean => {
        return item.file === rule.file && item.text.includes(rule.contains);
      },
    );

    if (isHistoricalNote) {
      continue;
    }

    for (const found of findMenuPathProblemsInText(item.text, catalog)) {
      problems.push({
        file: item.file,
        line: item.line,
        path: found.path,
        reason: found.reason,
      });
    }
  }

  return problems;
}

export function formatProblems(
  problems: ReadonlyArray<PathProblem>,
): Array<string> {
  return problems.map((problem: PathProblem): string => {
    return `${problem.file}:${problem.line}: ${problem.reason}`;
  });
}
