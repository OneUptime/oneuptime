#!/usr/bin/env node
"use strict";

/*
 * Extracts all structured marketing catalogs, SEO descriptors, 29 competitor
 * comparisons, 43 OpenTelemetry framework guides + verification records,
 * pricing, claims, reviews, OSS friends, air-gapped topics, books catalog,
 * and AI discovery outputs into a deterministic gzipped JSON bundle embedded
 * by `crates/ou-home`.
 */

const fs = require("fs");
const path = require("path");
const zlib = require("zlib");
const tsNode = require("ts-node");

const REPO_ROOT = path.resolve(__dirname, "../..");
const HOME_ROOT = path.join(REPO_ROOT, "packages/Home");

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

function main() {
  const PageSEO = loadHome("Utils/PageSEO.ts");
  const ProductCompare = loadHome("Utils/ProductCompare.ts");
  const ProductComparePage = loadHome("Utils/ProductComparePage.ts");
  const Pricing = loadHome("Utils/Pricing.ts");
  const Claims = loadHome("Utils/Claims.ts");
  const Reviews = loadHome("Utils/Reviews.ts");
  const OSSFriends = loadHome("Utils/OSSFriends.ts");
  const SelfHosted = loadHome("Utils/SelfHosted.ts");
  const AirGapped = loadHome("Utils/AirGapped.ts");
  const AirGappedPages = loadHome("Utils/AirGappedPages.ts");
  const Databases = loadHome("Utils/Databases.ts");
  const Queues = loadHome("Utils/Queues.ts");
  const CloudMarketplaces = loadHome("Utils/CloudMarketplaces.ts");
  const CloudRecommendedMonitors = loadHome(
    "Utils/CloudRecommendedMonitors.ts",
  );
  const AppPlatforms = loadHome("Utils/AppPlatforms.ts");
  const CliPage = loadHome("Utils/CliPage.ts");
  const McpServerPage = loadHome("Utils/McpServerPage.ts");
  const Resellers = loadHome("Utils/Resellers.ts");
  const BookCatalog = loadHome("Utils/Books/BookCatalog.ts");
  const OpenTelemetryGuides = loadHome(
    "Utils/Integrations/OpenTelemetry/OpenTelemetryGuides.ts",
  );
  const IntegrationsIndex = loadHome(
    "Utils/Integrations/OpenTelemetry/IntegrationsIndex.ts",
  );
  const GuidePage = loadHome("Utils/Integrations/OpenTelemetry/GuidePage.ts");
  const GuideMarkdown = loadHome(
    "Utils/Integrations/OpenTelemetry/GuideMarkdown.ts",
  );
  const AIDiscovery = loadHome("Utils/AIDiscovery.ts");

  const homeUrl = "https://oneuptime.com";

  // 1. All 29 Product Comparisons
  const compareSlugs = ProductCompare.getProductCompareSlugs();
  const compareProducts = {};
  const comparePageLocals = {};
  const compareMarkdown = {};
  for (const slug of compareSlugs) {
    compareProducts[slug] = ProductCompare.default(slug);
    comparePageLocals[slug] =
      ProductComparePage.getProductComparePageLocals(slug);
    compareMarkdown[slug] = AIDiscovery.generateCompareMarkdown(slug, homeUrl);
  }

  // 2. All 43 OpenTelemetry Integration Guides
  const publishedGuides = OpenTelemetryGuides.getPublishedGuides();
  const guideSlugs = publishedGuides.map((item) => item.entry.slug);
  const guides = {};
  const guidePages = {};
  const guideMarkdown = {};
  for (const { entry, guide } of publishedGuides) {
    guides[entry.slug] = {
      slug: entry.slug,
      name: entry.name,
      language: entry.language,
      kind: entry.kind,
      summary: guide.cardDescription || guide.lead || "",
    };
    guidePages[entry.slug] = GuidePage.getGuidePageContent(entry.slug, homeUrl);
    guideMarkdown[entry.slug] = GuideMarkdown.generateGuideMarkdown(
      guide,
      homeUrl,
    );
  }
  const verificationsRaw = JSON.parse(
    fs.readFileSync(
      path.join(
        HOME_ROOT,
        "Utils/Integrations/OpenTelemetry/Verifications.json",
      ),
      "utf8",
    ),
  );

  // 3. All 12 Air-Gapped Topics
  const airGappedHub = AirGapped.getAirGappedContent();
  const airGappedTopics = {};
  const airGappedTopicMarkdown = {};
  for (const topic of AirGappedPages.AirGappedTopicPages) {
    const topicContent = AirGapped.getAirGappedTopicContent(topic.slug);
    airGappedTopics[topic.slug] = topicContent;
    airGappedTopicMarkdown[topic.slug] =
      AIDiscovery.generateAirGappedTopicMarkdown(homeUrl, topicContent);
  }

  // 4. Page SEO + Markdown mirrors for all known PageSEO paths
  const pageSeoEntries = PageSEO.PageSEOConfig || {};
  const pageMarkdown = {};
  for (const [routePath, seo] of Object.entries(pageSeoEntries)) {
    const md = AIDiscovery.generatePageMarkdown(seo, homeUrl);
    if (md) {
      pageMarkdown[routePath] = md;
    }
  }

  const mcpServerContent = McpServerPage.getMcpServerPageContent(homeUrl);
  const resellersContent = Resellers.getResellersPageContent();

  // Extract OSSFriends categories cleanly
  const ossFriendsList = (OSSFriends.default || []).map((friend) => ({
    ...friend,
    repositoryUrl: friend.repositoryUrl ? friend.repositoryUrl.toString() : "",
    websiteUrl: friend.websiteUrl ? friend.websiteUrl.toString() : "",
  }));
  const ossCategories = Array.from(
    new Set(ossFriendsList.map((f) => f.category).filter(Boolean)),
  );
  const reviewsLists = Reviews.default || Reviews;

  const pricingData = Pricing.default || {};

  const catalog = {
    version: 1,
    homeUrl,
    pageSeo: pageSeoEntries,
    comparePageTitles: PageSEO.ComparePageTitles || {},
    compareSlugs,
    compareGroups: ProductCompare.getCompareIndexGroups(),
    compareProducts,
    comparePageLocals,
    compareMarkdown,
    compareIndexJson: AIDiscovery.generateCompareIndexJson(homeUrl),
    productsJson: AIDiscovery.generateProductsJson(homeUrl),
    pricing: {
      plans: Pricing.PricingPlans,
      raw: pricingData,
      watchedTablePricing: Pricing.getWatchedTablePricingContent(),
      cloudMarketplaces: CloudMarketplaces.getCloudMarketplacesContent(),
      markdown: AIDiscovery.generatePricingMarkdown(homeUrl),
    },
    claims: {
      statuses: Claims.ClaimStatuses,
      categories: Claims.ClaimCategories,
      claims: Claims.Claims,
      matrix: Claims.getClaimsMatrix(),
      underReviewCount: Claims.getClaimsNeedingReview().length,
    },
    reviews: {
      all: Reviews.AllReviews,
      list1: reviewsLists.reviewsList1 || [],
      list2: reviewsLists.reviewsList2 || [],
      list3: reviewsLists.reviewsList3 || [],
    },
    ossFriends: {
      friends: ossFriendsList,
      categories: ossCategories,
    },
    selfHosted: SelfHosted.getSelfHostedContent(),
    airGapped: {
      hub: airGappedHub,
      hubMarkdown: AIDiscovery.generateAirGappedMarkdown(homeUrl, airGappedHub),
      productLinks: AirGappedPages.getAirGappedProductLinks(),
      topics: airGappedTopics,
      topicMarkdown: airGappedTopicMarkdown,
    },
    databases: Databases.getDatabasesPageContent(),
    queues: Queues.getQueuesPageContent(),
    cloudRecommendedMonitors:
      CloudRecommendedMonitors.getCloudRecommendedMonitorsContent(),
    appPlatforms: AppPlatforms.getAppPlatformsPageContent(),
    cli: CliPage.getCliPageContent(),
    mcpServer: {
      content: mcpServerContent,
      markdown: AIDiscovery.generateMcpServerMarkdown(
        homeUrl,
        mcpServerContent,
      ),
    },
    resellers: {
      content: resellersContent,
      markdown: AIDiscovery.generateResellersMarkdown(
        homeUrl,
        resellersContent,
      ),
    },
    books: {
      catalog: BookCatalog.Books || [BookCatalog.BackToMetal],
    },
    integrations: {
      guideSlugs,
      guides,
      guidePages,
      guideMarkdown,
      index: IntegrationsIndex.getIntegrationsIndexContent(homeUrl),
      indexMarkdown: GuideMarkdown.generateIntegrationsIndexMarkdown(homeUrl),
      featuredCards: IntegrationsIndex.getFeaturedGuideCards(),
      verifications: verificationsRaw,
    },
    aiDiscovery: {
      llmsTxt: AIDiscovery.generateLlmsTxt(homeUrl, []),
      llmsFullTxt: AIDiscovery.generateLlmsFullTxt(homeUrl, []),
      mcpManifest: AIDiscovery.generateMcpManifest(homeUrl),
      pageMarkdown,
    },
  };

  const outPath = path.join(
    REPO_ROOT,
    "rust/crates/ou-home/data/home-catalog.json.gz",
  );
  const serialized = `${JSON.stringify(catalog)}\n`;
  writeDeterministicGzip(outPath, serialized);
  const gzSize = fs.statSync(outPath).size;
  process.stdout.write(
    `Extracted Home catalog -> ${outPath} (${compareSlugs.length} compares, ${guideSlugs.length} OTel guides, ${Object.keys(airGappedTopics).length} air-gapped topics, ${Object.keys(pageSeoEntries).length} SEO pages, raw=${(serialized.length / 1024).toFixed(0)} KiB, gz=${(gzSize / 1024).toFixed(0)} KiB)\n`,
  );
}

main();
