import DocsSitePageCache, {
  DOCS_SITE_PAGE_PER_READER_CACHE_CONTROL,
  DOCS_SITE_PAGE_SHARED_CACHE_CONTROL,
  DOCS_SITE_PAGE_TTL_MS,
  KeptPage,
} from "../../../Utils/DocsSitePageCache";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import { DocsSiteLinks } from "Common/Types/HelpAndSupport/HelpAndSupport";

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
 *
 * A kept page is gzipped, sent as those bytes to a browser that takes gzip,
 * with an ETag, and a browser that already has it gets a 304; who may keep
 * it is the docs site's rule (App/Utils/DocsSitePageCache.ts). Each process
 * keeps at most DOCS_PAGE_CACHE_MAX_BYTES of gzipped pages (the least
 * recently read go first), each for DOCS_PAGE_CACHE_TTL_MS, so a Markdown
 * file edited under `npm run dev` shows within seconds there.
 */

export type KeptDocsPage = KeptPage;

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

// The largest gzipped page kept; a bigger one is rendered for each view, as before.
export const DOCS_PAGE_CACHE_MAX_PAGE_BYTES: number = 4 * 1024 * 1024;

export const DOCS_PAGE_CACHE_TTL_MS: number = DOCS_SITE_PAGE_TTL_MS;

export const DOCS_PAGE_SHARED_CACHE_CONTROL: string =
  DOCS_SITE_PAGE_SHARED_CACHE_CONTROL;

export const DOCS_PAGE_PER_READER_CACHE_CONTROL: string =
  DOCS_SITE_PAGE_PER_READER_CACHE_CONTROL;

const pages: DocsSitePageCache = new DocsSitePageCache({
  maxBytes: DOCS_PAGE_CACHE_MAX_BYTES,
  maxPageBytes: DOCS_PAGE_CACHE_MAX_PAGE_BYTES,
});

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
  }): Promise<KeptDocsPage> {
    return pages.keep(data);
  }

  // Sends a page, or 304 to a browser whose copy is this one.
  public static send(
    req: ExpressRequest,
    res: ExpressResponse,
    page: KeptDocsPage,
  ): Promise<void> {
    return pages.send(req, res, page);
  }

  // How many pages, and gzipped bytes of them, are kept.
  public static size(): { entries: number; bytes: number } {
    return pages.size();
  }

  // Tests start from an empty cache.
  public static clear(): void {
    pages.clear();
  }
}
