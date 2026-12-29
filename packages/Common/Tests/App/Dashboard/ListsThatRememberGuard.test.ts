// UX rule: Docs/ux/README.md#lists
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import {
  LISTS_THAT_REMEMBER,
  getWholeListRoute,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RememberingLists";
import RouteMap from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";

/*
 * The lists that open with the filters their reader last set on them, and
 * the links that open them whole (#16266).
 *
 * A page says that its list remembers, by a prop of the shared table or by
 * the hook, and Utils/RememberingLists names the same pages: a link that
 * says how many records there are asks there whether to open the list whole.
 * A page that remembers and is not named opens, behind "12 monitors", on the
 * three a filter of last week left.
 *
 * Read from the sources, so a new page that remembers is held to it without
 * editing this file. Comments are stripped, but from the routes: a path that
 * ends in "/*" would take what follows it for one.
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

// How a page says that its list remembers.
const REMEMBERS: RegExp =
  / remembersFilters=\{true\}|\buseRememberedFilters\(|\buseActiveRecordsViews(?:<\w+>)?\(/;
const USES_VIEWS: RegExp = /\buseActiveRecordsViews(?:<\w+>)?\(/;
// A page as a file of routes names it, loaded with the file or on its own.
const PAGE_IMPORT: RegExp =
  /import (\w+) from "([^"]*\/Pages\/[^"]+)"|const (\w+): [^=]*= (?:React\.)?lazy\((?:(?! const ).)*?import\("([^"]*\/Pages\/[^"]+)"\)/g;
// The page drawn on a route.
const PAGE_ON_ROUTE: RegExp =
  /<(\w+) [^<>]*?pageRoute=\{ ?RouteMap\[PageMap\.(\w+)\]/g;
// The key a list keeps its filters under, where it is said.
const REMEMBERED_KEY: RegExp = /\blistKey: ([\w.-]+|"[^"]+")/g;
const CHIPS_KEY: RegExp = /\bpersistKey: ([\w.-]+|"[^"]+")/g;
const TABLE_KEY: RegExp = /\btableId: ([\w.-]+|"[^"]+")/g;

// A page whose route draws it through a component of App.tsx's own.
const DRAWN_THROUGH_ANOTHER: ReadonlyMap<string, string> = new Map<
  string,
  string
>([["Pages/Monitor/Monitors.tsx", "MONITORS"]]);

const readText: (filePath: string) => string = (filePath: string): string => {
  return fs.readFileSync(filePath, "utf8");
};

const readCode: (filePath: string) => string = (filePath: string): string => {
  return readText(filePath)
    .replace(BLOCK_COMMENT, " ")
    .replace(LINE_COMMENT, "$1")
    .replace(WHITESPACE, " ");
};

const sourceFiles: (directory: string) => Array<string> = (
  directory: string,
): Array<string> => {
  return fs
    .readdirSync(directory, { recursive: true, withFileTypes: true })
    .filter((entry: fs.Dirent): boolean => {
      return entry.isFile() && entry.name.endsWith(".tsx");
    })
    .map((entry: fs.Dirent): string => {
      return path.join(entry.parentPath, entry.name);
    });
};

const inDashboard: (filePath: string) => string = (
  filePath: string,
): string => {
  return path.relative(DASHBOARD_SRC, filePath).split(path.sep).join("/");
};

const allOf: (code: string, pattern: RegExp) => Array<string> = (
  code: string,
  pattern: RegExp,
): Array<string> => {
  return [...code.matchAll(pattern)].map((match: RegExpMatchArray): string => {
    return match[1]!;
  });
};

const addressOf: (pageMap: PageMap) => string = (pageMap: PageMap): string => {
  return RouteMap[pageMap]!.toString();
};

// The pages, by their files, each with the routes it is drawn on.
const routesOfPages: () => Map<string, Set<string>> = (): Map<
  string,
  Set<string>
> => {
  const routes: Map<string, Set<string>> = new Map<string, Set<string>>();

  for (const [page, key] of DRAWN_THROUGH_ANOTHER) {
    routes.set(page, new Set<string>([key]));
  }

  for (const file of [
    path.join(DASHBOARD_SRC, "App.tsx"),
    ...sourceFiles(path.join(DASHBOARD_SRC, "Routes")),
  ]) {
    const code: string = readText(file).replace(WHITESPACE, " ");
    const pages: Map<string, string> = new Map<string, string>();

    for (const match of code.matchAll(PAGE_IMPORT)) {
      pages.set(
        match[1] || match[3]!,
        inDashboard(
          `${path.resolve(path.dirname(file), match[2] || match[4]!)}.tsx`,
        ),
      );
    }

    for (const match of code.matchAll(PAGE_ON_ROUTE)) {
      const page: string | undefined = pages.get(match[1]!);

      if (page) {
        routes.set(page, (routes.get(page) || new Set()).add(match[2]!));
      }
    }
  }

  return routes;
};

const pagesThatRemember: Array<string> = sourceFiles(
  path.join(DASHBOARD_SRC, "Pages"),
)
  .filter((file: string): boolean => {
    return REMEMBERS.test(readCode(file));
  })
  .map(inDashboard)
  // Home is no list: its numbers open the lists, whole.
  .filter((page: string): boolean => {
    return page !== "Pages/Home/Home.tsx";
  });

describe("the lists that open as their reader left them", () => {
  test("Utils/RememberingLists names every page whose list remembers, and no other", () => {
    const routes: Map<string, Set<string>> = routesOfPages();
    const named: Array<string> = pagesThatRemember
      .flatMap((page: string): Array<string> => {
        const on: Array<string> = [...(routes.get(page) || [])];

        // A page the scan finds on no route would pass by being left out.
        expect({ page, isOnARoute: on.length > 0 }).toEqual({
          page,
          isOnARoute: true,
        });

        return on;
      })
      .map((key: string): string => {
        return addressOf(PageMap[key as keyof typeof PageMap]);
      });

    // By address: On-Call opens on its policies, two names for one page.
    expect(new Set(named)).toEqual(
      new Set([...LISTS_THAT_REMEMBER].map(addressOf)),
    );
    expect(new Set(named).size).toBeGreaterThanOrEqual(20);
  });

  test("each keeps its filters under the one key its chips and its table use", () => {
    const files: Array<string> = [
      ...sourceFiles(path.join(DASHBOARD_SRC, "Components")),
      ...sourceFiles(path.join(DASHBOARD_SRC, "Pages")),
    ].filter((file: string): boolean => {
      return REMEMBERS.test(readCode(file));
    });
    let checked: number = 0;

    for (const file of files) {
      const code: string = readCode(file);
      const chips: Array<string> = allOf(code, CHIPS_KEY);

      if (chips.length > 0 && allOf(code, REMEMBERED_KEY).length > 0) {
        checked++;
        expect({
          file: inDashboard(file),
          keys: new Set(allOf(code, REMEMBERED_KEY)),
        }).toEqual({ file: inDashboard(file), keys: new Set(chips) });
      }

      // Every project's lists hand their table's key to the views that remember.
      if (USES_VIEWS.test(code)) {
        checked++;
        expect({
          file: inDashboard(file),
          keys: [...new Set(allOf(code, TABLE_KEY))],
        }).toEqual({ file: inDashboard(file), keys: ["TABLE_ID"] });
      }
    }

    // Five shared tables, three On-Call pages and four lists of every project.
    expect(checked).toBeGreaterThanOrEqual(12);
  });

  test("a link to one of them opens it whole; any other list as it always did", () => {
    for (const pageMap of LISTS_THAT_REMEMBER) {
      expect(getWholeListRoute(pageMap).toString()).toMatch(/\?filters=none$/);
    }

    expect(getWholeListRoute(PageMap.SLOS).toString()).not.toContain("?");
  });
});
