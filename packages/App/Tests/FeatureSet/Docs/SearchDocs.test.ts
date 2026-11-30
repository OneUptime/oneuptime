import {
  buildPageSearchCommandDescriptors,
  getEntitySearchResultTitle,
  getEntitySearchSpecs,
  getPageSearchCommandRanking,
  getPageSearchIndexEntries,
  PageSearchCommandDescriptor,
  PageSearchIndexEntry,
  PALETTE_LIST_CREATE_ACTIONS,
  PaletteEntitySearchSpec,
} from "../../../FeatureSet/Dashboard/src/Components/CommandPalette/DashboardCommandPaletteHelpers";
import {
  getPageSearchAreas,
  PageSearchAction,
  PageSearchArea,
  PageSearchPermission,
} from "../../../FeatureSet/Dashboard/src/Components/CommandPalette/PageSearchIndex";
import {
  filterPaletteCommands,
  PaletteCommandMatch,
} from "Common/UI/Components/CommandPalette/PaletteFilter";
import { PaletteCommand } from "Common/UI/Components/CommandPalette/Types";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "Common/Types/Docs/DocsLanguage";
import PageMap from "../../../FeatureSet/Dashboard/src/Utils/PageMap";
import { readPage } from "./DocsContentSupport";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Home Page & Shortcuts (introduction/home; Getting Started until the docs
 * overhaul gave the dashboard's own ways around a page of their own) tells a
 * new user how to find any page with Search (Cmd/Ctrl+K). It names pages,
 * their breadcrumbs, the words Search knows for them and the Delete Project
 * action; these read the same names from the page index Search uses, and
 * fail when the page and Search drift apart.
 */

const HOME_PAGE: string = fs.readFileSync(
  path.join(
    __dirname,
    "..",
    "..",
    "..",
    "FeatureSet",
    "Docs",
    "Content",
    "en",
    "introduction",
    "home.md",
  ),
  "utf8",
);

const HEADING: string = "## Searching for a page, a setting or an action";

const SECTION: string = ((): string => {
  const start: number = HOME_PAGE.indexOf(HEADING);
  expect(start).toBeGreaterThan(-1);
  const next: number = HOME_PAGE.indexOf("\n## ", start + 1);
  return HOME_PAGE.slice(start, next === -1 ? undefined : next);
})();

const AREAS: Array<PageSearchArea> = getPageSearchAreas();
const ENTRIES: Array<PageSearchIndexEntry> = getPageSearchIndexEntries(AREAS);

function findEntry(title: string, areaId?: string): PageSearchIndexEntry {
  const entry: PageSearchIndexEntry | undefined = ENTRIES.find(
    (candidate: PageSearchIndexEntry): boolean => {
      return (
        candidate.page.title === title &&
        (areaId === undefined || candidate.area.id === areaId)
      );
    },
  );

  expect({ title, found: Boolean(entry) }).toEqual({ title, found: true });

  return entry!;
}

describe("Home Page & Shortcuts explains Search", () => {
  test("it says how to open Search", () => {
    expect(SECTION).toContain("**Cmd+K**");
    expect(SECTION).toContain("**Ctrl+K**");
    expect(SECTION).toContain("search icon in the top bar");
  });

  test("every page it names is one Search offers, under that name", () => {
    for (const title of [
      "API Keys",
      "Delete Project",
      "On-Call Schedules",
      "Incident Severity",
      "Notification Methods",
    ]) {
      expect([title, SECTION.includes(title)]).toEqual([title, true]);
      findEntry(title);
    }

    // Custom Fields, in the three products it names.
    for (const areaId of ["incidents", "alerts", "monitors"]) {
      findEntry("Custom Fields", areaId);
    }
  });

  test("its breadcrumb example is where API Keys lives", () => {
    expect(SECTION).toContain("*Project Settings › Advanced*");

    const apiKeys: PageSearchIndexEntry = findEntry("API Keys");
    expect(apiKeys.area.title).toBe("Project Settings");
    expect(apiKeys.section.title).toBe("Advanced");
  });

  test("the other words it promises are keywords of those pages", () => {
    const promises: Array<[string, string]> = [
      ["pager", "On-Call Policies"],
      ["escalation", "On-Call Policies"],
      ["rota", "On-Call Schedules"],
      ["2fa", "Two-factor authentication"],
      ["remove project", "Delete Project"],
    ];

    for (const [word, title] of promises) {
      expect([word, SECTION.includes(`*${word}*`)]).toEqual([word, true]);
      expect([word, findEntry(title).page.keywords || []]).toEqual([
        word,
        expect.arrayContaining([word]),
      ]);
    }
  });

  test("Delete Project is an action, offered only to people allowed to delete the project", () => {
    expect(SECTION).toContain("Delete Project, which opens the Danger Zone");
    expect(SECTION).toContain("offered only to people allowed to do it");

    const action: PageSearchAction | undefined = (
      findEntry("Delete Project").page.actions || []
    ).find((candidate: PageSearchAction): boolean => {
      return candidate.title === "Delete Project";
    });

    expect(action?.permission).toBe(PageSearchPermission.DeleteProject);
  });

  test("its search examples work: the product's name narrows, a typo is forgiven", () => {
    const pages: Array<PaletteCommand> = buildPageSearchCommandDescriptors({
      areas: AREAS,
      availability: {
        isBillingEnabled: true,
        isMonitorGroupsEnabled: true,
        canDeleteProject: true,
      },
      getRouteTemplate: (key: string): string => {
        return `/dashboard/:projectId/${key.toLowerCase()}`;
      },
      getRoutePath: (key: string): string => {
        return `/dashboard/project/${key.toLowerCase()}`;
      },
      getProductTitle: (): undefined => {
        return undefined;
      },
      translate: (text: string): string => {
        return text;
      },
      catalog: [],
    }).map((descriptor: PageSearchCommandDescriptor): PaletteCommand => {
      return {
        id: descriptor.id,
        title: descriptor.title,
        keywords: descriptor.keywords,
        breadcrumb: descriptor.breadcrumb,
        breadcrumbKeywords: descriptor.breadcrumbKeywords,
        category: "Pages",
        /*
         * Ranked, and held to a whole name, as the palette does
         * (DashboardCommandPalette): the import from incident.io is found by
         * its name alone, never by Incidents' words (#7034).
         */
        ...getPageSearchCommandRanking(descriptor),
        onSelect: (): void => {},
      };
    });

    const first: (query: string) => string = (query: string): string => {
      const match: PaletteCommandMatch | undefined = filterPaletteCommands(
        pages,
        query,
      )[0];
      return match
        ? `${match.command.title} — ${(match.command.breadcrumb || []).join(" › ")}`
        : "";
    };

    expect(SECTION).toContain("*incident custom fields*");
    expect(first("incident custom fields")).toBe(
      "Fields & Workflow — Incidents › Settings",
    );

    expect(SECTION).toContain("*incidnet*");
    expect(first("incidnet")).toMatch(/^.*Incident.* — Incidents/);

    for (const query of ["on-call", "on call", "oncall"]) {
      expect([query, SECTION.includes(`*${query}*`)]).toEqual([query, true]);
      expect(first(query)).toMatch(/^On-Call /);
    }
  });
});

/*
 * The settings on a page are found by the names their cards show
 * (PageSearchPage.settings, and a folded card's action), in English and in
 * the reader's language. The page names two, in every docs language: each,
 * typed as that language's dashboard draws it, finds the page the setting
 * is on first. The second was the Notification Channels card, until its
 * page took the name (#6817): a card named as its page shows nothing.
 */
const SETTING_EXAMPLES: Array<{
  setting: string;
  page: string;
  pageKey: string;
}> = [
  {
    setting: "Require SSO to Sign In",
    page: "SSO",
    pageKey: PageMap.SETTINGS_SSO,
  },
  {
    setting: "Custom SMTP Configs",
    page: "Notification Channels",
    pageKey: PageMap.SETTINGS_NOTIFICATION_SETTINGS,
  },
];

// The names Search finds a page's cards by: its settings, and its actions.
function cardNamesOf(entry: PageSearchIndexEntry): Array<string> {
  return [
    ...(entry.page.settings || []).map(
      (setting: string | { name: string }): string => {
        return typeof setting === "string" ? setting : setting.name;
      },
    ),
    ...(entry.page.actions || []).map((action: PageSearchAction): string => {
      return action.title;
    }),
  ];
}

const DASHBOARD_LOCALES: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
  "Locales",
);

// What the dashboard draws for an English text in a language.
function dashboardTranslator(language: string): (text: string) => string {
  const locale: Record<string, unknown> = JSON.parse(
    fs.readFileSync(path.join(DASHBOARD_LOCALES, `${language}.json`), "utf8"),
  ) as Record<string, unknown>;

  return (text: string): string => {
    const value: unknown = locale[text];
    return typeof value === "string" && value.trim() ? value : text;
  };
}

// The page key the first result of a search opens, in a language.
function firstPageKey(
  query: string,
  translate: (text: string) => string,
): string {
  const descriptors: Array<PageSearchCommandDescriptor> =
    buildPageSearchCommandDescriptors({
      areas: AREAS,
      availability: {
        isBillingEnabled: true,
        isMonitorGroupsEnabled: true,
        canDeleteProject: true,
      },
      getRouteTemplate: (key: string): string => {
        return `/dashboard/:projectId/${key}`;
      },
      getRoutePath: (key: string): string => {
        return `/dashboard/project/${key}`;
      },
      getProductTitle: (): undefined => {
        return undefined;
      },
      translate: translate,
      catalog: [],
    });
  const match: PaletteCommandMatch | undefined = filterPaletteCommands(
    descriptors.map((descriptor: PageSearchCommandDescriptor) => {
      return {
        id: descriptor.id,
        title: descriptor.title,
        titleAliases: descriptor.titleAliases,
        keywords: descriptor.keywords,
        breadcrumb: descriptor.breadcrumb,
        breadcrumbKeywords: descriptor.breadcrumbKeywords,
        category: "Pages",
        onSelect: (): void => {},
      };
    }),
    query,
  )[0];
  const opened: PageSearchCommandDescriptor | undefined = descriptors.find(
    (descriptor: PageSearchCommandDescriptor): boolean => {
      return descriptor.id === match?.command.id;
    },
  );

  // A folded card's result opens the page at the card ("#custom-smtp-configs").
  return (opened?.routePath || "")
    .replace("/dashboard/project/", "")
    .split("#")[0] as string;
}

describe("Home Page & Shortcuts finds a setting by its name", () => {
  test("it names the settings, and the pages they are on", () => {
    expect(SECTION).toContain("**The settings on a page**");
    expect(SECTION).toContain(
      "*Require SSO to Sign In* finds SSO, and *Custom SMTP Configs* finds Notification Channels",
    );
    expect(SECTION).toContain("Type the name in English or in your language.");

    for (const example of SETTING_EXAMPLES) {
      expect(
        cardNamesOf(findEntry(example.page, "project-settings")),
      ).toContain(example.setting);
    }
  });

  test.each(
    SUPPORTED_DOCS_LANGUAGE_CODES.map((code: string) => {
      return [code];
    }),
  )(
    "in %s, each setting, as the dashboard names it, finds its page first, and so does its English name",
    (language: string) => {
      const translate: (text: string) => string = dashboardTranslator(language);
      const page: string = readPage(language, "introduction/home");

      for (const example of SETTING_EXAMPLES) {
        const shown: string = translate(example.setting);

        // The page writes the name as the dashboard draws it.
        expect({
          language,
          shown,
          written: page.includes(`*${shown}*`),
        }).toEqual({ language, shown, written: true });
        expect({
          language,
          page: example.page,
          written: page.includes(translate(example.page)),
        }).toEqual({ language, page: example.page, written: true });

        expect([language, shown, firstPageKey(shown, translate)]).toEqual([
          language,
          shown,
          example.pageKey,
        ]);
        expect([
          language,
          example.setting,
          firstPageKey(example.setting, translate),
        ]).toEqual([language, example.setting, example.pageKey]);
      }
    },
  );
});

/*
 * Search finds an incident or an alert by its number as well as by its
 * name, and each result says the number first ("INC-42 Checkout is down"):
 * two incidents of one title used to be two identical rows.
 */
describe("Home Page & Shortcuts finds incidents and alerts by number", () => {
  const specById: (id: string) => PaletteEntitySearchSpec = (
    id: string,
  ): PaletteEntitySearchSpec => {
    return getEntitySearchSpecs().find((spec: PaletteEntitySearchSpec) => {
      return spec.id === id;
    })!;
  };

  test("it says so, with an example", () => {
    expect(SECTION).toContain(
      "**Your monitors, incidents, alerts, status pages and on-call policies**, by name, and incidents and alerts by number too, such as `INC-42`.",
    );
    expect(SECTION).toContain(
      "Each incident and alert result starts with its number, so two of one title are told apart.",
    );
  });

  test("incidents and alerts are searched by their numbers, and named by them first", () => {
    for (const [id, column] of [
      ["incidents", "incidentNumberWithPrefix"],
      ["alerts", "alertNumberWithPrefix"],
    ] as Array<[string, string]>) {
      expect({ id, fields: specById(id).searchFields }).toEqual({
        id,
        fields: expect.arrayContaining([column]),
      });
    }

    expect(
      getEntitySearchResultTitle(specById("incidents"), {
        title: "Checkout is down",
        incidentNumber: 42,
        incidentNumberWithPrefix: "INC-42",
      }),
    ).toBe("INC-42 Checkout is down");
  });

  test.each(
    SUPPORTED_DOCS_LANGUAGE_CODES.map((code: string) => {
      return [code];
    }),
  )("in %s, it gives the same example", (language: string) => {
    const page: string = readPage(language, "introduction/home");
    const start: number = page.indexOf("Cmd+K");
    expect(start).toBeGreaterThan(-1);

    expect({ language, example: page.includes("`INC-42`") }).toEqual({
      language,
      example: true,
    });
  });
});

/*
 * Search opens the form of a list that has no page of its own (#7035), and
 * finds the project's people (#7036). The page names each of those actions
 * as Search draws it, and the Users group the people are listed under, in
 * every docs language: a name the dashboard does not show finds nothing.
 */
describe("Home Page & Shortcuts names the lists' create forms and the project's people", () => {
  test("in English, every action that opens a list's form, and the people", () => {
    for (const action of PALETTE_LIST_CREATE_ACTIONS) {
      expect({
        title: action.title,
        named: SECTION.includes(action.title),
      }).toEqual({
        title: action.title,
        named: true,
      });
    }

    expect(SECTION).toContain("open the form on their list.");
    expect(SECTION).toContain(
      "**The people in your project**, by name or email, listed under Users: each opens that person's page.",
    );
    expect(SECTION).toContain("You find the people the Users page shows you.");
  });

  test.each(
    SUPPORTED_DOCS_LANGUAGE_CODES.map((code: string) => {
      return [code];
    }),
  )(
    "in %s, each of those actions as the dashboard names it, and Users",
    (language: string) => {
      const translate: (text: string) => string = dashboardTranslator(language);
      const page: string = readPage(language, "introduction/home");

      for (const action of PALETTE_LIST_CREATE_ACTIONS) {
        const shown: string = translate(action.title);

        expect({ language, shown, written: page.includes(shown) }).toEqual({
          language,
          shown,
          written: true,
        });
      }

      expect({
        language,
        users: translate("Users"),
        written: page.includes(translate("Users")),
      }).toEqual({ language, users: translate("Users"), written: true });
    },
  );
});
