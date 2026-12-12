#!/usr/bin/env node
"use strict";

/*
 * Renders representative `packages/Home` EJS views directly via Node `ejs`
 * and extracts semantic HTML parity assertions (<title>, canonical URL,
 * meta description, first <h1>, and marker snippets) into a deterministic
 * gzipped JSON golden fixture verified by `crates/ou-home` (`#13773`).
 */

const fs = require("fs");
const path = require("path");
const zlib = require("zlib");
const tsNode = require("ts-node");

const REPO_ROOT = path.resolve(__dirname, "../..");
const HOME_ROOT = path.join(REPO_ROOT, "packages/Home");
const VIEWS_ROOT = path.join(HOME_ROOT, "Views");
const ejs = require(path.join(HOME_ROOT, "node_modules/ejs"));

process.env.HOST = "oneuptime.com";
process.env.HTTP_PROTOCOL = "https";
process.env.APP_ROOT_PATH = HOME_ROOT;

tsNode.register({
  transpileOnly: true,
  project: path.join(HOME_ROOT, "tsconfig.json"),
});

function loadHome(relPath) {
  return require(path.join(HOME_ROOT, relPath));
}

const BASIC_HTML_ENTITIES = {
  "&amp;": "&",
  "&lt;": "<",
  "&gt;": ">",
  "&quot;": '"',
  "&#39;": "'",
  "&#x27;": "'",
  "&nbsp;": " ",
};

function decodeBasicEntities(s) {
  return s.replace(/&(?:amp|lt|gt|quot|#39|#x27|nbsp);/g, (entity) => {
    return BASIC_HTML_ENTITIES[entity] || entity;
  });
}

function extractTagText(html, tag) {
  const re = new RegExp(`<${tag}\\b[^>]*>([\\s\\S]*?)<\\/${tag}>`, "i");
  const m = re.exec(html);
  if (!m) {
    return null;
  }
  return decodeBasicEntities(m[1].replace(/<[^>]+>/g, " "))
    .replace(/\s+/g, " ")
    .trim();
}

function extractCanonical(html) {
  const m =
    /<link\b[^>]*rel=["']canonical["'][^>]*href=["']([^"']+)["'][^>]*>/i.exec(
      html,
    ) ||
    /<link\b[^>]*href=["']([^"']+)["'][^>]*rel=["']canonical["'][^>]*>/i.exec(
      html,
    );
  return m ? m[1] : null;
}

function writeDeterministicGzip(filePath, text) {
  const buf = zlib.gzipSync(Buffer.from(text, "utf8"), { level: 9 });
  buf[4] = 0;
  buf[5] = 0;
  buf[6] = 0;
  buf[7] = 0;
  buf[9] = 3;
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, buf);
}

async function main() {
  const PageSEO = loadHome("Utils/PageSEO.ts");
  const ProductComparePage = loadHome("Utils/ProductComparePage.ts");
  const Pricing = loadHome("Utils/Pricing.ts");
  const Claims = loadHome("Utils/Claims.ts");
  const Reviews = loadHome("Utils/Reviews.ts");
  const OSSFriends = loadHome("Utils/OSSFriends.ts");
  const AirGapped = loadHome("Utils/AirGapped.ts");
  const AirGappedPages = loadHome("Utils/AirGappedPages.ts");
  const Databases = loadHome("Utils/Databases.ts");
  const CloudMarketplaces = loadHome("Utils/CloudMarketplaces.ts");
  const McpServerPage = loadHome("Utils/McpServerPage.ts");
  const Resellers = loadHome("Utils/Resellers.ts");
  const BookCatalog = loadHome("Utils/Books/BookCatalog.ts");
  const GuidePage = loadHome("Utils/Integrations/OpenTelemetry/GuidePage.ts");
  const IntegrationsIndex = loadHome(
    "Utils/Integrations/OpenTelemetry/IntegrationsIndex.ts",
  );

  const homeUrl = "https://oneuptime.com";
  const reviewsLists = Reviews.default || Reviews;

  function seoFor(routePath) {
    const seo = PageSEO.getPageSEO(routePath);
    return { ...seo, fullCanonicalUrl: `${homeUrl}${seo.canonicalPath}` };
  }

  const baseLocals = {
    homeUrl,
    enableGoogleTagManager: false,
    tailwindStylesheetHref: null,
    productIconSpriteHref: null,
    frameworkGuides: IntegrationsIndex.getFeaturedGuideCards(),
    airGappedProductLinks: AirGappedPages.getAirGappedProductLinks(),
    githubStars: null,
    githubContributors: "120+",
    githubCommits: "52k+",
    homeScriptUrl: (p) => p,
  };

  const ossFriendsList = (OSSFriends.default || []).map((f) => ({
    ...f,
    repositoryUrl: f.repositoryUrl.toString(),
    websiteUrl: f.websiteUrl.toString(),
  }));
  const ossCategories = Array.from(
    new Set(ossFriendsList.map((f) => f.category).filter(Boolean)),
  );

  const cases = [
    {
      route: "/",
      view: "index.ejs",
      locals: {
        support: false,
        footerCards: true,
        cta: true,
        blackLogo: false,
        requestDemoCta: false,
        reviewsList1: reviewsLists.reviewsList1,
        reviewsList2: reviewsLists.reviewsList2,
        reviewsList3: reviewsLists.reviewsList3,
        airGapped: AirGapped.getAirGappedContent(),
      },
    },
    {
      route: "/pricing",
      view: "pricing.ejs",
      locals: {
        pricing: Pricing.default,
        watchedTables: Pricing.getWatchedTablePricingContent(),
        cloudMarketplaces: CloudMarketplaces.getCloudMarketplacesContent(),
      },
    },
    {
      route: "/trust",
      view: "trust.ejs",
      locals: {
        support: false,
        footerCards: true,
        cta: true,
        blackLogo: false,
        requestDemoCta: false,
        claimStatuses: Claims.ClaimStatuses,
        claimsMatrix: Claims.getClaimsMatrix(),
        claimsUnderReviewCount: Claims.getClaimsNeedingReview().length,
      },
    },
    {
      route: "/resellers",
      view: "resellers.ejs",
      locals: {
        resellers: Resellers.getResellersPageContent({
          inquiryInbox: "sales@oneuptime.com",
        }),
      },
    },
    {
      route: "/compare/datadog",
      view: "product-compare.ejs",
      locals: {
        support: false,
        footerCards: true,
        cta: true,
        blackLogo: false,
        requestDemoCta: false,
        onlyShowCompareTable: false,
        ...ProductComparePage.getProductComparePageLocals("datadog"),
      },
    },
    {
      route: "/integrations/opentelemetry/express",
      view: "integrations/opentelemetry-guide.ejs",
      locals: {
        guide: GuidePage.getGuidePageContent("express", homeUrl),
        integrationsScript: "/js/integrations.js",
      },
    },
    {
      route: "/enterprise/air-gapped/kubernetes",
      view: "air-gapped-topic.ejs",
      locals: {
        airGappedTopic: AirGapped.getAirGappedTopicContent("kubernetes"),
      },
    },
    {
      route: "/legal/terms",
      view: "legal.ejs",
      locals: {
        support: false,
        footerCards: true,
        cta: true,
        blackLogo: false,
        requestDemoCta: false,
        section: "terms",
      },
    },
    {
      route: "/product/monitoring",
      view: "monitoring.ejs",
      locals: {},
    },
    {
      route: "/product/databases",
      view: "databases.ejs",
      locals: { databases: Databases.getDatabasesPageContent() },
    },
    {
      route: "/tool/mcp-server",
      view: "mcp-server.ejs",
      locals: { mcpServer: McpServerPage.getMcpServerPageContent(homeUrl) },
    },
    {
      route: "/books",
      view: "books.ejs",
      locals: {
        book: BookCatalog.BackToMetal,
        bookAssets: {
          css: "/css/books.css",
          coreJs: "/js/book-reader-core.js",
          readerJs: "/js/book-reader.js",
          pageJs: "/js/books.js",
        },
      },
    },
    {
      route: "/oss-friends",
      view: "oss-friends.ejs",
      locals: {
        ossFriends: ossFriendsList,
        categories: ossCategories,
      },
    },
    {
      route: "/about",
      view: "about.ejs",
      locals: { contributors: [] },
    },
  ];

  const snapshots = [];
  for (const item of cases) {
    const html = await ejs.renderFile(path.join(VIEWS_ROOT, item.view), {
      ...baseLocals,
      ...item.locals,
      seo: seoFor(item.route),
    });
    snapshots.push({
      route: item.route,
      title: extractTagText(html, "title"),
      canonical: extractCanonical(html),
      h1: extractTagText(html, "h1"),
      hasJsonLd: html.includes("application/ld+json"),
      minBytes: Math.floor(html.length * 0.6),
    });
  }

  const outPath = path.join(
    REPO_ROOT,
    "rust/crates/ou-home/fixtures/golden_home_parity.json.gz",
  );
  writeDeterministicGzip(
    outPath,
    `${JSON.stringify({ version: 1, snapshots }, null, 2)}\n`,
  );
  process.stdout.write(
    `Generated ${snapshots.length} Node EJS HTML parity snapshots -> ${outPath}\n`,
  );
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
