import PageMap from "./PageMap";
import { getSecurityCasePages } from "./SecurityCaseNavigation";
import IconProp from "Common/Types/Icon/IconProp";
import NotificationRuleEventType from "Common/Types/Workspace/NotificationRules/EventType";

/*
 * The Security Events menu, as data.
 *
 * Security reads as one story, top to bottom, and each part of it is a
 * section of the menu holding its pages:
 *
 *   Overview         what needs you now, and setting Security up
 *   Security Cases   what was found, grouped into things to look into:
 *                    Open Cases, Assigned to Me, Unassigned, Closed Cases
 *                    and All Cases
 *   Events           every security event, who is riskiest and how they
 *                    connect: Events, Hunts (searches over them saved to
 *                    open again, or run on a schedule that tells people
 *                    what they find), the Hunt Library (ready-made hunts,
 *                    one click from being the project's own), Campaigns
 *                    (who is attacking, and whether any of it got
 *                    through), Entity Risk (every user, host and address
 *                    scored by everything found about it, and a lookup
 *                    for any value) and Correlate
 *   Detections       what finds threats in them: Detection Rules, the
 *                    Rule Exceptions they skip, the Watchlists they match
 *                    against, the Rule Library, Threat Intel and ATT&CK
 *                    Coverage
 *   Playbooks        what responds when a case opens: Playbooks, the
 *                    Approvals - the runs a step holds for one - every
 *                    Playbook Run, the Blocklist of addresses the project
 *                    blocks, and the Protected Entities no playbook may
 *                    contain and no block may touch
 *   AI               whether OneUptime AI triages each new case (Settings),
 *                    as the Incidents' and Alerts' menus have it; the
 *                    triage itself is on each case's AI card
 *   Workspace        the Slack, Microsoft Teams, Mattermost and Matrix
 *                    channels cases are posted to
 *                    (SECURITY_EVENTS_WORKSPACE_PAGES)
 *   Connections      where events come from and where they are sent:
 *                    Connections, and the Setup Guide
 *   Settings         how the project's cases are kept: its own Case
 *                    Priorities, the Response Targets each sets - how fast
 *                    a case at it must be taken on and contained - and Case
 *                    Statuses, as the Incidents' and Alerts' Settings keep
 *                    their severities and states; the Custom Fields it adds
 *                    to its cases, the Note Templates its notes start from
 *                    and the Numbering of its cases (CASE-42), as those
 *                    products have theirs; Risk Scoring: when an
 *                    entity's risk opens a case, and how much each entity
 *                    matters; and Erasure Requests: a person erased from
 *                    the user vault on request, never named again
 *
 * Every page has its own entry, address and name. The maintainer asked
 * for this in place of the tabs a page used to carry across its top (and
 * the views along the top of the case queue and the runs): "Can we create
 * side menu sections instead and have different pages for these things?"
 *
 * Detections, Playbooks, AI, Workspace, Connections and Settings start folded
 * to their titles so the menu opens cleanly with Overview, Security Cases and
 * Events (12 items); each folded section opens by itself on its own pages.
 *
 * Kept free of React so the menu - its sections, their order, the pages
 * and their names - is pinned in a plain test, and the breadcrumbs, Search
 * and docs that name the pages are held to it.
 */

/*
 * A live count beside an entry: what is waiting for somebody. Each counts
 * what its own page lists (SecurityEventsBadgeCount.ts).
 */
export type SecurityEventsMenuBadge =
  | "openCases"
  | "myOpenCases"
  | "runsWaitingForApproval";

export interface SecurityEventsMenuItem {
  page: PageMap;
  title: string;
  icon: IconProp;
  badge?: SecurityEventsMenuBadge | undefined;
  /*
   * The pages opened from this entry's page, inside the menu's layout, that
   * light it: an entity's page lights Entity Risk, a watchlist's page
   * Watchlists, a hunt's page Hunts.
   */
  detailPages?: Array<PageMap> | undefined;
}

export interface SecurityEventsMenuSection {
  title: string;
  items: Array<SecurityEventsMenuItem>;
  /*
   * Folded to its title until someone opens it, or is on one of its pages:
   * set up once, revisited rarely.
   */
  startsCollapsed?: boolean | undefined;
}

export const SECURITY_EVENTS_MENU: Array<SecurityEventsMenuSection> = [
  {
    title: "Overview",
    items: [
      {
        page: PageMap.SECURITY_EVENTS_OVERVIEW,
        title: "Overview",
        icon: IconProp.ChartBar,
      },
    ],
  },
  {
    // The case queue, one page per question asked of it (SecurityCaseQueueViews.ts).
    title: "Security Cases",
    items: [
      {
        page: PageMap.SECURITY_CASES,
        title: "Open Cases",
        icon: IconProp.ShieldExclamation,
        badge: "openCases",
      },
      {
        page: PageMap.SECURITY_CASES_ASSIGNED_TO_ME,
        title: "Assigned to Me",
        icon: IconProp.User,
        badge: "myOpenCases",
      },
      {
        page: PageMap.SECURITY_CASES_UNASSIGNED,
        title: "Unassigned",
        icon: IconProp.Inbox,
      },
      {
        page: PageMap.SECURITY_CASES_CLOSED,
        title: "Closed Cases",
        icon: IconProp.CheckCircle,
      },
      {
        page: PageMap.SECURITY_CASES_ALL,
        title: "All Cases",
        icon: IconProp.RectangleStack,
      },
    ],
  },
  {
    title: "Events",
    items: [
      {
        page: PageMap.SECURITY_EVENTS,
        title: "Events",
        icon: IconProp.List,
      },
      {
        /*
         * The searches the team asks again and again, saved from Events:
         * each opens its search in one click, and a scheduled one tells the
         * people it names when it finds something
         * (Types/SecurityEvent/SecurityHunt). A hunt's own page - its search,
         * opened on the Events explorer - lights this entry.
         */
        page: PageMap.SECURITY_EVENTS_HUNTS,
        title: "Hunts",
        icon: IconProp.ViewfinderCircle,
        detailPages: [PageMap.SECURITY_EVENTS_HUNT_VIEW],
      },
      {
        /*
         * Ready-made hunts - failed sign-ins, encoded PowerShell, the AWS
         * root account, a shell in a pod - each one click from being a hunt
         * of the project's own, as the Rule Library's rules are from being
         * its detection rules (Types/SecurityEvent/SecurityHuntLibrary).
         */
        page: PageMap.SECURITY_EVENTS_HUNT_LIBRARY,
        title: "Hunt Library",
        icon: IconProp.SquareStack,
      },
      {
        /*
         * Who is attacking: every address that sent attack requests, as one
         * row, and whether any of them got through
         * (Types/SecurityEvent/SecurityAttackCampaign).
         */
        page: PageMap.SECURITY_EVENTS_CAMPAIGNS,
        title: "Campaigns",
        icon: IconProp.Flag,
      },
      {
        /*
         * Who to look at first: every user, host and address scored by what
         * the rules, threat intel and connected products found about it this
         * week (Types/SecurityCase/SecurityEntityRisk), and Look Up an Entity
         * for any value. The product's one riskiest list: the Overview's
         * Riskiest Entities is its top. Entities, which ranked values by how
         * many findings named them, folded into it.
         */
        page: PageMap.SECURITY_EVENTS_ENTITY_RISK,
        title: "Entity Risk",
        icon: IconProp.Fire,
        detailPages: [PageMap.SECURITY_EVENTS_ENTITY_RISK_VIEW],
      },
      {
        page: PageMap.SECURITY_EVENTS_CORRELATE,
        title: "Correlate",
        // Connected points: Graph draws the same bars as Overview's ChartBar.
        icon: IconProp.Share,
      },
    ],
  },
  {
    title: "Detections",
    startsCollapsed: true,
    items: [
      {
        page: PageMap.SECURITY_EVENTS_DETECTION_RULES,
        title: "Detection Rules",
        icon: IconProp.ShieldCheck,
      },
      {
        /*
         * What the rules skip - an entity, a value or a time window - each
         * with who added it, why and until when: every blind spot the team
         * chose, in one list to review.
         */
        page: PageMap.SECURITY_EVENTS_RULE_EXCEPTIONS,
        title: "Rule Exceptions",
        icon: IconProp.EyeSlash,
      },
      {
        /*
         * The lists the rules match against - VIP users, critical hosts,
         * known-bad file hashes, allowed admin addresses - each kept by hand,
         * imported, or following a threat intel feed. A list's own page holds
         * its values, and lights this entry.
         */
        page: PageMap.SECURITY_EVENTS_WATCHLISTS,
        title: "Watchlists",
        icon: IconProp.QueueList,
        detailPages: [PageMap.SECURITY_EVENTS_WATCHLIST_VIEW],
      },
      {
        page: PageMap.SECURITY_EVENTS_RULE_LIBRARY,
        title: "Rule Library",
        icon: IconProp.SquareStack3D,
      },
      {
        page: PageMap.SECURITY_EVENTS_THREAT_INTEL,
        title: "Threat Intel",
        icon: IconProp.Bug,
      },
      {
        page: PageMap.SECURITY_EVENTS_ATTACK_COVERAGE,
        title: "ATT&CK Coverage",
        icon: IconProp.TableCells,
      },
    ],
  },
  {
    /*
     * Folded by default so the menu stays focused on Overview, Security Cases
     * and Events (12 visible items); opens automatically on any Playbooks,
     * Approvals, Blocklist or Protected Entities page.
     */
    title: "Playbooks",
    startsCollapsed: true,
    items: [
      {
        page: PageMap.SECURITY_PLAYBOOKS,
        title: "Playbooks",
        icon: IconProp.Bolt,
      },
      {
        /*
         * "Approvals", not "Waiting for Approval": beside its count, in the
         * 224px the menu has from 768 to 1023px, the longer name was cut
         * short in English - and at every width in German, French and
         * Italian. The amber count says they are waiting.
         */
        page: PageMap.SECURITY_PLAYBOOK_RUNS_WAITING_FOR_APPROVAL,
        title: "Approvals",
        icon: IconProp.PauseCircle,
        badge: "runsWaitingForApproval",
      },
      {
        page: PageMap.SECURITY_PLAYBOOK_RUNS,
        title: "Playbook Runs",
        icon: IconProp.Play,
      },
      {
        /*
         * The policies that challenge or block an attacking address as
         * the detection is made, under guardrails, each with its trial
         * run (Types/SecurityAutomaticResponse) - beside the blocklist
         * their blocks go on.
         */
        page: PageMap.SECURITY_AUTOMATIC_RESPONSE,
        title: "Automatic Response",
        icon: IconProp.HandRaised,
      },
      {
        /*
         * What the project blocks now - each address or range, why, until
         * when and where it is enforced (Types/SecurityBlocklist) - beside
         * the entities no block or playbook may touch.
         */
        page: PageMap.SECURITY_BLOCKLIST,
        title: "Blocklist",
        icon: IconProp.NoSymbol,
      },
      {
        /*
         * The secret URLs firewalls and proxies read the blocklist
         * from (Types/SecurityBlocklist/SecurityBlocklistFeed): Palo
         * Alto, FortiGate, Check Point, Cisco, OPNsense, nftables,
         * nginx. A feed's own page - its setup steps and fetches -
         * lights this entry.
         */
        page: PageMap.SECURITY_BLOCKLIST_FEEDS,
        title: "Blocklist Feeds",
        icon: IconProp.CloudArrowDown,
        detailPages: [PageMap.SECURITY_BLOCKLIST_FEED_VIEW],
      },
      {
        page: PageMap.SECURITY_PROTECTED_ENTITIES,
        title: "Protected Entities",
        icon: IconProp.Lock,
      },
    ],
  },
  {
    /*
     * What OneUptime AI does on its own as cases open, like the AI section
     * of the Incidents' and Alerts' menus. Set once, so folded.
     */
    title: "AI",
    startsCollapsed: true,
    items: [
      {
        page: PageMap.SECURITY_EVENTS_SETTINGS_AI,
        title: "Settings",
        icon: IconProp.Settings,
      },
    ],
  },
  {
    title: "Connections",
    startsCollapsed: true,
    items: [
      {
        page: PageMap.SECURITY_EVENTS_CONNECTIONS,
        title: "Connections",
        icon: IconProp.Link,
      },
      {
        page: PageMap.SECURITY_EVENTS_DOCUMENTATION,
        title: "Setup Guide",
        icon: IconProp.Book,
      },
    ],
  },
  {
    /*
     * The project's own scales, as Incidents and Alerts keep their
     * severities and states under Settings: how urgent a case is, and
     * where it stands. Last, as Settings closes every product's menu.
     */
    title: "Settings",
    startsCollapsed: true,
    items: [
      {
        page: PageMap.SECURITY_EVENTS_SETTINGS_CASE_PRIORITIES,
        title: "Case Priorities",
        icon: IconProp.Signal,
      },
      {
        /*
         * How fast a case at each priority must be taken on and contained,
         * beside the priorities they belong to: a case about to miss one, or
         * missing it, tells the people on it.
         */
        page: PageMap.SECURITY_EVENTS_SETTINGS_RESPONSE_TARGETS,
        title: "Response Targets",
        icon: IconProp.Clock,
      },
      {
        page: PageMap.SECURITY_EVENTS_SETTINGS_CASE_STATUSES,
        title: "Case Statuses",
        icon: IconProp.ArrowCircleRight,
      },
      {
        // The fields a project adds to its cases, filled in on each case.
        page: PageMap.SECURITY_EVENTS_SETTINGS_CUSTOM_FIELDS,
        title: "Custom Fields",
        // Columns: each field is one more of a case's, and of the queue's.
        icon: IconProp.ViewColumns,
      },
      {
        /*
         * Ready-made text a case's note composer offers. A template's own
         * page lights this entry.
         */
        page: PageMap.SECURITY_EVENTS_SETTINGS_NOTE_TEMPLATES,
        title: "Note Templates",
        icon: IconProp.Pencil,
        detailPages: [PageMap.SECURITY_EVENTS_SETTINGS_NOTE_TEMPLATE_VIEW],
      },
      {
        // The text in front of case numbers, and the number the next case gets.
        page: PageMap.SECURITY_EVENTS_SETTINGS_NUMBERING,
        title: "Numbering",
        icon: IconProp.Hashtag,
      },
      {
        // When an entity's risk opens a case, and how much each entity matters.
        page: PageMap.SECURITY_EVENTS_SETTINGS_RISK_SCORING,
        title: "Risk Scoring",
        icon: IconProp.Gauge,
      },
      {
        /*
         * Erasing one person from the user vault when they ask (#10908):
         * Security Events never names them again, and each request's row
         * says when it is done and what it changed.
         */
        page: PageMap.SECURITY_EVENTS_SETTINGS_ERASURE_REQUESTS,
        title: "Erasure Requests",
        icon: IconProp.UserMinus,
      },
    ],
  },
];

/*
 * THE WORKSPACE SECTION.
 *
 * The rules that post security cases to Slack, Microsoft Teams, Mattermost
 * and Matrix channels (and Teams chats), one page per workspace, and the
 * page that connects one. The section is drawn as every product's Workspace
 * section is (useWorkspaceSideMenuSection): an entry for each workspace the
 * project has connected - "Slack", "Microsoft Teams", "Mattermost",
 * "Matrix" - or, with none, one
 * entry to the page that connects them, "Connect a workspace"; folded, as
 * every Workspace section is, and open by itself on its own pages. It is not
 * in SECURITY_EVENTS_MENU, whose entries every project has: which of these it
 * lists is known only once the project's connections are.
 *
 * It sits before Connections: the sections set up once close the menu, as
 * Workspace comes before Settings in the other products' menus.
 */
export interface SecurityEventsWorkspacePages {
  slack: PageMap;
  microsoftTeams: PageMap;
  mattermost: PageMap;
  matrix: PageMap;
  // The page a project with nothing connected is sent to.
  connect: PageMap;
}

export const SECURITY_EVENTS_WORKSPACE_SECTION_TITLE: string = "Workspace";

export const SECURITY_EVENTS_WORKSPACE_PAGES: SecurityEventsWorkspacePages = {
  slack: PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_SLACK,
  microsoftTeams: PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS,
  mattermost: PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATTERMOST,
  matrix: PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATRIX,
  connect: PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTIONS,
};

// The section the Workspace section is drawn in front of.
export const SECURITY_EVENTS_WORKSPACE_SECTION_BEFORE: string = "Connections";

/*
 * The kinds of rule the Slack, Microsoft Teams, Mattermost and Matrix pages
 * hold, a card each, one under the other: the rules that post security
 * cases, then the rules that post what hunts find.
 */
export const SECURITY_EVENTS_WORKSPACE_EVENT_TYPES: ReadonlyArray<NotificationRuleEventType> =
  [
    NotificationRuleEventType.SecurityCase,
    NotificationRuleEventType.SecurityHunt,
  ];

/*
 * Where each Workspace page is, as its breadcrumbs say it. Slack, Microsoft
 * Teams, Mattermost and Matrix are named as their entries are; the page
 * that connects one shows them all, so it is the section's own page, named
 * once.
 */
const WORKSPACE_PAGE_TRAILS: Array<[PageMap, Array<string>]> = [
  [
    SECURITY_EVENTS_WORKSPACE_PAGES.slack,
    ["Security Events", SECURITY_EVENTS_WORKSPACE_SECTION_TITLE, "Slack"],
  ],
  [
    SECURITY_EVENTS_WORKSPACE_PAGES.microsoftTeams,
    [
      "Security Events",
      SECURITY_EVENTS_WORKSPACE_SECTION_TITLE,
      "Microsoft Teams",
    ],
  ],
  [
    SECURITY_EVENTS_WORKSPACE_PAGES.mattermost,
    ["Security Events", SECURITY_EVENTS_WORKSPACE_SECTION_TITLE, "Mattermost"],
  ],
  [
    SECURITY_EVENTS_WORKSPACE_PAGES.matrix,
    ["Security Events", SECURITY_EVENTS_WORKSPACE_SECTION_TITLE, "Matrix"],
  ],
  [
    SECURITY_EVENTS_WORKSPACE_PAGES.connect,
    ["Security Events", SECURITY_EVENTS_WORKSPACE_SECTION_TITLE],
  ],
];

// The Workspace section's pages: Slack, Microsoft Teams, Mattermost, Matrix, and the one that connects one.
export function getSecurityEventsWorkspacePages(): Array<PageMap> {
  return WORKSPACE_PAGE_TRAILS.map(
    ([page]: [PageMap, Array<string>]): PageMap => {
      return page;
    },
  );
}

export function isSecurityEventsWorkspacePage(
  page: PageMap | undefined,
): boolean {
  return Boolean(page && getSecurityEventsWorkspacePages().includes(page));
}

/*
 * The pages that open on their own, outside the menu's layout, reached from
 * their lists: a case's pages, under the case's own side menu
 * (SecurityCaseNavigation.ts), and a playbook's full-width page.
 */
export const SECURITY_EVENTS_DETAIL_PAGES: Array<PageMap> = [
  ...getSecurityCasePages(),
  PageMap.SECURITY_PLAYBOOK_VIEW,
];

/*
 * Old addresses that now open somewhere else. Security Events monitors are
 * monitors like any other, listed (and filtered by type) under Monitors; a
 * detection rule already raises an alert, an incident or a case on its own.
 * Entities ranked values by how many findings named them, beside Entity
 * Risk's scores: Entity Risk is the one ranking now, with Entities' lookup,
 * so the old address opens it.
 */
export const SECURITY_EVENTS_REDIRECTED_PAGES: Array<PageMap> = [
  PageMap.SECURITY_EVENTS_MONITORS,
  PageMap.SECURITY_EVENTS_ENTITIES,
];

// Where the product opens: the overview, not the raw events.
export const SECURITY_EVENTS_LANDING_PAGE: PageMap =
  PageMap.SECURITY_EVENTS_OVERVIEW;

// Every entry of the menu, in menu order.
export function getSecurityEventsMenuItems(): Array<SecurityEventsMenuItem> {
  return SECURITY_EVENTS_MENU.flatMap(
    (section: SecurityEventsMenuSection): Array<SecurityEventsMenuItem> => {
      return section.items;
    },
  );
}

/*
 * The pages inside the menu's layout that no entry names, each opened from
 * an entry's page and lit as it: an entity's page, under Entity Risk.
 */
export function getSecurityEventsMenuDetailPages(): Array<PageMap> {
  return getSecurityEventsMenuItems().flatMap(
    (item: SecurityEventsMenuItem): Array<PageMap> => {
      return item.detailPages || [];
    },
  );
}

// The section a page sits in, if the menu lists it.
export function getSecurityEventsMenuSectionFor(
  page: PageMap | undefined,
): SecurityEventsMenuSection | undefined {
  if (!page) {
    return undefined;
  }

  return SECURITY_EVENTS_MENU.find(
    (section: SecurityEventsMenuSection): boolean => {
      return section.items.some((item: SecurityEventsMenuItem): boolean => {
        return item.page === page;
      });
    },
  );
}

// A page's entry in the menu, if it has one.
export function getSecurityEventsMenuItemFor(
  page: PageMap | undefined,
): SecurityEventsMenuItem | undefined {
  if (!page) {
    return undefined;
  }

  return getSecurityEventsMenuItems().find(
    (item: SecurityEventsMenuItem): boolean => {
      return item.page === page;
    },
  );
}

/*
 * Where a page is, as its breadcrumbs say it: the product, the page's
 * section, and the page as the menu names it. A page named like its section
 * (Overview, Events, Playbooks, Workspace, Connections) is not named twice.
 */
export function getSecurityEventsPageTrail(
  page: PageMap,
): Array<string> | undefined {
  const workspaceTrail: [PageMap, Array<string>] | undefined =
    WORKSPACE_PAGE_TRAILS.find(
      ([candidate]: [PageMap, Array<string>]): boolean => {
        return candidate === page;
      },
    );

  if (workspaceTrail) {
    return workspaceTrail[1];
  }

  const section: SecurityEventsMenuSection | undefined =
    getSecurityEventsMenuSectionFor(page);
  const item: SecurityEventsMenuItem | undefined =
    getSecurityEventsMenuItemFor(page);

  if (!section || !item) {
    return undefined;
  }

  return section.title === item.title
    ? ["Security Events", item.title]
    : ["Security Events", section.title, item.title];
}

const ROOT_SEGMENT: string = "security-events";

/**
 * The segment that follows `security-events` in a path, or "" when the path
 * IS the product root (with or without a trailing slash, and with or without
 * the `/*` react-router leaves on a wildcard route).
 *
 * Returns null when the path is not a Security Events route at all, so a
 * caller can tell "the events list" apart from "not ours". Matched on path
 * segments rather than a substring, so a project id or a query string that
 * happens to contain "cases" is never taken for the Cases page.
 */
export function getSecurityEventsPathSegment(path: string): string | null {
  const withoutQuery: string = (path || "").split("?")[0] || "";
  const segments: Array<string> = withoutQuery
    .split("/")
    .filter((segment: string): boolean => {
      return segment.length > 0 && segment !== "*";
    });

  const rootIndex: number = segments.lastIndexOf(ROOT_SEGMENT);

  if (rootIndex === -1) {
    return null;
  }

  return segments[rootIndex + 1] || "";
}
