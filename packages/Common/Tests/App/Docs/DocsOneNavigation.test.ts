import { afterEach, describe, expect, test } from "@jest/globals";
import ejs from "ejs";
import fs from "fs";
import { DOMWindow, JSDOM, VirtualConsole } from "jsdom";
import path from "path";
import { DOCS_ROOT, withPageScriptInline } from "./DocsPageScript";

/*
 * A DOCS PAGE DRAWS ITS NAVIGATION ONCE (#12600), run in jsdom from the real
 * partials and the real page script.
 *
 * The phone and tablet drawer carried a second copy of the sidebar's
 * navigation, 219 KB of every page's 714 KB, and the search box a third,
 * as its titles. The drawer now shows the sidebar's own <nav> while it is
 * open and hands it back once it has closed, and the search box reads its
 * titles from it: what the reader did with it - a filter, an open group -
 * is still there wherever they look next.
 */

const PARTIALS: string = path.join(DOCS_ROOT, "Views", "Partials");

const CURRENT_PAGE: string = "/docs/en/introduction/getting-started";

const NAV: Array<Record<string, unknown>> = [
  {
    key: "Introduction",
    title: "Introduction",
    links: [
      { title: "Getting Started", url: CURRENT_PAGE },
      { title: "Architecture", url: "/docs/en/introduction/architecture" },
    ],
  },
  {
    key: "On Call",
    title: "On Call",
    links: [
      { title: "Escalation Rules", url: "/docs/en/on-call/escalation-rules" },
      { title: "On-Call Schedules", url: "/docs/en/on-call/schedules" },
    ],
  },
];

const t: (key: string) => string = (key: string): string => {
  return key;
};

const render: (file: string, locals: Record<string, unknown>) => string = (
  file: string,
  locals: Record<string, unknown>,
): string => {
  const filename: string = path.join(PARTIALS, file);

  return ejs.render(fs.readFileSync(filename, "utf8"), locals, { filename });
};

// The layout's own media query, as a test can turn it.
interface WideLayout {
  matches: boolean;
  listeners: Array<() => void>;
}

interface OpenedPage {
  window: DOMWindow;
  document: Document;
  wide: WideLayout;
  errors: Array<string>;
}

let opened: OpenedPage | null = null;

afterEach(() => {
  opened?.window.close();
  opened = null;
});

const wait: (window: DOMWindow, ms: number) => Promise<void> = (
  window: DOMWindow,
  ms: number,
): Promise<void> => {
  return new Promise<void>((resolve: () => void) => {
    window.setTimeout(resolve, ms);
  });
};

// Longer than the drawer's slide (200 ms).
const SLID: number = 260;

async function openPage(): Promise<OpenedPage> {
  const category: Record<string, unknown> = NAV[0]!;
  const link: unknown = (category["links"] as Array<unknown>)[0];
  const wide: WideLayout = { matches: false, listeners: [] };
  const errors: Array<string> = [];

  const html: string = `<!doctype html><html lang="en"><head></head><body>
    <button type="button" aria-controls="docs-mobile-drawer" aria-expanded="false" data-mobile-menu-open>Menu</button>
    <button type="button" data-search-open>Search</button>
    ${render("MobileNav.ejs", {
      nav: NAV,
      category,
      link,
      t,
      lang: "en",
      supportedLanguages: null,
      currentPath: CURRENT_PAGE,
    })}
    <div class="docs-layout-sidebar">
      <div id="docs-sidebar-scroll">${render("Nav.ejs", {
        nav: NAV,
        category,
        link,
        t,
        lang: "en",
        navIdPrefix: "sidebar",
      })}</div>
    </div>
    <main id="docs-main"><p>Page.</p></main>
    ${render("SearchModal.ejs", { t, searchReport: false })}
    ${withPageScriptInline(render("Scripts.ejs", { t, lang: "en" }))}
  </body></html>`;

  const virtualConsole: VirtualConsole = new VirtualConsole();
  virtualConsole.on("jsdomError", (error: Error) => {
    errors.push(error.message);
  });

  const dom: JSDOM = new JSDOM(html, {
    url: `http://docs.example.lan${CURRENT_PAGE}`,
    runScripts: "dangerously",
    pretendToBeVisual: true,
    virtualConsole,
    beforeParse: (window: DOMWindow): void => {
      // No docs server here: the search box answers from the titles alone.
      Object.defineProperty(window, "fetch", {
        configurable: true,
        value: (): Promise<unknown> => {
          return Promise.reject(new Error("offline"));
        },
      });

      // jsdom lays nothing out: the layout's breakpoint is the test's to turn.
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        value: (query: string): unknown => {
          const isLayout: boolean = query === "(min-width: 1024px)";

          return {
            media: query,
            get matches(): boolean {
              return isLayout && wide.matches;
            },
            addEventListener: (_type: string, listener: () => void): void => {
              if (isLayout) {
                wide.listeners.push(listener);
              }
            },
            removeEventListener: (): void => {},
            addListener: (listener: () => void): void => {
              if (isLayout) {
                wide.listeners.push(listener);
              }
            },
            removeListener: (): void => {},
          };
        },
      });
    },
  });

  await wait(dom.window, 0);

  opened = { window: dom.window, document: dom.window.document, wide, errors };

  return opened;
}

const navigations: (page: OpenedPage) => Array<Element> = (
  page: OpenedPage,
): Array<Element> => {
  return Array.from(page.document.querySelectorAll("[data-docs-nav]"));
};

const sidebar: (page: OpenedPage) => Element = (page: OpenedPage): Element => {
  return page.document.getElementById("docs-sidebar-scroll")!;
};

const drawerPlace: (page: OpenedPage) => Element = (
  page: OpenedPage,
): Element => {
  return page.document.querySelector("[data-mobile-menu-nav]")!;
};

const drawer: (page: OpenedPage) => Element = (page: OpenedPage): Element => {
  return page.document.getElementById("docs-mobile-drawer")!;
};

const click: (page: OpenedPage, selector: string) => void = (
  page: OpenedPage,
  selector: string,
): void => {
  (page.document.querySelector(selector) as HTMLElement).click();
};

const group: (page: OpenedPage, title: string) => HTMLButtonElement = (
  page: OpenedPage,
  title: string,
): HTMLButtonElement => {
  return Array.from(
    page.document.querySelectorAll<HTMLButtonElement>("[data-nav-toggle]"),
  ).find((button: HTMLButtonElement): boolean => {
    return button.textContent?.trim() === title;
  })!;
};

describe("a docs page's navigation", () => {
  test("is drawn once, in the sidebar, and the drawer keeps an empty place for it", async () => {
    const page: OpenedPage = await openPage();

    expect(navigations(page)).toHaveLength(1);
    expect(sidebar(page).contains(navigations(page)[0]!)).toBe(true);
    expect(drawerPlace(page).children).toHaveLength(0);
    expect(drawer(page).classList.contains("hidden")).toBe(true);
    expect(page.errors).toEqual([]);
  });

  test("is shown in the drawer while it is open, current page and groups with it", async () => {
    const page: OpenedPage = await openPage();

    click(page, "[data-mobile-menu-open]");

    const nav: Element = navigations(page)[0]!;

    expect(navigations(page)).toHaveLength(1);
    expect(drawerPlace(page).contains(nav)).toBe(true);
    expect(sidebar(page).children).toHaveLength(0);
    expect(drawer(page).classList.contains("hidden")).toBe(false);
    expect(
      page.document
        .querySelector("[data-mobile-menu-open]")!
        .getAttribute("aria-expanded"),
    ).toBe("true");
    expect(
      nav.querySelector('[aria-current="page"]')!.getAttribute("href"),
    ).toBe(CURRENT_PAGE);

    // Each group's button opens the list beside it, in the drawer.
    for (const button of Array.from(
      nav.querySelectorAll("[data-nav-toggle]"),
    )) {
      const list: Element | null = page.document.getElementById(
        button.getAttribute("aria-controls") || "",
      );

      expect(list).not.toBeNull();
      expect(drawer(page).contains(list)).toBe(true);
    }
  });

  test("goes back to the sidebar once the drawer has closed, not while it slides away", async () => {
    const page: OpenedPage = await openPage();

    click(page, "[data-mobile-menu-open]");
    click(page, "[data-mobile-menu-close]");

    expect(drawerPlace(page).contains(navigations(page)[0]!)).toBe(true);

    await wait(page.window, SLID);

    expect(drawer(page).classList.contains("hidden")).toBe(true);
    expect(sidebar(page).contains(navigations(page)[0]!)).toBe(true);
    expect(drawerPlace(page).children).toHaveLength(0);
    expect(navigations(page)).toHaveLength(1);
  });

  test("keeps the reader's filter and open groups from the drawer to the sidebar", async () => {
    const page: OpenedPage = await openPage();

    click(page, "[data-mobile-menu-open]");
    group(page, "On Call").click();

    const filter: HTMLInputElement = page.document.querySelector(
      "[data-nav-filter]",
    ) as HTMLInputElement;
    filter.value = "escalation";
    filter.dispatchEvent(new page.window.Event("input", { bubbles: true }));

    page.document.dispatchEvent(
      new page.window.KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
      }),
    );
    await wait(page.window, SLID);

    expect(sidebar(page).contains(filter)).toBe(true);
    expect(filter.value).toBe("escalation");
    expect(group(page, "On Call").getAttribute("aria-expanded")).toBe("true");
    expect(
      Array.from(page.document.querySelectorAll("[data-nav-item]"))
        .filter((item: Element): boolean => {
          return !(item as HTMLElement).hidden;
        })
        .map((item: Element): string => {
          return item.textContent?.trim() || "";
        }),
    ).toEqual(["Escalation Rules"]);
  });

  test("stays in the drawer when it is opened again while it slides away", async () => {
    const page: OpenedPage = await openPage();

    click(page, "[data-mobile-menu-open]");
    click(page, "[data-mobile-menu-close]");
    click(page, "[data-mobile-menu-open]");
    await wait(page.window, SLID);

    expect(drawer(page).classList.contains("hidden")).toBe(false);
    expect(drawerPlace(page).contains(navigations(page)[0]!)).toBe(true);
  });

  test("goes back to the sidebar when the window widens to it with the drawer open", async () => {
    const page: OpenedPage = await openPage();

    click(page, "[data-mobile-menu-open]");
    expect(page.document.body.classList.contains("overflow-hidden")).toBe(true);

    page.wide.matches = true;
    for (const listener of page.wide.listeners) {
      listener();
    }
    await wait(page.window, SLID);

    expect(drawer(page).classList.contains("hidden")).toBe(true);
    expect(sidebar(page).contains(navigations(page)[0]!)).toBe(true);
    expect(page.document.body.classList.contains("overflow-hidden")).toBe(
      false,
    );
  });

  test("gives the search box its titles, each with its group", async () => {
    const page: OpenedPage = await openPage();

    click(page, "[data-search-open]");

    const input: HTMLInputElement = page.document.getElementById(
      "search-input",
    ) as HTMLInputElement;
    input.value = "schedules";
    input.dispatchEvent(new page.window.Event("input", { bubbles: true }));
    await wait(page.window, 50);

    const item: Element | null = page.document.querySelector(
      '.docs-search__item[href="/docs/en/on-call/schedules"]',
    );

    expect(item).not.toBeNull();
    expect(item!.querySelector(".docs-search__item-title")!.textContent).toBe(
      "On-Call Schedules",
    );
    expect(item!.querySelector(".docs-search__item-meta")!.textContent).toBe(
      "On Call",
    );
  });
});
