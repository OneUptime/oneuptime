// Libraries
import { BadgeType } from "../../../UI/Components/Badge/Badge";
// Components
import SideMenuItem, {
  ComponentProps,
} from "../../../UI/Components/SideMenu/SideMenuItem";
import * as Navigation from "../../../UI/Utils/Navigation";
import {
  describe,
  expect,
  it,
  afterEach,
  beforeEach,
  jest,
} from "@jest/globals";
import "@testing-library/jest-dom";
import { fireEvent, render, screen } from "@testing-library/react";
// Types
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import IconProp from "../../../Types/Icon/IconProp";
import React from "react";
import getJestMockFunction from "../../../Tests/MockType";
import { SIDE_MENU_ITEM_TITLE_TEST_ID } from "../../../UI/Components/SideMenu/SideMenuEntryState";

/*
 * The active-row treatment, pinned here because it is the only thing that
 * tells a user which page they are on. A flat indigo ground plus semibold
 * text replaced the earlier gradient-and-shadow: the shadow read as a raised
 * card inside a card, and the gradient's second stop was invisible at the
 * width the menu actually renders at.
 */
const highlightClassList: string = "bg-indigo-50 text-indigo-700 font-semibold";

const subItemHighlightClassList: string = "bg-indigo-50 text-indigo-700";

jest.mock("../../../UI/Utils/Navigation.ts", () => {
  return {
    isOnThisPage: jest.fn().mockReturnValue(false),
    navigate: jest.fn(),
  };
});

describe("Side Menu Item", () => {
  afterEach(() => {
    jest.clearAllMocks();
  });

  const defaultProps: ComponentProps = {
    link: {
      title: "Home",
      to: new Route("/home"),
    },
  };

  it("Should render the main link with given title", () => {
    render(<SideMenuItem {...defaultProps} />);

    const mainLink: HTMLAnchorElement | null = screen
      .getByText(defaultProps.link.title)
      .closest("a");
    expect(mainLink).toBeInTheDocument();
  });

  it("Should call navigate function when clicked", () => {
    render(<SideMenuItem {...defaultProps} />);

    const mainLink: HTMLAnchorElement = screen
      .getByText(defaultProps.link.title)
      .closest("a") as HTMLAnchorElement;

    fireEvent.click(mainLink);

    expect(Navigation.default.navigate).toHaveBeenCalledTimes(1);
  });

  it("Should render icon if provided", () => {
    const { container } = render(
      <SideMenuItem {...defaultProps} icon={IconProp.Home} />,
    );

    // The icon renders an inline <svg> (no invalid role="icon"; WCAG 4.1.2).
    expect(container.querySelector("svg")).not.toBeNull();
  });

  it("Should render the sub item link with given title and Icon", () => {
    const subLink: {
      title: string;
      to: Route;
    } = {
      title: "Sub Page",
      to: new Route("/sub-page"),
    };
    const { container } = render(
      <SideMenuItem
        {...defaultProps}
        subItemLink={subLink}
        icon={IconProp.Home}
        subItemIcon={IconProp.ExternalLink}
      />,
    );

    const subLinkElement: HTMLAnchorElement | null = screen
      .getByText(subLink.title)
      .closest("a");

    expect(subLinkElement).toBeInTheDocument();
    // Main and sub-item icons each render an inline <svg> (no role="icon").
    expect(container.querySelectorAll("svg")).toHaveLength(2);
  });

  it("Should render link badge if provided", () => {
    const badgeCount: number = 2;
    render(
      <SideMenuItem
        {...defaultProps}
        badge={badgeCount}
        badgeType={BadgeType.SUCCESS}
      />,
    );

    expect(screen.getByText(badgeCount)).toBeInTheDocument();
  });

  it("Should show alert", () => {
    const { container } = render(
      <SideMenuItem {...defaultProps} showAlert={true} />,
    );

    // The alert icon renders an inline <svg> (no role="icon"; WCAG 4.1.2).
    expect(container.querySelector("svg")).not.toBeNull();
  });

  it("Should show warning", () => {
    const { container } = render(
      <SideMenuItem {...defaultProps} showWarning={true} />,
    );

    // The warning icon renders an inline <svg> (no role="icon"; WCAG 4.1.2).
    expect(container.querySelector("svg")).not.toBeNull();
  });

  it("Should highlights the main link when on the same page", () => {
    (Navigation.default.isOnThisPage as jest.Mock).mockReturnValue(true);
    render(<SideMenuItem {...defaultProps} />);

    const mainLink: HTMLAnchorElement | null = screen
      .getByText(defaultProps.link.title)
      .closest("a");
    expect(mainLink).toHaveClass(highlightClassList);
  });

  it("Should use activeRoute for highlighting without changing the link target", () => {
    const linkTarget: Route = new Route("/network/map?site=");
    const activeRoute: Route = new Route("/network/map");

    Navigation.default.isOnThisPage = getJestMockFunction().mockImplementation(
      (route: Route): boolean => {
        return route === activeRoute;
      },
    );

    render(
      <SideMenuItem
        link={{ title: "Network Map", to: linkTarget }}
        activeRoute={activeRoute}
      />,
    );

    const mainLink: HTMLAnchorElement = screen
      .getByText("Network Map")
      .closest("a") as HTMLAnchorElement;

    expect(Navigation.default.isOnThisPage).toHaveBeenCalledWith(activeRoute);
    expect(mainLink).toHaveClass(highlightClassList);
    expect(mainLink).toHaveAttribute("href", linkTarget.toString());

    fireEvent.click(mainLink);

    expect(Navigation.default.navigate).toHaveBeenCalledWith(linkTarget);
  });

  it("Should highlights sub item link when on the same page", () => {
    const subLink: {
      title: string;
      to: Route;
    } = {
      title: "Sub Page",
      to: new Route("/sub-page"),
    };
    Navigation.default.isOnThisPage = getJestMockFunction().mockImplementation(
      (to: Route) => {
        return to === subLink.to;
      },
    );
    render(
      <SideMenuItem
        {...defaultProps}
        subItemLink={subLink}
        icon={IconProp.Home}
        subItemIcon={IconProp.ExternalLink}
      />,
    );

    const subLinkElement: HTMLAnchorElement | null = screen
      .getByText(subLink.title)
      .closest("a");
    expect(subLinkElement).toHaveClass(subItemHighlightClassList);
  });

  /*
   * The redesigned row: a bare icon, a truncating title span, and indicators
   * that carry no text. Each of the three is depended on somewhere outside
   * this component, so a well-meaning restyle breaks a suite that says nothing
   * about side menus.
   */
  describe("Redesigned row layout", () => {
    type SetActivePageFunction = (activeRoute: Route | URL | null) => void;

    /*
     * Every test below states the active page for itself instead of inheriting
     * whatever mock the previous test left on the module -- jest.clearAllMocks
     * clears calls, not implementations, so an inherited mockReturnValue(true)
     * would quietly turn a "this row is not highlighted" assertion into a test
     * of nothing.
     */
    const setActivePage: SetActivePageFunction = (
      activeRoute: Route | URL | null,
    ): void => {
      Navigation.default.isOnThisPage =
        getJestMockFunction().mockImplementation((to: Route | URL): boolean => {
          return activeRoute !== null && to === activeRoute;
        });
    };

    const longLink: {
      title: string;
      to: Route;
    } = {
      title: "Scheduled Maintenance",
      to: new Route("/scheduled-maintenance"),
    };

    /*
     * The title's own element is a read interface: SideMenuHarness.linksIn()
     * and the browser suites take a row's title from it (its test id) and
     * fall back to the anchor's whole textContent when it is missing -- so
     * losing it does not fail here, it makes the product menu suites expect
     * "Scheduled Maintenance" and read "Scheduled Maintenance12".
     */
    it("Should keep the title in its own element, by its test id, with the badge digits outside it", () => {
      setActivePage(null);

      const badgeCount: number = 12;
      render(
        <SideMenuItem
          link={longLink}
          icon={IconProp.Home}
          badge={badgeCount}
          badgeType={BadgeType.DANGER}
        />,
      );

      const mainLink: HTMLAnchorElement = screen
        .getByText(longLink.title)
        .closest("a") as HTMLAnchorElement;

      const titleSpan: HTMLElement | null = mainLink.querySelector(
        `[data-testid="${SIDE_MENU_ITEM_TITLE_TEST_ID}"]`,
      );

      expect(titleSpan).not.toBeNull();
      expect(titleSpan?.textContent).toBe(longLink.title);
      expect(titleSpan?.textContent).not.toContain(String(badgeCount));

      // The badge is inside the same anchor, which is why the span is needed.
      expect(mainLink.textContent).toContain(String(badgeCount));
      expect(mainLink.textContent).not.toBe(longLink.title);
    });

    /*
     * The icon is drawn bare. A filled chip around it cost ~28px of a 208px
     * menu, and that is the width the long titles above were losing to the
     * ellipsis -- so a chip coming back is a layout regression, not a taste
     * question.
     */
    it("Should render the icon without a filled chip behind it", () => {
      setActivePage(null);

      const { container } = render(
        <SideMenuItem {...defaultProps} icon={IconProp.Home} />,
      );

      const mainLink: HTMLAnchorElement = container.querySelector(
        "a",
      ) as HTMLAnchorElement;

      expect(mainLink.querySelector("svg")).not.toBeNull();
      expect(mainLink.querySelector(".bg-gray-100")).toBeNull();
      expect(mainLink.querySelector(".bg-indigo-100")).toBeNull();
    });

    // The active row is where a tinted chip is most tempting, and costs the same width.
    it("Should render the active row's icon without a filled chip either", () => {
      setActivePage(defaultProps.link.to);

      const { container } = render(
        <SideMenuItem {...defaultProps} icon={IconProp.Home} />,
      );

      const mainLink: HTMLAnchorElement = container.querySelector(
        "a",
      ) as HTMLAnchorElement;

      expect(mainLink).toHaveClass(highlightClassList);
      expect(mainLink.querySelector(".bg-indigo-100")).toBeNull();
      expect(mainLink.querySelector(".bg-gray-100")).toBeNull();
    });

    /*
     * The other half of the highlight assertion above. Without this, a row that
     * painted itself active unconditionally would still pass the positive test
     * -- and the menu would tell the user they are on every page at once.
     */
    it("Should not highlight the main link when on a different page", () => {
      setActivePage(null);

      render(<SideMenuItem {...defaultProps} />);

      const mainLink: HTMLAnchorElement | null = screen
        .getByText(defaultProps.link.title)
        .closest("a");

      expect(mainLink).not.toHaveClass("bg-indigo-50");
      expect(mainLink).not.toHaveClass("text-indigo-700");
      expect(mainLink).not.toHaveClass("font-semibold");
      expect(mainLink).toHaveClass("text-gray-600");
    });

    /*
     * A sub-item is a different page from its parent. Highlighting both would
     * leave two rows claiming to be the current page, which is precisely the
     * question the highlight exists to answer.
     */
    it("Should leave the main link unhighlighted when only the sub item is active", () => {
      const subLink: {
        title: string;
        to: Route;
      } = {
        title: "Sub Page",
        to: new Route("/sub-page"),
      };

      setActivePage(subLink.to);

      render(<SideMenuItem {...defaultProps} subItemLink={subLink} />);

      const mainLink: HTMLAnchorElement | null = screen
        .getByText(defaultProps.link.title)
        .closest("a");
      const subLinkElement: HTMLAnchorElement | null = screen
        .getByText(subLink.title)
        .closest("a");

      expect(subLinkElement).toHaveClass(subItemHighlightClassList);
      expect(mainLink).not.toBe(subLinkElement);
      expect(mainLink).not.toHaveClass("bg-indigo-50");
      expect(mainLink).not.toHaveClass("text-indigo-700");
    });

    /*
     * "Something is wrong here" and "something needs attention here" are
     * different messages, and colour alone is not enough to tell them apart --
     * the two indicators have to be different glyphs as well.
     */
    it("Should render alert and warning as distinguishable indicators", () => {
      setActivePage(null);

      const withAlert: HTMLElement = render(
        <SideMenuItem {...defaultProps} showAlert={true} />,
      ).container;
      const withWarning: HTMLElement = render(
        <SideMenuItem {...defaultProps} showWarning={true} />,
      ).container;

      const alertIcon: SVGElement | null =
        withAlert.querySelector("svg.text-red-500");
      const warningIcon: SVGElement | null =
        withWarning.querySelector("svg.text-amber-500");

      expect(alertIcon).not.toBeNull();
      expect(warningIcon).not.toBeNull();
      expect(withAlert.querySelector("svg.text-amber-500")).toBeNull();
      expect(withWarning.querySelector("svg.text-red-500")).toBeNull();
      expect(alertIcon?.innerHTML).not.toBe(warningIcon?.innerHTML);
    });

    /*
     * Neither indicator may put TEXT inside the anchor.
     * Common/Tests/App/Dashboard/AdminUserOnCallPages.test.tsx reads
     * anchor.textContent as the row's title, so a screen-reader label rendered
     * as visible text here ("Alert", "!") fails that unrelated suite instead of
     * this one.
     */
    it("Should add no text to the anchor for the alert and warning indicators", () => {
      setActivePage(null);

      const { container } = render(
        <SideMenuItem
          {...defaultProps}
          icon={IconProp.Home}
          showAlert={true}
          showWarning={true}
        />,
      );

      const mainLink: HTMLAnchorElement = container.querySelector(
        "a",
      ) as HTMLAnchorElement;

      expect(mainLink.textContent?.trim()).toBe(defaultProps.link.title);
      // Row icon plus both indicators, all drawn as inline <svg>.
      expect(mainLink.querySelectorAll("svg")).toHaveLength(3);
    });
  });

  /*
   * A title is drawn whole, on a second line when it needs one. It used to
   * be cut to one line with an ellipsis, which cut the words that say what a
   * page is: French "Règles de taux de consommation" (Burn Rate Rules) read
   * "Règles de taux de con…", German "Benachrichtigungsprotokolle" lost its
   * end, and a tablet's menu cut English "Import from another tool". A
   * tooltip on hover showed the rest, which a phone or a tablet never sees.
   * jsdom lays nothing out, so these pin the classes that let a title wrap
   * and keep the icon, the rail and the badge level with its first line;
   * the browser suite (SideMenuLongTitles) measures it.
   */
  describe("A long title", () => {
    const LONG_TITLE: string = "Règles de taux de consommation";
    const LONG_WORD: string = "Benachrichtigungsprotokolle";

    type TitleOfFunction = (title: string) => HTMLElement;

    // The element the title is drawn in.
    const titleOf: TitleOfFunction = (title: string): HTMLElement => {
      const span: HTMLElement = screen.getByText(title);

      expect(span).toHaveAttribute("data-testid", SIDE_MENU_ITEM_TITLE_TEST_ID);

      return span;
    };

    const classesOf: (element: Element) => Array<string> = (
      element: Element,
    ): Array<string> => {
      // getAttribute: an <svg>'s className is not a string.
      return (element.getAttribute("class") || "").split(/\s+/).filter(Boolean);
    };

    // Each test says which page is open; none inherits the last one's.
    beforeEach(() => {
      Navigation.default.isOnThisPage =
        getJestMockFunction().mockReturnValue(false);
    });

    it("wraps onto another line instead of ending in an ellipsis", () => {
      render(
        <SideMenuItem
          link={{ title: LONG_TITLE, to: new Route("/slo/burn-rate-rules") }}
          icon={IconProp.Fire}
        />,
      );
      const title: HTMLElement = titleOf(LONG_TITLE);

      // It may shrink below its words' width, and then it wraps.
      expect(title).toHaveClass("min-w-0", "break-words");
      for (const cut of ["truncate", "whitespace-nowrap", "text-ellipsis"]) {
        expect(classesOf(title)).not.toContain(cut);
        expect(classesOf(title.closest("a")!)).not.toContain(cut);
      }
      expect(title.textContent).toBe(LONG_TITLE);
    });

    // A German compound longer than the whole line breaks at its edge.
    it("breaks a word longer than the line at the line's edge, not past the menu", () => {
      render(
        <SideMenuItem
          link={{ title: LONG_WORD, to: new Route("/notification-logs") }}
        />,
      );

      expect(titleOf(LONG_WORD)).toHaveClass("break-words");
    });

    /*
     * Nothing is cut short any more, so nothing is shown again on hover:
     * a tooltip would only repeat what the row already says.
     */
    it("gets no hover text, cut short or not", () => {
      render(
        <SideMenuItem
          link={{ title: LONG_TITLE, to: new Route("/slo/burn-rate-rules") }}
          badge={12}
          badgeType={BadgeType.DANGER}
        />,
      );
      const title: HTMLElement = titleOf(LONG_TITLE);

      Object.defineProperty(title, "scrollWidth", {
        configurable: true,
        value: 260,
      });
      Object.defineProperty(title, "clientWidth", {
        configurable: true,
        value: 150,
      });
      fireEvent.mouseEnter(title);

      expect(title).not.toHaveAttribute("title");
      expect(title.closest("a")).not.toHaveAttribute("title");
    });

    /*
     * A row of two lines keeps its icon, rail and badge with the first line,
     * so a row of one line is drawn exactly as before: the icon is nudged to
     * the middle of the 20px line, the badge sits in a box one line tall.
     */
    it("keeps the icon and the badge level with the title's first line", () => {
      render(
        <SideMenuItem
          link={{ title: LONG_TITLE, to: new Route("/slo/burn-rate-rules") }}
          icon={IconProp.Fire}
          badge={3}
          badgeType={BadgeType.DANGER}
        />,
      );
      const anchor: HTMLAnchorElement = titleOf(LONG_TITLE).closest("a")!;
      const content: HTMLElement = screen.getByTestId("side-menu-item-content");
      const icon: Element = content.querySelector("svg")!;
      const badgeBox: HTMLElement = screen.getByText("3").closest("div")!;

      expect(anchor).toHaveClass("items-start");
      expect(classesOf(anchor)).not.toContain("items-center");
      expect(content).toHaveClass("items-start", "min-w-0");
      expect(classesOf(icon)).toEqual(
        expect.arrayContaining(["mt-0.5", "h-4", "w-4", "flex-shrink-0"]),
      );
      expect(badgeBox).toHaveClass("h-5", "items-center", "flex-shrink-0");
    });

    // The rail beside the lit row runs the height of its title.
    it("draws the rail down the whole title of the lit row, and none on another row", () => {
      const to: Route = new Route("/slo/burn-rate-rules");
      Navigation.default.isOnThisPage =
        getJestMockFunction().mockImplementation((route: Route): boolean => {
          return route === to;
        });

      const { container } = render(
        <SideMenuItem link={{ title: LONG_TITLE, to }} icon={IconProp.Fire} />,
      );
      const rail: Element = container.querySelector("a > div.absolute")!;

      expect(classesOf(rail)).toEqual(
        expect.arrayContaining(["top-2", "bottom-2", "bg-indigo-600"]),
      );
      expect(classesOf(rail)).not.toContain("h-4");

      Navigation.default.isOnThisPage =
        getJestMockFunction().mockReturnValue(false);
      const { container: other } = render(
        <SideMenuItem
          link={{ title: "Monitors", to: new Route("/slo/monitors") }}
        />,
      );
      const idleRail: Element = other.querySelector("a > div.absolute")!;

      expect(classesOf(idleRail)).toEqual(
        expect.arrayContaining(["top-1/2", "bottom-1/2", "bg-transparent"]),
      );
    });

    it("wraps a sub item's title as well, under its own test id", () => {
      render(
        <SideMenuItem
          {...defaultProps}
          subItemLink={{
            title: LONG_WORD,
            to: new Route("/notification-logs"),
          }}
        />,
      );
      const title: HTMLElement = titleOf(LONG_WORD);

      expect(title).toHaveClass("min-w-0", "break-words");
      expect(classesOf(title)).not.toContain("truncate");
      expect(title.closest("a")).toHaveClass("items-start");
    });
  });
});
