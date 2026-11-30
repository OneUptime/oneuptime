import { expect, Locator, Page, Route, test } from "@playwright/test";
import { boxesInOneFrame } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";

/*
 * The Dashboard's Search (Cmd/Ctrl+K) in a real browser: the production
 * palette, page index and products catalog, with English translations, on
 * a synthetic project (?palette=true in Fixture.js). Search finds every page
 * the menus link to, says where each lives, and opens it.
 */

const projectPath: string = "/dashboard/00000000-0000-4000-8000-000000000001";

test.beforeEach(async ({ page }: { page: Page }) => {
  // Search's record lookups (monitors, incidents...) find nothing here.
  await page.route(/\/api\//, async (route: Route) => {
    await route.fulfill({ json: { data: [], count: 0, skip: 0, limit: 5 } });
  });
  await page.goto(`${projectPath}/home?palette=true`);
  await expect(page.getByTestId("current-route")).toHaveText(
    `${projectPath}/home`,
  );
});

const openSearch: (page: Page) => Promise<Locator> = async (
  page: Page,
): Promise<Locator> => {
  await page.keyboard.press("ControlOrMeta+k");
  const input: Locator = page.getByRole("combobox", {
    name: "Search pages, actions…",
  });
  await expect(input).toBeFocused();
  return input;
};

const options: (page: Page) => Locator = (page: Page): Locator => {
  return page.getByRole("option");
};

test("'api keys' opens API Keys, shown under Project Settings › Advanced", async ({
  page,
}: {
  page: Page;
}) => {
  const input: Locator = await openSearch(page);
  await input.fill("api keys");

  const first: Locator = options(page).first();
  await expect(first).toContainText("API Keys");
  await expect(first).toContainText("Project Settings");
  await expect(first).toContainText("Advanced");
  await expect(first).toHaveAttribute("aria-selected", "true");

  await input.press("Enter");

  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.getByTestId("current-route")).toHaveText(
    `${projectPath}/settings/api-keys`,
  );
});

test("pages that share a name are told apart, and the product's name narrows the search", async ({
  page,
}: {
  page: Page;
}) => {
  const input: Locator = await openSearch(page);
  await input.fill("custom fields");

  const rows: Array<string> = await options(page).allInnerTexts();
  expect(rows.length).toBeGreaterThanOrEqual(7);
  // Every row reads differently: the breadcrumb names its product.
  expect(new Set(rows).size).toBe(rows.length);

  await input.fill("incident custom fields");
  await expect(options(page)).toHaveCount(1);
  await expect(options(page).first()).toContainText("Incidents");

  await input.press("Enter");
  await expect(page.getByTestId("current-route")).toHaveText(
    `${projectPath}/incidents/settings/custom-fields`,
  );
});

test("'on call schedule' and 'rota' find On-Call Schedules", async ({
  page,
}: {
  page: Page;
}) => {
  const input: Locator = await openSearch(page);

  for (const query of ["on call schedule", "rota"]) {
    await input.fill(query);
    await expect(options(page).first()).toContainText("On-Call Schedules");
  }

  await input.press("Enter");
  await expect(page.getByTestId("current-route")).toHaveText(
    `${projectPath}/on-call-duty/schedules`,
  );
});

test("Delete Project is offered only to people allowed to delete the project; the Danger Zone always is", async ({
  page,
}: {
  page: Page;
}) => {
  // This fixture's user holds no permissions.
  const input: Locator = await openSearch(page);
  await input.fill("delete project");

  await expect(options(page).first()).toContainText("Danger Zone");

  /*
   * The Danger Zone page is called Delete Project since #9134, so the row
   * they find is named that too: it is the page, under Pages, and says it is
   * Project Settings > Danger Zone. The action, which would stand in for the
   * page's row for someone allowed to delete, is not under Actions.
   */
  const pages: Locator = page.getByRole("group", { name: "Pages" });
  const pageRow: Locator = pages
    .getByRole("option")
    .filter({ hasText: /^Delete Project/ });
  await expect(pageRow).toHaveCount(1);
  await expect(pageRow).toContainText("Project Settings");
  await expect(pageRow).toContainText("Danger Zone");
  await expect(
    page
      .getByRole("group", { name: "Actions" })
      .getByRole("option")
      .filter({ hasText: /^Delete Project/ }),
  ).toHaveCount(0);
});

test("browsing lists the actions and products, not every page; a page opened from search is a recent", async ({
  page,
}: {
  page: Page;
}) => {
  let input: Locator = await openSearch(page);

  await expect(page.getByRole("group", { name: "Actions" })).toBeVisible();
  // No row is the SSO page; empty-query browsing shows Essentials (#11668).
  await expect(options(page).filter({ hasText: /^SSO/ })).toHaveCount(0);
  await expect(options(page).filter({ hasText: /^Monitors/ })).toHaveCount(1);

  await input.fill("sso");
  await expect(options(page).first()).toContainText("SSO");
  await input.press("Enter");
  await expect(page.getByTestId("current-route")).toHaveText(
    `${projectPath}/settings/sso`,
  );

  input = await openSearch(page);
  const recent: Locator = page.getByRole("group", { name: "Recent" });
  await expect(recent.getByRole("option").first()).toContainText("SSO");
  await expect(recent.getByRole("option").first()).toContainText(
    "Project Settings",
  );
  await expect(input).toHaveValue("");
});

test("the arrow keys walk the results and Enter opens the one selected", async ({
  page,
}: {
  page: Page;
}) => {
  const input: Locator = await openSearch(page);
  await input.fill("on-call");

  await expect(options(page).first()).toHaveAttribute("aria-selected", "true");
  await input.press("ArrowDown");
  await expect(options(page).nth(1)).toHaveAttribute("aria-selected", "true");

  const second: string = (await options(page).nth(1).innerText()).split(
    "\n",
  )[0]!;
  await input.press("Enter");

  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(second.length).toBeGreaterThan(0);
  await expect(page.getByTestId("current-route")).not.toHaveText(
    `${projectPath}/home`,
  );
});

/*
 * A setting is found by the name its card or switch shows, as a result of
 * its own that says the page it is on: a row called "Billing" for "cancel
 * plan" never said why it was found.
 */
test("a setting is a result of its own: its name, the page it is on, and Enter opens that page", async ({
  page,
}: {
  page: Page;
}) => {
  const input: Locator = await openSearch(page);
  await input.fill("require sso to sign in");

  const first: Locator = options(page).first();
  await expect(first).toContainText("Require SSO to Sign In");
  await expect(first).toContainText("Project Settings");
  await expect(first).toContainText("Security");
  await expect(first.locator('[data-testid$="-breadcrumb"]')).toContainText(
    "SSO",
  );
  // The words typed are marked where they are found: in its name.
  await expect(
    first.locator("p").first().locator("mark").first(),
  ).toBeVisible();

  await input.press("Enter");

  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.getByTestId("current-route")).toHaveText(
    `${projectPath}/settings/sso`,
  );
});

test("a setting never comes before the page it is on", async ({
  page,
}: {
  page: Page;
}) => {
  const input: Locator = await openSearch(page);
  await input.fill("saml");

  // The SSO page first, then its SAML card.
  await expect(options(page).nth(0)).toContainText("SSO");
  await expect(options(page).nth(0)).not.toContainText("SAML");
  await expect(options(page).nth(1)).toContainText("SAML");
});

test("a setting folded under More settings opens its page at its card", async ({
  page,
}: {
  page: Page;
}) => {
  const input: Locator = await openSearch(page);
  await input.fill("daily ai spend");

  await expect(options(page).first()).toContainText(
    "Daily AI Spend Limit (USD)",
  );
  await input.press("Enter");

  await expect(page.getByTestId("current-route")).toHaveText(
    `${projectPath}/settings/ai-features`,
  );
  expect(new URL(page.url()).hash).toBe("#DailyLimits");
});

test("a breadcrumb stays inside the panel, without a sideways scroll", async ({
  page,
}: {
  page: Page;
}) => {
  const input: Locator = await openSearch(page);
  await input.fill("scheduled maintenance settings");
  await expect(options(page).first()).toBeVisible();

  const listbox: Locator = page.getByRole("listbox");
  const box: { x: number; width: number } | null = await listbox.boundingBox();
  expect(box).not.toBeNull();

  const crumbs: Locator = page.locator('[data-testid$="-breadcrumb"]');
  const count: number = await crumbs.count();
  expect(count).toBeGreaterThan(0);

  for (let index: number = 0; index < count; index++) {
    const crumb: { x: number; width: number } | null = await crumbs
      .nth(index)
      .boundingBox();
    expect(crumb).not.toBeNull();
    expect(crumb!.x + crumb!.width).toBeLessThanOrEqual(
      box!.x + box!.width + 1,
    );
  }

  await expectNoSidewaysScroll(page);
});

/*
 * The footer's key hints on a phone, in a language that words them at about
 * twice the English length: German at 320px has no room for all three on
 * one line. Each hint stays one piece (its key and its words, never its
 * words broken under the key) and the row wraps between hints.
 */
test("on a 320px phone in German, each key hint stays one piece and the row wraps between them", async ({
  page,
}: {
  page: Page;
}) => {
  await page.setViewportSize({ width: 320, height: 700 });
  await page.goto(`${projectPath}/home?palette=true&lang=de`);
  await expect(page.getByTestId("current-route")).toHaveText(
    `${projectPath}/home`,
  );
  await page.keyboard.press("ControlOrMeta+k");

  const footer: Locator = page.getByTestId("command-palette-footer");
  await expect(footer).toBeVisible();
  await expect(footer).toContainText("zum Navigieren");

  const hints: Locator = footer.locator(":scope > span");
  await expect(hints).toHaveCount(3);

  // The lines each hint's words take, read from the words' own text.
  const linesPerHint: Array<number> = await hints.evaluateAll(
    (spans: Array<Element>): Array<number> => {
      return spans.map((span: Element): number => {
        const words: ChildNode | undefined = Array.from(span.childNodes)
          .filter((node: ChildNode): boolean => {
            return (
              node.nodeType === Node.TEXT_NODE &&
              Boolean(node.textContent?.trim())
            );
          })
          .pop();

        if (!words) {
          return 0;
        }

        const range: Range = document.createRange();
        range.selectNodeContents(words);
        return range.getClientRects().length;
      });
    },
  );
  expect(linesPerHint).toEqual([1, 1, 1]);

  // Every hint inside the footer, none cut at its edge.
  const [footerBox, ...hintBoxes] = await boxesInOneFrame([
    footer,
    hints.nth(0),
    hints.nth(1),
    hints.nth(2),
  ]);

  for (const hint of hintBoxes) {
    expect(hint.x).toBeGreaterThanOrEqual(footerBox!.x);
    expect(hint.x + hint.width).toBeLessThanOrEqual(
      footerBox!.x + footerBox!.width + 1,
    );
  }

  await expectNoSidewaysScroll(page);
});

/*
 * A record's own pages (#9204). The status page search answers with one
 * status page, Acme Status; every other record search finds nothing.
 */
const STATUS_PAGE_ID: string = "0193c0de-4444-4aaa-8bbb-000000000004";

const answerWithAcmeStatus: (page: Page) => Promise<void> = async (
  page: Page,
): Promise<void> => {
  await page.route(
    /\/api\/status-page\/(get-list|[^/]+\/get-item)/,
    async (route: Route) => {
      const row: { _id: string; name: string } = {
        _id: STATUS_PAGE_ID,
        name: "Acme Status",
      };
      await route.fulfill({
        json: route.request().url().includes("get-item")
          ? row
          : { data: [row], count: 1, skip: 0, limit: 5 },
      });
    },
  );
};

test("'status page sso' offers each status page's Access & Security, and choosing it opens it", async ({
  page,
}: {
  page: Page;
}) => {
  await answerWithAcmeStatus(page);
  const input: Locator = await openSearch(page);
  await input.fill("status page sso");

  const row: Locator = page.getByTestId(
    `command-palette-option-record-pages-status-pages-${STATUS_PAGE_ID}-STATUS_PAGE_VIEW_AUTHENTICATION_SETTINGS`,
  );
  await expect(row).toContainText("Access & Security");
  await expect(row).toContainText("Acme Status");
  await expect(row).toContainText("Advanced");
  await expectNoSidewaysScroll(page);

  await row.click();
  await expect(page.getByTestId("current-route")).toHaveText(
    `${projectPath}/status-pages/${STATUS_PAGE_ID}/authentication-settings`,
  );
});

test("on a status page, 'advanced settings' and 'sso' open its own pages first", async ({
  page,
}: {
  page: Page;
}) => {
  await answerWithAcmeStatus(page);
  await page.goto(`${projectPath}/status-pages/${STATUS_PAGE_ID}?palette=true`);
  const input: Locator = await openSearch(page);

  await input.fill("advanced settings");
  await expect(options(page).first()).toContainText("Settings");
  await expect(options(page).first()).toContainText("Acme Status");

  await input.fill("sso");
  await expect(options(page).first()).toContainText("Access & Security");
  await expect(options(page).first()).toContainText("Acme Status");

  await input.press("Enter");
  await expect(page.getByTestId("current-route")).toHaveText(
    `${projectPath}/status-pages/${STATUS_PAGE_ID}/authentication-settings`,
  );
});

test("in Arabic, a record's page is found by its English old name and stays inside the panel", async ({
  page,
}: {
  page: Page;
}) => {
  await answerWithAcmeStatus(page);
  await page.goto(
    `${projectPath}/status-pages/${STATUS_PAGE_ID}?palette=true&lang=ar`,
  );
  await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
  await page.keyboard.press("ControlOrMeta+k");
  await page.getByRole("combobox").fill("sso");

  await expect(options(page).first()).toContainText("Acme Status");
  await expectNoSidewaysScroll(page);
});
