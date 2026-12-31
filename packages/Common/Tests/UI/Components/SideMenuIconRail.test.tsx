import {
  afterAll,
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
  act,
  cleanup,
  fireEvent,
  render,
  RenderResult,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import type { SpyInstance } from "jest-mock";
import React, { FunctionComponent, ReactElement } from "react";
import { I18nextProvider } from "react-i18next";
import { Location } from "react-router-dom";
import Route from "../../../Types/API/Route";
import IconProp from "../../../Types/Icon/IconProp";
import Label from "../../../Models/DatabaseModels/Label";
import { BadgeType } from "../../../UI/Components/Badge/Badge";
import CountModelSideMenuItem from "../../../UI/Components/SideMenu/CountModelSideMenuItem";
import SideMenu, {
  ComponentProps as SideMenuProps,
  SIDE_MENU_TEST_ID,
  SideMenuSectionProps,
} from "../../../UI/Components/SideMenu/SideMenu";
import { SIDE_MENU_ICON_MARK_TEST_ID } from "../../../UI/Components/SideMenu/SideMenuIconLink";
import SideMenuItem from "../../../UI/Components/SideMenu/SideMenuItem";
import SideMenuSection from "../../../UI/Components/SideMenu/SideMenuSection";
import {
  forgetSideMenuCollapsed,
  writeStoredSideMenuCollapsed,
} from "../../../UI/Components/SideMenu/useSideMenuCollapsed";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import { firstFrameOf } from "../../Helpers/FirstFrame";

/*
 * THE COLLAPSED SIDE MENU KEEPS ITS PAGES, AS ICONS (#22018).
 *
 * Collapsed, the menu used to be an empty strip with a button (#13493):
 * whoever wanted the width for a table gave up the menu. It is a rail of
 * icons now: the entries the open menu has in sight, in its order, each lit
 * on its own page, with its name and count in a tooltip and for a screen
 * reader. One button, at the foot of the menu in both states, collapses it
 * and opens it again.
 *
 * Tailwind's classes mean nothing to jsdom, so the two that take a folded
 * section away are given to it here, and what is in sight can be asked for
 * as a reader meets it: by its role and its name.
 */

const DESKTOP_WIDTH: number = 1280;
const PHONE_WIDTH: number = 375;
// The same phone on its side, which has room for the wide screen's menu.
const TURNED_PHONE_WIDTH: number = 812;

const ALERTS_MENU: Array<SideMenuSectionProps> = [
  {
    title: "Alerts",
    items: [
      {
        link: { title: "All Alerts", to: new Route("/alerts") },
        icon: IconProp.List,
      },
      {
        link: { title: "Active Alerts", to: new Route("/alerts/unresolved") },
        icon: IconProp.ExclaimationCircle,
        badge: 1517,
        badgeType: BadgeType.DANGER,
      },
    ],
  },
  {
    // Folded by its title, between two sections that start open.
    title: "Rules",
    items: [
      {
        link: { title: "Grouping Rules", to: new Route("/alerts/grouping") },
        icon: IconProp.Filter,
      },
    ],
  },
  {
    title: "Episodes",
    items: [
      {
        link: { title: "All Episodes", to: new Route("/alerts/episodes") },
        icon: IconProp.SquareStack,
      },
      {
        link: {
          title: "Active Episodes",
          to: new Route("/alerts/episodes/unresolved"),
        },
        icon: IconProp.BellAlert,
        badge: 4,
        badgeType: BadgeType.WARNING,
        badgeLabel: "4 need attention",
      },
    ],
  },
];

// An entry whose count is asked of the server.
const COUNTED_MENU: ReactElement = (
  <SideMenu>
    <SideMenuSection title="Attention Required">
      <CountModelSideMenuItem<Label>
        link={{ title: "Not Operational", to: new Route("/monitors/x") }}
        icon={IconProp.Alert}
        modelType={Label}
        countQuery={{}}
        badgeType={BadgeType.DANGER}
      />
    </SideMenuSection>
  </SideMenu>
);

const NAMES_IN_SIGHT: Array<string> = [
  "All Alerts",
  "Active Alerts 1,517",
  "All Episodes",
  "Active Episodes 4 need attention",
];

function goTo(path: string): void {
  window.history.pushState({}, "", path);
  Navigation.setLocation({
    pathname: path,
    search: "",
    hash: "",
    state: null,
    key: "test",
  } as Location);
}

function setViewportWidth(width: number): void {
  Object.defineProperty(window, "innerWidth", {
    configurable: true,
    writable: true,
    value: width,
  });
}

function resizeTo(width: number): void {
  setViewportWidth(width);
  fireEvent(window, new Event("resize"));
}

function menu(): HTMLElement {
  return screen.getByRole("navigation");
}

// The entries in sight, in their order: a folded section's are not.
function entries(): Array<HTMLElement> {
  return within(menu()).queryAllByRole("link");
}

function titles(): Array<string> {
  return entries().map((entry: HTMLElement): string => {
    return (
      within(entry).getByTestId("side-menu-item-title").textContent?.trim() ||
      ""
    );
  });
}

function toggle(): HTMLElement {
  return screen.getByTestId("side-menu-collapse-toggle");
}

function isCollapsed(): boolean {
  return menu().getAttribute("data-collapsed") === "true";
}

function renderCollapsed(element: ReactElement): RenderResult {
  const rendered: RenderResult = render(element);

  fireEvent.click(toggle());
  expect(isCollapsed()).toBe(true);

  return rendered;
}

function entry(name: string): HTMLElement {
  return within(menu()).getByRole("link", { name });
}

// The pointer comes onto an icon, or onto the toggle: its box hears it.
function pointAt(element: HTMLElement): void {
  fireEvent.mouseEnter(element.parentElement as HTMLElement);
}

function pointAway(element: HTMLElement): void {
  fireEvent.mouseLeave(element.parentElement as HTMLElement);
}

// Moves the focus as Tab does: a key goes down, then the focus moves.
function tabTo(element: HTMLElement): void {
  fireEvent.keyDown(document.body, { key: "Tab" });
  act(() => {
    element.focus();
  });
}

// Lets the tooltip's delay pass, then reads what is shown.
async function tooltipsShown(): Promise<Array<string>> {
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 300);
    });
  });

  return screen
    .queryAllByRole("tooltip")
    .map((tooltip: HTMLElement): string => {
      return tooltip.textContent || "";
    });
}

async function noTooltips(): Promise<void> {
  await waitFor(() => {
    expect(screen.queryAllByRole("tooltip")).toHaveLength(0);
  });
}

const foldedAway: HTMLStyleElement = document.createElement("style");

beforeAll(() => {
  foldedAway.textContent =
    ".hidden { display: none; } .invisible { visibility: hidden; }";
  document.head.appendChild(foldedAway);
});

afterAll(() => {
  foldedAway.remove();
});

beforeEach(() => {
  window.localStorage.clear();
  forgetSideMenuCollapsed();
  setViewportWidth(DESKTOP_WIDTH);
  goTo("/alerts");
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  window.localStorage.clear();
  forgetSideMenuCollapsed();
});

describe("the pages of the collapsed menu", () => {
  test("are those the open menu has in sight, in its order", () => {
    render(<SideMenu sections={ALERTS_MENU} />);

    const openTitles: Array<string> = titles();

    fireEvent.click(toggle());

    expect(openTitles).toEqual([
      "All Alerts",
      "Active Alerts",
      "All Episodes",
      "Active Episodes",
    ]);
    expect(titles()).toEqual(openTitles);
  });

  test("lead where their rows lead, each as an icon with its words for a screen reader only", () => {
    renderCollapsed(<SideMenu sections={ALERTS_MENU} />);

    expect(
      entries().map((icon: HTMLElement): string | null => {
        return icon.getAttribute("href");
      }),
    ).toEqual([
      "/alerts",
      "/alerts/unresolved",
      "/alerts/episodes",
      "/alerts/episodes/unresolved",
    ]);

    for (const icon of entries()) {
      expect(icon.querySelector("svg")).not.toBeNull();
      expect(icon.textContent).toBe(
        icon.querySelector(".sr-only")?.textContent,
      );
    }
  });

  test("have the names they have in the open menu, with their counts", () => {
    render(<SideMenu sections={ALERTS_MENU} />);

    for (const name of NAMES_IN_SIGHT) {
      expect(entry(name)).toBeInTheDocument();
    }

    fireEvent.click(toggle());

    expect(entries()).toEqual(
      NAMES_IN_SIGHT.map((name: string): HTMLElement => {
        return entry(name);
      }),
    );
  });

  test("a new tab's page still opens in one", () => {
    renderCollapsed(
      <SideMenu
        items={[
          {
            link: {
              title: "Status Page",
              to: new Route("/preview"),
              openInNewTab: true,
            },
            icon: IconProp.ExternalLink,
          },
        ]}
      />,
    );

    expect(entry("Status Page")).toHaveAttribute("target", "_blank");
  });

  test("the page's own is lit and is the current page to a screen reader", () => {
    goTo("/alerts/unresolved");
    renderCollapsed(<SideMenu sections={ALERTS_MENU} />);

    expect(entry("Active Alerts 1,517")).toHaveAttribute(
      "aria-current",
      "page",
    );
    expect(entry("Active Alerts 1,517")).toHaveClass("bg-indigo-50");
    expect(menu().querySelectorAll("[aria-current]")).toHaveLength(1);
    expect(menu().querySelectorAll(".bg-indigo-50")).toHaveLength(1);
  });

  test("a list is lit while one of its records is open", () => {
    goTo("/alerts/42");
    renderCollapsed(
      <SideMenu
        items={[
          {
            link: { title: "All Alerts", to: new Route("/alerts") },
            activeRoutes: [new Route("/alerts/42")],
            icon: IconProp.List,
          },
        ]}
      />,
    );

    expect(entry("All Alerts")).toHaveAttribute("aria-current", "true");
  });

  test("an entry's second page is an icon of its own, right after it", () => {
    goTo("/on-call/logs");
    renderCollapsed(
      <SideMenu
        items={[
          {
            link: { title: "Policies", to: new Route("/on-call") },
            icon: IconProp.Call,
            subItemLink: { title: "Logs", to: new Route("/on-call/logs") },
            subItemIcon: IconProp.Clock,
          },
        ]}
      />,
    );

    expect(titles()).toEqual(["Policies", "Logs"]);
    expect(entry("Logs")).toHaveAttribute("aria-current", "page");
    expect(entry("Policies")).not.toHaveAttribute("aria-current");
  });

  test("an entry written without an icon shows its first letter", () => {
    renderCollapsed(
      <SideMenu
        items={[{ link: { title: "Überblick", to: new Route("/overview") } }]}
      />,
    );

    const letter: HTMLElement = within(entry("Überblick")).getByText("Ü");

    expect(letter).toHaveAttribute("aria-hidden", "true");
  });

  test("hand-written sections, and entries inside components of their own, are icons too", () => {
    const EnterpriseEntry: FunctionComponent = (): ReactElement => {
      return (
        <SideMenuItem
          link={{ title: "Backups", to: new Route("/admin/backups") }}
          icon={IconProp.Archive}
        />
      );
    };

    renderCollapsed(
      <SideMenu>
        <SideMenuSection title="Basic">
          <SideMenuItem
            link={{ title: "Host", to: new Route("/admin/host") }}
            icon={IconProp.Globe}
          />
          <EnterpriseEntry />
        </SideMenuSection>
        <SideMenuSection title="Advanced">
          <SideMenuItem
            link={{ title: "Data Retention", to: new Route("/admin/data") }}
            icon={IconProp.Database}
          />
        </SideMenuSection>
      </SideMenu>,
    );

    expect(titles()).toEqual(["Host", "Backups"]);
  });
});

describe("the sections of the collapsed menu", () => {
  test("are groups with the sections' names, and have no heading to press", () => {
    render(<SideMenu sections={ALERTS_MENU} />);

    expect(within(menu()).queryAllByRole("group")).toHaveLength(0);

    fireEvent.click(toggle());

    expect(
      within(menu())
        .getAllByRole("group")
        .map((group: HTMLElement): string | null => {
          return group.getAttribute("aria-label");
        }),
    ).toEqual(["Alerts", "Episodes"]);
    expect(within(menu()).queryAllByRole("heading")).toHaveLength(0);
    // The toggle is the only button left.
    expect(within(menu()).getAllByRole("button")).toEqual([toggle()]);
  });

  test("a folded one is there while the page is one of its own", () => {
    goTo("/alerts/grouping");
    renderCollapsed(<SideMenu sections={ALERTS_MENU} />);

    expect(titles()).toEqual([
      "All Alerts",
      "Active Alerts",
      "Grouping Rules",
      "All Episodes",
      "Active Episodes",
    ]);
    expect(entry("Grouping Rules")).toHaveAttribute("aria-current", "page");
  });

  test("a folded one appears as its page opens beside the collapsed menu", () => {
    const rendered: RenderResult = renderCollapsed(
      <SideMenu sections={ALERTS_MENU} />,
    );

    expect(titles()).not.toContain("Grouping Rules");

    goTo("/alerts/grouping");
    rendered.rerender(<SideMenu sections={ALERTS_MENU} />);

    expect(entry("Grouping Rules")).toHaveAttribute("aria-current", "page");
  });

  test("what its reader folded or opened by hand is so as icons too", () => {
    render(<SideMenu sections={ALERTS_MENU} />);

    fireEvent.click(within(menu()).getByRole("button", { name: "Rules" }));
    fireEvent.click(within(menu()).getByRole("button", { name: "Episodes" }));
    fireEvent.click(toggle());

    expect(titles()).toEqual(["All Alerts", "Active Alerts", "Grouping Rules"]);
  });

  test("the sections in sight are the ones a hairline is drawn between", () => {
    renderCollapsed(<SideMenu sections={ALERTS_MENU} />);

    expect(
      Array.from(menu().querySelectorAll("[data-side-menu-icon-group]")).map(
        (group: Element): string | null => {
          return group.getAttribute("aria-label");
        },
      ),
    ).toEqual(["Alerts", "Episodes"]);
  });
});

describe("what an icon stands for", () => {
  test("shows beside it as the pointer comes onto it: its name and its whole count", async () => {
    renderCollapsed(<SideMenu sections={ALERTS_MENU} />);

    const icon: HTMLElement = entry("Active Alerts 1,517");

    pointAt(icon);
    expect(await tooltipsShown()).toEqual(["Active Alerts1,517"]);

    pointAway(icon);
    await noTooltips();
  });

  test("shows as the keyboard comes to it, and Escape puts it away", async () => {
    renderCollapsed(<SideMenu sections={ALERTS_MENU} />);

    tabTo(entry("All Episodes"));
    expect(await tooltipsShown()).toEqual(["All Episodes"]);

    fireEvent.keyDown(entry("All Episodes"), { key: "Escape" });
    await noTooltips();
    expect(entry("All Episodes")).toHaveFocus();
  });

  test("does not show for the focus a click leaves on it", async () => {
    renderCollapsed(<SideMenu sections={ALERTS_MENU} />);

    fireEvent.pointerDown(entry("All Episodes"));
    act(() => {
      entry("All Episodes").focus();
    });

    expect(await tooltipsShown()).toEqual([]);
  });

  test("is not read twice: the icon's own name says it all", async () => {
    renderCollapsed(<SideMenu sections={ALERTS_MENU} />);

    const icon: HTMLElement = entry("Active Alerts 1,517");

    tabTo(icon);
    expect(await tooltipsShown()).toHaveLength(1);
    expect(icon).not.toHaveAccessibleDescription();
    expect(icon.parentElement).not.toHaveAttribute("aria-describedby");
  });

  test("a row of the open menu, whose words are there, has no tooltip", async () => {
    render(<SideMenu sections={ALERTS_MENU} />);

    pointAt(entry("All Alerts"));
    tabTo(entry("All Episodes"));

    expect(await tooltipsShown()).toEqual([]);
  });

  test("is said in the reader's words and digits", async () => {
    const persian: i18n = createInstance();

    await persian.init({
      lng: "fa",
      fallbackLng: "en",
      resources: {
        fa: { translation: { "Active Alerts": "هشدارهای فعال" } },
      },
      interpolation: { escapeValue: false },
      keySeparator: false,
      nsSeparator: false,
    });

    const count: string = (1517).toLocaleString("fa");

    renderCollapsed(
      <I18nextProvider i18n={persian}>
        <SideMenu sections={ALERTS_MENU} />
      </I18nextProvider>,
    );

    const icon: HTMLElement = entry(`هشدارهای فعال ${count}`);

    expect(within(icon).getByTestId("side-menu-item-title")).toHaveAttribute(
      "lang",
      "fa",
    );

    pointAt(icon);
    expect(await tooltipsShown()).toEqual([`هشدارهای فعال${count}`]);
  });
});

describe("the mark on an icon", () => {
  const markOf: (props: {
    badge?: number | undefined;
    badgeType?: BadgeType | undefined;
    showAlert?: boolean | undefined;
    showWarning?: boolean | undefined;
  }) => string | null = (props: {
    badge?: number | undefined;
    badgeType?: BadgeType | undefined;
    showAlert?: boolean | undefined;
    showWarning?: boolean | undefined;
  }): string | null => {
    renderCollapsed(
      <SideMenu>
        <SideMenuItem
          link={{ title: "Monitors", to: new Route("/monitors") }}
          icon={IconProp.AltGlobe}
          {...props}
        />
      </SideMenu>,
    );

    return (
      screen
        .queryByTestId(SIDE_MENU_ICON_MARK_TEST_ID)
        ?.getAttribute("data-tone") || null
    );
  };

  test.each([
    ["a count of what broke", { badge: 3, badgeType: BadgeType.DANGER }],
    ["an entry with an alert of its own", { showAlert: true }],
  ])("%s is red", (_name: string, props: Parameters<typeof markOf>[0]) => {
    expect(markOf(props)).toBe("danger");
  });

  test.each([
    [
      "a count of what needs a look",
      { badge: 2, badgeType: BadgeType.WARNING },
    ],
    ["an entry with a warning of its own", { showWarning: true }],
  ])("%s is yellow", (_name: string, props: Parameters<typeof markOf>[0]) => {
    expect(markOf(props)).toBe("warning");
  });

  test("a count of what went well is green", () => {
    expect(markOf({ badge: 2, badgeType: BadgeType.SUCCESS })).toBe("success");
  });

  test("red comes before yellow, where an entry has both", () => {
    expect(
      markOf({ badge: 2, badgeType: BadgeType.WARNING, showAlert: true }),
    ).toBe("danger");
  });

  test.each([
    ["a count that says only how many", { badge: 342 }],
    [
      "a count in the neutral tone",
      { badge: 342, badgeType: BadgeType.NEUTRAL },
    ],
    [
      "a count of what was switched off on purpose",
      { badge: 2, badgeType: BadgeType.PAUSED },
    ],
    ["a count of nothing", { badge: 0, badgeType: BadgeType.DANGER }],
    ["no count", {}],
  ])(
    "%s has none, so that a mark means look here",
    (_name: string, props: Parameters<typeof markOf>[0]) => {
      expect(markOf(props)).toBeNull();
    },
  );

  test("is for the eye only: the count is in the entry's name", () => {
    renderCollapsed(<SideMenu sections={ALERTS_MENU} />);

    for (const mark of screen.getAllByTestId(SIDE_MENU_ICON_MARK_TEST_ID)) {
      expect(mark).toHaveAttribute("aria-hidden", "true");
    }
  });
});

describe("a live count", () => {
  test("is counted once, however often the menu is collapsed and opened, and marks its icon", async () => {
    const count: SpyInstance<typeof ModelAPI.count> = jest
      .spyOn(ModelAPI, "count")
      .mockResolvedValue(12);

    await act(async () => {
      render(COUNTED_MENU);
    });

    expect(entry("Not Operational 12")).toBeInTheDocument();

    fireEvent.click(toggle());
    expect(entry("Not Operational 12")).toBeInTheDocument();
    expect(screen.getByTestId(SIDE_MENU_ICON_MARK_TEST_ID)).toHaveAttribute(
      "data-tone",
      "danger",
    );

    fireEvent.click(toggle());
    fireEvent.click(toggle());
    expect(count).toHaveBeenCalledTimes(1);
  });
});

describe("the button that collapses the menu and opens it", () => {
  test("is one button at the foot of the menu, in both states", () => {
    render(<SideMenu sections={ALERTS_MENU} />);

    const button: HTMLElement = toggle();
    const isAfterTheEntries: () => boolean = (): boolean => {
      return entries().every((link: HTMLElement): boolean => {
        return Boolean(
          link.compareDocumentPosition(button) &
            Node.DOCUMENT_POSITION_FOLLOWING,
        );
      });
    };

    expect(button).toHaveAccessibleName("Collapse sidebar");
    expect(button).toHaveAttribute("aria-expanded", "true");
    expect(isAfterTheEntries()).toBe(true);

    tabTo(button);
    fireEvent.click(button);

    expect(toggle()).toBe(button);
    expect(button).toHaveFocus();
    expect(button).toHaveAccessibleName("Expand sidebar");
    expect(button).toHaveAttribute("aria-expanded", "false");
    expect(isAfterTheEntries()).toBe(true);

    fireEvent.click(button);

    expect(toggle()).toBe(button);
    expect(button).toHaveFocus();
    expect(isCollapsed()).toBe(false);
  });

  test("names itself in a tooltip where its words are gone", async () => {
    render(<SideMenu sections={ALERTS_MENU} />);

    pointAt(toggle());
    expect(await tooltipsShown()).toEqual([]);

    pointAway(toggle());
    fireEvent.click(toggle());
    pointAt(toggle());
    expect(await tooltipsShown()).toEqual(["Expand sidebar"]);
  });

  test("controls the entries, which stay where they are in the page", () => {
    render(<SideMenu sections={ALERTS_MENU} />);

    const controlled: HTMLElement = document.getElementById(
      toggle().getAttribute("aria-controls") || "",
    ) as HTMLElement;

    expect(controlled).toContainElement(entry("All Alerts"));

    fireEvent.click(toggle());

    expect(toggle()).toHaveAttribute("aria-controls", controlled.id);
    expect(controlled).toContainElement(entry("All Alerts"));
    expect(controlled).not.toHaveAttribute("aria-hidden");
  });
});

describe("around the entries", () => {
  const WHOLE_MENU: Partial<SideMenuProps> = {
    sections: ALERTS_MENU,
    header: <p>Which plan this is</p>,
    footer: <p>Where to get help</p>,
    filterPlaceholder: "Filter pages…",
  };

  test("the header, the footer and the filter box are the open menu's", () => {
    render(<SideMenu {...WHOLE_MENU} />);

    expect(screen.getByText("Which plan this is")).toBeInTheDocument();
    expect(screen.getByText("Where to get help")).toBeInTheDocument();
    expect(screen.getByTestId("side-menu-filter")).toBeInTheDocument();

    fireEvent.click(toggle());

    expect(screen.queryByText("Which plan this is")).not.toBeInTheDocument();
    expect(screen.queryByText("Where to get help")).not.toBeInTheDocument();
    expect(screen.queryByTestId("side-menu-filter")).not.toBeInTheDocument();
  });

  test("a filter holds no icon back, and is as it was typed when the menu opens again", () => {
    render(<SideMenu {...WHOLE_MENU} />);

    fireEvent.change(screen.getByTestId("side-menu-filter"), {
      target: { value: "grouping" },
    });
    expect(titles()).toEqual(["Grouping Rules"]);

    fireEvent.click(toggle());
    expect(titles()).toEqual([
      "All Alerts",
      "Active Alerts",
      "All Episodes",
      "Active Episodes",
    ]);

    fireEvent.click(toggle());
    expect(screen.getByTestId("side-menu-filter")).toHaveValue("grouping");
    expect(titles()).toEqual(["Grouping Rules"]);
  });
});

/*
 * Every page is drawn with its menu as it stays: one that is corrected a
 * moment later moves the whole page beside it, or under it.
 */
describe("the first frame of a page", () => {
  test("has a collapsed menu's icons: it never shows open first", () => {
    writeStoredSideMenuCollapsed("anyone", true);
    forgetSideMenuCollapsed();

    const page: HTMLElement = firstFrameOf(<SideMenu sections={ALERTS_MENU} />);

    const menu: HTMLElement = within(page).getByTestId(SIDE_MENU_TEST_ID);

    expect(menu).toHaveAttribute("data-collapsed", "true");
    expect(menu).toHaveClass("w-14");
  });

  test("has the button of a phone's menu, and no other menu, whatever was chosen on a wide screen", () => {
    setViewportWidth(PHONE_WIDTH);

    for (const collapsed of [false, true]) {
      writeStoredSideMenuCollapsed("anyone", collapsed);
      forgetSideMenuCollapsed();

      const page: HTMLElement = firstFrameOf(
        <SideMenu sections={ALERTS_MENU} />,
      );

      expect(
        within(page).getByTestId("mobile-sidemenu-toggle"),
      ).toHaveTextContent("All Alerts");
      expect(within(page).queryByTestId(SIDE_MENU_TEST_ID)).toBeNull();
      cleanup();
    }
  });
});

describe("a phone", () => {
  test("has the wide screen's menu while it is turned on its side", () => {
    setViewportWidth(PHONE_WIDTH);
    render(<SideMenu sections={ALERTS_MENU} />);
    expect(screen.queryByRole("navigation")).toBeNull();

    resizeTo(TURNED_PHONE_WIDTH);
    expect(titles()).toEqual([
      "All Alerts",
      "Active Alerts",
      "All Episodes",
      "Active Episodes",
    ]);
    expect(screen.queryByTestId("mobile-sidemenu-toggle")).toBeNull();

    resizeTo(PHONE_WIDTH);
    expect(screen.getByTestId("mobile-sidemenu-toggle")).toBeInTheDocument();
    expect(screen.queryByRole("navigation")).toBeNull();
  });

  test("is what a narrow window gets, and a wide one has its icons back", () => {
    renderCollapsed(<SideMenu sections={ALERTS_MENU} />);

    resizeTo(PHONE_WIDTH);
    expect(screen.getByTestId("mobile-sidemenu-toggle")).toBeInTheDocument();
    expect(screen.queryByRole("navigation")).toBeNull();

    resizeTo(DESKTOP_WIDTH);
    expect(isCollapsed()).toBe(true);
    expect(entry("Active Alerts 1,517")).toBeInTheDocument();
  });

  test("counts nothing until its menu is opened", async () => {
    const count: SpyInstance<typeof ModelAPI.count> = jest
      .spyOn(ModelAPI, "count")
      .mockResolvedValue(12);

    setViewportWidth(PHONE_WIDTH);
    await act(async () => {
      render(COUNTED_MENU);
    });

    expect(count).not.toHaveBeenCalled();

    await act(async () => {
      fireEvent.click(screen.getByTestId("mobile-sidemenu-toggle"));
    });

    expect(count).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("link")).toHaveAccessibleName("Not Operational 12");
  });

  test("has its own menu, in words, whatever was chosen on a wide screen", () => {
    writeStoredSideMenuCollapsed("anyone", true);
    forgetSideMenuCollapsed();
    setViewportWidth(PHONE_WIDTH);

    render(
      <SideMenu sections={ALERTS_MENU} filterPlaceholder="Filter pages…" />,
    );

    expect(
      screen.queryByTestId("side-menu-collapse-toggle"),
    ).not.toBeInTheDocument();

    fireEvent.click(screen.getByTestId("mobile-sidemenu-toggle"));

    const words: HTMLElement = screen.getByText("Active Alerts");

    expect(words.closest(".sr-only")).toBeNull();
    expect(screen.getByText("1,517")).toBeInTheDocument();
    expect(
      screen.queryByTestId(SIDE_MENU_ICON_MARK_TEST_ID),
    ).not.toBeInTheDocument();

    // Its filter filters: the wide screen's choice does not hold it back.
    fireEvent.change(screen.getByTestId("side-menu-filter"), {
      target: { value: "grouping" },
    });
    expect(screen.getByText("Grouping Rules")).toBeInTheDocument();
    expect(screen.queryByText("Active Alerts")).not.toBeInTheDocument();
  });
});
