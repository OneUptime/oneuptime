import { expect, Locator, Page, test } from "@playwright/test";
import fs from "fs/promises";
import path from "path";
import { expectNoAxeViolations } from "../SuiteHelpers/Axe";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { contrastOf, luminanceOf } from "../SuiteHelpers/Popups";
import { sideMenuAtRest } from "../SuiteHelpers/SideMenuAtRest";

/*
 * The collapsed side menu, in a browser, around the real status page and SLO
 * view layouts (RulesMenuSection/Fixture).
 *
 * Collapsed, the menu was an empty strip with a button: whoever wanted its
 * width for a table gave up the menu (#22018). It is a rail of icons now.
 * The jest suites (SideMenuIconRail, SideMenuIconsGuard in packages/Common)
 * hold which entries it has and what each says; here the boxes are measured:
 * the width the page gets, the names beside the icons, the colours in both
 * themes, a rail taller than its window, and a finger's room.
 */

const PROJECT_ID: string = "10000000-0000-4000-8000-0000000000f1";
const STATUS_PAGE_PATH: string = `/dashboard/${PROJECT_ID}/status-pages/20000000-0000-4000-8000-0000000000f2`;
const SLO_PATH: string = `/dashboard/${PROJECT_ID}/slos/30000000-0000-4000-8000-0000000000f3`;
const INCIDENTS_PATH: string = `${SLO_PATH}/incidents`;

const OPEN_MENU_WIDTH: number = 256;
const RAIL_WIDTH: number = 56;
// What a finger needs (Docs/ux/README.md).
const FINGER_ROOM: number = 44;
// WCAG 2.2, 1.4.11: a sign that says something, against what is behind it.
const MIN_SIGN_CONTRAST: number = 3;

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/rules-menu-section-ui",
);

const pageErrors: Map<Page, Array<string>> = new Map();

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
  page.on("pageerror", (error: Error) => {
    errors.push(String(error));
  });
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || [], "uncaught page errors").toEqual([]);
});

async function open(page: Page, address: string): Promise<void> {
  await page.goto(address);
  await expect(page.getByRole("heading", { level: 1 })).toContainText(
    address.includes("/slos/") ? "Checkout availability" : "Acme Public Status",
    { timeout: 60000 },
  );
  await page.evaluate(async (): Promise<void> => {
    await document.fonts.ready;
  });
  await sideMenuAtRest(page);
}

// Whatever the reader's language calls it.
function menuOf(page: Page): Locator {
  return page.locator("aside[role='navigation']");
}

function cardOf(page: Page): Locator {
  return menuOf(page).locator("div.sticky > div");
}

function listOf(page: Page): Locator {
  return menuOf(page).locator("nav");
}

function toggleOf(page: Page): Locator {
  return page.getByTestId("side-menu-collapse-toggle");
}

function entryAt(page: Page, address: string): Locator {
  return menuOf(page).locator(`a[href='${address}']`);
}

async function collapse(page: Page): Promise<void> {
  await toggleOf(page).click();
  await expect(toggleOf(page)).toHaveAttribute("aria-expanded", "false");
  // Off the button, whose name would show beside it.
  await page.mouse.move(700, 5);
  await sideMenuAtRest(page);
  await expect(page.getByRole("tooltip")).toHaveCount(0);
}

interface Entry {
  address: string;
  // Its name, and its count where it has one.
  says: string;
}

// The entries one can see, in the menu's order: a folded section's are not.
async function entriesInSight(page: Page): Promise<Array<Entry>> {
  return await menuOf(page).evaluate((menu: Element): Array<Entry> => {
    return Array.from(menu.querySelectorAll("a"))
      .filter((link: HTMLAnchorElement): boolean => {
        return (
          link.getClientRects().length > 0 &&
          getComputedStyle(link).visibility === "visible"
        );
      })
      .map((link: HTMLAnchorElement): Entry => {
        return {
          address: link.getAttribute("href") || "",
          says: (link.textContent || "").replace(/\s+/g, ""),
        };
      });
  });
}

// What the tooltips on the page say, one after another.
async function tooltipsSay(page: Page): Promise<Array<string>> {
  return (await page.getByRole("tooltip").allTextContents()).map(
    (text: string): string => {
      return text.replace(/\s+/g, "");
    },
  );
}

/*
 * Notes every menu a page has from its document's start on, as soon as it is
 * in the page: one that is put right a moment later is noted too, however
 * fast the machine is.
 */
async function noteMenus(page: Page): Promise<void> {
  await page.addInitScript((): void => {
    const menus: Array<string> = [];

    (window as unknown as { menusSoFar: Array<string> }).menusSoFar = menus;

    new MutationObserver((): void => {
      const menu: Element | null = document.querySelector(
        "aside[role='navigation']",
      );
      let found: string = "";

      if (menu) {
        found = menu.matches("[data-collapsed='true']") ? "icons" : "open";
      } else if (
        document.querySelector("[data-testid='mobile-sidemenu-toggle']")
      ) {
        found = "phone";
      }

      if (found && menus[menus.length - 1] !== found) {
        menus.push(found);
      }
    }).observe(document, {
      attributes: true,
      attributeFilter: ["data-collapsed"],
      childList: true,
      subtree: true,
    });
  });
}

async function menusSoFar(page: Page): Promise<Array<string>> {
  return await page.evaluate((): Array<string> => {
    return (window as unknown as { menusSoFar: Array<string> }).menusSoFar;
  });
}

async function screenshot(page: Page, name: string): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `icon-rail-${name}-synthetic.png`),
    animations: "disabled",
  });
}

test.describe("a collapsed menu", () => {
  test("gives its width to the page, and keeps every entry it had in sight", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const address of [SLO_PATH, `${STATUS_PAGE_PATH}/delete`]) {
      await open(page, address);

      const content: Locator = page.getByTestId("fixture-page");
      const entries: Array<Entry> = await entriesInSight(page);
      const [openMenu, openContent] = (await boxesInOneFrame([
        menuOf(page),
        content,
      ])) as [FrameBox, FrameBox];

      expect(entries.length).toBeGreaterThan(4);
      expect(Math.round(openMenu.width)).toBe(OPEN_MENU_WIDTH);

      await collapse(page);

      const [rail, wideContent, toggle, card] = (await boxesInOneFrame([
        menuOf(page),
        content,
        toggleOf(page),
        cardOf(page),
      ])) as [FrameBox, FrameBox, FrameBox, FrameBox];

      expect(await entriesInSight(page)).toEqual(entries);
      expect(Math.round(rail.width)).toBe(RAIL_WIDTH);
      expect(Math.round(wideContent.width - openContent.width)).toBe(
        OPEN_MENU_WIDTH - RAIL_WIDTH,
      );
      // Nothing beside it moved up or down.
      expect(wideContent.y).toBe(openContent.y);
      // The button that opens it again is at its foot, as it was open.
      expect(card.y + card.height - toggle.y - toggle.height).toBeLessThan(12);
      await expectNoSidewaysScroll(page);
      // The panel's own role is KeyboardAndLandmarks.spec.ts's known finding.
      await expectNoAxeViolations(page, {
        include: ["aside[role='navigation'] > div"],
      });
      await screenshot(
        page,
        address === SLO_PATH ? "slo" : "status-page-delete",
      );

      await toggleOf(page).click();
      await sideMenuAtRest(page);
      expect(await entriesInSight(page)).toEqual(entries);
      expect(
        Math.round((await boxesInOneFrame([menuOf(page)]))[0]!.width),
      ).toBe(OPEN_MENU_WIDTH);
    }
  });

  test("stays collapsed on the next page and after a reload, never open first, with the new page's icon lit", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, SLO_PATH);
    await collapse(page);

    await entryAt(page, INCIDENTS_PATH).click();
    await expect(page.getByTestId("fixture-page")).toContainText("Incidents");

    const lit: Locator = menuOf(page).locator("[aria-current='page']");

    await expect(lit).toHaveCount(1);
    await expect(lit).toHaveAttribute("href", INCIDENTS_PATH);
    await noteMenus(page);
    await page.reload();
    await expect(toggleOf(page)).toHaveAttribute("aria-expanded", "false");
    await expect(lit).toHaveAttribute("href", INCIDENTS_PATH);
    await sideMenuAtRest(page);
    expect(await menusSoFar(page)).toEqual(["icons"]);
    expect(Math.round((await boxesInOneFrame([menuOf(page)]))[0]!.width)).toBe(
      RAIL_WIDTH,
    );
  });

  /*
   * The width is animated. The icons are not carried along with it: each
   * stands in the one column from the first frame to the last, and that is,
   * to a pixel, where it stood before the press.
   */
  test("narrows around icons that stand still", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, SLO_PATH);

    /*
     * Both ways once: the fixture's Tailwind writes a width's rule once its
     * class is in the page, where the product's stylesheet has every rule.
     */
    await collapse(page);
    await toggleOf(page).click();
    await page.mouse.move(700, 5);
    await sideMenuAtRest(page);

    for (const from of [OPEN_MENU_WIDTH, RAIL_WIDTH]) {
      const frames: Array<{ width: number; icon: number }> =
        await page.evaluate(
          async (): Promise<Array<{ width: number; icon: number }>> => {
            const menu: Element = document.querySelector(
              "aside[role='navigation']",
            )!;
            const seen: Array<{ width: number; icon: number }> = [];
            const look: () => void = (): void => {
              const icon: DOMRect = menu
                .querySelector("nav a svg")!
                .getBoundingClientRect();

              seen.push({
                width: Math.round(menu.getBoundingClientRect().width),
                icon: icon.x + icon.width / 2,
              });
            };

            // As it stands before the press.
            look();
            document
              .querySelector<HTMLElement>(
                "[data-testid='side-menu-collapse-toggle']",
              )!
              .click();
            await Promise.resolve();

            // Held at five moments of its way, so none depends on the machine.
            const animations: Array<Animation> = menu.getAnimations();

            for (const moment of [0, 0.25, 0.5, 0.75, 1]) {
              for (const animation of animations) {
                animation.pause();
                animation.currentTime =
                  moment *
                  Number(animation.effect!.getComputedTiming().endTime);
              }

              look();
            }

            for (const animation of animations) {
              animation.finish();
            }

            return seen;
          },
        );
      const [before, ...way] = frames;

      expect(before!.width).toBe(from);
      expect(way[0]!.width, "the width is animated").toBe(from);
      expect(way[4]!.width).toBe(
        from === RAIL_WIDTH ? OPEN_MENU_WIDTH : RAIL_WIDTH,
      );
      expect(
        way.map((frame: { icon: number }): number => {
          return frame.icon;
        }),
      ).toEqual(Array(5).fill(way[0]!.icon));
      expect(
        Math.abs(way[0]!.icon - before!.icon),
        "an icon's step to the side at the press",
      ).toBeLessThanOrEqual(1);

      await page.mouse.move(700, 5);
      await sideMenuAtRest(page);
    }
  });

  test("keeps the keyboard on the button that collapsed it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, SLO_PATH);
    await toggleOf(page).focus();

    await page.keyboard.press("Enter");
    await expect(toggleOf(page)).toHaveAccessibleName("Expand sidebar");
    await expect(toggleOf(page)).toBeFocused();

    await page.keyboard.press("Enter");
    await expect(toggleOf(page)).toHaveAccessibleName("Collapse sidebar");
    await expect(toggleOf(page)).toBeFocused();
    await expect(page.getByRole("tooltip")).toHaveCount(0);
  });
});

test.describe("what an icon stands for", () => {
  for (const lang of ["en", "fa"]) {
    test(`${lang}: shows beside it, under the pointer and on the keyboard's focus, and covers no icon`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, `${SLO_PATH}?lang=${lang}`);
      await toggleOf(page).focus();
      await page.keyboard.press("Enter");
      await sideMenuAtRest(page);

      const entries: Array<Entry> = await entriesInSight(page);

      expect(
        entries.find((entry: Entry): boolean => {
          return entry.address === INCIDENTS_PATH;
        })!.says,
        "its count, in the reader's digits",
      ).toMatch(lang === "fa" ? /۱$/ : /^Incidents1$/);

      // Up the rail from the button at its foot, by the keyboard.
      for (const entry of [...entries].reverse()) {
        await page.keyboard.press("Shift+Tab");
        await expect(entryAt(page, entry.address)).toBeFocused();
        await expectNamedBeside(page, entry, lang);
      }

      await page.keyboard.press("Shift+Tab");
      await expect(page.getByRole("tooltip")).toHaveCount(0);

      // And down it with the pointer.
      for (const entry of entries) {
        await entryAt(page, entry.address).hover();
        await expectNamedBeside(page, entry, lang);

        if (entry.address === INCIDENTS_PATH) {
          await screenshot(page, `tooltip-${lang}`);
        }
      }
    });
  }

  async function expectNamedBeside(
    page: Page,
    entry: Entry,
    lang: string,
  ): Promise<void> {
    await expect
      .poll(async () => {
        return await tooltipsSay(page);
      })
      .toEqual([entry.says]);

    // Where it comes to rest.
    await sideMenuAtRest(page);

    const [tooltip, icon] = (await boxesInOneFrame([
      page.getByRole("tooltip"),
      entryAt(page, entry.address),
    ])) as [FrameBox, FrameBox];

    if (lang === "fa") {
      expect(tooltip.x + tooltip.width).toBeLessThanOrEqual(icon.x);
      expect(tooltip.x).toBeGreaterThanOrEqual(0);
    } else {
      expect(tooltip.x).toBeGreaterThanOrEqual(icon.x + icon.width);
    }

    expect(
      Math.abs(tooltip.y + tooltip.height / 2 - (icon.y + icon.height / 2)),
      `${entry.says}: level with its icon`,
    ).toBeLessThanOrEqual(2);
  }

  /*
   * One incident is open, and no alert. Every colour is read off the page
   * as drawn: a ring or a hairline that stays white in the dark is what a
   * class the dark theme does not know looks like.
   */
  for (const theme of ["light", "dark"]) {
    test(`${theme}: a count that asks to be looked at marks its icon, and icon, mark and hairline can be told from the card`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, `${SLO_PATH}?theme=${theme}`);
      await expect(entryAt(page, INCIDENTS_PATH)).toContainText("1");
      await collapse(page);

      const drawn: {
        card: string;
        cardBorder: string;
        hairlines: Array<string>;
        icons: Array<string>;
        marks: Array<{ address: string; color: string; ring: string }>;
      } = await menuOf(page).evaluate((menu: Element) => {
        const card: Element = menu.querySelector("div.sticky > div")!;
        const styleOf: (element: Element) => CSSStyleDeclaration = (
          element: Element,
        ): CSSStyleDeclaration => {
          return getComputedStyle(element);
        };

        return {
          card: styleOf(card).backgroundColor,
          cardBorder: styleOf(card).borderTopColor,
          hairlines: Array.from(menu.querySelectorAll("[role='group']"))
            .filter((group: Element): boolean => {
              return styleOf(group).borderTopWidth !== "0px";
            })
            .map((group: Element): string => {
              return styleOf(group).borderTopColor;
            }),
          icons: Array.from(menu.querySelectorAll("nav a svg"))
            .filter((icon: Element): boolean => {
              return icon.getClientRects().length > 0;
            })
            .map((icon: Element): string => {
              return styleOf(icon).color;
            }),
          marks: Array.from(
            menu.querySelectorAll("[data-testid='side-menu-icon-mark']"),
          ).map((mark: Element) => {
            return {
              address: mark.closest("a")!.getAttribute("href") || "",
              color: styleOf(mark).backgroundColor,
              ring: styleOf(mark).boxShadow,
            };
          }),
        };
      });

      // The page is as dark, or as light, as its name says.
      if (theme === "dark") {
        expect(luminanceOf(drawn.card)).toBeLessThan(0.05);
      } else {
        expect(luminanceOf(drawn.card)).toBeGreaterThan(0.95);
      }

      expect(drawn.icons.length).toBeGreaterThan(4);

      for (const icon of drawn.icons) {
        expect(contrastOf(icon, drawn.card)).toBeGreaterThanOrEqual(
          MIN_SIGN_CONTRAST,
        );
      }

      expect(
        drawn.marks.map((mark: { address: string }): string => {
          return mark.address;
        }),
      ).toEqual([INCIDENTS_PATH]);
      expect(
        contrastOf(drawn.marks[0]!.color, drawn.card),
      ).toBeGreaterThanOrEqual(MIN_SIGN_CONTRAST);
      // The ring that sets the mark off from its icon is the card's colour.
      expect(drawn.marks[0]!.ring).toContain(drawn.card);

      expect(drawn.hairlines.length).toBeGreaterThan(0);
      expect(new Set(drawn.hairlines)).toEqual(new Set([drawn.cardBorder]));

      await screenshot(page, theme);
    });
  }
});

test.describe("in a window its rail is too tall for", () => {
  /*
   * 1920 by 1080 at 200% zoom. The page low in the menu has its icon in
   * sight, and the button that opens the menu again is in reach.
   */
  test.use({ viewport: { width: 960, height: 400 } });

  test("the page's icon is in sight, the button stays at the foot, and no scrollbar takes the icons' room", async ({
    page,
  }: {
    page: Page;
  }) => {
    const address: string = `${STATUS_PAGE_PATH}/delete`;

    await open(page, address);
    await collapse(page);

    const [list, icon, toggle] = (await boxesInOneFrame([
      listOf(page),
      entryAt(page, address),
      toggleOf(page),
    ])) as [FrameBox, FrameBox, FrameBox];
    const scroll: { hidden: number; scrollbar: number } = await listOf(
      page,
    ).evaluate((element: Element): { hidden: number; scrollbar: number } => {
      return {
        hidden: element.scrollHeight - element.clientHeight,
        scrollbar: (element as HTMLElement).offsetWidth - element.clientWidth,
      };
    });

    expect(scroll.hidden, "the rail is taller").toBeGreaterThan(0);
    expect(scroll.scrollbar).toBe(0);
    expect(icon.y).toBeGreaterThanOrEqual(list.y);
    expect(icon.y + icon.height).toBeLessThanOrEqual(list.y + list.height);
    expect(toggle.y).toBeGreaterThanOrEqual(list.y + list.height);
    expect(toggle.y + toggle.height).toBeLessThanOrEqual(400);
    // Its edge fades out over the icons scrolled out of sight.
    await expect(listOf(page)).toHaveAttribute("data-hidden-top", "true");
    await screenshot(page, "short-window");
  });
});

test.describe("under a finger", () => {
  test.use({
    viewport: { width: 1024, height: 768 },
    hasTouch: true,
    isMobile: true,
  });

  test("every icon has a finger's room, and a tap opens its page and leaves no name behind", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, SLO_PATH);
    await toggleOf(page).tap();
    await sideMenuAtRest(page);

    const entries: Array<Entry> = await entriesInSight(page);
    const targets: Array<FrameBox> = await boxesInOneFrame([
      ...entries.map((entry: Entry): Locator => {
        return entryAt(page, entry.address);
      }),
      toggleOf(page),
    ]);

    for (const target of targets) {
      expect(target.width).toBeGreaterThanOrEqual(FINGER_ROOM);
      expect(target.height).toBeGreaterThanOrEqual(FINGER_ROOM);
    }

    await entryAt(page, INCIDENTS_PATH).tap();
    await expect(page.getByTestId("fixture-page")).toContainText("Incidents");
    await expect(page.getByRole("tooltip")).toHaveCount(0);
  });
});

test.describe("on a phone", () => {
  test("the page is as wide as ever, and has its menu's button from the start", async ({
    page,
  }: {
    page: Page;
  }) => {
    const widths: Array<number> = [];

    await noteMenus(page);

    for (const collapsed of [false, true]) {
      await page.setViewportSize({ width: 1280, height: 900 });
      await open(page, SLO_PATH);

      if (collapsed) {
        await collapse(page);
      }

      await page.setViewportSize({ width: 390, height: 844 });
      await open(page, SLO_PATH);
      expect(await menusSoFar(page)).toEqual(["phone"]);
      await expectNoSidewaysScroll(page);
      widths.push(
        (await boxesInOneFrame([page.getByTestId("fixture-page")]))[0]!.width,
      );
    }

    expect(widths[0]).toBeGreaterThan(300);
    expect(widths[1]).toBe(widths[0]);
  });

  test("a menu collapsed on the desktop still opens with its names", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, SLO_PATH);
    await collapse(page);

    await page.setViewportSize({ width: 390, height: 844 });
    await open(page, SLO_PATH);
    await expect(toggleOf(page)).toHaveCount(0);
    await page.getByTestId("mobile-sidemenu-toggle").click();

    const incidents: Locator = page.locator(`a[href='${INCIDENTS_PATH}']`);

    await expect(incidents.getByTestId("side-menu-item-title")).toBeVisible();
    expect(
      (
        await boxesInOneFrame([incidents.getByTestId("side-menu-item-title")])
      )[0]!.width,
    ).toBeGreaterThan(40);
    await screenshot(page, "phone-menu");
  });
});
