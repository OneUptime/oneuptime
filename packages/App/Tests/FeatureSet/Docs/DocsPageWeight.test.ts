import DocsFeatureSet from "../../../FeatureSet/Docs/Index";
import { DOCS_STATIC_IMMUTABLE_CACHE_CONTROL } from "../../../FeatureSet/Docs/Utils/DocsStaticAssets";
import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import { afterAll, beforeAll, describe, expect, it, jest } from "@jest/globals";
import crypto from "crypto";
import ejs from "ejs";
import fs from "fs";
import { AddressInfo } from "net";
import { createServer, Server } from "http";
import path from "path";

/*
 * A DOCS PAGE SENDS ITS NAVIGATION ONCE AND ITS SCRIPTS AS FILES (#12600),
 * through the docs' real routes and views.
 *
 * The getting-started page was 714,617 bytes of HTML in English and
 * 721,384 in German, and its article 52 KB of that: the sidebar's
 * navigation and the mobile drawer's copy of it (438 KB), the scripts
 * every page carries (108 KB), a third copy of the navigation as the
 * search box's titles (39 KB) and the views' indentation (326 KB, much of
 * it inside the rest). Every view sent all of it, a crawler read it on
 * each of 6,500 pages, and a phone parsed it.
 *
 * Now the drawer shows the sidebar's own <nav>, the search box reads its
 * titles from it, the page-wide scripts are files under /docs/static/js
 * that a browser keeps a year, and EJS leaves the views' indentation out
 * as it compiles them - not the article's, which is the page's content.
 */

jest.mock("../../../FeatureSet/Docs/Utils/Config", () => {
  const nodePath: typeof path = jest.requireActual("path") as typeof path;
  const root: string = nodePath.resolve(__dirname, "../../../FeatureSet/Docs");

  return {
    ContentPath: nodePath.join(root, "Content"),
    StaticPath: nodePath.join(root, "Static"),
    ViewsPath: nodePath.join(root, "Views"),
  };
});

const DOCS_ROOT: string = path.resolve(__dirname, "../../../FeatureSet/Docs");

const CONSENT_PARTIAL: string = path.resolve(
  __dirname,
  "../../../../Common/Server/Views/Partials/AnalyticsConsent.ejs",
);

// Half of the getting-started page as it was, about 690 KB (#12600).
const PAGE_BUDGET_BYTES: number = 345_000;

const GETTING_STARTED: Array<string> = [
  "/docs/en/introduction/getting-started",
  "/docs/de/introduction/getting-started",
  "/docs/fa/introduction/getting-started",
];

// A script every page runs, as a file: where it is, and how a page links it.
interface PageScript {
  file: string;
  tag: (address: string) => string;
}

const PAGE_SCRIPTS: Array<PageScript> = [
  {
    file: "/js/code-highlight.js",
    tag: (address: string): string => {
      return `<script src="${address}" defer></script>`;
    },
  },
  {
    file: "/js/diagrams.js",
    tag: (address: string): string => {
      return `<script type="module" src="${address}"></script>`;
    },
  },
  {
    file: "/js/docs.js",
    tag: (address: string): string => {
      return `<script src="${address}"></script>`;
    },
  },
];

let server: Server;
let origin: string;

beforeAll(async () => {
  const app: ExpressApplication = Express.getExpressApp();
  app.set("view engine", "ejs");
  await DocsFeatureSet.init();
  server = createServer(app);
  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });
  origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});

afterAll(async () => {
  if (!server) {
    return;
  }

  server.closeAllConnections();
  await new Promise<void>(
    (resolve: () => void, reject: (error: Error) => void) => {
      server.close((error?: Error) => {
        return error ? reject(error) : resolve();
      });
    },
  );
});

interface Page {
  status: number;
  html: string;
}

const open: (address: string) => Promise<Page> = async (
  address: string,
): Promise<Page> => {
  const response: globalThis.Response = await fetch(`${origin}${address}`);

  return { status: response.status, html: await response.text() };
};

// The address a page links one of the docs' files by: its content's.
const addressOf: (file: string) => string = (file: string): string => {
  const version: string = crypto
    .createHash("sha256")
    .update(fs.readFileSync(path.join(DOCS_ROOT, "Static", file)))
    .digest("hex")
    .slice(0, 12);

  return `/docs/static${file}?v=${version}`;
};

const INLINE_SCRIPT: RegExp =
  /<script(?![^>]*\ssrc=)[^>]*>([\s\S]*?)<\/script>/g;

const inlineScriptsOf: (html: string) => Array<string> = (
  html: string,
): Array<string> => {
  return Array.from(html.matchAll(INLINE_SCRIPT), (match: RegExpMatchArray) => {
    return match[1] || "";
  });
};

// The consent partial's own scripts, drawn as the docs draw it: with or without Google's tag.
const consentScripts: Array<string> = [true, false].flatMap(
  (enableGoogleTagManager: boolean): Array<string> => {
    return inlineScriptsOf(
      ejs.render(
        fs.readFileSync(CONSENT_PARTIAL, "utf8"),
        { enableGoogleTagManager },
        { filename: CONSENT_PARTIAL, rmWhitespace: true },
      ),
    );
  },
);

/*
 * What an inline script on a docs page may be: one that has to run before
 * anything else on the page does.
 */
const isBootstrap: (script: string) => boolean = (script: string): boolean => {
  const body: string = script.trim();

  return (
    // The theme, before the first paint.
    body.includes("window.__docsTheme = ") ||
    // The page's strings in its language, which the page script reads.
    body.includes("window.__docsI18n = ") ||
    // Tailwind's runtime config, where the image built no stylesheet (npm run dev).
    body.startsWith("tailwind.config = ") ||
    // Consent, before anything reads it: shared with the marketing site.
    consentScripts.includes(script)
  );
};

/*
 * What the views drew: the page without its article's content - the
 * Markdown's, which keeps its diagrams' and callouts' layout as written -
 * and without the code blocks the views draw themselves.
 */
const ARTICLE_CONTENT: RegExp =
  /<div class="docs-content" id="docs-content"[^>]*>[\s\S]*<\/article>/;

const drawnByTheViews: (html: string) => string = (html: string): string => {
  return html
    .replace(ARTICLE_CONTENT, "")
    .replace(/<pre\b[\s\S]*?<\/pre>/g, "<pre></pre>");
};

// A line that starts with a space or a tab.
const INDENTED_LINE: RegExp = /^[ \t]/;

const indentedLinesOf: (html: string) => Array<string> = (
  html: string,
): Array<string> => {
  return drawnByTheViews(html)
    .split("\n")
    .filter((line: string): boolean => {
      return INDENTED_LINE.test(line);
    });
};

describe("the getting-started page", () => {
  it.each(GETTING_STARTED)(
    "%s is at most half of what it was",
    async (address: string) => {
      const page: Page = await open(address);

      expect(page.status).toBe(200);
      expect(Buffer.byteLength(page.html)).toBeLessThanOrEqual(
        PAGE_BUDGET_BYTES,
      );
    },
  );

  it.each(GETTING_STARTED)(
    "%s draws its navigation once, in the sidebar, for the drawer to borrow",
    async (address: string) => {
      const { html } = await open(address);

      expect(html.match(/<nav class="docs-nav\b/g) || []).toHaveLength(1);
      expect(html.match(/\sdata-docs-nav[\s>]/g) || []).toHaveLength(1);
      expect(html).toMatch(
        /<div id="docs-sidebar-scroll"[^>]*>\s*<nav class="docs-nav\b/,
      );
      // The drawer keeps a place for it, empty until it opens.
      expect(html).toContain("<div data-mobile-menu-nav></div>");
      expect(html).not.toContain("drawer-nav-filter");
      // The search box's titles are read from it, not sent beside it.
      expect(html).not.toContain("__docsSearchIndex");
    },
  );

  it.each(GETTING_STARTED)(
    "%s links the scripts every page runs by their content, and keeps only its bootstraps inline",
    async (address: string) => {
      const { html } = await open(address);

      for (const script of PAGE_SCRIPTS) {
        expect(html.split(script.tag(addressOf(script.file))).length - 1).toBe(
          1,
        );
      }

      const inline: Array<string> = inlineScriptsOf(html);

      expect(inline.length).toBeGreaterThan(1);
      expect(
        inline
          .filter((script: string): boolean => {
            return !isBootstrap(script);
          })
          .map((script: string): string => {
            return script.slice(0, 80);
          }),
      ).toEqual([]);
    },
  );

  it.each(GETTING_STARTED)(
    "%s carries none of its views' indentation",
    async (address: string) => {
      const { html } = await open(address);

      expect(indentedLinesOf(html)).toEqual([]);
    },
  );

  it("keeps its diagram's source as it is written, for a reader whose browser cannot draw it", async () => {
    const { html } = await open(GETTING_STARTED[0]!);

    expect(html).toContain("\n    probes[&quot;Probes check your&lt;br/&gt;");
  });

  it("keeps the quick start's code as it is written, its indentation with it", async () => {
    const { html } = await open(GETTING_STARTED[0]!);
    const block: string | undefined = html.match(
      /<pre><code>provider "oneuptime" \{[\s\S]*?<\/code><\/pre>/,
    )?.[0];

    // As a browser reads it: the view writes the lines' own spaces as &#32;.
    expect(
      block?.replace(/&#(\d+);/g, (_entity: string, code: string): string => {
        return String.fromCharCode(Number(code));
      }),
    ).toBe(
      [
        '<pre><code>provider "oneuptime" {',
        "  api_key    = var.oneuptime_api_key",
        "  project_id = var.oneuptime_project_id",
        "}</code></pre>",
      ].join("\n"),
    );
  });
});

describe("any docs page", () => {
  it("keeps its article's code blocks as they are written", async () => {
    const { status, html } = await open(
      "/docs/en/status-pages/branding-and-domains",
    );

    expect(status).toBe(200);
    expect(html).toMatch(
      /<pre[^>]*>[\s\S]*?statusPage:\n {2}cnameRecord: oneuptime\.yourcompany\.com[\s\S]*?<\/pre>/,
    );
  });

  it("the page for an address the docs do not have draws its navigation once and links the page script", async () => {
    const { status, html } = await open("/docs/en/introduction/no-such-page");

    expect(status).toBe(404);
    expect(html.match(/\sdata-docs-nav[\s>]/g) || []).toHaveLength(1);
    expect(html).toContain("<div data-mobile-menu-nav></div>");
    expect(html).toContain(
      `<script src="${addressOf("/js/docs.js")}"></script>`,
    );
    expect(indentedLinesOf(html)).toEqual([]);
  });
});

describe("the scripts every page runs", () => {
  it.each(
    PAGE_SCRIPTS.map((script: PageScript): string => {
      return script.file;
    }),
  )(
    "%s is sent as JavaScript, kept a year at the address a page names",
    async (file: string) => {
      const response: globalThis.Response = await fetch(
        `${origin}${addressOf(file)}`,
      );
      const body: string = await response.text();

      expect(response.status).toBe(200);
      expect(response.headers.get("content-type")).toMatch(/javascript/);
      expect(response.headers.get("cache-control")).toBe(
        DOCS_STATIC_IMMUTABLE_CACHE_CONTROL,
      );
      expect(body).toBe(
        fs.readFileSync(path.join(DOCS_ROOT, "Static", file), "utf8"),
      );
    },
  );
});
