import DocsSitePageCache, { KeptPage } from "../../../Utils/DocsSitePageCache";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import { DocsSiteLinks } from "Common/Types/HelpAndSupport/HelpAndSupport";

/*
 * AN API REFERENCE PAGE, RENDERED ONCE (#12397).
 *
 * Every view of a reference page built it again: a resource's page read its
 * model's columns by reflection, generated its code examples for every
 * operation in eleven languages, and rendered 1-2 MB of HTML - the whole
 * navigation, twice, and the search index - on the pods that answer the
 * API, for pages that crawlers and readers ask for again and again. Its
 * example ids were drawn at random on every view, so no two views of a page
 * were the same bytes, and nothing it was sent with let a browser or a CDN
 * keep it.
 *
 * Now each process renders a page once for its language, its address and
 * the server's Help and Support links as this reader gets them (the top
 * bar's Slack, Support and GitHub, and the footer's GitHub), and keeps it,
 * gzipped, with an ETag (Utils/DocsSitePageCache.ts). A change to the links
 * shows on the next view: they are read before the cache is. Everything
 * else a page shows is fixed for the life of the process.
 *
 * At most REFERENCE_PAGE_CACHE_MAX_BYTES of gzipped pages are kept in each
 * process, the least recently read going first.
 */

// What a page is drawn with besides what is fixed for the process.
export interface ReferencePageKey {
  lang: string;
  // The page under /reference/<lang>/: "monitor", "introduction".
  page: string;
  helpLinks: DocsSiteLinks | null;
}

export const REFERENCE_PAGE_CACHE_MAX_BYTES: number = 64 * 1024 * 1024;

// The largest gzipped page kept; a bigger one is rendered for each view.
export const REFERENCE_PAGE_CACHE_MAX_PAGE_BYTES: number = 4 * 1024 * 1024;

const pages: DocsSitePageCache = new DocsSitePageCache({
  maxBytes: REFERENCE_PAGE_CACHE_MAX_BYTES,
  maxPageBytes: REFERENCE_PAGE_CACHE_MAX_PAGE_BYTES,
});

// What Express hands a rendered view to.
type RenderCallback = (error: Error, html: string) => void;

// What a service renders its page with that names the page (RenderContext.ts).
interface RenderedPageContext {
  lang?: unknown;
  currentPage?: unknown;
  helpLinks?: DocsSiteLinks | null;
}

export default class ReferencePageCache {
  public static keyOf(key: ReferencePageKey): string {
    return JSON.stringify([key.lang, key.page, key.helpLinks]);
  }

  public static get(key: string): KeptPage | undefined {
    return pages.get(key);
  }

  public static send(
    req: ExpressRequest,
    res: ExpressResponse,
    page: KeptPage,
  ): Promise<void> {
    return pages.send(req, res, page);
  }

  /*
   * Has the page a service renders for this response - with res.render, as
   * any view - kept for its key and sent from here. The key is read from
   * what the page was rendered with (RenderContext.ts: its language, its
   * address and its links), so a page is kept for what it shows. A page
   * rendered with any status but 200 - one the reference does not have - is
   * sent as it was, and not kept.
   */
  public static keepWhatIsRendered(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): void {
    const render: ExpressResponse["render"] = res.render.bind(res);

    res.render = ((
      view: string,
      options?: Record<string, unknown> | RenderCallback,
      callback?: RenderCallback,
    ): void => {
      // A caller that takes the HTML itself gets it as it would.
      if (typeof options === "function" || callback) {
        return render(view, options as Record<string, unknown>, callback);
      }

      render(view, options, (error: Error, html: string): void => {
        if (error) {
          return next(error);
        }

        const context: RenderedPageContext = (options ||
          {}) as RenderedPageContext;

        if (
          res.statusCode !== 200 ||
          typeof context.lang !== "string" ||
          typeof context.currentPage !== "string" ||
          !context.currentPage
        ) {
          res.send(html);
          return;
        }

        const helpLinks: DocsSiteLinks | null = context.helpLinks || null;

        pages
          .keep({
            key: ReferencePageCache.keyOf({
              lang: context.lang,
              page: context.currentPage,
              helpLinks: helpLinks,
            }),
            html: html || "",
            helpLinks: helpLinks,
          })
          .then((page: KeptPage): Promise<void> => {
            return pages.send(req, res, page);
          })
          .catch(next);
      });
    }) as ExpressResponse["render"];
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
