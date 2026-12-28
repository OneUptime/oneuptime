import { BASE_URL } from "../../Config";
import { expectNoSidewaysScroll } from "../../SuiteHelpers/PageFit";
import { Page, expect, test } from "@playwright/test";
import URL from "Common/Types/API/URL";

/*
 * The API Reference on a phone: no page is wider than the screen. These have
 * the longest field names, the introduction's background, and paths in a
 * language that puts no spaces between them.
 */
const PAGES: Array<string> = [
  "en/introduction",
  "en/monitor",
  "en/scheduled-maintenance",
  "ja/master-admin-apis",
];

test.use({ viewport: { width: 360, height: 800 } });

test.describe("API Reference: on a phone", () => {
  for (const referencePage of PAGES) {
    test(`${referencePage} fits the screen`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.goto(
        URL.fromString(BASE_URL.toString())
          .addRoute(`/reference/${referencePage}`)
          .toString(),
      );

      await expect(page.locator("#reference-content h1")).toBeVisible();
      await expectNoSidewaysScroll(page);
    });
  }
});
