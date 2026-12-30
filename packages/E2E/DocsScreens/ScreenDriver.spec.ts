import { expect, Locator, Page, Route, test } from "@playwright/test";
import {
  DOCS_SCREEN_FIXTURES,
  DocsScreenFixture,
} from "../../App/FeatureSet/Docs/Screens/DocsScreenList";
import { DocsScreenFingerprint } from "../../App/FeatureSet/Docs/Screens/DocsScreenFingerprint";
import ScreenDriver from "./ScreenDriver";

/*
 * How the driver reads a shot and draws it: only when the page is at rest,
 * and every part of the page the shot reaches over. Runs with the docs'
 * screenshots, over small pages of its own.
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
    driver.parts({ crop: "#root" }),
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

/*
 * An overview: a header, what needs attention right below it, and a card
 * further down that a shot of the first two leaves out.
 */
const OVERVIEW: string = `<!doctype html>
<html lang="en">
  <style>
    body, h1, h2 { margin: 0; }
    section { box-sizing: border-box; margin: 0 40px 20px 40px; padding: 20px; width: 300px; }
    #header { height: 100px; }
    #attention { height: 200px; }
    #hosts { height: 400px; }
  </style>
  <body>
    <div id="root">
      <section id="header"><h1>Production</h1><a href="/state">Unhealthy</a></section>
      <section id="attention"><h2>Needs attention</h2><button>Show 7 more</button></section>
      <section id="hosts"><h2>Hosts</h2><button>View all</button></section>
    </div>
  </body>
</html>`;

// How wide and high a PNG picture is, in its own pixels.
function pngSize(png: Buffer): { width: number; height: number } {
  return { width: png.readUInt32BE(16), height: png.readUInt32BE(20) };
}

test("a shot that reaches down to a second part says and shows both, and nothing below them", async ({
  page,
}: {
  page: Page;
}) => {
  await page.route(`${ORIGIN}/**`, async (route: Route) => {
    await route.fulfill({ contentType: "text/html", body: OVERVIEW });
  });
  await ScreenDriver.prepare(page, FIXTURE, "en");

  const driver: ScreenDriver = new ScreenDriver(page, "en");
  await driver.open(`${ORIGIN}/`);

  const alone: Array<Locator> = driver.parts({ crop: "#header" });
  const both: Array<Locator> = driver.parts({
    crop: "#header",
    cropTo: "#attention",
  });

  expect(await driver.fingerprint(alone)).toEqual({
    text: ["Production", "Unhealthy"],
    outline: ["heading: Production", "link: Unhealthy"],
    width: 300,
    height: 100,
  });
  // From the header's top to the second part's foot, the gap between them too.
  expect(await driver.fingerprint(both)).toEqual({
    text: ["Production", "Unhealthy", "Needs attention", "Show 7 more"],
    outline: [
      "heading: Production",
      "link: Unhealthy",
      "heading: Needs attention",
      "button: Show 7 more",
    ],
    width: 300,
    height: 320,
  });

  expect(pngSize(await driver.draw(alone, 0, undefined))).toEqual({
    width: 300,
    height: 100,
  });
  expect(pngSize(await driver.draw(both, 10, undefined))).toEqual({
    width: 320,
    // Ten pixels more below it; the page's own edge is right above it.
    height: 330,
  });
});

test("what a shot rings is found in any of its parts, and nowhere else on the page", async ({
  page,
}: {
  page: Page;
}) => {
  await page.route(`${ORIGIN}/**`, async (route: Route) => {
    await route.fulfill({ contentType: "text/html", body: OVERVIEW });
  });
  await ScreenDriver.prepare(page, FIXTURE, "en");

  const driver: ScreenDriver = new ScreenDriver(page, "en");
  await driver.open(`${ORIGIN}/`);
  const both: Array<Locator> = driver.parts({
    crop: "#header",
    cropTo: "#attention",
  });

  const plain: Buffer = await driver.draw(both, 0, undefined);
  const ringed: Buffer = await driver.draw(both, 0, "Show 7 more");

  // The same frame, with the ring drawn on it, and the ring gone after it.
  expect(pngSize(ringed)).toEqual(pngSize(plain));
  expect(ringed.equals(plain)).toBe(false);
  expect(await page.locator("[data-docs-screens-ring]").count()).toBe(0);

  page.setDefaultTimeout(2000);
  await expect(driver.draw(both, 0, "View all")).rejects.toThrow();
});
