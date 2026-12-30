import { expect, Locator, Page, test } from "@playwright/test";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";

/*
 * The Dashboard's on-call logs with a direct page in them, in a browser.
 *
 * A workflow's Page Users, Page a Team and Page Whoever Is On Call steps
 * page people with no on-call policy behind the page, and the page is
 * listed with the policies' runs: On-Call Duty > Execution Logs, the logs of
 * the incident or the alert, and the run's own timeline. Where another row
 * names its policy, such a row says "Direct page" and what started it: the
 * workflow, by name, or the person.
 *
 * These are the REAL tables (the fixture's ?page=on-call-logs and
 * ?page=on-call-timeline render ExecutionLogsTable and
 * ExecutionLogsTimelineTable, with only the API stood in for), because what
 * went wrong only shows in one: a table cell stays on a single line unless
 * its column says otherwise, so one long workflow name took the whole row's
 * width and pushed Status, Acknowledged By and View Timeline out of the
 * card. A table drawn by hand for a test never showed that.
 *
 * A run's own page (?page=on-call-run) is drawn here too: what triggered it
 * and which policy ran, over its timeline, with a title and a policy's name
 * as long as people write them (#16336).
 *
 * What only a browser shows is checked here: a long name, and a long
 * incident title, wrap inside columns that stay narrow - and readable, when
 * the table is short of room - on a laptop and in a phone's cards; the
 * label is one line, in a quiet grey that reads in both themes and is not
 * mistaken for a status; the workflow's name is a link; and a line of the
 * timeline that names nobody says which team had no members. What each cell
 * says, and which rows get the label, is unit tested in packages/Common.
 */

type Box = { x: number; y: number; width: number; height: number };

// The fixture's records (Fixture/OnCallLogs.js).
const PROJECT_ID: string = "22222222-2222-4222-8222-222222222222";
const PAGING_WORKFLOW_ID: string = "44444444-4444-4444-8444-444444444444";
const LONG_WORKFLOW_NAME: string =
  "Page whoever is on call for critical incidents in the payments platform (EU and US regions)";
const LONG_POLICY_NAME: string =
  "Payments platform critical escalation for the EU and US regions (primary on call, then secondary, then engineering managers)";
const LONG_SCHEDULE_NAME: string =
  "TT - System - Infrastructure Team Alpha - Primary";
const LONG_RULE_NAME: string = "Payments platform on-call engineers";
const LONG_INCIDENT_TITLE: string =
  "Card payments fail at checkout for customers in the EU region after the 14:00 deploy";

/*
 * How wide the column may be: its content is capped at 20rem (max-w-xs),
 * and the row's first cell has 1.5rem before its content and 0.75rem after
 * it (Common's TableLayout).
 */
const NAME_COLUMN_CAP_IN_PX: number = 320 + 24 + 12;

/*
 * The Triggered By column's content is capped at 24rem (max-w-sm) and never
 * narrower than 12rem (min-w-[12rem]); a cell inside the row has 0.75rem on
 * either side of its content - two columns sit 1.5rem apart. The line under
 * a label that names a workflow has the same 12rem floor.
 */
const TITLE_COLUMN_CAP_IN_PX: number = 384 + 12 + 12;
const TITLE_COLUMN_FLOOR_IN_PX: number = 192 + 12 + 12;
const WORKFLOW_LINE_FLOOR_IN_PX: number = 192;

const DIRECT_PAGE_EXPLANATION: string =
  "People were paged directly, with no on-call policy: everybody at once, and no escalation.";

async function openLogs(page: Page, theme?: string): Promise<void> {
  await page.goto(`/?page=on-call-logs${theme ? `&theme=${theme}` : ""}`);
  await expect(page.getByText("On-Call Policy Logs")).toBeVisible();
  await expect(page.getByTestId("on-call-direct-page-label")).toHaveCount(4);
}

async function openTimeline(page: Page, theme?: string): Promise<void> {
  await page.goto(`/?page=on-call-timeline${theme ? `&theme=${theme}` : ""}`);
  await expect(page.getByText("Execution Timeline")).toBeVisible();
  await expect(page.getByTestId("on-call-direct-page-label")).toHaveCount(4);
}

async function boxOf(locator: Locator): Promise<Box> {
  const box: Box | null = await locator.boundingBox();

  if (!box) {
    throw new Error("Expected the element to be drawn.");
  }

  return box;
}

// The red, green and blue of a colour a computed style gives.
function channelsOf(color: string): Array<number> {
  return (color.match(/[\d.]+/g) || []).slice(0, 3).map(Number);
}

/*
 * A colour's relative luminance, 0 (black) to 1 (white), from the
 * rgb()/rgba() a computed style gives.
 */
function luminanceOf(color: string): number {
  const channels: Array<number> = channelsOf(color).map(
    (part: number): number => {
      const value: number = part / 255;
      return value <= 0.03928
        ? value / 12.92
        : Math.pow((value + 0.055) / 1.055, 2.4);
    },
  );

  return (
    0.2126 * (channels[0] || 0) +
    0.7152 * (channels[1] || 0) +
    0.0722 * (channels[2] || 0)
  );
}

// How far apart two colours are, as WCAG counts it: 1 (the same) to 21.
function contrastOf(first: string, second: string): number {
  const lighter: number = Math.max(luminanceOf(first), luminanceOf(second));
  const darker: number = Math.min(luminanceOf(first), luminanceOf(second));

  return (lighter + 0.05) / (darker + 0.05);
}

/*
 * How far a colour is from grey: the gap between its strongest and its
 * weakest channel. A pink or a red is far from it; a grey or a slate is not.
 */
function saturationOf(color: string): number {
  const channels: Array<number> = channelsOf(color);

  return Math.max(...channels) - Math.min(...channels);
}

async function colorsOf(
  locator: Locator,
): Promise<{ text: string; background: string }> {
  return locator.evaluate(
    (element: Element): { text: string; background: string } => {
      const style: CSSStyleDeclaration = getComputedStyle(element);

      return { text: style.color, background: style.backgroundColor };
    },
  );
}

/*
 * The colour actually painted behind an element's words: its own background
 * and the ones behind it, each laid over the next, down to the nearest one
 * that is opaque (white, if none is). A Pill's wash is its colour at a low
 * opacity (Common's PillColors), so its words are read against that wash
 * over the row it sits on, not against the colour itself.
 */
async function backgroundBehind(locator: Locator): Promise<string> {
  return locator.evaluate((element: Element): string => {
    const layers: Array<Array<number>> = [];
    let current: Element | null = element;

    while (current) {
      const parts: Array<number> = (
        getComputedStyle(current).backgroundColor.match(/[\d.]+/g) || []
      ).map(Number);
      const alpha: number = parts.length > 3 ? parts[3]! : 1;

      if (parts.length >= 3 && alpha > 0) {
        layers.push([parts[0]!, parts[1]!, parts[2]!, alpha]);
      }

      if (parts.length >= 3 && alpha >= 1) {
        break;
      }

      current = current.parentElement;
    }

    let painted: Array<number> = [255, 255, 255];

    for (const layer of layers.reverse()) {
      const alpha: number = layer[3]!;

      painted = painted.map((under: number, index: number): number => {
        return layer[index]! * alpha + under * (1 - alpha);
      });
    }

    return `rgb(${painted
      .map((channel: number): number => {
        return Math.round(channel);
      })
      .join(", ")})`;
  });
}

// The line under a label that names the long workflow.
function longWorkflowLine(page: Page): Locator {
  return page
    .getByTestId("on-call-direct-page-workflow")
    .filter({ hasText: LONG_WORKFLOW_NAME });
}

test.describe("On-call logs: direct pages among a policy's runs", () => {
  let pageErrors: Array<string> = [];

  test.beforeEach(async ({ page }: { page: Page }) => {
    pageErrors = [];
    page.on("pageerror", (error: Error) => {
      pageErrors.push(error.message);
    });
  });

  test.afterEach(() => {
    expect(pageErrors).toEqual([]);
  });

  test("every direct page says Direct page, with an icon and what it means; a policy's run names its policy", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openLogs(page);

    const labels: Locator = page.getByTestId("on-call-direct-page-label");

    for (let index: number = 0; index < 4; index++) {
      const label: Locator = labels.nth(index);

      await expect(label).toBeVisible();
      await expect(label).toContainText("Direct page");
      await expect(label.locator("svg")).toHaveCount(1);
      // What it means, on hover.
      await expect(label).toHaveAttribute("title", DIRECT_PAGE_EXPLANATION);
    }

    // The policy's run is the one row with no label: it names its policy.
    await expect(
      page.getByRole("link", { name: "Critical", exact: true }),
    ).toBeVisible();
    await expect(page.getByText("Deleted on-call policy")).toHaveCount(0);
  });

  test("what started each page is under its label: the workflow, or the person", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openLogs(page);

    const workflows: Locator = page.getByTestId("on-call-direct-page-workflow");

    await expect(workflows).toHaveCount(2);
    await expect(workflows.nth(0)).toHaveText(
      "Workflow: Page the on-call engineer",
    );
    await expect(workflows.nth(1)).toHaveText(
      `Workflow: ${LONG_WORKFLOW_NAME}`,
    );

    // The one a person started names the person, as the page draws people.
    const startedBy: Locator = page.getByTestId(
      "on-call-direct-page-started-by",
    );

    await expect(startedBy).toHaveCount(1);
    await expect(startedBy).toContainText("Alex Kim");

    for (const part of [workflows.nth(0), startedBy]) {
      const [under, label] = (await boxesInOneFrame([
        part,
        part
          .locator("xpath=ancestor::*[@data-testid='on-call-direct-page']")
          .getByTestId("on-call-direct-page-label"),
      ])) as [FrameBox, FrameBox];

      expect(under.y).toBeGreaterThanOrEqual(label.y + label.height - 0.5);
    }
  });

  test("the workflow's name opens the workflow, as a policy's name opens the policy", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openLogs(page);

    const link: Locator = page.getByRole("link", {
      name: "Page the on-call engineer",
      exact: true,
    });

    await expect(link).toBeVisible();
    await expect(link).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/workflows/${PAGING_WORKFLOW_ID}/builder`,
    );
    // The name alone is the link; "Workflow:" is said before it.
    await expect(link).not.toContainText("Workflow:");
  });

  test("the label is one line, inside whatever holds it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openLogs(page);

    const groups: Locator = page.getByTestId("on-call-direct-page");

    for (let index: number = 0; index < 4; index++) {
      const [label, group] = (await boxesInOneFrame([
        groups.nth(index).getByTestId("on-call-direct-page-label"),
        groups.nth(index),
      ])) as [FrameBox, FrameBox];

      // One line of small text, with its padding.
      expect(label.height).toBeLessThan(32);
      expect(label.x).toBeGreaterThanOrEqual(group.x - 0.5);
      expect(label.x + label.width).toBeLessThanOrEqual(
        group.x + group.width + 0.5,
      );
    }
  });

  /*
   * The regression this suite exists for. On one line the name is far wider
   * than the column: unwrapped, it took the row's width for itself.
   */
  test("on a laptop a long workflow name wraps under its label, in a column that stays narrow", async ({
    page,
    isMobile,
  }: {
    page: Page;
    isMobile: boolean;
  }) => {
    test.skip(isMobile, "A phone draws each run as a card, not a table row.");

    await openLogs(page);

    const name: Locator = longWorkflowLine(page);
    const cell: Locator = name.locator("xpath=ancestor::td");

    const [nameBox, cellBox] = (await boxesInOneFrame([name, cell])) as [
      FrameBox,
      FrameBox,
    ];

    // On more than one line, and inside its cell.
    expect(nameBox.height).toBeGreaterThan(24);
    expect(nameBox.x + nameBox.width).toBeLessThanOrEqual(
      cellBox.x + cellBox.width + 0.5,
    );

    // The column is no wider than its cap, for this row and for every other.
    const firstCells: Locator = page.locator("table tbody tr > td:first-child");

    await expect(firstCells).toHaveCount(6);

    for (let index: number = 0; index < 6; index++) {
      expect((await boxOf(firstCells.nth(index))).width).toBeLessThanOrEqual(
        NAME_COLUMN_CAP_IN_PX + 0.5,
      );
    }

    // And on one line the name would not have fitted in it: it had to wrap.
    const widthOnOneLine: number = await name.evaluate(
      (element: Element): number => {
        const copy: HTMLElement = element.cloneNode(true) as HTMLElement;

        copy.style.position = "absolute";
        copy.style.visibility = "hidden";
        copy.style.whiteSpace = "nowrap";
        copy.style.maxWidth = "none";
        document.body.appendChild(copy);

        const width: number = copy.getBoundingClientRect().width;

        copy.remove();

        return width;
      },
    );

    expect(widthOnOneLine).toBeGreaterThan(NAME_COLUMN_CAP_IN_PX);
  });

  /*
   * The cap is the column's, not the label's. A policy's name has no label
   * around it to let it wrap: on a cell that stays on one line it took the
   * row's width in just the same way.
   */
  test("on a laptop a long policy name wraps too, in the same narrow column", async ({
    page,
    isMobile,
  }: {
    page: Page;
    isMobile: boolean;
  }) => {
    test.skip(isMobile, "A phone draws each run as a card, not a table row.");

    await openLogs(page);

    const name: Locator = page.getByRole("link", {
      name: LONG_POLICY_NAME,
      exact: true,
    });
    const cell: Locator = name.locator("xpath=ancestor::td");

    const [nameBox, cellBox] = (await boxesInOneFrame([name, cell])) as [
      FrameBox,
      FrameBox,
    ];

    // On more than one line, inside its cell, and the cell within the cap.
    expect(nameBox.height).toBeGreaterThan(24);
    expect(nameBox.x + nameBox.width).toBeLessThanOrEqual(
      cellBox.x + cellBox.width + 0.5,
    );
    expect(cellBox.width).toBeLessThanOrEqual(NAME_COLUMN_CAP_IN_PX + 0.5);

    /*
     * So what a run is about, when it ran and how it stands still begin
     * inside the card. With the name on one line, the status began past the
     * card's edge.
     */
    const [card, statusHeader] = (await boxesInOneFrame([
      page.getByTestId("card"),
      page.locator("table thead th").filter({ hasText: "Status" }),
    ])) as [FrameBox, FrameBox];

    expect(statusHeader.x).toBeLessThan(card.x + card.width);

    // And on one line the name would not have fitted in the column.
    const widthOnOneLine: number = await name.evaluate(
      (element: Element): number => {
        const copy: HTMLElement = element.cloneNode(true) as HTMLElement;

        copy.style.position = "absolute";
        copy.style.visibility = "hidden";
        copy.style.whiteSpace = "nowrap";
        document.body.appendChild(copy);

        const width: number = copy.getBoundingClientRect().width;

        copy.remove();

        return width;
      },
    );

    expect(widthOnOneLine).toBeGreaterThan(NAME_COLUMN_CAP_IN_PX);
  });

  /*
   * An incident's or an alert's title is long more often than a name is.
   * On one line this one is wider than the card: the row showed a name and
   * a title, and nothing of when it was triggered or how it stands.
   */
  test("on a laptop a long incident title wraps in its own column, which keeps a readable width", async ({
    page,
    isMobile,
  }: {
    page: Page;
    isMobile: boolean;
  }) => {
    test.skip(isMobile, "A phone draws each run as a card, not a table row.");

    await openLogs(page);

    const title: Locator = page.getByRole("link", {
      name: LONG_INCIDENT_TITLE,
      exact: true,
    });
    const cell: Locator = title.locator("xpath=ancestor::td");

    const [titleBox, cellBox] = (await boxesInOneFrame([title, cell])) as [
      FrameBox,
      FrameBox,
    ];

    // On more than one line, and inside its cell.
    expect(titleBox.height).toBeGreaterThan(24);
    expect(titleBox.x + titleBox.width).toBeLessThanOrEqual(
      cellBox.x + cellBox.width + 0.5,
    );

    /*
     * Within its cap - and not under its floor, although this table is
     * short of room: a column that may wrap is then given the least it can
     * take, which without a floor is the title's longest word.
     */
    expect(cellBox.width).toBeLessThanOrEqual(TITLE_COLUMN_CAP_IN_PX + 0.5);
    expect(cellBox.width).toBeGreaterThanOrEqual(
      TITLE_COLUMN_FLOOR_IN_PX - 0.5,
    );

    /*
     * When it was triggered is under the title, where the logs do not fit
     * their card, and how it stands begins inside the card.
     */
    const [card, status, when] = (await boxesInOneFrame([
      page.getByTestId("card"),
      page.locator("table thead th").filter({ hasText: "Status" }),
      cell.locator("time"),
    ])) as [FrameBox, FrameBox, FrameBox];

    expect(when.y).toBeGreaterThanOrEqual(titleBox.y + titleBox.height - 0.5);
    expect(status.x).toBeLessThan(card.x + card.width);

    // On one line the title alone is wider than its column may be.
    const widthOnOneLine: number = await title.evaluate(
      (element: Element): number => {
        const copy: HTMLElement = element.cloneNode(true) as HTMLElement;

        copy.style.position = "absolute";
        copy.style.visibility = "hidden";
        copy.style.whiteSpace = "nowrap";
        document.body.appendChild(copy);

        const width: number = copy.getBoundingClientRect().width;

        copy.remove();

        return width;
      },
    );

    expect(widthOnOneLine).toBeGreaterThan(TITLE_COLUMN_CAP_IN_PX);
  });

  /*
   * How a run ended is what the list is read for. With the time in a column
   * of its own the status had what was left: in a window of 1280px its pill
   * said "Execution Co...", and in a narrower card it ran under the row's
   * View Timeline (#22174).
   */
  for (const { where, url } of [
    {
      where: "beside the side menu at 1280px",
      url: "/?page=on-call-logs&width=1280",
    },
    { where: "in a narrower card", url: "/?page=on-call-logs" },
  ]) {
    test(`${where}, how each run ended is whole and clear of the row's buttons`, async ({
      page,
      isMobile,
    }: {
      page: Page;
      isMobile: boolean;
    }) => {
      test.skip(isMobile, "A phone draws each run as a card, not a table row.");

      await page.goto(url);
      await expect(page.locator("table tbody tr")).toHaveCount(6);
      await expect(page.locator("table thead th")).toHaveText([
        "Policy Name",
        "Triggered By",
        "Status",
        "Actions",
      ]);

      const rows: Array<Locator> = await page.locator("table tbody tr").all();

      for (const row of rows) {
        const words: Locator = row
          .getByText(/^(Executing|Execution Completed|Error)/)
          .first();
        const [status, button] = (await boxesInOneFrame([
          words,
          row.getByRole("button", { name: "View Timeline" }),
        ])) as [FrameBox, FrameBox];

        // Nothing of it is cut...
        expect(
          await words.evaluate((element: Element): number => {
            return element.scrollWidth - element.clientWidth;
          }),
        ).toBeLessThanOrEqual(0);

        // ...and nothing of it is under the buttons.
        expect(status.x + status.width).toBeLessThanOrEqual(button.x + 0.5);
      }

      await expect(
        page.getByText("Execution Completed - No One Notified"),
      ).toBeVisible();
    });
  }

  /*
   * Every row here is a label with a workflow's name under it: nothing
   * wider - a person, a policy's long name - holds the column open, so the
   * table gives it the least it can take. That used to be the label's own
   * width, with the name folded to two words a line under it.
   */
  test("on a laptop a workflow's name keeps a readable line, with no other row to hold the column open", async ({
    page,
    isMobile,
  }: {
    page: Page;
    isMobile: boolean;
  }) => {
    test.skip(isMobile, "A phone draws each run as a card, not a table row.");

    await page.goto("/?page=on-call-logs&rows=workflows");
    await expect(page.getByTestId("on-call-direct-page-label")).toHaveCount(2);

    const lines: Locator = page.getByTestId("on-call-direct-page-workflow");

    await expect(lines).toHaveCount(2);

    for (let index: number = 0; index < 2; index++) {
      expect((await boxOf(lines.nth(index))).width).toBeGreaterThanOrEqual(
        WORKFLOW_LINE_FLOOR_IN_PX - 0.5,
      );
    }

    // And the column is still within its cap.
    const firstCells: Locator = page.locator("table tbody tr > td:first-child");

    for (let index: number = 0; index < 2; index++) {
      expect((await boxOf(firstCells.nth(index))).width).toBeLessThanOrEqual(
        NAME_COLUMN_CAP_IN_PX + 0.5,
      );
    }
  });

  test("on a laptop the columns after it start where they would for a short name", async ({
    page,
    isMobile,
  }: {
    page: Page;
    isMobile: boolean;
  }) => {
    test.skip(isMobile, "A phone draws each run as a card, not a table row.");

    await openLogs(page);

    /*
     * Triggered By is the second column: it begins right after the first,
     * which the long name must not have widened past its cap.
     */
    const [table, secondHeader] = (await boxesInOneFrame([
      page.locator("table"),
      page.locator("table thead th").nth(1),
    ])) as [FrameBox, FrameBox];

    expect(secondHeader.x - table.x).toBeLessThanOrEqual(
      NAME_COLUMN_CAP_IN_PX + 0.5,
    );
  });

  test("on a phone the name wraps inside its card, and nothing scrolls sideways", async ({
    page,
    isMobile,
  }: {
    page: Page;
    isMobile: boolean;
  }) => {
    test.skip(!isMobile, "A laptop draws the runs as table rows.");

    await openLogs(page);

    // Cards, not a table.
    await expect(page.locator("table")).toHaveCount(0);

    const name: Locator = longWorkflowLine(page);
    const [nameBox, card, policyName, title] = (await boxesInOneFrame([
      name,
      page.getByTestId("card"),
      page.getByRole("link", { name: LONG_POLICY_NAME, exact: true }),
      page.getByRole("link", { name: LONG_INCIDENT_TITLE, exact: true }),
    ])) as [FrameBox, FrameBox, FrameBox, FrameBox];

    expect(nameBox.height).toBeGreaterThan(24);
    expect(nameBox.x).toBeGreaterThanOrEqual(card.x);
    expect(nameBox.x + nameBox.width).toBeLessThanOrEqual(
      card.x + card.width + 0.5,
    );

    // A policy's long name wraps inside the card as well.
    expect(policyName.height).toBeGreaterThan(24);
    expect(policyName.x).toBeGreaterThanOrEqual(card.x);
    expect(policyName.x + policyName.width).toBeLessThanOrEqual(
      card.x + card.width + 0.5,
    );

    // And so does an incident's long title.
    expect(title.height).toBeGreaterThan(24);
    expect(title.x).toBeGreaterThanOrEqual(card.x);
    expect(title.x + title.width).toBeLessThanOrEqual(
      card.x + card.width + 0.5,
    );

    await expectNoSidewaysScroll(page);
  });

  test("the label is a quiet grey that reads in the light theme and the dark one, and is not a status colour", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const theme of ["light", "dark"]) {
      await openLogs(page, theme);

      /*
       * The label draws the shared Pill (4529de8b738), in its neutral tone:
       * its colours are the Pill's, its wash laid over the row.
       */
      const label: Locator = page
        .getByTestId("on-call-direct-page-label")
        .first()
        .getByTestId("pill");

      await expect(label).toHaveAttribute("data-tone", "neutral");

      const colors: { text: string; background: string } =
        await colorsOf(label);
      const behind: string = await backgroundBehind(label);

      // Readable: at least the contrast body text needs.
      expect({
        theme,
        readable: contrastOf(colors.text, behind) >= 4.5,
      }).toEqual({ theme, readable: true });

      // A tint, not a white pill on a dark page - nor a dark one on a light page.
      const isDarkPill: boolean = luminanceOf(behind) < 0.2;

      expect({ theme, isDarkPill }).toEqual({
        theme,
        isDarkPill: theme === "dark",
      });

      /*
       * Grey, or near it: the wash is a tint of grey. The run's status is
       * what is drawn in colour - and the "Error" pill of the last row is
       * far from grey.
       */
      expect({
        theme,
        isNearGrey: saturationOf(colors.background) <= 40,
      }).toEqual({ theme, isNearGrey: true });

      const errorPill: Locator = page
        .getByTestId("pill")
        .filter({ hasText: "Error" })
        .first();

      expect(saturationOf((await colorsOf(errorPill)).text)).toBeGreaterThan(
        saturationOf(colors.text),
      );
    }
  });

  test("the workflow's name is readable under the label in both themes", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const theme of ["light", "dark"]) {
      await openLogs(page, theme);

      const name: Locator = page
        .getByTestId("on-call-direct-page-workflow")
        .first();
      const text: string = (await colorsOf(name)).text;
      const behind: string = await backgroundBehind(name);

      expect({
        theme,
        readable: contrastOf(text, behind) >= 4.5,
      }).toEqual({ theme, readable: true });
    }
  });
});

test.describe("On-call logs: the timeline of a direct page", () => {
  let pageErrors: Array<string> = [];

  test.beforeEach(async ({ page }: { page: Page }) => {
    pageErrors = [];
    page.on("pageerror", (error: Error) => {
      pageErrors.push(error.message);
    });
  });

  test.afterEach(() => {
    expect(pageErrors).toEqual([]);
  });

  test("the card names no policy: a direct page has none", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openTimeline(page);

    const card: Locator = page.getByTestId("card");

    await expect(
      card.getByRole("heading", { name: "Execution Timeline" }),
    ).toBeVisible();
    await expect(card.getByTestId("card-header")).not.toContainText("olicy");
  });

  test("every line says Direct page where a policy's line names its escalation rule", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openTimeline(page);

    await expect(page.getByTestId("on-call-direct-page-label")).toHaveCount(4);
    await expect(page.getByText("No escalation rule found.")).toHaveCount(0);
    // The run's own lines name nothing that started them: the logs do.
    await expect(page.getByTestId("on-call-direct-page-workflow")).toHaveCount(
      0,
    );
  });

  test("a line that names nobody says why: nobody on call, or a team with no members, by its name", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openTimeline(page);

    await expect(page.getByText("No one was on call")).toBeVisible();

    const team: Locator = page.getByTestId(
      "on-call-timeline-team-has-no-members",
    );

    await expect(team).toHaveCount(1);
    await expect(team).toBeVisible();
    await expect(team).toHaveText("Team Night Shift has no members");
    await expect(team.locator("svg")).toHaveCount(1);

    // A person paged as a member of a team is named, not their team.
    await expect(page.getByText("Team Platform has no members")).toHaveCount(0);
    await expect(page.getByText("Jane Doe").first()).toBeVisible();
  });

  test("the two reasons are drawn alike, and read in both themes", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const theme of ["light", "dark"]) {
      await openTimeline(page, theme);

      /*
       * Both are the shared Pill (88536f777a1), in its warning tone: the
       * pill itself, not the words inside it, is what is drawn.
       */
      const team: Locator = page.getByTestId(
        "on-call-timeline-team-has-no-members",
      );
      const nobodyOnCall: Locator = page
        .getByTestId("pill")
        .filter({ hasText: "No one was on call" })
        .first();

      await expect(team).toHaveAttribute("data-tone", "warning");
      await expect(nobodyOnCall).toHaveAttribute("data-tone", "warning");

      const teamColors: { text: string; background: string } =
        await colorsOf(team);
      const onCallColors: { text: string; background: string } =
        await colorsOf(nobodyOnCall);

      expect({ theme, colors: teamColors }).toEqual({
        theme,
        colors: onCallColors,
      });
      expect({
        theme,
        readable:
          contrastOf(teamColors.text, await backgroundBehind(team)) >= 4.5,
      }).toEqual({ theme, readable: true });
    }
  });

  test("on a phone nothing scrolls sideways", async ({
    page,
    isMobile,
  }: {
    page: Page;
    isMobile: boolean;
  }) => {
    test.skip(!isMobile, "A laptop draws the lines as table rows.");

    await openTimeline(page);

    await expectNoSidewaysScroll(page);
  });
});

/*
 * A policy's run that escalated to the next person in a rotation (an
 * escalation rule can page a schedule's Next in rotation: the person after
 * whoever is on call). The line of the backup's page says so under its
 * schedule's name, and a line where nobody was next says so where a person
 * would be named. On a phone too: the Schedule column used to be left off
 * the phone's cards, and there the backup's page read like any other.
 */
async function openNextInRotationTimeline(
  page: Page,
  theme?: string,
): Promise<void> {
  await page.goto(
    `/?page=on-call-timeline&run=next-in-rotation${theme ? `&theme=${theme}` : ""}`,
  );
  await expect(page.getByText("Execution Timeline")).toBeVisible();
  await expect(
    page.getByTestId("on-call-timeline-next-in-rotation"),
  ).toHaveCount(2);
}

test.describe("On-call logs: a run that paged the next person in a rotation", () => {
  let pageErrors: Array<string> = [];

  test.beforeEach(async ({ page }: { page: Page }) => {
    pageErrors = [];
    page.on("pageerror", (error: Error) => {
      pageErrors.push(error.message);
    });
  });

  test.afterEach(() => {
    expect(pageErrors).toEqual([]);
  });

  test("the backup's line says Next in rotation under its schedule, on a laptop and on a phone", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openNextInRotationTimeline(page);

    const lines: Locator = page.getByTestId(
      "on-call-timeline-next-in-rotation",
    );

    for (const [index, schedule] of [
      [0, "Primary"],
      [1, "Secondary"],
    ] as Array<[number, string]>) {
      const line: Locator = lines.nth(index);

      await expect(line).toBeVisible();
      await expect(line).toHaveText(`${schedule}Next in rotation`);
      // The fast-forward mark beside the words.
      await expect(line.locator("svg")).toHaveCount(1);
    }

    // Who was paged as the backup is named, as on any line.
    await expect(page.getByText("Sam Lee").first()).toBeVisible();
    // Level 1's page to whoever was on call says nothing of a rotation.
    await expect(page.getByText("Primary", { exact: true })).toHaveCount(2);
  });

  test("where nobody was next, the line says so where a person would be named, readable in both themes", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const theme of ["light", "dark"]) {
      await openNextInRotationTimeline(page, theme);

      const nobody: Locator = page.getByTestId(
        "on-call-timeline-nobody-next-in-rotation",
      );

      await expect(nobody).toHaveCount(1);
      await expect(nobody).toBeVisible();
      await expect(nobody).toHaveText("Nobody was next in the rotation");
      await expect(nobody.locator("svg")).toHaveCount(1);
      // Not that nobody was on call: somebody was.
      await expect(page.getByText("No one was on call")).toHaveCount(0);

      // Its words against its wash, over the row (backgroundBehind).
      const colors: { text: string; background: string } =
        await colorsOf(nobody);

      expect({
        theme,
        readable:
          contrastOf(colors.text, await backgroundBehind(nobody)) >= 4.5,
      }).toEqual({ theme, readable: true });

      const label: Locator = page
        .getByTestId("on-call-timeline-next-in-rotation")
        .first()
        .getByText("Next in rotation");
      const labelText: string = (await colorsOf(label)).text;
      const behind: string = await backgroundBehind(label);

      expect({
        theme,
        readable: contrastOf(labelText, behind) >= 4.5,
      }).toEqual({ theme, readable: true });
    }
  });

  test("on a phone nothing scrolls sideways", async ({
    page,
    isMobile,
  }: {
    page: Page;
    isMobile: boolean;
  }) => {
    test.skip(!isMobile, "A laptop draws the lines as table rows.");

    await openNextInRotationTimeline(page);

    await expectNoSidewaysScroll(page);
  });
});

async function openEmptyLevelsTimeline(
  page: Page,
  theme?: string,
): Promise<void> {
  await page.goto(
    `/?page=on-call-timeline&run=empty-levels${theme ? `&theme=${theme}` : ""}`,
  );
  await expect(page.getByText("Execution Timeline")).toBeVisible();
  await expect(
    page.getByTestId("on-call-timeline-level-paged-nobody"),
  ).toHaveCount(2);
}

/*
 * A level with nobody to page is passed at once (Common's OnCallEmptyLevel),
 * and its own line on the run's timeline says so where a person would be
 * named: why it paged nobody, and "Moved on at once" under it - the policy
 * did not wait it out. What each line says is unit tested in
 * packages/Common (OnCallTimelineEmptyLevel); here, that the lines are
 * drawn whole and readable in a real table, in both themes, on a laptop
 * and a phone.
 */
test.describe("On-call logs: a run that passed levels with nobody to page", () => {
  let pageErrors: Array<string> = [];

  test.beforeEach(async ({ page }: { page: Page }) => {
    pageErrors = [];
    page.on("pageerror", (error: Error) => {
      pageErrors.push(error.message);
    });
  });

  test.afterEach(() => {
    expect(pageErrors).toEqual([]);
  });

  test("each level that paged nobody says why where a person would be named, with Moved on at once under it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openEmptyLevelsTimeline(page);

    const levels: Locator = page.getByTestId(
      "on-call-timeline-level-paged-nobody",
    );

    await expect(levels.nth(0)).toHaveText(
      "This level has no respondersMoved on at once",
    );
    await expect(levels.nth(1)).toHaveText(
      "Nobody at this level could be pagedMoved on at once",
    );

    const movedOn: Locator = page.getByTestId(
      "on-call-timeline-moved-on-at-once",
    );

    await expect(movedOn).toHaveCount(2);

    for (const index of [0, 1]) {
      // Its fast-forward mark, beside the words, and under the level's chip.
      await expect(movedOn.nth(index).locator("svg")).toHaveCount(1);

      const [chip, line] = (await boxesInOneFrame([
        levels.nth(index).locator("span").first(),
        movedOn.nth(index),
      ])) as [FrameBox, FrameBox];

      expect(line.y).toBeGreaterThanOrEqual(chip.y + chip.height - 1);
    }

    // Why Level 2 paged nobody is its schedule's own line, above its own.
    await expect(page.getByText("No one was on call")).toHaveCount(1);
    // Level 3 paged somebody, the same minute.
    await expect(page.getByText("Alex Kim").first()).toBeVisible();
  });

  test("the lines read in the light theme and the dark one", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const theme of ["light", "dark"]) {
      await openEmptyLevelsTimeline(page, theme);

      // The level's chip, the shared Pill: its words against its wash.
      const chip: Locator = page
        .getByTestId("on-call-timeline-level-paged-nobody")
        .first()
        .getByTestId("pill");
      const chipColors: { text: string; background: string } =
        await colorsOf(chip);

      expect({
        theme,
        readable:
          contrastOf(chipColors.text, await backgroundBehind(chip)) >= 4.5,
      }).toEqual({ theme, readable: true });

      const movedOn: Locator = page
        .getByTestId("on-call-timeline-moved-on-at-once")
        .first();
      const movedOnText: string = (await colorsOf(movedOn)).text;
      const behind: string = await backgroundBehind(movedOn);

      expect({
        theme,
        readable: contrastOf(movedOnText, behind) >= 4.5,
      }).toEqual({ theme, readable: true });
    }
  });

  test("on a phone nothing scrolls sideways", async ({
    page,
    isMobile,
  }: {
    page: Page;
    isMobile: boolean;
  }) => {
    test.skip(!isMobile, "A laptop draws the lines as table rows.");

    await openEmptyLevelsTimeline(page);

    await expectNoSidewaysScroll(page);
  });
});

async function openEscalatedPastTimeline(
  page: Page,
  theme?: string,
): Promise<void> {
  await page.goto(
    `/?page=on-call-timeline&run=escalated-past${theme ? `&theme=${theme}` : ""}`,
  );
  await expect(page.getByText("Execution Timeline")).toBeVisible();
  await expect(
    page.getByTestId("on-call-timeline-level-skipped-by-escalation"),
  ).toHaveCount(1);
}

/*
 * Somebody escalating may pick a later level than the next (the Escalate
 * dialog's Escalate to): Jane escalated at First responders and picked DBA
 * leads, so Platform leads - the level between - got a line of its own that
 * names nobody. Where a person would be named, it says the page was
 * escalated past the level: in grey, with the escalate arrow, never the
 * amber warning of a level that paged nobody - nothing went wrong, and
 * nothing needs fixing. What it says is unit tested in packages/Common
 * (OnCallTimelineEmptyLevel); here, that it is drawn whole and readable in
 * the phone's cards, the layout where a chip has least room, in both themes.
 *
 * On the phone only: the chip is the same element in the laptop's table row.
 */
test.describe("On-call logs: a run escalated past a level", () => {
  let pageErrors: Array<string> = [];

  test.beforeEach(async ({ page }: { page: Page }) => {
    pageErrors = [];
    page.on("pageerror", (error: Error) => {
      pageErrors.push(error.message);
    });
  });

  test.afterEach(() => {
    expect(pageErrors).toEqual([]);
  });

  test("the level escalated past says so where a person would be, in grey, between the escalation and the level picked", async ({
    page,
    isMobile,
  }: {
    page: Page;
    isMobile: boolean;
  }) => {
    test.skip(!isMobile, "Its laptop half's group is at its budget.");

    await openEscalatedPastTimeline(page);

    const skipped: Locator = page.getByTestId(
      "on-call-timeline-level-skipped-by-escalation",
    );

    await expect(skipped).toHaveText("The page was escalated past this level");
    // Its arrow, beside the words: the one the header's Escalate draws.
    await expect(skipped.locator("svg")).toHaveCount(1);
    // No warning of a level that paged nobody, nor its Moved on at once.
    await expect(
      page.getByTestId("on-call-timeline-level-paged-nobody"),
    ).toHaveCount(0);
    await expect(
      page.getByTestId("on-call-timeline-moved-on-at-once"),
    ).toHaveCount(0);

    /*
     * Grey, not amber: the chip's colours are near grey (Tailwind's greys
     * lean a little blue: grey-700 is 26 from grey), where the amber of a
     * level that paged nobody is over a hundred away.
     */
    const colors: { text: string; background: string } =
      await colorsOf(skipped);

    expect(saturationOf(colors.text)).toBeLessThanOrEqual(40);
    expect(saturationOf(colors.background)).toBeLessThanOrEqual(40);

    // Jane escalated at the level before it; Alex was paged at the one after.
    await expect(page.getByText("Jane Doe").first()).toBeVisible();
    await expect(page.getByText("Alex Kim").first()).toBeVisible();
    await expect(page.getByText("Escalated").first()).toBeVisible();

    // Readable on the light card.
    expect(
      contrastOf(colors.text, await backgroundBehind(skipped)),
    ).toBeGreaterThanOrEqual(4.5);

    // Its words wrap inside the chip, which stays inside the phone's width.
    const chip: Box = await boxOf(skipped);

    expect(chip.x).toBeGreaterThanOrEqual(0);
    expect(chip.x + chip.width).toBeLessThanOrEqual(page.viewportSize()!.width);

    await expectNoSidewaysScroll(page);
  });

  test("the line reads in the dark theme too", async ({
    page,
    isMobile,
  }: {
    page: Page;
    isMobile: boolean;
  }) => {
    test.skip(!isMobile, "Its laptop half's group is at its budget.");

    await openEscalatedPastTimeline(page, "dark");

    const skipped: Locator = page.getByTestId(
      "on-call-timeline-level-skipped-by-escalation",
    );
    const text: string = (await colorsOf(skipped)).text;

    expect(
      contrastOf(text, await backgroundBehind(skipped)),
    ).toBeGreaterThanOrEqual(4.5);
    expect(saturationOf(text)).toBeLessThanOrEqual(40);
  });
});

/*
 * A run's own page used to be its timeline alone. It opens with a card that
 * says what triggered the run and which policy ran (#16336), whose names are
 * as long as people write them: they wrap inside the card on a laptop, where
 * the two share a row, and on a phone, where each fact is under the last.
 */
test.describe("On-call logs: a run's own page", () => {
  const LABELS: Array<string> = [
    "Triggered By",
    "On-Call Policy",
    "Status",
    "Triggered at",
    "Acknowledged By",
  ];

  let pageErrors: Array<string> = [];

  test.beforeEach(async ({ page }: { page: Page }) => {
    pageErrors = [];
    page.on("pageerror", (error: Error) => {
      pageErrors.push(error.message);
    });
  });

  test.afterEach(() => {
    expect(pageErrors).toEqual([]);
  });

  async function openRun(page: Page, more: string = ""): Promise<void> {
    await page.goto(`/?page=on-call-run${more}`);
    await expect(page.getByTestId("detail-field")).toHaveCount(LABELS.length);
    await expect(page.getByText("Execution Timeline")).toBeVisible();
  }

  function field(page: Page, label: string): Locator {
    return page.getByTestId("detail-field").filter({
      has: page.getByTestId("detail-label").filter({ hasText: label }),
    });
  }

  test("begins with what triggered it and which policy ran, over its timeline", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openRun(page);

    await expect(page.getByTestId("detail-label")).toHaveText(LABELS);
    await expect(
      page.getByRole("link", {
        name: `INC-42 ${LONG_INCIDENT_TITLE}`,
        exact: true,
      }),
    ).toBeVisible();
    await expect(
      page.getByRole("link", { name: LONG_POLICY_NAME, exact: true }),
    ).toBeVisible();
    await expect(field(page, "Acknowledged By")).toContainText("Jane Doe");

    const [summary, timeline] = (await boxesInOneFrame([
      page.getByTestId("card-model-detail-body"),
      page.getByText("Execution Timeline"),
    ])) as [FrameBox, FrameBox];

    expect(timeline.y).toBeGreaterThan(summary.y + summary.height);
  });

  test("on a laptop the two share a row, and each name wraps in its own half", async ({
    page,
    isMobile,
  }: {
    page: Page;
    isMobile: boolean;
  }) => {
    test.skip(isMobile, "On a phone each fact is under the last.");

    await openRun(page);

    const [card, trigger, policy, title, name] = (await boxesInOneFrame([
      page.getByTestId("card").first(),
      field(page, "Triggered By"),
      field(page, "On-Call Policy"),
      page.getByText(LONG_INCIDENT_TITLE),
      page.getByText(LONG_POLICY_NAME),
    ])) as [FrameBox, FrameBox, FrameBox, FrameBox, FrameBox];

    // Side by side, neither over the other.
    expect(Math.abs(trigger.y - policy.y)).toBeLessThan(1);
    expect(trigger.x + trigger.width).toBeLessThanOrEqual(policy.x + 0.5);

    // On more lines than one, and each inside its half.
    expect(title.height).toBeGreaterThan(24);
    expect(name.height).toBeGreaterThan(24);
    expect(title.x + title.width).toBeLessThanOrEqual(
      trigger.x + trigger.width + 0.5,
    );
    expect(name.x + name.width).toBeLessThanOrEqual(
      policy.x + policy.width + 0.5,
    );
    expect(policy.x + policy.width).toBeLessThanOrEqual(card.x + card.width);
  });

  /*
   * Beside the side menu on a laptop the card is about 940px wide, and the
   * timeline's seven columns took more: whether anybody acknowledged stood
   * past the card's edge, under the row's button. How each person was
   * reached, and through which schedule, go under their name there, and
   * when they acknowledged under the step's status.
   */
  test("beside the side menu, who acknowledged and when is in sight without scrolling", async ({
    page,
    isMobile,
  }: {
    page: Page;
    isMobile: boolean;
  }) => {
    test.skip(isMobile, "A phone draws each step as a card.");

    await page.setViewportSize({ width: 980, height: 1100 });
    await openRun(page);

    const acknowledged: Locator = page
      .locator("table tbody tr")
      .filter({ hasText: "Jane Doe" });

    // "Actions" is there for a screen reader alone.
    await expect(page.locator("table thead th")).toHaveText([
      "Escalation Rule",
      "Started At",
      "Notification Sent To",
      "Status",
      "Actions",
    ]);

    const cells: Locator = acknowledged.locator("td");

    await expect(cells.nth(2)).toContainText("Push notification");
    await expect(cells.nth(2)).toContainText(LONG_SCHEDULE_NAME);
    await expect(cells.nth(3)).toContainText("Successfully Acknowledged");
    await expect(cells.nth(3)).toContainText("Acknowledged At");

    // Whole, and clear of the row's button.
    const statusText: Locator = page.getByText("Successfully Acknowledged");
    const [status, button] = (await boxesInOneFrame([
      statusText,
      acknowledged.getByRole("button", { name: "View Status Message" }),
    ])) as [FrameBox, FrameBox];

    expect(
      await statusText.evaluate((element: Element): number => {
        return element.scrollWidth - element.clientWidth;
      }),
    ).toBeLessThanOrEqual(0);

    expect(status.x + status.width).toBeLessThanOrEqual(button.x + 0.5);
    await expectNoSidewaysScroll(page);
  });

  /*
   * Rules named for who they page left the status less than its words: at
   * 1280px it said "Successfully Ac...", and in a narrower window it went on
   * under the row's button (#22174).
   */
  for (const { where, width } of [
    { where: "a window of 1280px", width: 980 },
    { where: "one of 1180px", width: 872 },
  ]) {
    test(`beside the side menu of ${where}, a step's rule and its status are whole`, async ({
      page,
      isMobile,
    }: {
      page: Page;
      isMobile: boolean;
    }) => {
      test.skip(isMobile, "A phone draws each step as a card.");

      await page.setViewportSize({ width: width, height: 1100 });
      await openRun(page, "&run=named-rules");

      for (const [person, rule, status] of [
        ["Alex Kim", LONG_RULE_NAME, "Escalated"],
        ["Sam Lee", "Engineering managers", "Notification Sent"],
        ["Jane Doe", "Engineering managers", "Successfully Acknowledged"],
      ] as Array<[string, string, string]>) {
        const row: Locator = page
          .locator("table tbody tr")
          .filter({ hasText: person });
        const cells: Locator = row.locator("td");
        const words: Locator = row.getByText(status, { exact: true });

        await expect(cells.first()).toHaveText(rule);
        await expect(words).toBeVisible();

        // Neither holds more than it shows...
        for (const cell of [cells.first(), cells.nth(3)]) {
          expect(
            await cell.evaluate((element: Element): Array<string> => {
              return Array.from(element.querySelectorAll("*"))
                .filter((each: Element): boolean => {
                  return (
                    window.getComputedStyle(each).display !== "inline" &&
                    (each.scrollWidth > each.clientWidth + 1 ||
                      each.scrollHeight > each.clientHeight + 1)
                  );
                })
                .map((each: Element): string => {
                  return each.textContent || "";
                });
            }),
          ).toEqual([]);
        }

        // ...and nothing of the status is under the row's button.
        const [said, button] = (await boxesInOneFrame([
          words,
          row.getByRole("button", { name: "View Status Message" }),
        ])) as [FrameBox, FrameBox];

        expect(said.x + said.width).toBeLessThanOrEqual(button.x + 0.5);
      }

      await expectNoSidewaysScroll(page);
    });
  }

  test("on a phone each fact is under the last, and nothing scrolls sideways", async ({
    page,
    isMobile,
  }: {
    page: Page;
    isMobile: boolean;
  }) => {
    test.skip(!isMobile, "On a laptop they share rows.");

    await openRun(page);

    const boxes: Array<FrameBox> = (await boxesInOneFrame(
      LABELS.slice(0, 3).map((label: string): Locator => {
        return field(page, label);
      }),
    )) as Array<FrameBox>;

    for (let index: number = 1; index < boxes.length; index++) {
      const above: FrameBox = boxes[index - 1]!;

      expect(boxes[index]!.y).toBeGreaterThanOrEqual(
        above.y + above.height - 0.5,
      );
    }

    await expectNoSidewaysScroll(page);
  });

  test("a run whose incident and policy were deleted says so, in a grey that reads in both themes", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const theme of ["light", "dark"]) {
      await openRun(page, `&run=deleted&theme=${theme}`);

      for (const words of ["Deleted incident", "Deleted on-call policy"]) {
        const said: Locator = page.getByText(words, { exact: true });

        await expect(said).toBeVisible();
        expect(
          contrastOf((await colorsOf(said)).text, await backgroundBehind(said)),
        ).toBeGreaterThanOrEqual(4.5);
      }

      await expect(field(page, "Triggered By").getByRole("link")).toHaveCount(
        0,
      );
    }
  });
});

/*
 * In an alert storm a project can hold the SMS messages and calls past what
 * one person may get, and send one summary in their place (#14381). The
 * person was paged all the same - by push, email and chat - so their line
 * stays Notification Sent, and says under it, in small grey words and never
 * as a warning, which of their messages was held. What it says is unit
 * tested in packages/Common (OnCallHeldMessages); here, that it is drawn
 * whole and readable in the phone's cards, in both themes.
 *
 * On the phone only: the words are the same element in the laptop's row.
 */
test.describe("On-call logs: a run in an alert storm, whose SMS and call were held", () => {
  let pageErrors: Array<string> = [];

  test.beforeEach(async ({ page }: { page: Page }) => {
    pageErrors = [];
    page.on("pageerror", (error: Error) => {
      pageErrors.push(error.message);
    });
  });

  test.afterEach(() => {
    expect(pageErrors).toEqual([]);
  });

  test("each says what was held under Notification Sent, in one quiet line that reads in both themes", async ({
    page,
    isMobile,
  }: {
    page: Page;
    isMobile: boolean;
  }) => {
    test.skip(!isMobile, "Its laptop half's group is at its budget.");

    for (const theme of ["light", "dark"]) {
      await page.goto(
        `/?page=on-call-timeline&run=held-messages&theme=${theme}`,
      );

      const held: Locator = page.getByTestId("on-call-timeline-message-held");

      await expect(held).toHaveText(["SMS held", "Call held"]);
      // All three were paged; the one whose messages went out says no more.
      await expect(
        page.getByTestId("pill").filter({ hasText: "Notification Sent" }),
      ).toHaveCount(3);

      for (const words of [held.first(), held.last()]) {
        const text: string = (await colorsOf(words)).text;
        const box: Box = await boxOf(words);

        expect({
          theme,
          readable: contrastOf(text, await backgroundBehind(words)) >= 4.5,
          isNearGrey: saturationOf(text) <= 40,
          // One line of small words, not two.
          isOneLine: box.height < 24,
        }).toEqual({
          theme,
          readable: true,
          isNearGrey: true,
          isOneLine: true,
        });
      }

      await expectNoSidewaysScroll(page);
    }
  });
});
