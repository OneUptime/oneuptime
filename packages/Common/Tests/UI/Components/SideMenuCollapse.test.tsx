import {
  afterEach,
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
  screen,
} from "@testing-library/react";
import type { SpyInstance } from "jest-mock";
import React, { FunctionComponent, ReactElement, useEffect } from "react";
import { Location } from "react-router-dom";
import ObjectID from "../../../Types/ObjectID";
import Route from "../../../Types/API/Route";
import Page from "../../../UI/Components/Page/Page";
import SideMenu, {
  SideMenuSectionProps,
} from "../../../UI/Components/SideMenu/SideMenu";
import SideMenuItem from "../../../UI/Components/SideMenu/SideMenuItem";
import SideMenuSection from "../../../UI/Components/SideMenu/SideMenuSection";
import {
  forgetSideMenuCollapsed,
  getSideMenuCollapsedPreferenceKey,
  getSideMenuCollapsedStorageKey,
} from "../../../UI/Components/SideMenu/useSideMenuCollapsed";
import Navigation from "../../../UI/Utils/Navigation";
import User from "../../../UI/Utils/User";
import UserPreferences, {
  UserPreferenceType,
} from "../../../Utils/UserPreferences";

const DESKTOP_WIDTH: number = 1280;
const PHONE_WIDTH: number = 375;

const USER_ALICE_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const USER_BOB_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);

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

const SAMPLE_SECTIONS: Array<SideMenuSectionProps> = [
  {
    title: "Basic",
    items: [
      { link: { title: "Overview", to: new Route("/monitors/1") } },
      { link: { title: "Metrics", to: new Route("/monitors/1/metrics") } },
    ],
  },
  {
    title: "Advanced",
    defaultCollapsed: true,
    items: [
      { link: { title: "Settings", to: new Route("/monitors/1/settings") } },
    ],
  },
];

describe("Collapsible desktop SideMenu (#13493)", () => {
  let getUserIdSpy: SpyInstance<typeof User.getUserId>;

  beforeEach(() => {
    window.localStorage.clear();
    forgetSideMenuCollapsed();
    setViewportWidth(DESKTOP_WIDTH);
    goTo("/monitors/1");
    getUserIdSpy = jest.spyOn(User, "getUserId").mockReturnValue(USER_ALICE_ID);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
    window.localStorage.clear();
    forgetSideMenuCollapsed();
  });

  /*
   * It was an <aside role="navigation">, a role that tag may not take
   * (#22182): some screen readers go by the tag and some by the role.
   */
  test("is one navigation by its own tag, named, open and collapsed", () => {
    render(<SideMenu sections={SAMPLE_SECTIONS} />);

    for (const collapsed of ["false", "true"]) {
      const menu: HTMLElement = screen.getByRole("navigation");

      expect(menu.tagName).toBe("NAV");
      expect(menu).not.toHaveAttribute("role");
      expect(menu).toHaveAccessibleName("Pages in this section");
      expect(menu).toHaveAttribute("data-collapsed", collapsed);

      fireEvent.click(screen.getByTestId("side-menu-collapse-toggle"));
    }
  });

  test("renders expanded by default on desktop and toggles cleanly between expanded and collapsed states", () => {
    render(<SideMenu sections={SAMPLE_SECTIONS} />);

    const menu: HTMLElement = screen.getByRole("navigation");
    const toggle: HTMLElement = screen.getByTestId("side-menu-collapse-toggle");
    const controlsId: string | null = toggle.getAttribute("aria-controls");

    expect(menu).toHaveAttribute("data-collapsed", "false");
    expect(menu.className).toContain(
      "max-md:hidden md:block w-56 lg:w-64 flex-shrink-0 mb-10",
    );
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(toggle).toHaveTextContent("Collapse sidebar");
    expect(controlsId).toBeTruthy();

    const body: HTMLElement | null = controlsId
      ? document.getElementById(controlsId)
      : null;

    expect(body).not.toBeNull();
    expect(body).not.toHaveAttribute("aria-hidden", "true");
    expect(body?.className).not.toContain("invisible");

    // Collapse the sidebar.
    fireEvent.click(toggle);

    const expandToggle: HTMLElement = screen.getByTestId(
      "side-menu-collapse-toggle",
    );

    expect(menu).toHaveAttribute("data-collapsed", "true");
    expect(menu.className).toContain(
      "max-md:hidden md:block w-14 flex-shrink-0 mb-10",
    );
    expect(expandToggle).toHaveAttribute("aria-expanded", "false");
    expect(expandToggle).toHaveAttribute("aria-label", "Expand sidebar");
    expect(expandToggle).toHaveAttribute("aria-controls", controlsId || "");
    // Its pages stay, as icons (SideMenuIconRail, #22018).
    expect(body).not.toHaveAttribute("aria-hidden", "true");
    expect(body?.className).not.toContain("invisible");

    // Expand the sidebar back.
    fireEvent.click(expandToggle);

    const collapseToggleAgain: HTMLElement = screen.getByTestId(
      "side-menu-collapse-toggle",
    );

    expect(menu).toHaveAttribute("data-collapsed", "false");
    expect(menu.className).toContain(
      "max-md:hidden md:block w-56 lg:w-64 flex-shrink-0 mb-10",
    );
    expect(collapseToggleAgain).toHaveAttribute("aria-expanded", "true");
    expect(body).not.toHaveAttribute("aria-hidden", "true");
    expect(body?.className).not.toContain("invisible");
  });

  test("keeps keyboard focus on the toggle button across collapse and expand", () => {
    render(<SideMenu sections={SAMPLE_SECTIONS} />);

    const collapseToggle: HTMLElement = screen.getByTestId(
      "side-menu-collapse-toggle",
    );

    collapseToggle.focus();
    expect(document.activeElement).toBe(collapseToggle);

    fireEvent.click(collapseToggle);

    const expandToggle: HTMLElement = screen.getByTestId(
      "side-menu-collapse-toggle",
    );

    expect(document.activeElement).toBe(expandToggle);

    fireEvent.click(expandToggle);

    const collapseToggleAgain: HTMLElement = screen.getByTestId(
      "side-menu-collapse-toggle",
    );

    expect(document.activeElement).toBe(collapseToggleAgain);
  });

  test("persists collapsed preference per person across page navigation and remount", () => {
    const firstRender: ReturnType<typeof render> = render(
      <SideMenu sections={SAMPLE_SECTIONS} />,
    );

    fireEvent.click(screen.getByTestId("side-menu-collapse-toggle"));

    const storageKey: string = getSideMenuCollapsedStorageKey(
      getSideMenuCollapsedPreferenceKey(USER_ALICE_ID.toString()),
    );

    expect(window.localStorage.getItem(storageKey)).not.toBeNull();

    firstRender.unmount();
    forgetSideMenuCollapsed();
    goTo("/monitors/1/metrics");

    render(<SideMenu sections={SAMPLE_SECTIONS} />);

    expect(screen.getByRole("navigation")).toHaveAttribute(
      "data-collapsed",
      "true",
    );
    expect(screen.getByTestId("side-menu-collapse-toggle")).toHaveAttribute(
      "aria-expanded",
      "false",
    );

    // Expanding again clears the stored key so default state leaves no extra storage behind.
    fireEvent.click(screen.getByTestId("side-menu-collapse-toggle"));
    expect(window.localStorage.getItem(storageKey)).toBeNull();
  });

  test("scopes the persisted collapse preference to the signed-in person", () => {
    const firstRender: ReturnType<typeof render> = render(
      <SideMenu sections={SAMPLE_SECTIONS} />,
    );

    fireEvent.click(screen.getByTestId("side-menu-collapse-toggle"));
    expect(screen.getByRole("navigation")).toHaveAttribute(
      "data-collapsed",
      "true",
    );
    firstRender.unmount();

    // Another person signing in on the same browser starts expanded.
    getUserIdSpy.mockReturnValue(USER_BOB_ID);
    render(<SideMenu sections={SAMPLE_SECTIONS} />);

    expect(screen.getByRole("navigation")).toHaveAttribute(
      "data-collapsed",
      "false",
    );
  });

  test("syncs across browser tabs via storage events and resets on storage clear without stealing focus", () => {
    render(
      <div>
        <button type="button" data-testid="unrelated-button">
          Unrelated
        </button>
        <SideMenu sections={SAMPLE_SECTIONS} />
      </div>,
    );

    const unrelatedButton: HTMLElement = screen.getByTestId("unrelated-button");
    unrelatedButton.focus();

    const preferenceKey: string = getSideMenuCollapsedPreferenceKey(
      USER_ALICE_ID.toString(),
    );
    const storageKey: string = getSideMenuCollapsedStorageKey(preferenceKey);

    // Another tab collapses the sidebar.
    act(() => {
      UserPreferences.saveUserPreferenceByTypeAsBoolean({
        key: preferenceKey,
        userPreferenceType: UserPreferenceType.SideMenuCollapsed,
        value: true,
      });
      window.dispatchEvent(new StorageEvent("storage", { key: storageKey }));
    });

    expect(screen.getByRole("navigation")).toHaveAttribute(
      "data-collapsed",
      "true",
    );
    expect(document.activeElement).toBe(unrelatedButton);

    // Another tab clears storage (for example, on sign-out).
    act(() => {
      window.localStorage.clear();
      window.dispatchEvent(new StorageEvent("storage", { key: null }));
    });

    expect(screen.getByRole("navigation")).toHaveAttribute(
      "data-collapsed",
      "false",
    );
    expect(document.activeElement).toBe(unrelatedButton);
  });

  test("still toggles in memory when browser storage throws", () => {
    jest
      .spyOn(UserPreferences, "getUserPreferenceByTypeAsBoolean")
      .mockImplementation(() => {
        throw new Error("SecurityError: storage blocked");
      });
    jest
      .spyOn(UserPreferences, "saveUserPreferenceByTypeAsBoolean")
      .mockImplementation(() => {
        throw new Error("SecurityError: storage blocked");
      });
    jest
      .spyOn(UserPreferences, "removeUserPreferenceByType")
      .mockImplementation(() => {
        throw new Error("SecurityError: storage blocked");
      });

    render(<SideMenu sections={SAMPLE_SECTIONS} />);

    expect(screen.getByRole("navigation")).toHaveAttribute(
      "data-collapsed",
      "false",
    );

    fireEvent.click(screen.getByTestId("side-menu-collapse-toggle"));

    expect(screen.getByRole("navigation")).toHaveAttribute(
      "data-collapsed",
      "true",
    );

    fireEvent.click(screen.getByTestId("side-menu-collapse-toggle"));

    expect(screen.getByRole("navigation")).toHaveAttribute(
      "data-collapsed",
      "false",
    );
  });

  test("keeps menu children mounted across collapse and expand so live count rows do not re-fetch", () => {
    let mountCount: number = 0;

    const LiveCountProbe: FunctionComponent = (): ReactElement => {
      useEffect(() => {
        mountCount += 1;
      }, []);

      return (
        <SideMenuItem
          link={{ title: "Overview", to: new Route("/monitors/1") }}
        />
      );
    };

    render(
      <SideMenu>
        <SideMenuSection title="Basic">
          <LiveCountProbe />
        </SideMenuSection>
      </SideMenu>,
    );

    expect(mountCount).toBe(1);

    fireEvent.click(screen.getByTestId("side-menu-collapse-toggle"));
    fireEvent.click(screen.getByTestId("side-menu-collapse-toggle"));
    fireEvent.click(screen.getByTestId("side-menu-collapse-toggle"));

    expect(mountCount).toBe(1);
  });

  test("the filter box has its row to itself, and keeps what was typed while the menu is collapsed", () => {
    render(
      <SideMenu
        sections={SAMPLE_SECTIONS}
        filterPlaceholder="Filter settings..."
      />,
    );

    const filterInput: HTMLInputElement = screen.getByTestId(
      "side-menu-filter",
    ) as HTMLInputElement;
    const toggle: HTMLElement = screen.getByTestId("side-menu-collapse-toggle");

    // The button is at the menu's foot, on every menu alike.
    expect(filterInput.parentElement?.nextElementSibling).toBeNull();
    expect(toggle).toHaveTextContent("Collapse sidebar");
    expect(toggle).toHaveAttribute("aria-expanded", "true");

    fireEvent.change(filterInput, { target: { value: "Metrics" } });
    expect(filterInput.value).toBe("Metrics");

    fireEvent.click(toggle);

    expect(screen.queryByTestId("side-menu-filter")).not.toBeInTheDocument();
    expect(toggle).toHaveAttribute("aria-label", "Expand sidebar");

    // Expanding restores the filter input with the typed query intact.
    fireEvent.click(toggle);

    const restoredInput: HTMLInputElement = screen.getByTestId(
      "side-menu-filter",
    ) as HTMLInputElement;

    expect(restoredInput.value).toBe("Metrics");
  });

  test("leaves the mobile dropdown menu untouched below the md breakpoint", () => {
    setViewportWidth(PHONE_WIDTH);

    render(<SideMenu sections={SAMPLE_SECTIONS} />);

    expect(screen.getByTestId("mobile-sidemenu-toggle")).toBeInTheDocument();
    expect(
      screen.queryByTestId("side-menu-collapse-toggle"),
    ).not.toBeInTheDocument();
  });

  test("keeps the sidebar menu as a direct sibling of the page content column when collapsed inside Page", () => {
    render(
      <Page sideMenu={<SideMenu sections={SAMPLE_SECTIONS} />}>
        <div data-testid="page-main-content">Content</div>
      </Page>,
    );

    const menu: HTMLElement = screen.getByRole("navigation");
    const content: HTMLElement = screen.getByTestId("page-main-content");

    expect(menu.parentElement).toBe(content.parentElement?.parentElement);

    fireEvent.click(screen.getByTestId("side-menu-collapse-toggle"));

    expect(menu).toHaveAttribute("data-collapsed", "true");
    expect(menu.parentElement).toBe(content.parentElement?.parentElement);
  });

  /*
   * The browser holds a page still when something above what is being read
   * grows, by the first box on the screen. The sidebar's column comes first
   * and is as tall as the page, so it was that box, and nothing beside it was
   * held (#16271). Postmortems.spec.ts sees it in a browser.
   */
  test("the sidebar's column is never what the browser holds the page by, expanded or collapsed", () => {
    render(
      <Page sideMenu={<SideMenu sections={SAMPLE_SECTIONS} />}>
        <div data-testid="page-main-content">Content</div>
      </Page>,
    );

    const menu: HTMLElement = screen.getByRole("navigation");

    expect(menu).toHaveClass("[overflow-anchor:none]");

    fireEvent.click(screen.getByTestId("side-menu-collapse-toggle"));

    expect(menu).toHaveAttribute("data-collapsed", "true");
    expect(menu).toHaveClass("[overflow-anchor:none]");
    // What is beside it can be held by.
    expect(
      screen
        .getByTestId("page-main-content")
        .closest("[class*='overflow-anchor']"),
    ).toBeNull();
  });

  test("UserPreferences boolean helpers read and write booleans reliably", () => {
    const key: string = "test-person";

    expect(
      UserPreferences.getUserPreferenceByTypeAsBoolean({
        key,
        userPreferenceType: UserPreferenceType.SideMenuCollapsed,
      }),
    ).toBeNull();

    UserPreferences.saveUserPreferenceByTypeAsBoolean({
      key,
      userPreferenceType: UserPreferenceType.SideMenuCollapsed,
      value: true,
    });

    expect(
      UserPreferences.getUserPreferenceByTypeAsBoolean({
        key,
        userPreferenceType: UserPreferenceType.SideMenuCollapsed,
      }),
    ).toBe(true);

    UserPreferences.saveUserPreferenceByTypeAsBoolean({
      key,
      userPreferenceType: UserPreferenceType.SideMenuCollapsed,
      value: false,
    });

    expect(
      UserPreferences.getUserPreferenceByTypeAsBoolean({
        key,
        userPreferenceType: UserPreferenceType.SideMenuCollapsed,
      }),
    ).toBe(false);

    UserPreferences.removeUserPreferenceByType({
      key,
      userPreferenceType: UserPreferenceType.SideMenuCollapsed,
    });

    expect(
      UserPreferences.getUserPreferenceByTypeAsBoolean({
        key,
        userPreferenceType: UserPreferenceType.SideMenuCollapsed,
      }),
    ).toBeNull();
  });
});
