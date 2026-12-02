import DocsNav, {
  DocsNavSections,
  NavGroup,
  NavLink,
} from "../../../FeatureSet/Docs/Utils/Nav";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import {
  DocsHeading,
  ScannedPage,
  hasPage,
  parseDocsLink,
  readPage,
  scanMarkdown,
} from "./DocsContentSupport";
import {
  dashboardLocale,
  drawnActionLabel,
  isActionLabel,
} from "./DocsDashboardLabels";
import {
  DashboardGoToShortcut,
  getDashboardGoToShortcuts,
} from "../../../FeatureSet/Dashboard/src/Utils/KeyboardShortcuts";
import {
  namesMissingOrOutOfOrder,
  productsMenuGroupKeys,
} from "./DocsProductsMenu";
import {
  CARD_LINE,
  anchorProblems,
  boldSpans,
  cardLines,
  cardTargets,
  comparableFence,
  diagramSkeleton,
  inlineCode,
  listItemCount,
  navTitle,
  prose,
  tableShape,
} from "./DocsTranslationChecks";
import { exploreCardLines, exploreSections } from "./GettingStartedPage";
import { lineShape, pathWithArrows } from "./DocsPageShape";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Docs overhaul task 5: the Introduction group - Getting Started, the
 * Quickstart, Core Concepts, Home Page & Shortcuts and Your Account - in
 * every docs language. Each translation says what the English page says:
 * the same sections, tables, lists, cards and diagrams, links that land on a
 * heading in the reader's language, a title that is the nav link's, and the
 * product named the way that language's product draws it.
 *
 * "The way the product draws it" has four sources on these pages:
 *
 *   - A bold Dashboard label (DocsDashboardLabels) is its value in that
 *     language's Dashboard locale, Persian included, as on the on-call,
 *     runbook, workflow and OpenTelemetry pages (drawnActionLabel, which
 *     also fills "Create {{itemName}}" and "Edit {{itemName}}"). Menu paths
 *     ("A → B → C") are drawn segment by segment.
 *   - The user menu (Profile, and the theme row's Theme, Light, Dark and
 *     System, are flat keys; Admin Settings and Sign Out are the Dashboard's
 *     userProfile.* keys) and the sign-in page (the Accounts app's own
 *     locale) are read from where those screens read them
 *     (USER_MENU_LABELS, SIGN_IN_LABELS).
 *   - Bold words that are Dashboard labels only by coincidence - a concept
 *     introduced in prose, a list item's lead - are PROSE, with why.
 *   - Getting Started's folded sections under Explore the docs are the
 *     docs' own sidebar section titles (Docs/Locales navSections), in
 *     sidebar order.
 */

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

const GETTING_STARTED: string = "introduction/getting-started";
const QUICKSTART: string = "introduction/quickstart";
const CORE_CONCEPTS: string = "introduction/core-concepts";
const HOME: string = "introduction/home";
const YOUR_ACCOUNT: string = "introduction/your-account";

const PAGES: ReadonlyArray<TranslatedPage> = [
  { page: GETTING_STARTED, navTitle: "Getting Started" },
  { page: QUICKSTART, navTitle: "Quickstart" },
  { page: CORE_CONCEPTS, navTitle: "Core Concepts" },
  { page: HOME, navTitle: "Home Page & Shortcuts" },
  { page: YOUR_ACCOUNT, navTitle: "Your Account" },
];

const PAGE_NAMES: Array<string> = PAGES.map((entry: TranslatedPage): string => {
  return entry.page;
});

/*
 * Bold words that are Dashboard labels by coincidence but are prose where the
 * English page uses them: a concept introduced in a sentence ("A **project**
 * holds everything"), which a translation words as its grammar needs.
 */
const PROSE: Record<string, Array<string>> = {
  // "An **incident** is a problem that affects your users."
  [GETTING_STARTED]: ["incident", "alert"],
  [CORE_CONCEPTS]: [
    // Each concept, bolded where it is first explained.
    "project",
    "teams",
    "monitor",
    "criteria",
    "episode",
    "on-call policy",
    "on-call schedule",
    "status page",
    "subscribers",
    "Scheduled maintenance",
    "Telemetry",
    "Labels",
    "Owners",
    /*
     * "Your **account** is separate from your projects": the user's own
     * account. The Dashboard's "account" is a cloud account's identifier
     * line.
     */
    "account",
    // "A **service** is an application or microservice you run" (What you watch).
    "service",
    // "An **API key** is the other kind" (What you install, and the keys).
    "API key",
  ],
  /*
   * "**Language**: the dashboard starts in your browser's language" - a list
   * item's lead. The footer's language menu lists languages by their own
   * names and shows no "Language" label.
   */
  [YOUR_ACCOUNT]: ["Language"],
};

/*
 * The user menu at the top right: its items are the Dashboard's
 * userProfile.* keys (Components/Header/UserProfile.tsx), not flat labels.
 */
const USER_MENU_LABELS: Record<string, string> = {
  "My Notifications & On-Call": "userSettings",
  "Admin Dashboard": "adminDashboard",
  "Sign Out": "signOut",
};

/*
 * The sign-in page is the Accounts app, with a locale of its own
 * (Accounts/src/Locales): login.* keys, by their English text.
 */
const SIGN_IN_LABELS: Record<string, Array<string>> = {
  "Sign in with a passkey": ["login", "passkey", "signIn"],
  "Forgot password?": ["login", "forgotPassword"],
  "Lost access to your authenticator?": ["login", "twoFactor", "lostAccess"],
  // The second step a sign-in asks someone to set up (#9764).
  "Verify and Sign In": ["login", "twoFactorEnrolment", "submitButton"],
  "Register Security Key": ["login", "twoFactorEnrolment", "securityKeyButton"],
  "Choose another way": ["login", "twoFactorEnrolment", "chooseAnotherWay"],
};

const ACCOUNTS_LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Accounts/src/Locales",
);

const DOCS_LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Docs/Locales",
);

function accountsLabel(language: string, keys: Array<string>): string {
  let value: unknown = JSON.parse(
    fs.readFileSync(
      path.join(ACCOUNTS_LOCALES_DIR, `${language}.json`),
      "utf8",
    ),
  ) as unknown;

  for (const key of keys) {
    value = (value as Record<string, unknown>)[key];
  }

  return value as string;
}

function userMenuLabel(language: string, key: string): string {
  const userProfile: Record<string, string> = dashboardLocale(language)[
    "userProfile"
  ] as Record<string, string>;

  return userProfile[key] as string;
}

// A docs sidebar section's title in a language (Docs/Locales navSections).
function sectionTitle(language: string, section: string): string {
  const locale: { navSections: Record<string, string> } = JSON.parse(
    fs.readFileSync(path.join(DOCS_LOCALES_DIR, `${language}.json`), "utf8"),
  ) as { navSections: Record<string, string> };

  return locale.navSections[section] as string;
}

const PATH_SEPARATOR: string = " → ";

function englishPage(page: string): string {
  return readPage("en", page);
}

// The bold spans of a page that are one label, not a path.
function boldLabels(markdown: string): Array<string> {
  return boldSpans(prose(markdown)).filter((span: string): boolean => {
    return !span.includes(PATH_SEPARATOR);
  });
}

// The bold spans of a page that are a path of Dashboard labels.
function menuPaths(markdown: string): Array<Array<string>> {
  return boldSpans(prose(markdown))
    .filter((span: string): boolean => {
      return span.includes(PATH_SEPARATOR);
    })
    .map((span: string): Array<string> => {
      return span.split(PATH_SEPARATOR).map((segment: string): string => {
        return segment.trim();
      });
    })
    .filter((segments: Array<string>): boolean => {
      return segments.every((segment: string): boolean => {
        return isActionLabel(segment);
      });
    });
}

// The index of the English "## " heading with this text.
function englishSectionIndex(page: string, text: string): number {
  const index: number = scanMarkdown(englishPage(page))
    .headings.filter((heading: DocsHeading): boolean => {
      return heading.level === 2;
    })
    .findIndex((heading: DocsHeading): boolean => {
      return heading.text === text;
    });

  expect({ page: page, section: text, found: index >= 0 }).toEqual({
    page: page,
    section: text,
    found: true,
  });

  return index;
}

// The nav groups a page links into, by title.
function groupsLinkedFrom(markdown: string): Set<string> {
  const pages: Set<string> = new Set(
    scanMarkdown(markdown)
      .links.map((link: { target: string }): string | null => {
        return parseDocsLink(link.target)?.page || null;
      })
      .filter((page: string | null): page is string => {
        return page !== null;
      }),
  );

  return new Set(
    DocsNav.filter((group: NavGroup): boolean => {
      return group.links.some((link: NavLink): boolean => {
        return pages.has(link.url.replace(/^\/docs\//, ""));
      });
    }).map((group: NavGroup): string => {
      return group.title;
    }),
  );
}

/*
 * Home Page & Shortcuts names the dashboard's own ways around: the products
 * menu (Utils/NavigationItems.tsx reads navbar.categories.* and
 * navbar.items.*), the go-to shortcuts (Utils/KeyboardShortcuts.ts reads each
 * one's titleKey) and Search (pages and actions by their flat keys). Each is
 * read the way that screen reads it: the language's value, else the English.
 */
function navbarText(language: string, keys: Array<string>): string | null {
  let value: unknown = dashboardLocale(language);

  for (const key of keys) {
    if (!value || typeof value !== "object") {
      return null;
    }

    value = (value as Record<string, unknown>)[key];
  }

  return typeof value === "string" && value.trim() ? value : null;
}

function drawnNavbarText(
  language: string,
  keys: Array<string>,
  englishDefault: string,
): string {
  return navbarText(language, keys) || navbarText("en", keys) || englishDefault;
}

// The essentials the menu opens with, by their keys and English titles.
const ESSENTIALS: ReadonlyArray<{ key: string; english: string }> = [
  { key: "monitorsTitle", english: "Monitors" },
  { key: "incidentsTitle", english: "Incidents" },
  { key: "alertsTitle", english: "Alerts" },
  { key: "onCallDutyTitle", english: "On-Call" },
  { key: "statusPagesTitle", english: "Status Pages" },
  { key: "scheduledMaintenanceTitle", english: "Scheduled Maintenance" },
  { key: "slosTitle", english: "SLOs" },
];

// The pages and the actions Home's Search section names, by their English titles.
const SEARCH_PAGES: ReadonlyArray<string> = [
  "API Keys",
  "Delete Project",
  "On-Call Schedules",
  "Incident Severity",
  "Notification Methods",
];

const SEARCH_ACTIONS: ReadonlyArray<string> = [
  "Declare Incident",
  "Create Monitor",
  "Delete Project",
];

/*
 * The settings Search finds by the names their cards show, and the pages
 * they are on: written as this language's dashboard draws them, which is
 * what a reader types (SearchDocs checks each finds its page first).
 */
const SEARCH_SETTINGS: ReadonlyArray<[string, string]> = [
  ["Require SSO to Sign In", "SSO"],
  ["Custom SMTP Configs", "Notification Channels"],
];

/*
 * The words Search knows besides the page names: aliases and keywords, all
 * English (Components/CommandPalette/PageSearchIndex.ts), so a translation
 * keeps them as they are typed.
 */
const SEARCH_WORDS: ReadonlyArray<string> = [
  "on-call",
  "on call",
  "oncall",
  "pager",
  "escalation",
  "rota",
  "2fa",
  "remove project",
  "incident custom fields",
  "incidnet",
];

/*
 * How Search draws a page's or an action's title: the palette translates it
 * with translateText (Common/UI/Utils/TranslateTemplate), a flat-key lookup
 * with the English kept when the locale has none - no Create or Delete
 * template, unlike a button.
 */
function searchTitle(language: string, english: string): string {
  const value: unknown = dashboardLocale(language)[english];

  return typeof value === "string" && value.trim() ? value : english;
}

// The text under the "## " heading at an index, up to the next one.
function sectionAt(markdown: string, sectionIndex: number): string {
  const lines: Array<string> = markdown.split("\n");
  const starts: Array<number> = lines
    .map((line: string, index: number): number => {
      return line.startsWith("## ") ? index : -1;
    })
    .filter((index: number): boolean => {
      return index >= 0;
    });
  const start: number = starts[sectionIndex] as number;
  const end: number | undefined = starts[sectionIndex + 1];

  return lines.slice(start, end).join("\n");
}

/*
 * The Quickstart's three sections that walk a guided setup (#7332), by
 * their English headings. A translation holds them line for line: on each
 * line, the same Dashboard labels as that language draws them, the same
 * code, the same screenshot and the same links.
 */
const QUICKSTART_GUIDED_SECTIONS: ReadonlyArray<string> = [
  "Monitor your website",
  "Get paged when it goes down",
  "Publish a status page",
];

// Every bold span of a line, as often as it appears.
const BOLD_SPAN: RegExp = /\*\*([^*\n]+?)\*\*/g;
const CODE_SPAN: RegExp = /`([^`\n]+)`/g;
const SCREEN_ADDRESS: RegExp = /\]\((screen:[a-z0-9-]+)\)/g;
// A link's target, without its anchor: anchors are localized.
const LINK_TARGET: RegExp = /\]\((\/docs\/[^)#\s]+)(?:#[^)\s]*)?\)/g;

function matchesOf(line: string, pattern: RegExp): Array<string> {
  return Array.from(line.matchAll(pattern)).map(
    (match: RegExpMatchArray): string => {
      return (match[1] as string).trim();
    },
  );
}

// A bold span as this language's Dashboard draws it: a label, or a menu path.
function drawnSpan(language: string, english: string): string {
  if (!english.includes(PATH_SEPARATOR)) {
    return drawnActionLabel(language, english);
  }

  return pathWithArrows(
    english.split(PATH_SEPARATOR).map((segment: string): string => {
      return drawnActionLabel(language, segment.trim());
    }),
    language,
  );
}

// What a line names, in a form two languages can be compared by.
interface QuickstartLineFacts {
  line: number;
  bold: Array<string>;
  code: Array<string>;
  screens: Array<string>;
  links: Array<string>;
}

function quickstartLineFacts(
  language: string,
  lines: Array<string>,
  toDrawn: (span: string) => string,
): Array<QuickstartLineFacts> {
  return lines.map((text: string, index: number): QuickstartLineFacts => {
    return {
      line: index,
      bold: matchesOf(text, BOLD_SPAN).map(toDrawn).sort(),
      code: matchesOf(text, CODE_SPAN).sort(),
      screens: matchesOf(text, SCREEN_ADDRESS),
      links: matchesOf(text, LINK_TARGET).map((target: string): string => {
        return parseDocsLink(target)?.page || `${language}:${target}`;
      }),
    };
  });
}

/*
 * The lines under the heading a page has where the English Home page has
 * this one, up to the next heading: the headings of a translation sit at the
 * English ones' places (each page's "headings, tables and list items").
 */
function homeSectionLike(markdown: string, englishHeading: string): string {
  const englishHeadings: Array<DocsHeading> = scanMarkdown(
    englishPage(HOME),
  ).headings;
  const index: number = englishHeadings.findIndex(
    (heading: DocsHeading): boolean => {
      return heading.text === englishHeading;
    },
  );

  expect({ heading: englishHeading, found: index >= 0 }).toEqual({
    heading: englishHeading,
    found: true,
  });

  const headings: Array<DocsHeading> = scanMarkdown(markdown).headings;
  const start: DocsHeading = headings[index] as DocsHeading;
  const end: DocsHeading | undefined = headings[index + 1];

  return markdown
    .split("\n")
    .slice(start.line - 1, end ? end.line - 1 : undefined)
    .join("\n");
}

// The welcome checklist table's body rows: one per step.
function welcomeChecklistRows(markdown: string): Array<string> {
  return homeSectionLike(markdown, "The welcome checklist")
    .split("\n")
    .filter((line: string): boolean => {
      return line.startsWith("| **");
    });
}

// A table row's cells, trimmed.
function rowCells(row: string): Array<string> {
  return row
    .slice(1, -1)
    .split("|")
    .map((cell: string): string => {
      return cell.trim();
    });
}

function drawnLabels(language: string, labels: Array<string>): Array<string> {
  return labels.map((label: string): string => {
    return drawnActionLabel(language, label);
  });
}

// The headline section's line that names a bold label.
function headlineLineWith(markdown: string, label: string): string {
  const lines: Array<string> = homeSectionLike(markdown, "The headline")
    .split("\n")
    .filter((line: string): boolean => {
      return line.includes(`**${label}**`);
    });

  expect({ label: label, lines: lines.length }).toEqual({
    label: label,
    lines: 1,
  });

  return lines[0] as string;
}

describe("the lists this test keeps", () => {
  it("name only bold Dashboard labels the English page has", () => {
    for (const page of Object.keys(PROSE)) {
      expect(PAGE_NAMES).toContain(page);

      const labels: Array<string> = boldLabels(englishPage(page));

      for (const label of PROSE[page] as Array<string>) {
        expect({ page: page, label: label, ok: true }).toEqual({
          page: page,
          label: label,
          ok: labels.includes(label) && isActionLabel(label),
        });
      }
    }
  });

  it("name user menu and sign-in labels the English Your Account page bolds, and a flat label only where it bolds it once", () => {
    const labels: Array<string> = boldLabels(englishPage(YOUR_ACCOUNT));

    for (const label of [
      ...Object.keys(USER_MENU_LABELS),
      ...Object.keys(SIGN_IN_LABELS),
    ]) {
      expect({ label: label, bold: labels.includes(label) }).toEqual({
        label: label,
        bold: true,
      });
    }

    /*
     * A sign-in label may also be a flat label - the sign-in page's Register
     * Security Key is the Dashboard's button too, worded otherwise in some
     * languages (#9764) - when the page bolds it once, where it names the
     * sign-in page. The page's Dashboard labels are checked without the
     * sign-in labels, so a second, Dashboard use would go unchecked.
     */
    for (const label of Object.keys(SIGN_IN_LABELS)) {
      if (!isActionLabel(label)) {
        continue;
      }

      expect({
        label: label,
        bolded: englishPage(YOUR_ACCOUNT).split(`**${label}**`).length - 1,
      }).toEqual({ label: label, bolded: 1 });
    }

    /*
     * A user menu item may also be a flat label - "Sign Out" is the audit
     * log's action too (#9212) - when both say the same in every language:
     * it is one name, so the page cannot quote the wrong one.
     */
    for (const [label, key] of Object.entries(USER_MENU_LABELS)) {
      if (!isActionLabel(label)) {
        continue;
      }

      for (const language of LANGUAGES) {
        expect({
          label: label,
          language: language,
          flat: dashboardLocale(language)[label],
        }).toEqual({
          label: label,
          language: language,
          flat: userMenuLabel(language, key),
        });
      }
    }

    for (const [label, key] of Object.entries(USER_MENU_LABELS)) {
      expect(userMenuLabel("en", key)).toBe(label);
    }

    for (const [label, keys] of Object.entries(SIGN_IN_LABELS)) {
      expect(accountsLabel("en", keys)).toBe(label);
    }
  });

  it("find plenty to check on every page", () => {
    for (const page of PAGE_NAMES) {
      const labels: number = boldLabels(englishPage(page)).filter(
        (label: string): boolean => {
          return isActionLabel(label);
        },
      ).length;

      // Getting Started names two controls; the others dozens.
      const enough: number = page === GETTING_STARTED ? 2 : 15;

      expect({ page: page, enough: labels >= enough }).toEqual({
        page: page,
        enough: true,
      });
    }
  });
});

describe("the English pages", () => {
  it.each(PAGES)("$page is titled as its nav link", (entry: TranslatedPage) => {
    expect(englishPage(entry.page).split("\n")[0]).toBe(`# ${entry.navTitle}`);
  });

  it("bold only Dashboard labels, or paths of them, in the Quickstart's guided setup sections", () => {
    for (const heading of QUICKSTART_GUIDED_SECTIONS) {
      const section: string = sectionAt(
        englishPage(QUICKSTART),
        englishSectionIndex(QUICKSTART, heading),
      );

      for (const span of matchesOf(section, BOLD_SPAN)) {
        expect({
          heading,
          span,
          drawn: span.split(PATH_SEPARATOR).every((segment: string) => {
            return isActionLabel(segment.trim());
          }),
        }).toEqual({ heading, span, drawn: true });
      }
    }
  });

  it.each(PAGES)(
    "$page ends on a Next steps section of cards",
    (entry: TranslatedPage) => {
      const scanned: ScannedPage = scanMarkdown(englishPage(entry.page));
      const last: DocsHeading = scanned.headings[
        scanned.headings.length - 1
      ] as DocsHeading;

      expect(last).toEqual(expect.objectContaining({ level: 2 }));
      expect(last.text).toBe("Next steps");
      expect(cardLines(englishPage(entry.page)).length).toBeGreaterThan(0);
    },
  );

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

  /*
   * Since #6822 the page chooses a path first, and folds the full index:
   * each sidebar section is a `:::details` named as the sidebar names it,
   * its cards inside (GettingStartedPage.ts).
   */
  it("Getting Started explores the docs section by section, in sidebar order, after Get Started", () => {
    const explore: Array<string> = exploreSections(
      englishPage(GETTING_STARTED),
      englishSectionIndex(GETTING_STARTED, "Explore the docs"),
    ).map((section: { title: string }): string => {
      return section.title;
    });

    expect(explore).toEqual(
      DocsNavSections.filter((section: string): boolean => {
        return section !== "Get Started";
      }),
    );
  });

  it("Getting Started's cards under each section open only that section's pages", () => {
    const markdown: string = englishPage(GETTING_STARTED);
    let checked: number = 0;

    for (const section of DocsNavSections.filter((title: string) => {
      return title !== "Get Started";
    })) {
      for (const line of exploreCardLines(
        markdown,
        englishSectionIndex(GETTING_STARTED, "Explore the docs"),
        section,
      )) {
        if (!CARD_LINE.test(line)) {
          continue;
        }

        const page: string = (cardTargets([line])[0] as string).replace(
          /^\/docs\//,
          "",
        );
        const group: NavGroup | undefined = DocsNav.find(
          (candidate: NavGroup): boolean => {
            return candidate.links.some((link: NavLink): boolean => {
              return link.url === `/docs/${page}`;
            });
          },
        );

        expect({ line: line, section: group?.section }).toEqual({
          line: line,
          section: section,
        });
        checked++;
      }
    }

    expect(checked).toBeGreaterThan(20);
  });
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

    it("keeps every code block, and builds every diagram the same way", () => {
      const translated: ScannedPage = scanMarkdown(
        readPage(language, entry.page),
      );

      expect(translated.fences.map(comparableFence)).toEqual(
        scanMarkdown(english).fences.map(comparableFence),
      );
    });

    it("keeps every piece of inline code", () => {
      expect(inlineCode(readPage(language, entry.page))).toEqual(
        inlineCode(english),
      );
    });

    it("has the English page's headings, tables and list items", () => {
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
      expect(tableShape(translated)).toEqual(tableShape(english));
      expect(listItemCount(translated)).toBe(listItemCount(english));
    });

    it("writes its cards with an ASCII ': ' after the link, to the English cards' pages", () => {
      const translated: Array<string> = cardLines(
        readPage(language, entry.page),
      );

      expect(translated.length).toBe(cardLines(english).length);

      for (const line of translated) {
        expect({ line: line, ascii: CARD_LINE.test(line) }).toEqual({
          line: line,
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
      const proseWords: Array<string> = PROSE[entry.page] || [];
      // The sign-in page's labels, checked as it draws them (Your Account).
      const signInWords: Array<string> =
        entry.page === YOUR_ACCOUNT ? Object.keys(SIGN_IN_LABELS) : [];
      const missing: Array<string> = boldLabels(english)
        .filter((label: string): boolean => {
          return (
            isActionLabel(label) &&
            !proseWords.includes(label) &&
            !signInWords.includes(label)
          );
        })
        .filter((label: string): boolean => {
          return !translated.includes(
            `**${drawnActionLabel(language, label)}**`,
          );
        })
        .map((label: string): string => {
          return `${label} -> ${drawnActionLabel(language, label)}`;
        });

      expect(missing).toEqual([]);
    });

    it("gives every menu path, segment by segment, as this language's Dashboard draws it", () => {
      const translated: string = readPage(language, entry.page);
      const missing: Array<string> = menuPaths(english)
        .map((segments: Array<string>): string => {
          return pathWithArrows(
            segments.map((segment: string): string => {
              return drawnActionLabel(language, segment);
            }),
            language,
          );
        })
        .filter((localized: string): boolean => {
          return !translated.includes(`**${localized}**`);
        });

      expect(missing).toEqual([]);
    });
  });

  describe("Getting Started", () => {
    it("explores the docs under this language's sidebar section titles, in order", () => {
      const explore: Array<string> = exploreSections(
        readPage(language, GETTING_STARTED),
        englishSectionIndex(GETTING_STARTED, "Explore the docs"),
      ).map((section: { title: string }): string => {
        return section.title;
      });

      expect(explore).toEqual(
        DocsNavSections.filter((section: string): boolean => {
          return section !== "Get Started";
        }).map((section: string): string => {
          return sectionTitle(language, section);
        }),
      );
    });

    it("links into every nav group, as the English page does", () => {
      expect(
        Array.from(groupsLinkedFrom(readPage(language, GETTING_STARTED))),
      ).toEqual(Array.from(groupsLinkedFrom(englishPage(GETTING_STARTED))));
      expect(groupsLinkedFrom(englishPage(GETTING_STARTED)).size).toBe(
        DocsNav.filter((group: NavGroup): boolean => {
          return group.links.some((link: NavLink): boolean => {
            return link.url.startsWith("/docs/");
          });
        }).length,
      );
    });
  });

  describe("Your Account", () => {
    it("says what a new password ends, after the steps that set one", () => {
      // What closes a "### " section, found by its place among them: the words differ.
      const closingWords: (markdown: string, heading: number) => string = (
        markdown: string,
        heading: number,
      ): string => {
        const lines: Array<string> = markdown.split("\n");
        const headings: Array<number> = lines.flatMap(
          (line: string, index: number): Array<number> => {
            return line.startsWith("### ") ? [index] : [];
          },
        );
        const section: string = lines
          .slice(headings[heading], headings[heading + 1])
          .join("\n");

        return section.slice(section.lastIndexOf(":::") + 3).trim();
      };

      const heading: number = englishPage(YOUR_ACCOUNT)
        .split("\n")
        .filter((line: string): boolean => {
          return line.startsWith("### ");
        })
        .indexOf("### Change your password");

      const english: string = closingWords(englishPage(YOUR_ACCOUNT), heading);
      const translated: string = closingWords(
        readPage(language, YOUR_ACCOUNT),
        heading,
      );

      expect(english).toContain(
        "any password reset link or sign-in link already sent stops working",
      );
      expect(translated).not.toBe("");
      expect(translated).not.toBe(english);
    });

    it("names the user menu's items as this language's Dashboard draws them", () => {
      const translated: string = readPage(language, YOUR_ACCOUNT);

      for (const [english, key] of Object.entries(USER_MENU_LABELS)) {
        const drawn: string = userMenuLabel(language, key);

        expect({ english: english, drawn: drawn, ok: true }).toEqual({
          english: english,
          drawn: drawn,
          ok: translated.includes(`**${drawn}**`),
        });
      }
    });

    it("names the sign-in page's links as this language's sign-in page draws them", () => {
      const translated: string = readPage(language, YOUR_ACCOUNT);

      for (const [english, keys] of Object.entries(SIGN_IN_LABELS)) {
        const drawn: string = accountsLabel(language, keys);

        expect({ english: english, drawn: drawn, ok: true }).toEqual({
          english: english,
          drawn: drawn,
          ok: translated.includes(`**${drawn}**`),
        });
      }
    });
  });

  describe("Quickstart", () => {
    const translated: string = readPage(language, QUICKSTART);

    it("lays every line beside the English one", () => {
      expect(lineShape(translated)).toEqual(lineShape(englishPage(QUICKSTART)));
    });

    it("walks the three guided setups line for line, each Dashboard label as this language's Dashboard draws it", () => {
      for (const heading of QUICKSTART_GUIDED_SECTIONS) {
        const index: number = englishSectionIndex(QUICKSTART, heading);
        const englishLines: Array<string> = sectionAt(
          englishPage(QUICKSTART),
          index,
        ).split("\n");
        const translatedLines: Array<string> = sectionAt(
          translated,
          index,
        ).split("\n");

        expect({ heading, lines: translatedLines.length }).toEqual({
          heading,
          lines: englishLines.length,
        });
        expect({
          heading,
          facts: quickstartLineFacts(
            language,
            translatedLines,
            (span: string): string => {
              return span;
            },
          ),
        }).toEqual({
          heading,
          facts: quickstartLineFacts(
            language,
            englishLines,
            (span: string): string => {
              return drawnSpan(language, span);
            },
          ),
        });
      }
    });
  });

  describe("Home Page & Shortcuts", () => {
    const translated: string = readPage(language, HOME);

    it("names the products menu's essentials and its folded groups as this language's menu draws them", () => {
      const finding: string = sectionAt(
        translated,
        englishSectionIndex(HOME, "Finding your way around"),
      );
      const categories: Record<string, string> = (
        dashboardLocale("en")["navbar"] as {
          categories: Record<string, string>;
        }
      ).categories;
      const names: Array<string> = [
        ...ESSENTIALS.map((item: { key: string; english: string }): string => {
          return drawnNavbarText(
            language,
            ["navbar", "items", item.key],
            item.english,
          );
        }),
        ...Object.entries(categories)
          .filter(([key]: [string, string]): boolean => {
            return key !== "essentials";
          })
          .map(([key, english]: [string, string]): string => {
            return drawnNavbarText(
              language,
              ["navbar", "categories", key],
              english,
            );
          }),
      ];

      expect(names.length).toBeGreaterThanOrEqual(14);

      for (const name of names) {
        expect({ name: name, named: finding.includes(name) }).toEqual({
          name: name,
          named: true,
        });
      }
    });

    it("lists the folded groups in the order this language's menu does, each as the menu names it", () => {
      const finding: string = sectionAt(
        translated,
        englishSectionIndex(HOME, "Finding your way around"),
      );
      const folded: Array<string> = productsMenuGroupKeys()
        .filter((key: string): boolean => {
          return key !== "navbar.categories.essentials";
        })
        .map((key: string): string => {
          return drawnNavbarText(
            language,
            key.split("."),
            navbarText("en", key.split(".")) as string,
          );
        });

      // Security, the group of Security Events and Data Security, is second.
      expect(folded[1]).toBe(
        drawnNavbarText(
          language,
          ["navbar", "categories", "security"],
          "Security",
        ),
      );
      expect({
        language: language,
        misplaced: namesMissingOrOutOfOrder(finding, folded),
      }).toEqual({ language: language, misplaced: [] });
    });

    it("names each go-to destination as this language's shortcuts dialog draws it", () => {
      const goTo: Array<string> = sectionAt(
        translated,
        englishSectionIndex(HOME, "Keyboard shortcuts"),
      )
        .split("\n")
        .filter((line: string): boolean => {
          return line.startsWith("| `g`");
        })
        .map((line: string): string => {
          return (line.split("|")[2] as string).trim();
        });

      expect(goTo).toEqual(
        getDashboardGoToShortcuts().map(
          (shortcut: DashboardGoToShortcut): string => {
            return drawnNavbarText(
              language,
              shortcut.titleKey.split("."),
              shortcut.defaultTitle,
            );
          },
        ),
      );
    });

    /*
     * Help's row and the dialog it opens are titled keyboardShortcuts.title.
     * Until #7235, eleven languages drew it in English and their pages
     * quoted the English; a page that quotes it once in its own words and
     * once in English would still pass the check of every label above.
     */
    it("quotes Help's Keyboard shortcuts row wherever the English page does, as this language's Help and dialog title it", () => {
      const quoted: number =
        englishPage(HOME).split("**Keyboard shortcuts**").length - 1;
      const title: string = drawnNavbarText(
        language,
        ["keyboardShortcuts", "title"],
        "Keyboard shortcuts",
      );

      // The Help paragraph, and the shortcuts section's own line.
      expect(quoted).toBe(2);
      expect({
        language: language,
        quoted: translated.split(`**${title}**`).length - 1,
      }).toEqual({ language: language, quoted: quoted });
    });

    /*
     * The section that row leads to is named as the row and the dialog are:
     * a reader who chose "鍵盤快速鍵" in Help finds a section of that name, not
     * "鍵盤快捷鍵" (Traditional Chinese, until the UI review of #7235).
     */
    it("names its Keyboard shortcuts section as this language's dialog is titled", () => {
      const headingLine: string = sectionAt(
        translated,
        englishSectionIndex(HOME, "Keyboard shortcuts"),
      ).split("\n")[0] as string;

      expect(headingLine.startsWith("## ")).toBe(true);

      const heading: string = headingLine.slice("## ".length).trim();

      expect({ language: language, heading: heading }).toEqual({
        language: language,
        heading: drawnNavbarText(
          language,
          ["keyboardShortcuts", "title"],
          "Keyboard shortcuts",
        ),
      });
    });

    it("names the page each welcome checklist step opens, in the English order, as this language's Dashboard draws it", () => {
      const englishRows: Array<string> = welcomeChecklistRows(
        englishPage(HOME),
      );
      const translatedRows: Array<string> = welcomeChecklistRows(translated);

      // Seven steps, four of them opening a guided setup (IntroductionDocsFacts).
      expect(englishRows).toHaveLength(7);
      expect(translatedRows).toHaveLength(englishRows.length);

      englishRows.forEach((englishRow: string, index: number): void => {
        const [englishStep, , englishOpens] = rowCells(englishRow);
        const [translatedStep, , translatedOpens] = rowCells(
          translatedRows[index] as string,
        );

        expect({
          row: index,
          step: boldSpans(translatedStep as string),
          opens: boldSpans(translatedOpens as string),
        }).toEqual({
          row: index,
          step: drawnLabels(language, boldSpans(englishStep as string)),
          opens: drawnLabels(language, boldSpans(englishOpens as string)),
        });
      });
    });

    it("names the guided setup the headline's Create your first monitor opens, as this language's Dashboard draws it", () => {
      const button: string = "Create your first monitor";
      const englishLine: string = headlineLineWith(englishPage(HOME), button);
      const translatedLine: string = headlineLineWith(
        translated,
        drawnActionLabel(language, button),
      );

      // The button, then the setup's title (IntroductionDocsFacts).
      expect(boldSpans(englishLine)).toEqual([
        button,
        "Know when my website or API is down",
      ]);
      expect(boldSpans(translatedLine)).toEqual(
        drawnLabels(language, boldSpans(englishLine)),
      );
    });

    it("names its Search examples as this language's dashboard draws them, and keeps the English words Search knows", () => {
      const search: string = sectionAt(
        translated,
        englishSectionIndex(
          HOME,
          "Searching for a page, a setting or an action",
        ),
      );
      const expected: Array<string> = [
        ...[...SEARCH_PAGES, ...SEARCH_ACTIONS].map((title: string): string => {
          return searchTitle(language, title);
        }),
        `*${searchTitle(language, "Project Settings")} › ${searchTitle(language, "Advanced")}*`,
        ...SEARCH_WORDS.map((word: string): string => {
          return `*${word}*`;
        }),
        ...SEARCH_SETTINGS.flatMap(
          ([setting, page]: [string, string]): Array<string> => {
            return [
              `*${searchTitle(language, setting)}*`,
              searchTitle(language, page),
            ];
          },
        ),
      ];

      for (const text of expected) {
        expect({ text: text, found: search.includes(text) }).toEqual({
          text: text,
          found: true,
        });
      }
    });
  });
});

/*
 * The comparisons are the shared ones (DocsTranslationChecks); these pages
 * add menu paths, a page's sub-sections and the nav groups it reaches.
 */
describe("the helpers, on these pages' shapes", () => {
  it("tell a menu path from a label", () => {
    const markdown: string =
      "**Project Settings → Telemetry & APM → Ingestion Keys** and **Enable AI**";

    expect(menuPaths(markdown)).toEqual([
      ["Project Settings", "Telemetry & APM", "Ingestion Keys"],
    ]);
    expect(boldLabels(markdown)).toEqual(["Enable AI"]);
  });

  it("read what a Quickstart line names: every bold span, code, screenshots and the pages it links", () => {
    const line: string =
      "![Alt](screen:paging-reach-you) Click **Continue**, type `get paged`, **Continue** again, and follow [Paging](/docs/guides/paging#install-the-app).";

    expect(
      quickstartLineFacts("de", [line, ""], (span: string): string => {
        return drawnSpan("de", span);
      }),
    ).toEqual([
      {
        line: 0,
        bold: ["Weiter", "Weiter"],
        code: ["get paged"],
        screens: ["screen:paging-reach-you"],
        links: ["guides/paging"],
      },
      { line: 1, bold: [], code: [], screens: [], links: [] },
    ]);
  });

  it("draw a menu path step by step, its arrows turned where the language reads from the right", () => {
    const path: string =
      "Project Settings → Notifications → Notification Channels";

    expect(drawnSpan("de", path)).toBe(
      "Projekteinstellungen → Benachrichtigungen → Benachrichtigungskanäle",
    );
    expect(drawnSpan("fa", path)).toBe(
      pathWithArrows(
        [
          drawnActionLabel("fa", "Project Settings"),
          drawnActionLabel("fa", "Notifications"),
          drawnActionLabel("fa", "Notification Channels"),
        ],
        "fa",
      ),
    );
    expect(drawnSpan("fa", path)).toContain("←");
  });

  it("read the folded sections of one section only, each with its cards", () => {
    const markdown: string = [
      "# Page",
      "## First",
      ":::details A",
      ":::cards",
      "- [One](/docs/monitor/create-monitor): One.",
      ":::",
      ":::",
      ":::details B",
      ":::cards",
      "- [Two](/docs/incidents/index): Two.",
      "- [Three](/docs/alerts/index): Three.",
      ":::",
      ":::",
      "## Second",
      ":::details C",
      "Only words.",
      ":::",
      "## Third",
    ].join("\n");

    expect(exploreSections(markdown, 0)).toEqual([
      { title: "A", targets: ["/docs/monitor/create-monitor"] },
      { title: "B", targets: ["/docs/incidents/index", "/docs/alerts/index"] },
    ]);
    expect(exploreSections(markdown, 1)).toEqual([{ title: "C", targets: [] }]);
    expect(exploreSections(markdown, 2)).toEqual([]);
    expect(exploreCardLines(markdown, 0, "B")).toEqual([
      "- [Two](/docs/incidents/index): Two.",
      "- [Three](/docs/alerts/index): Three.",
    ]);
  });

  it("find the nav groups a page reaches, from its links", () => {
    const groups: Set<string> = groupsLinkedFrom(
      [
        "[One](/docs/monitor/create-monitor)",
        "[Two](/docs/monitor/website-monitor#criteria)",
        "[Three](/docs/de/incidents/index)",
        "[Elsewhere](https://example.com)",
      ].join("\n"),
    );

    expect(Array.from(groups)).toEqual(["Monitor", "Incidents"]);
  });

  it("compare a flowchart by its ids and arrows, not its words", () => {
    const english: string = [
      "flowchart TB",
      '    monitor["Website monitor"] -->|"site is down"| incident["Incident"]',
    ].join("\n");
    const translated: string = [
      "flowchart TB",
      '    monitor["Website-Monitor"] -->|"Website ist down"| incident["Vorfall"]',
    ].join("\n");
    const rewired: string = [
      "flowchart TB",
      '    incident["Website-Monitor"] -->|"Website ist down"| monitor["Vorfall"]',
    ].join("\n");

    expect(diagramSkeleton(translated)).toBe(diagramSkeleton(english));
    expect(diagramSkeleton(rewired)).not.toBe(diagramSkeleton(english));
  });
});
