import APIReferenceFeatureSet from "../../../FeatureSet/APIReference/Index";
import { flattenNavigation } from "../../../FeatureSet/APIReference/Utils/Navigation";
import {
  REFERENCE_SEARCH_INDEX_CACHE_CONTROL,
  getNavigationForLanguage,
} from "../../../FeatureSet/APIReference/Utils/RenderContext";
import { RawAnswer, rawRequest, textOf } from "../../Utils/RawHttp";
import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import { afterAll, beforeAll, describe, expect, it, jest } from "@jest/globals";
import { AddressInfo } from "net";
import { createServer, Server } from "http";
import type * as Path from "path";

/*
 * AN API REFERENCE PAGE SENDS ITS NAVIGATION ONCE AND LOADS ITS SEARCH INDEX
 * LAZILY (#12112), through the reference's real routes, services and views.
 *
 * Before #12112, every API Reference page shipped its 555-resource navigation
 * twice (desktop sidebar + mobile drawer copy) and inlined the full JSON search
 * index on every page: a short guide like /reference/en/authentication was
 * 1.38 MB of HTML (144 KB gzipped) and /reference/en/monitor was 2.28 MB.
 *
 * Now the navigation is rendered once in #reference-sidebar (the mobile drawer
 * borrows that same <nav> while open), and the command palette fetches the
 * cached, pre-gzipped JSON index from /reference/search-index/<lang>.json on
 * first open. These tests pin both the structural invariants and the HTML
 * payload budgets so duplicate navigation or an inline search index can never
 * creep back in.
 */

jest.mock("../../../FeatureSet/APIReference/Utils/Config", () => {
  const path: typeof Path = jest.requireActual("path") as typeof Path;
  const root: string = path.resolve(
    __dirname,
    "../../../FeatureSet/APIReference",
  );
  return {
    ViewsPath: path.join(root, "views"),
    StaticPath: path.join(root, "Static"),
    CodeExamplesPath: path.join(root, "CodeExamples"),
  };
});

/*
 * Payload budgets with comfortable headroom above the post-#12112 sizes
 * (~607 KB raw / ~93 KB gz for authentication, ~719 KB for introduction,
 * ~1.51 MB for monitor, ~554 KB for 404) while sitting well below the
 * pre-#12112 sizes (~1.38 MB / ~144 KB gz, ~1.49 MB, ~2.28 MB, ~1.32 MB).
 */
const AUTH_GUIDE_RAW_BUDGET_BYTES: number = 720_000;
const AUTH_GUIDE_GZIP_BUDGET_BYTES: number = 110_000;
const INTRODUCTION_RAW_BUDGET_BYTES: number = 850_000;
const MONITOR_RAW_BUDGET_BYTES: number = 1_750_000;
const NOT_FOUND_RAW_BUDGET_BYTES: number = 680_000;

const AUTH_PAGES: Array<string> = [
  "/reference/en/authentication",
  "/reference/de/authentication",
  "/reference/fa/authentication",
];

const NAV_ROOT_OPEN: RegExp = /<div class="ref-nav-root" data-ref-nav-root>/g;
const SIDEBAR_OPEN: RegExp = /<nav id="reference-sidebar"(?=[\s>])/g;
const MONITOR_NAV_LINK: RegExp = /data-nav-slug="monitor"/g;
const FILTER_INPUT_ID: RegExp = /id="sidebar-nav-filter"/g;
const SEARCH_CONFIG_SCRIPT: RegExp =
  /<script id="reference-search-config" type="application\/json">([\s\S]*?)<\/script>/;

let server: Server;
let origin: string;

beforeAll(async () => {
  const app: ExpressApplication = Express.getExpressApp();
  app.set("view engine", "ejs");
  // Match StartServer.ts: disable Express's default weak ETag.
  app.set("etag", false);
  await APIReferenceFeatureSet.init();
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

const countMatches: (haystack: string, pattern: RegExp) => number = (
  haystack: string,
  pattern: RegExp,
): number => {
  return Array.from(haystack.matchAll(pattern)).length;
};

describe("HTML payload budgets (#12112)", () => {
  it.each(AUTH_PAGES)(
    "%s stays well under the pre-#12112 1.38 MB size, raw and gzipped",
    async (address: string) => {
      const plain: RawAnswer = await rawRequest(origin, address);
      const gzipped: RawAnswer = await rawRequest(origin, address, {
        headers: { "accept-encoding": "gzip" },
      });

      expect(plain.status).toBe(200);
      expect(gzipped.status).toBe(200);
      expect(gzipped.headers["content-encoding"]).toBe("gzip");
      expect(plain.bytes.length).toBeLessThanOrEqual(
        AUTH_GUIDE_RAW_BUDGET_BYTES,
      );
      expect(gzipped.bytes.length).toBeLessThanOrEqual(
        AUTH_GUIDE_GZIP_BUDGET_BYTES,
      );
    },
  );

  it("keeps the introduction, monitor resource page and 404 within budget", async () => {
    const intro: RawAnswer = await rawRequest(
      origin,
      "/reference/en/introduction",
    );
    const monitor: RawAnswer = await rawRequest(
      origin,
      "/reference/en/monitor",
    );
    const notFound: RawAnswer = await rawRequest(
      origin,
      "/reference/en/no-such-page",
    );

    expect(intro.status).toBe(200);
    expect(intro.bytes.length).toBeLessThanOrEqual(
      INTRODUCTION_RAW_BUDGET_BYTES,
    );

    expect(monitor.status).toBe(200);
    expect(monitor.bytes.length).toBeLessThanOrEqual(MONITOR_RAW_BUDGET_BYTES);

    expect(notFound.status).toBe(404);
    expect(notFound.bytes.length).toBeLessThanOrEqual(
      NOT_FOUND_RAW_BUDGET_BYTES,
    );
  });
});

describe("single navigation and no inline search index on live pages", () => {
  it.each([
    ["/reference/en/authentication", "en", 200],
    ["/reference/de/authentication", "de", 200],
    ["/reference/fa/authentication", "fa", 200],
    ["/reference/en/monitor", "en", 200],
    ["/reference/en/no-such-page", "en", 404],
  ])(
    "%s renders the navigation once and references /reference/search-index/%s.json instead of inlining it",
    async (address: string, lang: string, expectedStatus: number) => {
      const response: globalThis.Response = await fetch(`${origin}${address}`);
      const html: string = await response.text();

      expect(response.status).toBe(expectedStatus);

      // Navigation is drawn once, in #reference-sidebar, never duplicated in the drawer.
      expect(countMatches(html, SIDEBAR_OPEN)).toBe(1);
      expect(countMatches(html, NAV_ROOT_OPEN)).toBe(1);
      expect(countMatches(html, MONITOR_NAV_LINK)).toBe(1);
      expect(countMatches(html, FILTER_INPUT_ID)).toBe(1);
      expect(html).not.toContain("drawer-nav-filter");
      expect(html).toContain(
        '<div id="mobile-menu-nav" data-mobile-menu-nav class="flex min-h-0 flex-1 flex-col"></div>',
      );

      // Search index is never embedded inline in HTML.
      expect(html).not.toContain('id="reference-search-index"');

      const configMatch: RegExpMatchArray | null =
        html.match(SEARCH_CONFIG_SCRIPT);
      expect(configMatch).not.toBeNull();
      expect(JSON.parse(configMatch![1]!)).toEqual({
        lang: lang,
        indexUrl: `/reference/search-index/${lang}.json`,
      });
    },
  );
});

describe("cacheable per-language search index endpoint", () => {
  it("serves gzipped and plain JSON with strong ETags, Vary, and Cache-Control", async () => {
    const plain: RawAnswer = await rawRequest(
      origin,
      "/reference/search-index/en.json",
    );
    const gzipped: RawAnswer = await rawRequest(
      origin,
      "/reference/search-index/en.json",
      {
        headers: { "accept-encoding": "gzip, deflate, br" },
      },
    );

    expect(plain.status).toBe(200);
    expect(plain.headers["content-encoding"]).toBeUndefined();
    expect(plain.headers["content-type"]).toBe(
      "application/json; charset=utf-8",
    );
    expect(plain.headers["cache-control"]).toBe(
      REFERENCE_SEARCH_INDEX_CACHE_CONTROL,
    );
    expect(String(plain.headers["vary"]).toLowerCase()).toContain(
      "accept-encoding",
    );
    expect(plain.headers["etag"]).toMatch(/^"[A-Za-z0-9_-]{32}"$/);

    expect(gzipped.status).toBe(200);
    expect(gzipped.headers["content-encoding"]).toBe("gzip");
    expect(gzipped.headers["content-type"]).toBe(
      "application/json; charset=utf-8",
    );
    expect(gzipped.headers["cache-control"]).toBe(
      REFERENCE_SEARCH_INDEX_CACHE_CONTROL,
    );
    expect(gzipped.headers["etag"]).toBe(
      String(plain.headers["etag"]).replace(/"$/, '-gzip"'),
    );
    expect(gzipped.bytes.length).toBeLessThan(plain.bytes.length / 4);

    // Both encodings decode to the exact same payload covering every page in the nav.
    const plainJson: string = textOf(plain);
    const gzippedJson: string = textOf(gzipped);
    expect(gzippedJson).toBe(plainJson);

    const parsed: {
      lang: string;
      entries: Array<{
        name: string;
        slug: string;
        section: string;
        sectionId: string;
        description: string;
        apiPath: string;
        url: string;
      }>;
    } = JSON.parse(plainJson) as never;

    expect(parsed.lang).toBe("en");
    expect(parsed.entries.length).toBe(
      flattenNavigation(getNavigationForLanguage("en")).length,
    );

    const monitor:
      | {
          name: string;
          slug: string;
          sectionId: string;
          apiPath: string;
          url: string;
        }
      | undefined = parsed.entries.find((entry: { slug: string }) => {
      return entry.slug === "monitor";
    });
    expect(monitor).toBeDefined();
    expect(monitor?.apiPath).toContain("/api/");
    expect(monitor?.url).toBe("/reference/en/monitor");
  });

  it("answers conditional If-None-Match requests with 304 Not Modified and no body", async () => {
    const first: RawAnswer = await rawRequest(
      origin,
      "/reference/search-index/en.json",
      {
        headers: { "accept-encoding": "gzip" },
      },
    );
    const etag: string = String(first.headers["etag"]);

    for (const headerValue of [etag, `W/${etag}`, `"other", ${etag}`]) {
      const notModified: RawAnswer = await rawRequest(
        origin,
        "/reference/search-index/en.json",
        {
          headers: {
            "accept-encoding": "gzip",
            "if-none-match": headerValue,
            "cache-control": "max-age=0",
          },
        },
      );

      expect(notModified.status).toBe(304);
      expect(notModified.bytes.length).toBe(0);
      expect(notModified.headers["etag"]).toBe(etag);
      expect(notModified.headers["cache-control"]).toBe(
        REFERENCE_SEARCH_INDEX_CACHE_CONTROL,
      );
    }

    // Mismatched ETag gets a fresh 200 with the full body.
    const mismatch: RawAnswer = await rawRequest(
      origin,
      "/reference/search-index/en.json",
      {
        headers: {
          "accept-encoding": "gzip",
          "if-none-match": '"different-etag"',
          "cache-control": "max-age=0",
        },
      },
    );
    expect(mismatch.status).toBe(200);
    expect(mismatch.bytes.length).toBe(first.bytes.length);

    // Hard reload (Cache-Control: no-cache) bypasses 304 and gets 200.
    const hardReload: RawAnswer = await rawRequest(
      origin,
      "/reference/search-index/en.json",
      {
        headers: {
          "accept-encoding": "gzip",
          "if-none-match": etag,
          "cache-control": "no-cache",
        },
      },
    );
    expect(hardReload.status).toBe(200);
    expect(hardReload.bytes.length).toBe(first.bytes.length);
  });

  it("serves distinct localized payloads and ETags per language and 404 for unknown languages", async () => {
    const english: RawAnswer = await rawRequest(
      origin,
      "/reference/search-index/en.json",
    );
    const german: RawAnswer = await rawRequest(
      origin,
      "/reference/search-index/de.json",
    );
    const persian: RawAnswer = await rawRequest(
      origin,
      "/reference/search-index/fa.json",
    );
    const unknown: RawAnswer = await rawRequest(
      origin,
      "/reference/search-index/klingon.json",
    );

    expect(english.status).toBe(200);
    expect(german.status).toBe(200);
    expect(persian.status).toBe(200);
    expect(german.headers["etag"]).not.toBe(english.headers["etag"]);
    expect(persian.headers["etag"]).not.toBe(english.headers["etag"]);

    const parsedDe: { lang: string; entries: Array<{ url: string }> } =
      JSON.parse(textOf(german)) as never;
    const parsedFa: { lang: string; entries: Array<{ url: string }> } =
      JSON.parse(textOf(persian)) as never;

    expect(parsedDe.lang).toBe("de");
    expect(
      parsedDe.entries.every((entry: { url: string }) => {
        return entry.url.startsWith("/reference/de/");
      }),
    ).toBe(true);

    expect(parsedFa.lang).toBe("fa");
    expect(
      parsedFa.entries.every((entry: { url: string }) => {
        return entry.url.startsWith("/reference/fa/");
      }),
    ).toBe(true);

    expect(unknown.status).toBe(404);
    expect(JSON.parse(textOf(unknown))).toEqual({
      error: "Unsupported language",
    });
  });
});
