import {
  STATUS_PAGE_ACCESS_SECURITY_TAB_NAMES,
  STATUS_PAGE_APPEARANCE_TAB_NAMES,
  STATUS_PAGE_SHARING_REPORTS_TAB_NAMES,
} from "../../../FeatureSet/Dashboard/src/Components/StatusPage/StatusPageViewTabs";
import {
  TRANSLATED_LANGUAGES,
  listPages,
  readPage,
} from "./DocsContentSupport";
import { drawnDashboardLabel } from "./DocsDashboardLabels";
import { escapeRegExp } from "./DocsTranslationChecks";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The status page guides lead readers through two side menus: the one of all
 * status pages and the one of a single status page. When both were
 * regrouped, eight directions still led to entries that were gone (#18678).
 * So a path in a guide has to be in the menu it leads through, a tab it names
 * has to be one of that page's tabs, and every translation gives the same
 * path in the words its own Dashboard draws.
 */

type Menu = Map<string, Array<string>>;

const PAGES_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Dashboard/src/Pages/StatusPages",
);

// A section's title, in either way the two menus write one, or an item's.
const MENU_TITLE: RegExp =
  /<SideMenuSection title="([^"]+)"|title: "([^"]+)",\s*(?:defaultCollapsed: \w+,\s*)?items:|title:(?:[^",]*\?)?\s*"([^"]+)"(?:\s*:\s*"([^"]+)")?/g;

// The items of each section of a side menu, by the section's title.
function readMenu(file: string): Menu {
  const source: string = fs.readFileSync(path.join(PAGES_DIR, file), "utf8");
  const menu: Menu = new Map();
  let items: Array<string> = [];

  for (const found of source.matchAll(MENU_TITLE)) {
    const section: string | undefined = found[1] ?? found[2];

    if (section) {
      items = [];
      menu.set(section, items);
      continue;
    }

    // An item the project's settings rename has two titles.
    for (const title of [found[3], found[4]]) {
      if (title) {
        items.push(title);
      }
    }
  }

  return menu;
}

const PRODUCT: string = "Status Pages";
const ONE_PAGE: string = "your page";
const PRODUCT_MENU: Menu = readMenu("SideMenu.tsx");
const PAGE_MENU: Menu = readMenu("View/SideMenu.tsx");

const TABS: Record<string, Array<string>> = {
  Appearance: Object.values(STATUS_PAGE_APPEARANCE_TAB_NAMES),
  "Access & Security": Object.values(STATUS_PAGE_ACCESS_SECURITY_TAB_NAMES),
  "Sharing & Reports": Object.values(STATUS_PAGE_SHARING_REPORTS_TAB_NAMES),
};

interface Direction {
  page: string;
  line: number;
  // The steps the menus hold: what follows them is on the page itself.
  steps: Array<string>;
  tab: string | undefined;
}

function stepsInMenus(steps: Array<string>): Array<string> {
  if (steps[0] !== PRODUCT) {
    return steps.slice(0, 2);
  }

  return steps[1] === ONE_PAGE ? steps.slice(0, 4) : steps;
}

const PATH: RegExp =
  /\*\*([^*→]+(?: → [^*→]+)+)\*\*(?: \(on the \*\*([^*]+)\*\* tab)?/g;

// The paths of a guide that go through one of the two menus.
function directionsOn(page: string): Array<Direction> {
  return readPage("en", page)
    .split("\n")
    .flatMap((text: string, line: number): Array<Direction> => {
      return [...text.matchAll(PATH)].map(
        (found: RegExpMatchArray): Direction => {
          return {
            page,
            line,
            steps: stepsInMenus(found[1]!.split(" → ")),
            tab: found[2],
          };
        },
      );
    })
    .filter((direction: Direction): boolean => {
      const first: string = direction.steps[0]!;

      return first === PRODUCT || PAGE_MENU.has(first);
    });
}

const DIRECTIONS: Array<Direction> = listPages("en")
  .filter((page: string): boolean => {
    return page.startsWith("status-pages/");
  })
  .flatMap(directionsOn);

function describeDirection(direction: Direction): string {
  const tab: string = direction.tab ? ` (${direction.tab})` : "";

  return `${direction.page}:${direction.line + 1} ${direction.steps.join(" → ")}${tab}`;
}

function isInMenu(direction: Direction): boolean {
  const { steps, tab } = direction;
  let menu: Menu = PAGE_MENU;
  let place: Array<string> = steps;

  if (steps[0] === PRODUCT && steps[1] === ONE_PAGE) {
    place = steps.slice(2);
  } else if (steps[0] === PRODUCT) {
    // The product's first section has the product's own name.
    menu = PRODUCT_MENU;
    place = steps.length > 2 ? steps.slice(1) : steps;
  }

  const [section, item]: Array<string> = place;

  return Boolean(
    menu.get(section!)?.includes(item!) && (!tab || TABS[item!]?.includes(tab)),
  );
}

describe("the directions in the status page guides", () => {
  test("lead through the menus as they are", () => {
    expect(DIRECTIONS.length).toBeGreaterThan(25);
    expect(
      DIRECTIONS.filter((direction: Direction): boolean => {
        return !isInMenu(direction);
      }).map(describeDirection),
    ).toEqual([]);
  });

  test.each(TRANSLATED_LANGUAGES)(
    "name the same places in the words of the Dashboard (%s)",
    (language: string) => {
      function label(english: string): string {
        return english === ONE_PAGE
          ? "[^*→←]+"
          : escapeRegExp(drawnDashboardLabel(language, english));
      }

      const wrong: Array<Direction> = DIRECTIONS.filter(
        (direction: Direction): boolean => {
          const steps: string = direction.steps.map(label).join(" [→←] ");
          const end: string = direction.tab
            ? `\\*\\*\\s?[(（][^)）*]*\\*\\*${label(direction.tab)}\\*\\*`
            : "(?:\\*\\*| [→←] )";

          return !new RegExp(`\\*\\*${steps}${end}`).test(
            readPage(language, direction.page).split("\n")[direction.line]!,
          );
        },
      );

      expect(wrong.map(describeDirection)).toEqual([]);
    },
  );
});
