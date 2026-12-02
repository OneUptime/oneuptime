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
import { createInstance, i18n } from "i18next";
import React from "react";
import { I18nextProvider, initReactI18next } from "react-i18next";
import DashboardNavbar from "../../../../App/FeatureSet/Dashboard/src/Components/NavBar/NavBar";
import englishLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import Route from "../../../Types/API/Route";
import { CATEGORY_FOLDS_STORAGE_KEY } from "../../../UI/Components/Navbar/NavBarMenuCatalog";
import Navigation from "../../../UI/Utils/Navigation";
import {
  DESKTOP_WIDTH,
  MOBILE_WIDTH,
  PROJECT_ID,
  goTo,
  routeFor,
  setViewportWidth,
} from "./SideMenuHarness";
import { PHONE_MENU_HELP_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/NavBar/PhoneMenuEntries";
import { refuseRequestsTo } from "../../Helpers/RealNetworkRequests";

/*
 * The products menu reads which products the project has on
 * (/project-products). These tests leave that read unanswered: refused at
 * once, as the network refused it, and the menu lists every product
 * (Tests/Helpers/RealNetworkRequests.ts).
 */
refuseRequestsTo(["/project-products"]);

/*
 * On a phone the Dashboard has no products dialog: the menu toggle lists
 * Home, the products and User Settings. It used to list all 42 products one
 * after another. It now folds them the way the desktop products menu does:
 * every section a row that folds, Essentials open each time the menu opens,
 * every other section one row that opens on a tap, the section of the
 * current page open by itself, and the same remembered choices as the
 * desktop menu.
 */

const translation: i18n = createInstance();
const ORIGINAL_WIDTH: number = window.innerWidth;

const ESSENTIALS: Array<string> = [
  "Monitors",
  "Incidents",
  "Alerts",
  "On-Call",
  "Status Pages",
  "Scheduled Maintenance",
  "SLOs",
];

const FOLDED: Array<string> = [
  "Observability",
  // Its own section since #5592, right after Observability.
  "Security",
  "AI & Code",
  "Resources",
  "Infrastructure",
  "Cloud",
  "Dashboards & Automation",
  "Settings",
];

function navbar(): React.ReactElement {
  return (
    <I18nextProvider i18n={translation}>
      <DashboardNavbar show={true} />
    </I18nextProvider>
  );
}

function openPhoneMenu(): HTMLElement {
  fireEvent.click(screen.getByTestId("mobile-nav-toggle"));
  /*
   * The open menu, which sits inside the bar's one landmark beside the bar
   * and its toggle (#7963): the panel itself, not the landmark around both.
   */
  const menu: HTMLElement = screen.getByTestId("mobile-nav-menu");
  expect(menu).toContainElement(screen.getByRole("link", { name: "Home" }));
  return menu;
}

function linkTitles(menu: HTMLElement): Array<string> {
  return within(menu)
    .getAllByRole("link")
    .map((link: HTMLElement): string => {
      return link.textContent ?? "";
    });
}

/*
 * The rows that fold a category of products. Help, right under Search at
 * the top of the phone's menu, folds too, but holds no products: it is
 * pinned in DashboardPhoneMenuSearchAndHelp (#6816, #7473).
 */
function sectionToggles(menu: HTMLElement): Array<HTMLElement> {
  return within(menu)
    .queryAllByRole("button")
    .filter((button: HTMLElement): boolean => {
      return (
        button.hasAttribute("aria-expanded") &&
        !button.closest(`[data-testid="${PHONE_MENU_HELP_TEST_ID}"]`)
      );
    });
}

function folded(menu: HTMLElement): Array<string> {
  return sectionToggles(menu)
    .filter((button: HTMLElement): boolean => {
      return button.getAttribute("aria-expanded") === "false";
    })
    .map((button: HTMLElement): string => {
      return button.textContent ?? "";
    });
}

beforeAll(async () => {
  Element.prototype.scrollIntoView = (): void => {};
  await translation.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: englishLocale } },
    interpolation: { escapeValue: false },
  });
});

beforeEach(() => {
  window.localStorage.clear();
  setViewportWidth(MOBILE_WIDTH);
  goTo(`/dashboard/${PROJECT_ID}/home`);
  jest.spyOn(Navigation, "navigate").mockImplementation((): void => {});
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  window.localStorage.clear();
  setViewportWidth(ORIGINAL_WIDTH);
});

describe("the phone menu folds the products like the desktop menu", () => {
  test("Home, the essentials, one line per other section, then User Settings", () => {
    render(navbar());
    const menu: HTMLElement = openPhoneMenu();

    expect(linkTitles(menu)).toEqual(["Home", ...ESSENTIALS, "User Settings"]);
    expect(folded(menu)).toEqual(FOLDED);
    // Essentials have a row like every other section's, open.
    expect(
      within(menu).getByRole("button", { name: "Essentials" }),
    ).toHaveAttribute("aria-expanded", "true");
    expect(
      sectionToggles(menu).map((button: HTMLElement): string => {
        return button.textContent ?? "";
      }),
    ).toEqual(["Essentials", ...FOLDED]);
  });

  test("a folded line names what is inside it", () => {
    render(navbar());
    const menu: HTMLElement = openPhoneMenu();

    expect(
      within(menu).getByRole("button", { name: "Resources" }),
    ).toHaveAccessibleDescription(
      "5 products Inventory, Services, Databases, Queues, Real User Monitoring",
    );
  });

  test("a tap opens a section in place, without closing the menu, and another folds it", () => {
    render(navbar());
    const menu: HTMLElement = openPhoneMenu();

    fireEvent.click(
      within(menu).getByRole("button", { name: "Infrastructure" }),
    );

    expect(screen.getByRole("link", { name: "Home" })).toBeInTheDocument();
    expect(linkTitles(menu)).toEqual([
      "Home",
      ...ESSENTIALS,
      "Hosts",
      "Network",
      "IoT",
      "Kubernetes",
      "Docker",
      "Docker Swarm",
      "Podman",
      "Proxmox",
      "OpenStack",
      "VMware",
      "XCP-ng",
      "Ceph",
      "Storage Arrays",
      "User Settings",
    ]);
    expect(
      within(menu)
        .getByRole("link", { name: "Kubernetes" })
        .getAttribute("href"),
    ).toBe(routeFor(PageMap.KUBERNETES_CLUSTERS));

    fireEvent.click(
      within(menu).getByRole("button", { name: "Infrastructure" }),
    );

    expect(within(menu).queryByRole("link", { name: "Kubernetes" })).toBeNull();
  });

  test("tapping a product goes there and closes the menu", () => {
    render(navbar());
    const menu: HTMLElement = openPhoneMenu();
    fireEvent.click(within(menu).getByRole("button", { name: "Settings" }));

    fireEvent.click(within(menu).getByRole("link", { name: "Teams" }));

    expect(Navigation.navigate).toHaveBeenCalledWith(
      new Route(routeFor(PageMap.TEAMS)),
    );
    expect(screen.queryByRole("link", { name: "Home" })).toBeNull();
  });

  test("the section of the page the user is on opens by itself", () => {
    goTo(`/dashboard/${PROJECT_ID}/kubernetes`);
    render(navbar());

    const menu: HTMLElement = openPhoneMenu();

    expect(
      within(menu).getByRole("button", { name: "Infrastructure" }),
    ).toHaveAttribute("aria-expanded", "true");
    expect(within(menu).getByRole("link", { name: "Kubernetes" })).toHaveClass(
      "bg-indigo-50",
    );
    expect(folded(menu)).not.toContain("Infrastructure");
  });

  test("a section opened on a phone is open in the desktop products menu too", () => {
    const { unmount } = render(navbar());
    const menu: HTMLElement = openPhoneMenu();
    fireEvent.click(within(menu).getByRole("button", { name: "AI & Code" }));
    unmount();

    expect(
      JSON.parse(window.localStorage.getItem(CATEGORY_FOLDS_STORAGE_KEY)!),
    ).toEqual({ "AI & Code": true });

    setViewportWidth(DESKTOP_WIDTH);
    render(navbar());
    fireEvent.click(screen.getByRole("button", { name: "Products" }));

    const dialog: HTMLElement = screen.getByRole("dialog", {
      name: "Products menu",
    });
    expect(
      within(dialog).getByRole("button", { name: "AI & Code" }),
    ).toHaveAttribute("aria-expanded", "true");
    expect(within(dialog).getByRole("option", { name: /^Code/ })).toBeVisible();
  });

  test("a section opened in the desktop menu is open on the phone", () => {
    setViewportWidth(DESKTOP_WIDTH);
    const { unmount } = render(navbar());
    fireEvent.click(screen.getByRole("button", { name: "Products" }));
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    unmount();

    setViewportWidth(MOBILE_WIDTH);
    render(navbar());
    const menu: HTMLElement = openPhoneMenu();

    expect(folded(menu)).toEqual(
      FOLDED.filter((section: string): boolean => {
        return section !== "Settings";
      }),
    );
    expect(linkTitles(menu)).toEqual([
      "Home",
      ...ESSENTIALS,
      "Users",
      "Teams",
      "Project Settings",
      "User Settings",
    ]);
  });
});

describe("the essentials open with the menu, on the phone as on the desktop", () => {
  test("a fold of Essentials remembered on this browser no longer hides them", () => {
    // What the menu stored when a fold of Essentials was remembered.
    window.localStorage.setItem(
      CATEGORY_FOLDS_STORAGE_KEY,
      JSON.stringify({ Essentials: false }),
    );

    render(navbar());
    const menu: HTMLElement = openPhoneMenu();

    expect(linkTitles(menu)).toEqual(["Home", ...ESSENTIALS, "User Settings"]);
    expect(folded(menu)).toEqual(FOLDED);
  });

  test("a tap on their row folds them without closing the menu, and another opens them", () => {
    render(navbar());
    const menu: HTMLElement = openPhoneMenu();

    fireEvent.click(within(menu).getByRole("button", { name: "Essentials" }));

    expect(screen.getByRole("link", { name: "Home" })).toBeInTheDocument();
    expect(linkTitles(menu)).toEqual(["Home", "User Settings"]);
    expect(folded(menu)).toEqual(["Essentials", ...FOLDED]);
    expect(
      within(menu).getByRole("button", { name: "Essentials" }),
    ).toHaveAccessibleDescription(`7 products ${ESSENTIALS.join(", ")}`);

    fireEvent.click(within(menu).getByRole("button", { name: "Essentials" }));

    expect(linkTitles(menu)).toEqual(["Home", ...ESSENTIALS, "User Settings"]);
  });

  test("folded on the phone, they are open again the next time the menu opens", () => {
    render(navbar());
    let menu: HTMLElement = openPhoneMenu();
    fireEvent.click(within(menu).getByRole("button", { name: "Essentials" }));
    expect(linkTitles(menu)).toEqual(["Home", "User Settings"]);

    // Closing the menu and opening it again.
    fireEvent.click(screen.getByTestId("mobile-nav-toggle"));
    expect(screen.queryByRole("link", { name: "Home" })).toBeNull();
    menu = openPhoneMenu();

    expect(linkTitles(menu)).toEqual(["Home", ...ESSENTIALS, "User Settings"]);
    expect(window.localStorage.getItem(CATEGORY_FOLDS_STORAGE_KEY)).toBeNull();
  });

  test("folded on the phone, they are open in the desktop products menu", () => {
    const { unmount } = render(navbar());
    const menu: HTMLElement = openPhoneMenu();
    fireEvent.click(within(menu).getByRole("button", { name: "Essentials" }));
    unmount();

    setViewportWidth(DESKTOP_WIDTH);
    render(navbar());
    fireEvent.click(screen.getByRole("button", { name: "Products" }));

    const dialog: HTMLElement = screen.getByRole("dialog", {
      name: "Products menu",
    });
    expect(
      within(dialog).getByRole("button", { name: "Essentials" }),
    ).toHaveAttribute("aria-expanded", "true");
  });

  test("on another section's page, Essentials stay open beside it", () => {
    goTo(`/dashboard/${PROJECT_ID}/kubernetes`);
    render(navbar());

    const menu: HTMLElement = openPhoneMenu();

    expect(linkTitles(menu).slice(0, 9)).toEqual([
      "Home",
      ...ESSENTIALS,
      "Hosts",
    ]);
  });

  test("the desktop products menu shows them as cards under the first row of its list, open", () => {
    window.localStorage.setItem(
      CATEGORY_FOLDS_STORAGE_KEY,
      JSON.stringify({ Essentials: false }),
    );
    setViewportWidth(DESKTOP_WIDTH);
    render(navbar());
    fireEvent.click(screen.getByRole("button", { name: "Products" }));

    const dialog: HTMLElement = screen.getByRole("dialog", {
      name: "Products menu",
    });
    const essentials: HTMLElement = within(dialog).getByRole("group", {
      name: "Essentials",
    });

    expect(
      within(essentials)
        .getAllByRole("option")
        .map((option: HTMLElement): string => {
          return option.querySelector("span.truncate")?.textContent ?? "";
        }),
    ).toEqual(ESSENTIALS);
    const toggle: HTMLElement = within(dialog).getByRole("button", {
      name: "Essentials",
    });
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(
      within(dialog)
        .getAllByRole("button")
        .filter((button: HTMLElement): boolean => {
          return button.hasAttribute("aria-expanded");
        })[0],
    ).toBe(toggle);
  });
});
