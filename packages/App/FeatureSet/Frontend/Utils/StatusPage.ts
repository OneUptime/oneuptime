import StatusPageAPI, {
  PUBLIC_STATUS_PAGE_RSS_CACHE_CONTROL,
} from "Common/Server/API/StatusPageAPI";
import { StatusPageApiRoute } from "Common/ServiceRoute";
import ProductBrandingText from "Common/Server/Utils/ProductBrandingText";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import Response from "Common/Server/Utils/Response";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import applyStatusPageRobotsHeader from "Common/Server/Utils/StatusPageSearchEngineIndexing";
import applyPublicPageNotFound, {
  PUBLIC_PAGE_NOT_FOUND,
  PublicPageNotFound,
} from "Common/Server/Utils/PublicPageNotFound";
import StatusPageRssFeed, {
  StatusPageRssShownLists,
} from "Common/Server/Utils/StatusPage/StatusPageRssFeed";
import {
  SEARCH_ENGINE_INDEXING_FLAG_NAME,
  isSearchEngineIndexingAllowed,
  isStatusPagePreviewPath,
} from "Common/Types/StatusPage/SearchEngineIndexing";
import StatusPageTheme, {
  parseStatusPageTheme,
  STATUS_PAGE_THEME_COLUMN,
} from "Common/Types/StatusPage/StatusPageTheme";
import StatusPageVisualTheme, {
  parseStatusPageVisualTheme,
  STATUS_PAGE_VISUAL_THEME_COLUMN,
} from "Common/Types/StatusPage/StatusPageVisualTheme";
import {
  canServeStatusPageCustomizations,
  isPrimaryStatusPageHost,
  normalizeStatusPageRequestHost,
} from "Common/Server/Utils/StatusPageCustomizationAccess";
import { createHash } from "crypto";

export interface StatusPageData {
  id: string;
  title: string;
  description: string;
  faviconUrl: string;
  /*
   * False on a preview URL, and on a custom domain whose owner turned
   * indexing off. See Common/Types/StatusPage/SearchEngineIndexing.ts for
   * why anything else - including an unreachable /seo API - reads as
   * indexable on a custom domain.
   */
  isSearchEngineIndexingEnabled: boolean;
  /*
   * Light, Dark or System, as the /seo API reads the page's column; Light
   * when it did not say (Types/StatusPage/StatusPageTheme). The page's HTML
   * is sent in it, so a dark page is dark before its first paint.
   */
  theme: StatusPageTheme;
  visualTheme: StatusPageVisualTheme;
  /*
   * The language first-time visitors read the page in, as the /seo API
   * reads the page's column; null when it did not say. The page's HTML is
   * sent with it, and with the way it is read: a Persian page is laid out
   * right to left before its first paint.
   */
  defaultLanguage: string | null;
  /*
   * Whether the page has header or footer HTML, or JavaScript, of its own:
   * where that code is served, the page loads Tailwind's runtime, which
   * styles the classes it writes (Frontend/Index.ts, #12407). Not set, or
   * false, when the lookup did not say: the standalone status page server
   * (StatusPage/Serve.ts) does not ask, and its pages load the runtime.
   */
  hasCustomCode?: boolean | undefined;
  /*
   * The classes that code writes (StatusPageCustomCodeClasses, #12502):
   * where the status page app's stylesheet holds every one, the page links
   * it alone. Null, or not set, where only the runtime can tell what the
   * code styles - it has JavaScript, or HTML that can run script - or the
   * lookup did not say.
   */
  customCodeClasses?: Array<string> | null | undefined;
  /*
   * The address the page was found by, on a domain of its own; not set on a
   * preview link, which names the page by its id. The page's HTML tells the
   * app which page it is at this address (StatusPageBootstrap, #12396).
   */
  host?: string | undefined;
  /*
   * Whether anyone may read the page - public, with no allow list, single
   * sign-on or master password (StatusPageAccessRulesUtil.isOpenToEveryone)
   * - as the lookup found it. The page's HTML tells the app so, which then
   * asks for its overview alongside its settings (StatusPageBootstrap).
   * Not set, or false, when the lookup did not say.
   */
  isOpenToEveryone?: boolean | undefined;
}

/*
 * The page a request names: its data; PUBLIC_PAGE_NOT_FOUND when the status
 * page API says there is no such page - none was made, it is archived, or a
 * master admin blocked its project, which it answers alike - and the caller
 * answers 404 (PublicPageNotFound); or null when the URL names no page or the
 * page could not be looked up.
 */
export const getStatusPageData: (
  req: ExpressRequest,
) => Promise<StatusPageData | PublicPageNotFound | null> = async (
  req: ExpressRequest,
): Promise<StatusPageData | PublicPageNotFound | null> => {
  try {
    logger.debug("Getting status page data", { service: "frontend" });

    let statusPageIdOrDomain: string = "";
    let isPreview: boolean = false;

    const path: string = req.path;
    logger.debug(`Request path: ${path}`, { service: "frontend" });

    if (path && isStatusPagePreviewPath(path)) {
      statusPageIdOrDomain =
        path.split("/status-page/")[1]?.split("/")[0] || "";
      isPreview = true;
      logger.debug(`Found status page ID in URL: ${statusPageIdOrDomain}`, {
        service: "frontend",
      });
    } else {
      const host: string =
        req.hostname?.toString() || req.headers["host"]?.toString() || "";
      if (host) {
        statusPageIdOrDomain = host;
        logger.debug(
          `Found domain in request headers: ${statusPageIdOrDomain}`,
          { service: "frontend" },
        );
      }
    }

    if (!statusPageIdOrDomain) {
      logger.debug("No status page ID or domain found", {
        service: "frontend",
      });
      return null;
    }

    let statusPageId: string;
    let title: string = "Status Page";
    let description: string =
      "Status Page lets you see real-time information about the status of our services.";

    /*
     * Direct in-process cached lookup via StatusPageAPI (no HTTP self-loopback
     * inside the combined App container). Resolves an id or a custom domain
     * through the same BlockedProjectStatusPages and seoCache path as /seo.
     */
    logger.debug(
      `Reading status page SEO in-process for statusPageIdOrDomain: ${statusPageIdOrDomain}`,
      { service: "frontend" },
    );

    let seoData: JSONObject | null = null;
    let hasCustomCode: boolean = false;
    let customCodeClasses: Array<string> | null = null;
    let isOpenToEveryone: boolean = false;

    const seoResult:
      | {
          status: "ok";
          data: JSONObject;
          statusPageId: ObjectID;
          hasCustomCode?: boolean | undefined;
          customCodeClasses?: Array<string> | null | undefined;
          isOpenToEveryone?: boolean | undefined;
        }
      | { status: "not_found" }
      | { status: "error" } =
      await StatusPageAPI.getSeoByIdOrDomain(statusPageIdOrDomain);

    /*
     * Not found is an answer, not a failed lookup: the page is served as not
     * found, on a preview URL too, where the id alone could render it.
     */
    if (seoResult.status === "not_found") {
      logger.debug("The status page API knows no such page", {
        service: "frontend",
      });
      return PUBLIC_PAGE_NOT_FOUND;
    }

    if (seoResult.status === "ok") {
      seoData = seoResult.data || null;
      hasCustomCode = seoResult.hasCustomCode === true;
      customCodeClasses = Array.isArray(seoResult.customCodeClasses)
        ? seoResult.customCodeClasses
        : null;
      isOpenToEveryone = seoResult.isOpenToEveryone === true;
    }

    if (isPreview) {
      /*
       * A preview URL carries the id, so the page can still be rendered when
       * the lookup fails - it just renders with the default title. Failing
       * the render instead would take the page down over an SEO lookup.
       */
      statusPageId = statusPageIdOrDomain;
    } else {
      if (!seoData) {
        return null;
      }

      statusPageId = seoData["_id"] as string;
      if (!statusPageId) {
        logger.debug("No status page ID in response", { service: "frontend" });
        return null;
      }
    }

    title = (seoData?.["title"] as string) || title;
    description = (seoData?.["description"] as string) || description;

    return {
      id: statusPageId,
      title,
      description,
      faviconUrl: `/status-page-api/favicon/${statusPageIdOrDomain}`,
      isSearchEngineIndexingEnabled: isSearchEngineIndexingAllowed({
        path,
        indexingFlag: seoData?.[SEARCH_ENGINE_INDEXING_FLAG_NAME],
      }),
      theme: parseStatusPageTheme(seoData?.[STATUS_PAGE_THEME_COLUMN]),
      visualTheme: parseStatusPageVisualTheme(
        seoData?.[STATUS_PAGE_VISUAL_THEME_COLUMN],
      ),
      defaultLanguage: (seoData?.["defaultLanguage"] as string | null) || null,
      hasCustomCode: hasCustomCode,
      customCodeClasses: customCodeClasses,
      host: isPreview ? undefined : statusPageIdOrDomain,
      isOpenToEveryone: isOpenToEveryone,
    };
  } catch (err) {
    logger.error("Error getting status page data:", { service: "frontend" });
    logger.error(err, { service: "frontend" });
    return null;
  }
};

/*
 * Whether the status page app's stylesheet styles every class a page's own
 * code writes (#12502): it holds each of them. False where either is not
 * known - the code has JavaScript, or HTML that can run script, or no
 * stylesheet was read.
 */
export const stylesheetHoldsCustomCodeClasses: (data: {
  customCodeClasses: Array<string> | null | undefined;
  stylesheetClasses: ReadonlySet<string> | null;
}) => boolean = (data: {
  customCodeClasses: Array<string> | null | undefined;
  stylesheetClasses: ReadonlySet<string> | null;
}): boolean => {
  const stylesheetClasses: ReadonlySet<string> | null = data.stylesheetClasses;

  if (!Array.isArray(data.customCodeClasses) || !stylesheetClasses) {
    return false;
  }

  return data.customCodeClasses.every((className: string): boolean => {
    return stylesheetClasses.has(className);
  });
};

/*
 * Whether a status page's HTML loads Tailwind's runtime in place of the
 * stylesheet the status page app's build compiled (#12407). The build has
 * every class OneUptime's code writes. A page's own header and footer HTML,
 * and its JavaScript, may write any class, which only the runtime styles -
 * and they run only on the page's own domain, where its customizations are
 * served (canServeStatusPageCustomizations), never in a preview. Where the
 * stylesheet holds every class the page's HTML writes, and the page has no
 * JavaScript, the stylesheet styles it as the runtime would, and the page
 * links it alone (#12502). A page whose lookup failed may be one with code,
 * on a domain of its own: it loads the runtime, as every page did before.
 */
export const statusPageLoadsTailwindRuntime: (data: {
  req: ExpressRequest;
  statusPageData: StatusPageData | PublicPageNotFound | null;
  isPreviewPage: boolean;
  // The classes the status page app's stylesheet styles; null where none was read.
  getStylesheetClasses: () => ReadonlySet<string> | null;
}) => Promise<boolean> = async (data: {
  req: ExpressRequest;
  statusPageData: StatusPageData | PublicPageNotFound | null;
  isPreviewPage: boolean;
  getStylesheetClasses: () => ReadonlySet<string> | null;
}): Promise<boolean> => {
  if (data.isPreviewPage || data.statusPageData === PUBLIC_PAGE_NOT_FOUND) {
    return false;
  }

  if (data.statusPageData === null) {
    const host: string | null = normalizeStatusPageRequestHost(
      data.req.get("host"),
    );

    return host !== null && !isPrimaryStatusPageHost(host);
  }

  if (data.statusPageData.hasCustomCode !== true) {
    return false;
  }

  if (
    stylesheetHoldsCustomCodeClasses({
      customCodeClasses: data.statusPageData.customCodeClasses,
      stylesheetClasses: data.getStylesheetClasses(),
    })
  ) {
    return false;
  }

  return await canServeStatusPageCustomizations({
    req: data.req,
    statusPageId: new ObjectID(data.statusPageData.id),
  });
};

export const handleRSS: (
  req: ExpressRequest,
  res: ExpressResponse,
) => Promise<void> = async (
  req: ExpressRequest,
  res: ExpressResponse,
): Promise<void> => {
  try {
    const statusPageData: StatusPageData | PublicPageNotFound | null =
      await getStatusPageData(req);

    if (statusPageData === PUBLIC_PAGE_NOT_FOUND) {
      applyPublicPageNotFound(res);
      res.send("Status page not found");
      return;
    }

    if (!statusPageData) {
      res.status(404).send("Status page not found");
      return;
    }

    const { id: statusPageId, title, description } = statusPageData;

    /*
     * The feed is not HTML, so it has no <meta name="robots"> to carry the
     * owner's opt-out. The header is the only channel it has.
     */
    applyStatusPageRobotsHeader(
      res,
      statusPageData.isSearchEngineIndexingEnabled,
    );

    const isPreview: boolean = req.path.includes("/status-page/");
    const baseUrl: string = isPreview
      ? `${req.protocol}://${req.get("host")}/status-page/${statusPageId}`
      : `${req.protocol}://${req.get("host")}`;

    const feedUrl: string = `${req.protocol}://${req.get("host")}${req.path}`;

    /*
     * The page's incidents, announcements and scheduled maintenance, read
     * directly in-process via StatusPageAPI's cached list readers (zero HTTP
     * self-loopback) and dated as the page dates them (StatusPageRssFeed).
     */
    const renderFeedWithLists: (lists: StatusPageRssShownLists) => string = (
      lists: StatusPageRssShownLists,
    ): string => {
      return StatusPageRssFeed.render({
        title: title,
        description: description,
        baseUrl: baseUrl,
        feedUrl: feedUrl,
        items: StatusPageRssFeed.buildItems({
          lists: lists,
          baseUrl: baseUrl,
        }),
      });
    };

    let rssXml: string;
    let etag: string | null = null;
    let isPublicCacheable: boolean = false;

    const shown: {
      lists: StatusPageRssShownLists;
      isPublicCacheable: boolean;
    } = await StatusPageAPI.getRssShownLists({
      req: req,
      statusPageId: ObjectID.isValidUUID(statusPageId)
        ? new ObjectID(statusPageId)
        : statusPageId,
    });

    isPublicCacheable =
      shown.isPublicCacheable && ObjectID.isValidUUID(statusPageId);

    if (isPublicCacheable) {
      const pageObjectId: ObjectID = new ObjectID(statusPageId);
      const variant: string = createHash("sha256")
        .update(`${baseUrl}|${feedUrl}|${title}|${description}`, "utf8")
        .digest("hex")
        .slice(0, 16);

      const cached: { xml: string; etag: string } =
        await StatusPageAPI.getCachedPublicRssXml({
          statusPageId: pageObjectId,
          variant: variant,
          render: async (): Promise<string> => {
            return renderFeedWithLists(shown.lists);
          },
        });

      rssXml = cached.xml;
      etag = cached.etag;
    } else {
      rssXml = renderFeedWithLists(shown.lists);
    }

    if (isPublicCacheable && etag) {
      if (typeof res.removeHeader === "function") {
        res.removeHeader("Pragma");
        res.removeHeader("Expires");
      }
      res.set("Cache-Control", PUBLIC_STATUS_PAGE_RSS_CACHE_CONTROL);
      res.set("ETag", etag);

      if (Response.isETagMatched(req, etag)) {
        if (typeof res.end === "function") {
          res.status(304).end();
        } else {
          res.status(304).send("");
        }
        return;
      }
    } else {
      res.set("Cache-Control", "no-store, no-cache, must-revalidate");
    }

    res.set("Content-Type", "application/rss+xml");
    res.send(rssXml);
  } catch (err) {
    logger.error(err, { service: "frontend" });
    res.status(500).send("Internal Server Error");
  }
};

/*
 * Serves an llms.txt document for a status page so that AI agents and
 * crawlers that only issue plain GET requests can discover the
 * machine-readable endpoints of the status page (RSS feed and the
 * overview JSON API).
 *
 * Access control mirrors the RSS feed (/rss): the status page is resolved
 * with getStatusPageData, and a page that does not exist - or is archived,
 * or of a blocked project - or cannot be resolved gets a 404. Everything
 * this document exposes (page title, feed and API URLs) is already exposed
 * by /rss.
 */
export const handleLlmsTxt: (
  req: ExpressRequest,
  res: ExpressResponse,
) => Promise<void> = async (
  req: ExpressRequest,
  res: ExpressResponse,
): Promise<void> => {
  try {
    /*
     * Resolve the status page from the host or the
     * /status-page/:statusPageId path, same as the RSS feed.
     */
    const statusPageData: StatusPageData | PublicPageNotFound | null =
      await getStatusPageData(req);

    if (statusPageData === PUBLIC_PAGE_NOT_FOUND) {
      applyPublicPageNotFound(res);
      res.send("Status page not found");
      return;
    }

    if (!statusPageData) {
      res.status(404).send("Status page not found");
      return;
    }

    const { id: statusPageId, title } = statusPageData;

    applyStatusPageRobotsHeader(
      res,
      statusPageData.isSearchEngineIndexingEnabled,
    );

    const isPreview: boolean = req.path.includes("/status-page/");
    const host: string = req.get("host") || "";
    const baseUrl: string = isPreview
      ? `${req.protocol}://${host}/status-page/${statusPageId}`
      : `${req.protocol}://${host}`;

    const rssFeedUrl: string = `${baseUrl}/rss`;

    /*
     * Public overview JSON endpoint. Constructed the same way the status
     * page SPA constructs API URLs: <protocol>://<host><StatusPageApiRoute>
     * (StatusPageApiRoute is /status-page-api, which is rewritten by the
     * ingress to the status page API).
     */
    const overviewApiUrl: string = `${req.protocol}://${host}${StatusPageApiRoute.toString()}/overview/${statusPageId}`;

    const llmsTxt: string = `# ${title} Status

> This is a service status page powered by ${ProductBrandingText.getProductName()}. It shows real-time status, incidents, announcements, and maintenance events.

- [RSS Feed](${rssFeedUrl}): RSS feed of incidents, announcements, and maintenance events.
- [Status Overview JSON](${overviewApiUrl}): Machine-readable JSON overview of the current status, resources, active incidents, announcements, and maintenance events (HTTP GET).
`;

    res.set("Content-Type", "text/plain; charset=utf-8");
    res.set("Cache-Control", "public, max-age=600");
    res.send(llmsTxt);
  } catch (err) {
    logger.error(err, { service: "frontend" });
    res.status(500).send("Internal Server Error");
  }
};
