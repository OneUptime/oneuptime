import { renderView, seoFor, VIEWS_ROOT } from "./Helpers/TailwindPages";
import PageSEOConfig from "../Utils/PageSEO";
import { getAllStorageArrayAlertTemplates } from "Common/Types/Monitor/StorageArrayAlertTemplates";
import { getAllStorageArrayLogAlertTemplates } from "Common/Types/Monitor/StorageArrayLogAlertTemplates";
import StorageSystem from "Common/Types/StorageArray/StorageSystem";
import { beforeAll, describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The Storage Arrays product page. What it may claim is held to the docs
 * and the code below, and every vendor it names gets the trademark notice.
 */

const HOME_ROOT: string = path.join(__dirname, "..");

function read(relative: string): string {
  return fs.readFileSync(path.join(HOME_ROOT, relative), "utf8");
}

function docs(relative: string): string {
  return fs.readFileSync(
    path.join(
      HOME_ROOT,
      "..",
      "App",
      "FeatureSet",
      "Docs",
      "Content",
      "en",
      relative,
    ),
    "utf8",
  );
}

describe("the Storage Arrays product page", () => {
  let html: string = "";

  beforeAll(async () => {
    html = await renderView("storage-arrays.ejs", {
      enableGoogleTagManager: false,
      seo: seoFor("/product/storage-arrays"),
    });
  });

  test("renders a complete page with its head written from the SEO entry", () => {
    const seo: { title: string; description: string } =
      PageSEOConfig["/product/storage-arrays"]!;

    expect(html).toContain("</html>");
    expect(html).toContain(
      `<title>${seo.title.replace(/&/g, "&amp;")}</title>`,
    );
    expect(html).toContain('id="storage-arrays-hero-section"');
    expect(html).toContain('id="storage-arrays-faq"');
    expect(html).toContain(
      '<link rel="canonical" href="https://oneuptime.com/product/storage-arrays"',
    );
  });

  test("is routed, in the sitemap, and canonical", () => {
    expect(read("Routes.ts")).toContain('"/product/storage-arrays"');
    expect(read("Routes.ts")).toContain("${ViewsPath}/storage-arrays");
    expect(read("Utils/Sitemap.ts")).toContain(
      '"/product/storage-arrays": { priority: 0.9, changefreq: "weekly" }',
    );
    expect(PageSEOConfig["/product/storage-arrays"]!.canonicalPath).toBe(
      "/product/storage-arrays",
    );
  });

  test("the alert template count it states is true", () => {
    expect(html).toContain("More than 100 ready-made alert templates");
    expect(
      getAllStorageArrayAlertTemplates().length +
        getAllStorageArrayLogAlertTemplates().length,
    ).toBeGreaterThan(100);
  });

  test("names eight platforms, each one the code ships and the docs describe", () => {
    expect(html).toContain("Eight platforms, one product");
    expect(Object.values(StorageSystem)).toHaveLength(8);

    const setup: string = docs("telemetry/storage-arrays.md");
    for (const platform of [
      "FlashArray",
      "FlashBlade",
      "NetApp ONTAP",
      "Dell PowerStore",
      "Dell PowerScale",
      "Dell PowerMax",
      "HPE 3PAR",
      "Alletra 6000",
    ]) {
      expect(html).toContain(platform);
      expect(setup).toContain(platform);
    }
  });

  test("the versions and thresholds it states are the docs'", () => {
    const setup: string = docs("telemetry/storage-arrays.md");

    expect(html).toContain("Purity//FA 6.7 and later");
    expect(setup).toContain("Purity//FA 6.7 and later");
    expect(html).toContain("ONTAP 9.12.1 and later");
    expect(setup).toContain("ONTAP** 9.12.1 and later");
    expect(html).toContain("OneFS 8.0 and later");
    expect(setup).toContain("OneFS 8.0 and later");
    expect(html).toContain("Past 80% an array needs a look, and past 90%");
    expect(setup).toContain("Past 80% of its usable capacity it needs a look");
  });

  test("does not claim it never writes, since PowerStore's exporter does", () => {
    expect(html).not.toMatch(/never writes to the array/i);
    expect(html).toContain("Storage Operator");
    expect(docs("telemetry/storage-arrays.md")).toContain(
      "**Storage Operator** role",
    );
  });

  test("names the gaps the docs name", () => {
    expect(html).toContain("no hosts and no replication sessions");
    expect(docs("telemetry/storage-arrays.md")).toContain(
      "no hosts and no replication sessions",
    );
  });

  test("names vendors only with a trademark notice, and shows no logo", () => {
    expect(html).toContain("are trademarks of their respective owners");
    expect(html).toContain("not affiliated with or endorsed by any of them");
    expect(html).not.toMatch(/official (Pure|Dell|NetApp|HPE)/i);
    expect(html).not.toMatch(/(Pure|Dell|NetApp|HPE)[- ]certified/i);
    expect(html).not.toMatch(/<img[^>]+(pure|dell|netapp|hpe|ontap)/i);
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
});

describe("Storage Arrays on every product surface", () => {
  test("the navigation lists it in the mobile grid and the flyout", async () => {
    const nav: string = await renderView("nav.ejs", {});

    expect(nav.split('href="/product/storage-arrays"').length - 1).toBe(2);
  });

  test("the footer lists it", async () => {
    const footer: string = await renderView("footer.ejs", {
      footerCards: false,
      cta: false,
    });

    expect(footer).toContain('href="/product/storage-arrays"');
  });

  test.each([
    "Partials/product-showcase.ejs",
    "Partials/hero-cards/product-grid.ejs",
    "Partials/home-products.ejs",
  ])("%s links to it", async (template: string) => {
    expect(await renderView(template, {})).toContain(
      'href="/product/storage-arrays"',
    );
  });

  test("the icon is neutral, not a vendor's logo", async () => {
    const icon: string = await renderView("Partials/icons/storage-arrays.ejs", {
      iconClass: "h-3 w-3",
    });
    const source: string = fs.readFileSync(
      path.join(VIEWS_ROOT, "Partials", "icons", "storage-arrays.ejs"),
      "utf8",
    );

    expect(icon).toContain('class="h-3 w-3 text-slate-600"');
    expect(icon).toContain("<rect");
    expect(source).toContain("it is not any storage vendor's logo");
  });
});
