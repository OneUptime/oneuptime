import {
  countMatches,
  countOccurrences,
  DATA_TYPES_GUIDE_PAGE,
  PAGE_FIXTURES,
  PageFixture,
  renderPage,
  VIEWS_ROOT,
} from "./ReferenceFixtures";
import { linkifyDescription } from "../../../FeatureSet/APIReference/Service/DataTypeDetail";
import { beforeAll, describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Render the real templates.
 *
 * Unit tests over the navigation model cannot tell you that a template renders
 * at all, that its loops are wired to the right fields, or that the sidebar
 * still marks the page you are on. These do.
 */

const ALL_PAGES: Array<[string, PageFixture]> = Object.entries(PAGE_FIXTURES);

/*
 * A raw Tailwind palette class - the thing that does not change in dark mode.
 * The lookbehind keeps it from matching the tail of a token like `bg-surface`.
 */
const RAW_PALETTE_CLASS: RegExp =
  /(?<![-\w/])(?:text|bg|border|ring|divide|fill|stroke)-(?:slate|zinc|gray|indigo|emerald|amber|rose|red|sky|orange|violet|purple)-\d/;
const OPENS_A_SCRIPT: RegExp = /<script[\s>]/;
const HAS_INLINE_HANDLER: RegExp = /\son(?:click|load)=/;

describe("every page renders", () => {
  it.each(ALL_PAGES)(
    "renders %s",
    async (_name: string, fixture: PageFixture) => {
      const html: string = await renderPage(fixture);

      expect(html).toContain("<!DOCTYPE html>");
      expect(html.trim().endsWith("</html>")).toBe(true);
      expect(html.length).toBeGreaterThan(5000);
    },
  );
});

describe("document shell", () => {
  let html: string = "";

  beforeAll(async () => {
    html = await renderPage(PAGE_FIXTURES["introduction"]!);
  });

  it("declares the charset and the viewport exactly once each", () => {
    /*
     * The previous head declared both twice - the second charset is ignored by
     * every browser, but it is the kind of duplication that hides a real
     * conflict later.
     */
    expect(countOccurrences(html, "<meta charset=")).toBe(1);
    expect(countOccurrences(html, 'name="viewport"')).toBe(1);
  });

  it("carries the page language on the root element", () => {
    expect(html).toContain('<html lang="en"');
  });

  it("has one skip link, pointing at the content region", () => {
    expect(countOccurrences(html, 'href="#reference-content"')).toBe(1);
    expect(html).toContain('id="reference-content"');
    expect(html).toContain("Skip to content");
  });

  it("no longer restyles itself after first paint", () => {
    /*
     * The old head added its typography classes from a body onload handler,
     * which is why the page used to reflow a beat after it appeared.
     */
    expect(html).not.toContain("applyStyles");
    expect(html).not.toMatch(/<body[^>]*onload=/);
  });
});

describe("theme", () => {
  let html: string = "";

  beforeAll(async () => {
    html = await renderPage(PAGE_FIXTURES["introduction"]!);
  });

  it("resolves the theme before any styling is applied", () => {
    const bootstrapAt: number = html.indexOf("oneuptime-reference-theme");
    const tokensAt: number = html.indexOf("--ou-canvas");

    expect(bootstrapAt).toBeGreaterThan(-1);
    expect(tokensAt).toBeGreaterThan(bootstrapAt);
  });

  it("switches on a class, not on the media query alone", () => {
    expect(html).toContain("darkMode: 'class'");
    expect(html).toContain("classList.toggle('dark'");
  });

  it("defines the full palette twice - once light, once dark", () => {
    const lightTokens: number = countOccurrences(html, "--ou-ink-muted:");
    expect(lightTokens).toBe(2);
    expect(html).toContain(".dark {");
  });

  it("still honours the key the previous version wrote", () => {
    expect(html).toContain("isDarkMode");
  });

  it("offers a control to change it", () => {
    expect(html).toContain('id="theme-toggle"');
    expect(html).toContain("Light theme");
    expect(html).toContain("Dark theme");
    expect(html).toContain("System theme");
  });
});

describe("assets", () => {
  it("loads every library from this install", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["model"]!);

    expect(html).toContain("/oneuptime-assets/tailwind/tailwind-3.4.5.js");
    expect(html).toContain("/oneuptime-assets/highlight/highlight.min.js");
    expect(html).toContain(
      "/oneuptime-assets/highlight/styles/github-dark.min.css",
    );
    // Inter as every page of the product draws it (#12399).
    expect(html).toMatch(
      /\/oneuptime-assets\/fonts\/inter\/inter-latin\.[0-9a-f]{10}\.woff2/,
    );
    expect(html).not.toContain("InterVariable");
    expect(html).toContain("/reference/fonts/JetBrainsMono-Regular.woff2");
    expect(html).not.toContain(
      "/oneuptime-assets/highlight/languages/csharp.min.js",
    );
  });

  it("reaches no third-party host", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["model"]!);

    for (const host of [
      "cdn.tailwindcss.com",
      "cdnjs.cloudflare.com",
      "cdn.jsdelivr.net",
      "unpkg.com",
      "fonts.googleapis.com",
      "fonts.gstatic.com",
    ]) {
      expect(html).not.toContain(host);
    }
  });

  it("keeps analytics behind its flag", async () => {
    const off: string = await renderPage(PAGE_FIXTURES["introduction"]!, {
      enableGoogleTagManager: false,
    });
    const on: string = await renderPage(PAGE_FIXTURES["introduction"]!, {
      enableGoogleTagManager: true,
    });

    expect(off).not.toContain("googletagmanager.com");
    expect(on).toContain("googletagmanager.com");
  });
});

describe("sidebar", () => {
  it("marks the current page once in the single rendered navigation", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["model"]!);

    /* One nav is rendered, in #reference-sidebar; the mobile drawer borrows it while open (#12112). */
    expect(
      countMatches(html, /data-nav-slug="monitor"\s+aria-current="page"/g),
    ).toBe(1);
    expect(
      countMatches(html, /data-nav-slug="[^"]+"\s+aria-current="page"/g),
    ).toBe(1);
    expect(
      countMatches(html, /<div class="ref-nav-root" data-ref-nav-root>/g),
    ).toBe(1);
    expect(html).toContain(
      '<div id="mobile-menu-nav" data-mobile-menu-nav class="flex min-h-0 flex-1 flex-col"></div>',
    );
  });

  it("marks nothing when the page is outside the navigation", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["notFound"]!);

    expect(
      countMatches(html, /data-nav-slug="[^"]+"\s+aria-current="page"/g),
    ).toBe(0);
  });

  it("links every entry under the current language", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["introduction"]!, {
      lang: "de",
    });

    expect(html).toContain('href="/reference/de/monitor"');
    expect(html).not.toContain('href="/reference/en/monitor"');
  });

  it("hides the master admin guide on the billing-enabled build", async () => {
    const selfHosted: string = await renderPage(
      PAGE_FIXTURES["introduction"]!,
      {
        showMasterAdminApis: true,
      },
    );
    const hosted: string = await renderPage(PAGE_FIXTURES["introduction"]!, {
      showMasterAdminApis: false,
    });

    expect(selfHosted).toContain("/reference/en/master-admin-apis");
    expect(hosted).not.toContain("/reference/en/master-admin-apis");
  });

  it("renders the wordmark once per nav rather than three inline copies", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["introduction"]!);

    /* Top bar, desktop rail, drawer - and every one of them tinted by CSS. */
    expect(
      countMatches(
        html,
        /<svg role="img" aria-hidden="true" focusable="false"/g,
      ),
    ).toBe(3);
    expect(html).not.toContain('fill="#121212"');
    /*
     * Three copies of one SVG on a page means any id inside it is a duplicate
     * id, so the mark is drawn rather than clipped.
     */
    expect(html).not.toContain("clipPath");
  });
});

describe("breadcrumb and pager", () => {
  it("says where a resource page sits", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["model"]!);

    expect(html).toContain('aria-label="Breadcrumb"');
    expect(html).toContain("Resources");
  });

  it("offers the neighbouring pages", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["pagination"]!);

    expect(html).toContain('aria-label="Previous and next page"');
    expect(html).toContain("/reference/en/authentication");
    expect(html).toContain("/reference/en/permissions");
  });

  it("renders neither on a page that is not in the navigation", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["notFound"]!);

    expect(html).not.toContain('aria-label="Breadcrumb"');
    expect(html).not.toContain('aria-label="Previous and next page"');
  });
});

describe("a resource's properties", () => {
  type Columns = Record<string, Record<string, unknown>>;

  // The fixture's monitor page, with its columns replaced.
  const monitorWith: (columns: Columns) => PageFixture = (
    columns: Columns,
  ): PageFixture => {
    const fixture: PageFixture = JSON.parse(
      JSON.stringify(PAGE_FIXTURES["model"]!),
    ) as PageFixture;

    (fixture.pageData as { columns: Columns }).columns = columns;

    return fixture;
  };

  const columnsOf: () => Columns = (): Columns => {
    return JSON.parse(
      JSON.stringify(
        (PAGE_FIXTURES["model"]!.pageData as { columns: Columns }).columns,
      ),
    ) as Columns;
  };

  // The names of the properties, in the order the page lists them.
  const namesIn: (html: string) => Array<string> = (
    html: string,
  ): Array<string> => {
    return Array.from(
      html.matchAll(/<code class="model-inline-code">([^<]+)<\/code>/g),
    ).map((match: RegExpMatchArray): string => {
      return match[1]!;
    });
  };

  /*
   * A model declares its id, its dates and who created it first: two
   * screens of fields nobody sends stood above the name a create needs.
   */
  it("lists what a create must send first, then what can be set, then what only OneUptime writes", async () => {
    const columns: Columns = columnsOf();

    columns["_id"]!["readOnly"] = true;
    columns["createdAt"]!["readOnly"] = true;

    const html: string = await renderPage(monitorWith(columns));

    expect(namesIn(html)).toEqual([
      "name",
      "disableActiveMonitoring",
      "_id",
      "createdAt",
    ]);
  });

  it("shows a short list whole", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["model"]!);

    expect(namesIn(html)).toHaveLength(4);
    expect(html).not.toContain('<details class="schema-more');
  });

  it("folds a long list after its first ten, in a fold the filter, the pills and find-in-page open", async () => {
    const columns: Columns = {};
    const template: Record<string, unknown> = columnsOf()["name"]!;

    for (let index: number = 1; index <= 20; index++) {
      columns[`field${index}`] = { ...template, requiredOnCreate: false };
    }

    const html: string = await renderPage(monitorWith(columns));
    const fold: number = html.indexOf('<details class="schema-more');

    expect(fold).toBeGreaterThan(-1);
    expect(namesIn(html.slice(0, fold))).toHaveLength(10);
    expect(namesIn(html.slice(fold))).toHaveLength(10);
    // Its toggle says which way it is, both ways.
    expect(html).toContain("Show all properties (20)");
    expect(html).toContain("Show fewer properties");
    // Every row is still in the page for the filter to find.
    expect(countMatches(html, /\sdata-schema-row\s/g)).toBe(20);
  });
});

describe("on this page", () => {
  it("ships an empty rail for the script to fill from the real headings", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["model"]!);

    expect(html).toContain('id="reference-toc"');
    expect(html).toContain('id="reference-toc-list"');
    /* Starts hidden; the script reveals it only when there is more than one heading. */
    expect(html).toMatch(/id="reference-toc"[^>]*hidden/);
    expect(html).toContain('id="back-to-top"');
  });

  /*
   * A resource's page lists its endpoints under its entry in the sidebar,
   * so a rail listing them again only took the width its requests and
   * responses need: they stood under its parameters below 1536px.
   */
  it("keeps the rail off a resource's page, which takes the whole width", async () => {
    const modelHtml: string = await renderPage(PAGE_FIXTURES["model"]!);
    const guideHtml: string = await renderPage(
      PAGE_FIXTURES["authentication"]!,
    );

    expect(modelHtml).toMatch(/id="reference-toc"[^>]*data-toc-rail="off"/);
    expect(modelHtml).toContain('class="ref-console-layout"');
    expect(modelHtml).not.toContain("xl:grid-cols-[minmax(0,1fr)_14rem]");

    // Every other page keeps its rail, and the column it sits in.
    expect(guideHtml).not.toContain('data-toc-rail="off"');
    expect(guideHtml).toContain("xl:grid-cols-[minmax(0,1fr)_14rem]");
  });

  it("names each endpoint's method on its heading, for the sidebar's list of them", async () => {
    const modelHtml: string = await renderPage(PAGE_FIXTURES["model"]!);

    expect(modelHtml).toMatch(
      /<h2 id="list-all-monitor" data-http-method="POST"/,
    );
    expect(modelHtml).toMatch(
      /<h2 id="get-item-by-id" data-http-method="POST"/,
    );
    expect(modelHtml).toMatch(/<h2 id="update" data-http-method="PUT"/);
    expect(modelHtml).toMatch(/<h2 id="delete" data-http-method="DELETE"/);

    // The heading comes first, then the method and path it documents.
    const heading: number = modelHtml.indexOf('<h2 id="update"');
    const chip: number = modelHtml.indexOf("data-endpoint-chip", heading);
    const between: string = modelHtml.slice(heading + "<h2".length, chip);

    expect(heading).toBeGreaterThan(-1);
    expect(chip).toBeGreaterThan(heading);
    expect(between).not.toContain("<h2");
    expect(between).not.toContain("<h3");
  });
});

describe("command palette", () => {
  let html: string = "";

  beforeAll(async () => {
    html = await renderPage(PAGE_FIXTURES["introduction"]!);
  });

  it("has an opener in the top bar and one for narrow screens (plus the introduction hero trigger)", () => {
    const headerMatch: RegExpMatchArray | null = html.match(
      /<header[\s\S]*?<\/header>/,
    );
    expect(headerMatch).not.toBeNull();
    expect(
      countMatches(headerMatch![0]!, /<button[^>]*data-search-open/g),
    ).toBe(2);
    expect(countMatches(html, /<button[^>]*data-search-open/g)).toBe(3);
  });

  it("points the palette at the per-language JSON search index instead of inlining it (#12112)", () => {
    expect(html).not.toContain('id="reference-search-index"');

    const match: RegExpMatchArray | null = html.match(
      /<script id="reference-search-config" type="application\/json">([\s\S]*?)<\/script>/,
    );

    expect(match).not.toBeNull();

    const config: { lang: string; indexUrl: string } = JSON.parse(match![1]!);

    expect(config).toEqual({
      lang: "en",
      indexUrl: "/reference/search-index/en.json",
    });
  });

  it("escapes anything that could close the search config script element early", () => {
    const match: RegExpMatchArray | null = html.match(
      /<script id="reference-search-config" type="application\/json">([\s\S]*?)<\/script>/,
    );

    expect(match![1]).not.toContain("<");
  });

  it("is a combobox, so a screen reader announces the result list", () => {
    expect(html).toContain('role="combobox"');
    expect(html).toContain('id="reference-search-results"');
    expect(html).toContain('role="listbox"');
  });
});

describe("code blocks", () => {
  let modelHtml: string = "";

  beforeAll(async () => {
    modelHtml = await renderPage(PAGE_FIXTURES["model"]!);
  });

  it("renders one tab group per documented operation", () => {
    /* list, get item, count, create, update, delete. */
    expect(countMatches(modelHtml, /class="code-tabs-container/g)).toBe(6);
  });

  it("offers the request preview plus every client language", () => {
    expect(countOccurrences(modelHtml, 'role="tab"')).toBe(6 * 12);
    expect(countOccurrences(modelHtml, 'role="tabpanel"')).toBe(6 * 12);
  });

  it("gives each strip a single tab stop, so Tab does not walk twelve buttons", () => {
    expect(countMatches(modelHtml, /role="tab"[^>]*tabindex="0"/g)).toBe(6);
    expect(countMatches(modelHtml, /role="tab"[^>]*tabindex="-1"/g)).toBe(
      6 * 11,
    );
  });

  it("points every tab at a panel that exists", () => {
    const controls: Array<string> = Array.from(
      modelHtml.matchAll(/role="tab"[^>]*aria-controls="([^"]+)"/g),
    ).map((match: RegExpMatchArray) => {
      return match[1]!;
    });

    expect(controls.length).toBe(6 * 12);

    for (const id of controls) {
      expect(modelHtml).toContain(`id="${id}"`);
    }
  });

  it("shows exactly one panel per group before the script runs", () => {
    expect(countOccurrences(modelHtml, 'class="code-panel relative "')).toBe(6);
  });

  it("no longer ships one copy of the same script per block", async () => {
    /*
     * Each code partial used to carry its own <script>. A model page includes
     * six tab groups and eight response blocks, so it shipped fourteen copies of
     * three functions and bound the same listeners fourteen times.
     */
    const authenticationHtml: string = await renderPage(
      PAGE_FIXTURES["authentication"]!,
    );

    expect(countOccurrences(modelHtml, "<script")).toBe(
      countOccurrences(authenticationHtml, "<script"),
    );
    expect(modelHtml).not.toContain("function copyCodeBlock");
    expect(countOccurrences(modelHtml, "function selectCodeTab")).toBe(1);
  });

  it("renders the same markup every time, so nothing depends on a random id", async () => {
    const again: string = await renderPage(PAGE_FIXTURES["model"]!);

    expect(again).toBe(modelHtml);
  });

  it("labels each copy button and marks what it copies", () => {
    const copyButtons: number = countOccurrences(modelHtml, "data-copy-button");
    const copyScopes: number = countOccurrences(modelHtml, "data-copy-scope");

    expect(copyButtons).toBeGreaterThan(0);
    expect(copyScopes).toBe(copyButtons);
    expect(modelHtml).toContain("data-copy-headers");
    expect(modelHtml).toContain("data-copy-body");
  });

  it("tags each language block for the highlighter", () => {
    for (const language of [
      "language-bash",
      "language-javascript",
      "language-typescript",
      "language-python",
      "language-go",
      "language-java",
      "language-csharp",
      "language-php",
      "language-ruby",
      "language-rust",
      "language-powershell",
      "language-json",
    ]) {
      expect(modelHtml).toContain(language);
    }
  });
});

describe("endpoints", () => {
  let html: string = "";

  beforeAll(async () => {
    html = await renderPage(PAGE_FIXTURES["model"]!);
  });

  it("shows every operation the model exposes", () => {
    for (const endpoint of [
      "/api/monitor/get-list",
      "/api/monitor/:id/get-item",
      "/api/monitor/count",
      "/api/monitor/:id",
    ]) {
      expect(html).toContain(endpoint);
    }
  });

  it("documents POST compatibility aliases without advertising GET mutations", () => {
    for (const alias of [
      "/api/monitor/:id/update-item",
      "/api/monitor/:id/delete-item",
    ]) {
      expect(countOccurrences(html, alias)).toBe(1);

      const aliasPosition: number = html.indexOf(alias);
      expect(aliasPosition).toBeGreaterThan(-1);
      expect(
        html.slice(Math.max(0, aliasPosition - 500), aliasPosition),
      ).toMatch(/>POST<\/span>/);
    }

    expect(html).not.toMatch(
      />GET<\/span>\s*<code[^>]*>\/api\/monitor\/:id\/(?:update|delete)-item<\/code>/,
    );
  });

  it("colours each method through the shared badge", () => {
    expect(html).toContain("bg-success-soft text-success");
    expect(html).toContain("bg-info-soft text-info");
    expect(html).toContain("bg-warn-soft text-warn");
    expect(html).toContain("bg-danger-soft text-danger");
  });

  it("drops the create and delete sections when permissions do not allow them", async () => {
    const readOnly: string = await renderPage({
      ...PAGE_FIXTURES["model"]!,
      pageData: {
        ...PAGE_FIXTURES["model"]!.pageData,
        tablePermissions: {
          ...(PAGE_FIXTURES["model"]!.pageData["tablePermissions"] as Record<
            string,
            unknown
          >),
          create: [],
          update: [],
          delete: [],
        },
      },
    });

    expect(readOnly).not.toContain('id="create"');
    expect(readOnly).not.toContain('id="update"');
    expect(readOnly).not.toContain('id="delete"');
    expect(readOnly).toContain('id="count"');
  });
});

describe("column permissions", () => {
  it("is a disclosure a screen reader can operate", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["model"]!);
    const columnCount: number = Object.keys(
      PAGE_FIXTURES["model"]!.pageData["columns"] as Record<string, unknown>,
    ).length;

    expect(countMatches(html, /<button[^>]*data-permissions-toggle/g)).toBe(
      columnCount,
    );
    expect(
      countOccurrences(html, 'aria-expanded="false"'),
    ).toBeGreaterThanOrEqual(columnCount);
    expect(html).toContain('aria-controls="name-permissions"');
    expect(html).toMatch(/id="name-permissions"/);
    /* The panel is closed with the attribute, not with an inline style. */
    expect(html).not.toContain('style="display: none;"');
    expect(html).not.toContain("onclick=");
  });
});

describe("translation", () => {
  it("renders a non-English page in that language", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["introduction"]!, {
      lang: "de",
    });

    expect(html).toContain('<html lang="de"');
    expect(html).toContain("Zum Inhalt springen");
    expect(html).toContain("Auf dieser Seite");
  });

  it("keeps the language switcher pointed at the page you are on", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["model"]!, {
      lang: "de",
    });

    expect(
      countOccurrences(html, 'data-current-path="/reference/de/monitor"'),
    ).toBe(2);
  });
});

describe("template sources", () => {
  function readTemplates(directory: string): Array<[string, string]> {
    const root: string = path.join(VIEWS_ROOT, directory);

    return fs.readdirSync(root).map((name: string) => {
      return [name, fs.readFileSync(path.join(root, name), "utf8")];
    });
  }

  it("uses the theme-aware palette everywhere, not raw Tailwind colours", () => {
    /*
     * A raw `text-slate-900` does not change in dark mode. Every colour in
     * these templates has to come from a token so one variable flip on <html>
     * repaints the whole page.
     */
    const offenders: Array<string> = readTemplates("main")
      .filter(([, contents]: [string, string]) => {
        return RAW_PALETTE_CLASS.test(contents);
      })
      .map(([name]: [string, string]) => {
        return name;
      });

    expect(offenders).toEqual([]);
  });

  it("keeps the code partials free of script tags", () => {
    /*
     * Every code block on a page used to bring its own copy of the same three
     * functions along with it.
     */
    for (const name of ["code.ejs", "code-tabs.ejs", "endpoint.ejs"]) {
      const contents: string = fs.readFileSync(
        path.join(VIEWS_ROOT, "partials", name),
        "utf8",
      );

      expect([name, OPENS_A_SCRIPT.test(contents)]).toEqual([name, false]);
    }
  });

  it("keeps every page template free of inline handlers and inline scripts", () => {
    const offenders: Array<string> = readTemplates("main")
      .filter(([, contents]: [string, string]) => {
        return (
          contents.includes("<script") || HAS_INLINE_HANDLER.test(contents)
        );
      })
      .map(([name]: [string, string]) => {
        return name;
      });

    expect(offenders).toEqual([]);
  });

  it("derives element ids deterministically", () => {
    const contents: string = fs.readFileSync(
      path.join(VIEWS_ROOT, "partials", "code-tabs.ejs"),
      "utf8",
    );

    expect(contents).not.toContain("Math.random(");
  });
});

describe("API Reference bug & metadata regressions (#11966)", () => {
  it("renders dynamic page-specific OG and Twitter metadata", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["model"]!);

    expect(html).toContain(
      '<meta property="og:title" content="OneUptime API Reference - monitor">',
    );
    expect(html).toContain(
      '<meta name="twitter:title" content="OneUptime API Reference - monitor">',
    );
    expect(html).not.toContain("One Complete Open-Source Observability");
  });

  it("uses language-bash for cURL code blocks and language-http for HTTP requests", async () => {
    const authHtml: string = await renderPage(PAGE_FIXTURES["authentication"]!);
    const paginationHtml: string = await renderPage(
      PAGE_FIXTURES["pagination"]!,
    );

    expect(authHtml).toContain('class="language-bash"');
    expect(paginationHtml).toContain('class="language-http"');
  });

  it("renders unique operator headings, accurate titles, and *OrNull operators on Data Types guide", async () => {
    const html: string = await renderPage(DATA_TYPES_GUIDE_PAGE);

    expect(html).not.toContain('id="example-using-cursors"');
    for (const id of [
      "equal-to",
      "not-equal-to",
      "equal-to-or-null",
      "is-null",
      "is-not-null",
      "greater-than",
      "greater-than-or-equal",
      "greater-than-or-null",
      "less-than",
      "less-than-or-equal",
      "less-than-or-null",
      "includes",
    ]) {
      expect(countOccurrences(html, `id="${id}"`)).toBe(1);
    }

    expect(html).toContain("Example EqualToOrNull Request Body");
    expect(html).toContain("Example IsNull Request Body");
    expect(html).toContain("Example NotNull Request Body");
    expect(html).toContain("Example GreaterThanOrNull Request Body");
    expect(html).toContain("Example LessThanOrNull Request Body");
    expect(html).toContain("Example Includes Request Body");
    expect(html).not.toContain("`is null`");
    expect(html).not.toContain("`includes`");
  });

  it("localizes linked data types in descriptions and uses theme-aware accent classes", () => {
    const linked: string = linkifyDescription(
      "Uses MonitorStep to configure checks.",
      "de",
    );

    expect(linked).toContain('href="/reference/de/monitor-step"');
    expect(linked).toContain("text-accent");
    expect(linked).not.toContain("text-indigo-600");
  });

  it("exposes top-bar site links from lg breakpoint and OS-aware shortcut badge (#11968)", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["introduction"]!);

    expect(html).toContain(
      '<nav class="max-lg:hidden lg:block" data-reference-site-links',
    );
    expect(html).toContain("data-shortcut-kbd");
  });

  it("renders category filter pills, clear button, recent searches, and cross-site Docs lookup in Cmd+K (#11970)", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["introduction"]!);

    expect(html).toContain('id="reference-search-clear"');
    expect(html).toContain('id="reference-search-filters"');
    expect(html).toContain('data-search-scope="all"');
    expect(html).toContain('data-search-scope="guides"');
    expect(html).toContain('data-search-scope="resources"');
    expect(html).toContain('data-search-scope="data-types"');
    expect(html).toContain('data-search-scope="docs"');
    expect(html).toContain("oneuptime-reference-recent-searches");
    expect(html).toContain("/docs/search/");
  });

  it("renders redesigned Introduction landing page with Base URL card, Quickstart, conventions, ecosystem, distinct resource icons, and category directory (#11971)", async () => {
    const html: string = await renderPage(PAGE_FIXTURES["introduction"]!);

    expect(html).toContain('class="intro-hero');
    expect(html).toContain("https://oneuptime.com/api");
    expect(html).toContain("ApiKey: YOUR_API_KEY");
    expect(html).toContain('id="quickstart"');
    expect(html).toContain("/api/monitor/get-list");
    expect(html).toContain('id="conventions"');
    expect(html).toContain('id="ecosystem"');
    expect(html).toContain('id="directory"');
    expect(html).toContain("/api/monitor");
    expect(html).toContain("/api/incident");
    expect(html).toContain("/api/status-page");
    expect(html).toContain("/api/on-call-duty-policy");
    expect(html).toContain("/docs/en/cli/index");
    expect(html).toContain("/docs/en/terraform/quick-start");
    expect(html).toContain("/docs/en/ai/mcp-server");
  });

  it("renders collapsible category accordions, a single sidebar filter input, and method-tagged endpoint TOC hooks (#11972, #12112)", async () => {
    const modelHtml: string = await renderPage(PAGE_FIXTURES["model"]!);

    expect(modelHtml).toContain('id="sidebar-nav-filter"');
    expect(modelHtml).not.toContain('id="drawer-nav-filter"');
    expect(modelHtml).toContain("data-ref-nav-toggle");
    expect(modelHtml).toContain("oneuptime-reference-nav-state");
    expect(modelHtml).toContain("data-endpoint-chip");
    expect(modelHtml).toContain('data-method-badge="POST"');
    expect(modelHtml).toContain("ref-sidebar-endpoints");

    // Active resource's category ("Monitors & Probes") should start expanded; unrelated categories collapsed.
    expect(modelHtml).toMatch(
      /data-ref-group-key="resources:Monitors &amp; Probes"[\s\S]*?aria-expanded="true"/,
    );
    expect(modelHtml).toMatch(
      /data-ref-group-key="resources:Incidents"[\s\S]*?aria-expanded="false"/,
    );
  });

  it("renders Endpoints Overview card, Interactive Schema Explorer, two-column endpoint layout, Code Studio language select, and Response Status Studio (#11973)", async () => {
    const modelHtml: string = await renderPage(PAGE_FIXTURES["model"]!);

    expect(modelHtml).toContain('href="#list-all-monitor"');
    expect(modelHtml).toContain('href="#get-item-by-id"');
    expect(modelHtml).toContain('href="#create"');
    expect(modelHtml).toContain('href="#update"');
    expect(modelHtml).toContain('href="#delete"');
    expect(modelHtml).toContain("data-schema-explorer");
    expect(modelHtml).toContain('id="schema-filter-input"');
    expect(modelHtml).toContain('data-schema-filter-mode="required"');
    expect(modelHtml).toContain('data-schema-filter-mode="writable"');
    expect(modelHtml).toContain('data-schema-filter-mode="readonly"');
    expect(modelHtml).toContain('class="ref-endpoint__grid"');
    expect(modelHtml).toContain('class="ref-endpoint__examples"');
    expect(modelHtml).toContain("data-code-lang-select");
    expect(modelHtml).toContain("data-response-studio");
    expect(modelHtml).toContain('data-response-status="200"');
    expect(modelHtml).toContain('data-response-status="400"');
    expect(modelHtml).toContain('data-response-status="401"');
    expect(modelHtml).toContain('data-response-status="404"');
  });

  it("renders interactive Try It API Playground drawer, triggers on every endpoint, sessionStorage key guard, and DELETE confirmation (#11974)", async () => {
    const modelHtml: string = await renderPage(PAGE_FIXTURES["model"]!);

    expect(modelHtml).toContain('id="try-it-drawer"');
    expect(modelHtml).toContain('id="try-it-base-url"');
    expect(modelHtml).toContain('id="try-it-apikey"');
    expect(modelHtml).toContain('id="try-it-body"');
    expect(modelHtml).toContain('id="try-it-delete-guard"');
    expect(modelHtml).toContain('id="try-it-send"');
    expect(modelHtml).toContain('id="try-it-cancel"');
    expect(modelHtml).toContain('id="try-it-curl-code"');
    expect(modelHtml).toContain('id="try-it-response-body"');
    expect(modelHtml).toContain("oneuptime-reference-playground-apikey");
    expect(modelHtml).toContain("AbortController");
    expect(countMatches(modelHtml, /data-try-it-open/g)).toBeGreaterThanOrEqual(
      12,
    );
  });

  it("elevates all 7 Guide pages with multi-language Auth, Pagination loop, live Permissions filter & copy, OpenAPI builder, Errors retry/refusalCodes, Data Types catalog, and Master Admin copy/Try It (#11975)", async () => {
    const authHtml: string = await renderPage(PAGE_FIXTURES["authentication"]!);
    expect(authHtml).toContain('class="code-tabs-container');
    expect(authHtml).toContain('id="troubleshooting"');

    const paginationHtml: string = await renderPage(
      PAGE_FIXTURES["pagination"]!,
    );
    expect(paginationHtml).toContain('id="paginating-all-records"');
    expect(paginationHtml).toContain("listAllMonitors");

    const permissionsHtml: string = await renderPage(
      PAGE_FIXTURES["permissions"]!,
    );
    expect(permissionsHtml).toContain('id="permissions-filter-input"');
    expect(permissionsHtml).toContain("data-permissions-explorer");
    expect(countOccurrences(permissionsHtml, "data-copy-scope")).toBe(
      countOccurrences(permissionsHtml, "data-copy-button"),
    );

    const openApiHtml: string = await renderPage(PAGE_FIXTURES["openapi"]!);
    expect(openApiHtml).toContain('id="openapi-builder"');
    expect(openApiHtml).toContain("data-openapi-builder");
    expect(openApiHtml).toContain('id="openapi-builder-url"');
    expect(openApiHtml).toContain('id="openapi-builder-download"');

    const errorsHtml: string = await renderPage(PAGE_FIXTURES["errors"]!);
    expect(errorsHtml).toContain('id="refusal-codes"');
    expect(errorsHtml).toContain('id="retry-strategy"');
    expect(errorsHtml).toContain("fetchWithRetry");

    const dataTypesHtml: string = await renderPage(DATA_TYPES_GUIDE_PAGE);
    expect(dataTypesHtml).toContain('href="#equal-to-or-null"');
    expect(dataTypesHtml).toContain('id="all-data-types"');
    expect(dataTypesHtml).toContain("/reference/en/object-id");
  });
});
