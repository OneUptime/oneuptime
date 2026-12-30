import { expect, Locator, Page, Route, test } from "@playwright/test";
import fsPromises from "fs/promises";
import path from "path";
import { expectNoAxeViolations } from "../SuiteHelpers/Axe";
import {
  pickDropdownOption,
  shownDropdownValueOf,
} from "../SuiteHelpers/Dropdowns";
import {
  dashboardWord,
  describePageLanguages,
} from "../SuiteHelpers/LocaleChunks";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";

/*
 * Inventory > Fleet, in a browser, against the offline fixture
 * (Fleet/Fixture).
 *
 * #11262 asked for one place that lists every agent, for people who run
 * hundreds or thousands of them. The page used to read 200 of each kind and
 * draw all of them at once: its totals were wrong past that, and an agent
 * that was down could be missing from it without a word.
 *
 * So, with 3,000 agents: the counts are of all of them, what is down is on
 * the first page wherever it was in the fleet, one is found by its name, and
 * the address keeps what is shown through a reload and in a link. With a
 * handful the page is as quiet as it should be. At a laptop's and a phone's
 * width, in dark mode, in German and in Persian. The fixture records every
 * read, so the tests check that nothing it does not model was asked for.
 */

const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const FLEET_PATH: string = `/dashboard/${PROJECT_ID}/inventory/fleet`;
const ROWS_PER_PAGE: number = 25;

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/fleet-ui",
);

interface Recorded {
  listRequests: Array<{ modelName: string; skip?: number; limit?: number }>;
  aiAgentRequests: Array<{ cursor?: string }>;
  unhandled: Array<Record<string, unknown>>;
}

const pageErrors: Map<Page, Array<string>> = new Map();
const outsideRequests: Map<Page, Array<string>> = new Map();

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  const outside: Array<string> = [];
  pageErrors.set(page, errors);
  outsideRequests.set(page, outside);

  page.on("pageerror", (error: Error) => {
    errors.push(String(error));
  });

  // Nothing may leave the fixture: no CDN, no telemetry, no real API.
  await page.route("**/*", async (route: Route) => {
    const url: URL = new URL(route.request().url());

    if (url.hostname === "127.0.0.1") {
      await route.continue();
      return;
    }

    outside.push(url.toString());
    await route.abort();
  });
});

async function recorded(page: Page): Promise<Recorded> {
  return await page.evaluate((): Recorded => {
    const fixture: Recorded | undefined = (
      window as unknown as { __fleetFixture?: Recorded }
    ).__fleetFixture;
    return {
      listRequests: fixture?.listRequests || [],
      aiAgentRequests: fixture?.aiAgentRequests || [],
      unhandled: fixture?.unhandled || [],
    };
  });
}

test.afterEach(async ({ page }: { page: Page }) => {
  // A page that threw while drawing is a bug even when the test passed.
  expect(pageErrors.get(page) || []).toEqual([]);
  expect(outsideRequests.get(page) || []).toEqual([]);

  if (!page.isClosed()) {
    // Every read the page made is one the fixture answers as the server does.
    expect((await recorded(page)).unhandled).toEqual([]);
  }
});

async function screenshot(page: Page, name: string): Promise<void> {
  await fsPromises.mkdir(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    animations: "disabled",
  });
}

function rows(page: Page): Locator {
  return page.locator('[data-testid^="fleet-row-"]');
}

// The names on the page's rows, in order.
async function rowNames(page: Page): Promise<Array<string>> {
  return await page
    .locator('[data-testid^="fleet-resource-link-"]')
    .allInnerTexts();
}

function rowOf(page: Page, name: string): Locator {
  return rows(page).filter({
    has: page.locator('[data-testid^="fleet-resource-link-"]', {
      hasText: name,
    }),
  });
}

// Where the page's rows lead to, in order.
async function rowPages(page: Page): Promise<Array<string>> {
  return await page
    .locator('[data-testid^="fleet-resource-link-"]')
    .evaluateAll((links: Array<Element>): Array<string> => {
      return links.map((link: Element): string => {
        return link.getAttribute("href") || "";
      });
    });
}

function choice(page: Page, show: string): Locator {
  return page.getByTestId(`fleet-show-${show}`);
}

async function openFleet(page: Page, query: string = ""): Promise<void> {
  await page.goto(`${FLEET_PATH}${query ? `?${query}` : ""}`);
  await expect(page.getByTestId("fleet-console")).toBeVisible();
}

async function openList(page: Page, query: string = ""): Promise<void> {
  await openFleet(page, query);
  await expect(rows(page).first()).toBeVisible();
}

async function searchFor(page: Page, text: string): Promise<void> {
  const input: Locator = page.getByTestId("fleet-search-input");
  if (!(await input.isVisible())) {
    await page.getByTestId("fleet-search-slot").getByRole("button").click();
  }
  await input.fill(text);
}

// What the page keeps in the address, without the fixture's own switches.
function addressOf(page: Page): string {
  const kept: URLSearchParams = new URL(page.url()).searchParams;
  for (const name of ["fleet", "calm", "fail", "lang", "theme"]) {
    kept.delete(name);
  }
  return kept.toString() ? `?${kept.toString()}` : "";
}

test.describe("three thousand agents", () => {
  test("all of them are counted, a page is drawn, and what is down is first", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openList(page, "fleet=large");

    await expect(choice(page, "all")).toHaveText("All3,000");
    await expect(choice(page, "needs-attention")).toHaveText(
      "Needs Attention96",
    );
    await expect(choice(page, "update-available")).toHaveText(
      "Update Available328",
    );
    await expect(choice(page, "connected")).toHaveText("Connected2,903");
    await expect(choice(page, "paused")).toHaveText("Paused1");

    await expect(rows(page)).toHaveCount(ROWS_PER_PAGE);
    await expect(page.getByTestId("pagination-summary")).toContainText(
      "1-25 of 3,000",
    );

    // What failed, then what stopped, the latest first; the same hour by name.
    expect((await rowNames(page)).slice(0, 5)).toEqual([
      "Microsoft Entra ID",
      "till-dublin-01",
      "Acme madrid probe",
      "docker-oslo-27",
      "payments-reconciliation-worker-eu-central-1b-0a1b2c3d4e5f6789.internal.acme-retail.example",
    ]);
    await expect(rowOf(page, "Microsoft Entra ID")).toContainText(
      "The provided client secret keys for app '7d1f3c52' are expired.",
    );
    await expect(rowOf(page, "Acme madrid probe")).toContainText(
      /5\s+hours\s+ago/,
    );

    // Each kind is read once, whole, not a page at a time.
    const hostReads: Recorded["listRequests"] = (
      await recorded(page)
    ).listRequests.filter((request: { modelName: string }): boolean => {
      return request.modelName === "Host";
    });
    expect(hostReads).toHaveLength(1);
    expect(hostReads[0]!.skip).toBe(0);

    await expectNoSidewaysScroll(page);
    await screenshot(page, "3000-1280");
  });

  test("one is found by its name among them, and the list is whole again without it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openList(page, "fleet=large");

    await searchFor(page, "oslo-0123");
    await expect(rows(page)).toHaveCount(1);
    expect(await rowNames(page)).toEqual([
      "store-oslo-0123.acme-retail.example",
    ]);
    await expect(choice(page, "all")).toHaveText("All1");
    expect(addressOf(page)).toBe("?search=oslo-0123");

    await page.getByTestId("fleet-search-clear").click();
    await expect(rows(page)).toHaveCount(ROWS_PER_PAGE);
    expect(addressOf(page)).toBe("");
  });

  test("the address keeps what is shown: through a reload, in a link, and back from an agent's page", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openList(page, "fleet=large");

    await choice(page, "update-available").click();
    await pickDropdownOption(
      page,
      page.locator("#fleet-kind-filter"),
      "Docker Agent",
    );
    await page.getByRole("button", { name: /^Name/ }).click();
    await expect(choice(page, "all")).toHaveText("All180");
    const older: Array<string> = await rowNames(page);
    expect(older.length).toBeGreaterThan(10);
    expect(addressOf(page)).toBe(
      "?show=update-available&type=docker-agent&sort=name",
    );

    await page.reload();
    await expect(rows(page).first()).toBeVisible();
    expect(await rowNames(page)).toEqual(older);
    await expect(choice(page, "update-available")).toHaveAttribute(
      "aria-checked",
      "true",
    );
    await expect(
      shownDropdownValueOf(page.locator("#fleet-kind-filter")),
    ).toHaveText("Docker Agent");

    await page.getByRole("link", { name: older[0]!, exact: true }).click();
    await expect(page.getByTestId("fleet-console")).toBeHidden();
    await page.goBack();
    await expect(rows(page).first()).toBeVisible();
    expect(await rowNames(page)).toEqual(older);
  });

  test("page after page, each agent once", async ({ page }: { page: Page }) => {
    await openList(page, "fleet=large&show=needs-attention");
    await expect(choice(page, "needs-attention")).toHaveAttribute(
      "aria-checked",
      "true",
    );

    const seen: Array<string> = await rowNames(page);
    for (const range of ["26-50", "51-75", "76-96"]) {
      await page.getByTestId("pagination-next-button").click();
      await expect(page.getByTestId("pagination-summary")).toContainText(
        `${range} of 96`,
      );
      seen.push(...(await rowNames(page)));
    }

    expect(seen).toHaveLength(96);
    expect(new Set(seen).size).toBe(96);
    expect(addressOf(page)).toBe("?show=needs-attention&page=4");
    await expect(page.getByTestId("pagination-next-button")).toBeDisabled();
  });
});

test.describe("what to do about one", () => {
  test("a failed connection opens on what it said, an old agent on its upgrade", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openList(page);

    await rowOf(page, "Microsoft Entra ID")
      .getByRole("button", { name: "Troubleshoot" })
      .click();
    const dialog: Locator = page.getByRole("dialog");
    await expect(dialog).toContainText("Troubleshoot Microsoft Entra ID");
    await expect(dialog.getByTestId("fleet-troubleshoot-error")).toContainText(
      "AADSTS7000222",
    );
    await expect(dialog.getByRole("listitem")).toHaveCount(3);
    await screenshot(page, "troubleshoot-1280");
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();

    await choice(page, "update-available").click();
    await rows(page)
      .filter({ hasText: "Host Collector" })
      .getByRole("button", { name: "Upgrade" })
      .first()
      .click();
    await expect(page.getByRole("dialog")).toContainText("0.142.0");
    await screenshot(page, "upgrade-1280");
  });

  test("every row leads to the agent's own page", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openList(page, "fleet=small");
    expect(await rowPages(page)).toEqual([
      `/dashboard/${PROJECT_ID}/monitors/settings/probes/26000000-0000-4000-8000-000000000001`,
      `/dashboard/${PROJECT_ID}/kubernetes/24000000-0000-4000-8000-000000000001`,
      `/dashboard/${PROJECT_ID}/host/21000000-0000-4000-8000-000000000001`,
    ]);
  });
});

/*
 * Fleet asked for the lists of two tables that have none, so it had no AI agent
 * and told everybody that they could not be loaded (#22235).
 */
test("the AI agents are there by the names of their resources, each with its own page and upgrade", async ({
  page,
}: {
  page: Page;
}) => {
  await openList(page);
  await expect(page.getByTestId("fleet-load-error")).toHaveCount(0);
  await pickDropdownOption(
    page,
    page.locator("#fleet-kind-filter"),
    "AI Agent",
  );

  // The one that stopped is first.
  await expect(rows(page)).toHaveCount(3);
  expect(await rowNames(page)).toEqual([
    "docker-dublin-1",
    "k8s-dublin-1",
    "store-dublin-0001.acme-retail.example",
  ]);
  expect(await rowPages(page)).toEqual([
    `/dashboard/${PROJECT_ID}/docker/22000000-0000-4000-8000-000000000001/ai/agent`,
    `/dashboard/${PROJECT_ID}/kubernetes/24000000-0000-4000-8000-000000000001/ai/agent`,
    `/dashboard/${PROJECT_ID}/host/21000000-0000-4000-8000-000000000001/ai/agent`,
  ]);
  await expect(rowOf(page, "docker-dublin-1")).toContainText("Disconnected");
  // They came in two answers.
  expect((await recorded(page)).aiAgentRequests).toEqual([
    {},
    { cursor: "2a000000-0000-4000-8000-000000000002" },
  ]);
  await screenshot(page, "ai-agents-1280");

  // A cluster's AI agent comes with the Kubernetes agent's chart.
  await rowOf(page, "k8s-dublin-1")
    .getByRole("button", { name: "Upgrade", exact: true })
    .click();
  await expect(page.getByRole("dialog")).toContainText("helm upgrade");
  await screenshot(page, "ai-agent-of-a-cluster-upgrade-1280");
});

test.describe("a small or an empty fleet, and one that could not be read", () => {
  test("three agents: three rows, nothing to look after", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openList(page, "fleet=small");
    await expect(rows(page)).toHaveCount(3);
    await expect(choice(page, "paused")).toHaveCount(0);
    await screenshot(page, "3-1280");

    await choice(page, "needs-attention").click();
    await expect(page.getByTestId("fleet-all-clear")).toContainText(
      "Nothing needs attention",
    );
    await choice(page, "update-available").click();
    await expect(page.getByTestId("fleet-all-up-to-date")).toContainText(
      "Everything is up to date",
    );
  });

  test("none yet: what goes here and how to start", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openFleet(page, "fleet=empty");
    await expect(page.getByTestId("fleet-empty-state")).toBeVisible();
    await expect(
      page.getByRole("button", { name: "Connect Data Sources" }),
    ).toHaveCount(1);
    await screenshot(page, "empty-1280");
  });

  test("hosts that could not be read are named, and the rest is there", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openList(page, "fail=hosts");
    await expect(page.getByTestId("fleet-load-error")).toContainText(
      "Could not be loaded, so they are missing here: Hosts.",
    );
    // 300 less the 202 hosts.
    await expect(choice(page, "all")).toHaveText("All98");
    await screenshot(page, "hosts-failed-1280");
  });

  test("nothing could be read: said so, never that there is nothing", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openFleet(page, "fail=all");
    // Why, and not the two dozen kinds that are missing.
    await expect(page.getByTestId("fleet-table-load-error")).toContainText(
      "The server ran into a problem",
    );
    await expect(page.getByTestId("fleet-console")).not.toContainText(
      "missing here",
    );
    await expect(page.getByTestId("fleet-empty-state")).toHaveCount(0);
    await screenshot(page, "all-failed-1280");
  });
});

test.describe("on a phone", () => {
  test.use({ viewport: { width: 390, height: 844 }, hasTouch: true });

  test("300 agents as cards, the first of them with why, since when and what to do", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openList(page);
    await expect(choice(page, "all")).toHaveText("All300");
    await expectNoSidewaysScroll(page);

    const failed: Locator = rowOf(page, "Microsoft Entra ID");
    await expect(failed).toContainText("Security Event Connection");
    await expect(failed).toContainText("Error");
    await expect(failed).toContainText(/9\s+hours\s+ago/);
    await expect(
      failed.getByRole("button", { name: "Troubleshoot" }),
    ).toBeVisible();

    // The longest name there is stays inside its card.
    const long: Locator = rowOf(page, "payments-reconciliation-worker");
    const card: { x: number; width: number } | null = await long.boundingBox();
    expect(card).not.toBeNull();
    expect(card!.x + card!.width).toBeLessThanOrEqual(390);

    await screenshot(page, "300-390");
    await long.scrollIntoViewIfNeeded();
    await screenshot(page, "300-390-cards");
    await page.getByTestId("pagination-summary").scrollIntoViewIfNeeded();
    await screenshot(page, "300-390-pages");
  });

  test("the filters and the dialog fit, dark too", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openList(page, "theme=dark&show=needs-attention");
    await expectNoSidewaysScroll(page);
    await screenshot(page, "attention-390-dark");
    await rowOf(page, "Microsoft Entra ID")
      .getByRole("button", { name: "Troubleshoot" })
      .click();
    await expect(page.getByRole("dialog")).toBeVisible();
    await expectNoSidewaysScroll(page);
    await screenshot(page, "troubleshoot-390-dark");
  });
});

test("reads well in dark mode, and with a screen reader", async ({
  page,
}: {
  page: Page;
}) => {
  await openList(page, "theme=dark");
  await expectNoAxeViolations(page, {
    include: ['[data-testid="fleet-console"]'],
  });
  await screenshot(page, "300-1280-dark");
});

for (const { width, height } of [
  { width: 1024, height: 768 },
  { width: 768, height: 1024 },
]) {
  test(`fits a window ${width} pixels wide`, async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: width, height: height });
    await openList(page);
    await expectNoSidewaysScroll(page);
    await screenshot(page, `300-${width}`);
  });
}

test.describe("in another language", () => {
  for (const language of ["de", "fa"]) {
    for (const width of [1280, 390]) {
      test(`${language}, ${width} pixels wide`, async ({
        page,
      }: {
        page: Page;
      }) => {
        await page.setViewportSize({ width: width, height: 900 });
        await openList(page, `lang=${language}`);

        for (const words of [
          "Agents, Probes & Connections",
          "Needs Attention",
          "Update Available",
          "Troubleshoot",
        ]) {
          await expect(page.getByTestId("fleet-console")).toContainText(
            dashboardWord(language, words),
          );
        }
        // An error in English is cut at its end, on a Persian page as well.
        expect(
          await page
            .locator('[data-testid^="fleet-status-detail-"]')
            .first()
            .evaluate((said: Element): string => {
              return window.getComputedStyle(said).direction;
            }),
        ).toBe("ltr");
        // Its type is found by the word the reader sees.
        await searchFor(page, dashboardWord(language, "Custom Probe"));
        await expect(rows(page)).toHaveCount(6);
        await searchFor(page, "");
        await expect(rows(page)).toHaveCount(ROWS_PER_PAGE);

        await expectNoSidewaysScroll(page);
        await screenshot(page, `300-${width}-${language}`);
      });
    }
  }
});

describePageLanguages({
  languages: ["de", "fa"],
  address: (language: string): string => {
    return language === "en" ? FLEET_PATH : `${FLEET_PATH}?lang=${language}`;
  },
});
