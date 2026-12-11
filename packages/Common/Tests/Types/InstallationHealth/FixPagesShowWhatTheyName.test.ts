import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";
import {
  ENTERPRISE_HEALTH_PAGES,
  EnterpriseHealthPage,
} from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/FindingLink";
import { INSTALLATION_HEALTH_ADMIN_PATHS } from "../../../Types/InstallationHealth/InstallationHealth";

/*
 * A FIX THAT SENDS THE ADMIN TO A PAGE NAMES WHAT TO READ THERE, AND THE
 * PAGE DRAWS IT ON EVERY EDITION (#12791, #12785).
 *
 * Three fixes sent the admin to look at something on a page that did not
 * show it: active merges and insert concurrency, and system.mutations, on
 * the ClickHouse page, and a probe's CPU, memory and concurrency on the
 * Probes page, which showed three columns. The admin found nothing, and
 * fell back to docker exec and SQL. Three more sent a Community admin to
 * the PostgreSQL and Background Queues pages, which drew only an upsell
 * there: they name the lock waits and why jobs failed now, which those
 * pages draw on every edition.
 *
 * So each sentence the Health types write that names "the <page> page" of
 * OneUptime Health names a page the Admin Dashboard has, and says where on
 * it to read with "under <section>": the title of a card, or of a part of
 * one, that the page draws on the Community Edition. A section only the
 * Enterprise Edition draws does not count, as a Community install shows
 * the upsell in its place.
 */

const PACKAGES: string = path.resolve(__dirname, "../../../..");
const ADMIN_DASHBOARD: string = path.join(
  PACKAGES,
  "App/FeatureSet/AdminDashboard/src",
);
const HEALTH_PAGES: string = path.join(ADMIN_DASHBOARD, "Pages/Health");

// The Health types, whose code writes the findings' words and fixes.
const HEALTH_TYPES: ReadonlyArray<string> = [
  "Common/Types/InstallationHealth",
  "Common/Types/InstanceCapacity",
  "Common/Types/ServerSetup",
];

/*
 * Drawn around or in place of a page's sections, and none of them: the
 * layout and its side menu, which name every page, and the Enterprise
 * upsell, which a Community install shows where an Enterprise section is.
 */
const NOT_SECTIONS: ReadonlyArray<string> = [
  path.join(HEALTH_PAGES, "HealthPage.tsx"),
  path.join(HEALTH_PAGES, "SideMenu.tsx"),
  path.join(HEALTH_PAGES, "EnterpriseHealthUpgrade.tsx"),
  path.join(ADMIN_DASHBOARD, "Enterprise"),
];

/*
 * The pages outside OneUptime Health a sentence may name, by their title.
 * A global Runner that stopped is deleted on Settings > Global Runners
 * (#12963). A custom channel that fails is tested on Settings > Custom
 * Channels (#12943), the Enterprise Edition's own page: custom channels
 * are an Enterprise feature, so its finding shows only where that page is.
 * Outage notifications that reach nobody are fixed on Settings > Emails,
 * on its Outage Notifications card (#12787).
 */
const OTHER_PAGES: ReadonlyMap<string, string> = new Map([
  ["Server Setup", path.join(ADMIN_DASHBOARD, "Pages/Setup/Index.tsx")],
  ["Emails", path.join(ADMIN_DASHBOARD, "Pages/Settings/Email/Index.tsx")],
  [
    "Global Runners",
    path.join(ADMIN_DASHBOARD, "Pages/Settings/GlobalRunners/Index.tsx"),
  ],
  [
    "Custom Channels",
    path.join(
      PACKAGES,
      "../ee/AdminDashboard/CustomChannels/CustomChannelsSettingsPage.tsx",
    ),
  ],
]);

// The pages the Enterprise Edition's dashboards are drawn on, and their titles.
const DASHBOARD_PAGES: ReadonlyMap<string, string> = new Map([
  [INSTALLATION_HEALTH_ADMIN_PATHS.postgres, "PostgreSQL"],
  [INSTALLATION_HEALTH_ADMIN_PATHS.redis, "Valkey"],
  [INSTALLATION_HEALTH_ADMIN_PATHS.queues, "Background Queues"],
]);

const PAGE_NAMED: RegExp = /\b[Tt]he ((?:[A-Z][A-Za-z]*\s+)+)page\b/g;
const SECTION_NAMED: RegExp = /\b[Uu]nder (?=[A-Z])/g;
// Where a section's name ends in a sentence, so "PostgreSQL" is not "PostgreSQL activity".
const SECTION_ENDS: RegExp = /^(?:$|[,.:;]|\s(?:on|in|and|to|for)\b)/;
const SOURCE_FILE: RegExp = /\.tsx?$/;
const TRANSLATED: ReadonlyArray<string> = [
  "translationKey",
  "t",
  "translateText",
];

function parse(file: string): ts.SourceFile {
  return ts.createSourceFile(
    file,
    fs.readFileSync(file, "utf8"),
    ts.ScriptTarget.Latest,
    true,
  );
}

// The words an expression writes: a string, or a string handed to the translator.
function wordsOf(node: ts.Node | undefined): string | null {
  if (!node) {
    return null;
  }

  if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) {
    return node.text;
  }

  if (ts.isJsxExpression(node)) {
    return wordsOf(node.expression);
  }

  if (ts.isCallExpression(node)) {
    const callee: string = ts.isPropertyAccessExpression(node.expression)
      ? node.expression.name.text
      : node.expression.getText();

    if (TRANSLATED.includes(callee)) {
      return wordsOf(node.arguments[0]);
    }
  }

  return null;
}

// Every title a file draws: of a card, a part of one, a field or a column.
function titlesIn(source: ts.SourceFile): Array<string> {
  const titles: Array<string> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      (ts.isJsxAttribute(node) || ts.isPropertyAssignment(node)) &&
      node.name.getText(source) === "title"
    ) {
      const words: string | null = wordsOf(node.initializer);

      if (words) {
        titles.push(words);
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return titles;
}

// The Admin Dashboard's own files a file imports.
function importsOf(file: string, source: ts.SourceFile): Array<string> {
  const files: Array<string> = [];

  for (const statement of source.statements) {
    if (
      !ts.isImportDeclaration(statement) ||
      !ts.isStringLiteral(statement.moduleSpecifier) ||
      !statement.moduleSpecifier.text.startsWith(".")
    ) {
      continue;
    }

    const base: string = path.resolve(
      path.dirname(file),
      statement.moduleSpecifier.text,
    );

    for (const candidate of [
      `${base}.tsx`,
      `${base}.ts`,
      path.join(base, "Index.tsx"),
    ]) {
      if (fs.existsSync(candidate)) {
        files.push(candidate);
        break;
      }
    }
  }

  return files;
}

// What a page draws on the Community Edition: its file, and what it imports.
function sectionsOf(pageFile: string): Set<string> {
  const sections: Set<string> = new Set();
  const seen: Set<string> = new Set();
  const queue: Array<string> = [pageFile];

  while (queue.length > 0) {
    const file: string = queue.shift() as string;

    if (
      seen.has(file) ||
      NOT_SECTIONS.some((notSection: string): boolean => {
        return file === notSection || file.startsWith(`${notSection}/`);
      })
    ) {
      continue;
    }

    seen.add(file);

    const source: ts.SourceFile = parse(file);

    for (const title of titlesIn(source)) {
      sections.add(title);
    }

    queue.push(...importsOf(file, source));
  }

  return sections;
}

// Each page of OneUptime Health, by the title its HealthPage draws.
function healthPages(): Map<string, string> {
  const pages: Map<string, string> = new Map();

  for (const name of fs.readdirSync(HEALTH_PAGES)) {
    const file: string = path.join(HEALTH_PAGES, name);

    if (!name.endsWith(".tsx")) {
      continue;
    }

    const source: ts.SourceFile = parse(file);

    const visit: (node: ts.Node) => void = (node: ts.Node): void => {
      if (
        (ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) &&
        node.tagName.getText(source) === "HealthPage"
      ) {
        for (const attribute of node.attributes.properties) {
          if (
            ts.isJsxAttribute(attribute) &&
            attribute.name.getText(source) === "title"
          ) {
            const title: string | null = wordsOf(attribute.initializer);

            if (title) {
              pages.set(title, file);
            }
          }
        }
      }

      ts.forEachChild(node, visit);
    };

    visit(source);
  }

  return pages;
}

const PAGES: Map<string, string> = healthPages();
const SECTIONS: Map<string, Set<string>> = new Map();

function sectionsOfPage(page: string): Set<string> {
  if (!SECTIONS.has(page)) {
    const sections: Set<string> = sectionsOf(PAGES.get(page) as string);
    // The page's own title is no section of it.
    sections.delete(page);
    SECTIONS.set(page, sections);
  }

  return SECTIONS.get(page) as Set<string>;
}

// What is wrong with the pages and sections a sentence names: nothing, or why.
function problemsOf(sentence: string): Array<string> {
  const problems: Array<string> = [];
  const healthPagesNamed: Array<string> = [];

  for (const match of sentence.matchAll(PAGE_NAMED)) {
    const page: string = (match[1] as string).trim();

    if (PAGES.has(page)) {
      healthPagesNamed.push(page);
    } else if (!OTHER_PAGES.has(page)) {
      problems.push(`names the ${page} page, which the Admin Dashboard lacks`);
    }
  }

  if (healthPagesNamed.length === 0) {
    return problems;
  }

  const sections: Array<string> = healthPagesNamed.flatMap(
    (page: string): Array<string> => {
      return Array.from(sectionsOfPage(page));
    },
  );
  let sectionsNamed: number = 0;

  for (const match of sentence.matchAll(SECTION_NAMED)) {
    const rest: string = sentence.slice(
      (match.index as number) + match[0].length,
    );
    sectionsNamed += 1;

    const isDrawn: boolean = sections.some((section: string): boolean => {
      return (
        rest.startsWith(section) &&
        SECTION_ENDS.test(rest.slice(section.length))
      );
    });

    if (!isDrawn) {
      problems.push(
        `names a section the ${healthPagesNamed.join(" or ")} page does not draw on every edition: "${rest
          .split(" ")
          .slice(0, 4)
          .join(" ")}"`,
      );
    }
  }

  if (sectionsNamed === 0) {
    problems.push(
      `names the ${healthPagesNamed.join(" and ")} page, and not where on it to read`,
    );
  }

  return problems;
}

function listSources(folder: string): Array<string> {
  const files: Array<string> = [];

  for (const entry of fs.readdirSync(folder, { withFileTypes: true })) {
    const full: string = path.join(folder, entry.name);

    if (entry.isDirectory()) {
      files.push(...listSources(full));
    } else if (SOURCE_FILE.test(entry.name)) {
      files.push(full);
    }
  }

  return files;
}

// Each sentence the Health types' code writes that names a page, with where.
function sentencesNamingPages(): Array<{ where: string; sentence: string }> {
  const found: Array<{ where: string; sentence: string }> = [];

  for (const folder of HEALTH_TYPES) {
    for (const file of listSources(path.join(PACKAGES, folder))) {
      const source: ts.SourceFile = parse(file);

      const visit: (node: ts.Node) => void = (node: ts.Node): void => {
        if (
          (ts.isStringLiteral(node) ||
            ts.isNoSubstitutionTemplateLiteral(node)) &&
          node.text.match(PAGE_NAMED)
        ) {
          found.push({
            where: `${path.relative(PACKAGES, file)}:${
              source.getLineAndCharacterOfPosition(node.getStart(source)).line +
              1
            }`,
            sentence: node.text,
          });
        }

        ts.forEachChild(node, visit);
      };

      visit(source);
    }
  }

  return found;
}

describe("the pages and sections a fix names", () => {
  test("the check knows the pages of OneUptime Health, and what each draws on every edition", () => {
    expect(PAGES.get("ClickHouse")).toBe(
      path.join(HEALTH_PAGES, "Clickhouse.tsx"),
    );
    expect(PAGES.get("Global Probes")).toBe(
      path.join(HEALTH_PAGES, "Probes.tsx"),
    );

    expect(Array.from(sectionsOfPage("ClickHouse"))).toEqual(
      expect.arrayContaining([
        "ClickHouse capacity",
        "ClickHouse capacity policy",
        "Mutations and merges",
      ]),
    );
    expect(Array.from(sectionsOfPage("Global Probes"))).toContain(
      "Probe replicas",
    );
    expect(Array.from(sectionsOfPage("PostgreSQL"))).toEqual(["Lock waits"]);
    // The jobs that failed in the last hour, and their table's columns (#13558).
    expect(Array.from(sectionsOfPage("Background Queues"))).toEqual(
      expect.arrayContaining([
        "Background jobs that failed",
        "Last 15 Minutes",
        "Why jobs failed",
      ]),
    );
    // The Enterprise Edition's dashboard, or its upsell, is all the Valkey page draws.
    expect(Array.from(sectionsOfPage("Valkey"))).toEqual([]);

    // The menu names every page, and is no section of any.
    expect(Array.from(sectionsOfPage("ClickHouse"))).not.toContain(
      "Global Probes",
    );
  });

  test("the check fails a page that is not there, a section it does not draw, or none named", () => {
    expect(
      problemsOf(
        "Look under Mutations and merges on the ClickHouse page of OneUptime Health.",
      ),
    ).toEqual([]);
    expect(
      problemsOf(
        "Check the probe's CPU, memory and concurrency settings on the Probes page of OneUptime Health.",
      ),
    ).toEqual(["names the Probes page, which the Admin Dashboard lacks"]);
    expect(
      problemsOf(
        "Inspect system.mutations under Mutations on the ClickHouse page of OneUptime Health.",
      ),
    ).toEqual([
      'names a section the ClickHouse page does not draw on every edition: "Mutations on the ClickHouse"',
    ]);
    expect(
      problemsOf(
        "Check active merges and insert concurrency on the ClickHouse page of OneUptime Health.",
      ),
    ).toEqual(["names the ClickHouse page, and not where on it to read"]);
    // Drawn only by the Enterprise Edition: a Community install shows the upsell.
    expect(
      problemsOf(
        "Look under PostgreSQL cluster health on the PostgreSQL page of OneUptime Health.",
      ),
    ).toEqual([
      'names a section the PostgreSQL page does not draw on every edition: "PostgreSQL cluster health on"',
    ]);
    expect(problemsOf("Finish it on the Server Setup page.")).toEqual([]);
  });

  test("every sentence the Health types write that names a page names one there, and a section it draws on every edition", () => {
    const sentences: Array<{ where: string; sentence: string }> =
      sentencesNamingPages();

    expect(sentences.length).toBeGreaterThan(5);

    for (const { where, sentence } of sentences) {
      expect({ where, sentence, problems: problemsOf(sentence) }).toEqual({
        where,
        sentence,
        problems: [],
      });
    }
  });

  /*
   * On the Community Edition a finding's title links a dashboard's page
   * only for the findings it draws there (FindingLink): so a page that is
   * linked draws a section on every edition, and one that draws none is
   * linked for none.
   */
  test("a dashboard's page is linked on the Community Edition only where it draws a section there", () => {
    expect(
      ENTERPRISE_HEALTH_PAGES.map((page: EnterpriseHealthPage): string => {
        return page.path;
      }),
    ).toEqual(Array.from(DASHBOARD_PAGES.keys()));

    for (const page of ENTERPRISE_HEALTH_PAGES) {
      const title: string = DASHBOARD_PAGES.get(page.path) as string;

      expect(PAGES.has(title)).toBe(true);
      expect({
        title,
        isLinkedOnCommunity: page.drawnOnEveryEdition.length > 0,
      }).toEqual({
        title,
        isLinkedOnCommunity: sectionsOfPage(title).size > 0,
      });
    }
  });
});
