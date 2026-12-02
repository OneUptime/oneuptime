/*
 * AI/LLM discovery surfaces for the marketing site: llms.txt, llms-full.txt,
 * the MCP well-known manifest, markdown variants of marketing pages (*.md)
 * and the /data/*.json endpoints.
 *
 * Everything here is generated from data that already drives the HTML pages
 * (PageSEO, Pricing, ProductCompare, Reviews) so the two can never drift.
 * These functions are pure (no filesystem or database access) — callers pass
 * in the home URL and, where needed, the blog post list.
 */

import PageSEOConfig, { PageSEOData } from "./PageSEO";
import Pricing, { PricingPlans } from "./Pricing";
import { WatchedTablePricingConfig } from "Common/Server/EnvironmentConfig";
import { describeWatchedTablePricing } from "Common/Types/Billing/PayAsYouGoPricing";
import { ResellersPageContent } from "./Resellers";
import {
  AirGappedPageContent,
  AirGappedStep,
  AirGappedTopicContent,
} from "./AirGapped";
import {
  AirGappedTopicCapability,
  AirGappedTopicCard,
  AirGappedTopicChange,
  AirGappedTopicChangeStatus,
  AirGappedTopicConfigureStep,
  AirGappedTopicFaq,
} from "./AirGappedPages";
import {
  CloudMarketplaceLink,
  CloudMarketplacesContent,
  getCloudMarketplacesContent,
} from "./CloudMarketplaces";
import ProductCompare, {
  CapabilityScorecardItem,
  Product,
  PricingTier,
  UseCaseComparison,
  WorkflowScenario,
  getProductCompareSlugs,
} from "./ProductCompare";
import {
  CompareExperience,
  CompareImportMapping,
  CompareStackExample,
  CompareStackLayer,
  CompareSwitchRoute,
  CompareSwitchStep,
  getCompareExperience,
} from "./ProductCompareExperience";
import { getUnlimitedPlansNote } from "./ProductComparePage";
import BlogTag from "./BlogTag";
import {
  McpServerClientSetup,
  McpServerDocsMarkdownPath,
  McpServerPageContent,
  McpServerPagePath,
  McpServerPlanNote,
  McpServerTool,
} from "./McpServerPage";
import { JSONObject } from "Common/Types/JSON";
import { markdownTableCell } from "Common/Utils/Markdown/MarkdownTableCell";
import { McpOAuthScopeUtil } from "Common/Types/Mcp/McpOAuthScope";

/*
 * Minimal blog post shape so this module does not depend on the blog utils
 * (which pull in server-only modules and the blog filesystem). The blog's
 * post list (BlogPostHeader) is one.
 */
export interface RecentBlogPostLink {
  title: string;
  description: string;
  fileName: string;
  tags: Array<string>;
}

// A topic llms.txt lists blog posts under, and the tags its posts carry.
export interface BlogTopic {
  name: string;
  tags: Array<string>;
}

export interface BlogTopicPosts {
  name: string;
  posts: Array<RecentBlogPostLink>;
}

/*
 * What OneUptime does, as the blog tags it. Most of the blog's posts are on
 * other subjects - Kubernetes storage, Terraform, databases - so the newest
 * posts are often on none of these; llms.txt lists the newest on each one
 * instead. "Using OneUptime" comes first: its posts are about the product.
 */
export const BLOG_TOPICS: ReadonlyArray<BlogTopic> = [
  { name: "Using OneUptime", tags: ["OneUptime"] },
  {
    name: "Monitoring",
    tags: [
      "Monitoring",
      "Uptime Monitoring",
      "Synthetic Monitoring",
      "Website Monitoring",
      "API Monitoring",
      "Cloud Monitoring",
      "Network Monitoring",
      "Performance Monitoring",
    ],
  },
  {
    name: "Incident management and on-call",
    tags: [
      "Incident Management",
      "Incident Response",
      "On-Call",
      "Alerting",
      "Runbook",
      "Postmortem",
    ],
  },
  { name: "Status pages", tags: ["Status Page"] },
  { name: "OpenTelemetry", tags: ["OpenTelemetry", "OpenTelemetry Collector"] },
  {
    name: "Logs, metrics and traces",
    tags: [
      "Observability",
      "Logging",
      "Log Management",
      "Metric",
      "Metrics",
      "Tracing",
      "Distributed Tracing",
      "APM",
    ],
  },
  {
    name: "SRE and reliability",
    tags: [
      "SRE",
      "Site Reliability Engineering",
      "Reliability",
      "SLO",
      "Error Budget",
      "Chaos Engineering",
    ],
  },
];

export const BLOG_POSTS_PER_TOPIC: number = 5;

// A topic, where it comes in BLOG_TOPICS, and the posts it lists so far.
interface BlogTopicSlot {
  order: number;
  topic: BlogTopicPosts;
}

/*
 * The newest posts on each of BLOG_TOPICS, from posts listed newest first
 * (BlogPostUtil.getBlogPostList): each topic gets its newest posts that an
 * earlier topic does not list, so a post on several topics is listed once.
 * A topic with no posts is left out. Tags match as tag pages do, by slug
 * (BlogTag.getSlug), so "On-Call" and "on call" are one tag. One pass over
 * the posts, which stops once every topic is full.
 */
export function getBlogPostsByTopic(
  posts: ReadonlyArray<RecentBlogPostLink>,
): Array<BlogTopicPosts> {
  const topics: Array<BlogTopicPosts> = [];
  const slotOfSlug: Map<string, BlogTopicSlot> = new Map();

  for (const topic of BLOG_TOPICS) {
    const slot: BlogTopicSlot = {
      order: topics.length,
      topic: { name: topic.name, posts: [] },
    };

    topics.push(slot.topic);

    for (const tag of topic.tags) {
      const slug: string = BlogTag.getSlug(tag);

      if (!slotOfSlug.has(slug)) {
        slotOfSlug.set(slug, slot);
      }
    }
  }

  // Each tag as written, slugged once: the posts carry about 21,000.
  const slugOfTag: Map<string, string> = new Map();
  let openTopics: number = topics.length;

  for (const post of posts) {
    if (openTopics === 0) {
      break;
    }

    // The first of the post's topics that still has room.
    let first: BlogTopicSlot | undefined = undefined;

    for (const tag of post.tags) {
      let slug: string | undefined = slugOfTag.get(tag);

      if (slug === undefined) {
        slug = BlogTag.getSlug(tag);
        slugOfTag.set(tag, slug);
      }

      const slot: BlogTopicSlot | undefined = slotOfSlug.get(slug);

      if (
        slot &&
        slot.topic.posts.length < BLOG_POSTS_PER_TOPIC &&
        (!first || slot.order < first.order)
      ) {
        first = slot;
      }
    }

    if (first) {
      first.topic.posts.push(post);

      if (first.topic.posts.length === BLOG_POSTS_PER_TOPIC) {
        openTopics--;
      }
    }
  }

  return topics.filter((topic: BlogTopicPosts): boolean => {
    return topic.posts.length > 0;
  });
}

/*
 * The blog, a section per topic: each post's page, the address to cite, and
 * its Markdown copy beside it. Nothing while no post is on any topic, as when
 * the blog's checkout is missing.
 */
function blogSections(
  baseUrl: string,
  posts: ReadonlyArray<RecentBlogPostLink>,
): Array<string> {
  const topics: Array<BlogTopicPosts> = getBlogPostsByTopic(posts);

  if (topics.length === 0) {
    return [];
  }

  const lines: Array<string> = [
    "## Blog",
    "",
    `- [All posts](${baseUrl}/blog): every post, newest first`,
  ];

  for (const topic of topics) {
    lines.push("", `## Blog: ${topic.name}`, "");

    for (const post of topic.posts) {
      const postUrl: string = `${baseUrl}/blog/post/${post.fileName}`;

      lines.push(
        `- [${post.title}](${postUrl}/view): ${post.description} ([Markdown](${postUrl}/markdown))`,
      );
    }
  }

  return lines;
}

function normalizeBaseUrl(homeUrl: string): string {
  return (homeUrl || "https://oneuptime.com").replace(/\/$/, "");
}

// "Status Page | Free Public & Private Status Pages | OneUptime" -> "Status Page"
function shortTitle(seo: PageSEOData): string {
  if (seo.softwareApplication?.name) {
    return seo.softwareApplication.name;
  }
  return (seo.title.split("|")[0] || seo.title).trim();
}

function getPagesByType(pageType: PageSEOData["pageType"]): Array<PageSEOData> {
  return Object.values(PageSEOConfig).filter((seo: PageSEOData) => {
    return seo.pageType === pageType;
  });
}

function formatPlanValue(value: string | boolean): string {
  if (value === true) {
    return "Yes";
  }
  if (value === false) {
    return "No";
  }
  return value;
}

/*
 * A value in a markdown table cell: every "|" kept in its cell and every
 * line break made a space (markdownTableCell).
 */
function tableCell(value: string): string {
  return markdownTableCell(value);
}

/*
 * ProductCompare feature cells use "tick" as a sentinel for a checkmark and
 * "" for "not available".
 */
function formatCompareValue(value: string): string {
  if (value === "tick") {
    return "Yes";
  }
  if (!value || !value.trim()) {
    return "No";
  }
  return value;
}

const machineReadableSection: (baseUrl: string) => Array<string> = (
  baseUrl: string,
): Array<string> => {
  return [
    "## Machine-Readable Resources",
    "",
    `- [OpenAPI specification](${baseUrl}/api/openapi/spec): full REST API schema for the OneUptime platform`,
    `- [MCP server manifest](${baseUrl}/.well-known/mcp.json): connect AI agents to OneUptime via Model Context Protocol (endpoint: ${baseUrl}/mcp)`,
    `- [Connect an AI agent](${baseUrl}${McpServerPagePath}.md): the address, how to sign in, each client's setup and the plan it needs`,
    `- [Documentation index for LLMs](${baseUrl}/docs/llms.txt): all docs pages with raw markdown variants`,
    `- [API reference](${baseUrl}/reference): human-friendly API documentation`,
    `- [Pricing (JSON)](${baseUrl}/data/pricing.json): plans and feature matrix as JSON`,
    `- [Pricing (Markdown)](${baseUrl}/pricing.md): plans and feature matrix as markdown`,
    `- [Products (JSON)](${baseUrl}/data/products.json): every product with description and feature list`,
    `- [Comparisons (JSON)](${baseUrl}/data/compare.json): OneUptime vs other tools`,
    `- [Customer reviews (JSON)](${baseUrl}/data/reviews.json)`,
    `- [Governed claims matrix (JSON)](${baseUrl}/data/claims.json): every published claim about service levels, support, compliance, encryption, deployment, migration, scale, discounts, and contract terms, with its status, qualifier, evidence, and source document`,
    `- [Blog RSS feed](${baseUrl}/blog/rss.xml): every post's page answers \`Accept: text/markdown\` with the post as Markdown, which is also at /blog/post/<post>/markdown`,
  ];
};

/*
 * The OpenTelemetry guides (Utils/Integrations/OpenTelemetry), each as its
 * Markdown copy: the index first, then a guide per framework in the
 * catalog's order, as the PageSEO register lists them.
 */
function integrationsSection(baseUrl: string): Array<string> {
  return [
    "## Integrations",
    "",
    ...getPagesByType("integration").map((seo: PageSEOData): string => {
      return `- [${shortTitle(seo)}](${baseUrl}${seo.canonicalPath}.md): ${seo.description}`;
    }),
  ];
}

export function generateLlmsTxt(
  homeUrl: string,
  blogPosts: ReadonlyArray<RecentBlogPostLink>,
): string {
  const baseUrl: string = normalizeBaseUrl(homeUrl);
  const lines: Array<string> = [];

  lines.push("# OneUptime");
  lines.push("");
  lines.push(
    "> OneUptime is an open-source (Apache 2.0), all-in-one observability platform: uptime monitoring, status pages, incident management, on-call scheduling and alerting, logs, metrics, traces, error tracking, dashboards, workflow automation, runbooks and an AI reliability agent. Available as a cloud service at https://oneuptime.com or self-hosted.",
  );
  lines.push("");
  lines.push(
    "Most marketing pages on this site have a markdown variant: append `.md` to the page path (for example `/pricing.md` or `/product/monitoring.md`).",
  );
  lines.push("");
  lines.push(...machineReadableSection(baseUrl));

  lines.push("");
  lines.push("## Products");
  lines.push("");
  for (const seo of getPagesByType("product")) {
    lines.push(
      `- [${shortTitle(seo)}](${baseUrl}${seo.canonicalPath}.md): ${seo.description}`,
    );
  }

  lines.push("");
  lines.push("## Solutions");
  lines.push("");
  for (const seo of getPagesByType("solutions")) {
    lines.push(
      `- [${shortTitle(seo)}](${baseUrl}${seo.canonicalPath}.md): ${seo.description}`,
    );
  }

  lines.push("");
  lines.push("## Industries");
  lines.push("");
  for (const seo of getPagesByType("industry")) {
    lines.push(
      `- [${shortTitle(seo)}](${baseUrl}${seo.canonicalPath}.md): ${seo.description}`,
    );
  }

  lines.push("");
  lines.push("## Enterprise");
  lines.push("");
  for (const seo of getPagesByType("enterprise")) {
    lines.push(
      `- [${shortTitle(seo)}](${baseUrl}${seo.canonicalPath}.md): ${seo.description}`,
    );
  }
  lines.push(
    `- [Trust Center](${baseUrl}/trust): certifications, attestations, and the governed claims matrix`,
  );
  lines.push(
    `- [Claims matrix (JSON)](${baseUrl}/data/claims.json): every published claim with its status, qualifier, evidence, and source document`,
  );

  lines.push("");
  lines.push("## Compare OneUptime");
  lines.push("");
  for (const slug of getProductCompareSlugs()) {
    const product: Product = ProductCompare(slug);
    lines.push(
      `- [OneUptime vs ${product.productName}](${baseUrl}/compare/${slug}.md): ${product.tagline}`,
    );
  }

  lines.push("");
  lines.push(...integrationsSection(baseUrl));

  lines.push("");
  lines.push("## Pricing");
  lines.push("");
  for (const plan of PricingPlans) {
    lines.push(`- ${plan.name}: ${plan.monthlyPricePerUser}`);
  }
  lines.push(
    `- Full feature matrix: [markdown](${baseUrl}/pricing.md) / [JSON](${baseUrl}/data/pricing.json)`,
  );

  lines.push("");
  lines.push("## Docs & Support");
  lines.push("");
  lines.push(`- [Documentation](${baseUrl}/docs)`);
  lines.push(
    `- [Documentation for LLMs](${baseUrl}/docs/llms.txt): index of all docs with raw markdown links`,
  );
  lines.push(`- [API Reference](${baseUrl}/reference)`);
  lines.push(
    `- [MCP Server](${baseUrl}/tool/mcp-server.md): query and manage OneUptime from AI agents`,
  );
  lines.push(`- [Support](${baseUrl}/support)`);
  lines.push(
    "- [Source code on GitHub](https://github.com/OneUptime/oneuptime)",
  );

  const blog: Array<string> = blogSections(baseUrl, blogPosts);

  if (blog.length > 0) {
    lines.push("");
    lines.push(...blog);
  }

  lines.push("");
  lines.push("## Optional");
  lines.push("");
  lines.push(
    `- [llms-full.txt](${baseUrl}/llms-full.txt): expanded version of this file with full product, pricing and comparison detail inline`,
  );
  lines.push("");

  return lines.join("\n");
}

export function generateLlmsFullTxt(
  homeUrl: string,
  blogPosts: ReadonlyArray<RecentBlogPostLink>,
): string {
  const baseUrl: string = normalizeBaseUrl(homeUrl);
  const lines: Array<string> = [];

  lines.push("# OneUptime");
  lines.push("");
  lines.push(
    "> OneUptime is an open-source (Apache 2.0), all-in-one observability platform: uptime monitoring, status pages, incident management, on-call scheduling and alerting, logs, metrics, traces, error tracking, dashboards, workflow automation, runbooks and an AI reliability agent. Available as a cloud service at https://oneuptime.com or self-hosted.",
  );
  lines.push("");
  lines.push(...machineReadableSection(baseUrl));

  lines.push("");
  lines.push("## Products");
  for (const seo of getPagesByType("product")) {
    lines.push("");
    lines.push(`### ${shortTitle(seo)}`);
    lines.push("");
    lines.push(seo.description);
    lines.push("");
    lines.push(`Page: ${baseUrl}${seo.canonicalPath}`);
    if (seo.softwareApplication) {
      lines.push("");
      lines.push("Features:");
      lines.push("");
      for (const feature of seo.softwareApplication.features) {
        lines.push(`- ${feature}`);
      }
    }
  }

  lines.push("");
  lines.push(generatePricingMarkdown(homeUrl));

  lines.push("");
  lines.push("## Comparisons");
  for (const slug of getProductCompareSlugs()) {
    const product: Product = ProductCompare(slug);
    lines.push("");
    lines.push(`### OneUptime vs ${product.productName}`);
    lines.push("");
    lines.push(product.description);
    lines.push("");
    lines.push(
      `Full comparison: ${baseUrl}/compare/${slug} (markdown: ${baseUrl}/compare/${slug}.md)`,
    );
    for (const difference of product.keyDifferences || []) {
      lines.push(`- ${difference.title}: ${difference.description}`);
    }
  }

  lines.push("");
  lines.push(...integrationsSection(baseUrl));

  const blog: Array<string> = blogSections(baseUrl, blogPosts);

  if (blog.length > 0) {
    lines.push("");
    lines.push(...blog);
  }

  lines.push("");

  return lines.join("\n");
}

/*
 * Links named in a sentence, as the pages write them: "[A](a) or [B](b)".
 */
function marketplaceLinksSentence(
  links: ReadonlyArray<CloudMarketplaceLink>,
): string {
  return links
    .map((link: CloudMarketplaceLink): string => {
      return `${link.separator}[${link.name}](${link.url})`;
    })
    .join("");
}

export function generatePricingMarkdown(
  homeUrl: string,
  cloudMarketplaces: CloudMarketplacesContent = getCloudMarketplacesContent(),
): string {
  const baseUrl: string = normalizeBaseUrl(homeUrl);
  const lines: Array<string> = [];

  lines.push("## Pricing");
  lines.push("");
  lines.push(
    "> OneUptime pricing starts free. Paid plans are priced per user per month. Telemetry (logs, metrics, traces) is billed on usage at $0.10/GB ingested. Self-hosting the open-source platform is free.",
  );
  lines.push("");
  lines.push(
    `Data Observability: ${describeWatchedTablePricing(WatchedTablePricingConfig)}. Views are free.`,
  );
  lines.push("");
  lines.push("| Plan | Price (monthly billing) | Price (yearly billing) |");
  lines.push("|---|---|---|");
  for (const plan of PricingPlans) {
    lines.push(
      `| ${plan.name} | ${tableCell(plan.monthlyPricePerUser)} | ${tableCell(plan.yearlyMonthlyPricePerUser)} |`,
    );
  }
  lines.push("");
  lines.push(`Canonical page: ${baseUrl}/pricing`);

  // The line under the plans: OneUptime Cloud's public marketplace listings.
  if (cloudMarketplaces.publicListings.cloud.length > 0) {
    lines.push("");
    lines.push(
      `Prefer to pay on your cloud bill? Buy OneUptime Cloud on ${marketplaceLinksSentence(cloudMarketplaces.publicListings.cloud)}, at the same prices. Every marketplace: ${baseUrl}${cloudMarketplaces.sectionPath}`,
    );
  }

  for (const category of Pricing) {
    lines.push("");
    lines.push(`### ${category.name}`);
    lines.push("");
    lines.push("| Feature | Free | Growth | Scale | Enterprise |");
    lines.push("|---|---|---|---|---|");
    for (const feature of category.data) {
      const cells: Array<string> = ["free", "growth", "scale", "enterprise"];
      const row: string = cells
        .map((planKey: string) => {
          return tableCell(formatPlanValue(feature.plans[planKey] ?? "No"));
        })
        .join(" | ");
      lines.push(`| ${tableCell(feature.name)} | ${row} |`);
    }
  }

  lines.push("");

  return lines.join("\n");
}

/*
 * Markdown variant of a marketing page, generated from its SEO/structured
 * data. Rich for product pages (feature lists); title + description for the
 * rest.
 */
export function generatePageMarkdown(
  seo: PageSEOData,
  homeUrl: string,
): string {
  const baseUrl: string = normalizeBaseUrl(homeUrl);
  const lines: Array<string> = [];

  lines.push(`# ${shortTitle(seo)}`);
  lines.push("");
  lines.push(`> ${seo.description}`);
  lines.push("");
  lines.push(`Canonical page: ${baseUrl}${seo.canonicalPath}`);

  if (seo.softwareApplication) {
    lines.push("");
    lines.push("## Features");
    lines.push("");
    for (const feature of seo.softwareApplication.features) {
      lines.push(`- ${feature}`);
    }
  }

  lines.push("");
  lines.push("## Learn More");
  lines.push("");
  lines.push(
    `- [All OneUptime products and links for LLMs](${baseUrl}/llms.txt)`,
  );
  lines.push(`- [Pricing](${baseUrl}/pricing.md)`);
  lines.push(`- [Documentation](${baseUrl}/docs)`);
  lines.push(`- [Sign up](${baseUrl}/accounts/register)`);
  lines.push("");

  return lines.join("\n");
}

/*
 * The Resellers page's cloud marketplaces section, as markdown: each
 * marketplace with its listings as the page shows them (a link where the
 * listing is public, "coming soon" where it is not, one line for a
 * marketplace with none), and nothing while no listing is public.
 */
function cloudMarketplacesMarkdown(
  baseUrl: string,
  marketplaces: CloudMarketplacesContent,
): Array<string> {
  if (!marketplaces.hasPublicListing) {
    return [];
  }

  const lines: Array<string> = [];

  lines.push("");
  lines.push("## Buy through your cloud marketplace");
  lines.push("");
  lines.push(
    `Buy OneUptime with the cloud account you already have, and pay for it on your cloud bill. OneUptime Cloud is run by OneUptime, at the prices on ${baseUrl}/pricing. OneUptime Enterprise runs in your own Kubernetes cluster, for ${marketplaces.enterprisePricePerUserHour} per user per hour, with no license key to activate: ${baseUrl}${marketplaces.enterpriseGuidePath}`,
  );
  lines.push("");

  for (const card of marketplaces.marketplaces) {
    if (!card.hasPublicListing) {
      lines.push(`- ${card.name}: coming soon`);
      continue;
    }

    lines.push(`- ${card.name}`);
    for (const listing of card.listings) {
      lines.push(
        listing.listingUrl
          ? `  - [${listing.productName}](${listing.listingUrl}): ${listing.detail}`
          : `  - ${listing.productName}: ${listing.detail}, coming soon`,
      );
    }
  }

  lines.push("");
  lines.push(
    `For annual pricing or a volume discount, ask for a private offer, which you accept on your marketplace: ${baseUrl}${marketplaces.privateOfferPath}`,
  );

  return lines;
}

/*
 * /tool/mcp-server.md: how to connect an agent to OneUptime, from the same
 * content the page renders (Utils/McpServerPage.ts) - the address, each
 * client's setup, an API key for an agent nobody is there to sign in for, what
 * it needs from a plan, and the tools to expect. llms.txt sends agents here,
 * so this is all one needs to connect, not a summary of the page.
 */
export function generateMcpServerMarkdown(
  homeUrl: string,
  content: McpServerPageContent,
): string {
  const baseUrl: string = normalizeBaseUrl(homeUrl);
  const seo: PageSEOData | undefined = PageSEOConfig[McpServerPagePath];
  const lines: Array<string> = [];

  lines.push("# OneUptime MCP Server");
  lines.push("");
  if (seo) {
    lines.push(`> ${seo.description}`);
    lines.push("");
  }
  lines.push(`Canonical page: ${baseUrl}${McpServerPagePath}`);

  lines.push("");
  lines.push("## Connect");
  lines.push("");
  lines.push(
    `Address: \`${content.endpoint}\` (streamable HTTP). There is nothing to install.`,
  );
  lines.push("");
  lines.push(
    `${content.signIn} Any other client that supports MCP authorization works the same way.`,
  );

  content.clientSetups.forEach((setup: McpServerClientSetup) => {
    lines.push("");
    lines.push(`### ${setup.client}`);
    lines.push("");
    lines.push(setup.instruction);
    if (setup.code) {
      lines.push("");
      lines.push(`\`\`\`${setup.code.language}`);
      lines.push(...setup.code.lines);
      lines.push("```");
    }
  });

  lines.push("");
  lines.push("## Agents that run unattended");
  lines.push("");
  lines.push(content.apiKey);
  lines.push("");
  lines.push("```bash");
  lines.push(content.apiKeyCommand);
  lines.push("```");

  lines.push("");
  lines.push("## Plans");
  lines.push("");
  lines.push(`- ${content.plan}`);
  lines.push(`- ${content.selfHosted}`);
  lines.push(`- ${content.publicTools}`);

  lines.push("");
  lines.push("## What it can do");
  lines.push("");
  for (const feature of seo?.softwareApplication?.features || []) {
    lines.push(`- ${feature}`);
  }
  lines.push("");
  lines.push("Tools for reading what a person asks about:");
  lines.push("");
  content.tools.forEach((tool: McpServerTool) => {
    lines.push(`- \`${tool.name}\`: ${tool.description}`);
  });
  lines.push("");
  lines.push(`Every tool, by name: ${content.endpoint}/tools`);

  lines.push("");
  lines.push("## Learn More");
  lines.push("");
  lines.push(
    `- [The full guide](${baseUrl}${McpServerDocsMarkdownPath}): every client, API keys, permissions and troubleshooting`,
  );
  lines.push(`- [MCP server manifest](${baseUrl}/.well-known/mcp.json)`);
  lines.push(`- [Pricing](${baseUrl}/pricing.md)`);
  lines.push(
    `- [All OneUptime products and links for LLMs](${baseUrl}/llms.txt)`,
  );
  lines.push(`- [Sign up](${baseUrl}/accounts/register)`);
  lines.push("");

  return lines.join("\n");
}

/*
 * /resellers.md: the resellers by region, from the same content the page
 * renders (Utils/Resellers.ts), the cloud marketplaces, and how to become a
 * reseller.
 */
export function generateResellersMarkdown(
  homeUrl: string,
  content: ResellersPageContent,
): string {
  const baseUrl: string = normalizeBaseUrl(homeUrl);
  const seo: PageSEOData | undefined = PageSEOConfig["/resellers"];
  const lines: Array<string> = [];

  lines.push("# Resellers");
  lines.push("");
  if (seo) {
    lines.push(`> ${seo.description}`);
    lines.push("");
  }
  lines.push(`Canonical page: ${baseUrl}/resellers`);

  lines.push("");
  lines.push("## Resellers by region");

  if (content.regions.length === 0) {
    lines.push("");
    lines.push(
      "No resellers are listed yet. Buy OneUptime directly instead: start for free, or talk to the team.",
    );
  }

  for (const group of content.regions) {
    lines.push("");
    lines.push(`### ${group.region}`);
    lines.push("");
    for (const reseller of group.resellers) {
      const localName: string = reseller.localName
        ? ` (${reseller.localName})`
        : "";
      lines.push(
        `- [${reseller.name}](${reseller.websiteUrl})${localName}, ${reseller.location}: ${reseller.summary}`,
      );
    }
  }

  lines.push(...cloudMarketplacesMarkdown(baseUrl, content.cloudMarketplaces));

  lines.push("");
  lines.push("## Become a reseller");
  lines.push("");
  lines.push(
    `Companies that want to sell OneUptime can send the form at ${baseUrl}/resellers#become-a-reseller, or email ${content.form.fallbackEmail}.`,
  );

  lines.push("");
  lines.push("## Learn More");
  lines.push("");
  lines.push(
    `- [All OneUptime products and links for LLMs](${baseUrl}/llms.txt)`,
  );
  lines.push(`- [Pricing](${baseUrl}/pricing.md)`);
  lines.push(`- [Request a demo](${baseUrl}/enterprise/demo.md)`);
  lines.push(`- [Sign up](${baseUrl}/accounts/register)`);
  lines.push("");

  return lines.join("\n");
}

/*
 * A docs or site address as an absolute link: the page writes them rooted
 * ("/docs/..."), and a markdown reader has no page to resolve them against.
 */
function absoluteLink(baseUrl: string, href: string): string {
  return href.startsWith("/") ? `${baseUrl}${href}` : href;
}

/*
 * /enterprise/air-gapped.md: the air-gapped page, section by section, from
 * the same content the page renders (Utils/AirGapped.ts) - who it is for,
 * what runs inside, the four steps and the values they set, every
 * connection out and what to use instead, AI on a model the customer runs,
 * compliance, and the questions buyers ask.
 */
export function generateAirGappedMarkdown(
  homeUrl: string,
  content: AirGappedPageContent,
): string {
  const baseUrl: string = normalizeBaseUrl(homeUrl);
  const seo: PageSEOData | undefined = PageSEOConfig[content.pagePath];
  const pageUrl: string = `${baseUrl}${content.pagePath}`;
  const lines: Array<string> = [];

  lines.push(`# ${seo ? shortTitle(seo) : "Air-Gapped Installs"}`);
  lines.push("");
  if (seo) {
    lines.push(`> ${seo.description}`);
    lines.push("");
  }
  lines.push(`Canonical page: ${pageUrl}`);

  lines.push("");
  lines.push("## Who it's for");
  lines.push("");
  for (const audience of content.audiences) {
    lines.push(`- **${audience.title}**: ${audience.description}`);
  }

  lines.push("");
  lines.push("## What runs inside your network");
  lines.push("");
  for (const capability of content.capabilities) {
    const more: string = capability.link
      ? ` ([${capability.link.label}](${absoluteLink(baseUrl, capability.link.href)}))`
      : "";
    lines.push(`- **${capability.title}**: ${capability.description}${more}`);
  }

  lines.push("");
  lines.push("## Air-gapped, product by product");
  lines.push("");
  for (const topic of content.topics) {
    lines.push(
      `- [${topic.title}](${baseUrl}${topic.path}.md): ${topic.summary}`,
    );
  }

  lines.push("");
  lines.push("## Four steps to an air-gapped install");
  lines.push("");
  lines.push(
    "The same Helm chart every self-hosted install runs. There is no special air-gapped build.",
  );
  lines.push("");
  content.steps.forEach((step: AirGappedStep, index: number) => {
    // The settings a step names, in brackets - none for a step that has none.
    const settings: string =
      step.settings.length > 0
        ? ` (${step.settings
            .map((setting: string): string => {
              return `\`${setting}\``;
            })
            .join(", ")})`
        : "";
    const more: string = step.link
      ? ` See [${step.link.label}](${absoluteLink(baseUrl, step.link.href)}).`
      : "";
    lines.push(
      `${index + 1}. **${step.title}**: ${step.description}${settings}${more}`,
    );
  });
  lines.push("");
  lines.push(
    `The chart is signed with OneUptime's key, fingerprint ${content.signingKey.fingerprintHalves.join(" ")} (${content.signingKey.url}).`,
  );
  lines.push("");
  lines.push("The values.yaml of an air-gapped install:");
  lines.push("");
  lines.push("```yaml");
  lines.push(content.valuesYaml);
  lines.push("```");
  lines.push("");
  lines.push(content.valuesCaption);
  lines.push("");
  lines.push(
    `${content.upgradeNote} See [Upgrading](${absoluteLink(baseUrl, content.docs.upgrading)}).`,
  );

  lines.push("");
  lines.push("## What reaches out, and what to use instead");
  lines.push("");
  lines.push(
    "Four things reach out on their own unless you change a setting. Everything else reaches out only once you set it up.",
  );
  lines.push("");
  lines.push("| Connection | Where it goes | When | Inside an air gap |");
  lines.push("|---|---|---|---|");
  for (const connection of content.connections) {
    const name: string = connection.onByDefault
      ? `${connection.name} (on by default)`
      : connection.name;
    lines.push(
      `| ${tableCell(name)} | ${tableCell(connection.destination)} | ${tableCell(connection.when)} | ${tableCell(connection.inside)} |`,
    );
  }
  lines.push("");
  lines.push(
    `The exact addresses each integration needs: [connections out of your network](${absoluteLink(baseUrl, content.docs.connectionsOut)}). Every setting that lets OneUptime reach private addresses: [private network access](${absoluteLink(baseUrl, content.docs.privateNetworkAccess)}).`,
  );

  lines.push("");
  lines.push("## OneUptime AI, on a model you run");
  lines.push("");
  for (const option of content.ai.options) {
    lines.push(`- **${option.title}**: ${option.description}`);
  }
  lines.push("");
  lines.push("```bash");
  lines.push(content.ai.envExample);
  lines.push("```");
  lines.push("");
  lines.push(content.ai.setup);
  lines.push("");
  lines.push(content.ai.safety);
  lines.push("");
  lines.push(
    `See [LLM providers](${absoluteLink(baseUrl, content.docs.llmProviders)}).`,
  );

  lines.push("");
  lines.push("## Compliance and data residency");
  lines.push("");
  for (const point of content.compliance) {
    lines.push(`- **${point.title}**: ${point.description}`);
  }

  lines.push("");
  lines.push("## Everything your security review asks for");
  lines.push("");
  for (const item of content.evidence.items) {
    lines.push(
      `- **${item.title}**: ${item.description} See [${item.link.label}](${absoluteLink(baseUrl, item.link.href)}).`,
    );
  }
  lines.push("");
  lines.push("Verify an image before it crosses:");
  lines.push("");
  lines.push("```bash");
  lines.push(content.evidence.verifyCommand);
  lines.push("```");

  lines.push("");
  lines.push("## Questions buyers ask");
  for (const faq of content.faqs) {
    lines.push("");
    lines.push(`### ${faq.question}`);
    lines.push("");
    lines.push(faq.answer);
  }

  lines.push("");
  lines.push("## Plan your install");
  lines.push("");
  lines.push(
    `Book a working session with OneUptime's engineers at ${pageUrl}#plan-your-install, or email ${content.planCall.email}.`,
  );

  lines.push("");
  lines.push("## Learn More");
  lines.push("");
  lines.push(
    `- [Self-hosted deployment](${baseUrl}/enterprise/self-hosted.md)`,
  );
  lines.push(
    `- [Self-hosted architecture](${absoluteLink(baseUrl, content.docs.architecture)})`,
  );
  lines.push(
    `- [Air-gapped installation](${absoluteLink(baseUrl, content.docs.installation)})`,
  );
  lines.push(
    `- [Offline license activation](${absoluteLink(baseUrl, content.docs.offlineActivation)})`,
  );
  lines.push(
    `- [Supply chain security](${absoluteLink(baseUrl, content.docs.supplyChain)})`,
  );
  lines.push(
    `- [Hardening guide](${absoluteLink(baseUrl, content.docs.hardening)})`,
  );
  lines.push(
    `- [NIST SP 800-53 control mapping](${absoluteLink(baseUrl, content.docs.nist80053)})`,
  );
  lines.push(`- [Helm chart configuration](${content.helmDocs.configuration})`);
  lines.push(
    `- [All OneUptime products and links for LLMs](${baseUrl}/llms.txt)`,
  );
  lines.push("");

  return lines.join("\n");
}

// What each change's status says, as the page's pill words it.
const AIR_GAPPED_CHANGE_STATUS_WORDS: Record<
  AirGappedTopicChangeStatus,
  string
> = {
  "change-a-setting": "Change a setting",
  "use-your-own": "Use your own",
  "needs-a-route": "Needs a route",
};

/*
 * /enterprise/air-gapped/<product>.md: one product behind an air gap, section
 * by section, from the same content the page renders (Utils/AirGappedPages.ts)
 * - what runs inside, what changes, what to configure, the same four steps as
 * every air-gapped install, and the questions buyers ask.
 */
export function generateAirGappedTopicMarkdown(
  homeUrl: string,
  content: AirGappedTopicContent,
): string {
  const baseUrl: string = normalizeBaseUrl(homeUrl);
  const hubUrl: string = `${baseUrl}${content.hub.pagePath}`;
  const lines: Array<string> = [];

  lines.push(`# ${content.title}`);
  lines.push("");
  lines.push(`> ${content.seo.description}`);
  lines.push("");
  lines.push(`Canonical page: ${baseUrl}${content.path}`);
  lines.push("");
  lines.push(content.lead);

  lines.push("");
  lines.push(`## ${content.inside.title}`);
  lines.push("");
  lines.push(content.inside.lead);
  lines.push("");
  for (const capability of content.inside
    .capabilities as Array<AirGappedTopicCapability>) {
    lines.push(
      `- **${capability.title}**: ${capability.description} ([${capability.link.label}](${absoluteLink(baseUrl, capability.link.href)}))`,
    );
  }

  lines.push("");
  lines.push(`## ${content.changes.title}`);
  lines.push("");
  lines.push(content.changes.lead);
  lines.push("");
  lines.push(
    "| Feature | With a route out | Inside an air gap | What it takes |",
  );
  lines.push("|---|---|---|---|");
  for (const change of content.changes.rows as Array<AirGappedTopicChange>) {
    lines.push(
      `| ${tableCell(change.name)} | ${tableCell(change.usually)} | ${tableCell(change.inside)} | ${AIR_GAPPED_CHANGE_STATUS_WORDS[change.status]} |`,
    );
  }
  lines.push("");
  lines.push(
    `Every connection a self-hosted install makes: [what reaches out, and what to use instead](${hubUrl}#connections-out).`,
  );

  lines.push("");
  lines.push(`## ${content.configure.title}`);
  lines.push("");
  lines.push(content.configure.lead);
  lines.push("");
  content.configure.steps.forEach(
    (step: AirGappedTopicConfigureStep, index: number) => {
      lines.push(`${index + 1}. **${step.title}**: ${step.description}`);
    },
  );
  lines.push("");
  lines.push(`\`\`\`${content.configure.code.language}`);
  lines.push(content.configure.code.text);
  lines.push("```");
  lines.push("");
  lines.push(
    `${content.configure.caption} See [${content.configure.link.label}](${absoluteLink(baseUrl, content.configure.link.href)}).`,
  );

  lines.push("");
  lines.push("## The same four steps as every air-gapped install");
  lines.push("");
  content.hub.steps.forEach(
    (step: { key: string; title: string }, index: number) => {
      lines.push(`${index + 1}. [${step.title}](${hubUrl}#step-${step.key})`);
    },
  );

  lines.push("");
  lines.push("## Questions buyers ask");
  for (const faq of content.faqs as Array<AirGappedTopicFaq>) {
    lines.push("");
    lines.push(`### ${faq.question}`);
    lines.push("");
    lines.push(faq.answer);
  }

  lines.push("");
  lines.push("## Plan your install");
  lines.push("");
  lines.push(
    `Book a working session with OneUptime's engineers at ${hubUrl}#plan-your-install, or email ${content.hub.email}.`,
  );

  lines.push("");
  lines.push("## Learn More");
  lines.push("");
  lines.push(`- [Air-gapped installs](${hubUrl}.md)`);
  lines.push(
    `- [${content.product.label}](${absoluteLink(baseUrl, content.product.href)}.md)`,
  );
  for (const related of content.related as Array<AirGappedTopicCard>) {
    lines.push(`- [${related.title}](${baseUrl}${related.path}.md)`);
  }
  lines.push(
    `- [All OneUptime products and links for LLMs](${baseUrl}/llms.txt)`,
  );
  lines.push("");

  return lines.join("\n");
}

const STACK_STATUS_LABEL: Record<CompareStackLayer["status"], string> = {
  core: "Built in",
  partial: "Partial",
  addon: "Add-on",
  missing: "Not included",
};

// The fence language of a snippet, from its file name.
const snippetLanguage: (fileName: string) => string = (
  fileName: string,
): string => {
  if (fileName.endsWith(".yaml") || fileName.endsWith(".yml")) {
    return "yaml";
  }
  if (fileName.endsWith(".js")) {
    return "javascript";
  }
  if (fileName.endsWith(".sh")) {
    return "bash";
  }
  return "";
};

/*
 * The four jobs of a reliability stack: what the tool does of each, what
 * teams add next to it, and what OneUptime runs (the page's #consolidation).
 */
const compareStackSection: (
  product: Product,
  experience: CompareExperience,
) => Array<string> = (
  product: Product,
  experience: CompareExperience,
): Array<string> => {
  const companions: number = experience.stack.companionCount;
  const jobs: number = experience.stack.layers.length;
  const inFull: number = experience.stack.layers.filter(
    (layer: CompareStackLayer) => {
      return layer.status === "core";
    },
  ).length;
  /*
   * A tool that covers none of the jobs (Freshping, now discontinued) is not
   * counted as one of the tools a team runs today.
   */
  const coversNone: boolean = jobs > 0 && companions === jobs;
  let summary: string = `${product.productName} covers part of each job. OneUptime does every one of them in full, in one platform.`;

  if (coversNone) {
    summary = `${product.productName} covers none of the ${jobs} jobs today. OneUptime does all ${jobs}, in one platform.`;
  } else if (companions > 0) {
    summary = `${product.productName} plus ${companions} more ${companions === 1 ? "tool" : "tools"} for the jobs it leaves out, against one OneUptime platform for all of them.`;
  } else if (inFull === jobs) {
    summary = `${product.productName} covers all ${jobs} jobs. So does OneUptime, open source and on one data model.`;
  } else if (inFull > 0) {
    summary = `${product.productName} does ${inFull} of the ${jobs} jobs in full. OneUptime does all ${jobs}.`;
  }

  const lines: Array<string> = [
    "",
    "## Your Stack, Consolidated",
    "",
    summary,
    "",
    `| Job | ${tableCell(product.productName)} | ${coversNone ? "Teams use instead" : "Teams add"} | OneUptime |`,
    "|---|---|---|---|",
  ];

  for (const layer of experience.stack.layers) {
    const teamsAdd: string =
      layer.status === "missing"
        ? layer.examples
            .map((example: CompareStackExample) => {
              return example.name;
            })
            .join(", ")
        : "";

    const status: string = STACK_STATUS_LABEL[layer.status];
    // A label that only repeats the status ("Not included") is said once.
    const coverage: string =
      layer.competitorLabel.trim().toLowerCase() === status.toLowerCase()
        ? status
        : `${status}: ${layer.competitorLabel}`;

    lines.push(
      `| ${tableCell(layer.job)} | ${tableCell(coverage)} | ${tableCell(teamsAdd || "-")} | ${tableCell(layer.oneuptimeLabel)} |`,
    );
  }

  return lines;
};

// How a team moves over from the tool (the page's #migration).
const compareSwitchSection: (
  product: Product,
  experience: CompareExperience,
  baseUrl: string,
) => Array<string> = (
  product: Product,
  experience: CompareExperience,
  baseUrl: string,
): Array<string> => {
  const plan: CompareExperience["switchPlan"] = experience.switchPlan;
  const lines: Array<string> = [
    "",
    `## Switching from ${product.productName}`,
    "",
    `**${plan.headline}** ${plan.intro}`,
  ];

  if (plan.importer) {
    lines.push("");
    lines.push(`### Import from ${plan.importer.toolName}`);
    lines.push("");
    lines.push(
      `Under Project Settings > Advanced > Import from another tool. Guide: ${baseUrl}${plan.importer.docsHref}`,
    );
    lines.push("");
    lines.push(`| ${tableCell(plan.importer.toolName)} | OneUptime | How |`);
    lines.push("|---|---|---|");
    for (const mapping of plan.importer
      .mappings as Array<CompareImportMapping>) {
      lines.push(
        `| ${tableCell(mapping.from)} | ${tableCell(mapping.to)} | ${tableCell(mapping.how)} |`,
      );
    }
  }

  if (plan.snippet) {
    lines.push("");
    lines.push(`### ${plan.snippet.fileName}`);
    lines.push("");
    lines.push(plan.snippet.caption);
    lines.push("");
    lines.push("```" + snippetLanguage(plan.snippet.fileName));
    lines.push(plan.snippet.code);
    lines.push("```");
    lines.push("");
    lines.push(`Guide: ${baseUrl}${plan.snippet.href}`);
  }

  lines.push("");
  lines.push("### Step by step");
  lines.push("");
  plan.steps.forEach((step: CompareSwitchStep, index: number) => {
    lines.push(`${index + 1}. **${step.title}**: ${step.description}`);
  });

  lines.push("");
  lines.push("### Guides");
  lines.push("");
  for (const route of plan.routes as Array<CompareSwitchRoute>) {
    lines.push(
      `- [${route.title}](${baseUrl}${route.href}): ${route.description}`,
    );
  }

  return lines;
};

export function generateCompareMarkdown(
  slug: string,
  homeUrl: string,
): string | null {
  const product: Product | undefined = ProductCompare(slug);
  if (!product) {
    return null;
  }

  const baseUrl: string = normalizeBaseUrl(homeUrl);
  const lines: Array<string> = [];

  lines.push(`# OneUptime vs ${product.productName}`);
  lines.push("");
  lines.push(`> ${product.tagline}`);
  lines.push("");
  lines.push(product.description);
  lines.push("");
  lines.push(product.descriptionLine2);
  lines.push("");
  lines.push(`Canonical page: ${baseUrl}/compare/${slug}`);
  if (product.lastUpdated) {
    lines.push("");
    lines.push(`Last updated: ${product.lastUpdated}`);
  }

  if (product.scorecard && product.scorecard.length > 0) {
    lines.push("");
    lines.push("## Capability Scorecard");
    lines.push("");
    lines.push(`| Pillar | ${tableCell(product.productName)} | OneUptime |`);
    lines.push("|---|---|---|");
    for (const row of product.scorecard as Array<CapabilityScorecardItem>) {
      lines.push(
        `| ${tableCell(row.pillar)} | ${tableCell(row.competitorLabel)} | ${tableCell(row.oneuptimeLabel)} |`,
      );
    }
  }

  const experience: CompareExperience = getCompareExperience(slug, product);

  lines.push(...compareStackSection(product, experience));

  if (product.keyDifferences && product.keyDifferences.length > 0) {
    lines.push("");
    lines.push("## Key Differences");
    for (const difference of product.keyDifferences) {
      lines.push("");
      lines.push(`### ${difference.title}`);
      lines.push("");
      lines.push(difference.description);
    }
  }

  if (product.workflowScenarios && product.workflowScenarios.length > 0) {
    lines.push("");
    lines.push("## In Production: Workflow Comparison");
    lines.push("");
    lines.push(`| Scenario | ${tableCell(product.productName)} | OneUptime |`);
    lines.push("|---|---|---|");
    for (const wf of product.workflowScenarios as Array<WorkflowScenario>) {
      lines.push(
        `| ${tableCell(wf.scenario)} | ${tableCell(`${wf.competitorExperience} (${wf.competitorOutcome})`)} | ${tableCell(`${wf.oneuptimeExperience} (${wf.oneuptimeOutcome})`)} |`,
      );
    }
  }

  if (product.items && product.items.length > 0) {
    lines.push("");
    lines.push("## Feature Comparison");
    for (const category of product.items) {
      lines.push("");
      lines.push(`### ${category.name}`);
      lines.push("");
      lines.push(`| Feature | ${tableCell(product.productName)} | OneUptime |`);
      lines.push("|---|---|---|");
      for (const item of category.data) {
        lines.push(
          `| ${tableCell(item.title)} (${tableCell(item.description)}) | ${tableCell(formatCompareValue(item.productColumn))} | ${tableCell(formatCompareValue(item.oneuptimeColumn))} |`,
        );
      }
    }
  }

  // "Unlimited" status pages and subscribers are a paid-plan claim.
  const unlimitedPlansNote: string | null = getUnlimitedPlansNote(product);

  if (unlimitedPlansNote) {
    lines.push("");
    lines.push(unlimitedPlansNote);
  }

  if (product.competitorPricingTiers && product.competitorPricingTiers.length) {
    lines.push("");
    lines.push(`## ${product.productName} Pricing`);
    for (const tier of product.competitorPricingTiers as Array<PricingTier>) {
      lines.push("");
      lines.push(`### ${tier.name} — ${tier.price} ${tier.period}`);
      if (tier.features && tier.features.length) {
        lines.push("");
        lines.push("Includes:");
        for (const feature of tier.features) {
          lines.push(`- ${feature}`);
        }
      }
      if (tier.limitations && tier.limitations.length) {
        lines.push("");
        lines.push("Limitations:");
        for (const limitation of tier.limitations) {
          lines.push(`- ${limitation}`);
        }
      }
    }
  }

  if (product.useCases && product.useCases.length) {
    lines.push("");
    lines.push("## Real-World Cost Comparison");
    lines.push("");
    lines.push(`| Scenario | ${tableCell(product.productName)} | OneUptime |`);
    lines.push("|---|---|---|");
    for (const useCase of product.useCases as Array<UseCaseComparison>) {
      lines.push(
        `| ${tableCell(useCase.scenario)} | ${tableCell(`${useCase.competitorSolution} — ${useCase.competitorCost}`)} | ${tableCell(`${useCase.oneuptimeSolution} — ${useCase.oneuptimeCost}`)} |`,
      );
    }
  }

  lines.push(...compareSwitchSection(product, experience, baseUrl));

  if (product.migrationBenefits && product.migrationBenefits.length) {
    lines.push("");
    lines.push(`### Migration checklist for ${product.productName} teams`);
    lines.push("");
    for (const benefit of product.migrationBenefits) {
      lines.push(`- ${benefit}`);
    }
  }

  if (product.faq && product.faq.length > 0) {
    lines.push("");
    lines.push("## FAQ");
    for (const faq of product.faq) {
      lines.push("");
      lines.push(`### ${faq.question}`);
      lines.push("");
      lines.push(faq.answer);
    }
  }

  lines.push("");
  lines.push("## Learn More");
  lines.push("");
  lines.push(`- [Pricing](${baseUrl}/pricing.md)`);
  lines.push(`- [All comparisons](${baseUrl}/data/compare.json)`);
  lines.push(`- [Sign up](${baseUrl}/accounts/register)`);
  lines.push("");

  return lines.join("\n");
}

/*
 * Manifest served at /.well-known/mcp.json for MCP client discovery.
 *
 * `isOAuthEnabled` is false on an instance that has OAuth sign-in for the MCP
 * server switched off (DISABLE_MCP_OAUTH); the manifest then describes API
 * keys only, as it did before sign-in existed. An MCP client does not need
 * any of this - it discovers OAuth from the endpoint's own 401 - so what is
 * said here is for people and crawlers reading the manifest.
 */
export function generateMcpManifest(
  homeUrl: string,
  options?: { isOAuthEnabled?: boolean | undefined } | undefined,
): JSONObject {
  const baseUrl: string = normalizeBaseUrl(homeUrl);
  const isOAuthEnabled: boolean = options?.isOAuthEnabled !== false;

  const apiKeyInstructions: string = `Create an API key in your OneUptime project settings. Public status page tools and help tools work without authentication. ${McpServerPlanNote} See ${baseUrl}/docs/ai/mcp-server`;

  return {
    name: "OneUptime MCP Server",
    description:
      "Model Context Protocol server for OneUptime. Lets AI agents query and manage incidents, monitors, alerts, on-call schedules, status pages, logs, metrics and traces.",
    endpoint: `${baseUrl}/mcp`,
    transport: ["streamable-http"],
    // As the MCP Registry's server.json writes it, which readers look for.
    remotes: [{ type: "streamable-http", url: `${baseUrl}/mcp` }],
    authentication: isOAuthEnabled
      ? {
          type: "oauth2",
          methods: ["oauth2", "apiKey"],
          oauth2: {
            protectedResourceMetadata: `${baseUrl}/mcp/.well-known/oauth-protected-resource`,
            authorizationServerMetadata: `${baseUrl}/.well-known/oauth-authorization-server/mcp`,
            scopes: [...McpOAuthScopeUtil.ACCESS_SCOPES],
          },
          headers: ["x-api-key", "Authorization: Bearer <api-key>"],
          instructions: `Add the endpoint to an MCP client with no credentials and sign in to OneUptime when the client asks; the client then acts as you in the project you choose. For an unattended agent, use an API key instead: ${apiKeyInstructions}`,
        }
      : {
          type: "apiKey",
          methods: ["apiKey"],
          headers: ["x-api-key", "Authorization: Bearer <api-key>"],
          instructions: apiKeyInstructions,
        },
    capabilities: {
      tools: true,
      resources: false,
      prompts: false,
    },
    documentation: `${baseUrl}/docs/ai/mcp-server`,
    website: `${baseUrl}/tool/mcp-server`,
    openapi: `${baseUrl}/api/openapi/spec`,
  };
}

export function generateProductsJson(homeUrl: string): JSONObject {
  const baseUrl: string = normalizeBaseUrl(homeUrl);
  return {
    products: getPagesByType("product").map((seo: PageSEOData) => {
      return {
        name: shortTitle(seo),
        description: seo.description,
        url: `${baseUrl}${seo.canonicalPath}`,
        markdownUrl: `${baseUrl}${seo.canonicalPath}.md`,
        features: seo.softwareApplication?.features || [],
      };
    }),
  };
}

export function generateCompareIndexJson(homeUrl: string): JSONObject {
  const baseUrl: string = normalizeBaseUrl(homeUrl);
  return {
    comparisons: getProductCompareSlugs().map((slug: string) => {
      const product: Product = ProductCompare(slug);
      return {
        slug,
        productName: product.productName,
        tagline: product.tagline,
        url: `${baseUrl}/compare/${slug}`,
        markdownUrl: `${baseUrl}/compare/${slug}.md`,
        jsonUrl: `${baseUrl}/data/compare/${slug}`,
      };
    }),
  };
}
