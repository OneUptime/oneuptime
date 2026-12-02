import { renderView, seoFor } from "./Helpers/TailwindPages";
import PageSEOConfig from "../Utils/PageSEO";
import { DATA_TYPE_CATALOG } from "Common/Types/DataSecurity/DataTypeCatalog";
import {
  ALL_DATA_SECURITY_CHECK_GROUPS,
  DATA_SECURITY_CHECKS,
} from "Common/Types/DataSecurity/DataSecurityCheckCatalog";
import { ALL_COMPLIANCE_FRAMEWORKS } from "Common/Types/DataSecurity/ComplianceFramework";
import { beforeAll, describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The Data Security product page. Every count it states is held to the
 * catalogs in Common, and its other claims to the Data Security docs.
 */

const HOME_ROOT: string = path.join(__dirname, "..");

function read(relative: string): string {
  return fs.readFileSync(path.join(HOME_ROOT, relative), "utf8");
}

function docs(page: string): string {
  return fs.readFileSync(
    path.join(
      HOME_ROOT,
      "..",
      "App",
      "FeatureSet",
      "Docs",
      "Content",
      "en",
      "data-security",
      `${page}.md`,
    ),
    "utf8",
  );
}

describe("the Data Security product page", () => {
  let html: string = "";

  beforeAll(async () => {
    html = await renderView("data-security.ejs", {
      enableGoogleTagManager: false,
      seo: seoFor("/product/data-security"),
    });
  });

  test("renders a complete page with its head written from the SEO entry", () => {
    const seo: { title: string; description: string } =
      PageSEOConfig["/product/data-security"]!;

    expect(html).toContain("</html>");
    expect(html).toContain(
      `<title>${seo.title.replace(/&/g, "&amp;")}</title>`,
    );
    expect(html).toContain('id="data-security-hero-section"');
    expect(html).toContain('id="data-security-faq"');
    expect(html).toContain(
      '<link rel="canonical" href="https://oneuptime.com/product/data-security"',
    );
  });

  test("is routed, in the sitemap, and canonical", () => {
    expect(read("Routes.ts")).toContain('"/product/data-security"');
    expect(read("Routes.ts")).toContain("${ViewsPath}/data-security");
    expect(read("Utils/Sitemap.ts")).toContain(
      '"/product/data-security": { priority: 0.9, changefreq: "weekly" }',
    );
    expect(PageSEOConfig["/product/data-security"]!.canonicalPath).toBe(
      "/product/data-security",
    );
  });

  test("the counts it states are the catalogs' own", () => {
    expect(html).toContain(`${DATA_TYPE_CATALOG.length} data types`);
    expect(html).toContain(
      `${DATA_SECURITY_CHECKS.length} checks of each store`,
    );
    expect(ALL_DATA_SECURITY_CHECK_GROUPS).toHaveLength(9);
    expect(html).toContain("in nine groups");
    expect(ALL_COMPLIANCE_FRAMEWORKS).toHaveLength(9);
    expect(html).toContain("nine frameworks");
  });

  test("names every framework it scores", () => {
    const compliance: string = docs("compliance");

    for (const framework of [
      "GDPR",
      "CCPA",
      "HIPAA",
      "PCI DSS",
      "SOC 2",
      "ISO 27001",
      "NIST CSF",
      "LGPD",
      "DPDP",
    ]) {
      expect(html).toContain(framework);
      expect(compliance).toContain(`| ${framework} |`);
    }
  });

  test("every issue in the example is one of the real checks", () => {
    const titles: Array<string> = Array.from(
      html.matchAll(/data-check-title>([^<]+)</g),
    ).map((match: RegExpMatchArray): string => {
      return match[1]!.trim();
    });
    const checkTitles: Array<string> = DATA_SECURITY_CHECKS.map(
      (check: { title: string }): string => {
        return check.title;
      },
    );

    expect(titles.length).toBeGreaterThan(2);
    for (const title of titles) {
      expect(checkTitles).toContain(title);
    }
  });

  test("names only the stores the docs list", () => {
    const index: string = docs("index");

    for (const store of [
      "DynamoDB",
      "Redshift",
      "Cosmos DB",
      "BigQuery",
      "Spanner",
      "Bigtable",
      "Snowflake",
      "ClickHouse",
      "Databricks",
      "Microsoft Dataverse",
    ]) {
      expect(html).toContain(store);
      expect(index).toContain(store);
    }
  });

  test("says what it keeps and what AI is sent as the docs do", () => {
    expect(html).toContain("at most three masked samples");
    expect(docs("index")).toContain("at most three masked samples");
    expect(html).toContain(
      "never a value of your data, a masked sample, a record or a connection string",
    );
    expect(docs("ai")).toContain(
      "never a value of your data, a masked sample, a record or a connection string",
    );
    expect(html).not.toMatch(/certified|guarantees compliance/i);
  });

  test("every internal link is a page that exists", () => {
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

  test("every docs link is a docs page that exists", () => {
    const pages: Array<string> = Array.from(
      html.matchAll(/href="\/docs\/data-security\/([a-z-]+)"/g),
    ).map((match: RegExpMatchArray): string => {
      return match[1]!;
    });

    expect(pages.length).toBeGreaterThan(2);
    for (const page of pages) {
      expect(docs(page).length).toBeGreaterThan(0);
    }
  });
});

describe("Data Security on every product surface", () => {
  test("the navigation lists it in the mobile grid and the flyout", async () => {
    const nav: string = await renderView("nav.ejs", {});

    expect(nav.split('href="/product/data-security"').length - 1).toBe(2);
  });

  test("the footer lists it", async () => {
    const footer: string = await renderView("footer.ejs", {
      footerCards: false,
      cta: false,
    });

    expect(footer).toContain('href="/product/data-security"');
  });

  test.each([
    "Partials/product-showcase.ejs",
    "Partials/hero-cards/product-grid.ejs",
    "Partials/home-products.ejs",
  ])("%s links to it", async (template: string) => {
    expect(await renderView(template, {})).toContain(
      'href="/product/data-security"',
    );
  });

  test("the icon renders in its accent", async () => {
    const icon: string = await renderView("Partials/icons/data-security.ejs", {
      iconClass: "h-3 w-3",
    });

    expect(icon).toContain('class="h-3 w-3 text-purple-600"');
    expect(icon).toContain("<ellipse");
  });
});
