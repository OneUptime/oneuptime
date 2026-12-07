import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import {
  DocsContainerUse,
  DocsHeading,
  ScannedPage,
  hasPage,
  readPage,
  scanMarkdown,
} from "./DocsContentSupport";
import {
  dashboardLocale,
  drawnActionLabel,
  drawnCreateButton,
  isActionLabel,
} from "./DocsDashboardLabels";
import {
  CARD_LINE,
  anchorProblems,
  boldSpans,
  cardLines,
  cardTargets,
  comparableFence,
  escapeRegExp,
  inlineCode,
  labelLineWidth,
  listItemCount,
  navTitle,
  prose,
  strayMarkers,
  tableShape,
  toLatinDigits,
} from "./DocsTranslationChecks";
import { anchorInLanguage } from "./NetworkDocsLabels";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Docs overhaul task 20: Users, Teams & Permissions and five Self Hosted
 * pages (Push Notifications, SendGrid Inbound Email, Private Network Access,
 * Architecture, Enterprise Edition) in every docs language. Each
 * translation says what the English page says:
 *
 *   - line for line: each heading, table row and code fence on the English
 *     one's line, so the two can be laid side by side and a later English
 *     edit shows where it lands;
 *   - the same code, diagrams (by their nodes and arrows), inline code,
 *     tables (and the numbers in them), lists, steps, tabs and cards, and
 *     links that land on a heading in the reader's language;
 *   - a title that is the nav link's, in that language's docs locale;
 *   - the product named the way that language's product draws it.
 *
 * "The way the product draws it", on these pages:
 *
 *   - A bold Dashboard label is its value in that language's Dashboard
 *     locale, Persian included (drawnActionLabel); a table's create button
 *     as the table draws it (drawnCreateButton). A label of the Admin
 *     Dashboard is its value in the Admin Dashboard's locale (ADMIN_LABELS),
 *     and so is each segment of an Admin Dashboard path (ADMIN_PATHS), but
 *     for "Admin Dashboard" itself, the product's name, and a label the
 *     Admin Dashboard has no locale key for: those stay as written.
 *   - A Dashboard label a page names in plain words, as a value a setting
 *     takes - the push notification levels a rule is set to - is its value
 *     in that language's Dashboard locale too, on the line of the English
 *     page that names it (PLAIN_LABELS).
 *   - A menu path is drawn segment by segment, with " > " between the
 *     segments: in one bold span where the English page writes one, or a
 *     bold span per segment where it writes those; Persian, written right to
 *     left, always writes a bold span per segment.
 *   - What every Dashboard shows in English stays English: permission
 *     titles, which the permission picker shows untranslated (PERMISSIONS);
 *     the teams and roles a project is created with, which are records with
 *     English names (RECORD_NAMES); and labels with no locale key
 *     (SHOWN_IN_ENGLISH). So do the names of editions, products and apps
 *     (NAMES), the labels of other products' consoles - the mobile app's,
 *     the phone's own settings, SendGrid's (OTHER_CONSOLES) - workflow block
 *     names, which the workflow canvas draws untranslated (WORKFLOW_BLOCKS),
 *     and the words the server writes into a record (SERVER_MESSAGES).
 *
 * The pages' own bold leads are PROSE_LEADS, and bold words that are a
 * Dashboard label only by coincidence are PROSE: a translation words both
 * freely. A new bold word on these English pages fails "know every bold
 * word" until it is in one of the lists.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../..");

const LANGUAGES: Array<string> = SUPPORTED_DOCS_LANGUAGE_CODES.filter(
  (language: string): boolean => {
    return language !== "en";
  },
);

interface TranslatedPage {
  page: string;
  // The page's nav link, as the docs' English locale keys it.
  navTitle: string;
}

export const PERMISSIONS_PAGE: string = "permissions/index";
export const PUSH_PAGE: string = "self-hosted/push-notifications";
export const INBOUND_EMAIL_PAGE: string = "self-hosted/sendgrid-inbound-email";
export const PRIVATE_NETWORK_PAGE: string =
  "self-hosted/private-network-access";
export const ARCHITECTURE_PAGE: string = "self-hosted/architecture";
export const ENTERPRISE_PAGE: string = "self-hosted/enterprise";

const PAGES: ReadonlyArray<TranslatedPage> = [
  { page: PERMISSIONS_PAGE, navTitle: "Users, Teams & Permissions" },
  { page: PUSH_PAGE, navTitle: "Push Notifications" },
  { page: INBOUND_EMAIL_PAGE, navTitle: "SendGrid Inbound Email" },
  { page: PRIVATE_NETWORK_PAGE, navTitle: "Private Network Access" },
  { page: ARCHITECTURE_PAGE, navTitle: "Architecture" },
  { page: ENTERPRISE_PAGE, navTitle: "Enterprise Edition" },
];

const PAGE_NAMES: Array<string> = PAGES.map((entry: TranslatedPage): string => {
  return entry.page;
});

// Bold names every language's Dashboard shows in English: no locale key.
const SHOWN_IN_ENGLISH: Record<string, Array<string>> = {
  // The Admin Dashboard's switch that turns push off, which has no locale key.
  [PUSH_PAGE]: ["Send push notifications"],
};

// Permission titles, which the permission picker shows in English.
const PERMISSIONS: Record<string, Array<string>> = {
  [PERMISSIONS_PAGE]: [
    "Manage Billing",
    "Create Incident State Timeline",
    "Create Alert State Timeline",
    "Create Alert Episode State Timeline",
    "Create Incident Episode State Timeline",
    "Create Scheduled Maintenance State Timeline",
    "Create Monitor Status Timeline",
    "Edit Incident",
    "Edit Alert",
    "All Operational Resources",
    "Watch Session Replays",
    "List Session Replays",
    "Read Logs",
    "Read Traces",
    "Read Metrics",
    // What Add Permission offers a scope for, and what it offers none for.
    "Create Workflow",
    "Edit Workflow",
    "Create Label",
    // The team permissions Owned narrows to the teams you own (Team owners).
    "Create Team",
    "Edit Team",
    "Delete Team",
    "Invite New Members",
    "Remove Team Members",
    "Edit Team Permissions",
  ],
};

/*
 * Records a project is created with, under English names in every
 * language: the Owners, Admin and Members teams, and the Admin, Member and
 * Viewer levels every area's roles are named after (Monitor Admin, Incident
 * Member, Status Page Viewer).
 */
const RECORD_NAMES: Record<string, Array<string>> = {
  [PERMISSIONS_PAGE]: ["Owners", "Admin", "Members", "Member", "Viewer"],
};

// Names of editions, products and apps, kept as written.
const NAMES: Record<string, Array<string>> = {
  [PUSH_PAGE]: ["OneUptime On-Call", "Expo Push"],
  [ENTERPRISE_PAGE]: [
    "Community Edition",
    "Enterprise Edition",
    // The Admin Dashboard's enterprise screens, named as the edition table names them.
    "Health",
    "Query Console",
  ],
};

/*
 * Labels and paths of other products' consoles, shown in English whatever
 * the language of these pages: the OneUptime On-Call app, whose screens are
 * English; a phone's own settings; SendGrid's dashboard.
 */
const OTHER_CONSOLES: Record<string, Array<string>> = {
  [PUSH_PAGE]: [
    "Settings > Notifications > Critical On-Call Alerts",
    "Settings > Notifications > Alarm Sound",
    "Settings > Notifications > OneUptime On-Call",
    "Settings > Notifications > Do Not Disturb access",
    "Critical Alerts",
  ],
  [INBOUND_EMAIL_PAGE]: [
    "Settings",
    "Sender Authentication",
    "Authenticate Your Domain",
    "Inbound Parse",
    "Add Host & URL",
    "Add",
    "Receiving Domain",
    "Destination URL",
    "Check incoming emails for spam",
    "Send raw, full MIME message",
    "POST the raw, full MIME message",
  ],
};

// Workflow blocks, which the workflow canvas names in English.
const WORKFLOW_BLOCKS: Record<string, Array<string>> = {
  [PRIVATE_NETWORK_PAGE]: ["API", "Mattermost", "Custom JavaScript", "Email"],
};

// What the server writes into a record, quoted as it is written.
const SERVER_MESSAGES: Record<string, Array<string>> = {
  [PUSH_PAGE]: ["Push notification not delivered"],
};

// Symbols, written as the screen draws them.
const SYMBOLS: Record<string, Array<string>> = {
  [PERMISSIONS_PAGE]: ["⋯"],
};

/*
 * Labels of the Admin Dashboard, by the key of its locale that draws them:
 * a translation names them as the Admin Dashboard draws them in its
 * language.
 */
const ADMIN_LABELS: Record<string, Record<string, string>> = {
  [PERMISSIONS_PAGE]: {
    "Add to Project": "pages.userProjects.addToProject",
  },
  // The Push Notifications settings page's test (#7028), a flat English key.
  [PUSH_PAGE]: {
    "Send test push": "Send test push",
  },
  [PRIVATE_NETWORK_PAGE]: {
    Settings: "breadcrumbs.settings",
    "Global LLM Providers": "breadcrumbs.globalLlmProviders",
    /*
     * The page that flags certificate checks turned off and names the
     * setting that trusts your own certificate authority (#12974), a flat
     * English key of the Admin locales.
     */
    "OneUptime Health": "OneUptime Health",
    /*
     * The page that connects to each outside service the way OneUptime's
     * own requests do, directly or through the outbound proxy (#12982): its
     * name, its button and its card, flat English keys of the Admin locales.
     */
    "Network & domains": "Network & domains",
    "Run again": "Run again",
    Outbound: "Outbound",
  },
  /*
   * The license page's button, a flat English key of the Admin locales: it
   * was English in every language until the page was translated (#7132).
   */
  [ENTERPRISE_PAGE]: {
    "Refresh license": "Refresh license",
  },
  /*
   * Where the page sends a self-hosted admin to see the queues' workers
   * (#12927), and the check OneUptime Health names when it cannot count
   * them (#12759), a flat English key of the Admin locales.
   */
  [ARCHITECTURE_PAGE]: {
    "OneUptime Health": "OneUptime Health",
    "Queue workers": "Queue workers",
    /*
     * Where a master admin retries or discards a queue's failed jobs on
     * the Enterprise Edition (#12933), flat English keys of the Admin
     * locales.
     */
    "Background Queues": "Background Queues",
    "View failures": "View failures",
    "Retry All": "Retry All",
    "Discard All": "Discard All",
    /*
     * The card of Health > Global Probes that lists each replica of each
     * probe (#12791), and what each reported (#12956), a flat English key
     * of the Admin locales.
     */
    "Probe replicas": "Probe replicas",
  },
};

/*
 * Paths of the Admin Dashboard a page writes in one bold span, by the key of
 * the Admin Dashboard's locale that draws each segment: a translation draws
 * each segment as the Admin Dashboard does in its language. A segment with
 * no key (null) stays as the English page writes it: "Admin Dashboard", the
 * product's name, as every page names it. The Push Notifications settings
 * page's side menu entry is looked up by its English text, an entry of
 * every Admin locale (it was English in every language).
 */
const ADMIN_PATHS: Record<string, Record<string, Array<string | null>>> = {
  [PUSH_PAGE]: {
    "Admin Dashboard > Settings > Push Notifications": [
      null,
      "breadcrumbs.settings",
      "Push Notifications",
    ],
  },
  [ENTERPRISE_PAGE]: {
    "Admin Dashboard > Settings > License": [
      null,
      "breadcrumbs.settings",
      "breadcrumbs.enterpriseLicense",
    ],
  },
  [ARCHITECTURE_PAGE]: {
    "Admin Dashboard > OneUptime Health > Background Queues": [
      null,
      "OneUptime Health",
      "Background Queues",
    ],
    // Every server process and its restarts (#12763), flat keys of the Admin locales.
    "Admin Dashboard > OneUptime Health > Processes": [
      null,
      "OneUptime Health",
      "Processes",
    ],
    // The release each part of OneUptime runs (#12772).
    "Admin Dashboard > OneUptime Health > Versions": [
      null,
      "OneUptime Health",
      "Versions",
    ],
    // Every global probe and global Runner on one page (#12966).
    "Admin Dashboard > OneUptime Health > Fleet": [
      null,
      "OneUptime Health",
      "Fleet",
    ],
    // Each replica of each global probe, and what it reported (#12956).
    "Admin Dashboard > OneUptime Health > Global Probes": [
      null,
      "OneUptime Health",
      "Global Probes",
    ],
    // Each scheduled job's last run, on every edition (#12929).
    "Admin Dashboard > OneUptime Health > Scheduled Jobs": [
      null,
      "OneUptime Health",
      "Scheduled Jobs",
    ],
    // Where each retry or discard of failed jobs is recorded (#12933).
    "Admin Dashboard > OneUptime Health > Instance Logs": [
      null,
      "OneUptime Health",
      "Instance Logs",
    ],
  },
};

// The product's name, which every page writes as it is.
const ADMIN_DASHBOARD: string = "Admin Dashboard";

/*
 * Bold words that are Dashboard labels by coincidence but are prose where
 * the English page uses them.
 */
const PROSE: Record<string, Array<string>> = {
  [PERMISSIONS_PAGE]: ["project", "teams", "Labels", "All resources", "All"],
  /*
   * "**Android**:", the platform an item is about: the managed devices
   * table's Android column is a Dashboard label.
   */
  [PUSH_PAGE]: ["Android"],
  /*
   * "**Not** covered": the paging ladder's Not (#6820) is a Dashboard label.
   * "The **API server**'s environment", OneUptime's own: a cluster's
   * Compliance page names the CIS benchmark's API server section, a
   * Dashboard label.
   */
  [PRIVATE_NETWORK_PAGE]: ["monitors", "probe", "Private", "Not", "API server"],
  [ARCHITECTURE_PAGE]: ["Probes"],
  [ENTERPRISE_PAGE]: ["read-only"],
};

/*
 * The bold leads of the pages' own lists and sentences: neither Dashboard
 * labels nor shown in English, so a translation words them freely.
 */
const PROSE_LEADS: Record<string, Array<string>> = {
  [PERMISSIONS_PAGE]: [
    "users",
    "permissions",
    "Users never hold permissions directly.",
    "at least one team",
    "after they accept the invitation.",
    "Creating a team",
    "Block always wins.",
    "Owned",
    "Acting on the whole project takes a permission that reaches it.",
    // A detail of one resource read on another, by the first's reach (#10472).
    "A detail of one resource shown on another follows the first resource's permissions.",
    // What the Dashboard locks, and why (#11435, #11436).
    "The Dashboard locks what your permission does not reach, and says why.",
    "Notification.",
    "Access, when you ask for it.",
    "at least one",
    "block permissions",
    "label restrictions",
    "not",
    "Creating a key",
    "A team that only watches.",
    "On-call engineers who manage their own services.",
    "Contractors kept away from production.",
    "block permission",
    "A CI pipeline that only reports deployments.",
    "Someone who should not change billing or see invoices.",
    // Product levels (#10289): the notes under the section's steps.
    "Monitors, Incidents and the other areas with roles of their own",
    "AI / LLM, Inventory and Forms",
    "A level is a permission like any other.",
    "A level reads the product's records, not its telemetry.",
  ],
  [PUSH_PAGE]: [
    "The responder turned it on for that device.",
    "The on-call rule that sent the page asks for it.",
    "The server marks the page critical.",
    "The operating system allows it",
    "version 1.5.0",
    "fails to sign",
    "alarm",
    "that",
    "iOS",
  ],
  [INBOUND_EMAIL_PAGE]: [
    "Incoming Email Monitor",
    "Check DNS propagation:",
    "Verify SendGrid Inbound Parse settings:",
    "Check OneUptime logs:",
    "Check the public webhook route:",
    "Check firewall rules:",
    "Verify the SSL certificate:",
    "Check the webhook secret:",
    "Verify the criteria:",
    "Check the monitor:",
    "Review the monitor's summary:",
    "Use HTTPS:",
    "Webhook Secret:",
    "Domain Verification:",
    "Restrict Access:",
    "Monitor Logs:",
  ],
  [PRIVATE_NETWORK_PAGE]: [
    "Forbidden",
    "user webhooks",
    "webhook subscribers who sign up on a status page",
    "without a DNS check",
    "Never put `169.254.169.254`, or any range containing it, in the allowlist.",
    "allows",
    "probe process from its own environment",
    "global probes",
    "every project on the instance",
    "not",
    "hostname",
    /*
     * The monitor type the probe's private network setting has governed
     * since GHSA-9rx7-vwfj-whp7; the Dashboard's label is "Synthetic
     * Monitor", so this one bold word is the page's own.
     */
    "Synthetic",
    "Prefer the allowlist to the blanket boolean.",
    "Anyone who can author a workflow or an API, Website, External Status Page, Custom JavaScript Code or Synthetic monitor, or add a status page subscriber, can reach anything you allowed.",
    "The response body comes back.",
    "Redirects are never followed",
    "OneUptime connects to the address it checked.",
    "Through an outbound proxy, the proxy connects.",
    "Scope by probe rather than instance-wide where you can.",
  ],
  // "**Docker Compose:**" and "**Kubernetes:**" lead the steps of each install (#12927).
  [ARCHITECTURE_PAGE]: [
    "ingress",
    "app",
    "Docker Compose:",
    "Kubernetes:",
    // And the step for the probes and Runners started by hand (#12772).
    "A probe or Runner you started yourself:",
  ],
  [ENTERPRISE_PAGE]: [
    "Single sign-on is in every edition.",
    "and",
    "not",
    "refuses to start",
    "14-day trial",
    "edition label",
    "signed license token",
    "instance ID",
    "Offline activation needs a release that trusts OneUptime's license signing key.",
    "SHA-256 hash",
    "master admins",
    "SCIM, audit logging and retention overrides stop",
    "Valid license",
    "Trial or grace period",
    "After the trial or grace period",
    "stop",
    "SCIM provisioning stops.",
    "Audit logging stops recording.",
    "Retention overrides stop applying.",
    "Status pages show Powered by OneUptime again.",
    "Scheduled backups stop.",
    "Custom channels stop.",
    "Help and Support returns to OneUptime's defaults.",
    "Single sign-on.",
    "Core monitoring is never affected",
    "Master admins can always sign in with their password.",
    "Custom roles, IP allowlists and status page access controls keep applying.",
    "Session lengths keep applying.",
    "Nothing is deleted.",
    "Everything resumes as soon as a license is activated",
    "If your identity provider deprovisions users through SCIM, activate a license before the trial or grace period ends.",
    "SCIM stops.",
    "SCIM team locks are lifted",
    "Audit logging stops.",
    "Session lengths stop.",
    "Enterprise settings pages show an upgrade prompt.",
    "The enterprise Health dashboards, the Query Console, and the PostgreSQL and Valkey health alerts stop.",
    "Before you switch an install whose identity provider deprovisions users through SCIM to the Community image, review who has access.",
  ],
};

/*
 * Menu paths other suites hold to the words another page writes them in:
 * the Notification Settings and AI Credits pages, which every language
 * names as its own status page Subscribers page does
 * (NotificationChannelsWhoCanDocs, ProjectBalanceWhoCanDocs).
 */
const PATHS_HELD_ELSEWHERE: Record<string, Array<string>> = {
  [PERMISSIONS_PAGE]: [
    "Project Settings > Notifications > Notification Channels",
    "Project Settings > AI > AI Credits",
  ],
};

/*
 * Dashboard labels a page names in plain words, not in bold: the push
 * notification levels an on-call rule's row and the form that adds a push
 * rule draw, which the push page names as the values a rule is set to, in
 * its diagram too. A translation quotes each as its language quotes a label,
 * in the words its Dashboard draws, on the line of the English page that
 * names it.
 */
const PLAIN_LABELS: Record<string, Array<string>> = {
  [PUSH_PAGE]: ["Critical alert", "Standard"],
};

// The pages that open on a block of cards.
const OPENS_ON_CARDS: Array<string> = [
  PUSH_PAGE,
  INBOUND_EMAIL_PAGE,
  PRIVATE_NETWORK_PAGE,
  ENTERPRISE_PAGE,
];

export const PATH_SEPARATOR: string = " > ";

// A run of bold segments with " > " between them: "**A** > **B** > **C**".
const SEGMENTED_PATH: RegExp = /\*\*[^*\n]+\*\*(?: > \*\*[^*\n]+\*\*)+/g;
const BOLD_SEGMENT: RegExp = /\*\*([^*\n]+)\*\*/g;

interface MenuPath {
  segments: Array<string>;
  // Written as one bold span, or a bold span per segment.
  segmented: boolean;
}

const TAB_LINE: RegExp = /^@tab\s+(.+)$/;
const ONLY_CODE: RegExp = /^`[^`]+`$/;
const TABLE_DELIMITER_ROW: RegExp = /^\|\s*:?-/;
const HEADING_LINE: RegExp = /^(#{1,6})\s/;
const FENCE_LINE: RegExp = /^\s*```/;
// An inline code span, which may hold asterisks of its own.
const INLINE_CODE_SPAN: RegExp = /`[^`\n]*`/g;
/*
 * A number as a table states it: 443, 1.5. A translation may write its
 * language's decimal mark or digit group.
 */
const NUMBER: RegExp = /\d+(?:\.\d+)?/g;
// \s takes the no-break spaces French and others group digits with.
const DIGIT_GROUP: RegExp = /(\d)[\s.,'\u066c](\d{3})(?!\d)/g;
const DECIMAL_MARK: RegExp = /(\d)[,٫](\d)/g;
/*
 * A name a digit is part of, which states no number: Korean names
 * two-factor authentication "2단계 인증" (two-step authentication), as its
 * Dashboard does (#8774).
 */
const NAME_WITH_A_DIGIT: RegExp = /2단계 인증/g;
// A line that starts a list item, a table row, a heading, a component, an image or a quote.
const NOT_PARAGRAPH_TEXT: RegExp = /^\s*(?:[-*>|#:@]|\d+\.|!\[)/;
// What a word is made of: letters, their marks and digits.
const WORD_CHARACTER: string = "\\p{L}\\p{M}\\p{N}";

function englishPage(page: string): string {
  return readPage("en", page);
}

function listed(
  lists: Record<string, Array<string>>,
  page: string,
): Array<string> {
  return lists[page] || [];
}

function adminKeys(page: string): Record<string, string> {
  return ADMIN_LABELS[page] || {};
}

function adminPaths(page: string): Record<string, Array<string | null>> {
  return ADMIN_PATHS[page] || {};
}

function isParagraphText(line: string): boolean {
  return line.trim().length > 0 && !NOT_PARAGRAPH_TEXT.test(line);
}

/*
 * Whether a line names a label as words of their own: "Critical alerts"
 * does not name "Critical alert". A label in Chinese, Japanese or Korean,
 * which labelLineWidth draws wider than its characters, may touch the words
 * around it: those languages put no space between them.
 */
function namesLabel(line: string, label: string): boolean {
  if (labelLineWidth(label) > Array.from(label).length) {
    return line.includes(label);
  }

  return new RegExp(
    `(?<![${WORD_CHARACTER}])${escapeRegExp(label)}(?![${WORD_CHARACTER}])`,
    "u",
  ).test(line);
}

// The menu paths a page names, in either way of writing them.
function menuPaths(markdown: string): Array<MenuPath> {
  const text: string = prose(markdown);
  const paths: Array<MenuPath> = [];
  const seen: Set<string> = new Set<string>();

  const add: (found: MenuPath) => void = (found: MenuPath): void => {
    const key: string = `${found.segmented}:${found.segments.join(PATH_SEPARATOR)}`;

    if (!seen.has(key)) {
      seen.add(key);
      paths.push(found);
    }
  };

  for (const match of Array.from(text.matchAll(SEGMENTED_PATH))) {
    add({
      segments: Array.from((match[0] as string).matchAll(BOLD_SEGMENT)).map(
        (segment: RegExpMatchArray): string => {
          return (segment[1] as string).trim();
        },
      ),
      segmented: true,
    });
  }

  for (const span of boldSpans(text)) {
    if (span.includes(PATH_SEPARATOR)) {
      add({
        segments: span.split(PATH_SEPARATOR).map((segment: string): string => {
          return segment.trim();
        }),
        segmented: false,
      });
    }
  }

  return paths;
}

function pathText(found: MenuPath): string {
  return found.segments.join(PATH_SEPARATOR);
}

// The bold spans of a page that are one label, not a path written in one span.
function boldLabels(markdown: string): Array<string> {
  return boldSpans(prose(markdown)).filter((span: string): boolean => {
    return !span.includes(PATH_SEPARATOR);
  });
}

function isCreateButton(english: string): boolean {
  return english.startsWith("Create ") && isActionLabel(english);
}

// What a translation writes in bold for a Dashboard label written in English.
export function drawnLabel(language: string, english: string): string {
  if (isCreateButton(english)) {
    return drawnCreateButton(language, english);
  }

  return drawnActionLabel(language, english);
}

// A value of a locale file by its dotted key, or null.
function nestedValue(
  locale: Record<string, unknown>,
  key: string,
): string | null {
  let value: unknown = locale;

  for (const part of key.split(".")) {
    value = (value as Record<string, unknown> | undefined)?.[part];
  }

  return typeof value === "string" && value.trim() ? value : null;
}

const adminLocales: Map<string, Record<string, unknown>> = new Map();

function adminLocale(language: string): Record<string, unknown> {
  const cached: Record<string, unknown> | undefined =
    adminLocales.get(language);

  if (cached) {
    return cached;
  }

  const locale: Record<string, unknown> = JSON.parse(
    fs.readFileSync(
      path.join(
        REPO_ROOT,
        "App/FeatureSet/AdminDashboard/src/Locales",
        `${language}.json`,
      ),
      "utf8",
    ),
  ) as Record<string, unknown>;

  adminLocales.set(language, locale);

  return locale;
}

// How the Admin Dashboard draws a label, by its locale key, in a language.
function adminLabel(language: string, key: string): string {
  return (
    nestedValue(adminLocale(language), key) ||
    (nestedValue(adminLocale("en"), key) as string)
  );
}

// Every wording of the Admin Dashboard's locale in a language, at any depth.
function adminValues(language: string): Array<string> {
  const values: Array<string> = [];

  const walk: (node: unknown) => void = (node: unknown): void => {
    if (typeof node === "string") {
      values.push(node);
      return;
    }

    if (node && typeof node === "object") {
      for (const child of Object.values(node as Record<string, unknown>)) {
        walk(child);
      }
    }
  };

  walk(adminLocale(language));

  return values;
}

// A menu path, as a page in a language writes it.
export function drawnPath(language: string, found: MenuPath): string {
  const drawn: Array<string> = found.segments.map((segment: string): string => {
    return drawnLabel(language, segment);
  });

  if (found.segmented || language === "fa") {
    return drawn
      .map((segment: string): string => {
        return `**${segment}**`;
      })
      .join(PATH_SEPARATOR);
  }

  return `**${drawn.join(PATH_SEPARATOR)}**`;
}

/*
 * An Admin Dashboard path, as a page in a language writes it: each segment
 * as the Admin Dashboard draws it, or as written where it has no key, in one
 * bold span; Persian, as for a Dashboard path, a bold span per segment.
 */
function drawnAdminPath(
  language: string,
  english: string,
  keys: Array<string | null>,
): string {
  const drawn: Array<string> = english
    .split(PATH_SEPARATOR)
    .map((segment: string, index: number): string => {
      const key: string | null = keys[index] ?? null;

      return key === null ? segment : adminLabel(language, key);
    });

  if (language === "fa") {
    return drawn
      .map((segment: string): string => {
        return `**${segment}**`;
      })
      .join(PATH_SEPARATOR);
  }

  return `**${drawn.join(PATH_SEPARATOR)}**`;
}

// Bold words a translation keeps exactly as the English page writes them.
function keptAsWritten(page: string): Array<string> {
  return [
    ...listed(SHOWN_IN_ENGLISH, page),
    ...listed(PERMISSIONS, page),
    ...listed(RECORD_NAMES, page),
    ...listed(NAMES, page),
    ...listed(OTHER_CONSOLES, page),
    ...listed(WORKFLOW_BLOCKS, page),
    ...listed(SERVER_MESSAGES, page),
    ...listed(SYMBOLS, page),
  ];
}

/*
 * The prose lines that open a bold span or an inline code span and never
 * close it.
 */
function unbalancedLines(markdown: string): Array<string> {
  return prose(markdown)
    .split("\n")
    .filter((line: string): boolean => {
      const ticks: number = line.split("`").length - 1;
      const outsideCode: string = line.replace(INLINE_CODE_SPAN, "");
      const stars: number = outsideCode.split("**").length - 1;

      return ticks % 2 !== 0 || stars % 2 !== 0;
    });
}

// The number of :::steps steps on a page: the H3s inside its steps blocks.
function stepCount(markdown: string): number {
  let inSteps: boolean = false;
  let inFence: boolean = false;
  let steps: number = 0;

  for (const line of markdown.split("\n")) {
    if (line.trimStart().startsWith("```")) {
      inFence = !inFence;
      continue;
    }

    if (inFence) {
      continue;
    }

    if (line.trim() === ":::steps") {
      inSteps = true;
      continue;
    }

    if (inSteps && line.trim() === ":::") {
      inSteps = false;
      continue;
    }

    if (inSteps && line.startsWith("### ")) {
      steps++;
    }
  }

  return steps;
}

/*
 * What each line is, where it matters for laying a translation beside its
 * English page: a heading of a level, a table row, a fence, or text.
 */
function lineShape(markdown: string): Array<string> {
  return markdown.split("\n").map((line: string): string => {
    const heading: RegExpMatchArray | null = line.match(HEADING_LINE);

    if (FENCE_LINE.test(line)) {
      return "```";
    }

    if (heading) {
      return heading[1] as string;
    }

    if (line.startsWith("|")) {
      return "|";
    }

    return "";
  });
}

// Every table of a page, in order, as rows of trimmed cells (header first).
function tables(markdown: string): Array<Array<Array<string>>> {
  const found: Array<Array<Array<string>>> = [];
  let current: Array<Array<string>> | null = null;

  for (const line of prose(markdown).split("\n")) {
    if (!line.startsWith("|")) {
      current = null;
      continue;
    }

    if (!current) {
      current = [];
      found.push(current);
    }

    if (TABLE_DELIMITER_ROW.test(line)) {
      continue;
    }

    current.push(
      line
        .slice(1, -1)
        .split("|")
        .map((cell: string): string => {
          return cell.trim();
        }),
    );
  }

  return found;
}

function numbersIn(text: string): Array<string> {
  return Array.from(
    toLatinDigits(text)
      .replace(NAME_WITH_A_DIGIT, "")
      .replace(DIGIT_GROUP, "$1$2")
      .replace(DECIMAL_MARK, "$1.$2")
      .matchAll(NUMBER),
  )
    .map((match: RegExpMatchArray): string => {
      return match[0];
    })
    .sort();
}

function tabLabels(markdown: string): Array<string> {
  return markdown
    .split("\n")
    .map((line: string): RegExpMatchArray | null => {
      return line.match(TAB_LINE);
    })
    .filter((match: RegExpMatchArray | null): match is RegExpMatchArray => {
      return match !== null;
    })
    .map((match: RegExpMatchArray): string => {
      return (match[1] as string).trim();
    });
}

function containersOf(markdown: string): Array<string> {
  return scanMarkdown(markdown).containers.map(
    (container: DocsContainerUse): string => {
      return container.name;
    },
  );
}

function sections(markdown: string): Array<DocsHeading> {
  return scanMarkdown(markdown).headings.filter(
    (heading: DocsHeading): boolean => {
      return heading.line !== 1;
    },
  );
}

// Whether a bold English word is a Dashboard label a translation draws.
function isDrawnLabel(page: string, english: string): boolean {
  return (
    isActionLabel(english) &&
    !keptAsWritten(page).includes(english) &&
    !listed(PROSE, page).includes(english) &&
    adminKeys(page)[english] === undefined
  );
}

/*
 * Whether a segment of a menu path is a Dashboard label a translation draws:
 * a path names the Dashboard's own screens, whatever the same word means
 * elsewhere on the page.
 */
function isDrawnSegment(page: string, segment: string): boolean {
  return (
    isActionLabel(segment) &&
    !listed(OTHER_CONSOLES, page).includes(segment) &&
    adminKeys(page)[segment] === undefined
  );
}

/*
 * The plain labels a translation does not name, as its Dashboard draws
 * them, on the line where the English page names them: "<line>: <English>
 * -> <drawn>".
 */
function unnamedPlainLabels(language: string, page: string): Array<string> {
  const translatedLines: Array<string> = readPage(language, page).split("\n");
  const missing: Array<string> = [];

  englishPage(page)
    .split("\n")
    .forEach((line: string, index: number): void => {
      for (const label of listed(PLAIN_LABELS, page)) {
        const drawn: string = drawnLabel(language, label);

        if (
          namesLabel(line, label) &&
          !namesLabel(translatedLines[index] || "", drawn)
        ) {
          missing.push(`${index + 1}: ${label} -> ${drawn}`);
        }
      }
    });

  return missing;
}

interface LinkIntoPage {
  from: string;
  to: string;
  anchor: string;
}

/*
 * Links into these pages from other pages: in every language they name the
 * heading in the English section's place.
 */
const LINKS_INTO_THESE_PAGES: ReadonlyArray<LinkIntoPage> = [
  {
    from: "incidents/linked-alerts",
    to: PERMISSIONS_PAGE,
    anchor: "changing-a-state",
  },
  {
    from: "incidents/states-and-severities",
    to: PERMISSIONS_PAGE,
    anchor: "changing-a-state",
  },
  {
    from: "installation/upgrading",
    to: PERMISSIONS_PAGE,
    anchor: "changing-a-state",
  },
  {
    from: "installation/upgrading",
    to: ENTERPRISE_PAGE,
    anchor: "switching-from-enterprise-to-community",
  },
  {
    from: "installation/upgrading",
    to: ENTERPRISE_PAGE,
    anchor: "when-a-license-expires-or-is-missing",
  },
  {
    from: "installation/upgrading",
    to: ENTERPRISE_PAGE,
    anchor: "offline-activation-air-gapped-installs",
  },
  {
    from: "installation/upgrading",
    to: ENTERPRISE_PAGE,
    anchor: "licensing",
  },
  {
    from: "slo/feed-and-audit-logs",
    to: ENTERPRISE_PAGE,
    anchor: "when-a-license-expires-or-is-missing",
  },
];

/*
 * The Products menu items these pages send the reader to, drawn from the
 * menu's own keys, which the pages name by the words of the flat keys.
 */
const PRODUCTS_MENU_ITEMS: ReadonlyArray<{ flat: string; key: string }> = [
  { flat: "Users", key: "navbar.items.usersTitle" },
  { flat: "Teams", key: "navbar.items.teamsTitle" },
  { flat: "Project Settings", key: "navbar.items.projectSettingsTitle" },
  { flat: "Settings", key: "navbar.categories.settings" },
];

describe("the lists this test keeps", () => {
  it("name only pages of this group", () => {
    for (const lists of [
      SHOWN_IN_ENGLISH,
      PERMISSIONS,
      RECORD_NAMES,
      NAMES,
      OTHER_CONSOLES,
      WORKFLOW_BLOCKS,
      SERVER_MESSAGES,
      SYMBOLS,
      PROSE,
      PROSE_LEADS,
      PATHS_HELD_ELSEWHERE,
      PLAIN_LABELS,
    ]) {
      for (const page of Object.keys(lists)) {
        expect(PAGE_NAMES).toContain(page);
      }
    }

    for (const page of Object.keys(ADMIN_LABELS)) {
      expect(PAGE_NAMES).toContain(page);
    }

    for (const page of Object.keys(ADMIN_PATHS)) {
      expect(PAGE_NAMES).toContain(page);
    }
  });

  it("call prose only bold Dashboard labels the English page has", () => {
    for (const page of Object.keys(PROSE)) {
      const labels: Array<string> = boldLabels(englishPage(page));

      for (const label of listed(PROSE, page)) {
        expect({ page, label, ok: true }).toEqual({
          page,
          label,
          ok: labels.includes(label) && isActionLabel(label),
        });
      }
    }
  });

  /*
   * A name the Dashboard shows in English today and translates tomorrow
   * fails here: then every translation names it as drawn, and it leaves the
   * list.
   */
  it("keep in English only bold names the Dashboard has no translation for", () => {
    for (const page of Object.keys(SHOWN_IN_ENGLISH)) {
      const labels: Array<string> = boldLabels(englishPage(page));

      for (const name of listed(SHOWN_IN_ENGLISH, page)) {
        expect({ page, name, bold: true, label: false }).toEqual({
          page,
          name,
          bold: labels.includes(name),
          label: isActionLabel(name),
        });
      }
    }
  });

  it("list kept names, permissions and other consoles' labels the English pages really make bold", () => {
    for (const lists of [
      PERMISSIONS,
      RECORD_NAMES,
      NAMES,
      OTHER_CONSOLES,
      WORKFLOW_BLOCKS,
      SERVER_MESSAGES,
      SYMBOLS,
    ]) {
      for (const page of Object.keys(lists)) {
        const spans: Array<string> = boldSpans(prose(englishPage(page)));

        for (const name of listed(lists, page)) {
          expect({ page, name, bold: spans.includes(name) }).toEqual({
            page,
            name,
            bold: true,
          });
        }
      }
    }
  });

  it("read every Admin Dashboard label from a key the Admin Dashboard has, in English as the page writes it", () => {
    for (const page of Object.keys(ADMIN_LABELS)) {
      const labels: Array<string> = boldLabels(englishPage(page));

      for (const [english, key] of Object.entries(adminKeys(page))) {
        expect({ page, english, bold: true, drawn: english }).toEqual({
          page,
          english,
          bold: labels.includes(english),
          drawn: adminLabel("en", key),
        });
      }
    }
  });

  /*
   * A label the Admin Dashboard draws in English today and gets a locale key
   * for tomorrow fails here: then the path names its key, and every
   * translation draws it.
   */
  it("read every Admin Dashboard path from keys the Admin Dashboard has, keeping as written only the product's name and labels it has no key for", () => {
    for (const page of Object.keys(ADMIN_PATHS)) {
      const written: Array<string> = menuPaths(englishPage(page))
        .filter((found: MenuPath): boolean => {
          return !found.segmented;
        })
        .map(pathText);

      for (const [english, keys] of Object.entries(adminPaths(page))) {
        const segments: Array<string> = english.split(PATH_SEPARATOR);

        expect({ page, english, written: true, keys: segments.length }).toEqual(
          {
            page,
            english,
            written: written.includes(english),
            keys: keys.length,
          },
        );

        segments.forEach((segment: string, index: number): void => {
          const key: string | null = keys[index] ?? null;

          expect({ english, segment, drawn: segment, keyed: false }).toEqual({
            english,
            segment,
            drawn: key === null ? segment : adminLabel("en", key),
            keyed:
              key === null &&
              segment !== ADMIN_DASHBOARD &&
              adminValues("en").includes(segment),
          });
        });
      }
    }
  });

  it("know every bold word on the English pages: a label, kept as written, the Admin Dashboard's, prose or a lead", () => {
    for (const page of PAGE_NAMES) {
      const unlisted: Array<string> = boldLabels(englishPage(page)).filter(
        (span: string): boolean => {
          return (
            !isActionLabel(span) &&
            !keptAsWritten(page).includes(span) &&
            adminKeys(page)[span] === undefined &&
            !listed(PROSE_LEADS, page).includes(span)
          );
        },
      );

      expect({ page, unlisted }).toEqual({ page, unlisted: [] });
    }
  });

  it("list as leads only bold words the English page has, that are no Dashboard label", () => {
    for (const page of Object.keys(PROSE_LEADS)) {
      const spans: Array<string> = boldLabels(englishPage(page));

      for (const lead of listed(PROSE_LEADS, page)) {
        expect({ page, lead, found: true, label: false }).toEqual({
          page,
          lead,
          found: spans.includes(lead),
          label: isActionLabel(lead),
        });
      }
    }
  });

  it("know every path on the English pages as a path of Dashboard labels, the Admin Dashboard's, another console's, or one held elsewhere", () => {
    for (const page of PAGE_NAMES) {
      const unknown: Array<string> = menuPaths(englishPage(page))
        .filter((found: MenuPath): boolean => {
          return (
            !listed(OTHER_CONSOLES, page).includes(pathText(found)) &&
            !listed(PATHS_HELD_ELSEWHERE, page).includes(pathText(found)) &&
            adminPaths(page)[pathText(found)] === undefined
          );
        })
        .filter((found: MenuPath): boolean => {
          return !found.segments.every((segment: string): boolean => {
            return (
              isDrawnSegment(page, segment) ||
              adminKeys(page)[segment] !== undefined ||
              listed(OTHER_CONSOLES, page).includes(segment)
            );
          });
        })
        .map(pathText);

      expect({ page, unknown }).toEqual({ page, unknown: [] });
    }
  });

  /*
   * A plain label the English page drops, or starts to write in bold, fails
   * here: a bold one is held by "names every Dashboard label".
   */
  it("list as plain labels only Dashboard labels the English pages name in plain words, not in bold", () => {
    for (const page of Object.keys(PLAIN_LABELS)) {
      const markdown: string = englishPage(page);

      for (const label of listed(PLAIN_LABELS, page)) {
        expect({
          page,
          label,
          dashboard: true,
          named: true,
          bold: false,
        }).toEqual({
          page,
          label,
          dashboard: isActionLabel(label),
          named: markdown.split("\n").some((line: string): boolean => {
            return namesLabel(line, label);
          }),
          bold: boldSpans(prose(markdown)).includes(label),
        });
      }
    }
  });

  it("name links that the English pages really have, to headings the English pages really have", () => {
    for (const link of LINKS_INTO_THESE_PAGES) {
      expect({
        link,
        linked: englishPage(link.from).includes(
          `](/docs/${link.to}#${link.anchor})`,
        ),
        heading: anchorInLanguage("en", link.to, link.anchor),
      }).toEqual({ link, linked: true, heading: link.anchor });
    }
  });
});

describe("the English pages", () => {
  it.each(PAGES)("$page is titled as its nav link", (entry: TranslatedPage) => {
    expect(englishPage(entry.page).split("\n")[0]).toBe(`# ${entry.navTitle}`);
  });

  it.each(PAGES)(
    "$page draws at least one diagram, with a caption",
    (entry: TranslatedPage) => {
      const diagrams: Array<{ info: string }> = scanMarkdown(
        englishPage(entry.page),
      ).fences.filter((fence: { lang: string }): boolean => {
        return fence.lang === "mermaid";
      });

      expect(diagrams.length).toBeGreaterThan(0);

      for (const diagram of diagrams) {
        expect(diagram.info).toMatch(/title="[^"]+"/);
      }
    },
  );

  it.each(PAGES)(
    "$page ends on a Next steps section of cards",
    (entry: TranslatedPage) => {
      const markdown: string = englishPage(entry.page);
      const scanned: ScannedPage = scanMarkdown(markdown);
      const last: DocsHeading = scanned.headings[
        scanned.headings.length - 1
      ] as DocsHeading;
      const nextSteps: string = markdown.slice(
        markdown.lastIndexOf("\n## Next steps\n"),
      );

      expect(last).toEqual(expect.objectContaining({ level: 2 }));
      expect(last.text).toBe("Next steps");
      expect(cardLines(nextSteps).length).toBeGreaterThanOrEqual(2);
    },
  );

  it.each(OPENS_ON_CARDS)(
    "%s opens on cards to its own sections",
    (page: string) => {
      const markdown: string = englishPage(page);
      const firstHeadingLine: number = (sections(markdown)[0] as DocsHeading)
        .line;
      const opening: Array<string> = cardLines(
        markdown.split("\n").slice(0, firstHeadingLine).join("\n"),
      );

      expect(opening.length).toBeGreaterThanOrEqual(3);

      for (const line of opening) {
        expect(line).toMatch(/^- \[[^\]]+\]\(#[^)]+\): /);
      }
    },
  );

  it.each(PAGES)(
    "$page closes every bold and code span it opens",
    (entry: TranslatedPage) => {
      expect(unbalancedLines(englishPage(entry.page))).toEqual([]);
    },
  );

  it.each(PAGES)(
    "$page writes every paragraph on one line, so a translation can match it line for line",
    (entry: TranslatedPage) => {
      const wrapped: Array<string> = [];
      const lines: Array<string> = prose(englishPage(entry.page)).split("\n");

      lines.forEach((line: string, index: number): void => {
        if (isParagraphText(line) && isParagraphText(lines[index + 1] || "")) {
          wrapped.push(line);
        }
      });

      expect(wrapped).toEqual([]);
    },
  );
});

describe.each(LANGUAGES)("%s", (language: string) => {
  describe.each(PAGES)("$page", (entry: TranslatedPage) => {
    const english: string = englishPage(entry.page);

    it("is translated, under the nav link's title", () => {
      expect(hasPage(language, entry.page)).toBe(true);

      const translated: string = readPage(language, entry.page);
      const title: string = navTitle(language, entry.navTitle);

      expect(translated).not.toEqual(english);
      expect(typeof title).toBe("string");
      expect(translated.split("\n")[0]).toBe(`# ${title}`);
    });

    it("lies line for line beside the English page: headings, table rows and fences on the same lines", () => {
      expect(lineShape(readPage(language, entry.page))).toEqual(
        lineShape(english),
      );
    });

    it("keeps every code block, and builds every diagram the same way", () => {
      expect(
        scanMarkdown(readPage(language, entry.page)).fences.map(
          comparableFence,
        ),
      ).toEqual(scanMarkdown(english).fences.map(comparableFence));
    });

    it("keeps every piece of inline code", () => {
      expect(inlineCode(readPage(language, entry.page))).toEqual(
        inlineCode(english),
      );
    });

    it("keeps the components, and the tab labels, which are product names", () => {
      const translated: string = readPage(language, entry.page);

      expect(containersOf(translated)).toEqual(containersOf(english));
      expect(tabLabels(translated)).toEqual(tabLabels(english));
    });

    it("keeps the code in the first column of every table, row by row, and the numbers of every row", () => {
      const translated: Array<Array<Array<string>>> = tables(
        readPage(language, entry.page),
      );

      tables(english).forEach((table: Array<Array<string>>, index: number) => {
        table.forEach((row: Array<string>, rowIndex: number) => {
          const translatedRow: Array<string> =
            translated[index]?.[rowIndex] || [];

          expect({
            table: index,
            row: rowIndex,
            code: ONLY_CODE.test(row[0] as string)
              ? translatedRow[0]
              : undefined,
            numbers: numbersIn(translatedRow.join(" | ")),
          }).toEqual({
            table: index,
            row: rowIndex,
            code: ONLY_CODE.test(row[0] as string) ? row[0] : undefined,
            numbers: numbersIn(row.join(" | ")),
          });
        });
      });
    });

    it("closes every bold and code span it opens", () => {
      expect(unbalancedLines(readPage(language, entry.page))).toEqual([]);
    });

    it("draws every bold and italic span, with no asterisks or underscores left on the page", async () => {
      expect(
        await strayMarkers(readPage(language, entry.page), language),
      ).toEqual([]);
    });

    it("has the English page's headings, steps, tables and list items", () => {
      const translated: string = readPage(language, entry.page);

      expect(
        scanMarkdown(translated).headings.map((heading: DocsHeading) => {
          return heading.level;
        }),
      ).toEqual(
        scanMarkdown(english).headings.map((heading: DocsHeading) => {
          return heading.level;
        }),
      );
      expect(stepCount(translated)).toBe(stepCount(english));
      expect(tableShape(translated)).toEqual(tableShape(english));
      expect(listItemCount(translated)).toBe(listItemCount(english));
    });

    it("writes its cards with an ASCII ': ' after the link, to the English cards' pages", () => {
      const translated: Array<string> = cardLines(
        readPage(language, entry.page),
      );

      expect(translated.length).toBe(cardLines(english).length);

      for (const line of translated) {
        expect({ line, ascii: CARD_LINE.test(line) }).toEqual({
          line,
          ascii: true,
        });
      }

      expect(cardTargets(translated)).toEqual(cardTargets(cardLines(english)));
    });

    it("links only to anchors that are headings of the page they open", () => {
      expect(anchorProblems(language, entry.page)).toEqual([]);
    });

    it("names every Dashboard label the English page names, as this language's Dashboard draws it", () => {
      const translated: string = readPage(language, entry.page);
      const missing: Array<string> = boldLabels(english)
        .filter((label: string): boolean => {
          return isDrawnLabel(entry.page, label);
        })
        .filter((label: string): boolean => {
          return !translated.includes(`**${drawnLabel(language, label)}**`);
        })
        .map((label: string): string => {
          return `${label} -> ${drawnLabel(language, label)}`;
        });

      expect(missing).toEqual([]);
    });

    it("names the Dashboard labels the English page names in plain words as this language's Dashboard draws them, on the same lines", () => {
      expect(unnamedPlainLabels(language, entry.page)).toEqual([]);
    });

    it("names every Admin Dashboard label as this language's Admin Dashboard draws it", () => {
      const translated: string = readPage(language, entry.page);
      const missing: Array<string> = Object.values(adminKeys(entry.page))
        .map((key: string): string => {
          return adminLabel(language, key);
        })
        .filter((drawn: string): boolean => {
          return !translated.includes(`**${drawn}**`);
        });

      expect(missing).toEqual([]);
    });

    it("gives every menu path, segment by segment, as this language's Dashboard draws it", () => {
      const translated: string = readPage(language, entry.page);
      const missing: Array<string> = menuPaths(english)
        .filter((found: MenuPath): boolean => {
          return (
            !listed(OTHER_CONSOLES, entry.page).includes(pathText(found)) &&
            !listed(PATHS_HELD_ELSEWHERE, entry.page).includes(
              pathText(found),
            ) &&
            found.segments.every((segment: string): boolean => {
              return isDrawnSegment(entry.page, segment);
            })
          );
        })
        .map((found: MenuPath): string => {
          return drawnPath(language, found);
        })
        .filter((drawn: string): boolean => {
          return !translated.includes(drawn);
        });

      expect(missing).toEqual([]);
    });

    it("gives every Admin Dashboard path as this language's Admin Dashboard draws it", () => {
      const translated: string = readPage(language, entry.page);
      const missing: Array<string> = Object.entries(adminPaths(entry.page))
        .map(([english, keys]: [string, Array<string | null>]): string => {
          return drawnAdminPath(language, english, keys);
        })
        .filter((drawn: string): boolean => {
          return !translated.includes(drawn);
        });

      expect(missing).toEqual([]);
    });

    it("keeps in English what every Dashboard, and other consoles, show in English, and names, as written", () => {
      const translated: string = readPage(language, entry.page);
      const missing: Array<string> = keptAsWritten(entry.page).filter(
        (name: string): boolean => {
          return !translated.includes(`**${name}**`);
        },
      );

      expect(missing).toEqual([]);
    });
  });

  describe("links into these pages from other pages", () => {
    it.each(LINKS_INTO_THESE_PAGES)(
      "$from links to the heading of $to it means ($anchor)",
      (link: LinkIntoPage) => {
        if (!hasPage(language, link.from)) {
          return;
        }

        const anchor: string | null = anchorInLanguage(
          language,
          link.to,
          link.anchor,
        );

        expect(anchor).not.toBeNull();
        expect(readPage(language, link.from)).toContain(
          `](/docs/${link.to}#${anchor})`,
        );
      },
    );
  });

  it("draws the Products menu items these pages name with the flat keys' words", () => {
    const locale: Record<string, unknown> = dashboardLocale(language);

    for (const item of PRODUCTS_MENU_ITEMS) {
      expect({ item: item.flat, drawn: nestedValue(locale, item.key) }).toEqual(
        {
          item: item.flat,
          drawn: drawnActionLabel(language, item.flat),
        },
      );
    }
  });
});

/*
 * The comparisons are the shared ones (DocsTranslationChecks); these pages
 * add line-for-line shape, menu paths in two ways of writing them, the
 * Admin Dashboard's own labels, and links into them.
 */
describe("the helpers, on these pages' shapes", () => {
  it("find a path written in one bold span, and one written a span per segment", () => {
    const markdown: string =
      "Open **Project Settings > Basic > Labels**, or **Project Settings** > **Advanced** > **Import from another tool**, and click **Add Role**.";

    expect(menuPaths(markdown)).toEqual([
      {
        segments: ["Project Settings", "Advanced", "Import from another tool"],
        segmented: true,
      },
      { segments: ["Project Settings", "Basic", "Labels"], segmented: false },
    ]);
    expect(boldLabels(markdown)).toEqual([
      "Project Settings",
      "Advanced",
      "Import from another tool",
      "Add Role",
    ]);
  });

  it("draw a path in the English page's way, and a bold span per segment in Persian", () => {
    const oneSpan: MenuPath = {
      segments: ["Project Settings", "Basic", "Labels"],
      segmented: false,
    };

    expect(drawnPath("en", oneSpan)).toBe(
      "**Project Settings > Basic > Labels**",
    );
    expect(drawnPath("de", oneSpan)).toBe(
      `**${[
        drawnActionLabel("de", "Project Settings"),
        drawnActionLabel("de", "Basic"),
        drawnActionLabel("de", "Labels"),
      ].join(PATH_SEPARATOR)}**`,
    );
    expect(drawnPath("fa", oneSpan)).toBe(
      [
        drawnActionLabel("fa", "Project Settings"),
        drawnActionLabel("fa", "Basic"),
        drawnActionLabel("fa", "Labels"),
      ]
        .map((segment: string): string => {
          return `**${segment}**`;
        })
        .join(PATH_SEPARATOR),
    );
  });

  it("draw a table's create button as the table does", () => {
    expect(drawnLabel("en", "Create Team")).toBe("Create Team");
    expect(drawnLabel("de", "Create Team")).toBe(
      drawnCreateButton("de", "Create Team"),
    );
    expect(drawnLabel("de", "Add Role")).toBe(
      drawnActionLabel("de", "Add Role"),
    );
  });

  it("read an Admin Dashboard label by its key", () => {
    expect(adminLabel("en", "pages.userProjects.addToProject")).toBe(
      "Add to Project",
    );
    expect(adminLabel("de", "breadcrumbs.globalLlmProviders")).not.toBe("");
  });

  it("draw an Admin Dashboard path from its keys, keeping the product's name and a label with no key as written", () => {
    const english: string = "Admin Dashboard > Settings > Push Notifications";
    const keys: Array<string | null> = [
      null,
      "breadcrumbs.settings",
      "Push Notifications",
    ];

    expect(drawnAdminPath("en", english, keys)).toBe(`**${english}**`);
    expect(drawnAdminPath("de", english, keys)).toBe(
      `**Admin Dashboard > ${adminLabel("de", "breadcrumbs.settings")} > ${adminLabel("de", "Push Notifications")}**`,
    );
    expect(drawnAdminPath("fa", english, keys)).toBe(
      `**Admin Dashboard** > **${adminLabel("fa", "breadcrumbs.settings")}** > **${adminLabel("fa", "Push Notifications")}**`,
    );
    // A key with no dots is an entry looked up by its English text.
    expect(adminLabel("de", "Push Notifications")).not.toBe(
      "Push Notifications",
    );
    expect(adminValues("en")).toContain(ADMIN_DASHBOARD);
  });

  it("lay a translation beside its English page by what each line is", () => {
    const page: string = ["# Title", "", "| A | B |", "| --- | --- |"].join(
      "\n",
    );
    const shifted: string = [
      "# Titel",
      "",
      "",
      "| A | B |",
      "| --- | --- |",
    ].join("\n");

    expect(lineShape(page)).toEqual(["#", "", "|", "|"]);
    expect(lineShape(shifted)).not.toEqual(lineShape(page));
  });

  it("read the numbers a row states, in any digits, decimal mark or digit groups", () => {
    expect(numbersIn("TCP 5228–5230 and 443")).toEqual(["443", "5228", "5230"]);
    expect(numbersIn("TCP ۵۲۲۸–۵۲۳۰ و ۴۴۳")).toEqual(["443", "5228", "5230"]);
    expect(numbersIn("version 1,5.0")).toEqual(["1.5", "0"].sort());
    // Korean's two-factor authentication is a name, not a 2; a step's 2 still is.
    expect(numbersIn("비밀번호 로그인, 2단계 인증, 팀")).toEqual([]);
    expect(numbersIn("2단계: 앱 연결")).toEqual(["2"]);
  });

  it("find a label as words of their own, and in Chinese, Japanese or Korean beside the words around it", () => {
    const condition: string =
      "every rule that notifies a phone is set to Critical alert, the default, or Standard, which follows";

    expect(namesLabel(condition, "Critical alert")).toBe(true);
    expect(namesLabel(condition, "Standard")).toBe(true);
    expect(
      namesLabel(
        'Rule{"Its on-call rule set<br/>to Critical alert?"}',
        "Critical alert",
      ),
    ).toBe(true);
    expect(
      namesLabel(
        "Critical alerts on iOS require the entitlement",
        "Critical alert",
      ),
    ).toBe(false);
    expect(
      namesLabel("auf „Normal“, das den Toneinstellungen folgt", "Normal"),
    ).toBe(true);
    expect(namesLabel("Normalerweise bleibt es still", "Normal")).toBe(false);
    expect(namesLabel("pas de Standardisation", "Standard")).toBe(false);
    expect(namesLabel("या 'सामान्य' पर सेट", "सामान्य")).toBe(true);
    expect(namesLabel("सामान्यतः यह बजता है", "सामान्य")).toBe(false);
    expect(namesLabel("设为普通的推送规则", "普通")).toBe(true);
    expect(namesLabel("'일반'으로 설정된 푸시 규칙", "일반")).toBe(true);
  });

  it("find a line whose code span is closed by asterisks", () => {
    const broken: string = "**Probe** / `161** on the device";

    expect(unbalancedLines(broken)).toEqual([broken]);
    expect(unbalancedLines("Use `a ** b` here.")).toEqual([]);
  });

  it("count the steps of every :::steps block, and only those", () => {
    const markdown: string = [
      "# Page",
      ":::steps",
      "### One",
      "```bash",
      "### not a step",
      "```",
      "### Two",
      ":::",
      "### After the steps",
    ].join("\n");

    expect(stepCount(markdown)).toBe(2);
  });

  it("read the tab labels of a page", () => {
    expect(
      tabLabels(
        [":::tabs", "@tab Docker Compose", "x", "@tab Kubernetes", ":::"].join(
          "\n",
        ),
      ),
    ).toEqual(["Docker Compose", "Kubernetes"]);
  });
});
