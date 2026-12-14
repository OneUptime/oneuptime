import DocsNav, {
  DocsNavSections,
  NavGroup,
  NavLink,
} from "../../../FeatureSet/Docs/Utils/Nav";
import { getDocsNavIcon } from "../../../FeatureSet/Docs/Utils/NavIcons";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import {
  ENGLISH_TEXT,
  NOTIFICATIONS_GROUP_TITLE_OVERRIDES,
  NOTIFICATIONS_NAV_GROUP,
  NOTIFICATIONS_NAV_GROUP_AFTER,
  NOTIFICATIONS_NAV_SECTION,
  NOTIFICATION_METHODS,
  NOTIFICATION_PAGES,
  NOTIFICATION_SETTINGS,
  NotificationDocsPageEntry,
  PERSONAL_ON_CALL_RULES,
  REACHING_YOU,
  WEBHOOK_EVENT_HEADER,
  WEBHOOK_EVENT_TYPES,
  WEBHOOK_SIGNATURE_HEADER,
} from "./NotificationDocsPages";
import { readPage, scanMarkdown } from "./DocsContentSupport";
import { GETTING_STARTED_PLACES, exploreCardLines } from "./GettingStartedPage";
import {
  MenuSection,
  menuSections,
  quotedListConstant,
  readCommonSource,
  readDashboardSource,
  sectionByTitle,
  startsCollapsed,
  workspaceSection,
} from "./DocsDashboardMenus";
import { boldPaths } from "./DocsPageShape";
import { escapeRegExp } from "./DocsTranslationChecks";
import { expectPushRepeatPastAcknowledgement } from "./PushRepeatPastAcknowledgement";
import {
  ON_CALL_RULE_KIND_DEFINITIONS,
  OnCallRuleKindDefinition,
} from "../../../FeatureSet/Dashboard/src/Components/NotificationRule/OnCallRuleKinds";
import ProjectNotificationChannelsCopy, {
  PROJECT_NOTIFICATION_CHANNELS,
  ProjectNotificationChannelDefinition,
} from "../../../FeatureSet/Dashboard/src/Components/NotificationMethods/ProjectNotificationChannelsCopy";
import {
  VerificationCodeChannel,
  VerificationCodeCopy,
  getVerificationCodeChannel,
} from "../../../FeatureSet/Dashboard/src/Components/NotificationMethods/VerificationCodeChannels";
import OnCallRuleKind, {
  DEFAULT_ON_CALL_RULE_KIND,
  MOVED_ON_CALL_RULES_PATHS,
  ON_CALL_RULE_KIND_QUERY_PARAM,
  ON_CALL_RULES_PAGE_PATH,
} from "Common/Types/NotificationRule/OnCallRuleKind";
import NotificationSettingsTab, {
  NOTIFICATION_SETTINGS_TAB_NAMES,
} from "Common/Types/NotificationSetting/NotificationSettingsTab";
import NotificationRuleType from "Common/Types/NotificationRule/NotificationRuleType";
import {
  MAX_NOTIFICATION_REPEATS,
  NO_NOTIFICATION_REPEAT,
  REPEAT_EVERY_MINUTES_OPTIONS,
} from "Common/Types/NotificationRule/NotificationRepeat";
import PushNotificationLevel from "Common/Types/NotificationRule/PushNotificationLevel";
import {
  CANT_TAKE_IT_ESCALATE,
  ON_CALL_PAGE_CALL_PASS_ON_DIGIT,
} from "Common/Types/OnCallDutyPolicy/OnCallPagePassOn";
import {
  ON_CALL_PAGE_CALL_ACKNOWLEDGE_DIGIT,
  ON_CALL_PAGE_CALL_PROMPT,
} from "Common/Utils/Call/OnCallPageCall";
import { NO_NOTIFICATION_RULES_STATUS_MESSAGE } from "Common/Types/OnCallDutyPolicy/OnCallPageLine";
import { getUserOnCallLogRecordAcknowledgedMessage } from "Common/Types/OnCallDutyPolicy/OnCallPageEnding";
import {
  PROJECT_NOTIFICATION_CHANNEL_UPDATE_PERMISSIONS,
  WHO_MAY_TURN_THEM_ON,
} from "Common/Utils/Project/NotificationChannels";
import Permission from "Common/Types/Permission";
import { PermissionHelper } from "Common/Types/PermissionHelper";
import { ColumnAccessControl } from "Common/Types/BaseDatabase/AccessControl";
import Project from "Common/Models/DatabaseModels/Project";
import UserCall from "Common/Models/DatabaseModels/UserCall";
import UserEmail from "Common/Models/DatabaseModels/UserEmail";
import UserNotificationRule from "Common/Models/DatabaseModels/UserNotificationRule";
import UserSMS from "Common/Models/DatabaseModels/UserSMS";
import UserTelegram from "Common/Models/DatabaseModels/UserTelegram";
import UserWebhook from "Common/Models/DatabaseModels/UserWebhook";
import UserWhatsApp from "Common/Models/DatabaseModels/UserWhatsApp";
import { ON_CALL_PAGE_SMS_ACTION } from "Common/Utils/Sms/OnCallPageSms";
import {
  getEnglishPageTranslator,
  getOnCallPageAcknowledge,
  getOnCallPageCantTakeItEscalate,
  getOnCallPageTapToAcknowledge,
} from "Common/Types/OnCallDutyPolicy/OnCallPageWords";
import { getServerTranslator } from "Common/Server/Utils/ServerTranslation";
import { isPhoneNotificationMethodUsableForDelivery } from "Common/Types/UserNotification/AdminPhoneVerificationPolicy";
import { describe, expect, it } from "@jest/globals";
import crypto from "crypto";
import fs from "fs";
import path from "path";
import vm from "vm";

/*
 * Docs overhaul task 33: the Notifications pages - how OneUptime reaches
 * you, notification methods, personal on-call rules and notification
 * settings - name a lot of the product: User Settings and every page under
 * it, the cards, buttons and dialogs of each kind of method, how codes are
 * verified, the project's channel switches, the on-call rules' tabs, delays,
 * push levels and repeats, the defaults a new member gets, the fallback when
 * no rule matches, the webhook a page posts, and the notification settings'
 * tabs, events and defaults. Markdown is not compiled, so nothing else
 * notices when the product moves on.
 *
 * These hold those facts to the source: Common's types, models and copy
 * imported, the Dashboard's pages and the server's services read as text
 * (an App test must not import the Dashboard's React components, nor any
 * package but App and Common). A renamed tab, card, button, event, default
 * or limit fails here until the English pages follow - and
 * NotificationDocsTranslations then carries the change into every language.
 */

const PACKAGES_DIR: string = path.resolve(__dirname, "../../../..");

function english(page: string): string {
  return readPage("en", page);
}

function readPackageFile(relative: string): string {
  return fs.readFileSync(path.join(PACKAGES_DIR, relative), "utf8");
}

// Every **bold** name in a piece of markdown, in order.
const BOLD: RegExp = /\*\*([^*\n]+)\*\*/g;
const HEADING_LEVEL: RegExp = /^(#+) /;
const QUOTED_TITLE: RegExp = /title:\s*"([^"]+)"/g;
const QUOTED_STRING: RegExp = /"([^"]+)"/g;
const LABEL_OPTION: RegExp = /label:\s*"([^"]+)"/g;
const TAB_NAME: RegExp = /name:\s*(?:translationKey\()?"([^"]+)"/g;
const EVENT_TYPE_NAME: RegExp = /NotificationSettingEventType\.([A-Z_]+)/g;
const CHANNEL_NAME: RegExp = /channelName:\s*"([^"]+)"/g;
const DEFAULT_MINUTES: RegExp =
  /"NOTIFICATION_VERIFICATION_CODE_EXPIRY_MINUTES",\s*(\d+),/;
const DEFAULT_ATTEMPTS: RegExp =
  /"NOTIFICATION_VERIFICATION_MAX_ATTEMPTS",\s*(\d+),/;
const DEFAULT_COOLDOWN: RegExp =
  /"NOTIFICATION_VERIFICATION_RESEND_COOLDOWN_SECONDS",\s*(\d+),/;
const CODE_LENGTH: RegExp = /VERIFICATION_CODE_LENGTH:\s*number\s*=\s*(\d+);/;
const WEBHOOK_TIMEOUT: RegExp =
  /WEBHOOK_REQUEST_TIMEOUT_MS:\s*number\s*=\s*([\d_]+);/;
// An event of the notification settings page: its enum member and label.
const EVENT_ENTRY: RegExp =
  /NotificationSettingEventType\.([A-Z_]+)\]:\s*\{\s*label:\s*"([^"]+)"/g;
// The helpers addDefaultNotificationSettingsForUser calls, in order.
const ADD_HELPER_CALL: RegExp =
  /await this\.(add[A-Za-z]+)\(userId, projectId\);/g;
const NAME_PROPERTY: RegExp = /name:\s*"([^"]+)"/g;
const NOTIFICATION_SETTINGS_TAB_NAME_PROPERTY: RegExp =
  /name:\s*NOTIFICATION_SETTINGS_TAB_NAMES\[\s*NotificationSettingsTab\.([A-Za-z]+)\s*,?\s*\]/g;
// A column for quiet hours: `public quietHours`, or a title that says so.
const QUIET_COLUMN: RegExp = /public\s+quiet|title:\s*"[^"]*quiet/i;
// The title of the Workspace section's entry that connects a workspace.
const CONNECT_ENTRY_TITLE: RegExp =
  /\[WorkspaceMenuEntry\.Connect\]:\s*"([^"]+)"/g;

function boldNames(markdown: string): Array<string> {
  return Array.from(markdown.matchAll(BOLD)).map(
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
}

function captures(source: string, pattern: RegExp): Array<string> {
  return Array.from(source.matchAll(pattern)).map(
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
}

// The cells of a markdown table row, trimmed, without the empty outer ones.
function tableCells(row: string): Array<string> {
  return row
    .split("|")
    .slice(1, -1)
    .map((cell: string): string => {
      return cell.trim();
    });
}

/*
 * The text of the section under `heading` ("## X" or "### X"), up to the
 * next heading of its level or above. A heading the page lacks fails, naming
 * it.
 */
function section(markdown: string, heading: string): string {
  const start: number = markdown.indexOf(`\n${heading}\n`);

  expect({ heading: heading, found: start >= 0 }).toEqual({
    heading: heading,
    found: true,
  });

  const level: number = (heading.match(HEADING_LEVEL)?.[1] || "#").length;
  const rest: string = markdown.slice(start + heading.length + 2);
  const end: number = rest.search(new RegExp(`\\n#{1,${level}} `));

  return end === -1 ? rest : rest.slice(0, end);
}

// The body rows of the first table in a piece of markdown.
function tableRows(markdown: string): Array<string> {
  const lines: Array<string> = markdown.split("\n");
  const start: number = lines.findIndex((line: string): boolean => {
    return line.startsWith("|");
  });

  if (start < 0) {
    return [];
  }

  const rows: Array<string> = [];

  for (const line of lines.slice(start)) {
    if (!line.startsWith("|")) {
      break;
    }

    rows.push(line);
  }

  return rows.slice(2);
}

// The row of a table whose first cell is `first`; fails, naming it, when none is.
function rowStartingWith(rows: Array<string>, first: string): Array<string> {
  const row: string | undefined = rows.find((candidate: string): boolean => {
    return tableCells(candidate)[0] === first;
  });

  expect({ row: first, found: Boolean(row) }).toEqual({
    row: first,
    found: true,
  });

  return tableCells(row || "");
}

/*
 * A table of a page's menu sections: its rows as sections, each the bold
 * names of its second cell before any ": " that says what they are for.
 */
function menuTable(markdown: string): Array<MenuSection> {
  return tableRows(markdown).map((row: string): MenuSection => {
    const cells: Array<string> = tableCells(row);
    /*
     * A section's pages come before its first colon, or, where a section
     * holds pages of different kinds (Paging & Calls), each "; "-separated
     * part names its page before its own colon.
     */
    const pages: Array<string> = (cells[1] || "")
      .split("; ")
      .flatMap((part: string): Array<string> => {
        return boldNames(part.split(": ")[0] || "");
      });

    return {
      title: boldNames(cells[0] || "")[0] || "",
      items: pages,
    };
  });
}

function navGroup(title: string): NavGroup {
  const group: NavGroup | undefined = DocsNav.find(
    (candidate: NavGroup): boolean => {
      return candidate.title === title;
    },
  );

  expect({ group: title, found: Boolean(group) }).toEqual({
    group: title,
    found: true,
  });

  return group as NavGroup;
}

// The source of a function or method, from its name to the next one's.
function functionSource(
  source: string,
  name: string,
  nextName: string,
): string {
  const start: number = source.indexOf(name);
  const end: number = source.indexOf(nextName, start + name.length);

  expect({ name, found: start >= 0 && end > start }).toEqual({
    name,
    found: true,
  });

  return source.slice(start, end);
}

// The fenced code blocks of a page with this language, in order.
function codeBlocks(markdown: string, lang: string): Array<string> {
  return scanMarkdown(markdown)
    .fences.filter((fence: { lang: string }): boolean => {
      return fence.lang === lang;
    })
    .map((fence: { code: string }): string => {
      return fence.code;
    });
}

// ---- The User Settings side menu -------------------------------------------

/*
 * The menu's sections, from where the menu lists them: the "Timeline" link
 * above them is the sub-item On-Call Logs shows while a log is open, not a
 * section.
 */
const USER_SETTINGS_MENU_FILE: string = readDashboardSource(
  "Pages/UserSettings/SideMenu.tsx",
);
const USER_SETTINGS_MENU_SOURCE: string = USER_SETTINGS_MENU_FILE.slice(
  USER_SETTINGS_MENU_FILE.indexOf("const sections: SideMenuSectionProps[]"),
);

/*
 * The User Settings menu, with the Workspace section where the menu adds it.
 * User Settings has no page to connect a workspace, so its Workspace section
 * lists only the workspaces themselves.
 */
function userSettingsMenu(): Array<MenuSection> {
  const workspace: MenuSection = workspaceSection();
  const connectTitle: string = captures(
    readDashboardSource("Components/Workspace/WorkspaceSideMenuSection.ts"),
    CONNECT_ENTRY_TITLE,
  )[0] as string;

  expect(workspace.items).toContain(connectTitle);

  return menuSections(USER_SETTINGS_MENU_SOURCE, {
    "...(workspaceSection ?": {
      title: workspace.title,
      items: workspace.items.filter((item: string): boolean => {
        return item !== connectTitle;
      }),
    },
  });
}

function projectSettingsMenu(): Array<MenuSection> {
  return menuSections(readDashboardSource("Pages/Settings/SideMenu.tsx"));
}

/*
 * Whether a path through a side menu is one the reader can follow: a page
 * of the menu (["Setup Checklist"]), or a section and a page in it
 * (["Calendar", "Calendar Feed"]), or a section alone.
 */
function isMenuPath(menu: Array<MenuSection>, rest: Array<string>): boolean {
  if (rest.length === 1) {
    return menu.some((menuSection: MenuSection): boolean => {
      return (
        menuSection.title === rest[0] ||
        menuSection.items.includes(rest[0] as string)
      );
    });
  }

  if (rest.length === 2) {
    return menu.some((menuSection: MenuSection): boolean => {
      return (
        menuSection.title === rest[0] &&
        menuSection.items.includes(rest[1] as string)
      );
    });
  }

  return false;
}

// ---- The nav group ----------------------------------------------------------

describe("the Notifications group in the docs", () => {
  it("is in Incident Response, right after the On Call group", () => {
    const titles: Array<string> = DocsNav.map((group: NavGroup): string => {
      return group.title;
    });

    expect(DocsNavSections).toContain(NOTIFICATIONS_NAV_SECTION);
    expect(navGroup(NOTIFICATIONS_NAV_GROUP).section).toBe(
      NOTIFICATIONS_NAV_SECTION,
    );
    expect(titles.indexOf(NOTIFICATIONS_NAV_GROUP)).toBe(
      titles.indexOf(NOTIFICATIONS_NAV_GROUP_AFTER) + 1,
    );
  });

  it("lists the overview first, so /docs/notifications opens it, then the other pages in order", () => {
    expect(
      navGroup(NOTIFICATIONS_NAV_GROUP).links.map(
        (link: NavLink): Array<string> => {
          return [link.url, link.title];
        },
      ),
    ).toEqual(
      NOTIFICATION_PAGES.map(
        (entry: NotificationDocsPageEntry): Array<string> => {
          return [`/docs/${entry.page}`, entry.navTitle];
        },
      ),
    );
    expect(NOTIFICATION_PAGES[0]?.page).toBe(REACHING_YOU);
  });

  it("has an icon of its own: an inbox tray, not the Alerts bell", () => {
    const icon: string = getDocsNavIcon(NOTIFICATIONS_NAV_GROUP);

    expect(icon).toContain("M20 13V6a2 2 0 00-2-2H6");
    expect(icon).not.toBe(getDocsNavIcon("Alerts"));
    expect(icon).not.toBe(getDocsNavIcon("Emails"));
  });

  it("names the group and its pages in every docs language", () => {
    for (const language of SUPPORTED_DOCS_LANGUAGE_CODES) {
      const locale: {
        navGroups: Record<string, string>;
        navLinks: Record<string, string>;
      } = JSON.parse(
        readPackageFile(`App/FeatureSet/Docs/Locales/${language}.json`),
      );

      expect({
        language,
        group: typeof locale.navGroups[NOTIFICATIONS_NAV_GROUP],
      }).toEqual({ language, group: "string" });

      for (const entry of NOTIFICATION_PAGES) {
        expect({
          language,
          link: entry.navTitle,
          title: typeof locale.navLinks[entry.navTitle],
        }).toEqual({ language, link: entry.navTitle, title: "string" });
      }
    }
  });

  it("names the group, and the methods and settings pages, as each language's Dashboard does", () => {
    for (const language of SUPPORTED_DOCS_LANGUAGE_CODES) {
      const docs: {
        navGroups: Record<string, string>;
        navLinks: Record<string, string>;
      } = JSON.parse(
        readPackageFile(`App/FeatureSet/Docs/Locales/${language}.json`),
      );
      const dashboard: Record<string, unknown> = JSON.parse(
        readDashboardSource(`Locales/${language}.json`),
      ) as Record<string, unknown>;

      expect({
        language,
        group: docs.navGroups[NOTIFICATIONS_NAV_GROUP],
      }).toEqual({
        language,
        group:
          NOTIFICATIONS_GROUP_TITLE_OVERRIDES[language] ||
          dashboard["Notifications"],
      });

      for (const page of ["Notification Methods", "Notification Settings"]) {
        expect({ language, page, title: docs.navLinks[page] }).toEqual({
          language,
          page,
          title: dashboard[page],
        });
      }
    }
  });

  it("gives no two groups of Incident Response one title in any language", () => {
    const groups: Array<string> = DocsNav.filter((group: NavGroup): boolean => {
      return group.section === NOTIFICATIONS_NAV_SECTION;
    }).map((group: NavGroup): string => {
      return group.title;
    });

    for (const language of SUPPORTED_DOCS_LANGUAGE_CODES) {
      const docs: { navGroups: Record<string, string> } = JSON.parse(
        readPackageFile(`App/FeatureSet/Docs/Locales/${language}.json`),
      );
      const titles: Array<string> = groups.map((group: string): string => {
        return docs.navGroups[group] || group;
      });

      expect({ language, distinct: new Set(titles).size }).toEqual({
        language,
        distinct: titles.length,
      });
    }
  });

  // Norwegian once read Varsler for both, and the group was Notifikasjoner (#8719).
  it("takes its Norwegian title from the Norwegian Dashboard, now that Notifications is Varslinger and Alerts Varsler there", () => {
    const norwegian: Record<string, unknown> = JSON.parse(
      readDashboardSource("Locales/no.json"),
    ) as Record<string, unknown>;
    const docs: { navGroups: Record<string, string> } = JSON.parse(
      readPackageFile("App/FeatureSet/Docs/Locales/no.json"),
    );

    expect(NOTIFICATIONS_GROUP_TITLE_OVERRIDES).toEqual({});
    expect(norwegian["Notifications"]).toBe("Varslinger");
    expect(norwegian["Alerts"]).toBe("Varsler");
    expect(docs.navGroups[NOTIFICATIONS_NAV_GROUP]).toBe("Varslinger");
    expect(norwegian["Alerts & Notifications"]).toBe("Varsler og varslinger");
  });

  it("is linked from Getting Started's Incident Response cards, right after On-call, and from Core Concepts' on-call section", () => {
    // Explore the docs folds each sidebar section since #6822.
    const gettingStarted: Array<string> = exploreCardLines(
      readPage("en", "introduction/getting-started"),
      GETTING_STARTED_PLACES.explore,
      "Incident Response",
    );
    // The On-call card opens the On Call group at its overview.
    const onCall: number = gettingStarted.findIndex((line: string): boolean => {
      return line.includes("(/docs/on-call/index)");
    });

    expect(onCall).toBeGreaterThanOrEqual(0);
    expect(gettingStarted[onCall + 1]).toContain(
      `[${NOTIFICATIONS_NAV_GROUP}](/docs/${REACHING_YOU})`,
    );

    expect(
      section(readPage("en", "introduction/core-concepts"), "## On-call"),
    ).toContain(`- [How OneUptime Reaches You](/docs/${REACHING_YOU}): `);
  });
});

// ---- User Settings, as every page names it -----------------------------------

describe("User Settings, where everything on these pages is", () => {
  it("is the bar's own entry, on its right, drawn from navbar.userSettings", () => {
    const navigation: string = readDashboardSource("Utils/NavigationItems.tsx");
    const rightElement: string = navigation.slice(
      navigation.indexOf("const rightElement"),
    );

    expect(rightElement).toContain('title: t("navbar.userSettings")');

    for (const language of SUPPORTED_DOCS_LANGUAGE_CODES) {
      const dashboard: {
        navbar: Record<string, unknown>;
        [key: string]: unknown;
      } = JSON.parse(readDashboardSource(`Locales/${language}.json`));

      // The bar's word and the flat label the pages are checked against agree.
      expect({ language, bar: dashboard.navbar["userSettings"] }).toEqual({
        language,
        bar: dashboard["User Settings"],
      });
    }

    expect(english(REACHING_YOU)).toContain(
      "Open **User Settings**, on the right of the bar under the top bar.",
    );
  });

  it("has a side menu row per section, with its pages, in the menu's order", () => {
    const table: string = section(
      english(REACHING_YOU),
      "## Where to find them",
    );

    expect(menuTable(table)).toEqual(userSettingsMenu());
  });

  it("says which sections start open, as the menu draws them", () => {
    const open: Array<string> = userSettingsMenu()
      .map((menuSection: MenuSection): string => {
        return menuSection.title;
      })
      .filter((title: string): boolean => {
        return (
          title !== workspaceSection().title &&
          !startsCollapsed(USER_SETTINGS_MENU_SOURCE, title)
        );
      });

    expect(open).toEqual(["Get Started", "Alerts & Notifications"]);
    expect(startsCollapsed(USER_SETTINGS_MENU_SOURCE, "Workspace")).toBe(true);
    expect(english(REACHING_YOU)).toContain(
      `**${open[0]}** and **${open[1]}** are open; the other sections start folded`,
    );
  });

  it("shows Workspace only when the project has connected a workspace, Matrix among them", () => {
    expect(USER_SETTINGS_MENU_SOURCE).toContain(
      "...(workspaceSection ? [workspaceSection] : [])",
    );
    // No page to connect one: the section is left out instead.
    expect(USER_SETTINGS_MENU_SOURCE).not.toContain("connect:");
    // A project with Matrix connected alone has the section too.
    expect(USER_SETTINGS_MENU_FILE).toContain(
      "matrix: PageMap.USER_SETTINGS_MATRIX_INTEGRATION",
    );
    expect(english(REACHING_YOU)).toContain(
      "**Workspace** shows only when the project has connected Slack, Microsoft Teams, Mattermost or Matrix.",
    );
  });

  it("writes every path through User Settings and Project Settings as their menus have it", () => {
    const menus: Record<string, Array<MenuSection>> = {
      "User Settings": userSettingsMenu(),
      "Project Settings": projectSettingsMenu(),
    };
    const incidents: Array<MenuSection> = menuSections(
      readDashboardSource("Pages/Incidents/SideMenu.tsx"),
    );
    const alerts: Array<MenuSection> = menuSections(
      readDashboardSource("Pages/Alerts/SideMenu.tsx"),
    );
    let checked: number = 0;

    for (const entry of NOTIFICATION_PAGES) {
      for (const segments of boldPaths(english(entry.page))) {
        const [first, ...rest] = segments;

        if (first === "Incidents" || first === "Alerts") {
          // "Incidents → Rules": the section that holds their On-Call Rules.
          const menu: Array<MenuSection> =
            first === "Incidents" ? incidents : alerts;

          expect(rest).toEqual(["Rules"]);
          expect(sectionByTitle(menu, "Rules").items).toContain(
            "On-Call Rules",
          );
          checked++;
          continue;
        }

        expect({ page: entry.page, path: segments.join(" → ") }).toEqual({
          page: entry.page,
          path: segments.join(" → "),
        });
        expect({
          path: segments.join(" → "),
          known: Boolean(menus[first as string]),
          follows: menus[first as string]
            ? isMenuPath(menus[first as string] as Array<MenuSection>, rest)
            : false,
        }).toEqual({
          path: segments.join(" → "),
          known: true,
          follows: true,
        });
        checked++;
      }
    }

    expect(checked).toBeGreaterThan(15);
  });

  it("lets project owners and admins see a member's readiness, methods and rules, and add a method that only the member can verify", () => {
    const memberMenu: string = readDashboardSource(
      "Pages/Users/View/SideMenu.tsx",
    );
    const entries: string = memberMenu.slice(
      memberMenu.indexOf("ON_CALL_MENU_ENTRIES"),
      memberMenu.indexOf("];", memberMenu.indexOf("ON_CALL_MENU_ENTRIES")),
    );

    expect(captures(entries, QUOTED_TITLE)).toEqual([
      "Readiness",
      "Notification Methods",
      "How to Reach Me",
    ]);
    expect(memberMenu).toContain('title: "On-Call",');

    const adminApi: string = readCommonSource(
      "Server/API/UserNotificationMethodAdminAPI.ts",
    );
    const manage: string = adminApi.slice(
      adminApi.indexOf("const MANAGE_PERMISSIONS"),
      adminApi.indexOf("];", adminApi.indexOf("const MANAGE_PERMISSIONS")),
    );

    expect(manage).toContain("Permission.ProjectOwner");
    expect(manage).toContain("Permission.ProjectAdmin");
    expect(
      readDashboardSource("Pages/Users/View/OnCall/NotificationMethods.tsx"),
    ).toContain("AN ADMINISTRATOR CAN ADD A METHOD BUT CANNOT MAKE IT");
    expect(english(REACHING_YOU)).toContain(
      "they open your row and its **On-Call** section, with **Readiness**, **Notification Methods** and **How to Reach Me**. They can add a method for you there, but the code goes to the method itself, so only you can verify it.",
    );
  });
});

// ---- What a new member starts with -------------------------------------------

describe("what a new member starts with", () => {
  const ruleService: string = readCommonSource(
    "Server/Services/UserNotificationRuleService.ts",
  );

  it("is set up only once the member's sign-in email is verified", () => {
    const teamMember: string = functionSource(
      readCommonSource("Server/Services/TeamMemberService.ts"),
      "private async addDefaultNotificationSettingsAndRules",
      "Accept every invitation",
    );

    expect(teamMember).toContain("!user.isEmailVerified");
    expect(teamMember).toContain(
      "UserNotificationSettingService.addDefaultNotificationSettingsForUser",
    );
    expect(teamMember).toContain(
      "UserNotificationRuleService.addDefaultNotificationRuleForUser",
    );
    expect(english(REACHING_YOU)).toContain(
      "When you join a project with a verified sign-in email",
    );
  });

  it("adds the sign-in email, verified, and a rule for it on every severity of the four kinds, sent at once", () => {
    const forUser: string = functionSource(
      ruleService,
      "public async addDefaultNotificationRuleForUser(",
      "What this user would lose",
    );

    expect(forUser).toContain("userEmail.isVerified = true;");

    const forMethod: string = functionSource(
      ruleService,
      "public async addDefaultNotificationRulesForVerifiedMethod(",
      "private applyNotificationMethod(",
    );

    for (const ruleType of [
      "ON_CALL_EXECUTED_INCIDENT,",
      "ON_CALL_EXECUTED_ALERT,",
      "ON_CALL_EXECUTED_ALERT_EPISODE,",
      "ON_CALL_EXECUTED_INCIDENT_EPISODE,",
    ]) {
      expect(forMethod).toContain(`NotificationRuleType.${ruleType}`);
    }

    /*
     * At once, unless the project has a default ladder (#7449): then the
     * method's channel follows it, at each of its waits, or gets no rule.
     */
    expect(forMethod).toContain(
      "steps === null ? [{ notifyAfterMinutes: 0 }] : steps;",
    );
    expect(
      functionSource(
        ruleService,
        "private async createSeverityScopedRules(",
        "private async createSingleRule(",
      ),
    ).toContain("rule.notifyAfterMinutes = step.notifyAfterMinutes;");

    expect(english(REACHING_YOU)).toContain(
      "1. Your sign-in email is added as a verified email method.\n2. For every severity, on each of the four tabs of **How to Reach Me**, a rule emails you as soon as you are paged.",
    );
    expect(english(REACHING_YOU)).toContain(
      "When your project has a default ladder, your email and every method you verify follow it instead: see [The default ladder](/docs/notifications/on-call-rules#the-default-ladder).",
    );
  });

  it("gives every method the same rules the moment it is verified, linked or added", () => {
    const verifiedBy: Array<string> = [
      "Common/Server/API/UserEmailAPI.ts",
      "Common/Server/API/UserSmsAPI.ts",
      "Common/Server/API/UserCallAPI.ts",
      "Common/Server/API/UserWhatsAppAPI.ts",
      "Common/Server/API/UserPushAPI.ts",
      // A Telegram account, linked by webhook or by polling.
      "Common/Server/Utils/TelegramBotUpdates.ts",
      "Common/Server/Services/UserSlackService.ts",
      "Common/Server/Services/UserMicrosoftTeamsService.ts",
      "Common/Server/Services/UserMattermostService.ts",
      "Common/Server/Services/UserWebhookService.ts",
    ];

    for (const file of verifiedBy) {
      expect({
        file,
        adds: readPackageFile(file).includes(
          "addDefaultNotificationRulesForVerifiedMethod",
        ),
      }).toEqual({ file, adds: true });
    }

    expect(english(REACHING_YOU)).toContain(
      "Every method you verify later gets the same rules: a rule for every severity, sent as soon as you are paged.",
    );
    expect(english(PERSONAL_ON_CALL_RULES)).toContain(
      "Every method you verify gets a rule on every card of every tab, sent as soon as you are paged.",
    );
  });
});

// ---- The setup checklist -----------------------------------------------------

describe("the setup checklist", () => {
  const model: string = readDashboardSource(
    "Components/UserSettings/SetupChecklist/ChecklistModel.ts",
  );
  const card: string = readDashboardSource(
    "Components/UserSettings/SetupChecklist/SetupChecklist.tsx",
  );
  const checklist: string = section(
    english(REACHING_YOU),
    "## The setup checklist",
  );

  it("names the card and its Recheck button as the page draws them", () => {
    expect(card).toContain('title="Your setup checklist"');
    expect(card).toContain('title="Recheck"');
    expect(checklist).toContain("opens **Your setup checklist**");
    expect(checklist).toContain("**Recheck** reads it all again");
  });

  it("has a row per section of the checklist, in its order", () => {
    const sections: string = model.slice(
      model.indexOf("const candidateSections"),
      model.indexOf("const sections: Array<SetupSection>"),
    );
    const titles: Array<string> = captures(sections, QUOTED_TITLE);

    expect(titles).toEqual([
      "So we can reach you",
      "How you want to be paged",
      "Staying informed",
      "Nice to have",
    ]);
    expect(
      tableRows(checklist).map((row: string): string => {
        return boldNames(tableCells(row)[0] || "")[0] || "";
      }),
    ).toEqual(titles);
  });

  it("says Nice to have is not counted, nor a step only someone else can fix", () => {
    expect(
      functionSource(
        model,
        "const buildOptionalSteps",
        "type IsCountedFunction",
      ),
    ).toContain("importance: SetupStepImportance.Optional");
    expect(
      functionSource(
        model,
        "const isCountedTowardsProgress",
        "type BuildChecklistFunction",
      ),
    ).toContain("if (step.importance === SetupStepImportance.Optional) {");
    expect(model).toContain("SetupStepStatus.Blocked");
    expect(checklist).toContain(
      "**Nice to have** is not counted in the progress bar, and neither is a step only someone else can fix.",
    );
  });

  it("lists the four headlines the checklist can show, as it words them", () => {
    const headlines: string = functionSource(
      model,
      "const getHeadline: GetHeadlineFunction",
      "\n};",
    );
    const words: Array<string> = captures(headlines, QUOTED_STRING);
    const table: string = checklist.slice(checklist.indexOf("| Headline |"));

    expect(words).toHaveLength(4);
    expect(
      tableRows(table)
        .map((row: string): string => {
          return boldNames(tableCells(row)[0] || "")[0] || "";
        })
        .sort(),
    ).toEqual([...words].sort());
  });

  // As the Dashboard's source says it, its whitespace run together.
  const flatSource: (relative: string) => string = (
    relative: string,
  ): string => {
    return readDashboardSource(relative).replace(/\s+/g, " ");
  };

  it("is where User Settings opens while an essential step is left, and Notification Methods after (#7039)", () => {
    expect(
      flatSource(
        "Components/UserSettings/SetupChecklist/UserSettingsLanding.ts",
      ),
    ).toContain(
      "return hasEssentialStepsLeft ? PageMap.USER_SETTINGS_SETUP : PageMap.USER_SETTINGS_NOTIFICATION_METHODS;",
    );
    // Essential: a step the progress bar counts, or a headline that pages would not reach.
    expect(
      flatSource("Components/UserSettings/SetupChecklist/ChecklistModel.ts"),
    ).toContain(
      "checklist.completedCount < checklist.totalCount || checklist.headlineStatus === SetupHeadlineStatus.NotReachable || checklist.headlineStatus === SetupHeadlineStatus.NeedsSetup",
    );
    expect(checklist).toContain(
      "While a step is left, **User Settings** opens on this checklist, and on **Notification Methods** once nothing essential is left. A link to any other page of **User Settings** still opens that page.",
    );
  });

  it("is what the bell's Finish setting up your notifications opens, for someone on a policy, until it is hidden for a week (#7040)", () => {
    const nudge: string = flatSource(
      "Components/Header/NotificationSetupNudge.ts",
    );

    expect(nudge).toContain(
      'title: translationKey("Finish setting up your notifications")',
    );
    expect(nudge).toContain('hide: translationKey("Hide for a week")');
    expect(nudge).toContain(
      "NOTIFICATION_SETUP_NUDGE_HIDDEN_FOR_IN_MS: number = 7 * 24 * 60 * 60 * 1000;",
    );
    // Nobody a policy pages has nothing to be reached for yet.
    expect(nudge).toContain(
      "if (!readiness || readiness.reachedVia.length === 0) { return null; }",
    );
    // The four reasons, in the words the page gives them.
    expect(nudge).toContain(
      'nothingReaches: translationKey("Nothing can reach you yet.")',
    );
    // First when it is so (#12946).
    expect(nudge).toContain(
      'pagesNotDelivered: translationKey("Your last pages were not delivered.")',
    );
    expect(nudge).toContain(
      "if (getUndeliveredMethods(readiness).length > 0) { return NotificationSetupReason.PagesNotDelivered; }",
    );
    expect(nudge).toContain(
      'ruleGaps: translationKey("Some severities have no notification rule yet.")',
    );
    expect(nudge).toContain(
      'noPhone: translationKey( "This project asks everyone on call to have a phone method.", )',
    );
    // The checklist, or How to Reach Me for the phone.
    expect(nudge).toContain(
      "return reason === NotificationSetupReason.NoPhone ? PageMap.USER_SETTINGS_ON_CALL_RULES : PageMap.USER_SETTINGS_SETUP;",
    );
    expect(checklist).toContain(
      "When you are on an on-call policy and your setup is not finished, the bell at the top of every page says **Finish setting up your notifications**, and why: your last pages were not delivered, nothing can reach you, a severity has no rule, or your project asks for a phone method you have not verified. It opens this checklist, or **How to Reach Me** for the phone. **Hide for a week** puts it away in this browser, and it goes by itself once your setup is finished.",
    );
  });
});

// ---- When no rule matches ----------------------------------------------------

describe("when a page finds no rule", () => {
  const ruleService: string = readCommonSource(
    "Server/Services/UserNotificationRuleService.ts",
  );
  const fallback: string = functionSource(
    ruleService,
    "private async chooseFallbackChannels(",
    "private buildUnsavedFallbackRule(",
  );

  it("pages every free method, else the first paid one the project allows, else a webhook, in that order", () => {
    expect(captures(fallback, CHANNEL_NAME)).toEqual([
      "Push",
      "Email",
      "Slack",
      "Microsoft Teams",
      "Mattermost",
      "SMS",
      "Call",
      "WhatsApp",
      "Telegram",
      "Webhook",
    ]);

    // The free ones are all used; a paid one returns at once.
    expect(fallback).toContain(
      "if (chosen.length > 0) {\n      return chosen;",
    );
    for (const flag of [
      "enableSmsNotifications",
      "enableCallNotifications",
      "enableWhatsAppNotifications",
      "enableTelegramNotifications",
    ]) {
      expect(fallback).toContain(`if (project?.${flag}) {`);
    }

    const page: string = section(
      english(REACHING_YOU),
      "## When no rule matches",
    );

    expect(page).toContain(
      "1. Every free method you have: push devices, email addresses, Slack, Microsoft Teams and Mattermost.",
    );
    expect(page).toContain(
      "in this order: SMS, a phone call, WhatsApp, Telegram. It is the first one you have verified, on a channel the project has turned on.",
    );
    expect(page).toContain("3. If you have none of those either, a webhook.");
  });

  it("emails the person paged and the policy's owners, or the project's owners, and holds the emails back during a storm", () => {
    const alerting: string = readCommonSource(
      "Server/Services/OnCallNotificationAlertingService.ts",
    );

    expect(alerting).toContain("OnCallDutyPolicyOwnerUserService");
    expect(alerting).toContain("OnCallDutyPolicyOwnerTeamService");
    expect(alerting).toContain("ProjectService");
    expect(alerting).toContain(
      "const NOTIFICATION_WINDOW_IN_MS: number = 24 * 60 * 60 * 1000;",
    );
    expect(english(REACHING_YOU)).toContain(
      "You get an email saying so, and so do the on-call policy's owners, or the Project Owners when the policy has none.",
    );
  });

  it("can be turned off for a project, through the API, by a project owner or someone with Manage Billing", () => {
    const column: { title?: string; defaultValue?: unknown } =
      new Project().getTableColumnMetadata(
        "disableOnCallNotificationFallback",
      ) as { title?: string; defaultValue?: unknown };

    expect(column.defaultValue).toBe(false);
    expect(
      new Project().getColumnAccessControlFor(
        "disableOnCallNotificationFallback",
      )?.update,
    ).toEqual([Permission.ProjectOwner, Permission.ManageProjectBilling]);

    /*
     * The line a page with no rule writes is one of the page lines the
     * server and the Dashboard share (OnCallPageLine, #7260), and the
     * service writes it.
     */
    const logService: string = readCommonSource(
      "Server/Services/UserOnCallLogService.ts",
    );

    expect(NO_NOTIFICATION_RULES_STATUS_MESSAGE).toContain(
      "User should add the rules in User Settings > How to Reach Me.",
    );
    expect(logService).toContain(
      "statusMessage: NO_NOTIFICATION_RULES_STATUS_MESSAGE,",
    );
    expect(english(PERSONAL_ON_CALL_RULES)).toContain(
      "A Project Owner, or someone with **Manage Billing**, can set the project's `disableOnCallNotificationFallback` through the API.",
    );
  });

  it("is skipped for a severity the person muted with an opt-out rule, which the API can store", () => {
    const rule: UserNotificationRule = new UserNotificationRule();
    const access: ColumnAccessControl | null =
      rule.getColumnAccessControlFor("isOptOut");

    expect(access?.create).toContain(Permission.CurrentUser);
    expect(
      readDashboardSource("Components/NotificationRule/OnCallRulesTable.tsx"),
    ).toContain('"Muted - notifications turned off for this rule"');
    expect(english(PERSONAL_ON_CALL_RULES)).toContain(
      "The row reads **Muted - notifications turned off for this rule**, and deleting it turns paging back on.",
    );
  });
});

// ---- Notification methods ----------------------------------------------------

describe("notification methods", () => {
  const methods: string = english(NOTIFICATION_METHODS);
  const tabsSource: string = readDashboardSource(
    "Components/NotificationMethods/NotificationMethodTabs.tsx",
  );

  function component(name: string): string {
    return readDashboardSource(`Components/NotificationMethods/${name}.tsx`);
  }

  // A component's card title: cardProps' own title.
  function cardTitle(name: string): string {
    const source: string = component(name);
    const cardProps: string = source.slice(source.indexOf("cardProps={{"));

    return captures(cardProps, QUOTED_TITLE)[0] as string;
  }

  const CARDS: Array<{ component: string; tab: string }> = [
    { component: "Email", tab: "Direct Contact" },
    { component: "SMS", tab: "Direct Contact" },
    { component: "Call", tab: "Direct Contact" },
    { component: "WhatsApp", tab: "Direct Contact" },
    { component: "Telegram", tab: "Direct Contact" },
    { component: "Slack", tab: "Workspace Apps" },
    { component: "MicrosoftTeams", tab: "Workspace Apps" },
    { component: "Mattermost", tab: "Workspace Apps" },
    { component: "Push", tab: "Push Notifications" },
    { component: "Webhook", tab: "Webhooks" },
  ];

  it("has the tabs the page draws, in its order", () => {
    expect(captures(tabsSource, TAB_NAME)).toEqual([
      "Workspace Apps",
      // A server's custom channels: drawn only while one is on.
      "Custom Channels",
      /*
       * The push devices, or the notice that the server has push turned off
       * (getPushNotificationsTab): defined before the page, drawn fourth.
       */
      "Push Notifications",
      "Direct Contact",
      "Webhooks",
    ]);
    // Workspace Apps is defined first, and drawn second, only when offered.
    expect(tabsSource).toContain(
      "...(workspaceAppsTab ? [workspaceAppsTab] : []),",
    );
    expect(tabsSource).toContain(
      "if (offered.length === 0) {\n    return null;",
    );

    // Drawn after Direct Contact, the workspaces and the custom channels, before Webhooks.
    const drawnAt: (code: string) => number = (code: string): number => {
      const at: number = tabsSource.indexOf(code);

      expect([code, at > -1]).toEqual([code, true]);

      return at;
    };

    const drawn: Array<number> = [
      drawnAt('name: translationKey("Direct Contact")'),
      drawnAt("...(workspaceAppsTab ? [workspaceAppsTab] : []),"),
      drawnAt("...(customChannelsTab ? [customChannelsTab] : []),"),
      drawnAt("getPushNotificationsTab(isPushTurnedOff),"),
      drawnAt('name: translationKey("Webhooks")'),
    ];

    expect(drawn).toEqual(
      [...drawn].sort((a: number, b: number): number => {
        return a - b;
      }),
    );
  });

  it("puts each card on its tab, in the tab's order, under its own title", () => {
    const directContact: string = tabsSource.slice(
      tabsSource.indexOf('name: translationKey("Direct Contact")'),
      tabsSource.indexOf("...(workspaceAppsTab"),
    );

    expect(directContact.indexOf("<UserEmail />")).toBeLessThan(
      directContact.indexOf("<UserSMS />"),
    );
    expect(directContact.indexOf("<UserSMS />")).toBeLessThan(
      directContact.indexOf("<UserCall />"),
    );
    expect(directContact.indexOf("<UserCall />")).toBeLessThan(
      directContact.indexOf("<UserWhatsApp />"),
    );
    expect(directContact.indexOf("<UserWhatsApp />")).toBeLessThan(
      directContact.indexOf("<UserTelegram />"),
    );

    const rows: Array<string> = tableRows(section(methods, "## Pick a method"));

    expect(
      rows.map((row: string): Array<string> => {
        const cells: Array<string> = tableCells(row);

        return [
          boldNames(cells[0] || "")[0] || "",
          boldNames(cells[1] || "")[0] || "",
        ];
      }),
    ).toEqual(
      CARDS.map((entry: { component: string; tab: string }): Array<string> => {
        return [cardTitle(entry.component), entry.tab];
      }),
    );
  });

  it("verifies email, SMS, call and WhatsApp with a 6-digit code that lasts 15 minutes, five tries, and a new one a minute later", () => {
    const verification: string = readCommonSource(
      "Server/Utils/ChannelVerification.ts",
    );

    expect(verification.match(DEFAULT_MINUTES)?.[1]).toBe("15");
    expect(verification.match(DEFAULT_ATTEMPTS)?.[1]).toBe("5");
    expect(verification.match(DEFAULT_COOLDOWN)?.[1]).toBe("60");
    expect(
      readCommonSource("Server/Utils/VerificationCode.ts").match(
        CODE_LENGTH,
      )?.[1],
    ).toBe("6");

    expect(methods).toContain("are verified with a 6-digit code.");
    expect(methods).toContain(
      "- A code works for 15 minutes. Five wrong tries cancel it, and you need a new one.",
    );
    expect(methods).toContain("You can ask for one a minute after the last.");
  });

  it("names the verify dialog's field, button and send-again controls as the dialog does", () => {
    expect(VerificationCodeCopy.codeFieldTitle).toBe("Verification Code");
    expect(VerificationCodeCopy.verifyButtonText).toBe("Verify");
    expect(
      getVerificationCodeChannel(VerificationCodeChannel.SMS)
        .sendCodeButtonText,
    ).toBe("Send a new code");
    expect(
      getVerificationCodeChannel(VerificationCodeChannel.Call)
        .sendCodeButtonText,
    ).toBe("Call me with a new code");
    expect(methods).toContain(
      "Type the code into **Verification Code** and click **Verify**.",
    );
    expect(methods).toContain(
      "**Send a new code**, or **Call me with a new code** for a call number, is in the dialog.",
    );
  });

  it("names each add button as the list draws it: Add, and the method's name", () => {
    const buttons: Array<
      [string, { singularName?: string | null | undefined }]
    > = [
      ["SMS", new UserSMS()],
      ["Telegram", new UserTelegram()],
      ["Webhook", new UserWebhook()],
    ];

    for (const [name, model] of buttons) {
      expect({
        name,
        verb: component(name).includes('createVerb={"Add"}'),
      }).toEqual({ name, verb: true });
      expect(methods).toContain(`**Add ${model.singularName}**`);
    }

    // The others' buttons, should a page name them.
    expect(new UserEmail().singularName).toBe("Email for Notifications");
    expect(new UserCall().singularName).toBe("Phone Number for Calls");
    expect(new UserWhatsApp().singularName).toBe("WhatsApp Number");
  });

  it("verifies a call number that is verified for SMS without a code, both ways", () => {
    expect(component("Call")).toContain(
      "A number you have verified for SMS is verified for calls too, with no new code.",
    );

    const callService: string = readCommonSource(
      "Server/Services/UserCallService.ts",
    );

    expect(callService).toContain("isNumberVerifiedForSms");
    expect(callService).toContain("verifyNumbersProvenBySms");
    expect(methods).toContain(
      "Adding it under **Phone Numbers for Call Notifications** needs no code, and verifying an SMS number also verifies the call number you added for it.",
    );
  });

  it("links Telegram through the bot, with the dialog's own words", () => {
    const telegram: string = component("Telegram");

    for (const label of [
      'title: "Telegram Handle (optional)"',
      'title={"Verify Telegram Account"}',
      '"Open in Telegram"',
      "I've sent the message — check",
      'title: "Rotate Code"',
    ]) {
      expect({ label, found: telegram.includes(label) }).toEqual({
        label,
        found: true,
      });
    }

    expect(readCommonSource("Server/API/UserTelegramAPI.ts")).toContain(
      'startCommand: verificationCode ? `/start ${verificationCode}` : "",',
    );
    // Rotate Code is offered only on an account that is not verified yet.
    expect(telegram).toContain(
      'title: "Rotate Code",\n            buttonStyleType: ButtonStyleType.NORMAL,\n            icon: IconProp.Refresh,\n            isVisible: (item: UserTelegram): boolean => {\n              return !item["isVerified"];',
    );
    expect(methods).toContain(
      "**Rotate Code** makes a new code for an account that is not verified yet.",
    );
  });

  it("adds Slack, Microsoft Teams and Mattermost accounts verified, from an account linked to the workspace", () => {
    for (const [name, button, service] of [
      ["Slack", "Add Slack Account", "UserSlackService"],
      [
        "MicrosoftTeams",
        "Add Microsoft Teams Account",
        "UserMicrosoftTeamsService",
      ],
      ["Mattermost", "Add Mattermost Account", "UserMattermostService"],
    ] as Array<[string, string, string]>) {
      expect(component(name)).toContain(`title: "${button}"`);
      expect(component(name)).toContain('title: "Send Test Message"');
      expect(readCommonSource(`Server/Services/${service}.ts`)).toContain(
        "createBy.data.isVerified = true;",
      );
      expect(methods).toContain(`**${button}**`);
    }
  });

  it("registers phones and browsers for push, tests them, and shows their critical alert state", () => {
    const push: string = component("Push");

    for (const label of [
      'title: "Register Device"',
      'title: "Device Name"',
      'title: "Test Notification"',
      'title: "Critical Alerts"',
      'text="Not receiving notifications"',
    ]) {
      expect({ label, found: push.includes(label) }).toEqual({
        label,
        found: true,
      });
    }

    expect(methods).toContain(
      "Click **Register Device**, give it a **Device Name**, and allow notifications when the browser asks.",
    );
  });

  describe("webhooks", () => {
    const webhookComponent: string = component("Webhook");
    const sender: string = readPackageFile(
      "App/FeatureSet/Notification/Services/WebhookService.ts",
    );
    const ruleService: string = readCommonSource(
      "Server/Services/UserNotificationRuleService.ts",
    );

    it("asks for a name, an address and an optional signing secret, and sends a test event", () => {
      for (const field of [
        "Name",
        "Webhook URL",
        "Signing Secret (optional)",
      ]) {
        expect(webhookComponent).toContain(`title: "${field}"`);
        expect(methods).toContain(`**${field}**`);
      }

      expect(webhookComponent).toContain('title: "Send Test"');
      expect(readCommonSource("Server/API/UserWebhookAPI.ts")).toContain(
        'eventType: "test",',
      );
      expect(methods).toContain(
        "Your endpoint receives an event whose `eventType` is `test`.",
      );
    });

    it("posts JSON with the event in a header, signed with sha256= HMAC of the raw body, within 10 seconds, following no redirect", () => {
      expect(sender).toContain(`"${WEBHOOK_EVENT_HEADER}": message.eventType,`);
      expect(sender).toContain(
        `headers["${WEBHOOK_SIGNATURE_HEADER}"] = \`sha256=\${signature}\`;`,
      );
      expect(sender).toContain('.createHmac("sha256", message.secret)');
      expect(sender).toContain(".update(bodyString)");
      // Sent through SafeWebhookRequest, which never follows a redirect.
      expect(sender).toContain("await SafeWebhookRequest.send<JSONObject>(");
      expect(readCommonSource("Server/Utils/SafeWebhookRequest.ts")).toContain(
        "doNotFollowRedirects: true,",
      );
      // The timeout is Common's, shared with OneUptime's own alerts (#12789).
      expect(sender).toContain("timeout: WEBHOOK_REQUEST_TIMEOUT_MS,");
      expect(
        readCommonSource(
          "Server/Utils/Notification/WebhookRetryPolicy.ts",
        ).match(WEBHOOK_TIMEOUT)?.[1],
      ).toBe("10_000");

      expect(methods).toContain(
        "Answer with any `2xx` status within 10 seconds; redirects are not followed.",
      );
      expect(methods).toContain(
        `Every request carries \`${WEBHOOK_EVENT_HEADER}\`, the event type. With a signing secret, it also carries \`${WEBHOOK_SIGNATURE_HEADER}\`: \`sha256=\` followed by the HMAC-SHA256 of the raw body, in hex.`,
      );
    });

    it("lists the four event types a page is posted under, with the key its record is under", () => {
      for (const entry of WEBHOOK_EVENT_TYPES) {
        expect(ruleService).toContain(`eventType: "${entry.eventType}",`);
        expect(ruleService).toContain(`${entry.recordKey}: {`);
      }

      const rows: Array<Array<string>> = tableRows(
        methods.slice(methods.indexOf("| `eventType` |")),
      ).map((row: string): Array<string> => {
        return tableCells(row);
      });

      expect(
        rows.map((cells: Array<string>): Array<string> => {
          return [cells[0] as string, cells[2] as string];
        }),
      ).toEqual(
        WEBHOOK_EVENT_TYPES.map(
          (entry: { eventType: string; recordKey: string }): Array<string> => {
            return [`\`${entry.eventType}\``, `\`${entry.recordKey}\``];
          },
        ),
      );
    });

    it("shows a page with exactly the fields an incident's page carries", () => {
      const example: Record<string, unknown> = JSON.parse(
        codeBlocks(methods, "json")[0] as string,
      ) as Record<string, unknown>;
      const incidentPayload: string = functionSource(
        ruleService,
        'eventType: "on-call.incident.created",\n          entityKind: "incident",',
        "onCallPolicyEscalationRuleId:",
      );

      expect(example["eventType"]).toBe("on-call.incident.created");

      for (const key of Object.keys(example)) {
        if (key === "onCallPolicyEscalationRuleId") {
          continue;
        }

        expect({ key, sent: incidentPayload.includes(`${key}:`) }).toEqual({
          key,
          sent: true,
        });
      }

      for (const key of Object.keys(
        example["incident"] as Record<string, unknown>,
      )) {
        expect({ key, sent: incidentPayload.includes(`${key}:`) }).toEqual({
          key,
          sent: true,
        });
      }

      expect(Object.keys(example)).toEqual([
        "eventType",
        "timestamp",
        "projectId",
        "userId",
        "incident",
        "onCallPolicyId",
        "onCallPolicyEscalationRuleId",
      ]);
    });

    it("gives a signature check that accepts what OneUptime signs, and refuses anything else", () => {
      const code: string = codeBlocks(methods, "javascript")[0] as string;
      const sandbox: {
        Buffer: typeof Buffer;
        require: (name: string) => unknown;
        isFromOneUptime?: (
          rawBody: string,
          header: string | undefined,
          secret: string,
        ) => boolean;
      } = {
        Buffer: Buffer,
        require: (name: string): unknown => {
          expect(name).toBe("crypto");
          return crypto;
        },
      };

      vm.runInNewContext(
        `${code}\nthis.isFromOneUptime = isFromOneUptime;`,
        sandbox,
      );

      const check: (
        rawBody: string,
        header: string | undefined,
        secret: string,
      ) => boolean = sandbox.isFromOneUptime as (
        rawBody: string,
        header: string | undefined,
        secret: string,
      ) => boolean;
      const body: string = JSON.stringify(
        JSON.parse(codeBlocks(methods, "json")[0] as string),
      );
      // Signed exactly as WebhookService signs a request.
      const signed: string = `sha256=${crypto
        .createHmac("sha256", "s3cret")
        .update(body)
        .digest("hex")}`;

      expect(check(body, signed, "s3cret")).toBe(true);
      expect(check(body, signed, "another")).toBe(false);
      expect(check(`${body} `, signed, "s3cret")).toBe(false);
      expect(check(body, undefined, "s3cret")).toBe(false);
      expect(check(body, signed.toUpperCase(), "s3cret")).toBe(false);
    });

    it("adds a webhook's rules as it is created, and refuses private addresses unless the server allows them", () => {
      const service: string = readCommonSource(
        "Server/Services/UserWebhookService.ts",
      );

      expect(service).toContain(
        "Webhooks skip verification, so default on-call rules are seeded at create time.",
      );
      expect(service).toContain("allowPrivateNetworkTargets: true,");
      expect(methods).toContain(
        "A webhook needs no verification, so adding one adds its rules at once.",
      );
    });

    it("posts the updates switched on in Notification Settings to the same endpoint, with a summary", () => {
      const settingService: string = readCommonSource(
        "Server/Services/UserNotificationSettingService.ts",
      );
      const payload: string = settingService.slice(
        settingService.indexOf("const webhookPayload: JSONObject = {"),
        settingService.indexOf(
          "};",
          settingService.indexOf("const webhookPayload: JSONObject = {"),
        ),
      );

      expect(payload).toContain("eventType: data.eventType,");
      expect(payload).toContain('subject: data.emailEnvelope?.subject || "",');
      expect(payload).toContain('message: data.smsMessage?.message || "",');
      expect(methods).toContain(
        "The updates you turn on for Webhook in **Notification Settings** arrive at the same endpoint, with the setting's event in `eventType` and a short summary in `subject` and `message`.",
      );
    });
  });

  describe("the channels a project turns on", () => {
    it("are SMS, Phone Calls, WhatsApp and Telegram, each off in a new project", () => {
      expect(
        PROJECT_NOTIFICATION_CHANNELS.map(
          (definition: ProjectNotificationChannelDefinition): string => {
            return definition.title;
          },
        ),
      ).toEqual(["SMS", "Phone Calls", "WhatsApp", "Telegram"]);

      for (const definition of PROJECT_NOTIFICATION_CHANNELS) {
        const column: { defaultValue?: unknown } =
          new Project().getTableColumnMetadata(definition.column) as {
            defaultValue?: unknown;
          };

        expect({ column: definition.column, off: column.defaultValue }).toEqual(
          { column: definition.column, off: false },
        );
      }

      expect(methods).toContain(
        "**SMS**, **Phone Calls**, **WhatsApp** and **Telegram** start off in every new project",
      );
    });

    it("are turned on by a project owner, a Billing Admin or someone with Manage Billing, never a project admin", () => {
      expect([...PROJECT_NOTIFICATION_CHANNEL_UPDATE_PERMISSIONS]).toEqual([
        Permission.ProjectOwner,
        Permission.BillingAdmin,
        Permission.ManageProjectBilling,
      ]);
      expect(PROJECT_NOTIFICATION_CHANNEL_UPDATE_PERMISSIONS).not.toContain(
        Permission.ProjectAdmin,
      );
      expect(WHO_MAY_TURN_THEM_ON).toBe(
        "a Project Owner, a Billing Admin or someone with Manage Billing",
      );
      expect(PermissionHelper.getTitle(Permission.BillingAdmin)).toBe(
        "Billing Admin",
      );
      expect(PermissionHelper.getTitle(Permission.ManageProjectBilling)).toBe(
        "Manage Billing",
      );
      expect(ProjectNotificationChannelsCopy.cardTitle).toBe(
        "Notification Channels",
      );
      expect(
        sectionByTitle(projectSettingsMenu(), "Notifications").items,
      ).toEqual(
        expect.arrayContaining(["Notification Channels", "Notification Logs"]),
      );
      expect(methods).toContain(
        "A Project Owner, a **Billing Admin** or someone with **Manage Billing** turns it on, in the **Notification Channels** card on **Project Settings → Notifications → Notification Channels**. A Project Admin cannot.",
      );
    });
  });

  it("deletes a method's rules with it, and says so before it does", () => {
    const guard: string = component("NotificationMethod");

    expect(guard).toContain('title: "Delete",');
    expect(guard).toContain(
      "Deleting a notification method also deletes every notification rule that uses it.",
    );
    expect(methods).toContain(
      "Deleting a method deletes every on-call rule that uses it",
    );
  });
});

// ---- Personal on-call rules ---------------------------------------------------

describe("personal on-call rules", () => {
  const rules: string = english(PERSONAL_ON_CALL_RULES);
  const table: string = readDashboardSource(
    "Components/NotificationRule/OnCallRulesTable.tsx",
  );

  it("has a tab per kind, in order, each with cards for the severities that band it", () => {
    const rows: Array<Array<string>> = tableRows(
      section(rules, "## The four tabs"),
    ).map((row: string): Array<string> => {
      return tableCells(row);
    });

    expect(
      rows.map((cells: Array<string>): Array<string> => {
        return [boldNames(cells[0] || "")[0] || "", cells[2] as string];
      }),
    ).toEqual(
      ON_CALL_RULE_KIND_DEFINITIONS.map(
        (definition: OnCallRuleKindDefinition): Array<string> => {
          return [
            definition.tabName,
            definition.severityForeignKeyColumn === "incidentSeverityId"
              ? "Incident severities"
              : "Alert severities",
          ];
        },
      ),
    );
  });

  it("names the open tab in the address, with the bare address on Incidents", () => {
    expect(ON_CALL_RULE_KIND_QUERY_PARAM).toBe("type");
    expect(ON_CALL_RULES_PAGE_PATH).toBe("on-call-rules");
    expect(DEFAULT_ON_CALL_RULE_KIND).toBe(OnCallRuleKind.Incidents);
    expect(Object.values(MOVED_ON_CALL_RULES_PATHS)).toHaveLength(4);
    expect(rules).toContain(
      `\`/dashboard/{projectId}/user-settings/${ON_CALL_RULES_PAGE_PATH}?${ON_CALL_RULE_KIND_QUERY_PARAM}=${OnCallRuleKind.Alerts}\``,
    );
    expect(rules).toContain(
      `the other values are \`${OnCallRuleKind.IncidentEpisodes}\` and \`${OnCallRuleKind.AlertEpisodes}\``,
    );
  });

  it("offers the delays the rule form offers, in order", () => {
    const options: Array<string> = captures(
      readDashboardSource(
        "Components/NotificationRule/NotifyAfterMinutesDropdownOptions.ts",
      ),
      LABEL_OPTION,
    );

    expect(options).toEqual([
      "Immediately",
      "5 minutes",
      "10 minutes",
      "15 minutes",
      "30 minutes",
      "1 hour",
    ]);
    expect(rules).toContain(
      `Pick **Notify me after**: ${options
        .slice(0, -1)
        .map((option: string): string => {
          return `**${option}**`;
        })
        .join(", ")} or **${options[options.length - 1]}**.`,
    );
  });

  it("names the add button, the form's fields and the list's columns as the card draws them", () => {
    expect(new UserNotificationRule().singularName).toBe("Notification Rule");
    expect(table).toContain('createVerb={"Add"}');
    expect(rules).toContain("Click **Add Notification Rule**.");

    for (const title of [
      'title: "Notification Method",',
      'title: "Push notification",',
      'title: "Repeat until acknowledged",',
      'translator.translateTemplate("Notify me after")',
      'title: "Notify After",',
    ]) {
      expect({ title, found: table.includes(title) }).toEqual({
        title,
        found: true,
      });
    }

    // The list is in order of the delay.
    expect(table).toContain('sortBy="notifyAfterMinutes"');
    expect(table).toContain("sortOrder={SortOrder.Ascending}");
    expect(rules).toContain(
      "The card lists its rules in order of their delay, with **Notification Method** and **Notify After** for each one.",
    );
  });

  it("edits only the delay: the method is not offered when editing", () => {
    const methodField: string = table.slice(
      table.indexOf('overrideFieldKey: "notificationMethod"'),
      table.indexOf(
        "doNotShowWhenEditing: true",
        table.indexOf('overrideFieldKey: "notificationMethod"'),
      ),
    );

    expect(methodField).toContain('title: "Notification Method"');
    expect(rules).toContain(
      "- **Edit** on a rule's row changes its delay. To send a rule to another method, delete it and add a new one.",
    );
  });

  it("sounds a phone's push as a critical alert or standard, starting critical", () => {
    const level: string = readDashboardSource(
      "Components/NotificationRule/PushNotificationLevelControl.tsx",
    );

    expect(level).toContain('title: translationKey("Critical alert"),');
    expect(level).toContain('title: translationKey("Standard"),');
    expect(level).toContain(
      '"Rings even when the phone is on silent or in Do Not Disturb.",',
    );
    expect(level).toContain(
      '"Follows the phone\'s sound, silent and Do Not Disturb settings.",',
    );
    expect(
      (
        new UserNotificationRule().getTableColumnMetadata(
          "pushNotificationLevel",
        ) as { defaultValue?: unknown }
      ).defaultValue,
    ).toBe(PushNotificationLevel.Critical);

    const rows: Array<string> = tableRows(section(rules, "## Push rules"));

    expect(rowStartingWith(rows, "**Critical alert**")[1]).toContain(
      "Rings even when the phone is on silent or in Do Not Disturb",
    );
    expect(rowStartingWith(rows, "**Standard**")[1]).toBe(
      "Follows the phone's sound, silent and Do Not Disturb settings.",
    );
    expect(rowStartingWith(rows, "**Critical alert**")[1]).toContain(
      "A new phone rule starts here.",
    );
  });

  it("repeats a push at the intervals the form offers, up to 10 more times, not at all by default", () => {
    const repeat: string = readDashboardSource(
      "Components/NotificationRule/PushRepeatControl.tsx",
    );
    const labels: Array<string> = captures(
      repeat.slice(
        repeat.indexOf("PUSH_REPEAT_DROPDOWN_OPTIONS"),
        repeat.indexOf("];", repeat.indexOf("PUSH_REPEAT_DROPDOWN_OPTIONS")),
      ),
      LABEL_OPTION,
    );

    expect(labels).toEqual([
      "Don't repeat",
      ...REPEAT_EVERY_MINUTES_OPTIONS.map((minutes: number): string => {
        return minutes === 1 ? "Every minute" : `Every ${minutes} minutes`;
      }),
    ]);
    expect(MAX_NOTIFICATION_REPEATS).toBe(10);
    expect(NO_NOTIFICATION_REPEAT).toBe(0);
    expect(
      (
        new UserNotificationRule().getTableColumnMetadata(
          "repeatEveryMinutes",
        ) as { defaultValue?: unknown }
      ).defaultValue,
    ).toBe(NO_NOTIFICATION_REPEAT);

    expect(rules).toContain(
      `**${labels[0]}**, the default, or ${labels
        .slice(1, -1)
        .map((label: string): string => {
          return `**${label}**`;
        })
        .join(", ")} or **${labels[labels.length - 1]}**.`,
    );
    expect(rules).toContain(
      `It repeats up to ${MAX_NOTIFICATION_REPEATS} more times, and stops as soon as the incident, alert or episode is acknowledged.`,
    );
  });

  /*
   * A page that goes on after an acknowledgement - a page again, a page to
   * observers, a person's page, a policy started by hand - repeats its push
   * on too, until somebody it paged answers it or its record is resolved
   * (#7840): the page says so, by the worker's rule.
   */
  it("says a page that goes on after an acknowledgement repeats until somebody it paged answers it, as the worker sends it", () => {
    expectPushRepeatPastAcknowledgement({
      page: rules,
      stopsLine: `It repeats up to ${MAX_NOTIFICATION_REPEATS} more times, and stops as soon as the incident, alert or episode is acknowledged.`,
    });
  });

  it("asks a phone for its push sound, and any push device for its repeat", () => {
    expect(table).toContain("isMobilePushDeviceType(device.deviceType)");
    expect(rules).toContain(
      "For a phone, pick **Push notification**: **Critical alert** or **Standard**. For any push device, pick **Repeat until acknowledged**.",
    );
  });

  it("runs each rule once its delay has passed, every minute, and stops the rest when the page is acknowledged", () => {
    const pending: string = readPackageFile(
      "App/FeatureSet/Workers/Jobs/UserOnCallLog/ExecutePendingExecutions.ts",
    );

    expect(pending).toContain("EVERY_MINUTE");
    /*
     * The page's ending is written by the shared builder (dc9e9009f7a),
     * once for each kind of record a page can be about.
     */
    for (const record of [
      "incident",
      "alert",
      "alert episode",
      "incident episode",
    ]) {
      expect(pending).toContain(
        `getUserOnCallLogRecordAcknowledgedMessage("${record}")`,
      );
      expect(getUserOnCallLogRecordAcknowledgedMessage(record)).toBe(
        `Execution completed because ${record} is acknowledged.`,
      );
    }
    expect(rules).toContain(
      "Acknowledging the incident or alert, from any message or in OneUptime, stops every rule that has not fired yet.",
    );
  });

  it("lets the messages acknowledge: a link in most of them, and a key to press in a call", () => {
    const ruleService: string = readCommonSource(
      "Server/Services/UserNotificationRuleService.ts",
    );

    /*
     * Every page's call is built by one builder, which asks for 1
     * (Utils/Call/OnCallPageCall) - in English, and in the person's
     * language beside it (#11066), with their call translator
     * (Utils/Call/CallInLanguage).
     */
    expect(ruleService).toContain("data: buildOnCallPageCallData(input),");
    expect(ruleService).toContain(
      "return buildOnCallPageCallData(input, callTranslator);",
    );
    expect(ruleService).toContain(
      "const inLanguage: CallInLanguage | undefined = getCallInLanguage(",
    );
    expect(ON_CALL_PAGE_CALL_ACKNOWLEDGE_DIGIT).toBe("1");
    expect(ON_CALL_PAGE_CALL_PROMPT.startsWith("Press 1 to acknowledge")).toBe(
      true,
    );
    // A text's one link acknowledges the page (Utils/Sms/OnCallPageSms).
    expect(ON_CALL_PAGE_SMS_ACTION).toBe("Ack or escalate:");
    expect(ruleService).toContain(
      "link: await this.buildOnCallAcknowledgeShortUrl(",
    );
    // In the person's language (OnCallPageWords): English reads as it did.
    expect(ruleService).toContain(
      "${this.escapeTelegramHtml(getOnCallPageTapToAcknowledge(data.translator))}</a>",
    );
    expect(getOnCallPageTapToAcknowledge(getEnglishPageTranslator())).toBe(
      "Tap to acknowledge",
    );
    expect(ruleService).toContain(
      "[${getOnCallPageAcknowledge(data.translator)}](${data.ackUrl.toString()})",
    );
    expect(getOnCallPageAcknowledge(getEnglishPageTranslator())).toBe(
      "Acknowledge",
    );
    expect(ruleService).toContain(
      "acknowledge_url: acknowledgeUrl.toString(),",
    );
    expect(rules).toContain("and a call asks you to press 1.");
  });

  /*
   * "Can't take it? Escalate" (tasks oncall-page-pass-on and
   * escalate-incident-copy): the same messages escalate the page to the
   * policy's next level, and a call asks for 2. The page says so beside
   * acknowledging, and links to where the Escalation Rules page says what
   * escalating does.
   */
  it("lets the messages escalate a page: the same messages, and a key to press in a call", () => {
    const ruleService: string = readCommonSource(
      "Server/Services/UserNotificationRuleService.ts",
    );

    expect(ON_CALL_PAGE_CALL_PASS_ON_DIGIT).toBe("2");
    expect(ON_CALL_PAGE_CALL_PROMPT).toBe(
      `Press 1 to acknowledge, or ${ON_CALL_PAGE_CALL_PASS_ON_DIGIT} to escalate.`,
    );
    // Telegram's links, one place for every record a page is about.
    expect(ruleService).toContain(
      '`⬆️ <a href="${this.escapeTelegramHtml(data.passOnUrl.toString())}">${this.escapeTelegramHtml(getOnCallPageCantTakeItEscalate(data.translator))}</a>`',
    );
    expect(ruleService).toContain(
      "mdText`⬆️ [${getOnCallPageCantTakeItEscalate(data.translator)}](${data.passOnUrl.toString()})`",
    );
    // The same words as everywhere else says them, in English.
    expect(getOnCallPageCantTakeItEscalate(getEnglishPageTranslator())).toBe(
      CANT_TAKE_IT_ESCALATE,
    );
    expect(rules).toContain(
      `When you cannot take a page, the same messages let you escalate it, and a call asks you to press ${ON_CALL_PAGE_CALL_PASS_ON_DIGIT}: the policy pages its next level straight away, and you are not paged again for it. See [Escalating a page](/docs/on-call/escalation-rules#escalating-a-page).`,
    );
  });

  it("covers a new severity within minutes, with the choices already made on its tab, or the verified email", () => {
    const backfill: string = readPackageFile(
      "App/FeatureSet/Workers/Jobs/OnCallDutyPolicy/BackfillNotificationRulesForNewSeverities.ts",
    );

    expect(backfill).toContain("schedule: EVERY_FIVE_MINUTE");
    expect(backfill).toContain("mirroredRules");
    expect(backfill).toContain('methodColumn: "userEmailId",');
    expect(backfill).toContain("if (intent.hasOptOut) {");
    /*
     * The verified email at once - or as the project's default ladder sends
     * email, when it has one (#9444): at each of its email steps, or never.
     */
    expect(backfill).toContain(
      "await PagingLadderService.getProjectDefault(severity.projectId)",
    );
    expect(
      functionSource(
        backfill,
        "const getNewSeverityEmailWaits: GetNewSeverityEmailWaitsFunction",
        "type HasJoinedSinceSeverityFunction",
      ),
    ).toContain(
      "if (defaultSteps.length === 0) {\n    return [0];\n  }\n\n  return getPagingLadderDefaultStepsForChannel({\n    defaultSteps: defaultSteps,\n    channel: OnCallPageChannel.Email,\n  })",
    );
    expect(backfill).toContain(
      "for (const notifyAfterMinutes of data.emailWaits) {",
    );
    // A push rule sounds and repeats as the person's other cards do (#7452).
    expect(backfill).toContain("getPagingLadderStepsForNewCell");
    expect(backfill).toContain("rule.pushNotificationLevel =");
    expect(backfill).toContain(
      "rule.repeatEveryMinutes = getRepeatEveryMinutes(",
    );
    expect(rules).toContain(
      "A severity your project adds later gets rules within a few minutes, made from the choices you already made on that tab: the same methods, after the same delays, and a push that sounds and repeats the same way. If you had no rules on that tab, it gets your verified email, at once. When your project has a default ladder, your email follows it instead: see [The default ladder](#the-default-ladder).",
    );
  });

  it("starts your own ladder from the project's default, mapped as Readiness applies it, saved only by Save Changes (#9445)", () => {
    const words: string = readDashboardSource(
      "Components/NotificationRule/PagingLadder/PagingLadderWords.ts",
    );
    const editor: string = readDashboardSource(
      "Components/NotificationRule/PagingLadder/PagingLadderEditor.tsx",
    );

    expect(words).toContain(
      'start: translationKey("Start From the Project\'s Default"),',
    );
    // Beside Different for Some Severities, until the steps are the default's.
    expect(editor).toContain("title={PAGING_LADDER_DEFAULT_START_COPY.start}");
    expect(editor).toContain("title={PAGING_LADDER_COPY.differentForSome}");
    expect(editor).toContain(
      "const isStartOffered: boolean = Boolean(defaultStart) && !isDraftTheDefault;",
    );
    // It fills the draft; the ladder's own Save Changes saves it.
    expect(
      functionSource(
        editor,
        "const startFromDefault: () => void",
        // The next function: the save the bar and the leave question run.
        "const saveSteps: (keepDifferences: boolean)",
      ),
    ).not.toContain("onSave");
    expect(
      readDashboardSource("Components/NotificationRule/HowToReachMe.tsx"),
    ).toContain("getPagingLadderDefaultStart({");
    // The mapping Readiness's Apply Default Ladder saves.
    expect(
      functionSource(
        readCommonSource("Types/NotificationRule/PagingLadderDefault.ts"),
        "export const getPagingLadderDefaultStart",
        "export const isMissingRequiredPhoneMethod",
      ),
    ).toContain("getPagingLadderFromDefault({");
    expect(rules).toContain(
      "To follow it yourself, click **Start From the Project's Default**, beside **Different for Some Severities**. Your steps become the default's, with your own verified methods, or a number marked **Unverified** where your server allows it: a way that cannot reach you yet is left out and named, and you keep your own steps in its place. Nothing changes until you click **Save Changes**.",
    );
  });

  /*
   * A self-hosted server may page an SMS or call number an admin added
   * before its owner verifies it (#11265), and How to Reach Me then offers
   * it, marked Unverified (#12627). The page says so wherever it says a
   * step takes a verified method, and the words hold to the code: what a
   * page reaches is one predicate, off whenever billing is on (Cloud).
   */
  it("offers an SMS or call number an admin added before it is verified, marked Unverified, only where the server pages it (#12627)", () => {
    const flat: (source: string) => string = (source: string): string => {
      return source.replace(/\s+/g, " ");
    };
    const ladder: string = "Components/NotificationRule/PagingLadder/";
    const parts: string = flat(
      readDashboardSource(`${ladder}PagingLadderParts.tsx`),
    );
    const index: string = english(REACHING_YOU);

    // What a page reaches: verified, or admin-added with the server's switch on.
    expect(
      isPhoneNotificationMethodUsableForDelivery({
        isVerified: true,
        isAddedByAdmin: false,
        allowUnverifiedAdminPhoneNotifications: false,
      }),
    ).toBe(true);
    expect(
      isPhoneNotificationMethodUsableForDelivery({
        isVerified: false,
        isAddedByAdmin: true,
        allowUnverifiedAdminPhoneNotifications: true,
      }),
    ).toBe(true);
    expect(
      isPhoneNotificationMethodUsableForDelivery({
        isVerified: false,
        isAddedByAdmin: true,
        allowUnverifiedAdminPhoneNotifications: false,
      }),
    ).toBe(false);
    // A number its owner added waits for its code, switch or not.
    expect(
      isPhoneNotificationMethodUsableForDelivery({
        isVerified: false,
        isAddedByAdmin: false,
        allowUnverifiedAdminPhoneNotifications: true,
      }),
    ).toBe(false);
    // Added by admin: by anyone but the number's owner.
    expect(
      flat(
        readCommonSource(
          "Server/Services/UserNotificationMethodAdminService.ts",
        ),
      ),
    ).toContain(
      "model.isAddedByAdmin = !data.actorUserId || data.actorUserId.toString() !== data.userId.toString();",
    );
    // Never on Cloud: the switch reads off while billing is on.
    expect(
      flat(readCommonSource("Server/Services/GlobalConfigService.ts")),
    ).toContain(
      "public async getAllowUnverifiedAdminPhoneNotifications( isBillingEnabled: boolean = IsBillingEnabled, ): Promise<boolean> { if (isBillingEnabled) { return false; }",
    );

    // Every picker offers a method a page reaches, and nothing else.
    expect(
      flat(
        readDashboardSource(
          "Components/NotificationRule/NotificationMethodChoice.ts",
        ),
      ),
    ).toContain(
      "return method.isVerified || Boolean(method.isUsableUnverified);",
    );
    expect(
      flat(readDashboardSource(`${ladder}PagingLadderMethods.ts`)),
    ).toContain(
      "return data.choices.filter((choice: PagingMethodChoice): boolean => { if (!isPagedMethodChoice(choice)) { return false; }",
    );
    expect(
      flat(readDashboardSource("Components/NotificationRule/HowToReachMe.tsx")),
    ).toContain(
      "getPagingLadderDefaultStart({ defaultSteps: data.defaultSteps || [], methods: methods .filter((choice: PagingMethodChoice): boolean => { return isPagedMethodChoice(choice); })",
    );
    expect(flat(table)).toContain(
      "return Boolean( isPagedMethod(method) && method.methodId && getForeignKeyColumn(method.methodType), );",
    );
    // Phone for People on Call counts such a number, as Readiness does.
    expect(flat(readDashboardSource(`${ladder}AddWaysToReach.tsx`))).toContain(
      "PHONE_COLUMNS.includes(method.methodColumn) && isPagedMethodChoice(method)",
    );

    // Marked Unverified where it is picked and in its step, and in the dropdown.
    expect(parts).toContain(
      'export const UNVERIFIED: string = translationKey("Unverified");',
    );
    expect(parts).toContain(
      "tone={isPaged ? PillTone.Info : PillTone.Warning}",
    );
    expect(flat(table)).toContain(
      'const UNVERIFIED_BUT_PAGED_OPTION_DESCRIPTION: string = translationKey( "Added by admin · Active (Unverified)", );',
    );
    // A step the server would not send says why, in its step.
    expect(parts).toContain(
      'userSmsId: translationKey( "SMS not sent because this phone number is not verified.", ),',
    );
    expect(parts).toContain(
      'userCallId: translationKey( "Call not made because this phone number is not verified.", ),',
    );
    expect(
      flat(readDashboardSource(`${ladder}PagingLadderEditor.tsx`)),
    ).toContain("<UnverifiedMark choice={choice} isReasonShown={true} />");

    // No code goes to it when it is added, with the switch on.
    for (const service of ["UserSmsService", "UserCallService"]) {
      expect(flat(readCommonSource(`Server/Services/${service}.ts`))).toContain(
        "const skipMandatoryVerificationCode: boolean = Boolean(createdItem.isAddedByAdmin) && (await GlobalConfigService.getAllowUnverifiedAdminPhoneNotifications()); if (!skipMandatoryVerificationCode) {",
      );
    }

    expect(rules).toContain(
      "A number or an address still waiting for its code is listed under **Not verified yet**, with **Verify**. An SMS or call number an admin added for you can go on a step before you verify it, marked **Unverified**, where your server allows it: see [Rules for a teammate](#rules-for-a-teammate).",
    );
    expect(rules).toContain(
      "**Phone for People on Call**, beside it, asks everyone on call to have a verified SMS, phone call or WhatsApp number, or an SMS or call number marked **Unverified** where your server allows it.",
    );
    expect(rules).toContain(
      "In **Notification Method**, pick one of your verified methods; a method you have not verified is not offered, except an SMS or call number an admin added where your server allows it, which reads **Added by admin · Active (Unverified)** under its name.",
    );
    expect(rules).toContain(
      "They can also add an SMS or call number for someone, under **Notification Methods** beside it. Only its owner can verify it, but a self-hosted server's admin can let a page reach it before that: see [Verify team members' phone numbers](/docs/self-hosted/twilio-integration#5-verify-team-members-phone-numbers). The number can then go on a step without waiting, marked **Unverified** where it is picked and in its step, and once its owner verifies it, the mark goes and the steps that name it stay as they are. With that setting off, as it always is on OneUptime Cloud, a page reaches a number only once it is verified, and a step that still names an unverified one is marked **Unverified** too, with why it is not sent.",
    );
    // A step is a time and the methods that go out then, verified or not.
    expect(rules).toContain(
      "Each step is a time, such as at once or after 5 minutes, and the methods that go out together then.",
    );
    expect(rules).not.toContain(
      "and the verified methods that go out together then",
    );
    expect(index).toContain(
      "On a self-hosted server whose admin allows it, no code is sent to an SMS or call number they add, and it can page you before you verify it, marked **Unverified** in How to Reach Me: see [Rules for a teammate](/docs/notifications/on-call-rules#rules-for-a-teammate).",
    );
  });

  /*
   * Readiness, Apply Default Ladder and Ask AI's How to Reach Me read a
   * person's methods as a page reaches them, so where the server pages an
   * admin-added number before it is verified, each counts it as verified
   * (#11911, #12627). Their pages say "verified" throughout, and say so.
   */
  it("says Readiness, Apply Default Ladder and Ask AI count a number the server pages before it is verified (#12627)", () => {
    const flat: (source: string) => string = (source: string): string => {
      return source.replace(/\s+/g, " ");
    };
    const readiness: string = flat(
      readCommonSource("Server/Services/OnCallReadinessService.ts"),
    );
    const ladderService: string = flat(
      readCommonSource("Server/Services/PagingLadderService.ts"),
    );
    const applyStart: number = ladderService.indexOf(
      "public async applyDefaultLadder(",
    );
    const applyDefault: string = ladderService.slice(
      applyStart,
      ladderService.indexOf("@CaptureSpan()", applyStart),
    );

    // Readiness: verified, or a number a page reaches before it is verified.
    expect(readiness).toContain(
      "const verifiedMethods: Array<ReadinessMethod> = methods.filter( (method: ReadinessMethod): boolean => { return method.isVerified || Boolean(method.isUsableUnverified); }, );",
    );
    // No phone method reads the same list.
    expect(readiness).toContain(
      "isMissingRequiredPhoneMethod({ isRequired: inputs.projectSettings.isPhoneMethodRequired, verifiedChannels: verifiedMethods.map(",
    );

    // A ladder's methods: with the switch on, each phone row is asked what a page asks.
    expect(ladderService).toContain(
      "const isReadWhole: boolean = Boolean( table.isPagedUnverifiedWhenAdminAdded && allowUnverifiedAdminPhoneNotifications, );",
    );
    expect(ladderService).toContain(
      "isReadWhole && !isPhoneNotificationMethodUsableForDelivery({",
    );
    // Apply Default Ladder and Ask AI's ladder both take those methods.
    expect(applyStart).toBeGreaterThan(-1);
    expect(applyDefault).toContain(
      "this.getUsableMethods({ projectId: data.projectId, userId: data.targetUserId, })",
    );
    expect(
      flat(readCommonSource("Server/Utils/AI/Toolbox/SetupLadderTools.ts")),
    ).toContain(
      "PagingLadderService.getUsableMethods({ projectId: ctx.projectId, userId: userId, })",
    );

    expect(english("on-call/readiness")).toContain(
      "Where a self-hosted server pages an SMS or call number an admin added before it is verified, Readiness counts that number as a verified method, and so does **Apply Default Ladder**: see [Verify team members' phone numbers](/docs/self-hosted/twilio-integration#5-verify-team-members-phone-numbers).",
    );
    expect(english("ai/ask-ai")).toContain(
      "A way you haven't verified is left out, and the card says where to verify it. An SMS or call number an admin added for you counts as verified here where your server pages it before you verify it.",
    );
    // The same action, called from an MCP client.
    expect(english("ai/mcp-server")).toContain(
      "It replaces your How to Reach Me, and uses only the methods you have verified. An SMS or call number an admin added for you counts as verified here where your server pages it before you verify it",
    );
  });

  it("marks a step your server can't send right now, and says once who can set it up (#9446)", () => {
    const marks: string = readDashboardSource(
      "Components/NotificationRule/PagingLadder/StepsNotSentNow.tsx",
    );

    expect(marks).toContain('translationKey("Not sent right now")');
    // GET /project-can-send's three yes-or-noes, as Notification Methods reads them.
    expect(
      readDashboardSource("Components/NotificationRule/HowToReachMe.tsx"),
    ).toContain("useProjectCanSend()");
    expect(marks).toContain("SERVER_CANNOT_SEND_COPY");
    expect(rules).toContain(
      "When your server cannot send email, SMS or phone calls right now, a step of that kind is marked **Not sent right now**, and the page says once who can set it up.",
    );
  });

  it("emails a person whose rules someone else changed, and audits every change", () => {
    const ruleService: string = readCommonSource(
      "Server/Services/UserNotificationRuleService.ts",
    );

    expect(ruleService).toContain("private async reportAdministrativeChange(");
    expect(ruleService).toContain(
      "One audit entry per ROW, because that is what an investigator reconstructs",
    );
    expect(ruleService).toContain("at most one mail per PERSON");
    expect(rules).toContain(
      "When someone else adds, changes or deletes your rules, you get an email about it, and each change is in the project's audit log.",
    );
  });

  it("has no quiet hours to point at: neither a rule nor a setting has such a column", () => {
    for (const model of [
      "Models/DatabaseModels/UserNotificationRule.ts",
      "Models/DatabaseModels/UserNotificationSetting.ts",
    ]) {
      const source: string = readCommonSource(model);

      expect({ model, column: QUIET_COLUMN.test(source) }).toEqual({
        model,
        column: false,
      });
    }

    expect(rules).toContain("Your own rules have no quiet hours");
  });

  /*
   * What waits for working hours is an alert's or incident's on-call rule
   * (OnCallRuleWhenToPage), not a person's: the page points there, by the
   * answer the rule's form gives, and the rule models carry the setting.
   */
  it("points at the on-call rule that pages only during working hours, for everyone", () => {
    expect(rules).toContain(
      "To make a low-severity page wait for working hours for everyone, set the on-call rule that pages it to **Only during working hours**: see [On-call rules](/docs/alerts/settings#on-call-rules).",
    );
    // The answer the rule's form gives, as the page bolds it.
    expect(readDashboardSource("Utils/Form/EventRuleForm.ts")).toContain(
      '"Only during working hours"',
    );
    expect(
      readCommonSource(
        "Models/DatabaseModels/DatabaseBaseModel/OnCallRuleBaseModel.ts",
      ),
    ).toContain("public whenToPage?");
  });

  it("names the rules' own kinds as Common names them", () => {
    expect(
      ON_CALL_RULE_KIND_DEFINITIONS.map(
        (definition: OnCallRuleKindDefinition): NotificationRuleType => {
          return definition.ruleType;
        },
      ),
    ).toEqual([
      NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
      NotificationRuleType.ON_CALL_EXECUTED_INCIDENT_EPISODE,
      NotificationRuleType.ON_CALL_EXECUTED_ALERT,
      NotificationRuleType.ON_CALL_EXECUTED_ALERT_EPISODE,
    ]);
  });
});

// ---- Notification settings ----------------------------------------------------

interface SettingsSection {
  title: string;
  eventTypes: Array<string>;
}

describe("notification settings", () => {
  const settings: string = english(NOTIFICATION_SETTINGS);
  const page: string = readDashboardSource(
    "Pages/UserSettings/NotificationSettings.tsx",
  );
  const settingService: string = readCommonSource(
    "Server/Services/UserNotificationSettingService.ts",
  );

  // The event names of the page's EVENT_LIBRARY, by enum member name.
  function eventLabels(): Record<string, string> {
    const library: string = page.slice(
      page.indexOf("const EVENT_LIBRARY"),
      page.indexOf("interface SectionDef"),
    );
    const labels: Record<string, string> = {};

    for (const match of Array.from(library.matchAll(EVENT_ENTRY))) {
      labels[match[1] as string] = match[2] as string;
    }

    return labels;
  }

  // The cards of a tab: `const incidents: Array<SectionDef> = [...]`.
  function tabSections(constant: string): Array<SettingsSection> {
    const start: number = page.indexOf(`const ${constant}: Array<SectionDef>`);
    const block: string = page.slice(start, page.indexOf("];", start));

    return block
      .split("buildSection(")
      .slice(1)
      .map((part: string): SettingsSection => {
        return {
          title: captures(part, QUOTED_STRING)[0] as string,
          eventTypes: captures(part, EVENT_TYPE_NAME),
        };
      });
  }

  const TABS: Array<{ name: string; constant: string }> = [
    { name: "Incidents", constant: "incidents" },
    { name: "Alerts", constant: "alerts" },
    { name: "Monitoring", constant: "monitoring" },
    { name: "Status Pages", constant: "statusPages" },
    { name: "Scheduled Maintenance", constant: "scheduledMaintenance" },
    { name: "On-Call", constant: "onCall" },
    { name: "Security", constant: "security" },
  ];

  /*
   * The events a new member starts with, by enum member name: what
   * addDefaultNotificationSettingsForUser adds, all of it by email, and the
   * ones it adds with push too.
   */
  function defaults(): { email: Set<string>; push: Set<string> } {
    const entry: string = functionSource(
      settingService,
      "public async addDefaultNotificationSettingsForUser(",
      "public async addIncomingCallNotificationSettings(",
    );
    const helpers: Array<string> = captures(entry, ADD_HELPER_CALL);
    const email: Set<string> = new Set<string>();
    const push: Set<string> = new Set<string>();
    const visit: (name: string) => void = (name: string): void => {
      const start: number = settingService.search(
        new RegExp(`(?:public|private) async ${escapeRegExp(name)}\\(`),
      );
      const body: string = settingService.slice(
        start,
        settingService.indexOf("\n  }\n", start),
      );

      for (const call of body
        .split("addNotificationSettingIfNotExists(")
        .slice(1)) {
        const type: string | undefined = captures(call, EVENT_TYPE_NAME)[0];

        if (!type) {
          continue;
        }

        email.add(type);

        if (call.slice(0, call.indexOf(");")).includes("alertByPush: true")) {
          push.add(type);
        }
      }

      for (const nested of captures(body, ADD_HELPER_CALL)) {
        visit(nested);
      }
    };

    for (const helper of helpers) {
      visit(helper);
    }

    return { email, push };
  }

  it("has the tabs the page draws, in its order", () => {
    const tabs: string = page.slice(page.indexOf("<Tabs"));
    const enumTabNames: Array<string> = captures(
      tabs,
      NOTIFICATION_SETTINGS_TAB_NAME_PROPERTY,
    ).map((member: string): string => {
      const key: NotificationSettingsTab =
        NotificationSettingsTab[member as keyof typeof NotificationSettingsTab];

      return NOTIFICATION_SETTINGS_TAB_NAMES[key];
    });
    const renderedTabNames: Array<string> =
      enumTabNames.length > 0 ? enumTabNames : captures(tabs, NAME_PROPERTY);

    expect(renderedTabNames).toEqual(
      TABS.map((tab: { name: string }): string => {
        return tab.name;
      }),
    );
    expect(settings).toContain(
      `The tabs are ${TABS.slice(0, -1)
        .map((tab: { name: string }): string => {
          return `**${tab.name}**`;
        })
        .join(", ")} and **${TABS[TABS.length - 1]?.name}**.`,
    );
  });

  it("names its channels as the matrix's columns do, Slack, Microsoft Teams and Mattermost only when connected", () => {
    const channels: Array<string> = captures(
      page.slice(
        page.indexOf("const CHANNELS"),
        page.indexOf("];", page.indexOf("const CHANNELS")),
      ),
      LABEL_OPTION,
    );

    expect(channels).toEqual([
      "Email",
      "SMS",
      "Call",
      "Push",
      "WhatsApp",
      "Telegram",
      "Slack",
      "Microsoft Teams",
      "Mattermost",
      "Webhook",
      // A server's custom channels: a column only while one is on.
      "Custom Channels",
    ]);
    expect(page).toContain("workspaceType: WorkspaceType.Slack,");
    expect(page).toContain("workspaceType: WorkspaceType.MicrosoftTeams,");
    expect(page).toContain("workspaceType: WorkspaceType.Mattermost,");
    expect(page).toContain("isCustomChannels: true,");

    const columns: string =
      "Email, SMS, Call, Push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost and Webhook.";

    expect(settings).toContain(
      `${columns} Slack, Microsoft Teams and Mattermost are columns only when the project has connected them.`,
    );

    /*
     * Every column by the label the matrix draws, in its order: the page
     * names no column otherwise. The Microsoft Teams column was labelled
     * "Teams", a word most languages translate as teams of people.
     */
    let from: number = 0;

    for (const channel of channels) {
      if (channel === "Custom Channels") {
        continue;
      }

      const at: number = columns.indexOf(channel, from);

      expect({ channel, named: at >= 0 }).toEqual({ channel, named: true });
      from = at + channel.length;
    }

    /*
     * The custom channels' column is there only on a server whose admin
     * turned a custom channel on, so it is named, by its label, where custom
     * channels are.
     */
    expect(english("self-hosted/custom-notification-channels")).toContain(
      "**User Settings > Notification Settings**, which has a **Custom Channels** column while a channel is on.",
    );
  });

  it("sends to every verified method of a channel that is on, and nothing without a setting", () => {
    expect(settingService).toContain("// get all the emails of the user.");
    expect(settingService).toContain("isVerified: true,");
    expect(settingService).toContain(
      "since sendUserNotification no-ops when no row exists",
    );
    expect(settings).toContain(
      "A channel that is on sends to every verified method you have on it in this project, not just one.",
    );
  });

  /*
   * #8887: each cell is the shared switch, a card of several events opens on
   * All events, a channel that cannot reach you is no column but a link
   * under "Channels not set up yet", and a card says "Saved".
   */
  it("says how a switch is flipped, saved, and switched for a whole card, as the matrix draws it", () => {
    const matrix: string = readDashboardSource(
      "Components/NotificationSettings/NotificationMatrix.tsx",
    );
    const words: string = readDashboardSource(
      "Components/NotificationSettings/NotificationSettingsWords.ts",
    );

    expect(matrix).toContain(
      'import Toggle from "Common/UI/Components/Toggle/Toggle";',
    );
    expect(matrix).toContain("<SaveStatus");
    expect(words).toContain('allEvents: translationKey("All events"),');
    expect(words).toContain(
      'notSetUpChannels: translationKey("Channels not set up yet"),',
    );
    expect(words).toContain('setUp: translationKey("Set up"),');
    expect(settings).toContain(
      "Click a channel's switch to turn it on, and again to turn it off. A card's first row, **All events**, turns a channel on or off for every event of the card. Each change saves at once, and the card says **Saved**.",
    );
    expect(settings).toContain(
      "A channel you have not set up yet is not a column: it is listed under **Channels not set up yet**, above the tabs, as a link to set it up.",
    );
    expect(settings).toContain(
      "Its column says **Set up** under its name, and its switches can only be turned off.",
    );
    expect(settings).not.toContain("circle");
  });

  it("lists, tab by tab, the events a new member starts with, and the rest", () => {
    const labels: Record<string, string> = eventLabels();
    const { email, push } = defaults();
    const rows: Array<string> = tableRows(
      section(settings, "## What is on for a new member"),
    );

    for (const tab of TABS) {
      const cells: Array<string> = rowStartingWith(rows, `**${tab.name}**`);
      const events: Array<string> = tabSections(tab.constant).flatMap(
        (card: SettingsSection): Array<string> => {
          return card.eventTypes;
        },
      );
      const on: Array<string> = events
        .filter((type: string): boolean => {
          return email.has(type);
        })
        .map((type: string): string => {
          return labels[type] as string;
        });
      const off: Array<string> = events
        .filter((type: string): boolean => {
          return !email.has(type);
        })
        .map((type: string): string => {
          return labels[type] as string;
        });

      expect({
        tab: tab.name,
        on: [...boldNames(cells[1] || "")].sort(),
      }).toEqual({ tab: tab.name, on: [...on].sort() });
      expect({
        tab: tab.name,
        off: [...boldNames(cells[2] || "")].sort(),
      }).toEqual({ tab: tab.name, off: [...off].sort() });

      if (on.length === 0) {
        expect(cells[1]).toBe("None");
      }

      if (off.length === 0) {
        expect(cells[2]).toBe("None");
      }
    }

    /*
     * The two shift reminders, the six security case events (a step that
     * stopped holding since #10340), a hunt's finds, a public note waiting
     * for the person's approval, and a postmortem @mention (#12074) start on
     * by push too, and they alone.
     */
    const byPush: Array<string> = Array.from(push).map(
      (type: string): string => {
        return labels[type] as string;
      },
    );

    expect(byPush.sort()).toEqual(
      [
        "Mentioned in a postmortem",
        "Before my on-call shift starts",
        "My upcoming on-call shift is reassigned",
        "New security case",
        "Security case assigned to me",
        "Playbook step waiting for my approval",
        "Security case response target",
        "Security case task assigned to me",
        "Security case step stopped holding",
        "OneUptime AI handed a security case to people",
        "Hunt found security events",
        "Public note waiting for my approval",
      ].sort(),
    );
    expect(settings).toContain(
      "and by push too: **Mentioned in a postmortem**",
    );
    expect(settings).toContain(
      "and by push too: **Before my on-call shift starts**, **My upcoming on-call shift is reassigned**",
    );
    expect(settings).toContain(
      "| **Security** | **Added as data store owner**, and by push too: **New security case** (High and Critical cases), **Security case assigned to me**, **Playbook step waiting for my approval**, **Security case response target**, **Security case task assigned to me**, **Security case step stopped holding**, **OneUptime AI handed a security case to people**, **Hunt found security events** | None |",
    );
  });

  it("warns that a monitor's status changes are off for a new member", () => {
    const { email } = defaults();

    expect(email.has("SEND_MONITOR_STATUS_CHANGED_OWNER_NOTIFICATION")).toBe(
      false,
    );
    expect(
      eventLabels()["SEND_MONITOR_STATUS_CHANGED_OWNER_NOTIFICATION"],
    ).toBe("Monitor status changed");
    expect(settings).toContain(
      "> **Monitor status changed** starts off. To hear when a monitor you own goes down or comes back, switch it on, on the **Monitoring** tab.",
    );
  });

  it("puts each card on the tab the page says, under its title", () => {
    expect(
      tabSections("incidents").map((card: SettingsSection): string => {
        return card.title;
      }),
    ).toContain("Incident Episodes");
    expect(
      tabSections("onCall").map((card: SettingsSection): string => {
        return card.title;
      }),
    ).toEqual([
      "On-Call",
      "On-Call Policies and Schedules",
      "Incoming Call Policies",
    ]);
    expect(settings).toContain(
      "such as **Incident Episodes** on the **Incidents** tab.",
    );
    expect(settings).toContain(
      "- **Missed call**, on the **Incoming Call Policies** card,",
    );
  });

  /*
   * #9700: one switch for being made an owner of any service or piece of
   * infrastructure, on a card of its own; and the On-Call tab is about the
   * on-call records the person owns too, not only about their shifts.
   */
  it("says what the one switch for services and infrastructure covers, and that the On-Call tab is about owned records too", () => {
    const labels: Record<string, string> = eventLabels();

    expect(
      labels["SEND_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED_NOTIFICATION"],
    ).toBe("Added as service or infrastructure owner");
    expect(
      tabSections("monitoring").find((card: SettingsSection): boolean => {
        return card.title === "Services and Infrastructure";
      })?.eventTypes,
    ).toEqual([
      "SEND_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED_NOTIFICATION",
      "SEND_XCP_NG_API_TOKEN_EXPIRING_NOTIFICATION",
    ]);
    expect(settings).toContain(
      "**Added as service or infrastructure owner**, on the **Services and Infrastructure** card, is one switch for every service, RUM application, database, queue, host, cluster, cloud resource and other piece of infrastructure you are made an owner of.",
    );

    expect(
      tabSections("onCall").find((card: SettingsSection): boolean => {
        return card.title === "On-Call Policies and Schedules";
      })?.eventTypes,
    ).toEqual([
      "SEND_ON_CALL_POLICY_OWNER_ADDED_NOTIFICATION",
      "SEND_ON_CALL_SCHEDULE_OWNER_ADDED_NOTIFICATION",
    ]);
    expect(settings).toContain(
      "The **On-Call** tab is about you, and about the on-call records you own:",
    );
    expect(settings).toContain(
      `- **${labels["SEND_ON_CALL_POLICY_OWNER_ADDED_NOTIFICATION"]}**, **${labels["SEND_ON_CALL_SCHEDULE_OWNER_ADDED_NOTIFICATION"]}** and **${labels["SEND_INCOMING_CALL_POLICY_OWNER_ADDED_NOTIFICATION"]}** tell you when you are made an owner of one,`,
    );
  });

  /*
   * #9715: WhatsApp delivers only Meta-approved templates, and an update
   * with none has no WhatsApp switch: its card says WhatsApp is not
   * available, from the map the server sends by.
   */
  it("says WhatsApp is offered only for the updates it can send, as the matrix draws it", () => {
    const matrix: string = readDashboardSource(
      "Components/NotificationSettings/NotificationMatrix.tsx",
    );
    const words: string = readDashboardSource(
      "Components/NotificationSettings/NotificationSettingsWords.ts",
    );

    expect(matrix).toContain(
      'import { isNotificationChannelOfferedForEvent } from "Common/Types/WhatsApp/WhatsAppEventTemplates";',
    );
    expect(words).toContain('"{{channel}} is not available for these events."');
    expect(words).toContain('"{{channel}} is not available for this event."');
    expect(settings).toContain(
      "- WhatsApp delivers only messages Meta has approved, and OneUptime has them for updates about incidents, alerts, episodes, monitors, probes, AI agents, status pages, maintenance events and most on-call shifts. Other updates, such as an SLO's status, a missed call, a security case or being made an owner of a service, have no WhatsApp switch, and their card says WhatsApp is not available.",
    );
    expect(settings).toContain(
      ":::details There is no WhatsApp switch for an update",
    );
  });

  // #9758: a monitor group's and a Runner's new owners are told, each on its card.
  it("names the monitor group's and the Runner's owner switches, on the cards the page puts them on", () => {
    const labels: Record<string, string> = eventLabels();

    expect(labels["SEND_MONITOR_GROUP_OWNER_ADDED_NOTIFICATION"]).toBe(
      "Added as monitor group owner",
    );
    expect(labels["SEND_RUNNER_OWNER_ADDED_NOTIFICATION"]).toBe(
      "Added as Runner owner",
    );
    expect(
      tabSections("monitoring").find((card: SettingsSection): boolean => {
        return card.title === "Monitors";
      })?.eventTypes,
    ).toContain("SEND_MONITOR_GROUP_OWNER_ADDED_NOTIFICATION");
    expect(
      tabSections("monitoring").find((card: SettingsSection): boolean => {
        return card.title === "Dashboards & Automation";
      })?.eventTypes,
    ).toContain("SEND_RUNNER_OWNER_ADDED_NOTIFICATION");
    expect(settings).toContain(
      "**Added as monitor group owner**, on the **Monitors** card, and **Added as Runner owner**, on the **Dashboards & Automation** card, tell you when someone adds you as an owner of a monitor group or a Runner.",
    );
  });

  it("tells a record's owners, members of its owner teams included, or the project's owners when it has none, but tells only the person added that they were", () => {
    const jobs: string = path.join(PACKAGES_DIR, "App/FeatureSet/Workers/Jobs");

    /*
     * A job falls back on its own, or through planForOwnersOf, which reads
     * the project's owners for a record with none (#8509).
     */
    expect(
      readCommonSource(
        "Server/Utils/Notification/OwnerNotificationDeliveries.ts",
      ),
    ).toContain(
      "owners = await ProjectService.getOwners(data.notification.projectId);",
    );

    const fallsBack: (source: string) => boolean = (
      source: string,
    ): boolean => {
      return (
        source.includes("ProjectService.getOwners(") ||
        source.includes("OwnerNotificationDeliveries.planForOwnersOf(")
      );
    };

    for (const job of [
      "IncidentOwners/SendCreatedResourceNotification.ts",
      "AlertOwners/SendStateChangeNotification.ts",
      "MonitorOwners/SendStatusChangeNotification.ts",
      "ScheduledMaintenanceOwners/SendNotePostedNotification.ts",
      "StatusPageOwners/SendAnnouncementCreatedNotification.ts",
    ]) {
      expect({
        job,
        fallsBack: fallsBack(fs.readFileSync(path.join(jobs, job), "utf8")),
      }).toEqual({ job, fallsBack: true });
    }

    for (const job of [
      "IncidentOwners/SendOwnerAddedNotification.ts",
      "AlertOwners/SendOwnerAddedNotification.ts",
      "MonitorOwners/SendOwnerAddedNotification.ts",
    ]) {
      expect({
        job,
        fallsBack: fallsBack(fs.readFileSync(path.join(jobs, job), "utf8")),
      }).toEqual({ job, fallsBack: false });
    }

    expect(readCommonSource("Server/Services/AlertService.ts")).toContain(
      "AlertOwnerTeamService.findBy(",
    );
    expect(settings).toContain(
      "When a record has no owners, it goes to the Project Owners instead.",
    );
  });

  it("names the link every owner email ends with, in the email's own English words", () => {
    const footer: string = readPackageFile(
      "../rust/crates/ou-notifications/templates/Partials/UnsubscribeOwnerEmail.hbs",
    );

    for (const text of ENGLISH_TEXT[NOTIFICATION_SETTINGS] || []) {
      expect(footer).toContain(`>${text}</a>`);
      expect(settings).toContain(`"${text}"`);
    }

    expect(settingService).toContain("/user-settings/notification-settings");
  });

  it("points at Email Preferences' two cards for fewer emails", () => {
    const noise: string = readDashboardSource(
      "Components/EmailPreferences/EmailNoiseCard.tsx",
    );
    const rollup: string = readDashboardSource(
      "Components/EmailPreferences/EmailRollupCard.tsx",
    );

    expect(rollup).toContain('title="Email Rollup"');
    expect(noise).toContain('title="Fewer routine emails"');
    expect(noise).toContain('"Reduce routine emails"');
    expect(
      sectionByTitle(userSettingsMenu(), "Alerts & Notifications").items,
    ).toContain("Email Preferences");
    expect(settings).toContain(
      "- **Fewer routine emails** switches off, with **Reduce routine emails**,",
    );
  });

  it("sends shift reminders at the lead times picked under Notification Settings or Calendar Feed", () => {
    expect(page).toContain(
      '"Reminders ahead of a shift, at the lead times you pick below."',
    );
    expect(
      sectionByTitle(userSettingsMenu(), "Profile & Calendar").items,
    ).toEqual(["Calendar Feed", "Custom Fields"]);
    expect(settings).toContain(
      "**Before my on-call shift starts** sends reminders ahead of your shifts (1 day ahead by default), at the lead times you pick directly below it or on **User Settings → Profile & Calendar → Calendar Feed**",
    );
  });
});

// ---- The On-Call Logs a person reads ------------------------------------------

/*
 * Task fu-i18n-larger: a person's on-call pages are written in their own
 * language (User.language), on every channel whose words OneUptime writes
 * itself; WhatsApp stays English, and so does a call, unless the account
 * that places it speaks with one of OneUptime's voices (#11066). How
 * OneUptime Reaches You says which, and Your Account says where the
 * language is picked.
 */
describe("the language of your pages", () => {
  const ruleService: string = readCommonSource(
    "Server/Services/UserNotificationRuleService.ts",
  );
  const reachingYou: string = english(REACHING_YOU);
  const languageSection: string = section(
    reachingYou,
    "## The language of your pages",
  );

  it("reads the person's language once a delivery, and writes in it", () => {
    expect(ruleService).toContain(
      "await UserLanguage.getLanguage(notificationRuleItem.userId),",
    );
    expect(ruleService).toContain(
      "const translator: Translator = getServerTranslator(",
    );
    expect(languageSection).toContain(
      "Until you pick one, they are in English.",
    );
  });

  it("lists the channels in the person's language, a call's when its account has a voice, and keeps WhatsApp in English", () => {
    const rows: Array<string> = tableRows(languageSection);

    expect(rows).toEqual([
      "| Email, SMS, push notifications and Telegram | Your language |",
      "| Your own Slack, Microsoft Teams and Mattermost messages | Your language |",
      "| Phone calls | Your language, when the Twilio account that calls speaks with one of OneUptime's voices; otherwise English. See [What a phone call says](/docs/notifications/on-call-rules#what-a-phone-call-says) |",
      "| WhatsApp | English |",
    ]);

    // Email, SMS, push, Telegram, chat and call generators take the translator...
    for (const generator of [
      "generateEmailTemplateForIncidentCreated(",
      "generateSmsTemplateForIncidentCreated(",
      "generateTelegramBodyForIncidentCreated(",
      "generateWorkspaceMessageBlocksForIncidentCreated(",
      "generateCallTemplateForIncidentCreated(",
    ]) {
      const start: number = ruleService.indexOf(`public async ${generator}`);

      expect([generator, start >= 0]).toEqual([generator, true]);
      expect([
        generator,
        ruleService.slice(start, ruleService.indexOf("{", start)),
      ]).toEqual([generator, expect.stringContaining("translator")]);
    }

    // ...and WhatsApp's does not: its template is Meta's, in English.
    for (const generator of ["generateWhatsAppTemplateForIncidentCreated("]) {
      const start: number = ruleService.indexOf(`public async ${generator}`);

      expect([generator, start >= 0]).toEqual([generator, true]);
      expect([
        generator,
        ruleService.slice(start, ruleService.indexOf("): Promise<", start)),
      ]).toEqual([generator, expect.not.stringContaining("translator")]);
    }
  });

  it("names a default state as the person's language writes it, and leaves the team's words as written", () => {
    const german: string = getServerTranslator("de").translateText(
      "Critical Incident",
    ) as string;

    expect(german).not.toBe("Critical Incident");
    expect(languageSection).toContain(
      "such as Identified and Critical Incident",
    );
    expect(languageSection).toContain("What your team wrote reads as written");
  });

  it("points a reader whose pages are English to where the language is picked", () => {
    expect(reachingYou).toContain(
      ":::details My pages are in English, though the dashboard is not",
    );
    expect(reachingYou).toContain(
      "WhatsApp messages stay in English, and so do phone calls through a Twilio account that keeps its default voice.",
    );
    expect(reachingYou).toContain(
      "Pick it in the language menu at the bottom of any page, or under **Language** on **User Profile**.",
    );
    expect(
      readPackageFile(
        "App/FeatureSet/Dashboard/src/Pages/Global/UserProfile/Index.tsx",
      ),
    ).toContain('title: "Language",');
  });
});

describe("the On-Call Logs a page leaves", () => {
  it("lists every page with View Timeline and View Status Message", () => {
    const logs: string = readDashboardSource(
      "Pages/UserSettings/OnCallLogs.tsx",
    );

    expect(logs).toContain('viewButtonText={"View Timeline"}');
    expect(logs).toContain('title: "View Status Message",');
    expect(logs).toContain("UserNotificationExecutionStatus.Error");
    // Each as its notification log says it (#11416, #11525).
    expect(english(PERSONAL_ON_CALL_RULES)).toContain(
      "**View Timeline** shows every message it sent and what became of it, as its notification log says it: **Delivered** for an SMS its carrier delivered, **Read** for a WhatsApp message you opened, and **Calling** while a call still rings.",
    );
    expect(english(REACHING_YOU)).toContain(
      "For a row whose status is **Error**, **View Status Message** says why",
    );
  });
});

// ---- Every list a page names is the product's ---------------------------------

describe("the words the pages use for the product", () => {
  it("quote every Dashboard source they name verbatim, so a rename is caught", () => {
    // Spot checks that the strings asserted above still exist where they live.
    expect(
      quotedListConstant(
        readCommonSource("UI/Components/SideMenu/SideMenuSectionState.ts"),
        "SECTION_TITLES_COLLAPSED_BY_DEFAULT",
      ),
    ).toEqual(expect.arrayContaining(["On-Call Logs", "Workspace"]));
  });
});
