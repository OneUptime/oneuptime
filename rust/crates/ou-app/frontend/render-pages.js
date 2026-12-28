/*
 * Renders each React frontend's page (FeatureSet/<name>/views/index.ejs)
 * once, as rust/Dockerfile.app builds the image, for the Rust app
 * (rust/crates/ou-app/src/frontend): with what Node's Frontend feature set
 * (packages/App/FeatureSet/Frontend/Index.ts) fills in that does not change
 * from one request to the next - the product's name, the Tailwind
 * stylesheet and the entry script the build wrote - and, in each place
 * where Node writes what a request names, a marker the Rust app writes it
 * over (ou_app::frontend::page::Slot): the environment, and a status page's
 * or public dashboard's own title, description, theme and the rest.
 *
 * Each page is written as views/index.html, and as views/index.gtm.html
 * with Google Tag Manager, which Node loads on a server with billing. Where
 * Node writes a part only into some pages, each page is written with and
 * without it: a status page's and a public dashboard's with the robots tag
 * that keeps a page out of search results (.noindex), and a status page's
 * with the script that tells the app which page its domain is (.bootstrap).
 * The sign-in app's page for a form on its own domain is written as
 * views/index.form.html.
 *
 * The markers are checked as the pages are written: the page Node renders
 * for each sample status page, dashboard and form below is the page written
 * here with the sample's values over its markers, escaped as EJS escapes
 * them - so a view that comes to write a value another way stops the build
 * rather than the Rust app serving a page Node would not.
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

// ou_app::frontend::page::Slot's markers: capitals and underscores, which
// EJS writes as they are.
const SLOTS = {
  title: "__OU_PAGE_TITLE__",
  description: "__OU_PAGE_DESCRIPTION__",
  faviconUrl: "__OU_PAGE_FAVICON_URL__",
  lang: "__OU_PAGE_LANG__",
  dir: "__OU_PAGE_DIR__",
  rssFeedPath: "__OU_PAGE_RSS_FEED_PATH__",
  themeSetting: "__OU_PAGE_THEME_SETTING__",
  themeClassAttribute: "__OU_PAGE_THEME_CLASS_ATTRIBUTE__",
  colorScheme: "__OU_PAGE_COLOR_SCHEME__",
  themeColor: "__OU_PAGE_THEME_COLOR__",
  style: "__OU_PAGE_STYLE__",
  bootstrap: "__OU_PAGE_BOOTSTRAP__",
  formDomainPageTitle: "__OU_FORM_DOMAIN_PAGE_TITLE__",
  productName: "__OU_PRODUCT_NAME__",
  productDescription: "__OU_PRODUCT_DESCRIPTION__",
  productFaviconUrl: "__OU_PRODUCT_FAVICON_URL__",
};

const DEFAULT_PRODUCT_NAME = "OneUptime";
const DEFAULT_PRODUCT_DESCRIPTION =
  "OneUptime - the complete open-source observability platform.";

/*
 * A theme's class name is rendered as this, and the attribute it lands in
 * then made one marker: a page without the class has no attribute at all.
 */
const THEME_CLASS_NAME = "__OU_PAGE_THEME_CLASS__";

const appRoot = path.resolve(process.argv[2] || process.cwd());
const featureSets = path.join(appRoot, "FeatureSet");

const { createFrontendEntryScriptLocator } = require(
  path.join(appRoot, "scripts", "FrontendEntryScript"),
);
const { findFrontendTailwindStylesheet } = require(
  path.join(appRoot, "scripts", "FrontendTailwindStylesheet"),
);
const ProductBrandingUtil =
  require("Common/Types/Branding/ProductBranding").default;
const PublicPageTheme = require("Common/Types/Theme/PublicPageTheme").default;
const {
  getStatusPageThemeHead,
} = require("Common/Types/StatusPage/StatusPageTheme");
const {
  getStatusPageStyleHeadSetting,
} = require("Common/Types/StatusPage/StatusPageVisualTheme");
const {
  getStatusPageLanguageHead,
} = require("Common/Types/StatusPage/StatusPageLanguage");
const {
  STATUS_PAGE_BOOTSTRAP_VIEW_VARIABLE,
  getStatusPageBootstrap,
  getStatusPageBootstrapScriptJson,
} = require("Common/Types/StatusPage/StatusPageBootstrap");
const {
  getDashboardThemeHead,
} = require("Common/Types/Dashboard/DashboardTheme");

// The markers, as one pattern.
const SLOT_PATTERN = new RegExp(
  Object.values(SLOTS)
    .map((marker) => {
      return marker.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    })
    .join("|"),
  "g",
);

// `page` with each marker `values` names replaced, in one pass.
const fill = (page, values) => {
  return page.replace(SLOT_PATTERN, (marker) => {
    return Object.prototype.hasOwnProperty.call(values, marker)
      ? values[marker]
      : marker;
  });
};

// EJS's <%= %>.
const escape = (value) => {
  return ejs.escapeXML(String(value));
};

// `marker` over the one place `text` is in `page`.
const markOnce = (page, text, marker, where) => {
  const at = page.indexOf(text);
  if (at === -1 || page.indexOf(text, at + 1) !== -1) {
    throw new Error(`${where}: expected ${JSON.stringify(text)} once.`);
  }
  return page.slice(0, at) + marker + page.slice(at + text.length);
};

// `marker` over `text` in the page's <html> tag.
const markHtmlTag = (page, text, marker, where) => {
  const start = page.indexOf("<html");
  const end = page.indexOf(">", start);
  if (start === -1 || end === -1) {
    throw new Error(`${where}: no <html> tag.`);
  }
  const tag = markOnce(page.slice(start, end), text, marker, where);
  return page.slice(0, start) + tag + page.slice(end);
};

// What a page's theme head is rendered with: a marker for each part.
const markedThemeHead = () => {
  return {
    setting: SLOTS.themeSetting,
    htmlClassName: THEME_CLASS_NAME,
    colorScheme: SLOTS.colorScheme,
    themeColor: SLOTS.themeColor,
  };
};

// What the Rust app writes over a theme head's markers (ThemeHead::write).
const themeHeadValues = (head) => {
  return {
    [SLOTS.themeSetting]: escape(head.setting),
    [SLOTS.themeClassAttribute]: head.htmlClassName
      ? ` class="${escape(head.htmlClassName)}"`
      : "",
    [SLOTS.colorScheme]: escape(head.colorScheme),
    [SLOTS.themeColor]: escape(head.themeColor),
  };
};

const markThemeClass = (page, where) => {
  return markOnce(
    page,
    ` class="${THEME_CLASS_NAME}"`,
    SLOTS.themeClassAttribute,
    where,
  );
};

/*
 * A status page (StatusPageFrontendConfig): what Node renders its page with
 * (getVariablesToRenderIndexPage), written with markers, and samples of it.
 */
const statusPage = {
  variants: [
    { noindex: false, bootstrap: false },
    { noindex: true, bootstrap: false },
    { noindex: false, bootstrap: true },
    { noindex: true, bootstrap: true },
  ],
  variables: (variant) => {
    return {
      title: SLOTS.title,
      description: SLOTS.description,
      faviconUrl: SLOTS.faviconUrl,
      lang: SLOTS.lang,
      dir: "ltr",
      rssFeedPath: SLOTS.rssFeedPath,
      isSearchEngineIndexingEnabled: !variant.noindex,
      statusPageTheme: markedThemeHead(),
      statusPageStyle: SLOTS.style,
      [STATUS_PAGE_BOOTSTRAP_VIEW_VARIABLE]: variant.bootstrap
        ? SLOTS.bootstrap
        : null,
    };
  },
  mark: (page, where) => {
    // The view writes `rtl` for `rtl` and `ltr` for anything else.
    const marked = markHtmlTag(
      page,
      ' dir="ltr"',
      ` dir="${SLOTS.dir}"`,
      where,
    );
    return markThemeClass(marked, where);
  },
  samples: () => {
    const bootstrap = getStatusPageBootstrap({
      statusPageId: "8b8b2a32-1b1f-4a52-9a36-3d0c5c5f6c11",
      host: "status.acme.test",
      isOpenToEveryone: true,
    });
    return [
      [PublicPageTheme.Dark, "Bold", "ar"],
      [PublicPageTheme.System, "Minimal", "en"],
      [PublicPageTheme.Light, "Compact", "fa"],
    ].map(([theme, visualTheme, language]) => {
      const languageHead = getStatusPageLanguageHead(language);
      const themeHead = getStatusPageThemeHead(theme);
      const style = getStatusPageStyleHeadSetting(visualTheme);
      const page = {
        title: `Acme "Status" <live> & 'more'`,
        description: "Up & running <always>",
        faviconUrl: "/status-page-api/favicon/status.acme.test?a=1&b='2'",
        rssFeedPath: "/status-page/8b8b2a32/rss",
        bootstrapJson: getStatusPageBootstrapScriptJson(bootstrap),
      };
      return {
        variables: (variant) => {
          return {
            title: page.title,
            description: page.description,
            faviconUrl: page.faviconUrl,
            lang: languageHead.lang,
            dir: languageHead.dir,
            rssFeedPath: page.rssFeedPath,
            isSearchEngineIndexingEnabled: !variant.noindex,
            statusPageTheme: themeHead,
            statusPageStyle: style,
            [STATUS_PAGE_BOOTSTRAP_VIEW_VARIABLE]: variant.bootstrap
              ? page.bootstrapJson
              : null,
          };
        },
        // StatusPageHead::write
        values: {
          [SLOTS.title]: escape(page.title),
          [SLOTS.description]: escape(page.description),
          [SLOTS.faviconUrl]: escape(page.faviconUrl),
          [SLOTS.lang]: escape(languageHead.lang || "en"),
          [SLOTS.dir]: languageHead.dir === "rtl" ? "rtl" : "ltr",
          [SLOTS.rssFeedPath]: escape(page.rssFeedPath || "/rss"),
          [SLOTS.style]: escape(style || "modern"),
          [SLOTS.bootstrap]: page.bootstrapJson,
          ...themeHeadValues(themeHead),
        },
      };
    });
  },
};

// A public dashboard (PublicDashboardFrontendConfig).
const publicDashboard = {
  variants: [
    { noindex: false, bootstrap: false },
    { noindex: true, bootstrap: false },
  ],
  // Node sets isSearchEngineIndexingEnabled only where no dashboard answers.
  variables: (variant) => {
    return {
      title: SLOTS.title,
      description: SLOTS.description,
      dashboardTheme: markedThemeHead(),
      ...(variant.noindex ? { isSearchEngineIndexingEnabled: false } : {}),
    };
  },
  mark: markThemeClass,
  samples: () => {
    return [PublicPageTheme.Dark, PublicPageTheme.System, null].map((theme) => {
      const themeHead = getDashboardThemeHead(theme);
      const dashboard = {
        title: `Board "One" <live> & 'more'`,
        description: "Numbers & <more>",
      };
      return {
        variables: (variant) => {
          return {
            title: dashboard.title,
            description: dashboard.description,
            dashboardTheme: themeHead,
            ...(variant.noindex
              ? { isSearchEngineIndexingEnabled: false }
              : {}),
          };
        },
        // PublicDashboardHead::write
        values: {
          [SLOTS.title]: escape(dashboard.title),
          [SLOTS.description]: escape(dashboard.description),
          ...themeHeadValues(themeHead),
        },
      };
    });
  },
};

const markProductDescription = (page, where) => {
  return markOnce(
    page,
    `<meta name="description" content="${SLOTS.productName}">`,
    `<meta name="description" content="${SLOTS.productDescription}">`,
    where,
  );
};

// The sign-in app's page for a form on its own domain (serveFormDomainPage).
const formDomainPage = {
  variables: (withFavicon) => {
    return {
      enableGoogleTagManager: false,
      isFormDomainPage: true,
      formDomainPageTitle: SLOTS.formDomainPageTitle,
      ...(withFavicon ? { productFaviconUrl: SLOTS.productFaviconUrl } : {}),
    };
  },
  samples: (withFavicon) => {
    const title = `Feedback "form" <live> & 'more'`;
    const faviconUrl = "/api/file/brand-icon?a=1&b='2'";
    return [
      {
        variables: () => {
          return {
            enableGoogleTagManager: false,
            isFormDomainPage: true,
            formDomainPageTitle: title,
            ...(withFavicon ? { productFaviconUrl: faviconUrl } : {}),
          };
        },
        values: {
          [SLOTS.formDomainPageTitle]: escape(title),
          ...(withFavicon
            ? { [SLOTS.productFaviconUrl]: escape(faviconUrl) }
            : {}),
        },
      },
    ];
  },
};

const brandingSamples = (mode) => {
  const renamed = `Acme "Ops" <HQ> & 'Co'`;
  const faviconUrl = "/api/file/brand-icon?a=1&b='2'";
  if (mode === "branded") {
    return [
      {
        variables: () => {
          return {
            productName: renamed,
            productFaviconUrl: "",
          };
        },
        values: {
          [SLOTS.productName]: escape(renamed),
          [SLOTS.productDescription]: escape(renamed),
        },
      },
    ];
  }
  if (mode === "favicon") {
    return [
      {
        variables: () => {
          return {
            productName: renamed,
            productFaviconUrl: faviconUrl,
          };
        },
        values: {
          [SLOTS.productName]: escape(renamed),
          [SLOTS.productDescription]: escape(renamed),
          [SLOTS.productFaviconUrl]: escape(faviconUrl),
        },
      },
      {
        variables: () => {
          return {
            productName: DEFAULT_PRODUCT_NAME,
            productFaviconUrl: faviconUrl,
          };
        },
        values: {
          [SLOTS.productName]: escape(DEFAULT_PRODUCT_NAME),
          [SLOTS.productDescription]: escape(DEFAULT_PRODUCT_DESCRIPTION),
          [SLOTS.productFaviconUrl]: escape(faviconUrl),
        },
      },
    ];
  }
  return [];
};

const frontends = [
  {
    routePrefix: "/accounts",
    folder: "Accounts",
    brandable: true,
    formDomainPage: formDomainPage,
  },
  { routePrefix: "/dashboard", folder: "Dashboard", brandable: true },
  { routePrefix: "/admin", folder: "AdminDashboard", brandable: true },
  { routePrefix: "/status-page", folder: "StatusPage", page: statusPage },
  {
    routePrefix: "/public-dashboard",
    folder: "PublicDashboard",
    page: publicDashboard,
  },
];

// ou_app::frontend::page::PageVariant::file / branded_file / favicon_file / tailwind_file
const pageFile = (variant) => {
  const brandingSuffix =
    variant.branding === "favicon"
      ? ".favicon"
      : variant.branding === "branded"
        ? ".branded"
        : "";
  return `index${variant.tagManager ? ".gtm" : ""}${variant.noindex ? ".noindex" : ""}${variant.bootstrap ? ".bootstrap" : ""}${brandingSuffix}${variant.tailwindRuntime ? ".tailwind" : ""}.html`;
};

// ou_app::frontend::page::FORM_DOMAIN_PAGE_FILE / FORM_DOMAIN_FAVICON_PAGE_FILE
const FORM_DOMAIN_PAGE_FILE = "index.form.html";
const FORM_DOMAIN_FAVICON_PAGE_FILE = "index.form.favicon.html";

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

/*
 * Renders `view` with `variables` and `markers` - its page with a marker in
 * each place a request's value goes - and checks it: for each sample, Node's
 * page is the page with the sample's values over its markers.
 */
const renderMarkedPage = async (data) => {
  const { viewPath, variables, markers, mark, samples, where } = data;
  const page = mark(
    await render(viewPath, { ...variables, ...markers }),
    where,
  );
  if (!page.includes(ENVIRONMENT_PLACEHOLDER)) {
    throw new Error(
      `${where} has no place for the environment: the Rust app could not fill it in.`,
    );
  }
  for (const marker of Object.values(SLOTS)) {
    if (Object.values(markers).includes(marker) && !page.includes(marker)) {
      throw new Error(`${where} does not write ${marker}.`);
    }
  }
  for (const sample of samples) {
    const nodePage = await render(viewPath, {
      ...variables,
      ...sample.variables(),
    });
    if (fill(page, sample.values) !== nodePage) {
      throw new Error(
        `${where}: with a sample's values over its markers, the page is not the one Node renders.`,
      );
    }
  }
  return page;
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
  };
  const viewPath = path.join(folder, "views", "index.ejs");
  const write = (file, html) => {
    fs.writeFileSync(path.join(folder, "views", file), html);
  };
  const pageKind = frontend.page;
  const variants = pageKind
    ? pageKind.variants
    : [{ noindex: false, bootstrap: false }];
  const tailwindModes =
    frontend.folder === "StatusPage" ? [false, true] : [false];
  const brandingModes = frontend.brandable
    ? ["default", "branded", "favicon"]
    : ["default"];
  for (const tagManager of [false, true]) {
    for (const tailwindRuntime of tailwindModes) {
      for (const branding of brandingModes) {
        for (const variant of variants) {
          const pageVariant = {
            tagManager: tagManager,
            tailwindRuntime: tailwindRuntime,
            branding: branding,
            ...variant,
          };
          const pageVariables = {
            enableGoogleTagManager: tagManager,
            ...variables,
            ...(tailwindRuntime ? { tailwindStylesheetHref: null } : {}),
          };
          const brandingMarkers =
            branding === "favicon"
              ? {
                  productName: SLOTS.productName,
                  productFaviconUrl: SLOTS.productFaviconUrl,
                }
              : branding === "branded"
                ? {
                    productName: SLOTS.productName,
                    productFaviconUrl: "",
                  }
                : {};
          const where = `${viewPath} (${pageFile(pageVariant)})`;
          const html = await renderMarkedPage({
            viewPath: viewPath,
            variables: pageVariables,
            markers: {
              ...(pageKind ? pageKind.variables(variant) : {}),
              ...brandingMarkers,
            },
            mark: (page, targetWhere) => {
              const step = pageKind ? pageKind.mark(page, targetWhere) : page;
              return branding !== "default"
                ? markProductDescription(step, targetWhere)
                : step;
            },
            samples: pageKind
              ? pageKind.samples().map((sample) => {
                  return {
                    variables: () => {
                      return sample.variables(variant);
                    },
                    values: sample.values,
                  };
                })
              : brandingSamples(branding),
            where: where,
          });
          write(pageFile(pageVariant), html);
        }
      }
    }
  }
  if (frontend.formDomainPage) {
    const formPage = frontend.formDomainPage;
    for (const [file, withFavicon] of [
      [FORM_DOMAIN_PAGE_FILE, false],
      [FORM_DOMAIN_FAVICON_PAGE_FILE, true],
    ]) {
      write(
        file,
        await renderMarkedPage({
          viewPath: viewPath,
          variables: variables,
          markers: formPage.variables(withFavicon),
          mark: (page) => {
            return page;
          },
          samples: formPage.samples(withFavicon),
          where: `${viewPath} (${file})`,
        }),
      );
    }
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
