import Navbar, {
  ComponentProps,
  HOME_NAV_BAR_ITEM_ID,
  MoreMenuItem,
  NavItem,
} from "../../../UI/Components/Navbar/NavBar";
import NavBarOfItems from "../../../UI/Components/Navbar/NavBarOfItems";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import React from "react";
import Route from "../../../Types/API/Route";
import IconProp from "../../../Types/Icon/IconProp";
import Navigation from "../../../UI/Utils/Navigation";
import { firstFrameOf } from "../../Helpers/FirstFrame";
import { Location } from "react-router-dom";

const ORIGINAL_INNER_WIDTH: number = window.innerWidth;

describe("Navbar", () => {
  // Mock Navigation location for Navigation utility
  beforeEach(() => {
    const mockLocation: Location = {
      pathname: "/",
      search: "",
      hash: "",
      state: null,
      key: "default",
    };
    Navigation.setLocation(mockLocation);
  });

  afterEach(() => {
    cleanup();
    Object.defineProperty(window, "innerWidth", {
      configurable: true,
      writable: true,
      value: ORIGINAL_INNER_WIDTH,
    });
  });
  const defaultProps: ComponentProps = {
    children: <div>Test</div>,
  };

  it("renders without crashing", () => {
    render(<Navbar {...defaultProps} />);
    expect(screen.getByText("Test")).toBeInTheDocument();
  });

  it("renders with a custom className", () => {
    const customProps: ComponentProps = {
      ...defaultProps,
      className: "custom-class",
    };
    render(<Navbar {...customProps} />);
    const container: HTMLElement = screen.getByTestId("nav-children");
    expect(container).toHaveClass("custom-class");
  });

  it("renders with a rightElement", () => {
    const rightElement: NavItem = {
      id: "test-right-element",
      title: "Right Element",
      icon: IconProp.User,
      route: new Route("/test"),
    };
    const customProps: ComponentProps = { ...defaultProps, rightElement };
    render(<Navbar {...customProps} />);
    expect(screen.getByText("Right Element")).toBeInTheDocument();
  });

  it("renders with multiple children", () => {
    const customProps: ComponentProps = {
      ...defaultProps,
      children: [<div key={1}>Child 1</div>, <div key={2}>Child 2</div>],
    };
    render(<Navbar {...customProps} />);
    expect(screen.getByText("Child 1")).toBeInTheDocument();
    expect(screen.getByText("Child 2")).toBeInTheDocument();
  });

  /*
   * A bar handed children is NavBarOfItems, which a status page draws on
   * its own, without the products menu's code: the same bar either way.
   */
  it("draws a bar handed children as NavBarOfItems draws it", () => {
    const rightElement: NavItem = {
      id: "test-right-element",
      title: "Right Element",
      icon: IconProp.User,
      route: new Route("/test"),
    };

    const barProps: Array<Pick<ComponentProps, "className" | "rightElement">> =
      [
        {},
        { className: "custom-class" },
        { className: "custom-class", rightElement },
      ];

    for (const props of barProps) {
      const viaNavbar: string = render(
        <Navbar {...props}>
          <div>Child 1</div>
        </Navbar>,
      ).container.innerHTML;
      cleanup();

      const onItsOwn: string = render(
        <NavBarOfItems {...props}>
          <div>Child 1</div>
        </NavBarOfItems>,
      ).container.innerHTML;
      cleanup();

      expect(onItsOwn).toBe(viaNavbar);
      expect(onItsOwn).toContain('aria-label="Main menu"');
      expect(onItsOwn).toContain('data-testid="nav-children"');
    }
  });

  it("uses a product's section-wide active route in the mobile selector", () => {
    const projectId: string = "10000000-0000-4000-8000-000000000001";
    const path: string = `/dashboard/${projectId}/exceptions/overview`;

    Navigation.setLocation({
      pathname: path,
      search: "",
      hash: "",
      state: null,
      key: "test",
    } as Location);
    Object.defineProperty(window, "innerWidth", {
      configurable: true,
      writable: true,
      value: 375,
    });

    const home: NavItem = {
      id: "home-nav-bar-item",
      title: "Home",
      icon: IconProp.Home,
      route: new Route(`/dashboard/${projectId}/home`),
    };
    const exceptions: MoreMenuItem = {
      title: "Exceptions",
      description: "Investigate application exceptions.",
      icon: IconProp.Bug,
      route: new Route(`/dashboard/${projectId}/exceptions/unresolved`),
      activeRoute: new Route("/dashboard/:projectId/exceptions"),
    };

    render(<Navbar items={[home]} moreMenuItems={[exceptions]} />);

    expect(screen.getByTestId("mobile-nav-toggle")).toBeInTheDocument();
    expect(screen.getByText("Exceptions")).toBeInTheDocument();
    expect(screen.queryByText("Home")).not.toBeInTheDocument();
  });

  /*
   * The Admin Dashboard's Home is /admin, the start of every Admin page's
   * address. The desktop's trail lights Home only on Home itself; the
   * phone's header matched Home by prefix, found it first, and said "Home"
   * on Users, Projects and Settings alike (#9043).
   */
  describe("an app whose Home starts every page's address, on a phone", () => {
    function renderAdminAt(pathname: string): void {
      Navigation.setLocation({
        pathname: pathname,
        search: "",
        hash: "",
        state: null,
        key: "admin",
      } as Location);
      Object.defineProperty(window, "innerWidth", {
        configurable: true,
        writable: true,
        value: 390,
      });

      const home: NavItem = {
        id: HOME_NAV_BAR_ITEM_ID,
        title: "Home",
        icon: IconProp.Home,
        route: new Route("/admin"),
        activeRoute: new Route("/admin"),
      };
      const users: MoreMenuItem = {
        title: "Users",
        description: "Manage all users across the instance.",
        icon: IconProp.User,
        route: new Route("/admin/users"),
        activeRoute: new Route("/admin/users"),
      };
      const settings: MoreMenuItem = {
        title: "Settings",
        description: "Authentication, notifications, probes and more.",
        icon: IconProp.Settings,
        route: new Route("/admin/settings/host"),
        activeRoute: new Route("/admin/settings"),
      };

      render(<Navbar items={[home]} moreMenuItems={[users, settings]} />);

      expect(screen.getByTestId("mobile-nav-toggle")).toBeInTheDocument();
    }

    it("names the page it is on: Users", () => {
      renderAdminAt("/admin/users");

      expect(screen.getByText("Users")).toBeInTheDocument();
      expect(screen.queryByText("Home")).not.toBeInTheDocument();
    });

    it("names the section a page is in: Settings, on one of its pages", () => {
      renderAdminAt("/admin/settings/authentication");

      expect(screen.getByText("Settings")).toBeInTheDocument();
      expect(screen.queryByText("Home")).not.toBeInTheDocument();
    });

    it("says Home on Home itself", () => {
      renderAdminAt("/admin");

      expect(screen.getByText("Home")).toBeInTheDocument();
      expect(screen.queryByText("Users")).not.toBeInTheDocument();
    });

    it("says Home on a page no item names, as before", () => {
      renderAdminAt("/admin/logout");

      expect(screen.getByText("Home")).toBeInTheDocument();
    });
  });

  it("uses a product's additional active routes in the mobile selector", () => {
    /*
     * Tasks owns /code-repository too (its side menu holds Code
     * Repositories). The desktop crumb already honoured that; the phone
     * header fell back to Home.
     */
    const projectId: string = "10000000-0000-4000-8000-000000000001";

    Navigation.setLocation({
      pathname: `/dashboard/${projectId}/code-repository`,
      search: "",
      hash: "",
      state: null,
      key: "test",
    } as Location);
    Object.defineProperty(window, "innerWidth", {
      configurable: true,
      writable: true,
      value: 375,
    });

    const home: NavItem = {
      id: "home-nav-bar-item",
      title: "Home",
      icon: IconProp.Home,
      route: new Route(`/dashboard/${projectId}/home`),
    };
    const tasks: MoreMenuItem = {
      title: "Tasks",
      description: "AI opens pull requests that fix your code.",
      icon: IconProp.CPUChip,
      route: new Route(`/dashboard/${projectId}/ai/agents`),
      activeRoute: new Route("/dashboard/:projectId/ai/agents"),
      additionalActiveRoutes: [
        new Route("/dashboard/:projectId/code-repository"),
      ],
    };

    render(<Navbar items={[home]} moreMenuItems={[tasks]} />);

    expect(screen.getByTestId("mobile-nav-toggle")).toBeInTheDocument();
    expect(screen.getByText("Tasks")).toBeInTheDocument();
    expect(screen.queryByText("Home")).not.toBeInTheDocument();
  });

  describe("the phone menu", () => {
    const projectId: string = "10000000-0000-4000-8000-000000000001";

    const home: NavItem = {
      id: "home-nav-bar-item",
      title: "Home",
      icon: IconProp.Home,
      route: new Route(`/dashboard/${projectId}/home`),
    };

    const settings: NavItem = {
      id: "user-settings-nav-bar-item",
      title: "User Settings",
      icon: IconProp.User,
      route: new Route(`/dashboard/${projectId}/user-settings`),
    };

    const products: Array<MoreMenuItem> = [
      {
        title: "Monitors",
        description: "Check uptime.",
        icon: IconProp.AltGlobe,
        route: new Route(`/dashboard/${projectId}/monitors`),
        category: "Essentials",
      },
      {
        title: "Logs",
        description: "Search logs.",
        icon: IconProp.Logs,
        route: new Route(`/dashboard/${projectId}/logs`),
        category: "Observability",
      },
      {
        title: "Hosts",
        description: "Watch servers.",
        icon: IconProp.Server,
        route: new Route(`/dashboard/${projectId}/hosts`),
        category: "Infrastructure",
      },
    ];

    function openPhoneMenu(props: Partial<ComponentProps>): Array<string> {
      Object.defineProperty(window, "innerWidth", {
        configurable: true,
        writable: true,
        value: 375,
      });
      Navigation.setLocation({
        pathname: `/dashboard/${projectId}/home`,
        search: "",
        hash: "",
        state: null,
        key: "test",
      } as Location);
      render(
        <Navbar
          items={[home]}
          moreMenuItems={products}
          rightElement={settings}
          {...props}
        />,
      );
      fireEvent.click(screen.getByTestId("mobile-nav-toggle"));
      return screen.getAllByRole("link").map((link: HTMLElement): string => {
        return `${link.id}:${link.textContent}`;
      });
    }

    beforeEach(() => {
      window.localStorage.clear();
    });

    function setWindowWidth(width: number): void {
      Object.defineProperty(window, "innerWidth", {
        configurable: true,
        writable: true,
        value: width,
      });
    }

    // Drawn a moment later, it would push the whole page down.
    it("has its bar in the first frame of a page", () => {
      setWindowWidth(375);

      const page: HTMLElement = firstFrameOf(
        <Navbar items={[home]} moreMenuItems={products} />,
      );

      expect(within(page).getByTestId("mobile-nav-toggle")).toBeInstanceOf(
        HTMLElement,
      );
    });

    it("comes and goes as the phone is turned, or the window made narrower", () => {
      setWindowWidth(375);
      render(<Navbar items={[home]} moreMenuItems={products} />);

      for (const [width, isPhoneBar] of [
        [812, false],
        [375, true],
        [1280, false],
      ] as Array<[number, boolean]>) {
        setWindowWidth(width);
        fireEvent(window, new Event("resize"));

        expect(screen.queryAllByTestId("mobile-nav-toggle")).toHaveLength(
          isPhoneBar ? 1 : 0,
        );
        expect(screen.queryAllByTestId("nav-children")).toHaveLength(
          isPhoneBar ? 0 : 1,
        );
      }
    });

    /*
     * The phone's toggle is an outline button with only an icon: a square
     * round it, named for a screen reader and saying whether its menu is
     * open. Bordered now, it had been a wide box with its icon off its
     * middle, and it had no name at all.
     */
    it("has a square toggle, named Navigation, that says whether its menu is open", () => {
      openPhoneMenu({});

      const toggle: HTMLElement = screen.getByTestId("mobile-nav-toggle");

      expect(toggle).toHaveAccessibleName("Navigation");
      expect(toggle).toHaveAttribute("aria-expanded", "true");
      expect(toggle).toHaveClass("p-2", "border-gray-300");
      expect(toggle).not.toHaveClass("px-3");
      expect(toggle.querySelector("svg")).not.toHaveClass("me-1");

      fireEvent.click(toggle);

      expect(screen.getByTestId("mobile-nav-toggle")).toHaveAttribute(
        "aria-expanded",
        "false",
      );
    });

    it("lists every product one after another when the menu names no categories to open on", () => {
      expect(openPhoneMenu({})).toEqual([
        "home-nav-bar-item:Home",
        "more-monitors:Monitors",
        "more-logs:Logs",
        "more-hosts:Hosts",
        "right-user-settings:User Settings",
      ]);
      expect(
        screen.queryByRole("button", { name: "Observability" }),
      ).toBeNull();
    });

    it("opens on the categories it names and folds the rest, like the desktop products menu", () => {
      expect(
        openPhoneMenu({ moreMenuCategoriesOpenByDefault: ["Essentials"] }),
      ).toEqual([
        "home-nav-bar-item:Home",
        "more-monitors:Monitors",
        "right-user-settings:User Settings",
      ]);
      expect(
        screen.getByRole("button", { name: "Essentials" }),
      ).toHaveAttribute("aria-expanded", "true");
      expect(
        screen.getByRole("button", { name: "Observability" }),
      ).toHaveAttribute("aria-expanded", "false");

      fireEvent.click(screen.getByRole("button", { name: "Infrastructure" }));

      expect(screen.getByRole("link", { name: "Hosts" })).toHaveAttribute(
        "id",
        "more-hosts",
      );
      expect(screen.getByRole("link", { name: "Home" })).toBeInTheDocument();
    });

    it("draws the categories it opens on as rows that fold like the others, and forgets their fold", () => {
      // What the menu stored when a fold of Essentials was remembered.
      window.localStorage.setItem(
        "oneuptime-navbar-product-categories",
        JSON.stringify({ Essentials: false }),
      );

      openPhoneMenu({ moreMenuCategoriesOpenByDefault: ["Essentials"] });

      const toggle: HTMLElement = screen.getByRole("button", {
        name: "Essentials",
      });
      expect(toggle).toHaveAttribute("aria-expanded", "true");
      expect(
        screen.getByRole("heading", { level: 3, name: "Essentials" }),
      ).toContainElement(toggle);
      expect(
        screen.getByRole("group", { name: "Essentials" }),
      ).toContainElement(screen.getByRole("link", { name: "Monitors" }));
      // Drawn as every other category's row is.
      const row: (name: string) => HTMLElement = (
        name: string,
      ): HTMLElement => {
        return screen
          .getByRole("button", { name })
          .closest("div.relative") as HTMLElement;
      };
      expect(row("Essentials").className).toBe(row("Observability").className);
      expect(toggle.className).toBe(
        screen.getByRole("button", { name: "Observability" }).className,
      );

      // A tap folds them, without closing the menu or remembering it.
      fireEvent.click(toggle);

      expect(toggle).toHaveAttribute("aria-expanded", "false");
      expect(screen.queryByRole("link", { name: "Monitors" })).toBeNull();
      expect(toggle).toHaveAccessibleDescription("1 product Monitors");
      expect(screen.getByRole("link", { name: "Home" })).toBeInTheDocument();
      expect(
        JSON.parse(
          window.localStorage.getItem("oneuptime-navbar-product-categories")!,
        ),
      ).toEqual({ Essentials: false });

      // Another tap opens them again.
      fireEvent.click(toggle);
      expect(
        screen.getByRole("link", { name: "Monitors" }),
      ).toBeInTheDocument();
    });

    it("draws a category's row without an icon, its products with theirs", () => {
      openPhoneMenu({ moreMenuCategoriesOpenByDefault: ["Essentials"] });

      for (const category of [
        "Essentials",
        "Observability",
        "Infrastructure",
      ]) {
        const row: HTMLElement = screen
          .getByRole("button", { name: category })
          .closest("div.relative") as HTMLElement;
        expect([category, row.querySelectorAll("svg").length]).toEqual([
          category,
          // The chevron, and nothing else.
          1,
        ]);
        expect([
          category,
          screen
            .getByRole("heading", { level: 3, name: category })
            .querySelector("svg"),
        ]).toEqual([category, null]);
      }

      expect(
        screen.getByRole("link", { name: "Monitors" }).querySelector("svg"),
      ).not.toBeNull();
      expect(
        screen.getByRole("button", { name: "Infrastructure" }),
      ).toHaveClass("text-base", "font-medium", "text-gray-900");
    });

    it("sets the categories apart from Home above them with one rule", () => {
      openPhoneMenu({ moreMenuCategoriesOpenByDefault: ["Essentials"] });

      const first: HTMLElement = screen.getByRole("group", {
        name: "Essentials",
      });

      expect(first).toHaveClass("mt-1", "border-t", "border-gray-100", "pt-2");
      expect(first).not.toHaveClass("pt-1");
      // One rule for the list, not one per row.
      for (const name of ["Observability", "Infrastructure"]) {
        const next: HTMLElement = screen.getByRole("group", { name });
        expect([name, next.classList.contains("pt-1")]).toEqual([name, true]);
        expect([name, next.classList.contains("border-t")]).toEqual([
          name,
          false,
        ]);
      }
    });

    it("draws the rule above the first category, whichever ones the menu opens on", () => {
      openPhoneMenu({ moreMenuCategoriesOpenByDefault: ["Observability"] });

      // Essentials are folded here, and still first, right after Home.
      expect(
        screen.getByRole("button", { name: "Essentials" }),
      ).toHaveAttribute("aria-expanded", "false");
      expect(
        screen.getByRole("button", { name: "Observability" }),
      ).toHaveAttribute("aria-expanded", "true");
      expect(screen.getByRole("group", { name: "Essentials" })).toHaveClass(
        "border-t",
      );
      expect(
        screen.getByRole("group", { name: "Observability" }),
      ).not.toHaveClass("border-t");
      expect(
        screen.getByRole("group", { name: "Infrastructure" }),
      ).not.toHaveClass("border-t");
    });

    it("indents an opened category's products under its row, on a guide line, the essentials' too", () => {
      openPhoneMenu({ moreMenuCategoriesOpenByDefault: ["Essentials"] });

      const toggle: HTMLElement = screen.getByRole("button", {
        name: "Infrastructure",
      });
      fireEvent.click(toggle);

      const body: HTMLElement = document.getElementById(
        toggle.getAttribute("aria-controls")!,
      )!;
      expect(body).toContainElement(
        screen.getByRole("link", { name: "Hosts" }),
      );
      expect(body).toHaveClass("ml-5", "border-l", "border-gray-100", "pl-1");

      // The essentials' products sit under their row the same way.
      const essentials: HTMLElement = document.getElementById(
        screen
          .getByRole("button", { name: "Essentials" })
          .getAttribute("aria-controls")!,
      )!;
      expect(essentials).toContainElement(
        screen.getByRole("link", { name: "Monitors" }),
      );
      expect(essentials.className).toBe(body.className);
    });
  });

  describe("the desktop products menu", () => {
    it("draws each folded category's row without an icon", () => {
      // Nothing opened or folded before, by the phone menu's tests above.
      window.localStorage.clear();
      Object.defineProperty(window, "innerWidth", {
        configurable: true,
        writable: true,
        value: 1280,
      });
      Navigation.setLocation({
        pathname: "/dashboard/home",
        search: "",
        hash: "",
        state: null,
        key: "test",
      } as Location);
      Element.prototype.scrollIntoView = (): void => {};

      render(
        <Navbar
          items={[
            {
              id: "home-nav-bar-item",
              title: "Home",
              icon: IconProp.Home,
              route: new Route("/dashboard/home"),
            },
          ]}
          moreMenuItems={[
            {
              title: "Monitors",
              description: "Check uptime.",
              icon: IconProp.AltGlobe,
              route: new Route("/dashboard/monitors"),
              category: "Essentials",
            },
            {
              title: "Hosts",
              description: "Watch servers.",
              icon: IconProp.Server,
              route: new Route("/dashboard/hosts"),
              category: "Infrastructure",
            },
          ]}
          moreMenuCategoriesOpenByDefault={["Essentials"]}
        />,
      );
      fireEvent.click(screen.getByRole("button", { name: "Products" }));

      const row: HTMLElement = screen
        .getByRole("button", { name: "Infrastructure" })
        .closest("div.relative") as HTMLElement;

      // The chevron is the row's only drawing, and the name comes first.
      expect(row.querySelectorAll("svg")).toHaveLength(1);
      expect(row.firstElementChild).toBe(
        screen.getByRole("heading", { level: 3, name: "Infrastructure" }),
      );
      // The category it opens on is a row as well, open.
      expect(
        screen.getByRole("button", { name: "Essentials" }),
      ).toHaveAttribute("aria-expanded", "true");
      expect(
        screen.getByRole("button", { name: "Infrastructure" }),
      ).toHaveAttribute("aria-expanded", "false");
    });
  });

  it("uses a product's section-wide active route in the desktop selector", () => {
    const projectId: string = "10000000-0000-4000-8000-000000000001";
    const path: string = `/dashboard/${projectId}/exceptions/overview`;

    Navigation.setLocation({
      pathname: path,
      search: "",
      hash: "",
      state: null,
      key: "test",
    } as Location);
    Object.defineProperty(window, "innerWidth", {
      configurable: true,
      writable: true,
      value: 1024,
    });

    const home: NavItem = {
      id: "home-nav-bar-item",
      title: "Home",
      icon: IconProp.Home,
      route: new Route(`/dashboard/${projectId}/home`),
    };
    const exceptions: MoreMenuItem = {
      title: "Exceptions",
      description: "Investigate application exceptions.",
      icon: IconProp.Bug,
      route: new Route(`/dashboard/${projectId}/exceptions/unresolved`),
      activeRoute: new Route("/dashboard/:projectId/exceptions"),
    };

    render(<Navbar items={[home]} moreMenuItems={[exceptions]} />);

    expect(screen.queryByTestId("mobile-nav-toggle")).not.toBeInTheDocument();
    expect(screen.getByText("Home")).toBeInTheDocument();
    expect(screen.getByText("Exceptions")).toBeInTheDocument();
    expect(screen.queryByText("Products")).not.toBeInTheDocument();
  });
});
