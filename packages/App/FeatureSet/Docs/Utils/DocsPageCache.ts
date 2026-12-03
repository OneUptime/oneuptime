import InMemoryLruCache from "Common/Server/Infrastructure/InMemoryLruCache";
import { IsDevelopment } from "Common/Server/EnvironmentConfig";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import { DocsSiteLinks } from "Common/Types/HelpAndSupport/HelpAndSupport";
import crypto from "crypto";

/*
 * A DOCS PAGE, RENDERED ONCE (#12397).
 *
 * A docs page is the same for every reader of its language: its Markdown,
 * the nav and the views are baked into the image. Every view used to read
 * the Markdown from disk again (probing up to three paths), parse it with
 * marked, run the localization passes over the HTML and render the layout
 * with the whole localized nav: several milliseconds of CPU, on the pods
 * that answer the API, for pages that crawlers and readers ask for again
 * and again. Nothing it was sent with let a browser or a CDN keep it.
 *
 * Now each process renders a page once for each combination of the things
 * it is drawn with besides its address: the server's Help and Support links
 * as this reader gets them, where "Was this page helpful?" answers go, and
 * whether a search that finds nothing is reported. They are part of the
 * key, so a change to any of them shows on the next view.
 * A kept page is sent as the bytes it was rendered to, with an ETag, and a
 * browser that already has it gets a 304.
 *
 * Who may keep it:
 *   - a page that shows the server's own chat link, which only a signed-in
 *     reader gets: that reader's browser, asking each time;
 *   - any other page: anyone, for five minutes, then for a day stale while a
 *     fresh copy is fetched. A change to the server's Help and Support links
 *     or to where answers go reaches those copies within five minutes.
 *
 * Each process keeps its own pages, at most DOCS_PAGE_CACHE_MAX_BYTES of
 * them (the least recently read go first), for DOCS_PAGE_CACHE_TTL_MS, so a
 * Markdown file edited under `npm run dev` shows within seconds there.
 */

export interface KeptDocsPage {
  // The page's HTML, encoded once: each view sends these bytes as they are.
  body: Buffer;
  // A strong validator: the page's content, hashed.
  etag: string;
  // Whether a browser or CDN that is not this reader's may keep it.
  isShared: boolean;
}

// What a page is drawn with besides its address.
export interface DocsPageKey {
  lang: string;
  // The page under /docs/<lang>/: "monitor/website-monitor".
  page: string;
  helpLinks: DocsSiteLinks | null;
  feedbackMode: string;
  // Whether a search that finds nothing is reported (#7207).
  isSearchReported: boolean;
}

export const DOCS_PAGE_CACHE_MAX_BYTES: number = 64 * 1024 * 1024;

// The largest page kept; a bigger one is rendered for each view, as before.
export const DOCS_PAGE_CACHE_MAX_PAGE_BYTES: number = 4 * 1024 * 1024;

export const DOCS_PAGE_CACHE_TTL_MS: number = IsDevelopment
  ? 5 * 1000
  : 60 * 60 * 1000;

export const DOCS_PAGE_SHARED_CACHE_CONTROL: string =
  "public, max-age=300, stale-while-revalidate=86400";

export const DOCS_PAGE_PER_READER_CACHE_CONTROL: string = "private, no-cache";

const pages: InMemoryLruCache<KeptDocsPage> =
  new InMemoryLruCache<KeptDocsPage>(() => {
    return {
      maxEntries: 20000,
      maxBytes: DOCS_PAGE_CACHE_MAX_BYTES,
      maxEntryBytes: DOCS_PAGE_CACHE_MAX_PAGE_BYTES,
      sizeOf: (page: KeptDocsPage): number => {
        return page.body.length + page.etag.length * 2;
      },
    };
  });

// Whether a page drawn with these links shows a chat link only its reader gets.
const isPerReader: (helpLinks: DocsSiteLinks | null) => boolean = (
  helpLinks: DocsSiteLinks | null,
): boolean => {
  return Boolean(helpLinks?.chat && !helpLinks.chat.isOneUptime);
};

export default class DocsPageCache {
  public static keyOf(key: DocsPageKey): string {
    return JSON.stringify([
      key.lang,
      key.page,
      key.helpLinks,
      key.feedbackMode,
      key.isSearchReported,
    ]);
  }

  public static get(key: string): KeptDocsPage | undefined {
    return pages.get(key);
  }

  // Keeps a page rendered for this key, and returns it as it is sent.
  public static keep(data: {
    key: string;
    html: string;
    helpLinks: DocsSiteLinks | null;
  }): KeptDocsPage {
    const body: Buffer = Buffer.from(data.html, "utf8");
    const page: KeptDocsPage = {
      body: body,
      etag: `"${crypto
        .createHash("sha256")
        .update(body)
        .digest("base64url")
        .slice(0, 32)}"`,
      isShared: !isPerReader(data.helpLinks),
    };

    pages.set(data.key, page, DOCS_PAGE_CACHE_TTL_MS);

    return page;
  }

  // Sends a page, or 304 to a browser whose copy is this one.
  public static send(
    req: ExpressRequest,
    res: ExpressResponse,
    page: KeptDocsPage,
  ): void {
    res.setHeader("ETag", page.etag);
    res.setHeader(
      "Cache-Control",
      page.isShared
        ? DOCS_PAGE_SHARED_CACHE_CONTROL
        : DOCS_PAGE_PER_READER_CACHE_CONTROL,
    );

    // req.fresh compares If-None-Match with the ETag just set.
    if (req.fresh) {
      res.status(304).end();
      return;
    }

    res.type("html").send(page.body);
  }

  // Tests start from an empty cache.
  public static clear(): void {
    pages.clear();
  }
}
