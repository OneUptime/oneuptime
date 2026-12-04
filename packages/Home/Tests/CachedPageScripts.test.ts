import {
  STALE_STATIC_FILE_CACHE_CONTROL,
  STATIC_FILE_CACHE_CONTROL,
  getStaticCacheControl,
  versionedStaticPath,
} from "../Utils/StaticAssets";
import {
  ExpressApplication,
  ExpressResponse,
  createExpressApp,
} from "Common/Server/Utils/Express";
import PrecompressedFiles from "Common/Server/Utils/PrecompressedFiles";
import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import crypto from "crypto";
import ejs from "ejs";
import fs from "fs";
import http from "http";
import { AddressInfo } from "net";
import path from "path";

/*
 * THE SCRIPTS EVERY PAGE OF THE MARKETING SITE SHARES ARE FILES A BROWSER
 * KEEPS (#12711).
 *
 * Every page carried its JavaScript inline, so a reader downloaded it again
 * with every page: on a blog post, 98 KB of the page's 338 (24 KB of its 61
 * gzipped). Three scripts are now files under Static/js, at addresses that
 * name their content, kept a year:
 *
 *   - site-nav.js, the header's menus, loaded where they were inline, at the
 *     end of the header, without `defer`: the header's buttons call them from
 *     their own onclick and onmouseenter, so they are there as soon as the
 *     header is. head-basic.ejs preloads it from the top of <head>.
 *   - site-analytics.js, PostHog's loader and the page view and CTA tracking,
 *     deferred: the loader only asks the consent partial to start PostHog,
 *     and the tracking waits for DOMContentLoaded anyway.
 *   - blog-post.js, a post's features, deferred where they were inline, at
 *     the end of the page, and preloaded by the post's <head> at low
 *     priority, so it does not hold up the stylesheet.
 *
 * What other code calls while the page is still parsing stays inline: the
 * consent partial and its attribution capture (a page's Cal embed reads
 * them as it parses, and losing a booking's attribution silently costs more
 * than the bytes), the Cal helpers, and PostHog's stub, which queues what
 * the page captures until the library loads.
 *
 * Measured on the image in Chromium with Slow 4G: a post opened after /blog
 * downloads 5.6 KB less (of 103) and is drawn about 45 ms sooner, a post
 * opened after another post 11.9 KB less (of 61.5), and a first visit is
 * within 20 ms of what it was. With the CPU four times slower too, the
 * header's menus open from a hover or a tap while the page is still being
 * parsed, as they did.
 */

const HOME_FOLDER: string = path.join(__dirname, "..");
const VIEWS_ROOT: string = path.join(HOME_FOLDER, "Views");
const STATIC_FOLDER: string = path.join(HOME_FOLDER, "Static");

const read: (relativePath: string) => string = (
  relativePath: string,
): string => {
  return fs.readFileSync(path.join(HOME_FOLDER, relativePath), "utf-8");
};

// What a page's address names: the first twelve hex digits of the file's SHA-256.
const versionOf: (assetPath: string) => string = (
  assetPath: string,
): string => {
  return crypto
    .createHash("sha256")
    .update(fs.readFileSync(path.join(STATIC_FOLDER, assetPath)))
    .digest("hex")
    .slice(0, 12);
};

// The address Routes.ts has every page link a script by.
const homeScriptUrl: (assetPath: string) => string = (
  assetPath: string,
): string => {
  return versionedStaticPath(assetPath, STATIC_FOLDER);
};

const render: (
  template: string,
  locals: Record<string, unknown>,
) => Promise<string> = async (
  template: string,
  locals: Record<string, unknown>,
): Promise<string> => {
  return (await ejs.renderFile(path.join(VIEWS_ROOT, template), locals, {
    views: [VIEWS_ROOT],
  })) as string;
};

interface MovedScript {
  file: string;
  view: string;
  // A line only the script has, which no view may hold again.
  marker: string;
}

const MOVED: Array<MovedScript> = [
  {
    file: "/js/site-nav.js",
    view: "Views/nav.ejs",
    marker: "let solutionsMenuTimer = null;",
  },
  {
    file: "/js/site-analytics.js",
    view: "Views/head-basic.ejs",
    marker: "function initPostHog()",
  },
  {
    file: "/js/site-analytics.js",
    view: "Views/head-basic.ejs",
    marker: "posthog.capture('home/page_view'",
  },
  {
    file: "/js/blog-post.js",
    view: "Views/Blog/Post.ejs",
    marker: "The page's features, one function each",
  },
];

// A page's <head> (head.ejs), and its header (nav.ejs).
const INCLUDES_HEAD: RegExp = /include\('(\.\/)?head'/;
const INCLUDES_NAV: RegExp = /include\('(\.\.?\/)*nav'/;

// Every view and partial of the site.
const viewFiles: (directory: string) => Array<string> = (
  directory: string,
): Array<string> => {
  return fs
    .readdirSync(directory, { withFileTypes: true })
    .flatMap((entry: fs.Dirent): Array<string> => {
      const full: string = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        return viewFiles(full);
      }

      return entry.name.endsWith(".ejs") ? [full] : [];
    });
};

describe("the scripts every page shares are files under Static/js", () => {
  test.each(MOVED)(
    "$file holds what $view had inline, and no view has it inline again",
    (moved: MovedScript) => {
      expect(read(`Static${moved.file}`)).toContain(moved.marker);

      for (const view of viewFiles(VIEWS_ROOT)) {
        expect({
          view: path.relative(HOME_FOLDER, view),
          inline: fs.readFileSync(view, "utf-8").includes(moved.marker),
        }).toEqual({ view: path.relative(HOME_FOLDER, view), inline: false });
      }
    },
  );

  test("what the page calls as it parses stays inline: PostHog's stub, the consent partial and the Cal helpers", () => {
    const head: string = read("Views/head-basic.ejs");
    const stub: number = head.indexOf(
      "window.posthog.capture = window.posthog.capture || function(){",
    );
    const analytics: number = head.indexOf(
      "<script src=\"<%= scriptUrl('/js/site-analytics.js') %>\" defer></script>",
    );

    expect(head).toContain(
      "include('../../Common/Server/Views/Partials/AnalyticsConsent'",
    );
    expect(head).toContain("window.oneUptimeOnCalBookingSuccess = function");
    expect(head).toContain("window.oneUptimeTrackMeetingBooked = function");
    expect(stub).toBeGreaterThan(0);
    // The stub is there before the deferred loader runs, so nothing is lost.
    expect(analytics).toBeGreaterThan(stub);
  });
});

describe("a page links them by addresses that name their content", () => {
  let head: string = "";
  let nav: string = "";

  beforeAll(async () => {
    head = await render("head-basic.ejs", {
      homeScriptUrl,
      enableGoogleTagManager: false,
    });
    nav = await render("nav.ejs", { homeScriptUrl });
  });

  test("the header's menus run at the end of the header, without defer, from the address the head preloads", () => {
    const url: string = `/js/site-nav.js?v=${versionOf("/js/site-nav.js")}`;
    const tag: string = `<script src="${url}"></script>`;

    expect(nav.split(tag)).toHaveLength(2);
    // The header's last element: its buttons are above it.
    expect(nav.slice(nav.indexOf(tag) + tag.length).trim()).toBe("</header>");
    expect(head).toContain(`<link rel="preload" href="${url}" as="script">`);
    // Preloaded before anything the head loads after it.
    expect(head.indexOf(url)).toBeLessThan(head.indexOf("<script"));
  });

  test("the scripts are preloaded after the stylesheet the first paint waits for", async () => {
    const stylesheet: string = "/css/tailwind.0123456789ab.css";
    const withStylesheet: string = await render("head-basic.ejs", {
      homeScriptUrl,
      tailwindStylesheetHref: stylesheet,
      preloadScripts: ["/js/blog-post.js"],
    });
    const stylesheetAt: number = withStylesheet.indexOf(
      `<link rel="preload" href="${stylesheet}" as="style">`,
    );

    expect(stylesheetAt).toBeGreaterThan(0);
    expect(withStylesheet.indexOf("/js/site-nav.js?v=")).toBeGreaterThan(
      stylesheetAt,
    );
    expect(withStylesheet.indexOf("/js/blog-post.js?v=")).toBeGreaterThan(
      stylesheetAt,
    );
  });

  test("PostHog's loader and the page tracking are deferred", () => {
    const url: string = `/js/site-analytics.js?v=${versionOf("/js/site-analytics.js")}`;

    expect(head).toContain(`<script src="${url}" defer></script>`);
  });

  test("a blog post defers its features where they were, and preloads them from its head", async () => {
    const post: string = read("Views/Blog/Post.ejs");
    const tag: string =
      "<script src=\"<%= typeof homeScriptUrl === 'function' ? homeScriptUrl('/js/blog-post.js') : '/js/blog-post.js' %>\" defer></script>";

    expect(post.split(tag)).toHaveLength(2);
    // After the footer, before the diagram module, as the inline script was.
    expect(post.indexOf(tag)).toBeGreaterThan(
      post.indexOf("include('../footer')"),
    );
    expect(post.indexOf(tag)).toBeLessThan(
      post.indexOf('<script type="module">'),
    );
    expect(post).toContain(
      "include('../head-basic', { preloadScripts: ['/js/blog-post.js'] })",
    );

    const postHead: string = await render("head-basic.ejs", {
      homeScriptUrl,
      preloadScripts: ["/js/blog-post.js"],
    });

    // At low priority: it runs once the page is parsed.
    expect(postHead).toContain(
      `<link rel="preload" href="/js/blog-post.js?v=${versionOf("/js/blog-post.js")}" as="script" fetchpriority="low">`,
    );
    // The header's menus at the priority they need.
    expect(postHead).toContain(
      `<link rel="preload" href="/js/site-nav.js?v=${versionOf("/js/site-nav.js")}" as="script">`,
    );
  });

  test("a page rendered without the helper links the plain addresses", async () => {
    const plainHead: string = await render("head-basic.ejs", {});
    const plainNav: string = await render("nav.ejs", {});

    expect(plainHead).toContain(
      '<link rel="preload" href="/js/site-nav.js" as="script">',
    );
    expect(plainHead).toContain(
      '<script src="/js/site-analytics.js" defer></script>',
    );
    expect(plainNav).toContain('<script src="/js/site-nav.js"></script>');
  });

  test("the two pages without the header preload none of its menus, and every page with it does", async () => {
    const withoutHeader: string = await render("head-basic.ejs", {
      homeScriptUrl,
      withoutNav: true,
    });

    expect(withoutHeader).not.toContain("site-nav.js");

    const views: Array<string> = viewFiles(VIEWS_ROOT).filter(
      (view: string): boolean => {
        return INCLUDES_HEAD.test(fs.readFileSync(view, "utf-8"));
      },
    );
    const headerless: Array<string> = [];

    for (const view of views) {
      const source: string = fs.readFileSync(view, "utf-8");
      const hasHeader: boolean = INCLUDES_NAV.test(source);
      const saysWithoutNav: boolean = source.includes("withoutNav: true");

      expect({
        view: path.relative(HOME_FOLDER, view),
        saysWithoutNav,
      }).toEqual({
        view: path.relative(HOME_FOLDER, view),
        saysWithoutNav: !hasHeader,
      });

      if (!hasHeader) {
        headerless.push(path.relative(HOME_FOLDER, view));
      }
    }

    expect(views.length).toBeGreaterThan(50);
    expect(headerless.sort()).toEqual([
      "Views/coming-soon.ejs",
      "Views/unsubscribe.ejs",
    ]);
  });
});

describe("an address that names content the file no longer has is kept by nothing", () => {
  const SCRIPT: string = "/js/site-nav.js";
  const FILE: string = path.join(STATIC_FOLDER, SCRIPT);

  test("the current version, or no version at all, is kept a year; any other version is asked about again", () => {
    expect(
      getStaticCacheControl({ filePath: FILE, version: versionOf(SCRIPT) }),
    ).toBe(STATIC_FILE_CACHE_CONTROL);
    expect(getStaticCacheControl({ filePath: FILE, version: undefined })).toBe(
      STATIC_FILE_CACHE_CONTROL,
    );

    for (const version of ["000000000000", "", ["a", "b"], 42]) {
      expect(getStaticCacheControl({ filePath: FILE, version })).toBe(
        STALE_STATIC_FILE_CACHE_CONTROL,
      );
    }
    expect(STATIC_FILE_CACHE_CONTROL).toBe("public,max-age=31536000,immutable");
    expect(STALE_STATIC_FILE_CACHE_CONTROL).toBe("public, max-age=0");
  });

  describe("as Routes.ts answers a request for it", () => {
    let server: http.Server;
    let origin: string = "";

    beforeAll(async () => {
      const app: ExpressApplication = createExpressApp();

      app.use(
        PrecompressedFiles.getStaticFilesHandler({
          root: STATIC_FOLDER,
          setHeaders: (res: ExpressResponse, filePath: string): void => {
            res.setHeader(
              "Cache-Control",
              getStaticCacheControl({
                filePath: filePath,
                version: res.req?.query?.["v"],
              }),
            );
          },
        }),
      );
      server = http.createServer(app);
      await new Promise<void>((resolve: () => void) => {
        server.listen(0, "127.0.0.1", resolve);
      });
      origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
    });

    afterAll(async () => {
      server.closeAllConnections();
      await new Promise<void>((resolve: () => void) => {
        server.close(() => {
          resolve();
        });
      });
    });

    test.each([
      ["the address a page links", "?v=VERSION", STATIC_FILE_CACHE_CONTROL],
      [
        "an earlier release's address",
        "?v=000000000000",
        STALE_STATIC_FILE_CACHE_CONTROL,
      ],
      ["the plain address", "", STATIC_FILE_CACHE_CONTROL],
    ])("%s", async (_name: string, query: string, cacheControl: string) => {
      const response: globalThis.Response = await fetch(
        `${origin}${SCRIPT}${query.replace("VERSION", versionOf(SCRIPT))}`,
      );
      const body: string = await response.text();

      expect(response.status).toBe(200);
      expect(response.headers.get("cache-control")).toBe(cacheControl);
      // The file as it is now, whichever address asked.
      expect(body).toBe(fs.readFileSync(FILE, "utf-8"));
    });
  });
});
