import { renderView, seoFor, VIEWS_ROOT } from "./Helpers/TailwindPages";
import PageSEOConfig from "../Utils/PageSEO";
import { getAllXcpNgAlertTemplates } from "Common/Types/Monitor/XcpNgAlertTemplates";
import { getAllXcpNgEventAlertTemplates } from "Common/Types/Monitor/XcpNgEventAlertTemplates";
import { beforeAll, describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The XCP-ng product page. What it may claim is held to the docs and the
 * code below, and the names it uses to its trademark notice.
 */

const HOME_ROOT: string = path.join(__dirname, "..");
const DOCS_ROOT: string = path.join(
  HOME_ROOT,
  "..",
  "App",
  "FeatureSet",
  "Docs",
  "Content",
  "en",
);

function read(relative: string): string {
  return fs.readFileSync(path.join(HOME_ROOT, relative), "utf8");
}

function readDocs(relative: string): string {
  return fs.readFileSync(path.join(DOCS_ROOT, relative), "utf8");
}

describe("the XCP-ng product page", () => {
  let html: string = "";

  beforeAll(async () => {
    html = await renderView("xcp-ng.ejs", {
      enableGoogleTagManager: false,
      seo: seoFor("/product/xcp-ng"),
    });
  });

  test("renders a complete page with its head written from the SEO entry", () => {
    const seo: { title: string; description: string } =
      PageSEOConfig["/product/xcp-ng"]!;

    expect(html).toContain("</html>");
    expect(html).toContain(
      `<title>${seo.title.replace(/&/g, "&amp;")}</title>`,
    );
    expect(html).toContain('id="xcp-ng-hero-section"');
    expect(html).toContain('id="xcp-ng-faq"');
    expect(html).toContain(
      '<link rel="canonical" href="https://oneuptime.com/product/xcp-ng"',
    );
  });

  test("is routed, in the sitemap, and canonical", () => {
    expect(read("Routes.ts")).toContain('"/product/xcp-ng"');
    expect(read("Routes.ts")).toContain("${ViewsPath}/xcp-ng");
    expect(read("Utils/Sitemap.ts")).toContain(
      '"/product/xcp-ng": { priority: 0.9, changefreq: "weekly" }',
    );
    expect(PageSEOConfig["/product/xcp-ng"]!.canonicalPath).toBe(
      "/product/xcp-ng",
    );
  });

  test("the alert template counts it states are true", () => {
    const metric: number = getAllXcpNgAlertTemplates().length;
    const events: number = getAllXcpNgEventAlertTemplates().length;

    expect(html).toContain(`${metric + events} alert templates`);
    expect(html).toContain(`${metric} from metrics`);
    expect(html).toContain(`${events} from XAPI alarms and backups`);
    expect(PageSEOConfig["/product/xcp-ng"]!.description).toContain(
      `${metric + events} ready-made alert templates`,
    );
  });

  test("names every alert template the code has", () => {
    for (const template of [
      ...getAllXcpNgAlertTemplates(),
      ...getAllXcpNgEventAlertTemplates(),
    ]) {
      expect(html).toContain(template.name);
    }
  });

  test("states the versions the docs support, and no more", () => {
    const agentDocs: string = readDocs("telemetry/xcp-ng.md");
    const agentlessDocs: string = readDocs("telemetry/xcp-ng-agentless.md");

    expect(html).toContain("XCP-ng 8.3 LTS");
    expect(agentDocs).toContain("8.3 LTS");
    expect(html).toContain("Xen Orchestra 6.9 or later");
    expect(agentDocs).toContain("Xen Orchestra 6.9 or later");
    expect(html).toContain("XCP-ng 8.2 or later");
    expect(agentlessDocs).toContain("XCP-ng 8.2 or later");
    // XenServer has not been tried, and the page says so.
    expect(html).toContain("nobody has tried one with OneUptime yet");
    expect(agentDocs).toContain("nobody has tried one with OneUptime yet");
  });

  test("the health rules it lists are the ones the docs give", () => {
    const docs: string = readDocs("telemetry/xcp-ng.md");

    expect(html).toContain("more than 95% full");
    expect(docs).toContain("more than 95% full");
    expect(html).toContain("past 90%");
    expect(docs).toContain("more than 90% full");
    expect(html).toContain("for 15 minutes");
    expect(docs).toContain("for 15 minutes");
  });

  test("links to setup guides that exist", () => {
    for (const doc of [
      "telemetry/xcp-ng",
      "telemetry/xcp-ng-agentless",
      "monitor/xcp-ng-monitor",
    ]) {
      expect(html).toContain(`href="/docs/${doc}"`);
      expect(fs.existsSync(path.join(DOCS_ROOT, `${doc}.md`))).toBe(true);
    }
  });

  test("uses the names with a notice and claims no endorsement", () => {
    expect(html).toContain(
      "XCP-ng and Xen Orchestra are trademarks of their respective owners.",
    );
    expect(html).toContain("not affiliated with or endorsed by Vates");
    expect(html).not.toMatch(/official XCP-ng/i);
    expect(html).not.toMatch(/XCP-ng[- ]certified/i);
    expect(html).not.toMatch(/<img[^>]+xcp/i);
  });

  test("every internal product link is a page that exists", () => {
    const links: Array<string> = Array.from(
      html.matchAll(/href="(\/product\/[a-z-]+)"/g),
    ).map((match: RegExpMatchArray): string => {
      return match[1]!;
    });

    expect(links.length).toBeGreaterThan(4);
    for (const href of links) {
      expect(PageSEOConfig[href]?.canonicalPath).toBe(href);
    }
  });
});

describe("XCP-ng on every product surface", () => {
  test("the navigation lists it in the mobile grid and the flyout", async () => {
    const nav: string = await renderView("nav.ejs", {});

    expect(nav.split('href="/product/xcp-ng"').length - 1).toBe(2);
  });

  test("the footer lists it", async () => {
    const footer: string = await renderView("footer.ejs", {
      footerCards: false,
      cta: false,
    });

    expect(footer).toContain('href="/product/xcp-ng"');
  });

  test.each([
    "Partials/product-showcase.ejs",
    "Partials/hero-cards/product-grid.ejs",
    "Partials/home-products.ejs",
  ])("%s links to it", async (template: string) => {
    expect(await renderView(template, {})).toContain('href="/product/xcp-ng"');
  });

  test("the hero card's glow has its styles", () => {
    const hero: string = read("Views/Partials/hero.ejs");

    expect(hero).toContain(".hero-glow-green-wrapper::before");
    expect(hero).toContain(".hero-glow-green:hover");
    expect(hero).toContain("'hero-glow-green-wrapper':");
  });

  test("the icon is neutral, not a logo", async () => {
    const icon: string = await renderView("Partials/icons/xcp-ng.ejs", {
      iconClass: "h-3 w-3",
    });
    const source: string = fs.readFileSync(
      path.join(VIEWS_ROOT, "Partials", "icons", "xcp-ng.ejs"),
      "utf8",
    );

    expect(icon).toContain('class="h-3 w-3 text-green-600"');
    expect(icon).toContain("<rect");
    expect(source).toContain("it is not the XCP-ng or Xen Orchestra logo");
  });
});
