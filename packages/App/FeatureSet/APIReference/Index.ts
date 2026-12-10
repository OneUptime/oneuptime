import AuthenticationServiceHandler from "./Service/Authentication";
import DataTypeServiceHandler from "./Service/DataType";
import DataTypeDetailServiceHandler from "./Service/DataTypeDetail";
import ErrorServiceHandler from "./Service/Errors";
import OpenAPIServiceHandler from "./Service/OpenAPI";
import IntroductionServiceHandler from "./Service/Introduction";
import MasterAdminApisServiceHandler from "./Service/MasterAdminApis";
import ModelServiceHandler from "./Service/Model";
import PageNotFoundServiceHandler from "./Service/PageNotFound";
import PaginationServiceHandler from "./Service/Pagination";
import PermissionServiceHandler from "./Service/Permissions";
import StatusServiceHandler from "./Service/Status";
import { StaticPath } from "./Utils/Config";
import { DEFAULT_DOCS_LANGUAGE, isSupportedDocsLanguage } from "./Utils/I18n";
import ResourceUtil, { ModelDocumentation } from "./Utils/Resources";
import DataTypeUtil, { DataTypeDocumentation } from "./Utils/DataTypes";
import {
  CachedSearchIndexPayload,
  REFERENCE_SEARCH_INDEX_CACHE_CONTROL,
  getNavigationForLanguage,
  getSearchIndexPayloadForLanguage,
} from "./Utils/RenderContext";
import ReferencePageCache from "./Utils/ReferencePageCache";
import { getReferenceSitemapXml } from "./Utils/Sitemap";
import { KeptPage } from "../../Utils/DocsSitePageCache";
import DocsSiteLinksStore from "Common/Server/Utils/HelpAndSupport/DocsSiteLinksStore";
import Dictionary from "Common/Types/Dictionary";
import { IsBillingEnabled } from "Common/Server/EnvironmentConfig";
import {
  SITEMAP_CONTENT_TYPE,
  getPublicOrigin,
} from "Common/Server/Utils/Sitemap";
import FeatureSet from "Common/Server/Types/FeatureSet";
import Express, {
  ExpressApplication,
  ExpressRequest,
  ExpressResponse,
  ExpressStatic,
  NextFunction,
} from "Common/Server/Utils/Express";
import PrecompressedFiles from "Common/Server/Utils/PrecompressedFiles";
import { withQueryOf } from "Common/Server/Utils/RedirectTarget";
import {
  DocsTailwindSite,
  getDocsTailwindSite,
} from "../../Utils/DocsTailwind";
import { mountTailwindStylesheet } from "../../Utils/TailwindStylesheet";

type PageHandler = (req: ExpressRequest, res: ExpressResponse) => Promise<void>;

/*
 * Pick the best language for a request based on the URL parameter, the
 * Accept-Language header, or fall back to English.
 */
function pickLanguage(req: ExpressRequest): string {
  const fromParam: string | undefined = req.params["lang"];
  if (fromParam && isSupportedDocsLanguage(fromParam)) {
    return fromParam;
  }
  const header: string | undefined = req.headers["accept-language"];
  if (header) {
    const codes: Array<string> = header
      .split(",")
      .map((part: string) => {
        return part.split(";")[0]!.trim().toLowerCase();
      })
      .filter((code: string) => {
        return code.length > 0;
      });
    for (const code of codes) {
      const primary: string = code.split("-")[0]!;
      if (isSupportedDocsLanguage(primary)) {
        return primary;
      }
    }
  }
  return DEFAULT_DOCS_LANGUAGE;
}

const APIReferenceFeatureSet: FeatureSet = {
  init: async (): Promise<void> => {
    /*
     * The reference's built Tailwind stylesheet, when the image built one:
     * the pages link it instead of generating their CSS in the browser with
     * the Tailwind runtime (Utils/DocsTailwind.ts).
     */
    const tailwindSite: DocsTailwindSite = getDocsTailwindSite("reference");

    mountTailwindStylesheet({
      app: Express.getExpressApp(),
      name: "API reference pages",
      directory: tailwindSite.directory,
      hrefPrefix: tailwindSite.hrefPrefix,
      sitePath: "/reference",
    });

    const ResourceDictionary: Dictionary<ModelDocumentation> =
      ResourceUtil.getResourceDictionaryByPath();

    const DataTypeDictionary: Dictionary<DataTypeDocumentation> =
      DataTypeUtil.getDataTypeDictionaryByPath();

    /*
     * What serves each page, by the last segment of its address; null for a
     * page the reference does not have.
     */
    const getPageHandler: (page: string) => PageHandler | null = (
      page: string,
    ): PageHandler | null => {
      if (page === "permissions") {
        return PermissionServiceHandler.executeResponse;
      } else if (page === "authentication") {
        return AuthenticationServiceHandler.executeResponse;
      } else if (page === "pagination") {
        return PaginationServiceHandler.executeResponse;
      } else if (page === "errors") {
        return ErrorServiceHandler.executeResponse;
      } else if (page === "introduction") {
        return IntroductionServiceHandler.executeResponse;
      } else if (page === "openapi") {
        return OpenAPIServiceHandler.executeResponse;
      } else if (page === "status") {
        return StatusServiceHandler.executeResponse;
      } else if (page === "master-admin-apis" && !IsBillingEnabled) {
        /*
         * Master admin APIs are only reachable by whoever holds the instance
         * master API key, which only exists on a self-hosted install. On the
         * billing-enabled (SaaS) build the page falls through to a 404.
         */
        return MasterAdminApisServiceHandler.executeResponse;
      } else if (page === "data-types") {
        return DataTypeServiceHandler.executeResponse;
      } else if (DataTypeDictionary[page]) {
        return DataTypeDetailServiceHandler.executeResponse;
      } else if (ResourceDictionary[page]) {
        return ModelServiceHandler.executeResponse;
      }

      return null;
    };

    const app: ExpressApplication = Express.getExpressApp();

    /*
     * The API reference's fonts, images and favicon, kept 30 days. A number
     * is milliseconds to serve-static: the 2592000 this said was 43 minutes
     * (#12398).
     */
    app.use("/reference", ExpressStatic(StaticPath, { maxAge: "30d" }));

    /*
     * Root /reference — redirect to the best language's introduction page.
     */
    app.get("/reference", (req: ExpressRequest, res: ExpressResponse) => {
      // Where it goes depends on the reader's language: say so to caches.
      res.vary("Accept-Language");
      const lang: string = pickLanguage(req);
      return res.redirect(`/reference/${lang}/introduction`);
    });

    /*
     * The reference's sitemap: every page its navigation lists
     * (Utils/Sitemap.ts). The ingress serves it at the site's root too, as
     * /sitemap-reference.xml, which the sitemap index lists. Ahead of
     * /reference/:lang and the legacy /reference/:page redirect, which would
     * take it for a language or a page.
     */
    app.get(
      "/reference/sitemap.xml",
      (_req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const xml: string = getReferenceSitemapXml(
            getPublicOrigin(),
            getNavigationForLanguage(DEFAULT_DOCS_LANGUAGE),
          );
          res.setHeader("Content-Type", SITEMAP_CONTENT_TYPE);
          res.setHeader("Cache-Control", "public, max-age=600");
          return res.send(xml);
        } catch (err) {
          return next(err);
        }
      },
    );

    /*
     * Cached JSON search index per language, fetched lazily by the API
     * Reference's own command palette on first open (#12112) and by the Docs
     * site's cross-site search. Mounted ahead of /reference/:lang so it never
     * matches a language or legacy page route.
     */
    app.get(
      "/reference/search-index/:lang.json",
      (req: ExpressRequest, res: ExpressResponse) => {
        const lang: string = req.params["lang"] || "";
        if (!isSupportedDocsLanguage(lang)) {
          return res.status(404).json({ error: "Unsupported language" });
        }

        const payload: CachedSearchIndexPayload =
          getSearchIndexPayloadForLanguage(lang);
        const isGzipped: boolean = PrecompressedFiles.acceptedEncodings(
          req.headers["accept-encoding"],
        ).includes("gzip");

        res.vary("Accept-Encoding");
        res.setHeader(
          "ETag",
          isGzipped ? `"${payload.hash}-gzip"` : `"${payload.hash}"`,
        );
        res.setHeader("Cache-Control", REFERENCE_SEARCH_INDEX_CACHE_CONTROL);

        if (req.fresh) {
          return res.status(304).end();
        }

        res.type("json");
        if (isGzipped) {
          res.setHeader("Content-Encoding", "gzip");
          return res.send(payload.gzip);
        }

        return res.send(payload.body);
      },
    );

    /*
     * /reference/:lang — if `:lang` is a known language, redirect
     * permanently to its introduction, so search engines keep the
     * introduction's own address rather than this one. Otherwise fall
     * through to the page handler so legacy URLs like /reference/permissions
     * keep working.
     */
    app.get(
      "/reference/:lang",
      (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        const lang: string = req.params["lang"] || "";
        if (!isSupportedDocsLanguage(lang)) {
          return next();
        }
        return res.redirect(
          301,
          withQueryOf(req, `/reference/${lang}/introduction`),
        );
      },
    );

    /*
     * Language-aware 404.
     */
    app.get(
      "/reference/:lang/page-not-found",
      (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        const lang: string = req.params["lang"] || "";
        if (!isSupportedDocsLanguage(lang)) {
          return next();
        }
        return PageNotFoundServiceHandler.executeResponse(req, res);
      },
    );

    /*
     * Language-aware page route: /reference/:lang/:page
     */
    app.get(
      "/reference/:lang/:page",
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          const lang: string = req.params["lang"] || "";
          if (!isSupportedDocsLanguage(lang)) {
            return next();
          }

          const page: string = req.params["page"] || "";
          const handler: PageHandler | null = getPageHandler(page);

          if (!handler) {
            return await PageNotFoundServiceHandler.executeResponse(req, res);
          }

          /*
           * The page as this process rendered it for the same links (the
           * top bar's Slack, Support and GitHub, as this reader gets them),
           * sent as it was kept: nothing read by reflection, no code
           * example generated, nothing rendered
           * (Utils/ReferencePageCache.ts, #12397).
           */
          const keptPage: KeptPage | undefined = ReferencePageCache.get(
            ReferencePageCache.keyOf({
              lang: lang,
              page: page,
              helpLinks: await DocsSiteLinksStore.getLinks(req),
            }),
          );

          if (keptPage) {
            return await ReferencePageCache.send(req, res, keptPage);
          }

          ReferencePageCache.keepWhatIsRendered(req, res, next);

          return await handler(req, res);
        } catch (err) {
          return next(err);
        }
      },
    );

    /*
     * Legacy "Page Not Found" without language prefix — redirect to the
     * user's best-fit language so older bookmarks still work.
     */
    app.get(
      ["/reference/page-not-found"],
      (req: ExpressRequest, res: ExpressResponse) => {
        const lang: string = pickLanguage(req);
        return res.redirect(`/reference/${lang}/page-not-found`);
      },
    );

    /*
     * Legacy single-segment URL: /reference/:page. It redirects permanently
     * to the English page, with the query it came with: the address search
     * engines should keep (Utils/Seo.ts). It used to redirect temporarily,
     * by the browser's language, and search engines kept the old address in
     * place of the page's own. The reader picks another language from the
     * page. A page the reference does not have is not found here.
     */
    app.get(
      ["/reference/:page"],
      (req: ExpressRequest, res: ExpressResponse) => {
        const page: string = req.params["page"]!;

        if (!getPageHandler(page)) {
          return PageNotFoundServiceHandler.executeResponse(req, res);
        }

        return res.redirect(
          301,
          withQueryOf(req, `/reference/${DEFAULT_DOCS_LANGUAGE}/${page}`),
        );
      },
    );

    app.get("/reference/*", (req: ExpressRequest, res: ExpressResponse) => {
      return PageNotFoundServiceHandler.executeResponse(req, res);
    });
  },
};

export default APIReferenceFeatureSet;
