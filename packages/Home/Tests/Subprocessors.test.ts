import { getPageSEO, PageSEOData } from "../Utils/PageSEO";
import { markupAsSpaces } from "../../Common/Tests/Helpers/HtmlText";
import ejs from "ejs";
import path from "path";

const VIEWS_ROOT: string = path.join(__dirname, "..", "Views");

function textContent(html: string): string {
  return markupAsSpaces(html).replace(/\s+/g, " ").trim();
}

describe("Rendered /legal/subprocessors page", () => {
  let html: string = "";
  let pageText: string = "";

  beforeAll(async () => {
    const seo: PageSEOData = getPageSEO("/legal/subprocessors");

    html = (await ejs.renderFile(
      path.join(VIEWS_ROOT, "legal.ejs"),
      {
        support: false,
        enableGoogleTagManager: false,
        footerCards: true,
        cta: true,
        blackLogo: false,
        section: "subprocessors",
        requestDemoCta: false,
        seo: {
          ...seo,
          fullCanonicalUrl: "https://oneuptime.com/legal/subprocessors",
        },
        homeUrl: "https://oneuptime.com",
      },
      { views: [VIEWS_ROOT] },
    )) as string;

    pageText = textContent(html);
  });

  test("lists Cloudflare and the cloud infrastructure subprocessors", () => {
    expect(pageText).toContain(
      "Amazon Web Services, Inc. > Cloud Service Provider > United States",
    );
    expect(pageText).toContain(
      "Cloudflare, Inc. > Content Delivery Network, DNS, and Edge Security > United States",
    );
    expect(pageText).toContain(
      "Google LLC > Cloud Service Provider > United States",
    );
    expect(pageText).toContain(
      "Microsoft Azure > Cloud Service Provider > United States",
    );
  });

  test("lists OneUptime affiliates", () => {
    expect(pageText).toContain("Elkrem Limited > United Kingdom");
    expect(pageText).not.toContain("OneUptime Limited");
    expect(pageText).toContain("HackerBay, Inc. > United States.");
  });
});
