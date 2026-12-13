/*
 * Renders each React frontend's page (FeatureSet/<name>/views/index.ejs)
 * once, as rust/Dockerfile.app builds the image, for the Rust app
 * (rust/crates/ou-app/src/frontend): with what Node's Frontend feature set
 * (packages/App/FeatureSet/Frontend/Index.ts) fills in that does not change
 * from one request to the next - the product's name, the Tailwind
 * stylesheet and the entry script the build wrote, the status page's and
 * public dashboard's fallback heads - and, where Node writes the request's
 * environment, a placeholder the Rust app fills in for each request.
 *
 * Each page is written as views/index.html, and as views/index.gtm.html
 * with Google Tag Manager, which Node loads on a server with billing. The
 * status page is also written as index.noindex.html and
 * index.gtm.noindex.html, for its preview addresses (/status-page/...),
 * which search engines must not keep.
 *
 * It also writes the docs' sidebar, FeatureSet/Docs/nav.json, from Nav.ts.
 *
 * Run it in packages/App, after the frontends are built:
 *
 *   node -r ts-node/register/transpile-only render-pages.js [packages/App]
 */
"use strict";

const fs = require("fs");
const path = require("path");
const ejs = require("ejs");

// ou_app::frontend::ENVIRONMENT_PLACEHOLDER
const ENVIRONMENT_PLACEHOLDER = "/*__ONEUPTIME_FRONTEND_ENVIRONMENT__*/";

const appRoot = path.resolve(process.argv[2] || process.cwd());
const featureSets = path.join(appRoot, "FeatureSet");

const {
  createFrontendEntryScriptLocator,
} = require("Common/Server/Utils/FrontendEntryScript");
const { findFrontendTailwindStylesheet } = require(
  path.join(featureSets, "Frontend", "FrontendTailwindStylesheet"),
);
const ProductBrandingUtil =
  require("Common/Types/Branding/ProductBranding").default;
const {
  getStatusPageThemeHead,
  STATUS_PAGE_THEME_FALLBACK,
} = require("Common/Types/StatusPage/StatusPageTheme");
const {
  getStatusPageStyleHeadSetting,
  STATUS_PAGE_VISUAL_THEME_FALLBACK,
} = require("Common/Types/StatusPage/StatusPageVisualTheme");
const {
  getStatusPageLanguageHead,
} = require("Common/Types/StatusPage/StatusPageLanguage");
const {
  getDashboardThemeHead,
} = require("Common/Types/Dashboard/DashboardTheme");
const ObjectID = require("Common/Types/ObjectID").default;

// What Node renders a status page with when it knows no page for the
// address (StatusPageFrontendConfig's fallback); isSearchEngineIndexingEnabled
// is set for each variant.
const statusPageFallback = () => {
  const languageHead = getStatusPageLanguageHead(null);
  return {
    title: "Status Page",
    description:
      "Status Page lets you see real-time information about the status of our services.",
    faviconUrl:
      "/status-page-api/favicon/" + ObjectID.getZeroObjectID().toString(),
    lang: languageHead.lang,
    dir: languageHead.dir,
    rssFeedPath: "/rss",
    statusPageTheme: getStatusPageThemeHead(STATUS_PAGE_THEME_FALLBACK),
    statusPageStyle: getStatusPageStyleHeadSetting(
      STATUS_PAGE_VISUAL_THEME_FALLBACK,
    ),
  };
};

// What Node renders a public dashboard with when it knows no dashboard
// for the address (PublicDashboardFrontendConfig's fallback).
const publicDashboardFallback = () => {
  return {
    title: "Dashboard",
    description: "View dashboard metrics and insights.",
    dashboardTheme: getDashboardThemeHead(null),
  };
};

const noVariables = () => {
  return {};
};

const frontends = [
  { routePrefix: "/accounts", folder: "Accounts", variables: noVariables },
  { routePrefix: "/dashboard", folder: "Dashboard", variables: noVariables },
  { routePrefix: "/admin", folder: "AdminDashboard", variables: noVariables },
  {
    routePrefix: "/status-page",
    folder: "StatusPage",
    variables: statusPageFallback,
    noindexVariant: true,
  },
  {
    routePrefix: "/public-dashboard",
    folder: "PublicDashboard",
    variables: publicDashboardFallback,
  },
];

// ou_app::frontend::page_file
const pageFile = (tagManager, noindex) => {
  return `index${tagManager ? ".gtm" : ""}${noindex ? ".noindex" : ""}.html`;
};

const render = (viewPath, variables) => {
  return new Promise((resolve, reject) => {
    ejs.renderFile(viewPath, variables, {}, (error, html) => {
      if (error) {
        return reject(error);
      }
      return resolve(html);
    });
  });
};

const renderFrontend = async (frontend) => {
  const folder = path.join(featureSets, frontend.folder);
  const distDirectory = path.join(folder, "public", "dist");
  const stylesheet = findFrontendTailwindStylesheet({
    distDirectory: distDirectory,
    hrefPrefix: `${frontend.routePrefix}/dist/`,
  });
  const entryScriptSrc = createFrontendEntryScriptLocator({
    distDirectory: distDirectory,
    srcPrefix: `${frontend.routePrefix}/dist/`,
  })();
  const variables = {
    productName: ProductBrandingUtil.getProductName(null),
    tailwindStylesheetHref: stylesheet ? stylesheet.href : null,
    entryScriptSrc: entryScriptSrc,
    frontendEnvironmentScript: ENVIRONMENT_PLACEHOLDER,
    ...frontend.variables(),
  };
  const viewPath = path.join(folder, "views", "index.ejs");
  const variants = [];
  for (const tagManager of [false, true]) {
    variants.push({ tagManager: tagManager, noindex: false });
    if (frontend.noindexVariant) {
      variants.push({ tagManager: tagManager, noindex: true });
    }
  }
  for (const variant of variants) {
    const pageVariables = {
      enableGoogleTagManager: variant.tagManager,
      ...variables,
    };
    if (frontend.noindexVariant) {
      pageVariables.isSearchEngineIndexingEnabled = !variant.noindex;
    }
    const html = await render(viewPath, pageVariables);
    if (!html.includes(ENVIRONMENT_PLACEHOLDER)) {
      throw new Error(
        `${viewPath} has no place for the environment: the Rust app could not fill it in.`,
      );
    }
    fs.writeFileSync(
      path.join(folder, "views", pageFile(variant.tagManager, variant.noindex)),
      html,
    );
  }
  // eslint-disable-next-line no-console
  console.log(
    `${frontend.folder}: ${entryScriptSrc}, ${stylesheet ? stylesheet.href : "no Tailwind stylesheet"}`,
  );
};

const writeDocsNav = () => {
  const nav = require(path.join(featureSets, "Docs", "Utils", "Nav")).default;
  const groups = nav.map((group) => {
    return {
      section: group.section,
      title: group.title,
      links: group.links.map((link) => {
        return {
          title: link.title,
          url: link.url,
          isGuide: Boolean(link.isGuide),
        };
      }),
    };
  });
  fs.writeFileSync(
    path.join(featureSets, "Docs", "nav.json"),
    JSON.stringify(groups),
  );
  // eslint-disable-next-line no-console
  console.log(`Docs: ${groups.length} sidebar groups`);
};

const main = async () => {
  for (const frontend of frontends) {
    await renderFrontend(frontend);
  }
  writeDocsNav();
};

main().catch((error) => {
  // eslint-disable-next-line no-console
  console.error(error);
  process.exit(1);
});
