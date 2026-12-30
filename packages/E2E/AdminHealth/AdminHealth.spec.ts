import { BrowserContext, expect, Locator, Page, test } from "@playwright/test";
import fs from "fs";
import path from "path";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";

/*
 * ADMIN > ONEUPTIME HEALTH, IN A BROWSER (#7048).
 *
 * The production landing page, against the fixture's in-page server
 * (AdminHealth/Fixture/Answers.js): "What needs attention" at its top - the
 * findings `npm run doctor` prints, worked out by the server's own rules,
 * under the verdict's band (#13559) - then, on the Community Edition, the
 * note about the Enterprise live overview and the tools every edition has.
 * What the component tests cannot show is pinned here, at a laptop's and a
 * phone's width, light and dark, in German and Persian, and never a page
 * that scrolls sideways:
 *
 *   - everything right in one line;
 *   - things to fix before things worth a look, each finding's title on a
 *     line of its own over what is wrong, How to fix opening its fix
 *     (#13560), where it is fixed a link away, and a long word (a
 *     migration's name) broken inside the card on a phone, not run out of
 *     it;
 *   - what the doctor in the cluster could not check, one by one, with why
 *     and How to fix, under what it found (#22232), a namespace with a long
 *     name broken inside its row on a phone, its English read from the left
 *     in Persian, and never "Everything looks right." beside it;
 *   - the doctor's command at the page's foot, one box with a copy button;
 *   - a read that failed: what failed in the band's headline, said once,
 *     the server's reference with its copy button at the start of the lines
 *     above it, where to look - the command on one line, in Persian on a
 *     phone too (#7539) - and the link to its log lines (#12827), no link
 *     to the page the reader is on, and Try again reading it again;
 *   - the Enterprise live overview as a short note, and the tools every
 *     edition has, the side menu's folded sections among them (#13562).
 *
 * Screenshots land in output/playwright/admin-health-ui/, for the people
 * who review the page.
 */

const LAPTOP: { width: number; height: number } = { width: 1280, height: 900 };
const PHONE: { width: number; height: number } = { width: 390, height: 844 };

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/admin-health-ui",
);

const ADMIN_LOCALES: string = path.resolve(
  __dirname,
  "../../App/FeatureSet/AdminDashboard/src/Locales",
);

// The reference the fixture's failed read names (Fixture/Answers.js).
const REFERENCE: string = "9c4e1a07";
// The logs command where-to-look draws, the reference filled in (#12824).
const LOGS_COMMAND: string = `npm run doctor -- --logs --reference ${REFERENCE}`;

// A where-to-look sentence as it is drawn: its command with the reference.
function withReference(sentence: string): string {
  return sentence.replace("npm run doctor -- --logs", LOGS_COMMAND);
}

/*
 * Where "Open the matching log lines" goes (#12827): Diagnostic Logs,
 * searching for the reference, at the fixture's HOST (Fixture/server.js).
 */
const LOG_LINES_ADDRESS: string = `https://oneuptime.acme-commerce.example/admin/health/logs?reference=${REFERENCE}`;

// Where the page tests its live updates from this browser (#12776): HOST's.
const LIVE_UPDATES_ADDRESS: string =
  "https://oneuptime.acme-commerce.example/realtime/socket";

// The card's words, in English: the keys of the Admin Dashboard's locales.
const WORDS: {
  title: string;
  allRight: string;
  loadFailed: string;
  setupFix: string;
  readTheGuide: string;
  emailNotSetUp: string;
  whereToLook: string;
  openLogLines: string;
  serverDown: string;
  howToFix: string;
  skipped: string;
  skippedNothingFound: string;
  diagnostics: string;
} = {
  title: "What needs attention",
  allRight: "Everything looks right.",
  loadFailed: "What needs attention could not be read.",
  setupFix: "Finish it on the Server Setup page.",
  readTheGuide: "Read the guide",
  emailNotSetUp:
    "Not set up yet: OneUptime cannot send invitations, password resets or alerts by email.",
  whereToLook:
    "To see what failed, run npm run doctor -- --logs in the server's oneuptime folder and look for this reference.",
  openLogLines: "Open the matching log lines",
  serverDown: "The OneUptime server did not answer.",
  // A finding's fold, where its fix, its guide and its links are (#13560).
  howToFix: "How to fix",
  // How many checks the doctor left out, over them (#22232).
  skipped: "{{count}} checks could not run.",
  skippedNothingFound:
    "Nothing wrong found, but {{count}} checks could not run.",
  // The side menu's folded section of tools for digging deeper (#13562).
  diagnostics: "Diagnostics",
};

/*
 * What the fixture's doctor could not check, in its own words, which are
 * English in every language, to the full stop the page ends them with.
 */
const NAMESPACE: string = "acme-commerce-observability-production-eu-central-1";
const SKIPPED: Array<{ sentence: RegExp; asked: string }> = [
  {
    sentence: new RegExp(
      `^Kubernetes does not let the doctor list events in namespace ${NAMESPACE}, so these were not checked: the namespace's recent warning events\\.$`,
    ),
    asked: "list events",
  },
  {
    sentence: new RegExp(
      `^Kubernetes does not let the doctor list PersistentVolumeClaims in namespace ${NAMESPACE}, so these were not checked: whether every PersistentVolumeClaim is bound\\.$`,
    ),
    asked: "list persistentvolumeclaims",
  },
  {
    sentence: new RegExp(
      `^Kubernetes does not let the doctor list HorizontalPodAutoscalers in namespace ${NAMESPACE} \\(Error from server \\(Forbidden\\): .+\\), so these were not checked: the HorizontalPodAutoscalers\\.$`,
    ),
    asked: "list horizontalpodautoscalers.autoscaling",
  },
];

type Words = Record<string, unknown>;

const adminLocales: Map<string, Words> = new Map<string, Words>();

// The Admin Dashboard's words for an English sentence, in a language it speaks.
function adminWord(language: string, english: string): string {
  if (language === "en") {
    return english;
  }

  if (!adminLocales.has(language)) {
    adminLocales.set(
      language,
      JSON.parse(
        fs.readFileSync(path.join(ADMIN_LOCALES, `${language}.json`), "utf8"),
      ) as Words,
    );
  }

  const words: unknown = adminLocales.get(language)![english];

  return typeof words === "string" && words ? words : english;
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

function spaced(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

interface FixtureRecord {
  reads: Array<string>;
  unmodeled: Array<Record<string, unknown>>;
  // Each live updates connection the page opened (Fixture/LiveUpdates.js).
  liveUpdates: Array<{
    address: string;
    transports: Array<string>;
    isOpen: boolean;
    isClosed: boolean;
  }>;
}

async function recordOf(page: Page): Promise<FixtureRecord> {
  return await page.evaluate((): FixtureRecord => {
    return JSON.parse(
      JSON.stringify(
        (window as unknown as { __adminHealthFixture: FixtureRecord })
          .__adminHealthFixture,
      ),
    ) as FixtureRecord;
  });
}

// The card, once it has drawn the server's answer.
async function open(
  page: Page,
  options: {
    scene?:
      | "attention"
      | "all-right"
      | "reference"
      | "down"
      | "doctor"
      | "left-out"
      | undefined;
    lang?: "de" | "fa" | undefined;
    theme?: "dark" | undefined;
    size?: { width: number; height: number } | undefined;
  } = {},
): Promise<Locator> {
  await page.setViewportSize(options.size || LAPTOP);

  const query: URLSearchParams = new URLSearchParams({
    scene: options.scene || "attention",
  });

  if (options.lang) {
    query.set("lang", options.lang);
  }

  if (options.theme) {
    query.set("theme", options.theme);
  }

  await page.goto(`/admin/health?${query}`);
  await page.evaluate(async (): Promise<void> => {
    await document.fonts.ready;
  });

  // The first load parses the bundle.
  const card: Locator = page.getByTestId("installation-health");
  await expect(card).toBeVisible({ timeout: 60000 });

  return card;
}

async function shoot(page: Page, name: string): Promise<void> {
  fs.mkdirSync(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `admin-health-${name}.png`),
    fullPage: true,
  });
}

/*
 * Opens a finding's fold, where its fix, its guide and its links are
 * (#13560): until How to fix is pressed, the row is its one sentence. The
 * button says which way it is and which part it opens.
 */
async function openFold(
  row: Locator,
  language: string = "en",
): Promise<Locator> {
  const toggle: Locator = row.getByTestId(
    "installation-health-finding-fold-toggle",
  );
  const fold: Locator = row.getByTestId("installation-health-finding-fold");

  await expect(toggle).toHaveText(adminWord(language, WORDS.howToFix));
  await expect(toggle).toHaveAttribute("aria-expanded", "false");
  await expect(toggle).toHaveAttribute(
    "aria-controls",
    (await fold.getAttribute("id"))!,
  );
  await expect(fold).toBeHidden();

  await toggle.click();

  await expect(toggle).toHaveAttribute("aria-expanded", "true");
  await expect(fold).toBeVisible();

  return fold;
}

// Everything the page read, the fixture answered as the server does.
async function expectEverythingModelled(page: Page): Promise<void> {
  expect((await recordOf(page)).unmodeled).toEqual([]);
}

/*
 * Each box of a locator laid out on one line: its text's line boxes share
 * one top.
 */
async function linesOf(locator: Locator): Promise<number> {
  return await locator.evaluate((element: Element): number => {
    const tops: Set<number> = new Set<number>();

    for (const rect of Array.from(element.getClientRects())) {
      if (rect.width > 0) {
        tops.add(Math.round(rect.top));
      }
    }

    return tops.size;
  });
}

// The rows of the checks the doctor could not make, each saying which and why.
async function expectSkippedRows(view: Locator): Promise<Locator> {
  const rows: Locator = view.getByTestId(
    "installation-health-host-check-skipped",
  );

  await expect(rows).toHaveCount(SKIPPED.length);

  for (const [index, skipped] of SKIPPED.entries()) {
    const row: Locator = rows.nth(index);
    const words: Locator = row.getByTestId(
      "installation-health-host-check-skipped-words",
    );

    await expect(words).toHaveText(skipped.sentence);
    await expectInside(words, row);
  }

  return rows;
}

// Text that breaks where it must, rather than run out of the box it is in.
async function expectInside(text: Locator, box: Locator): Promise<void> {
  const [inner, outer] = await boxesInOneFrame([text, box]);

  expect(inner!.x).toBeGreaterThanOrEqual(outer!.x);
  expect(inner!.x + inner!.width).toBeLessThanOrEqual(outer!.x + outer!.width);
  expect(
    await text.evaluate((element: Element): number => {
      return element.scrollWidth - element.clientWidth;
    }),
  ).toBeLessThanOrEqual(0);
}

test.describe("Admin > OneUptime Health: What needs attention", () => {
  test("a healthy server says so in one line, at a laptop's and a phone's width, light and dark", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const size of [LAPTOP, PHONE]) {
      for (const theme of [undefined, "dark" as const]) {
        const card: Locator = await open(page, {
          scene: "all-right",
          size,
          theme,
        });
        const allRight: Locator = card.getByTestId(
          "installation-health-all-right",
        );

        await expect(allRight).toHaveText(WORDS.allRight);
        await expect(card.getByRole("listitem")).toHaveCount(0);
        await expectNoSidewaysScroll(page, {
          message: `all right, ${size.width}${theme ? ", dark" : ""}`,
        });
        await shoot(page, `all-right-${size.width}${theme ? "-dark" : ""}`);
      }
    }

    /*
     * The card's own test of live updates from this browser (#12776) opens
     * its connection a moment later, to HOST's: while it stays open, the
     * card still says everything looks right.
     */
    await expect
      .poll(async (): Promise<boolean> => {
        return (await recordOf(page)).liveUpdates.some(
          (connection: FixtureRecord["liveUpdates"][number]): boolean => {
            return (
              connection.isOpen && connection.address === LIVE_UPDATES_ADDRESS
            );
          },
        );
      })
      .toBe(true);

    const card: Locator = page.getByTestId("installation-health");

    await expect(card.getByTestId("installation-health-all-right")).toHaveText(
      WORDS.allRight,
    );
    await expect(card.getByRole("listitem")).toHaveCount(0);
    await expectEverythingModelled(page);
  });

  test("things to fix come before things worth a look, each title on a line of its own over what is wrong, How to fix opening where it is fixed a link away", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page);
    const rows: Locator = card.getByRole("listitem");

    // Worst first, by the server's own rules.
    await expect(rows).toHaveCount(5);
    expect(
      await rows.evaluateAll((items: Array<Element>): Array<string> => {
        return items.map((item: Element): string => {
          return `${item.getAttribute("data-level")} ${item.getAttribute("data-testid")}`;
        });
      }),
    ).toEqual([
      "fix installation-health-migration-failed",
      "fix installation-health-setup-email",
      "warn installation-health-clickhouse-disk",
      "warn installation-health-setup-probes",
      "warn installation-health-update-available",
    ]);

    // The title over what is wrong, never run into it.
    for (const index of [0, 1, 2, 3, 4]) {
      const row: Locator = rows.nth(index);
      const [title, words] = await boxesInOneFrame([
        row.getByTestId("installation-health-finding-title"),
        row.getByTestId("installation-health-finding-words"),
      ]);

      expect(title).not.toBeNull();
      expect(words).not.toBeNull();
      expect(title!.y + title!.height).toBeLessThanOrEqual(words!.y + 1);
    }

    const email: Locator = card.getByTestId("installation-health-setup-email");

    await expect(
      email.getByTestId("installation-health-finding-words"),
    ).toHaveText(WORDS.emailNotSetUp);
    /*
     * A step of the server setup checklist is finished on its own page: its
     * link is the fix, in the fold How to fix opens (#13560).
     */
    await expect(
      (await openFold(email)).getByRole("link", { name: WORDS.setupFix }),
    ).toHaveAttribute("href", "/admin/setup");
    // A finding with a page of its own links it, from its title on the row.
    await expect(
      card
        .getByTestId("installation-health-migration-failed")
        .getByTestId("installation-health-finding-title")
        .getByRole("link", { name: "Database migrations" }),
    ).toHaveAttribute("href", "/admin/health/migrations");
    // A guide opens in a new tab, from the fold, with the fix (#13560).
    const guide: Locator = (
      await openFold(card.getByTestId("installation-health-update-available"))
    ).getByRole("link", { name: WORDS.readTheGuide });

    await expect(guide).toHaveAttribute("href", "/docs/installation/upgrading");
    await expect(guide).toHaveAttribute("target", "_blank");

    // Red for what is broken, amber for what is worth a look.
    const colorOf: (testId: string) => Promise<string> = async (
      testId: string,
    ): Promise<string> => {
      return await card
        .getByTestId(testId)
        .locator("svg")
        .first()
        .evaluate((icon: Element): string => {
          return window.getComputedStyle(icon).color;
        });
    };
    const fixColor: string = await colorOf("installation-health-setup-email");
    const warnColor: string = await colorOf("installation-health-setup-probes");

    expect(fixColor).not.toBe(warnColor);

    await expectNoSidewaysScroll(page, { message: "attention, 1280" });
    await shoot(page, "attention-1280");
    await expectEverythingModelled(page);
  });

  test("on a phone, a word too long for the line breaks inside the card rather than run out of it, light and dark", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const theme of [undefined, "dark" as const]) {
      const card: Locator = await open(page, { size: PHONE, theme });
      const list: Locator = card.getByRole("list");
      const words: Locator = card
        .getByTestId("installation-health-migration-failed")
        .getByTestId("installation-health-finding-words");

      await expect(words).toContainText("AddIncidentLabelsIndex");

      const [listBox, overflow] = await Promise.all([
        list.boundingBox(),
        words.evaluate((element: Element): number => {
          return element.scrollWidth - element.clientWidth;
        }),
      ]);
      const wordsBox: { x: number; width: number } | null =
        await words.boundingBox();

      expect(overflow).toBeLessThanOrEqual(0);
      expect(wordsBox!.x + wordsBox!.width).toBeLessThanOrEqual(
        listBox!.x + listBox!.width,
      );
      await expectNoSidewaysScroll(page, {
        message: `attention, 390${theme ? ", dark" : ""}`,
      });
      await shoot(page, `attention-390${theme ? "-dark" : ""}`);
    }
  });

  test("its description draws npm run doctor as one box with a copy button that copies it", async ({
    page,
    context,
  }: {
    page: Page;
    context: BrowserContext;
  }) => {
    await context.grantPermissions(["clipboard-read", "clipboard-write"]);
    await open(page);

    const description: Locator = page.getByTestId(
      "installation-health-description",
    );
    const command: Locator = description.getByTestId(
      "error-where-to-look-command",
    );

    await expect(command.locator("code")).toHaveText("npm run doctor");
    expect(await linesOf(command.locator("code"))).toBe(1);

    await command.getByRole("button").click();
    expect(
      await page.evaluate(async (): Promise<string> => {
        return await navigator.clipboard.readText();
      }),
    ).toBe("npm run doctor");
  });

  test("a read the server could not explain says what failed, its reference and where to look, with no link to the page it is on, and Try again reads it again", async ({
    page,
    context,
  }: {
    page: Page;
    context: BrowserContext;
  }) => {
    await context.grantPermissions(["clipboard-read", "clipboard-write"]);

    const card: Locator = await open(page, { scene: "reference" });
    const headline: Locator = card.getByRole("heading", { level: 2 });

    // What failed is the verdict band's headline, and is said once (#13559).
    await expect(headline).toHaveText(WORDS.loadFailed);
    await expect(
      headline.getByTestId("installation-health-load-failed"),
    ).toHaveText(WORDS.loadFailed);
    await expect(card.getByTestId("error-what-failed")).toHaveCount(0);

    /*
     * The reference, in code, with its copy button beside it, on a line of
     * its own placed as the lines above it are: at their start, where the
     * band's headline and the server's sentence start (ErrorReference).
     */
    const reference: Locator = card.getByTestId("error-reference");

    await expect(reference.locator("code")).toHaveText(REFERENCE);

    const [referenceBox, copyBox, whyBox, headlineBox] = (await boxesInOneFrame(
      [
        reference.locator("code"),
        reference.getByRole("button"),
        card.getByTestId("error-why-and-next"),
        headline,
      ],
    )) as [FrameBox, FrameBox, FrameBox, FrameBox];

    expect(Math.abs(referenceBox.x - whyBox.x)).toBeLessThan(2);
    expect(Math.abs(referenceBox.x - headlineBox.x)).toBeLessThan(2);
    expect(referenceBox.y).toBeGreaterThanOrEqual(whyBox.y + whyBox.height - 1);
    expect(copyBox.x).toBeGreaterThan(referenceBox.x + referenceBox.width - 1);
    expect(
      Math.abs(
        copyBox.y +
          copyBox.height / 2 -
          (referenceBox.y + referenceBox.height / 2),
      ),
    ).toBeLessThan(6);

    /*
     * Where to look: the doctor's command, one box on one line, with a copy
     * button, then the link to the lines logged for the reference (#12827).
     */
    const whereToLook: Locator = card.getByTestId("error-where-to-look");

    expect(spaced(await readText(whereToLook))).toBe(
      spaced(`${withReference(WORDS.whereToLook)} ${WORDS.openLogLines}`),
    );

    const command: Locator = whereToLook.getByTestId(
      "error-where-to-look-command",
    );

    await expect(command.locator("code")).toHaveText(LOGS_COMMAND);
    expect(await linesOf(command.locator("code"))).toBe(1);
    await command.getByRole("button").click();
    expect(
      await page.evaluate(async (): Promise<string> => {
        return await navigator.clipboard.readText();
      }),
    ).toBe(LOGS_COMMAND);

    // The reader is on OneUptime Health: nothing sends them to it.
    await expect(card.getByTestId("error-open-health")).toHaveCount(0);

    // The one link is to Diagnostic Logs, searching for the reference (#12827).
    await expect(whereToLook.getByRole("link")).toHaveCount(1);
    await expect(
      whereToLook.getByRole("link", { name: WORDS.openLogLines }),
    ).toHaveAttribute("href", LOG_LINES_ADDRESS);

    await shoot(page, "reference-1280");

    const readsBefore: number = (await recordOf(page)).reads.filter(
      (url: string): boolean => {
        return url.endsWith("/admin/health/doctor");
      },
    ).length;

    await card.getByRole("button", { name: "Try again" }).click();
    await expect
      .poll(async (): Promise<number> => {
        return (await recordOf(page)).reads.filter((url: string): boolean => {
          return url.endsWith("/admin/health/doctor");
        }).length;
      })
      .toBe(readsBefore + 1);
    await expect(
      headline.getByTestId("installation-health-load-failed"),
    ).toBeVisible();
    await expectEverythingModelled(page);
  });

  test("in Persian on a phone, a failed read keeps the command one box on one line, read left to right", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page, {
      scene: "reference",
      lang: "fa",
      size: PHONE,
    });

    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    // What failed, in Persian, as the band's headline (#13559).
    await expect(
      card
        .getByRole("heading", { level: 2 })
        .getByTestId("installation-health-load-failed"),
    ).toHaveText(adminWord("fa", WORDS.loadFailed));
    await expect(card.getByTestId("error-what-failed")).toHaveCount(0);

    // Where to look, then the link to the matching log lines (#12827).
    const whereToLook: Locator = card.getByTestId("error-where-to-look");

    expect(spaced(await readText(whereToLook))).toBe(
      spaced(
        `${withReference(adminWord("fa", WORDS.whereToLook))} ${adminWord("fa", WORDS.openLogLines)}`,
      ),
    );
    await expect(
      whereToLook.getByRole("link", {
        name: adminWord("fa", WORDS.openLogLines),
      }),
    ).toHaveAttribute("href", LOG_LINES_ADDRESS);

    const code: Locator = whereToLook
      .getByTestId("error-where-to-look-command")
      .locator("code");

    await expect(code).toHaveText(LOGS_COMMAND);
    await expect(code).toHaveAttribute("dir", "ltr");
    expect(await linesOf(code)).toBe(1);
    await expectNoSidewaysScroll(page, { message: "Persian reference, 390" });
    await shoot(page, "reference-fa-390");
  });

  test("a gateway's 502 says the server did not answer, with where to look and no reference", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page, { scene: "down", theme: "dark" });

    // What failed is the band's headline, then why, said once (#13559).
    await expect(
      card
        .getByRole("heading", { level: 2 })
        .getByTestId("installation-health-load-failed"),
    ).toHaveText(WORDS.loadFailed);
    await expect(card.getByTestId("error-what-failed")).toHaveCount(0);
    await expect(card.getByTestId("error-why-and-next")).toContainText(
      WORDS.serverDown,
    );
    await expect(card.getByTestId("error-reference")).toHaveCount(0);
    await expect(
      card.getByTestId("error-where-to-look-command").locator("code"),
    ).toHaveText("npm run doctor");
    await shoot(page, "down-1280-dark");
  });

  test("what the doctor in the cluster could not check is said one by one under what it found, with why and how to let it, at a laptop's and a phone's width, light and dark", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const size of [LAPTOP, PHONE]) {
      for (const theme of [undefined, "dark" as const]) {
        const at: string = `${size.width}${theme ? "-dark" : ""}`;
        const card: Locator = await open(page, {
          scene: "doctor",
          size,
          theme,
        });
        const cluster: Locator = card.getByTestId(
          "installation-health-host-checks-cluster",
        );
        const line: Locator = cluster.getByTestId(
          "installation-health-host-checks-skipped",
        );
        const rows: Locator = await expectSkippedRows(cluster);

        await expect(line).toHaveText(WORDS.skipped.replace("{{count}}", "3"));

        // What was found, then how many checks were left out, then each.
        const drawn: Array<FrameBox | null> = await boxesInOneFrame([
          cluster.locator('[data-level="fix"]'),
          line,
          ...SKIPPED.map((_: unknown, index: number): Locator => {
            return rows.nth(index);
          }),
        ]);

        for (let index: number = 1; index < drawn.length; index++) {
          expect(
            drawn[index - 1]!.y + drawn[index - 1]!.height,
          ).toBeLessThanOrEqual(drawn[index]!.y + 1);
        }

        // Each has its own fix, with the command that asks about it.
        for (const [index, skipped] of SKIPPED.entries()) {
          const fold: Locator = await openFold(rows.nth(index));

          await expect(fold).toHaveText(
            new RegExp(
              `^Run helm upgrade: .+ kubectl auth can-i ${skipped.asked} -n ${NAMESPACE} --as=system:serviceaccount:${NAMESPACE}:oneuptime-doctor$`,
            ),
          );
          await expectInside(fold, rows.nth(index));
        }

        await expectNoSidewaysScroll(page, { message: `doctor, ${at}` });
        await shoot(page, `doctor-${at}`);
      }
    }

    await expectEverythingModelled(page);
  });

  test("a doctor that found nothing and left checks out never reads as all right", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const size of [LAPTOP, PHONE]) {
      const card: Locator = await open(page, { scene: "left-out", size });
      const cluster: Locator = card.getByTestId(
        "installation-health-host-checks-cluster",
      );

      await expectSkippedRows(cluster);
      await expect(
        cluster.getByTestId("installation-health-host-checks-skipped"),
      ).toHaveText(WORDS.skippedNothingFound.replace("{{count}}", "3"));
      await expect(
        cluster.getByTestId("installation-health-host-checks-nothing-found"),
      ).toHaveCount(0);

      // The verdict counts them among the checks, and is not the green one.
      await expect(
        card.getByTestId("installation-health-all-right"),
      ).toHaveCount(0);
      await expect(
        card.getByTestId("installation-health-unchecked-summary"),
      ).toHaveText(
        /^Nothing wrong found in \d+ of \d+ checks; 3 could not run\.$/,
      );
      await expect(
        card.getByTestId("installation-health-verdict"),
      ).toHaveAttribute("data-level", "warn");

      // The first part under the verdict's band has no line over it.
      expect(
        await cluster.evaluate((element: Element): string => {
          return window.getComputedStyle(element).borderTopWidth;
        }),
      ).toBe("0px");
      await expectNoSidewaysScroll(page, {
        message: `left out, ${size.width}`,
      });
      await shoot(page, `left-out-${size.width}`);
    }

    await expectEverythingModelled(page);
  });

  test("in Persian, what the doctor could not check is counted in Persian and read from the left in its own English, its fix too", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const size of [LAPTOP, PHONE]) {
      const card: Locator = await open(page, {
        scene: "doctor",
        lang: "fa",
        size,
      });
      const cluster: Locator = card.getByTestId(
        "installation-health-host-checks-cluster",
      );

      await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
      expect(
        await readText(
          cluster.getByTestId("installation-health-host-checks-skipped"),
        ),
      ).toBe(adminWord("fa", WORDS.skipped).replace("{{count}}", "۳"));

      const row: Locator = (await expectSkippedRows(cluster)).first();

      await expect(
        row.getByTestId("installation-health-host-check-skipped-words"),
      ).toHaveAttribute("dir", "ltr");
      await expect(
        (await openFold(row, "fa")).getByText(/^Run helm upgrade: /),
      ).toHaveAttribute("dir", "ltr");
      // The fix of what it found is the doctor's English too, to its full stop.
      await expect(
        (await openFold(cluster.locator('[data-level="fix"]'), "fa")).getByText(
          /^Raise the container's memory limit .+\.$/,
        ),
      ).toHaveAttribute("dir", "ltr");
      await expectNoSidewaysScroll(page, {
        message: `Persian doctor, ${size.width}`,
      });
      await shoot(page, `doctor-fa-${size.width}`);
    }
  });

  for (const language of ["de", "fa"] as Array<"de" | "fa">) {
    test(`reads wholly in ${language}, at a laptop's and a phone's width`, async ({
      page,
    }: {
      page: Page;
    }) => {
      for (const size of [LAPTOP, PHONE]) {
        const card: Locator = await open(page, { lang: language, size });

        await expect(page.locator("html")).toHaveAttribute(
          "dir",
          language === "fa" ? "rtl" : "ltr",
        );
        // The card is named in the reader's language; its band says the verdict (#13559).
        await expect(
          page.getByRole("region", { name: adminWord(language, WORDS.title) }),
        ).toHaveAttribute("data-testid", "installation-health");

        const email: Locator = card.getByTestId(
          "installation-health-setup-email",
        );

        expect(
          spaced(
            await readText(
              email.getByTestId("installation-health-finding-words"),
            ),
          ),
        ).toBe(spaced(adminWord(language, WORDS.emailNotSetUp)));
        // How to fix, in the reader's words, opens the fix (#13560).
        await expect(
          (await openFold(email, language)).getByRole("link", {
            name: adminWord(language, WORDS.setupFix),
          }),
        ).toBeVisible();
        // Nothing of the card is left in English.
        expect(await readText(card)).not.toContain(WORDS.emailNotSetUp);
        expect(await readText(card)).not.toContain(WORDS.setupFix);
        expect(await readText(card)).not.toContain(WORDS.howToFix);

        // Right to left in Persian: the icon at the row's start, on its right.
        if (language === "fa") {
          const row: Locator = card.getByRole("listitem").first();
          const [icon, words] = await boxesInOneFrame([
            row.locator("svg").first(),
            row.getByTestId("installation-health-finding-words"),
          ]);

          expect(icon!.x).toBeGreaterThan(words!.x);
        }

        await expectNoSidewaysScroll(page, {
          message: `${language}, ${size.width}`,
        });
        await shoot(page, `attention-${language}-${size.width}`);
      }
    });
  }
});

test.describe("Admin > OneUptime Health on the Community Edition", () => {
  test("what needs attention comes first, the side menu is the way to the other pages, and the Enterprise Edition is one quiet line at the end", async ({
    page,
  }: {
    page: Page;
  }) => {
    const card: Locator = await open(page);
    const note: Locator = page.getByTestId("enterprise-health-note");

    await expect(note).toBeVisible();
    // A line with a link, not a card with a button (#12795).
    await expect(note.getByRole("button")).toHaveCount(0);

    // No grid of links repeating the side menu.
    await expect(page.getByText("Available on every edition")).toHaveCount(0);

    /*
     * The side menu is the way to the other pages (#13562): the parts of
     * OneUptime under Components, open...
     */
    await expect(
      page.getByRole("link", { name: /^Global Probes$/ }),
    ).toHaveAttribute("href", "/admin/health/probes");

    /*
     * ...and the tools for digging deeper folded under Diagnostics, out of
     * the way until it is opened, each page at its address.
     */
    const diagnostics: Locator = page.getByRole("button", {
      name: WORDS.diagnostics,
      exact: true,
    });
    const healthLog: Locator = page.getByRole("link", {
      name: /^Health log$/,
    });

    await expect(diagnostics).toHaveAttribute("aria-expanded", "false");
    await expect(healthLog).toHaveCount(0);
    await diagnostics.click();
    await expect(diagnostics).toHaveAttribute("aria-expanded", "true");
    await expect(healthLog).toHaveAttribute(
      "href",
      "/admin/health/instance-logs",
    );

    // What needs attention comes first, the note last.
    const [cardBox, noteBox] = await boxesInOneFrame([card, note]);

    expect(cardBox!.y).toBeLessThan(noteBox!.y);

    /*
     * The page read the doctor's answer and the Workers' record of it
     * (#12786), which its verdict, its findings and its tiles all say -
     * nothing else (#13558): the background jobs that failed, ClickHouse
     * capacity, who shares an address, when OneUptime was not receiving and
     * the Network check are read on the pages they are about, and no Network
     * check is ever started from here.
     */
    expect(
      new Set(
        (await recordOf(page)).reads.map((url: string): string => {
          return new URL(url).pathname;
        }),
      ),
    ).toEqual(
      new Set([
        "/api/admin/health/doctor",
        "/api/admin/health/findings-history",
      ]),
    );
    await expectEverythingModelled(page);
  });
});
