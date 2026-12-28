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
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import { Mock } from "jest-mock";
import React from "react";
import Route from "../../../Types/API/Route";
import IconProp from "../../../Types/Icon/IconProp";
import { MATCHED_TEXT_MARK_CLASS_NAME } from "../../../UI/Components/CommandPalette/MatchedText";
import { MoreMenuItem } from "../../../UI/Components/Navbar/NavBar";
import NavBarMenuModal, {
  PRODUCT_PIN_BUTTON_TEST_ID,
} from "../../../UI/Components/Navbar/NavBarMenuModal";
import Navigation from "../../../UI/Utils/Navigation";
import Toast from "../../../UI/Utils/Toast";

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
      };
    },
  };
});

const RECENT_STORAGE_KEY: string = "oneuptime-navbar-recent-products";

/*
 * Resources are deliberately interleaved with Observability. Keyboard selection
 * must follow the grouped order on screen, including after an alias search.
 */
const ITEMS: Array<MoreMenuItem> = [
  {
    title: "Monitors",
    description: "Check uptime and availability.",
    route: new Route("/products/monitors"),
    icon: IconProp.AltGlobe,
    category: "Essentials",
  },
  {
    title: "Real User Monitoring",
    description: "Understand actual visitor behavior.",
    route: new Route("/products/rum"),
    icon: IconProp.Globe,
    category: "Resources",
    keywords: ["RUM", "browser", "telemetry"],
  },
  {
    title: "Logs",
    description: "Investigate application events.",
    route: new Route("/products/logs"),
    icon: IconProp.Logs,
    category: "Observability",
    keywords: ["logging", "telemetry"],
  },
  {
    title: "Kubernetes",
    description: "Explore workload health.",
    route: new Route("/products/kubernetes"),
    icon: IconProp.Kubernetes,
    category: "Resources",
    keywords: ["K8S", "kube", "telemetry"],
  },
  {
    title: "Performance Profiles",
    description: "Find application bottlenecks.",
    route: new Route("/products/profiles"),
    icon: IconProp.Fire,
    category: "Observability",
    keywords: ["flamegraph", "telemetry"],
  },
  {
    title: "Reports [beta]",
    description: "Export historical summaries.",
    route: new Route("/products/reports"),
    icon: IconProp.ChartPie,
    keywords: [],
  },
];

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

function selectedOption(): HTMLElement {
  const option: HTMLElement = screen.getByRole("option", { selected: true });
  expect(screen.getByRole("combobox")).toHaveAttribute(
    "aria-activedescendant",
    option.id,
  );
  return option;
}

/*
 * Search behaves the same in both kinds of products menu: one that shows
 * every category open (the Admin Dashboard's), and one that opens on the
 * categories it names and folds the rest (the Dashboard's, which opens on
 * Essentials). Search ignores folding, so every alias below still finds its
 * product while that product's category is folded.
 */
const MENU_KINDS: Array<[string, Array<string> | undefined]> = [
  ["a menu that shows every category", undefined],
  ["a menu that opens on Essentials and folds the rest", ["Essentials"]],
];

// The whole catalog as the menu lists it: grouped by category, in order.
const CATALOG_ON_SCREEN: Array<string> = [
  "Monitors",
  "Real User Monitoring",
  "Kubernetes",
  "Logs",
  "Performance Profiles",
  "Reports [beta]",
];

// Every heading row that folds and opens a category.
function categoryToggles(): Array<HTMLElement> {
  return screen
    .queryAllByRole("button")
    .filter((button: HTMLElement): boolean => {
      return button.hasAttribute("aria-expanded");
    });
}

beforeAll(() => {
  Element.prototype.scrollIntoView = (): void => {};
});

describe.each(MENU_KINDS)(
  "products menu search, in %s",
  (_kind: string, categoriesOpenByDefault: Array<string> | undefined) => {
    const isFolding: boolean = Boolean(categoriesOpenByDefault);

    function renderMenu(
      items: Array<MoreMenuItem> = ITEMS,
      onClose: () => void = () => {},
    ): ReturnType<typeof render> {
      return render(
        <NavBarMenuModal
          items={items}
          categoriesOpenByDefault={categoriesOpenByDefault}
          onClose={onClose}
        />,
      );
    }

    /*
     * What the idle menu lists: every product in a menu that shows every
     * category, and only Essentials (Monitors) in one that folds the rest.
     */
    const idleTitles: Array<string> = isFolding
      ? ["Monitors"]
      : CATALOG_ON_SCREEN;

    beforeEach(() => {
      window.localStorage.clear();
      Navigation.setLocation({
        pathname: "/products/home",
        search: "",
        hash: "",
        state: null,
        key: "test",
      });
      jest.spyOn(Navigation, "navigate").mockImplementation((): void => {});
    });

    afterEach(() => {
      cleanup();
      jest.restoreAllMocks();
      window.localStorage.clear();
    });

    test.each([
      ["RUM", "Real User Monitoring"],
      ["rUm", "Real User Monitoring"],
      ["  rum  ", "Real User Monitoring"],
      ["\tRUM\n", "Real User Monitoring"],
      ["k8s", "Kubernetes"],
      [" K8s ", "Kubernetes"],
      ["browser", "Real User Monitoring"],
      ["flamegr", "Performance Profiles"],
      ["VISITOR BEHAVIOR", "Real User Monitoring"],
      ["  uptime  ", "Monitors"],
      ["MONITORS", "Monitors"],
      ["historical summaries", "Reports [beta]"],
      ["[beta]", "Reports [beta]"],
    ])(
      "%j finds %s through its title, description or alias",
      (query: string, title: string) => {
        renderMenu();

        queryFor(query);

        expect(resultTitles()).toEqual([title]);
        expect(selectedOption()).toHaveTextContent(title);
      },
    );

    test("alias matches keep the product title and description on screen", () => {
      renderMenu();

      queryFor("rum");

      const option: HTMLElement = screen.getByRole("option");
      expect(option).toHaveTextContent("Real User Monitoring");
      expect(option).toHaveTextContent("Understand actual visitor behavior.");
      expect(option.querySelector("mark")).toBeNull();
      expect(within(option).getByRole("link")).toHaveAttribute(
        "href",
        "/products/rum",
      );
    });

    test.each([
      ["user", "User"],
      ["visitor", "visitor"],
    ])(
      "highlights a visible %s match",
      (query: string, highlighted: string) => {
        renderMenu();

        queryFor(query);

        expect(
          screen.getByRole("option").querySelector("mark"),
        ).toHaveTextContent(highlighted);
      },
    );

    test("groups alias matches in the same order as the displayed product catalog", () => {
      renderMenu();

      queryFor("telemetry");

      expect(
        screen
          .getAllByRole("heading")
          .map((heading: HTMLElement): string | null => {
            return heading.textContent;
          }),
      ).toEqual(["Resources", "Observability"]);
      expect(resultTitles()).toEqual([
        "Real User Monitoring",
        "Kubernetes",
        "Logs",
        "Performance Profiles",
      ]);
      expect(screen.queryByText("Essentials")).not.toBeInTheDocument();
    });

    test("one product appears once when several search fields match", () => {
      const monitor: MoreMenuItem = {
        ...ITEMS[0]!,
        description: "Monitors for uptime.",
        keywords: ["monitors", "monitoring", "monitors"],
      };
      renderMenu([monitor]);

      queryFor("monitor");

      expect(resultTitles()).toEqual(["Monitors"]);
    });

    test("does not turn categories or neighboring search fields into aliases", () => {
      renderMenu();

      queryFor("Resources");
      expect(resultTitles()).toEqual([]);

      queryFor("monitoring understand");
      expect(resultTitles()).toEqual([]);
    });

    /*
     * Recorded as recent in a menu that folds, the one with a Recent row; a
     * menu that shows every category keeps no list (NavBarRecentProducts).
     */
    test("clicking an alias result navigates to that product and records it as recent", () => {
      const onClose: Mock<() => void> = jest.fn<() => void>();
      renderMenu(ITEMS, onClose);

      queryFor("k8s");
      fireEvent.click(within(screen.getByRole("option")).getByRole("link"));

      expect(Navigation.navigate).toHaveBeenCalledTimes(1);
      expect(Navigation.navigate).toHaveBeenCalledWith(
        new Route("/products/kubernetes"),
      );
      expect(onClose).toHaveBeenCalledTimes(1);
      expect(
        JSON.parse(window.localStorage.getItem(RECENT_STORAGE_KEY)!),
      ).toEqual(isFolding ? ["/products/kubernetes"] : null);
    });

    test("keyboard navigation uses the order of alias results on screen", () => {
      const onClose: Mock<() => void> = jest.fn<() => void>();
      renderMenu(ITEMS, onClose);

      queryFor("telemetry");
      expect(selectedOption()).toHaveTextContent("Real User Monitoring");

      fireEvent.keyDown(screen.getByRole("combobox"), { key: "ArrowRight" });
      expect(selectedOption()).toHaveTextContent("Kubernetes");

      fireEvent.keyDown(screen.getByRole("combobox"), { key: "Enter" });

      expect(Navigation.navigate).toHaveBeenCalledWith(
        new Route("/products/kubernetes"),
      );
      expect(onClose).toHaveBeenCalledTimes(1);
      expect(
        JSON.parse(window.localStorage.getItem(RECENT_STORAGE_KEY)!),
      ).toEqual(isFolding ? ["/products/kubernetes"] : null);
    });

    test("a new alias query resets the keyboard selection to its first match", () => {
      renderMenu();

      queryFor("telemetry");
      fireEvent.keyDown(screen.getByRole("combobox"), { key: "ArrowRight" });
      fireEvent.keyDown(screen.getByRole("combobox"), { key: "ArrowRight" });
      expect(selectedOption()).toHaveTextContent("Logs");

      queryFor("k8s");
      expect(selectedOption()).toHaveTextContent("Kubernetes");
      fireEvent.keyDown(screen.getByRole("combobox"), { key: "Enter" });

      expect(Navigation.navigate).toHaveBeenCalledWith(
        new Route("/products/kubernetes"),
      );
    });

    test("no matches clear the active descendant and Enter does not navigate", () => {
      const onClose: Mock<() => void> = jest.fn<() => void>();
      renderMenu(ITEMS, onClose);

      queryFor("unrecognized-product");

      expect(screen.getByText("No results found.")).toBeVisible();
      expect(resultTitles()).toEqual([]);
      expect(screen.getByRole("combobox")).not.toHaveAttribute(
        "aria-activedescendant",
      );
      fireEvent.keyDown(screen.getByRole("combobox"), { key: "Enter" });
      expect(Navigation.navigate).not.toHaveBeenCalled();
      expect(onClose).not.toHaveBeenCalled();
      expect(window.localStorage.getItem(RECENT_STORAGE_KEY)).toBeNull();
    });

    test("Escape still closes a search with no matches", () => {
      const onClose: Mock<() => void> = jest.fn<() => void>();
      renderMenu(ITEMS, onClose);

      queryFor("unrecognized-product");
      fireEvent.keyDown(screen.getByRole("combobox"), { key: "Escape" });

      expect(onClose).toHaveBeenCalledTimes(1);
      expect(Navigation.navigate).not.toHaveBeenCalled();
    });

    /*
     * A menu that folds draws a Recent row while idle. A menu that shows
     * every category draws none: its products are all on screen already.
     */
    test("recent products disappear during alias search and return when it is cleared", () => {
      window.localStorage.setItem(
        RECENT_STORAGE_KEY,
        JSON.stringify(["/products/kubernetes"]),
      );
      renderMenu();

      const recent: Array<string> = isFolding ? ["Kubernetes"] : [];
      const expectRecentRow: () => void = (): void => {
        if (isFolding) {
          expect(screen.getByRole("heading", { name: "Recent" })).toBeVisible();
        } else {
          expect(screen.queryByRole("heading", { name: "Recent" })).toBeNull();
        }
      };

      expectRecentRow();
      expect(resultTitles()).toEqual([...recent, ...idleTitles]);

      queryFor("rum");
      expect(screen.queryByRole("heading", { name: "Recent" })).toBeNull();
      expect(resultTitles()).toEqual(["Real User Monitoring"]);

      fireEvent.click(screen.getByRole("button", { name: "Clear search" }));

      expect(screen.getByRole("combobox")).toHaveValue("");
      expect(screen.getByRole("combobox")).toHaveFocus();
      expectRecentRow();
      expect(resultTitles()).toEqual([...recent, ...idleTitles]);
    });

    test("a whitespace-only query keeps the idle menu, and every category is reachable from it", () => {
      window.localStorage.setItem(
        RECENT_STORAGE_KEY,
        JSON.stringify(["/products/rum"]),
      );
      renderMenu();

      queryFor(" \t ");

      const recent: Array<string> = isFolding ? ["Real User Monitoring"] : [];

      if (isFolding) {
        expect(screen.getByRole("heading", { name: "Recent" })).toBeVisible();
      } else {
        expect(screen.queryByRole("heading", { name: "Recent" })).toBeNull();
      }
      expect(resultTitles()).toEqual([...recent, ...idleTitles]);
      expect(screen.queryByText("No results found.")).toBeNull();

      // A folded category is one click away; open each of them.
      for (const toggle of categoryToggles()) {
        if (toggle.getAttribute("aria-expanded") === "false") {
          fireEvent.click(toggle);
        }
      }

      expect(resultTitles()).toEqual([...recent, ...CATALOG_ON_SCREEN]);
      /*
       * Every category has a row that folds it in a menu that folds:
       * Essentials, open from the start, then Resources, Observability and
       * Other, open now.
       */
      expect(
        categoryToggles().map((toggle: HTMLElement): string => {
          return `${toggle.textContent}:${toggle.getAttribute("aria-expanded")}`;
        }),
      ).toEqual(
        isFolding
          ? [
              "Essentials:true",
              "Resources:true",
              "Observability:true",
              "Other:true",
            ]
          : [],
      );
    });

    test("a catalog update re-evaluates an existing alias query", () => {
      const { rerender } = renderMenu([ITEMS[0]!]);

      queryFor("rum");
      expect(resultTitles()).toEqual([]);

      rerender(
        <NavBarMenuModal
          items={ITEMS}
          categoriesOpenByDefault={categoriesOpenByDefault}
          onClose={() => {}}
        />,
      );

      expect(resultTitles()).toEqual(["Real User Monitoring"]);
      expect(selectedOption()).toHaveTextContent("Real User Monitoring");
    });

    test("noResultsAction renders only on a 0-result non-empty search and receives trimmed query and onClose (#11668)", () => {
      const onClose: Mock<() => void> = jest.fn<() => void>();
      const onAction: Mock<(q: string) => void> =
        jest.fn<(q: string) => void>();

      render(
        <NavBarMenuModal
          items={ITEMS}
          categoriesOpenByDefault={categoriesOpenByDefault}
          onClose={onClose}
          noResultsAction={(searchQuery: string, closeMenu: () => void) => {
            return (
              <button
                type="button"
                data-testid="custom-no-results-action"
                onClick={() => {
                  closeMenu();
                  onAction(searchQuery);
                }}
              >
                Search everywhere for {searchQuery}
              </button>
            );
          }}
        />,
      );

      // Hidden while idle or when products match.
      expect(screen.queryByTestId("custom-no-results-action")).toBeNull();
      queryFor("rum");
      expect(screen.queryByTestId("custom-no-results-action")).toBeNull();

      // Shown when a trimmed query returns zero product matches.
      queryFor("  INC-42  ");
      const action: HTMLElement = screen.getByTestId(
        "custom-no-results-action",
      );
      expect(action).toHaveTextContent("Search everywhere for INC-42");

      fireEvent.click(action);
      expect(onClose).toHaveBeenCalledTimes(1);
      expect(onAction).toHaveBeenCalledWith("INC-42");
    });

    test("ranks title matches first, surfaces their category and selects them for Enter", () => {
      const onClose: Mock<() => void> = jest.fn<() => void>();
      const catalog: Array<MoreMenuItem> = [
        {
          title: "Metrics",
          description: "Monitor system metrics across your services.",
          route: new Route("/products/metrics"),
          icon: IconProp.ChartBar,
          category: "Observability",
        },
        {
          title: "Traces",
          description: "Track requests across your services.",
          route: new Route("/products/traces"),
          icon: IconProp.Logs,
          category: "Observability",
        },
        {
          title: "Hosts",
          description: "Server health.",
          route: new Route("/products/hosts"),
          icon: IconProp.Server,
          category: "Infrastructure",
          hub: { id: "hosts-and-network", title: "Hosts & Network" },
        },
        {
          title: "Network",
          description: "Monitor network devices via SNMP.",
          route: new Route("/products/network"),
          icon: IconProp.Globe,
          category: "Infrastructure",
          hub: { id: "hosts-and-network", title: "Hosts & Network" },
        },
        {
          title: "App Platforms",
          description: "Monitor apps on managed platforms.",
          route: new Route("/products/app-platforms"),
          icon: IconProp.Cloud,
          category: "Cloud",
        },
        {
          title: "Services",
          description: "Catalog every service you run.",
          route: new Route("/products/services"),
          icon: IconProp.Cube,
          category: "Resources",
        },
        {
          title: "Forms",
          description: "Intake forms for incidents.",
          route: new Route("/products/forms"),
          icon: IconProp.Document,
          category: "Automation",
        },
      ];

      renderMenu(catalog, onClose);

      // Exact title match surfaces Resources above Observability.
      queryFor("services");
      expect(
        screen
          .getAllByRole("heading", { level: 3 })
          .map((h: HTMLElement): string | null => {
            return h.textContent;
          }),
      ).toEqual(["Resources", "Observability"]);
      expect(resultTitles()).toEqual(["Services", "Metrics", "Traces"]);
      expect(selectedOption()).toHaveTextContent("Services");

      // Exact title match beats hub match within the same category.
      queryFor("network");
      expect(resultTitles()).toEqual(["Network", "Hosts"]);
      expect(selectedOption()).toHaveTextContent("Network");

      // Exact title match beats mid-word title substring ("App Platforms").
      queryFor("forms");
      expect(resultTitles()).toEqual(["Forms", "App Platforms"]);
      expect(selectedOption()).toHaveTextContent("Forms");

      // Pressing Enter opens the top-ranked product.
      fireEvent.keyDown(screen.getByRole("combobox"), { key: "Enter" });
      expect(Navigation.navigate).toHaveBeenCalledWith(
        new Route("/products/forms"),
      );
      expect(onClose).toHaveBeenCalledTimes(1);
    });

    test("highlights matches using MatchedText across accents, hyphens and word order", () => {
      const catalog: Array<MoreMenuItem> = [
        {
          title: "On-Call",
          description: "Who gets paged.",
          route: new Route("/products/on-call"),
          icon: IconProp.Call,
          category: "Essentials",
        },
        {
          title: "Métricas",
          description: "Supervisa las métricas del sistema.",
          route: new Route("/products/metrics"),
          icon: IconProp.ChartBar,
          category: "Observability",
        },
        {
          title: "Real User Monitoring",
          description: "Understand actual visitor behavior.",
          route: new Route("/products/rum"),
          icon: IconProp.Globe,
          category: "Resources",
        },
      ];

      renderMenu(catalog);

      queryFor("oncall");
      const onCallMark: HTMLElement | null = screen
        .getByRole("option")
        .querySelector("mark");
      expect(onCallMark).toHaveTextContent("On-Call");
      expect(onCallMark?.className).toBe(MATCHED_TEXT_MARK_CLASS_NAME);

      queryFor("metricas");
      expect(
        Array.from(screen.getByRole("option").querySelectorAll("mark")).map(
          (mark: Element): string => {
            return mark.textContent || "";
          },
        ),
      ).toEqual(["Métricas", "métricas"]);

      queryFor("monitoring user");
      expect(
        Array.from(screen.getByRole("option").querySelectorAll("mark")).map(
          (mark: Element): string => {
            return mark.textContent || "";
          },
        ),
      ).toEqual(["User Monitoring"]);
    });

    test("typo and initials fallbacks find products when no direct match exists, without marking stray letters", () => {
      renderMenu();

      queryFor("kubernets");
      expect(resultTitles()).toEqual(["Kubernetes"]);
      expect(selectedOption()).toHaveTextContent("Kubernetes");
      expect(screen.getByRole("option").querySelector("mark")).toBeNull();

      queryFor("rb");
      expect(resultTitles()).toEqual(["Reports [beta]"]);
      expect(screen.getByRole("option").querySelector("mark")).toBeNull();
    });

    test("hidden products still rank first when matched by exact title, under More products", () => {
      const listed: Array<MoreMenuItem> = [
        {
          title: "Metrics",
          description: "System metrics across your services.",
          route: new Route("/products/metrics"),
          icon: IconProp.ChartBar,
          category: "Observability",
        },
      ];
      const hidden: Array<MoreMenuItem> = [
        {
          title: "Services",
          description: "Catalog every service you run.",
          route: new Route("/products/services"),
          icon: IconProp.Cube,
          category: "Resources",
        },
      ];

      render(
        <NavBarMenuModal
          items={listed}
          hiddenItems={hidden}
          categoriesOpenByDefault={categoriesOpenByDefault}
          onClose={() => {}}
        />,
      );

      queryFor("services");
      expect(resultTitles()).toEqual(["Services", "Metrics"]);
      expect(selectedOption()).toHaveTextContent("Services");
      expect(
        screen
          .getAllByRole("heading", { level: 3 })
          .map((h: HTMLElement): string | null => {
            return h.textContent;
          }),
      ).toEqual(["More products", "Observability"]);
    });

    test("resets listbox scroll position to top when the query changes", () => {
      renderMenu();

      const listbox: HTMLElement = screen.getByRole("listbox");
      listbox.scrollTop = 240;

      queryFor("k8s");
      expect(listbox.scrollTop).toBe(0);
    });

    test("shows pinned-count indicator and inline pin confirmation without global Toast (#11991)", () => {
      Toast.dismissAll();
      const onTogglePin: Mock<(item: MoreMenuItem) => void> =
        jest.fn<(item: MoreMenuItem) => void>();
      const keyedItems: Array<MoreMenuItem> = ITEMS.map(
        (item: MoreMenuItem, idx: number): MoreMenuItem => {
          return { ...item, key: `product-${idx}` };
        },
      );

      const { rerender } = render(
        <NavBarMenuModal
          items={keyedItems}
          pinnedItems={[keyedItems[0]!]}
          onTogglePin={onTogglePin}
          canPinMore={true}
          categoriesOpenByDefault={categoriesOpenByDefault}
          onClose={() => {}}
        />,
      );

      expect(screen.getByTestId("navbar-menu-pin-count")).toHaveTextContent(
        "1/5 pinned",
      );
      expect(screen.queryByTestId("navbar-menu-pin-feedback")).toBeNull();

      // Search for Logs so its card is visible in both folded and unfolded modes, then pin it.
      queryFor("logs");
      const pinButtons: Array<HTMLElement> = screen.getAllByTestId(
        PRODUCT_PIN_BUTTON_TEST_ID,
      );
      fireEvent.click(pinButtons[0]!);

      expect(onTogglePin).toHaveBeenCalledTimes(1);
      expect(screen.getByTestId("navbar-menu-pin-feedback")).toHaveTextContent(
        "Pinned Logs",
      );
      expect(Toast.getToasts()).toEqual([]);

      // Unpinning updates count and announces unpin inline.
      rerender(
        <NavBarMenuModal
          items={keyedItems}
          pinnedItems={[keyedItems[0]!, keyedItems[2]!]}
          onTogglePin={onTogglePin}
          canPinMore={true}
          categoriesOpenByDefault={categoriesOpenByDefault}
          onClose={() => {}}
        />,
      );
      expect(screen.getByTestId("navbar-menu-pin-count")).toHaveTextContent(
        "2/5 pinned",
      );
      fireEvent.click(screen.getAllByTestId(PRODUCT_PIN_BUTTON_TEST_ID)[0]!);
      expect(screen.getByTestId("navbar-menu-pin-feedback")).toHaveTextContent(
        "Unpinned Logs",
      );
    });

    test("renders searchFooterAction continuously while query is non-empty, even when products match (#11991)", () => {
      const onClose: Mock<() => void> = jest.fn<() => void>();
      const onSearchEverywhere: Mock<(q: string) => void> =
        jest.fn<(q: string) => void>();

      render(
        <NavBarMenuModal
          items={ITEMS}
          categoriesOpenByDefault={categoriesOpenByDefault}
          onClose={onClose}
          searchFooterAction={(searchQuery: string, closeMenu: () => void) => {
            return (
              <button
                type="button"
                data-testid="custom-search-footer-action"
                onClick={() => {
                  closeMenu();
                  onSearchEverywhere(searchQuery);
                }}
              >
                Search everything for {searchQuery}
              </button>
            );
          }}
        />,
      );

      // Hidden while query is empty or whitespace.
      expect(screen.queryByTestId("navbar-menu-search-footer")).toBeNull();
      queryFor("   ");
      expect(screen.queryByTestId("navbar-menu-search-footer")).toBeNull();

      // Visible even when products match.
      queryFor("logs");
      expect(resultTitles()).toContain("Logs");
      const footerButton: HTMLElement = screen.getByTestId(
        "custom-search-footer-action",
      );
      expect(footerButton).toHaveTextContent("Search everything for logs");

      // Also stays visible on 0-result queries and fires callback with trimmed query.
      queryFor("  no-product-match  ");
      expect(resultTitles()).toEqual([]);
      expect(
        screen.getByTestId("custom-search-footer-action"),
      ).toHaveTextContent("Search everything for no-product-match");

      fireEvent.click(screen.getByTestId("custom-search-footer-action"));
      expect(onClose).toHaveBeenCalledTimes(1);
      expect(onSearchEverywhere).toHaveBeenCalledWith("no-product-match");
    });
  },
);
