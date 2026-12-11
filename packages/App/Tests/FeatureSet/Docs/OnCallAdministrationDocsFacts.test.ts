import DocsNav, { NavGroup, NavLink } from "../../../FeatureSet/Docs/Utils/Nav";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import {
  NAV_TITLES_FROM_THE_DASHBOARD,
  NEW_ON_CALL_PAGES,
  ON_CALL_GROUP_PAGES,
  ON_CALL_NAV_GROUP,
  ON_CALL_NAV_SECTION,
  ON_CALL_OVERVIEW,
  ON_CALL_POLICIES,
  OnCallDocsPageEntry,
  READINESS_AND_REPORTS,
  ROLE_NAMES,
  USER_OVERRIDES,
} from "./OnCallAdministrationDocsPages";
import { readPage } from "./DocsContentSupport";
import {
  MenuSection,
  PACKAGES_DIR,
  developerSection,
  menuSections,
  readCommonSource,
  readDashboardSource,
  sectionByTitle,
  startsCollapsed,
  workspaceSection,
} from "./DocsDashboardMenus";
import { boldPaths } from "./DocsPageShape";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyCustomField from "Common/Models/DatabaseModels/OnCallDutyPolicyCustomField";
import OnCallDutyPolicyEscalationRule from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyExecutionLog from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import OnCallDutyPolicyOwnerTeam from "Common/Models/DatabaseModels/OnCallDutyPolicyOwnerTeam";
import OnCallDutyPolicyOwnerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyOwnerUser";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyTimeLog from "Common/Models/DatabaseModels/OnCallDutyPolicyTimeLog";
import OnCallDutyPolicyUserOverride from "Common/Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import DatabaseBaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import OnCallDutyPolicyStatus from "Common/Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import {
  OnCallPersonPageNotice,
  getOnCallPersonPageEmailMessageLine,
  getOnCallPersonPageLead,
} from "Common/Types/OnCallDutyPolicy/OnCallPersonPage";
import OnCallDutyExecutionLogTimelineStatus from "Common/Types/OnCallDutyPolicy/OnCalDutyExecutionLogTimelineStatus";
import {
  DEFAULT_ESCALATE_AFTER_IN_MINUTES,
  getDefaultEscalationRuleName,
} from "Common/Types/OnCallDutyPolicy/EscalationRuleDefaults";
import {
  ON_CALL_POLICY_REPEAT_TIMES_REFUSAL,
  getOnCallPolicyRepeatRefusal,
  getOnCallPolicyRepeatsAllowed,
} from "Common/Types/OnCallDutyPolicy/OnCallDutyPolicyRepeat";
import { isOnCallTestPage } from "Common/Types/OnCallDutyPolicy/OnCallTestPage";
import {
  OnCallAcknowledgePageRun,
  isOnCallPageAnsweredAsAPage,
  isOnCallPageEndedOnlyByAnAnswer,
} from "Common/Types/OnCallDutyPolicy/OnCallAcknowledgePage";
import {
  getOnCallPolicyStartedOnResolvedRecordMessage,
  isOnCallPolicyStartedByHand,
} from "Common/Types/OnCallDutyPolicy/OnCallPolicyStartedByHand";
import {
  OnCallPageCoverKind,
  getOnCallPageMergedLine,
  getOnCallPageMergedMessage,
  isOnCallPageACover,
  isOnCallPageMergeable,
} from "Common/Types/OnCallDutyPolicy/OnCallPageMerge";
import UserNotificationExecutionStatus from "Common/Types/UserNotification/UserNotificationExecutionStatus";
import { ON_CALL_DIRECT_PAGE_STATUSES_STILL_OUT } from "Common/Server/Services/OnCallDutyPolicyExecutionLogService";
import { isOnCallPageLineReached } from "Common/Types/OnCallDutyPolicy/OnCallEmptyLevel";
import UserNotificationEventType from "Common/Types/UserNotification/UserNotificationEventType";
import {
  DEFAULT_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES,
  MAX_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES,
  MIN_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES,
  ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN,
  getOnCallAcknowledgementTimeoutRefusal,
  getOnCallPageAgainPlace,
  hasOnCallPagesAgainLeft,
  isOnCallAcknowledgementTimeoutDue,
  isOnCallAcknowledgementTimeoutOn,
} from "Common/Types/OnCallDutyPolicy/OnCallAcknowledgementTimeout";
import { MORE_SETTINGS_SECTION_TITLE } from "Common/UI/Components/FoldedSection/FoldedSectionTitles";
import {
  ON_CALL_POLICY_ARCHIVED_EXECUTION_STOPPED_MESSAGE,
  ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE,
} from "Common/Types/OnCallDutyPolicy/OnCallDutyPolicyArchive";
import { AWAY_TIMELINE_MESSAGE_PREFIX } from "Common/Types/OnCallDutyPolicy/AwayTimelineMessage";
import {
  getOnCallPolicyRunRetryWaitInMinutes,
  ON_CALL_POLICY_RUN_MAX_TRIES,
  ON_CALL_POLICY_RUN_RETRY_LONGEST_WAIT_IN_MINUTES,
} from "Common/Types/OnCallDutyPolicy/OnCallPolicyRunRetry";
import UserOverrideUtil, {
  UserOverrideRecord,
} from "Common/Types/OnCallDutyPolicy/UserOverrideUtil";
import UserOverrideOverlap, {
  USER_OVERRIDE_OVERLAPS_LABEL,
  UserOverrideTimes,
  UserOverrideUseReason,
} from "Common/Types/OnCallDutyPolicy/UserOverrideOverlap";
import UserOverrideEdit, {
  USER_OVERRIDE_END_IN_PAST_REFUSAL,
  USER_OVERRIDE_END_NOW_NOT_STARTED_REFUSAL,
  USER_OVERRIDE_END_NOW_ROUTE,
  USER_OVERRIDE_ENDED_REFUSAL,
  USER_OVERRIDE_START_IN_PAST_REFUSAL,
  USER_OVERRIDE_STARTED_REFUSAL,
} from "Common/Types/OnCallDutyPolicy/UserOverrideEdit";
import OnCallRuleKind, {
  ON_CALL_RULE_KINDS,
} from "Common/Types/NotificationRule/OnCallRuleKind";
import TimeRange from "Common/Types/Time/TimeRange";
import Permission, { PermissionProps } from "Common/Types/Permission";
import { PermissionHelper } from "Common/Types/PermissionHelper";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import ModelImportExport from "Common/Utils/ModelImportExport";
import { EVERY_MINUTE, EVERY_WEEK } from "Common/Utils/CronTime";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Docs overhaul task 34: the On Call group's new pages - the overview, on-call
 * policies, user overrides, and readiness & reports - name a lot of the
 * product: the On-Call menu and a policy's own menu, the create form, the
 * list and its bulk actions, what runs a policy, the repeat settings, the
 * statuses a run moves through and where its logs are, archiving, roles and
 * plans, the API; the override form, its cards and which override wins; the
 * readiness statuses, columns, filters and reminders, the weekly email, and
 * the on-call time report. Markdown is not compiled, so nothing else notices
 * when the product moves on.
 *
 * These hold those facts to the source: Common's types and models imported,
 * the Dashboard's pages, the server's services and the workers read as text
 * (an App test must not import the Dashboard's React components, nor any
 * package but App and Common). A renamed menu entry, column, status, default
 * or limit fails here until the English pages follow - and
 * OnCallAdministrationDocsTranslations then carries the change into every
 * language.
 */

function english(page: string): string {
  return readPage("en", page);
}

// A file of any package, as text.
function readPackageFile(relative: string): string {
  return fs.readFileSync(path.join(PACKAGES_DIR, relative), "utf8");
}

// A file of the workers, as text.
function readWorkerSource(relative: string): string {
  return readPackageFile(path.join("App/FeatureSet/Workers/Jobs", relative));
}

const BOLD: RegExp = /\*\*([^*\n]+)\*\*/g;
const HEADING_LEVEL: RegExp = /^(#+) /;

// Every **bold** name in a piece of markdown, in order.
function boldNames(markdown: string): Array<string> {
  return Array.from(markdown.matchAll(BOLD)).map(
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
}

/*
 * The text of the section under `heading` ("## X"), up to the next heading of
 * its level or above. A heading the page lacks fails, naming it.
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

// The cells of a markdown table row, trimmed, without the empty outer ones.
function tableCells(row: string): Array<string> {
  return row
    .split("|")
    .slice(1, -1)
    .map((cell: string): string => {
      return cell.trim();
    });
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

// The first cell of each body row of the first table in a piece of markdown.
function firstColumn(markdown: string): Array<string> {
  return tableRows(markdown).map((row: string): string => {
    return tableCells(row)[0] || "";
  });
}

/*
 * A table of a menu's sections: its rows as sections, each the bold names of
 * its second cell before any ": " that says what they are for. A cell can say
 * what more than one page is for ("**Readiness**: who ..., and **Incoming
 * Call Policies**: a phone number ...", since Incoming Call Policies joined
 * Policies in #9216), so each ", " part of the cell is read up to its own ": ".
 */
function menuTable(markdown: string): Array<MenuSection> {
  return tableRows(markdown).map((row: string): MenuSection => {
    const cells: Array<string> = tableCells(row);
    const items: Array<string> = (cells[1] || "")
      .split(", ")
      .flatMap((part: string): Array<string> => {
        return boldNames(part.split(": ")[0] || "");
      });

    return {
      title: boldNames(cells[0] || "")[0] || "",
      items: items,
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

// The titles of a list of permissions, as a custom role's picker shows them.
function permissionTitles(permissions: Array<Permission>): Array<string> {
  return permissions.map((permission: Permission): string => {
    return PermissionHelper.getTitle(permission);
  });
}

// A table's permissions less the custom-role ones, as role names.
function roleTitles(
  permissions: Array<Permission>,
  customPermissions: Array<Permission>,
): Array<string> {
  return permissionTitles(
    permissions.filter((permission: Permission): boolean => {
      return !customPermissions.includes(permission);
    }),
  );
}

// "**A**, **B** and **C**": the names a sentence lists, as the pages write them.
function listed(names: Array<string>): string {
  const bold: Array<string> = names.map((name: string): string => {
    return `**${name}**`;
  });

  if (bold.length < 2) {
    return bold.join("");
  }

  return `${bold.slice(0, -1).join(", ")} and ${bold[bold.length - 1]}`;
}

// ---- The menus --------------------------------------------------------------

/*
 * The On-Call menu's sections, from where the menu lists them: the
 * "Timeline" link above them is the sub-item Execution Logs shows while a log
 * is open, not a section.
 */
const ON_CALL_DUTY_MENU_FILE: string = readDashboardSource(
  "Pages/OnCallDuty/SideMenu.tsx",
);
const ON_CALL_DUTY_MENU_SOURCE: string = ON_CALL_DUTY_MENU_FILE.slice(
  ON_CALL_DUTY_MENU_FILE.indexOf("const sections: SideMenuSectionProps[]"),
);

// A policy's own menu, from where the menu starts.
const POLICY_MENU_FILE: string = readDashboardSource(
  "Pages/OnCallDuty/OnCallDutyPolicy/SideMenu.tsx",
);
const POLICY_MENU_SOURCE: string = POLICY_MENU_FILE.slice(
  POLICY_MENU_FILE.indexOf("<SideMenu>"),
);

const CONNECT_ENTRY_TITLE: string = "Connect a workspace";

// The On-Call menu, with the sections it adds from elsewhere.
function onCallDutyMenu(): Array<MenuSection> {
  return menuSections(ON_CALL_DUTY_MENU_SOURCE, {
    "...(workspaceSection ?": workspaceSection(),
    "addDeveloperSideMenuSection(sections": developerSection(),
  });
}

// A policy's menu, with the Developer section where the menu adds it.
function policyMenu(): Array<MenuSection> {
  return menuSections(POLICY_MENU_SOURCE, {
    "{getDeveloperSideMenuSection(": developerSection(),
  });
}

// The titles of a menu's sections that start open.
function openSections(menu: Array<MenuSection>, source: string): Array<string> {
  return menu
    .map((menuSection: MenuSection): string => {
      return menuSection.title;
    })
    .filter((title: string): boolean => {
      return !startsCollapsed(source, title);
    });
}

// ---- Shared sources -----------------------------------------------------------

const READINESS_PAGE: string = readDashboardSource(
  "Pages/OnCallDuty/Readiness.tsx",
);
const READINESS_SERVICE: string = readCommonSource(
  "Server/Services/OnCallReadinessService.ts",
);
// The types the service answers in, the responder sources among them.
const READINESS_TYPES: string = readCommonSource(
  "Types/OnCallDutyPolicy/OnCallReadiness.ts",
);
const USER_OVERRIDE_FORM: string = readDashboardSource(
  "Components/OnCallPolicy/UserOverrides/UserOverrideForm.ts",
);
const USER_OVERRIDE_TABLE: string = readDashboardSource(
  "Components/OnCallPolicy/UserOverrides/UserOverrideTable.tsx",
);

// ---- The nav group --------------------------------------------------------------

describe("the On Call group in the docs", () => {
  it("opens with the overview, so /docs/on-call opens it, and lists the group page for page", () => {
    const group: NavGroup = navGroup(ON_CALL_NAV_GROUP);

    expect(group.section).toBe(ON_CALL_NAV_SECTION);
    expect(
      group.links.map((link: NavLink): Array<string> => {
        return [link.url, link.title];
      }),
    ).toEqual(
      ON_CALL_GROUP_PAGES.map((entry: OnCallDocsPageEntry): Array<string> => {
        return [`/docs/${entry.page}`, entry.navTitle];
      }),
    );
    expect(group.links[0]?.url).toBe(`/docs/${ON_CALL_OVERVIEW}`);
  });

  it("names the four new pages in every docs language", () => {
    for (const language of SUPPORTED_DOCS_LANGUAGE_CODES) {
      const locale: { navLinks: Record<string, string> } = JSON.parse(
        readPackageFile(`App/FeatureSet/Docs/Locales/${language}.json`),
      );

      for (const entry of NEW_ON_CALL_PAGES) {
        expect({
          language,
          link: entry.navTitle,
          title: typeof locale.navLinks[entry.navTitle],
        }).toEqual({ language, link: entry.navTitle, title: "string" });
      }
    }
  });

  it("titles the policies and overrides pages as the On-Call menu names the pages they document", () => {
    const entries: Array<string> = onCallDutyMenu().flatMap(
      (menuSection: MenuSection): Array<string> => {
        return menuSection.items;
      },
    );

    for (const title of NAV_TITLES_FROM_THE_DASHBOARD) {
      expect(entries).toContain(title);
    }
  });
});

// ---- The overview: where on-call lives -------------------------------------------

describe("the On-Call menu, as the overview draws it", () => {
  it("has a row per section of the menu, with its pages, in the menu's order", () => {
    const table: string = section(
      english(ON_CALL_OVERVIEW),
      "## Where on-call lives",
    );
    const menu: Array<MenuSection> = onCallDutyMenu().map(
      (menuSection: MenuSection): MenuSection => {
        // The page names the entry that connects a chat tool in prose.
        return {
          title: menuSection.title,
          items: menuSection.items.filter((item: string): boolean => {
            return item !== CONNECT_ENTRY_TITLE;
          }),
        };
      },
    );

    expect(menuTable(table)).toEqual(menu);
    expect(workspaceSection().items).toContain(CONNECT_ENTRY_TITLE);
    expect(table).toContain(
      `**Workspace** lists the chat tools the project has connected, or **${CONNECT_ENTRY_TITLE}** when it has none.`,
    );
  });

  it("says which sections start open, as the menu draws them", () => {
    const open: Array<string> = openSections(
      onCallDutyMenu(),
      ON_CALL_DUTY_MENU_SOURCE,
    );

    // Incoming Call Policies is in Policies: its own section went in #9216.
    expect(open).toEqual(["Policies", "Schedules"]);
    expect(english(ON_CALL_OVERVIEW)).toContain(
      `${listed(open)} are open; the other sections start folded, and a section opens by itself when you are on one of its pages.`,
    );
  });

  it("opens on On-Call Policies, at the address the overview gives", () => {
    const routeMap: string = readDashboardSource("Utils/RouteMap.ts");
    const navigation: string = readDashboardSource("Utils/NavigationItems.tsx");

    expect(routeMap).toContain(
      "[PageMap.ON_CALL_DUTY]: new Route(\n    `/dashboard/${RouteParams.ProjectID}/on-call-duty/policies`,",
    );
    expect(navigation).toContain("RouteMap[PageMap.ON_CALL_DUTY] as Route");
    expect(sectionByTitle(onCallDutyMenu(), "Policies").items[0]).toBe(
      "On-Call Policies",
    );
    expect(english(ON_CALL_OVERVIEW)).toContain(
      "It opens on **On-Call Policies**, at `/dashboard/{projectId}/on-call-duty/policies`, and its side menu holds the rest:",
    );
  });

  it("sends the bell's on-call item to My On-Call Policies, which says how you are on each policy", () => {
    const header: string = readDashboardSource("Components/Header/Header.tsx");
    const myPolicies: string = readDashboardSource(
      "Pages/Global/MyOnCallPolicies.tsx",
    );
    const onCallCase: string = header.slice(header.indexOf('case "oncall":'));

    expect(header).toContain('id: "oncall"');
    expect(onCallCase.slice(0, 200)).toContain("PageMap.MY_ON_CALL_POLICIES");
    expect(myPolicies).toContain('<Page title={"My On-Call Policies"}');
    // Named on it, through a team, or through a schedule.
    expect(myPolicies).toContain(
      'assignmentDetail: "You are directly assigned"',
    );
    expect(myPolicies).toContain("assignmentDetail: `Via team: ");
    expect(myPolicies).toContain("assignmentDetail: `Via schedule: ");
    expect(english(ON_CALL_OVERVIEW)).toContain(
      "Click it to open **My On-Call Policies**: every policy you are on call for, in all your projects, and whether you are named on it, in a team or on a schedule.",
    );
  });

  it("writes every path through On-Call as its menu has it", () => {
    const menu: Array<MenuSection> = onCallDutyMenu();
    const entries: Array<string> = menu.flatMap(
      (menuSection: MenuSection): Array<string> => {
        return menuSection.items;
      },
    );
    let checked: number = 0;

    for (const entry of NEW_ON_CALL_PAGES) {
      for (const segments of boldPaths(english(entry.page))) {
        if (segments[0] !== "On-Call") {
          continue;
        }

        checked++;

        if (segments.length === 2) {
          expect({
            path: segments,
            found: entries.includes(segments[1]!),
          }).toEqual({
            path: segments,
            found: true,
          });
          continue;
        }

        // On-Call → a section → one of its pages.
        expect({
          path: segments,
          found: sectionByTitle(menu, segments[1]!).items.includes(
            segments[2]!,
          ),
        }).toEqual({ path: segments, found: true });
      }
    }

    // Every page names a path through it; most more than one.
    expect(checked).toBeGreaterThanOrEqual(NEW_ON_CALL_PAGES.length * 2);
  });
});

// ---- The overview: how a page reaches someone -------------------------------------

describe("how a page reaches someone", () => {
  it("moves running policies on every minute", () => {
    for (const job of [
      "OnCallDutyPolicyExecutionLog/ExecutePendingExecutions.ts",
      "OnCallDutyPolicyExecutionLog/TimeoutStuckExecutions.ts",
    ]) {
      expect(readWorkerSource(job)).toMatch(/schedule:[^,]*EVERY_MINUTE,/);
    }

    expect(EVERY_MINUTE).toBe("* * * * *");
    expect(english(ON_CALL_OVERVIEW)).toContain(
      "OneUptime moves running policies on every minute",
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "OneUptime moves running policies on once a minute",
    );
  });

  it("gives a policy's first level the name and the wait the pages give", () => {
    expect(getDefaultEscalationRuleName(1)).toBe("Level 1");
    expect(DEFAULT_ESCALATE_AFTER_IN_MINUTES).toBe(30);
    expect(english(ON_CALL_OVERVIEW)).toContain(
      `It becomes the policy's first escalation rule, **Level 1**, which waits ${DEFAULT_ESCALATE_AFTER_IN_MINUTES} minutes for an acknowledgement.`,
    );
  });

  it("names the plans each piece needs on OneUptime Cloud", () => {
    // On every plan.
    for (const model of [
      new OnCallDutyPolicy(),
      new OnCallDutyPolicyEscalationRule(),
    ] as Array<DatabaseBaseModel>) {
      expect({
        table: model.tableName,
        plan: model.createBillingPlan || null,
      }).toEqual({
        table: model.tableName,
        plan: null,
      });
    }

    // Growth: schedules, overrides, execution logs and the time report.
    for (const model of [
      new OnCallDutyPolicySchedule(),
      new OnCallDutyPolicyUserOverride(),
      new OnCallDutyPolicyExecutionLog(),
      new OnCallDutyPolicyTimeLog(),
    ] as Array<DatabaseBaseModel>) {
      expect({ table: model.tableName, plan: model.createBillingPlan }).toEqual(
        {
          table: model.tableName,
          plan: PlanType.Growth,
        },
      );
    }

    expect(english(ON_CALL_OVERVIEW)).toContain(
      "> On OneUptime Cloud, on-call policies and escalation rules are on every plan. On-call schedules, user overrides, execution logs and the on-call time report need the **Growth** plan.",
    );
  });
});

// ---- Creating a policy -----------------------------------------------------------

describe("creating a policy", () => {
  const createForm: string = readDashboardSource(
    "Components/OnCallPolicy/OnCallPolicyCreateForm.ts",
  );

  it("asks for a name and who gets paged first, and folds the description and labels under More fields", () => {
    const fieldTitles: Array<string> = Array.from(
      createForm.matchAll(/title:\s*"([^"]+)"/g),
    ).map((match: RegExpMatchArray): string => {
      return match[1] as string;
    });

    expect(fieldTitles).toEqual([
      "Name",
      "Who gets paged first?",
      "Description",
    ]);
    // Description and labels are both in the folded section.
    expect(createForm).toContain("collapsibleSection: advanced,\n    },");
    expect(createForm).toContain(
      "getLabelsFormField<OnCallDutyPolicy>({\n      collapsibleSection: advanced,",
    );
    expect(
      readCommonSource("UI/Components/FoldedSection/FoldedSectionTitles.ts"),
    ).toContain(
      'MORE_FIELDS_SECTION_TITLE: string = translationKey("More fields")',
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "**Description** and **Labels** wait under **More fields**.",
    );
  });

  it("asks who gets paged first only of people who may add escalation rules", () => {
    expect(createForm).toContain("required: false,");
    expect(createForm).toContain("return options.canAddEscalationRules();");
    expect(english(ON_CALL_POLICIES)).toContain(
      "**Who gets paged first?** is optional, and asked only of people who may add escalation rules: left empty, the policy pages nobody until it has a rule.",
    );
  });

  it("picks the first responders with Add responder, and adds them as Level 1 with the default wait", () => {
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/EscalationRule/EscalationRuleForm.ts",
      ),
    ).toContain('translationKey("Add responder")');
    expect(
      readCommonSource("Server/Services/OnCallDutyPolicyService.ts"),
    ).toContain(
      "rule.escalateAfterInMinutes = DEFAULT_ESCALATE_AFTER_IN_MINUTES;",
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "3. Under **Who gets paged first?**, click **Add responder** and pick the on-call schedules, teams and people to page first.",
    );
  });

  it("opens a new policy on its Escalation Rules page", () => {
    const list: string = readDashboardSource(
      "Pages/OnCallDuty/OnCallDutyPolicies.tsx",
    );
    const onCreate: string = list.slice(list.indexOf("onCreateSuccess"));

    expect(onCreate.slice(0, 900)).toContain(
      "PageMap.ON_CALL_DUTY_POLICY_VIEW_ESCALATION",
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "4. Click **Create On-Call Policy**. The policy opens on its **Escalation Rules** page, with **Level 1** in place.",
    );
  });

  it("names the create button after the policy's singular name", () => {
    expect(new OnCallDutyPolicy().singularName).toBe("On-Call Policy");
    expect(
      readCommonSource("UI/Components/ModelTable/BaseModelTable.tsx"),
    ).toContain('Create: translationKey("Create {{itemName}}")');
  });

  it("names the list, its columns, its bulk actions and JSON import as the Dashboard does", () => {
    const list: string = readDashboardSource(
      "Pages/OnCallDuty/OnCallDutyPolicies.tsx",
    );
    const modelTable: string = readCommonSource(
      "UI/Components/ModelTable/ModelTable.tsx",
    );
    const columns: string = list.slice(list.indexOf("columns={["));
    const columnTitles: Array<string> = Array.from(
      columns.matchAll(/title:\s*"([^"]+)"/g),
    ).map((match: RegExpMatchArray): string => {
      return match[1] as string;
    });

    expect(list).toContain('title: "On-Call Policies"');
    /*
     * The Name column comes first, from the hook that marks a policy that
     * shares its name with another (#9746, Components/SharedName).
     */
    expect(columns.indexOf("sharedNames.nameColumn,")).toBeGreaterThan(0);
    expect(
      readDashboardSource("Components/SharedName/UseSharedNames.tsx"),
    ).toContain('title: "Name",');
    expect(columnTitles).toEqual(["Description", "Labels", "Owners"]);
    expect(list).toContain(
      "...labelBulkActions,\n            ...ownerBulkActions,\n            ...archiveBulkActions,",
    );
    expect(list).toContain("enableJsonImportExport={true}");
    expect(modelTable).toContain('title: "Export JSON"');
    expect(modelTable).toContain('title: "Import JSON"');

    for (const [file, titles] of [
      ["BulkLabelActions.tsx", ["Add Labels", "Remove Labels"]],
      ["BulkOwnerActions.tsx", ["Add Owner", "Remove Owner"]],
      ["BulkArchiveActions.tsx", ["Archive"]],
    ] as Array<[string, Array<string>]>) {
      const source: string = readCommonSource(
        `UI/Components/BulkUpdate/${file}`,
      );

      for (const title of titles) {
        expect(source).toContain(`title: "${title}"`);
      }
    }

    expect(english(ON_CALL_POLICIES)).toContain(
      "The **On-Call Policies** list shows each policy's **Name**, **Paged First**, **Description**, **Labels** and **Owners**. **Paged First** is who the policy's first escalation rule pages: its schedules, each with who is on call in it now, its teams and its people, or **No escalation rules** or **No responders** where it pages nobody. Select policies to **Add Labels**, **Remove Labels**, **Add Owner**, **Remove Owner**, **Archive**, **Export JSON** or delete them. **Import JSON** creates policies from an export",
    );
  });

  it("exports a policy's own settings, not its escalation rules or owners", () => {
    const exported: Array<string> =
      ModelImportExport.getImportExportableColumnNames(OnCallDutyPolicy);

    expect(exported).toEqual(
      expect.arrayContaining([
        "name",
        "description",
        "repeatPolicyIfNoOneAcknowledges",
        "repeatPolicyIfNoOneAcknowledgesNoOfTimes",
      ]),
    );

    for (const column of exported) {
      expect(column.toLowerCase()).not.toContain("escalation");
      expect(column.toLowerCase()).not.toContain("owner");
    }

    expect(english(ON_CALL_POLICIES)).toContain(
      "an export holds a policy's own settings, not its escalation rules or owners.",
    );
  });
});

// ---- What runs a policy -----------------------------------------------------------

describe("what runs a policy", () => {
  it("has the On-Call Policy field when an incident or alert is created, on incident templates, and the On-Call fold on a monitor's criteria", () => {
    for (const file of [
      "Pages/Incidents/Create.tsx",
      "Pages/Alerts/Create.tsx",
      "Pages/Incidents/Settings/IncidentTemplates.tsx",
    ]) {
      expect({
        file,
        field: readDashboardSource(file).includes('title: "On-Call Policy"'),
      }).toEqual({
        file,
        field: true,
      });
    }

    for (const file of [
      "Components/Form/Monitor/MonitorCriteriaIncidentForm.tsx",
      "Components/Form/Monitor/MonitorCriteriaAlertForm.tsx",
    ]) {
      expect({
        file,
        fold: readDashboardSource(file).includes('title="On-Call"'),
      }).toEqual({
        file,
        fold: true,
      });
    }

    expect(english(ON_CALL_POLICIES)).toContain(
      "| The record itself | The **On-Call Policy** field when an incident or alert is created, an incident template, or the **On-Call** fold of a monitor's criteria |",
    );
  });

  it("names Execute On-Call Policy in a feed's Actions menu and on chat messages", () => {
    expect(
      readCommonSource("UI/Components/Feed/FeedActionsMenu.tsx"),
    ).toContain('translator.translateText("Actions")');

    for (const feed of [
      "Components/Incident/IncidentFeed.tsx",
      "Components/Alert/AlertFeed.tsx",
      "Components/IncidentEpisode/IncidentEpisodeFeed.tsx",
      "Components/AlertEpisode/AlertEpisodeFeed.tsx",
    ]) {
      expect({
        feed,
        action: readDashboardSource(feed).includes("Execute On-Call Policy"),
      }).toEqual({
        feed,
        action: true,
      });
    }

    expect(
      readCommonSource(
        "Server/Utils/Workspace/MicrosoftTeams/Actions/Incident.ts",
      ),
    ).toContain('text: "Execute On-Call Policy"');
    /*
     * An alert's and an episode's message carry it; an incident's pages a
     * policy from its menu's Page Someone (WorkspaceIncidentActions).
     */
    for (const message of [
      "Server/Utils/Workspace/Slack/Messages/Alert.ts",
      "Server/Utils/Workspace/Slack/Messages/AlertEpisode.ts",
      "Server/Utils/Workspace/Slack/Messages/IncidentEpisode.ts",
    ]) {
      expect(readCommonSource(message)).toContain(
        'title: "📞 Execute On-Call Policy"',
      );
    }
    expect(english(ON_CALL_POLICIES)).toContain(
      "| By hand | **Execute On-Call Policy**, in the **Actions** menu of a feed, or on a Slack or Microsoft Teams message |",
    );
  });

  it("names the chat command and the workflow step that page a policy", () => {
    expect(
      readCommonSource("Server/Utils/Workspace/WorkspaceCommands.ts"),
    ).toContain('Page = "page"');
    expect(readCommonSource("Types/Workflow/Components/OnCall.ts")).toContain(
      'title: translationKey("Page an On-Call Policy"),',
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "| Chat and workflows | `/oneuptime page` in Slack or Microsoft Teams, and a workflow's **Page an On-Call Policy** step |",
    );
  });

  it("adds the policies of every incident and alert on-call rule that matches", () => {
    for (const [menuFile, root] of [
      ["Pages/Incidents/SideMenu.tsx", "Incidents"],
      ["Pages/Alerts/SideMenu.tsx", "Alerts"],
    ] as Array<[string, string]>) {
      const rules: MenuSection = sectionByTitle(
        menuSections(readDashboardSource(menuFile)),
        "Rules",
      );

      expect({
        root,
        onCallRules: rules.items.includes("On-Call Rules"),
      }).toEqual({
        root,
        onCallRules: true,
      });
    }

    expect(readCommonSource("Server/Services/IncidentService.ts")).toContain(
      "await IncidentOnCallRuleEngineService.applyRulesToIncident(",
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "| On-call rules | **Incidents → Rules → On-Call Rules** and **Alerts → Rules → On-Call Rules** add the policies of every rule that matches |",
    );
  });
});

// ---- A policy's pages --------------------------------------------------------------

describe("a policy's pages", () => {
  it("has a row per section of the policy's menu, with its pages, in the menu's order", () => {
    expect(
      menuTable(section(english(ON_CALL_POLICIES), "## A policy's pages")),
    ).toEqual(policyMenu());
  });

  it("says only Basic starts open", () => {
    expect(openSections(policyMenu(), POLICY_MENU_SOURCE)).toEqual(["Basic"]);
    expect(english(ON_CALL_POLICIES)).toContain(
      "**Basic** is open; the other sections start folded until you click them.",
    );
  });

  it("names the overview's cards in the order it shows them", () => {
    const overview: string = readDashboardSource(
      "Pages/OnCallDuty/OnCallDutyPolicy/Index.tsx",
    );
    const order: Array<number> = [
      overview.indexOf('data-testid="on-call-policy-hero"'),
      overview.indexOf("<OnCallPolicySummary"),
      overview.indexOf("<ResponderReadinessCard"),
      overview.indexOf("<OnCallDutyPolicyFeedElement"),
    ];

    expect(
      order.every((index: number): boolean => {
        return index >= 0;
      }),
    ).toBe(true);
    expect(
      [...order].sort((a: number, b: number): number => {
        return a - b;
      }),
    ).toEqual(order);
    expect(
      readDashboardSource("Components/OnCallPolicy/OnCallPolicySummary.tsx"),
    ).toContain('translator.translateText("Policy at a glance")');
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/Readiness/ResponderReadinessCard.tsx",
      ),
    ).toContain('translator.translateText("Responder readiness")');
    expect(
      readDashboardSource("Components/OnCallPolicy/OnCallDutyPolicyFeed.tsx"),
    ).toContain('title={"On-Call Policy Feed"}');
    expect(english(ON_CALL_POLICIES)).toContain(
      "- **Overview** shows the **On-Call Policy Details**, then **Policy at a glance**:",
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "**Responder readiness** says whether everyone it can page can be reached now, and **On-Call Policy Feed** lists what changed",
    );
  });

  it("emails the policy's owners about a page it could not route, and the project's owners when it has none", () => {
    const alerting: string = readCommonSource(
      "Server/Services/OnCallNotificationAlertingService.ts",
    );
    const owners: string = alerting.slice(
      alerting.indexOf("const policyOwners: Array<User>"),
    );

    expect(owners).toContain("if (policyOwners.length > 0) {");
    expect(owners.slice(0, 2500)).toContain("await ProjectService.getOwners(");
    expect(english(ON_CALL_POLICIES)).toContain(
      "When a page it sends finds no rule for someone, or cannot be delivered, they are emailed; a policy with no owners emails the Project Owners instead.",
    );
  });

  it("splits the notification logs into a tab per channel", () => {
    const tabs: string = readDashboardSource(
      "Components/NotificationLogs/NotificationLogsTabs.tsx",
    );
    /*
     * The tabs take their names from one list, which a link to a tab reads
     * too (?tab=sms, #7374): a tab for each channel of NotificationLogsTab,
     * named by NOTIFICATION_LOGS_TAB_NAMES.
     */
    const tabQuery: string = readDashboardSource(
      "Components/NotificationLogs/NotificationLogsTabQuery.ts",
    );
    const channelEnum: string = tabQuery.slice(
      tabQuery.indexOf("export enum NotificationLogsTab {"),
    );
    const channels: Array<string> = Array.from(
      channelEnum
        .slice(0, channelEnum.indexOf("}"))
        .matchAll(/^\s+([A-Za-z]+) = "[a-z]+",$/gm),
    ).map((match: RegExpMatchArray): string => {
      return match[1] as string;
    });

    expect(
      readDashboardSource(
        "Pages/OnCallDuty/OnCallDutyPolicy/NotificationLogs.tsx",
      ),
    ).toContain("<NotificationLogsTabs");

    expect(channels).toEqual(
      expect.arrayContaining(["Email", "SMS", "Call", "Push"]),
    );

    for (const channel of channels) {
      expect(tabs).toContain(
        `name: NOTIFICATION_LOGS_TAB_NAMES[NotificationLogsTab.${channel}],`,
      );
    }

    /*
     * A phone call and a push notification, by keys of their own (#11418),
     * each marked a key so npm run i18n:extract finds it in the map.
     */
    for (const [channel, name] of Object.entries({
      Email: "Email",
      SMS: "SMS",
      Call: "Call (phone call)",
      Push: "Push (push notification)",
    })) {
      expect(tabQuery).toContain(
        `[NotificationLogsTab.${channel}]: translationKey("${name}"),`,
      );
    }

    expect(english(ON_CALL_POLICIES)).toContain(
      "- **Notification Logs** lists every message the policy sent, with a tab per channel.",
    );
  });

  it("puts Export On-Call Policy and the archive card on Settings", () => {
    const settings: string = readDashboardSource(
      "Pages/OnCallDuty/OnCallDutyPolicy/Settings.tsx",
    );

    expect(settings).toContain(
      "<ExportModelCard modelId={modelId} modelType={OnCallDutyPolicy} />",
    );
    expect(settings).toContain("<ArchiveResourceCard<OnCallDutyPolicy>");
    expect(
      readCommonSource("UI/Components/ImportExport/ExportModelCard.tsx"),
    ).toContain('template: "Export {{itemName}}"');
    expect(english(ON_CALL_POLICIES)).toContain(
      "- **Settings** has **Export On-Call Policy** and the card that archives the policy.",
    );
  });
});

// ---- Repeating a policy -------------------------------------------------------------

describe("repeating a policy", () => {
  const repeatCard: string = readDashboardSource(
    "Components/OnCallPolicy/RepeatPolicy.tsx",
  );
  const choiceCard: string = readDashboardSource(
    "Components/OnCallPolicy/RepeatChoice/RepeatChoiceCard.tsx",
  );
  const choices: string = readDashboardSource(
    "Components/OnCallPolicy/RepeatChoice/RepeatChoice.ts",
  );
  // The on-call policy's words: from its config to the incoming call policy's.
  const onCallCopy: string = choices.slice(
    choices.indexOf("export const ON_CALL_POLICY_REPEAT"),
    choices.indexOf("export const INCOMING_CALL_POLICY_REPEAT"),
  );

  it("names the card under the rules, its Edit button, the dialog, its question and its two answers", () => {
    expect(
      readDashboardSource("Pages/OnCallDuty/OnCallDutyPolicy/Escalation.tsx"),
    ).toContain("<RepeatPolicy onCallDutyPolicyId={modelId} />");
    expect(repeatCard).toContain("config={ON_CALL_POLICY_REPEAT}");
    expect(choiceCard).toContain('editButtonText="Edit"');
    expect(choiceCard).toContain(
      "editModalTitle={props.config.copy.dialogTitle}",
    );

    for (const fact of [
      'cardTitle: translationKey("Repeat Policy")',
      'dialogTitle: translationKey("Edit Repeat Policy")',
      'fieldTitle: translationKey("If nobody acknowledges after the last level")',
      'title: translationKey("Stop paging")',
      'title: translationKey("Start again from Level 1")',
      'timesTitle: translationKey("How many more times?")',
      'rowTitle: translationKey("After the last level")',
    ]) {
      expect({ fact, inCode: onCallCopy.includes(fact) }).toEqual({
        fact,
        inCode: true,
      });
    }

    expect(english(ON_CALL_POLICIES)).toContain(
      "click **Edit** on the **Repeat Policy** card below the rules. **Edit Repeat Policy** asks **If nobody acknowledges after the last level**:",
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "The card's **After the last level** row says what the policy does",
    );
  });

  it("starts a new policy at Stop paging: the switch off and no repeats", () => {
    const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
    const rows: Array<string> = tableRows(
      section(english(ON_CALL_POLICIES), "## Repeat a policy"),
    );
    const repeat: unknown = policy.getTableColumnMetadata(
      "repeatPolicyIfNoOneAcknowledges",
    )?.defaultValue;
    const times: unknown = policy.getTableColumnMetadata(
      "repeatPolicyIfNoOneAcknowledgesNoOfTimes",
    )?.defaultValue;

    expect(repeat).toBe(false);
    expect(times).toBe(0);
    // The card reads a pair by what the worker does with it: no run left is Stop.
    expect(
      getOnCallPolicyRepeatsAllowed({
        repeatPolicyIfNoOneAcknowledges: repeat as boolean,
        repeatPolicyIfNoOneAcknowledgesNoOfTimes: times as number,
      }),
    ).toBe(0);
    expect(onCallCopy).toContain("return getOnCallPolicyRepeatsAllowed({");
    expect(choices).toContain("config.getRepeatsAllowed(asRecord(values)) > 0");
    expect(
      rows.map((row: string): string => {
        return tableCells(row)[0] || "";
      }),
    ).toEqual(["**Stop paging**", "**Start again from Level 1**"]);
    expect(english(ON_CALL_POLICIES)).toContain(
      "| **Stop paging** | Nobody is paged again, so the policy runs once. A new policy starts with this answer. |",
    );
  });

  it("asks how many more times only for Start again, from 1", () => {
    expect(choiceCard).toContain("minValue: 1");
    expect(choices).toContain("export const DEFAULT_REPEAT_TIMES: number = 1;");
    expect(english(ON_CALL_POLICIES)).toContain(
      "**How many more times?** says how often: 1 or more.",
    );
  });

  it("repeats only while the switch is on, as many times as the number says", () => {
    expect(
      getOnCallPolicyRepeatsAllowed({
        repeatPolicyIfNoOneAcknowledges: false,
        repeatPolicyIfNoOneAcknowledgesNoOfTimes: 3,
      }),
    ).toBe(0);
    expect(
      getOnCallPolicyRepeatsAllowed({
        repeatPolicyIfNoOneAcknowledges: true,
        repeatPolicyIfNoOneAcknowledgesNoOfTimes: 3,
      }),
    ).toBe(3);
    // The job moves each run on through OnCallEscalationAdvance (#4914), which holds the repeat check.
    expect(
      readWorkerSource(
        "OnCallDutyPolicyExecutionLog/ExecutePendingExecutions.ts",
      ),
    ).toContain("OnCallEscalationAdvance");
    const advance: string = readCommonSource(
      "Server/Utils/OnCall/OnCallEscalationAdvance.ts",
    );

    expect(advance).toMatch(
      /repeatCount\s*<=\s*this\.getRepeatsAllowed\(run\)/,
    );

    /*
     * The run's repeats (#6946) are the policy's, read as above - and none
     * for a test page, which walks the levels once. A page from an incident
     * or alert is never a test page, so it repeats as the policy says.
     */
    const repeatsAllowed: string =
      advance
        .split("public static getRepeatsAllowed(")[1]
        ?.split(/\n {2}\}\n/)[0] || "";

    expect(repeatsAllowed).toMatch(
      /if \(isOnCallTestPage\(run\)\) \{\s*return 0;\s*\}\s*return getOnCallPolicyRepeatsAllowed\(run\.onCallDutyPolicy\);\s*$/,
    );
    expect(advance).toContain(
      'import { getOnCallPolicyRepeatsAllowed } from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyRepeat";',
    );

    for (const eventType of [
      UserNotificationEventType.IncidentCreated,
      UserNotificationEventType.AlertCreated,
      UserNotificationEventType.IncidentEpisodeCreated,
      UserNotificationEventType.AlertEpisodeCreated,
    ]) {
      expect(isOnCallTestPage({ userNotificationEventType: eventType })).toBe(
        false,
      );
    }

    expect(
      isOnCallTestPage({
        userNotificationEventType: UserNotificationEventType.TestPage,
      }),
    ).toBe(true);
    // The switch on with 0 more times never repeats: the card reads it as Stop.
    expect(
      getOnCallPolicyRepeatsAllowed({
        repeatPolicyIfNoOneAcknowledges: true,
        repeatPolicyIfNoOneAcknowledgesNoOfTimes: 0,
      }),
    ).toBe(0);
    // The API refuses that pair now, and takes 1 or more (OnCallDutyPolicyRepeat).
    expect(
      getOnCallPolicyRepeatRefusal({
        repeatPolicyIfNoOneAcknowledges: true,
        repeatPolicyIfNoOneAcknowledgesNoOfTimes: 0,
      }),
    ).toBe(ON_CALL_POLICY_REPEAT_TIMES_REFUSAL);
    expect(
      getOnCallPolicyRepeatRefusal({
        repeatPolicyIfNoOneAcknowledges: true,
        repeatPolicyIfNoOneAcknowledgesNoOfTimes: 1,
      }),
    ).toBeNull();
    expect(
      getOnCallPolicyRepeatRefusal({
        repeatPolicyIfNoOneAcknowledges: true,
        repeatPolicyIfNoOneAcknowledgesNoOfTimes: 1.5,
      }),
    ).toBe(ON_CALL_POLICY_REPEAT_TIMES_REFUSAL);
    expect(
      readCommonSource("Server/Services/OnCallDutyPolicyService.ts"),
    ).toContain(
      "ColumnRuleCheck.checkCreate(createBy.data, ON_CALL_POLICY_REPEAT_RULE);",
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "A policy that starts again three more times goes through its levels four times in all.",
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "`repeatPolicyIfNoOneAcknowledges` is `false` for **Stop paging** and `true` for **Start again from Level 1**. With it `true`, `repeatPolicyIfNoOneAcknowledgesNoOfTimes` must be a whole number of 1 or more: OneUptime refuses `0`. An older policy saved with `0` never repeats, and the dashboard shows it as **Stop paging**.",
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "| **If nobody acknowledges after the last level** | `repeatPolicyIfNoOneAcknowledges` |",
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "| **How many more times?** | `repeatPolicyIfNoOneAcknowledgesNoOfTimes` |",
    );
  });
});

// ---- Paging again after an acknowledgement (issue #5123) ------------------------

describe("paging again when an acknowledged incident or alert is not resolved", () => {
  const escalationPage: string = readDashboardSource(
    "Pages/OnCallDuty/OnCallDutyPolicy/Escalation.tsx",
  );
  const card: string = readDashboardSource(
    "Components/OnCallPolicy/AcknowledgementTimeout/AcknowledgementTimeoutCard.tsx",
  );
  const copy: string = readDashboardSource(
    "Components/OnCallPolicy/AcknowledgementTimeout/AcknowledgementTimeout.ts",
  );
  const pagesAgain: string = readCommonSource(
    "Server/Utils/OnCall/OnCallAcknowledgementTimeout.ts",
  );
  const pageAgainSection: () => string = (): string => {
    return section(
      english(ON_CALL_POLICIES),
      "## Page again if it is not resolved",
    );
  };

  it("names the card folded under More settings, its Edit button, the dialog, its question and its two answers", () => {
    const fold: number = escalationPage.indexOf("<AdvancedPageSection");
    const cardAt: number = escalationPage.indexOf(
      "<AcknowledgementTimeoutCard",
    );
    const foldEnd: number = escalationPage.indexOf("</AdvancedPageSection>");

    // The card is inside the page's More settings, which starts folded.
    expect(fold).toBeGreaterThan(-1);
    expect(cardAt).toBeGreaterThan(fold);
    expect(foldEnd).toBeGreaterThan(cardAt);
    expect(MORE_SETTINGS_SECTION_TITLE).toBe("More settings");
    expect(card).toContain('editButtonText="Edit"');
    expect(card).toContain(
      "editModalTitle={AcknowledgementTimeoutCopy.dialogTitle}",
    );

    for (const fact of [
      'cardTitle: translationKey("Acknowledgement Timeout")',
      'dialogTitle: translationKey("Edit Acknowledgement Timeout")',
      'fieldTitle: translationKey("If it is acknowledged but not resolved")',
      `title: translationKey("Don't page again")`,
      'title: translationKey("Page again")',
      'minutesTitle: translationKey("After how many minutes?")',
      'rowTitle: translationKey("After an acknowledgement")',
    ]) {
      expect({ fact, inCode: copy.includes(fact) }).toEqual({
        fact,
        inCode: true,
      });
    }

    expect(pageAgainSection()).toContain(
      "open its **Escalation Rules** page, open **More settings** at the bottom, and click **Edit** on the **Acknowledgement Timeout** card. **Edit Acknowledgement Timeout** asks **If it is acknowledged but not resolved**:",
    );
    expect(
      tableRows(pageAgainSection()).map((row: string): string => {
        return tableCells(row)[0] || "";
      }),
    ).toEqual(["**Don't page again**", "**Page again**"]);
  });

  it("starts every policy at Don't page again: no timeout, so acknowledging stops the paging for good", () => {
    const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
    const column: ReturnType<OnCallDutyPolicy["getTableColumnMetadata"]> =
      policy.getTableColumnMetadata("acknowledgementTimeoutInMinutes");

    expect(column).toBeDefined();
    expect(column?.defaultValue).toBeUndefined();
    expect(column?.required).toBe(false);
    expect(isOnCallAcknowledgementTimeoutOn({})).toBe(false);
    expect(
      isOnCallAcknowledgementTimeoutOn({
        acknowledgementTimeoutInMinutes: null,
      }),
    ).toBe(false);
    expect(copy).toContain(
      'description: translationKey("Acknowledging stops the paging for good.")',
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "| **Don't page again** | Acknowledging stops the paging for good. A new policy starts with this answer. |",
    );
  });

  it("asks after how many minutes only for Page again: 5 to 1440, 30 to start with", () => {
    expect(MIN_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES).toBe(5);
    expect(MAX_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES).toBe(1440);
    expect(DEFAULT_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES).toBe(30);
    expect(card).toContain("minValue: ACKNOWLEDGEMENT_TIMEOUT_MIN_MINUTES");
    expect(card).toContain("maxValue: ACKNOWLEDGEMENT_TIMEOUT_MAX_MINUTES");
    expect(copy).toContain(
      "ACKNOWLEDGEMENT_TIMEOUT_DEFAULT_MINUTES: number =\n  DEFAULT_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES;",
    );
    expect(copy).toContain(
      '"Pages whoever acknowledged it, and whoever is on call now."',
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      `| **Page again** | Pages whoever acknowledged it, and whoever is on call now. **After how many minutes?** says when: from ${MIN_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES} to ${MAX_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES}, ${DEFAULT_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES} to start with. |`,
    );
  });

  it("pages again at most 5 times about one record, from the level that was paging, whoever acknowledged it included", () => {
    expect(ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN).toBe(5);
    expect(hasOnCallPagesAgainLeft(4)).toBe(true);
    expect(hasOnCallPagesAgainLeft(5)).toBe(false);
    expect(pagesAgain).toContain(
      "startAtRuleId: run.lastExecutedEscalationRuleId || undefined",
    );
    expect(pagesAgain).toContain(
      "acknowledgedByUserId: acknowledgedByUserId || undefined",
    );
    expect(
      readCommonSource(
        "Server/Services/OnCallDutyPolicyExecutionLogService.ts",
      ),
    ).toContain("alsoPageUserIds: data.acknowledgedByUserId");
    expect(pageAgainSection()).toContain(
      `a policy pages again at most ${ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN} times about one incident, alert or episode. A page again starts at the level that was paging when it was acknowledged, pages whoever is on call there now, and goes on through the levels as the first run did.`,
    );
  });

  it("counts from each acknowledgement, to the minute it runs out, and shows the page again under its run's Status", () => {
    const acknowledgedAt: Date = new Date("2026-10-22T10:00:00.000Z");

    expect(
      isOnCallAcknowledgementTimeoutDue({
        startedAt: acknowledgedAt,
        minutes: 30,
        now: new Date("2026-10-22T10:29:59.999Z"),
      }),
    ).toBe(false);
    expect(
      isOnCallAcknowledgementTimeoutDue({
        startedAt: acknowledgedAt,
        minutes: 30,
        now: new Date("2026-10-22T10:30:00.000Z"),
      }),
    ).toBe(true);
    expect(getOnCallPageAgainPlace(1)).toBe("1 of 5");

    const logsTable: string = readDashboardSource(
      "Components/OnCallPolicy/ExecutionLogs/ExecutionLogsTable.tsx",
    );
    const statusColumn: string = logsTable.slice(
      logsTable.indexOf('title: "Status"'),
    );

    expect(logsTable).toContain(
      'ON_CALL_LOGS_PAGED_AGAIN: string = translationKey(\n  "Paged again ({{number}} of {{max}})",\n);',
    );
    expect(statusColumn).toContain('data-testid="execution-log-paged-again"');
    expect(pageAgainSection()).toContain(
      "The minutes are counted from each acknowledgement",
    );
    expect(pageAgainSection()).toContain(
      `The incident or alert stays acknowledged: the page again is a run of its own, in its feed and in the policy's execution logs, where its **Status** says "Paged again (${getOnCallPageAgainPlace(1)})".`,
    );
  });

  it("is acknowledged from its message or with Acknowledge again on the record's page, and escalated with Escalate", () => {
    expect(
      readDashboardSource("Components/OnCallPolicy/PassOn/PassOnPage.ts"),
    ).toContain('button: translationKey("Acknowledge again")');
    expect(
      readDashboardSource("Components/OnCallPolicy/PassOn/usePassOnPage.tsx"),
    ).toContain('id: "acknowledge-page-again"');
    // Answering it starts the clock again, like every acknowledgement.
    expect(
      readCommonSource("Server/Services/UserOnCallLogTimelineService.ts"),
    ).toContain("OnCallAcknowledgementTimeout.onPageAcknowledged");
    expect(pageAgainSection()).toContain(
      "Whoever is paged again acknowledges it from its message, or with **Acknowledge again** on the incident's or alert's page, and the minutes start again; **Escalate** passes it to the next level.",
    );
  });

  it("stops when the record is resolved or deleted, the policy is archived or deleted, or nobody wants it any more", () => {
    for (const stop of [
      "OnCallAcknowledgementTimeoutStop.RecordResolved",
      "OnCallAcknowledgementTimeoutStop.RecordGone",
      "OnCallAcknowledgementTimeoutStop.PolicyArchived",
      "OnCallAcknowledgementTimeoutStop.PolicyGone",
      "OnCallAcknowledgementTimeoutStop.TimeoutOff",
    ]) {
      expect({ stop, inCode: pagesAgain.includes(`because: ${stop}`) }).toEqual(
        { stop, inCode: true },
      );
    }

    expect(pageAgainSection()).toContain(
      "Resolving or deleting the incident or alert, archiving or deleting the policy, or choosing **Don't page again** stops it.",
    );
  });

  it("says what the policy does on the card's row, and on More settings while it is folded", () => {
    expect(escalationPage).toContain(
      "foldedSectionItem(AcknowledgementTimeoutCopy.cardTitle",
    );
    expect(card).toContain("title: AcknowledgementTimeoutCopy.rowTitle");
    expect(pageAgainSection()).toContain(
      "The card's **After an acknowledgement** row says what the policy does, and **More settings** shows the minutes while it is folded.",
    );
  });

  it("says it in words in Policy at a glance on the Overview and in the Escalation summary, while it pages again", () => {
    const sentence: string = readDashboardSource(
      "Components/OnCallPolicy/AcknowledgementTimeout/AcknowledgementTimeoutPolicySentence.tsx",
    );
    const glance: string = readDashboardSource(
      "Components/OnCallPolicy/OnCallPolicySummary.tsx",
    );
    const escalationSummary: string = readDashboardSource(
      "Components/OnCallPolicy/EscalationRule/EscalationSummary.tsx",
    );

    expect(copy).toContain(
      '"If it is acknowledged but not resolved within {{duration}}, it pages again, {{times}}."',
    );
    expect(sentence).toContain(
      "template={AcknowledgementTimeoutCopy.policySentence}",
    );
    /*
     * Both summaries draw it, only while the policy pages again - and only
     * while it has somebody to page: with nobody on any level, a run passes
     * every level at once and nobody acknowledges (OnCallEmptyLevel).
     */
    expect(glance).toContain("{overview.acknowledgementTimeoutInMinutes ? (");
    expect(glance).toContain(
      "{hasResponders ? getEscalationNarrative() : <></>}",
    );
    expect(glance).toContain("<AcknowledgementTimeoutPolicySentence");
    expect(glance).toContain('translator.translateText("Policy at a glance")');
    expect(escalationSummary).toContain(
      "Boolean(props.acknowledgementTimeoutInMinutes) && !isEveryLevelSkipped;",
    );
    expect(escalationSummary).toContain(
      "{isPageAgainShown && props.acknowledgementTimeoutInMinutes ? (",
    );
    expect(escalationSummary).toContain(
      "<AcknowledgementTimeoutPolicySentence",
    );
    // The Escalation summary hears it from the card on the same page.
    expect(escalationPage).toContain(
      "acknowledgementTimeoutInMinutes={acknowledgementTimeoutMinutes}",
    );
    expect(pageAgainSection()).toContain(
      "**Policy at a glance** on the **Overview** and the **Escalation summary** say the same in words.",
    );
  });

  it("is the policy's acknowledgementTimeoutInMinutes in the API: null, or 5 to 1440, and nothing else", () => {
    for (const [value, refused] of [
      [null, false],
      [MIN_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES, false],
      [MAX_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES, false],
      [MIN_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES - 1, true],
      [MAX_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES + 1, true],
      [30.5, true],
      [0, true],
    ] as Array<[number | null, boolean]>) {
      expect({
        value,
        refused: getOnCallAcknowledgementTimeoutRefusal(value) !== null,
      }).toEqual({ value, refused });
    }

    const service: string = readCommonSource(
      "Server/Services/OnCallDutyPolicyService.ts",
    );

    expect(service).toContain(
      "Service.assertAcknowledgementTimeout(createBy.data);",
    );
    expect(service).toContain(
      "Service.assertAcknowledgementTimeout(updateBy.data);",
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "| **After how many minutes?** | `acknowledgementTimeoutInMinutes` |",
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      `\`acknowledgementTimeoutInMinutes\` is \`null\` for **Don't page again**, and a whole number of minutes from ${MIN_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES} to ${MAX_ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_IN_MINUTES} for **Page again**. OneUptime refuses anything else.`,
    );
  });
});

// ---- The incident role of the people a policy pages ---------------------------------

/*
 * A policy can give everybody it pages a role on the incident or episode
 * (OnCallDutyPolicy.incidentRoleId, OnCallPolicyIncidentRole). These hold
 * the page's words to the card that sets it and the code that gives it.
 */
describe("giving the people a policy pages an incident role", () => {
  const escalationPage: string = readDashboardSource(
    "Pages/OnCallDuty/OnCallDutyPolicy/Escalation.tsx",
  );
  const card: string = readDashboardSource(
    "Components/OnCallPolicy/IncidentRole/PagedPeopleIncidentRoleCard.tsx",
  );
  const copy: string = readDashboardSource(
    "Components/OnCallPolicy/IncidentRole/PagedPeopleIncidentRole.ts",
  );
  const givesRole: string = readCommonSource(
    "Server/Utils/OnCall/OnCallPolicyIncidentRole.ts",
  );
  const paging: string = readCommonSource(
    "Server/Services/UserNotificationRuleService.ts",
  );
  const incidentRoleSection: () => string = (): string => {
    return section(
      english(ON_CALL_POLICIES),
      "## Give the people it pages an incident role",
    );
  };

  it("names the card folded under More settings, its Edit button, the dialog, its one question and No role", () => {
    const fold: number = escalationPage.indexOf("<AdvancedPageSection");
    const cardAt: number = escalationPage.indexOf(
      "<PagedPeopleIncidentRoleCard",
    );
    const foldEnd: number = escalationPage.indexOf("</AdvancedPageSection>");

    expect(fold).toBeGreaterThan(-1);
    expect(cardAt).toBeGreaterThan(fold);
    expect(foldEnd).toBeGreaterThan(cardAt);
    expect(card).toContain('editButtonText="Edit"');
    expect(card).toContain(
      "editModalTitle={PagedPeopleIncidentRoleCopy.dialogTitle}",
    );

    for (const fact of [
      'cardTitle: translationKey("Incident Role")',
      'dialogTitle: translationKey("Edit Incident Role")',
      'fieldTitle: translationKey("Role")',
      'noRole: translationKey("No role")',
      'rowTitle: translationKey("Role of the people it pages")',
    ]) {
      expect({ fact, inCode: copy.includes(fact) }).toEqual({
        fact,
        inCode: true,
      });
    }

    expect(incidentRoleSection()).toContain(
      "open its **Escalation Rules** page, open **More settings** at the bottom, and click **Edit** on the **Incident Role** card. **Edit Incident Role** asks for a **Role**: one of your project's incident roles, or **No role**, which every policy starts with.",
    );
  });

  it("starts every policy at No role: the column is empty until somebody picks one", () => {
    const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
    const column: ReturnType<OnCallDutyPolicy["getTableColumnMetadata"]> =
      policy.getTableColumnMetadata("incidentRoleId");

    expect(column).toBeDefined();
    expect(column?.required).toBe(false);
    expect(column?.defaultValue).toBeUndefined();
    expect(card).toContain("placeholder: PagedPeopleIncidentRoleCopy.noRole");
  });

  it("says who is given it as the code gives it: responders, members, once, one-person roles first come, no second message", () => {
    // Observers are not: the paging code asks before it gives the role.
    expect(paging).toContain("isKnownResponderPage: true");
    expect(paging).toContain(
      "this.isObserverRun(options.onCallPolicyExecutionLogId)",
    );
    expect(incidentRoleSection()).toContain(
      "Somebody it pages as an observer is not.",
    );

    expect(givesRole).toContain("TeamMemberService.isUserMemberOfProject");
    expect(givesRole).toContain("PagedPersonRoleOutcome.AlreadyHeld");
    expect(givesRole).toContain("PagedPersonRoleOutcome.HeldBySomebodyElse");
    expect(givesRole).toContain("member.isMemberNotified = true;");
    expect(incidentRoleSection()).toContain(
      "as long as they are a member of the project",
    );
    expect(incidentRoleSection()).toContain(
      "a role that takes one person, such as **Incident Commander**, goes to the first person paged while nobody holds it",
    );
    expect(incidentRoleSection()).toContain(
      "they are sent no separate message about the role",
    );
  });

  it("names the card's row and what More settings shows while folded", () => {
    expect(escalationPage).toContain(
      "foldedSectionItem(PagedPeopleIncidentRoleCopy.cardTitle",
    );
    expect(card).toContain("title: PagedPeopleIncidentRoleCopy.rowTitle");
    expect(incidentRoleSection()).toContain(
      "The card's **Role of the people it pages** row says which role the policy gives, and **More settings** names it while it is folded.",
    );
  });

  it("maps the setting to its API field", () => {
    expect(english(ON_CALL_POLICIES)).toContain(
      "| **Role** | `incidentRoleId` |",
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "`incidentRoleId` is the ID of one of the project's incident roles, or `null` for **No role**.",
    );
  });
});

// ---- When several policies page ---------------------------------------------------

/*
 * What #7596 asked: a person on call in two of an incident's policies, what
 * an acknowledgement stops, and a policy started by hand on an acknowledged
 * incident. OnCallConcurrentPaging (Common) runs the real paging for each
 * answer; these hold the page's words to the rules it runs on.
 */
describe("when several policies page", () => {
  const severalPolicies: () => string = (): string => {
    return section(english(ON_CALL_POLICIES), "## When several policies page");
  };
  const troubleshooting: () => string = (): string => {
    return section(english(ON_CALL_POLICIES), "## Troubleshooting");
  };

  // Runs as the workers read them: who, or what, started each.
  const POLICY_ID: string = "a-policy";
  const PERSON_ID: string = "a-person";
  const WORKFLOW_ID: string = "a-workflow";
  const startedByOneUptime: OnCallAcknowledgePageRun = {
    onCallDutyPolicyId: POLICY_ID,
  };
  const startedByAWorkflow: OnCallAcknowledgePageRun = {
    onCallDutyPolicyId: POLICY_ID,
    triggeredByUserId: PERSON_ID,
    triggeredByWorkflowId: "a-workflow",
  };
  const aTestPage: OnCallAcknowledgePageRun = {
    onCallDutyPolicyId: POLICY_ID,
    triggeredByUserId: PERSON_ID,
    userNotificationEventType: UserNotificationEventType.TestPage,
  };
  const startedByHand: OnCallAcknowledgePageRun = {
    onCallDutyPolicyId: POLICY_ID,
    triggeredByUserId: PERSON_ID,
  };

  // The pages the section names as going on, in its order.
  const pagesThatGoOn: Array<{ name: string; run: OnCallAcknowledgePageRun }> =
    [
      {
        name: "a page again",
        run: { onCallDutyPolicyId: POLICY_ID, pageAgainNumber: 1 },
      },
      {
        name: "a page to observers",
        run: {
          onCallDutyPolicyId: POLICY_ID,
          triggeredByUserId: PERSON_ID,
          isObserverPage: true,
        },
      },
      {
        name: "a page someone sent to people from Slack or Microsoft Teams",
        run: { triggeredByUserId: PERSON_ID },
      },
      { name: "a policy started by hand", run: startedByHand },
    ];

  const workers: Array<string> = [
    "OnCallDutyPolicyExecutionLog/ExecutePendingExecutions.ts",
    "UserOnCallLog/ExecutePendingExecutions.ts",
  ];

  /*
   * #7837: somebody two of a record's policies page is paged once - the
   * second policy's page of them is merged into their open page from the
   * first (OnCallPageMerge). OnCallConcurrentPaging (Common) runs it.
   */
  it("pages someone on call in two policies once, and someone a level names twice once", () => {
    const levels: string = readCommonSource(
      "Server/Services/OnCallDutyPolicyEscalationRuleService.ts",
    );
    const levelRun: string = levels.slice(
      levels.indexOf("public async startRuleExecution("),
    );

    // Each run of a level keeps whom it has paged, and pages each once...
    expect(levelRun).toContain("const uniqueUserIds: Array<ObjectID> = [];");
    expect(levelRun).toMatch(
      /if \(!alreadyNotified\(pagedUserId\)\) \{\s*uniqueUserIds\.push\(pagedUserId\);/,
    );
    // ...and merges its page of somebody another policy is paging into that page.
    expect(levelRun).toContain("await OnCallPageMerge.findCovers(");
    expect(levelRun).toContain(
      "OnCallDutyExecutionLogTimelineStatus.AlreadyPaged",
    );
    expect(getOnCallPageMergedMessage({ policyName: "Payments" })).toBe(
      "Already paged about this by Payments, so not paged again.",
    );

    // The level waits for somebody merged, as for anybody it paged.
    expect(
      isOnCallPageLineReached(
        OnCallDutyExecutionLogTimelineStatus.AlreadyPaged,
      ),
    ).toBe(true);

    expect(severalPolicies()).toContain(
      "Someone on call in two of them is paged once. When a policy's level reaches someone another policy is already paging about it, it does not page them again: its execution log shows them as **Already Paged**",
    );
    expect(severalPolicies()).toContain(
      "The level still waits its minutes before the next level, as it does for anybody it paged. Answering that one page answers it for both policies. Within one policy, someone a level names twice, in person and through a team or a schedule, is paged once.",
    );
    expect(troubleshooting()).toContain(
      "Someone on call in two of the policies the incident runs is paged once, by the first policy to reach them, and so is someone a policy and a page from Slack, Microsoft Teams or a workflow both reach.",
    );
    expect(troubleshooting()).toContain(
      "A person the second page did not page again shows **Already Paged** in its **View Timeline**.",
    );
  });

  /*
   * #8859: a page sent to people directly - from a chat, or by a
   * workflow's paging block - stands for a policy's page of them, and a
   * workflow's page of somebody another page is paging is merged into it.
   */
  it("pages someone a direct page and a policy both reach once", () => {
    const personPage: OnCallAcknowledgePageRun = {
      triggeredByUserId: PERSON_ID,
    };
    const workflowPage: OnCallAcknowledgePageRun = {
      triggeredByWorkflowId: WORKFLOW_ID,
    };

    // A page sent from a chat stands for a policy's page, and is never merged.
    expect(isOnCallPageACover(personPage)).toBe(true);
    expect(isOnCallPageMergeable(personPage)).toBe(false);
    // A workflow's page stands for one, and is merged into one.
    expect(isOnCallPageACover(workflowPage)).toBe(true);
    expect(isOnCallPageMergeable(workflowPage)).toBe(true);

    // The line names who sent the page, or the workflow.
    expect(
      getOnCallPageMergedLine({
        kind: OnCallPageCoverKind.PersonPage,
        name: "Jane Doe",
      }),
    ).toBe(
      "Already paged directly about this by Jane Doe, so not paged again.",
    );
    expect(
      getOnCallPageMergedLine({
        kind: OnCallPageCoverKind.WorkflowPage,
        name: "Nightly Checks",
      }),
    ).toBe(
      "Already paged about this through the workflow Nightly Checks, so not paged again.",
    );

    // A direct page reads covers too, and stays open while a page of it waits.
    const levels: string = readCommonSource(
      "Server/Services/OnCallDutyPolicyEscalationRuleService.ts",
    );
    const directPage: string = levels.slice(
      levels.indexOf("public async startDirectPage("),
      levels.indexOf("private static assertTriggerMatchesEventType("),
    );
    expect(directPage).toContain("await this.pageTargets(");
    expect(
      levels.slice(levels.indexOf("private async pageTargets(")),
    ).not.toContain("const covers: Map<string, OnCallPageCover> = ruleId");
    expect(ON_CALL_DIRECT_PAGE_STATUSES_STILL_OUT).toContain(
      UserNotificationExecutionStatus.AlreadyPaged,
    );

    expect(severalPolicies()).toContain(
      "- A page sent to people directly counts too. When a policy's level reaches someone a page from Slack or Microsoft Teams, or a workflow's paging block, is paging about it already, it does not page them again: its execution log names who sent that page, or the workflow. A workflow's paging block does not page again someone a policy or another page is paging already, either.",
    );
  });

  it("merges only the pages of a policy that ends on the acknowledgement, and never an observer's page with a responder's", () => {
    const anObserverPage: OnCallAcknowledgePageRun = {
      onCallDutyPolicyId: POLICY_ID,
      isObserverPage: true,
    };

    for (const run of [startedByOneUptime, startedByAWorkflow]) {
      expect(isOnCallPageMergeable(run)).toBe(true);
    }

    // A page again, a page to observers, a page from a chat, a policy started by hand.
    for (const page of pagesThatGoOn) {
      expect({
        page: page.name,
        merged: isOnCallPageMergeable(page.run),
      }).toEqual({ page: page.name, merged: false });
    }

    expect(isOnCallPageMergeable(aTestPage)).toBe(false);

    /*
     * What a page is merged into: a responder's page - a policy's, or one
     * sent to people directly (#8859) - never an observer's.
     */
    expect(isOnCallPageACover(startedByHand)).toBe(true);
    expect(isOnCallPageACover(anObserverPage)).toBe(false);
    expect(isOnCallPageACover({ triggeredByUserId: PERSON_ID })).toBe(true);
    expect(
      isOnCallPageACover({
        triggeredByUserId: PERSON_ID,
        isObserverPage: true,
      }),
    ).toBe(false);

    expect(severalPolicies()).toContain(
      "A page again, a policy started by hand and a page someone sent from Slack or Microsoft Teams always page their people themselves, even someone another policy is paging. An observer's page and a responder's page are never merged.",
    );
  });

  it("hands the page over when the one it stands on ends without an answer, and answers it with that one", () => {
    const worker: string = readWorkerSource(
      "UserOnCallLog/ExecutePendingExecutions.ts",
    );

    expect(worker).toContain("UserNotificationExecutionStatus.AlreadyPaged,");
    expect(worker).toContain("await OnCallPageMerge.readMergedPage(");
    expect(worker).toContain("getOnCallPageMergeTakenOverMessage(");
    expect(
      readCommonSource("Server/Services/UserOnCallLogTimelineService.ts"),
    ).toContain("await this.answerMergedPages(page);");

    expect(severalPolicies()).toContain(
      "Nobody misses a page for being paged once. Their page can end without their answer: they escalate it from one of its messages, which escalates that page only, it cannot be sent, or it stops. Then the other policy, or the workflow's block, pages them itself within a minute, without sending again what reached them. **Escalate** on the incident's page or in the mobile app escalates both.",
    );
  });

  it("stops the policies OneUptime or a workflow started within a minute of an acknowledgement", () => {
    for (const worker of workers) {
      expect(readWorkerSource(worker)).toMatch(/schedule:[^,]*EVERY_MINUTE,/);
    }

    expect(EVERY_MINUTE).toBe("* * * * *");

    for (const run of [startedByOneUptime, startedByAWorkflow]) {
      expect(isOnCallPageEndedOnlyByAnAnswer(run)).toBe(false);
    }

    expect(severalPolicies()).toContain(
      "Acknowledging the incident or alert stops every policy running for it within a minute, wherever it is acknowledged",
    );
  });

  it("names the pages that go on after an acknowledgement, as both workers tell them apart", () => {
    for (const page of pagesThatGoOn) {
      expect({
        page: page.name,
        goesOn: isOnCallPageEndedOnlyByAnAnswer(page.run),
      }).toEqual({ page: page.name, goesOn: true });
    }

    for (const worker of workers) {
      expect(readWorkerSource(worker)).toContain(
        "isOnCallPageEndedOnlyByAnAnswer(",
      );
    }

    const names: Array<string> = pagesThatGoOn.map(
      (page: { name: string }): string => {
        return page.name;
      },
    );

    expect(severalPolicies()).toContain(
      `Some pages go on after it is acknowledged, until somebody they paged answers or it is resolved: ${names.slice(0, -1).join(", ")}, and ${names[names.length - 1]}.`,
    );
    expect(troubleshooting()).toContain(
      "It was started by hand, or it is a page again: it goes on until somebody it paged answers, or the incident is resolved.",
    );
  });

  it("starts a policy by hand only for a person, offers its people Acknowledge again, and refuses a resolved record", () => {
    expect(isOnCallPolicyStartedByHand(startedByHand)).toBe(true);

    for (const run of [startedByOneUptime, startedByAWorkflow, aTestPage]) {
      expect(isOnCallPolicyStartedByHand(run)).toBe(false);
    }

    // Answered as a page, as a page again is: with Acknowledge again.
    expect(isOnCallPageAnsweredAsAPage(startedByHand)).toBe(true);
    expect(
      readDashboardSource("Components/OnCallPolicy/PassOn/PassOnPage.ts"),
    ).toContain('button: translationKey("Acknowledge again")');

    // A person's run for a resolved record is refused, and says why.
    expect(getOnCallPolicyStartedOnResolvedRecordMessage("incident")).toBe(
      "This incident is resolved, so no on-call policy was started.",
    );
    expect(
      readCommonSource(
        "Server/Services/OnCallDutyPolicyExecutionLogService.ts",
      ),
    ).toContain(
      "getOnCallPolicyStartedOnResolvedRecordMessage(resolvedRecordKind)",
    );

    expect(severalPolicies()).toContain(
      "A policy started by hand is one started with **Execute On-Call Policy**, or by a page from Slack or Microsoft Teams that names it.",
    );
    expect(severalPolicies()).toContain(
      "once the incident is acknowledged, its page offers them **Acknowledge again**. **Escalate** passes it to the next level. On an incident, alert or episode that is resolved, nothing is started, and you are told why: the dashboard turns **Execute On-Call Policy** off and shows the reason.",
    );

    /*
     * Issue #7839: every record's feed turns Execute On-Call Policy off on a
     * resolved record, with the reason, before any form is filled in.
     */
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/ExecutePolicy/ExecuteOnCallPolicyWords.ts",
      ),
    ).toContain("if (data.standing === EventStanding.Resolved) {");

    for (const feed of [
      "Components/Incident/IncidentFeed.tsx",
      "Components/Alert/AlertFeed.tsx",
      "Components/IncidentEpisode/IncidentEpisodeFeed.tsx",
      "Components/AlertEpisode/AlertEpisodeFeed.tsx",
    ]) {
      const source: string = readDashboardSource(feed);

      expect({
        feed,
        locked: source.includes("getExecuteOnCallPolicyMenuLock({"),
      }).toEqual({
        feed,
        locked: true,
      });
      expect({
        feed,
        disabled: source.includes("isDisabled={executePolicyLock.isDisabled}"),
      }).toEqual({ feed, disabled: true });
      // Each opens the one Execute On-Call Policy dialog (#13651).
      expect({
        feed,
        dialog: source.includes("<ExecuteOnCallPoliciesModal"),
      }).toEqual({ feed, dialog: true });
    }

    // Archived policies page no one, so the dialog offers none.
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/ExecutePolicy/ExecuteOnCallPoliciesModal.tsx",
      ),
    ).toContain("query: { isArchived: false },");
  });

  /*
   * The incident feed's own docs say what its Execute On-Call Policy does
   * (#7839): it pages until somebody it paged answers, the incident
   * acknowledged or not; it is turned off on a resolved incident; and the
   * archived policies, which page nobody, are not offered. It picks one
   * policy or several, and each pages its own people (#13651), as the
   * dialog's description says it.
   */
  it("says on the incident feed's page what Execute On-Call Policy does by where the incident stands", () => {
    const feedPage: string = readPage("en", "incidents/notes-owners-and-feed");

    expect(feedPage).toContain(
      "- **Execute On-Call Policy** — page one or more policies on demand. Each policy you pick pages its people until one of them answers or the incident is resolved, even when somebody acknowledged the incident already. It is turned off on a resolved incident, and archived policies, which page no one, are not offered.",
    );

    // Goes on until answered, whoever acknowledged: a policy started by hand.
    expect(isOnCallPageEndedOnlyByAnAnswer(startedByHand)).toBe(true);

    const incidentFeed: string = readDashboardSource(
      "Components/Incident/IncidentFeed.tsx",
    );

    expect(incidentFeed).toContain(
      "recordType: OnCallPageRecordType.Incident,",
    );
    expect(incidentFeed).toContain(
      "recordType={OnCallPageRecordType.Incident}",
    );
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/ExecutePolicy/ExecuteOnCallPoliciesModal.tsx",
      ),
    ).toContain("query: { isArchived: false },");
  });

  /*
   * Slack's and Microsoft Teams' Execute On-Call Policy pick one policy or
   * several too (#13651): each picked pages its own people, and one that
   * cannot start leaves the others started and is named, with why - in a
   * message only the person sees in Slack, in the reply on Teams.
   * Mattermost's dialog still picks one, and its page says what that one
   * does.
   */
  it("says on the chat pages that Slack and Microsoft Teams pick one or more policies, and Mattermost one", () => {
    expect(english("workspace-connections/slack")).toContain(
      "and offers the live on-call policies you may read, to pick one or more. Each policy you pick pages its people until one of them answers or the incident, alert or episode is resolved, even when somebody acknowledged it already, and the form says so under its list. If one cannot start, the others still do, and a message only you see names it, with why.",
    );
    expect(english("workspace-connections/microsoft-teams")).toContain(
      "and offers the live on-call policies the person may read, to pick one or more. Each policy picked pages its people until one of them answers or the incident, alert or episode is resolved, even when somebody acknowledged it already, and the card says so under its list. If one cannot start, the others still do, and the reply names it, with why.",
    );
    expect(english("workspace-connections/mattermost")).toContain(
      "The policy that **Execute On-Call Policy** starts pages its people until one of them answers or the incident, alert or episode is resolved",
    );

    for (const record of [
      "Incident",
      "Alert",
      "IncidentEpisode",
      "AlertEpisode",
    ]) {
      // Slack's modal and Teams' card: a pick of several.
      for (const [chat, several] of [
        [
          "Slack",
          "// One policy or several, each started (#13651).\n      multiSelect: true,",
        ],
        [
          "MicrosoftTeams",
          "// One policy or several, each started (#13651).\n          isMultiSelect: true,",
        ],
      ] as const) {
        expect({
          chat,
          record,
          several: readCommonSource(
            `Server/Utils/Workspace/${chat}/Actions/${record}.ts`,
          ).includes(several),
        }).toEqual({ chat, record, several: true });
      }
    }

    // One that cannot start leaves the others started, and is named.
    const form: string = readCommonSource(
      "Server/Utils/Workspace/WorkspaceExecuteOnCallPolicyForm.ts",
    );
    expect(form).toContain("on-call policies were not started:");
    expect(form).toContain("on-call policies were started.");

    // Mattermost's dialog picks one, and says so of that one.
    const mattermost: string = readCommonSource(
      "Server/Utils/Workspace/Mattermost/MattermostActions.ts",
    );
    expect(mattermost).toContain('label: "On-Call Policy",');
    expect(mattermost).toContain("getExecuteOneOnCallPolicyFormDescription(");
  });

  /*
   * A policy started by hand's notifications said what an automatic run's
   * say - "A new incident has been created" - from nobody (#7838): they now
   * name who started which policy, and carry the message a page from Slack
   * or Microsoft Teams that names it wrote, on the run as it is created.
   */
  it("says its notifications name who started which policy and carry the page's message, as they word them", () => {
    const notice: OnCallPersonPageNotice = {
      pagedByName: "Alice Kim",
      policyName: "Database escalation",
      policyLevel: 1,
      message: "Can you check the database?",
    };

    expect(getOnCallPersonPageLead(notice)).toBe(
      "Alice Kim started Database escalation",
    );
    expect(getOnCallPersonPageEmailMessageLine(notice)).toBe(
      "Alice Kim wrote: “Can you check the database?”",
    );
    expect(readCommonSource("Server/Services/OnCallPageService.ts")).toContain(
      "OnCallRunPageMessage.startWith(",
    );
    expect(
      readCommonSource("Server/Services/UserNotificationRuleService.ts"),
    ).toContain("isOnCallPolicyStartedByHand(run)");

    expect(severalPolicies()).toContain(
      "shows the reason. Its notifications say who started which policy, and carry the message sent with a page from Slack or Microsoft Teams.",
    );
  });
});

// ---- Execution logs --------------------------------------------------------------

describe("execution logs", () => {
  const statusTable: () => string = (): string => {
    return section(english(ON_CALL_POLICIES), "## Execution logs");
  };

  it("lists every status a run moves through, as the Dashboard writes them", () => {
    const firstCells: Array<string> = firstColumn(statusTable()).flatMap(
      (cell: string): Array<string> => {
        return boldNames(cell);
      },
    );

    expect(firstCells).toEqual([
      OnCallDutyPolicyStatus.Waiting,
      OnCallDutyPolicyStatus.Scheduled,
      OnCallDutyPolicyStatus.Started,
      OnCallDutyPolicyStatus.Executing,
      OnCallDutyPolicyStatus.Completed,
      OnCallDutyPolicyStatus.CompletedWithNoNotifications,
      OnCallDutyPolicyStatus.Error,
    ]);
    expect(firstCells.sort()).toEqual(
      [...Object.values(OnCallDutyPolicyStatus)].sort(),
    );
  });

  /*
   * A run that did not finish starting is handed to its escalation, which
   * pages what its start did not (issue #8405); a direct page or a test
   * page, which has no escalation to walk, is still stopped as Error.
   */
  it("hands a run still Scheduled or Started after 5 minutes to its escalation, and stops a direct or test page as Error", () => {
    const timeout: string = readWorkerSource(
      "OnCallDutyPolicyExecutionLog/TimeoutStuckExecutions.ts",
    );

    expect(timeout).toContain("OneUptimeDate.getSomeMinutesAgo(5)");
    expect(timeout).toContain("status: OnCallDutyPolicyStatus.Started,");
    expect(timeout).toContain("status: OnCallDutyPolicyStatus.Scheduled,");
    expect(timeout).toContain(
      "OnCallDutyPolicyExecutionLogService.handStartedRunToEscalation",
    );
    expect(timeout).toContain(
      "if (!isOnCallDirectPage(run) && !isOnCallTestPage(run)) {",
    );
    expect(timeout).toContain("status: OnCallDutyPolicyStatus.Error,");
    expect(statusTable()).toContain(
      "| **Scheduled**, **Started** | The run is being set up. One still here after 5 minutes did not finish starting: it moves on to **Executing** and pages from where its start stopped. A direct page or a test page still here is stopped as **Error**. |",
    );
  });

  /*
   * A run's step that fails for a moment is tried again, waiting longer
   * each time, and a run whose step fails every try ends in Error (issues
   * #8167, #8409): the waits and the tries the table names are the ones
   * the worker keeps (OnCallPolicyRunRetry).
   */
  it("says a failed step is tried again after 1, 2 and 4 minutes, then every 5, and a run stops as Error after 10 tries, about 37 minutes", () => {
    const waits: Array<number> = [];

    for (
      let failedTries: number = 1;
      failedTries < ON_CALL_POLICY_RUN_MAX_TRIES;
      failedTries++
    ) {
      waits.push(getOnCallPolicyRunRetryWaitInMinutes(failedTries));
    }

    expect(waits.slice(0, 4)).toEqual([1, 2, 4, 5]);
    expect(
      waits.slice(3).every((wait: number): boolean => {
        return wait === ON_CALL_POLICY_RUN_RETRY_LONGEST_WAIT_IN_MINUTES;
      }),
    ).toBe(true);
    expect(ON_CALL_POLICY_RUN_RETRY_LONGEST_WAIT_IN_MINUTES).toBe(5);
    expect(ON_CALL_POLICY_RUN_MAX_TRIES).toBe(10);

    // From the first try to the tenth.
    expect(
      waits.reduce((total: number, wait: number): number => {
        return total + wait;
      }, 0),
    ).toBe(37);

    expect(statusTable()).toContain(
      "| **Executing** | The run is paging. OneUptime moves it on every minute. A step that fails for a moment, because the database could not be reached for example, is tried again a minute later, then 2 and 4 minutes later, then every 5 minutes. |",
    );
    expect(statusTable()).toContain(
      "| **Error** | The run failed: a step failed in a way a retry cannot fix, such as an escalation rule that was deleted, or failed 10 tries in a row, over about 37 minutes. **View Status Message** says why. |",
    );
  });

  it("lists the three places a run's log is, and names direct pages as the list does", () => {
    const incidentMenu: Array<MenuSection> = menuSections(
      readDashboardSource("Pages/Incidents/View/SideMenu.tsx"),
    );
    const alertMenu: Array<MenuSection> = menuSections(
      readDashboardSource("Pages/Alerts/View/SideMenu.tsx"),
    );
    const entriesOf: (menu: Array<MenuSection>) => Array<string> = (
      menu: Array<MenuSection>,
    ): Array<string> => {
      return menu.flatMap((menuSection: MenuSection): Array<string> => {
        return menuSection.items;
      });
    };

    expect(entriesOf(incidentMenu)).toContain("On-Call Executions");
    // The alert menu names the page as the incident menu does.
    expect(entriesOf(alertMenu)).toContain("On-Call Executions");
    expect(sectionByTitle(policyMenu(), "Logs").items).toContain(
      "Execution Logs",
    );
    expect(sectionByTitle(onCallDutyMenu(), "Advanced").items).toContain(
      "Execution Logs",
    );
    expect(
      readCommonSource("UI/Components/OnCallDirectPage/DirectPageLabel.tsx"),
    ).toContain('DIRECT_PAGE_LABEL: string = translationKey("Direct page")');
    expect(statusTable()).toContain(
      "- **On-Call → Advanced → Execution Logs**, for every policy, with direct pages from workflows and chat listed as **Direct page**;",
    );
    expect(statusTable()).toContain(
      "- the **On-Call Executions** page of an incident or an alert.",
    );
  });

  it("names the timeline's button, title and columns - how each page reached its person among them - and the line for a schedule with nobody on call", () => {
    const table: string = readDashboardSource(
      "Components/OnCallPolicy/ExecutionLogs/ExecutionLogsTable.tsx",
    );
    const timeline: string = readDashboardSource(
      "Components/OnCallPolicy/ExecutionLogs/ExecutionLogsTimelineTable.tsx",
    );

    expect(table).toContain('viewButtonText={translationKey("View Timeline")}');
    expect(table).toContain('title: "View Status Message"');
    expect(table).toContain('title: "Acknowledged By"');
    expect(timeline).toContain('translationKey("Execution Timeline")');

    for (const column of [
      "Escalation Rule",
      "Notification Sent To",
      "Schedule",
      "Status",
    ]) {
      expect(timeline).toContain(`title: "${column}"`);
    }

    expect(timeline).toContain('text="No one was on call"');

    /*
     * "Notified Via" (#6585): the channels each page went out by, by the
     * names its chips give them.
     */
    const notifiedVia: string = readDashboardSource(
      "Components/OnCallPolicy/ExecutionLogs/NotifiedVia.tsx",
    );

    expect(timeline).toContain("title: NOTIFIED_VIA_TITLE,");
    expect(notifiedVia).toContain(
      'NOTIFIED_VIA_TITLE: string = translationKey("Notified Via")',
    );

    for (const label of ["Phone call", "SMS", "Email", "Push notification"]) {
      expect(notifiedVia).toContain(`translationKey("${label}")`);
    }

    expect(statusTable()).toContain(
      "**View Timeline** opens its **Execution Timeline**: each escalation rule, who it paged, through which schedule, and how each page ended. **Notified Via** shows how each page reached its person: phone call, SMS, email, push notification and so on. A schedule with nobody on call shows **No one was on call** instead of a person.",
    );
  });

  it("says why a Skipped row skipped someone who is away", () => {
    expect(OnCallDutyExecutionLogTimelineStatus.Skipped).toBe("Skipped");
    expect(AWAY_TIMELINE_MESSAGE_PREFIX).toBe(
      "Skipped because this user is away until ",
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "a **Skipped** row's status message says why, such as someone away with nobody to cover.",
    );
  });
});

// ---- Archiving and deleting a policy --------------------------------------------

describe("archiving and deleting a policy", () => {
  const archiveCopy: string = readDashboardSource(
    "Components/Archive/ResourceArchiveCopy.ts",
  );
  const policyCopy: string = archiveCopy.slice(
    archiveCopy.indexOf("ON_CALL_POLICY_ARCHIVE_COPY"),
  );

  it("says what an archived policy does, as the archive copy does", () => {
    expect(policyCopy).toContain(
      "Archived on-call policies page no one - incidents and alerts that use them, including any escalating now, skip them - and are hidden from the On-Call Policies list.",
    );
    expect(
      readDashboardSource(
        "Components/TelemetryResource/ArchiveResourceCard.tsx",
      ),
    ).toContain('title: isArchived ? "Unarchive" : "Archive"');
    expect(english(ON_CALL_POLICIES)).toContain(
      "- An archived policy pages no one. Incidents and alerts that use it skip it, and a run that is still escalating stops at its next step.",
    );
  });

  it("records the runs an archived policy refused or stopped", () => {
    expect(ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE).toContain(
      "Not executed: this on-call policy is archived",
    );
    expect(ON_CALL_POLICY_ARCHIVED_EXECUTION_STOPPED_MESSAGE).toContain(
      "Execution stopped because the on-call policy was archived.",
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      "an archived policy stays on the incidents and alerts that use it, and pages nobody, and its execution log says it was not executed.",
    );
  });

  it("unarchives from Archived Policies", () => {
    expect(sectionByTitle(onCallDutyMenu(), "Advanced").items).toContain(
      "Archived Policies",
    );
    expect(
      readCommonSource("UI/Components/BulkUpdate/BulkArchiveActions.tsx"),
    ).toContain('title: "Unarchive"');
    expect(english(ON_CALL_POLICIES)).toContain(
      "- It leaves the **On-Call Policies** list for **On-Call → Advanced → Archived Policies**, where **Unarchive** puts it back in service.",
    );
  });

  it("deletes a policy with its escalation rules and overrides, and suggests archiving from the list", () => {
    expect(sectionByTitle(policyMenu(), "Advanced").items).toContain(
      "Delete Policy",
    );
    expect(archiveCopy).toContain(
      "To take it off this list and keep everything, archive it instead.",
    );
    expect(
      readDashboardSource("Pages/OnCallDuty/OnCallDutyPolicies.tsx"),
    ).toContain("deleteConfirmationWarning={ARCHIVE_INSTEAD_OF_DELETE}");
    expect(english(ON_CALL_POLICIES)).toContain(
      "The list's delete asks first, and suggests archiving instead.",
    );
  });
});

// ---- Roles, plans and the API ----------------------------------------------------

describe("who can change a policy, and the policy API", () => {
  const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
  const custom: Array<Permission> = [
    Permission.CreateProjectOnCallDutyPolicy,
    Permission.EditProjectOnCallDutyPolicy,
    Permission.DeleteProjectOnCallDutyPolicy,
    Permission.ReadProjectOnCallDutyPolicy,
  ];

  it("names the roles that change and read policies, and the custom permissions", () => {
    const changers: Array<string> = roleTitles(
      policy.createRecordPermissions,
      custom,
    );

    expect(changers).toEqual(
      roleTitles(policy.updateRecordPermissions, custom),
    );
    expect(changers).toEqual(
      roleTitles(policy.deleteRecordPermissions, custom),
    );

    const readersOnly: Array<string> = roleTitles(
      policy.readRecordPermissions,
      custom,
    ).filter((title: string): boolean => {
      return !changers.includes(title);
    });

    expect([...changers, ...readersOnly].sort()).toEqual(
      [...ROLE_NAMES].sort(),
    );
    expect(english(ON_CALL_POLICIES)).toContain(
      `${listed(changers)} can create, change and delete policies; ${listed(readersOnly)} can read them. In a custom role, the permissions are ${listed(permissionTitles(custom))}`,
    );
  });

  it("needs Growth for owners and custom fields", () => {
    for (const model of [
      new OnCallDutyPolicyOwnerUser(),
      new OnCallDutyPolicyOwnerTeam(),
      new OnCallDutyPolicyCustomField(),
    ] as Array<DatabaseBaseModel>) {
      expect({ table: model.tableName, plan: model.createBillingPlan }).toEqual(
        {
          table: model.tableName,
          plan: PlanType.Growth,
        },
      );
    }

    expect(english(ON_CALL_POLICIES)).toContain(
      "Adding owners and custom fields needs the **Growth** plan on OneUptime Cloud.",
    );
  });

  it("names the resource route and the Terraform resource", () => {
    const route: string = policy.crudApiPath?.toString() || "";

    expect(route).toBe("/on-call-duty-policy");
    expect(
      readPackageFile(
        "E2E/Terraform/e2e-tests/tests/31-on-call-duty-policy-crud/main.tf",
      ),
    ).toContain('resource "oneuptime_on_call_policy"');
    expect(english(ON_CALL_POLICIES)).toContain(
      `On-call policies are the \`/api${route}\` resource, and the \`oneuptime_on_call_policy\` resource in Terraform:`,
    );
  });

  it("maps each setting to a column of the policy", () => {
    const rows: Array<Array<string>> = tableRows(
      section(english(ON_CALL_POLICIES), "## API and Terraform"),
    ).map(tableCells);

    expect(rows.length).toBe(7);

    for (const row of rows) {
      const column: string = (row[1] || "").replace(/`/g, "");

      expect({
        column,
        known: Boolean(policy.getTableColumnMetadata(column)),
      }).toEqual({ column, known: true });
    }
  });
});

// ---- User overrides ---------------------------------------------------------------

describe("user overrides", () => {
  const formTitles: Array<string> = Array.from(
    USER_OVERRIDE_FORM.matchAll(/^\s+title:\s*"([^"]+)"/gm),
  ).map((match: RegExpMatchArray): string => {
    return match[1] as string;
  });

  it("asks who is away, who covers, and when, in that order", () => {
    expect(formTitles).toEqual([
      "Who is away?",
      "Who covers?",
      "Starts",
      "Ends",
    ]);
    // Said when adding one; an edit says what it may change instead.
    expect(USER_OVERRIDE_FORM).toContain(
      ': "It starts now unless you pick another time.",',
    );
    expect(USER_OVERRIDE_FORM).toContain('"Next person in the rotation"');
    expect(english(USER_OVERRIDES)).toContain(
      "**Starts** is now unless you pick another time.",
    );
    expect(english(USER_OVERRIDES)).toContain(
      "Leave **Who covers?** on **Next person in the rotation** to skip them",
    );
  });

  it("starts Who is away? as you", () => {
    expect(USER_OVERRIDE_FORM).toContain(
      "readPersonId(options?.awayUserId) || currentUserId;",
    );
    expect(english(USER_OVERRIDES)).toContain(
      "**Who is away?** starts as you, because booking your own time off is the most common case.",
    );
  });

  it("names the table's columns and the two cards", () => {
    for (const column of ["Away", "Covered by", "Starts", "Ends"]) {
      expect(USER_OVERRIDE_TABLE).toContain(`title: "${column}"`);
    }

    expect(USER_OVERRIDE_TABLE).toContain('? "On-Call Policy User Overrides"');
    expect(USER_OVERRIDE_TABLE).toContain(': "Global User Overrides"');

    const placement: Array<string> = firstColumn(
      section(english(USER_OVERRIDES), "## Every policy, or one"),
    );

    expect(
      tableRows(
        section(english(USER_OVERRIDES), "## Every policy, or one"),
      ).map((row: string): string => {
        return tableCells(row)[1] || "";
      }),
    ).toEqual([
      "**Global User Overrides**",
      "**On-Call Policy User Overrides**",
    ]);
    // The global page is under Schedules since #9701.
    expect(placement).toEqual([
      "**On-Call → Schedules → User Overrides**",
      "A policy's **User Overrides**",
    ]);
    expect(english(USER_OVERRIDES)).toContain(
      "Each override is a row: **Away**, **Covered by**, **Starts** and **Ends**",
    );
  });

  it("lets a policy's own override win over a global one, and one that names a cover win over a skip", () => {
    const at: Date = new Date("2026-10-15T09:00:00Z");
    const record: (
      policy: string | null,
      cover: string | null,
    ) => UserOverrideRecord = (
      policy: string | null,
      cover: string | null,
    ): UserOverrideRecord => {
      return {
        overrideUserId: "away",
        routeAlertsToUserId: cover,
        startsAt: at,
        endsAt: at,
        onCallDutyPolicyId: policy,
      };
    };

    expect(
      [
        record(null, null),
        record(null, "cover"),
        record("policy", null),
        record("policy", "cover"),
      ].map((override: UserOverrideRecord): number => {
        return UserOverrideUtil.getPrecedence(override);
      }),
    ).toEqual([3, 2, 1, 0]);
    expect(english(USER_OVERRIDES)).toContain(
      "A policy's own override may overlap a global one for the same person: on that policy, the policy's own one is used while both apply, and the form says so.",
    );
    expect(english(USER_OVERRIDES)).toContain(
      "one that names who covers over a skip, then the one that starts first, then the one added first.",
    );
  });

  /*
   * Issue #7630: two overrides of one person may not overlap in one scope -
   * both on a policy, or both global. The server refuses the second one,
   * added or moved, under the project's lock on override times, naming the
   * one it overlaps; the form says so as soon as the times are picked, with
   * Edit that override. Back to back is no overlap, and a policy's own
   * override over a global one is allowed.
   */
  it("refuses two overrides of one person that overlap on one policy, or both globally, as the rule, the service and the form hold it", () => {
    const at: (hour: number) => Date = (hour: number): Date => {
      return new Date(Date.UTC(2026, 11, 22, hour));
    };
    const override: (
      policy: string | null,
      from: number,
      until: number,
    ) => UserOverrideTimes = (
      policy: string | null,
      from: number,
      until: number,
    ): UserOverrideTimes => {
      return {
        overrideUserId: "away",
        routeAlertsToUserId: "cover",
        onCallDutyPolicyId: policy,
        startsAt: at(from),
        endsAt: at(until),
      };
    };

    // On one policy, and both global: refused.
    expect(
      UserOverrideOverlap.isConflict(
        override("policy", 9, 17),
        override("policy", 13, 19),
      ),
    ).toBe(true);
    expect(
      UserOverrideOverlap.isConflict(
        override(null, 9, 17),
        override(null, 13, 19),
      ),
    ).toBe(true);
    // Back to back: one ends as the next one starts.
    expect(
      UserOverrideOverlap.isConflict(
        override("policy", 9, 17),
        override("policy", 17, 19),
      ),
    ).toBe(false);
    // A policy's own over a global one: allowed, and said.
    expect(
      UserOverrideOverlap.isConflict(
        override("policy", 9, 17),
        override(null, 13, 19),
      ),
    ).toBe(false);
    expect(
      UserOverrideOverlap.getOtherScopeOverlaps(override("policy", 9, 17), [
        override(null, 13, 19),
      ]),
    ).toHaveLength(1);

    const service: string = readCommonSource(
      "Server/Services/OnCallDutyPolicyUserOverrideService.ts",
    );

    expect(service).toContain("protected override async getCreateLimit(");
    expect(service).toContain("protected override async getUpdateLimit(");
    expect(service).toContain("UserOverrideOverlap.getConflictSentence({");
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/UserOverrides/UserOverrideOverlapNotice.tsx",
      ),
    ).toContain('translationKey("Edit that override")');
    // Skip until... says it beside its times too (issue #7898).
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/OnCallScheduleLayer/SkipLayerUserModal.tsx",
      ),
    ).toContain("<UserOverrideOverlapNotice");

    const page: string = english(USER_OVERRIDES);

    expect(page).toContain(
      "Two overrides for the same person cannot overlap on the same policy, or when both are global. The form, and **Skip until…** on a schedule's layers, say so beside the times as soon as they are picked, with **Edit that override** to change that one instead. One can end as the next one starts.",
    );
    expect(page).toContain(
      "So is one that overlaps another override for the same person on the same policy, or when both are global: the refusal names the one it overlaps.",
    );
  });

  /*
   * Overlaps saved before the rule are left as they were. Where two
   * overlap, the one used is the one paging and the schedules follow
   * (compareUse): one that names who covers over a skip, then the one that
   * starts first, then the one added first. The lists mark both.
   */
  it("marks overlaps saved before the rule, and says which one is used, in the order paging follows", () => {
    const base: UserOverrideTimes = {
      overrideUserId: "away",
      routeAlertsToUserId: "cover",
      onCallDutyPolicyId: "policy",
      startsAt: new Date("2026-12-22T09:00:00Z"),
      endsAt: new Date("2026-12-22T17:00:00Z"),
      createdAt: new Date("2026-12-01T00:00:00Z"),
    };
    const skip: UserOverrideTimes = { ...base, routeAlertsToUserId: null };
    const later: UserOverrideTimes = {
      ...base,
      startsAt: new Date("2026-12-22T10:00:00Z"),
    };
    const addedLater: UserOverrideTimes = {
      ...base,
      createdAt: new Date("2026-12-02T00:00:00Z"),
    };

    expect(UserOverrideOverlap.compareUse(base, skip)).toBeLessThan(0);
    expect(UserOverrideOverlap.compareUse(base, later)).toBeLessThan(0);
    expect(UserOverrideOverlap.compareUse(base, addedLater)).toBeLessThan(0);
    expect(UserOverrideOverlap.getUseReason(base, skip)).toBe(
      UserOverrideUseReason.NamesCover,
    );
    expect(UserOverrideOverlap.getUseReason(base, later)).toBe(
      UserOverrideUseReason.StartsFirst,
    );
    expect(UserOverrideOverlap.getUseReason(base, addedLater)).toBe(
      UserOverrideUseReason.AddedFirst,
    );
    expect(USER_OVERRIDE_OVERLAPS_LABEL).toBe("Overlaps");
    expect(english(USER_OVERRIDES)).toContain(
      "Overrides that overlapped before this rule are left as they are. Both are marked **Overlaps**, which says which one is used: one that names who covers over a skip, then the one that starts first, then the one added first.",
    );

    // Shortening one adds no time, so the rule does not hold it back.
    expect(
      UserOverrideOverlap.addsTime(
        { startsAt: base.startsAt, endsAt: base.endsAt },
        {
          startsAt: base.startsAt,
          endsAt: new Date("2026-12-22T12:00:00Z"),
        },
      ),
    ).toBe(false);
    expect(
      UserOverrideOverlap.addsTime(
        { startsAt: base.startsAt, endsAt: base.endsAt },
        {
          startsAt: base.startsAt,
          endsAt: new Date("2026-12-22T18:00:00Z"),
        },
      ),
    ).toBe(true);
    expect(english(USER_OVERRIDES)).toContain(
      "Either one can still be shortened, or ended with **End Now**: only a change that adds time is held to the rule.",
    );
  });

  /*
   * Issue #7631: an override is edited in place. Who covers and both
   * times can change - who is away and the policy cannot (no update
   * permission on their columns) - an ended override cannot change, nor the
   * start of one that has started, and a time moved is never moved into
   * the past (UserOverrideEdit, which the service and the form share).
   */
  it("edits an override as the model, the edit rule and the form hold it", () => {
    const override: OnCallDutyPolicyUserOverride =
      new OnCallDutyPolicyUserOverride();
    const updatable: (column: string) => boolean = (
      column: string,
    ): boolean => {
      return (
        (override.getColumnAccessControlFor(column)?.update || []).length > 0
      );
    };

    expect(
      [
        "routeAlertsToUserId",
        "startsAt",
        "endsAt",
        "overrideUserId",
        "onCallDutyPolicyId",
      ].map(updatable),
    ).toEqual([true, true, true, false, false]);

    const now: Date = new Date("2026-12-22T12:00:00Z");
    const inForce: { startsAt: Date; endsAt: Date } = {
      startsAt: new Date("2026-12-22T09:00:00Z"),
      endsAt: new Date("2026-12-22T17:00:00Z"),
    };
    const upcoming: { startsAt: Date; endsAt: Date } = {
      startsAt: new Date("2026-12-23T09:00:00Z"),
      endsAt: new Date("2026-12-23T17:00:00Z"),
    };
    const ended: { startsAt: Date; endsAt: Date } = {
      startsAt: new Date("2026-12-21T09:00:00Z"),
      endsAt: new Date("2026-12-21T17:00:00Z"),
    };

    expect(
      UserOverrideEdit.getRefusal({
        saved: ended,
        change: { endsAt: new Date("2026-12-24T09:00:00Z") },
        now: now,
      }),
    ).toBe(USER_OVERRIDE_ENDED_REFUSAL);
    expect(
      UserOverrideEdit.getRefusal({
        saved: inForce,
        change: { startsAt: new Date("2026-12-22T13:00:00Z") },
        now: now,
      }),
    ).toBe(USER_OVERRIDE_STARTED_REFUSAL);
    // Ending it now: the current minute is allowed.
    expect(
      UserOverrideEdit.getRefusal({
        saved: inForce,
        change: { endsAt: now },
        now: now,
      }),
    ).toBeNull();
    expect(
      UserOverrideEdit.getRefusal({
        saved: inForce,
        change: { endsAt: new Date("2026-12-22T11:00:00Z") },
        now: now,
      }),
    ).toBe(USER_OVERRIDE_END_IN_PAST_REFUSAL);
    expect(
      UserOverrideEdit.getRefusal({
        saved: upcoming,
        change: { startsAt: new Date("2026-12-22T11:00:00Z") },
        now: now,
      }),
    ).toBe(USER_OVERRIDE_START_IN_PAST_REFUSAL);
    expect(
      UserOverrideEdit.getRefusal({
        saved: upcoming,
        change: {
          startsAt: new Date("2026-12-23T08:00:00Z"),
          endsAt: new Date("2026-12-23T18:00:00Z"),
        },
        now: now,
      }),
    ).toBeNull();

    // Each row's own Edit, locked on an override that has ended.
    expect(USER_OVERRIDE_TABLE).toContain('title: "Edit",');
    expect(USER_OVERRIDE_TABLE).toContain(
      "return USER_OVERRIDE_ENDED_REFUSAL;",
    );
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/OnCallScheduleLayer/ActiveOverridesCard.tsx",
      ),
    ).toContain('dataTestId="active-override-edit"');

    const page: string = english(USER_OVERRIDES);

    expect(page).toContain(
      "Click **Edit** on an override's row, on either **User Overrides** page or in the list of user overrides on a schedule's **Layers** page.",
    );
    expect(page).toContain(
      "- **Who covers?** can change until the override ends. Set it back to **Next person in the rotation** to skip the person instead.",
    );
    expect(page).toContain(
      "- **Starts** can move until the override starts, and then stays as it is. **Ends** can move until the override ends: to end it now, use **End Now**. Neither can be moved into the past.",
    );
    expect(page).toContain(
      "- **Who is away?** cannot change. For somebody else, add a new override.",
    );
    expect(page).toContain(
      "An override that has ended cannot be changed: its **Edit** is locked and says why.",
    );
    expect(page).not.toContain("An override cannot be edited");
  });

  /*
   * Issue #7899: End Now ends an override under way at once, from its
   * row's menu, the schedule's list of overrides and its edit form, asking
   * first. One that has not started has nothing to end; the API ends one
   * at the server's clock.
   */
  it("ends an override under way early, as End Now, its route and the rule hold it", () => {
    const now: Date = new Date("2026-12-22T12:00:30Z");
    const inForce: { startsAt: Date; endsAt: Date } = {
      startsAt: new Date("2026-12-22T09:00:00Z"),
      endsAt: new Date("2026-12-22T17:00:00Z"),
    };
    const upcoming: { startsAt: Date; endsAt: Date } = {
      startsAt: new Date("2026-12-23T09:00:00Z"),
      endsAt: new Date("2026-12-23T17:00:00Z"),
    };
    const ended: { startsAt: Date; endsAt: Date } = {
      startsAt: new Date("2026-12-21T09:00:00Z"),
      endsAt: new Date("2026-12-21T17:00:00Z"),
    };

    // At the start of the current minute, which an edit may set too.
    expect(UserOverrideEdit.getEndNow(inForce, now)?.toISOString()).toBe(
      "2026-12-22T12:00:00.000Z",
    );
    expect(UserOverrideEdit.getEndNowRefusal(upcoming, now)).toBe(
      USER_OVERRIDE_END_NOW_NOT_STARTED_REFUSAL,
    );
    expect(UserOverrideEdit.getEndNowRefusal(ended, now)).toBe(
      USER_OVERRIDE_ENDED_REFUSAL,
    );
    expect(USER_OVERRIDE_END_NOW_NOT_STARTED_REFUSAL).toContain(
      "To call it off, delete it.",
    );

    const endNow: string = readDashboardSource(
      "Components/OnCallPolicy/UserOverrides/UserOverrideEndNow.tsx",
    );
    expect(endNow).toContain('translationKey("End Now")');
    // In the row's menu, beside it on the schedule, under Ends in its form.
    expect(USER_OVERRIDE_TABLE).toContain(
      "title: USER_OVERRIDE_END_NOW_ACTION,",
    );
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/OnCallScheduleLayer/ActiveOverridesCard.tsx",
      ),
    ).toContain('dataTestId="active-override-end-now"');
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/UserOverrides/UserOverrideFormModal.tsx",
      ),
    ).toContain('dataTestId="user-override-end-now"');

    expect(USER_OVERRIDE_END_NOW_ROUTE).toBe("/:id/end-now");
    expect(
      readCommonSource("Server/API/OnCallDutyPolicyUserOverrideAPI.ts"),
    ).toContain("USER_OVERRIDE_END_NOW_ROUTE");

    const page: string = english(USER_OVERRIDES);

    expect(page).toContain("## End an override early");
    expect(page).toContain(
      "To bring someone back before their override ends, click **End Now**: in the override's row menu on either **User Overrides** page, beside it in the list of user overrides on a schedule's **Layers** page, or under **Ends** in its edit form. It asks first,",
    );
    expect(page).toContain(
      "**End Now** is offered only while an override is under way: one that has not started yet has nothing to end, so delete it instead.",
    );
    expect(page).toContain(
      "To end an override that is under way, send `POST /api/on-call-duty-policy-user-override/<override-id>/end-now`. It ends at the server's clock, and the answer gives its new `endsAt`.",
    );
  });

  it("follows only global overrides for a page sent without a policy", () => {
    const at: Date = new Date("2026-10-15T09:00:00Z");
    const global: UserOverrideRecord = {
      overrideUserId: "away",
      startsAt: at,
      endsAt: at,
    };
    const scoped: UserOverrideRecord = {
      ...global,
      onCallDutyPolicyId: "policy",
    };

    expect(UserOverrideUtil.isOverrideApplicable(global, null)).toBe(true);
    expect(UserOverrideUtil.isOverrideApplicable(scoped, null)).toBe(false);
    expect(UserOverrideUtil.isOverrideApplicable(scoped, "policy")).toBe(true);
    expect(english(USER_OVERRIDES)).toContain(
      "A page sent without a policy, from a workflow or from chat, follows the global overrides only.",
    );
  });

  it("does not chain overrides", () => {
    expect(
      readCommonSource("Types/OnCallDutyPolicy/UserOverrideUtil.ts"),
    ).toContain(
      "Overrides are non-transitive: an override must never act on a segment",
    );
    expect(english(USER_OVERRIDES)).toContain(
      "- Overrides do not chain. If the person covering is away too, they are still the one paged for the person they cover.",
    );
  });

  it("deletes the overrides of someone who leaves, on either side, that have not ended", () => {
    const leaving: string = readCommonSource(
      "Server/Services/TeamMemberService.ts",
    );
    const removal: string = leaving.slice(
      leaving.indexOf(
        "3. Not-yet-ended user overrides that name the user on either side.",
      ),
    );

    expect(removal.slice(0, 1800)).toContain("overrideUserId: userId,");
    expect(removal.slice(0, 1800)).toContain("routeAlertsToUserId: userId,");
    expect(removal.slice(0, 1800)).toContain(
      "endsAt: QueryHelper.greaterThan(now),",
    );
    expect(english(USER_OVERRIDES)).toContain(
      "When someone leaves the project, every override that names them and has not ended yet is deleted, on either side.",
    );
  });

  it("refuses an override whose away person and cover are the same, or that ends before it starts", () => {
    const service: string = readCommonSource(
      "Server/Services/OnCallDutyPolicyUserOverrideService.ts",
    );

    expect(service).toContain(
      '"Override user and route alerts to user cannot be the same"',
    );
    expect(service).toContain('"Start time must be before end time"');
    expect(english(USER_OVERRIDES)).toContain(
      "An override whose away person and cover are the same is refused, and so is one that ends before it starts.",
    );
  });

  it("names the roles and permissions of overrides, and the Growth plan", () => {
    const override: OnCallDutyPolicyUserOverride =
      new OnCallDutyPolicyUserOverride();
    const custom: Array<Permission> = [
      Permission.CreateOnCallDutyPolicyUserOverride,
      Permission.EditOnCallDutyPolicyUserOverride,
      Permission.DeleteOnCallDutyPolicyUserOverride,
      Permission.ReadOnCallDutyPolicyUserOverride,
      // A custom permission too, never a role's: its own paragraph names it.
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ];
    const changers: Array<string> = roleTitles(
      override.createRecordPermissions,
      custom,
    );
    const readersOnly: Array<string> = roleTitles(
      override.readRecordPermissions,
      custom,
    ).filter((title: string): boolean => {
      return !changers.includes(title);
    });

    expect(changers).toEqual(
      roleTitles(override.deleteRecordPermissions, custom),
    );
    expect(changers).toEqual(
      roleTitles(override.updateRecordPermissions, custom),
    );
    expect(override.createBillingPlan).toBe(PlanType.Growth);
    expect(english(USER_OVERRIDES)).toContain(
      `${listed(changers)} can add, edit and delete overrides; ${listed(readersOnly)} can see them. In a custom role, the permissions are ${listed(
        permissionTitles([
          Permission.CreateOnCallDutyPolicyUserOverride,
          Permission.EditOnCallDutyPolicyUserOverride,
          Permission.DeleteOnCallDutyPolicyUserOverride,
          Permission.ReadOnCallDutyPolicyUserOverride,
        ]),
      )}.`,
    );
    expect(english(USER_OVERRIDES)).toContain(
      "On OneUptime Cloud, user overrides need the **Growth** plan.",
    );
  });

  /*
   * Issue #5617: an override on a policy follows the policy's scope, and a
   * global one - every policy - takes the override permission over the
   * whole project. The service refuses it, and the global page locks Add
   * and Delete, with the words the page says.
   */
  it("says a global override takes the override permission over the whole project, as the service and the page hold it", () => {
    const service: string = readCommonSource(
      "Server/Services/OnCallDutyPolicyUserOverrideService.ts",
    );
    const access: string = readCommonSource(
      "Types/OnCallDutyPolicy/GlobalUserOverrideAccess.ts",
    );

    expect(service).toContain(
      'this.checkGlobalOverrideAccess(createBy.props, "create");',
    );
    expect(service).toContain(
      'this.checkGlobalOverrideAccess(updateBy.props, "update");',
    );
    expect(service).toContain(
      'this.checkGlobalOverrideAccess(deleteBy.props, "delete");',
    );
    expect(access).toContain("projectWideOnly: true,");
    expect(USER_OVERRIDE_TABLE).toContain(
      "createDisabledReason={addLock || undefined}",
    );
    expect(USER_OVERRIDE_TABLE).toContain("getDeleteDisabledReason={");

    const page: string = english(USER_OVERRIDES);

    expect(page).toContain(
      "An override on a policy follows the policy's scope.",
    );
    expect(page).toContain(
      "A global override applies to every policy, another team's included, so adding, editing or deleting one takes the override permission over the whole project.",
    );
    expect(page).toContain(
      "**Add User Override**, **Edit**, **End Now** and **Delete** on **On-Call → Schedules → User Overrides** are locked and say why",
    );
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/UserOverrides/GlobalUserOverrideLock.ts",
      ),
    ).toContain("[ModelAction.Update]: GLOBAL_USER_OVERRIDE_EDIT_REFUSAL,");
    expect(page).toContain(
      "an override with no `onCallDutyPolicyId` is refused for a permission limited to labels or to owned policies.",
    );
  });

  /*
   * Issue #9733: Manage On-Call Policy User Overrides for Own Team lets
   * people add, edit and delete the overrides of the people of the teams
   * that give it to them, and nobody else's. It is a custom permission, not
   * a role's; it writes overrides but does not read them; the service
   * refuses anyone else, and an API key, in no team, reaches nobody; the
   * pickers list those teams' people, and an override naming anyone else
   * has its buttons locked - Skip until... beside anyone else on a layer
   * too (#9884), and in the mobile app as on the Dashboard (#9883).
   */
  it("says Manage On-Call Policy User Overrides for Own Team reaches only the people of the teams given it, as the service and the pages hold it", () => {
    const override: OnCallDutyPolicyUserOverride =
      new OnCallDutyPolicyUserOverride();
    const team: Permission = Permission.ManageTeamOnCallDutyPolicyUserOverride;
    const props: PermissionProps | undefined =
      PermissionHelper.getAllPermissionProps().find(
        (candidate: PermissionProps): boolean => {
          return candidate.permission === team;
        },
      );

    expect(props?.isAssignableToTenant).toBe(true);
    expect(props?.isRolePermission).toBe(false);
    expect(override.createRecordPermissions).toContain(team);
    expect(override.updateRecordPermissions).toContain(team);
    expect(override.deleteRecordPermissions).toContain(team);
    expect(override.readRecordPermissions).not.toContain(team);
    expect(override.readRecordPermissions).toContain(Permission.OnCallViewer);

    const service: string = readCommonSource(
      "Server/Services/OnCallDutyPolicyUserOverrideService.ts",
    );

    expect(service).toContain(
      "UserOverrideTeamAccess.reachesEveryone(held, modelPermissions)",
    );
    expect(service).toContain("USER_OVERRIDE_TEAM_NO_TEAM_REFUSAL,");
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/UserOverrides/UserOverrideForm.ts",
      ),
    ).toContain("onlyMembersOfTeamIds: teamLimit.teamIds,");
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/UserOverrides/UserOverrideTable.tsx",
      ),
    ).toContain("return getUserOverrideTeamLock({");

    const page: string = english(USER_OVERRIDES);

    expect(page).toContain(
      `give it **${PermissionHelper.getTitle(team)}**, directly or through a custom role.`,
    );
    expect(page).toContain(
      "the person who is away and the person who covers are each in one of their teams given this permission; their other teams do not count.",
    );
    expect(page).toContain(
      "**Who is away?** and **Who covers?** list only those teams' people and say why, and **Edit**, **End Now** and **Delete** are locked, saying why, on an override that names anyone else.",
    );

    // Skip until... on a layer (#9884), and the mobile app's screens (#9883).
    expect(page).toContain(
      "**Skip until…** on a schedule's layers is locked beside anyone else, saying why, and the mobile app lists and locks the same way.",
    );
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/OnCallScheduleLayer/Layers.tsx",
      ),
    ).toContain("getUserOverrideTeamAwayLock({");
    expect(
      readPackageFile("MobileApp/src/screens/CreateOnCallOverrideScreen.tsx"),
    ).toContain("getOverrideTeamHint(teamPeople.teamNames)");
    expect(
      readPackageFile("MobileApp/src/screens/OnCallOverridesScreen.tsx"),
    ).toContain("return getOverrideTeamLock({");
    expect(
      readPackageFile("MobileApp/src/screens/EditOnCallOverrideScreen.tsx"),
    ).toContain('testID="edit-override-team-locked"');
    expect(page).toContain(
      `To see the overrides, they still need **${PermissionHelper.getTitle(
        Permission.ReadOnCallDutyPolicyUserOverride,
      )}**, or a role that has it, such as **${PermissionHelper.getTitle(
        Permission.OnCallViewer,
      )}**.`,
    );
    expect(page).toContain(
      "an API key, which is in no team, reaches nobody with it.",
    );
    expect(page).toContain(
      `Someone who also holds **${PermissionHelper.getTitle(
        Permission.OnCallMember,
      )}**, or another permission that reaches everyone, is not limited by it.`,
    );
  });

  /*
   * The shortcuts that add a global override - Skip until... on a layer,
   * Get cover on an upcoming shift and the mobile app's cover sheet - ask
   * the server, for a team whose role covers only some policies, which
   * policies it may cover (POST .../add-access, getAddAccess running a
   * create's checks), offer those with one override on each, and lock by
   * the same rule only where it allows none.
   */
  it("says Skip until…, Get cover and the mobile app's cover offer the policies a narrower role may cover, as their code does", () => {
    expect(
      readCommonSource("Server/API/OnCallDutyPolicyUserOverrideAPI.ts"),
    ).toContain("USER_OVERRIDE_ADD_ACCESS_ROUTE");
    expect(
      readCommonSource("Types/OnCallDutyPolicy/UserOverrideAddAccess.ts"),
    ).toContain(
      'export const USER_OVERRIDE_ADD_ACCESS_ROUTE: string = "/add-access";',
    );
    expect(
      readCommonSource(
        "Server/Services/OnCallDutyPolicyUserOverrideService.ts",
      ),
    ).toContain("await this.checkCallerMayCreate({");

    const policies: string = readDashboardSource(
      "Components/OnCallPolicy/UserOverrides/UserOverridePolicies.ts",
    );

    expect(policies).toContain(
      '"/on-call-duty-policy-user-override/add-access"',
    );
    expect(policies).toContain("export const addUserOverrideOnPolicies");
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/UserOverrides/GlobalUserOverrideLock.ts",
      ),
    ).toContain("GlobalUserOverrideShortcutKind.SomePolicies");
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/OnCallScheduleLayer/Layers.tsx",
      ),
    ).toContain(
      "policies={isSkipOnSomePolicies ? skipPolicies || [] : undefined}",
    );
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/OnCallScheduleLayer/SkipLayerUserModal.tsx",
      ),
    ).toContain('title: "On-call policies",');
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/CalendarFeed/UpcomingShiftRow.tsx",
      ),
    ).toContain("coverPolicies = getPoliciesToOffer({");

    const screen: string = readPackageFile(
      "MobileApp/src/screens/CreateOnCallOverrideScreen.tsx",
    );

    expect(screen).toContain("useCoverPolicies({");
    expect(screen).toContain("onCallDutyPolicyId: policy.policyId,");
    expect(readPackageFile("MobileApp/src/api/onCallOverrides.ts")).toContain(
      '"/api/on-call-duty-policy-user-override/add-access"',
    );

    const page: string = english(USER_OVERRIDES);

    expect(page).toContain(
      "**Skip until…** on a schedule's layers and **Get cover** on your upcoming shifts, which add global overrides, offer instead the policies you may cover, one override on each, and so does the mobile app's cover; where you may cover none of them, they are locked and say why.",
    );
    expect(page).toContain(
      "**Skip until…**, **Get cover** and the mobile app then offer only the policies you may cover, and are locked where you may cover none of them.",
    );
  });

  it("shows whose shift is covered on the Schedule Timeline only to people who can read overrides", () => {
    expect(
      readCommonSource("Server/API/OnCallScheduleTimelineAPI.ts"),
    ).toContain("export function canReadUserOverrides(");
    expect(english(USER_OVERRIDES)).toContain(
      "On the **Schedule Timeline**, only people who can read overrides see whose shift is being covered.",
    );
  });

  it("names the API resource and the fields an override needs", () => {
    const override: OnCallDutyPolicyUserOverride =
      new OnCallDutyPolicyUserOverride();
    const required: (column: string) => boolean | undefined = (
      column: string,
    ): boolean | undefined => {
      return override.getTableColumnMetadata(column)?.required;
    };

    expect(override.crudApiPath?.toString()).toBe(
      "/on-call-duty-policy-user-override",
    );
    expect(required("overrideUserId")).toBe(true);
    expect(required("startsAt")).toBe(true);
    expect(required("endsAt")).toBe(true);
    expect(required("routeAlertsToUserId")).toBe(false);
    expect(required("onCallDutyPolicyId")).toBe(false);
    expect(english(USER_OVERRIDES)).toContain(
      "User overrides are the `/api/on-call-duty-policy-user-override` resource:",
    );
  });

  /*
   * A change is the resource's own update - PUT on the record, the fields
   * in `data` - checked by the same rule as the form (UserOverrideEdit),
   * with who is away and the policy left as they are.
   */
  it("says how the API changes an override, and what it refuses, as the service holds it", () => {
    expect(readCommonSource("Server/API/BaseAPI.ts")).toContain(
      "router.put(\n      `${new this.entityType().getCrudApiPath()?.toString()}/:id`,",
    );

    const service: string = readCommonSource(
      "Server/Services/OnCallDutyPolicyUserOverrideService.ts",
    );

    expect(service).toContain("UserOverrideEdit.getRefusal({");

    expect(english(USER_OVERRIDES)).toContain(
      "To change an override, send `PUT /api/on-call-duty-policy-user-override/<override-id>` with the fields to change in `data`: `routeAlertsToUserId` (`null` to skip the person instead), `startsAt` and `endsAt`. `overrideUserId` and `onCallDutyPolicyId` cannot change. An override that has ended cannot be changed, nor can the start of one that has started, and a time that is changed cannot be moved into the past.",
    );
  });
});

// ---- Readiness ---------------------------------------------------------------------

describe("readiness", () => {
  it("names the statuses, the tiles and the card as the page draws them", () => {
    expect(READINESS_PAGE).toContain('Ready: translationKey("Ready")');
    expect(READINESS_PAGE).toContain(
      'PartiallyReady: translationKey("Needs setup")',
    );
    expect(READINESS_PAGE).toContain(
      'NotReachable: translationKey("Unreachable")',
    );
    expect(READINESS_PAGE).toContain('title="On-call readiness"');

    for (const tile of [
      '"Responders"',
      '"Ready"',
      '"Needs setup"',
      '"Unreachable"',
    ]) {
      expect(READINESS_PAGE).toContain(tile);
    }

    expect(
      firstColumn(
        section(
          english(READINESS_AND_REPORTS),
          "## How a status is worked out",
        ),
      ),
    ).toEqual(["**Ready**", "**Needs setup**", "**Unreachable**"]);
    expect(english(READINESS_AND_REPORTS)).toContain(
      "Above the list, the tiles count **Responders**, **Ready**, **Needs setup** and **Unreachable**.",
    );
  });

  it("works a status out as the service does", () => {
    const logic: string = READINESS_SERVICE.slice(
      READINESS_SERVICE.indexOf(
        "let status: ReadinessStatus = ReadinessStatus.Ready;",
      ),
    );

    /*
     * Usable methods whose last pages were all not delivered reach nobody
     * (#12946): with no other, Unreachable; with another, Needs setup.
     */
    expect(logic.slice(0, 400)).toContain(
      "if (!isProjectMember || delivery.reachingMethods.length === 0) {\n      status = ReadinessStatus.NotReachable;",
    );
    expect(logic.slice(0, 400)).toContain(
      "} else if (\n      uncoveredCells.length > 0 ||\n      delivery.undeliveredMethods.length > 0\n    ) {\n      status = ReadinessStatus.PartiallyReady;",
    );
    // A cell with no rule that is muted on purpose is not a gap.
    expect(READINESS_SERVICE).toContain(
      "return !cell.hasRule && !cell.isOptOut;",
    );
    // Usable: verified, on a channel the project has on.
    expect(READINESS_SERVICE).toContain(
      "return this.isChannelEnabled(method.methodType, inputs.projectSettings);",
    );
    expect(english(READINESS_AND_REPORTS)).toContain(
      "A rule that turns a severity off on purpose is not a gap.",
    );
  });

  it("counts a gap on each of the four tabs of personal on-call rules", () => {
    expect(ON_CALL_RULE_KINDS).toEqual([
      OnCallRuleKind.Incidents,
      OnCallRuleKind.IncidentEpisodes,
      OnCallRuleKind.Alerts,
      OnCallRuleKind.AlertEpisodes,
    ]);

    for (const ruleType of [
      "ON_CALL_EXECUTED_INCIDENT,",
      "ON_CALL_EXECUTED_INCIDENT_EPISODE,",
      "ON_CALL_EXECUTED_ALERT,",
      "ON_CALL_EXECUTED_ALERT_EPISODE,",
    ]) {
      expect(READINESS_SERVICE).toContain(
        `ruleType: NotificationRuleType.${ruleType}`,
      );
    }

    expect(english(READINESS_AND_REPORTS)).toContain(
      "A gap is a severity with no rule, on the incidents, incident episodes, alerts or alert episodes tab.",
    );
  });

  it("adds every kind of responder the page lists, and says how each was reached", () => {
    expect(READINESS_SERVICE).toContain(
      "addResponder(row.userId, ResponderSource.Direct);",
    );
    expect(READINESS_SERVICE).toContain(
      "addResponder(row.userId, ResponderSource.Team, row.teamId);",
    );
    expect(READINESS_SERVICE).toContain(
      "addResponder(row.userId, ResponderSource.Schedule);",
    );
    expect(READINESS_SERVICE).toContain(
      "addResponder(row.routeAlertsToUserId, ResponderSource.Override);",
    );
    expect(READINESS_TYPES).toContain(
      '  Direct = "Direct",\n  Team = "Team",\n  Schedule = "Schedule",\n  Override = "Override",',
    );
    /*
     * A team that pages them is named in Reached via (there is no Teams
     * column of its own); every other source keeps its word.
     */
    expect(READINESS_PAGE).toContain(
      'if (source === "Team" && row.readiness.teams.length > 0) {',
    );
    expect(READINESS_PAGE).toContain("text: team.name,");
    expect(english(READINESS_AND_REPORTS)).toContain(
      "| **Reached via** | How the policies reach them: each team that pages them through an escalation rule, by its name, or **Direct**, **Schedule** or **Override**. |",
    );
  });

  it("names the table's columns and the filters as the page has them", () => {
    const columns: string = READINESS_PAGE.slice(
      READINESS_PAGE.indexOf("const columns: Array<Column<ResponderRow>> = ["),
    );

    for (const column of [
      "Responder",
      "Status",
      "Channels",
      "Coverage",
      "Reached via",
    ]) {
      expect(columns).toContain(`title: "${column}"`);
    }
    expect(columns).not.toContain('title: "Teams"');

    expect(
      firstColumn(
        section(english(READINESS_AND_REPORTS), "## The Readiness page"),
      ),
    ).toEqual([
      "**Responder**",
      "**Status**",
      "**Channels**",
      "**Coverage**",
      "**Reached via**",
    ]);

    const filters: string = READINESS_PAGE.slice(
      READINESS_PAGE.indexOf("const filters: Array<Filter<ResponderRow>>"),
      READINESS_PAGE.indexOf("const columns: Array<Column<ResponderRow>> = ["),
    );

    for (const filter of ["Responder", "Status", "Team", "Reached via"]) {
      expect(filters).toContain(`title: "${filter}"`);
    }

    expect(english(READINESS_AND_REPORTS)).toContain(
      "The funnel filters the list by **Responder**, **Status**, **Team** or **Reached via**.",
    );
  });

  it("keeps the answer for a minute, and Refresh works it out again", () => {
    expect(READINESS_SERVICE).toContain(
      "const READINESS_CACHE_TTL_IN_MS: number = 60 * 1000;",
    );
    expect(READINESS_PAGE).toContain("getRefreshButton()");
    expect(READINESS_PAGE).toContain('{ refresh: "true" }');
    expect(english(READINESS_AND_REPORTS)).toContain(
      "The answer can be a minute old: **Refresh** works it out again.",
    );
  });

  it("reminds at most 250 people at once, each at most once in 24 hours, and only with the right permissions", () => {
    const reminders: string = readCommonSource(
      "Server/Services/OnCallSetupReminderService.ts",
    );
    const api: string = readCommonSource("Server/API/OnCallReadinessAPI.ts");
    const permissions: string = api.slice(
      api.indexOf("const SETUP_REMINDER_PERMISSIONS: Array<Permission> = ["),
      api.indexOf("];", api.indexOf("const SETUP_REMINDER_PERMISSIONS")),
    );
    const allowed: Array<string> = Array.from(
      permissions.matchAll(/Permission\.([A-Za-z]+)/g),
    ).map((match: RegExpMatchArray): string => {
      return PermissionHelper.getTitle(
        Permission[match[1] as keyof typeof Permission],
      );
    });

    expect(reminders).toContain(
      "export const SETUP_REMINDER_MAX_RECIPIENTS: number = 250;",
    );
    expect(reminders).toContain(
      "const REMINDER_WINDOW_IN_SECONDS: number = 24 * 60 * 60;",
    );
    expect(READINESS_PAGE).toContain('title: "Send setup reminder"');
    expect(allowed).toEqual([
      "Project Owner",
      "Project Admin",
      "On-Call Admin",
      "Edit On-Call Policy",
    ]);
    expect(english(READINESS_AND_REPORTS)).toContain(
      "Nobody is reminded more than once in 24 hours, and one go reminds at most 250 people. Sending reminders takes **Project Owner**, **Project Admin** or **On-Call Admin**, or **Edit On-Call Policy** in a custom role.",
    );
  });

  it("reminds a ready responder only of a phone method the project asks for", () => {
    /*
     * A ready responder is reminded only when the project asks people on
     * call for a phone method and they have none (#7449); anybody may be
     * ticked by someone who may apply the project's default ladder (#7450).
     */
    expect(READINESS_PAGE).toContain("isItemSelectable={isSelectable}");
    /*
     * The rule the reminder, Readiness and the bell share (#7040): anything
     * but Ready, or a phone method the project asks for and they lack.
     */
    expect(READINESS_PAGE).toContain(
      "return hasNotificationSetupToFinish(row.readiness);",
    );
    expect(
      readCommonSource("Types/OnCallDutyPolicy/NotificationSetupToFinish.ts"),
    ).toContain(
      "readiness.status !== READY_READINESS_STATUS ||\n    readiness.isMissingPhoneMethod === true",
    );
    expect(READINESS_PAGE).toContain(
      "return isDefaultLadderOffered || isRemindable(row);",
    );
    expect(READINESS_PAGE).toContain(
      "await sendSetupReminders(onClickProps.items.filter(isRemindable));",
    );
    expect(english(READINESS_AND_REPORTS)).toContain(
      "A ready responder is reminded only when they have **No phone method**: there is nothing else to remind them about.",
    );
  });

  it("applies the default ladder from the same list, to the people ticked", () => {
    expect(READINESS_PAGE).toContain("useApplyDefaultLadderBulkAction");
    expect(READINESS_PAGE).toContain(
      "defaultLadder.length > 0 && canApplyDefaultLadder();",
    );
    expect(english(READINESS_AND_REPORTS)).toContain(
      "2. Click **Apply Default Ladder**. The confirmation shows the ladder and names everyone it changes.",
    );
    expect(english(READINESS_AND_REPORTS)).toContain(
      "Applying it takes **Project Owner** or **Project Admin**, or **Edit User Notification Rules** in a custom role.",
    );
  });

  it("shows readiness on a policy's overview, under Users, and walks you through your own setup", () => {
    const usersMenu: string = readDashboardSource(
      "Pages/Users/View/SideMenu.tsx",
    );
    const userSettingsMenu: Array<MenuSection> = menuSections(
      readDashboardSource("Pages/UserSettings/SideMenu.tsx").slice(
        readDashboardSource("Pages/UserSettings/SideMenu.tsx").indexOf(
          "const sections: SideMenuSectionProps[]",
        ),
      ),
    );

    expect(
      readDashboardSource("Pages/OnCallDuty/OnCallDutyPolicy/Index.tsx"),
    ).toContain("<ResponderReadinessCard onCallDutyPolicyId={modelId} />");
    expect(
      readDashboardSource(
        "Components/OnCallPolicy/Readiness/ResponderReadinessCard.tsx",
      ),
    ).toContain('title="Recheck"');
    expect(usersMenu).toContain('title: "On-Call",');
    expect(usersMenu).toContain('title: "Readiness",');
    expect(sectionByTitle(userSettingsMenu, "Get Started").items).toContain(
      "Setup Checklist",
    );
    expect(english(READINESS_AND_REPORTS)).toContain(
      "- Under **Users**, open a member, then **Readiness** in the **On-Call** section: their status, their methods and their coverage grid.",
    );
  });

  /*
   * The bell's own line (#7040): everyone a policy pages whose setup is not
   * finished, by the rule the setup reminder and Readiness use
   * (hasNotificationSetupToFinish), opening their checklist.
   */
  it("says the bell asks anyone on a policy to finish their own setup, by the rule Readiness uses", () => {
    const nudge: string = readDashboardSource(
      "Components/Header/NotificationSetupNudge.ts",
    ).replace(/\s+/g, " ");

    expect(nudge).toContain(
      'title: translationKey("Finish setting up your notifications")',
    );
    expect(nudge).toContain(
      "if (!hasNotificationSetupToFinish(readiness)) { return null; }",
    );
    expect(nudge).toContain(
      "if (!readiness || readiness.reachedVia.length === 0) { return null; }",
    );
    expect(english(READINESS_AND_REPORTS)).toContain(
      "- Anyone on a policy whose own setup is not finished sees **Finish setting up your notifications** in the bell at the top of every page, which opens their setup checklist.",
    );
  });
});

// ---- The weekly readiness email ---------------------------------------------------

describe("the weekly readiness email", () => {
  const digest: string = readWorkerSource(
    "OnCallDutyPolicy/WeeklyReadinessDigest.ts",
  );

  it("runs every week, mails only the owners, and only when someone needs attention", () => {
    expect(EVERY_WEEK).toBe("0 0 * * 0");
    // Its options go on with a time limit of its own (#12154).
    expect(digest).toMatch(/\{\s*schedule: EVERY_WEEK,\s*runOnStartup: false,/);
    expect(digest).toContain(
      "if (notReachable.length === 0 && partiallyReady.length === 0) {",
    );
    expect(digest).toContain("await ProjectService.sendEmailToProjectOwners(");
    expect(english(READINESS_AND_REPORTS)).toContain(
      "When anyone in it is **Unreachable** or **Needs setup**, the Project Owners get one email",
    );
    expect(english(READINESS_AND_REPORTS)).toContain(
      "A week with everyone ready sends nothing",
    );
  });

  it("lists up to 20 names a group, and flags someone who cannot be paged at all", () => {
    expect(digest).toContain(
      "const MAX_RESPONDERS_LISTED_PER_SECTION: number = 20;",
    );
    expect(digest).toContain("? `[Action Required] ");
    expect(english(READINESS_AND_REPORTS)).toContain("up to 20 names each");
    expect(english(READINESS_AND_REPORTS)).toContain(
      "When someone cannot be paged at all, its subject starts with `[Action Required]`.",
    );
  });
});

// ---- User On Call Time ---------------------------------------------------------------

describe("User On-Call Time", () => {
  const report: string = readDashboardSource(
    "Components/OnCallPolicy/TimeLog/OnCallDutyTimeLogTable.tsx",
  );

  it("is under Reports, with the columns and the starting range the page has", () => {
    expect(sectionByTitle(onCallDutyMenu(), "Reports").items).toEqual([
      "User On-Call Time",
    ]);
    expect(report).toContain('title: "User",');
    expect(report).toContain('title: "Time user was on call",');
    expect(report).toContain("range: TimeRange.PAST_ONE_MONTH,");
    expect(TimeRange.PAST_ONE_MONTH).toBe("Past 1 Month");
    expect(
      firstColumn(
        section(english(READINESS_AND_REPORTS), "## User On-Call Time"),
      ),
    ).toEqual(["**User**", "**Time user was on call**"]);
    expect(english(READINESS_AND_REPORTS)).toContain(
      "**On-Call → Reports → User On-Call Time** shows how long each person was on call, over a range you pick: **Past 1 Month** to start with.",
    );
  });

  it("counts time on call through two policies once, and time still going on up to now", () => {
    const timeInRange: string = readCommonSource(
      "Types/OnCallDutyPolicy/OnCallTimeInRange.ts",
    );
    // Added up on the server since #12444: the report asks for each person's minutes.
    const timeByUser: string = readCommonSource(
      "Types/OnCallDutyPolicy/OnCallTimeByUser.ts",
    );
    const timeByUserQuery: string = readCommonSource(
      "Server/Utils/OnCall/OnCallTimeByUserQuery.ts",
    );

    expect(report).toContain("OnCallTimeByUserApi.fetchMinutesByUser({");
    expect(timeByUser).toContain("minutes: getMinutesOnCallInRange({");
    expect(timeByUser).toContain("now: this.now,");
    expect(timeByUserQuery).toContain(
      "const now: Date = OneUptimeDate.getCurrentDate();",
    );
    expect(timeByUserQuery).toContain("now: now,");
    expect(timeInRange).toContain(
      "// Merge overlapping time periods: time on call through two policies at once counts once.",
    );
    expect(timeInRange).toContain(
      "const stintEnd: Date = stint.endsAt || data.now;",
    );
    expect(english(READINESS_AND_REPORTS)).toContain(
      "Time on call through two policies at once counts once, and time still going on counts up to now.",
    );
  });

  it("deletes time that ended more than 200 days ago on OneUptime Cloud, and keeps it all self-hosted", () => {
    const retention: string = readWorkerSource(
      "OnCallPolicy/DeleteOldTimeLogs.ts",
    );

    expect(retention).toContain("OneUptimeDate.getSomeDaysAgo(200)");
    expect(retention).toContain("if (!IsBillingEnabled) {");
    expect(retention).toContain(
      "endsAt: QueryHelper.lessThanEqualTo(sixMonthsAgo),",
    );
    expect(english(READINESS_AND_REPORTS)).toContain(
      "> On OneUptime Cloud, the report needs the **Growth** plan, and time that ended more than 200 days ago is deleted. A self-hosted installation keeps all of it.",
    );
  });
});
