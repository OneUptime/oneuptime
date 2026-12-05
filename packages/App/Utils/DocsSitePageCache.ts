import InMemoryLruCache from "Common/Server/Infrastructure/InMemoryLruCache";
import { IsDevelopment } from "Common/Server/EnvironmentConfig";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import PrecompressedFiles from "Common/Server/Utils/PrecompressedFiles";
import { DocsSiteLinks } from "Common/Types/HelpAndSupport/HelpAndSupport";
import crypto from "crypto";
import { promisify } from "util";
import zlib from "zlib";

/*
 * A PAGE OF THE DOCS SITE, RENDERED ONCE AND KEPT GZIPPED (#12397).
 *
 * A docs page (/docs) and an API reference page (/reference) are the same
 * for every reader of their language: what they show is baked into the
 * image, and the few settings they are drawn with besides their address are
 * part of each one's key (Docs/Utils/DocsPageCache.ts,
 * APIReference/Utils/ReferencePageCache.ts). Each process renders a page
 * once for its key and keeps it here:
 *
 *   - gzipped, once, at zlib's default level: a tenth of the memory. An API
 *     reference page is 1.3-2.2 MB of HTML, its navigation mostly, and
 *     200 KB gzipped; level 9 saves 1% more and takes twice as long;
 *   - sent as those bytes, with Content-Encoding: gzip, to a reader that
 *     takes gzip - every browser does, and nginx passes the browser's
 *     Accept-Encoding through - which nginx then passes on as they are,
 *     where it gzipped the page again on every view, at level 5;
 *   - gunzipped, off the event loop, for a reader that takes no gzip;
 *   - with an ETag, the hash of the page's HTML, and 304 for a browser whose
 *     copy it is. A strong ETag names one set of bytes, so the gzipped
 *     page's says so ("-gzip").
 *
 * Every answer says Vary: Accept-Encoding, so a shared cache hands the
 * gzipped page only to those that take it.
 *
 * Who may keep it:
 *   - a page drawn with the server's own chat link, which only a signed-in
 *     reader gets: that reader's browser, asking each time;
 *   - any other page: anyone, for five minutes, then for a day stale while a
 *     fresh copy is fetched. A change to the server's Help and Support links
 *     reaches those copies within five minutes.
 *
 * A page is kept for DOCS_SITE_PAGE_TTL_MS: an hour, and five seconds under
 * `npm run dev`, so an edit shows within seconds there.
 */

export interface KeptPage {
  // The page's HTML, gzipped once: each view sends these bytes as they are.
  gzip: Buffer;
  // The page's HTML, hashed: its ETag, gzipped or not (etagOf).
  hash: string;
  // Whether a browser or CDN that is not this reader's may keep it.
  isShared: boolean;
}

export interface DocsSitePageCacheLimits {
  // At most how many gzipped bytes, every page's together.
  maxBytes: number;
  // The largest gzipped page kept; a bigger one is rendered for each view.
  maxPageBytes: number;
}

export const DOCS_SITE_PAGE_TTL_MS: number = IsDevelopment
  ? 5 * 1000
  : 60 * 60 * 1000;

export const DOCS_SITE_PAGE_SHARED_CACHE_CONTROL: string =
  "public, max-age=300, stale-while-revalidate=86400";

export const DOCS_SITE_PAGE_PER_READER_CACHE_CONTROL: string =
  "private, no-cache";

// A page's ETag: of its HTML as it is, or as it is sent gzipped.
export const etagOf: (page: KeptPage, isGzipped: boolean) => string = (
  page: KeptPage,
  isGzipped: boolean,
): string => {
  return isGzipped ? `"${page.hash}-gzip"` : `"${page.hash}"`;
};

/*
 * Whether a page drawn with these links shows a chat link only its reader
 * gets: the server's own chat, which only a signed-in reader is shown.
 */
export const isDrawnForItsReader: (
  helpLinks: DocsSiteLinks | null,
) => boolean = (helpLinks: DocsSiteLinks | null): boolean => {
  return Boolean(helpLinks?.chat && !helpLinks.chat.isOneUptime);
};

// A view rendered to its HTML, with the response's locals, and not sent.
export const renderView: (
  res: ExpressResponse,
  view: string,
  data: Record<string, unknown>,
) => Promise<string> = (
  res: ExpressResponse,
  view: string,
  data: Record<string, unknown>,
): Promise<string> => {
  return new Promise<string>(
    (resolve: (html: string) => void, reject: (error: Error) => void) => {
      res.render(view, data, (error: Error | null, html?: string): void => {
        if (error) {
          reject(error);
          return;
        }

        resolve(html || "");
      });
    },
  );
};

const gzip: (body: Buffer) => Promise<Buffer> = promisify(zlib.gzip);
const gunzip: (body: Buffer) => Promise<Buffer> = promisify(zlib.gunzip);

export default class DocsSitePageCache {
  private readonly pages: InMemoryLruCache<KeptPage>;

  public constructor(limits: DocsSitePageCacheLimits) {
    this.pages = new InMemoryLruCache<KeptPage>(() => {
      return {
        maxEntries: 20000,
        maxBytes: limits.maxBytes,
        maxEntryBytes: limits.maxPageBytes,
        sizeOf: (page: KeptPage): number => {
          return page.gzip.length + page.hash.length * 2;
        },
      };
    });
  }

  public get(key: string): KeptPage | undefined {
    return this.pages.get(key);
  }

  // Keeps a page rendered for this key, and returns it as it is sent.
  public async keep(data: {
    key: string;
    html: string;
    helpLinks: DocsSiteLinks | null;
  }): Promise<KeptPage> {
    const body: Buffer = Buffer.from(data.html, "utf8");
    const page: KeptPage = {
      gzip: await gzip(body),
      hash: crypto
        .createHash("sha256")
        .update(body)
        .digest("base64url")
        .slice(0, 32),
      isShared: !isDrawnForItsReader(data.helpLinks),
    };

    this.pages.set(data.key, page, DOCS_SITE_PAGE_TTL_MS);

    return page;
  }

  // Sends a page, or 304 to a browser whose copy is this one.
  public async send(
    req: ExpressRequest,
    res: ExpressResponse,
    page: KeptPage,
  ): Promise<void> {
    const isGzipped: boolean = PrecompressedFiles.acceptedEncodings(
      req.headers["accept-encoding"],
    ).includes("gzip");

    // What is sent depends on the request's Accept-Encoding.
    res.vary("Accept-Encoding");
    res.setHeader("ETag", etagOf(page, isGzipped));
    res.setHeader(
      "Cache-Control",
      page.isShared
        ? DOCS_SITE_PAGE_SHARED_CACHE_CONTROL
        : DOCS_SITE_PAGE_PER_READER_CACHE_CONTROL,
    );

    // req.fresh compares If-None-Match with the ETag just set.
    if (req.fresh) {
      res.status(304).end();
      return;
    }

    res.type("html");

    if (isGzipped) {
      res.setHeader("Content-Encoding", "gzip");
      res.send(page.gzip);
      return;
    }

    res.send(await gunzip(page.gzip));
  }

  // How many pages, and gzipped bytes of them, are kept.
  public size(): { entries: number; bytes: number } {
    return this.pages.size();
  }

  // Tests start from an empty cache.
  public clear(): void {
    this.pages.clear();
  }
}
