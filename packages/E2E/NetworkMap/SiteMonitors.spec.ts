import { expect, Locator, Page, test, TestInfo } from "@playwright/test";
import { dashboardWord } from "../SuiteHelpers/LocaleChunks";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import {
  AMBER,
  GREEN,
  LOOKS,
  PROJECT,
  RED,
  WrittenRecord,
  isPhone,
  keepToTheFixture,
  markerNamed,
  markerOf,
  openMap,
  pageMarkers,
  screenshot,
  showAllSites,
  siteId,
  sitePath,
} from "./Helpers";

/*
 * The monitors at a site (issue #22009), in a real browser: the map, a site's
 * Overview and its Monitors page, over one network of stores
 * (NetworkMap/Fixture, ?sites=monitors). See README.md.
 *
 * The reported shop was green with its server down: its router answered, and
 * only network devices counted. So:
 *
 *   - the map draws that shop red, and its card says what is wrong with it;
 *   - its Overview counts its monitors beside its devices, and "1 offline"
 *     opens which one it is and what set its status;
 *   - its Monitors page lists them, and a shop without any offers the ones
 *     there are before a new one;
 *   - a monitor is put at a shop or taken out of it, and never deleted there.
 *
 * Screenshots are saved for review under output/playwright/network-map-ui.
 */

// Its router and its switch answer. Of its four monitors one is offline.
const INDIANAPOLIS: number = 112;
// Two devices, and no monitor yet.
const MILWAUKEE: number = 104;
// Every device up, and one of its two monitors slow.
const DETROIT: number = 107;

const SERVER: string = "Indianapolis back-office server";

const WHAT_IS_WRONG: string =
  "Check if offline: The server did not answer the last 4 pings.";

// Sites.js numbers the monitors of a site in the order it lists them.
function monitorId(site: number, number: number): string {
  return `6d000000-0000-4000-8000-${String(site).padStart(9, "0")}${String(number).padStart(3, "0")}`;
}

async function openOverview(
  page: Page,
  site: number,
  query: string = "",
): Promise<void> {
  await page.goto(`${sitePath(site)}?sites=monitors${query}`);
  await expect(page.getByTestId("site-status-hero")).toBeVisible();
}

async function openMonitors(
  page: Page,
  site: number,
  query: string = "",
): Promise<void> {
  await page.goto(`${sitePath(site)}/monitors?sites=monitors${query}`);
}

// What the page wrote: a record, and what was changed on it.
async function writtenRecords(page: Page): Promise<Array<WrittenRecord>> {
  return await page.evaluate((): Array<WrittenRecord> => {
    return window.__networkMapFixture?.updates || [];
  });
}

keepToTheFixture();

test("a store whose server is down is red on the map, and its card says why", async ({
  page,
}: {
  page: Page;
}, testInfo: TestInfo) => {
  await openMap(page, "?sites=monitors");
  await showAllSites(page);
  const markers: Locator = pageMarkers(page);

  expect(await markerNamed(markers, "Indianapolis")).toEqual({
    words:
      "Indianapolis — Great Lakes · Offline · 2 devices · 1 offline of 4 monitors",
    color: RED,
  });

  /*
   * A phone's map is smaller, so the stores below share their markers there,
   * and it has no pointer to rest on one.
   */
  if (isPhone(testInfo)) {
    return;
  }

  // One without a monitor says its devices alone, as before.
  expect(await markerNamed(markers, "Columbus Short North")).toEqual({
    words: "Columbus Short North — Great Lakes · Operational · 2 devices",
    color: GREEN,
  });
  expect(await markerNamed(markers, "Detroit Midtown")).toEqual({
    words:
      "Detroit Midtown — Great Lakes · Degraded · 2 devices · 1 degraded of 2 monitors",
    color: AMBER,
  });
  await markerOf(markers, "Indianapolis").hover();
  await expect(page.getByTestId("site-geo-map-hover-card")).toHaveText(
    "IndianapolisOffline2 devices · 1 offline of 4 monitorsGreat Lakes",
  );
  await screenshot(page, "monitors-map-card", testInfo);
});

test("in a Persian card a site's name stands on the side of its status", async ({
  page,
}: {
  page: Page;
}, testInfo: TestInfo) => {
  test.skip(isPhone(testInfo), "A phone has no pointer to rest on a marker.");

  await openMap(page, "?sites=monitors&lang=fa");
  await showAllSites(page);
  await markerOf(pageMarkers(page), "Indianapolis").hover();
  const card: Locator = page.getByTestId("site-geo-map-hover-card");
  await expect(card).toBeVisible();

  // Where each line of the card starts, which is on the right.
  const starts: Array<number> = await card
    .locator("p")
    .evaluateAll((lines: Array<Element>): Array<number> => {
      return lines.map((line: Element): number => {
        const words: Range = document.createRange();
        words.selectNodeContents(line);
        return Math.round(words.getBoundingClientRect().right);
      });
    });

  // The name, the status, what makes it up, and the region it is in.
  expect(starts).toHaveLength(4);
  expect(Math.max(...starts) - Math.min(...starts)).toBeLessThanOrEqual(1);
});

test("a site's Overview says how many of its monitors are offline, which one and why", async ({
  page,
}: {
  page: Page;
}, testInfo: TestInfo) => {
  await openOverview(page, INDIANAPOLIS);

  const tile: Locator = page.getByTestId("site-hero-monitors");
  await expect(tile).toContainText("4");
  await expect(tile).toContainText("3 operational");

  await page.getByTestId("site-hero-monitors-down").click();
  const which: Locator = page.getByRole("dialog", {
    name: "Not Operational Monitors",
  });
  await expect(which.getByRole("listitem")).toHaveCount(1);
  await expect(which).toContainText(SERVER);
  await expect(which).toContainText(WHAT_IS_WRONG);
  await screenshot(page, "monitors-which-is-offline", testInfo);
  await page.keyboard.press("Escape");
  await expect(which).toHaveCount(0);

  // The site's own status opens the same, among everything it is made of.
  await page.getByTestId("site-hero-health-why").click();
  const why: Locator = page.getByRole("dialog", {
    name: "Why is this site offline?",
  });
  await expect(why.getByRole("listitem")).toHaveCount(1);
  await expect(why).toContainText(SERVER);
  await expect(why).toContainText(WHAT_IS_WRONG);
  await why.getByRole("link", { name: "View" }).click();
  await expect(page.getByTestId("fixture-elsewhere")).toHaveText(
    `${PROJECT}/monitors/${monitorId(INDIANAPOLIS, 1)}`,
  );
});

test("a site with devices only looks as it did", async ({
  page,
}: {
  page: Page;
}) => {
  await openOverview(page, MILWAUKEE);

  await expect(page.getByTestId("site-status-hero")).toContainText("2 up");
  await expect(page.getByTestId("site-hero-monitors")).toHaveCount(0);
});

test("a site's Monitors page lists the monitors at it", async ({
  page,
}: {
  page: Page;
}) => {
  await openMonitors(page, INDIANAPOLIS);

  for (const name of [
    SERVER,
    "Indianapolis till 1",
    "Indianapolis till 2",
    "Indianapolis click & collect",
  ]) {
    await expect(page.getByText(name, { exact: true }).first()).toBeVisible();
  }
  await expect(page.getByText("Detroit Midtown", { exact: false })).toHaveCount(
    0,
  );
});

test("a site without a monitor offers the ones there are, then a new one", async ({
  page,
}: {
  page: Page;
}) => {
  await openMonitors(page, MILWAUKEE);
  await expect(page.getByText("No monitors at this site yet")).toBeVisible();

  const ways: Locator = page.getByTestId(/empty-state-actions$/);
  await expect(ways.getByRole("button")).toHaveText([
    "Add Monitors",
    "Create Monitor",
  ]);

  // A new one is made for this site.
  await ways.getByRole("button", { name: "Create Monitor" }).click();
  await expect(page.getByTestId("fixture-elsewhere")).toHaveText(
    `${PROJECT}/monitors/create`,
  );
  expect(new URL(page.url()).searchParams.get("siteId")).toBe(
    siteId(MILWAUKEE),
  );
});

test("a monitor is put at a site from its page", async ({
  page,
}: {
  page: Page;
}, testInfo: TestInfo) => {
  await openMonitors(page, MILWAUKEE);
  await page
    .getByTestId(/empty-state-actions$/)
    .getByRole("button", { name: "Add Monitors" })
    .click();

  const dialog: Locator = page.getByRole("dialog", {
    name: "Add Monitors to Site",
  });
  // The picker lists them as the dialog opens. Escape closes its list alone.
  const choices: Locator = page.getByTestId("entity-dropdown-menu");
  await choices
    .getByText("Detroit Midtown back-office server", { exact: true })
    .click();
  await page.keyboard.press("Escape");
  await expect(choices).toHaveCount(0);
  await screenshot(page, "monitors-add", testInfo);
  await dialog.getByRole("button", { name: "Add Monitors" }).click();

  await expect(dialog).toHaveCount(0);
  expect(await writtenRecords(page)).toEqual([
    {
      table: "Monitor",
      id: monitorId(DETROIT, 1),
      data: { siteId: siteId(MILWAUKEE) },
    },
  ]);
});

test("a monitor is taken out of a site and not deleted", async ({
  page,
}: {
  page: Page;
}, testInfo: TestInfo) => {
  await openMonitors(page, INDIANAPOLIS);

  await page
    .getByRole("button", {
      name: "More actions for Monitor: Indianapolis till 1",
    })
    .click();
  const menu: Locator = page.getByRole("menu");
  await expect(
    menu.getByRole("menuitem", { name: "Remove from Site" }),
  ).toBeVisible();
  await expect(menu.getByRole("menuitem", { name: "Delete" })).toHaveCount(0);
  await menu.getByRole("menuitem", { name: "Remove from Site" }).click();

  const dialog: Locator = page.getByRole("dialog", {
    name: "Remove from Site",
  });
  await expect(dialog).toContainText(
    "Indianapolis till 1 stops counting toward this site's health, and goes on checking as before.",
  );
  await screenshot(page, "monitors-remove", testInfo);
  await dialog.getByRole("button", { name: "Remove from Site" }).click();

  await expect(dialog).toHaveCount(0);
  expect(await writtenRecords(page)).toEqual([
    {
      table: "Monitor",
      id: monitorId(INDIANAPOLIS, 2),
      data: { siteId: null },
    },
  ]);
});

for (const look of LOOKS) {
  test(`a site's pages drawn in ${look.name}: none runs past the window`, async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openOverview(page, INDIANAPOLIS, look.query);
    await expect(page.getByTestId("site-hero-monitors")).toContainText(
      dashboardWord(look.language, "Monitors"),
    );
    await expect(page.getByTestId("site-hero-monitors-down")).toBeVisible();
    await expectNoSidewaysScroll(page);
    await screenshot(page, `site-overview-${look.name}`, testInfo);

    await openMonitors(page, INDIANAPOLIS, look.query);
    await expect(page.getByText(SERVER, { exact: true }).first()).toBeVisible();
    await expect(
      page.getByText(dashboardWord(look.language, "Monitors at this Site")),
    ).toBeVisible();
    await expectNoSidewaysScroll(page);
    await screenshot(page, `site-monitors-${look.name}`, testInfo);

    await openMonitors(page, MILWAUKEE, look.query);
    await expect(
      page.getByTestId(/empty-state-actions$/).getByRole("button"),
    ).toHaveText([
      dashboardWord(look.language, "Add Monitors"),
      dashboardWord(look.language, "Create Monitor"),
    ]);
    await expectNoSidewaysScroll(page);
    await screenshot(page, `site-monitors-none-${look.name}`, testInfo);
  });
}
