import {
  GoogleTagManagerEnabled,
  IsBillingEnabled,
} from "Common/Server/EnvironmentConfig";
import Express, {
  ExpressApplication,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  RequestHandler,
} from "Common/Server/Utils/Express";
import { ensureMasterAdminPageAccess } from "Common/Server/Utils/MasterAdminPageAccess";
import logger from "Common/Server/Utils/Logger";
import applyStatusPageContentSecurityPolicy from "Common/Server/Utils/StatusPageContentSecurityPolicy";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  handleRSS,
  handleLlmsTxt,
  StatusPageData,
  getStatusPageData,
  statusPageLoadsTailwindRuntime,
} from "./Utils/StatusPage";
import applyStatusPageRobotsHeader from "Common/Server/Utils/StatusPageSearchEngineIndexing";
import applyPublicPageNotFound, {
  PUBLIC_PAGE_NOT_FOUND,
  PublicPageNotFound,
} from "Common/Server/Utils/PublicPageNotFound";
import {
  isSearchEngineIndexingAllowed,
  isStatusPagePreviewPath,
} from "Common/Types/StatusPage/SearchEngineIndexing";
import {
  getStatusPageThemeHead,
  STATUS_PAGE_THEME_FALLBACK,
} from "Common/Types/StatusPage/StatusPageTheme";
import {
  getStatusPageStyleHeadSetting,
  STATUS_PAGE_VISUAL_THEME_FALLBACK,
} from "Common/Types/StatusPage/StatusPageVisualTheme";
import {
  getStatusPageLanguageHead,
  StatusPageLanguageHead,
} from "Common/Types/StatusPage/StatusPageLanguage";
import {
  getStatusPageBootstrap,
  getStatusPageBootstrapScriptJson,
  STATUS_PAGE_BOOTSTRAP_VIEW_VARIABLE,
  StatusPageBootstrap,
} from "Common/Types/StatusPage/StatusPageBootstrap";
import {
  getPublicDashboardData,
  handlePublicDashboardLlmsTxt,
  PublicDashboardData,
} from "./Utils/PublicDashboard";
import { getDashboardThemeHead } from "Common/Types/Dashboard/DashboardTheme";
import CustomDomainResolutionCache from "Common/Server/Utils/CustomDomain/CustomDomainResolutionCache";
import OnCallCalendarFeedRateLimit from "Common/Server/Middleware/OnCallCalendarFeedRateLimit";
import FormService from "Common/Server/Services/FormService";
import { createHash } from "crypto";
import { resolveClientIp } from "Common/Server/Utils/ClientIp";
import { getRequestHost } from "Common/Server/Utils/RequestHost";
import {
  FORM_DOMAIN_PAGE_HEADERS,
  FormDomainPageAnswer,
  getFormDomainPageAnswer,
  getFormDomainPageLocation,
  getFormDomainPageVariables,
} from "./FormDomainPage";
import {
  getFrontendStaticFileRoutes,
  shouldSkipDashboardFallbackRoute,
  shouldSkipStatusPageDomainFallbackRoute,
} from "./RouteReservations";
import { getFrontendStaticFilesHandler } from "./FrontendStaticFiles";
import {
  FRONTEND_ENVIRONMENT_VIEW_VARIABLE,
  FrontendEnvironmentOptions,
  getInlineFrontendEnvironmentScript,
  sendFrontendEnvironmentResponse,
  setFrontendEnvironmentCacheHeaders,
} from "Common/Server/Utils/FrontendEnvironment";
import HelpAndSupportServerSettings from "Common/Server/Utils/HelpAndSupport/HelpAndSupportServerSettings";
import {
  HelpAndSupportSettings,
  shouldCarryHelpAndSupport,
} from "Common/Types/HelpAndSupport/HelpAndSupport";
import { getProductBrandingViewVariables } from "Common/Server/Utils/ProductBrandingViewVariables";
import EnterpriseEdition from "Common/Server/Enterprise/EnterpriseEdition";
import { ProductBranding } from "Common/Types/Branding/ProductBranding";
import { getBrandedDashboardManifest } from "./BrandedManifest";
import { sendToRegisterBeforeFirstAccount } from "../Identity/Utils/FirstAccount";
import StatusPageMaintenanceCalendarFeed from "Common/Server/Utils/StatusPage/StatusPageMaintenanceCalendarFeed";
import HostAddressUtil from "Common/Utils/HostAddressUtil";
import fsp from "fs/promises";
import {
  createFrontendTailwindStylesheetLocator,
  FrontendTailwindStylesheet,
  FrontendTailwindStylesheetLocator,
  getFrontendTailwindStylesheetClasses,
} from "./FrontendTailwindStylesheet";
import {
  createFrontendEntryScriptLocator,
  FrontendEntryScriptLocator,
} from "Common/Server/Utils/FrontendEntryScript";

const app: ExpressApplication = Express.getExpressApp();

// Where the sign-in app's files are served (registerFrontendApp, in init).
const AccountsRoutePrefix: string = "/accounts";
const AccountsPublicPath: string = "/usr/src/app/FeatureSet/Accounts/public";
const AccountsViewPath: string =
  "/usr/src/app/FeatureSet/Accounts/views/index.ejs";

const DashboardPublicPath: string = "/usr/src/app/FeatureSet/Dashboard/public";
const DashboardViewPath: string =
  "/usr/src/app/FeatureSet/Dashboard/views/index.ejs";

const AdminPublicPath: string = "/usr/src/app/FeatureSet/AdminDashboard/public";
const AdminViewPath: string =
  "/usr/src/app/FeatureSet/AdminDashboard/views/index.ejs";

const StatusPagePublicPath: string =
  "/usr/src/app/FeatureSet/StatusPage/public";
const StatusPageViewPath: string =
  "/usr/src/app/FeatureSet/StatusPage/views/index.ejs";

const PublicDashboardPublicPath: string =
  "/usr/src/app/FeatureSet/PublicDashboard/public";
const PublicDashboardViewPath: string =
  "/usr/src/app/FeatureSet/PublicDashboard/views/index.ejs";

interface FrontendConfig {
  routePrefix: string;
  publicPath: string;
  indexViewPath: string;
  primaryHostOnly?: boolean;
  /*
   * With primaryHostOnly: the frontend's built files and its env.js are
   * still served on every host - its pages are not. The sign-in app's form
   * page is served on a form's own domain (FormDomainPage), and fetches its
   * bundle from there; the sign-in pages themselves stay on the primary
   * host.
   */
  staticFilesOnEveryHost?: boolean;
  getVariablesToRenderIndexPage?: (
    req: ExpressRequest,
    res: ExpressResponse,
  ) => Promise<JSONObject>;
}

interface RenderFrontendOptions {
  req: ExpressRequest;
  res: ExpressResponse;
  next: NextFunction;
  frontendConfig: FrontendConfig;
}

/*
 * Each frontend's Tailwind stylesheet, which its build writes beside its
 * bundle (FrontendTailwindStylesheet.ts): the address its index.ejs links
 * as tailwindStylesheetHref, or null where nothing was built, and the page
 * loads Tailwind's runtime as it always did.
 */
const tailwindStylesheets: Map<string, FrontendTailwindStylesheetLocator> =
  new Map<string, FrontendTailwindStylesheetLocator>();

const locateTailwindStylesheet: (frontend: {
  routePrefix: string;
  publicPath: string;
}) => FrontendTailwindStylesheet | null = (frontend: {
  routePrefix: string;
  publicPath: string;
}): FrontendTailwindStylesheet | null => {
  let locate: FrontendTailwindStylesheetLocator | undefined =
    tailwindStylesheets.get(frontend.publicPath);

  if (!locate) {
    locate = createFrontendTailwindStylesheetLocator({
      distDirectory: `${frontend.publicPath}/dist`,
      hrefPrefix: `${frontend.routePrefix}/dist/`,
    });
    tailwindStylesheets.set(frontend.publicPath, locate);
  }

  return locate();
};

const getTailwindStylesheetHref: (frontend: {
  routePrefix: string;
  publicPath: string;
}) => string | null = (frontend: {
  routePrefix: string;
  publicPath: string;
}): string | null => {
  const stylesheet: FrontendTailwindStylesheet | null =
    locateTailwindStylesheet(frontend);

  return stylesheet ? stylesheet.href : null;
};

// The classes a frontend's stylesheet styles (#12502); null where none was built or read.
const getTailwindStylesheetClasses: (frontend: {
  routePrefix: string;
  publicPath: string;
}) => ReadonlySet<string> | null = (frontend: {
  routePrefix: string;
  publicPath: string;
}): ReadonlySet<string> | null => {
  const stylesheet: FrontendTailwindStylesheet | null =
    locateTailwindStylesheet(frontend);

  return stylesheet ? getFrontendTailwindStylesheetClasses(stylesheet) : null;
};

/*
 * Each frontend's entry script (FrontendEntryScript.ts): the address its
 * index.ejs loads as entryScriptSrc - the Index-<HASH>.js a production
 * build named for its content, which a browser keeps for a year, or
 * Index.js where its build.json names none.
 */
const entryScripts: Map<string, FrontendEntryScriptLocator> = new Map<
  string,
  FrontendEntryScriptLocator
>();

const getEntryScriptSrc: (frontend: {
  routePrefix: string;
  publicPath: string;
}) => string = (frontend: {
  routePrefix: string;
  publicPath: string;
}): string => {
  let locate: FrontendEntryScriptLocator | undefined = entryScripts.get(
    frontend.publicPath,
  );

  if (!locate) {
    locate = createFrontendEntryScriptLocator({
      distDirectory: `${frontend.publicPath}/dist`,
      srcPrefix: `${frontend.routePrefix}/dist/`,
    });
    entryScripts.set(frontend.publicPath, locate);
  }

  return locate();
};

const StatusPageFrontendConfig: FrontendConfig = {
  routePrefix: "/status-page",
  publicPath: StatusPagePublicPath,
  indexViewPath: StatusPageViewPath,
  getVariablesToRenderIndexPage: async (
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<JSONObject> => {
    applyStatusPageContentSecurityPolicy(req, res);

    const statusPageData: StatusPageData | PublicPageNotFound | null =
      await getStatusPageData(req);

    /*
     * RSS feed path for the autodiscovery <link> tag. Status pages are
     * hosted either on a custom domain (feed at /rss) or on a subpath
     * at /status-page/:statusPageId (feed at /status-page/:statusPageId/rss).
     */
    const isPreviewPage: boolean = isStatusPagePreviewPath(req.path);
    const previewStatusPageId: string = isPreviewPage
      ? req.path.split("/status-page/")[1]?.split("/")[0] || ""
      : "";
    const rssFeedPath: string =
      isPreviewPage && previewStatusPageId
        ? `/status-page/${previewStatusPageId}/rss`
        : "/rss";

    /*
     * A page whose own code - header or footer HTML, or JavaScript - is
     * served here may write any Tailwind class, which only the runtime
     * styles: it loads the runtime, as every page did before the
     * stylesheet was built (#12407), unless the stylesheet holds every
     * class its HTML writes and it has no JavaScript (#12502).
     */
    const tailwindRuntimeVariables: JSONObject =
      (await statusPageLoadsTailwindRuntime({
        req: req,
        statusPageData: statusPageData,
        isPreviewPage: isPreviewPage,
        getStylesheetClasses: (): ReadonlySet<string> | null => {
          return getTailwindStylesheetClasses({
            routePrefix: "/status-page",
            publicPath: StatusPagePublicPath,
          });
        },
      }))
        ? { tailwindStylesheetHref: null }
        : {};

    if (statusPageData === PUBLIC_PAGE_NOT_FOUND) {
      /*
       * There is no such page: none was made, it is archived, or a master
       * admin blocked its project. The app still loads and says so, from the
       * placeholder below, which carries nothing of the page - but as a 404
       * kept out of search results, so search engines drop the URL rather
       * than keep what it served before (PublicPageNotFound).
       */
      applyPublicPageNotFound(res);
    } else if (statusPageData) {
      /*
       * Belt and braces with the <meta name="robots"> the template renders
       * from isSearchEngineIndexingEnabled below: the header is honoured even
       * if a crawler gives up on the HTML.
       */
      applyStatusPageRobotsHeader(
        res,
        statusPageData.isSearchEngineIndexingEnabled,
      );

      // The page's default language, and the way it is read.
      const languageHead: StatusPageLanguageHead = getStatusPageLanguageHead(
        statusPageData.defaultLanguage,
      );

      /*
       * Which page this address is, for the app to start from rather than
       * ask the API (StatusPageBootstrap, #12396): on the page's own domain,
       * with the address it was found by, and whether anyone may read it -
       * then the app asks for its overview with its settings. A preview
       * link names its page.
       */
      const bootstrap: StatusPageBootstrap | null =
        !isPreviewPage && statusPageData.host
          ? getStatusPageBootstrap({
              statusPageId: statusPageData.id,
              host: statusPageData.host,
              isOpenToEveryone: statusPageData.isOpenToEveryone === true,
            })
          : null;

      return {
        ...tailwindRuntimeVariables,
        title: statusPageData.title,
        description: statusPageData.description,
        faviconUrl: statusPageData.faviconUrl,
        lang: languageHead.lang,
        dir: languageHead.dir,
        rssFeedPath: rssFeedPath,
        isSearchEngineIndexingEnabled:
          statusPageData.isSearchEngineIndexingEnabled,
        // The page's theme, applied before its first paint.
        statusPageTheme: getStatusPageThemeHead(statusPageData.theme),
        statusPageStyle: getStatusPageStyleHeadSetting(
          statusPageData.visualTheme,
        ),
        [STATUS_PAGE_BOOTSTRAP_VIEW_VARIABLE]: bootstrap
          ? getStatusPageBootstrapScriptJson(bootstrap)
          : null,
      };
    }

    /*
     * No page data: the page does not exist, the lookup failed, or the URL
     * named no page. A page that does not exist is never indexed, and a
     * preview URL is kept out of search results all the same; otherwise a
     * custom domain fails open, as it does whenever the owner's setting
     * cannot be read.
     */
    const isSearchEngineIndexingEnabled: boolean =
      statusPageData !== PUBLIC_PAGE_NOT_FOUND &&
      isSearchEngineIndexingAllowed({
        path: req.path,
        indexingFlag: undefined,
      });

    applyStatusPageRobotsHeader(res, isSearchEngineIndexingEnabled);

    return {
      ...tailwindRuntimeVariables,
      title: "Status Page",
      description:
        "Status Page lets you see real-time information about the status of our services.",
      faviconUrl:
        "/status-page-api/favicon/" + ObjectID.getZeroObjectID().toString(),
      lang: getStatusPageLanguageHead(null).lang,
      dir: getStatusPageLanguageHead(null).dir,
      rssFeedPath: rssFeedPath,
      isSearchEngineIndexingEnabled: isSearchEngineIndexingEnabled,
      /*
       * No page to read a theme from: the light page every status page
       * starts from. The app reads the page's own theme once it loads.
       */
      statusPageTheme: getStatusPageThemeHead(STATUS_PAGE_THEME_FALLBACK),
      statusPageStyle: getStatusPageStyleHeadSetting(
        STATUS_PAGE_VISUAL_THEME_FALLBACK,
      ),
    };
  },
};

const DashboardFrontendConfig: FrontendConfig = {
  routePrefix: "/dashboard",
  publicPath: DashboardPublicPath,
  indexViewPath: DashboardViewPath,
  primaryHostOnly: true,
};

const PublicDashboardFrontendConfig: FrontendConfig = {
  routePrefix: "/public-dashboard",
  publicPath: PublicDashboardPublicPath,
  indexViewPath: PublicDashboardViewPath,
  getVariablesToRenderIndexPage: async (
    req: ExpressRequest,
    res: ExpressResponse,
  ): Promise<JSONObject> => {
    const dashboardData: PublicDashboardData | PublicPageNotFound | null =
      await getPublicDashboardData(req);

    if (dashboardData === PUBLIC_PAGE_NOT_FOUND) {
      /*
       * No dashboard answers on this link: none was made, it is archived or
       * shared only with its project, or a master admin blocked its project.
       * The app still loads and says so, from the placeholder below, as a
       * 404 kept out of search results (PublicPageNotFound).
       */
      applyPublicPageNotFound(res);

      return {
        title: "Dashboard",
        description: "View dashboard metrics and insights.",
        isSearchEngineIndexingEnabled: false,
        // No dashboard to read a theme from: the page follows the visitor.
        dashboardTheme: getDashboardThemeHead(null),
      };
    }

    if (dashboardData) {
      return {
        title: dashboardData.title,
        description: dashboardData.description,
        // The dashboard's theme, applied before its first paint.
        dashboardTheme: getDashboardThemeHead(dashboardData.theme),
      };
    }

    return {
      title: "Dashboard",
      description: "View dashboard metrics and insights.",
      /*
       * No dashboard to read a theme from: the page follows the visitor
       * until the app reads the dashboard's own.
       */
      dashboardTheme: getDashboardThemeHead(null),
    };
  },
};

const DashboardRootPwaFileMap: Array<{ route: string; file: string }> = [
  { route: "/manifest.json", file: "manifest.json" },
  { route: "/sw.js", file: "sw.js" },
  { route: "/service-worker.js", file: "sw.js" },
  { route: "/browserconfig.xml", file: "browserconfig.xml" },
];

/*
 * A host without its port, in lower case: HOST, or the host a request names.
 * The ingress names its primary server by the same rule
 * (envsubst-on-templates.sh), so both take the same requests for their own.
 * A bracketed IPv6 address keeps its brackets, as Express's req.hostname
 * keeps them: cut at its first ":", "[2001:db8::1]:8080" was "[2001" (#7889).
 */
const normalizeHostname: (host: string) => string = (host: string): string => {
  return HostAddressUtil.stripPort(host).trim().toLowerCase();
};

const getPrimaryHosts: () => Set<string> = (): Set<string> => {
  const hostSet: Set<string> = new Set<string>();

  const hostCandidates: Array<string> = [
    process.env["HOST"] || "",
    "localhost",
    "ingress",
  ];

  for (const hostCandidate of hostCandidates) {
    const normalizedHost: string = normalizeHostname(hostCandidate);
    if (normalizedHost) {
      hostSet.add(normalizedHost);
    }
  }

  return hostSet;
};

const PrimaryHosts: Set<string> = getPrimaryHosts();

const getRequestHostname: (req: ExpressRequest) => string = (
  req: ExpressRequest,
): string => {
  if (req.hostname) {
    return normalizeHostname(req.hostname.toString());
  }

  const hostHeader: string | Array<string> | undefined = req.headers["host"];
  if (typeof hostHeader === "string") {
    return normalizeHostname(hostHeader);
  }

  if (Array.isArray(hostHeader)) {
    const firstHostHeader: string | undefined = hostHeader[0];
    if (!firstHostHeader) {
      return "";
    }

    return normalizeHostname(firstHostHeader);
  }

  return "";
};

const isPrimaryHostRequest: (req: ExpressRequest) => boolean = (
  req: ExpressRequest,
): boolean => {
  const requestHost: string = getRequestHostname(req);
  if (!requestHost) {
    return true;
  }

  return PrimaryHosts.has(requestHost);
};

/*
 * What a frontend's environment is built with, wherever it is sent: as its
 * env.js, or written into its page (#12396). The Dashboard's and the sign-in
 * pages' also say where this server sends its people for help
 * (Types/HelpAndSupport/HelpAndSupport, #10864-#10866), read here, where the
 * database is, from the copy every env.js is served from
 * (HelpAndSupportServerSettings); the other frontends never ask for it.
 */
const getFrontendEnvironmentOptions: (
  frontend: string,
) => Promise<FrontendEnvironmentOptions> = async (
  frontend: string,
): Promise<FrontendEnvironmentOptions> => {
  const helpAndSupport: HelpAndSupportSettings | null =
    shouldCarryHelpAndSupport(frontend)
      ? await HelpAndSupportServerSettings.getSettings()
      : null;

  return {
    frontend: frontend,
    helpAndSupport: helpAndSupport,
  };
};

/*
 * A frontend's environment as its page carries it (#12396): the script its
 * env.js is, built with the same options. Null where it could not be built;
 * the page then loads env.js, as it always did, and is asked for it there.
 */
const getPageEnvironmentScript: (
  frontend: string,
) => Promise<string | null> = async (
  frontend: string,
): Promise<string | null> => {
  try {
    return getInlineFrontendEnvironmentScript(
      await getFrontendEnvironmentOptions(frontend),
    );
  } catch (err) {
    logger.error(err, { service: "frontend" });
    return null;
  }
};

// A frontend's env.js.
const sendFrontendEnvScript: (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
  frontend: string,
) => Promise<void> = async (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
  frontend: string,
): Promise<void> => {
  try {
    sendFrontendEnvironmentResponse(
      req,
      res,
      await getFrontendEnvironmentOptions(frontend),
    );
  } catch (err) {
    next(err);
  }
};

const renderFrontendIndexPage: (
  options: RenderFrontendOptions,
) => Promise<void> = async (options: RenderFrontendOptions): Promise<void> => {
  const { req, res, next, frontendConfig } = options;

  try {
    let variables: JSONObject = {
      // The installation's name and tab icon, for the page title and icons.
      ...getProductBrandingViewVariables(),
      // The stylesheet its build wrote; a frontend's own variables may say none.
      tailwindStylesheetHref: getTailwindStylesheetHref(frontendConfig),
      // The entry script its build named.
      entryScriptSrc: getEntryScriptSrc(frontendConfig),
    };

    /*
     * The frontend's env.js, written into its page (#12396, #12423): the
     * page then waits on no request to the App before its scripts run,
     * where every view of every frontend waited on one. Sent under env.js's
     * own cache policy - kept by no browser or cache, as env.js never is
     * (setFrontendEnvironmentCacheHeaders). Where it could not be built,
     * nothing is written, and the template loads env.js, which still
     * answers - for a tab running an older page too.
     */
    const environmentScript: string | null = await getPageEnvironmentScript(
      frontendConfig.routePrefix,
    );

    if (environmentScript) {
      variables[FRONTEND_ENVIRONMENT_VIEW_VARIABLE] = environmentScript;
      setFrontendEnvironmentCacheHeaders(res);
    }

    if (frontendConfig.getVariablesToRenderIndexPage) {
      try {
        const variablesToRenderIndexPage: JSONObject =
          await frontendConfig.getVariablesToRenderIndexPage(req, res);

        variables = {
          ...variables,
          ...variablesToRenderIndexPage,
        };
      } catch (err) {
        logger.error(err, { service: "frontend" });
      }
    }

    if (res.headersSent) {
      return;
    }

    res.render(frontendConfig.indexViewPath, {
      enableGoogleTagManager: GoogleTagManagerEnabled,
      ...variables,
    });
  } catch (err) {
    next(err);
  }
};

const ensureMasterAdminAccess: (
  req: ExpressRequest,
  res: ExpressResponse,
) => Promise<JSONObject> = async (
  req: ExpressRequest,
  res: ExpressResponse,
): Promise<JSONObject> => {
  return await ensureMasterAdminPageAccess({
    req,
    res,
    service: "frontend",
  });
};

const registerFrontendApp: (frontendConfig: FrontendConfig) => void = (
  frontendConfig: FrontendConfig,
): void => {
  /*
   * The frontend's files: each script and stylesheet as its build compressed
   * it, brotli or gzip, not compressed again by the ingress for every
   * visitor (FrontendStaticFiles.ts, #12392).
   */
  const staticHandler: RequestHandler = getFrontendStaticFilesHandler(
    frontendConfig.publicPath,
  );

  /*
   * Whether this request may be answered with the frontend's built files
   * (and its env.js): on the primary host, and on every host for a frontend
   * that serves its files everywhere.
   */
  const servesFilesTo: (req: ExpressRequest) => boolean = (
    req: ExpressRequest,
  ): boolean => {
    return (
      !frontendConfig.primaryHostOnly ||
      Boolean(frontendConfig.staticFilesOnEveryHost) ||
      isPrimaryHostRequest(req)
    );
  };

  app.use(
    frontendConfig.routePrefix,
    (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
      if (!servesFilesTo(req)) {
        return next();
      }

      return staticHandler(req, res, next);
    },
  );

  app.get(
    `${frontendConfig.routePrefix}/env.js`,
    (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
      if (!servesFilesTo(req)) {
        return next();
      }

      return sendFrontendEnvScript(req, res, next, frontendConfig.routePrefix);
    },
  );

  /*
   * A bundle chunk or an asset the static files above do not have - one a
   * deploy removed - is a 404, not the frontend's page (see
   * getFrontendStaticFileRoutes). Never stored: during a rolling deploy one
   * server may not have a chunk the next one serves.
   */
  app.get(
    getFrontendStaticFileRoutes(frontendConfig.routePrefix),
    (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
      if (!servesFilesTo(req)) {
        return next();
      }

      res.setHeader("Cache-Control", "no-store");
      res.status(404).type("text/plain").send("Not found");
    },
  );

  app.get(
    [frontendConfig.routePrefix, `${frontendConfig.routePrefix}/*`],
    async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
      if (frontendConfig.primaryHostOnly && !isPrimaryHostRequest(req)) {
        return next();
      }

      return renderFrontendIndexPage({
        req,
        res,
        next,
        frontendConfig,
      });
    },
  );
};

const isDashboardDomain: (hostname: string) => Promise<boolean> = async (
  hostname: string,
): Promise<boolean> => {
  return await CustomDomainResolutionCache.isDashboardDomain(hostname);
};

/*
 * A visit to a form's own domain (FormDomainPage): the form's page at the
 * root, every other page address sent there, and an unknown API address
 * left to the App's "not found".
 *
 * The page is the sign-in app's index.ejs, rendered here rather than
 * through renderFrontendIndexPage: that one renders a page whose variables
 * failed to load without them, and without its mark this page would be the
 * sign-in app's - on the customer's domain. Nothing here throws on the way
 * to the render: the form's name is null whenever it cannot be read
 * (FormService.getFormNameOnCustomDomain), and the page then reads the form
 * itself, and says when it is not available.
 */
const serveFormDomainPage: (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  next: NextFunction;
  hostname: string;
}) => Promise<void> = async (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  next: NextFunction;
  hostname: string;
}): Promise<void> => {
  const { req, res, next } = data;

  try {
    const answer: FormDomainPageAnswer = getFormDomainPageAnswer(req.path);

    if (answer === FormDomainPageAnswer.NotAPage) {
      return next();
    }

    if (answer === FormDomainPageAnswer.RedirectToPage) {
      return res.redirect(
        302,
        getFormDomainPageLocation(req.originalUrl || req.url || ""),
      );
    }

    /*
     * The form's name, and the sign-in app's environment, which the page
     * carries rather than waiting on env.js for it (#12396): the script the
     * form's domain serves as /accounts/env.js.
     */
    const [formName, environmentScript]: [string | null, string | null] =
      await Promise.all([
        FormService.getFormNameOnCustomDomain({
          hostname: data.hostname,
          clientIp: resolveClientIp(req),
        }),
        getPageEnvironmentScript(AccountsRoutePrefix),
      ]);

    if (res.headersSent) {
      return;
    }

    for (const header of Object.keys(FORM_DOMAIN_PAGE_HEADERS)) {
      res.setHeader(header, FORM_DOMAIN_PAGE_HEADERS[header]!);
    }

    // Carrying what env.js carries, it goes out as env.js does: kept by none.
    if (environmentScript) {
      setFrontendEnvironmentCacheHeaders(res);
    }

    res.render(AccountsViewPath, {
      // The installation's name and tab icon.
      ...getProductBrandingViewVariables(),
      // The sign-in app's stylesheet: its files are served on the form's domain too.
      tailwindStylesheetHref: getTailwindStylesheetHref({
        routePrefix: AccountsRoutePrefix,
        publicPath: AccountsPublicPath,
      }),
      // And the sign-in app's entry, which draws the form.
      entryScriptSrc: getEntryScriptSrc({
        routePrefix: AccountsRoutePrefix,
        publicPath: AccountsPublicPath,
      }),
      // Not OneUptime's to measure: the page is its owner's.
      enableGoogleTagManager: false,
      [FRONTEND_ENVIRONMENT_VIEW_VARIABLE]: environmentScript,
      ...getFormDomainPageVariables({
        hostname: data.hostname,
        formName: formName,
      }),
    });
  } catch (err) {
    next(err);
  }
};

const registerCustomDomainFallback: () => void = (): void => {
  app.get(
    "*",
    async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
      if (isPrimaryHostRequest(req)) {
        return next();
      }

      if (shouldSkipStatusPageDomainFallbackRoute(req.path)) {
        return next();
      }

      /*
       * Check if this custom domain belongs to a PublicDashboard.
       * If so, serve the PublicDashboard SPA instead of StatusPage.
       */
      const requestHostname: string = getRequestHostname(req);

      if (requestHostname && (await isDashboardDomain(requestHostname))) {
        return renderFrontendIndexPage({
          req,
          res,
          next,
          frontendConfig: PublicDashboardFrontendConfig,
        });
      }

      /*
       * A form's own domain: its form (serveFormDomainPage). By the name the
       * browser connected to, the raw Host - as the form API finds the form
       * by it - never X-Forwarded-Host, which a caller writes.
       */
      const formDomainHostname: string | null = getRequestHost(req);

      if (
        formDomainHostname &&
        (await CustomDomainResolutionCache.isFormDomain(formDomainHostname))
      ) {
        return serveFormDomainPage({
          req,
          res,
          next,
          hostname: formDomainHostname,
        });
      }

      // Default: serve StatusPage for custom domains
      return renderFrontendIndexPage({
        req,
        res,
        next,
        frontendConfig: StatusPageFrontendConfig,
      });
    },
  );
};

const registerDashboardFallbackForPrimaryHost: () => void = (): void => {
  app.get(
    "*",
    async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
      if (IsBillingEnabled) {
        return next();
      }

      if (!isPrimaryHostRequest(req)) {
        return next();
      }

      if (shouldSkipDashboardFallbackRoute(req.path)) {
        return next();
      }

      return renderFrontendIndexPage({
        req,
        res,
        next,
        frontendConfig: DashboardFrontendConfig,
      });
    },
  );
};

/*
 * The Dashboard's web app manifest, for an installation that names or shows
 * itself its own way (BrandedManifest.ts): its name and icon, in place of
 * OneUptime's, when the Dashboard is installed as an app. Registered ahead of
 * the static files; an installation that shows OneUptime's own branding gets
 * the static file, exactly as before.
 */
const registerBrandedDashboardManifest: () => void = (): void => {
  app.get(
    ["/dashboard/manifest.json", "/manifest.json"],
    async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
      try {
        if (!isPrimaryHostRequest(req)) {
          return next();
        }

        // The root copy is the Dashboard's only where the root serves the Dashboard.
        if (req.path === "/manifest.json" && IsBillingEnabled) {
          return next();
        }

        const branding: ProductBranding | null =
          EnterpriseEdition.getProductBranding();

        if (!branding) {
          return next();
        }

        const manifest: JSONObject = JSON.parse(
          await fsp.readFile(`${DashboardPublicPath}/manifest.json`, "utf8"),
        ) as JSONObject;

        const branded: JSONObject | null = getBrandedDashboardManifest(
          manifest,
          branding,
        );

        if (!branded) {
          return next();
        }

        res.set("Content-Type", "application/manifest+json; charset=utf-8");
        res.set("Cache-Control", "no-cache");
        res.send(JSON.stringify(branded));
      } catch (err) {
        logger.error(err, { service: "frontend" });
        next();
      }
    },
  );
};

const registerDashboardRootPwaFiles: () => void = (): void => {
  for (const pwaFileRoute of DashboardRootPwaFileMap) {
    app.get(
      pwaFileRoute.route,
      (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        if (IsBillingEnabled || !isPrimaryHostRequest(req)) {
          return next();
        }

        return res.sendFile(`${DashboardPublicPath}/${pwaFileRoute.file}`);
      },
    );
  }
};

const rssFeedRateLimit: (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void> = OnCallCalendarFeedRateLimit.getMiddleware({
  resolveTokenKey: (req: ExpressRequest): string => {
    const page: string =
      StatusPageMaintenanceCalendarFeed.getStatusPageIdOrDomain(req);

    if (!page) {
      return "r:none";
    }

    return `r:${createHash("sha256")
      .update(page.toLowerCase(), "utf8")
      .digest("hex")
      .slice(0, 16)}`;
  },
});

const init: PromiseVoidFunction = async (): Promise<void> => {
  app.use(
    ["/rss", "/status-page/:statusPageId/rss"],
    (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
      if (req.path !== "/") {
        return next();
      }

      return rssFeedRateLimit(req, res, next);
    },
  );
  app.get("/rss", handleRSS);
  app.get("/status-page/:statusPageId/rss", handleRSS);

  /*
   * A status page's maintenance calendar, beside its RSS feed: on the page's
   * own domain and on its address under OneUptime, ?event=<id> for one
   * event as a file. Served in this process, with the request's own
   * cookies and address, so who may read it is decided exactly as for the
   * page (StatusPageMaintenanceCalendarFeed).
   */
  app.get(
    ["/maintenance.ics", "/status-page/:statusPageId/maintenance.ics"],
    StatusPageMaintenanceCalendarFeed.getRateLimitMiddleware(),
    StatusPageMaintenanceCalendarFeed.getHandler(),
  );

  /*
   * llms.txt routes (machine-readable entry point for AI agents). The root
   * route serves custom domains, which may belong to either a status page
   * or a public dashboard — dispatch on the domain type, same as the
   * custom-domain SPA fallback below.
   */
  app.get(
    "/llms.txt",
    async (req: ExpressRequest, res: ExpressResponse): Promise<void> => {
      const requestHostname: string = getRequestHostname(req);

      if (
        requestHostname &&
        !isPrimaryHostRequest(req) &&
        (await isDashboardDomain(requestHostname))
      ) {
        return handlePublicDashboardLlmsTxt(req, res);
      }

      return handleLlmsTxt(req, res);
    },
  );
  app.get("/status-page/:statusPageId/llms.txt", handleLlmsTxt);
  app.get(
    "/public-dashboard/:dashboardId/llms.txt",
    handlePublicDashboardLlmsTxt,
  );

  // Ahead of the Dashboard's static files and its root PWA files.
  registerBrandedDashboardManifest();

  registerFrontendApp({
    routePrefix: "/accounts",
    publicPath: AccountsPublicPath,
    indexViewPath: AccountsViewPath,
    primaryHostOnly: true,
    /*
     * A form's page on its own domain is this app's (serveFormDomainPage),
     * and loads its bundle from that domain.
     */
    staticFilesOnEveryHost: true,
    /*
     * A self-hosted server with no account yet: its sign-in page sends the
     * browser on to register (Identity/Utils/FirstAccount.ts).
     */
    getVariablesToRenderIndexPage: sendToRegisterBeforeFirstAccount,
  });

  registerFrontendApp(DashboardFrontendConfig);

  registerFrontendApp({
    routePrefix: "/admin",
    publicPath: AdminPublicPath,
    indexViewPath: AdminViewPath,
    primaryHostOnly: true,
    getVariablesToRenderIndexPage: ensureMasterAdminAccess,
  });

  registerFrontendApp(StatusPageFrontendConfig);

  registerFrontendApp(PublicDashboardFrontendConfig);

  registerDashboardRootPwaFiles();
  registerCustomDomainFallback();
  registerDashboardFallbackForPrimaryHost();
};

export default {
  init,
};
