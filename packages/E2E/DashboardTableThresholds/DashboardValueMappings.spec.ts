import { expect, Locator, Page, test, TestInfo } from "@playwright/test";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import {
  FixtureRecord,
  MonitorState,
  atDesktopOnly,
  channelsOf,
  enterEditMode,
  german,
  keepToTheFixture,
  lowContrastTextsIn,
  press,
  record,
  shoot,
  widgetTitled,
} from "./FixturePage";

/*
 * Numbers said in words and colors (issues #16498 and #22006), in a real
 * browser, on both of a dashboard's surfaces, on the fixture's second
 * dashboard ("Firewall ports", Fixture/PortsBoard.js). See README.md.
 *
 * What the two customers asked for:
 *
 *   - an interface's utilisation green, yellow or orange by its range, DOWN
 *     in red at 101, UNKNOWN in gray when nothing comes in: in a Value
 *     widget, and in a column of either table;
 *   - a widget red, with the monitor's status, while the interface's monitor
 *     is down, the number and the graph still there, and as it was again by
 *     itself once the monitor recovers;
 *   - a Data Source table's columns named, hidden, moved and rounded, a
 *     hidden one still sorting it, and the public page's server told none of
 *     what is hidden.
 */

const PROJECT_ID: string = "10000000-0000-4000-8000-000000005231";
const DASHBOARD_ID: string = "db000000-0000-4000-8000-000000022006";
const MONITOR_ID: string = "a0000000-0000-4000-8000-000000022006";

const APP_PATH: string = `/dashboard/${PROJECT_ID}/dashboards/${DASHBOARD_ID}`;
const PUBLIC_PATH: string = `/public-dashboard/${DASHBOARD_ID}`;

// The widgets of Fixture/PortsBoard.js, by their ids.
const widgetId: (index: string) => string = (index: string): string => {
  return `c0000000-0000-4000-8000-000022006a${index}`;
};

const WAN_1: string = widgetId("01");
const WAN_2: string = widgetId("02");
const DMZ: string = widgetId("03");
const GUEST: string = widgetId("04");
const UPLINK: string = widgetId("05");
const BATTERY: string = widgetId("06");
const THROUGHPUT: string = widgetId("07");
const LATENCY: string = widgetId("08");
const PORTS: string = widgetId("09");
const LINKS: string = widgetId("10");
const SAVED: string = widgetId("11");
const FRESH: string = widgetId("12");

const EVERY_WIDGET: Array<string> = [
  WAN_1,
  WAN_2,
  DMZ,
  GUEST,
  UPLINK,
  BATTERY,
  THROUGHPUT,
  LATENCY,
  PORTS,
  LINKS,
  SAVED,
  FRESH,
];

// The name that ?names=long gives one device: more than 16rem of it.
const LONG_DEVICE: string =
  "fw-edge-02-standby-power-supply-monitoring-eu-west-1";

const numberOf: (scope: Page | Locator) => Locator = (
  scope: Page | Locator,
): Locator => {
  return scope.getByTestId("value-widget-number");
};

const valueOf: (page: Page, id: string) => Locator = (
  page: Page,
  id: string,
): Locator => {
  return numberOf(widgetTitled(page, id));
};

const statusOf: (page: Page, id: string) => Locator = (
  page: Page,
  id: string,
): Locator => {
  return widgetTitled(page, id).getByTestId("dashboard-followed-status");
};

// A table's header names, as they are written.
const headersOf: (scope: Locator) => Promise<Array<string>> = async (
  scope: Locator,
): Promise<Array<string>> => {
  return (await scope.locator("thead th").allTextContents()).map(
    (text: string): string => {
      return text.trim();
    },
  );
};

const rowsOf: (scope: Locator) => Promise<Array<Array<string>>> = async (
  scope: Locator,
): Promise<Array<Array<string>>> => {
  return scope.locator("tbody tr").evaluateAll((rows: Array<Element>) => {
    return rows.map((row: Element): Array<string> => {
      return Array.from(row.querySelectorAll("td")).map(
        (cell: Element): string => {
          return (cell.textContent || "").trim();
        },
      );
    });
  });
};

interface DrawnWords {
  text: string;
  // How many lines they are drawn on.
  lines: number;
  // The parts of them, between spaces and hyphens, begun on one line and
  // ended on the next.
  broken: Array<string>;
  // Whether some of them are left out.
  isCut: boolean;
  // How wide their box is, in pixels.
  width: number;
  // What their cell says under the pointer.
  title: string | null;
}

// How a table draws the words of each of its body's cells.
const wordsDrawnIn: (scope: Locator) => Promise<Array<DrawnWords>> = async (
  scope: Locator,
): Promise<Array<DrawnWords>> => {
  return scope
    .locator("tbody td")
    .evaluateAll((cells: Array<Element>): Array<DrawnWords> => {
      const linesOf: (node: Node, from: number, to: number) => number = (
        node: Node,
        from: number,
        to: number,
      ): number => {
        const range: Range = document.createRange();
        range.setStart(node, from);
        range.setEnd(node, to);

        return new Set(
          Array.from(range.getClientRects()).map((rect: DOMRect): number => {
            return Math.round(rect.top);
          }),
        ).size;
      };

      return cells.map((cell: Element): DrawnWords => {
        const words: Node = document
          .createTreeWalker(cell, NodeFilter.SHOW_TEXT)
          .nextNode()!;
        const text: string = words.textContent || "";
        const box: Element = words.parentElement!;

        return {
          text: text,
          lines: linesOf(words, 0, text.length),
          broken: Array.from(text.matchAll(/[^\s-]+/g))
            .filter((part: RegExpMatchArray): boolean => {
              const from: number = part.index || 0;

              return linesOf(words, from, from + part[0].length) > 1;
            })
            .map((part: RegExpMatchArray): string => {
              return part[0];
            }),
          isCut:
            box.scrollHeight > box.clientHeight + 1 ||
            box.scrollWidth > box.clientWidth + 1,
          width: box.clientWidth,
          title: cell.getAttribute("title"),
        };
      });
    });
};

type Hue = "green" | "yellow" | "orange" | "red" | "gray";

/*
 * What a computed color is called: by its hue, whatever its shade, so that a
 * text drawn darker to be read is still the color someone picked.
 */
const hueOf: (color: string) => Hue = (color: string): Hue => {
  const [red, green, blue] = channelsOf(color) as [number, number, number];
  const most: number = Math.max(red, green, blue);
  const least: number = Math.min(red, green, blue);

  if (most - least < 40) {
    return "gray";
  }

  if (most === green) {
    return "green";
  }

  const warmth: number = (green - least) / (most - least);

  return warmth > 0.7 ? "yellow" : warmth > 0.25 ? "orange" : "red";
};

const hueOfText: (target: Locator) => Promise<Hue> = async (
  target: Locator,
): Promise<Hue> => {
  return hueOf(
    await target.evaluate((element: Element): string => {
      return getComputedStyle(element).color;
    }),
  );
};

const boardDrawn: (page: Page) => Promise<void> = async (
  page: Page,
): Promise<void> => {
  for (const id of [WAN_1, WAN_2, DMZ, GUEST, UPLINK, BATTERY]) {
    await expect(valueOf(page, id), id).toBeVisible({ timeout: 60000 });
  }

  for (const id of [PORTS, LINKS, SAVED, FRESH]) {
    await expect(
      widgetTitled(page, id).locator("tbody tr").first(),
      id,
    ).toBeVisible({ timeout: 60000 });
  }

  for (const id of [THROUGHPUT, LATENCY]) {
    await expect(
      widgetTitled(page, id).locator("svg.recharts-surface").first(),
      id,
    ).toBeVisible({ timeout: 60000 });
  }
};

const openApp: (page: Page, search?: string) => Promise<void> = async (
  page: Page,
  search?: string,
): Promise<void> => {
  await page.goto(`${APP_PATH}${search || ""}`);
  await boardDrawn(page);
};

const openPublic: (page: Page, search?: string) => Promise<void> = async (
  page: Page,
  search?: string,
): Promise<void> => {
  await page.goto(`${PUBLIC_PATH}${search || ""}`);
  await boardDrawn(page);
};

const setMonitor: (page: Page, state: MonitorState) => Promise<void> = async (
  page: Page,
  state: MonitorState,
): Promise<void> => {
  await page.evaluate((next: MonitorState): void => {
    window.__dashboardTableThresholdsFixture?.setMonitor?.(next);
  }, state);
};

/*
 * A widget off the screen reads again when it is seen (#12438), and on a
 * phone, which stacks them, most are.
 */
const seen: (page: Page, id: string) => Promise<void> = async (
  page: Page,
  id: string,
): Promise<void> => {
  await widgetTitled(page, id).scrollIntoViewIfNeeded();
};

// A click on a widget while its dashboard is edited opens its settings.
const openSettings: (page: Page, id: string) => Promise<Locator> = async (
  page: Page,
  id: string,
): Promise<Locator> => {
  await widgetTitled(page, id).scrollIntoViewIfNeeded();
  await widgetTitled(page, id).click({ position: { x: 12, y: 40 } });

  const modal: Locator = page.getByTestId("modal");

  await expect(modal).toBeVisible();

  return modal;
};

const openSection: (modal: Locator, name: string) => Promise<void> = async (
  modal: Locator,
  name: string,
): Promise<void> => {
  const header: Locator = modal.getByRole("button", { name: name }).first();

  if ((await header.getAttribute("aria-expanded")) !== "true") {
    await press(header);
  }
};

const pick: (
  page: Page,
  combobox: Locator,
  option: string,
) => Promise<void> = async (
  page: Page,
  combobox: Locator,
  option: string,
): Promise<void> => {
  await press(combobox);
  await press(page.getByRole("option", { name: option, exact: true }));
};

// The first small move of a drag, in pixels: the row is lifted within it.
const LIFTING_MOVE: number = 7;

/*
 * A row dragged by its grip onto another's place, the way a hand does it:
 * press, a first small move that lifts it, steps to the place, and a release
 * once the list has made room. While it is carried the grip stays under the
 * pointer, but for that first move, which was not yet a drag.
 */
const dragOnto: (
  page: Page,
  grip: Locator,
  onto: Locator,
) => Promise<void> = async (
  page: Page,
  grip: Locator,
  onto: Locator,
): Promise<void> => {
  await grip.scrollIntoViewIfNeeded();

  const [from, to] = (await boxesInOneFrame([grip, onto])) as [
    FrameBox,
    FrameBox,
  ];
  const x: number = from.x + from.width / 2;
  const start: number = from.y + from.height / 2;
  // Past the middle of the row whose place it takes.
  const end: number = to.y + to.height / 2 + (to.y < from.y ? -4 : 4);

  await page.mouse.move(x, start);
  await page.mouse.down();
  await page.mouse.move(x, start + LIFTING_MOVE, { steps: 4 });
  await page.mouse.move(x, end, { steps: 12 });
  await page.waitForTimeout(300);

  const [carried] = (await boxesInOneFrame([grip])) as [FrameBox];

  expect(Math.abs(carried.x + carried.width / 2 - x)).toBeLessThanOrEqual(1);
  expect(Math.abs(carried.y + carried.height / 2 - end)).toBeLessThanOrEqual(
    LIFTING_MOVE + 1,
  );

  await page.mouse.up();
  await page.waitForTimeout(400);
};

const gripIn: (row: Locator) => Locator = (row: Locator): Locator => {
  return row.getByRole("button", { name: /^Drag to reorder/ }).first();
};

const applyAndSave: (page: Page, modal: Locator) => Promise<void> = async (
  page: Page,
  modal: Locator,
): Promise<void> => {
  await press(modal.getByRole("button", { name: "Apply", exact: true }));
  await expect(modal).toHaveCount(0);
  await press(page.getByRole("button", { name: "Save Changes" }));
  await expect
    .poll(async (): Promise<number> => {
      return ((await record(page)).saves || []).length;
    })
    .toBe(1);
};

const savedArgumentsOf: (
  page: Page,
  id: string,
) => Promise<Record<string, unknown>> = async (
  page: Page,
  id: string,
): Promise<Record<string, unknown>> => {
  const saves: FixtureRecord["saves"] = (await record(page)).saves;
  const components: Array<Record<string, unknown>> = saves![0]!
    .dashboardViewConfig["components"] as Array<Record<string, unknown>>;
  const saved: Record<string, unknown> | undefined = components.find(
    (component: Record<string, unknown>): boolean => {
      return JSON.stringify(component["componentId"]).includes(id);
    },
  );

  expect(saved, `the saved widget ${id}`).toBeTruthy();

  return saved!["arguments"] as Record<string, unknown>;
};

keepToTheFixture();

test.describe("a number said in words and colors", () => {
  test("an interface is green, yellow, DOWN or UNKNOWN by its number, in a Value widget and in both tables", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openApp(page);

    // A range with a color alone keeps the number, in the range's color.
    await expect(valueOf(page, WAN_1)).toHaveText(/^42\.40\s?%$/);
    expect(await hueOfText(valueOf(page, WAN_1))).toBe("green");
    await expect(valueOf(page, WAN_2)).toHaveText(/^88\.20\s?%$/);
    expect(await hueOfText(valueOf(page, WAN_2))).toBe("yellow");

    // Words stand in the number's place, and say nothing of a trend.
    await expect(valueOf(page, DMZ)).toHaveText("DOWN");
    expect(await hueOfText(valueOf(page, DMZ))).toBe("red");
    await expect(valueOf(page, GUEST)).toHaveText("UNKNOWN");
    expect(await hueOfText(valueOf(page, GUEST))).toBe("gray");

    for (const id of [DMZ, GUEST]) {
      await expect(
        widgetTitled(page, id).getByTestId("value-widget-trend"),
      ).toHaveCount(0);
    }

    // Asked to, a widget keeps the number beside its words.
    await expect(valueOf(page, BATTERY)).toHaveText(/^On battery\s?1$/);

    const ports: Locator = widgetTitled(page, PORTS);

    expect(await headersOf(ports)).toEqual(["Interface", "In use"]);
    expect(await rowsOf(ports)).toEqual([
      ["dmz", "DOWN"],
      ["uplink", "63.1%"],
      ["wan1", "42.4%"],
      ["wan2", "88.2%"],
    ]);

    const hues: Array<Hue> = [];

    for (const text of ["DOWN", "63.1%", "42.4%", "88.2%"]) {
      hues.push(await hueOfText(ports.getByText(text, { exact: true })));
    }

    expect(hues).toEqual(["red", "green", "green", "yellow"]);

    // The number behind the word, one hover away.
    await expect(
      ports.locator("td").filter({ hasText: "DOWN" }),
    ).toHaveAttribute("title", "101.0%");

    await shoot(page, testInfo, "ports-board");
  });

  test("every word stays inside its widget, and is legible", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openApp(page);

    for (const id of [WAN_1, WAN_2, DMZ, GUEST, UPLINK, BATTERY]) {
      const [widgetBox, wordsBox] = (await boxesInOneFrame([
        widgetTitled(page, id),
        valueOf(page, id),
      ])) as [FrameBox, FrameBox];

      expect(wordsBox.x, id).toBeGreaterThanOrEqual(widgetBox.x);
      expect(wordsBox.x + wordsBox.width, id).toBeLessThanOrEqual(
        widgetBox.x + widgetBox.width,
      );
    }

    for (const id of EVERY_WIDGET) {
      expect(await lowContrastTextsIn(widgetTitled(page, id)), id).toEqual([]);
    }
  });

  test("in the dark theme each color is still itself, and every word legible", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openApp(page, "?theme=dark");

    expect(await hueOfText(valueOf(page, WAN_1))).toBe("green");
    expect(await hueOfText(valueOf(page, WAN_2))).toBe("yellow");
    expect(await hueOfText(valueOf(page, DMZ))).toBe("red");
    expect(await hueOfText(valueOf(page, GUEST))).toBe("gray");

    for (const id of EVERY_WIDGET) {
      expect(await lowContrastTextsIn(widgetTitled(page, id)), id).toEqual([]);
    }

    await shoot(page, testInfo, "ports-board-dark");
  });
});

test.describe("a widget that follows a monitor", () => {
  test("says the monitor's status while it is down, beside its number, and goes back by itself when it recovers", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openApp(page, "?monitor=down");

    await expect(valueOf(page, UPLINK)).toHaveText(/^Offline\s?63\.10%$/);
    expect(await hueOfText(valueOf(page, UPLINK))).toBe("red");

    // The history is still there, with the status beside its title.
    for (const id of [THROUGHPUT, LATENCY]) {
      await expect(statusOf(page, id)).toHaveText("Offline");
      expect(await hueOfText(statusOf(page, id))).toBe("red");
    }

    // Where the lines stand inside their widget, whatever the page scrolled.
    const plotOf: () => Promise<{
      top: number;
      height: number;
    }> = async (): Promise<{ top: number; height: number }> => {
      const widget: Locator = widgetTitled(page, THROUGHPUT);
      const [frame, plot] = (await boxesInOneFrame([
        widget,
        widget.locator("svg.recharts-surface").first(),
      ])) as [FrameBox, FrameBox];

      return { top: plot.y - frame.y, height: plot.height };
    };
    const before: { top: number; height: number } = await plotOf();

    await shoot(page, testInfo, "monitor-down", widgetTitled(page, UPLINK));

    await setMonitor(page, "up");
    await press(page.getByRole("button", { name: "Refresh now" }));

    await seen(page, UPLINK);
    await expect(valueOf(page, UPLINK)).toHaveText(/^63\.10\s?%$/);
    expect(await hueOfText(valueOf(page, UPLINK))).toBe("gray");

    for (const id of [LATENCY, THROUGHPUT]) {
      await seen(page, id);
      await expect(statusOf(page, id)).toHaveCount(0);
    }

    // The chart does not jump as the status comes and goes.
    expect(await plotOf()).toEqual(before);

    await setMonitor(page, "down");
    await press(page.getByRole("button", { name: "Refresh now" }));
    await seen(page, LATENCY);
    await expect(statusOf(page, LATENCY)).toHaveText("Offline");
    await seen(page, UPLINK);
    await expect(valueOf(page, UPLINK)).toHaveText(/^Offline/);
  });

  test("shows its number when the monitor cannot be read, and keeps a status it has read", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openApp(page, "?monitor=unread");

    await expect(valueOf(page, UPLINK)).toHaveText(/^63\.10\s?%$/);
    await expect(statusOf(page, THROUGHPUT)).toHaveCount(0);

    await setMonitor(page, "down");
    await press(page.getByRole("button", { name: "Refresh now" }));

    await seen(page, UPLINK);
    await expect(valueOf(page, UPLINK)).toHaveText(/^Offline/);

    // A read that fails does not turn a red widget back.
    const reads: number = (await record(page)).monitorReads || 0;

    await setMonitor(page, "unread");
    await press(page.getByRole("button", { name: "Refresh now" }));
    await seen(page, UPLINK);
    await expect
      .poll(async (): Promise<number> => {
        return (await record(page)).monitorReads || 0;
      })
      .toBeGreaterThan(reads);
    await expect(valueOf(page, UPLINK)).toHaveText(/^Offline/);
  });

  test("says it in the reader's words", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openApp(page, "?lang=fa");

    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    await expect(statusOf(page, THROUGHPUT)).toHaveText("آفلاین");
    await expect(valueOf(page, UPLINK)).toContainText("آفلاین");
    // The words someone wrote stay theirs.
    await expect(valueOf(page, DMZ)).toHaveText("DOWN");

    await shoot(page, testInfo, "ports-board-fa");
  });
});

test.describe("a Data Source table's columns", () => {
  test("are named, moved, rounded and hidden as its settings say, a hidden one still sorting it", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openApp(page);

    const links: Locator = widgetTitled(page, LINKS);

    expect(await headersOf(links)).toEqual(["Port", "device", "In use"]);
    // By site, which it does not show: Athens, Berlin, Berlin, Madrid, Madrid.
    expect(await rowsOf(links)).toEqual([
      ["uplink", "fw-edge-02", "97.1%"],
      ["wan2", "fw-edge-01", "88.2%"],
      ["guest", "fw-core-01", "UNKNOWN"],
      ["wan1", "fw-edge-01", "42.4%"],
      ["dmz", "fw-core-01", "DOWN"],
    ]);

    // One saved before columns had settings looks as it did.
    expect(await headersOf(widgetTitled(page, SAVED))).toEqual([
      "device",
      "interface",
      "site",
      "value",
      "timestamp",
    ]);
    expect((await rowsOf(widgetTitled(page, SAVED)))[0]!.slice(0, 4)).toEqual([
      "fw-edge-01",
      "wan1",
      "Madrid",
      "42.4231",
    ]);

    // One added now leaves out the moment its query ran at.
    expect(await headersOf(widgetTitled(page, FRESH))).toEqual([
      "device",
      "interface",
      "site",
      "value",
    ]);

    await shoot(page, testInfo, "links", links);
  });

  test("on a Persian board an English name stands under its column's own name", async ({
    page,
  }: {
    page: Page;
  }) => {
    atDesktopOnly();
    await openApp(page, "?lang=fa");

    // Where a line's words begin: right to left, at its right.
    const startOf: (target: Locator) => Promise<number> = async (
      target: Locator,
    ): Promise<number> => {
      return target.evaluate((element: Element): number => {
        const range: Range = document.createRange();
        range.selectNodeContents(
          document.createTreeWalker(element, NodeFilter.SHOW_TEXT).nextNode()!,
        );
        return range.getBoundingClientRect().right;
      });
    };
    const table: Locator = widgetTitled(page, SAVED).locator("table");

    await expect(table.locator("tbody tr").first()).toContainText("wan1");
    expect(
      Math.abs(
        (await startOf(table.locator("thead th").nth(1))) -
          (await startOf(
            table.locator("tbody tr").first().locator("td").nth(1),
          )),
      ),
    ).toBeLessThanOrEqual(2);
  });

  test("are hidden, renamed, moved and mapped in its settings, drawn as they change, and kept", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    atDesktopOnly();
    await openApp(page);
    await enterEditMode(page);

    const modal: Locator = await openSettings(page, FRESH);
    const preview: Locator = modal.locator("table");
    const list: Locator = modal.getByTestId("data-source-table-columns");
    const columnRow: (key: string) => Locator = (key: string): Locator => {
      return list.locator(`[data-column="${key}"]`);
    };

    await expect(list.getByTestId("data-source-table-column")).toHaveCount(5);
    // The moment the query ran at is on the list, and not in the table.
    await expect(
      columnRow("timestamp").getByRole("checkbox"),
    ).not.toBeChecked();
    expect(await headersOf(preview)).toEqual([
      "device",
      "interface",
      "site",
      "value",
    ]);

    // Hidden.
    await press(columnRow("site").getByRole("checkbox"));
    await expect
      .poll(async (): Promise<Array<string>> => {
        return headersOf(preview);
      })
      .toEqual(["device", "interface", "value"]);

    // Named.
    await press(
      columnRow("interface").getByRole("button", { name: "interface" }).last(),
    );
    await columnRow("interface").getByLabel("Column header").fill("Port");
    await expect
      .poll(async (): Promise<Array<string>> => {
        return headersOf(preview);
      })
      .toEqual(["device", "Port", "value"]);

    // Moved, by the keyboard: the grip, one up.
    const grip: Locator = columnRow("interface").getByRole("button", {
      name: /^Drag to reorder/,
    });

    await grip.focus();
    await page.keyboard.press("Space");
    await page.keyboard.press("ArrowUp");
    await page.keyboard.press("Space");
    await expect
      .poll(async (): Promise<Array<string>> => {
        return headersOf(preview);
      })
      .toEqual(["Port", "device", "value"]);

    // Rounded, in its unit, and said in words.
    await press(
      columnRow("value").getByRole("button", { name: "value" }).last(),
    );
    await columnRow("value").getByLabel("Decimals").fill("1");
    await columnRow("value").getByLabel("Unit").fill("%");
    await expect(preview.getByText("42.4%", { exact: true })).toBeVisible();

    await press(
      columnRow("value").getByRole("button", { name: "Add Value Mapping" }),
    );
    await columnRow("value").getByLabel("Value", { exact: true }).fill("101");
    await columnRow("value").getByLabel("Text", { exact: true }).fill("DOWN");
    await expect(preview.getByText("DOWN", { exact: true })).toBeVisible();

    await shoot(page, testInfo, "settings-columns", modal);

    await applyAndSave(page, modal);

    expect(await savedArgumentsOf(page, FRESH)).toMatchObject({
      tableTitle: "Added now",
      columns: [
        { key: "interface", header: "Port" },
        { key: "device" },
        { key: "site", isHidden: true },
        {
          key: "value",
          decimals: 1,
          unit: "%",
          valueMappings: {
            mappings: [{ match: "Value", value: "101", text: "DOWN" }],
          },
        },
        { key: "timestamp", isHidden: true },
      ],
    });
    // The table that was saved before is not rewritten by the way.
    expect((await savedArgumentsOf(page, SAVED))["columns"]).toBeUndefined();

    // Everyone opens it so.
    await page.reload();
    await boardDrawn(page);
    expect(await headersOf(widgetTitled(page, FRESH))).toEqual([
      "Port",
      "device",
      "value",
    ]);
    await expect(
      widgetTitled(page, FRESH).getByText("DOWN", { exact: true }),
    ).toBeVisible();
  });

  /*
   * A column's mappings are a list to drag in a card of a list to drag: each
   * grip moves the rows of its own.
   */
  test("the mappings of a column are put in order inside its card, and the column stays where it is", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    atDesktopOnly();
    await openApp(page);
    await enterEditMode(page);

    const modal: Locator = await openSettings(page, LINKS);
    const list: Locator = modal.getByTestId("data-source-table-columns");
    const keysInOrder: () => Promise<Array<string | null>> = async (): Promise<
      Array<string | null>
    > => {
      return list
        .getByTestId("data-source-table-column")
        .evaluateAll((columns: Array<Element>): Array<string | null> => {
          return columns.map((column: Element): string | null => {
            return column.getAttribute("data-column");
          });
        });
    };
    const before: Array<string | null> = await keysInOrder();
    const card: Locator = list.locator('[data-column="value"]');

    await press(
      card.getByRole("button", { name: /value|utilization/i }).last(),
    );

    const rows: Locator = card.getByTestId("value-mapping-row");

    await expect(rows).toHaveCount(5);
    await expect(rows.nth(3)).toHaveAttribute("data-match", "Value");
    await dragOnto(page, gripIn(rows.nth(3)), gripIn(rows.nth(0)));
    await expect(rows.nth(0)).toHaveAttribute("data-match", "Value");
    expect(await keysInOrder()).toEqual(before);
    await shoot(page, testInfo, "settings-column-mappings-order", card);

    // The column itself, by its own grip, takes its card along.
    await dragOnto(
      page,
      gripIn(card),
      gripIn(list.getByTestId("data-source-table-column").first()),
    );
    expect(await keysInOrder()).toEqual([
      "value",
      ...before.filter((key: string | null): boolean => {
        return key !== "value";
      }),
    ]);
    await expect(rows.nth(0)).toHaveAttribute("data-match", "Value");
    await expect(rows).toHaveCount(5);
  });

  test("are never all hidden: the last one shown cannot be unticked", async ({
    page,
  }: {
    page: Page;
  }) => {
    atDesktopOnly();
    await openApp(page);
    await enterEditMode(page);

    const modal: Locator = await openSettings(page, FRESH);
    const list: Locator = modal.getByTestId("data-source-table-columns");

    for (const key of ["device", "interface", "site"]) {
      await press(list.locator(`[data-column="${key}"]`).getByRole("checkbox"));
    }

    await expect(
      list.locator('[data-column="value"]').getByRole("checkbox"),
    ).toBeDisabled();
    expect(await headersOf(modal.locator("table"))).toEqual(["value"]);
  });
});

/*
 * "fw-edge-01" and "fw-edge-02" both read "fw-edg..." on a phone, and
 * "Madrid" was broken into "Mad" and "rid", in a table that scrolls
 * sideways anyway.
 */
test.describe("a table's words", () => {
  test("are whole and unbroken in a table that scrolls: only what is past 16rem is cut, and is under the pointer", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openApp(page, "?names=long");

    const saved: Locator = widgetTitled(page, SAVED);

    // Its columns take more than the widget has: they could have given way.
    expect(
      await saved.locator("table").evaluate((table: Element): boolean => {
        const box: Element = table.parentElement!;

        return box.scrollWidth > box.clientWidth;
      }),
    ).toBe(true);

    for (const id of [PORTS, LINKS, SAVED, FRESH]) {
      const drawn: Array<DrawnWords> = (
        await wordsDrawnIn(widgetTitled(page, id))
      ).filter((words: DrawnWords): boolean => {
        return words.text !== LONG_DEVICE;
      });

      expect(drawn.length, id).toBeGreaterThanOrEqual(8);
      expect(
        drawn.filter((words: DrawnWords): boolean => {
          return words.isCut || words.lines > 1 || words.broken.length > 0;
        }),
        id,
      ).toEqual([]);
    }

    const long: DrawnWords = (await wordsDrawnIn(saved)).find(
      (words: DrawnWords): boolean => {
        return words.text === LONG_DEVICE;
      },
    )!;

    if (testInfo.project.use.isMobile) {
      // One line a row: 16rem of it.
      expect(long).toMatchObject({
        isCut: true,
        width: 256,
        title: LONG_DEVICE,
      });
    } else {
      // On the lines it takes, from one hyphen to another.
      expect(long).toMatchObject({ isCut: false, broken: [] });
      expect(long.lines).toBeGreaterThan(1);
    }

    await shoot(page, testInfo, "long-device", saved);
  });

  test("take the room that someone gives their column, wider or narrower than their own", async ({
    page,
  }: {
    page: Page;
  }) => {
    atDesktopOnly();
    await openApp(page, "?names=long");

    const fresh: Locator = widgetTitled(page, FRESH);
    const edge: Locator = fresh
      .getByTestId("table-column-resize-handle")
      .first();
    const longDevice: () => Promise<DrawnWords> =
      async (): Promise<DrawnWords> => {
        return (await wordsDrawnIn(fresh)).find(
          (words: DrawnWords): boolean => {
            return words.text === LONG_DEVICE;
          },
        )!;
      };

    expect((await longDevice()).lines).toBeGreaterThan(1);

    // A double-click on its edge: the widest name whole, on one line.
    await edge.scrollIntoViewIfNeeded();
    await edge.dblclick();
    await expect
      .poll(async (): Promise<number> => {
        return (await longDevice()).lines;
      })
      .toBe(1);
    expect((await longDevice()).width).toBeGreaterThan(256);

    // As narrow as it goes: a row's name keeps 10rem.
    await edge.focus();
    await page.keyboard.press("Home");
    await expect
      .poll(async (): Promise<number> => {
        return (await longDevice()).width;
      })
      .toBe(160);
    expect(await longDevice()).toMatchObject({ isCut: false, broken: [] });
  });
});

test.describe("a Value widget's settings", () => {
  test("a range with a color, and a monitor to follow: drawn as they change, and kept", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    atDesktopOnly();
    await openApp(page);
    await enterEditMode(page);

    const modal: Locator = await openSettings(page, WAN_1);

    await openSection(modal, "Value Mappings");

    const editor: Locator = modal.getByTestId("value-mappings-editor");

    await expect(editor.getByTestId("value-mapping-row")).toHaveCount(5);

    // Take them out, down to none, and begin again.
    for (let left: number = 5; left > 0; left--) {
      await press(
        editor.getByRole("button", { name: "Remove", exact: true }).first(),
      );
      await expect(editor.getByTestId("value-mapping-row")).toHaveCount(
        left - 1,
      );
    }

    await press(editor.getByRole("button", { name: "Add Value Mapping" }));
    await pick(page, editor.getByRole("combobox"), "Range");
    await editor.getByLabel("Minimum").fill("40");
    await editor.getByLabel("Maximum").fill("50");
    // Nothing to show yet: the line says so.
    await expect(editor).toContainText("Add a text or a color to show.");
    await editor.getByLabel("Text", { exact: true }).fill("Busy");
    await expect(editor).not.toContainText("Add a text or a color to show.");
    await expect(numberOf(modal)).toHaveText("Busy");

    // And the number beside it.
    await press(editor.getByRole("switch"));
    await expect(numberOf(modal)).toHaveText(/^Busy\s?42\.40%$/);

    // The monitor, down now, has the first word.
    await openSection(modal, "Monitor Status");
    await pick(
      page,
      modal.getByRole("combobox", { name: "Select a monitor" }),
      "Core uplink",
    );
    await expect(numberOf(modal)).toHaveText(/^Offline\s?42\.40%$/);

    await shoot(page, testInfo, "settings-value", modal);

    await applyAndSave(page, modal);

    const saved: Record<string, unknown> = await savedArgumentsOf(page, WAN_1);

    expect(saved["valueMappings"]).toEqual({
      mappings: [{ match: "Range", from: 40, to: 50, text: "Busy" }],
      isValueShown: true,
    });
    expect(JSON.stringify(saved["statusMonitorId"])).toContain(MONITOR_ID);

    await page.reload();
    await boardDrawn(page);
    await expect(valueOf(page, WAN_1)).toHaveText(/^Offline\s?42\.40%$/);
    await setMonitor(page, "up");
    await press(page.getByRole("button", { name: "Refresh now" }));
    await expect(valueOf(page, WAN_1)).toHaveText(/^Busy\s?42\.40%$/);
  });

  /*
   * Of two that fit a value the first in the list wins, so the order is
   * someone's to set: by dragging, as every list in the product.
   */
  test("the first in the list that fits wins, and a rule dragged to the top is the first", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    atDesktopOnly();
    await openApp(page);
    await enterEditMode(page);

    const modal: Locator = await openSettings(page, WAN_1);

    await openSection(modal, "Value Mappings");

    const editor: Locator = modal.getByTestId("value-mappings-editor");
    const rows: Locator = editor.getByTestId("value-mapping-row");
    const order: Locator = editor.getByTestId("value-mapping-order");

    // 80 ends one range and begins the next: which one has it is said.
    await expect(order).toHaveText(
      "When two fit the same value, the first in the list wins.",
    );

    // "Busy" from 40 to 50 comes last, after the green of 0 to 80.
    await press(editor.getByRole("button", { name: "Add Value Mapping" }));
    await expect(rows).toHaveCount(6);
    await pick(page, rows.last().getByRole("combobox"), "Range");
    await rows.last().getByLabel("Minimum").fill("40");
    await rows.last().getByLabel("Maximum").fill("50");
    await rows.last().getByLabel("Text", { exact: true }).fill("Busy");
    await expect(numberOf(modal)).toHaveText("42.40%");
    expect(await hueOfText(numberOf(modal))).toBe("green");

    await dragOnto(page, gripIn(rows.nth(5)), gripIn(rows.nth(0)));
    await expect(rows.first().getByLabel("Text", { exact: true })).toHaveValue(
      "Busy",
    );
    await expect(numberOf(modal)).toHaveText("Busy");
    await shoot(page, testInfo, "settings-mappings-order", editor);

    // And one place down again: the green range has the value back.
    await dragOnto(page, gripIn(rows.nth(0)), gripIn(rows.nth(1)));
    await expect(rows.nth(1).getByLabel("Text", { exact: true })).toHaveValue(
      "Busy",
    );
    await expect(numberOf(modal)).toHaveText("42.40%");

    await dragOnto(page, gripIn(rows.nth(1)), gripIn(rows.nth(0)));
    await expect(numberOf(modal)).toHaveText("Busy");
    await applyAndSave(page, modal);

    const saved: { mappings: Array<Record<string, unknown>> } = (
      await savedArgumentsOf(page, WAN_1)
    )["valueMappings"] as { mappings: Array<Record<string, unknown>> };

    expect(saved.mappings).toHaveLength(6);
    expect(saved.mappings[0]).toEqual({
      match: "Range",
      from: 40,
      to: 50,
      text: "Busy",
    });
    expect(saved.mappings[1]).toMatchObject({ from: 0, to: 80 });

    await page.reload();
    await boardDrawn(page);
    await expect(valueOf(page, WAN_1)).toHaveText("Busy");
  });

  test("fit a window 390px wide, in German and in the dark theme too, and are legible", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    atDesktopOnly();
    await openApp(page, "?lang=de&theme=dark");
    await enterEditMode(page, german);

    const modal: Locator = await openSettings(page, WAN_1);

    await openSection(modal, german("Value Mappings"));

    const editor: Locator = modal.getByTestId("value-mappings-editor");

    await expect(editor).toContainText(german("Range (of values)"));
    await expect(editor).toContainText(german("Add Value Mapping"));
    expect(await lowContrastTextsIn(editor)).toEqual([]);

    // Each pick is drawn whole: "Keine Daten", not "Keine D...".
    expect(
      await editor
        .getByTestId("value-mapping-row")
        .evaluateAll((rows: Array<Element>): Array<string> => {
          return rows
            .map((row: Element): Element => {
              return row.querySelector('[class*="singleValue"]')!;
            })
            .filter((value: Element): boolean => {
              return value.scrollWidth > value.clientWidth;
            })
            .map((value: Element): string => {
              return value.textContent || "";
            });
        }),
    ).toEqual([]);

    await page.setViewportSize({ width: 390, height: 844 });
    await editor.scrollIntoViewIfNeeded();

    // Every control is whole in the window, and nothing swipes sideways.
    const { outside, controls, scrolls } = await editor.evaluate(
      (
        element: Element,
      ): {
        outside: Array<string>;
        controls: number;
        scrolls: Array<string>;
      } => {
        const all: Array<Element> = Array.from(
          element.querySelectorAll(
            "input, button, [role=button], [role=switch]",
          ),
        );
        const sideways: Array<string> = [];

        for (
          let holder: Element | null = element.parentElement;
          holder;
          holder = holder.parentElement
        ) {
          const overflow: string = getComputedStyle(holder).overflowX;

          if (
            (overflow === "auto" || overflow === "scroll") &&
            holder.scrollWidth > holder.clientWidth
          ) {
            sideways.push(holder.className);
          }
        }

        return {
          controls: all.length,
          outside: all
            .filter((control: Element): boolean => {
              const box: DOMRect = control.getBoundingClientRect();
              return box.left < 0 || box.right > window.innerWidth;
            })
            .map((control: Element): string => {
              return control.outerHTML.slice(0, 120);
            }),
          scrolls: sideways,
        };
      },
    );

    expect(controls).toBeGreaterThan(15);
    expect(outside).toEqual([]);
    expect(scrolls).toEqual([]);

    await shoot(page, testInfo, "settings-mappings-narrow-de", editor);
  });
});

test.describe("on a public dashboard", () => {
  test("a visitor sees the same words and colors, the monitor's status, and nothing of a hidden column", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openPublic(page);

    await expect(valueOf(page, WAN_1)).toHaveText(/^42\.40\s?%$/);
    await expect(valueOf(page, DMZ)).toHaveText("DOWN");
    await expect(valueOf(page, GUEST)).toHaveText("UNKNOWN");
    await expect(valueOf(page, UPLINK)).toHaveText(/^Offline\s?63\.10%$/);
    await expect(valueOf(page, BATTERY)).toHaveText(/^On battery\s?1$/);
    await expect(statusOf(page, THROUGHPUT)).toHaveText("Offline");
    await expect(statusOf(page, LATENCY)).toHaveText("Offline");

    const links: Locator = widgetTitled(page, LINKS);

    expect(await headersOf(links)).toEqual(["Port", "device", "In use"]);
    // In the order the server put them, by the column it keeps to itself.
    expect(
      (await rowsOf(links)).map((row: Array<string>): string => {
        return row[0]!;
      }),
    ).toEqual(["uplink", "wan2", "guest", "wan1", "dmz"]);

    for (const id of EVERY_WIDGET) {
      expect(await lowContrastTextsIn(widgetTitled(page, id)), id).toEqual([]);
    }

    await shoot(page, testInfo, "public-ports-board");
  });

  test("a visitor's sort of a table with settings is the server's to do, and to undo", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPublic(page);

    const links: Locator = widgetTitled(page, LINKS);
    const port: Locator = links.getByRole("button", { name: /Port/ }).first();
    const portsInOrder: () => Promise<Array<string>> = async (): Promise<
      Array<string>
    > => {
      return (await rowsOf(links)).map((row: Array<string>): string => {
        return row[0]!;
      });
    };
    const lastSort: () => Promise<
      string | null | undefined
    > = async (): Promise<string | null | undefined> => {
      return ((await record(page)).queries || [])
        .filter((query: { componentId: string }): boolean => {
          return query.componentId === LINKS;
        })
        .pop()?.sort;
    };

    expect(await lastSort()).toBeNull();

    await press(port);
    await expect
      .poll(portsInOrder)
      .toEqual(["dmz", "guest", "uplink", "wan1", "wan2"]);
    expect(await lastSort()).toBe("interface:asc");

    await press(port);
    await expect
      .poll(portsInOrder)
      .toEqual(["wan2", "wan1", "uplink", "guest", "dmz"]);
    expect(await lastSort()).toBe("interface:desc");

    // Back to the table's own order, by a column the page knows nothing of.
    await press(port);
    await expect
      .poll(portsInOrder)
      .toEqual(["uplink", "wan2", "guest", "wan1", "dmz"]);
    expect(await lastSort()).toBeNull();
  });

  test("a Dark one keeps every word legible, and goes back to its numbers when the monitor recovers", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openPublic(page, "?publicTheme=Dark");

    for (const id of EVERY_WIDGET) {
      expect(await lowContrastTextsIn(widgetTitled(page, id)), id).toEqual([]);
    }

    await shoot(page, testInfo, "public-ports-board-dark");

    await setMonitor(page, "up");
    await press(page.getByRole("button", { name: "Refresh", exact: true }));
    await seen(page, UPLINK);
    await expect(valueOf(page, UPLINK)).toHaveText(/^63\.10\s?%$/);

    for (const id of [LATENCY, THROUGHPUT]) {
      await seen(page, id);
      await expect(statusOf(page, id)).toHaveCount(0);
    }
  });
});
