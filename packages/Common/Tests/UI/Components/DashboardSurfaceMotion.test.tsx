import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import Route from "../../../Types/API/Route";
import IconProp from "../../../Types/Icon/IconProp";
import Accordion from "../../../UI/Components/Accordion/Accordion";
import Breadcrumbs from "../../../UI/Components/Breadcrumbs/Breadcrumbs";
import Button, { ButtonStyleType } from "../../../UI/Components/Button/Button";
import IconDropdownMenu from "../../../UI/Components/Header/IconDropdown/IconDropdownMenu";
import ProjectPickerMenu from "../../../UI/Components/Header/ProjectPicker/ProjectPickerMenu";
import NavBar, {
  HOME_NAV_BAR_ITEM_ID,
  MoreMenuItem,
} from "../../../UI/Components/Navbar/NavBar";
import NavBarMenuModal from "../../../UI/Components/Navbar/NavBarMenuModal";
import NewVersionNotice from "../../../UI/Components/NewVersion/NewVersionNotice";
import Page from "../../../UI/Components/Page/Page";
import { Tab } from "../../../UI/Components/Tabs/Tab";
import Tabs, {
  resetClaimedTabUrlParams,
} from "../../../UI/Components/Tabs/Tabs";
import ViewSwitch from "../../../UI/Components/ViewSwitch/ViewSwitch";
import NewVersion, {
  NewVersionAudience,
} from "../../../UI/Utils/NewVersion/NewVersion";
import { FetchFunction } from "../../../UI/Utils/NewVersion/ServerBuildCheck";
import Navigation from "../../../UI/Utils/Navigation";

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: <T,>(value: T): T => {
          return value;
        },
      };
    },
  };
});

const SAMPLE_PRODUCTS: Array<MoreMenuItem> = [
  {
    title: "Monitors",
    description: "Check endpoints",
    route: new Route("/dashboard/monitors"),
    icon: IconProp.AltGlobe,
    category: "Essentials",
  },
  {
    title: "Logs",
    description: "Inspect logs",
    route: new Route("/dashboard/logs"),
    icon: IconProp.Logs,
    category: "Observability",
  },
];

beforeAll(() => {
  Element.prototype.scrollIntoView = (): void => {};
});

beforeEach(() => {
  resetClaimedTabUrlParams();
  window.history.replaceState(null, "", "/");
  Navigation.setLocation({
    pathname: "/dashboard/home",
    search: "",
    hash: "",
    state: null,
    key: "test",
  });
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  NewVersion.reset();
});

describe("NavBarMenuModal entrance and containing-block invariant", () => {
  test("starts in its initial state, enters on the next frame, and leaves no transform behind", () => {
    let queuedFrame: FrameRequestCallback | null = null;
    jest
      .spyOn(window, "requestAnimationFrame")
      .mockImplementation((callback: FrameRequestCallback): number => {
        queuedFrame = callback;
        return 1;
      });
    jest.spyOn(window, "cancelAnimationFrame").mockImplementation(() => {});

    render(
      <NavBarMenuModal
        items={SAMPLE_PRODUCTS}
        categoriesOpenByDefault={["Essentials"]}
        onClose={() => {}}
      />,
    );

    const backdrop: HTMLElement = screen.getByTestId("navbar-menu-backdrop");
    const panel: HTMLElement = screen.getByTestId("navbar-menu-panel");

    expect(backdrop).toHaveClass(
      "opacity-0",
      "transition-opacity",
      "duration-150",
      "motion-reduce:transition-none",
    );
    expect(panel).toHaveClass(
      "opacity-0",
      "translate-y-1.5",
      "scale-[0.985]",
      "motion-reduce:transition-none",
    );

    act(() => {
      queuedFrame?.(16);
    });

    expect(backdrop).toHaveClass("opacity-100");
    expect(panel).toHaveClass("opacity-100");
    // No lingering transform once settled so position:fixed descendants anchor to viewport.
    expect(panel.className).not.toMatch(/(^|\s)(sm:)?(scale|translate)-/);
  });

  test("settles via the 80ms fallback timer when animation frames do not run", () => {
    jest.useFakeTimers();
    jest
      .spyOn(window, "requestAnimationFrame")
      .mockImplementation((): number => {
        return 1;
      });
    jest.spyOn(window, "cancelAnimationFrame").mockImplementation(() => {});

    render(
      <NavBarMenuModal
        items={SAMPLE_PRODUCTS}
        categoriesOpenByDefault={["Essentials"]}
        onClose={() => {}}
      />,
    );

    expect(screen.getByTestId("navbar-menu-panel")).toHaveClass("opacity-0");

    act(() => {
      jest.advanceTimersByTime(80);
    });

    expect(screen.getByTestId("navbar-menu-panel")).toHaveClass("opacity-100");
  });

  test("expanded category bodies carry ou-animate-panel-in", () => {
    render(
      <NavBarMenuModal
        items={SAMPLE_PRODUCTS}
        categoriesOpenByDefault={["Essentials"]}
        onClose={() => {}}
      />,
    );

    const button: HTMLElement = screen.getByRole("button", {
      name: "Observability",
    });
    fireEvent.click(button);

    const bodyId: string | null = button.getAttribute("aria-controls");
    expect(bodyId).not.toBeNull();
    expect(document.getElementById(bodyId!)).toHaveClass("ou-animate-panel-in");
  });
});

describe("Header dropdowns and NavBar transitions", () => {
  test("IconDropdownMenu uses ou-animate-menu-in with no dead animate-in or lingering scale-100", () => {
    render(
      <IconDropdownMenu>
        <div role="menuitem">Profile</div>
      </IconDropdownMenu>,
    );

    const menu: HTMLElement = screen.getByRole("menu");
    expect(menu).toHaveClass("ou-animate-menu-in");
    expect(menu.className).not.toContain("animate-in");
    expect(menu.className).not.toContain("scale-100");
  });

  test("ProjectPickerMenu uses ou-animate-menu-in", () => {
    render(
      <ProjectPickerMenu
        onFilter={() => {}}
        searchInputId="picker-search"
        listboxId="picker-list"
      >
        <li role="option">Acme</li>
      </ProjectPickerMenu>,
    );

    expect(screen.getByTestId("project-picker-menu")).toHaveClass(
      "origin-top",
      "ou-animate-menu-in",
    );
  });

  test("NavBar keeps Products trigger icon crisp without scale-110 and animates mobile dropdown cleanly", () => {
    const originalWidth: number = window.innerWidth;

    try {
      Object.defineProperty(window, "innerWidth", {
        configurable: true,
        writable: true,
        value: 1280,
      });

      render(
        <MemoryRouter>
          <NavBar
            items={[
              {
                id: HOME_NAV_BAR_ITEM_ID,
                title: "Home",
                icon: IconProp.Home,
                route: new Route("/dashboard/home"),
                exact: true,
              },
            ]}
            moreMenuItems={SAMPLE_PRODUCTS}
          />
        </MemoryRouter>,
      );

      const productsButton: HTMLElement = screen.getByRole("button", {
        name: /Products/i,
      });
      const svgs: NodeListOf<SVGElement> =
        productsButton.querySelectorAll("svg");
      expect(svgs.length).toBeGreaterThanOrEqual(2);
      svgs.forEach((svg: SVGElement) => {
        expect(svg.getAttribute("class") || "").not.toContain("scale-110");
      });
      expect(svgs[1]!.getAttribute("class") || "").toContain(
        "motion-reduce:transition-none",
      );

      act(() => {
        Object.defineProperty(window, "innerWidth", {
          configurable: true,
          writable: true,
          value: 375,
        });
        window.dispatchEvent(new Event("resize"));
      });

      fireEvent.click(screen.getByTestId("mobile-nav-toggle"));

      const mobileWrapper: HTMLElement | null =
        screen.getByTestId("mobile-nav-menu").parentElement;
      expect(mobileWrapper).toHaveClass("ou-animate-menu-in");
    } finally {
      Object.defineProperty(window, "innerWidth", {
        configurable: true,
        writable: true,
        value: originalWidth,
      });
    }
  });
});

describe("Tabs, Accordion, Page, ViewSwitch, Breadcrumbs, Button, and NewVersionNotice motion", () => {
  test("Tabs omits panel entrance on initial mount and plays ou-animate-panel-in on tab switches", () => {
    const tabs: Array<Tab> = [
      { name: "Overview", children: <div>Overview body</div> },
      { name: "Settings", children: <div>Settings body</div> },
    ];

    render(<Tabs label="Section" tabs={tabs} onTabChange={() => {}} />);

    expect(screen.getByRole("tabpanel")).not.toHaveClass("ou-animate-panel-in");

    fireEvent.click(screen.getByRole("tab", { name: "Settings" }));

    expect(screen.getByRole("tabpanel")).toHaveClass("ou-animate-panel-in");
  });

  test("Tabs with keepPanelsMounted also animates the newly selected panel on switch", () => {
    const tabs: Array<Tab> = [
      { name: "First", children: <div>First body</div> },
      { name: "Second", children: <div>Second body</div> },
    ];

    render(
      <Tabs
        label="Mounted"
        tabs={tabs}
        keepPanelsMounted={true}
        onTabChange={() => {}}
      />,
    );

    expect(screen.getByRole("tabpanel")).not.toHaveClass("ou-animate-panel-in");

    fireEvent.click(screen.getByRole("tab", { name: "Second" }));

    expect(screen.getByRole("tabpanel")).toHaveClass("ou-animate-panel-in");
  });

  test("Accordion animates its expanded body with ou-animate-panel-in and respects reduced motion on its chevron", () => {
    render(
      <Accordion title="Advanced options">
        <div>Inner details</div>
      </Accordion>,
    );

    const toggle: HTMLElement = screen.getByRole("button", {
      name: "Advanced options",
    });
    const chevron: SVGElement | null = toggle.querySelector("svg");
    expect(chevron?.getAttribute("class") || "").toContain(
      "motion-reduce:transition-none",
    );

    fireEvent.click(toggle);

    const contentId: string | null = toggle.getAttribute("aria-controls");
    expect(document.getElementById(contentId!)).toHaveClass(
      "ou-animate-panel-in",
    );
  });

  test("Page applies opacity-only ou-animate-fade-in to loaded side-menu content", () => {
    render(
      <Page sideMenu={<nav>Menu</nav>} isLoading={false}>
        <div data-testid="page-child">Content</div>
      </Page>,
    );

    expect(screen.getByTestId("page-child").parentElement).toHaveClass(
      "ou-animate-fade-in",
    );
  });

  test("Button enables subtle tactile press cue only on enabled boxed styles", () => {
    render(
      <>
        <Button
          dataTestId="btn-primary"
          title="Save"
          buttonStyle={ButtonStyleType.PRIMARY}
        />
        <Button
          dataTestId="btn-disabled"
          title="Disabled"
          buttonStyle={ButtonStyleType.PRIMARY}
          disabled={true}
        />
        <Button
          dataTestId="btn-loading"
          title="Saving"
          buttonStyle={ButtonStyleType.NORMAL}
          isLoading={true}
        />
        <Button
          dataTestId="btn-link"
          title="Learn more"
          buttonStyle={ButtonStyleType.LINK}
        />
        <Button
          dataTestId="btn-icon"
          icon={IconProp.Close}
          buttonStyle={ButtonStyleType.ICON}
        />
      </>,
    );

    expect(screen.getByTestId("btn-primary")).toHaveClass("ou-pressable");
    expect(screen.getByTestId("btn-disabled")).not.toHaveClass("ou-pressable");
    expect(screen.getByTestId("btn-loading")).not.toHaveClass("ou-pressable");
    expect(screen.getByTestId("btn-link")).not.toHaveClass("ou-pressable");
    expect(screen.getByTestId("btn-icon")).not.toHaveClass("ou-pressable");
  });

  test("ViewSwitch and Breadcrumbs carry consistent 150ms ease-out transitions", () => {
    render(
      <MemoryRouter>
        <ViewSwitch
          options={[
            { value: "list", label: "List" },
            { value: "calendar", label: "Calendar" },
          ]}
          value="list"
          onChange={() => {}}
          ariaLabel="View mode"
          dataTestId="view-switch"
        />
        <Breadcrumbs
          links={[
            { title: "Project", to: new Route("/dashboard") },
            { title: "Monitors", to: new Route("/dashboard/monitors") },
          ]}
        />
      </MemoryRouter>,
    );

    expect(screen.getByTestId("view-switch-list")).toHaveClass(
      "duration-150",
      "ease-out",
      "motion-reduce:transition-none",
    );
    expect(screen.getByRole("link", { name: "Monitors" })).toHaveClass(
      "transition-colors",
      "duration-150",
      "ease-out",
    );
  });

  test("NewVersionNotice enters with ou-animate-toast-in", async () => {
    const fetchFunction: FetchFunction = (): Promise<Response> => {
      return Promise.resolve({
        status: 200,
        ok: true,
        text: (): Promise<string> => {
          return Promise.resolve(JSON.stringify({ buildId: "14.0.99-next" }));
        },
      } as unknown as Response);
    };

    NewVersion.start({
      audience: NewVersionAudience.Members,
      runningBuild: {
        buildId: "14.0.98-prev",
        manifestUrl: "/dashboard/dist/build.json",
      },
      fetchFunction: fetchFunction,
      firstCheckDelayInMs: 24 * 60 * 60 * 1000,
    });

    render(<NewVersionNotice />);

    await act(async () => {
      await NewVersion.checkNow({ force: true });
    });

    const notice: HTMLElement = screen.getByTestId("new-version-notice");
    expect(notice.firstElementChild).toHaveClass("ou-animate-toast-in");
  });
});
