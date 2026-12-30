import { expect, Page, Route, test } from "@playwright/test";
import {
  DOCS_SCREEN_FIXTURES,
  DocsScreenFixture,
} from "../../App/FeatureSet/Docs/Screens/DocsScreenList";
import { DocsScreenFingerprint } from "../../App/FeatureSet/Docs/Screens/DocsScreenFingerprint";
import ScreenDriver from "./ScreenDriver";

/*
 * When a page is at rest: the driver reads a shot's words, and draws it, only
 * then. Runs with the docs' screenshots, over a small page of its own.
 */

const ORIGIN: string = "http://docs-screens.test";

const FIXTURE: DocsScreenFixture = DOCS_SCREEN_FIXTURES["EventOverview"]!;

// Longer than a page must be unchanged to be at rest.
const LATE_MS: number = 2500;

/*
 * A form with a field whose code is a file of its own. Until that file is
 * there the field says it is loading, and nothing on the page changes.
 */
const PAGE: string = `<!doctype html>
<html lang="en">
  <body>
    <div id="root"><h1>Add a rule</h1><p id="field">Loading content</p></div>
    <script type="module">import("/field.js").catch(() => {});</script>
  </body>
</html>`;

const FIELD: string = `document.getElementById("field").textContent = "Who is paged";`;

// The words the driver reads from the page, its field's file ending as told.
async function wordsRead(
  page: Page,
  endFieldRequest: (route: Route) => Promise<void>,
): Promise<Array<string>> {
  await page.route(`${ORIGIN}/**`, async (route: Route) => {
    if (new URL(route.request().url()).pathname !== "/field.js") {
      await route.fulfill({ contentType: "text/html", body: PAGE });
      return;
    }

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, LATE_MS);
    });
    await endFieldRequest(route);
  });
  await ScreenDriver.prepare(page, FIXTURE, "en");

  const driver: ScreenDriver = new ScreenDriver(page, "en");
  await driver.open(`${ORIGIN}/`);
  const fingerprint: DocsScreenFingerprint = await driver.fingerprint(
    driver.crop("#root"),
  );

  return fingerprint.text;
}

test("a page is read once the code of its last part is there, however late", async ({
  page,
}: {
  page: Page;
}) => {
  expect(
    await wordsRead(page, async (route: Route) => {
      await route.fulfill({ contentType: "text/javascript", body: FIELD });
    }),
  ).toEqual(["Add a rule", "Who is paged"]);
});

test("a part whose code does not come is not waited for: the page is read as it is", async ({
  page,
}: {
  page: Page;
}) => {
  expect(
    await wordsRead(page, async (route: Route) => {
      await route.abort();
    }),
  ).toEqual(["Add a rule", "Loading content"]);
});
