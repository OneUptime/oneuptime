import { expect, Locator, Page, test } from "@playwright/test";
import fs from "fs";
import path from "path";

/*
 * "Four of the five people on my rotation are the same green." - a
 * customer (#13789).
 *
 * The people of an on-call schedule in a browser, against the offline
 * fixture (OnCallPersonColors/Fixture): a daily rotation of five whose user
 * ids the old rule hashed into the customer's colours - four in one green,
 * one in fuchsia - and a second schedule of two. A page now colours its
 * people together (LayerUserColors), so:
 *
 *   - the Layers page draws the five in five colours, each the same on the
 *     layer card's avatars, the Final Schedule's blocks and its legend, with
 *     the words on each colour at 4.5:1 or more;
 *   - the schedule's Overview draws them in the same colours as its Layers
 *     page;
 *   - the Schedule Timeline draws all seven people, on both schedules, in
 *     seven colours, each person's bars in their legend dot's colour;
 *   - in dark mode too.
 *
 * Screenshots land in output/playwright/on-call-person-colors-ui/, named
 * *-synthetic.png because every record in them is fabricated.
 */

const PROJECT_ID: string = "10000000-0000-4000-8000-000000013789";
const PRIMARY_ID: string = "50000000-0000-4000-8000-000000000001";
const SCHEDULE_PATH: string = `/dashboard/${PROJECT_ID}/on-call-duty/schedules/${PRIMARY_ID}`;
const LAYERS_PATH: string = `${SCHEDULE_PATH}/layers`;
const TIMELINE_PATH: string = `/dashboard/${PROJECT_ID}/on-call-duty/schedule-timeline`;

// Wednesday of the week every page draws.
const NOW: Date = new Date("2026-12-09T10:00:00.000Z");

// The fixture's people, by their user ids.
const PEOPLE: Record<string, string> = {
  "30000000-0000-4000-8000-000000000003": "Alice Archer",
  "30000000-0000-4000-8000-000000000008": "Bobby Banks",
  "30000000-0000-4000-8000-00000000000e": "Catherine Cole",
  "30000000-0000-4000-8000-000000000012": "David Dunn",
  "30000000-0000-4000-8000-00000000002c": "Emory Evans",
  "30000000-0000-4000-8000-000000000001": "Frank Fisher",
  "30000000-0000-4000-8000-000000000004": "Grace Green",
};

// Primary on-call's rotation, in turn order.
const ROTATION: Array<string> = [
  "Alice Archer",
  "Bobby Banks",
  "Catherine Cole",
  "David Dunn",
  "Emory Evans",
];

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/on-call-person-colors-ui",
);

// WCAG 2.1's minimum for text (1.4.3).
const TEXT_CONTRAST: number = 4.5;

type Theme = "light" | "dark";

type Channels = [number, number, number];

// "rgb(208, 32, 16)" or "rgba(208, 32, 16, 0.6)": its red, green and blue.
function channelsOf(cssColor: string): Channels {
  const match: RegExpMatchArray | null = cssColor.match(
    /rgba?\((\d+),\s*(\d+),\s*(\d+)/,
  );

  if (!match) {
    throw new Error(`Not a colour: "${cssColor}"`);
  }

  return [Number(match[1]), Number(match[2]), Number(match[3])];
}

function hexOf(cssColor: string): string {
  return `#${channelsOf(cssColor)
    .map((channel: number): string => {
      return channel.toString(16).padStart(2, "0");
    })
    .join("")}`;
}

function luminanceOf(channels: Channels): number {
  const [red, green, blue] = channels.map((channel: number): number => {
    const value: number = channel / 255;
    return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  }) as Channels;

  return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
}

function contrastOf(first: string, second: string): number {
  const [lighter, darker] = [
    luminanceOf(channelsOf(first)),
    luminanceOf(channelsOf(second)),
  ].sort((a: number, b: number): number => {
    return b - a;
  }) as [number, number];

  return (lighter + 0.05) / (darker + 0.05);
}

async function open(page: Page, pagePath: string, theme: Theme): Promise<void> {
  await page.clock.setFixedTime(NOW);
  await page.goto(theme === "dark" ? `${pagePath}?theme=dark` : pagePath);
}

async function expectEveryReadModelled(page: Page): Promise<void> {
  expect(
    await page.evaluate((): unknown => {
      return (window as unknown as { __fixture: { unhandled: unknown } })
        .__fixture.unhandled;
    }),
  ).toEqual([]);
}

async function screenshot(page: Page, name: string): Promise<void> {
  fs.mkdirSync(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    fullPage: true,
  });
}

// Each person's colour on the Final Schedule's legend (as hex), by name.
async function finalScheduleLegend(
  page: Page,
): Promise<Record<string, string>> {
  const legend: Locator = page.getByTestId("final-schedule-legend");

  await expect(legend).toContainText(ROTATION[ROTATION.length - 1]!);

  const entries: Array<[string, string]> = await legend.evaluate(
    (element: HTMLElement): Array<[string, string]> => {
      return Array.from(element.children).flatMap(
        (entry: Element): Array<[string, string]> => {
          const dot: HTMLElement | null = entry.querySelector("span[style]");
          const name: string =
            entry.querySelector("span.font-medium")?.textContent || "";

          return dot && name
            ? [[name, window.getComputedStyle(dot).backgroundColor]]
            : [];
        },
      );
    },
  );

  return Object.fromEntries(
    entries.map(([name, color]: [string, string]): [string, string] => {
      return [name, hexOf(color)];
    }),
  );
}

interface Block {
  name: string;
  background: string;
  text: string;
}

// Every block of the Final Schedule's calendar: whose, its colour and its words'.
async function finalScheduleBlocks(page: Page): Promise<Array<Block>> {
  const blocks: Locator = page.getByTestId("layers-preview-calendar-event");

  await expect(blocks.first()).toBeVisible();

  const read: Array<{ userId: string; background: string; text: string }> =
    await blocks.evaluateAll(
      (
        buttons: Array<HTMLElement>,
      ): Array<{ userId: string; background: string; text: string }> => {
        return buttons.map((button: HTMLElement) => {
          const block: HTMLElement =
            (button.closest(".rbc-event") as HTMLElement | null) || button;

          return {
            userId: button.getAttribute("data-user-id") || "",
            background: window.getComputedStyle(block).backgroundColor,
            text: window.getComputedStyle(button).color,
          };
        });
      },
    );

  return read.map(
    (each: { userId: string; background: string; text: string }): Block => {
      return {
        name: PEOPLE[each.userId] || each.userId,
        background: each.background,
        text: each.text,
      };
    },
  );
}

// The layer card's avatars: whose initials, their colour and the initials'.
async function layerCardAvatars(page: Page): Promise<Array<Block>> {
  const initials: Record<string, string> = Object.fromEntries(
    ROTATION.map((name: string): [string, string] => {
      const [first, last] = name.split(" ") as [string, string];
      return [`${first[0]}${last[0]}`, name];
    }),
  );

  const read: Array<{ initials: string; background: string; text: string }> =
    await page
      .locator("span[style]")
      .filter({ hasText: /^[A-Z]{2}$/ })
      .evaluateAll(
        (
          spans: Array<HTMLElement>,
        ): Array<{ initials: string; background: string; text: string }> => {
          return spans.map((span: HTMLElement) => {
            const style: CSSStyleDeclaration = window.getComputedStyle(span);

            return {
              initials: (span.textContent || "").trim(),
              background: style.backgroundColor,
              text: style.color,
            };
          });
        },
      );

  return read
    .filter((each: { initials: string }): boolean => {
      return Boolean(initials[each.initials]);
    })
    .map(
      (each: { initials: string; background: string; text: string }): Block => {
        return {
          name: initials[each.initials]!,
          background: each.background,
          text: each.text,
        };
      },
    );
}

function expectPaintedAs(
  painted: Array<Block>,
  colors: Record<string, string>,
): void {
  for (const each of painted) {
    expect({ name: each.name, color: hexOf(each.background) }).toEqual({
      name: each.name,
      color: colors[each.name],
    });
    expect({
      name: each.name,
      readable: contrastOf(each.background, each.text) >= TEXT_CONTRAST,
    }).toEqual({ name: each.name, readable: true });
  }
}

for (const theme of ["light", "dark"] as Array<Theme>) {
  test.describe(`in the ${theme} theme`, () => {
    test("the Layers page draws the five people of the rotation in five colours, the same on every card", async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, LAYERS_PATH, theme);

      const colors: Record<string, string> = await finalScheduleLegend(page);

      expect(Object.keys(colors).sort()).toEqual([...ROTATION].sort());
      expect(new Set(Object.values(colors)).size).toBe(ROTATION.length);

      const blocks: Array<Block> = await finalScheduleBlocks(page);

      // A week of a daily rotation: every one of the five has a block.
      expect(
        new Set(
          blocks.map((block: Block): string => {
            return block.name;
          }),
        ).size,
      ).toBe(ROTATION.length);
      expectPaintedAs(blocks, colors);

      const avatars: Array<Block> = await layerCardAvatars(page);

      expect(avatars.length).toBeGreaterThanOrEqual(ROTATION.length);
      expectPaintedAs(avatars, colors);

      await expectEveryReadModelled(page);
      await screenshot(page, `layers-${theme}`);
    });

    test("the Overview draws the rotation in the same colours as the Layers page", async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, LAYERS_PATH, theme);
      const onLayers: Record<string, string> = await finalScheduleLegend(page);

      await open(page, SCHEDULE_PATH, theme);
      const onOverview: Record<string, string> =
        await finalScheduleLegend(page);

      expect(onOverview).toEqual(onLayers);
      expectPaintedAs(await finalScheduleBlocks(page), onOverview);

      await expectEveryReadModelled(page);
      await screenshot(page, `overview-${theme}`);
    });

    test("the Schedule Timeline draws everyone on every schedule in a colour of their own", async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, TIMELINE_PATH, theme);

      const chips: Locator = page.getByTestId("timeline-person");

      await expect(chips).toHaveCount(Object.keys(PEOPLE).length);

      const legend: Array<[string, string]> = await chips.evaluateAll(
        (elements: Array<HTMLElement>): Array<[string, string]> => {
          return elements.map((element: HTMLElement): [string, string] => {
            const dot: HTMLElement | null =
              element.querySelector("span[style]");

            return [
              element.getAttribute("data-user-id") || "",
              dot ? window.getComputedStyle(dot).backgroundColor : "",
            ];
          });
        },
      );
      const colors: Record<string, string> = Object.fromEntries(
        legend.map(([userId, color]: [string, string]): [string, string] => {
          return [userId, hexOf(color)];
        }),
      );

      expect(new Set(Object.values(colors)).size).toBe(
        Object.keys(PEOPLE).length,
      );

      // Each bar edged in its person's legend colour.
      const bars: Array<[string, string]> = await page
        .getByTestId("timeline-shift-bar")
        .evaluateAll(
          (elements: Array<HTMLElement>): Array<[string, string]> => {
            return elements.map((element: HTMLElement): [string, string] => {
              return [
                element.getAttribute("data-user-id") || "",
                window.getComputedStyle(element).borderLeftColor,
              ];
            });
          },
        );

      expect(bars.length).toBeGreaterThan(Object.keys(PEOPLE).length);

      for (const [userId, color] of bars) {
        expect({ who: PEOPLE[userId], color: hexOf(color) }).toEqual({
          who: PEOPLE[userId],
          color: colors[userId],
        });
      }

      await expectEveryReadModelled(page);
      await screenshot(page, `timeline-${theme}`);
    });
  });
}
