import "@testing-library/jest-dom";
import {
  afterEach,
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
  RenderResult,
  screen,
  within,
} from "@testing-library/react";
import React, { FunctionComponent, ReactElement } from "react";
import Route from "../../../Types/API/Route";
import IconProp from "../../../Types/Icon/IconProp";
import Link from "../../../Types/Link";
import MasterPage from "../../../UI/Components/MasterPage/MasterPage";
import Navbar, {
  HOME_NAV_BAR_ITEM_ID,
  MoreMenuItem,
  NavItem,
  PHONE_MENU_BELOW_WIDTH_IN_PX,
} from "../../../UI/Components/Navbar/NavBar";
import { NAV_BAR_RECORD_NAME_TEST_ID } from "../../../UI/Components/Navbar/NavBarRecordName";
import Page, {
  ComponentProps as PageProps,
  usePageBreadcrumbLinks,
} from "../../../UI/Components/Page/Page";
import Navigation from "../../../UI/Utils/Navigation";
import standInForScrolledPage, {
  ScrolledPage,
} from "../../Helpers/ScrolledPage";

/*
 * Scrolled down on an on-call schedule, nothing on the screen said which
 * schedule it was (#16337), and two of them can differ by their last word.
 * The bar with Home and the product never scrolls away, and has room to
 * spare: it says whose page it is once the page's title has gone, and stops
 * when the title is back.
 *
 * The real frame, bar and page. What jsdom cannot do, lay a page out and
 * scroll it, Tests/Helpers/ScrolledPage stands in for: the title starts
 * 170px down the page and is 28px tall, under a top section 117px high.
 */

// Interface words in German, when a test asks for German.
const GERMAN: Record<string, string> = {
  "On-Call Schedule": "Rufbereitschaftsplan",
  Home: "Startseite",
  "On-Call": "Rufbereitschaft",
};

let isGerman: boolean = false;
let pageLanguage: string = "en";

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        i18n: { language: pageLanguage },
        t: (key: string, options?: { defaultValue?: string }): string => {
          if (isGerman && GERMAN[key]) {
            return GERMAN[key]!;
          }
          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

const PRIMARY: string = "Alpha Service - Team X - Business Hours - Primary";
const SECONDARY: string = "Alpha Service - Team X - Business Hours - Secondary";

const ON_CALL_PAGE: string = "/dashboard/project/on-call-duty/schedules/1";
const ORIGINAL_INNER_WIDTH: number = window.innerWidth;

const HOME: NavItem = {
  id: HOME_NAV_BAR_ITEM_ID,
  title: "Home",
  icon: IconProp.Home,
  route: new Route("/dashboard/project/home"),
};

const USER_SETTINGS: NavItem = {
  id: "user-settings",
  title: "User Settings",
  icon: IconProp.User,
  route: new Route("/dashboard/project/user-settings"),
};

const PRODUCTS: Array<MoreMenuItem> = [
  {
    title: "On-Call",
    description: "Who gets called, and when.",
    route: new Route("/dashboard/project/on-call-duty"),
    activeRoute: new Route("/dashboard/project/on-call-duty"),
    icon: IconProp.Call,
    iconColor: "blue",
    category: "Essentials",
  },
];

let page: ScrolledPage;

function setWindowWidth(widthInPx: number): void {
  Object.defineProperty(window, "innerWidth", {
    configurable: true,
    writable: true,
    value: widthInPx,
  });
}

beforeEach(() => {
  isGerman = false;
  pageLanguage = "en";
  page = standInForScrolledPage();
  setWindowWidth(1280);
  Navigation.setLocation({
    pathname: ON_CALL_PAGE,
    search: "",
    hash: "",
    state: null,
    key: "record-name",
  });
});

afterEach(() => {
  cleanup();
  page.restore();
  setWindowWidth(ORIGINAL_INNER_WIDTH);
});

const Frame: FunctionComponent<{ children: ReactElement }> = (props: {
  children: ReactElement;
}): ReactElement => {
  return (
    <MasterPage
      navBar={
        <Navbar
          items={[HOME]}
          moreMenuItems={PRODUCTS}
          rightElement={USER_SETTINGS}
        />
      }
      isLoading={false}
      error=""
    >
      {props.children}
    </MasterPage>
  );
};

function draw(pageProps: Partial<PageProps>): RenderResult {
  const drawn: RenderResult = render(framed(pageProps));

  // The browser tells whoever starts to watch where the title is.
  scrollTo(0);
  return drawn;
}

function framed(pageProps: Partial<PageProps>): ReactElement {
  return (
    <Frame>
      <Page {...pageProps}>
        <p>Layer 1</p>
      </Page>
    </Frame>
  );
}

// A schedule's page, as ModelPage heads it.
function scheduleNamed(name: string): Partial<PageProps> {
  return {
    title: `On-Call Schedule - ${name}`,
    recordTitle: { title: "On-Call Schedule", name: name },
  };
}

function incident(name: string): Partial<PageProps> {
  return {
    title: "Incident",
    recordHeading: { number: "INC-18", name: name },
  };
}

function trailNaming(name: string, number?: string): Array<Link> {
  return [
    { title: "Users", to: new Route("/dashboard/project/users") },
    {
      title: "View User",
      to: new Route("/dashboard/project/users/1"),
      recordName: name,
      recordNumber: number,
    },
    { title: "Teams", to: new Route("/dashboard/project/users/1/teams") },
  ];
}

function scrollTo(offsetInPx: number): void {
  act(() => {
    page.scrollTo(offsetInPx);
  });
}

// What the bar calls the record, as it reads; null while it says nothing.
function nameInBar(): string | null {
  const name: HTMLElement | null = within(
    screen.getByRole("banner"),
  ).queryByTestId(NAV_BAR_RECORD_NAME_TEST_ID);

  return name ? (name.textContent || "").replace(/\s+/g, " ").trim() : null;
}

function nameElement(): HTMLElement {
  return screen.getByTestId(NAV_BAR_RECORD_NAME_TEST_ID);
}

describe("the bar says whose page it is once the page's title has scrolled away", () => {
  test("nothing while the title is on the screen, the record once it is gone, nothing when it is back", () => {
    draw(scheduleNamed(PRIMARY));
    expect(nameInBar()).toBeNull();

    scrollTo(700);
    expect(nameInBar()).toBe(`On-Call Schedule ${PRIMARY}`);

    scrollTo(0);
    expect(nameInBar()).toBeNull();
  });

  test("not while a part of the title still shows under the top section", () => {
    draw(scheduleNamed(PRIMARY));

    // The title is 170 to 198 down the page; the top section covers 117.
    scrollTo(80);
    expect(nameInBar()).toBeNull();

    scrollTo(81);
    expect(nameInBar()).toBe(`On-Call Schedule ${PRIMARY}`);
  });

  test("nor when the title is further down than the window reaches", () => {
    page.restore();
    page = standInForScrolledPage({ titleTopInPx: 900 });

    draw(scheduleNamed(PRIMARY));
    expect(nameInBar()).toBeNull();
  });

  test("a numbered record by its number, then its name", () => {
    draw(incident("Checkout API p95 latency above 2 seconds"));
    scrollTo(700);

    expect(nameInBar()).toBe("INC-18 Checkout API p95 latency above 2 seconds");
    // Never in two halves: the number stays on its line.
    expect(within(nameElement()).getByText("INC-18")).toHaveClass(
      "whitespace-nowrap",
    );
  });

  test("a page that names its record in the trail alone is told by the trail", () => {
    draw({ title: "Priya Raman", breadcrumbLinks: trailNaming("Priya Raman") });
    scrollTo(700);
    expect(nameInBar()).toBe("Priya Raman");
  });

  test("a page that is no record's says nothing, wherever it is scrolled to", () => {
    draw({
      title: "On-Call Schedules",
      breadcrumbLinks: [
        { title: "On-Call", to: new Route("/dashboard/project/on-call-duty") },
      ],
    });
    scrollTo(700);

    expect(nameInBar()).toBeNull();
    // Nor is anything watched for it.
    expect(page.getWatchedElements()).toEqual([]);
  });

  test("a page that could not be read says nothing", () => {
    draw({ ...scheduleNamed(PRIMARY), error: "Schedule not found." });
    scrollTo(700);

    expect(screen.getByText("Schedule not found.")).toBeInTheDocument();
    expect(nameInBar()).toBeNull();
  });

  test("a renamed record is called by its new name at once", () => {
    const drawn: RenderResult = draw(scheduleNamed(PRIMARY));
    scrollTo(700);

    drawn.rerender(framed(scheduleNamed(SECONDARY)));
    expect(nameInBar()).toBe(`On-Call Schedule ${SECONDARY}`);
  });

  test("a page left for one of no record takes its name with it", () => {
    const drawn: RenderResult = draw(scheduleNamed(PRIMARY));
    scrollTo(700);
    expect(nameInBar()).not.toBeNull();

    drawn.rerender(
      <Frame>
        <p>Somewhere else</p>
      </Frame>,
    );
    expect(nameInBar()).toBeNull();
  });

  test("the next record's page is not named before its own title is known to be gone", () => {
    const drawn: RenderResult = draw(scheduleNamed(PRIMARY));
    scrollTo(700);

    drawn.rerender(
      <Frame>
        <Page key="next" {...scheduleNamed(SECONDARY)}>
          <p>Layer 1</p>
        </Page>
      </Frame>,
    );
    expect(nameInBar()).toBeNull();

    scrollTo(700);
    expect(nameInBar()).toBe(`On-Call Schedule ${SECONDARY}`);
  });
});

describe("what tells the bar that the title is gone", () => {
  test("the heading that names the record is what is watched", () => {
    draw(scheduleNamed(PRIMARY));
    expect(page.getWatchedElements()).toEqual([
      screen.getByRole("heading", { level: 1 }),
    ]);
    cleanup();

    draw(incident("Manually declared"));
    expect(page.getWatchedElements()).toEqual([
      screen.getByRole("heading", { level: 1 }),
    ]);
  });

  test("the trail is, where the page draws a title of its own further down", () => {
    const InnerPage: FunctionComponent = (): ReactElement => {
      const links: Array<Link> = React.useMemo((): Array<Link> => {
        return trailNaming("CASE-12");
      }, []);
      usePageBreadcrumbLinks(links);
      return <h1>Unusual sign-in to the billing account</h1>;
    };

    render(
      <Frame>
        <Page breadcrumbLinks={trailNaming("").slice(0, 1)}>
          <InnerPage />
        </Page>
      </Frame>,
    );
    scrollTo(0);

    const [watched] = page.getWatchedElements();
    expect(
      within(watched as HTMLElement).getByRole("navigation", {
        name: "Breadcrumb",
      }),
    ).toBeInTheDocument();

    scrollTo(700);
    expect(nameInBar()).toBe("CASE-12");
  });

  test("a top section of another height covers another part of the page", () => {
    draw(scheduleNamed(PRIMARY));
    scrollTo(70);
    expect(nameInBar()).toBeNull();

    // 141px high on a phone: the title, 128 down the window, is under it.
    act(() => {
      page.setTopSectionHeight(141);
    });
    expect(nameInBar()).toBe(`On-Call Schedule ${PRIMARY}`);
    // Watched once, not once a height.
    expect(page.getWatchedElements()).toHaveLength(1);

    act(() => {
      page.setTopSectionHeight(101);
    });
    expect(nameInBar()).toBeNull();
  });

  test("nothing is watched once the page is gone", () => {
    const drawn: RenderResult = draw(scheduleNamed(PRIMARY));
    drawn.unmount();
    expect(page.getWatchedElements()).toEqual([]);
  });

  test("a browser that cannot tell keeps the bar as it was", () => {
    delete (globalThis as unknown as Record<string, unknown>)[
      "IntersectionObserver"
    ];

    render(framed(scheduleNamed(PRIMARY)));
    expect(nameInBar()).toBeNull();
    expect(screen.getByRole("link", { name: "Home" })).toBeInTheDocument();
  });
});

describe("how the bar says it", () => {
  test("beside Home and the product, which keep their places", () => {
    draw(scheduleNamed(PRIMARY));
    const bar: HTMLElement = screen.getByTestId("nav-children");
    const placeOf: () => Array<Element> = (): Array<Element> => {
      return Array.from(bar.children);
    };
    const before: Array<Element> = placeOf();

    scrollTo(700);

    // The place it takes was there all along, so nothing moves to make it.
    expect(placeOf()).toEqual(before);
    expect(before[before.length - 1]).toContainElement(nameElement());
    expect(
      screen.getByRole("button", { name: /^On-Call/ }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("link", { name: "User Settings" }),
    ).toBeInTheDocument();
  });

  test("whole on hover, as the page's title reads it", () => {
    draw(scheduleNamed(PRIMARY));
    scrollTo(700);
    expect(nameElement()).toHaveAttribute(
      "title",
      `On-Call Schedule - ${PRIMARY}`,
    );
    cleanup();

    draw(incident("Manually declared"));
    scrollTo(700);
    expect(nameElement()).toHaveAttribute("title", "INC-18 Manually declared");
    cleanup();

    draw({ title: "Priya Raman", breadcrumbLinks: trailNaming("Priya Raman") });
    scrollTo(700);
    expect(nameElement()).toHaveAttribute("title", "Priya Raman");
  });

  test("in the reader's language, the name as it was typed", () => {
    isGerman = true;
    // A name that is also a word the Dashboard translates.
    draw(scheduleNamed("Home"));
    scrollTo(700);

    expect(nameInBar()).toBe("Rufbereitschaftsplan Home");
    expect(nameElement()).toHaveAttribute(
      "title",
      "Rufbereitschaftsplan - Home",
    );
  });

  test("a kind already in the reader's words is not looked up again", () => {
    isGerman = true;
    draw({
      title: "Home - Primary",
      recordTitle: { title: "Home", isTitleTranslated: true, name: "Primary" },
    });
    scrollTo(700);
    expect(nameInBar()).toBe("Home Primary");
  });

  test("a name reads the way it is written", () => {
    draw(scheduleNamed("شیفت شب (تیم آلفا)"));
    scrollTo(700);
    expect(
      within(nameElement()).getByText("شیفت شب (تیم آلفا)").closest("bdi"),
    ).toHaveAttribute("dir", "rtl");
  });

  test("after its kind, a word of the page's, a name stays in the page's line", () => {
    pageLanguage = "fa";
    draw(scheduleNamed(PRIMARY));
    scrollTo(700);

    expect(nameElement()).not.toHaveAttribute("dir");
    expect(nameInBar()).toBe(`On-Call Schedule ${PRIMARY}`);
  });

  test("not to a screen reader, which has the title wherever the page is", () => {
    draw(scheduleNamed(PRIMARY));
    scrollTo(700);

    expect(nameElement()).toHaveAttribute("aria-hidden", "true");
    expect(screen.getAllByRole("heading", { level: 1 })).toHaveLength(1);
  });
});

describe("on a phone, where the bar has room for one name", () => {
  beforeEach(() => {
    setWindowWidth(PHONE_MENU_BELOW_WIDTH_IN_PX - 1);
  });

  function menuButton(): HTMLElement {
    return document.getElementById("more-on-call")!;
  }

  test("the product's, until the title is gone; then the record's, without its kind", () => {
    draw(scheduleNamed(PRIMARY));
    const label: HTMLElement = within(menuButton()).getByText("On-Call");

    expect(label).not.toHaveClass("sr-only");
    expect(nameInBar()).toBeNull();

    scrollTo(700);
    expect(within(menuButton()).getByText("On-Call")).toHaveClass("sr-only");
    expect(menuButton()).toContainElement(nameElement());
    expect(nameInBar()).toBe(PRIMARY);

    scrollTo(0);
    expect(within(menuButton()).getByText("On-Call")).not.toHaveClass(
      "sr-only",
    );
    expect(nameInBar()).toBeNull();
  });

  test("a numbered record keeps its number", () => {
    draw(incident("Manually declared"));
    scrollTo(700);
    expect(nameInBar()).toBe("INC-18 Manually declared");
  });

  /*
   * On a Persian page the box read from the right, so a long English name's
   * second line was cut at its start: "...ndefined (reading 'id')" (#22183).
   */
  test("a name of the other direction is cut at its own end, with its number or without", () => {
    const error: string =
      "TypeError: Cannot read properties of undefined (reading 'id')";

    for (const drawn of [
      { breadcrumbLinks: trailNaming(error) },
      incident(error),
    ]) {
      pageLanguage = "fa";
      draw(drawn);
      scrollTo(700);
      expect(nameElement()).toHaveAttribute("dir", "ltr");
      // As wide as its words, where the page's lines start.
      expect(nameElement()).toHaveClass("line-clamp-2", "w-fit", "max-w-full");
      cleanup();

      pageLanguage = "en";
      draw(drawn);
      scrollTo(700);
      expect(nameElement()).not.toHaveAttribute("dir");
      cleanup();
    }
  });

  test("the button is still the product's, and still opens the menu", () => {
    draw(scheduleNamed(PRIMARY));
    scrollTo(700);

    expect(menuButton()).toHaveAccessibleName("On-Call");
    expect(screen.queryByTestId("mobile-nav-menu")).toBeNull();

    fireEvent.click(menuButton());
    expect(screen.getByTestId("mobile-nav-menu")).toBeInTheDocument();
  });
});
