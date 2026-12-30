import {
  BrowserContext,
  expect,
  Locator,
  Page,
  Route as PlaywrightRoute,
  test,
} from "@playwright/test";
import { readFileSync } from "fs";
import fs from "fs/promises";
import path from "path";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { boxesInOneFrame } from "../SuiteHelpers/Frames";

/*
 * "WHEN THIS GOES DOWN" ON THE REAL MONITOR OVERVIEW (#6810).
 *
 * The side card says what happens when the monitor fails and who is told,
 * names each break in the chain with a link to the page that fixes it, and
 * opens the chain link by link. The fixture answers GET /who-is-told/
 * monitor/:id as the resolver does
 * (?whoIsTold=pages|nobody|no-policy|hidden|rules|gaps), its breaks worked
 * out by the same pure helper. Checked at 1440 and 390, in the dark theme, and in
 * German and Persian; screenshots go to output/playwright/monitor-overview-ui.
 *
 * Why the policy pages somebody, and which of its targets reach nobody,
 * come as codes worded in the reader's language (#7217, #7261); each
 * target that reaches nobody is a row of the policy's list with its
 * warning where the people's icons are.
 *
 * The chain says the title the incident opens with and the owner rules
 * that add the owners it emails (#7076), and every status page that shows
 * the monitor, one that shows it through a monitor group among them
 * (#7077). An owner rule or status page the reader may not see keeps its
 * place without its name.
 *
 * The chain is laid out by the card's own width: in the side column (from
 * 1280) and on a phone each row's name is over its value, across the page
 * beside it. A failed read says so, with Try again; the On-call policy
 * row's name is a defined term, in capitals as every name is, and its
 * definition reads in its own type.
 */

const PORT: string = process.env["MONITOR_OVERVIEW_FIXTURE_PORT"] || "4223";
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const MONITOR_ID: string = "70000000-0000-4000-8000-000000000001";
const NOW: Date = new Date("2026-09-21T12:00:00.000Z");
const DASHBOARD: string = `/dashboard/${PROJECT_ID}`;

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/monitor-overview-ui",
);

const pageErrors: Map<Page, Array<string>> = new Map();
const abortedRequests: Map<Page, Array<string>> = new Map();

test.use({ deviceScaleFactor: 2 });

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

/*
 * #7307: the words of a failed read, and the Dashboard's German and Persian
 * for them, as the fixture draws them.
 */
const WHO_IS_TOLD_ERROR: string = "Couldn't work out who is told. {{error}}";
const SERVER_DOWN_MESSAGE: string =
  "Error connecting to server. Please try again in few minutes.";
const SERVER_DOWN_WHY: string = "The OneUptime server did not answer.";
const SERVER_DOWN_NEXT: string =
  "It may be starting or restarting. Try again in a few minutes.";
const SERVER_WHY: string =
  "The server ran into a problem it could not explain.";
const SERVER_NEXT_WITH_REFERENCE: string =
  "Try again. If it keeps failing, give this reference to whoever runs your OneUptime server:";
// Where the server's master admin looks (#7539).
const ADMIN_WHERE_TO_LOOK_WITH_REFERENCE: string =
  "To see what failed, run npm run doctor -- --logs in the server's oneuptime folder and look for this reference.";
// The command it draws, with the failure's reference filled in (#12824).
const LOGS_COMMAND: string = "npm run doctor -- --logs --reference 1f0c9a2b";

function localeOf(language: "de" | "fa"): Record<string, string> {
  return JSON.parse(
    readFileSync(
      path.resolve(
        __dirname,
        `../../App/FeatureSet/Dashboard/src/Locales/${language}.json`,
      ),
      "utf8",
    ),
  ) as Record<string, string>;
}

// Unicode's isolate marks, which set a sentence's values apart.
const ISOLATE_MARKS: RegExp = new RegExp(
  `[${String.fromCharCode(0x2066)}-${String.fromCharCode(0x2069)}]`,
  "g",
);

// What a reader reads: the text without its isolate marks, spaces as one.
async function readText(locator: Locator): Promise<string> {
  return ((await locator.textContent()) || "")
    .replace(ISOLATE_MARKS, "")
    .replace(/\s+/g, " ")
    .trim();
}

// The same, with its lines as the page lays them out, each set off by a space.
async function readLines(locator: Locator): Promise<string> {
  return (await locator.innerText())
    .replace(ISOLATE_MARKS, "")
    .replace(/\s+/g, " ")
    .trim();
}

async function open(
  page: Page,
  options: {
    whoIsTold?:
      | "nobody"
      | "no-policy"
      | "hidden"
      | "rules"
      | "gaps"
      | "own-rules";
    theme?: "dark";
    lang?: "de" | "fa";
    width?: number;
    fail?: "who-is-told" | "who-is-told-reference" | "who-is-told-recheck";
    // The reader is also the server's master admin (#7539).
    isServerAdmin?: boolean;
    // The monitor's last fire drill (#9386): none by default.
    fireDrill?: "last";
  } = {},
): Promise<Locator> {
  const width: number = options.width || 1440;
  await page.setViewportSize({ width, height: width === 390 ? 844 : 1000 });
  await page.clock.setFixedTime(NOW);
  const query: URLSearchParams = new URLSearchParams({ type: "api" });
  if (options.isServerAdmin) {
    query.set("admin", "1");
  }
  if (options.fireDrill) {
    query.set("fireDrill", options.fireDrill);
  }
  if (options.whoIsTold) {
    query.set("whoIsTold", options.whoIsTold);
  }
  if (options.theme) {
    query.set("theme", options.theme);
  }
  if (options.lang) {
    query.set("lang", options.lang);
  }
  if (options.fail) {
    query.set("fail", options.fail);
  }
  await page.goto(`${DASHBOARD}/monitors/${MONITOR_ID}?${query}`);
  // The first load parses a large bundle.
  await expect(page.getByTestId("synthetic-banner")).toBeVisible({
    timeout: 60000,
  });
  const card: Locator = page.getByTestId("monitor-who-is-told-card");
  await expect(card).toBeVisible({ timeout: 30000 });
  await expect(card.getByTestId("who-is-told-loading")).toHaveCount(0, {
    timeout: 30000,
  });
  return card;
}

async function shoot(locator: Locator, name: string): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await locator.scrollIntoViewIfNeeded();
  await locator.screenshot({
    path: path.join(SCREENSHOTS, `when-this-goes-down-${name}.png`),
  });
}

/*
 * Every row of the open chain draws its name inside its own column, clear
 * of the row's value: a name wider than the column (German's
 * "Eigentümerregeln", "Bereitschaftsrichtlinie") gives way rather than run
 * over what the row says. Returns the names that do not, with how.
 */
async function getRowNamesOverValues(card: Locator): Promise<Array<string>> {
  return await card.evaluate((element: Element): Array<string> => {
    const problems: Array<string> = [];
    const rows: Array<Element> = Array.from(
      element.querySelectorAll('[data-testid="who-is-told-event"] > div'),
    );

    for (const row of rows) {
      const label: Element | undefined = row.children[0];
      const value: Element | undefined = row.children[1];

      if (!label || !value) {
        continue;
      }

      const labelBox: DOMRect = label.getBoundingClientRect();
      const valueBox: DOMRect = value.getBoundingClientRect();
      const range: Range = document.createRange();
      range.selectNodeContents(label);

      for (const text of Array.from(range.getClientRects())) {
        if (text.width === 0) {
          continue;
        }

        const name: string = (label.textContent || "").trim();

        if (text.left < labelBox.left - 1 || text.right > labelBox.right + 1) {
          problems.push(`${name}: wider than its column`);
          break;
        }

        if (
          text.left < valueBox.right &&
          text.right > valueBox.left &&
          text.top < valueBox.bottom &&
          text.bottom > valueBox.top
        ) {
          problems.push(`${name}: over the row's value`);
          break;
        }
      }
    }

    return problems;
  });
}

/*
 * How each row of the open chain is laid out - its name "over" its value or
 * "beside" it - and the rows whose value runs out of its criteria's box;
 * and each line of a policy's list - a person, or a target that reaches
 * nobody - whose icon is not beside its words, or not at the line's start
 * (the right on a right-to-left page).
 */
async function getChainLayout(card: Locator): Promise<{
  rows: Array<string>;
  outOfTheirBox: Array<string>;
  iconsNotBesideTheName: Array<string>;
  iconsNotAtTheStart: Array<string>;
}> {
  return await card.evaluate(
    (
      element: Element,
    ): {
      rows: Array<string>;
      outOfTheirBox: Array<string>;
      iconsNotBesideTheName: Array<string>;
      iconsNotAtTheStart: Array<string>;
    } => {
      const rows: Array<string> = [];
      const outOfTheirBox: Array<string> = [];
      const iconsNotBesideTheName: Array<string> = [];
      const iconsNotAtTheStart: Array<string> = [];

      for (const row of Array.from(
        element.querySelectorAll(
          '[data-testid="who-is-told-criteria"] > div:not([data-testid]), [data-testid="who-is-told-event"] > div',
        ),
      )) {
        const label: Element | undefined = row.children[0];
        const value: Element | undefined = row.children[1];
        const criteria: Element | null = row.closest(
          '[data-testid="who-is-told-criteria"]',
        );

        if (!label || !value || !criteria) {
          continue;
        }

        const name: string = (label.textContent || "").trim();
        const labelBox: DOMRect = label.getBoundingClientRect();
        const valueBox: DOMRect = value.getBoundingClientRect();
        const criteriaBox: DOMRect = criteria.getBoundingClientRect();

        if (labelBox.bottom <= valueBox.top + 1) {
          rows.push("over");
        } else if (
          Math.abs(labelBox.top - valueBox.top) <= 2 &&
          (labelBox.right <= valueBox.left + 1 ||
            labelBox.left >= valueBox.right - 1)
        ) {
          rows.push("beside");
        } else {
          rows.push(`${name}: neither over nor beside its value`);
        }

        if (
          valueBox.left < criteriaBox.left - 1 ||
          valueBox.right > criteriaBox.right + 1 ||
          value.scrollWidth > value.clientWidth + 1
        ) {
          outOfTheirBox.push(name);
        }
      }

      for (const line of Array.from(
        element.querySelectorAll(
          '[data-testid="who-is-told-person"], [data-testid="who-is-told-not-paged-row"]',
        ),
      )) {
        const icon: Element | undefined = line.children[0];
        const words: Element | undefined = line.children[1];

        if (!icon || !words) {
          iconsNotBesideTheName.push(`${line.textContent}: no icon column`);
          continue;
        }

        const iconBox: DOMRect = icon.getBoundingClientRect();
        const wordsBox: DOMRect = words.getBoundingClientRect();
        const isBeside: boolean =
          iconBox.right <= wordsBox.left + 1 ||
          iconBox.left >= wordsBox.right - 1;

        // Beside the words, on their first line.
        if (!isBeside || Math.abs(iconBox.top - wordsBox.top) > 6) {
          iconsNotBesideTheName.push(line.textContent || "");
        }

        // Where the line starts: the left, or the right read from the right.
        const isAtTheStart: boolean =
          getComputedStyle(line).direction === "rtl"
            ? iconBox.left >= wordsBox.right - 1
            : iconBox.right <= wordsBox.left + 1;

        if (!isAtTheStart) {
          iconsNotAtTheStart.push(line.textContent || "");
        }
      }

      return { rows, outOfTheirBox, iconsNotBesideTheName, iconsNotAtTheStart };
    },
  );
}

test.describe("When this goes down", () => {
  test("says what happens and who is paged, and opens the chain link by link", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page);

    // The role named as the role picker draws it (#8520).
    await expect(card.getByTestId("who-is-told-summary")).toHaveText(
      "OneUptime marks it Offline and opens an incident (Critical). It emails the Project Owners (Ana Lopez). It pages Ana Lopez and Ben Ito through Primary On-Call.",
    );
    await expect(card.getByTestId("who-is-told-no-breaks")).toBeVisible();
    await shoot(card, "1440");

    const toggle: Locator = card.getByTestId("who-is-told-chain-toggle");
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "true");

    const chain: Locator = card.getByTestId("who-is-told-chain");
    await expect(chain.getByTestId("who-is-told-criteria")).toHaveCount(2);
    await expect(chain).toContainText("When Offline matches");
    await expect(chain).toContainText("Every incident");
    // The title the incident opens with, under what opens.
    await expect(chain.getByTestId("who-is-told-title")).toHaveText(
      "Checkout API is offline",
    );
    await expect(chain.getByTestId("who-is-told-status-pages")).toContainText(
      "Public Status",
    );
    // No owner rule adds anyone: the row is not drawn.
    await expect(chain.getByTestId("who-is-told-owner-rules")).toHaveCount(0);
    await expect(chain.getByTestId("who-is-told-person")).toHaveCount(2);
    await expect(
      chain.getByRole("link", { name: "Primary On-Call" }),
    ).toHaveAttribute(
      "href",
      new RegExp(
        `/on-call-duty/policies/5f000000-0000-4000-8000-0000000000a1$`,
      ),
    );
    await shoot(card, "1440-chain");
  });

  test("names the break when nobody is paged, with Set Up Paging", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page, { whoIsTold: "nobody" });

    await expect(card.getByTestId("who-is-told-summary")).toContainText(
      "Nobody is paged.",
    );

    const brk: Locator = card.getByTestId("who-is-told-break");
    await expect(brk).toHaveCount(1);
    await expect(brk).toContainText(
      "Nobody is paged: no on-call rule matches incidents from this monitor.",
    );
    await expect(
      brk.getByRole("link", { name: "Set Up Paging" }),
    ).toHaveAttribute("href", /\/incidents\/settings\/on-call-rules/);
    await shoot(card, "nobody-1440");
  });

  // #7369: with no on-call policy yet, a rule would have nothing to page.
  test("a project with no on-call policy yet: Set Up Paging opens the on-call guided setup", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page, { whoIsTold: "no-policy" });

    const brk: Locator = card.getByTestId("who-is-told-break");
    await expect(brk).toHaveCount(1);
    await expect(brk).toContainText(
      "Nobody is paged: this project has no on-call policy yet.",
    );
    await expect(
      brk.getByRole("link", { name: "Set Up Paging" }),
    ).toHaveAttribute("href", /\/on-call-duty\/setup$/);
    await shoot(card, "no-policy-1440");

    const phone: Locator = await open(page, {
      whoIsTold: "no-policy",
      lang: "de",
      width: 390,
    });
    await expect(phone.getByTestId("who-is-told-break")).not.toContainText(
      "no on-call policy yet",
    );
    await expectNoSidewaysScroll(page);
    await shoot(phone, "no-policy-390-de");
  });

  // #7528: the fallback's line lists what it picks, and says so.
  test("somebody the fallback pages says so after the channels it picks", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page);

    await card.getByTestId("who-is-told-chain-toggle").click();
    await expect(card.getByTestId("who-is-told-fallback")).toHaveCount(1);
    await expect(card.getByTestId("who-is-told-fallback")).toHaveText(
      "Picked by the fallback: no on-call rule of theirs can page them for this severity",
    );
    await shoot(card, "fallback-1440");
  });

  test("a reader who may not see the policy learns paging is set up, and nothing of who", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page, { whoIsTold: "hidden" });

    await expect(card.getByTestId("who-is-told-summary")).toContainText(
      "It pages the people on call through an on-call policy you can't see.",
    );
    await card.getByTestId("who-is-told-chain-toggle").click();
    await expect(card.getByTestId("who-is-told-hidden-policy")).toBeVisible();
    await expect(card.getByTestId("who-is-told-person")).toHaveCount(0);
    await expect(card).not.toContainText("Ana Lopez and Ben Ito");
  });

  test("names the owners an owner rule adds, the title it opens with, and a page that shows it through a group", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page, { whoIsTold: "rules" });

    await expect(card.getByTestId("who-is-told-summary")).toHaveText(
      "OneUptime marks it Offline and opens an incident (Critical). It emails the owners added by owner rules (Ben Ito and Checkout SRE). It pages Ana Lopez and Ben Ito through Primary On-Call.",
    );
    await card.getByTestId("who-is-told-chain-toggle").click();

    const chain: Locator = card.getByTestId("who-is-told-chain");
    await expect(chain.getByTestId("who-is-told-title")).toHaveText(
      "Checkout API is offline",
    );
    const ownerRules: Locator = chain.getByTestId("who-is-told-owner-rules");
    await expect(ownerRules).toContainText("Owner Rules");
    await expect(ownerRules).toContainText("Checkout monitors");
    await expect(chain).toContainText("Ben Ito, Checkout SRE");
    // The page that lists the monitor, and the one that lists its group.
    await expect(chain.getByTestId("who-is-told-status-pages")).toContainText(
      "Public Status, Payments Status",
    );
    expect(await getRowNamesOverValues(card)).toEqual([]);
    await shoot(card, "rules-1440-chain");
  });

  test("an owner rule or a status page the reader may not see keeps its place, without its name", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page, { whoIsTold: "hidden" });

    // Who it emails is what the incident will say, whoever reads it.
    await expect(card.getByTestId("who-is-told-summary")).toContainText(
      "It emails the owners added by owner rules (Ben Ito and Checkout SRE).",
    );
    await card.getByTestId("who-is-told-chain-toggle").click();

    const chain: Locator = card.getByTestId("who-is-told-chain");
    await expect(chain.getByTestId("who-is-told-owner-rules")).toContainText(
      "A rule you can't see",
    );
    await expect(chain.getByTestId("who-is-told-status-pages")).toContainText(
      "Public Status, A status page you can't see",
    );
    await expect(card).not.toContainText("Checkout monitors");
    await expect(card).not.toContainText("Payments Status");
    await shoot(card, "hidden-1440-chain");
  });

  test("fits a phone, with the chain open, without sideways scroll", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page, { whoIsTold: "nobody", width: 390 });

    await card.getByTestId("who-is-told-chain-toggle").click();
    await expect(card.getByTestId("who-is-told-chain")).toBeVisible();
    await expectNoSidewaysScroll(page, { message: "390 wide, chain open" });
    await shoot(card, "nobody-390-chain");
  });

  test("reads in the dark theme, in German and in Persian", async ({
    page,
  }: {
    page: Page;
  }) => {
    let card: Locator = await open(page, {
      whoIsTold: "nobody",
      theme: "dark",
    });
    await shoot(card, "nobody-dark");

    card = await open(page, { whoIsTold: "nobody", lang: "de" });
    await expect(card.getByTestId("who-is-told-summary")).toContainText(
      "OneUptime setzt den Status auf Offline und öffnet einen Vorfall (Critical).",
    );
    await expect(card.getByTestId("who-is-told-break")).toContainText(
      "Niemand wird alarmiert: Keine Bereitschaftsregel passt zu Vorfällen dieser Überwachung.",
    );
    await shoot(card, "nobody-de");

    card = await open(page, { whoIsTold: "nobody", lang: "fa", width: 390 });
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    await expect(card.getByTestId("who-is-told-break")).toContainText(
      "کسی فراخوانده نمی‌شود",
    );
    await expectNoSidewaysScroll(page, { message: "Persian, 390 wide" });
    await shoot(card, "nobody-fa-390");
  });

  test("says the owner rules and the status pages in German and in Persian", async ({
    page,
  }: {
    page: Page;
  }) => {
    let card: Locator = await open(page, { whoIsTold: "rules", lang: "de" });
    await expect(card.getByTestId("who-is-told-summary")).toContainText(
      "Die von den Eigentümerregeln hinzugefügten Eigentümer werden per E-Mail benachrichtigt (Ben Ito und Checkout SRE).",
    );
    // One person or several, the verb agrees: OneUptime is what alerts them.
    await expect(card.getByTestId("who-is-told-summary")).toContainText(
      "OneUptime alarmiert Ana Lopez und Ben Ito über Primary On-Call.",
    );
    await card.getByTestId("who-is-told-chain-toggle").click();
    await expect(card.getByTestId("who-is-told-owner-rules")).toContainText(
      "Eigentümerregeln",
    );
    await expect(card.getByTestId("who-is-told-status-pages")).toContainText(
      "Public Status, Payments Status",
    );
    // "Eigentümerregeln" and "Bereitschaftsrichtlinie" give way in their column.
    expect(await getRowNamesOverValues(card)).toEqual([]);
    await shoot(card, "rules-de-chain");

    // Right to left, each name in its column and its value beside it.
    card = await open(page, { whoIsTold: "rules", lang: "fa" });
    await card.getByTestId("who-is-told-chain-toggle").click();
    await expect(card.getByTestId("who-is-told-owner-rules")).toContainText(
      "Checkout monitors",
    );
    expect(await getRowNamesOverValues(card)).toEqual([]);

    card = await open(page, { whoIsTold: "hidden", lang: "fa", width: 390 });
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    await expect(card.getByTestId("who-is-told-summary")).toContainText(
      "به مالکانی که قواعد مالکیت اضافه می‌کنند ایمیل می‌زند",
    );
    await card.getByTestId("who-is-told-chain-toggle").click();
    await expect(card.getByTestId("who-is-told-owner-rules")).toContainText(
      "قاعده‌ای که نمی‌توانید ببینید",
    );
    await expect(card.getByTestId("who-is-told-status-pages")).toContainText(
      "صفحه وضعیتی که نمی‌توانید ببینید",
    );
    // An English title keeps its own direction in a Persian page.
    const title: Locator = card.getByTestId("who-is-told-title");
    await expect(title).toHaveText("Checkout API is offline");
    await expect(title).toHaveAttribute("dir", "ltr");
    await expectNoSidewaysScroll(page, {
      message: "Persian, 390 wide, chain open",
    });
    await shoot(card, "hidden-fa-390-chain");
  });

  test("lays the chain out by the card's own width: over in the side column and on a phone, beside across the page", async ({
    page,
  }: {
    page: Page;
  }) => {
    // From 1280 the card is in the side column, a third of the page.
    let card: Locator = await open(page, { whoIsTold: "rules" });
    await card.getByTestId("who-is-told-chain-toggle").click();

    let layout: Awaited<ReturnType<typeof getChainLayout>> =
      await getChainLayout(card);
    expect(layout.rows.length).toBeGreaterThan(6);
    expect(
      layout.rows.filter((row: string): boolean => {
        return row !== "over";
      }),
    ).toEqual([]);
    expect(layout.outOfTheirBox).toEqual([]);
    expect(layout.iconsNotBesideTheName).toEqual([]);
    await expectNoSidewaysScroll(page, { message: "1440 wide, chain open" });

    // Below 1280 the card is as wide as the page.
    card = await open(page, { whoIsTold: "rules", width: 1024 });
    await card.getByTestId("who-is-told-chain-toggle").click();

    layout = await getChainLayout(card);
    expect(
      layout.rows.filter((row: string): boolean => {
        return row !== "beside";
      }),
    ).toEqual([]);
    expect(layout.outOfTheirBox).toEqual([]);
    expect(layout.iconsNotBesideTheName).toEqual([]);
    expect(await getRowNamesOverValues(card)).toEqual([]);
    await shoot(card, "rules-1024-chain");

    card = await open(page, { whoIsTold: "rules", width: 390 });
    await card.getByTestId("who-is-told-chain-toggle").click();

    layout = await getChainLayout(card);
    expect(
      layout.rows.filter((row: string): boolean => {
        return row !== "over";
      }),
    ).toEqual([]);
    expect(layout.outOfTheirBox).toEqual([]);
    expect(layout.iconsNotBesideTheName).toEqual([]);
    await expectNoSidewaysScroll(page, { message: "390 wide, chain open" });
    await shoot(card, "rules-390-chain");
  });

  /*
   * Why a policy pages somebody and which of its targets reach nobody
   * (#7217, #7261) come as codes, worded in the reader's language; each
   * target that reaches nobody is a row of the policy's list, its warning
   * where the people's icons are - on a Persian page at the right, where
   * the line starts.
   */
  test("says why each is paged and who is not in the reader's words, each target that reaches nobody beside its warning", async ({
    page,
  }: {
    page: Page;
  }) => {
    let card: Locator = await open(page, { whoIsTold: "gaps" });
    await card.getByTestId("who-is-told-chain-toggle").click();
    await expect(card.getByTestId("who-is-told-reached-through")).toHaveText([
      "Schedule Weekly Rotation (next in rotation)",
    ]);
    await expect(card.getByTestId("who-is-told-not-paged")).toHaveText([
      "Team Night Shift has no members.",
      "Nobody is on call in schedule Holiday Cover now.",
    ]);
    // Rows of the policy's list, after its people.
    await expect(
      card.locator(
        '[data-testid="who-is-told-policy"] ul > li[data-testid="who-is-told-not-paged-row"]',
      ),
    ).toHaveCount(2);
    await expect(
      card.locator('[data-testid="who-is-told-policy"] ul > li').last(),
    ).toHaveAttribute("data-testid", "who-is-told-not-paged-row");

    let layout: Awaited<ReturnType<typeof getChainLayout>> =
      await getChainLayout(card);
    expect(layout.iconsNotBesideTheName).toEqual([]);
    expect(layout.iconsNotAtTheStart).toEqual([]);
    await shoot(card, "gaps-1440-chain");

    card = await open(page, { whoIsTold: "gaps", lang: "de" });
    await card.getByTestId("who-is-told-chain-toggle").click();
    await expect(card.getByTestId("who-is-told-reached-through")).toHaveText([
      "Bereitschaftsplan Weekly Rotation (nächste in der Rotation)",
    ]);
    await expect(card.getByTestId("who-is-told-not-paged")).toHaveText([
      "Team Night Shift hat keine Mitglieder.",
      "Im Bereitschaftsplan Holiday Cover hat gerade niemand Bereitschaft.",
    ]);
    await shoot(card, "gaps-de-chain");

    card = await open(page, { whoIsTold: "gaps", lang: "fa", width: 390 });
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    await card.getByTestId("who-is-told-chain-toggle").click();

    const notPaged: Locator = card.getByTestId("who-is-told-not-paged");
    await expect(notPaged).toHaveCount(2);
    await expect(card.getByTestId("who-is-told-not-paged-row")).toHaveCount(2);
    await expect(notPaged.nth(0)).toContainText("Night Shift");
    await expect(notPaged.nth(0)).toContainText("عضوی ندارد");
    await expect(notPaged.nth(1)).toContainText("Holiday Cover");
    await expect(notPaged.nth(1)).toContainText("آنکال نیست");

    // Persian sentences, read the page's way: no direction of their own.
    for (const line of await notPaged.all()) {
      await expect(line).not.toHaveAttribute("dir");
    }

    await expect(card).not.toContainText("has no members");
    await expect(card).not.toContainText("next in rotation");

    layout = await getChainLayout(card);
    expect(layout.iconsNotBesideTheName).toEqual([]);
    expect(layout.iconsNotAtTheStart).toEqual([]);
    expect(layout.outOfTheirBox).toEqual([]);
    await expectNoSidewaysScroll(page, {
      message: "Persian, 390 wide, chain open with its gaps",
    });
    await shoot(card, "gaps-fa-390-chain");
  });

  /*
   * A gateway's 502 is API.getFriendlyMessage's SERVER_DOWN_MESSAGE, which
   * the card said as it came: in English on every page, German and Persian
   * too (#7307). It says why and what to do next now, in the card's own
   * sentence and the reader's language.
   */
  test("a failed read says so, and Try again reads it again", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page, { fail: "who-is-told" });

    await expect(card.getByTestId("who-is-told-error")).toHaveText(
      "Couldn't work out who is told. The OneUptime server did not answer. It may be starting or restarting. Try again in a few minutes.",
    );
    expect(await readText(card.getByTestId("who-is-told-error"))).not.toContain(
      SERVER_DOWN_MESSAGE,
    );
    await shoot(card, "error-1440");

    await card.getByRole("button", { name: "Try again" }).click();

    await expect(card.getByTestId("who-is-told-summary")).toContainText(
      "OneUptime marks it Offline and opens an incident (Critical).",
    );
    await expect(card.getByTestId("who-is-told-error")).toHaveCount(0);
    await expect(card.getByTestId("who-is-told-try-again")).toHaveCount(0);
  });

  test("a failed read reads wholly in German and in Persian, and Try again reads it again", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const language of ["de", "fa"] as const) {
      const words: Record<string, string> = localeOf(language);
      const card: Locator = await open(page, {
        fail: "who-is-told",
        lang: language,
        width: language === "fa" ? 390 : 1440,
      });
      const error: Locator = card.getByTestId("who-is-told-error");

      await expect(error).toBeVisible();

      const text: string = await readText(error);

      expect(text).toBe(
        words[WHO_IS_TOLD_ERROR]!.replace(
          "{{error}}",
          `${words[SERVER_DOWN_WHY]} ${words[SERVER_DOWN_NEXT]}`,
        ),
      );
      // None of it in English, the words it came as least of all.
      for (const english of [
        SERVER_DOWN_MESSAGE,
        "Couldn't work out who is told.",
        SERVER_DOWN_WHY,
        SERVER_DOWN_NEXT,
      ]) {
        expect(text).not.toContain(english);
      }

      if (language === "de") {
        expect(text).toContain("Der OneUptime-Server hat nicht geantwortet.");
      } else {
        // Persian's own script: the only Latin letters are OneUptime's name.
        await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
        expect(text.replace(/OneUptime/g, "").match(/[A-Za-z]+/g)).toBeNull();
        await expectNoSidewaysScroll(page, { message: "Persian, 390 wide" });
      }

      await shoot(card, `error-${language}`);

      await card.getByRole("button", { name: words["Try again"]! }).click();

      await expect(card.getByTestId("who-is-told-summary")).toBeVisible();
      await expect(card.getByTestId("who-is-told-error")).toHaveCount(0);
    }
  });

  /*
   * A failure the server could not explain names a reference to its log
   * lines: the card said it as English text, with no way to copy it. It is
   * code now, beside a copy button that copies it, in every language.
   */
  test("a server failure names its reference in code, with a copy button that copies it", async ({
    page,
    context,
  }: {
    page: Page;
    context: BrowserContext;
  }) => {
    await context.grantPermissions(["clipboard-read", "clipboard-write"]);

    let card: Locator = await open(page, { fail: "who-is-told-reference" });
    let error: Locator = card.getByTestId("who-is-told-error");

    await expect(error).toHaveText(
      "Couldn't work out who is told. The server ran into a problem it could not explain. Try again. If it keeps failing, give this reference to whoever runs your OneUptime server: 1f0c9a2b.",
    );

    let reference: Locator = error.getByTestId("error-reference");
    await expect(reference.locator("code")).toHaveText("1f0c9a2b");
    await expect(reference.locator("code")).toHaveAttribute("dir", "ltr");

    // The reference and its button keep to one line.
    const copy: Locator = reference.getByRole("button");
    await expect(copy).toHaveAccessibleName("Copy");
    const [codeBox, copyBox] = await boxesInOneFrame([
      reference.locator("code"),
      copy,
    ]);
    expect(codeBox).not.toBeNull();
    expect(copyBox).not.toBeNull();
    expect(
      Math.abs(
        codeBox!.y + codeBox!.height / 2 - (copyBox!.y + copyBox!.height / 2),
      ),
    ).toBeLessThan(6);
    expect(copyBox!.x).toBeGreaterThan(codeBox!.x);

    await copy.click();
    await expect(copy).toHaveAttribute("data-copy-state", "copied");
    expect(
      await page.evaluate(async (): Promise<string> => {
        return await navigator.clipboard.readText();
      }),
    ).toBe("1f0c9a2b");
    await shoot(card, "error-reference-1440");

    await card.getByRole("button", { name: "Try again" }).click();
    await expect(card.getByTestId("who-is-told-summary")).toContainText(
      "OneUptime marks it Offline and opens an incident (Critical).",
    );

    // In Persian on a phone: the sentence in its words, the reference in code.
    const words: Record<string, string> = localeOf("fa");
    card = await open(page, {
      fail: "who-is-told-reference",
      lang: "fa",
      width: 390,
    });
    error = card.getByTestId("who-is-told-error");
    await expect(error).toBeVisible();

    const text: string = await readText(error);
    expect(
      text.startsWith(words[WHO_IS_TOLD_ERROR]!.split("{{error}}")[0]!),
    ).toBe(true);
    expect(text).toContain(
      `${words[SERVER_WHY]} ${words[SERVER_NEXT_WITH_REFERENCE]} 1f0c9a2b.`,
    );
    expect(text).not.toContain("The server ran into a problem");
    expect(text).not.toContain("give this reference");

    reference = error.getByTestId("error-reference");
    await expect(reference.locator("code")).toHaveText("1f0c9a2b");
    await expect(reference.locator("code")).toHaveAttribute("dir", "ltr");
    await expect(reference.getByRole("button")).toHaveAccessibleName(
      words["Copy"]!,
    );
    await expectNoSidewaysScroll(page, { message: "Persian reference, 390" });
    await shoot(card, "error-reference-fa-390");
  });

  /*
   * #7539: the server's master admin is told where to look - "run npm run
   * doctor -- --logs in the server's oneuptime folder" - on the line after
   * the card's sentence. The command is drawn as one: code, left to right,
   * in a box that never breaks, with a copy button that copies it. Drawn as
   * words it broke as "npm run doctor -- --" / "logs" in a narrow card, and
   * its halves sat at opposite ends of two lines in Persian.
   */
  test("tells the server's master admin where to look: the doctor's command in one unbroken box, with a copy button that copies it", async ({
    page,
    context,
  }: {
    page: Page;
    context: BrowserContext;
  }) => {
    await context.grantPermissions(["clipboard-read", "clipboard-write"]);

    // The box and its button: one line, the button beside the command.
    const expectOneLine: (
      line: Locator,
      label: string,
    ) => Promise<void> = async (
      line: Locator,
      label: string,
    ): Promise<void> => {
      const box: Locator = line.getByTestId("error-where-to-look-command");
      const code: Locator = box.locator("code");

      await expect(code).toHaveText(LOGS_COMMAND);
      await expect(code).toHaveAttribute("dir", "ltr");

      const lines: number = await code.evaluate((element: Element): number => {
        const tops: Set<number> = new Set<number>();

        for (const rect of Array.from(element.getClientRects())) {
          if (rect.width > 0) {
            tops.add(Math.round(rect.top));
          }
        }

        return tops.size;
      });

      expect({ label, lines }).toEqual({ label, lines: 1 });

      const copy: Locator = box.getByRole("button");
      const [codeBox, copyBox] = await boxesInOneFrame([code, copy]);

      expect(codeBox).not.toBeNull();
      expect(copyBox).not.toBeNull();
      expect(
        Math.abs(
          codeBox!.y + codeBox!.height / 2 - (copyBox!.y + copyBox!.height / 2),
        ),
      ).toBeLessThan(6);
    };

    let card: Locator = await open(page, {
      fail: "who-is-told-reference",
      isServerAdmin: true,
    });
    let line: Locator = card.getByTestId("error-where-to-look");

    await expect(line).toHaveText(
      "To see what failed, run npm run doctor -- --logs --reference 1f0c9a2b in the server's oneuptime folder and look for this reference. Open OneUptime Health",
    );
    await expectOneLine(line, "English, 1440");

    const copy: Locator = line
      .getByTestId("error-where-to-look-command")
      .getByRole("button");

    await expect(copy).toHaveAccessibleName("Copy");
    await copy.click();
    await expect(copy).toHaveAttribute("data-copy-state", "copied");
    expect(
      await page.evaluate(async (): Promise<string> => {
        return await navigator.clipboard.readText();
      }),
    ).toBe(LOGS_COMMAND);
    await shoot(card, "where-to-look-1440");

    // In Persian on a phone: the sentence in its words, the command one box.
    const words: Record<string, string> = localeOf("fa");

    card = await open(page, {
      fail: "who-is-told-reference",
      isServerAdmin: true,
      lang: "fa",
      width: 390,
    });
    line = card.getByTestId("error-where-to-look");

    await expect(line).toBeVisible();
    expect(await readText(line)).toContain(
      words[ADMIN_WHERE_TO_LOOK_WITH_REFERENCE]!.replace(
        "npm run doctor -- --logs",
        LOGS_COMMAND,
      ).replace(/\s+/g, " "),
    );
    await expectOneLine(line, "Persian, 390");
    await expect(
      line.getByTestId("error-where-to-look-command").getByRole("button"),
    ).toHaveAccessibleName(words["Copy"]!);
    await expectNoSidewaysScroll(page, {
      message: "Persian where to look, 390",
    });
    await shoot(card, "where-to-look-fa-390");
  });
});

/*
 * ITS LAST FIRE DRILL (#9386): once the card's answer is in, it reads the
 * monitor's last drill (GET /on-call-test-page/fire-drill/last/:id) and
 * ends with it - what it rehearsed, when and by whom, how many of its tests
 * were acknowledged, and each policy's test folded under Show details. A
 * monitor nobody has drilled draws nothing of one.
 */
async function fireDrillReads(page: Page): Promise<Array<string>> {
  return page.evaluate((): Array<string> => {
    const state: { apiRequests?: Array<{ url: string }> } | undefined = (
      window as unknown as {
        __monitorOverviewFixture?: { apiRequests?: Array<{ url: string }> };
      }
    ).__monitorOverviewFixture;

    return (state?.apiRequests || [])
      .map((request: { url: string }): string => {
        return new URL(request.url).pathname;
      })
      .filter((pathname: string): boolean => {
        return pathname.includes("/fire-drill/last/");
      });
  });
}

test.describe("When this goes down: its last fire drill", () => {
  test("a monitor nobody has drilled: the card asks, and draws no drill", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page);

    await expect
      .poll(async (): Promise<Array<string>> => {
        return fireDrillReads(page);
      })
      .toEqual([`/api/on-call-test-page/fire-drill/last/${MONITOR_ID}`]);
    await expect(card.getByTestId("last-fire-drill")).toHaveCount(0);
  });

  test("ends the card with the drill: what it rehearsed, when and by whom, and each policy's test under Show details", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page, { fireDrill: "last" });
    const drill: Locator = card.getByTestId("last-fire-drill");

    await expect(drill.getByRole("heading", { level: 4 })).toHaveText(
      "Last fire drill",
    );
    // At the card's end, below everything else on it, so nothing it says moves.
    expect(
      await card.evaluate((element: Element): string | null => {
        return element.lastElementChild?.getAttribute("data-testid") || null;
      }),
    ).toBe("last-fire-drill");

    await expect
      .poll(async (): Promise<string> => {
        return readText(drill.getByTestId("last-fire-drill-failure"));
      })
      .toBe("Offline · An incident (Critical)");
    expect(await readText(drill.getByTestId("last-fire-drill-started"))).toBe(
      "Started a day ago by Ben Ito",
    );
    expect(await readText(drill.getByTestId("last-fire-drill-outcome"))).toBe(
      "1 of 1 test acknowledged.",
    );

    // Each policy's test, folded until wanted.
    const toggle: Locator = drill.getByTestId("last-fire-drill-toggle");
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(drill.getByTestId("last-fire-drill-details")).toHaveCount(0);
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "true");

    const result: Locator = drill.getByTestId("last-fire-drill-result");
    await expect(result).toHaveCount(1);
    await expect(result).toHaveAttribute("data-status", "Acknowledged");
    await expect(result.getByTestId("last-fire-drill-policy")).toHaveText(
      "Primary On-Call",
    );
    await expect(result.getByTestId("pill-text")).toHaveText("It works");
    expect(
      await readText(result.getByTestId("last-fire-drill-acknowledged")),
    ).toBe("Ana Lopez acknowledged it by SMS after 42 seconds.");
    // It paged each policy's first level only: nothing says it walked them.
    await expect(drill.getByTestId("last-fire-drill-walked")).toHaveCount(0);

    await shoot(drill, "last-fire-drill");
  });
});

/*
 * A RECHECK THAT FAILS (#7308) keeps the answer: the summary and the open
 * chain stay, Checked keeps the last read that worked, and why checking
 * again failed is said under them - until a Recheck works.
 */
test.describe("When this goes down: a Recheck that fails", () => {
  test("keeps the summary and the open chain, says why under them, and a Recheck that works clears it", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page, { fail: "who-is-told-recheck" });

    await card.getByTestId("who-is-told-chain-toggle").click();
    await expect(card.getByTestId("who-is-told-chain")).toBeVisible();

    await card.getByTestId("who-is-told-recheck").click();

    const note: Locator = card.getByTestId("who-is-told-recheck-error");

    await expect(note).toBeVisible();
    expect(await readText(note)).toBe(
      "Couldn't check again. The OneUptime server did not answer. It may be starting or restarting. Try again in a few minutes.",
    );
    // What the reader was reading is still there.
    await expect(card.getByTestId("who-is-told-summary")).toContainText(
      "OneUptime marks it Offline and opens an incident (Critical).",
    );
    await expect(card.getByTestId("who-is-told-chain")).toBeVisible();
    await expect(card.getByTestId("who-is-told-error")).toHaveCount(0);
    await expect(card.getByTestId("who-is-told-recheck")).toBeEnabled();
    await shoot(card, "recheck-failed-1440");

    await card.getByTestId("who-is-told-recheck").click();

    await expect(note).toHaveCount(0);
    await expect(card.getByTestId("who-is-told-chain")).toBeVisible();
  });
});

/*
 * WHAT A RECORD'S OWN RULES MAKE OF IT (#7212, #7213, #7214, #7216,
 * #7572): an incident a privacy rule makes private - on no status page,
 * though the monitor is on one - whose labels a label rule adds and which
 * names two owners no Created email reaches; and an alert an alert
 * incident rule turns into an incident after 30 minutes, shown on a status
 * page through the monitor group Checkout.
 */
test.describe("When this goes down: a record's own rules", () => {
  test("says the private incident, its label rules, the owners not emailed, and the incident the alert becomes", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page, { whoIsTold: "own-rules" });

    // Not emailed: why, where they are named, and the fix.
    const notEmailed: Locator = card.getByTestId(
      "who-is-told-owner-not-emailed",
    );

    await expect(notEmailed).toHaveCount(2);
    // Each line as it is laid out: why, where they are named, and the fix.
    expect(await readLines(notEmailed.nth(0))).toBe(
      "Someone named as an owner isn't a member of this project, so isn't emailed. Named in the criteria. Open Criteria",
    );
    expect(await readLines(notEmailed.nth(1))).toBe(
      "Team Night Shift has nobody in it who is a member of this project, so nobody is emailed through it. Added by owner rule Checkout monitors. Open Team",
    );
    // The alert pages nobody itself, but its incident does: no break.
    await expect(card.getByTestId("who-is-told-no-breaks")).toBeVisible();

    await card.getByTestId("who-is-told-chain-toggle").click();
    const chain: Locator = card.getByTestId("who-is-told-chain");

    const privateRow: string = await readText(
      chain.getByTestId("who-is-told-private"),
    );

    expect(privateRow).toContain(
      "Privacy rule Payments are private makes it private.",
    );
    expect(privateRow).toContain(
      "Only its owners, Project Owners and Project Admins can see it.",
    );
    expect(
      await readText(chain.getByTestId("who-is-told-status-pages").first()),
    ).toContain("None: it's private");

    const labelRules: string = await readText(
      chain.getByTestId("who-is-told-label-rules"),
    );

    expect(labelRules).toContain("Tag checkout");
    expect(labelRules).toContain(
      "Their labels change which on-call rules page it.",
    );
    expect(
      await readText(chain.getByTestId("who-is-told-declares-sentence")),
    ).toBe(
      "If it's still open after 30 minutes, alert incident rule Lasting alerts declares an incident (Critical) from it.",
    );
    expect(
      await readText(
        chain
          .getByTestId("who-is-told-declares")
          .getByTestId("who-is-told-status-pages"),
      ),
    ).toContain("Payments Status (through Checkout)");
    await shoot(card, "own-rules-1440");
  });

  test("fits a phone, and reads in the dark theme", async ({
    page,
  }: {
    page: Page;
  }) => {
    const phone: Locator = await open(page, {
      whoIsTold: "own-rules",
      width: 390,
    });

    await phone.getByTestId("who-is-told-chain-toggle").click();
    await expect(phone.getByTestId("who-is-told-declares")).toBeVisible();
    await expectNoSidewaysScroll(page);
    await shoot(phone, "own-rules-390");

    const dark: Locator = await open(page, {
      whoIsTold: "own-rules",
      theme: "dark",
    });

    await dark.getByTestId("who-is-told-chain-toggle").click();
    await expect(dark.getByTestId("who-is-told-private")).toBeVisible();
    await shoot(dark, "own-rules-dark-1440");
  });

  test("reads in German and in Persian, nothing of it in English", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const language of ["de", "fa"] as const) {
      const words: Record<string, string> = localeOf(language);
      const card: Locator = await open(page, {
        whoIsTold: "own-rules",
        lang: language,
      });

      await card.getByTestId("who-is-told-chain-toggle").click();

      const text: string = await readText(card);

      for (const english of [
        "isn't a member of this project",
        "Named in the criteria.",
        "makes it private",
        "Their labels change which on-call rules page it.",
        "declares an incident",
        "(through Checkout)",
      ]) {
        expect(text, `${language}: ${english}`).not.toContain(english);
      }

      expect(text).toContain(
        words["Their labels change which on-call rules page it."]!,
      );
      expect(text).toContain(words["Named in the criteria."]!);
      await shoot(card, `own-rules-${language}-1440`);
    }
  });
});

/*
 * CREATE MONITOR'S CRITERIA (#7055): who the monitor the form holds would
 * tell, before it exists - the same card, read as a draft.
 */
test.describe("When this goes down on Create Monitor", () => {
  test("the Criteria step says who the new monitor tells", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1440, height: 1000 });
    await page.clock.setFixedTime(NOW);
    await page.goto(`${DASHBOARD}/monitors/create`);
    await expect(page.getByTestId("synthetic-banner")).toBeVisible({
      timeout: 60000,
    });

    await page.getByText("Website", { exact: true }).first().click();
    // Where it is, asked with the type (#7463), then the name.
    await page
      .getByTestId("monitor-address-input")
      .fill("https://storefront.acme-commerce.example");
    await page.getByPlaceholder("Monitor Name").fill("Storefront checkout");
    await page.getByRole("button", { name: "Next" }).click();

    const section: Locator = page.getByTestId("monitor-draft-who-is-told");

    await expect(section).toBeVisible({ timeout: 30000 });
    await expect(section.getByTestId("who-is-told-summary")).toContainText(
      "It pages Ana Lopez",
      { timeout: 30000 },
    );
    await expect(
      section.getByRole("heading", { name: "When this goes down" }),
    ).toBeVisible();
    await shoot(section, "create-monitor-1440");
  });
});

/*
 * The chain's row names are drawn in small capitals, "On-call policy" too,
 * which is a defined term - a button, whose text a browser draws as written.
 * Its definition opens inside the name, and reads in its own type: not in
 * capitals, nor spaced or weighted as the name is.
 */
test.describe("When this goes down's On-call policy definition", () => {
  /*
   * The product reads the glossary from its own host (DOCS_URL); the
   * fixture is served from another, and its page allows reads from itself
   * alone (connect-src 'self'): the browser sets that aside here, and the
   * route below answers the read.
   */
  test.use({ bypassCSP: true });

  test("the name is in capitals as every row's is; its definition is not", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.route(
      /\/docs\/glossary\/en\.json$/,
      async (route: PlaywrightRoute) => {
        await route.fulfill({
          status: 200,
          contentType: "application/json",
          headers: { "Access-Control-Allow-Origin": "*" },
          body: JSON.stringify({
            lang: "en",
            entries: [
              {
                id: "on-call-policy",
                term: "On-call policy",
                definition:
                  "Who is paged when an incident or alert needs a person, in what order, and how long each level has to answer.",
              },
            ],
          }),
        });
      },
    );

    const card: Locator = await open(page, { width: 1024 });
    await card.getByTestId("who-is-told-chain-toggle").click();

    const term: Locator = card.getByTestId("defined-term");
    await expect(term).toHaveText("On-call policy");
    expect(
      await term.evaluate((element: Element): string => {
        return getComputedStyle(element).textTransform;
      }),
    ).toBe("uppercase");

    // The criteria the term is in, in view: its picture is taken below.
    const criteria: Locator = card.getByTestId("who-is-told-criteria").nth(1);
    await criteria.scrollIntoViewIfNeeded();
    await term.hover();

    const definition: Locator = page.getByTestId("defined-term-definition");
    await expect(definition).toHaveText(
      "Who is paged when an incident or alert needs a person, in what order, and how long each level has to answer.",
    );

    const type: {
      textTransform: string;
      letterSpacing: string;
      weight: string;
    } = await page
      .getByTestId("defined-term-popover")
      .evaluate(
        (
          element: Element,
        ): { textTransform: string; letterSpacing: string; weight: string } => {
          const style: CSSStyleDeclaration = getComputedStyle(element);
          return {
            textTransform: style.textTransform,
            letterSpacing: style.letterSpacing,
            weight: style.fontWeight,
          };
        },
      );

    expect(type.textTransform).toBe("none");
    expect(["normal", "0px"]).toContain(type.letterSpacing);
    expect(type.weight).toBe("400");

    // The criteria with the definition over it, which reaches past the card.
    const boxes: Array<{
      x: number;
      y: number;
      width: number;
      height: number;
    }> = [];
    for (const box of [
      await criteria.boundingBox(),
      await page.getByTestId("defined-term-popover").boundingBox(),
    ]) {
      expect(box).not.toBeNull();
      boxes.push(box!);
    }
    const left: number = Math.max(
      0,
      Math.min(
        ...boxes.map((box: { x: number }): number => {
          return box.x;
        }),
      ) - 8,
    );
    const top: number = Math.max(
      0,
      Math.min(
        ...boxes.map((box: { y: number }): number => {
          return box.y;
        }),
      ) - 8,
    );
    const right: number = Math.max(
      ...boxes.map((box: { x: number; width: number }): number => {
        return box.x + box.width + 8;
      }),
    );
    const bottom: number = Math.max(
      ...boxes.map((box: { y: number; height: number }): number => {
        return box.y + box.height + 8;
      }),
    );
    await fs.mkdir(SCREENSHOTS, { recursive: true });
    await page.screenshot({
      path: path.join(
        SCREENSHOTS,
        "when-this-goes-down-on-call-policy-definition.png",
      ),
      clip: { x: left, y: top, width: right - left, height: bottom - top },
    });
  });
});
