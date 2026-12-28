import { afterEach, describe, expect, test } from "@jest/globals";
import ejs from "ejs";
import fs from "fs";
import { DOMWindow, JSDOM, VirtualConsole } from "jsdom";
import path from "path";

/*
 * AN API REFERENCE PAGE DRAWS ITS NAVIGATION ONCE AND FETCHES ITS SEARCH INDEX
 * LAZILY (#12112), run in jsdom from the real templates (nav.ejs,
 * nav-sections.ejs, search.ejs, scripts.ejs).
 *
 * 1. Single navigation: the desktop sidebar owns <nav id="reference-sidebar">;
 *    the mobile drawer starts with an empty [data-mobile-menu-nav] slot,
 *    borrows #reference-sidebar while open (preserving filter text and open
 *    accordion groups), returns it after the 200ms slide-out transition,
 *    cancels the return if reopened mid-slide, and returns it immediately if
 *    the viewport widens to lg (1024px) while open.
 * 2. Lazy search: no search index JSON is embedded in HTML and no fetch fires
 *    on page load. Opening search fetches /reference/search-index/<lang>.json
 *    once (deduplicating concurrent opens and skipping re-fetches once loaded),
 *    displays a loading status while in flight, handles errors with a working
 *    "Try again" retry action, and renders localized results and API paths.
 */

const REFERENCE_ROOT: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "APIReference",
);

const PARTIALS: string = path.join(REFERENCE_ROOT, "views", "partials");
const LOCALES_DIR: string = path.join(REFERENCE_ROOT, "Locales");

interface NavItem {
  name: string;
  slug: string;
  description?: string;
  isEnglishName?: boolean;
}

interface NavGroup {
  title: string | null;
  items: Array<NavItem>;
}

interface NavSection {
  id: string;
  title: string;
  groups: Array<NavGroup>;
}

const SAMPLE_NAV: Array<NavSection> = [
  {
    id: "guides",
    title: "Guides",
    groups: [
      {
        title: null,
        items: [
          { name: "Introduction", slug: "introduction" },
          { name: "Authentication", slug: "authentication" },
        ],
      },
    ],
  },
  {
    id: "resources",
    title: "Resources",
    groups: [
      {
        title: "Monitors & Probes",
        items: [
          {
            name: "Monitor",
            slug: "monitor",
            description: "Monitor your websites and APIs.",
            isEnglishName: true,
          },
        ],
      },
      {
        title: "On-Call",
        items: [
          {
            name: "On-Call Duty Policy",
            slug: "on-call-duty-policy",
            description: "Decides who gets paged.",
            isEnglishName: true,
          },
        ],
      },
    ],
  },
];

const SAMPLE_SEARCH_ENTRIES: Array<Record<string, string>> = [
  {
    name: "Introduction",
    slug: "introduction",
    section: "Guides",
    sectionId: "guides",
    description: "",
    apiPath: "",
    url: "/reference/en/introduction",
  },
  {
    name: "Authentication",
    slug: "authentication",
    section: "Guides",
    sectionId: "guides",
    description: "",
    apiPath: "",
    url: "/reference/en/authentication",
  },
  {
    name: "Monitor",
    slug: "monitor",
    section: "Resources · Monitors & Probes",
    sectionId: "resources",
    description: "Monitor your websites and APIs.",
    apiPath: "/api/monitor",
    url: "/reference/en/monitor",
  },
  {
    name: "On-Call Duty Policy",
    slug: "on-call-duty-policy",
    section: "Resources · On-Call",
    sectionId: "resources",
    description: "Decides who gets paged.",
    apiPath: "/api/on-call-duty-policy",
    url: "/reference/en/on-call-duty-policy",
  },
];

type LocaleStrings = Record<string, Record<string, unknown>>;

function translator(lang: string): (key: string) => string {
  const strings: LocaleStrings = JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${lang}.json`), "utf8"),
  ) as LocaleStrings;

  return (key: string): string => {
    const parts: Array<string> = key.split(".");
    let node: unknown = strings;

    for (const part of parts) {
      node =
        node !== null && typeof node === "object"
          ? (node as Record<string, unknown>)[part]
          : undefined;
    }

    return typeof node === "string" ? node : key;
  };
}

function renderPartial(name: string, locals: Record<string, unknown>): string {
  const file: string = path.join(PARTIALS, `${name}.ejs`);

  return ejs.render(fs.readFileSync(file, "utf8"), locals, {
    filename: file,
  });
}

interface WideLayout {
  matches: boolean;
  listeners: Array<() => void>;
}

interface FetchAnswer {
  ok: boolean;
  status?: number;
  json: () => Promise<unknown>;
}

type FetchResponder = (url: string) => Promise<FetchAnswer>;

interface PageOptions {
  lang?: string;
  currentPage?: string;
  fetchResponder?: FetchResponder;
}

interface OpenedPage {
  window: DOMWindow;
  document: Document;
  wide: WideLayout;
  fetchedUrls: Array<string>;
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

// Longer than the drawer's slide-out return timer (220ms).
const AFTER_SLIDE_MS: number = 270;

async function openPage(options: PageOptions = {}): Promise<OpenedPage> {
  const lang: string = options.lang || "en";
  const currentPage: string =
    options.currentPage !== undefined ? options.currentPage : "monitor";
  const t: (key: string) => string = translator(lang);
  const wide: WideLayout = { matches: false, listeners: [] };
  const fetchedUrls: Array<string> = [];
  const errors: Array<string> = [];

  const defaultFetch: FetchResponder = (url: string): Promise<FetchAnswer> => {
    if (url.startsWith("/reference/search-index/")) {
      return Promise.resolve({
        ok: true,
        status: 200,
        json: (): Promise<unknown> => {
          return Promise.resolve({
            lang: lang,
            entries: SAMPLE_SEARCH_ENTRIES.map(
              (entry: Record<string, string>) => {
                return {
                  ...entry,
                  url: `/reference/${lang}/${entry["slug"]}`,
                };
              },
            ),
          });
        },
      });
    }

    return Promise.resolve({
      ok: true,
      status: 200,
      json: (): Promise<unknown> => {
        return Promise.resolve({ results: [] });
      },
    });
  };

  const responder: FetchResponder = options.fetchResponder || defaultFetch;

  const html: string = `<!doctype html><html lang="${lang}"><head></head><body>
    ${renderPartial("nav", {
      t,
      lang,
      currentPage,
      currentPath: `/reference/${lang}/${currentPage || "introduction"}`,
      navSections: SAMPLE_NAV,
      supportedLanguages: [
        { code: "en", nativeName: "English" },
        { code: "de", nativeName: "Deutsch" },
      ],
    })}
    <main id="reference-content" tabindex="-1">
      <h2 id="list-all-monitor" data-http-method="POST">List</h2>
      <h2 id="update" data-http-method="PUT">Update</h2>
    </main>
    ${renderPartial("toc", { t, page: "model" })}
    ${renderPartial("search", { t, lang })}
    ${renderPartial("scripts", { t, lang })}
  </body></html>`;

  const virtualConsole: VirtualConsole = new VirtualConsole();
  virtualConsole.on("jsdomError", (error: Error) => {
    errors.push(error.message);
  });

  const dom: JSDOM = new JSDOM(html, {
    url: `http://oneuptime.example.lan/reference/${lang}/${currentPage || "introduction"}`,
    runScripts: "dangerously",
    pretendToBeVisual: true,
    virtualConsole,
    beforeParse: (window: DOMWindow): void => {
      Object.defineProperty(window, "fetch", {
        configurable: true,
        value: (url: string): Promise<FetchAnswer> => {
          fetchedUrls.push(String(url));
          return responder(String(url));
        },
      });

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

      // jsdom does not implement scrollIntoView on elements.
      Object.defineProperty(window.HTMLElement.prototype, "scrollIntoView", {
        configurable: true,
        value: (): void => {},
      });
    },
  });

  await wait(dom.window, 0);

  opened = {
    window: dom.window,
    document: dom.window.document,
    wide,
    fetchedUrls,
    errors,
  };

  return opened;
}

const sidebar: (page: OpenedPage) => HTMLElement = (
  page: OpenedPage,
): HTMLElement => {
  return page.document.getElementById("reference-sidebar") as HTMLElement;
};

const sidebarHost: (page: OpenedPage) => HTMLElement = (
  page: OpenedPage,
): HTMLElement => {
  return page.document.querySelector("[data-sidebar-nav-host]") as HTMLElement;
};

const drawerHost: (page: OpenedPage) => HTMLElement = (
  page: OpenedPage,
): HTMLElement => {
  return page.document.querySelector("[data-mobile-menu-nav]") as HTMLElement;
};

const drawerPanel: (page: OpenedPage) => HTMLElement = (
  page: OpenedPage,
): HTMLElement => {
  return page.document.getElementById("mobile-menu-panel") as HTMLElement;
};

const drawerOverlay: (page: OpenedPage) => HTMLElement = (
  page: OpenedPage,
): HTMLElement => {
  return page.document.getElementById("mobile-menu-overlay") as HTMLElement;
};

const drawerToggle: (page: OpenedPage) => HTMLButtonElement = (
  page: OpenedPage,
): HTMLButtonElement => {
  return page.document.getElementById(
    "mobile-menu-toggle",
  ) as HTMLButtonElement;
};

const drawerClose: (page: OpenedPage) => HTMLButtonElement = (
  page: OpenedPage,
): HTMLButtonElement => {
  return page.document.getElementById("mobile-menu-close") as HTMLButtonElement;
};

const searchDialog: (page: OpenedPage) => HTMLElement = (
  page: OpenedPage,
): HTMLElement => {
  return page.document.getElementById("reference-search") as HTMLElement;
};

const searchInput: (page: OpenedPage) => HTMLInputElement = (
  page: OpenedPage,
): HTMLInputElement => {
  return page.document.getElementById(
    "reference-search-input",
  ) as HTMLInputElement;
};

const searchResults: (page: OpenedPage) => HTMLElement = (
  page: OpenedPage,
): HTMLElement => {
  return page.document.getElementById(
    "reference-search-results",
  ) as HTMLElement;
};

const searchEmpty: (page: OpenedPage) => HTMLElement = (
  page: OpenedPage,
): HTMLElement => {
  return page.document.getElementById("reference-search-empty") as HTMLElement;
};

describe("single navigation shared between desktop sidebar and mobile drawer (#12112)", () => {
  test("renders the navigation once in the desktop rail and keeps the drawer slot empty until opened", async () => {
    const page: OpenedPage = await openPage();

    expect(page.document.querySelectorAll("[data-ref-nav-root]")).toHaveLength(
      1,
    );
    expect(sidebarHost(page).contains(sidebar(page))).toBe(true);
    expect(drawerHost(page).children).toHaveLength(0);
    expect(drawerPanel(page).classList.contains("-translate-x-full")).toBe(
      true,
    );
    expect(drawerOverlay(page).classList.contains("hidden")).toBe(true);
    expect(drawerToggle(page).getAttribute("aria-expanded")).toBe("false");
    expect(page.errors).toEqual([]);
  });

  test("moves #reference-sidebar into the drawer on open, locks scroll, sets aria-expanded, and focuses the active link", async () => {
    const page: OpenedPage = await openPage();

    drawerToggle(page).click();

    expect(page.document.querySelectorAll("[data-ref-nav-root]")).toHaveLength(
      1,
    );
    expect(drawerHost(page).contains(sidebar(page))).toBe(true);
    expect(sidebarHost(page).children).toHaveLength(0);
    expect(drawerPanel(page).classList.contains("-translate-x-full")).toBe(
      false,
    );
    expect(drawerOverlay(page).classList.contains("hidden")).toBe(false);
    expect(drawerToggle(page).getAttribute("aria-expanded")).toBe("true");
    expect(page.document.body.style.overflow).toBe("hidden");

    const currentLink: Element | null = sidebar(page).querySelector(
      '[aria-current="page"]',
    );
    expect(currentLink?.getAttribute("data-nav-slug")).toBe("monitor");
    expect(page.document.activeElement).toBe(currentLink);

    // Endpoint jump links generated on model pages travel with the single nav into the drawer.
    expect(
      drawerPanel(page).querySelectorAll(".ref-sidebar-endpoints__link").length,
    ).toBe(2);

    // Every accordion toggle still controls its panel inside the drawer.
    for (const toggle of Array.from(
      sidebar(page).querySelectorAll("[data-ref-nav-toggle]"),
    )) {
      const panelId: string = toggle.getAttribute("aria-controls") || "";
      const controlled: HTMLElement | null =
        page.document.getElementById(panelId);

      expect(controlled).not.toBeNull();
      expect(drawerPanel(page).contains(controlled)).toBe(true);
    }
  });

  test("keeps the nav in the drawer during slide-out, returns it once closed, and restores focus to the menu toggle", async () => {
    const page: OpenedPage = await openPage();

    drawerToggle(page).click();
    drawerClose(page).click();

    // Still inside the drawer while it slides away so the panel does not flash blank.
    expect(drawerHost(page).contains(sidebar(page))).toBe(true);
    expect(drawerPanel(page).classList.contains("-translate-x-full")).toBe(
      true,
    );
    expect(drawerOverlay(page).classList.contains("hidden")).toBe(true);
    expect(drawerToggle(page).getAttribute("aria-expanded")).toBe("false");
    expect(page.document.body.style.overflow).toBe("");
    expect(page.document.activeElement).toBe(drawerToggle(page));

    await wait(page.window, AFTER_SLIDE_MS);

    expect(sidebarHost(page).contains(sidebar(page))).toBe(true);
    expect(drawerHost(page).children).toHaveLength(0);
    expect(page.document.querySelectorAll("[data-ref-nav-root]")).toHaveLength(
      1,
    );
  });

  test("closes via backdrop click and Escape, and first Escape clears an active filter before closing", async () => {
    const page: OpenedPage = await openPage();

    // Backdrop click closes and returns nav.
    drawerToggle(page).click();
    drawerOverlay(page).click();
    expect(drawerPanel(page).classList.contains("-translate-x-full")).toBe(
      true,
    );
    expect(page.document.activeElement).toBe(drawerToggle(page));
    await wait(page.window, AFTER_SLIDE_MS);
    expect(sidebarHost(page).contains(sidebar(page))).toBe(true);

    // Reopen, type into the filter, press Escape once -> clears filter without closing.
    drawerToggle(page).click();
    const filter: HTMLInputElement = page.document.getElementById(
      "sidebar-nav-filter",
    ) as HTMLInputElement;
    filter.value = "on-call";
    filter.dispatchEvent(new page.window.Event("input", { bubbles: true }));

    filter.dispatchEvent(
      new page.window.KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      }),
    );

    expect(filter.value).toBe("");
    expect(drawerPanel(page).classList.contains("-translate-x-full")).toBe(
      false,
    );

    // Second Escape closes the drawer and restores focus to the toggle.
    filter.dispatchEvent(
      new page.window.KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      }),
    );

    expect(drawerPanel(page).classList.contains("-translate-x-full")).toBe(
      true,
    );
    expect(page.document.activeElement).toBe(drawerToggle(page));
    await wait(page.window, AFTER_SLIDE_MS);
    expect(sidebarHost(page).contains(sidebar(page))).toBe(true);
  });

  test("preserves filter query and opened accordion groups when returning from drawer to desktop sidebar", async () => {
    const page: OpenedPage = await openPage();

    drawerToggle(page).click();

    const onCallToggle: HTMLButtonElement = Array.from(
      sidebar(page).querySelectorAll<HTMLButtonElement>(
        "[data-ref-nav-toggle]",
      ),
    ).find((button: HTMLButtonElement): boolean => {
      return (button.textContent || "").includes("On-Call");
    })!;

    expect(onCallToggle.getAttribute("aria-expanded")).toBe("false");
    onCallToggle.click();
    expect(onCallToggle.getAttribute("aria-expanded")).toBe("true");

    const filter: HTMLInputElement = page.document.getElementById(
      "sidebar-nav-filter",
    ) as HTMLInputElement;
    filter.value = "policy";
    filter.dispatchEvent(new page.window.Event("input", { bubbles: true }));

    drawerClose(page).click();
    await wait(page.window, AFTER_SLIDE_MS);

    expect(sidebarHost(page).contains(filter)).toBe(true);
    expect(filter.value).toBe("policy");
    expect(onCallToggle.getAttribute("aria-expanded")).toBe("true");
    expect(
      Array.from(sidebar(page).querySelectorAll("[data-ref-nav-item]"))
        .filter((item: Element): boolean => {
          return !(item as HTMLElement).hidden;
        })
        .map((item: Element): string => {
          return (item.textContent || "").trim();
        }),
    ).toEqual(["On-Call Duty Policy"]);
  });

  test("cancels the return timer when reopened mid-slide so the nav stays in the drawer", async () => {
    const page: OpenedPage = await openPage();

    drawerToggle(page).click();
    drawerClose(page).click();
    drawerToggle(page).click();

    await wait(page.window, AFTER_SLIDE_MS);

    expect(drawerPanel(page).classList.contains("-translate-x-full")).toBe(
      false,
    );
    expect(drawerHost(page).contains(sidebar(page))).toBe(true);
  });

  test("immediately returns the nav to the desktop sidebar when the viewport widens to lg while open", async () => {
    const page: OpenedPage = await openPage();

    drawerToggle(page).click();
    expect(drawerHost(page).contains(sidebar(page))).toBe(true);
    expect(page.document.body.style.overflow).toBe("hidden");

    page.wide.matches = true;
    for (const listener of page.wide.listeners) {
      listener();
    }

    // Immediate return without waiting for the 220ms slide-out timer.
    expect(sidebarHost(page).contains(sidebar(page))).toBe(true);
    expect(drawerHost(page).children).toHaveLength(0);
    expect(drawerPanel(page).classList.contains("-translate-x-full")).toBe(
      true,
    );
    expect(page.document.body.style.overflow).toBe("");
  });

  test("dismisses the drawer when tapping an in-page endpoint anchor and traps Tab focus while open", async () => {
    const page: OpenedPage = await openPage();

    drawerToggle(page).click();

    // Verify Shift+Tab on first focusable wraps to the last, and Tab on last wraps to first.
    const logoLink: HTMLAnchorElement = drawerPanel(page).querySelector(
      'a[href="/"]',
    ) as HTMLAnchorElement;
    const signInLink: HTMLAnchorElement = drawerPanel(page).querySelector(
      'a[href="/dashboard"]',
    ) as HTMLAnchorElement;

    logoLink.focus();
    page.document.dispatchEvent(
      new page.window.KeyboardEvent("keydown", {
        key: "Tab",
        shiftKey: true,
        bubbles: true,
        cancelable: true,
      }),
    );
    expect(page.document.activeElement).toBe(signInLink);

    page.document.dispatchEvent(
      new page.window.KeyboardEvent("keydown", {
        key: "Tab",
        bubbles: true,
        cancelable: true,
      }),
    );
    expect(page.document.activeElement).toBe(logoLink);

    // Tapping an in-page anchor closes the drawer.
    const endpointAnchor: HTMLAnchorElement = drawerPanel(page).querySelector(
      'a[href="#update"]',
    ) as HTMLAnchorElement;
    endpointAnchor.click();
    expect(drawerPanel(page).classList.contains("-translate-x-full")).toBe(
      true,
    );
  });

  test("falls back to focusing the close button on pages outside navigation (e.g. 404)", async () => {
    const page: OpenedPage = await openPage({ currentPage: "page-not-found" });

    drawerToggle(page).click();

    expect(page.document.activeElement).toBe(drawerClose(page));
    expect(page.errors).toEqual([]);
  });
});

describe("lazy command palette search index loading (#12112)", () => {
  test("does not fetch the search index on page load and fetches once on first open", async () => {
    const page: OpenedPage = await openPage({ lang: "de" });

    expect(page.document.getElementById("reference-search-index")).toBeNull();
    expect(page.fetchedUrls).toEqual([]);

    // Open search via top bar button -> fetches /reference/search-index/de.json once.
    const openBtn: HTMLButtonElement = page.document.querySelector(
      "[data-search-open]",
    ) as HTMLButtonElement;
    openBtn.click();
    await wait(page.window, 0);

    expect(page.fetchedUrls).toEqual(["/reference/search-index/de.json"]);
    expect(searchDialog(page).classList.contains("hidden")).toBe(false);

    const options: Array<Element> = Array.from(
      searchResults(page).querySelectorAll('[role="option"]'),
    );
    expect(options.length).toBeGreaterThanOrEqual(4);
    expect(
      options.some((opt: Element): boolean => {
        return opt.getAttribute("data-url") === "/reference/de/monitor";
      }),
    ).toBe(true);

    // Search matches by API path and description loaded from the JSON index.
    searchInput(page).value = "/api/on-call";
    searchInput(page).dispatchEvent(
      new page.window.Event("input", { bubbles: true }),
    );
    const filtered: Array<Element> = Array.from(
      searchResults(page).querySelectorAll('[role="option"]'),
    );
    expect(filtered).toHaveLength(1);
    expect(filtered[0]!.getAttribute("data-url")).toBe(
      "/reference/de/on-call-duty-policy",
    );

    // Close and reopen search via Cmd+K -> must NOT re-fetch the index.
    searchDialog(page).dispatchEvent(
      new page.window.KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      }),
    );
    expect(searchDialog(page).classList.contains("hidden")).toBe(true);

    page.document.dispatchEvent(
      new page.window.KeyboardEvent("keydown", {
        key: "k",
        metaKey: true,
        bubbles: true,
        cancelable: true,
      }),
    );
    await wait(page.window, 0);

    expect(searchDialog(page).classList.contains("hidden")).toBe(false);
    expect(page.fetchedUrls).toEqual(["/reference/search-index/de.json"]);
    expect(page.errors).toEqual([]);
  });

  test("deduplicates concurrent in-flight fetches, shows loading state, and renders typed queries on resolve", async () => {
    let resolveFetch!: (answer: FetchAnswer) => void;
    const page: OpenedPage = await openPage({
      fetchResponder: (url: string): Promise<FetchAnswer> => {
        if (url.startsWith("/reference/search-index/")) {
          return new Promise<FetchAnswer>(
            (resolve: (answer: FetchAnswer) => void) => {
              resolveFetch = resolve;
            },
          );
        }
        return Promise.resolve({
          ok: true,
          json: (): Promise<unknown> => {
            return Promise.resolve({ results: [] });
          },
        });
      },
    });

    const openBtn: HTMLButtonElement = page.document.querySelector(
      "[data-search-open]",
    ) as HTMLButtonElement;

    // First open: shows loading indicator and hides "No matching pages."
    openBtn.click();
    expect(page.fetchedUrls).toEqual(["/reference/search-index/en.json"]);
    expect(
      searchResults(page).querySelector('[data-search-status="loading"]'),
    ).not.toBeNull();
    expect(searchEmpty(page).classList.contains("hidden")).toBe(true);

    // Close and immediately reopen while the first request is still in flight -> no second fetch.
    searchDialog(page).dispatchEvent(
      new page.window.KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
      }),
    );
    openBtn.click();
    expect(page.fetchedUrls).toEqual(["/reference/search-index/en.json"]);

    // Type while still loading -> still shows loading indicator, no false empty message.
    searchInput(page).value = "monitor";
    searchInput(page).dispatchEvent(
      new page.window.Event("input", { bubbles: true }),
    );
    expect(
      searchResults(page).querySelector('[data-search-status="loading"]'),
    ).not.toBeNull();
    expect(searchEmpty(page).classList.contains("hidden")).toBe(true);

    // Resolve the fetch -> matching results render automatically for the typed query.
    resolveFetch({
      ok: true,
      status: 200,
      json: (): Promise<unknown> => {
        return Promise.resolve({ lang: "en", entries: SAMPLE_SEARCH_ENTRIES });
      },
    });
    await wait(page.window, 0);

    expect(
      searchResults(page).querySelector('[data-search-status="loading"]'),
    ).toBeNull();
    const hits: Array<Element> = Array.from(
      searchResults(page).querySelectorAll('[role="option"]'),
    );
    expect(hits).toHaveLength(1);
    expect(hits[0]!.getAttribute("data-url")).toBe("/reference/en/monitor");
  });

  test("shows a graceful error state on fetch failure and recovers when the reader retries", async () => {
    let shouldFail: boolean = true;
    const page: OpenedPage = await openPage({
      fetchResponder: (url: string): Promise<FetchAnswer> => {
        if (url.startsWith("/reference/search-index/")) {
          if (shouldFail) {
            return Promise.reject(new Error("Network down"));
          }
          return Promise.resolve({
            ok: true,
            status: 200,
            json: (): Promise<unknown> => {
              return Promise.resolve({
                lang: "en",
                entries: SAMPLE_SEARCH_ENTRIES,
              });
            },
          });
        }
        return Promise.resolve({
          ok: true,
          json: (): Promise<unknown> => {
            return Promise.resolve({ results: [] });
          },
        });
      },
    });

    const openBtn: HTMLButtonElement = page.document.querySelector(
      "[data-search-open]",
    ) as HTMLButtonElement;
    openBtn.click();
    await wait(page.window, 0);

    const errorRow: Element | null = searchResults(page).querySelector(
      '[data-search-status="error"]',
    );
    expect(errorRow).not.toBeNull();
    expect(errorRow?.textContent).toContain("Could not load the search index");
    expect(searchEmpty(page).classList.contains("hidden")).toBe(true);

    const retryBtn: HTMLButtonElement | null = searchResults(
      page,
    ).querySelector("[data-search-retry]");
    expect(retryBtn).not.toBeNull();

    // Recover and click Try again -> fetches again and renders quick starts.
    shouldFail = false;
    retryBtn!.click();
    await wait(page.window, 0);

    expect(page.fetchedUrls).toEqual([
      "/reference/search-index/en.json",
      "/reference/search-index/en.json",
    ]);
    expect(
      searchResults(page).querySelector('[data-search-status="error"]'),
    ).toBeNull();
    expect(
      searchResults(page).querySelectorAll('[role="option"]').length,
    ).toBeGreaterThanOrEqual(4);
    expect(page.errors).toEqual([]);
  });

  test("defines localized loading, error, and retry strings in all 17 languages", () => {
    const localeFiles: Array<string> = fs
      .readdirSync(LOCALES_DIR)
      .filter((file: string): boolean => {
        return file.endsWith(".json");
      });

    expect(localeFiles).toHaveLength(17);

    const en: (key: string) => string = translator("en");

    for (const file of localeFiles) {
      const lang: string = file.replace(/\.json$/, "");
      const t: (key: string) => string = translator(lang);

      for (const key of [
        "ui.searchLoading",
        "ui.searchLoadError",
        "ui.searchRetry",
      ]) {
        const value: string = t(key);
        expect(value).not.toBe(key);
        expect(value.trim().length).toBeGreaterThan(0);

        if (lang !== "en") {
          expect(value).not.toBe(en(key));
        }
      }
    }
  });
});
