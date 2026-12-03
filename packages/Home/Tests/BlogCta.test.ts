import { RetiredClaims } from "../Utils/Claims";
import {
  ProductIconSprite,
  buildProductIconSprite,
} from "../Utils/ProductIconSprite";
import { findRetiredNames } from "Common/Types/Docs/RetiredNames";
import BlogTag from "../Utils/BlogTag";
import { blogPostWith, renderView } from "./Helpers/TailwindPages";
import { describe, expect, test } from "@jest/globals";
import ejs from "ejs";
import fs from "fs";
import { JSDOM } from "jsdom";
import path from "path";

/*
 * The closing call to action shared by the blog view page (Views/Blog/Post.ejs)
 * and the blog list/tag pages (Views/Blog/List.ejs, Views/Blog/ListByTag.ejs).
 *
 * It used to repeat the retired 2024 homepage hero copy ("OneUptime is the
 * Open-Source Observability Platform"), claim "Fastest log ingest and search",
 * and lay 13 cards out in a 6-column grid (leaving an orphan 13th card).
 * These tests hold the redesigned CTA to its landmark, conversion links,
 * balanced 12-product grid, sprite icon usage, and claims/naming rules.
 */

const VIEWS_ROOT: string = path.join(__dirname, "..", "Views");
const BLOG_CTA_PATH: string = path.join(
  VIEWS_ROOT,
  "Blog",
  "Partials",
  "BlogCta.ejs",
);
const POST_TEMPLATE_PATH: string = path.join(VIEWS_ROOT, "Blog", "Post.ejs");
const SPRITE_HREF: string = "/img/product-icons.0123456789ab.svg";

const renderBlogCta: (
  locals?: Record<string, unknown>,
) => Promise<string> = async (
  locals: Record<string, unknown> = {},
): Promise<string> => {
  return (await ejs.renderFile(BLOG_CTA_PATH, locals, {
    views: [VIEWS_ROOT],
  })) as string;
};

describe("BlogCta.ejs", () => {
  test("renders a clean landmark wired to Post.ejs print styles and an updated headline", async () => {
    const html: string = await renderBlogCta({
      productIconSpriteHref: SPRITE_HREF,
    });
    const document: Document = new JSDOM(html).window.document;
    const section: Element | null = document.querySelector(
      "section.blog-cta-section",
    );
    const heading: Element | null = document.getElementById("blog-cta-title");

    expect(section).not.toBeNull();
    expect(section?.getAttribute("aria-labelledby")).toBe("blog-cta-title");
    expect(heading?.tagName).toBe("H2");
    expect(heading?.textContent?.replace(/\s+/g, " ").trim()).toBe(
      "From alert to root cause. And AI that opens the fix.",
    );

    // Post.ejs hides .blog-cta-section when printing; keep the class aligned.
    expect(fs.readFileSync(POST_TEMPLATE_PATH, "utf8")).toContain(
      ".blog-cta-section",
    );

    // Retired copy and unsubstantiated superlatives must not return.
    expect(html).not.toContain("OneUptime is the Open-Source");
    expect(html).not.toContain("Fastest log ingest and search");
  });

  test("wires conversion CTAs with explicit tracking attributes and safe external links", async () => {
    const html: string = await renderBlogCta();
    const document: Document = new JSDOM(html).window.document;

    const registerLink: Element | null = document.querySelector(
      'a[href="/accounts/register"]',
    );
    const demoLink: Element | null = document.querySelector(
      'a[href="/enterprise/demo"]',
    );
    const selfHostLink: Element | null = document.querySelector(
      'a[href="/enterprise/self-hosted"]',
    );
    const githubLink: Element | null = document.querySelector(
      'a[href="https://github.com/oneuptime/oneuptime"]',
    );

    expect(registerLink?.getAttribute("data-ou-cta")).toBe("cta_get_started");
    expect(registerLink?.textContent).toContain("Get started free");

    expect(demoLink?.getAttribute("data-ou-cta")).toBe("cta_request_demo");
    expect(demoLink?.textContent).toContain("Book a demo");

    expect(selfHostLink).not.toBeNull();
    expect(document.querySelector('a[href="/#products"]')).not.toBeNull();
    expect(document.querySelector('a[href="/pricing"]')).not.toBeNull();

    expect(githubLink?.getAttribute("target")).toBe("_blank");
    expect(githubLink?.getAttribute("rel")).toContain("noopener");
    expect(githubLink?.getAttribute("rel")).toContain("noreferrer");
  });

  test("shows a 4-step incident-to-fix timeline", async () => {
    const html: string = await renderBlogCta();
    const document: Document = new JSDOM(html).window.document;
    const steps: Array<string> = Array.from(
      document.querySelectorAll("ol > li"),
    ).map((item: Element): string => {
      return item.textContent?.replace(/\s+/g, " ").trim() || "";
    });

    expect(steps).toHaveLength(4);
    expect(steps[0]).toContain("Detect");
    expect(steps[1]).toContain("Alert & inform");
    expect(steps[2]).toContain("Correlate");
    expect(steps[3]).toContain("AI fix ready");
  });

  test("renders a balanced 12-product capability tray with sprite-backed icons", async () => {
    const html: string = await renderBlogCta({
      productIconSpriteHref: SPRITE_HREF,
    });
    const document: Document = new JSDOM(html).window.document;
    const productLinks: Array<Element> = Array.from(
      document.querySelectorAll('a[href^="/product/"]'),
    );

    // 12 divides evenly by 2 (mobile), 3 (tablet), and 4 (desktop) — no orphans.
    expect(productLinks).toHaveLength(12);

    const hrefs: Array<string> = productLinks.map((link: Element): string => {
      return link.getAttribute("href") || "";
    });

    expect(new Set(hrefs).size).toBe(12);

    const sprite: ProductIconSprite = await buildProductIconSprite();
    const spriteDoc: Document = new JSDOM(sprite.svg, {
      contentType: "image/svg+xml",
    }).window.document;
    const spriteIds: Set<string> = new Set(
      Array.from(spriteDoc.querySelectorAll("defs > g")).map(
        (group: Element): string => {
          return group.getAttribute("id") || "";
        },
      ),
    );

    for (const link of productLinks) {
      const use: Element | null = link.querySelector("svg > use");
      const href: string = use?.getAttribute("href") || "";

      expect(href.startsWith(`${SPRITE_HREF}#`)).toBe(true);
      expect(spriteIds.has(href.split("#")[1]!)).toBe(true);
    }
  });

  test("contains no retired claims or retired product names", async () => {
    const html: string = await renderBlogCta();
    const visibleText: string =
      new JSDOM(html).window.document.body.textContent?.replace(/\s+/g, " ") ||
      "";

    for (const claim of RetiredClaims) {
      claim.pattern.lastIndex = 0;
      const violated: boolean = claim.pattern.test(html);

      expect([claim.example, violated]).toEqual([claim.example, false]);
    }

    const retiredFound: Array<string> = findRetiredNames(visibleText).map(
      (item: { name: string }): string => {
        return item.name;
      },
    );

    expect(retiredFound).toEqual([]);
  });

  test("renders cleanly inside Post.ejs, List.ejs, and ListByTag.ejs with BlogAPI locals", async () => {
    const samplePost: ReturnType<typeof blogPostWith> = blogPostWith(
      "<h2>Overview</h2><p>Observability post.</p>",
    );
    const commonLocals: Record<string, unknown> = {
      support: false,
      footerCards: true,
      cta: true,
      blackLogo: false,
      requestDemoCta: false,
      blogTagPath: BlogTag.getPagePathOfTag,
      enableGoogleTagManager: false,
      productIconSpriteHref: SPRITE_HREF,
    };

    const pages: Array<[string, string]> = [
      [
        "Blog/Post.ejs",
        await renderView(path.join("Blog", "Post.ejs"), {
          ...commonLocals,
          blogPost: samplePost,
          relatedPosts: [],
          seo: { fullCanonicalUrl: samplePost.blogUrl },
        }),
      ],
      [
        "Blog/List.ejs",
        await renderView(path.join("Blog", "List.ejs"), {
          ...commonLocals,
          blogPosts: [samplePost],
          page: 1,
          pageSize: 25,
          totalPages: 1,
          totalPosts: 1,
          pagePath: (page: number): string => {
            return page > 1 ? `/blog?page=${page}` : "/blog";
          },
          allTags: ["Observability"],
          seo: { fullCanonicalUrl: "https://oneuptime.com/blog" },
        }),
      ],
      [
        "Blog/ListByTag.ejs",
        await renderView(path.join("Blog", "ListByTag.ejs"), {
          ...commonLocals,
          blogPosts: [samplePost],
          tagName: "Observability",
          tagFeedPath: "/blog/tag/observability/rss.xml",
          allTags: ["Observability"],
          page: 1,
          pageSize: 25,
          totalPages: 1,
          totalPosts: 1,
          pagePath: (page: number): string => {
            return page > 1
              ? `/blog/tag/observability?page=${page}`
              : "/blog/tag/observability";
          },
          seo: {
            fullCanonicalUrl: "https://oneuptime.com/blog/tag/observability",
          },
        }),
      ],
    ];

    for (const [template, html] of pages) {
      const document: Document = new JSDOM(html).window.document;
      const section: Element | null = document.querySelector(
        "section.blog-cta-section",
      );

      expect([template, section !== null]).toEqual([template, true]);
      expect([
        template,
        section?.querySelectorAll('a[href^="/product/"]').length,
      ]).toEqual([template, 12]);
    }
  });
});
