import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import * as React from "react";
import { useDashboardNavigationItems } from "../../../../App/FeatureSet/Dashboard/src/Utils/NavigationItems";
import { MoreMenuItem } from "../../../UI/Components/Navbar/NavBar";
import NavBarMenuModal from "../../../UI/Components/Navbar/NavBarMenuModal";
import Navigation from "../../../UI/Utils/Navigation";
import { PROJECT_ID, goTo } from "./SideMenuHarness";

/*
 * Use the Dashboard's real English strings so the products menu search is
 * exercised against the exact titles, descriptions, keywords and hubs users
 * see (#11937).
 */
jest.mock("react-i18next", () => {
  const fileSystem: typeof import("fs") = jest.requireActual(
    "fs",
  ) as typeof import("fs");
  const filePath: typeof import("path") = jest.requireActual(
    "path",
  ) as typeof import("path");

  const english: Record<string, unknown> = JSON.parse(
    fileSystem.readFileSync(
      filePath.join(
        __dirname,
        "..",
        "..",
        "..",
        "..",
        "App",
        "FeatureSet",
        "Dashboard",
        "src",
        "Locales",
        "en.json",
      ),
      "utf8",
    ),
  ) as Record<string, unknown>;

  const lookUp: (key: string) => unknown = (key: string): unknown => {
    if (typeof english[key] === "string") {
      return english[key];
    }

    return key.split(".").reduce((node: unknown, part: string): unknown => {
      return node && typeof node === "object"
        ? (node as Record<string, unknown>)[part]
        : undefined;
    }, english);
  };

  return {
    useTranslation: () => {
      return {
        t: (key: string, fallback?: unknown): string => {
          const found: unknown = lookUp(key);

          if (typeof found === "string") {
            return found;
          }

          return typeof fallback === "string" ? fallback : key;
        },
      };
    },
  };
});

/*
 * Every product in the real Dashboard catalog must rank #1 (and be selected
 * for Enter) when searched by its own name, singular/plural variant, or
 * unmistakable prefix — never buried behind products that merely mention
 * that word in their description or hub title (#11937).
 */

let catalog: Array<MoreMenuItem> = [];
let openByDefault: Array<string> = [];

const ProductsMenu: React.FunctionComponent = (): React.ReactElement => {
  const nav: ReturnType<typeof useDashboardNavigationItems> =
    useDashboardNavigationItems();
  catalog = nav.moreMenuItems;
  openByDefault = nav.moreMenuCategoriesOpenByDefault;

  return (
    <NavBarMenuModal
      items={nav.moreMenuItems}
      categoriesOpenByDefault={nav.moreMenuCategoriesOpenByDefault}
      onClose={() => {}}
    />
  );
};

function queryFor(value: string): void {
  fireEvent.change(screen.getByRole("combobox"), {
    target: { value },
  });
}

function resultTitles(): Array<string> {
  return screen.queryAllByRole("option").map((option: HTMLElement): string => {
    return option.querySelector("span.truncate")?.textContent ?? "";
  });
}

function selectedTitle(): string {
  const selected: HTMLElement = screen.getByRole("option", { selected: true });
  return selected.querySelector("span.truncate")?.textContent ?? "";
}

beforeAll(() => {
  Element.prototype.scrollIntoView = (): void => {};
});

beforeEach(() => {
  window.localStorage.clear();
  goTo(`/dashboard/${PROJECT_ID}`);
  jest.spyOn(Navigation, "navigate").mockImplementation((): void => {});
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  window.localStorage.clear();
});

describe("real Dashboard products menu search ranking (#11937)", () => {
  test("every single product in the catalog ranks first and is selected when searched by its own name", () => {
    render(<ProductsMenu />);

    expect(catalog.length).toBeGreaterThanOrEqual(45);
    expect(openByDefault.length).toBeGreaterThan(0);

    const failures: Array<string> = [];

    for (const item of catalog) {
      queryFor(item.title);
      const titles: Array<string> = resultTitles();
      const first: string | undefined = titles[0];
      const active: string = selectedTitle();

      if (first !== item.title || active !== item.title) {
        failures.push(
          `"${item.title}" -> first="${first ?? "<none>"}", selected="${active}" (all: [${titles.join(", ")}])`,
        );
      }
    }

    expect(failures).toEqual([]);
  });

  test.each([
    // The 6 customer-reported regressions from #11937 plus singular/prefix forms.
    ["services", "Services"],
    ["service", "Services"],
    ["servi", "Services"],
    ["cloud", "Cloud"],
    ["clouds", "Cloud"],
    ["databases", "Databases"],
    ["database", "Databases"],
    ["users", "Users"],
    ["user", "Users"],
    ["network", "Network"],
    ["forms", "Forms"],
    ["form", "Forms"],
    // Additional real-catalog ranking checks.
    ["team", "Teams"],
    ["teams", "Teams"],
    ["storage", "Storage Arrays"],
    ["docker", "Docker"],
    ["host", "Hosts"],
    ["monitor", "Monitors"],
    ["error", "Exceptions"],
    ["oncall", "On-Call"],
    ["on-call", "On-Call"],
    ["status page", "Status Pages"],
    ["slo", "SLOs"],
    // Typo fallbacks on real product names.
    ["servcies", "Services"],
    ["kubernets", "Kubernetes"],
    ["incidnet", "Incidents"],
    ["databse", "Databases"],
  ])(
    "searching %j puts %s first and selects it for Enter",
    (query: string, expectedFirst: string) => {
      render(<ProductsMenu />);

      queryFor(query);

      expect(resultTitles()[0]).toBe(expectedFirst);
      expect(selectedTitle()).toBe(expectedFirst);
    },
  );

  test('searching "ai" lists only the AI products, without mid-word noise from fail/containers/maintenance', () => {
    render(<ProductsMenu />);

    queryFor("ai");

    expect(resultTitles()).toEqual([
      "AI Insights",
      "Code",
      "LLM Observability",
    ]);
    expect(selectedTitle()).toBe("AI Insights");
  });

  test('searching "services" and pressing Enter opens Services, not Metrics', () => {
    render(<ProductsMenu />);

    queryFor("services");
    fireEvent.keyDown(screen.getByRole("combobox"), { key: "Enter" });

    const servicesItem: MoreMenuItem | undefined = catalog.find(
      (item: MoreMenuItem): boolean => {
        return item.title === "Services";
      },
    );
    expect(servicesItem).toBeDefined();
    expect(Navigation.navigate).toHaveBeenCalledWith(servicesItem!.route);
  });
});
