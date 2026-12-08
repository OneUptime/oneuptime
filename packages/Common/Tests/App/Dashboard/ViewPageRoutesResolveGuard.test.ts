// UX rule: Docs/ux/README.md#lists
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import Route from "../../../Types/API/Route";

/*
 * A list's View button, and a click on its row, open a page that exists.
 *
 * Given a viewPageRoute, ModelTable opens `${viewPageRoute}/${id}`. If no
 * route matches that URL, the dashboard draws its header and side menu and
 * nothing else: a blank page, with no error to say why (#13271, where
 * Incidents > Settings > Templates & Notes sent View on a note template or a
 * postmortem template to "settings/templates-and-notes/<id>").
 *
 * Two ways a View link goes nowhere, both checked across every file of the
 * dashboard, so a new list is covered without editing this file:
 *
 *   - a list names its route, RouteMap[PageMap.X], and no page is routed at
 *     X's path plus "/:id";
 *   - a list is a tab of a page with a route of its own (a settings page of
 *     tabs, handed `{...props}`), and builds View from the route it is shown
 *     on, props.pageRoute or Navigation.getCurrentRoute(), which on that page
 *     is the tabbed page's, not the list's.
 *
 * Comments are stripped, so a comment that mentions a prop can't make a test
 * pass or fail.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "Dashboard",
  "src",
);

const BLOCK_COMMENT: RegExp = /\/\*[\s\S]*?\*\//g;
const LINE_COMMENT: RegExp = /(^|[^:])\/\/[^\n]*/g;
const WHITESPACE: RegExp = /\s+/g;

function stripComments(text: string): string {
  return text.replace(BLOCK_COMMENT, " ").replace(LINE_COMMENT, "$1");
}

function readCode(filePath: string): string {
  return stripComments(fs.readFileSync(filePath, "utf8")).replace(
    WHITESPACE,
    " ",
  );
}

function sourceFiles(directory: string): Array<string> {
  const files: Array<string> = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const entryPath: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      files.push(...sourceFiles(entryPath));
    } else if (entry.name.endsWith(".tsx") || entry.name.endsWith(".ts")) {
      files.push(entryPath);
    }
  }

  return files.sort();
}

// Every `prop={...}` expression in the source, braces balanced.
function propExpressions(code: string, prop: string): Array<string> {
  const expressions: Array<string> = [];
  const opener: string = ` ${prop}={`;
  let start: number = code.indexOf(opener);

  while (start >= 0) {
    let depth: number = 1;
    let index: number = start + opener.length;

    while (index < code.length && depth > 0) {
      if (code[index] === "{") {
        depth++;
      } else if (code[index] === "}") {
        depth--;
      }
      index++;
    }

    if (depth !== 0) {
      throw new Error(`Unbalanced braces after "${opener}".`);
    }

    expressions.push(code.slice(start + opener.length, index - 1).trim());
    start = code.indexOf(opener, index);
  }

  return expressions;
}

function relative(filePath: string): string {
  return path.relative(DASHBOARD_SRC, filePath);
}

const FILES: Array<string> = sourceFiles(DASHBOARD_SRC);

const CODE_BY_FILE: Map<string, string> = new Map(
  FILES.map((filePath: string): [string, string] => {
    return [filePath, readCode(filePath)];
  }),
);

// Every page a route of the dashboard draws: `PageMap.X` in a routes file.
const ROUTED_PAGES: Set<string> = new Set<string>();
const ROUTED_PAGE: RegExp = /PageMap\s*\.\s*(\w+)/g;

for (const filePath of FILES) {
  const inRoutes: boolean =
    relative(filePath).startsWith(`Routes${path.sep}`) ||
    relative(filePath) === "App.tsx";

  if (!inRoutes) {
    continue;
  }

  for (const match of (CODE_BY_FILE.get(filePath) || "").matchAll(
    ROUTED_PAGE,
  )) {
    ROUTED_PAGES.add(match[1]!);
  }
}

// The pages whose path is each route's path plus one segment more.
const PAGES_BY_PATH: Map<string, Array<string>> = new Map();

for (const [page, route] of Object.entries(RouteMap)) {
  const routePath: string = (route as Route).toString();
  PAGES_BY_PATH.set(routePath, [...(PAGES_BY_PATH.get(routePath) || []), page]);
}

/*
 * The pages a View link built on `RouteMap[PageMap.<page>]` opens: the one
 * at its path plus "/:id" or, for a list on a record's own page (its route
 * holds the record's ":id"), plus "/:subModelId".
 */
function viewPagesOf(page: string): Array<string> {
  const route: Route | undefined = RouteMap[page] as Route | undefined;

  if (!route) {
    return [];
  }

  const base: string = route.toString().replace(/\/+$/, "");

  return [
    ...(PAGES_BY_PATH.get(`${base}/:id`) || []),
    ...(PAGES_BY_PATH.get(`${base}/:subModelId`) || []),
  ];
}

const NAMED_ROUTE: RegExp = /RouteMap\s*\[\s*PageMap\s*\.\s*(\w+)\s*\]/g;

interface NamedViewRoute {
  file: string;
  page: string;
}

/*
 * The lists that name the route their View builds on, with nothing else in
 * the expression to change it (a `.addRoute(...)` or a ternary between two
 * routes is left out: what it opens isn't read off its text).
 */
const NAMED_VIEW_ROUTES: Array<NamedViewRoute> = [];

for (const filePath of FILES) {
  for (const expression of propExpressions(
    CODE_BY_FILE.get(filePath) || "",
    "viewPageRoute",
  )) {
    const pages: Array<string> = Array.from(
      expression.matchAll(NAMED_ROUTE),
    ).map((match: RegExpMatchArray): string => {
      return match[1]!;
    });

    if (pages.length !== 1) {
      continue;
    }

    if (
      expression.includes(".addRoute(") ||
      expression.includes("?") ||
      expression.includes("Navigation.")
    ) {
      continue;
    }

    NAMED_VIEW_ROUTES.push({ file: relative(filePath), page: pages[0]! });
  }
}

/*
 * The page components each page of tabs draws as a tab, handed the tabbed
 * page's own props: `children: <SomePage {...props} />`, SomePage imported
 * from a file beside it.
 */
const TAB_CHILD: RegExp = /children: <(\w+) \{\.\.\.props\}/g;

function importedFile(
  code: string,
  name: string,
  fromFile: string,
): string | undefined {
  const importPattern: RegExp = new RegExp(
    `import ${name} from "(\\.{1,2}/[^"]+)"`,
  );
  const match: RegExpMatchArray | null = code.match(importPattern);

  if (!match) {
    return undefined;
  }

  const base: string = path.resolve(path.dirname(fromFile), match[1]!);

  for (const candidate of [`${base}.tsx`, `${base}.ts`]) {
    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }

  return undefined;
}

interface TabChild {
  tabbedPage: string;
  child: string;
}

const TAB_CHILDREN: Array<TabChild> = [];

for (const filePath of FILES) {
  const code: string = CODE_BY_FILE.get(filePath) || "";

  if (!code.includes("<Tabs")) {
    continue;
  }

  for (const match of code.matchAll(TAB_CHILD)) {
    const child: string | undefined = importedFile(code, match[1]!, filePath);

    if (child) {
      TAB_CHILDREN.push({ tabbedPage: filePath, child });
    }
  }
}

// What evaluates to the URL the list is shown on, not the list's own.
const SHOWN_ON_ROUTE: RegExp =
  /props\.pageRoute|Navigation\.getCurrentRoute\(\)/;

describe("View links open a page that exists", () => {
  test("finds the lists that name their route, and the tabs of settings pages", () => {
    // Guards the discovery itself: an empty list would pass everything below.
    expect(NAMED_VIEW_ROUTES.length).toBeGreaterThan(30);

    const children: Array<string> = TAB_CHILDREN.map(
      (tabChild: TabChild): string => {
        return relative(tabChild.child);
      },
    );

    for (const expected of [
      path.join("Pages", "Incidents", "Settings", "IncidentNoteTemplates.tsx"),
      path.join(
        "Pages",
        "Incidents",
        "Settings",
        "IncidentPostmortemTemplates.tsx",
      ),
      path.join("Pages", "Incidents", "Settings", "IncidentTemplates.tsx"),
      path.join("Pages", "Alerts", "Settings", "AlertNoteTemplates.tsx"),
    ]) {
      expect(children).toContain(expected);
    }
  });

  test("a list's named route has a page routed one segment below it", () => {
    const nowhere: Array<string> = NAMED_VIEW_ROUTES.filter(
      (viewRoute: NamedViewRoute): boolean => {
        return !viewPagesOf(viewRoute.page).some((page: string): boolean => {
          return ROUTED_PAGES.has(page);
        });
      },
    ).map((viewRoute: NamedViewRoute): string => {
      return `${viewRoute.file}: View opens ${
        (RouteMap[viewRoute.page] as Route | undefined)?.toString() ||
        `RouteMap[PageMap.${viewRoute.page}] (missing)`
      }/<id>, which no route draws`;
    });

    expect(nowhere).toEqual([]);
  });

  test("a viewable list drawn as a tab of another page does not build View from the route it is shown on", () => {
    const shownOn: Array<string> = [];

    for (const tabChild of TAB_CHILDREN) {
      const code: string = CODE_BY_FILE.get(tabChild.child) || "";

      if (!code.includes("isViewable={true}")) {
        continue;
      }

      for (const prop of ["viewPageRoute", "onViewPage"]) {
        for (const expression of propExpressions(code, prop)) {
          if (SHOWN_ON_ROUTE.test(expression)) {
            shownOn.push(
              `${relative(tabChild.child)} (a tab of ${relative(
                tabChild.tabbedPage,
              )}): ${prop}={${expression}}`,
            );
          }
        }
      }
    }

    expect(shownOn).toEqual([]);
  });
});
