import { expect, Locator, Page, test } from "@playwright/test";
import fs from "fs";
import path from "path";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";

/*
 * A workflow whose runs fail says so where people look at workflows (#14848):
 * a red "Failing" beside "Enabled" in the Workflows list and on its own page,
 * and there since when, with the way to its runs. jsdom covers what is asked
 * for and drawn (Common/Tests/App/Dashboard/WorkflowFailing.test.tsx); this
 * covers what only a browser shows: the two pills beside each other, on a
 * laptop's and a phone's width, in light and dark, and read right to left.
 */

const WORKFLOWS: string =
  "/dashboard/10000000-0000-4000-8000-000000000001/workflows";
const LIST: string = `${WORKFLOWS}?failing=1`;
const OWN_PAGE: string = `${WORKFLOWS}/20000000-0000-4000-8000-000000000001?page=workflow&failing=1`;

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/bulk-actions-ui",
);

const PHONE: { width: number; height: number } = { width: 390, height: 844 };

async function screenshot(page: Page, name: string): Promise<void> {
  fs.mkdirSync(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    fullPage: false,
    animations: "disabled",
  });
}

function failing(page: Page): Locator {
  return page.getByTestId("workflow-failing").filter({ visible: true });
}

test("the list says it of the two that are on and fail, not of the one that was turned off", async ({
  page,
}: {
  page: Page;
}) => {
  await page.goto(LIST);

  // Of the five, three failed last, one of which is off.
  await expect(page.getByText("Nightly cleanup")).toBeVisible();
  await expect(failing(page)).toHaveCount(2);

  const row: Locator = page
    .getByRole("row")
    .filter({ hasText: "Page the on-call team" });
  const enabled: Locator = row.getByText("Enabled", { exact: true });
  await expect(enabled).toBeVisible();
  await expect(row.getByTestId("workflow-failing")).toHaveText("Failing");

  // One beside the other.
  const [first, second] = (await boxesInOneFrame([
    enabled,
    row.getByTestId("workflow-failing"),
  ])) as [FrameBox, FrameBox];
  expect(second.x).toBeGreaterThan(first.x + first.width);
  expect(Math.abs(second.y - first.y)).toBeLessThan(6);

  await screenshot(page, "workflows-failing-light");
});

test("its own page says since when, and leads to its runs", async ({
  page,
}: {
  page: Page;
}) => {
  await page.goto(OWN_PAGE);

  await expect(failing(page)).toHaveCount(1);
  await expect(page.getByText("Failing Since", { exact: true })).toBeVisible();
  await expect(page.getByText(/Dec 29,? 2026/)).toBeVisible();
  await expect(page.getByRole("link", { name: "View Runs" })).toHaveAttribute(
    "href",
    `${WORKFLOWS}/20000000-0000-4000-8000-000000000001/logs`,
  );
  await screenshot(page, "workflow-failing-light");

  // The same page of one that works has no such row.
  await page.goto(OWN_PAGE.replace("&failing=1", ""));
  await expect(
    page.getByText("Enabled", { exact: true }).first(),
  ).toBeVisible();
  await expect(page.getByText("Failing Since", { exact: true })).toHaveCount(0);
  await expect(failing(page)).toHaveCount(0);
});

for (const [language, theme] of [
  ["de", "dark"],
  ["fa", "light"],
] as const) {
  test(`on a phone, in ${language} and ${theme}, both pages fit`, async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize(PHONE);

    await page.goto(`${LIST}&lang=${language}&theme=${theme}`);
    await expect(failing(page)).toHaveCount(2);
    await expectNoSidewaysScroll(page);
    await failing(page).first().scrollIntoViewIfNeeded();
    await screenshot(page, `workflows-failing-phone-${language}-${theme}`);

    await page.goto(`${OWN_PAGE}&lang=${language}&theme=${theme}`);
    await expect(failing(page)).toHaveCount(1);
    await expectNoSidewaysScroll(page);
    await screenshot(page, `workflow-failing-phone-${language}-${theme}`);
  });
}

test("in the dark, both pages", async ({ page }: { page: Page }) => {
  await page.goto(`${LIST}&theme=dark`);
  await expect(failing(page)).toHaveCount(2);
  await screenshot(page, "workflows-failing-dark");

  await page.goto(`${OWN_PAGE}&theme=dark`);
  await expect(failing(page)).toHaveCount(1);
  await screenshot(page, "workflow-failing-dark");
});
