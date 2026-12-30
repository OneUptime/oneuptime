import {
  expect,
  Locator,
  Page,
  Route as PlaywrightRoute,
  test,
} from "@playwright/test";
import fs from "fs/promises";
import path from "path";
import { dashboardWord } from "../SuiteHelpers/LocaleChunks";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";

/*
 * THE NETWORK SITE A MONITOR IS AT, IN A REAL BROWSER (#22009).
 *
 * A shop's health counts the monitors put at it, so a monitor of any type can
 * be: Create Monitor asks the network site folded under More fields, "Create
 * Monitor" on a site's Monitors page opens it on that site, and the monitor's
 * Details card names it, links to it and lets it be cleared. A project
 * without sites is not asked.
 *
 * The production pages against the offline fixture (Fixture/Fixture.js,
 * ?sites=stores), with its network fence and its record of requests it does
 * not model. The site's own pages are in ../NetworkMap/SiteMonitors.spec.ts.
 */

const PORT: string = process.env["MONITOR_OVERVIEW_FIXTURE_PORT"] || "4223";
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const NOW: Date = new Date("2026-09-21T12:00:00.000Z");
const CREATE_PATH: string = `/dashboard/${PROJECT_ID}/monitors/create`;
// The fixture's API monitor, "Checkout API", which is at Indianapolis.
const MONITOR_PATH: string = `/dashboard/${PROJECT_ID}/monitors/70000000-0000-4000-8000-000000000001`;
const INDIANAPOLIS: string = "89000000-0000-4000-8000-000000000003";
const MILWAUKEE: string = "89000000-0000-4000-8000-000000000004";

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/monitor-overview-ui",
);

interface RecordedCreate {
  modelName: string;
  formType: string;
  data: Record<string, unknown>;
}

const pageErrors: Map<Page, Array<string>> = new Map();
const abortedRequests: Map<Page, Array<string>> = new Map();

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  const aborted: Array<string> = [];
  pageErrors.set(page, errors);
  abortedRequests.set(page, aborted);
  page.on("pageerror", (error: Error) => {
    errors.push(error.message);
  });

  // Nothing may leave the fixture server.
  await page.route("**/*", async (route: PlaywrightRoute) => {
    const target: URL = new URL(route.request().url());
    if (target.hostname === "127.0.0.1" && target.port === PORT) {
      await route.continue();
      return;
    }
    aborted.push(route.request().url());
    await route.abort();
  });
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || [], "uncaught page errors").toEqual([]);
  expect(
    abortedRequests.get(page) || [],
    "requests that left the fixture server",
  ).toEqual([]);

  const unhandled: Array<unknown> = await page
    .evaluate((): Array<unknown> => {
      const state: { unhandled?: Array<unknown> } | undefined = (
        window as unknown as {
          __monitorOverviewFixture?: { unhandled?: Array<unknown> };
        }
      ).__monitorOverviewFixture;
      return JSON.parse(
        JSON.stringify(state?.unhandled || []),
      ) as Array<unknown>;
    })
    .catch((): Array<unknown> => {
      return [];
    });
  expect(unhandled, "requests the fixture does not model").toEqual([]);
});

async function screenshot(page: Page, name: string): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await page.mouse.move(0, 0);
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    fullPage: true,
    animations: "disabled",
  });
}

async function openCreate(page: Page, query: string): Promise<Locator> {
  await page.clock.setFixedTime(NOW);
  await page.goto(`${CREATE_PATH}${query}`);
  // The first load parses a large bundle.
  await expect(page.getByTestId("synthetic-banner")).toBeVisible({
    timeout: 60000,
  });

  const form: Locator = page.locator("#create-monitor-form");
  await expect(form).toBeVisible({ timeout: 60000 });
  await expect(page.getByTestId("card-select-common")).toBeVisible({
    timeout: 30000,
  });

  return form;
}

// A monitor a person sets themselves: Create Monitor asks nothing else of it.
async function pickManual(page: Page): Promise<void> {
  await page.getByTestId("card-select-more").click();
  await page.getByTestId("card-select-option-Manual").click();
  await expect(page.getByTestId("card-select-summary")).toHaveAttribute(
    "data-card-select-value",
    "Manual",
  );
}

// The one More fields line of the form, or of the dialog that edits a monitor.
function moreFields(scope: Locator): Locator {
  return scope.getByTestId("folded-section-header");
}

// What that line says of the network site while it is folded.
function foldedSite(scope: Locator): Locator {
  return scope.locator(
    "[data-testid='folded-section-item'][data-item-key='site']",
  );
}

function siteField(scope: Locator, language: string = "en"): Locator {
  return scope.getByRole("combobox", {
    name: new RegExp(`^${dashboardWord(language, "Network Site")}`),
  });
}

async function writes(page: Page): Promise<Array<RecordedCreate>> {
  return page.evaluate((): Array<RecordedCreate> => {
    const state: { creates?: Array<RecordedCreate> } | undefined = (
      window as unknown as {
        __monitorOverviewFixture?: { creates?: Array<RecordedCreate> };
      }
    ).__monitorOverviewFixture;
    return JSON.parse(
      JSON.stringify(state?.creates || []),
    ) as Array<RecordedCreate>;
  });
}

test("a monitor of any type is put at a site under More fields", async ({
  page,
}: {
  page: Page;
}) => {
  const form: Locator = await openCreate(page, "?sites=stores");
  await pickManual(page);
  await form.getByPlaceholder("Monitor Name").fill("Milwaukee till");

  // Folded, the line names the field and sets nothing.
  await expect(foldedSite(form)).toHaveText("Network Site");
  await expect(foldedSite(form)).toHaveAttribute("data-item-set", "false");
  await moreFields(form).click();
  await siteField(form).click();
  const sites: Locator = page.getByTestId("entity-dropdown-menu");
  await expect(sites.getByRole("option")).toHaveCount(4);
  await sites.getByRole("option", { name: "Milwaukee Third Ward" }).click();
  await expect(form.getByTestId("entity-dropdown-value")).toContainText(
    "Milwaukee Third Ward",
  );

  await page.getByTestId("Create Monitor").click();
  await expect(page.getByTestId("stub-page")).toHaveAttribute(
    "data-page",
    "created-monitor",
  );
  const made: Array<RecordedCreate> = await writes(page);
  expect(made).toHaveLength(1);
  expect(made[0]!.data).toMatchObject({
    name: "Milwaukee till",
    monitorType: "Manual",
    site: { _id: MILWAUKEE },
  });
});

test("Create Monitor on a site's page opens on that site, and says so folded", async ({
  page,
}: {
  page: Page;
}) => {
  const form: Locator = await openCreate(
    page,
    `?sites=stores&siteId=${MILWAUKEE}`,
  );
  await expect(foldedSite(form)).toHaveText(
    "Network Site: Milwaukee Third Ward",
  );
  await expect(moreFields(form)).toHaveAttribute("aria-expanded", "false");

  await pickManual(page);
  await form.getByPlaceholder("Monitor Name").fill("Milwaukee till");
  await page.getByTestId("Create Monitor").click();
  await expect(page.getByTestId("stub-page")).toHaveAttribute(
    "data-page",
    "created-monitor",
  );
  expect((await writes(page))[0]!.data).toMatchObject({
    site: { _id: MILWAUKEE },
  });
});

test("a project without sites is not asked for one", async ({
  page,
}: {
  page: Page;
}) => {
  const form: Locator = await openCreate(page, "");
  await pickManual(page);

  await expect(foldedSite(form)).toHaveCount(0);
  await moreFields(form).click();
  await expect(form.getByRole("combobox", { name: /^Labels/ })).toBeVisible();
  await expect(form.getByText("Network Site")).toHaveCount(0);
});

test("a monitor's Details name its site and link to it, and Edit takes it out", async ({
  page,
}: {
  page: Page;
}) => {
  await page.clock.setFixedTime(NOW);
  await page.goto(`${MONITOR_PATH}?sites=stores`);
  const details: Locator = page.getByTestId(
    "monitor-overview-details-connections-card",
  );
  await expect(details).toBeVisible({ timeout: 60000 });
  await details.getByTestId("folded-section-header").first().click();
  const site: Locator = details.getByRole("link", { name: "Indianapolis" });
  await expect(site).toHaveAttribute(
    "href",
    `/dashboard/${PROJECT_ID}/network-sites/view/${INDIANAPOLIS}`,
  );

  await details
    .getByRole("button", { name: "Edit", exact: true })
    .first()
    .click();
  const dialog: Locator = page.getByRole("dialog", { name: "Edit Monitor" });
  await expect(foldedSite(dialog)).toHaveText("Network Site: Indianapolis");
  await moreFields(dialog).click();
  await dialog.getByRole("button", { name: "Clear selection" }).click();
  await expect(siteField(dialog)).toBeVisible();
  await dialog.getByRole("button", { name: "Save Changes" }).click();

  await expect(dialog).toHaveCount(0);
  const saved: Array<RecordedCreate> = await writes(page);
  expect(saved).toHaveLength(1);
  expect(saved[0]!.modelName).toBe("Monitor");
  expect(saved[0]!.data["site"]).toBeNull();
  await expect(site).toHaveCount(0);
});

const LOOKS: Array<{
  name: string;
  query: string;
  language: string;
  isPhone: boolean;
}> = [
  { name: "light", query: "", language: "en", isPhone: false },
  { name: "dark", query: "&theme=dark", language: "en", isPhone: false },
  { name: "phone", query: "", language: "en", isPhone: true },
  { name: "persian-phone", query: "&lang=fa", language: "fa", isPhone: true },
];

for (const look of LOOKS) {
  test(`More fields with the network site open, ${look.name}: nothing runs past the window`, async ({
    page,
  }: {
    page: Page;
  }) => {
    if (look.isPhone) {
      await page.setViewportSize({ width: 390, height: 844 });
    }
    const form: Locator = await openCreate(page, `?sites=stores${look.query}`);
    await pickManual(page);
    await moreFields(form).click();

    await expect(siteField(form, look.language)).toBeVisible();
    await expect(form).toContainText(
      dashboardWord(
        look.language,
        "Where this monitor is. Its status counts toward the site's health, beside the devices there.",
      ),
    );
    await expectNoSidewaysScroll(page);
    await screenshot(page, `create-monitor-network-site-${look.name}`);
  });
}
