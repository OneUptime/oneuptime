import {
  expect,
  Locator,
  Page,
  Route as PlaywrightRoute,
  test,
} from "@playwright/test";
import path from "path";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";

/*
 * A TOOLTIP GOES ONCE ITS CONTROL IS PRESSED (#22182).
 *
 * A browser goes on hovering what a finger tapped, until something else is
 * tapped: Chromium used to send a mouseout of its own a moment after the page
 * changed, and stopped. So every name a tap had brought up - the collapsed
 * side menu's above all - hung over the page the tap had opened.
 *
 * Which events come, and in what order, only a browser says: the rule itself
 * is held in Common/Tests/UI/Components/TooltipPress.test.tsx. Tried here, on
 * one card (Fixture/Tooltips.js, `?section=tooltips`), are a link that changes
 * the page, a button that is drawn anew while it is busy, one that opens a
 * dialog, a locked one, a cut name, an (i) and a copy button, with the mouse,
 * the keyboard and a finger.
 */

const PORT: string = process.env["SHARED_UI_FIXTURE_PORT"] || "4329";
const ROUTE: string =
  "/dashboard/10000000-0000-4000-8000-000000000001/shared-ui?section=tooltips";

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/shared-ui",
);

const LINK: string = "Incidents of this monitor";
const REFRESH: string = "Check it again now";
const EDIT: string = "Change its name";
const LOCKED: string = "Only an owner can delete this monitor.";
const NAME: string = "Checkout API (production, eu-central-1)";
const UPTIME: string =
  "The share of the last 30 days in which every check passed.";

/*
 * Long enough for a tooltip that would come back by itself to be there, and
 * for one that stays only while a finger is down to be gone.
 */
const A_WHILE_MS: number = 700;

const pageErrors: Map<Page, Array<string>> = new Map();

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
  page.on("pageerror", (error: Error) => {
    errors.push(error.message);
  });

  // Nothing may leave the fixture.
  await page.route("**/*", async (route: PlaywrightRoute) => {
    const target: URL = new URL(route.request().url());

    if (target.hostname === "127.0.0.1" && target.port === PORT) {
      await route.continue();
      return;
    }

    await route.abort();
  });

  await page.goto(ROUTE);
  await expect(page.getByTestId("section-tooltips")).toBeVisible({
    timeout: 60000,
  });
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || []).toEqual([]);
});

function linkOf(page: Page): Locator {
  return page.getByRole("link", { name: "Incidents" });
}

function buttonOf(page: Page, name: string): Locator {
  return page.getByRole("button", { name, exact: true });
}

function lockedOf(page: Page): Locator {
  return page.getByTestId("delete-disabled-wrapper");
}

function infoOf(page: Page): Locator {
  return buttonOf(page, "About Uptime");
}

function copyOf(page: Page): Locator {
  return page.getByTestId("detail-id-copy");
}

async function expectTooltip(page: Page, words: string): Promise<void> {
  await expect(page.getByRole("tooltip")).toHaveCount(1);
  await expect(page.getByRole("tooltip")).toHaveText(words);
  await expect(page.getByRole("tooltip")).toBeVisible();
}

// None now, and none that comes back by itself.
async function expectNoTooltip(page: Page): Promise<void> {
  await expect(page.getByRole("tooltip")).toHaveCount(0);
  await page.waitForTimeout(A_WHILE_MS);
  await expect(page.getByRole("tooltip")).toHaveCount(0);
}

async function screenshot(page: Page, name: string): Promise<void> {
  await page.screenshot({
    path: path.join(SCREENSHOTS, `tooltips-${name}.png`),
    animations: "disabled",
  });
}

test.describe("with the mouse", () => {
  // The mouse goes there and rests, as a hand's does.
  async function rest(page: Page, on: Locator): Promise<void> {
    const box: FrameBox = (await boxesInOneFrame([on]))[0]!;

    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2, {
      steps: 4,
    });
  }

  async function press(page: Page): Promise<void> {
    await page.mouse.down();
    await page.mouse.up();
  }

  async function moveAway(page: Page): Promise<void> {
    await page.mouse.move(4, 4, { steps: 4 });
  }

  test("a link's tooltip goes as the button goes down, stays away over the page it opened, and is back at the next hover", async ({
    page,
  }: {
    page: Page;
  }) => {
    await rest(page, linkOf(page));
    await expectTooltip(page, LINK);
    await screenshot(page, "hovered");

    await page.mouse.down();
    await expect(page.getByRole("tooltip")).toHaveCount(0);

    await page.mouse.up();
    await expect(page.getByTestId("tab-title")).toHaveText("Incidents");
    await expectNoTooltip(page);

    await moveAway(page);
    await rest(page, linkOf(page));
    await expectTooltip(page, LINK);
  });

  test("a button drawn anew under a mouse at rest, busy and then done, does not bring its tooltip back", async ({
    page,
  }: {
    page: Page;
  }) => {
    await rest(page, buttonOf(page, "Refresh"));
    await expectTooltip(page, REFRESH);

    await press(page);
    await expect(page.getByTestId("refresh-disabled-wrapper")).toBeVisible();
    await expect(page.getByRole("tooltip")).toHaveCount(0);

    await expect(page.getByTestId("refresh-disabled-wrapper")).toHaveCount(0);
    await expectNoTooltip(page);

    await moveAway(page);
    await rest(page, buttonOf(page, "Refresh"));
    await expectTooltip(page, REFRESH);
  });

  test("a button that opens a dialog leaves nothing over it, and nothing on the button once it is closed", async ({
    page,
  }: {
    page: Page;
  }) => {
    await rest(page, buttonOf(page, "Edit"));
    await expectTooltip(page, EDIT);

    await press(page);
    await expect(page.getByRole("dialog")).toBeVisible();
    await expectNoTooltip(page);
    await screenshot(page, "dialog-opened");

    await rest(page, buttonOf(page, "Cancel"));
    await press(page);
    await expect(page.getByRole("dialog")).toHaveCount(0);
    // Handed back, though nobody asked what the button is for.
    await expect(buttonOf(page, "Edit")).toBeFocused();
    await expectNoTooltip(page);
  });

  test("a locked button, a cut name and an (i) keep theirs through a press", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const [trigger, words] of [
      [lockedOf(page), LOCKED],
      [page.getByTestId("cut-name"), NAME],
      [infoOf(page), UPTIME],
    ] as Array<[Locator, string]>) {
      await rest(page, trigger);
      await expectTooltip(page, words);
      await press(page);
      await page.waitForTimeout(A_WHILE_MS);
      await expectTooltip(page, words);
      await moveAway(page);
      // A press elsewhere puts away what a press had opened.
      await press(page);
      await expect(page.getByRole("tooltip")).toHaveCount(0);
    }
  });

  test("Copy answers “Copied!” in its tooltip's place, which goes by itself", async ({
    page,
  }: {
    page: Page;
  }) => {
    await rest(page, copyOf(page));
    await expectTooltip(page, "Copy ID to clipboard");

    await press(page);
    await expectTooltip(page, "Copied!");
    await screenshot(page, "copied");

    await expect(page.getByRole("tooltip")).toHaveCount(0);
    await expectNoTooltip(page);

    await moveAway(page);
    await rest(page, copyOf(page));
    await expectTooltip(page, "Copy ID to clipboard");
  });
});

test.describe("with the keyboard", () => {
  test("a link's tooltip goes on Enter, over the page it opened, and is back when the focus is", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.keyboard.press("Tab");
    await expect(linkOf(page)).toBeFocused();
    await expectTooltip(page, LINK);

    await page.keyboard.press("Enter");
    await expect(page.getByTestId("tab-title")).toHaveText("Incidents");
    await expect(linkOf(page)).toBeFocused();
    await expectNoTooltip(page);

    await page.keyboard.press("Tab");
    await expectTooltip(page, REFRESH);
    await page.keyboard.press("Shift+Tab");
    await expectTooltip(page, LINK);
  });

  test("a button that keeps the focus while it is drawn anew does not bring its tooltip back", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.keyboard.press("Tab");
    await page.keyboard.press("Tab");
    await expectTooltip(page, REFRESH);

    await page.keyboard.press("Space");
    await expect(page.getByTestId("refresh-disabled-wrapper")).toBeFocused();
    await expect(page.getByRole("tooltip")).toHaveCount(0);

    await expect(buttonOf(page, "Refresh")).toBeFocused();
    await expectNoTooltip(page);
  });

  test("a dialog closed with Escape gives the focus back, and its button says where the keyboard is", async ({
    page,
  }: {
    page: Page;
  }) => {
    await buttonOf(page, "Refresh").focus();
    await page.keyboard.press("Tab");
    await expectTooltip(page, EDIT);

    await page.keyboard.press("Enter");
    await expect(page.getByRole("dialog")).toBeVisible();
    await expectNoTooltip(page);

    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(buttonOf(page, "Edit")).toBeFocused();
    await expectTooltip(page, EDIT);
  });
});

test.describe("under a finger", () => {
  test.use({
    hasTouch: true,
    isMobile: true,
    viewport: { width: 390, height: 844 },
  });

  test("a tap on a link opens its page and leaves no name behind", async ({
    page,
  }: {
    page: Page;
  }) => {
    await linkOf(page).tap();
    await expect(page.getByTestId("tab-title")).toHaveText("Incidents");
    await expectNoTooltip(page);
    await screenshot(page, "link-tapped-phone");
  });

  test("a tap on a button leaves none on it, busy or done, nor over the dialog it opens", async ({
    page,
  }: {
    page: Page;
  }) => {
    await buttonOf(page, "Refresh").tap();
    await expect(page.getByTestId("refresh-disabled-wrapper")).toBeVisible();
    await expect(page.getByRole("tooltip")).toHaveCount(0);
    await expect(page.getByTestId("refresh-disabled-wrapper")).toHaveCount(0);
    await expectNoTooltip(page);

    await buttonOf(page, "Edit").tap();
    await expect(page.getByRole("dialog")).toBeVisible();
    await expectNoTooltip(page);

    await buttonOf(page, "Cancel").tap();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expectNoTooltip(page);
  });

  test("a tap on a locked button, a cut name or an (i) shows its words until the next tap", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const [trigger, words, name] of [
      [lockedOf(page), LOCKED, "locked"],
      [page.getByTestId("cut-name"), NAME, "cut-name"],
      [infoOf(page), UPTIME, "info"],
    ] as Array<[Locator, string, string]>) {
      await trigger.tap();
      await page.waitForTimeout(A_WHILE_MS);
      await expectTooltip(page, words);
      await screenshot(page, `${name}-tapped-phone`);

      await page.getByTestId("tab-title").tap();
      await expect(page.getByRole("tooltip")).toHaveCount(0);
    }
  });

  test("a tap on Copy says “Copied!”, and nothing before or after it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await copyOf(page).tap();
    await expectTooltip(page, "Copied!");
    await expect(page.getByRole("tooltip")).toHaveCount(0);
    await expectNoTooltip(page);
  });
});
